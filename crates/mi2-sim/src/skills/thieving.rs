use std::collections::BTreeMap;

use mi2_data::GameCatalog;
use mi2_data::profile::{PlayerProfile, SkillLoadout};
use mi2_data::requirements::{
    Requirement, RequirementKind, evaluate_requirements, partition_condition_group,
};
use rand_xoshiro::Xoshiro256PlusPlus;

use crate::skills::{
    SimRuntime, SkillActionTarget, SkillSimConfig, SkillTrialOutcome, StopReason, TriggerEvent,
    next_inclusive_i64, roll_chance, roll_weighted,
};
use crate::stats::{AggregatedStats, TICK_INTERVAL_MS, combine_group_a, ms_to_ticks};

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

pub(crate) fn simulate_thieving(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &SkillActionTarget,
    recipe_id: &str,
    cfg: &SkillSimConfig,
    rng: &mut Xoshiro256PlusPlus,
) -> SkillTrialOutcome {
    let mut rt = SimRuntime::new(catalog, profile, loadout, target, cfg);
    let Some(recipe) = catalog.thieving_recipes.get(recipe_id) else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };

    // CanThieveRecipe checks access on the selected target only. Same-area
    // bonus rolls intentionally use the narrower checks in build_same_area_caches.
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
    let mut cache = build_thieving_cache(&rt, recipe);
    let mut same_area_caches =
        build_same_area_caches(&rt, recipe, cache.same_area_pickpocket_chance);
    rt.clear_stats_dirty();

    let mut current_stage: i64 = 1;
    let mut stunned = false;

    while !rt.should_stop_now() {
        if rt.is_stats_dirty() {
            if !can_thieve(&mut rt) {
                rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                break;
            }
            cache = build_thieving_cache(&rt, recipe);
            same_area_caches =
                build_same_area_caches(&rt, recipe, cache.same_area_pickpocket_chance);
            rt.clear_stats_dirty();
        }

        if stunned {
            if !rt.advance_ticks(cache.stun_interval_ticks) {
                break;
            }
            stunned = false;
            continue;
        }

        if !rt.advance_ticks(cache.interval_ticks) {
            break;
        }
        rt.sub_actions_performed += 1;

        let success = roll_chance(rng, cache.success_chance);
        let mut died_and_stop = false;
        if success {
            grant_pickpocket_rewards(recipe, &cache, false, &mut rt, rng);

            if !same_area_caches.is_empty() && roll_chance(rng, cache.same_area_pickpocket_chance) {
                for entry in &same_area_caches {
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
                rt.add_skill_xp("MelvorBase:Thieving", cache.xp_per_completion, rng);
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

        for (item_id, min_q, before, met_before) in &required_access_consumers {
            if *met_before {
                let after = rt.consumables_consumed.get(item_id).copied().unwrap_or(0);
                if *min_q > 1 || after == *before {
                    rt.record_required_consumable_peak(item_id, *before, *min_q);
                }
            }
        }

        if died_and_stop {
            break;
        }
    }

    if rt.is_stats_dirty() {
        cache = build_thieving_cache(&rt, recipe);
    }
    rt.finish(cache.stats)
}
