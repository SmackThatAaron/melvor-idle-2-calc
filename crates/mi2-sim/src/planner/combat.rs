//! Whole-block combat supply planning with independent finite-stock validation.

use std::collections::{BTreeMap, BTreeSet};

use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout,
};
use mi2_data::requirements::evaluate_requirements;
use mi2_data::{Enemy, GameCatalog, Item};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::combat::tick::{
    ActiveConsumableMask, build_fight_snapshot, find_enemy_area, summarize_snapshot,
};
use crate::combat::{
    CombatBatch, CombatSimConfig, CombatStopCondition, CombatStopReason, CombatTarget,
    simulate_combat_trial_with_config, simulate_slayer_master_trial_with_config,
    slayer_stop_condition,
};
use crate::optimizer::{equip_item_safely, precompute_owned_combat_presets};
use crate::runner::{SimError, SimJobToken};
use crate::skills::ProgressionMode;

const COMBAT: &str = "MelvorBase:Combat";
const PRAYER_POINTS: &str = "MelvorBase:PrayerPoints";
const AMMO: &str = "MelvorBase:Ammo";
const WEAPON: &str = "MelvorBase:Weapon";
const LARGE_STOCK: u64 = 1_000_000_000_000;
const TARGET_COVERAGE: f64 = 0.95;
const MAX_TRIALS: usize = 256;
const MAX_SETUPS: usize = 12;
const MAX_PRICE_QUOTES: usize = 8;
pub(super) const MAX_DURATION_HOURS: f64 = 720.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CombatBlockRequest {
    pub target: CombatTarget,
    pub duration_hours: Option<f64>,
    pub loadout_override: Option<SkillLoadout>,
    pub trials: usize,
    pub seed: u64,
    pub progression_mode: ProgressionMode,
    pub fighting_slayer_task: bool,
    pub include_owned_alternatives: bool,
}

impl Default for CombatBlockRequest {
    fn default() -> Self {
        Self {
            target: CombatTarget::default(),
            duration_hours: None,
            loadout_override: None,
            trials: 64,
            seed: 0x4D49_325F_424C_4F43,
            progression_mode: ProgressionMode::Dynamic,
            fighting_slayer_task: false,
            include_owned_alternatives: true,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CombatSupplyVector {
    pub items: BTreeMap<String, u64>,
    pub prayer_points: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CombatBlockSample {
    pub trials: usize,
    pub covered: usize,
    pub deaths: usize,
    pub hit_deaths: usize,
    pub food_deaths: usize,
    pub stalled: usize,
    pub depleted: usize,
    pub unavailable: usize,
    pub coverage: f64,
    /// Wilson interval for the share of simulated blocks that completed with supplies.
    pub coverage_low: f64,
    pub coverage_high: f64,
    pub average_elapsed_hours: f64,
    pub average_kills: f64,
    /// Number of whole clears for dungeons and completed tasks for Slayer.
    pub average_clears: f64,
    pub average_xp_by_skill: BTreeMap<String, f64>,
    pub average_items_looted: BTreeMap<String, f64>,
    pub average_currency_looted: BTreeMap<String, f64>,
    pub average_currency_consumed: BTreeMap<String, f64>,
    pub average_items_consumed: BTreeMap<String, f64>,
    pub average_prayer_points: f64,
    pub lethal_hit_warning: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombatBlockCandidate {
    /// Unattended duration this exact order and setup were tested for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_hours: Option<f64>,
    pub label: String,
    pub loadout: SkillLoadout,
    pub mean_stock: CombatSupplyVector,
    pub recommended_stock: CombatSupplyVector,
    pub additional_stock: CombatSupplyVector,
    pub calibration: CombatBlockSample,
    pub validation: CombatBlockSample,
    /// A changed stock vector was checked on a fresh holdout after the first validation.
    pub used_final_holdout: bool,
    pub actionable_reasons: Vec<String>,
    pub feasible: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombatBlockPlan {
    pub duration_hours: f64,
    pub candidates: Vec<CombatBlockCandidate>,
}

pub fn plan_combat_block(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    req: &CombatBlockRequest,
    token: &SimJobToken,
) -> Result<CombatBlockPlan, SimError> {
    plan_combat_block_with_pricing(catalog, profile, req, token, |_, _| None)
}

/// Prices the additional stock for a complete, rounded vector. A caller with acquisition
/// quotes can include craft batches and waits. Unknown prices use the additional units.
pub fn plan_combat_block_with_pricing(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    req: &CombatBlockRequest,
    token: &SimJobToken,
    price: impl Fn(&SkillLoadout, &CombatSupplyVector) -> Option<f64>,
) -> Result<CombatBlockPlan, SimError> {
    plan_until(catalog, profile, req, token, None, 1, price)
}

// A 95% order per fight can fail frequently over a sequence. Split the
// stockout budget across planned fights (union bound, no independence
// assumption). This sizes the initial order; actual finite trials still
// decide eligibility both for the block and for the complete route.
fn order_coverage(blocks: usize) -> f64 {
    1. - (1. - TARGET_COVERAGE) / blocks.max(1) as f64
}

pub(super) fn plan_until(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    req: &CombatBlockRequest,
    token: &SimJobToken,
    goal: Option<(&str, CombatStopCondition, &CombatSupplyVector)>,
    planned_blocks: usize,
    price: impl Fn(&SkillLoadout, &CombatSupplyVector) -> Option<f64>,
) -> Result<CombatBlockPlan, SimError> {
    check_cancel(token)?;
    let order_target = order_coverage(planned_blocks);
    let route_minimum = goal.as_ref().map(|(_, _, stock)| *stock);
    let duration_hours = if goal.is_some() {
        req.duration_hours
            .filter(|h| h.is_finite() && *h > 0.)
            .ok_or_else(|| SimError::InvalidTarget("Missing combat goal forecast".into()))?
    } else {
        block_hours(profile, req.duration_hours)?
    };
    let fights = target_fights(catalog, profile, &req.target)?;
    let cfg = CombatSimConfig {
        // A supply order funds the next window, including a saved partial task.
        // Goal draws are active play and retain the same policy as draw_goal.
        enforce_auto_slayer: goal.is_none() && !profile.afk_schedule.is_continuous(),
        // Calibration and holdouts never credit an account. The explicit
        // MasteryTasks stop still installs its own qualifying counters. The
        // paid draw_goal below observes every guild for the committed step.
        mastery_skill_id: None,
        cancel_token: Some(token.clone()),
        progression_mode: req.progression_mode,
        max_duration_hours: if goal.is_some() {
            guard_hours(duration_hours)
        } else {
            duration_hours + 1.0
        },
        time_weather: Some(profile.time_weather.clone()),
        fighting_slayer_task: req.fighting_slayer_task,
        slayer_master_id: match &req.target {
            CombatTarget::SlayerMaster(id) => Some(id.clone()),
            _ => None,
        },
        stop_on_death: true,
        populate_bracket_cache: false,
        collect_stat_provenance: false,
        ..CombatSimConfig::default()
    };
    let simulation = BlockSim {
        catalog,
        req,
        cfg,
        stop: goal.map_or(
            CombatStopCondition::DurationHours(duration_hours),
            |(_, stop, _)| stop,
        ),
        trials: req.trials.clamp(20, MAX_TRIALS),
        token,
    };
    let base = req
        .loadout_override
        .clone()
        .unwrap_or_else(|| match &req.target {
            CombatTarget::Enemy(id) | CombatTarget::EnemyInArea { enemy_id: id, .. } => {
                profile.loadout_for_enemy(id)
            }
            _ => profile.loadout_for_skill(COMBAT),
        });
    let mut candidates = Vec::new();
    for (label, loadout) in candidate_loadouts(
        catalog,
        profile,
        &base,
        &fights,
        req.include_owned_alternatives,
    ) {
        check_cancel(token)?;
        let mut planned_profile = profile.clone();
        let loadout = finite_loadout(loadout);
        let mut scope = BTreeSet::new();
        collect_stock_scope(catalog, &loadout, &mut scope);
        if matches!(req.target, CombatTarget::SlayerMaster(_)) {
            let enemies: BTreeSet<&str> =
                fights.iter().map(|fight| fight.enemy.id.as_str()).collect();
            planned_profile
                .slayer_preferences
                .enemy_loadouts
                .retain(|id, setup| {
                    if !enemies.contains(id.as_str()) {
                        return false;
                    }
                    *setup = finite_loadout(std::mem::take(setup));
                    collect_stock_scope(catalog, setup, &mut scope);
                    true
                });
        }
        planned_profile
            .skill_loadouts
            .insert(COMBAT.to_string(), loadout.clone());
        let mut calibration_profile = planned_profile.clone();
        let calibration_stock = CombatSupplyVector::calibration(&scope);
        set_stock(&mut calibration_profile, &scope, &calibration_stock);
        let setup = simulation.inspect_setup(&calibration_profile, &loadout, &fights)?;
        let calibration_batch = CombatBatch::new(
            catalog,
            &calibration_profile,
            &loadout,
            &req.target,
            &simulation.cfg,
        );
        let mut calibration_runs = simulation.run(
            &calibration_profile,
            &loadout,
            &setup,
            0,
            calibration_batch.as_ref(),
        )?;
        let mut calibration = summarize_trials(&calibration_runs, &calibration_stock, setup.lethal);
        let demands = full_demands(&calibration_runs, &calibration_stock);
        let mut mean_stock = rounded_mean(&demands).max_union(&setup.reserve);
        let pricing = |stock: &CombatSupplyVector| {
            if calibration.lethal_hit_warning || calibration.deaths > 0 {
                None
            } else {
                price(&loadout, &stock.additional(profile))
            }
        };
        let mut stock = joint_stock(
            &mean_stock,
            &demands,
            simulation.trials,
            order_target,
            profile,
            &pricing,
        );
        if let Some(minimum) = route_minimum {
            // These are order-sizing paths only. Neither the construction
            // draw nor any of its prefix samples counts toward validation.
            stock = stock.max_union(minimum);
            let mut rng = Xoshiro256PlusPlus::seed_from_u64(req.seed);
            let run = simulation.trial_with_start(
                &calibration_profile,
                &loadout,
                &setup,
                &mut rng,
                calibration_batch.as_ref(),
            );
            check_cancel(token)?;
            if run.completed() && !run.lethal {
                stock = stock.max_union(&run.demand());
            }
            // Even a short kill gate (e.g. the Mind Golbins) can have a
            // wide food tail. Reserve a second observed spread before
            // independent finite validation. Charge it to the paid order.
            if matches!(simulation.stop, CombatStopCondition::Kills(_))
                && let Some(food) = loadout.food.as_ref().filter(|f| f.enabled)
            {
                let id = &food.item_id;
                let peak = demands
                    .iter()
                    .filter_map(|d| d.items.get(id))
                    .copied()
                    .max()
                    .unwrap_or(0);
                let average = mean_stock.items.get(id).copied().unwrap_or(0);
                if peak > average {
                    stock.require(id, peak.saturating_add(peak - average));
                }
            }
        }
        set_stock(&mut planned_profile, &scope, &stock);
        let mut validation_runs = simulation.run(&planned_profile, &loadout, &setup, 1, None)?;
        let mut validation = summarize_trials(&validation_runs, &stock, setup.lethal);
        let mut used_final_holdout = false;
        for holdout in [2, 4] {
            if (validation.coverage >= order_target
                && validation.deaths == 0
                && !validation.lethal_hit_warning
                && validation.stalled == 0)
                || (validation.depleted == 0 && validation.stalled == 0)
                || calibration.deaths > 0
                || calibration.lethal_hit_warning
            {
                break;
            }
            let mut wider = stock.clone();
            if holdout == 2 {
                // Finite depletion censors demand. Gather fresh stocked trials before revising the vector.
                calibration_runs.extend(simulation.run(
                    &calibration_profile,
                    &loadout,
                    &setup,
                    3,
                    calibration_batch.as_ref(),
                )?);
                calibration = summarize_trials(&calibration_runs, &calibration_stock, setup.lethal);
                let demands = full_demands(&calibration_runs, &calibration_stock);
                mean_stock = rounded_mean(&demands).max_union(&setup.reserve);
                wider = demands
                    .iter()
                    .fold(wider, |stock, demand| stock.max_union(demand));
            }
            // Finite stock can hide all use after depletion. Recreate
            // those draws with ample stock, then test the revised order
            // on a separate cohort. Never count a replay as a holdout.
            let cohort = if holdout == 2 { 1 } else { 2 };
            let failed_indices: Vec<usize> = validation_runs
                .iter()
                .enumerate()
                .filter_map(|(i, run)| {
                    (run.food_deaths
                        || run.stop == CombatStopReason::CannotAttackDepleted
                        || !stock.covers(&run.demand()))
                    .then_some(i)
                })
                .collect();
            let replays: Result<Vec<_>, SimError> = failed_indices
                .par_iter()
                .map(|&i| {
                    check_cancel(token)?;
                    let mut rng =
                        Xoshiro256PlusPlus::seed_from_u64(trial_seed(req.seed, cohort, i));
                    let full = simulation.trial_with_start(
                        &calibration_profile,
                        &loadout,
                        &setup,
                        &mut rng,
                        calibration_batch.as_ref(),
                    );
                    check_cancel(token)?;
                    Ok((full.completed() && !full.lethal).then(|| full.demand()))
                })
                .collect();
            for demand in replays?.into_iter().flatten() {
                wider = wider.max_union(&demand);
            }
            check_cancel(token)?;
            // A finite run can exhaust the last arrow without recording
            // how many more would have been needed. Reserve part of the
            // observed high-tail spread before checking a fresh holdout.
            // Never widen a fixed cost or reuse the holdout to score it.
            if (validation.stalled > 0 || validation.food_deaths > 0)
                && calibration.stalled == 0
                && calibration.deaths == 0
            {
                wider.expand_variable_demand(&mean_stock, &stock);
            }
            if wider == stock {
                break;
            }
            stock = wider;
            set_stock(&mut planned_profile, &scope, &stock);
            validation_runs = simulation.run(&planned_profile, &loadout, &setup, holdout, None)?;
            validation = summarize_trials(&validation_runs, &stock, setup.lethal);
            used_final_holdout = true;
        }
        let dungeon = matches!(req.target, CombatTarget::Dungeon(_));
        let duration_block = matches!(simulation.stop, CombatStopCondition::DurationHours(_));
        let reached = if duration_block {
            completed_target(&validation, dungeon)
        } else {
            validation.covered > 0
        };
        let feasible = reached
            && validation.coverage >= TARGET_COVERAGE
            && !validation.lethal_hit_warning
            && !calibration.lethal_hit_warning
            && validation.deaths == 0
            && calibration.deaths == 0
            && validation.stalled == 0;
        let additional_stock = stock.additional(profile);
        let actionable_reasons = explain_candidate(
            &calibration,
            &validation,
            &additional_stock,
            duration_hours,
            &setup,
            duration_block.then_some(dungeon),
        );
        candidates.push(CombatBlockCandidate {
            duration_hours: duration_block.then_some(duration_hours),
            label,
            loadout,
            mean_stock,
            recommended_stock: stock,
            additional_stock,
            calibration,
            validation,
            used_final_holdout,
            actionable_reasons,
            feasible,
        });
    }
    Ok(CombatBlockPlan {
        duration_hours,
        candidates,
    })
}

fn guard_hours(hours: f64) -> f64 {
    (hours * 12.).clamp(8., 10_000.)
}

struct GoalRun<'a> {
    req: &'a CombatBlockRequest,
    loadout: &'a SkillLoadout,
    skill: &'a str,
    stop: CombatStopCondition,
}

fn draw_goal(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    token: &SimJobToken,
    goal: GoalRun<'_>,
    stock: Option<&CombatSupplyVector>,
) -> Result<(BlockTrial, Setup), SimError> {
    let GoalRun {
        req,
        loadout,
        skill,
        stop,
    } = goal;
    check_cancel(token)?;
    let mut funded = profile.clone();
    let mut scope = BTreeSet::new();
    collect_stock_scope(catalog, loadout, &mut scope);
    funded.skill_loadouts.insert(COMBAT.into(), loadout.clone());
    let slayer = matches!(req.target, CombatTarget::SlayerMaster(_));
    let fights = target_fights(catalog, profile, &req.target)?;
    if slayer {
        for (id, setup) in &mut funded.slayer_preferences.enemy_loadouts {
            if fights.iter().any(|f| f.enemy.id == *id) {
                *setup = finite_loadout(std::mem::take(setup));
                collect_stock_scope(catalog, setup, &mut scope);
            }
        }
    }
    // Inspect the intended kit before limiting the replay to its actual
    // order. A missing stack must not silently disable an enemy override.
    set_stock(
        &mut funded,
        &scope,
        &CombatSupplyVector::calibration(&scope),
    );
    let cfg = CombatSimConfig {
        mastery_skill_id: Some(skill.into()),
        observe_all_combat_guilds: stock.is_some(),
        cancel_token: Some(token.clone()),
        progression_mode: req.progression_mode,
        stop_on_death: true,
        max_duration_hours: guard_hours(req.duration_hours.unwrap_or(1.)),
        time_weather: Some(profile.time_weather.clone()),
        populate_bracket_cache: false,
        slayer_master_id: match &req.target {
            CombatTarget::SlayerMaster(id) => Some(id.clone()),
            _ => None,
        },
        collect_stat_provenance: false,
        ..Default::default()
    };
    let sim = BlockSim {
        catalog,
        req,
        cfg,
        stop,
        trials: 1,
        token,
    };
    let setup = sim.inspect_setup(&funded, loadout, &fights)?;
    if let Some(stock) = stock {
        set_stock(&mut funded, &scope, stock);
    }
    let trial = sim.trial(
        &funded,
        loadout,
        &setup,
        &mut Xoshiro256PlusPlus::seed_from_u64(req.seed),
    );
    check_cancel(token)?;
    Ok((trial, setup))
}

/// Measure the full cost from a possible prefix. No simulated proceeds
/// reach a player ledger here. The finite order is replayed separately.
pub(super) fn goal_demand(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    req: &CombatBlockRequest,
    token: &SimJobToken,
    checked: &CombatBlockCandidate,
    skill: &str,
    stop: CombatStopCondition,
) -> Result<CombatSupplyVector, SimError> {
    let (trial, setup) = draw_goal(
        catalog,
        profile,
        token,
        GoalRun {
            req,
            loadout: &checked.loadout,
            skill,
            stop,
        },
        None,
    )?;
    if trial.deaths || trial.lethal || setup.lethal {
        return Err(SimError::UnsafeRoute(format!(
            "{} was unsafe even with full supplies. Check hit protection and combat style.",
            checked.label
        )));
    }
    if !trial.completed() {
        return Err(super::invalid(format!(
            "{} did not finish with full supplies",
            checked.label
        )));
    }
    Ok(trial.demand())
}

pub(super) struct ReplayedFight {
    pub step: super::TimedStep,
    pub mastery: BTreeMap<String, u64>,
    pub completions: Vec<crate::combat::CombatCompletion>,
}

/// Re-run the actual funded setup to the remaining goal. Per-seed receipts
/// must come from one fight stream, including the drops that caused the stop.
pub(super) fn replay_goal(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    req: &CombatBlockRequest,
    token: &SimJobToken,
    checked: &CombatBlockCandidate,
    skill: &str,
    stop: CombatStopCondition,
) -> Result<ReplayedFight, SimError> {
    let loadout = &checked.loadout;
    let stock = &checked.recommended_stock;
    if stock.additional(profile).units() > 0 {
        return Err(super::invalid("Combat supplies unavailable after prep"));
    }
    let (mut trial, setup) = draw_goal(
        catalog,
        profile,
        token,
        GoalRun {
            req,
            loadout,
            skill,
            stop,
        },
        Some(stock),
    )?;
    let demand = trial.demand();
    // Every death still disqualifies the route. Do not imply that a hit
    // bypassed protection when a finite order ran out of food.
    if trial.food_deaths && !trial.hit_deaths && !setup.lethal {
        return Err(SimError::UnsafeRoute(format!(
            "{} ran out of food and died. Bring additional food or use a stronger healing item.",
            checked.label
        )));
    }
    if trial.deaths || trial.lethal || setup.lethal {
        let why = if setup.lethal || trial.lethal || trial.hit_deaths {
            "exposed a lethal hit. Check protection, the Auto-Eat threshold and combat style."
        } else {
            "caused a death. Check equipment, food and enemy effects."
        };
        return Err(SimError::UnsafeRoute(format!("{} {why}", checked.label)));
    }
    if !stock.covers(&demand) {
        let mut missing = Vec::new();
        for (id, &needed) in &demand.items {
            let held = stock.items.get(id).copied().unwrap_or(0);
            if needed > held {
                let name = catalog
                    .items
                    .get(id)
                    .map_or(id.as_str(), |item| &item.display_name);
                missing.push(format!("{name} (prepared {held}, need at least {needed})"));
            }
        }
        if demand.prayer_points > stock.prayer_points {
            missing.push(format!(
                "Prayer Points (prepared {}, need at least {})",
                stock.prayer_points, demand.prayer_points
            ));
        }
        return Err(super::invalid(format!(
            "{} ran short of {}",
            checked.label,
            missing.join(", ")
        )));
    }
    if !trial.completed() {
        return Err(super::invalid(format!(
            "{} stopped short of the target ({:?})",
            checked.label, trial.stop
        )));
    }
    if trial.consumed.prayer_points > 0 {
        trial
            .currency_consumed
            .insert(PRAYER_POINTS.into(), trial.consumed.prayer_points);
    }
    let step = super::TimedStep {
        activity_id: super::target_key(&super::ChainTarget::Combat(req.target.clone())).into(),
        label: checked.label.clone(),
        skill_id: COMBAT.into(),
        active_hours: trial.elapsed,
        actions: trial.kills,
        sub_actions: trial.attacks,
        inputs: trial.consumed.items,
        outputs: trial.items,
        currencies_gained: trial.currency,
        currencies_spent: trial.currency_consumed,
        xp_by_skill: trial.xp,
        setup_key: serde_json::to_string(loadout).unwrap_or_default(),
        complete: true,
        ..Default::default()
    };
    Ok(ReplayedFight {
        step,
        mastery: trial.mastery,
        completions: trial.completions,
    })
}

fn check_cancel(token: &SimJobToken) -> Result<(), SimError> {
    if token.is_cancelled() {
        Err(SimError::Cancelled)
    } else {
        Ok(())
    }
}

pub(super) fn block_hours(
    profile: &PlayerProfile,
    requested: Option<f64>,
) -> Result<f64, SimError> {
    let schedule = &profile.afk_schedule;
    let hours = if let Some(hours) = requested {
        hours
    } else {
        let block = match schedule {
            AfkSchedule::Continuous => 1.0,
            AfkSchedule::SingleWindow { hours, .. } => *hours,
            AfkSchedule::Repeating(blocks) => blocks.first().copied().unwrap_or(1.0),
        };
        crate::schedule::effective_offline_cap_hours(schedule, profile)
            .map_or(block, |cap| block.min(cap))
    };
    if !hours.is_finite() || hours <= 0.0 || hours > MAX_DURATION_HOURS {
        return Err(SimError::InvalidSchedule(format!(
            "Combat windows require positive hours up to {MAX_DURATION_HOURS}"
        )));
    }
    Ok(hours)
}

#[derive(Clone, Copy)]
struct Fight<'a> {
    enemy: &'a Enemy,
    area: Option<&'a str>,
    is_dungeon: bool,
}

fn target_fights<'a>(
    catalog: &'a GameCatalog,
    profile: &PlayerProfile,
    target: &'a CombatTarget,
) -> Result<Vec<Fight<'a>>, SimError> {
    let enemy_in_area = |enemy_id: &'a str, area: Option<&'a str>| {
        let enemy = catalog
            .enemies
            .get(enemy_id)
            .ok_or_else(|| SimError::InvalidTarget(format!("Unknown enemy {enemy_id}")))?;
        if !evaluate_requirements(
            &catalog.effective_enemy_requirements(enemy),
            profile,
            catalog,
        )
        .is_unlocked()
        {
            return Err(SimError::InvalidTarget(format!(
                "Requirements for {} are unmet",
                enemy.display_name
            )));
        }
        let is_dungeon = area.is_some_and(|id| catalog.dungeons.contains_key(id));
        if is_dungeon {
            if let Some(dungeon) = area.and_then(|id| catalog.dungeons.get(id))
                && !evaluate_requirements(
                    &catalog.effective_dungeon_requirements(dungeon),
                    profile,
                    catalog,
                )
                .is_unlocked()
            {
                return Err(SimError::InvalidTarget(format!(
                    "Requirements for {} are unmet",
                    dungeon.display_name
                )));
            }
        } else if let Some(area) = area.and_then(|id| catalog.combat_areas.get(id))
            && !evaluate_requirements(
                &catalog.effective_combat_area_requirements(area),
                profile,
                catalog,
            )
            .is_unlocked()
        {
            return Err(SimError::InvalidTarget(format!(
                "Requirements for {} are unmet",
                area.display_name
            )));
        }
        Ok(vec![Fight {
            enemy,
            area,
            is_dungeon,
        }])
    };
    match target {
        CombatTarget::Enemy(enemy) => enemy_in_area(enemy, find_enemy_area(catalog, enemy)),
        CombatTarget::EnemyInArea { enemy_id, area_id } => {
            if !catalog.combat_areas.contains_key(area_id)
                && !catalog.dungeons.contains_key(area_id)
            {
                return Err(SimError::InvalidTarget(format!(
                    "Unknown combat area {area_id}"
                )));
            }
            enemy_in_area(enemy_id, Some(area_id))
        }
        CombatTarget::Dungeon(id) => {
            let dungeon = catalog
                .dungeons
                .get(id)
                .ok_or_else(|| SimError::InvalidTarget(format!("Unknown dungeon {id}")))?;
            if !evaluate_requirements(
                &catalog.effective_dungeon_requirements(dungeon),
                profile,
                catalog,
            )
            .is_unlocked()
            {
                return Err(SimError::InvalidTarget(format!(
                    "Requirements for {} are unmet",
                    dungeon.display_name
                )));
            }
            let enemies = dungeon
                .waves
                .iter()
                .filter(|w| w.count > 0)
                .flat_map(|w| &w.enemies)
                .map(|e| e.enemy_id.as_str())
                .collect::<BTreeSet<_>>();
            Ok(enemies
                .into_iter()
                .filter_map(|enemy| catalog.enemies.get(enemy))
                .map(|enemy| Fight {
                    enemy,
                    area: Some(id),
                    is_dungeon: true,
                })
                .collect())
        }
        CombatTarget::SlayerMaster(id) => {
            let master = catalog
                .slayer_masters
                .get(id)
                .ok_or_else(|| SimError::InvalidTarget(format!("Unknown Slayer master {id}")))?;
            if !evaluate_requirements(
                &catalog.effective_slayer_master_requirements(master),
                profile,
                catalog,
            )
            .is_unlocked()
            {
                return Err(SimError::InvalidTarget(format!(
                    "Requirements for {} are unmet",
                    master.display_name
                )));
            }
            Ok(master
                .areas
                .iter()
                .filter_map(|id| catalog.combat_areas.get(id))
                .flat_map(|area| {
                    area.enemies
                        .iter()
                        .filter_map(|id| catalog.enemies.get(id))
                        .map(|enemy| Fight {
                            enemy,
                            area: Some(&area.id),
                            is_dungeon: false,
                        })
                })
                .collect())
        }
    }
}

fn finite_loadout(mut loadout: SkillLoadout) -> SkillLoadout {
    for slot in [&mut loadout.food, &mut loadout.ammo, &mut loadout.potion]
        .into_iter()
        .flatten()
        .chain(loadout.extra_consumables.values_mut())
    {
        slot.depletion_mode = DepletionMode::Deplete;
        slot.quantity_override = None;
    }
    loadout.rune_depletion_mode = DepletionMode::Deplete;
    loadout.prayer_depletion_mode = DepletionMode::Deplete;
    loadout
}

fn collect_stock_scope(catalog: &GameCatalog, loadout: &SkillLoadout, ids: &mut BTreeSet<String>) {
    for slot in [&loadout.food, &loadout.ammo, &loadout.potion]
        .into_iter()
        .flatten()
        .chain(loadout.extra_consumables.values())
        .filter(|slot| slot.enabled)
    {
        ids.insert(slot.item_id.clone());
    }
    if let Some(id) = loadout.equipment.get(AMMO) {
        ids.insert(id.clone());
    }
    // Thrown weapons supply their own ammunition without an Ammo slot or trigger.
    for id in loadout.equipment.values().chain(loadout.toolbelt.values()) {
        if let Some(item) = catalog.items.get(id)
            && (item
                .capabilities
                .equipment
                .as_ref()
                .is_some_and(|cap| cap.ammo_type.is_some() || !cap.consumes_on.is_empty())
                || item
                    .capabilities
                    .toolbelt
                    .as_ref()
                    .is_some_and(|cap| !cap.consumes_on.is_empty()))
        {
            ids.insert(id.clone());
        }
    }
    // The engine may select a compatible spell when the requested spell is unavailable.
    for cost in catalog
        .magic_spells
        .values()
        .flat_map(|spell| &spell.rune_costs)
        .chain(
            loadout
                .magic_imbuement
                .as_ref()
                .and_then(|id| catalog.imbuements.get(id))
                .into_iter()
                .flat_map(|imbuement| &imbuement.rune_costs),
        )
    {
        ids.insert(cost.item_id.clone());
    }
}

/// Only for ranking encounter rates. Paid combat uses the unmodified ledger
/// and a separately calibrated finite order.
pub(super) fn projected_stock(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    slayer: bool,
) -> PlayerProfile {
    let mut scope = BTreeSet::new();
    collect_stock_scope(catalog, loadout, &mut scope);
    if slayer {
        for kit in profile.slayer_preferences.enemy_loadouts.values() {
            collect_stock_scope(catalog, kit, &mut scope);
        }
    }
    let mut projected = profile.clone();
    // The pool guard resolves each enemy's override or, by default, the
    // proposed kit. Never evaluate a new two-hander with the old shield.
    projected
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), loadout.clone());
    set_stock(
        &mut projected,
        &scope,
        &CombatSupplyVector::calibration(&scope),
    );
    projected
}

fn set_stock(profile: &mut PlayerProfile, scope: &BTreeSet<String>, stock: &CombatSupplyVector) {
    for id in scope {
        let amount = stock.items.get(id).copied().unwrap_or_default();
        profile.owned_pool.set_bank_quantity(id, amount);
        profile.owned_pool.set_consumable_quantity(id, amount);
    }
    for (id, &amount) in &stock.items {
        if !scope.contains(id) {
            profile.owned_pool.set_bank_quantity(id, amount);
            profile.owned_pool.set_consumable_quantity(id, amount);
        }
    }
    profile.owned_pool.set_currency(
        PRAYER_POINTS,
        stock.prayer_points.min(i64::MAX as u64) as i64,
    );
}

struct BlockSim<'a> {
    catalog: &'a GameCatalog,
    req: &'a CombatBlockRequest,
    cfg: CombatSimConfig,
    stop: CombatStopCondition,
    trials: usize,
    token: &'a SimJobToken,
}

#[derive(Default)]
struct Setup {
    reserve: CombatSupplyVector,
    task_reserves: BTreeMap<String, CombatSupplyVector>,
    ammo: Option<String>,
    lethal: bool,
    danger: Option<HitDanger>,
    darkness: Option<(i64, String)>,
    immune: BTreeSet<(String, String)>,
    missing_auto_eat: bool,
}

struct HitDanger {
    enemy: String,
    hit: i64,
    limit: f64,
    auto_eat: bool,
}

impl BlockSim<'_> {
    fn inspect_setup(
        &self,
        profile: &PlayerProfile,
        loadout: &SkillLoadout,
        fights: &[Fight<'_>],
    ) -> Result<Setup, SimError> {
        let mut setup = Setup::default();
        let slayer = matches!(self.req.target, CombatTarget::SlayerMaster(_));
        let mut cfg = self.cfg.clone();
        cfg.fighting_slayer_task |= slayer;
        for (index, fight) in fights.iter().enumerate() {
            if index % 8 == 0 {
                check_cancel(self.token)?;
            }
            let loadout = if slayer {
                profile
                    .slayer_preferences
                    .enemy_loadouts
                    .get(&fight.enemy.id)
                    .unwrap_or(loadout)
            } else {
                loadout
            };
            let mask = ActiveConsumableMask::initial(self.catalog, profile, loadout, &cfg);
            for stance in fight
                .enemy
                .stances
                .iter()
                .map(|s| s.stance_id.as_str())
                .chain(fight.enemy.stances.is_empty().then_some("MelvorBase:Stab"))
            {
                let snap = build_fight_snapshot(
                    self.catalog,
                    profile,
                    loadout,
                    &mask,
                    fight.enemy,
                    stance,
                    fight.area,
                    fight.is_dungeon,
                    &cfg,
                );
                let summary = summarize_snapshot(self.catalog, &snap);
                let darkness = summary.player_snapshot.darkness_penalty;
                if darkness > 0
                    && setup
                        .darkness
                        .as_ref()
                        .is_none_or(|(other, _)| darkness > *other)
                {
                    setup.darkness = Some((darkness, fight.enemy.display_name.clone()));
                }
                if snap.enemy_static_mods.immunity_from > 0.0 {
                    let style = self
                        .catalog
                        .combat_styles
                        .get(&snap.player_style)
                        .map(|style| style.display_name.as_str())
                        .unwrap_or_else(|| {
                            snap.player_style
                                .rsplit(':')
                                .next()
                                .unwrap_or(&snap.player_style)
                        });
                    setup
                        .immune
                        .insert((fight.enemy.display_name.clone(), style.to_string()));
                }
                setup.missing_auto_eat |= snap.auto_eat_cfg.threshold_hp() <= 0.0
                    || snap.auto_eat_cfg.food_healing <= 0.0;
                if !slayer {
                    // Slayer reports risk for the encounters its task loop actually samples.
                    if summary.lethal_oneshot_warning {
                        setup.lethal = true;
                        let auto_eat = summary.auto_eat_safe_max_hit > 0.0;
                        let limit = if auto_eat {
                            summary.auto_eat_safe_max_hit
                        } else {
                            summary.player_snapshot.max_hitpoints as f64
                        };
                        if setup.danger.as_ref().is_none_or(|d| {
                            summary.enemy_worst_case_hit as f64 - limit > d.hit as f64 - d.limit
                        }) {
                            setup.danger = Some(HitDanger {
                                enemy: fight.enemy.display_name.clone(),
                                hit: summary.enemy_worst_case_hit,
                                limit,
                                auto_eat,
                            });
                        }
                    }
                }
                let mut reserve = CombatSupplyVector::default();
                if snap.auto_eat_cfg.food_healing > 0.0
                    && let Some(food) = &loadout.food
                {
                    reserve.add_item(&food.item_id, 1);
                }
                if mask.potion_active
                    && let Some(potion) = &loadout.potion
                {
                    reserve.add_item(&potion.item_id, 1);
                }
                if let Some(id) = &snap.player_ammo_item_id {
                    reserve.add_item(id, 1);
                    if !slayer {
                        setup.ammo.clone_from(&snap.player_ammo_item_id);
                    }
                }
                for item in &snap.player_consumable_triggers {
                    reserve.items.entry(item.item_id.clone()).or_insert(1);
                }
                for cost in snap
                    .player_spell_rune_costs
                    .iter()
                    .chain(&snap.player_imbuement_rune_costs)
                {
                    reserve.add_item(&cost.item_id, cost.quantity.max(0) as u64);
                }
                // The initial mask checks the unmodified imbuement cost.
                if let Some(imbuement) = snap
                    .player_imbuement_id
                    .as_ref()
                    .and_then(|id| self.catalog.imbuements.get(id))
                {
                    for cost in &imbuement.rune_costs {
                        let amount = reserve.items.entry(cost.item_id.clone()).or_default();
                        *amount = (*amount).max(cost.quantity.max(1) as u64);
                    }
                }
                reserve.prayer_points = snap
                    .player_prayers
                    .iter()
                    .filter(|p| p.active)
                    .map(|p| p.modified_cost)
                    .sum();
                if slayer {
                    let entry = setup
                        .task_reserves
                        .entry(fight.enemy.id.clone())
                        .or_default();
                    *entry = entry.max_union(&reserve);
                } else {
                    setup.reserve = setup.reserve.max_union(&reserve);
                }
            }
        }
        Ok(setup)
    }

    fn trial(
        &self,
        profile: &PlayerProfile,
        loadout: &SkillLoadout,
        setup: &Setup,
        rng: &mut Xoshiro256PlusPlus,
    ) -> BlockTrial {
        self.trial_with_start(profile, loadout, setup, rng, None)
    }

    fn trial_with_start(
        &self,
        profile: &PlayerProfile,
        loadout: &SkillLoadout,
        setup: &Setup,
        rng: &mut Xoshiro256PlusPlus,
        batch: Option<&CombatBatch<'_>>,
    ) -> BlockTrial {
        if let CombatTarget::SlayerMaster(id) = &self.req.target {
            let result = simulate_slayer_master_trial_with_config(
                self.catalog,
                profile,
                id,
                slayer_stop_condition(&self.stop),
                None,
                &self.cfg,
                rng,
            )
            .into_inventory();
            let completions = if self.cfg.observe_all_combat_guilds {
                result.completions()
            } else {
                Vec::new()
            };
            let mut consumed = CombatSupplyVector {
                items: result.consumables_consumed,
                prayer_points: result.prayer_points_consumed,
            };
            let mut minimum = result
                .per_enemy
                .values()
                .filter(|enemy| enemy.elapsed_hours > 0.0)
                .filter_map(|enemy| setup.task_reserves.get(&enemy.enemy_id))
                .fold(
                    CombatSupplyVector {
                        items: result.required_items,
                        prayer_points: result.required_prayer_points,
                    },
                    |stock, reserve| stock.max_union(reserve),
                );
            for (id, peak) in result.food_required_by_item {
                minimum.require(&id, peak);
            }
            for (id, quantity) in result
                .runes_consumed
                .into_iter()
                .chain(result.food_consumed_by_item)
                .chain(result.ammo_consumed_by_item)
            {
                consumed.add_item(&id, quantity);
            }
            let spent = result
                .slayer_coins_spent_rerolls
                .saturating_add(result.slayer_coins_spent_extensions);
            let currency_consumed = self
                .catalog
                .slayer_masters
                .get(id)
                .filter(|_| spent > 0)
                .map_or_else(BTreeMap::new, |master| {
                    BTreeMap::from([(master.reward_currency.clone(), spent)])
                });
            BlockTrial {
                consumed,
                minimum,
                stop: result.stop_reason,
                completions,
                mastery: result.mastery_increments,
                elapsed: result.elapsed_hours,
                kills: result.total_kills,
                attacks: result.player_attacks_performed,
                clears: result.tasks_completed,
                deaths: result.deaths > 0,
                hit_deaths: result.lethal_oneshot_deaths > 0,
                food_deaths: result.food_exhaustion_deaths > 0,
                lethal: result.lethal_oneshot_warning,
                xp: result.xp_gained,
                items: result.items_looted,
                currency: result.currency_looted,
                currency_consumed,
            }
        } else {
            let result = if let Some(batch) = batch {
                batch.draw(self.stop.clone(), rng)
            } else {
                simulate_combat_trial_with_config(
                    self.catalog,
                    profile,
                    loadout,
                    &self.req.target,
                    self.stop.clone(),
                    None,
                    &self.cfg,
                    rng,
                )
            }
            .into_inventory();
            let completions = if self.cfg.observe_all_combat_guilds {
                result.completions()
            } else {
                Vec::new()
            };
            let mut consumed = CombatSupplyVector {
                items: result.consumables_consumed,
                prayer_points: result.prayer_points_consumed,
            };
            for (id, quantity) in result.runes_consumed {
                consumed.add_item(&id, quantity);
            }
            let mut minimum = setup.reserve.max_union(&CombatSupplyVector {
                items: result.required_items,
                prayer_points: result.required_prayer_points,
            });
            if let Some(food) = &loadout.food {
                minimum.require(&food.item_id, result.food_required);
                consumed.add_item(&food.item_id, result.food_consumed);
            }
            if let Some(id) = &setup.ammo {
                consumed.add_item(id, result.ammo_consumed);
            }
            BlockTrial {
                consumed,
                minimum,
                stop: result.stop_reason,
                completions,
                mastery: result.mastery_increments,
                elapsed: result.elapsed_hours,
                kills: result.kills,
                attacks: result.player_attacks_performed,
                clears: result.dungeon_clears,
                deaths: result.deaths > 0,
                hit_deaths: result.lethal_oneshot_deaths > 0,
                food_deaths: result.food_exhaustion_deaths > 0,
                lethal: result.lethal_oneshot_warning,
                xp: result.xp_gained,
                items: result.items_looted,
                currency: result.currency_looted,
                currency_consumed: BTreeMap::new(),
            }
        }
    }

    fn run(
        &self,
        profile: &PlayerProfile,
        loadout: &SkillLoadout,
        setup: &Setup,
        cohort: u64,
        existing_batch: Option<&CombatBatch<'_>>,
    ) -> Result<Vec<BlockTrial>, SimError> {
        check_cancel(self.token)?;
        let trials = if cohort == 3 {
            (self.trials * 2).min(MAX_TRIALS)
        } else {
            self.trials
        };
        let owned_batch = if existing_batch.is_none() {
            CombatBatch::new(self.catalog, profile, loadout, &self.req.target, &self.cfg)
        } else {
            None
        };
        let batch = existing_batch.or(owned_batch.as_ref());
        (0..trials)
            .into_par_iter()
            .map(|index| {
                check_cancel(self.token)?;
                let mut rng =
                    Xoshiro256PlusPlus::seed_from_u64(trial_seed(self.req.seed, cohort, index));
                let out = self.trial_with_start(profile, loadout, setup, &mut rng, batch);
                check_cancel(self.token)?;
                Ok(out)
            })
            .collect()
    }
}

#[derive(Debug, Default)]
struct BlockTrial {
    consumed: CombatSupplyVector,
    minimum: CombatSupplyVector,
    stop: CombatStopReason,
    mastery: BTreeMap<String, u64>,
    completions: Vec<crate::combat::CombatCompletion>,
    elapsed: f64,
    kills: u64,
    attacks: u64,
    clears: u64,
    deaths: bool,
    hit_deaths: bool,
    food_deaths: bool,
    lethal: bool,
    xp: BTreeMap<String, f64>,
    items: BTreeMap<String, u64>,
    currency: BTreeMap<String, u64>,
    currency_consumed: BTreeMap<String, u64>,
}

impl BlockTrial {
    fn completed(&self) -> bool {
        !self.deaths
            && matches!(
                self.stop,
                CombatStopReason::DurationReached
                    | CombatStopReason::MasteryReached
                    | CombatStopReason::TargetItemReached
                    | CombatStopReason::KillsReached
                    | CombatStopReason::TargetLevelReached
                    | CombatStopReason::DungeonClearsReached
                    | CombatStopReason::TasksReached
            )
    }

    fn demand(&self) -> CombatSupplyVector {
        // Required peaks already include the earlier debits. Do not
        // charge another activation after the terminal event.
        self.consumed.max_union(&self.minimum)
    }
}

fn full_demands(trials: &[BlockTrial], stock: &CombatSupplyVector) -> Vec<CombatSupplyVector> {
    trials
        .iter()
        .filter(|r| r.completed())
        .map(BlockTrial::demand)
        .filter(|demand| stock.covers(demand))
        .collect()
}

fn trial_seed(seed: u64, cohort: u64, index: usize) -> u64 {
    // Odd multiplier and nonoverlapping index ranges give disjoint cohorts.
    // The request seed is also used by construction. Keep that replay
    // outside every sample batch, including calibration trial zero.
    let offset = (cohort + 1) * 1024 + index as u64;
    seed.wrapping_add(offset.wrapping_mul(0x9E37_79B9_7F4A_7C15))
}

fn summarize_trials(
    trials: &[BlockTrial],
    stock: &CombatSupplyVector,
    lethal: bool,
) -> CombatBlockSample {
    let mut report = CombatBlockSample {
        trials: trials.len(),
        lethal_hit_warning: lethal,
        ..Default::default()
    };
    let n = trials.len().max(1) as f64;
    for trial in trials {
        let stalled = trial.stop == CombatStopReason::CannotAttackDepleted;
        let depleted = trial.food_deaths || !stock.covers(&trial.demand());
        report.covered += usize::from(trial.completed() && !depleted);
        report.depleted += usize::from(depleted);
        report.stalled += usize::from(stalled);
        report.deaths += usize::from(trial.deaths);
        report.hit_deaths += usize::from(trial.hit_deaths);
        report.food_deaths += usize::from(trial.food_deaths);
        report.unavailable += usize::from(matches!(
            trial.stop,
            CombatStopReason::InvalidTarget | CombatStopReason::NoAvailableEnemies
        ));
        report.lethal_hit_warning |= trial.lethal;
        report.average_elapsed_hours += trial.elapsed / n;
        report.average_kills += trial.kills as f64 / n;
        report.average_clears += trial.clears as f64 / n;
        report.average_prayer_points += trial.consumed.prayer_points as f64 / n;
        for (id, &xp) in &trial.xp {
            *report.average_xp_by_skill.entry(id.clone()).or_default() += xp / n;
        }
        add_average_items(&mut report.average_items_looted, &trial.items, n);
        add_average_items(&mut report.average_currency_looted, &trial.currency, n);
        add_average_items(
            &mut report.average_currency_consumed,
            &trial.currency_consumed,
            n,
        );
        add_average_items(&mut report.average_items_consumed, &trial.consumed.items, n);
    }
    report.coverage = report.covered as f64 / n;
    let z = 1.959_963_984_540_054_f64;
    let weight = 1.0 + z * z / n;
    let center = (report.coverage + z * z / (2.0 * n)) / weight;
    let half =
        z * ((report.coverage * (1.0 - report.coverage) + z * z / (4.0 * n)) / n).sqrt() / weight;
    report.coverage_low = (center - half).clamp(0.0, 1.0);
    report.coverage_high = (center + half).clamp(0.0, 1.0);
    report
}

fn add_average_items(totals: &mut BTreeMap<String, f64>, sample: &BTreeMap<String, u64>, n: f64) {
    for (id, &quantity) in sample {
        *totals.entry(id.clone()).or_default() += quantity as f64 / n;
    }
}

impl CombatSupplyVector {
    fn calibration(scope: &BTreeSet<String>) -> Self {
        Self {
            items: scope.iter().map(|id| (id.clone(), LARGE_STOCK)).collect(),
            prayer_points: LARGE_STOCK,
        }
    }

    fn require(&mut self, id: &str, quantity: u64) {
        if quantity > 0 {
            let minimum = self.items.entry(id.to_string()).or_default();
            *minimum = (*minimum).max(quantity);
        }
    }

    fn add_item(&mut self, id: &str, quantity: u64) {
        if quantity > 0 {
            let total = self.items.entry(id.to_string()).or_default();
            *total = total.saturating_add(quantity);
        }
    }

    /// A changed prefix and an expensive fight can coincide. Compare
    /// matched draws, keeping the original order's margin against combat
    /// variation as well as any increase caused by earlier progress.
    pub(super) fn with_prefix_cost(&self, base: &Self, changed: &Self) -> Self {
        let mut proposed = self.max_union(changed);
        for (id, &n) in &changed.items {
            let delta = n.saturating_sub(base.items.get(id).copied().unwrap_or(0));
            let held = self.items.get(id).copied().unwrap_or(0);
            proposed.require(id, held.saturating_add(delta));
        }
        let extra = changed.prayer_points.saturating_sub(base.prayer_points);
        proposed.prayer_points = proposed
            .prayer_points
            .max(self.prayer_points.saturating_add(extra));
        proposed
    }

    fn expand_variable_demand(&mut self, mean: &Self, previous: &Self) {
        let widen = |high: &mut u64, avg: u64, old: u64| {
            if *high > old && *high > avg {
                *high = high.saturating_add((*high - avg).div_ceil(2));
            }
        };
        for (id, q) in &mut self.items {
            widen(
                q,
                mean.items.get(id).copied().unwrap_or(0),
                previous.items.get(id).copied().unwrap_or(0),
            );
        }
        widen(
            &mut self.prayer_points,
            mean.prayer_points,
            previous.prayer_points,
        );
    }

    fn plus(&self, other: &Self) -> Self {
        let mut combined = self.clone();
        for (id, &quantity) in &other.items {
            combined.add_item(id, quantity);
        }
        combined.prayer_points = self.prayer_points.saturating_add(other.prayer_points);
        combined
    }

    pub(super) fn max_union(&self, other: &Self) -> Self {
        let mut combined = self.clone();
        for (id, &quantity) in &other.items {
            let amount = combined.items.entry(id.clone()).or_default();
            *amount = (*amount).max(quantity);
        }
        combined.prayer_points = self.prayer_points.max(other.prayer_points);
        combined
    }

    pub(super) fn covers(&self, demand: &Self) -> bool {
        self.prayer_points >= demand.prayer_points
            && demand
                .items
                .iter()
                .all(|(id, &quantity)| self.items.get(id).copied().unwrap_or_default() >= quantity)
    }

    fn additional(&self, profile: &PlayerProfile) -> Self {
        Self {
            items: self
                .items
                .iter()
                .filter_map(|(id, &quantity)| {
                    let missing =
                        quantity.saturating_sub(profile.owned_pool.consumable_quantity(id));
                    (missing > 0).then(|| (id.clone(), missing))
                })
                .collect(),
            prayer_points: self
                .prayer_points
                .saturating_sub(profile.owned_pool.currency(PRAYER_POINTS).max(0) as u64),
        }
    }

    fn units(&self) -> u128 {
        self.items.values().copied().map(u128::from).sum::<u128>() + u128::from(self.prayer_points)
    }
}

fn rounded_mean(demands: &[CombatSupplyVector]) -> CombatSupplyVector {
    let sum = demands
        .iter()
        .fold(CombatSupplyVector::default(), |sum, demand| {
            sum.plus(demand)
        });
    let n = demands.len().max(1) as u64;
    CombatSupplyVector {
        items: sum
            .items
            .into_iter()
            .map(|(id, quantity)| (id, quantity.div_ceil(n)))
            .collect(),
        prayer_points: sum.prayer_points.div_ceil(n),
    }
}

fn joint_stock(
    start: &CombatSupplyVector,
    demands: &[CombatSupplyVector],
    trials: usize,
    target_coverage: f64,
    profile: &PlayerProfile,
    price: &impl Fn(&CombatSupplyVector) -> Option<f64>,
) -> CombatSupplyVector {
    let goal = ((trials as f64 * target_coverage).ceil() as usize).min(demands.len());
    let count =
        |stock: &CombatSupplyVector| demands.iter().filter(|demand| stock.covers(demand)).count();
    let mut stock = start.clone();
    let mut covered = count(&stock);
    while covered < goal {
        let base_price = price(&stock).filter(|p| p.is_finite() && *p >= 0.0);
        let base_missing = stock.additional(profile).units();
        let mut options = demands
            .iter()
            .filter(|demand| !stock.covers(demand))
            .map(|demand| {
                let next = stock.max_union(demand);
                // Extra completions above the target cannot justify buying
                // more supplies. In particular a perfectly linear demand
                // tail otherwise always wins the tie at its maximum.
                let hits = count(&next).min(goal);
                let extra = next
                    .additional(profile)
                    .units()
                    .saturating_sub(base_missing);
                let units = next.units();
                (next, hits, extra, units)
            })
            .collect::<Vec<_>>();
        let compare = |a: &(CombatSupplyVector, usize, u128, u128),
                       b: &(CombatSupplyVector, usize, u128, u128)| {
            gain_per_cost(a.1 - covered, a.2 as f64)
                .total_cmp(&gain_per_cost(b.1 - covered, b.2 as f64))
                .then_with(|| a.1.cmp(&b.1))
                .then_with(|| b.3.cmp(&a.3))
        };
        options.sort_by(|a, b| compare(b, a));
        options.dedup_by(|a, b| a.0 == b.0);
        let Some(first) = options.first() else {
            break;
        };
        let mut best = first;
        if let Some(before) = base_price {
            // Full chain quotes can be much more expensive than comparing demand vectors.
            // Include the first option reaching the goal as well as the best unit-based gains.
            let can_finish = options
                .iter()
                .skip(MAX_PRICE_QUOTES)
                .find(|option| option.1 >= goal);
            if let Some((_, candidate)) = options
                .iter()
                .take(MAX_PRICE_QUOTES)
                .chain(can_finish)
                .filter_map(|option| {
                    let after = price(&option.0).filter(|p| p.is_finite() && *p >= 0.0)?;
                    Some((
                        gain_per_cost(option.1 - covered, (after - before).max(0.0)),
                        option,
                    ))
                })
                .max_by(|(a, left), (b, right)| a.total_cmp(b).then_with(|| compare(left, right)))
            {
                best = candidate;
            }
        }
        if best.1 <= covered {
            break;
        }
        stock = best.0.clone();
        covered = best.1;
    }
    stock
}

fn gain_per_cost(gain: usize, cost: f64) -> f64 {
    if cost > 0.0 {
        gain as f64 / cost
    } else {
        f64::INFINITY
    }
}

fn completed_target(sample: &CombatBlockSample, dungeon: bool) -> bool {
    if dungeon {
        sample.average_clears > 0.0
    } else {
        sample.average_kills > 0.0
    }
}

fn explain_candidate(
    calibration: &CombatBlockSample,
    validation: &CombatBlockSample,
    additional: &CombatSupplyVector,
    duration_hours: f64,
    setup: &Setup,
    duration_block: Option<bool>,
) -> Vec<String> {
    let mut reasons = Vec::new();
    if duration_block.is_none() && validation.coverage < TARGET_COVERAGE {
        reasons.push(format!(
            "Only {} of {} trials reached the guild goal with supplies.",
            validation.covered, validation.trials
        ));
    }
    if let Some(dungeon) = duration_block
        && !completed_target(validation, dungeon)
    {
        let unit = if dungeon { "a full clear" } else { "a kill" };
        reasons.push(format!(
            "No validation block finished {unit} in the AFK window."
        ));
    }
    if !setup.immune.is_empty() {
        let mut immunity = setup
            .immune
            .iter()
            .take(3)
            .map(|(enemy, style)| format!("{enemy} ({style})"))
            .collect::<Vec<_>>();
        if setup.immune.len() > 3 {
            immunity.push(format!("{} other matchups", setup.immune.len() - 3));
        }
        reasons.push(format!(
            "The selected attack style cannot land direct hits on {}. Try an allowed combat style with compatible gear and supplies.",
            immunity.join(", "),
        ));
    }
    if let Some((darkness, enemy)) = &setup.darkness {
        let penalty = (*darkness).clamp(0, 20) * 5;
        reasons.push(format!(
            "Remaining darkness against {enemy} is {darkness}, costing {penalty}% of accuracy and evasion before the minimum rating. Try equipment or food that adds Light. Lit lanterns use the offhand slot and need enough charges for the whole block.",
        ));
    }
    if setup.missing_auto_eat && (calibration.deaths > 0 || validation.deaths > 0) {
        reasons.push("Auto-Eat was unavailable in at least one matchup. Equip stocked combat food and unlock an Auto-Eat threshold.".to_string());
    }
    if let Some(danger) = &setup.danger {
        let limit = if danger.auto_eat {
            "Auto-Eat limit"
        } else {
            "full HP"
        };
        reasons.push(format!(
            "{} can hit for {} HP against {:.0} {}. Try higher protection, HP, or a favorable combat style.",
            danger.enemy, danger.hit, danger.limit, limit,
        ));
    } else if validation.lethal_hit_warning
        || calibration.lethal_hit_warning
        || calibration.hit_deaths > 0
        || validation.hit_deaths > 0
    {
        reasons.push("A hit can bypass Auto-Eat or deplete full HP. Try higher protection, HP, an Auto-Eat upgrade, or a favorable combat style.".to_string());
    }
    if validation.food_deaths > 0 {
        reasons.push("Food ran out before death. Bring more servings, try stronger healing food, or shorten the window.".to_string());
    }
    if validation.depleted > 0 && validation.coverage < TARGET_COVERAGE {
        reasons.push(format!(
            "The proposed stock covered only {} of {} validation blocks. Increase supplies or shorten the window and recheck safety.",
            validation.covered, validation.trials,
        ));
    } else if validation.deaths == 0
        && validation.stalled == 0
        && (additional.units() > 0 || validation.depleted > 0)
    {
        reasons.push(format!(
            "Stock the complete supply list before combat. The proposed stock covered {} of {} validation blocks.",
            validation.covered, validation.trials,
        ));
    }
    if calibration.stalled > 0 || validation.stalled > 0 {
        reasons.push("Combat stalled. Check that the equipped weapon has compatible ammunition or a usable spell and runes.".to_string());
    }
    if duration_block.is_some() && (validation.deaths > 0 || validation.stalled > 0) {
        let lost_minutes = (duration_hours - validation.average_elapsed_hours).max(0.0) * 60.0;
        reasons.push(format!(
            "Early stops cost an average of {lost_minutes:.2} minutes across all validation blocks."
        ));
    }
    if calibration.deaths > calibration.hit_deaths + calibration.food_deaths
        || validation.deaths > validation.hit_deaths + validation.food_deaths
    {
        reasons.push("Deaths occurred without a lethal hit or food exhaustion being recorded. Check the selected food, protection, and enemy effects, or use a shorter window.".to_string());
    }
    if calibration.unavailable > 0 || validation.unavailable > 0 {
        reasons.push("Combat could not start for some trials. Check the target's requirements and available Slayer tasks.".to_string());
    }
    reasons
}

fn candidate_loadouts(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    base: &SkillLoadout,
    fights: &[Fight<'_>],
    include_alternatives: bool,
) -> Vec<(String, SkillLoadout)> {
    let mut candidates = vec![("Current setup".to_string(), base.clone())];
    if !include_alternatives {
        return candidates;
    }
    let dark_area = fights.iter().any(|fight| {
        fight.area.is_some_and(|id| {
            if fight.is_dungeon {
                catalog
                    .dungeons
                    .get(id)
                    .is_some_and(|area| area.darkness > 0)
            } else {
                catalog
                    .combat_areas
                    .get(id)
                    .is_some_and(|area| area.darkness > 0)
            }
        })
    });
    if dark_area {
        for (label, loadout) in owned_light_setups(catalog, profile, base) {
            push_candidate(&mut candidates, label, loadout);
        }
    }
    let mut profile = profile.clone();
    profile
        .skill_loadouts
        .insert(COMBAT.to_string(), base.clone());
    let base_style = base
        .attack_stance
        .as_ref()
        .and_then(|id| catalog.attack_stances.get(id))
        .map(|stance| stance.combat_style.rsplit(':').next().unwrap_or("Melee"))
        .unwrap_or("Melee");
    let mut light_styles = BTreeSet::new();
    for preset in precompute_owned_combat_presets(catalog, &profile) {
        if !preset.is_equipped_baseline {
            let mut loadout = preset.loadout;
            if let Some(ammo) = loadout.equipment.get(AMMO)
                && loadout
                    .ammo
                    .as_ref()
                    .is_some_and(|slot| slot.item_id != *ammo)
            {
                loadout.ammo = Some(ConsumableSlotConfig::new(
                    ammo.clone(),
                    DepletionMode::Deplete,
                ));
            }
            if dark_area
                && preset.style_label != base_style
                && !light_styles.contains(preset.style_label)
                && let Some((label, lit)) = owned_light_setups(catalog, &profile, &loadout).pop()
            {
                push_candidate(
                    &mut candidates,
                    format!("{} · {label}", preset.style_label),
                    lit,
                );
                light_styles.insert(preset.style_label);
            }
            push_candidate(
                &mut candidates,
                format!("Owned {}", preset.style_label),
                loadout,
            );
        }
    }

    let owned_food = catalog
        .items
        .values()
        .filter(|item| {
            profile.owned_pool.consumable_quantity(&item.id) > 0 && item.capabilities.food.is_some()
        })
        .collect::<Vec<_>>();
    // Reserve up to two of the existing pilot slots for combinations.
    // A faster weapon can need better food, or its defensive stance, to
    // survive. Each variant goes through the same finite validation below.
    let kits = candidates.len();
    let foods: Vec<_> = ["Healing", "Defense", "Offense", "Light"]
        .into_iter()
        .filter_map(|stat| pick_food(&owned_food, stat, base).map(|food| (stat, food)))
        .collect();
    let with_food = |kit: &SkillLoadout, food: &Item| {
        let mut loadout = kit.clone();
        loadout.food = Some(ConsumableSlotConfig::new(
            food.id.clone(),
            DepletionMode::Deplete,
        ));
        loadout
    };
    for (statistic, food) in &foods {
        push_candidate(
            &mut candidates,
            format!("{} food · {}", statistic, food.display_name),
            with_food(base, food),
        );
    }
    let mut stances = Vec::new();
    for (kit_label, kit) in candidates.iter().take(kits) {
        if let Some(weapon) = kit
            .equipment
            .get(WEAPON)
            .and_then(|id| catalog.items.get(id))
            .and_then(|item| item.capabilities.weapon.as_ref())
            .and_then(|weapon| catalog.weapon_types.get(&weapon.weapon_type))
        {
            for id in &weapon.stances {
                if let Some(stance) = catalog.attack_stances.get(id) {
                    let mut loadout = kit.clone();
                    loadout.attack_stance = Some(id.clone());
                    let label = if kit == base {
                        format!("{} stance", stance.display_name)
                    } else {
                        format!("{kit_label} · {} stance", stance.display_name)
                    };
                    push_candidate(&mut stances, label, loadout);
                }
            }
        }
    }
    // Include the base stance choices before multiplying the other kits.
    for (label, setup) in &stances {
        if setup.equipment == base.equipment {
            push_candidate(&mut candidates, label.clone(), setup.clone());
        }
    }
    let mut combinations = Vec::new();
    for (label, food) in &foods {
        for (kit_label, kit) in candidates.iter().take(kits).skip(1) {
            let name = format!("{kit_label} · {label} food · {}", food.display_name);
            push_candidate(&mut combinations, name, with_food(kit, food));
        }
    }
    for (label, setup) in stances {
        if let Some((_, food)) = foods.first() {
            push_candidate(
                &mut combinations,
                format!("{label} · {}", food.display_name),
                with_food(&setup, food),
            );
        }
        push_candidate(&mut combinations, label, setup);
    }
    combinations.retain(|(_, kit)| !candidates.iter().any(|(_, single)| single == kit));
    candidates.truncate(MAX_SETUPS - combinations.len().min(2));
    let room = MAX_SETUPS - candidates.len();
    candidates.extend(combinations.into_iter().take(room));
    candidates
}

fn owned_light_setups(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    base: &SkillLoadout,
) -> Vec<(String, SkillLoadout)> {
    let mut choices = Vec::new();
    for item in catalog.items.values() {
        let Some(eq) = item.capabilities.equipment.as_ref() else {
            continue;
        };
        let light: f64 = eq
            .bonuses
            .iter()
            .flat_map(|bundle| &bundle.component)
            .filter(|m| m.stat.stats_type == "MelvorBase:Character" && m.stat.name == "FlatLight")
            .map(|m| m.value)
            .sum();
        let charged = !eq.consumes_on.is_empty();
        if light <= 0.0
            || !profile.owned_pool.is_owned(&item.id)
            || (charged && profile.owned_pool.consumable_quantity(&item.id) == 0)
            || !evaluate_requirements(&eq.requirements, profile, catalog).is_unlocked()
        {
            continue;
        }
        for slot in catalog.equipment_slots.values() {
            if slot.fits_type == eq.equipment_type
                && !matches!(
                    slot.id.as_str(),
                    "MelvorBase:RingSlot2" | "MelvorBase:UniqueCombatSlot"
                )
                && evaluate_requirements(&slot.unlock_requirements, profile, catalog).is_unlocked()
                && base.equipment.get(&slot.id) != Some(&item.id)
            {
                let mut loadout = base.clone();
                equip_item_safely(catalog, &mut loadout, &slot.id, &item.id, base);
                // An offhand light source cannot be used alongside a two-handed weapon.
                if loadout.equipment.get(WEAPON) == base.equipment.get(WEAPON) {
                    choices.push((light, charged, item, loadout));
                    break;
                }
            }
        }
    }
    [false, true]
        .into_iter()
        .filter_map(|charged| {
            let (_, _, item, loadout) = choices
                .iter()
                .filter(|entry| entry.1 == charged)
                .max_by(|a, b| a.0.total_cmp(&b.0).then_with(|| b.2.id.cmp(&a.2.id)))?;
            Some((
                format!("Owned light · {}", item.display_name),
                loadout.clone(),
            ))
        })
        .collect()
}

fn push_candidate(
    candidates: &mut Vec<(String, SkillLoadout)>,
    label: String,
    loadout: SkillLoadout,
) {
    if candidates.len() < MAX_SETUPS && !candidates.iter().any(|(_, existing)| *existing == loadout)
    {
        candidates.push((label, loadout));
    }
}

fn pick_food<'a>(food: &[&'a Item], statistic: &str, base: &SkillLoadout) -> Option<&'a Item> {
    food.iter()
        .copied()
        .filter(|item| {
            base.food
                .as_ref()
                .is_none_or(|slot| !slot.enabled || slot.item_id != item.id)
        })
        .filter_map(|item| {
            let food = item.capabilities.food.as_ref()?;
            let score = match statistic {
                "Healing" => food.base_healing as f64,
                _ if food
                    .bonuses_component
                    .as_ref()
                    .is_some_and(|owner| owner.entity != COMBAT || owner.component != "Food") =>
                {
                    0.0
                }
                _ => food
                    .bonuses
                    .as_ref()?
                    .component
                    .iter()
                    .map(|m| match (statistic, m.stat.name.as_str()) {
                        ("Defense", "FlatProtectionRating") => m.value,
                        ("Defense", "PercentEvasionRating") => m.value * 200.0,
                        ("Defense", "PercentDamageTaken") => -m.value * 200.0,
                        ("Offense", "FlatPowerRating") => m.value * 0.25,
                        (
                            "Offense",
                            "PercentMaxHit" | "PercentAccuracyRating" | "FlatCriticalHitChance",
                        ) => m.value * 200.0,
                        ("Light", "FlatLight") => m.value,
                        _ => 0.0,
                    })
                    .sum(),
            };
            (score > 0.0).then_some((item, score, food.base_healing))
        })
        .max_by(|(a, score_a, heal_a), (b, score_b, heal_b)| {
            score_a
                .total_cmp(score_b)
                .then_with(|| heal_a.cmp(heal_b))
                .then_with(|| b.id.cmp(&a.id))
        })
        .map(|(item, _, _)| item)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibration_stop_counters_preserve_the_paid_fight_stream() {
        use rand_core::Rng;
        let Some(c) = crate::planner::guide::game::real_catalog() else {
            return;
        };
        let mut profile = PlayerProfile::default();
        for skill in ["Defence", "Attack", "Strength", "Hitpoints"] {
            profile.set_skill_level(format!("MelvorBase:{skill}"), 90);
        }
        let target = CombatTarget::Enemy("MelvorBase:Golbin".to_owned());
        let lo = SkillLoadout {
            attack_stance: Some("MelvorBase:Block".into()),
            equipment: [(WEAPON.into(), "MelvorBase:StoneSword".into())].into(),
            ..Default::default()
        };
        let task = "MelvorBase:DefenceTask9";
        for stop in [
            CombatStopCondition::Kills(35),
            CombatStopCondition::MasteryTasks(vec![(task.into(), 35)]),
        ] {
            let run = |observe: bool| {
                let mut rng = Xoshiro256PlusPlus::seed_from_u64(1234567);
                let result = simulate_combat_trial_with_config(
                    c,
                    &profile,
                    &lo,
                    &target,
                    stop.clone(),
                    None,
                    &CombatSimConfig {
                        observe_all_combat_guilds: observe,
                        max_duration_hours: 1.,
                        ..Default::default()
                    },
                    &mut rng,
                );
                (result, rng.next_u64())
            };
            let (mut short, next) = run(false);
            let (mut paid, after) = run(true);
            assert_eq!(next, after);
            assert_eq!(short.kills, 35);
            if matches!(stop, CombatStopCondition::MasteryTasks(_)) {
                assert_eq!(short.mastery_increments[task], 35);
            }
            assert!(paid.mastery_increments.contains_key(task));
            short.mastery_increments.clear();
            paid.mastery_increments.clear();
            assert_eq!(short, paid);
        }
    }

    #[test]
    fn owned_alternatives_include_a_new_weapon_and_food_together() {
        let Some(catalog) = crate::planner::guide::game::real_catalog() else {
            return;
        };
        let mut profile = PlayerProfile::default();
        let sword = "MelvorBase:StoneSword";
        let shrimp = "MelvorBase:Shrimp";
        let lobster = "MelvorBase:Lobster";
        profile.owned_pool.mark_owned(sword);
        profile.owned_pool.set_bank_quantity(shrimp, 10);
        profile.owned_pool.set_bank_quantity(lobster, 10);
        let base = SkillLoadout {
            food: Some(ConsumableSlotConfig::new(shrimp, DepletionMode::Deplete)),
            ..Default::default()
        };
        let options = candidate_loadouts(catalog, &profile, &base, &[], true);
        assert!(options.len() <= MAX_SETUPS);
        assert_eq!(options[0].1, base);
        assert!(
            options.iter().any(
                |(_, kit)| kit.equipment.get(WEAPON).is_some_and(|w| w == sword)
                    && kit.food.as_ref().is_some_and(|f| f.item_id == lobster)
            ),
            "{options:?}"
        );
        assert_eq!(
            candidate_loadouts(catalog, &profile, &base, &[], false).len(),
            1
        );
    }

    #[test]
    fn slayer_projection_uses_candidate_gear_and_keeps_enemy_overrides() {
        let mut profile = PlayerProfile::default();
        let combat = "MelvorBase:Combat";
        let shield = "MelvorBase:Shield";
        let mut old = SkillLoadout::default();
        old.equipment.insert(shield.into(), "test:shield".into());
        profile.skill_loadouts.insert(combat.into(), old.clone());
        profile
            .slayer_preferences
            .enemy_loadouts
            .insert("test:boss".into(), old.clone());
        let mut candidate = SkillLoadout::default();
        candidate
            .equipment
            .insert("MelvorBase:Weapon".into(), "test:twoHanded".into());
        let now = projected_stock(&GameCatalog::default(), &profile, &candidate, true);
        assert_eq!(now.loadout_for_enemy("test:normal"), candidate);
        assert_eq!(now.loadout_for_enemy("test:boss"), old);
        assert_eq!(profile.loadout_for_enemy("test:normal"), old);
    }

    fn stock(food: u64, ammo: u64) -> CombatSupplyVector {
        CombatSupplyVector {
            items: BTreeMap::from([("test:Food".into(), food), ("test:Ammo".into(), ammo)]),
            prayer_points: 0,
        }
    }

    #[test]
    fn joint_coverage_accounts_for_different_tail_events() {
        let profile = PlayerProfile::default();
        let marginal_percentiles = stock(10, 10);
        let mut demands = vec![marginal_percentiles.clone(); 92];
        demands.extend(vec![stock(50, 10); 4]);
        demands.extend(vec![stock(10, 50); 4]);
        let joint = joint_stock(&marginal_percentiles, &demands, 100, 0.95, &profile, &|s| {
            Some(s.items["test:Food"] as f64 + 4.0 * s.items["test:Ammo"] as f64)
        });
        assert_eq!(joint, stock(50, 10));
        assert_eq!(demands.iter().filter(|d| joint.covers(d)).count(), 96);
    }

    #[test]
    fn incidental_progress_and_fight_cost_can_vary_together() {
        let order = stock(233, 10);
        let base = stock(232, 10);
        let changed = stock(234, 7);
        assert_eq!(order.with_prefix_cost(&base, &changed), stock(235, 10));
        assert_eq!(order.with_prefix_cost(&base, &base), order);
        // If the paired draw alone needs more, cover it even when
        // earlier progress helped rather than hurt.
        assert_eq!(
            order.with_prefix_cost(&stock(250, 8), &stock(249, 13)),
            stock(249, 15)
        );
    }

    #[test]
    fn peak_stock_is_not_a_second_payment() {
        let paid = stock(5, 8);
        let trial = BlockTrial {
            consumed: paid.clone(),
            minimum: stock(7, 8),
            ..Default::default()
        };
        assert_eq!(trial.demand(), stock(7, 8));
        assert_eq!(trial.consumed, paid);
        assert_eq!(summarize_trials(&[trial], &stock(7, 8), false).covered, 1);
    }

    #[test]
    fn coverage_excludes_deaths_stalls_and_exhausted_reserves() {
        let good = BlockTrial {
            consumed: stock(5, 9),
            minimum: stock(5, 9),
            ..Default::default()
        };
        let died = BlockTrial {
            stop: CombatStopReason::PlayerDied,
            deaths: true,
            hit_deaths: true,
            ..Default::default()
        };
        let stalled = BlockTrial {
            stop: CombatStopReason::CannotAttackDepleted,
            ..Default::default()
        };
        let empty = BlockTrial {
            consumed: stock(5, 8),
            minimum: stock(6, 9),
            ..Default::default()
        };
        let report = summarize_trials(&[good, died, stalled, empty], &stock(5, 9), false);
        assert_eq!(report.covered, 1);
        assert_eq!(report.deaths, 1);
        assert_eq!(report.stalled, 1);
        assert_eq!(report.depleted, 1);
        assert!(report.coverage_low < report.coverage && report.coverage < report.coverage_high);
    }

    #[test]
    fn failed_food_order_explains_death_and_average_lost_time() {
        let trials = [
            BlockTrial {
                elapsed: 1.0,
                kills: 2,
                ..Default::default()
            },
            BlockTrial {
                elapsed: 0.5,
                deaths: true,
                food_deaths: true,
                stop: CombatStopReason::PlayerDied,
                ..Default::default()
            },
        ];
        let validation = summarize_trials(&trials, &stock(1, 1), false);
        let reasons = explain_candidate(
            &CombatBlockSample::default(),
            &validation,
            &stock(1, 1),
            1.0,
            &Setup::default(),
            Some(false),
        )
        .join(" ");
        assert!(reasons.contains("Food ran out"));
        assert!(reasons.contains("only 1 of 2"));
        assert!(reasons.contains("15.00 minutes"));
        assert!(!reasons.contains("Stock the complete supply list"));
    }

    #[test]
    fn split_stockout_budget_protects_multifight_routes() {
        assert_eq!(order_coverage(1), TARGET_COVERAGE);
        let demands = (1..=32).map(|i| stock(i, 0)).collect::<Vec<_>>();
        let required = |n| {
            joint_stock(
                &stock(16, 0),
                &demands,
                32,
                order_coverage(n),
                &PlayerProfile::default(),
                &|_| None,
            )
        };
        assert_eq!(required(1), stock(31, 0));
        assert_eq!(required(4), stock(32, 0));
    }

    #[test]
    fn calibration_validation_and_final_holdout_use_disjoint_seeds() {
        let seeds: BTreeSet<_> = (0..5)
            .flat_map(|cohort| {
                (0..MAX_TRIALS).map(move |index| trial_seed(u64::MAX - 8, cohort, index))
            })
            .collect();
        assert_eq!(seeds.len(), 5 * MAX_TRIALS);
        assert!(!seeds.contains(&(u64::MAX - 8)));
    }

    #[test]
    fn enemy_in_area_referencing_dungeon_sets_is_dungeon_and_checks_reqs() {
        let mut catalog = GameCatalog::default();
        catalog.enemies.insert(
            "e:Boss".into(),
            mi2_data::Enemy {
                id: "e:Boss".into(),
                display_name: "Boss".into(),
                icon: String::new(),
                levels: BTreeMap::new(),
                stats: Default::default(),
                damage_type: None,
                element: None,
                stances: vec![],
                drops: Default::default(),
                attacks: vec![],
                passives: vec![],
                requirements: vec![],
                display_requirements: vec![],
                ignore_completion: false,
            },
        );
        catalog.dungeons.insert(
            "d:Dark".into(),
            mi2_data::Dungeon {
                id: "d:Dark".into(),
                display_name: "Dark Dungeon".into(),
                icon: String::new(),
                category: String::new(),
                difficulty: None,
                darkness: 100,
                waves: vec![],
                rewards: Default::default(),
                passives: vec![],
                effect: None,
                unlock_requirements: vec![mi2_data::requirements::Requirement {
                    is_or: false,
                    kind: mi2_data::requirements::RequirementKind::Level {
                        skill_id: "MelvorBase:Attack".into(),
                        level: 50,
                    },
                }],
                display_requirements: vec![],
            },
        );
        let target = CombatTarget::EnemyInArea {
            enemy_id: "e:Boss".into(),
            area_id: "d:Dark".into(),
        };
        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Attack", 10);
        assert!(target_fights(&catalog, &profile, &target).is_err());

        profile.set_skill_level("MelvorBase:Attack", 60);
        let fights = target_fights(&catalog, &profile, &target).expect("unlocked dungeon fight");
        assert_eq!(fights.len(), 1);
        assert!(fights[0].is_dungeon);
        assert_eq!(fights[0].area, Some("d:Dark"));
    }
}
