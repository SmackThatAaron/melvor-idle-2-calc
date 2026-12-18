use std::collections::BTreeMap;

use mi2_data::GameCatalog;
use mi2_data::profile::{AgilityTechniqueProgress, PlayerProfile, SkillLoadout};
use rand_xoshiro::Xoshiro256PlusPlus;

use crate::skills::{
    LevelMilestone, MilestoneKind, ProgressionMode, SimRuntime, SkillActionTarget, SkillSimConfig,
    SkillTrialOutcome, StopReason, TriggerEvent, agility_technique_level_from_xp, next_double,
    next_inclusive_i64, next_index, roll_chance,
};
use crate::stats::{AggregatedStats, TICK_INTERVAL_MS, combine_group_a, ms_to_ticks, ticks_to_ms};

const BASE_TRAP_SUCCESS_CHANCE: f64 = 0.80;
const TRAP_SUCCESS_CHANCE_CAP: f64 = 0.95;

struct ObstacleRewardSpec {
    item_id: String,
    chance: f64,
    quantity: u64,
}

struct ObstacleCache {
    obstacle_id: String,
    technique_id: Option<String>,
    is_trap: bool,
    shortcut_created: bool,
    stats: AggregatedStats,
    interval_ticks: u64,
    trap_success_chance: f64,
    effective_difficulty: f64,
    max_damage: i64,
    avoid_damage_chance: f64,
    repeat_failed_chance: f64,
    skip_obstacle_chance: f64,
    keep_reward_on_fail: f64,
    obstacle_rewards: Vec<ObstacleRewardSpec>,
}

struct AgilityCache {
    entry_cost_preservation_chance: f64,
    doubling_chance: f64,
    item_rewards: Vec<(String, u64)>,
    currency_rewards: Vec<(String, u64)>,
    xp_per_course: f64,
    obstacles: Vec<ObstacleCache>,
}

/// Matches DLL `ActiveAgilityCoursePath.OnDataLoaded()`:
/// `(from o in Path.Obstacles group o by o.Technique into g orderby g.Count() descending select g).FirstOrDefault()?.Key`
/// On a count tie, picks the FIRST encountered technique group; untyped (`None`) obstacles do not
/// demote real techniques unless `None` strictly exceeds every technique group's count.
fn compute_primary_technique(obstacles: &[&mi2_data::AgilityObstacle]) -> Option<String> {
    let mut tech_counts: Vec<(&str, usize)> = Vec::new();
    let mut none_count: usize = 0;
    for obs in obstacles {
        match obs.technique.as_deref() {
            Some(tid) => {
                if let Some((_, c)) = tech_counts.iter_mut().find(|(k, _)| *k == tid) {
                    *c += 1;
                } else {
                    tech_counts.push((tid, 1));
                }
            }
            None => {
                none_count += 1;
            }
        }
    }
    let mut best_tech: Option<&str> = None;
    let mut best_count: usize = 0;
    for (tid, count) in tech_counts {
        if count > best_count {
            best_count = count;
            best_tech = Some(tid);
        }
    }
    if none_count > best_count {
        None
    } else {
        best_tech.map(ToString::to_string)
    }
}

fn build_agility_cache(
    rt: &SimRuntime<'_>,
    course: &mi2_data::AgilityCourse,
    path: &mi2_data::AgilityCoursePath,
    obstacles: &[&mi2_data::AgilityObstacle],
) -> AgilityCache {
    let mut path_ctx = rt.base_modifier_context().with_location(&course.location);
    path_ctx.agility_course_id = Some(course.id.clone());
    path_ctx.agility_path_id = Some(path.id.clone());

    let path_stats = rt.aggregate(&path_ctx);
    let entry_cost_preservation_chance =
        path_stats.component_value("MelvorBase:Agility", "EntryCostPreservationChance");
    let doubling_chance = path_stats.component_value("MelvorBase:Agility", "DoublingChance");
    let pct_reward_qty = path_stats.component_value("MelvorBase:Agility", "PercentRewardQuantity");
    let xp_per_course = path_stats
        .compute_xp_to_add(path.base_experience)
        .final_value;

    let item_rewards = course
        .completion_rewards
        .as_ref()
        .map(|cr| {
            cr.items
                .iter()
                .map(|i| {
                    let qty = ((i.quantity as f64) * (1.0 + pct_reward_qty))
                        .trunc()
                        .max(1.0) as u64;
                    (i.item_id.clone(), qty)
                })
                .collect()
        })
        .unwrap_or_default();

    let currency_rewards = course
        .completion_rewards
        .as_ref()
        .map(|cr| {
            cr.currencies
                .iter()
                .map(|c| {
                    let qty = ((c.quantity as f64) * (1.0 + pct_reward_qty))
                        .trunc()
                        .max(1.0) as u64;
                    (c.currency_id.clone(), qty)
                })
                .collect()
        })
        .unwrap_or_default();

    let mut obs_caches = Vec::with_capacity(obstacles.len());
    for obs in obstacles {
        let mut obs_ctx = path_ctx.clone().with_agility_obstacle(&obs.id);
        obs_ctx.agility_technique_id = obs.technique.clone();
        let obs_stats = rt.aggregate(&obs_ctx);

        let flat_int = obs_stats.component_value("MelvorBase:Agility", "FlatInterval");
        let pct_int = obs_stats.component_value("MelvorBase:Agility", "PercentInterval");
        let interval_ms = combine_group_a(obs.base_interval, flat_int, pct_int)
            .floor()
            .max(TICK_INTERVAL_MS);

        let flat_trap = obs_stats.component_value("MelvorBase:Agility", "FlatTrapSuccessChance");
        let trap_success_chance =
            (BASE_TRAP_SUCCESS_CHANCE + flat_trap).clamp(0.0, TRAP_SUCCESS_CHANCE_CAP);

        let flat_diff = obs_stats.component_value("MelvorBase:Agility", "FlatObstacleDifficulty");
        let effective_difficulty = (obs.difficulty + flat_diff).max(0.0);

        let pct_dmg = obs_stats.component_value("MelvorBase:Agility", "PercentDamageTaken");
        let max_damage = (obs.damage * (1.0 + pct_dmg)).floor().max(1.0) as i64;

        let inc_rew_c =
            obs_stats.component_value("MelvorBase:Agility", "IncreasedObstacleRewardChance");
        let flat_rew_c =
            obs_stats.component_value("MelvorBase:Agility", "FlatObstacleRewardChance");
        let pct_rew_q =
            obs_stats.component_value("MelvorBase:Agility", "PercentObstacleRewardQuantity");
        let flat_rew_q =
            obs_stats.component_value("MelvorBase:Agility", "FlatObstacleRewardQuantity");

        let mut obstacle_rewards: Vec<ObstacleRewardSpec> = path
            .random_obstacle_products
            .iter()
            .map(|r| ObstacleRewardSpec {
                item_id: r.item_id.clone(),
                chance: combine_group_a(r.chance, flat_rew_c, inc_rew_c).clamp(0.0, 1.0),
                quantity: combine_group_a(r.quantity as f64, flat_rew_q, pct_rew_q)
                    .trunc()
                    .max(1.0) as u64,
            })
            .collect();
        obstacle_rewards.sort_by(|a, b| a.chance.total_cmp(&b.chance));

        let avoid_damage_chance =
            obs_stats.component_value("MelvorBase:Agility", "AvoidDamageChance");
        let repeat_failed_chance =
            obs_stats.component_value("MelvorBase:Agility", "RepeatFailedObstacleChance");
        let skip_obstacle_chance =
            obs_stats.component_value("MelvorBase:Agility", "SkipObstacleChance");
        let keep_reward_on_fail =
            obs_stats.component_value("MelvorBase:Agility", "KeepObstacleRewardOnFail");

        obs_caches.push(ObstacleCache {
            obstacle_id: obs.id.clone(),
            technique_id: obs.technique.clone(),
            is_trap: obs.is_trap,
            shortcut_created: rt.working_profile.agility_shortcuts.contains(&obs.id),
            stats: obs_stats,
            interval_ticks: ms_to_ticks(interval_ms),
            trap_success_chance,
            effective_difficulty,
            max_damage,
            avoid_damage_chance,
            repeat_failed_chance,
            skip_obstacle_chance,
            keep_reward_on_fail,
            obstacle_rewards,
        });
    }

    AgilityCache {
        entry_cost_preservation_chance,
        doubling_chance,
        item_rewards,
        currency_rewards,
        xp_per_course,
        obstacles: obs_caches,
    }
}

fn obstacle_success_chance(rt: &SimRuntime<'_>, obs: &ObstacleCache) -> f64 {
    if obs.shortcut_created {
        return 1.0;
    }
    if obs.is_trap {
        return obs.trap_success_chance;
    }
    let Some(tech_id) = obs.technique_id.as_deref() else {
        return 0.60;
    };
    let tech_lvl = f64::from(rt.working_profile.agility_technique_level(tech_id).max(1));
    let deficit = (obs.effective_difficulty - tech_lvl + 1.0).max(0.0);
    if deficit > 0.0 {
        0.95_f64.powf(deficit / 2.0).clamp(0.0, 1.0)
    } else {
        1.0
    }
}

fn roll_new_obstacle_reward(
    cache: &AgilityCache,
    rng: &mut Xoshiro256PlusPlus,
) -> Option<(usize, String, u64)> {
    if cache.obstacles.is_empty() {
        return None;
    }
    let obs_idx = next_index(rng, cache.obstacles.len());
    let obs = &cache.obstacles[obs_idx];
    if obs.obstacle_rewards.is_empty() {
        return None;
    }
    let roll = next_double(rng);
    let mut acc = 0.0;
    let mut picked: Option<(String, u64)> = None;
    for r in &obs.obstacle_rewards {
        acc += r.chance;
        if roll <= acc {
            picked = Some((r.item_id.clone(), r.quantity));
        }
    }
    picked.map(|(item_id, qty)| (obs_idx, item_id, qty))
}

fn add_agility_technique_xp(
    rt: &mut SimRuntime<'_>,
    tech_id: &str,
    amount: f64,
    cache: &AgilityCache,
) {
    if !amount.is_finite() || amount <= 0.0 {
        return;
    }
    *rt.agility_technique_xp_gained
        .entry(tech_id.to_string())
        .or_default() += amount;

    if rt.cfg.progression_mode != ProgressionMode::Dynamic {
        return;
    }

    let level_cap = rt
        .catalog
        .agility_techniques
        .get(tech_id)
        .map_or(50, |t| t.level_cap.max(1));
    let entry = rt
        .working_profile
        .agility_techniques
        .entry(tech_id.to_string())
        .or_insert_with(|| AgilityTechniqueProgress { level: 1, xp: 0.0 });
    let old_level = entry.level.max(1);
    entry.xp += amount;
    let new_level = agility_technique_level_from_xp(entry.xp, level_cap).max(old_level);

    if new_level > old_level {
        entry.level = new_level;
        let tech_name = rt
            .catalog
            .agility_techniques
            .get(tech_id)
            .map_or(tech_id, |t| t.display_name.as_str())
            .to_string();
        let elapsed_hours = rt.elapsed_hours();
        let at_action = rt.actions_completed;
        rt.milestones.push(LevelMilestone {
            kind: MilestoneKind::AgilityTechniqueLevel,
            target_id: tech_id.to_string(),
            label: format!("{tech_name} Lv.{new_level}"),
            old_value: old_level,
            new_value: new_level,
            elapsed_hours,
            at_action,
        });

        for obs in &cache.obstacles {
            let obs_uses_tech =
                obs.technique_id.as_deref() == Some(tech_id) || obs.technique_id.is_none();
            if obs_uses_tech
                && f64::from(old_level) < obs.effective_difficulty
                && f64::from(new_level) >= obs.effective_difficulty
            {
                let obs_name = rt
                    .catalog
                    .agility_obstacles
                    .get(&obs.obstacle_id)
                    .map_or(obs.obstacle_id.as_str(), |o| o.display_name.as_str());
                rt.milestones.push(LevelMilestone {
                    kind: MilestoneKind::AgilityDifficultyMet,
                    target_id: obs.obstacle_id.clone(),
                    label: format!("{obs_name} Difficulty Met ({tech_name} Lv.{new_level})"),
                    old_value: old_level,
                    new_value: new_level,
                    elapsed_hours,
                    at_action,
                });
            }
        }
        rt.mark_stats_dirty();
    }
}

fn emit_agility_obstacle_attempted(
    rt: &mut SimRuntime<'_>,
    course: &mi2_data::AgilityCourse,
    path: &mi2_data::AgilityCoursePath,
    obstacle_id: &str,
    was_successful: bool,
    rng: &mut Xoshiro256PlusPlus,
) {
    rt.emit_trigger(
        &TriggerEvent {
            kind: "MelvorBase:AgilityObstacleAttempted",
            global_action_sub: Some(false),
            course_id: Some(&course.id),
            path_id: Some(&path.id),
            obstacle_id: Some(obstacle_id),
            location_id: Some(&course.location),
            was_successful: Some(was_successful),
            ..Default::default()
        },
        rng,
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn simulate_agility(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &SkillActionTarget,
    course_id: &str,
    path_id: &str,
    cfg: &SkillSimConfig,
    rng: &mut Xoshiro256PlusPlus,
) -> SkillTrialOutcome {
    let mut rt = SimRuntime::new(catalog, profile, loadout, target, cfg);
    let Some(course) = catalog.agility_courses.get(course_id) else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };
    let Some(path) = catalog.agility_course_paths.get(path_id) else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };

    let obstacles: Vec<&mi2_data::AgilityObstacle> = path
        .obstacles
        .iter()
        .filter_map(|oid| catalog.agility_obstacles.get(oid))
        .collect();
    if obstacles.is_empty() {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    }

    // Ensure every technique referenced on this path exists in working_profile
    let mut path_techniques: Vec<String> = Vec::new();
    for obs in &obstacles {
        if let Some(tid) = &obs.technique {
            rt.working_profile
                .agility_techniques
                .entry(tid.clone())
                .or_insert_with(|| AgilityTechniqueProgress { level: 1, xp: 0.0 });
            if !path_techniques.contains(tid) {
                path_techniques.push(tid.clone());
            }
        }
    }
    let primary_technique = compute_primary_technique(&obstacles);

    let entry_item_costs: Vec<(String, u64)> = course
        .entry_cost
        .as_ref()
        .map(|ec| {
            ec.items
                .iter()
                .map(|i| (i.item_id.clone(), i.quantity.max(1) as u64))
                .collect()
        })
        .unwrap_or_default();
    let entry_currency_costs: Vec<(String, u64)> = course
        .entry_cost
        .as_ref()
        .map(|ec| {
            ec.currencies
                .iter()
                .map(|c| (c.currency_id.clone(), c.quantity.max(1) as u64))
                .collect()
        })
        .unwrap_or_default();

    let mut timed_rewards = course.timed_completion_rewards.clone();
    timed_rewards.sort_by(|a, b| a.time_in_ms.total_cmp(&b.time_in_ms));

    rt.init_auto_eat();
    let mut cache = build_agility_cache(&rt, course, path, &obstacles);
    rt.clear_stats_dirty();

    let mut current_obstacle_reward: Option<(usize, String, u64)> = None;
    let mut obs_idx: usize = 0;
    let mut course_ticks: u64 = 0;
    let mut need_start_course = true;
    let mut last_obs_idx: usize = 0;

    // Pre-build stable technique XP map per completion
    let tech_xp_map: BTreeMap<String, f64> = if course.gives_technique_xp {
        path_techniques
            .iter()
            .map(|tid| {
                let mult = if primary_technique.as_deref() == Some(tid.as_str()) {
                    1.0
                } else {
                    0.25
                };
                (
                    tid.clone(),
                    (path.base_technique_experience * mult).max(1.0),
                )
            })
            .collect()
    } else {
        BTreeMap::new()
    };

    while !rt.should_stop_now() {
        if rt.is_stats_dirty() {
            cache = build_agility_cache(&rt, course, path, &obstacles);
            rt.clear_stats_dirty();
        }

        if need_start_course {
            if !entry_item_costs.is_empty() || !entry_currency_costs.is_empty() {
                if !rt.can_afford_costs(&entry_item_costs, &entry_currency_costs) {
                    rt.stop_reason = Some(StopReason::IngredientsDepleted);
                    break;
                }
                if roll_chance(rng, cache.entry_cost_preservation_chance) {
                    rt.preservation_procs += 1;
                    rt.record_preserved_items(&entry_item_costs);
                } else {
                    rt.pay_costs(&entry_item_costs, &entry_currency_costs);
                }
            }
            obs_idx = 0;
            course_ticks = 0;
            need_start_course = false;
        }

        // Bypass shortcutted obstacles immediately (`StartNextObstacle` -> `OnObstacleCompleted(skipped: false)` in DLL):
        // when a shortcutted obstacle completes and advances to a non-shortcutted obstacle, roll
        // `SkipObstacleChance` on that next obstacle (completing it with `skipped: true`, no chained skip roll),
        // then continue looping in case subsequent obstacles are also shortcutted.
        let mut completed_via_shortcut = false;
        while obs_idx < cache.obstacles.len() && cache.obstacles[obs_idx].shortcut_created {
            if let Some((r_idx, ref item_id, qty)) = current_obstacle_reward
                && r_idx == obs_idx
            {
                let mut final_qty = qty;
                if roll_chance(rng, cache.doubling_chance) {
                    final_qty *= 2;
                    rt.doubling_procs += 1;
                }
                rt.record_byproduct(item_id, final_qty, rng);
                current_obstacle_reward = None;
            }
            if obs_idx + 1 < cache.obstacles.len() {
                let oid = cache.obstacles[obs_idx].obstacle_id.clone();
                emit_agility_obstacle_attempted(&mut rt, course, path, &oid, true, rng);
                obs_idx += 1;
                if obs_idx < cache.obstacles.len() && !cache.obstacles[obs_idx].shortcut_created {
                    let skip_chance = cache.obstacles[obs_idx].skip_obstacle_chance;
                    if roll_chance(rng, skip_chance) {
                        // Recursive `OnObstacleCompleted(skipped: true)` — no chained skip roll
                        if let Some((r_idx, ref item_id, qty)) = current_obstacle_reward
                            && r_idx == obs_idx
                        {
                            let mut final_qty = qty;
                            if roll_chance(rng, cache.doubling_chance) {
                                final_qty *= 2;
                                rt.doubling_procs += 1;
                            }
                            rt.record_byproduct(item_id, final_qty, rng);
                            current_obstacle_reward = None;
                        }
                        if obs_idx + 1 < cache.obstacles.len() {
                            let skip_oid = cache.obstacles[obs_idx].obstacle_id.clone();
                            emit_agility_obstacle_attempted(
                                &mut rt, course, path, &skip_oid, true, rng,
                            );
                            obs_idx += 1;
                        } else {
                            completed_via_shortcut = true;
                            break;
                        }
                    }
                }
            } else {
                completed_via_shortcut = true;
                break;
            }
        }

        if completed_via_shortcut {
            // Guard against 0-tick infinite loop if every obstacle on a course has a shortcut
            if course_ticks == 0 {
                if !rt.advance_ticks(1) {
                    break;
                }
                course_ticks += 1;
            }
            complete_agility_path(
                &mut rt,
                course,
                path,
                &cache,
                &timed_rewards,
                &tech_xp_map,
                course_ticks,
                &mut current_obstacle_reward,
                rng,
            );
            need_start_course = true;
            continue;
        }

        last_obs_idx = obs_idx;
        let step_ticks = cache.obstacles[obs_idx].interval_ticks;
        if !rt.advance_ticks(step_ticks) {
            break;
        }
        course_ticks += step_ticks;
        rt.sub_actions_performed += 1;

        let success_chance = obstacle_success_chance(&rt, &cache.obstacles[obs_idx]);
        if roll_chance(rng, success_chance) {
            // Match `ActiveAgilityCoursePath.OnObstacleCompleted(skipped: false)`:
            // Collect obstacle reward; fire `AgilityObstacleAttempted` ONLY when
            // `obs_idx < obstacles.len() - 1` (final obstacle calls `OnPathCompletion` instead).
            if let Some((r_idx, ref item_id, qty)) = current_obstacle_reward
                && r_idx == obs_idx
            {
                let mut final_qty = qty;
                if roll_chance(rng, cache.doubling_chance) {
                    final_qty *= 2;
                    rt.doubling_procs += 1;
                }
                rt.record_byproduct(item_id, final_qty, rng);
                current_obstacle_reward = None;
            }

            if obs_idx + 1 < cache.obstacles.len() {
                let oid = cache.obstacles[obs_idx].obstacle_id.clone();
                emit_agility_obstacle_attempted(&mut rt, course, path, &oid, true, rng);
                obs_idx += 1;
                if !cache.obstacles[obs_idx].shortcut_created {
                    let skip_chance = cache.obstacles[obs_idx].skip_obstacle_chance;
                    if roll_chance(rng, skip_chance) {
                        // Recursive `OnObstacleCompleted(skipped: true)`
                        if let Some((r_idx, ref item_id, qty)) = current_obstacle_reward
                            && r_idx == obs_idx
                        {
                            let mut final_qty = qty;
                            if roll_chance(rng, cache.doubling_chance) {
                                final_qty *= 2;
                                rt.doubling_procs += 1;
                            }
                            rt.record_byproduct(item_id, final_qty, rng);
                            current_obstacle_reward = None;
                        }
                        if obs_idx + 1 < cache.obstacles.len() {
                            let skip_oid = cache.obstacles[obs_idx].obstacle_id.clone();
                            emit_agility_obstacle_attempted(
                                &mut rt, course, path, &skip_oid, true, rng,
                            );
                            obs_idx += 1;
                        } else {
                            obs_idx = cache.obstacles.len();
                        }
                    }
                }
            } else {
                obs_idx = cache.obstacles.len();
            }

            if obs_idx >= cache.obstacles.len() {
                complete_agility_path(
                    &mut rt,
                    course,
                    path,
                    &cache,
                    &timed_rewards,
                    &tech_xp_map,
                    course_ticks,
                    &mut current_obstacle_reward,
                    rng,
                );
                need_start_course = true;
            }
        } else {
            // Obstacle failed (`ActiveAgilityCoursePath.OnObstacleFailed`)
            rt.failures += 1;
            let obs_c = &cache.obstacles[obs_idx];
            if obs_c.keep_reward_on_fail <= 0.0 {
                current_obstacle_reward = None;
            }
            let mut died_and_stop = false;
            if !roll_chance(rng, obs_c.avoid_damage_chance) {
                let dmg = next_inclusive_i64(rng, 1, obs_c.max_damage) as f64;
                let died = rt.apply_player_damage(dmg, &obs_c.stats, rng);
                if died && cfg.stop_on_death {
                    rt.stop_reason = Some(StopReason::PlayerDied);
                    died_and_stop = true;
                }
            }
            let repeat_failed = !died_and_stop && roll_chance(rng, obs_c.repeat_failed_chance);
            let fail_oid = obs_c.obstacle_id.clone();
            emit_agility_obstacle_attempted(&mut rt, course, path, &fail_oid, false, rng);

            if died_and_stop {
                break;
            }

            if !repeat_failed {
                need_start_course = true;
            }
        }
    }

    if rt.is_stats_dirty() {
        cache = build_agility_cache(&rt, course, path, &obstacles);
    }
    let final_stats = cache
        .obstacles
        .get(last_obs_idx)
        .map(|o| o.stats.clone())
        .unwrap_or_else(|| rt.aggregate(&rt.base_modifier_context()));
    rt.finish(final_stats)
}

#[allow(clippy::too_many_arguments)]
fn complete_agility_path(
    rt: &mut SimRuntime<'_>,
    course: &mi2_data::AgilityCourse,
    path: &mi2_data::AgilityCoursePath,
    cache: &AgilityCache,
    timed_rewards: &[mi2_data::TimedCompletionReward],
    tech_xp_map: &BTreeMap<String, f64>,
    course_ticks: u64,
    current_obstacle_reward: &mut Option<(usize, String, u64)>,
    rng: &mut Xoshiro256PlusPlus,
) {
    rt.actions_completed += 1;
    rt.successful_actions += 1;

    *current_obstacle_reward = roll_new_obstacle_reward(cache, rng);

    for (item_id, qty) in &cache.item_rewards {
        rt.record_primary_item(item_id, *qty, rng);
    }
    for (curr_id, qty) in &cache.currency_rewards {
        rt.record_currency_gained(curr_id, *qty, rng);
    }

    // Fastest qualifying timed completion reward bracket (`docs/formula-spec.md` §6.2)
    let elapsed_course_ms = ticks_to_ms(course_ticks);
    for tier in timed_rewards {
        if elapsed_course_ms > tier.time_in_ms {
            continue;
        }
        if roll_chance(rng, tier.chance) {
            for item in &tier.items {
                rt.record_byproduct(&item.item_id, item.quantity.max(1) as u64, rng);
            }
        }
        break;
    }

    rt.add_skill_xp("MelvorBase:Agility", cache.xp_per_course, rng);
    for (tid, &xp) in tech_xp_map {
        add_agility_technique_xp(rt, tid, xp, cache);
    }
    rt.emit_trigger(
        &TriggerEvent {
            kind: "MelvorBase:AgilityCourseCompleted",
            course_id: Some(&course.id),
            path_id: Some(&path.id),
            location_id: Some(&course.location),
            ..Default::default()
        },
        rng,
    );
}
