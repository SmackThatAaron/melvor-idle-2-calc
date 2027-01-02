use std::collections::BTreeMap;

use mi2_data::GameCatalog;
use mi2_data::profile::{PlayerProfile, SkillLoadout};
use mi2_data::requirements::{
    Requirement, RequirementKind, evaluate_requirements, partition_condition_group,
};
use rand_xoshiro::Xoshiro256PlusPlus;

use crate::chain::{
    ActiveBuffSummary, ActivityDropSummary, is_gp_currency, item_drop_value_gp,
    summarize_active_buffs,
};
use crate::skills::{
    SimRuntime, SkillActionTarget, SkillSimConfig, SkillTrialOutcome, StopReason, TriggerEvent,
    next_inclusive_i64, roll_chance, roll_weighted,
};
use crate::stats::{
    AggregatedStats, ModifierContext, TICK_INTERVAL_MS, aggregate_stats, combine_group_a,
    ms_to_ticks, ticks_to_ms,
};

const BASE_STUN_INTERVAL_MS: f64 = 2000.0;

struct ThievingTargetCache {
    stats: AggregatedStats,
    interval_ticks: u64,
    stun_interval_ticks: u64,
    success_chance: f64,
    max_stages: i64,
    common_loot_chance: f64,
    rare_loot_chance: f64,
    currency_loot_chance: f64,
    currency_range: Option<(String, i64, i64)>,
    fortune: f64,
    doubling_chance: f64,
    skip_stage_chance: f64,
    stun_avoidance_chance: f64,
    damage_avoidance_chance: f64,
    same_area_pickpocket_chance: f64,
    xp_per_completion: f64,
}

struct SameAreaTargetCache {
    recipe_id: String,
    cache: ThievingTargetCache,
}

fn build_same_area_caches(
    rt: &SimRuntime<'_>,
    primary: &mi2_data::ThievingRecipe,
    same_area_chance: f64,
) -> Vec<SameAreaTargetCache> {
    if same_area_chance <= 0.0 {
        return Vec::new();
    }
    rt.catalog
        .thieving_recipes
        .values()
        .filter(|other| {
            other.id != primary.id
                && other.category == primary.category
                && other.recipe_type == primary.recipe_type
                && (rt.cfg.ignore_unlock_requirements
                    || (evaluate_requirements(
                        &other.requirements,
                        &rt.working_profile,
                        rt.catalog,
                    )
                    .is_unlocked()
                        && evaluate_requirements(
                            &other.access_requirements,
                            &rt.working_profile,
                            rt.catalog,
                        )
                        .is_unlocked()
                        && evaluate_requirements(
                            &other.display_requirements,
                            &rt.working_profile,
                            rt.catalog,
                        )
                        .is_unlocked()))
        })
        .map(|other| SameAreaTargetCache {
            recipe_id: other.id.clone(),
            cache: build_thieving_cache(rt, other),
        })
        .collect()
}

/// Computes `ThievingActionStats.GetStealth`.
pub fn compute_thieving_stealth(level: u32, flat: f64, pct: f64) -> f64 {
    combine_group_a(f64::from(level), flat, pct)
        .floor()
        .max(0.0)
}

/// Computes `ThievingActionStats.GetSuccessChance`.
pub fn compute_thieving_success_chance(perception: f64, stealth: f64) -> f64 {
    ((100.0 + stealth) / (100.0 + perception)).clamp(0.0, 1.0)
}

/// Exact closed-form expected rates and full drop pool for a Thieving target under the given
/// profile and loadout (matching Melvor Idle 2's `ThievingActionStats` / `AddPickpocketRewards`).
#[derive(Debug, Clone)]
pub struct ThievingAnalyticalSummary {
    pub stealth: f64,
    pub perception: f64,
    pub success_chance: f64,
    pub attempts_per_hr: f64,
    pub successes_per_hr: f64,
    pub completions_per_hr: f64,
    pub expected_successes_per_completion: f64,
    pub xp_per_hr: f64,
    pub gross_gp_per_hr: f64,
    pub per_success_item_qty: BTreeMap<String, f64>,
    pub per_completion_item_qty: BTreeMap<String, f64>,
    pub per_success_gp: f64,
    pub drops: Vec<ActivityDropSummary>,
    pub active_buffs: Vec<ActiveBuffSummary>,
}

fn expected_fortune_qty(min_q: i64, max_q: i64, fortune: f64, doubling: f64) -> f64 {
    let lo = min_q.max(1);
    let hi = max_q.max(lo);
    let mult = 1.0 + fortune / 100.0;
    let span = hi.saturating_sub(lo);
    let mean_qty = if span <= 1024 {
        let sum: f64 = (lo..=hi)
            .map(|q| ((q as f64) * mult).floor().max(0.0))
            .sum();
        sum / (span as f64 + 1.0)
    } else {
        let mid = 0.5 * (lo as f64 + hi as f64);
        (mid * mult).floor().max(0.0)
    };
    mean_qty * (1.0 + doubling.clamp(0.0, 1.0))
}

struct ThievingAnalyticalStats {
    stats: AggregatedStats,
    interval_ms: f64,
    stun_ms: f64,
    stealth: f64,
    perception: f64,
    success_chance: f64,
    max_stages: i64,
    common_loot_chance: f64,
    rare_loot_chance: f64,
    currency_loot_chance: f64,
    currency_range: Option<(String, i64, i64)>,
    fortune: f64,
    doubling_chance: f64,
    skip_stage_chance: f64,
    stun_avoidance_chance: f64,
    same_area_pickpocket_chance: f64,
    xp_per_completion: f64,
}

/// Strips bare toolbelt consumables (not governed by `loadout.potion` or `loadout.extra_consumables`)
/// that have zero stock in `profile.owned_pool`, so analytical/advisory queries never grant free
/// stats from empty consumable slots.
pub(crate) fn strip_zero_stock_bare_toolbelt_consumables<'a>(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &'a SkillLoadout,
) -> std::borrow::Cow<'a, SkillLoadout> {
    let stale_slots: Vec<String> = loadout
        .toolbelt
        .iter()
        .filter(|(slot_id, item_id)| {
            if loadout
                .potion
                .as_ref()
                .is_some_and(|p| p.item_id == **item_id)
            {
                return false;
            }
            if loadout.extra_consumables.contains_key(*slot_id)
                || loadout
                    .extra_consumables
                    .values()
                    .any(|c| c.item_id == **item_id)
            {
                return false;
            }
            let is_consumable = catalog
                .items
                .get(*item_id)
                .and_then(|it| it.capabilities.toolbelt.as_ref())
                .is_some_and(|tb| !tb.consumes_on.is_empty());
            is_consumable && profile.owned_pool.consumable_quantity(item_id) == 0
        })
        .map(|(slot_id, _)| slot_id.clone())
        .collect();
    if stale_slots.is_empty() {
        std::borrow::Cow::Borrowed(loadout)
    } else {
        let mut copy = loadout.clone();
        for slot_id in stale_slots {
            copy.toolbelt.remove(&slot_id);
        }
        std::borrow::Cow::Owned(copy)
    }
}

fn compute_analytical_stats(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    recipe: &mi2_data::ThievingRecipe,
) -> ThievingAnalyticalStats {
    let mut ctx = ModifierContext::for_skill("MelvorBase:Thieving")
        .with_recipe(&recipe.id)
        .with_category(&recipe.category)
        .with_location(&recipe.category);
    ctx.recipe_type = recipe.recipe_type.clone();
    ctx.time_weather = Some(profile.time_weather.clone());
    ctx.require_consumable_stock = true;
    crate::stats::populate_profile_bonus_events(&mut ctx, profile, Some("MelvorBase:Thieving"));

    let eff_loadout = strip_zero_stock_bare_toolbelt_consumables(catalog, profile, loadout);
    let stats = aggregate_stats(catalog, profile, &eff_loadout, &ctx);

    let flat_int = stats.component_value("MelvorBase:ThievingAction", "FlatInterval");
    let pct_int = stats.component_value("MelvorBase:ThievingAction", "PercentInterval");
    let interval_ms = ticks_to_ms(ms_to_ticks(
        combine_group_a(recipe.base_interval, flat_int, pct_int)
            .floor()
            .max(TICK_INTERVAL_MS),
    ));

    let flat_stun = stats.component_value("MelvorBase:ThievingAction", "FlatStunInterval");
    let pct_stun = stats.component_value("MelvorBase:ThievingAction", "PercentStunInterval");
    let stun_ms = ticks_to_ms(ms_to_ticks(
        combine_group_a(BASE_STUN_INTERVAL_MS, flat_stun, pct_stun)
            .floor()
            .max(TICK_INTERVAL_MS),
    ));

    let thieving_lvl = profile.skill_level("MelvorBase:Thieving").max(1);
    let flat_stealth = stats.component_value("MelvorBase:ThievingAction", "FlatStealth");
    let pct_stealth = stats.component_value("MelvorBase:ThievingAction", "PercentStealth");
    let stealth = compute_thieving_stealth(thieving_lvl, flat_stealth, pct_stealth);

    let flat_perc = stats.component_value("MelvorBase:ThievingAction", "FlatPerception");
    let pct_perc = stats.component_value("MelvorBase:ThievingAction", "PercentPerception");
    let perception = combine_group_a(recipe.perception, flat_perc, pct_perc)
        .floor()
        .max(0.0);

    let success_chance = compute_thieving_success_chance(perception, stealth);
    let flat_stages = stats.component_value("MelvorBase:ThievingAction", "FlatStages");
    let max_stages = (recipe.stages + flat_stages.trunc() as i64).max(1);

    let common_loot_chance = (recipe.base_common_loot_chance
        * (1.0 + stats.component_value("MelvorBase:ThievingAction", "PercentCommonLootChance")))
    .clamp(0.0, 1.0);
    let rare_loot_chance = (recipe.base_rare_loot_chance
        * (1.0 + stats.component_value("MelvorBase:ThievingAction", "PercentRareLootChance")))
    .clamp(0.0, 1.0);
    let currency_loot_chance = (recipe.base_currency_loot_chance
        * (1.0 + stats.component_value("MelvorBase:ThievingAction", "PercentCurrencyLootChance")))
    .clamp(0.0, 1.0);

    let flat_curr = stats.component_value("MelvorBase:ThievingAction", "FlatCurrencyReward");
    let pct_curr = stats.component_value("MelvorBase:ThievingAction", "PercentCurrencyReward");
    let currency_range = recipe.currency_reward.as_ref().map(|cr| {
        let min_q = combine_group_a(cr.min_quantity as f64, flat_curr, pct_curr)
            .floor()
            .max(0.0) as i64;
        let max_q = combine_group_a(cr.max_quantity as f64, flat_curr, pct_curr)
            .floor()
            .max(min_q as f64) as i64;
        (cr.currency_id.clone(), min_q, max_q)
    });

    let flat_fortune = stats.component_value("MelvorBase:ThievingAction", "FlatFortune");
    let flat_fortune_under =
        stats.component_value("MelvorBase:ThievingAction", "FlatFortuneUnderSuccess");
    let fortune = flat_fortune
        + if success_chance < 1.0 {
            flat_fortune_under
        } else {
            0.0
        };

    let doubling_chance = stats
        .component_value("MelvorBase:ThievingAction", "DoublingChance")
        .clamp(0.0, 1.0);
    let skip_stage_chance = stats
        .component_value("MelvorBase:ThievingAction", "SkipStageChance")
        .clamp(0.0, 1.0);
    let stun_avoidance_chance = stats
        .component_value("MelvorBase:ThievingAction", "StunAvoidanceChance")
        .clamp(0.0, 1.0);
    let same_area_pickpocket_chance = stats
        .component_value("MelvorBase:ThievingAction", "SameAreaPickpocketChance")
        .clamp(0.0, 1.0);
    let xp_per_completion = stats.compute_xp_to_add(recipe.base_experience).final_value;

    ThievingAnalyticalStats {
        stats,
        interval_ms,
        stun_ms,
        stealth,
        perception,
        success_chance,
        max_stages,
        common_loot_chance,
        rare_loot_chance,
        currency_loot_chance,
        currency_range,
        fortune,
        doubling_chance,
        skip_stage_chance,
        stun_avoidance_chance,
        same_area_pickpocket_chance,
        xp_per_completion,
    }
}

fn accumulate_table_ev(
    table: &[mi2_data::WeightedItemDrop],
    roll_prob: f64,
    fortune: f64,
    doubling_chance: f64,
    out: &mut BTreeMap<String, f64>,
) {
    if table.is_empty() || roll_prob <= 0.0 {
        return;
    }
    let total_w: f64 = table
        .iter()
        .map(|d| {
            if d.weight.is_finite() && d.weight > 0.0 {
                d.weight
            } else {
                0.0
            }
        })
        .sum();
    if !total_w.is_finite() || total_w <= 0.0 {
        return;
    }
    for drop in table {
        let w = if drop.weight.is_finite() && drop.weight > 0.0 {
            drop.weight
        } else {
            continue;
        };
        let exp_q = expected_fortune_qty(
            drop.min_quantity,
            drop.max_quantity,
            fortune,
            doubling_chance,
        );
        let contrib = roll_prob * (w / total_w) * exp_q;
        if contrib > 0.0 {
            *out.entry(drop.item_id.clone()).or_insert(0.0) += contrib;
        }
    }
}

fn accumulate_pickpocket_ev(
    recipe: &mi2_data::ThievingRecipe,
    st: &ThievingAnalyticalStats,
    scale: f64,
    per_success_item_qty: &mut BTreeMap<String, f64>,
    per_success_gp: &mut f64,
) {
    if scale <= 0.0 {
        return;
    }
    if let Some((curr_id, min_q, max_q)) = &st.currency_range
        && st.currency_loot_chance > 0.0
        && is_gp_currency(curr_id)
    {
        *per_success_gp += scale * st.currency_loot_chance * 0.5 * (*min_q as f64 + *max_q as f64);
    }
    accumulate_table_ev(
        &recipe.common_drop_table,
        scale * st.common_loot_chance,
        st.fortune,
        st.doubling_chance,
        per_success_item_qty,
    );
    accumulate_table_ev(
        &recipe.rare_drop_table,
        scale * st.rare_loot_chance,
        st.fortune,
        st.doubling_chance,
        per_success_item_qty,
    );
}

/// Evaluates exact analytical GP/hr, XP/hr, completion rate, and complete expected drop pool for
/// `recipe`, including direct currency, common, rare, completion, and same-area pickpocket drops,
/// plus recursive openable container EV and `keep_items`.
pub fn evaluate_thieving_analytical(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    recipe: &mi2_data::ThievingRecipe,
) -> ThievingAnalyticalSummary {
    let eff_loadout = strip_zero_stock_bare_toolbelt_consumables(catalog, profile, loadout);
    let st = compute_analytical_stats(catalog, profile, eff_loadout.as_ref(), recipe);
    let expected_ms_per_attempt =
        st.interval_ms + (1.0 - st.success_chance) * (1.0 - st.stun_avoidance_chance) * st.stun_ms;
    let attempts_per_hr = 3_600_000.0 / expected_ms_per_attempt.max(TICK_INTERVAL_MS);
    let successes_per_hr = attempts_per_hr * st.success_chance;

    let max_s = st.max_stages as usize;
    let mut dp = vec![0.0_f64; max_s + 3];
    for s in (1..=max_s).rev() {
        dp[s] = 1.0 + (1.0 - st.skip_stage_chance) * dp[s + 1] + st.skip_stage_chance * dp[s + 2];
    }
    let expected_successes_per_completion = dp[1].max(1.0);
    let completions_per_hr = successes_per_hr / expected_successes_per_completion;
    let xp_per_hr = completions_per_hr * st.xp_per_completion;

    let mut per_success_item_qty = BTreeMap::new();
    let mut per_completion_item_qty = BTreeMap::new();
    let mut per_success_gp = 0.0;

    accumulate_pickpocket_ev(
        recipe,
        &st,
        1.0,
        &mut per_success_item_qty,
        &mut per_success_gp,
    );
    accumulate_table_ev(
        &recipe.completion_drop_table,
        1.0,
        st.fortune,
        st.doubling_chance,
        &mut per_completion_item_qty,
    );

    if st.same_area_pickpocket_chance > 0.0 {
        let synced_profile: std::borrow::Cow<'_, PlayerProfile> =
            if profile.skill_loadouts.get("MelvorBase:Thieving") == Some(eff_loadout.as_ref()) {
                std::borrow::Cow::Borrowed(profile)
            } else {
                let mut p = profile.clone();
                p.skill_loadouts
                    .insert("MelvorBase:Thieving".into(), eff_loadout.as_ref().clone());
                std::borrow::Cow::Owned(p)
            };
        let req_profile = synced_profile.as_ref();
        for other in catalog.thieving_recipes.values() {
            if other.id == recipe.id
                || other.category != recipe.category
                || other.recipe_type != recipe.recipe_type
            {
                continue;
            }
            if !evaluate_requirements(&other.requirements, req_profile, catalog).is_unlocked()
                || !evaluate_requirements(&other.access_requirements, req_profile, catalog)
                    .is_unlocked()
                || !evaluate_requirements(&other.display_requirements, req_profile, catalog)
                    .is_unlocked()
            {
                continue;
            }
            let other_st = compute_analytical_stats(catalog, profile, eff_loadout.as_ref(), other);
            let scale = st.same_area_pickpocket_chance * other_st.success_chance;
            accumulate_pickpocket_ev(
                other,
                &other_st,
                scale,
                &mut per_success_item_qty,
                &mut per_success_gp,
            );
        }
    }

    let primary_item_id = recipe
        .completion_drop_table
        .first()
        .or_else(|| recipe.common_drop_table.first())
        .map(|d| d.item_id.as_str());

    let mut qty_per_hr_by_item: BTreeMap<String, f64> = BTreeMap::new();
    for (iid, q) in &per_success_item_qty {
        *qty_per_hr_by_item.entry(iid.clone()).or_insert(0.0) += q * successes_per_hr;
    }
    for (iid, q) in &per_completion_item_qty {
        *qty_per_hr_by_item.entry(iid.clone()).or_insert(0.0) += q * completions_per_hr;
    }

    let mut drops: Vec<ActivityDropSummary> = Vec::new();
    let mut gross_gp_per_hr = 0.0;
    for (iid, qty_per_hr) in qty_per_hr_by_item {
        if qty_per_hr <= 1e-12 {
            continue;
        }
        let (unit_gp, is_openable_ev) = item_drop_value_gp(catalog, &iid);
        let kept = profile.keep_items.contains(&iid);
        let gp_per_hr = if kept { 0.0 } else { qty_per_hr * unit_gp };
        gross_gp_per_hr += gp_per_hr;
        let display_name = catalog
            .items
            .get(&iid)
            .map_or_else(|| iid.clone(), |it| it.display_name.clone());
        drops.push(ActivityDropSummary {
            is_primary: primary_item_id == Some(iid.as_str()),
            item_id: iid,
            display_name,
            is_currency: false,
            qty_per_hr,
            total_qty: qty_per_hr,
            unit_gp,
            is_openable_ev,
            gp_per_hr,
            total_gp: gp_per_hr,
            kept,
            kept_globally: kept,
        });
    }

    let gp_hr_direct = per_success_gp * successes_per_hr;
    if gp_hr_direct > 1e-12 {
        gross_gp_per_hr += gp_hr_direct;
        let display_name = catalog
            .currencies
            .get("MelvorBase:GoldPieces")
            .map_or_else(|| "Gold Pieces".to_string(), |c| c.display_name.clone());
        drops.push(ActivityDropSummary {
            item_id: "MelvorBase:GoldPieces".to_string(),
            display_name,
            is_currency: true,
            qty_per_hr: gp_hr_direct,
            total_qty: gp_hr_direct,
            unit_gp: 1.0,
            is_openable_ev: false,
            gp_per_hr: gp_hr_direct,
            total_gp: gp_hr_direct,
            kept: false,
            kept_globally: false,
            is_primary: false,
        });
    }

    drops.sort_by(|a, b| {
        b.gp_per_hr
            .total_cmp(&a.gp_per_hr)
            .then_with(|| (b.qty_per_hr * b.unit_gp).total_cmp(&(a.qty_per_hr * a.unit_gp)))
            .then_with(|| b.qty_per_hr.total_cmp(&a.qty_per_hr))
            .then_with(|| a.item_id.cmp(&b.item_id))
    });

    let active_buffs = summarize_active_buffs(&st.stats);
    ThievingAnalyticalSummary {
        stealth: st.stealth,
        perception: st.perception,
        success_chance: st.success_chance,
        attempts_per_hr,
        successes_per_hr,
        completions_per_hr,
        expected_successes_per_completion,
        xp_per_hr,
        gross_gp_per_hr,
        per_success_item_qty,
        per_completion_item_qty,
        per_success_gp,
        drops,
        active_buffs,
    }
}

fn build_thieving_cache(
    rt: &SimRuntime<'_>,
    recipe: &mi2_data::ThievingRecipe,
) -> ThievingTargetCache {
    let mut ctx = rt
        .base_modifier_context()
        .with_recipe(&recipe.id)
        .with_category(&recipe.category)
        .with_location(&recipe.category);
    ctx.recipe_type = recipe.recipe_type.clone();

    let stats = rt.aggregate(&ctx);

    let flat_int = stats.component_value("MelvorBase:ThievingAction", "FlatInterval");
    let pct_int = stats.component_value("MelvorBase:ThievingAction", "PercentInterval");
    let interval_ms = combine_group_a(recipe.base_interval, flat_int, pct_int)
        .floor()
        .max(TICK_INTERVAL_MS);

    let flat_stun = stats.component_value("MelvorBase:ThievingAction", "FlatStunInterval");
    let pct_stun = stats.component_value("MelvorBase:ThievingAction", "PercentStunInterval");
    let stun_ms = combine_group_a(BASE_STUN_INTERVAL_MS, flat_stun, pct_stun)
        .floor()
        .max(TICK_INTERVAL_MS);

    let thieving_lvl = rt.working_profile.skill_level("MelvorBase:Thieving").max(1);
    let flat_stealth = stats.component_value("MelvorBase:ThievingAction", "FlatStealth");
    let pct_stealth = stats.component_value("MelvorBase:ThievingAction", "PercentStealth");
    let stealth = compute_thieving_stealth(thieving_lvl, flat_stealth, pct_stealth);

    let flat_perc = stats.component_value("MelvorBase:ThievingAction", "FlatPerception");
    let pct_perc = stats.component_value("MelvorBase:ThievingAction", "PercentPerception");
    let perception = combine_group_a(recipe.perception, flat_perc, pct_perc)
        .floor()
        .max(0.0);

    let success_chance = compute_thieving_success_chance(perception, stealth);

    let flat_stages = stats.component_value("MelvorBase:ThievingAction", "FlatStages");
    let max_stages = (recipe.stages + flat_stages.trunc() as i64).max(1);

    let common_loot_chance = (recipe.base_common_loot_chance
        * (1.0 + stats.component_value("MelvorBase:ThievingAction", "PercentCommonLootChance")))
    .clamp(0.0, 1.0);
    let rare_loot_chance = (recipe.base_rare_loot_chance
        * (1.0 + stats.component_value("MelvorBase:ThievingAction", "PercentRareLootChance")))
    .clamp(0.0, 1.0);
    let currency_loot_chance = (recipe.base_currency_loot_chance
        * (1.0 + stats.component_value("MelvorBase:ThievingAction", "PercentCurrencyLootChance")))
    .clamp(0.0, 1.0);

    let flat_curr = stats.component_value("MelvorBase:ThievingAction", "FlatCurrencyReward");
    let pct_curr = stats.component_value("MelvorBase:ThievingAction", "PercentCurrencyReward");
    let currency_range = recipe.currency_reward.as_ref().map(|cr| {
        let min_q = combine_group_a(cr.min_quantity as f64, flat_curr, pct_curr)
            .floor()
            .max(0.0) as i64;
        let max_q = combine_group_a(cr.max_quantity as f64, flat_curr, pct_curr)
            .floor()
            .max(min_q as f64) as i64;
        (cr.currency_id.clone(), min_q, max_q)
    });

    let flat_fortune = stats.component_value("MelvorBase:ThievingAction", "FlatFortune");
    let flat_fortune_under =
        stats.component_value("MelvorBase:ThievingAction", "FlatFortuneUnderSuccess");
    let fortune = flat_fortune
        + if success_chance < 1.0 {
            flat_fortune_under
        } else {
            0.0
        };

    let doubling_chance = stats.component_value("MelvorBase:ThievingAction", "DoublingChance");
    let skip_stage_chance = stats.component_value("MelvorBase:ThievingAction", "SkipStageChance");
    let stun_avoidance_chance =
        stats.component_value("MelvorBase:ThievingAction", "StunAvoidanceChance");
    let damage_avoidance_chance =
        stats.component_value("MelvorBase:ThievingAction", "DamageAvoidanceChance");
    let same_area_pickpocket_chance =
        stats.component_value("MelvorBase:ThievingAction", "SameAreaPickpocketChance");
    let xp_per_completion = stats.compute_xp_to_add(recipe.base_experience).final_value;

    ThievingTargetCache {
        stats,
        interval_ticks: ms_to_ticks(interval_ms),
        stun_interval_ticks: ms_to_ticks(stun_ms),
        success_chance,
        max_stages,
        common_loot_chance,
        rare_loot_chance,
        currency_loot_chance,
        currency_range,
        fortune,
        doubling_chance,
        skip_stage_chance,
        stun_avoidance_chance,
        damage_avoidance_chance,
        same_area_pickpocket_chance,
        xp_per_completion,
    }
}

fn roll_thieving_table(
    table: &[mi2_data::WeightedItemDrop],
    fortune: f64,
    doubling_chance: f64,
    as_byproduct: bool,
    rt: &mut SimRuntime<'_>,
    rng: &mut Xoshiro256PlusPlus,
) {
    let Some(drop) = roll_weighted(rng, table, |d| d.weight) else {
        return;
    };
    let raw_qty = next_inclusive_i64(rng, drop.min_quantity, drop.max_quantity).max(1);
    let mut qty = ((raw_qty as f64) * (1.0 + fortune / 100.0))
        .floor()
        .max(0.0) as u64;
    if roll_chance(rng, doubling_chance) {
        qty *= 2;
        rt.doubling_procs += 1;
    }
    if as_byproduct {
        rt.record_byproduct(&drop.item_id, qty, rng);
    } else {
        rt.record_primary_item(&drop.item_id, qty, rng);
    }
}

fn grant_pickpocket_rewards(
    recipe: &mi2_data::ThievingRecipe,
    cache: &ThievingTargetCache,
    as_extra_area: bool,
    rt: &mut SimRuntime<'_>,
    rng: &mut Xoshiro256PlusPlus,
) {
    if let Some((curr_id, min_q, max_q)) = &cache.currency_range
        && roll_chance(rng, cache.currency_loot_chance)
    {
        let amt = next_inclusive_i64(rng, *min_q, *max_q).max(0) as u64;
        rt.record_currency_gained(curr_id, amt, rng);
    }
    if !recipe.common_drop_table.is_empty() && roll_chance(rng, cache.common_loot_chance) {
        roll_thieving_table(
            &recipe.common_drop_table,
            cache.fortune,
            cache.doubling_chance,
            as_extra_area,
            rt,
            rng,
        );
    }
    if !recipe.rare_drop_table.is_empty() && roll_chance(rng, cache.rare_loot_chance) {
        roll_thieving_table(
            &recipe.rare_drop_table,
            cache.fortune,
            cache.doubling_chance,
            true,
            rt,
            rng,
        );
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn simulate_thieving<const DEMAND_ONLY: bool>(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &SkillActionTarget,
    recipe_id: &str,
    cfg: &SkillSimConfig,
    rng: &mut Xoshiro256PlusPlus,
    shared: Option<&super::SharedInitialCache>,
) -> SkillTrialOutcome {
    let mut rt = SimRuntime::with_initial(catalog, profile, loadout, target, cfg, shared);
    let Some(recipe) = catalog.thieving_recipes.get(recipe_id) else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };

    // CanThieveRecipe checks access on the selected target; build_same_area_caches
    // checks requirements, access_requirements, and display_requirements against
    // the synced working profile.
    let can_thieve = |rt: &mut SimRuntime<'_>| {
        if cfg.ignore_unlock_requirements {
            return true;
        }
        // Requirements read the profile, while the trial may have a different
        // loadout and removes depleted lockpicks from its working copy.
        if rt.working_profile.skill_loadouts.get(target.skill_id()) != Some(&rt.working_loadout) {
            rt.working_profile
                .to_mut()
                .skill_loadouts
                .insert(target.skill_id().into(), rt.working_loadout.clone());
        }
        let met =
            |reqs: &[_]| evaluate_requirements(reqs, &rt.working_profile, catalog).is_unlocked();
        met(&recipe.requirements)
            && met(&recipe.access_requirements)
            && catalog
                .thieving_locations
                .get(&recipe.category)
                .is_none_or(|loc| met(&loc.requirements))
            && catalog
                .skills
                .get("MelvorBase:Thieving")
                .is_none_or(|skill| met(&skill.requirements))
    };
    if !can_thieve(&mut rt) {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    }

    // Track active required ToolbeltItemEquipped access consumables so multi-unit
    // stacks update working_loadout / can_thieve on crossing min - 1 and record
    // startup + preserved-use peaks accurately across batches.
    let mut required_access_consumers: Vec<(String, u64, u64, bool)> = Vec::new();
    if !cfg.ignore_unlock_requirements {
        let mut by_item: BTreeMap<String, u64> = BTreeMap::new();
        let groups = [
            Some(recipe.requirements.as_slice()),
            Some(recipe.access_requirements.as_slice()),
            catalog
                .thieving_locations
                .get(&recipe.category)
                .map(|loc| loc.requirements.as_slice()),
            catalog
                .skills
                .get("MelvorBase:Thieving")
                .map(|skill| skill.requirements.as_slice()),
        ];
        for reqs in groups.into_iter().flatten() {
            if reqs.is_empty() {
                continue;
            }
            let (and_entries, or_groups) = partition_condition_group(reqs);
            let mut record = |req: &Requirement| {
                if let RequirementKind::ToolbeltItemEquipped {
                    skill_id,
                    item_id,
                    quantity,
                } = &req.kind
                    && skill_id == "MelvorBase:Thieving"
                    && rt.has_active_consumer(item_id)
                {
                    let min_q = u64::from((*quantity).max(1));
                    by_item
                        .entry(item_id.clone())
                        .and_modify(|v| *v = (*v).max(min_q))
                        .or_insert(min_q);
                }
            };
            for req in and_entries {
                record(req);
            }
            for or_group in or_groups {
                let permanently_met = or_group.iter().any(|r| {
                    let is_active_consumer = matches!(
                        &r.kind,
                        RequirementKind::ToolbeltItemEquipped {
                            skill_id,
                            item_id,
                            ..
                        } if skill_id == "MelvorBase:Thieving" && rt.has_active_consumer(item_id)
                    );
                    !is_active_consumer
                        && evaluate_requirements(
                            std::slice::from_ref(r),
                            &rt.working_profile,
                            catalog,
                        )
                        .is_unlocked()
                });
                if !permanently_met {
                    for req in or_group {
                        record(req);
                    }
                }
            }
        }
        for (item_id, min_q) in by_item {
            rt.set_consumable_min_required(&item_id, min_q);
            required_access_consumers.push((item_id, min_q, 0, false));
        }
    }

    rt.init_auto_eat();
    let initial = match shared {
        Some(s) => s.get_or_init(|| {
            let c = build_thieving_cache(&rt, recipe);
            let sa = build_same_area_caches(&rt, recipe, c.same_area_pickpocket_chance);
            (c, sa)
        }),
        None => {
            let c = build_thieving_cache(&rt, recipe);
            let sa = build_same_area_caches(&rt, recipe, c.same_area_pickpocket_chance);
            std::sync::Arc::new((c, sa))
        }
    };
    let mut local_cache;
    let mut cache = &initial.0;
    let mut same_area_caches = &initial.1;
    rt.clear_stats_dirty();

    let mut current_stage: i64 = 1;
    let mut stunned = false;

    let initial_rng = rng.clone();
    let mut skipped_loot = false;
    while !rt.should_stop_now() {
        if rt.is_stats_dirty() {
            if !can_thieve(&mut rt) {
                rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                break;
            }
            let c = build_thieving_cache(&rt, recipe);
            let sa = build_same_area_caches(&rt, recipe, c.same_area_pickpocket_chance);
            local_cache = Some((c, sa));
            let pair = local_cache.as_ref().unwrap();
            cache = &pair.0;
            same_area_caches = &pair.1;
            rt.clear_stats_dirty();
        }

        if stunned {
            if !rt.advance_ticks(cache.stun_interval_ticks) {
                break;
            }
            stunned = false;
            continue;
        }

        // For independent demand checks, once every attempt succeeds and
        // no reward can affect stock, health, or stats, loot is unobserved.
        // Recheck at every level. If risk ever returns, replay the original
        // stream in full before using a single further random outcome.
        if DEMAND_ONLY {
            let guaranteed = cache.success_chance == 1.
                && cache.max_stages == 1
                && current_stage == 1
                && !rt.has_triggers()
                && rt.active_rare_bonus_event.is_none()
                && rt.capacity.is_none()
                && required_access_consumers.is_empty();
            if guaranteed {
                if rt.complete_fixed_actions(
                    u64::MAX,
                    1,
                    cache.interval_ticks,
                    cache.xp_per_completion,
                ) > 0
                {
                    skipped_loot = true;
                    continue;
                }
                if rt.stop_reason.is_some() {
                    break;
                }
            } else if skipped_loot {
                *rng = initial_rng;
                return simulate_thieving::<false>(
                    catalog, profile, loadout, target, recipe_id, cfg, rng, shared,
                );
            }
        }

        if !rt.advance_ticks_for_action(cache.interval_ticks) {
            break;
        }
        if rt.is_stats_dirty() {
            let c = build_thieving_cache(&rt, recipe);
            let sa = build_same_area_caches(&rt, recipe, c.same_area_pickpocket_chance);
            local_cache = Some((c, sa));
            let pair = local_cache.as_ref().unwrap();
            cache = &pair.0;
            same_area_caches = &pair.1;
            rt.clear_stats_dirty();
        }
        rt.sub_actions_performed += 1;

        let success = roll_chance(rng, cache.success_chance);
        let mut died_and_stop = false;
        if success {
            grant_pickpocket_rewards(recipe, cache, false, &mut rt, rng);

            if !same_area_caches.is_empty() && roll_chance(rng, cache.same_area_pickpocket_chance) {
                for entry in same_area_caches {
                    if let Some(other) = catalog.thieving_recipes.get(&entry.recipe_id)
                        && roll_chance(rng, entry.cache.success_chance)
                    {
                        grant_pickpocket_rewards(other, &entry.cache, true, &mut rt, rng);
                    }
                }
            }

            if roll_chance(rng, cache.skip_stage_chance) {
                current_stage += 2;
            } else {
                current_stage += 1;
            }

            if current_stage > cache.max_stages {
                rt.actions_completed += 1;
                rt.successful_actions += 1;
                if !recipe.completion_drop_table.is_empty() {
                    roll_thieving_table(
                        &recipe.completion_drop_table,
                        cache.fortune,
                        cache.doubling_chance,
                        false,
                        &mut rt,
                        rng,
                    );
                }
                rt.add_active_skill_xp(cache.xp_per_completion, rng);
                current_stage = 1;
            }
        } else {
            rt.failures += 1;
            if recipe.damage > 0 && !roll_chance(rng, cache.damage_avoidance_chance) {
                let dmg = next_inclusive_i64(rng, 1, recipe.damage) as f64;
                let died = rt.apply_player_damage(dmg, &cache.stats, rng);
                if died && cfg.stop_on_death {
                    rt.stop_reason = Some(StopReason::PlayerDied);
                    died_and_stop = true;
                }
            }
            if !died_and_stop && !roll_chance(rng, cache.stun_avoidance_chance) {
                stunned = true;
            }
        }

        for (item_id, min_q, before, met_before) in &mut required_access_consumers {
            *before = rt.consumables_consumed.get(item_id).copied().unwrap_or(0);
            *met_before = rt.consumer_meets_min(item_id, *min_q);
        }

        if rt.has_triggers() {
            rt.emit_trigger(
                &TriggerEvent {
                    kind: "MelvorBase:ThievingActionPerformed",
                    global_action_sub: Some(false),
                    recipe_id: Some(&recipe.id),
                    category_id: Some(&recipe.category),
                    location_id: Some(&recipe.category),
                    recipe_type: recipe.recipe_type.as_deref(),
                    was_successful: Some(success),
                    ..Default::default()
                },
                rng,
            );
        }

        for (item_id, min_q, before, met_before) in &required_access_consumers {
            if *met_before {
                let after = rt.consumables_consumed.get(item_id).copied().unwrap_or(0);
                if *min_q > 1 || after == *before {
                    rt.record_required_consumable_peak(item_id, *before, *min_q);
                }
            }
        }

        rt.flush_deferred_rare_tick();
        if died_and_stop {
            break;
        }
    }

    if rt.is_stats_dirty() {
        let c = build_thieving_cache(&rt, recipe);
        return rt.finish(c.stats);
    }
    rt.finish(cache.stats.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::{ProgressionMode, StopCondition};
    use mi2_data::{
        ComponentModifier, CurrencyQty, CurrencyRange, Item, ItemCapabilities, ModifierBundle,
        OpenableCapability, StatKey, ThievingRecipe, ToolbeltCapability, WeightedItemDrop,
    };
    use rand_core::SeedableRng;

    #[test]
    fn demand_checks_keep_damage_and_exact_level_and_time_boundaries() {
        let mut catalog = GameCatalog::default();
        let target = SkillActionTarget::Thieving {
            recipe_id: "market".into(),
        };
        let p = PlayerProfile::default();
        let mut skipped = false;
        let mut saw_failure = false;
        for (stages, perception, damage) in [(1, 1., 0), (1, 8., 1), (1, 20., 250), (3, 4., 1)] {
            catalog.thieving_recipes.insert(
                "market".into(),
                ThievingRecipe {
                    id: "market".into(),
                    display_name: "Market".into(),
                    icon: String::new(),
                    category: "test".into(),
                    recipe_type: None,
                    base_experience: 5.7,
                    base_interval: 1000.,
                    stages,
                    perception,
                    damage,
                    base_currency_loot_chance: 0.8,
                    currency_reward: Some(CurrencyRange {
                        currency_id: "MelvorBase:GoldPieces".into(),
                        min_quantity: 1,
                        max_quantity: 40,
                    }),
                    base_common_loot_chance: 0.,
                    common_drop_table: vec![],
                    base_rare_loot_chance: 0.,
                    rare_drop_table: vec![],
                    completion_drop_table: vec![],
                    heist_bonuses: vec![],
                    requirements: vec![],
                    access_requirements: vec![],
                    display_requirements: vec![],
                },
            );
            for seconds in [64.5, 2000.] {
                let group = crate::skills::SkillTrials::new(
                    &catalog,
                    &p,
                    SkillLoadout::default(),
                    &target,
                    SkillSimConfig {
                        cancel_token: Some(crate::runner::SimJobToken::new()),
                        stop_condition: StopCondition::TargetLevel {
                            skill_id: None,
                            target_level: 14,
                        },
                        max_duration_hours: seconds / 3600.,
                        evaluate_mastery_hints: false,
                        ignore_bank_capacity: true,
                        ..Default::default()
                    },
                );
                for seed in 0..32 {
                    let mut full = group.run(&mut Xoshiro256PlusPlus::seed_from_u64(seed));
                    let mut demand = group.measure_demand(seed);
                    if stages > 1 || perception > 14. {
                        assert_eq!(demand, full);
                    }
                    saw_failure |= full.failures > 0;
                    skipped |= full.currency_gained != demand.currency_gained;
                    full.currency_gained.clear();
                    demand.currency_gained.clear();
                    assert_eq!(
                        demand, full,
                        "{stages} stages, {perception} perception, seed {seed}"
                    );
                }
            }
        }
        assert!(saw_failure && skipped);
    }

    #[test]
    fn analytical_thieving_matches_long_horizon_sim_with_all_drop_sources() {
        let mut catalog = GameCatalog::default();
        let mk_item = |id: &str, gp: i64| Item {
            id: id.into(),
            display_name: id.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: gp,
            },
            capabilities: ItemCapabilities::default(),
            bank_tags: vec![],
            ignore_completion: false,
        };
        catalog.items.insert("i:ComA".into(), mk_item("i:ComA", 20));
        catalog
            .items
            .insert("i:RareA".into(), mk_item("i:RareA", 100));
        catalog
            .items
            .insert("i:CompA".into(), mk_item("i:CompA", 500));
        catalog
            .items
            .insert("i:PeerCom".into(), mk_item("i:PeerCom", 80));
        catalog.items.insert("i:Gem".into(), mk_item("i:Gem", 400));
        catalog.items.insert(
            "i:Box".into(),
            Item {
                id: "i:Box".into(),
                display_name: "Box".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 10,
                },
                capabilities: ItemCapabilities {
                    openable: Some(OpenableCapability {
                        always_drops: vec![],
                        drop_table: vec![WeightedItemDrop {
                            item_id: "i:Gem".into(),
                            min_quantity: 1,
                            max_quantity: 1,
                            weight: 1.0,
                        }],
                        requirements: vec![],
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        catalog.items.insert(
            "i:Charm".into(),
            Item {
                id: "i:Charm".into(),
                display_name: "Charm".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 0,
                },
                capabilities: ItemCapabilities {
                    toolbelt: Some(ToolbeltCapability {
                        fits_in_slot: "MelvorBase:ThievingTool".into(),
                        requirements: vec![],
                        bonuses: Some(ModifierBundle {
                            component: vec![
                                ComponentModifier {
                                    stat: StatKey {
                                        stats_type: "MelvorBase:ThievingAction".into(),
                                        name: "FlatFortune".into(),
                                    },
                                    value: 50.0,
                                    local_context: None,
                                    from_context: None,
                                    condition: None,
                                    scaling: None,
                                },
                                ComponentModifier {
                                    stat: StatKey {
                                        stats_type: "MelvorBase:ThievingAction".into(),
                                        name: "DoublingChance".into(),
                                    },
                                    value: 0.25,
                                    local_context: None,
                                    from_context: None,
                                    condition: None,
                                    scaling: None,
                                },
                                ComponentModifier {
                                    stat: StatKey {
                                        stats_type: "MelvorBase:ThievingAction".into(),
                                        name: "SkipStageChance".into(),
                                    },
                                    value: 0.30,
                                    local_context: None,
                                    from_context: None,
                                    condition: None,
                                    scaling: None,
                                },
                                ComponentModifier {
                                    stat: StatKey {
                                        stats_type: "MelvorBase:ThievingAction".into(),
                                        name: "SameAreaPickpocketChance".into(),
                                    },
                                    value: 0.50,
                                    local_context: None,
                                    from_context: None,
                                    condition: None,
                                    scaling: None,
                                },
                            ],
                            ..Default::default()
                        }),
                        can_equip_quantity: false,
                        consumes_on: vec![],
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        let main = ThievingRecipe {
            id: "th:Main".into(),
            display_name: "Main".into(),
            icon: String::new(),
            category: "loc:A".into(),
            recipe_type: Some("rt:NPC".into()),
            base_experience: 120.0,
            base_interval: 1000.0,
            stages: 3,
            perception: 50.0,
            damage: 0,
            base_currency_loot_chance: 0.8,
            currency_reward: Some(CurrencyRange {
                currency_id: "MelvorBase:GoldPieces".into(),
                min_quantity: 10,
                max_quantity: 30,
            }),
            base_common_loot_chance: 0.5,
            common_drop_table: vec![WeightedItemDrop {
                item_id: "i:ComA".into(),
                min_quantity: 1,
                max_quantity: 3,
                weight: 10.0,
            }],
            base_rare_loot_chance: 0.1,
            rare_drop_table: vec![
                WeightedItemDrop {
                    item_id: "i:RareA".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                },
                WeightedItemDrop {
                    item_id: "i:Box".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                },
            ],
            completion_drop_table: vec![WeightedItemDrop {
                item_id: "i:CompA".into(),
                min_quantity: 1,
                max_quantity: 2,
                weight: 1.0,
            }],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![],
            display_requirements: vec![],
        };
        let peer = ThievingRecipe {
            id: "th:Peer".into(),
            display_name: "Peer".into(),
            icon: String::new(),
            category: "loc:A".into(),
            recipe_type: Some("rt:NPC".into()),
            base_experience: 10.0,
            base_interval: 1000.0,
            stages: 1,
            perception: 50.0,
            damage: 0,
            base_currency_loot_chance: 0.5,
            currency_reward: Some(CurrencyRange {
                currency_id: "MelvorBase:GoldPieces".into(),
                min_quantity: 20,
                max_quantity: 20,
            }),
            base_common_loot_chance: 0.5,
            common_drop_table: vec![WeightedItemDrop {
                item_id: "i:PeerCom".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![],
            display_requirements: vec![],
        };
        catalog
            .thieving_recipes
            .insert(main.id.clone(), main.clone());
        catalog.thieving_recipes.insert(peer.id.clone(), peer);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Thieving", 50);
        profile.owned_pool.mark_owned("i:Charm");
        let mut loadout = SkillLoadout::default();
        loadout
            .toolbelt
            .insert("MelvorBase:ThievingTool".into(), "i:Charm".into());

        let an = evaluate_thieving_analytical(&catalog, &profile, &loadout, &main);
        assert!(
            an.drops.iter().any(|d| d.item_id == "i:Box"
                && d.is_openable_ev
                && (d.unit_gp - 400.0).abs() < 1e-6)
        );
        assert!(an.drops.iter().any(|d| d.item_id == "i:PeerCom"));
        assert!(an.drops.iter().any(|d| d.item_id == "i:CompA"));
        assert!(an.drops.iter().any(|d| d.item_id == "i:RareA"));
        assert!(an.drops.iter().any(|d| d.item_id == "i:ComA"));
        assert!(
            an.drops
                .iter()
                .any(|d| d.item_id == "MelvorBase:GoldPieces")
        );

        let mut rng = Xoshiro256PlusPlus::seed_from_u64(0x1234_5678);
        let cfg = SkillSimConfig {
            stop_condition: StopCondition::DurationHours(200.0),
            progression_mode: ProgressionMode::FrozenSnapshot,
            max_duration_hours: 201.0,
            enforce_ingredient_stock: false,
            stop_on_death: true,
            ..SkillSimConfig::default()
        };
        let target = SkillActionTarget::Thieving {
            recipe_id: main.id.clone(),
        };
        let res = simulate_thieving::<false>(
            &catalog, &profile, &loadout, &target, &main.id, &cfg, &mut rng, None,
        );
        let h = res.elapsed_hours;
        let sim_gp_hr = (res
            .currency_gained
            .get("MelvorBase:GoldPieces")
            .copied()
            .unwrap_or(0) as f64
            + res
                .items_produced
                .iter()
                .chain(res.byproducts_produced.iter())
                .map(|(k, &q)| q as f64 * item_drop_value_gp(&catalog, k).0)
                .sum::<f64>())
            / h;
        let sim_xp_hr = res
            .xp_gained
            .get("MelvorBase:Thieving")
            .copied()
            .unwrap_or(0.0)
            / h;
        let gp_rel = (sim_gp_hr - an.gross_gp_per_hr).abs() / an.gross_gp_per_hr;
        let xp_rel = (sim_xp_hr - an.xp_per_hr).abs() / an.xp_per_hr;
        assert!(
            gp_rel < 0.01,
            "GP/hr mismatch: sim={sim_gp_hr:.1} vs an={:.1} ({gp_rel:.4})",
            an.gross_gp_per_hr
        );
        assert!(
            xp_rel < 0.01,
            "XP/hr mismatch: sim={sim_xp_hr:.1} vs an={:.1} ({xp_rel:.4})",
            an.xp_per_hr
        );
    }

    #[test]
    fn accumulate_table_ev_ignores_non_finite_weights_without_zeroing_table() {
        let table = vec![
            mi2_data::WeightedItemDrop {
                item_id: "test:Finite".into(),
                weight: 10.0,
                min_quantity: 2,
                max_quantity: 2,
            },
            mi2_data::WeightedItemDrop {
                item_id: "test:Inf".into(),
                weight: f64::INFINITY,
                min_quantity: 1,
                max_quantity: 1,
            },
            mi2_data::WeightedItemDrop {
                item_id: "test:Nan".into(),
                weight: f64::NAN,
                min_quantity: 1,
                max_quantity: 1,
            },
        ];
        let mut out = BTreeMap::new();
        accumulate_table_ev(&table, 1.0, 0.0, 0.0, &mut out);
        assert!((out.get("test:Finite").copied().unwrap_or(0.0) - 2.0).abs() < 1e-9);
        assert!(!out.contains_key("test:Inf"));
        assert!(!out.contains_key("test:Nan"));
    }
}
