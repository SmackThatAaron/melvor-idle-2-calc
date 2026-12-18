use std::collections::BTreeSet;

use mi2_data::profile::{DepletionMode, PlayerProfile, SkillLoadout};
use mi2_data::requirements::{Requirement, RequirementKind, evaluate_requirements};
use mi2_data::{GameCatalog, SlayerMaster};
use rand_core::Rng;
use rand_xoshiro::Xoshiro256PlusPlus;

use crate::combat::cache::{
    MicroBracketCache, apply_bootstrapped_sample_to_session, can_safely_bootstrap_next,
};
use crate::combat::tick::{
    ActiveConsumableMask, CombatSessionState, EncounterSample, build_fight_snapshot,
    run_enemy_encounter, summarize_snapshot,
};
use crate::combat::{
    CombatSimConfig, CombatStopReason, SlayerEnemyBreakdown, SlayerStopCondition, SlayerTaskOutcome,
};
use crate::skills::{next_inclusive_i64, roll_chance};
use crate::stats::{
    ModifierContext, TICKS_PER_SECOND, aggregate_stats, populate_profile_bonus_events,
};

/// Per-task Slayer kill reward stats evaluated against the active per-monster loadout,
/// `combat_style`, `attack_stance`, `combat_area_id`, and `enemy_id`.
#[derive(Debug, Clone)]
struct SlayerKillRewardStats {
    task_doubling_chance: f64,
    pct_reward_currency: f64,
    flat_reward_currency: f64,
    slayer_xp_flat: f64,
    slayer_xp_pct: f64,
}

#[allow(clippy::too_many_arguments)]
fn compute_slayer_kill_reward_stats(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    base_loadout: &SkillLoadout,
    mask: &ActiveConsumableMask,
    master: &SlayerMaster,
    enemy_id: &str,
    area_id: &str,
    combat_style: &str,
    attack_stance: &str,
    cfg: &CombatSimConfig,
) -> SlayerKillRewardStats {
    let eff_loadout = mask.effective_loadout(base_loadout);
    let mut ctx = ModifierContext::for_skill("MelvorBase:Slayer");
    ctx.slayer_master_id = Some(master.id.clone());
    ctx.currency_id = Some(master.reward_currency.clone());
    ctx.fighting_slayer_task = true;
    ctx.experience_skill_id = Some("MelvorBase:Slayer".to_string());
    ctx.combat_style = Some(combat_style.to_string());
    ctx.attack_stance = Some(attack_stance.to_string());
    ctx.combat_area_id = Some(area_id.to_string());
    ctx.enemy_id = Some(enemy_id.to_string());
    ctx.time_weather = cfg.time_weather.clone();
    ctx.ignore_unlock_requirements = cfg.ignore_unlock_requirements;
    populate_profile_bonus_events(&mut ctx, profile, Some("MelvorBase:Slayer"));

    let agg = aggregate_stats(catalog, profile, &eff_loadout, &ctx);

    SlayerKillRewardStats {
        task_doubling_chance: agg.component_value("MelvorBase:SlayerTasks", "TaskDoublingChance"),
        pct_reward_currency: agg.component_value("MelvorBase:SlayerTasks", "PercentRewardCurrency"),
        flat_reward_currency: agg.component_value("MelvorBase:SlayerTasks", "FlatRewardCurrency"),
        slayer_xp_flat: agg.component_value("MelvorBase:Experience", "FlatXPGained"),
        slayer_xp_pct: agg.component_value("MelvorBase:Experience", "PercentXPGained"),
    }
}

/// Computes Slayer master-level task stats (`MinTaskLength`, `MaxTaskLength`, `RerollCost`,
/// `BlockCost`, `ExtensionCost`) from `aggregate_stats` matching `SlayerTasksStats` (`docs/formula-spec.md` §7.6).
#[derive(Debug, Clone)]
struct SlayerMasterRuntimeStats {
    min_task_length: i64,
    max_task_length: i64,
    reroll_cost: i64,
    block_cost: i64,
    extension_cost: i64,
}

fn compute_slayer_master_stats(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    eff_loadout: &SkillLoadout,
    master: &SlayerMaster,
    cfg: &CombatSimConfig,
) -> SlayerMasterRuntimeStats {
    let mut base_ctx = ModifierContext::for_skill("MelvorBase:Slayer");
    base_ctx.slayer_master_id = Some(master.id.clone());
    base_ctx.fighting_slayer_task = true;
    base_ctx.experience_skill_id = Some("MelvorBase:Slayer".to_string());
    base_ctx.time_weather = cfg.time_weather.clone();
    base_ctx.ignore_unlock_requirements = cfg.ignore_unlock_requirements;
    populate_profile_bonus_events(&mut base_ctx, profile, Some("MelvorBase:Slayer"));

    // Reroll & Extension share `RerollCurrencyContext` (`master.reroll_cost.currency`)
    let mut reroll_ctx = base_ctx.clone();
    reroll_ctx.currency_id = Some(master.reroll_cost.currency_id.clone());
    let reroll_agg = aggregate_stats(catalog, profile, eff_loadout, &reroll_ctx);

    // BlockCost uses `BlockCurrencyContext` (`master.block_cost.currency_id`)
    let mut block_ctx = base_ctx;
    block_ctx.currency_id = Some(master.block_cost.currency_id.clone());
    let block_agg = aggregate_stats(catalog, profile, eff_loadout, &block_ctx);

    let pct_len = reroll_agg.component_value("MelvorBase:SlayerTasks", "PercentTaskLength");
    let pct_reroll = reroll_agg.component_value("MelvorBase:SlayerTasks", "PercentRerollCost");
    let pct_block = block_agg.component_value("MelvorBase:SlayerTasks", "PercentBlockCost");
    let pct_ext = reroll_agg.component_value("MelvorBase:SlayerTasks", "PercentExtensionCost");

    let slayer_level = i64::from(profile.skill_level("MelvorBase:Slayer"));
    let base_len = i64::from(master.base_task_length);
    let min_task_length = (((base_len as f64) * (1.0 + pct_len)) as i64).max(1);
    let max_task_length =
        ((((base_len + 3 * slayer_level) as f64) * (1.0 + pct_len)) as i64).max(min_task_length);

    let reroll_cost = (((master.reroll_cost.quantity as f64) * (1.0 + pct_reroll)) as i64).max(1);
    let block_cost = (((master.block_cost.quantity as f64) * (1.0 + pct_block)) as i64).max(1);
    let extension_cost =
        ((((master.reroll_cost.quantity / 2) as f64) * (1.0 + pct_ext)) as i64).max(1);

    SlayerMasterRuntimeStats {
        min_task_length,
        max_task_length,
        reroll_cost,
        block_cost,
        extension_cost,
    }
}

/// Computes `SlayerTasksStats.RewardCurrency`:
/// `max(1, (long)(0.1 * BaseMaxHP^1.15 * (1 + PercentRewardCurrency) + FlatRewardCurrency))`.
pub fn compute_slayer_coins_per_kill(
    enemy_base_max_hp: i64,
    pct_reward: f64,
    flat_reward: f64,
) -> u64 {
    let raw = 0.1 * (enemy_base_max_hp.max(1) as f64).powf(1.15) * (1.0 + pct_reward) + flat_reward;
    (raw as i64).max(1) as u64
}

/// Computes `SlayerTasksStats.BaseExperience = Enemy.BaseMaxHitpoints / 8.0 + 4.0`.
pub fn compute_slayer_base_xp_per_kill(enemy_base_max_hp: i64) -> f64 {
    (enemy_base_max_hp.max(1) as f64) / 8.0 + 4.0
}

fn is_enemy_demo_locked(reqs: &[Requirement], is_demo: bool) -> bool {
    if !is_demo {
        return false;
    }
    reqs.iter()
        .any(|r| matches!(r.kind, RequirementKind::DemoLocked))
}

/// Executes a full Slayer Master meta-simulation (`docs/formula-spec.md` §7.6).
pub fn run_slayer_master_trial(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    master_id: &str,
    stop: SlayerStopCondition,
    cache: Option<&MicroBracketCache>,
    cfg: &CombatSimConfig,
    rng: &mut Xoshiro256PlusPlus,
) -> SlayerTaskOutcome {
    let mut out = SlayerTaskOutcome {
        master_id: master_id.to_string(),
        ..SlayerTaskOutcome::default()
    };

    let Some(master) = catalog.slayer_masters.get(master_id) else {
        out.stop_reason = CombatStopReason::InvalidTarget;
        return out;
    };

    // Enforce SlayerMaster unlock requirements unless explicitly ignored
    if !cfg.ignore_unlock_requirements
        && !master.unlock_requirements.is_empty()
        && !evaluate_requirements(&master.unlock_requirements, profile, catalog).is_unlocked()
    {
        out.stop_reason = CombatStopReason::InvalidTarget;
        return out;
    }

    let master_cfg = profile
        .slayer_preferences
        .masters
        .get(master_id)
        .cloned()
        .unwrap_or_default();

    // Respect unlocked block slots (checking `slot.unlock_requirements` unless ignored),
    // and filter `blocked_enemies` to enemies actually in `master.areas` before enforcing `max_blocks`.
    let max_blocks = if master.block_slots.is_empty() {
        master_cfg.blocked_enemies.len()
    } else if cfg.ignore_unlock_requirements {
        master.block_slots.len()
    } else {
        master
            .block_slots
            .iter()
            .filter(|slot| {
                slot.unlock_requirements.is_empty()
                    || evaluate_requirements(&slot.unlock_requirements, profile, catalog)
                        .is_unlocked()
            })
            .count()
    };
    let master_area_enemies: BTreeSet<&str> = master
        .areas
        .iter()
        .filter_map(|aid| catalog.combat_areas.get(aid))
        .flat_map(|area| area.enemies.iter().map(String::as_str))
        .collect();
    let mut blocked_effective: BTreeSet<String> = BTreeSet::new();
    for eid in &master_cfg.blocked_enemies {
        if !master_area_enemies.contains(eid.as_str()) {
            continue;
        }
        if blocked_effective.len() < max_blocks {
            blocked_effective.insert(eid.clone());
        }
    }

    // Build uniform available enemy pool across `master.areas` preserving area lookup
    let mut available_pool: Vec<(String, String)> = Vec::new(); // (enemy_id, area_id)
    for area_id in &master.areas {
        let Some(area) = catalog.combat_areas.get(area_id) else {
            continue;
        };
        for enemy_id in &area.enemies {
            let Some(enemy) = catalog.enemies.get(enemy_id) else {
                continue;
            };
            if blocked_effective.contains(enemy_id)
                || is_enemy_demo_locked(&enemy.requirements, profile.is_demo)
            {
                continue;
            }
            available_pool.push((enemy_id.clone(), area_id.clone()));
        }
    }

    out.blocked_enemies_effective = blocked_effective;
    out.available_pool = available_pool.iter().map(|(e, _)| e.clone()).collect();

    if available_pool.is_empty() {
        out.stop_reason = CombatStopReason::NoAvailableEnemies;
        return out;
    }

    let skip_set: BTreeSet<String> = master_cfg
        .skipped_enemies
        .union(&profile.slayer_preferences.global_skip_enemies)
        .cloned()
        .collect();
    let has_non_skipped = available_pool.iter().any(|(e, _)| !skip_set.contains(e));

    // Shared mutable session state across tasks (carries HP, skill levels/XP, inventory stocks)
    let default_combat_loadout = profile.loadout_for_skill("MelvorBase:Combat");
    let init_hp = i64::from(profile.skill_level("MelvorBase:Hitpoints")) * 10;
    let mut task_cfg = cfg.clone();
    task_cfg.fighting_slayer_task = true;
    task_cfg.slayer_master_id = Some(master.id.clone());

    let mut session = CombatSessionState::new(
        catalog,
        profile,
        &default_combat_loadout,
        init_hp.max(10),
        &task_cfg,
    );

    let mut slayer_coins_balance = profile.owned_pool.currency(&master.reward_currency);
    let max_ticks_cap =
        (cfg.max_duration_hours.max(0.01) * TICKS_PER_SECOND * 3600.0).round() as u64;
    let duration_target_ticks = match &stop {
        SlayerStopCondition::DurationHours(h) => {
            Some(((*h).max(0.0) * TICKS_PER_SECOND * 3600.0).round() as u64)
        }
        _ => None,
    };

    let mut encounters_attempted: u64 = 0;

    // Main Slayer Task Loop
    loop {
        if let Some(reason) = check_slayer_stop(&stop, &out, &session, max_ticks_cap) {
            out.stop_reason = reason;
            break;
        }

        let default_eff_loadout = if session.base_loadout == default_combat_loadout {
            session.mask.effective_loadout(&default_combat_loadout)
        } else {
            let def_mask = ActiveConsumableMask::initial_from_stocks(
                catalog,
                &session.profile,
                &default_combat_loadout,
                &session.item_stocks,
                session.prayer_points_remaining,
                &task_cfg,
            );
            def_mask.effective_loadout(&default_combat_loadout)
        };
        let sl_stats = compute_slayer_master_stats(
            catalog,
            &session.profile,
            &default_eff_loadout,
            master,
            &task_cfg,
        );
        out.effective_block_cost = sl_stats.block_cost as u64;
        out.effective_reroll_cost = sl_stats.reroll_cost as u64;
        out.effective_extension_cost = sl_stats.extension_cost as u64;
        out.min_task_length = sl_stats.min_task_length as u32;
        out.max_task_length = sl_stats.max_task_length as u32;

        // 1. Uniform task assignment + skip/reroll loop
        let (assigned_enemy_id, assigned_area_id) = {
            let mut reroll_guard = 0u32;
            loop {
                let idx = (rng.next_u64() as usize) % available_pool.len();
                let (eid, aid) = available_pool[idx].clone();
                out.tasks_assigned += 1;
                out.per_enemy
                    .entry(eid.clone())
                    .or_insert_with(|| SlayerEnemyBreakdown {
                        enemy_id: eid.clone(),
                        area_id: aid.clone(),
                        ..SlayerEnemyBreakdown::default()
                    })
                    .tasks_assigned += 1;

                let wants_skip = skip_set.contains(&eid);
                let can_afford_reroll = slayer_coins_balance >= sl_stats.reroll_cost;
                if wants_skip && has_non_skipped && can_afford_reroll && reroll_guard < 1000 {
                    slayer_coins_balance -= sl_stats.reroll_cost;
                    out.tasks_skipped += 1;
                    out.slayer_coins_spent_rerolls += sl_stats.reroll_cost as u64;
                    if let Some(b) = out.per_enemy.get_mut(&eid) {
                        b.tasks_skipped += 1;
                    }
                    reroll_guard += 1;
                    continue;
                }
                break (eid, aid);
            }
        };

        // 2. Roll TaskLength in [MinTaskLength, MaxTaskLength] + optional extension
        let mut task_length =
            next_inclusive_i64(rng, sl_stats.min_task_length, sl_stats.max_task_length).max(1)
                as u64;

        if master_cfg.extended_enemies.contains(&assigned_enemy_id)
            && slayer_coins_balance >= sl_stats.extension_cost
        {
            slayer_coins_balance -= sl_stats.extension_cost;
            task_length += u64::from(master.base_task_length);
            out.tasks_extended += 1;
            out.slayer_coins_spent_extensions += sl_stats.extension_cost as u64;
            if let Some(b) = out.per_enemy.get_mut(&assigned_enemy_id) {
                b.tasks_extended += 1;
            }
        }

        // 3. Switch CombatSession loadout to per-monster override (falling back to MelvorBase:Combat)
        let enemy_loadout = session.profile.loadout_for_enemy(&assigned_enemy_id);
        switch_session_loadout(catalog, &mut session, &enemy_loadout, &task_cfg);

        let Some(enemy) = catalog.enemies.get(&assigned_enemy_id) else {
            out.stop_reason = CombatStopReason::InvalidTarget;
            break;
        };

        // Check analytical lethal warning for this assigned enemy
        let first_stance = enemy
            .stances
            .first()
            .map(|s| s.stance_id.as_str())
            .unwrap_or("MelvorBase:Stab");
        let check_snap = build_fight_snapshot(
            catalog,
            &session.profile,
            &session.base_loadout,
            &session.mask,
            enemy,
            first_stance,
            Some(&assigned_area_id),
            false,
            &task_cfg,
        );
        let summary = summarize_snapshot(catalog, &check_snap);
        if summary.lethal_oneshot_warning {
            out.lethal_oneshot_warning = true;
        }
        // Compute per-task Slayer XP/Coins/TaskDoubling using the ACTIVE per-monster loadout +
        // style, stance, combat_area_id, and enemy_id, refreshing mid-task if mask, active bonus
        // events, or Slayer level change!
        let mut kill_sl_stats = compute_slayer_kill_reward_stats(
            catalog,
            &session.profile,
            &session.base_loadout,
            &session.mask,
            master,
            &assigned_enemy_id,
            &assigned_area_id,
            &check_snap.player_style,
            &check_snap.player_stance,
            &task_cfg,
        );
        let mut last_sl_mask = session.mask.clone();
        let mut last_sl_astro = session.active_astrology_bonus_event.clone();
        let mut last_sl_rare = session.active_rare_bonus_event.clone();
        let mut last_sl_level = session.profile.skill_level("MelvorBase:Slayer");
        let enemy_base_hp = i64::from(
            enemy
                .levels
                .get("MelvorBase:Hitpoints")
                .copied()
                .unwrap_or(1),
        ) * 10;

        // 4. Execute kills until task_progress >= task_length or stop condition met
        let mut task_progress: u64 = 0;
        let mut task_completed = false;
        let mut aborted_trial = false;

        while task_progress < task_length {
            if let Some(reason) = check_slayer_stop(&stop, &out, &session, max_ticks_cap) {
                out.stop_reason = reason;
                aborted_trial = true;
                break;
            }

            let remaining_ticks = duration_target_ticks
                .map(|t| t.saturating_sub(out.elapsed_ticks))
                .or_else(|| Some(max_ticks_cap.saturating_sub(out.elapsed_ticks)));

            // Try MicroBracketCache when safe and remaining duration comfortably exceeds 1 encounter
            let mut used_cache_here = false;
            let cache_eligible = session.active_astrology_bonus_event.is_none()
                && session.active_rare_bonus_event.is_none()
                && session.player_effects.player.is_empty()
                && session.mask.food_active;
            let sample: EncounterSample = if cache_eligible
                && let Some(c) = cache
                && let Some(entry) = c.get_or_populate(
                    catalog,
                    &session,
                    &assigned_enemy_id,
                    Some(&assigned_area_id),
                    false,
                    &task_cfg,
                )
                && can_safely_bootstrap_next(&session, &entry)
                && remaining_ticks.is_none_or(|rem| rem > entry.max_sample_ticks.saturating_mul(2))
                && let Some(drawn) = entry.draw_sample(rng)
            {
                let cloned = drawn.clone();
                apply_bootstrapped_sample_to_session(
                    &mut session,
                    &cloned,
                    entry.snapshot.as_ref(),
                    &task_cfg,
                );
                used_cache_here = true;
                out.used_cache = true;
                cloned
            } else {
                let (s, _) = run_enemy_encounter(
                    catalog,
                    &mut session,
                    enemy,
                    Some(&assigned_area_id),
                    false,
                    true,
                    &task_cfg,
                    remaining_ticks,
                    rng,
                );
                s
            };
            let _ = used_cache_here;

            encounters_attempted += 1;
            out.elapsed_ticks += sample.elapsed_ticks;
            out.auto_eat_triggers += sample.auto_eat_triggers;
            out.food_eaten += sample.food_eaten;
            out.food_consumed += sample.food_consumed;
            if sample.food_consumed > 0
                && let Some(food_id) = session
                    .base_loadout
                    .food
                    .as_ref()
                    .map(|f| f.item_id.as_str())
            {
                *out.food_consumed_by_item
                    .entry(food_id.to_string())
                    .or_insert(0) += sample.food_consumed;
            }
            out.prayer_points_consumed += sample.prayer_points_consumed;
            out.ammo_consumed += sample.ammo_consumed;
            if sample.ammo_consumed > 0
                && let Some(ammo_id) = check_snap
                    .player_ammo_item_id
                    .as_deref()
                    .or_else(|| {
                        session
                            .base_loadout
                            .ammo
                            .as_ref()
                            .map(|a| a.item_id.as_str())
                    })
                    .or_else(|| {
                        session
                            .base_loadout
                            .equipment
                            .get("MelvorBase:Ammo")
                            .map(String::as_str)
                    })
            {
                *out.ammo_consumed_by_item
                    .entry(ammo_id.to_string())
                    .or_insert(0) += sample.ammo_consumed;
            }
            for (k, &v) in &sample.runes_consumed {
                *out.runes_consumed.entry(k.clone()).or_insert(0) += v;
            }
            for (k, &v) in &sample.consumables_consumed {
                *out.consumables_consumed.entry(k.clone()).or_insert(0) += v;
            }
            for (k, &v) in &sample.items_looted {
                *out.items_looted.entry(k.clone()).or_insert(0) += v;
            }
            for (k, &v) in &sample.currency_looted {
                *out.currency_looted.entry(k.clone()).or_insert(0) += v;
            }
            for (k, &v) in &sample.xp_gained {
                *out.xp_gained.entry(k.clone()).or_insert(0.0) += v;
            }
            if let Some(b) = out.per_enemy.get_mut(&assigned_enemy_id) {
                b.elapsed_hours += (sample.elapsed_ticks as f64) / (TICKS_PER_SECOND * 3600.0);
            }

            if !sample.survived {
                out.deaths += 1;
                if sample.food_exhaustion_death {
                    out.food_exhaustion_deaths += 1;
                }
                if sample.lethal_oneshot_death {
                    out.lethal_oneshot_warning = true;
                }
                if let Some(b) = out.per_enemy.get_mut(&assigned_enemy_id) {
                    b.deaths += 1;
                }
                if cfg.stop_on_death {
                    out.stop_reason = CombatStopReason::PlayerDied;
                    aborted_trial = true;
                    break;
                }
                continue;
            }
            if sample.stalled_cannot_attack {
                out.stop_reason = CombatStopReason::CannotAttackDepleted;
                aborted_trial = true;
                break;
            }
            if sample.kills == 0 {
                // Duration cap hit mid-fight
                continue;
            }

            // Recompute per-kill Slayer reward stats if mask, active bonus events, or Slayer level changed mid-task!
            let cur_sl_level = session.profile.skill_level("MelvorBase:Slayer");
            if session.mask != last_sl_mask
                || session.active_astrology_bonus_event != last_sl_astro
                || session.active_rare_bonus_event != last_sl_rare
                || cur_sl_level != last_sl_level
            {
                kill_sl_stats = compute_slayer_kill_reward_stats(
                    catalog,
                    &session.profile,
                    &session.base_loadout,
                    &session.mask,
                    master,
                    &assigned_enemy_id,
                    &assigned_area_id,
                    &check_snap.player_style,
                    &check_snap.player_stance,
                    &task_cfg,
                );
                last_sl_mask = session.mask.clone();
                last_sl_astro = session.active_astrology_bonus_event.clone();
                last_sl_rare = session.active_rare_bonus_event.clone();
                last_sl_level = cur_sl_level;
            }

            // Kill succeeded -> ProgressTask()
            out.total_kills += 1;
            let doubled = roll_chance(rng, kill_sl_stats.task_doubling_chance);
            let step = if doubled { 2u64 } else { 1u64 };
            task_progress += step;

            let base_sl_xp = compute_slayer_base_xp_per_kill(enemy_base_hp);
            let single_sl_xp = ((base_sl_xp + kill_sl_stats.slayer_xp_flat)
                * (1.0 + kill_sl_stats.slayer_xp_pct))
                .max(0.0);
            let total_sl_xp = single_sl_xp * (step as f64);

            let single_coins = compute_slayer_coins_per_kill(
                enemy_base_hp,
                kill_sl_stats.pct_reward_currency,
                kill_sl_stats.flat_reward_currency,
            );
            let total_coins = single_coins * step;

            slayer_coins_balance += total_coins as i64;
            out.slayer_coins_gross += total_coins;
            out.slayer_xp_gained += total_sl_xp;
            *out.xp_gained
                .entry("MelvorBase:Slayer".to_string())
                .or_insert(0.0) += total_sl_xp;
            session.award_skill_xp("MelvorBase:Slayer", total_sl_xp, &task_cfg);

            if let Some(b) = out.per_enemy.get_mut(&assigned_enemy_id) {
                b.kills += 1;
                b.slayer_xp += total_sl_xp;
                b.slayer_coins_gross += total_coins;
            }

            if task_progress >= task_length {
                task_completed = true;
            }
        }

        if task_completed {
            out.tasks_completed += 1;
            if let Some(b) = out.per_enemy.get_mut(&assigned_enemy_id) {
                b.tasks_completed += 1;
            }
        }

        if aborted_trial {
            break;
        }
    }

    // Finalize rates & totals
    out.elapsed_hours = (out.elapsed_ticks as f64) / (TICKS_PER_SECOND * 3600.0);
    out.slayer_coins_net = out.slayer_coins_gross as i64
        - out.slayer_coins_spent_rerolls as i64
        - out.slayer_coins_spent_extensions as i64;
    out.final_slayer_coins = slayer_coins_balance;

    if out.elapsed_hours > 0.0 {
        out.kills_per_hr = (out.total_kills as f64) / out.elapsed_hours;
        out.slayer_xp_per_hr = out.slayer_xp_gained / out.elapsed_hours;
        out.slayer_coins_per_hr = (out.slayer_coins_net as f64) / out.elapsed_hours;
        out.auto_eat_triggers_per_hr = (out.auto_eat_triggers as f64) / out.elapsed_hours;
        out.food_per_hr = (out.food_consumed as f64) / out.elapsed_hours;
        out.prayer_points_per_hr = (out.prayer_points_consumed as f64) / out.elapsed_hours;
    }
    if encounters_attempted > 0 {
        out.death_probability = (out.deaths as f64) / (encounters_attempted as f64);
    }
    for (sid, prog) in &session.profile.skills {
        out.final_skill_levels.insert(sid.clone(), prog.level);
    }
    out.milestones = session.milestones;

    // Also record gross slayer reward currency in currency_looted
    if out.slayer_coins_gross > 0 {
        *out.currency_looted
            .entry(master.reward_currency.clone())
            .or_insert(0) += out.slayer_coins_gross;
    }

    out
}

fn switch_session_loadout(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    new_loadout: &SkillLoadout,
    cfg: &CombatSimConfig,
) {
    if &session.base_loadout == new_loadout {
        return;
    }
    // Persist current food remaining into authoritative `item_stocks` before switching away
    if let Some(old_food_id) = session
        .base_loadout
        .food
        .as_ref()
        .filter(|f| f.depletion_mode == DepletionMode::Deplete)
        .map(|f| f.item_id.clone())
    {
        session.sync_pool_stock(&old_food_id, session.auto_eat.food_remaining);
    }

    // Seed any explicit quantity_overrides on the new loadout AT MOST ONCE per session
    if let Some(f) = &new_loadout.food {
        session.seed_override_stock_once(f);
    }
    if let Some(a) = &new_loadout.ammo {
        session.seed_override_stock_once(a);
    }
    if let Some(p) = &new_loadout.potion {
        session.seed_override_stock_once(p);
    }
    for c in new_loadout.extra_consumables.values() {
        session.seed_override_stock_once(c);
    }

    session.base_loadout = new_loadout.clone();
    session.auto_eat.food_remaining = new_loadout
        .food
        .as_ref()
        .map_or(0, |f| session.stock_of(&f.item_id));
    session.mask = ActiveConsumableMask::initial_from_stocks(
        catalog,
        &session.profile,
        new_loadout,
        &session.item_stocks,
        session.prayer_points_remaining,
        cfg,
    );
    session.invalidate_snapshots();
}

fn check_slayer_stop(
    stop: &SlayerStopCondition,
    out: &SlayerTaskOutcome,
    session: &CombatSessionState,
    max_ticks_cap: u64,
) -> Option<CombatStopReason> {
    if out.elapsed_ticks >= max_ticks_cap {
        return Some(CombatStopReason::MaxDurationSafetyCap);
    }
    match stop {
        SlayerStopCondition::DurationHours(h) => {
            let target_ticks = ((*h).max(0.0) * TICKS_PER_SECOND * 3600.0).round() as u64;
            if out.elapsed_ticks >= target_ticks {
                Some(CombatStopReason::DurationReached)
            } else {
                None
            }
        }
        SlayerStopCondition::Tasks(t) => {
            if out.tasks_completed >= *t {
                Some(CombatStopReason::TasksReached)
            } else {
                None
            }
        }
        SlayerStopCondition::Kills(k) => {
            if out.total_kills >= *k {
                Some(CombatStopReason::KillsReached)
            } else {
                None
            }
        }
        SlayerStopCondition::TargetItemQty { item_id, quantity } => {
            if out.items_looted.get(item_id).copied().unwrap_or(0) >= *quantity {
                Some(CombatStopReason::TargetItemReached)
            } else {
                None
            }
        }
        SlayerStopCondition::TargetSlayerCoins(c) => {
            let net = out.slayer_coins_gross as i64
                - out.slayer_coins_spent_rerolls as i64
                - out.slayer_coins_spent_extensions as i64;
            if net >= *c as i64 {
                Some(CombatStopReason::TargetCoinsReached)
            } else {
                None
            }
        }
        SlayerStopCondition::TargetSlayerLevel(lvl) => {
            if session.profile.skill_level("MelvorBase:Slayer") >= *lvl {
                Some(CombatStopReason::TargetLevelReached)
            } else {
                None
            }
        }
        SlayerStopCondition::TargetSkillLevel {
            skill_id,
            target_level,
        } => {
            if session.profile.skill_level(skill_id) >= *target_level {
                Some(CombatStopReason::TargetLevelReached)
            } else {
                None
            }
        }
    }
}
