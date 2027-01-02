use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use mi2_data::acquisition::{CandidateSource, SourceKind};
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout,
    TimeWeatherConfig, currency_balance_key,
};
use mi2_data::requirements::{
    Requirement, RequirementKind, RequirementStatus, append_condition_group,
    evaluate_requirements_with_lookup,
};
use mi2_data::{ArtisanRecipe, ComponentRef, CostBundle, CurrencyQty, GameCatalog, ItemQty};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde::{Deserialize, Serialize};

use crate::combat::{
    CombatSimConfig, CombatStopCondition, CombatTarget, MicroBracketCache, SlayerStopCondition,
    simulate_combat_trial_with_config, simulate_slayer_master_trial_with_config,
};
use crate::mastery::compute_analytical_skill_rates;
use crate::passive::{
    PassiveDemand, PassiveSlotRef, PassiveTarget, PassiveTrialOutcome, SlotPartitionPlan,
    partition_passive_slots, partition_supply_slots, simulate_passive_trial,
};
use crate::schedule::AfkScheduleReport;
use crate::skills::artisan::{astral_offering_chance, category_allowed, reward_recipe_level};
use crate::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, simulate_skill_trial,
    standard_xp_for_level,
};
use crate::stats::{
    AggregatedStats, ModifierContext, aggregate_stats, combine_group_a, combine_group_c,
    populate_profile_bonus_events,
};

pub(crate) mod access;
mod choices;
mod contexts;
mod marginal;
mod openables;
pub(crate) use openables::open_from_stock;
mod order;
pub(crate) use order::{HuntSamples, OrderProbe};
pub(crate) mod probes;
mod root_access;
pub(crate) mod sales;
pub(crate) mod slots;
mod stock;
pub(crate) use stock::{
    competing_orders, estimate_bank_craft_limit, quantity_mix_candidate, with_stock_supplements,
};
mod treats;

const DEFAULT_STAGE1_TRIALS: usize = 150;
pub(crate) const QUOTE_LIMIT: u64 = 500;
const RATE_TRIAL_HOURS: f64 = 1_000.;
const DEFAULT_STAGE2_TRIALS: usize = 2_000;
const DEFAULT_SEED: u64 = 0x4D49_325F_4348_4149;
const DEFAULT_STEADY_STATE_HOURS: f64 = 1.0;
const HISTOGRAM_BIN_COUNT: usize = 24;
const MAX_GOAL_PROBE_QUANTITY: u64 = 10_000_000;
const DISABLED_DISTILLERY_CATEGORY: &str = "MelvorBase:Distillery";

fn default_stage1_trials() -> usize {
    DEFAULT_STAGE1_TRIALS
}

fn default_stage2_trials() -> usize {
    DEFAULT_STAGE2_TRIALS
}

fn default_seed() -> u64 {
    DEFAULT_SEED
}

fn default_steady_state_hours() -> f64 {
    DEFAULT_STEADY_STATE_HOURS
}

fn sanitized_steady_state_hours(hours: f64) -> f64 {
    if hours.is_finite() {
        hours.clamp(0.05, RATE_TRIAL_HOURS)
    } else {
        DEFAULT_STEADY_STATE_HOURS
    }
}

/// Computes `ItemBuryingStats.RewardPerBury` matching `GamesByMalcs.Melvor2.dll`:
/// `Math.Max(0L, (long)(CurrencyGain.Quantity * (1.0 + PercentReward) + FlatReward))`
/// using `LocalContext: { Component: (MelvorBase:Bank, ItemBurying), Item }`.
pub fn bury_reward_per_item(catalog: &GameCatalog, profile: &PlayerProfile, bone_id: &str) -> u64 {
    let Some(bury) = catalog
        .items
        .get(bone_id)
        .and_then(|it| it.capabilities.bury.as_ref())
    else {
        return 1;
    };
    let mut ctx = ModifierContext {
        component_ref: Some(ComponentRef {
            entity: "MelvorBase:Bank".to_string(),
            component: "ItemBurying".to_string(),
        }),
        item_id: Some(bone_id.to_string()),
        currency_id: Some(bury.currency_gain.currency_id.clone()),
        time_weather: Some(profile.time_weather.clone()),
        ..ModifierContext::default()
    };
    populate_profile_bonus_events(&mut ctx, profile, None);
    let default_loadout = profile.loadout_for_skill("MelvorBase:Combat");
    let agg = crate::stats::aggregate_stats_numeric(catalog, profile, &default_loadout, &ctx);
    let pct = agg.component_value("MelvorBase:ItemBurying", "PercentReward");
    let flat = agg.component_value("MelvorBase:ItemBurying", "FlatReward");
    let val = ((bury.currency_gain.quantity as f64) * (1.0 + pct) + flat) as i64;
    val.max(0) as u64
}

// ==================== Public DTOs (Tauri v2 IPC Ready) ====================

/// Root target evaluated by a supply-chain simulation request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChainTarget {
    /// Acquire/produce an item by ID (source resolved via override -> preferred_sources -> auto-optimize).
    Item { item_id: String },
    /// Execute a specific active non-combat skill target directly.
    SkillAction(SkillActionTarget),
    /// Execute a specific passive Farming, Grain Mill, or Ranching target directly.
    Passive(PassiveTarget),
    /// Execute a specific Combat enemy, area, dungeon, or Slayer Master target directly.
    Combat(CombatTarget),
    /// Acquire a specific currency by ID (e.g. `MelvorBase:SlayerCoins`, `MelvorBase:PrayerPoints`).
    Currency { currency_id: String },
}

impl Default for ChainTarget {
    fn default() -> Self {
        Self::Item {
            item_id: String::new(),
        }
    }
}

/// Calculation mode controlling stopping criterion and hybrid bank-stock semantics.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub enum CalcMode {
    /// Steady-state hourly rate; ignores entered one-time bank stock by default.
    #[default]
    SteadyState,
    /// Craft/obtain an exact target quantity `N` (consumes entered bank stock first by default).
    TargetQuantity(u64),
    /// Train until reaching `target_level` in `skill_id` (or target skill when `None`).
    TargetLevel {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        skill_id: Option<String>,
        target_level: u32,
    },
    /// Train until earning `+xp_gain` XP in `skill_id` (or target skill when `None`).
    TargetXp {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        skill_id: Option<String>,
        xp_gain: f64,
    },
    /// Cap total combined chain time at `hours` (splitting active/passive time across upstream &
    /// downstream to maximize final output).
    TargetDuration(f64),
    /// Maximum achievable output & runtime using only current entered bank & consumable stocks.
    MaxFromStock,
    /// Evaluate & auto-balance across the configured repeating AFK check-in schedule.
    AfkSchedule,
}

/// Time denominator used for all headline `/hr` metrics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RateDenominator {
    /// Divide rates by sequential active skill/combat hours (`T_active`).
    #[default]
    ActiveTime,
    /// Divide rates by elapsed time, accounting for dependencies, slot
    /// conflicts and check-ins. Independent preparation can overlap growth.
    WallClockMax,
}

/// Optimization objective for auto-expanding unpinned supply-chain sources & ranking skill methods.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ObjectiveMetric {
    #[default]
    TrueNetGpPerHr,
    EffectiveTargetXpPerHr,
    TotalXpPerHr,
    FastestTime,
    BestAfkSchedule,
}

/// Per-node temporary overrides inside a [`ChainRequest`] (never mutates base [`PlayerProfile`]).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChainNodeOverride {
    /// Explicit source selection matching `CandidateSource.source_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    /// Temporary per-node skill/combat loadout override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loadout: Option<SkillLoadout>,
    /// Override hybrid bank-first behavior (`Some(true)` draws bank stock even in `SteadyState`;
    /// `Some(false)` ignores bank stock even in `TargetQuantity`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_bank_first: Option<bool>,
    /// Manual Farming plot or Ranching enclosure count override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passive_slots: Option<usize>,
    /// Manual Farming compost override (`Some(None)` disables compost).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "crate::passive::double_option"
    )]
    pub compost_override: Option<Option<String>>,
    /// Manual Farming watering override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub water_override: Option<bool>,
    /// Manual Farming/Ranching automation override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automated_override: Option<bool>,
    /// Optional per-item consumable depletion mode overrides applied on top of this node's loadout.
    #[serde(default)]
    pub consumable_modes: BTreeMap<String, DepletionMode>,
    /// Optional keep-byproduct flag if this node produces incidental surplus.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keep_byproduct: Option<bool>,
    /// Internal route under test. External requests start with stock only.
    #[doc(hidden)]
    #[serde(skip)]
    pub supplied_treats: BTreeSet<String>,
}

/// Top-level supply-chain simulation request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChainRequest {
    pub profile: PlayerProfile,
    pub target: ChainTarget,
    #[serde(default)]
    pub mode: CalcMode,
    #[serde(default)]
    pub denominator: RateDenominator,
    #[serde(default)]
    pub objective: ObjectiveMetric,
    #[serde(default)]
    pub preview_locked: bool,
    /// Dynamic mid-run leveling vs frozen snapshot (`None` defaults to `FrozenSnapshot` for
    /// `SteadyState` and `Dynamic` for goal/duration/level modes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progression_mode: Option<ProgressionMode>,
    /// Overrides keyed by full path (highest priority) or item ID. A
    /// one-part root key controls only the root when its item recurs.
    #[serde(default)]
    pub node_overrides: BTreeMap<String, ChainNodeOverride>,
    /// Byproduct item IDs kept by the player instead of valued into `byproduct_gp`.
    #[serde(default)]
    pub keep_byproducts: BTreeSet<String>,
    /// Whether passive slots dedicated to this chain displace planted/active global buffs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub displace_global_buffs: Option<bool>,
    /// Optional AFK schedule override (defaults to `profile.afk_schedule`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub afk_schedule: Option<AfkSchedule>,
    /// Optional Time-of-Day & Weather override (defaults to `profile.time_weather`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_weather: Option<TimeWeatherConfig>,
    #[serde(default = "default_stage1_trials")]
    pub stage1_trials: usize,
    #[serde(default = "default_stage2_trials")]
    pub stage2_trials: usize,
    #[serde(default = "default_seed")]
    pub seed: u64,
    #[serde(default = "default_steady_state_hours")]
    pub steady_state_hours: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_skill_id: Option<String>,
    /// When `true`, sub-material nodes draw from existing bank stock first even in `SteadyState`.
    #[serde(default)]
    pub use_bank_for_submaterials: bool,
    /// For quantity and level goals, obtain ingredients without spending existing stock.
    /// Explicit per-node decisions still take priority.
    #[serde(default)]
    pub self_supply_quantity: bool,
    /// Fund actual GP payments for quantity, level and XP routes. Price-only
    /// comparisons can leave this off. MaxFromStock always checks balances.
    #[serde(default)]
    pub fund_gp: bool,
    /// When `true`, finite banked/equipped consumables (`DepletionMode::Deplete`) cannot be
    /// drawn from bank stock: optional consumables are stripped while required access/combat
    /// consumables must be self-sustained through the supply chain.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_bank_consumables: bool,
    /// Optional cap on active skill/combat simulation duration (hours) during bounded
    /// setup-budget searches so unaffordable detours abort promptly instead of simulating 10,000h.
    #[serde(skip)]
    pub max_duration_hours_override: Option<f64>,
}

impl ChainRequest {
    pub fn new(profile: PlayerProfile, target: ChainTarget) -> Self {
        Self {
            profile,
            target,
            mode: CalcMode::SteadyState,
            denominator: RateDenominator::ActiveTime,
            objective: ObjectiveMetric::TrueNetGpPerHr,
            preview_locked: false,
            progression_mode: None,
            node_overrides: BTreeMap::new(),
            keep_byproducts: BTreeSet::new(),
            displace_global_buffs: None,
            afk_schedule: None,
            time_weather: None,
            stage1_trials: DEFAULT_STAGE1_TRIALS,
            stage2_trials: DEFAULT_STAGE2_TRIALS,
            seed: DEFAULT_SEED,
            steady_state_hours: DEFAULT_STEADY_STATE_HOURS,
            target_skill_id: None,
            use_bank_for_submaterials: false,
            self_supply_quantity: false,
            fund_gp: false,
            no_bank_consumables: false,
            max_duration_hours_override: None,
        }
    }

    fn funds_gold(&self) -> bool {
        self.fund_gp
            && (matches!(
                self.mode,
                CalcMode::TargetQuantity(_)
                    | CalcMode::TargetLevel { .. }
                    | CalcMode::TargetXp { .. }
            ) || (self.use_bank_for_submaterials && matches!(self.mode, CalcMode::SteadyState)))
    }

    fn routes_currency(&self, id: &str) -> bool {
        !is_gp_currency(id) || self.funds_gold()
    }

    pub fn effective_progression_mode(&self) -> ProgressionMode {
        self.progression_mode.unwrap_or(match self.mode {
            CalcMode::SteadyState => ProgressionMode::FrozenSnapshot,
            _ => ProgressionMode::Dynamic,
        })
    }

    pub fn effective_afk_schedule(&self) -> AfkSchedule {
        self.afk_schedule
            .clone()
            .unwrap_or_else(|| self.profile.afk_schedule.clone())
    }

    pub fn effective_displace_global_buffs(&self) -> bool {
        self.displace_global_buffs.unwrap_or(
            self.profile.farming.displace_global_buffs
                || self.profile.ranching.displace_global_buffs,
        )
    }
}

/// Reason a supply-chain node selected its acquisition source.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SourceSelectionReason {
    #[default]
    AutoOptimized,
    ExplicitOverride,
    PreferredSource,
    CycleFallback,
    /// An additional stock-only conversion on the same automatic input.
    StockSupplement,
    TargetActivity,
}

/// Single histogram bin inside [`DistributionSummary`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HistogramBin {
    pub min: f64,
    pub max: f64,
    pub count: usize,
    pub fraction: f64,
}

/// Empirical Monte Carlo distribution summary (`mean`, `p50`, `p10`, `p90`, 24-bin histogram).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DistributionSummary {
    pub mean: f64,
    pub p50: f64,
    pub p10: f64,
    pub p90: f64,
    pub min: f64,
    pub max: f64,
    pub sample_count: usize,
    pub histogram: Vec<HistogramBin>,
}

/// Exact metric difference (`candidate - baseline`) used in alternative previews & pinned diffs.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MetricDelta {
    pub delta_time_hours: f64,
    pub delta_active_hours: f64,
    pub delta_passive_hours: f64,
    pub delta_target_xp_per_hr: f64,
    pub delta_total_xp_per_hr: f64,
    pub delta_net_gp_per_hr: f64,
    pub delta_death_probability: f64,
    pub delta_death_pct: f64,
}

impl MetricDelta {
    pub fn between(candidate: &ChainSimulationReport, baseline: &ChainSimulationReport) -> Self {
        let delta_death_probability = candidate.death_probability - baseline.death_probability;
        Self {
            delta_time_hours: candidate.denominator_hours - baseline.denominator_hours,
            delta_active_hours: candidate.active_hours - baseline.active_hours,
            delta_passive_hours: candidate.passive_wall_hours - baseline.passive_wall_hours,
            delta_target_xp_per_hr: candidate.effective_target_xp_per_hr
                - baseline.effective_target_xp_per_hr,
            delta_total_xp_per_hr: candidate.total_combined_xp_per_hr
                - baseline.total_combined_xp_per_hr,
            delta_net_gp_per_hr: candidate.true_net_gp_per_hr - baseline.true_net_gp_per_hr,
            delta_death_probability,
            delta_death_pct: delta_death_probability * 100.0,
        }
    }
}

/// Burn rate, runtime countdown, and depletion status for one consumable on a node.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ConsumableUsageSummary {
    pub item_id: String,
    pub display_name: String,
    pub depletion_mode: DepletionMode,
    pub starting_stock: u64,
    pub total_consumed: f64,
    pub burn_rate_per_hr: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stock_runtime_hours: Option<f64>,
    pub depleted_mid_run: bool,
    /// GP cost charged to `gp_non_self_farmed_consumables` (always `0.0` for `SelfSustain`).
    pub gp_cost: f64,
}

/// Structured breakdown of one item or currency produced by an activity or supply-chain node.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ActivityDropSummary {
    pub item_id: String,
    pub display_name: String,
    pub is_currency: bool,
    pub qty_per_hr: f64,
    pub total_qty: f64,
    pub unit_gp: f64,
    /// True when `unit_gp` reflects expected opened loot value (EV) of an openable container
    /// (e.g. Geode, Bird Nest, Survey Findings, Dungeon Chest) rather than raw unopened sell price.
    pub is_openable_ev: bool,
    pub gp_per_hr: f64,
    pub total_gp: f64,
    pub kept: bool,
    pub kept_globally: bool,
    pub is_primary: bool,
}

/// Compact summary of one active player-owned buff category contributing to an activity's stats.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveBuffSummary {
    pub category: String,
    pub sources: Vec<String>,
}

/// Per-node report inside the resolved supply-chain DAG tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NodeReport {
    pub node_path: Vec<String>,
    pub node_path_key: String,
    pub item_id: String,
    pub display_name: String,
    pub is_self_sustain_consumable: bool,
    pub source_id: String,
    pub source_kind: SourceKind,
    pub source_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_id: Option<String>,
    pub selection_reason: SourceSelectionReason,
    pub cycle_detected: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle_note: Option<String>,
    pub qty_demanded: f64,
    pub qty_from_side_drops: f64,
    pub qty_from_bank: f64,
    pub qty_farmed: f64,
    pub qty_produced: f64,
    pub active_hours: f64,
    pub passive_wall_hours: f64,
    pub passive_slots_allocated: usize,
    pub actions_completed: f64,
    pub xp_by_skill: BTreeMap<String, f64>,
    /// Actual GP received here. Excludes a GP goal already valued in output_gp.
    #[serde(default)]
    pub earned_gp: f64,
    /// Sale value left at this producer after paying other steps and honoring keep rules.
    #[serde(default)]
    pub surplus_gp: f64,
    pub direct_gp_cost: f64,
    pub banked_gp_cost: f64,
    pub non_self_farmed_consumable_gp_cost: f64,
    pub byproducts_produced: BTreeMap<String, f64>,
    #[serde(default)]
    pub drops: Vec<ActivityDropSummary>,
    #[serde(default)]
    pub active_buffs: Vec<ActiveBuffSummary>,
    pub consumables: Vec<ConsumableUsageSummary>,
    pub shared_stock_items: Vec<String>,
    pub auto_eat_triggers_per_hr: f64,
    pub food_per_hr: f64,
    pub death_probability: f64,
    pub lethal_oneshot_warning: bool,
    pub requirement_status: RequirementStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stat_breakdown: Option<AggregatedStats>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loadout_used: Option<SkillLoadout>,
    pub children: Vec<NodeReport>,
}

impl Default for NodeReport {
    fn default() -> Self {
        Self {
            node_path: Vec::new(),
            node_path_key: String::new(),
            item_id: String::new(),
            display_name: String::new(),
            is_self_sustain_consumable: false,
            source_id: String::new(),
            source_kind: SourceKind::UseBankStock,
            source_label: String::new(),
            skill_id: None,
            selection_reason: SourceSelectionReason::AutoOptimized,
            cycle_detected: false,
            cycle_note: None,
            qty_demanded: 0.0,
            qty_from_side_drops: 0.0,
            qty_from_bank: 0.0,
            qty_farmed: 0.0,
            qty_produced: 0.0,
            active_hours: 0.0,
            passive_wall_hours: 0.0,
            passive_slots_allocated: 0,
            actions_completed: 0.0,
            xp_by_skill: BTreeMap::new(),
            earned_gp: 0.0,
            surplus_gp: 0.0,
            direct_gp_cost: 0.0,
            banked_gp_cost: 0.0,
            non_self_farmed_consumable_gp_cost: 0.0,
            byproducts_produced: BTreeMap::new(),
            drops: Vec::new(),
            active_buffs: Vec::new(),
            consumables: Vec::new(),
            shared_stock_items: Vec::new(),
            auto_eat_triggers_per_hr: 0.0,
            food_per_hr: 0.0,
            death_probability: 0.0,
            lethal_oneshot_warning: false,
            requirement_status: RequirementStatus::Unlocked,
            stat_breakdown: None,
            loadout_used: None,
            children: Vec::new(),
        }
    }
}

/// Complete supply-chain Monte Carlo simulation report.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChainSimulationReport {
    pub stage: u8,
    pub trials_completed: usize,
    /// Trials reaching a quantity, level, or XP target with a funded supply chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_completed_trials: Option<usize>,
    /// Preparation can earn GP or XP even when the requested method stalls.
    /// Preserve those diagnostics separately from a usable hourly rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<String>,
    pub target: ChainTarget,
    pub mode: CalcMode,
    pub denominator: RateDenominator,
    pub objective: ObjectiveMetric,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_skill_id: Option<String>,
    pub any_cycle_detected: bool,

    pub output_quantity: f64,
    /// Productless recipes and explicit alternate rewards target completed crafts.
    #[serde(default)]
    pub output_is_actions: bool,
    pub active_hours: f64,
    pub passive_wall_hours: f64,
    /// Mean of each trial's elapsed time, independent of the rate denominator.
    #[serde(default)]
    pub wall_clock_hours: f64,
    pub denominator_hours: f64,

    // Exact True-Rate Valuation Components (mean totals over the run)
    pub output_gp: f64,
    pub byproduct_gp: f64,
    pub direct_gp: f64,
    pub banked_gp: f64,
    pub gp_non_self_farmed_consumables: f64,
    pub raw_farmed_inputs_gp: f64,
    pub opportunity_cost_margin_total: f64,

    // Headline Rates
    pub true_net_gp_per_hr: f64,
    pub effective_target_xp_per_hr: f64,
    pub total_combined_xp_per_hr: f64,
    pub xp_by_skill: BTreeMap<String, f64>,
    pub xp_per_hr_by_skill: BTreeMap<String, f64>,

    // Secondary Diagnostic Rates
    pub step_only_xp_per_hr: f64,
    pub step_only_gp_per_hr: f64,
    pub opportunity_cost_margin_per_hr: f64,

    // Side-Drop / Byproduct Summary
    pub net_surplus_byproducts: BTreeMap<String, f64>,
    pub side_drops_credited: BTreeMap<String, f64>,
    /// Unified whole-activity drop pool for the root task (primary + byproducts + GP + openables at EV).
    #[serde(default)]
    pub activity_drops: Vec<ActivityDropSummary>,
    /// Active player-owned buff categories (Mastery, Astrology, Gear, Potions, Shop, etc.) applied to the root task.
    #[serde(default)]
    pub active_buffs: Vec<ActiveBuffSummary>,

    // Combat / Damage Safety Summary across chain
    pub auto_eat_triggers_per_hr: f64,
    pub food_per_hr: f64,
    pub death_probability: f64,
    pub lethal_oneshot_warning: bool,

    // Empirical Trial Distributions (Mean, P50, P10, P90, 24-bin histogram)
    pub time_hours_dist: DistributionSummary,
    pub net_gp_per_hr_dist: DistributionSummary,
    pub target_xp_per_hr_dist: DistributionSummary,
    pub total_xp_per_hr_dist: DistributionSummary,
    pub food_per_hr_dist: DistributionSummary,

    // Recursive Tree & Diagnostics
    pub root: NodeReport,
    pub displaced_farming_plots: BTreeSet<String>,
    pub displaced_ranching_lands: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub afk_schedule_report: Option<AfkScheduleReport>,
    pub warnings: Vec<String>,
}

// ==================== Public Value & Distribution Helpers ====================

pub fn node_path_key(path: &[String]) -> String {
    path.join("/")
}

pub fn is_gp_currency(currency_id: &str) -> bool {
    matches!(currency_id, "MelvorBase:GoldPieces" | "MelvorBase:GP")
}

pub fn resolve_catalog_currency_id<'a>(
    catalog: &GameCatalog,
    currency_id: &'a str,
) -> Option<&'a str> {
    if catalog.currencies.contains_key(currency_id) {
        Some(currency_id)
    } else if is_gp_currency(currency_id)
        && catalog.currencies.contains_key("MelvorBase:GoldPieces")
    {
        Some("MelvorBase:GoldPieces")
    } else if is_gp_currency(currency_id) && catalog.currencies.contains_key("MelvorBase:GP") {
        Some("MelvorBase:GP")
    } else {
        None
    }
}

pub fn item_sell_price_gp(catalog: &GameCatalog, item_id: &str) -> f64 {
    catalog.items.get(item_id).map_or(0.0, |it| {
        if is_gp_currency(&it.sells_for.currency_id) && it.sells_for.quantity > 0 {
            it.sells_for.quantity as f64
        } else {
            0.0
        }
    })
}

/// Expected GP value of opening an openable container (recursively valuing nested containers),
/// returning `0.0` if the item is not openable.
fn expected_openable_value_gp_rec(
    catalog: &GameCatalog,
    item_id: &str,
    depth: usize,
    visiting: &mut BTreeSet<String>,
) -> f64 {
    let Some(op) = catalog
        .items
        .get(item_id)
        .and_then(|it| it.capabilities.openable.as_ref())
    else {
        return 0.;
    };
    if depth >= 4 || !visiting.insert(item_id.to_string()) {
        return 0.0;
    }
    let mut total = 0.0;
    openables::expected(op, |id, quantity| {
        total += quantity * item_opportunity_value_gp_rec(catalog, id, depth + 1, visiting);
    });
    visiting.remove(item_id);
    total
}

fn item_opportunity_value_gp_rec(
    catalog: &GameCatalog,
    item_id: &str,
    depth: usize,
    visiting: &mut BTreeSet<String>,
) -> f64 {
    let sell = item_sell_price_gp(catalog, item_id);
    let openable_val = expected_openable_value_gp_rec(catalog, item_id, depth, visiting);
    let best = sell.max(openable_val);
    if best > 0.0 {
        return best;
    }
    let mut cheapest: Option<f64> = None;
    for shop in catalog.shop_purchases.values() {
        let provided: i64 = shop
            .provides
            .items
            .iter()
            .filter(|i| i.item_id == item_id)
            .map(|i| i.quantity)
            .sum();
        if provided <= 0 || !shop.costs.items.is_empty() {
            continue;
        }
        let gp_cost: f64 = shop
            .costs
            .currencies
            .iter()
            .filter(|c| is_gp_currency(&c.currency_id))
            .map(|c| c.quantity.max(0) as f64)
            .sum();
        if gp_cost > 0.0 {
            let unit = gp_cost / provided as f64;
            cheapest = Some(cheapest.map_or(unit, |cur| cur.min(unit)));
        }
    }
    cheapest.unwrap_or(0.0)
}

/// Returns `(unit_gp, is_openable_ev)` for valuing a dropped item.
/// Openable containers (Geodes, Bird Nests, Survey Findings, Dungeon Chests, etc.) are valued at
/// the max of their raw sell price and recursive expected opened loot value (EV).
pub fn item_drop_value_gp(catalog: &GameCatalog, item_id: &str) -> (f64, bool) {
    let sell = item_sell_price_gp(catalog, item_id);
    let mut visiting = BTreeSet::new();
    let openable_ev = expected_openable_value_gp_rec(catalog, item_id, 0, &mut visiting);
    if openable_ev > sell && openable_ev > 0.0 {
        (openable_ev, true)
    } else {
        (sell, false)
    }
}

/// Groups active non-zero player-owned modifier contributions from `stats` into concise categories
/// (Mastery Guild, Astrology, Gear & Toolbelt, Potions & Consumables, Shop, Pets, Farming/Ranching, etc.).
pub fn summarize_active_buffs(stats: &AggregatedStats) -> Vec<ActiveBuffSummary> {
    use crate::stats::ModifierSourceKind;

    let mut by_cat: BTreeMap<&'static str, BTreeSet<String>> = BTreeMap::new();
    let mut visit = |breakdown: &crate::stats::StatBreakdown| {
        for c in &breakdown.contributions {
            if c.effective_value.abs() <= 1e-12 {
                continue;
            }
            let cat = match c.source_kind {
                ModifierSourceKind::MasteryGuild => "Mastery Guild",
                ModifierSourceKind::AstrologyNode
                | ModifierSourceKind::AstrologyPerMinorNode
                | ModifierSourceKind::AstrologyBonusesEvent => "Astrology",
                ModifierSourceKind::Equipment | ModifierSourceKind::Toolbelt => "Gear & Toolbelt",
                ModifierSourceKind::SetBonus => "Set Bonuses",
                ModifierSourceKind::Potion
                | ModifierSourceKind::Food
                | ModifierSourceKind::FishingBait
                | ModifierSourceKind::HuntingBait
                | ModifierSourceKind::HuntingTrap
                | ModifierSourceKind::HuntingTrapFail
                | ModifierSourceKind::HuntingTrapless => "Consumables & Traps",
                ModifierSourceKind::Shop => "Shop Upgrades",
                ModifierSourceKind::Quest => "Quests",
                ModifierSourceKind::Pet => "Pets",
                ModifierSourceKind::AgilityDifficultyMet => "Agility Proficiency",
                ModifierSourceKind::FarmingGrown
                | ModifierSourceKind::FarmingWatering
                | ModifierSourceKind::FarmingCompost
                | ModifierSourceKind::RanchingGlobal
                | ModifierSourceKind::RanchingSelf
                | ModifierSourceKind::RanchingEnclosureUpgrade
                | ModifierSourceKind::RanchingPackSatisfaction => "Farming & Ranching",
                ModifierSourceKind::HuntingJournal => "Hunting Journal",
                ModifierSourceKind::ThievingDistraction | ModifierSourceKind::ThievingHeist => {
                    "Thieving Unlocks"
                }
                ModifierSourceKind::Prayer
                | ModifierSourceKind::AttackStance
                | ModifierSourceKind::Imbuement
                | ModifierSourceKind::CombatTriangle
                | ModifierSourceKind::ElementalBonus
                | ModifierSourceKind::CombatAreaCategory
                | ModifierSourceKind::CombatAreaEffect
                | ModifierSourceKind::CombatPassive => "Combat & Prayers",
                ModifierSourceKind::OvergrowthEffect
                | ModifierSourceKind::RareBonusesEvent
                | ModifierSourceKind::Custom => "World & Events",
            };
            by_cat.entry(cat).or_default().insert(c.source_name.clone());
        }
    };

    for b in stats.global_stats.values() {
        visit(b);
    }
    for b in stats.component_stats.values() {
        visit(b);
    }

    const ORDER: &[&str] = &[
        "Mastery Guild",
        "Astrology",
        "Gear & Toolbelt",
        "Set Bonuses",
        "Consumables & Traps",
        "Shop Upgrades",
        "Pets",
        "Hunting Journal",
        "Thieving Unlocks",
        "Farming & Ranching",
        "Combat & Prayers",
        "World & Events",
    ];
    let mut out = Vec::new();
    for &cat in ORDER {
        if let Some(names) = by_cat.remove(cat)
            && !names.is_empty()
        {
            out.push(ActiveBuffSummary {
                category: cat.to_string(),
                sources: names.into_iter().collect(),
            });
        }
    }
    for (cat, names) in by_cat {
        if !names.is_empty() {
            out.push(ActiveBuffSummary {
                category: cat.to_string(),
                sources: names.into_iter().collect(),
            });
        }
    }
    out
}

/// Vendor sell value (or expected openable loot value for containers), falling back to cheapest
/// GP shop buy price if the item is non-sellable.
pub fn item_opportunity_value_gp(catalog: &GameCatalog, item_id: &str) -> f64 {
    let mut visiting = BTreeSet::new();
    item_opportunity_value_gp_rec(catalog, item_id, 0, &mut visiting)
}

pub fn compute_distribution_summary(values: &[f64]) -> DistributionSummary {
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return DistributionSummary::default();
    }
    sorted.sort_by(f64::total_cmp);
    let n = sorted.len();
    let sum: f64 = sorted.iter().sum();
    let mean = sum / n as f64;
    let min = sorted[0];
    let max = sorted[n - 1];

    let quantile = |p: f64| -> f64 {
        if n == 1 {
            return sorted[0];
        }
        let pos = p.clamp(0.0, 1.0) * (n - 1) as f64;
        let lo = pos.floor() as usize;
        let hi = pos.ceil().min((n - 1) as f64) as usize;
        let frac = pos - lo as f64;
        sorted[lo] * (1.0 - frac) + sorted[hi] * frac
    };

    let p10 = quantile(0.10);
    let p50 = quantile(0.50);
    let p90 = quantile(0.90);

    let mut counts = [0usize; HISTOGRAM_BIN_COUNT];
    let span = max - min;
    let width = if span > 1e-12 {
        span / HISTOGRAM_BIN_COUNT as f64
    } else {
        0.0
    };

    for &v in &sorted {
        let idx = if width > 0.0 {
            (((v - min) / width).floor() as isize).clamp(0, (HISTOGRAM_BIN_COUNT - 1) as isize)
                as usize
        } else {
            0
        };
        counts[idx] += 1;
    }

    let histogram = (0..HISTOGRAM_BIN_COUNT)
        .map(|i| {
            let b_min = min + width * i as f64;
            let b_max = if i + 1 == HISTOGRAM_BIN_COUNT {
                max
            } else {
                min + width * (i + 1) as f64
            };
            HistogramBin {
                min: b_min,
                max: b_max,
                count: counts[i],
                fraction: counts[i] as f64 / n as f64,
            }
        })
        .collect();

    DistributionSummary {
        mean,
        p50,
        p10,
        p90,
        min,
        max,
        sample_count: n,
        histogram,
    }
}

pub(crate) fn denominator_hours(
    active_hours: f64,
    passive_wall_hours: f64,
    denom: RateDenominator,
) -> f64 {
    match denom {
        RateDenominator::ActiveTime => {
            if active_hours > 1e-12 {
                active_hours
            } else {
                passive_wall_hours
            }
        }
        RateDenominator::WallClockMax => active_hours.max(passive_wall_hours),
    }
}

// ==================== Internal Resolved DAG Plan ====================

#[derive(Debug, Clone)]
pub(crate) struct ResolvedDagNode {
    pub idx: usize,
    pub parent_idx: Option<usize>,
    pub node_path: Vec<String>,
    pub node_path_key: String,
    pub item_id: String,
    pub is_currency: bool,
    pub display_name: String,
    pub is_self_sustain_consumable: bool,
    pub source_id: String,
    pub source_kind: SourceKind,
    reported_source_kind: Option<SourceKind>,
    pub source_label: String,
    pub skill_id: Option<String>,
    pub selection_reason: SourceSelectionReason,
    pub cycle_detected: bool,
    pub cycle_note: Option<String>,
    pub requirement_status: RequirementStatus,
    pub loadout: SkillLoadout,
    auto_hunt: bool,
    pub override_cfg: Option<ChainNodeOverride>,
    pub use_bank_first: bool,
    pub self_sustain_items: BTreeSet<String>,
    pub shared_stock_items: Vec<String>,
    pub children: Vec<usize>,
    pub child_for_item: BTreeMap<String, usize>,
    pub child_for_consumable: BTreeMap<String, usize>,
    pub potential_byproducts: BTreeSet<String>,
    pub is_leaf_farm_node: bool,
    pub shares_finite_stock_with_descendant: bool,
    /// False if a conditional bonus source (e.g. Mining `bar_item`/`stone_item`/`essence_item`)
    /// currently has `0.0` active proc chance for this profile/loadout.
    pub can_produce_target: bool,
    /// Explicit Fishing priority product ID (always `None` for whole-activity Fishing spots unless
    /// a priority fish was explicitly selected).
    pub fishing_priority_product_id: Option<String>,
    /// Explicit Artisan alternative reward mode ID (e.g. `MelvorBase:SacrificialAnvil` or
    /// `MelvorBase:AstralOfferings`), strictly applied when selected on an Artisan target.
    pub artisan_reward_mode_id: Option<String>,
}

impl ResolvedDagNode {
    // Several monsters share an ID with an item they drop. Only an explicit
    // combat goal counts encounters. Item goals and prerequisites count loot.
    pub(crate) fn is_combat_activity(&self) -> bool {
        self.selection_reason == SourceSelectionReason::TargetActivity
            && matches!(
                self.source_kind,
                SourceKind::CombatDrop { .. }
                    | SourceKind::DungeonReward { .. }
                    | SourceKind::SlayerMaster { .. }
            )
    }

    fn is_reward_mode_activity(&self) -> bool {
        self.artisan_reward_mode_id.is_some() && self.reported_source_kind.is_none()
    }

    // Productless activities and alternate reward modes are ordered by
    // actions. The usual output item is never delivered for a sacrifice.
    fn counts_skill_actions(&self, catalog: &GameCatalog) -> bool {
        (!self.is_currency && !catalog.items.contains_key(&self.item_id))
            || self.is_reward_mode_activity()
    }

    fn can_use_byproduct_of(&self, producer: &ResolvedDagNode) -> bool {
        // An ancestor's projected products cannot pay its own inputs.
        producer.idx == self.idx || !self.node_path.starts_with(&producer.node_path)
    }
}

pub(crate) fn unify_owned_pool_stocks(pool: &mut mi2_data::profile::OwnedPool) {
    if pool.consumable_quantities.is_empty() {
        return;
    }
    let cons = std::mem::take(&mut *pool.consumable_quantities);
    pool.bank_quantities.extend(cons);
}

#[derive(Default)]
struct PlanSkillCaches(std::sync::OnceLock<(std::sync::Weak<()>, Vec<NodeSkillCache>)>);

const MAX_SHARED_NODE_SKILL_CACHES: usize = 256;

#[derive(PartialEq, Eq)]
struct SharedNodeSkillKey {
    target: SkillActionTarget,
    loadout: SkillLoadout,
    time_weather: Option<TimeWeatherConfig>,
    progression_mode: ProgressionMode,
    effective_enforce_ingredients: bool,
    ignore_unlock_requirements: bool,
    skill_level_cap: u32,
    displaced_plots: BTreeSet<String>,
    displaced_lands: BTreeSet<String>,
    loadout_stocks: Vec<u64>,
}

impl SharedNodeSkillKey {
    #[allow(clippy::too_many_arguments)]
    fn build(
        profile: &PlayerProfile,
        loadout: &SkillLoadout,
        target: &SkillActionTarget,
        cfg: &SkillSimConfig,
        effective_enforce_ingredients: bool,
        displaced: &displacement::Displacement,
    ) -> (u64, Self) {
        use std::hash::{Hash, Hasher};
        let mut loadout_stocks = Vec::new();
        let mut push_loadout_stocks = |l: &SkillLoadout| {
            for id in l.equipment.values().chain(l.toolbelt.values()) {
                loadout_stocks.push(profile.owned_pool.bank_quantity(id));
                loadout_stocks.push(profile.owned_pool.consumable_quantity(id));
            }
            for slot in [&l.food, &l.potion, &l.ammo, &l.trap, &l.bait]
                .into_iter()
                .flatten()
                .chain(l.extra_consumables.values())
            {
                loadout_stocks.push(profile.owned_pool.bank_quantity(&slot.item_id));
                loadout_stocks.push(profile.owned_pool.consumable_quantity(&slot.item_id));
            }
            if !l.prayers.is_empty() {
                loadout_stocks.push(
                    profile
                        .owned_pool
                        .currency("MelvorBase:PrayerPoints")
                        .max(0) as u64,
                );
            }
        };
        push_loadout_stocks(loadout);
        // Include all per-skill loadouts on the profile so Farming `bonuses_when_grown`
        // (reads `MelvorBase:Farming`), `EquipmentItemEquipped` (reads `MelvorBase:Combat`),
        // and cross-skill `ToolbeltItemEquipped` requirements never reuse stale stats when
        // `evaluate_plan_bill` scales or zeroes `owned_pool`.
        for l in profile.skill_loadouts.values() {
            push_loadout_stocks(l);
        }
        let key = Self {
            target: target.clone(),
            loadout: loadout.clone(),
            time_weather: cfg.time_weather.clone(),
            progression_mode: cfg.progression_mode,
            effective_enforce_ingredients,
            ignore_unlock_requirements: cfg.ignore_unlock_requirements,
            skill_level_cap: cfg.skill_level_cap,
            displaced_plots: displaced.plots.clone(),
            displaced_lands: displaced.lands.clone(),
            loadout_stocks,
        };
        let mut h = rustc_hash::FxHasher::default();
        key.target.hash(&mut h);
        probes::hash_loadout_bucket(&key.loadout, &mut h);
        std::mem::discriminant(&key.progression_mode).hash(&mut h);
        key.effective_enforce_ingredients.hash(&mut h);
        key.ignore_unlock_requirements.hash(&mut h);
        key.skill_level_cap.hash(&mut h);
        key.displaced_plots.hash(&mut h);
        key.displaced_lands.hash(&mut h);
        key.loadout_stocks.hash(&mut h);
        (h.finish(), key)
    }
}

struct SharedNodeSkillEntry {
    key: SharedNodeSkillKey,
    initial: std::sync::Arc<crate::skills::SharedInitialCache>,
    hunting: std::sync::Arc<crate::skills::hunting::SharedStats>,
}

/// Cross-plan initial skill stats cache scoped to ONE immutable base `PlayerProfile`
/// (e.g. a single `Orders` or `PreparedSupply`), where only `owned_pool` quantities
/// and `plan.displaced` vary across trials.
#[derive(Default)]
pub(crate) struct SharedNodeSkillCaches {
    catalog: std::sync::OnceLock<std::sync::Weak<()>>,
    entries: std::sync::RwLock<(usize, rustc_hash::FxHashMap<u64, Vec<SharedNodeSkillEntry>>)>,
}

impl std::fmt::Debug for SharedNodeSkillCaches {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SharedNodeSkillCaches")
    }
}

impl SharedNodeSkillCaches {
    #[allow(clippy::too_many_arguments)]
    fn get_or_insert(
        &self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        loadout: &SkillLoadout,
        target: &SkillActionTarget,
        cfg: &SkillSimConfig,
        effective_enforce_ingredients: bool,
        plan: &ResolvedDagPlan,
    ) -> Option<(
        std::sync::Arc<crate::skills::SharedInitialCache>,
        std::sync::Arc<crate::skills::hunting::SharedStats>,
    )> {
        let my_cat = catalog.identity.downgrade();
        let cached_cat = self.catalog.get_or_init(|| my_cat.clone());
        if !std::sync::Weak::ptr_eq(cached_cat, &my_cat) {
            return None;
        }
        let (hash, key) = SharedNodeSkillKey::build(
            profile,
            loadout,
            target,
            cfg,
            effective_enforce_ingredients,
            &plan.displaced,
        );
        if let Ok(guard) = self.entries.read()
            && let Some(bucket) = guard.1.get(&hash)
            && let Some(hit) = bucket.iter().find(|e| e.key == key)
        {
            return Some((
                std::sync::Arc::clone(&hit.initial),
                std::sync::Arc::clone(&hit.hunting),
            ));
        }
        let mut guard = match self.entries.write() {
            Ok(g) => g,
            Err(e) => {
                let mut g = e.into_inner();
                g.0 = 0;
                g.1.clear();
                self.entries.clear_poison();
                g
            }
        };
        if let Some(bucket) = guard.1.get(&hash)
            && let Some(hit) = bucket.iter().find(|e| e.key == key)
        {
            return Some((
                std::sync::Arc::clone(&hit.initial),
                std::sync::Arc::clone(&hit.hunting),
            ));
        }
        if guard.0 >= MAX_SHARED_NODE_SKILL_CACHES {
            return None;
        }
        let initial = std::sync::Arc::new(crate::skills::SharedInitialCache::with_wood_rolls(
            plan.wood_rolls.clone(),
        ));
        let hunting = std::sync::Arc::new(crate::skills::hunting::SharedStats::default());
        guard.0 += 1;
        guard.1.entry(hash).or_default().push(SharedNodeSkillEntry {
            key,
            initial: std::sync::Arc::clone(&initial),
            hunting: std::sync::Arc::clone(&hunting),
        });
        Some((initial, hunting))
    }
}

impl std::fmt::Debug for PlanSkillCaches {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PlanSkillCaches")
    }
}

impl Clone for PlanSkillCaches {
    fn clone(&self) -> Self {
        Self::default()
    }
}

#[derive(Default)]
struct NodeSkillCache(std::sync::OnceLock<NodeSkillCacheEntry>);

struct NodeSkillCacheEntry {
    target: SkillActionTarget,
    loadout: SkillLoadout,
    profile: PlayerProfile,
    time_weather: Option<TimeWeatherConfig>,
    progression_mode: ProgressionMode,
    effective_enforce_ingredients: bool,
    ignore_unlock_requirements: bool,
    skill_level_cap: u32,
    initial: crate::skills::SharedInitialCache,
    hunting: crate::skills::hunting::SharedStats,
}

fn loadout_references_any(loadout: &SkillLoadout, overrides: &BTreeMap<String, u64>) -> bool {
    [
        &loadout.food,
        &loadout.potion,
        &loadout.bait,
        &loadout.trap,
        &loadout.ammo,
    ]
    .into_iter()
    .flatten()
    .chain(loadout.extra_consumables.values())
    .any(|slot| overrides.contains_key(&slot.item_id))
        || loadout
            .equipment
            .values()
            .chain(loadout.toolbelt.values())
            .any(|id| overrides.contains_key(id))
}

#[allow(clippy::too_many_arguments)]
fn run_cached_skill_trial(
    catalog: &GameCatalog,
    plan: &ResolvedDagPlan,
    node_idx: usize,
    ledger: &TrialStockLedger,
    loadout: &SkillLoadout,
    target: &SkillActionTarget,
    cfg: &SkillSimConfig,
    rng: &mut Xoshiro256PlusPlus,
) -> crate::skills::SkillTrialOutcome {
    let effective_enforce = cfg.enforce_ingredient_stock
        || matches!(cfg.stop_condition, StopCondition::UntilRequiredDepleted);
    let overrides_irrelevant = ledger.stock_overrides.is_empty()
        || (!effective_enforce
            && !loadout_references_any(loadout, &ledger.stock_overrides)
            && !ledger
                .active
                .skill_loadouts
                .values()
                .any(|l| loadout_references_any(l, &ledger.stock_overrides)));
    let can_borrow =
        overrides_irrelevant && ledger.active.owned_pool.consumable_quantities.is_empty();
    let profile = if can_borrow {
        std::borrow::Cow::Borrowed(&ledger.active)
    } else {
        ledger.active_profile_for_sim()
    };
    if !ledger.active_mutated && can_borrow && !cfg.collect_stat_provenance {
        #[cfg(feature = "verify-stat-selection")]
        assert_eq!(ledger.active, plan.active_working_profile);
        if let Some(shared) = plan.shared_skill_caches.as_deref()
            && let Some((initial, hunting)) = shared.get_or_insert(
                catalog,
                &profile,
                loadout,
                target,
                cfg,
                effective_enforce,
                plan,
            )
        {
            return crate::skills::dispatch_skill_trial(
                catalog,
                &profile,
                loadout,
                target,
                cfg,
                rng,
                Some(&hunting),
                Some(&initial),
            );
        }
        let my_cat = catalog.identity.downgrade();
        let (cached_cat, slots) = plan.skill_caches.0.get_or_init(|| {
            (
                my_cat.clone(),
                (0..plan.nodes.len())
                    .map(|_| NodeSkillCache::default())
                    .collect(),
            )
        });
        if std::sync::Weak::ptr_eq(cached_cat, &my_cat) && node_idx < slots.len() {
            let entry = slots[node_idx].0.get_or_init(|| NodeSkillCacheEntry {
                target: target.clone(),
                loadout: loadout.clone(),
                profile: (*profile).clone(),
                time_weather: cfg.time_weather.clone(),
                progression_mode: cfg.progression_mode,
                effective_enforce_ingredients: effective_enforce,
                ignore_unlock_requirements: cfg.ignore_unlock_requirements,
                skill_level_cap: cfg.skill_level_cap,
                initial: crate::skills::SharedInitialCache::with_wood_rolls(
                    plan.wood_rolls.clone(),
                ),
                hunting: Default::default(),
            });
            if entry.target == *target
                && entry.loadout == *loadout
                && entry.profile == *profile
                && entry.time_weather == cfg.time_weather
                && entry.progression_mode == cfg.progression_mode
                && entry.effective_enforce_ingredients == effective_enforce
                && entry.ignore_unlock_requirements == cfg.ignore_unlock_requirements
                && entry.skill_level_cap == cfg.skill_level_cap
            {
                return crate::skills::dispatch_skill_trial(
                    catalog,
                    &profile,
                    loadout,
                    target,
                    cfg,
                    rng,
                    Some(&entry.hunting),
                    Some(&entry.initial),
                );
            }
        }
    }
    // A changed ledger needs fresh stats. The random counts are keyed by
    // the resulting tree parameters and stream, independent of the ledger.
    if matches!(target, SkillActionTarget::Woodcutting { .. }) && plan.wood_rolls.is_some() {
        let initial = crate::skills::SharedInitialCache::with_wood_rolls(plan.wood_rolls.clone());
        return crate::skills::dispatch_skill_trial(
            catalog,
            &profile,
            loadout,
            target,
            cfg,
            rng,
            None,
            Some(&initial),
        );
    }
    simulate_skill_trial(catalog, &profile, loadout, target, cfg, rng)
}

#[derive(Debug, Clone)]
pub(crate) struct ResolvedDagPlan {
    pub(crate) observe_mastery: bool,
    pub order_probe: Option<OrderProbe>,
    pub cancel_token: Option<crate::runner::SimJobToken>,
    /// Optional pure read-only wall-clock budget cutoff for passive sub-simulations.
    pub(crate) passive_wall_clock_budget_hours: Option<f64>,
    /// Any candidate, including a losing one, could change price when the
    /// requested quantity changes. Only used for fixed-profile guild quotes.
    pub quantity_sensitive: bool,
    pub nodes: Vec<ResolvedDagNode>,
    pub root_idx: usize,
    pub target_skill_id: Option<String>,
    pub any_cycle_detected: bool,
    pub active_working_profile: PlayerProfile,
    /// Deterministic unit estimate of total chain hours per 1 root unit.
    pub est_unit_active_hours: f64,
    pub est_unit_passive_hours: f64,
    pub est_steady_root_qty: u64,
    /// Starting probe only. No stock, trials or random state cross the
    /// boundary between the preview and the remaining simulations.
    stock_probe: Option<u64>,
    /// Trial a fixed quantity against multiple, stock-funded conversions.
    stock_batch: bool,
    /// Initial budget of traps for a bank-limited Hunting rate sample.
    hunt_sample: Option<stock::HuntSample>,
    /// Passive plots/lands already displaced by earlier replay passes.
    displaced: displacement::Displacement,
    /// Child order depends only on the resolved sources, never on a roll
    /// or a balance. Plans with a single path need no extra allocation.
    supply_orders: std::sync::OnceLock<Vec<Vec<usize>>>,
    /// Shared immutable initial skill-stat caches keyed by node index across parallel trials.
    skill_caches: PlanSkillCaches,
    /// Optional cross-plan initial skill-stat cache scoped to one immutable base profile.
    pub(crate) shared_skill_caches: Option<std::sync::Arc<SharedNodeSkillCaches>>,
    /// Present only while estimating provisional mastery supplies.
    pub(crate) hunt_samples: Option<std::sync::Arc<HuntSamples>>,
    wood_rolls: Option<std::sync::Arc<crate::skills::gathering::WoodRolls>>,
}

impl ResolvedDagPlan {
    pub(crate) fn invalidate_skill_caches(&mut self) {
        self.skill_caches = PlanSkillCaches::default();
    }

    fn suppliers(&self, idx: usize) -> &[usize] {
        let children = &self.nodes[idx].children;
        if children.len() < 2 {
            return children;
        }
        let orders = self.supply_orders.get_or_init(|| {
            self.nodes
                .iter()
                .map(|node| {
                    if node.children.len() < 2 {
                        Vec::new()
                    } else {
                        order_children_for_side_drops(self, &node.children)
                    }
                })
                .collect()
        });
        #[cfg(feature = "verify-stat-selection")]
        assert_eq!(orders[idx], order_children_for_side_drops(self, children));
        &orders[idx]
    }
}

#[derive(Debug, Clone, Default)]
#[cfg_attr(test, derive(PartialEq))]
struct UnitEstimate {
    // Standalone yield only. Never aggregate this across dependency edges.
    units_per_action: f64,
    active_hours: f64,
    passive_hours: f64,
    net_gp: f64,
    target_xp: f64,
    total_xp: f64,
    uses_bank_fallback: bool,
    /// Only a hunt's own estimate carries a setup. Do not propagate a
    /// child's setup to its parent when adding its elapsed time.
    hunt_setup: Option<Box<SkillLoadout>>,
    unpriced_hunt: bool,
    unsafe_input: bool,
}

impl UnitEstimate {
    fn feasible(&self) -> bool {
        self.active_hours.is_finite()
            && self.active_hours < 1e8
            && self.passive_hours.is_finite()
            && self.passive_hours < 1e8
            && self.net_gp.is_finite()
            && self.net_gp > -1e11
    }

    fn add_input(&mut self, input: &Self, qty: f64) {
        // Fractional per-output costs must never turn an impossible input
        // into a viable route (e.g. one missing trap per hundred hides).
        if !input.feasible() {
            self.active_hours = 1e9;
        } else {
            self.active_hours += input.active_hours * qty;
        }
        self.passive_hours = self.passive_hours.max(input.passive_hours * qty);
        self.net_gp += input.net_gp * qty;
        self.target_xp += input.target_xp * qty;
        self.total_xp += input.total_xp * qty;
        self.uses_bank_fallback |= input.uses_bank_fallback;
        self.unpriced_hunt |= input.unpriced_hunt;
        self.unsafe_input |= input.unsafe_input;
    }
}

fn find_override_key<'a>(
    req: &'a ChainRequest,
    path_key: &'a str,
    item_id: &'a str,
) -> Option<&'a str> {
    if req.node_overrides.is_empty() {
        return None;
    }
    if req.node_overrides.contains_key(path_key) {
        Some(path_key)
    } else if path_key
        .strip_prefix(item_id)
        .is_some_and(|rest| rest.starts_with('/'))
    {
        // Applying a hunter's root gear to earlier work for the same
        // item would put the hunter's traps on the other supplier too.
        None
    } else if req.node_overrides.contains_key(item_id) {
        Some(item_id)
    } else {
        None
    }
}

fn find_override<'a>(
    req: &'a ChainRequest,
    path_key: &str,
    item_id: &str,
) -> Option<&'a ChainNodeOverride> {
    find_override_key(req, path_key, item_id).and_then(|k| req.node_overrides.get(k))
}

// Resolve course-wide timed sources against the actual loadout. Explicit
// obstacle-product paths and non-timed rewards keep their original routing.
fn select_timed_agility_path(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    kind: &mut SourceKind,
    item: &str,
    preview: bool,
) -> Option<f64> {
    let SourceKind::AgilityReward { course_id, path_id } = kind else {
        return None;
    };
    let course = catalog.agility_courses.get(course_id)?;
    if !course
        .timed_completion_rewards
        .iter()
        .any(|tier| tier.items.iter().any(|reward| reward.item_id == item))
        || course
            .completion_rewards
            .as_ref()
            .is_some_and(|rewards| rewards.items.iter().any(|reward| reward.item_id == item))
    {
        return None;
    }
    let mut best = None;
    let mut best_rate = -1.0;
    for path in &course.paths {
        if path_id.as_ref().is_some_and(|id| id != path) {
            continue;
        }
        let estimate = crate::skills::agility::timed_path_estimate(
            catalog, profile, loadout, course, path, item, preview,
        );
        let rate = match estimate {
            Some((0.0, _)) => continue,
            Some((qty, ticks)) => qty / ticks,
            None => 0.0,
        };
        if rate > best_rate {
            best_rate = rate;
            best = Some((path.clone(), estimate.map(|(qty, _)| qty)));
        }
    }
    let Some((path, qty)) = best else {
        return Some(0.0);
    };
    *path_id = Some(path);
    qty
}

fn mining_bonus_rolls(
    catalog: &GameCatalog,
    recipe: &mi2_data::MiningRecipe,
    item_id: &str,
) -> [(&'static str, bool); 3] {
    [
        ("BarItemChance", recipe.bar_item.as_deref() == Some(item_id)),
        (
            "StoneItemChance",
            recipe.stone_item.as_deref() == Some(item_id)
                || catalog.mining_stone_items.iter().any(|id| id == item_id),
        ),
        (
            "EssenceItemChance",
            recipe.essence_item.as_deref() == Some(item_id)
                || catalog.mining_essence_items.iter().any(|id| id == item_id),
        ),
    ]
}

/// Checks dynamic item production gates for sources the catalog can only index
/// as possibilities, including Mining bonus procs.
pub(crate) fn source_can_produce_item(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    kind: &SourceKind,
    item_id: &str,
) -> bool {
    if matches!(kind, SourceKind::AgilityReward { .. }) {
        // This shared filter has no preview flag. The probe and resolved node
        // enforce the selected unlock mode before costing or running a trial.
        let possible = |preview| {
            select_timed_agility_path(
                catalog,
                profile,
                loadout,
                &mut kind.clone(),
                item_id,
                preview,
            ) != Some(0.0)
        };
        return possible(false) || possible(true);
    }
    if let SourceKind::Gathering {
        skill_id,
        recipe_id,
    } = kind
        && skill_id == "MelvorBase:Mining"
    {
        let Some(recipe) = catalog.mining_recipes.get(recipe_id) else {
            return false;
        };
        if recipe.product.item_id == item_id || !catalog.items.contains_key(item_id) {
            return true;
        }
        let mut ctx = ModifierContext::for_skill(skill_id)
            .with_recipe(recipe_id)
            .with_time_weather(profile.time_weather.clone());
        ctx.category_id = recipe.category.clone();
        ctx.subcategory_id = recipe.subcategory.clone();
        ctx.require_consumable_stock = true;
        populate_profile_bonus_events(&mut ctx, profile, Some(skill_id));

        if recipe.random_products_per_hit.iter().any(|drop| {
            if drop.item_id != item_id {
                return false;
            }
            let item_ctx = ctx.clone().with_item(item_id);
            let [flat, percent] = crate::stats::component_values(
                catalog,
                profile,
                loadout,
                &item_ctx,
                "MelvorBase:MiningAction",
                ["FlatOnHitItemChance", "PercentOnHitItemChance"],
            );
            (drop.chance + flat) * (1.0 + percent) > 0.0
        }) {
            return true;
        }

        let rolls = mining_bonus_rolls(catalog, recipe, item_id);
        if !rolls.iter().any(|(_, applies)| *applies) {
            return false;
        }
        let [bar, stone, essence] = crate::stats::component_values(
            catalog,
            profile,
            loadout,
            &ctx,
            "MelvorBase:MiningAction",
            ["BarItemChance", "StoneItemChance", "EssenceItemChance"],
        );
        return (rolls[0].1 && bar > 0.0)
            || (rolls[1].1 && stone > 0.0)
            || (rolls[2].1 && essence > 0.0);
    }
    if let SourceKind::Passive {
        skill_id,
        recipe_id,
    } = kind
        && skill_id == "MelvorBase:Farming"
        && let Some(r) = catalog.farming_recipes.get(recipe_id)
        && (r.bonuses_when_grown.is_some() || r.product.quantity <= 0)
    {
        return false;
    }
    true
}

/// A recipe can be unlocked while its bonus drop still has no chance of rolling.
/// Explain a zero-yield pin or an automatic bank fallback, never an unlucky trial.
fn mining_shortfall_hint(
    catalog: &GameCatalog,
    req: &ChainRequest,
    node: &ResolvedDagNode,
    name: &str,
) -> Option<String> {
    let fallback = matches!(node.source_kind, SourceKind::UseBankStock);
    if node.is_currency
        || (fallback && bank_is_pinned(req, &node.item_id, node.override_cfg.as_ref()))
        || (!fallback && node.can_produce_target)
    {
        return None;
    }
    let describe = |kind: &SourceKind, kit: &SkillLoadout| {
        let SourceKind::Gathering {
            skill_id,
            recipe_id,
        } = kind
        else {
            return None;
        };
        if skill_id != "MelvorBase:Mining" {
            return None;
        }
        let recipe = catalog.mining_recipes.get(recipe_id)?;
        let (stat, _) = mining_bonus_rolls(catalog, recipe, &node.item_id)
            .into_iter()
            .find(|(_, applies)| *applies)?;
        if source_can_produce_item(catalog, &req.profile, kit, kind, &node.item_id) {
            return None;
        }
        let bonus = match stat {
            "BarItemChance" => "bar",
            "StoneItemChance" => "stone",
            _ => "essence",
        };
        Some(format!(
            "Mining {} has a 0% chance to produce {name} with this setup. Add a Mining bonus that increases the {bonus} drop chance or choose another source.",
            recipe.display_name
        ))
    };
    if !fallback {
        return describe(&node.source_kind, &node.loadout);
    }
    let kit = req.profile.loadout_for_skill("MelvorBase:Mining");
    catalog
        .acquisition_index
        .sources_for_item(&node.item_id, &req.profile, false)
        .iter()
        .find_map(|source| describe(&source.kind, &kit))
}

pub(crate) fn is_repeatable_source(catalog: &GameCatalog, src: &CandidateSource) -> bool {
    match &src.kind {
        SourceKind::UseBankStock
        | SourceKind::QuestReward { .. }
        | SourceKind::MasteryGuildReward { .. } => false,
        SourceKind::Gathering {
            skill_id,
            recipe_id,
        } if skill_id == "MelvorBase:Mining" => catalog.mining_recipes.contains_key(recipe_id),
        SourceKind::Passive {
            skill_id,
            recipe_id,
        } if skill_id == "MelvorBase:Farming" => {
            catalog.farming_recipes.get(recipe_id).is_none_or(|r| {
                r.category != DISABLED_DISTILLERY_CATEGORY
                    && r.bonuses_when_grown.is_none()
                    && r.product.quantity > 0
            })
        }
        SourceKind::ShopPurchase { purchase_id } => catalog
            .shop_purchases
            .get(purchase_id)
            .is_none_or(|sp| sp.default_buy_limit <= 0 || sp.allow_bulk_purchase),
        _ => true,
    }
}

fn is_leaf_farm_source(kind: &SourceKind) -> bool {
    matches!(
        kind,
        SourceKind::Gathering { .. }
            | SourceKind::Passive { .. }
            | SourceKind::CombatDrop { .. }
            | SourceKind::DungeonReward { .. }
            | SourceKind::CombatAreaReward { .. }
            | SourceKind::AgilityReward { .. }
            | SourceKind::SlayerMaster { .. }
    )
}

fn is_consumable_toolbelt_item(catalog: &GameCatalog, item_id: &str) -> bool {
    catalog
        .items
        .get(item_id)
        .and_then(|it| it.capabilities.toolbelt.as_ref())
        .is_some_and(|tb| !tb.consumes_on.is_empty())
}

fn is_consumable_equipment_item(catalog: &GameCatalog, item_id: &str) -> bool {
    catalog
        .items
        .get(item_id)
        .and_then(|it| it.capabilities.equipment.as_ref())
        .is_some_and(|eq| !eq.consumes_on.is_empty())
}

fn collect_toolbelt_access_items(
    catalog: &GameCatalog,
    skill_id: &str,
    reqs: &[Requirement],
    out: &mut BTreeMap<String, u32>,
) {
    for req in reqs {
        if let RequirementKind::ToolbeltItemEquipped {
            skill_id: s,
            item_id,
            quantity,
        } = &req.kind
            && s == skill_id
            && is_consumable_toolbelt_item(catalog, item_id)
        {
            let entry = out.entry(item_id.clone()).or_insert(1);
            *entry = (*entry).max((*quantity).max(1));
        }
    }
}

fn catalog_skill_access_consumable_items(
    catalog: &GameCatalog,
    skill_id: &str,
) -> BTreeMap<String, u32> {
    let mut out = BTreeMap::new();
    if let Some(skill) = catalog.skills.get(skill_id) {
        collect_toolbelt_access_items(catalog, skill_id, &skill.requirements, &mut out);
    }
    match skill_id {
        "MelvorBase:Woodcutting" => {
            for r in catalog.woodcutting_recipes.values() {
                collect_toolbelt_access_items(catalog, skill_id, &r.requirements, &mut out);
                collect_toolbelt_access_items(catalog, skill_id, &r.display_requirements, &mut out);
            }
            for c in catalog.woodcutting_recipe_categories.values() {
                collect_toolbelt_access_items(catalog, skill_id, &c.requirements, &mut out);
            }
        }
        "MelvorBase:Mining" => {
            for r in catalog.mining_recipes.values() {
                collect_toolbelt_access_items(catalog, skill_id, &r.requirements, &mut out);
                collect_toolbelt_access_items(catalog, skill_id, &r.display_requirements, &mut out);
            }
            for c in catalog.mining_recipe_categories.values() {
                collect_toolbelt_access_items(catalog, skill_id, &c.requirements, &mut out);
            }
        }
        "MelvorBase:Fishing" => {
            for r in catalog.fishing_recipes.values() {
                collect_toolbelt_access_items(catalog, skill_id, &r.requirements, &mut out);
                collect_toolbelt_access_items(catalog, skill_id, &r.display_requirements, &mut out);
            }
            for loc in catalog.fishing_locations.values() {
                collect_toolbelt_access_items(catalog, skill_id, &loc.requirements, &mut out);
                collect_toolbelt_access_items(
                    catalog,
                    skill_id,
                    &loc.display_requirements,
                    &mut out,
                );
            }
        }
        "MelvorBase:Thieving" => {
            for r in catalog.thieving_recipes.values() {
                collect_toolbelt_access_items(catalog, skill_id, &r.requirements, &mut out);
                collect_toolbelt_access_items(catalog, skill_id, &r.access_requirements, &mut out);
                collect_toolbelt_access_items(catalog, skill_id, &r.display_requirements, &mut out);
            }
            for loc in catalog.thieving_locations.values() {
                collect_toolbelt_access_items(catalog, skill_id, &loc.requirements, &mut out);
                collect_toolbelt_access_items(
                    catalog,
                    skill_id,
                    &loc.display_requirements,
                    &mut out,
                );
            }
            for d in catalog.thieving_distractions.values() {
                collect_toolbelt_access_items(catalog, skill_id, &d.requirements, &mut out);
            }
        }
        "MelvorBase:Hunting" => {
            for a in catalog.hunting_animals.values() {
                collect_toolbelt_access_items(catalog, skill_id, &a.requirements, &mut out);
                collect_toolbelt_access_items(catalog, skill_id, &a.display_requirements, &mut out);
                collect_toolbelt_access_items(
                    catalog,
                    skill_id,
                    &a.trapless_requirements,
                    &mut out,
                );
            }
            for loc in catalog.hunting_locations.values() {
                collect_toolbelt_access_items(catalog, skill_id, &loc.requirements, &mut out);
                collect_toolbelt_access_items(
                    catalog,
                    skill_id,
                    &loc.display_requirements,
                    &mut out,
                );
            }
        }
        "MelvorBase:Agility" => {
            for c in catalog.agility_courses.values() {
                collect_toolbelt_access_items(catalog, skill_id, &c.requirements, &mut out);
                collect_toolbelt_access_items(catalog, skill_id, &c.display_requirements, &mut out);
            }
            for loc in catalog.agility_locations.values() {
                collect_toolbelt_access_items(catalog, skill_id, &loc.requirements, &mut out);
                collect_toolbelt_access_items(
                    catalog,
                    skill_id,
                    &loc.display_requirements,
                    &mut out,
                );
            }
        }
        "MelvorBase:Astrology" => {
            for c in catalog.astrology_constellations.values() {
                collect_toolbelt_access_items(catalog, skill_id, &c.requirements, &mut out);
                collect_toolbelt_access_items(catalog, skill_id, &c.display_requirements, &mut out);
            }
        }
        "MelvorBase:Cooking" => {
            for r in catalog.cooking_recipes.values() {
                collect_toolbelt_access_items(catalog, skill_id, &r.requirements, &mut out);
                collect_toolbelt_access_items(catalog, skill_id, &r.display_requirements, &mut out);
            }
        }
        "MelvorBase:Herblore" => {
            for r in catalog.herblore_recipes.values() {
                collect_toolbelt_access_items(catalog, skill_id, &r.requirements, &mut out);
                collect_toolbelt_access_items(catalog, skill_id, &r.display_requirements, &mut out);
            }
        }
        "MelvorBase:Firemaking" => {
            for r in catalog.firemaking_recipes.values() {
                collect_toolbelt_access_items(catalog, skill_id, &r.requirements, &mut out);
                collect_toolbelt_access_items(catalog, skill_id, &r.display_requirements, &mut out);
            }
        }
        "MelvorBase:Combat" => {
            for e in catalog.enemies.values() {
                collect_toolbelt_access_items(catalog, skill_id, &e.requirements, &mut out);
                collect_toolbelt_access_items(catalog, skill_id, &e.display_requirements, &mut out);
            }
            for a in catalog.combat_areas.values() {
                collect_toolbelt_access_items(catalog, skill_id, &a.unlock_requirements, &mut out);
                collect_toolbelt_access_items(catalog, skill_id, &a.display_requirements, &mut out);
            }
            for d in catalog.dungeons.values() {
                collect_toolbelt_access_items(catalog, skill_id, &d.unlock_requirements, &mut out);
                collect_toolbelt_access_items(catalog, skill_id, &d.display_requirements, &mut out);
            }
        }
        _ => {
            for r in catalog.artisan_recipes.values() {
                if r.skill_id == skill_id {
                    collect_toolbelt_access_items(catalog, skill_id, &r.requirements, &mut out);
                    collect_toolbelt_access_items(
                        catalog,
                        skill_id,
                        &r.display_requirements,
                        &mut out,
                    );
                }
            }
            for m in catalog.sacrificial_anvil_reward_modes.values() {
                collect_toolbelt_access_items(catalog, skill_id, &m.unlock_requirements, &mut out);
            }
            for m in catalog.astral_offerings_reward_modes.values() {
                collect_toolbelt_access_items(catalog, skill_id, &m.unlock_requirements, &mut out);
            }
        }
    }
    out
}

pub(crate) fn catalog_access_len_fingerprint(catalog: &GameCatalog) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    let mix = |h: &mut u64, v: usize| {
        *h ^= v as u64;
        *h = h.wrapping_mul(0x0100_0000_01b3);
    };
    mix(&mut h, catalog.skills.len());
    mix(&mut h, catalog.items.len());
    mix(&mut h, catalog.equipment_slots.len());
    mix(&mut h, catalog.toolbelt_slots.len());
    mix(&mut h, catalog.enemies.len());
    mix(&mut h, catalog.combat_areas.len());
    mix(&mut h, catalog.dungeons.len());
    mix(&mut h, catalog.slayer_masters.len());
    mix(&mut h, catalog.woodcutting_recipes.len());
    mix(&mut h, catalog.woodcutting_recipe_categories.len());
    mix(&mut h, catalog.mining_recipes.len());
    mix(&mut h, catalog.mining_recipe_categories.len());
    mix(&mut h, catalog.fishing_recipes.len());
    mix(&mut h, catalog.fishing_locations.len());
    mix(&mut h, catalog.thieving_recipes.len());
    mix(&mut h, catalog.thieving_locations.len());
    mix(&mut h, catalog.thieving_distractions.len());
    mix(&mut h, catalog.hunting_animals.len());
    mix(&mut h, catalog.hunting_locations.len());
    mix(&mut h, catalog.agility_courses.len());
    mix(&mut h, catalog.agility_locations.len());
    mix(&mut h, catalog.astrology_constellations.len());
    mix(&mut h, catalog.cooking_recipes.len());
    mix(&mut h, catalog.herblore_recipes.len());
    mix(&mut h, catalog.herblore_potion_groups.len());
    mix(&mut h, catalog.firemaking_recipes.len());
    mix(&mut h, catalog.artisan_recipes.len());
    mix(&mut h, catalog.recipe_categories.len());
    mix(&mut h, catalog.recipe_subcategories.len());
    mix(&mut h, catalog.sacrificial_anvil_reward_modes.len());
    mix(&mut h, catalog.astral_offerings_reward_modes.len());
    mix(&mut h, catalog.farming_recipes.len());
    mix(&mut h, catalog.farming_categories.len());
    mix(&mut h, catalog.grain_mill_recipes.len());
    mix(&mut h, catalog.farming_mill_categories.len());
    mix(&mut h, catalog.ranching_animals.len());
    mix(&mut h, catalog.ranching_categories.len());
    h
}

fn cached_skill_access_consumable_items(
    catalog: &GameCatalog,
    skill_id: &str,
) -> std::sync::Arc<BTreeMap<String, u32>> {
    use rustc_hash::FxHashMap;
    use std::sync::{Arc, OnceLock, RwLock, Weak};
    type AccessCacheEntry = (Weak<()>, u64, FxHashMap<String, Arc<BTreeMap<String, u32>>>);
    static CACHE: OnceLock<RwLock<Vec<AccessCacheEntry>>> = OnceLock::new();
    let lock = CACHE.get_or_init(|| RwLock::new(Vec::new()));
    let id = catalog.identity.downgrade();
    let fp = catalog_access_len_fingerprint(catalog);
    if let Ok(guard) = lock.read()
        && let Some((_, cached_fp, map)) = guard.iter().find(|(w, _, _)| w.ptr_eq(&id))
        && *cached_fp == fp
        && let Some(items) = map.get(skill_id)
    {
        return Arc::clone(items);
    }
    let built = Arc::new(catalog_skill_access_consumable_items(catalog, skill_id));
    let mut guard = match lock.write() {
        Ok(g) => g,
        Err(e) => {
            lock.clear_poison();
            e.into_inner()
        }
    };
    guard.retain(|(w, _, _)| w.strong_count() > 0);
    if let Some((_, cached_fp, map)) = guard.iter_mut().find(|(w, _, _)| w.ptr_eq(&id)) {
        if *cached_fp != fp {
            map.clear();
            *cached_fp = fp;
        }
        map.insert(skill_id.to_owned(), Arc::clone(&built));
    } else {
        let mut map = FxHashMap::default();
        map.insert(skill_id.to_owned(), Arc::clone(&built));
        guard.push((id, fp, map));
    }
    built
}

fn is_permanent_owned_item(catalog: &GameCatalog, item_id: &str) -> bool {
    let Some(item) = catalog.items.get(item_id) else {
        return true;
    };
    !is_consumable_toolbelt_item(catalog, item_id)
        && !is_consumable_equipment_item(catalog, item_id)
        && item.capabilities.food.is_none()
        && item.capabilities.fishing_bait.is_none()
        && item.capabilities.hunting_trap.is_none()
        && item
            .capabilities
            .equipment
            .as_ref()
            .is_none_or(|eq| eq.ammo_type.is_none())
}

fn promote_bare_ammo_to_self_sustain(catalog: &GameCatalog, loadout: &mut SkillLoadout) {
    if loadout.ammo.as_ref().is_some_and(|a| a.enabled) {
        return;
    }
    let bare_ammo = loadout
        .equipment
        .get("MelvorBase:Ammo")
        .cloned()
        .or_else(|| {
            let wid = loadout.equipment.get("MelvorBase:Weapon")?;
            let it = catalog.items.get(wid)?;
            let req_ammo = it
                .capabilities
                .weapon
                .as_ref()?
                .required_ammo_type
                .as_deref()?;
            let eq_ammo = it.capabilities.equipment.as_ref()?.ammo_type.as_deref()?;
            (req_ammo == eq_ammo).then(|| wid.clone())
        });
    if let Some(ammo_id) = bare_ammo {
        if loadout.extra_consumables.values().any(|c| {
            c.enabled && c.item_id == ammo_id && c.depletion_mode != DepletionMode::Deplete
        }) {
            return;
        }
        loadout.ammo = Some(ConsumableSlotConfig::new(
            ammo_id,
            DepletionMode::SelfSustain,
        ));
    }
}

pub(crate) fn food_has_passive_bonuses(catalog: &GameCatalog, item_id: &str) -> bool {
    catalog
        .items
        .get(item_id)
        .and_then(|it| it.capabilities.food.as_ref())
        .is_some_and(|fd| fd.bonuses.is_some() || fd.bonuses_component.is_some())
}

/// Cycle-safe memoized transitive reachability checker for unlocked repeatable sources
/// (excluding `UseBankStock`, `QuestReward`, and `MasteryGuildReward`).
#[derive(Default)]
pub(crate) struct ReachableSourceCache {
    items: rustc_hash::FxHashMap<String, bool>,
    currencies: rustc_hash::FxHashMap<String, bool>,
    promoted_food: rustc_hash::FxHashMap<(Option<String>, Option<String>, String), bool>,
}

impl ReachableSourceCache {
    pub(crate) fn has_repeatable_item_source(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        item_id: &str,
    ) -> bool {
        let mut visiting_items = BTreeSet::new();
        let mut visiting_currencies = BTreeSet::new();
        self.check_item(
            catalog,
            profile,
            item_id,
            None,
            &mut visiting_items,
            &mut visiting_currencies,
        )
        .0
    }

    pub(crate) fn has_repeatable_currency_source(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        currency_id: &str,
    ) -> bool {
        let mut visiting_items = BTreeSet::new();
        let mut visiting_currencies = BTreeSet::new();
        self.check_currency(
            catalog,
            profile,
            currency_id,
            None,
            &mut visiting_items,
            &mut visiting_currencies,
        )
        .0
    }

    /// Checks whether `food_id` remains transitively reachable if its `Deplete` slot on
    /// `(skill_id, enemy_id)` is promoted to `SelfSustain` (without polluting `self.items` or
    /// `self.currencies` with promoted-food assumptions).
    pub(crate) fn has_repeatable_promoted_bonus_food_source(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        skill_id: Option<&str>,
        enemy_id: Option<&str>,
        food_id: &str,
    ) -> bool {
        let key = (
            skill_id.map(str::to_string),
            enemy_id.map(str::to_string),
            food_id.to_string(),
        );
        if let Some(&cached) = self.promoted_food.get(&key) {
            return cached;
        }
        let mut local = Self::default();
        let mut visiting_items = BTreeSet::new();
        let mut visiting_currencies = BTreeSet::new();
        let reachable = local
            .check_item(
                catalog,
                profile,
                food_id,
                Some((skill_id, enemy_id, food_id)),
                &mut visiting_items,
                &mut visiting_currencies,
            )
            .0;
        self.promoted_food.insert(key, reachable);
        reachable
    }

    /// Checks whether `item_id` has an unlocked repeatable source avoiding `avoid_items`,
    /// `avoid_sources`, and `extra_avoid_source`. Returns `(reachable, hit_avoid)`.
    #[allow(clippy::too_many_arguments)]
    fn item_avoiding_cycle_status(
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        item_id: &str,
        avoid_items: &[String],
        avoid_sources: &[String],
        extra_avoid_source: Option<&str>,
        preview_locked: bool,
        displace_global_buffs: Option<bool>,
        checks: Option<&mut contexts::Checks>,
    ) -> (bool, bool) {
        let mut state = AvoidingReachability::new(
            avoid_items,
            avoid_sources,
            extra_avoid_source,
            preview_locked,
            displace_global_buffs,
            false,
        );
        let (reachable, _cyc, hit_avoid) =
            state.check_item(catalog, profile, item_id, checks, None);
        (reachable, hit_avoid)
    }

    /// Finds one acyclic repeatable witness `(used_items, used_sources)` producing `item_id`
    /// while avoiding `avoid_items`, `avoid_sources`, and `extra_avoid_source`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn find_repeatable_item_witness_avoiding(
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        item_id: &str,
        avoid_items: &[String],
        avoid_sources: &[String],
        extra_avoid_source: Option<&str>,
        preview_locked: bool,
        displace_global_buffs: Option<bool>,
    ) -> Option<(Vec<String>, Vec<String>)> {
        let mut state = AvoidingReachability::new(
            avoid_items,
            avoid_sources,
            extra_avoid_source,
            preview_locked,
            displace_global_buffs,
            true,
        );
        let mut witness = (Vec::new(), Vec::new());
        let (reachable, _cyc, _hit_avoid) =
            state.check_item(catalog, profile, item_id, None, Some(&mut witness));
        reachable.then_some(witness)
    }

    fn check_item(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        item_id: &str,
        forced_skill_food: Option<(Option<&str>, Option<&str>, &str)>,
        visiting_items: &mut BTreeSet<String>,
        visiting_currencies: &mut BTreeSet<String>,
    ) -> (bool, bool) {
        if let Some(&cached) = self.items.get(item_id) {
            return (cached, false);
        }
        if !visiting_items.insert(item_id.to_string()) {
            return (false, true);
        }
        let sources = catalog
            .acquisition_index
            .sources_for_item(item_id, profile, false);
        let (reachable, any_cycle) = self.check_candidate_list(
            catalog,
            profile,
            &sources,
            Some(item_id),
            forced_skill_food,
            visiting_items,
            visiting_currencies,
        );
        visiting_items.remove(item_id);
        if reachable {
            self.items.insert(item_id.to_string(), true);
            (true, false)
        } else if !any_cycle {
            self.items.insert(item_id.to_string(), false);
            (false, false)
        } else {
            (false, true)
        }
    }

    fn check_currency(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        currency_id: &str,
        forced_skill_food: Option<(Option<&str>, Option<&str>, &str)>,
        visiting_items: &mut BTreeSet<String>,
        visiting_currencies: &mut BTreeSet<String>,
    ) -> (bool, bool) {
        if is_gp_currency(currency_id) {
            return (true, false);
        }
        if let Some(&cached) = self.currencies.get(currency_id) {
            return (cached, false);
        }
        if !visiting_currencies.insert(currency_id.to_string()) {
            return (false, true);
        }
        let sources = catalog
            .acquisition_index
            .sources_for_currency(currency_id, profile, false);
        let (reachable, any_cycle) = self.check_candidate_list(
            catalog,
            profile,
            &sources,
            None,
            forced_skill_food,
            visiting_items,
            visiting_currencies,
        );
        visiting_currencies.remove(currency_id);
        if reachable {
            self.currencies.insert(currency_id.to_string(), true);
            (true, false)
        } else if !any_cycle {
            self.currencies.insert(currency_id.to_string(), false);
            (false, false)
        } else {
            (false, true)
        }
    }

    fn check_costs(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        costs: &CostBundle,
        forced_skill_food: Option<(Option<&str>, Option<&str>, &str)>,
        visiting_items: &mut BTreeSet<String>,
        visiting_currencies: &mut BTreeSet<String>,
    ) -> (bool, bool) {
        let mut hit_cycle = false;
        for iq in &costs.items {
            if iq.quantity <= 0 {
                continue;
            }
            let (ok, cyc) = self.check_item(
                catalog,
                profile,
                &iq.item_id,
                forced_skill_food,
                visiting_items,
                visiting_currencies,
            );
            if !ok {
                if !cyc {
                    return (false, false);
                }
                hit_cycle = true;
            }
        }
        for cq in &costs.currencies {
            if cq.quantity <= 0 || is_gp_currency(&cq.currency_id) {
                continue;
            }
            let (ok, cyc) = self.check_currency(
                catalog,
                profile,
                &cq.currency_id,
                forced_skill_food,
                visiting_items,
                visiting_currencies,
            );
            if !ok {
                if !cyc {
                    return (false, false);
                }
                hit_cycle = true;
            }
        }
        if hit_cycle {
            (false, true)
        } else {
            (true, false)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_reward_mode_reachable(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        skill_id: &str,
        reward_mode_id: &str,
        item_id: &str,
        forced_skill_food: Option<(Option<&str>, Option<&str>, &str)>,
        visiting_items: &mut BTreeSet<String>,
        visiting_currencies: &mut BTreeSet<String>,
    ) -> (bool, bool) {
        let (allowed, disallowed, astral_rewards) =
            if let Some(mode) = catalog.sacrificial_anvil_reward_modes.get(reward_mode_id) {
                if mode.collectable_weight <= 0.0
                    || !mode
                        .collectables
                        .iter()
                        .any(|drop| drop.item_id == item_id && drop.weight > 0.0)
                {
                    return (false, false);
                }
                (&mode.allowed_categories, &mode.disallowed_categories, None)
            } else if let Some(mode) = catalog.astral_offerings_reward_modes.get(reward_mode_id) {
                (
                    &mode.allowed_categories,
                    &mode.disallowed_categories,
                    Some(&mode.rewards),
                )
            } else {
                return (false, false);
            };

        let mut any_cycle = false;
        let lookup = catalog.acquisition_index.lookup();
        for recipe in catalog.artisan_recipes.values() {
            if recipe.skill_id != skill_id
                || !crate::skills::artisan::category_allowed(
                    recipe.category.as_deref(),
                    allowed,
                    disallowed,
                )
                || recipe
                    .ingredients
                    .items
                    .iter()
                    .any(|item| item.item_id == item_id && item.quantity > 0)
                || !astral_rewards.is_none_or(|rewards| {
                    let level = crate::skills::artisan::reward_recipe_level(recipe);
                    rewards.iter().any(|reward| {
                        reward.item_id == item_id
                            && (reward.min_level..=reward.max_level).contains(&level)
                    })
                })
            {
                continue;
            }
            if !evaluate_requirements_with_lookup(
                &catalog.effective_artisan_recipe_requirements(recipe),
                profile,
                lookup,
            )
            .is_unlocked()
            {
                continue;
            }
            let (ok, cyc) = self.check_costs(
                catalog,
                profile,
                &recipe.ingredients,
                forced_skill_food,
                visiting_items,
                visiting_currencies,
            );
            if ok {
                return (true, false);
            }
            any_cycle |= cyc;
        }
        (false, any_cycle)
    }

    fn check_source_deps_with_opts(
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        src: &CandidateSource,
        target_item_id: Option<&str>,
        preview_locked: bool,
        displace_global_buffs: Option<bool>,
        forced_skill_food: Option<(Option<&str>, Option<&str>, &str)>,
    ) -> Option<(Vec<String>, Vec<String>, bool)> {
        if (!preview_locked && !src.status.is_unlocked()) || !is_repeatable_source(catalog, src) {
            return None;
        }
        if !preview_locked
            && let Some(pt) = source_kind_to_passive_target(&src.kind, target_item_id)
            && !slots::has_usable_passive_slot(catalog, profile, &pt, displace_global_buffs)
        {
            return None;
        }
        let loadout = match &src.kind {
            SourceKind::CombatDrop { enemy_id, .. } => profile.loadout_for_enemy(enemy_id),
            SourceKind::DungeonReward { .. }
            | SourceKind::CombatAreaReward { .. }
            | SourceKind::SlayerMaster { .. } => profile.loadout_for_skill("MelvorBase:Combat"),
            _ => src
                .skill_id
                .as_deref()
                .map(|s| profile.loadout_for_skill(s))
                .unwrap_or_default(),
        };
        let is_reward_mode = matches!(src.kind, SourceKind::RewardMode { .. });
        if let Some(tid) = target_item_id {
            match &src.kind {
                SourceKind::AgilityReward { .. } => {
                    if select_timed_agility_path(
                        catalog,
                        profile,
                        &loadout,
                        &mut src.kind.clone(),
                        tid,
                        preview_locked,
                    ) == Some(0.0)
                    {
                        return None;
                    }
                }
                SourceKind::RewardMode { .. } => {}
                _ => {
                    if !source_can_produce_item(catalog, profile, &loadout, &src.kind, tid) {
                        return None;
                    }
                }
            }
        }
        let costs = source_direct_costs(catalog, &src.kind);
        let mut req_items: Vec<String> = costs
            .items
            .into_iter()
            .filter(|iq| iq.quantity > 0)
            .map(|iq| iq.item_id)
            .collect();
        let req_currencies: Vec<String> = costs
            .currencies
            .into_iter()
            .filter(|cq| cq.quantity > 0 && !is_gp_currency(&cq.currency_id))
            .map(|cq| cq.currency_id)
            .collect();
        let req_access =
            access::source_required_access_consumables(catalog, profile, &loadout, &src.kind, true);
        req_items.extend(req_access.into_iter().map(|acc| acc.item_id));
        if can_take_damage(&src.kind) {
            let mut push_food = |lo: &SkillLoadout| {
                if let Some(f) = lo.food.as_ref()
                    && f.enabled
                    && food_has_passive_bonuses(catalog, &f.item_id)
                    && f.depletion_mode == DepletionMode::SelfSustain
                    && !req_items.iter().any(|x| x == &f.item_id)
                {
                    req_items.push(f.item_id.clone());
                }
            };
            push_food(&loadout);
            if let SourceKind::SlayerMaster { master_id } = &src.kind
                && let Some(master) = catalog.slayer_masters.get(master_id)
            {
                let pool = crate::combat::slayer::slayer_supply_pool(
                    catalog,
                    profile,
                    master,
                    preview_locked,
                );
                for (eid, _) in pool {
                    if let Some(elo) = profile.slayer_preferences.enemy_loadouts.get(&eid) {
                        push_food(elo);
                    }
                }
            }
            if let Some((forced_skill, forced_enemy, forced_food_id)) = forced_skill_food
                && food_has_passive_bonuses(catalog, forced_food_id)
                && !req_items.iter().any(|x| x == forced_food_id)
            {
                let inherits = match &src.kind {
                    SourceKind::CombatDrop { enemy_id, .. } => {
                        forced_enemy == Some(enemy_id.as_str())
                            || (forced_enemy.is_none()
                                && forced_skill == Some("MelvorBase:Combat")
                                && !profile
                                    .slayer_preferences
                                    .enemy_loadouts
                                    .contains_key(enemy_id))
                    }
                    SourceKind::DungeonReward { .. }
                    | SourceKind::CombatAreaReward { .. }
                    | SourceKind::SlayerMaster { .. } => {
                        forced_enemy.is_none() && forced_skill == Some("MelvorBase:Combat")
                    }
                    _ => {
                        forced_enemy.is_none()
                            && src.skill_id.as_deref().is_some()
                            && src.skill_id.as_deref() == forced_skill
                    }
                };
                if inherits {
                    req_items.push(forced_food_id.to_string());
                }
            }
        }
        Some((req_items, req_currencies, is_reward_mode))
    }

    #[allow(clippy::too_many_arguments)]
    fn check_candidate_list(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        sources: &[CandidateSource],
        target_item_id: Option<&str>,
        forced_skill_food: Option<(Option<&str>, Option<&str>, &str)>,
        visiting_items: &mut BTreeSet<String>,
        visiting_currencies: &mut BTreeSet<String>,
    ) -> (bool, bool) {
        let mut any_cycle = false;
        for src in sources {
            let Some((req_items, req_currencies, is_reward_mode)) =
                Self::check_source_deps_with_opts(
                    catalog,
                    profile,
                    src,
                    target_item_id,
                    false,
                    None,
                    forced_skill_food,
                )
            else {
                continue;
            };
            let mut src_cycle = false;
            if is_reward_mode
                && let Some(tid) = target_item_id
                && let SourceKind::RewardMode {
                    skill_id,
                    reward_mode_id,
                } = &src.kind
            {
                let (ok, cyc) = self.check_reward_mode_reachable(
                    catalog,
                    profile,
                    skill_id,
                    reward_mode_id,
                    tid,
                    forced_skill_food,
                    visiting_items,
                    visiting_currencies,
                );
                if !ok {
                    any_cycle |= cyc;
                    continue;
                }
            }
            let mut definite_fail = false;
            for item_id in &req_items {
                let (ok, cyc) = self.check_item(
                    catalog,
                    profile,
                    item_id,
                    forced_skill_food,
                    visiting_items,
                    visiting_currencies,
                );
                if !ok {
                    if !cyc {
                        definite_fail = true;
                        break;
                    }
                    src_cycle = true;
                }
            }
            if definite_fail {
                continue;
            }
            for curr_id in &req_currencies {
                let (ok, cyc) = self.check_currency(
                    catalog,
                    profile,
                    curr_id,
                    forced_skill_food,
                    visiting_items,
                    visiting_currencies,
                );
                if !ok {
                    if !cyc {
                        definite_fail = true;
                        break;
                    }
                    src_cycle = true;
                }
            }
            if definite_fail {
                continue;
            }
            if src_cycle {
                any_cycle = true;
            } else {
                return (true, false);
            }
        }
        (false, any_cycle)
    }
}

struct AvoidingReachability<'a> {
    avoid_items: &'a [String],
    avoid_sources: &'a [String],
    extra_avoid_source: Option<&'a str>,
    preview_locked: bool,
    displace_global_buffs: Option<bool>,
    witness_mode: bool,
    items: rustc_hash::FxHashMap<String, (bool, bool)>,
    currencies: rustc_hash::FxHashMap<String, (bool, bool)>,
    item_witness: rustc_hash::FxHashMap<String, (Vec<String>, Vec<String>)>,
    curr_witness: rustc_hash::FxHashMap<String, (Vec<String>, Vec<String>)>,
    failed_no_cyc_items: rustc_hash::FxHashMap<String, bool>,
    failed_no_cyc_currencies: rustc_hash::FxHashMap<String, bool>,
    visiting_items: BTreeSet<String>,
    visiting_currencies: BTreeSet<String>,
}

impl<'a> AvoidingReachability<'a> {
    fn new(
        avoid_items: &'a [String],
        avoid_sources: &'a [String],
        extra_avoid_source: Option<&'a str>,
        preview_locked: bool,
        displace_global_buffs: Option<bool>,
        witness_mode: bool,
    ) -> Self {
        Self {
            avoid_items,
            avoid_sources,
            extra_avoid_source,
            preview_locked,
            displace_global_buffs,
            witness_mode,
            items: rustc_hash::FxHashMap::default(),
            currencies: rustc_hash::FxHashMap::default(),
            item_witness: rustc_hash::FxHashMap::default(),
            curr_witness: rustc_hash::FxHashMap::default(),
            failed_no_cyc_items: rustc_hash::FxHashMap::default(),
            failed_no_cyc_currencies: rustc_hash::FxHashMap::default(),
            visiting_items: BTreeSet::new(),
            visiting_currencies: BTreeSet::new(),
        }
    }

    fn is_avoided_source(&self, source_id: &str) -> bool {
        self.extra_avoid_source == Some(source_id)
            || self.avoid_sources.iter().any(|s| s == source_id)
    }

    fn check_item(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        item_id: &str,
        mut checks: Option<&mut contexts::Checks>,
        mut witness: Option<&mut (Vec<String>, Vec<String>)>,
    ) -> (bool, bool, bool) {
        if let Some(t) = &mut checks {
            t.item(item_id);
        }
        if self.avoid_items.iter().any(|a| a == item_id) {
            return (false, false, true);
        }
        if checks.is_none()
            && !self.witness_mode
            && let Some(&(ok, hit_avoid)) = self.items.get(item_id)
        {
            return (ok, false, hit_avoid);
        }
        if checks.is_none() && self.witness_mode {
            if let Some((wi, ws)) = self.item_witness.get(item_id) {
                if let Some(out) = witness.as_deref_mut() {
                    extend_unique_strs(&mut out.0, wi);
                    extend_unique_strs(&mut out.1, ws);
                }
                return (true, false, false);
            }
            if let Some(&hit_avoid) = self.failed_no_cyc_items.get(item_id) {
                return (false, false, hit_avoid);
            }
        }
        if !self.visiting_items.insert(item_id.to_string()) {
            return (false, true, false);
        }
        let sources =
            catalog
                .acquisition_index
                .sources_for_item(item_id, profile, self.preview_locked);
        let mut local_w = self.witness_mode.then(|| (Vec::new(), Vec::new()));
        let (reachable, any_cycle, any_avoid) = self.check_candidate_list(
            catalog,
            profile,
            &sources,
            Some(item_id),
            checks.as_deref_mut(),
            local_w.as_mut(),
        );
        self.visiting_items.remove(item_id);
        if reachable {
            if let Some(mut sub) = local_w {
                push_unique_str(&mut sub.0, item_id);
                if let Some(out) = witness {
                    extend_unique_strs(&mut out.0, &sub.0);
                    extend_unique_strs(&mut out.1, &sub.1);
                }
                if checks.is_none() {
                    self.item_witness.insert(item_id.to_string(), sub);
                }
            } else if checks.is_none() {
                self.items.insert(item_id.to_string(), (true, false));
            }
            (true, false, false)
        } else if !any_cycle {
            if checks.is_none() {
                if self.witness_mode {
                    self.failed_no_cyc_items
                        .insert(item_id.to_string(), any_avoid);
                } else {
                    self.items.insert(item_id.to_string(), (false, any_avoid));
                }
            }
            (false, false, any_avoid)
        } else {
            (false, true, any_avoid)
        }
    }

    fn check_currency(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        currency_id: &str,
        mut checks: Option<&mut contexts::Checks>,
        mut witness: Option<&mut (Vec<String>, Vec<String>)>,
    ) -> (bool, bool, bool) {
        if is_gp_currency(currency_id) {
            return (true, false, false);
        }
        if let Some(t) = &mut checks {
            t.item(currency_id);
        }
        if self.avoid_items.iter().any(|a| a == currency_id) {
            return (false, false, true);
        }
        if checks.is_none()
            && !self.witness_mode
            && let Some(&(ok, hit_avoid)) = self.currencies.get(currency_id)
        {
            return (ok, false, hit_avoid);
        }
        if checks.is_none() && self.witness_mode {
            if let Some((wi, ws)) = self.curr_witness.get(currency_id) {
                if let Some(out) = witness.as_deref_mut() {
                    extend_unique_strs(&mut out.0, wi);
                    extend_unique_strs(&mut out.1, ws);
                }
                return (true, false, false);
            }
            if let Some(&hit_avoid) = self.failed_no_cyc_currencies.get(currency_id) {
                return (false, false, hit_avoid);
            }
        }
        if !self.visiting_currencies.insert(currency_id.to_string()) {
            return (false, true, false);
        }
        let sources = catalog.acquisition_index.sources_for_currency(
            currency_id,
            profile,
            self.preview_locked,
        );
        let mut local_w = self.witness_mode.then(|| (Vec::new(), Vec::new()));
        let (reachable, any_cycle, any_avoid) = self.check_candidate_list(
            catalog,
            profile,
            &sources,
            None,
            checks.as_deref_mut(),
            local_w.as_mut(),
        );
        self.visiting_currencies.remove(currency_id);
        if reachable {
            if let Some(mut sub) = local_w {
                push_unique_str(&mut sub.0, currency_id);
                if let Some(out) = witness {
                    extend_unique_strs(&mut out.0, &sub.0);
                    extend_unique_strs(&mut out.1, &sub.1);
                }
                if checks.is_none() {
                    self.curr_witness.insert(currency_id.to_string(), sub);
                }
            } else if checks.is_none() {
                self.currencies
                    .insert(currency_id.to_string(), (true, false));
            }
            (true, false, false)
        } else if !any_cycle {
            if checks.is_none() {
                if self.witness_mode {
                    self.failed_no_cyc_currencies
                        .insert(currency_id.to_string(), any_avoid);
                } else {
                    self.currencies
                        .insert(currency_id.to_string(), (false, any_avoid));
                }
            }
            (false, false, any_avoid)
        } else {
            (false, true, any_avoid)
        }
    }

    fn check_costs(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        costs: &CostBundle,
        mut checks: Option<&mut contexts::Checks>,
        mut witness: Option<&mut (Vec<String>, Vec<String>)>,
    ) -> (bool, bool, bool) {
        let mut hit_cycle = false;
        let mut hit_avoid = false;
        for iq in &costs.items {
            if iq.quantity <= 0 {
                continue;
            }
            let (ok, cyc, av) = self.check_item(
                catalog,
                profile,
                &iq.item_id,
                checks.as_deref_mut(),
                witness.as_deref_mut(),
            );
            if !ok {
                if !cyc && !av {
                    return (false, false, false);
                }
                hit_cycle |= cyc;
                hit_avoid |= av;
            }
        }
        for cq in &costs.currencies {
            if cq.quantity <= 0 || is_gp_currency(&cq.currency_id) {
                continue;
            }
            let (ok, cyc, av) = self.check_currency(
                catalog,
                profile,
                &cq.currency_id,
                checks.as_deref_mut(),
                witness.as_deref_mut(),
            );
            if !ok {
                if !cyc && !av {
                    return (false, false, false);
                }
                hit_cycle |= cyc;
                hit_avoid |= av;
            }
        }
        if hit_cycle || hit_avoid {
            (false, hit_cycle, hit_avoid)
        } else {
            (true, false, false)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_reward_mode_reachable(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        skill_id: &str,
        reward_mode_id: &str,
        item_id: &str,
        mut checks: Option<&mut contexts::Checks>,
        mut witness: Option<&mut (Vec<String>, Vec<String>)>,
    ) -> (bool, bool, bool) {
        let (allowed, disallowed, astral_rewards) =
            if let Some(mode) = catalog.sacrificial_anvil_reward_modes.get(reward_mode_id) {
                if mode.collectable_weight <= 0.0
                    || !mode
                        .collectables
                        .iter()
                        .any(|drop| drop.item_id == item_id && drop.weight > 0.0)
                {
                    return (false, false, false);
                }
                (&mode.allowed_categories, &mode.disallowed_categories, None)
            } else if let Some(mode) = catalog.astral_offerings_reward_modes.get(reward_mode_id) {
                (
                    &mode.allowed_categories,
                    &mode.disallowed_categories,
                    Some(&mode.rewards),
                )
            } else {
                return (false, false, false);
            };

        let mut any_cycle = false;
        let mut any_avoid = false;
        let lookup = catalog.acquisition_index.lookup();
        for recipe in catalog.artisan_recipes.values() {
            if recipe.skill_id != skill_id
                || !crate::skills::artisan::category_allowed(
                    recipe.category.as_deref(),
                    allowed,
                    disallowed,
                )
                || recipe
                    .ingredients
                    .items
                    .iter()
                    .any(|item| item.item_id == item_id && item.quantity > 0)
                || !astral_rewards.is_none_or(|rewards| {
                    let level = crate::skills::artisan::reward_recipe_level(recipe);
                    rewards.iter().any(|reward| {
                        reward.item_id == item_id
                            && (reward.min_level..=reward.max_level).contains(&level)
                    })
                })
            {
                continue;
            }
            if !self.preview_locked
                && !evaluate_requirements_with_lookup(
                    &catalog.effective_artisan_recipe_requirements(recipe),
                    profile,
                    lookup,
                )
                .is_unlocked()
            {
                continue;
            }
            let saved = witness.as_ref().map(|w| (w.0.len(), w.1.len()));
            let (ok, cyc, av) = self.check_costs(
                catalog,
                profile,
                &recipe.ingredients,
                checks.as_deref_mut(),
                witness.as_deref_mut(),
            );
            if ok {
                return (true, false, false);
            }
            if let (Some((wi_len, ws_len)), Some(w)) = (saved, witness.as_deref_mut()) {
                w.0.truncate(wi_len);
                w.1.truncate(ws_len);
            }
            if cyc || av {
                any_cycle |= cyc;
                any_avoid |= av;
            }
        }
        (false, any_cycle, any_avoid)
    }

    fn check_candidate_list(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        sources: &[CandidateSource],
        target_item_id: Option<&str>,
        mut checks: Option<&mut contexts::Checks>,
        mut witness: Option<&mut (Vec<String>, Vec<String>)>,
    ) -> (bool, bool, bool) {
        let mut any_cycle = false;
        let mut any_avoid = false;
        for src in sources {
            if let Some(t) = &mut checks {
                t.source(&src.source_id);
            }
            if self.is_avoided_source(&src.source_id) {
                any_avoid = true;
                continue;
            }
            let Some((req_items, req_currencies, is_reward_mode)) =
                ReachableSourceCache::check_source_deps_with_opts(
                    catalog,
                    profile,
                    src,
                    target_item_id,
                    self.preview_locked,
                    self.displace_global_buffs,
                    None,
                )
            else {
                continue;
            };
            let saved = witness.as_ref().map(|w| (w.0.len(), w.1.len()));
            let mut src_cycle = false;
            let mut src_avoid = false;
            let mut definite_fail = false;
            if is_reward_mode
                && let Some(tid) = target_item_id
                && let SourceKind::RewardMode {
                    skill_id,
                    reward_mode_id,
                } = &src.kind
            {
                let (ok, cyc, av) = self.check_reward_mode_reachable(
                    catalog,
                    profile,
                    skill_id,
                    reward_mode_id,
                    tid,
                    checks.as_deref_mut(),
                    witness.as_deref_mut(),
                );
                if !ok {
                    if !cyc && !av {
                        if let (Some((wi_len, ws_len)), Some(w)) = (saved, witness.as_deref_mut()) {
                            w.0.truncate(wi_len);
                            w.1.truncate(ws_len);
                        }
                        continue;
                    }
                    src_cycle |= cyc;
                    src_avoid |= av;
                }
            }
            for item_id in &req_items {
                let (ok, cyc, av) = self.check_item(
                    catalog,
                    profile,
                    item_id,
                    checks.as_deref_mut(),
                    witness.as_deref_mut(),
                );
                if !ok {
                    if !cyc && !av {
                        definite_fail = true;
                        break;
                    }
                    src_cycle |= cyc;
                    src_avoid |= av;
                }
            }
            if !definite_fail {
                for curr_id in &req_currencies {
                    let (ok, cyc, av) = self.check_currency(
                        catalog,
                        profile,
                        curr_id,
                        checks.as_deref_mut(),
                        witness.as_deref_mut(),
                    );
                    if !ok {
                        if !cyc && !av {
                            definite_fail = true;
                            break;
                        }
                        src_cycle |= cyc;
                        src_avoid |= av;
                    }
                }
            }
            if definite_fail {
                if let (Some((wi_len, ws_len)), Some(w)) = (saved, witness.as_deref_mut()) {
                    w.0.truncate(wi_len);
                    w.1.truncate(ws_len);
                }
                continue;
            }
            if src_cycle || src_avoid {
                if let (Some((wi_len, ws_len)), Some(w)) = (saved, witness.as_deref_mut()) {
                    w.0.truncate(wi_len);
                    w.1.truncate(ws_len);
                }
                any_cycle |= src_cycle;
                any_avoid |= src_avoid;
                continue;
            }
            if let Some(w) = witness.as_deref_mut() {
                push_unique_str(&mut w.1, &src.source_id);
            }
            return (true, false, false);
        }
        (false, any_cycle, any_avoid)
    }
}

fn sanitize_loadout_fields_no_bank(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &mut SkillLoadout,
    reach_cache: &mut ReachableSourceCache,
    bonus_food_check_ctx: Option<(Option<&str>, Option<&str>)>,
    keep_as_self_sustain: impl Fn(&str) -> Option<Option<u64>>,
) -> Option<String> {
    // 1. Potion slot
    let potion_action = loadout.potion.as_ref().and_then(|cfg| {
        if cfg.depletion_mode != DepletionMode::Deplete {
            return None;
        }
        if cfg.enabled
            && let Some(qty_override) = keep_as_self_sustain(&cfg.item_id)
        {
            Some((Some(qty_override), cfg.item_id.clone()))
        } else {
            Some((None, cfg.item_id.clone()))
        }
    });
    if let Some((promote, item_id)) = potion_action {
        if let Some(qty_override) = promote {
            if let Some(cfg) = loadout.potion.as_mut() {
                cfg.depletion_mode = DepletionMode::SelfSustain;
                cfg.quantity_override = qty_override;
            }
        } else {
            loadout.toolbelt.retain(|_, id| id != &item_id);
            loadout.potion = None;
        }
    }

    // 2. Extra consumables
    let mut remove_extra = Vec::new();
    let mut remove_tb_slots = Vec::new();
    let mut remove_eq_slots = Vec::new();
    for (slot_id, cfg) in &mut loadout.extra_consumables {
        if cfg.depletion_mode != DepletionMode::Deplete {
            continue;
        }
        if cfg.enabled
            && let Some(qty_override) = keep_as_self_sustain(&cfg.item_id)
        {
            cfg.depletion_mode = DepletionMode::SelfSustain;
            cfg.quantity_override = qty_override;
        } else {
            if loadout.toolbelt.get(slot_id) == Some(&cfg.item_id) {
                remove_tb_slots.push(slot_id.clone());
            }
            if loadout.equipment.get(slot_id) == Some(&cfg.item_id) {
                remove_eq_slots.push(slot_id.clone());
            }
            remove_extra.push(slot_id.clone());
        }
    }
    for slot_id in remove_extra {
        loadout.extra_consumables.remove(&slot_id);
    }
    for slot_id in remove_tb_slots {
        loadout.toolbelt.remove(&slot_id);
    }
    for slot_id in remove_eq_slots {
        loadout.equipment.remove(&slot_id);
    }

    // 3. Bare consumable toolbelt entries not covered by `potion` or `extra_consumables`
    let bare_tb: Vec<(String, String)> = loadout
        .toolbelt
        .iter()
        .filter(|(slot_id, item_id)| {
            loadout
                .potion
                .as_ref()
                .is_none_or(|p| p.item_id != **item_id)
                && !loadout.extra_consumables.contains_key(*slot_id)
                && !loadout
                    .extra_consumables
                    .values()
                    .any(|c| c.item_id == **item_id)
                && is_consumable_toolbelt_item(catalog, item_id)
        })
        .map(|(s, id)| (s.clone(), id.clone()))
        .collect();
    for (slot_id, item_id) in bare_tb {
        if let Some(qty_override) = keep_as_self_sustain(&item_id) {
            let mut cfg = ConsumableSlotConfig::new(item_id, DepletionMode::SelfSustain);
            cfg.quantity_override = qty_override;
            loadout.extra_consumables.insert(slot_id, cfg);
        } else {
            loadout.toolbelt.remove(&slot_id);
        }
    }

    // 4. Bare consumable equipment entries (non-ammo, e.g. lit lanterns)
    let bare_eq: Vec<String> = loadout
        .equipment
        .iter()
        .filter(|(slot_id, item_id)| {
            slot_id.as_str() != "MelvorBase:Ammo"
                && is_consumable_equipment_item(catalog, item_id)
                && catalog
                    .items
                    .get(*item_id)
                    .and_then(|it| it.capabilities.equipment.as_ref())
                    .is_none_or(|eq| eq.ammo_type.is_none())
                && loadout.ammo.as_ref().is_none_or(|a| a.item_id != **item_id)
                && !loadout.extra_consumables.contains_key(*slot_id)
                && !loadout
                    .extra_consumables
                    .values()
                    .any(|c| c.item_id == **item_id)
        })
        .map(|(s, _)| s.clone())
        .collect();
    for slot_id in bare_eq {
        loadout.equipment.remove(&slot_id);
    }

    // 5. Bait / trap / food / ammo / runes / prayers
    if loadout
        .bait
        .as_ref()
        .is_some_and(|b| b.depletion_mode == DepletionMode::Deplete)
    {
        loadout.bait = None;
    }
    for slot in [&mut loadout.trap, &mut loadout.ammo] {
        if let Some(cfg) = slot.as_mut()
            && cfg.enabled
            && cfg.depletion_mode == DepletionMode::Deplete
        {
            cfg.depletion_mode = DepletionMode::SelfSustain;
            cfg.quantity_override = None;
        }
    }
    let mut promoted_bonus_food = None;
    if let Some((check_skill, check_enemy)) = bonus_food_check_ctx {
        let strip_uncookable_bonus_food = loadout.food.as_ref().is_some_and(|cfg| {
            cfg.enabled
                && cfg.depletion_mode == DepletionMode::Deplete
                && food_has_passive_bonuses(catalog, &cfg.item_id)
                && !reach_cache.has_repeatable_promoted_bonus_food_source(
                    catalog,
                    profile,
                    check_skill,
                    check_enemy,
                    &cfg.item_id,
                )
        });
        if strip_uncookable_bonus_food {
            loadout.food = None;
        } else if let Some(cfg) = loadout.food.as_mut()
            && cfg.enabled
            && cfg.depletion_mode == DepletionMode::Deplete
        {
            cfg.depletion_mode = DepletionMode::SelfSustain;
            cfg.quantity_override = None;
        }
    } else if let Some(cfg) = loadout.food.as_mut()
        && cfg.enabled
        && cfg.depletion_mode == DepletionMode::Deplete
    {
        if food_has_passive_bonuses(catalog, &cfg.item_id) {
            promoted_bonus_food = Some(cfg.item_id.clone());
        }
        cfg.depletion_mode = DepletionMode::SelfSustain;
        cfg.quantity_override = None;
    }
    promote_bare_ammo_to_self_sustain(catalog, loadout);
    if loadout.rune_depletion_mode == DepletionMode::Deplete {
        loadout.rune_depletion_mode = DepletionMode::SelfSustain;
    }
    if loadout.prayer_depletion_mode == DepletionMode::Deplete {
        loadout.prayers.clear();
    }
    promoted_bonus_food
}

/// Promotes `Deplete` combat food/ammo/runes and bare ammo/thrown weapons on Stage-1 combat
/// presets to `SelfSustain` without stripping combat access toolbelt items (which are filtered
/// per target enemy/dungeon/area inside `screen_combat_candidate`).
pub(crate) fn sanitize_combat_preset_no_bank(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &mut SkillLoadout,
    reach_cache: &mut ReachableSourceCache,
) {
    if let Some(cfg) = loadout.ammo.as_mut()
        && cfg.enabled
        && cfg.depletion_mode == DepletionMode::Deplete
    {
        cfg.depletion_mode = DepletionMode::SelfSustain;
        cfg.quantity_override = None;
    }
    let strip_uncookable_bonus_food = loadout.food.as_ref().is_some_and(|cfg| {
        cfg.enabled
            && cfg.depletion_mode == DepletionMode::Deplete
            && food_has_passive_bonuses(catalog, &cfg.item_id)
            && !reach_cache.has_repeatable_promoted_bonus_food_source(
                catalog,
                profile,
                Some("MelvorBase:Combat"),
                None,
                &cfg.item_id,
            )
    });
    if strip_uncookable_bonus_food {
        loadout.food = None;
    } else if let Some(cfg) = loadout.food.as_mut()
        && cfg.enabled
        && cfg.depletion_mode == DepletionMode::Deplete
    {
        cfg.depletion_mode = DepletionMode::SelfSustain;
        cfg.quantity_override = None;
    }
    promote_bare_ammo_to_self_sustain(catalog, loadout);
    if loadout.rune_depletion_mode == DepletionMode::Deplete {
        loadout.rune_depletion_mode = DepletionMode::SelfSustain;
    }
    if loadout.prayer_depletion_mode == DepletionMode::Deplete {
        loadout.prayers.clear();
    }
}

/// Returns an idempotent copy of `profile` with bank/consumable stocks cleared and `Deplete`
/// loadout consumables either stripped (optional boosts) or promoted to `SelfSustain` (stocked
/// `ToolbeltItemEquipped` access items and required combat/hunting slots). Permanent gear in bank
/// or equipped slots is mirrored into `owned_items` before stock maps are cleared.
pub(crate) fn sanitize_profile_for_no_bank(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
) -> PlayerProfile {
    let mut out = profile.clone();
    for (item_id, &qty) in &profile.owned_pool.bank_quantities {
        if qty > 0 && is_permanent_owned_item(catalog, item_id) {
            out.owned_pool.mark_owned(item_id.clone());
        }
    }
    for lo in out
        .skill_loadouts
        .values()
        .chain(out.slayer_preferences.enemy_loadouts.values())
    {
        for item_id in lo.equipment.values().chain(lo.toolbelt.values()) {
            if is_permanent_owned_item(catalog, item_id) {
                out.owned_pool.mark_owned(item_id.clone());
            }
        }
    }
    out.owned_pool.bank_quantities.clear();
    out.bank_placeholders.clear();
    out.owned_pool.consumable_quantities.clear();

    let mut reach_cache = ReachableSourceCache::default();
    let mut promoted_bonus_foods: Vec<(bool, String, String)> = Vec::new();
    let mut skill_access_cache: BTreeMap<String, std::sync::Arc<BTreeMap<String, u32>>> =
        BTreeMap::new();
    for (skill_id, loadout) in &mut out.skill_loadouts {
        let raw_loadout = profile.loadout_for_skill(skill_id);
        let access_items = skill_access_cache
            .entry(skill_id.clone())
            .or_insert_with(|| cached_skill_access_consumable_items(catalog, skill_id));
        if let Some(fid) = sanitize_loadout_fields_no_bank(
            catalog,
            profile,
            loadout,
            &mut reach_cache,
            None,
            |item_id| {
                let &max_req = access_items.get(item_id)?;
                let raw_qty = profile.toolbelt_quantity_for_loadout(&raw_loadout, item_id);
                if raw_qty < 1 {
                    return None;
                }
                let preserved = raw_qty.min(max_req);
                Some((preserved > 1).then_some(u64::from(preserved)))
            },
        ) {
            promoted_bonus_foods.push((false, skill_id.clone(), fid));
        }
    }

    let combat_access = skill_access_cache
        .entry("MelvorBase:Combat".to_string())
        .or_insert_with(|| cached_skill_access_consumable_items(catalog, "MelvorBase:Combat"));
    for (enemy_id, loadout) in &mut out.slayer_preferences.enemy_loadouts {
        let raw_loadout = profile.loadout_for_enemy(enemy_id);
        if let Some(fid) = sanitize_loadout_fields_no_bank(
            catalog,
            profile,
            loadout,
            &mut reach_cache,
            None,
            |item_id| {
                let &max_req = combat_access.get(item_id)?;
                let raw_qty = profile.toolbelt_quantity_for_loadout(&raw_loadout, item_id);
                if raw_qty < 1 {
                    return None;
                }
                let preserved = raw_qty.min(max_req);
                Some((preserved > 1).then_some(u64::from(preserved)))
            },
        ) {
            promoted_bonus_foods.push((true, enemy_id.clone(), fid));
        }
    }

    out.equipped_toolbelt_items
        .retain(|item_id, _| !is_consumable_toolbelt_item(catalog, item_id));

    fn slot_food_mut<'a>(
        p: &'a mut PlayerProfile,
        is_enemy: bool,
        key: &str,
    ) -> Option<&'a mut Option<ConsumableSlotConfig>> {
        if is_enemy {
            p.slayer_preferences
                .enemy_loadouts
                .get_mut(key)
                .map(|lo| &mut lo.food)
        } else {
            p.skill_loadouts.get_mut(key).map(|lo| &mut lo.food)
        }
    }
    if promoted_bonus_foods.len() == 1 {
        let (is_enemy, key, fid) = &promoted_bonus_foods[0];
        if !ReachableSourceCache::default().has_repeatable_item_source(catalog, &out, fid)
            && let Some(slot) = slot_food_mut(&mut out, *is_enemy, key)
        {
            *slot = None;
        }
    } else if promoted_bonus_foods.len() > 1 {
        // Phase 1: per-slot intrinsic reachability (all other promoted bonus foods temporarily removed).
        let mut saved: Vec<Option<ConsumableSlotConfig>> = promoted_bonus_foods
            .iter()
            .map(|(is_enemy, key, _)| {
                slot_food_mut(&mut out, *is_enemy, key).and_then(Option::take)
            })
            .collect();
        let mut keep = vec![false; promoted_bonus_foods.len()];
        for (i, (is_enemy, key, fid)) in promoted_bonus_foods.iter().enumerate() {
            if let Some(slot) = slot_food_mut(&mut out, *is_enemy, key) {
                *slot = saved[i].take();
            }
            keep[i] =
                ReachableSourceCache::default().has_repeatable_item_source(catalog, &out, fid);
            if let Some(slot) = slot_food_mut(&mut out, *is_enemy, key) {
                saved[i] = slot.take();
            }
        }
        let mut surviving: Vec<usize> = Vec::new();
        for (i, (is_enemy, key, _)) in promoted_bonus_foods.iter().enumerate() {
            if keep[i] {
                if let Some(slot) = slot_food_mut(&mut out, *is_enemy, key) {
                    *slot = saved[i].take();
                }
                surviving.push(i);
            }
        }
        // Phase 2: joint fixed-point reachability across surviving promoted slots.
        loop {
            let mut removed_pos = None;
            let mut joint_cache = ReachableSourceCache::default();
            for (pos, &i) in surviving.iter().enumerate() {
                let (_, _, fid) = &promoted_bonus_foods[i];
                if !joint_cache.has_repeatable_item_source(catalog, &out, fid) {
                    removed_pos = Some(pos);
                    break;
                }
            }
            if let Some(pos) = removed_pos {
                let i = surviving.remove(pos);
                let (is_enemy, key, _) = &promoted_bonus_foods[i];
                if let Some(slot) = slot_food_mut(&mut out, *is_enemy, key) {
                    *slot = None;
                }
            } else {
                break;
            }
        }
    }
    out
}

/// Strips unrelated `ToolbeltItemEquipped` access consumables for other recipes of the same skill
/// and enforces No-Bank consumable rules on a source node's effective loadout.
pub(crate) fn sanitize_loadout_for_source_no_bank(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    kind: &SourceKind,
    skill_id: Option<&str>,
    loadout: &mut SkillLoadout,
) {
    let required_items: BTreeSet<String> =
        access::source_required_access_consumables(catalog, profile, loadout, kind, true)
            .into_iter()
            .map(|r| r.item_id)
            .collect();
    let eff_skill = skill_id
        .map(String::from)
        .or_else(|| {
            source_kind_to_skill_target(catalog, kind, None, None).map(|t| t.skill_id().to_string())
        })
        .or_else(|| {
            matches!(
                kind,
                SourceKind::CombatDrop { .. }
                    | SourceKind::CombatAreaReward { .. }
                    | SourceKind::DungeonReward { .. }
                    | SourceKind::SlayerMaster { .. }
            )
            .then(|| "MelvorBase:Combat".to_string())
        });
    if let Some(sid) = eff_skill.as_deref() {
        let skill_access_items = cached_skill_access_consumable_items(catalog, sid);
        let mut explicit_infinite: BTreeSet<String> = BTreeSet::new();
        if let Some(p) = &loadout.potion
            && p.enabled
            && p.depletion_mode == DepletionMode::Infinite
        {
            explicit_infinite.insert(p.item_id.clone());
        }
        for c in loadout.extra_consumables.values() {
            if c.enabled && c.depletion_mode == DepletionMode::Infinite {
                explicit_infinite.insert(c.item_id.clone());
            }
        }
        let strip_item = |item_id: &str| {
            skill_access_items.contains_key(item_id)
                && !required_items.contains(item_id)
                && !explicit_infinite.contains(item_id)
        };
        if loadout
            .potion
            .as_ref()
            .is_some_and(|p| strip_item(&p.item_id))
        {
            loadout.potion = None;
        }
        loadout
            .extra_consumables
            .retain(|_, c| !strip_item(&c.item_id));
        loadout.toolbelt.retain(|_, id| !strip_item(id));
    }
    let enemy_override = match kind {
        SourceKind::CombatDrop { enemy_id, .. } => Some(enemy_id.as_str()),
        _ => None,
    };
    let bonus_skill = if enemy_override.is_some() {
        None
    } else {
        eff_skill.as_deref()
    };
    let mut reach_cache = ReachableSourceCache::default();
    let _ = sanitize_loadout_fields_no_bank(
        catalog,
        profile,
        loadout,
        &mut reach_cache,
        Some((bonus_skill, enemy_override)),
        |item_id| required_items.contains(item_id).then_some(None),
    );
}

#[allow(clippy::too_many_arguments)]
fn effective_loadout_for_source(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    kind: &SourceKind,
    skill_id: Option<&str>,
    override_cfg: Option<&ChainNodeOverride>,
    selected_hunt: Option<SkillLoadout>,
    promote_thieving_access: bool,
    no_bank_consumables: bool,
    preview_locked: bool,
) -> SkillLoadout {
    let mut loadout = if let Some(ov) = override_cfg
        .and_then(|o| o.loadout.clone())
        .or(selected_hunt)
    {
        ov
    } else {
        match kind {
            SourceKind::Gathering {
                skill_id,
                recipe_id,
            } if skill_id == "MelvorBase:Hunting" => {
                crate::skills::hunting::default_loadout(catalog, profile, recipe_id)
            }
            SourceKind::CombatDrop { enemy_id, .. } => profile.loadout_for_enemy(enemy_id),
            SourceKind::DungeonReward { .. }
            | SourceKind::CombatAreaReward { .. }
            | SourceKind::SlayerMaster { .. } => profile.loadout_for_skill("MelvorBase:Combat"),
            _ => skill_id
                .map(|s| profile.loadout_for_skill(s))
                .unwrap_or_default(),
        }
    };

    if let Some(modes) = override_cfg.map(|o| &o.consumable_modes) {
        let apply = |slot: &mut Option<ConsumableSlotConfig>| {
            if let Some(cfg) = slot.as_mut()
                && let Some(&m) = modes.get(&cfg.item_id)
            {
                cfg.depletion_mode = m;
            }
        };
        apply(&mut loadout.food);
        apply(&mut loadout.potion);
        apply(&mut loadout.bait);
        apply(&mut loadout.trap);
        apply(&mut loadout.ammo);
        for cfg in loadout.extra_consumables.values_mut() {
            if let Some(&m) = modes.get(&cfg.item_id) {
                cfg.depletion_mode = m;
            }
        }
        // Also propagate `consumable_modes` to equipped toolbelt consumables not yet in `extra_consumables`
        let potion_id = loadout.potion.as_ref().map(|p| p.item_id.clone());
        let toolbelt_overrides: Vec<(String, String, DepletionMode)> = loadout
            .toolbelt
            .iter()
            .filter_map(|(slot_id, item_id)| {
                if potion_id.as_deref() == Some(item_id.as_str()) {
                    return None;
                }
                if loadout.extra_consumables.contains_key(slot_id)
                    || loadout
                        .extra_consumables
                        .values()
                        .any(|c| c.item_id == *item_id)
                {
                    return None;
                }
                modes
                    .get(item_id)
                    .copied()
                    .map(|m| (slot_id.clone(), item_id.clone(), m))
            })
            .collect();
        for (slot_id, item_id, mode) in toolbelt_overrides {
            loadout.extra_consumables.insert(
                slot_id,
                ConsumableSlotConfig {
                    item_id,
                    depletion_mode: mode,
                    quantity_override: None,
                    enabled: true,
                },
            );
        }
        if let Some(&m) = modes.get("MelvorBase:PrayerPoints") {
            loadout.prayer_depletion_mode = m;
        }
        // Check active spell & imbuement rune item IDs against `override_cfg.consumable_modes`
        let mut rune_mode_override: Option<DepletionMode> = None;
        let mut check_rune = |rune_id: &str| {
            if let Some(&m) = modes.get(rune_id) {
                rune_mode_override = Some(match rune_mode_override {
                    None => m,
                    Some(DepletionMode::SelfSustain) => DepletionMode::SelfSustain,
                    Some(_) if m == DepletionMode::SelfSustain => DepletionMode::SelfSustain,
                    Some(DepletionMode::Deplete) => DepletionMode::Deplete,
                    Some(_) => m,
                });
            }
        };
        let resolved_spell = crate::combat::resolved_loadout_spell_id(
            catalog,
            Some(profile),
            &loadout,
            preview_locked,
        );
        if let Some(spell_id) = resolved_spell.as_deref()
            && let Some(spell) = catalog.magic_spells.get(spell_id)
        {
            for rc in &spell.rune_costs {
                check_rune(&rc.item_id);
            }
        }
        if let Some(imb_id) = &loadout.magic_imbuement
            && let Some(imb) = catalog.imbuements.get(imb_id)
        {
            for rc in &imb.rune_costs {
                check_rune(&rc.item_id);
            }
        }
        if let Some(m) = rune_mode_override {
            loadout.rune_depletion_mode = m;
        }
    }
    if let SourceKind::Gathering {
        skill_id,
        recipe_id,
    } = kind
    {
        crate::skills::retain_compatible_bait(catalog, skill_id, recipe_id, &mut loadout);
    }
    if promote_thieving_access
        && let SourceKind::Gathering {
            skill_id,
            recipe_id,
        } = kind
        && skill_id == "MelvorBase:Thieving"
    {
        access::promote_thieving_loadout_for_goal(
            catalog,
            profile,
            &mut loadout,
            recipe_id,
            override_cfg,
        );
    }
    if no_bank_consumables {
        sanitize_loadout_for_source_no_bank(catalog, profile, kind, skill_id, &mut loadout);
    }
    loadout
}

/// These activities can consume food or end a funded order in a death.
pub(crate) fn can_take_damage(kind: &SourceKind) -> bool {
    matches!(
        kind,
        SourceKind::CombatDrop { .. }
            | SourceKind::DungeonReward { .. }
            | SourceKind::CombatAreaReward { .. }
            | SourceKind::SlayerMaster { .. }
            | SourceKind::AgilityReward { .. }
    ) || matches!(kind, SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Thieving")
}

/// Collects all item IDs and currency IDs set to `DepletionMode::SelfSustain` on `loadout`.
fn collect_self_sustain_consumables(
    catalog: &GameCatalog,
    profile: Option<&PlayerProfile>,
    loadout: &SkillLoadout,
    kind: &SourceKind,
    ignore_unlock_requirements: bool,
) -> (Vec<String>, Vec<String>) {
    let mut items = Vec::new();
    let mut currencies = Vec::new();
    let mut push_item = |id: &str| {
        if !items.iter().any(|x| x == id) {
            items.push(id.to_string());
        }
    };
    let mut push_currency = |id: &str| {
        if !currencies.iter().any(|x| x == id) {
            currencies.push(id.to_string());
        }
    };
    let is_combat = matches!(
        kind,
        SourceKind::CombatDrop { .. }
            | SourceKind::DungeonReward { .. }
            | SourceKind::CombatAreaReward { .. }
            | SourceKind::SlayerMaster { .. }
    );

    let mut collect_loadout_ss =
        |lo: &SkillLoadout, include_food: bool, include_combat_magic_prayer: bool| {
            let check = |slot: &Option<ConsumableSlotConfig>, push: &mut dyn FnMut(&str)| {
                if let Some(cfg) = slot
                    && cfg.enabled
                    && cfg.depletion_mode == DepletionMode::SelfSustain
                {
                    push(&cfg.item_id);
                }
            };
            check(&lo.potion, &mut push_item);
            if include_food {
                check(&lo.food, &mut push_item);
            }
            check(&lo.bait, &mut push_item);
            check(&lo.trap, &mut push_item);
            check(&lo.ammo, &mut push_item);
            for cfg in lo.extra_consumables.values() {
                if cfg.enabled && cfg.depletion_mode == DepletionMode::SelfSustain {
                    push_item(&cfg.item_id);
                }
            }
            if include_combat_magic_prayer {
                if lo.rune_depletion_mode == DepletionMode::SelfSustain {
                    let resolved_spell = crate::combat::resolved_loadout_spell_id(
                        catalog,
                        profile,
                        lo,
                        ignore_unlock_requirements,
                    );
                    if let Some(spell_id) = resolved_spell.as_deref()
                        && let Some(spell) = catalog.magic_spells.get(spell_id)
                    {
                        for rc in &spell.rune_costs {
                            push_item(&rc.item_id);
                        }
                    }
                    if let Some(imb_id) = &lo.magic_imbuement
                        && let Some(imb) = catalog.imbuements.get(imb_id)
                    {
                        for rc in &imb.rune_costs {
                            push_item(&rc.item_id);
                        }
                    }
                }
                if !lo.prayers.is_empty() && lo.prayer_depletion_mode == DepletionMode::SelfSustain
                {
                    push_currency("MelvorBase:PrayerPoints");
                }
            }
        };

    collect_loadout_ss(loadout, can_take_damage(kind), is_combat);
    if let SourceKind::SlayerMaster { master_id } = kind
        && let Some(prof) = profile
        && let Some(master) = catalog.slayer_masters.get(master_id)
    {
        let available_pool = crate::combat::slayer::slayer_supply_pool(
            catalog,
            prof,
            master,
            ignore_unlock_requirements,
        );
        for (eid, _) in available_pool {
            if let Some(elo) = prof.slayer_preferences.enemy_loadouts.get(&eid) {
                collect_loadout_ss(elo, true, true);
            }
        }
    }

    (items, currencies)
}

/// Collects finite `Deplete`-mode consumable item IDs active on `loadout` for `kind`.
pub(crate) fn collect_finite_deplete_consumables_for_profile(
    catalog: &GameCatalog,
    profile: Option<&PlayerProfile>,
    loadout: &SkillLoadout,
    kind: &SourceKind,
    ignore_unlock_requirements: bool,
) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    let mut check = |slot: &Option<ConsumableSlotConfig>| {
        if let Some(cfg) = slot
            && cfg.enabled
            && cfg.depletion_mode == DepletionMode::Deplete
        {
            set.insert(cfg.item_id.clone());
        }
    };
    check(&loadout.potion);
    if can_take_damage(kind) {
        check(&loadout.food);
    }
    check(&loadout.bait);
    check(&loadout.trap);
    check(&loadout.ammo);
    for cfg in loadout.extra_consumables.values() {
        if cfg.enabled && cfg.depletion_mode == DepletionMode::Deplete {
            set.insert(cfg.item_id.clone());
        }
    }
    for (slot_id, item_id) in &loadout.toolbelt {
        if loadout
            .potion
            .as_ref()
            .is_some_and(|p| p.item_id == *item_id)
        {
            continue;
        }
        if loadout.extra_consumables.contains_key(slot_id)
            || loadout
                .extra_consumables
                .values()
                .any(|c| c.item_id == *item_id)
        {
            continue;
        }
        if catalog
            .items
            .get(item_id)
            .and_then(|it| it.capabilities.toolbelt.as_ref())
            .is_some_and(|tb| !tb.consumes_on.is_empty())
        {
            set.insert(item_id.clone());
        }
    }
    for (slot_id, item_id) in &loadout.equipment {
        if loadout
            .ammo
            .as_ref()
            .is_some_and(|a| a.enabled && a.item_id == *item_id)
        {
            continue;
        }
        if loadout
            .extra_consumables
            .get(slot_id)
            .is_some_and(|c| c.enabled)
            || loadout
                .extra_consumables
                .values()
                .any(|c| c.enabled && c.item_id == *item_id)
        {
            continue;
        }
        if catalog
            .items
            .get(item_id)
            .and_then(|it| it.capabilities.equipment.as_ref())
            .is_some_and(|eq| !eq.consumes_on.is_empty())
        {
            set.insert(item_id.clone());
        }
    }
    if matches!(
        kind,
        SourceKind::CombatDrop { .. }
            | SourceKind::DungeonReward { .. }
            | SourceKind::CombatAreaReward { .. }
            | SourceKind::SlayerMaster { .. }
    ) {
        if let Some(ammo_id) = crate::combat::resolved_loadout_ammo_id(catalog, loadout)
            && crate::combat::resolved_loadout_ammo_depletes(catalog, loadout, &ammo_id)
        {
            set.insert(ammo_id);
        }
        if loadout.rune_depletion_mode == DepletionMode::Deplete {
            let resolved_spell = crate::combat::resolved_loadout_spell_id(
                catalog,
                profile,
                loadout,
                ignore_unlock_requirements,
            );
            if let Some(spell_id) = resolved_spell.as_deref()
                && let Some(spell) = catalog.magic_spells.get(spell_id)
            {
                for rc in &spell.rune_costs {
                    set.insert(rc.item_id.clone());
                }
            }
            if let Some(imb_id) = &loadout.magic_imbuement
                && let Some(imb) = catalog.imbuements.get(imb_id)
            {
                for rc in &imb.rune_costs {
                    set.insert(rc.item_id.clone());
                }
            }
        }
    }
    set
}

/// Returns direct item and currency ingredients required per action of `kind`.
pub(crate) fn source_direct_costs(catalog: &GameCatalog, kind: &SourceKind) -> CostBundle {
    match kind {
        SourceKind::Recipe {
            skill_id,
            recipe_id,
        } => match skill_id.as_str() {
            "MelvorBase:Cooking" => catalog
                .cooking_recipes
                .get(recipe_id)
                .map(|r| r.ingredients.clone())
                .unwrap_or_default(),
            "MelvorBase:Herblore" => catalog
                .herblore_recipes
                .get(recipe_id)
                .map(|r| r.ingredients.clone())
                .unwrap_or_default(),
            "MelvorBase:Firemaking" => catalog
                .firemaking_recipes
                .get(recipe_id)
                .map(|r| r.ingredients.clone())
                .unwrap_or_default(),
            "MelvorBase:Farming" => catalog
                .grain_mill_recipes
                .get(recipe_id)
                .map(|r| r.ingredients.clone())
                .unwrap_or_default(),
            "MelvorBase:ItemUpgrade" => catalog
                .item_upgrades
                .get(recipe_id)
                .map(|u| u.costs.clone())
                .unwrap_or_default(),
            _ => catalog
                .artisan_recipes
                .get(recipe_id)
                .map(|r| r.ingredients.clone())
                .unwrap_or_default(),
        },
        SourceKind::Passive {
            skill_id,
            recipe_id,
        } => match skill_id.as_str() {
            "MelvorBase:Farming" => catalog
                .farming_recipes
                .get(recipe_id)
                .map(|r| r.ingredients.clone())
                .unwrap_or_default(),
            "MelvorBase:Ranching" => catalog
                .ranching_animals
                .get(recipe_id)
                .map(|a| {
                    let mut costs = a.purchase_costs.clone();
                    for eat in &a.eats {
                        costs.items.push(eat.clone());
                    }
                    costs
                })
                .unwrap_or_default(),
            _ => CostBundle::default(),
        },
        SourceKind::ShopPurchase { purchase_id } => catalog
            .shop_purchases
            .get(purchase_id)
            .map(|sp| sp.costs.clone())
            .unwrap_or_default(),
        SourceKind::Openable { container_item_id } => CostBundle {
            items: vec![ItemQty {
                item_id: container_item_id.clone(),
                quantity: 1,
            }],
            currencies: Vec::new(),
        },
        SourceKind::BuryItem { item_id } | SourceKind::SellItem { item_id, .. } => CostBundle {
            items: vec![ItemQty {
                item_id: item_id.clone(),
                quantity: 1,
            }],
            currencies: Vec::new(),
        },
        SourceKind::AgilityReward { course_id, .. } => catalog
            .agility_courses
            .get(course_id)
            .and_then(|c| c.entry_cost.clone())
            .unwrap_or_default(),
        _ => CostBundle::default(),
    }
}

/// Returns incidental secondary items that `kind` could produce besides `primary_item_id`.
fn source_potential_byproducts(
    catalog: &GameCatalog,
    kind: &SourceKind,
    primary_item_id: &str,
) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    let mut add = |id: &str| {
        if id != primary_item_id {
            set.insert(id.to_string());
        }
    };
    match kind {
        SourceKind::Gathering {
            skill_id,
            recipe_id,
        } => match skill_id.as_str() {
            "MelvorBase:Woodcutting" => {
                if let Some(r) = catalog.woodcutting_recipes.get(recipe_id) {
                    add(&r.product.item_id);
                    for p in r
                        .random_products_per_hit
                        .iter()
                        .chain(r.random_products_per_cut.iter())
                    {
                        add(&p.item_id);
                    }
                }
            }
            "MelvorBase:Mining" => {
                if let Some(r) = catalog.mining_recipes.get(recipe_id) {
                    add(&r.product.item_id);
                    for p in &r.random_products_per_hit {
                        add(&p.item_id);
                    }
                    if let Some(b) = &r.bar_item {
                        add(b);
                    }
                    if let Some(s) = &r.stone_item {
                        add(s);
                    }
                    if let Some(e) = &r.essence_item {
                        add(e);
                    }
                    for item_id in catalog
                        .mining_stone_items
                        .iter()
                        .chain(&catalog.mining_essence_items)
                    {
                        add(item_id);
                    }
                }
            }
            "MelvorBase:Fishing" => {
                if let Some(r) = catalog.fishing_recipes.get(recipe_id) {
                    for p in &r.random_products {
                        add(&p.item_id);
                    }
                    for p in &r.special_products {
                        add(&p.item_id);
                    }
                    if let Some(j) = &r.junk_item {
                        add(j);
                    }
                }
            }
            "MelvorBase:Hunting" => {
                if let Some(a) = catalog.hunting_animals.get(recipe_id) {
                    for p in a.products.iter().chain(a.surveying_products.iter()) {
                        add(&p.item_id);
                    }
                }
            }
            "MelvorBase:Thieving" => {
                if let Some(r) = catalog.thieving_recipes.get(recipe_id) {
                    for p in r
                        .common_drop_table
                        .iter()
                        .chain(r.rare_drop_table.iter())
                        .chain(r.completion_drop_table.iter())
                    {
                        add(&p.item_id);
                    }
                }
            }
            _ => {}
        },
        SourceKind::Recipe {
            skill_id,
            recipe_id,
        } => match skill_id.as_str() {
            "MelvorBase:Cooking" => {
                if let Some(r) = catalog.cooking_recipes.get(recipe_id) {
                    for p in &r.products {
                        add(&p.item_id);
                    }
                }
            }
            "MelvorBase:Herblore" => {
                if let Some(r) = catalog.herblore_recipes.get(recipe_id) {
                    for p in &r.products {
                        add(&p.item_id);
                    }
                }
            }
            "MelvorBase:Firemaking" => {
                if let Some(r) = catalog.firemaking_recipes.get(recipe_id) {
                    for p in &r.products {
                        add(&p.item_id);
                    }
                }
            }
            _ => {
                if let Some(r) = catalog.artisan_recipes.get(recipe_id) {
                    for p in &r.products {
                        add(&p.item_id);
                    }
                }
            }
        },
        SourceKind::CombatDrop { enemy_id, .. } => {
            if let Some(e) = catalog.enemies.get(enemy_id) {
                for id in e.drops.all_item_ids() {
                    add(&id);
                }
            }
        }
        SourceKind::DungeonReward { dungeon_id } => {
            if let Some(d) = catalog.dungeons.get(dungeon_id) {
                for id in d.rewards.all_item_ids() {
                    add(&id);
                }
            }
        }
        SourceKind::ShopPurchase { purchase_id } => {
            if let Some(purchase) = catalog.shop_purchases.get(purchase_id) {
                for (id, _) in
                    bundle_outputs(&purchase.provides.items, &purchase.provides.currencies)
                {
                    add(id);
                }
            }
        }
        SourceKind::QuestReward { quest_id } => {
            if let Some(quest) = catalog.quests.get(quest_id) {
                for (id, _) in bundle_outputs(&quest.rewards.items, &quest.rewards.currencies) {
                    add(id);
                }
            }
        }
        SourceKind::MasteryGuildReward { bonus_id, .. } => {
            if let Some(bonus) = catalog.mastery_guild_bonuses.get(bonus_id) {
                for (id, _) in bundle_outputs(&bonus.rewards.items, &bonus.rewards.currencies) {
                    add(id);
                }
            }
        }
        SourceKind::Openable { container_item_id } => {
            if let Some(it) = catalog.items.get(container_item_id)
                && let Some(op) = &it.capabilities.openable
            {
                for a in &op.always_drops {
                    add(&a.item_id);
                }
                for w in &op.drop_table {
                    add(&w.item_id);
                }
            }
        }
        SourceKind::Passive {
            skill_id,
            recipe_id,
        } if skill_id == "MelvorBase:Ranching" => {
            if let Some(a) = catalog.ranching_animals.get(recipe_id) {
                for p in &a.products {
                    add(&p.item_id);
                }
            }
        }
        _ => {}
    }
    set
}

fn reward_mode_recipe<'a>(
    catalog: &'a GameCatalog,
    req: &ChainRequest,
    kind: &SourceKind,
    item_id: &str,
) -> Option<(&'a ArtisanRecipe, RequirementStatus)> {
    let SourceKind::RewardMode {
        skill_id,
        reward_mode_id,
    } = kind
    else {
        return None;
    };
    let (allowed, disallowed, astral_rewards) =
        if let Some(mode) = catalog.sacrificial_anvil_reward_modes.get(reward_mode_id) {
            if mode.collectable_weight <= 0.0
                || !mode
                    .collectables
                    .iter()
                    .any(|drop| drop.item_id == item_id && drop.weight > 0.0)
            {
                return None;
            }
            (&mode.allowed_categories, &mode.disallowed_categories, None)
        } else {
            let mode = catalog.astral_offerings_reward_modes.get(reward_mode_id)?;
            (
                &mode.allowed_categories,
                &mode.disallowed_categories,
                Some(&mode.rewards),
            )
        };

    catalog
        .artisan_recipes
        .values()
        .filter(|recipe| {
            recipe.skill_id == *skill_id
                && category_allowed(recipe.category.as_deref(), allowed, disallowed)
                && !recipe
                    .ingredients
                    .items
                    .iter()
                    .any(|item| item.item_id == item_id && item.quantity > 0)
                && astral_rewards.is_none_or(|rewards| {
                    let level = reward_recipe_level(recipe);
                    rewards.iter().any(|reward| {
                        reward.item_id == item_id
                            && (reward.min_level..=reward.max_level).contains(&level)
                    })
                })
        })
        .filter_map(|recipe| {
            let status = evaluate_requirements_with_lookup(
                &catalog.effective_artisan_recipe_requirements(recipe),
                &req.profile,
                catalog.acquisition_index.lookup(),
            );
            (req.preview_locked || status.is_unlocked()).then_some((recipe, status))
        })
        .min_by(|(a, a_status), (b, b_status)| {
            b_status
                .is_unlocked()
                .cmp(&a_status.is_unlocked())
                .then_with(|| {
                    (a.base_interval * a.steps.max(1) as f64)
                        .total_cmp(&(b.base_interval * b.steps.max(1) as f64))
                })
                .then_with(|| a.id.cmp(&b.id))
        })
}

fn reward_recipe_source(recipe: &ArtisanRecipe) -> SourceKind {
    SourceKind::Recipe {
        skill_id: recipe.skill_id.clone(),
        recipe_id: recipe.id.clone(),
    }
}

fn expected_reward_mode_qty(
    catalog: &GameCatalog,
    target: &SkillActionTarget,
    item_id: &str,
) -> Option<f64> {
    let SkillActionTarget::Artisan {
        recipe_id,
        alternative_reward_mode_id: Some(mode_id),
        ..
    } = target
    else {
        return None;
    };
    let recipe = catalog.artisan_recipes.get(recipe_id)?;
    if let Some(mode) = catalog.sacrificial_anvil_reward_modes.get(mode_id) {
        let total_weight: f64 = mode
            .collectables
            .iter()
            .filter(|drop| drop.weight.is_finite() && drop.weight > 0.0)
            .map(|drop| drop.weight)
            .sum();
        let mode_total_weight = mode.bonus_xp_weight.max(0.0)
            + mode.bonus_sale_value_weight.max(0.0)
            + mode.collectable_weight.max(0.0);
        if !total_weight.is_finite()
            || total_weight <= 0.0
            || !mode_total_weight.is_finite()
            || mode_total_weight <= 0.0
            || !mode.collectable_weight.is_finite()
            || mode.collectable_weight <= 0.0
        {
            return Some(0.0);
        }
        let target_weighted_qty: f64 = mode
            .collectables
            .iter()
            .filter(|drop| drop.item_id == item_id && drop.weight.is_finite() && drop.weight > 0.0)
            .map(|drop| {
                drop.weight
                    * 0.5
                    * (drop.min_quantity.max(1) as f64 + drop.max_quantity.max(1) as f64)
            })
            .sum();
        let collectable_chance = mode.collectable_weight / mode_total_weight;
        return Some(
            recipe.steps.max(1) as f64 * collectable_chance * target_weighted_qty / total_weight,
        );
    }
    let mode = catalog.astral_offerings_reward_modes.get(mode_id)?;
    let level = reward_recipe_level(recipe);
    let reward_qty: f64 = mode
        .rewards
        .iter()
        .filter(|reward| {
            reward.item_id == item_id && (reward.min_level..=reward.max_level).contains(&level)
        })
        .map(|reward| reward.quantity.max(1) as f64)
        .sum();
    Some(astral_offering_chance(recipe.steps) * reward_qty)
}

pub(crate) fn source_would_cycle(
    catalog: &GameCatalog,
    req: &ChainRequest,
    item_id: &str,
    src: &CandidateSource,
    ancestor_items: &[String],
    ancestor_sources: &[String],
) -> bool {
    source_cycle_checked(
        catalog,
        req,
        item_id,
        None,
        src,
        ancestor_items,
        ancestor_sources,
        None,
    )
}

fn self_sustain_passive_foods_for_source(
    catalog: &GameCatalog,
    req: &ChainRequest,
    kind: &SourceKind,
    skill_id: Option<&str>,
    ov: Option<&ChainNodeOverride>,
    setup: Option<&SkillLoadout>,
) -> Vec<String> {
    if !can_take_damage(kind) {
        return Vec::new();
    }
    let loadout = setup.cloned().unwrap_or_else(|| {
        effective_loadout_for_source(
            catalog,
            &req.profile,
            kind,
            skill_id,
            ov,
            None,
            false,
            req.no_bank_consumables,
            req.preview_locked,
        )
    });
    let mut foods = Vec::new();
    let mut push_food = |lo: &SkillLoadout| {
        if let Some(f) = lo.food.as_ref()
            && f.enabled
            && f.depletion_mode == DepletionMode::SelfSustain
            && food_has_passive_bonuses(catalog, &f.item_id)
            && !foods.iter().any(|x| x == &f.item_id)
        {
            foods.push(f.item_id.clone());
        }
    };
    push_food(&loadout);
    if let SourceKind::SlayerMaster { master_id } = kind
        && let Some(master) = catalog.slayer_masters.get(master_id)
    {
        let pool = crate::combat::slayer::slayer_supply_pool(
            catalog,
            &req.profile,
            master,
            req.preview_locked,
        );
        for (eid, _) in pool {
            if let Some(elo) = req.profile.slayer_preferences.enemy_loadouts.get(&eid) {
                push_food(elo);
            }
        }
    }
    foods
}

#[allow(clippy::too_many_arguments)]
fn source_cycle_checked(
    catalog: &GameCatalog,
    req: &ChainRequest,
    item_id: &str,
    path_key: Option<&str>,
    src: &CandidateSource,
    ancestor_items: &[String],
    ancestor_sources: &[String],
    mut checks: Option<&mut contexts::Checks>,
) -> bool {
    if let Some(t) = &mut checks {
        t.source(&src.source_id);
    }
    if ancestor_sources.iter().any(|s| s == &src.source_id) {
        return true;
    }
    if let SourceKind::SellItem {
        harvest_source_id, ..
    } = &src.kind
    {
        if let Some(t) = &mut checks {
            t.source(harvest_source_id);
        }
        if ancestor_sources.iter().any(|s| s == harvest_source_id) {
            return true;
        }
    }
    if ancestor_items.is_empty() {
        return false;
    }
    let reward_recipe = reward_mode_recipe(catalog, req, &src.kind, item_id)
        .map(|(recipe, _)| reward_recipe_source(recipe));
    let costs = source_direct_costs(catalog, reward_recipe.as_ref().unwrap_or(&src.kind));
    for it in &costs.items {
        if let Some(t) = &mut checks {
            t.item(&it.item_id);
        }
        if ancestor_items.iter().any(|a| a == &it.item_id) {
            return true;
        }
    }
    for cur in &costs.currencies {
        if let Some(t) = &mut checks {
            t.item(&cur.currency_id);
        }
        if req.routes_currency(&cur.currency_id)
            && ancestor_items.iter().any(|a| a == &cur.currency_id)
        {
            return true;
        }
    }
    if (access::is_goal_procurement_mode(&req.mode) || req.no_bank_consumables)
        && let Some(skill_target) = source_kind_to_skill_target(catalog, &src.kind, None, None)
    {
        let ov = find_override(req, path_key.unwrap_or(item_id), item_id);
        let loadout = effective_loadout_for_source(
            catalog,
            &req.profile,
            &src.kind,
            Some(skill_target.skill_id()),
            ov,
            None,
            access::is_goal_procurement_mode(&req.mode),
            req.no_bank_consumables,
            req.preview_locked,
        );
        for req_cons in access::skill_self_sustain_access_consumables(
            catalog,
            &req.profile,
            &loadout,
            &skill_target,
        ) {
            if let Some(t) = &mut checks {
                t.item(&req_cons.item_id);
            }
            if ancestor_items.iter().any(|a| a == &req_cons.item_id) {
                return true;
            }
        }
    }
    if can_take_damage(&src.kind) {
        let ov = find_override(req, path_key.unwrap_or(item_id), item_id);
        for fid in self_sustain_passive_foods_for_source(
            catalog,
            req,
            &src.kind,
            src.skill_id.as_deref(),
            ov,
            None,
        ) {
            if let Some(t) = &mut checks {
                t.item(&fid);
            }
            if ancestor_items.iter().any(|a| a == &fid) {
                return true;
            }
            let (reachable, hit_avoid) = ReachableSourceCache::item_avoiding_cycle_status(
                catalog,
                &req.profile,
                &fid,
                ancestor_items,
                ancestor_sources,
                Some(&src.source_id),
                req.preview_locked,
                req.displace_global_buffs,
                checks.as_deref_mut(),
            );
            if !reachable && hit_avoid {
                return true;
            }
        }
    }
    false
}

fn expected_currency_per_action(
    catalog: &GameCatalog,
    kind: &SourceKind,
    currency_id: &str,
) -> f64 {
    match kind {
        SourceKind::Gathering {
            skill_id,
            recipe_id,
        } if skill_id == "MelvorBase:Thieving" => catalog
            .thieving_recipes
            .get(recipe_id)
            .and_then(|r| {
                r.currency_reward
                    .as_ref()
                    .filter(|c| c.currency_id == currency_id)
                    .map(|c| {
                        let avg = (c.min_quantity.max(0) + c.max_quantity.max(0)) as f64 * 0.5;
                        (avg * r.base_currency_loot_chance.clamp(0.01, 1.0)).max(1.0)
                    })
            })
            .unwrap_or(1.0),
        SourceKind::CombatDrop { enemy_id, .. } => catalog
            .enemies
            .get(enemy_id)
            .map(|e| {
                e.drops
                    .fixed_currencies
                    .iter()
                    .filter(|c| c.currency_id == currency_id)
                    .map(|c| (c.min_quantity.max(0) + c.max_quantity.max(0)) as f64 * 0.5)
                    .sum::<f64>()
                    .max(1.0)
            })
            .unwrap_or(1.0),
        SourceKind::DungeonReward { dungeon_id } => catalog
            .dungeons
            .get(dungeon_id)
            .map(|d| {
                d.rewards
                    .fixed_currencies
                    .iter()
                    .filter(|c| c.currency_id == currency_id)
                    .map(|c| (c.min_quantity.max(0) + c.max_quantity.max(0)) as f64 * 0.5)
                    .sum::<f64>()
                    .max(1.0)
            })
            .unwrap_or(1.0),
        _ => 1.0,
    }
}

/// Converts a [`SourceKind`] to a [`SkillActionTarget`] when it corresponds to an active non-combat skill.
pub(crate) fn source_kind_to_skill_target(
    catalog: &GameCatalog,
    kind: &SourceKind,
    primary_item_id: Option<&str>,
    artisan_reward_mode_id: Option<&str>,
) -> Option<SkillActionTarget> {
    match kind {
        SourceKind::Gathering {
            skill_id,
            recipe_id,
        } => match skill_id.as_str() {
            "MelvorBase:Woodcutting" => Some(SkillActionTarget::Woodcutting {
                recipe_id: recipe_id.clone(),
            }),
            "MelvorBase:Mining" => Some(SkillActionTarget::Mining {
                recipe_id: recipe_id.clone(),
            }),
            "MelvorBase:Fishing" => Some(SkillActionTarget::Fishing {
                recipe_id: recipe_id.clone(),
                priority_product_id: primary_item_id.map(String::from),
            }),
            "MelvorBase:Hunting" => Some(SkillActionTarget::Hunting {
                animal_id: recipe_id.clone(),
            }),
            "MelvorBase:Thieving" => Some(SkillActionTarget::Thieving {
                recipe_id: recipe_id.clone(),
            }),
            "MelvorBase:Astrology" => {
                // `recipe_id` may be a constellation ID or an AstrologyItemEvent ID
                let min_level = |c: &mi2_data::AstrologyConstellation| -> u32 {
                    c.requirements
                        .iter()
                        .filter_map(|r| match &r.kind {
                            RequirementKind::Level { skill_id, level }
                                if skill_id == "MelvorBase:Astrology" =>
                            {
                                Some(*level)
                            }
                            _ => None,
                        })
                        .max()
                        .unwrap_or(1)
                };
                let cid = if catalog.astrology_constellations.contains_key(recipe_id) {
                    recipe_id.clone()
                } else {
                    catalog
                        .astrology_constellations
                        .values()
                        .filter(|c| c.events.iter().any(|e| e == recipe_id))
                        .min_by(|a, b| {
                            min_level(a)
                                .cmp(&min_level(b))
                                .then_with(|| a.id.cmp(&b.id))
                        })
                        .or_else(|| {
                            catalog.astrology_constellations.values().min_by(|a, b| {
                                min_level(a)
                                    .cmp(&min_level(b))
                                    .then_with(|| a.id.cmp(&b.id))
                            })
                        })
                        .map(|c| c.id.clone())?
                };
                Some(SkillActionTarget::Astrology {
                    constellation_id: cid,
                })
            }
            _ => None,
        },
        SourceKind::Recipe {
            skill_id,
            recipe_id,
        } => match skill_id.as_str() {
            "MelvorBase:Cooking" => Some(SkillActionTarget::Cooking {
                recipe_id: recipe_id.clone(),
            }),
            "MelvorBase:Herblore" => Some(SkillActionTarget::Herblore {
                recipe_id: recipe_id.clone(),
            }),
            "MelvorBase:Firemaking" => Some(SkillActionTarget::Firemaking {
                recipe_id: recipe_id.clone(),
            }),
            "MelvorBase:Farming" | "MelvorBase:ItemUpgrade" => None,
            _ => Some(SkillActionTarget::Artisan {
                skill_id: skill_id.clone(),
                recipe_id: recipe_id.clone(),
                alternative_reward_mode_id: artisan_reward_mode_id.map(String::from),
            }),
        },
        SourceKind::AgilityReward { course_id, path_id } => {
            let pid = path_id.clone().or_else(|| {
                catalog
                    .agility_courses
                    .get(course_id)
                    .and_then(|c| c.paths.first().cloned())
            })?;
            Some(SkillActionTarget::Agility {
                course_id: course_id.clone(),
                path_id: pid,
            })
        }
        _ => None,
    }
}

pub(crate) fn source_kind_to_passive_target(
    kind: &SourceKind,
    primary_item_id: Option<&str>,
) -> Option<PassiveTarget> {
    match kind {
        SourceKind::Passive {
            skill_id,
            recipe_id,
        } => match skill_id.as_str() {
            "MelvorBase:Farming" => Some(PassiveTarget::Farming {
                recipe_id: recipe_id.clone(),
            }),
            "MelvorBase:Ranching" => Some(PassiveTarget::Ranching {
                animal_id: recipe_id.clone(),
                target_item_id: primary_item_id.map(String::from),
            }),
            _ => None,
        },
        SourceKind::Recipe {
            skill_id,
            recipe_id,
        } if skill_id == "MelvorBase:Farming" => Some(PassiveTarget::GrainMill {
            recipe_id: recipe_id.clone(),
        }),
        _ => None,
    }
}

pub(crate) fn source_kind_to_combat_target(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    kind: &SourceKind,
) -> Option<CombatTarget> {
    match kind {
        SourceKind::CombatDrop { enemy_id, area_ids } => {
            let lookup = catalog.acquisition_index.lookup();
            let chosen_area = area_ids
                .iter()
                .find(|aid| {
                    catalog.combat_areas.get(*aid).is_some_and(|a| {
                        let reqs = catalog.effective_combat_area_requirements(a);
                        evaluate_requirements_with_lookup(&reqs, profile, lookup).is_unlocked()
                    })
                })
                .or_else(|| {
                    area_ids
                        .iter()
                        .find(|aid| catalog.combat_areas.contains_key(*aid))
                });
            if let Some(area_id) = chosen_area {
                Some(CombatTarget::EnemyInArea {
                    enemy_id: enemy_id.clone(),
                    area_id: area_id.clone(),
                })
            } else {
                Some(CombatTarget::Enemy(enemy_id.clone()))
            }
        }
        SourceKind::DungeonReward { dungeon_id } => Some(CombatTarget::Dungeon(dungeon_id.clone())),
        SourceKind::CombatAreaReward { area_id } => catalog
            .combat_areas
            .get(area_id)
            .and_then(|a| a.enemies.first())
            .map(|eid| CombatTarget::EnemyInArea {
                enemy_id: eid.clone(),
                area_id: area_id.clone(),
            }),
        SourceKind::SlayerMaster { master_id } => {
            Some(CombatTarget::SlayerMaster(master_id.clone()))
        }
        _ => None,
    }
}

const MAX_FINITE_MEMO_TOTAL: usize = 4_096;
const MAX_FINITE_EVAL_BUDGET: usize = 4_096;
const MAX_FINITE_DEMAND_DEPTH: usize = 12;
const MAX_HUNTING_FINITE_DEPTH: u8 = 2;
const HUNTING_DEPTH_SLOTS: usize = MAX_HUNTING_FINITE_DEPTH as usize + 2;

fn fastest_time_candidate_priority(kind: &SourceKind) -> u8 {
    match kind {
        SourceKind::UseBankStock => 0,
        SourceKind::Gathering { skill_id, .. }
            if skill_id != "MelvorBase:Hunting" && skill_id != "MelvorBase:Thieving" =>
        {
            1
        }
        SourceKind::ShopPurchase { .. } | SourceKind::SellItem { .. } => 2,
        SourceKind::Recipe { .. } | SourceKind::RewardMode { .. } => 3,
        SourceKind::BuryItem { .. } => 4,
        SourceKind::Passive { .. } => 5,
        SourceKind::AgilityReward { .. } => 6,
        SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Thieving" => 7,
        SourceKind::CombatDrop { .. }
        | SourceKind::DungeonReward { .. }
        | SourceKind::SlayerMaster { .. } => 9,
        SourceKind::Openable { .. } => 10,
        SourceKind::Gathering { .. } => 11, // Hunting (multi-setup) last
        _ => 12,
    }
}

#[derive(Debug, Clone)]
struct DepRate {
    id: String,
    /// Steady-state expected consumption per 1 unit of parent output.
    rate: f64,
    /// Minimum startup/preservation quantity required up-front for any positive finite order.
    min_required: u64,
    /// Steady-state fallback rate when `rate == 0.0` (e.g. 100%-preserved Hunting traps).
    steady_fallback: f64,
}

impl DepRate {
    fn steady_rate(&self) -> f64 {
        if self.rate > 0.0 {
            self.rate
        } else {
            self.steady_fallback
        }
    }
}

fn push_dep(
    deps: &mut Vec<DepRate>,
    id: String,
    rate: f64,
    min_required: u64,
    steady_fallback: f64,
) {
    if let Some(existing) = deps.iter_mut().find(|d| d.id == id) {
        existing.rate += rate;
        existing.min_required = existing.min_required.saturating_add(min_required);
        existing.steady_fallback += steady_fallback;
    } else {
        deps.push(DepRate {
            id,
            rate,
            min_required,
            steady_fallback,
        });
    }
}

#[derive(Debug, Clone, Copy)]
struct FiniteDemand {
    /// Positive finite units demanded of this node (`> 0.0`).
    units: f64,
    /// True if usable bank stock of this node's item/currency has already been subtracted
    /// (or bank stock is disallowed for this production, e.g. `SellItem` dedicated harvest).
    bank_drawn: bool,
}

fn ceil_finite_f64(x: f64) -> f64 {
    if !x.is_finite() || x <= 0.0 {
        0.0
    } else {
        let tol = (x.abs() * 1e-12).clamp(1e-9, 1e-3);
        let c = (x - tol).ceil();
        if c <= 0.0 { 1.0 } else { c }
    }
}

fn ceil_finite(x: f64) -> u64 {
    let c = ceil_finite_f64(x);
    if !c.is_finite() || c >= u64::MAX as f64 {
        u64::MAX
    } else {
        c as u64
    }
}

fn available_stock(profile: &PlayerProfile, item_id: &str, is_currency: bool) -> u64 {
    if is_currency {
        profile.owned_pool.currency(item_id).max(0) as u64
    } else {
        profile.owned_pool.consumable_quantity(item_id)
    }
}

fn root_finite_demand(req: &ChainRequest) -> Option<f64> {
    match req.mode {
        CalcMode::TargetQuantity(n) if n > 0 => Some(n as f64),
        _ => None,
    }
}

fn root_node_finite_demand(
    req: &ChainRequest,
    item_id: &str,
    is_currency: bool,
    ov: Option<&ChainNodeOverride>,
) -> (Option<FiniteDemand>, bool) {
    let Some(total) = root_finite_demand(req) else {
        return (None, false);
    };
    let bank_pinned = bank_is_pinned(req, item_id, ov);
    if !bank_pinned && should_use_bank_first(req, true, ov, false, false) {
        let stock = available_stock(&req.profile, item_id, is_currency);
        let shortfall = (total - stock as f64).max(0.0);
        let qty = if shortfall <= 1e-9 { 1.0 } else { shortfall };
        return (
            Some(FiniteDemand {
                units: qty,
                bank_drawn: true,
            }),
            stock > 0,
        );
    }
    (
        Some(FiniteDemand {
            units: total,
            bank_drawn: false,
        }),
        false,
    )
}

fn batch_scale_for_demand(
    catalog: &GameCatalog,
    kind: &SourceKind,
    item_id: &str,
    units_per_action: f64,
    demand_units: f64,
) -> f64 {
    if units_per_action <= 1.0 || demand_units <= 0.0 {
        return 1.0;
    }
    // A chance yield is a rate, not a guaranteed batch. Only round
    // repeated crafts for a matching fixed product. Even a variable
    // yield needs at least one action.
    let fixed = match kind {
        SourceKind::ShopPurchase { .. }
        | SourceKind::SellItem { .. }
        | SourceKind::BuryItem { .. } => true,
        SourceKind::Openable { container_item_id } => catalog
            .items
            .get(container_item_id)
            .and_then(|it| it.capabilities.openable.as_ref())
            .is_some_and(|packs| openables::fixed(packs, item_id)),
        SourceKind::Recipe {
            skill_id,
            recipe_id,
        } => {
            if skill_id == "MelvorBase:ItemUpgrade" {
                true
            } else {
                catalog.artisan_recipes.get(recipe_id).is_some_and(|r| {
                    let mut matched = false;
                    let mut sum = 0_i64;
                    for p in &r.products {
                        if p.item_id == item_id {
                            if p.chance != 1.0 || p.quantity <= 0 {
                                return false;
                            }
                            matched = true;
                            sum = sum.saturating_add(p.quantity);
                        }
                    }
                    matched && (sum as f64 - units_per_action).abs() <= 1e-9
                })
            }
        }
        _ => false,
    };
    if fixed {
        let actions = ceil_finite_f64(demand_units / units_per_action).max(1.0);
        actions * units_per_action / demand_units
    } else {
        (units_per_action / demand_units).max(1.0)
    }
}

type StandaloneProbeResult = (UnitEstimate, Vec<DepRate>, Vec<DepRate>);

// A short order has to wait for complete harvests. Include the requested
// amount in passive quote keys so different shortages cannot share a wave.
// Bound only the pricing sample for very long orders. The final trials
// always execute the selected order's full demand.
fn passive_quote_quantity(
    catalog: &GameCatalog,
    kind: &SourceKind,
    item_id: &str,
    units: f64,
) -> Option<u64> {
    let batch = match kind {
        SourceKind::Passive {
            skill_id,
            recipe_id,
        } if skill_id == "MelvorBase:Farming" => {
            catalog.farming_recipes.get(recipe_id)?.product.quantity
        }
        SourceKind::Recipe {
            skill_id,
            recipe_id,
        } if skill_id == "MelvorBase:Farming" => {
            catalog.grain_mill_recipes.get(recipe_id)?.product.quantity
        }
        SourceKind::Passive {
            skill_id,
            recipe_id,
        } if skill_id == "MelvorBase:Ranching" => {
            catalog
                .ranching_animals
                .get(recipe_id)?
                .products
                .iter()
                .find(|p| p.item_id == item_id)?
                .quantity
        }
        _ => return None,
    };
    let limit = (batch.max(1) as u64).saturating_mul(32);
    Some(ceil_finite(units).clamp(1, limit))
}

type SourceSelection = (CandidateSource, SourceSelectionReason, bool, Option<String>);

struct RootSourceResolution {
    item: String,
    currency: bool,
    selection: SourceSelection,
    // Automatic selection already priced this root for the same demand.
    // Pins, forced activities and bank fallbacks still need a full quote.
    estimate: Option<UnitEstimate>,
}

/// Returns the minimum lifecycle duration (in hours, capped at 168h) required to amortize
/// Child-phase ramp-up (Ranching) or multi-regrow cycles (regrowing Farming crops) accurately.
fn passive_lifecycle_probe_hours(catalog: &GameCatalog, target: &PassiveTarget) -> Option<f64> {
    match target {
        PassiveTarget::Ranching { animal_id, .. } => {
            let animal = catalog.ranching_animals.get(animal_id)?;
            let life_h = animal.lifespan_interval / 3_600_000.0;
            if life_h.is_finite() && life_h > 0.0 {
                Some(life_h.clamp(1.0, 168.0))
            } else {
                Some(24.0)
            }
        }
        PassiveTarget::Farming { recipe_id } => {
            let recipe = catalog.farming_recipes.get(recipe_id)?;
            if recipe.regrows > 0 && recipe.regrow_interval > 0.0 {
                let cycle_h = (recipe.base_interval
                    + (recipe.regrows as f64) * recipe.regrow_interval)
                    / 3_600_000.0;
                if cycle_h.is_finite() && cycle_h > 0.0 {
                    return Some(cycle_h.clamp(1.0, 168.0));
                }
            }
            None
        }
        PassiveTarget::GrainMill { .. } => None,
    }
}

fn surplus_value(
    catalog: &GameCatalog,
    req: &ChainRequest,
    override_cfg: Option<&ChainNodeOverride>,
    id: &str,
    probes: Option<&probes::Scope<'_>>,
) -> f64 {
    if probes.is_some_and(|p| p.reserved_output(id)) || should_keep_byproduct(req, override_cfg, id)
    {
        0.
    } else {
        item_drop_value_gp(catalog, id).0
    }
}

/// Fast analytical unit-rate estimator for a single source (per 1 unit of `item_id`), used by
/// bottom-up memoized auto-expansion optimization and `TargetDuration` initial seeding.
#[allow(clippy::too_many_arguments)]
fn estimate_source_unit_standalone(
    catalog: &GameCatalog,
    req: &ChainRequest,
    loadout: &SkillLoadout,
    kind: &SourceKind,
    item_id: &str,
    expected_per_action_hint: Option<f64>,
    target_skill_id: Option<&str>,
    schedule: &AfkSchedule,
    override_cfg: Option<&ChainNodeOverride>,
    fishing_priority: Option<&str>,
    artisan_reward_mode_id: Option<&str>,
    reward_mode_item: bool,
    combat_activity: bool,
    passive_quantity: Option<u64>,
    probes: Option<&probes::Scope<'_>>,
) -> StandaloneProbeResult {
    let profile = &req.profile;
    let preview_locked = req.preview_locked;
    // The requested ingredient can itself be a secondary drop. Value the
    // other outputs regardless of the game's primary/secondary designation.
    // The finished ledger removes anything spent elsewhere in the chain.
    let surplus = |id: &str| surplus_value(catalog, req, override_cfg, id, probes);
    let mut est = UnitEstimate::default();
    let mut item_deps: Vec<DepRate> = Vec::new();
    let mut curr_deps: Vec<DepRate> = Vec::new();

    if !matches!(kind, SourceKind::AgilityReward { .. })
        && !source_can_produce_item(catalog, profile, loadout, kind, item_id)
    {
        est.active_hours = f64::INFINITY;
        return (est, item_deps, curr_deps);
    }

    let is_currency = catalog.currencies.contains_key(item_id) || is_gp_currency(item_id);
    let is_activity_root = combat_activity
        || (!is_currency && !catalog.items.contains_key(item_id))
        || (artisan_reward_mode_id.is_some() && !reward_mode_item);
    let is_gp_target = is_currency && is_gp_currency(item_id);

    match kind {
        SourceKind::ShopPurchase { purchase_id } => {
            if let Some(sp) = catalog.shop_purchases.get(purchase_id) {
                let provided = shop_purchase_yield(sp, item_id) as f64;
                if provided == 0.0 || remaining_shop_purchases(sp, profile, 0) == 0 {
                    est.active_hours = f64::INFINITY;
                    return (est, item_deps, curr_deps);
                }
                est.units_per_action = provided;
                for extra in &sp.provides.items {
                    if extra.item_id != item_id && extra.quantity > 0 {
                        est.net_gp += (extra.quantity as f64 / provided) * surplus(&extra.item_id);
                    }
                }
                for c in &sp.costs.currencies {
                    if is_gp_currency(&c.currency_id) {
                        est.net_gp -= c.quantity.max(0) as f64 / provided;
                    }
                    push_dep(
                        &mut curr_deps,
                        c.currency_id.clone(),
                        c.quantity.max(0) as f64 / provided,
                        0,
                        0.0,
                    );
                }
                for it in &sp.costs.items {
                    push_dep(
                        &mut item_deps,
                        it.item_id.clone(),
                        it.quantity.max(0) as f64 / provided,
                        0,
                        0.0,
                    );
                }
            }
            return (est, item_deps, curr_deps);
        }
        SourceKind::Recipe {
            skill_id,
            recipe_id,
        } if skill_id == "MelvorBase:ItemUpgrade" => {
            if let Some(up) = catalog.item_upgrades.get(recipe_id) {
                let qty = up.quantity_per_upgrade.max(1) as f64;
                est.units_per_action = qty;
                for c in &up.costs.currencies {
                    if is_gp_currency(&c.currency_id) {
                        est.net_gp -= c.quantity.max(0) as f64 / qty;
                    }
                    push_dep(
                        &mut curr_deps,
                        c.currency_id.clone(),
                        c.quantity.max(0) as f64 / qty,
                        0,
                        0.0,
                    );
                }
                for it in &up.costs.items {
                    push_dep(
                        &mut item_deps,
                        it.item_id.clone(),
                        it.quantity.max(0) as f64 / qty,
                        0,
                        0.0,
                    );
                }
            }
            return (est, item_deps, curr_deps);
        }
        SourceKind::Openable { container_item_id } => {
            let mut expected_per_open = 0.0;
            let mut extra_value = 0.0;
            if let Some(it) = catalog.items.get(container_item_id)
                && let Some(op) = &it.capabilities.openable
            {
                openables::expected(op, |id, amount| {
                    if id == item_id {
                        expected_per_open += amount;
                    } else {
                        extra_value += amount * surplus(id);
                    }
                });
            }
            if expected_per_open <= 0.0 {
                est.active_hours = f64::INFINITY;
                return (est, item_deps, curr_deps);
            }
            let opens_per_unit = 1.0 / expected_per_open;
            est.units_per_action = expected_per_open;
            est.net_gp = extra_value * opens_per_unit;
            push_dep(
                &mut item_deps,
                container_item_id.clone(),
                opens_per_unit,
                0,
                0.0,
            );
            return (est, item_deps, curr_deps);
        }
        SourceKind::SellItem { item_id: sold, .. } => {
            let gain = sales::price(catalog, sold);
            if gain == 0 || profile.locked_bank_items.contains(sold) {
                est.active_hours = f64::INFINITY;
            } else {
                est.units_per_action = gain as f64;
                push_dep(&mut item_deps, sold.clone(), 1. / gain as f64, 0, 0.0);
            }
            return (est, item_deps, curr_deps);
        }
        SourceKind::BuryItem { item_id: bone_id } => {
            let gain = bury_reward_per_item(catalog, profile, bone_id).max(1) as f64;
            est.units_per_action = gain;
            push_dep(&mut item_deps, bone_id.clone(), 1.0 / gain, 0, 0.0);
            return (est, item_deps, curr_deps);
        }
        _ => {}
    }

    // Resolve the same path as the quantity trial before probing course time.
    let mut agility_kind;
    let mut timed_qty = None;
    let kind = if matches!(kind, SourceKind::AgilityReward { .. }) {
        agility_kind = kind.clone();
        timed_qty = select_timed_agility_path(
            catalog,
            profile,
            loadout,
            &mut agility_kind,
            item_id,
            preview_locked,
        );
        if timed_qty == Some(0.0) {
            est.active_hours = f64::INFINITY;
            return (est, item_deps, curr_deps);
        }
        &agility_kind
    } else {
        kind
    };
    // Active skill quick deterministic probe
    if let Some(skill_target) =
        source_kind_to_skill_target(catalog, kind, fishing_priority, artisan_reward_mode_id)
    {
        let cfg = SkillSimConfig {
            cancel_token: probes.and_then(probes::Scope::token).cloned(),
            stop_condition: StopCondition::Actions(25),
            progression_mode: ProgressionMode::FrozenSnapshot,
            max_duration_hours: 10.0,
            enforce_ingredient_stock: false,
            stop_on_death: false,
            time_weather: Some(
                req.time_weather
                    .clone()
                    .unwrap_or_else(|| profile.time_weather.clone()),
            ),
            ignore_unlock_requirements: preview_locked,
            evaluate_mastery_hints: false,
            collect_stat_provenance: false,
            ..SkillSimConfig::default()
        };
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(0x51A7_E571);
        let mut adjusted_loadout = loadout.clone();
        access::apply_self_sustain_min_qty(catalog, profile, loadout, &mut adjusted_loadout, kind);
        let probe_loadout = &adjusted_loadout;
        let quote = probes::skill(probes, &skill_target, probe_loadout, preview_locked, || {
            simulate_skill_trial(
                catalog,
                profile,
                probe_loadout,
                &skill_target,
                &cfg,
                &mut rng,
            )
        });
        let out = &quote.sample;
        est.unsafe_input = out.deaths > 0;
        let produced = if is_currency {
            out.currency_gained.get(item_id).copied().unwrap_or(0) as f64
        } else {
            out.total_produced(item_id) as f64
        };
        if out.elapsed_hours <= 0.0
            || (!is_activity_root && !is_currency && produced <= 0.0 && out.actions_completed == 0)
        {
            est.active_hours = 1e9;
            est.net_gp = -1e12;
            return (est, item_deps, curr_deps);
        }
        // Count real opportunities (including unsuccessful stages and stun
        // time), then average the loot rolls. A single lucky proc in a short
        // price check should not decide which source wins. Timed rewards,
        // depleting setups and alternate reward modes have separate handling.
        let expected_rare_qty = (!preview_locked
            && !is_activity_root
            && !is_currency
            && !reward_mode_item
            && artisan_reward_mode_id.is_none()
            && out.actions_completed > 0
            && matches!(
                skill_target,
                SkillActionTarget::Thieving { .. }
                    | SkillActionTarget::Hunting { .. }
                    | SkillActionTarget::Fishing { .. }
                    | SkillActionTarget::Mining { .. }
                    | SkillActionTarget::Woodcutting { .. }
                    | SkillActionTarget::Firemaking { .. }
                    | SkillActionTarget::Artisan { .. }
                    | SkillActionTarget::Cooking { .. }
                    | SkillActionTarget::Herblore { .. }
                    | SkillActionTarget::Astrology { .. }
            )
            && (expected_per_action_hint.is_none_or(|hint| hint < 1.)
                || matches!(
                    skill_target,
                    SkillActionTarget::Thieving { .. }
                        | SkillActionTarget::Hunting { .. }
                        | SkillActionTarget::Fishing { .. }
                ))
            && collect_finite_deplete_consumables_for_profile(
                catalog,
                Some(profile),
                loadout,
                kind,
                preview_locked,
            )
            .is_empty()
            && crate::mastery::stable_analytical_probe(profile, loadout, &skill_target, out))
        .then(|| {
            let items = quote.yields.get_or_init(|| {
                let mut analytical_profile;
                let analytical_prof = if let Some(tw) = &req.time_weather {
                    analytical_profile = profile.clone();
                    analytical_profile.time_weather = tw.clone();
                    &analytical_profile
                } else {
                    profile
                };
                compute_analytical_skill_rates(
                    catalog,
                    analytical_prof,
                    probe_loadout,
                    &skill_target,
                    out,
                    1.,
                    1.,
                )
                .0
            });
            items.get(item_id).copied().unwrap_or(0.0)
        });
        let expected_reward_qty = reward_mode_item
            .then(|| expected_reward_mode_qty(catalog, &skill_target, item_id))
            .flatten()
            .map(|qty| qty * out.actions_completed as f64);
        let denom_qty = if let Some(expected) = timed_qty {
            expected * out.actions_completed as f64
        } else if let Some(expected) = expected_reward_qty.or(expected_rare_qty) {
            if !expected.is_finite() || expected <= 1e-9 {
                est.active_hours = f64::INFINITY;
                return (est, item_deps, curr_deps);
            }
            expected
        } else if is_currency {
            if produced > 0.0 {
                produced
            } else if let Some(hint) = expected_per_action_hint.filter(|&h| h > 1e-9)
                && out.actions_completed > 0
            {
                (out.actions_completed as f64) * hint
            } else {
                est.active_hours = 1e9;
                est.net_gp = -1e12;
                return (est, item_deps, curr_deps);
            }
        } else if produced > 0.0 {
            produced
        } else if is_activity_root {
            if out.actions_completed == 0 {
                est.active_hours = 1e9;
                est.net_gp = -1e12;
                return (est, item_deps, curr_deps);
            }
            out.actions_completed as f64
        } else if let Some(hint) = expected_per_action_hint.filter(|&h| h > 1e-9) {
            (out.actions_completed.max(1) as f64) * hint
        } else {
            // Source produced 0 of `item_id` and has no baseline drop rate (e.g. Mining bar/stone/essence
            // bonus proc with 0% active chance): mark unachievable so auto-optimizer never selects it!
            est.active_hours = f64::INFINITY;
            return (est, item_deps, curr_deps);
        };
        if out.actions_completed > 0 && !matches!(skill_target, SkillActionTarget::Hunting { .. }) {
            est.units_per_action = denom_qty / out.actions_completed as f64;
        }
        est.active_hours = out.elapsed_hours / denom_qty;
        est.total_xp = out.xp_gained.values().sum::<f64>() / denom_qty;
        if let Some(ts) = target_skill_id {
            est.target_xp = out.xp_gained.get(ts).copied().unwrap_or(0.0) / denom_qty;
        }
        for (cid, &q) in &out.currency_spent {
            if is_gp_currency(cid) {
                est.net_gp -= q as f64 / denom_qty;
            }
            push_dep(&mut curr_deps, cid.clone(), q as f64 / denom_qty, 0, 0.0);
        }
        for (cid, &q) in &out.currency_gained {
            if is_gp_currency(cid) && !is_gp_target {
                est.net_gp += q as f64 / denom_qty;
            }
        }
        for (bid, &q) in out.items_produced.iter().chain(&out.byproducts_produced) {
            if bid != item_id {
                est.net_gp += (q as f64 * surplus(bid)) / denom_qty;
            }
        }
        for (iid, &q) in &out.ingredients_consumed {
            push_dep(&mut item_deps, iid.clone(), q as f64 / denom_qty, 0, 0.0);
        }
        for (id, &peak) in &out.preserved_cost_peaks {
            if peak == 0 {
                continue;
            }
            let is_curr = catalog.currencies.contains_key(id) || is_gp_currency(id);
            let spent = if is_curr {
                out.currency_spent.get(id).copied().unwrap_or(0)
            } else {
                out.ingredients_consumed.get(id).copied().unwrap_or(0)
            };
            let min_req = if let Some(&saved) = out.preserved_items.get(id) {
                spent
                    .saturating_add(saved)
                    .div_ceil(out.actions_completed.max(1))
            } else {
                peak.saturating_sub(spent)
            }
            .max(if spent == 0 { peak } else { 0 });
            if min_req > 0 {
                if is_curr {
                    push_dep(&mut curr_deps, id.clone(), 0.0, min_req, 0.0);
                } else {
                    push_dep(&mut item_deps, id.clone(), 0.0, min_req, 0.0);
                }
            }
        }
        // Price self-supplied Hunting and required Thieving access consumables through their
        // actual sources. A fully preserved or multi-unit stack must be present at startup.
        let supplied_hunt = matches!(skill_target, SkillActionTarget::Hunting { .. });
        let mut supplies: BTreeSet<String> = BTreeSet::new();
        if supplied_hunt {
            for slot in [&loadout.trap, &loadout.bait]
                .into_iter()
                .flatten()
                .filter(|s| s.enabled && s.depletion_mode == DepletionMode::SelfSustain)
            {
                let id = &slot.item_id;
                let spent = out.consumables_consumed.get(id).copied().unwrap_or(0);
                let peak = out.preserved_consumable_peaks.get(id).copied().unwrap_or(0);
                let required = spent.max(peak);
                if required > 0 && supplies.insert(id.clone()) {
                    let min_req = if spent == 0 { peak } else { 1 };
                    push_dep(
                        &mut item_deps,
                        id.clone(),
                        spent as f64 / denom_qty,
                        min_req,
                        required as f64 / denom_qty,
                    );
                }
            }
        }
        for req_cons in
            access::skill_self_sustain_access_consumables(catalog, profile, loadout, &skill_target)
        {
            let spent = out
                .consumables_consumed
                .get(&req_cons.item_id)
                .copied()
                .unwrap_or(0);
            let peak = out
                .preserved_consumable_peaks
                .get(&req_cons.item_id)
                .copied()
                .unwrap_or(0);
            let startup = u64::from(req_cons.min_quantity.max(1));
            let required = spent
                .max(peak)
                .max(spent.saturating_add(startup.saturating_sub(1)))
                .max(startup);
            if required > 0 && supplies.insert(req_cons.item_id.clone()) {
                let min_req = if spent == 0 {
                    peak.max(startup)
                } else {
                    startup
                };
                push_dep(
                    &mut item_deps,
                    req_cons.item_id,
                    spent as f64 / denom_qty,
                    min_req,
                    required as f64 / denom_qty,
                );
            }
        }
        for (cid, &q) in &out.consumables_consumed {
            if !supplies.contains(cid.as_str()) {
                est.net_gp -= (q as f64 * item_opportunity_value_gp(catalog, cid)) / denom_qty;
            }
        }
        return (est, item_deps, curr_deps);
    }

    // Passive quick probe (amortizing full Ranching / regrowing Farming lifecycles & honoring overrides)
    if let Some(passive_target) = source_kind_to_passive_target(kind, Some(item_id)) {
        let lifecycle_h = passive_lifecycle_probe_hours(catalog, &passive_target);
        let ranch = matches!(passive_target, PassiveTarget::Ranching { .. });
        let mut demand = PassiveDemand {
            demand_id: format!("est:{item_id}"),
            target: passive_target,
            target_quantity: passive_quantity.unwrap_or(if lifecycle_h.is_some() { 0 } else { 10 }),
            duration_hours_cap: if passive_quantity.is_some() && !ranch {
                None
            } else {
                lifecycle_h
            },
            ..PassiveDemand::farming("", 10)
        };
        if let Some(ov) = override_cfg {
            demand.slot_override = ov.passive_slots;
            demand.compost_override = ov.compost_override.clone();
            demand.water_override = ov.water_override;
            demand.automated_override = ov.automated_override;
        }
        treats::configure(
            &mut demand,
            override_cfg,
            should_use_bank_first(req, false, None, false, false),
        );
        demand.loadout_override = Some(loadout.clone());
        let displace_global_buffs = req.displace_global_buffs.unwrap_or(match &demand.target {
            PassiveTarget::Ranching { .. } => profile.ranching.displace_global_buffs,
            _ => profile.farming.displace_global_buffs,
        });
        let probe = probes::passive(probes, &demand, schedule, displace_global_buffs, || {
            let mut probe_profile;
            let passive_prof = if let Some(tw) = &req.time_weather {
                probe_profile = profile.clone();
                probe_profile.time_weather = tw.clone();
                &probe_profile
            } else {
                profile
            };
            let pplan = partition_passive_slots(
                catalog,
                passive_prof,
                std::slice::from_ref(&demand),
                schedule,
                displace_global_buffs,
            );
            if pplan
                .allocations
                .iter()
                .all(|a| a.assigned_slots.is_empty())
            {
                return None;
            }
            let mut rng = Xoshiro256PlusPlus::seed_from_u64(0x51A7_E572);
            Some(simulate_passive_trial(
                catalog,
                passive_prof,
                &pplan,
                &mut rng,
            ))
        });
        let Some(out) = probe.as_ref() else {
            est.active_hours = 1e9;
            est.passive_hours = 1e9;
            est.net_gp = -1e12;
            return (est, item_deps, curr_deps);
        };
        let produced = out.products.get(item_id).copied().unwrap_or(0) as f64;
        if produced <= 0.0 {
            est.active_hours = 1e9;
            est.passive_hours = 1e9;
            est.net_gp = -1e12;
            return (est, item_deps, curr_deps);
        }
        if passive_quantity.is_some() {
            // For a partially used final wave batch_scale_for_demand
            // restores its entire time, input bill, XP and excess yield.
            est.units_per_action = produced;
        }
        est.passive_hours = out.passive_wall_hours / produced;
        est.active_hours = out.active_overhead_hours / produced;
        est.net_gp -= out.direct_gp_cost as f64 / produced;
        for (id, &n) in &out.currencies_consumed {
            push_dep(&mut curr_deps, id.clone(), n as f64 / produced, 0, 0.0);
        }
        for (bid, &q) in out.products.iter().chain(&out.byproducts) {
            if bid != item_id {
                est.net_gp += (q as f64 * surplus(bid)) / produced;
            }
        }
        for (cid, &q) in out
            .automation_items_consumed
            .iter()
            .chain(out.compost_consumed.iter())
            .chain(out.consumables_consumed.iter())
        {
            est.net_gp -= (q as f64 * item_opportunity_value_gp(catalog, cid)) / produced;
        }
        est.total_xp = out.xp_by_skill.values().sum::<f64>() / produced;
        if let Some(ts) = target_skill_id {
            est.target_xp = out.xp_by_skill.get(ts).copied().unwrap_or(0.0) / produced;
        }
        for (iid, &q) in &out.ingredients_consumed {
            if treats::bank_only(catalog, &demand, iid) {
                est.net_gp -= q as f64 * item_opportunity_value_gp(catalog, iid) / produced;
                continue;
            }
            push_dep(&mut item_deps, iid.clone(), q as f64 / produced, 0, 0.0);
        }
        return (est, item_deps, curr_deps);
    }

    // Quick probes must be identical before and after a screen of another
    // activity populates the shared encounter pool. The planner can reuse
    // this exact fixed-seed fight, independently of the encounter pool.
    if let Some(combat_target) = source_kind_to_combat_target(catalog, profile, kind) {
        let cfg = CombatSimConfig {
            fresh_slayer_tasks: true,
            cancel_token: probes.and_then(probes::Scope::token).cloned(),
            progression_mode: ProgressionMode::FrozenSnapshot,
            stop_on_death: true,
            max_duration_hours: 4.0,
            time_weather: Some(
                req.time_weather
                    .clone()
                    .unwrap_or_else(|| profile.time_weather.clone()),
            ),
            ignore_unlock_requirements: preview_locked,
            populate_bracket_cache: false,
            collect_stat_provenance: false,
            ..CombatSimConfig::default()
        };
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(0x51A7_E573);

        if let CombatTarget::SlayerMaster(mid) = &combat_target
            && is_currency
            && item_id == "MelvorBase:SlayerCoins"
        {
            let mut slayer_profile = profile.clone();
            slayer_profile
                .skill_loadouts
                .insert("MelvorBase:Combat".to_string(), loadout.clone());
            let out = simulate_slayer_master_trial_with_config(
                catalog,
                &slayer_profile,
                mid,
                SlayerStopCondition::Tasks(1),
                None,
                &cfg,
                &mut rng,
            )
            .into_inventory();
            est.unsafe_input = out.deaths > 0 || out.lethal_oneshot_warning;
            if out.elapsed_hours <= 0.0
                || out.total_kills == 0
                || (out.deaths > 0 && out.total_kills == 0)
            {
                est.active_hours = 1e9;
                est.net_gp = -1e12;
                return (est, item_deps, curr_deps);
            }
            let produced = out.slayer_coins_net.max(0) as f64;
            let expected_qty = if produced > 0.0 {
                produced
            } else if let Some(hint) = expected_per_action_hint.filter(|&h| h > 1e-9) {
                (out.total_kills as f64) * hint
            } else {
                est.active_hours = 1e9;
                est.net_gp = -1e12;
                return (est, item_deps, curr_deps);
            };
            est.active_hours = out.elapsed_hours / expected_qty;
            est.total_xp = out.xp_gained.values().sum::<f64>() / expected_qty;
            if let Some(ts) = target_skill_id {
                est.target_xp =
                    target_skill_xp_from_map(catalog, &out.xp_gained, ts) / expected_qty;
            }
            for (iid, &q) in &out.items_looted {
                est.net_gp += (q as f64 * surplus(iid)) / expected_qty;
            }
            for (cid, &q) in &out.currency_looted {
                if is_gp_currency(cid) {
                    est.net_gp += q as f64 / expected_qty;
                }
            }
            let ammo_fallback = crate::combat::resolved_loadout_ammo_id(catalog, loadout);
            for (id, qty) in out.charges(
                loadout.food.as_ref().map(|f| f.item_id.as_str()),
                ammo_fallback.as_deref(),
            ) {
                est.net_gp -= qty as f64 * item_opportunity_value_gp(catalog, &id) / expected_qty;
            }
            return (est, item_deps, curr_deps);
        }

        let probe_stop = match &combat_target {
            CombatTarget::Dungeon(_) => CombatStopCondition::DungeonClears(1),
            _ => CombatStopCondition::Kills(5),
        };
        let out = probes::price(
            catalog,
            probes,
            &combat_target,
            loadout,
            preview_locked,
            || {
                simulate_combat_trial_with_config(
                    catalog,
                    profile,
                    loadout,
                    &combat_target,
                    probe_stop,
                    None,
                    &cfg,
                    &mut rng,
                )
            },
        );
        est.unsafe_input = out.deaths > 0 || out.lethal_oneshot_warning;
        if out.elapsed_hours <= 0.0
            || (out.kills == 0 && out.dungeon_clears == 0)
            || (out.deaths > 0 && out.kills == 0)
        {
            est.active_hours = 1e9;
            est.net_gp = -1e12;
            return (est, item_deps, curr_deps);
        }
        let produced = if is_currency {
            out.currency_looted.get(item_id).copied().unwrap_or(0) as f64
        } else {
            out.items_looted.get(item_id).copied().unwrap_or(0) as f64
        };
        let completions = if matches!(combat_target, CombatTarget::Dungeon(_)) {
            out.dungeon_clears
        } else {
            out.kills
        };
        // One lucky drop in five kills should not replace the table probability.
        // Apply the same two independent doubling rolls as roll_drop_pool.
        let expected_eaten = out
            .expected_food_consumed
            .get(item_id)
            .copied()
            .unwrap_or_else(|| out.gross_food_consumed.get(item_id).copied().unwrap_or(0) as f64);
        let self_food_deducted = !is_activity_root
            && (expected_eaten > 0.0
                || out.gross_food_consumed.get(item_id).copied().unwrap_or(0) > 0);
        let expected_qty = if is_activity_root {
            completions as f64
        } else if let Some(base) = expected_per_action_hint.filter(|&h| h > 0.0) {
            let multiplier = if is_currency {
                out.currency_factor
            } else if catalog
                .items
                .get(item_id)
                .is_some_and(|i| i.capabilities.bury.is_some())
            {
                out.item_factor * out.buriable_factor
            } else {
                out.item_factor
            };
            let gross = completions as f64 * base * multiplier;
            (gross - expected_eaten).max(0.0)
        } else if self_food_deducted {
            let start_spent = out.charges.get(item_id).copied().unwrap_or(0) as f64;
            (produced - start_spent).max(0.0)
        } else {
            produced
        };
        if expected_qty <= 0.0 {
            est.active_hours = 1e9;
            est.net_gp = -1e12;
            return (est, item_deps, curr_deps);
        }
        est.active_hours = out.elapsed_hours / expected_qty.max(1e-6);
        est.total_xp = out.xp_gained.values().sum::<f64>() / expected_qty.max(1e-6);
        if let Some(ts) = target_skill_id {
            est.target_xp =
                target_skill_xp_from_map(catalog, &out.xp_gained, ts) / expected_qty.max(1e-6);
        }
        for (iid, &q) in &out.items_looted {
            if iid != item_id {
                est.net_gp += (q as f64 * surplus(iid)) / expected_qty.max(1e-6);
            }
        }
        for (cid, &q) in &out.currency_looted {
            if is_gp_currency(cid) && !is_gp_target {
                est.net_gp += q as f64 / expected_qty.max(1e-6);
            }
        }
        for (id, &qty) in &out.charges {
            if self_food_deducted && id == item_id {
                continue;
            }
            est.net_gp -=
                qty as f64 * item_opportunity_value_gp(catalog, id) / expected_qty.max(1e-6);
        }
        return (est, item_deps, curr_deps);
    }

    (est, item_deps, curr_deps)
}

type BankReservations = (BTreeMap<String, u64>, BTreeMap<String, u64>);
type BankDrawList = (Vec<(String, u64)>, Vec<(String, u64)>);

/// Memoized unconstrained optimal subtree summary for an item or currency.
#[derive(Debug, Clone)]
#[cfg_attr(test, derive(PartialEq))]
struct MemoUnitResult {
    source_id: String,
    estimate: UnitEstimate,
    /// All items/currencies referenced in this optimal subtree (including the subtree root).
    used_items: Vec<String>,
    /// All source IDs referenced in this optimal subtree.
    used_sources: Vec<String>,
    /// True when this result was verified independent of finite order size and stock.
    quantity_invariant: bool,
    /// Item bank draws consumed by this finite subtree (empty for steady/quantity-invariant entries).
    bank_items_used: Vec<(String, u64)>,
    /// Currency bank draws consumed by this finite subtree (empty for steady/quantity-invariant entries).
    bank_currencies_used: Vec<(String, u64)>,
}

fn push_unique_str(vec: &mut Vec<String>, val: &str) {
    if !vec.iter().any(|s| s == val) {
        vec.push(val.to_string());
    }
}

fn extend_unique_strs(vec: &mut Vec<String>, other: &[String]) {
    for s in other {
        push_unique_str(vec, s);
    }
}

// Consume the completed child subtree. Its IDs are already allocated.
fn merge_path_ids(dest: &mut Vec<String>, child: Vec<String>) {
    for id in child {
        if !dest.contains(&id) {
            dest.push(id);
        }
    }
}

fn memo_compatible(
    entry: &MemoUnitResult,
    proper_anc_items: &[String],
    anc_sources: &[String],
) -> bool {
    !entry
        .used_items
        .iter()
        .any(|u| proper_anc_items.iter().any(|a| a == u))
        && !entry
            .used_sources
            .iter()
            .any(|s| anc_sources.iter().any(|a| a == s))
}

// A trap can be paired with multiple baits. The exact same supplier on
// this path can be constrained by an ancestor (e.g. its own hide), which
// prevents reusing a general price. Keep these quotes local to one animal,
// source, ancestor stack, and immutable request.
type KitOrders = rustc_hash::FxHashMap<(String, u64, bool, usize), contexts::Subprice>;

type FiniteSubKey = (u64, bool, u8);
type FiniteMemoMap =
    rustc_hash::FxHashMap<String, rustc_hash::FxHashMap<FiniteSubKey, MemoUnitResult>>;
type StandaloneProbeRef = std::sync::Arc<StandaloneProbeResult>;
type StandaloneMap = rustc_hash::FxHashMap<ProbeKey<'static>, StandaloneProbeRef>;

/// Borrow all IDs on the hot path. Only a cache miss needs owned strings.
/// A trapless hunt is a real setup, distinct from using the profile as-is.
#[derive(PartialEq, Eq, Hash)]
struct ProbeKey<'a> {
    item: std::borrow::Cow<'a, str>,
    source: std::borrow::Cow<'a, str>,
    override_key: std::borrow::Cow<'a, str>,
    hunt: bool,
    trap: Option<std::borrow::Cow<'a, str>>,
    bait: Option<std::borrow::Cow<'a, str>>,
    passive_quantity: Option<u64>,
    combat_activity: bool,
}

impl<'a> ProbeKey<'a> {
    fn new(
        item: &'a str,
        source: &'a str,
        override_key: &'a str,
        kit: Option<&'a SkillLoadout>,
        passive_quantity: Option<u64>,
        combat_activity: bool,
    ) -> Self {
        Self {
            item: item.into(),
            source: source.into(),
            override_key: override_key.into(),
            hunt: kit.is_some(),
            trap: kit
                .and_then(|k| k.trap.as_ref())
                .map(|s| s.item_id.as_str().into()),
            bait: kit
                .and_then(|k| k.bait.as_ref())
                .map(|s| s.item_id.as_str().into()),
            passive_quantity,
            combat_activity,
        }
    }

    fn owned(&self) -> ProbeKey<'static> {
        ProbeKey {
            item: self.item.to_string().into(),
            source: self.source.to_string().into(),
            override_key: self.override_key.to_string().into(),
            hunt: self.hunt,
            trap: self.trap.as_ref().map(|s| s.to_string().into()),
            bait: self.bait.as_ref().map(|s| s.to_string().into()),
            passive_quantity: self.passive_quantity,
            combat_activity: self.combat_activity,
        }
    }

    fn find(&self, prices: &StandaloneMap) -> Option<StandaloneProbeRef> {
        prices.get(self).cloned()
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct HuntingQuotesKey {
    objective: ObjectiveMetric,
    denominator: RateDenominator,
    time_price_bits: u64,
    use_bank_for_submaterials: bool,
    self_supply_quantity: bool,
    fund_gp: bool,
    no_bank_consumables: bool,
    preview_locked: bool,
    price_shortfall: bool,
    optimistic_hunts: bool,
    target_skill_id: Option<String>,
    keep_byproducts: Vec<String>,
    displace_global_buffs: Option<bool>,
    excluded_skills: Vec<String>,
    avoided_sources: Vec<String>,
}

// Completed tiers are immutable. An order can share the whole table,
// including the estimates, kit and cycle paths for every supply.
type HuntingTier = rustc_hash::FxHashMap<String, (MemoUnitResult, u8)>;
#[derive(Clone, Default)]
struct HuntingTiers([Option<std::sync::Arc<HuntingTier>>; MAX_HUNTING_FINITE_DEPTH as usize]);

#[derive(Clone)]
struct CachedHuntingQuotes {
    requested: BTreeSet<String>,
    priced: BTreeSet<String>,
    quotes_by_tier: HuntingTiers,
}

type SteadyMemoKey = (HuntingQuotesKey, Vec<String>);

#[derive(Default)]
pub(crate) struct SharedOrderPrices {
    choices: std::sync::RwLock<choices::Choices>,
    candidate: std::sync::RwLock<StandaloneMap>,
    hunting_quotes: std::sync::RwLock<rustc_hash::FxHashMap<HuntingQuotesKey, CachedHuntingQuotes>>,
    /// Unconstrained depth-0 steady item/currency memos keyed by `(HuntingQuotesKey, sorted_hunting_priced)`.
    steady_items: std::sync::RwLock<
        rustc_hash::FxHashMap<SteadyMemoKey, rustc_hash::FxHashMap<String, MemoUnitResult>>,
    >,
    steady_currencies: std::sync::RwLock<
        rustc_hash::FxHashMap<SteadyMemoKey, rustc_hash::FxHashMap<String, MemoUnitResult>>,
    >,
}

impl SharedOrderPrices {
    fn write_steady_items(
        &self,
    ) -> std::sync::RwLockWriteGuard<
        '_,
        rustc_hash::FxHashMap<SteadyMemoKey, rustc_hash::FxHashMap<String, MemoUnitResult>>,
    > {
        match self.steady_items.write() {
            Ok(g) => g,
            Err(e) => {
                let mut g = e.into_inner();
                g.clear();
                self.steady_items.clear_poison();
                g
            }
        }
    }

    fn write_steady_currencies(
        &self,
    ) -> std::sync::RwLockWriteGuard<
        '_,
        rustc_hash::FxHashMap<SteadyMemoKey, rustc_hash::FxHashMap<String, MemoUnitResult>>,
    > {
        match self.steady_currencies.write() {
            Ok(g) => g,
            Err(e) => {
                let mut g = e.into_inner();
                g.clear();
                self.steady_currencies.clear_poison();
                g
            }
        }
    }
    fn write_hunting_quotes(
        &self,
    ) -> std::sync::RwLockWriteGuard<'_, rustc_hash::FxHashMap<HuntingQuotesKey, CachedHuntingQuotes>>
    {
        match self.hunting_quotes.write() {
            Ok(g) => g,
            Err(e) => {
                let mut g = e.into_inner();
                g.clear();
                self.hunting_quotes.clear_poison();
                g
            }
        }
    }
    fn write_choices(&self) -> std::sync::RwLockWriteGuard<'_, choices::Choices> {
        match self.choices.write() {
            Ok(g) => g,
            Err(e) => {
                let mut g = e.into_inner();
                g.bank_values.clear();
                g.items.clear();
                g.currencies.clear();
                g.hunts.clear();
                g.hunt_floors.clear();
                g.harvests.clear();
                self.choices.clear_poison();
                g
            }
        }
    }

    fn write_candidate(&self) -> std::sync::RwLockWriteGuard<'_, StandaloneMap> {
        match self.candidate.write() {
            Ok(g) => g,
            Err(e) => {
                let mut g = e.into_inner();
                g.clear();
                self.candidate.clear_poison();
                g
            }
        }
    }
}

/// Repeated quantity orders from one immutable mastery pricing profile
/// share only source lists and unexpanded activity rates. Each order still
/// owns its cycle stack, finite balances, selected setup and winning path.
#[derive(Default)]
pub(crate) struct OrderPrices {
    choices: choices::Choices,
    candidate: StandaloneMap,
    shared: Option<std::sync::Arc<SharedOrderPrices>>,
}

impl OrderPrices {
    pub(crate) fn with_shared(shared: std::sync::Arc<SharedOrderPrices>) -> Self {
        Self {
            choices: choices::Choices::default(),
            candidate: StandaloneMap::default(),
            shared: Some(shared),
        }
    }
}

/// Bottom-up memoized estimator for selecting the best unlocked non-cyclic source for `item_id`.
struct DagOptimizer<'a> {
    choices: &'a mut choices::Choices,
    order_prices: Option<&'a mut StandaloneMap>,
    shared_prices: Option<&'a SharedOrderPrices>,
    probes: Option<probes::Scope<'a>>,
    quantity_sensitive: bool,
    hunting: HuntingSupplies,
    optimistic_hunts: bool,
    catalog: &'a GameCatalog,
    req: &'a ChainRequest,
    schedule: AfkSchedule,
    target_skill_id: Option<String>,
    /// True if `req.node_overrides` contains any path-qualified (`a/b`) override key.
    has_path_overrides: bool,
    /// Memoized unconstrained optimal `(source_id, UnitEstimate, subtree footprint)` for items at ANY depth.
    item_memo: rustc_hash::FxHashMap<String, MemoUnitResult>,
    /// Memoized unconstrained optimal `(source_id, UnitEstimate, subtree footprint)` for currencies at ANY depth.
    curr_memo: rustc_hash::FxHashMap<String, MemoUnitResult>,
    /// Depth-layered memos for `self.hunting.depth > 0` so nested Hunting evaluations never collide with depth-0 entries.
    /// Indexed by `self.hunting.depth as usize` for zero-allocation `&str` lookups.
    nested_item_memo: [rustc_hash::FxHashMap<String, MemoUnitResult>; HUNTING_DEPTH_SLOTS],
    nested_curr_memo: [rustc_hash::FxHashMap<String, MemoUnitResult>; HUNTING_DEPTH_SLOTS],
    /// Bounded finite-demand memo keyed by `item_id -> (demand_units, bank_drawn, hunting_depth)`.
    finite_item_memo: FiniteMemoMap,
    /// Bounded finite-demand memo keyed by `currency_id -> (demand_units, bank_drawn, hunting_depth)`.
    finite_curr_memo: FiniteMemoMap,
    finite_item_memo_len: usize,
    finite_curr_memo_len: usize,
    /// Remaining finite-demand cache-miss budget for this pass (prevents diamond blowups).
    finite_eval_budget: usize,
    /// Different Hunting setups can have both different speeds and different
    /// dependency trees. Cache their individual probes, never a chosen setup.
    standalone_cache: StandaloneMap,
    /// Estimated GP or XP per hour of the finished order.
    time_price: f64,
    /// Price only the missing portion of a finite bill. The replenishment
    /// comparison can also consider methods that rely on a future restock.
    price_shortfall: bool,
    /// Guard preventing recursive unconstrained currency memo seeding on cycles.
    seeding_currencies: rustc_hash::FxHashSet<(String, u8)>,
    /// Guard preventing recursive unconstrained item memo seeding on cycles.
    seeding_items: rustc_hash::FxHashSet<(String, u8)>,
    /// Item bank stock already reserved by earlier sibling subtrees in the current finite pass.
    active_item_bank_used: BTreeMap<String, u64>,
    /// Currency bank stock already reserved by earlier sibling subtrees in the current finite pass.
    active_currency_bank_used: BTreeMap<String, u64>,
}

/// Quotes for the acquisition of Hunting supplies. A trap can require a hunt
/// for a different animal, and that hunt may need a third trap. Start with
/// directly fundable methods and propagate their prices. Never walk a path
/// through a hunting consumable recursively while computing these quotes.
#[derive(Default)]
struct HuntingSupplies {
    #[cfg(test)]
    full_tier_search: bool,
    depth: u8,
    pricing_supplies: bool,
    requested: BTreeSet<String>,
    priced: BTreeSet<String>,
    /// Tier `t` (`0..MAX_HUNTING_FINITE_DEPTH`) holds `(quote, pricing_depth)` priced at
    /// `depth = MAX_HUNTING_FINITE_DEPTH - t`, meaning tier 0 uses 0 nested trapped Hunting hops
    /// and tier 1 uses at most 1 nested trapped Hunting hop.
    quotes_by_tier: HuntingTiers,
    contexts: contexts::Contexts,
}

impl HuntingTiers {
    fn quote(&self, depth: u8, dep_id: &str) -> Option<(&MemoUnitResult, u8)> {
        let tier = MAX_HUNTING_FINITE_DEPTH.checked_sub(1 + depth)?;
        self.0[tier as usize]
            .as_ref()?
            .get(dep_id)
            .map(|(q, d)| (q, *d))
    }
}

impl<'a> DagOptimizer<'a> {
    fn shared_quotes_key(&self) -> Option<(&'a SharedOrderPrices, HuntingQuotesKey)> {
        let shared = self.shared_prices?;
        if self.has_path_overrides || !self.req.node_overrides.is_empty() {
            return None;
        }
        Some((
            shared,
            HuntingQuotesKey {
                objective: self.req.objective,
                denominator: self.req.denominator,
                time_price_bits: if self.time_price == 0.0 {
                    0.0f64.to_bits()
                } else {
                    self.time_price.to_bits()
                },
                use_bank_for_submaterials: self.req.use_bank_for_submaterials,
                self_supply_quantity: self.req.self_supply_quantity,
                fund_gp: self.req.fund_gp,
                no_bank_consumables: self.req.no_bank_consumables,
                preview_locked: self.req.preview_locked,
                price_shortfall: self.price_shortfall,
                optimistic_hunts: self.optimistic_hunts,
                target_skill_id: self.target_skill_id.clone(),
                keep_byproducts: self.req.keep_byproducts.iter().cloned().collect(),
                displace_global_buffs: self.req.displace_global_buffs,
                excluded_skills: self
                    .probes
                    .as_ref()
                    .map(|p| p.excluded_skills().iter().cloned().collect())
                    .unwrap_or_default(),
                avoided_sources: self
                    .probes
                    .as_ref()
                    .map(|p| p.avoided_sources().iter().cloned().collect())
                    .unwrap_or_default(),
            },
        ))
    }

    fn shortcut_hunting_tiers(&self) -> bool {
        #[cfg(test)]
        if self.hunting.full_tier_search {
            return false;
        }
        !self.optimistic_hunts
            && self.req.objective == ObjectiveMetric::FastestTime
            && self.req.node_overrides.is_empty()
            && !self.req.preview_locked
    }

    /// A nested steady hunt can only draw from its bank or from a completed
    /// lower tier. Even a preserved trap and a survey ending before the first
    /// placement require a startup unit. Register all kit requests before this
    /// check so the next pass can discover newly fundable supplies.
    fn missing_hunt_supply<'k>(
        &self,
        animal: &mi2_data::HuntingAnimal,
        kit: &'k SkillLoadout,
    ) -> Option<&'k str> {
        let trap = kit
            .trap
            .as_ref()
            .filter(|_| !kit.trapless_enabled && animal.trap_type.is_some());
        let bait = kit
            .bait
            .as_ref()
            .filter(|b| animal.preferred_bait.as_deref() == Some(&b.item_id));
        [trap, bait].into_iter().flatten().find_map(|slot| {
            let id = slot.item_id.as_str();
            (slot.enabled
                && slot.depletion_mode == DepletionMode::SelfSustain
                && self.req.profile.owned_pool.consumable_quantity(id) == 0
                && self
                    .hunting
                    .quotes_by_tier
                    .quote(self.hunting.depth, id)
                    .is_none())
            .then_some(id)
        })
    }

    fn price_hunting_supplies(&mut self, choices: &[(String, SkillLoadout)], allow_at_cap: bool) {
        let max_depth = if allow_at_cap {
            MAX_HUNTING_FINITE_DEPTH
        } else {
            MAX_HUNTING_FINITE_DEPTH.saturating_sub(1)
        };
        if !self.hunting.pricing_supplies && self.hunting.depth > max_depth {
            return;
        }
        let mut needs_pricing = false;
        for (_, kit) in choices {
            for slot in [&kit.trap, &kit.bait].into_iter().flatten() {
                if !self.hunting.priced.contains(&slot.item_id) {
                    self.hunting.requested.insert(slot.item_id.clone());
                    needs_pricing = true;
                }
            }
        }
        if !needs_pricing || self.hunting.pricing_supplies {
            return;
        }

        // Reuse identical hunting supply quote tables across repeated `resolve_order` calls
        // sharing the same immutable `SharedOrderPrices` profile (when no per-node overrides
        // alter the acquisition graph).
        let shared_key = self.shared_quotes_key();
        if let Some((shared, key)) = &shared_key
            && let Ok(guard) = shared.hunting_quotes.read()
            && let Some(cached) = guard.get(key)
        {
            let covered = self.hunting.requested.is_subset(&cached.priced);
            self.hunting
                .requested
                .extend(cached.requested.iter().cloned());
            if covered {
                self.hunting.priced = cached.priced.clone();
                self.hunting.quotes_by_tier = cached.quotes_by_tier.clone();
                return;
            }
        }

        // A partial solution must never poison the ordinary branch memo.
        let items = std::mem::take(&mut self.item_memo);
        let currencies = std::mem::take(&mut self.curr_memo);
        let nested_items = std::mem::take(&mut self.nested_item_memo);
        let nested_currencies = std::mem::take(&mut self.nested_curr_memo);
        let finite_items = std::mem::take(&mut self.finite_item_memo);
        let finite_currencies = std::mem::take(&mut self.finite_curr_memo);
        let finite_items_len = std::mem::take(&mut self.finite_item_memo_len);
        let finite_currencies_len = std::mem::take(&mut self.finite_curr_memo_len);
        let saved_item_bank = std::mem::take(&mut self.active_item_bank_used);
        let saved_curr_bank = std::mem::take(&mut self.active_currency_bank_used);
        let prev_depth = self.hunting.depth;
        self.hunting.pricing_supplies = true;

        'outer: for pass in 0..4 {
            let pass_ids: Vec<String> = self.hunting.requested.iter().cloned().collect();
            let prev_req_len = pass_ids.len();
            // Later passes add requests, never remove them. Tier zero can't
            // depend on another kit price. Higher tiers can retain their old
            // answers only while every lower tier is unchanged.
            let prior = std::mem::take(&mut self.hunting.quotes_by_tier);
            let mut reuse = pass > 0 && self.shortcut_hunting_tiers();
            for tier in 0..MAX_HUNTING_FINITE_DEPTH {
                let tier_depth = MAX_HUNTING_FINITE_DEPTH - tier;
                self.hunting.depth = tier_depth;
                self.hunting.contexts.clear();
                self.item_memo.clear();
                self.curr_memo.clear();
                for m in &mut self.nested_item_memo {
                    m.clear();
                }
                for m in &mut self.nested_curr_memo {
                    m.clear();
                }
                let mut tier_quotes = if reuse {
                    prior.0[tier as usize]
                        .as_deref()
                        .cloned()
                        .unwrap_or_default()
                } else if tier == 0 {
                    Default::default()
                } else {
                    self.hunting.quotes_by_tier.0[(tier - 1) as usize]
                        .as_deref()
                        .cloned()
                        .unwrap_or_default()
                };
                let old_size = tier_quotes.len();
                let mut cancelled = false;
                for id in &pass_ids {
                    if self
                        .probes
                        .as_ref()
                        .and_then(probes::Scope::token)
                        .is_some_and(|t| t.is_cancelled())
                    {
                        cancelled = true;
                        break;
                    }
                    if reuse && self.hunting.priced.contains(id) {
                        continue;
                    }
                    let (estimate, used_items, used_sources, _, _) =
                        self.best_unit_for_item(id, None, &mut vec![], &mut vec![], None);
                    if !estimate.feasible() {
                        continue;
                    }
                    if let Some((prev, _)) = tier_quotes.get(id) {
                        let new_score = self.score_unit(id, &estimate, false);
                        let prev_score = self.score_unit(id, &prev.estimate, false);
                        let t_new = denominator_hours(
                            estimate.active_hours,
                            estimate.passive_hours,
                            self.req.denominator,
                        );
                        let t_prev = denominator_hours(
                            prev.estimate.active_hours,
                            prev.estimate.passive_hours,
                            self.req.denominator,
                        );
                        if !(new_score > prev_score + 1e-9
                            && (self.req.objective == ObjectiveMetric::FastestTime
                                || t_new < t_prev - 1e-9))
                        {
                            continue;
                        }
                    }
                    tier_quotes.insert(
                        id.clone(),
                        (
                            MemoUnitResult {
                                source_id: used_sources.first().cloned().unwrap_or_default(),
                                estimate,
                                used_items,
                                used_sources,
                                quantity_invariant: false,
                                bank_items_used: Vec::new(),
                                bank_currencies_used: Vec::new(),
                            },
                            tier_depth,
                        ),
                    );
                }
                if cancelled {
                    break 'outer;
                }
                // In reuse mode we only visited IDs absent from the old
                // request set. A new viable supplier must grow the table.
                reuse &= tier_quotes.len() == old_size;
                self.hunting.quotes_by_tier.0[tier as usize] =
                    Some(std::sync::Arc::new(tier_quotes));
            }
            self.hunting.priced = pass_ids.into_iter().collect();
            if self.hunting.requested.len() == prev_req_len {
                break;
            }
        }

        self.hunting.pricing_supplies = false;
        self.hunting.depth = prev_depth;
        self.hunting.contexts.clear();
        if let Some((shared, key)) = shared_key
            && !self
                .probes
                .as_ref()
                .and_then(probes::Scope::token)
                .is_some_and(|t| t.is_cancelled())
        {
            let mut map = shared.write_hunting_quotes();
            let replace = map
                .get(&key)
                .is_none_or(|prev| prev.priced.len() <= self.hunting.priced.len());
            if replace && map.len() < 32 {
                map.insert(
                    key,
                    CachedHuntingQuotes {
                        requested: self.hunting.requested.clone(),
                        priced: self.hunting.priced.clone(),
                        quotes_by_tier: self.hunting.quotes_by_tier.clone(),
                    },
                );
            }
        }
        self.item_memo = items;
        self.curr_memo = currencies;
        self.nested_item_memo = nested_items;
        self.nested_curr_memo = nested_currencies;
        self.finite_item_memo = finite_items;
        self.finite_curr_memo = finite_currencies;
        self.finite_item_memo_len = finite_items_len;
        self.finite_curr_memo_len = finite_currencies_len;
        self.active_item_bank_used = saved_item_bank;
        self.active_currency_bank_used = saved_curr_bank;
    }
}

impl<'a> DagOptimizer<'a> {
    fn new(
        catalog: &'a GameCatalog,
        req: &'a ChainRequest,
        probes: Option<&'a probes::ProbeBook>,
        target_skill_id: Option<String>,
        choices: &'a mut choices::Choices,
        order_prices: Option<&'a mut StandaloneMap>,
    ) -> Self {
        let has_path_overrides = req.node_overrides.keys().any(|k| k.contains('/'));
        Self {
            choices,
            order_prices,
            shared_prices: None,
            quantity_sensitive: false,
            hunting: HuntingSupplies::default(),
            // First give hunting alternatives their best possible times, assuming
            // zero time to obtain their traps and bait. If a fully priced route
            // still wins, adding supply time to losing paths cannot improve them.
            optimistic_hunts: req.objective == ObjectiveMetric::FastestTime
                && !has_path_overrides
                && (matches!(req.target, ChainTarget::Item { .. })
                    || (matches!(req.target, ChainTarget::Currency { .. })
                        && req.denominator == RateDenominator::WallClockMax)),
            probes: probes.map(|book| book.scope(catalog, req)),
            catalog,
            req,
            schedule: req.effective_afk_schedule(),
            target_skill_id,
            has_path_overrides,
            item_memo: rustc_hash::FxHashMap::default(),
            curr_memo: rustc_hash::FxHashMap::default(),
            nested_item_memo: std::array::from_fn(|_| rustc_hash::FxHashMap::default()),
            nested_curr_memo: std::array::from_fn(|_| rustc_hash::FxHashMap::default()),
            finite_item_memo: rustc_hash::FxHashMap::default(),
            finite_curr_memo: rustc_hash::FxHashMap::default(),
            finite_item_memo_len: 0,
            finite_curr_memo_len: 0,
            finite_eval_budget: MAX_FINITE_EVAL_BUDGET,
            standalone_cache: rustc_hash::FxHashMap::default(),
            time_price: 0.0,
            price_shortfall: true,
            seeding_currencies: rustc_hash::FxHashSet::default(),
            seeding_items: rustc_hash::FxHashSet::default(),
            active_item_bank_used: BTreeMap::new(),
            active_currency_bank_used: BTreeMap::new(),
        }
    }

    fn clear_memo(&mut self) {
        self.hunting = HuntingSupplies::default();
        self.item_memo.clear();
        self.curr_memo.clear();
        for m in &mut self.nested_item_memo {
            m.clear();
        }
        for m in &mut self.nested_curr_memo {
            m.clear();
        }
        self.finite_item_memo.clear();
        self.finite_curr_memo.clear();
        self.finite_item_memo_len = 0;
        self.finite_curr_memo_len = 0;
        self.finite_eval_budget = MAX_FINITE_EVAL_BUDGET;
        self.active_item_bank_used.clear();
        self.active_currency_bank_used.clear();
    }

    fn remaining_bank_stock(&self, item_id: &str, is_currency: bool) -> u64 {
        if is_currency {
            let wallet_key = mi2_data::profile::currency_balance_key(
                &self.req.profile.owned_pool.currencies,
                item_id,
            );
            (self.req.profile.owned_pool.currency(item_id).max(0) as u64).saturating_sub(
                self.active_currency_bank_used
                    .get(wallet_key)
                    .copied()
                    .unwrap_or(0),
            )
        } else {
            self.req
                .profile
                .owned_pool
                .consumable_quantity(item_id)
                .saturating_sub(
                    self.active_item_bank_used
                        .get(item_id)
                        .copied()
                        .unwrap_or(0),
                )
        }
    }

    fn record_bank_draw(&mut self, item_id: &str, is_currency: bool, qty: u64) {
        if qty == 0 {
            return;
        }
        if is_currency {
            let wallet_key = mi2_data::profile::currency_balance_key(
                &self.req.profile.owned_pool.currencies,
                item_id,
            )
            .to_owned();
            let e = self
                .active_currency_bank_used
                .entry(wallet_key)
                .or_insert(0);
            *e = e.saturating_add(qty);
        } else {
            let e = self
                .active_item_bank_used
                .entry(item_id.to_owned())
                .or_insert(0);
            *e = e.saturating_add(qty);
        }
    }

    fn has_active_bank_reservations(&self) -> bool {
        !self.active_item_bank_used.is_empty() || !self.active_currency_bank_used.is_empty()
    }

    fn snapshot_bank_reservations(&self) -> BankReservations {
        (
            self.active_item_bank_used.clone(),
            self.active_currency_bank_used.clone(),
        )
    }

    fn restore_bank_reservations(&mut self, snap: BankReservations) {
        self.active_item_bank_used = snap.0;
        self.active_currency_bank_used = snap.1;
    }

    fn clear_bank_reservations(&mut self) {
        self.active_item_bank_used.clear();
        self.active_currency_bank_used.clear();
    }

    fn diff_bank_reservations(&self, base: &BankReservations) -> BankDrawList {
        let items = self
            .active_item_bank_used
            .iter()
            .filter_map(|(k, &v)| {
                let d = v.saturating_sub(base.0.get(k).copied().unwrap_or(0));
                (d > 0).then(|| (k.clone(), d))
            })
            .collect();
        let currs = self
            .active_currency_bank_used
            .iter()
            .filter_map(|(k, &v)| {
                let d = v.saturating_sub(base.1.get(k).copied().unwrap_or(0));
                (d > 0).then(|| (k.clone(), d))
            })
            .collect();
        (items, currs)
    }

    fn replay_bank_draws(&mut self, items: &[(String, u64)], currs: &[(String, u64)]) {
        for (id, qty) in items {
            if *qty > 0 {
                let e = self.active_item_bank_used.entry(id.clone()).or_insert(0);
                *e = e.saturating_add(*qty);
            }
        }
        for (id, qty) in currs {
            if *qty > 0 {
                let e = self
                    .active_currency_bank_used
                    .entry(id.clone())
                    .or_insert(0);
                *e = e.saturating_add(*qty);
            }
        }
    }

    // A limited pack or a pending claim can supply a finite order, never
    // a recurring rate. The ledger enforces the limit across siblings.
    fn can_supply(&self, candidate: &CandidateSource, demand: Option<FiniteDemand>) -> bool {
        is_repeatable_source(self.catalog, candidate)
            || (candidate.status.is_unlocked()
                && matches!(candidate.kind, SourceKind::QuestReward { .. })
                && demand.is_some_and(|d| {
                    candidate
                        .expected_quantity_per_action
                        .is_some_and(|q| q >= ceil_finite_f64(d.units))
                }))
            || (demand.is_some()
                && matches!(&candidate.kind, SourceKind::ShopPurchase { purchase_id }
                    if !mi2_data::availability::DISABLED_SHOP_PURCHASES.contains(&purchase_id.as_str())
                        && self.catalog.shop_purchases.get(purchase_id).is_some_and(|shop|
                            remaining_shop_purchases(shop, &self.req.profile, 0) > 0)))
    }

    fn has_repeatable_source(
        &mut self,
        item_id: &str,
        is_currency: bool,
        path_key: Option<&str>,
        ancestor_items: &[String],
        ancestor_sources: &[String],
    ) -> bool {
        let candidates = self.candidates(item_id, is_currency, path_key);
        candidates.iter().any(|c| {
            !self
                .probes
                .as_ref()
                .is_some_and(|scope| scope.avoids(&c.source_id))
                && is_repeatable_source(self.catalog, c)
                && !source_cycle_checked(
                    self.catalog,
                    self.req,
                    item_id,
                    path_key,
                    c,
                    ancestor_items,
                    ancestor_sources,
                    None,
                )
        })
    }

    fn hunting_quote_fits_finite(
        &self,
        quote: &MemoUnitResult,
        item_id: &str,
        shortfall_u64: u64,
    ) -> bool {
        if quote.estimate.uses_bank_fallback {
            return false;
        }
        if let Some(purchase_id) = quote.source_id.strip_prefix("shop:")
            && let Some(sp) = self.catalog.shop_purchases.get(purchase_id)
            && sp.default_buy_limit > 0
        {
            let per_buy = shop_purchase_yield(sp, item_id);
            let max_buys = remaining_shop_purchases(sp, &self.req.profile, 0);
            return per_buy > 0 && shortfall_u64.div_ceil(per_buy) <= max_buys;
        }
        true
    }

    fn score_unit(&self, item_id: &str, u: &UnitEstimate, is_root: bool) -> f64 {
        // Infeasible / dead / 0-slot / 0-output sources must NEVER beat any viable source
        // (even a negative-margin 0-time Shop purchase where net_gp / 1e-6 = -5e6!).
        if !u.feasible() {
            return -1e30;
        }
        if u.unsafe_input {
            // Prefer funded sources without a death or lethal exposure. Retain risky
            // sources for explicit comparisons and when no alternative exists.
            return -1e20;
        }
        let t = denominator_hours(u.active_hours, u.passive_hours, self.req.denominator);
        if is_root {
            let sell = self.root_sale_value(item_id);
            let denom = t.max(1e-6);
            match self.req.objective {
                ObjectiveMetric::TrueNetGpPerHr => (sell + u.net_gp) / denom,
                ObjectiveMetric::EffectiveTargetXpPerHr => u.target_xp / denom,
                ObjectiveMetric::TotalXpPerHr => u.total_xp / denom,
                ObjectiveMetric::FastestTime => -t,
                ObjectiveMetric::BestAfkSchedule => {
                    // Prefer strong hourly rate with low passive stall
                    (sell + u.net_gp) / denom + u.total_xp / denom * 0.1
                }
            }
        } else {
            match self.req.objective {
                ObjectiveMetric::FastestTime => -t,
                ObjectiveMetric::TrueNetGpPerHr => u.net_gp - self.time_price * t,
                ObjectiveMetric::BestAfkSchedule => {
                    u.net_gp + 0.1 * u.total_xp - self.time_price * t
                }
                ObjectiveMetric::EffectiveTargetXpPerHr => u.target_xp - self.time_price * t,
                ObjectiveMetric::TotalXpPerHr => u.total_xp - self.time_price * t,
            }
        }
    }

    fn fastest_time_lower_bound(&self, est: &UnitEstimate) -> f64 {
        match self.req.denominator {
            RateDenominator::WallClockMax => est.active_hours.max(est.passive_hours),
            // Under ActiveTime, adding a small active input can reduce denominator_hours
            // from passive_hours to active_hours, so only active_hours is monotone.
            RateDenominator::ActiveTime => est.active_hours,
        }
    }

    fn is_time_pruned(&self, est: &UnitEstimate, time_bound: Option<f64>) -> bool {
        time_bound.is_some_and(|bound| {
            !est.feasible()
                || est.unsafe_input
                || est.uses_bank_fallback
                || self.fastest_time_lower_bound(est) > bound + 1e-6
        })
    }

    fn estimate_bank_unit(
        &mut self,
        item_id: &str,
        is_currency: bool,
        is_root: bool,
        path_key: &str,
        finite_demand: Option<FiniteDemand>,
    ) -> UnitEstimate {
        let ov = find_override(self.req, path_key, item_id);
        let is_curr =
            is_currency || self.catalog.currencies.contains_key(item_id) || is_gp_currency(item_id);
        let available = if finite_demand.is_some_and(|fd| fd.bank_drawn) {
            0
        } else {
            self.remaining_bank_stock(item_id, is_curr)
        };
        let needed = finite_demand.map_or(1, |fd| ceil_finite(fd.units).max(1));
        let usable = available >= needed
            && should_use_bank_first(
                self.req,
                is_root,
                ov,
                true,
                bank_is_pinned(self.req, item_id, ov),
            );
        UnitEstimate {
            active_hours: if usable { 0.0 } else { 1e9 },
            net_gp: -self.bank_value(item_id),
            uses_bank_fallback: true,
            ..UnitEstimate::default()
        }
    }

    /// Evaluates one candidate source and its recursive dependencies.
    /// Returns `(estimate, used_items, used_sources, hit_external_cycle, qty_sensitive)` where
    /// `hit_external_cycle` is `true` if any cycle check pruned against an ancestor outside `item_id`.
    #[allow(clippy::too_many_arguments)]
    fn standalone_probe_for_candidate(
        &mut self,
        item_id: &str,
        cand: &CandidateSource,
        path_key: Option<&str>,
        ov: Option<&ChainNodeOverride>,
        reward_kind: Option<&SourceKind>,
        reward_mode_id: Option<&str>,
        setup: Option<&SkillLoadout>,
        finite_demand: Option<FiniteDemand>,
        combat_activity: bool,
    ) -> (StandaloneProbeRef, bool) {
        let cache_ov_key = path_key
            .and_then(|pk| find_override_key(self.req, pk, item_id))
            .or_else(|| {
                (path_key.is_none() && self.req.node_overrides.contains_key(item_id))
                    .then_some(item_id)
            })
            .unwrap_or("");
        let passive_quantity = finite_demand
            .filter(|_| self.price_shortfall)
            .and_then(|fd| passive_quote_quantity(self.catalog, &cand.kind, item_id, fd.units));
        let key = ProbeKey::new(
            item_id,
            &cand.source_id,
            cache_ov_key,
            setup,
            passive_quantity,
            combat_activity,
        );
        // Orders always use the time objective. Their per-estimator table
        // can serve as the local table for every resolution on that profile.
        let local = self
            .order_prices
            .as_deref_mut()
            .unwrap_or(&mut self.standalone_cache);
        let computed = if let Some(hit) = key.find(local) {
            hit
        } else if let Some(hit) = self
            .shared_prices
            .and_then(|s| s.candidate.read().ok().and_then(|g| key.find(&g)))
        {
            local.insert(key.owned(), std::sync::Arc::clone(&hit));
            hit
        } else {
            let loadout = setup.cloned().unwrap_or_else(|| {
                effective_loadout_for_source(
                    self.catalog,
                    &self.req.profile,
                    &cand.kind,
                    cand.skill_id.as_deref(),
                    ov,
                    None,
                    access::is_goal_procurement_mode(&self.req.mode),
                    self.req.no_bank_consumables,
                    self.req.preview_locked,
                )
            });
            let fishing_prio = match &self.req.target {
                ChainTarget::SkillAction(SkillActionTarget::Fishing {
                    recipe_id,
                    priority_product_id,
                }) if matches!(
                    &cand.kind,
                    SourceKind::Gathering {
                        skill_id,
                        recipe_id: rid
                    } if skill_id == "MelvorBase:Fishing" && rid == recipe_id
                ) =>
                {
                    priority_product_id.as_deref()
                }
                _ => Some(item_id),
            };
            let artisan_mode = match &self.req.target {
                ChainTarget::SkillAction(SkillActionTarget::Artisan {
                    recipe_id,
                    alternative_reward_mode_id,
                    ..
                }) if matches!(
                    &cand.kind,
                    SourceKind::Recipe { recipe_id: rid, .. } if rid == recipe_id
                ) =>
                {
                    alternative_reward_mode_id.as_deref()
                }
                _ => None,
            };
            let computed = std::sync::Arc::new(estimate_source_unit_standalone(
                self.catalog,
                self.req,
                &loadout,
                reward_kind.unwrap_or(&cand.kind),
                item_id,
                cand.expected_quantity_per_action,
                self.target_skill_id.as_deref(),
                &self.schedule,
                ov,
                fishing_prio,
                reward_mode_id.or(artisan_mode),
                reward_mode_id.is_some(),
                combat_activity,
                passive_quantity,
                self.probes.as_ref(),
            ));
            if let Some(shared) = self.shared_prices
                && !self
                    .probes
                    .as_ref()
                    .and_then(probes::Scope::token)
                    .is_some_and(crate::runner::SimJobToken::is_cancelled)
            {
                let stored = key.owned();
                shared
                    .write_candidate()
                    .insert(stored, std::sync::Arc::clone(&computed));
            }
            local.insert(key.owned(), std::sync::Arc::clone(&computed));
            computed
        };
        (computed, passive_quantity.is_some())
    }

    /// Price an unopened container optimistically. The hunt must take at
    /// least this long even with free supplies and no cycle constraints.
    /// Hunting probes are independent of demand, and rounding a variable
    /// yield up to one whole action can only make a small order slower.
    fn minimum_hunt_hours(&mut self, item: &str) -> f64 {
        if let Some(&floor) = self.choices.hunt_floors.get(item) {
            return floor;
        }
        if let Some(floor) = self
            .shared_prices
            .and_then(|s| s.choices.read().ok()?.hunt_floors.get(item).copied())
        {
            self.choices.hunt_floors.insert(item.to_owned(), floor);
            return floor;
        }
        let candidates = self.candidates(item, false, None);
        let mut floor = f64::INFINITY;
        for candidate in candidates.iter() {
            if matches!(candidate.kind, SourceKind::UseBankStock) {
                continue;
            }
            let SourceKind::Gathering {
                skill_id,
                recipe_id,
            } = &candidate.kind
            else {
                floor = 0.0;
                break;
            };
            let Some(animal) = self
                .catalog
                .hunting_animals
                .get(recipe_id)
                .filter(|_| skill_id == "MelvorBase:Hunting")
            else {
                floor = 0.0;
                break;
            };
            let kits = self.kits(animal);
            if kits.is_empty() {
                floor = 0.0;
                break;
            }
            for (_, kit) in kits.iter() {
                let (probe, _) = self.standalone_probe_for_candidate(
                    item,
                    candidate,
                    None,
                    None,
                    None,
                    None,
                    Some(kit),
                    None,
                    false,
                );
                floor = floor.min(probe.0.active_hours);
            }
        }
        if !floor.is_finite() {
            floor = 0.0;
        }
        if self
            .probes
            .as_ref()
            .and_then(probes::Scope::token)
            .is_some_and(|t| t.is_cancelled())
        {
            return 0.;
        }
        self.choices.hunt_floors.insert(item.to_owned(), floor);
        if let Some(shared) = self.shared_prices {
            shared
                .write_choices()
                .hunt_floors
                .entry(item.to_owned())
                .or_insert(floor);
        }
        floor
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_candidate_unit(
        &mut self,
        item_id: &str,
        cand: &CandidateSource,
        path_key: Option<&str>,
        ancestor_items: &mut Vec<String>,
        ancestor_sources: &mut Vec<String>,
        proper_anc_items_len: usize,
        is_root: bool,
        finite_demand: Option<FiniteDemand>,
        time_bound: Option<f64>,
    ) -> (UnitEstimate, Vec<String>, Vec<String>, bool, bool) {
        if self
            .probes
            .as_ref()
            .and_then(probes::Scope::token)
            .is_some_and(|t| t.is_cancelled())
        {
            return (
                UnitEstimate {
                    active_hours: f64::INFINITY,
                    ..Default::default()
                },
                vec![],
                vec![],
                false,
                false,
            );
        }
        let ov = find_override(self.req, path_key.unwrap_or(item_id), item_id);
        if let SourceKind::Gathering {
            skill_id,
            recipe_id,
        } = &cand.kind
            && skill_id == "MelvorBase:Hunting"
            && ov.and_then(|o| o.loadout.as_ref()).is_none()
            && !(is_root
                && matches!(
                    self.req.target,
                    ChainTarget::SkillAction(SkillActionTarget::Hunting { .. })
                ))
            && let Some(animal) = self.catalog.hunting_animals.get(recipe_id)
        {
            // Do not choose a trap by its sale price. A high-tier recipe can
            // itself need the hide/string being collected on this branch.
            let track = proper_anc_items_len > 0
                && (self.hunting.pricing_supplies || self.hunting.depth >= 1)
                && finite_demand.is_none()
                && time_bound.is_none()
                && !self.pinned_branch(item_id, path_key);
            if track
                && let Some(price) = self.hunting.contexts.enter(
                    item_id,
                    Some(&cand.source_id),
                    self.hunting.depth,
                    ancestor_items,
                    ancestor_sources,
                )
            {
                self.quantity_sensitive |= price.4;
                return price;
            }
            let mut best: Option<contexts::Subprice> = None;
            let mut best_score = f64::NEG_INFINITY;
            let mut external = false;
            let mut qty_sens = finite_demand.is_some();
            let setups = self.kits(animal);
            if let Some(bound) = time_bound
                && !self.optimistic_hunts
                && self.hunting.depth < MAX_HUNTING_FINITE_DEPTH
                && !setups.is_empty()
            {
                let price_order = finite_demand.is_some()
                    && self.price_shortfall
                    && self.req.objective != ObjectiveMetric::BestAfkSchedule;
                let mut any_kit_qty_sens = false;
                let any_viable = setups.iter().any(|(_, kit)| {
                    let adjusted;
                    let kit = if ov.is_some() || self.req.no_bank_consumables {
                        adjusted = effective_loadout_for_source(
                            self.catalog,
                            &self.req.profile,
                            &cand.kind,
                            Some(skill_id),
                            ov,
                            Some(kit.clone()),
                            false,
                            self.req.no_bank_consumables,
                            self.req.preview_locked,
                        );
                        &adjusted
                    } else {
                        kit
                    };
                    let (probe, used_passive_qty) = self.standalone_probe_for_candidate(
                        item_id,
                        cand,
                        path_key,
                        ov,
                        None,
                        None,
                        Some(kit),
                        finite_demand,
                        false,
                    );
                    let mut est = probe.0.clone();
                    if finite_demand.is_some() && (used_passive_qty || est.units_per_action > 1.0) {
                        any_kit_qty_sens = true;
                    }
                    if let Some(fd) = finite_demand
                        && price_order
                        && est.units_per_action > 1.0
                    {
                        let scale = batch_scale_for_demand(
                            self.catalog,
                            &cand.kind,
                            item_id,
                            est.units_per_action,
                            fd.units,
                        );
                        est.active_hours *= scale;
                        est.passive_hours *= scale;
                    }
                    !self.is_time_pruned(&est, Some(bound))
                });
                if !any_viable {
                    return (
                        UnitEstimate {
                            active_hours: 1e9,
                            ..UnitEstimate::default()
                        },
                        vec![item_id.to_string()],
                        vec![cand.source_id.clone()],
                        false,
                        any_kit_qty_sens,
                    );
                }
            }
            if !self.optimistic_hunts {
                self.price_hunting_supplies(&setups, finite_demand.is_some());
            }
            let check_supply = self.hunting.pricing_supplies
                && finite_demand.is_none()
                && self.shortcut_hunting_tiers();
            let mut kit_orders = KitOrders::default();
            let entry_bank = finite_demand.map(|_| self.snapshot_bank_reservations());
            let mut best_bank: Option<BankReservations> = None;
            for (_, kit) in setups.iter() {
                if let Some(snap) = &entry_bank {
                    self.restore_bank_reservations(snap.clone());
                }
                let adjusted;
                let kit = if ov.is_some() || self.req.no_bank_consumables {
                    adjusted = effective_loadout_for_source(
                        self.catalog,
                        &self.req.profile,
                        &cand.kind,
                        Some(skill_id),
                        ov,
                        Some(kit.clone()),
                        false,
                        self.req.no_bank_consumables,
                        self.req.preview_locked,
                    );
                    &adjusted
                } else {
                    kit
                };
                let local_bound = if self.req.objective == ObjectiveMetric::FastestTime {
                    let best_bound = best.as_ref().and_then(|entry| {
                        (best_score > -1e20
                            && !entry.0.uses_bank_fallback
                            && !entry.0.unpriced_hunt)
                            .then_some(-best_score)
                    });
                    match (time_bound, best_bound) {
                        (Some(a), Some(b)) => Some(a.min(b)),
                        (Some(a), None) => Some(a),
                        (None, Some(b)) => Some(b),
                        (None, None) => None,
                    }
                } else {
                    None
                };
                if check_supply && let Some(id) = self.missing_hunt_supply(animal, kit) {
                    self.quantity_sensitive |= is_root;
                    if let Some(t) = self.hunting.contexts.tracking() {
                        t.item(id);
                    }
                    external |= ancestor_items[..proper_anc_items_len]
                        .iter()
                        .any(|a| a == id);
                    continue;
                }
                let mut entry = self.evaluate_with_setup(
                    item_id,
                    cand,
                    path_key,
                    ancestor_items,
                    ancestor_sources,
                    proper_anc_items_len,
                    is_root,
                    Some(kit),
                    finite_demand,
                    local_bound,
                    (setups.len() > 1).then_some(&mut kit_orders),
                );
                external |= entry.3;
                qty_sens |= entry.4;
                let score = self.score_unit(item_id, &entry.0, is_root);
                if score > best_score {
                    best_score = score;
                    entry.0.hunt_setup = Some(Box::new(kit.clone()));
                    best = Some(entry);
                    best_bank = finite_demand.map(|_| self.snapshot_bank_reservations());
                }
            }
            let price = if let Some(mut entry) = best {
                if let Some(snap) = best_bank.or(entry_bank) {
                    self.restore_bank_reservations(snap);
                }
                entry.3 = external;
                entry.4 = qty_sens;
                entry
            } else if check_supply && !setups.is_empty() {
                if let Some(snap) = entry_bank {
                    self.restore_bank_reservations(snap);
                }
                // Every offered kit was missing an input. The default
                // loadout cannot stand in for a funded kit.
                (
                    UnitEstimate {
                        active_hours: 1e9,
                        ..Default::default()
                    },
                    vec![item_id.to_owned()],
                    vec![cand.source_id.clone()],
                    external,
                    qty_sens,
                )
            } else {
                if let Some(snap) = entry_bank {
                    self.restore_bank_reservations(snap);
                }
                self.evaluate_with_setup(
                    item_id,
                    cand,
                    path_key,
                    ancestor_items,
                    ancestor_sources,
                    proper_anc_items_len,
                    is_root,
                    None,
                    finite_demand,
                    time_bound,
                    None,
                )
            };
            if track {
                self.hunting.contexts.leave(
                    item_id,
                    Some(&cand.source_id),
                    self.hunting.depth,
                    ancestor_items,
                    ancestor_sources,
                    &price,
                );
            }
            return price;
        }
        self.evaluate_with_setup(
            item_id,
            cand,
            path_key,
            ancestor_items,
            ancestor_sources,
            proper_anc_items_len,
            is_root,
            None,
            finite_demand,
            time_bound,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_with_setup(
        &mut self,
        item_id: &str,
        cand: &CandidateSource,
        path_key: Option<&str>,
        ancestor_items: &mut Vec<String>,
        ancestor_sources: &mut Vec<String>,
        proper_anc_items_len: usize,
        is_root: bool,
        setup: Option<&SkillLoadout>,
        finite_demand: Option<FiniteDemand>,
        time_bound: Option<f64>,
        mut kit_orders: Option<&mut KitOrders>,
    ) -> (UnitEstimate, Vec<String>, Vec<String>, bool, bool) {
        let lookup_path = path_key.unwrap_or(item_id);
        let ov = find_override(self.req, lookup_path, item_id);
        let is_currency_item =
            self.catalog.currencies.contains_key(item_id) || is_gp_currency(item_id);
        if matches!(cand.kind, SourceKind::UseBankStock) {
            let est = self.estimate_bank_unit(
                item_id,
                is_currency_item,
                is_root,
                lookup_path,
                finite_demand,
            );
            if est.active_hours == 0.0
                && let Some(fd) = finite_demand
                && !fd.bank_drawn
            {
                self.record_bank_draw(item_id, is_currency_item, ceil_finite(fd.units).max(1));
            }
            let qty_sens = finite_demand.is_some()
                && (available_stock(&self.req.profile, item_id, is_currency_item) > 0
                    || self.has_active_bank_reservations());
            return (
                est,
                vec![item_id.to_string()],
                vec![cand.source_id.clone()],
                false,
                qty_sens,
            );
        }
        let reward_mode_id = match &cand.kind {
            SourceKind::RewardMode { reward_mode_id, .. } => Some(reward_mode_id.as_str()),
            _ => None,
        };
        let reward_kind = reward_mode_recipe(self.catalog, self.req, &cand.kind, item_id)
            .map(|(recipe, _)| reward_recipe_source(recipe));
        if (!self.req.preview_locked && !cand.status.is_unlocked())
            || (reward_mode_id.is_some() && reward_kind.is_none())
        {
            return (
                UnitEstimate {
                    active_hours: 1e9,
                    ..UnitEstimate::default()
                },
                vec![item_id.to_string()],
                vec![cand.source_id.clone()],
                false,
                false,
            );
        }
        let mut sub_qty_sensitive = false;
        if let Some(fd) = finite_demand
            && let SourceKind::ShopPurchase { purchase_id } = &cand.kind
            && let Some(sp) = self.catalog.shop_purchases.get(purchase_id)
            && sp.default_buy_limit > 0
        {
            sub_qty_sensitive = true;
            let per_buy = shop_purchase_yield(sp, item_id);
            let max_buys = remaining_shop_purchases(sp, &self.req.profile, 0);
            let need_units = ceil_finite(fd.units).max(1);
            if per_buy == 0 || need_units.div_ceil(per_buy) > max_buys {
                return (
                    UnitEstimate {
                        active_hours: 1e9,
                        net_gp: -1e12,
                        ..UnitEstimate::default()
                    },
                    vec![item_id.to_string()],
                    vec![cand.source_id.clone()],
                    false,
                    true,
                );
            }
        }
        let combat_activity = is_root && matches!(self.req.target, ChainTarget::Combat(_));
        let (probe, used_passive_qty) = self.standalone_probe_for_candidate(
            item_id,
            cand,
            path_key,
            ov,
            reward_kind.as_ref(),
            reward_mode_id,
            setup,
            finite_demand,
            combat_activity,
        );
        let mut est = probe.0.clone();
        let item_deps = &probe.1;
        let curr_deps = &probe.2;
        sub_qty_sensitive |= used_passive_qty;

        if !est.feasible() {
            return (
                est,
                vec![item_id.to_string()],
                vec![cand.source_id.clone()],
                false,
                sub_qty_sensitive,
            );
        }

        // A finite order earns XP and spends time only on ingredients still
        // needed after withdrawing stock. Credit full actions for rounded
        // batches, keeping their XP and duration on the same basis.
        // The parent already charges its full GP bill. Only newly earned
        // gold offsets it. Wallet withdrawals and bank-only fallbacks did
        // not reach this production branch. The root is valued separately.
        let earned_gold = is_gp_currency(item_id);
        if earned_gold && !is_root {
            est.net_gp += 1.;
        }
        let price_order = finite_demand.is_some()
            && self.price_shortfall
            && self.req.objective != ObjectiveMetric::BestAfkSchedule;
        let mut batch_scale = 1.0;
        if let Some(fd) = finite_demand
            && est.units_per_action > 1.0
        {
            sub_qty_sensitive = true;
            batch_scale = batch_scale_for_demand(
                self.catalog,
                &cand.kind,
                item_id,
                est.units_per_action,
                fd.units,
            );
            if price_order {
                est.active_hours *= batch_scale;
                est.passive_hours *= batch_scale;
                est.net_gp *= batch_scale;
                // All copies above demand are saleable once. The root
                // receives its requested sale value later, in score_unit.
                if batch_scale > 1.0 && (!is_currency_item || (earned_gold && is_root)) {
                    let value = if is_root {
                        self.root_sale_value(item_id)
                    } else {
                        surplus_value(self.catalog, self.req, ov, item_id, self.probes.as_ref())
                    };
                    est.net_gp += value * (batch_scale - 1.0);
                }
                est.target_xp *= batch_scale;
                est.total_xp *= batch_scale;
            }
        }

        if self.is_time_pruned(&est, time_bound) {
            return (
                UnitEstimate {
                    active_hours: 1e9,
                    ..UnitEstimate::default()
                },
                vec![item_id.to_string()],
                vec![cand.source_id.clone()],
                false,
                sub_qty_sensitive,
            );
        }

        let mut used_items = vec![item_id.to_string()];
        let mut used_sources = vec![cand.source_id.clone()];
        if can_take_damage(&cand.kind) {
            for fid in self_sustain_passive_foods_for_source(
                self.catalog,
                self.req,
                &cand.kind,
                cand.skill_id.as_deref(),
                ov,
                setup,
            ) {
                push_unique_str(&mut used_items, &fid);
                if let Some((w_items, w_sources)) =
                    ReachableSourceCache::find_repeatable_item_witness_avoiding(
                        self.catalog,
                        &self.req.profile,
                        &fid,
                        ancestor_items,
                        ancestor_sources,
                        Some(&cand.source_id),
                        self.req.preview_locked,
                        self.req.displace_global_buffs,
                    )
                {
                    merge_path_ids(&mut used_items, w_items);
                    merge_path_ids(&mut used_sources, w_sources);
                }
            }
        }
        let mut hit_external_cycle = false;
        let hunting_input = matches!(&cand.kind, SourceKind::Gathering { skill_id, .. }
            if skill_id == "MelvorBase:Hunting");
        let thieving_input = matches!(&cand.kind, SourceKind::Gathering { skill_id, .. }
            if skill_id == "MelvorBase:Thieving");
        let consumable_input = hunting_input || thieving_input;

        ancestor_sources.push(cand.source_id.clone());
        for dep in item_deps {
            let steady_qty = dep.steady_rate();
            let dep_id = dep.id.as_str();
            if finite_demand.is_none() && steady_qty <= 0.0 {
                continue;
            }
            if finite_demand.is_some() && dep.rate <= 0.0 && dep.min_required == 0 {
                continue;
            }
            // Only node overrides inspect the path. Keep even a bare root
            // override here, since a child may produce the root item too.
            let child_path = path_key
                .filter(|_| !self.req.node_overrides.is_empty())
                .map(|pk| {
                    if consumable_input {
                        format!("{pk}/consumable:{dep_id}")
                    } else {
                        format!("{pk}/{dep_id}")
                    }
                });
            let child_lookup = child_path.as_deref().unwrap_or(dep_id);
            // Never value the sale as a withdrawal or pick a different
            // acquisition source whose own costs may include gold.
            if matches!(cand.kind, SourceKind::SellItem { .. }) {
                let Some(harvest) = self.harvest_for_sale(cand) else {
                    est.active_hours = f64::INFINITY;
                    continue;
                };
                let child_fd = finite_demand.map(|fd| {
                    let raw_total =
                        (fd.units * dep.rate * batch_scale).max(dep.min_required as f64);
                    let units = ceil_finite(raw_total).max(1) as f64;
                    if dep.min_required > 0
                        || (units - fd.units * dep.rate * batch_scale).abs() > 1e-9
                    {
                        sub_qty_sensitive = true;
                    }
                    FiniteDemand {
                        units,
                        bank_drawn: true,
                    }
                });
                let add_qty = if let (Some(fd), Some(cfd)) = (finite_demand, child_fd)
                    && price_order
                {
                    cfd.units / fd.units
                } else {
                    steady_qty
                };
                let harvest_bound = time_bound
                    .filter(|_| add_qty > 1e-12)
                    .map(|tb| (tb + 1e-6) / add_qty);
                let depth = ancestor_items.len();
                ancestor_items.push(dep_id.to_owned());
                let (value, items, sources, external, sub_sens) = self.evaluate_candidate_unit(
                    dep_id,
                    &harvest,
                    child_path.as_deref(),
                    ancestor_items,
                    ancestor_sources,
                    depth,
                    false,
                    child_fd,
                    harvest_bound,
                );
                ancestor_items.pop();
                hit_external_cycle |= external;
                sub_qty_sensitive |= sub_sens;
                merge_path_ids(&mut used_items, items);
                merge_path_ids(&mut used_sources, sources);
                est.add_input(&value, add_qty);
                if self.is_time_pruned(&est, time_bound) {
                    ancestor_sources.pop();
                    return (
                        UnitEstimate {
                            active_hours: 1e9,
                            ..UnitEstimate::default()
                        },
                        used_items,
                        used_sources,
                        hit_external_cycle,
                        sub_qty_sensitive,
                    );
                }
                continue;
            }
            if let Some(fd) = finite_demand {
                let raw_total = (fd.units * dep.rate * batch_scale).max(dep.min_required as f64);
                let total_needed_u64 = ceil_finite(raw_total);
                if total_needed_u64 == 0 {
                    continue;
                }
                if dep.min_required > 0
                    || (dep.rate * batch_scale - (dep.rate * batch_scale).round()).abs() > 1e-9
                    || (total_needed_u64 as f64 - raw_total).abs() > 1e-9
                {
                    sub_qty_sensitive = true;
                }
                let dep_ov = find_override(self.req, child_lookup, dep_id);
                let dep_bank_pinned = bank_is_pinned(self.req, dep_id, dep_ov);
                let use_bank =
                    should_use_bank_first(self.req, false, dep_ov, false, dep_bank_pinned);
                let stock = if use_bank {
                    self.remaining_bank_stock(dep_id, false)
                } else {
                    0
                };
                if consumable_input
                    || (use_bank && (stock > 0 || self.has_active_bank_reservations()))
                {
                    sub_qty_sensitive = true;
                }
                let drawn_u64 = if use_bank {
                    total_needed_u64.min(stock)
                } else {
                    0
                };
                if drawn_u64 > 0 {
                    self.record_bank_draw(dep_id, false, drawn_u64);
                }
                let shortfall_u64 = total_needed_u64.saturating_sub(drawn_u64);
                if shortfall_u64 == 0 {
                    if price_order
                        || consumable_input
                        || dep_bank_pinned
                        || !self.has_repeatable_source(
                            dep_id,
                            false,
                            child_path.as_deref(),
                            ancestor_items,
                            ancestor_sources,
                        )
                    {
                        let consumed_from_bank =
                            (drawn_u64 as f64).min(fd.units * dep.rate * batch_scale);
                        if consumed_from_bank > 0.0 {
                            let opp = -item_opportunity_value_gp(self.catalog, dep_id);
                            est.net_gp += opp * (consumed_from_bank / fd.units);
                        }
                        push_unique_str(&mut used_items, dep_id);
                        continue;
                    }
                    // Repricing a repeatable source can expose another supplier
                    // that is worth testing on the original order.
                    if ancestor_items.iter().any(|a| a == dep_id) {
                        if ancestor_items[..proper_anc_items_len]
                            .iter()
                            .any(|a| a == dep_id)
                        {
                            hit_external_cycle = true;
                        }
                        continue;
                    }
                    let (dep_est, dep_items, dep_sources, dep_hit_ext, _) = self
                        .best_unit_for_item(
                            dep_id,
                            child_path.as_deref(),
                            ancestor_items,
                            ancestor_sources,
                            None,
                        );
                    if dep_hit_ext {
                        hit_external_cycle = true;
                    }
                    merge_path_ids(&mut used_items, dep_items);
                    merge_path_ids(&mut used_sources, dep_sources);
                    est.add_input(&dep_est, steady_qty);
                    if self.is_time_pruned(&est, time_bound) {
                        ancestor_sources.pop();
                        return (
                            UnitEstimate {
                                active_hours: 1e9,
                                ..UnitEstimate::default()
                            },
                            used_items,
                            used_sources,
                            hit_external_cycle,
                            sub_qty_sensitive,
                        );
                    }
                    continue;
                }
                if hunting_input && self.optimistic_hunts {
                    est.unpriced_hunt = true;
                    continue;
                }
                if price_order && drawn_u64 > 0 {
                    let consumed_from_bank =
                        (drawn_u64 as f64).min(fd.units * dep.rate * batch_scale);
                    if consumed_from_bank > 0.0 {
                        let opp = -item_opportunity_value_gp(self.catalog, dep_id);
                        est.net_gp += opp * (consumed_from_bank / fd.units);
                    }
                    push_unique_str(&mut used_items, dep_id);
                }
                if ancestor_items.iter().any(|a| a == dep_id) {
                    if consumable_input {
                        est.active_hours = 1e9;
                    }
                    if ancestor_items[..proper_anc_items_len]
                        .iter()
                        .any(|a| a == dep_id)
                    {
                        hit_external_cycle = true;
                    }
                    continue;
                }
                let child_fd = FiniteDemand {
                    units: shortfall_u64 as f64,
                    bank_drawn: use_bank,
                };
                let add_qty = if price_order {
                    shortfall_u64 as f64 / fd.units
                } else if steady_qty > 0.0 {
                    steady_qty
                } else {
                    shortfall_u64 as f64 / fd.units
                };
                // Opening a survey find can lead back to the very materials
                // being priced through several layers of traps. Only prune
                // when even the unencumbered hunt loses to a funded source.
                if let Some(bound) = time_bound
                    && matches!(cand.kind, SourceKind::Openable { .. })
                    && self.req.node_overrides.is_empty()
                    && !self.req.no_bank_consumables
                    // The finite child cannot withdraw the same stock twice.
                    // A depth/budget fallback may look at a steady unit instead.
                    && self.finite_eval_budget > 0
                    && ancestor_items.len() < MAX_FINITE_DEMAND_DEPTH
                    && (child_fd.bank_drawn || available_stock(&self.req.profile, dep_id, false) == 0)
                    && est.active_hours + add_qty * self.minimum_hunt_hours(dep_id) > bound + 1e-6
                {
                    ancestor_sources.pop();
                    est.active_hours = 1e9;
                    return (est, used_items, used_sources, hit_external_cycle, true);
                }
                if hunting_input
                    && self.hunting.depth >= MAX_HUNTING_FINITE_DEPTH
                    && !self.pinned_branch(dep_id, child_path.as_deref())
                {
                    let quote = (self.hunting.depth == MAX_HUNTING_FINITE_DEPTH)
                        .then(|| {
                            self.hunting.quotes_by_tier.0[0]
                                .as_ref()?
                                .get(dep_id)
                                .map(|(q, _)| q)
                        })
                        .flatten();
                    if let Some(quote) = quote
                        && memo_compatible(quote, ancestor_items, ancestor_sources)
                        && self.hunting_quote_fits_finite(quote, dep_id, shortfall_u64)
                    {
                        extend_unique_strs(&mut used_items, &quote.used_items);
                        extend_unique_strs(&mut used_sources, &quote.used_sources);
                        est.add_input(&quote.estimate, add_qty);
                        if self.is_time_pruned(&est, time_bound) {
                            ancestor_sources.pop();
                            return (
                                UnitEstimate {
                                    active_hours: 1e9,
                                    ..UnitEstimate::default()
                                },
                                used_items,
                                used_sources,
                                hit_external_cycle,
                                sub_qty_sensitive,
                            );
                        }
                    } else {
                        est.active_hours = 1e9;
                        hit_external_cycle |= quote.is_some();
                    }
                    continue;
                }
                let prev_depth = self.hunting.depth;
                if hunting_input {
                    self.hunting.depth = (prev_depth + 1).min(MAX_HUNTING_FINITE_DEPTH);
                }
                let mut lookup = |solver: &mut Self| {
                    solver.best_unit_for_item(
                        dep_id,
                        child_path.as_deref(),
                        ancestor_items,
                        ancestor_sources,
                        Some(child_fd),
                    )
                };
                let (dep_est, dep_items, dep_sources, dep_hit_ext, dep_sens) = if let Some(orders) =
                    kit_orders.as_deref_mut()
                    && self.finite_eval_budget > 0
                    && !self.hunting.pricing_supplies
                    && !self.has_active_bank_reservations()
                {
                    let key = (
                        dep_id.to_owned(),
                        shortfall_u64,
                        use_bank,
                        self.hunting.priced.len(),
                    );
                    if let Some(quote) = orders.get(&key) {
                        quote.clone()
                    } else {
                        let quote = lookup(self);
                        if quote.3
                            && self.finite_eval_budget > 0
                            && self.hunting.priced.len() == key.3
                            && !self.has_active_bank_reservations()
                        {
                            orders.insert(key, quote.clone());
                        }
                        quote
                    }
                } else {
                    lookup(self)
                };
                self.hunting.depth = prev_depth;
                if dep_hit_ext {
                    hit_external_cycle = true;
                }
                sub_qty_sensitive |= dep_sens;
                merge_path_ids(&mut used_items, dep_items);
                merge_path_ids(&mut used_sources, dep_sources);
                est.add_input(&dep_est, add_qty);
                if self.is_time_pruned(&est, time_bound) {
                    ancestor_sources.pop();
                    return (
                        UnitEstimate {
                            active_hours: 1e9,
                            ..UnitEstimate::default()
                        },
                        used_items,
                        used_sources,
                        hit_external_cycle,
                        sub_qty_sensitive,
                    );
                }
                continue;
            }
            let qty = steady_qty;
            if let Some(bound) = time_bound
                && matches!(cand.kind, SourceKind::Openable { .. })
                && self.req.node_overrides.is_empty()
                && !self.req.no_bank_consumables
                && available_stock(&self.req.profile, dep_id, false) == 0
                && est.active_hours + qty * self.minimum_hunt_hours(dep_id) > bound + 1e-6
            {
                ancestor_sources.pop();
                est.active_hours = 1e9;
                return (
                    est,
                    used_items,
                    used_sources,
                    hit_external_cycle,
                    sub_qty_sensitive,
                );
            }
            if hunting_input {
                self.quantity_sensitive |= is_root;
                let bank = self.estimate_bank_unit(dep_id, false, false, child_lookup, None);
                let units = match self.req.mode {
                    CalcMode::TargetQuantity(units) if is_root => units.max(1),
                    _ => 1,
                };
                if bank.active_hours == 0.
                    && self.req.profile.owned_pool.consumable_quantity(dep_id)
                        >= (qty * units as f64).ceil() as u64
                {
                    push_unique_str(&mut used_items, dep_id);
                    est.net_gp += bank.net_gp * qty;
                    continue;
                }
                if self.optimistic_hunts {
                    est.unpriced_hunt = true;
                    continue;
                }
            }
            if let Some(t) = self.hunting.contexts.tracking() {
                t.item(dep_id);
            }
            if ancestor_items.iter().any(|a| a == dep_id) {
                if consumable_input {
                    est.active_hours = 1e9;
                }
                if ancestor_items[..proper_anc_items_len]
                    .iter()
                    .any(|a| a == dep_id)
                {
                    hit_external_cycle = true;
                }
                continue;
            }
            // During the supply search, only link to a complete, compatible
            // solution from the previous round. A different active ancestor
            // can invalidate a quote. Re-solve that one branch with its pins.
            let retry = if hunting_input {
                let quote = self
                    .hunting
                    .quotes_by_tier
                    .quote(self.hunting.depth, dep_id)
                    .map(|(q, _)| q);
                // Pathless quotes cannot price a pin at or below this trap.
                // Follow only that path past the normal search depth. Cycle
                // guards still apply and its unpinned siblings stay bounded.
                let pinned = self.pinned_branch(dep_id, child_path.as_deref());
                if let Some(quote) = quote
                    && !pinned
                    && self.hunting.contexts.tracking().map_or_else(
                        || memo_compatible(quote, ancestor_items, ancestor_sources),
                        |t| t.compatible(quote, ancestor_items, ancestor_sources),
                    )
                {
                    extend_unique_strs(&mut used_items, &quote.used_items);
                    extend_unique_strs(&mut used_sources, &quote.used_sources);
                    est.add_input(&quote.estimate, qty);
                    if self.is_time_pruned(&est, time_bound) {
                        ancestor_sources.pop();
                        return (
                            UnitEstimate {
                                active_hours: 1e9,
                                ..UnitEstimate::default()
                            },
                            used_items,
                            used_sources,
                            hit_external_cycle,
                            sub_qty_sensitive,
                        );
                    }
                    continue;
                }
                if !pinned && (self.hunting.depth >= MAX_HUNTING_FINITE_DEPTH || quote.is_none()) {
                    est.active_hours = 1e9;
                    hit_external_cycle |= quote.is_some();
                    continue;
                }
                hit_external_cycle = true;
                let prev = self.hunting.depth;
                self.hunting.depth = (prev + 1).min(MAX_HUNTING_FINITE_DEPTH);
                Some(prev)
            } else {
                None
            };
            let (dep_est, dep_items, dep_sources, dep_hit_ext, dep_sens) = self.best_unit_for_item(
                dep_id,
                child_path.as_deref(),
                ancestor_items,
                ancestor_sources,
                None,
            );
            if let Some(prev) = retry {
                self.hunting.depth = prev;
            }
            if dep_hit_ext {
                hit_external_cycle = true;
            }
            sub_qty_sensitive |= dep_sens;
            merge_path_ids(&mut used_items, dep_items);
            merge_path_ids(&mut used_sources, dep_sources);
            est.add_input(&dep_est, qty);
            if self.is_time_pruned(&est, time_bound) {
                ancestor_sources.pop();
                return (
                    UnitEstimate {
                        active_hours: 1e9,
                        ..UnitEstimate::default()
                    },
                    used_items,
                    used_sources,
                    hit_external_cycle,
                    sub_qty_sensitive,
                );
            }
        }
        for dep in curr_deps {
            let steady_qty = dep.steady_rate();
            let cid = dep.id.as_str();
            if !self.req.routes_currency(cid) {
                continue;
            }
            if finite_demand.is_none() && steady_qty <= 0.0 {
                continue;
            }
            if finite_demand.is_some() && dep.rate <= 0.0 && dep.min_required == 0 {
                continue;
            }
            if let Some(t) = self.hunting.contexts.tracking() {
                t.item(cid);
            }
            if ancestor_items.iter().any(|a| a == cid) {
                if ancestor_items[..proper_anc_items_len]
                    .iter()
                    .any(|a| a == cid)
                {
                    hit_external_cycle = true;
                }
                continue;
            }
            let child_path = path_key
                .filter(|_| !self.req.node_overrides.is_empty())
                .map(|pk| format!("{pk}/{cid}"));
            let child_lookup = child_path.as_deref().unwrap_or(cid);
            if let Some(fd) = finite_demand {
                let raw_total = (fd.units * dep.rate * batch_scale).max(dep.min_required as f64);
                let total_needed_u64 = ceil_finite(raw_total);
                if total_needed_u64 == 0 {
                    continue;
                }
                if dep.min_required > 0
                    || (dep.rate * batch_scale - (dep.rate * batch_scale).round()).abs() > 1e-9
                    || (total_needed_u64 as f64 - raw_total).abs() > 1e-9
                {
                    sub_qty_sensitive = true;
                }
                let dep_ov = find_override(self.req, child_lookup, cid);
                let dep_bank_pinned = bank_is_pinned(self.req, cid, dep_ov);
                let use_bank =
                    should_use_bank_first(self.req, false, dep_ov, false, dep_bank_pinned);
                let wallet = if use_bank {
                    self.remaining_bank_stock(cid, true)
                } else {
                    0
                };
                if use_bank && (wallet > 0 || self.has_active_bank_reservations()) {
                    sub_qty_sensitive = true;
                }
                let drawn_u64 = if use_bank {
                    total_needed_u64.min(wallet)
                } else {
                    0
                };
                if drawn_u64 > 0 {
                    self.record_bank_draw(cid, true, drawn_u64);
                }
                let shortfall_u64 = total_needed_u64.saturating_sub(drawn_u64);
                if shortfall_u64 == 0 {
                    if price_order
                        || dep_bank_pinned
                        || !self.has_repeatable_source(
                            cid,
                            true,
                            child_path.as_deref(),
                            ancestor_items,
                            ancestor_sources,
                        )
                    {
                        push_unique_str(&mut used_items, cid);
                        continue;
                    }
                    let (dep_est, dep_items, dep_sources, dep_hit_ext, _) = self
                        .best_unit_for_currency(
                            cid,
                            child_path.as_deref(),
                            ancestor_items,
                            ancestor_sources,
                            None,
                        );
                    if dep_hit_ext {
                        hit_external_cycle = true;
                    }
                    merge_path_ids(&mut used_items, dep_items);
                    merge_path_ids(&mut used_sources, dep_sources);
                    est.add_input(&dep_est, steady_qty);
                    if self.is_time_pruned(&est, time_bound) {
                        ancestor_sources.pop();
                        return (
                            UnitEstimate {
                                active_hours: 1e9,
                                ..UnitEstimate::default()
                            },
                            used_items,
                            used_sources,
                            hit_external_cycle,
                            sub_qty_sensitive,
                        );
                    }
                    continue;
                }
                let child_fd = FiniteDemand {
                    units: shortfall_u64 as f64,
                    bank_drawn: use_bank,
                };
                let (dep_est, dep_items, dep_sources, dep_hit_ext, dep_sens) = self
                    .best_unit_for_currency(
                        cid,
                        child_path.as_deref(),
                        ancestor_items,
                        ancestor_sources,
                        Some(child_fd),
                    );
                if dep_hit_ext {
                    hit_external_cycle = true;
                }
                sub_qty_sensitive |= dep_sens;
                merge_path_ids(&mut used_items, dep_items);
                merge_path_ids(&mut used_sources, dep_sources);
                let add_qty = if price_order {
                    shortfall_u64 as f64 / fd.units
                } else if steady_qty > 0.0 {
                    steady_qty
                } else {
                    shortfall_u64 as f64 / fd.units
                };
                est.add_input(&dep_est, add_qty);
                if self.is_time_pruned(&est, time_bound) {
                    ancestor_sources.pop();
                    return (
                        UnitEstimate {
                            active_hours: 1e9,
                            ..UnitEstimate::default()
                        },
                        used_items,
                        used_sources,
                        hit_external_cycle,
                        sub_qty_sensitive,
                    );
                }
                continue;
            }
            // Compare the cost of earning only the expected shortfall. The
            // replay reserves whole payments from the shared wallet below.
            let qty = if is_gp_currency(cid)
                && self
                    .estimate_bank_unit(cid, true, false, child_lookup, None)
                    .active_hours
                    == 0.
            {
                self.quantity_sensitive |= is_root && self.req.profile.owned_pool.currency(cid) > 0;
                let units = match self.req.mode {
                    CalcMode::TargetQuantity(n) if is_root => n.max(1),
                    _ => 1,
                };
                (steady_qty
                    - self.req.profile.owned_pool.currency(cid).max(0) as f64 / units as f64)
                    .max(0.)
            } else {
                steady_qty
            };
            if qty == 0. {
                continue;
            }
            let (dep_est, dep_items, dep_sources, dep_hit_ext, dep_sens) = self
                .best_unit_for_currency(
                    cid,
                    child_path.as_deref(),
                    ancestor_items,
                    ancestor_sources,
                    None,
                );
            if dep_hit_ext {
                hit_external_cycle = true;
            }
            sub_qty_sensitive |= dep_sens;
            merge_path_ids(&mut used_items, dep_items);
            merge_path_ids(&mut used_sources, dep_sources);
            est.add_input(&dep_est, qty);
            if self.is_time_pruned(&est, time_bound) {
                ancestor_sources.pop();
                return (
                    UnitEstimate {
                        active_hours: 1e9,
                        ..UnitEstimate::default()
                    },
                    used_items,
                    used_sources,
                    hit_external_cycle,
                    sub_qty_sensitive,
                );
            }
        }
        ancestor_sources.pop();
        (
            est,
            used_items,
            used_sources,
            hit_external_cycle,
            sub_qty_sensitive,
        )
    }

    fn best_unit_for_item(
        &mut self,
        item_id: &str,
        path_key: Option<&str>,
        ancestor_items: &mut Vec<String>,
        ancestor_sources: &mut Vec<String>,
        finite_demand: Option<FiniteDemand>,
    ) -> (UnitEstimate, Vec<String>, Vec<String>, bool, bool) {
        if let Some((cached, qty_sens)) = self.lookup_memo(
            item_id,
            false,
            ancestor_items,
            ancestor_sources,
            finite_demand,
        ) {
            let res = (
                cached.estimate.clone(),
                cached.used_items.clone(),
                cached.used_sources.clone(),
                false,
                qty_sens,
            );
            if finite_demand.is_some()
                && (!cached.bank_items_used.is_empty() || !cached.bank_currencies_used.is_empty())
            {
                let items = cached.bank_items_used.clone();
                let currs = cached.bank_currencies_used.clone();
                self.replay_bank_draws(&items, &currs);
            }
            return res;
        }
        // Downgrade budget-exhausted finite demand before steady memo / context lookup
        // so subsequent diamond calls reuse steady_map and hunting.contexts instead of
        // re-evaluating exponentially.
        let mut downgraded = false;
        let finite_demand = match finite_demand {
            Some(_)
                if self.finite_eval_budget == 0
                    || ancestor_items.len() >= MAX_FINITE_DEMAND_DEPTH =>
            {
                self.quantity_sensitive = true;
                downgraded = true;
                if let Some((cached, _)) =
                    self.lookup_memo(item_id, false, ancestor_items, ancestor_sources, None)
                {
                    return (
                        cached.estimate.clone(),
                        cached.used_items.clone(),
                        cached.used_sources.clone(),
                        false,
                        true,
                    );
                }
                None
            }
            other => other,
        };
        // Reuse only steady prices in one fixed round of Hunting quotes.
        // Remaining order size and path-specific pins bypass this shortcut.
        let track = !ancestor_items.is_empty()
            && finite_demand.is_none()
            && !self.pinned_branch(item_id, path_key);
        if track
            && let Some(mut price) = self.hunting.contexts.enter(
                item_id,
                None,
                self.hunting.depth,
                ancestor_items,
                ancestor_sources,
            )
        {
            price.4 |= downgraded;
            self.quantity_sensitive |= price.4;
            return price;
        }
        // Pull or seed the unconstrained optimal price for `(item_id, hunting.depth)`.
        // If the unconstrained global optimum does not intersect the current ancestors,
        // it is mathematically optimal here too, collapsing exponential DFS on cycles
        // at ALL hunting depths (including depth 1 and 2 inside `price_hunting_supplies`).
        let has_steady_item = if self.hunting.depth == 0 {
            self.item_memo.contains_key(item_id)
        } else {
            self.nested_item_memo
                .get(self.hunting.depth as usize)
                .is_some_and(|m| m.contains_key(item_id))
        };
        if !self.has_path_overrides && !has_steady_item {
            let shared_cached = if self.hunting.depth == 0
                && !self.hunting.pricing_supplies
                && let Some((shared, key)) = self.shared_quotes_key()
            {
                let priced_keys: Vec<String> = self.hunting.priced.iter().cloned().collect();
                shared.steady_items.read().ok().and_then(|guard| {
                    guard
                        .get(&(key, priced_keys))
                        .and_then(|m| m.get(item_id))
                        .filter(|c| finite_demand.is_none() || c.quantity_invariant)
                        .cloned()
                })
            } else {
                None
            };
            let seed_key = (item_id.to_owned(), self.hunting.depth);
            if let Some(cached) = shared_cached {
                self.item_memo.insert(item_id.to_owned(), cached);
                if let Some((hit, qty_sens)) = self.lookup_memo(
                    item_id,
                    false,
                    ancestor_items,
                    ancestor_sources,
                    finite_demand,
                ) {
                    let mut price = (
                        hit.estimate.clone(),
                        hit.used_items.clone(),
                        hit.used_sources.clone(),
                        false,
                        qty_sens,
                    );
                    if track {
                        self.hunting.contexts.leave(
                            item_id,
                            None,
                            self.hunting.depth,
                            ancestor_items,
                            ancestor_sources,
                            &price,
                        );
                    }
                    price.4 |= downgraded;
                    self.quantity_sensitive |= price.4;
                    return price;
                }
            } else if finite_demand.is_none()
                && !ancestor_items.is_empty()
                && !self.seeding_items.contains(&seed_key)
            {
                let saved = self.hunting.contexts.pause_tracking();
                self.seeding_items.insert(seed_key.clone());
                let _ =
                    self.best_unit_for_item(item_id, None, &mut Vec::new(), &mut Vec::new(), None);
                self.seeding_items.remove(&seed_key);
                self.hunting.contexts.resume_tracking(saved);
                if let Some((hit, qty_sens)) =
                    self.lookup_memo(item_id, false, ancestor_items, ancestor_sources, None)
                {
                    let mut price = (
                        hit.estimate.clone(),
                        hit.used_items.clone(),
                        hit.used_sources.clone(),
                        false,
                        qty_sens,
                    );
                    if track {
                        self.hunting.contexts.leave(
                            item_id,
                            None,
                            self.hunting.depth,
                            ancestor_items,
                            ancestor_sources,
                            &price,
                        );
                    }
                    price.4 |= downgraded;
                    self.quantity_sensitive |= price.4;
                    return price;
                }
            }
        }
        let candidates = self.candidates(item_id, false, path_key);
        ancestor_items.push(item_id.to_string());
        let (_, est, used_items, used_sources, hit_ext, qty_sens) = self.pick_best_candidate(
            item_id,
            false,
            &candidates,
            false,
            path_key,
            ancestor_items,
            ancestor_sources,
            finite_demand,
        );
        ancestor_items.pop();
        let mut price = (est, used_items, used_sources, hit_ext, qty_sens);
        if track {
            self.hunting.contexts.leave(
                item_id,
                None,
                self.hunting.depth,
                ancestor_items,
                ancestor_sources,
                &price,
            );
        }
        price.4 |= downgraded;
        self.quantity_sensitive |= price.4;
        price
    }

    fn best_unit_for_currency(
        &mut self,
        currency_id: &str,
        path_key: Option<&str>,
        ancestor_items: &mut Vec<String>,
        ancestor_sources: &mut Vec<String>,
        finite_demand: Option<FiniteDemand>,
    ) -> (UnitEstimate, Vec<String>, Vec<String>, bool, bool) {
        if let Some((cached, qty_sens)) = self.lookup_memo(
            currency_id,
            true,
            ancestor_items,
            ancestor_sources,
            finite_demand,
        ) {
            let res = (
                cached.estimate.clone(),
                cached.used_items.clone(),
                cached.used_sources.clone(),
                false,
                qty_sens,
            );
            if finite_demand.is_some()
                && (!cached.bank_items_used.is_empty() || !cached.bank_currencies_used.is_empty())
            {
                let items = cached.bank_items_used.clone();
                let currs = cached.bank_currencies_used.clone();
                self.replay_bank_draws(&items, &currs);
            }
            return res;
        }
        let mut downgraded = false;
        let finite_demand = match finite_demand {
            Some(_)
                if self.finite_eval_budget == 0
                    || ancestor_items.len() >= MAX_FINITE_DEMAND_DEPTH =>
            {
                self.quantity_sensitive = true;
                downgraded = true;
                if let Some((cached, _)) =
                    self.lookup_memo(currency_id, true, ancestor_items, ancestor_sources, None)
                {
                    return (
                        cached.estimate.clone(),
                        cached.used_items.clone(),
                        cached.used_sources.clone(),
                        false,
                        true,
                    );
                }
                None
            }
            other => other,
        };
        let track = !ancestor_items.is_empty()
            && finite_demand.is_none()
            && !self.pinned_branch(currency_id, path_key);
        if track
            && let Some(mut price) = self.hunting.contexts.enter_currency(
                currency_id,
                self.hunting.depth,
                ancestor_items,
                ancestor_sources,
            )
        {
            price.4 |= downgraded;
            self.quantity_sensitive |= price.4;
            return price;
        }
        let has_steady_curr = if self.hunting.depth == 0 {
            self.curr_memo.contains_key(currency_id)
        } else {
            self.nested_curr_memo
                .get(self.hunting.depth as usize)
                .is_some_and(|m| m.contains_key(currency_id))
        };
        if !self.has_path_overrides && !has_steady_curr {
            let shared_cached = if self.hunting.depth == 0
                && !self.hunting.pricing_supplies
                && let Some((shared, key)) = self.shared_quotes_key()
            {
                let priced_keys: Vec<String> = self.hunting.priced.iter().cloned().collect();
                shared.steady_currencies.read().ok().and_then(|guard| {
                    guard
                        .get(&(key, priced_keys))
                        .and_then(|m| m.get(currency_id))
                        .filter(|c| finite_demand.is_none() || c.quantity_invariant)
                        .cloned()
                })
            } else {
                None
            };
            let seed_key = (currency_id.to_owned(), self.hunting.depth);
            if let Some(cached) = shared_cached {
                self.curr_memo.insert(currency_id.to_owned(), cached);
                if let Some((hit, qty_sens)) = self.lookup_memo(
                    currency_id,
                    true,
                    ancestor_items,
                    ancestor_sources,
                    finite_demand,
                ) {
                    let mut price = (
                        hit.estimate.clone(),
                        hit.used_items.clone(),
                        hit.used_sources.clone(),
                        false,
                        qty_sens,
                    );
                    if track {
                        self.hunting.contexts.leave_currency(
                            currency_id,
                            self.hunting.depth,
                            ancestor_items,
                            ancestor_sources,
                            &price,
                        );
                    }
                    price.4 |= downgraded;
                    self.quantity_sensitive |= price.4;
                    return price;
                }
            } else if finite_demand.is_none()
                && !ancestor_items.is_empty()
                && !self.seeding_currencies.contains(&seed_key)
            {
                let saved = self.hunting.contexts.pause_tracking();
                self.seeding_currencies.insert(seed_key.clone());
                let _ = self.best_unit_for_currency(
                    currency_id,
                    None,
                    &mut Vec::new(),
                    &mut Vec::new(),
                    None,
                );
                self.seeding_currencies.remove(&seed_key);
                self.hunting.contexts.resume_tracking(saved);
                if let Some((cached, qty_sens)) =
                    self.lookup_memo(currency_id, true, ancestor_items, ancestor_sources, None)
                {
                    let mut price = (
                        cached.estimate.clone(),
                        cached.used_items.clone(),
                        cached.used_sources.clone(),
                        false,
                        qty_sens,
                    );
                    if track {
                        self.hunting.contexts.leave_currency(
                            currency_id,
                            self.hunting.depth,
                            ancestor_items,
                            ancestor_sources,
                            &price,
                        );
                    }
                    price.4 |= downgraded;
                    self.quantity_sensitive |= price.4;
                    return price;
                }
            }
        }
        let candidates = self.candidates(currency_id, true, path_key);
        ancestor_items.push(currency_id.to_string());
        let (_, est, used_items, used_sources, hit_ext, qty_sens) = self.pick_best_candidate(
            currency_id,
            true,
            &candidates,
            false,
            path_key,
            ancestor_items,
            ancestor_sources,
            finite_demand,
        );
        ancestor_items.pop();
        let mut price = (est, used_items, used_sources, hit_ext, qty_sens);
        if track {
            self.hunting.contexts.leave_currency(
                currency_id,
                self.hunting.depth,
                ancestor_items,
                ancestor_sources,
                &price,
            );
        }
        price.4 |= downgraded;
        self.quantity_sensitive |= price.4;
        price
    }

    fn lookup_memo(
        &mut self,
        item_id: &str,
        is_currency: bool,
        proper_anc_items: &[String],
        ancestor_sources: &[String],
        finite_demand: Option<FiniteDemand>,
    ) -> Option<(&MemoUnitResult, bool)> {
        if self.has_path_overrides {
            return None;
        }
        let steady_hit = if self.hunting.depth == 0 {
            if is_currency {
                self.curr_memo.get(item_id)
            } else {
                self.item_memo.get(item_id)
            }
        } else {
            let nested_slice = if is_currency {
                &self.nested_curr_memo
            } else {
                &self.nested_item_memo
            };
            nested_slice
                .get(self.hunting.depth as usize)
                .and_then(|m| m.get(item_id))
        };
        if let Some(fd) = finite_demand {
            if let Some(cached) = steady_hit
                && cached.quantity_invariant
                && memo_compatible(cached, proper_anc_items, ancestor_sources)
            {
                return Some((cached, false));
            }
            if self.has_active_bank_reservations() {
                return None;
            }
            let finite_map = if is_currency {
                &self.finite_curr_memo
            } else {
                &self.finite_item_memo
            };
            let sub_key = (
                ceil_finite(fd.units).max(1),
                fd.bank_drawn,
                self.hunting.depth,
            );
            if let Some(cached) = finite_map.get(item_id).and_then(|m| m.get(&sub_key))
                && memo_compatible(cached, proper_anc_items, ancestor_sources)
            {
                return Some((cached, true));
            }
            None
        } else if let Some(cached) = steady_hit
            && self.hunting.contexts.tracking().map_or_else(
                || memo_compatible(cached, proper_anc_items, ancestor_sources),
                |t| t.compatible(cached, proper_anc_items, ancestor_sources),
            )
        {
            Some((cached, false))
        } else {
            None
        }
    }

    fn store_memo(
        &mut self,
        item_id: &str,
        is_currency: bool,
        finite_demand: Option<FiniteDemand>,
        sub_qty_sensitive: bool,
        mut entry: MemoUnitResult,
    ) {
        if let Some(fd) = finite_demand {
            if !sub_qty_sensitive {
                entry.quantity_invariant = true;
                if self.hunting.depth == 0 {
                    if !self.hunting.pricing_supplies
                        && !self
                            .probes
                            .as_ref()
                            .and_then(probes::Scope::token)
                            .is_some_and(|t| t.is_cancelled())
                        && let Some((shared, key)) = self.shared_quotes_key()
                    {
                        let sk = (key, self.hunting.priced.iter().cloned().collect());
                        if is_currency {
                            let mut map = shared.write_steady_currencies();
                            if map.len() < 32 || map.contains_key(&sk) {
                                map.entry(sk)
                                    .or_default()
                                    .insert(item_id.to_string(), entry.clone());
                            }
                        } else {
                            let mut map = shared.write_steady_items();
                            if map.len() < 32 || map.contains_key(&sk) {
                                map.entry(sk)
                                    .or_default()
                                    .insert(item_id.to_string(), entry.clone());
                            }
                        }
                    }
                    if is_currency {
                        self.curr_memo.insert(item_id.to_string(), entry);
                    } else {
                        self.item_memo.insert(item_id.to_string(), entry);
                    }
                } else if is_currency {
                    if let Some(m) = self.nested_curr_memo.get_mut(self.hunting.depth as usize) {
                        m.insert(item_id.to_string(), entry);
                    }
                } else if let Some(m) = self.nested_item_memo.get_mut(self.hunting.depth as usize) {
                    m.insert(item_id.to_string(), entry);
                }
            } else {
                entry.quantity_invariant = false;
                let (map, len) = if is_currency {
                    (&mut self.finite_curr_memo, &mut self.finite_curr_memo_len)
                } else {
                    (&mut self.finite_item_memo, &mut self.finite_item_memo_len)
                };
                if *len < MAX_FINITE_MEMO_TOTAL {
                    let sub_key = (
                        ceil_finite(fd.units).max(1),
                        fd.bank_drawn,
                        self.hunting.depth,
                    );
                    if map
                        .entry(item_id.to_string())
                        .or_default()
                        .insert(sub_key, entry)
                        .is_none()
                    {
                        *len += 1;
                    }
                }
            }
        } else {
            entry.quantity_invariant = false;
            if self.hunting.depth == 0 {
                if !self.hunting.pricing_supplies
                    && !self
                        .probes
                        .as_ref()
                        .and_then(probes::Scope::token)
                        .is_some_and(|t| t.is_cancelled())
                    && let Some((shared, key)) = self.shared_quotes_key()
                {
                    let sk = (key, self.hunting.priced.iter().cloned().collect());
                    if is_currency {
                        let mut map = shared.write_steady_currencies();
                        if map.len() < 32 || map.contains_key(&sk) {
                            let inner = map.entry(sk).or_default();
                            if !inner.get(item_id).is_some_and(|e| e.quantity_invariant) {
                                inner.insert(item_id.to_string(), entry.clone());
                            }
                        }
                    } else {
                        let mut map = shared.write_steady_items();
                        if map.len() < 32 || map.contains_key(&sk) {
                            let inner = map.entry(sk).or_default();
                            if !inner.get(item_id).is_some_and(|e| e.quantity_invariant) {
                                inner.insert(item_id.to_string(), entry.clone());
                            }
                        }
                    }
                }
                if is_currency {
                    if !self
                        .curr_memo
                        .get(item_id)
                        .is_some_and(|e| e.quantity_invariant)
                    {
                        self.curr_memo.insert(item_id.to_string(), entry);
                    }
                } else if !self
                    .item_memo
                    .get(item_id)
                    .is_some_and(|e| e.quantity_invariant)
                {
                    self.item_memo.insert(item_id.to_string(), entry);
                }
            } else if is_currency {
                if let Some(m) = self.nested_curr_memo.get_mut(self.hunting.depth as usize) {
                    m.insert(item_id.to_string(), entry);
                }
            } else if let Some(m) = self.nested_item_memo.get_mut(self.hunting.depth as usize) {
                m.insert(item_id.to_string(), entry);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn pick_best_candidate(
        &mut self,
        item_id: &str,
        is_currency: bool,
        candidates: &[CandidateSource],
        is_root: bool,
        path_key: Option<&str>,
        ancestor_items: &mut Vec<String>,
        ancestor_sources: &mut Vec<String>,
        finite_demand: Option<FiniteDemand>,
    ) -> (String, UnitEstimate, Vec<String>, Vec<String>, bool, bool) {
        let proper_anc_len = if ancestor_items.last().map(String::as_str) == Some(item_id) {
            ancestor_items.len() - 1
        } else {
            ancestor_items.len()
        };

        // Fast-path O(1) lookup from unconstrained all-depth memo (including from expand_dag_node!)
        if !is_root
            && let Some((cached, qty_sens)) = self.lookup_memo(
                item_id,
                is_currency,
                &ancestor_items[..proper_anc_len],
                ancestor_sources,
                finite_demand,
            )
        {
            let res = (
                cached.source_id.clone(),
                cached.estimate.clone(),
                cached.used_items.clone(),
                cached.used_sources.clone(),
                false,
                qty_sens,
            );
            if finite_demand.is_some()
                && (!cached.bank_items_used.is_empty() || !cached.bank_currencies_used.is_empty())
            {
                let items = cached.bank_items_used.clone();
                let currs = cached.bank_currencies_used.clone();
                self.replay_bank_draws(&items, &currs);
            }
            self.quantity_sensitive |= qty_sens;
            return res;
        }

        // Bound distinct finite-demand cache misses on pathological diamond graphs.
        let mut downgraded = false;
        let finite_demand = match finite_demand {
            Some(fd) if !is_root => {
                if self.finite_eval_budget == 0 || proper_anc_len >= MAX_FINITE_DEMAND_DEPTH {
                    self.quantity_sensitive = true;
                    downgraded = true;
                    if let Some((cached, _)) = self.lookup_memo(
                        item_id,
                        is_currency,
                        &ancestor_items[..proper_anc_len],
                        ancestor_sources,
                        None,
                    ) {
                        return (
                            cached.source_id.clone(),
                            cached.estimate.clone(),
                            cached.used_items.clone(),
                            cached.used_sources.clone(),
                            false,
                            true,
                        );
                    }
                    None
                } else {
                    self.finite_eval_budget -= 1;
                    Some(fd)
                }
            }
            other => other,
        };

        let entry_bank = self.snapshot_bank_reservations();
        let had_reservations = self.has_active_bank_reservations();
        let mut hit_external_cycle = false;
        let mut sub_qty_sensitive = downgraded
            || had_reservations
            || (finite_demand.is_some()
                && available_stock(&self.req.profile, item_id, is_currency) > 0);

        // Priority 1: Respect `req.node_overrides` source pin if non-cyclic
        if let Some(ov_sid) = find_override(self.req, path_key.unwrap_or(item_id), item_id)
            .and_then(|o| o.source_id.as_deref())
            && let Some(cand) = explicit_source(
                self.catalog,
                self.req,
                item_id,
                is_currency,
                candidates,
                ov_sid,
            )
        {
            if !source_cycle_checked(
                self.catalog,
                self.req,
                item_id,
                path_key,
                &cand,
                ancestor_items,
                ancestor_sources,
                self.hunting.contexts.tracking(),
            ) {
                let (est, used_items, used_sources, sub_hit_ext, cand_sens) = self
                    .evaluate_candidate_unit(
                        item_id,
                        &cand,
                        path_key,
                        ancestor_items,
                        ancestor_sources,
                        proper_anc_len,
                        is_root,
                        finite_demand,
                        None,
                    );
                let any_ext = hit_external_cycle || sub_hit_ext;
                sub_qty_sensitive |= cand_sens;
                self.quantity_sensitive |= sub_qty_sensitive;
                if !is_root && !self.has_path_overrides && !any_ext && !had_reservations {
                    let (bank_items_used, bank_currencies_used) = if finite_demand.is_some() {
                        self.diff_bank_reservations(&entry_bank)
                    } else {
                        (Vec::new(), Vec::new())
                    };
                    let entry = MemoUnitResult {
                        source_id: cand.source_id.clone(),
                        estimate: est.clone(),
                        used_items: used_items.clone(),
                        used_sources: used_sources.clone(),
                        quantity_invariant: false,
                        bank_items_used,
                        bank_currencies_used,
                    };
                    self.store_memo(
                        item_id,
                        is_currency,
                        finite_demand,
                        sub_qty_sensitive,
                        entry,
                    );
                }
                return (
                    cand.source_id.clone(),
                    est,
                    used_items,
                    used_sources,
                    any_ext,
                    sub_qty_sensitive,
                );
            } else if source_cycle_checked(
                self.catalog,
                self.req,
                item_id,
                path_key,
                &cand,
                &ancestor_items[..proper_anc_len],
                ancestor_sources,
                self.hunting.contexts.tracking(),
            ) {
                hit_external_cycle = true;
            }
        }

        // Priority 2: Respect preferred_sources if non-cyclic
        if let Some(pref_id) = self.req.profile.preferred_sources.get(item_id)
            && let Some(cand) = pinned_candidate(candidates, pref_id)
        {
            if !source_cycle_checked(
                self.catalog,
                self.req,
                item_id,
                path_key,
                &cand,
                ancestor_items,
                ancestor_sources,
                self.hunting.contexts.tracking(),
            ) {
                let (est, used_items, used_sources, sub_hit_ext, cand_sens) = self
                    .evaluate_candidate_unit(
                        item_id,
                        &cand,
                        path_key,
                        ancestor_items,
                        ancestor_sources,
                        proper_anc_len,
                        is_root,
                        finite_demand,
                        None,
                    );
                let any_ext = hit_external_cycle || sub_hit_ext;
                sub_qty_sensitive |= cand_sens;
                self.quantity_sensitive |= sub_qty_sensitive;
                if !is_root && !self.has_path_overrides && !any_ext && !had_reservations {
                    let (bank_items_used, bank_currencies_used) = if finite_demand.is_some() {
                        self.diff_bank_reservations(&entry_bank)
                    } else {
                        (Vec::new(), Vec::new())
                    };
                    let entry = MemoUnitResult {
                        source_id: cand.source_id.clone(),
                        estimate: est.clone(),
                        used_items: used_items.clone(),
                        used_sources: used_sources.clone(),
                        quantity_invariant: false,
                        bank_items_used,
                        bank_currencies_used,
                    };
                    self.store_memo(
                        item_id,
                        is_currency,
                        finite_demand,
                        sub_qty_sensitive,
                        entry,
                    );
                }
                return (
                    cand.source_id.clone(),
                    est,
                    used_items,
                    used_sources,
                    any_ext,
                    sub_qty_sensitive,
                );
            } else if source_cycle_checked(
                self.catalog,
                self.req,
                item_id,
                path_key,
                &cand,
                &ancestor_items[..proper_anc_len],
                ancestor_sources,
                self.hunting.contexts.tracking(),
            ) {
                hit_external_cycle = true;
            }
        }

        let mut repeatable: Vec<&CandidateSource> = Vec::new();
        for c in candidates {
            if self
                .probes
                .as_ref()
                .is_some_and(|scope| scope.avoids(&c.source_id))
            {
                continue;
            }
            if matches!(c.kind, SourceKind::QuestReward { .. }) && c.status.is_unlocked() {
                // The order on the other side of the grant size can choose a
                // different source even with the same inventory.
                sub_qty_sensitive = true;
            }
            if !self.can_supply(c, finite_demand) {
                continue;
            }
            if source_cycle_checked(
                self.catalog,
                self.req,
                item_id,
                path_key,
                c,
                ancestor_items,
                ancestor_sources,
                self.hunting.contexts.tracking(),
            ) {
                if source_cycle_checked(
                    self.catalog,
                    self.req,
                    item_id,
                    path_key,
                    c,
                    &ancestor_items[..proper_anc_len],
                    ancestor_sources,
                    self.hunting.contexts.tracking(),
                ) {
                    hit_external_cycle = true;
                }
                continue;
            }
            repeatable.push(c);
        }

        if repeatable.is_empty() {
            let est = self.estimate_bank_unit(
                item_id,
                is_currency,
                is_root,
                path_key.unwrap_or(item_id),
                finite_demand,
            );
            if est.active_hours == 0.0
                && let Some(fd) = finite_demand
                && !fd.bank_drawn
            {
                self.record_bank_draw(item_id, is_currency, ceil_finite(fd.units).max(1));
            }
            let used_items = vec![item_id.to_string()];
            let used_sources = vec!["bank_stock".to_string()];
            sub_qty_sensitive |= finite_demand.is_some()
                && available_stock(&self.req.profile, item_id, is_currency) > 0;
            self.quantity_sensitive |= sub_qty_sensitive;
            if !is_root && !self.has_path_overrides && !hit_external_cycle && !had_reservations {
                let (bank_items_used, bank_currencies_used) = if finite_demand.is_some() {
                    self.diff_bank_reservations(&entry_bank)
                } else {
                    (Vec::new(), Vec::new())
                };
                let entry = MemoUnitResult {
                    source_id: "bank_stock".to_string(),
                    estimate: est.clone(),
                    used_items: used_items.clone(),
                    used_sources: used_sources.clone(),
                    quantity_invariant: false,
                    bank_items_used,
                    bank_currencies_used,
                };
                self.store_memo(
                    item_id,
                    is_currency,
                    finite_demand,
                    sub_qty_sensitive,
                    entry,
                );
            }
            return (
                "bank_stock".to_string(),
                est,
                used_items,
                used_sources,
                hit_external_cycle,
                sub_qty_sensitive,
            );
        }

        if self.req.objective == ObjectiveMetric::FastestTime {
            repeatable.sort_by(|a, b| {
                fastest_time_candidate_priority(&a.kind)
                    .cmp(&fastest_time_candidate_priority(&b.kind))
                    .then_with(|| a.source_id.cmp(&b.source_id))
            });
        }

        let mut best: Option<(MemoUnitResult, f64)> = None;
        let mut best_bank: Option<BankReservations> = None;
        // For FastestTime finite queries, pre-evaluate the already-known steady winner
        // (if present past index 0) solely to seed a tight `time_bound` before scanning
        // slower candidates, while still folding `best` in exact original order.
        type CandidateEval = (UnitEstimate, Vec<String>, Vec<String>, bool, bool);
        let mut seed_bound: Option<f64> = None;
        let mut pre_eval: Option<(usize, CandidateEval, BankReservations)> = None;
        if self.req.objective == ObjectiveMetric::FastestTime
            && finite_demand.is_some()
            && repeatable.len() > 2
            && !self.has_path_overrides
        {
            let steady_sid: Option<String> = if self.hunting.depth == 0 {
                let local_hit = if is_currency {
                    self.curr_memo.get(item_id)
                } else {
                    self.item_memo.get(item_id)
                };
                local_hit.map(|m| m.source_id.clone()).or_else(|| {
                    if !self.hunting.pricing_supplies
                        && let Some((shared, key)) = self.shared_quotes_key()
                    {
                        let sk = (key, self.hunting.priced.iter().cloned().collect());
                        if is_currency {
                            shared.steady_currencies.read().ok().and_then(|g| {
                                g.get(&sk)
                                    .and_then(|m| m.get(item_id))
                                    .map(|e| e.source_id.clone())
                            })
                        } else {
                            shared.steady_items.read().ok().and_then(|g| {
                                g.get(&sk)
                                    .and_then(|m| m.get(item_id))
                                    .map(|e| e.source_id.clone())
                            })
                        }
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            if let Some(sid) = steady_sid
                && let Some(pos) = repeatable
                    .iter()
                    .position(|c| c.source_id == sid)
                    .filter(|&p| p > 0)
            {
                self.restore_bank_reservations(entry_bank.clone());
                let res = self.evaluate_candidate_unit(
                    item_id,
                    repeatable[pos],
                    path_key,
                    ancestor_items,
                    ancestor_sources,
                    proper_anc_len,
                    is_root,
                    finite_demand,
                    None,
                );
                let pre_bank = self.snapshot_bank_reservations();
                self.restore_bank_reservations(entry_bank.clone());
                if res.0.active_hours.is_finite()
                    && res.0.passive_hours.is_finite()
                    && res.0.net_gp.is_finite()
                    && !res.0.uses_bank_fallback
                    && !res.0.unpriced_hunt
                {
                    let sc = self.score_unit(item_id, &res.0, is_root);
                    if sc > -1e20 {
                        seed_bound = Some(-sc);
                    }
                }
                pre_eval = Some((pos, res, pre_bank));
            }
        }
        for (cand_idx, cand) in repeatable.into_iter().enumerate() {
            let best_bound = if self.req.objective == ObjectiveMetric::FastestTime {
                best.as_ref().and_then(|(entry, score)| {
                    (*score > -1e20
                        && !entry.estimate.uses_bank_fallback
                        && !entry.estimate.unpriced_hunt)
                        .then_some(-*score)
                })
            } else {
                None
            };
            let time_bound = match (best_bound, seed_bound) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            let (est, used_items, used_sources, sub_hit_ext, cand_sens) = if pre_eval
                .as_ref()
                .is_some_and(|(pos, _, _)| *pos == cand_idx)
            {
                let (_, res, pre_bank) = pre_eval.take().unwrap();
                self.restore_bank_reservations(pre_bank);
                res
            } else {
                if finite_demand.is_some() {
                    self.restore_bank_reservations(entry_bank.clone());
                }
                self.evaluate_candidate_unit(
                    item_id,
                    cand,
                    path_key,
                    ancestor_items,
                    ancestor_sources,
                    proper_anc_len,
                    is_root,
                    finite_demand,
                    time_bound,
                )
            };
            if sub_hit_ext {
                hit_external_cycle = true;
            }
            sub_qty_sensitive |= cand_sens;
            if !est.active_hours.is_finite()
                || !est.passive_hours.is_finite()
                || !est.net_gp.is_finite()
            {
                continue;
            }
            let score = self.score_unit(item_id, &est, is_root);
            let replace = match &best {
                None => true,
                Some((best_entry, best_score)) => {
                    let cand_fallback = est.uses_bank_fallback;
                    let best_fallback = best_entry.estimate.uses_bank_fallback;
                    if (score == -1e30) != (*best_score == -1e30) {
                        score > *best_score
                    } else if cand_fallback != best_fallback {
                        !cand_fallback
                    } else {
                        score > *best_score + 1e-9
                            || ((score - *best_score).abs() <= 1e-9
                                && cand.source_id < best_entry.source_id)
                    }
                }
            };
            if replace {
                if finite_demand.is_some() {
                    best_bank = Some(self.snapshot_bank_reservations());
                }
                best = Some((
                    MemoUnitResult {
                        source_id: cand.source_id.clone(),
                        estimate: est,
                        used_items,
                        used_sources,
                        quantity_invariant: false,
                        bank_items_used: Vec::new(),
                        bank_currencies_used: Vec::new(),
                    },
                    score,
                ));
            }
        }

        // The bank is only a fallback when no candidate scored. Pricing
        // it for every viable node also valued unrelated openable contents.
        let bank = best
            .as_ref()
            .is_none_or(|(_, score)| *score == -1e30)
            .then(|| {
                if finite_demand.is_some() {
                    self.restore_bank_reservations(entry_bank.clone());
                }
                self.estimate_bank_unit(
                    item_id,
                    is_currency,
                    is_root,
                    path_key.unwrap_or(item_id),
                    finite_demand,
                )
            });
        let (chosen_id, est, used_items, used_sources) = match best {
            Some((entry, _)) if bank.as_ref().is_none_or(|b| b.active_hours > 0.0) => {
                if finite_demand.is_some() {
                    if let Some(b) = best_bank {
                        self.restore_bank_reservations(b);
                    } else {
                        self.restore_bank_reservations(entry_bank.clone());
                    }
                }
                (
                    entry.source_id,
                    entry.estimate,
                    entry.used_items,
                    entry.used_sources,
                )
            }
            _ => {
                if finite_demand.is_some() {
                    self.restore_bank_reservations(entry_bank.clone());
                }
                let bank_est = bank.expect("missing candidate requires a bank estimate");
                if bank_est.active_hours == 0.0
                    && let Some(fd) = finite_demand
                    && !fd.bank_drawn
                {
                    self.record_bank_draw(item_id, is_currency, ceil_finite(fd.units).max(1));
                }
                sub_qty_sensitive |= finite_demand.is_some()
                    && available_stock(&self.req.profile, item_id, is_currency) > 0;
                (
                    "bank_stock".to_string(),
                    bank_est,
                    vec![item_id.to_string()],
                    vec!["bank_stock".to_string()],
                )
            }
        };
        self.quantity_sensitive |= sub_qty_sensitive;
        if !is_root && !self.has_path_overrides && !hit_external_cycle && !had_reservations {
            let (bank_items_used, bank_currencies_used) = if finite_demand.is_some() {
                self.diff_bank_reservations(&entry_bank)
            } else {
                (Vec::new(), Vec::new())
            };
            let entry = MemoUnitResult {
                source_id: chosen_id.clone(),
                estimate: est.clone(),
                used_items: used_items.clone(),
                used_sources: used_sources.clone(),
                quantity_invariant: false,
                bank_items_used,
                bank_currencies_used,
            };
            self.store_memo(
                item_id,
                is_currency,
                finite_demand,
                sub_qty_sensitive,
                entry,
            );
        }
        (
            chosen_id,
            est,
            used_items,
            used_sources,
            hit_external_cycle,
            sub_qty_sensitive,
        )
    }

    fn standalone_for_node(
        &mut self,
        node: &ResolvedDagNode,
        units: Option<f64>,
    ) -> StandaloneProbeRef {
        let cache_ov_key =
            find_override_key(self.req, &node.node_path_key, &node.item_id).unwrap_or("");
        let passive_quantity = units.and_then(|n| {
            passive_quote_quantity(self.catalog, &node.source_kind, &node.item_id, n)
        });
        let key = ProbeKey::new(
            &node.item_id,
            &node.source_id,
            cache_ov_key,
            node.auto_hunt.then_some(&node.loadout),
            passive_quantity,
            node.is_combat_activity(),
        );
        if let Some(hit) = self
            .order_prices
            .as_deref()
            .and_then(|m| key.find(m))
            .or_else(|| key.find(&self.standalone_cache))
        {
            return hit;
        }
        let hint = if matches!(
            &node.source_kind,
            SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Thieving"
        ) {
            if node.is_currency {
                self.catalog
                    .acquisition_index
                    .sources_for_currency(&node.item_id, &self.req.profile, true)
                    .into_iter()
                    .find(|s| s.source_id == node.source_id)
                    .and_then(|s| s.expected_quantity_per_action)
            } else {
                self.catalog
                    .acquisition_index
                    .sources_for_item(&node.item_id, &self.req.profile, true)
                    .into_iter()
                    .find(|s| s.source_id == node.source_id)
                    .and_then(|s| s.expected_quantity_per_action)
            }
        } else {
            None
        };
        let computed = std::sync::Arc::new(estimate_source_unit_standalone(
            self.catalog,
            self.req,
            &node.loadout,
            &node.source_kind,
            &node.item_id,
            hint,
            self.target_skill_id.as_deref(),
            &self.schedule,
            node.override_cfg.as_ref(),
            node.fishing_priority_product_id.as_deref(),
            node.artisan_reward_mode_id.as_deref(),
            node.reported_source_kind.is_some(),
            node.is_combat_activity(),
            passive_quantity,
            self.probes.as_ref(),
        ));
        // Explicit pins can require a node-specific probe. Do not publish
        // those as general candidates on other orders.
        self.standalone_cache
            .insert(key.owned(), std::sync::Arc::clone(&computed));
        computed
    }

    /// Computes exact unit estimates over the finalized overridden DAG (`nodes`), honoring every
    /// node's resolved `source_kind`, `loadout`, `override_cfg`, and child edges.
    fn estimate_resolved_dag_unit(
        &mut self,
        nodes: &[ResolvedDagNode],
        node_idx: usize,
        visiting: &mut BTreeSet<usize>,
    ) -> UnitEstimate {
        if !visiting.insert(node_idx) {
            return UnitEstimate::default();
        }
        let node = &nodes[node_idx];
        if matches!(node.source_kind, SourceKind::UseBankStock) {
            visiting.remove(&node_idx);
            return self.estimate_bank_unit(
                &node.item_id,
                node.is_currency,
                node.parent_idx.is_none(),
                &node.node_path_key,
                None,
            );
        }
        if matches!(node.source_kind, SourceKind::RewardMode { .. })
            || (!self.req.preview_locked && !node.requirement_status.is_unlocked())
        {
            visiting.remove(&node_idx);
            return UnitEstimate {
                active_hours: 1e9,
                ..UnitEstimate::default()
            };
        }
        let probe = self.standalone_for_node(node, None);
        let mut est = probe.0.clone();
        for dep in &probe.1 {
            let qty = dep.steady_rate();
            if qty <= 0.0 {
                continue;
            }
            if let Some(&child_idx) = node
                .child_for_item
                .get(&dep.id)
                .or_else(|| node.child_for_consumable.get(&dep.id))
            {
                let dep_est = self.estimate_resolved_dag_unit(nodes, child_idx, visiting);
                est.add_input(&dep_est, qty);
            }
        }
        for dep in &probe.2 {
            let qty = dep.steady_rate();
            if qty <= 0.0 || !self.req.routes_currency(&dep.id) {
                continue;
            }
            if let Some(&child_idx) = node.child_for_item.get(&dep.id) {
                let dep_est = self.estimate_resolved_dag_unit(nodes, child_idx, visiting);
                est.add_input(&dep_est, qty);
            }
        }
        visiting.remove(&node_idx);
        est
    }
}

fn bank_stock_fallback() -> CandidateSource {
    CandidateSource {
        source_id: "bank_stock".to_string(),
        kind: SourceKind::UseBankStock,
        label: "Use Bank Stock".to_string(),
        skill_id: None,
        expected_quantity_per_action: Some(1.0),
        status: RequirementStatus::Unlocked,
    }
}

fn pinned_candidate(candidates: &[CandidateSource], source_id: &str) -> Option<CandidateSource> {
    if source_id == "bank_stock" {
        Some(bank_stock_fallback())
    } else {
        candidates
            .iter()
            .find(|c| c.source_id == source_id)
            .cloned()
    }
}

/// A previously pinned reward may disappear from the unlocked list after
/// a claim (or when no eligible reward-mode recipe is unlocked yet). Keep that
/// pin visibly blocked instead of silently replacing it with a different quest,
/// a craft, or a fight.
fn explicit_source(
    catalog: &GameCatalog,
    req: &ChainRequest,
    id: &str,
    currency: bool,
    candidates: &[CandidateSource],
    source_id: &str,
) -> Option<CandidateSource> {
    pinned_candidate(candidates, source_id).or_else(|| {
        if !source_id.starts_with("quest:")
            && !source_id.starts_with("mastery_guild:")
            && !source_id.starts_with("reward_mode:")
        {
            return None;
        }
        let index = &catalog.acquisition_index;
        let all = if currency {
            index.sources_for_currency(id, &req.profile, true)
        } else {
            index.sources_for_item(id, &req.profile, true)
        };
        all.into_iter()
            .find(|c| c.source_id == source_id && !c.status.is_unlocked())
    })
}

fn bank_is_pinned(req: &ChainRequest, item_id: &str, ov: Option<&ChainNodeOverride>) -> bool {
    ov.and_then(|o| o.source_id.as_deref()) == Some("bank_stock")
        || req
            .profile
            .preferred_sources
            .get(item_id)
            .map(String::as_str)
            == Some("bank_stock")
}

fn should_use_bank_first(
    req: &ChainRequest,
    is_root: bool,
    override_cfg: Option<&ChainNodeOverride>,
    bank_only: bool,
    bank_pinned: bool,
) -> bool {
    if bank_pinned {
        return true;
    }
    if let Some(ov) = override_cfg.and_then(|o| o.use_bank_first) {
        return ov;
    }
    if is_root && !bank_only {
        return false;
    }
    match req.mode {
        CalcMode::SteadyState => req.use_bank_for_submaterials,
        CalcMode::TargetQuantity(_) | CalcMode::TargetLevel { .. } => !req.self_supply_quantity,
        _ => true,
    }
}

fn activity_display_name_for_target(catalog: &GameCatalog, target: &ChainTarget) -> Option<String> {
    match target {
        ChainTarget::Item { .. } | ChainTarget::Currency { .. } => None,
        ChainTarget::SkillAction(st) => match st {
            SkillActionTarget::Woodcutting { recipe_id } => catalog
                .woodcutting_recipes
                .get(recipe_id)
                .map(|r| r.display_name.clone()),
            SkillActionTarget::Mining { recipe_id } => catalog
                .mining_recipes
                .get(recipe_id)
                .map(|r| r.display_name.clone()),
            SkillActionTarget::Fishing { recipe_id, .. } => catalog
                .fishing_recipes
                .get(recipe_id)
                .map(|r| r.display_name.clone()),
            SkillActionTarget::Artisan { recipe_id, .. } => catalog
                .artisan_recipes
                .get(recipe_id)
                .map(|r| r.display_name.clone()),
            SkillActionTarget::Cooking { recipe_id } => catalog
                .cooking_recipes
                .get(recipe_id)
                .map(|r| r.display_name.clone()),
            SkillActionTarget::Herblore { recipe_id } => catalog
                .herblore_recipes
                .get(recipe_id)
                .map(|r| r.display_name.clone()),
            SkillActionTarget::Firemaking { recipe_id } => catalog
                .firemaking_recipes
                .get(recipe_id)
                .map(|r| r.display_name.clone()),
            SkillActionTarget::Hunting { animal_id } => catalog
                .hunting_animals
                .get(animal_id)
                .map(|a| a.display_name.clone()),
            SkillActionTarget::Agility { course_id, .. } => catalog
                .agility_courses
                .get(course_id)
                .map(|c| c.display_name.clone()),
            SkillActionTarget::Thieving { recipe_id } => catalog
                .thieving_recipes
                .get(recipe_id)
                .map(|r| r.display_name.clone()),
            SkillActionTarget::Astrology { constellation_id } => catalog
                .astrology_constellations
                .get(constellation_id)
                .map(|c| c.display_name.clone()),
        },
        ChainTarget::Passive(pt) => match pt {
            PassiveTarget::Farming { recipe_id } => catalog
                .farming_recipes
                .get(recipe_id)
                .map(|r| r.display_name.clone()),
            PassiveTarget::GrainMill { recipe_id } => catalog
                .grain_mill_recipes
                .get(recipe_id)
                .map(|r| r.display_name.clone()),
            PassiveTarget::Ranching { animal_id, .. } => catalog
                .ranching_animals
                .get(animal_id)
                .map(|a| a.display_name.clone()),
        },
        ChainTarget::Combat(ct) => match ct {
            CombatTarget::Enemy(eid) | CombatTarget::EnemyInArea { enemy_id: eid, .. } => {
                catalog.enemies.get(eid).map(|e| e.display_name.clone())
            }
            CombatTarget::Dungeon(did) => catalog.dungeons.get(did).map(|d| d.display_name.clone()),
            CombatTarget::SlayerMaster(mid) => catalog
                .slayer_masters
                .get(mid)
                .map(|m| m.display_name.clone()),
        },
    }
}

fn display_name_for_item_or_currency(catalog: &GameCatalog, id: &str, is_currency: bool) -> String {
    if is_currency {
        catalog
            .currencies
            .get(id)
            .map_or_else(|| id.to_string(), |c| c.display_name.clone())
    } else if let Some(it) = catalog.items.get(id) {
        it.display_name.clone()
    } else if let Some(enemy) = catalog.enemies.get(id) {
        enemy.display_name.clone()
    } else if let Some(dungeon) = catalog.dungeons.get(id) {
        dungeon.display_name.clone()
    } else if let Some(master) = catalog.slayer_masters.get(id) {
        master.display_name.clone()
    } else if let Some(course) = catalog.agility_courses.get(id) {
        course.display_name.clone()
    } else {
        id.to_string()
    }
}

fn infer_root_source_and_item(
    catalog: &GameCatalog,
    req: &ChainRequest,
    optimizer: &mut DagOptimizer<'_>,
) -> Result<RootSourceResolution, String> {
    match &req.target {
        ChainTarget::Item { item_id } => {
            if !catalog.items.contains_key(item_id) {
                return Err(format!("item `{item_id}` not found in live catalog"));
            }
            let path_key = item_id.clone();
            let candidates = optimizer.candidates(item_id, false, Some(&path_key));
            let mut anc_items = vec![item_id.clone()];
            let mut anc_sources = Vec::new();
            let ov = find_override(req, &path_key, item_id);
            let (root_fd, used_bank) = root_node_finite_demand(req, item_id, false, ov);
            optimizer.quantity_sensitive |= used_bank;
            let (selection, estimate) = select_source_for_node(
                catalog,
                req,
                item_id,
                false,
                Some(path_key.as_str()),
                &candidates,
                ov,
                true,
                optimizer,
                root_fd,
                &mut anc_items,
                &mut anc_sources,
            );
            Ok(RootSourceResolution {
                item: item_id.clone(),
                currency: false,
                selection,
                estimate,
            })
        }
        ChainTarget::Currency { currency_id } => {
            let Some(resolved_currency_id) = resolve_catalog_currency_id(catalog, currency_id)
            else {
                return Err(format!(
                    "currency `{currency_id}` not found in live catalog"
                ));
            };
            let currency_id = resolved_currency_id.to_string();
            let currency_id = &currency_id;
            let candidates = optimizer.candidates(currency_id, true, Some(currency_id));
            let mut anc_items = vec![currency_id.clone()];
            let mut anc_sources = Vec::new();
            let ov = find_override(req, currency_id, currency_id);
            let (root_fd, used_bank) = root_node_finite_demand(req, currency_id, true, ov);
            optimizer.quantity_sensitive |= used_bank;
            let (selection, estimate) = select_source_for_node(
                catalog,
                req,
                currency_id,
                true,
                Some(currency_id.as_str()),
                &candidates,
                ov,
                true,
                optimizer,
                root_fd,
                &mut anc_items,
                &mut anc_sources,
            );
            Ok(RootSourceResolution {
                item: currency_id.clone(),
                currency: true,
                selection,
                estimate,
            })
        }
        ChainTarget::SkillAction(st) => {
            let (item_id, kind, source_id, label, requirements) =
                skill_target_to_root_source(catalog, st)?;
            let status = if let SkillActionTarget::Thieving { recipe_id } = st {
                access::thieving_status_for_chain(
                    catalog,
                    req,
                    recipe_id,
                    &source_id,
                    find_override(req, &item_id, &item_id),
                    optimizer.probes.as_ref(),
                )
            } else {
                evaluate_requirements_with_lookup(
                    &requirements,
                    &req.profile,
                    catalog.acquisition_index.lookup(),
                )
            };
            let cand = CandidateSource {
                source_id,
                kind,
                label,
                skill_id: Some(st.skill_id().to_string()),
                expected_quantity_per_action: Some(1.0),
                status,
            };
            Ok(RootSourceResolution {
                item: item_id,
                currency: false,
                selection: (cand, SourceSelectionReason::TargetActivity, false, None),
                estimate: None,
            })
        }
        ChainTarget::Passive(pt) => {
            let (item_id, kind, source_id, label) = passive_target_to_root_source(catalog, pt)?;
            let cand = CandidateSource {
                source_id,
                kind,
                label,
                skill_id: Some(pt.skill_id().to_string()),
                expected_quantity_per_action: Some(1.0),
                status: root_access::passive(catalog, &req.profile, pt),
            };
            Ok(RootSourceResolution {
                item: item_id,
                currency: false,
                selection: (cand, SourceSelectionReason::TargetActivity, false, None),
                estimate: None,
            })
        }
        ChainTarget::Combat(ct) => {
            let (item_id, mut kind, source_id, label, skill_id) =
                combat_target_to_root_source(catalog, ct)?;
            let status = root_access::combat(catalog, &req.profile, ct, &mut kind)?;
            let cand = CandidateSource {
                source_id,
                kind,
                label,
                skill_id: Some(skill_id),
                expected_quantity_per_action: Some(1.0),
                status,
            };
            Ok(RootSourceResolution {
                item: item_id,
                currency: false,
                selection: (cand, SourceSelectionReason::TargetActivity, false, None),
                estimate: None,
            })
        }
    }
}

pub(crate) fn skill_target_to_root_source(
    catalog: &GameCatalog,
    st: &SkillActionTarget,
) -> Result<(String, SourceKind, String, String, Vec<Requirement>), String> {
    match st {
        SkillActionTarget::Woodcutting { recipe_id } => {
            let r = catalog
                .woodcutting_recipes
                .get(recipe_id)
                .ok_or_else(|| format!("unknown woodcutting recipe `{recipe_id}`"))?;
            Ok((
                r.product.item_id.clone(),
                SourceKind::Gathering {
                    skill_id: "MelvorBase:Woodcutting".to_string(),
                    recipe_id: recipe_id.clone(),
                },
                format!("gather:MelvorBase:Woodcutting:{recipe_id}"),
                format!("Woodcutting: {}", r.display_name),
                catalog.effective_woodcutting_recipe_requirements(r),
            ))
        }
        SkillActionTarget::Mining { recipe_id } => {
            let r = catalog
                .mining_recipes
                .get(recipe_id)
                .ok_or_else(|| format!("unknown mining recipe `{recipe_id}`"))?;
            Ok((
                r.product.item_id.clone(),
                SourceKind::Gathering {
                    skill_id: "MelvorBase:Mining".to_string(),
                    recipe_id: recipe_id.clone(),
                },
                format!("gather:MelvorBase:Mining:{recipe_id}"),
                format!("Mining: {}", r.display_name),
                catalog.effective_mining_recipe_requirements(r),
            ))
        }
        SkillActionTarget::Fishing {
            recipe_id,
            priority_product_id,
        } => {
            let r = catalog
                .fishing_recipes
                .get(recipe_id)
                .ok_or_else(|| format!("unknown fishing recipe `{recipe_id}`"))?;
            let item_id = priority_product_id
                .clone()
                .or_else(|| r.random_products.first().map(|p| p.item_id.clone()))
                .unwrap_or_else(|| recipe_id.clone());
            Ok((
                item_id,
                SourceKind::Gathering {
                    skill_id: "MelvorBase:Fishing".to_string(),
                    recipe_id: recipe_id.clone(),
                },
                format!("gather:MelvorBase:Fishing:{recipe_id}"),
                format!("Fishing: {}", r.display_name),
                catalog.effective_fishing_recipe_requirements(r),
            ))
        }
        SkillActionTarget::Artisan {
            skill_id,
            recipe_id,
            alternative_reward_mode_id,
        } => {
            let r = catalog
                .artisan_recipes
                .get(recipe_id)
                .ok_or_else(|| format!("unknown artisan recipe `{recipe_id}`"))?;
            let item_id = r
                .possible_products()
                .next()
                .map(|p| p.item_id.clone())
                .unwrap_or_else(|| recipe_id.clone());
            let mut requirements = catalog.effective_artisan_recipe_requirements(r);
            if let Some(mode_id) = alternative_reward_mode_id {
                if let Some(mode) = catalog.sacrificial_anvil_reward_modes.get(mode_id) {
                    append_condition_group(&mut requirements, &mode.unlock_requirements);
                } else if let Some(mode) = catalog.astral_offerings_reward_modes.get(mode_id) {
                    append_condition_group(&mut requirements, &mode.unlock_requirements);
                }
            }
            Ok((
                item_id,
                SourceKind::Recipe {
                    skill_id: skill_id.clone(),
                    recipe_id: recipe_id.clone(),
                },
                format!("recipe:{skill_id}:{recipe_id}"),
                r.display_name.clone(),
                requirements,
            ))
        }
        SkillActionTarget::Cooking { recipe_id } => {
            let r = catalog
                .cooking_recipes
                .get(recipe_id)
                .ok_or_else(|| format!("unknown cooking recipe `{recipe_id}`"))?;
            let item_id = r
                .products
                .first()
                .map(|p| p.item_id.clone())
                .unwrap_or_else(|| recipe_id.clone());
            Ok((
                item_id,
                SourceKind::Recipe {
                    skill_id: "MelvorBase:Cooking".to_string(),
                    recipe_id: recipe_id.clone(),
                },
                format!("recipe:MelvorBase:Cooking:{recipe_id}"),
                format!("Cooking: {}", r.display_name),
                catalog.effective_cooking_recipe_requirements(r),
            ))
        }
        SkillActionTarget::Herblore { recipe_id } => {
            let r = catalog
                .herblore_recipes
                .get(recipe_id)
                .ok_or_else(|| format!("unknown herblore recipe `{recipe_id}`"))?;
            let item_id = r
                .products
                .first()
                .map(|p| p.item_id.clone())
                .unwrap_or_else(|| recipe_id.clone());
            Ok((
                item_id,
                SourceKind::Recipe {
                    skill_id: "MelvorBase:Herblore".to_string(),
                    recipe_id: recipe_id.clone(),
                },
                format!("recipe:MelvorBase:Herblore:{recipe_id}"),
                format!("Herblore: {}", r.display_name),
                catalog.effective_herblore_recipe_requirements(r),
            ))
        }
        SkillActionTarget::Firemaking { recipe_id } => {
            let r = catalog
                .firemaking_recipes
                .get(recipe_id)
                .ok_or_else(|| format!("unknown firemaking recipe `{recipe_id}`"))?;
            let item_id = r
                .products
                .first()
                .map(|p| p.item_id.clone())
                .unwrap_or_else(|| recipe_id.clone());
            Ok((
                item_id,
                SourceKind::Recipe {
                    skill_id: "MelvorBase:Firemaking".to_string(),
                    recipe_id: recipe_id.clone(),
                },
                format!("recipe:MelvorBase:Firemaking:{recipe_id}"),
                format!("Firemaking: {}", r.display_name),
                catalog.effective_firemaking_recipe_requirements(r),
            ))
        }
        SkillActionTarget::Hunting { animal_id } => {
            let a = catalog
                .hunting_animals
                .get(animal_id)
                .ok_or_else(|| format!("unknown hunting animal `{animal_id}`"))?;
            let item_id = a
                .products
                .first()
                .map(|p| p.item_id.clone())
                .unwrap_or_else(|| animal_id.clone());
            Ok((
                item_id,
                SourceKind::Gathering {
                    skill_id: "MelvorBase:Hunting".to_string(),
                    recipe_id: animal_id.clone(),
                },
                format!("gather:MelvorBase:Hunting:{animal_id}"),
                format!("Hunting: {}", a.display_name),
                catalog.effective_hunting_animal_requirements(a),
            ))
        }
        SkillActionTarget::Agility { course_id, path_id } => {
            let c = catalog
                .agility_courses
                .get(course_id)
                .ok_or_else(|| format!("unknown agility course `{course_id}`"))?;
            Ok((
                course_id.clone(),
                SourceKind::AgilityReward {
                    course_id: course_id.clone(),
                    path_id: Some(path_id.clone()),
                },
                format!("agility:{course_id}:{path_id}"),
                format!("Agility: {}", c.display_name),
                catalog.effective_agility_course_requirements(c),
            ))
        }
        SkillActionTarget::Thieving { recipe_id } => {
            let r = catalog
                .thieving_recipes
                .get(recipe_id)
                .ok_or_else(|| format!("unknown thieving recipe `{recipe_id}`"))?;
            let item_id = r
                .completion_drop_table
                .first()
                .or_else(|| r.common_drop_table.first())
                .map(|d| d.item_id.clone())
                .unwrap_or_else(|| recipe_id.clone());
            Ok((
                item_id,
                SourceKind::Gathering {
                    skill_id: "MelvorBase:Thieving".to_string(),
                    recipe_id: recipe_id.clone(),
                },
                format!("gather:MelvorBase:Thieving:{recipe_id}"),
                format!("Thieving: {}", r.display_name),
                catalog.effective_thieving_recipe_requirements(r),
            ))
        }
        SkillActionTarget::Astrology { constellation_id } => {
            let c = catalog
                .astrology_constellations
                .get(constellation_id)
                .ok_or_else(|| format!("unknown astrology constellation `{constellation_id}`"))?;
            Ok((
                constellation_id.clone(),
                SourceKind::Gathering {
                    skill_id: "MelvorBase:Astrology".to_string(),
                    recipe_id: constellation_id.clone(),
                },
                format!("gather:MelvorBase:Astrology:{constellation_id}"),
                format!("Astrology: {}", c.display_name),
                catalog.effective_astrology_constellation_requirements(c),
            ))
        }
    }
}

fn passive_target_to_root_source(
    catalog: &GameCatalog,
    pt: &PassiveTarget,
) -> Result<(String, SourceKind, String, String), String> {
    match pt {
        PassiveTarget::Farming { recipe_id } => {
            let r = catalog
                .farming_recipes
                .get(recipe_id)
                .ok_or_else(|| format!("unknown farming recipe `{recipe_id}`"))?;
            if r.category == DISABLED_DISTILLERY_CATEGORY {
                return Err("Distillery farming recipes are disabled in Tier-1".to_string());
            }
            Ok((
                r.product.item_id.clone(),
                SourceKind::Passive {
                    skill_id: "MelvorBase:Farming".to_string(),
                    recipe_id: recipe_id.clone(),
                },
                format!("passive:MelvorBase:Farming:{recipe_id}"),
                format!("Farming: {}", r.display_name),
            ))
        }
        PassiveTarget::GrainMill { recipe_id } => {
            let r = catalog
                .grain_mill_recipes
                .get(recipe_id)
                .ok_or_else(|| format!("unknown grain mill recipe `{recipe_id}`"))?;
            Ok((
                r.product.item_id.clone(),
                SourceKind::Recipe {
                    skill_id: "MelvorBase:Farming".to_string(),
                    recipe_id: recipe_id.clone(),
                },
                format!("recipe:MelvorBase:Farming:GrainMill:{recipe_id}"),
                format!("Grain Mill: {}", r.display_name),
            ))
        }
        PassiveTarget::Ranching {
            animal_id,
            target_item_id,
        } => {
            let a = catalog
                .ranching_animals
                .get(animal_id)
                .ok_or_else(|| format!("unknown ranching animal `{animal_id}`"))?;
            let item_id = target_item_id
                .clone()
                .or_else(|| a.products.first().map(|p| p.item_id.clone()))
                .unwrap_or_else(|| animal_id.clone());
            Ok((
                item_id,
                SourceKind::Passive {
                    skill_id: "MelvorBase:Ranching".to_string(),
                    recipe_id: animal_id.clone(),
                },
                format!("passive:MelvorBase:Ranching:{animal_id}"),
                format!("Ranching: {}", a.display_name),
            ))
        }
    }
}

fn combat_target_to_root_source(
    catalog: &GameCatalog,
    ct: &CombatTarget,
) -> Result<(String, SourceKind, String, String, String), String> {
    match ct {
        CombatTarget::Enemy(enemy_id) => {
            let e = catalog
                .enemies
                .get(enemy_id)
                .ok_or_else(|| format!("unknown enemy `{enemy_id}`"))?;
            let area_ids: Vec<String> = catalog
                .combat_areas
                .values()
                .filter(|a| a.enemies.iter().any(|id| id == enemy_id))
                .map(|a| a.id.clone())
                .collect();
            Ok((
                enemy_id.clone(),
                SourceKind::CombatDrop {
                    enemy_id: enemy_id.clone(),
                    area_ids,
                },
                format!("enemy:{enemy_id}"),
                format!("Combat: {}", e.display_name),
                "MelvorBase:Combat".to_string(),
            ))
        }
        CombatTarget::EnemyInArea { enemy_id, area_id } => {
            let e = catalog
                .enemies
                .get(enemy_id)
                .ok_or_else(|| format!("unknown enemy `{enemy_id}`"))?;
            Ok((
                enemy_id.clone(),
                SourceKind::CombatDrop {
                    enemy_id: enemy_id.clone(),
                    area_ids: vec![area_id.clone()],
                },
                format!("enemy:{enemy_id}"),
                format!("Combat: {}", e.display_name),
                "MelvorBase:Combat".to_string(),
            ))
        }
        CombatTarget::Dungeon(dungeon_id) => {
            let d = catalog
                .dungeons
                .get(dungeon_id)
                .ok_or_else(|| format!("unknown dungeon `{dungeon_id}`"))?;
            Ok((
                dungeon_id.clone(),
                SourceKind::DungeonReward {
                    dungeon_id: dungeon_id.clone(),
                },
                format!("dungeon:{dungeon_id}"),
                format!("Dungeon: {}", d.display_name),
                "MelvorBase:Combat".to_string(),
            ))
        }
        CombatTarget::SlayerMaster(master_id) => {
            let m = catalog
                .slayer_masters
                .get(master_id)
                .ok_or_else(|| format!("unknown slayer master `{master_id}`"))?;
            Ok((
                master_id.clone(),
                SourceKind::SlayerMaster {
                    master_id: master_id.clone(),
                },
                format!("slayer:{master_id}"),
                format!("Slayer: {}", m.display_name),
                "MelvorBase:Slayer".to_string(),
            ))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn select_source_for_node(
    catalog: &GameCatalog,
    req: &ChainRequest,
    item_id: &str,
    is_currency: bool,
    path_key: Option<&str>,
    candidates: &[CandidateSource],
    override_cfg: Option<&ChainNodeOverride>,
    is_root: bool,
    optimizer: &mut DagOptimizer<'_>,
    finite_demand: Option<FiniteDemand>,
    ancestor_items: &mut Vec<String>,
    ancestor_sources: &mut Vec<String>,
) -> (SourceSelection, Option<UnitEstimate>) {
    let mut cycle_detected = false;
    let mut cycle_note: Option<String> = None;

    // Priority (a): Explicit node override
    if let Some(ov_sid) = override_cfg.and_then(|o| o.source_id.as_deref())
        && let Some(cand) = explicit_source(catalog, req, item_id, is_currency, candidates, ov_sid)
    {
        if !source_cycle_checked(
            catalog,
            req,
            item_id,
            path_key,
            &cand,
            ancestor_items,
            ancestor_sources,
            None,
        ) {
            return (
                (cand, SourceSelectionReason::ExplicitOverride, false, None),
                None,
            );
        }
        cycle_detected = true;
        cycle_note = Some(format!(
            "Cycle detected on overridden source `{}` for `{item_id}`; fell back to non-cyclic source",
            cand.source_id
        ));
    }

    // Priority (b): Profile preferred_sources
    if !cycle_detected
        && let Some(pref_sid) = req.profile.preferred_sources.get(item_id)
        && let Some(cand) = pinned_candidate(candidates, pref_sid)
        && (is_root
            || !matches!(req.mode, CalcMode::MaxFromStock)
            || stock::compatible_preference(catalog, &cand.kind))
    {
        if !source_cycle_checked(
            catalog,
            req,
            item_id,
            path_key,
            &cand,
            ancestor_items,
            ancestor_sources,
            None,
        ) {
            return (
                (cand, SourceSelectionReason::PreferredSource, false, None),
                None,
            );
        }
        cycle_detected = true;
        cycle_note = Some(format!(
            "Cycle detected on preferred source `{}` for `{item_id}`; fell back to non-cyclic source",
            cand.source_id
        ));
    }

    // Hourly value cannot turn a gathering drop into a banked ingredient.
    // A pinned source above still controls the branch, including bank only.
    if matches!(req.mode, CalcMode::MaxFromStock) {
        let conversion = stock::select(
            catalog,
            req,
            candidates,
            ancestor_items,
            ancestor_sources,
            optimizer.probes.as_ref(),
        );
        if !is_root || conversion.is_some() {
            let chosen = conversion.unwrap_or_else(bank_stock_fallback);
            return (
                (
                    chosen,
                    SourceSelectionReason::AutoOptimized,
                    cycle_detected,
                    cycle_note,
                ),
                None,
            );
        }
    }

    // Priority (c): Bottom-up memoized optimization over unlocked non-cyclic sources
    let saved_bank = optimizer.snapshot_bank_reservations();
    let (mut best_sid, best_est, _, _, _, _) = optimizer.pick_best_candidate(
        item_id,
        is_currency,
        candidates,
        is_root,
        path_key,
        ancestor_items,
        ancestor_sources,
        finite_demand,
    );
    optimizer.restore_bank_reservations(saved_bank.clone());
    if !is_root && optimizer.optimistic_hunts && best_est.unpriced_hunt {
        optimizer.optimistic_hunts = false;
        optimizer.clear_memo();
        optimizer.restore_bank_reservations(saved_bank.clone());
        let (sid, _, _, _, _, _) = optimizer.pick_best_candidate(
            item_id,
            is_currency,
            candidates,
            is_root,
            path_key,
            ancestor_items,
            ancestor_sources,
            finite_demand,
        );
        optimizer.restore_bank_reservations(saved_bank);
        best_sid = sid;
    }
    let chosen = candidates
        .iter()
        .find(|c| c.source_id == best_sid)
        .cloned()
        .unwrap_or_else(bank_stock_fallback);
    // A zero-rated ingredient can make the optimizer reject every
    // recipe for a finite order. Do not "make" additional products by
    // debiting the already finished stack. Retain a real, unlocked recipe
    // so the trial can price its ingredients (or explain the shortfall).
    // Explicit bank requests and items with no recipe keep their meaning.
    if is_root
        && !is_currency
        && matches!(req.mode, CalcMode::TargetQuantity(_))
        && matches!(chosen.kind, SourceKind::UseBankStock)
        && !cycle_detected
        && candidates
            .iter()
            .any(|s| matches!(s.kind, SourceKind::Recipe { .. }))
        && let Some(recipe) = stock::select(
            catalog,
            req,
            candidates,
            ancestor_items,
            ancestor_sources,
            optimizer.probes.as_ref(),
        )
        && matches!(recipe.kind, SourceKind::Recipe { .. })
    {
        return (
            (recipe, SourceSelectionReason::AutoOptimized, false, None),
            None,
        );
    }
    // A rejected route through a cyclic recipe says nothing about the
    // selected tree, which can use a viable gather, shop or other source.
    if !cycle_detected
        && matches!(chosen.kind, SourceKind::UseBankStock)
        && candidates.iter().any(|c| {
            optimizer.can_supply(c, finite_demand)
                && source_cycle_checked(
                    catalog,
                    req,
                    item_id,
                    path_key,
                    c,
                    ancestor_items,
                    ancestor_sources,
                    None,
                )
        })
    {
        cycle_detected = true;
        cycle_note = Some(format!(
            "No non-cyclic supply for `{item_id}` was selected. Check available stock."
        ));
    }
    let reason = if cycle_detected {
        SourceSelectionReason::CycleFallback
    } else {
        SourceSelectionReason::AutoOptimized
    };
    let estimate = (is_root
        && req.objective == ObjectiveMetric::FastestTime
        && !cycle_detected
        && optimizer.finite_eval_budget > 0
        && !matches!(chosen.kind, SourceKind::UseBankStock)
        && chosen.source_id == best_sid
        && best_est.feasible())
    .then_some(best_est);
    ((chosen, reason, cycle_detected, cycle_note), estimate)
}

/// Resolves the recursive supply-chain DAG, breaking cycles and marking shared finite stocks.
#[cfg(test)]
pub(crate) fn resolve_dag_plan(
    catalog: &GameCatalog,
    req: &ChainRequest,
    cache: Option<&MicroBracketCache>,
) -> Result<ResolvedDagPlan, String> {
    resolve_dag_plan_with_probes(catalog, req, cache, None)
}

pub(crate) fn resolve_dag_plan_with_probes(
    catalog: &GameCatalog,
    req: &ChainRequest,
    _cache: Option<&MicroBracketCache>,
    probes: Option<&probes::ProbeBook>,
) -> Result<ResolvedDagPlan, String> {
    resolve_order(catalog, req, probes, None)
}

/// Reuse prices only within one estimator, with the same catalog, balance,
/// schedule, gate state and objective. A reservation requires a fresh quote.
pub(crate) fn resolve_order(
    catalog: &GameCatalog,
    req: &ChainRequest,
    probes: Option<&probes::ProbeBook>,
    pricing: Option<&mut OrderPrices>,
) -> Result<ResolvedDagPlan, String> {
    let plan = price_order(catalog, req, probes, pricing, true)?;
    if !plan.any_cycle_detected || !access::is_goal_procurement_mode(&req.mode) {
        return Ok(plan);
    }
    // A partially banked container can look cheap until its actual
    // consumables are expanded. For example, opening survey findings for
    // sticks to craft a snare can require another snare. Requote automatic
    // branches before rolling anything. Keep a funded bank break or user pin.
    let empty_bank = |n: &ResolvedDagNode| {
        matches!(n.source_kind, SourceKind::UseBankStock)
            && available_stock(&req.profile, &n.item_id, n.is_currency) == 0
    };
    let mut tried = BTreeSet::new();
    for leaf in plan
        .nodes
        .iter()
        .filter(|n| n.cycle_detected && empty_bank(n))
    {
        let mut parent = leaf.parent_idx;
        while let Some(idx) = parent {
            let node = &plan.nodes[idx];
            parent = node.parent_idx;
            if node.item_id == leaf.item_id {
                break;
            }
            if node.selection_reason != SourceSelectionReason::AutoOptimized
                || !tried.insert(&node.source_id)
            {
                continue;
            }
            let mut alternate = probes.cloned().unwrap_or_default();
            alternate.avoided_sources.insert(node.source_id.clone());
            if let Ok(repriced) = price_order(catalog, req, Some(&alternate), None, true)
                && !repriced.any_cycle_detected
                && !repriced.nodes.iter().any(empty_bank)
            {
                return Ok(repriced);
            }
            if tried.len() >= 4 || alternate.is_cancelled() {
                return Ok(plan);
            }
        }
    }
    Ok(plan)
}

pub(crate) fn replenishment_candidate(
    catalog: &GameCatalog,
    req: &ChainRequest,
    probes: &probes::ProbeBook,
) -> Result<ResolvedDagPlan, String> {
    price_order(catalog, req, Some(probes), None, false)
}

fn price_order(
    catalog: &GameCatalog,
    req: &ChainRequest,
    probes: Option<&probes::ProbeBook>,
    pricing: Option<&mut OrderPrices>,
    price_shortfall: bool,
) -> Result<ResolvedDagPlan, String> {
    let sanitized_req;
    let req = if req.no_bank_consumables {
        let mut r = req.clone();
        r.profile = sanitize_profile_for_no_bank(catalog, &req.profile);
        r.use_bank_for_submaterials = false;
        sanitized_req = r;
        &sanitized_req
    } else {
        req
    };
    // Only these orders have target-independent time probes. Requests for
    // XP or profit can change their target skill while resolving the root.
    let pricing = pricing.filter(|_| {
        matches!(req.mode, CalcMode::TargetQuantity(_))
            && matches!(
                req.target,
                ChainTarget::Item { .. } | ChainTarget::Currency { .. }
            )
            && req.node_overrides.is_empty()
            && req.objective == ObjectiveMetric::FastestTime
    });
    if let CalcMode::TargetLevel { target_level, .. } = req.mode
        && !(1..=mi2_data::requirements::MAX_LIVE_SKILL_LEVEL).contains(&target_level)
    {
        return Err(format!(
            "Choose a skill level from 1 to {}. Use an XP goal to train past the level cap.",
            mi2_data::requirements::MAX_LIVE_SKILL_LEVEL,
        ));
    }
    // A bounded Dinkelbach iteration estimates the opportunity cost of time
    // spent on inputs. Use the same objective for both the finished order
    // and its ingredients. Final trials account for shared stock and waits.
    // Only the target-XP objective uses the target's share of XP. Guild
    // requests minimize time. Keep their common sub-ingredients in one
    // pricing table, even across roots trained by different skills.
    let time_only = pricing.is_some();
    let mut local = choices::Choices::default();
    let (choices, order_prices, shared_prices) = match pricing {
        Some(prices) => (
            &mut prices.choices,
            Some(&mut prices.candidate),
            prices.shared.as_deref(),
        ),
        None => (&mut local, None, None),
    };
    let mut optimizer = DagOptimizer::new(
        catalog,
        req,
        probes,
        if time_only {
            None
        } else {
            req.target_skill_id.clone()
        },
        choices,
        order_prices,
    );
    optimizer.shared_prices = shared_prices;
    let mut inferred_target_skill = req.target_skill_id.clone();
    if inferred_target_skill.is_none() {
        inferred_target_skill = match &req.target {
            ChainTarget::Item { item_id } => {
                // Target-skill inference historically ignores probe exclusions.
                // They can affect a Thieving kit's access to replacement tools.
                let path = Some(item_id.as_str());
                let sources = if probes.is_some()
                    && access::has_thieving_kit(&req.profile, find_override(req, item_id, item_id))
                {
                    access::item_sources_for_chain(catalog, req, item_id, path, None).into()
                } else {
                    optimizer.candidates(item_id, false, path)
                };
                let pinned =
                    find_override(req, item_id, item_id).and_then(|ov| ov.source_id.as_deref());
                pinned
                    .and_then(|pid| sources.iter().find(|c| c.source_id == pid))
                    .or_else(|| sources.iter().find(|c| is_repeatable_source(catalog, c)))
                    .and_then(|c| c.skill_id.clone())
            }
            ChainTarget::SkillAction(st) => Some(st.skill_id().to_string()),
            ChainTarget::Passive(pt) => Some(pt.skill_id().to_string()),
            ChainTarget::Combat(CombatTarget::SlayerMaster(_)) => {
                Some("MelvorBase:Slayer".to_string())
            }
            ChainTarget::Combat(_) => Some("MelvorBase:Combat".to_string()),
            _ => None,
        };
        if !time_only {
            optimizer.target_skill_id.clone_from(&inferred_target_skill);
        }
    }

    let schedule = optimizer.schedule.clone();

    optimizer.price_shortfall = price_shortfall;
    let RootSourceResolution {
        item: root_item_id,
        currency: root_is_currency,
        selection: (root_cand, root_reason, root_cycle, root_cycle_note),
        ..
    } = match optimizer.price_time() {
        Some(resolved) => resolved,
        None => infer_root_source_and_item(catalog, req, &mut optimizer)?,
    };

    let target_skill_id = req
        .target_skill_id
        .clone()
        .or_else(|| root_cand.skill_id.clone())
        .or(inferred_target_skill);
    if !time_only && optimizer.target_skill_id != target_skill_id {
        optimizer.target_skill_id = target_skill_id.clone();
        optimizer.clear_memo();
        optimizer.standalone_cache.clear();
        optimizer.price_time();
    }

    let mut nodes: Vec<ResolvedDagNode> = Vec::new();
    let mut anc_items: Vec<String> = Vec::new();
    let mut anc_sources: Vec<String> = Vec::new();
    optimizer.clear_bank_reservations();

    let root_idx = expand_dag_node(
        catalog,
        req,
        &mut optimizer,
        &mut nodes,
        None,
        Vec::new(),
        root_item_id,
        root_is_currency,
        false,
        Some((root_cand, root_reason, root_cycle, root_cycle_note)),
        root_finite_demand(req),
        &mut anc_items,
        &mut anc_sources,
    );

    // Identify shared finite stocks across >= 2 distinct DAG nodes
    let mut item_touchers: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for node in &nodes {
        let mut touched = collect_finite_deplete_consumables_for_profile(
            catalog,
            Some(&req.profile),
            &node.loadout,
            &node.source_kind,
            req.preview_locked,
        );
        if node.use_bank_first
            && !node.is_currency
            && node.parent_idx.is_some()
            && (req.profile.owned_pool.bank_quantity(&node.item_id) > 0
                || req.profile.owned_pool.consumable_quantity(&node.item_id) > 0)
        {
            touched.insert(node.item_id.clone());
        }
        for item_id in touched {
            item_touchers.entry(item_id).or_default().push(node.idx);
        }
    }
    for (item_id, idxs) in &item_touchers {
        if idxs.len() >= 2 {
            for &ni in idxs {
                if !nodes[ni].shared_stock_items.contains(item_id) {
                    nodes[ni].shared_stock_items.push(item_id.clone());
                }
            }
        }
    }

    // Mark parent nodes that share any finite stock item with any descendant (so they run strictly upstream-first)
    for idx in 0..nodes.len() {
        let own: BTreeSet<&str> = nodes[idx]
            .shared_stock_items
            .iter()
            .map(String::as_str)
            .collect();
        if own.is_empty() {
            continue;
        }
        let mut stack = nodes[idx].children.clone();
        let mut shares = false;
        while let Some(c) = stack.pop() {
            if nodes[c]
                .shared_stock_items
                .iter()
                .any(|s| own.contains(s.as_str()))
            {
                shares = true;
                break;
            }
            stack.extend_from_slice(&nodes[c].children);
        }
        nodes[idx].shares_finite_stock_with_descendant = shares;
    }

    let mut active_working_profile = req.profile.clone();
    if let Some(tw) = &req.time_weather {
        active_working_profile.time_weather = tw.clone();
    }
    active_working_profile.afk_schedule = schedule.clone();
    // Suppress only the bonuses displaced by the actual passive reservations.
    // The allocator reads the original per-skill permissions from req.profile.
    active_working_profile.farming.displace_global_buffs = false;
    active_working_profile.ranching.displace_global_buffs = false;
    unify_owned_pool_stocks(&mut active_working_profile.owned_pool);

    // Compute exact unit-time estimate from the FINAL overridden DAG for SteadyState sizing and TargetDuration seeding
    let mut visiting = BTreeSet::new();
    let root_unit = optimizer.estimate_resolved_dag_unit(&nodes, root_idx, &mut visiting);
    let root_node = &nodes[root_idx];
    let root_passive_target =
        source_kind_to_passive_target(&root_node.source_kind, Some(&root_node.item_id));
    let steady_denom = if root_passive_target.is_some() {
        RateDenominator::WallClockMax
    } else {
        req.denominator
    };
    let est_unit_t = denominator_hours(
        root_unit.active_hours,
        root_unit.passive_hours,
        steady_denom,
    );
    let lifecycle_h = root_passive_target
        .as_ref()
        .and_then(|pt| passive_lifecycle_probe_hours(catalog, pt));
    let steady_h =
        sanitized_steady_state_hours(req.steady_state_hours).max(lifecycle_h.unwrap_or(0.0));
    let qty_cap = if lifecycle_h.is_some() {
        20_000.0
    } else {
        2_000.0
    };
    let est_steady_root_qty = if est_unit_t > 1e-6 && est_unit_t < 1e8 {
        (steady_h / est_unit_t).round().clamp(1.0, qty_cap) as u64
    } else {
        10
    };

    // An explicit pin still takes precedence over automatic selection.
    // Reject an unsafe pin rather than silently replacing it or rerolling.
    if let Some(book) = probes.filter(|book| !book.avoided_sources.is_empty())
        && let Some(node) = nodes
            .iter()
            .find(|n| book.avoided_sources.contains(&n.source_id))
    {
        return Err(format!(
            "{} was unsafe in an earlier replay",
            node.source_label
        ));
    }

    let any_cycle_detected = nodes.iter().any(|n| n.cycle_detected);

    let mut plan = ResolvedDagPlan {
        observe_mastery: false,
        order_probe: None,
        cancel_token: probes.and_then(|book| book.cancel_token.clone()),
        passive_wall_clock_budget_hours: None,
        quantity_sensitive: optimizer.quantity_sensitive,
        nodes,
        root_idx,
        target_skill_id,
        any_cycle_detected,
        active_working_profile,
        est_unit_active_hours: root_unit.active_hours,
        est_unit_passive_hours: root_unit.passive_hours,
        est_steady_root_qty,
        stock_probe: None,
        stock_batch: false,
        hunt_sample: None,
        displaced: displacement::Displacement::default(),
        supply_orders: Default::default(),
        skill_caches: PlanSkillCaches::default(),
        shared_skill_caches: None,
        hunt_samples: None,
        wood_rolls: probes.map(|book| book.guild.wood_rolls.clone()),
    };
    plan.hunt_sample = stock::hunt_sample(catalog, req, &plan);
    if req.use_bank_for_submaterials
        && matches!(req.mode, CalcMode::SteadyState)
        && stock::hunt_trap(catalog, req, &plan.nodes[root_idx]).is_some()
    {
        plan.est_steady_root_qty = plan.est_steady_root_qty.min(QUOTE_LIMIT);
    }
    Ok(plan)
}

mod displacement;

#[allow(clippy::too_many_arguments)]
fn expand_dag_node(
    catalog: &GameCatalog,
    req: &ChainRequest,
    optimizer: &mut DagOptimizer<'_>,
    nodes: &mut Vec<ResolvedDagNode>,
    parent_idx: Option<usize>,
    mut path: Vec<String>,
    item_id: String,
    is_currency: bool,
    is_self_sustain_consumable: bool,
    preselected: Option<SourceSelection>,
    finite_demand: Option<f64>,
    ancestor_items: &mut Vec<String>,
    ancestor_sources: &mut Vec<String>,
) -> usize {
    let segment = if let Some((source, SourceSelectionReason::StockSupplement, ..)) = &preselected
        && !matches!(source.kind, SourceKind::UseBankStock)
    {
        format!("stock:{}:{item_id}", source.source_id)
    } else if is_self_sustain_consumable {
        format!("consumable:{item_id}")
    } else {
        item_id.clone()
    };
    path.push(segment);
    let path_key = node_path_key(&path);
    let ov = find_override(req, &path_key, &item_id).cloned();
    let is_root = parent_idx.is_none();
    let dedicated_harvest =
        parent_idx.is_some_and(|i| matches!(nodes[i].source_kind, SourceKind::SellItem { .. }));
    let (node_fd, actual_production) = if let Some(total_d) = finite_demand {
        if total_d <= 1e-9 {
            (
                Some(FiniteDemand {
                    units: 1.0,
                    bank_drawn: true,
                }),
                Some(0.0),
            )
        } else if is_root {
            let (fd, used_bank) = root_node_finite_demand(req, &item_id, is_currency, ov.as_ref());
            optimizer.quantity_sensitive |= used_bank;
            let prod = if !bank_is_pinned(req, &item_id, ov.as_ref())
                && should_use_bank_first(req, true, ov.as_ref(), false, false)
            {
                let stock = optimizer.remaining_bank_stock(&item_id, is_currency);
                let drawn = ceil_finite(total_d).min(stock);
                if drawn > 0 {
                    optimizer.record_bank_draw(&item_id, is_currency, drawn);
                }
                (total_d - stock as f64).max(0.0)
            } else {
                total_d
            };
            (fd, Some(if prod <= 1e-9 { 0.0 } else { prod }))
        } else {
            let bank_pinned = bank_is_pinned(req, &item_id, ov.as_ref());
            let bank_first = !dedicated_harvest
                && should_use_bank_first(req, false, ov.as_ref(), false, bank_pinned);
            if bank_first {
                let stock = optimizer.remaining_bank_stock(&item_id, is_currency);
                if stock > 0 {
                    optimizer.quantity_sensitive = true;
                }
                let drawn = ceil_finite(total_d).min(stock);
                if drawn > 0 {
                    optimizer.record_bank_draw(&item_id, is_currency, drawn);
                }
                let shortfall = (total_d - stock as f64).max(0.0);
                if shortfall <= 1e-9 {
                    (
                        Some(FiniteDemand {
                            units: 1.0,
                            bank_drawn: !bank_pinned,
                        }),
                        Some(0.0),
                    )
                } else {
                    (
                        Some(FiniteDemand {
                            units: shortfall,
                            bank_drawn: true,
                        }),
                        Some(shortfall),
                    )
                }
            } else {
                (
                    Some(FiniteDemand {
                        units: total_d,
                        bank_drawn: dedicated_harvest,
                    }),
                    Some(total_d),
                )
            }
        }
    } else {
        (None, None)
    };

    let (cand, reason, cycle_detected, cycle_note) = if let Some(pre) = preselected {
        pre
    } else if ancestor_items.iter().any(|a| a == &item_id) {
        // Ancestor cycle immediately broken (e.g. Herblore self-sustain potion crafting itself,
        // or Combat enemy dropping its own SelfSustain food/consumable!)
        if is_self_sustain_consumable {
            (
                bank_stock_fallback(),
                SourceSelectionReason::CycleFallback,
                true,
                Some(format!(
                    "Cycle detected on SelfSustain consumable `{item_id}`; broke cycle to bank stock"
                )),
            )
        } else {
            let candidates = if is_currency {
                access::currency_sources_for_chain(
                    catalog,
                    req,
                    &item_id,
                    Some(&path_key),
                    optimizer.probes.as_ref(),
                )
            } else {
                access::item_sources_for_chain(
                    catalog,
                    req,
                    &item_id,
                    Some(&path_key),
                    optimizer.probes.as_ref(),
                )
            };
            let non_cyclic = candidates
                .iter()
                .find(|c| {
                    optimizer.can_supply(c, node_fd)
                        && !optimizer
                            .probes
                            .as_ref()
                            .is_some_and(|s| s.avoids(&c.source_id))
                        && !matches!(c.kind, SourceKind::Recipe { .. })
                        && (is_currency || matches!(c.kind, SourceKind::UseBankStock) || {
                            let lo = effective_loadout_for_source(
                                catalog,
                                &req.profile,
                                &c.kind,
                                c.skill_id.as_deref(),
                                ov.as_ref(),
                                None,
                                access::is_goal_procurement_mode(&req.mode),
                                req.no_bank_consumables,
                                req.preview_locked,
                            );
                            source_can_produce_item(catalog, &req.profile, &lo, &c.kind, &item_id)
                        })
                        && !source_cycle_checked(
                            catalog,
                            req,
                            &item_id,
                            Some(&path_key),
                            c,
                            ancestor_items,
                            ancestor_sources,
                            None,
                        )
                })
                .cloned()
                .unwrap_or_else(bank_stock_fallback);
            (
                non_cyclic,
                SourceSelectionReason::CycleFallback,
                true,
                Some(format!(
                    "Cycle detected: `{item_id}` already appears in active ancestor chain; broke cycle"
                )),
            )
        }
    } else {
        // Reuse eligibility from pricing. Source selection still runs
        // against this branch's ancestry, finite demand and overrides.
        let candidates = optimizer.candidates(&item_id, is_currency, Some(&path_key));
        ancestor_items.push(item_id.clone());
        let (sel, _) = select_source_for_node(
            catalog,
            req,
            &item_id,
            is_currency,
            Some(path_key.as_str()),
            &candidates,
            ov.as_ref(),
            is_root,
            optimizer,
            node_fd,
            ancestor_items,
            ancestor_sources,
        );
        ancestor_items.pop();
        sel
    };

    let mut source_kind = cand.kind.clone();
    let mut source_label = cand.label.clone();
    let mut requirement_status = cand.status.clone();
    let mut reported_source_kind = None;
    let mut reward_mode_id = None;
    if let SourceKind::RewardMode {
        reward_mode_id: mode_id,
        ..
    } = &cand.kind
    {
        reported_source_kind = Some(cand.kind.clone());
        if let Some((recipe, recipe_status)) =
            reward_mode_recipe(catalog, req, &cand.kind, &item_id)
        {
            source_kind = reward_recipe_source(recipe);
            source_label = format!("{} ({})", cand.label, recipe.display_name);
            reward_mode_id = Some(mode_id.clone());
            if !recipe_status.is_unlocked() {
                let mut unmet = requirement_status.unmet().to_vec();
                unmet.extend_from_slice(recipe_status.unmet());
                requirement_status = RequirementStatus::Locked(unmet);
            }
        } else {
            source_label = format!("{} (no eligible recipe)", cand.label);
        }
    }
    // A pinned source can bypass candidate selection, and an optimizer memo
    // can be reused on another branch. Resolve the setup in this ancestry.
    let selected_hunt = if matches!(&source_kind, SourceKind::Gathering { skill_id, .. }
        if skill_id == "MelvorBase:Hunting")
        && ov.as_ref().and_then(|o| o.loadout.as_ref()).is_none()
        && !(is_root && matches!(req.target, ChainTarget::SkillAction(_)))
    {
        let proper = ancestor_items.len();
        let saved_bank = optimizer.snapshot_bank_reservations();
        ancestor_items.push(item_id.clone());
        let (mut estimate, _, _, _, _) = optimizer.evaluate_candidate_unit(
            &item_id,
            &cand,
            Some(&path_key),
            ancestor_items,
            ancestor_sources,
            proper,
            is_root,
            node_fd,
            None,
        );
        if optimizer.optimistic_hunts && estimate.unpriced_hunt {
            optimizer.optimistic_hunts = false;
            optimizer.clear_memo();
            optimizer.restore_bank_reservations(saved_bank.clone());
            let (est, _, _, _, _) = optimizer.evaluate_candidate_unit(
                &item_id,
                &cand,
                Some(&path_key),
                ancestor_items,
                ancestor_sources,
                proper,
                is_root,
                node_fd,
                None,
            );
            estimate = est;
        }
        optimizer.restore_bank_reservations(saved_bank);
        ancestor_items.pop();
        estimate.hunt_setup
    } else {
        None
    };
    let auto_hunt = selected_hunt.is_some();
    let loadout = effective_loadout_for_source(
        catalog,
        &req.profile,
        &source_kind,
        cand.skill_id.as_deref(),
        ov.as_ref(),
        selected_hunt.map(|s| *s),
        access::is_goal_procurement_mode(&req.mode),
        req.no_bank_consumables,
        req.preview_locked,
    );
    let timed_yield = select_timed_agility_path(
        catalog,
        &req.profile,
        &loadout,
        &mut source_kind,
        &item_id,
        req.preview_locked,
    );
    let bank_only = matches!(cand.kind, SourceKind::UseBankStock);
    let bank_pinned = bank_only && bank_is_pinned(req, &item_id, ov.as_ref());
    let use_bank_first = !dedicated_harvest
        && should_use_bank_first(req, is_root, ov.as_ref(), bank_only, bank_pinned);
    let (mut ss_items, ss_currencies) = collect_self_sustain_consumables(
        catalog,
        Some(&req.profile),
        &loadout,
        &source_kind,
        req.preview_locked,
    );
    // A 100%-safe Thieving target consumes zero food, so do not expand a Farming/Cooking
    // food supply subtree for plain healing food (keeping fixed-duration SteadyState trials
    // intact in No Bank mode). Passive-bonus food (e.g. CombinationPizza / Sushi) stays in
    // `ss_items` so unowned/uncookable food can never leak free bonuses without a supply node.
    if let SourceKind::Gathering {
        skill_id,
        recipe_id,
    } = &source_kind
        && skill_id == "MelvorBase:Thieving"
        && let Some(food) = loadout.food.as_ref().filter(|f| f.enabled)
        && !food_has_passive_bonuses(catalog, &food.item_id)
        && let Some(recipe) = catalog.thieving_recipes.get(recipe_id)
        && !crate::thieving_advisor::evaluate_thieving_advisory(
            catalog,
            &req.profile,
            &loadout,
            recipe,
            0.0,
        )
        .needs_food
    {
        ss_items.retain(|id| id != &food.item_id);
    }
    let mut self_sustain_set: BTreeSet<String> = ss_items.iter().cloned().collect();
    self_sustain_set.extend(ss_currencies.iter().cloned());

    let potential_byproducts = source_potential_byproducts(catalog, &source_kind, &item_id);
    let is_leaf_farm_node = is_leaf_farm_source(&source_kind);
    let can_produce_target = !matches!(source_kind, SourceKind::RewardMode { .. })
        && timed_yield != Some(0.0)
        && (is_currency
            || matches!(source_kind, SourceKind::AgilityReward { .. })
            || source_can_produce_item(catalog, &req.profile, &loadout, &source_kind, &item_id));
    let fishing_priority_product_id = if is_root {
        match &req.target {
            ChainTarget::SkillAction(SkillActionTarget::Fishing {
                priority_product_id,
                ..
            }) => priority_product_id.clone(),
            ChainTarget::Item { item_id: tid }
                if matches!(
                    &source_kind,
                    SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Fishing"
                ) =>
            {
                Some(tid.clone())
            }
            _ => None,
        }
    } else if matches!(
        &source_kind,
        SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Fishing"
    ) {
        Some(item_id.clone())
    } else {
        None
    };
    let artisan_reward_mode_id = if reward_mode_id.is_some() {
        reward_mode_id
    } else if is_root {
        match &req.target {
            ChainTarget::SkillAction(SkillActionTarget::Artisan {
                alternative_reward_mode_id,
                ..
            }) => alternative_reward_mode_id.clone(),
            _ => None,
        }
    } else {
        None
    };
    let display_name = if is_root {
        activity_display_name_for_target(catalog, &req.target)
            .unwrap_or_else(|| display_name_for_item_or_currency(catalog, &item_id, is_currency))
    } else {
        display_name_for_item_or_currency(catalog, &item_id, is_currency)
    };

    let idx = nodes.len();
    nodes.push(ResolvedDagNode {
        idx,
        parent_idx,
        node_path: path.clone(),
        node_path_key: path_key,
        item_id: item_id.clone(),
        is_currency,
        display_name,
        is_self_sustain_consumable,
        source_id: cand.source_id.clone(),
        source_kind: source_kind.clone(),
        reported_source_kind,
        source_label,
        skill_id: cand.skill_id.clone(),
        selection_reason: reason,
        cycle_detected,
        cycle_note,
        requirement_status,
        loadout,
        auto_hunt,
        override_cfg: ov,
        use_bank_first,
        self_sustain_items: self_sustain_set,
        shared_stock_items: Vec::new(),
        children: Vec::new(),
        child_for_item: BTreeMap::new(),
        child_for_consumable: BTreeMap::new(),
        potential_byproducts,
        is_leaf_farm_node,
        shares_finite_stock_with_descendant: false,
        can_produce_target,
        fishing_priority_product_id,
        artisan_reward_mode_id,
    });

    if matches!(cand.kind, SourceKind::UseBankStock) {
        return idx;
    }

    // Push current item & source onto ancestor stack while expanding dependencies
    ancestor_items.push(item_id.clone());
    ancestor_sources.push(cand.source_id.clone());

    // 1. Expand direct item and funded currency ingredients
    let mut costs = source_direct_costs(catalog, &source_kind);
    let banked_treats = treats::attach(catalog, req, &nodes[idx], &mut costs);
    // Compute finite child demands from this node's standalone probe (cached O(1)).
    let (child_item_demands, child_curr_demands) = match actual_production {
        Some(prod) if prod > 1e-9 => {
            let probe = optimizer.standalone_for_node(&nodes[idx], Some(prod));
            let probe_est = &probe.0;
            let item_deps = &probe.1;
            let curr_deps = &probe.2;
            let batch_kind = nodes[idx]
                .reported_source_kind
                .as_ref()
                .unwrap_or(&nodes[idx].source_kind);
            let batch_scale = batch_scale_for_demand(
                catalog,
                batch_kind,
                &item_id,
                probe_est.units_per_action,
                prod,
            );
            let mut item_map: BTreeMap<String, f64> = BTreeMap::new();
            for dep in item_deps {
                if dep.rate > 0.0 || dep.min_required > 0 {
                    let d =
                        ceil_finite((prod * dep.rate * batch_scale).max(dep.min_required as f64));
                    item_map.insert(dep.id.clone(), d as f64);
                }
            }
            let mut curr_map: BTreeMap<String, f64> = BTreeMap::new();
            for dep in curr_deps {
                if dep.rate > 0.0 || dep.min_required > 0 {
                    let d =
                        ceil_finite((prod * dep.rate * batch_scale).max(dep.min_required as f64));
                    curr_map.insert(dep.id.clone(), d as f64);
                }
            }
            (Some(item_map), Some(curr_map))
        }
        Some(_) => (Some(BTreeMap::new()), Some(BTreeMap::new())),
        None => (None, None),
    };
    let zero_prod = actual_production.is_some_and(|p| p <= 1e-9);
    let item_child_demand = |id: &str| -> Option<f64> {
        if zero_prod {
            Some(0.0)
        } else {
            child_item_demands.as_ref().and_then(|m| m.get(id).copied())
        }
    };
    let curr_child_demand = |id: &str| -> Option<f64> {
        if zero_prod {
            Some(0.0)
        } else {
            child_curr_demands.as_ref().and_then(|m| m.get(id).copied())
        }
    };

    let mut seen_ing_items = BTreeSet::new();
    for ing in &costs.items {
        if ing.quantity <= 0 || !seen_ing_items.insert(ing.item_id.clone()) {
            continue;
        }
        let child_idx = expand_dag_node(
            catalog,
            req,
            optimizer,
            nodes,
            Some(idx),
            path.clone(),
            ing.item_id.clone(),
            false,
            false,
            if reason == SourceSelectionReason::StockSupplement {
                Some((bank_stock_fallback(), reason, false, None))
            } else {
                if banked_treats.contains(&ing.item_id) {
                    Some(bank_stock_fallback())
                } else {
                    sales::harvest(catalog, req, &source_kind)
                }
                .map(|s| (s, SourceSelectionReason::AutoOptimized, false, None))
            },
            item_child_demand(&ing.item_id),
            ancestor_items,
            ancestor_sources,
        );
        if banked_treats.contains(&ing.item_id) {
            nodes[child_idx].use_bank_first = true;
        }
        nodes[idx].children.push(child_idx);
        nodes[idx]
            .child_for_item
            .insert(ing.item_id.clone(), child_idx);
    }

    let mut seen_ing_curr = BTreeSet::new();
    for curr in &costs.currencies {
        if curr.quantity <= 0
            || reason == SourceSelectionReason::StockSupplement
            || !req.routes_currency(&curr.currency_id)
            || !seen_ing_curr.insert(curr.currency_id.clone())
        {
            continue;
        }
        let child_idx = expand_dag_node(
            catalog,
            req,
            optimizer,
            nodes,
            Some(idx),
            path.clone(),
            curr.currency_id.clone(),
            true,
            false,
            None,
            curr_child_demand(&curr.currency_id),
            ancestor_items,
            ancestor_sources,
        );
        nodes[idx].children.push(child_idx);
        nodes[idx]
            .child_for_item
            .insert(curr.currency_id.clone(), child_idx);
    }

    // 2. Expand SelfSustain consumable child nodes (cycle-checked against ancestor_items!)
    let is_hunting_node = matches!(
        &nodes[idx].source_kind,
        SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Hunting"
    );
    for cons_item in ss_items {
        // A bird catcher can cost feathers, also the product of this
        // hunt. The activity is the goal. It can use banked feathers or
        // a different supplier before starting. Keep its source on the
        // stack to forbid self-funding, and still track every input of
        // the trap recipe in the ordinary cycle checks.
        let mut setup_items = Vec::new();
        let preparing_trap = is_root
            && matches!(
                req.target,
                ChainTarget::SkillAction(SkillActionTarget::Hunting { .. })
            )
            && nodes[idx]
                .loadout
                .trap
                .as_ref()
                .is_some_and(|t| t.item_id == cons_item);
        let is_hunt_supply = is_hunting_node
            && (nodes[idx]
                .loadout
                .trap
                .as_ref()
                .is_some_and(|t| t.item_id == cons_item)
                || nodes[idx]
                    .loadout
                    .bait
                    .as_ref()
                    .is_some_and(|b| b.item_id == cons_item));
        let child_demand = item_child_demand(&cons_item);
        let prev_hunt_depth = optimizer.hunting.depth;
        if is_hunt_supply {
            let mut child_path_vec = path.clone();
            child_path_vec.push(format!("consumable:{cons_item}"));
            let child_path_key = node_path_key(&child_path_vec);
            let pinned = optimizer.pinned_branch(&cons_item, Some(&child_path_key));
            let effective_anc = if preparing_trap {
                &[][..]
            } else {
                ancestor_items.as_slice()
            };
            optimizer.hunting.depth = if child_demand.is_some() {
                if prev_hunt_depth >= MAX_HUNTING_FINITE_DEPTH && !pinned {
                    MAX_HUNTING_FINITE_DEPTH + 1
                } else {
                    (prev_hunt_depth + 1).min(MAX_HUNTING_FINITE_DEPTH)
                }
            } else {
                let min_next = (prev_hunt_depth + 1).min(MAX_HUNTING_FINITE_DEPTH);
                if !pinned
                    && let Some((quote, quote_depth)) = optimizer
                        .hunting
                        .quotes_by_tier
                        .quote(optimizer.hunting.depth, &cons_item)
                    && memo_compatible(quote, effective_anc, ancestor_sources)
                {
                    quote_depth.max(min_next)
                } else {
                    min_next
                }
            };
        }
        let child_idx = expand_dag_node(
            catalog,
            req,
            optimizer,
            nodes,
            Some(idx),
            path.clone(),
            cons_item.clone(),
            false,
            true,
            None,
            child_demand,
            if preparing_trap {
                &mut setup_items
            } else {
                ancestor_items
            },
            ancestor_sources,
        );
        optimizer.hunting.depth = prev_hunt_depth;
        nodes[idx].children.push(child_idx);
        nodes[idx].child_for_consumable.insert(cons_item, child_idx);
    }
    for cons_curr in ss_currencies {
        let child_idx = expand_dag_node(
            catalog,
            req,
            optimizer,
            nodes,
            Some(idx),
            path.clone(),
            cons_curr.clone(),
            true,
            true,
            None,
            curr_child_demand(&cons_curr),
            ancestor_items,
            ancestor_sources,
        );
        nodes[idx].children.push(child_idx);
        nodes[idx].child_for_consumable.insert(cons_curr, child_idx);
    }

    ancestor_sources.pop();
    ancestor_items.pop();
    idx
}

// ==================== Single-Trial Execution Engine ====================

#[derive(Debug, Clone, Default)]
pub(crate) struct ChainSkillProgress {
    pub(crate) passive: Vec<crate::passive::PassiveTrialOutcome>,
    pub(crate) combat: Vec<crate::combat::CombatCompletion>,
    pub(crate) overgrowth: Option<mi2_data::profile::OvergrowthStacks>,
    pub(crate) events: Vec<crate::skills::BonusUpdate>,
    pub(crate) mastery_increments: BTreeMap<String, u64>,
    pub(crate) hunting_journal_xp: BTreeMap<String, f64>,
    pub(crate) hunting_species: BTreeMap<String, u64>,
    pub(crate) agility_technique_xp: BTreeMap<String, f64>,
    pub(crate) astrology_knowledge: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct NodeTrialSample {
    pub(crate) duration_capped: bool,
    pub(crate) missed_treats: BTreeSet<String>,
    pub qty_demanded: f64,
    pub qty_from_side_drops: f64,
    pub qty_from_bank: f64,
    pub qty_farmed: f64,
    pub qty_produced: f64,
    qty_released: f64,
    pub(crate) input_demands: BTreeMap<usize, u64>,
    pub(crate) replay_ingredients: BTreeMap<String, u64>,
    pub(crate) guaranteed_artisan_products: BTreeMap<String, u64>,
    pub(crate) replay_minimum_inputs: BTreeMap<String, u64>,
    /// Stock that had to be available, but was returned after a preservation roll.
    pub(crate) qty_returned_to_bank: u64,
    pub(crate) replay_currencies_spent: BTreeMap<String, u64>,
    pub(crate) replay_currencies_gained: BTreeMap<String, u64>,
    /// Paid during the Slayer loop, potentially from earlier kills in this node.
    pub(crate) replay_slayer_fees: u64,
    /// Per-currency Slayer extension + reroll fees (used for both SlayerCoins and SlayerMaster activity nodes).
    pub(crate) replay_slayer_fees_by_currency: BTreeMap<String, u64>,
    pub(crate) replay_target_items: Option<u64>,
    pub(crate) replay_sub_actions: u64,
    pub(crate) replay_passive_slots: BTreeSet<String>,
    replay_displaced_slots: Vec<PassiveSlotRef>,
    pub(crate) replay_manual_harvest: bool,
    pub(crate) replay_passive_start_hours: Option<f64>,
    pub(crate) replay_passive_wave: usize,
    pub(crate) replay_passive_consumables: BTreeMap<String, u64>,
    /// Earlier nodes whose side drops or skill effects this node used.
    pub(crate) replay_side_sources: BTreeSet<usize>,
    pub(crate) replay_skill_progress: Option<Box<ChainSkillProgress>>,
    pub active_hours: f64,
    pub passive_wall_hours: f64,
    pub passive_slots_allocated: usize,
    pub actions_completed: f64,
    pub xp_by_skill: BTreeMap<String, f64>,
    pub direct_gp_cost: f64,
    pub banked_gp_cost: f64,
    pub non_self_farmed_consumable_gp_cost: f64,
    pub direct_gp_gained: f64,
    surplus_gp: f64,
    pub byproducts_produced: BTreeMap<String, f64>,
    pub consumables_consumed: BTreeMap<String, f64>,
    /// Exact external `Deplete`-mode debits accrued by a Slayer node (item IDs and PrayerPoints).
    pub(crate) replay_finite_debits: BTreeMap<String, u64>,
    pub consumable_depleted: BTreeSet<String>,
    pub auto_eat_triggers: f64,
    pub food_consumed: f64,
    pub died: bool,
    pub lethal_oneshot_warning: bool,
    pub stat_breakdown: Option<AggregatedStats>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ChainTrialSample {
    displaced: displacement::Displacement,
    pub(crate) elapsed_hours: Option<f64>,
    schedule_unresolved: bool,
    pub node_samples: Vec<NodeTrialSample>,
    pub output_quantity: f64,
    pub active_hours: f64,
    pub passive_wall_hours: f64,
    pub denominator_hours: f64,
    pub output_gp: f64,
    pub byproduct_gp: f64,
    pub direct_gp: f64,
    pub banked_gp: f64,
    pub gp_non_self_farmed_consumables: f64,
    pub raw_farmed_inputs_gp: f64,
    pub raw_sell_net_gp: f64,
    pub xp_by_skill: BTreeMap<String, f64>,
    pub net_surplus_byproducts: BTreeMap<String, f64>,
    pub side_drops_credited: BTreeMap<String, f64>,
    pub auto_eat_triggers: f64,
    pub food_consumed: f64,
    pub died: bool,
    pub lethal_oneshot_warning: bool,
    pub root_direct_inputs_value_gp: f64,
    pub(crate) incomplete: bool,
    pub(crate) aborted_by_budget: bool,
    pub(crate) xp_goal_unmet: bool,
    /// Unpaid input of the next XP probe. Its costs and output are
    /// deliberately absent from the last fully funded batch.
    pub(crate) xp_stock_stop: Option<usize>,
}

#[derive(Clone)]
struct ByproductCredit {
    producer: usize,
    recipient: usize,
    quantity: u64,
}

#[derive(Clone)]
struct DeferredPassiveSurplus {
    parent_idx: usize,
    child_idx: usize,
    actual_remaining: u64,
    required_remaining: u64,
    cap_remaining: u64,
}

/// Shared mutable finite-stock ledger for one trial (upstream-first topological draw, zero double-spend).
#[derive(Clone)]
struct TrialStockLedger {
    /// Private trial profile (O(1) clone via `OwnedPool` `Shared<T>`).
    active: PlayerProfile,
    /// Tracks whether `active` itself (currencies, quests) diverged from `plan.active_working_profile`.
    active_mutated: bool,
    /// Sparse per-item balance overrides drawn/credited during this trial; absent keys fall back
    /// to `active.owned_pool.consumable_quantity(item_id)`.
    stock_overrides: BTreeMap<String, u64>,
    /// Incidental byproducts pooled across the DAG for cross-branch crediting before surplus GP valuation.
    byproduct_pool: BTreeMap<String, Vec<(usize, u64)>>,
    byproduct_credits: Vec<ByproductCredit>,
    last_woodcutting: Option<(usize, bool)>,
    deferred_passive_surplus: Vec<DeferredPassiveSurplus>,
    shop_buys: BTreeMap<String, u64>,
    one_time_rewards_claimed: BTreeSet<String>,
}

impl TrialStockLedger {
    fn from_profile(profile: &PlayerProfile) -> Self {
        Self {
            active: profile.clone(),
            active_mutated: false,
            stock_overrides: BTreeMap::new(),
            byproduct_pool: BTreeMap::new(),
            byproduct_credits: Vec::new(),
            last_woodcutting: None,
            deferred_passive_surplus: Vec::new(),
            shop_buys: BTreeMap::new(),
            one_time_rewards_claimed: BTreeSet::new(),
        }
    }

    // A tree and a bush can be siblings in the supply graph. A boost affects
    // XP and time as well as the final stack count, so replay their actual
    // order when overgrowth is in play. Without an effect the jobs are free
    // to move around other preparation work.
    fn record_overgrowth(
        &mut self,
        index: usize,
        stacks: &mi2_data::profile::OvergrowthStacks,
        sample: &mut NodeTrialSample,
    ) {
        let changed = self.active.woodcutting_overgrowth != *stacks;
        let affected = changed || !stacks.is_empty();
        if let Some((previous, was_affected)) = self.last_woodcutting
            && previous != index
            && (affected || was_affected)
        {
            sample.replay_side_sources.insert(previous);
        }
        self.last_woodcutting = Some((index, affected));
        if changed {
            self.active.woodcutting_overgrowth.clone_from(stacks);
            self.active_mutated = true;
            sample
                .replay_skill_progress
                .get_or_insert_with(Default::default)
                .overgrowth = Some(stacks.clone());
        }
    }

    fn available_item(&self, item_id: &str) -> u64 {
        self.stock_overrides
            .get(item_id)
            .copied()
            .unwrap_or_else(|| self.active.owned_pool.consumable_quantity(item_id))
    }

    fn draw_item(&mut self, item_id: &str, amount: u64) -> u64 {
        let cur = self.available_item(item_id);
        let drawn = cur.min(amount);
        if drawn > 0 {
            let rem = cur - drawn;
            if let Some(entry) = self.stock_overrides.get_mut(item_id) {
                *entry = rem;
            } else {
                self.stock_overrides.insert(item_id.to_owned(), rem);
            }
        }
        drawn
    }

    fn credit_item(&mut self, id: &str, quantity: u64) {
        if quantity == 0 {
            return;
        }
        let next = self.available_item(id).saturating_add(quantity);
        if let Some(entry) = self.stock_overrides.get_mut(id) {
            *entry = next;
        } else {
            self.stock_overrides.insert(id.to_owned(), next);
        }
    }

    fn apply_slayer_task(&mut self, update: Option<&crate::combat::SlayerTaskUpdate>) {
        if let Some(update) = update {
            update.apply(&mut self.active);
            self.active_mutated = true;
        }
    }

    fn apply_bonus_updates(&mut self, events: &[crate::skills::BonusUpdate]) {
        for event in events {
            event.apply(&mut self.active);
            self.active_mutated = true;
        }
    }

    fn active_profile_for_sim(&self) -> std::borrow::Cow<'_, PlayerProfile> {
        if self.stock_overrides.is_empty()
            && self.active.owned_pool.consumable_quantities.is_empty()
        {
            return std::borrow::Cow::Borrowed(&self.active);
        }
        let mut p = self.active.clone();
        unify_owned_pool_stocks(&mut p.owned_pool);
        for (id, &qty) in &self.stock_overrides {
            p.owned_pool.bank_quantities.insert(id.clone(), qty);
        }
        std::borrow::Cow::Owned(p)
    }

    fn available_currency(&self, currency_id: &str) -> u64 {
        self.active.owned_pool.currency(currency_id).max(0) as u64
    }

    fn draw_currency(&mut self, currency_id: &str, amount: u64) -> u64 {
        let wallet = &mut self.active.owned_pool.currencies;
        let key = currency_balance_key(wallet, currency_id);
        let Some(balance) = wallet.get_mut(key) else {
            return 0;
        };
        let drawn = ((*balance).max(0) as u64).min(amount);
        if drawn > 0 {
            *balance -= drawn as i64;
            self.active_mutated = true;
        }
        drawn
    }

    fn credit_currency(&mut self, currency_id: &str, quantity: u64) {
        if quantity == 0 {
            return;
        }
        let wallet = &mut self.active.owned_pool.currencies;
        let key = currency_balance_key(wallet, currency_id);
        let balance = wallet.entry(key.to_owned()).or_default();
        *balance = balance.saturating_add_unsigned(quantity);
        self.active_mutated = true;
    }

    fn complete_quest(&mut self, quest_id: &str) {
        self.active.complete_quest(quest_id);
        self.active_mutated = true;
    }

    fn available_byproducts(&self, plan: &ResolvedDagPlan, node: &ResolvedDagNode) -> u64 {
        self.byproduct_pool
            .get(&node.item_id)
            .into_iter()
            .flatten()
            .filter(|&&(idx, _)| node.can_use_byproduct_of(&plan.nodes[idx]))
            .fold(0u64, |total, &(_, qty)| total.saturating_add(qty))
    }

    fn credit_from_byproducts(
        &mut self,
        plan: &ResolvedDagPlan,
        node: &ResolvedDagNode,
        demand: u64,
    ) -> u64 {
        let Some(lots) = self.byproduct_pool.get_mut(&node.item_id) else {
            return 0;
        };
        let mut remaining = demand;
        for (producer, quantity) in lots.iter_mut() {
            let source = &plan.nodes[*producer];
            if !node.can_use_byproduct_of(source) {
                continue;
            }
            let used = remaining.min(*quantity);
            *quantity -= used;
            remaining -= used;
            self.byproduct_credits.push(ByproductCredit {
                producer: *producer,
                recipient: node.idx,
                quantity: used,
            });
            if remaining == 0 {
                break;
            }
        }
        lots.retain(|&(_, quantity)| quantity > 0);
        demand - remaining
    }

    fn deposit_byproduct(&mut self, producer: usize, item_id: &str, qty: u64) {
        if qty > 0 {
            let lots = self.byproduct_pool.entry(item_id.to_string()).or_default();
            if let Some((last_producer, last_qty)) = lots.last_mut()
                && producer == *last_producer
            {
                *last_qty = last_qty.saturating_add(qty);
            } else {
                lots.push((producer, qty));
            }
        }
    }

    fn release_surplus(&mut self, node: &ResolvedDagNode, sample: &mut NodeTrialSample, qty: u64) {
        sample.qty_released += qty as f64;
        self.deposit_byproduct(node.idx, &node.item_id, qty);
    }

    /// Passive work can have a different setup and slot state. Only the
    /// spendable balances follow active jobs.
    fn passive_profile(&self, base: &PlayerProfile) -> PlayerProfile {
        let mut p = base.clone();
        p.time_weather = self.active.time_weather.clone();
        p.owned_pool.bank_quantities = self.active.owned_pool.bank_quantities.clone();
        p.owned_pool.consumable_quantities = self.active.owned_pool.consumable_quantities.clone();
        p.owned_pool.currencies = self.active.owned_pool.currencies.clone();
        unify_owned_pool_stocks(&mut p.owned_pool);
        for (id, &qty) in &self.stock_overrides {
            p.owned_pool.set_bank_quantity(id, qty);
        }
        p
    }
}

/// Converts a node's loadout so `SelfSustain` consumables behave as `Infinite` during the parent
/// node's simulation (their replenishment time & cost come from their attached child DAG node),
/// while honoring any explicit user `quantity_override` on `Deplete` slots (only defaulting from
/// ledger `avail` when `quantity_override.is_none()`).
fn prepare_sim_loadout(
    catalog: &GameCatalog,
    node: &ResolvedDagNode,
    ledger: &TrialStockLedger,
    previous: Option<&NodeTrialSample>,
) -> SkillLoadout {
    let mut lo = node.loadout.clone();
    // The chain prices ingredients separately, so ingredient enforcement
    // is off during a skill trial. Bare consumable tools still have finite
    // charges, just like tools with an explicit loadout slot.
    if matches!(
        node.source_kind,
        SourceKind::Recipe { .. } | SourceKind::Gathering { .. } | SourceKind::AgilityReward { .. }
    ) {
        for (slot, id) in &lo.toolbelt {
            if !lo.extra_consumables.contains_key(slot)
                && !lo.extra_consumables.values().any(|c| &c.item_id == id)
                && lo.potion.as_ref().is_none_or(|p| &p.item_id != id)
                && catalog
                    .items
                    .get(id)
                    .and_then(|it| it.capabilities.toolbelt.as_ref())
                    .is_some_and(|tb| !tb.consumes_on.is_empty())
            {
                lo.extra_consumables.insert(
                    slot.clone(),
                    ConsumableSlotConfig::new(id, DepletionMode::Deplete),
                );
            }
        }
    }
    for slot in [
        &mut lo.food,
        &mut lo.potion,
        &mut lo.bait,
        &mut lo.trap,
        &mut lo.ammo,
    ]
    .into_iter()
    .flatten()
    .chain(lo.extra_consumables.values_mut())
    {
        match slot.depletion_mode {
            DepletionMode::SelfSustain => {
                slot.depletion_mode = DepletionMode::Infinite;
                slot.quantity_override = None;
            }
            DepletionMode::Deplete => {
                // The ledger already debited real stock. A configured stack
                // also has to survive batch boundaries without refilling.
                slot.quantity_override = Some(match slot.quantity_override {
                    None => ledger.available_item(&slot.item_id),
                    Some(initial) => {
                        let spent =
                            previous.and_then(|s| s.consumables_consumed.get(&slot.item_id));
                        initial.saturating_sub(spent.copied().unwrap_or(0.) as u64)
                    }
                });
            }
            DepletionMode::Infinite => {}
        }
    }
    if lo.rune_depletion_mode == DepletionMode::SelfSustain {
        lo.rune_depletion_mode = DepletionMode::Infinite;
    }
    if lo.prayer_depletion_mode == DepletionMode::SelfSustain {
        lo.prayer_depletion_mode = DepletionMode::Infinite;
    }
    lo
}

fn consumable_qty_override_for_item(loadout: &SkillLoadout, item_id: &str) -> Option<u64> {
    for slot in [
        &loadout.food,
        &loadout.potion,
        &loadout.bait,
        &loadout.trap,
        &loadout.ammo,
    ]
    .into_iter()
    .flatten()
    {
        if slot.enabled && slot.item_id == item_id && slot.quantity_override.is_some() {
            return slot.quantity_override;
        }
    }
    loadout
        .extra_consumables
        .values()
        .find(|c| c.enabled && c.item_id == item_id && c.quantity_override.is_some())
        .and_then(|c| c.quantity_override)
}

fn collect_subtree_items(plan: &ResolvedDagPlan, idx: usize, out: &mut BTreeSet<String>) {
    out.insert(plan.nodes[idx].item_id.clone());
    for &c in &plan.nodes[idx].children {
        collect_subtree_items(plan, c, out);
    }
}

fn collect_subtree_byproducts(plan: &ResolvedDagPlan, idx: usize, out: &mut BTreeSet<String>) {
    out.extend(plan.nodes[idx].potential_byproducts.iter().cloned());
    for &c in &plan.nodes[idx].children {
        collect_subtree_byproducts(plan, c, out);
    }
}

/// Orders child nodes so side-drop producers execute BEFORE side-drop consumers, preserving
/// original ingredient order on ties (upstream-first deterministic topological order).
fn order_children_for_side_drops(plan: &ResolvedDagPlan, children: &[usize]) -> Vec<usize> {
    let k = children.len();
    if k <= 1 {
        return children.to_vec();
    }
    let mut byp: Vec<BTreeSet<String>> = vec![BTreeSet::new(); k];
    let mut dem: Vec<BTreeSet<String>> = vec![BTreeSet::new(); k];
    for (pos, &c_idx) in children.iter().enumerate() {
        // One draw and one funding pass cover all recipes for the same
        // input. Their side-drop dependencies must precede that pass.
        let owner = if plan.nodes[c_idx].selection_reason == SourceSelectionReason::StockSupplement
        {
            children
                .iter()
                .position(|&idx| plan.nodes[idx].item_id == plan.nodes[c_idx].item_id)
                .unwrap_or(pos)
        } else {
            pos
        };
        collect_subtree_byproducts(plan, c_idx, &mut byp[owner]);
        collect_subtree_items(plan, c_idx, &mut dem[owner]);
    }
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); k];
    let mut indeg = vec![0usize; k];
    for i in 0..k {
        for j in 0..k {
            if i == j {
                continue;
            }
            if byp[i].iter().any(|b| dem[j].contains(b)) {
                // If both paths might supply each other, do the direct
                // producer before a nested recipe that may never be used.
                if plan.stock_batch
                    && plan.nodes[children[i]]
                        .potential_byproducts
                        .is_disjoint(&dem[j])
                    && !plan.nodes[children[j]]
                        .potential_byproducts
                        .is_disjoint(&dem[i])
                {
                    continue;
                }
                adj[i].push(j);
                indeg[j] += 1;
            }
        }
    }
    let mut q: VecDeque<usize> = (0..k).filter(|&i| indeg[i] == 0).collect();
    let mut order = Vec::with_capacity(k);
    while let Some(u) = q.pop_front() {
        order.push(children[u]);
        for &v in &adj[u] {
            indeg[v] -= 1;
            if indeg[v] == 0 {
                q.push_back(v);
            }
        }
    }
    // Append any remaining nodes (in case of mutual side-drop tie) in deterministic original order
    for &c_idx in children {
        if !order.contains(&c_idx) {
            order.push(c_idx);
        }
    }
    order
}

fn supports_fixed_duration_leaf(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    node: &ResolvedDagNode,
) -> bool {
    source_kind_to_skill_target(
        catalog,
        &node.source_kind,
        node.fishing_priority_product_id.as_deref(),
        node.artisan_reward_mode_id.as_deref(),
    )
    .is_some()
        || source_kind_to_passive_target(&node.source_kind, Some(&node.item_id)).is_some()
        || source_kind_to_combat_target(catalog, profile, &node.source_kind).is_some()
}

/// Wall-clock start schedule for passive nodes when replaying a chain against a live clock.
#[derive(Clone, Copy, Default)]
pub(crate) struct PassiveStartSchedule<'a> {
    pub(crate) ranching: Option<&'a crate::passive::RanchContinuation>,
    pub(crate) base_hours: f64,
    pub(crate) by_node: Option<&'a BTreeMap<usize, f64>>,
}

impl PassiveStartSchedule<'_> {
    fn node_start(self, node_idx: usize) -> f64 {
        self.by_node
            .and_then(|map| map.get(&node_idx).copied())
            .filter(|t| t.is_finite())
            .map_or(self.base_hours, |t| t.max(self.base_hours))
    }
}

/// Top-level trial dispatcher handling all 7 `CalcMode` variants cleanly.
pub(crate) fn simulate_chain_trial(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    cache: Option<&MicroBracketCache>,
    trial_seed: u64,
    capture_stats: bool,
) -> ChainTrialSample {
    let sanitized_req;
    let req = if req.no_bank_consumables {
        let mut r = req.clone();
        r.profile = sanitize_profile_for_no_bank(catalog, &req.profile);
        r.use_bank_for_submaterials = false;
        sanitized_req = r;
        &sanitized_req
    } else {
        req
    };
    simulate_chain_trial_presanitized(catalog, req, plan, cache, trial_seed, capture_stats)
}

/// Same as [`simulate_chain_trial`], assuming `req.profile` has already been sanitized for
/// `no_bank_consumables` (e.g., once before a multi-trial Rayon loop). Preserves
/// `req.no_bank_consumables` for any downstream checks.
pub(crate) fn simulate_chain_trial_presanitized(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    cache: Option<&MicroBracketCache>,
    trial_seed: u64,
    capture_stats: bool,
) -> ChainTrialSample {
    let mut sample = simulate_chain_trial_at_presanitized(
        catalog,
        req,
        plan,
        cache,
        trial_seed,
        capture_stats,
        PassiveStartSchedule::default(),
        false,
    );
    if sample.aborted_by_budget || sample.passive_wall_hours <= 0. {
        return sample;
    }
    let schedule = req
        .afk_schedule
        .as_ref()
        .unwrap_or(&req.profile.afk_schedule);
    // Changing the start of ordinary continuous work only shifts the
    // finish. Check-ins and already running timers also change its duration.
    let continuous = schedule.is_continuous();
    let phase_matters = |idx: usize, s: &NodeTrialSample| {
        if !continuous {
            return true;
        }
        match &plan.nodes[idx].source_kind {
            SourceKind::Passive { skill_id, .. } if skill_id == "MelvorBase:Ranching" => {
                req.profile.ranching.snapshot.is_some()
            }
            SourceKind::Passive { recipe_id, .. } => s.replay_passive_slots.iter().any(|key| {
                key.strip_prefix("farm_plot:")
                    .and_then(|id| req.profile.farming.plot_assignments.get(id))
                    .is_some_and(|plot| {
                        plot.crop.is_some() && plot.recipe_id.as_ref() == Some(recipe_id)
                    })
            }),
            _ => false,
        }
    };
    if continuous
        && !sample
            .node_samples
            .iter()
            .enumerate()
            .any(|(idx, s)| s.passive_wall_hours > 0. && phase_matters(idx, s))
    {
        return sample;
    }
    // With a repeating schedule, a seed obtained in the first window may
    // start a crop in a completely different window. Replay the same rolls
    // at the actual starts until all dependent jobs agree with the clock.
    let mut seen = Vec::new();
    for _ in 0..(8 + 2 * plan.nodes.len()).min(32) {
        if plan.cancel_token.as_ref().is_some_and(|t| t.is_cancelled()) {
            return sample;
        }
        let mut starts = BTreeMap::new();
        if crate::planner::ledger::elapsed(
            plan,
            &sample.node_samples,
            schedule,
            sample.active_hours,
            sample.passive_wall_hours,
            Some(&mut starts),
        )
        .is_none()
        {
            break;
        }
        if starts.iter().all(|(&idx, &actual)| {
            !phase_matters(idx, &sample.node_samples[idx])
                || sample.node_samples[idx]
                    .replay_passive_start_hours
                    .is_none_or(|sim| (sim - actual).abs() <= 1e-9)
        }) {
            return sample;
        }
        if seen.iter().any(|prev: &BTreeMap<usize, f64>| {
            prev.len() == starts.len()
                && prev
                    .iter()
                    .zip(&starts)
                    .all(|((k1, v1), (k2, v2))| k1 == k2 && (v1 - v2).abs() <= 1e-9)
        }) {
            break;
        }
        seen.push(starts);
        sample = simulate_chain_trial_at_presanitized(
            catalog,
            req,
            plan,
            cache,
            trial_seed,
            capture_stats,
            PassiveStartSchedule {
                base_hours: 0.,
                by_node: seen.last(),
                ranching: None,
            },
            false,
        );
        if sample.aborted_by_budget {
            return sample;
        }
    }
    sample.incomplete = true;
    sample.schedule_unresolved = true;
    sample
}

/// Top-level trial dispatcher anchoring passive nodes to `passive_starts`.
pub(crate) fn simulate_chain_trial_at(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    cache: Option<&MicroBracketCache>,
    trial_seed: u64,
    capture_stats: bool,
    passive_starts: PassiveStartSchedule<'_>,
) -> ChainTrialSample {
    let sanitized_req;
    let req = if req.no_bank_consumables {
        let mut r = req.clone();
        r.profile = sanitize_profile_for_no_bank(catalog, &req.profile);
        r.use_bank_for_submaterials = false;
        sanitized_req = r;
        &sanitized_req
    } else {
        req
    };
    simulate_chain_trial_at_presanitized(
        catalog,
        req,
        plan,
        cache,
        trial_seed,
        capture_stats,
        passive_starts,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
fn simulate_chain_trial_at_presanitized(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    cache: Option<&MicroBracketCache>,
    trial_seed: u64,
    capture_stats: bool,
    passive_starts: PassiveStartSchedule<'_>,
    eval_mastery_hints: bool,
) -> ChainTrialSample {
    let root = &plan.nodes[plan.root_idx];
    if !req.preview_locked && !root.requirement_status.is_unlocked() {
        let mut sample = run_target_qty_trial(
            catalog,
            req,
            plan,
            0,
            cache,
            trial_seed,
            capture_stats,
            passive_starts,
            eval_mastery_hints,
        );
        sample.incomplete = true;
        return sample;
    }
    match &req.mode {
        CalcMode::SteadyState => {
            if let Some(budget) = plan.hunt_sample {
                return stock::funded_hunt(catalog, budget, plan, |trial_plan, units| {
                    run_target_qty_trial(
                        catalog,
                        req,
                        trial_plan,
                        units,
                        cache,
                        trial_seed,
                        capture_stats,
                        passive_starts,
                        eval_mastery_hints,
                    )
                });
            }
            let root = &plan.nodes[plan.root_idx];
            let is_passive_root =
                source_kind_to_passive_target(&root.source_kind, Some(&root.item_id)).is_some();
            if root.children.is_empty()
                && !is_passive_root
                && supports_fixed_duration_leaf(catalog, &plan.active_working_profile, root)
            {
                // Active leaf root: simulate directly for `steady_state_hours`!
                run_fixed_duration_leaf_trial(
                    catalog,
                    req,
                    plan,
                    sanitized_steady_state_hours(req.steady_state_hours),
                    cache,
                    trial_seed,
                    capture_stats,
                    passive_starts,
                    eval_mastery_hints,
                )
            } else {
                run_target_qty_trial(
                    catalog,
                    req,
                    plan,
                    plan.est_steady_root_qty.max(1),
                    cache,
                    trial_seed,
                    capture_stats,
                    passive_starts,
                    eval_mastery_hints,
                )
            }
        }
        CalcMode::TargetQuantity(_) if plan.stock_batch => {
            displacement::replay(req, plan, |working| {
                run_stock_trial(
                    catalog,
                    req,
                    working,
                    cache,
                    trial_seed,
                    capture_stats,
                    passive_starts,
                    eval_mastery_hints,
                )
            })
        }
        CalcMode::TargetQuantity(qty) => run_target_qty_trial(
            catalog,
            req,
            plan,
            *qty,
            cache,
            trial_seed,
            capture_stats,
            passive_starts,
            eval_mastery_hints,
        ),
        CalcMode::TargetLevel {
            skill_id,
            target_level,
        } => {
            let raw_sid = skill_id
                .as_deref()
                .or(plan.target_skill_id.as_deref())
                .unwrap_or_default();
            let resolved_sid = if raw_sid == "MelvorBase:Combat" {
                resolve_combat_primary_skill(catalog, &plan.nodes[plan.root_idx].loadout)
            } else {
                raw_sid.to_string()
            };
            let cur_xp = req
                .profile
                .skills
                .get(&resolved_sid)
                .map_or(0.0, |p| p.xp.max(standard_xp_for_level(p.level.max(1))));
            let xp_needed = if cur_xp.is_finite() {
                (standard_xp_for_level(*target_level) - cur_xp).max(0.0)
            } else {
                0.0
            };
            run_target_xp_trial(
                catalog,
                req,
                plan,
                &resolved_sid,
                xp_needed,
                cache,
                trial_seed,
                capture_stats,
                passive_starts,
                eval_mastery_hints,
            )
        }
        CalcMode::TargetXp { skill_id, xp_gain } => {
            let sid = skill_id
                .as_deref()
                .or(plan.target_skill_id.as_deref())
                .unwrap_or_default();
            let xp_needed = if xp_gain.is_finite() {
                xp_gain.max(0.0)
            } else {
                *xp_gain
            };
            run_target_xp_trial(
                catalog,
                req,
                plan,
                sid,
                xp_needed,
                cache,
                trial_seed,
                capture_stats,
                passive_starts,
                eval_mastery_hints,
            )
        }
        CalcMode::TargetDuration(hours) => {
            let target_hours = if hours.is_finite() {
                hours.max(0.0)
            } else {
                *hours
            };
            run_target_duration_trial(
                catalog,
                req,
                plan,
                target_hours,
                cache,
                trial_seed,
                capture_stats,
                passive_starts,
                eval_mastery_hints,
            )
        }
        CalcMode::MaxFromStock => displacement::replay(req, plan, |working| {
            run_stock_trial(
                catalog,
                req,
                working,
                cache,
                trial_seed,
                capture_stats,
                passive_starts,
                eval_mastery_hints,
            )
        }),
        CalcMode::AfkSchedule => {
            let cycle_h = req.effective_afk_schedule().cycle_hours();
            let h = if cycle_h > 0.0 { cycle_h } else { 24.0 };
            run_target_duration_trial(
                catalog,
                req,
                plan,
                h,
                cache,
                trial_seed,
                capture_stats,
                passive_starts,
                eval_mastery_hints,
            )
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_fixed_duration_leaf_trial(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    hours: f64,
    cache: Option<&MicroBracketCache>,
    trial_seed: u64,
    capture_stats: bool,
    passive_starts: PassiveStartSchedule<'_>,
    eval_mastery_hints: bool,
) -> ChainTrialSample {
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(trial_seed);
    let mut ledger = TrialStockLedger::from_profile(&plan.active_working_profile);
    let mut samples = vec![NodeTrialSample::default(); plan.nodes.len()];
    let root = &plan.nodes[plan.root_idx];
    let prog = req.effective_progression_mode();

    let mut passive_makespan = 0.0_f64;
    execute_leaf_duration_node(
        catalog,
        req,
        plan,
        root.idx,
        hours,
        prog,
        &mut ledger,
        &mut samples,
        &mut passive_makespan,
        cache,
        &mut rng,
        capture_stats,
        passive_starts,
        eval_mastery_hints,
    );

    finalize_trial_sample(catalog, req, plan, samples, &ledger, passive_makespan)
}

#[allow(clippy::too_many_arguments)]
fn execute_leaf_duration_node(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    node_idx: usize,
    hours: f64,
    prog: ProgressionMode,
    ledger: &mut TrialStockLedger,
    samples: &mut [NodeTrialSample],
    passive_makespan: &mut f64,
    cache: Option<&MicroBracketCache>,
    rng: &mut Xoshiro256PlusPlus,
    capture_stats: bool,
    passive_starts: PassiveStartSchedule<'_>,
    eval_mastery_hints: bool,
) {
    let node = &plan.nodes[node_idx];
    let sim_loadout = prepare_sim_loadout(catalog, node, ledger, Some(&samples[node_idx]));

    if let Some(st) = source_kind_to_skill_target(
        catalog,
        &node.source_kind,
        node.fishing_priority_product_id.as_deref(),
        node.artisan_reward_mode_id.as_deref(),
    ) {
        let cfg = SkillSimConfig {
            cancel_token: plan.cancel_token.clone(),
            stop_condition: StopCondition::DurationHours(hours),
            progression_mode: prog,
            max_duration_hours: hours.max(1.0) + 1.0,
            enforce_ingredient_stock: false,
            stop_on_death: true,
            time_weather: req.time_weather.clone(),
            ignore_unlock_requirements: req.preview_locked,
            evaluate_mastery_hints: eval_mastery_hints,
            collect_stat_provenance: capture_stats,
            ..SkillSimConfig::default()
        };
        let res = run_cached_skill_trial(
            catalog,
            plan,
            node_idx,
            ledger,
            &sim_loadout,
            &st,
            &cfg,
            rng,
        );
        record_skill_outcome(
            catalog,
            node,
            &res,
            ledger,
            &mut samples[node_idx],
            capture_stats,
        );
    } else if let Some(pt) = source_kind_to_passive_target(&node.source_kind, Some(&node.item_id)) {
        let passive_profile = ledger.passive_profile(&req.profile);
        let mut demand = PassiveDemand {
            demand_id: node.node_path_key.clone(),
            target: pt,
            target_quantity: 0,
            duration_hours_cap: Some(hours),
            ..PassiveDemand::farming("", 0)
        };
        if let Some(ov) = &node.override_cfg {
            demand.slot_override = ov.passive_slots;
            demand.compost_override = ov.compost_override.clone();
            demand.water_override = ov.water_override;
            demand.automated_override = ov.automated_override;
        }
        treats::configure(
            &mut demand,
            node.override_cfg.as_ref(),
            should_use_bank_first(req, false, None, false, false),
        );
        demand.loadout_override = Some(sim_loadout);
        let schedule = req.effective_afk_schedule();
        let mut pplan = partition_supply_slots(
            catalog,
            &passive_profile,
            &[demand],
            &schedule,
            req.displace_global_buffs,
            false,
        );
        if let Some(pens) = passive_starts.ranching {
            pplan.ranching = pens.clone();
        }
        let res = crate::passive::simulate_passive_trial_at(
            catalog,
            &passive_profile,
            &pplan,
            rng,
            passive_starts.node_start(node_idx),
        );
        *passive_makespan = passive_makespan.max(res.passive_wall_hours);
        let slots_len = pplan
            .allocations
            .first()
            .map_or(0, |a| a.assigned_slots.len());
        if let Some(allocation) = pplan.allocations.first() {
            record_replay_passive_slots(&mut samples[node_idx], allocation);
        }
        let alloc_infos = vec![(node_idx, 0u64, node.node_path_key.clone(), slots_len)];
        apply_passive_batch_outcome(
            catalog,
            req,
            plan,
            &alloc_infos,
            &res,
            true,
            prog,
            ledger,
            samples,
            None,
            cache,
            rng,
            capture_stats,
            eval_mastery_hints,
        );
    } else if let Some(ct) =
        source_kind_to_combat_target(catalog, &ledger.active, &node.source_kind)
    {
        let cfg = CombatSimConfig {
            fresh_slayer_tasks: matches!(req.mode, CalcMode::SteadyState),
            observe_all_combat_guilds: plan.observe_mastery,
            cancel_token: plan.cancel_token.clone(),
            progression_mode: prog,
            stop_on_death: true,
            max_duration_hours: hours.max(1.0) + 1.0,
            time_weather: req.time_weather.clone(),
            ignore_unlock_requirements: req.preview_locked,
            collect_stat_provenance: capture_stats,
            ..CombatSimConfig::default()
        };
        let res = simulate_combat_trial_with_config(
            catalog,
            &ledger.active_profile_for_sim(),
            &sim_loadout,
            &ct,
            CombatStopCondition::DurationHours(hours),
            cache,
            &cfg,
            rng,
        )
        .into_inventory();
        record_combat_outcome(
            catalog,
            node,
            &res,
            ledger,
            &mut samples[node_idx],
            capture_stats,
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn run_target_qty_trial(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    root_qty: u64,
    cache: Option<&MicroBracketCache>,
    trial_seed: u64,
    capture_stats: bool,
    passive_starts: PassiveStartSchedule<'_>,
    eval_mastery_hints: bool,
) -> ChainTrialSample {
    // Resolve each quantity independently, including XP and duration search probes.
    displacement::replay(req, plan, |working| {
        run_quantity_once(
            catalog,
            req,
            working,
            root_qty,
            cache,
            trial_seed,
            capture_stats,
            passive_starts,
            eval_mastery_hints,
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn run_quantity_once(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    root_qty: u64,
    cache: Option<&MicroBracketCache>,
    trial_seed: u64,
    capture_stats: bool,
    passive_starts: PassiveStartSchedule<'_>,
    eval_mastery_hints: bool,
) -> ChainTrialSample {
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(trial_seed);
    let mut ledger = TrialStockLedger::from_profile(&plan.active_working_profile);
    let mut samples = vec![NodeTrialSample::default(); plan.nodes.len()];
    let mut pending_passive: Vec<(usize, u64)> = Vec::new();
    let prog = req.effective_progression_mode();

    execute_dag_node_demand(
        catalog,
        req,
        plan,
        plan.root_idx,
        root_qty,
        prog,
        &mut ledger,
        &mut samples,
        &mut pending_passive,
        cache,
        &mut rng,
        capture_stats,
        eval_mastery_hints,
    );

    // Resolve all accumulated passive demands concurrently in ONE unified slot partition!
    let (passive_makespan, passive_aborted_by_budget) = resolve_pending_passive_nodes(
        catalog,
        req,
        plan,
        &mut pending_passive,
        prog,
        &mut ledger,
        &mut samples,
        cache,
        &mut rng,
        capture_stats,
        passive_starts,
        eval_mastery_hints,
    );
    let unfunded = discard_unfunded_production(&mut samples, &mut ledger);
    let root = &plan.nodes[plan.root_idx];
    let thieving_by_duration = !root.is_currency
        && matches!(req.mode, CalcMode::SteadyState)
        && matches!(
            source_kind_to_skill_target(
                catalog,
                &root.source_kind,
                root.fishing_priority_product_id.as_deref(),
                root.artisan_reward_mode_id.as_deref(),
            ),
            Some(SkillActionTarget::Thieving { .. })
        );
    if plan.hunt_sample.is_some_and(|b| b.by_traps) || thieving_by_duration {
        // This steady-state sample spends a trap or duration budget, not a fixed output target.
        samples[plan.root_idx].qty_demanded = samples[plan.root_idx].qty_produced;
    }

    let mut result = finalize_trial_sample(catalog, req, plan, samples, &ledger, passive_makespan);
    let root_sample = &result.node_samples[plan.root_idx];
    let completed = if use_actions_for_skill_goal(req, root) {
        root_sample.actions_completed
    } else {
        root_sample.qty_produced
    };
    let paid = if plan.hunt_sample.is_some_and(|b| b.by_traps) {
        // A failed catch still spends a trap. A shortened pilot or a time
        // limit, however, cannot certify an order for more placements.
        root.loadout
            .trap
            .as_ref()
            .and_then(|t| root_sample.consumables_consumed.get(&t.item_id))
            .copied()
            .unwrap_or(0.)
    } else {
        completed
    };
    result.aborted_by_budget = passive_aborted_by_budget;
    result.incomplete |=
        passive_aborted_by_budget || unfunded || (!thieving_by_duration && paid < root_qty as f64);
    result
}

fn bundle_outputs<'a>(
    items: &'a [ItemQty],
    currencies: &'a [CurrencyQty],
) -> impl Iterator<Item = (&'a String, u64)> {
    items
        .iter()
        .map(|item| (&item.item_id, item.quantity))
        .chain(
            currencies
                .iter()
                .map(|currency| (&currency.currency_id, currency.quantity)),
        )
        .filter(|(_, quantity)| *quantity > 0)
        .map(|(id, quantity)| (id, quantity as u64))
}

pub(crate) fn shop_purchase_yield(purchase: &mi2_data::ShopPurchase, item_id: &str) -> u64 {
    bundle_outputs(&purchase.provides.items, &purchase.provides.currencies)
        .filter(|(id, _)| id.as_str() == item_id)
        .fold(0, |total, (_, quantity)| total.saturating_add(quantity))
}

pub(crate) fn remaining_shop_purchases(
    purchase: &mi2_data::ShopPurchase,
    profile: &PlayerProfile,
    already_bought_in_trial: u64,
) -> u64 {
    if purchase.default_buy_limit <= 0 {
        return u64::MAX;
    }
    let previously_bought = profile
        .shop_purchases
        .get(&purchase.id)
        .copied()
        .unwrap_or(0);
    (purchase.default_buy_limit as u64)
        .saturating_sub(u64::from(previously_bought))
        .saturating_sub(already_bought_in_trial)
}

/// Records all outputs from a purchase or reward once, so sibling nodes can
/// use the rest of the bundle without buying or claiming it again.
fn record_acquisition_bundle(
    node: &ResolvedDagNode,
    sample: &mut NodeTrialSample,
    ledger: &mut TrialStockLedger,
    remaining: u64,
    count: u64,
    items: &[ItemQty],
    currencies: &[CurrencyQty],
) {
    let mut primary = 0u64;
    for (id, quantity) in bundle_outputs(items, currencies) {
        let quantity = count.saturating_mul(quantity);
        if id == &node.item_id {
            primary = primary.saturating_add(quantity);
        } else {
            ledger.deposit_byproduct(node.idx, id, quantity);
            if items.iter().any(|item| &item.item_id == id) {
                *sample.byproducts_produced.entry(id.clone()).or_default() += quantity as f64;
            }
        }
    }
    for currency in currencies {
        let quantity = count.saturating_mul(currency.quantity.max(0) as u64);
        if quantity > 0 {
            if is_gp_currency(&currency.currency_id) {
                sample.direct_gp_gained += quantity as f64;
            }
            *sample
                .replay_currencies_gained
                .entry(currency.currency_id.clone())
                .or_default() += quantity;
        }
    }

    sample.qty_produced += primary as f64;
    if node.parent_idx.is_some() && primary > remaining {
        ledger.release_surplus(node, sample, primary - remaining);
    }
}

fn use_actions_for_skill_goal(req: &ChainRequest, node: &ResolvedDagNode) -> bool {
    node.parent_idx.is_none()
        && matches!(req.target, ChainTarget::SkillAction(_))
        && matches!(
            req.mode,
            CalcMode::TargetLevel { .. }
                | CalcMode::TargetXp { .. }
                | CalcMode::TargetDuration(_)
                | CalcMode::AfkSchedule
        )
}

#[allow(clippy::too_many_arguments)]
fn execute_dag_node_demand(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    node_idx: usize,
    demanded: u64,
    prog: ProgressionMode,
    ledger: &mut TrialStockLedger,
    samples: &mut [NodeTrialSample],
    pending_passive: &mut Vec<(usize, u64)>,
    cache: Option<&MicroBracketCache>,
    rng: &mut Xoshiro256PlusPlus,
    capture_stats: bool,
    eval_mastery_hints: bool,
) {
    let node = &plan.nodes[node_idx];
    samples[node_idx].qty_demanded += demanded as f64;
    if demanded == 0 || plan.cancel_token.as_ref().is_some_and(|t| t.is_cancelled()) {
        return;
    }

    let mut remaining = demanded;

    // 1. Side-drop credit FIRST for non-root nodes. Bundle sources can also supply currency.
    if node
        .parent_idx
        .is_some_and(|i| !matches!(plan.nodes[i].source_kind, SourceKind::SellItem { .. }))
    {
        let credited = ledger.credit_from_byproducts(plan, node, remaining);
        if credited > 0 {
            samples[node_idx].qty_from_side_drops += credited as f64;
            samples[node_idx].qty_produced += credited as f64;
            remaining -= credited;
        }
    }
    if remaining == 0 {
        return;
    }

    // 2. Draw real bank stock, including stock-only nodes and funded currencies.
    let bank_only = matches!(node.source_kind, SourceKind::UseBankStock);
    if node.use_bank_first {
        if node.is_currency && (bank_only || req.routes_currency(&node.item_id)) {
            let drawn = ledger.draw_currency(&node.item_id, remaining);
            if drawn > 0 {
                samples[node_idx].qty_from_bank += drawn as f64;
                samples[node_idx].qty_produced += drawn as f64;
                if node.parent_idx.is_none() && is_gp_currency(&node.item_id) {
                    samples[node_idx].banked_gp_cost += drawn as f64;
                }
                remaining -= drawn;
            }
        } else if !node.is_currency {
            let drawn = ledger.draw_item(&node.item_id, remaining);
            if drawn > 0 {
                samples[node_idx].qty_from_bank += drawn as f64;
                samples[node_idx].qty_produced += drawn as f64;
                samples[node_idx].banked_gp_cost +=
                    drawn as f64 * item_opportunity_value_gp(catalog, &node.item_id);
                remaining -= drawn;
            }
        }
    }
    if remaining == 0 || bank_only {
        return;
    }

    // 3. Defer passive Farming/Ranching/GrainMill nodes to the unified concurrent slot partitioner
    if source_kind_to_passive_target(&node.source_kind, Some(&node.item_id)).is_some() {
        pending_passive.push((node_idx, remaining));
        return;
    }

    // 3b. Guard against 0%-chance conditional bonus sources (e.g. Mining bar_item with 0% BarItemChance)
    if !node.can_produce_target {
        return;
    }

    // Cap the supply before estimating child demand for a limited purchase.
    if let SourceKind::ShopPurchase { purchase_id } = &node.source_kind
        && let Some(purchase) = catalog.shop_purchases.get(purchase_id)
    {
        let available = remaining_shop_purchases(
            purchase,
            &plan.active_working_profile,
            ledger.shop_buys.get(purchase_id).copied().unwrap_or(0),
        );
        remaining =
            remaining.min(available.saturating_mul(shop_purchase_yield(purchase, &node.item_id)));
        if remaining == 0 {
            return;
        }
    }

    // 4. If parent shares finite stock with a descendant, execute ingredient children FIRST in
    //    upstream-first order using yield- & preservation-adjusted expected demand, while tracking
    //    pre-executed quantities so Step 6 still runs SelfSustain/currency children and any delta!
    let mut pre_executed_qty: BTreeMap<usize, u64> = BTreeMap::new();
    if node.shares_finite_stock_with_descendant && !node.children.is_empty() {
        let costs = source_direct_costs(catalog, &node.source_kind);
        let (yield_per_action, preservation, pct_ing_cost) = expected_yield_and_preservation(
            catalog,
            &plan.active_working_profile,
            &node.loadout,
            &node.source_kind,
            &node.item_id,
        );
        let est_actions = (remaining as f64 / yield_per_action.max(1e-6))
            .ceil()
            .max(1.0);
        let net_ing_mult = (1.0 - preservation).clamp(0.0, 1.0);
        for &child_idx in plan.suppliers(node_idx) {
            let child = &plan.nodes[child_idx];
            if child.is_self_sustain_consumable {
                continue;
            }
            let base_per_action = if child.is_currency {
                costs
                    .currencies
                    .iter()
                    .filter(|c| c.currency_id == child.item_id)
                    .map(|c| c.quantity.max(0) as u64)
                    .sum::<u64>()
            } else {
                costs
                    .items
                    .iter()
                    .filter(|i| i.item_id == child.item_id)
                    .map(|i| i.quantity.max(0) as u64)
                    .sum::<u64>()
            };
            if base_per_action > 0 {
                let mod_per_action = ((base_per_action as f64) * (1.0 + pct_ing_cost))
                    .trunc()
                    .max(1.0);
                let est_child_qty = ((est_actions * mod_per_action) * net_ing_mult)
                    .ceil()
                    .max(1.0) as u64;
                pre_executed_qty.insert(child_idx, est_child_qty);
                execute_dag_node_demand(
                    catalog,
                    req,
                    plan,
                    child_idx,
                    est_child_qty,
                    prog,
                    ledger,
                    samples,
                    pending_passive,
                    cache,
                    rng,
                    capture_stats,
                    eval_mastery_hints,
                );
            }
        }
    }

    // 5. Execute this node's production source for `remaining` units!
    let mut item_child_demands: BTreeMap<String, u64> = BTreeMap::new();
    let mut cons_child_demands: BTreeMap<String, u64> = BTreeMap::new();
    let mut required_on_preserve = BTreeMap::new();
    let mut slayer_fought_enemies: BTreeSet<String> = BTreeSet::new();
    samples[node_idx].qty_farmed += remaining as f64;

    match &node.source_kind {
        SourceKind::ShopPurchase { purchase_id } => {
            if let Some(sp) = catalog.shop_purchases.get(purchase_id) {
                let per_buy = shop_purchase_yield(sp, &node.item_id);
                let buys = remaining.div_ceil(per_buy);
                if sp.default_buy_limit > 0 {
                    *ledger.shop_buys.entry(purchase_id.clone()).or_default() += buys;
                }
                samples[node_idx].actions_completed += buys as f64;
                record_acquisition_bundle(
                    node,
                    &mut samples[node_idx],
                    ledger,
                    remaining,
                    buys,
                    &sp.provides.items,
                    &sp.provides.currencies,
                );
                for c in &sp.costs.currencies {
                    let tot = buys.saturating_mul(c.quantity.max(0) as u64);
                    *samples[node_idx]
                        .replay_currencies_spent
                        .entry(c.currency_id.clone())
                        .or_default() += tot;
                    if is_gp_currency(&c.currency_id) {
                        samples[node_idx].direct_gp_cost += tot as f64;
                    }
                    if req.routes_currency(&c.currency_id) {
                        *item_child_demands.entry(c.currency_id.clone()).or_insert(0) += tot;
                    }
                }
                for it in &sp.costs.items {
                    let tot = buys.saturating_mul(it.quantity.max(0) as u64);
                    *item_child_demands.entry(it.item_id.clone()).or_insert(0) += tot;
                }
            }
        }
        SourceKind::Recipe {
            skill_id,
            recipe_id,
        } if skill_id == "MelvorBase:ItemUpgrade" => {
            if let Some(up) = catalog.item_upgrades.get(recipe_id) {
                let per = up.quantity_per_upgrade.max(1) as u64;
                let ops = remaining.div_ceil(per);
                let total_produced = ops.saturating_mul(per);
                samples[node_idx].actions_completed += ops as f64;
                samples[node_idx].qty_produced += total_produced as f64;
                if node.parent_idx.is_some() && !node.is_currency && total_produced > remaining {
                    ledger.release_surplus(
                        node,
                        &mut samples[node_idx],
                        total_produced - remaining,
                    );
                }
                for c in &up.costs.currencies {
                    let tot = ops.saturating_mul(c.quantity.max(0) as u64);
                    *samples[node_idx]
                        .replay_currencies_spent
                        .entry(c.currency_id.clone())
                        .or_default() += tot;
                    if is_gp_currency(&c.currency_id) {
                        samples[node_idx].direct_gp_cost += tot as f64;
                    }
                    if req.routes_currency(&c.currency_id) {
                        *item_child_demands.entry(c.currency_id.clone()).or_insert(0) += tot;
                    }
                }
                for it in &up.costs.items {
                    let tot = ops.saturating_mul(it.quantity.max(0) as u64);
                    *item_child_demands.entry(it.item_id.clone()).or_insert(0) += tot;
                }
            }
        }
        SourceKind::Openable { container_item_id } => {
            if let Some(it) = catalog.items.get(container_item_id)
                && let Some(op) = &it.capabilities.openable
            {
                // A frozen order can ask for millions of drops from an
                // unavailable container. Roll at most the packs this branch
                // can actually draw. Keep renewable sources, paid replays
                // and stock-window estimates on their normal paths.
                let available = node
                    .child_for_item
                    .get(container_item_id)
                    .filter(|&idx| !pre_executed_qty.contains_key(idx))
                    .map(|&idx| &plan.nodes[idx])
                    .filter(|child| {
                        plan.order_probe.is_some_and(|p| !p.check_survival)
                            && !plan.observe_mastery
                            && matches!(child.source_kind, SourceKind::UseBankStock)
                    })
                    .map_or(u64::MAX, |child| {
                        let bank = if child.use_bank_first {
                            ledger.available_item(container_item_id)
                        } else {
                            0
                        };
                        bank.saturating_add(ledger.available_byproducts(plan, child))
                    });
                let estimate = if available == u64::MAX
                    && plan.order_probe.is_some_and(|p| !p.check_survival)
                    && !plan.observe_mastery
                {
                    openables::project_large(op, &node.item_id, remaining)
                } else {
                    None
                };
                let Some(batch) = estimate.or_else(|| {
                    openables::roll(
                        op,
                        &node.item_id,
                        Some(remaining),
                        available,
                        plan.cancel_token.as_ref(),
                        rng,
                    )
                }) else {
                    return;
                };
                batch.credit(node_idx, &mut samples[node_idx], ledger);
                // All outputs of a root order already count as finished
                // goods. Only a supplier can release its excess to the pool.
                if node.parent_idx.is_some() && batch.made > remaining {
                    ledger.release_surplus(node, &mut samples[node_idx], batch.made - remaining);
                }
                *item_child_demands
                    .entry(container_item_id.clone())
                    .or_insert(0) += batch.opened;
            }
        }
        SourceKind::SellItem { item_id: sold, .. } => {
            let price = sales::price(catalog, sold);
            if price == 0 || plan.active_working_profile.locked_bank_items.contains(sold) {
                return;
            }
            let units = remaining.div_ceil(price);
            let proceeds = units.saturating_mul(price).min(i64::MAX as u64);
            samples[node_idx].actions_completed += units as f64;
            samples[node_idx].qty_produced += proceeds as f64;
            // As for GP drops, include the full receipt, including change.
            // A GP target already values this as output at aggregation.
            samples[node_idx].direct_gp_gained += proceeds as f64;
            if node.parent_idx.is_some() && proceeds > remaining {
                ledger.release_surplus(node, &mut samples[node_idx], proceeds - remaining);
            }
            *item_child_demands.entry(sold.clone()).or_insert(0) += units;
        }
        SourceKind::BuryItem { item_id: bone_id } => {
            let gain =
                bury_reward_per_item(catalog, &ledger.active_profile_for_sim(), bone_id).max(1);
            let bones = remaining.div_ceil(gain);
            let produced = bones.saturating_mul(gain);
            samples[node_idx].actions_completed += bones as f64;
            samples[node_idx].qty_produced += produced as f64;
            if node.parent_idx.is_some() && produced > remaining {
                ledger.release_surplus(node, &mut samples[node_idx], produced - remaining);
            }
            *item_child_demands.entry(bone_id.clone()).or_insert(0) += bones;
        }
        SourceKind::QuestReward { quest_id } => {
            if let Some(quest) = catalog.quests.get(quest_id)
                && !ledger.active.has_completed_quest(quest_id)
                && (ledger.active.claimable_quests.contains(quest_id) || req.preview_locked)
                && ledger
                    .one_time_rewards_claimed
                    .insert(node.source_id.clone())
            {
                ledger.complete_quest(quest_id);
                samples[node_idx].actions_completed += 1.;
                record_acquisition_bundle(
                    node,
                    &mut samples[node_idx],
                    ledger,
                    remaining,
                    1,
                    &quest.rewards.items,
                    &quest.rewards.currencies,
                );
            }
        }
        SourceKind::MasteryGuildReward { bonus_id, .. } => {
            if let Some(bonus) = catalog.mastery_guild_bonuses.get(bonus_id)
                && (node.requirement_status.is_unlocked() || req.preview_locked)
                && !plan
                    .active_working_profile
                    .mastery_guild_bonuses
                    .contains(bonus_id)
                && ledger
                    .one_time_rewards_claimed
                    .insert(node.source_id.clone())
            {
                record_acquisition_bundle(
                    node,
                    &mut samples[node_idx],
                    ledger,
                    remaining,
                    1,
                    &bonus.rewards.items,
                    &bonus.rewards.currencies,
                );
            }
        }
        _ => {
            let loadout_for_batch = |ledger: &TrialStockLedger, previous: &NodeTrialSample| {
                let mut kit = prepare_sim_loadout(catalog, node, ledger, Some(previous));
                access::apply_self_sustain_min_qty(
                    catalog,
                    &plan.active_working_profile,
                    &node.loadout,
                    &mut kit,
                    &node.source_kind,
                );
                kit
            };
            let mut sim_loadout = loadout_for_batch(ledger, &samples[node_idx]);
            let by_traps =
                plan.hunt_sample.is_some_and(|b| b.by_traps) && node_idx == plan.root_idx;
            let max_sim_duration_hours = match req.mode {
                CalcMode::TargetQuantity(_)
                | CalcMode::TargetLevel { .. }
                | CalcMode::TargetXp { .. } => req.max_duration_hours_override.unwrap_or(10_000.0),
                _ => RATE_TRIAL_HOURS,
            };

            if let Some(st) = source_kind_to_skill_target(
                catalog,
                &node.source_kind,
                node.fishing_priority_product_id.as_deref(),
                node.artisan_reward_mode_id.as_deref(),
            ) {
                let is_activity_root = node.counts_skill_actions(catalog);
                let mut record_skill_batch =
                    |res: &crate::skills::SkillTrialOutcome,
                     batch_remaining: u64,
                     cap_stats: bool,
                     ledger: &mut TrialStockLedger,
                     sample: &mut NodeTrialSample,
                     item_child_demands: &mut BTreeMap<String, u64>,
                     cons_child_demands: &mut BTreeMap<String, u64>| {
                        // Currency targets can run multiple batches. An earlier
                        // payment still counts against the next batch's reserve.
                        for (peaks, spent) in [
                            (&res.preserved_cost_peaks, &*item_child_demands),
                            (&res.preserved_consumable_peaks, &*cons_child_demands),
                        ] {
                            for (id, peak) in peaks {
                                let needed =
                                    spent.get(id).copied().unwrap_or(0).saturating_add(*peak);
                                required_on_preserve
                                    .entry(id.clone())
                                    .and_modify(|v: &mut u64| *v = (*v).max(needed))
                                    .or_insert(needed);
                            }
                        }
                        if res.food_required > 0
                            && let Some(f) = node.loadout.food.as_ref().filter(|f| f.enabled)
                            && node.self_sustain_items.contains(&f.item_id)
                        {
                            let needed = cons_child_demands
                                .get(&f.item_id)
                                .copied()
                                .unwrap_or(0)
                                .saturating_add(res.food_required);
                            required_on_preserve
                                .entry(f.item_id.clone())
                                .and_modify(|v: &mut u64| *v = (*v).max(needed))
                                .or_insert(needed);
                        }
                        record_skill_outcome(catalog, node, res, ledger, sample, cap_stats);
                        let produced = res.total_produced(&node.item_id);
                        if node.parent_idx.is_some()
                            && !node.is_currency
                            && produced > batch_remaining
                        {
                            ledger.release_surplus(node, sample, produced - batch_remaining);
                        }
                        for (iid, &q) in &res.ingredients_consumed {
                            *item_child_demands.entry(iid.clone()).or_insert(0) += q;
                        }
                        for (cid, &q) in &res.currency_spent {
                            if req.routes_currency(cid) {
                                *item_child_demands.entry(cid.clone()).or_insert(0) += q;
                            }
                        }
                        for (cid, &q) in &res.consumables_consumed {
                            if node.self_sustain_items.contains(cid) {
                                *cons_child_demands.entry(cid.clone()).or_insert(0) += q;
                            }
                        }
                        if res.food_consumed > 0
                            && let Some(f) = &node.loadout.food
                            && node.self_sustain_items.contains(&f.item_id)
                            && !res.consumables_consumed.contains_key(&f.item_id)
                        {
                            *cons_child_demands.entry(f.item_id.clone()).or_insert(0) +=
                                res.food_consumed;
                        }
                        if res.sub_actions_performed > 0 || res.actions_completed > 0 {
                            for req_cons in access::skill_self_sustain_access_consumables(
                                catalog,
                                &plan.active_working_profile,
                                &node.loadout,
                                &st,
                            ) {
                                if !node.self_sustain_items.contains(&req_cons.item_id) {
                                    continue;
                                }
                                let spent = cons_child_demands
                                    .get(&req_cons.item_id)
                                    .copied()
                                    .unwrap_or(0);
                                let startup = u64::from(req_cons.min_quantity.max(1));
                                let needed_peak =
                                    spent.saturating_add(startup.saturating_sub(1)).max(startup);
                                if needed_peak > spent {
                                    required_on_preserve
                                        .entry(req_cons.item_id.clone())
                                        .and_modify(|v: &mut u64| *v = (*v).max(needed_peak))
                                        .or_insert(needed_peak);
                                    let minimum = sample
                                        .replay_minimum_inputs
                                        .entry(req_cons.item_id)
                                        .or_default();
                                    *minimum = (*minimum).max(needed_peak);
                                }
                            }
                        }
                    };

                if node.is_currency {
                    let mut gained_curr = 0u64;
                    let mut est_per_act =
                        expected_currency_per_action(catalog, &node.source_kind, &node.item_id)
                            .max(1.0);
                    let mut remaining_hours = max_sim_duration_hours;
                    for iter in 0..24 {
                        let need = remaining.saturating_sub(gained_curr);
                        if need == 0 || remaining_hours <= 1e-6 {
                            break;
                        }
                        let batch_actions = ((need as f64) / est_per_act).ceil().max(1.0) as u64;
                        let sampled_actions = plan.probe_units(catalog, node, batch_actions);
                        let batch_loadout = loadout_for_batch(ledger, &samples[node_idx]);
                        let cfg = SkillSimConfig {
                            cancel_token: plan.cancel_token.clone(),
                            stop_condition: StopCondition::Actions(sampled_actions),
                            progression_mode: prog,
                            max_duration_hours: remaining_hours,
                            enforce_ingredient_stock: false,
                            stop_on_death: true,
                            time_weather: req.time_weather.clone(),
                            ignore_unlock_requirements: req.preview_locked,
                            evaluate_mastery_hints: eval_mastery_hints,
                            collect_stat_provenance: capture_stats && iter == 0,
                            ..SkillSimConfig::default()
                        };
                        let mut res = run_cached_skill_trial(
                            catalog,
                            plan,
                            node_idx,
                            ledger,
                            &batch_loadout,
                            &st,
                            &cfg,
                            rng,
                        );
                        order::Projection {
                            catalog,
                            node,
                            ledger,
                        }
                        .project_skill_income(
                            &mut res,
                            batch_actions,
                            sampled_actions,
                            &batch_loadout,
                        );
                        record_skill_batch(
                            &res,
                            need,
                            capture_stats && iter == 0,
                            ledger,
                            &mut samples[node_idx],
                            &mut item_child_demands,
                            &mut cons_child_demands,
                        );
                        let batch_got =
                            res.currency_gained.get(&node.item_id).copied().unwrap_or(0);
                        gained_curr = gained_curr.saturating_add(batch_got);
                        if node.parent_idx.is_some() && batch_got > need {
                            ledger.release_surplus(node, &mut samples[node_idx], batch_got - need);
                        }
                        remaining_hours = (remaining_hours - res.elapsed_hours).max(0.0);
                        if res.deaths > 0
                            || res.actions_completed == 0
                            || (batch_got == 0 && iter >= 2)
                        {
                            break;
                        }
                        if batch_got > 0 && res.actions_completed > 0 {
                            est_per_act =
                                (batch_got as f64 / res.actions_completed as f64).max(1e-6);
                        }
                    }
                } else {
                    let by_duration = node_idx == plan.root_idx
                        && matches!(req.mode, CalcMode::SteadyState)
                        && matches!(st, SkillActionTarget::Thieving { .. });
                    let by_actions = is_activity_root || use_actions_for_skill_goal(req, node);
                    let mut need = remaining;
                    loop {
                        // The lifetime estimate uses the same trap rolls as
                        // the displayed order, including catch size and XP.
                        let hunt = match &st {
                            SkillActionTarget::Hunting { animal_id }
                                if !by_actions && !by_traps =>
                            {
                                plan.hunting_sample(catalog, node, animal_id, ledger, need)
                            }
                            _ => None,
                        };
                        let sampled = if let Some((units, _)) = hunt {
                            units
                        } else if !plan.observe_mastery
                            && node_idx == plan.root_idx
                            && plan.hunt_sample.is_some()
                            && plan.order_probe.is_some()
                            && !node.has_finite_event(&ledger.active)
                        {
                            need.min(QUOTE_LIMIT)
                        } else {
                            plan.probe_units(catalog, node, need)
                        };
                        let stop = if by_duration {
                            StopCondition::DurationHours(sanitized_steady_state_hours(
                                req.steady_state_hours,
                            ))
                        } else if by_traps {
                            if let Some(trap) = &mut sim_loadout.trap {
                                trap.depletion_mode = DepletionMode::Deplete;
                                trap.quantity_override = Some(sampled);
                            }
                            StopCondition::UntilRequiredDepleted
                        } else if by_actions {
                            StopCondition::Actions(need)
                        } else {
                            StopCondition::TargetItemQty {
                                item_id: node.item_id.clone(),
                                quantity: sampled,
                            }
                        };
                        let cfg = SkillSimConfig {
                            cancel_token: plan.cancel_token.clone(),
                            stop_condition: stop,
                            // Progress the animal's journal, keeping the underlying
                            // skill frozen like other provisional order prices.
                            skill_level_cap: if hunt.is_some() {
                                ledger.active.skill_level("MelvorBase:Hunting")
                            } else {
                                mi2_data::requirements::MAX_LIVE_SKILL_LEVEL
                            },
                            progression_mode: if hunt.is_some() {
                                ProgressionMode::Dynamic
                            } else {
                                prog
                            },
                            max_duration_hours: max_sim_duration_hours,
                            enforce_ingredient_stock: false,
                            stop_on_death: true,
                            time_weather: req.time_weather.clone(),
                            ignore_unlock_requirements: req.preview_locked,
                            evaluate_mastery_hints: eval_mastery_hints,
                            collect_stat_provenance: capture_stats && need == remaining,
                            ..Default::default()
                        };
                        let simulate = |rng: &mut Xoshiro256PlusPlus| {
                            run_cached_skill_trial(
                                catalog,
                                plan,
                                node_idx,
                                ledger,
                                &sim_loadout,
                                &st,
                                &cfg,
                                rng,
                            )
                        };
                        let mut res = if hunt.is_some()
                            && sampled < need
                            && let Some(cache) = &plan.hunt_samples
                        {
                            cache.run(catalog, ledger, &sim_loadout, &st, &cfg, rng, simulate)
                        } else {
                            simulate(rng)
                        };
                        let projection = order::Projection {
                            catalog,
                            node,
                            ledger,
                        };
                        let split = !by_duration
                            && sampled < need
                            && res.deaths == 0
                            && if hunt.is_some_and(|(_, growing)| {
                                node.has_finite_event(&ledger.active)
                                    || (growing
                                        && res
                                            .hunting_journal_xp_gained
                                            .values()
                                            .any(|&xp| xp > 0.))
                            }) {
                                // Journal unlocks and finite events change the rate.
                                // Only a stable tail can use a projected batch.
                                res.stop_reason == crate::skills::StopReason::TargetItemReached
                            } else if by_traps {
                                projection.project_traps(&mut res, need, sampled, &mut sim_loadout)
                            } else {
                                !by_actions
                                    && projection.project_skill(
                                        &mut res,
                                        need,
                                        sampled,
                                        &mut sim_loadout,
                                    )
                            };
                        record_skill_batch(
                            &res,
                            need,
                            capture_stats && need == remaining,
                            ledger,
                            &mut samples[node_idx],
                            &mut item_child_demands,
                            &mut cons_child_demands,
                        );
                        if hunt.is_some() {
                            for (animal, &xp) in &res.hunting_journal_xp_gained {
                                crate::skills::hunting::credit_journal(
                                    &mut ledger.active,
                                    animal,
                                    xp,
                                );
                                ledger.active_mutated = true;
                            }
                        }
                        if !split || plan.cancel_token.as_ref().is_some_and(|t| t.is_cancelled()) {
                            break;
                        }
                        let made = if by_traps {
                            node.loadout
                                .trap
                                .as_ref()
                                .and_then(|trap| {
                                    res.consumables_consumed.get(&trap.item_id).copied()
                                })
                                .unwrap_or(0)
                        } else {
                            res.total_produced(&node.item_id)
                        };
                        if made == 0 || made >= need {
                            break;
                        }
                        if hunt.is_some() {
                            // Only this forecast uses repeated whole leveling
                            // samples. Honor both the paid stock ledger and
                            // finite per-slot overrides across those samples.
                            sim_loadout = loadout_for_batch(ledger, &samples[node_idx]);
                        }
                        need -= made;
                    }
                }
            } else if let Some(ct) =
                source_kind_to_combat_target(catalog, &ledger.active, &node.source_kind)
            {
                let cfg = CombatSimConfig {
                    fresh_slayer_tasks: matches!(req.mode, CalcMode::SteadyState)
                        || plan.order_probe.is_some_and(|p| !p.check_survival),
                    observe_all_combat_guilds: plan.observe_mastery,
                    cancel_token: plan.cancel_token.clone(),
                    progression_mode: prog,
                    stop_on_death: true,
                    // A self-fed but ineffective kit can otherwise fight one
                    // enemy for the entire 10,000-hour quantity guard on each
                    // provisional quote. Never truncate a paid or safety run.
                    max_duration_hours: if plan.probes_drop(node) {
                        max_sim_duration_hours.min(2.)
                    } else {
                        max_sim_duration_hours
                    },
                    time_weather: req.time_weather.clone(),
                    ignore_unlock_requirements: req.preview_locked,
                    collect_stat_provenance: capture_stats,
                    ..CombatSimConfig::default()
                };
                if let CombatTarget::SlayerMaster(mid) = &ct
                    && node.is_currency
                    && node.item_id == "MelvorBase:SlayerCoins"
                {
                    let mut slayer_profile = ledger.active_profile_for_sim().into_owned();
                    slayer_profile
                        .skill_loadouts
                        .insert("MelvorBase:Combat".to_string(), sim_loadout.clone());
                    let res = simulate_slayer_master_trial_with_config(
                        catalog,
                        &slayer_profile,
                        mid,
                        SlayerStopCondition::TargetSlayerCoins(remaining),
                        cache,
                        &cfg,
                        rng,
                    )
                    .into_inventory();
                    for (eid, b) in &res.per_enemy {
                        if b.kills > 0 || b.elapsed_hours > 0.0 || b.deaths > 0 {
                            slayer_fought_enemies.insert(eid.clone());
                        }
                    }
                    samples[node_idx].active_hours += res.elapsed_hours;
                    ledger.apply_bonus_updates(&res.bonus_updates);
                    ledger.apply_slayer_task(res.slayer_task_update.as_ref());
                    samples[node_idx]
                        .record_combat_progress(res.completions(), &res.mastery_increments);
                    samples[node_idx].actions_completed += res.total_kills as f64;
                    samples[node_idx].replay_sub_actions += res.player_attacks_performed;
                    samples[node_idx].record_slayer_currency(&res);
                    samples[node_idx].auto_eat_triggers += res.auto_eat_triggers as f64;
                    samples[node_idx].food_consumed += res.gross_food_consumed() as f64;
                    if res.deaths > 0 {
                        samples[node_idx].died = true;
                    }
                    samples[node_idx].lethal_oneshot_warning |= res.lethal_oneshot_warning;
                    for (sid, &xp) in &res.xp_gained {
                        *samples[node_idx]
                            .xp_by_skill
                            .entry(sid.clone())
                            .or_insert(0.0) += xp;
                    }
                    for (iid, &q) in &res.items_looted {
                        ledger.deposit_byproduct(node_idx, iid, q);
                        *samples[node_idx]
                            .byproducts_produced
                            .entry(iid.clone())
                            .or_insert(0.0) += q as f64;
                    }
                    for id in &node.self_sustain_items {
                        let peak = if id == "MelvorBase:PrayerPoints" {
                            res.required_prayer_points
                        } else {
                            let item_peak = res.required_items.get(id).copied().unwrap_or(0);
                            let food_peak = if !res.food_required_by_item.is_empty() {
                                res.food_required_by_item.get(id).copied().unwrap_or(0)
                            } else if node
                                .loadout
                                .food
                                .as_ref()
                                .is_some_and(|f| f.enabled && f.item_id == *id)
                            {
                                res.food_required
                            } else {
                                0
                            };
                            item_peak.max(food_peak)
                        };
                        if peak > 0 {
                            let total = cons_child_demands
                                .get(id)
                                .copied()
                                .unwrap_or(0)
                                .saturating_add(peak);
                            let entry = required_on_preserve.entry(id.clone()).or_default();
                            *entry = (*entry).max(total);
                            let min_entry = samples[node_idx]
                                .replay_minimum_inputs
                                .entry(id.clone())
                                .or_default();
                            *min_entry = (*min_entry).max(total);
                        }
                    }
                    let ammo_fallback =
                        crate::combat::resolved_loadout_ammo_id(catalog, &node.loadout);
                    let consumed_all = res.charges(
                        node.loadout.food.as_ref().map(|f| f.item_id.as_str()),
                        ammo_fallback.as_deref(),
                    );
                    for (cid, qty) in consumed_all {
                        if qty == 0 {
                            continue;
                        }
                        *samples[node_idx]
                            .consumables_consumed
                            .entry(cid.clone())
                            .or_insert(0.0) += qty as f64;
                        if node.self_sustain_items.contains(&cid) {
                            *cons_child_demands.entry(cid.clone()).or_insert(0) += qty;
                            continue;
                        }
                        let finite_debit = res.finite_item_debits.get(&cid).copied().unwrap_or(0);
                        if finite_debit > 0 {
                            *samples[node_idx]
                                .replay_finite_debits
                                .entry(cid.clone())
                                .or_default() += finite_debit;
                            let before = ledger.available_item(&cid);
                            ledger.draw_item(&cid, finite_debit);
                            if finite_debit >= before && before > 0 {
                                samples[node_idx].consumable_depleted.insert(cid.clone());
                            }
                        }
                        samples[node_idx].non_self_farmed_consumable_gp_cost +=
                            qty as f64 * item_opportunity_value_gp(catalog, &cid);
                    }
                    if res.prayer_points_consumed > 0 {
                        *samples[node_idx]
                            .consumables_consumed
                            .entry("MelvorBase:PrayerPoints".to_string())
                            .or_insert(0.0) += res.prayer_points_consumed as f64;
                        if node.self_sustain_items.contains("MelvorBase:PrayerPoints") {
                            *cons_child_demands
                                .entry("MelvorBase:PrayerPoints".to_string())
                                .or_insert(0) += res.prayer_points_consumed;
                        } else if res.finite_prayer_points_consumed > 0 {
                            *samples[node_idx]
                                .replay_finite_debits
                                .entry("MelvorBase:PrayerPoints".to_string())
                                .or_default() += res.finite_prayer_points_consumed;
                            let before = ledger.available_currency("MelvorBase:PrayerPoints");
                            ledger.draw_currency(
                                "MelvorBase:PrayerPoints",
                                res.finite_prayer_points_consumed,
                            );
                            if res.finite_prayer_points_consumed >= before && before > 0 {
                                samples[node_idx]
                                    .consumable_depleted
                                    .insert("MelvorBase:PrayerPoints".to_string());
                            }
                        }
                    }
                    if capture_stats && samples[node_idx].stat_breakdown.is_none() {
                        let mut ctx = ModifierContext::for_combat().with_fighting_slayer_task(true);
                        ctx.slayer_master_id = Some(mid.clone());
                        samples[node_idx].stat_breakdown = Some(aggregate_stats(
                            catalog,
                            &slayer_profile,
                            &node.loadout,
                            &ctx,
                        ));
                    }
                } else {
                    let record_combat_batch =
                        |res: &crate::combat::CombatTrialOutcome,
                         batch_remaining: u64,
                         cap_stats: bool,
                         ledger: &mut TrialStockLedger,
                         sample: &mut NodeTrialSample,
                         cons_child_demands: &mut BTreeMap<String, u64>,
                         required_on_preserve: &mut BTreeMap<String, u64>| {
                            for id in &node.self_sustain_items {
                                let peak = if id == "MelvorBase:PrayerPoints" {
                                    res.required_prayer_points
                                } else {
                                    let item_peak =
                                        res.required_items.get(id).copied().unwrap_or(0);
                                    let food_peak = if !res.food_required_by_item.is_empty() {
                                        res.food_required_by_item.get(id).copied().unwrap_or(0)
                                    } else if node
                                        .loadout
                                        .food
                                        .as_ref()
                                        .is_some_and(|f| f.enabled && f.item_id == *id)
                                    {
                                        res.food_required
                                    } else {
                                        0
                                    };
                                    item_peak.max(food_peak)
                                };
                                if peak > 0 {
                                    let total = cons_child_demands
                                        .get(id)
                                        .copied()
                                        .unwrap_or(0)
                                        .saturating_add(peak);
                                    let entry = required_on_preserve.entry(id.clone()).or_default();
                                    *entry = (*entry).max(total);
                                    let min_entry =
                                        sample.replay_minimum_inputs.entry(id.clone()).or_default();
                                    *min_entry = (*min_entry).max(total);
                                }
                            }
                            record_combat_outcome(catalog, node, res, ledger, sample, cap_stats);
                            let looted = res.items_looted.get(&node.item_id).copied().unwrap_or(0);
                            if node.parent_idx.is_some()
                                && !node.is_currency
                                && looted > batch_remaining
                            {
                                ledger.release_surplus(node, sample, looted - batch_remaining);
                            }
                            for (cid, q) in res.charges(catalog, &node.loadout) {
                                if q > 0 && node.self_sustain_items.contains(&cid) {
                                    *cons_child_demands.entry(cid).or_insert(0) += q;
                                }
                            }
                            if res.prayer_points_consumed > 0
                                && node.self_sustain_items.contains("MelvorBase:PrayerPoints")
                            {
                                *cons_child_demands
                                    .entry("MelvorBase:PrayerPoints".to_string())
                                    .or_insert(0) += res.prayer_points_consumed;
                            }
                        };

                    if node.is_currency {
                        if plan.order_probe.is_none() {
                            // Continuous combat session for currency orders so player HP, ward,
                            // effects, and food stock carry smoothly without free full healing
                            // between corrective batches.
                            let batch_loadout = loadout_for_batch(ledger, &samples[node_idx]);
                            let batch_cfg = cfg.clone();
                            let res = simulate_combat_trial_with_config(
                                catalog,
                                &ledger.active_profile_for_sim(),
                                &batch_loadout,
                                &ct,
                                CombatStopCondition::TargetCurrencyQty {
                                    currency_id: node.item_id.clone(),
                                    quantity: remaining,
                                },
                                cache,
                                &batch_cfg,
                                rng,
                            )
                            .into_inventory();
                            slayer_fought_enemies.extend(res.slayer_fought_enemies.iter().cloned());
                            record_combat_batch(
                                &res,
                                remaining,
                                capture_stats,
                                ledger,
                                &mut samples[node_idx],
                                &mut cons_child_demands,
                                &mut required_on_preserve,
                            );
                            let got = res.currency_looted.get(&node.item_id).copied().unwrap_or(0);
                            if node.parent_idx.is_some() && got > remaining {
                                ledger.release_surplus(
                                    node,
                                    &mut samples[node_idx],
                                    got - remaining,
                                );
                            }
                        } else {
                            let mut gained_curr = 0u64;
                            let mut est_per_kill = expected_currency_per_action(
                                catalog,
                                &node.source_kind,
                                &node.item_id,
                            )
                            .max(1.0);
                            let mut remaining_hours = cfg.max_duration_hours;
                            for iter in 0..24 {
                                let need = remaining.saturating_sub(gained_curr);
                                if need == 0 || remaining_hours <= 1e-6 {
                                    break;
                                }
                                let batch_units =
                                    ((need as f64) / est_per_kill).ceil().max(1.0) as u64;
                                let sampled = plan.probe_units(catalog, node, batch_units);
                                let batch_stop = if sampled >= batch_units {
                                    CombatStopCondition::TargetCurrencyQty {
                                        currency_id: node.item_id.clone(),
                                        quantity: need,
                                    }
                                } else {
                                    match &ct {
                                        CombatTarget::Dungeon(_) => {
                                            CombatStopCondition::DungeonClears(sampled)
                                        }
                                        _ => CombatStopCondition::Kills(sampled),
                                    }
                                };
                                let batch_loadout = loadout_for_batch(ledger, &samples[node_idx]);
                                let mut batch_cfg = cfg.clone();
                                batch_cfg.max_duration_hours = remaining_hours;
                                let mut res = simulate_combat_trial_with_config(
                                    catalog,
                                    &ledger.active_profile_for_sim(),
                                    &batch_loadout,
                                    &ct,
                                    batch_stop,
                                    cache,
                                    &batch_cfg,
                                    rng,
                                )
                                .into_inventory();
                                slayer_fought_enemies
                                    .extend(res.slayer_fought_enemies.iter().cloned());
                                let done = match &ct {
                                    CombatTarget::Dungeon(_) => res.dungeon_clears,
                                    _ => res.kills,
                                };
                                if sampled < batch_units {
                                    order::Projection {
                                        catalog,
                                        node,
                                        ledger,
                                    }
                                    .project_combat_income(
                                        &mut res,
                                        batch_units,
                                        sampled,
                                        done,
                                        &batch_loadout,
                                    );
                                }
                                record_combat_batch(
                                    &res,
                                    need,
                                    capture_stats && iter == 0,
                                    ledger,
                                    &mut samples[node_idx],
                                    &mut cons_child_demands,
                                    &mut required_on_preserve,
                                );
                                let batch_got =
                                    res.currency_looted.get(&node.item_id).copied().unwrap_or(0);
                                gained_curr = gained_curr.saturating_add(batch_got);
                                if node.parent_idx.is_some() && batch_got > need {
                                    ledger.release_surplus(
                                        node,
                                        &mut samples[node_idx],
                                        batch_got - need,
                                    );
                                }
                                remaining_hours = (remaining_hours - res.elapsed_hours).max(0.0);
                                let batch_done = match &ct {
                                    CombatTarget::Dungeon(_) => res.dungeon_clears,
                                    _ => res.kills,
                                };
                                if res.deaths > 0
                                    || batch_done == 0
                                    || (batch_got == 0 && iter >= 2)
                                {
                                    break;
                                }
                                if batch_got > 0 && batch_done > 0 {
                                    est_per_kill = (batch_got as f64 / batch_done as f64).max(1e-6);
                                }
                            }
                        }
                    } else {
                        let by_actions = node.is_combat_activity();
                        let mut need = remaining;
                        loop {
                            let sampled = plan.probe_units(catalog, node, need);
                            let drop_probe =
                                plan.drop_probe(catalog, node, &sim_loadout, &ct, need);
                            let stop = if let Some((_, kills)) = drop_probe {
                                CombatStopCondition::Kills(kills)
                            } else if by_actions {
                                match &ct {
                                    CombatTarget::Dungeon(_) => {
                                        CombatStopCondition::DungeonClears(need)
                                    }
                                    _ => CombatStopCondition::Kills(need),
                                }
                            } else {
                                CombatStopCondition::TargetItemQty {
                                    item_id: node.item_id.clone(),
                                    quantity: sampled,
                                }
                            };
                            let mut res = simulate_combat_trial_with_config(
                                catalog,
                                &ledger.active_profile_for_sim(),
                                &sim_loadout,
                                &ct,
                                stop,
                                cache,
                                &cfg,
                                rng,
                            )
                            .into_inventory();
                            slayer_fought_enemies.extend(res.slayer_fought_enemies.iter().cloned());
                            if let Some((total, sample)) = drop_probe {
                                order::Projection {
                                    catalog,
                                    node,
                                    ledger,
                                }
                                .project_drop_order(
                                    &mut res,
                                    &sim_loadout,
                                    total,
                                    sample,
                                    need,
                                );
                            }
                            let split = !by_actions
                                && drop_probe.is_none()
                                && sampled < need
                                && res.deaths == 0
                                && (order::Projection {
                                    catalog,
                                    node,
                                    ledger,
                                })
                                .project_loot(
                                    &mut res,
                                    need,
                                    sampled,
                                    &sim_loadout,
                                );
                            record_combat_batch(
                                &res,
                                need,
                                capture_stats && need == remaining,
                                ledger,
                                &mut samples[node_idx],
                                &mut cons_child_demands,
                                &mut required_on_preserve,
                            );
                            if !split
                                || plan.cancel_token.as_ref().is_some_and(|t| t.is_cancelled())
                            {
                                break;
                            }
                            let made = res.items_looted.get(&node.item_id).copied().unwrap_or(0);
                            if made == 0 || made >= need {
                                break;
                            }
                            need -= made;
                            sim_loadout = loadout_for_batch(ledger, &samples[node_idx]);
                        }
                    }
                }
            }
        }
    }

    // Ensure any active SelfSustain passive-bonus food (e.g. CombinationPizza, Sushi, MulletStew,
    // combat buff foods) demands >= 1 unit from its supply chain even when 0 units are eaten, so
    // it can never grant free bonuses from 0 stock or falsely appear Endless.
    if samples[node_idx].active_hours > 0.0 || samples[node_idx].actions_completed > 0.0 {
        let mut ensure_passive_food = |food: &Option<ConsumableSlotConfig>| {
            if let Some(f) = food.as_ref()
                && f.enabled
                && node.self_sustain_items.contains(&f.item_id)
                && food_has_passive_bonuses(catalog, &f.item_id)
            {
                required_on_preserve
                    .entry(f.item_id.clone())
                    .and_modify(|v: &mut u64| *v = (*v).max(1))
                    .or_insert(1);
                let min_entry = samples[node_idx]
                    .replay_minimum_inputs
                    .entry(f.item_id.clone())
                    .or_default();
                *min_entry = (*min_entry).max(1);
            }
        };
        ensure_passive_food(&node.loadout.food);
        if matches!(node.source_kind, SourceKind::SlayerMaster { .. }) {
            for eid in &slayer_fought_enemies {
                if let Some(elo) = plan
                    .active_working_profile
                    .slayer_preferences
                    .enemy_loadouts
                    .get(eid)
                {
                    ensure_passive_food(&elo.food);
                }
            }
        }
    }

    // 6. Execute remaining child ingredient, funded currency & SelfSustain consumable nodes
    //    in side-drop-producer-first order (accounting for any pre-executed ingredient qty above)!
    if !node.children.is_empty() {
        let mut preserved_byproducts: Vec<(usize, &str, u64)> = Vec::new();
        for &child_idx in plan.suppliers(node_idx) {
            let child = &plan.nodes[child_idx];
            let actual = if child.is_self_sustain_consumable {
                cons_child_demands.get(&child.item_id).copied().unwrap_or(0)
            } else {
                item_child_demands.get(&child.item_id).copied().unwrap_or(0)
            };
            let required = actual.max(
                required_on_preserve
                    .get(&child.item_id)
                    .copied()
                    .unwrap_or(0),
            );
            let prior = if required > 0 {
                let cumulative = samples[node_idx]
                    .input_demands
                    .entry(child_idx)
                    .or_default();
                let prior = *cumulative;
                *cumulative = cumulative.saturating_add(required);
                prior
            } else {
                samples[node_idx]
                    .input_demands
                    .get(&child_idx)
                    .copied()
                    .unwrap_or(0)
            };
            let already = pre_executed_qty.get(&child_idx).copied().unwrap_or(0);
            let demand = required.saturating_sub(already);
            if demand > 0 {
                execute_dag_node_demand(
                    catalog,
                    req,
                    plan,
                    child_idx,
                    demand,
                    prog,
                    ledger,
                    samples,
                    pending_passive,
                    cache,
                    rng,
                    capture_stats,
                    eval_mastery_hints,
                );
            }
            if required > actual || already > required {
                let sample = &mut samples[child_idx];
                let available = ((sample.qty_produced - sample.qty_released).max(0.) as u64)
                    .saturating_sub(prior)
                    .min(required.max(already));
                // The reservation itself must remain funded for validation.
                // Only surplus from pre-execution is outside the obligation.
                sample.qty_released += available.saturating_sub(required) as f64;
                let unused = available.saturating_sub(actual);
                let from_bank = unused
                    .min((sample.qty_from_bank as u64).saturating_sub(sample.qty_returned_to_bank));
                if from_bank > 0 {
                    sample.qty_returned_to_bank += from_bank;
                    if child.is_currency {
                        ledger.credit_currency(&child.item_id, from_bank);
                    } else {
                        ledger.credit_item(&child.item_id, from_bank);
                        sample.banked_gp_cost = (sample.banked_gp_cost
                            - from_bank as f64
                                * item_opportunity_value_gp(catalog, &child.item_id))
                        .max(0.);
                    }
                }
                // A newly gathered input or side drop stays available for later
                // branches only after this parent's use of it has completed, and
                // is owned by `child_idx` so discarding an unfunded parent does
                // not wipe genuinely gathered child stock.
                if unused > from_bank {
                    preserved_byproducts.push((child_idx, &child.item_id, unused - from_bank));
                }
                let target_avail = required.max(already);
                if available < target_avail
                    && pending_passive.iter().any(|&(idx, _)| idx == child_idx)
                {
                    ledger
                        .deferred_passive_surplus
                        .push(DeferredPassiveSurplus {
                            parent_idx: node_idx,
                            child_idx,
                            actual_remaining: actual.saturating_sub(available),
                            required_remaining: required.saturating_sub(available),
                            cap_remaining: target_avail.saturating_sub(available),
                        });
                }
            }
        }
        for (cid, item_id, qty) in preserved_byproducts {
            ledger.deposit_byproduct(cid, item_id, qty);
        }
    }
}

/// Estimates `(expected_primary_output_per_action, effective_preservation_chance, percent_ingredient_cost)`
/// for pre-executing upstream ingredients when a parent shares finite stock with a descendant.
fn expected_yield_and_preservation(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    kind: &SourceKind,
    item_id: &str,
) -> (f64, f64, f64) {
    match kind {
        SourceKind::Recipe {
            skill_id,
            recipe_id,
        } => {
            if skill_id == "MelvorBase:ItemUpgrade" {
                let q = catalog
                    .item_upgrades
                    .get(recipe_id)
                    .map_or(1.0, |u| u.quantity_per_upgrade.max(1) as f64);
                return (q, 0.0, 0.0);
            }
            let mut ctx = ModifierContext::for_skill(skill_id)
                .with_recipe(recipe_id)
                .with_time_weather(profile.time_weather.clone());
            populate_profile_bonus_events(&mut ctx, profile, Some(skill_id));

            match skill_id.as_str() {
                "MelvorBase:Cooking" => {
                    let Some(r) = catalog.cooking_recipes.get(recipe_id) else {
                        return (1.0, 0.0, 0.0);
                    };
                    if let Some(cat) = &r.category {
                        ctx = ctx.with_category(cat);
                    }
                    ctx.subcategory_id = r.subcategory.clone();
                    let stats =
                        crate::stats::aggregate_stats_numeric(catalog, profile, loadout, &ctx);
                    let cooking_level = f64::from(profile.skill_level("MelvorBase:Cooking").max(1));
                    let prof = (cooking_level
                        + stats.component_value("MelvorBase:CookingAction", "FlatProficiency"))
                    .max(0.0);
                    let diff = (r.difficulty
                        + stats.component_value("MelvorBase:CookingAction", "FlatDifficulty"))
                    .max(0.0);
                    let success = ((69.0 + prof) / (69.0 + diff)).clamp(0.01, 1.0);
                    let item_ctx = ctx.clone().with_item(item_id);
                    let item_stats =
                        crate::stats::aggregate_stats_numeric(catalog, profile, loadout, &item_ctx);
                    let base_prod =
                        r.products
                            .iter()
                            .find(|p| p.item_id == item_id)
                            .map_or((1.0, 1.0), |p| {
                                let flat = item_stats.component_value(
                                    "MelvorBase:CookingAction",
                                    "FlatProductQuantity",
                                );
                                let pct = item_stats.component_value(
                                    "MelvorBase:CookingAction",
                                    "PercentProductQuantity",
                                );
                                let qty = combine_group_a(p.quantity as f64, flat, pct)
                                    .max(1.0)
                                    .trunc();
                                (qty, p.chance.max(0.01))
                            });
                    let doubling = stats
                        .component_value("MelvorBase:CookingAction", "DoublingChance")
                        .clamp(0.0, 1.0);
                    let pres = stats
                        .component_value("MelvorBase:CookingAction", "PreservationChance")
                        .clamp(0.0, 0.95);
                    let pres_fail = stats
                        .component_value("MelvorBase:CookingAction", "PreservationChanceOnFail")
                        .clamp(0.0, 0.95);
                    let eff_pres =
                        (pres + (1.0 - pres) * (1.0 - success) * pres_fail).clamp(0.0, 0.95);
                    let pct_cost =
                        stats.component_value("MelvorBase:CookingAction", "PercentIngredientCost");
                    (
                        base_prod.0 * base_prod.1 * success * (1.0 + doubling),
                        eff_pres,
                        pct_cost,
                    )
                }
                "MelvorBase:Herblore" => {
                    let Some(r) = catalog.herblore_recipes.get(recipe_id) else {
                        return (1.0, 0.0, 0.0);
                    };
                    if let Some(cat) = &r.category {
                        ctx = ctx.with_category(cat);
                    }
                    ctx.subcategory_id = r.subcategory.clone();
                    let stats =
                        crate::stats::aggregate_stats_numeric(catalog, profile, loadout, &ctx);
                    let flat =
                        stats.component_value("MelvorBase:HerbloreAction", "FlatProductQuantity");
                    let pct = stats
                        .component_value("MelvorBase:HerbloreAction", "PercentProductQuantity");
                    let base_qty =
                        r.products
                            .iter()
                            .find(|p| p.item_id == item_id)
                            .map_or(1.0, |p| {
                                combine_group_a(p.quantity as f64, flat, pct)
                                    .max(1.0)
                                    .trunc()
                                    * p.chance.max(0.01)
                            });
                    let doubling = stats
                        .component_value("MelvorBase:HerbloreAction", "DoublingChance")
                        .clamp(0.0, 1.0);
                    let pres = stats
                        .component_value("MelvorBase:HerbloreAction", "PreservationChance")
                        .clamp(0.0, 0.95);
                    let pct_cost =
                        stats.component_value("MelvorBase:HerbloreAction", "PercentIngredientCost");
                    (base_qty * (1.0 + doubling), pres, pct_cost)
                }
                "MelvorBase:Firemaking" => {
                    let Some(r) = catalog.firemaking_recipes.get(recipe_id) else {
                        return (1.0, 0.0, 0.0);
                    };
                    if let Some(cat) = &r.category {
                        ctx = ctx.with_category(cat);
                    }
                    ctx.subcategory_id = r.subcategory.clone();
                    let stats =
                        crate::stats::aggregate_stats_numeric(catalog, profile, loadout, &ctx);
                    let item_ctx = ctx.clone().with_item(item_id);
                    let item_stats =
                        crate::stats::aggregate_stats_numeric(catalog, profile, loadout, &item_ctx);
                    let base_qty =
                        r.products
                            .iter()
                            .find(|p| p.item_id == item_id)
                            .map_or(1.0, |p| {
                                let flat_c = item_stats.component_value(
                                    "MelvorBase:FiremakingAction",
                                    "FlatProductChance",
                                );
                                let inc_c = item_stats.component_value(
                                    "MelvorBase:FiremakingAction",
                                    "IncreasedProductChance",
                                );
                                let flat_q = item_stats.component_value(
                                    "MelvorBase:FiremakingAction",
                                    "FlatProductQuantity",
                                );
                                let chance = combine_group_c(p.chance, flat_c, inc_c).max(0.01);
                                let qty = (p.quantity as f64 + flat_q.trunc()).max(1.0);
                                qty * chance
                            });
                    let doubling = stats
                        .component_value("MelvorBase:FiremakingAction", "DoublingChance")
                        .clamp(0.0, 1.0);
                    let pres = stats
                        .component_value("MelvorBase:FiremakingAction", "PreservationChance")
                        .clamp(0.0, 0.95);
                    let pct_cost = stats
                        .component_value("MelvorBase:FiremakingAction", "PercentIngredientCost");
                    (base_qty * (1.0 + doubling), pres, pct_cost)
                }
                _ => {
                    let Some(r) = catalog.artisan_recipes.get(recipe_id) else {
                        return (1.0, 0.0, 0.0);
                    };
                    if let Some(cat) = &r.category {
                        ctx = ctx.with_category(cat);
                    }
                    ctx.subcategory_id = r.subcategory.clone();
                    let stats =
                        crate::stats::aggregate_stats_numeric(catalog, profile, loadout, &ctx);
                    let item_ctx = ctx.clone().with_item(item_id);
                    let item_stats =
                        crate::stats::aggregate_stats_numeric(catalog, profile, loadout, &item_ctx);
                    let base_qty =
                        r.products
                            .iter()
                            .find(|p| p.item_id == item_id)
                            .map_or(1.0, |p| {
                                let flat = item_stats.component_value(
                                    "MelvorBase:ArtisanAction",
                                    "FlatProductQuantity",
                                );
                                let pct = item_stats.component_value(
                                    "MelvorBase:ArtisanAction",
                                    "PercentProductQuantity",
                                );
                                combine_group_a(p.quantity as f64, flat, pct)
                                    .trunc()
                                    .max(1.0)
                                    * p.chance.max(0.01)
                            });
                    let doubling = stats
                        .component_value("MelvorBase:ArtisanAction", "DoublingChance")
                        .clamp(0.0, 1.0);
                    let pres = stats
                        .component_value("MelvorBase:ArtisanAction", "PreservationChance")
                        .clamp(0.0, 0.95);
                    let pct_cost =
                        stats.component_value("MelvorBase:ArtisanAction", "PercentIngredientCost");
                    (base_qty * (1.0 + doubling), pres, pct_cost)
                }
            }
        }
        SourceKind::ShopPurchase { purchase_id } => {
            let per = catalog
                .shop_purchases
                .get(purchase_id)
                .map_or(1.0, |sp| shop_purchase_yield(sp, item_id) as f64);
            (per, 0.0, 0.0)
        }
        _ => (1.0, 0.0, 0.0),
    }
}

fn passive_slot_clock_key(slot: &PassiveSlotRef) -> String {
    match slot {
        PassiveSlotRef::FarmingPlot { plot_id, .. } => format!("farm_plot:{plot_id}"),
        PassiveSlotRef::GrainMill { mill_id } => format!("grain_mill:{mill_id}"),
        PassiveSlotRef::RanchingEnclosure { land_id, .. } => format!("ranch_land:{land_id}"),
    }
}

fn record_replay_passive_slots(
    sample: &mut NodeTrialSample,
    allocation: &crate::passive::PassiveAllocation,
) {
    sample.replay_passive_wave = allocation.sequential_wave;
    for slot in &allocation.assigned_slots {
        if slot.displaces_global_buff {
            sample.replay_displaced_slots.push(slot.slot.clone());
        }
        sample
            .replay_passive_slots
            .insert(passive_slot_clock_key(&slot.slot));
        if matches!(slot.slot, PassiveSlotRef::FarmingPlot { .. }) && !slot.auto_harvest {
            sample.replay_manual_harvest = true;
        }
    }
}

/// Shared passive batch accounting helper used by BOTH `resolve_pending_passive_nodes` and
/// `execute_leaf_duration_node` so products, byproducts, XP, direct GP, automation items, compost,
/// toolbelt/potion consumables (including `SelfSustain` child dispatching & `Deplete` ledger draws),
/// and unchilded ingredients (treats/enclosure repairs) are accounted identically.
#[allow(clippy::too_many_arguments)]
fn apply_passive_batch_outcome(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    alloc_infos: &[(usize, u64, String, usize)],
    res: &PassiveTrialOutcome,
    is_duration_leaf: bool,
    prog: ProgressionMode,
    ledger: &mut TrialStockLedger,
    samples: &mut [NodeTrialSample],
    mut pending_opt: Option<&mut Vec<(usize, u64)>>,
    cache: Option<&MicroBracketCache>,
    rng: &mut Xoshiro256PlusPlus,
    capture_stats: bool,
    eval_mastery_hints: bool,
) {
    if alloc_infos.is_empty() {
        return;
    }

    let total_demands = alloc_infos.len() as f64;
    let count_demands = alloc_infos.len() as u64;
    for (id, &amount) in &res.currencies_consumed {
        if !req.routes_currency(id) || is_duration_leaf {
            for (index, &(node_idx, _, _, _)) in alloc_infos.iter().enumerate() {
                let share =
                    amount / count_demands + u64::from((index as u64) < amount % count_demands);
                *samples[node_idx]
                    .replay_currencies_spent
                    .entry(id.clone())
                    .or_default() += share;
            }
        }
    }

    // Pre-compute batch-level totals per item_id (products) and per skill_id (XP)
    let mut total_demanded_by_item: BTreeMap<String, u64> = BTreeMap::new();
    let mut skill_alloc_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut farming_alloc_indices: Vec<usize> = Vec::new();
    let mut ranching_alloc_indices: Vec<usize> = Vec::new();

    for &(nidx, demanded_qty, _, _) in alloc_infos {
        let node = &plan.nodes[nidx];
        *total_demanded_by_item
            .entry(node.item_id.clone())
            .or_insert(0) += demanded_qty;
        if let Some(sid) = &node.skill_id {
            *skill_alloc_counts.entry(sid.clone()).or_insert(0) += 1;
            if sid == "MelvorBase:Farming" {
                farming_alloc_indices.push(nidx);
            } else if sid == "MelvorBase:Ranching" {
                ranching_alloc_indices.push(nidx);
                if let Some(ids) = res.missed_treats.get(&node.node_path_key) {
                    samples[nidx].missed_treats.extend(ids.iter().cloned());
                }
            }
        }
    }

    // 1. Deposit batch-level `res.byproducts` ONCE per batch (never per-allocation!)
    for (bid, &q) in &res.byproducts {
        if q == 0 {
            continue;
        }
        let matching_nodes: Vec<usize> = alloc_infos
            .iter()
            .map(|&(nidx, _, _, _)| nidx)
            .filter(|&nidx| plan.nodes[nidx].potential_byproducts.contains(bid))
            .collect();
        let recipients: Vec<usize> = if !matching_nodes.is_empty() {
            matching_nodes
        } else {
            alloc_infos.iter().map(|&(nidx, _, _, _)| nidx).collect()
        };
        let count = recipients.len() as u64;
        for (pos, nidx) in recipients.into_iter().enumerate() {
            let share = q / count + u64::from((pos as u64) < q % count);
            ledger.deposit_byproduct(nidx, bid, share);
            *samples[nidx]
                .byproducts_produced
                .entry(bid.clone())
                .or_insert(0.0) += share as f64;
        }
    }

    // 2. Attribute the batch's actual outputs to the allocations, conserving whole items.
    let mut unassigned_products = res.products.clone();
    for &(nidx, demanded_qty, ref demand_id, slots_len) in alloc_infos {
        let node = &plan.nodes[nidx];
        let wall_h = res
            .demand_wall_hours
            .get(demand_id)
            .copied()
            .unwrap_or(res.passive_wall_hours);
        if let Some(start_h) = res.demand_start_hours.get(demand_id).copied() {
            samples[nidx].replay_passive_start_hours = Some(
                samples[nidx]
                    .replay_passive_start_hours
                    .map_or(start_h, |prev| prev.min(start_h)),
            );
        }
        samples[nidx].passive_wall_hours = samples[nidx].passive_wall_hours.max(wall_h);
        samples[nidx].passive_slots_allocated = slots_len;
        if let Some(target) = source_kind_to_passive_target(&node.source_kind, Some(&node.item_id))
        {
            let part = res.replay_progress(&target, demand_id, &samples[nidx].replay_passive_slots);
            let progress = samples[nidx]
                .replay_skill_progress
                .get_or_insert_with(Default::default);
            if plan.observe_mastery {
                let earned = crate::mastery::passive_goal_increments(
                    catalog,
                    target.skill_id(),
                    target.target_id(),
                    &part,
                );
                crate::stock::add(&mut progress.mastery_increments, &earned);
            }
            progress.passive.push(part);
        }
        samples[nidx].active_hours += res.active_overhead_hours / total_demands;
        samples[nidx].actions_completed +=
            res.harvests_completed.get(demand_id).copied().unwrap_or(0) as f64;

        if is_duration_leaf {
            let prod = res.products.get(&node.item_id).copied().unwrap_or(0);
            samples[nidx].qty_produced += prod as f64;
            samples[nidx].qty_farmed += prod as f64;
            samples[nidx].qty_demanded += prod as f64;
        } else {
            let demand_left = total_demanded_by_item
                .entry(node.item_id.clone())
                .or_default();
            let product_left = unassigned_products.entry(node.item_id.clone()).or_default();
            let node_prod = ((*product_left as u128 * demanded_qty as u128)
                / (*demand_left).max(1) as u128) as u64;
            *demand_left -= demanded_qty;
            *product_left -= node_prod;
            samples[nidx].qty_farmed += demanded_qty as f64;
            samples[nidx].qty_produced += node_prod as f64;
            if node.parent_idx.is_some() {
                ledger.release_surplus(
                    node,
                    &mut samples[nidx],
                    node_prod.saturating_sub(demanded_qty),
                );
            }
        }

        if !req.funds_gold() || is_duration_leaf {
            samples[nidx].direct_gp_cost += res.direct_gp_cost as f64 / total_demands;
        }

        // Divide each skill's XP strictly by the count of allocations belonging to THAT skill!
        for (sid, &xp) in &res.xp_by_skill {
            let matching_cnt = skill_alloc_counts.get(sid).copied().unwrap_or(0);
            if matching_cnt > 0 && node.skill_id.as_deref() == Some(sid.as_str()) {
                *samples[nidx].xp_by_skill.entry(sid.clone()).or_insert(0.0) +=
                    xp / matching_cnt as f64;
            } else if matching_cnt == 0 {
                *samples[nidx].xp_by_skill.entry(sid.clone()).or_insert(0.0) += xp / total_demands;
            }
        }
    }

    // Collect `SelfSustain` consumable child dispatches cleanly (exact integer conservation)
    let mut consumable_child_orders: BTreeMap<usize, u64> = BTreeMap::new();

    // 4. Charge Farming automation & compost items cleanly across Farming allocations
    let farm_recipients: Vec<usize> = if !farming_alloc_indices.is_empty() {
        farming_alloc_indices.clone()
    } else {
        alloc_infos.iter().map(|&(nidx, _, _, _)| nidx).collect()
    };
    let farm_cnt = farm_recipients.len().max(1);
    for (aid, &total_q) in res
        .automation_items_consumed
        .iter()
        .chain(res.compost_consumed.iter())
    {
        if total_q == 0 {
            continue;
        }
        let share_f = total_q as f64 / farm_cnt as f64;
        let mut dispatched = 0u64;
        let mut deplete_nodes: Vec<usize> = Vec::new();
        let mut total_deplete_q = 0u64;
        for (pos, &nidx) in farm_recipients.iter().enumerate() {
            let share_u = if pos + 1 == farm_cnt {
                total_q.saturating_sub(dispatched)
            } else {
                total_q / farm_cnt as u64
            };
            dispatched = dispatched.saturating_add(share_u);
            let node = &plan.nodes[nidx];
            *samples[nidx]
                .replay_passive_consumables
                .entry(aid.clone())
                .or_default() += share_u;
            *samples[nidx]
                .consumables_consumed
                .entry(aid.clone())
                .or_insert(0.0) += share_f;
            if node.self_sustain_items.contains(aid) {
                if let Some(&cidx) = node.child_for_consumable.get(aid)
                    && share_u > 0
                {
                    *consumable_child_orders.entry(cidx).or_insert(0) += share_u;
                }
            } else {
                if req.funds_gold()
                    || pending_opt.is_some()
                    || is_deplete_consumable_on_loadout(catalog, &node.loadout, aid)
                {
                    deplete_nodes.push(nidx);
                    total_deplete_q = total_deplete_q.saturating_add(share_u);
                }
                samples[nidx].non_self_farmed_consumable_gp_cost +=
                    share_f * item_opportunity_value_gp(catalog, aid);
            }
        }
        if total_deplete_q > 0 {
            let before = ledger.available_item(aid);
            ledger.draw_item(aid, total_deplete_q);
            for nidx in deplete_nodes {
                let effective_before =
                    consumable_qty_override_for_item(&plan.nodes[nidx].loadout, aid)
                        .unwrap_or(before);
                if total_deplete_q >= effective_before && effective_before > 0 {
                    samples[nidx].consumable_depleted.insert(aid.clone());
                }
            }
        }
    }

    // 5. Attribute toolbelt/potion consumables (`res.consumables_consumed`), dispatching
    //    `SelfSustain` items to `child_for_consumable` and drawing `Deplete` items from `ledger`!
    for (cid, &total_q) in &res.consumables_consumed {
        if total_q == 0 {
            continue;
        }
        let item_is_ranching = catalog
            .items
            .get(cid)
            .and_then(|it| it.capabilities.toolbelt.as_ref())
            .is_some_and(|tb| tb.fits_in_slot.contains("Ranching"));
        let recipients: Vec<usize> = if item_is_ranching && !ranching_alloc_indices.is_empty() {
            ranching_alloc_indices.clone()
        } else if !item_is_ranching && !farming_alloc_indices.is_empty() {
            farming_alloc_indices.clone()
        } else {
            alloc_infos.iter().map(|&(nidx, _, _, _)| nidx).collect()
        };
        let rec_cnt = recipients.len().max(1);
        let share_f = total_q as f64 / rec_cnt as f64;
        let mut dispatched = 0u64;
        let mut deplete_nodes: Vec<usize> = Vec::new();
        let mut total_deplete_q = 0u64;
        for (pos, &nidx) in recipients.iter().enumerate() {
            let share_u = if pos + 1 == rec_cnt {
                total_q.saturating_sub(dispatched)
            } else {
                total_q / rec_cnt as u64
            };
            dispatched = dispatched.saturating_add(share_u);
            let node = &plan.nodes[nidx];
            *samples[nidx]
                .replay_passive_consumables
                .entry(cid.clone())
                .or_default() += share_u;
            *samples[nidx]
                .consumables_consumed
                .entry(cid.clone())
                .or_insert(0.0) += share_f;
            if node.self_sustain_items.contains(cid) {
                if let Some(&cidx) = node.child_for_consumable.get(cid)
                    && share_u > 0
                {
                    *consumable_child_orders.entry(cidx).or_insert(0) += share_u;
                }
            } else {
                if is_deplete_consumable_on_loadout(catalog, &node.loadout, cid) {
                    deplete_nodes.push(nidx);
                    total_deplete_q = total_deplete_q.saturating_add(share_u);
                }
                samples[nidx].non_self_farmed_consumable_gp_cost +=
                    share_f * item_opportunity_value_gp(catalog, cid);
            }
        }
        if total_deplete_q > 0 {
            let before = ledger.available_item(cid);
            ledger.draw_item(cid, total_deplete_q);
            for nidx in deplete_nodes {
                let effective_before =
                    consumable_qty_override_for_item(&plan.nodes[nidx].loadout, cid)
                        .unwrap_or(before);
                if total_deplete_q >= effective_before && effective_before > 0 {
                    samples[nidx].consumable_depleted.insert(cid.clone());
                }
            }
        }
    }

    // 6. Apportion batch-level `res.ingredients_consumed` across matching child nodes WITHOUT
    //    duplicate upstream orders, and bill any remaining unchilded ingredients (e.g., enclosure
    //    repair items or duration-leaf inputs) accurately as opportunity GP cost!
    for (ing_id, &total_q) in &res.ingredients_consumed {
        if total_q == 0 {
            continue;
        }
        let matching: Vec<(usize, u64)> = alloc_infos
            .iter()
            .filter_map(|&(nidx, demanded_qty, _, _)| {
                let child_idx = *plan.nodes[nidx].child_for_item.get(ing_id)?;
                Some((child_idx, demanded_qty.max(1)))
            })
            .collect();
        if !matching.is_empty()
            && let Some(pending) = pending_opt.as_deref_mut()
        {
            let weight_sum: u64 = matching.iter().map(|&(_, w)| w).sum::<u64>().max(1);
            let mut dispatched = 0u64;
            for (pos, &(child_idx, w)) in matching.iter().enumerate() {
                let share = if pos + 1 == matching.len() {
                    total_q.saturating_sub(dispatched)
                } else {
                    ((total_q as u128 * w as u128) / weight_sum as u128) as u64
                };
                dispatched = dispatched.saturating_add(share);
                if share > 0 {
                    let parent = plan.nodes[child_idx]
                        .parent_idx
                        .expect("ingredient has a parent");
                    *samples[parent].input_demands.entry(child_idx).or_default() += share;
                    execute_dag_node_demand(
                        catalog,
                        req,
                        plan,
                        child_idx,
                        share,
                        prog,
                        ledger,
                        samples,
                        pending,
                        cache,
                        rng,
                        capture_stats,
                        eval_mastery_hints,
                    );
                }
            }
        } else {
            // Unchilded ingredient (e.g. Ranching enclosure repair logs, blacklisted treats, or leaf inputs)
            let recipients: Vec<usize> = if !ranching_alloc_indices.is_empty()
                && (farming_alloc_indices.is_empty()
                    || catalog
                        .ranching_enclosures
                        .values()
                        .any(|enc| enc.costs.items.iter().any(|it| it.item_id == *ing_id)))
            {
                ranching_alloc_indices.clone()
            } else {
                alloc_infos.iter().map(|&(nidx, _, _, _)| nidx).collect()
            };
            let share = total_q as f64 / recipients.len().max(1) as f64;
            let opp_val = item_opportunity_value_gp(catalog, ing_id);
            let count = recipients.len() as u64;
            for (index, nidx) in recipients.into_iter().enumerate() {
                let count_for_node = total_q / count + u64::from((index as u64) < total_q % count);
                *samples[nidx]
                    .replay_passive_consumables
                    .entry(ing_id.clone())
                    .or_default() += count_for_node;
                *samples[nidx]
                    .consumables_consumed
                    .entry(ing_id.clone())
                    .or_insert(0.0) += share;
                samples[nidx].non_self_farmed_consumable_gp_cost += share * opp_val;
            }
            if req.funds_gold() || pending_opt.is_some() {
                ledger.draw_item(ing_id, total_q);
            }
        }
    }

    // 7. Dispatch funded currency ingredients consumed in passive simulations
    if let Some(pending) = pending_opt.as_deref_mut() {
        for (curr_id, &total_q) in &res.currencies_consumed {
            if total_q == 0 || !req.routes_currency(curr_id) {
                continue;
            }
            let matching: Vec<(usize, u64)> = alloc_infos
                .iter()
                .filter_map(|&(nidx, demanded_qty, _, _)| {
                    let child_idx = *plan.nodes[nidx].child_for_item.get(curr_id)?;
                    Some((child_idx, demanded_qty.max(1)))
                })
                .collect();
            if matching.is_empty() {
                // Unchilded passive currency (e.g. Farming automation GP or Ranching repair GP)
                ledger.draw_currency(curr_id, total_q);
                let mut recipients: Vec<usize> = alloc_infos
                    .iter()
                    .map(|&(nidx, _, _, _)| nidx)
                    .filter(|&nidx| match &plan.nodes[nidx].source_kind {
                        SourceKind::Passive {
                            skill_id,
                            recipe_id,
                        } if skill_id == "MelvorBase:Farming" => {
                            catalog.farming_recipes.get(recipe_id).is_some_and(|r| {
                                r.automation_costs
                                    .currencies
                                    .iter()
                                    .any(|c| c.currency_id == *curr_id && c.quantity > 0)
                            })
                        }
                        SourceKind::Passive { skill_id, .. }
                            if skill_id == "MelvorBase:Ranching" =>
                        {
                            catalog.ranching_enclosures.values().any(|enc| {
                                enc.costs
                                    .currencies
                                    .iter()
                                    .any(|c| c.currency_id == *curr_id && c.quantity > 0)
                            })
                        }
                        _ => false,
                    })
                    .collect();
                if recipients.is_empty() {
                    recipients = alloc_infos.iter().map(|&(nidx, _, _, _)| nidx).collect();
                }
                let count = recipients.len() as u64;
                for (index, nidx) in recipients.into_iter().enumerate() {
                    let share = total_q / count + u64::from((index as u64) < total_q % count);
                    if share > 0 {
                        *samples[nidx]
                            .replay_currencies_spent
                            .entry(curr_id.clone())
                            .or_default() += share;
                        if is_gp_currency(curr_id) {
                            samples[nidx].direct_gp_cost += share as f64;
                        }
                    }
                }
                continue;
            }
            let weight_sum: u64 = matching.iter().map(|&(_, w)| w).sum::<u64>().max(1);
            let mut dispatched = 0u64;
            for (pos, &(child_idx, w)) in matching.iter().enumerate() {
                let share = if pos + 1 == matching.len() {
                    total_q.saturating_sub(dispatched)
                } else {
                    ((total_q as u128 * w as u128) / weight_sum as u128) as u64
                };
                dispatched = dispatched.saturating_add(share);
                if share > 0 {
                    let parent = plan.nodes[child_idx]
                        .parent_idx
                        .expect("currency cost has a parent");
                    if is_gp_currency(curr_id) {
                        samples[parent].direct_gp_cost += share as f64;
                    }
                    *samples[parent]
                        .replay_currencies_spent
                        .entry(curr_id.clone())
                        .or_default() += share;
                    *samples[parent].input_demands.entry(child_idx).or_default() += share;
                    execute_dag_node_demand(
                        catalog,
                        req,
                        plan,
                        child_idx,
                        share,
                        prog,
                        ledger,
                        samples,
                        pending,
                        cache,
                        rng,
                        capture_stats,
                        eval_mastery_hints,
                    );
                }
            }
        }
    }

    // 8. Dispatch `SelfSustain` passive consumable children cleanly
    if let Some(pending) = pending_opt {
        for (child_idx, qty) in consumable_child_orders {
            if qty > 0 {
                let parent = plan.nodes[child_idx]
                    .parent_idx
                    .expect("consumable has a parent");
                *samples[parent].input_demands.entry(child_idx).or_default() += qty;
                execute_dag_node_demand(
                    catalog,
                    req,
                    plan,
                    child_idx,
                    qty,
                    prog,
                    ledger,
                    samples,
                    pending,
                    cache,
                    rng,
                    capture_stats,
                    eval_mastery_hints,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_pending_passive_nodes(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    pending: &mut Vec<(usize, u64)>,
    prog: ProgressionMode,
    ledger: &mut TrialStockLedger,
    samples: &mut [NodeTrialSample],
    cache: Option<&MicroBracketCache>,
    rng: &mut Xoshiro256PlusPlus,
    capture_stats: bool,
    passive_starts: PassiveStartSchedule<'_>,
    eval_mastery_hints: bool,
) -> (f64, bool) {
    let mut max_batch_makespan = 0.0_f64;
    let mut aborted_by_budget = false;
    let mut slot_finish_clocks: BTreeMap<String, f64> = BTreeMap::new();
    let mut displaced_plots = plan.displaced.plots.clone();
    let mut displaced_lands = plan.displaced.lands.clone();
    let mut used_plots: BTreeSet<String> = BTreeSet::new();
    let mut used_lands: BTreeSet<String> = BTreeSet::new();

    let build_passive_profile = |ledger: &TrialStockLedger,
                                 demands: &[PassiveDemand],
                                 displaced_plots: &BTreeSet<String>,
                                 displaced_lands: &BTreeSet<String>,
                                 used_plots: &BTreeSet<String>,
                                 used_lands: &BTreeSet<String>| {
        let mut p = ledger.passive_profile(&req.profile);
        for plot_id in displaced_plots.union(used_plots) {
            let active_in_batch = !used_plots.contains(plot_id)
                && p.farming.plot_assignments.get(plot_id).is_some_and(|plot| {
                    demands.iter().any(|d| {
                        matches!(
                            &d.target,
                            PassiveTarget::Farming { recipe_id }
                                if plot.recipe_id.as_deref() == Some(recipe_id.as_str())
                        )
                    })
                });
            if !active_in_batch && let Some(plot) = p.farming.plot_assignments.get_mut(plot_id) {
                plot.crop = None;
                plot.recipe_id = None;
                plot.is_growing = None;
                plot.providing_bonuses = false;
            }
        }
        for land_id in displaced_lands.union(used_lands) {
            let active_in_batch = !used_lands.contains(land_id)
                && p.ranching.enclosures.get(land_id).is_some_and(|pen| {
                    demands.iter().any(|d| {
                        matches!(
                            &d.target,
                            PassiveTarget::Ranching { animal_id, .. }
                                if pen.animals.iter().any(|a| a.count > 0 && a.animal_id == *animal_id)
                        )
                    })
                });
            if !active_in_batch {
                if let Some(pen) = p.ranching.enclosures.get_mut(land_id) {
                    pen.animals.clear();
                }
                if let Some(snap) = p.ranching.snapshot.as_mut() {
                    snap.lands.remove(land_id);
                }
            }
        }
        p
    };

    // Loop in case a passive node's ingredient or SelfSustain consumable itself resolves to another
    // passive node (e.g. Grain Mill -> Farming, or Herblore SelfSustain potion -> Farming Herb)
    for _round in 0..4 {
        if pending.is_empty() {
            break;
        }
        let batch = std::mem::take(pending);
        // Merge duplicate node_idx demands if the same passive node was triggered twice
        let mut merged: BTreeMap<usize, u64> = BTreeMap::new();
        for (nidx, q) in batch {
            *merged.entry(nidx).or_insert(0) += q;
        }

        let mut demands = Vec::with_capacity(merged.len());
        let mut idx_by_demand_id: HashMap<String, (usize, u64)> = HashMap::new();
        for (&nidx, &qty) in &merged {
            let node = &plan.nodes[nidx];
            if let Some(pt) = source_kind_to_passive_target(&node.source_kind, Some(&node.item_id))
            {
                let mut d = PassiveDemand {
                    demand_id: node.node_path_key.clone(),
                    target: pt,
                    target_quantity: qty,
                    ..PassiveDemand::farming("", qty)
                };
                if let Some(ov) = &node.override_cfg {
                    d.slot_override = ov.passive_slots;
                    d.compost_override = ov.compost_override.clone();
                    d.water_override = ov.water_override;
                    d.automated_override = ov.automated_override;
                }
                treats::configure(
                    &mut d,
                    node.override_cfg.as_ref(),
                    should_use_bank_first(req, false, None, false, false),
                );
                d.loadout_override = Some(prepare_sim_loadout(
                    catalog,
                    node,
                    ledger,
                    Some(&samples[nidx]),
                ));
                idx_by_demand_id.insert(d.demand_id.clone(), (nidx, qty));
                demands.push(d);
            }
        }
        if demands.is_empty() {
            break;
        }

        // Use intact `req.profile` (merged with current ledger stocks and cross-round displacements)
        // so passive simulation retains full plot automation flags and Ranching enclosure
        // definitions even when global buffs are displaced!
        let passive_profile = build_passive_profile(
            ledger,
            &demands,
            &displaced_plots,
            &displaced_lands,
            &used_plots,
            &used_lands,
        );
        let schedule = req.effective_afk_schedule();
        let mut pplan = partition_supply_slots(
            catalog,
            &passive_profile,
            &demands,
            &schedule,
            req.displace_global_buffs,
            req.funds_gold(),
        );
        if let Some(pens) = passive_starts.ranching {
            pplan.ranching = pens.clone();
        }
        let mut demand_starts = BTreeMap::new();
        if let Some(by_node) = passive_starts.by_node {
            for (demand_id, &(nidx, _)) in &idx_by_demand_id {
                if let Some(&start_h) = by_node.get(&nidx) {
                    demand_starts.insert(demand_id.clone(), start_h);
                }
            }
        }

        // In mixed Farming + Ranching batches with routed currencies, isolate slot-disjoint
        // skill families when one family has a currency child and the other can incur unchilded
        // currency (e.g. Farming automation GP alongside Ranching animal purchase GP), while
        // preserving joint `displaced_farming_plots` and `displaced_ranching_lands`.
        let split_mixed_currency =
            {
                let has_farm = pplan
                    .allocations
                    .iter()
                    .any(|a| !matches!(a.demand.target, PassiveTarget::Ranching { .. }));
                let has_ranch = pplan
                    .allocations
                    .iter()
                    .any(|a| matches!(a.demand.target, PassiveTarget::Ranching { .. }));
                has_farm && has_ranch && {
                    let mut routed_currs: BTreeSet<&str> = BTreeSet::new();
                    for alloc in &pplan.allocations {
                        if let Some(&(nidx, _)) = idx_by_demand_id.get(&alloc.demand.demand_id) {
                            for cid in plan.nodes[nidx].child_for_item.keys() {
                                if req.routes_currency(cid) {
                                    routed_currs.insert(cid.as_str());
                                }
                            }
                        }
                    }
                    routed_currs.into_iter().any(|cid| {
                        pplan.allocations.iter().any(|alloc| {
                            idx_by_demand_id.get(&alloc.demand.demand_id).is_some_and(
                                |&(nidx, _)| !plan.nodes[nidx].child_for_item.contains_key(cid),
                            )
                        })
                    })
                }
            };

        let sub_plans: Vec<SlotPartitionPlan> = if split_mixed_currency {
            let (farm_allocs, ranch_allocs): (Vec<_>, Vec<_>) = pplan
                .allocations
                .iter()
                .cloned()
                .partition(|a| !matches!(a.demand.target, PassiveTarget::Ranching { .. }));
            let mut farm_plan = pplan.clone();
            farm_plan.allocations = farm_allocs;
            let mut ranch_plan = pplan;
            ranch_plan.allocations = ranch_allocs;
            vec![farm_plan, ranch_plan]
        } else {
            vec![pplan]
        };

        let mut any_applied = false;
        for (sub_idx, sub_plan) in sub_plans.into_iter().enumerate() {
            let sub_demands: Vec<PassiveDemand> = sub_plan
                .allocations
                .iter()
                .map(|a| a.demand.clone())
                .collect();
            let sub_profile = if sub_idx == 0 {
                passive_profile.clone()
            } else {
                build_passive_profile(
                    ledger,
                    &sub_demands,
                    &displaced_plots,
                    &displaced_lands,
                    &used_plots,
                    &used_lands,
                )
            };
            let res = crate::passive::simulate_passive_order_at_with_budget(
                catalog,
                &sub_profile,
                &sub_plan,
                rng,
                req.funds_gold(),
                plan.cancel_token.as_ref(),
                passive_starts.base_hours,
                (!demand_starts.is_empty()).then_some(&demand_starts),
                plan.passive_wall_clock_budget_hours,
            );
            if res.aborted_by_budget {
                aborted_by_budget = true;
                break;
            }

            // Track true batch makespan across sequential waves & multi-round shared slots!
            max_batch_makespan = max_batch_makespan.max(res.passive_wall_hours);
            update_slot_makespan_clocks(&sub_plan, &res, &mut slot_finish_clocks);

            displaced_plots.extend(sub_plan.displaced_farming_plots.iter().cloned());
            displaced_lands.extend(sub_plan.displaced_ranching_lands.iter().cloned());
            for alloc in &sub_plan.allocations {
                for slot in &alloc.assigned_slots {
                    match &slot.slot {
                        PassiveSlotRef::FarmingPlot { plot_id, .. } => {
                            used_plots.insert(plot_id.clone());
                        }
                        PassiveSlotRef::RanchingEnclosure { land_id, .. } => {
                            used_lands.insert(land_id.clone());
                        }
                        PassiveSlotRef::GrainMill { .. } => {}
                    }
                }
            }

            // Collect matched allocations `(nidx, demanded_qty, demand_id, assigned_slots_len)`
            let alloc_infos: Vec<(usize, u64, String, usize)> = sub_plan
                .allocations
                .iter()
                .filter_map(|alloc| {
                    let &(nidx, demanded_qty) = idx_by_demand_id.get(&alloc.demand.demand_id)?;
                    record_replay_passive_slots(&mut samples[nidx], alloc);
                    Some((
                        nidx,
                        demanded_qty,
                        alloc.demand.demand_id.clone(),
                        alloc.assigned_slots.len(),
                    ))
                })
                .collect();
            if alloc_infos.is_empty() {
                continue;
            }
            any_applied = true;

            let mut before_avail: BTreeMap<usize, u64> = BTreeMap::new();
            let mut demanded_by_node: BTreeMap<usize, u64> = BTreeMap::new();
            for &(nidx, demanded_qty, _, _) in &alloc_infos {
                before_avail.entry(nidx).or_insert_with(|| {
                    (samples[nidx].qty_produced - samples[nidx].qty_released).max(0.0) as u64
                });
                *demanded_by_node.entry(nidx).or_default() += demanded_qty;
            }

            apply_passive_batch_outcome(
                catalog,
                req,
                plan,
                &alloc_infos,
                &res,
                false,
                prog,
                ledger,
                samples,
                Some(pending),
                cache,
                rng,
                capture_stats,
                eval_mastery_hints,
            );

            for (nidx, total_demanded) in demanded_by_node {
                let after_avail =
                    (samples[nidx].qty_produced - samples[nidx].qty_released).max(0.0) as u64;
                let delivered =
                    after_avail.saturating_sub(before_avail.get(&nidx).copied().unwrap_or(0));
                let mut matching = Vec::new();
                let mut kept = Vec::new();
                for entry in std::mem::take(&mut ledger.deferred_passive_surplus) {
                    if entry.child_idx == nidx {
                        matching.push(entry);
                    } else {
                        kept.push(entry);
                    }
                }
                ledger.deferred_passive_surplus = kept;
                if matching.is_empty() || delivered == 0 {
                    continue;
                }
                let sum_cap: u64 = matching
                    .iter()
                    .fold(0u64, |acc, e| acc.saturating_add(e.cap_remaining));
                let other_demands = total_demanded.saturating_sub(sum_cap);
                let mut pool = delivered.saturating_sub(other_demands);
                for entry in matching {
                    let avail = pool.min(entry.cap_remaining);
                    pool -= avail;
                    let extra_released = avail.saturating_sub(entry.required_remaining);
                    samples[nidx].qty_released += extra_released as f64;
                    let unused = avail.saturating_sub(entry.actual_remaining);
                    if unused > 0 {
                        ledger.deposit_byproduct(
                            entry.parent_idx,
                            &plan.nodes[nidx].item_id,
                            unused,
                        );
                    }
                }
            }
        }
        if aborted_by_budget || !any_applied {
            break;
        }
    }

    let clock_makespan = slot_finish_clocks.values().copied().fold(0.0_f64, f64::max);
    (max_batch_makespan.max(clock_makespan), aborted_by_budget)
}

fn update_slot_makespan_clocks(
    pplan: &SlotPartitionPlan,
    res: &PassiveTrialOutcome,
    slot_clocks: &mut BTreeMap<String, f64>,
) {
    let mut order: Vec<usize> = (0..pplan.allocations.len()).collect();
    order.sort_by_key(|&i| (pplan.allocations[i].sequential_wave, i));
    for idx in order {
        let alloc = &pplan.allocations[idx];
        if alloc.assigned_slots.is_empty() {
            continue;
        }
        let elapsed = res
            .demand_wall_hours
            .get(&alloc.demand.demand_id)
            .copied()
            .unwrap_or(0.0);
        let start = alloc
            .assigned_slots
            .iter()
            .map(|s| {
                slot_clocks
                    .get(&passive_slot_clock_key(&s.slot))
                    .copied()
                    .unwrap_or(0.0)
            })
            .fold(0.0_f64, f64::max);
        let finish = start + elapsed;
        for s in &alloc.assigned_slots {
            slot_clocks.insert(passive_slot_clock_key(&s.slot), finish);
        }
    }
}

fn skill_charges(
    loadout: &SkillLoadout,
    res: &crate::skills::SkillTrialOutcome,
) -> BTreeMap<String, u64> {
    let mut consumed_all: BTreeMap<String, u64> = res.consumables_consumed.clone();
    if res.food_consumed > 0
        && let Some(f) = &loadout.food
        && !consumed_all.contains_key(&f.item_id)
    {
        consumed_all.insert(f.item_id.clone(), res.food_consumed);
    }
    consumed_all
}

fn combat_charges(
    catalog: &GameCatalog,
    loadout: &SkillLoadout,
    res: &crate::combat::CombatTrialOutcome,
) -> BTreeMap<String, u64> {
    res.charges(catalog, loadout)
}

fn record_skill_outcome(
    catalog: &GameCatalog,
    node: &ResolvedDagNode,
    res: &crate::skills::SkillTrialOutcome,
    ledger: &mut TrialStockLedger,
    out_sample: &mut NodeTrialSample,
    capture_stats: bool,
) {
    out_sample.duration_capped |=
        res.stop_reason == crate::skills::StopReason::MaxDurationSafetyCap;
    for (id, &peak) in &res.preserved_cost_peaks {
        let paid = out_sample
            .replay_ingredients
            .get(id)
            .or_else(|| out_sample.replay_currencies_spent.get(id))
            .copied()
            .unwrap_or(0);
        let minimum = out_sample
            .replay_minimum_inputs
            .entry(id.clone())
            .or_default();
        *minimum = (*minimum).max(paid.saturating_add(peak));
    }
    for (id, &peak) in &res.preserved_consumable_peaks {
        let paid = out_sample
            .consumables_consumed
            .get(id)
            .copied()
            .unwrap_or(0.) as u64;
        let minimum = out_sample
            .replay_minimum_inputs
            .entry(id.clone())
            .or_default();
        *minimum = (*minimum).max(paid.saturating_add(peak));
    }
    if res.food_required > 0
        && let Some(f) = node.loadout.food.as_ref().filter(|f| f.enabled)
    {
        let paid = out_sample
            .consumables_consumed
            .get(&f.item_id)
            .copied()
            .unwrap_or(0.) as u64;
        let minimum = out_sample
            .replay_minimum_inputs
            .entry(f.item_id.clone())
            .or_default();
        *minimum = (*minimum).max(paid.saturating_add(res.food_required));
    }
    for (id, &quantity) in &res.ingredients_consumed {
        *out_sample.replay_ingredients.entry(id.clone()).or_default() += quantity;
    }
    for (id, &quantity) in &res.guaranteed_artisan_products {
        let n = out_sample
            .guaranteed_artisan_products
            .entry(id.clone())
            .or_default();
        *n = n.saturating_add(quantity);
    }
    let counts_actions = node.counts_skill_actions(catalog);
    // A craft goal is not an inventory entry. Astral Offerings can still roll
    // normal items, which enter the replay once through the byproduct pool.
    let primary = out_sample.replay_target_items.get_or_insert(0);
    if !counts_actions {
        *primary += res.total_produced(&node.item_id);
    }
    if let Some(stacks) = &res.final_overgrowth {
        ledger.record_overgrowth(node.idx, stacks, out_sample);
    }
    let events = crate::skills::events::after_skill(&ledger.active, res);
    if !events.is_empty() {
        ledger.apply_bonus_updates(&events);
        out_sample
            .replay_skill_progress
            .get_or_insert_with(Default::default)
            .events
            .extend(events);
    }
    if !res.mastery_increments.is_empty()
        || !res.hunting_journal_xp_gained.is_empty()
        || !res.hunting_traps_by_species.is_empty()
        || !res.agility_technique_xp_gained.is_empty()
        || !res.astrology_knowledge_gained.is_empty()
    {
        let progress = out_sample
            .replay_skill_progress
            .get_or_insert_with(Default::default);
        for (id, &n) in &res.hunting_traps_by_species {
            *progress.hunting_species.entry(id.clone()).or_default() += n;
        }
        for (id, earned) in &res.mastery_increments {
            *progress.mastery_increments.entry(id.clone()).or_default() += earned;
        }
        for (totals, gains) in [
            (
                &mut progress.hunting_journal_xp,
                &res.hunting_journal_xp_gained,
            ),
            (
                &mut progress.agility_technique_xp,
                &res.agility_technique_xp_gained,
            ),
            (
                &mut progress.astrology_knowledge,
                &res.astrology_knowledge_gained,
            ),
        ] {
            for (id, &amount) in gains {
                *totals.entry(id.clone()).or_default() += amount;
            }
        }
    }
    out_sample.active_hours += res.elapsed_hours;
    out_sample.actions_completed += res.actions_completed as f64;
    out_sample.replay_sub_actions += res.sub_actions_performed;
    if node.is_currency {
        out_sample.qty_produced +=
            res.currency_gained.get(&node.item_id).copied().unwrap_or(0) as f64;
    } else if counts_actions {
        out_sample.qty_produced += res.actions_completed as f64;
    } else {
        // Real item: ALWAYS record actual produced count (never fabricate drops from actions_completed!)
        out_sample.qty_produced += res.total_produced(&node.item_id) as f64;
    }
    out_sample.auto_eat_triggers += res.auto_eat_triggers as f64;
    out_sample.food_consumed += res.food_consumed as f64;
    if res.deaths > 0 {
        out_sample.died = true;
    }
    out_sample.lethal_oneshot_warning |= res.lethal_oneshot_warning;
    for (sid, &xp) in &res.xp_gained {
        *out_sample.xp_by_skill.entry(sid.clone()).or_insert(0.0) += xp;
    }
    for (cid, &q) in &res.currency_spent {
        *out_sample
            .replay_currencies_spent
            .entry(cid.clone())
            .or_default() += q;
        if is_gp_currency(cid) {
            out_sample.direct_gp_cost += q as f64;
        }
    }
    for (cid, &q) in &res.currency_gained {
        *out_sample
            .replay_currencies_gained
            .entry(cid.clone())
            .or_default() += q;
        if is_gp_currency(cid) {
            out_sample.direct_gp_gained += q as f64;
        }
    }
    // Deposit incidental primary/secondary outputs other than node's primary target into byproduct pool
    for (bid, &q) in res
        .items_produced
        .iter()
        .chain(res.byproducts_produced.iter())
    {
        if (counts_actions || bid != &node.item_id) && q > 0 {
            ledger.deposit_byproduct(node.idx, bid, q);
            *out_sample
                .byproducts_produced
                .entry(bid.clone())
                .or_insert(0.0) += q as f64;
        }
    }

    // Track consumables consumed, draw finite Deplete stock from shared ledger, and compute non-self GP cost
    let consumed_all = skill_charges(&node.loadout, res);
    for (cid, qty) in consumed_all {
        if qty == 0 {
            continue;
        }
        *out_sample
            .consumables_consumed
            .entry(cid.clone())
            .or_insert(0.0) += qty as f64;

        if node.self_sustain_items.contains(&cid) {
            // Strictly ZERO contribution to gp_non_self_farmed_consumables!
            continue;
        }

        if is_deplete_consumable_on_loadout(catalog, &node.loadout, &cid) {
            let ov_initial = consumable_qty_override_for_item(&node.loadout, &cid);
            let before = ov_initial.unwrap_or_else(|| ledger.available_item(&cid));
            ledger.draw_item(&cid, qty);
            let depleted = if let Some(initial) = ov_initial {
                let total_spent = out_sample
                    .consumables_consumed
                    .get(&cid)
                    .copied()
                    .unwrap_or(0.) as u64;
                total_spent >= initial && initial > 0
            } else {
                qty >= before && before > 0
            };
            if depleted {
                out_sample.consumable_depleted.insert(cid.clone());
            }
        }
        out_sample.non_self_farmed_consumable_gp_cost +=
            qty as f64 * item_opportunity_value_gp(catalog, &cid);
    }

    if capture_stats && out_sample.stat_breakdown.is_none() {
        out_sample.stat_breakdown = Some(res.final_stats.clone());
    }
}

impl NodeTrialSample {
    pub(crate) fn record_slayer_currency(&mut self, res: &crate::combat::SlayerTaskOutcome) {
        self.duration_capped |=
            res.stop_reason == crate::combat::CombatStopReason::MaxDurationSafetyCap;
        self.qty_produced += res.slayer_coins_net.max(0) as f64;
        let fees = res
            .slayer_coins_spent_rerolls
            .saturating_add(res.slayer_coins_spent_extensions);
        self.replay_slayer_fees += fees;
        if fees > 0 && !res.reward_currency.is_empty() {
            *self
                .replay_slayer_fees_by_currency
                .entry(res.reward_currency.clone())
                .or_default() += fees;
        }
        for (cid, &q) in &res.currency_looted {
            *self
                .replay_currencies_gained
                .entry(cid.clone())
                .or_default() += q;
            if is_gp_currency(cid) {
                self.direct_gp_gained += q as f64;
            }
        }
    }
}

impl NodeTrialSample {
    fn record_combat_progress(
        &mut self,
        combat: Vec<crate::combat::CombatCompletion>,
        earned: &BTreeMap<String, u64>,
    ) {
        if !combat.is_empty() || !earned.is_empty() {
            let progress = self
                .replay_skill_progress
                .get_or_insert_with(Default::default);
            progress.combat.extend(combat);
            for (id, amount) in earned {
                *progress.mastery_increments.entry(id.clone()).or_default() += amount;
            }
        }
    }
}

fn record_combat_outcome(
    catalog: &GameCatalog,
    node: &ResolvedDagNode,
    res: &crate::combat::CombatTrialOutcome,
    ledger: &mut TrialStockLedger,
    out_sample: &mut NodeTrialSample,
    capture_stats: bool,
) {
    ledger.apply_bonus_updates(&res.bonus_updates);
    ledger.apply_slayer_task(res.slayer_task_update.as_ref());
    out_sample.record_combat_progress(res.completions(), &res.mastery_increments);
    out_sample.duration_capped |=
        res.stop_reason == crate::combat::CombatStopReason::MaxDurationSafetyCap;
    for (id, &quantity) in &res.currency_looted {
        *out_sample
            .replay_currencies_gained
            .entry(id.clone())
            .or_default() += quantity;
    }
    for (id, &fee) in &res.slayer_fees {
        if fee > 0 {
            out_sample.replay_slayer_fees += fee;
            *out_sample
                .replay_slayer_fees_by_currency
                .entry(id.clone())
                .or_default() += fee;
        }
    }
    out_sample.active_hours += res.elapsed_hours;
    let completions = if matches!(node.source_kind, SourceKind::DungeonReward { .. }) {
        res.dungeon_clears
    } else {
        res.kills
    };
    out_sample.actions_completed += completions as f64;
    out_sample.replay_sub_actions += res.player_attacks_performed;
    let is_activity_root = node.is_combat_activity();
    if node.is_currency {
        out_sample.qty_produced +=
            res.currency_looted.get(&node.item_id).copied().unwrap_or(0) as f64;
    } else if is_activity_root {
        out_sample.qty_produced += completions as f64;
        // Keep kills out of inventory. Every actual drop is credited below.
        out_sample.replay_target_items = Some(0);
    } else {
        // Real item: ALWAYS record actual looted count (never fabricate drops from kills!)
        out_sample.qty_produced += res.items_looted.get(&node.item_id).copied().unwrap_or(0) as f64;
    }
    out_sample.auto_eat_triggers += res.auto_eat_triggers as f64;
    out_sample.food_consumed += res.gross_food_consumed() as f64;
    if res.deaths > 0 {
        out_sample.died = true;
    }
    out_sample.lethal_oneshot_warning |= res.lethal_oneshot_warning;
    for (sid, &xp) in &res.xp_gained {
        *out_sample.xp_by_skill.entry(sid.clone()).or_insert(0.0) += xp;
    }
    for (cid, &q) in &res.currency_looted {
        if is_gp_currency(cid) {
            out_sample.direct_gp_gained += q as f64;
        }
    }
    for (iid, &q) in &res.items_looted {
        if (is_activity_root || iid != &node.item_id) && q > 0 {
            ledger.deposit_byproduct(node.idx, iid, q);
            *out_sample
                .byproducts_produced
                .entry(iid.clone())
                .or_insert(0.0) += q as f64;
        }
    }

    let consumed_all = combat_charges(catalog, &node.loadout, res);
    if res.food_exhausted
        && let Some(f) = &node.loadout.food
    {
        out_sample.consumable_depleted.insert(f.item_id.clone());
    }

    let is_slayer = matches!(res.target, CombatTarget::SlayerMaster(_));
    for (cid, qty) in consumed_all {
        if qty == 0 {
            continue;
        }
        *out_sample
            .consumables_consumed
            .entry(cid.clone())
            .or_insert(0.0) += qty as f64;

        if node.self_sustain_items.contains(&cid) {
            continue;
        }
        if is_slayer {
            let finite_debit = res.finite_item_debits.get(&cid).copied().unwrap_or(0);
            if finite_debit > 0 {
                *out_sample
                    .replay_finite_debits
                    .entry(cid.clone())
                    .or_default() += finite_debit;
                let ov_initial =
                    consumable_qty_override_for_item(&node.loadout, &cid).or_else(|| {
                        res.slayer_fought_enemies.iter().find_map(|eid| {
                            ledger
                                .active
                                .slayer_preferences
                                .enemy_loadouts
                                .get(eid)
                                .and_then(|kit| consumable_qty_override_for_item(kit, &cid))
                        })
                    });
                let before = ov_initial.unwrap_or_else(|| ledger.available_item(&cid));
                ledger.draw_item(&cid, finite_debit);
                let depleted = if let Some(initial) = ov_initial {
                    let total_spent = out_sample
                        .consumables_consumed
                        .get(&cid)
                        .copied()
                        .unwrap_or(0.) as u64;
                    total_spent >= initial && initial > 0
                } else {
                    finite_debit >= before && before > 0
                };
                if depleted {
                    out_sample.consumable_depleted.insert(cid.clone());
                }
            }
        } else if is_deplete_consumable_on_loadout_for_profile(
            catalog,
            Some(&ledger.active),
            &node.loadout,
            &cid,
        ) {
            let ov_initial = consumable_qty_override_for_item(&node.loadout, &cid);
            let before = ov_initial.unwrap_or_else(|| ledger.available_item(&cid));
            ledger.draw_item(&cid, qty);
            let depleted = if let Some(initial) = ov_initial {
                let total_spent = out_sample
                    .consumables_consumed
                    .get(&cid)
                    .copied()
                    .unwrap_or(0.) as u64;
                total_spent >= initial && initial > 0
            } else {
                qty >= before && before > 0
            };
            if depleted {
                out_sample.consumable_depleted.insert(cid.clone());
            }
        }
        out_sample.non_self_farmed_consumable_gp_cost +=
            qty as f64 * item_opportunity_value_gp(catalog, &cid);
    }

    if res.prayer_points_consumed > 0 {
        *out_sample
            .consumables_consumed
            .entry("MelvorBase:PrayerPoints".to_string())
            .or_insert(0.0) += res.prayer_points_consumed as f64;
        if !node.self_sustain_items.contains("MelvorBase:PrayerPoints") {
            let prayer_debit = if is_slayer {
                res.finite_prayer_points_consumed
            } else if node.loadout.prayer_depletion_mode == DepletionMode::Deplete {
                res.prayer_points_consumed
            } else {
                0
            };
            if prayer_debit > 0 {
                if is_slayer {
                    *out_sample
                        .replay_finite_debits
                        .entry("MelvorBase:PrayerPoints".to_string())
                        .or_default() += prayer_debit;
                }
                let before = ledger.available_currency("MelvorBase:PrayerPoints");
                ledger.draw_currency("MelvorBase:PrayerPoints", prayer_debit);
                if prayer_debit >= before && before > 0 {
                    out_sample
                        .consumable_depleted
                        .insert("MelvorBase:PrayerPoints".to_string());
                }
            }
        }
    }

    if capture_stats && out_sample.stat_breakdown.is_none() {
        out_sample.stat_breakdown = Some(res.final_stats.clone());
    }
}

/// Returns `true` iff `item_id` is configured as an active `DepletionMode::Deplete` consumable
/// on `loadout`. Matches explicit named slots (`food`, `potion`, `bait`, `trap`, `ammo`,
/// `extra_consumables`, `toolbelt`) FIRST so `Infinite`/`SelfSustain` items never fall through
/// to `rune_depletion_mode`; only checks `rune_depletion_mode` when `item_id` is an actual
/// rune required by `loadout.magic_spell` or `loadout.magic_imbuement`.
pub(crate) fn is_deplete_consumable_on_loadout(
    catalog: &GameCatalog,
    loadout: &SkillLoadout,
    item_id: &str,
) -> bool {
    is_deplete_consumable_on_loadout_for_profile(catalog, None, loadout, item_id)
}

pub(crate) fn is_deplete_consumable_on_loadout_for_profile(
    catalog: &GameCatalog,
    profile: Option<&PlayerProfile>,
    loadout: &SkillLoadout,
    item_id: &str,
) -> bool {
    is_deplete_consumable_on_loadout_with_unlocks(
        catalog,
        profile,
        loadout,
        item_id,
        profile.is_none(),
    )
}

pub(crate) fn is_deplete_consumable_on_loadout_with_unlocks(
    catalog: &GameCatalog,
    profile: Option<&PlayerProfile>,
    loadout: &SkillLoadout,
    item_id: &str,
    ignore_unlock_requirements: bool,
) -> bool {
    for slot in [
        &loadout.food,
        &loadout.potion,
        &loadout.bait,
        &loadout.trap,
        &loadout.ammo,
    ]
    .into_iter()
    .flatten()
    {
        if slot.enabled && slot.item_id == item_id {
            return slot.depletion_mode == DepletionMode::Deplete;
        }
    }
    if let Some(cfg) = loadout
        .extra_consumables
        .values()
        .find(|c| c.enabled && c.item_id == item_id)
    {
        return cfg.depletion_mode == DepletionMode::Deplete;
    }
    if loadout.toolbelt.values().any(|id| id == item_id) {
        return catalog
            .items
            .get(item_id)
            .and_then(|it| it.capabilities.toolbelt.as_ref())
            .is_some_and(|tb| !tb.consumes_on.is_empty());
    }
    if loadout.equipment.values().any(|id| id == item_id) {
        if crate::combat::resolved_loadout_ammo_depletes(catalog, loadout, item_id) {
            return true;
        }
        return catalog
            .items
            .get(item_id)
            .and_then(|it| it.capabilities.equipment.as_ref())
            .is_some_and(|eq| !eq.consumes_on.is_empty());
    }
    let resolved_spell = crate::combat::resolved_loadout_spell_id(
        catalog,
        profile,
        loadout,
        ignore_unlock_requirements,
    );
    let is_spell_rune = resolved_spell
        .as_deref()
        .and_then(|sid| catalog.magic_spells.get(sid))
        .is_some_and(|sp| sp.rune_costs.iter().any(|rc| rc.item_id == item_id));
    let is_imb_rune = loadout
        .magic_imbuement
        .as_deref()
        .and_then(|iid| catalog.imbuements.get(iid))
        .is_some_and(|im| im.rune_costs.iter().any(|rc| rc.item_id == item_id));
    if is_spell_rune || is_imb_rune {
        return loadout.rune_depletion_mode == DepletionMode::Deplete;
    }
    false
}

fn subtree_costs(
    plan: &ResolvedDagPlan,
    samples: &[NodeTrialSample],
    idx: usize,
) -> (f64, f64, f64) {
    let s = &samples[idx];
    let mut direct = s.direct_gp_cost;
    let mut banked = s.banked_gp_cost;
    let mut cons = s.non_self_farmed_consumable_gp_cost;
    for &c in &plan.nodes[idx].children {
        let (cd, cb, cc) = subtree_costs(plan, samples, c);
        direct += cd;
        banked += cb;
        cons += cc;
    }
    (direct, banked, cons)
}

/// Evaluates whether the primary item of a whole-activity root should be kept (excluded from
/// `output_gp`). Checks explicit per-item `node_overrides[item_id].keep_byproduct` first so a user
/// can override a globally kept item for a single run, then `req.keep_byproducts`, then the
/// profile-level global `req.profile.keep_items`.
fn should_keep_root_item(req: &ChainRequest, item_id: &str) -> bool {
    if matches!(
        req.target,
        ChainTarget::Item { .. } | ChainTarget::Currency { .. }
    ) {
        return false;
    }
    if let Some(ov_keep) = req
        .node_overrides
        .get(item_id)
        .and_then(|o| o.keep_byproduct)
    {
        return ov_keep;
    }
    req.keep_byproducts.contains(item_id) || req.profile.keep_items.contains(item_id)
}

/// Evaluates whether surplus byproduct `bid` should be kept (excluded from `byproduct_gp`),
/// honoring `ChainNodeOverride.keep_byproduct` (`Some(true)` / `Some(false)`) before falling back
/// to `req.keep_byproducts` and the profile-level `req.profile.keep_items`.
fn should_keep_byproduct(
    req: &ChainRequest,
    override_cfg: Option<&ChainNodeOverride>,
    id: &str,
) -> bool {
    req.node_overrides
        .get(id)
        .and_then(|o| o.keep_byproduct)
        .or_else(|| override_cfg.and_then(|o| o.keep_byproduct))
        .unwrap_or_else(|| req.keep_byproducts.contains(id) || req.profile.keep_items.contains(id))
}

/// Outcome probes discover demand before inputs are acquired. Remove projected production
/// whose inputs could not be delivered, including any side-drop credits it supplied.
fn discard_unfunded_production(
    samples: &mut [NodeTrialSample],
    ledger: &mut TrialStockLedger,
) -> bool {
    let mut unfunded = vec![false; samples.len()];
    let mut invalid_credits = vec![0.0; samples.len()];
    loop {
        invalid_credits.fill(0.0);
        for credit in &ledger.byproduct_credits {
            if unfunded[credit.producer] {
                invalid_credits[credit.recipient] += credit.quantity as f64;
            }
        }
        let mut changed = false;
        for (idx, sample) in samples.iter().enumerate().rev() {
            if unfunded[idx] {
                continue;
            }
            if sample.input_demands.iter().any(|(&child_idx, &demand)| {
                let child = &samples[child_idx];
                let delivered = if unfunded[child_idx] {
                    child.qty_from_bank + child.qty_from_side_drops
                } else {
                    child.qty_produced - child.qty_released
                } - invalid_credits[child_idx];
                delivered < demand as f64
            }) {
                unfunded[idx] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    for (idx, sample) in samples.iter_mut().enumerate() {
        let valid_side_drops = sample.qty_from_side_drops - invalid_credits[idx];
        if unfunded[idx] {
            *sample = NodeTrialSample {
                duration_capped: sample.duration_capped,
                qty_demanded: sample.qty_demanded,
                qty_from_bank: sample.qty_from_bank,
                qty_from_side_drops: valid_side_drops,
                qty_produced: sample.qty_from_bank + valid_side_drops,
                banked_gp_cost: sample.banked_gp_cost,
                ..NodeTrialSample::default()
            };
        } else {
            sample.qty_from_side_drops = valid_side_drops;
            sample.qty_produced -= invalid_credits[idx];
            let actual_farmed = sample.qty_produced - sample.qty_from_bank - valid_side_drops;
            sample.qty_farmed = sample.qty_farmed.min(actual_farmed.max(0.0));
        }
    }

    if unfunded.iter().any(|&value| value) {
        for lots in ledger.byproduct_pool.values_mut() {
            lots.retain(|&(producer, _)| !unfunded[producer]);
        }
        ledger
            .byproduct_credits
            .retain(|credit| !unfunded[credit.producer]);
        true
    } else {
        false
    }
}

fn finalize_trial_sample(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    mut node_samples: Vec<NodeTrialSample>,
    ledger: &TrialStockLedger,
    passive_batch_makespan: f64,
) -> ChainTrialSample {
    // Estimate root direct input opportunity value (for step_only_gp_per_hr), including both
    // direct item ingredients AND root `SelfSustain` consumables.
    let root = &plan.nodes[plan.root_idx];
    let mut root_direct_inputs_value_gp = 0.0;
    for (item_id, &child_idx) in &root.child_for_item {
        let q = if node_samples[plan.root_idx]
            .replay_minimum_inputs
            .contains_key(item_id)
            || node_samples[plan.root_idx]
                .replay_ingredients
                .contains_key(item_id)
        {
            node_samples[plan.root_idx]
                .replay_ingredients
                .get(item_id)
                .copied()
                .unwrap_or(0) as f64
        } else {
            node_samples[child_idx].qty_demanded
        };
        if !plan.nodes[child_idx].is_currency {
            root_direct_inputs_value_gp += q * item_opportunity_value_gp(catalog, item_id);
        }
    }
    for (cid, &child_idx) in &root.child_for_consumable {
        if !plan.nodes[child_idx].is_currency {
            let q = node_samples[plan.root_idx]
                .consumables_consumed
                .get(cid)
                .copied()
                .unwrap_or(node_samples[child_idx].qty_demanded);
            root_direct_inputs_value_gp += q * item_opportunity_value_gp(catalog, cid);
        }
    }

    for credit in &ledger.byproduct_credits {
        if credit.quantity > 0 && credit.producer != credit.recipient {
            node_samples[credit.recipient]
                .replay_side_sources
                .insert(credit.producer);
        }
    }
    let root_sample = &node_samples[plan.root_idx];
    let root_node = &plan.nodes[plan.root_idx];
    let output_quantity = root_sample.qty_produced;

    let mut active_hours = 0.0;
    let mut passive_wall_hours = passive_batch_makespan.max(0.0);
    let mut direct_gp = 0.0;
    let mut banked_gp = 0.0;
    let mut gp_non_self = 0.0;
    let mut direct_gp_gained = 0.0;
    let mut xp_by_skill: BTreeMap<String, f64> = BTreeMap::new();
    let mut auto_eat_triggers = 0.0;
    let mut food_consumed = 0.0;
    let mut died = false;
    let mut lethal_oneshot_warning = false;

    let mut raw_farmed_inputs_gp = 0.0;
    let mut raw_sell_net_gp = 0.0;

    for (idx, s) in node_samples.iter().enumerate() {
        let node = &plan.nodes[idx];
        active_hours += s.active_hours;
        passive_wall_hours = passive_wall_hours.max(s.passive_wall_hours);
        direct_gp += s.direct_gp_cost;
        banked_gp += s.banked_gp_cost;
        gp_non_self += s.non_self_farmed_consumable_gp_cost;
        direct_gp_gained += s.direct_gp_gained;
        auto_eat_triggers += s.auto_eat_triggers;
        food_consumed += s.food_consumed;
        died |= s.died;
        lethal_oneshot_warning |= s.lethal_oneshot_warning;
        for (sid, &xp) in &s.xp_by_skill {
            *xp_by_skill.entry(sid.clone()).or_insert(0.0) += xp;
        }

        // Non-root raw farmed leaf inputs (Gathering / Passive / Combat) for opportunity cost margin
        if node.parent_idx.is_some()
            && node.is_leaf_farm_node
            && !node.is_currency
            && s.qty_farmed > 0.0
        {
            let sell_val = s.qty_farmed * item_sell_price_gp(catalog, &node.item_id);
            let (sub_direct, sub_banked, sub_cons) = subtree_costs(plan, &node_samples, idx);
            raw_farmed_inputs_gp += sell_val;
            raw_sell_net_gp += sell_val - sub_direct - sub_banked - sub_cons;
        }
    }

    let root_is_gp_currency = root_node.is_currency && is_gp_currency(&root_node.item_id);
    let output_gp = if root_is_gp_currency {
        output_quantity
    } else if root_node.is_combat_activity() || root_node.is_reward_mode_activity() {
        // Combat completions have no intrinsic resale value.
        // Alternative reward modes (Sacrificial Anvil, Astral Offerings) sacrifice the crafted
        // product; all GP/items awarded are already in `direct_gp_gained` and `byproducts_produced`.
        0.0
    } else if !root_node.is_currency && !should_keep_root_item(req, &root_node.item_id) {
        let (unit_gp, _) = item_drop_value_gp(catalog, &root_node.item_id);
        output_quantity * unit_gp
    } else {
        0.0
    };

    let mut net_surplus_byproducts: BTreeMap<String, f64> = BTreeMap::new();
    // Exclude root GP gained when root IS GoldPieces so GP isn't double-counted in output_gp & byproduct_gp!
    let mut byproduct_gp = if root_is_gp_currency {
        (direct_gp_gained - node_samples[plan.root_idx].direct_gp_gained).max(0.0)
    } else {
        direct_gp_gained
    };
    // Trace each remaining lot to its producer. A sibling's keep override
    // must not affect a different source of the same drop.
    for s in &mut node_samples {
        s.surplus_gp = 0.;
    }
    for (bid, lots) in &ledger.byproduct_pool {
        if catalog.currencies.contains_key(bid)
            || is_gp_currency(bid)
            || bid == "MelvorBase:PrayerPoints"
        {
            continue;
        }
        let q = lots.iter().map(|&(_, quantity)| quantity).sum::<u64>();
        if q == 0 {
            continue;
        }
        net_surplus_byproducts.insert(bid.clone(), q as f64);
        let mut value = None;
        let mut sold = 0u64;
        for &(idx, qty) in lots {
            if qty > 0 && !should_keep_byproduct(req, plan.nodes[idx].override_cfg.as_ref(), bid) {
                let unit = *value.get_or_insert_with(|| item_drop_value_gp(catalog, bid).0);
                node_samples[idx].surplus_gp += qty as f64 * unit;
                sold += qty;
            }
        }
        byproduct_gp += sold as f64 * value.unwrap_or(0.);
    }

    let mut side_drops_credited = BTreeMap::new();
    for credit in &ledger.byproduct_credits {
        let item_id = &plan.nodes[credit.recipient].item_id;
        *side_drops_credited.entry(item_id.clone()).or_insert(0.0) += credit.quantity as f64;
    }

    // If root itself is a raw leaf (not crafted), opportunity cost margin is 0 (raw_sell_net_gp == chain_net_gp)
    if root_node.is_leaf_farm_node && root_node.children.is_empty() {
        raw_farmed_inputs_gp = output_gp;
        raw_sell_net_gp = output_gp + byproduct_gp - direct_gp - banked_gp - gp_non_self;
    }

    let timing = crate::planner::ledger::elapsed(
        plan,
        &node_samples,
        req.afk_schedule
            .as_ref()
            .unwrap_or(&req.profile.afk_schedule),
        active_hours,
        passive_wall_hours,
        None,
    );
    if let Some(clock) = timing.as_ref() {
        passive_wall_hours = clock.passive;
    }
    let elapsed_hours = timing.map(|clock| clock.elapsed);
    let denom_h = match req.denominator {
        RateDenominator::WallClockMax => {
            elapsed_hours.unwrap_or_else(|| active_hours.max(passive_wall_hours))
        }
        RateDenominator::ActiveTime => {
            denominator_hours(active_hours, passive_wall_hours, req.denominator)
        }
    };

    ChainTrialSample {
        displaced: displacement::Displacement::from_nodes(&mut node_samples),
        elapsed_hours,
        schedule_unresolved: elapsed_hours.is_none(),
        node_samples,
        output_quantity,
        active_hours,
        passive_wall_hours,
        denominator_hours: denom_h,
        output_gp,
        byproduct_gp,
        direct_gp,
        banked_gp,
        gp_non_self_farmed_consumables: gp_non_self,
        raw_farmed_inputs_gp,
        raw_sell_net_gp,
        xp_by_skill,
        net_surplus_byproducts,
        side_drops_credited,
        auto_eat_triggers,
        food_consumed,
        died,
        lethal_oneshot_warning,
        root_direct_inputs_value_gp,
        incomplete: died || elapsed_hours.is_none(),
        aborted_by_budget: false,
        xp_goal_unmet: false,
        xp_stock_stop: None,
    }
}

/// Solves `CalcMode::TargetDuration(T)` via bracketed search over root quantity `N`
/// so total chain time `T_chain(N) <= T` (maximizing output quantity).
#[allow(clippy::too_many_arguments)]
fn run_target_duration_trial(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    target_hours: f64,
    cache: Option<&MicroBracketCache>,
    trial_seed: u64,
    capture_stats: bool,
    passive_starts: PassiveStartSchedule<'_>,
    eval_mastery_hints: bool,
) -> ChainTrialSample {
    if !target_hours.is_finite() || target_hours <= 0.0 {
        return run_target_qty_trial(
            catalog,
            req,
            plan,
            0,
            cache,
            trial_seed,
            capture_stats,
            passive_starts,
            eval_mastery_hints,
        );
    }
    let root = &plan.nodes[plan.root_idx];
    if root.children.is_empty() {
        if supports_fixed_duration_leaf(catalog, &plan.active_working_profile, root) {
            return run_fixed_duration_leaf_trial(
                catalog,
                req,
                plan,
                target_hours,
                cache,
                trial_seed,
                capture_stats,
                passive_starts,
                eval_mastery_hints,
            );
        }
        // Instant 0-time leaf root (e.g. GP-only `ShopPurchase` or `UseBankStock`): execute cleanly!
        return run_target_qty_trial(
            catalog,
            req,
            plan,
            1,
            cache,
            trial_seed,
            capture_stats,
            passive_starts,
            eval_mastery_hints,
        );
    }

    let eval_at = |n: u64, cap: bool| {
        run_target_qty_trial(
            catalog,
            req,
            plan,
            n,
            cache,
            trial_seed,
            cap,
            passive_starts,
            eval_mastery_hints,
        )
    };

    let est_unit = denominator_hours(
        plan.est_unit_active_hours,
        plan.est_unit_passive_hours,
        req.denominator,
    );
    let mut quantity = if est_unit > 1e-7 {
        (target_hours / est_unit).floor() as u64
    } else {
        100
    }
    .clamp(1, MAX_GOAL_PROBE_QUANTITY);

    let mut lo = 0u64;
    let mut hi = MAX_GOAL_PROBE_QUANTITY + 1;
    let mut best = None;
    let mut blocked = None;
    let hunting = matches!(
        req.target,
        ChainTarget::SkillAction(SkillActionTarget::Hunting { .. })
    );
    let tolerance = (target_hours * 0.0025).max(1e-4);
    for _ in 0..36 {
        let sample = eval_at(quantity, false);
        let within_budget = sample.denominator_hours <= target_hours;
        if sample.incomplete || !within_budget {
            hi = quantity;
            if sample.incomplete && within_budget {
                blocked = Some((quantity, sample));
            }
        } else {
            lo = quantity;
            let fills_window = target_hours - sample.denominator_hours <= tolerance;
            best = Some((quantity, sample));
            if fills_window && !hunting {
                break;
            }
        }
        if hi <= lo + 1 || lo == MAX_GOAL_PROBE_QUANTITY {
            break;
        }
        quantity = if hi > MAX_GOAL_PROBE_QUANTITY {
            (lo * 2).min(MAX_GOAL_PROBE_QUANTITY)
        } else {
            lo + (hi - lo) / 2
        };
    }

    let limited_by_inputs = blocked
        .as_ref()
        .is_some_and(|(quantity, _)| *quantity == hi);
    if hunting
        && hi == lo + 1
        && limited_by_inputs
        && let Some((_, failed)) = blocked.as_ref()
    {
        let short = plan.short_bank_input(failed, &[]);
        if short.is_some() || failed.died || failed.lethal_oneshot_warning {
            let mut paid = match best {
                Some((_, sample)) if !capture_stats => sample,
                _ => eval_at(lo, capture_stats),
            };
            paid.incomplete = true;
            if let Some(idx) = short {
                if lo == 0 {
                    paid.node_samples[idx].qty_demanded = failed.node_samples[idx].qty_demanded;
                }
                return paid;
            }
            if paid.denominator_hours >= target_hours {
                return paid;
            }
            let (quantity, failed) = blocked.expect("the next Hunting order was blocked");
            let failed = if capture_stats {
                eval_at(quantity, true)
            } else {
                failed
            };
            return if lo == 0 {
                failed
            } else {
                append_hunting_resupply(catalog, req, plan, paid, failed, target_hours)
            };
        }
    }
    let blocked = blocked.filter(|_| !hunting || limited_by_inputs);
    if let Some((quantity, sample)) = best.or(blocked) {
        let mut result = if capture_stats {
            eval_at(quantity, true)
        } else {
            sample
        };
        result.incomplete |= limited_by_inputs;
        result
    } else {
        eval_at(0, capture_stats)
    }
}

// A failed bulk order can erase the funded trap crafts and hunts. Append only
// the supplier's additional work to the paid prefix, with its own time budget.
fn append_hunting_resupply(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    mut paid: ChainTrialSample,
    failed: ChainTrialSample,
    target_hours: f64,
) -> ChainTrialSample {
    let mut extra_hours = 0.0;
    let mut elapsed = paid.elapsed_hours;
    let schedule = req.effective_afk_schedule();
    let mut clock = (!schedule.is_continuous()).then(|| {
        let mut ledger =
            crate::planner::ledger::Ledger::new(plan.active_working_profile.clone(), schedule);
        ledger.elapsed_hours = elapsed.unwrap_or(paid.active_hours);
        ledger
    });
    for ((node, before), after) in plan
        .nodes
        .iter()
        .zip(&paid.node_samples)
        .zip(&failed.node_samples)
    {
        if !after.died && !after.lethal_oneshot_warning {
            continue;
        }
        let hours = (after.active_hours - before.active_hours).max(0.0);
        extra_hours += hours;
        if let Some(clock) = &mut clock {
            let step = crate::planner::ledger::TimedStep {
                activity_id: node.source_id.clone(),
                active_hours: hours,
                ..Default::default()
            };
            if clock.apply_timed(catalog, step).is_err() {
                return paid;
            }
            elapsed = Some(clock.elapsed_hours);
        } else {
            elapsed = elapsed.map(|time| time + hours);
        }
    }
    let active = paid.active_hours + extra_hours;
    let duration = match req.denominator {
        RateDenominator::ActiveTime => active,
        RateDenominator::WallClockMax => elapsed.unwrap_or(active),
    };
    if duration > target_hours {
        return paid;
    }
    paid.active_hours = active;
    paid.elapsed_hours = elapsed;
    paid.denominator_hours = duration;
    paid.died |= failed.died;
    paid.lethal_oneshot_warning |= failed.lethal_oneshot_warning;
    for (idx, (before, mut after)) in paid
        .node_samples
        .iter_mut()
        .zip(failed.node_samples)
        .enumerate()
    {
        if !after.died && !after.lethal_oneshot_warning {
            continue;
        }
        for (skill, xp) in &after.xp_by_skill {
            *paid.xp_by_skill.entry(skill.clone()).or_default() +=
                xp - before.xp_by_skill.get(skill).copied().unwrap_or(0.0);
        }
        paid.direct_gp += after.direct_gp_cost - before.direct_gp_cost;
        paid.banked_gp += after.banked_gp_cost - before.banked_gp_cost;
        paid.gp_non_self_farmed_consumables +=
            after.non_self_farmed_consumable_gp_cost - before.non_self_farmed_consumable_gp_cost;
        // Keep the funded order's leftover lots. Only the additional
        // combat time, costs and direct earnings belong to this attempt.
        let node = &plan.nodes[idx];
        if idx != plan.root_idx || !node.is_currency || !is_gp_currency(&node.item_id) {
            paid.byproduct_gp += after.direct_gp_gained - before.direct_gp_gained;
        }
        after.surplus_gp = before.surplus_gp;
        paid.auto_eat_triggers += after.auto_eat_triggers - before.auto_eat_triggers;
        paid.food_consumed += after.food_consumed - before.food_consumed;
        *before = after;
    }
    paid
}

/// Resolves `"MelvorBase:Combat"` to the primary combat skill trained by the active
/// `AttackStance` (falling back to `Attack` / `Ranged` / `Magic` by weapon/style).
fn resolve_combat_primary_skill(catalog: &GameCatalog, loadout: &SkillLoadout) -> String {
    let weapon_item_id = loadout
        .equipment
        .get("MelvorBase:Weapon")
        .filter(|id| {
            catalog
                .items
                .get(*id)
                .is_some_and(|it| it.capabilities.weapon.is_some())
        })
        .cloned()
        .or_else(|| {
            loadout
                .equipment
                .values()
                .find(|id| {
                    catalog
                        .items
                        .get(*id)
                        .is_some_and(|it| it.capabilities.weapon.is_some())
                })
                .cloned()
        });

    let weapon_type_id = weapon_item_id
        .as_deref()
        .and_then(|wid| catalog.items.get(wid))
        .and_then(|it| it.capabilities.weapon.as_ref())
        .map(|w| w.weapon_type.as_str())
        .unwrap_or("MelvorBase:Melee");

    let allowed_stances = catalog
        .weapon_types
        .get(weapon_type_id)
        .map(|wt| wt.stances.as_slice())
        .filter(|s| !s.is_empty());

    let stance_id = match (loadout.attack_stance.as_deref(), allowed_stances) {
        (Some(req), Some(allowed)) if allowed.iter().any(|a| a == req) => req,
        (Some(req), None) if catalog.attack_stances.contains_key(req) => req,
        (_, Some(allowed)) => allowed[0].as_str(),
        _ => "MelvorBase:Stab",
    };

    if let Some(stance) = catalog.attack_stances.get(stance_id) {
        if let Some(primary) = stance
            .experience_gain
            .iter()
            .filter(|g| g.experience_per_damage > 0.0 && g.skill_id != "MelvorBase:Hitpoints")
            .max_by(|a, b| a.experience_per_damage.total_cmp(&b.experience_per_damage))
        {
            return primary.skill_id.clone();
        }
        if let Some(first) = stance
            .experience_gain
            .iter()
            .find(|g| g.experience_per_damage > 0.0)
        {
            return first.skill_id.clone();
        }
        if stance.combat_style == "MelvorBase:Ranged" {
            return "MelvorBase:Ranged".to_string();
        }
        if stance.combat_style == "MelvorBase:Magic" {
            return "MelvorBase:Magic".to_string();
        }
    }

    let wt_lower = weapon_type_id.to_ascii_lowercase();
    if wt_lower.contains("bow") || wt_lower.contains("ranged") || wt_lower.contains("throw") {
        "MelvorBase:Ranged".to_string()
    } else if wt_lower.contains("staff")
        || wt_lower.contains("wand")
        || wt_lower.contains("magic")
        || wt_lower.contains("tome")
    {
        "MelvorBase:Magic".to_string()
    } else {
        "MelvorBase:Attack".to_string()
    }
}

pub(crate) fn target_skill_xp_from_map(
    catalog: &GameCatalog,
    xp_by_skill: &BTreeMap<String, f64>,
    skill_id: &str,
) -> f64 {
    if skill_id == "MelvorBase:Combat" {
        xp_by_skill
            .iter()
            .filter(|(k, _)| catalog.skills.get(*k).is_some_and(|s| s.is_combat))
            .map(|(_, &v)| v)
            .sum()
    } else {
        xp_by_skill.get(skill_id).copied().unwrap_or(0.0)
    }
}

/// Solves `CalcMode::TargetLevel` / `CalcMode::TargetXp` over the full chain via bracketed search.
#[allow(clippy::too_many_arguments)]
fn run_target_xp_trial(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    skill_id: &str,
    xp_needed: f64,
    cache: Option<&MicroBracketCache>,
    trial_seed: u64,
    capture_stats: bool,
    passive_starts: PassiveStartSchedule<'_>,
    eval_mastery_hints: bool,
) -> ChainTrialSample {
    if !xp_needed.is_finite() {
        let mut sample = run_target_qty_trial(
            catalog,
            req,
            plan,
            0,
            cache,
            trial_seed,
            capture_stats,
            passive_starts,
            eval_mastery_hints,
        );
        sample.xp_goal_unmet = xp_needed.is_nan() || xp_needed.is_sign_positive();
        return sample;
    }
    if xp_needed <= 0.0 {
        return run_target_qty_trial(
            catalog,
            req,
            plan,
            0,
            cache,
            trial_seed,
            capture_stats,
            passive_starts,
            eval_mastery_hints,
        );
    }
    let eval_at = |n: u64, cap: bool| {
        run_target_qty_trial(
            catalog,
            req,
            plan,
            n,
            cache,
            trial_seed,
            cap,
            passive_starts,
            eval_mastery_hints,
        )
    };

    // Instant purchases or openings may hand out items with no skill XP anywhere in their chain.
    let can_train_skill = plan.nodes.iter().any(|node| {
        node.skill_id.as_deref() == Some(skill_id)
            || ((skill_id == "MelvorBase:Combat"
                || catalog
                    .skills
                    .get(skill_id)
                    .is_some_and(|skill| skill.is_combat))
                && source_kind_to_combat_target(catalog, &req.profile, &node.source_kind).is_some())
    });
    if !can_train_skill {
        let mut sample = eval_at(0, capture_stats);
        sample.xp_goal_unmet = true;
        return sample;
    }

    let mut lo = 0u64;
    let mut hi = MAX_GOAL_PROBE_QUANTITY + 1;
    let mut quantity = 10u64;
    let mut best = None;
    let mut best_xp = 0.0;
    let mut stopped = None;
    for _ in 0..42 {
        if plan.cancel_token.as_ref().is_some_and(|t| t.is_cancelled()) {
            break;
        }
        let sample = eval_at(quantity, false);
        let xp = target_skill_xp_from_map(catalog, &sample.xp_by_skill, skill_id);
        let target_reached = xp >= xp_needed;
        let incomplete = sample.incomplete;
        let used_stock = sample
            .node_samples
            .iter()
            .any(|node| node.qty_from_bank > 0.0 || node.qty_from_side_drops > 0.0);
        if target_reached || incomplete {
            let mut next_hi = quantity;
            let root_capped = sample.node_samples[plan.root_idx].duration_capped;
            let upstream_capped = sample
                .node_samples
                .iter()
                .enumerate()
                .any(|(i, n)| i != plan.root_idx && n.duration_capped);
            if root_capped && !upstream_capped {
                let root_made = sample.node_samples[plan.root_idx]
                    .qty_produced
                    .floor()
                    .max(0.0) as u64;
                if root_made > 0 && root_made < quantity {
                    next_hi = next_hi.min(root_made.saturating_add(1).max(lo.saturating_add(1)));
                }
            }
            hi = hi.min(next_hi);
        } else {
            lo = quantity;
        }

        if incomplete {
            stopped = Some((quantity, sample));
        } else if target_reached || (best_xp < xp_needed && xp > best_xp) {
            best = Some((quantity, sample));
            best_xp = xp;
        }
        if hi <= lo + 1
            || lo == MAX_GOAL_PROBE_QUANTITY
            || (hi > MAX_GOAL_PROBE_QUANTITY && xp <= 1e-9 && !used_stock && quantity >= 10_000)
        {
            break;
        }
        quantity = if hi <= MAX_GOAL_PROBE_QUANTITY {
            lo + (hi - lo) / 2
        } else if xp > 1e-9 {
            (((quantity as f64) * xp_needed / xp).ceil() as u64)
                .clamp(lo + 1, MAX_GOAL_PROBE_QUANTITY)
        } else {
            (quantity * 2).min(MAX_GOAL_PROBE_QUANTITY)
        };
    }

    // A probe for one more craft can erase an entire batch when there
    // isn't enough stock. Report the last affordable batch, even when it
    // was zero, and retain the short ingredient for route recovery. Keep
    // interruptions that a bank shortage cannot explain.
    let mut stock_stop = None;
    if best_xp < xp_needed
        && let Some((qty, failed)) = stopped
    {
        if !failed.schedule_unresolved && !failed.node_samples.iter().any(|n| n.duration_capped) {
            stock_stop = plan.short_bank_input(&failed, &[]);
        }
        if stock_stop.is_none() {
            best = Some((qty, failed));
        }
    }
    let mut result = match best {
        Some((quantity, _)) if capture_stats => eval_at(quantity, true),
        Some((_, sample)) => sample,
        None if stock_stop.is_some() => eval_at(lo, capture_stats),
        None => eval_at(0, capture_stats),
    };
    result.xp_goal_unmet =
        target_skill_xp_from_map(catalog, &result.xp_by_skill, skill_id) < xp_needed;
    result.xp_stock_stop = stock_stop;
    result
}

/// Make a requested quantity or maximize additional output using only
/// banked inputs and funded conversions.
#[allow(clippy::too_many_arguments)]
fn run_stock_trial(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    cache: Option<&MicroBracketCache>,
    trial_seed: u64,
    capture_stats: bool,
    passive_starts: PassiveStartSchedule<'_>,
    eval_mastery_hints: bool,
) -> ChainTrialSample {
    use stock::convertible;

    // Probe a batch with the real skill rolls, then fund its exact bill on the
    // shared ledger. A failed probe is discarded in full by the outer search.
    #[allow(clippy::too_many_arguments)]
    fn fund_batch(
        catalog: &GameCatalog,
        req: &ChainRequest,
        plan: &ResolvedDagPlan,
        idx: usize,
        limit: u64,
        ledger: &mut TrialStockLedger,
        samples: &mut [NodeTrialSample],
        cache: Option<&MicroBracketCache>,
        trial_seed: u64,
        capture_stats: bool,
        passive_starts: PassiveStartSchedule<'_>,
        cooking: Option<&mut crate::skills::artisan::CookingReplay>,
        eval_mastery_hints: bool,
    ) -> bool {
        let node = &plan.nodes[idx];
        let root = idx == plan.root_idx;
        if !root && !convertible(catalog, &node.source_kind) {
            return false;
        }

        // Only relax inputs that can be converted. Ordinary leaves still
        // stop the skill immediately at their real depletion boundary.
        // Keep `ledger` untouched so `Deplete` consumables and passive extras
        // always see true real bank stock rather than virtual credits.
        let mut temporary = BTreeMap::new();
        if convertible(catalog, &node.source_kind)
            || matches!(
                node.source_kind,
                SourceKind::ShopPurchase { .. } | SourceKind::SellItem { .. }
            )
        {
            for (id, &child) in &node.child_for_item {
                let source = &plan.nodes[child];
                if !source.is_currency {
                    // A supplemental recipe must stop at the actual balance so
                    // a second recipe can cover the rest. Only conversions
                    // can replenish an input beyond already earned drops.
                    let mut qty = ledger.available_byproducts(plan, source);
                    if convertible(catalog, &source.source_kind) {
                        qty =
                            qty.saturating_add(stock::input_credit(catalog, plan, source, &|id| {
                                ledger.available_item(id)
                            }));
                    }
                    if qty == 0 {
                        continue;
                    }
                    let entry = temporary.entry(id.clone()).or_insert(0u64);
                    *entry = entry.saturating_add(qty);
                }
            }
        }
        // The parent may consume a different number of rolls in each probe.
        // Give each conversion a stable stream independent of parent length.
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(
            trial_seed.wrapping_add((idx as u64).wrapping_mul(0x9e3779b97f4a7c15)),
        );
        let mut bill = BTreeMap::new();
        if !simulate_conversion(
            catalog,
            req,
            plan,
            idx,
            req.effective_progression_mode(),
            ledger,
            &temporary,
            samples,
            cache,
            &mut rng,
            capture_stats,
            limit,
            &mut bill,
            passive_starts,
            cooking,
            eval_mastery_hints,
        ) {
            return false;
        }
        let made = samples[idx].qty_produced as u64;
        samples[idx].qty_farmed = made as f64;
        if root {
            samples[idx].qty_demanded = match req.mode {
                CalcMode::TargetQuantity(q) => q as f64,
                _ => made as f64,
            };
        } else if made < limit && node.selection_reason != SourceSelectionReason::StockSupplement {
            return false;
        }

        // Self-supplied slots run with virtual stock to establish demand.
        // Settle their bill just like recipe inputs, even on a gathering root.
        // A shared ingredient and slot draw from the same stock once.
        let supplier = |id: &str| {
            node.child_for_item
                .get(id)
                .or_else(|| node.child_for_consumable.get(id))
                .copied()
        };
        for id in node.child_for_consumable.keys() {
            let used = samples[idx]
                .consumables_consumed
                .get(id)
                .copied()
                .unwrap_or(0.) as u64;
            if used > 0 || samples[idx].replay_minimum_inputs.contains_key(id) {
                *bill.entry(id.clone()).or_default() += used;
            }
        }
        // Preserved inputs must be present at action start even when the
        // net debit is zero. Reserve every sibling before doing any work.
        for id in samples[idx].replay_minimum_inputs.keys() {
            if node
                .child_for_item
                .get(id)
                .is_some_and(|&c| !plan.nodes[c].is_currency)
            {
                bill.entry(id.clone()).or_default();
            }
        }
        // Paid currencies were debited by the simulator wrapper. Hold any
        // remaining action-start minimum until upstream costs are settled.
        let mut currency_refunds = Vec::new();
        for (id, &peak) in &samples[idx].replay_minimum_inputs {
            if !bill.contains_key(id) && (catalog.currencies.contains_key(id) || is_gp_currency(id))
            {
                let paid = samples[idx]
                    .replay_currencies_spent
                    .get(id)
                    .copied()
                    .unwrap_or(0);
                let hold = peak.saturating_sub(paid);
                if ledger.draw_currency(id, hold) < hold {
                    return false;
                }
                currency_refunds.push((id.clone(), hold));
            }
        }
        let mut gaps = BTreeMap::new();
        let mut refunds = Vec::new();
        for (id, paid) in bill {
            let need = paid.max(
                samples[idx]
                    .replay_minimum_inputs
                    .get(&id)
                    .copied()
                    .unwrap_or(0),
            );
            let child = supplier(&id);
            let currency = child.is_some_and(|c| plan.nodes[c].is_currency);
            let bank = if currency {
                ledger.draw_currency(&id, need)
            } else {
                ledger.draw_item(&id, need)
            };
            let banked_gp = bank.min(paid) as f64 * item_opportunity_value_gp(catalog, &id);
            if let Some(child) = child {
                samples[idx].input_demands.insert(child, need);
                samples[child].qty_demanded += need as f64;
                samples[child].qty_from_bank += bank as f64;
                samples[child].banked_gp_cost += banked_gp;
                if bank < need {
                    gaps.insert(child, need - bank);
                }
                samples[child].qty_returned_to_bank += bank.saturating_sub(paid);
            } else if bank < need {
                return false;
            } else {
                samples[idx].banked_gp_cost += banked_gp;
            }
            if need > paid && currency {
                currency_refunds.push((id, need - paid));
            } else if need > paid {
                let bank_return = bank.saturating_sub(paid);
                let crafted_surplus = (need - paid).saturating_sub(bank_return);
                refunds.push((id, bank_return, crafted_surplus, child));
            }
        }
        let mut fill_sources: BTreeMap<usize, Vec<(usize, u64)>> = BTreeMap::new();
        let mut side_fills: BTreeMap<usize, Vec<(usize, u64)>> = BTreeMap::new();
        if !gaps.is_empty() {
            for &child in plan.suppliers(idx) {
                let Some(gap) = gaps.remove(&child) else {
                    continue;
                };
                let source = &plan.nodes[child];
                let credit_start = ledger.byproduct_credits.len();
                let side = ledger.credit_from_byproducts(plan, source, gap);
                samples[child].qty_from_side_drops += side as f64;
                if side > 0 {
                    let entry = side_fills.entry(child).or_default();
                    for credit in &ledger.byproduct_credits[credit_start..] {
                        if credit.quantity > 0 {
                            entry.push((credit.producer, credit.quantity));
                        }
                    }
                }
                let mut missing = gap - side;
                // The primary owns the bank draw. Split only the unpaid part
                // across additional recipes, retaining each one's actual work,
                // debits and surplus on its own path. The enclosing probe rolls
                // back the entire batch if the primary cannot cover the rest.
                for &extra in &node.children {
                    if missing == 0 {
                        break;
                    }
                    let alt = &plan.nodes[extra];
                    if alt.selection_reason != SourceSelectionReason::StockSupplement
                        || alt.item_id != source.item_id
                        || extra == child
                    {
                        continue;
                    }
                    let saved_ledger = ledger.clone();
                    let saved_samples = samples.to_vec();
                    if !fund_batch(
                        catalog,
                        req,
                        plan,
                        extra,
                        missing,
                        ledger,
                        samples,
                        cache,
                        trial_seed,
                        capture_stats,
                        passive_starts,
                        None,
                        eval_mastery_hints,
                    ) {
                        *ledger = saved_ledger;
                        samples.clone_from_slice(&saved_samples);
                        continue;
                    }
                    let made = samples[extra].qty_farmed as u64;
                    let used = made.min(missing);
                    if made > used {
                        ledger.release_surplus(alt, &mut samples[extra], made - used);
                    }
                    if used > 0 {
                        *samples[idx].input_demands.entry(child).or_default() -= used;
                        samples[idx].input_demands.insert(extra, used);
                        samples[child].qty_demanded -= used as f64;
                        samples[extra].qty_demanded += used as f64;
                        fill_sources.entry(child).or_default().push((extra, used));
                        missing -= used;
                    }
                }
                if missing > 0 {
                    if !fund_batch(
                        catalog,
                        req,
                        plan,
                        child,
                        missing,
                        ledger,
                        samples,
                        cache,
                        trial_seed,
                        capture_stats,
                        passive_starts,
                        None,
                        eval_mastery_hints,
                    ) {
                        return false;
                    }
                    let surplus = (samples[child].qty_farmed as u64).saturating_sub(missing);
                    if surplus > 0 {
                        ledger.release_surplus(source, &mut samples[child], surplus);
                    }
                    fill_sources
                        .entry(child)
                        .or_default()
                        .push((child, missing));
                }
            }
            if !gaps.is_empty() {
                return false;
            }
        }
        for (id, qty) in currency_refunds {
            ledger.credit_currency(&id, qty);
        }
        for (id, bank_return, crafted_surplus, child) in refunds {
            if bank_return > 0 {
                ledger.credit_item(&id, bank_return);
            }
            if crafted_surplus > 0 {
                if let Some(child_idx) = child {
                    let mut rem = crafted_surplus;
                    if let Some(sources) = fill_sources.get_mut(&child_idx) {
                        for (producer_idx, filled) in sources.iter_mut().rev() {
                            if rem == 0 {
                                break;
                            }
                            let avail = (samples[*producer_idx].qty_produced
                                - samples[*producer_idx].qty_released)
                                .max(0.0) as u64;
                            let take = rem.min(*filled).min(avail);
                            if take > 0 {
                                ledger.release_surplus(
                                    &plan.nodes[*producer_idx],
                                    &mut samples[*producer_idx],
                                    take,
                                );
                                *filled -= take;
                                rem -= take;
                            }
                        }
                    }
                    if rem > 0
                        && let Some(sides) = side_fills.get_mut(&child_idx)
                    {
                        for (producer_idx, credited) in sides.iter_mut().rev() {
                            if rem == 0 {
                                break;
                            }
                            let take = rem.min(*credited);
                            if take > 0 {
                                ledger.deposit_byproduct(*producer_idx, &id, take);
                                samples[child_idx].qty_from_side_drops =
                                    (samples[child_idx].qty_from_side_drops - take as f64).max(0.0);
                                let mut trim = take;
                                for credit in ledger.byproduct_credits.iter_mut().rev() {
                                    if trim == 0 {
                                        break;
                                    }
                                    if credit.producer == *producer_idx
                                        && credit.recipient == child_idx
                                        && credit.quantity > 0
                                    {
                                        let dec = trim.min(credit.quantity);
                                        credit.quantity -= dec;
                                        trim -= dec;
                                    }
                                }
                                *credited -= take;
                                rem -= take;
                            }
                        }
                        ledger.byproduct_credits.retain(|c| c.quantity > 0);
                    }
                    if rem > 0 {
                        ledger.credit_item(&id, rem);
                    }
                } else {
                    ledger.credit_item(&id, crafted_surplus);
                }
            }
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn simulate_conversion(
        catalog: &GameCatalog,
        req: &ChainRequest,
        plan: &ResolvedDagPlan,
        node_idx: usize,
        prog: ProgressionMode,
        ledger: &mut TrialStockLedger,
        temporary: &BTreeMap<String, u64>,
        samples: &mut [NodeTrialSample],
        cache: Option<&MicroBracketCache>,
        rng: &mut Xoshiro256PlusPlus,
        capture_stats: bool,
        limit: u64,
        bill: &mut BTreeMap<String, u64>,
        passive_starts: PassiveStartSchedule<'_>,
        cooking: Option<&mut crate::skills::artisan::CookingReplay>,
        eval_mastery_hints: bool,
    ) -> bool {
        let node = &plan.nodes[node_idx];
        let is_root = node.parent_idx.is_none();
        let credited_item = |ledger: &TrialStockLedger, id: &str| {
            ledger
                .available_item(id)
                .saturating_add(temporary.get(id).copied().unwrap_or(0))
        };

        let mut sim_loadout = prepare_sim_loadout(catalog, node, ledger, Some(&samples[node_idx]));
        let by_traps = is_root && stock::hunt_trap(catalog, req, node).is_some();
        if by_traps && let Some(trap) = &mut sim_loadout.trap {
            trap.depletion_mode = DepletionMode::Deplete;
            trap.quantity_override = Some(limit);
        }

        match &node.source_kind {
            SourceKind::Openable { container_item_id } => {
                let avail = credited_item(ledger, container_item_id);
                if avail > 0
                    && let Some(it) = catalog.items.get(container_item_id)
                    && let Some(op) = &it.capabilities.openable
                {
                    let target = (!is_root).then_some(limit);
                    let available = if is_root { avail.min(limit) } else { avail };
                    let Some(batch) = openables::roll(
                        op,
                        &node.item_id,
                        target,
                        available,
                        plan.cancel_token.as_ref(),
                        rng,
                    ) else {
                        return true;
                    };
                    batch.credit(node_idx, &mut samples[node_idx], ledger);
                    if batch.opened > 0 {
                        bill.insert(container_item_id.clone(), batch.opened);
                    }
                }
                return true;
            }
            SourceKind::Recipe {
                skill_id,
                recipe_id,
            } if skill_id == "MelvorBase:ItemUpgrade" => {
                if let Some(up) = catalog.item_upgrades.get(recipe_id) {
                    // Every payment draws from the same wallet, even for a
                    // mixed item/GP upgrade. Repeated lines are one obligation.
                    let mut items = BTreeMap::new();
                    let mut currencies = BTreeMap::new();
                    for it in &up.costs.items {
                        let n = items.entry(it.item_id.as_str()).or_insert(0u64);
                        *n = n.saturating_add(it.quantity.max(0) as u64);
                    }
                    for c in &up.costs.currencies {
                        let n = currencies.entry(c.currency_id.as_str()).or_insert(0u64);
                        *n = n.saturating_add(c.quantity.max(0) as u64);
                    }
                    let ops =
                        items
                            .iter()
                            .filter_map(|(id, &n)| credited_item(ledger, id).checked_div(n))
                            .chain(currencies.iter().filter_map(|(id, &n)| {
                                ledger.available_currency(id).checked_div(n)
                            }))
                            .min()
                            .unwrap_or(0)
                            .min(if is_root {
                                limit
                            } else {
                                limit.div_ceil(up.quantity_per_upgrade.max(1) as u64)
                            });
                    if ops > 0 {
                        for (id, n) in items {
                            bill.insert(id.to_owned(), ops * n);
                        }
                        for (id, n) in currencies {
                            let paid = ledger.draw_currency(id, ops * n);
                            if paid > 0 {
                                *samples[node_idx]
                                    .replay_currencies_spent
                                    .entry(id.to_owned())
                                    .or_default() += paid;
                            }
                            if is_gp_currency(id) {
                                samples[node_idx].direct_gp_cost += paid as f64;
                            }
                        }
                        let produced = ops.saturating_mul(up.quantity_per_upgrade.max(1) as u64);
                        samples[node_idx].actions_completed += ops as f64;
                        samples[node_idx].qty_produced += produced as f64;
                    }
                }
                return true;
            }
            SourceKind::ShopPurchase { purchase_id } => {
                if let Some(sp) = catalog.shop_purchases.get(purchase_id) {
                    let per_buy = shop_purchase_yield(sp, &node.item_id);
                    let remaining_buys = remaining_shop_purchases(
                        sp,
                        &plan.active_working_profile,
                        ledger.shop_buys.get(purchase_id).copied().unwrap_or(0),
                    );
                    if per_buy > 0 && remaining_buys > 0 {
                        let mut items = BTreeMap::new();
                        let mut currencies = BTreeMap::new();
                        for it in &sp.costs.items {
                            let q = it.quantity.max(0) as u64;
                            if q > 0 {
                                let n = items.entry(it.item_id.as_str()).or_insert(0u64);
                                *n = n.saturating_add(q);
                            }
                        }
                        for c in &sp.costs.currencies {
                            let q = c.quantity.max(0) as u64;
                            if q > 0 {
                                let n = currencies.entry(c.currency_id.as_str()).or_insert(0u64);
                                *n = n.saturating_add(q);
                            }
                        }
                        let cost_cap = items
                            .iter()
                            .filter_map(|(id, &n)| credited_item(ledger, id).checked_div(n))
                            .chain(currencies.iter().filter_map(|(id, &n)| {
                                ledger.available_currency(id).checked_div(n)
                            }))
                            .min();
                        let affordable = match cost_cap {
                            Some(cap) => cap.min(remaining_buys),
                            None if remaining_buys < u64::MAX => remaining_buys,
                            None => 0,
                        };
                        let limit_buys = if is_root {
                            match req.mode {
                                CalcMode::TargetQuantity(_) => limit.div_ceil(per_buy),
                                _ => limit,
                            }
                        } else {
                            limit.div_ceil(per_buy)
                        };
                        let buys = affordable.min(limit_buys);
                        if buys > 0 {
                            if sp.default_buy_limit > 0 {
                                *ledger.shop_buys.entry(purchase_id.clone()).or_default() += buys;
                            }
                            for (id, n) in items {
                                bill.insert(id.to_owned(), buys.saturating_mul(n));
                            }
                            for (id, n) in currencies {
                                let paid = ledger.draw_currency(id, buys.saturating_mul(n));
                                if paid > 0 {
                                    *samples[node_idx]
                                        .replay_currencies_spent
                                        .entry(id.to_owned())
                                        .or_default() += paid;
                                    if let Some(&child) = node.child_for_item.get(id)
                                        && plan.nodes[child].is_currency
                                    {
                                        *samples[node_idx]
                                            .input_demands
                                            .entry(child)
                                            .or_default() += paid;
                                        samples[child].qty_demanded += paid as f64;
                                        samples[child].qty_from_bank += paid as f64;
                                    }
                                }
                                if is_gp_currency(id) {
                                    samples[node_idx].direct_gp_cost += paid as f64;
                                }
                            }
                            samples[node_idx].actions_completed += buys as f64;
                            record_acquisition_bundle(
                                node,
                                &mut samples[node_idx],
                                ledger,
                                limit,
                                buys,
                                &sp.provides.items,
                                &sp.provides.currencies,
                            );
                        }
                    }
                }
                return true;
            }
            SourceKind::SellItem { item_id: sold, .. } => {
                let price = sales::price(catalog, sold);
                if price > 0 && !plan.active_working_profile.locked_bank_items.contains(sold) {
                    let avail = credited_item(ledger, sold);
                    if avail > 0 {
                        let units = avail.min(if is_root {
                            match req.mode {
                                CalcMode::TargetQuantity(_) => limit.div_ceil(price),
                                _ => limit,
                            }
                        } else {
                            limit.div_ceil(price)
                        });
                        if units > 0 {
                            bill.insert(sold.clone(), units);
                            let proceeds = units.saturating_mul(price).min(i64::MAX as u64);
                            samples[node_idx].actions_completed += units as f64;
                            samples[node_idx].qty_produced += proceeds as f64;
                            samples[node_idx].direct_gp_gained += proceeds as f64;
                            if !is_root && proceeds > limit {
                                ledger.release_surplus(
                                    node,
                                    &mut samples[node_idx],
                                    proceeds - limit,
                                );
                            }
                        }
                    }
                }
                return true;
            }
            SourceKind::BuryItem { item_id: bone_id } => {
                let avail = credited_item(ledger, bone_id);
                if avail > 0 {
                    let gain =
                        bury_reward_per_item(catalog, &ledger.active_profile_for_sim(), bone_id)
                            .max(1);
                    let drawn = avail.min(if is_root { limit } else { limit.div_ceil(gain) });
                    bill.insert(bone_id.clone(), drawn);
                    let produced = drawn.saturating_mul(gain);
                    samples[node_idx].actions_completed += drawn as f64;
                    samples[node_idx].qty_produced += produced as f64;
                }
                return true;
            }
            _ => {}
        }

        if let Some(st) = source_kind_to_skill_target(
            catalog,
            &node.source_kind,
            node.fishing_priority_product_id.as_deref(),
            node.artisan_reward_mode_id.as_deref(),
        ) {
            let cfg = SkillSimConfig {
                cancel_token: plan.cancel_token.clone(),
                stop_condition: if !is_root
                    || (matches!(req.mode, CalcMode::TargetQuantity(_))
                        && !node.counts_skill_actions(catalog))
                {
                    StopCondition::TargetItemQty {
                        item_id: node.item_id.clone(),
                        quantity: limit,
                    }
                } else if by_traps || limit == u64::MAX {
                    StopCondition::UntilRequiredDepleted
                } else {
                    StopCondition::Actions(limit)
                },
                progression_mode: prog,
                max_duration_hours: 1_000.0,
                enforce_ingredient_stock: true,
                stop_on_death: true,
                time_weather: req.time_weather.clone(),
                ignore_unlock_requirements: req.preview_locked,
                evaluate_mastery_hints: eval_mastery_hints,
                collect_stat_provenance: capture_stats,
                ..SkillSimConfig::default()
            };
            let res = {
                let base_sim = ledger.active_profile_for_sim();
                let sim_profile = if temporary.is_empty() {
                    base_sim
                } else {
                    let mut p = base_sim.into_owned();
                    for (id, &qty) in temporary {
                        let next = ledger.available_item(id).saturating_add(qty);
                        p.owned_pool.bank_quantities.insert(id.clone(), next);
                        p.owned_pool.consumable_quantities.remove(id);
                    }
                    std::borrow::Cow::Owned(p)
                };
                match (&st, cooking) {
                    (SkillActionTarget::Cooking { recipe_id }, Some(rows)) => {
                        crate::skills::artisan::simulate_cooking(
                            catalog,
                            &sim_profile,
                            &sim_loadout,
                            &st,
                            recipe_id,
                            &cfg,
                            rng,
                            Some(rows),
                            None,
                        )
                    }
                    _ => simulate_skill_trial(catalog, &sim_profile, &sim_loadout, &st, &cfg, rng),
                }
            };
            for (cid, qty) in skill_charges(&node.loadout, &res) {
                if qty > 0
                    && !node.self_sustain_items.contains(&cid)
                    && is_deplete_consumable_on_loadout(catalog, &node.loadout, &cid)
                    && consumable_qty_override_for_item(&node.loadout, &cid).is_none()
                    && ledger.available_item(&cid) < qty
                {
                    return false;
                }
            }
            record_skill_outcome(
                catalog,
                node,
                &res,
                ledger,
                &mut samples[node_idx],
                capture_stats,
            );
            for (iid, &q) in &res.ingredients_consumed {
                bill.insert(iid.clone(), q);
            }
            for (cid, &q) in &res.currency_spent {
                ledger.draw_currency(cid, q);
            }
        } else if let Some(pt) =
            source_kind_to_passive_target(&node.source_kind, Some(&node.item_id))
        {
            let mut passive_profile = ledger.passive_profile(&req.profile);
            // A planted crop or ranching enclosure snapshot can be harvested only once across branches.
            for previous in samples.iter() {
                for key in &previous.replay_passive_slots {
                    if let Some(plot) = key.strip_prefix("farm_plot:")
                        && let Some(assignment) =
                            passive_profile.farming.plot_assignments.get_mut(plot)
                    {
                        assignment.crop = None;
                        assignment.recipe_id = None;
                        assignment.is_growing = None;
                        assignment.providing_bonuses = false;
                    } else if let Some(land) = key.strip_prefix("ranch_land:") {
                        if let Some(enclosure) = passive_profile.ranching.enclosures.get_mut(land) {
                            enclosure.animals.clear();
                        }
                        if let Some(snap) = passive_profile.ranching.snapshot.as_mut() {
                            snap.lands.remove(land);
                        }
                    }
                }
            }
            for (id, &qty) in temporary {
                let next = ledger.available_item(id).saturating_add(qty);
                passive_profile
                    .owned_pool
                    .bank_quantities
                    .insert(id.clone(), next);
                passive_profile.owned_pool.consumable_quantities.remove(id);
            }
            let has_item_costs = !source_direct_costs(catalog, &node.source_kind)
                .items
                .is_empty();
            let (target_qty, dur_cap) = match &pt {
                PassiveTarget::Ranching { .. } => (1_000_000_000u64, Some(168.0)),
                PassiveTarget::Farming { .. } | PassiveTarget::GrainMill { .. } => {
                    if has_item_costs {
                        (1_000_000_000u64, None)
                    } else {
                        (0u64, Some(168.0))
                    }
                }
            };
            let target_qty = if limit == u64::MAX { target_qty } else { limit };
            let mut demand = PassiveDemand {
                demand_id: node.node_path_key.clone(),
                target: pt,
                target_quantity: target_qty,
                duration_hours_cap: dur_cap,
                assume_infinite_inputs: false,
                ..PassiveDemand::farming("", target_qty)
            };
            if let Some(ov) = &node.override_cfg {
                demand.slot_override = ov.passive_slots;
                demand.compost_override = ov.compost_override.clone();
                demand.water_override = ov.water_override;
                demand.automated_override = ov.automated_override;
            }
            demand.loadout_override = Some(sim_loadout);
            let schedule = req.effective_afk_schedule();
            let mut pplan = partition_supply_slots(
                catalog,
                &passive_profile,
                &[demand],
                &schedule,
                req.displace_global_buffs,
                false,
            );
            if let Some(pens) = passive_starts.ranching {
                pplan.ranching = pens.clone();
            }
            let planned_start = passive_starts.node_start(node_idx);
            let delayed = (planned_start > passive_starts.base_hours)
                .then(|| BTreeMap::from([(node.node_path_key.clone(), planned_start)]));
            let res = crate::passive::simulate_passive_order_at(
                catalog,
                &passive_profile,
                &pplan,
                rng,
                false,
                plan.cancel_token.as_ref(),
                passive_starts.base_hours,
                delayed.as_ref(),
            );
            // Keep the phase that produced these rolls. The timing ledger
            // schedules shared slots and dependencies after funding. A later
            // start may require a replay against a different check-in window.
            if let Some(allocation) = pplan.allocations.first() {
                record_replay_passive_slots(&mut samples[node_idx], allocation);
                samples[node_idx].replay_passive_start_hours = Some(planned_start);
            }
            let slots_len = pplan
                .allocations
                .first()
                .map_or(0, |a| a.assigned_slots.len());
            let prod = res.products.get(&node.item_id).copied().unwrap_or(0);
            samples[node_idx].passive_wall_hours = res
                .demand_wall_hours
                .get(&node.node_path_key)
                .copied()
                .unwrap_or(res.passive_wall_hours);
            samples[node_idx].active_hours += res.active_overhead_hours;
            samples[node_idx].duration_capped |=
                dur_cap.is_some_and(|cap| samples[node_idx].passive_wall_hours + 1e-9 >= cap);
            samples[node_idx].passive_slots_allocated = slots_len;
            samples[node_idx].qty_produced += prod as f64;
            samples[node_idx].actions_completed +=
                res.harvests_completed.values().copied().sum::<u64>() as f64;
            for (cid, &q) in &res.currencies_consumed {
                if q == 0 {
                    continue;
                }
                ledger.draw_currency(cid, q);
                *samples[node_idx]
                    .replay_currencies_spent
                    .entry(cid.clone())
                    .or_default() += q;
            }
            samples[node_idx].direct_gp_cost += res.direct_gp_cost as f64;
            for (sid, &xp) in &res.xp_by_skill {
                *samples[node_idx]
                    .xp_by_skill
                    .entry(sid.clone())
                    .or_insert(0.0) += xp;
            }
            for (bid, &q) in &res.byproducts {
                if bid != &node.item_id && q > 0 {
                    ledger.deposit_byproduct(node_idx, bid, q);
                    *samples[node_idx]
                        .byproducts_produced
                        .entry(bid.clone())
                        .or_insert(0.0) += q as f64;
                }
            }
            for (iid, &q) in &res.ingredients_consumed {
                bill.insert(iid.clone(), q);
                if q > 0 && !node.child_for_item.contains_key(iid) {
                    *samples[node_idx]
                        .replay_passive_consumables
                        .entry(iid.clone())
                        .or_default() += q;
                }
            }
            for (aid, &q) in res
                .automation_items_consumed
                .iter()
                .chain(res.compost_consumed.iter())
            {
                if q == 0 {
                    continue;
                }
                let drawn = ledger.draw_item(aid, q);
                if drawn < q {
                    return false;
                }
                *samples[node_idx]
                    .replay_passive_consumables
                    .entry(aid.clone())
                    .or_default() += drawn;
                *samples[node_idx]
                    .consumables_consumed
                    .entry(aid.clone())
                    .or_insert(0.0) += drawn as f64;
                samples[node_idx].non_self_farmed_consumable_gp_cost +=
                    drawn as f64 * item_opportunity_value_gp(catalog, aid);
            }
            for (cid, &q) in &res.consumables_consumed {
                if q == 0 {
                    continue;
                }
                *samples[node_idx]
                    .replay_passive_consumables
                    .entry(cid.clone())
                    .or_default() += q;
                *samples[node_idx]
                    .consumables_consumed
                    .entry(cid.clone())
                    .or_insert(0.0) += q as f64;
                if is_deplete_consumable_on_loadout(catalog, &node.loadout, cid) {
                    let ov = consumable_qty_override_for_item(&node.loadout, cid);
                    let before = ov.unwrap_or_else(|| ledger.available_item(cid));
                    let drawn = ledger.draw_item(cid, q);
                    if ov.is_none() && drawn < q {
                        return false;
                    }
                    if q >= before && before > 0 {
                        samples[node_idx].consumable_depleted.insert(cid.clone());
                    }
                }
                if !node.self_sustain_items.contains(cid) {
                    samples[node_idx].non_self_farmed_consumable_gp_cost +=
                        q as f64 * item_opportunity_value_gp(catalog, cid);
                }
            }
        } else if is_root
            && let Some(ct) =
                source_kind_to_combat_target(catalog, &ledger.active, &node.source_kind)
        {
            let cfg = CombatSimConfig {
                fresh_slayer_tasks: matches!(req.mode, CalcMode::SteadyState),
                cancel_token: plan.cancel_token.clone(),
                progression_mode: prog,
                stop_on_death: true,
                max_duration_hours: 168.0,
                time_weather: req.time_weather.clone(),
                ignore_unlock_requirements: req.preview_locked,
                collect_stat_provenance: capture_stats,
                ..CombatSimConfig::default()
            };
            let res = simulate_combat_trial_with_config(
                catalog,
                &ledger.active_profile_for_sim(),
                &sim_loadout,
                &ct,
                if limit == u64::MAX {
                    CombatStopCondition::DurationHours(168.0)
                } else if matches!(node.source_kind, SourceKind::DungeonReward { .. }) {
                    CombatStopCondition::DungeonClears(limit)
                } else {
                    CombatStopCondition::Kills(limit)
                },
                cache,
                &cfg,
                rng,
            )
            .into_inventory();
            samples[node_idx].duration_capped |= limit == u64::MAX
                && res.stop_reason == crate::combat::CombatStopReason::DurationReached;
            for id in &node.self_sustain_items {
                let peak = if id == "MelvorBase:PrayerPoints" {
                    res.required_prayer_points
                } else {
                    let item_peak = res.required_items.get(id).copied().unwrap_or(0);
                    let food_peak = if !res.food_required_by_item.is_empty() {
                        res.food_required_by_item.get(id).copied().unwrap_or(0)
                    } else if node
                        .loadout
                        .food
                        .as_ref()
                        .is_some_and(|f| f.enabled && f.item_id == *id)
                    {
                        res.food_required
                    } else {
                        0
                    };
                    item_peak.max(food_peak)
                };
                if peak > 0 {
                    let prior_paid = samples[node_idx]
                        .consumables_consumed
                        .get(id)
                        .copied()
                        .unwrap_or(0.) as u64;
                    let min_entry = samples[node_idx]
                        .replay_minimum_inputs
                        .entry(id.clone())
                        .or_default();
                    *min_entry = (*min_entry).max(prior_paid.saturating_add(peak));
                }
            }
            record_combat_outcome(
                catalog,
                node,
                &res,
                ledger,
                &mut samples[node_idx],
                capture_stats,
            );
            if samples[node_idx].active_hours > 0.0 || samples[node_idx].actions_completed > 0.0 {
                let mut ensure_passive_food = |food: &Option<ConsumableSlotConfig>| {
                    if let Some(f) = food.as_ref()
                        && f.enabled
                        && node.self_sustain_items.contains(&f.item_id)
                        && food_has_passive_bonuses(catalog, &f.item_id)
                    {
                        let min_entry = samples[node_idx]
                            .replay_minimum_inputs
                            .entry(f.item_id.clone())
                            .or_default();
                        *min_entry = (*min_entry).max(1);
                    }
                };
                ensure_passive_food(&node.loadout.food);
                if matches!(node.source_kind, SourceKind::SlayerMaster { .. }) {
                    for eid in &res.slayer_fought_enemies {
                        if let Some(elo) = plan
                            .active_working_profile
                            .slayer_preferences
                            .enemy_loadouts
                            .get(eid)
                        {
                            ensure_passive_food(&elo.food);
                        }
                    }
                }
            }
        }
        true
    }

    // Bracket in actions to handle recipes with variable output. Replaying the same seed keeps
    // success, doubling and preservation rolls paired across candidate sizes.
    let root = &plan.nodes[plan.root_idx];
    let trap_id = stock::hunt_trap(catalog, req, root);
    let search = !root.child_for_consumable.is_empty()
        || ((convertible(catalog, &root.source_kind)
            || matches!(
                root.source_kind,
                SourceKind::ShopPurchase { .. } | SourceKind::SellItem { .. }
            ))
            && root.child_for_item.values().any(|&c| {
                !plan.nodes[c].is_currency && convertible(catalog, &plan.nodes[c].source_kind)
            }));
    let fixed = match req.mode {
        CalcMode::TargetQuantity(q) => Some(q),
        _ => None,
    };
    let mut limit = fixed.unwrap_or(if search {
        plan.stock_probe.filter(|&n| n > 0).unwrap_or(64)
    } else {
        u64::MAX
    });
    let mut low = 0;
    let mut high = None;
    let mut best = None;
    let mut probes = [0, 0].into_iter();
    let mut cooking =
        (search && fixed.is_none()).then(crate::skills::artisan::CookingReplay::default);
    loop {
        let mut ledger = TrialStockLedger::from_profile(&plan.active_working_profile);
        let mut samples = vec![NodeTrialSample::default(); plan.nodes.len()];
        let valid = fund_batch(
            catalog,
            req,
            plan,
            plan.root_idx,
            limit,
            &mut ledger,
            &mut samples,
            cache,
            trial_seed,
            capture_stats,
            passive_starts,
            cooking.as_mut(),
            eval_mastery_hints,
        );
        // A fixed order has only one acceptable bill. Never downsize it
        // to a smaller, apparently successful order when a source runs out.
        if fixed.is_some() {
            if valid {
                best = Some((ledger, samples));
            }
            break;
        }
        // The mill stops on units of output, including multi-unit batches.
        let reached = if let Some(id) = trap_id {
            samples[plan.root_idx]
                .consumables_consumed
                .get(id)
                .copied()
                .unwrap_or(0.) as u64
        } else if matches!(root.source_kind, SourceKind::Passive { .. })
            || matches!(&root.source_kind,
            SourceKind::Recipe { skill_id, .. } if skill_id == "MelvorBase:Farming")
        {
            samples[plan.root_idx].qty_produced as u64
        } else {
            samples[plan.root_idx].actions_completed as u64
        };
        if low == 0
            && high.is_none()
            && limit > 64
            && plan.stock_probe == Some(limit)
            && (!ledger.byproduct_credits.is_empty()
                || samples.iter().any(|n| !n.consumable_depleted.is_empty()))
        {
            // A different roll can still cross a depletion threshold or
            // pay a sibling with a side drop. Use the original bracket.
            limit = 64;
            continue;
        }
        if valid {
            best = Some((ledger, samples));
            if reached < limit || !search || limit == u64::MAX {
                break;
            }
            low = reached;
        } else {
            if high.is_none() && search {
                if let Some(guess) =
                    stock::boundary(catalog, req, plan, &samples, reached, trial_seed)
                {
                    probes = [guess, guess.saturating_add(1)].into_iter();
                } else if low == 0 && limit > 64 {
                    // A side drop or a different limiting ingredient can make
                    // the preview a poor guide. Restore the cold search.
                    limit = 64;
                    continue;
                }
            }
            high = Some(reached.min(limit));
        }
        if let Some(upper) = high {
            if upper <= low + 1 {
                break;
            }
            // Preservation, shared costs and rounded yields can move the
            // boundary. Only full replays update either bound or the result.
            limit = probes
                .find(|&n| low < n && n < upper)
                .unwrap_or_else(|| low + (upper - low) / 2);
        } else {
            limit = low.saturating_mul(4);
        }
    }
    let (ledger, mut samples) = best.unwrap_or_else(|| {
        (
            TrialStockLedger::from_profile(&plan.active_working_profile),
            vec![NodeTrialSample::default(); plan.nodes.len()],
        )
    });
    for sample in &mut samples {
        sample.qty_produced += sample.qty_from_bank + sample.qty_from_side_drops;
    }
    let mut result = finalize_trial_sample(catalog, req, plan, samples, &ledger, 0.0);
    if let Some(q) = fixed {
        result.node_samples[plan.root_idx].qty_demanded = q as f64;
        result.incomplete |= result.output_quantity < q as f64;
    }
    result
}

// ==================== Multi-Trial Report Aggregator ====================

pub(crate) fn xp_stock_shortfall(
    plan: &ResolvedDagPlan,
    samples: &[ChainTrialSample],
) -> Option<String> {
    let missing: BTreeSet<_> = samples
        .iter()
        .filter_map(|s| s.xp_stock_stop)
        .map(|i| plan.nodes[i].display_name.as_str())
        .collect();
    (!missing.is_empty()).then(|| format!(
        "The reported work stops at the last affordable batch in stock-limited trials. Continuing requires more {}.",
        missing.into_iter().collect::<Vec<_>>().join(", ")
    ))
}

pub(crate) fn aggregate_chain_trials(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    samples: &[ChainTrialSample],
    stage: u8,
) -> ChainSimulationReport {
    let n = samples.len().max(1) as f64;
    let node_count = plan.nodes.len();

    let mean_output_qty = samples.iter().map(|s| s.output_quantity).sum::<f64>() / n;
    let mean_active_h = samples.iter().map(|s| s.active_hours).sum::<f64>() / n;
    let mean_passive_h = samples.iter().map(|s| s.passive_wall_hours).sum::<f64>() / n;
    let wall_clock_hours = samples
        .iter()
        .map(|s| {
            s.elapsed_hours
                .unwrap_or_else(|| s.active_hours.max(s.passive_wall_hours))
        })
        .sum::<f64>()
        / n;
    let denom_h = match req.denominator {
        RateDenominator::ActiveTime => {
            denominator_hours(mean_active_h, mean_passive_h, req.denominator)
        }
        RateDenominator::WallClockMax => wall_clock_hours,
    };

    let mean_output_gp = samples.iter().map(|s| s.output_gp).sum::<f64>() / n;
    let mean_byproduct_gp = samples.iter().map(|s| s.byproduct_gp).sum::<f64>() / n;
    let mean_direct_gp = samples.iter().map(|s| s.direct_gp).sum::<f64>() / n;
    let mean_banked_gp = samples.iter().map(|s| s.banked_gp).sum::<f64>() / n;
    let mean_non_self_cons_gp = samples
        .iter()
        .map(|s| s.gp_non_self_farmed_consumables)
        .sum::<f64>()
        / n;
    let mean_raw_farmed_gp = samples.iter().map(|s| s.raw_farmed_inputs_gp).sum::<f64>() / n;
    let mean_raw_sell_net_gp = samples.iter().map(|s| s.raw_sell_net_gp).sum::<f64>() / n;

    let mean_chain_net_gp = mean_output_gp + mean_byproduct_gp
        - mean_direct_gp
        - mean_banked_gp
        - mean_non_self_cons_gp;
    let opportunity_cost_margin_total = mean_chain_net_gp - mean_raw_sell_net_gp;

    let mut xp_by_skill: BTreeMap<String, f64> = BTreeMap::new();
    let mut net_surplus_byproducts: BTreeMap<String, f64> = BTreeMap::new();
    let mut side_drops_credited: BTreeMap<String, f64> = BTreeMap::new();

    // Sum first so whole payments and action counts stay exact. Adding
    // 1 / n repeatedly can report less than one fully completed action.
    let average = |totals: &mut BTreeMap<String, f64>| {
        for total in totals.values_mut() {
            *total /= n;
        }
    };
    for s in samples {
        for (sid, &xp) in &s.xp_by_skill {
            *xp_by_skill.entry(sid.clone()).or_insert(0.0) += xp;
        }
        for (bid, &q) in &s.net_surplus_byproducts {
            *net_surplus_byproducts.entry(bid.clone()).or_insert(0.0) += q;
        }
        for (bid, &q) in &s.side_drops_credited {
            *side_drops_credited.entry(bid.clone()).or_insert(0.0) += q;
        }
    }

    average(&mut xp_by_skill);
    average(&mut net_surplus_byproducts);
    average(&mut side_drops_credited);

    let safe_div = |num: f64, den: f64| if den > 1e-12 { num / den } else { 0.0 };

    // Resolve reporting target skill from `req.mode`'s explicit `skill_id` first, falling back to
    // `plan.target_skill_id`.
    let mut report_target_skill_id: Option<String> = match &req.mode {
        CalcMode::TargetLevel {
            skill_id: Some(sid),
            ..
        }
        | CalcMode::TargetXp {
            skill_id: Some(sid),
            ..
        } => Some(sid.clone()),
        _ => plan.target_skill_id.clone(),
    };
    if matches!(req.mode, CalcMode::TargetLevel { .. })
        && report_target_skill_id.as_deref() == Some("MelvorBase:Combat")
    {
        report_target_skill_id = Some(resolve_combat_primary_skill(
            catalog,
            &plan.nodes[plan.root_idx].loadout,
        ));
    }

    let target_xp_for_map = |map: &BTreeMap<String, f64>| -> f64 {
        match report_target_skill_id.as_deref() {
            Some("MelvorBase:Combat") => map
                .iter()
                .filter(|(k, _)| catalog.skills.get(*k).is_some_and(|s| s.is_combat))
                .map(|(_, &v)| v)
                .sum(),
            Some(sid) => map.get(sid).copied().unwrap_or(0.0),
            None => map.values().sum(),
        }
    };

    let true_net_gp_per_hr = safe_div(mean_chain_net_gp, denom_h);
    let target_xp = target_xp_for_map(&xp_by_skill);
    let total_xp: f64 = xp_by_skill.values().sum();

    let effective_target_xp_per_hr = safe_div(target_xp, denom_h);
    let total_combined_xp_per_hr = safe_div(total_xp, denom_h);
    let opportunity_cost_margin_per_hr = safe_div(opportunity_cost_margin_total, denom_h);

    let xp_per_hr_by_skill: BTreeMap<String, f64> = xp_by_skill
        .iter()
        .map(|(k, &v)| (k.clone(), safe_div(v, denom_h)))
        .collect();

    let mean_ae_triggers = samples.iter().map(|s| s.auto_eat_triggers).sum::<f64>() / n;
    let mean_food = samples.iter().map(|s| s.food_consumed).sum::<f64>() / n;
    let death_probability = samples.iter().filter(|s| s.died).count() as f64 / n;
    let lethal_oneshot_warning = samples.iter().any(|s| s.lethal_oneshot_warning);

    // Per-trial distributions
    let mut time_vals = Vec::with_capacity(samples.len());
    let mut net_gp_vals = Vec::with_capacity(samples.len());
    let mut target_xp_vals = Vec::with_capacity(samples.len());
    let mut total_xp_vals = Vec::with_capacity(samples.len());
    let mut food_vals = Vec::with_capacity(samples.len());

    for s in samples {
        let th = s.denominator_hours;
        time_vals.push(th);
        let net = s.output_gp + s.byproduct_gp
            - s.direct_gp
            - s.banked_gp
            - s.gp_non_self_farmed_consumables;
        net_gp_vals.push(safe_div(net, th));
        let txp = target_xp_for_map(&s.xp_by_skill);
        target_xp_vals.push(safe_div(txp, th));
        total_xp_vals.push(safe_div(s.xp_by_skill.values().sum(), th));
        food_vals.push(safe_div(s.food_consumed, th));
    }

    // Build per-node aggregated NodeReports
    let mut flat_reports: Vec<NodeReport> = Vec::with_capacity(node_count);
    for idx in 0..node_count {
        let node = &plan.nodes[idx];
        let mut nr = NodeReport {
            node_path: node.node_path.clone(),
            node_path_key: node.node_path_key.clone(),
            item_id: node.item_id.clone(),
            display_name: node.display_name.clone(),
            is_self_sustain_consumable: node.is_self_sustain_consumable,
            source_id: node.source_id.clone(),
            source_kind: node
                .reported_source_kind
                .clone()
                .unwrap_or_else(|| node.source_kind.clone()),
            source_label: node.source_label.clone(),
            skill_id: node.skill_id.clone(),
            selection_reason: node.selection_reason,
            cycle_detected: node.cycle_detected,
            cycle_note: node.cycle_note.clone(),
            shared_stock_items: node.shared_stock_items.clone(),
            requirement_status: node.requirement_status.clone(),
            loadout_used: Some(node.loadout.clone()),
            ..NodeReport::default()
        };

        let mut cons_totals: BTreeMap<String, f64> = BTreeMap::new();
        let mut cons_depleted: BTreeSet<String> = BTreeSet::new();
        let mut ae_sum = 0.0;
        let mut food_sum = 0.0;
        let mut deaths = 0usize;

        for s in samples {
            let ns = &s.node_samples[idx];
            nr.qty_demanded += ns.qty_demanded;
            nr.qty_from_side_drops += ns.qty_from_side_drops;
            nr.qty_from_bank += ns.qty_from_bank;
            nr.qty_farmed += ns.qty_farmed;
            nr.qty_produced += ns.qty_produced;
            nr.active_hours += ns.active_hours;
            nr.passive_wall_hours += ns.passive_wall_hours;
            nr.passive_slots_allocated = nr.passive_slots_allocated.max(ns.passive_slots_allocated);
            nr.actions_completed += ns.actions_completed;
            nr.surplus_gp += ns.surplus_gp;
            nr.direct_gp_cost += ns.direct_gp_cost;
            nr.banked_gp_cost += ns.banked_gp_cost;
            nr.non_self_farmed_consumable_gp_cost += ns.non_self_farmed_consumable_gp_cost;
            ae_sum += ns.auto_eat_triggers;
            food_sum += ns.food_consumed;
            if ns.died {
                deaths += 1;
            }
            nr.lethal_oneshot_warning |= ns.lethal_oneshot_warning;
            for (sid, &xp) in &ns.xp_by_skill {
                *nr.xp_by_skill.entry(sid.clone()).or_insert(0.0) += xp;
            }
            for (bid, &q) in &ns.byproducts_produced {
                *nr.byproducts_produced.entry(bid.clone()).or_insert(0.0) += q;
            }
            for (cid, &q) in &ns.consumables_consumed {
                *cons_totals.entry(cid.clone()).or_insert(0.0) += q;
            }
            cons_depleted.extend(ns.consumable_depleted.iter().cloned());
            if nr.stat_breakdown.is_none() && ns.stat_breakdown.is_some() {
                nr.stat_breakdown = ns.stat_breakdown.clone();
            }
        }

        nr.qty_demanded /= n;
        nr.qty_from_side_drops /= n;
        nr.qty_from_bank /= n;
        nr.qty_farmed /= n;
        nr.qty_produced /= n;
        nr.active_hours /= n;
        nr.passive_wall_hours /= n;
        nr.actions_completed /= n;
        nr.surplus_gp /= n;
        nr.direct_gp_cost /= n;
        nr.banked_gp_cost /= n;
        nr.non_self_farmed_consumable_gp_cost /= n;
        ae_sum /= n;
        food_sum /= n;
        average(&mut nr.xp_by_skill);
        average(&mut nr.byproducts_produced);
        average(&mut cons_totals);

        // Unused alternatives can remain in the tree for inspection. Only
        // report a supply cycle if this job actually needed that branch.
        if nr.qty_demanded == 0.0 && !node.is_self_sustain_consumable {
            nr.cycle_detected = false;
            nr.cycle_note = None;
        }
        let node_h = denominator_hours(nr.active_hours, nr.passive_wall_hours, req.denominator);
        nr.auto_eat_triggers_per_hr = safe_div(ae_sum, node_h);
        nr.food_per_hr = safe_div(food_sum, node_h);
        nr.death_probability = deaths as f64 / n;

        // Populate ConsumableUsageSummary entries
        let working_profile = &plan.active_working_profile;
        for (cid, total_consumed) in cons_totals {
            let is_curr = catalog.currencies.contains_key(&cid) || is_gp_currency(&cid);
            let mode = if let SourceKind::SlayerMaster { master_id } = &node.source_kind {
                let has_finite_debit = samples.iter().any(|s| {
                    s.node_samples[idx]
                        .replay_finite_debits
                        .get(&cid)
                        .copied()
                        .unwrap_or(0)
                        > 0
                });
                if has_finite_debit {
                    DepletionMode::Deplete
                } else if node.self_sustain_items.contains(&cid) {
                    DepletionMode::SelfSustain
                } else {
                    // Since zero finite stock was debited, never let an inactive `Deplete` slot outrank `Infinite`.
                    let mode_rank = |m: DepletionMode| match m {
                        DepletionMode::Infinite => 3,
                        DepletionMode::SelfSustain => 2,
                        DepletionMode::Deplete => 1,
                    };
                    let mut best: Option<DepletionMode> = consumable_mode_for_item_opt(
                        catalog,
                        Some(working_profile),
                        &node.loadout,
                        &cid,
                        req.preview_locked,
                    );
                    if let Some(master) = catalog.slayer_masters.get(master_id) {
                        let pool = crate::combat::slayer::slayer_supply_pool(
                            catalog,
                            working_profile,
                            master,
                            req.preview_locked,
                        );
                        for (eid, _) in pool {
                            if let Some(elo) =
                                working_profile.slayer_preferences.enemy_loadouts.get(&eid)
                                && let Some(m) = consumable_mode_for_item_opt(
                                    catalog,
                                    Some(working_profile),
                                    elo,
                                    &cid,
                                    req.preview_locked,
                                )
                                && best.is_none_or(|cur| mode_rank(m) > mode_rank(cur))
                            {
                                best = Some(m);
                            }
                        }
                    }
                    best.unwrap_or(DepletionMode::Deplete)
                }
            } else {
                consumable_mode_for_item(
                    catalog,
                    Some(working_profile),
                    &node.loadout,
                    &cid,
                    req.preview_locked,
                )
            };
            let start_stock = if is_curr || cid == "MelvorBase:PrayerPoints" {
                working_profile.owned_pool.currency(&cid).max(0) as u64
            } else {
                let mut ov = consumable_qty_override_for_item(&node.loadout, &cid);
                if ov.is_none()
                    && let SourceKind::SlayerMaster { master_id } = &node.source_kind
                    && let Some(master) = catalog.slayer_masters.get(master_id)
                {
                    let pool = crate::combat::slayer::slayer_supply_pool(
                        catalog,
                        working_profile,
                        master,
                        req.preview_locked,
                    );
                    for (eid, _) in pool {
                        if let Some(elo) =
                            working_profile.slayer_preferences.enemy_loadouts.get(&eid)
                            && let Some(qty) = consumable_qty_override_for_item(elo, &cid)
                        {
                            ov = Some(qty);
                            break;
                        }
                    }
                }
                ov.unwrap_or_else(|| working_profile.owned_pool.consumable_quantity(&cid))
            };
            let burn_rate = safe_div(total_consumed, node_h);
            let runtime = if mode == DepletionMode::Deplete && burn_rate > 1e-9 {
                Some(start_stock as f64 / burn_rate)
            } else {
                None
            };
            let gp_cost = if node.self_sustain_items.contains(&cid) {
                0.0
            } else {
                total_consumed * item_opportunity_value_gp(catalog, &cid)
            };
            nr.consumables.push(ConsumableUsageSummary {
                display_name: display_name_for_item_or_currency(catalog, &cid, is_curr),
                item_id: cid.clone(),
                depletion_mode: mode,
                starting_stock: start_stock,
                total_consumed,
                burn_rate_per_hr: burn_rate,
                stock_runtime_hours: runtime,
                depleted_mid_run: cons_depleted.contains(&cid),
                gp_cost,
            });
        }

        // Populate StatBreakdown lazily for root or nodes without captured trial stats
        if nr.stat_breakdown.is_none()
            && let Some(sid) = &node.skill_id
        {
            let mut ctx = ModifierContext::for_skill(sid);
            if let Some(first) = samples.first() {
                ctx.displaced_farming_plots
                    .clone_from(&first.displaced.plots);
                ctx.displaced_ranching_lands
                    .clone_from(&first.displaced.lands);
            }
            nr.stat_breakdown = Some(aggregate_stats(
                catalog,
                &plan.active_working_profile,
                &node.loadout,
                &ctx,
            ));
        }

        // Populate structured ActivityDropSummary (whole drop pool: primary + byproducts + GP + EV openables)
        let node_direct_gp = samples
            .iter()
            .map(|s| s.node_samples[idx].direct_gp_gained)
            .sum::<f64>()
            / n;
        let is_root_node = idx == plan.root_idx;
        if !is_root_node || !node.is_currency || !is_gp_currency(&node.item_id) {
            nr.earned_gp = node_direct_gp;
        }
        let rate_h = if is_root_node { denom_h } else { node_h };
        let mut drops: Vec<ActivityDropSummary> = Vec::new();
        let mut seen_drop_ids: BTreeSet<String> = BTreeSet::new();

        if !node.is_currency
            && !node.is_reward_mode_activity()
            && catalog.items.contains_key(&node.item_id)
            && nr.qty_produced > 1e-9
        {
            let (unit_gp, is_openable_ev) = item_drop_value_gp(catalog, &node.item_id);
            let kept = if is_root_node {
                should_keep_root_item(req, &node.item_id)
            } else {
                false
            };
            let kept_globally = req.profile.keep_items.contains(&node.item_id);
            let total_gp = if kept { 0.0 } else { nr.qty_produced * unit_gp };
            seen_drop_ids.insert(node.item_id.clone());
            drops.push(ActivityDropSummary {
                item_id: node.item_id.clone(),
                display_name: display_name_for_item_or_currency(catalog, &node.item_id, false),
                is_currency: false,
                qty_per_hr: safe_div(nr.qty_produced, rate_h),
                total_qty: nr.qty_produced,
                unit_gp,
                is_openable_ev,
                gp_per_hr: safe_div(total_gp, rate_h),
                total_gp,
                kept,
                kept_globally,
                is_primary: true,
            });
        } else if node.is_currency && nr.qty_produced > 1e-9 {
            let is_gp = is_gp_currency(&node.item_id);
            let unit_gp = if is_gp { 1.0 } else { 0.0 };
            let total_gp = nr.qty_produced * unit_gp;
            seen_drop_ids.insert(node.item_id.clone());
            drops.push(ActivityDropSummary {
                item_id: node.item_id.clone(),
                display_name: display_name_for_item_or_currency(catalog, &node.item_id, true),
                is_currency: true,
                qty_per_hr: safe_div(nr.qty_produced, rate_h),
                total_qty: nr.qty_produced,
                unit_gp,
                is_openable_ev: false,
                gp_per_hr: safe_div(total_gp, rate_h),
                total_gp,
                kept: false,
                kept_globally: false,
                is_primary: true,
            });
        }

        for (bid, &q) in &nr.byproducts_produced {
            if q <= 1e-9 || seen_drop_ids.contains(bid) {
                continue;
            }
            let (unit_gp, is_openable_ev) = item_drop_value_gp(catalog, bid);
            let kept = should_keep_byproduct(req, node.override_cfg.as_ref(), bid);
            let kept_globally = req.profile.keep_items.contains(bid);
            let total_gp = if kept { 0.0 } else { q * unit_gp };
            seen_drop_ids.insert(bid.clone());
            drops.push(ActivityDropSummary {
                item_id: bid.clone(),
                display_name: display_name_for_item_or_currency(catalog, bid, false),
                is_currency: false,
                qty_per_hr: safe_div(q, rate_h),
                total_qty: q,
                unit_gp,
                is_openable_ev,
                gp_per_hr: safe_div(total_gp, rate_h),
                total_gp,
                kept,
                kept_globally,
                is_primary: false,
            });
        }

        if node_direct_gp > 1e-9 && !seen_drop_ids.contains("MelvorBase:GoldPieces") {
            drops.push(ActivityDropSummary {
                item_id: "MelvorBase:GoldPieces".to_string(),
                display_name: display_name_for_item_or_currency(
                    catalog,
                    "MelvorBase:GoldPieces",
                    true,
                ),
                is_currency: true,
                qty_per_hr: safe_div(node_direct_gp, rate_h),
                total_qty: node_direct_gp,
                unit_gp: 1.0,
                is_openable_ev: false,
                gp_per_hr: safe_div(node_direct_gp, rate_h),
                total_gp: node_direct_gp,
                kept: false,
                kept_globally: false,
                is_primary: false,
            });
        }

        drops.sort_by(|a, b| {
            b.gp_per_hr
                .total_cmp(&a.gp_per_hr)
                .then_with(|| (b.qty_per_hr * b.unit_gp).total_cmp(&(a.qty_per_hr * a.unit_gp)))
                .then_with(|| b.qty_per_hr.total_cmp(&a.qty_per_hr))
                .then_with(|| a.item_id.cmp(&b.item_id))
        });
        nr.drops = drops;
        nr.active_buffs = nr
            .stat_breakdown
            .as_ref()
            .map(summarize_active_buffs)
            .unwrap_or_default();

        flat_reports.push(nr);
    }

    // Step-only rates for root node
    let root_nr = &flat_reports[plan.root_idx];
    let root_node = &plan.nodes[plan.root_idx];
    let root_step_h = denominator_hours(
        root_nr.active_hours,
        root_nr.passive_wall_hours,
        req.denominator,
    );
    let root_target_xp = target_xp_for_map(&root_nr.xp_by_skill);
    let step_only_xp_per_hr = safe_div(root_target_xp, root_step_h);
    let mean_root_inputs_val = samples
        .iter()
        .map(|s| s.root_direct_inputs_value_gp)
        .sum::<f64>()
        / n;
    let root_is_gp_currency = root_node.is_currency && is_gp_currency(&root_node.item_id);
    let mean_root_direct_gp_gained = if root_is_gp_currency {
        0.0
    } else {
        samples
            .iter()
            .map(|s| s.node_samples[plan.root_idx].direct_gp_gained)
            .sum::<f64>()
            / n
    };
    let root_byproduct_gp: f64 = root_nr
        .byproducts_produced
        .iter()
        .filter(|(k, _)| !should_keep_byproduct(req, root_node.override_cfg.as_ref(), k))
        .map(|(k, &q)| q * item_drop_value_gp(catalog, k).0)
        .sum();
    let step_only_gp_per_hr = safe_div(
        mean_output_gp + root_byproduct_gp + mean_root_direct_gp_gained
            - root_nr.direct_gp_cost
            - mean_root_inputs_val
            - root_nr.non_self_farmed_consumable_gp_cost,
        root_step_h,
    );

    let activity_drops = flat_reports[plan.root_idx].drops.clone();
    let active_buffs = flat_reports[plan.root_idx].active_buffs.clone();

    // Reconstruct recursive NodeReport tree bottom-up
    let root = build_node_tree(plan, &flat_reports, plan.root_idx);

    let mut warnings = Vec::new();
    if samples.iter().any(|s| s.schedule_unresolved) {
        warnings.push("Some ingredient start times could not be reconciled. Check the passive steps separately before relying on this time.".into());
    }
    let unmet_xp_goals = samples.iter().filter(|s| s.xp_goal_unmet).count();
    if unmet_xp_goals > 0 {
        warnings.push(format!(
            "{unmet_xp_goals} of {} trials fell short of the requested skill XP goal.",
            samples.len()
        ));
        if let Some(reason) = xp_stock_shortfall(plan, samples) {
            warnings.push(reason);
        }
    }
    if matches!(req.mode, CalcMode::MaxFromStock) {
        let capped = samples
            .iter()
            .filter(|sample| sample.node_samples.iter().any(|n| n.duration_capped))
            .count();
        if capped > 0 {
            warnings.push(format!(
                "Simulation time limit reached in {capped}/{} trials. Output is a lower bound. The remaining stock may support more actions.",
                samples.len()
            ));
        }
    }
    let incomplete_trials = samples.iter().filter(|s| s.incomplete).count();
    if !req.preview_locked && !root.requirement_status.is_unlocked() {
        warnings.push(format!(
            "{} is locked for the current profile.",
            root.display_name
        ));
    } else if matches!(req.mode, CalcMode::MaxFromStock)
        && mean_output_qty <= 0.
        && root.actions_completed <= 0.
        && root.active_hours <= 0.
    {
        warnings.push(stock::shortage(catalog, req, plan));
    } else {
        if (matches!(req.mode, CalcMode::MaxFromStock)
            || plan.hunt_sample.is_some_and(|b| b.by_traps))
            && (root.actions_completed > 0. || root.active_hours > 0.)
            && let Some(item) = catalog.items.get(&root.item_id)
        {
            let empty = samples.iter().filter(|s| s.output_quantity <= 0.).count();
            if empty > 0 {
                warnings.push(format!(
                    "{empty} of {} trials produced no {} from the available stock. Averages include these trials.",
                    samples.len(), item.display_name
                ));
            }
        }
        if incomplete_trials > 0 {
            warnings.push(format!(
                "{incomplete_trials} of {} trials stopped before completing the chain. Reported times include work completed before the interruption.",
                samples.len()
            ));
        }
    }
    for (node, report) in plan.nodes.iter().zip(&flat_reports) {
        if matches!(req.mode, CalcMode::MaxFromStock)
            && node.parent_idx.is_some()
            && matches!(node.selection_reason, SourceSelectionReason::AutoOptimized)
            && let Some(pref) = req.profile.preferred_sources.get(&node.item_id)
            && *pref != node.source_id
            && let Some(source) = pinned_candidate(
                &access::item_sources_for_chain(
                    catalog,
                    req,
                    &node.item_id,
                    Some(&node.node_path_key),
                    None,
                ),
                pref,
            )
            && !stock::compatible_preference(catalog, &source.kind)
        {
            warnings.push(format!(
                "Max From Stock cannot use the saved {} source for {}. Using {} for this order.",
                source.label, report.display_name, report.source_label
            ));
        }
        let shortfall = report.qty_produced - report.qty_demanded < -1e-9;
        if shortfall
            && let Some(hint) = mining_shortfall_hint(catalog, req, node, &report.display_name)
        {
            warnings.push(hint);
        }
        if shortfall && let Some(hint) = slots::shortfall(catalog, req, report) {
            warnings.push(hint);
        }
        match &node.source_kind {
            SourceKind::UseBankStock if shortfall => {
                warnings.push(format!(
                    "Missing {:.2} {}. Available stock supplied {:.2} of {:.2} required. Check the selected source and its unlocks.",
                    report.qty_demanded - report.qty_produced, report.display_name, report.qty_produced, report.qty_demanded,
                ));
            }
            SourceKind::ShopPurchase { purchase_id }
                if shortfall
                    && catalog
                        .shop_purchases
                        .get(purchase_id)
                        .is_some_and(|purchase| purchase.default_buy_limit > 0) =>
            {
                warnings.push(format!("{} has a limited number of purchases. The modeled chain supplied {:.2} of {:.2} requested {}.",
                    report.source_label, report.qty_produced, report.qty_demanded, report.display_name));
            }
            SourceKind::QuestReward { .. } | SourceKind::MasteryGuildReward { .. }
                if report.qty_demanded > 0.0 =>
            {
                if shortfall {
                    warnings.push(format!("{} is a one-time reward. The modeled chain supplied {:.2} of {:.2} requested {}.",
                        report.source_label, report.qty_produced, report.qty_demanded, report.display_name));
                }
                if let SourceKind::QuestReward { quest_id } = &node.source_kind
                    && req.profile.claimable_quests.contains(quest_id)
                    && report.actions_completed > 0.
                {
                    warnings.push(format!(
                        "Claim {} in game before using its rewards.",
                        report.source_label
                    ));
                } else if report.qty_farmed > 0.0 {
                    warnings.push(format!(
                        "Time and prerequisites to earn {} are outside this chain estimate.",
                        report.source_label
                    ));
                }
            }
            _ => {}
        }
    }
    if lethal_oneshot_warning {
        warnings.push("Lethal Auto-Eat one-shot risk detected in chain.".to_string());
    }
    let any_cycle_detected =
        plan.any_cycle_detected && flat_reports.iter().any(|r| r.cycle_detected);
    if any_cycle_detected {
        warnings.push("One or more supply-chain cycles were detected.".to_string());
    }

    let displaced = displacement::Displacement::across(samples);
    ChainSimulationReport {
        stage,
        trials_completed: samples.len(),
        blocked_reason: None,
        goal_completed_trials: matches!(
            req.mode,
            CalcMode::TargetQuantity(_) | CalcMode::TargetLevel { .. } | CalcMode::TargetXp { .. }
        )
        .then(|| {
            samples
                .iter()
                .filter(|s| !s.incomplete && !s.xp_goal_unmet && !s.died)
                .count()
        }),
        target: req.target.clone(),
        mode: req.mode.clone(),
        denominator: req.denominator,
        objective: req.objective,
        target_skill_id: report_target_skill_id,
        any_cycle_detected,
        output_quantity: mean_output_qty,
        output_is_actions: matches!(root_node.source_kind, SourceKind::Recipe { .. })
            && root_node.counts_skill_actions(catalog),
        active_hours: mean_active_h,
        passive_wall_hours: mean_passive_h,
        wall_clock_hours,
        denominator_hours: denom_h,
        output_gp: mean_output_gp,
        byproduct_gp: mean_byproduct_gp,
        direct_gp: mean_direct_gp,
        banked_gp: mean_banked_gp,
        gp_non_self_farmed_consumables: mean_non_self_cons_gp,
        raw_farmed_inputs_gp: mean_raw_farmed_gp,
        opportunity_cost_margin_total,
        true_net_gp_per_hr,
        effective_target_xp_per_hr,
        total_combined_xp_per_hr,
        xp_by_skill,
        xp_per_hr_by_skill,
        step_only_xp_per_hr,
        step_only_gp_per_hr,
        opportunity_cost_margin_per_hr,
        net_surplus_byproducts,
        side_drops_credited,
        activity_drops,
        active_buffs,
        auto_eat_triggers_per_hr: safe_div(mean_ae_triggers, denom_h),
        food_per_hr: safe_div(mean_food, denom_h),
        death_probability,
        lethal_oneshot_warning,
        time_hours_dist: compute_distribution_summary(&time_vals),
        net_gp_per_hr_dist: compute_distribution_summary(&net_gp_vals),
        target_xp_per_hr_dist: compute_distribution_summary(&target_xp_vals),
        total_xp_per_hr_dist: compute_distribution_summary(&total_xp_vals),
        food_per_hr_dist: compute_distribution_summary(&food_vals),
        root,
        displaced_farming_plots: displaced.plots,
        displaced_ranching_lands: displaced.lands,
        afk_schedule_report: None,
        warnings,
    }
}

pub(crate) fn consumable_mode_for_item_opt(
    catalog: &GameCatalog,
    profile: Option<&PlayerProfile>,
    loadout: &SkillLoadout,
    item_id: &str,
    ignore_unlock_requirements: bool,
) -> Option<DepletionMode> {
    if item_id == "MelvorBase:PrayerPoints" {
        return (!loadout.prayers.is_empty()).then_some(loadout.prayer_depletion_mode);
    }
    for slot in [
        &loadout.food,
        &loadout.potion,
        &loadout.bait,
        &loadout.trap,
        &loadout.ammo,
    ]
    .into_iter()
    .flatten()
    {
        if slot.enabled && slot.item_id == item_id {
            return Some(slot.depletion_mode);
        }
    }
    for cfg in loadout.extra_consumables.values() {
        if cfg.enabled && cfg.item_id == item_id {
            return Some(cfg.depletion_mode);
        }
    }
    if loadout.toolbelt.values().any(|id| id == item_id)
        && is_consumable_toolbelt_item(catalog, item_id)
    {
        return Some(DepletionMode::Deplete);
    }
    if crate::combat::resolved_loadout_ammo_id(catalog, loadout).as_deref() == Some(item_id)
        || (loadout.equipment.values().any(|id| id == item_id)
            && is_consumable_equipment_item(catalog, item_id))
    {
        return Some(DepletionMode::Deplete);
    }
    let resolved_spell = crate::combat::resolved_loadout_spell_id(
        catalog,
        profile,
        loadout,
        ignore_unlock_requirements,
    );
    let is_rune = resolved_spell
        .as_deref()
        .and_then(|sid| catalog.magic_spells.get(sid))
        .is_some_and(|sp| sp.rune_costs.iter().any(|rc| rc.item_id == item_id))
        || loadout
            .magic_imbuement
            .as_deref()
            .and_then(|iid| catalog.imbuements.get(iid))
            .is_some_and(|im| im.rune_costs.iter().any(|rc| rc.item_id == item_id));
    if is_rune {
        return Some(loadout.rune_depletion_mode);
    }
    None
}

fn consumable_mode_for_item(
    catalog: &GameCatalog,
    profile: Option<&PlayerProfile>,
    loadout: &SkillLoadout,
    item_id: &str,
    ignore_unlock_requirements: bool,
) -> DepletionMode {
    consumable_mode_for_item_opt(
        catalog,
        profile,
        loadout,
        item_id,
        ignore_unlock_requirements,
    )
    .unwrap_or_else(|| {
        if item_id == "MelvorBase:PrayerPoints" {
            loadout.prayer_depletion_mode
        } else {
            DepletionMode::Deplete
        }
    })
}

fn build_node_tree(plan: &ResolvedDagPlan, flat: &[NodeReport], idx: usize) -> NodeReport {
    let mut nr = flat[idx].clone();
    nr.children = plan.nodes[idx]
        .children
        .iter()
        .map(|&c| build_node_tree(plan, flat, c))
        .collect();
    nr
}

/// Locates a node inside a resolved [`ResolvedDagPlan`] by `node_path` (or root when `node_path` is empty).
pub(crate) fn find_plan_node_by_path<'a>(
    plan: &'a ResolvedDagPlan,
    node_path: &[String],
) -> Option<&'a ResolvedDagNode> {
    if node_path.is_empty() {
        return Some(&plan.nodes[plan.root_idx]);
    }
    let joined = node_path_key(node_path);
    plan.nodes
        .iter()
        .find(|n| n.node_path == node_path || n.node_path_key == joined)
        .or_else(|| {
            if node_path.len() == 1 {
                plan.nodes.iter().find(|n| n.item_id == node_path[0])
            } else {
                None
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consuming_overgrowth_depends_on_the_paid_tree_and_no_idle_snapshot_is_restored() {
        let mut ledger = TrialStockLedger::from_profile(&PlayerProfile::default());
        let mut tree = NodeTrialSample::default();
        let mut bush = NodeTrialSample::default();
        let mut idle = NodeTrialSample::default();
        let stacks = BTreeMap::from([(
            "FlaxBush".into(),
            BTreeMap::from([("BushOvergrowth".into(), 3)]),
        )]);
        // Consumer index 0 would otherwise be replayed before producer 1.
        ledger.record_overgrowth(1, &stacks, &mut tree);
        ledger.record_overgrowth(1, &stacks, &mut tree);
        assert!(tree.replay_side_sources.is_empty());
        assert_eq!(tree.replay_skill_progress.unwrap().overgrowth, Some(stacks));
        ledger.record_overgrowth(0, &Default::default(), &mut bush);
        assert_eq!(bush.replay_side_sources, BTreeSet::from([1]));
        assert_eq!(
            bush.replay_skill_progress.unwrap().overgrowth,
            Some(BTreeMap::new())
        );
        ledger.record_overgrowth(2, &Default::default(), &mut idle);
        assert!(idle.replay_skill_progress.is_none());
        assert!(ledger.active.woodcutting_overgrowth.is_empty());
    }

    #[test]
    fn wall_clock_rates_average_each_trials_bottleneck() {
        let currency_id = "MelvorBase:GoldPieces";
        let mut catalog = GameCatalog::default();
        catalog.currencies.insert(
            currency_id.into(),
            mi2_data::Currency {
                id: currency_id.into(),
                display_name: "Gold Pieces".into(),
                display_name_short: "GP".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        let mut req = ChainRequest::new(
            PlayerProfile::default(),
            ChainTarget::Currency {
                currency_id: currency_id.into(),
            },
        );
        req.denominator = RateDenominator::WallClockMax;
        let plan = resolve_dag_plan(&catalog, &req, None).unwrap();
        let ledger = TrialStockLedger::from_profile(&req.profile);
        let samples = [(1.0, 3.0), (5.0, 2.0)].map(|(active_hours, passive_wall_hours)| {
            finalize_trial_sample(
                &catalog,
                &req,
                &plan,
                vec![NodeTrialSample {
                    active_hours,
                    passive_wall_hours,
                    qty_produced: 20.0,
                    ..NodeTrialSample::default()
                }],
                &ledger,
                0.0,
            )
        });
        let report = aggregate_chain_trials(&catalog, &req, &plan, &samples, 2);
        assert_eq!(report.denominator_hours, 4.0);
        assert_eq!(report.wall_clock_hours, 4.0);
        assert_eq!(report.time_hours_dist.mean, 4.0);
        assert_eq!(report.true_net_gp_per_hr, 5.0);
    }

    #[test]
    fn thieving_route_prices_table_chance_per_successful_stage() {
        let mut catalog = GameCatalog::default();
        let id = "MelvorBase:TestSeed";
        catalog.items.insert(
            id.into(),
            mi2_data::Item {
                id: id.into(),
                display_name: id.into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 10,
                },
                capabilities: mi2_data::ItemCapabilities::default(),
                bank_tags: Vec::new(),
                ignore_completion: false,
            },
        );
        let source = mi2_data::ThievingRecipe {
            id: "MelvorBase:SeedStall".into(),
            display_name: "Seed Stall".into(),
            icon: String::new(),
            category: "MelvorBase:Town".into(),
            recipe_type: None,
            base_experience: 10.0,
            base_interval: 1_000.0,
            stages: 2,
            damage: 0,
            perception: 0.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 0.07,
            common_drop_table: vec![mi2_data::WeightedItemDrop {
                item_id: id.into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            base_rare_loot_chance: 0.0,
            rare_drop_table: Vec::new(),
            completion_drop_table: Vec::new(),
            heist_bonuses: Vec::new(),
            requirements: Vec::new(),
            access_requirements: Vec::new(),
            display_requirements: Vec::new(),
        };
        catalog.thieving_recipes.insert(source.id.clone(), source);

        let (est, _, _) = estimate_source_unit_standalone(
            &catalog,
            &ChainRequest::new(PlayerProfile::default(), ChainTarget::default()),
            &SkillLoadout::default(),
            &SourceKind::Gathering {
                skill_id: "MelvorBase:Thieving".into(),
                recipe_id: "MelvorBase:SeedStall".into(),
            },
            id,
            Some(0.14),
            None,
            &AfkSchedule::default(),
            None,
            None,
            None,
            false,
            false,
            None,
            None,
        );
        // 25 completions, two one-second stages apiece, 7% per stage.
        // A single 25-completion loot sample cannot contain exactly 3.5 seeds.
        let seconds = est.active_hours * 3600.;
        assert!((seconds - 50. / 3.5).abs() < 1e-9, "{seconds}");
    }

    #[test]
    fn budget_exhausted_finite_demand_reuses_steady_memo_and_contexts() {
        let catalog = GameCatalog::default();
        let req = ChainRequest::new(PlayerProfile::default(), ChainTarget::default());
        let mut choices = choices::Choices::default();
        let mut opt = DagOptimizer::new(&catalog, &req, None, None, &mut choices, None);
        opt.finite_eval_budget = 0;

        let fd = Some(FiniteDemand {
            units: 5.0,
            bank_drawn: true,
        });
        let parent = vec!["ParentItem".to_string()];

        // 1. Hits steady item_memo / curr_memo even when quantity_invariant == false.
        let memo_sentinel = MemoUnitResult {
            source_id: "memo_sentinel".into(),
            estimate: UnitEstimate {
                active_hours: 42.0,
                ..UnitEstimate::default()
            },
            used_items: vec!["ItemX".into()],
            used_sources: vec!["memo_sentinel".into()],
            quantity_invariant: false,
            bank_items_used: Vec::new(),
            bank_currencies_used: Vec::new(),
        };
        opt.item_memo.insert("ItemX".into(), memo_sentinel.clone());
        opt.curr_memo.insert(
            "CurrX".into(),
            MemoUnitResult {
                used_items: vec!["CurrX".into()],
                ..memo_sentinel
            },
        );

        let (item_est, _, _, _, item_sens) =
            opt.best_unit_for_item("ItemX", None, &mut parent.clone(), &mut vec![], fd);
        assert_eq!(item_est.active_hours, 42.0);
        assert!(item_sens);
        assert!(opt.quantity_sensitive);

        opt.quantity_sensitive = false;
        let (curr_est, _, _, _, curr_sens) =
            opt.best_unit_for_currency("CurrX", None, &mut parent.clone(), &mut vec![], fd);
        assert_eq!(curr_est.active_hours, 42.0);
        assert!(curr_sens);
        assert!(opt.quantity_sensitive);

        // 2. Misses steady memo -> hits hunting.contexts without recomputing or tainting.
        opt.item_memo.clear();
        opt.curr_memo.clear();
        opt.quantity_sensitive = false;
        let ctx_price = (
            UnitEstimate {
                active_hours: 77.0,
                ..UnitEstimate::default()
            },
            vec!["ItemY".into()],
            vec!["ctx_sentinel".into()],
            false,
            false,
        );
        assert!(
            opt.hunting
                .contexts
                .enter("ItemY", None, 0, &parent, &[])
                .is_none()
        );
        opt.hunting
            .contexts
            .leave("ItemY", None, 0, &parent, &[], &ctx_price);
        assert!(
            opt.hunting
                .contexts
                .enter_currency("CurrY", 0, &parent, &[])
                .is_none()
        );
        opt.hunting
            .contexts
            .leave_currency("CurrY", 0, &parent, &[], &ctx_price);

        let (item_ctx, _, _, _, item_ctx_sens) =
            opt.best_unit_for_item("ItemY", None, &mut parent.clone(), &mut vec![], fd);
        assert_eq!(item_ctx.active_hours, 77.0);
        assert!(item_ctx_sens);
        assert!(opt.quantity_sensitive);

        opt.quantity_sensitive = false;
        let (curr_ctx, _, _, _, curr_ctx_sens) =
            opt.best_unit_for_currency("CurrY", None, &mut parent.clone(), &mut vec![], fd);
        assert_eq!(curr_ctx.active_hours, 77.0);
        assert!(curr_ctx_sens);
        assert!(opt.quantity_sensitive);

        // Steady callers still see untainted qty_sens == false from Contexts.
        opt.quantity_sensitive = false;
        let (clean_item, _, _, _, clean_item_sens) =
            opt.best_unit_for_item("ItemY", None, &mut parent.clone(), &mut vec![], None);
        assert_eq!(clean_item.active_hours, 77.0);
        assert!(!clean_item_sens);
        let (clean_curr, _, _, _, clean_curr_sens) =
            opt.best_unit_for_currency("CurrY", None, &mut parent.clone(), &mut vec![], None);
        assert_eq!(clean_curr.active_hours, 77.0);
        assert!(!clean_curr_sens);

        // 3. Cold downgraded call stores untainted qty_sens == false in Contexts.
        let (cold_est, _, _, _, cold_sens) =
            opt.best_unit_for_item("ColdItem", None, &mut parent.clone(), &mut vec![], fd);
        assert_eq!(cold_est.active_hours, 1e9);
        assert!(cold_sens);
        let stored = opt
            .hunting
            .contexts
            .enter("ColdItem", None, 0, &parent, &[])
            .expect("cold downgraded call must populate hunting.contexts");
        assert!(
            !stored.4,
            "Contexts entry must not be tainted with downgraded=true"
        );

        let (cold_curr_est, _, _, _, cold_curr_sens) =
            opt.best_unit_for_currency("ColdCurr", None, &mut parent.clone(), &mut vec![], fd);
        assert_eq!(cold_curr_est.active_hours, 1e9);
        assert!(cold_curr_sens);
        assert!(
            opt.curr_memo.contains_key("ColdCurr"),
            "cold downgraded currency call must seed curr_memo"
        );
        let (_, _, _, _, steady_curr_sens) =
            opt.best_unit_for_currency("ColdCurr", None, &mut parent.clone(), &mut vec![], None);
        assert!(
            !steady_curr_sens,
            "seeded curr_memo entry must not be tainted with downgraded=true"
        );
    }

    #[test]
    fn fastest_time_branch_and_bound_prunes_slower_sources_and_preserves_ties() {
        let mut catalog = GameCatalog::default();
        let make_item = |id: &str| mi2_data::Item {
            id: id.into(),
            display_name: id.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: mi2_data::ItemCapabilities::default(),
            bank_tags: Vec::new(),
            ignore_completion: false,
        };
        catalog
            .items
            .insert("Test:Target".into(), make_item("Test:Target"));
        catalog
            .items
            .insert("Test:DeepMat".into(), make_item("Test:DeepMat"));

        let make_recipe =
            |id: &str, interval_ms: f64, out: &str, reqs: Vec<ItemQty>| mi2_data::ArtisanRecipe {
                id: id.into(),
                skill_id: "MelvorBase:Smithing".into(),
                display_name: id.into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: interval_ms,
                steps: 1,
                ingredients: CostBundle {
                    items: reqs,
                    currencies: Vec::new(),
                },
                products: vec![mi2_data::ChanceItemQty {
                    item_id: out.into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: Vec::new(),
                display_requirements: Vec::new(),
                goal_categories: Vec::new(),
            };
        catalog.artisan_recipes.insert(
            "Test:aa_fast".into(),
            make_recipe("Test:aa_fast", 2_000.0, "Test:Target", vec![]),
        );
        catalog.artisan_recipes.insert(
            "Test:bb_slow".into(),
            make_recipe(
                "Test:bb_slow",
                10_000.0,
                "Test:Target",
                vec![ItemQty {
                    item_id: "Test:DeepMat".into(),
                    quantity: 1,
                }],
            ),
        );
        catalog.artisan_recipes.insert(
            "Test:zz_fast".into(),
            make_recipe("Test:zz_fast", 2_000.0, "Test:Target", vec![]),
        );
        catalog.artisan_recipes.insert(
            "Test:deep_mat".into(),
            make_recipe("Test:deep_mat", 3_000.0, "Test:DeepMat", vec![]),
        );
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let mut req = ChainRequest::new(
            PlayerProfile::default(),
            ChainTarget::Item {
                item_id: "Test:Target".into(),
            },
        );
        req.objective = ObjectiveMetric::FastestTime;
        req.denominator = RateDenominator::WallClockMax;
        req.mode = CalcMode::TargetQuantity(1);
        req.self_supply_quantity = true;

        let candidates =
            catalog
                .acquisition_index
                .sources_for_item("Test:Target", &req.profile, false);
        assert_eq!(
            candidates
                .iter()
                .filter(|c| !matches!(c.kind, SourceKind::UseBankStock))
                .count(),
            3
        );

        let mut choices = choices::Choices::default();
        let mut opt = DagOptimizer::new(&catalog, &req, None, None, &mut choices, None);
        let (winner, est, _, _, _, _) = opt.pick_best_candidate(
            "Test:Target",
            false,
            &candidates,
            true,
            Some("Test:Target"),
            &mut vec!["Test:Target".into()],
            &mut vec![],
            None,
        );
        assert_eq!(winner, "recipe:MelvorBase:Smithing:Test:aa_fast");
        assert!((est.active_hours * 3600.0 - 2.0).abs() < 1e-6);
        assert!(
            opt.standalone_cache
                .keys()
                .any(|k| k.source == "recipe:MelvorBase:Smithing:Test:bb_slow"),
            "slower recipe should be standalone-priced"
        );
        assert!(
            !opt.standalone_cache
                .keys()
                .any(|k| k.item == "Test:DeepMat"),
            "slower recipe's dependency should be pruned before expansion"
        );

        // A time-only order book can reuse the rates across requested XP
        // targets. Each plan still reports the requested or inferred skill.
        let mut prices = OrderPrices::default();
        let mut probes = None;
        for requested in [
            None,
            Some("MelvorBase:Crafting"),
            Some("MelvorBase:Smithing"),
        ] {
            req.target_skill_id = requested.map(str::to_owned);
            let fresh = resolve_order(&catalog, &req, None, None).unwrap();
            let cached = resolve_order(&catalog, &req, None, Some(&mut prices)).unwrap();
            assert_eq!(cached.nodes[cached.root_idx].source_id, winner);
            assert_eq!(
                cached.target_skill_id.as_deref(),
                requested.or(Some("MelvorBase:Smithing"))
            );
            assert_eq!(cached.target_skill_id, fresh.target_skill_id);
            assert_eq!(cached.est_unit_active_hours, fresh.est_unit_active_hours);
            assert_eq!(cached.est_unit_passive_hours, fresh.est_unit_passive_hours);
            assert!(!prices.candidate.is_empty());
            assert_eq!(
                *probes.get_or_insert(prices.candidate.len()),
                prices.candidate.len()
            );
        }
        req.objective = ObjectiveMetric::EffectiveTargetXpPerHr;
        let mut separate = OrderPrices::default();
        for requested in [
            None,
            Some("MelvorBase:Crafting"),
            Some("MelvorBase:Smithing"),
        ] {
            req.target_skill_id = requested.map(str::to_owned);
            let fresh = resolve_order(&catalog, &req, None, None).unwrap();
            let with_book = resolve_order(&catalog, &req, None, Some(&mut separate)).unwrap();
            assert_eq!(
                with_book.nodes[with_book.root_idx].source_id,
                fresh.nodes[fresh.root_idx].source_id
            );
            assert_eq!(with_book.target_skill_id, fresh.target_skill_id);
            assert_eq!(with_book.est_unit_active_hours, fresh.est_unit_active_hours);
            assert!(separate.candidate.is_empty());
        }
    }

    #[test]
    fn missing_hunting_inputs_skip_only_unfunded_tier_prices() {
        let Some(catalog) = crate::planner::guide::game::real_catalog() else {
            return;
        };
        let mut saved = 0;
        for (level, stock) in [(1, 0), (25, 0), (25, 3), (60, 0), (90, 1_000)] {
            let mut p = PlayerProfile::default();
            for skill in catalog.skills.keys() {
                p.set_skill_progress(skill, level, crate::skills::standard_xp_for_level(level));
            }
            if level > 1 {
                p.set_item_statistic("MelvorBase:CraftingItemGained", "MelvorBase:BasicSnare", 5.);
            }
            if stock > 0 {
                for id in ["BasicSnare", "BasicNet", "Rope", "String", "Wool"] {
                    p.owned_pool
                        .set_bank_quantity(format!("MelvorBase:{id}"), stock);
                }
            }
            for animal in ["WildCow", "BushlandRabbit", "ThornbackLizard", "WildElk"] {
                let animal = &catalog.hunting_animals[&format!("MelvorBase:{animal}")];
                let price = |shortcut: bool| {
                    let mut req = ChainRequest::new(
                        p.clone(),
                        ChainTarget::Item {
                            item_id: "MelvorBase:Leather".into(),
                        },
                    );
                    req.objective = ObjectiveMetric::FastestTime;
                    req.mode = CalcMode::TargetQuantity(500);
                    req.use_bank_for_submaterials = true;
                    let mut choices = choices::Choices::default();
                    let mut opt = DagOptimizer::new(catalog, &req, None, None, &mut choices, None);
                    opt.optimistic_hunts = false;
                    opt.hunting.full_tier_search = !shortcut;
                    let kits = opt.kits(animal);
                    opt.price_hunting_supplies(&kits, false);
                    (opt.hunting, opt.standalone_cache.len())
                };
                let (reference, full) = price(false);
                let (actual, count) = price(true);
                assert_eq!(
                    actual.requested, reference.requested,
                    "{} level {level}, {stock} banked",
                    animal.id
                );
                assert_eq!(actual.priced, reference.priced);
                assert_eq!(
                    actual.quotes_by_tier.0, reference.quotes_by_tier.0,
                    "{} at {level} with {stock} in stock",
                    animal.id
                );
                saved += full.saturating_sub(count);
            }
        }
        assert!(saved > 0, "expected fewer simulated kit probes");
    }

    #[test]
    fn survey_shortcut_prices_only_the_missing_containers_and_preserves_the_winner() {
        let Some(catalog) = crate::planner::guide::game::real_catalog() else {
            return;
        };
        let container = "MelvorBase:SmallSurveyFindings";
        let target = "MelvorBase:Stick";
        let mut p = PlayerProfile::default();
        for skill in catalog.skills.keys() {
            p.set_skill_progress(skill, 40, crate::skills::standard_xp_for_level(40));
        }
        p.set_item_statistic("MelvorBase:CraftingItemGained", "MelvorBase:BasicSnare", 5.);
        let mut req = ChainRequest::new(
            p,
            ChainTarget::Item {
                item_id: target.into(),
            },
        );
        req.objective = ObjectiveMetric::FastestTime;
        req.use_bank_for_submaterials = true;
        req.mode = CalcMode::TargetQuantity(100);
        for (stock, steady) in [(0, false), (6, false), (1_000, false), (0, true)] {
            req.profile.owned_pool.set_bank_quantity(container, stock);
            let price = |shortcut: bool| {
                let mut choices = choices::Choices::default();
                let mut opt = DagOptimizer::new(catalog, &req, None, None, &mut choices, None);
                opt.optimistic_hunts = false;
                if !shortcut {
                    opt.choices.hunt_floors.insert(container.into(), 0.);
                }
                let candidates = opt.candidates(target, false, None);
                let (id, estimate, items, sources, _, _) = opt.pick_best_candidate(
                    target,
                    false,
                    &candidates,
                    false,
                    None,
                    &mut vec![target.into()],
                    &mut vec![],
                    (!steady).then_some(FiniteDemand {
                        units: 100.,
                        bank_drawn: true,
                    }),
                );
                assert!(estimate.feasible());
                (
                    (id, estimate.active_hours, estimate.net_gp, items, sources),
                    opt.finite_eval_budget,
                    opt.hunting.requested.len(),
                )
            };
            let (expected, baseline, requested) = price(false);
            let (actual, remaining, after) = price(true);
            assert_eq!(actual, expected, "{stock} containers in stock");
            if steady {
                assert!(after < requested, "pruned the steady supply expansion");
            } else if stock == 1_000 {
                assert!(actual.0.starts_with("openable:"));
            } else {
                assert!(
                    remaining > baseline,
                    "did not skip the losing hunt with {stock} containers"
                );
            }
        }
    }

    #[test]
    fn deep_finite_demand_falls_back_to_steady_memo_and_contexts() {
        let catalog = GameCatalog::default();
        let req = ChainRequest::new(PlayerProfile::default(), ChainTarget::default());
        let mut choices = choices::Choices::default();
        let mut opt = DagOptimizer::new(&catalog, &req, None, None, &mut choices, None);
        opt.finite_eval_budget = 100;

        let fd = Some(FiniteDemand {
            units: 5.0,
            bank_drawn: true,
        });
        let deep_ancestors: Vec<String> = (0..MAX_FINITE_DEMAND_DEPTH)
            .map(|i| format!("Anc{i}"))
            .collect();

        // 1. Steady memo hit without consuming finite_eval_budget.
        let memo_sentinel = MemoUnitResult {
            source_id: "deep_memo".into(),
            estimate: UnitEstimate {
                active_hours: 11.0,
                ..UnitEstimate::default()
            },
            used_items: vec!["DeepItem".into()],
            used_sources: vec!["deep_memo".into()],
            quantity_invariant: false,
            bank_items_used: Vec::new(),
            bank_currencies_used: Vec::new(),
        };
        opt.item_memo
            .insert("DeepItem".into(), memo_sentinel.clone());
        opt.curr_memo.insert(
            "DeepCurr".into(),
            MemoUnitResult {
                used_items: vec!["DeepCurr".into()],
                ..memo_sentinel
            },
        );
        let (est_i, _, _, _, sens_i) = opt.best_unit_for_item(
            "DeepItem",
            None,
            &mut deep_ancestors.clone(),
            &mut vec![],
            fd,
        );
        assert_eq!(est_i.active_hours, 11.0);
        assert!(sens_i);
        assert_eq!(opt.finite_eval_budget, 100);

        let (est_c, _, _, _, sens_c) = opt.best_unit_for_currency(
            "DeepCurr",
            None,
            &mut deep_ancestors.clone(),
            &mut vec![],
            fd,
        );
        assert_eq!(est_c.active_hours, 11.0);
        assert!(sens_c);
        assert_eq!(opt.finite_eval_budget, 100);

        // 2. Context hit without consuming finite_eval_budget.
        opt.item_memo.clear();
        opt.curr_memo.clear();
        let ctx_price = (
            UnitEstimate {
                active_hours: 23.0,
                ..UnitEstimate::default()
            },
            vec!["DeepCtxItem".into()],
            vec!["deep_ctx".into()],
            false,
            false,
        );
        assert!(
            opt.hunting
                .contexts
                .enter("DeepCtxItem", None, 0, &deep_ancestors, &[])
                .is_none()
        );
        opt.hunting
            .contexts
            .leave("DeepCtxItem", None, 0, &deep_ancestors, &[], &ctx_price);
        assert!(
            opt.hunting
                .contexts
                .enter_currency("DeepCtxCurr", 0, &deep_ancestors, &[])
                .is_none()
        );
        opt.hunting
            .contexts
            .leave_currency("DeepCtxCurr", 0, &deep_ancestors, &[], &ctx_price);

        let (ci, _, _, _, csi) = opt.best_unit_for_item(
            "DeepCtxItem",
            None,
            &mut deep_ancestors.clone(),
            &mut vec![],
            fd,
        );
        assert_eq!(ci.active_hours, 23.0);
        assert!(csi);
        assert_eq!(opt.finite_eval_budget, 100);

        let (cc, _, _, _, csc) = opt.best_unit_for_currency(
            "DeepCtxCurr",
            None,
            &mut deep_ancestors.clone(),
            &mut vec![],
            fd,
        );
        assert_eq!(cc.active_hours, 23.0);
        assert!(csc);
        assert_eq!(opt.finite_eval_budget, 100);
    }

    #[test]
    fn currency_under_ancestors_seeds_curr_memo_without_polluting_outer_context() {
        let mut catalog = GameCatalog::default();
        catalog.currencies.insert(
            "MelvorBase:GoldPieces".into(),
            mi2_data::Currency {
                id: "MelvorBase:GoldPieces".into(),
                display_name: "Gold Pieces".into(),
                display_name_short: "GP".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        let make_item = |id: &str, sell_gp: i64| mi2_data::Item {
            id: id.into(),
            display_name: id.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: sell_gp,
            },
            capabilities: mi2_data::ItemCapabilities::default(),
            bank_tags: Vec::new(),
            ignore_completion: false,
        };
        catalog
            .items
            .insert("Test:FastLog".into(), make_item("Test:FastLog", 10));
        catalog
            .items
            .insert("Test:AncestorOre".into(), make_item("Test:AncestorOre", 1));
        catalog.woodcutting_recipes.insert(
            "Test:Tree".into(),
            mi2_data::WoodcuttingRecipe {
                id: "Test:Tree".into(),
                display_name: "Tree".into(),
                icon: String::new(),
                category: Some("MelvorBase:Trees".into()),
                subcategory: None,
                base_experience: 10.0,
                base_interval: 1_000.0,
                product: ItemQty {
                    item_id: "Test:FastLog".into(),
                    quantity: 1,
                },
                base_max_health: 1,
                random_products_per_hit: Vec::new(),
                random_products_per_cut: Vec::new(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        catalog.mining_recipes.insert(
            "Test:OreNode".into(),
            mi2_data::MiningRecipe {
                id: "Test:OreNode".into(),
                display_name: "OreNode".into(),
                icon: String::new(),
                category: Some("MelvorBase:Ore".into()),
                subcategory: None,
                base_experience: 10.0,
                base_interval: 5_000.0,
                base_product_chance: 1.0,
                product: ItemQty {
                    item_id: "Test:AncestorOre".into(),
                    quantity: 1,
                },
                random_products_per_hit: Vec::new(),
                bar_item: None,
                stone_item: None,
                essence_item: None,
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let mut req = ChainRequest::new(PlayerProfile::default(), ChainTarget::default());
        req.mode = CalcMode::TargetQuantity(1);
        req.fund_gp = true;
        req.objective = ObjectiveMetric::FastestTime;
        req.denominator = RateDenominator::WallClockMax;

        let mut choices = choices::Choices::default();
        let mut opt = DagOptimizer::new(&catalog, &req, None, None, &mut choices, None);
        assert!(
            opt.hunting
                .contexts
                .enter("Outer", None, 0, &[], &[])
                .is_none()
        );

        let (est1, _, _, hit_ext1, _) = opt.best_unit_for_currency(
            "MelvorBase:GoldPieces",
            None,
            &mut vec!["Test:AncestorOre".into()],
            &mut vec![],
            None,
        );
        assert!(est1.feasible());
        assert!(!hit_ext1);
        assert!(opt.curr_memo.contains_key("MelvorBase:GoldPieces"));
        assert!(opt.hunting.contexts.tracking().is_some());
        assert!(
            !opt.hunting
                .contexts
                .tracking()
                .unwrap()
                .has_item("Test:AncestorOre")
        );

        let seeded_hours = opt.curr_memo["MelvorBase:GoldPieces"].estimate.active_hours;
        let (est2, _, _, _, _) = opt.best_unit_for_currency(
            "MelvorBase:GoldPieces",
            None,
            &mut vec!["OtherAncestor".into()],
            &mut vec![],
            None,
        );
        assert_eq!(est2.active_hours, seeded_hours);
        assert_eq!(est1.active_hours, seeded_hours);
    }

    #[test]
    fn sanitize_profile_for_no_bank_is_idempotent_and_preserves_permanent_gear_and_infinite() {
        let mut catalog = GameCatalog::default();
        catalog.skills.insert(
            "MelvorBase:Mining".into(),
            mi2_data::Skill {
                id: "MelvorBase:Mining".into(),
                display_name: "Mining".into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
        let make_item = |id: &str, caps: mi2_data::ItemCapabilities| mi2_data::Item {
            id: id.into(),
            display_name: id.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 0,
            },
            capabilities: caps,
            bank_tags: vec![],
            ignore_completion: false,
        };
        catalog.items.insert(
            "MelvorBase:PermPick".into(),
            make_item(
                "MelvorBase:PermPick",
                mi2_data::ItemCapabilities {
                    toolbelt: Some(mi2_data::ToolbeltCapability {
                        fits_in_slot: "MelvorBase:MiningTool".into(),
                        requirements: vec![],
                        bonuses: None,
                        can_equip_quantity: false,
                        consumes_on: vec![],
                    }),
                    ..Default::default()
                },
            ),
        );
        catalog.items.insert(
            "MelvorBase:InfLog".into(),
            make_item(
                "MelvorBase:InfLog",
                mi2_data::ItemCapabilities {
                    toolbelt: Some(mi2_data::ToolbeltCapability {
                        fits_in_slot: "MelvorBase:MiningLog".into(),
                        requirements: vec![],
                        bonuses: None,
                        can_equip_quantity: true,
                        consumes_on: vec![mi2_data::TypedData {
                            kind: "MelvorBase:MiningMineRock".into(),
                            data: serde_json::json!({}),
                        }],
                    }),
                    ..Default::default()
                },
            ),
        );
        catalog.items.insert(
            "MelvorBase:OptPot".into(),
            make_item(
                "MelvorBase:OptPot",
                mi2_data::ItemCapabilities {
                    toolbelt: Some(mi2_data::ToolbeltCapability {
                        fits_in_slot: "MelvorBase:MiningPotion".into(),
                        requirements: vec![],
                        bonuses: None,
                        can_equip_quantity: true,
                        consumes_on: vec![mi2_data::TypedData {
                            kind: "MelvorBase:MiningMineRock".into(),
                            data: serde_json::json!({}),
                        }],
                    }),
                    ..Default::default()
                },
            ),
        );
        catalog.items.insert(
            "MelvorBase:BareArrow".into(),
            make_item(
                "MelvorBase:BareArrow",
                mi2_data::ItemCapabilities {
                    equipment: Some(mi2_data::EquipmentCapability {
                        equipment_type: "MelvorBase:Ammo".into(),
                        occupies_slots: vec!["MelvorBase:Ammo".into()],
                        requirements: vec![],
                        stats: mi2_data::CombatStatsBlock::default(),
                        bonuses: None,
                        can_equip_quantity: true,
                        attacks: vec![],
                        ammo_type: Some("MelvorBase:Arrow".into()),
                        consumes_on: vec![],
                    }),
                    ..Default::default()
                },
            ),
        );
        catalog.mining_recipes.insert(
            "MelvorBase:Star".into(),
            mi2_data::MiningRecipe {
                id: "MelvorBase:Star".into(),
                display_name: "Star".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 1_000.0,
                base_product_chance: 1.0,
                product: ItemQty {
                    item_id: "MelvorBase:Star".into(),
                    quantity: 1,
                },
                random_products_per_hit: vec![],
                bar_item: None,
                stone_item: None,
                essence_item: None,
                requirements: vec![Requirement {
                    kind: RequirementKind::ToolbeltItemEquipped {
                        skill_id: "MelvorBase:Mining".into(),
                        item_id: "MelvorBase:InfLog".into(),
                        quantity: 1,
                    },
                    is_or: false,
                }],
                display_requirements: vec![],
            },
        );
        let mut raw = PlayerProfile::default();
        raw.owned_pool
            .bank_quantities
            .insert("MelvorBase:PermPick".into(), 1);
        raw.owned_pool
            .set_consumable_quantity("MelvorBase:InfLog", 5);
        raw.owned_pool
            .set_consumable_quantity("MelvorBase:OptPot", 5);
        let mut m_lo = SkillLoadout::default();
        m_lo.toolbelt
            .insert("MelvorBase:MiningTool".into(), "MelvorBase:PermPick".into());
        m_lo.toolbelt
            .insert("MelvorBase:MiningLog".into(), "MelvorBase:InfLog".into());
        m_lo.extra_consumables.insert(
            "MelvorBase:MiningLog".into(),
            ConsumableSlotConfig::new("MelvorBase:InfLog", DepletionMode::Infinite),
        );
        m_lo.potion = Some(ConsumableSlotConfig::new(
            "MelvorBase:OptPot",
            DepletionMode::Deplete,
        ));
        raw.skill_loadouts.insert("MelvorBase:Mining".into(), m_lo);
        let mut c_lo = SkillLoadout::default();
        c_lo.equipment
            .insert("MelvorBase:Ammo".into(), "MelvorBase:BareArrow".into());
        raw.skill_loadouts.insert("MelvorBase:Combat".into(), c_lo);

        let once = sanitize_profile_for_no_bank(&catalog, &raw);
        let twice = sanitize_profile_for_no_bank(&catalog, &once);
        assert_eq!(once, twice);
        assert!(once.owned_pool.is_owned("MelvorBase:PermPick"));
        assert!(once.owned_pool.bank_quantities.is_empty());
        assert!(once.owned_pool.consumable_quantities.is_empty());
        assert!(once.skill_loadouts["MelvorBase:Mining"].potion.is_none());
        assert_eq!(
            once.skill_loadouts["MelvorBase:Combat"]
                .ammo
                .as_ref()
                .map(|a| (a.item_id.as_str(), a.depletion_mode)),
            Some(("MelvorBase:BareArrow", DepletionMode::SelfSustain))
        );
        let mut star_lo = once.skill_loadouts["MelvorBase:Mining"].clone();
        sanitize_loadout_for_source_no_bank(
            &catalog,
            &once,
            &SourceKind::Gathering {
                skill_id: "MelvorBase:Mining".into(),
                recipe_id: "MelvorBase:Star".into(),
            },
            Some("MelvorBase:Mining"),
            &mut star_lo,
        );
        assert_eq!(
            star_lo
                .extra_consumables
                .get("MelvorBase:MiningLog")
                .map(|c| c.depletion_mode),
            Some(DepletionMode::Infinite)
        );
    }

    #[test]
    fn collect_finite_deplete_consumables_skips_covered_equipment_and_tracks_bare_or_disabled() {
        let mut catalog = GameCatalog::default();
        catalog.items.insert(
            "MelvorBase:LitLantern".into(),
            mi2_data::Item {
                id: "MelvorBase:LitLantern".into(),
                display_name: "Lit Lantern".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 0,
                },
                capabilities: mi2_data::ItemCapabilities {
                    equipment: Some(mi2_data::EquipmentCapability {
                        equipment_type: "MelvorBase:Lantern".into(),
                        occupies_slots: vec!["MelvorBase:Lantern".into()],
                        requirements: vec![],
                        stats: mi2_data::CombatStatsBlock::default(),
                        bonuses: None,
                        can_equip_quantity: true,
                        attacks: vec![],
                        ammo_type: None,
                        consumes_on: vec![mi2_data::TypedData {
                            kind: "MelvorBase:Action".into(),
                            data: serde_json::json!({}),
                        }],
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        let kind = SourceKind::CombatDrop {
            enemy_id: "MelvorBase:Golbin".into(),
            area_ids: Vec::new(),
        };

        let mut bare_lo = SkillLoadout::default();
        bare_lo
            .equipment
            .insert("MelvorBase:Lantern".into(), "MelvorBase:LitLantern".into());
        assert!(
            collect_finite_deplete_consumables_for_profile(&catalog, None, &bare_lo, &kind, false)
                .contains("MelvorBase:LitLantern")
        );

        for mode in [DepletionMode::Infinite, DepletionMode::SelfSustain] {
            let mut covered_lo = bare_lo.clone();
            covered_lo.extra_consumables.insert(
                "MelvorBase:Lantern".into(),
                ConsumableSlotConfig::new("MelvorBase:LitLantern", mode),
            );
            assert!(
                !collect_finite_deplete_consumables_for_profile(
                    &catalog,
                    None,
                    &covered_lo,
                    &kind,
                    false
                )
                .contains("MelvorBase:LitLantern"),
                "enabled {mode:?} extra_consumables entry must cover consuming equipment"
            );
        }

        let mut disabled_lo = bare_lo;
        let mut disabled_cfg =
            ConsumableSlotConfig::new("MelvorBase:LitLantern", DepletionMode::Infinite);
        disabled_cfg.enabled = false;
        disabled_lo
            .extra_consumables
            .insert("MelvorBase:Lantern".into(), disabled_cfg);
        assert!(
            collect_finite_deplete_consumables_for_profile(
                &catalog,
                None,
                &disabled_lo,
                &kind,
                false
            )
            .contains("MelvorBase:LitLantern"),
            "disabled extra_consumables entry must not mask consuming equipment"
        );
    }

    #[test]
    fn sanitize_combat_preset_and_multi_slot_profile_no_bank_cycles() {
        let mk_skill = |id: &str, name: &str, is_combat: bool| mi2_data::Skill {
            id: id.into(),
            display_name: name.into(),
            icon: String::new(),
            category: None,
            is_combat,
            requirements: vec![],
        };
        let mk_item = |id: &str, caps: mi2_data::ItemCapabilities| mi2_data::Item {
            id: id.into(),
            display_name: id.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: caps,
            bank_tags: vec![],
            ignore_completion: false,
        };
        let mk_bonus_food = |id: &str| {
            mk_item(
                id,
                mi2_data::ItemCapabilities {
                    food: Some(mi2_data::FoodCapability {
                        base_healing: 100,
                        bonuses: Some(mi2_data::ModifierBundle::default()),
                        bonuses_component: None,
                    }),
                    ..Default::default()
                },
            )
        };
        let mk_cook = |id: &str, ing: &str, prod: &str| mi2_data::CookingRecipe {
            id: id.into(),
            display_name: id.into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            difficulty: 0.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: ing.into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![mi2_data::ChanceItemQty {
                item_id: prod.into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        };

        let mut catalog = GameCatalog::default();
        catalog.skills.insert(
            "MelvorBase:Combat".into(),
            mk_skill("MelvorBase:Combat", "Combat", true),
        );
        catalog.skills.insert(
            "MelvorBase:Cooking".into(),
            mk_skill("MelvorBase:Cooking", "Cooking", false),
        );
        catalog.skills.insert(
            "MelvorBase:Thieving".into(),
            mk_skill("MelvorBase:Thieving", "Thieving", false),
        );
        for fid in [
            "MelvorBase:ApplePie",
            "MelvorBase:FoodA",
            "MelvorBase:FoodB",
        ] {
            catalog.items.insert(fid.into(), mk_bonus_food(fid));
        }
        for iid in ["MelvorBase:Apple", "MelvorBase:DropA", "MelvorBase:DropB"] {
            catalog.items.insert(
                iid.into(),
                mk_item(iid, mi2_data::ItemCapabilities::default()),
            );
        }
        catalog.cooking_recipes.insert(
            "MelvorBase:ApplePie".into(),
            mk_cook(
                "MelvorBase:ApplePie",
                "MelvorBase:Apple",
                "MelvorBase:ApplePie",
            ),
        );
        catalog.cooking_recipes.insert(
            "MelvorBase:FoodA".into(),
            mk_cook("MelvorBase:FoodA", "MelvorBase:DropB", "MelvorBase:FoodA"),
        );
        catalog.cooking_recipes.insert(
            "MelvorBase:FoodB".into(),
            mk_cook("MelvorBase:FoodB", "MelvorBase:DropA", "MelvorBase:FoodB"),
        );
        catalog.enemies.insert(
            "e:AppleMob".into(),
            mi2_data::Enemy {
                id: "e:AppleMob".into(),
                display_name: "Apple Mob".into(),
                icon: String::new(),
                levels: BTreeMap::new(),
                stats: mi2_data::CombatStatsBlock::default(),
                damage_type: None,
                element: None,
                stances: vec![],
                drops: mi2_data::DropPool {
                    fixed_items: vec![
                        mi2_data::ItemRange {
                            item_id: "MelvorBase:Apple".into(),
                            min_quantity: 1,
                            max_quantity: 1,
                        },
                        mi2_data::ItemRange {
                            item_id: "MelvorBase:DropA".into(),
                            min_quantity: 1,
                            max_quantity: 1,
                        },
                    ],
                    item_tables: vec![],
                    fixed_currencies: vec![],
                },
                attacks: vec![],
                passives: vec![],
                requirements: vec![],
                display_requirements: vec![],
                ignore_completion: false,
            },
        );
        catalog.thieving_recipes.insert(
            "t:StallB".into(),
            mi2_data::ThievingRecipe {
                id: "t:StallB".into(),
                display_name: "Stall B".into(),
                icon: String::new(),
                category: "loc:Town".into(),
                recipe_type: None,
                base_experience: 10.0,
                base_interval: 1000.0,
                stages: 1,
                perception: 10.0,
                damage: 0,
                base_currency_loot_chance: 0.0,
                currency_reward: None,
                base_common_loot_chance: 1.0,
                common_drop_table: vec![mi2_data::WeightedItemDrop {
                    item_id: "MelvorBase:DropB".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                }],
                base_rare_loot_chance: 0.0,
                rare_drop_table: vec![],
                completion_drop_table: vec![],
                heist_bonuses: vec![],
                requirements: vec![],
                access_requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        // 1. sanitize_combat_preset_no_bank strips cyclic Deplete ApplePie (kills Mut-R6-P1-1b).
        let mut prof_preset = PlayerProfile::default();
        for sid in catalog.skills.keys() {
            prof_preset.set_skill_level(sid, 99);
        }
        let mut preset = SkillLoadout {
            food: Some(ConsumableSlotConfig::new(
                "MelvorBase:ApplePie",
                DepletionMode::Deplete,
            )),
            ..Default::default()
        };
        let mut reach_cache = ReachableSourceCache::default();
        sanitize_combat_preset_no_bank(&catalog, &prof_preset, &mut preset, &mut reach_cache);
        assert!(
            preset.food.is_none(),
            "sanitize_combat_preset_no_bank must strip cyclic Deplete ApplePie"
        );

        // 2. Mutual 2-slot cycle (Combat:FoodA <-> Thieving:FoodB) resolves cleanly and is idempotent.
        let mut prof_mut = prof_preset;
        prof_mut.skill_loadouts.insert(
            "MelvorBase:Combat".into(),
            SkillLoadout {
                food: Some(ConsumableSlotConfig::new(
                    "MelvorBase:FoodA",
                    DepletionMode::Deplete,
                )),
                ..Default::default()
            },
        );
        prof_mut.skill_loadouts.insert(
            "MelvorBase:Thieving".into(),
            SkillLoadout {
                food: Some(ConsumableSlotConfig::new(
                    "MelvorBase:FoodB",
                    DepletionMode::Deplete,
                )),
                ..Default::default()
            },
        );
        let once = sanitize_profile_for_no_bank(&catalog, &prof_mut);
        let twice = sanitize_profile_for_no_bank(&catalog, &once);
        assert_eq!(
            once, twice,
            "sanitize_profile_for_no_bank must be idempotent"
        );
        assert!(
            once.skill_loadouts["MelvorBase:Combat"].food.is_none(),
            "Phase 2 must break the mutual cycle by stripping Combat FoodA"
        );
        assert_eq!(
            once.skill_loadouts["MelvorBase:Thieving"]
                .food
                .as_ref()
                .map(|f| (f.item_id.as_str(), f.depletion_mode)),
            Some(("MelvorBase:FoodB", DepletionMode::SelfSustain))
        );
        assert!(
            ReachableSourceCache::default().has_repeatable_item_source(
                &catalog,
                &once,
                "MelvorBase:FoodB"
            ),
            "surviving FoodB must remain transitively reachable after breaking the mutual cycle"
        );
    }

    #[test]
    fn dag_optimizer_memo_does_not_reuse_combat_drop_across_two_hop_passive_food_witness() {
        let mk_skill = |id: &str, name: &str, is_combat: bool| mi2_data::Skill {
            id: id.into(),
            display_name: name.into(),
            icon: String::new(),
            category: None,
            is_combat,
            requirements: vec![],
        };
        let mk_item = |id: &str, caps: mi2_data::ItemCapabilities| mi2_data::Item {
            id: id.into(),
            display_name: id.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: caps,
            bank_tags: vec![],
            ignore_completion: false,
        };
        let mut catalog = GameCatalog::default();
        catalog.skills.insert(
            "MelvorBase:Combat".into(),
            mk_skill("MelvorBase:Combat", "Combat", true),
        );
        catalog.skills.insert(
            "MelvorBase:Cooking".into(),
            mk_skill("MelvorBase:Cooking", "Cooking", false),
        );
        catalog.skills.insert(
            "MelvorBase:Woodcutting".into(),
            mk_skill("MelvorBase:Woodcutting", "Woodcutting", false),
        );
        catalog.items.insert(
            "MelvorBase:BonusPie".into(),
            mk_item(
                "MelvorBase:BonusPie",
                mi2_data::ItemCapabilities {
                    food: Some(mi2_data::FoodCapability {
                        base_healing: 100,
                        bonuses: Some(mi2_data::ModifierBundle::default()),
                        bonuses_component: None,
                    }),
                    ..Default::default()
                },
            ),
        );
        for iid in ["MelvorBase:Wheat", "MelvorBase:SharedIng"] {
            catalog.items.insert(
                iid.into(),
                mk_item(iid, mi2_data::ItemCapabilities::default()),
            );
        }
        catalog.cooking_recipes.insert(
            "MelvorBase:BonusPie".into(),
            mi2_data::CookingRecipe {
                id: "MelvorBase:BonusPie".into(),
                display_name: "Bonus Pie".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 1000.0,
                difficulty: 0.0,
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "MelvorBase:Wheat".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                products: vec![mi2_data::ChanceItemQty {
                    item_id: "MelvorBase:BonusPie".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.woodcutting_recipes.insert(
            "WheatTree".into(),
            mi2_data::WoodcuttingRecipe {
                id: "WheatTree".into(),
                display_name: "Wheat Tree".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 1000.0,
                product: ItemQty {
                    item_id: "MelvorBase:Wheat".into(),
                    quantity: 1,
                },
                base_max_health: 1,
                random_products_per_hit: vec![],
                random_products_per_cut: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.woodcutting_recipes.insert(
            "SlowTree".into(),
            mi2_data::WoodcuttingRecipe {
                id: "SlowTree".into(),
                display_name: "Slow Tree".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 60_000.0,
                product: ItemQty {
                    item_id: "MelvorBase:SharedIng".into(),
                    quantity: 1,
                },
                base_max_health: 10,
                random_products_per_hit: vec![],
                random_products_per_cut: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.enemies.insert(
            "e:FastMob".into(),
            mi2_data::Enemy {
                id: "e:FastMob".into(),
                display_name: "Fast Mob".into(),
                icon: String::new(),
                levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 1)]),
                stats: mi2_data::CombatStatsBlock {
                    stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 1000.0)]),
                    ..Default::default()
                },
                damage_type: None,
                element: None,
                stances: vec![],
                drops: mi2_data::DropPool {
                    fixed_items: vec![mi2_data::ItemRange {
                        item_id: "MelvorBase:SharedIng".into(),
                        min_quantity: 1,
                        max_quantity: 1,
                    }],
                    item_tables: vec![],
                    fixed_currencies: vec![],
                },
                attacks: vec![],
                passives: vec![],
                requirements: vec![],
                display_requirements: vec![],
                ignore_completion: false,
            },
        );
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        for sid in catalog.skills.keys() {
            profile.set_skill_level(sid, 99);
        }
        for sid in [
            "MelvorBase:Attack",
            "MelvorBase:Strength",
            "MelvorBase:Defence",
            "MelvorBase:Hitpoints",
        ] {
            profile.set_skill_level(sid, 99);
        }
        profile.skill_loadouts.insert(
            "MelvorBase:Combat".into(),
            SkillLoadout {
                food: Some(ConsumableSlotConfig::new(
                    "MelvorBase:BonusPie",
                    DepletionMode::SelfSustain,
                )),
                ..Default::default()
            },
        );
        let mut req = ChainRequest::new(
            profile,
            ChainTarget::Item {
                item_id: "MelvorBase:SharedIng".into(),
            },
        );
        req.objective = ObjectiveMetric::FastestTime;
        req.no_bank_consumables = true;

        let mut choices = choices::Choices::default();
        let mut opt = DagOptimizer::new(&catalog, &req, None, None, &mut choices, None);

        // Step 1: unconstrained query picks fast e:FastMob and records BonusPie + Wheat witness.
        opt.best_unit_for_item("MelvorBase:SharedIng", None, &mut vec![], &mut vec![], None);
        let memo = &opt.item_memo["MelvorBase:SharedIng"];
        assert_eq!(memo.source_id, "enemy:e:FastMob");
        assert!(
            memo.used_items.iter().any(|u| u == "MelvorBase:BonusPie")
                && memo.used_items.iter().any(|u| u == "MelvorBase:Wheat"),
            "evaluate_with_setup must record BonusPie and Wheat in used_items witness: {:?}",
            memo.used_items
        );

        // Step 2: querying with Wheat in ancestor_items must NOT reuse e:FastMob memo (kills Mut-R6-P1-2b).
        let (_, _, used_sources, _, _) = opt.best_unit_for_item(
            "MelvorBase:SharedIng",
            None,
            &mut vec!["MelvorBase:Wheat".into()],
            &mut vec![],
            None,
        );
        assert!(
            !used_sources.iter().any(|s| s == "enemy:e:FastMob"),
            "memo must not reuse enemy:e:FastMob when Wheat is in ancestor_items: {used_sources:?}"
        );
        assert!(
            used_sources
                .iter()
                .any(|s| s == "gather:MelvorBase:Woodcutting:SlowTree"),
            "expected Woodcutting SlowTree fallback, got {used_sources:?}"
        );
    }

    #[test]
    fn stock_trial_preservation_surplus_credits_stock_supplement_not_idle_primary() {
        let mut catalog = GameCatalog::default();
        catalog.skills.insert(
            "MelvorBase:Smithing".into(),
            mi2_data::Skill {
                id: "MelvorBase:Smithing".into(),
                display_name: "Smithing".into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
        for (id, gp) in [
            ("test:OreA", 5),
            ("test:OreB", 5),
            ("test:Bar", 100),
            ("test:Sword", 500),
        ] {
            catalog.items.insert(
                id.into(),
                mi2_data::Item {
                    id: id.into(),
                    display_name: id.into(),
                    display_name_plural: None,
                    description: None,
                    icon: String::new(),
                    sells_for: mi2_data::CurrencyQty {
                        currency_id: "MelvorBase:GoldPieces".into(),
                        quantity: gp,
                    },
                    capabilities: mi2_data::ItemCapabilities::default(),
                    bank_tags: vec![],
                    ignore_completion: false,
                },
            );
        }
        // 100% Smithing preservation shop upgrade so need (2) > paid (0) on Sword craft!
        catalog.shop_purchases.insert(
            "test:FullPres".into(),
            mi2_data::ShopPurchase {
                id: "test:FullPres".into(),
                display_name: "Full Pres".into(),
                icon: String::new(),
                description: None,
                subcategory: String::new(),
                costs: mi2_data::CostBundle::default(),
                provides: mi2_data::ShopProvides {
                    bonuses: Some(mi2_data::ModifierBundle {
                        component: vec![mi2_data::ComponentModifier {
                            stat: mi2_data::StatKey {
                                stats_type: "MelvorBase:ArtisanAction".into(),
                                name: "PreservationChance".into(),
                            },
                            value: 1.0,
                            local_context: Some(serde_json::json!({
                                "Component": {
                                    "Entity": "MelvorBase:Smithing",
                                    "Component": "Action"
                                },
                                "Recipe": "test:CraftSword"
                            })),
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                allow_bulk_purchase: false,
                default_buy_limit: 1,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        // Primary recipe for Bar (faster, chosen as primary_child): 1 OreA -> 1 Bar
        catalog.artisan_recipes.insert(
            "test:BarPrimary".into(),
            mi2_data::ArtisanRecipe {
                id: "test:BarPrimary".into(),
                skill_id: "MelvorBase:Smithing".into(),
                display_name: "Bar Primary".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 1000.0,
                steps: 1,
                ingredients: mi2_data::CostBundle {
                    items: vec![mi2_data::ItemQty {
                        item_id: "test:OreA".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                products: vec![mi2_data::ChanceItemQty {
                    item_id: "test:Bar".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
                goal_categories: vec![],
            },
        );
        // Supplement recipe for Bar (slower, attached as StockSupplement): 1 OreB -> 1 Bar
        catalog.artisan_recipes.insert(
            "test:BarSupplement".into(),
            mi2_data::ArtisanRecipe {
                id: "test:BarSupplement".into(),
                skill_id: "MelvorBase:Smithing".into(),
                display_name: "Bar Supplement".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 5000.0,
                steps: 1,
                ingredients: mi2_data::CostBundle {
                    items: vec![mi2_data::ItemQty {
                        item_id: "test:OreB".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                products: vec![mi2_data::ChanceItemQty {
                    item_id: "test:Bar".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
                goal_categories: vec![],
            },
        );
        // Root recipe: 2 Bar -> 1 Sword
        catalog.artisan_recipes.insert(
            "test:CraftSword".into(),
            mi2_data::ArtisanRecipe {
                id: "test:CraftSword".into(),
                skill_id: "MelvorBase:Smithing".into(),
                display_name: "Craft Sword".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 20.0,
                base_interval: 1000.0,
                steps: 1,
                ingredients: mi2_data::CostBundle {
                    items: vec![mi2_data::ItemQty {
                        item_id: "test:Bar".into(),
                        quantity: 2,
                    }],
                    currencies: vec![],
                },
                products: vec![mi2_data::ChanceItemQty {
                    item_id: "test:Sword".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
                goal_categories: vec![],
            },
        );
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Smithing", 50);
        profile.set_shop_purchase("test:FullPres", 1);
        // Bank has 3 OreA (primary_child has higher stock capacity & faster time -> chosen as primary),
        // 0 Bar (bank < need=2), and 2 OreB (attached as StockSupplement, fills the full gap=2 first).
        profile.owned_pool.set_bank_quantity("test:OreA", 3);
        profile.owned_pool.set_bank_quantity("test:OreB", 2);

        let mut req = ChainRequest::new(
            profile,
            ChainTarget::Item {
                item_id: "test:Sword".into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(1);
        req.use_bank_for_submaterials = true;
        req.objective = ObjectiveMetric::FastestTime;

        let mut stock_req = req.clone();
        stock_req.mode = CalcMode::MaxFromStock;
        let base_plan = resolve_dag_plan(&catalog, &stock_req, None).unwrap();
        let plan = with_stock_supplements(
            &catalog,
            &stock_req,
            &probes::ProbeBook::default(),
            &base_plan,
        )
        .expect("StockSupplement plan must attach test:BarSupplement");
        let primary_idx = plan
            .nodes
            .iter()
            .position(|n| {
                n.item_id == "test:Bar"
                    && n.selection_reason != SourceSelectionReason::StockSupplement
            })
            .expect("primary Bar node");
        let supp_idx = plan
            .nodes
            .iter()
            .position(|n| {
                n.item_id == "test:Bar"
                    && n.selection_reason == SourceSelectionReason::StockSupplement
            })
            .expect("StockSupplement Bar node");

        let sample = simulate_chain_trial(&catalog, &req, &plan, None, 42, false);
        assert_eq!(sample.output_quantity, 1.0);
        assert_eq!(
            sample.node_samples[primary_idx].qty_farmed, 0.0,
            "primary Bar node must stay idle"
        );
        assert_eq!(
            sample.node_samples[primary_idx].qty_released, 0.0,
            "idle primary_child must have qty_released == 0"
        );
        assert_eq!(
            sample.node_samples[primary_idx].surplus_gp, 0.0,
            "idle primary_child must have surplus_gp == 0"
        );
        assert_eq!(
            sample.node_samples[supp_idx].qty_farmed, 2.0,
            "StockSupplement must craft 2 Bars"
        );
        assert_eq!(
            sample.node_samples[supp_idx].qty_released, 2.0,
            "StockSupplement must receive preserved crafted_surplus qty_released == 2"
        );
        assert!(
            sample.node_samples[supp_idx].surplus_gp > 0.0,
            "StockSupplement must receive surplus_gp for preserved bars"
        );
    }

    #[test]
    fn perf_wave3_plan_cache_owned_pool_mutation_and_roll_chance_edges() {
        use crate::skills::roll_chance;
        use mi2_data::{Item, ItemCapabilities, ModifierBundle, ToolbeltCapability, ToolbeltSlot};

        // 1. `W3-2`: IEEE-754 edge values for `roll_chance` without consuming RNG on boundaries.
        let mut r1 = Xoshiro256PlusPlus::seed_from_u64(0x5EED);
        let mut r2 = r1.clone();
        for (p, want) in [
            (f64::NAN, false),
            (f64::NEG_INFINITY, false),
            (-0.5, false),
            (-0.0, false),
            (0.0, false),
            (1.0, true),
            (1.5, true),
            (f64::INFINITY, false),
        ] {
            assert_eq!(roll_chance(&mut r1, p), want, "roll_chance({p:?}) mismatch");
            assert_eq!(
                r1, r2,
                "boundary roll_chance({p:?}) must not advance RNG state"
            );
        }
        assert!(roll_chance(&mut r1, 0.5) == (crate::skills::next_double(&mut r2) <= 0.5));

        // 2. `R1-P0`: Reusing a `ResolvedDagPlan` after mutating `active_working_profile.owned_pool`
        //    in place must NOT serve stale `PlanSkillCaches` entries.
        let mut cat = GameCatalog::default();
        cat.toolbelt_slots.insert(
            "MelvorBase:WoodcuttingUtility1".into(),
            ToolbeltSlot {
                id: "MelvorBase:WoodcuttingUtility1".into(),
                display_name: "WC Util 1".into(),
                skill_id: Some("MelvorBase:Woodcutting".into()),
                fits_type: "MelvorBase:WoodcuttingUtility".into(),
                unlock_requirements: Vec::new(),
            },
        );
        let make_item = |id: &str, name: &str, capabilities: ItemCapabilities| Item {
            id: id.into(),
            display_name: name.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 0,
            },
            capabilities,
            bank_tags: Vec::new(),
            ignore_completion: false,
        };
        cat.items.insert(
            "test:Buff".into(),
            make_item(
                "test:Buff",
                "Speed Buff",
                ItemCapabilities {
                    toolbelt: Some(ToolbeltCapability {
                        fits_in_slot: "MelvorBase:WoodcuttingUtility".into(),
                        requirements: Vec::new(),
                        bonuses: Some(ModifierBundle {
                            component: vec![mi2_data::ComponentModifier {
                                stat: mi2_data::StatKey {
                                    stats_type: "MelvorBase:WoodcuttingAction".into(),
                                    name: "PercentInterval".into(),
                                },
                                value: -0.9,
                                local_context: None,
                                from_context: None,
                                condition: None,
                                scaling: None,
                            }],
                            ..Default::default()
                        }),
                        can_equip_quantity: true,
                        consumes_on: vec![mi2_data::TypedData {
                            kind: "MelvorBase:WoodcuttingCutTree".into(),
                            data: serde_json::json!({ "Chance": 0.0 }),
                        }],
                    }),
                    ..Default::default()
                },
            ),
        );
        cat.items.insert(
            "test:Log".into(),
            make_item("test:Log", "Log", ItemCapabilities::default()),
        );
        cat.woodcutting_recipes.insert(
            "test:Tree".into(),
            mi2_data::WoodcuttingRecipe {
                id: "test:Tree".into(),
                display_name: "Tree".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 1000.0,
                base_max_health: 50,
                product: mi2_data::ItemQty {
                    item_id: "test:Log".into(),
                    quantity: 1,
                },
                random_products_per_hit: Vec::new(),
                random_products_per_cut: Vec::new(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        cat.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&cat);
        let mut prof = PlayerProfile::default();
        prof.set_skill_level("MelvorBase:Woodcutting", 1);
        prof.skill_loadouts.insert(
            "MelvorBase:Woodcutting".into(),
            SkillLoadout {
                toolbelt: BTreeMap::from([(
                    "MelvorBase:WoodcuttingUtility1".into(),
                    "test:Buff".into(),
                )]),
                ..Default::default()
            },
        );
        let mut req = ChainRequest::new(
            prof,
            ChainTarget::Item {
                item_id: "test:Log".into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(5);
        req.seed = 99;
        let mut plan = resolve_dag_plan(&cat, &req, None).expect("plan");
        let slow = simulate_chain_trial(&cat, &req, &plan, None, 99, false);
        // Mutate `active_working_profile.owned_pool` in place via `bank_quantities` first
        // (keeping `consumable_quantities` empty so `can_borrow == true` and `entry.profile == *profile`
        // is non-vacuously exercised), WITHOUT calling `invalidate_skill_caches`.
        plan.active_working_profile
            .owned_pool
            .set_bank_quantity("test:Buff", 10);
        let fast = simulate_chain_trial(&cat, &req, &plan, None, 99, false);
        assert!(
            fast.active_hours < slow.active_hours * 0.5,
            "mutated bank_quantities must bypass stale PlanSkillCaches (slow={}, fast={})",
            slow.active_hours,
            fast.active_hours
        );
        // Zero sentinel in `consumable_quantities` overrides `bank_quantities` and reverts to slow.
        plan.active_working_profile
            .owned_pool
            .set_consumable_quantity("test:Buff", 0);
        let reverted = simulate_chain_trial(&cat, &req, &plan, None, 99, false);
        assert!(
            (reverted.active_hours - slow.active_hours).abs() < 1e-9,
            "zero consumable sentinel must revert to slow (slow={}, reverted={})",
            slow.active_hours,
            reverted.active_hours
        );
    }

    #[test]
    fn perf_wave4_r2_guards() {
        use mi2_data::profile::FarmingPlotAssignment;
        use mi2_data::requirements::{Requirement, RequirementKind};
        use mi2_data::{
            CurrencyQty, FarmingRecipe, Item, ItemCapabilities, ModifierBundle, RecipeCategory,
            ToolbeltCapability, ToolbeltSlot,
        };

        // 1. `R2-P1d`: inserting into `catalog.recipe_categories` updates `catalog_access_len_fingerprint`.
        let mut fcat = GameCatalog::default();
        let fp_before = catalog_access_len_fingerprint(&fcat);
        fcat.recipe_categories.insert(
            "test:Cat".into(),
            RecipeCategory {
                id: "test:Cat".into(),
                display_name: "Cat".into(),
                icon: String::new(),
                requirements: vec![Requirement {
                    kind: RequirementKind::ToolbeltItemEquipped {
                        skill_id: "MelvorBase:Smithing".into(),
                        item_id: "test:Tool".into(),
                        quantity: 1,
                    },
                    is_or: false,
                }],
                display_requirements: Vec::new(),
            },
        );
        assert_ne!(
            fp_before,
            catalog_access_len_fingerprint(&fcat),
            "catalog_access_len_fingerprint must reflect recipe_categories changes"
        );

        // 2. `R2-P1a`: `TrialStockLedger::passive_profile` keeps `consumable_quantities` empty
        //    so positive `stock_overrides` cannot shadow a subsequent `bank_quantities` top-up.
        let mut base = PlayerProfile::default();
        base.owned_pool.set_bank_quantity("test:Seed", 5);
        base.owned_pool.set_consumable_quantity("test:Seed", 3);
        let mut ledger = TrialStockLedger::from_profile(&base);
        ledger.active_mutated = true;
        ledger.stock_overrides.insert("test:Seed".into(), 2);
        let pp = ledger.passive_profile(&base);
        assert!(
            pp.owned_pool.consumable_quantities.is_empty(),
            "passive_profile must keep consumable_quantities empty"
        );
        assert_eq!(pp.owned_pool.consumable_quantity("test:Seed"), 2);
        let mut pp_topped = pp;
        pp_topped.owned_pool.set_bank_quantity("test:Seed", 7);
        assert_eq!(
            pp_topped.owned_pool.consumable_quantity("test:Seed"),
            7,
            "subsequent bank_quantities top-up must not be shadowed by consumable_quantities"
        );
        ledger.stock_overrides.clear();

        // 3. `R2-P0`: mutating `plan.active_working_profile.farming` (clearing `providing_bonuses`)
        //    without calling `invalidate_skill_caches()` must bypass `PlanSkillCaches`.
        let mut cat = GameCatalog::default();
        cat.items.insert(
            "test:Log".into(),
            Item {
                id: "test:Log".into(),
                display_name: "Log".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 0,
                },
                capabilities: ItemCapabilities::default(),
                bank_tags: Vec::new(),
                ignore_completion: false,
            },
        );
        cat.farming_recipes.insert(
            "test:Flower".into(),
            FarmingRecipe {
                id: "test:Flower".into(),
                display_name: "Flower".into(),
                icon: String::new(),
                category: "MelvorBase:Allotment".into(),
                base_experience: 10.0,
                base_interval: 60_000.0,
                product: mi2_data::ItemQty {
                    item_id: "test:Log".into(),
                    quantity: 0,
                },
                ingredients: mi2_data::CostBundle::default(),
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                automation_costs: mi2_data::CostBundle::default(),
                automation_requirements: Vec::new(),
                free_auto_watering_requirements: Vec::new(),
                regrows: 0,
                regrow_interval: 0.0,
                grown_interval: 0.0,
                bonuses_when_grown: Some(ModifierBundle {
                    component: vec![mi2_data::ComponentModifier {
                        stat: mi2_data::StatKey {
                            stats_type: "MelvorBase:WoodcuttingAction".into(),
                            name: "PercentInterval".into(),
                        },
                        value: -0.9,
                        local_context: None,
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    ..Default::default()
                }),
                can_water: Some(false),
                can_compost: Some(false),
                attracts_disease: Some(false),
                attracts_pests: Some(false),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        cat.woodcutting_recipes.insert(
            "test:Tree".into(),
            mi2_data::WoodcuttingRecipe {
                id: "test:Tree".into(),
                display_name: "Tree".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 1000.0,
                base_max_health: 50,
                product: mi2_data::ItemQty {
                    item_id: "test:Log".into(),
                    quantity: 1,
                },
                random_products_per_hit: Vec::new(),
                random_products_per_cut: Vec::new(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        cat.toolbelt_slots.insert(
            "MelvorBase:FarmingUtility1".into(),
            ToolbeltSlot {
                id: "MelvorBase:FarmingUtility1".into(),
                display_name: "Farm Util".into(),
                skill_id: Some("MelvorBase:Farming".into()),
                fits_type: "MelvorBase:FarmingUtility".into(),
                unlock_requirements: Vec::new(),
            },
        );
        cat.items.insert(
            "test:FarmCharm".into(),
            Item {
                id: "test:FarmCharm".into(),
                display_name: "Farm Charm".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 0,
                },
                capabilities: ItemCapabilities {
                    toolbelt: Some(ToolbeltCapability {
                        fits_in_slot: "MelvorBase:FarmingUtility".into(),
                        requirements: Vec::new(),
                        bonuses: Some(ModifierBundle {
                            component: vec![mi2_data::ComponentModifier {
                                stat: mi2_data::StatKey {
                                    stats_type: "MelvorBase:FarmingAction".into(),
                                    name: "PercentBonusesWhileGrowing".into(),
                                },
                                value: 1.0,
                                local_context: None,
                                from_context: None,
                                condition: None,
                                scaling: None,
                            }],
                            ..Default::default()
                        }),
                        can_equip_quantity: true,
                        consumes_on: vec![mi2_data::TypedData {
                            kind: "MelvorBase:FarmingHarvest".into(),
                            data: serde_json::json!({ "Chance": 0.0 }),
                        }],
                    }),
                    ..Default::default()
                },
                bank_tags: Vec::new(),
                ignore_completion: false,
            },
        );
        cat.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&cat);
        let mut prof = PlayerProfile::default();
        prof.set_skill_level("MelvorBase:Woodcutting", 1);
        prof.set_skill_level("MelvorBase:Farming", 1);
        prof.farming.plot_assignments.insert(
            "test:Plot1".into(),
            FarmingPlotAssignment {
                recipe_id: Some("test:Flower".into()),
                providing_bonuses: true,
                ..Default::default()
            },
        );
        let mut req = ChainRequest::new(
            prof,
            ChainTarget::Item {
                item_id: "test:Log".into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(5);
        req.seed = 42;
        let mut plan = resolve_dag_plan(&cat, &req, None).expect("plan");
        let fast = simulate_chain_trial(&cat, &req, &plan, None, 42, false);
        plan.active_working_profile
            .farming
            .plot_assignments
            .get_mut("test:Plot1")
            .unwrap()
            .providing_bonuses = false;
        let slow = simulate_chain_trial(&cat, &req, &plan, None, 42, false);
        assert!(
            slow.active_hours > fast.active_hours * 2.0,
            "farming plot mutation must bypass stale PlanSkillCaches (fast={}, slow={})",
            fast.active_hours,
            slow.active_hours
        );

        // 4. `R2-P1c`: Farming loadout consumable in `stock_overrides` must bypass warmed `PlanSkillCaches`.
        let mut f_prof = PlayerProfile::default();
        f_prof.set_skill_level("MelvorBase:Woodcutting", 1);
        f_prof.set_skill_level("MelvorBase:Farming", 1);
        f_prof.skill_loadouts.insert(
            "MelvorBase:Farming".into(),
            SkillLoadout {
                extra_consumables: BTreeMap::from([(
                    "MelvorBase:FarmingUtility1".into(),
                    ConsumableSlotConfig::new("test:FarmCharm", DepletionMode::Deplete),
                )]),
                ..Default::default()
            },
        );
        f_prof.farming.plot_assignments.insert(
            "test:Plot1".into(),
            FarmingPlotAssignment {
                recipe_id: Some("test:Flower".into()),
                providing_bonuses: false,
                is_growing: Some(true),
                ..Default::default()
            },
        );
        let mut f_req = ChainRequest::new(
            f_prof,
            ChainTarget::Item {
                item_id: "test:Log".into(),
            },
        );
        f_req.mode = CalcMode::TargetQuantity(5);
        f_req.seed = 42;
        let f_plan = resolve_dag_plan(&cat, &f_req, None).expect("farming-override plan");
        let base_ledger = TrialStockLedger::from_profile(&f_plan.active_working_profile);
        let cfg = SkillSimConfig {
            stop_condition: StopCondition::Actions(5),
            collect_stat_provenance: false,
            ..Default::default()
        };
        let mut rng_slow = Xoshiro256PlusPlus::seed_from_u64(7);
        let slow_out = run_cached_skill_trial(
            &cat,
            &f_plan,
            f_plan.root_idx,
            &base_ledger,
            &SkillLoadout::default(),
            &SkillActionTarget::Woodcutting {
                recipe_id: "test:Tree".into(),
            },
            &cfg,
            &mut rng_slow,
        );
        assert!(
            f_plan.skill_caches.0.get().is_some(),
            "slow_out must warm PlanSkillCaches before testing override bypass"
        );
        let mut ov_ledger = TrialStockLedger::from_profile(&f_plan.active_working_profile);
        ov_ledger.stock_overrides.insert("test:FarmCharm".into(), 5);
        let mut rng_fast = Xoshiro256PlusPlus::seed_from_u64(7);
        let fast_out = run_cached_skill_trial(
            &cat,
            &f_plan,
            f_plan.root_idx,
            &ov_ledger,
            &SkillLoadout::default(),
            &SkillActionTarget::Woodcutting {
                recipe_id: "test:Tree".into(),
            },
            &cfg,
            &mut rng_fast,
        );
        assert_eq!(slow_out.actions_completed, 5);
        assert_eq!(fast_out.actions_completed, 5);
        assert!(
            fast_out.elapsed_hours < slow_out.elapsed_hours * 0.5,
            "Farming loadout override must bypass warmed PlanSkillCaches (slow={}, fast={})",
            slow_out.elapsed_hours,
            fast_out.elapsed_hours
        );
    }

    #[test]
    fn c4_stock_trial_input_credit_and_boundary_honor_ledger_overrides() {
        use mi2_data::{
            ArtisanRecipe, CurrencyQty, Item, ItemCapabilities, ItemQty, OpenableCapability,
            WeightedItemDrop,
        };

        let mk_item = |id: &str, openable: Option<OpenableCapability>| Item {
            id: id.into(),
            display_name: id.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 0,
            },
            capabilities: ItemCapabilities {
                openable,
                ..Default::default()
            },
            bank_tags: Vec::new(),
            ignore_completion: false,
        };

        let mut cat = GameCatalog::default();
        cat.items
            .insert("test:Out".into(), mk_item("test:Out", None));
        cat.items
            .insert("test:Seed".into(), mk_item("test:Seed", None));
        cat.items
            .insert("test:Side".into(), mk_item("test:Side", None));
        cat.items
            .insert("test:SideRaw".into(), mk_item("test:SideRaw", None));
        cat.items.insert(
            "test:Box".into(),
            mk_item(
                "test:Box",
                Some(OpenableCapability {
                    always_drops: vec![ItemQty {
                        item_id: "test:Seed".into(),
                        quantity: 2,
                    }],
                    drop_table: Vec::<WeightedItemDrop>::new(),
                    requirements: Vec::new(),
                }),
            ),
        );
        cat.items.insert(
            "test:SideBox".into(),
            mk_item(
                "test:SideBox",
                Some(OpenableCapability {
                    always_drops: vec![ItemQty {
                        item_id: "test:Side".into(),
                        quantity: 1,
                    }],
                    drop_table: Vec::new(),
                    requirements: Vec::new(),
                }),
            ),
        );
        cat.artisan_recipes.insert(
            "test:CraftOut".into(),
            ArtisanRecipe {
                id: "test:CraftOut".into(),
                skill_id: "MelvorBase:Smithing".into(),
                display_name: "Craft Out".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 1000.0,
                products: vec![mi2_data::ChanceItemQty {
                    item_id: "test:Out".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                ingredients: mi2_data::CostBundle {
                    items: vec![
                        ItemQty {
                            item_id: "test:Seed".into(),
                            quantity: 1,
                        },
                        ItemQty {
                            item_id: "test:Side".into(),
                            quantity: 1,
                        },
                    ],
                    currencies: Vec::new(),
                },
                steps: 1,
                goal_categories: Vec::new(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        cat.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&cat);

        // 1. `C4-S3-1`: `stock::input_credit` reads live `ledger.available_item` callback,
        //    NOT stale `ledger.active.owned_pool` after `draw_item` / `credit_item`.
        let mut prof = PlayerProfile::default();
        prof.set_skill_level("MelvorBase:Smithing", 1);
        prof.owned_pool.set_bank_quantity("test:Box", 5);
        prof.owned_pool.set_bank_quantity("test:SideBox", 0);
        let mut req = ChainRequest::new(
            prof,
            ChainTarget::Item {
                item_id: "test:Seed".into(),
            },
        );
        req.mode = CalcMode::MaxFromStock;
        req.seed = 42;
        let plan = resolve_dag_plan(&cat, &req, None).expect("openable plan");
        let mut ledger = TrialStockLedger::from_profile(&plan.active_working_profile);
        let root_node = &plan.nodes[plan.root_idx];
        assert_eq!(
            stock::input_credit(&cat, &plan, root_node, &|id| ledger.available_item(id)),
            10
        );
        ledger.draw_item("test:Box", 5);
        assert_eq!(
            stock::input_credit(&cat, &plan, root_node, &|id| ledger.available_item(id)),
            0,
            "input_credit must reflect stock_overrides drain instead of stale ledger.active"
        );
        ledger.credit_item("test:Box", 3);
        assert_eq!(
            stock::input_credit(&cat, &plan, root_node, &|id| ledger.available_item(id)),
            6,
            "input_credit must reflect stock_overrides credit instead of stale ledger.active"
        );

        // 2. `C4-S3-2`: `stock::boundary` must simulate against `ledger.active_profile_for_sim()`
        //    so sibling convertible ingredient `test:Side` credited via `stock_overrides` is visible.
        let mut bprof = PlayerProfile::default();
        bprof.set_skill_level("MelvorBase:Smithing", 1);
        bprof.owned_pool.set_bank_quantity("test:Box", 2);
        bprof.owned_pool.set_bank_quantity("test:SideBox", 10);
        let mut breq = ChainRequest::new(
            bprof,
            ChainTarget::Item {
                item_id: "test:Out".into(),
            },
        );
        breq.mode = CalcMode::MaxFromStock;
        breq.seed = 42;
        let bplan = resolve_dag_plan(&cat, &breq, None).expect("boundary plan");
        let root = &bplan.nodes[bplan.root_idx];
        let seed_child = root.child_for_item["test:Seed"];
        let side_child = root.child_for_item["test:Side"];
        let mut samples = vec![NodeTrialSample::default(); bplan.nodes.len()];
        samples[bplan.root_idx].input_demands.insert(seed_child, 4);
        samples[bplan.root_idx].input_demands.insert(side_child, 4);
        samples[seed_child].qty_farmed = 3.0;
        samples[seed_child].actions_completed = 2.0;
        samples[side_child].qty_farmed = 10.0;
        samples[side_child].actions_completed = 10.0;
        // Supplied 3 seeds (< needed 4), reached 4 crafts -> boundary should be 3 (NOT 0!).
        let b = stock::boundary(&cat, &breq, &bplan, &samples, 4, 42);
        assert_eq!(
            b,
            Some(3),
            "stock::boundary must see sibling convertible ingredient credited into stock_overrides"
        );
    }

    #[test]
    fn shared_node_skill_key_tracks_farming_and_cross_skill_loadout_stocks() {
        let mut p0 = PlayerProfile::default();
        let farm_kit = SkillLoadout {
            potion: Some(mi2_data::profile::ConsumableSlotConfig {
                item_id: "FarmPot".into(),
                enabled: true,
                depletion_mode: mi2_data::profile::DepletionMode::Deplete,
                quantity_override: None,
            }),
            ..Default::default()
        };
        p0.skill_loadouts
            .insert("MelvorBase:Farming".into(), farm_kit);
        let combat_kit = SkillLoadout {
            ammo: Some(mi2_data::profile::ConsumableSlotConfig {
                item_id: "CombatAmmo".into(),
                enabled: true,
                depletion_mode: mi2_data::profile::DepletionMode::Deplete,
                quantity_override: None,
            }),
            ..Default::default()
        };
        p0.skill_loadouts
            .insert("MelvorBase:Combat".into(), combat_kit);

        let target = SkillActionTarget::Mining {
            recipe_id: "Copper".into(),
        };
        let node_loadout = SkillLoadout::default();
        let cfg = SkillSimConfig::default();
        let displaced = displacement::Displacement::default();

        let (h0, k0) =
            SharedNodeSkillKey::build(&p0, &node_loadout, &target, &cfg, false, &displaced);

        let mut p_farm = p0.clone();
        p_farm.owned_pool.set_bank_quantity("FarmPot", 5);
        p_farm.owned_pool.set_consumable_quantity("FarmPot", 5);
        let (_, k_farm) =
            SharedNodeSkillKey::build(&p_farm, &node_loadout, &target, &cfg, false, &displaced);
        assert!(
            k0 != k_farm,
            "Changing Farming potion stock must invalidate SharedNodeSkillKey for bonuses_when_grown"
        );

        let mut p_combat = p0.clone();
        p_combat.owned_pool.set_bank_quantity("CombatAmmo", 5);
        p_combat.owned_pool.set_consumable_quantity("CombatAmmo", 5);
        let (_, k_combat) =
            SharedNodeSkillKey::build(&p_combat, &node_loadout, &target, &cfg, false, &displaced);
        assert!(
            k0 != k_combat,
            "Changing Combat consumable stock must invalidate SharedNodeSkillKey for EquipmentItemEquipped gates"
        );

        let mut p_unrelated = p0.clone();
        p_unrelated
            .owned_pool
            .set_bank_quantity("UnrelatedOre", 999);
        let (h_unrel, k_unrel) = SharedNodeSkillKey::build(
            &p_unrelated,
            &node_loadout,
            &target,
            &cfg,
            false,
            &displaced,
        );
        assert_eq!(h0, h_unrel);
        assert!(
            k0 == k_unrel,
            "Changing unrelated bank stock must reuse SharedNodeSkillKey"
        );
    }

    #[test]
    fn swarm_r08_f1_seeded_gp_memo_and_shared_order_prices_non_root_isolation() {
        let mut catalog = GameCatalog::default();
        catalog.items.insert(
            "MelvorBase:Log".into(),
            mi2_data::Item {
                id: "MelvorBase:Log".into(),
                display_name: "Log".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 100,
                },
                capabilities: mi2_data::ItemCapabilities::default(),
                bank_tags: Vec::new(),
                ignore_completion: false,
            },
        );
        catalog.woodcutting_recipes.insert(
            "MelvorBase:ChopLog".into(),
            mi2_data::WoodcuttingRecipe {
                id: "MelvorBase:ChopLog".into(),
                display_name: "Chop Log".into(),
                icon: String::new(),
                category: Some("MelvorBase:Trees".into()),
                subcategory: None,
                base_experience: 10.0,
                base_interval: 3_600_000.0, // 1h for 100 GP -> 0.01h per GP
                product: ItemQty {
                    item_id: "MelvorBase:Log".into(),
                    quantity: 1,
                },
                base_max_health: 1,
                random_products_per_hit: Vec::new(),
                random_products_per_cut: Vec::new(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let mut req = ChainRequest::new(
            PlayerProfile::default(),
            ChainTarget::Item {
                item_id: "MelvorBase:Log".into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(10);
        req.fund_gp = true;
        req.objective = ObjectiveMetric::TrueNetGpPerHr;

        let mut choices = choices::Choices::default();
        let mut opt = DagOptimizer::new(&catalog, &req, None, None, &mut choices, None);
        // Seed GP memo as a non-root lookup with empty ancestor stack (exact seeding path in best_unit_for_currency).
        let (gp_est, _, _, _, _) = opt.best_unit_for_currency(
            "MelvorBase:GoldPieces",
            None,
            &mut Vec::new(),
            &mut Vec::new(),
            None,
        );
        assert!(
            (gp_est.net_gp - 1.0).abs() < 1e-6,
            "Seeded non-root GP memo must include +1.0 GP/GP credit (got net_gp={}); omitting it double-charges Shop GP costs",
            gp_est.net_gp
        );

        // Verify ProbeKey separates combat_activity = false vs true so marginal::price_time
        // never collides with item-drop probes when enemy ID == dropped item ID (R08-F5).
        let k_item = ProbeKey::new("MelvorBase:Goblin", "combat:Goblin", "", None, None, false);
        let k_act = ProbeKey::new("MelvorBase:Goblin", "combat:Goblin", "", None, None, true);
        assert!(
            k_item != k_act,
            "ProbeKey must distinguish combat_activity=true from combat_activity=false"
        );
    }

    #[test]
    fn swarm_r08_f5_probe_cache_separates_combat_activity_from_item_drop() {
        let mut catalog = GameCatalog::default();
        let twin_id = "MelvorBase:TwinId";
        // Colliding item + enemy ID: item exists in catalog.items AND enemy shares the same ID.
        catalog.items.insert(
            twin_id.into(),
            mi2_data::Item {
                id: twin_id.into(),
                display_name: "Twin Item".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 5,
                },
                capabilities: mi2_data::ItemCapabilities::default(),
                bank_tags: Vec::new(),
                ignore_completion: false,
            },
        );
        catalog.enemies.insert(
            twin_id.into(),
            mi2_data::Enemy {
                id: twin_id.into(),
                display_name: "Twin Enemy".into(),
                icon: String::new(),
                levels: BTreeMap::new(),
                stats: mi2_data::CombatStatsBlock::default(),
                damage_type: None,
                element: None,
                stances: vec![],
                drops: mi2_data::DropPool {
                    fixed_items: vec![mi2_data::ItemRange {
                        item_id: twin_id.into(),
                        min_quantity: 1,
                        max_quantity: 1,
                    }],
                    item_tables: vec![],
                    fixed_currencies: vec![],
                },
                attacks: vec![],
                passives: vec![],
                requirements: vec![],
                display_requirements: vec![],
                ignore_completion: false,
            },
        );
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Attack", 50);
        profile.set_skill_level("MelvorBase:Strength", 50);
        profile.set_skill_level("MelvorBase:Hitpoints", 50);

        let mut req = ChainRequest::new(
            profile,
            ChainTarget::Combat(CombatTarget::Enemy(twin_id.into())),
        );
        req.mode = CalcMode::TargetQuantity(5);
        req.progression_mode = Some(ProgressionMode::FrozenSnapshot);

        let cand = CandidateSource {
            source_id: format!("combat:{twin_id}"),
            label: "Twin Enemy".into(),
            skill_id: Some("MelvorBase:Combat".into()),
            kind: SourceKind::CombatDrop {
                enemy_id: twin_id.into(),
                area_ids: vec![],
            },
            expected_quantity_per_action: Some(0.1), // 10% drop rate vs 1.0 kill/kill for combat activity
            status: RequirementStatus::Unlocked,
        };

        let mut choices = choices::Choices::default();
        let mut opt = DagOptimizer::new(&catalog, &req, None, None, &mut choices, None);

        let (item_probe, _) = opt.standalone_probe_for_candidate(
            twin_id, &cand, None, None, None, None, None, None, false,
        );
        let (act_probe, _) = opt.standalone_probe_for_candidate(
            twin_id, &cand, None, None, None, None, None, None, true,
        );

        assert_eq!(
            opt.standalone_cache.len(),
            2,
            "standalone_cache must store item-drop and combat-activity probes under distinct ProbeKeys"
        );
        assert!(
            item_probe.0.active_hours.is_finite()
                && act_probe.0.active_hours.is_finite()
                && act_probe.0.active_hours > 0.0,
            "Both probes must produce finite positive hours (item={}, act={})",
            item_probe.0.active_hours,
            act_probe.0.active_hours
        );
        let ratio = item_probe.0.active_hours / act_probe.0.active_hours;
        assert!(
            (ratio - 10.0).abs() < 0.25,
            "10% item-drop probe must take ~10x hours/unit of combat-activity kill probe (got ratio={ratio}, item={}, act={})",
            item_probe.0.active_hours,
            act_probe.0.active_hours
        );
    }

    #[test]
    fn wave5_run_stock_trial_executes_root_sell_item_and_respects_lock() {
        let mut catalog = GameCatalog::default();
        catalog.currencies.insert(
            "MelvorBase:GoldPieces".into(),
            mi2_data::Currency {
                id: "MelvorBase:GoldPieces".into(),
                display_name: "Gold Pieces".into(),
                display_name_short: "GP".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        catalog.items.insert(
            "MelvorBase:Gem".into(),
            mi2_data::Item {
                id: "MelvorBase:Gem".into(),
                display_name: "Gem".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 40,
                },
                capabilities: Default::default(),
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let build_plan = |profile: PlayerProfile| {
            let mut req = ChainRequest::new(
                profile.clone(),
                ChainTarget::Currency {
                    currency_id: "MelvorBase:GoldPieces".into(),
                },
            );
            req.mode = CalcMode::MaxFromStock;
            let root = ResolvedDagNode {
                idx: 0,
                parent_idx: None,
                node_path: vec!["MelvorBase:GoldPieces".into()],
                node_path_key: "MelvorBase:GoldPieces".into(),
                item_id: "MelvorBase:GoldPieces".into(),
                is_currency: true,
                is_self_sustain_consumable: false,
                display_name: "Gold Pieces".into(),
                source_id: "sell:gather:MelvorBase:Mining:Gem:MelvorBase:Gem".into(),
                source_label: "Sell Gem for GP".into(),
                source_kind: SourceKind::SellItem {
                    item_id: "MelvorBase:Gem".into(),
                    harvest_source_id: "gather:MelvorBase:Mining:Gem".into(),
                },
                reported_source_kind: None,
                selection_reason: SourceSelectionReason::AutoOptimized,
                requirement_status: RequirementStatus::Unlocked,
                skill_id: None,
                loadout: SkillLoadout::default(),
                auto_hunt: false,
                override_cfg: None,
                use_bank_first: false,
                children: vec![1],
                child_for_item: BTreeMap::from([("MelvorBase:Gem".into(), 1)]),
                child_for_consumable: BTreeMap::new(),
                self_sustain_items: BTreeSet::new(),
                can_produce_target: true,
                cycle_detected: false,
                cycle_note: None,
                potential_byproducts: BTreeSet::new(),
                is_leaf_farm_node: false,
                shares_finite_stock_with_descendant: false,
                shared_stock_items: vec![],
                fishing_priority_product_id: None,
                artisan_reward_mode_id: None,
            };
            let child = ResolvedDagNode {
                idx: 1,
                parent_idx: Some(0),
                node_path: vec!["MelvorBase:GoldPieces".into(), "MelvorBase:Gem".into()],
                node_path_key: "MelvorBase:GoldPieces/MelvorBase:Gem".into(),
                item_id: "MelvorBase:Gem".into(),
                is_currency: false,
                is_self_sustain_consumable: false,
                display_name: "Gem".into(),
                source_id: "bank_stock".into(),
                source_label: "Use Bank Stock".into(),
                source_kind: SourceKind::UseBankStock,
                reported_source_kind: None,
                selection_reason: SourceSelectionReason::AutoOptimized,
                requirement_status: RequirementStatus::Unlocked,
                skill_id: None,
                loadout: SkillLoadout::default(),
                auto_hunt: false,
                override_cfg: None,
                use_bank_first: true,
                children: vec![],
                child_for_item: BTreeMap::new(),
                child_for_consumable: BTreeMap::new(),
                self_sustain_items: BTreeSet::new(),
                can_produce_target: true,
                cycle_detected: false,
                cycle_note: None,
                potential_byproducts: BTreeSet::new(),
                is_leaf_farm_node: false,
                shares_finite_stock_with_descendant: false,
                shared_stock_items: vec![],
                fishing_priority_product_id: None,
                artisan_reward_mode_id: None,
            };
            let plan = ResolvedDagPlan {
                observe_mastery: false,
                order_probe: None,
                cancel_token: None,
                passive_wall_clock_budget_hours: None,
                quantity_sensitive: false,
                target_skill_id: None,
                root_idx: 0,
                nodes: vec![root, child],
                any_cycle_detected: false,
                active_working_profile: profile,
                est_unit_active_hours: 0.0,
                est_unit_passive_hours: 0.0,
                est_steady_root_qty: 1,
                stock_probe: None,
                stock_batch: false,
                hunt_sample: None,
                displaced: displacement::Displacement::default(),
                supply_orders: Default::default(),
                skill_caches: PlanSkillCaches::default(),
                shared_skill_caches: None,
                hunt_samples: None,
                wood_rolls: None,
            };
            (req, plan)
        };

        let mut p = PlayerProfile::default();
        p.owned_pool.set_bank_quantity("MelvorBase:Gem", 25);
        let (req, plan) = build_plan(p.clone());
        let sample = run_stock_trial(
            &catalog,
            &req,
            &plan,
            None,
            0x5E11,
            false,
            PassiveStartSchedule::default(),
            false,
        );
        assert!(
            (sample.output_quantity - 1000.0).abs() < 1e-6,
            "SellItem in run_stock_trial must yield 25 * 40 = 1000 GP, got {}",
            sample.output_quantity
        );
        assert!(
            (sample.node_samples[1].qty_from_bank - 25.0).abs() < 1e-6,
            "child must draw 25 Gems from bank, got {}",
            sample.node_samples[1].qty_from_bank
        );

        let mut p_locked = p;
        p_locked.locked_bank_items.insert("MelvorBase:Gem".into());
        let (req_l, plan_l) = build_plan(p_locked);
        let sample_l = run_stock_trial(
            &catalog,
            &req_l,
            &plan_l,
            None,
            0x5E11,
            false,
            PassiveStartSchedule::default(),
            false,
        );
        assert!(
            sample_l.output_quantity < 1e-6,
            "locked Gem must not be sold in run_stock_trial, got {}",
            sample_l.output_quantity
        );
    }
}
