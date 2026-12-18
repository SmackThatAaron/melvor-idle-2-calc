use mi2_data::GameCatalog;
use mi2_data::profile::{HuntingAnimalProgress, PlayerProfile, SkillLoadout};
use mi2_data::requirements::evaluate_requirements;
use rand_xoshiro::Xoshiro256PlusPlus;

use crate::skills::{
    HUNTING_JOURNAL_LEVEL_CAP, LevelMilestone, MilestoneKind, ProgressionMode, SimRuntime,
    SkillActionTarget, SkillSimConfig, SkillTrialOutcome, StopReason, TriggerEvent,
    hunting_journal_level_from_xp, next_double_range, next_inclusive_i64, roll_chance,
    roll_weighted,
};
use crate::stats::{
    AggregatedStats, TICK_INTERVAL_MS, combine_group_a, combine_group_c, ms_to_ticks,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HuntState {
    Surveying,
    Tracking,
    Trapping,
}

struct HuntingProductSpec {
    item_id: String,
    chance: f64,
    quantity: u64,
}

struct HuntingCache {
    stats: AggregatedStats,
    survey_ticks: u64,
    min_track_ms: f64,
    max_track_ms: f64,
    min_trap_ms: f64,
    max_trap_ms: f64,
    min_steps: i64,
    max_steps: i64,
    tracking_success_chance: f64,
    trapping_success_chance: f64,
    rare_species_chance: f64,
    skip_tracking_step_chance: f64,
    trapping_reattempt_chance: f64,
    preservation_chance: f64,
    doubling_chance: f64,
    xp_per_trap: f64,
    products: Vec<HuntingProductSpec>,
    surveying_products: Vec<HuntingProductSpec>,
}

fn build_hunting_cache(
    rt: &SimRuntime<'_>,
    animal: &mi2_data::HuntingAnimal,
    location_base_survey_interval: f64,
    trap_fail_count: u32,
    bait_active: bool,
) -> HuntingCache {
    let mut ctx = rt
        .base_modifier_context()
        .with_hunting_animal(&animal.id)
        .with_location(&animal.location);
    ctx.hunting_tool_id = animal.tool.clone();
    ctx.hunting_trap_type = animal.trap_type.clone();
    ctx.hunting_trap_fail_count = trap_fail_count;
    ctx.hunting_bait_active = bait_active;

    let stats = rt.aggregate(&ctx);

    let survey_ms = combine_group_a(
        location_base_survey_interval,
        stats.component_value("MelvorBase:HuntingAction", "FlatSurveyInterval"),
        stats.component_value("MelvorBase:HuntingAction", "PercentSurveyInterval"),
    )
    .floor()
    .max(TICK_INTERVAL_MS);

    let flat_track = stats.component_value("MelvorBase:HuntingAction", "FlatTrackingInterval");
    let flat_min_track =
        stats.component_value("MelvorBase:HuntingAction", "FlatMinTrackingInterval");
    let flat_max_track =
        stats.component_value("MelvorBase:HuntingAction", "FlatMaxTrackingInterval");
    let pct_track = stats.component_value("MelvorBase:HuntingAction", "PercentTrackingInterval");
    let pct_min_track =
        stats.component_value("MelvorBase:HuntingAction", "PercentMinTrackingInterval");
    let pct_max_track =
        stats.component_value("MelvorBase:HuntingAction", "PercentMaxTrackingInterval");

    let min_track_ms = combine_group_a(
        animal.base_min_track_interval,
        flat_track + flat_min_track,
        pct_track + pct_min_track,
    )
    .floor()
    .max(TICK_INTERVAL_MS);
    let max_track_ms = combine_group_a(
        animal.base_max_track_interval,
        flat_track + flat_max_track,
        pct_track + pct_max_track,
    )
    .floor()
    .max(min_track_ms);

    let flat_trap = stats.component_value("MelvorBase:HuntingAction", "FlatTrappingInterval");
    let flat_min_trap =
        stats.component_value("MelvorBase:HuntingAction", "FlatMinTrappingInterval");
    let flat_max_trap =
        stats.component_value("MelvorBase:HuntingAction", "FlatMaxTrappingInterval");
    let pct_trap = stats.component_value("MelvorBase:HuntingAction", "PercentTrappingInterval");
    let pct_min_trap =
        stats.component_value("MelvorBase:HuntingAction", "PercentMinTrappingInterval");
    let pct_max_trap =
        stats.component_value("MelvorBase:HuntingAction", "PercentMaxTrappingInterval");

    let min_trap_ms = combine_group_a(
        animal.base_min_trap_interval,
        flat_trap + flat_min_trap,
        pct_trap + pct_min_trap,
    )
    .floor()
    .max(TICK_INTERVAL_MS);
    let max_trap_ms = combine_group_a(
        animal.base_max_trap_interval,
        flat_trap + flat_max_trap,
        pct_trap + pct_max_trap,
    )
    .floor()
    .max(min_trap_ms);

    let flat_steps = stats.component_value("MelvorBase:HuntingAction", "FlatTrackingSteps");
    let flat_min_steps = stats.component_value("MelvorBase:HuntingAction", "FlatMinTrackingSteps");
    let flat_max_steps = stats.component_value("MelvorBase:HuntingAction", "FlatMaxTrackingSteps");
    let min_steps = ((animal.base_min_tracking_steps as f64) + flat_steps + flat_min_steps)
        .floor()
        .max(1.0) as i64;
    let max_steps = ((animal.base_max_tracking_steps as f64) + flat_steps + flat_max_steps)
        .floor()
        .max(min_steps as f64) as i64;

    let tracking_success_chance = combine_group_c(
        animal.base_track_success_chance,
        stats.component_value("MelvorBase:HuntingAction", "FlatTrackingSuccessChance"),
        stats.component_value("MelvorBase:HuntingAction", "IncreasedTrackingSuccessChance"),
    );
    let trapping_success_chance = combine_group_c(
        animal.base_trap_success_chance,
        stats.component_value("MelvorBase:HuntingAction", "FlatTrappingSuccessChance"),
        stats.component_value("MelvorBase:HuntingAction", "IncreasedTrappingSuccessChance"),
    );
    let rare_species_chance = combine_group_c(
        animal.base_rare_species_chance,
        stats.component_value("MelvorBase:HuntingAction", "FlatRareSpeciesChance"),
        stats.component_value("MelvorBase:HuntingAction", "IncreasedRareSpeciesChance"),
    );

    let flat_prod = stats.component_value("MelvorBase:HuntingAction", "FlatProductQuantity");
    let pct_prod = stats.component_value("MelvorBase:HuntingAction", "PercentProductQuantity");
    let products = animal
        .products
        .iter()
        .map(|p| HuntingProductSpec {
            item_id: p.item_id.clone(),
            chance: p.chance,
            quantity: combine_group_a(p.quantity as f64, flat_prod, pct_prod)
                .trunc()
                .max(1.0) as u64,
        })
        .collect();
    let surveying_products = animal
        .surveying_products
        .iter()
        .map(|p| HuntingProductSpec {
            item_id: p.item_id.clone(),
            chance: p.chance,
            quantity: combine_group_a(p.quantity as f64, flat_prod, pct_prod)
                .trunc()
                .max(1.0) as u64,
        })
        .collect();

    let skip_tracking_step_chance =
        stats.component_value("MelvorBase:HuntingAction", "SkipTrackingStepChance");
    let trapping_reattempt_chance =
        stats.component_value("MelvorBase:HuntingAction", "TrappingReattemptChance");
    let preservation_chance =
        stats.component_value("MelvorBase:HuntingAction", "PreservationChance");
    let doubling_chance = stats.component_value("MelvorBase:HuntingAction", "DoublingChance");
    let xp_per_trap = stats.compute_xp_to_add(animal.base_experience).final_value;

    HuntingCache {
        stats,
        survey_ticks: ms_to_ticks(survey_ms),
        min_track_ms,
        max_track_ms,
        min_trap_ms,
        max_trap_ms,
        min_steps,
        max_steps,
        tracking_success_chance,
        trapping_success_chance,
        rare_species_chance,
        skip_tracking_step_chance,
        trapping_reattempt_chance,
        preservation_chance,
        doubling_chance,
        xp_per_trap,
        products,
        surveying_products,
    }
}

fn add_hunting_journal_xp(rt: &mut SimRuntime<'_>, animal: &mi2_data::HuntingAnimal, amount: f64) {
    if !animal.log_to_journal || !amount.is_finite() || amount <= 0.0 {
        return;
    }
    *rt.hunting_journal_xp_gained
        .entry(animal.id.clone())
        .or_default() += amount;

    if rt.cfg.progression_mode != ProgressionMode::Dynamic {
        return;
    }

    let entry = rt
        .working_profile
        .hunting_journal
        .entry(animal.id.clone())
        .or_insert_with(|| HuntingAnimalProgress {
            discovered: true,
            journal_level: 1,
            journal_xp: 0.0,
        });
    let old_level = entry.journal_level.max(1);
    entry.journal_xp += amount;
    let new_level =
        hunting_journal_level_from_xp(entry.journal_xp, HUNTING_JOURNAL_LEVEL_CAP).max(old_level);

    if new_level > old_level {
        entry.journal_level = new_level;
        let elapsed_hours = rt.elapsed_hours();
        let at_action = rt.actions_completed;
        rt.milestones.push(LevelMilestone {
            kind: MilestoneKind::HuntingJournalLevel,
            target_id: animal.id.clone(),
            label: format!("{} Journal Lv.{new_level}", animal.display_name),
            old_value: old_level,
            new_value: new_level,
            elapsed_hours,
            at_action,
        });

        let mut crossed_bonuses: Vec<(&str, u32)> = rt
            .catalog
            .hunting_journal_bonuses
            .values()
            .filter(|jb| jb.unlock_level > old_level && jb.unlock_level <= new_level)
            .map(|jb| (jb.id.as_str(), jb.unlock_level))
            .collect();
        crossed_bonuses.sort_by_key(|&(_, lvl)| lvl);

        for (bonus_id, unlock_lvl) in crossed_bonuses {
            rt.milestones.push(LevelMilestone {
                kind: MilestoneKind::HuntingJournalBonusUnlocked,
                target_id: bonus_id.to_string(),
                label: format!("{} Journal Bonus (Lv.{unlock_lvl})", animal.display_name),
                old_value: old_level,
                new_value: unlock_lvl,
                elapsed_hours,
                at_action,
            });
        }
        rt.mark_stats_dirty();
    }
}

fn preferred_bait_is_active(rt: &SimRuntime<'_>, animal: &mi2_data::HuntingAnimal) -> bool {
    let Some(pref) = animal.preferred_bait.as_deref() else {
        return false;
    };
    rt.working_loadout
        .bait
        .as_ref()
        .is_some_and(|b| b.enabled && b.item_id == pref)
}

pub(crate) fn simulate_hunting(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &SkillActionTarget,
    animal_id: &str,
    cfg: &SkillSimConfig,
    rng: &mut Xoshiro256PlusPlus,
) -> SkillTrialOutcome {
    let mut rt = SimRuntime::new(catalog, profile, loadout, target, cfg);
    let Some(animal) = catalog.hunting_animals.get(animal_id) else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };

    // Ensure journal entry exists in working_profile (default discovered = true matching DLL).
    rt.working_profile
        .hunting_journal
        .entry(animal.id.clone())
        .or_insert_with(|| HuntingAnimalProgress {
            discovered: true,
            journal_level: 1,
            journal_xp: 0.0,
        });

    let location_base_survey_interval = catalog
        .hunting_locations
        .get(&animal.location)
        .map_or(2000.0, |l| l.base_survey_interval.max(TICK_INTERVAL_MS));

    let trapless_active = rt.working_loadout.trapless_enabled
        && animal.enable_trapless
        && (cfg.ignore_unlock_requirements
            || animal.trapless_requirements.is_empty()
            || evaluate_requirements(&animal.trapless_requirements, &rt.working_profile, catalog)
                .is_unlocked());
    // Lock `working_loadout.trapless_enabled` to startup `trapless_active` matching
    // `ActiveHuntingAnimal.TraplessRequirementsAllMetHandler` (auto-disables when unmet and
    // never auto-enables mid-run), keeping `stats.rs` and `hunting.rs` strictly synchronized.
    rt.working_loadout.trapless_enabled = trapless_active;

    let requires_trap = !trapless_active && animal.trap_type.is_some();
    if let Some(req_trap_type) = animal.trap_type.as_deref()
        && requires_trap
    {
        match rt.working_loadout.trap.as_ref() {
            None => {
                rt.stop_reason = Some(StopReason::MissingRequiredInput);
                let cache = build_hunting_cache(
                    &rt,
                    animal,
                    location_base_survey_interval,
                    0,
                    preferred_bait_is_active(&rt, animal),
                );
                return rt.finish(cache.stats);
            }
            Some(t) => {
                // Match `ActiveHuntingAnimal.SelectTrap`: trap item must carry a `HuntingTrap`
                // capability whose `trap_type` matches `animal.trap_type`.
                let trap_compatible = catalog
                    .items
                    .get(&t.item_id)
                    .and_then(|item| item.capabilities.hunting_trap.as_ref())
                    .is_some_and(|ht| ht.trap_type == req_trap_type);
                if !trap_compatible {
                    rt.working_loadout.trap = None;
                    rt.stop_reason = Some(StopReason::MissingRequiredInput);
                    let cache = build_hunting_cache(
                        &rt,
                        animal,
                        location_base_survey_interval,
                        0,
                        preferred_bait_is_active(&rt, animal),
                    );
                    return rt.finish(cache.stats);
                }
                if !t.enabled || rt.trap_stock == Some(0) {
                    rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                    let cache = build_hunting_cache(
                        &rt,
                        animal,
                        location_base_survey_interval,
                        0,
                        preferred_bait_is_active(&rt, animal),
                    );
                    return rt.finish(cache.stats);
                }
            }
        }
    }

    let mut trap_fail_count: u32 = 0;
    let mut cache = build_hunting_cache(
        &rt,
        animal,
        location_base_survey_interval,
        trap_fail_count,
        preferred_bait_is_active(&rt, animal),
    );
    rt.clear_stats_dirty();

    let mut state = HuntState::Surveying;
    let mut survey_fails: u32 = 0;
    let mut allow_surveying_products = true;
    let mut is_discovered = rt
        .working_profile
        .hunting_journal
        .get(&animal.id)
        .is_none_or(|j| j.discovered);
    let mut required_steps: i64 = if is_discovered {
        next_inclusive_i64(rng, cache.min_steps, cache.max_steps)
    } else {
        (cache.max_steps * 4).max(1)
    };
    let mut current_step: i64 = 0;
    let mut species_set = false;
    let mut current_species: Option<String> = None;

    while !rt.should_stop_now() {
        if rt.is_stats_dirty() {
            cache = build_hunting_cache(
                &rt,
                animal,
                location_base_survey_interval,
                trap_fail_count,
                preferred_bait_is_active(&rt, animal),
            );
            rt.clear_stats_dirty();
        }

        match state {
            HuntState::Surveying => {
                if !rt.advance_ticks(cache.survey_ticks) {
                    break;
                }
                rt.sub_actions_performed += 1;

                // Hard pity on 3rd survey (`_surveyFails >= 2`)
                if survey_fails >= 2 || roll_chance(rng, cache.tracking_success_chance) {
                    state = HuntState::Tracking;
                } else {
                    survey_fails += 1;
                }

                if allow_surveying_products {
                    let mut dropped_any = false;
                    for sp in &cache.surveying_products {
                        if roll_chance(rng, sp.chance) {
                            let mut qty = sp.quantity;
                            if roll_chance(rng, cache.doubling_chance) {
                                qty *= 2;
                                rt.doubling_procs += 1;
                            }
                            rt.record_byproduct(&sp.item_id, qty, rng);
                            dropped_any = true;
                        }
                    }
                    if dropped_any {
                        allow_surveying_products = false;
                    }
                }

                rt.emit_trigger(
                    &TriggerEvent {
                        kind: "MelvorBase:GlobalActionPerformed",
                        global_action_sub: Some(true),
                        recipe_id: Some(&animal.id),
                        location_id: Some(&animal.location),
                        ..Default::default()
                    },
                    rng,
                );
            }

            HuntState::Tracking => {
                let interval_ms = next_double_range(rng, cache.min_track_ms, cache.max_track_ms);
                if !rt.advance_ticks(ms_to_ticks(interval_ms)) {
                    break;
                }
                rt.sub_actions_performed += 1;

                if is_discovered {
                    add_hunting_journal_xp(
                        &mut rt,
                        animal,
                        animal.base_journal_tracking_experience,
                    );
                }

                if required_steps - current_step > 1
                    && roll_chance(rng, cache.skip_tracking_step_chance)
                {
                    current_step += 2;
                } else {
                    current_step += 1;
                }

                rt.emit_trigger(
                    &TriggerEvent {
                        kind: "MelvorBase:GlobalActionPerformed",
                        global_action_sub: Some(true),
                        recipe_id: Some(&animal.id),
                        location_id: Some(&animal.location),
                        ..Default::default()
                    },
                    rng,
                );

                if current_step >= required_steps {
                    state = HuntState::Trapping;
                    // Roll rare species once upon entering Trapping (`ActiveHuntingAnimal.SetState`)
                    if !species_set && !animal.rare_species.is_empty() {
                        let eligible: Vec<&mi2_data::WeightedSpeciesRef> = animal
                            .rare_species
                            .iter()
                            .filter(|r| {
                                catalog
                                    .hunting_animal_species
                                    .get(&r.species_id)
                                    .is_some_and(|sp| {
                                        cfg.ignore_unlock_requirements
                                            || sp.requirements.is_empty()
                                            || evaluate_requirements(
                                                &sp.requirements,
                                                &rt.working_profile,
                                                catalog,
                                            )
                                            .is_unlocked()
                                    })
                            })
                            .collect();
                        if !eligible.is_empty()
                            && roll_chance(rng, cache.rare_species_chance)
                            && let Some(chosen) = roll_weighted(rng, &eligible, |r| r.weight)
                        {
                            current_species = Some(chosen.species_id.clone());
                        }
                        species_set = true;
                    }
                }
            }

            HuntState::Trapping => {
                let interval_ms = next_double_range(rng, cache.min_trap_ms, cache.max_trap_ms);
                if !rt.advance_ticks(ms_to_ticks(interval_ms)) {
                    break;
                }
                rt.sub_actions_performed += 1;

                // 1. Consume trap (unless trapless or preserved)
                let mut trap_depleted = false;
                if !trapless_active
                    && let Some(trap_id) = rt
                        .working_loadout
                        .trap
                        .as_ref()
                        .filter(|t| t.enabled)
                        .map(|t| t.item_id.clone())
                {
                    if roll_chance(rng, cache.preservation_chance) {
                        rt.preservation_procs += 1;
                    } else {
                        rt.record_consumable(&trap_id, 1);
                        if let Some(rem) = rt.trap_stock.as_mut() {
                            *rem = rem.saturating_sub(1);
                            if *rem == 0 {
                                if let Some(t) = rt.working_loadout.trap.as_mut() {
                                    t.enabled = false;
                                    t.quantity_override = Some(0);
                                }
                                trap_depleted = true;
                                rt.mark_stats_dirty();
                            }
                        }
                    }
                }

                // 2. Consume PreferredBait if active (no preservation roll per DLL `ConsumeBait`)
                let mut used_bait_on_trap = false;
                if preferred_bait_is_active(&rt, animal)
                    && let Some(bait_id) = animal.preferred_bait.as_deref()
                {
                    used_bait_on_trap = true;
                    rt.record_consumable(bait_id, 1);
                    if let Some(rem) = rt.bait_stock.as_mut() {
                        *rem = rem.saturating_sub(1);
                        if *rem == 0 {
                            if let Some(b) = rt.working_loadout.bait.as_mut() {
                                b.enabled = false;
                                b.quantity_override = Some(0);
                            }
                            rt.mark_stats_dirty();
                        }
                    }
                }

                // 3. Roll trapping success
                if roll_chance(rng, cache.trapping_success_chance) {
                    rt.actions_completed += 1;
                    rt.successful_actions += 1;
                    if trap_fail_count == 0 {
                        rt.hunting_traps_without_fail += 1;
                    }
                    if used_bait_on_trap {
                        rt.hunting_traps_with_bait += 1;
                    }
                    if let Some(sp_id) = &current_species {
                        *rt.hunting_traps_by_species
                            .entry(sp_id.clone())
                            .or_default() += 1;
                    }
                    if !is_discovered && cfg.progression_mode == ProgressionMode::Dynamic {
                        is_discovered = true;
                        if let Some(j) = rt.working_profile.hunting_journal.get_mut(&animal.id) {
                            j.discovered = true;
                        }
                    }

                    add_hunting_journal_xp(
                        &mut rt,
                        animal,
                        animal.base_journal_trapping_experience,
                    );

                    // `HuntingAnimalJournalEntry.GenerateStatEntry()`
                    let eff_journal_lvl = rt
                        .working_profile
                        .hunting_journal
                        .get(&animal.id)
                        .map_or(1, |j| j.journal_level.max(1));
                    let lvl_bonus = f64::from(eff_journal_lvl) / 100.0;
                    let size_ratio = next_double_range(rng, 0.5 + lvl_bonus, 1.3 + lvl_bonus);
                    let weight_ratio = next_double_range(rng, 0.5 + lvl_bonus, 1.3 + lvl_bonus);
                    let stat_pct = (size_ratio + weight_ratio) * 0.5;

                    for prod in &cache.products {
                        if roll_chance(rng, prod.chance) {
                            let mut qty = ((prod.quantity as f64) * stat_pct).max(1.0);
                            if roll_chance(rng, cache.doubling_chance) {
                                qty *= 2.0;
                                rt.doubling_procs += 1;
                            }
                            if current_species.is_some() {
                                qty *= 2.0;
                            }
                            rt.record_primary_item(&prod.item_id, (qty.floor() as u64).max(1), rng);
                        }
                    }

                    if let Some(sp_id) = &current_species
                        && let Some(species) = catalog.hunting_animal_species.get(sp_id)
                    {
                        for extra in &species.extra_products {
                            if roll_chance(rng, extra.chance) {
                                let mut qty = extra.quantity.max(1) as f64;
                                if roll_chance(rng, cache.doubling_chance) {
                                    qty *= 2.0;
                                    rt.doubling_procs += 1;
                                }
                                rt.record_byproduct(
                                    &extra.item_id,
                                    (qty.floor() as u64).max(1),
                                    rng,
                                );
                            }
                        }
                    }

                    // Positive XP fires `MelvorBase:GainExperience` ONLY on successful trap
                    rt.add_skill_xp("MelvorBase:Hunting", cache.xp_per_trap * stat_pct, rng);
                    rt.emit_trigger(
                        &TriggerEvent {
                            kind: "MelvorBase:GlobalActionPerformed",
                            global_action_sub: Some(false),
                            recipe_id: Some(&animal.id),
                            location_id: Some(&animal.location),
                            was_successful: Some(true),
                            ..Default::default()
                        },
                        rng,
                    );

                    if trap_fail_count > 0 {
                        trap_fail_count = 0;
                        rt.mark_stats_dirty();
                    }
                    if rt.is_stats_dirty() {
                        cache = build_hunting_cache(
                            &rt,
                            animal,
                            location_base_survey_interval,
                            trap_fail_count,
                            preferred_bait_is_active(&rt, animal),
                        );
                        rt.clear_stats_dirty();
                    }

                    survey_fails = 0;
                    allow_surveying_products = true;
                    current_species = None;
                    species_set = false;
                    current_step = 0;
                    required_steps = if is_discovered {
                        next_inclusive_i64(rng, cache.min_steps, cache.max_steps)
                    } else {
                        (cache.max_steps * 4).max(1)
                    };
                    state = HuntState::Surveying;

                    if requires_trap && trap_depleted {
                        rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                        break;
                    }
                } else {
                    rt.failures += 1;
                    trap_fail_count += 1;
                    rt.mark_stats_dirty();
                    // Note: NO XP awarded on trap failure -> `GainExperience` does NOT fire.
                    rt.emit_trigger(
                        &TriggerEvent {
                            kind: "MelvorBase:GlobalActionPerformed",
                            global_action_sub: Some(false),
                            recipe_id: Some(&animal.id),
                            location_id: Some(&animal.location),
                            was_successful: Some(false),
                            ..Default::default()
                        },
                        rng,
                    );

                    if requires_trap && trap_depleted {
                        rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                        break;
                    }

                    if !roll_chance(rng, cache.trapping_reattempt_chance) {
                        required_steps += cache.min_steps;
                        state = HuntState::Tracking;
                    }
                }
            }
        }
    }

    if rt.is_stats_dirty() {
        cache = build_hunting_cache(
            &rt,
            animal,
            location_base_survey_interval,
            trap_fail_count,
            preferred_bait_is_active(&rt, animal),
        );
    }
    rt.finish(cache.stats)
}
