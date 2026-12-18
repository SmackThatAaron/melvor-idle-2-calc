use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use mi2_data::GameCatalog;
use mi2_data::acquisition::SourceKind;
use mi2_data::profile::{
    AfkSchedule, DepletionMode, PlayerProfile, SkillLoadout, TimeWeatherConfig,
};
use mi2_data::requirements::{
    Requirement, RequirementLookup, RequirementStatus, UnmetRequirement, evaluate_requirements,
    evaluate_requirements_with_lookup,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::chain::{
    ActiveBuffSummary, ActivityDropSummary, CalcMode, ChainRequest, ChainSimulationReport,
    ChainTarget, ChainTrialSample, DistributionSummary, MetricDelta, NodeReport, ObjectiveMetric,
    RateDenominator, aggregate_chain_trials, compute_distribution_summary,
    estimate_direct_bank_craft_limit, find_plan_node_by_path, is_gp_currency,
    item_opportunity_value_gp, item_sell_price_gp, resolve_dag_plan, simulate_chain_trial,
    source_can_produce_item,
};
use crate::combat::tick::{
    ActiveConsumableMask, build_fight_snapshot, find_enemy_area, summarize_snapshot,
};
use crate::combat::{
    CombatEncounterSummary, CombatSimConfig, CombatStopCondition, CombatTarget, MicroBracketCache,
    SlayerStopCondition, simulate_combat_trial_with_config,
    simulate_slayer_master_trial_with_config,
};
use crate::optimizer::{AutoEquipGoal, AutoEquipResult, AutoEquipTarget};
use crate::passive::PassiveTarget;
use crate::schedule::{
    AfkScheduleReport, optimize_afk_schedule_for_chain, optimize_afk_schedule_for_plan,
};
use crate::skills::{ProgressionMode, SkillActionTarget};
use crate::stats::{
    AggregatedStats, ModifierContext, aggregate_stats, populate_profile_bonus_events,
};

const STAGE1_CHUNK_SIZE: usize = 32;
const STAGE2_CHUNK_SIZE: usize = 64;
const RANKING_BATCH_SIZE: usize = 16;
const MAX_SIM_TRIALS: usize = 100_000;
const MIN_COMBAT_LAB_DURATION_HOURS: f64 = 0.05;
const MAX_COMBAT_LAB_DURATION_HOURS: f64 = 720.0;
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
    /// `true` when this method can run indefinitely without exhausting bank stock or consumables.
    #[serde(default = "default_true")]
    pub is_endless: bool,
    /// Estimated hours before bank stock or finite consumables run out (`None` when endless).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sustainable_hours: Option<f64>,
    /// `true` when the evaluated rate draws sub-materials from existing bank stock.
    #[serde(default)]
    pub uses_bank_stock: bool,
    /// Structured whole-activity drop pool (all drops + GP + openable containers at EV, respecting `profile.keep_items`).
    #[serde(default)]
    pub drops: Vec<ActivityDropSummary>,
    /// Active player-owned buffs (Mastery Guild, Astrology, Gear, Potions, Shop, Pets, etc.) contributing to this activity.
    #[serde(default)]
    pub active_buffs: Vec<ActiveBuffSummary>,
    /// Optional auto-selected player-valid mode badge (e.g. `"Priority: Raw Swordfish"`, `"Trapless"`, `"Reinforced Snare"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_selected_badge: Option<String>,
    /// Optional loadout used when auto-resolving a compatible owned Hunting trap or unlocked Trapless setup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_loadout: Option<SkillLoadout>,
    pub rank_score: f64,
}

fn default_true() -> bool {
    true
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

/// Per-enemy trial-averaged Slayer breakdown emitted inside [`CombatLabReport`], preserving exact
/// fractional averages across multi-trial runs (identical JSON field names to `SlayerEnemyBreakdown`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SlayerEnemyAvgBreakdown {
    pub enemy_id: String,
    pub area_id: String,
    pub tasks_assigned: f64,
    pub tasks_completed: f64,
    pub tasks_skipped: f64,
    pub tasks_extended: f64,
    pub kills: f64,
    pub elapsed_hours: f64,
    pub slayer_xp: f64,
    pub slayer_coins_gross: f64,
    pub deaths: f64,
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
    pub slayer_per_enemy: BTreeMap<String, SlayerEnemyAvgBreakdown>,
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

        let stage1_target = req.stage1_trials.clamp(1, MAX_SIM_TRIALS);
        let stage2_target = req.stage2_trials.clamp(stage1_target, MAX_SIM_TRIALS);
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

        let previews_res: Result<Vec<Option<AlternativePreview>>, SimError> = filtered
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
                    return Ok(Some(AlternativePreview {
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
                    }));
                }

                let mut alt_req = base_req.clone();
                let mut ov = alt_req
                    .node_overrides
                    .get(&target_path_key)
                    .or_else(|| alt_req.node_overrides.get(&target_item_id))
                    .cloned()
                    .unwrap_or_default();
                ov.source_id = Some(cand.source_id.clone());
                alt_req.node_overrides.insert(target_path_key.clone(), ov);

                // Skip individual invalid/unresolvable alternative candidates rather than aborting
                // the entire alternatives preview!
                let Ok(alt_plan) = resolve_dag_plan(&self.catalog, &alt_req, Some(&self.cache))
                else {
                    return Ok(None);
                };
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

                Ok(Some(AlternativePreview {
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
                }))
            })
            .collect();

        let mut previews: Vec<AlternativePreview> = previews_res?.into_iter().flatten().collect();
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
        self.rank_skill_methods_for_profile_with_options(
            profile,
            skill_id,
            objective,
            schedule_aware,
            preview_locked,
            false,
            token,
            on_batch,
        )
    }

    /// Profile-parameterized ranking with explicit `use_bank_stock` mode (`true` = use existing
    /// bank stock first for direct craft ingredients and report exact bank-limited runtime;
    /// `false` = farm/gather/buy all sub-materials from scratch).
    #[allow(clippy::too_many_arguments)]
    pub fn rank_skill_methods_for_profile_with_options(
        &self,
        profile: &PlayerProfile,
        skill_id: Option<&str>,
        objective: ObjectiveMetric,
        schedule_aware: bool,
        preview_locked: bool,
        use_bank_stock: bool,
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
                        use_bank_stock,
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

    /// Cancelable variant of [`Self::auto_equip_best_owned`] honoring `token`.
    pub fn auto_equip_best_owned_with_token(
        &self,
        profile: &PlayerProfile,
        target: &AutoEquipTarget,
        goal: AutoEquipGoal,
        include_consumables: bool,
        token: &SimJobToken,
    ) -> Result<AutoEquipResult, SimError> {
        crate::optimizer::auto_equip_best_owned_with_token(
            &self.catalog,
            profile,
            target,
            goal,
            include_consumables,
            Some(&self.cache),
            Some(token),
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

        let trials = req.trials.clamp(1, MAX_SIM_TRIALS);
        let raw_duration = if req.duration_hours.is_finite() {
            req.duration_hours
        } else {
            default_combat_lab_hours()
        };
        let duration_h =
            raw_duration.clamp(MIN_COMBAT_LAB_DURATION_HOURS, MAX_COMBAT_LAB_DURATION_HOURS);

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

        let cfg = CombatSimConfig {
            progression_mode: req.progression_mode,
            stop_on_death: true,
            max_duration_hours: duration_h + 1.0,
            fighting_slayer_task: req.fighting_slayer_task,
            slayer_master_id: req.slayer_master_id.clone(),
            time_weather: req.time_weather.clone(),
            ..CombatSimConfig::default()
        };

        let mut encounter_summary = None;
        let mut dungeon_waves = Vec::new();
        let mut pre_lethal_warning = false;
        match &req.target {
            CombatTarget::Enemy(eid) => {
                if !self.catalog.enemies.contains_key(eid) {
                    return Err(SimError::InvalidTarget(format!("unknown enemy `{eid}`")));
                }
                encounter_summary = build_encounter_summary_with_cfg(
                    &self.catalog,
                    &req.profile,
                    &loadout,
                    eid,
                    None,
                    &cfg,
                );
            }
            CombatTarget::EnemyInArea { enemy_id, area_id } => {
                if !self.catalog.enemies.contains_key(enemy_id) {
                    return Err(SimError::InvalidTarget(format!(
                        "unknown enemy `{enemy_id}`"
                    )));
                }
                encounter_summary = build_encounter_summary_with_cfg(
                    &self.catalog,
                    &req.profile,
                    &loadout,
                    enemy_id,
                    Some(area_id),
                    &cfg,
                );
            }
            CombatTarget::Dungeon(did) => {
                let d =
                    self.catalog.dungeons.get(did).ok_or_else(|| {
                        SimError::InvalidTarget(format!("unknown dungeon `{did}`"))
                    })?;
                let mut dungeon_cfg = cfg.clone();
                dungeon_cfg.fighting_slayer_task = false;
                let mut worst_overall: Option<CombatEncounterSummary> = None;

                for (w_idx, wave) in d.waves.iter().enumerate() {
                    let mut seen_wave_enemies: BTreeSet<&str> = BTreeSet::new();
                    let mut worst_wave_entry: Option<(String, CombatEncounterSummary)> = None;

                    for enemy_entry in &wave.enemies {
                        if !seen_wave_enemies.insert(enemy_entry.enemy_id.as_str()) {
                            continue;
                        }
                        if let Some(sum) = build_encounter_summary_with_cfg(
                            &self.catalog,
                            &req.profile,
                            &loadout,
                            &enemy_entry.enemy_id,
                            Some(did),
                            &dungeon_cfg,
                        ) {
                            pre_lethal_warning |= sum.lethal_oneshot_warning;
                            let is_worse = match &worst_wave_entry {
                                None => true,
                                Some((cur_eid, cur_sum)) => is_worse_encounter(
                                    &sum,
                                    &enemy_entry.enemy_id,
                                    cur_sum,
                                    cur_eid,
                                ),
                            };
                            if is_worse {
                                worst_wave_entry = Some((enemy_entry.enemy_id.clone(), sum));
                            }
                        }
                    }

                    if let Some((worst_eid, worst_sum)) = worst_wave_entry {
                        let enemy_name = self
                            .catalog
                            .enemies
                            .get(&worst_eid)
                            .map_or_else(|| worst_eid.clone(), |e| e.display_name.clone());
                        let overall_worse = match &worst_overall {
                            None => true,
                            Some(cur) => {
                                is_worse_encounter(&worst_sum, &worst_eid, cur, &cur.target_id)
                            }
                        };
                        if overall_worse {
                            worst_overall = Some(worst_sum.clone());
                        }
                        dungeon_waves.push(DungeonWaveSummary {
                            wave_index: w_idx,
                            enemy_id: worst_eid,
                            enemy_name,
                            count: wave.count,
                            encounter_summary: worst_sum,
                        });
                    }
                }
                encounter_summary = worst_overall;
            }
            CombatTarget::SlayerMaster(mid) => {
                if !self.catalog.slayer_masters.contains_key(mid) {
                    return Err(SimError::InvalidTarget(format!(
                        "unknown slayer master `{mid}`"
                    )));
                }
            }
        }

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
        let mut slayer_per_enemy: BTreeMap<String, SlayerEnemyAvgBreakdown> = BTreeMap::new();
        let mut slayer_effective_block_cost: Option<u64> = None;
        let mut slayer_effective_reroll_cost: Option<u64> = None;
        let mut slayer_effective_extension_cost: Option<u64> = None;
        let mut slayer_min_task_length: Option<u32> = None;
        let mut slayer_max_task_length: Option<u32> = None;
        let mut final_stats: Option<AggregatedStats> = None;

        let resolved_ammo = loadout
            .ammo
            .as_ref()
            .filter(|a| a.enabled)
            .map(|a| a.item_id.as_str())
            .or_else(|| loadout.equipment.get("MelvorBase:Ammo").map(String::as_str));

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
            stats_ctx.time_weather = Some(
                req.time_weather
                    .clone()
                    .unwrap_or_else(|| prof.time_weather.clone()),
            );
            populate_profile_bonus_events(&mut stats_ctx, &prof, Some("MelvorBase:Combat"));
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
                    if r.food_exhaustion_deaths > 0 {
                        food_death_trials += 1;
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
                    let food_gp = if !r.food_consumed_by_item.is_empty() {
                        r.food_consumed_by_item
                            .iter()
                            .map(|(fid, &q)| {
                                q as f64 * item_opportunity_value_gp(&self.catalog, fid)
                            })
                            .sum()
                    } else {
                        loadout.food.as_ref().map_or(0.0, |f| {
                            r.food_consumed as f64
                                * item_opportunity_value_gp(&self.catalog, &f.item_id)
                        })
                    };
                    let mut cons_gp = food_gp;
                    if !r.ammo_consumed_by_item.is_empty() {
                        cons_gp += r
                            .ammo_consumed_by_item
                            .iter()
                            .map(|(aid, &q)| {
                                q as f64 * item_opportunity_value_gp(&self.catalog, aid)
                            })
                            .sum::<f64>();
                    } else if let Some(ammo_id) = resolved_ammo {
                        cons_gp += r.ammo_consumed as f64
                            * item_opportunity_value_gp(&self.catalog, ammo_id);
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
                    SlayerEnemyAvgBreakdown {
                        enemy_id: acc.enemy_id,
                        area_id: acc.area_id,
                        tasks_assigned: acc.tasks_assigned * inv_n,
                        tasks_completed: acc.tasks_completed * inv_n,
                        tasks_skipped: acc.tasks_skipped * inv_n,
                        tasks_extended: acc.tasks_extended * inv_n,
                        kills: acc.kills * inv_n,
                        elapsed_hours: acc.elapsed_hours * inv_n,
                        slayer_xp: acc.slayer_xp * inv_n,
                        slayer_coins_gross: acc.slayer_coins_gross * inv_n,
                        deaths: acc.deaths * inv_n,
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
                    if let Some(ammo_id) = resolved_ammo {
                        cons_gp += r.ammo_consumed as f64
                            * item_opportunity_value_gp(&self.catalog, ammo_id);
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
                let reqs = self.catalog.effective_woodcutting_recipe_requirements(r);
                let status = evaluate_requirements_with_lookup(&reqs, profile, lookup);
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
                let reqs = self.catalog.effective_mining_recipe_requirements(r);
                let status = evaluate_requirements_with_lookup(&reqs, profile, lookup);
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
                let reqs = self.catalog.effective_fishing_recipe_requirements(r);
                let status = evaluate_requirements_with_lookup(&reqs, profile, lookup);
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
            let reqs = self.catalog.effective_artisan_recipe_requirements(r);
            let status = evaluate_requirements_with_lookup(&reqs, profile, lookup);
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
                let reqs = self.catalog.effective_cooking_recipe_requirements(r);
                let status = evaluate_requirements_with_lookup(&reqs, profile, lookup);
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
                let reqs = self.catalog.effective_herblore_recipe_requirements(r);
                let status = evaluate_requirements_with_lookup(&reqs, profile, lookup);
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
                let reqs = self.catalog.effective_firemaking_recipe_requirements(r);
                let status = evaluate_requirements_with_lookup(&reqs, profile, lookup);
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
                let reqs = self.catalog.effective_hunting_animal_requirements(a);
                let status = evaluate_requirements_with_lookup(&reqs, profile, lookup);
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
                let reqs = self.catalog.effective_agility_course_requirements(c);
                let status = evaluate_requirements_with_lookup(&reqs, profile, lookup);
                let multi_path = c.paths.len() > 1;
                for path_id in &c.paths {
                    let path_name = self
                        .catalog
                        .agility_course_paths
                        .get(path_id)
                        .map(|p| p.display_name.as_str())
                        .unwrap_or(path_id.as_str());
                    let target_id = if multi_path {
                        format!("{}::{}", c.id, path_id)
                    } else {
                        c.id.clone()
                    };
                    let display_name = if multi_path {
                        format!("{} ({})", c.display_name, path_name)
                    } else {
                        c.display_name.clone()
                    };
                    push_if_allowed(RankingCandidate {
                        target: ChainTarget::SkillAction(SkillActionTarget::Agility {
                            course_id: c.id.clone(),
                            path_id: path_id.clone(),
                        }),
                        skill_id: "MelvorBase:Agility".to_string(),
                        target_id,
                        display_name,
                        icon: c.icon.clone(),
                        requirement_status: status.clone(),
                    });
                }
            }
        }
        if want("MelvorBase:Thieving") {
            for r in self.catalog.thieving_recipes.values() {
                let reqs = self.catalog.effective_thieving_recipe_requirements(r);
                let status = evaluate_requirements_with_lookup(&reqs, profile, lookup);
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
                let reqs = self
                    .catalog
                    .effective_astrology_constellation_requirements(c);
                let status = evaluate_requirements_with_lookup(&reqs, profile, lookup);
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
                let reqs = self.catalog.effective_farming_recipe_requirements(r);
                let status = evaluate_requirements_with_lookup(&reqs, profile, lookup);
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
            let grain_mill_groups: Vec<(String, Vec<Requirement>)> = self
                .catalog
                .grain_mills
                .values()
                .map(|m| (m.display_name.clone(), m.requirements.clone()))
                .collect();
            for r in self.catalog.grain_mill_recipes.values() {
                let reqs = self.catalog.effective_grain_mill_recipe_requirements(r);
                let status = evaluate_reqs_with_any_of(&reqs, &grain_mill_groups, profile, lookup);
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
                let reqs = self.catalog.effective_ranching_animal_requirements(a);
                let base_enclosure_groups = self
                    .catalog
                    .ranching_animal_base_enclosure_requirement_groups(&a.id);
                let status =
                    evaluate_reqs_with_any_of(&reqs, &base_enclosure_groups, profile, lookup);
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
                let area_reqs = self.catalog.effective_combat_area_requirements(area);
                for eid in &area.enemies {
                    let Some(e) = self.catalog.enemies.get(eid) else {
                        continue;
                    };
                    let mut combined_reqs = area_reqs.clone();
                    combined_reqs.extend(self.catalog.effective_enemy_requirements(e));
                    let status = evaluate_requirements_with_lookup(&combined_reqs, profile, lookup);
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
                let reqs = self.catalog.effective_dungeon_requirements(d);
                let status = evaluate_requirements_with_lookup(&reqs, profile, lookup);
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
        use_bank_stock: bool,
        token: &SimJobToken,
    ) -> Result<SkillRankingRow, SimError> {
        // 1. Fishing: strictly check whether the player has unlocked Priority Fishing for this
        // location (`FishingLocation.priority_requirements`). If unlocked, evaluate None + each
        // fish in `random_products` and keep the single highest-scoring option for this spot.
        if let ChainTarget::SkillAction(SkillActionTarget::Fishing {
            recipe_id,
            priority_product_id: None,
        }) = &cand.target
            && let Some(recipe) = self.catalog.fishing_recipes.get(recipe_id)
        {
            let priority_unlocked = self
                .catalog
                .fishing_locations
                .get(&recipe.location)
                .is_none_or(|loc| {
                    loc.priority_requirements.is_empty()
                        || evaluate_requirements(&loc.priority_requirements, profile, &self.catalog)
                            .is_unlocked()
                });
            if priority_unlocked && !recipe.random_products.is_empty() {
                let mut best = self.evaluate_ranking_variant(
                    profile,
                    cand,
                    cand.target.clone(),
                    None,
                    None,
                    objective,
                    use_schedule,
                    eval_schedule,
                    preview_locked,
                    use_bank_stock,
                    token,
                )?;
                let mut seen_fish: BTreeSet<&str> = BTreeSet::new();
                for prod in &recipe.random_products {
                    if !seen_fish.insert(prod.item_id.as_str()) {
                        continue;
                    }
                    let target_variant = ChainTarget::SkillAction(SkillActionTarget::Fishing {
                        recipe_id: recipe_id.clone(),
                        priority_product_id: Some(prod.item_id.clone()),
                    });
                    let fish_name = self
                        .catalog
                        .items
                        .get(&prod.item_id)
                        .map(|it| it.display_name.as_str())
                        .unwrap_or(&prod.item_id);
                    let row = self.evaluate_ranking_variant(
                        profile,
                        cand,
                        target_variant,
                        None,
                        Some(format!("Priority: {fish_name}")),
                        objective,
                        use_schedule,
                        eval_schedule,
                        preview_locked,
                        use_bank_stock,
                        token,
                    )?;
                    if row.rank_score > best.rank_score {
                        best = row;
                    }
                }
                return Ok(best);
            }
        }

        // 2. Hunting: strictly resolve valid player-owned traps & unlocked Trapless mode per animal
        // so animals aren't falsely stuck at 0 GP/hr when the player owns compatible traps in bank
        // or has unlocked Trapless (and NEVER assume traps the player doesn't own or locked Trapless!).
        if let ChainTarget::SkillAction(SkillActionTarget::Hunting { animal_id }) = &cand.target
            && let Some(animal) = self.catalog.hunting_animals.get(animal_id)
        {
            let base_loadout = profile.loadout_for_skill("MelvorBase:Hunting");
            let trapless_unlocked = animal.enable_trapless
                && (animal.trapless_requirements.is_empty()
                    || evaluate_requirements(
                        &animal.trapless_requirements,
                        profile,
                        &self.catalog,
                    )
                    .is_unlocked());

            let mut variants: Vec<(Option<SkillLoadout>, Option<String>)> = Vec::new();
            let mut seen_traps: BTreeSet<String> = BTreeSet::new();

            if trapless_unlocked {
                let mut tl = base_loadout.clone();
                tl.trapless_enabled = true;
                tl.trap = None;
                variants.push((Some(tl), Some("Trapless".to_string())));
            }

            if let Some(req_trap_type) = animal.trap_type.as_deref() {
                // Keep currently configured compatible trap if enabled and valid
                if let Some(cur_trap) = base_loadout.trap.as_ref().filter(|t| t.enabled)
                    && let Some(it) = self.catalog.items.get(&cur_trap.item_id)
                    && it
                        .capabilities
                        .hunting_trap
                        .as_ref()
                        .is_some_and(|ht| ht.trap_type == req_trap_type)
                {
                    let has_stock = cur_trap.depletion_mode != DepletionMode::Deplete
                        || (use_bank_stock
                            && cur_trap.quantity_override.unwrap_or_else(|| {
                                profile.owned_pool.consumable_quantity(&cur_trap.item_id)
                            }) > 0);
                    if has_stock {
                        seen_traps.insert(cur_trap.item_id.clone());
                        let mut tl = base_loadout.clone();
                        tl.trapless_enabled = false;
                        variants.push((Some(tl), Some(it.display_name.clone())));
                    }
                }

                // Check compatible traps actually owned in bank (when Use Bank is enabled)
                // or self-sustainable/buyable (when No Bank is enabled)
                let mut compat_traps: Vec<(&mi2_data::Item, u64)> = self
                    .catalog
                    .items
                    .values()
                    .filter(|it| {
                        it.capabilities
                            .hunting_trap
                            .as_ref()
                            .is_some_and(|ht| ht.trap_type == req_trap_type)
                    })
                    .map(|it| (it, profile.owned_pool.consumable_quantity(&it.id)))
                    .collect();
                compat_traps.sort_by(|a, b| {
                    b.1.cmp(&a.1)
                        .then_with(|| b.0.sells_for.quantity.cmp(&a.0.sells_for.quantity))
                        .then_with(|| a.0.id.cmp(&b.0.id))
                });

                for (it, qty) in compat_traps {
                    if seen_traps.contains(&it.id) {
                        continue;
                    }
                    if use_bank_stock && qty > 0 {
                        seen_traps.insert(it.id.clone());
                        let mut tl = base_loadout.clone();
                        tl.trapless_enabled = false;
                        tl.trap = Some(mi2_data::profile::ConsumableSlotConfig::new(
                            it.id.clone(),
                            DepletionMode::Deplete,
                        ));
                        variants.push((Some(tl), Some(it.display_name.clone())));
                    } else if !use_bank_stock {
                        let has_endless_src = self
                            .catalog
                            .acquisition_index
                            .sources_for_item(&it.id, profile, preview_locked)
                            .iter()
                            .any(|s| {
                                (preview_locked || s.status.is_unlocked())
                                    && !matches!(s.kind, SourceKind::UseBankStock)
                            });
                        if has_endless_src {
                            seen_traps.insert(it.id.clone());
                            let mut tl = base_loadout.clone();
                            tl.trapless_enabled = false;
                            tl.trap = Some(mi2_data::profile::ConsumableSlotConfig::new(
                                it.id.clone(),
                                DepletionMode::SelfSustain,
                            ));
                            variants.push((Some(tl), Some(format!("{} (Craft)", it.display_name))));
                        }
                    }
                }
            } else {
                variants.push((None, None));
            }

            if !variants.is_empty() {
                let mut best: Option<SkillRankingRow> = None;
                for (loadout_ov, badge) in variants {
                    let row = self.evaluate_ranking_variant(
                        profile,
                        cand,
                        cand.target.clone(),
                        loadout_ov,
                        badge,
                        objective,
                        use_schedule,
                        eval_schedule,
                        preview_locked,
                        use_bank_stock,
                        token,
                    )?;
                    if best.as_ref().is_none_or(|b| row.rank_score > b.rank_score) {
                        best = Some(row);
                    }
                }
                if let Some(row) = best {
                    return Ok(row);
                }
            }
        }

        self.evaluate_ranking_variant(
            profile,
            cand,
            cand.target.clone(),
            None,
            None,
            objective,
            use_schedule,
            eval_schedule,
            preview_locked,
            use_bank_stock,
            token,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_ranking_variant(
        &self,
        profile: &PlayerProfile,
        cand: &RankingCandidate,
        target: ChainTarget,
        loadout_override: Option<SkillLoadout>,
        auto_selected_badge: Option<String>,
        objective: ObjectiveMetric,
        use_schedule: bool,
        eval_schedule: &AfkSchedule,
        preview_locked: bool,
        use_bank_stock: bool,
        token: &SimJobToken,
    ) -> Result<SkillRankingRow, SimError> {
        let mut eval_profile = profile.clone();
        if let Some(ref lo) = loadout_override {
            eval_profile
                .skill_loadouts
                .insert(cand.skill_id.clone(), lo.clone());
        }
        let mut req = ChainRequest::new(eval_profile.clone(), target.clone());
        req.mode = CalcMode::SteadyState;
        req.objective = objective;
        req.preview_locked = preview_locked;
        req.target_skill_id = Some(cand.skill_id.clone());
        // Always include both active and passive sub-material wall-clock hours in ranking
        // denominators so harvest-to-craft chains (e.g. Farming/Ranching -> Herblore/Cooking)
        // never overstate GP/hr or XP/hr by ignoring grow/ranch times.
        req.denominator = RateDenominator::WallClockMax;
        req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
        if use_schedule {
            req.afk_schedule = Some(eval_schedule.clone());
        } else {
            req.afk_schedule = Some(AfkSchedule::Continuous);
        }
        req.stage1_trials = 12;
        req.stage2_trials = 12;

        let mut plan = resolve_dag_plan(&self.catalog, &req, Some(&self.cache))
            .map_err(SimError::InvalidTarget)?;

        // When `use_bank_stock` is enabled and the player has banked stock of this recipe's
        // non-shop direct ingredients, evaluate bank-processing throughput capped strictly within
        // actual bank stock (and record exact bank-limited duration).
        let mut direct_bank_max_outputs: Option<u64> = None;
        if use_bank_stock
            && let Some((max_outputs, _max_crafts)) = estimate_direct_bank_craft_limit(
                &self.catalog,
                &eval_profile,
                &plan,
                preview_locked,
            )
        {
            direct_bank_max_outputs = Some(max_outputs);
            req.use_bank_for_submaterials = true;
            req.mode = CalcMode::TargetQuantity(max_outputs.clamp(1, 500));
            plan = resolve_dag_plan(&self.catalog, &req, Some(&self.cache))
                .map_err(SimError::InvalidTarget)?;
        }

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
                t == 0,
            ));
        }
        let rep = aggregate_chain_trials(&self.catalog, &req, &plan, &samples, 1);

        let mut sustain = analyze_chain_sustainability(
            &self.catalog,
            &eval_profile,
            &rep,
            direct_bank_max_outputs,
            use_bank_stock,
        );
        // If root itself performed 0 actions (e.g. Hunting animal with neither Trapless unlocked
        // nor any compatible trap), mark unobtainable cleanly.
        if rep.root.actions_completed <= 1e-9
            && rep.output_quantity <= 1e-9
            && rep.activity_drops.is_empty()
        {
            sustain.unobtainable = true;
            sustain.is_endless = false;
            sustain.sustainable_hours = Some(0.0);
        }
        let unobtainable = sustain.unobtainable;
        let is_endless = sustain.is_endless;
        let sustainable_hours = sustain.sustainable_hours;
        let uses_bank_stock = sustain.uses_bank_stock;

        let true_net_gp_per_hr = if unobtainable {
            0.0
        } else {
            rep.true_net_gp_per_hr
        };
        let effective_target_xp_per_hr = if unobtainable {
            0.0
        } else {
            rep.effective_target_xp_per_hr
        };
        let total_combined_xp_per_hr = if unobtainable {
            0.0
        } else {
            rep.total_combined_xp_per_hr
        };
        let step_only_xp_per_hr = if unobtainable {
            0.0
        } else {
            rep.step_only_xp_per_hr
        };
        let step_only_gp_per_hr = if unobtainable {
            0.0
        } else {
            rep.step_only_gp_per_hr
        };

        let kills_per_hr = if !unobtainable
            && matches!(cand.target, ChainTarget::Combat(_))
            && rep.active_hours > 1e-9
        {
            Some(rep.root.actions_completed / rep.active_hours)
        } else {
            None
        };

        let mut afk_xp_per_day = None;
        let mut afk_net_gp_per_day = None;
        let mut afk_idle_waste_fraction = None;
        let mut afk_stall_warning = false;
        let mut afk_max_death_prob = 0.0_f64;

        if use_schedule && !unobtainable {
            if matches!(cand.target, ChainTarget::Passive(_)) {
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
                match optimize_afk_schedule_for_plan(
                    &self.catalog,
                    &sreq,
                    &plan,
                    eval_schedule,
                    Some(&self.cache),
                    token,
                ) {
                    Ok(srep) => {
                        afk_xp_per_day = Some(srep.true_xp_per_day);
                        afk_net_gp_per_day = Some(srep.true_net_gp_per_day);
                        afk_idle_waste_fraction = Some(srep.idle_waste_fraction);
                        afk_max_death_prob = srep.max_death_probability;
                        afk_stall_warning =
                            srep.idle_waste_fraction > 0.05 || srep.max_death_probability > 0.0;
                    }
                    Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                    Err(_) => {}
                }
            }
        }

        let eff_death_prob = rep.death_probability.max(afk_max_death_prob);

        let rank_score = if unobtainable {
            -1e12
        } else {
            match objective {
                ObjectiveMetric::TrueNetGpPerHr => true_net_gp_per_hr,
                ObjectiveMetric::EffectiveTargetXpPerHr => effective_target_xp_per_hr,
                ObjectiveMetric::TotalXpPerHr => total_combined_xp_per_hr,
                ObjectiveMetric::FastestTime => {
                    if rep.output_quantity <= 1e-9 || eff_death_prob >= 0.999 {
                        -1e12 - rep.denominator_hours - eff_death_prob * 1e9
                    } else {
                        -rep.denominator_hours - eff_death_prob * 1e9
                    }
                }
                ObjectiveMetric::BestAfkSchedule => {
                    let day_xp = afk_xp_per_day.unwrap_or(effective_target_xp_per_hr * 24.0);
                    let day_gp = afk_net_gp_per_day.unwrap_or(true_net_gp_per_hr * 24.0);
                    let waste_pen = afk_idle_waste_fraction.unwrap_or(0.0) * 1e6;
                    let lethal_pen = if rep.lethal_oneshot_warning { 1e9 } else { 0.0 };
                    let death_pen = eff_death_prob * 1e9;
                    day_xp + day_gp - waste_pen - lethal_pen - death_pen
                }
            }
        };

        Ok(SkillRankingRow {
            target,
            skill_id: cand.skill_id.clone(),
            target_id: cand.target_id.clone(),
            display_name: cand.display_name.clone(),
            icon: cand.icon.clone(),
            requirement_status: cand.requirement_status.clone(),
            true_net_gp_per_hr,
            effective_target_xp_per_hr,
            total_combined_xp_per_hr,
            step_only_xp_per_hr,
            step_only_gp_per_hr,
            kills_per_hr,
            death_probability: eff_death_prob,
            lethal_oneshot_warning: rep.lethal_oneshot_warning,
            active_hours: rep.active_hours,
            passive_wall_hours: rep.passive_wall_hours,
            afk_xp_per_day,
            afk_net_gp_per_day,
            afk_idle_waste_fraction,
            afk_stall_warning,
            is_endless,
            sustainable_hours,
            uses_bank_stock,
            drops: if unobtainable {
                Vec::new()
            } else {
                rep.activity_drops
            },
            active_buffs: rep.active_buffs,
            auto_selected_badge,
            recommended_loadout: loadout_override,
            rank_score,
        })
    }
}

struct ChainSustainability {
    is_endless: bool,
    sustainable_hours: Option<f64>,
    uses_bank_stock: bool,
    unobtainable: bool,
}

fn analyze_chain_sustainability(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    rep: &ChainSimulationReport,
    direct_bank_max_outputs: Option<u64>,
    allow_bank_stock: bool,
) -> ChainSustainability {
    let mut is_endless = true;
    let mut sustainable_hours: Option<f64> = None;
    let mut uses_bank_stock = false;
    let mut unobtainable = false;

    let mut cap_hours = |h: f64| {
        if h.is_finite() && h >= 0.0 {
            sustainable_hours = Some(sustainable_hours.map_or(h, |cur| cur.min(h)));
        }
    };

    if let Some(max_out) = direct_bank_max_outputs {
        uses_bank_stock = true;
        is_endless = false;
        if rep.output_quantity > 1e-9 && rep.denominator_hours > 1e-9 {
            let bank_h = (max_out as f64 / rep.output_quantity) * rep.denominator_hours;
            cap_hours(bank_h);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn walk(
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        node: &NodeReport,
        is_root: bool,
        denom_hours: f64,
        allow_bank_stock: bool,
        is_endless: &mut bool,
        uses_bank_stock: &mut bool,
        unobtainable: &mut bool,
        cap_hours: &mut impl FnMut(f64),
    ) {
        if !is_root {
            let is_currency = catalog.currencies.contains_key(&node.item_id);
            let actual_avail = if is_currency {
                profile
                    .owned_pool
                    .currencies
                    .get(&node.item_id)
                    .copied()
                    .unwrap_or(0)
                    .max(0) as u64
            } else {
                profile.owned_pool.bank_quantity(&node.item_id)
            };

            if matches!(node.source_kind, SourceKind::UseBankStock) {
                if node.qty_demanded > 0.0 {
                    *is_endless = false;
                    if !allow_bank_stock || actual_avail == 0 {
                        *unobtainable = true;
                        cap_hours(0.0);
                    } else {
                        *uses_bank_stock = true;
                        if node.qty_from_bank > 1e-9 && denom_hours > 1e-9 {
                            cap_hours((actual_avail as f64 / node.qty_from_bank) * denom_hours);
                        }
                    }
                }
            } else if node.qty_from_bank > 1e-6 {
                *is_endless = false;
                *uses_bank_stock = true;
                if denom_hours > 1e-9 {
                    cap_hours((actual_avail as f64 / node.qty_from_bank) * denom_hours);
                }
            } else if node.qty_demanded > 0.5
                && node.qty_produced < node.qty_demanded * 0.5
                && !matches!(node.source_kind, SourceKind::ShopPurchase { .. })
            {
                // Upstream activity stalled at 0/insufficient output (e.g. Hunting without a trap)
                *is_endless = false;
                *unobtainable = true;
                cap_hours(0.0);
            }
        }

        for cons in &node.consumables {
            if cons.depletion_mode == DepletionMode::Deplete
                && cons.starting_stock > 0
                && cons.burn_rate_per_hr > 1e-9
                && let Some(h) = cons.stock_runtime_hours
                && h.is_finite()
                && h > 0.0
            {
                *is_endless = false;
                *uses_bank_stock = true;
                cap_hours(h);
            }
        }

        for child in &node.children {
            walk(
                catalog,
                profile,
                child,
                false,
                denom_hours,
                allow_bank_stock,
                is_endless,
                uses_bank_stock,
                unobtainable,
                cap_hours,
            );
        }
    }

    walk(
        catalog,
        profile,
        &rep.root,
        true,
        rep.denominator_hours,
        allow_bank_stock,
        &mut is_endless,
        &mut uses_bank_stock,
        &mut unobtainable,
        &mut cap_hours,
    );

    if unobtainable {
        is_endless = false;
        sustainable_hours = Some(0.0);
    }

    ChainSustainability {
        is_endless,
        sustainable_hours,
        uses_bank_stock,
        unobtainable,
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

fn build_encounter_summary_with_cfg(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    enemy_id: &str,
    area_id: Option<&str>,
    cfg: &CombatSimConfig,
) -> Option<CombatEncounterSummary> {
    let enemy = catalog.enemies.get(enemy_id)?;
    let resolved_area = area_id.or_else(|| find_enemy_area(catalog, enemy_id));
    let is_dungeon = resolved_area.is_some_and(|aid| catalog.dungeons.contains_key(aid));
    let stance_id = enemy
        .stances
        .first()
        .map(|s| s.stance_id.as_str())
        .unwrap_or("MelvorBase:Stab");
    let mask = ActiveConsumableMask::initial(catalog, profile, loadout, cfg);
    let snap = build_fight_snapshot(
        catalog,
        profile,
        loadout,
        &mask,
        enemy,
        stance_id,
        resolved_area,
        is_dungeon,
        cfg,
    );
    Some(summarize_snapshot(catalog, &snap))
}

fn is_worse_encounter(
    cand: &CombatEncounterSummary,
    cand_id: &str,
    cur: &CombatEncounterSummary,
    cur_id: &str,
) -> bool {
    if cand.lethal_oneshot_warning != cur.lethal_oneshot_warning {
        return cand.lethal_oneshot_warning;
    }
    let cand_margin = cand.auto_eat_safe_max_hit - cand.enemy_worst_case_hit as f64;
    let cur_margin = cur.auto_eat_safe_max_hit - cur.enemy_worst_case_hit as f64;
    match cand_margin.total_cmp(&cur_margin) {
        std::cmp::Ordering::Less => true,
        std::cmp::Ordering::Greater => false,
        std::cmp::Ordering::Equal => {
            cand.enemy_worst_case_hit
                .cmp(&cur.enemy_worst_case_hit)
                .then_with(|| cur_id.cmp(cand_id))
                == std::cmp::Ordering::Greater
        }
    }
}

fn evaluate_reqs_with_any_of(
    direct_reqs: &[Requirement],
    any_of_groups: &[(String, Vec<Requirement>)],
    profile: &PlayerProfile,
    lookup: &RequirementLookup,
) -> RequirementStatus {
    let mut unmet = Vec::new();
    if let RequirementStatus::Locked(mut direct_unmet) =
        evaluate_requirements_with_lookup(direct_reqs, profile, lookup)
    {
        unmet.append(&mut direct_unmet);
    }
    if !any_of_groups.is_empty() {
        let mut any_unlocked = false;
        let mut group_descs = Vec::new();
        for (label, reqs) in any_of_groups {
            match evaluate_requirements_with_lookup(reqs, profile, lookup) {
                RequirementStatus::Unlocked => {
                    any_unlocked = true;
                    break;
                }
                RequirementStatus::Locked(group_unmet) => {
                    let details = group_unmet
                        .iter()
                        .map(|u| u.description.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    group_descs.push(format!("{label} ({details})"));
                }
            }
        }
        if !any_unlocked {
            unmet.push(UnmetRequirement {
                kind: "AreaUnlock".to_string(),
                description: format!("Unlock access to: {}", group_descs.join(" OR ")),
                target_id: None,
                required: None,
                current: None,
            });
        }
    }
    if unmet.is_empty() {
        RequirementStatus::Unlocked
    } else {
        RequirementStatus::Locked(unmet)
    }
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
