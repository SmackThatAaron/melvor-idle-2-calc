use mi2_data::GameCatalog;
use mi2_data::profile::{PlayerProfile, SkillLoadout};
use mi2_data::requirements::evaluate_requirements;
use rand_xoshiro::Xoshiro256PlusPlus;

use crate::skills::{
    LevelMilestone, MilestoneKind, ProgressionMode, RolledAstrologyBonusEvent, SimRuntime,
    SkillActionTarget, SkillSimConfig, SkillTrialOutcome, StopReason, TriggerEvent,
    available_minor_nodes, next_inclusive_i64, roll_chance, roll_weighted,
};
use crate::stats::{
    AggregatedStats, TICK_INTERVAL_MS, combine_group_a, combine_group_b, ms_to_ticks,
};

struct AstrologyEventRollSpec {
    event_id: String,
    chance: f64,
    item_doubling_chance: f64,
}

struct AstrologyCache {
    stats: AggregatedStats,
    interval_ticks: u64,
    knowledge_per_study: f64,
    xp_per_study: f64,
    events: Vec<AstrologyEventRollSpec>,
}

fn event_base_chance(catalog: &GameCatalog, event_id: &str) -> Option<f64> {
    if let Some(e) = catalog.astrology_observation_events.get(event_id) {
        Some(e.chance)
    } else if let Some(e) = catalog.astrology_table_events.get(event_id) {
        Some(e.chance)
    } else if let Some(e) = catalog.astrology_item_events.get(event_id) {
        Some(e.chance)
    } else {
        catalog
            .astrology_bonuses_events
            .get(event_id)
            .map(|e| e.chance)
    }
}

/// Returns the exact integer tick interval for studying `constellation_id` under `(profile, loadout)`.
pub(crate) fn study_interval_ticks(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    constellation_id: &str,
) -> Option<u64> {
    let constellation = catalog.astrology_constellations.get(constellation_id)?;
    let target = SkillActionTarget::Astrology {
        constellation_id: constellation.id.clone(),
    };
    let cfg = SkillSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..Default::default()
    };
    let rt = SimRuntime::new(catalog, profile, loadout, &target, &cfg);
    let mut ctx = rt.base_modifier_context().with_recipe(&constellation.id);
    ctx.astrology_constellation_id = Some(constellation.id.clone());
    let stats = rt.aggregate(&ctx);
    let flat_int = stats.component_value("MelvorBase:AstrologyAction", "FlatInterval");
    let pct_int = stats.component_value("MelvorBase:AstrologyAction", "PercentInterval");
    let interval_ms = combine_group_a(constellation.base_interval, flat_int, pct_int)
        .floor()
        .max(TICK_INTERVAL_MS);
    Some(ms_to_ticks(interval_ms))
}

fn build_astrology_cache(
    rt: &SimRuntime<'_>,
    constellation: &mi2_data::AstrologyConstellation,
    all_event_ids: &[String],
) -> AstrologyCache {
    let mut ctx = rt.base_modifier_context().with_recipe(&constellation.id);
    ctx.astrology_constellation_id = Some(constellation.id.clone());

    let stats = rt.aggregate(&ctx);

    let flat_int = stats.component_value("MelvorBase:AstrologyAction", "FlatInterval");
    let pct_int = stats.component_value("MelvorBase:AstrologyAction", "PercentInterval");
    let interval_ms = combine_group_a(constellation.base_interval, flat_int, pct_int)
        .floor()
        .max(TICK_INTERVAL_MS);

    let flat_k = stats.component_value("MelvorBase:AstrologyAction", "FlatKnowledge");
    let pct_k = stats.component_value("MelvorBase:AstrologyAction", "PercentKnowledge");
    let knowledge_per_study = combine_group_a(constellation.base_knowledge, flat_k, pct_k).max(0.0);

    let xp_per_study = stats
        .compute_xp_to_add(constellation.base_experience)
        .final_value;

    let mut events = Vec::with_capacity(all_event_ids.len());
    for ev_id in all_event_ids {
        let Some(base_chance) = event_base_chance(rt.catalog, ev_id) else {
            continue;
        };
        let mut ev_ctx = ctx.clone();
        ev_ctx.astrology_event_id = Some(ev_id.clone());
        let [flat_c, pct_c, item_doubling_chance] = rt.components(
            &ev_ctx,
            "MelvorBase:AstrologyAction",
            [
                "FlatEventChance",
                "PercentEventChance",
                "ItemDoublingChance",
            ],
        );
        // Group B: Percent BEFORE Flat (`AstrologyActionStats.AstrologyEventStats.Chance`)
        let chance = combine_group_b(base_chance, flat_c, pct_c).clamp(0.0, 1.0);
        events.push(AstrologyEventRollSpec {
            event_id: ev_id.clone(),
            chance,
            item_doubling_chance,
        });
    }

    AstrologyCache {
        stats,
        interval_ticks: ms_to_ticks(interval_ms),
        knowledge_per_study,
        xp_per_study,
        events,
    }
}

/// Computes `BonusesEventStats.Charges`:
/// `Math.Max((int)((double)ev.Charges * (1.0 + PercentBonusesEventCharges) + FlatBonusesEventCharges), 1)`
fn compute_bonuses_event_charges(
    rt: &SimRuntime<'_>,
    constellation: &mi2_data::AstrologyConstellation,
    ev: &mi2_data::AstrologyBonusesEvent,
) -> i64 {
    let mut ctx = rt.base_modifier_context().with_recipe(&constellation.id);
    ctx.astrology_constellation_id = Some(constellation.id.clone());
    ctx.astrology_event_id = Some(ev.id.clone());
    let [pct_c, flat_c] = rt.components(
        &ctx,
        "MelvorBase:AstrologyBonusesEvent",
        ["PercentBonusesEventCharges", "FlatBonusesEventCharges"],
    );
    (combine_group_b(ev.charges as f64, flat_c, pct_c).trunc() as i64).max(1)
}

fn execute_astrology_event(
    rt: &mut SimRuntime<'_>,
    constellation: &mi2_data::AstrologyConstellation,
    cache: &AstrologyCache,
    event_id: &str,
    rng: &mut Xoshiro256PlusPlus,
    depth: u8,
) {
    if depth >= 8 {
        return;
    }

    if let Some(ev) = rt.catalog.astrology_observation_events.get(event_id) {
        if !rt.cfg.ignore_unlock_requirements
            && !ev.requirements.is_empty()
            && !evaluate_requirements(&ev.requirements, &rt.working_profile, rt.catalog)
                .is_unlocked()
        {
            return;
        }
        *rt.astrology_events_triggered
            .entry(ev.id.clone())
            .or_default() += 1;
        return;
    }

    if let Some(ev) = rt.catalog.astrology_item_events.get(event_id) {
        if !rt.cfg.ignore_unlock_requirements
            && !ev.requirements.is_empty()
            && !evaluate_requirements(&ev.requirements, &rt.working_profile, rt.catalog)
                .is_unlocked()
        {
            return;
        }
        *rt.astrology_events_triggered
            .entry(ev.id.clone())
            .or_default() += 1;

        // Match `AstrologyActionComponent.GrantRandomItems`:
        // Look up `ItemDoublingChance` specifically for THIS child `AstrologyItemEvent` in
        // `EventStats` (`cache.events`), defaulting to `0.0` if absent (never inheriting from
        // a parent `AstrologyTableEvent`).
        let child_doubling_chance = cache
            .events
            .iter()
            .find(|es| es.event_id == ev.id)
            .map_or(0.0, |es| es.item_doubling_chance);

        let astro_lvl = f64::from(
            rt.working_profile
                .skill_level("MelvorBase:Astrology")
                .max(1),
        );
        let max_bonus = (astro_lvl * ev.level_scaling_quantity).trunc().max(0.0) as i64;
        let bonus = next_inclusive_i64(rng, 0, max_bonus);
        let mut qty = (ev.base_quantity + bonus).max(1) as u64;
        if roll_chance(rng, child_doubling_chance) {
            qty *= 2;
            rt.doubling_procs += 1;
        }
        rt.record_byproduct(&ev.item_id, qty, rng);
        return;
    }

    if let Some(ev) = rt.catalog.astrology_bonuses_events.get(event_id) {
        // Match `AstrologyBonusesEvent.CanOccur`: only one `ActiveBonuses` slot exists.
        if rt.astrology_bonus_slot_occupied {
            return;
        }
        if !rt.cfg.ignore_unlock_requirements
            && !ev.requirements.is_empty()
            && !evaluate_requirements(&ev.requirements, &rt.working_profile, rt.catalog)
                .is_unlocked()
        {
            return;
        }
        rt.astrology_bonus_slot_occupied = true;
        *rt.astrology_events_triggered
            .entry(ev.id.clone())
            .or_default() += 1;

        // Match `AstrologyActionComponent.SetActiveBonuses` + `ActiveBonusesEvent`:
        // Rolled bonus events start inactive (`IsActivated = false`, manual activation).
        // Record the rolled event with `BonusesEventStats.Charges` as an output without
        // silently auto-activating or overwriting any pre-activated bonus event mid-run.
        let charges = compute_bonuses_event_charges(rt, constellation, ev);
        let elapsed_hours = rt.elapsed_hours();
        let at_action = rt.actions_completed;
        rt.astrology_bonus_events_rolled
            .push(RolledAstrologyBonusEvent {
                event_id: ev.id.clone(),
                charges,
                elapsed_hours,
                at_action,
            });
        return;
    }

    if let Some(ev) = rt.catalog.astrology_table_events.get(event_id) {
        if !rt.cfg.ignore_unlock_requirements
            && !ev.requirements.is_empty()
            && !evaluate_requirements(&ev.requirements, &rt.working_profile, rt.catalog)
                .is_unlocked()
        {
            return;
        }
        // `AstrologyTableEvent.IsMeta == true`: only the resolved non-meta child event is counted.
        let child_id = roll_weighted(rng, &ev.events, |e| e.weight).map(|e| e.event_id.clone());
        if let Some(cid) = child_id {
            execute_astrology_event(rt, constellation, cache, &cid, rng, depth + 1);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn simulate_astrology(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &SkillActionTarget,
    constellation_id: &str,
    cfg: &SkillSimConfig,
    knowledge_target: Option<f64>,
    rng: &mut Xoshiro256PlusPlus,
    shared: Option<&super::SharedInitialCache>,
) -> SkillTrialOutcome {
    let mut rt = SimRuntime::with_initial(catalog, profile, loadout, target, cfg, shared);
    let Some(constellation) = catalog.astrology_constellations.get(constellation_id) else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };

    // AstrologyActionComponent.AreConstellationRequirementsMet checks each
    // group independently, including the alternative secondary skill levels.
    let req_groups = [
        constellation.requirements.as_slice(),
        constellation.secondary_requirements.as_slice(),
        constellation.display_requirements.as_slice(),
    ];
    if !cfg.ignore_unlock_requirements
        && req_groups
            .iter()
            .any(|group| !rt.entry_unlocked_slice(group))
    {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    }
    let mut access = rt.track_required_access(&req_groups);

    let state_entry = match rt
        .working_profile
        .astrology_constellations
        .get(&constellation.id)
    {
        Some(state) => state,
        None => rt
            .working_profile
            .to_mut()
            .astrology_constellations
            .entry(constellation.id.clone())
            .or_default(),
    };
    let mut current_knowledge = state_entry.knowledge.max(0.0);
    let mut prev_avail_minor = available_minor_nodes(constellation, current_knowledge);

    // Combine GlobalEvents ∪ constellation.Events without duplicates
    let mut all_event_ids: Vec<String> = Vec::new();
    for ev_id in catalog
        .astrology_global_events
        .iter()
        .chain(constellation.events.iter())
    {
        if !all_event_ids.contains(ev_id) {
            all_event_ids.push(ev_id.clone());
        }
    }

    let mut cache = match shared {
        Some(s) => s.get_or_init(|| build_astrology_cache(&rt, constellation, &all_event_ids)),
        None => std::sync::Arc::new(build_astrology_cache(&rt, constellation, &all_event_ids)),
    };
    rt.clear_stats_dirty();

    if knowledge_target.is_some_and(|t| !t.is_finite()) {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let final_stats = match std::sync::Arc::try_unwrap(cache) {
            Ok(c) => c.stats,
            Err(c) => c.stats.clone(),
        };
        return rt.finish(final_stats);
    }

    // Per DLL `TickTimer.Tick()` + `AstrologyActionComponent`:
    // `ActionTimer` has `AutoRestart = true` and only updates `WaitTime` in `StartStudying`
    // and at the end of `ActionTimerFiredHandler` (AFTER `TickTimer.Start()` already armed the
    // next countdown from the previous `WaitTime`), while `RareEvents.Tick()` runs AFTER
    // `Action.Tick()`. Separate `timer_wait_ticks` (`_waitTicks`) from
    // `scheduled_interval_ticks` (`_ticksLeft`) to match every boundary to the single tick.
    let mut timer_wait_ticks = cache.interval_ticks;
    let mut scheduled_interval_ticks = timer_wait_ticks;
    let mut check_access_before_next_action = false;

    loop {
        if knowledge_target.is_some_and(|target| current_knowledge >= target) {
            rt.stop_reason = Some(StopReason::ActionsReached);
            break;
        }
        if rt.should_stop_now() {
            break;
        }
        if rt.is_stats_dirty() {
            check_access_before_next_action = false;
            if !access.is_empty()
                && req_groups
                    .iter()
                    .any(|group| !rt.entry_unlocked_slice(group))
            {
                rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                break;
            }
            cache = std::sync::Arc::new(build_astrology_cache(&rt, constellation, &all_event_ids));
            rt.clear_stats_dirty();
        } else if check_access_before_next_action {
            check_access_before_next_action = false;
            if !access.is_empty()
                && req_groups
                    .iter()
                    .any(|group| !rt.entry_unlocked_slice(group))
            {
                rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                break;
            }
        }

        if !rt.advance_ticks_for_action(scheduled_interval_ticks) {
            break;
        }
        // `TickTimer.Tick()` auto-restarts `_ticksLeft = _waitTicks` BEFORE `Fired` runs.
        scheduled_interval_ticks = timer_wait_ticks;
        // If a timer-based rare bonus event expired strictly BEFORE the completion tick,
        // its modifiers were already removed before `ActionTimerFiredHandler` reads XP/knowledge/
        // events/interval (while `_waitTicks` was not yet updated until the end of the handler).
        if rt.is_stats_dirty() {
            cache = std::sync::Arc::new(build_astrology_cache(&rt, constellation, &all_event_ids));
            rt.clear_stats_dirty();
        }
        rt.sub_actions_performed += 1;
        rt.actions_completed += 1;
        rt.successful_actions += 1;

        // 1. Accrue Knowledge & check MinorNodeUnlockKnowledge thresholds
        let k_gain = cache.knowledge_per_study;
        *rt.astrology_knowledge_gained
            .entry(constellation.id.clone())
            .or_default() += k_gain;
        current_knowledge += k_gain;

        if cfg.progression_mode == ProgressionMode::Dynamic {
            if let Some(st) = rt
                .working_profile
                .to_mut()
                .astrology_constellations
                .get_mut(&constellation.id)
            {
                st.knowledge = current_knowledge;
            }
            let new_avail_minor = available_minor_nodes(constellation, current_knowledge);
            if new_avail_minor > prev_avail_minor {
                let elapsed_hours = rt.elapsed_hours();
                let at_action = rt.actions_completed;
                for m in (prev_avail_minor + 1)..=new_avail_minor {
                    rt.milestones.push(LevelMilestone {
                        kind: MilestoneKind::AstrologyMinorNodeThreshold,
                        target_id: constellation.id.clone(),
                        label: format!(
                            "{} Minor Node Slot #{m} Available",
                            constellation.display_name
                        ),
                        old_value: m - 1,
                        new_value: m,
                        elapsed_hours,
                        at_action,
                    });
                }
                if let (Some(old_maj), Some(new_maj)) = (
                    prev_avail_minor.checked_div(constellation.minor_nodes_per_major_node),
                    new_avail_minor.checked_div(constellation.minor_nodes_per_major_node),
                ) {
                    for mj in (old_maj + 1)..=new_maj {
                        rt.milestones.push(LevelMilestone {
                            kind: MilestoneKind::AstrologyMajorNodeThreshold,
                            target_id: constellation.id.clone(),
                            label: format!(
                                "{} Knowledge for Major Node #{mj} Reached (requires minor node unlocks)",
                                constellation.display_name
                            ),
                            old_value: mj - 1,
                            new_value: mj,
                            elapsed_hours,
                            at_action,
                        });
                    }
                }
                prev_avail_minor = new_avail_minor;
            }
        }

        // 2. Award Astrology XP (fires `MelvorBase:GainExperience`)
        rt.add_active_skill_xp(cache.xp_per_study, rng);

        // 3. Independently roll all GlobalEvents ∪ constellation.Events (respecting `CanOccur`)
        for ev in &cache.events {
            if rt.astrology_bonus_slot_occupied
                && catalog.astrology_bonuses_events.contains_key(&ev.event_id)
            {
                continue;
            }
            if roll_chance(rng, ev.chance) {
                execute_astrology_event(&mut rt, constellation, &cache, &ev.event_id, rng, 0);
            }
        }

        // 4. Emit `AstrologyConstellationStudied` + `EventBus.ActionPerformed` (`IsSubAction: false`)
        //    (consumes Astrology potions and ONLY matching pre-activated bonus events such as `Aurora`).
        access.snapshot_before(&rt);
        if rt.has_triggers() {
            rt.emit_trigger(
                &TriggerEvent {
                    kind: "MelvorBase:AstrologyConstellationStudied",
                    global_action_sub: Some(false),
                    constellation_id: Some(&constellation.id),
                    ..Default::default()
                },
                rng,
            );
        }
        access.record_after(&mut rt);

        // End of `ActionTimerFiredHandler`: update `ActionTimer.WaitTime` from current stats
        // (after any trigger/level-up changes) BEFORE `RareEvents.Tick()` runs on this tick.
        if rt.is_stats_dirty() {
            check_access_before_next_action = !access.is_empty();
            cache = std::sync::Arc::new(build_astrology_cache(&rt, constellation, &all_event_ids));
            rt.clear_stats_dirty();
        }
        timer_wait_ticks = cache.interval_ticks;
        rt.flush_deferred_rare_tick();
    }

    if rt.is_stats_dirty() {
        cache = std::sync::Arc::new(build_astrology_cache(&rt, constellation, &all_event_ids));
    }
    let final_stats = match std::sync::Arc::try_unwrap(cache) {
        Ok(c) => c.stats,
        Err(c) => c.stats.clone(),
    };
    rt.finish(final_stats)
}
