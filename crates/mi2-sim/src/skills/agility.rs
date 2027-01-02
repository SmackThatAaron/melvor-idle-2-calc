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

// Conditional on completing the course. A restart discards the attempt's timer,
// while a repeated failure adds another full interval. Track skipped arrivals
// separately because they suppress the next skip roll, even on a shortcut.
fn timed_yield(
    rt: &SimRuntime<'_>,
    cache: &AgilityCache,
    tiers: &[mi2_data::TimedCompletionReward],
    item: &str,
) -> Option<(f64, f64)> {
    let limit = tiers.last()?.time_in_ms;
    let mut arrivals = BTreeMap::from([((0u64, false), 1.0)]);
    let mut mass = [1.0, 0.0];
    let mut elapsed = 0.0;
    let mut budget = 16384usize;
    for (index, obs) in cache.obstacles.iter().enumerate() {
        let success = obstacle_success_chance(rt, obs);
        let repeat = (1.0 - success) * obs.repeat_failed_chance.clamp(0.0, 1.0);
        if repeat >= 1.0 {
            return None;
        }
        let ticks = if obs.shortcut_created {
            0
        } else {
            obs.interval_ticks
        };
        let skip = cache
            .obstacles
            .get(index + 1)
            .map_or(0.0, |next| next.skip_obstacle_chance.clamp(0.0, 1.0));
        elapsed += mass[0] * ticks as f64 / (1.0 - repeat);
        let passed = mass[0] * success / (1.0 - repeat);
        mass = [mass[1] + passed * (1.0 - skip), passed * skip];

        let mut next = BTreeMap::new();
        for ((mut time, skipped), mut probability) in arrivals {
            if skipped {
                *next.entry((time, false)).or_default() += probability;
                continue;
            }
            loop {
                time = time.checked_add(ticks)?;
                if ticks_to_ms(time) > limit {
                    break;
                }
                // A very large distribution is inconclusive, never proof of impossibility.
                budget = budget.checked_sub(1)?;
                for (flag, weight) in [(false, 1.0 - skip), (true, skip)] {
                    if weight > 0.0 {
                        *next.entry((time, flag)).or_default() += probability * success * weight;
                    }
                }
                if repeat == 0.0 {
                    break;
                }
                probability *= repeat;
            }
        }
        arrivals = next;
    }
    if mass[0] <= 0.0 {
        return None;
    }
    let mut yield_sum = 0.0;
    for ((ticks, _), probability) in arrivals {
        if let Some(tier) = tiers
            .iter()
            .find(|t| ticks_to_ms(ticks.max(1)) <= t.time_in_ms)
        {
            for reward in tier
                .items
                .iter()
                .filter(|r| r.item_id == item && tier.chance > 0.0)
            {
                let contribution =
                    probability * tier.chance.min(1.0) * reward.quantity.max(1) as f64;
                if contribution == 0.0 {
                    return None;
                }
                yield_sum += contribution;
            }
        }
    }
    Some((yield_sum / mass[0], (elapsed / mass[0]).max(1.0)))
}

fn timed_only(
    course: &mi2_data::AgilityCourse,
    path: &mi2_data::AgilityCoursePath,
    item: &str,
) -> bool {
    course
        .timed_completion_rewards
        .iter()
        .any(|t| t.items.iter().any(|r| r.item_id == item))
        && !course
            .completion_rewards
            .as_ref()
            .is_some_and(|r| r.items.iter().any(|i| i.item_id == item))
        && !path
            .random_obstacle_products
            .iter()
            .any(|r| r.item_id == item)
}

fn timing_can_change(
    rt: &SimRuntime<'_>,
    course: &mi2_data::AgilityCourse,
    cache: &AgilityCache,
) -> bool {
    rt.active_astrology_bonus_event.is_some()
        || rt.active_rare_bonus_event.is_some()
        || rt.has_finite_consumers()
        || (rt.cfg.progression_mode == ProgressionMode::Dynamic
            && course.gives_technique_xp
            && cache
                .obstacles
                .iter()
                .filter_map(|o| o.technique_id.as_ref())
                .any(|id| {
                    let level = rt.working_profile.agility_technique_level(id);
                    rt.catalog.agility_techniques.get(id).is_some_and(|tech| {
                        level < tech.level_cap
                            && !tech.difficulty_met_bonuses.is_empty()
                            && cache.obstacles.iter().any(|o| {
                                f64::from(level) < o.effective_difficulty
                                    && o.effective_difficulty <= f64::from(tech.level_cap)
                            })
                    })
                }))
}

/// Returns `true` when every non-shortcut obstacle on `path_id` has 100% success chance,
/// so a single 1-lap trial cannot suffer an obstacle-failure restart spike.
pub(crate) fn is_path_failure_free(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    course_id: &str,
    path_id: &str,
) -> bool {
    let Some(course) = catalog.agility_courses.get(course_id) else {
        return true;
    };
    let Some(path) = catalog
        .agility_course_paths
        .get(path_id)
        .filter(|p| course.paths.contains(&p.id) && !p.obstacles.is_empty())
    else {
        return true;
    };
    let Some(obstacles) = path
        .obstacles
        .iter()
        .map(|id| catalog.agility_obstacles.get(id))
        .collect::<Option<Vec<_>>>()
    else {
        return true;
    };
    let target = SkillActionTarget::Agility {
        course_id: course.id.clone(),
        path_id: path.id.clone(),
    };
    let cfg = SkillSimConfig {
        time_weather: Some(profile.time_weather.clone()),
        ..Default::default()
    };
    let rt = SimRuntime::new(catalog, profile, loadout, &target, &cfg);
    let cache = build_agility_cache(&rt, course, path, &obstacles);
    cache
        .obstacles
        .iter()
        .all(|obs| obs.shortcut_created || obstacle_success_chance(&rt, obs) >= 1.0 - 1e-12)
}

/// Expected items and ticks per completion. None leaves non-timed or changing
/// sources to the ordinary probe. Only a proven zero rules out a source.
/// Returns `(timed_completion_yields_per_lap, obstacle_survival_factors)` for Mastery analytical rates.
pub(crate) fn expected_mastery_rewards(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    course: &mi2_data::AgilityCourse,
    path: &mi2_data::AgilityCoursePath,
) -> (BTreeMap<String, Option<f64>>, Vec<f64>) {
    let mut timed = BTreeMap::new();
    let Some(obstacles) = path
        .obstacles
        .iter()
        .map(|id| catalog.agility_obstacles.get(id))
        .collect::<Option<Vec<_>>>()
    else {
        return (timed, vec![1.0; path.obstacles.len()]);
    };
    let target = SkillActionTarget::Agility {
        course_id: course.id.clone(),
        path_id: path.id.clone(),
    };
    let cfg = SkillSimConfig {
        time_weather: Some(profile.time_weather.clone()),
        ..Default::default()
    };
    let rt = SimRuntime::new(catalog, profile, loadout, &target, &cfg);
    let cache = build_agility_cache(&rt, course, path, &obstacles);
    if !course.timed_completion_rewards.is_empty() {
        let mut tiers = course.timed_completion_rewards.clone();
        tiers.sort_by(|a, b| a.time_in_ms.total_cmp(&b.time_in_ms));
        let mut item_ids: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for tier in &tiers {
            for item in &tier.items {
                item_ids.insert(item.item_id.clone());
            }
        }
        for id in item_ids {
            timed.insert(
                id.clone(),
                timed_yield(&rt, &cache, &tiers, &id).map(|(y, _)| y),
            );
        }
    }
    let mut survive = Vec::with_capacity(cache.obstacles.len());
    let mut running = 1.0_f64;
    for obs in &cache.obstacles {
        let s = obstacle_success_chance(&rt, obs).clamp(0.0, 1.0);
        if obs.keep_reward_on_fail <= 0.0 {
            running *= s;
        }
        survive.push(running);
    }
    (timed, survive)
}

pub(crate) fn timed_path_estimate(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    course: &mi2_data::AgilityCourse,
    path_id: &str,
    item: &str,
    preview: bool,
) -> Option<(f64, f64)> {
    let impossible = Some((0.0, f64::INFINITY));
    let Some(path) = catalog
        .agility_course_paths
        .get(path_id)
        .filter(|p| course.paths.contains(&p.id) && !p.obstacles.is_empty())
    else {
        return impossible;
    };
    if !timed_only(course, path, item) {
        return None;
    }
    let Some(obstacles) = path
        .obstacles
        .iter()
        .map(|id| catalog.agility_obstacles.get(id))
        .collect::<Option<Vec<_>>>()
    else {
        return impossible;
    };
    let target = SkillActionTarget::Agility {
        course_id: course.id.clone(),
        path_id: path.id.clone(),
    };
    let cfg = SkillSimConfig {
        ignore_unlock_requirements: preview,
        time_weather: Some(profile.time_weather.clone()),
        ..Default::default()
    };
    let mut rt = SimRuntime::new(catalog, profile, loadout, &target, &cfg);
    let mut tiers = course.timed_completion_rewards.clone();
    tiers.sort_by(|a, b| a.time_in_ms.total_cmp(&b.time_in_ms));
    let mut cache = build_agility_cache(&rt, course, path, &obstacles);
    let estimate = timed_yield(&rt, &cache, &tiers, item)?;
    if estimate.0 > 0.0 {
        return Some(estimate);
    }
    // The chain also runs dynamic trials. Check intermediate level unlocks,
    // including slots and guild bonuses, before rejecting the entire source.
    loop {
        if timing_can_change(&rt, course, &cache) {
            return None;
        }
        let level = rt.working_profile.skill_level(&rt.skill_id);
        if level >= cfg.skill_level_cap || cache.xp_per_course <= 0.0 {
            return impossible;
        }
        rt.working_profile
            .to_mut()
            .set_skill_level(&rt.skill_id, level + 1);
        cache = build_agility_cache(&rt, course, path, &obstacles);
        if timed_yield(&rt, &cache, &tiers, item)?.0 > 0.0 {
            return None;
        }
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
            break;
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
        .to_mut()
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
    if rt.has_triggers() {
        // Per DLL `AgilityObstacleAttemptedEventArgs`: `isSubAction: true`, so
        // `GlobalActionPerformed` triggers requiring `IsSubAction: false` (e.g. Aurora) do not fire.
        rt.emit_trigger(
            &TriggerEvent {
                kind: "MelvorBase:AgilityObstacleAttempted",
                global_action_sub: Some(true),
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
    shared: Option<&super::SharedInitialCache>,
) -> SkillTrialOutcome {
    let mut rt = SimRuntime::with_initial(catalog, profile, loadout, target, cfg, shared);
    let Some(course) = catalog.agility_courses.get(course_id) else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };
    let Some(path) = catalog
        .agility_course_paths
        .get(path_id)
        .filter(|_| course.paths.iter().any(|allowed| allowed == path_id))
    else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };
    let effective_reqs = catalog.effective_agility_course_requirements(course);
    if !rt.entry_unlocked_slice(&effective_reqs) {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    }
    let mut access = rt.track_required_access(&[&effective_reqs]);

    if let crate::skills::StopCondition::AgilityTechnique {
        technique_id,
        level,
    } = &cfg.stop_condition
    {
        let max_tech_lvl = catalog
            .agility_techniques
            .get(technique_id)
            .map_or(50, |t| t.level_cap.max(1));
        if !(1..=max_tech_lvl).contains(level) {
            rt.stop_reason = Some(StopReason::InvalidTarget);
            let stats = rt.aggregate(&rt.base_modifier_context());
            return rt.finish(stats);
        }
    }

    let Some(obstacles) = path
        .obstacles
        .iter()
        .map(|oid| catalog.agility_obstacles.get(oid))
        .collect::<Option<Vec<_>>>()
        .filter(|obstacles| !obstacles.is_empty())
    else {
        rt.stop_reason = Some(StopReason::InvalidTarget);
        let stats = rt.aggregate(&rt.base_modifier_context());
        return rt.finish(stats);
    };

    // Ensure every technique referenced on this path exists in working_profile
    let mut path_techniques: Vec<String> = Vec::new();
    for obs in &obstacles {
        if let Some(tid) = &obs.technique {
            if !rt.working_profile.agility_techniques.contains_key(tid) {
                rt.working_profile
                    .to_mut()
                    .agility_techniques
                    .insert(tid.clone(), AgilityTechniqueProgress { level: 1, xp: 0.0 });
            }
            if !path_techniques.contains(tid) {
                path_techniques.push(tid.clone());
            }
        }
    }
    let primary_technique = compute_primary_technique(&obstacles);

    let (entry_item_costs, entry_currency_costs) = course
        .entry_cost
        .as_ref()
        .map(|cost| SimRuntime::compute_modified_costs(cost, 0.0))
        .unwrap_or_default();

    let mut timed_rewards = course.timed_completion_rewards.clone();
    timed_rewards.sort_by(|a, b| a.time_in_ms.total_cmp(&b.time_in_ms));

    rt.init_auto_eat();
    let mut cache = match shared {
        Some(s) => s.get_or_init(|| build_agility_cache(&rt, course, path, &obstacles)),
        None => std::sync::Arc::new(build_agility_cache(&rt, course, path, &obstacles)),
    };
    // Recheck at course boundaries after a temporary speed buff expires.
    let timed_target = match &cfg.stop_condition {
        crate::skills::StopCondition::TargetItemQty { item_id, .. }
            if timed_only(course, path, item_id) =>
        {
            Some(item_id)
        }
        _ => None,
    };
    let mut check_timing = true;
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

    let mut armed_step_ticks: Option<u64> = None;

    'course: while !rt.should_stop_now() {
        if rt.is_stats_dirty() {
            if !access.is_empty() && !rt.entry_unlocked_slice(&effective_reqs) {
                rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                break 'course;
            }
            cache = std::sync::Arc::new(build_agility_cache(&rt, course, path, &obstacles));
            check_timing = true;
            rt.clear_stats_dirty();
        }

        if need_start_course {
            if check_timing
                && let Some(item) = timed_target
                && (cfg.progression_mode == ProgressionMode::FrozenSnapshot
                    || rt.working_profile.skill_level(&rt.skill_id) >= cfg.skill_level_cap
                    || cache.xp_per_course <= 0.0)
                && !timing_can_change(&rt, course, &cache)
                && matches!(
                    timed_yield(&rt, &cache, &timed_rewards, item),
                    Some((0.0, _))
                )
            {
                rt.stop_reason = Some(StopReason::InvalidTarget);
                break;
            }
            check_timing = false;
            if !entry_item_costs.is_empty() || !entry_currency_costs.is_empty() {
                if !rt.can_afford_costs(&entry_item_costs, &entry_currency_costs) {
                    rt.stop_reason = Some(StopReason::IngredientsDepleted);
                    break;
                }
                if roll_chance(rng, cache.entry_cost_preservation_chance) {
                    rt.preservation_procs += 1;
                    rt.record_preserved_costs(&entry_item_costs, &entry_currency_costs);
                } else {
                    rt.pay_costs(&entry_item_costs, &entry_currency_costs);
                }
            }
            obs_idx = 0;
            course_ticks = 0;
            need_start_course = false;
        }

        // Bypass shortcutted obstacles immediately (`StartNextObstacle` -> `OnObstacleCompleted(skipped: false)` in DLL):
        // After a successful obstacle, roll the next obstacle's skip chance before
        // testing its shortcut. A skip cannot roll another skip for the one after it.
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
                access.snapshot_before(&rt);
                emit_agility_obstacle_attempted(&mut rt, course, path, &oid, true, rng);
                access.record_after(&mut rt);
                if rt.is_stats_dirty() {
                    if !access.is_empty() && !rt.entry_unlocked_slice(&effective_reqs) {
                        rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                        break 'course;
                    }
                    cache = std::sync::Arc::new(build_agility_cache(&rt, course, path, &obstacles));
                    check_timing = true;
                    rt.clear_stats_dirty();
                }
                obs_idx += 1;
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
                        access.snapshot_before(&rt);
                        emit_agility_obstacle_attempted(
                            &mut rt, course, path, &skip_oid, true, rng,
                        );
                        access.record_after(&mut rt);
                        if rt.is_stats_dirty() {
                            if !access.is_empty() && !rt.entry_unlocked_slice(&effective_reqs) {
                                rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                                break 'course;
                            }
                            cache = std::sync::Arc::new(build_agility_cache(
                                &rt, course, path, &obstacles,
                            ));
                            check_timing = true;
                            rt.clear_stats_dirty();
                        }
                        obs_idx += 1;
                    } else {
                        completed_via_shortcut = true;
                        break;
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
            access.snapshot_before(&rt);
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
            access.record_after(&mut rt);
            need_start_course = true;
            continue;
        }

        last_obs_idx = obs_idx;
        let step_ticks = armed_step_ticks
            .take()
            .unwrap_or(cache.obstacles[obs_idx].interval_ticks);
        if !rt.advance_ticks_for_action(step_ticks) {
            break;
        }
        // If a timer-based rare bonus event (e.g. `AgilityAurora`) expired strictly BEFORE
        // the completion tick, rebuild `cache` immediately so completion XP, doubling, and
        // success rolls reflect post-expiry stats (same-tick expiry is deferred until after
        // `ActionTimerFiredHandler` via `flush_deferred_rare_tick`).
        if rt.is_stats_dirty() {
            cache = std::sync::Arc::new(build_agility_cache(&rt, course, path, &obstacles));
            check_timing = true;
            rt.clear_stats_dirty();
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
                access.snapshot_before(&rt);
                emit_agility_obstacle_attempted(&mut rt, course, path, &oid, true, rng);
                access.record_after(&mut rt);
                if rt.is_stats_dirty() {
                    if !access.is_empty() && !rt.entry_unlocked_slice(&effective_reqs) {
                        rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                        break 'course;
                    }
                    cache = std::sync::Arc::new(build_agility_cache(&rt, course, path, &obstacles));
                    check_timing = true;
                    rt.clear_stats_dirty();
                }
                obs_idx += 1;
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
                        access.snapshot_before(&rt);
                        emit_agility_obstacle_attempted(
                            &mut rt, course, path, &skip_oid, true, rng,
                        );
                        access.record_after(&mut rt);
                        if rt.is_stats_dirty() {
                            if !access.is_empty() && !rt.entry_unlocked_slice(&effective_reqs) {
                                rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                                break 'course;
                            }
                            cache = std::sync::Arc::new(build_agility_cache(
                                &rt, course, path, &obstacles,
                            ));
                            check_timing = true;
                            rt.clear_stats_dirty();
                        }
                        obs_idx += 1;
                    } else {
                        obs_idx = cache.obstacles.len();
                    }
                }
            } else {
                obs_idx = cache.obstacles.len();
            }

            if obs_idx >= cache.obstacles.len() {
                access.snapshot_before(&rt);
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
                access.record_after(&mut rt);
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
            // Per DLL `ActiveAgilityCoursePath.OnObstacleFailed`: emit `AgilityObstacleAttempted`
            // (which may consume and unequip the final potion charge) BEFORE rolling
            // `RepeatFailedObstacleChance`, so depleted potions never retain retry bonuses.
            let fail_oid = obs_c.obstacle_id.clone();
            access.snapshot_before(&rt);
            emit_agility_obstacle_attempted(&mut rt, course, path, &fail_oid, false, rng);
            access.record_after(&mut rt);

            if died_and_stop {
                rt.flush_deferred_rare_tick();
                break;
            }

            if rt.is_stats_dirty() {
                cache = std::sync::Arc::new(build_agility_cache(&rt, course, path, &obstacles));
                check_timing = true;
                rt.clear_stats_dirty();
            }
            let repeat_failed = roll_chance(rng, cache.obstacles[obs_idx].repeat_failed_chance);
            if !repeat_failed {
                need_start_course = true;
            }
        }

        // End of `AgilityActionComponent.ActionTimerFiredHandler`: `StartWithInterval` arms the
        // next obstacle's countdown BEFORE `RareEvents.Tick()` runs on the completion tick.
        if rt.is_stats_dirty() {
            if !access.is_empty() && !rt.entry_unlocked_slice(&effective_reqs) {
                rt.stop_reason = Some(StopReason::RequiredConsumableDepleted);
                rt.flush_deferred_rare_tick();
                break 'course;
            }
            cache = std::sync::Arc::new(build_agility_cache(&rt, course, path, &obstacles));
            check_timing = true;
            rt.clear_stats_dirty();
        }
        let next_armed_obs = if need_start_course {
            cache.obstacles.iter().position(|o| !o.shortcut_created)
        } else {
            cache
                .obstacles
                .iter()
                .enumerate()
                .skip(obs_idx)
                .find(|(_, o)| !o.shortcut_created)
                .map(|(i, _)| i)
        };
        let pre_rare_interval = next_armed_obs.map(|i| cache.obstacles[i].interval_ticks);
        rt.flush_deferred_rare_tick();
        if rt.is_stats_dirty() {
            armed_step_ticks = pre_rare_interval;
        }
    }

    if rt.is_stats_dirty() {
        cache = std::sync::Arc::new(build_agility_cache(&rt, course, path, &obstacles));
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

    rt.add_active_skill_xp(cache.xp_per_course, rng);
    for (tid, &xp) in tech_xp_map {
        add_agility_technique_xp(rt, tid, xp, cache);
    }
    if rt.has_triggers() {
        // Per DLL `AgilityActionComponent.CourseCompletedHandler`: invokes only the local
        // course-completed event (does not publish `EventBus.ActionPerformed`).
        rt.emit_trigger(
            &TriggerEvent {
                kind: "MelvorBase:AgilityCourseCompleted",
                global_action_sub: None,
                course_id: Some(&course.id),
                path_id: Some(&path.id),
                location_id: Some(&course.location),
                ..Default::default()
            },
            rng,
        );
    }
}
