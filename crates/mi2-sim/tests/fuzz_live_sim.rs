//! Deep structure-aware live-catalog `proptest` fuzzer and exhaustive catalog sweep
//! across combat, bracket caching, Slayer kit switching, all 11 skill engines, supply-chain
//! solver, AFK scheduler, Mastery Rush, Auto-Equip, Quests, Seeds, and Rankings cache parity.
//!
//! Run default:
//!   cargo test --offline --release -p mi2-sim --features verify-stat-selection --test fuzz_live_sim
//! Run deep fuzz:
//!   MI2_FUZZ_CASES=500 cargo test --offline --release -p mi2-sim --features verify-stat-selection --test fuzz_live_sim -- --nocapture

#[path = "support/real_catalog.rs"]
mod real_catalog;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use mi2_data::GameCatalog;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout,
};
use mi2_sim::chain::{
    CalcMode, ChainRequest, ChainTarget, NodeReport, ObjectiveMetric, RateDenominator,
};
use mi2_sim::combat::{
    CombatSimConfig, CombatStopCondition, CombatTarget, MicroBracketCache,
    analytical_encounter_estimate, build_encounter_summary, loadout_has_compatible_ammo,
    simulate_combat_trial_with_config,
};
use mi2_sim::mastery::{MasteryRushRequest, MasteryRushTaskRow, plan_mastery_rush};
use mi2_sim::optimizer::{AutoEquipGoal, AutoEquipTarget, auto_equip_best_owned};
use mi2_sim::passive::{PassiveDemand, partition_passive_slots, simulate_passive_trial};
use mi2_sim::planner::{Goal, PlannerRequest, Route, plan_route};
use mi2_sim::quests::{QuestProgressionRequest, plan_quest_progression};
use mi2_sim::runner::{
    CombatLabRequest, RankingSimOptions, SimError, SimJobToken, SimRunner, UpgradeRoiRequest,
};
use mi2_sim::seeds::{SeedFinderRequest, SeedTargetQty, list_farming_seeds, plan_seed_finder};
use mi2_sim::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, simulate_skill_trial,
    standard_xp_for_level,
};
use mi2_sim::stats::{ModifierContext, compute_player_max_hp};
use mi2_sim::thieving_advisor::evaluate_thieving_advisory;
use proptest::prelude::*;
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;

fn proptest_cfg(default_cases: u32, max_cases: u32) -> ProptestConfig {
    let cases = std::env::var("MI2_FUZZ_CASES")
        .or_else(|_| std::env::var("PROPTEST_CASES"))
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(default_cases)
        .min(max_cases);
    ProptestConfig {
        cases,
        failure_persistence: None,
        ..ProptestConfig::default()
    }
}

struct LivePools {
    melee_weapons: Vec<String>,
    ranged_weapons: Vec<(String, String)>, // (weapon_id, required_ammo_type)
    ammo_by_type: BTreeMap<String, Vec<String>>,
    thrown_weapons: Vec<String>,
    magic_weapons: Vec<String>,
    magic_spells: Vec<String>,
    imbuements: Vec<String>,
    prayers: Vec<(String, String)>, // (slot_id, prayer_id)
    armor_by_slot: BTreeMap<String, Vec<String>>,
    food_items: Vec<String>,
    potions: Vec<String>,
    baits: Vec<String>,
    traps: Vec<String>,
    toolbelt_by_slot: BTreeMap<String, Vec<String>>,
    enemies: Vec<String>,
    enemies_in_area: Vec<(String, String)>,
    dungeons: Vec<String>,
    slayer_masters: Vec<String>,
    skills_by_kind: Vec<Vec<SkillActionTarget>>, // 11 buckets matching SkillActionTarget
    all_skill_targets: Vec<SkillActionTarget>,
    chain_targets: Vec<ChainTarget>,
    mastery_skills: Vec<String>,
    seed_ids: Vec<String>,
    farming_recipes: Vec<String>,
    grain_mill_recipes: Vec<String>,
    ranching_animals: Vec<String>,
    craft_items: Vec<String>,
    all_items: Vec<String>,
}

fn live_pools() -> Option<&'static LivePools> {
    static POOLS: OnceLock<Option<LivePools>> = OnceLock::new();
    POOLS
        .get_or_init(|| {
            let catalog = real_catalog::real_catalog()?;
            Some(build_pools(catalog))
        })
        .as_ref()
}

fn is_two_handed(catalog: &GameCatalog, item_id: &str) -> bool {
    catalog
        .items
        .get(item_id)
        .and_then(|it| it.capabilities.equipment.as_ref())
        .is_some_and(|eq| eq.occupies_slots.len() > 1)
}

fn build_pools(catalog: &GameCatalog) -> LivePools {
    let mut melee_weapons = Vec::new();
    let mut ranged_weapons = Vec::new();
    let mut ammo_by_type: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut thrown_weapons = Vec::new();
    let mut magic_weapons = Vec::new();
    let mut armor_by_slot: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut food_items = Vec::new();
    let mut potions = Vec::new();
    let mut baits = Vec::new();
    let mut traps = Vec::new();
    let mut toolbelt_by_slot: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for (id, item) in &catalog.items {
        if item.capabilities.food.is_some() {
            food_items.push(id.clone());
        }
        if let Some(tb) = &item.capabilities.toolbelt {
            let slot_lower = tb.fits_in_slot.to_ascii_lowercase();
            if slot_lower.contains("potion") {
                potions.push(id.clone());
            } else if slot_lower.contains("bait") {
                baits.push(id.clone());
            } else if slot_lower.contains("trap") {
                traps.push(id.clone());
            }
            toolbelt_by_slot
                .entry(tb.fits_in_slot.clone())
                .or_default()
                .push(id.clone());
        }
        if let Some(eq) = &item.capabilities.equipment {
            if let Some(ammo_type) = &eq.ammo_type {
                ammo_by_type
                    .entry(ammo_type.clone())
                    .or_default()
                    .push(id.clone());
            }
            if let Some(w) = &item.capabilities.weapon {
                let stances: Vec<&str> = catalog
                    .weapon_types
                    .get(&w.weapon_type)
                    .map(|wt| wt.stances.iter().map(String::as_str).collect())
                    .unwrap_or_default();
                let is_magic = stances.iter().any(|s| {
                    catalog
                        .attack_stances
                        .get(*s)
                        .is_some_and(|st| st.combat_style == "MelvorBase:Magic")
                });
                if let Some(req_ammo) = &w.required_ammo_type {
                    if eq.ammo_type.as_deref() == Some(req_ammo.as_str()) {
                        thrown_weapons.push(id.clone());
                    } else {
                        ranged_weapons.push((id.clone(), req_ammo.clone()));
                    }
                } else if is_magic {
                    magic_weapons.push(id.clone());
                } else {
                    melee_weapons.push(id.clone());
                }
            } else if eq.equipment_type != "MelvorBase:Weapon"
                && eq.equipment_type != "MelvorBase:Ammo"
            {
                armor_by_slot
                    .entry(eq.equipment_type.clone())
                    .or_default()
                    .push(id.clone());
            }
        }
    }

    ranged_weapons
        .retain(|(_, req_ammo)| ammo_by_type.get(req_ammo).is_some_and(|v| !v.is_empty()));

    let prayers: Vec<(String, String)> = catalog
        .prayers
        .iter()
        .map(|(id, p)| (p.fits_in_slot.clone(), id.clone()))
        .collect();

    let enemies: Vec<String> = catalog.enemies.keys().cloned().collect();
    let mut enemies_in_area = Vec::new();
    for (area_id, area) in &catalog.combat_areas {
        for eid in &area.enemies {
            if catalog.enemies.contains_key(eid) {
                enemies_in_area.push((eid.clone(), area_id.clone()));
            }
        }
    }
    let dungeons: Vec<String> = catalog.dungeons.keys().cloned().collect();
    let slayer_masters: Vec<String> = catalog.slayer_masters.keys().cloned().collect();

    let wc: Vec<SkillActionTarget> = catalog
        .woodcutting_recipes
        .keys()
        .map(|id| SkillActionTarget::Woodcutting {
            recipe_id: id.clone(),
        })
        .collect();
    let mi: Vec<SkillActionTarget> = catalog
        .mining_recipes
        .keys()
        .map(|id| SkillActionTarget::Mining {
            recipe_id: id.clone(),
        })
        .collect();
    let fi: Vec<SkillActionTarget> = catalog
        .fishing_recipes
        .keys()
        .map(|id| SkillActionTarget::Fishing {
            recipe_id: id.clone(),
            priority_product_id: None,
        })
        .collect();
    let ar: Vec<SkillActionTarget> = catalog
        .artisan_recipes
        .iter()
        .map(|(id, r)| SkillActionTarget::Artisan {
            skill_id: r.skill_id.clone(),
            recipe_id: id.clone(),
            alternative_reward_mode_id: None,
        })
        .collect();
    let co: Vec<SkillActionTarget> = catalog
        .cooking_recipes
        .keys()
        .map(|id| SkillActionTarget::Cooking {
            recipe_id: id.clone(),
        })
        .collect();
    let he: Vec<SkillActionTarget> = catalog
        .herblore_recipes
        .keys()
        .map(|id| SkillActionTarget::Herblore {
            recipe_id: id.clone(),
        })
        .collect();
    let fm: Vec<SkillActionTarget> = catalog
        .firemaking_recipes
        .keys()
        .map(|id| SkillActionTarget::Firemaking {
            recipe_id: id.clone(),
        })
        .collect();
    let hu: Vec<SkillActionTarget> = catalog
        .hunting_animals
        .keys()
        .map(|id| SkillActionTarget::Hunting {
            animal_id: id.clone(),
        })
        .collect();
    let mut ag = Vec::new();
    for (cid, course) in &catalog.agility_courses {
        for pid in &course.paths {
            if catalog.agility_course_paths.contains_key(pid) {
                ag.push(SkillActionTarget::Agility {
                    course_id: cid.clone(),
                    path_id: pid.clone(),
                });
            }
        }
    }
    let th: Vec<SkillActionTarget> = catalog
        .thieving_recipes
        .keys()
        .map(|id| SkillActionTarget::Thieving {
            recipe_id: id.clone(),
        })
        .collect();
    let ast: Vec<SkillActionTarget> = catalog
        .astrology_constellations
        .keys()
        .map(|id| SkillActionTarget::Astrology {
            constellation_id: id.clone(),
        })
        .collect();

    let skills_by_kind = vec![wc, mi, fi, ar, co, he, fm, hu, ag, th, ast];
    let all_skill_targets: Vec<SkillActionTarget> =
        skills_by_kind.iter().flatten().cloned().collect();

    let all_items: Vec<String> = catalog.items.keys().cloned().collect();
    let all_currencies: Vec<String> = [
        "MelvorBase:GoldPieces",
        "MelvorBase:SlayerCoins",
        "MelvorBase:PrayerPoints",
    ]
    .into_iter()
    .filter(|c| catalog.currencies.contains_key(*c))
    .map(str::to_owned)
    .collect();

    let mut chain_targets = Vec::new();
    for id in all_items.iter().step_by((all_items.len() / 60).max(1)) {
        chain_targets.push(ChainTarget::Item {
            item_id: id.clone(),
        });
    }
    for c in &all_currencies {
        chain_targets.push(ChainTarget::Currency {
            currency_id: c.clone(),
        });
    }
    for t in all_skill_targets
        .iter()
        .step_by((all_skill_targets.len() / 44).max(1))
    {
        chain_targets.push(ChainTarget::SkillAction(t.clone()));
    }
    for e in enemies.iter().step_by((enemies.len() / 16).max(1)) {
        chain_targets.push(ChainTarget::Combat(CombatTarget::Enemy(e.clone())));
    }
    for d in dungeons.iter().take(6) {
        chain_targets.push(ChainTarget::Combat(CombatTarget::Dungeon(d.clone())));
    }
    for m in &slayer_masters {
        chain_targets.push(ChainTarget::Combat(CombatTarget::SlayerMaster(m.clone())));
    }

    let mastery_skills: Vec<String> = catalog
        .mastery_guild_tasks
        .values()
        .filter_map(|t| t.skill_id.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let seed_ids: Vec<String> = list_farming_seeds(catalog, &PlayerProfile::default())
        .into_iter()
        .map(|s| s.item_id)
        .collect();
    let farming_recipes: Vec<String> = catalog.farming_recipes.keys().cloned().collect();
    let grain_mill_recipes: Vec<String> = catalog.grain_mill_recipes.keys().cloned().collect();
    let ranching_animals: Vec<String> = catalog.ranching_animals.keys().cloned().collect();
    let craft_items: Vec<String> = catalog
        .artisan_recipes
        .values()
        .filter_map(|r| r.products.first().map(|p| p.item_id.clone()))
        .chain(
            catalog
                .cooking_recipes
                .values()
                .filter_map(|r| r.products.first().map(|p| p.item_id.clone())),
        )
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    LivePools {
        melee_weapons,
        ranged_weapons,
        ammo_by_type,
        thrown_weapons,
        magic_weapons,
        magic_spells: catalog.magic_spells.keys().cloned().collect(),
        imbuements: catalog.imbuements.keys().cloned().collect(),
        prayers,
        armor_by_slot,
        food_items,
        potions,
        baits,
        traps,
        toolbelt_by_slot,
        enemies,
        enemies_in_area,
        dungeons,
        slayer_masters,
        skills_by_kind,
        all_skill_targets,
        chain_targets,
        mastery_skills,
        seed_ids,
        farming_recipes,
        grain_mill_recipes,
        ranching_animals,
        craft_items,
        all_items,
    }
}

fn depletion_mode_from(v: u8) -> DepletionMode {
    match v % 3 {
        0 => DepletionMode::Deplete,
        1 => DepletionMode::SelfSustain,
        _ => DepletionMode::Infinite,
    }
}

fn set_levels(catalog: &GameCatalog, profile: &mut PlayerProfile, level: u32) {
    let xp = standard_xp_for_level(level);
    for sid in catalog.skills.keys() {
        profile.set_skill_progress(sid, level, xp);
    }
    profile.set_skill_progress(
        "MelvorBase:Hitpoints",
        level.max(10),
        standard_xp_for_level(level.max(10)),
    );
}

fn populate_bank_tier(catalog: &GameCatalog, profile: &mut PlayerProfile, tier: u8) {
    match tier % 3 {
        0 => {
            // Empty bank
        }
        1 => {
            // Partial bank
            profile
                .owned_pool
                .set_currency("MelvorBase:GoldPieces", 25_000);
            profile
                .owned_pool
                .set_currency("MelvorBase:PrayerPoints", 500);
            for (i, id) in catalog.items.keys().enumerate() {
                if i % 3 == 0 {
                    profile.owned_pool.set_bank_quantity(id, 25);
                    profile.owned_pool.set_consumable_quantity(id, 25);
                    profile.owned_pool.owned_items.insert(id.clone());
                }
            }
        }
        _ => {
            // Stocked bank
            profile.completed_quests = catalog.quests.keys().cloned().collect();
            profile.unlocked_farming_plots = catalog.farming_plots.keys().cloned().collect();
            profile.unlocked_ranching_lands = catalog.ranching_lands.keys().cloned().collect();
            profile
                .owned_pool
                .set_currency("MelvorBase:GoldPieces", 10_000_000);
            profile
                .owned_pool
                .set_currency("MelvorBase:PrayerPoints", 100_000);
            for id in catalog.items.keys() {
                profile.owned_pool.set_bank_quantity(id, 1_000);
                profile.owned_pool.set_consumable_quantity(id, 1_000);
                profile.owned_pool.owned_items.insert(id.clone());
            }
        }
    }
}

fn first_valid_stance(catalog: &GameCatalog, weapon_id: &str) -> Option<String> {
    let wt_id = catalog
        .items
        .get(weapon_id)?
        .capabilities
        .weapon
        .as_ref()?
        .weapon_type
        .as_str();
    catalog.weapon_types.get(wt_id)?.stances.first().cloned()
}

fn resolve_ammo_for_test(catalog: &GameCatalog, loadout: &SkillLoadout) -> Option<String> {
    let req_ammo = loadout
        .equipment
        .get("MelvorBase:Weapon")
        .and_then(|id| catalog.items.get(id))
        .and_then(|it| it.capabilities.weapon.as_ref())
        .and_then(|w| w.required_ammo_type.as_deref())?;
    for slot in ["MelvorBase:Weapon", "MelvorBase:Ammo"] {
        if let Some(id) = loadout.equipment.get(slot)
            && catalog
                .items
                .get(id)
                .and_then(|it| it.capabilities.equipment.as_ref())
                .and_then(|eq| eq.ammo_type.as_deref())
                == Some(req_ammo)
        {
            return Some(id.clone());
        }
    }
    None
}

fn ammo_depletes_for_test(catalog: &GameCatalog, loadout: &SkillLoadout, item_id: &str) -> bool {
    if let Some(cfg) = &loadout.ammo
        && cfg.item_id == item_id
    {
        return cfg.enabled && cfg.depletion_mode == DepletionMode::Deplete;
    }
    if let Some(cfg) = loadout
        .extra_consumables
        .values()
        .find(|c| c.item_id == item_id)
    {
        return cfg.enabled && cfg.depletion_mode == DepletionMode::Deplete;
    }
    resolve_ammo_for_test(catalog, loadout).as_deref() == Some(item_id)
}

fn assert_finite_node(node: &NodeReport, label: &str) {
    assert!(
        node.active_hours.is_finite() && node.active_hours >= 0.0,
        "{label}: bad active_hours={}",
        node.active_hours
    );
    assert!(
        node.passive_wall_hours.is_finite() && node.passive_wall_hours >= 0.0,
        "{label}: bad passive_wall_hours={}",
        node.passive_wall_hours
    );
    assert!(
        node.qty_demanded.is_finite() && node.qty_demanded >= 0.0,
        "{label}: bad qty_demanded={}",
        node.qty_demanded
    );
    assert!(
        node.qty_produced.is_finite() && node.qty_produced >= 0.0,
        "{label}: bad qty_produced={}",
        node.qty_produced
    );
    for child in &node.children {
        assert_finite_node(child, label);
    }
}

fn check_mastery_row(skill_id: &str, row: &MasteryRushTaskRow, use_bank_stock: bool, is_rec: bool) {
    let est_ok = if is_rec {
        row.estimated_hours.is_finite() && row.estimated_hours >= 0.0
    } else {
        row.estimated_hours == -1.0
            || (row.estimated_hours.is_finite() && row.estimated_hours >= 0.0)
    };
    assert!(
        est_ok,
        "{skill_id} {}: bad estimated_hours={}",
        row.task_id, row.estimated_hours
    );
    let inc_ok = if is_rec {
        row.incremental_hours.is_finite() && row.incremental_hours >= 0.0
    } else {
        row.incremental_hours == -1.0
            || (row.incremental_hours.is_finite() && row.incremental_hours >= 0.0)
    };
    assert!(
        inc_ok,
        "{skill_id} {}: bad incremental_hours={}",
        row.task_id, row.incremental_hours
    );
    assert!(
        row.active_hours.is_finite() && row.active_hours >= 0.0,
        "{skill_id} {}: bad active_hours={}",
        row.task_id,
        row.active_hours
    );
    assert!(
        row.prep_hours.is_finite() && row.prep_hours >= 0.0,
        "{skill_id} {}: bad prep_hours={}",
        row.task_id,
        row.prep_hours
    );
    for b in &row.bank_inputs {
        assert!(
            b.qty_from_bank > 0 && b.qty_from_bank <= b.qty_needed,
            "{skill_id} {}: bad bank_input {:?} (from_bank={} needed={})",
            row.task_id,
            b.item_id,
            b.qty_from_bank,
            b.qty_needed
        );
    }
    for step in &row.prep_steps {
        assert!(
            !step.item_id.is_empty() && !step.source_label.is_empty(),
            "{skill_id} {}: empty item_id/source_label in prep_step",
            row.task_id
        );
        assert!(
            step.hours.is_finite() && step.hours >= 0.0,
            "{skill_id} {} {}: bad prep hours={}",
            row.task_id,
            step.item_id,
            step.hours
        );
        assert!(
            step.gp_cost.is_finite() && step.gp_cost >= 0.0,
            "{skill_id} {} {}: bad prep gp_cost={}",
            row.task_id,
            step.item_id,
            step.gp_cost
        );
        if !use_bank_stock {
            assert_eq!(
                step.qty_from_bank, 0,
                "{skill_id} {} {}: use_bank_stock=false leaked qty_from_bank={}",
                row.task_id, step.item_id, step.qty_from_bank
            );
            assert_ne!(
                step.kind, "bank",
                "{skill_id} {} {}: use_bank_stock=false emitted bank prep step",
                row.task_id, step.item_id
            );
        }
    }
    if !use_bank_stock {
        assert!(
            row.bank_inputs.is_empty(),
            "{skill_id} {}: use_bank_stock=false leaked bank_inputs={:?}",
            row.task_id,
            row.bank_inputs
        );
    }
    if is_rec {
        if skill_id != "MelvorBase:Ranching" {
            assert!(
                ((row.active_hours + row.prep_hours) - row.incremental_hours).abs() < 1e-3,
                "{skill_id} {}: active={} + prep={} != inc={}",
                row.task_id,
                row.active_hours,
                row.prep_hours,
                row.incremental_hours
            );
        }
        if row.prep_hours > 1e-5 {
            assert!(
                !row.prep_steps.is_empty(),
                "{skill_id} {}: prep_hours={} but prep_steps is empty",
                row.task_id,
                row.prep_hours
            );
        }
    }
}

fn available_bank(catalog: &GameCatalog, profile: &PlayerProfile, id: &str) -> u64 {
    if catalog.currencies.contains_key(id) || id == "MelvorBase:GoldPieces" || id == "MelvorBase:GP"
    {
        profile.owned_pool.currency(id).max(0) as u64
    } else {
        profile.owned_pool.consumable_quantity(id)
    }
}

fn check_mastery_report(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    skill_id: &str,
    use_bank_stock: bool,
    rep: &mi2_sim::mastery::MasteryRushReport,
) {
    assert!(
        rep.total_rush_hours.is_finite() && rep.total_rush_hours >= 0.0,
        "{skill_id}: bad total_rush_hours={}",
        rep.total_rush_hours
    );
    let mut sum_inc = 0.0;
    let mut earlier_produced: BTreeMap<String, u64> = BTreeMap::new();
    let mut linked_bank_inputs: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
    type PrepBankKey = (String, u8, Option<String>);
    let mut linked_prep_bank: BTreeMap<String, BTreeMap<PrepBankKey, u64>> = BTreeMap::new();
    for row in &rep.recommended_steps {
        check_mastery_row(skill_id, row, use_bank_stock, true);
        sum_inc += row.incremental_hours;
        if let Some(root) = &row.linked_chain_root_id {
            let bi = linked_bank_inputs.entry(root.clone()).or_default();
            for b in &row.bank_inputs {
                let used = bi.entry(b.item_id.clone()).or_default();
                *used += b.qty_from_bank;
                if use_bank_stock {
                    let avail = available_bank(catalog, profile, &b.item_id)
                        .saturating_add(earlier_produced.get(&b.item_id).copied().unwrap_or(0));
                    assert!(
                        *used <= avail,
                        "{skill_id} linked bundle {root}: bank_inputs double-counted {}: used={} > avail={avail}",
                        b.item_id,
                        *used
                    );
                }
            }
            let pb = linked_prep_bank.entry(root.clone()).or_default();
            for p in &row.prep_steps {
                if p.qty_from_bank > 0 {
                    let used = pb
                        .entry((p.item_id.clone(), p.depth, p.parent_item_id.clone()))
                        .or_default();
                    *used += p.qty_from_bank;
                    if use_bank_stock {
                        let avail = available_bank(catalog, profile, &p.item_id)
                            .saturating_add(earlier_produced.get(&p.item_id).copied().unwrap_or(0));
                        assert!(
                            *used <= avail,
                            "{skill_id} linked bundle {root}: prep_steps double-counted {} (depth={}, parent={:?}): used={} > avail={avail}",
                            p.item_id,
                            p.depth,
                            p.parent_item_id,
                            *used
                        );
                    }
                }
            }
        }
        for p in &row.prep_steps {
            if p.qty_to_produce > 0 {
                *earlier_produced.entry(p.item_id.clone()).or_default() = earlier_produced
                    .get(&p.item_id)
                    .copied()
                    .unwrap_or(0)
                    .saturating_add(p.qty_to_produce);
            }
        }
    }
    for row in &rep.all_tasks {
        check_mastery_row(skill_id, row, use_bank_stock, false);
    }
    if skill_id != "MelvorBase:Ranching" {
        assert!(
            (sum_inc - rep.total_rush_hours).abs() < 1e-2,
            "{skill_id}: sum_inc={sum_inc} vs total_rush_hours={}",
            rep.total_rush_hours
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn build_random_combat_loadout(
    catalog: &GameCatalog,
    pools: &LivePools,
    profile: &mut PlayerProfile,
    style_pick: u8,
    weapon_idx: usize,
    ammo_idx: usize,
    spell_idx: usize,
    use_spell: bool,
    imbuement_idx: Option<usize>,
    prayer_idx: Option<usize>,
    armor_picks: &[usize],
    food_idx: Option<usize>,
    potion_idx: Option<usize>,
    food_mode: DepletionMode,
    ammo_mode: DepletionMode,
    potion_mode: DepletionMode,
    rune_mode: DepletionMode,
    prayer_mode: DepletionMode,
    stock: u64,
    ammo_stock: u64,
    rune_stock: u64,
    prayer_stock: i64,
) -> (SkillLoadout, Option<String>, Option<String>, Option<String>) {
    let mut loadout = SkillLoadout {
        rune_depletion_mode: rune_mode,
        prayer_depletion_mode: prayer_mode,
        ..Default::default()
    };
    let mut weapon_id: Option<String> = None;
    match style_pick % 5 {
        0 if !pools.melee_weapons.is_empty() => {
            let wid = &pools.melee_weapons[weapon_idx % pools.melee_weapons.len()];
            loadout
                .equipment
                .insert("MelvorBase:Weapon".into(), wid.clone());
            loadout.attack_stance = first_valid_stance(catalog, wid);
            weapon_id = Some(wid.clone());
        }
        1 if !pools.ranged_weapons.is_empty() => {
            let (wid, req_ammo) = &pools.ranged_weapons[weapon_idx % pools.ranged_weapons.len()];
            loadout
                .equipment
                .insert("MelvorBase:Weapon".into(), wid.clone());
            loadout.attack_stance = first_valid_stance(catalog, wid);
            if let Some(ammos) = pools.ammo_by_type.get(req_ammo) {
                let aid = &ammos[ammo_idx % ammos.len()];
                loadout
                    .equipment
                    .insert("MelvorBase:Ammo".into(), aid.clone());
                loadout.ammo = Some(ConsumableSlotConfig::new(aid, ammo_mode));
                profile.owned_pool.set_bank_quantity(aid, ammo_stock);
                profile.owned_pool.set_consumable_quantity(aid, ammo_stock);
            }
            weapon_id = Some(wid.clone());
        }
        2 if !pools.thrown_weapons.is_empty() => {
            // Thrown weapon in Weapon slot only (no separate Ammo slot).
            let wid = &pools.thrown_weapons[weapon_idx % pools.thrown_weapons.len()];
            loadout
                .equipment
                .insert("MelvorBase:Weapon".into(), wid.clone());
            loadout.attack_stance = first_valid_stance(catalog, wid);
            profile.owned_pool.set_bank_quantity(wid, ammo_stock);
            profile.owned_pool.set_consumable_quantity(wid, ammo_stock);
            weapon_id = Some(wid.clone());
        }
        3 if !pools.magic_weapons.is_empty() => {
            let wid = &pools.magic_weapons[weapon_idx % pools.magic_weapons.len()];
            loadout
                .equipment
                .insert("MelvorBase:Weapon".into(), wid.clone());
            loadout.attack_stance = first_valid_stance(catalog, wid);
            if use_spell && !pools.magic_spells.is_empty() {
                loadout.magic_spell =
                    Some(pools.magic_spells[spell_idx % pools.magic_spells.len()].clone());
            } else {
                loadout.magic_spell = None;
            }
            weapon_id = Some(wid.clone());
        }
        _ => {}
    }

    let skip_shield = weapon_id
        .as_deref()
        .is_some_and(|wid| is_two_handed(catalog, wid));
    for (i, (slot_id, items)) in pools.armor_by_slot.iter().enumerate() {
        if i >= armor_picks.len() || items.is_empty() {
            continue;
        }
        if slot_id == "MelvorBase:RingSlot2" || slot_id == "MelvorBase:UniqueCombatSlot" {
            continue;
        }
        if skip_shield && slot_id == "MelvorBase:Shield" {
            continue;
        }
        if armor_picks[i].is_multiple_of(3) {
            let iid = &items[armor_picks[i] % items.len()];
            loadout.equipment.insert(slot_id.clone(), iid.clone());
        }
    }
    if let Some(idx) = imbuement_idx
        && !pools.imbuements.is_empty()
    {
        loadout.magic_imbuement = Some(pools.imbuements[idx % pools.imbuements.len()].clone());
    }
    if let Some(idx) = prayer_idx
        && !pools.prayers.is_empty()
    {
        let (slot, pid) = &pools.prayers[idx % pools.prayers.len()];
        loadout.prayers.insert(slot.clone(), pid.clone());
    }
    let food_id = food_idx
        .filter(|_| !pools.food_items.is_empty())
        .map(|idx| {
            let fid = pools.food_items[idx % pools.food_items.len()].clone();
            profile.owned_pool.set_bank_quantity(&fid, stock);
            profile.owned_pool.set_consumable_quantity(&fid, stock);
            loadout.food = Some(ConsumableSlotConfig::new(&fid, food_mode));
            fid
        });
    let potion_id = potion_idx.filter(|_| !pools.potions.is_empty()).map(|idx| {
        let pid = pools.potions[idx % pools.potions.len()].clone();
        profile.owned_pool.set_bank_quantity(&pid, stock);
        profile.owned_pool.set_consumable_quantity(&pid, stock);
        loadout.potion = Some(ConsumableSlotConfig::new(&pid, potion_mode));
        pid
    });

    for (id, item) in &catalog.items {
        if item.bank_tags.iter().any(|t| t.bank_tag.contains("Rune")) || id.contains("Rune") {
            profile.owned_pool.set_bank_quantity(id, rune_stock);
            profile.owned_pool.set_consumable_quantity(id, rune_stock);
        }
    }
    profile
        .owned_pool
        .set_currency("MelvorBase:PrayerPoints", prayer_stock);

    let resolved_ammo = resolve_ammo_for_test(catalog, &loadout);
    (loadout, food_id, potion_id, resolved_ammo)
}

proptest! {
    #![proptest_config(proptest_cfg(24, 500))]

    #[test]
    fn prop_fuzz_live_equipped_combat_and_bracket_cache_parity(
        seed in any::<u64>(),
        target_kind in 0_u8..3,
        target_idx in 0_usize..300,
        style_pick in 0_u8..5,
        weapon_idx in 0_usize..200,
        ammo_idx in 0_usize..100,
        spell_idx in 0_usize..100,
        use_spell in any::<bool>(),
        use_imbue in any::<bool>(),
        imbue_idx in 0_usize..50,
        use_prayer in any::<bool>(),
        prayer_idx in 0_usize..50,
        armor_picks in proptest::collection::vec(0_usize..300, 12),
        use_food in any::<bool>(),
        food_idx in 0_usize..200,
        use_potion in any::<bool>(),
        potion_idx in 0_usize..200,
        food_mode_v in 0_u8..3,
        ammo_mode_v in 0_u8..3,
        potion_mode_v in 0_u8..3,
        rune_mode_v in 0_u8..3,
        prayer_mode_v in 0_u8..3,
        level in 10_u32..100,
        stock in prop_oneof![Just(0_u64), 1_u64..16, 100_u64..2000],
        ammo_stock in prop_oneof![Just(0_u64), 1_u64..16, 100_u64..2000],
        rune_stock in prop_oneof![Just(0_u64), 1_u64..16, 100_u64..2000],
        prayer_stock in prop_oneof![Just(0_i64), 1_i64..20, 100_i64..2000],
    ) {
        let Some(catalog) = real_catalog::real_catalog() else { return Ok(()); };
        let Some(pools) = live_pools() else { return Ok(()); };
        let mut profile = PlayerProfile::default();
        set_levels(catalog, &mut profile, level);

        let food_mode = depletion_mode_from(food_mode_v);
        let ammo_mode = depletion_mode_from(ammo_mode_v);
        let potion_mode = depletion_mode_from(potion_mode_v);
        let rune_mode = depletion_mode_from(rune_mode_v);
        let prayer_mode = depletion_mode_from(prayer_mode_v);

        let (loadout, food_id, potion_id, resolved_ammo) = build_random_combat_loadout(
            catalog,
            pools,
            &mut profile,
            style_pick,
            weapon_idx,
            ammo_idx,
            spell_idx,
            use_spell,
            use_imbue.then_some(imbue_idx),
            use_prayer.then_some(prayer_idx),
            &armor_picks,
            use_food.then_some(food_idx),
            use_potion.then_some(potion_idx),
            food_mode,
            ammo_mode,
            potion_mode,
            rune_mode,
            prayer_mode,
            stock,
            ammo_stock,
            rune_stock,
            prayer_stock,
        );

        let start_rune_stocks: BTreeMap<String, u64> = catalog
            .items
            .keys()
            .map(|id| (id.clone(), profile.owned_pool.consumable_quantity(id)))
            .collect();
        let start_ammo = resolved_ammo
            .as_deref()
            .map_or(0, |id| profile.owned_pool.consumable_quantity(id));
        let start_prayer = profile.owned_pool.currency("MelvorBase:PrayerPoints").max(0) as u64;

        let target = match target_kind {
            0 if !pools.enemies.is_empty() => {
                CombatTarget::Enemy(pools.enemies[target_idx % pools.enemies.len()].clone())
            }
            1 if !pools.enemies_in_area.is_empty() => {
                let (eid, aid) = &pools.enemies_in_area[target_idx % pools.enemies_in_area.len()];
                CombatTarget::EnemyInArea {
                    enemy_id: eid.clone(),
                    area_id: aid.clone(),
                }
            }
            _ if !pools.dungeons.is_empty() => {
                CombatTarget::Dungeon(pools.dungeons[target_idx % pools.dungeons.len()].clone())
            }
            _ => return Ok(()),
        };

        if let CombatTarget::Enemy(eid) | CombatTarget::EnemyInArea { enemy_id: eid, .. } = &target {
            let area = match &target {
                CombatTarget::EnemyInArea { area_id, .. } => Some(area_id.as_str()),
                _ => None,
            };
            let mut ctx = ModifierContext::for_combat();
            ctx.time_weather = Some(profile.time_weather.clone());
            let max_hp = compute_player_max_hp(catalog, &profile, &loadout, &ctx);
            prop_assert!(max_hp.is_finite() && max_hp >= 1.0);
            if let Some(sum) = build_encounter_summary(catalog, &profile, &loadout, eid, area, true) {
                let est = analytical_encounter_estimate(&sum);
                prop_assert!(est.avg_hit.is_finite() && est.avg_hit >= 0.0);
                prop_assert!(est.raw_dps.is_finite() && est.raw_dps >= 0.0);
                prop_assert!(est.effective_dps.is_finite() && est.effective_dps >= 0.0);
                prop_assert!(est.enemy_ehp.is_finite() && est.enemy_ehp >= 1.0);
                prop_assert!((0.0..=1.0).contains(&sum.player_hit_chance));
                prop_assert!((0.0..=1.0).contains(&sum.enemy_hit_chance));
            }
        }

        let cfg = CombatSimConfig {
            progression_mode: ProgressionMode::FrozenSnapshot,
            ignore_unlock_requirements: true,
            populate_bracket_cache: false,
            max_duration_hours: 0.2,
            ..Default::default()
        };
        let out = simulate_combat_trial_with_config(
            catalog,
            &profile,
            &loadout,
            &target,
            CombatStopCondition::DurationHours(0.1),
            None,
            &cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(seed),
        );
        prop_assert!(out.elapsed_hours.is_finite() && out.elapsed_hours >= 0.0);
        prop_assert!(out.death_probability.is_finite() && (0.0..=1.0).contains(&out.death_probability));

        if out.food_consumed > 0 {
            let sum_food: u64 = out.food_consumed_by_item.values().sum();
            prop_assert_eq!(sum_food, out.food_consumed, "food_consumed_by_item sum mismatch");
        }
        if out.ammo_consumed > 0 {
            let sum_ammo: u64 = out.ammo_consumed_by_item.values().sum();
            prop_assert_eq!(sum_ammo, out.ammo_consumed, "ammo_consumed_by_item sum mismatch");
        }

        if food_mode == DepletionMode::Deplete && food_id.is_some() {
            let looted_food: u64 = out.food_from_loot.values().sum();
            prop_assert!(
                out.food_consumed <= stock.saturating_add(looted_food),
                "food overspent: consumed={} > stock={stock} + loot={looted_food}",
                out.food_consumed
            );
        }
        if let Some(aid) = resolved_ammo.as_deref()
            && ammo_depletes_for_test(catalog, &loadout, aid)
        {
            let looted = out.items_looted.get(aid).copied().unwrap_or(0);
            prop_assert!(
                out.ammo_consumed <= start_ammo.saturating_add(looted),
                "ammo {aid} overspent: consumed={} > start={start_ammo} + loot={looted}",
                out.ammo_consumed
            );
        }
        if let Some(pid) = potion_id.as_deref()
            && potion_mode == DepletionMode::Deplete
        {
            let used = out.consumables_consumed.get(pid).copied().unwrap_or(0);
            let looted = out.items_looted.get(pid).copied().unwrap_or(0);
            prop_assert!(
                used <= stock.saturating_add(looted),
                "potion {pid} overspent: used={used} > stock={stock} + loot={looted}"
            );
        }
        if rune_mode == DepletionMode::Deplete {
            for (rid, &used) in &out.runes_consumed {
                let start_r = start_rune_stocks.get(rid).copied().unwrap_or(0);
                let looted_r = out.items_looted.get(rid).copied().unwrap_or(0);
                prop_assert!(
                    used <= start_r.saturating_add(looted_r),
                    "rune {rid} overspent: used={used} > start={start_r} + loot={looted_r}"
                );
            }
        }
        if prayer_mode == DepletionMode::Deplete {
            let looted_p = out.currency_looted.get("MelvorBase:PrayerPoints").copied().unwrap_or(0);
            prop_assert!(
                out.prayer_points_consumed <= start_prayer.saturating_add(looted_p),
                "prayer overspent: used={} > start={start_prayer} + loot={looted_p}",
                out.prayer_points_consumed
            );
        }

        // Determinism
        let out_dup = simulate_combat_trial_with_config(
            catalog,
            &profile,
            &loadout,
            &target,
            CombatStopCondition::DurationHours(0.1),
            None,
            &cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(seed),
        );
        prop_assert_eq!(out.elapsed_hours.to_bits(), out_dup.elapsed_hours.to_bits());
        prop_assert_eq!(out.kills, out_dup.kills);
        prop_assert_eq!(out.food_consumed, out_dup.food_consumed);
        prop_assert_eq!(out.ammo_consumed, out_dup.ammo_consumed);
        prop_assert_eq!(out.deaths, out_dup.deaths);

        // Stationary MicroBracketCache parity on Infinite Enemy/EnemyInArea (incl. thrown/spells)
        if matches!(target, CombatTarget::Enemy(_) | CombatTarget::EnemyInArea { .. }) {
            let mut inf_lo = loadout.clone();
            if let Some(f) = &mut inf_lo.food { f.depletion_mode = DepletionMode::Infinite; }
            if let Some(p) = &mut inf_lo.potion { p.depletion_mode = DepletionMode::Infinite; }
            if let Some(a) = &mut inf_lo.ammo { a.depletion_mode = DepletionMode::Infinite; }
            inf_lo.rune_depletion_mode = DepletionMode::Infinite;
            inf_lo.prayer_depletion_mode = DepletionMode::Infinite;
            let cache = MicroBracketCache::new();
            let cached_cfg = CombatSimConfig {
                progression_mode: ProgressionMode::FrozenSnapshot,
                ignore_unlock_requirements: true,
                populate_bracket_cache: true,
                max_duration_hours: 0.6,
                ..Default::default()
            };
            let direct_cfg = CombatSimConfig {
                populate_bracket_cache: false,
                ..cached_cfg.clone()
            };
            let c_out = simulate_combat_trial_with_config(
                catalog,
                &profile,
                &inf_lo,
                &target,
                CombatStopCondition::DurationHours(0.5),
                Some(&cache),
                &cached_cfg,
                &mut Xoshiro256PlusPlus::seed_from_u64(seed.wrapping_add(1)),
            );
            let d_out = simulate_combat_trial_with_config(
                catalog,
                &profile,
                &inf_lo,
                &target,
                CombatStopCondition::DurationHours(0.5),
                None,
                &direct_cfg,
                &mut Xoshiro256PlusPlus::seed_from_u64(seed.wrapping_add(1)),
            );
            prop_assert!(c_out.elapsed_hours.is_finite() && d_out.elapsed_hours.is_finite());
            if c_out.ammo_consumed > 0 {
                prop_assert_eq!(c_out.ammo_consumed_by_item.values().sum::<u64>(), c_out.ammo_consumed);
            }
            if c_out.food_consumed > 0 {
                prop_assert_eq!(c_out.food_consumed_by_item.values().sum::<u64>(), c_out.food_consumed);
            }
            if c_out.used_cache
                && c_out.deaths == 0
                && d_out.deaths == 0
                && c_out.kills >= 25
                && d_out.kills >= 25
            {
                let rel = (c_out.kills_per_hr - d_out.kills_per_hr).abs() / d_out.kills_per_hr.max(1e-6);
                prop_assert!(
                    rel <= 0.40,
                    "bracket cache kills_per_hr drift on {:?}: cached={} vs direct={} (rel={rel:.3})",
                    target, c_out.kills_per_hr, d_out.kills_per_hr
                );
            }
        }
    }
}

proptest! {
    #![proptest_config(proptest_cfg(16, 250))]

    #[test]
    fn prop_fuzz_live_slayer_kit_switches_and_settlement(
        seed in any::<u64>(),
        master_idx in 0_usize..20,
        level in 30_u32..100,
        base_style in 0_u8..5,
        base_weapon in 0_usize..100,
        base_food in 0_usize..100,
        base_mode_v in 0_u8..3,
        ov_modes in proptest::collection::vec(0_u8..3, 3),
        ov_weapons in proptest::collection::vec(0_usize..100, 3),
        ov_foods in proptest::collection::vec(0_usize..100, 3),
        ov_qty_picks in proptest::collection::vec(0_u8..3, 3),
        ov_enemy_picks in proptest::collection::vec(0_usize..200, 3),
    ) {
        let Some(catalog) = real_catalog::real_catalog() else { return Ok(()); };
        let Some(pools) = live_pools() else { return Ok(()); };
        if pools.slayer_masters.is_empty() { return Ok(()); }
        let master_id = &pools.slayer_masters[master_idx % pools.slayer_masters.len()];
        let Some(master) = catalog.slayer_masters.get(master_id) else { return Ok(()); };

        let mut profile = PlayerProfile::default();
        set_levels(catalog, &mut profile, level);
        populate_bank_tier(catalog, &mut profile, 2);

        let mut master_enemies = Vec::new();
        for aid in &master.areas {
            if let Some(area) = catalog.combat_areas.get(aid) {
                master_enemies.extend(area.enemies.iter().cloned());
            }
        }
        if master_enemies.is_empty() { return Ok(()); }

        let (base_lo, _, _, _) = build_random_combat_loadout(
            catalog, pools, &mut profile, base_style, base_weapon, base_weapon, base_weapon,
            false, None, None, &[], Some(base_food), None,
            depletion_mode_from(base_mode_v), depletion_mode_from(base_mode_v), DepletionMode::Deplete,
            depletion_mode_from(base_mode_v), DepletionMode::Deplete,
            100, 100, 200, 200,
        );
        profile.skill_loadouts.insert("MelvorBase:Combat".into(), base_lo.clone());

        for k in 0..3.min(master_enemies.len()) {
            let eid = &master_enemies[ov_enemy_picks[k] % master_enemies.len()];
            let mode = depletion_mode_from(ov_modes[k]);
            let (mut ov_lo, _, _, _) = build_random_combat_loadout(
                catalog, pools, &mut profile, (base_style + k as u8 + 1) % 5,
                ov_weapons[k], ov_weapons[k], ov_weapons[k], k % 2 == 0,
                None, None, &[], Some(ov_foods[k]), None,
                mode, mode, mode, mode, mode, 50, 50, 100, 100,
            );
            if let Some(f) = &mut ov_lo.food {
                f.quantity_override = match ov_qty_picks[k] {
                    0 => None,
                    1 => Some(0),
                    _ => Some(5),
                };
            }
            profile.slayer_preferences.enemy_loadouts.insert(eid.clone(), ov_lo);
        }

        let target = CombatTarget::SlayerMaster(master_id.clone());
        let out = simulate_combat_trial_with_config(
            catalog,
            &profile,
            &base_lo,
            &target,
            CombatStopCondition::DurationHours(0.25),
            None,
            &CombatSimConfig {
                progression_mode: ProgressionMode::FrozenSnapshot,
                ignore_unlock_requirements: true,
                populate_bracket_cache: false,
                max_duration_hours: 0.5,
                ..Default::default()
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(seed),
        );
        prop_assert!(out.elapsed_hours.is_finite() && out.elapsed_hours >= 0.0);
        prop_assert!(out.death_probability.is_finite() && (0.0..=1.0).contains(&out.death_probability));
        if out.food_consumed > 0 {
            prop_assert_eq!(out.food_consumed_by_item.values().sum::<u64>(), out.food_consumed);
        }
        if out.ammo_consumed > 0 {
            prop_assert_eq!(out.ammo_consumed_by_item.values().sum::<u64>(), out.ammo_consumed);
        }

        let runner = SimRunner::new(Arc::new(catalog.clone()), profile.clone());
        let req = ChainRequest {
            target: ChainTarget::Combat(target),
            mode: CalcMode::SteadyState,
            steady_state_hours: 0.5,
            stage1_trials: 4,
            stage2_trials: 8,
            progression_mode: Some(ProgressionMode::FrozenSnapshot),
            seed,
            ..ChainRequest::new(profile, ChainTarget::default())
        };
        let rep = runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .expect("slayer chain");
        prop_assert!(rep.wall_clock_hours.is_finite() && rep.wall_clock_hours >= 0.0);
        prop_assert!(rep.true_net_gp_per_hr.is_finite());
        prop_assert!(rep.effective_target_xp_per_hr.is_finite() && rep.effective_target_xp_per_hr >= 0.0);
        prop_assert!(rep.total_combined_xp_per_hr.is_finite() && rep.total_combined_xp_per_hr >= 0.0);
        prop_assert!(rep.food_per_hr.is_finite() && rep.food_per_hr >= 0.0);
        assert_finite_node(&rep.root, master_id);
    }
}

proptest! {
    #![proptest_config(proptest_cfg(32, 500))]

    #[test]
    fn prop_fuzz_all_11_live_skill_engines(
        seed in any::<u64>(),
        kind_idx in 0_usize..11,
        target_idx in 0_usize..500,
        level in 1_u32..100,
        mode_v in 0_u8..3,
        stock in prop_oneof![Just(0_u64), 1_u64..6, 50_u64..500],
        dynamic_mode in any::<bool>(),
        enforce_ing in any::<bool>(),
        use_potion in any::<bool>(),
        potion_idx in 0_usize..200,
        use_bait in any::<bool>(),
        bait_idx in 0_usize..50,
        use_trap in any::<bool>(),
        trap_idx in 0_usize..50,
        use_food in any::<bool>(),
        food_idx in 0_usize..200,
        use_tool in any::<bool>(),
        tool_idx in 0_usize..50,
    ) {
        let Some(catalog) = real_catalog::real_catalog() else { return Ok(()); };
        let Some(pools) = live_pools() else { return Ok(()); };
        let bucket = &pools.skills_by_kind[kind_idx % pools.skills_by_kind.len()];
        if bucket.is_empty() { return Ok(()); }
        let target = bucket[target_idx % bucket.len()].clone();
        let mode = depletion_mode_from(mode_v);

        let mut profile = PlayerProfile::default();
        set_levels(catalog, &mut profile, level);
        let mut loadout = SkillLoadout::default();
        let mut start_consumables: BTreeMap<String, u64> = BTreeMap::new();
        let mut deplete_consumables: BTreeSet<String> = BTreeSet::new();
        if use_potion && !pools.potions.is_empty() {
            let id = &pools.potions[potion_idx % pools.potions.len()];
            profile.owned_pool.set_bank_quantity(id, stock);
            profile.owned_pool.set_consumable_quantity(id, stock);
            loadout.potion = Some(ConsumableSlotConfig::new(id, mode));
            start_consumables.insert(id.clone(), stock);
            if mode == DepletionMode::Deplete { deplete_consumables.insert(id.clone()); }
        }
        if use_bait && !pools.baits.is_empty() {
            let id = &pools.baits[bait_idx % pools.baits.len()];
            profile.owned_pool.set_bank_quantity(id, stock);
            profile.owned_pool.set_consumable_quantity(id, stock);
            loadout.bait = Some(ConsumableSlotConfig::new(id, mode));
            start_consumables.insert(id.clone(), stock);
            if mode == DepletionMode::Deplete { deplete_consumables.insert(id.clone()); }
        }
        if use_trap && !pools.traps.is_empty() {
            let id = &pools.traps[trap_idx % pools.traps.len()];
            profile.owned_pool.set_bank_quantity(id, stock);
            profile.owned_pool.set_consumable_quantity(id, stock);
            loadout.trap = Some(ConsumableSlotConfig::new(id, mode));
            start_consumables.insert(id.clone(), stock);
            if mode == DepletionMode::Deplete { deplete_consumables.insert(id.clone()); }
        }
        if use_food && !pools.food_items.is_empty() {
            let id = &pools.food_items[food_idx % pools.food_items.len()];
            profile.owned_pool.set_bank_quantity(id, stock);
            profile.owned_pool.set_consumable_quantity(id, stock);
            loadout.food = Some(ConsumableSlotConfig::new(id, mode));
            start_consumables.insert(id.clone(), stock);
            if mode == DepletionMode::Deplete { deplete_consumables.insert(id.clone()); }
        }
        if use_tool && !pools.toolbelt_by_slot.is_empty() {
            let slots: Vec<(&String, &Vec<String>)> = pools.toolbelt_by_slot.iter().collect();
            let (slot, items) = slots[tool_idx % slots.len()];
            if !items.is_empty() {
                let iid = &items[tool_idx % items.len()];
                loadout.toolbelt.insert(slot.clone(), iid.clone());
            }
        }
        if enforce_ing {
            for id in &pools.all_items {
                profile.owned_pool.set_bank_quantity(id, stock);
            }
            profile.owned_pool.set_currency("MelvorBase:GoldPieces", stock as i64 * 10);
        } else {
            for id in &pools.all_items {
                if !start_consumables.contains_key(id) {
                    profile.owned_pool.set_bank_quantity(id, 500);
                }
            }
            profile.owned_pool.set_currency("MelvorBase:GoldPieces", 100_000);
        }

        let cfg = SkillSimConfig {
            stop_condition: StopCondition::DurationHours(0.1),
            progression_mode: if dynamic_mode {
                ProgressionMode::Dynamic
            } else {
                ProgressionMode::FrozenSnapshot
            },
            enforce_ingredient_stock: enforce_ing,
            ignore_unlock_requirements: true,
            max_duration_hours: 0.2,
            ..Default::default()
        };
        let out = simulate_skill_trial(
            catalog,
            &profile,
            &loadout,
            &target,
            &cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(seed),
        );
        prop_assert!(out.elapsed_hours.is_finite() && out.elapsed_hours >= 0.0);
        for (sk, &xp) in &out.xp_gained {
            prop_assert!(xp.is_finite() && xp >= 0.0, "{target:?} {sk}: bad xp={xp}");
        }
        for cid in &deplete_consumables {
            let used = out.consumables_consumed.get(cid).copied().unwrap_or(0);
            let start = start_consumables.get(cid).copied().unwrap_or(0);
            let produced = out.items_produced.get(cid).copied().unwrap_or(0)
                .saturating_add(out.byproducts_produced.get(cid).copied().unwrap_or(0));
            prop_assert!(
                used <= start.saturating_add(produced),
                "{target:?} deplete consumable {cid} overspent: used={used} > start={start} + prod={produced}"
            );
        }
        if enforce_ing {
            for (iid, &used) in &out.ingredients_consumed {
                let start = profile.owned_pool.bank_quantity(iid);
                let produced = out.items_produced.get(iid).copied().unwrap_or(0)
                    .saturating_add(out.byproducts_produced.get(iid).copied().unwrap_or(0));
                prop_assert!(
                    used <= start.saturating_add(produced),
                    "{target:?} ingredient {iid} overspent: used={used} > start={start} + prod={produced}"
                );
            }
        }
        if !dynamic_mode {
            let dup = simulate_skill_trial(
                catalog,
                &profile,
                &loadout,
                &target,
                &cfg,
                &mut Xoshiro256PlusPlus::seed_from_u64(seed),
            );
            prop_assert_eq!(out.elapsed_hours.to_bits(), dup.elapsed_hours.to_bits());
            prop_assert_eq!(out.actions_completed, dup.actions_completed);
            prop_assert_eq!(&out.consumables_consumed, &dup.consumables_consumed);
            prop_assert_eq!(&out.items_produced, &dup.items_produced);
        }
        if let SkillActionTarget::Thieving { recipe_id } = &target
            && let Some(recipe) = catalog.thieving_recipes.get(recipe_id)
        {
            let adv = evaluate_thieving_advisory(catalog, &profile, &loadout, recipe, 0.0);
            let mut ctx = ModifierContext::for_combat();
            ctx.time_weather = Some(profile.time_weather.clone());
            ctx.require_consumable_stock = true;
            let max_hp = compute_player_max_hp(catalog, &profile, &loadout, &ctx);
            prop_assert!((adv.max_hitpoints - max_hp).abs() < 1e-6);
            prop_assert!((0.0..=1.0).contains(&adv.success_chance));
        }
    }
}

proptest! {
    #![proptest_config(proptest_cfg(12, 48))]

    #[test]
    fn prop_fuzz_live_chain_solver_and_afk_schedule(
        seed in any::<u64>(),
        target_idx in 0_usize..200,
        mode_v in 0_u8..3,
        qty in 1_u64..16,
        obj_v in 0_u8..3,
        bank_tier in 0_u8..3,
        self_supply in any::<bool>(),
        use_bank_sub in any::<bool>(),
        repeat_sched in any::<bool>(),
        level in prop_oneof![Just(25_u32), Just(60_u32), Just(99_u32)],
        style_pick in 0_u8..5,
        weapon_idx in 0_usize..100,
        use_spell in any::<bool>(),
        use_prayer in any::<bool>(),
        use_imbue in any::<bool>(),
        food_idx in 0_usize..100,
        potion_idx in 0_usize..100,
        bait_idx in 0_usize..50,
        trap_idx in 0_usize..50,
        mode_a_v in 0_u8..3,
        mode_b_v in 0_u8..3,
    ) {
        let Some(catalog) = real_catalog::real_catalog() else { return Ok(()); };
        let Some(pools) = live_pools() else { return Ok(()); };
        if pools.chain_targets.is_empty() { return Ok(()); }
        let target = pools.chain_targets[target_idx % pools.chain_targets.len()].clone();
        let mut profile = PlayerProfile::default();
        set_levels(catalog, &mut profile, level);
        populate_bank_tier(catalog, &mut profile, bank_tier);

        // Equip live combat + skill loadouts (keep owned_pool empty when bank_tier == 0!).
        let tier_stock = match bank_tier % 3 {
            0 => 0_u64,
            1 => 25_u64,
            _ => 1_000_u64,
        };
        let (combat_lo, _, _, _) = build_random_combat_loadout(
            catalog,
            pools,
            &mut profile,
            style_pick,
            weapon_idx,
            weapon_idx,
            weapon_idx,
            use_spell,
            use_imbue.then_some(weapon_idx),
            use_prayer.then_some(weapon_idx),
            &[],
            Some(food_idx),
            Some(potion_idx),
            depletion_mode_from(mode_a_v),
            depletion_mode_from(mode_b_v),
            depletion_mode_from(mode_a_v),
            depletion_mode_from(mode_b_v),
            depletion_mode_from(mode_a_v),
            tier_stock,
            tier_stock,
            tier_stock,
            tier_stock as i64,
        );
        profile
            .skill_loadouts
            .insert("MelvorBase:Combat".into(), combat_lo);

        if let ChainTarget::SkillAction(st) = &target {
            let mut skill_lo = SkillLoadout::default();
            let smode = depletion_mode_from(mode_b_v);
            if !pools.potions.is_empty() {
                let pid = &pools.potions[potion_idx % pools.potions.len()];
                skill_lo.potion = Some(ConsumableSlotConfig::new(pid, smode));
            }
            if !pools.baits.is_empty() {
                let bid = &pools.baits[bait_idx % pools.baits.len()];
                skill_lo.bait = Some(ConsumableSlotConfig::new(bid, depletion_mode_from(mode_a_v)));
            }
            if !pools.traps.is_empty() {
                let tid = &pools.traps[trap_idx % pools.traps.len()];
                skill_lo.trap = Some(ConsumableSlotConfig::new(tid, smode));
            }
            if !pools.food_items.is_empty() {
                let fid = &pools.food_items[food_idx % pools.food_items.len()];
                skill_lo.food = Some(ConsumableSlotConfig::new(fid, depletion_mode_from(mode_a_v)));
            }
            profile
                .skill_loadouts
                .insert(st.skill_id().to_string(), skill_lo);
        }

        let mode = match mode_v {
            0 => CalcMode::SteadyState,
            1 => CalcMode::TargetQuantity(qty),
            _ => CalcMode::MaxFromStock,
        };
        let objective = match obj_v {
            0 => ObjectiveMetric::FastestTime,
            1 => ObjectiveMetric::TrueNetGpPerHr,
            _ => ObjectiveMetric::EffectiveTargetXpPerHr,
        };
        let runner = SimRunner::new(Arc::new(catalog.clone()), profile.clone());
        let req = ChainRequest {
            target: target.clone(),
            mode,
            denominator: RateDenominator::WallClockMax,
            objective,
            progression_mode: Some(ProgressionMode::FrozenSnapshot),
            steady_state_hours: 0.5,
            self_supply_quantity: self_supply,
            use_bank_for_submaterials: use_bank_sub,
            stage1_trials: 4,
            stage2_trials: 8,
            seed,
            ..ChainRequest::new(profile, ChainTarget::default())
        };
        let token = SimJobToken::new();
        let rep = runner
            .run_chain_two_stage(&req, &token, |_| {})
            .expect("chain solve");
        prop_assert!(rep.wall_clock_hours.is_finite() && rep.wall_clock_hours >= 0.0);
        prop_assert!(rep.output_quantity.is_finite() && rep.output_quantity >= 0.0);
        prop_assert!(rep.effective_target_xp_per_hr.is_finite() && rep.effective_target_xp_per_hr >= 0.0);
        prop_assert!(rep.total_combined_xp_per_hr.is_finite() && rep.total_combined_xp_per_hr >= 0.0);
        prop_assert!(rep.true_net_gp_per_hr.is_finite());
        prop_assert!(rep.direct_gp.is_finite());
        prop_assert!(rep.banked_gp.is_finite());
        prop_assert!(rep.food_per_hr.is_finite() && rep.food_per_hr >= 0.0);
        assert_finite_node(&rep.root, &format!("{target:?}"));
        if bank_tier == 0 && self_supply && !use_bank_sub {
            prop_assert_eq!(rep.banked_gp, 0.0, "empty bank self-supply should not spend banked_gp on {:?}", target);
        }

        let sched = if repeat_sched {
            AfkSchedule::Repeating(vec![2.0, 4.0])
        } else {
            AfkSchedule::SingleWindow {
                hours: 2.0,
                offline_cap_hours: None,
            }
        };
        match runner.optimize_afk_schedule(&req, &sched, &token) {
            Ok(afk) => {
                prop_assert!(afk.true_net_gp_per_day.is_finite());
                prop_assert!(afk.true_xp_per_day.is_finite() && afk.true_xp_per_day >= 0.0);
                for blk in &afk.blocks {
                    prop_assert!(blk.block_hours.is_finite() && blk.block_hours >= 0.0);
                    prop_assert!(blk.active_hours_used.is_finite() && blk.active_hours_used >= 0.0);
                    prop_assert!(blk.idle_waste_hours.is_finite() && blk.idle_waste_hours >= 0.0);
                }
            }
            Err(SimError::InvalidTarget(_)) => {
                // Locked targets or targets without a valid active schedule are rejected cleanly.
            }
            Err(e) => panic!("unexpected afk schedule error on {target:?}: {e}"),
        }
    }
}

proptest! {
    #![proptest_config(proptest_cfg(4, 12))]

    #[test]
    fn prop_fuzz_live_mastery_rush_all_skills_and_bank_modes(
        skill_idx in 0_usize..30,
        level in prop_oneof![Just(15_u32), Just(35_u32), Just(52_u32), Just(75_u32), Just(99_u32)],
        bank_tier in 0_u8..3,
        use_bank_stock in any::<bool>(),
        attach_ss_potion in any::<bool>(),
        potion_idx in 0_usize..100,
        attach_food in any::<bool>(),
        food_idx in 0_usize..100,
        food_mode_v in 0_u8..2,
        attach_bait in any::<bool>(),
        bait_idx in 0_usize..50,
        attach_trap in any::<bool>(),
        trap_idx in 0_usize..50,
        weapon_idx in 0_usize..100,
    ) {
        let Some(catalog) = real_catalog::real_catalog() else { return Ok(()); };
        let Some(pools) = live_pools() else { return Ok(()); };
        if pools.mastery_skills.is_empty() { return Ok(()); }
        let skill_id = &pools.mastery_skills[skill_idx % pools.mastery_skills.len()];
        let mut profile = PlayerProfile::default();
        set_levels(catalog, &mut profile, level);
        populate_bank_tier(catalog, &mut profile, bank_tier);
        let is_combat = matches!(
            skill_id.as_str(),
            "MelvorBase:Attack"
                | "MelvorBase:Strength"
                | "MelvorBase:Defence"
                | "MelvorBase:Hitpoints"
                | "MelvorBase:Ranged"
                | "MelvorBase:Magic"
                | "MelvorBase:Prayer"
                | "MelvorBase:Slayer"
        );
        let loadout_key = if is_combat {
            "MelvorBase:Combat".to_string()
        } else {
            skill_id.clone()
        };
        let lo = profile.skill_loadouts.entry(loadout_key).or_default();
        if attach_ss_potion && !pools.potions.is_empty() {
            let pid = &pools.potions[potion_idx % pools.potions.len()];
            lo.potion = Some(ConsumableSlotConfig::new(pid, DepletionMode::SelfSustain));
        }
        if (attach_food || matches!(skill_id.as_str(), "MelvorBase:Agility" | "MelvorBase:Thieving"))
            && !pools.food_items.is_empty()
        {
            let fid = &pools.food_items[food_idx % pools.food_items.len()];
            let fmode = if food_mode_v == 0 {
                DepletionMode::SelfSustain
            } else {
                DepletionMode::Deplete
            };
            lo.food = Some(ConsumableSlotConfig::new(fid, fmode));
        }
        if attach_bait && !pools.baits.is_empty() {
            let bid = &pools.baits[bait_idx % pools.baits.len()];
            lo.bait = Some(ConsumableSlotConfig::new(bid, DepletionMode::SelfSustain));
        }
        if attach_trap && !pools.traps.is_empty() {
            let tid = &pools.traps[trap_idx % pools.traps.len()];
            lo.trap = Some(ConsumableSlotConfig::new(tid, DepletionMode::SelfSustain));
        }
        if is_combat && !pools.melee_weapons.is_empty() {
            let wid = &pools.melee_weapons[weapon_idx % pools.melee_weapons.len()];
            lo.equipment.insert("MelvorBase:Weapon".into(), wid.clone());
            lo.attack_stance = first_valid_stance(catalog, wid);
        }
        let check_profile = profile.clone();
        let rep = plan_mastery_rush(
            catalog,
            &MasteryRushRequest {
                profile,
                skill_id: skill_id.clone(),
                target_rank_id: None,
                use_bank_stock,
                include_locked: true,
                min_thieving_success_chance: None,
            },
            None,
            &SimJobToken::new(),
        )
        .unwrap_or_else(|e| panic!("Mastery Rush failed for {skill_id} (lv={level}, bank={bank_tier}, use_bank={use_bank_stock}): {e}"));
        check_mastery_report(catalog, &check_profile, skill_id, use_bank_stock, &rep);
    }
}

fn check_route(route: &Route, label: &str) {
    assert!(
        route.hours.is_finite() && route.hours >= 0.0,
        "{label}: bad hours={}",
        route.hours
    );
    assert!(
        route.wait_hours.is_finite()
            && route.wait_hours >= 0.0
            && route.wait_hours <= route.hours + 1e-5,
        "{label}: bad wait_hours={} vs hours={}",
        route.wait_hours,
        route.hours
    );
    assert!(
        route.completed <= route.trials,
        "{label}: completed={} > trials={}",
        route.completed,
        route.trials
    );
}

proptest! {
    #![proptest_config(proptest_cfg(8, 20))]

    #[test]
    fn prop_fuzz_live_auto_equip_and_cross_engine_parity(
        seed in any::<u64>(),
        enemy_idx in 0_usize..200,
        level in prop_oneof![Just(30_u32), Just(70_u32), Just(99_u32)],
        craft_idx in 0_usize..300,
        obj_v in 0_u8..2,
        bank_tier in 0_u8..2,
    ) {
        let Some(catalog) = real_catalog::real_catalog() else { return Ok(()); };
        let Some(pools) = live_pools() else { return Ok(()); };
        let mut profile = PlayerProfile::default();
        set_levels(catalog, &mut profile, level);
        populate_bank_tier(catalog, &mut profile, bank_tier);
        for wid in pools.thrown_weapons.iter().take(4) {
            profile.owned_pool.mark_owned(wid);
            profile.owned_pool.set_bank_quantity(wid, 500);
            profile.owned_pool.set_consumable_quantity(wid, 500);
        }
        for wid in pools.magic_weapons.iter().take(4) {
            profile.owned_pool.mark_owned(wid);
        }
        for wid in pools.melee_weapons.iter().take(4) {
            profile.owned_pool.mark_owned(wid);
        }
        for fid in pools.food_items.iter().take(2) {
            profile.owned_pool.set_bank_quantity(fid, 500);
            profile.owned_pool.set_consumable_quantity(fid, 500);
        }

        // 1. Auto-Equip + CombatLab vs Chain(Combat) parity on the same recommended loadout
        if !pools.enemies.is_empty() {
            let eid = &pools.enemies[enemy_idx % pools.enemies.len()];
            let ct = CombatTarget::Enemy(eid.clone());
            let eq = auto_equip_best_owned(
                catalog,
                &profile,
                &AutoEquipTarget::Combat(ct.clone()),
                AutoEquipGoal::MaxXpPerHr,
                false,
                None,
            );
            for iid in eq.recommended_loadout.equipment.values() {
                prop_assert!(profile.owned_pool.is_owned(iid), "auto_equip picked unowned item {iid}");
            }
            if let Some(wid) = eq.recommended_loadout.equipment.get("MelvorBase:Weapon")
                && catalog.items.get(wid).and_then(|i| i.capabilities.weapon.as_ref()).and_then(|w| w.required_ammo_type.as_ref()).is_some()
            {
                prop_assert!(
                    loadout_has_compatible_ammo(catalog, &eq.recommended_loadout),
                    "auto_equip picked ranged/thrown {wid} without compatible ammo"
                );
            }
            let mut chain_profile = profile.clone();
            chain_profile
                .skill_loadouts
                .insert("MelvorBase:Combat".into(), eq.recommended_loadout.clone());
            let runner = SimRunner::new(Arc::new(catalog.clone()), chain_profile.clone());
            let token = SimJobToken::new();
            let lab = runner
                .run_combat_lab(
                    &CombatLabRequest {
                        profile: chain_profile.clone(),
                        target: ct.clone(),
                        loadout_override: Some(eq.recommended_loadout.clone()),
                        duration_hours: 0.25,
                        trials: 4,
                        progression_mode: ProgressionMode::FrozenSnapshot,
                        seed,
                        ..Default::default()
                    },
                    &token,
                )
                .expect("combat lab");
            prop_assert!(lab.kills_per_hr.is_finite() && lab.kills_per_hr >= 0.0);
            prop_assert!(lab.food_per_hr.is_finite() && lab.food_per_hr >= 0.0);
            prop_assert!(lab.death_probability.is_finite() && (0.0..=1.0).contains(&lab.death_probability));
            prop_assert!(lab.consumable_gp_cost_per_hr.is_finite() && lab.consumable_gp_cost_per_hr >= 0.0);
            if lab.ammo_per_hr > 0.0 {
                let ammo_priced = resolve_ammo_for_test(catalog, &eq.recommended_loadout)
                    .and_then(|aid| catalog.items.get(&aid))
                    .is_some_and(|it| it.sells_for.quantity > 0);
                if ammo_priced {
                    prop_assert!(
                        lab.consumable_gp_cost_per_hr > 0.0,
                        "priced ammo consumed ({}/hr) without consumable GP cost on {eid}",
                        lab.ammo_per_hr
                    );
                }
            }
            let chain_req = ChainRequest {
                target: ChainTarget::Combat(ct),
                mode: CalcMode::SteadyState,
                steady_state_hours: 0.25,
                stage1_trials: 4,
                stage2_trials: 4,
                progression_mode: Some(ProgressionMode::FrozenSnapshot),
                seed,
                ..ChainRequest::new(chain_profile, ChainTarget::default())
            };
            let chain_rep = runner
                .run_chain_two_stage(&chain_req, &token, |_| {})
                .expect("chain combat");
            prop_assert!(chain_rep.wall_clock_hours.is_finite() && chain_rep.wall_clock_hours >= 0.0);
            prop_assert!(chain_rep.food_per_hr.is_finite() && chain_rep.food_per_hr >= 0.0);
            prop_assert!(chain_rep.death_probability.is_finite() && (0.0..=1.0).contains(&chain_rep.death_probability));
            let lab_safe_kills = lab.death_probability == 0.0 && !lab.lethal_oneshot_warning && lab.kills_per_hr > 0.0;
            let chain_safe_kills = chain_rep.death_probability == 0.0 && !chain_rep.lethal_oneshot_warning && chain_rep.output_quantity > 0.0;
            prop_assert!(
                !(lab_safe_kills && chain_rep.death_probability == 1.0),
                "CombatLab safe ({} kills/hr) vs Chain 100% death on {eid}",
                lab.kills_per_hr
            );
            prop_assert!(
                !(chain_safe_kills && lab.death_probability == 1.0),
                "Chain safe ({} out) vs CombatLab 100% death on {eid}",
                chain_rep.output_quantity
            );
        }

        // 2. preview_node_alternatives finiteness on live craftable/gatherable items
        if !pools.craft_items.is_empty() {
            let iid = &pools.craft_items[craft_idx % pools.craft_items.len()];
            let objective = if obj_v == 0 {
                ObjectiveMetric::FastestTime
            } else {
                ObjectiveMetric::TrueNetGpPerHr
            };
            let runner = SimRunner::new(Arc::new(catalog.clone()), profile.clone());
            let token = SimJobToken::new();
            let req = ChainRequest {
                target: ChainTarget::Item {
                    item_id: iid.clone(),
                },
                mode: CalcMode::TargetQuantity(3),
                objective,
                progression_mode: Some(ProgressionMode::FrozenSnapshot),
                stage1_trials: 4,
                stage2_trials: 4,
                seed,
                ..ChainRequest::new(profile, ChainTarget::default())
            };
            let rep = runner.run_chain_two_stage(&req, &token, |_| {}).expect("item chain");
            if !rep.root.node_path.is_empty() {
                match runner.preview_node_alternatives(&req, &rep.root.node_path, &token) {
                    Ok(alts) => {
                        for alt in &alts {
                            prop_assert!(alt.wall_clock_hours.is_finite() && alt.wall_clock_hours >= 0.0);
                            prop_assert!(alt.active_hours.is_finite() && alt.active_hours >= 0.0);
                            prop_assert!(alt.passive_wall_hours.is_finite() && alt.passive_wall_hours >= 0.0);
                            prop_assert!(alt.true_net_gp_per_hr.is_finite());
                            prop_assert!(alt.effective_target_xp_per_hr.is_finite() && alt.effective_target_xp_per_hr >= 0.0);
                            prop_assert!(alt.death_probability.is_finite() && (0.0..=1.0).contains(&alt.death_probability));
                        }
                    }
                    Err(SimError::InvalidNodePath(_)) => {}
                    Err(e) => panic!("unexpected preview_node_alternatives error for {iid}: {e}"),
                }
            }
        }
    }
}

proptest! {
    #![proptest_config(proptest_cfg(3, 12))]

    #[test]
    fn prop_fuzz_live_quests_seeds_rankings_roi_and_planner(
        seed in any::<u64>(),
        level in prop_oneof![Just(30_u32), Just(70_u32), Just(99_u32)],
        use_bank in any::<bool>(),
        skill_idx in 0_usize..20,
        seed_idx in 0_usize..100,
        goal_pick in 0_u8..5,
        enemy_idx in 0_usize..200,
        item_idx in 0_usize..300,
    ) {
        let Some(catalog) = real_catalog::real_catalog() else { return Ok(()); };
        let Some(pools) = live_pools() else { return Ok(()); };
        let mut profile = PlayerProfile::default();
        set_levels(catalog, &mut profile, level);
        populate_bank_tier(catalog, &mut profile, 1);
        let token = SimJobToken::new();

        // 1. Quests
        let q_rep = plan_quest_progression(
            catalog,
            &QuestProgressionRequest {
                profile: profile.clone(),
                use_bank_stock: use_bank,
                min_thieving_success_chance: None,
            },
            &token,
        )
        .expect("quests");
        for q in &q_rep.quests {
            prop_assert!(q.total_estimated_hours.is_finite() && q.total_estimated_hours >= 0.0);
            for st in &q.steps {
                prop_assert!(st.estimated_hours.is_finite() && st.estimated_hours >= 0.0);
            }
        }

        // 2. Seeds
        if !pools.seed_ids.is_empty() {
            let s_id = &pools.seed_ids[seed_idx % pools.seed_ids.len()];
            let s_rep = plan_seed_finder(
                catalog,
                &SeedFinderRequest {
                    profile: profile.clone(),
                    targets: vec![SeedTargetQty {
                        item_id: s_id.clone(),
                        quantity: 5,
                    }],
                    use_bank_stock: use_bank,
                    allow_shop_purchases: true,
                    include_locked: true,
                    min_thieving_success_chance: None,
                },
                None,
                &token,
            )
            .expect("seed finder");
            prop_assert!(s_rep.total_hours.is_finite() && s_rep.total_hours >= 0.0);
            for st in &s_rep.steps {
                prop_assert!(st.hours.is_finite() && st.hours >= 0.0);
            }
        }

        // 3. Rankings cold-vs-warm cache exact bit parity
        let rank_skills = [
            "MelvorBase:Woodcutting",
            "MelvorBase:Mining",
            "MelvorBase:Fishing",
            "MelvorBase:Firemaking",
            "MelvorBase:Astrology",
        ];
        let r_skill = rank_skills[skill_idx % rank_skills.len()];
        let runner = SimRunner::new(Arc::new(catalog.clone()), profile.clone());
        let opts = RankingSimOptions {
            schedule_aware: false,
            preview_locked: false,
            use_bank_stock: use_bank,
            optimize_owned_gear: false,
            include_craft_ups: false,
            dynamic_leveling: false,
            steady_state_hours: 1.0,
            trials: 4,
        };
        let cold = runner
            .rank_skill_methods_with_config(&profile, Some(r_skill), ObjectiveMetric::TrueNetGpPerHr, opts, &token, |_| {})
            .expect("cold rank");
        let warm = runner
            .rank_skill_methods_with_config(&profile, Some(r_skill), ObjectiveMetric::TrueNetGpPerHr, opts, &token, |_| {})
            .expect("warm rank");
        prop_assert_eq!(cold.len(), warm.len());
        for (a, b) in cold.iter().zip(&warm) {
            prop_assert_eq!(&a.target_id, &b.target_id);
            prop_assert_eq!(a.true_net_gp_per_hr.to_bits(), b.true_net_gp_per_hr.to_bits());
            prop_assert_eq!(a.effective_target_xp_per_hr.to_bits(), b.effective_target_xp_per_hr.to_bits());
        }

        // 4. Upgrade ROI
        if let Some(target) = pools.skills_by_kind.first().and_then(|v| v.first()) {
            let roi = runner
                .evaluate_upgrade_roi(
                    &UpgradeRoiRequest {
                        profile: profile.clone(),
                        target: ChainTarget::SkillAction(target.clone()),
                        objective: ObjectiveMetric::TrueNetGpPerHr,
                        use_bank_stock: use_bank,
                        include_unaffordable: true,
                        max_results: 6,
                        seed,
                    },
                    &token,
                )
                .expect("upgrade roi");
            prop_assert!(roi.baseline_gp_per_hr.is_finite());
            prop_assert!(roi.baseline_xp_per_hr.is_finite() && roi.baseline_xp_per_hr >= 0.0);
            for entry in &roi.entries {
                prop_assert!(entry.cost_gp.is_finite() && entry.cost_gp >= 0.0);
                prop_assert!(entry.upgraded_gp_per_hr.is_finite());
                prop_assert!(entry.upgraded_xp_per_hr.is_finite() && entry.upgraded_xp_per_hr >= 0.0);
                if let Some(pb) = entry.payback_hours {
                    prop_assert!(pb.is_finite() && pb > 0.0, "bad payback_hours={pb} on {}", entry.upgrade_id);
                }
            }
        }

        // 5. Planner route (deep: false, rotating all Goal variants)
        let goal = match goal_pick {
            0 if !pools.craft_items.is_empty() => {
                let n = pools.craft_items.len();
                let start = item_idx % n;
                let picked = (0..n)
                    .map(|offset| &pools.craft_items[(start + offset) % n])
                    .find(|iid| {
                        catalog
                            .acquisition_index
                            .sources_for_item(iid, &profile, true)
                            .iter()
                            .any(|src| {
                                src.status.is_unlocked()
                                    || src.status.unmet().iter().all(|u| {
                                        u.required
                                            .zip(u.current)
                                            .is_some_and(|(r, c)| r <= c + 10.0)
                                    })
                            })
                    })
                    .unwrap_or(&pools.craft_items[start]);
                Goal::Item {
                    item_id: picked.clone(),
                    quantity: 3,
                    final_bank: true,
                }
            }
            1 => Goal::Level {
                skill_id: r_skill.to_string(),
                level: (level + 1).min(99),
                pin: None,
            },
            2 => {
                const FAST_MASTERY_SKILLS: &[&str] = &[
                    "MelvorBase:Woodcutting",
                    "MelvorBase:Mining",
                    "MelvorBase:Fishing",
                    "MelvorBase:Firemaking",
                    "MelvorBase:Astrology",
                    "MelvorBase:Thieving",
                ];
                Goal::Mastery {
                    skill_id: FAST_MASTERY_SKILLS[skill_idx % FAST_MASTERY_SKILLS.len()].to_string(),
                    rank_id: None,
                    min_thieving_success_chance: None,
                }
            }
            3 if !pools.enemies.is_empty() => Goal::Combat {
                target: CombatTarget::Enemy(pools.enemies[enemy_idx % pools.enemies.len()].clone()),
                duration_hours: Some(0.25),
                loadout_override: None,
                fighting_slayer_task: false,
            },
            _ => Goal::Next {},
        };
        let label = format!("{goal:?}");
        if let Ok(pr) = plan_route(
            &runner,
            &PlannerRequest {
                profile,
                goal,
                max_upgrades: 0,
                setup_hours: 0.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
            &token,
        ) {
            if let Some(r) = &pr.fastest {
                check_route(r, &label);
            }
            if let Some(r) = &pr.fewer_switches {
                check_route(r, &label);
            }
        }
    }
}

proptest! {
    #![proptest_config(proptest_cfg(24, 250))]

    #[test]
    fn prop_fuzz_live_passive_farming_and_ranching(
        seed in any::<u64>(),
        kind_v in 0_u8..3,
        idx in 0_usize..200,
        qty in 1_u64..6,
        level in prop_oneof![Just(1_u32), Just(40_u32), Just(99_u32)],
        bank_tier in 0_u8..3,
        sched_v in 0_u8..3,
        use_treats in any::<bool>(),
        watered in any::<bool>(),
        automated in any::<bool>(),
        assume_inf in any::<bool>(),
    ) {
        let Some(catalog) = real_catalog::real_catalog() else { return Ok(()); };
        let Some(pools) = live_pools() else { return Ok(()); };
        let mut profile = PlayerProfile::default();
        set_levels(catalog, &mut profile, level);
        populate_bank_tier(catalog, &mut profile, bank_tier);
        let sched = match sched_v {
            0 => AfkSchedule::Continuous,
            1 => AfkSchedule::SingleWindow {
                hours: 4.0,
                offline_cap_hours: None,
            },
            _ => AfkSchedule::Repeating(vec![2.0, 6.0]),
        };
        let mut demand = match kind_v {
            0 if !pools.farming_recipes.is_empty() => {
                PassiveDemand::farming(pools.farming_recipes[idx % pools.farming_recipes.len()].clone(), qty)
            }
            1 if !pools.grain_mill_recipes.is_empty() => {
                PassiveDemand::grain_mill(pools.grain_mill_recipes[idx % pools.grain_mill_recipes.len()].clone(), qty)
            }
            _ if !pools.ranching_animals.is_empty() => {
                PassiveDemand::ranching(pools.ranching_animals[idx % pools.ranching_animals.len()].clone(), None, qty)
            }
            _ => return Ok(()),
        };
        demand = demand
            .with_use_treats(use_treats)
            .with_water(watered)
            .with_automated(automated)
            .with_assume_infinite_inputs(assume_inf);
        let plan = partition_passive_slots(catalog, &profile, &[demand], &sched, false);
        let out = simulate_passive_trial(
            catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(seed),
        );
        prop_assert!(out.passive_wall_hours.is_finite() && out.passive_wall_hours >= 0.0);
        prop_assert!(out.active_overhead_hours.is_finite() && out.active_overhead_hours >= 0.0);
        for &h in out.demand_wall_hours.values() {
            prop_assert!(h.is_finite() && h >= 0.0);
        }
        for &xp in out.xp_by_skill.values() {
            prop_assert!(xp.is_finite() && xp >= 0.0);
        }
        if !assume_inf {
            for (iid, &used) in &out.ingredients_consumed {
                let start = profile.owned_pool.consumable_quantity(iid);
                let produced = out
                    .products
                    .get(iid)
                    .copied()
                    .unwrap_or(0)
                    .saturating_add(out.byproducts.get(iid).copied().unwrap_or(0));
                prop_assert!(
                    used <= start.saturating_add(produced),
                    "passive ingredient {iid} overspent: used={used} > start={start} + prod={produced}"
                );
            }
        }
        // Determinism
        let dup = simulate_passive_trial(
            catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(seed),
        );
        prop_assert_eq!(out.passive_wall_hours.to_bits(), dup.passive_wall_hours.to_bits());
        prop_assert_eq!(&out.products, &dup.products);
        prop_assert_eq!(&out.ingredients_consumed, &dup.ingredients_consumed);
    }
}

#[test]
fn exhaustive_live_catalog_combat_and_skills_sweep() {
    let Some(catalog) = real_catalog::real_catalog() else {
        eprintln!("Skipping exhaustive live catalog sweep (Melvor Idle 2 install not detected)");
        return;
    };
    let Some(pools) = live_pools() else {
        return;
    };

    let mut profile = PlayerProfile::default();
    set_levels(catalog, &mut profile, 99);
    populate_bank_tier(catalog, &mut profile, 2);

    // 1. Every live enemy, dungeon, slayer master (melee, thrown knife, fallback-spell staff)
    let mut kits: Vec<(&str, SkillLoadout)> = vec![("unarmed", SkillLoadout::default())];
    if let Some(w) = pools.melee_weapons.first() {
        let mut lo = SkillLoadout {
            attack_stance: first_valid_stance(catalog, w),
            ..Default::default()
        };
        lo.equipment.insert("MelvorBase:Weapon".into(), w.clone());
        if let Some(f) = pools.food_items.first() {
            lo.food = Some(ConsumableSlotConfig::new(f, DepletionMode::Infinite));
        }
        kits.push(("melee", lo));
    }
    if let Some(w) = pools.thrown_weapons.first() {
        let mut lo = SkillLoadout {
            attack_stance: first_valid_stance(catalog, w),
            ..Default::default()
        };
        lo.equipment.insert("MelvorBase:Weapon".into(), w.clone());
        if let Some(f) = pools.food_items.first() {
            lo.food = Some(ConsumableSlotConfig::new(f, DepletionMode::Infinite));
        }
        kits.push(("thrown", lo));
    }
    if let Some(w) = pools.magic_weapons.first() {
        let mut lo = SkillLoadout {
            attack_stance: first_valid_stance(catalog, w),
            magic_spell: None, // explicit fallback-spell path
            ..Default::default()
        };
        lo.equipment.insert("MelvorBase:Weapon".into(), w.clone());
        if let Some(f) = pools.food_items.first() {
            lo.food = Some(ConsumableSlotConfig::new(f, DepletionMode::Infinite));
        }
        kits.push(("staff_fallback", lo));
    }

    let t0 = Instant::now();
    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        ignore_unlock_requirements: true,
        populate_bracket_cache: false,
        max_duration_hours: 0.1,
        ..Default::default()
    };
    for (kit_name, lo) in &kits {
        for eid in &pools.enemies {
            if let Some(sum) = build_encounter_summary(catalog, &profile, lo, eid, None, true) {
                let est = analytical_encounter_estimate(&sum);
                assert!(
                    est.avg_hit.is_finite() && est.enemy_ehp.is_finite(),
                    "{kit_name} {eid}"
                );
            }
            let out = simulate_combat_trial_with_config(
                catalog,
                &profile,
                lo,
                &CombatTarget::Enemy(eid.clone()),
                CombatStopCondition::DurationHours(0.05),
                None,
                &cfg,
                &mut Xoshiro256PlusPlus::seed_from_u64(101),
            );
            assert!(
                out.elapsed_hours.is_finite() && (0.0..=1.0).contains(&out.death_probability),
                "{kit_name} {eid}"
            );
        }
        for did in &pools.dungeons {
            let out = simulate_combat_trial_with_config(
                catalog,
                &profile,
                lo,
                &CombatTarget::Dungeon(did.clone()),
                CombatStopCondition::DurationHours(0.05),
                None,
                &cfg,
                &mut Xoshiro256PlusPlus::seed_from_u64(102),
            );
            assert!(
                out.elapsed_hours.is_finite() && (0.0..=1.0).contains(&out.death_probability),
                "{kit_name} {did}"
            );
        }
        for mid in &pools.slayer_masters {
            let out = simulate_combat_trial_with_config(
                catalog,
                &profile,
                lo,
                &CombatTarget::SlayerMaster(mid.clone()),
                CombatStopCondition::DurationHours(0.05),
                None,
                &cfg,
                &mut Xoshiro256PlusPlus::seed_from_u64(103),
            );
            assert!(
                out.elapsed_hours.is_finite() && (0.0..=1.0).contains(&out.death_probability),
                "{kit_name} {mid}"
            );
        }
    }
    eprintln!(
        "[sweep] combat ({} kits x {} enemies / {} dungeons / {} slayer masters): {:.2}s",
        kits.len(),
        pools.enemies.len(),
        pools.dungeons.len(),
        pools.slayer_masters.len(),
        t0.elapsed().as_secs_f64()
    );

    // 2. Every live recipe/animal/course/constellation across all 11 skills
    let t1 = Instant::now();
    let scfg = SkillSimConfig {
        stop_condition: StopCondition::DurationHours(0.05),
        progression_mode: ProgressionMode::FrozenSnapshot,
        ignore_unlock_requirements: true,
        max_duration_hours: 0.1,
        ..Default::default()
    };
    let mut base_lo = SkillLoadout::default();
    if let Some(f) = pools.food_items.first() {
        base_lo.food = Some(ConsumableSlotConfig::new(f, DepletionMode::Infinite));
    }
    for target in &pools.all_skill_targets {
        let out = simulate_skill_trial(
            catalog,
            &profile,
            &base_lo,
            target,
            &scfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(202),
        );
        assert!(
            out.elapsed_hours.is_finite() && out.elapsed_hours >= 0.0,
            "{target:?}"
        );
        for xp in out.xp_gained.values() {
            assert!(xp.is_finite() && *xp >= 0.0, "{target:?}");
        }
    }
    eprintln!(
        "[sweep] all 11 skills ({} targets): {:.2}s",
        pools.all_skill_targets.len(),
        t1.elapsed().as_secs_f64()
    );

    // 3. Mid-level (Lv 52, partial bank) Mastery Rush sweep across ALL skills, both bank modes
    let mut mid_profile = PlayerProfile::default();
    set_levels(catalog, &mut mid_profile, 52);
    populate_bank_tier(catalog, &mut mid_profile, 1);
    let token = SimJobToken::new();
    for skill_id in &pools.mastery_skills {
        for use_bank_stock in [true, false] {
            let ts = Instant::now();
            let rep = plan_mastery_rush(
                catalog,
                &MasteryRushRequest {
                    profile: mid_profile.clone(),
                    skill_id: skill_id.clone(),
                    target_rank_id: None,
                    use_bank_stock,
                    include_locked: true,
                    min_thieving_success_chance: None,
                },
                None,
                &token,
            )
            .unwrap_or_else(|e| {
                panic!("Mastery sweep failed for {skill_id} (use_bank={use_bank_stock}): {e}")
            });
            check_mastery_report(catalog, &mid_profile, skill_id, use_bank_stock, &rep);
            eprintln!(
                "[mastery] {skill_id} use_bank={use_bank_stock}: {:.2}s ({} rec, {} all, {:.2}h total)",
                ts.elapsed().as_secs_f64(),
                rep.recommended_steps.len(),
                rep.all_tasks.len(),
                rep.total_rush_hours
            );
        }
    }
}
