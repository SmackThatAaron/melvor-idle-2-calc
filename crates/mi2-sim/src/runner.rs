use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use mi2_data::GameCatalog;
use mi2_data::acquisition::SourceKind;
use mi2_data::profile::{
    AfkSchedule, AgilityTechniqueProgress, DepletionMode, PlayerProfile, SkillLoadout,
    TimeWeatherConfig,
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
    estimate_bank_craft_limit, find_plan_node_by_path, is_gp_currency, item_drop_value_gp,
    item_opportunity_value_gp, probes::ProbeBook, resolve_dag_plan_with_probes,
    simulate_chain_trial, source_can_produce_item,
};
use crate::combat::tick::find_enemy_area;
use crate::combat::{
    CombatEncounterSummary, CombatSimConfig, CombatStopCondition, CombatTarget, MicroBracketCache,
    SlayerStopCondition, simulate_combat_trial_with_config,
    simulate_slayer_master_trial_with_config,
};
use crate::optimizer::{
    AutoEquipGoal, AutoEquipResult, AutoEquipTarget, OwnedCombatPreset,
    precompute_owned_combat_presets,
};
use crate::passive::PassiveTarget;
use crate::schedule::{
    AfkScheduleReport, afk_utility, optimize_afk_schedule_for_chain, optimize_afk_schedule_for_plan,
};
use crate::skills::{ProgressionMode, SkillActionTarget};
use crate::stats::{
    AggregatedStats, ModifierContext, aggregate_stats, populate_profile_bonus_events,
};
use crate::thieving_advisor::{ThievingSafetyAdvisory, evaluate_thieving_advisory};

mod hunting;
mod production;
pub(crate) mod ranking_cache;
pub use production::TrainingPoint;
mod sourcing;
mod treats;

const MAX_SIM_TRIALS: usize = 100_000;

#[inline]
fn stage1_chunk_size() -> usize {
    (rayon::current_num_threads() * 2).max(64)
}

#[inline]
fn stage2_chunk_size() -> usize {
    (rayon::current_num_threads() * 8).max(256)
}

#[inline]
fn ranking_stream_batch_size() -> usize {
    (rayon::current_num_threads() * 2).max(32)
}
const MIN_COMBAT_LAB_DURATION_HOURS: f64 = 1.0 / (crate::stats::TICKS_PER_SECOND * 3600.0);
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
    #[error("unsafe route: {0}")]
    UnsafeRoute(String),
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

impl PartialEq for SimJobToken {
    fn eq(&self, other: &Self) -> bool {
        self.expected_generation == other.expected_generation
            && Arc::ptr_eq(&self.counter, &other.counter)
    }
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

    #[inline]
    pub fn is_cancelled_relaxed(&self) -> bool {
        self.counter.load(Ordering::Relaxed) != self.expected_generation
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    #[serde(default)]
    pub wall_clock_hours: f64,
    pub active_hours: f64,
    pub passive_wall_hours: f64,
    pub denominator_hours: f64,
    pub effective_target_xp_per_hr: f64,
    pub total_combined_xp_per_hr: f64,
    pub true_net_gp_per_hr: f64,
    #[serde(default)]
    pub net_gp_total: f64,
    pub death_probability: f64,
    pub delta: MetricDelta,
}

/// One active/passive stage inside a multi-step supply chain (ordered raw → final).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChainStepSummary {
    pub skill_id: String,
    pub target_id: String,
    pub display_name: String,
    pub icon: String,
    /// Fraction of total chain hours spent in this step (`0.0..=1.0`).
    pub time_share: f64,
    /// `0` = final root step, `1+` = upstream gathering/sub-crafting step.
    pub depth: usize,
}

/// One downstream craft-up stopping point reachable from a raw or intermediate activity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CraftUpOption {
    pub target: ChainTarget,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calculator_settings: Option<RankingCalculatorSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loadout_node_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_loadout: Option<SkillLoadout>,
    pub skill_id: String,
    pub target_id: String,
    pub display_name: String,
    pub icon: String,
    pub true_net_gp_per_hr: f64,
    pub effective_target_xp_per_hr: f64,
    /// `option.true_net_gp_per_hr - source_row.true_net_gp_per_hr`.
    pub delta_gp_per_hr: f64,
    pub is_endless: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sustainable_hours: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_warning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_estimate: Option<StockEstimate>,
    #[serde(default)]
    pub chain_steps: Vec<ChainStepSummary>,
    /// `true` if this option is the single highest-scoring stopping point across the whole chain.
    pub is_best_stop: bool,
}

/// A separately priced bank-first window at frozen levels. The
/// representative batch remains the basis for sorting and reopening.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StockEstimate {
    /// Stock ran out inside the displayed quote. This is the shorter
    /// initial run before the first restock on the limiting path.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub before_restock: bool,
    /// Length of the ranking quote. It can include overlapping waits, so
    /// the two component durations cannot reconstruct this value.
    #[serde(default)]
    pub quoted_elapsed_hours: f64,
    /// Whole supply chain XP in the selected skill and root work at this
    /// stock boundary. Inputs can earn XP in the same skill as the recipe.
    #[serde(default)]
    pub target_xp: f64,
    #[serde(default)]
    pub actions: f64,
    pub output_quantity: f64,
    pub output_is_actions: bool,
    pub elapsed_hours: f64,
    pub active_hours: f64,
    pub net_gp_per_hr: f64,
    pub suppliers: Vec<String>,
}

impl StockEstimate {
    fn from_report(report: &ChainSimulationReport, quote: &ChainSimulationReport) -> Self {
        fn collect(node: &NodeReport, names: &mut Vec<String>) {
            for child in &node.children {
                if child.qty_farmed > 0. && !names.contains(&child.source_label) {
                    names.push(child.source_label.clone());
                }
                collect(child, names);
            }
        }
        let mut suppliers = Vec::new();
        collect(&report.root, &mut suppliers);
        Self {
            before_restock: report.root.actions_completed < quote.root.actions_completed,
            quoted_elapsed_hours: quote.wall_clock_hours,
            target_xp: report.effective_target_xp_per_hr * report.denominator_hours,
            actions: report.root.actions_completed,
            output_quantity: report.output_quantity,
            output_is_actions: report.output_is_actions,
            elapsed_hours: report.wall_clock_hours,
            active_hours: report.active_hours,
            net_gp_per_hr: report.true_net_gp_per_hr,
            suppliers,
        }
    }
}

/// The order used to quote a ranking. Reopening it as MaxFromStock would
/// prohibit the very gathering methods used to price mixed orders.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RankingCalculatorSettings {
    pub mode: CalcMode,
    #[serde(default)]
    pub use_bank_for_submaterials: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_bank_consumables: bool,
    pub objective: ObjectiveMetric,
    pub denominator: RateDenominator,
    pub progression_mode: ProgressionMode,
    pub afk_schedule: AfkSchedule,
    pub steady_state_hours: f64,
    pub preview_locked: bool,
    pub fund_gp: bool,
}

impl From<&ChainRequest> for RankingCalculatorSettings {
    fn from(req: &ChainRequest) -> Self {
        Self {
            mode: req.mode.clone(),
            use_bank_for_submaterials: req.use_bank_for_submaterials,
            no_bank_consumables: req.no_bank_consumables,
            objective: req.objective,
            denominator: req.denominator,
            progression_mode: req.effective_progression_mode(),
            afk_schedule: req.effective_afk_schedule(),
            steady_state_hours: req.steady_state_hours,
            preview_locked: req.preview_locked,
            fund_gp: req.fund_gp,
        }
    }
}

/// Single sortable row produced by [`SimRunner::rank_skill_methods`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillRankingRow {
    /// Intermediate stock boundaries within a measured crafting order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub training_breaks: Vec<TrainingPoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calculator_settings: Option<RankingCalculatorSettings>,
    pub target: ChainTarget,
    pub skill_id: String,
    pub target_id: String,
    pub display_name: String,
    pub icon: String,
    pub requirement_status: RequirementStatus,
    /// An unavailable method has no measured rate. A viable break-even
    /// method still has an ordinary zero rate with no blocked reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    /// The rate applies to the quoted order, but a larger stock window
    /// failed validation. Its danger is included in the ranking's risk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_warning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_estimate: Option<StockEstimate>,
    pub true_net_gp_per_hr: f64,
    pub effective_target_xp_per_hr: f64,
    pub total_combined_xp_per_hr: f64,
    pub step_only_xp_per_hr: f64,
    pub step_only_gp_per_hr: f64,
    /// Per-skill rates for the same combat trials. A stance may grant XP to several skills.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub combat_xp_per_hr: BTreeMap<String, f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kills_per_hr: Option<f64>,
    /// Simulated root actions/crafts completed per hour for non-combat activities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actions_per_hr: Option<f64>,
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
    /// Estimated total root crafts/actions that will be completed before bank stock runs out
    /// (including preservation / resource-save chance; `None` when endless).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_limited_actions: Option<u64>,
    /// Estimated target-skill XP over the finite stock window. Later
    /// preparation can change the earning rate from the displayed sample.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bank_target_xp: Option<f64>,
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
    /// Path to apply the method's gear to when opening a plan. A recipe ID can differ from its output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loadout_node_key: Option<String>,
    /// The owned gear used by the ranking when it differs from the profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recommended_loadout: Option<SkillLoadout>,
    /// Ordered pipeline steps (`raw gathering → intermediate → final craft`), including exact
    /// crafting & sub-material gathering time shares.
    #[serde(default)]
    pub chain_steps: Vec<ChainStepSummary>,
    /// Downstream craft-up targets actively consuming this activity's outputs/drops, ordered by
    /// rank score (highest first) so the player can compare `Sell Raw` vs every craft-up stage.
    #[serde(default)]
    pub craft_up_options: Vec<CraftUpOption>,
    /// `true` when stopping at this stage beats crafting any further along its material chain.
    #[serde(default)]
    pub is_best_stop: bool,
    /// When a downstream craft-up beats stopping here, names the optimal stopping target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_stop_label: Option<String>,
    /// When a downstream craft-up beats stopping here, gives its `+GP/hr` improvement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_stop_delta_gp_per_hr: Option<f64>,
    /// When a downstream craft-up beats stopping here, holds its `ChainTarget` for 1-click jump.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub best_stop_target: Option<ChainTarget>,
    /// Thieving success %, food/Auto-Eat safety, stealth deficit & gear/potion/food advisory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thieving_advisory: Option<ThievingSafetyAdvisory>,
    pub rank_score: f64,
}

fn default_true() -> bool {
    true
}

/// Options controlling [`SimRunner::rank_skill_methods_with_config`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RankingSimOptions {
    pub schedule_aware: bool,
    pub preview_locked: bool,
    pub use_bank_stock: bool,
    pub optimize_owned_gear: bool,
    pub include_craft_ups: bool,
    pub dynamic_leveling: bool,
    pub steady_state_hours: f64,
    pub trials: usize,
}

impl Default for RankingSimOptions {
    fn default() -> Self {
        Self {
            schedule_aware: false,
            preview_locked: false,
            use_bank_stock: true,
            optimize_owned_gear: true,
            include_craft_ups: true,
            dynamic_leveling: true,
            steady_state_hours: 24.0,
            trials: 48,
        }
    }
}

/// Kind of unlockable upgrade evaluated by [`SimRunner::evaluate_upgrade_roi`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpgradeKind {
    ShopPurchase,
    AstrologyNode,
    AgilityShortcut,
    AgilityTechnique,
    ThievingDistraction,
    ThievingHeistBonus,
    MasteryGuildBonus,
    Pet,
    EquipmentUpgrade,
}

/// Request for [`SimRunner::evaluate_upgrade_roi`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpgradeRoiRequest {
    pub profile: PlayerProfile,
    pub target: ChainTarget,
    #[serde(default)]
    pub objective: ObjectiveMetric,
    #[serde(default = "default_true")]
    pub use_bank_stock: bool,
    #[serde(default = "default_true")]
    pub include_unaffordable: bool,
    #[serde(default = "default_roi_max_results")]
    pub max_results: usize,
    #[serde(default = "default_combat_lab_seed")]
    pub seed: u64,
}

fn default_roi_max_results() -> usize {
    12
}

/// Single unlockable upgrade ROI row comparing current profile vs owning that upgrade.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpgradeRoiEntry {
    pub upgrade_id: String,
    pub display_name: String,
    pub icon: String,
    pub kind: UpgradeKind,
    pub constellation_name: Option<String>,
    pub cost_label: String,
    pub cost_gp: f64,
    pub affordable_now: bool,
    pub baseline_gp_per_hr: f64,
    pub upgraded_gp_per_hr: f64,
    pub delta_gp_per_hr: f64,
    pub baseline_xp_per_hr: f64,
    pub upgraded_xp_per_hr: f64,
    pub delta_xp_per_hr: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payback_hours: Option<f64>,
}

/// Full Next-Upgrade ROI Advisor report for a target activity.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct UpgradeRoiReport {
    pub target_label: String,
    pub baseline_gp_per_hr: f64,
    pub baseline_xp_per_hr: f64,
    pub candidates_evaluated: usize,
    pub entries: Vec<UpgradeRoiEntry>,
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
    #[serde(default)]
    pub window: CombatLabWindowSummary,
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
    #[serde(default)]
    pub slayer_blocked_enemies: BTreeSet<String>,
    #[serde(default)]
    pub slayer_available_enemies: Vec<String>,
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

/// Upper order statistic for the 95th percentile of block demand.
/// With independent trials, P(Binomial(n, 0.05) <= allowed misses) <= 0.05.
/// Use the observed maximum when fewer than 59 trials cannot bound that tail.
/// The caller caps n at 256. Compute consecutive probabilities by recurrence.
fn food_budget_index(n: usize) -> usize {
    debug_assert!((1..=256).contains(&n));
    let mut mass = 0.95_f64.powi(n as i32);
    let mut tail = mass;
    for misses in 1..n {
        mass *= (n + 1 - misses) as f64 / (19.0 * misses as f64);
        tail += mass;
        if tail > 0.05 {
            return n - misses;
        }
    }
    0
}

/// Outcomes over the requested window, including runs that stopped early.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CombatLabWindowSummary {
    pub duration_hours: f64,
    pub average_kills: f64,
    /// Slayer Master trials count completed tasks here.
    pub average_clears: f64,
    pub average_food_consumed: f64,
    pub average_death_hours: Option<f64>,
    pub hit_death_trials: usize,
    pub stalled_trials: usize,
    /// Finite stock of the selected food. Slayer tasks can switch foods by enemy.
    pub food_starting_quantity: Option<u64>,
    pub food_depleted_trials: usize,
    /// Conservative estimate of stock for at least 95% of blocks, including
    /// one serving to keep bonuses active. Omitted if food alone falls short.
    #[serde(default)]
    pub food_stock_p95: Option<u64>,
    /// Actual consumption across completed, fully stocked replays. Stock
    /// needed before a preservation roll is not a payment.
    #[serde(default)]
    pub food_full_window_mean: Option<f64>,
    #[serde(default)]
    pub food_budget_trials: usize,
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

    pub fn with_shared_cache_only(
        catalog: Arc<GameCatalog>,
        cache: Arc<MicroBracketCache>,
    ) -> Self {
        Self::with_shared_cache(catalog, cache, PlayerProfile::default())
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

        let probe_profile: std::borrow::Cow<'_, PlayerProfile> = if req.no_bank_consumables {
            std::borrow::Cow::Owned(crate::chain::sanitize_profile_for_no_bank(
                &self.catalog,
                &req.profile,
            ))
        } else {
            std::borrow::Cow::Borrowed(&req.profile)
        };
        let probes = self
            .cache
            .prices
            .checkout(&self.catalog, &probe_profile, token);
        let stage1_target = req.stage1_trials.clamp(1, MAX_SIM_TRIALS);
        let stage2_target = req.stage2_trials.clamp(stage1_target, MAX_SIM_TRIALS);
        let job_id = token.generation();
        let sourcing::InitialPass {
            mut plan,
            mut all_samples,
            mut route_note,
            materials,
            mut treats,
        } = self.initial_pass(req, token, &probes)?;
        let mut stage1_report = aggregate_chain_trials(&self.catalog, req, &plan, &all_samples, 1);
        mark_blocked_rate(&self.catalog, req, &mut stage1_report);
        if let Some(check) = &treats {
            stage1_report.warnings.push(check.message.clone());
        }
        if let Some(note) = &route_note {
            stage1_report.warnings.push(note.clone());
        }

        if matches!(req.mode, CalcMode::AfkSchedule) && stage2_target == stage1_target {
            let sched = req.effective_afk_schedule();
            stage1_report.afk_schedule_report =
                Some(optimize_afk_schedule_for_chain(self, req, &sched, token)?);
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

        if matches!(req.mode, CalcMode::MaxFromStock) {
            plan.seed_stock_probe(&all_samples);
        }
        self.run_trial_range_chunked(
            req,
            &plan,
            stage1_target..stage2_target,
            stage2_chunk_size(),
            token,
            &mut all_samples,
            Some(&progress_cb),
        )?;

        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }

        if let Some(check) = &mut treats {
            check.verify(self, req, token, &mut plan, &mut all_samples)?;
        }
        if !materials.retained(self, req, token, &mut plan, &mut all_samples)? {
            treats = None;
            route_note = Some("Kept the better ingredient route after comparing the full orders across all trials.".into());
        }
        let mut final_report = aggregate_chain_trials(&self.catalog, req, &plan, &all_samples, 2);
        mark_blocked_rate(&self.catalog, req, &mut final_report);
        if let Some(check) = treats {
            final_report.warnings.push(check.message);
        }
        if let Some(note) = route_note {
            final_report.warnings.push(note);
        }

        if matches!(req.mode, CalcMode::AfkSchedule) {
            let sched = req.effective_afk_schedule();
            final_report.afk_schedule_report =
                Some(optimize_afk_schedule_for_chain(self, req, &sched, token)?);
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

    fn recover_item_route(
        &self,
        req: &ChainRequest,
        plan: &crate::chain::ResolvedDagPlan,
        token: &SimJobToken,
        probes: &ProbeBook,
    ) -> Result<Option<crate::chain::ResolvedDagPlan>, SimError> {
        use crate::chain::{SourceSelectionReason, is_repeatable_source};
        let ChainTarget::Item { item_id } = &req.target else {
            return Ok(None);
        };
        let root = &plan.nodes[plan.root_idx];
        if req.objective != ObjectiveMetric::FastestTime
            || !matches!(
                req.mode,
                CalcMode::TargetQuantity(_)
                    | CalcMode::TargetLevel { .. }
                    | CalcMode::TargetXp { .. }
            )
            || root.selection_reason != SourceSelectionReason::AutoOptimized
            || req.preview_locked
            || req.profile.preferred_sources.contains_key(item_id)
            || req
                .node_overrides
                .get(item_id)
                .is_some_and(|o| o.source_id.is_some())
        {
            return Ok(None);
        }
        let mut best = None;
        let mut best_hours = f64::INFINITY;
        for candidate in
            self.catalog
                .acquisition_index
                .sources_for_item(item_id, &req.profile, false)
        {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            if candidate.source_id == root.source_id
                || !candidate.status.is_unlocked()
                || !is_repeatable_source(&self.catalog, &candidate)
            {
                continue;
            }
            let mut probe = req.clone();
            probe
                .node_overrides
                .entry(item_id.clone())
                .or_default()
                .source_id = Some(candidate.source_id.clone());
            let Ok(mut other) = resolve_dag_plan_with_probes(
                &self.catalog,
                &probe,
                Some(&self.cache),
                Some(probes),
            ) else {
                continue;
            };
            if other.nodes[other.root_idx].source_id != candidate.source_id {
                continue;
            }
            // Pinned alternatives and automatic recovery must price the same
            // underlying ingredients. A crop whose first seed source failed
            // can still be grown with a different unlocked seed source.
            if matches!(
                other.nodes[other.root_idx].source_kind,
                SourceKind::Recipe { .. } | SourceKind::Passive { .. }
            ) {
                let mut samples = Vec::with_capacity(2);
                self.run_trial_range_chunked(&probe, &other, 0..2, 2, token, &mut samples, None)?;
                self.compare_materials(&probe, token, probes, &mut other, &mut samples)?;
            }
            // Recheck with independent seeds before accepting a different
            // route. Both published stages still replay the winning plan.
            let trials = if sourcing::risky(&other) { 8u64 } else { 2 };
            let mut hours = 0.;
            for i in 0..trials {
                let salt =
                    0x6814_a851_2989_4e42u64.wrapping_add(i.wrapping_mul(0x9E37_79B9_7F4A_7C15));
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
                let s = simulate_chain_trial(
                    &self.catalog,
                    &probe,
                    &other,
                    Some(&self.cache),
                    req.seed ^ salt,
                    false,
                );
                if s.incomplete || s.died || s.xp_goal_unmet || s.lethal_oneshot_warning {
                    hours = f64::INFINITY;
                    break;
                }
                hours += s.denominator_hours;
            }
            let hours = hours / trials as f64;
            if hours < best_hours {
                best_hours = hours;
                let selected = &mut other.nodes[other.root_idx];
                selected.selection_reason = SourceSelectionReason::AutoOptimized;
                selected.override_cfg = root.override_cfg.clone();
                best = Some(other);
            }
        }
        Ok(best)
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
        let sanitized_req;
        let req = if req.no_bank_consumables {
            let mut r = req.clone();
            r.profile = crate::chain::sanitize_profile_for_no_bank(&self.catalog, &req.profile);
            r.use_bank_for_submaterials = false;
            sanitized_req = r;
            &sanitized_req
        } else {
            req
        };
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
                    Ok(crate::chain::simulate_chain_trial_presanitized(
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

        let probe_profile: std::borrow::Cow<'_, PlayerProfile> = if req.no_bank_consumables {
            std::borrow::Cow::Owned(crate::chain::sanitize_profile_for_no_bank(
                &self.catalog,
                &req.profile,
            ))
        } else {
            std::borrow::Cow::Borrowed(&req.profile)
        };
        let probes = self
            .cache
            .prices
            .checkout(&self.catalog, &probe_profile, token);
        let preview_trials = req.stage1_trials.clamp(1, 150);
        let mut base_req = req.clone();
        base_req.stage1_trials = preview_trials;
        base_req.stage2_trials = preview_trials;
        let (baseline_plan, baseline_report) = self.source_preview(&base_req, token, &probes)?;
        let target_node = find_plan_node_by_path(&baseline_plan, node_path)
            .ok_or_else(|| SimError::InvalidNodePath(node_path.join("/")))?;

        let target_item_id = target_node.item_id.clone();
        let target_path_key = target_node.node_path_key.clone();
        let target_path_vec = target_node.node_path.clone();
        let current_source_id = target_node.source_id.clone();
        let is_currency = target_node.is_currency;

        let candidates = if is_currency {
            self.catalog
                .acquisition_index
                .sources_for_currency(&target_item_id, &req.profile, true)
        } else {
            self.catalog
                .acquisition_index
                .sources_for_item(&target_item_id, &req.profile, true)
        };

        let filtered: Vec<_> = candidates
            .into_iter()
            .filter(|c| {
                if c.source_id == current_source_id {
                    return true;
                }
                // A payable tool can unlock the selected source inside the chain.
                // Keep that selection without exposing unrelated locked sources.
                if !req.preview_locked && !c.status.is_unlocked() {
                    return false;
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
                        blocked_reason: baseline_report.blocked_reason.clone(),
                        wall_clock_hours: baseline_report.wall_clock_hours,
                        active_hours: baseline_report.active_hours,
                        passive_wall_hours: baseline_report.passive_wall_hours,
                        denominator_hours: baseline_report.denominator_hours,
                        effective_target_xp_per_hr: baseline_report.effective_target_xp_per_hr,
                        total_combined_xp_per_hr: baseline_report.total_combined_xp_per_hr,
                        true_net_gp_per_hr: baseline_report.true_net_gp_per_hr,
                        net_gp_total: baseline_report.output_gp + baseline_report.byproduct_gp
                            - baseline_report.direct_gp
                            - baseline_report.banked_gp
                            - baseline_report.gp_non_self_farmed_consumables,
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

                let alt_report = match self.source_preview(&alt_req, token, &probes) {
                    Ok((_, report)) => report,
                    Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                    Err(_) => return Ok(None),
                };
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
                    blocked_reason: alt_report.blocked_reason.clone(),
                    wall_clock_hours: alt_report.wall_clock_hours,
                    active_hours: alt_report.active_hours,
                    passive_wall_hours: alt_report.passive_wall_hours,
                    denominator_hours: alt_report.denominator_hours,
                    effective_target_xp_per_hr: alt_report.effective_target_xp_per_hr,
                    total_combined_xp_per_hr: alt_report.total_combined_xp_per_hr,
                    true_net_gp_per_hr: alt_report.true_net_gp_per_hr,
                    net_gp_total: alt_report.output_gp + alt_report.byproduct_gp
                        - alt_report.direct_gp
                        - alt_report.banked_gp
                        - alt_report.gp_non_self_farmed_consumables,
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
                .then_with(|| a.blocked_reason.is_some().cmp(&b.blocked_reason.is_some()))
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
        self.rank_skill_methods_with_config(
            profile,
            skill_id,
            objective,
            RankingSimOptions {
                schedule_aware,
                preview_locked,
                use_bank_stock,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: true,
                steady_state_hours: 24.0,
                trials: 12,
            },
            token,
            on_batch,
        )
    }

    /// Full-control ranking engine supporting 1,152h (`48 × 24h`) Dynamic pure Monte Carlo,
    /// `Best Owned` gear/consumables/combat-style auto-optimization, and `Use Bank` / `No Bank`.
    pub fn rank_skill_methods_with_config(
        &self,
        profile: &PlayerProfile,
        skill_id: Option<&str>,
        objective: ObjectiveMetric,
        options: RankingSimOptions,
        token: &SimJobToken,
        on_batch: impl Fn(Vec<SkillRankingRow>),
    ) -> Result<Vec<SkillRankingRow>, SimError> {
        self.rank_skill_methods_with_progress(
            profile,
            skill_id,
            objective,
            options,
            true,
            token,
            on_batch,
            |_, _, _| {},
        )
    }

    /// Variant of [`Self::rank_skill_methods_with_config`] that also reports per-candidate
    /// completion progress `(done, total, display_name)` from parallel Rayon workers.
    /// When `stream_batches` is `false` (e.g. background cache prewarming), all candidates run in
    /// one barrier-free `par_iter()` across every CPU core for maximum multi-core saturation.
    #[allow(clippy::too_many_arguments)]
    pub fn rank_skill_methods_with_progress(
        &self,
        profile: &PlayerProfile,
        skill_id: Option<&str>,
        objective: ObjectiveMetric,
        options: RankingSimOptions,
        stream_batches: bool,
        token: &SimJobToken,
        on_batch: impl Fn(Vec<SkillRankingRow>),
        on_progress: impl Fn(usize, usize, &str) + Sync,
    ) -> Result<Vec<SkillRankingRow>, SimError> {
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }

        // In No Bank mode, sanitize bank/consumable stocks and optional Deplete consumables once
        // for the entire scan and isolate `PricePool` from raw-profile cached probes.
        let scan_profile: std::borrow::Cow<'_, PlayerProfile> = if options.use_bank_stock {
            std::borrow::Cow::Borrowed(profile)
        } else {
            std::borrow::Cow::Owned(crate::chain::sanitize_profile_for_no_bank(
                &self.catalog,
                profile,
            ))
        };

        // Reserve scan invalidation guard immediately before checkout/enumeration so a
        // concurrent `clear_profile` / `clear_all_persisted` invalidates this scan reliably.
        let use_schedule = options.schedule_aware || objective == ObjectiveMetric::BestAfkSchedule;
        let eval_schedule = if profile.afk_schedule.is_continuous() {
            AfkSchedule::SingleWindow {
                hours: 24.0,
                offline_cap_hours: profile.offline_cap_hours,
            }
        } else {
            profile.afk_schedule.clone()
        };
        let ranking_scan = self.cache.rankings.scan(
            &self.catalog,
            profile,
            &scan_profile,
            use_schedule,
            // Continuous resupply and one explicit 24-hour check-in share
            // a comparison horizon, but passive stock evolves differently.
            &profile.afk_schedule,
        );

        // Route exclusions and guild projections belong to this job.
        let probes = self
            .cache
            .prices
            .checkout(&self.catalog, &scan_profile, token);
        let effective_include_craft_ups = options.include_craft_ups
            && !(skill_id.is_some()
                && matches!(objective, ObjectiveMetric::EffectiveTargetXpPerHr));
        let candidates = self.enumerate_ranking_candidates(
            profile,
            skill_id,
            options.preview_locked,
            effective_include_craft_ups,
        );
        let mut non_combat_candidates: Vec<RankingCandidate> = Vec::new();
        let mut combat_candidates: Vec<RankingCandidate> = Vec::new();
        for c in candidates {
            if matches!(c.target, ChainTarget::Combat(_)) {
                combat_candidates.push(c);
            } else {
                non_combat_candidates.push(c);
            }
        }
        // Showing future methods must not change the representative used to
        // optimize owned gear, or let a hypothetical fight displace a real one
        // from the refinement shortlist. Preserve order within each group.
        if options.preview_locked {
            for group in [&mut non_combat_candidates, &mut combat_candidates] {
                group.sort_by_key(|c| !c.requirement_status.is_unlocked());
            }
        }
        let estimated_deep_combat = combat_candidates.len().min(20);
        let progress_total =
            non_combat_candidates.len() + combat_candidates.len() + estimated_deep_combat;
        let no_bank_loadouts_unchanged = if options.use_bank_stock {
            let s = crate::chain::sanitize_profile_for_no_bank(&self.catalog, profile);
            s.skill_loadouts == profile.skill_loadouts
                && s.equipped_toolbelt_items == profile.equipped_toolbelt_items
                && s.slayer_preferences.enemy_loadouts == profile.slayer_preferences.enemy_loadouts
                && s.owned_pool.owned_items == profile.owned_pool.owned_items
        } else {
            false
        };
        on_progress(0, progress_total, "Optimizing gear…");

        let mut all_rows: Vec<SkillRankingRow> =
            Vec::with_capacity(non_combat_candidates.len() + combat_candidates.len());

        // Precompute Best Owned gear/consumables per non-combat skill ONCE per scan
        let owned_skill_loadouts: BTreeMap<String, (SkillLoadout, usize)> =
            if options.optimize_owned_gear && !non_combat_candidates.is_empty() {
                self.precompute_owned_skill_loadouts(
                    &scan_profile,
                    &non_combat_candidates,
                    objective,
                    options.use_bank_stock,
                    Some(&ranking_scan),
                    token,
                )?
            } else {
                BTreeMap::new()
            };

        let completed = std::sync::atomic::AtomicUsize::new(0);

        // 1. Evaluate all non-combat candidates in parallel across all CPU threads
        {
            let scan = &ranking_scan;
            let chunk_size = if stream_batches {
                ranking_stream_batch_size()
            } else {
                non_combat_candidates.len().max(1)
            };
            for chunk in non_combat_candidates.chunks(chunk_size) {
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
                let batch_res: Result<Vec<SkillRankingRow>, SimError> = chunk
                    .par_iter()
                    .map(|cand| {
                        let row = scan.evaluate(
                            &self.catalog,
                            &scan_profile,
                            cand,
                            objective,
                            use_schedule,
                            &eval_schedule,
                            options,
                            owned_skill_loadouts.get(&cand.skill_id),
                            token,
                            || {
                                self.evaluate_ranking_candidate(
                                    &probes,
                                    &scan_profile,
                                    cand,
                                    objective,
                                    use_schedule,
                                    &eval_schedule,
                                    options,
                                    &owned_skill_loadouts,
                                    no_bank_loadouts_unchanged,
                                    Some(scan),
                                    token,
                                )
                            },
                        )?;
                        let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
                        on_progress(done, progress_total, &row.display_name);
                        Ok(row)
                    })
                    .collect();

                let mut batch = batch_res?;
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
                if stream_batches {
                    batch.sort_by(|a, b| {
                        compare_rankings(b, a, objective)
                            .then_with(|| a.target_id.cmp(&b.target_id))
                    });
                    on_batch(batch.clone());
                }
                all_rows.extend(batch);
            }
        }

        // 2. Two-Stage Adaptive Combat Engine:
        //    - Stage 1: Precompute Best Owned Melee/Ranged/Magic presets ONCE (<5ms), instantly
        //      flag analytically lethal mobs (0ms MC), and fast-screen remaining mobs with short
        //      tick-accurate MC + exact analytical drop-table EV so rare-drop mobs never miss Top 20.
        //    - Stage 2: Deep-refine Top-20 contenders (union of Top 15 GP, Top 15 XP, Top 5 KPH)
        //      with full per-mob slot-by-slot Best Owned gear optimization + 24x4h (96h) Dynamic MC!
        if !combat_candidates.is_empty() {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            let combat_presets_arc: Arc<Vec<OwnedCombatPreset>> = if options.optimize_owned_gear {
                if let Some(cached) = ranking_scan.get_combat_presets(options.use_bank_stock) {
                    cached
                } else {
                    let presets = if options.use_bank_stock {
                        precompute_owned_combat_presets(&self.catalog, &scan_profile)
                    } else {
                        let mut presets = crate::optimizer::combat_presets(
                            &self.catalog,
                            &scan_profile,
                            true,
                            |_| true,
                        );
                        let mut reach_cache = crate::chain::ReachableSourceCache::default();
                        for p in &mut presets {
                            crate::chain::sanitize_combat_preset_no_bank(
                                &self.catalog,
                                &scan_profile,
                                &mut p.loadout,
                                &mut reach_cache,
                            );
                        }
                        presets
                    };
                    let arc = Arc::new(presets);
                    ranking_scan.put_combat_presets(options.use_bank_stock, Arc::clone(&arc));
                    arc
                }
            } else {
                Arc::new(vec![OwnedCombatPreset {
                    style_label: "Equipped",
                    is_equipped_baseline: true,
                    loadout: scan_profile.loadout_for_skill("MelvorBase:Combat"),
                    swaps: 0,
                }])
            };
            let combat_presets: &[OwnedCombatPreset] = &combat_presets_arc;
            let shared_screen_dep =
                ranking_scan.build_combat_screen_dep(&self.catalog, &scan_profile, combat_presets);
            let kept_items: BTreeSet<String> = scan_profile.keep_items.iter().cloned().collect();

            let mut screened_combat: Vec<SkillRankingRow> = combat_candidates
                .par_iter()
                .map(|cand| {
                    if token.is_cancelled() {
                        return Err(SimError::Cancelled);
                    }
                    let row = if let Some(mut cached) = ranking_scan.get_combat_screen(
                        cand,
                        &shared_screen_dep,
                        options.optimize_owned_gear,
                        options.use_bank_stock,
                        options.preview_locked,
                    ) {
                        cached.rank_score = compute_combat_screen_rank_score(&cached, objective);
                        cached
                    } else {
                        let row = self.screen_combat_candidate(
                            &scan_profile,
                            cand,
                            objective,
                            combat_presets,
                            &kept_items,
                            options.optimize_owned_gear,
                            options.use_bank_stock,
                            options.preview_locked,
                            token,
                        )?;
                        ranking_scan.put_combat_screen(
                            cand,
                            Arc::clone(&shared_screen_dep),
                            options.optimize_owned_gear,
                            options.use_bank_stock,
                            options.preview_locked,
                            row.clone(),
                        );
                        row
                    };
                    let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
                    on_progress(done, progress_total, &row.display_name);
                    Ok(row)
                })
                .collect::<Result<Vec<_>, SimError>>()?;

            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }

            // Stream Stage-1 Combat screen immediately when streaming batches so the table paints fast!
            if stream_batches && !screened_combat.is_empty() {
                let mut preview = screened_combat.clone();
                preview.sort_by(|a, b| {
                    compare_rankings(b, a, objective).then_with(|| a.target_id.cmp(&b.target_id))
                });
                on_batch(preview);
            }

            // Pick Top-20 contenders: union of Top 15 GP/hr, Top 15 XP/hr, Top 5 KPH (non-lethal)
            let first_locked =
                screened_combat.partition_point(|r| r.requirement_status.is_unlocked());
            let mut contender_indices =
                select_top_combat_contenders(&screened_combat[..first_locked], 20);
            if first_locked < screened_combat.len() && contender_indices.len() < 20 {
                let extra = select_top_combat_contenders(
                    &screened_combat[first_locked..],
                    20 - contender_indices.len(),
                );
                contender_indices.extend(extra.into_iter().map(|i| i + first_locked));
            }
            let deep_combat_options = RankingSimOptions {
                trials: options.trials.min(24),
                steady_state_hours: options.steady_state_hours.min(4.0),
                ..options
            };

            let scan = &ranking_scan;
            let refined: Vec<(usize, SkillRankingRow)> = contender_indices
                .par_iter()
                .map(|&idx| {
                    if token.is_cancelled() {
                        return Err(SimError::Cancelled);
                    }
                    let cand = &combat_candidates[idx];
                    let row = scan.evaluate(
                        &self.catalog,
                        &scan_profile,
                        cand,
                        objective,
                        use_schedule,
                        &eval_schedule,
                        deep_combat_options,
                        None,
                        token,
                        || {
                            self.evaluate_ranking_candidate(
                                &probes,
                                &scan_profile,
                                cand,
                                objective,
                                use_schedule,
                                &eval_schedule,
                                deep_combat_options,
                                &owned_skill_loadouts,
                                false,
                                Some(scan),
                                token,
                            )
                        },
                    )?;
                    let done = completed.fetch_add(1, Ordering::Relaxed) + 1;
                    on_progress(done, progress_total, &format!("Deep: {}", row.display_name));
                    Ok((idx, row))
                })
                .collect::<Result<Vec<_>, SimError>>()?;

            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }

            let mut refined_batch = Vec::with_capacity(refined.len());
            for (idx, row) in refined {
                screened_combat[idx] = row.clone();
                refined_batch.push(row);
            }
            if stream_batches && !refined_batch.is_empty() {
                refined_batch.sort_by(|a, b| {
                    compare_rankings(b, a, objective).then_with(|| a.target_id.cmp(&b.target_id))
                });
                on_batch(refined_batch);
            }
            all_rows.extend(screened_combat);
        }

        if options.preview_locked {
            all_rows.sort_by_key(|r| !r.requirement_status.is_unlocked());
            let first_locked = all_rows.partition_point(|r| r.requirement_status.is_unlocked());
            let (available, previews) = all_rows.split_at_mut(first_locked);
            annotate_craft_up_chains(available);
            annotate_craft_up_chains(previews);
        } else {
            annotate_craft_up_chains(&mut all_rows);
        }

        all_rows.sort_by(|a, b| {
            compare_rankings(b, a, objective).then_with(|| a.target_id.cmp(&b.target_id))
        });

        ranking_scan.publish(token)?;
        Ok(all_rows)
    }

    fn precompute_owned_skill_loadouts(
        &self,
        profile: &PlayerProfile,
        candidates: &[RankingCandidate],
        objective: ObjectiveMetric,
        include_consumables: bool,
        ranking_scan: Option<&ranking_cache::Scan>,
        token: &SimJobToken,
    ) -> Result<BTreeMap<String, (SkillLoadout, usize)>, SimError> {
        let mut reps_by_skill: BTreeMap<String, &RankingCandidate> = BTreeMap::new();
        for cand in candidates {
            if cand.skill_id == "MelvorBase:Combat"
                || cand.skill_id == "MelvorBase:Slayer"
                || cand.skill_id == "MelvorBase:Thieving"
            {
                continue;
            }
            reps_by_skill.entry(cand.skill_id.clone()).or_insert(cand);
        }
        let goal = match objective {
            ObjectiveMetric::TrueNetGpPerHr => AutoEquipGoal::MaxNetGpPerHr,
            ObjectiveMetric::FastestTime => AutoEquipGoal::FastestActionSpeed,
            _ => AutoEquipGoal::MaxXpPerHr,
        };
        type OwnedSkillLoadoutEntry = (String, Option<(SkillLoadout, usize)>);
        let pairs: Vec<(String, &RankingCandidate)> = reps_by_skill.into_iter().collect();
        let results: Result<Vec<OwnedSkillLoadoutEntry>, SimError> = pairs
            .par_iter()
            .map(|(sid, cand)| {
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
                if let Some(scan) = ranking_scan
                    && let Some(cached) = scan.get_owned_skill_loadout(
                        include_consumables,
                        objective,
                        sid,
                        &cand.target_id,
                    )
                {
                    return Ok((sid.clone(), cached));
                }
                let ae_target = match &cand.target {
                    ChainTarget::SkillAction(st) => AutoEquipTarget::SkillAction(st.clone()),
                    ChainTarget::Passive(pt) => AutoEquipTarget::Passive(pt.clone()),
                    _ => return Ok((sid.clone(), None)),
                };
                let val = match crate::optimizer::auto_equip_best_owned_with_token(
                    &self.catalog,
                    profile,
                    &ae_target,
                    goal,
                    include_consumables,
                    Some(&self.cache),
                    Some(token),
                ) {
                    Ok(res) if !res.slot_diffs.is_empty() => {
                        let improved = match goal {
                            AutoEquipGoal::MaxNetGpPerHr => res.delta_net_gp_per_hr > 1.0,
                            AutoEquipGoal::FastestActionSpeed => res.delta_actions_per_hr > 0.01,
                            _ => res.delta_xp_per_hr > 1.0 || res.delta_net_gp_per_hr > 1.0,
                        };
                        if improved {
                            Some((res.recommended_loadout, res.slot_diffs.len()))
                        } else {
                            None
                        }
                    }
                    Ok(_) => None,
                    Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                    Err(_) => None,
                };
                if let Some(scan) = ranking_scan {
                    scan.put_owned_skill_loadout(
                        include_consumables,
                        objective,
                        sid.clone(),
                        cand.target_id.clone(),
                        val.clone(),
                    );
                }
                Ok((sid.clone(), val))
            })
            .collect();

        let mut out = BTreeMap::new();
        for (sid, opt) in results? {
            if let Some(v) = opt {
                out.insert(sid, v);
            }
        }
        Ok(out)
    }

    /// Evaluates every currently unlockable Shop Upgrade & Astrology Node that the player does
    /// not yet own against `req.target` using Common Random Numbers differential simulation,
    /// returning exact `+GP/hr`, `+XP/hr`, cost, affordability, and payback hours.
    pub fn evaluate_upgrade_roi(
        &self,
        req: &UpgradeRoiRequest,
        token: &SimJobToken,
    ) -> Result<UpgradeRoiReport, SimError> {
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }

        let make_chain_req = |prof: PlayerProfile| {
            let mut creq = ChainRequest::new(prof, req.target.clone());
            creq.mode = CalcMode::SteadyState;
            creq.objective = req.objective;
            creq.denominator = RateDenominator::WallClockMax;
            creq.progression_mode = Some(ProgressionMode::Dynamic);
            creq.steady_state_hours = 8.0;
            creq.stage1_trials = 16;
            creq.stage2_trials = 16;
            creq.seed = req.seed;
            creq.use_bank_for_submaterials = req.use_bank_stock;
            creq.no_bank_consumables = !req.use_bank_stock;
            creq
        };

        let base_sanitized: Option<PlayerProfile> = (!req.use_bank_stock)
            .then(|| crate::chain::sanitize_profile_for_no_bank(&self.catalog, &req.profile));
        let base_checkout_profile = base_sanitized.as_ref().unwrap_or(&req.profile);
        let base_probes = self
            .cache
            .prices
            .checkout(&self.catalog, base_checkout_profile, token);
        // Keep mutated upgraded_profile probes off the shared 64-entry PricePool FIFO so
        // evaluating 30-60 hypothetical upgrades never evicts the baseline profile's entries.
        let local_probes = base_probes.with_fresh_caches(token);
        let eval_chain = |prof: &PlayerProfile,
                          capture: bool,
                          probes: &ProbeBook|
         -> Result<ChainSimulationReport, SimError> {
            let creq = make_chain_req(prof.clone());
            let plan =
                resolve_dag_plan_with_probes(&self.catalog, &creq, Some(&self.cache), Some(probes))
                    .map_err(SimError::InvalidTarget)?;
            let samples: Vec<ChainTrialSample> = (0..creq.stage1_trials)
                .into_par_iter()
                .map(|t| {
                    if token.is_cancelled() {
                        return Err(SimError::Cancelled);
                    }
                    Ok(simulate_chain_trial(
                        &self.catalog,
                        &creq,
                        &plan,
                        Some(&self.cache),
                        creq.seed
                            .wrapping_add((t as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
                        capture && t == 0,
                    ))
                })
                .collect::<Result<Vec<_>, SimError>>()?;
            Ok(aggregate_chain_trials(
                &self.catalog,
                &creq,
                &plan,
                &samples,
                1,
            ))
        };

        let baseline = eval_chain(&req.profile, true, &base_probes)?;
        let target_label = baseline.root.display_name.clone();
        let root_skill = baseline.root.skill_id.clone();
        let root_loadout =
            baseline
                .root
                .loadout_used
                .clone()
                .unwrap_or_else(|| match &req.target {
                    ChainTarget::Combat(
                        CombatTarget::Enemy(eid) | CombatTarget::EnemyInArea { enemy_id: eid, .. },
                    ) => req.profile.loadout_for_enemy(eid),
                    _ => match &baseline.root.source_kind {
                        SourceKind::CombatDrop { enemy_id, .. } => {
                            req.profile.loadout_for_enemy(enemy_id)
                        }
                        _ => root_skill
                            .as_deref()
                            .map(|s| req.profile.loadout_for_skill(s))
                            .unwrap_or_default(),
                    },
                });

        let is_combat_root = matches!(req.target, ChainTarget::Combat(_))
            || matches!(
                baseline.root.source_kind,
                SourceKind::CombatDrop { .. }
                    | SourceKind::DungeonReward { .. }
                    | SourceKind::CombatAreaReward { .. }
                    | SourceKind::SlayerMaster { .. }
            )
            || root_skill
                .as_deref()
                .is_some_and(crate::stats::is_combat_skill);

        // Build a fast stat-probe ModifierContext matching the root activity so we can eliminate
        // unrelated upgrades in microseconds before running full Monte Carlo.
        let mut probe_ctx = match &req.target {
            ChainTarget::Combat(_) => ModifierContext::for_combat(),
            _ => match &baseline.root.source_kind {
                SourceKind::CombatDrop { .. }
                | SourceKind::DungeonReward { .. }
                | SourceKind::CombatAreaReward { .. }
                | SourceKind::SlayerMaster { .. } => ModifierContext::for_combat(),
                _ => root_skill
                    .as_deref()
                    .map(ModifierContext::for_skill)
                    .unwrap_or_default(),
            },
        };
        match &req.target {
            ChainTarget::SkillAction(st) => match st {
                SkillActionTarget::Woodcutting { recipe_id }
                | SkillActionTarget::Mining { recipe_id }
                | SkillActionTarget::Fishing { recipe_id, .. }
                | SkillActionTarget::Artisan { recipe_id, .. }
                | SkillActionTarget::Cooking { recipe_id }
                | SkillActionTarget::Herblore { recipe_id }
                | SkillActionTarget::Firemaking { recipe_id } => {
                    probe_ctx = probe_ctx.with_recipe(recipe_id);
                }
                SkillActionTarget::Thieving { recipe_id } => {
                    enrich_roi_probe_from_recipe(
                        &self.catalog,
                        &mut probe_ctx,
                        "MelvorBase:Thieving",
                        recipe_id,
                    );
                }
                SkillActionTarget::Hunting { animal_id } => {
                    probe_ctx = probe_ctx.with_hunting_animal(animal_id);
                }
                SkillActionTarget::Astrology { constellation_id } => {
                    probe_ctx = probe_ctx.with_recipe(constellation_id);
                    probe_ctx.astrology_constellation_id = Some(constellation_id.clone());
                }
                SkillActionTarget::Agility { course_id, path_id } => {
                    probe_ctx = probe_ctx.with_recipe(course_id);
                    probe_ctx.agility_course_id = Some(course_id.clone());
                    probe_ctx.agility_path_id = Some(path_id.clone());
                }
            },
            ChainTarget::Passive(pt) => match pt {
                PassiveTarget::Farming { recipe_id } | PassiveTarget::GrainMill { recipe_id } => {
                    probe_ctx = probe_ctx.with_recipe(recipe_id);
                }
                PassiveTarget::Ranching {
                    animal_id,
                    target_item_id,
                } => {
                    probe_ctx = probe_ctx.with_recipe(animal_id);
                    probe_ctx.ranching_animal_id = Some(animal_id.clone());
                    if let Some(tid) = target_item_id {
                        probe_ctx = probe_ctx.with_item(tid);
                    }
                }
            },
            ChainTarget::Combat(ct) => match ct {
                CombatTarget::Enemy(eid) => {
                    probe_ctx.enemy_id = Some(eid.clone());
                    if let Some(aid) = find_enemy_area(&self.catalog, eid) {
                        probe_ctx = probe_ctx.with_combat_area(aid);
                    }
                }
                CombatTarget::EnemyInArea { enemy_id, area_id } => {
                    probe_ctx.enemy_id = Some(enemy_id.clone());
                    probe_ctx = probe_ctx.with_combat_area(area_id);
                }
                CombatTarget::Dungeon(did) => {
                    probe_ctx = probe_ctx.with_combat_area(did);
                }
                CombatTarget::SlayerMaster(mid) => {
                    probe_ctx = probe_ctx.with_fighting_slayer_task(true);
                    probe_ctx.slayer_master_id = Some(mid.clone());
                }
            },
            ChainTarget::Item { item_id } => {
                probe_ctx = probe_ctx.with_item(item_id);
            }
            ChainTarget::Currency { currency_id } => {
                probe_ctx.currency_id = Some(currency_id.clone());
            }
        }
        // Populate any remaining activity context from the resolved root `source_kind`
        // (essential for `ChainTarget::Item`, `ChainTarget::Currency`, and `ChainTarget::Passive`).
        match &baseline.root.source_kind {
            SourceKind::Gathering {
                skill_id,
                recipe_id,
            }
            | SourceKind::Recipe {
                skill_id,
                recipe_id,
            }
            | SourceKind::Passive {
                skill_id,
                recipe_id,
            } => {
                if probe_ctx.recipe_id.is_none() && probe_ctx.hunting_animal_id.is_none() {
                    enrich_roi_probe_from_recipe(
                        &self.catalog,
                        &mut probe_ctx,
                        skill_id,
                        recipe_id,
                    );
                }
            }
            SourceKind::CombatDrop { enemy_id, area_ids } => {
                if probe_ctx.enemy_id.is_none() {
                    probe_ctx.enemy_id = Some(enemy_id.clone());
                }
                if probe_ctx.combat_area_id.is_none()
                    && let Some(aid) = area_ids
                        .first()
                        .map(String::as_str)
                        .or_else(|| find_enemy_area(&self.catalog, enemy_id))
                {
                    probe_ctx = probe_ctx.with_combat_area(aid);
                }
            }
            SourceKind::DungeonReward { dungeon_id } => {
                if probe_ctx.combat_area_id.is_none() {
                    probe_ctx = probe_ctx.with_combat_area(dungeon_id);
                }
            }
            SourceKind::CombatAreaReward { area_id } => {
                if probe_ctx.combat_area_id.is_none() {
                    probe_ctx = probe_ctx.with_combat_area(area_id);
                }
            }
            SourceKind::AgilityReward { course_id, path_id } => {
                if probe_ctx.recipe_id.is_none() {
                    probe_ctx = probe_ctx.with_recipe(course_id);
                }
                if probe_ctx.agility_course_id.is_none() {
                    probe_ctx.agility_course_id = Some(course_id.clone());
                }
                if probe_ctx.agility_path_id.is_none() {
                    probe_ctx.agility_path_id.clone_from(path_id);
                }
            }
            SourceKind::SlayerMaster { master_id } => {
                probe_ctx = probe_ctx.with_fighting_slayer_task(true);
                if probe_ctx.slayer_master_id.is_none() {
                    probe_ctx.slayer_master_id = Some(master_id.clone());
                }
            }
            SourceKind::BuryItem { item_id } | SourceKind::SellItem { item_id, .. } => {
                if probe_ctx.item_id.is_none() {
                    probe_ctx = probe_ctx.with_item(item_id);
                }
            }
            SourceKind::RewardMode { skill_id, .. } if probe_ctx.skill_id.is_none() => {
                probe_ctx.skill_id = Some(skill_id.clone());
            }
            _ => {}
        }
        let base_stats = crate::stats::aggregate_stats_numeric(
            &self.catalog,
            &req.profile,
            &root_loadout,
            &probe_ctx,
        );
        let roi_relevance = RoiRelevanceCtx {
            catalog: &self.catalog,
            is_combat_root,
            root_skill: root_skill.as_deref(),
            root_loadout: &root_loadout,
            probe_ctx: &probe_ctx,
            root_item_id: &baseline.root.item_id,
        };

        let stats_differ = |a: &AggregatedStats, b: &AggregatedStats| -> bool {
            if a.global_stats.len() != b.global_stats.len()
                || a.component_stats.len() != b.component_stats.len()
            {
                return true;
            }
            for (k, av) in &a.global_stats {
                if b.global_stats
                    .get(k)
                    .is_none_or(|bv| (av.final_value - bv.final_value).abs() > 1e-9)
                {
                    return true;
                }
            }
            for (k, av) in &a.component_stats {
                if b.component_stats
                    .get(k)
                    .is_none_or(|bv| (av.final_value - bv.final_value).abs() > 1e-9)
                {
                    return true;
                }
            }
            (a.auto_eat_threshold.final_value - b.auto_eat_threshold.final_value).abs() > 1e-9
                || (a.auto_eat_limit.final_value - b.auto_eat_limit.final_value).abs() > 1e-9
                || (a.auto_eat_efficiency.final_value - b.auto_eat_efficiency.final_value).abs()
                    > 1e-9
        };

        struct RoiCandidate {
            upgrade_id: String,
            display_name: String,
            icon: String,
            kind: UpgradeKind,
            constellation_name: Option<String>,
            cost_label: String,
            cost_gp: f64,
            affordable_now: bool,
            has_unpriced_currency: bool,
            craft_item_id: Option<String>,
            upgraded_profile: PlayerProfile,
        }

        let mut candidates: Vec<RoiCandidate> = Vec::new();
        let lookup = RequirementLookup::from_catalog(&self.catalog);
        let mut seen_shop_ids: BTreeSet<String> = BTreeSet::new();
        let mut seen_upgrade_ids: BTreeSet<String> = BTreeSet::new();

        // Helper to evaluate CostBundle into (cost_gp, cost_label, affordable_now)
        let eval_cost_bundle = |costs: &mi2_data::CostBundle| -> (f64, String, bool) {
            let mut cost_gp = 0.0;
            let mut cost_parts: Vec<String> = Vec::new();
            let mut affordable = true;
            for c in &costs.currencies {
                if c.quantity <= 0 {
                    continue;
                }
                let have = req.profile.owned_pool.currency(&c.currency_id);
                if have < c.quantity {
                    affordable = false;
                }
                if is_gp_currency(&c.currency_id) {
                    cost_gp += c.quantity as f64;
                    cost_parts.push(format!("{} GP", format_compact_int(c.quantity)));
                } else {
                    let cname = self
                        .catalog
                        .currencies
                        .get(&c.currency_id)
                        .map(|cc| cc.display_name_short.as_str())
                        .unwrap_or(&c.currency_id);
                    cost_parts.push(format!("{} {cname}", format_compact_int(c.quantity)));
                }
            }
            for it in &costs.items {
                if it.quantity <= 0 {
                    continue;
                }
                if req.profile.owned_pool.bank_quantity(&it.item_id) < it.quantity as u64 {
                    affordable = false;
                }
                cost_gp +=
                    it.quantity as f64 * item_opportunity_value_gp(&self.catalog, &it.item_id);
                let iname = self
                    .catalog
                    .items
                    .get(&it.item_id)
                    .map(|i| i.display_name.as_str())
                    .unwrap_or(&it.item_id);
                cost_parts.push(format!("{} {iname}", format_compact_int(it.quantity)));
            }
            let label = if cost_parts.is_empty() {
                "Free".to_string()
            } else {
                cost_parts.join(" + ")
            };
            (cost_gp, label, affordable)
        };

        let has_non_gp_currency = |costs: &mi2_data::CostBundle| {
            costs
                .currencies
                .iter()
                .any(|c| c.quantity > 0 && !is_gp_currency(&c.currency_id))
        };

        // Evaluate purchase gates before crediting ownership, including category/display gates.
        let mut scratch = req.profile.clone();
        let probe_shop_purchase = |sp: &mi2_data::ShopPurchase, scratch: &mut PlayerProfile| {
            let owned = req.profile.shop_purchase_count(&sp.id);
            if mi2_data::availability::DISABLED_SHOP_PURCHASES.contains(&sp.id.as_str())
                || i64::from(owned) >= sp.default_buy_limit.max(1)
            {
                return None;
            }
            let reqs = self.catalog.effective_shop_purchase_requirements(sp);
            if !evaluate_requirements_with_lookup(&reqs, &req.profile, &lookup).is_unlocked() {
                return None;
            }
            let (gp, label, affordable) = eval_cost_bundle(&sp.costs);
            if !req.include_unaffordable && !affordable {
                return None;
            }
            let prev = scratch.shop_purchases.get(&sp.id).copied();
            scratch.set_shop_purchase(&sp.id, owned.checked_add(1)?);
            Some((prev, gp, label, affordable))
        };
        let restore_shop_purchase = |id: &str, prev: Option<u32>, scratch: &mut PlayerProfile| {
            if let Some(old) = prev {
                scratch.shop_purchases.insert(id.to_owned(), old);
            } else {
                scratch.shop_purchases.remove(id);
            }
        };

        // 1. Unlockable Shop Purchases with stat bonuses not yet maxed
        for sp in self.catalog.shop_purchases.values() {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            let Some(bonuses) = sp.provides.bonuses.as_ref() else {
                continue;
            };
            let Some((prev, cost_gp, cost_label, affordable)) =
                probe_shop_purchase(sp, &mut scratch)
            else {
                continue;
            };
            let up_stats = crate::stats::aggregate_stats_numeric(
                &self.catalog,
                &scratch,
                &root_loadout,
                &probe_ctx,
            );
            if !stats_differ(&base_stats, &up_stats) && !roi_relevance.is_relevant(bonuses) {
                restore_shop_purchase(&sp.id, prev, &mut scratch);
                continue;
            }
            let up = scratch.clone();
            restore_shop_purchase(&sp.id, prev, &mut scratch);

            seen_shop_ids.insert(sp.id.clone());
            seen_upgrade_ids.insert(sp.id.clone());
            candidates.push(RoiCandidate {
                upgrade_id: sp.id.clone(),
                display_name: sp.display_name.clone(),
                icon: sp.icon.clone(),
                kind: UpgradeKind::ShopPurchase,
                constellation_name: None,
                cost_label,
                cost_gp,
                has_unpriced_currency: has_non_gp_currency(&sp.costs),
                affordable_now: affordable,
                craft_item_id: None,
                upgraded_profile: up,
            });
        }

        // 2. Unlockable Astrology Minor & Major Nodes not yet unlocked
        for c in self.catalog.astrology_constellations.values() {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            let creqs = self
                .catalog
                .effective_astrology_constellation_requirements(c);
            if !evaluate_requirements_with_lookup(&creqs, &req.profile, &lookup).is_unlocked() {
                continue;
            }
            let cstate = req
                .profile
                .astrology_constellations
                .get(&c.id)
                .cloned()
                .unwrap_or_default();
            let had_constellation = req.profile.astrology_constellations.contains_key(&c.id);
            let unlocked_minors = cstate.unlocked_minor_nodes.len();
            let next_minor_knowledge = c
                .minor_node_unlock_knowledge
                .get(unlocked_minors)
                .copied()
                .unwrap_or(0);
            let major_slots = unlocked_minors
                .checked_div(c.minor_nodes_per_major_node as usize)
                .unwrap_or(0);

            for (is_major, node_ids) in [(false, &c.minor_nodes), (true, &c.major_nodes)] {
                for nid in node_ids {
                    if token.is_cancelled() {
                        return Err(SimError::Cancelled);
                    }
                    let already = if is_major {
                        cstate.unlocked_major_nodes.contains(nid)
                    } else {
                        cstate.unlocked_minor_nodes.contains(nid)
                    };
                    if already {
                        continue;
                    }
                    let Some(node) = self.catalog.astrology_nodes.get(nid) else {
                        continue;
                    };
                    if !evaluate_requirements_with_lookup(
                        &node.unlock_requirements,
                        &req.profile,
                        &lookup,
                    )
                    .is_unlocked()
                    {
                        continue;
                    }
                    let affordable = if is_major {
                        cstate.unlocked_major_nodes.len() < major_slots
                    } else {
                        cstate.knowledge + 1e-6 >= next_minor_knowledge as f64
                    };
                    if !req.include_unaffordable && !affordable {
                        continue;
                    }

                    let entry = scratch
                        .astrology_constellations
                        .entry(c.id.clone())
                        .or_default();
                    if is_major {
                        entry.unlocked_major_nodes.insert(nid.clone());
                    } else {
                        entry.unlocked_minor_nodes.insert(nid.clone());
                    }
                    let up_stats = crate::stats::aggregate_stats_numeric(
                        &self.catalog,
                        &scratch,
                        &root_loadout,
                        &probe_ctx,
                    );
                    let differs = stats_differ(&base_stats, &up_stats);
                    let relevant = node
                        .bonuses
                        .as_ref()
                        .is_some_and(|b| roi_relevance.is_relevant(b))
                        || (!is_major
                            && c.per_minor_node_bonuses
                                .as_ref()
                                .is_some_and(|b| roi_relevance.is_relevant(b)));
                    let up = (differs || relevant).then(|| scratch.clone());
                    if had_constellation {
                        let entry = scratch.astrology_constellations.get_mut(&c.id).unwrap();
                        if is_major {
                            entry.unlocked_major_nodes.remove(nid);
                        } else {
                            entry.unlocked_minor_nodes.remove(nid);
                        }
                    } else {
                        scratch.astrology_constellations.remove(&c.id);
                    }
                    let Some(up) = up else {
                        continue;
                    };

                    let cost_label = if is_major {
                        format!("{} Major Unlock", c.display_name)
                    } else if next_minor_knowledge > 0 {
                        format!(
                            "{} {} Knowledge",
                            format_compact_int(next_minor_knowledge),
                            c.display_name
                        )
                    } else {
                        format!("{} Minor Node", c.display_name)
                    };
                    candidates.push(RoiCandidate {
                        upgrade_id: nid.clone(),
                        display_name: format!("{} ({})", node.display_name, c.display_name),
                        icon: c.icon.clone(),
                        kind: UpgradeKind::AstrologyNode,
                        constellation_name: Some(c.display_name.clone()),
                        cost_label,
                        cost_gp: 0.0,
                        has_unpriced_currency: false,
                        affordable_now: affordable,
                        craft_item_id: None,
                        upgraded_profile: up,
                    });
                }
            }
        }

        // 3. Agility Shortcuts & Agility Techniques (for Agility courses)
        if let ChainTarget::SkillAction(SkillActionTarget::Agility { path_id, .. }) = &req.target
            && let Some(path) = self.catalog.agility_course_paths.get(path_id)
        {
            let mut seen_techs: BTreeSet<String> = BTreeSet::new();
            for obs_id in &path.obstacles {
                let Some(obs) = self.catalog.agility_obstacles.get(obs_id) else {
                    continue;
                };
                if !req.profile.agility_shortcuts.contains(&obs.id)
                    && let Some(sc) = &obs.shortcut_costs
                    && evaluate_requirements_with_lookup(
                        &obs.shortcut_requirements,
                        &req.profile,
                        &lookup,
                    )
                    .is_unlocked()
                {
                    let (cost_gp, cost_label, affordable) = eval_cost_bundle(sc);
                    if req.include_unaffordable || affordable {
                        let mut up = req.profile.clone();
                        up.agility_shortcuts.insert(obs.id.clone());
                        let uid = format!("shortcut:{}", obs.id);
                        if seen_upgrade_ids.insert(uid.clone()) {
                            candidates.push(RoiCandidate {
                                upgrade_id: uid,
                                display_name: format!("Shortcut: {}", obs.display_name),
                                icon: obs.icon.clone(),
                                kind: UpgradeKind::AgilityShortcut,
                                constellation_name: None,
                                cost_label: format!("Agility Shortcut · {cost_label}"),
                                cost_gp,
                                has_unpriced_currency: has_non_gp_currency(sc),
                                affordable_now: affordable,
                                craft_item_id: None,
                                upgraded_profile: up,
                            });
                        }
                    }
                }
                if let Some(tech_id) = obs.technique.as_deref()
                    && seen_techs.insert(tech_id.to_string())
                    && let Some(tech) = self.catalog.agility_techniques.get(tech_id)
                    && evaluate_requirements_with_lookup(
                        &tech.unlock_requirements,
                        &req.profile,
                        &lookup,
                    )
                    .is_unlocked()
                {
                    let cur_lv = req.profile.agility_technique_level(&tech.id);
                    let target_lv = (obs.difficulty.ceil().max(1.0) as u32).min(tech.level_cap);
                    if target_lv > cur_lv && req.include_unaffordable {
                        let mut up = req.profile.clone();
                        up.agility_techniques.insert(
                            tech.id.clone(),
                            AgilityTechniqueProgress {
                                level: target_lv,
                                xp: 0.0,
                            },
                        );
                        let uid = format!("agility_tech:{}", tech.id);
                        if seen_upgrade_ids.insert(uid.clone()) {
                            candidates.push(RoiCandidate {
                                upgrade_id: uid,
                                display_name: format!("{} Lv.{target_lv}", tech.display_name),
                                icon: tech.icon.clone(),
                                kind: UpgradeKind::AgilityTechnique,
                                constellation_name: None,
                                cost_label: format!(
                                    "Agility Technique (Lv.{cur_lv} → Lv.{target_lv})"
                                ),
                                cost_gp: 0.0,
                                has_unpriced_currency: false,
                                affordable_now: false,
                                craft_item_id: None,
                                upgraded_profile: up,
                            });
                        }
                    }
                }
            }
        }

        // 4. Thieving Distractions & Thieving Heist Bonuses
        if root_skill.as_deref() == Some("MelvorBase:Thieving") {
            let mut seen_dist: BTreeSet<String> = BTreeSet::new();
            for loc in self.catalog.thieving_locations.values() {
                for dist_id in &loc.available_distractions {
                    if !seen_dist.insert(dist_id.clone()) {
                        continue;
                    }
                    let Some(dist) = self.catalog.thieving_distractions.get(dist_id) else {
                        continue;
                    };
                    let Some(sp_id) = dist.linked_shop_purchase.as_deref() else {
                        // Non-shop distractions are derived automatically when requirements hold.
                        continue;
                    };
                    if seen_shop_ids.contains(sp_id)
                        || req.profile.thieving_distractions.contains(dist_id)
                        || req.profile.shop_purchase_count(sp_id) > 0
                    {
                        continue;
                    }
                    let Some(sp) = self.catalog.shop_purchases.get(sp_id) else {
                        continue;
                    };
                    let Some((prev, cost_gp, label, affordable)) =
                        probe_shop_purchase(sp, &mut scratch)
                    else {
                        continue;
                    };
                    // Stats derives the distraction from the new count and all remaining gates.
                    let dist_unlocked =
                        evaluate_requirements_with_lookup(&dist.requirements, &scratch, &lookup)
                            .is_unlocked();
                    if !dist_unlocked {
                        restore_shop_purchase(&sp.id, prev, &mut scratch);
                        continue;
                    }
                    let cost_label = format!("Thieving · {label}");
                    let up_stats = crate::stats::aggregate_stats_numeric(
                        &self.catalog,
                        &scratch,
                        &root_loadout,
                        &probe_ctx,
                    );
                    let differs = stats_differ(&base_stats, &up_stats);
                    let up = differs.then(|| scratch.clone());
                    restore_shop_purchase(&sp.id, prev, &mut scratch);
                    let Some(up) = up else {
                        continue;
                    };
                    if seen_upgrade_ids.insert(dist.id.clone()) {
                        seen_shop_ids.insert(sp.id.clone());
                        candidates.push(RoiCandidate {
                            upgrade_id: dist.id.clone(),
                            display_name: dist.display_name.clone(),
                            icon: loc.icon.clone(),
                            kind: UpgradeKind::ThievingDistraction,
                            constellation_name: None,
                            cost_label,
                            cost_gp,
                            has_unpriced_currency: has_non_gp_currency(&sp.costs),
                            affordable_now: affordable,
                            craft_item_id: None,
                            upgraded_profile: up,
                        });
                    }
                }
            }
            if let ChainTarget::SkillAction(SkillActionTarget::Thieving { recipe_id }) = &req.target
                && let Some(recipe) = self.catalog.thieving_recipes.get(recipe_id)
            {
                for heist_id in &recipe.heist_bonuses {
                    let Some(heist) = self.catalog.thieving_heist_bonuses.get(heist_id) else {
                        continue;
                    };
                    let already = req.profile.thieving_heist_bonuses.contains(heist_id)
                        || (!heist.requirements.is_empty()
                            && evaluate_requirements_with_lookup(
                                &heist.requirements,
                                &req.profile,
                                &lookup,
                            )
                            .is_unlocked());
                    if already || !req.include_unaffordable {
                        continue;
                    }
                    scratch.thieving_heist_bonuses.insert(heist.id.clone());
                    let up_stats = crate::stats::aggregate_stats_numeric(
                        &self.catalog,
                        &scratch,
                        &root_loadout,
                        &probe_ctx,
                    );
                    let differs = stats_differ(&base_stats, &up_stats);
                    let up = differs.then(|| scratch.clone());
                    scratch.thieving_heist_bonuses.remove(&heist.id);
                    let Some(up) = up else {
                        continue;
                    };
                    if seen_upgrade_ids.insert(heist.id.clone()) {
                        candidates.push(RoiCandidate {
                            upgrade_id: heist.id.clone(),
                            display_name: heist.display_name.clone(),
                            icon: recipe.icon.clone(),
                            kind: UpgradeKind::ThievingHeistBonus,
                            constellation_name: None,
                            cost_label: "Thieving Heist Unlock".to_string(),
                            cost_gp: 0.0,
                            has_unpriced_currency: false,
                            affordable_now: false,
                            craft_item_id: None,
                            upgraded_profile: up,
                        });
                    }
                }
            }
        }

        // 5. Mastery Guild Bonuses not yet unlocked that boost this target
        if req.include_unaffordable {
            for bonus in self.catalog.mastery_guild_bonuses.values() {
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
                let Some(bonuses) = bonus.rewards.bonuses.as_ref() else {
                    continue;
                };
                let already = req.profile.mastery_guild_bonuses.contains(&bonus.id)
                    || (!bonus.requirements.is_empty()
                        && evaluate_requirements_with_lookup(
                            &bonus.requirements,
                            &req.profile,
                            &lookup,
                        )
                        .is_unlocked());
                if already {
                    continue;
                }
                scratch.mastery_guild_bonuses.insert(bonus.id.clone());
                let up_stats = crate::stats::aggregate_stats_numeric(
                    &self.catalog,
                    &scratch,
                    &root_loadout,
                    &probe_ctx,
                );
                let differs = stats_differ(&base_stats, &up_stats);
                let up = (differs || roi_relevance.is_relevant(bonuses)).then(|| scratch.clone());
                scratch.mastery_guild_bonuses.remove(&bonus.id);
                let Some(up) = up else {
                    continue;
                };
                let skill_label = bonus
                    .skill_id
                    .as_deref()
                    .and_then(|sid| self.catalog.skills.get(sid))
                    .map(|s| s.display_name.as_str())
                    .unwrap_or("Global");
                let icon = bonus
                    .skill_id
                    .as_deref()
                    .and_then(|sid| self.catalog.skills.get(sid))
                    .map(|s| s.icon.clone())
                    .unwrap_or_default();
                if seen_upgrade_ids.insert(bonus.id.clone()) {
                    candidates.push(RoiCandidate {
                        upgrade_id: bonus.id.clone(),
                        display_name: bonus.display_name.clone(),
                        icon,
                        kind: UpgradeKind::MasteryGuildBonus,
                        constellation_name: None,
                        cost_label: format!("Mastery Guild · {skill_label}"),
                        cost_gp: 0.0,
                        has_unpriced_currency: false,
                        affordable_now: false,
                        craft_item_id: None,
                        upgraded_profile: up,
                    });
                }
            }

            // 6. Unowned Pets whose passive bonuses boost this target
            for pet in self.catalog.pets.values() {
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
                let Some(bonuses) = pet.bonuses.as_ref() else {
                    continue;
                };
                if req.profile.owned_pets.contains(&pet.id) {
                    continue;
                }
                scratch.owned_pets.insert(pet.id.clone());
                let up_stats = crate::stats::aggregate_stats_numeric(
                    &self.catalog,
                    &scratch,
                    &root_loadout,
                    &probe_ctx,
                );
                let differs = stats_differ(&base_stats, &up_stats);
                let up = (differs || roi_relevance.is_relevant(bonuses)).then(|| scratch.clone());
                scratch.owned_pets.remove(&pet.id);
                let Some(up) = up else {
                    continue;
                };
                let skill_label = pet
                    .skill_id
                    .as_deref()
                    .and_then(|sid| self.catalog.skills.get(sid))
                    .map(|s| s.display_name.as_str())
                    .unwrap_or("Combat / Global");
                if seen_upgrade_ids.insert(pet.id.clone()) {
                    candidates.push(RoiCandidate {
                        upgrade_id: pet.id.clone(),
                        display_name: pet.display_name.clone(),
                        icon: pet.icon.clone(),
                        kind: UpgradeKind::Pet,
                        constellation_name: None,
                        cost_label: format!("Pet Drop · {skill_label}"),
                        cost_gp: 0.0,
                        has_unpriced_currency: false,
                        affordable_now: false,
                        craft_item_id: None,
                        upgraded_profile: up,
                    });
                }
            }
        }

        // 7. Unowned unlockable Equipment & Toolbelt upgrades obtainable from Thieving, Agility,
        //    Shop, Crafting/Smithing, Combat, Quests, or Mastery Guild!
        let loadout_slot_key = if is_combat_root {
            "MelvorBase:Combat".to_string()
        } else {
            root_skill
                .clone()
                .unwrap_or_else(|| "MelvorBase:Combat".to_string())
        };
        let is_combat_target = is_combat_root;
        struct EquipCandidateMeta {
            priority: f64,
            upgrade_id: String,
            item_id: String,
            display_name: String,
            icon: String,
            cost_label: String,
            cost_gp: f64,
            has_unpriced_currency: bool,
            affordable_now: bool,
            craft_item_id: Option<String>,
            up_loadout: SkillLoadout,
        }
        let all_items: Vec<&mi2_data::Item> = self.catalog.items.values().collect();
        let mut equip_candidates: Vec<EquipCandidateMeta> = all_items
            .par_iter()
            .filter_map(|&item| {
                if token.is_cancelled() {
                    return None;
                }
                if req.profile.owned_pool.owned_items.contains(&item.id)
                    || req.profile.owned_pool.bank_quantity(&item.id) > 0
                    || root_loadout.equipment.values().any(|id| id == &item.id)
                    || root_loadout.toolbelt.values().any(|id| id == &item.id)
                {
                    return None;
                }

                // Build candidate upgraded loadout placing this item into its valid equipment/toolbelt slot
                let mut up_loadout = root_loadout.clone();
                let mut placed = false;
                let mut placed_bonuses: Option<&mi2_data::ModifierBundle> = None;
                if let Some(tb) = &item.capabilities.toolbelt {
                    // Only permanent toolbelt gear (skip single-use consumables like potions/traps/bait)
                    if !tb.can_equip_quantity
                        && tb.consumes_on.is_empty()
                        && !tb.fits_in_slot.is_empty()
                        && evaluate_requirements_with_lookup(
                            &tb.requirements,
                            &req.profile,
                            &lookup,
                        )
                        .is_unlocked()
                    {
                        let matches_slot = |sid: &String, sd: &mi2_data::ToolbeltSlot| {
                            !mi2_data::availability::DISABLED_EQUIPMENT_SLOTS
                                .contains(&sid.as_str())
                                && (sid.as_str() == tb.fits_in_slot
                                    || sd.fits_type == tb.fits_in_slot)
                                && sd
                                    .skill_id
                                    .as_deref()
                                    .is_none_or(|sk| sk == loadout_slot_key.as_str())
                                && evaluate_requirements_with_lookup(
                                    &sd.unlock_requirements,
                                    &req.profile,
                                    &lookup,
                                )
                                .is_unlocked()
                        };
                        let slot_id = self
                            .catalog
                            .toolbelt_slots
                            .iter()
                            .find(|(sid, sd)| {
                                !up_loadout.toolbelt.contains_key(*sid) && matches_slot(sid, sd)
                            })
                            .or_else(|| {
                                self.catalog
                                    .toolbelt_slots
                                    .iter()
                                    .find(|(sid, sd)| matches_slot(sid, sd))
                            })
                            .map(|(sid, _)| sid.clone());
                        if let Some(slot_id) = slot_id {
                            crate::optimizer::equip_toolbelt_safely(
                                &self.catalog,
                                &mut up_loadout,
                                &slot_id,
                                &item.id,
                                &root_loadout,
                            );
                            placed = true;
                            placed_bonuses = tb.bonuses.as_ref();
                        }
                    }
                }
                let mut combat_stat_score = 0.0_f64;
                if !placed
                    && let Some(eq) = &item.capabilities.equipment
                    && !eq.can_equip_quantity
                    && eq.consumes_on.is_empty()
                    && !eq.occupies_slots.iter().any(|s| {
                        mi2_data::availability::DISABLED_EQUIPMENT_SLOTS.contains(&s.as_str())
                    })
                    && evaluate_requirements_with_lookup(&eq.requirements, &req.profile, &lookup)
                        .is_unlocked()
                {
                    let target_slot = self
                        .catalog
                        .equipment_slots
                        .values()
                        .find(|sd| {
                            sd.fits_type == eq.equipment_type
                                && !mi2_data::availability::DISABLED_EQUIPMENT_SLOTS
                                    .contains(&sd.id.as_str())
                                && evaluate_requirements_with_lookup(
                                    &sd.unlock_requirements,
                                    &req.profile,
                                    &lookup,
                                )
                                .is_unlocked()
                        })
                        .map(|sd| sd.id.clone());
                    if let Some(slot_id) = target_slot {
                        if is_combat_target {
                            combat_stat_score =
                                eq.stats.stats.values().map(|v| v.abs()).sum::<f64>()
                                    + eq.stats
                                        .power_ratings
                                        .values()
                                        .map(|v| v.abs())
                                        .sum::<f64>()
                                    + eq.stats
                                        .protection_ratings
                                        .values()
                                        .map(|v| v.abs())
                                        .sum::<f64>()
                                    + if item.capabilities.weapon.is_some() {
                                        1.0
                                    } else {
                                        0.0
                                    };
                        }
                        crate::optimizer::equip_item_safely(
                            &self.catalog,
                            &mut up_loadout,
                            &slot_id,
                            &item.id,
                            &root_loadout,
                        );
                        placed = true;
                        placed_bonuses = eq.bonuses.as_ref();
                    }
                }
                if !placed {
                    return None;
                }

                // Fast stat-probe check before checking acquisition sources; keep standard Combat
                // weapons/armour/shields and any item with a target-relevant modifier/CombatEffect.
                let up_stats = crate::stats::aggregate_stats_numeric(
                    &self.catalog,
                    &req.profile,
                    &up_loadout,
                    &probe_ctx,
                );
                let has_mod_diff = stats_differ(&base_stats, &up_stats);
                let has_relevant_mod = placed_bonuses.is_some_and(|b| roi_relevance.is_relevant(b));
                if !has_mod_diff && !has_relevant_mod && combat_stat_score <= 0.0 {
                    return None;
                }

                // Require at least one currently unlocked non-bank acquisition source!
                let sources =
                    self.catalog
                        .acquisition_index
                        .sources_for_item(&item.id, &req.profile, false);
                let unlocked_sources: Vec<_> = sources
                    .iter()
                    .filter(|s| {
                        s.status.is_unlocked() && !matches!(s.kind, SourceKind::UseBankStock)
                    })
                    .collect();
                if unlocked_sources.is_empty() {
                    return None;
                }

                // Pick cleanest source label + cost + craft flag
                let mut cost_gp = 0.0;
                let mut cost_label = String::new();
                let mut affordable = true;
                let mut has_unpriced_currency = false;
                // Non-shop equipment still has to be obtainable, including
                // the container behind an otherwise unlocked open action.
                let mut craft_item_id = Some(item.id.clone());

                if let Some(shop_src) = unlocked_sources
                    .iter()
                    .find(|s| matches!(s.kind, SourceKind::ShopPurchase { .. }))
                    && let SourceKind::ShopPurchase { purchase_id } = &shop_src.kind
                    && let Some(sp) = self.catalog.shop_purchases.get(purchase_id)
                {
                    let (gp, lbl, aff) = eval_cost_bundle(&sp.costs);
                    cost_gp = gp;
                    has_unpriced_currency = has_non_gp_currency(&sp.costs);
                    craft_item_id = None;
                    cost_label = format!("Shop Gear · {lbl}");
                    affordable = aff;
                } else if let Some(thiev_src) = unlocked_sources.iter().find(|s| {
                    matches!(
                        &s.kind,
                        SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Thieving"
                    )
                }) {
                    cost_label = format!("Thieving Drop · {}", thiev_src.label);
                    affordable = true;
                } else if let Some(agil_src) = unlocked_sources.iter().find(|s| {
                    matches!(&s.kind, SourceKind::AgilityReward { .. })
                        || s.skill_id.as_deref() == Some("MelvorBase:Agility")
                }) {
                    cost_label = format!("Agility Reward · {}", agil_src.label);
                    affordable = true;
                } else if let Some(craft_src) = unlocked_sources
                    .iter()
                    .find(|s| matches!(s.kind, SourceKind::Recipe { .. }))
                {
                    let sk_name = craft_src
                        .skill_id
                        .as_deref()
                        .and_then(|sid| self.catalog.skills.get(sid))
                        .map(|s| s.display_name.as_str())
                        .unwrap_or("Craft");
                    cost_label = format!("{sk_name} · Craftable");
                    affordable = true;
                } else if let Some(combat_src) = unlocked_sources.iter().find(|s| {
                    matches!(
                        s.kind,
                        SourceKind::CombatDrop { .. }
                            | SourceKind::DungeonReward { .. }
                            | SourceKind::CombatAreaReward { .. }
                    )
                }) {
                    cost_label = format!("Combat Drop · {}", combat_src.label);
                    affordable = true;
                } else if let Some(first_src) = unlocked_sources.first() {
                    cost_label = first_src.label.clone();
                    affordable = !matches!(
                        first_src.kind,
                        SourceKind::QuestReward { .. } | SourceKind::MasteryGuildReward { .. }
                    );
                }

                if !req.include_unaffordable && !affordable {
                    return None;
                }

                let uid = format!("equip:{}", item.id);
                let mut priority = combat_stat_score;
                if has_mod_diff {
                    priority += 100.0;
                    for (k, v) in &up_stats.global_stats {
                        let base_v = base_stats
                            .global_stats
                            .get(k)
                            .map_or(0.0, |b| b.final_value);
                        priority += (v.final_value - base_v).abs();
                    }
                    for (k, v) in &up_stats.component_stats {
                        let base_v = base_stats
                            .component_stats
                            .get(k)
                            .map_or(0.0, |b| b.final_value);
                        priority += (v.final_value - base_v).abs();
                    }
                } else if has_relevant_mod {
                    priority += 50.0;
                }
                Some(EquipCandidateMeta {
                    priority,
                    upgrade_id: uid,
                    item_id: item.id.clone(),
                    display_name: item.display_name.clone(),
                    icon: item.icon.clone(),
                    cost_label,
                    cost_gp,
                    has_unpriced_currency,
                    affordable_now: affordable,
                    craft_item_id,
                    up_loadout,
                })
            })
            .collect();
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }
        equip_candidates.sort_by(|a, b| {
            b.priority
                .total_cmp(&a.priority)
                .then_with(|| a.upgrade_id.cmp(&b.upgrade_id))
        });
        let mut equip_added = 0usize;
        for meta in equip_candidates {
            if equip_added >= 32 {
                break;
            }
            if !seen_upgrade_ids.insert(meta.upgrade_id.clone()) {
                continue;
            }
            let mut up = req.profile.clone();
            up.owned_pool.owned_items.insert(meta.item_id.clone());
            *up.owned_pool
                .bank_quantities
                .entry(meta.item_id.clone())
                .or_insert(0) += 1;
            if let ChainTarget::Combat(
                CombatTarget::Enemy(eid) | CombatTarget::EnemyInArea { enemy_id: eid, .. },
            ) = &req.target
            {
                up.slayer_preferences
                    .enemy_loadouts
                    .insert(eid.clone(), meta.up_loadout.clone());
            } else if let SourceKind::CombatDrop { enemy_id, .. } = &baseline.root.source_kind {
                up.slayer_preferences
                    .enemy_loadouts
                    .insert(enemy_id.clone(), meta.up_loadout.clone());
            }
            up.skill_loadouts
                .insert(loadout_slot_key.clone(), meta.up_loadout);
            candidates.push(RoiCandidate {
                upgrade_id: meta.upgrade_id,
                display_name: meta.display_name,
                icon: meta.icon,
                kind: UpgradeKind::EquipmentUpgrade,
                constellation_name: None,
                cost_label: meta.cost_label,
                cost_gp: meta.cost_gp,
                has_unpriced_currency: meta.has_unpriced_currency,
                affordable_now: meta.affordable_now,
                craft_item_id: meta.craft_item_id,
                upgraded_profile: up,
            });
            equip_added += 1;
        }

        let candidates_evaluated = candidates.len();
        let evaluated: Result<Vec<Option<UpgradeRoiEntry>>, SimError> = candidates
            .par_iter()
            .map(|cand| {
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
                let up_rep = eval_chain(&cand.upgraded_profile, false, &local_probes)?;
                let delta_gp = up_rep.true_net_gp_per_hr - baseline.true_net_gp_per_hr;
                let delta_xp =
                    up_rep.effective_target_xp_per_hr - baseline.effective_target_xp_per_hr;
                if delta_gp <= 0.5 && delta_xp <= 0.5 {
                    return Ok(None);
                }

                // For craftable gear upgrades, calculate exact recursive crafting + sub-material
                // gathering time and material opportunity cost!
                let mut final_cost_label = cand.cost_label.clone();
                let mut final_cost_gp = cand.cost_gp;
                let mut craft_hours = 0.0;
                let mut affordable_now = cand.affordable_now;
                if let Some(ref item_id) = cand.craft_item_id {
                    affordable_now = false;
                    let mut craft_req = ChainRequest::new(
                        req.profile.clone(),
                        ChainTarget::Item {
                            item_id: item_id.clone(),
                        },
                    );
                    craft_req.mode = CalcMode::TargetQuantity(1);
                    craft_req.denominator = RateDenominator::WallClockMax;
                    craft_req.use_bank_for_submaterials = req.use_bank_stock;
                    craft_req.no_bank_consumables = !req.use_bank_stock;
                    craft_req.stage1_trials = 4;
                    craft_req.stage2_trials = 4;
                    if let Ok(craft_plan) = resolve_dag_plan_with_probes(
                        &self.catalog,
                        &craft_req,
                        Some(&self.cache),
                        Some(&base_probes),
                    ) {
                        let mut c_samples = Vec::with_capacity(4);
                        for t in 0..4 {
                            c_samples.push(simulate_chain_trial(
                                &self.catalog,
                                &craft_req,
                                &craft_plan,
                                Some(&self.cache),
                                req.seed.wrapping_add(t as u64 + 997),
                                false,
                            ));
                        }
                        let c_rep = aggregate_chain_trials(
                            &self.catalog,
                            &craft_req,
                            &craft_plan,
                            &c_samples,
                            1,
                        );
                        affordable_now = cand.affordable_now
                            && c_rep.blocked_reason.is_none()
                            && !c_rep.lethal_oneshot_warning
                            && c_rep.death_probability == 0.
                            && c_samples.iter().all(|s| {
                                !s.incomplete
                                    && !s.aborted_by_budget
                                    && s.output_quantity >= 1.
                                    && !s.node_samples.iter().any(|n| n.duration_capped)
                            });
                        if affordable_now
                            && c_rep.denominator_hours.is_finite()
                            && c_rep.denominator_hours > 0.0
                        {
                            craft_hours = c_rep.denominator_hours;
                            let mat_gp = (c_rep.direct_gp
                                + c_rep.banked_gp
                                + c_rep.gp_non_self_farmed_consumables)
                                .max(0.0);
                            final_cost_gp += mat_gp;
                            let time_str = format_compact_hours(craft_hours);
                            final_cost_label = if mat_gp > 10.0 {
                                format!(
                                    "{} · ~{time_str} ({} GP mats)",
                                    cand.cost_label.replace(" · Craftable", ""),
                                    format_compact_int(mat_gp.round() as i64)
                                )
                            } else {
                                format!(
                                    "{} · ~{time_str} to craft",
                                    cand.cost_label.replace(" · Craftable", "")
                                )
                            };
                        }
                    }
                }

                if !affordable_now && !req.include_unaffordable {
                    return Ok(None);
                }
                // GP income cannot repay a separate currency such as Slayer Coins.
                let payback_hours = if cand.has_unpriced_currency
                    || (cand.craft_item_id.is_some() && !affordable_now)
                {
                    None
                } else if delta_gp > 1e-6 && (final_cost_gp > 0.0 || craft_hours > 0.0) {
                    Some(craft_hours + (final_cost_gp / delta_gp))
                } else {
                    None
                };

                Ok(Some(UpgradeRoiEntry {
                    upgrade_id: cand.upgrade_id.clone(),
                    display_name: cand.display_name.clone(),
                    icon: cand.icon.clone(),
                    kind: cand.kind,
                    constellation_name: cand.constellation_name.clone(),
                    cost_label: final_cost_label,
                    cost_gp: final_cost_gp,
                    affordable_now,
                    baseline_gp_per_hr: baseline.true_net_gp_per_hr,
                    upgraded_gp_per_hr: up_rep.true_net_gp_per_hr,
                    delta_gp_per_hr: delta_gp,
                    baseline_xp_per_hr: baseline.effective_target_xp_per_hr,
                    upgraded_xp_per_hr: up_rep.effective_target_xp_per_hr,
                    delta_xp_per_hr: delta_xp,
                    payback_hours,
                }))
            })
            .collect();

        let mut entries: Vec<UpgradeRoiEntry> = evaluated?.into_iter().flatten().collect();
        entries.sort_by(|a, b| match req.objective {
            ObjectiveMetric::EffectiveTargetXpPerHr | ObjectiveMetric::TotalXpPerHr => b
                .delta_xp_per_hr
                .total_cmp(&a.delta_xp_per_hr)
                .then_with(|| b.delta_gp_per_hr.total_cmp(&a.delta_gp_per_hr)),
            _ => b
                .delta_gp_per_hr
                .total_cmp(&a.delta_gp_per_hr)
                .then_with(|| {
                    a.payback_hours
                        .unwrap_or(f64::INFINITY)
                        .total_cmp(&b.payback_hours.unwrap_or(f64::INFINITY))
                })
                .then_with(|| b.delta_xp_per_hr.total_cmp(&a.delta_xp_per_hr)),
        });
        entries.truncate(req.max_results.clamp(1, 50));

        Ok(UpgradeRoiReport {
            target_label,
            baseline_gp_per_hr: baseline.true_net_gp_per_hr,
            baseline_xp_per_hr: baseline.effective_target_xp_per_hr,
            candidates_evaluated,
            entries,
        })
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

        let is_dungeon = matches!(req.target, CombatTarget::Dungeon(_));
        let cfg = CombatSimConfig {
            cancel_token: Some(token.clone()),
            progression_mode: req.progression_mode,
            enforce_auto_slayer: !req.profile.afk_schedule.is_continuous(),
            stop_on_death: true,
            max_duration_hours: duration_h + 1.0,
            fighting_slayer_task: req.fighting_slayer_task && !is_dungeon,
            slayer_master_id: (req.fighting_slayer_task && !is_dungeon)
                .then(|| req.slayer_master_id.clone())
                .flatten(),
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
        let mut death_hours_sum = 0.0;
        let mut window = CombatLabWindowSummary {
            duration_hours: duration_h,
            food_starting_quantity: loadout
                .food
                .as_ref()
                .filter(|food| {
                    food.enabled
                        && food.depletion_mode == DepletionMode::Deplete
                        && !matches!(&req.target, CombatTarget::SlayerMaster(_))
                })
                .map(|food| {
                    food.quantity_override.unwrap_or_else(|| {
                        req.profile.owned_pool.consumable_quantity(&food.item_id)
                    })
                }),
            ..CombatLabWindowSummary::default()
        };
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
        let mut slayer_blocked_enemies = BTreeSet::new();
        let mut slayer_available_enemies = Vec::new();
        let mut slayer_effective_block_cost: Option<u64> = None;
        let mut slayer_effective_reroll_cost: Option<u64> = None;
        let mut slayer_effective_extension_cost: Option<u64> = None;
        let mut slayer_min_task_length: Option<u32> = None;
        let mut slayer_max_task_length: Option<u32> = None;
        let mut final_stats: Option<AggregatedStats> = None;

        let resolved_ammo = crate::combat::resolved_loadout_ammo_id(&self.catalog, &loadout);

        // Combat Lab reports finite-window risk and supply quantiles. Sampling
        // encounters with replacement from a small stationary bracket can turn
        // rare food use into zero demand and breaks HP carryover across kills.
        // Keep acceleration for route screening, replay each lab seed directly.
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
                let end = (cursor + stage1_chunk_size()).min(trials);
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
                            None,
                            &cfg,
                            &mut rng,
                        ))
                    })
                    .collect::<Result<Vec<_>, SimError>>()?;

                for r in chunk {
                    // A locked master or empty pool cannot supply a survival sample.
                    match r.stop_reason {
                        crate::combat::CombatStopReason::Cancelled => {
                            return Err(SimError::Cancelled);
                        }
                        crate::combat::CombatStopReason::InvalidTarget => {
                            return Err(SimError::InvalidTarget(format!(
                                "Slayer master {mid} is locked or unavailable for this profile"
                            )));
                        }
                        crate::combat::CombatStopReason::NoAvailableEnemies => {
                            return Err(SimError::InvalidTarget(format!(
                                "No eligible Slayer assignments remain for {mid}. Check unlocks and blocks."
                            )));
                        }
                        _ => {}
                    }
                    let h = r.elapsed_hours.max(1e-6);
                    window.food_depleted_trials += usize::from(r.food_exhausted);
                    for (id, count) in r.effects_applied {
                        *effects_hr_sum.entry(id).or_default() += count as f64 / h;
                    }
                    kills_per_hr_sum += r.kills_per_hr;
                    clears_per_hr_sum += r.tasks_completed as f64 / h;
                    window.average_kills += r.total_kills as f64;
                    window.average_clears += r.tasks_completed as f64;
                    window.average_food_consumed += r.food_consumed as f64;
                    window.hit_death_trials += usize::from(r.lethal_oneshot_deaths > 0);
                    window.stalled_trials += usize::from(
                        r.stop_reason == crate::combat::CombatStopReason::CannotAttackDepleted,
                    );
                    if r.deaths > 0 {
                        deaths_trials += 1;
                        death_hours_sum += r.elapsed_hours;
                    }
                    if r.food_exhaustion_deaths > 0 {
                        food_death_trials += 1;
                    }
                    lethal_warning |= r.inherent_lethal_oneshot_warning
                        || (r.lethal_oneshot_warning && r.food_consumed == 0);
                    ae_per_hr_sum += r.auto_eat_triggers_per_hr;
                    food_per_hr_sum += r.food_per_hr;
                    prayer_hr_sum += r.prayer_points_per_hr;
                    slayer_coins_hr_sum += r.slayer_coins_per_hr;
                    let ammo_hr = r.ammo_consumed as f64 / h;
                    ammo_hr_sum += ammo_hr;

                    let mut gross_gp = 0.0;
                    for (iid, &q) in &r.items_looted {
                        gross_gp += q as f64 * item_drop_value_gp(&self.catalog, iid).0;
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
                    } else if let Some(ammo_id) = resolved_ammo.as_deref() {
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
                    if slayer_effective_block_cost.is_none() {
                        slayer_blocked_enemies = r.blocked_enemies_effective;
                        slayer_available_enemies = r.available_pool;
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
            // Keep the reported outcomes on the original finite loadout.
            // Only exhausted samples need a second run to see full food demand.
            let mut stocked = loadout.clone();
            if let Some(food) = stocked.food.as_mut() {
                food.depletion_mode = DepletionMode::Infinite;
                food.quantity_override = None;
            }
            let stocked_pre_lethal = if window.food_starting_quantity.is_some()
                && (lethal_warning || window.food_starting_quantity == Some(0))
            {
                match &req.target {
                    CombatTarget::Enemy(eid) => build_encounter_summary_with_cfg(
                        &self.catalog,
                        &req.profile,
                        &stocked,
                        eid,
                        None,
                        &cfg,
                    )
                    .is_some_and(|s| s.lethal_oneshot_warning),
                    CombatTarget::EnemyInArea { enemy_id, area_id } => {
                        build_encounter_summary_with_cfg(
                            &self.catalog,
                            &req.profile,
                            &stocked,
                            enemy_id,
                            Some(area_id),
                            &cfg,
                        )
                        .is_some_and(|s| s.lethal_oneshot_warning)
                    }
                    CombatTarget::Dungeon(did) => self.catalog.dungeons.get(did).is_some_and(|d| {
                        let mut dungeon_cfg = cfg.clone();
                        dungeon_cfg.fighting_slayer_task = false;
                        d.waves.iter().any(|wave| {
                            let mut seen: BTreeSet<&str> = BTreeSet::new();
                            wave.enemies.iter().any(|e| {
                                seen.insert(e.enemy_id.as_str())
                                    && build_encounter_summary_with_cfg(
                                        &self.catalog,
                                        &req.profile,
                                        &stocked,
                                        &e.enemy_id,
                                        Some(did),
                                        &dungeon_cfg,
                                    )
                                    .is_some_and(|s| s.lethal_oneshot_warning)
                            })
                        })
                    }),
                    CombatTarget::SlayerMaster(_) => false,
                }
            } else {
                lethal_warning
            };
            let check_food =
                window.food_starting_quantity.is_some() && !stocked_pre_lethal && trials >= 20;
            let actual_batch = crate::combat::CombatBatch::new(
                &self.catalog,
                &req.profile,
                &loadout,
                &req.target,
                &cfg,
            );
            let stocked_batch: std::sync::OnceLock<Option<crate::combat::CombatBatch<'_>>> =
                std::sync::OnceLock::new();
            let mut stocked_lethal_warning = stocked_pre_lethal;
            let mut demand = Vec::with_capacity(trials.min(256));
            let mut cursor = 0;
            while cursor < trials {
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
                let end = (cursor + stage1_chunk_size()).min(trials);
                let chunk = (cursor..end)
                    .into_par_iter()
                    .map(|idx| {
                        if token.is_cancelled() {
                            return Err(SimError::Cancelled);
                        }
                        let seed = req
                            .seed
                            .wrapping_add((idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15));
                        let stop = CombatStopCondition::DurationHours(duration_h);
                        let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
                        let actual = if let Some(b) = actual_batch.as_ref() {
                            b.draw(stop.clone(), &mut rng)
                        } else {
                            simulate_combat_trial_with_config(
                                &self.catalog,
                                &req.profile,
                                &loadout,
                                &req.target,
                                stop.clone(),
                                None,
                                &cfg,
                                &mut rng,
                            )
                        };
                        let (budget, replay_lethal) = if check_food && idx < 256 {
                            if token.is_cancelled() {
                                return Err(SimError::Cancelled);
                            }
                            let replay;
                            let run = if actual.food_exhausted
                                || window
                                    .food_starting_quantity
                                    .is_some_and(|held| held == 0 || held < actual.food_required)
                            {
                                let mut srng = Xoshiro256PlusPlus::seed_from_u64(seed);
                                let sb = stocked_batch.get_or_init(|| {
                                    crate::combat::CombatBatch::new(
                                        &self.catalog,
                                        &req.profile,
                                        &stocked,
                                        &req.target,
                                        &cfg,
                                    )
                                });
                                replay = if let Some(b) = sb.as_ref() {
                                    b.draw(stop, &mut srng)
                                } else {
                                    simulate_combat_trial_with_config(
                                        &self.catalog,
                                        &req.profile,
                                        &stocked,
                                        &req.target,
                                        stop,
                                        None,
                                        &cfg,
                                        &mut srng,
                                    )
                                };
                                &replay
                            } else {
                                &actual
                            };
                            // Death, inherent hit risk, or an attack stall is never a cheap success.
                            let entry = if run.deaths == 0
                                && !run.lethal_oneshot_warning
                                && run.stop_reason
                                    == crate::combat::CombatStopReason::DurationReached
                            {
                                let required = loadout
                                    .food
                                    .as_ref()
                                    .and_then(|food| run.required_items.get(&food.item_id))
                                    .copied()
                                    .unwrap_or(0);
                                // Combat Lab promises a serving left at the
                                // end. Account for that separately from a
                                // preserved batch needed at a prior heal.
                                let spent = run.starting_food_spent();
                                let held =
                                    required.max(run.food_required).max(spent.saturating_add(1));
                                (held, spent)
                            } else {
                                (u64::MAX, 0)
                            };
                            (Some(entry), run.lethal_oneshot_warning)
                        } else {
                            (None, false)
                        };
                        Ok((actual, budget, replay_lethal))
                    })
                    .collect::<Result<Vec<_>, SimError>>()?;

                for (r, budget, replay_lethal) in chunk {
                    if r.stop_reason == crate::combat::CombatStopReason::Cancelled {
                        return Err(SimError::Cancelled);
                    }
                    demand.extend(budget);
                    let h = r.elapsed_hours.max(1e-6);
                    kills_per_hr_sum += r.kills_per_hr;
                    clears_per_hr_sum += r.dungeon_clears_per_hr;
                    window.average_kills += r.kills as f64;
                    window.average_clears += r.dungeon_clears as f64;
                    window.average_food_consumed += r.food_consumed as f64;
                    window.hit_death_trials += usize::from(r.lethal_oneshot_deaths > 0);
                    window.stalled_trials += usize::from(
                        r.stop_reason == crate::combat::CombatStopReason::CannotAttackDepleted,
                    );
                    window.food_depleted_trials += usize::from(r.food_exhausted);
                    if r.deaths > 0 {
                        deaths_trials += 1;
                        death_hours_sum += r.elapsed_hours;
                    }
                    if r.food_exhaustion_deaths > 0 {
                        food_death_trials += 1;
                    }
                    lethal_warning |= r.inherent_lethal_oneshot_warning || replay_lethal;
                    stocked_lethal_warning |= r.inherent_lethal_oneshot_warning || replay_lethal;
                    ae_per_hr_sum += r.auto_eat_triggers_per_hr;
                    food_per_hr_sum += r.food_per_hr;
                    prayer_hr_sum += r.prayer_points_per_hr;
                    ammo_hr_sum += r.ammo_per_hr;

                    let mut gross_gp = 0.0;
                    for (iid, &q) in &r.items_looted {
                        gross_gp += q as f64 * item_drop_value_gp(&self.catalog, iid).0;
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
                    if !r.ammo_consumed_by_item.is_empty() {
                        for (aid, &q) in &r.ammo_consumed_by_item {
                            cons_gp += q as f64 * item_opportunity_value_gp(&self.catalog, aid);
                        }
                    } else if let Some(ammo_id) = resolved_ammo.as_deref() {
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
            if !demand.is_empty() && !stocked_lethal_warning {
                demand.sort_unstable();
                window.food_budget_trials = demand.len();
                let threshold = demand[food_budget_index(demand.len())].0;
                if threshold < u64::MAX {
                    window.food_stock_p95 = Some(threshold);
                    let completed = demand.partition_point(|&(q, _)| q != u64::MAX);
                    let total = demand[..completed]
                        .iter()
                        .map(|&(_, spent)| spent as f64)
                        .sum::<f64>();
                    window.food_full_window_mean = Some(total / completed as f64);
                }
            }
        }

        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }

        let n = trials as f64;
        window.average_kills /= n;
        window.average_clears /= n;
        window.average_food_consumed /= n;
        if deaths_trials > 0 {
            window.average_death_hours = Some(death_hours_sum / deaths_trials as f64);
        }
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
            window,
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
            slayer_blocked_enemies,
            slayer_available_enemies,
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
        optimize_afk_schedule_for_chain(self, req, schedule, token)
    }

    // ==================== Ranking Enumeration & Evaluation ====================

    pub(crate) fn enumerate_ranking_candidates(
        &self,
        profile: &PlayerProfile,
        skill_filter: Option<&str>,
        preview_locked: bool,
        include_craft_ups: bool,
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
                let status = evaluate_requirements_with_lookup(
                    &self.catalog.effective_slayer_master_requirements(m),
                    profile,
                    lookup,
                );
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

        if include_craft_ups && let Some(sf) = skill_filter {
            self.append_downstream_craft_up_candidates(
                profile,
                sf,
                preview_locked,
                lookup,
                &mut out,
            );
        }

        out
    }

    /// When filtering by a single material-producing skill (e.g. Hunting, Mining, Woodcutting,
    /// Fishing, Combat, Farming, Ranching, Thieving), also appends unlocked downstream crafting
    /// recipes that transitively consume items produced by that skill (up to 3 tiers deep), so the
    /// player sees BOTH raw gathering AND everything they can actively craft it into from scratch!
    fn append_downstream_craft_up_candidates(
        &self,
        profile: &PlayerProfile,
        skill_filter: &str,
        preview_locked: bool,
        lookup: &RequirementLookup,
        out: &mut Vec<RankingCandidate>,
    ) {
        let mut seed_items: BTreeSet<String> = BTreeSet::new();
        let mut existing_targets: BTreeSet<String> =
            out.iter().map(|c| c.target_id.clone()).collect();

        // Collect all items produced by the already-enumerated activities of `skill_filter`.
        for cand in out.iter() {
            match &cand.target {
                ChainTarget::SkillAction(st) => match st {
                    SkillActionTarget::Woodcutting { recipe_id } => {
                        if let Some(r) = self.catalog.woodcutting_recipes.get(recipe_id) {
                            seed_items.insert(r.product.item_id.clone());
                            for p in r
                                .random_products_per_hit
                                .iter()
                                .chain(r.random_products_per_cut.iter())
                            {
                                seed_items.insert(p.item_id.clone());
                            }
                        }
                    }
                    SkillActionTarget::Mining { recipe_id } => {
                        if let Some(r) = self.catalog.mining_recipes.get(recipe_id) {
                            seed_items.insert(r.product.item_id.clone());
                            for p in &r.random_products_per_hit {
                                seed_items.insert(p.item_id.clone());
                            }
                            if let Some(b) = &r.bar_item {
                                seed_items.insert(b.clone());
                            }
                            if let Some(s) = &r.stone_item {
                                seed_items.insert(s.clone());
                            }
                            if let Some(e) = &r.essence_item {
                                seed_items.insert(e.clone());
                            }
                        }
                    }
                    SkillActionTarget::Fishing { recipe_id, .. } => {
                        if let Some(r) = self.catalog.fishing_recipes.get(recipe_id) {
                            for p in &r.random_products {
                                seed_items.insert(p.item_id.clone());
                            }
                            for p in &r.special_products {
                                seed_items.insert(p.item_id.clone());
                            }
                        }
                    }
                    SkillActionTarget::Hunting { animal_id } => {
                        if let Some(a) = self.catalog.hunting_animals.get(animal_id) {
                            for p in a.products.iter().chain(a.surveying_products.iter()) {
                                seed_items.insert(p.item_id.clone());
                            }
                        }
                    }
                    SkillActionTarget::Thieving { recipe_id } => {
                        if let Some(r) = self.catalog.thieving_recipes.get(recipe_id) {
                            for d in r
                                .common_drop_table
                                .iter()
                                .chain(r.rare_drop_table.iter())
                                .chain(r.completion_drop_table.iter())
                            {
                                seed_items.insert(d.item_id.clone());
                            }
                        }
                    }
                    SkillActionTarget::Artisan { recipe_id, .. } => {
                        if let Some(r) = self.catalog.artisan_recipes.get(recipe_id) {
                            for p in r.possible_products() {
                                seed_items.insert(p.item_id.clone());
                            }
                        }
                    }
                    SkillActionTarget::Cooking { recipe_id } => {
                        if let Some(r) = self.catalog.cooking_recipes.get(recipe_id) {
                            for p in &r.products {
                                seed_items.insert(p.item_id.clone());
                            }
                        }
                    }
                    SkillActionTarget::Herblore { recipe_id } => {
                        if let Some(r) = self.catalog.herblore_recipes.get(recipe_id) {
                            for p in &r.products {
                                seed_items.insert(p.item_id.clone());
                            }
                        }
                    }
                    _ => {}
                },
                ChainTarget::Passive(pt) => match pt {
                    PassiveTarget::Farming { recipe_id } => {
                        if let Some(r) = self.catalog.farming_recipes.get(recipe_id) {
                            seed_items.insert(r.product.item_id.clone());
                        }
                    }
                    PassiveTarget::GrainMill { recipe_id } => {
                        if let Some(r) = self.catalog.grain_mill_recipes.get(recipe_id) {
                            seed_items.insert(r.product.item_id.clone());
                        }
                    }
                    PassiveTarget::Ranching { animal_id, .. } => {
                        if let Some(a) = self.catalog.ranching_animals.get(animal_id) {
                            for p in &a.products {
                                seed_items.insert(p.item_id.clone());
                            }
                        }
                    }
                },
                ChainTarget::Combat(
                    CombatTarget::Enemy(eid) | CombatTarget::EnemyInArea { enemy_id: eid, .. },
                ) => {
                    if let Some(e) = self.catalog.enemies.get(eid) {
                        for iid in e.drops.all_item_ids() {
                            seed_items.insert(iid);
                        }
                    }
                }
                _ => {}
            }
        }

        if seed_items.is_empty() || skill_filter == "MelvorBase:Slayer" {
            return;
        }

        let mut reachable_items = seed_items;
        // Expand up to 3 downstream crafting tiers (e.g. Hide -> Leather -> Leather Body)
        for _tier in 0..3 {
            let mut newly_produced: Vec<String> = Vec::new();
            let mut added_any = false;

            for r in self.catalog.artisan_recipes.values() {
                if existing_targets.contains(&r.id) || r.possible_products().next().is_none() {
                    continue;
                }
                if !r
                    .ingredients
                    .items
                    .iter()
                    .any(|it| reachable_items.contains(&it.item_id))
                {
                    continue;
                }
                let reqs = self.catalog.effective_artisan_recipe_requirements(r);
                let status = evaluate_requirements_with_lookup(&reqs, profile, lookup);
                if preview_locked || status.is_unlocked() {
                    existing_targets.insert(r.id.clone());
                    for p in r.possible_products() {
                        newly_produced.push(p.item_id.clone());
                    }
                    out.push(RankingCandidate {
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
                    added_any = true;
                }
            }

            for r in self.catalog.cooking_recipes.values() {
                if existing_targets.contains(&r.id) {
                    continue;
                }
                if !r
                    .ingredients
                    .items
                    .iter()
                    .any(|it| reachable_items.contains(&it.item_id))
                {
                    continue;
                }
                let reqs = self.catalog.effective_cooking_recipe_requirements(r);
                let status = evaluate_requirements_with_lookup(&reqs, profile, lookup);
                if preview_locked || status.is_unlocked() {
                    existing_targets.insert(r.id.clone());
                    for p in &r.products {
                        newly_produced.push(p.item_id.clone());
                    }
                    out.push(RankingCandidate {
                        target: ChainTarget::SkillAction(SkillActionTarget::Cooking {
                            recipe_id: r.id.clone(),
                        }),
                        skill_id: "MelvorBase:Cooking".to_string(),
                        target_id: r.id.clone(),
                        display_name: r.display_name.clone(),
                        icon: r.icon.clone(),
                        requirement_status: status,
                    });
                    added_any = true;
                }
            }

            for r in self.catalog.herblore_recipes.values() {
                if existing_targets.contains(&r.id) {
                    continue;
                }
                if !r
                    .ingredients
                    .items
                    .iter()
                    .any(|it| reachable_items.contains(&it.item_id))
                {
                    continue;
                }
                let reqs = self.catalog.effective_herblore_recipe_requirements(r);
                let status = evaluate_requirements_with_lookup(&reqs, profile, lookup);
                if preview_locked || status.is_unlocked() {
                    existing_targets.insert(r.id.clone());
                    for p in &r.products {
                        newly_produced.push(p.item_id.clone());
                    }
                    out.push(RankingCandidate {
                        target: ChainTarget::SkillAction(SkillActionTarget::Herblore {
                            recipe_id: r.id.clone(),
                        }),
                        skill_id: "MelvorBase:Herblore".to_string(),
                        target_id: r.id.clone(),
                        display_name: r.display_name.clone(),
                        icon: r.icon.clone(),
                        requirement_status: status,
                    });
                    added_any = true;
                }
            }

            for id in newly_produced {
                reachable_items.insert(id);
            }
            if !added_any {
                break;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_ranking_candidate(
        &self,
        probes: &ProbeBook,
        profile: &PlayerProfile,
        cand: &RankingCandidate,
        objective: ObjectiveMetric,
        use_schedule: bool,
        eval_schedule: &AfkSchedule,
        options: RankingSimOptions,
        owned_skill_loadouts: &BTreeMap<String, (SkillLoadout, usize)>,
        no_bank_loadouts_unchanged: bool,
        ranking_scan: Option<&ranking_cache::Scan>,
        token: &SimJobToken,
    ) -> Result<(SkillRankingRow, bool), SimError> {
        // Only a locked root is hypothetical. A visible, unlocked recipe must
        // still pay for ingredients from sources the player can actually use.
        let options = RankingSimOptions {
            preview_locked: options.preview_locked && !cand.requirement_status.is_unlocked(),
            ..options
        };
        let preview_locked = options.preview_locked;
        let use_bank_stock = options.use_bank_stock;

        // Resolve optional Best Owned loadout & badge for this candidate strictly from what the
        // player actually owns in their bank/loadouts.
        let mut owned_loadout_override: Option<SkillLoadout> = None;
        let mut owned_badge_prefix: Option<String> = None;
        if options.optimize_owned_gear {
            if let ChainTarget::Combat(ct) = &cand.target {
                let goal = match objective {
                    ObjectiveMetric::TrueNetGpPerHr => AutoEquipGoal::MaxNetGpPerHr,
                    _ => AutoEquipGoal::BestCombatSafeAutoEat,
                };
                let ae_opt = if let Some(cached) =
                    ranking_scan.and_then(|s| s.get_auto_equip_combat(ct, goal, use_bank_stock))
                {
                    cached
                } else {
                    let res = match crate::optimizer::auto_equip_best_owned_with_token(
                        &self.catalog,
                        profile,
                        &AutoEquipTarget::Combat(ct.clone()),
                        goal,
                        use_bank_stock,
                        None,
                        Some(token),
                    ) {
                        Ok(r) => Some(r),
                        Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                        Err(_) => None,
                    };
                    if let Some(scan) = ranking_scan {
                        scan.put_auto_equip_combat(ct.clone(), goal, use_bank_stock, res.clone());
                    }
                    res
                };
                if let Some(res) = ae_opt
                    && !res.slot_diffs.is_empty()
                    && (res.delta_net_gp_per_hr > 1.0
                        || res.delta_xp_per_hr > 1.0
                        || res.delta_death_probability < -0.001
                        || (res.baseline_lethal_oneshot_warning
                            && !res.recommended_lethal_oneshot_warning))
                {
                    let style = detect_combat_style_label(&self.catalog, &res.recommended_loadout);
                    let swaps = res.slot_diffs.len();
                    owned_badge_prefix = Some(format!(
                        "{style} · Best Owned ({swaps} swap{})",
                        if swaps == 1 { "" } else { "s" }
                    ));
                    owned_loadout_override = Some(res.recommended_loadout);
                }
            } else if let ChainTarget::SkillAction(SkillActionTarget::Thieving { recipe_id }) =
                &cand.target
            {
                if let Some(recipe) = self.catalog.thieving_recipes.get(recipe_id)
                    && let Some((lo, swaps)) = crate::optimizer::optimize_owned_thieving_loadout(
                        &self.catalog,
                        profile,
                        recipe,
                        objective,
                        use_bank_stock,
                    )
                {
                    owned_loadout_override = Some(lo);
                    owned_badge_prefix = Some(format!(
                        "Best Owned · +{swaps} swap{}",
                        if swaps == 1 { "" } else { "s" }
                    ));
                }
            } else if let Some((lo, swaps)) = owned_skill_loadouts.get(&cand.skill_id) {
                owned_loadout_override = Some(lo.clone());
                owned_badge_prefix = Some(format!(
                    "Best Owned · +{swaps} swap{}",
                    if *swaps == 1 { "" } else { "s" }
                ));
            }
        }

        let merge_badge = |extra: Option<String>| -> Option<String> {
            match (&owned_badge_prefix, extra) {
                (Some(a), Some(b)) => Some(format!("{b} · {a}")),
                (None, Some(b)) => Some(b),
                (Some(a), None) => Some(a.clone()),
                (None, None) => None,
            }
        };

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
                let mut targets: Vec<(ChainTarget, Option<String>)> =
                    vec![(cand.target.clone(), None)];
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
                    targets.push((target_variant, Some(format!("Priority: {fish_name}"))));
                }
                let mut best: Option<SkillRankingRow> = None;
                let mut all_bi = true;
                for (target_variant, extra_badge) in targets {
                    let (row, bi) = self.evaluate_ranking_variant(
                        probes,
                        profile,
                        cand,
                        target_variant.clone(),
                        owned_loadout_override.clone(),
                        merge_badge(extra_badge.clone()),
                        objective,
                        use_schedule,
                        eval_schedule,
                        options,
                        no_bank_loadouts_unchanged,
                        token,
                    )?;
                    all_bi &= bi;
                    if best
                        .as_ref()
                        .is_none_or(|b| compare_rankings(&row, b, objective).is_gt())
                    {
                        best = Some(row);
                    }
                    if owned_loadout_override.is_some() {
                        let (base_row, base_bi) = self.evaluate_ranking_variant(
                            probes,
                            profile,
                            cand,
                            target_variant,
                            None,
                            extra_badge,
                            objective,
                            use_schedule,
                            eval_schedule,
                            options,
                            no_bank_loadouts_unchanged,
                            token,
                        )?;
                        all_bi &= base_bi;
                        if best
                            .as_ref()
                            .is_none_or(|b| compare_rankings(&base_row, b, objective).is_gt())
                        {
                            best = Some(base_row);
                        }
                    }
                }
                if let Some(best) = best {
                    return Ok((best, all_bi));
                }
            }
        }

        // 2. Artisan alternative reward modes (Sacrificial Anvil for Smithing, Astral Offerings for
        // Beastcrafting): strictly gated on unlock_requirements (e.g. IridanMajor1).
        if let ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id,
            recipe_id,
            alternative_reward_mode_id: None,
        }) = &cand.target
            && let Some(recipe) = self.catalog.artisan_recipes.get(recipe_id)
        {
            let cat_allowed = |allowed: &[String], disallowed: &[String]| -> bool {
                let Some(cat) = recipe.category.as_deref() else {
                    return allowed.is_empty();
                };
                if disallowed.iter().any(|d| d == cat) {
                    return false;
                }
                allowed.is_empty() || allowed.iter().any(|a| a == cat)
            };

            let mut alt_modes: Vec<(String, String)> = Vec::new();
            if skill_id == "MelvorBase:Smithing" {
                for m in self.catalog.sacrificial_anvil_reward_modes.values() {
                    if cat_allowed(&m.allowed_categories, &m.disallowed_categories)
                        && (m.unlock_requirements.is_empty()
                            || evaluate_requirements(
                                &m.unlock_requirements,
                                profile,
                                &self.catalog,
                            )
                            .is_unlocked())
                    {
                        alt_modes.push((m.id.clone(), m.display_name.clone()));
                    }
                }
            } else if skill_id == "MelvorBase:Beastcrafting" {
                for m in self.catalog.astral_offerings_reward_modes.values() {
                    if cat_allowed(&m.allowed_categories, &m.disallowed_categories)
                        && (m.unlock_requirements.is_empty()
                            || evaluate_requirements(
                                &m.unlock_requirements,
                                profile,
                                &self.catalog,
                            )
                            .is_unlocked())
                    {
                        alt_modes.push((m.id.clone(), m.display_name.clone()));
                    }
                }
            }

            if !alt_modes.is_empty() {
                let mut targets: Vec<(ChainTarget, Option<String>)> =
                    vec![(cand.target.clone(), None)];
                for (mode_id, mode_name) in alt_modes {
                    let alt_target = ChainTarget::SkillAction(SkillActionTarget::Artisan {
                        skill_id: skill_id.clone(),
                        recipe_id: recipe_id.clone(),
                        alternative_reward_mode_id: Some(mode_id),
                    });
                    targets.push((alt_target, Some(mode_name)));
                }
                let mut best: Option<SkillRankingRow> = None;
                let mut all_bi = true;
                for (target_variant, extra_badge) in targets {
                    let (row, bi) = self.evaluate_ranking_variant(
                        probes,
                        profile,
                        cand,
                        target_variant.clone(),
                        owned_loadout_override.clone(),
                        merge_badge(extra_badge.clone()),
                        objective,
                        use_schedule,
                        eval_schedule,
                        options,
                        no_bank_loadouts_unchanged,
                        token,
                    )?;
                    all_bi &= bi;
                    if best
                        .as_ref()
                        .is_none_or(|b| compare_rankings(&row, b, objective).is_gt())
                    {
                        best = Some(row);
                    }
                    if owned_loadout_override.is_some() {
                        let (base_row, base_bi) = self.evaluate_ranking_variant(
                            probes,
                            profile,
                            cand,
                            target_variant,
                            None,
                            extra_badge,
                            objective,
                            use_schedule,
                            eval_schedule,
                            options,
                            no_bank_loadouts_unchanged,
                            token,
                        )?;
                        all_bi &= base_bi;
                        if best
                            .as_ref()
                            .is_none_or(|b| compare_rankings(&base_row, b, objective).is_gt())
                        {
                            best = Some(base_row);
                        }
                    }
                }
                if let Some(best) = best {
                    return Ok((best, all_bi));
                }
            }
        }

        // 3. Hunting: compare unlocked Trapless with compatible stocked or obtainable traps.
        if let ChainTarget::SkillAction(SkillActionTarget::Hunting { animal_id }) = &cand.target
            && let Some(animal) = self.catalog.hunting_animals.get(animal_id)
        {
            let profile_base_loadout = profile.loadout_for_skill("MelvorBase:Hunting");
            let trapless_unlocked = animal.enable_trapless
                && (animal.trapless_requirements.is_empty()
                    || evaluate_requirements(
                        &animal.trapless_requirements,
                        profile,
                        &self.catalog,
                    )
                    .is_unlocked());

            // Precompute compatible traps once so both owned-override and baseline fallback
            // variants share the same sorted list.
            let compat_traps: Vec<(&mi2_data::Item, u64)> =
                if let Some(req_trap_type) = animal.trap_type.as_deref() {
                    let mut list: Vec<(&mi2_data::Item, u64)> = self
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
                    list.sort_by(|a, b| {
                        b.1.cmp(&a.1)
                            .then_with(|| b.0.sells_for.quantity.cmp(&a.0.sells_for.quantity))
                            .then_with(|| a.0.id.cmp(&b.0.id))
                    });
                    list
                } else {
                    Vec::new()
                };

            let mut variants: Vec<(Option<SkillLoadout>, Option<String>)> = Vec::new();
            let push_hunting_variants =
                |variants: &mut Vec<(Option<SkillLoadout>, Option<String>)>,
                 base_loadout: &SkillLoadout,
                 no_trap_override: Option<SkillLoadout>,
                 use_owned_prefix: bool| {
                    let fmt_badge = |extra: Option<String>| -> Option<String> {
                        if use_owned_prefix {
                            merge_badge(extra)
                        } else {
                            extra
                        }
                    };
                    let mut seen_traps: BTreeSet<String> = BTreeSet::new();

                    if trapless_unlocked {
                        let mut tl = base_loadout.clone();
                        tl.trapless_enabled = true;
                        tl.trap = None;
                        variants.push((Some(tl), fmt_badge(Some("Trapless".to_string()))));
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
                                variants.push((Some(tl), fmt_badge(Some(it.display_name.clone()))));
                            }
                        }

                        // Use banked traps first. Price missing traps through the supply chain in either mode.
                        for &(it, qty) in &compat_traps {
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
                                variants.push((Some(tl), fmt_badge(Some(it.display_name.clone()))));
                            } else {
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
                                    variants.push((
                                        Some(tl),
                                        fmt_badge(Some(format!("{} (Restock)", it.display_name))),
                                    ));
                                }
                            }
                        }
                    } else {
                        variants.push((no_trap_override, fmt_badge(None)));
                    }
                };

            if let Some(ref owned_lo) = owned_loadout_override {
                push_hunting_variants(&mut variants, owned_lo, Some(owned_lo.clone()), true);
                push_hunting_variants(&mut variants, &profile_base_loadout, None, false);
            } else {
                push_hunting_variants(&mut variants, &profile_base_loadout, None, false);
            }

            if !variants.is_empty() {
                let mut best: Option<SkillRankingRow> = None;
                for (loadout_ov, badge) in variants {
                    let (row, _) = self.evaluate_ranking_variant(
                        probes,
                        profile,
                        cand,
                        cand.target.clone(),
                        loadout_ov,
                        badge,
                        objective,
                        use_schedule,
                        eval_schedule,
                        options,
                        false,
                        token,
                    )?;
                    if best
                        .as_ref()
                        .is_none_or(|b| hunting::prefer(&row, b, objective))
                    {
                        best = Some(row);
                    }
                }
                if let Some(row) = best {
                    return Ok((row, false));
                }
            }
        }

        let (row, bi) = self.evaluate_ranking_variant(
            probes,
            profile,
            cand,
            cand.target.clone(),
            owned_loadout_override.clone(),
            merge_badge(None),
            objective,
            use_schedule,
            eval_schedule,
            options,
            no_bank_loadouts_unchanged,
            token,
        )?;
        // A representative skill loadout is only a candidate. A costly
        // charge can help the representative recipe but lose on this one.
        let combat = matches!(cand.target, ChainTarget::Combat(_));
        if owned_loadout_override.is_some()
            && (!combat || row.lethal_oneshot_warning || row.death_probability > 0.001)
        {
            let (base_row, base_bi) = self.evaluate_ranking_variant(
                probes,
                profile,
                cand,
                cand.target.clone(),
                None,
                None,
                objective,
                use_schedule,
                eval_schedule,
                options,
                false,
                token,
            )?;
            if (!combat && compare_rankings(&base_row, &row, objective).is_gt())
                || (!base_row.lethal_oneshot_warning && row.lethal_oneshot_warning)
                || base_row.death_probability + 0.001 < row.death_probability
            {
                return Ok((base_row, base_bi));
            }
        }
        Ok((row, bi))
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_ranking_variant(
        &self,
        probes: &ProbeBook,
        profile: &PlayerProfile,
        cand: &RankingCandidate,
        target: ChainTarget,
        loadout_override: Option<SkillLoadout>,
        auto_selected_badge: Option<String>,
        objective: ObjectiveMetric,
        use_schedule: bool,
        eval_schedule: &AfkSchedule,
        options: RankingSimOptions,
        no_bank_loadouts_unchanged: bool,
        token: &SimJobToken,
    ) -> Result<(SkillRankingRow, bool), SimError> {
        let preview_locked = options.preview_locked;
        let use_bank_stock = options.use_bank_stock;
        let mut eval_profile = profile.clone();
        if let Some(ref lo) = loadout_override {
            let slot_key = if matches!(target, ChainTarget::Combat(_)) {
                "MelvorBase:Combat".to_string()
            } else {
                cand.skill_id.clone()
            };
            if let ChainTarget::Combat(
                CombatTarget::Enemy(eid) | CombatTarget::EnemyInArea { enemy_id: eid, .. },
            ) = &target
            {
                eval_profile
                    .slayer_preferences
                    .enemy_loadouts
                    .insert(eid.clone(), lo.clone());
            }
            eval_profile.skill_loadouts.insert(slot_key, lo.clone());
        }
        let mut req = ChainRequest::new(eval_profile, target.clone());
        req.mode = CalcMode::SteadyState;
        req.objective = objective;
        req.preview_locked = preview_locked;
        req.target_skill_id = Some(cand.skill_id.clone());
        // A finite trap supply must not disable independent bait or potion
        // acquisition. The rate trial caps actual traps if they run out.
        req.use_bank_for_submaterials = use_bank_stock
            && matches!(
                target,
                ChainTarget::SkillAction(SkillActionTarget::Hunting { .. })
            );
        req.no_bank_consumables = !use_bank_stock;
        req.fund_gp = req.use_bank_for_submaterials;
        // Always include both active and passive sub-material wall-clock hours in ranking
        // denominators so harvest-to-craft chains (e.g. Farming/Ranching -> Herblore/Cooking)
        // never overstate GP/hr or XP/hr by ignoring grow/ranch times.
        req.denominator = RateDenominator::WallClockMax;
        req.progression_mode = Some(if options.dynamic_leveling {
            ProgressionMode::Dynamic
        } else {
            ProgressionMode::FrozenSnapshot
        });
        req.steady_state_hours = options.steady_state_hours.max(1.0);
        if use_schedule {
            req.afk_schedule = Some(eval_schedule.clone());
        } else {
            req.afk_schedule = Some(AfkSchedule::Continuous);
        }
        let n_trials = options.trials.max(4);
        req.stage1_trials = n_trials;
        req.stage2_trials = n_trials;

        let mut plan =
            resolve_dag_plan_with_probes(&self.catalog, &req, Some(&self.cache), Some(probes))
                .map_err(SimError::InvalidTarget)?;

        // Upfront Thieving safety check: avoid noisy short-trial deaths when missing food/Auto-Eat
        // or when max damage exceeds the Auto-Eat safe max hit.
        let precomputed_thieving_advisory = match &target {
            ChainTarget::SkillAction(SkillActionTarget::Thieving { recipe_id }) => {
                self.catalog.thieving_recipes.get(recipe_id).map(|r| {
                    let eff_lo = &plan.nodes[plan.root_idx].loadout;
                    evaluate_thieving_advisory(&self.catalog, &req.profile, eff_lo, r, 0.0)
                })
            }
            _ => None,
        };
        if let Some(adv) = &precomputed_thieving_advisory
            && adv.lethal_oneshot_warning
        {
            let msg = if adv.food_equipped_name.is_none() {
                format!(
                    "{:.0}% success · Lethal risk (max hit {}). Equip usable food with Auto-Eat.",
                    adv.success_chance * 100.0,
                    adv.max_damage
                )
            } else {
                format!(
                    "{:.0}% success · Lethal risk (max hit {} exceeds Auto-Eat limit).",
                    adv.success_chance * 100.0,
                    adv.max_damage
                )
            };
            return Ok((
                SkillRankingRow {
                    training_breaks: Vec::new(),
                    calculator_settings: Some(RankingCalculatorSettings::from(&req)),
                    blocked_reason: Some(msg),
                    stock_warning: None,
                    stock_estimate: None,
                    target,
                    skill_id: cand.skill_id.clone(),
                    target_id: cand.target_id.clone(),
                    display_name: cand.display_name.clone(),
                    icon: cand.icon.clone(),
                    requirement_status: cand.requirement_status.clone(),
                    true_net_gp_per_hr: 0.0,
                    effective_target_xp_per_hr: 0.0,
                    total_combined_xp_per_hr: 0.0,
                    combat_xp_per_hr: BTreeMap::new(),
                    step_only_xp_per_hr: 0.0,
                    step_only_gp_per_hr: 0.0,
                    kills_per_hr: None,
                    actions_per_hr: None,
                    death_probability: 1.0,
                    lethal_oneshot_warning: true,
                    active_hours: 0.0,
                    passive_wall_hours: 0.0,
                    afk_xp_per_day: None,
                    afk_net_gp_per_day: None,
                    afk_idle_waste_fraction: None,
                    afk_stall_warning: false,
                    is_endless: false,
                    sustainable_hours: Some(0.0),
                    bank_limited_actions: None,
                    bank_target_xp: None,
                    uses_bank_stock: false,
                    drops: Vec::new(),
                    active_buffs: Vec::new(),
                    auto_selected_badge,
                    loadout_node_key: loadout_override
                        .as_ref()
                        .map(|_| plan.nodes[plan.root_idx].node_path_key.clone()),
                    recommended_loadout: loadout_override,
                    chain_steps: Vec::new(),
                    craft_up_options: Vec::new(),
                    is_best_stop: false,
                    best_stop_label: None,
                    best_stop_delta_gp_per_hr: None,
                    best_stop_target: None,
                    thieving_advisory: precomputed_thieving_advisory,
                    rank_score: -1e12,
                },
                false,
            ));
        }

        // A representative bank-first order can mix stock with gathering.
        // Keep its output target distinct from the estimated stock lifetime.
        use crate::chain::QUOTE_LIMIT;
        let mut excluded = BTreeSet::new();
        let mut bank_limit = use_bank_stock
            .then(|| estimate_bank_craft_limit(&self.catalog, &req, &plan, &excluded))
            .flatten();
        let mut samples = Vec::with_capacity(req.stage1_trials);
        loop {
            if let Some(limit) = &bank_limit {
                req.use_bank_for_submaterials = true;
                req.mode = CalcMode::TargetQuantity(limit.outputs.min(QUOTE_LIMIT));
                req.fund_gp = true;
                plan = resolve_dag_plan_with_probes(
                    &self.catalog,
                    &req,
                    Some(&self.cache),
                    Some(probes),
                )
                .map_err(SimError::InvalidTarget)?;
            }
            samples.clear();
            self.preview_trials(
                &req,
                token,
                probes,
                &mut plan,
                &mut samples,
                req.stage1_trials,
            )?;
            self.compare_materials(&req, token, probes, &mut plan, &mut samples)?;
            self.compare_treats(&req, token, probes, &mut plan, &mut samples)?;

            // Rerun only if the winning order left a presumed conversion
            // unused and the representative quantity changed. Each retry
            // removes at least one input from this sizing pass. All bills
            // and source selections still apply in the actual simulation.
            let Some(limit) = &bank_limit else { break };
            if !samples
                .iter()
                .any(|s| s.node_samples.iter().any(|n| n.qty_from_bank > 0.))
            {
                bank_limit = None;
                // Keep a failed minimum order for its concrete shortage.
                if samples.iter().all(|s| s.output_quantity <= 0.) {
                    break;
                }
            } else if limit.exclude_unused(&plan, &samples, &mut excluded) {
                bank_limit = estimate_bank_craft_limit(&self.catalog, &req, &plan, &excluded);
            } else {
                break;
            }
            if bank_limit.as_ref().is_some_and(|next| {
                req.mode == CalcMode::TargetQuantity(next.outputs.min(QUOTE_LIMIT))
            }) {
                break;
            }
            if bank_limit.is_none() {
                // A one-craft success cannot establish that the winning
                // renewable route survives a whole steady-state session.
                req.mode = CalcMode::SteadyState;
                req.use_bank_for_submaterials = false;
                req.fund_gp = false;
                plan = resolve_dag_plan_with_probes(
                    &self.catalog,
                    &req,
                    Some(&self.cache),
                    Some(probes),
                )
                .map_err(SimError::InvalidTarget)?;
            }
        }
        let rep = aggregate_chain_trials(&self.catalog, &req, &plan, &samples, 1);
        let direct_bank_max_crafts = bank_limit.as_ref().map(|l| l.crafts);

        // Project the larger order when it may add conversions or outlast
        // a damage-taking source. The displayed rate and calculator link
        // keep the exact quoted batch and its original rolls.
        let mut cap_at_batch = plan.hunt_exhausted(&rep);
        let projection = if let Some(limit) = bank_limit
            && limit.outputs > QUOTE_LIMIT
            && rep.output_quantity > 0.
            && (limit.needs_projection(&self.catalog, &req.profile, &rep) || sourcing::risky(&plan))
        {
            self.project_bank_lifetime(&req, limit.outputs, limit.conversions, probes, token)?
        } else if rep.output_quantity > 0.
            && !cap_at_batch
            && let Some((full, traps)) = plan.hunt_projection(&self.catalog, &req, &samples)
        {
            let projection = self.project_stock_window(&req, full, traps, probes, token)?;
            cap_at_batch = projection.confirmed.is_some();
            projection
        } else {
            sourcing::StockProjection::default()
        };
        let lifetime = projection.confirmed.as_ref().unwrap_or(&rep);
        let mut sustain = analyze_chain_sustainability(
            &self.catalog,
            &req.profile,
            lifetime,
            direct_bank_max_crafts,
            use_bank_stock,
            use_bank_stock,
            req.preview_locked,
        );
        if (cap_at_batch || projection.warning.is_some()) && !sustain.unobtainable {
            sustain.is_endless = false;
            let hours = lifetime.denominator_hours;
            sustain.sustainable_hours = Some(sustain.sustainable_hours.unwrap_or(hours).min(hours));
        }
        let unobtainable = sustain.unobtainable;
        let is_endless = sustain.is_endless;
        let sustainable_hours = sustain.sustainable_hours;
        let uses_bank_stock = sustain.uses_bank_stock && !unobtainable;
        let blocked_reason = unobtainable.then(|| ranking_shortfall(&self.catalog, &req, &rep));
        let stock_estimate = projection
            .confirmed
            .as_ref()
            .filter(|p| {
                !unobtainable
                    && p.root.actions_completed > 0.
                    && (p.root.actions_completed - rep.root.actions_completed).abs() > 1e-9
            })
            .map(|p| StockEstimate::from_report(p, &rep));
        let mut training_breaks = Vec::new();
        if uses_bank_stock && projection.warning.is_none() {
            training_breaks = production::boundaries(&rep, &cand.skill_id);
            if stock_estimate.as_ref().is_some_and(|s| !s.before_restock) {
                training_breaks.extend(
                    production::boundaries(lifetime, &cand.skill_id)
                        .into_iter()
                        .filter(|p| p.actions > rep.root.actions_completed + 1e-9),
                );
            }
        }

        let actions_per_hr = if !unobtainable
            && !matches!(cand.target, ChainTarget::Combat(_))
            && rep.denominator_hours > 1e-9
            && rep.root.actions_completed > 0.0
        {
            Some(rep.root.actions_completed / rep.denominator_hours)
        } else {
            None
        };

        let bank_limited_actions = if !is_endless && !matches!(cand.target, ChainTarget::Combat(_))
        {
            // Scale the actual action count. Converting it to an hourly rate
            // first can turn two actions in 14 minutes into 1.9999999999999998.
            let from_rate = match (actions_per_hr, sustainable_hours) {
                (Some(_), Some(h)) if h.is_finite() && h >= 0.0 => {
                    Some(lifetime.root.actions_completed * (h / lifetime.denominator_hours))
                }
                _ => None,
            };
            let est = match (direct_bank_max_crafts, from_rate) {
                (Some(direct), Some(rate)) => Some(direct.min(rate)),
                (Some(direct), None) => Some(direct),
                (None, Some(rate)) => Some(rate),
                (None, None) => None,
            };
            if unobtainable {
                Some(0)
            } else {
                est.map(|v| {
                    // The two ratios above can land a few ULPs below an
                    // integer. A genuinely partial action still rounds down.
                    (v + v.abs() * 4. * f64::EPSILON).floor().max(0.) as u64
                })
            }
        } else {
            None
        };

        let mut true_net_gp_per_hr = if unobtainable {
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
        let bank_target_xp = sustainable_hours
            .filter(|_| uses_bank_stock && !unobtainable)
            .map(|hours| hours * lifetime.effective_target_xp_per_hr);
        // Deep-refined combat rows replace the fast screen, including its per-skill rates.
        let combat_xp_per_hr = if !unobtainable && matches!(target, ChainTarget::Combat(_)) {
            rep.xp_per_hr_by_skill
        } else {
            BTreeMap::new()
        };
        let step_only_xp_per_hr = if unobtainable {
            0.0
        } else {
            rep.step_only_xp_per_hr
        };
        let mut step_only_gp_per_hr = if unobtainable {
            0.0
        } else {
            rep.step_only_gp_per_hr
        };

        // Overlay exact closed-form analytical drop-table EV onto stationary, non-lethal Thieving
        // rows so every target accounts for 100% of Currency + Common + Rare + Completion +
        // Same-Area + Openable drops with zero rare-drop Monte Carlo variance, while preserving all
        // chain/food costs. Skip non-stationary runs (mid-run depletion, bonus events, level-ups)
        // so Ranking matches Calculator exactly.
        let mut row_drops = if unobtainable {
            Vec::new()
        } else {
            rep.activity_drops
        };
        let has_mid_run_depletion = rep.root.consumables.iter().any(|c| c.depleted_mid_run);
        let has_active_bonus_event = req
            .profile
            .active_astrology_bonus_event
            .as_ref()
            .is_some_and(|e| e.charges_left > 0)
            || req
                .profile
                .active_rare_bonus_events
                .get("MelvorBase:Thieving")
                .is_some_and(|e| e.charges_left > 0);
        let thieving_leveled_up = {
            if req.effective_progression_mode() == ProgressionMode::FrozenSnapshot {
                false
            } else {
                let start_lvl = req.profile.skill_level("MelvorBase:Thieving").max(1);
                let start_xp = req
                    .profile
                    .skills
                    .get("MelvorBase:Thieving")
                    .map(|p| p.xp)
                    .unwrap_or(0.0)
                    .max(crate::skills::standard_xp_for_level(start_lvl));
                let gained_xp = rep
                    .root
                    .xp_by_skill
                    .get("MelvorBase:Thieving")
                    .copied()
                    .unwrap_or(0.0);
                crate::skills::standard_level_from_xp(
                    start_xp + gained_xp,
                    mi2_data::requirements::MAX_LIVE_SKILL_LEVEL,
                ) > start_lvl
            }
        };
        if !unobtainable
            && !has_mid_run_depletion
            && !has_active_bonus_event
            && !thieving_leveled_up
            && let ChainTarget::SkillAction(SkillActionTarget::Thieving { recipe_id }) = &target
            && let Some(recipe) = self.catalog.thieving_recipes.get(recipe_id)
            && rep.root.actions_completed > 1e-9
            && rep.root.active_hours > 1e-9
            && rep.denominator_hours > 1e-9
        {
            let eff_lo = &plan.nodes[plan.root_idx].loadout;
            let an = crate::skills::thieving::evaluate_thieving_analytical(
                &self.catalog,
                &req.profile,
                eff_lo,
                recipe,
            );
            let root_share = (rep.root.active_hours / rep.denominator_hours).clamp(0.0, 1.0);
            let sim_comp_per_root_hr = rep.root.actions_completed / rep.root.active_hours;
            let sim_succ_per_root_hr = sim_comp_per_root_hr * an.expected_successes_per_completion;
            let primary_item_id = recipe
                .completion_drop_table
                .first()
                .or_else(|| recipe.common_drop_table.first())
                .map(|d| d.item_id.as_str());

            let mut qty_hr_map: BTreeMap<String, f64> = BTreeMap::new();
            for (iid, q) in &an.per_success_item_qty {
                *qty_hr_map.entry(iid.clone()).or_insert(0.0) +=
                    q * sim_succ_per_root_hr * root_share;
            }
            for (iid, q) in &an.per_completion_item_qty {
                *qty_hr_map.entry(iid.clone()).or_insert(0.0) +=
                    q * sim_comp_per_root_hr * root_share;
            }

            let mut exact_drops = Vec::with_capacity(qty_hr_map.len() + 1);
            let mut exact_gross_gp_hr = 0.0;
            for (iid, qty_per_hr) in qty_hr_map {
                if qty_per_hr <= 1e-12 {
                    continue;
                }
                let (unit_gp, is_openable_ev) =
                    crate::chain::item_drop_value_gp(&self.catalog, &iid);
                let kept = req.profile.keep_items.contains(&iid);
                let gp_per_hr = if kept { 0.0 } else { qty_per_hr * unit_gp };
                exact_gross_gp_hr += gp_per_hr;
                let display_name = self
                    .catalog
                    .items
                    .get(&iid)
                    .map_or_else(|| iid.clone(), |it| it.display_name.clone());
                exact_drops.push(ActivityDropSummary {
                    is_primary: primary_item_id == Some(iid.as_str()),
                    item_id: iid,
                    display_name,
                    is_currency: false,
                    qty_per_hr,
                    total_qty: qty_per_hr * rep.denominator_hours,
                    unit_gp,
                    is_openable_ev,
                    gp_per_hr,
                    total_gp: gp_per_hr * rep.denominator_hours,
                    kept,
                    kept_globally: kept,
                });
            }
            let direct_gp_hr = an.per_success_gp * sim_succ_per_root_hr * root_share;
            if direct_gp_hr > 1e-12 {
                exact_gross_gp_hr += direct_gp_hr;
                let display_name = self
                    .catalog
                    .currencies
                    .get("MelvorBase:GoldPieces")
                    .map_or_else(|| "Gold Pieces".to_string(), |c| c.display_name.clone());
                exact_drops.push(ActivityDropSummary {
                    item_id: "MelvorBase:GoldPieces".to_string(),
                    display_name,
                    is_currency: true,
                    qty_per_hr: direct_gp_hr,
                    total_qty: direct_gp_hr * rep.denominator_hours,
                    unit_gp: 1.0,
                    is_openable_ev: false,
                    gp_per_hr: direct_gp_hr,
                    total_gp: direct_gp_hr * rep.denominator_hours,
                    kept: false,
                    kept_globally: false,
                    is_primary: false,
                });
            }
            exact_drops.sort_by(|a, b| {
                b.gp_per_hr
                    .total_cmp(&a.gp_per_hr)
                    .then_with(|| (b.qty_per_hr * b.unit_gp).total_cmp(&(a.qty_per_hr * a.unit_gp)))
                    .then_with(|| b.qty_per_hr.total_cmp(&a.qty_per_hr))
                    .then_with(|| a.item_id.cmp(&b.item_id))
            });
            let mc_gross_gp_hr: f64 = row_drops
                .iter()
                .filter(|d| !d.kept)
                .map(|d| d.gp_per_hr)
                .sum();
            let delta = exact_gross_gp_hr - mc_gross_gp_hr;
            true_net_gp_per_hr += delta;
            if root_share > 1e-9 {
                step_only_gp_per_hr += delta / root_share;
            }
            row_drops = exact_drops;
        }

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
        let mut lethal_hit = rep.lethal_oneshot_warning || projection.lethal_hit;

        if use_schedule && !unobtainable {
            if !use_bank_stock
                && matches!(cand.target, ChainTarget::Passive(_))
                && profile.afk_schedule.is_continuous()
                && profile.offline_cap_hours.is_none_or(|cap| cap >= 24.)
            {
                // Continuous no-bank rates already include active prep.
                // Scheduled check-ins and offline caps always use the full replay.
                afk_xp_per_day = Some(effective_target_xp_per_hr * 24.0);
                afk_net_gp_per_day = Some(true_net_gp_per_hr * 24.0);
                afk_idle_waste_fraction = Some(0.0);
                afk_stall_warning = false;
            } else {
                let mut sreq = req.clone();
                sreq.stage1_trials = 8;
                sreq.fund_gp = use_bank_stock;
                if !use_bank_stock {
                    plan.invalidate_skill_caches();
                    // The AFK optimizer starts from the profile's inventory, independently
                    // of the chain's acquisition policy. Exclude unbanked supply nodes here
                    // while retaining owned equipment and unrelated configured consumables.
                    for node in &plan.nodes {
                        if node.parent_idx.is_none() || node.use_bank_first {
                            continue;
                        }
                        for profile in [&mut sreq.profile, &mut plan.active_working_profile] {
                            let stock = &mut profile.owned_pool;
                            if node.is_currency {
                                stock.set_currency(&node.item_id, 0);
                            } else {
                                stock.bank_quantities.remove(&node.item_id);
                                stock.consumable_quantities.remove(&node.item_id);
                            }
                        }
                    }
                }
                match optimize_afk_schedule_for_plan(
                    self,
                    &sreq,
                    &plan,
                    eval_schedule,
                    false,
                    token,
                ) {
                    Ok(srep) => {
                        afk_xp_per_day = Some(srep.true_xp_per_day);
                        afk_net_gp_per_day = Some(srep.true_net_gp_per_day);
                        afk_idle_waste_fraction = Some(srep.idle_waste_fraction);
                        afk_max_death_prob = srep.max_death_probability;
                        lethal_hit |= srep.blocks.iter().any(|b| b.lethal_hit);
                        afk_stall_warning = lethal_hit
                            || srep.idle_waste_fraction > crate::schedule::AFK_STALL_FRACTION
                            || srep.max_death_probability > 0.0;
                    }
                    Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                    Err(_) => {
                        afk_stall_warning = true;
                    }
                }
            }
        }

        let eff_death_prob = rep
            .death_probability
            .max(afk_max_death_prob)
            .max(projection.death_probability);
        let is_endless = is_endless && !lethal_hit && eff_death_prob <= 0.001;

        let rank_score = if unobtainable
            || (objective == ObjectiveMetric::BestAfkSchedule && afk_xp_per_day.is_none())
        {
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
                    afk_utility(
                        day_xp,
                        day_gp,
                        afk_idle_waste_fraction.unwrap_or(0.),
                        eff_death_prob,
                        lethal_hit,
                    )
                }
            }
        };

        let chain_steps = if unobtainable {
            Vec::new()
        } else {
            extract_chain_steps(
                &self.catalog,
                &rep.root,
                &cand.skill_id,
                &cand.target_id,
                &cand.display_name,
                &cand.icon,
            )
        };

        let thieving_advisory = precomputed_thieving_advisory;

        let has_use_bank_stock_node = plan
            .nodes
            .iter()
            .any(|n| matches!(n.source_kind, SourceKind::UseBankStock));
        let is_hunting = plan.nodes.iter().any(|n| {
            matches!(
                &n.source_kind,
                SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Hunting"
            )
        }) || matches!(
            target,
            ChainTarget::SkillAction(SkillActionTarget::Hunting { .. })
        );
        let has_passive_or_combat_node = plan.nodes.iter().any(|n| {
            matches!(
                n.source_kind,
                SourceKind::Passive { .. }
                    | SourceKind::CombatDrop { .. }
                    | SourceKind::DungeonReward { .. }
                    | SourceKind::CombatAreaReward { .. }
                    | SourceKind::SlayerMaster { .. }
            ) || matches!(
                &n.source_kind,
                SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Thieving"
            )
        });
        let bank_independent = no_bank_loadouts_unchanged
            && plan.nodes.len() == 1
            && !use_schedule
            && matches!(req.mode, CalcMode::SteadyState)
            && !req.use_bank_for_submaterials
            && !req.fund_gp
            && direct_bank_max_crafts.is_none()
            && !is_hunting
            && !has_use_bank_stock_node
            && !has_passive_or_combat_node
            && !matches!(
                target,
                ChainTarget::Combat(_)
                    | ChainTarget::Passive(_)
                    | ChainTarget::SkillAction(SkillActionTarget::Thieving { .. })
            )
            && !uses_bank_stock
            && is_endless
            && blocked_reason.is_none()
            && plan.nodes.iter().all(|n| {
                n.self_sustain_items.is_empty()
                    && n.loadout.potion.is_none()
                    && n.loadout.food.is_none()
                    && n.loadout.bait.is_none()
                    && n.loadout.trap.is_none()
                    && n.loadout.ammo.is_none()
                    && n.loadout.extra_consumables.is_empty()
            });

        Ok((
            SkillRankingRow {
                training_breaks,
                calculator_settings: Some(RankingCalculatorSettings::from(&req)),
                blocked_reason,
                stock_warning: projection.warning,
                stock_estimate,
                target,
                skill_id: cand.skill_id.clone(),
                target_id: cand.target_id.clone(),
                display_name: cand.display_name.clone(),
                icon: cand.icon.clone(),
                requirement_status: cand.requirement_status.clone(),
                true_net_gp_per_hr,
                effective_target_xp_per_hr,
                total_combined_xp_per_hr,
                combat_xp_per_hr,
                step_only_xp_per_hr,
                step_only_gp_per_hr,
                kills_per_hr,
                actions_per_hr,
                death_probability: eff_death_prob,
                lethal_oneshot_warning: lethal_hit,
                active_hours: rep.active_hours,
                passive_wall_hours: rep.passive_wall_hours,
                afk_xp_per_day,
                afk_net_gp_per_day,
                afk_idle_waste_fraction,
                afk_stall_warning,
                is_endless,
                sustainable_hours,
                bank_limited_actions,
                bank_target_xp,
                uses_bank_stock,
                drops: row_drops,
                active_buffs: rep.active_buffs,
                auto_selected_badge,
                loadout_node_key: loadout_override
                    .as_ref()
                    .map(|_| rep.root.node_path_key.clone()),
                recommended_loadout: loadout_override,
                chain_steps,
                craft_up_options: Vec::new(),
                is_best_stop: false,
                best_stop_label: None,
                best_stop_delta_gp_per_hr: None,
                best_stop_target: None,
                thieving_advisory,
                rank_score,
            },
            bank_independent,
        ))
    }

    /// Stage-1 intelligent Combat screener:
    /// 1. Evaluates instant analytical encounter safety & DPS across precomputed owned Combat
    ///    presets (`< 0.05ms` per preset).
    /// 2. Immediately returns a clean `Lethal` row (0ms MC!) if every owned preset is one-shot
    ///    lethal against this enemy/dungeon.
    /// 3. Runs a fast kill-bounded tick-accurate MC (`6` trials, `populate_bracket_cache: false`)
    ///    and pairs the simulated kill rate with **exact analytical drop-table EV** (so rare-drop
    ///    mobs never get pruned out of the Top-20 deep refinement set!).
    #[allow(clippy::too_many_arguments)]
    fn screen_combat_candidate(
        &self,
        profile: &PlayerProfile,
        cand: &RankingCandidate,
        objective: ObjectiveMetric,
        presets: &[OwnedCombatPreset],
        kept_items: &BTreeSet<String>,
        optimize_owned_gear: bool,
        use_bank_stock: bool,
        preview_locked: bool,
        token: &SimJobToken,
    ) -> Result<SkillRankingRow, SimError> {
        let ChainTarget::Combat(ref ct) = cand.target else {
            return Err(SimError::InvalidTarget(cand.target_id.clone()));
        };

        let cfg = CombatSimConfig {
            fresh_slayer_tasks: true,
            cancel_token: Some(token.clone()),
            progression_mode: ProgressionMode::FrozenSnapshot,
            stop_on_death: true,
            ignore_unlock_requirements: preview_locked && !cand.requirement_status.is_unlocked(),
            max_duration_hours: match ct {
                CombatTarget::Dungeon(_) => 0.5,
                CombatTarget::SlayerMaster(_) => 1.0,
                _ => 0.25,
            },
            time_weather: Some(profile.time_weather.clone()),
            populate_bracket_cache: false,
            collect_stat_provenance: false,
            ..CombatSimConfig::default()
        };

        // 1. Instant analytical safety + DPS screen across owned Combat presets
        let enemy_override_preset = match ct {
            CombatTarget::Enemy(eid) | CombatTarget::EnemyInArea { enemy_id: eid, .. }
                if profile.slayer_preferences.enemy_loadouts.contains_key(eid) =>
            {
                Some(OwnedCombatPreset {
                    style_label: "Equipped",
                    is_equipped_baseline: true,
                    loadout: profile.loadout_for_enemy(eid),
                    swaps: 0,
                })
            }
            _ => None,
        };
        let candidate_presets: Vec<&OwnedCombatPreset> = if let Some(ref ov) = enemy_override_preset
        {
            if !optimize_owned_gear {
                vec![ov]
            } else {
                std::iter::once(ov).chain(presets.iter()).collect()
            }
        } else {
            presets.iter().collect()
        };
        let mut best_preset_idx: Option<usize> = None;
        let mut best_preset_score = f64::NEG_INFINITY;
        let mut all_lethal = !matches!(ct, CombatTarget::SlayerMaster(_));

        for (p_idx, preset) in candidate_presets.iter().enumerate() {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            let screen_lo = &preset.loadout;
            let (is_lethal, dps_score) = match ct {
                CombatTarget::Enemy(eid) => analytical_enemy_preset_score(
                    &self.catalog,
                    profile,
                    screen_lo,
                    eid,
                    None,
                    &cfg,
                ),
                CombatTarget::EnemyInArea { enemy_id, area_id } => analytical_enemy_preset_score(
                    &self.catalog,
                    profile,
                    screen_lo,
                    enemy_id,
                    Some(area_id),
                    &cfg,
                ),
                CombatTarget::Dungeon(did) => {
                    analytical_dungeon_preset_score(&self.catalog, profile, screen_lo, did, &cfg)
                }
                CombatTarget::SlayerMaster(_) => (false, 100.0 - p_idx as f64),
            };
            if !is_lethal {
                all_lethal = false;
                if dps_score > best_preset_score {
                    best_preset_score = dps_score;
                    best_preset_idx = Some(p_idx);
                }
            }
        }

        // Immediate analytical Lethal skip -> 0ms tick MC wasted!
        if all_lethal {
            return Ok(SkillRankingRow {
                training_breaks: Vec::new(),
                calculator_settings: None,
                blocked_reason: Some(
                    "Every tested setup risks a lethal hit. Check armour, style and Auto-Eat."
                        .into(),
                ),
                stock_warning: None,
                stock_estimate: None,
                target: cand.target.clone(),
                skill_id: cand.skill_id.clone(),
                target_id: cand.target_id.clone(),
                display_name: cand.display_name.clone(),
                icon: cand.icon.clone(),
                requirement_status: cand.requirement_status.clone(),
                true_net_gp_per_hr: 0.0,
                effective_target_xp_per_hr: 0.0,
                total_combined_xp_per_hr: 0.0,
                combat_xp_per_hr: BTreeMap::new(),
                step_only_xp_per_hr: 0.0,
                step_only_gp_per_hr: 0.0,
                kills_per_hr: Some(0.0),
                actions_per_hr: None,
                death_probability: 1.0,
                lethal_oneshot_warning: true,
                active_hours: 0.0,
                passive_wall_hours: 0.0,
                afk_xp_per_day: None,
                afk_net_gp_per_day: None,
                afk_idle_waste_fraction: None,
                afk_stall_warning: false,
                is_endless: false,
                sustainable_hours: Some(0.0),
                bank_limited_actions: None,
                bank_target_xp: None,
                uses_bank_stock: false,
                drops: Vec::new(),
                active_buffs: Vec::new(),
                auto_selected_badge: None,
                loadout_node_key: None,
                recommended_loadout: None,
                chain_steps: Vec::new(),
                craft_up_options: Vec::new(),
                is_best_stop: false,
                best_stop_label: None,
                best_stop_delta_gp_per_hr: None,
                best_stop_target: None,
                thieving_advisory: None,
                rank_score: -1e12,
            });
        }

        let chosen = candidate_presets[best_preset_idx.unwrap_or(0)];
        let raw_loadout = &chosen.loadout;
        let sanitized_loadout;
        let loadout = if !use_bank_stock {
            let mut lo = raw_loadout.clone();
            let kind = match ct {
                CombatTarget::Enemy(eid) => SourceKind::CombatDrop {
                    enemy_id: eid.clone(),
                    area_ids: Vec::new(),
                },
                CombatTarget::EnemyInArea { enemy_id, area_id } => SourceKind::CombatDrop {
                    enemy_id: enemy_id.clone(),
                    area_ids: vec![area_id.clone()],
                },
                CombatTarget::Dungeon(did) => SourceKind::DungeonReward {
                    dungeon_id: did.clone(),
                },
                CombatTarget::SlayerMaster(mid) => SourceKind::SlayerMaster {
                    master_id: mid.clone(),
                },
            };
            crate::chain::sanitize_loadout_for_source_no_bank(
                &self.catalog,
                profile,
                &kind,
                Some("MelvorBase:Combat"),
                &mut lo,
            );
            sanitized_loadout = lo;
            &sanitized_loadout
        } else {
            raw_loadout
        };
        let resolved_ammo = crate::combat::resolved_loadout_ammo_id(&self.catalog, loadout);
        let mut unobtainable_consumable: Option<String> = None;
        let mut consumed_any_input = false;
        let mut reach_cache = crate::chain::ReachableSourceCache::default();
        let is_food_infinite = loadout
            .food
            .as_ref()
            .is_some_and(|f| f.enabled && f.depletion_mode == DepletionMode::Infinite);
        let is_food_self_sustain = loadout
            .food
            .as_ref()
            .is_some_and(|f| f.enabled && f.depletion_mode == DepletionMode::SelfSustain);
        let is_ammo_slot_infinite = |lo: &SkillLoadout, aid: &str| {
            lo.ammo
                .as_ref()
                .filter(|a| a.enabled && a.item_id == aid)
                .or_else(|| {
                    lo.extra_consumables
                        .values()
                        .find(|c| c.enabled && c.item_id == aid)
                })
                .is_some_and(|c| c.depletion_mode == DepletionMode::Infinite)
        };
        let is_ammo_slot_self_sustain = |lo: &SkillLoadout, aid: &str| {
            lo.ammo
                .as_ref()
                .filter(|a| a.enabled && a.item_id == aid)
                .or_else(|| {
                    lo.extra_consumables
                        .values()
                        .find(|c| c.enabled && c.item_id == aid)
                })
                .is_some_and(|c| c.depletion_mode == DepletionMode::SelfSustain)
        };
        let is_ammo_infinite = |aid: &str| is_ammo_slot_infinite(loadout, aid);
        let empty_food_map: BTreeMap<String, u64> = BTreeMap::new();
        let mut check_unobtainable =
            |food_consumed: u64,
             food_consumed_by_item: &BTreeMap<String, u64>,
             ammo_consumed: u64,
             ammo_consumed_by_item: &BTreeMap<String, u64>,
             runes_consumed: &BTreeMap<String, u64>,
             consumables_consumed: &BTreeMap<String, u64>,
             prayer_non_inf: bool,
             prayer_is_self_sustain: bool,
             active_loadouts: &[&SkillLoadout]| {
                let needs_repeatable_item = |item_id: &str, non_inf: bool, is_ss: bool| {
                    if !use_bank_stock {
                        non_inf
                    } else {
                        is_ss && profile.owned_pool.consumable_quantity(item_id) == 0
                    }
                };
                let needs_repeatable_currency = |curr_id: &str, non_inf: bool, is_ss: bool| {
                    if !use_bank_stock {
                        non_inf
                    } else {
                        is_ss && profile.owned_pool.currency(curr_id) <= 0
                    }
                };
                let food_item_non_inf = |fid: &str| {
                    let any_named = active_loadouts.iter().any(|lo| {
                        lo.food
                            .as_ref()
                            .is_some_and(|f| f.enabled && f.item_id == fid)
                    });
                    if any_named {
                        active_loadouts.iter().any(|lo| {
                            lo.food.as_ref().is_some_and(|f| {
                                f.enabled
                                    && f.item_id == fid
                                    && f.depletion_mode != DepletionMode::Infinite
                            })
                        })
                    } else {
                        !is_food_infinite
                    }
                };
                let food_item_is_self_sustain = |fid: &str| {
                    let any_named = active_loadouts.iter().any(|lo| {
                        lo.food
                            .as_ref()
                            .is_some_and(|f| f.enabled && f.item_id == fid)
                    });
                    if any_named {
                        active_loadouts.iter().any(|lo| {
                            lo.food.as_ref().is_some_and(|f| {
                                f.enabled
                                    && f.item_id == fid
                                    && f.depletion_mode == DepletionMode::SelfSustain
                            })
                        })
                    } else {
                        is_food_self_sustain
                    }
                };
                let uses_aid = |lo: &SkillLoadout, aid: &str| {
                    lo.ammo
                        .as_ref()
                        .is_some_and(|a| a.enabled && a.item_id == aid)
                        || lo
                            .extra_consumables
                            .values()
                            .any(|c| c.enabled && c.item_id == aid)
                        || crate::combat::resolved_loadout_ammo_id(&self.catalog, lo).as_deref()
                            == Some(aid)
                };
                let ammo_item_non_inf = |aid: &str| {
                    let any_uses = active_loadouts.iter().any(|lo| uses_aid(lo, aid));
                    if any_uses {
                        active_loadouts
                            .iter()
                            .any(|lo| uses_aid(lo, aid) && !is_ammo_slot_infinite(lo, aid))
                    } else {
                        !is_ammo_infinite(aid)
                    }
                };
                let ammo_item_is_self_sustain = |aid: &str| {
                    let any_uses = active_loadouts.iter().any(|lo| uses_aid(lo, aid));
                    if any_uses {
                        active_loadouts
                            .iter()
                            .any(|lo| uses_aid(lo, aid) && is_ammo_slot_self_sustain(lo, aid))
                    } else {
                        is_ammo_slot_self_sustain(loadout, aid)
                    }
                };
                let is_lo_cons_inf = |lo: &SkillLoadout, cid: &str| {
                    lo.potion.as_ref().is_some_and(|p| {
                        p.enabled && p.item_id == cid && p.depletion_mode == DepletionMode::Infinite
                    }) || lo.extra_consumables.values().any(|c| {
                        c.enabled && c.item_id == cid && c.depletion_mode == DepletionMode::Infinite
                    })
                };
                let is_lo_cons_ss = |lo: &SkillLoadout, cid: &str| {
                    lo.potion.as_ref().is_some_and(|p| {
                        p.enabled
                            && p.item_id == cid
                            && p.depletion_mode == DepletionMode::SelfSustain
                    }) || lo.extra_consumables.values().any(|c| {
                        c.enabled
                            && c.item_id == cid
                            && c.depletion_mode == DepletionMode::SelfSustain
                    })
                };
                let lo_matches_cons = |lo: &SkillLoadout, cid: &str| {
                    lo.potion
                        .as_ref()
                        .is_some_and(|p| p.enabled && p.item_id == cid)
                        || lo
                            .extra_consumables
                            .values()
                            .any(|c| c.enabled && c.item_id == cid)
                        || lo.toolbelt.values().any(|id| id == cid)
                        || lo.equipment.values().any(|id| id == cid)
                };
                let cons_item_non_inf = |cid: &str| {
                    let matching: Vec<&&SkillLoadout> = active_loadouts
                        .iter()
                        .filter(|lo| lo_matches_cons(lo, cid))
                        .collect();
                    if matching.is_empty() {
                        !is_lo_cons_inf(loadout, cid)
                    } else {
                        matching.iter().any(|lo| !is_lo_cons_inf(lo, cid))
                    }
                };
                let cons_item_is_self_sustain = |cid: &str| {
                    let matching: Vec<&&SkillLoadout> = active_loadouts
                        .iter()
                        .filter(|lo| lo_matches_cons(lo, cid))
                        .collect();
                    if matching.is_empty() {
                        is_lo_cons_ss(loadout, cid)
                    } else {
                        matching.iter().any(|lo| is_lo_cons_ss(lo, cid))
                    }
                };
                let loadout_uses_rune = |lo: &SkillLoadout, rid: &str| {
                    let spell_uses = crate::combat::resolved_loadout_spell_id(
                        &self.catalog,
                        Some(profile),
                        lo,
                        false,
                    )
                    .as_deref()
                    .and_then(|sid| self.catalog.magic_spells.get(sid))
                    .is_some_and(|sp| sp.rune_costs.iter().any(|rc| rc.item_id == rid));
                    let imb_uses = lo
                        .magic_imbuement
                        .as_deref()
                        .and_then(|iid| self.catalog.imbuements.get(iid))
                        .is_some_and(|im| im.rune_costs.iter().any(|rc| rc.item_id == rid));
                    spell_uses || imb_uses
                };
                let rune_item_non_inf = |rid: &str| {
                    let matching: Vec<&&SkillLoadout> = active_loadouts
                        .iter()
                        .filter(|lo| loadout_uses_rune(lo, rid))
                        .collect();
                    if matching.is_empty() {
                        active_loadouts
                            .iter()
                            .any(|lo| lo.rune_depletion_mode != DepletionMode::Infinite)
                    } else {
                        matching
                            .iter()
                            .any(|lo| lo.rune_depletion_mode != DepletionMode::Infinite)
                    }
                };
                let rune_item_is_self_sustain = |rid: &str| {
                    let matching: Vec<&&SkillLoadout> = active_loadouts
                        .iter()
                        .filter(|lo| loadout_uses_rune(lo, rid))
                        .collect();
                    if matching.is_empty() {
                        active_loadouts
                            .iter()
                            .any(|lo| lo.rune_depletion_mode == DepletionMode::SelfSustain)
                    } else {
                        matching
                            .iter()
                            .any(|lo| lo.rune_depletion_mode == DepletionMode::SelfSustain)
                    }
                };

                let food_non_inf = if !food_consumed_by_item.is_empty() {
                    food_consumed_by_item
                        .iter()
                        .any(|(fid, &q)| q > 0 && food_item_non_inf(fid))
                } else {
                    food_consumed > 0 && !is_food_infinite
                };
                let ammo_non_inf = if !ammo_consumed_by_item.is_empty() {
                    ammo_consumed_by_item
                        .iter()
                        .any(|(aid, &q)| q > 0 && ammo_item_non_inf(aid))
                } else {
                    ammo_consumed > 0 && resolved_ammo.as_deref().is_none_or(ammo_item_non_inf)
                };
                let runes_non_inf = runes_consumed
                    .iter()
                    .any(|(rid, &q)| q > 0 && rune_item_non_inf(rid));
                let cons_non_inf = consumables_consumed
                    .iter()
                    .any(|(cid, &q)| q > 0 && cons_item_non_inf(cid));
                if food_non_inf || ammo_non_inf || runes_non_inf || cons_non_inf || prayer_non_inf {
                    consumed_any_input = true;
                }
                // Active non-Infinite passive-bonus food requires a renewable source even when 0 units are eaten.
                for lo in active_loadouts {
                    if let Some(f) = lo
                        .food
                        .as_ref()
                        .filter(|f| f.enabled && f.depletion_mode != DepletionMode::Infinite)
                        && crate::chain::food_has_passive_bonuses(&self.catalog, &f.item_id)
                    {
                        if !use_bank_stock || f.depletion_mode == DepletionMode::SelfSustain {
                            consumed_any_input = true;
                        }
                        if (!use_bank_stock
                            || (f.depletion_mode == DepletionMode::SelfSustain
                                && profile.owned_pool.consumable_quantity(&f.item_id) == 0))
                            && unobtainable_consumable.is_none()
                            && !reach_cache.has_repeatable_item_source(
                                &self.catalog,
                                profile,
                                &f.item_id,
                            )
                        {
                            unobtainable_consumable = Some(format!(
                                "No unlocked renewable source for food `{}`.",
                                f.item_id
                            ));
                        }
                    }
                }
                if unobtainable_consumable.is_some() {
                    return;
                }
                if !food_consumed_by_item.is_empty() {
                    for (fid, &q) in food_consumed_by_item {
                        if q > 0
                            && needs_repeatable_item(
                                fid,
                                food_item_non_inf(fid),
                                food_item_is_self_sustain(fid),
                            )
                            && !reach_cache.has_repeatable_item_source(&self.catalog, profile, fid)
                        {
                            unobtainable_consumable =
                                Some(format!("No unlocked renewable source for food `{fid}`."));
                            return;
                        }
                    }
                } else if let Some(f) = loadout.food.as_ref().filter(|f| f.enabled)
                    && food_consumed > 0
                    && needs_repeatable_item(&f.item_id, !is_food_infinite, is_food_self_sustain)
                    && !reach_cache.has_repeatable_item_source(&self.catalog, profile, &f.item_id)
                {
                    unobtainable_consumable = Some(format!(
                        "No unlocked renewable source for food `{}`.",
                        f.item_id
                    ));
                    return;
                }
                if !ammo_consumed_by_item.is_empty() {
                    for (aid, &q) in ammo_consumed_by_item {
                        if q > 0
                            && needs_repeatable_item(
                                aid,
                                ammo_item_non_inf(aid),
                                ammo_item_is_self_sustain(aid),
                            )
                            && !reach_cache.has_repeatable_item_source(&self.catalog, profile, aid)
                        {
                            unobtainable_consumable =
                                Some(format!("No unlocked renewable source for ammo `{aid}`."));
                            return;
                        }
                    }
                } else if ammo_consumed > 0
                    && let Some(aid) = resolved_ammo.as_deref()
                    && needs_repeatable_item(
                        aid,
                        ammo_item_non_inf(aid),
                        ammo_item_is_self_sustain(aid),
                    )
                    && !reach_cache.has_repeatable_item_source(&self.catalog, profile, aid)
                {
                    unobtainable_consumable =
                        Some(format!("No unlocked renewable source for ammo `{aid}`."));
                    return;
                }
                for (rid, &q) in runes_consumed {
                    if q > 0
                        && needs_repeatable_item(
                            rid,
                            rune_item_non_inf(rid),
                            rune_item_is_self_sustain(rid),
                        )
                        && !reach_cache.has_repeatable_item_source(&self.catalog, profile, rid)
                    {
                        unobtainable_consumable =
                            Some(format!("No unlocked renewable source for rune `{rid}`."));
                        return;
                    }
                }
                for (cid, &q) in consumables_consumed {
                    if q > 0
                        && needs_repeatable_item(
                            cid,
                            cons_item_non_inf(cid),
                            cons_item_is_self_sustain(cid),
                        )
                        && !reach_cache.has_repeatable_item_source(&self.catalog, profile, cid)
                    {
                        unobtainable_consumable = Some(format!(
                            "No unlocked renewable source for consumable `{cid}`."
                        ));
                        return;
                    }
                }
                if needs_repeatable_currency(
                    "MelvorBase:PrayerPoints",
                    prayer_non_inf,
                    prayer_is_self_sustain,
                ) && !reach_cache.has_repeatable_currency_source(
                    &self.catalog,
                    profile,
                    "MelvorBase:PrayerPoints",
                ) {
                    unobtainable_consumable =
                        Some("No unlocked renewable source for Prayer Points.".to_string());
                }
            };

        // 2. Fast kill-bounded tick-accurate Combat MC (6 trials)
        let n_trials: usize = if matches!(ct, CombatTarget::SlayerMaster(_)) {
            4
        } else {
            6
        };
        let mut kph_sum = 0.0;
        let mut clear_hr_sum = 0.0;
        let mut xp_hr_sum = 0.0;
        let mut target_xp_hr_sum = 0.0;
        let mut combat_xp_per_hr = BTreeMap::<String, f64>::new();
        let mut loot_gp_hr_sum = 0.0;
        let mut cons_gp_hr_sum = 0.0;
        let mut deaths = 0usize;
        let mut lethal = false;

        let mut loot_ctx = ModifierContext::for_combat();
        loot_ctx.time_weather = Some(profile.time_weather.clone());
        loot_ctx.require_consumable_stock = true;
        populate_profile_bonus_events(&mut loot_ctx, profile, Some("MelvorBase:Combat"));
        match ct {
            CombatTarget::Enemy(eid) => {
                loot_ctx.enemy_id = Some(eid.clone());
                if let Some(aid) = find_enemy_area(&self.catalog, eid) {
                    loot_ctx = loot_ctx.with_combat_area(aid);
                }
            }
            CombatTarget::EnemyInArea { enemy_id, area_id } => {
                loot_ctx.enemy_id = Some(enemy_id.clone());
                loot_ctx = loot_ctx.with_combat_area(area_id);
            }
            CombatTarget::Dungeon(did) => {
                loot_ctx = loot_ctx.with_combat_area(did);
            }
            CombatTarget::SlayerMaster(_) => {
                loot_ctx = loot_ctx.with_fighting_slayer_task(true);
            }
        }
        let eff_loot_loadout = crate::skills::thieving::strip_zero_stock_bare_toolbelt_consumables(
            &self.catalog,
            profile,
            loadout,
        );
        let loot_stats = crate::stats::aggregate_stats_numeric(
            &self.catalog,
            profile,
            &eff_loot_loadout,
            &loot_ctx,
        );
        let loot_mults = (
            1.0 + loot_stats
                .component_value("MelvorBase:CombatLoot", "ItemDoublingChance")
                .clamp(0.0, 1.0),
            1.0 + loot_stats
                .component_value("MelvorBase:CombatLoot", "BuriableDoublingChance")
                .clamp(0.0, 1.0),
            1.0 + loot_stats
                .component_value("MelvorBase:CombatLoot", "CurrencyDoublingChance")
                .clamp(0.0, 1.0),
        );
        let exact_ev_per_unit =
            exact_combat_target_loot_ev_gp(&self.catalog, ct, kept_items, loot_mults);

        let target_xp_for_map = |xp_map: &BTreeMap<String, f64>| -> f64 {
            if cand.skill_id == "MelvorBase:Combat" {
                xp_map
                    .iter()
                    .filter(|(sid, _)| self.catalog.skills.get(*sid).is_some_and(|s| s.is_combat))
                    .map(|(_, v)| *v)
                    .sum()
            } else {
                xp_map.get(&cand.skill_id).copied().unwrap_or(0.0)
            }
        };

        for t in 0..n_trials {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            let mut rng = Xoshiro256PlusPlus::seed_from_u64(
                0x5C12_EE11_u64.wrapping_add((t as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
            );
            if let CombatTarget::SlayerMaster(mid) = ct {
                let slayer_profile =
                    crate::combat::profile_with_combat_loadout(profile, loadout, None);
                let srep = simulate_slayer_master_trial_with_config(
                    &self.catalog,
                    slayer_profile.as_ref(),
                    mid,
                    SlayerStopCondition::DurationHours(1.0),
                    None,
                    &cfg,
                    &mut rng,
                );
                let h = srep.elapsed_hours.max(1e-6);
                kph_sum += srep.total_kills as f64 / h;
                xp_hr_sum += srep.xp_gained.values().sum::<f64>() / h;
                target_xp_hr_sum += target_xp_for_map(&srep.xp_gained) / h;
                for (skill, xp) in &srep.xp_gained {
                    *combat_xp_per_hr.entry(skill.clone()).or_default() += xp / h;
                }
                if srep.deaths > 0 {
                    deaths += 1;
                }
                lethal |= srep.lethal_oneshot_warning;
                let mut active_loadouts: Vec<&SkillLoadout> = Vec::new();
                let mut fought_any = false;
                let mut needs_default = false;
                for (eid, b) in &srep.per_enemy {
                    if b.kills == 0 && b.elapsed_hours <= 0.0 && b.deaths == 0 {
                        continue;
                    }
                    fought_any = true;
                    if let Some(elo) = profile.slayer_preferences.enemy_loadouts.get(eid) {
                        active_loadouts.push(elo);
                    } else {
                        needs_default = true;
                    }
                }
                if !fought_any || needs_default {
                    active_loadouts.push(loadout);
                }
                let slayer_prayer_non_inf = srep.finite_prayer_points_consumed > 0
                    || (srep.prayer_points_consumed > 0
                        && active_loadouts.iter().any(|lo| {
                            !lo.prayers.is_empty()
                                && lo.prayer_depletion_mode != DepletionMode::Infinite
                        }));
                let slayer_prayer_is_self_sustain = srep.prayer_points_consumed > 0
                    && active_loadouts.iter().any(|lo| {
                        !lo.prayers.is_empty()
                            && lo.prayer_depletion_mode == DepletionMode::SelfSustain
                    });
                check_unobtainable(
                    srep.food_consumed,
                    &srep.food_consumed_by_item,
                    srep.ammo_consumed,
                    &srep.ammo_consumed_by_item,
                    &srep.runes_consumed,
                    &srep.consumables_consumed,
                    slayer_prayer_non_inf,
                    slayer_prayer_is_self_sustain,
                    &active_loadouts,
                );
                let (gross, costs) = screened_slayer_gp(
                    srep,
                    kept_items,
                    loadout.food.as_ref().map(|f| f.item_id.as_str()),
                    resolved_ammo.as_deref(),
                    |id| item_drop_value_gp(&self.catalog, id).0,
                    |id| item_opportunity_value_gp(&self.catalog, id),
                );
                loot_gp_hr_sum += gross / h;
                cons_gp_hr_sum += costs / h;
            } else {
                let stop_cond = match ct {
                    CombatTarget::Dungeon(_) => CombatStopCondition::DungeonClears(2),
                    _ => CombatStopCondition::Kills(30),
                };
                let res = simulate_combat_trial_with_config(
                    &self.catalog,
                    profile,
                    loadout,
                    ct,
                    stop_cond,
                    None,
                    &cfg,
                    &mut rng,
                );
                let h = res.elapsed_hours.max(1e-6);
                kph_sum += res.kills_per_hr;
                clear_hr_sum += res.dungeon_clears_per_hr;
                xp_hr_sum += res.xp_gained.values().sum::<f64>() / h;
                target_xp_hr_sum += target_xp_for_map(&res.xp_gained) / h;
                for (skill, xp) in &res.xp_gained {
                    *combat_xp_per_hr.entry(skill.clone()).or_default() += xp / h;
                }

                // Use exact analytical drop-table EV * simulated kill/clear rate (zero rare-drop noise!)
                let units_hr = if matches!(ct, CombatTarget::Dungeon(_)) {
                    res.dungeon_clears_per_hr
                } else {
                    res.kills_per_hr
                };
                loot_gp_hr_sum += units_hr * exact_ev_per_unit;

                let mut cons_gp = 0.0;
                if let Some(f) = &loadout.food {
                    // Exact EV already excludes kept drops, including any eaten mid-fight.
                    let spent = if kept_items.contains(&f.item_id) {
                        res.starting_food_spent()
                    } else {
                        res.food_consumed
                    };
                    cons_gp += spent as f64 * item_opportunity_value_gp(&self.catalog, &f.item_id);
                }
                if !res.ammo_consumed_by_item.is_empty() {
                    for (aid, &q) in &res.ammo_consumed_by_item {
                        cons_gp += q as f64 * item_opportunity_value_gp(&self.catalog, aid);
                    }
                } else if let Some(ammo_id) = resolved_ammo.as_deref() {
                    cons_gp += res.ammo_consumed as f64
                        * item_opportunity_value_gp(&self.catalog, ammo_id);
                }
                for (rid, &q) in &res.runes_consumed {
                    cons_gp += q as f64 * item_opportunity_value_gp(&self.catalog, rid);
                }
                for (cid, &q) in &res.consumables_consumed {
                    cons_gp += q as f64 * item_opportunity_value_gp(&self.catalog, cid);
                }
                cons_gp_hr_sum += cons_gp / h;
                let is_prayer_infinite = loadout.prayer_depletion_mode == DepletionMode::Infinite;
                let is_prayer_self_sustain =
                    loadout.prayer_depletion_mode == DepletionMode::SelfSustain;
                check_unobtainable(
                    res.food_consumed,
                    &empty_food_map,
                    res.ammo_consumed,
                    &res.ammo_consumed_by_item,
                    &res.runes_consumed,
                    &res.consumables_consumed,
                    res.prayer_points_consumed > 0 && !is_prayer_infinite,
                    res.prayer_points_consumed > 0 && is_prayer_self_sustain,
                    &[loadout],
                );
                if res.deaths > 0 {
                    deaths += 1;
                }
                lethal |= res.lethal_oneshot_warning;
            }
        }

        let inv_n = 1.0 / (n_trials as f64);
        let death_prob = deaths as f64 * inv_n;
        let kph = if matches!(ct, CombatTarget::Dungeon(_)) {
            clear_hr_sum * inv_n
        } else {
            kph_sum * inv_n
        };
        let xp_hr = xp_hr_sum * inv_n;
        let target_xp_hr = target_xp_hr_sum * inv_n;
        for rate in combat_xp_per_hr.values_mut() {
            *rate *= inv_n;
        }
        let net_gp_hr = (loot_gp_hr_sum - cons_gp_hr_sum) * inv_n;

        let is_chosen_baseline = if enemy_override_preset.is_some() {
            best_preset_idx == Some(0)
        } else {
            chosen.is_equipped_baseline
        };
        let effective_swaps = if let Some(ref ov) = enemy_override_preset {
            if is_chosen_baseline {
                0
            } else {
                crate::optimizer::count_loadout_swaps(&ov.loadout, &chosen.loadout).max(1)
            }
        } else {
            chosen.swaps
        };
        let badge = if !is_chosen_baseline && effective_swaps > 0 {
            let badge_style = if chosen.style_label == "Equipped" {
                detect_combat_style_label(&self.catalog, &chosen.loadout)
            } else {
                chosen.style_label
            };
            Some(format!(
                "{} · Best Owned ({} swap{})",
                badge_style,
                effective_swaps,
                if effective_swaps == 1 { "" } else { "s" }
            ))
        } else {
            None
        };

        let unobtainable = unobtainable_consumable.is_some();
        let mut row = SkillRankingRow {
            training_breaks: Vec::new(),
            blocked_reason: unobtainable_consumable,
            stock_warning: None,
            stock_estimate: None,
            calculator_settings: None,
            target: cand.target.clone(),
            skill_id: cand.skill_id.clone(),
            target_id: cand.target_id.clone(),
            display_name: cand.display_name.clone(),
            icon: cand.icon.clone(),
            requirement_status: cand.requirement_status.clone(),
            true_net_gp_per_hr: if unobtainable { 0.0 } else { net_gp_hr },
            effective_target_xp_per_hr: if unobtainable { 0.0 } else { target_xp_hr },
            total_combined_xp_per_hr: if unobtainable { 0.0 } else { xp_hr },
            combat_xp_per_hr: if unobtainable {
                BTreeMap::new()
            } else {
                combat_xp_per_hr
            },
            step_only_xp_per_hr: if unobtainable { 0.0 } else { xp_hr },
            step_only_gp_per_hr: if unobtainable { 0.0 } else { net_gp_hr },
            kills_per_hr: Some(if unobtainable { 0.0 } else { kph }),
            actions_per_hr: None,
            death_probability: death_prob,
            lethal_oneshot_warning: lethal,
            active_hours: 1.0,
            passive_wall_hours: 0.0,
            afk_xp_per_day: None,
            afk_net_gp_per_day: None,
            afk_idle_waste_fraction: None,
            afk_stall_warning: false,
            is_endless: !unobtainable
                && !lethal
                && death_prob <= 0.001
                && !consumed_any_input
                && kph > 1e-9,
            sustainable_hours: unobtainable.then_some(0.0),
            bank_limited_actions: None,
            bank_target_xp: None,
            uses_bank_stock: false,
            drops: Vec::new(),
            active_buffs: Vec::new(),
            auto_selected_badge: badge,
            loadout_node_key: (!is_chosen_baseline).then(|| cand.target_id.clone()),
            recommended_loadout: if is_chosen_baseline {
                None
            } else {
                Some(loadout.clone())
            },
            chain_steps: Vec::new(),
            craft_up_options: Vec::new(),
            is_best_stop: false,
            best_stop_label: None,
            best_stop_delta_gp_per_hr: None,
            best_stop_target: None,
            thieving_advisory: None,
            rank_score: 0.0,
        };
        row.rank_score = compute_combat_screen_rank_score(&row, objective);
        Ok(row)
    }
}

fn compute_combat_screen_rank_score(row: &SkillRankingRow, objective: ObjectiveMetric) -> f64 {
    if row.blocked_reason.is_some() || row.lethal_oneshot_warning || row.death_probability >= 0.999
    {
        -1e12
    } else {
        match objective {
            ObjectiveMetric::TrueNetGpPerHr => row.true_net_gp_per_hr,
            ObjectiveMetric::EffectiveTargetXpPerHr => row.effective_target_xp_per_hr,
            ObjectiveMetric::TotalXpPerHr => row.total_combined_xp_per_hr,
            ObjectiveMetric::FastestTime => row.kills_per_hr.unwrap_or(0.0),
            ObjectiveMetric::BestAfkSchedule => afk_utility(
                row.effective_target_xp_per_hr * 24.,
                row.true_net_gp_per_hr * 24.,
                0.,
                row.death_probability,
                row.lethal_oneshot_warning,
            ),
        }
    }
}

/// Apply the same availability check to an opened rate quote as to its
/// ranking. Keep partial work in the report for inspection.
fn mark_blocked_rate(
    catalog: &GameCatalog,
    req: &ChainRequest,
    report: &mut ChainSimulationReport,
) {
    if matches!(req.mode, CalcMode::SteadyState) {
        let profile: std::borrow::Cow<'_, PlayerProfile> = if req.no_bank_consumables {
            std::borrow::Cow::Owned(crate::chain::sanitize_profile_for_no_bank(
                catalog,
                &req.profile,
            ))
        } else {
            std::borrow::Cow::Borrowed(&req.profile)
        };
        if analyze_chain_sustainability(
            catalog,
            &profile,
            report,
            None,
            req.use_bank_for_submaterials && !req.no_bank_consumables,
            !req.no_bank_consumables,
            req.preview_locked,
        )
        .unobtainable
        {
            report.blocked_reason = Some(ranking_shortfall(catalog, req, report));
        }
    }
}

/// Prefer the most specific short input. A failed smelt can invalidate
/// every parent above it, even when the finishing recipe is unlocked.
fn ranking_shortfall(
    catalog: &GameCatalog,
    req: &ChainRequest,
    report: &ChainSimulationReport,
) -> String {
    fn missing(node: &NodeReport) -> Option<&NodeReport> {
        node.children.iter().find_map(|child| {
            missing(child)
                .or_else(|| (child.qty_demanded > child.qty_produced + 1e-9).then_some(child))
        })
    }
    if !req.preview_locked
        && let Some(gate) = report.root.requirement_status.unmet().first()
    {
        return gate.description.clone();
    }
    fn dangerous_step(node: &NodeReport) -> Option<&NodeReport> {
        node.children
            .iter()
            .filter_map(dangerous_step)
            .chain((node.death_probability > 0.).then_some(node))
            .max_by(|a, b| a.death_probability.total_cmp(&b.death_probability))
    }
    if report.death_probability > 0.
        && let Some(step) = dangerous_step(&report.root)
    {
        let advice = if step.skill_id.as_deref() == Some("MelvorBase:Thieving") {
            "Check stealth, food and Auto-Eat, or change the source."
        } else {
            "Check style, damage reduction and food, or change the source."
        };
        return format!(
            "Deaths interrupted {} while obtaining {}. {advice}",
            step.source_label, step.display_name
        );
    }
    if let Some(n) = missing(&report.root) {
        if !req.preview_locked
            && let Some(gate) = n.requirement_status.unmet().first()
        {
            return format!("{} is locked. {}", n.display_name, gate.description);
        }
        if let Some(reason) = crate::chain::slots::shortfall(catalog, req, n) {
            return reason;
        }
        let reason = if matches!(n.source_kind, SourceKind::UseBankStock) {
            format!(
                "Insufficient {}. No selected source replaced the shortfall.",
                n.display_name
            )
        } else {
            format!(
                "{} did not supply enough {}.",
                n.source_label, n.display_name
            )
        };
        return hunting::trap_advice(catalog, req, &report.root, reason);
    }
    if report.lethal_oneshot_warning || report.death_probability > 0. {
        return "Combat risk stopped the route. Check style, damage reduction and food.".into();
    }
    if let Some(reason) = crate::chain::slots::shortfall(catalog, req, &report.root) {
        return reason;
    }
    if matches!(
        req.target,
        ChainTarget::SkillAction(SkillActionTarget::Hunting { .. })
    ) {
        if report.root.active_hours > 0. {
            return "No successful catches in these trials. Check trap success and supplies."
                .into();
        }
        return hunting::trap_advice(
            catalog,
            req,
            &report.root,
            "Check the trap and its supplies.".into(),
        );
    }
    "No completed action. Check inputs, equipment and unlocks in the supply chain.".into()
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
    direct_bank_max_crafts: Option<f64>,
    allow_bank_stock: bool,
    allow_bank_consumables: bool,
    preview_locked: bool,
) -> ChainSustainability {
    let mut is_endless = true;
    let mut sustainable_hours: Option<f64> = None;
    let mut uses_bank_stock = false;
    let mut unobtainable = rep.root.actions_completed <= 1e-9
        && rep.output_quantity <= 1e-9
        && rep.activity_drops.is_empty();

    let mut cap_hours = |h: f64| {
        if h.is_finite() && h >= 0.0 {
            sustainable_hours = Some(sustainable_hours.map_or(h, |cur| cur.min(h)));
        }
    };

    if let Some(crafts) = direct_bank_max_crafts {
        uses_bank_stock = crafts > 0.;
        is_endless = false;
        if crafts <= 0. {
            unobtainable = true;
            cap_hours(0.0);
        } else if rep.root.actions_completed > 1e-9 && rep.denominator_hours > 1e-9 {
            // Ingredients pay for attempts. The last craft can overshoot
            // the order (e.g. a doubled output), but still uses one full
            // set of inputs and earns the XP for that action.
            cap_hours((crafts / rep.root.actions_completed) * rep.denominator_hours);
        }
    }

    let mut shared_bank_draws: BTreeMap<String, (f64, u64)> = BTreeMap::new();
    let has_explicit_override = |node: &NodeReport, item_id: &str| -> bool {
        let lo_has = |l: &SkillLoadout| {
            [&l.food, &l.potion, &l.bait, &l.trap, &l.ammo]
                .into_iter()
                .flatten()
                .chain(l.extra_consumables.values())
                .any(|c| c.enabled && c.item_id == item_id && c.quantity_override.is_some())
        };
        node.loadout_used.as_ref().is_some_and(lo_has)
            || (if let SourceKind::SlayerMaster { master_id } = &node.source_kind
                && let Some(master) = catalog.slayer_masters.get(master_id)
            {
                let pool = crate::combat::slayer::slayer_supply_pool(
                    catalog,
                    profile,
                    master,
                    preview_locked,
                );
                pool.into_iter().any(|(eid, _)| {
                    profile
                        .slayer_preferences
                        .enemy_loadouts
                        .get(&eid)
                        .is_some_and(lo_has)
                })
            } else {
                false
            })
    };

    #[allow(clippy::too_many_arguments)]
    fn walk(
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        node: &NodeReport,
        is_root: bool,
        denom_hours: f64,
        allow_bank_stock: bool,
        allow_bank_consumables: bool,
        preview_locked: bool,
        is_endless: &mut bool,
        uses_bank_stock: &mut bool,
        unobtainable: &mut bool,
        shared_bank_draws: &mut BTreeMap<String, (f64, u64)>,
        has_explicit_override: &impl Fn(&NodeReport, &str) -> bool,
        cap_hours: &mut impl FnMut(f64),
    ) {
        if !is_root {
            let is_currency =
                is_gp_currency(&node.item_id) || catalog.currencies.contains_key(&node.item_id);
            let actual_avail = if is_currency {
                profile.owned_pool.currency(&node.item_id).max(0) as u64
            } else {
                profile.owned_pool.consumable_quantity(&node.item_id)
            };

            if matches!(node.source_kind, SourceKind::UseBankStock) {
                // A fully credited byproduct needs no bank draw, even if the
                // acquisition tree retains stock as its fallback source.
                if node.qty_demanded > node.qty_from_side_drops + 1e-9 {
                    *is_endless = false;
                    if !allow_bank_stock || actual_avail == 0 {
                        *unobtainable = true;
                        cap_hours(0.0);
                    } else {
                        *uses_bank_stock = true;
                        if node.qty_from_bank > 1e-9 && denom_hours > 1e-9 {
                            let entry = shared_bank_draws
                                .entry(node.item_id.clone())
                                .or_insert((0.0, actual_avail));
                            entry.0 += node.qty_from_bank;
                            entry.1 = entry.1.min(actual_avail);
                        }
                    }
                }
            } else if node.qty_from_bank > 1e-6 {
                *uses_bank_stock = true;
                // A sample that finished the last banked intermediate and
                // kept crafting it is limited by its inputs, not that stack.
                if node.qty_farmed <= 1e-9 {
                    *is_endless = false;
                    if denom_hours > 1e-9 {
                        let entry = shared_bank_draws
                            .entry(node.item_id.clone())
                            .or_insert((0.0, actual_avail));
                        entry.0 += node.qty_from_bank;
                        entry.1 = entry.1.min(actual_avail);
                    }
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
                && cons.total_consumed > 0.
                && denom_hours > 0.
            {
                let passive_incidental = matches!(node.source_kind, SourceKind::Passive { .. })
                    && node.loadout_used.as_ref().is_some_and(|lo| {
                        crate::chain::consumable_mode_for_item_opt(
                            catalog,
                            Some(profile),
                            lo,
                            &cons.item_id,
                            preview_locked,
                        )
                        .is_none()
                    })
                    && !crate::chain::source_direct_costs(catalog, &node.source_kind)
                        .items
                        .iter()
                        .any(|it| it.item_id == cons.item_id);
                if passive_incidental {
                    // Unchilded passive maintenance/automation/compost items (e.g. Ranching
                    // enclosure repair logs, Farming compost / Farmhand Wine) are optional in-game,
                    // simulated with `assume_infinite_inputs` in SteadyState, and billed via
                    // opportunity GP cost without drawing bank stock; treat uniformly across 0 vs >0
                    // stock so owning 1 unit does not invert unlimited runs into Bank-Limited runs.
                    *is_endless = false;
                    continue;
                }
                *is_endless = false;
                if !allow_bank_consumables || cons.starting_stock == 0 {
                    *unobtainable = true;
                    cap_hours(0.0);
                } else {
                    *uses_bank_stock = true;
                    if has_explicit_override(node, &cons.item_id) {
                        cap_hours(denom_hours * (cons.starting_stock as f64 / cons.total_consumed));
                    } else {
                        let entry = shared_bank_draws
                            .entry(cons.item_id.clone())
                            .or_insert((0.0, cons.starting_stock));
                        entry.0 += cons.total_consumed;
                        entry.1 = entry.1.min(cons.starting_stock);
                    }
                }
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
                allow_bank_consumables,
                preview_locked,
                is_endless,
                uses_bank_stock,
                unobtainable,
                shared_bank_draws,
                has_explicit_override,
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
        allow_bank_consumables,
        preview_locked,
        &mut is_endless,
        &mut uses_bank_stock,
        &mut unobtainable,
        &mut shared_bank_draws,
        &has_explicit_override,
        &mut cap_hours,
    );
    if rep.denominator_hours > 1e-9 {
        for (total_used, avail) in shared_bank_draws.into_values() {
            if total_used > 1e-9 {
                cap_hours((avail as f64 / total_used) * rep.denominator_hours);
            }
        }
    }

    if unobtainable {
        is_endless = false;
        sustainable_hours = Some(0.0);
    } else if is_endless {
        // Core-producer rule: only self-contained methods that require no external item inputs
        // or non-Infinite consumables can be marked Endless. Do not mutate `uses_bank_stock` or
        // `sustainable_hours` so renewable multi-step chains still rank cleanly under "All Runs".
        let root_has_item_ingredients =
            !crate::chain::source_direct_costs(catalog, &rep.root.source_kind)
                .items
                .is_empty();
        let root_has_external_item_child = rep.root.children.iter().any(|c| {
            let is_curr = is_gp_currency(&c.item_id) || catalog.currencies.contains_key(&c.item_id);
            !is_curr && c.qty_demanded > c.qty_from_side_drops + 1e-9
        });
        let root_consumes_non_infinite_item = rep
            .root
            .consumables
            .iter()
            .any(|c| c.depletion_mode != DepletionMode::Infinite && c.total_consumed > 1e-9);
        if root_has_item_ingredients
            || root_has_external_item_child
            || root_consumes_non_infinite_item
        {
            is_endless = false;
        }
    }

    ChainSustainability {
        is_endless,
        sustainable_hours,
        uses_bank_stock,
        unobtainable,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct RankingCandidate {
    pub(crate) target: ChainTarget,
    pub(crate) skill_id: String,
    pub(crate) target_id: String,
    pub(crate) display_name: String,
    pub(crate) icon: String,
    pub(crate) requirement_status: RequirementStatus,
}

fn build_snapshot_and_summary_with_cfg(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    enemy_id: &str,
    area_id: Option<&str>,
    cfg: &CombatSimConfig,
) -> Option<(
    crate::combat::tick::FightStaticSnapshot,
    CombatEncounterSummary,
)> {
    crate::combat::build_worst_snapshot_and_summary_with_cfg(
        catalog, profile, loadout, enemy_id, area_id, cfg,
    )
}

fn build_encounter_summary_with_cfg(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    enemy_id: &str,
    area_id: Option<&str>,
    cfg: &CombatSimConfig,
) -> Option<CombatEncounterSummary> {
    build_snapshot_and_summary_with_cfg(catalog, profile, loadout, enemy_id, area_id, cfg)
        .map(|(_, s)| s)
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
    let damage_margin = |summary: &CombatEncounterSummary| {
        let limit = if summary.auto_eat_safe_max_hit > 0.0 {
            summary.auto_eat_safe_max_hit
        } else {
            summary.player_snapshot.max_hitpoints.saturating_sub(1) as f64
        };
        limit - summary.enemy_worst_case_hit as f64
    };
    let cand_margin = damage_margin(cand);
    let cur_margin = damage_margin(cur);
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

// Positive means a is preferred. The same comparison chooses the setup
// within a method, orders progressive batches and sorts the final report.
fn compare_rankings(
    a: &SkillRankingRow,
    b: &SkillRankingRow,
    objective: ObjectiveMetric,
) -> std::cmp::Ordering {
    let by_score = || a.rank_score.total_cmp(&b.rank_score);
    if objective != ObjectiveMetric::BestAfkSchedule {
        return by_score();
    }
    // A short combat screen has no scheduled supply or stall estimate.
    let scheduled =
        |r: &SkillRankingRow| r.afk_xp_per_day.is_some() || r.afk_net_gp_per_day.is_some();
    let safe = |r: &SkillRankingRow| !r.lethal_oneshot_warning && r.death_probability == 0.;
    scheduled(a)
        .cmp(&scheduled(b))
        .then_with(|| safe(a).cmp(&safe(b)))
        .then_with(|| b.death_probability.total_cmp(&a.death_probability))
        .then_with(|| b.lethal_oneshot_warning.cmp(&a.lethal_oneshot_warning))
        .then_with(|| b.afk_stall_warning.cmp(&a.afk_stall_warning))
        .then_with(by_score)
}

fn preview_sort_score(p: &AlternativePreview, objective: ObjectiveMetric) -> f64 {
    match objective {
        ObjectiveMetric::TrueNetGpPerHr => p.true_net_gp_per_hr,
        ObjectiveMetric::EffectiveTargetXpPerHr => p.effective_target_xp_per_hr,
        ObjectiveMetric::TotalXpPerHr => p.total_combined_xp_per_hr,
        ObjectiveMetric::FastestTime => -p.wall_clock_hours,
        ObjectiveMetric::BestAfkSchedule => {
            p.true_net_gp_per_hr + p.effective_target_xp_per_hr - p.death_probability * 1e9
        }
    }
}

fn enrich_roi_probe_from_recipe(
    catalog: &GameCatalog,
    probe_ctx: &mut ModifierContext,
    skill_id: &str,
    recipe_id: &str,
) {
    if probe_ctx.skill_id.is_none() {
        probe_ctx.skill_id = Some(skill_id.to_owned());
    }
    match skill_id {
        "MelvorBase:Hunting" => {
            probe_ctx.hunting_animal_id = Some(recipe_id.to_owned());
            probe_ctx.recipe_id = Some(recipe_id.to_owned());
        }
        "MelvorBase:Astrology" => {
            probe_ctx.recipe_id = Some(recipe_id.to_owned());
            probe_ctx.astrology_constellation_id = Some(recipe_id.to_owned());
        }
        "MelvorBase:Ranching" => {
            probe_ctx.recipe_id = Some(recipe_id.to_owned());
            probe_ctx.ranching_animal_id = Some(recipe_id.to_owned());
        }
        "MelvorBase:Thieving" => {
            probe_ctx.recipe_id = Some(recipe_id.to_owned());
            if let Some(tr) = catalog.thieving_recipes.get(recipe_id) {
                probe_ctx.category_id = Some(tr.category.clone());
                probe_ctx.location_id = Some(tr.category.clone());
                if let Some(rt) = &tr.recipe_type {
                    probe_ctx.recipe_type = Some(rt.clone());
                }
            }
        }
        _ => {
            probe_ctx.recipe_id = Some(recipe_id.to_owned());
        }
    }
}

#[derive(Clone, Copy)]
struct RoiRelevanceCtx<'a> {
    catalog: &'a GameCatalog,
    is_combat_root: bool,
    root_skill: Option<&'a str>,
    root_loadout: &'a SkillLoadout,
    probe_ctx: &'a ModifierContext,
    root_item_id: &'a str,
}

impl RoiRelevanceCtx<'_> {
    fn context_field<'v>(val: &'v serde_json::Value, key: &str) -> Option<&'v str> {
        val.get(key)
            .and_then(serde_json::Value::as_str)
            .or_else(|| {
                val.get("Data")
                    .and_then(|d| d.get(key))
                    .and_then(serde_json::Value::as_str)
            })
            .filter(|s| *s != "Placeholder:Placeholder")
    }

    fn context_entity(val: &serde_json::Value) -> Option<&str> {
        val.get("Component")
            .or_else(|| val.get("Data").and_then(|d| d.get("Component")))
            .and_then(|c| c.get("Entity"))
            .and_then(serde_json::Value::as_str)
            .filter(|s| *s != "Placeholder:Placeholder")
    }

    fn entity_matches_root(&self, entity: &str) -> bool {
        if self.is_combat_root {
            crate::stats::is_combat_skill(entity)
                || matches!(
                    entity,
                    "MelvorBase:Character"
                        | "MelvorBase:CombatStat"
                        | "MelvorBase:CombatLevel"
                        | "MelvorBase:SlayerCoins"
                )
        } else {
            self.root_skill == Some(entity) || entity == "MelvorBase:Character"
        }
    }

    fn item_matches_root(&self, item_id: &str) -> bool {
        if self.probe_ctx.item_id.as_deref() == Some(item_id)
            || (!self.root_item_id.is_empty() && self.root_item_id == item_id)
        {
            return true;
        }
        if self.root_loadout.equipment.values().any(|id| id == item_id)
            || self.root_loadout.toolbelt.values().any(|id| id == item_id)
            || self
                .root_loadout
                .food
                .as_ref()
                .is_some_and(|c| c.item_id == item_id)
            || self
                .root_loadout
                .potion
                .as_ref()
                .is_some_and(|c| c.item_id == item_id)
            || self
                .root_loadout
                .bait
                .as_ref()
                .is_some_and(|c| c.item_id == item_id)
            || self
                .root_loadout
                .trap
                .as_ref()
                .is_some_and(|c| c.item_id == item_id)
            || self
                .root_loadout
                .ammo
                .as_ref()
                .is_some_and(|c| c.item_id == item_id)
            || self
                .root_loadout
                .extra_consumables
                .values()
                .any(|c| c.item_id == item_id)
        {
            return true;
        }
        let Some(item) = self.catalog.items.get(item_id) else {
            return false;
        };
        if let Some(tb) = &item.capabilities.toolbelt {
            if self.catalog.toolbelt_slots.is_empty() {
                return true;
            }
            if self.catalog.toolbelt_slots.iter().any(|(sid, sd)| {
                (sid == &tb.fits_in_slot || sd.fits_type == tb.fits_in_slot)
                    && match sd.skill_id.as_deref() {
                        Some(sk) => {
                            if self.is_combat_root {
                                crate::stats::is_combat_skill(sk)
                            } else {
                                self.root_skill == Some(sk)
                            }
                        }
                        None => self.is_combat_root || self.root_skill.is_some(),
                    }
            }) {
                return true;
            }
        }
        if self.is_combat_root && item.capabilities.equipment.is_some() {
            return true;
        }
        if item.capabilities.food.is_some()
            && (self.is_combat_root
                || matches!(
                    self.root_skill,
                    Some("MelvorBase:Thieving" | "MelvorBase:Agility")
                ))
        {
            return true;
        }
        false
    }

    fn is_relevant(&self, bundle: &mi2_data::ModifierBundle) -> bool {
        if !bundle.combat_effect.is_empty() && self.is_combat_root {
            return true;
        }
        for g in &bundle.global {
            let relevant = match g.stat_group.as_str() {
                "GlobalFlatAutoEatThreshold"
                | "GlobalFlatAutoEatLimit"
                | "GlobalFlatAutoEatEfficiency" => {
                    self.is_combat_root
                        || matches!(
                            self.root_skill,
                            Some("MelvorBase:Thieving" | "MelvorBase:Agility")
                        )
                }
                "GlobalFlatActionInterval" | "GlobalPercentActionInterval" => {
                    !self.is_combat_root && self.root_skill.is_some()
                }
                "GlobalFlatXpGained" | "GlobalPercentXpGained" => {
                    self.is_combat_root || self.root_skill.is_some()
                }
                _ => true,
            };
            if relevant {
                return true;
            }
        }
        for m in &bundle.component {
            let local_entity = m.local_context.as_ref().and_then(Self::context_entity);
            let from_entity = m.from_context.as_ref().and_then(Self::context_entity);
            let item_ctx = m
                .local_context
                .as_ref()
                .and_then(|v| Self::context_field(v, "Item"))
                .or_else(|| {
                    m.from_context
                        .as_ref()
                        .and_then(|v| Self::context_field(v, "Item"))
                });
            let currency_ctx = m
                .local_context
                .as_ref()
                .and_then(|v| Self::context_field(v, "Currency"))
                .or_else(|| {
                    m.from_context
                        .as_ref()
                        .and_then(|v| Self::context_field(v, "Currency"))
                });

            let relevant = match m.stat.stats_type.as_str() {
                "MelvorBase:Character" => {
                    self.is_combat_root
                        || (matches!(
                            self.root_skill,
                            Some("MelvorBase:Thieving" | "MelvorBase:Agility")
                        ) && matches!(
                            m.stat.name.as_str(),
                            "FlatMaxHitpoints" | "PercentMaxHitpoints" | "PercentDamageTaken"
                        ))
                }
                "MelvorBase:CombatAction"
                | "MelvorBase:CombatAreas"
                | "MelvorBase:CombatEffect"
                | "MelvorBase:CombatLoot"
                | "MelvorBase:Target"
                | "MelvorBase:AmmoConsumption"
                | "MelvorBase:MagicSpell"
                | "MelvorBase:Prayer"
                | "MelvorBase:SlayerTasks" => {
                    self.is_combat_root
                        || (currency_ctx == Some("MelvorBase:SlayerCoins")
                            && self.probe_ctx.currency_id.as_deref()
                                == Some("MelvorBase:SlayerCoins"))
                }
                "MelvorBase:Equipment" => {
                    self.is_combat_root
                        || (currency_ctx == Some("MelvorBase:SlayerCoins")
                            && self.probe_ctx.currency_id.as_deref()
                                == Some("MelvorBase:SlayerCoins"))
                        || item_ctx.is_some_and(|iid| self.item_matches_root(iid))
                }
                "MelvorBase:CombatFood" => {
                    self.is_combat_root
                        || matches!(
                            self.root_skill,
                            Some("MelvorBase:Thieving" | "MelvorBase:Agility")
                        )
                }
                "MelvorBase:WoodcuttingAction" => self.root_skill == Some("MelvorBase:Woodcutting"),
                "MelvorBase:MiningAction" => self.root_skill == Some("MelvorBase:Mining"),
                "MelvorBase:FishingAction" | "MelvorBase:FishingBait" => {
                    self.root_skill == Some("MelvorBase:Fishing")
                }
                "MelvorBase:CookingAction" => self.root_skill == Some("MelvorBase:Cooking"),
                "MelvorBase:FiremakingAction" | "MelvorBase:FiremakingBonfire" => {
                    self.root_skill == Some("MelvorBase:Firemaking")
                }
                "MelvorBase:HerbloreAction" => self.root_skill == Some("MelvorBase:Herblore"),
                "MelvorBase:HuntingAction" => self.root_skill == Some("MelvorBase:Hunting"),
                "MelvorBase:ThievingAction" => self.root_skill == Some("MelvorBase:Thieving"),
                "MelvorBase:Agility" => self.root_skill == Some("MelvorBase:Agility"),
                "MelvorBase:AstrologyAction" | "MelvorBase:AstrologyBonusesEvent" => {
                    self.root_skill == Some("MelvorBase:Astrology")
                }
                "MelvorBase:FarmingAction"
                | "MelvorBase:GrainMill"
                | "MelvorBase:GrainMillInventory" => self.root_skill == Some("MelvorBase:Farming"),
                "MelvorBase:RanchingAction" => self.root_skill == Some("MelvorBase:Ranching"),
                "MelvorBase:ArtisanAction" => match local_entity.or(from_entity) {
                    Some(ent) => self.root_skill == Some(ent),
                    None => matches!(
                        self.root_skill,
                        Some(
                            "MelvorBase:Smithing"
                                | "MelvorBase:Fletching"
                                | "MelvorBase:Crafting"
                                | "MelvorBase:Runecrafting"
                                | "MelvorBase:Beastcrafting"
                        )
                    ),
                },
                "MelvorBase:Experience" => match local_entity.or(from_entity) {
                    Some(ent) => self.entity_matches_root(ent),
                    None => self.is_combat_root || self.root_skill.is_some(),
                },
                "MelvorBase:Toolbelt" => {
                    if let Some(ent) = local_entity.or(from_entity) {
                        self.entity_matches_root(ent)
                    } else if let Some(iid) = item_ctx {
                        self.item_matches_root(iid)
                    } else {
                        self.is_combat_root || self.root_skill.is_some()
                    }
                }
                "MelvorBase:ItemSale" => match item_ctx {
                    Some(iid) => self.item_matches_root(iid),
                    None => true,
                },
                "MelvorBase:ItemBurying" => {
                    self.is_combat_root || self.root_skill == Some("MelvorBase:Prayer")
                }
                "MelvorBase:BankInventory" | "MelvorBase:OfflineProgress" => false,
                _ => match local_entity.or(from_entity) {
                    Some(ent) => self.entity_matches_root(ent),
                    None => true,
                },
            };
            if relevant {
                return true;
            }
        }
        false
    }
}

fn format_compact_int(v: i64) -> String {
    let a = v.abs();
    let sign = if v < 0 { "-" } else { "" };
    if a >= 1_000_000 {
        format!("{sign}{:.2}M", a as f64 / 1_000_000.0)
    } else if a >= 1_000 {
        format!("{sign}{:.1}K", a as f64 / 1_000.0)
    } else {
        format!("{v}")
    }
}

fn format_compact_hours(hours: f64) -> String {
    if !hours.is_finite() || hours <= 0.0 {
        return "<1m".to_string();
    }
    let total_secs = (hours * 3600.0).round() as u64;
    if total_secs < 60 {
        format!("{total_secs}s")
    } else if total_secs < 3600 {
        format!("{}m", (total_secs as f64 / 60.0).round() as u64)
    } else {
        format!("{hours:.1}h")
    }
}

fn source_kind_activity_identity(
    catalog: &GameCatalog,
    kind: &SourceKind,
) -> Option<(String, String, String, String)> {
    match kind {
        SourceKind::Gathering {
            skill_id,
            recipe_id,
        } => {
            let (name, icon) = match skill_id.as_str() {
                "MelvorBase:Woodcutting" => catalog
                    .woodcutting_recipes
                    .get(recipe_id)
                    .map(|r| (r.display_name.clone(), r.icon.clone())),
                "MelvorBase:Mining" => catalog
                    .mining_recipes
                    .get(recipe_id)
                    .map(|r| (r.display_name.clone(), r.icon.clone())),
                "MelvorBase:Fishing" => catalog
                    .fishing_recipes
                    .get(recipe_id)
                    .map(|r| (r.display_name.clone(), r.icon.clone())),
                "MelvorBase:Hunting" => catalog
                    .hunting_animals
                    .get(recipe_id)
                    .map(|a| (a.display_name.clone(), a.icon.clone())),
                "MelvorBase:Thieving" => catalog
                    .thieving_recipes
                    .get(recipe_id)
                    .map(|r| (r.display_name.clone(), r.icon.clone())),
                "MelvorBase:Astrology" => catalog
                    .astrology_constellations
                    .get(recipe_id)
                    .or_else(|| {
                        let crate::skills::SkillActionTarget::Astrology { constellation_id } =
                            crate::chain::source_kind_to_skill_target(catalog, kind, None, None)?
                        else {
                            return None;
                        };
                        catalog.astrology_constellations.get(&constellation_id)
                    })
                    .map(|c| (c.display_name.clone(), c.icon.clone())),
                "MelvorBase:Agility" => catalog
                    .agility_courses
                    .get(recipe_id)
                    .map(|c| (c.display_name.clone(), c.icon.clone())),
                _ => None,
            }
            .unwrap_or_else(|| (recipe_id.clone(), String::new()));
            Some((skill_id.clone(), recipe_id.clone(), name, icon))
        }
        SourceKind::Recipe {
            skill_id,
            recipe_id,
        } => {
            let (name, icon) = catalog
                .artisan_recipes
                .get(recipe_id)
                .map(|r| (r.display_name.clone(), r.icon.clone()))
                .or_else(|| {
                    catalog
                        .cooking_recipes
                        .get(recipe_id)
                        .map(|r| (r.display_name.clone(), r.icon.clone()))
                })
                .or_else(|| {
                    catalog
                        .herblore_recipes
                        .get(recipe_id)
                        .map(|r| (r.display_name.clone(), r.icon.clone()))
                })
                .or_else(|| {
                    catalog
                        .firemaking_recipes
                        .get(recipe_id)
                        .map(|r| (r.display_name.clone(), r.icon.clone()))
                })
                .unwrap_or_else(|| (recipe_id.clone(), String::new()));
            Some((skill_id.clone(), recipe_id.clone(), name, icon))
        }
        SourceKind::Passive {
            skill_id,
            recipe_id,
        } => {
            let (name, icon) = catalog
                .farming_recipes
                .get(recipe_id)
                .map(|r| (r.display_name.clone(), r.icon.clone()))
                .or_else(|| {
                    catalog
                        .grain_mill_recipes
                        .get(recipe_id)
                        .map(|r| (r.display_name.clone(), r.icon.clone()))
                })
                .or_else(|| {
                    catalog
                        .ranching_animals
                        .get(recipe_id)
                        .map(|a| (a.display_name.clone(), a.icon.clone()))
                })
                .unwrap_or_else(|| (recipe_id.clone(), String::new()));
            Some((skill_id.clone(), recipe_id.clone(), name, icon))
        }
        SourceKind::CombatDrop { enemy_id, .. } => {
            let (name, icon) = catalog
                .enemies
                .get(enemy_id)
                .map(|e| (e.display_name.clone(), e.icon.clone()))
                .unwrap_or_else(|| (enemy_id.clone(), String::new()));
            Some((
                "MelvorBase:Combat".to_string(),
                enemy_id.clone(),
                name,
                icon,
            ))
        }
        SourceKind::DungeonReward { dungeon_id } => {
            let (name, icon) = catalog
                .dungeons
                .get(dungeon_id)
                .map(|d| (d.display_name.clone(), d.icon.clone()))
                .unwrap_or_else(|| (dungeon_id.clone(), String::new()));
            Some((
                "MelvorBase:Combat".to_string(),
                dungeon_id.clone(),
                name,
                icon,
            ))
        }
        SourceKind::AgilityReward { course_id, .. } => {
            let (name, icon) = catalog
                .agility_courses
                .get(course_id)
                .map(|c| (c.display_name.clone(), c.icon.clone()))
                .unwrap_or_else(|| (course_id.clone(), String::new()));
            Some((
                "MelvorBase:Agility".to_string(),
                course_id.clone(),
                name,
                icon,
            ))
        }
        _ => None,
    }
}

fn extract_chain_steps(
    catalog: &GameCatalog,
    root: &NodeReport,
    root_skill_id: &str,
    root_target_id: &str,
    root_display_name: &str,
    root_icon: &str,
) -> Vec<ChainStepSummary> {
    struct StepAccum {
        skill_id: String,
        target_id: String,
        display_name: String,
        icon: String,
        hours: f64,
        max_depth: usize,
    }

    fn walk(
        catalog: &GameCatalog,
        node: &NodeReport,
        depth: usize,
        root_meta: (&str, &str, &str, &str),
        acc: &mut BTreeMap<(String, String), StepAccum>,
    ) {
        let step_hours = node.active_hours.max(node.passive_wall_hours).max(0.0);
        if depth == 0 {
            let key = (root_meta.0.to_string(), root_meta.1.to_string());
            let entry = acc.entry(key).or_insert_with(|| StepAccum {
                skill_id: root_meta.0.to_string(),
                target_id: root_meta.1.to_string(),
                display_name: root_meta.2.to_string(),
                icon: root_meta.3.to_string(),
                hours: 0.0,
                max_depth: 0,
            });
            entry.hours += step_hours;
        } else if (step_hours > 1e-9 || node.actions_completed > 1e-9)
            && let Some((sid, tid, name, icon)) =
                source_kind_activity_identity(catalog, &node.source_kind)
        {
            let key = (sid.clone(), tid.clone());
            let entry = acc.entry(key).or_insert_with(|| StepAccum {
                skill_id: sid,
                target_id: tid,
                display_name: name,
                icon,
                hours: 0.0,
                max_depth: depth,
            });
            entry.hours += step_hours;
            entry.max_depth = entry.max_depth.max(depth);
        }
        for child in &node.children {
            walk(catalog, child, depth + 1, root_meta, acc);
        }
    }

    let mut acc: BTreeMap<(String, String), StepAccum> = BTreeMap::new();
    walk(
        catalog,
        root,
        0,
        (root_skill_id, root_target_id, root_display_name, root_icon),
        &mut acc,
    );

    let total_hours: f64 = acc.values().map(|s| s.hours).sum::<f64>().max(1e-9);
    let mut steps: Vec<ChainStepSummary> = acc
        .into_values()
        .map(|s| ChainStepSummary {
            skill_id: s.skill_id,
            target_id: s.target_id,
            display_name: s.display_name,
            icon: s.icon,
            time_share: (s.hours / total_hours).clamp(0.0, 1.0),
            depth: s.max_depth,
        })
        .collect();

    // Order raw gathering (deepest) -> intermediate -> final craft (depth 0)
    steps.sort_by(|a, b| {
        b.depth
            .cmp(&a.depth)
            .then_with(|| b.time_share.total_cmp(&a.time_share))
            .then_with(|| a.display_name.cmp(&b.display_name))
    });
    steps
}

/// Fast O(N) post-pass linking every raw or intermediate activity row `A` to all evaluated
/// downstream craft-up rows `B` whose resolved supply chain (`B.chain_steps`) actively uses `A`,
/// and annotating each row with its optimal stopping point (`is_best_stop` vs `best_stop_*`).
fn annotate_craft_up_chains(rows: &mut [SkillRankingRow]) {
    if rows.len() < 2 {
        return;
    }

    // Map upstream `(skill_id, target_id)` -> indices of downstream rows that actively use it
    let mut downstream_by_step: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    for (idx, row) in rows.iter().enumerate() {
        if row.chain_steps.len() <= 1 || row.rank_score <= -1e11 {
            continue;
        }
        for step in &row.chain_steps {
            if step.depth == 0 {
                continue;
            }
            if step.skill_id == row.skill_id && step.target_id == row.target_id {
                continue;
            }
            downstream_by_step
                .entry((step.skill_id.clone(), step.target_id.clone()))
                .or_default()
                .push(idx);
        }
    }

    // Snapshot lightweight metadata to build `CraftUpOption`s without aliasing borrows
    struct RowSnap {
        target: ChainTarget,
        calculator_settings: Option<RankingCalculatorSettings>,
        loadout_node_key: Option<String>,
        recommended_loadout: Option<SkillLoadout>,
        skill_id: String,
        target_id: String,
        display_name: String,
        icon: String,
        true_net_gp_per_hr: f64,
        effective_target_xp_per_hr: f64,
        is_endless: bool,
        sustainable_hours: Option<f64>,
        stock_warning: Option<String>,
        stock_estimate: Option<StockEstimate>,
        chain_steps: Vec<ChainStepSummary>,
        rank_score: f64,
    }
    let snaps: Vec<RowSnap> = rows
        .iter()
        .map(|r| RowSnap {
            target: r.target.clone(),
            calculator_settings: r.calculator_settings.clone(),
            loadout_node_key: r.loadout_node_key.clone(),
            recommended_loadout: r.recommended_loadout.clone(),
            skill_id: r.skill_id.clone(),
            target_id: r.target_id.clone(),
            display_name: r.display_name.clone(),
            icon: r.icon.clone(),
            true_net_gp_per_hr: r.true_net_gp_per_hr,
            effective_target_xp_per_hr: r.effective_target_xp_per_hr,
            is_endless: r.is_endless,
            sustainable_hours: r.sustainable_hours,
            stock_warning: r.stock_warning.clone(),
            stock_estimate: r.stock_estimate.clone(),
            chain_steps: r.chain_steps.clone(),
            rank_score: r.rank_score,
        })
        .collect();

    // Track which downstream craft-up rows actually beat at least one upstream step on GP/hr
    let mut best_gp_craft_up_indices: BTreeSet<usize> = BTreeSet::new();

    for (idx, row) in rows.iter_mut().enumerate() {
        let key = (row.skill_id.clone(), row.target_id.clone());
        let Some(down_indices) = downstream_by_step.get(&key) else {
            row.is_best_stop = false;
            continue;
        };

        let mut unique_down: Vec<usize> = down_indices.clone();
        unique_down.sort_unstable();
        unique_down.dedup();
        unique_down.retain(|&di| di != idx);
        if unique_down.is_empty() {
            continue;
        }

        // Best-stop craft-up comparison is strictly about True Net GP/hr (never cross-skill XP).
        unique_down.sort_by(|&a, &b| {
            snaps[b]
                .true_net_gp_per_hr
                .total_cmp(&snaps[a].true_net_gp_per_hr)
                .then_with(|| snaps[b].rank_score.total_cmp(&snaps[a].rank_score))
                .then_with(|| snaps[a].display_name.cmp(&snaps[b].display_name))
        });

        let best_down_idx = unique_down[0];
        let best_down = &snaps[best_down_idx];
        let downstream_beats_here = best_down.true_net_gp_per_hr > row.true_net_gp_per_hr + 0.5;

        if downstream_beats_here {
            row.is_best_stop = false;
            row.best_stop_label = Some(best_down.display_name.clone());
            row.best_stop_delta_gp_per_hr =
                Some(best_down.true_net_gp_per_hr - row.true_net_gp_per_hr);
            row.best_stop_target = Some(best_down.target.clone());
            best_gp_craft_up_indices.insert(best_down_idx);
        } else {
            row.is_best_stop = true;
            row.best_stop_label = None;
            row.best_stop_delta_gp_per_hr = None;
            row.best_stop_target = None;
        }

        row.craft_up_options = unique_down
            .into_iter()
            .take(8)
            .enumerate()
            .map(|(rank_i, di)| {
                let s = &snaps[di];
                CraftUpOption {
                    target: s.target.clone(),
                    calculator_settings: s.calculator_settings.clone(),
                    loadout_node_key: s.loadout_node_key.clone(),
                    recommended_loadout: s.recommended_loadout.clone(),
                    skill_id: s.skill_id.clone(),
                    target_id: s.target_id.clone(),
                    display_name: s.display_name.clone(),
                    icon: s.icon.clone(),
                    true_net_gp_per_hr: s.true_net_gp_per_hr,
                    effective_target_xp_per_hr: s.effective_target_xp_per_hr,
                    delta_gp_per_hr: s.true_net_gp_per_hr - row.true_net_gp_per_hr,
                    is_endless: s.is_endless,
                    sustainable_hours: s.sustainable_hours,
                    stock_warning: s.stock_warning.clone(),
                    stock_estimate: s.stock_estimate.clone(),
                    chain_steps: s.chain_steps.clone(),
                    is_best_stop: downstream_beats_here && rank_i == 0,
                }
            })
            .collect();
    }

    // Mark terminal craft-up rows as `★ Best Stop` ONLY if they actually beat an upstream step on GP/hr
    for winning_idx in best_gp_craft_up_indices {
        if let Some(row) = rows.get_mut(winning_idx)
            && row.best_stop_label.is_none()
        {
            row.is_best_stop = true;
        }
    }
}

fn detect_combat_style_label(catalog: &GameCatalog, loadout: &SkillLoadout) -> &'static str {
    let style_for_stance = |stance_id: &str| -> Option<&'static str> {
        let stance = catalog.attack_stances.get(stance_id)?;
        match stance.combat_style.as_str() {
            "MelvorBase:Magic" => Some("Magic"),
            "MelvorBase:Ranged" => Some("Ranged"),
            "MelvorBase:Melee" => Some("Melee"),
            _ => None,
        }
    };
    let Some(wp) = loadout
        .equipment
        .get("MelvorBase:Weapon")
        .and_then(|wid| catalog.items.get(wid))
        .and_then(|it| it.capabilities.weapon.as_ref())
    else {
        return "Melee";
    };
    if let Some(wt) = catalog.weapon_types.get(&wp.weapon_type)
        && !wt.stances.is_empty()
    {
        let effective_stance = loadout
            .attack_stance
            .as_deref()
            .filter(|s| wt.stances.iter().any(|allowed| allowed == s))
            .or_else(|| wt.stances.first().map(String::as_str));
        if let Some(label) = effective_stance.and_then(style_for_stance) {
            return label;
        }
    }
    if let Some(stance_id) = loadout.attack_stance.as_deref()
        && let Some(label) = style_for_stance(stance_id)
    {
        return label;
    }
    let wt = wp.weapon_type.to_ascii_lowercase();
    if wt.contains("staff") || wt.contains("wand") || wt.contains("magic") || wt.contains("tome") {
        return "Magic";
    }
    if wt.contains("bow")
        || wt.contains("ranged")
        || wt.contains("throw")
        || wt.contains("javelin")
        || wt.contains("dart")
        || wt.contains("knife")
    {
        return "Ranged";
    }
    "Melee"
}

fn analytical_enemy_preset_score(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    enemy_id: &str,
    area_id: Option<&str>,
    cfg: &CombatSimConfig,
) -> (bool, f64) {
    let Some((snap, sum)) =
        build_snapshot_and_summary_with_cfg(catalog, profile, loadout, enemy_id, area_id, cfg)
    else {
        return (true, f64::NEG_INFINITY);
    };
    if sum.lethal_oneshot_warning {
        return (true, f64::NEG_INFINITY);
    }
    let shared = &snap.shared;
    if (shared.player_required_ammo_type.is_some() && shared.player_ammo_item_id.is_none())
        || (shared.player_uses_spells
            && (shared.player_spell_id.is_none()
                || (loadout.rune_depletion_mode == DepletionMode::Deplete
                    && shared.player_spell_rune_costs.iter().any(|rc| {
                        profile.owned_pool.consumable_quantity(&rc.item_id)
                            < rc.quantity.max(1) as u64
                    }))))
    {
        return (false, 0.0);
    }
    let est = crate::combat::analytical_encounter_estimate(&sum);
    (false, est.effective_dps)
}

fn analytical_dungeon_preset_score(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    dungeon_id: &str,
    cfg: &CombatSimConfig,
) -> (bool, f64) {
    let Some(d) = catalog.dungeons.get(dungeon_id) else {
        return (true, f64::NEG_INFINITY);
    };
    let mut dps_sum = 0.0;
    let mut wave_count = 0usize;
    let mut zero_dps = false;
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for wave in &d.waves {
        for we in &wave.enemies {
            if !seen.insert(we.enemy_id.as_str()) {
                continue;
            }
            let (is_lethal, dps) = analytical_enemy_preset_score(
                catalog,
                profile,
                loadout,
                &we.enemy_id,
                Some(dungeon_id),
                cfg,
            );
            if is_lethal {
                return (true, f64::NEG_INFINITY);
            }
            if dps <= 0.0 {
                zero_dps = true;
            } else {
                dps_sum += dps;
            }
            wave_count += 1;
        }
    }
    if wave_count == 0 {
        (true, f64::NEG_INFINITY)
    } else if zero_dps {
        (false, 0.0)
    } else {
        (false, dps_sum / wave_count as f64)
    }
}

fn exact_drop_pool_ev_gp(
    catalog: &GameCatalog,
    pool: &mi2_data::DropPool,
    kept_items: &BTreeSet<String>,
    loot_mults: (f64, f64, f64),
) -> f64 {
    let (item_mult, buriable_mult, curr_mult) = loot_mults;
    let mut ev = 0.0;
    for c in &pool.fixed_currencies {
        if is_gp_currency(&c.currency_id) {
            ev += 0.5 * (c.min_quantity.max(0) + c.max_quantity.max(0)) as f64 * curr_mult;
        }
    }
    for fi in &pool.fixed_items {
        if kept_items.contains(&fi.item_id) {
            continue;
        }
        let mult = if catalog
            .items
            .get(&fi.item_id)
            .is_some_and(|i| i.capabilities.bury.is_some())
        {
            item_mult * buriable_mult
        } else {
            item_mult
        };
        let avg_qty = 0.5 * (fi.min_quantity.max(0) + fi.max_quantity.max(0)) as f64;
        ev += avg_qty * mult * item_drop_value_gp(catalog, &fi.item_id).0;
    }
    for dt in &pool.item_tables {
        let chance = dt.chance.clamp(0.0, 1.0);
        if chance <= 0.0 {
            continue;
        }
        let total_w: f64 = dt.table.iter().map(|r| r.weight.max(0.0)).sum();
        if total_w <= 0.0 {
            continue;
        }
        for row in &dt.table {
            if row.weight <= 0.0 || kept_items.contains(&row.item_id) {
                continue;
            }
            let mult = if catalog
                .items
                .get(&row.item_id)
                .is_some_and(|i| i.capabilities.bury.is_some())
            {
                item_mult * buriable_mult
            } else {
                item_mult
            };
            let avg_qty = 0.5 * (row.min_quantity.max(0) + row.max_quantity.max(0)) as f64;
            ev += chance
                * (row.weight / total_w)
                * avg_qty
                * mult
                * item_drop_value_gp(catalog, &row.item_id).0;
        }
    }
    ev
}

fn exact_combat_target_loot_ev_gp(
    catalog: &GameCatalog,
    target: &CombatTarget,
    kept_items: &BTreeSet<String>,
    loot_mults: (f64, f64, f64),
) -> f64 {
    match target {
        CombatTarget::Enemy(eid) | CombatTarget::EnemyInArea { enemy_id: eid, .. } => {
            catalog.enemies.get(eid).map_or(0.0, |e| {
                exact_drop_pool_ev_gp(catalog, &e.drops, kept_items, loot_mults)
            })
        }
        CombatTarget::Dungeon(did) => catalog.dungeons.get(did).map_or(0.0, |d| {
            exact_drop_pool_ev_gp(catalog, &d.rewards, kept_items, loot_mults)
        }),
        CombatTarget::SlayerMaster(_) => 0.0,
    }
}

/// Selects the union of Top 15 GP/hr, Top 15 XP/hr, and Top 5 KPH non-lethal Combat contenders
/// (capped at `max_total`, default 20) for Stage-2 full per-mob gear optimization + 96h Dynamic MC.
fn select_top_combat_contenders(rows: &[SkillRankingRow], max_total: usize) -> Vec<usize> {
    let valid: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| !r.lethal_oneshot_warning && r.death_probability < 0.999)
        .map(|(i, _)| i)
        .collect();
    if valid.len() <= max_total {
        return valid;
    }

    let mut chosen: BTreeSet<usize> = BTreeSet::new();

    let mut by_gp = valid.clone();
    by_gp.sort_by(|&a, &b| {
        rows[b]
            .true_net_gp_per_hr
            .total_cmp(&rows[a].true_net_gp_per_hr)
    });
    for &i in by_gp.iter().take(15) {
        chosen.insert(i);
    }

    let mut by_xp = valid.clone();
    by_xp.sort_by(|&a, &b| {
        rows[b]
            .effective_target_xp_per_hr
            .total_cmp(&rows[a].effective_target_xp_per_hr)
    });
    for &i in by_xp.iter().take(15) {
        chosen.insert(i);
    }

    let mut by_kph = valid;
    by_kph.sort_by(|&a, &b| {
        rows[b]
            .kills_per_hr
            .unwrap_or(0.0)
            .total_cmp(&rows[a].kills_per_hr.unwrap_or(0.0))
    });
    for &i in by_kph.iter().take(5) {
        chosen.insert(i);
    }

    let mut out: Vec<usize> = chosen.into_iter().collect();
    out.sort_by(|&a, &b| rows[b].rank_score.total_cmp(&rows[a].rank_score));
    out.truncate(max_total);
    out
}

fn screened_slayer_gp(
    trial: crate::combat::SlayerTaskOutcome,
    kept: &BTreeSet<String>,
    food: Option<&str>,
    ammo: Option<&str>,
    drop_value: impl Fn(&str) -> f64,
    cost_value: impl Fn(&str) -> f64,
) -> (f64, f64) {
    let r = trial.into_inventory();
    let mut gross = 0.0;
    for (id, &qty) in &r.items_looted {
        if !kept.contains(id) {
            gross += qty as f64 * drop_value(id);
        }
    }
    for (id, &qty) in &r.currency_looted {
        if is_gp_currency(id) {
            gross += qty as f64;
        }
    }
    let costs = r
        .charges(food, ammo)
        .into_iter()
        .map(|(id, qty)| qty as f64 * cost_value(&id))
        .sum();
    (gross, costs)
}

#[cfg(test)]
mod slayer_screen_tests {
    use super::screened_slayer_gp;
    use crate::combat::SlayerTaskOutcome;

    #[test]
    fn prices_actual_supplies_and_only_external_food_when_kept() {
        let trial = SlayerTaskOutcome {
            items_looted: [("food".into(), 3), ("loot".into(), 4)].into(),
            food_from_loot: [("food".into(), 2)].into(),
            food_consumed: 3,
            food_consumed_by_item: [("food".into(), 3)].into(),
            ammo_consumed: 4,
            ammo_consumed_by_item: [("arrow".into(), 4)].into(),
            runes_consumed: [("rune".into(), 5)].into(),
            consumables_consumed: [("potion".into(), 6)].into(),
            ..Default::default()
        };
        let kept = ["food".into()].into();
        let price = |id: &str| if id == "other" { 100.0 } else { 1.0 };
        let gp = screened_slayer_gp(trial, &kept, Some("other"), Some("other"), price, price);
        assert_eq!(gp, (4.0, 16.0));
    }

    #[test]
    fn falls_back_to_equipped_supplies_without_item_breakdown() {
        let trial = SlayerTaskOutcome {
            food_consumed: 2,
            ammo_consumed: 3,
            ..Default::default()
        };
        let price = |id: &str| if id == "f" { 5.0 } else { 2.0 };
        let gp = screened_slayer_gp(
            trial,
            &Default::default(),
            Some("f"),
            Some("a"),
            price,
            price,
        );
        assert_eq!(gp, (0.0, 16.0));
    }

    #[test]
    fn detect_combat_style_label_treats_unarmed_as_melee_despite_stale_stance() {
        use super::detect_combat_style_label;
        use mi2_data::profile::SkillLoadout;
        use mi2_data::{AttackStance, GameCatalog};

        let mut catalog = GameCatalog::default();
        catalog.attack_stances.insert(
            "MelvorBase:Rapid".into(),
            AttackStance {
                id: "MelvorBase:Rapid".into(),
                display_name: "Rapid".into(),
                icon: String::new(),
                combat_style: "MelvorBase:Ranged".into(),
                accuracy_stat: "MelvorBase:RangedAccuracy".into(),
                evasion_stat: "MelvorBase:RangedEvasion".into(),
                experience_gain: vec![],
                bonuses: None,
            },
        );
        let loadout = SkillLoadout {
            attack_stance: Some("MelvorBase:Rapid".into()),
            ..Default::default()
        };
        assert_eq!(detect_combat_style_label(&catalog, &loadout), "Melee");
    }

    #[test]
    fn dungeon_loot_ev_excludes_wave_drops_and_applies_doubling() {
        use super::*;
        let mut catalog = GameCatalog::default();
        catalog.items.insert(
            "i:Drop".into(),
            mi2_data::Item {
                id: "i:Drop".into(),
                display_name: "Drop".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GP".into(),
                    quantity: 100,
                },
                capabilities: Default::default(),
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        catalog.enemies.insert(
            "e:Wave".into(),
            mi2_data::Enemy {
                id: "e:Wave".into(),
                display_name: "Wave".into(),
                icon: String::new(),
                levels: BTreeMap::new(),
                stats: Default::default(),
                damage_type: None,
                element: None,
                stances: vec![],
                drops: mi2_data::DropPool {
                    fixed_items: vec![mi2_data::ItemRange {
                        item_id: "i:Drop".into(),
                        min_quantity: 50,
                        max_quantity: 50,
                    }],
                    ..Default::default()
                },
                attacks: vec![],
                passives: vec![],
                requirements: vec![],
                display_requirements: vec![],
                ignore_completion: false,
            },
        );
        catalog.dungeons.insert(
            "d:Test".into(),
            mi2_data::Dungeon {
                id: "d:Test".into(),
                display_name: "Test".into(),
                icon: String::new(),
                category: String::new(),
                difficulty: None,
                darkness: 0,
                waves: vec![mi2_data::DungeonWave {
                    enemies: vec![mi2_data::DungeonWaveEnemy {
                        enemy_id: "e:Wave".into(),
                        weight: 1.0,
                    }],
                    count: 3,
                }],
                rewards: mi2_data::DropPool {
                    fixed_items: vec![mi2_data::ItemRange {
                        item_id: "i:Drop".into(),
                        min_quantity: 1,
                        max_quantity: 1,
                    }],
                    ..Default::default()
                },
                passives: vec![],
                effect: None,
                unlock_requirements: vec![],
                display_requirements: vec![],
            },
        );
        let ev = exact_combat_target_loot_ev_gp(
            &catalog,
            &CombatTarget::Dungeon("d:Test".into()),
            &BTreeSet::new(),
            (1.5, 1.0, 1.0),
        );
        assert!((ev - 150.0).abs() < 1e-9, "got {ev}");
    }

    #[test]
    fn shared_dag_sustainability_sums_shared_bank_draws() {
        use super::*;
        let catalog = GameCatalog::default();
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_bank_quantity("i:Coal", 100);
        let child_draw = |key: &str| NodeReport {
            node_path_key: key.into(),
            item_id: "i:Coal".into(),
            source_kind: SourceKind::UseBankStock,
            qty_demanded: 50.0,
            qty_from_bank: 50.0,
            ..Default::default()
        };
        let rep = ChainSimulationReport {
            denominator_hours: 1.0,
            output_quantity: 1.0,
            root: NodeReport {
                node_path_key: "root".into(),
                actions_completed: 1.0,
                children: vec![child_draw("a"), child_draw("b")],
                ..Default::default()
            },
            ..Default::default()
        };
        let sus = analyze_chain_sustainability(&catalog, &profile, &rep, None, true, true, false);
        assert_eq!(sus.sustainable_hours, Some(1.0));
    }

    #[test]
    fn analyze_chain_sustainability_blocks_zero_stock_deplete_and_ignores_blocked_slayer_override()
    {
        use super::*;
        use mi2_data::CombatArea;
        use mi2_data::SlayerMaster;

        let mk_enemy = |id: &str| mi2_data::Enemy {
            id: id.into(),
            display_name: id.into(),
            icon: String::new(),
            levels: BTreeMap::new(),
            stats: mi2_data::CombatStatsBlock::default(),
            damage_type: None,
            element: None,
            stances: vec![],
            drops: mi2_data::DropPool::default(),
            attacks: vec![],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        };
        let mut catalog = GameCatalog::default();
        catalog.combat_areas.insert(
            "a:Area".into(),
            CombatArea {
                id: "a:Area".into(),
                display_name: "Area".into(),
                icon: String::new(),
                category: String::new(),
                difficulty: None,
                darkness: 0,
                enemies: vec!["e:Blocked".into(), "e:Active".into()],
                passives: vec![],
                effect: None,
                rewards: None,
                unlock_requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.slayer_masters.insert(
            "m:Master".into(),
            SlayerMaster {
                id: "m:Master".into(),
                display_name: "Master".into(),
                icon: String::new(),
                areas: vec!["a:Area".into()],
                unlock_requirements: vec![],
                base_task_length: 10,
                reroll_cost: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:SlayerCoins".into(),
                    quantity: 0,
                },
                block_slots: vec![],
                block_cost: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:SlayerCoins".into(),
                    quantity: 0,
                },
                reward_currency: "MelvorBase:SlayerCoins".into(),
            },
        );
        catalog
            .enemies
            .insert("e:Blocked".into(), mk_enemy("e:Blocked"));
        catalog
            .enemies
            .insert("e:Active".into(), mk_enemy("e:Active"));

        let mut profile = PlayerProfile::default();
        profile
            .slayer_preferences
            .masters
            .entry("m:Master".into())
            .or_default()
            .blocked_enemies
            .insert("e:Blocked".into());
        profile.slayer_preferences.enemy_loadouts.insert(
            "e:Blocked".into(),
            SkillLoadout {
                potion: Some(mi2_data::profile::ConsumableSlotConfig {
                    item_id: "i:Pot".into(),
                    depletion_mode: DepletionMode::Deplete,
                    quantity_override: Some(100),
                    enabled: true,
                }),
                ..Default::default()
            },
        );

        // 1. Zero-stock Deplete consumable must block under both allow_bank_consumables = false and true (kills M3).
        let zero_rep = ChainSimulationReport {
            denominator_hours: 1.0,
            output_quantity: 1.0,
            root: NodeReport {
                node_path_key: "root".into(),
                actions_completed: 1.0,
                consumables: vec![crate::chain::ConsumableUsageSummary {
                    item_id: "i:Pot".into(),
                    display_name: "Pot".into(),
                    depletion_mode: DepletionMode::Deplete,
                    starting_stock: 0,
                    total_consumed: 5.0,
                    burn_rate_per_hr: 5.0,
                    stock_runtime_hours: None,
                    depleted_mid_run: true,
                    gp_cost: 0.0,
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        for allow_bank in [false, true] {
            let sus = analyze_chain_sustainability(
                &catalog, &profile, &zero_rep, None, true, allow_bank, false,
            );
            assert!(
                sus.unobtainable && !sus.is_endless && sus.sustainable_hours == Some(0.0),
                "allow_bank={allow_bank}: unobtainable={} is_endless={} sustainable_hours={:?}",
                sus.unobtainable,
                sus.is_endless,
                sus.sustainable_hours
            );
        }

        // 2. Blocked enemy quantity_override must NOT suppress shared_bank_draws pooling across sibling draws.
        let shared_rep = ChainSimulationReport {
            denominator_hours: 1.0,
            output_quantity: 1.0,
            root: NodeReport {
                node_path_key: "root".into(),
                source_kind: SourceKind::SlayerMaster {
                    master_id: "m:Master".into(),
                },
                actions_completed: 1.0,
                consumables: vec![crate::chain::ConsumableUsageSummary {
                    item_id: "i:Pot".into(),
                    display_name: "Pot".into(),
                    depletion_mode: DepletionMode::Deplete,
                    starting_stock: 100,
                    total_consumed: 60.0,
                    burn_rate_per_hr: 60.0,
                    stock_runtime_hours: None,
                    depleted_mid_run: false,
                    gp_cost: 0.0,
                }],
                children: vec![NodeReport {
                    node_path_key: "child".into(),
                    item_id: "i:Pot".into(),
                    source_kind: SourceKind::UseBankStock,
                    qty_demanded: 40.0,
                    qty_from_bank: 40.0,
                    ..Default::default()
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        profile.owned_pool.set_bank_quantity("i:Pot", 100);
        let sus_shared =
            analyze_chain_sustainability(&catalog, &profile, &shared_rep, None, true, true, false);
        assert_eq!(
            sus_shared.sustainable_hours,
            Some(1.0),
            "Blocked enemy override must not break shared_bank_draws pooling (60 + 40 = 100 -> 1.0h): unobtainable={} is_endless={} sustainable_hours={:?}",
            sus_shared.unobtainable,
            sus_shared.is_endless,
            sus_shared.sustainable_hours
        );

        // 3. Locked block slot: preview_locked=false ignores the block (e:Blocked remains in pool with
        // override 100/60h), while preview_locked=true honors it (pools 60+40=100 -> 1.0h).
        profile.set_skill_level("MelvorBase:Slayer", 1);
        catalog
            .slayer_masters
            .get_mut("m:Master")
            .unwrap()
            .block_slots
            .push(mi2_data::SlayerBlockSlot {
                id: "slot:1".into(),
                unlock_requirements: vec![mi2_data::requirements::Requirement {
                    kind: mi2_data::requirements::RequirementKind::Level {
                        skill_id: "MelvorBase:Slayer".into(),
                        level: 50,
                    },
                    is_or: false,
                }],
            });
        let sus_locked_block_off =
            analyze_chain_sustainability(&catalog, &profile, &shared_rep, None, true, true, false);
        let expected_override = 100.0 / 60.0;
        assert!(
            sus_locked_block_off
                .sustainable_hours
                .is_some_and(|h| (h - expected_override).abs() < 1e-9),
            "preview_locked=false must keep e:Blocked in pool when block slot is locked (expected {expected_override}, got {:?})",
            sus_locked_block_off.sustainable_hours
        );
        let sus_locked_block_on =
            analyze_chain_sustainability(&catalog, &profile, &shared_rep, None, true, true, true);
        assert_eq!(
            sus_locked_block_on.sustainable_hours,
            Some(1.0),
            "preview_locked=true must unlock the block slot so e:Blocked is excluded and pooling applies (60 + 40 = 100 -> 1.0h), got {:?}",
            sus_locked_block_on.sustainable_hours
        );

        // 4. Passive incidental consumables (e.g. Ranching enclosure repair logs) must not block
        // OR invert into Bank-Limited runs at either 0 or >0 stock (while staying non-endless);
        // explicit Deplete loadout consumables on Passive nodes MUST still block.
        let passive_incidental_rep = |starting_stock: u64| ChainSimulationReport {
            denominator_hours: 1.0,
            output_quantity: 10.0,
            root: NodeReport {
                node_path_key: "root".into(),
                source_kind: SourceKind::Passive {
                    skill_id: "MelvorBase:Ranching".into(),
                    recipe_id: "MelvorBase:Cow".into(),
                },
                actions_completed: 5.0,
                loadout_used: Some(SkillLoadout::default()),
                consumables: vec![crate::chain::ConsumableUsageSummary {
                    item_id: "MelvorBase:NormalLog".into(),
                    display_name: "Normal Log".into(),
                    depletion_mode: DepletionMode::Deplete,
                    starting_stock,
                    total_consumed: 5.5,
                    burn_rate_per_hr: 5.5,
                    stock_runtime_hours: Some(starting_stock as f64 / 5.5),
                    depleted_mid_run: false,
                    gp_cost: 16.5,
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        let passive_potion_rep = ChainSimulationReport {
            denominator_hours: 1.0,
            output_quantity: 10.0,
            root: NodeReport {
                node_path_key: "root".into(),
                source_kind: SourceKind::Passive {
                    skill_id: "MelvorBase:Ranching".into(),
                    recipe_id: "MelvorBase:Cow".into(),
                },
                actions_completed: 5.0,
                loadout_used: Some(SkillLoadout {
                    potion: Some(mi2_data::profile::ConsumableSlotConfig {
                        item_id: "i:FarmPot".into(),
                        depletion_mode: DepletionMode::Deplete,
                        quantity_override: None,
                        enabled: true,
                    }),
                    ..Default::default()
                }),
                consumables: vec![crate::chain::ConsumableUsageSummary {
                    item_id: "i:FarmPot".into(),
                    display_name: "Farm Pot".into(),
                    depletion_mode: DepletionMode::Deplete,
                    starting_stock: 0,
                    total_consumed: 5.0,
                    burn_rate_per_hr: 5.0,
                    stock_runtime_hours: Some(0.0),
                    depleted_mid_run: true,
                    gp_cost: 0.0,
                }],
                ..Default::default()
            },
            ..Default::default()
        };
        for allow_bank in [false, true] {
            for log_stock in [0_u64, 1_u64] {
                if log_stock > 0 {
                    profile
                        .owned_pool
                        .set_bank_quantity("MelvorBase:NormalLog", log_stock);
                } else {
                    profile
                        .owned_pool
                        .bank_quantities
                        .remove("MelvorBase:NormalLog");
                }
                let sus_inc = analyze_chain_sustainability(
                    &catalog,
                    &profile,
                    &passive_incidental_rep(log_stock),
                    None,
                    allow_bank,
                    allow_bank,
                    false,
                );
                assert!(
                    !sus_inc.unobtainable
                        && !sus_inc.is_endless
                        && !sus_inc.uses_bank_stock
                        && sus_inc.sustainable_hours.is_none(),
                    "allow_bank={allow_bank} log_stock={log_stock}: passive incidental repair log must stay unblocked, non-endless, and non-bank-limited: unobtainable={} is_endless={} uses_bank_stock={} hours={:?}",
                    sus_inc.unobtainable,
                    sus_inc.is_endless,
                    sus_inc.uses_bank_stock,
                    sus_inc.sustainable_hours
                );
            }
            let sus_pot = analyze_chain_sustainability(
                &catalog,
                &profile,
                &passive_potion_rep,
                None,
                allow_bank,
                allow_bank,
                false,
            );
            assert!(
                sus_pot.unobtainable
                    && !sus_pot.is_endless
                    && sus_pot.sustainable_hours == Some(0.0),
                "allow_bank={allow_bank}: explicit Deplete potion on Passive node with 0 stock must still block: unobtainable={} is_endless={} hours={:?}",
                sus_pot.unobtainable,
                sus_pot.is_endless,
                sus_pot.sustainable_hours
            );
        }
    }
}

#[cfg(test)]
mod food_budget_tests {
    use super::food_budget_index;

    #[test]
    fn food_reserve_covers_sampling_error_in_the_tail() {
        assert_eq!(food_budget_index(32), 31);
        assert_eq!(food_budget_index(59), 58);
        assert_eq!(food_budget_index(100), 98);
        assert_eq!(food_budget_index(250), 243);
        assert_eq!(food_budget_index(256), 249);
        for n in 20..=256 {
            let rank = food_budget_index(n) + 1;
            assert!(100 * rank >= 95 * n && rank <= n);
        }
    }
}

#[cfg(test)]
mod roi_relevance_tests {
    use super::RoiRelevanceCtx;
    use crate::stats::ModifierContext;
    use mi2_data::profile::SkillLoadout;
    use mi2_data::{ComponentModifier, GameCatalog, ModifierBundle, StatKey};
    use serde_json::json;

    #[test]
    fn roi_relevance_retains_non_combat_item_scoped_equipment_modifier() {
        let catalog = GameCatalog::default();
        let mut root_loadout = SkillLoadout::default();
        root_loadout
            .equipment
            .insert("MelvorBase:Offhand".into(), "test:WcLantern".into());
        let probe_ctx = ModifierContext::for_skill("MelvorBase:Woodcutting");
        let roi_ctx = RoiRelevanceCtx {
            catalog: &catalog,
            is_combat_root: false,
            root_skill: Some("MelvorBase:Woodcutting"),
            root_item_id: "test:OakLog",
            root_loadout: &root_loadout,
            probe_ctx: &probe_ctx,
        };
        let make_bundle = |item_id: &str| ModifierBundle {
            global: Vec::new(),
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:Equipment".into(),
                    name: "PreservationChance".into(),
                },
                value: 0.5,
                local_context: Some(json!({ "Item": item_id })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            combat_effect: Vec::new(),
        };

        assert!(
            roi_ctx.is_relevant(&make_bundle("test:WcLantern")),
            "item-scoped MelvorBase:Equipment PreservationChance for equipped Offhand item must be retained on non-combat root"
        );
        assert!(
            !roi_ctx.is_relevant(&make_bundle("test:OtherItem")),
            "item-scoped MelvorBase:Equipment PreservationChance for unrelated unequipped item must be pruned on non-combat root"
        );
    }
}
