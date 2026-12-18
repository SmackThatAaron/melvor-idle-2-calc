use std::collections::{BTreeMap, BTreeSet};

use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout};
use mi2_data::requirements::evaluate_requirements_with_lookup;
use mi2_data::{GameCatalog, Item};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde::{Deserialize, Serialize};

use crate::chain::{
    ChainRequest, aggregate_chain_trials, is_gp_currency, item_opportunity_value_gp,
    item_sell_price_gp, resolve_dag_plan, simulate_chain_trial,
};
use crate::combat::{
    CombatSimConfig, CombatStopCondition, CombatTarget, MicroBracketCache, build_encounter_summary,
    simulate_combat_trial_with_config,
};
use crate::passive::{
    PassiveDemand, PassiveTarget, partition_passive_slots, simulate_passive_trial,
};
use crate::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, simulate_skill_trial,
};

const DISABLED_SLOT_IDS: &[&str] = &["MelvorBase:RingSlot2", "MelvorBase:UniqueCombatSlot"];
const MAX_CANDIDATES_PER_SLOT: usize = 12;
const EVAL_SEED: u64 = 0xAE01_2026_0001;

// ==================== Public DTOs (Tauri v2 IPC Ready) ====================

/// Concrete activity or supply-chain context against which Auto-Equip evaluates owned gear.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AutoEquipTarget {
    SkillAction(SkillActionTarget),
    Passive(PassiveTarget),
    Combat(CombatTarget),
    Chain(Box<ChainRequest>),
}

/// Optimization objective for [`auto_equip_best_owned`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AutoEquipGoal {
    #[default]
    MaxXpPerHr,
    MaxNetGpPerHr,
    FastestActionSpeed,
    BestCombatSafeAutoEat,
}

/// Single slot change between the player's current loadout and the Auto-Equip recommendation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoEquipSlotDiff {
    pub category: String,
    pub slot_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_item_id: Option<String>,
}

/// Result returned by [`crate::runner::SimRunner::auto_equip_best_owned`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AutoEquipResult {
    pub goal: AutoEquipGoal,
    pub skill_id: String,
    pub recommended_loadout: SkillLoadout,
    pub active_set_bonuses: Vec<String>,
    pub slot_diffs: Vec<AutoEquipSlotDiff>,

    pub baseline_xp_per_hr: f64,
    pub baseline_net_gp_per_hr: f64,
    pub baseline_actions_per_hr: f64,
    pub baseline_death_probability: f64,
    pub baseline_lethal_oneshot_warning: bool,

    pub recommended_xp_per_hr: f64,
    pub recommended_net_gp_per_hr: f64,
    pub recommended_actions_per_hr: f64,
    pub recommended_death_probability: f64,
    pub recommended_lethal_oneshot_warning: bool,

    pub delta_xp_per_hr: f64,
    pub delta_net_gp_per_hr: f64,
    pub delta_actions_per_hr: f64,
    pub delta_death_probability: f64,

    pub consumables_modified: bool,
    pub candidates_evaluated: usize,
    pub warnings: Vec<String>,
}

// ==================== Internal Evaluator ====================

#[derive(Debug, Clone, Default)]
struct LoadoutMetrics {
    xp_per_hr: f64,
    net_gp_per_hr: f64,
    actions_per_hr: f64,
    death_probability: f64,
    lethal_oneshot_warning: bool,
    safety_margin_hp: f64,
}

fn target_skill_and_base_loadout(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &AutoEquipTarget,
    cache: Option<&MicroBracketCache>,
) -> (String, SkillLoadout) {
    match target {
        AutoEquipTarget::SkillAction(st) => {
            let sid = st.skill_id().to_string();
            let lo = profile.loadout_for_skill(&sid);
            (sid, lo)
        }
        AutoEquipTarget::Passive(pt) => {
            let sid = pt.skill_id().to_string();
            let lo = profile.loadout_for_skill(&sid);
            (sid, lo)
        }
        AutoEquipTarget::Combat(ct) => {
            let lo = match ct {
                CombatTarget::Enemy(eid) | CombatTarget::EnemyInArea { enemy_id: eid, .. } => {
                    profile.loadout_for_enemy(eid)
                }
                CombatTarget::Dungeon(_) | CombatTarget::SlayerMaster(_) => {
                    profile.loadout_for_skill("MelvorBase:Combat")
                }
            };
            ("MelvorBase:Combat".to_string(), lo)
        }
        AutoEquipTarget::Chain(req) => {
            let sid = req
                .target_skill_id
                .clone()
                .or_else(|| {
                    resolve_dag_plan(catalog, req, cache)
                        .ok()
                        .and_then(|p| p.target_skill_id)
                })
                .unwrap_or_else(|| "MelvorBase:Combat".to_string());
            let lo = profile.loadout_for_skill(&sid);
            (sid, lo)
        }
    }
}

fn strip_disabled_slots(loadout: &mut SkillLoadout) {
    for &slot in DISABLED_SLOT_IDS {
        loadout.equipment.remove(slot);
        loadout.prayers.remove(slot);
    }
}

fn equip_item_safely(
    catalog: &GameCatalog,
    loadout: &mut SkillLoadout,
    slot_id: &str,
    item_id: &str,
) {
    if DISABLED_SLOT_IDS.contains(&slot_id) {
        return;
    }
    // Remove any currently equipped item whose occupies_slots covers `slot_id`
    let conflicting_slots: Vec<String> = loadout
        .equipment
        .iter()
        .filter_map(|(s, id)| {
            if s == slot_id {
                return None;
            }
            let eq = catalog.items.get(id)?.capabilities.equipment.as_ref()?;
            if eq.occupies_slots.iter().any(|occ| occ == slot_id) {
                Some(s.clone())
            } else {
                None
            }
        })
        .collect();
    for s in conflicting_slots {
        loadout.equipment.remove(&s);
    }

    // Clear secondary slots occupied by this new item (e.g. 2H weapon clearing Offhand)
    if let Some(eq) = catalog
        .items
        .get(item_id)
        .and_then(|it| it.capabilities.equipment.as_ref())
    {
        for occ in &eq.occupies_slots {
            if occ != slot_id {
                loadout.equipment.remove(occ);
            }
        }
    }
    loadout
        .equipment
        .insert(slot_id.to_string(), item_id.to_string());
}

fn is_consumable_equipment(item: &Item) -> bool {
    let Some(eq) = &item.capabilities.equipment else {
        return false;
    };
    eq.ammo_type.is_some() || (eq.can_equip_quantity && !eq.consumes_on.is_empty())
}

fn is_consumable_toolbelt(item: &Item, slot_id: &str) -> bool {
    let Some(tb) = &item.capabilities.toolbelt else {
        return false;
    };
    slot_id.contains("Potion")
        || tb.fits_in_slot.contains("Potion")
        || (tb.can_equip_quantity && !tb.consumes_on.is_empty())
}

/// Heuristic relevance score to pre-rank large owned item pools (> 12 items per slot) while
/// always preserving all owned Equipment Set Bonus pieces.
fn quick_item_heuristic(item: &Item, goal: AutoEquipGoal) -> f64 {
    let mut score = 0.0;
    if let Some(eq) = &item.capabilities.equipment {
        let armour = eq
            .stats
            .stats
            .get("MelvorBase:Armour")
            .copied()
            .unwrap_or(0.0);
        let ward = eq
            .stats
            .stats
            .get("MelvorBase:MaximumWard")
            .copied()
            .unwrap_or(0.0);
        let str_b = eq
            .stats
            .stats
            .get("MelvorBase:MeleeStrengthBonus")
            .copied()
            .unwrap_or(0.0)
            + eq.stats
                .stats
                .get("MelvorBase:RangedStrengthBonus")
                .copied()
                .unwrap_or(0.0)
            + eq.stats
                .stats
                .get("MelvorBase:MagicDamageBonus")
                .copied()
                .unwrap_or(0.0)
                * 100.0;
        let prot: f64 = eq.stats.protection_ratings.values().sum();
        let pwr: f64 = eq.stats.power_ratings.values().sum();
        let mod_cnt = eq
            .bonuses
            .as_ref()
            .map_or(0.0, |b| (b.global.len() + b.component.len()) as f64);
        score += match goal {
            AutoEquipGoal::BestCombatSafeAutoEat => {
                armour * 3.0 + prot * 2.5 + ward + str_b + pwr + mod_cnt * 10.0
            }
            _ => str_b * 2.0 + pwr + armour + mod_cnt * 15.0,
        };
    }
    if let Some(tb) = &item.capabilities.toolbelt
        && let Some(bon) = &tb.bonuses
    {
        for g in &bon.global {
            score += g.value.abs() * 100.0;
        }
        for c in &bon.component {
            score += c.value.abs() * 100.0;
        }
    }
    score
}

fn quick_defense_heuristic(item: &Item) -> f64 {
    let Some(eq) = &item.capabilities.equipment else {
        return 0.0;
    };
    let mut s = eq
        .stats
        .stats
        .get("MelvorBase:Armour")
        .copied()
        .unwrap_or(0.0)
        * 2.0
        + eq.stats.protection_ratings.values().sum::<f64>() * 3.0
        + eq.stats
            .stats
            .get("MelvorBase:MaximumWard")
            .copied()
            .unwrap_or(0.0);
    if let Some(bon) = &eq.bonuses {
        for c in &bon.component {
            if c.stat.name.contains("Armour")
                || c.stat.name.contains("Resistance")
                || c.stat.name.contains("Hitpoints")
                || c.stat.name.contains("AutoEat")
            {
                s += c.value.abs() * 50.0;
            }
        }
    }
    s
}

fn active_set_bonuses_for_loadout(catalog: &GameCatalog, loadout: &SkillLoadout) -> Vec<String> {
    let eq_items: BTreeSet<&str> = loadout.equipment.values().map(String::as_str).collect();
    let mut tb_items: BTreeSet<&str> = loadout.toolbelt.values().map(String::as_str).collect();
    if let Some(p) = &loadout.potion
        && p.enabled
    {
        tb_items.insert(p.item_id.as_str());
    }
    let mut active = Vec::new();
    for set in catalog.equipment_set_bonuses.values() {
        let eq_cnt = set
            .items
            .iter()
            .filter(|id| eq_items.contains(id.as_str()))
            .count() as u32;
        let tb_cnt = set
            .items
            .iter()
            .filter(|id| tb_items.contains(id.as_str()))
            .count() as u32;
        if set
            .bonuses
            .iter()
            .any(|t| eq_cnt >= t.item_count || tb_cnt >= t.item_count)
        {
            active.push(set.id.clone());
        }
    }
    active
}

fn is_better_metrics(goal: AutoEquipGoal, cand: &LoadoutMetrics, best: &LoadoutMetrics) -> bool {
    const EPS: f64 = 1e-6;
    match goal {
        AutoEquipGoal::BestCombatSafeAutoEat => {
            let cand_safe = cand.death_probability == 0.0 && !cand.lethal_oneshot_warning;
            let best_safe = best.death_probability == 0.0 && !best.lethal_oneshot_warning;
            if cand_safe != best_safe {
                return cand_safe;
            }
            if !cand_safe {
                // Both unsafe: strictly minimize death risk, then maximize Auto-Eat safety margin
                if (cand.death_probability - best.death_probability).abs() > EPS {
                    return cand.death_probability < best.death_probability;
                }
                if (cand.safety_margin_hp - best.safety_margin_hp).abs() > EPS {
                    return cand.safety_margin_hp > best.safety_margin_hp;
                }
            }
            // Both safe (or equal safety): maximize kills/hr, tie-break by XP/hr then Net GP/hr
            if (cand.actions_per_hr - best.actions_per_hr).abs() > EPS {
                return cand.actions_per_hr > best.actions_per_hr;
            }
            if (cand.xp_per_hr - best.xp_per_hr).abs() > EPS {
                return cand.xp_per_hr > best.xp_per_hr;
            }
            cand.net_gp_per_hr > best.net_gp_per_hr + EPS
        }
        AutoEquipGoal::MaxXpPerHr => {
            if (cand.xp_per_hr - best.xp_per_hr).abs() > EPS {
                cand.xp_per_hr > best.xp_per_hr
            } else {
                cand.net_gp_per_hr > best.net_gp_per_hr + EPS
            }
        }
        AutoEquipGoal::MaxNetGpPerHr => {
            if (cand.net_gp_per_hr - best.net_gp_per_hr).abs() > EPS {
                cand.net_gp_per_hr > best.net_gp_per_hr
            } else {
                cand.xp_per_hr > best.xp_per_hr + EPS
            }
        }
        AutoEquipGoal::FastestActionSpeed => {
            if (cand.actions_per_hr - best.actions_per_hr).abs() > EPS {
                cand.actions_per_hr > best.actions_per_hr
            } else {
                cand.xp_per_hr > best.xp_per_hr + EPS
            }
        }
    }
}

fn evaluate_loadout_for_target(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &AutoEquipTarget,
    skill_id: &str,
    loadout: &SkillLoadout,
    trials: usize,
    cache: Option<&MicroBracketCache>,
) -> LoadoutMetrics {
    match target {
        AutoEquipTarget::Combat(ct) => {
            // 1. Exact analytical Auto-Eat safety check (instant!)
            let mut analytical_lethal = false;
            let mut worst_safety_margin = f64::INFINITY;

            match ct {
                CombatTarget::Enemy(eid) => {
                    if let Some(sum) =
                        build_encounter_summary(catalog, profile, loadout, eid, None, false)
                    {
                        analytical_lethal |= sum.lethal_oneshot_warning;
                        worst_safety_margin = worst_safety_margin
                            .min(sum.auto_eat_safe_max_hit - sum.enemy_worst_case_hit as f64);
                    }
                }
                CombatTarget::EnemyInArea { enemy_id, area_id } => {
                    if let Some(sum) = build_encounter_summary(
                        catalog,
                        profile,
                        loadout,
                        enemy_id,
                        Some(area_id),
                        false,
                    ) {
                        analytical_lethal |= sum.lethal_oneshot_warning;
                        worst_safety_margin = worst_safety_margin
                            .min(sum.auto_eat_safe_max_hit - sum.enemy_worst_case_hit as f64);
                    }
                }
                CombatTarget::Dungeon(did) => {
                    if let Some(d) = catalog.dungeons.get(did) {
                        for wave in &d.waves {
                            for we in &wave.enemies {
                                if let Some(sum) = build_encounter_summary(
                                    catalog,
                                    profile,
                                    loadout,
                                    &we.enemy_id,
                                    Some(did),
                                    false,
                                ) {
                                    analytical_lethal |= sum.lethal_oneshot_warning;
                                    worst_safety_margin = worst_safety_margin.min(
                                        sum.auto_eat_safe_max_hit - sum.enemy_worst_case_hit as f64,
                                    );
                                }
                            }
                        }
                    }
                }
                CombatTarget::SlayerMaster(_) => {}
            }
            if !worst_safety_margin.is_finite() {
                worst_safety_margin = 0.0;
            }

            // 2. Empirical combat trials (cached via MicroBracketCache!)
            let cfg = CombatSimConfig {
                progression_mode: ProgressionMode::FrozenSnapshot,
                stop_on_death: true,
                max_duration_hours: 1.0,
                time_weather: Some(profile.time_weather.clone()),
                ..CombatSimConfig::default()
            };
            let n = trials.max(1) as f64;
            let mut kph_sum = 0.0;
            let mut xp_sum = 0.0;
            let mut gp_sum = 0.0;
            let mut deaths = 0usize;
            let mut lethal = analytical_lethal;

            for t in 0..trials.max(1) {
                let mut rng = Xoshiro256PlusPlus::seed_from_u64(
                    EVAL_SEED.wrapping_add((t as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
                );
                let res = simulate_combat_trial_with_config(
                    catalog,
                    profile,
                    loadout,
                    ct,
                    CombatStopCondition::DurationHours(0.5),
                    cache,
                    &cfg,
                    &mut rng,
                );
                kph_sum += if matches!(ct, CombatTarget::Dungeon(_)) {
                    res.dungeon_clears_per_hr
                } else {
                    res.kills_per_hr
                };
                let h = res.elapsed_hours.max(1e-6);
                xp_sum += res.xp_gained.values().sum::<f64>() / h;
                let mut net_gp = 0.0;
                for (iid, &q) in &res.items_looted {
                    net_gp += q as f64 * item_sell_price_gp(catalog, iid);
                }
                for (cid, &q) in &res.currency_looted {
                    if is_gp_currency(cid) {
                        net_gp += q as f64;
                    }
                }
                if res.food_consumed > 0
                    && let Some(f) = &loadout.food
                {
                    net_gp -=
                        res.food_consumed as f64 * item_opportunity_value_gp(catalog, &f.item_id);
                }
                if res.ammo_consumed > 0
                    && let Some(a) = &loadout.ammo
                {
                    net_gp -=
                        res.ammo_consumed as f64 * item_opportunity_value_gp(catalog, &a.item_id);
                }
                for (rid, &q) in &res.runes_consumed {
                    net_gp -= q as f64 * item_opportunity_value_gp(catalog, rid);
                }
                for (cid, &q) in &res.consumables_consumed {
                    net_gp -= q as f64 * item_opportunity_value_gp(catalog, cid);
                }
                gp_sum += net_gp / h;
                if res.deaths > 0 {
                    deaths += 1;
                }
                lethal |= res.lethal_oneshot_warning;
            }

            LoadoutMetrics {
                xp_per_hr: xp_sum / n,
                net_gp_per_hr: gp_sum / n,
                actions_per_hr: kph_sum / n,
                death_probability: deaths as f64 / n,
                lethal_oneshot_warning: lethal,
                safety_margin_hp: worst_safety_margin,
            }
        }
        AutoEquipTarget::SkillAction(st) => {
            let cfg = SkillSimConfig {
                stop_condition: StopCondition::DurationHours(0.5),
                progression_mode: ProgressionMode::FrozenSnapshot,
                max_duration_hours: 1.0,
                enforce_ingredient_stock: false,
                stop_on_death: true,
                time_weather: Some(profile.time_weather.clone()),
                ..SkillSimConfig::default()
            };
            let n = trials.max(1) as f64;
            let mut xp_sum = 0.0;
            let mut gp_sum = 0.0;
            let mut act_sum = 0.0;
            let mut deaths = 0usize;

            for t in 0..trials.max(1) {
                let mut rng = Xoshiro256PlusPlus::seed_from_u64(
                    EVAL_SEED.wrapping_add((t as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
                );
                let res = simulate_skill_trial(catalog, profile, loadout, st, &cfg, &mut rng);
                let h = res.elapsed_hours.max(1e-6);
                let target_xp = res
                    .xp_gained
                    .get(st.skill_id())
                    .copied()
                    .unwrap_or_else(|| res.xp_gained.values().sum());
                xp_sum += target_xp / h;
                act_sum += res.actions_completed as f64 / h;
                let mut net_gp = 0.0;
                for (iid, &q) in res
                    .items_produced
                    .iter()
                    .chain(res.byproducts_produced.iter())
                {
                    net_gp += q as f64 * item_sell_price_gp(catalog, iid);
                }
                for (cid, &q) in &res.currency_gained {
                    if is_gp_currency(cid) {
                        net_gp += q as f64;
                    }
                }
                for (cid, &q) in &res.currency_spent {
                    if is_gp_currency(cid) {
                        net_gp -= q as f64;
                    }
                }
                for (iid, &q) in &res.ingredients_consumed {
                    net_gp -= q as f64 * item_opportunity_value_gp(catalog, iid);
                }
                for (cid, &q) in &res.consumables_consumed {
                    net_gp -= q as f64 * item_opportunity_value_gp(catalog, cid);
                }
                if res.food_consumed > 0
                    && let Some(f) = &loadout.food
                    && !res.consumables_consumed.contains_key(&f.item_id)
                {
                    net_gp -=
                        res.food_consumed as f64 * item_opportunity_value_gp(catalog, &f.item_id);
                }
                gp_sum += net_gp / h;
                if res.deaths > 0 {
                    deaths += 1;
                }
            }

            LoadoutMetrics {
                xp_per_hr: xp_sum / n,
                net_gp_per_hr: gp_sum / n,
                actions_per_hr: act_sum / n,
                death_probability: deaths as f64 / n,
                lethal_oneshot_warning: deaths > 0,
                safety_margin_hp: 0.0,
            }
        }
        AutoEquipTarget::Passive(pt) => {
            let mut demand = PassiveDemand {
                demand_id: "auto_equip".to_string(),
                target: pt.clone(),
                target_quantity: 20,
                ..PassiveDemand::farming("", 20)
            };
            demand.loadout_override = Some(loadout.clone());
            let plan =
                partition_passive_slots(catalog, profile, &[demand], &profile.afk_schedule, false);
            let mut rng = Xoshiro256PlusPlus::seed_from_u64(EVAL_SEED);
            let res = simulate_passive_trial(catalog, profile, &plan, &mut rng);
            let h = res.passive_wall_hours.max(1e-6);
            let xp = res.xp_by_skill.values().sum::<f64>() / h;
            let mut net_gp = -(res.direct_gp_cost as f64);
            for (iid, &q) in res.products.iter().chain(res.byproducts.iter()) {
                net_gp += q as f64 * item_sell_price_gp(catalog, iid);
            }
            for (iid, &q) in &res.ingredients_consumed {
                net_gp -= q as f64 * item_opportunity_value_gp(catalog, iid);
            }
            let harvests = res.harvests_completed.values().copied().sum::<u64>() as f64;
            LoadoutMetrics {
                xp_per_hr: xp,
                net_gp_per_hr: net_gp / h,
                actions_per_hr: harvests / h,
                death_probability: 0.0,
                lethal_oneshot_warning: false,
                safety_margin_hp: 0.0,
            }
        }
        AutoEquipTarget::Chain(req) => {
            let mut mod_req = (**req).clone();
            mod_req
                .profile
                .skill_loadouts
                .insert(skill_id.to_string(), loadout.clone());
            mod_req.stage1_trials = trials.max(4);
            mod_req.stage2_trials = mod_req.stage1_trials;
            let Ok(plan) = resolve_dag_plan(catalog, &mod_req, cache) else {
                return LoadoutMetrics::default();
            };
            let mut samples = Vec::with_capacity(mod_req.stage1_trials);
            for t in 0..mod_req.stage1_trials {
                samples.push(simulate_chain_trial(
                    catalog,
                    &mod_req,
                    &plan,
                    cache,
                    EVAL_SEED.wrapping_add(t as u64),
                    false,
                ));
            }
            let rep = aggregate_chain_trials(catalog, &mod_req, &plan, &samples, 1);
            LoadoutMetrics {
                xp_per_hr: rep.effective_target_xp_per_hr,
                net_gp_per_hr: rep.true_net_gp_per_hr,
                actions_per_hr: if rep.denominator_hours > 1e-9 {
                    rep.output_quantity / rep.denominator_hours
                } else {
                    0.0
                },
                death_probability: rep.death_probability,
                lethal_oneshot_warning: rep.lethal_oneshot_warning,
                safety_margin_hp: 0.0,
            }
        }
    }
}

/// Evaluates owned Equipment + Toolbelt slots + all 42 Equipment Set Bonuses explicitly against
/// `target` for `goal`. Consumables (`food`, `potion`, `ammo`, `prayers`, `magic_spell`,
/// `magic_imbuement`, `bait`, `trap`, `extra_consumables`) remain untouched unless
/// `include_consumables == true`.
pub fn auto_equip_best_owned(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    target: &AutoEquipTarget,
    goal: AutoEquipGoal,
    include_consumables: bool,
    cache: Option<&MicroBracketCache>,
) -> AutoEquipResult {
    let lookup = catalog.acquisition_index.lookup();
    let (skill_id, mut base_loadout) =
        target_skill_and_base_loadout(catalog, profile, target, cache);
    strip_disabled_slots(&mut base_loadout);

    let search_trials = if matches!(target, AutoEquipTarget::Combat(_)) {
        4
    } else {
        2
    };
    let verify_trials = if matches!(target, AutoEquipTarget::Combat(_)) {
        16
    } else {
        4
    };

    let mut candidates_evaluated = 0usize;
    let baseline = evaluate_loadout_for_target(
        catalog,
        profile,
        target,
        &skill_id,
        &base_loadout,
        verify_trials,
        cache,
    );
    candidates_evaluated += 1;

    // 1. Collect all owned & unlocked Equipment candidates per live unlocked EquipmentSlot
    let set_member_ids: BTreeSet<&str> = catalog
        .equipment_set_bonuses
        .values()
        .flat_map(|s| s.items.iter().map(String::as_str))
        .collect();

    let mut equip_candidates: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (slot_id, slot_def) in &catalog.equipment_slots {
        if DISABLED_SLOT_IDS.contains(&slot_id.as_str()) {
            continue;
        }
        if !evaluate_requirements_with_lookup(&slot_def.unlock_requirements, profile, lookup)
            .is_unlocked()
        {
            continue;
        }
        let mut items_for_slot: Vec<(String, f64, bool)> = Vec::new();
        for item in catalog.items.values() {
            let Some(eq) = &item.capabilities.equipment else {
                continue;
            };
            if eq.equipment_type != slot_def.fits_type {
                continue;
            }
            if is_consumable_equipment(item) && !include_consumables {
                continue;
            }
            let already_equipped = base_loadout.equipment.get(slot_id) == Some(&item.id);
            if !profile.owned_pool.is_owned(&item.id) && !already_equipped {
                continue;
            }
            if !evaluate_requirements_with_lookup(&eq.requirements, profile, lookup).is_unlocked() {
                continue;
            }
            let is_set = set_member_ids.contains(item.id.as_str());
            items_for_slot.push((item.id.clone(), quick_item_heuristic(item, goal), is_set));
        }
        if items_for_slot.is_empty() {
            continue;
        }
        items_for_slot.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        // Keep top MAX_CANDIDATES_PER_SLOT + all set members + currently equipped item
        let mut pruned: Vec<String> = Vec::new();
        for (idx, (id, _, is_set)) in items_for_slot.into_iter().enumerate() {
            let is_cur = base_loadout.equipment.get(slot_id) == Some(&id);
            if idx < MAX_CANDIDATES_PER_SLOT || is_set || is_cur {
                pruned.push(id);
            }
        }
        equip_candidates.insert(slot_id.clone(), pruned);
    }

    // 2. Collect all owned & unlocked Toolbelt candidates per matching ToolbeltSlot
    let mut toolbelt_candidates: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut potion_candidates: Vec<String> = Vec::new();

    for (slot_id, slot_def) in &catalog.toolbelt_slots {
        if let Some(slot_skill) = &slot_def.skill_id
            && slot_skill != &skill_id
        {
            continue;
        }
        if !evaluate_requirements_with_lookup(&slot_def.unlock_requirements, profile, lookup)
            .is_unlocked()
        {
            continue;
        }
        let is_potion_slot = slot_id.contains("Potion") || slot_def.fits_type.contains("Potion");
        if is_potion_slot && !include_consumables {
            continue;
        }
        let mut items_for_slot: Vec<(String, f64, bool)> = Vec::new();
        for item in catalog.items.values() {
            let Some(tb) = &item.capabilities.toolbelt else {
                continue;
            };
            if tb.fits_in_slot != slot_def.fits_type && tb.fits_in_slot != *slot_id {
                continue;
            }
            let is_cons = is_consumable_toolbelt(item, slot_id);
            if is_cons && !include_consumables {
                continue;
            }
            let already_equipped = base_loadout.toolbelt.get(slot_id) == Some(&item.id)
                || base_loadout
                    .potion
                    .as_ref()
                    .is_some_and(|p| p.item_id == item.id);
            if !profile.owned_pool.is_owned(&item.id) && !already_equipped {
                continue;
            }
            if is_cons && profile.owned_pool.consumable_quantity(&item.id) == 0 && !already_equipped
            {
                continue;
            }
            if !evaluate_requirements_with_lookup(&tb.requirements, profile, lookup).is_unlocked() {
                continue;
            }
            if is_potion_slot {
                if !potion_candidates.contains(&item.id) {
                    potion_candidates.push(item.id.clone());
                }
            } else {
                let is_set = set_member_ids.contains(item.id.as_str());
                items_for_slot.push((item.id.clone(), quick_item_heuristic(item, goal), is_set));
            }
        }
        if !items_for_slot.is_empty() {
            items_for_slot.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let pruned: Vec<String> = items_for_slot
                .into_iter()
                .enumerate()
                .filter(|(idx, (id, _, is_set))| {
                    *idx < MAX_CANDIDATES_PER_SLOT
                        || *is_set
                        || base_loadout.toolbelt.get(slot_id) == Some(id)
                })
                .map(|(_, (id, _, _))| id)
                .collect();
            toolbelt_candidates.insert(slot_id.clone(), pruned);
        }
    }

    // 3. Collect owned Food candidates when `include_consumables == true`
    let mut food_candidates: Vec<String> = Vec::new();
    if include_consumables {
        let mut foods: Vec<(String, i64)> = catalog
            .items
            .values()
            .filter_map(|it| {
                let f = it.capabilities.food.as_ref()?;
                let qty = profile.owned_pool.consumable_quantity(&it.id);
                let is_cur = base_loadout
                    .food
                    .as_ref()
                    .is_some_and(|c| c.item_id == it.id);
                if qty > 0 || is_cur {
                    Some((it.id.clone(), f.base_healing))
                } else {
                    None
                }
            })
            .collect();
        foods.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        food_candidates = foods.into_iter().take(10).map(|(id, _)| id).collect();
    }

    // 4. Construct explicit Equipment Set Bonus candidate group seeds (ALL 42 live sets!)
    let mut seeds: Vec<SkillLoadout> = vec![base_loadout.clone()];

    // Add Max-Defense seed for BestCombatSafeAutoEat so unsafe starting gear finds safety immediately
    if goal == AutoEquipGoal::BestCombatSafeAutoEat {
        let mut def_seed = base_loadout.clone();
        for (slot_id, cands) in &equip_candidates {
            if let Some(best_def) = cands
                .iter()
                .filter_map(|id| {
                    catalog
                        .items
                        .get(id)
                        .map(|it| (id, quick_defense_heuristic(it)))
                })
                .max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(a.0)))
                .filter(|(_, s)| *s > 0.0)
                .map(|(id, _)| id.clone())
            {
                equip_item_safely(catalog, &mut def_seed, slot_id, &best_def);
            }
        }
        seeds.push(def_seed);
    }

    // Explicit Set Bonus group seeds (equipment & toolbelt sets)
    let mut set_group_loadouts: Vec<SkillLoadout> = Vec::new();
    for set_bonus in catalog.equipment_set_bonuses.values() {
        let mut eq_pairs: Vec<(String, String)> = Vec::new();
        let mut tb_pairs: Vec<(String, String)> = Vec::new();
        let mut used_tb_slots: BTreeSet<String> = BTreeSet::new();
        let mut used_tb_items: BTreeSet<String> = BTreeSet::new();
        for item_id in &set_bonus.items {
            if let Some((slot_id, _)) = equip_candidates
                .iter()
                .find(|(_, ids)| ids.iter().any(|x| x == item_id))
            {
                eq_pairs.push((slot_id.clone(), item_id.clone()));
            } else if !used_tb_items.contains(item_id) {
                // Prefer the slot already holding `item_id` in `base_loadout` (if unused),
                // otherwise pick the first unused matching toolbelt slot so sibling utility slots
                // receive distinct set items without duplicating one item across two slots.
                let matched_slot = toolbelt_candidates
                    .iter()
                    .find(|(slot_id, ids)| {
                        !used_tb_slots.contains(*slot_id)
                            && base_loadout.toolbelt.get(*slot_id) == Some(item_id)
                            && ids.iter().any(|x| x == item_id)
                    })
                    .or_else(|| {
                        toolbelt_candidates.iter().find(|(slot_id, ids)| {
                            !used_tb_slots.contains(*slot_id) && ids.iter().any(|x| x == item_id)
                        })
                    })
                    .map(|(slot_id, _)| slot_id.clone());
                if let Some(slot_id) = matched_slot {
                    used_tb_slots.insert(slot_id.clone());
                    used_tb_items.insert(item_id.clone());
                    tb_pairs.push((slot_id, item_id.clone()));
                }
            }
        }
        let max_achievable = eq_pairs.len().max(tb_pairs.len()) as u32;
        let min_tier = set_bonus
            .bonuses
            .iter()
            .map(|t| t.item_count)
            .min()
            .unwrap_or(u32::MAX);
        if max_achievable >= min_tier {
            let mut set_seed = base_loadout.clone();
            for (slot_id, item_id) in &eq_pairs {
                equip_item_safely(catalog, &mut set_seed, slot_id, item_id);
            }
            for (slot_id, item_id) in &tb_pairs {
                if set_seed
                    .toolbelt
                    .iter()
                    .any(|(other_slot, other_id)| other_slot != slot_id && other_id == item_id)
                {
                    continue;
                }
                set_seed.toolbelt.insert(slot_id.clone(), item_id.clone());
            }
            set_group_loadouts.push(set_seed.clone());
            seeds.push(set_seed);
        }
    }

    // Deduplicate seeds and score all of them
    let mut unique_seeds: Vec<SkillLoadout> = Vec::new();
    for s in seeds {
        if !unique_seeds.contains(&s) {
            unique_seeds.push(s);
        }
    }

    let mut scored_seeds: Vec<(SkillLoadout, LoadoutMetrics)> =
        Vec::with_capacity(unique_seeds.len());
    for seed_lo in unique_seeds {
        let m = evaluate_loadout_for_target(
            catalog,
            profile,
            target,
            &skill_id,
            &seed_lo,
            search_trials,
            cache,
        );
        candidates_evaluated += 1;
        scored_seeds.push((seed_lo, m));
    }

    // Sort seeds best-first using `is_better_metrics`
    scored_seeds.sort_by(|a, b| {
        if is_better_metrics(goal, &a.1, &b.1) {
            std::cmp::Ordering::Less
        } else if is_better_metrics(goal, &b.1, &a.1) {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    });

    // 5. Coordinate ascent on top 4 seeds (slot-wise swaps + consumable swaps if enabled)
    let top_k = scored_seeds.len().min(4);
    let mut best_loadout = base_loadout.clone();
    let mut best_metrics = evaluate_loadout_for_target(
        catalog,
        profile,
        target,
        &skill_id,
        &best_loadout,
        search_trials,
        cache,
    );
    candidates_evaluated += 1;

    for (seed_lo, seed_m) in scored_seeds.into_iter().take(top_k) {
        let mut cur_lo = seed_lo;
        let mut cur_m = seed_m;

        for _pass in 0..2 {
            let mut improved = false;

            // Equipment slot-wise ascent
            for (slot_id, cands) in &equip_candidates {
                let mut best_slot_lo = cur_lo.clone();
                let mut best_slot_m = cur_m.clone();
                for item_id in cands {
                    if cur_lo.equipment.get(slot_id) == Some(item_id) {
                        continue;
                    }
                    let mut trial_lo = cur_lo.clone();
                    equip_item_safely(catalog, &mut trial_lo, slot_id, item_id);
                    let m = evaluate_loadout_for_target(
                        catalog,
                        profile,
                        target,
                        &skill_id,
                        &trial_lo,
                        search_trials,
                        cache,
                    );
                    candidates_evaluated += 1;
                    if is_better_metrics(goal, &m, &best_slot_m) {
                        best_slot_lo = trial_lo;
                        best_slot_m = m;
                    }
                }
                if best_slot_lo != cur_lo {
                    cur_lo = best_slot_lo;
                    cur_m = best_slot_m;
                    improved = true;
                }
            }

            // Toolbelt slot-wise ascent
            for (slot_id, cands) in &toolbelt_candidates {
                let mut best_slot_lo = cur_lo.clone();
                let mut best_slot_m = cur_m.clone();
                for item_id in cands {
                    if cur_lo.toolbelt.get(slot_id) == Some(item_id) {
                        continue;
                    }
                    if cur_lo
                        .toolbelt
                        .iter()
                        .any(|(other_slot, other_id)| other_slot != slot_id && other_id == item_id)
                    {
                        continue;
                    }
                    let mut trial_lo = cur_lo.clone();
                    trial_lo.toolbelt.insert(slot_id.clone(), item_id.clone());
                    let m = evaluate_loadout_for_target(
                        catalog,
                        profile,
                        target,
                        &skill_id,
                        &trial_lo,
                        search_trials,
                        cache,
                    );
                    candidates_evaluated += 1;
                    if is_better_metrics(goal, &m, &best_slot_m) {
                        best_slot_lo = trial_lo;
                        best_slot_m = m;
                    }
                }
                if best_slot_lo != cur_lo {
                    cur_lo = best_slot_lo;
                    cur_m = best_slot_m;
                    improved = true;
                }
            }

            // Optional consumables ascent ONLY when `include_consumables == true`
            if include_consumables {
                if !food_candidates.is_empty() {
                    let food_mode = base_loadout
                        .food
                        .as_ref()
                        .map_or(DepletionMode::Deplete, |f| f.depletion_mode);
                    let mut best_f_lo = cur_lo.clone();
                    let mut best_f_m = cur_m.clone();
                    for fid in &food_candidates {
                        if cur_lo.food.as_ref().is_some_and(|f| &f.item_id == fid) {
                            continue;
                        }
                        let mut trial_lo = cur_lo.clone();
                        trial_lo.food = Some(ConsumableSlotConfig::new(fid.clone(), food_mode));
                        let m = evaluate_loadout_for_target(
                            catalog,
                            profile,
                            target,
                            &skill_id,
                            &trial_lo,
                            search_trials,
                            cache,
                        );
                        candidates_evaluated += 1;
                        if is_better_metrics(goal, &m, &best_f_m) {
                            best_f_lo = trial_lo;
                            best_f_m = m;
                        }
                    }
                    if best_f_lo != cur_lo {
                        cur_lo = best_f_lo;
                        cur_m = best_f_m;
                        improved = true;
                    }
                }

                if !potion_candidates.is_empty() {
                    let pot_mode = base_loadout
                        .potion
                        .as_ref()
                        .map_or(DepletionMode::Infinite, |p| p.depletion_mode);
                    let mut best_p_lo = cur_lo.clone();
                    let mut best_p_m = cur_m.clone();
                    for pid in &potion_candidates {
                        if cur_lo.potion.as_ref().is_some_and(|p| &p.item_id == pid) {
                            continue;
                        }
                        let mut trial_lo = cur_lo.clone();
                        trial_lo.potion = Some(ConsumableSlotConfig::new(pid.clone(), pot_mode));
                        let m = evaluate_loadout_for_target(
                            catalog,
                            profile,
                            target,
                            &skill_id,
                            &trial_lo,
                            search_trials,
                            cache,
                        );
                        candidates_evaluated += 1;
                        if is_better_metrics(goal, &m, &best_p_m) {
                            best_p_lo = trial_lo;
                            best_p_m = m;
                        }
                    }
                    if best_p_lo != cur_lo {
                        cur_lo = best_p_lo;
                        cur_m = best_p_m;
                        improved = true;
                    }
                }
            }

            if !improved {
                break;
            }
        }

        if is_better_metrics(goal, &cur_m, &best_metrics) {
            best_loadout = cur_lo;
            best_metrics = cur_m;
        }
    }

    // Also ensure none of the full set-group candidates beat `best_loadout`
    for set_lo in set_group_loadouts {
        let mut trial_lo = set_lo;
        if include_consumables {
            trial_lo.food = best_loadout.food.clone();
            trial_lo.potion = best_loadout.potion.clone();
        }
        let m = evaluate_loadout_for_target(
            catalog,
            profile,
            target,
            &skill_id,
            &trial_lo,
            search_trials,
            cache,
        );
        candidates_evaluated += 1;
        if is_better_metrics(goal, &m, &best_metrics) {
            best_loadout = trial_lo;
            best_metrics = m;
        }
    }

    // Strict invariant: if `!include_consumables`, guarantee consumables/prayers/spells are bit-for-bit preserved!
    if !include_consumables {
        best_loadout.food = base_loadout.food.clone();
        best_loadout.potion = base_loadout.potion.clone();
        best_loadout.bait = base_loadout.bait.clone();
        best_loadout.trap = base_loadout.trap.clone();
        best_loadout.ammo = base_loadout.ammo.clone();
        best_loadout.extra_consumables = base_loadout.extra_consumables.clone();
        best_loadout.prayers = base_loadout.prayers.clone();
        best_loadout.magic_spell = base_loadout.magic_spell.clone();
        best_loadout.magic_imbuement = base_loadout.magic_imbuement.clone();
    }
    strip_disabled_slots(&mut best_loadout);

    // Final high-confidence verification pass on recommended loadout
    let recommended = evaluate_loadout_for_target(
        catalog,
        profile,
        target,
        &skill_id,
        &best_loadout,
        verify_trials,
        cache,
    );
    candidates_evaluated += 1;

    // Build slot diffs
    let mut slot_diffs = Vec::new();
    let all_eq_slots: BTreeSet<&String> = base_loadout
        .equipment
        .keys()
        .chain(best_loadout.equipment.keys())
        .collect();
    for s in all_eq_slots {
        let prev = base_loadout.equipment.get(s).cloned();
        let next = best_loadout.equipment.get(s).cloned();
        if prev != next {
            slot_diffs.push(AutoEquipSlotDiff {
                category: "Equipment".to_string(),
                slot_id: s.clone(),
                previous_item_id: prev,
                recommended_item_id: next,
            });
        }
    }
    let all_tb_slots: BTreeSet<&String> = base_loadout
        .toolbelt
        .keys()
        .chain(best_loadout.toolbelt.keys())
        .collect();
    for s in all_tb_slots {
        let prev = base_loadout.toolbelt.get(s).cloned();
        let next = best_loadout.toolbelt.get(s).cloned();
        if prev != next {
            slot_diffs.push(AutoEquipSlotDiff {
                category: "Toolbelt".to_string(),
                slot_id: s.clone(),
                previous_item_id: prev,
                recommended_item_id: next,
            });
        }
    }

    let mut consumables_modified = false;
    if base_loadout.food != best_loadout.food {
        consumables_modified = true;
        slot_diffs.push(AutoEquipSlotDiff {
            category: "Food".to_string(),
            slot_id: "Food".to_string(),
            previous_item_id: base_loadout.food.as_ref().map(|f| f.item_id.clone()),
            recommended_item_id: best_loadout.food.as_ref().map(|f| f.item_id.clone()),
        });
    }
    if base_loadout.potion != best_loadout.potion {
        consumables_modified = true;
        slot_diffs.push(AutoEquipSlotDiff {
            category: "Potion".to_string(),
            slot_id: "Potion".to_string(),
            previous_item_id: base_loadout.potion.as_ref().map(|p| p.item_id.clone()),
            recommended_item_id: best_loadout.potion.as_ref().map(|p| p.item_id.clone()),
        });
    }

    let mut warnings = Vec::new();
    if goal == AutoEquipGoal::BestCombatSafeAutoEat
        && (recommended.death_probability > 0.0 || recommended.lethal_oneshot_warning)
    {
        warnings.push(
            "No owned equipment combination achieved 0% Auto-Eat death risk; returned safest available loadout."
                .to_string(),
        );
    }

    AutoEquipResult {
        goal,
        skill_id,
        active_set_bonuses: active_set_bonuses_for_loadout(catalog, &best_loadout),
        recommended_loadout: best_loadout,
        slot_diffs,
        baseline_xp_per_hr: baseline.xp_per_hr,
        baseline_net_gp_per_hr: baseline.net_gp_per_hr,
        baseline_actions_per_hr: baseline.actions_per_hr,
        baseline_death_probability: baseline.death_probability,
        baseline_lethal_oneshot_warning: baseline.lethal_oneshot_warning,
        recommended_xp_per_hr: recommended.xp_per_hr,
        recommended_net_gp_per_hr: recommended.net_gp_per_hr,
        recommended_actions_per_hr: recommended.actions_per_hr,
        recommended_death_probability: recommended.death_probability,
        recommended_lethal_oneshot_warning: recommended.lethal_oneshot_warning,
        delta_xp_per_hr: recommended.xp_per_hr - baseline.xp_per_hr,
        delta_net_gp_per_hr: recommended.net_gp_per_hr - baseline.net_gp_per_hr,
        delta_actions_per_hr: recommended.actions_per_hr - baseline.actions_per_hr,
        delta_death_probability: recommended.death_probability - baseline.death_probability,
        consumables_modified,
        candidates_evaluated,
        warnings,
    }
}
