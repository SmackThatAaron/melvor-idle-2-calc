use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use mi2_data::GameCatalog;
use mi2_data::acquisition::SourceKind;
use mi2_data::profile::{AfkSchedule, PlayerProfile, SkillLoadout, TimeWeatherConfig};
use mi2_data::requirements::{RequirementStatus, evaluate_requirements_with_lookup};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::chain::{
    CalcMode, ChainRequest, ChainSimulationReport, ChainTarget, ChainTrialSample,
    DistributionSummary, MetricDelta, NodeReport, ObjectiveMetric, RateDenominator,
    aggregate_chain_trials, compute_distribution_summary, find_plan_node_by_path, is_gp_currency,
    item_opportunity_value_gp, item_sell_price_gp, resolve_dag_plan, simulate_chain_trial,
    source_can_produce_item,
};
use crate::combat::{
    CombatEncounterSummary, CombatSimConfig, CombatStopCondition, CombatTarget, MicroBracketCache,
    SlayerEnemyBreakdown, SlayerStopCondition, build_encounter_summary,
    simulate_combat_trial_with_config, simulate_slayer_master_trial_with_config,
};
use crate::optimizer::{AutoEquipGoal, AutoEquipResult, AutoEquipTarget};
use crate::passive::PassiveTarget;
use crate::schedule::{AfkScheduleReport, optimize_afk_schedule_for_chain};
use crate::skills::{ProgressionMode, SkillActionTarget};
use crate::stats::{AggregatedStats, ModifierContext, aggregate_stats};

const STAGE1_CHUNK_SIZE: usize = 32;
const STAGE2_CHUNK_SIZE: usize = 64;
const RANKING_BATCH_SIZE: usize = 16;
const DISABLED_DISTILLERY_CATEGORY: &str = "MelvorBase:Distillery";

fn default_combat_lab_hours() -> f64 {
    1.0
}

fn default_combat_lab_trials() -> usize {
    250
}

fn default_combat_lab_seed() -> u64 {
    0x4D49_325F_4C41_4201
}

// ==================== Error & Atomic Job Cancellation Token ====================

/// Errors returned by [`SimRunner`] operations.
#[derive(Debug, Error, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SimError {
    #[error("simulation cancelled")]
    Cancelled,
    #[error("invalid target: {0}")]
    InvalidTarget(String),
    #[error("invalid node path: {0}")]
    InvalidNodePath(String),
    #[error("invalid schedule: {0}")]
    InvalidSchedule(String),
}

/// Lock-free atomic cancellation token backed by `Arc<AtomicU64>`.
///
/// Checked between and inside Rayon worker chunks so bumping the generation counter aborts any
/// in-flight simulation immediately without waiting for remaining trials.
#[derive(Debug, Clone)]
pub struct SimJobToken {
    counter: Arc<AtomicU64>,
    expected_generation: u64,
}

impl Default for SimJobToken {
    fn default() -> Self {
        Self::new()
    }
}

impl SimJobToken {
    pub fn new() -> Self {
        Self {
            counter: Arc::new(AtomicU64::new(1)),
            expected_generation: 1,
        }
    }

    pub fn from_shared(counter: Arc<AtomicU64>) -> Self {
        let generation = counter.load(Ordering::Acquire);
        Self {
            counter,
            expected_generation: generation,
        }
    }

    /// Increments the shared atomic generation and returns a fresh token bound to the new
    /// generation (immediately cancelling all older tokens sharing this counter).
    pub fn next_generation(&self) -> Self {
        let generation = self.counter.fetch_add(1, Ordering::AcqRel) + 1;
        Self {
            counter: Arc::clone(&self.counter),
            expected_generation: generation,
        }
    }

    /// Bumps the shared atomic generation, immediately cancelling this token and all clones pinned
    /// to the old generation.
    pub fn bump(&self) -> u64 {
        self.counter.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn cancel(&self) -> u64 {
        self.bump()
    }

    pub fn generation(&self) -> u64 {
        self.expected_generation
    }

    pub fn current_generation(&self) -> u64 {
        self.counter.load(Ordering::Acquire)
    }

    pub fn shared_counter(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.counter)
    }

    #[inline]
    pub fn is_cancelled(&self) -> bool {
        self.counter.load(Ordering::Acquire) != self.expected_generation
    }
}

// ==================== Public Progress, Preview, Ranking & Combat Lab DTOs ====================

/// Streaming progress events emitted during [`SimRunner::run_chain_two_stage`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SimProgressEvent {
    Stage1Complete {
        job_id: u64,
        trials_completed: usize,
        report: Box<ChainSimulationReport>,
    },
    Stage2Progress {
        job_id: u64,
        trials_completed: usize,
        trials_total: usize,
        fraction: f64,
    },
    Stage2Complete {
        job_id: u64,
        trials_completed: usize,
        report: Box<ChainSimulationReport>,
    },
}

/// Inline alternative-farming dropdown preview with exact deltas relative to the active selection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AlternativePreview {
    pub source_id: String,
    pub source_kind: SourceKind,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_id: Option<String>,
    pub requirement_status: RequirementStatus,
    pub is_current_selection: bool,
    pub cycle_detected: bool,
    pub active_hours: f64,
    pub passive_wall_hours: f64,
    pub denominator_hours: f64,
    pub effective_target_xp_per_hr: f64,
    pub total_combined_xp_per_hr: f64,
    pub true_net_gp_per_hr: f64,
    pub death_probability: f64,
    pub delta: MetricDelta,
}

/// Single sortable row produced by [`SimRunner::rank_skill_methods`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillRankingRow {
    pub target: ChainTarget,
    pub skill_id: String,
    pub target_id: String,
    pub display_name: String,
    pub icon: String,
    pub requirement_status: RequirementStatus,
    pub true_net_gp_per_hr: f64,
    pub effective_target_xp_per_hr: f64,
    pub total_combined_xp_per_hr: f64,
    pub step_only_xp_per_hr: f64,
    pub step_only_gp_per_hr: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kills_per_hr: Option<f64>,
    pub death_probability: f64,
    pub lethal_oneshot_warning: bool,
    pub active_hours: f64,
    pub passive_wall_hours: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub afk_xp_per_day: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub afk_net_gp_per_day: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub afk_idle_waste_fraction: Option<f64>,
    pub afk_stall_warning: bool,
    pub rank_score: f64,
}

/// Request for [`SimRunner::run_combat_lab`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombatLabRequest {
    pub profile: PlayerProfile,
    pub target: CombatTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loadout_override: Option<SkillLoadout>,
    #[serde(default = "default_combat_lab_hours")]
    pub duration_hours: f64,
    #[serde(default = "default_combat_lab_trials")]
    pub trials: usize,
    #[serde(default)]
    pub progression_mode: ProgressionMode,
    #[serde(default)]
    pub fighting_slayer_task: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slayer_master_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_weather: Option<TimeWeatherConfig>,
    #[serde(default = "default_combat_lab_seed")]
    pub seed: u64,
}

impl Default for CombatLabRequest {
    fn default() -> Self {
        Self {
            profile: PlayerProfile::default(),
            target: CombatTarget::default(),
            loadout_override: None,
            duration_hours: default_combat_lab_hours(),
            trials: default_combat_lab_trials(),
            progression_mode: ProgressionMode::FrozenSnapshot,
            fighting_slayer_task: false,
            slayer_master_id: None,
            time_weather: None,
            seed: default_combat_lab_seed(),
        }
    }
}

/// Per-wave analytical breakdown inside [`CombatLabReport`] when simulating a `Dungeon`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DungeonWaveSummary {
    pub wave_index: usize,
    pub enemy_id: String,
    pub enemy_name: String,
    pub count: u32,
    pub encounter_summary: CombatEncounterSummary,
}

/// Deep-dive Combat & Auto-Eat Lab report returned by [`SimRunner::run_combat_lab`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CombatLabReport {
    pub target: CombatTarget,
    pub trials_completed: usize,
    pub loadout_used: SkillLoadout,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encounter_summary: Option<CombatEncounterSummary>,
    pub dungeon_waves: Vec<DungeonWaveSummary>,
    pub kills_per_hr: f64,
    pub dungeon_clears_per_hr: f64,
    pub death_probability: f64,
    pub survival_probability: f64,
    pub lethal_oneshot_warning: bool,
    pub food_exhaustion_death_rate: f64,
    pub auto_eat_triggers_per_hr: f64,
    pub food_per_hr: f64,
    pub food_gp_cost_per_hr: f64,
    pub prayer_points_per_hr: f64,
    pub runes_per_hr: BTreeMap<String, f64>,
    pub total_runes_per_hr: f64,
    pub ammo_per_hr: f64,
    pub consumable_gp_cost_per_hr: f64,
    pub gross_loot_gp_per_hr: f64,
    pub net_gp_per_hr: f64,
    pub xp_per_hr: BTreeMap<String, f64>,
    pub total_xp_per_hr: f64,
    pub slayer_coins_per_hr: f64,
    pub effects_applied_per_hr: BTreeMap<String, f64>,
    pub kills_per_hr_dist: DistributionSummary,
    pub food_per_hr_dist: DistributionSummary,
    pub net_gp_per_hr_dist: DistributionSummary,
    pub final_stats: AggregatedStats,
    pub slayer_per_enemy: BTreeMap<String, SlayerEnemyBreakdown>,
    /// Effective post-modifier Slayer Master block cost (`SlayerTasksStats.BlockCost`, honors `PercentBlockCost`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slayer_effective_block_cost: Option<u64>,
    /// Effective post-modifier Slayer Master reroll cost (`SlayerTasksStats.RerollCost`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slayer_effective_reroll_cost: Option<u64>,
    /// Effective post-modifier Slayer Master extension cost (`SlayerTasksStats.ExtensionCost`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slayer_effective_extension_cost: Option<u64>,
    /// Effective post-modifier Slayer Master min task length (`SlayerTasksStats.MinTaskLength`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slayer_min_task_length: Option<u32>,
    /// Effective post-modifier Slayer Master max task length (`SlayerTasksStats.MaxTaskLength`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slayer_max_task_length: Option<u32>,
}

// ==================== SimRunner ====================

/// Multi-threaded Rayon Monte Carlo runner sharing a live [`GameCatalog`] and [`MicroBracketCache`].
#[derive(Debug, Clone)]
pub struct SimRunner {
    catalog: Arc<GameCatalog>,
    cache: Arc<MicroBracketCache>,
    default_profile: PlayerProfile,
}

impl SimRunner {
    pub fn new(catalog: Arc<GameCatalog>, default_profile: PlayerProfile) -> Self {
        Self {
            catalog,
            cache: Arc::new(MicroBracketCache::new()),
            default_profile,
        }
    }

    pub fn with_shared_cache(
        catalog: Arc<GameCatalog>,
        cache: Arc<MicroBracketCache>,
        default_profile: PlayerProfile,
    ) -> Self {
        Self {
            catalog,
            cache,
            default_profile,
        }
    }

    pub fn catalog(&self) -> &Arc<GameCatalog> {
        &self.catalog
    }

    pub fn cache(&self) -> &Arc<MicroBracketCache> {
        &self.cache
    }

    pub fn default_profile(&self) -> &PlayerProfile {
        &self.default_profile
    }

    pub fn set_default_profile(&mut self, profile: PlayerProfile) {
        self.default_profile = profile;
    }

    /// Executes a two-stage parallel Rayon Monte Carlo simulation for `req`:
    /// - **Stage 1:** Fast preview (`req.stage1_trials`, default 150) emitting `Stage1Complete`.
    /// - **Stage 2:** Full MC pass up to `req.stage2_trials` (default 2,000; 10,000+ Deep Sim),
    ///   checking `token` between and inside trial chunks for immediate cancellation.
    pub fn run_chain_two_stage(
        &self,
        req: &ChainRequest,
        token: &SimJobToken,
        on_progress: impl Fn(SimProgressEvent),
    ) -> Result<ChainSimulationReport, SimError> {
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }

        let plan = resolve_dag_plan(&self.catalog, req, Some(&self.cache))
            .map_err(SimError::InvalidTarget)?;
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }

        let stage1_target = req.stage1_trials.max(1);
        let stage2_target = req.stage2_trials.max(stage1_target);
        let job_id = token.generation();

        let mut all_samples: Vec<ChainTrialSample> = Vec::with_capacity(stage2_target);

        // Stage 1: chunked parallel preview
        self.run_trial_range_chunked(
            req,
            &plan,
            0..stage1_target,
            STAGE1_CHUNK_SIZE,
            token,
            &mut all_samples,
            None::<&dyn Fn(usize)>,
        )?;

        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }

        let mut stage1_report = aggregate_chain_trials(&self.catalog, req, &plan, &all_samples, 1);

        if matches!(req.mode, CalcMode::AfkSchedule) && stage2_target == stage1_target {
            let sched = req.effective_afk_schedule();
            stage1_report.afk_schedule_report = Some(optimize_afk_schedule_for_chain(
                &self.catalog,
                req,
                &sched,
                Some(&self.cache),
                token,
            )?);
        }

        on_progress(SimProgressEvent::Stage1Complete {
            job_id,
            trials_completed: all_samples.len(),
            report: Box::new(stage1_report.clone()),
        });

        // Re-check immediately after callback in case listener bumped the token!
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }

        if stage2_target <= stage1_target {
            stage1_report.stage = 2;
            on_progress(SimProgressEvent::Stage2Complete {
                job_id,
                trials_completed: all_samples.len(),
                report: Box::new(stage1_report.clone()),
            });
            return Ok(stage1_report);
        }

        // Stage 2: remaining trials in cancelable parallel chunks
        let progress_cb = |done: usize| {
            on_progress(SimProgressEvent::Stage2Progress {
                job_id,
                trials_completed: done,
                trials_total: stage2_target,
                fraction: (done as f64 / stage2_target as f64).clamp(0.0, 1.0),
            });
        };

        self.run_trial_range_chunked(
            req,
            &plan,
            stage1_target..stage2_target,
            STAGE2_CHUNK_SIZE,
            token,
            &mut all_samples,
            Some(&progress_cb),
        )?;

        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }

        let mut final_report = aggregate_chain_trials(&self.catalog, req, &plan, &all_samples, 2);

        if matches!(req.mode, CalcMode::AfkSchedule) {
            let sched = req.effective_afk_schedule();
            final_report.afk_schedule_report = Some(optimize_afk_schedule_for_chain(
                &self.catalog,
                req,
                &sched,
                Some(&self.cache),
                token,
            )?);
        }

        // Final guard so a cancelled job NEVER emits Stage2Complete
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }

        on_progress(SimProgressEvent::Stage2Complete {
            job_id,
            trials_completed: all_samples.len(),
            report: Box::new(final_report.clone()),
        });

        Ok(final_report)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_trial_range_chunked(
        &self,
        req: &ChainRequest,
        plan: &crate::chain::ResolvedDagPlan,
        range: std::ops::Range<usize>,
        chunk_size: usize,
        token: &SimJobToken,
        dest: &mut Vec<ChainTrialSample>,
        on_chunk_done: Option<&dyn Fn(usize)>,
    ) -> Result<(), SimError> {
        let mut cursor = range.start;
        while cursor < range.end {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            let chunk_end = (cursor + chunk_size).min(range.end);
            let chunk_res: Result<Vec<ChainTrialSample>, SimError> = (cursor..chunk_end)
                .into_par_iter()
                .map(|trial_idx| {
                    if token.is_cancelled() {
                        return Err(SimError::Cancelled);
                    }
                    let seed = req
                        .seed
                        .wrapping_add((trial_idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                    Ok(simulate_chain_trial(
                        &self.catalog,
                        req,
                        plan,
                        Some(&self.cache),
                        seed,
                        trial_idx == 0,
                    ))
                })
                .collect();

            let mut chunk_samples = chunk_res?;
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            dest.append(&mut chunk_samples);
            cursor = chunk_end;

            if let Some(cb) = on_chunk_done {
                cb(dest.len());
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
            }
        }
        Ok(())
    }

    /// Evaluates every eligible alternative acquisition source for the node at `node_path` in
    /// parallel using Stage-1 Common Random Numbers, returning exact `Δ Time`, `Δ Target XP/hr`,
    /// `Δ Total XP/hr`, `Δ Net GP/hr`, and `Δ Death %` relative to the current selection.
    pub fn preview_node_alternatives(
        &self,
        req: &ChainRequest,
        node_path: &[String],
        token: &SimJobToken,
    ) -> Result<Vec<AlternativePreview>, SimError> {
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }

        let baseline_plan = resolve_dag_plan(&self.catalog, req, Some(&self.cache))
            .map_err(SimError::InvalidTarget)?;
        let target_node = find_plan_node_by_path(&baseline_plan, node_path)
            .ok_or_else(|| SimError::InvalidNodePath(node_path.join("/")))?;

        let target_item_id = target_node.item_id.clone();
        let target_path_key = target_node.node_path_key.clone();
        let target_path_vec = target_node.node_path.clone();
        let current_source_id = target_node.source_id.clone();
        let is_currency = target_node.is_currency;

        let preview_trials = req.stage1_trials.clamp(1, 150);

        let mut base_req = req.clone();
        base_req.stage1_trials = preview_trials;
        base_req.stage2_trials = preview_trials;

        let mut base_samples = Vec::with_capacity(preview_trials);
        self.run_trial_range_chunked(
            &base_req,
            &baseline_plan,
            0..preview_trials,
            STAGE1_CHUNK_SIZE,
            token,
            &mut base_samples,
            None,
        )?;
        let baseline_report =
            aggregate_chain_trials(&self.catalog, &base_req, &baseline_plan, &base_samples, 1);

        let candidates = if is_currency {
            self.catalog.acquisition_index.sources_for_currency(
                &target_item_id,
                &req.profile,
                req.preview_locked,
            )
        } else {
            self.catalog.acquisition_index.sources_for_item(
                &target_item_id,
                &req.profile,
                req.preview_locked,
            )
        };

        let filtered: Vec<_> = candidates
            .into_iter()
            .filter(|c| {
                if c.source_id == current_source_id {
                    return true;
                }
                if matches!(
                    c.kind,
                    SourceKind::QuestReward { .. } | SourceKind::MasteryGuildReward { .. }
                ) {
                    return false;
                }
                if matches!(
                    &c.kind,
                    SourceKind::Gathering { recipe_id, .. }
                        if recipe_id == "MelvorBase:MiningGlobalBonus"
                ) {
                    return false;
                }
                if matches!(
                    &c.kind,
                    SourceKind::Passive { skill_id, recipe_id }
                        if skill_id == "MelvorBase:Farming"
                            && self
                                .catalog
                                .farming_recipes
                                .get(recipe_id)
                                .is_some_and(|r| r.category == DISABLED_DISTILLERY_CATEGORY)
                ) {
                    return false;
                }
                if !is_currency {
                    let lo = c
                        .skill_id
                        .as_deref()
                        .map(|sid| req.profile.loadout_for_skill(sid))
                        .unwrap_or_default();
                    if !source_can_produce_item(
                        &self.catalog,
                        &req.profile,
                        &lo,
                        &c.kind,
                        &target_item_id,
                    ) {
                        return false;
                    }
                }
                true
            })
            .collect();

        let previews_res: Result<Vec<AlternativePreview>, SimError> = filtered
            .into_par_iter()
            .map(|cand| {
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
                let is_current = cand.source_id == current_source_id;
                if is_current {
                    let cur_cycle =
                        find_report_node_by_path(&baseline_report.root, &target_path_vec)
                            .is_some_and(|n| n.cycle_detected);
                    return Ok(AlternativePreview {
                        source_id: cand.source_id,
                        source_kind: cand.kind,
                        label: cand.label,
                        skill_id: cand.skill_id,
                        requirement_status: cand.status,
                        is_current_selection: true,
                        cycle_detected: cur_cycle,
                        active_hours: baseline_report.active_hours,
                        passive_wall_hours: baseline_report.passive_wall_hours,
                        denominator_hours: baseline_report.denominator_hours,
                        effective_target_xp_per_hr: baseline_report.effective_target_xp_per_hr,
                        total_combined_xp_per_hr: baseline_report.total_combined_xp_per_hr,
                        true_net_gp_per_hr: baseline_report.true_net_gp_per_hr,
                        death_probability: baseline_report.death_probability,
                        delta: MetricDelta::default(),
                    });
                }

                let mut alt_req = base_req.clone();
                let mut ov = alt_req
                    .node_overrides
                    .get(&target_path_key)
                    .cloned()
                    .unwrap_or_default();
                ov.source_id = Some(cand.source_id.clone());
                alt_req.node_overrides.insert(target_path_key.clone(), ov);

                let alt_plan = resolve_dag_plan(&self.catalog, &alt_req, Some(&self.cache))
                    .map_err(SimError::InvalidTarget)?;
                let mut alt_samples = Vec::with_capacity(preview_trials);
                for trial_idx in 0..preview_trials {
                    if token.is_cancelled() {
                        return Err(SimError::Cancelled);
                    }
                    let seed = alt_req
                        .seed
                        .wrapping_add((trial_idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                    alt_samples.push(simulate_chain_trial(
                        &self.catalog,
                        &alt_req,
                        &alt_plan,
                        Some(&self.cache),
                        seed,
                        false,
                    ));
                }
                let alt_report =
                    aggregate_chain_trials(&self.catalog, &alt_req, &alt_plan, &alt_samples, 1);
                let cycle_detected = find_report_node_by_path(&alt_report.root, &target_path_vec)
                    .is_some_and(|n| n.cycle_detected);
                let delta = MetricDelta::between(&alt_report, &baseline_report);

                Ok(AlternativePreview {
                    source_id: cand.source_id,
                    source_kind: cand.kind,
                    label: cand.label,
                    skill_id: cand.skill_id,
                    requirement_status: cand.status,
                    is_current_selection: false,
                    cycle_detected,
                    active_hours: alt_report.active_hours,
                    passive_wall_hours: alt_report.passive_wall_hours,
                    denominator_hours: alt_report.denominator_hours,
                    effective_target_xp_per_hr: alt_report.effective_target_xp_per_hr,
                    total_combined_xp_per_hr: alt_report.total_combined_xp_per_hr,
                    true_net_gp_per_hr: alt_report.true_net_gp_per_hr,
                    death_probability: alt_report.death_probability,
                    delta,
                })
            })
            .collect();

        let mut previews = previews_res?;
        previews.sort_by(|a, b| {
            b.is_current_selection
                .cmp(&a.is_current_selection)
                .then_with(|| {
                    b.requirement_status
                        .is_unlocked()
                        .cmp(&a.requirement_status.is_unlocked())
                })
                .then_with(|| {
                    let sa = preview_sort_score(a, req.objective);
                    let sb = preview_sort_score(b, req.objective);
                    sb.total_cmp(&sa)
                })
                .then_with(|| a.source_id.cmp(&b.source_id))
        });

        Ok(previews)
    }

    /// Streams ranked unlocked methods for `skill_id` (or all live skills when `None`) using
    /// `self.default_profile`, strictly excluding Tier-1 disabled features (`FiremakingBonfire`,
    /// `Distillery`, etc.).
    pub fn rank_skill_methods(
        &self,
        skill_id: Option<&str>,
        objective: ObjectiveMetric,
        schedule_aware: bool,
        token: &SimJobToken,
        on_batch: impl Fn(Vec<SkillRankingRow>),
    ) -> Result<Vec<SkillRankingRow>, SimError> {
        self.rank_skill_methods_for_profile(
            &self.default_profile,
            skill_id,
            objective,
            schedule_aware,
            false,
            token,
            on_batch,
        )
    }

    /// Profile-parameterized variant of [`Self::rank_skill_methods`] for Tauri v2 IPC.
    #[allow(clippy::too_many_arguments)]
    pub fn rank_skill_methods_for_profile(
        &self,
        profile: &PlayerProfile,
        skill_id: Option<&str>,
        objective: ObjectiveMetric,
        schedule_aware: bool,
        preview_locked: bool,
        token: &SimJobToken,
        on_batch: impl Fn(Vec<SkillRankingRow>),
    ) -> Result<Vec<SkillRankingRow>, SimError> {
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }

        let candidates = self.enumerate_ranking_candidates(profile, skill_id, preview_locked);
        let mut all_rows: Vec<SkillRankingRow> = Vec::with_capacity(candidates.len());
        let use_schedule = schedule_aware || objective == ObjectiveMetric::BestAfkSchedule;
        let eval_schedule = if profile.afk_schedule.is_continuous() {
            AfkSchedule::SingleWindow {
                hours: 24.0,
                offline_cap_hours: profile.offline_cap_hours,
            }
        } else {
            profile.afk_schedule.clone()
        };

        for chunk in candidates.chunks(RANKING_BATCH_SIZE) {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            let batch_res: Result<Vec<SkillRankingRow>, SimError> = chunk
                .par_iter()
                .map(|cand| {
                    if token.is_cancelled() {
                        return Err(SimError::Cancelled);
                    }
                    self.evaluate_ranking_candidate(
                        profile,
                        cand,
                        objective,
                        use_schedule,
                        &eval_schedule,
                        preview_locked,
                        token,
                    )
                })
                .collect();

            let mut batch = batch_res?;
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            batch.sort_by(|a, b| {
                b.rank_score
                    .total_cmp(&a.rank_score)
                    .then_with(|| a.target_id.cmp(&b.target_id))
            });
            on_batch(batch.clone());
            all_rows.extend(batch);
        }

        all_rows.sort_by(|a, b| {
            b.rank_score
                .total_cmp(&a.rank_score)
                .then_with(|| a.target_id.cmp(&b.target_id))
        });

        Ok(all_rows)
    }

    /// Target-contextual 1-click "Auto-Equip Best Owned" optimizer evaluating owned Equipment +
    /// Toolbelt slots and all 42 Equipment Set Bonuses explicitly against `target`.
    pub fn auto_equip_best_owned(
        &self,
        profile: &PlayerProfile,
        target: &AutoEquipTarget,
        goal: AutoEquipGoal,
        include_consumables: bool,
    ) -> AutoEquipResult {
        crate::optimizer::auto_equip_best_owned(
            &self.catalog,
            profile,
            target,
            goal,
            include_consumables,
            Some(&self.cache),
        )
    }

    /// Runs the deep-dive Combat & Auto-Eat Lab simulation in parallel via Rayon with immediate
    /// `SimJobToken` cancellation and 24-bin outcome distributions.
    pub fn run_combat_lab(
        &self,
        req: &CombatLabRequest,
        token: &SimJobToken,
    ) -> Result<CombatLabReport, SimError> {
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }

        let loadout = req
            .loadout_override
            .clone()
            .unwrap_or_else(|| match &req.target {
                CombatTarget::Enemy(eid) | CombatTarget::EnemyInArea { enemy_id: eid, .. } => {
                    req.profile.loadout_for_enemy(eid)
                }
                CombatTarget::Dungeon(_) | CombatTarget::SlayerMaster(_) => {
                    req.profile.loadout_for_skill("MelvorBase:Combat")
                }
            });

        let mut encounter_summary = None;
        let mut dungeon_waves = Vec::new();
        let mut pre_lethal_warning = false;
        match &req.target {
            CombatTarget::Enemy(eid) => {
                if !self.catalog.enemies.contains_key(eid) {
                    return Err(SimError::InvalidTarget(format!("unknown enemy `{eid}`")));
                }
                encounter_summary = build_encounter_summary(
                    &self.catalog,
                    &req.profile,
                    &loadout,
                    eid,
                    None,
                    req.fighting_slayer_task,
                );
            }
            CombatTarget::EnemyInArea { enemy_id, area_id } => {
                if !self.catalog.enemies.contains_key(enemy_id) {
                    return Err(SimError::InvalidTarget(format!(
                        "unknown enemy `{enemy_id}`"
                    )));
                }
                encounter_summary = build_encounter_summary(
                    &self.catalog,
                    &req.profile,
                    &loadout,
                    enemy_id,
                    Some(area_id),
                    req.fighting_slayer_task,
                );
            }
            CombatTarget::Dungeon(did) => {
                let d =
                    self.catalog.dungeons.get(did).ok_or_else(|| {
                        SimError::InvalidTarget(format!("unknown dungeon `{did}`"))
                    })?;
                for (w_idx, wave) in d.waves.iter().enumerate() {
                    let mut wave_pushed = false;
                    for enemy_entry in &wave.enemies {
                        if let Some(sum) = build_encounter_summary(
                            &self.catalog,
                            &req.profile,
                            &loadout,
                            &enemy_entry.enemy_id,
                            Some(did),
                            false,
                        ) {
                            pre_lethal_warning |= sum.lethal_oneshot_warning;
                            if !wave_pushed {
                                let enemy_name =
                                    self.catalog.enemies.get(&enemy_entry.enemy_id).map_or_else(
                                        || enemy_entry.enemy_id.clone(),
                                        |e| e.display_name.clone(),
                                    );
                                if encounter_summary.is_none() {
                                    encounter_summary = Some(sum.clone());
                                }
                                dungeon_waves.push(DungeonWaveSummary {
                                    wave_index: w_idx,
                                    enemy_id: enemy_entry.enemy_id.clone(),
                                    enemy_name,
                                    count: wave.count,
                                    encounter_summary: sum,
                                });
                                wave_pushed = true;
                            }
                        }
                    }
                }
            }
            CombatTarget::SlayerMaster(mid) => {
                if !self.catalog.slayer_masters.contains_key(mid) {
                    return Err(SimError::InvalidTarget(format!(
                        "unknown slayer master `{mid}`"
                    )));
                }
            }
        }

        let trials = req.trials.max(1);
        let duration_h = req.duration_hours.max(0.05);
        let cfg = CombatSimConfig {
            progression_mode: req.progression_mode,
            stop_on_death: true,
            max_duration_hours: duration_h + 1.0,
            fighting_slayer_task: req.fighting_slayer_task,
            slayer_master_id: req.slayer_master_id.clone(),
            time_weather: req.time_weather.clone(),
            ..CombatSimConfig::default()
        };

        // Run Slayer Master vs standard Enemy/Dungeon trials in cancelable Rayon chunks
        let mut kph_vals = Vec::with_capacity(trials);
        let mut fph_vals = Vec::with_capacity(trials);
        let mut gp_vals = Vec::with_capacity(trials);

        let mut kills_per_hr_sum = 0.0;
        let mut clears_per_hr_sum = 0.0;
        let mut deaths_trials = 0usize;
        let mut food_death_trials = 0usize;
        let mut lethal_warning = pre_lethal_warning
            || encounter_summary
                .as_ref()
                .is_some_and(|s| s.lethal_oneshot_warning)
            || dungeon_waves
                .iter()
                .any(|w| w.encounter_summary.lethal_oneshot_warning);
        let mut ae_per_hr_sum = 0.0;
        let mut food_per_hr_sum = 0.0;
        let mut food_gp_hr_sum = 0.0;
        let mut prayer_hr_sum = 0.0;
        let mut ammo_hr_sum = 0.0;
        let mut cons_gp_hr_sum = 0.0;
        let mut gross_gp_hr_sum = 0.0;
        let mut slayer_coins_hr_sum = 0.0;
        let mut runes_hr_sum: BTreeMap<String, f64> = BTreeMap::new();
        let mut xp_hr_sum: BTreeMap<String, f64> = BTreeMap::new();
        let mut effects_hr_sum: BTreeMap<String, f64> = BTreeMap::new();
        let mut slayer_per_enemy: BTreeMap<String, SlayerEnemyBreakdown> = BTreeMap::new();
        let mut slayer_effective_block_cost: Option<u64> = None;
        let mut slayer_effective_reroll_cost: Option<u64> = None;
        let mut slayer_effective_extension_cost: Option<u64> = None;
        let mut slayer_min_task_length: Option<u32> = None;
        let mut slayer_max_task_length: Option<u32> = None;
        let mut final_stats: Option<AggregatedStats> = None;

        if let CombatTarget::SlayerMaster(mid) = &req.target {
            #[derive(Default)]
            struct SlayerEnemyAccum {
                enemy_id: String,
                area_id: String,
                tasks_assigned: f64,
                tasks_completed: f64,
                tasks_skipped: f64,
                tasks_extended: f64,
                kills: f64,
                elapsed_hours: f64,
                slayer_xp: f64,
                slayer_coins_gross: f64,
                deaths: f64,
            }

            let mut prof = req.profile.clone();
            prof.skill_loadouts
                .insert("MelvorBase:Combat".to_string(), loadout.clone());
            let mut stats_ctx = ModifierContext::for_combat().with_fighting_slayer_task(true);
            stats_ctx.slayer_master_id = Some(mid.clone());
            final_stats = Some(aggregate_stats(&self.catalog, &prof, &loadout, &stats_ctx));

            let mut slayer_enemy_accum: BTreeMap<String, SlayerEnemyAccum> = BTreeMap::new();

            let mut cursor = 0;
            while cursor < trials {
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
                let end = (cursor + STAGE1_CHUNK_SIZE).min(trials);
                let chunk = (cursor..end)
                    .into_par_iter()
                    .map(|idx| {
                        if token.is_cancelled() {
                            return Err(SimError::Cancelled);
                        }
                        let mut rng = Xoshiro256PlusPlus::seed_from_u64(
                            req.seed
                                .wrapping_add((idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
                        );
                        Ok(simulate_slayer_master_trial_with_config(
                            &self.catalog,
                            &prof,
                            mid,
                            SlayerStopCondition::DurationHours(duration_h),
                            Some(&self.cache),
                            &cfg,
                            &mut rng,
                        ))
                    })
                    .collect::<Result<Vec<_>, SimError>>()?;

                for r in chunk {
                    let h = r.elapsed_hours.max(1e-6);
                    kills_per_hr_sum += r.kills_per_hr;
                    clears_per_hr_sum += r.tasks_completed as f64 / h;
                    if r.deaths > 0 {
                        deaths_trials += 1;
                    }
                    lethal_warning |= r.lethal_oneshot_warning;
                    ae_per_hr_sum += r.auto_eat_triggers_per_hr;
                    food_per_hr_sum += r.food_per_hr;
                    prayer_hr_sum += r.prayer_points_per_hr;
                    slayer_coins_hr_sum += r.slayer_coins_per_hr;
                    let ammo_hr = r.ammo_consumed as f64 / h;
                    ammo_hr_sum += ammo_hr;

                    let mut gross_gp = 0.0;
                    for (iid, &q) in &r.items_looted {
                        gross_gp += q as f64 * item_sell_price_gp(&self.catalog, iid);
                    }
                    for (cid, &q) in &r.currency_looted {
                        if is_gp_currency(cid) {
                            gross_gp += q as f64;
                        }
                    }
                    let food_gp = loadout.food.as_ref().map_or(0.0, |f| {
                        r.food_consumed as f64
                            * item_opportunity_value_gp(&self.catalog, &f.item_id)
                    });
                    let mut cons_gp = food_gp;
                    if let Some(a) = &loadout.ammo {
                        cons_gp += r.ammo_consumed as f64
                            * item_opportunity_value_gp(&self.catalog, &a.item_id);
                    }
                    for (rid, &q) in &r.runes_consumed {
                        *runes_hr_sum.entry(rid.clone()).or_insert(0.0) += q as f64 / h;
                        cons_gp += q as f64 * item_opportunity_value_gp(&self.catalog, rid);
                    }
                    for (cid, &q) in &r.consumables_consumed {
                        cons_gp += q as f64 * item_opportunity_value_gp(&self.catalog, cid);
                    }
                    for (sid, &xp) in &r.xp_gained {
                        *xp_hr_sum.entry(sid.clone()).or_insert(0.0) += xp / h;
                    }
                    food_gp_hr_sum += food_gp / h;
                    cons_gp_hr_sum += cons_gp / h;
                    gross_gp_hr_sum += gross_gp / h;
                    kph_vals.push(r.kills_per_hr);
                    fph_vals.push(r.food_per_hr);
                    gp_vals.push((gross_gp - cons_gp) / h);
                    if slayer_effective_block_cost.is_none() && r.effective_block_cost > 0 {
                        slayer_effective_block_cost = Some(r.effective_block_cost);
                        slayer_effective_reroll_cost = Some(r.effective_reroll_cost);
                        slayer_effective_extension_cost = Some(r.effective_extension_cost);
                        slayer_min_task_length = Some(r.min_task_length);
                        slayer_max_task_length = Some(r.max_task_length);
                    }

                    for (eid, eb) in r.per_enemy {
                        let acc =
                            slayer_enemy_accum
                                .entry(eid)
                                .or_insert_with(|| SlayerEnemyAccum {
                                    enemy_id: eb.enemy_id.clone(),
                                    area_id: eb.area_id.clone(),
                                    ..SlayerEnemyAccum::default()
                                });
                        if acc.area_id.is_empty() {
                            acc.area_id = eb.area_id;
                        }
                        acc.tasks_assigned += eb.tasks_assigned as f64;
                        acc.tasks_completed += eb.tasks_completed as f64;
                        acc.tasks_skipped += eb.tasks_skipped as f64;
                        acc.tasks_extended += eb.tasks_extended as f64;
                        acc.kills += eb.kills as f64;
                        acc.elapsed_hours += eb.elapsed_hours;
                        acc.slayer_xp += eb.slayer_xp;
                        acc.slayer_coins_gross += eb.slayer_coins_gross as f64;
                        acc.deaths += eb.deaths as f64;
                    }
                }
                cursor = end;
            }

            let inv_n = 1.0 / (trials as f64);
            for (eid, acc) in slayer_enemy_accum {
                slayer_per_enemy.insert(
                    eid,
                    SlayerEnemyBreakdown {
                        enemy_id: acc.enemy_id,
                        area_id: acc.area_id,
                        tasks_assigned: (acc.tasks_assigned * inv_n).round() as u64,
                        tasks_completed: (acc.tasks_completed * inv_n).round() as u64,
                        tasks_skipped: (acc.tasks_skipped * inv_n).round() as u64,
                        tasks_extended: (acc.tasks_extended * inv_n).round() as u64,
                        kills: (acc.kills * inv_n).round() as u64,
                        elapsed_hours: acc.elapsed_hours * inv_n,
                        slayer_xp: acc.slayer_xp * inv_n,
                        slayer_coins_gross: (acc.slayer_coins_gross * inv_n).round() as u64,
                        deaths: (acc.deaths * inv_n).round() as u64,
                    },
                );
            }
        } else {
            let mut cursor = 0;
            while cursor < trials {
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
                let end = (cursor + STAGE1_CHUNK_SIZE).min(trials);
                let chunk = (cursor..end)
                    .into_par_iter()
                    .map(|idx| {
                        if token.is_cancelled() {
                            return Err(SimError::Cancelled);
                        }
                        let mut rng = Xoshiro256PlusPlus::seed_from_u64(
                            req.seed
                                .wrapping_add((idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
                        );
                        Ok(simulate_combat_trial_with_config(
                            &self.catalog,
                            &req.profile,
                            &loadout,
                            &req.target,
                            CombatStopCondition::DurationHours(duration_h),
                            Some(&self.cache),
                            &cfg,
                            &mut rng,
                        ))
                    })
                    .collect::<Result<Vec<_>, SimError>>()?;

                for r in chunk {
                    let h = r.elapsed_hours.max(1e-6);
                    kills_per_hr_sum += r.kills_per_hr;
                    clears_per_hr_sum += r.dungeon_clears_per_hr;
                    if r.deaths > 0 {
                        deaths_trials += 1;
                    }
                    if r.food_exhaustion_deaths > 0 {
                        food_death_trials += 1;
                    }
                    lethal_warning |= r.lethal_oneshot_warning;
                    ae_per_hr_sum += r.auto_eat_triggers_per_hr;
                    food_per_hr_sum += r.food_per_hr;
                    prayer_hr_sum += r.prayer_points_per_hr;
                    ammo_hr_sum += r.ammo_per_hr;

                    let mut gross_gp = 0.0;
                    for (iid, &q) in &r.items_looted {
                        gross_gp += q as f64 * item_sell_price_gp(&self.catalog, iid);
                    }
                    for (cid, &q) in &r.currency_looted {
                        if is_gp_currency(cid) {
                            gross_gp += q as f64;
                        }
                    }
                    let food_gp = loadout.food.as_ref().map_or(0.0, |f| {
                        r.food_consumed as f64
                            * item_opportunity_value_gp(&self.catalog, &f.item_id)
                    });
                    let mut cons_gp = food_gp;
                    if let Some(a) = &loadout.ammo {
                        cons_gp += r.ammo_consumed as f64
                            * item_opportunity_value_gp(&self.catalog, &a.item_id);
                    }
                    for (rid, &q) in &r.runes_consumed {
                        *runes_hr_sum.entry(rid.clone()).or_insert(0.0) += q as f64 / h;
                        cons_gp += q as f64 * item_opportunity_value_gp(&self.catalog, rid);
                    }
                    for (cid, &q) in &r.consumables_consumed {
                        cons_gp += q as f64 * item_opportunity_value_gp(&self.catalog, cid);
                    }
                    for (sid, &xp) in &r.xp_per_hr {
                        *xp_hr_sum.entry(sid.clone()).or_insert(0.0) += xp;
                    }
                    for (eid, &cnt) in &r.effects_applied {
                        *effects_hr_sum.entry(eid.clone()).or_insert(0.0) += cnt as f64 / h;
                    }
                    if final_stats.is_none() {
                        final_stats = Some(r.final_stats);
                    }

                    food_gp_hr_sum += food_gp / h;
                    cons_gp_hr_sum += cons_gp / h;
                    gross_gp_hr_sum += gross_gp / h;
                    kph_vals.push(r.kills_per_hr);
                    fph_vals.push(r.food_per_hr);
                    gp_vals.push((gross_gp - cons_gp) / h);
                }
                cursor = end;
            }
        }

        let n = trials as f64;
        let death_prob = deaths_trials as f64 / n;
        let runes_per_hr: BTreeMap<String, f64> =
            runes_hr_sum.into_iter().map(|(k, v)| (k, v / n)).collect();
        let total_runes_per_hr = runes_per_hr.values().sum();
        let xp_per_hr: BTreeMap<String, f64> =
            xp_hr_sum.into_iter().map(|(k, v)| (k, v / n)).collect();
        let total_xp_per_hr = xp_per_hr.values().sum();
        let effects_applied_per_hr: BTreeMap<String, f64> = effects_hr_sum
            .into_iter()
            .map(|(k, v)| (k, v / n))
            .collect();
        let gross_loot_gp_per_hr = gross_gp_hr_sum / n;
        let consumable_gp_cost_per_hr = cons_gp_hr_sum / n;

        Ok(CombatLabReport {
            target: req.target.clone(),
            trials_completed: trials,
            loadout_used: loadout,
            encounter_summary,
            dungeon_waves,
            kills_per_hr: kills_per_hr_sum / n,
            dungeon_clears_per_hr: clears_per_hr_sum / n,
            death_probability: death_prob,
            survival_probability: (1.0 - death_prob).clamp(0.0, 1.0),
            lethal_oneshot_warning: lethal_warning,
            food_exhaustion_death_rate: food_death_trials as f64 / n,
            auto_eat_triggers_per_hr: ae_per_hr_sum / n,
            food_per_hr: food_per_hr_sum / n,
            food_gp_cost_per_hr: food_gp_hr_sum / n,
            prayer_points_per_hr: prayer_hr_sum / n,
            runes_per_hr,
            total_runes_per_hr,
            ammo_per_hr: ammo_hr_sum / n,
            consumable_gp_cost_per_hr,
            gross_loot_gp_per_hr,
            net_gp_per_hr: gross_loot_gp_per_hr - consumable_gp_cost_per_hr,
            xp_per_hr,
            total_xp_per_hr,
            slayer_coins_per_hr: slayer_coins_hr_sum / n,
            effects_applied_per_hr,
            kills_per_hr_dist: compute_distribution_summary(&kph_vals),
            food_per_hr_dist: compute_distribution_summary(&fph_vals),
            net_gp_per_hr_dist: compute_distribution_summary(&gp_vals),
            final_stats: final_stats.unwrap_or_default(),
            slayer_per_enemy,
            slayer_effective_block_cost,
            slayer_effective_reroll_cost,
            slayer_effective_extension_cost,
            slayer_min_task_length,
            slayer_max_task_length,
        })
    }

    /// Auto-balances `req` across `schedule` (`24h` or repeating multi-block `[6h, 6h, 12h]`),
    /// minimizing wasted idle hours and flagging P90 safety stock shortfalls.
    pub fn optimize_afk_schedule(
        &self,
        req: &ChainRequest,
        schedule: &AfkSchedule,
        token: &SimJobToken,
    ) -> Result<AfkScheduleReport, SimError> {
        optimize_afk_schedule_for_chain(&self.catalog, req, schedule, Some(&self.cache), token)
    }

    // ==================== Ranking Enumeration & Evaluation ====================

    fn enumerate_ranking_candidates(
        &self,
        profile: &PlayerProfile,
        skill_filter: Option<&str>,
        preview_locked: bool,
    ) -> Vec<RankingCandidate> {
        let lookup = self.catalog.acquisition_index.lookup();
        let want = |sid: &str| skill_filter.is_none_or(|f| f == sid);
        let mut out = Vec::new();

        let mut push_if_allowed = |cand: RankingCandidate| {
            if preview_locked || cand.requirement_status.is_unlocked() {
                out.push(cand);
            }
        };

        if want("MelvorBase:Woodcutting") {
            for r in self.catalog.woodcutting_recipes.values() {
                let status = evaluate_requirements_with_lookup(&r.requirements, profile, lookup);
                push_if_allowed(RankingCandidate {
                    target: ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
                        recipe_id: r.id.clone(),
                    }),
                    skill_id: "MelvorBase:Woodcutting".to_string(),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    icon: r.icon.clone(),
                    requirement_status: status,
                });
            }
        }
        if want("MelvorBase:Mining") {
            for r in self.catalog.mining_recipes.values() {
                let status = evaluate_requirements_with_lookup(&r.requirements, profile, lookup);
                push_if_allowed(RankingCandidate {
                    target: ChainTarget::SkillAction(SkillActionTarget::Mining {
                        recipe_id: r.id.clone(),
                    }),
                    skill_id: "MelvorBase:Mining".to_string(),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    icon: r.icon.clone(),
                    requirement_status: status,
                });
            }
        }
        if want("MelvorBase:Fishing") {
            for r in self.catalog.fishing_recipes.values() {
                let status = evaluate_requirements_with_lookup(&r.requirements, profile, lookup);
                push_if_allowed(RankingCandidate {
                    target: ChainTarget::SkillAction(SkillActionTarget::Fishing {
                        recipe_id: r.id.clone(),
                        priority_product_id: None,
                    }),
                    skill_id: "MelvorBase:Fishing".to_string(),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    icon: r.icon.clone(),
                    requirement_status: status,
                });
            }
        }
        for r in self.catalog.artisan_recipes.values() {
            if !want(&r.skill_id) {
                continue;
            }
            let status = evaluate_requirements_with_lookup(&r.requirements, profile, lookup);
            push_if_allowed(RankingCandidate {
                target: ChainTarget::SkillAction(SkillActionTarget::Artisan {
                    skill_id: r.skill_id.clone(),
                    recipe_id: r.id.clone(),
                    alternative_reward_mode_id: None,
                }),
                skill_id: r.skill_id.clone(),
                target_id: r.id.clone(),
                display_name: r.display_name.clone(),
                icon: r.icon.clone(),
                requirement_status: status,
            });
        }
        if want("MelvorBase:Cooking") {
            for r in self.catalog.cooking_recipes.values() {
                let status = evaluate_requirements_with_lookup(&r.requirements, profile, lookup);
                push_if_allowed(RankingCandidate {
                    target: ChainTarget::SkillAction(SkillActionTarget::Cooking {
                        recipe_id: r.id.clone(),
                    }),
                    skill_id: "MelvorBase:Cooking".to_string(),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    icon: r.icon.clone(),
                    requirement_status: status,
                });
            }
        }
        if want("MelvorBase:Herblore") {
            for r in self.catalog.herblore_recipes.values() {
                let status = evaluate_requirements_with_lookup(&r.requirements, profile, lookup);
                push_if_allowed(RankingCandidate {
                    target: ChainTarget::SkillAction(SkillActionTarget::Herblore {
                        recipe_id: r.id.clone(),
                    }),
                    skill_id: "MelvorBase:Herblore".to_string(),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    icon: r.icon.clone(),
                    requirement_status: status,
                });
            }
        }
        if want("MelvorBase:Firemaking") {
            // Strictly live `firemaking_recipes` ONLY — never `firemaking_bonfires`!
            for r in self.catalog.firemaking_recipes.values() {
                let status = evaluate_requirements_with_lookup(&r.requirements, profile, lookup);
                push_if_allowed(RankingCandidate {
                    target: ChainTarget::SkillAction(SkillActionTarget::Firemaking {
                        recipe_id: r.id.clone(),
                    }),
                    skill_id: "MelvorBase:Firemaking".to_string(),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    icon: r.icon.clone(),
                    requirement_status: status,
                });
            }
        }
        if want("MelvorBase:Hunting") {
            for a in self.catalog.hunting_animals.values() {
                let status = evaluate_requirements_with_lookup(&a.requirements, profile, lookup);
                push_if_allowed(RankingCandidate {
                    target: ChainTarget::SkillAction(SkillActionTarget::Hunting {
                        animal_id: a.id.clone(),
                    }),
                    skill_id: "MelvorBase:Hunting".to_string(),
                    target_id: a.id.clone(),
                    display_name: a.display_name.clone(),
                    icon: a.icon.clone(),
                    requirement_status: status,
                });
            }
        }
        if want("MelvorBase:Agility") {
            for c in self.catalog.agility_courses.values() {
                let Some(path_id) = c.paths.first() else {
                    continue;
                };
                let status = evaluate_requirements_with_lookup(&c.requirements, profile, lookup);
                push_if_allowed(RankingCandidate {
                    target: ChainTarget::SkillAction(SkillActionTarget::Agility {
                        course_id: c.id.clone(),
                        path_id: path_id.clone(),
                    }),
                    skill_id: "MelvorBase:Agility".to_string(),
                    target_id: c.id.clone(),
                    display_name: c.display_name.clone(),
                    icon: c.icon.clone(),
                    requirement_status: status,
                });
            }
        }
        if want("MelvorBase:Thieving") {
            for r in self.catalog.thieving_recipes.values() {
                let status = evaluate_requirements_with_lookup(&r.requirements, profile, lookup);
                push_if_allowed(RankingCandidate {
                    target: ChainTarget::SkillAction(SkillActionTarget::Thieving {
                        recipe_id: r.id.clone(),
                    }),
                    skill_id: "MelvorBase:Thieving".to_string(),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    icon: r.icon.clone(),
                    requirement_status: status,
                });
            }
        }
        if want("MelvorBase:Astrology") {
            for c in self.catalog.astrology_constellations.values() {
                let status = evaluate_requirements_with_lookup(&c.requirements, profile, lookup);
                push_if_allowed(RankingCandidate {
                    target: ChainTarget::SkillAction(SkillActionTarget::Astrology {
                        constellation_id: c.id.clone(),
                    }),
                    skill_id: "MelvorBase:Astrology".to_string(),
                    target_id: c.id.clone(),
                    display_name: c.display_name.clone(),
                    icon: c.icon.clone(),
                    requirement_status: status,
                });
            }
        }
        if want("MelvorBase:Farming") {
            for r in self.catalog.farming_recipes.values() {
                if r.category == DISABLED_DISTILLERY_CATEGORY {
                    continue;
                }
                let status = evaluate_requirements_with_lookup(&r.requirements, profile, lookup);
                push_if_allowed(RankingCandidate {
                    target: ChainTarget::Passive(PassiveTarget::Farming {
                        recipe_id: r.id.clone(),
                    }),
                    skill_id: "MelvorBase:Farming".to_string(),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    icon: r.icon.clone(),
                    requirement_status: status,
                });
            }
            for r in self.catalog.grain_mill_recipes.values() {
                let status = evaluate_requirements_with_lookup(&r.requirements, profile, lookup);
                push_if_allowed(RankingCandidate {
                    target: ChainTarget::Passive(PassiveTarget::GrainMill {
                        recipe_id: r.id.clone(),
                    }),
                    skill_id: "MelvorBase:Farming".to_string(),
                    target_id: r.id.clone(),
                    display_name: r.display_name.clone(),
                    icon: r.icon.clone(),
                    requirement_status: status,
                });
            }
        }
        if want("MelvorBase:Ranching") {
            for a in self.catalog.ranching_animals.values() {
                let status = evaluate_requirements_with_lookup(&a.requirements, profile, lookup);
                push_if_allowed(RankingCandidate {
                    target: ChainTarget::Passive(PassiveTarget::Ranching {
                        animal_id: a.id.clone(),
                        target_item_id: None,
                    }),
                    skill_id: "MelvorBase:Ranching".to_string(),
                    target_id: a.id.clone(),
                    display_name: a.display_name.clone(),
                    icon: a.icon.clone(),
                    requirement_status: status,
                });
            }
        }
        if want("MelvorBase:Combat") {
            for area in self.catalog.combat_areas.values() {
                let area_status =
                    evaluate_requirements_with_lookup(&area.unlock_requirements, profile, lookup);
                for eid in &area.enemies {
                    let Some(e) = self.catalog.enemies.get(eid) else {
                        continue;
                    };
                    let status = if area_status.is_unlocked() {
                        evaluate_requirements_with_lookup(&e.requirements, profile, lookup)
                    } else {
                        area_status.clone()
                    };
                    push_if_allowed(RankingCandidate {
                        target: ChainTarget::Combat(CombatTarget::EnemyInArea {
                            enemy_id: e.id.clone(),
                            area_id: area.id.clone(),
                        }),
                        skill_id: "MelvorBase:Combat".to_string(),
                        target_id: e.id.clone(),
                        display_name: e.display_name.clone(),
                        icon: e.icon.clone(),
                        requirement_status: status,
                    });
                }
            }
            for d in self.catalog.dungeons.values() {
                let status =
                    evaluate_requirements_with_lookup(&d.unlock_requirements, profile, lookup);
                push_if_allowed(RankingCandidate {
                    target: ChainTarget::Combat(CombatTarget::Dungeon(d.id.clone())),
                    skill_id: "MelvorBase:Combat".to_string(),
                    target_id: d.id.clone(),
                    display_name: d.display_name.clone(),
                    icon: d.icon.clone(),
                    requirement_status: status,
                });
            }
        }
        if want("MelvorBase:Slayer") {
            for m in self.catalog.slayer_masters.values() {
                let status =
                    evaluate_requirements_with_lookup(&m.unlock_requirements, profile, lookup);
                push_if_allowed(RankingCandidate {
                    target: ChainTarget::Combat(CombatTarget::SlayerMaster(m.id.clone())),
                    skill_id: "MelvorBase:Slayer".to_string(),
                    target_id: m.id.clone(),
                    display_name: m.display_name.clone(),
                    icon: m.icon.clone(),
                    requirement_status: status,
                });
            }
        }

        out
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_ranking_candidate(
        &self,
        profile: &PlayerProfile,
        cand: &RankingCandidate,
        objective: ObjectiveMetric,
        use_schedule: bool,
        eval_schedule: &AfkSchedule,
        preview_locked: bool,
        token: &SimJobToken,
    ) -> Result<SkillRankingRow, SimError> {
        let mut req = ChainRequest::new(profile.clone(), cand.target.clone());
        req.mode = CalcMode::SteadyState;
        req.objective = objective;
        req.preview_locked = preview_locked;
        req.target_skill_id = Some(cand.skill_id.clone());
        if matches!(cand.target, ChainTarget::Passive(_)) {
            req.denominator = RateDenominator::WallClockMax;
        }
        if use_schedule {
            req.afk_schedule = Some(eval_schedule.clone());
        } else {
            req.afk_schedule = Some(AfkSchedule::Continuous);
        }
        req.stage1_trials = 12;
        req.stage2_trials = 12;

        let plan = resolve_dag_plan(&self.catalog, &req, Some(&self.cache))
            .map_err(SimError::InvalidTarget)?;
        let mut samples = Vec::with_capacity(req.stage1_trials);
        for t in 0..req.stage1_trials {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            samples.push(simulate_chain_trial(
                &self.catalog,
                &req,
                &plan,
                Some(&self.cache),
                req.seed
                    .wrapping_add((t as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
                false,
            ));
        }
        let rep = aggregate_chain_trials(&self.catalog, &req, &plan, &samples, 1);

        let kills_per_hr =
            if matches!(cand.target, ChainTarget::Combat(_)) && rep.active_hours > 1e-9 {
                Some(rep.root.actions_completed / rep.active_hours)
            } else {
                None
            };

        let mut afk_xp_per_day = None;
        let mut afk_net_gp_per_day = None;
        let mut afk_idle_waste_fraction = None;
        let mut afk_stall_warning = false;

        if use_schedule {
            if matches!(cand.target, ChainTarget::Passive(_)) {
                // Purely passive target already aligned to `eval_schedule` above; derive daily
                // projections strictly from wall-clock hours `max(active_hours, passive_wall_hours)`.
                let wall_h = rep.active_hours.max(rep.passive_wall_hours);
                if wall_h > 1e-9 {
                    let target_xp = rep
                        .xp_by_skill
                        .get(&cand.skill_id)
                        .copied()
                        .unwrap_or_else(|| rep.xp_by_skill.values().sum());
                    let net_gp = rep.output_gp + rep.byproduct_gp
                        - rep.direct_gp
                        - rep.banked_gp
                        - rep.gp_non_self_farmed_consumables;
                    afk_xp_per_day = Some((target_xp / wall_h) * 24.0);
                    afk_net_gp_per_day = Some((net_gp / wall_h) * 24.0);
                } else {
                    afk_xp_per_day = Some(0.0);
                    afk_net_gp_per_day = Some(0.0);
                }
                afk_idle_waste_fraction = Some(0.0);
                afk_stall_warning = false;
            } else {
                let mut sreq = req.clone();
                sreq.stage1_trials = 8;
                if let Ok(srep) = optimize_afk_schedule_for_chain(
                    &self.catalog,
                    &sreq,
                    eval_schedule,
                    Some(&self.cache),
                    token,
                ) {
                    afk_xp_per_day = Some(srep.true_xp_per_day);
                    afk_net_gp_per_day = Some(srep.true_net_gp_per_day);
                    afk_idle_waste_fraction = Some(srep.idle_waste_fraction);
                    afk_stall_warning =
                        srep.idle_waste_fraction > 0.05 || srep.max_death_probability > 0.0;
                }
            }
        }

        let rank_score = match objective {
            ObjectiveMetric::TrueNetGpPerHr => rep.true_net_gp_per_hr,
            ObjectiveMetric::EffectiveTargetXpPerHr => rep.effective_target_xp_per_hr,
            ObjectiveMetric::TotalXpPerHr => rep.total_combined_xp_per_hr,
            ObjectiveMetric::FastestTime => -rep.denominator_hours,
            ObjectiveMetric::BestAfkSchedule => {
                let day_xp = afk_xp_per_day.unwrap_or(rep.effective_target_xp_per_hr * 24.0);
                let day_gp = afk_net_gp_per_day.unwrap_or(rep.true_net_gp_per_hr * 24.0);
                let waste_pen = afk_idle_waste_fraction.unwrap_or(0.0) * 1e6;
                let death_pen = rep.death_probability * 1e9;
                day_xp + day_gp - waste_pen - death_pen
            }
        };

        Ok(SkillRankingRow {
            target: cand.target.clone(),
            skill_id: cand.skill_id.clone(),
            target_id: cand.target_id.clone(),
            display_name: cand.display_name.clone(),
            icon: cand.icon.clone(),
            requirement_status: cand.requirement_status.clone(),
            true_net_gp_per_hr: rep.true_net_gp_per_hr,
            effective_target_xp_per_hr: rep.effective_target_xp_per_hr,
            total_combined_xp_per_hr: rep.total_combined_xp_per_hr,
            step_only_xp_per_hr: rep.step_only_xp_per_hr,
            step_only_gp_per_hr: rep.step_only_gp_per_hr,
            kills_per_hr,
            death_probability: rep.death_probability,
            lethal_oneshot_warning: rep.lethal_oneshot_warning,
            active_hours: rep.active_hours,
            passive_wall_hours: rep.passive_wall_hours,
            afk_xp_per_day,
            afk_net_gp_per_day,
            afk_idle_waste_fraction,
            afk_stall_warning,
            rank_score,
        })
    }
}

struct RankingCandidate {
    target: ChainTarget,
    skill_id: String,
    target_id: String,
    display_name: String,
    icon: String,
    requirement_status: RequirementStatus,
}

fn find_report_node_by_path<'a>(root: &'a NodeReport, path: &[String]) -> Option<&'a NodeReport> {
    if root.node_path == path {
        return Some(root);
    }
    for c in &root.children {
        if let Some(found) = find_report_node_by_path(c, path) {
            return Some(found);
        }
    }
    None
}

fn preview_sort_score(p: &AlternativePreview, objective: ObjectiveMetric) -> f64 {
    match objective {
        ObjectiveMetric::TrueNetGpPerHr => p.true_net_gp_per_hr,
        ObjectiveMetric::EffectiveTargetXpPerHr => p.effective_target_xp_per_hr,
        ObjectiveMetric::TotalXpPerHr => p.total_combined_xp_per_hr,
        ObjectiveMetric::FastestTime => -p.denominator_hours,
        ObjectiveMetric::BestAfkSchedule => {
            p.true_net_gp_per_hr + p.effective_target_xp_per_hr - p.death_probability * 1e9
        }
    }
}
