use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use mi2_data::acquisition::{CandidateSource, SourceKind};
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout,
    TimeWeatherConfig,
};
use mi2_data::requirements::{RequirementStatus, evaluate_requirements_with_lookup};
use mi2_data::{ComponentRef, CostBundle, GameCatalog, ItemQty, WeightedItemDrop};
use rand_core::{Rng, SeedableRng};
use rand_xoshiro::Xoshiro256PlusPlus;
use serde::{Deserialize, Serialize};

use crate::combat::{
    CombatSimConfig, CombatStopCondition, CombatTarget, MicroBracketCache, SlayerStopCondition,
    simulate_combat_trial_with_config, simulate_slayer_master_trial_with_config,
};
use crate::passive::{
    PassiveDemand, PassiveSlotRef, PassiveTarget, PassiveTrialOutcome, SlotPartitionPlan,
    partition_passive_slots, simulate_passive_trial,
};
use crate::schedule::AfkScheduleReport;
use crate::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, simulate_skill_trial,
    standard_xp_for_level,
};
use crate::stats::{
    AggregatedStats, ModifierContext, aggregate_stats, combine_group_a, combine_group_c,
    populate_profile_bonus_events,
};

const DEFAULT_STAGE1_TRIALS: usize = 150;
const DEFAULT_STAGE2_TRIALS: usize = 2_000;
const DEFAULT_SEED: u64 = 0x4D49_325F_4348_4149;
const DEFAULT_STEADY_STATE_HOURS: f64 = 1.0;
const HISTOGRAM_BIN_COUNT: usize = 24;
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
    let agg = aggregate_stats(catalog, profile, &default_loadout, &ctx);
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
    /// Divide rates by wall-clock bottleneck `max(T_active, T_passive)`.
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
    /// Per-node overrides keyed by full `node_path_key` (`path.join("/")`, highest priority) or `item_id`.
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
    /// For quantity goals only, obtain ingredients without spending existing stock.
    /// Explicit per-node decisions still take priority.
    #[serde(default)]
    pub self_supply_quantity: bool,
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
        }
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
    pub target: ChainTarget,
    pub mode: CalcMode,
    pub denominator: RateDenominator,
    pub objective: ObjectiveMetric,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_skill_id: Option<String>,
    pub any_cycle_detected: bool,

    pub output_quantity: f64,
    pub active_hours: f64,
    pub passive_wall_hours: f64,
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
    if depth >= 4 || !visiting.insert(item_id.to_string()) {
        return 0.0;
    }
    let val = catalog
        .items
        .get(item_id)
        .and_then(|it| it.capabilities.openable.as_ref())
        .map_or(0.0, |op| {
            let mut total = 0.0;
            for a in &op.always_drops {
                if a.quantity > 0 {
                    total += a.quantity as f64
                        * item_opportunity_value_gp_rec(catalog, &a.item_id, depth + 1, visiting);
                }
            }
            let total_w: f64 = op.drop_table.iter().map(|d| d.weight.max(0.0)).sum();
            if total_w > 0.0 {
                for row in &op.drop_table {
                    if row.weight <= 0.0 {
                        continue;
                    }
                    let avg_qty = 0.5 * (row.min_quantity.max(0) + row.max_quantity.max(0)) as f64;
                    total += (row.weight / total_w)
                        * avg_qty
                        * item_opportunity_value_gp_rec(catalog, &row.item_id, depth + 1, visiting);
                }
            }
            total
        });
    visiting.remove(item_id);
    val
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
    pub source_label: String,
    pub skill_id: Option<String>,
    pub selection_reason: SourceSelectionReason,
    pub cycle_detected: bool,
    pub cycle_note: Option<String>,
    pub requirement_status: RequirementStatus,
    pub loadout: SkillLoadout,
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

#[derive(Debug, Clone)]
pub(crate) struct ResolvedDagPlan {
    pub nodes: Vec<ResolvedDagNode>,
    pub root_idx: usize,
    pub target_skill_id: Option<String>,
    pub any_cycle_detected: bool,
    pub active_working_profile: PlayerProfile,
    pub displaced_farming_plots: BTreeSet<String>,
    pub displaced_ranching_lands: BTreeSet<String>,
    /// Deterministic unit estimate of total chain hours per 1 root unit.
    pub est_unit_active_hours: f64,
    pub est_unit_passive_hours: f64,
    pub est_steady_root_qty: u64,
}

#[derive(Debug, Clone, Default)]
struct UnitEstimate {
    active_hours: f64,
    passive_hours: f64,
    net_gp: f64,
    target_xp: f64,
    total_xp: f64,
    uses_bank_fallback: bool,
}

fn find_override<'a>(
    req: &'a ChainRequest,
    path_key: &str,
    item_id: &str,
) -> Option<&'a ChainNodeOverride> {
    req.node_overrides
        .get(path_key)
        .or_else(|| req.node_overrides.get(item_id))
}

/// Returns `true` iff `kind` has a positive chance of actually producing `item_id` under
/// `(profile, loadout)` — specifically rejecting Mining `bar_item` / `stone_item` / `essence_item`
/// bonus procs when their corresponding chance stat (`BarItemChance`, `StoneItemChance`,
/// `EssenceItemChance`) is `<= 0.0`.
pub(crate) fn source_can_produce_item(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    kind: &SourceKind,
    item_id: &str,
) -> bool {
    if let SourceKind::Gathering {
        skill_id,
        recipe_id,
    } = kind
        && skill_id == "MelvorBase:Mining"
        && let Some(r) = catalog.mining_recipes.get(recipe_id)
    {
        if r.product.item_id == item_id
            || r.random_products_per_hit
                .iter()
                .any(|p| p.item_id == item_id && p.chance > 0.0)
        {
            return true;
        }
        let ctx = ModifierContext::for_skill("MelvorBase:Mining").with_recipe(recipe_id);
        let stats = aggregate_stats(catalog, profile, loadout, &ctx);
        if r.bar_item.as_deref() == Some(item_id) {
            return stats.component_value("MelvorBase:MiningAction", "BarItemChance") > 0.0;
        }
        if r.stone_item.as_deref() == Some(item_id) {
            return stats.component_value("MelvorBase:MiningAction", "StoneItemChance") > 0.0;
        }
        if r.essence_item.as_deref() == Some(item_id) {
            return stats.component_value("MelvorBase:MiningAction", "EssenceItemChance") > 0.0;
        }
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

fn is_repeatable_source(catalog: &GameCatalog, src: &CandidateSource) -> bool {
    match &src.kind {
        SourceKind::UseBankStock
        | SourceKind::QuestReward { .. }
        | SourceKind::MasteryGuildReward { .. } => false,
        SourceKind::Gathering { recipe_id, .. } if recipe_id == "MelvorBase:MiningGlobalBonus" => {
            false
        }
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

#[allow(clippy::too_many_arguments)]
fn effective_loadout_for_source(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    kind: &SourceKind,
    skill_id: Option<&str>,
    override_cfg: Option<&ChainNodeOverride>,
    allow_auto_hunting_setup: bool,
    use_bank_for_submaterials: bool,
    preview_locked: bool,
) -> SkillLoadout {
    let mut loadout = if let Some(ov) = override_cfg.and_then(|o| o.loadout.clone()) {
        ov
    } else {
        match kind {
            SourceKind::CombatDrop { enemy_id, .. } => profile.loadout_for_enemy(enemy_id),
            SourceKind::DungeonReward { .. }
            | SourceKind::CombatAreaReward { .. }
            | SourceKind::SlayerMaster { .. } => profile.loadout_for_skill("MelvorBase:Combat"),
            _ => skill_id
                .map(|s| profile.loadout_for_skill(s))
                .unwrap_or_default(),
        }
    };

    // For Hunting sub-nodes inside crafting chains (e.g. Hunting an animal for hides/meat and
    // crafting it up from scratch), automatically resolve a valid player-owned/craftable trap
    // or unlocked Trapless mode when the profile's default Hunting slot doesn't match this animal.
    if allow_auto_hunting_setup
        && override_cfg.and_then(|o| o.loadout.as_ref()).is_none()
        && let SourceKind::Gathering {
            skill_id: g_skill,
            recipe_id: animal_id,
        } = kind
        && g_skill == "MelvorBase:Hunting"
        && let Some(animal) = catalog.hunting_animals.get(animal_id)
        && let Some(req_trap_type) = animal.trap_type.as_deref()
    {
        let trapless_unlocked = animal.enable_trapless
            && (preview_locked
                || animal.trapless_requirements.is_empty()
                || mi2_data::requirements::evaluate_requirements(
                    &animal.trapless_requirements,
                    profile,
                    catalog,
                )
                .is_unlocked());

        let current_valid = if loadout.trapless_enabled && trapless_unlocked {
            true
        } else if let Some(cur_trap) = loadout.trap.as_ref().filter(|t| t.enabled)
            && let Some(it) = catalog.items.get(&cur_trap.item_id)
            && it
                .capabilities
                .hunting_trap
                .as_ref()
                .is_some_and(|ht| ht.trap_type == req_trap_type)
        {
            match cur_trap.depletion_mode {
                DepletionMode::Infinite | DepletionMode::SelfSustain => true,
                DepletionMode::Deplete => {
                    use_bank_for_submaterials
                        && cur_trap.quantity_override.unwrap_or_else(|| {
                            profile.owned_pool.consumable_quantity(&cur_trap.item_id)
                        }) > 0
                }
            }
        } else {
            false
        };

        if !current_valid {
            let mut compat_traps: Vec<(&mi2_data::Item, u64)> = catalog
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

            let find_endless_trap = || -> Option<String> {
                compat_traps
                    .iter()
                    .find(|(it, _)| {
                        catalog
                            .acquisition_index
                            .sources_for_item(&it.id, profile, preview_locked)
                            .iter()
                            .any(|s| {
                                (preview_locked || s.status.is_unlocked())
                                    && !matches!(s.kind, SourceKind::UseBankStock)
                            })
                    })
                    .map(|(it, _)| it.id.clone())
            };

            if !use_bank_for_submaterials {
                if trapless_unlocked {
                    loadout.trapless_enabled = true;
                    loadout.trap = None;
                } else if let Some(trap_id) = find_endless_trap() {
                    loadout.trapless_enabled = false;
                    loadout.trap = Some(ConsumableSlotConfig::new(
                        trap_id,
                        DepletionMode::SelfSustain,
                    ));
                }
            } else if let Some((it, _)) = compat_traps.iter().find(|(_, qty)| *qty > 0) {
                loadout.trapless_enabled = false;
                loadout.trap = Some(ConsumableSlotConfig::new(
                    it.id.clone(),
                    DepletionMode::Deplete,
                ));
            } else if trapless_unlocked {
                loadout.trapless_enabled = true;
                loadout.trap = None;
            } else if let Some(trap_id) = find_endless_trap() {
                loadout.trapless_enabled = false;
                loadout.trap = Some(ConsumableSlotConfig::new(
                    trap_id,
                    DepletionMode::SelfSustain,
                ));
            }
        }
    }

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
        if let Some(spell_id) = &loadout.magic_spell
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
    loadout
}

/// Collects all item IDs and currency IDs set to `DepletionMode::SelfSustain` on `loadout`.
fn collect_self_sustain_consumables(
    catalog: &GameCatalog,
    loadout: &SkillLoadout,
    kind: &SourceKind,
) -> (Vec<String>, Vec<String>) {
    let mut items = Vec::new();
    let mut currencies = Vec::new();
    let mut push_item = |id: &str| {
        if !items.iter().any(|x| x == id) {
            items.push(id.to_string());
        }
    };

    let check = |slot: &Option<ConsumableSlotConfig>, push: &mut dyn FnMut(&str)| {
        if let Some(cfg) = slot
            && cfg.enabled
            && cfg.depletion_mode == DepletionMode::SelfSustain
        {
            push(&cfg.item_id);
        }
    };

    check(&loadout.potion, &mut push_item);
    // Food only applies when damage can occur (Combat, Thieving, Agility)
    if matches!(
        kind,
        SourceKind::CombatDrop { .. }
            | SourceKind::DungeonReward { .. }
            | SourceKind::CombatAreaReward { .. }
            | SourceKind::SlayerMaster { .. }
            | SourceKind::AgilityReward { .. }
    ) || matches!(kind, SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Thieving")
    {
        check(&loadout.food, &mut push_item);
    }
    check(&loadout.bait, &mut push_item);
    check(&loadout.trap, &mut push_item);
    check(&loadout.ammo, &mut push_item);
    for cfg in loadout.extra_consumables.values() {
        if cfg.enabled && cfg.depletion_mode == DepletionMode::SelfSustain {
            push_item(&cfg.item_id);
        }
    }

    if matches!(
        kind,
        SourceKind::CombatDrop { .. }
            | SourceKind::DungeonReward { .. }
            | SourceKind::CombatAreaReward { .. }
            | SourceKind::SlayerMaster { .. }
    ) {
        if loadout.rune_depletion_mode == DepletionMode::SelfSustain {
            if let Some(spell_id) = &loadout.magic_spell
                && let Some(spell) = catalog.magic_spells.get(spell_id)
            {
                for rc in &spell.rune_costs {
                    push_item(&rc.item_id);
                }
            }
            if let Some(imb_id) = &loadout.magic_imbuement
                && let Some(imb) = catalog.imbuements.get(imb_id)
            {
                for rc in &imb.rune_costs {
                    push_item(&rc.item_id);
                }
            }
        }
        if !loadout.prayers.is_empty()
            && loadout.prayer_depletion_mode == DepletionMode::SelfSustain
        {
            currencies.push("MelvorBase:PrayerPoints".to_string());
        }
    }

    (items, currencies)
}

/// Collects finite `Deplete`-mode consumable item IDs active on `loadout` for `kind`.
fn collect_finite_deplete_consumables(
    catalog: &GameCatalog,
    loadout: &SkillLoadout,
    kind: &SourceKind,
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
    if matches!(
        kind,
        SourceKind::CombatDrop { .. }
            | SourceKind::DungeonReward { .. }
            | SourceKind::CombatAreaReward { .. }
            | SourceKind::SlayerMaster { .. }
            | SourceKind::AgilityReward { .. }
    ) || matches!(kind, SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Thieving")
    {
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
    for item_id in loadout.equipment.values() {
        if loadout.ammo.as_ref().is_some_and(|a| a.item_id == *item_id) {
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
    ) && loadout.rune_depletion_mode == DepletionMode::Deplete
    {
        if let Some(spell_id) = &loadout.magic_spell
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
    set
}

/// Returns direct item ingredients and non-GP currency ingredients required per action of `kind`.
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
                    for treat in &a.treats {
                        costs.items.push(ItemQty {
                            item_id: treat.item_id.clone(),
                            quantity: treat.quantity.max(1),
                        });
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
        SourceKind::BuryItem { item_id } => CostBundle {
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

fn source_would_cycle(
    catalog: &GameCatalog,
    src: &CandidateSource,
    ancestor_items: &[String],
    ancestor_sources: &[String],
) -> bool {
    if ancestor_sources.iter().any(|s| s == &src.source_id) {
        return true;
    }
    let costs = source_direct_costs(catalog, &src.kind);
    for it in &costs.items {
        if ancestor_items.iter().any(|a| a == &it.item_id) {
            return true;
        }
    }
    for cur in &costs.currencies {
        if !is_gp_currency(&cur.currency_id) && ancestor_items.iter().any(|a| a == &cur.currency_id)
        {
            return true;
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
                let cid = if catalog.astrology_constellations.contains_key(recipe_id) {
                    recipe_id.clone()
                } else {
                    catalog
                        .astrology_constellations
                        .values()
                        .find(|c| c.events.iter().any(|e| e == recipe_id))
                        .or_else(|| catalog.astrology_constellations.values().next())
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
        SourceKind::RewardMode {
            skill_id,
            reward_mode_id,
        } => {
            let rec = catalog
                .artisan_recipes
                .values()
                .find(|r| r.skill_id == *skill_id)?;
            Some(SkillActionTarget::Artisan {
                skill_id: skill_id.clone(),
                recipe_id: rec.id.clone(),
                alternative_reward_mode_id: Some(reward_mode_id.clone()),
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
                        evaluate_requirements_with_lookup(&a.unlock_requirements, profile, lookup)
                            .is_unlocked()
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

type StandaloneProbeResult = (UnitEstimate, Vec<(String, f64)>, Vec<(String, f64)>);

type RootSourceResolution = (
    String,
    bool,
    CandidateSource,
    SourceSelectionReason,
    bool,
    Option<String>,
);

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

/// Fast analytical unit-rate estimator for a single source (per 1 unit of `item_id`), used by
/// bottom-up memoized auto-expansion optimization and `TargetDuration` initial seeding.
#[allow(clippy::too_many_arguments)]
fn estimate_source_unit_standalone(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    kind: &SourceKind,
    item_id: &str,
    expected_per_action_hint: Option<f64>,
    target_skill_id: Option<&str>,
    schedule: &AfkSchedule,
    cache: Option<&MicroBracketCache>,
    override_cfg: Option<&ChainNodeOverride>,
    displace_global_buffs: bool,
    preview_locked: bool,
    fishing_priority: Option<&str>,
    artisan_reward_mode_id: Option<&str>,
) -> StandaloneProbeResult {
    let mut est = UnitEstimate::default();
    let mut item_deps: Vec<(String, f64)> = Vec::new();
    let mut curr_deps: Vec<(String, f64)> = Vec::new();

    if !source_can_produce_item(catalog, profile, loadout, kind, item_id) {
        est.active_hours = f64::INFINITY;
        return (est, item_deps, curr_deps);
    }

    let is_currency = catalog.currencies.contains_key(item_id);
    let is_activity_root =
        (!is_currency && !catalog.items.contains_key(item_id)) || artisan_reward_mode_id.is_some();
    let is_gp_target = is_currency && is_gp_currency(item_id);

    match kind {
        SourceKind::UseBankStock => {
            est.uses_bank_fallback = true;
            est.net_gp = if is_currency {
                0.0
            } else {
                -item_opportunity_value_gp(catalog, item_id)
            };
            return (est, item_deps, curr_deps);
        }
        SourceKind::ShopPurchase { purchase_id } => {
            if let Some(sp) = catalog.shop_purchases.get(purchase_id) {
                let provided: f64 = sp
                    .provides
                    .items
                    .iter()
                    .filter(|i| i.item_id == item_id)
                    .map(|i| i.quantity.max(1) as f64)
                    .chain(
                        sp.provides
                            .currencies
                            .iter()
                            .filter(|c| c.currency_id == item_id)
                            .map(|c| c.quantity.max(1) as f64),
                    )
                    .sum::<f64>()
                    .max(1.0);
                for c in &sp.costs.currencies {
                    if is_gp_currency(&c.currency_id) {
                        est.net_gp -= c.quantity.max(0) as f64 / provided;
                    } else {
                        curr_deps
                            .push((c.currency_id.clone(), c.quantity.max(0) as f64 / provided));
                    }
                }
                for it in &sp.costs.items {
                    item_deps.push((it.item_id.clone(), it.quantity.max(0) as f64 / provided));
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
                for c in &up.costs.currencies {
                    if is_gp_currency(&c.currency_id) {
                        est.net_gp -= c.quantity.max(0) as f64 / qty;
                    } else {
                        curr_deps.push((c.currency_id.clone(), c.quantity.max(0) as f64 / qty));
                    }
                }
                for it in &up.costs.items {
                    item_deps.push((it.item_id.clone(), it.quantity.max(0) as f64 / qty));
                }
            }
            return (est, item_deps, curr_deps);
        }
        SourceKind::Openable { container_item_id } => {
            let mut expected_per_open = 0.0;
            if let Some(it) = catalog.items.get(container_item_id)
                && let Some(op) = &it.capabilities.openable
            {
                for a in &op.always_drops {
                    if a.item_id == item_id {
                        expected_per_open += a.quantity.max(0) as f64;
                    }
                }
                let total_w: f64 = op.drop_table.iter().map(|d| d.weight).sum();
                if total_w > 0.0 {
                    for row in &op.drop_table {
                        if row.item_id == item_id {
                            let avg = 0.5 * (row.min_quantity + row.max_quantity) as f64;
                            expected_per_open += (row.weight / total_w) * avg;
                        }
                    }
                }
            }
            let opens_per_unit = if expected_per_open > 1e-9 {
                1.0 / expected_per_open
            } else {
                1.0
            };
            item_deps.push((container_item_id.clone(), opens_per_unit));
            return (est, item_deps, curr_deps);
        }
        SourceKind::BuryItem { item_id: bone_id } => {
            let gain = bury_reward_per_item(catalog, profile, bone_id).max(1) as f64;
            item_deps.push((bone_id.clone(), 1.0 / gain));
            return (est, item_deps, curr_deps);
        }
        _ => {}
    }

    // Active skill quick deterministic probe
    if let Some(skill_target) =
        source_kind_to_skill_target(catalog, kind, fishing_priority, artisan_reward_mode_id)
    {
        let cfg = SkillSimConfig {
            stop_condition: StopCondition::Actions(25),
            progression_mode: ProgressionMode::FrozenSnapshot,
            max_duration_hours: 10.0,
            enforce_ingredient_stock: false,
            stop_on_death: false,
            time_weather: Some(profile.time_weather.clone()),
            ignore_unlock_requirements: preview_locked,
            ..SkillSimConfig::default()
        };
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(0x51A7_E571);
        let out = simulate_skill_trial(catalog, profile, loadout, &skill_target, &cfg, &mut rng);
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
        let denom_qty = if is_currency {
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
        est.active_hours = out.elapsed_hours / denom_qty;
        est.total_xp = out.xp_gained.values().sum::<f64>() / denom_qty;
        if let Some(ts) = target_skill_id {
            est.target_xp = out.xp_gained.get(ts).copied().unwrap_or(0.0) / denom_qty;
        }
        for (cid, &q) in &out.currency_spent {
            if is_gp_currency(cid) {
                est.net_gp -= q as f64 / denom_qty;
            } else {
                curr_deps.push((cid.clone(), q as f64 / denom_qty));
            }
        }
        for (cid, &q) in &out.currency_gained {
            if is_gp_currency(cid) && !is_gp_target {
                est.net_gp += q as f64 / denom_qty;
            }
        }
        for (bid, &q) in &out.byproducts_produced {
            if bid != item_id {
                est.net_gp += (q as f64 * item_sell_price_gp(catalog, bid)) / denom_qty;
            }
        }
        for (iid, &q) in &out.ingredients_consumed {
            item_deps.push((iid.clone(), q as f64 / denom_qty));
        }
        for (cid, &q) in &out.consumables_consumed {
            est.net_gp -= (q as f64 * item_opportunity_value_gp(catalog, cid)) / denom_qty;
        }
        return (est, item_deps, curr_deps);
    }

    // Passive quick probe (amortizing full Ranching / regrowing Farming lifecycles & honoring overrides)
    if let Some(passive_target) = source_kind_to_passive_target(kind, Some(item_id)) {
        let lifecycle_h = passive_lifecycle_probe_hours(catalog, &passive_target);
        let mut demand = PassiveDemand {
            demand_id: format!("est:{item_id}"),
            target: passive_target,
            target_quantity: if lifecycle_h.is_some() { 0 } else { 10 },
            duration_hours_cap: lifecycle_h,
            ..PassiveDemand::farming("", 10)
        };
        if let Some(ov) = override_cfg {
            demand.slot_override = ov.passive_slots;
            demand.compost_override = ov.compost_override.clone();
            demand.water_override = ov.water_override;
            demand.automated_override = ov.automated_override;
        }
        demand.loadout_override = Some(loadout.clone());
        let pplan =
            partition_passive_slots(catalog, profile, &[demand], schedule, displace_global_buffs);
        if pplan.allocations.is_empty()
            || pplan
                .allocations
                .iter()
                .all(|a| a.assigned_slots.is_empty())
        {
            est.active_hours = 1e9;
            est.passive_hours = 1e9;
            est.net_gp = -1e12;
            return (est, item_deps, curr_deps);
        }
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(0x51A7_E572);
        let out = simulate_passive_trial(catalog, profile, &pplan, &mut rng);
        let produced = out.products.get(item_id).copied().unwrap_or(0) as f64;
        if produced <= 0.0 {
            est.active_hours = 1e9;
            est.passive_hours = 1e9;
            est.net_gp = -1e12;
            return (est, item_deps, curr_deps);
        }
        est.passive_hours = out.passive_wall_hours / produced;
        est.active_hours = out.active_overhead_hours / produced;
        est.net_gp -= out.direct_gp_cost as f64 / produced;
        for (bid, &q) in &out.byproducts {
            if bid != item_id {
                est.net_gp += (q as f64 * item_sell_price_gp(catalog, bid)) / produced;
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
            item_deps.push((iid.clone(), q as f64 / produced));
        }
        return (est, item_deps, curr_deps);
    }

    // Combat / Slayer quick probe
    if let Some(combat_target) = source_kind_to_combat_target(catalog, profile, kind) {
        let cfg = CombatSimConfig {
            progression_mode: ProgressionMode::FrozenSnapshot,
            stop_on_death: true,
            max_duration_hours: 4.0,
            ignore_unlock_requirements: preview_locked,
            populate_bracket_cache: false,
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
                cache,
                &cfg,
                &mut rng,
            );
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
                est.net_gp += (q as f64 * item_sell_price_gp(catalog, iid)) / expected_qty;
            }
            for (cid, &q) in &out.currency_looted {
                if is_gp_currency(cid) {
                    est.net_gp += q as f64 / expected_qty;
                }
            }
            if let Some(f) = &loadout.food {
                est.net_gp -= (out.food_consumed as f64
                    * item_opportunity_value_gp(catalog, &f.item_id))
                    / expected_qty;
            }
            return (est, item_deps, curr_deps);
        }

        let probe_stop = match &combat_target {
            CombatTarget::Dungeon(_) => CombatStopCondition::DungeonClears(1),
            _ => CombatStopCondition::Kills(5),
        };
        let out = simulate_combat_trial_with_config(
            catalog,
            profile,
            loadout,
            &combat_target,
            probe_stop,
            cache,
            &cfg,
            &mut rng,
        );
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
        let completions = if out.dungeon_clears > 0 {
            out.dungeon_clears
        } else {
            out.kills
        };
        let expected_qty = if is_currency {
            if produced > 0.0 {
                produced
            } else if let Some(hint) = expected_per_action_hint.filter(|&h| h > 1e-9) {
                (completions.max(1) as f64) * hint
            } else {
                est.active_hours = 1e9;
                est.net_gp = -1e12;
                return (est, item_deps, curr_deps);
            }
        } else if produced > 0.0 {
            produced
        } else if is_activity_root {
            completions.max(1) as f64
        } else if let Some(hint) = expected_per_action_hint.filter(|&h| h > 1e-9) {
            (completions.max(1) as f64) * hint
        } else {
            est.active_hours = 1e9;
            est.net_gp = -1e12;
            return (est, item_deps, curr_deps);
        };
        est.active_hours = out.elapsed_hours / expected_qty.max(1e-6);
        est.total_xp = out.xp_gained.values().sum::<f64>() / expected_qty.max(1e-6);
        if let Some(ts) = target_skill_id {
            est.target_xp =
                target_skill_xp_from_map(catalog, &out.xp_gained, ts) / expected_qty.max(1e-6);
        }
        for (iid, &q) in &out.items_looted {
            if iid != item_id {
                est.net_gp +=
                    (q as f64 * item_sell_price_gp(catalog, iid)) / expected_qty.max(1e-6);
            }
        }
        for (cid, &q) in &out.currency_looted {
            if is_gp_currency(cid) && !is_gp_target {
                est.net_gp += q as f64 / expected_qty.max(1e-6);
            }
        }
        if let Some(f) = &loadout.food {
            est.net_gp -= (out.food_consumed as f64
                * item_opportunity_value_gp(catalog, &f.item_id))
                / expected_qty.max(1e-6);
        }
        return (est, item_deps, curr_deps);
    }

    (est, item_deps, curr_deps)
}

/// Memoized unconstrained optimal subtree summary for an item or currency.
#[derive(Debug, Clone)]
struct MemoUnitResult {
    source_id: String,
    estimate: UnitEstimate,
    /// All items/currencies referenced in this optimal subtree (including the subtree root).
    used_items: Vec<String>,
    /// All source IDs referenced in this optimal subtree.
    used_sources: Vec<String>,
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

/// Bottom-up memoized estimator for selecting the best unlocked non-cyclic source for `item_id`.
struct DagOptimizer<'a> {
    catalog: &'a GameCatalog,
    req: &'a ChainRequest,
    schedule: AfkSchedule,
    cache: Option<&'a MicroBracketCache>,
    target_skill_id: Option<String>,
    /// True if `req.node_overrides` contains any path-qualified (`a/b`) override key.
    has_path_overrides: bool,
    /// Memoized unconstrained optimal `(source_id, UnitEstimate, subtree footprint)` for items at ANY depth.
    item_memo: HashMap<String, MemoUnitResult>,
    /// Memoized unconstrained optimal `(source_id, UnitEstimate, subtree footprint)` for currencies at ANY depth.
    curr_memo: HashMap<String, MemoUnitResult>,
    /// Standalone per-source probe cache keyed by `(item_id, source_id, override_key)` preserved across Dinkelbach iterations.
    standalone_cache: HashMap<(String, String, String), StandaloneProbeResult>,
    /// Reference marginal GP/hr from root context (for comparing 0-time shop vs positive-time gathering).
    ref_gp_per_hr: f64,
    ref_xp_per_hr: f64,
}

impl<'a> DagOptimizer<'a> {
    fn clear_memo(&mut self) {
        self.item_memo.clear();
        self.curr_memo.clear();
    }

    fn score_unit(&self, item_id: &str, u: &UnitEstimate, is_root: bool) -> f64 {
        // Infeasible / dead / 0-slot / 0-output sources must NEVER beat any viable source
        // (even a negative-margin 0-time Shop purchase where net_gp / 1e-6 = -5e6!).
        if !u.active_hours.is_finite()
            || !u.passive_hours.is_finite()
            || !u.net_gp.is_finite()
            || u.active_hours >= 1e8
            || u.passive_hours >= 1e8
            || u.net_gp <= -1e11
        {
            return -1e30;
        }
        let t = denominator_hours(u.active_hours, u.passive_hours, self.req.denominator);
        if is_root {
            let sell = if is_gp_currency(item_id) {
                1.0
            } else {
                item_sell_price_gp(self.catalog, item_id)
            };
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
                ObjectiveMetric::FastestTime => -t + u.net_gp * 1e-9,
                ObjectiveMetric::TrueNetGpPerHr => u.net_gp - self.ref_gp_per_hr * t,
                ObjectiveMetric::EffectiveTargetXpPerHr => u.target_xp - self.ref_xp_per_hr * t,
                ObjectiveMetric::TotalXpPerHr => u.total_xp - self.ref_xp_per_hr * t,
                ObjectiveMetric::BestAfkSchedule => u.net_gp - self.ref_gp_per_hr * t,
            }
        }
    }

    /// Evaluates one candidate source and its recursive dependencies.
    /// Returns `(estimate, used_items, used_sources, hit_external_cycle)` where
    /// `hit_external_cycle` is `true` if any cycle check pruned against an ancestor outside `item_id`.
    #[allow(clippy::too_many_arguments)]
    fn evaluate_candidate_unit(
        &mut self,
        item_id: &str,
        cand: &CandidateSource,
        path_key: Option<&str>,
        ancestor_items: &mut Vec<String>,
        ancestor_sources: &mut Vec<String>,
        proper_anc_items_len: usize,
    ) -> (UnitEstimate, Vec<String>, Vec<String>, bool) {
        let lookup_path = path_key.unwrap_or(item_id);
        let ov = find_override(self.req, lookup_path, item_id);
        let cache_ov_key = if let Some(pk) = path_key
            && self.req.node_overrides.contains_key(pk)
        {
            pk.to_string()
        } else if self.req.node_overrides.contains_key(item_id) {
            item_id.to_string()
        } else {
            String::new()
        };
        let cache_key = (item_id.to_string(), cand.source_id.clone(), cache_ov_key);
        let (mut est, item_deps, curr_deps) =
            if let Some(hit) = self.standalone_cache.get(&cache_key) {
                hit.clone()
            } else {
                let allow_auto_hunting = !matches!(
                    self.req.target,
                    ChainTarget::SkillAction(SkillActionTarget::Hunting { .. })
                );
                let loadout = effective_loadout_for_source(
                    self.catalog,
                    &self.req.profile,
                    &cand.kind,
                    cand.skill_id.as_deref(),
                    ov,
                    allow_auto_hunting,
                    self.req.use_bank_for_submaterials,
                    self.req.preview_locked,
                );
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
                let computed = estimate_source_unit_standalone(
                    self.catalog,
                    &self.req.profile,
                    &loadout,
                    &cand.kind,
                    item_id,
                    cand.expected_quantity_per_action,
                    self.target_skill_id.as_deref(),
                    &self.schedule,
                    self.cache,
                    ov,
                    self.req.effective_displace_global_buffs(),
                    self.req.preview_locked,
                    fishing_prio,
                    artisan_mode,
                );
                self.standalone_cache.insert(cache_key, computed.clone());
                computed
            };

        let mut used_items = vec![item_id.to_string()];
        let mut used_sources = vec![cand.source_id.clone()];
        let mut hit_external_cycle = false;

        ancestor_sources.push(cand.source_id.clone());
        for (dep_id, qty) in item_deps {
            if qty <= 0.0 {
                continue;
            }
            if ancestor_items.iter().any(|a| a == &dep_id) {
                if ancestor_items[..proper_anc_items_len]
                    .iter()
                    .any(|a| a == &dep_id)
                {
                    hit_external_cycle = true;
                }
                continue;
            }
            let child_path = path_key.map(|pk| format!("{pk}/{dep_id}"));
            let (dep_est, dep_items, dep_sources, dep_hit_ext) = self.best_unit_for_item(
                &dep_id,
                child_path.as_deref(),
                ancestor_items,
                ancestor_sources,
            );
            if dep_hit_ext {
                hit_external_cycle = true;
            }
            extend_unique_strs(&mut used_items, &dep_items);
            extend_unique_strs(&mut used_sources, &dep_sources);
            est.active_hours += dep_est.active_hours * qty;
            est.passive_hours = est.passive_hours.max(dep_est.passive_hours * qty);
            est.net_gp += dep_est.net_gp * qty;
            est.target_xp += dep_est.target_xp * qty;
            est.total_xp += dep_est.total_xp * qty;
            est.uses_bank_fallback |= dep_est.uses_bank_fallback;
        }
        for (cid, qty) in curr_deps {
            if qty <= 0.0 {
                continue;
            }
            if ancestor_items.iter().any(|a| a == &cid) {
                if ancestor_items[..proper_anc_items_len]
                    .iter()
                    .any(|a| a == &cid)
                {
                    hit_external_cycle = true;
                }
                continue;
            }
            let child_path = path_key.map(|pk| format!("{pk}/{cid}"));
            let (dep_est, dep_items, dep_sources, dep_hit_ext) = self.best_unit_for_currency(
                &cid,
                child_path.as_deref(),
                ancestor_items,
                ancestor_sources,
            );
            if dep_hit_ext {
                hit_external_cycle = true;
            }
            extend_unique_strs(&mut used_items, &dep_items);
            extend_unique_strs(&mut used_sources, &dep_sources);
            est.active_hours += dep_est.active_hours * qty;
            est.passive_hours = est.passive_hours.max(dep_est.passive_hours * qty);
            est.net_gp += dep_est.net_gp * qty;
            est.target_xp += dep_est.target_xp * qty;
            est.total_xp += dep_est.total_xp * qty;
            est.uses_bank_fallback |= dep_est.uses_bank_fallback;
        }
        ancestor_sources.pop();
        (est, used_items, used_sources, hit_external_cycle)
    }

    fn best_unit_for_item(
        &mut self,
        item_id: &str,
        path_key: Option<&str>,
        ancestor_items: &mut Vec<String>,
        ancestor_sources: &mut Vec<String>,
    ) -> (UnitEstimate, Vec<String>, Vec<String>, bool) {
        if !self.has_path_overrides
            && let Some(cached) = self.item_memo.get(item_id)
            && memo_compatible(cached, ancestor_items, ancestor_sources)
        {
            return (
                cached.estimate.clone(),
                cached.used_items.clone(),
                cached.used_sources.clone(),
                false,
            );
        }
        let candidates = self.catalog.acquisition_index.sources_for_item(
            item_id,
            &self.req.profile,
            self.req.preview_locked,
        );
        ancestor_items.push(item_id.to_string());
        let (_, est, used_items, used_sources, hit_ext) = self.pick_best_candidate(
            item_id,
            false,
            &candidates,
            false,
            path_key,
            ancestor_items,
            ancestor_sources,
        );
        ancestor_items.pop();
        (est, used_items, used_sources, hit_ext)
    }

    fn best_unit_for_currency(
        &mut self,
        currency_id: &str,
        path_key: Option<&str>,
        ancestor_items: &mut Vec<String>,
        ancestor_sources: &mut Vec<String>,
    ) -> (UnitEstimate, Vec<String>, Vec<String>, bool) {
        if !self.has_path_overrides
            && let Some(cached) = self.curr_memo.get(currency_id)
            && memo_compatible(cached, ancestor_items, ancestor_sources)
        {
            return (
                cached.estimate.clone(),
                cached.used_items.clone(),
                cached.used_sources.clone(),
                false,
            );
        }
        let candidates = self.catalog.acquisition_index.sources_for_currency(
            currency_id,
            &self.req.profile,
            self.req.preview_locked,
        );
        ancestor_items.push(currency_id.to_string());
        let (_, est, used_items, used_sources, hit_ext) = self.pick_best_candidate(
            currency_id,
            true,
            &candidates,
            false,
            path_key,
            ancestor_items,
            ancestor_sources,
        );
        ancestor_items.pop();
        (est, used_items, used_sources, hit_ext)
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
    ) -> (String, UnitEstimate, Vec<String>, Vec<String>, bool) {
        let proper_anc_len = if ancestor_items.last().map(String::as_str) == Some(item_id) {
            ancestor_items.len() - 1
        } else {
            ancestor_items.len()
        };

        // Fast-path O(1) lookup from unconstrained all-depth memo (including from expand_dag_node!)
        if !is_root && !self.has_path_overrides {
            let memo_map = if is_currency {
                &self.curr_memo
            } else {
                &self.item_memo
            };
            if let Some(cached) = memo_map.get(item_id)
                && memo_compatible(cached, &ancestor_items[..proper_anc_len], ancestor_sources)
            {
                return (
                    cached.source_id.clone(),
                    cached.estimate.clone(),
                    cached.used_items.clone(),
                    cached.used_sources.clone(),
                    false,
                );
            }
        }

        let mut hit_external_cycle = false;

        // Priority 1: Respect `req.node_overrides` source pin if non-cyclic
        if let Some(ov_sid) = find_override(self.req, path_key.unwrap_or(item_id), item_id)
            .and_then(|o| o.source_id.as_deref())
            && let Some(cand) = candidates.iter().find(|c| c.source_id == ov_sid)
        {
            if !source_would_cycle(self.catalog, cand, ancestor_items, ancestor_sources) {
                let (est, used_items, used_sources, sub_hit_ext) = self.evaluate_candidate_unit(
                    item_id,
                    cand,
                    path_key,
                    ancestor_items,
                    ancestor_sources,
                    proper_anc_len,
                );
                let any_ext = hit_external_cycle || sub_hit_ext;
                if !is_root && !self.has_path_overrides && !any_ext {
                    let entry = MemoUnitResult {
                        source_id: cand.source_id.clone(),
                        estimate: est.clone(),
                        used_items: used_items.clone(),
                        used_sources: used_sources.clone(),
                    };
                    if is_currency {
                        self.curr_memo.insert(item_id.to_string(), entry);
                    } else {
                        self.item_memo.insert(item_id.to_string(), entry);
                    }
                }
                return (
                    cand.source_id.clone(),
                    est,
                    used_items,
                    used_sources,
                    any_ext,
                );
            } else if source_would_cycle(
                self.catalog,
                cand,
                &ancestor_items[..proper_anc_len],
                ancestor_sources,
            ) {
                hit_external_cycle = true;
            }
        }

        // Priority 2: Respect preferred_sources if non-cyclic
        if let Some(pref_id) = self.req.profile.preferred_sources.get(item_id)
            && let Some(cand) = candidates.iter().find(|c| &c.source_id == pref_id)
        {
            if !source_would_cycle(self.catalog, cand, ancestor_items, ancestor_sources) {
                let (est, used_items, used_sources, sub_hit_ext) = self.evaluate_candidate_unit(
                    item_id,
                    cand,
                    path_key,
                    ancestor_items,
                    ancestor_sources,
                    proper_anc_len,
                );
                let any_ext = hit_external_cycle || sub_hit_ext;
                if !is_root && !self.has_path_overrides && !any_ext {
                    let entry = MemoUnitResult {
                        source_id: cand.source_id.clone(),
                        estimate: est.clone(),
                        used_items: used_items.clone(),
                        used_sources: used_sources.clone(),
                    };
                    if is_currency {
                        self.curr_memo.insert(item_id.to_string(), entry);
                    } else {
                        self.item_memo.insert(item_id.to_string(), entry);
                    }
                }
                return (
                    cand.source_id.clone(),
                    est,
                    used_items,
                    used_sources,
                    any_ext,
                );
            } else if source_would_cycle(
                self.catalog,
                cand,
                &ancestor_items[..proper_anc_len],
                ancestor_sources,
            ) {
                hit_external_cycle = true;
            }
        }

        let mut repeatable: Vec<&CandidateSource> = Vec::new();
        for c in candidates {
            if !is_repeatable_source(self.catalog, c) {
                continue;
            }
            if source_would_cycle(self.catalog, c, ancestor_items, ancestor_sources) {
                if source_would_cycle(
                    self.catalog,
                    c,
                    &ancestor_items[..proper_anc_len],
                    ancestor_sources,
                ) {
                    hit_external_cycle = true;
                }
                continue;
            }
            repeatable.push(c);
        }

        if repeatable.is_empty() {
            let est = UnitEstimate {
                net_gp: -item_opportunity_value_gp(self.catalog, item_id),
                uses_bank_fallback: true,
                ..UnitEstimate::default()
            };
            let used_items = vec![item_id.to_string()];
            let used_sources = vec!["bank_stock".to_string()];
            if !is_root && !self.has_path_overrides && !hit_external_cycle {
                let entry = MemoUnitResult {
                    source_id: "bank_stock".to_string(),
                    estimate: est.clone(),
                    used_items: used_items.clone(),
                    used_sources: used_sources.clone(),
                };
                if is_currency {
                    self.curr_memo.insert(item_id.to_string(), entry);
                } else {
                    self.item_memo.insert(item_id.to_string(), entry);
                }
            }
            return (
                "bank_stock".to_string(),
                est,
                used_items,
                used_sources,
                hit_external_cycle,
            );
        }

        let mut best: Option<(MemoUnitResult, f64)> = None;
        for cand in repeatable {
            let (est, used_items, used_sources, sub_hit_ext) = self.evaluate_candidate_unit(
                item_id,
                cand,
                path_key,
                ancestor_items,
                ancestor_sources,
                proper_anc_len,
            );
            if sub_hit_ext {
                hit_external_cycle = true;
            }
            if !est.active_hours.is_finite()
                || !est.passive_hours.is_finite()
                || !est.net_gp.is_finite()
                || (!is_root
                    && (est.active_hours >= 1e8 || est.passive_hours >= 1e8 || est.net_gp <= -1e11))
            {
                continue;
            }
            let score = self.score_unit(item_id, &est, is_root);
            let replace = match &best {
                None => true,
                Some((best_entry, best_score)) => {
                    let cand_fallback = est.uses_bank_fallback;
                    let best_fallback = best_entry.estimate.uses_bank_fallback;
                    if cand_fallback != best_fallback {
                        !cand_fallback
                    } else {
                        score > *best_score + 1e-9
                            || ((score - *best_score).abs() <= 1e-9
                                && cand.source_id < best_entry.source_id)
                    }
                }
            };
            if replace {
                best = Some((
                    MemoUnitResult {
                        source_id: cand.source_id.clone(),
                        estimate: est,
                        used_items,
                        used_sources,
                    },
                    score,
                ));
            }
        }

        let (chosen_id, est, used_items, used_sources) = match best {
            Some((entry, _)) => (
                entry.source_id,
                entry.estimate,
                entry.used_items,
                entry.used_sources,
            ),
            None => (
                "bank_stock".to_string(),
                UnitEstimate {
                    uses_bank_fallback: true,
                    ..UnitEstimate::default()
                },
                vec![item_id.to_string()],
                vec!["bank_stock".to_string()],
            ),
        };
        if !is_root && !self.has_path_overrides && !hit_external_cycle {
            let entry = MemoUnitResult {
                source_id: chosen_id.clone(),
                estimate: est.clone(),
                used_items: used_items.clone(),
                used_sources: used_sources.clone(),
            };
            if is_currency {
                self.curr_memo.insert(item_id.to_string(), entry);
            } else {
                self.item_memo.insert(item_id.to_string(), entry);
            }
        }
        (chosen_id, est, used_items, used_sources, hit_external_cycle)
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
        let cache_ov_key = if self.req.node_overrides.contains_key(&node.node_path_key) {
            node.node_path_key.clone()
        } else if self.req.node_overrides.contains_key(&node.item_id) {
            node.item_id.clone()
        } else {
            String::new()
        };
        let cache_key = (node.item_id.clone(), node.source_id.clone(), cache_ov_key);
        let (mut est, item_deps, curr_deps) =
            if let Some(hit) = self.standalone_cache.get(&cache_key) {
                hit.clone()
            } else {
                let computed = estimate_source_unit_standalone(
                    self.catalog,
                    &self.req.profile,
                    &node.loadout,
                    &node.source_kind,
                    &node.item_id,
                    None,
                    self.target_skill_id.as_deref(),
                    &self.schedule,
                    self.cache,
                    node.override_cfg.as_ref(),
                    self.req.effective_displace_global_buffs(),
                    self.req.preview_locked,
                    node.fishing_priority_product_id.as_deref(),
                    node.artisan_reward_mode_id.as_deref(),
                );
                self.standalone_cache.insert(cache_key, computed.clone());
                computed
            };
        for (dep_id, qty) in item_deps {
            if qty <= 0.0 {
                continue;
            }
            if let Some(&child_idx) = node.child_for_item.get(&dep_id) {
                let dep_est = self.estimate_resolved_dag_unit(nodes, child_idx, visiting);
                est.active_hours += dep_est.active_hours * qty;
                est.passive_hours = est.passive_hours.max(dep_est.passive_hours * qty);
                est.net_gp += dep_est.net_gp * qty;
                est.target_xp += dep_est.target_xp * qty;
                est.total_xp += dep_est.total_xp * qty;
            }
        }
        for (cid, qty) in curr_deps {
            if qty <= 0.0 {
                continue;
            }
            if let Some(&child_idx) = node.child_for_item.get(&cid) {
                let dep_est = self.estimate_resolved_dag_unit(nodes, child_idx, visiting);
                est.active_hours += dep_est.active_hours * qty;
                est.passive_hours = est.passive_hours.max(dep_est.passive_hours * qty);
                est.net_gp += dep_est.net_gp * qty;
                est.target_xp += dep_est.target_xp * qty;
                est.total_xp += dep_est.total_xp * qty;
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

fn should_use_bank_first(
    req: &ChainRequest,
    is_root: bool,
    override_cfg: Option<&ChainNodeOverride>,
    source_kind: &SourceKind,
) -> bool {
    if matches!(source_kind, SourceKind::UseBankStock) {
        return true;
    }
    if let Some(ov) = override_cfg.and_then(|o| o.use_bank_first) {
        return ov;
    }
    if is_root {
        return false;
    }
    match req.mode {
        CalcMode::SteadyState => req.use_bank_for_submaterials,
        CalcMode::TargetQuantity(_) => !req.self_supply_quantity,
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
            let candidates = catalog.acquisition_index.sources_for_item(
                item_id,
                &req.profile,
                req.preview_locked,
            );
            let mut anc_items = vec![item_id.clone()];
            let mut anc_sources = Vec::new();
            let path_key = item_id.clone();
            let ov = find_override(req, &path_key, item_id);
            let (cand, reason, cycle_detected, cycle_note) = select_source_for_node(
                catalog,
                req,
                item_id,
                false,
                Some(path_key.as_str()),
                &candidates,
                ov,
                true,
                optimizer,
                &mut anc_items,
                &mut anc_sources,
            );
            Ok((
                item_id.clone(),
                false,
                cand,
                reason,
                cycle_detected,
                cycle_note,
            ))
        }
        ChainTarget::Currency { currency_id } => {
            if !catalog.currencies.contains_key(currency_id) {
                return Err(format!(
                    "currency `{currency_id}` not found in live catalog"
                ));
            }
            let candidates = catalog.acquisition_index.sources_for_currency(
                currency_id,
                &req.profile,
                req.preview_locked,
            );
            let mut anc_items = vec![currency_id.clone()];
            let mut anc_sources = Vec::new();
            let ov = find_override(req, currency_id, currency_id);
            let (cand, reason, cycle_detected, cycle_note) = select_source_for_node(
                catalog,
                req,
                currency_id,
                true,
                Some(currency_id.as_str()),
                &candidates,
                ov,
                true,
                optimizer,
                &mut anc_items,
                &mut anc_sources,
            );
            Ok((
                currency_id.clone(),
                true,
                cand,
                reason,
                cycle_detected,
                cycle_note,
            ))
        }
        ChainTarget::SkillAction(st) => {
            let (item_id, kind, source_id, label) = skill_target_to_root_source(catalog, st)?;
            let cand = CandidateSource {
                source_id,
                kind,
                label,
                skill_id: Some(st.skill_id().to_string()),
                expected_quantity_per_action: Some(1.0),
                status: RequirementStatus::Unlocked,
            };
            Ok((
                item_id,
                false,
                cand,
                SourceSelectionReason::TargetActivity,
                false,
                None,
            ))
        }
        ChainTarget::Passive(pt) => {
            let (item_id, kind, source_id, label) = passive_target_to_root_source(catalog, pt)?;
            let cand = CandidateSource {
                source_id,
                kind,
                label,
                skill_id: Some(pt.skill_id().to_string()),
                expected_quantity_per_action: Some(1.0),
                status: RequirementStatus::Unlocked,
            };
            Ok((
                item_id,
                false,
                cand,
                SourceSelectionReason::TargetActivity,
                false,
                None,
            ))
        }
        ChainTarget::Combat(ct) => {
            let (item_id, kind, source_id, label, skill_id) =
                combat_target_to_root_source(catalog, ct)?;
            let cand = CandidateSource {
                source_id,
                kind,
                label,
                skill_id: Some(skill_id),
                expected_quantity_per_action: Some(1.0),
                status: RequirementStatus::Unlocked,
            };
            Ok((
                item_id,
                false,
                cand,
                SourceSelectionReason::TargetActivity,
                false,
                None,
            ))
        }
    }
}

fn skill_target_to_root_source(
    catalog: &GameCatalog,
    st: &SkillActionTarget,
) -> Result<(String, SourceKind, String, String), String> {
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
            ))
        }
        SkillActionTarget::Artisan {
            skill_id,
            recipe_id,
            ..
        } => {
            let r = catalog
                .artisan_recipes
                .get(recipe_id)
                .ok_or_else(|| format!("unknown artisan recipe `{recipe_id}`"))?;
            let item_id = r
                .products
                .first()
                .map(|p| p.item_id.clone())
                .unwrap_or_else(|| recipe_id.clone());
            Ok((
                item_id,
                SourceKind::Recipe {
                    skill_id: skill_id.clone(),
                    recipe_id: recipe_id.clone(),
                },
                format!("recipe:{skill_id}:{recipe_id}"),
                r.display_name.clone(),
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
    ancestor_items: &mut Vec<String>,
    ancestor_sources: &mut Vec<String>,
) -> (CandidateSource, SourceSelectionReason, bool, Option<String>) {
    let mut cycle_detected = false;
    let mut cycle_note: Option<String> = None;

    // Priority (a): Explicit node override
    if let Some(ov_sid) = override_cfg.and_then(|o| o.source_id.as_deref())
        && let Some(cand) = candidates.iter().find(|c| c.source_id == ov_sid)
    {
        if !source_would_cycle(catalog, cand, ancestor_items, ancestor_sources) {
            return (
                cand.clone(),
                SourceSelectionReason::ExplicitOverride,
                false,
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
        && let Some(cand) = candidates.iter().find(|c| c.source_id == *pref_sid)
    {
        if !source_would_cycle(catalog, cand, ancestor_items, ancestor_sources) {
            return (
                cand.clone(),
                SourceSelectionReason::PreferredSource,
                false,
                None,
            );
        }
        cycle_detected = true;
        cycle_note = Some(format!(
            "Cycle detected on preferred source `{}` for `{item_id}`; fell back to non-cyclic source",
            cand.source_id
        ));
    }

    // Check if any repeatable source was cyclic (e.g. a pure cycle pair A <-> B with no override)
    if !cycle_detected {
        let had_cyclic_repeatable = candidates.iter().any(|c| {
            is_repeatable_source(catalog, c)
                && source_would_cycle(catalog, c, ancestor_items, ancestor_sources)
        });
        if had_cyclic_repeatable {
            // If ALL repeatable sources were cyclic (or no non-cyclic recipe exists), mark cycle_detected!
            let has_non_cyclic_recipe = candidates.iter().any(|c| {
                matches!(c.kind, SourceKind::Recipe { .. })
                    && !source_would_cycle(catalog, c, ancestor_items, ancestor_sources)
            });
            if !has_non_cyclic_recipe {
                cycle_detected = true;
                cycle_note = Some(format!(
                    "Cycle detected while expanding `{item_id}`; fell back to non-cyclic source"
                ));
            }
        }
    }

    // Priority (c): Bottom-up memoized optimization over unlocked non-cyclic sources
    let (best_sid, _, _, _, _) = optimizer.pick_best_candidate(
        item_id,
        is_currency,
        candidates,
        is_root,
        path_key,
        ancestor_items,
        ancestor_sources,
    );
    let chosen = candidates
        .iter()
        .find(|c| c.source_id == best_sid)
        .cloned()
        .unwrap_or_else(bank_stock_fallback);
    let reason = if cycle_detected {
        SourceSelectionReason::CycleFallback
    } else {
        SourceSelectionReason::AutoOptimized
    };
    (chosen, reason, cycle_detected, cycle_note)
}

/// Resolves the complete recursive supply-chain DAG, breaking cycles, marking shared finite stocks,
/// and pre-computing Farming/Ranching global buff displacements for active nodes.
pub(crate) fn resolve_dag_plan(
    catalog: &GameCatalog,
    req: &ChainRequest,
    cache: Option<&MicroBracketCache>,
) -> Result<ResolvedDagPlan, String> {
    let schedule = req.effective_afk_schedule();

    let mut inferred_target_skill = req.target_skill_id.clone();
    if inferred_target_skill.is_none() {
        inferred_target_skill = match &req.target {
            ChainTarget::Item { item_id } => catalog
                .acquisition_index
                .sources_for_item(item_id, &req.profile, req.preview_locked)
                .into_iter()
                .find(|c| is_repeatable_source(catalog, c))
                .and_then(|c| c.skill_id),
            ChainTarget::SkillAction(st) => Some(st.skill_id().to_string()),
            ChainTarget::Passive(pt) => Some(pt.skill_id().to_string()),
            ChainTarget::Combat(CombatTarget::SlayerMaster(_)) => {
                Some("MelvorBase:Slayer".to_string())
            }
            ChainTarget::Combat(_) => Some("MelvorBase:Combat".to_string()),
            _ => None,
        };
    }

    // Dinkelbach exact fractional programming: solve for the globally optimal marginal rate
    // `lambda = (output_gp + net_gp) / total_time` (and `target_xp / total_time`) iteratively
    // starting from `0.0` so overpriced shop options can never beat profitable farming, while
    // genuinely cheap time-saving shop options do win when they raise true net GP/hr.
    let has_path_overrides = req.node_overrides.keys().any(|k| k.contains('/'));
    let mut optimizer = DagOptimizer {
        catalog,
        req,
        schedule: schedule.clone(),
        cache,
        target_skill_id: inferred_target_skill.clone(),
        has_path_overrides,
        item_memo: HashMap::new(),
        curr_memo: HashMap::new(),
        standalone_cache: HashMap::new(),
        ref_gp_per_hr: 0.0,
        ref_xp_per_hr: 0.0,
    };

    let mut memo_dirty = false;
    for _dinkelbach_iter in 0..3 {
        if memo_dirty {
            optimizer.clear_memo();
            memo_dirty = false;
        }
        let Ok((r_item, r_is_curr, r_cand, _, _, _)) =
            infer_root_source_and_item(catalog, req, &mut optimizer)
        else {
            break;
        };
        let mut anc_i = vec![r_item.clone()];
        let mut anc_s = Vec::new();
        let (unit, _, _, _) = optimizer.evaluate_candidate_unit(
            &r_item,
            &r_cand,
            Some(r_item.as_str()),
            &mut anc_i,
            &mut anc_s,
            0,
        );
        let t = denominator_hours(unit.active_hours, unit.passive_hours, req.denominator);
        if t <= 1e-6 {
            break;
        }
        let sell = if r_is_curr {
            if is_gp_currency(&r_item) { 1.0 } else { 0.0 }
        } else {
            item_sell_price_gp(catalog, &r_item)
        };
        let new_gp_rate = ((sell + unit.net_gp) / t).max(0.0);
        let new_xp_rate = (if unit.target_xp > 0.0 {
            unit.target_xp / t
        } else {
            unit.total_xp / t
        })
        .max(0.0);
        if (new_gp_rate - optimizer.ref_gp_per_hr).abs() <= 1e-3
            && (new_xp_rate - optimizer.ref_xp_per_hr).abs() <= 1e-3
        {
            break;
        }
        optimizer.ref_gp_per_hr = new_gp_rate;
        optimizer.ref_xp_per_hr = new_xp_rate;
        memo_dirty = true;
    }
    if memo_dirty {
        optimizer.clear_memo();
    }

    let (root_item_id, root_is_currency, root_cand, root_reason, root_cycle, root_cycle_note) =
        infer_root_source_and_item(catalog, req, &mut optimizer)?;

    let target_skill_id = req
        .target_skill_id
        .clone()
        .or_else(|| root_cand.skill_id.clone())
        .or(inferred_target_skill);
    if optimizer.target_skill_id != target_skill_id {
        optimizer.target_skill_id = target_skill_id.clone();
        optimizer.clear_memo();
        optimizer.standalone_cache.clear();
    }

    let mut nodes: Vec<ResolvedDagNode> = Vec::new();
    let mut anc_items: Vec<String> = Vec::new();
    let mut anc_sources: Vec<String> = Vec::new();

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
        &mut anc_items,
        &mut anc_sources,
    );

    // Identify shared finite stocks across >= 2 distinct DAG nodes
    let mut item_touchers: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for node in &nodes {
        let mut touched =
            collect_finite_deplete_consumables(catalog, &node.loadout, &node.source_kind);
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

    // Pre-compute passive slot displacements across all passive nodes in the DAG
    let mut passive_demands = Vec::new();
    for node in &nodes {
        if let Some(pt) = source_kind_to_passive_target(&node.source_kind, Some(&node.item_id)) {
            let mut d = PassiveDemand {
                demand_id: node.node_path_key.clone(),
                target: pt,
                target_quantity: 10,
                ..PassiveDemand::farming("", 10)
            };
            if let Some(ov) = &node.override_cfg {
                d.slot_override = ov.passive_slots;
                d.compost_override = ov.compost_override.clone();
                d.water_override = ov.water_override;
                d.automated_override = ov.automated_override;
            }
            d.loadout_override = Some(node.loadout.clone());
            passive_demands.push(d);
        }
    }

    let mut active_working_profile = req.profile.clone();
    // Always clear global displacement flags on `active_working_profile` so `aggregate_stats`
    // honors `req.displace_global_buffs` (even when `Some(false)` overrides `profile = true`)
    // and only suppresses the specifically displaced plots/lands below!
    active_working_profile.farming.displace_global_buffs = false;
    active_working_profile.ranching.displace_global_buffs = false;

    let mut displaced_farming_plots = BTreeSet::new();
    let mut displaced_ranching_lands = BTreeSet::new();

    if !passive_demands.is_empty() {
        let displace = req.effective_displace_global_buffs();
        let plan =
            partition_passive_slots(catalog, &req.profile, &passive_demands, &schedule, displace);
        displaced_farming_plots = plan.displaced_farming_plots;
        displaced_ranching_lands = plan.displaced_ranching_lands;
        if displace {
            // Non-destructively clear ONLY global buff fields (`recipe_id`/`providing_bonuses`
            // on Farming plots, `animals` on Ranching enclosures) so plot automation flags and
            // constructed enclosures/upgrades remain 100% intact!
            for pid in &displaced_farming_plots {
                if let Some(assign) = active_working_profile.farming.plot_assignments.get_mut(pid) {
                    assign.recipe_id = None;
                    assign.providing_bonuses = false;
                }
            }
            for lid in &displaced_ranching_lands {
                if let Some(enc) = active_working_profile.ranching.enclosures.get_mut(lid) {
                    enc.animals.clear();
                }
            }
        }
    }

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
    let steady_h = req
        .steady_state_hours
        .max(0.05)
        .max(lifecycle_h.unwrap_or(0.0));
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

    let any_cycle_detected = nodes.iter().any(|n| n.cycle_detected);

    Ok(ResolvedDagPlan {
        nodes,
        root_idx,
        target_skill_id,
        any_cycle_detected,
        active_working_profile,
        displaced_farming_plots,
        displaced_ranching_lands,
        est_unit_active_hours: root_unit.active_hours,
        est_unit_passive_hours: root_unit.passive_hours,
        est_steady_root_qty,
    })
}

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
    preselected: Option<(CandidateSource, SourceSelectionReason, bool, Option<String>)>,
    ancestor_items: &mut Vec<String>,
    ancestor_sources: &mut Vec<String>,
) -> usize {
    let segment = if is_self_sustain_consumable {
        format!("consumable:{item_id}")
    } else {
        item_id.clone()
    };
    path.push(segment);
    let path_key = node_path_key(&path);
    let ov = find_override(req, &path_key, &item_id).cloned();
    let is_root = parent_idx.is_none();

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
                catalog.acquisition_index.sources_for_currency(
                    &item_id,
                    &req.profile,
                    req.preview_locked,
                )
            } else {
                catalog.acquisition_index.sources_for_item(
                    &item_id,
                    &req.profile,
                    req.preview_locked,
                )
            };
            let non_cyclic = candidates
                .iter()
                .find(|c| {
                    is_repeatable_source(catalog, c)
                        && !matches!(c.kind, SourceKind::Recipe { .. })
                        && !source_would_cycle(catalog, c, ancestor_items, ancestor_sources)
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
        let candidates = if is_currency {
            catalog.acquisition_index.sources_for_currency(
                &item_id,
                &req.profile,
                req.preview_locked,
            )
        } else {
            catalog
                .acquisition_index
                .sources_for_item(&item_id, &req.profile, req.preview_locked)
        };
        ancestor_items.push(item_id.clone());
        let sel = select_source_for_node(
            catalog,
            req,
            &item_id,
            is_currency,
            Some(path_key.as_str()),
            &candidates,
            ov.as_ref(),
            is_root,
            optimizer,
            ancestor_items,
            ancestor_sources,
        );
        ancestor_items.pop();
        sel
    };

    let allow_auto_hunting = !is_root
        || !matches!(
            req.target,
            ChainTarget::SkillAction(SkillActionTarget::Hunting { .. })
        );
    let loadout = effective_loadout_for_source(
        catalog,
        &req.profile,
        &cand.kind,
        cand.skill_id.as_deref(),
        ov.as_ref(),
        allow_auto_hunting,
        req.use_bank_for_submaterials,
        req.preview_locked,
    );
    let use_bank_first = should_use_bank_first(req, is_root, ov.as_ref(), &cand.kind);
    let (ss_items, ss_currencies) = collect_self_sustain_consumables(catalog, &loadout, &cand.kind);
    let mut self_sustain_set: BTreeSet<String> = ss_items.iter().cloned().collect();
    self_sustain_set.extend(ss_currencies.iter().cloned());

    let potential_byproducts = source_potential_byproducts(catalog, &cand.kind, &item_id);
    let is_leaf_farm_node = is_leaf_farm_source(&cand.kind);
    let can_produce_target = is_currency
        || source_can_produce_item(catalog, &req.profile, &loadout, &cand.kind, &item_id);
    let fishing_priority_product_id = if is_root {
        match &req.target {
            ChainTarget::SkillAction(SkillActionTarget::Fishing {
                priority_product_id,
                ..
            }) => priority_product_id.clone(),
            ChainTarget::Item { item_id: tid }
                if matches!(
                    &cand.kind,
                    SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Fishing"
                ) =>
            {
                Some(tid.clone())
            }
            _ => None,
        }
    } else if matches!(
        &cand.kind,
        SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Fishing"
    ) {
        Some(item_id.clone())
    } else {
        None
    };
    let artisan_reward_mode_id = if is_root {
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
        source_kind: cand.kind.clone(),
        source_label: cand.label.clone(),
        skill_id: cand.skill_id.clone(),
        selection_reason: reason,
        cycle_detected,
        cycle_note,
        requirement_status: cand.status.clone(),
        loadout,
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

    // 1. Expand direct item & non-GP currency ingredients
    let costs = source_direct_costs(catalog, &cand.kind);
    let blacklisted_ranch_treats: BTreeSet<&str> = match &cand.kind {
        SourceKind::Passive {
            skill_id,
            recipe_id,
        } if skill_id == "MelvorBase:Ranching" => catalog
            .ranching_animals
            .get(recipe_id)
            .map(|a| {
                a.treats
                    .iter()
                    .map(|t| t.item_id.as_str())
                    .filter(|tid| {
                        req.profile.ranching.blacklisted_treats.contains(*tid)
                            && !a.eats.iter().any(|e| e.item_id == *tid)
                            && !a.purchase_costs.items.iter().any(|p| p.item_id == *tid)
                    })
                    .collect()
            })
            .unwrap_or_default(),
        _ => BTreeSet::new(),
    };
    let mut seen_ing_items = BTreeSet::new();
    for ing in &costs.items {
        if ing.quantity <= 0
            || blacklisted_ranch_treats.contains(ing.item_id.as_str())
            || !seen_ing_items.insert(ing.item_id.clone())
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
            ing.item_id.clone(),
            false,
            false,
            None,
            ancestor_items,
            ancestor_sources,
        );
        nodes[idx].children.push(child_idx);
        nodes[idx]
            .child_for_item
            .insert(ing.item_id.clone(), child_idx);
    }

    let mut seen_ing_curr = BTreeSet::new();
    for curr in &costs.currencies {
        if curr.quantity <= 0
            || is_gp_currency(&curr.currency_id)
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
            ancestor_items,
            ancestor_sources,
        );
        nodes[idx].children.push(child_idx);
        nodes[idx]
            .child_for_item
            .insert(curr.currency_id.clone(), child_idx);
    }

    // 2. Expand SelfSustain consumable child nodes (cycle-checked against ancestor_items!)
    for cons_item in ss_items {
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
            ancestor_items,
            ancestor_sources,
        );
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
pub(crate) struct NodeTrialSample {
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
    pub direct_gp_cost: f64,
    pub banked_gp_cost: f64,
    pub non_self_farmed_consumable_gp_cost: f64,
    pub direct_gp_gained: f64,
    pub byproducts_produced: BTreeMap<String, f64>,
    pub consumables_consumed: BTreeMap<String, f64>,
    pub consumable_depleted: BTreeSet<String>,
    pub auto_eat_triggers: f64,
    pub food_consumed: f64,
    pub died: bool,
    pub lethal_oneshot_warning: bool,
    pub stat_breakdown: Option<AggregatedStats>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ChainTrialSample {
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
}

/// Shared mutable finite-stock ledger for one trial (upstream-first topological draw, zero double-spend).
struct TrialStockLedger {
    /// Unified finite item balance (merges `consumable_quantities` overriding `bank_quantities` cleanly).
    stocks: BTreeMap<String, u64>,
    currencies: BTreeMap<String, i64>,
    /// Incidental byproducts pooled across the DAG for cross-branch crediting before surplus GP valuation.
    byproduct_pool: BTreeMap<String, u64>,
    side_drops_credited: BTreeMap<String, u64>,
}

impl TrialStockLedger {
    fn from_profile(profile: &PlayerProfile) -> Self {
        let mut stocks = profile.owned_pool.bank_quantities.clone();
        for (k, &v) in &profile.owned_pool.consumable_quantities {
            stocks.insert(k.clone(), v);
        }
        Self {
            stocks,
            currencies: profile.owned_pool.currencies.clone(),
            byproduct_pool: BTreeMap::new(),
            side_drops_credited: BTreeMap::new(),
        }
    }

    fn available_item(&self, item_id: &str) -> u64 {
        self.stocks.get(item_id).copied().unwrap_or(0)
    }

    fn draw_item(&mut self, item_id: &str, amount: u64) -> u64 {
        let cur = self.stocks.get(item_id).copied().unwrap_or(0);
        let drawn = cur.min(amount);
        if drawn > 0 {
            let rem = cur - drawn;
            if rem == 0 {
                self.stocks.remove(item_id);
            } else {
                self.stocks.insert(item_id.to_string(), rem);
            }
        }
        drawn
    }

    fn available_currency(&self, currency_id: &str) -> u64 {
        self.currencies
            .get(currency_id)
            .copied()
            .unwrap_or(0)
            .max(0) as u64
    }

    fn draw_currency(&mut self, currency_id: &str, amount: u64) -> u64 {
        let cur = self.available_currency(currency_id);
        let drawn = cur.min(amount);
        if drawn > 0 {
            let rem = cur - drawn;
            if rem == 0 {
                self.currencies.remove(currency_id);
            } else {
                self.currencies.insert(currency_id.to_string(), rem as i64);
            }
        }
        drawn
    }

    fn credit_from_byproducts(&mut self, item_id: &str, demand: u64) -> u64 {
        let avail = self.byproduct_pool.get(item_id).copied().unwrap_or(0);
        let used = avail.min(demand);
        if used > 0 {
            let rem = avail - used;
            if rem == 0 {
                self.byproduct_pool.remove(item_id);
            } else {
                self.byproduct_pool.insert(item_id.to_string(), rem);
            }
            *self
                .side_drops_credited
                .entry(item_id.to_string())
                .or_insert(0) += used;
        }
        used
    }

    fn deposit_byproduct(&mut self, item_id: &str, qty: u64) {
        if qty > 0 {
            *self.byproduct_pool.entry(item_id.to_string()).or_insert(0) += qty;
        }
    }

    /// Produces a trial profile snapshot reflecting current remaining ledger stock so underlying
    /// skill/combat simulators consume strictly from what upstream branches left behind.
    fn apply_to_profile(&self, base: &PlayerProfile) -> PlayerProfile {
        let mut p = base.clone();
        p.owned_pool.bank_quantities = self.stocks.clone();
        p.owned_pool.consumable_quantities = self.stocks.clone();
        p.owned_pool.currencies = self.currencies.clone();
        p
    }
}

/// Converts a node's loadout so `SelfSustain` consumables behave as `Infinite` during the parent
/// node's simulation (their replenishment time & cost come from their attached child DAG node),
/// while honoring any explicit user `quantity_override` on `Deplete` slots (only defaulting from
/// ledger `avail` when `quantity_override.is_none()`).
fn prepare_sim_loadout(node: &ResolvedDagNode, ledger: &TrialStockLedger) -> SkillLoadout {
    let mut lo = node.loadout.clone();
    let patch = |slot: &mut Option<ConsumableSlotConfig>| {
        if let Some(cfg) = slot.as_mut() {
            if cfg.depletion_mode == DepletionMode::SelfSustain {
                cfg.depletion_mode = DepletionMode::Infinite;
                cfg.quantity_override = None;
            } else if cfg.depletion_mode == DepletionMode::Deplete
                && cfg.quantity_override.is_none()
            {
                cfg.quantity_override = Some(ledger.available_item(&cfg.item_id));
            }
        }
    };
    patch(&mut lo.food);
    patch(&mut lo.potion);
    patch(&mut lo.bait);
    patch(&mut lo.trap);
    patch(&mut lo.ammo);
    for cfg in lo.extra_consumables.values_mut() {
        if cfg.depletion_mode == DepletionMode::SelfSustain {
            cfg.depletion_mode = DepletionMode::Infinite;
            cfg.quantity_override = None;
        } else if cfg.depletion_mode == DepletionMode::Deplete && cfg.quantity_override.is_none() {
            cfg.quantity_override = Some(ledger.available_item(&cfg.item_id));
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
        if slot.item_id == item_id && slot.quantity_override.is_some() {
            return slot.quantity_override;
        }
    }
    loadout
        .extra_consumables
        .values()
        .find(|c| c.item_id == item_id && c.quantity_override.is_some())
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
        collect_subtree_byproducts(plan, c_idx, &mut byp[pos]);
        collect_subtree_items(plan, c_idx, &mut dem[pos]);
    }
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); k];
    let mut indeg = vec![0usize; k];
    for i in 0..k {
        for j in 0..k {
            if i == j {
                continue;
            }
            if byp[i].iter().any(|b| dem[j].contains(b)) {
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

fn roll_weighted_drop<'a>(
    table: &'a [WeightedItemDrop],
    rng: &mut Xoshiro256PlusPlus,
) -> Option<&'a WeightedItemDrop> {
    let total_w: f64 = table.iter().map(|d| d.weight.max(0.0)).sum();
    if total_w <= 0.0 {
        return None;
    }
    let u = ((rng.next_u64() >> 11) as f64) * f64::from_bits(0x3CA0_0000_0000_0000) * total_w;
    let mut acc = 0.0;
    for row in table {
        acc += row.weight.max(0.0);
        if u <= acc {
            return Some(row);
        }
    }
    table.last()
}

fn roll_inclusive_range(min_q: i64, max_q: i64, rng: &mut Xoshiro256PlusPlus) -> u64 {
    let lo = min_q.max(0) as u64;
    let hi = max_q.max(min_q).max(0) as u64;
    if hi <= lo {
        return lo;
    }
    let span = hi - lo + 1;
    lo + (rng.next_u64() % span)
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

/// Top-level trial dispatcher handling all 7 `CalcMode` variants cleanly.
pub(crate) fn simulate_chain_trial(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    cache: Option<&MicroBracketCache>,
    trial_seed: u64,
    capture_stats: bool,
) -> ChainTrialSample {
    match &req.mode {
        CalcMode::SteadyState => {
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
                    req.steady_state_hours.max(0.05),
                    cache,
                    trial_seed,
                    capture_stats,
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
                )
            }
        }
        CalcMode::TargetQuantity(qty) => {
            run_target_qty_trial(catalog, req, plan, *qty, cache, trial_seed, capture_stats)
        }
        CalcMode::TargetLevel {
            skill_id,
            target_level,
        } => {
            let raw_sid = skill_id
                .as_deref()
                .or(plan.target_skill_id.as_deref())
                .unwrap_or("MelvorBase:Smithing");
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
            let xp_needed = (standard_xp_for_level(*target_level) - cur_xp).max(0.0);
            run_target_xp_trial(
                catalog,
                req,
                plan,
                &resolved_sid,
                xp_needed,
                cache,
                trial_seed,
                capture_stats,
            )
        }
        CalcMode::TargetXp { skill_id, xp_gain } => {
            let sid = skill_id
                .as_deref()
                .or(plan.target_skill_id.as_deref())
                .unwrap_or("MelvorBase:Smithing");
            run_target_xp_trial(
                catalog,
                req,
                plan,
                sid,
                xp_gain.max(0.0),
                cache,
                trial_seed,
                capture_stats,
            )
        }
        CalcMode::TargetDuration(hours) => run_target_duration_trial(
            catalog,
            req,
            plan,
            hours.max(0.0),
            cache,
            trial_seed,
            capture_stats,
        ),
        CalcMode::MaxFromStock => {
            run_max_from_stock_trial(catalog, req, plan, cache, trial_seed, capture_stats)
        }
        CalcMode::AfkSchedule => {
            let cycle_h = req.effective_afk_schedule().cycle_hours();
            let h = if cycle_h > 0.0 { cycle_h } else { 24.0 };
            run_target_duration_trial(catalog, req, plan, h, cache, trial_seed, capture_stats)
        }
    }
}

fn run_fixed_duration_leaf_trial(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    hours: f64,
    cache: Option<&MicroBracketCache>,
    trial_seed: u64,
    capture_stats: bool,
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
    );

    finalize_trial_sample(catalog, req, plan, samples, &ledger, 0.0, passive_makespan)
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
) {
    let node = &plan.nodes[node_idx];
    let sim_loadout = prepare_sim_loadout(node, ledger);
    let trial_profile = ledger.apply_to_profile(&plan.active_working_profile);

    if let Some(st) = source_kind_to_skill_target(
        catalog,
        &node.source_kind,
        node.fishing_priority_product_id.as_deref(),
        node.artisan_reward_mode_id.as_deref(),
    ) {
        let cfg = SkillSimConfig {
            stop_condition: StopCondition::DurationHours(hours),
            progression_mode: prog,
            max_duration_hours: hours.max(1.0) + 1.0,
            enforce_ingredient_stock: false,
            stop_on_death: true,
            time_weather: req.time_weather.clone(),
            ignore_unlock_requirements: req.preview_locked,
            ..SkillSimConfig::default()
        };
        let res = simulate_skill_trial(catalog, &trial_profile, &sim_loadout, &st, &cfg, rng);
        record_skill_outcome(
            catalog,
            node,
            &res,
            ledger,
            &mut samples[node_idx],
            capture_stats,
        );
    } else if let Some(pt) = source_kind_to_passive_target(&node.source_kind, Some(&node.item_id)) {
        let passive_profile = ledger.apply_to_profile(&req.profile);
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
        demand.loadout_override = Some(sim_loadout);
        let schedule = req.effective_afk_schedule();
        let pplan = partition_passive_slots(
            catalog,
            &passive_profile,
            &[demand],
            &schedule,
            req.effective_displace_global_buffs(),
        );
        let res = simulate_passive_trial(catalog, &passive_profile, &pplan, rng);
        *passive_makespan = passive_makespan.max(res.passive_wall_hours);
        let slots_len = pplan
            .allocations
            .first()
            .map_or(0, |a| a.assigned_slots.len());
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
        );
    } else if let Some(ct) =
        source_kind_to_combat_target(catalog, &trial_profile, &node.source_kind)
    {
        let cfg = CombatSimConfig {
            progression_mode: prog,
            stop_on_death: true,
            max_duration_hours: hours.max(1.0) + 1.0,
            time_weather: req.time_weather.clone(),
            ignore_unlock_requirements: req.preview_locked,
            ..CombatSimConfig::default()
        };
        let res = simulate_combat_trial_with_config(
            catalog,
            &trial_profile,
            &sim_loadout,
            &ct,
            CombatStopCondition::DurationHours(hours),
            cache,
            &cfg,
            rng,
        );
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

fn run_target_qty_trial(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    root_qty: u64,
    cache: Option<&MicroBracketCache>,
    trial_seed: u64,
    capture_stats: bool,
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
    );

    // Resolve all accumulated passive demands concurrently in ONE unified slot partition!
    let passive_makespan = resolve_pending_passive_nodes(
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
    );

    // Estimate root direct input opportunity value (for step_only_gp_per_hr), including both
    // direct item ingredients AND root `SelfSustain` consumables.
    let root = &plan.nodes[plan.root_idx];
    let mut root_inputs_val = 0.0;
    for (item_id, &child_idx) in &root.child_for_item {
        let q = samples[child_idx].qty_demanded;
        if !plan.nodes[child_idx].is_currency {
            root_inputs_val += q * item_opportunity_value_gp(catalog, item_id);
        }
    }
    for (cid, &child_idx) in &root.child_for_consumable {
        if !plan.nodes[child_idx].is_currency {
            let q = samples[plan.root_idx]
                .consumables_consumed
                .get(cid)
                .copied()
                .unwrap_or(samples[child_idx].qty_demanded);
            root_inputs_val += q * item_opportunity_value_gp(catalog, cid);
        }
    }

    finalize_trial_sample(
        catalog,
        req,
        plan,
        samples,
        &ledger,
        root_inputs_val,
        passive_makespan,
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
) {
    let node = &plan.nodes[node_idx];
    samples[node_idx].qty_demanded += demanded as f64;
    if demanded == 0 {
        return;
    }

    let mut remaining = demanded;

    // 1. Side-drop credit FIRST (for non-root item nodes)
    if node.parent_idx.is_some() && !node.is_currency {
        let credited = ledger.credit_from_byproducts(&node.item_id, remaining);
        if credited > 0 {
            samples[node_idx].qty_from_side_drops += credited as f64;
            samples[node_idx].qty_produced += credited as f64;
            remaining -= credited;
        }
    }
    if remaining == 0 {
        return;
    }

    // 2. UseBankStock or Hybrid Bank-First draw SECOND (supports both items & non-GP currencies!)
    if matches!(node.source_kind, SourceKind::UseBankStock) {
        // Explicit UseBankStock: 0 farming time, full remaining qty deducted as banked opportunity cost
        if node.is_currency {
            let _ = ledger.draw_currency(&node.item_id, remaining);
        } else {
            let _ = ledger.draw_item(&node.item_id, remaining);
        }
        samples[node_idx].qty_from_bank += remaining as f64;
        samples[node_idx].qty_produced += remaining as f64;
        if !node.is_currency {
            samples[node_idx].banked_gp_cost +=
                remaining as f64 * item_opportunity_value_gp(catalog, &node.item_id);
        }
        return;
    }

    if node.use_bank_first {
        if node.is_currency && !is_gp_currency(&node.item_id) {
            let drawn = ledger.draw_currency(&node.item_id, remaining);
            if drawn > 0 {
                samples[node_idx].qty_from_bank += drawn as f64;
                samples[node_idx].qty_produced += drawn as f64;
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
    if remaining == 0 {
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
        let ordered = order_children_for_side_drops(plan, &node.children);
        for child_idx in ordered {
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
                );
            }
        }
    }

    // 5. Execute this node's production source for `remaining` units!
    let mut item_child_demands: BTreeMap<String, u64> = BTreeMap::new();
    let mut cons_child_demands: BTreeMap<String, u64> = BTreeMap::new();
    samples[node_idx].qty_farmed += remaining as f64;

    match &node.source_kind {
        SourceKind::ShopPurchase { purchase_id } => {
            if let Some(sp) = catalog.shop_purchases.get(purchase_id) {
                let per_buy = sp
                    .provides
                    .items
                    .iter()
                    .filter(|i| i.item_id == node.item_id)
                    .map(|i| i.quantity.max(1) as u64)
                    .chain(
                        sp.provides
                            .currencies
                            .iter()
                            .filter(|c| c.currency_id == node.item_id)
                            .map(|c| c.quantity.max(1) as u64),
                    )
                    .sum::<u64>()
                    .max(1);
                let buys = remaining.div_ceil(per_buy);
                let total_produced = buys.saturating_mul(per_buy);
                samples[node_idx].actions_completed += buys as f64;
                samples[node_idx].qty_produced += total_produced as f64;
                if node.parent_idx.is_some() && !node.is_currency && total_produced > remaining {
                    ledger.deposit_byproduct(&node.item_id, total_produced - remaining);
                }
                for sec in &sp.provides.items {
                    if sec.item_id != node.item_id && sec.quantity > 0 {
                        let sec_q = buys.saturating_mul(sec.quantity as u64);
                        ledger.deposit_byproduct(&sec.item_id, sec_q);
                        *samples[node_idx]
                            .byproducts_produced
                            .entry(sec.item_id.clone())
                            .or_insert(0.0) += sec_q as f64;
                    }
                }
                for c in &sp.costs.currencies {
                    let tot = buys.saturating_mul(c.quantity.max(0) as u64);
                    if is_gp_currency(&c.currency_id) {
                        samples[node_idx].direct_gp_cost += tot as f64;
                    } else {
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
                    ledger.deposit_byproduct(&node.item_id, total_produced - remaining);
                }
                for c in &up.costs.currencies {
                    let tot = ops.saturating_mul(c.quantity.max(0) as u64);
                    if is_gp_currency(&c.currency_id) {
                        samples[node_idx].direct_gp_cost += tot as f64;
                    } else {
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
                let mut got = 0u64;
                let mut opened = 0u64;
                let safety_cap = remaining.saturating_mul(500).max(5_000);
                while got < remaining && opened < safety_cap {
                    opened += 1;
                    for a in &op.always_drops {
                        let q = a.quantity.max(0) as u64;
                        if a.item_id == node.item_id {
                            got += q;
                        } else {
                            ledger.deposit_byproduct(&a.item_id, q);
                            *samples[node_idx]
                                .byproducts_produced
                                .entry(a.item_id.clone())
                                .or_insert(0.0) += q as f64;
                        }
                    }
                    if let Some(row) = roll_weighted_drop(&op.drop_table, rng) {
                        let q = roll_inclusive_range(row.min_quantity, row.max_quantity, rng);
                        if row.item_id == node.item_id {
                            got += q;
                        } else {
                            ledger.deposit_byproduct(&row.item_id, q);
                            *samples[node_idx]
                                .byproducts_produced
                                .entry(row.item_id.clone())
                                .or_insert(0.0) += q as f64;
                        }
                    }
                }
                samples[node_idx].actions_completed += opened as f64;
                samples[node_idx].qty_produced += got as f64;
                if got > remaining {
                    ledger.deposit_byproduct(&node.item_id, got - remaining);
                }
                *item_child_demands
                    .entry(container_item_id.clone())
                    .or_insert(0) += opened;
            }
        }
        SourceKind::BuryItem { item_id: bone_id } => {
            let trial_profile = ledger.apply_to_profile(&plan.active_working_profile);
            let gain = bury_reward_per_item(catalog, &trial_profile, bone_id).max(1);
            let bones = remaining.div_ceil(gain);
            samples[node_idx].actions_completed += bones as f64;
            samples[node_idx].qty_produced += (bones * gain) as f64;
            *item_child_demands.entry(bone_id.clone()).or_insert(0) += bones;
        }
        SourceKind::QuestReward { .. } | SourceKind::MasteryGuildReward { .. } => {
            samples[node_idx].qty_produced += remaining as f64;
        }
        _ => {
            let sim_loadout = prepare_sim_loadout(node, ledger);
            let trial_profile = ledger.apply_to_profile(&plan.active_working_profile);
            let max_sim_duration_hours = match req.mode {
                CalcMode::TargetQuantity(_)
                | CalcMode::TargetLevel { .. }
                | CalcMode::TargetXp { .. } => 10_000.0,
                _ => 1_000.0,
            };

            if let Some(st) = source_kind_to_skill_target(
                catalog,
                &node.source_kind,
                node.fishing_priority_product_id.as_deref(),
                node.artisan_reward_mode_id.as_deref(),
            ) {
                let is_activity_root = (!node.is_currency
                    && !catalog.items.contains_key(&node.item_id))
                    || node.artisan_reward_mode_id.is_some();
                let record_skill_batch =
                    |res: &crate::skills::SkillTrialOutcome,
                     batch_remaining: u64,
                     cap_stats: bool,
                     ledger: &mut TrialStockLedger,
                     sample: &mut NodeTrialSample,
                     item_child_demands: &mut BTreeMap<String, u64>,
                     cons_child_demands: &mut BTreeMap<String, u64>| {
                        record_skill_outcome(catalog, node, res, ledger, sample, cap_stats);
                        let produced = res.total_produced(&node.item_id);
                        if node.parent_idx.is_some()
                            && !node.is_currency
                            && produced > batch_remaining
                        {
                            ledger.deposit_byproduct(&node.item_id, produced - batch_remaining);
                        }
                        for (iid, &q) in &res.ingredients_consumed {
                            *item_child_demands.entry(iid.clone()).or_insert(0) += q;
                        }
                        for (cid, &q) in &res.currency_spent {
                            if !is_gp_currency(cid) {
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
                        let batch_loadout = prepare_sim_loadout(node, ledger);
                        let batch_profile = ledger.apply_to_profile(&plan.active_working_profile);
                        let cfg = SkillSimConfig {
                            stop_condition: StopCondition::Actions(batch_actions),
                            progression_mode: prog,
                            max_duration_hours: remaining_hours,
                            enforce_ingredient_stock: false,
                            stop_on_death: true,
                            time_weather: req.time_weather.clone(),
                            ignore_unlock_requirements: req.preview_locked,
                            ..SkillSimConfig::default()
                        };
                        let res = simulate_skill_trial(
                            catalog,
                            &batch_profile,
                            &batch_loadout,
                            &st,
                            &cfg,
                            rng,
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
                    let stop = if is_activity_root {
                        StopCondition::Actions(remaining)
                    } else {
                        StopCondition::TargetItemQty {
                            item_id: node.item_id.clone(),
                            quantity: remaining,
                        }
                    };
                    let cfg = SkillSimConfig {
                        stop_condition: stop,
                        progression_mode: prog,
                        max_duration_hours: max_sim_duration_hours,
                        enforce_ingredient_stock: false,
                        stop_on_death: true,
                        time_weather: req.time_weather.clone(),
                        ignore_unlock_requirements: req.preview_locked,
                        ..SkillSimConfig::default()
                    };
                    let res =
                        simulate_skill_trial(catalog, &trial_profile, &sim_loadout, &st, &cfg, rng);
                    record_skill_batch(
                        &res,
                        remaining,
                        capture_stats,
                        ledger,
                        &mut samples[node_idx],
                        &mut item_child_demands,
                        &mut cons_child_demands,
                    );
                }
            } else if let Some(ct) =
                source_kind_to_combat_target(catalog, &trial_profile, &node.source_kind)
            {
                let cfg = CombatSimConfig {
                    progression_mode: prog,
                    stop_on_death: true,
                    max_duration_hours: max_sim_duration_hours,
                    time_weather: req.time_weather.clone(),
                    ignore_unlock_requirements: req.preview_locked,
                    ..CombatSimConfig::default()
                };
                if let CombatTarget::SlayerMaster(mid) = &ct
                    && node.is_currency
                    && node.item_id == "MelvorBase:SlayerCoins"
                {
                    let mut slayer_profile = trial_profile.clone();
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
                    );
                    samples[node_idx].active_hours += res.elapsed_hours;
                    samples[node_idx].actions_completed += res.total_kills as f64;
                    samples[node_idx].qty_produced += res.slayer_coins_net.max(0) as f64;
                    samples[node_idx].auto_eat_triggers += res.auto_eat_triggers as f64;
                    samples[node_idx].food_consumed += res.food_consumed as f64;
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
                    for (cid, &q) in &res.currency_looted {
                        if is_gp_currency(cid) {
                            samples[node_idx].direct_gp_gained += q as f64;
                        }
                    }
                    for (iid, &q) in &res.items_looted {
                        ledger.deposit_byproduct(iid, q);
                        *samples[node_idx]
                            .byproducts_produced
                            .entry(iid.clone())
                            .or_insert(0.0) += q as f64;
                    }
                    let mut consumed_all: BTreeMap<String, u64> = res.consumables_consumed.clone();
                    if res.food_consumed > 0
                        && let Some(f) = &node.loadout.food
                    {
                        *consumed_all.entry(f.item_id.clone()).or_insert(0) += res.food_consumed;
                    }
                    if res.ammo_consumed > 0
                        && let Some(a) = &node.loadout.ammo
                    {
                        *consumed_all.entry(a.item_id.clone()).or_insert(0) += res.ammo_consumed;
                    }
                    for (rid, &q) in &res.runes_consumed {
                        *consumed_all.entry(rid.clone()).or_insert(0) += q;
                    }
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
                        if is_deplete_consumable_on_loadout(catalog, &node.loadout, &cid) {
                            let before = ledger.available_item(&cid);
                            ledger.draw_item(&cid, qty);
                            if qty >= before && before > 0 {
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
                        } else if node.loadout.prayer_depletion_mode == DepletionMode::Deplete {
                            let before = ledger.available_currency("MelvorBase:PrayerPoints");
                            ledger.draw_currency(
                                "MelvorBase:PrayerPoints",
                                res.prayer_points_consumed,
                            );
                            if res.prayer_points_consumed >= before && before > 0 {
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
                         cons_child_demands: &mut BTreeMap<String, u64>| {
                            record_combat_outcome(catalog, node, res, ledger, sample, cap_stats);
                            let looted = res.items_looted.get(&node.item_id).copied().unwrap_or(0);
                            if node.parent_idx.is_some()
                                && !node.is_currency
                                && looted > batch_remaining
                            {
                                ledger.deposit_byproduct(&node.item_id, looted - batch_remaining);
                            }
                            if res.food_consumed > 0
                                && let Some(f) = &node.loadout.food
                                && node.self_sustain_items.contains(&f.item_id)
                            {
                                *cons_child_demands.entry(f.item_id.clone()).or_insert(0) +=
                                    res.food_consumed;
                            }
                            if res.ammo_consumed > 0
                                && let Some(a) = &node.loadout.ammo
                                && node.self_sustain_items.contains(&a.item_id)
                            {
                                *cons_child_demands.entry(a.item_id.clone()).or_insert(0) +=
                                    res.ammo_consumed;
                            }
                            for (rid, &q) in &res.runes_consumed {
                                if node.self_sustain_items.contains(rid) {
                                    *cons_child_demands.entry(rid.clone()).or_insert(0) += q;
                                }
                            }
                            for (cid, &q) in &res.consumables_consumed {
                                if node.self_sustain_items.contains(cid) {
                                    *cons_child_demands.entry(cid.clone()).or_insert(0) += q;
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
                        let mut gained_curr = 0u64;
                        let mut est_per_kill =
                            expected_currency_per_action(catalog, &node.source_kind, &node.item_id)
                                .max(1.0);
                        let mut remaining_hours = cfg.max_duration_hours;
                        for iter in 0..24 {
                            let need = remaining.saturating_sub(gained_curr);
                            if need == 0 || remaining_hours <= 1e-6 {
                                break;
                            }
                            let batch_units = ((need as f64) / est_per_kill).ceil().max(1.0) as u64;
                            let batch_stop = match &ct {
                                CombatTarget::Dungeon(_) => {
                                    CombatStopCondition::DungeonClears(batch_units)
                                }
                                _ => CombatStopCondition::Kills(batch_units),
                            };
                            let batch_loadout = prepare_sim_loadout(node, ledger);
                            let batch_profile =
                                ledger.apply_to_profile(&plan.active_working_profile);
                            let mut batch_cfg = cfg.clone();
                            batch_cfg.max_duration_hours = remaining_hours;
                            let res = simulate_combat_trial_with_config(
                                catalog,
                                &batch_profile,
                                &batch_loadout,
                                &ct,
                                batch_stop,
                                cache,
                                &batch_cfg,
                                rng,
                            );
                            record_combat_batch(
                                &res,
                                need,
                                capture_stats && iter == 0,
                                ledger,
                                &mut samples[node_idx],
                                &mut cons_child_demands,
                            );
                            let batch_got =
                                res.currency_looted.get(&node.item_id).copied().unwrap_or(0);
                            gained_curr = gained_curr.saturating_add(batch_got);
                            remaining_hours = (remaining_hours - res.elapsed_hours).max(0.0);
                            let batch_done = match &ct {
                                CombatTarget::Dungeon(_) => res.dungeon_clears,
                                _ => res.kills,
                            };
                            if res.deaths > 0 || batch_done == 0 || (batch_got == 0 && iter >= 2) {
                                break;
                            }
                            if batch_got > 0 && batch_done > 0 {
                                est_per_kill = (batch_got as f64 / batch_done as f64).max(1e-6);
                            }
                        }
                    } else {
                        let stop = if node.item_id
                            == *match &ct {
                                CombatTarget::Enemy(id)
                                | CombatTarget::EnemyInArea { enemy_id: id, .. } => id,
                                CombatTarget::Dungeon(id) => id,
                                CombatTarget::SlayerMaster(id) => id,
                            } {
                            match &ct {
                                CombatTarget::Dungeon(_) => {
                                    CombatStopCondition::DungeonClears(remaining)
                                }
                                _ => CombatStopCondition::Kills(remaining),
                            }
                        } else {
                            CombatStopCondition::TargetItemQty {
                                item_id: node.item_id.clone(),
                                quantity: remaining,
                            }
                        };
                        let res = simulate_combat_trial_with_config(
                            catalog,
                            &trial_profile,
                            &sim_loadout,
                            &ct,
                            stop,
                            cache,
                            &cfg,
                            rng,
                        );
                        record_combat_batch(
                            &res,
                            remaining,
                            capture_stats,
                            ledger,
                            &mut samples[node_idx],
                            &mut cons_child_demands,
                        );
                    }
                }
            }
        }
    }

    // 6. Execute remaining child ingredient, non-GP currency & SelfSustain consumable nodes
    //    in side-drop-producer-first order (accounting for any pre-executed ingredient qty above)!
    if !node.children.is_empty() {
        let ordered = order_children_for_side_drops(plan, &node.children);
        for child_idx in ordered {
            let child = &plan.nodes[child_idx];
            let demand = if child.is_self_sustain_consumable {
                cons_child_demands.get(&child.item_id).copied().unwrap_or(0)
            } else {
                let actual = item_child_demands.get(&child.item_id).copied().unwrap_or(0);
                let already = pre_executed_qty.get(&child_idx).copied().unwrap_or(0);
                if already > actual && !child.is_currency {
                    ledger.deposit_byproduct(&child.item_id, already - actual);
                }
                actual.saturating_sub(already)
            };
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
                );
            }
        }
    }
}

/// Returns `true` if `item_id` can be purchased directly with GP from an unlocked shop entry
/// (requiring no item or non-GP currency costs).
fn is_gp_shop_buyable(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    item_id: &str,
    preview_locked: bool,
) -> bool {
    let sources = catalog
        .acquisition_index
        .sources_for_item(item_id, profile, preview_locked);
    sources.iter().any(|src| {
        if !preview_locked && !src.status.is_unlocked() {
            return false;
        }
        if let SourceKind::ShopPurchase { purchase_id } = &src.kind
            && let Some(sp) = catalog.shop_purchases.get(purchase_id)
        {
            return sp.costs.items.is_empty()
                && sp
                    .costs
                    .currencies
                    .iter()
                    .all(|c| is_gp_currency(&c.currency_id));
        }
        false
    })
}

/// Estimates `(max_outputs_from_bank, max_crafts_from_bank)` for a recipe target using only
/// existing banked stock of non-GP-shop direct ingredients. Returns `None` if the root is not a
/// recipe with non-shop direct item ingredients or if bank stock cannot cover at least 1 craft.
pub(crate) fn estimate_direct_bank_craft_limit(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    plan: &ResolvedDagPlan,
    preview_locked: bool,
) -> Option<(u64, f64)> {
    let root = plan.nodes.get(plan.root_idx)?;
    if !matches!(root.source_kind, SourceKind::Recipe { .. }) {
        return None;
    }
    let costs = source_direct_costs(catalog, &root.source_kind);
    if costs.items.is_empty() {
        return None;
    }

    let (yield_per_action, preservation, pct_ing_cost) = expected_yield_and_preservation(
        catalog,
        profile,
        &root.loadout,
        &root.source_kind,
        &root.item_id,
    );
    let pres_mult = (1.0 - preservation).clamp(0.05, 1.0);
    let mut min_crafts: Option<f64> = None;

    for ing in &costs.items {
        if ing.quantity <= 0 {
            continue;
        }
        if is_gp_shop_buyable(catalog, profile, &ing.item_id, preview_locked) {
            continue;
        }
        let bank_qty = profile.owned_pool.bank_quantity(&ing.item_id);
        let per_action_raw = ((ing.quantity as f64) * (1.0 + pct_ing_cost))
            .round()
            .max(1.0);
        // Must have at least 1 raw craft's worth in bank to even start an action!
        let crafts = if (bank_qty as f64) < per_action_raw {
            0.0
        } else {
            (bank_qty as f64) / (per_action_raw * pres_mult)
        };
        min_crafts = Some(min_crafts.map_or(crafts, |cur| cur.min(crafts)));
    }

    let crafts = min_crafts?;
    if crafts < 1.0 {
        return None;
    }
    let max_outputs = (crafts * yield_per_action.max(1e-6)).floor().max(1.0) as u64;
    Some((max_outputs, crafts))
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
                    let stats = aggregate_stats(catalog, profile, loadout, &ctx);
                    let cooking_level = f64::from(profile.skill_level("MelvorBase:Cooking").max(1));
                    let prof = (cooking_level
                        + stats.component_value("MelvorBase:CookingAction", "FlatProficiency"))
                    .max(0.0);
                    let diff = (r.difficulty
                        + stats.component_value("MelvorBase:CookingAction", "FlatDifficulty"))
                    .max(0.0);
                    let success = ((69.0 + prof) / (69.0 + diff)).clamp(0.01, 1.0);
                    let item_ctx = ctx.clone().with_item(item_id);
                    let item_stats = aggregate_stats(catalog, profile, loadout, &item_ctx);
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
                    let stats = aggregate_stats(catalog, profile, loadout, &ctx);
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
                    let stats = aggregate_stats(catalog, profile, loadout, &ctx);
                    let item_ctx = ctx.clone().with_item(item_id);
                    let item_stats = aggregate_stats(catalog, profile, loadout, &item_ctx);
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
                    let stats = aggregate_stats(catalog, profile, loadout, &ctx);
                    let item_ctx = ctx.clone().with_item(item_id);
                    let item_stats = aggregate_stats(catalog, profile, loadout, &item_ctx);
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
            let per = catalog.shop_purchases.get(purchase_id).map_or(1.0, |sp| {
                sp.provides
                    .items
                    .iter()
                    .filter(|i| i.item_id == item_id)
                    .map(|i| i.quantity.max(1) as f64)
                    .sum::<f64>()
                    .max(1.0)
            });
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
) {
    if alloc_infos.is_empty() {
        return;
    }

    let total_demands = alloc_infos.len() as f64;

    // Pre-compute batch-level totals per item_id (products) and per skill_id (XP)
    let mut total_demanded_by_item: BTreeMap<String, u64> = BTreeMap::new();
    let mut has_non_root_for_item: BTreeMap<String, bool> = BTreeMap::new();
    let mut skill_alloc_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut farming_alloc_indices: Vec<usize> = Vec::new();
    let mut ranching_alloc_indices: Vec<usize> = Vec::new();

    for &(nidx, demanded_qty, _, _) in alloc_infos {
        let node = &plan.nodes[nidx];
        *total_demanded_by_item
            .entry(node.item_id.clone())
            .or_insert(0) += demanded_qty;
        if node.parent_idx.is_some() {
            has_non_root_for_item.insert(node.item_id.clone(), true);
        }
        if let Some(sid) = &node.skill_id {
            *skill_alloc_counts.entry(sid.clone()).or_insert(0) += 1;
            if sid == "MelvorBase:Farming" {
                farming_alloc_indices.push(nidx);
            } else if sid == "MelvorBase:Ranching" {
                ranching_alloc_indices.push(nidx);
            }
        }
    }

    // 1. Deposit batch-level `res.byproducts` ONCE per batch (never per-allocation!)
    for (bid, &q) in &res.byproducts {
        if q == 0 {
            continue;
        }
        ledger.deposit_byproduct(bid, q);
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
        let share = q as f64 / recipients.len().max(1) as f64;
        for nidx in recipients {
            *samples[nidx]
                .byproducts_produced
                .entry(bid.clone())
                .or_insert(0.0) += share;
        }
    }

    // 2. Deposit net primary product surplus ONCE per unique item_id against TOTAL batch demand
    //    (NEVER fabricate phantom products via `.unwrap_or(total_demanded)`!)
    if !is_duration_leaf {
        for (item_id, &total_demanded) in &total_demanded_by_item {
            let batch_prod = res.products.get(item_id).copied().unwrap_or(0);
            if batch_prod > total_demanded
                && has_non_root_for_item.get(item_id).copied().unwrap_or(false)
            {
                ledger.deposit_byproduct(item_id, batch_prod - total_demanded);
            }
        }
    }

    // 3. Attribute per-allocation wall hours, slots, harvests, proportional products, skill-scoped XP, and direct GP
    for &(nidx, demanded_qty, ref demand_id, slots_len) in alloc_infos {
        let node = &plan.nodes[nidx];
        let wall_h = res
            .demand_wall_hours
            .get(demand_id)
            .copied()
            .unwrap_or(res.passive_wall_hours);
        samples[nidx].passive_wall_hours = samples[nidx].passive_wall_hours.max(wall_h);
        samples[nidx].passive_slots_allocated = slots_len;
        samples[nidx].active_hours += res.active_overhead_hours / total_demands;
        samples[nidx].actions_completed +=
            res.harvests_completed.get(demand_id).copied().unwrap_or(0) as f64;

        if is_duration_leaf {
            let prod = res.products.get(&node.item_id).copied().unwrap_or(0);
            samples[nidx].qty_produced += prod as f64;
            samples[nidx].qty_farmed += prod as f64;
            samples[nidx].qty_demanded += prod as f64;
        } else {
            let total_item_dem = total_demanded_by_item
                .get(&node.item_id)
                .copied()
                .unwrap_or(demanded_qty)
                .max(1);
            let batch_prod = res.products.get(&node.item_id).copied().unwrap_or(0);
            let node_prod = (batch_prod as f64) * (demanded_qty as f64 / total_item_dem as f64);
            samples[nidx].qty_farmed += demanded_qty as f64;
            samples[nidx].qty_produced += node_prod;
        }

        samples[nidx].direct_gp_cost += res.direct_gp_cost as f64 / total_demands;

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
                if is_deplete_consumable_on_loadout(catalog, &node.loadout, aid) {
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
            for nidx in recipients {
                *samples[nidx]
                    .consumables_consumed
                    .entry(ing_id.clone())
                    .or_insert(0.0) += share;
                samples[nidx].non_self_farmed_consumable_gp_cost += share * opp_val;
            }
        }
    }

    // 7. Dispatch any non-GP currency ingredients consumed in passive simulations
    if let Some(pending) = pending_opt.as_deref_mut() {
        for (curr_id, &total_q) in &res.currencies_consumed {
            if total_q == 0 || is_gp_currency(curr_id) {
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
                    );
                }
            }
        }
    }

    // 8. Dispatch `SelfSustain` passive consumable children cleanly
    if let Some(pending) = pending_opt {
        for (child_idx, qty) in consumable_child_orders {
            if qty > 0 {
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
) -> f64 {
    let mut max_batch_makespan = 0.0_f64;
    let mut slot_finish_clocks: BTreeMap<String, f64> = BTreeMap::new();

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
                d.loadout_override = Some(prepare_sim_loadout(node, ledger));
                idx_by_demand_id.insert(d.demand_id.clone(), (nidx, qty));
                demands.push(d);
            }
        }
        if demands.is_empty() {
            break;
        }

        // Use intact `req.profile` (merged with current ledger stocks) so passive simulation retains
        // full plot automation flags and Ranching enclosure definitions even when global buffs are displaced!
        let passive_profile = ledger.apply_to_profile(&req.profile);
        let schedule = req.effective_afk_schedule();
        let pplan = partition_passive_slots(
            catalog,
            &passive_profile,
            &demands,
            &schedule,
            req.effective_displace_global_buffs(),
        );
        let res = simulate_passive_trial(catalog, &passive_profile, &pplan, rng);

        // Track true batch makespan across sequential waves & multi-round shared slots!
        max_batch_makespan = max_batch_makespan.max(res.passive_wall_hours);
        update_slot_makespan_clocks(&pplan, &res, &mut slot_finish_clocks);

        // Collect matched allocations `(nidx, demanded_qty, demand_id, assigned_slots_len)`
        let alloc_infos: Vec<(usize, u64, String, usize)> = pplan
            .allocations
            .iter()
            .filter_map(|alloc| {
                let &(nidx, demanded_qty) = idx_by_demand_id.get(&alloc.demand.demand_id)?;
                Some((
                    nidx,
                    demanded_qty,
                    alloc.demand.demand_id.clone(),
                    alloc.assigned_slots.len(),
                ))
            })
            .collect();
        if alloc_infos.is_empty() {
            break;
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
        );
    }

    let clock_makespan = slot_finish_clocks.values().copied().fold(0.0_f64, f64::max);
    max_batch_makespan.max(clock_makespan)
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

fn record_skill_outcome(
    catalog: &GameCatalog,
    node: &ResolvedDagNode,
    res: &crate::skills::SkillTrialOutcome,
    ledger: &mut TrialStockLedger,
    out_sample: &mut NodeTrialSample,
    capture_stats: bool,
) {
    out_sample.active_hours += res.elapsed_hours;
    out_sample.actions_completed += res.actions_completed as f64;
    let is_activity_root = (!node.is_currency && !catalog.items.contains_key(&node.item_id))
        || node.artisan_reward_mode_id.is_some();
    if node.is_currency {
        out_sample.qty_produced +=
            res.currency_gained.get(&node.item_id).copied().unwrap_or(0) as f64;
    } else if is_activity_root {
        let produced = res.total_produced(&node.item_id);
        out_sample.qty_produced += if produced > 0 {
            produced as f64
        } else {
            res.actions_completed as f64
        };
    } else {
        // Real item: ALWAYS record actual produced count (never fabricate drops from actions_completed!)
        out_sample.qty_produced += res.total_produced(&node.item_id) as f64;
    }
    out_sample.auto_eat_triggers += res.auto_eat_triggers as f64;
    out_sample.food_consumed += res.food_consumed as f64;
    if res.deaths > 0 {
        out_sample.died = true;
    }
    for (sid, &xp) in &res.xp_gained {
        *out_sample.xp_by_skill.entry(sid.clone()).or_insert(0.0) += xp;
    }
    for (cid, &q) in &res.currency_spent {
        if is_gp_currency(cid) {
            out_sample.direct_gp_cost += q as f64;
        }
    }
    for (cid, &q) in &res.currency_gained {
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
        if bid != &node.item_id && q > 0 {
            ledger.deposit_byproduct(bid, q);
            *out_sample
                .byproducts_produced
                .entry(bid.clone())
                .or_insert(0.0) += q as f64;
        }
    }

    // Track consumables consumed, draw finite Deplete stock from shared ledger, and compute non-self GP cost
    let mut consumed_all: BTreeMap<String, u64> = res.consumables_consumed.clone();
    if res.food_consumed > 0
        && let Some(f) = &node.loadout.food
        && !consumed_all.contains_key(&f.item_id)
    {
        consumed_all.insert(f.item_id.clone(), res.food_consumed);
    }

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
            let before = consumable_qty_override_for_item(&node.loadout, &cid)
                .unwrap_or_else(|| ledger.available_item(&cid));
            ledger.draw_item(&cid, qty);
            if qty >= before && before > 0 {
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

fn record_combat_outcome(
    catalog: &GameCatalog,
    node: &ResolvedDagNode,
    res: &crate::combat::CombatTrialOutcome,
    ledger: &mut TrialStockLedger,
    out_sample: &mut NodeTrialSample,
    capture_stats: bool,
) {
    out_sample.active_hours += res.elapsed_hours;
    out_sample.actions_completed += if res.dungeon_clears > 0 {
        res.dungeon_clears as f64
    } else {
        res.kills as f64
    };
    let is_activity_root = (!node.is_currency && !catalog.items.contains_key(&node.item_id))
        || node.artisan_reward_mode_id.is_some();
    if node.is_currency {
        out_sample.qty_produced +=
            res.currency_looted.get(&node.item_id).copied().unwrap_or(0) as f64;
    } else if is_activity_root {
        out_sample.qty_produced += if res.dungeon_clears > 0 {
            res.dungeon_clears as f64
        } else {
            res.kills as f64
        };
    } else {
        // Real item: ALWAYS record actual looted count (never fabricate drops from kills!)
        out_sample.qty_produced += res.items_looted.get(&node.item_id).copied().unwrap_or(0) as f64;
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
    for (cid, &q) in &res.currency_looted {
        if is_gp_currency(cid) {
            out_sample.direct_gp_gained += q as f64;
        }
    }
    for (iid, &q) in &res.items_looted {
        if iid != &node.item_id && q > 0 {
            ledger.deposit_byproduct(iid, q);
            *out_sample
                .byproducts_produced
                .entry(iid.clone())
                .or_insert(0.0) += q as f64;
        }
    }

    let mut consumed_all: BTreeMap<String, u64> = res.consumables_consumed.clone();
    if res.food_consumed > 0
        && let Some(f) = &node.loadout.food
    {
        *consumed_all.entry(f.item_id.clone()).or_insert(0) += res.food_consumed;
    }
    if res.ammo_consumed > 0
        && let Some(a) = &node.loadout.ammo
    {
        *consumed_all.entry(a.item_id.clone()).or_insert(0) += res.ammo_consumed;
    }
    for (rid, &q) in &res.runes_consumed {
        *consumed_all.entry(rid.clone()).or_insert(0) += q;
    }
    if res.food_exhausted
        && let Some(f) = &node.loadout.food
    {
        out_sample.consumable_depleted.insert(f.item_id.clone());
    }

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
        if is_deplete_consumable_on_loadout(catalog, &node.loadout, &cid) {
            let before = consumable_qty_override_for_item(&node.loadout, &cid)
                .unwrap_or_else(|| ledger.available_item(&cid));
            ledger.draw_item(&cid, qty);
            if qty >= before && before > 0 {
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
        if !node.self_sustain_items.contains("MelvorBase:PrayerPoints")
            && node.loadout.prayer_depletion_mode == DepletionMode::Deplete
        {
            let before = ledger.available_currency("MelvorBase:PrayerPoints");
            ledger.draw_currency("MelvorBase:PrayerPoints", res.prayer_points_consumed);
            if res.prayer_points_consumed >= before && before > 0 {
                out_sample
                    .consumable_depleted
                    .insert("MelvorBase:PrayerPoints".to_string());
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
        if slot.item_id == item_id {
            return slot.enabled && slot.depletion_mode == DepletionMode::Deplete;
        }
    }
    if let Some(cfg) = loadout
        .extra_consumables
        .values()
        .find(|c| c.item_id == item_id)
    {
        return cfg.enabled && cfg.depletion_mode == DepletionMode::Deplete;
    }
    if loadout.toolbelt.values().any(|id| id == item_id) {
        return catalog
            .items
            .get(item_id)
            .and_then(|it| it.capabilities.toolbelt.as_ref())
            .is_some_and(|tb| !tb.consumes_on.is_empty());
    }
    if loadout.equipment.values().any(|id| id == item_id) {
        return catalog
            .items
            .get(item_id)
            .and_then(|it| it.capabilities.equipment.as_ref())
            .is_some_and(|eq| !eq.consumes_on.is_empty());
    }
    let is_spell_rune = loadout
        .magic_spell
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
    plan: &ResolvedDagPlan,
    node_samples: Option<&[NodeTrialSample]>,
    bid: &str,
    explicit_node: Option<&ResolvedDagNode>,
) -> bool {
    if let Some(ov_keep) = req.node_overrides.get(bid).and_then(|o| o.keep_byproduct) {
        return ov_keep;
    }
    if let Some(node) = explicit_node
        && let Some(ov_keep) = node.override_cfg.as_ref().and_then(|o| o.keep_byproduct)
    {
        return ov_keep;
    }
    if let Some(samples) = node_samples {
        let mut node_keep: Option<bool> = None;
        for (idx, node) in plan.nodes.iter().enumerate() {
            if let Some(ov_keep) = node.override_cfg.as_ref().and_then(|o| o.keep_byproduct) {
                let produced_bid = samples[idx]
                    .byproducts_produced
                    .get(bid)
                    .copied()
                    .unwrap_or(0.0)
                    > 0.0
                    || node.item_id == bid;
                if produced_bid {
                    node_keep = Some(ov_keep);
                    if ov_keep {
                        break;
                    }
                }
            }
        }
        if let Some(k) = node_keep {
            return k;
        }
    }
    req.keep_byproducts.contains(bid) || req.profile.keep_items.contains(bid)
}

fn finalize_trial_sample(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    node_samples: Vec<NodeTrialSample>,
    ledger: &TrialStockLedger,
    root_direct_inputs_value_gp: f64,
    passive_batch_makespan: f64,
) -> ChainTrialSample {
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
    } else if root_node.artisan_reward_mode_id.is_some() {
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
    for (bid, &q) in &ledger.byproduct_pool {
        if q == 0 {
            continue;
        }
        net_surplus_byproducts.insert(bid.clone(), q as f64);
        if !should_keep_byproduct(req, plan, Some(&node_samples), bid, None) {
            let (unit_gp, _) = item_drop_value_gp(catalog, bid);
            byproduct_gp += q as f64 * unit_gp;
        }
    }

    let side_drops_credited: BTreeMap<String, f64> = ledger
        .side_drops_credited
        .iter()
        .map(|(k, &v)| (k.clone(), v as f64))
        .collect();

    // If root itself is a raw leaf (not crafted), opportunity cost margin is 0 (raw_sell_net_gp == chain_net_gp)
    if root_node.is_leaf_farm_node && root_node.children.is_empty() {
        raw_farmed_inputs_gp = output_gp;
        raw_sell_net_gp = output_gp + byproduct_gp - direct_gp - banked_gp - gp_non_self;
    }

    let denom_h = denominator_hours(active_hours, passive_wall_hours, req.denominator);

    ChainTrialSample {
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
    }
}

/// Solves `CalcMode::TargetDuration(T)` via CRN secant/bracketed binary search over root quantity `N`
/// so total chain time `T_chain(N) <= T` (maximizing output quantity).
fn run_target_duration_trial(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    target_hours: f64,
    cache: Option<&MicroBracketCache>,
    trial_seed: u64,
    capture_stats: bool,
) -> ChainTrialSample {
    if target_hours <= 0.0 {
        return run_target_qty_trial(catalog, req, plan, 0, cache, trial_seed, capture_stats);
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
            );
        }
        // Instant 0-time leaf root (e.g. GP-only `ShopPurchase` or `UseBankStock`): execute cleanly!
        return run_target_qty_trial(catalog, req, plan, 1, cache, trial_seed, capture_stats);
    }

    let eval_at =
        |n: u64, cap: bool| run_target_qty_trial(catalog, req, plan, n, cache, trial_seed, cap);

    // Seed initial N from unit-rate estimate
    let est_unit = denominator_hours(
        plan.est_unit_active_hours,
        plan.est_unit_passive_hours,
        req.denominator,
    );
    let mut guess = if est_unit > 1e-7 {
        (target_hours / est_unit).floor().max(1.0) as u64
    } else {
        100
    };

    let mut s_guess = eval_at(guess, false);
    let tol = (target_hours * 0.0025).max(1e-4);
    if s_guess.denominator_hours <= target_hours && target_hours - s_guess.denominator_hours <= tol
    {
        return if capture_stats {
            eval_at(guess, true)
        } else {
            s_guess
        };
    }

    // Secant jump to tighten bracket quickly
    if s_guess.denominator_hours > 1e-7 {
        let secant = ((guess as f64) * (target_hours / s_guess.denominator_hours))
            .floor()
            .max(1.0) as u64;
        if secant != guess {
            guess = secant;
            s_guess = eval_at(guess, false);
            if s_guess.denominator_hours <= target_hours
                && target_hours - s_guess.denominator_hours <= tol
            {
                return if capture_stats {
                    eval_at(guess, true)
                } else {
                    s_guess
                };
            }
        }
    }

    // Establish tight bracket [lo, hi] with T(lo) <= target_hours < T(hi)
    let (mut lo, mut hi, mut best_sample) = if s_guess.denominator_hours <= target_hours {
        let mut lo = guess;
        let mut best = s_guess;
        let mut hi = guess.saturating_mul(2).max(guess + 1);
        for _ in 0..16 {
            let s_hi = eval_at(hi, false);
            if s_hi.denominator_hours > target_hours {
                break;
            }
            lo = hi;
            best = s_hi;
            hi = hi.saturating_mul(2).max(hi + 1);
            if hi >= 10_000_000 {
                break;
            }
        }
        (lo, hi, Some(best))
    } else {
        let mut hi = guess;
        let mut lo = (guess / 2).max(1);
        let mut best = None;
        for _ in 0..16 {
            let s_lo = eval_at(lo, false);
            if s_lo.denominator_hours <= target_hours {
                best = Some(s_lo);
                break;
            }
            hi = lo;
            if lo <= 1 {
                lo = 0;
                break;
            }
            lo = (lo / 2).max(1);
        }
        (lo, hi, best)
    };

    // Binary search on integer N in [lo, hi]
    for _ in 0..18 {
        if hi <= lo + 1 {
            break;
        }
        let mid = lo + (hi - lo) / 2;
        let s_mid = eval_at(mid, false);
        if s_mid.denominator_hours <= target_hours {
            lo = mid;
            let close = target_hours - s_mid.denominator_hours <= tol;
            best_sample = Some(s_mid);
            if close {
                break;
            }
        } else {
            hi = mid;
        }
    }

    if let Some(best) = best_sample {
        if capture_stats {
            eval_at(lo, true)
        } else {
            best
        }
    } else {
        eval_at(lo, capture_stats)
    }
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

fn target_skill_xp_from_map(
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
) -> ChainTrialSample {
    if xp_needed <= 0.0 {
        return run_target_qty_trial(catalog, req, plan, 0, cache, trial_seed, capture_stats);
    }
    let eval_at =
        |n: u64, cap: bool| run_target_qty_trial(catalog, req, plan, n, cache, trial_seed, cap);

    // Probe initial quantity, exponentially doubling past any bank/side-drop stock that yields 0 XP
    // in `skill_id` before concluding the chain cannot generate XP in `skill_id`.
    let mut probe_n = 10u64;
    let mut prev_zero_n = 0u64;
    let mut probe = eval_at(probe_n, false);
    let mut probe_xp = target_skill_xp_from_map(catalog, &probe.xp_by_skill, skill_id);
    if probe_xp <= 1e-9 {
        let mut max_probe_cap = 10_000u64;
        for _ in 0..20 {
            let drew_bank_or_side = probe
                .node_samples
                .iter()
                .any(|ns| ns.qty_from_bank > 0.0 || ns.qty_from_side_drops > 0.0);
            if drew_bank_or_side {
                max_probe_cap = 10_000_000;
            }
            if probe_n >= max_probe_cap {
                break;
            }
            prev_zero_n = probe_n;
            probe_n = probe_n.saturating_mul(2).min(max_probe_cap);
            probe = eval_at(probe_n, false);
            probe_xp = target_skill_xp_from_map(catalog, &probe.xp_by_skill, skill_id);
            if probe_xp > 1e-9 {
                break;
            }
        }
    }
    if probe_xp <= 1e-9 {
        return eval_at(1, capture_stats);
    }

    let marginal_span = probe_n.saturating_sub(prev_zero_n).max(1) as f64;
    let marginal_xp_per_unit = probe_xp / marginal_span;
    let mut guess = prev_zero_n
        .saturating_add((xp_needed / marginal_xp_per_unit).ceil().max(1.0) as u64)
        .min(10_000_000);
    let s = eval_at(guess, false);
    let mut lo = prev_zero_n;
    let mut hi = guess;
    if target_skill_xp_from_map(catalog, &s.xp_by_skill, skill_id) < xp_needed {
        lo = guess;
        hi = guess.saturating_mul(2).max(guess + 1);
        for _ in 0..16 {
            let sh = eval_at(hi, false);
            if target_skill_xp_from_map(catalog, &sh.xp_by_skill, skill_id) >= xp_needed {
                break;
            }
            lo = hi;
            hi = hi.saturating_mul(2).max(hi + 1);
            if hi >= 10_000_000 {
                break;
            }
        }
    } else {
        guess = prev_zero_n + (guess.saturating_sub(prev_zero_n) / 2).max(1);
        while guess > prev_zero_n {
            let sl = eval_at(guess, false);
            if target_skill_xp_from_map(catalog, &sl.xp_by_skill, skill_id) < xp_needed {
                lo = guess;
                break;
            }
            hi = guess;
            let step = guess.saturating_sub(prev_zero_n);
            if step <= 1 {
                break;
            }
            guess = prev_zero_n + step / 2;
        }
    }
    for _ in 0..18 {
        if hi <= lo + 1 {
            break;
        }
        let mid = lo + (hi - lo) / 2;
        let sm = eval_at(mid, false);
        if target_skill_xp_from_map(catalog, &sm.xp_by_skill, skill_id) >= xp_needed {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    eval_at(hi.max(1), capture_stats)
}

/// Solves `CalcMode::MaxFromStock` using only current entered bank & consumable stocks,
/// recursively converting banked raw materials through intermediate crafting/opening/upgrading/
/// burying/passive nodes bottom-up (never farming or buying missing raw leaf items).
fn run_max_from_stock_trial(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    cache: Option<&MicroBracketCache>,
    trial_seed: u64,
    capture_stats: bool,
) -> ChainTrialSample {
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(trial_seed);
    let mut ledger = TrialStockLedger::from_profile(&plan.active_working_profile);
    let mut samples = vec![NodeTrialSample::default(); plan.nodes.len()];
    let mut passive_makespan = 0.0_f64;
    let prog = req.effective_progression_mode();

    fn charge_banked_ingredient_cost(
        catalog: &GameCatalog,
        plan: &ResolvedDagPlan,
        node_idx: usize,
        iid: &str,
        consumed: u64,
        samples: &mut [NodeTrialSample],
    ) {
        if consumed == 0 {
            return;
        }
        let child_produced = plan.nodes[node_idx]
            .child_for_item
            .get(iid)
            .map_or(0u64, |&cidx| {
                samples[cidx].qty_produced.round().max(0.0) as u64
            });
        let banked_used = consumed.saturating_sub(child_produced);
        if banked_used > 0 {
            samples[node_idx].banked_gp_cost +=
                banked_used as f64 * item_opportunity_value_gp(catalog, iid);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_max_from_stock_node(
        catalog: &GameCatalog,
        req: &ChainRequest,
        plan: &ResolvedDagPlan,
        node_idx: usize,
        prog: ProgressionMode,
        ledger: &mut TrialStockLedger,
        samples: &mut [NodeTrialSample],
        passive_makespan: &mut f64,
        cache: Option<&MicroBracketCache>,
        rng: &mut Xoshiro256PlusPlus,
        capture_stats: bool,
    ) {
        let node = &plan.nodes[node_idx];
        let is_root = node.parent_idx.is_none();

        // Recurse into children FIRST (upstream-first bottom-up stock conversion!)
        let ordered = order_children_for_side_drops(plan, &node.children);
        for child_idx in ordered {
            execute_max_from_stock_node(
                catalog,
                req,
                plan,
                child_idx,
                prog,
                ledger,
                samples,
                passive_makespan,
                cache,
                rng,
                capture_stats,
            );
        }

        // Non-root leaf gathering/combat/shop/bank nodes do NOT farm/buy new items in MaxFromStock!
        // Passive nodes with finite item inputs (seeds, grain, feed/purchase items) DO convert banked inputs.
        let passive_has_item_inputs = matches!(node.source_kind, SourceKind::Passive { .. })
            && !source_direct_costs(catalog, &node.source_kind)
                .items
                .is_empty();
        if !is_root
            && !matches!(
                node.source_kind,
                SourceKind::Recipe { .. }
                    | SourceKind::Openable { .. }
                    | SourceKind::BuryItem { .. }
            )
            && !passive_has_item_inputs
        {
            return;
        }

        let sim_loadout = prepare_sim_loadout(node, ledger);
        let trial_profile = ledger.apply_to_profile(&plan.active_working_profile);

        match &node.source_kind {
            SourceKind::Openable { container_item_id } => {
                let avail = ledger.available_item(container_item_id);
                if avail > 0
                    && let Some(it) = catalog.items.get(container_item_id)
                    && let Some(op) = &it.capabilities.openable
                {
                    let drawn = ledger.draw_item(container_item_id, avail);
                    let mut got = 0u64;
                    for _ in 0..drawn {
                        for a in &op.always_drops {
                            let q = a.quantity.max(0) as u64;
                            if a.item_id == node.item_id {
                                got += q;
                            } else if q > 0 {
                                ledger.deposit_byproduct(&a.item_id, q);
                                *samples[node_idx]
                                    .byproducts_produced
                                    .entry(a.item_id.clone())
                                    .or_insert(0.0) += q as f64;
                            }
                        }
                        if let Some(row) = roll_weighted_drop(&op.drop_table, rng) {
                            let q = roll_inclusive_range(row.min_quantity, row.max_quantity, rng);
                            if row.item_id == node.item_id {
                                got += q;
                            } else if q > 0 {
                                ledger.deposit_byproduct(&row.item_id, q);
                                *samples[node_idx]
                                    .byproducts_produced
                                    .entry(row.item_id.clone())
                                    .or_insert(0.0) += q as f64;
                            }
                        }
                    }
                    samples[node_idx].actions_completed += drawn as f64;
                    samples[node_idx].qty_produced += got as f64;
                    samples[node_idx].qty_farmed += got as f64;
                    samples[node_idx].qty_demanded += got as f64;
                    charge_banked_ingredient_cost(
                        catalog,
                        plan,
                        node_idx,
                        container_item_id,
                        drawn,
                        samples,
                    );
                    if !is_root && got > 0 {
                        *ledger.stocks.entry(node.item_id.clone()).or_insert(0) += got;
                    }
                }
                return;
            }
            SourceKind::Recipe {
                skill_id,
                recipe_id,
            } if skill_id == "MelvorBase:ItemUpgrade" => {
                if let Some(up) = catalog.item_upgrades.get(recipe_id) {
                    let mut max_ops = u64::MAX;
                    let mut has_any_cost = false;
                    for it in &up.costs.items {
                        let q = it.quantity.max(0) as u64;
                        if let Some(ops) = ledger.available_item(&it.item_id).checked_div(q) {
                            has_any_cost = true;
                            max_ops = max_ops.min(ops);
                        }
                    }
                    for c in &up.costs.currencies {
                        let q = c.quantity.max(0) as u64;
                        if q > 0 && !is_gp_currency(&c.currency_id) {
                            has_any_cost = true;
                            max_ops = max_ops.min(ledger.available_currency(&c.currency_id) / q);
                        }
                    }
                    if !has_any_cost {
                        // GP-only upgrade: bound by owned GP balance
                        for c in &up.costs.currencies {
                            let q = c.quantity.max(0) as u64;
                            if q > 0 && is_gp_currency(&c.currency_id) {
                                has_any_cost = true;
                                max_ops =
                                    max_ops.min(ledger.available_currency(&c.currency_id) / q);
                            }
                        }
                    }
                    let ops = if has_any_cost && max_ops < u64::MAX {
                        max_ops
                    } else {
                        0
                    };
                    if ops > 0 {
                        for it in &up.costs.items {
                            let tot = ops.saturating_mul(it.quantity.max(0) as u64);
                            let drawn = ledger.draw_item(&it.item_id, tot);
                            charge_banked_ingredient_cost(
                                catalog,
                                plan,
                                node_idx,
                                &it.item_id,
                                drawn,
                                samples,
                            );
                        }
                        for c in &up.costs.currencies {
                            let tot = ops.saturating_mul(c.quantity.max(0) as u64);
                            if is_gp_currency(&c.currency_id) {
                                samples[node_idx].direct_gp_cost += tot as f64;
                            } else {
                                ledger.draw_currency(&c.currency_id, tot);
                            }
                        }
                        let produced = ops.saturating_mul(up.quantity_per_upgrade.max(1) as u64);
                        samples[node_idx].actions_completed += ops as f64;
                        samples[node_idx].qty_produced += produced as f64;
                        samples[node_idx].qty_farmed += produced as f64;
                        samples[node_idx].qty_demanded += produced as f64;
                        if !is_root && produced > 0 {
                            *ledger.stocks.entry(node.item_id.clone()).or_insert(0) += produced;
                        }
                    }
                }
                return;
            }
            SourceKind::BuryItem { item_id: bone_id } => {
                let avail = ledger.available_item(bone_id);
                if avail > 0 {
                    let drawn = ledger.draw_item(bone_id, avail);
                    let gain = bury_reward_per_item(catalog, &trial_profile, bone_id).max(1);
                    let produced = drawn.saturating_mul(gain);
                    samples[node_idx].actions_completed += drawn as f64;
                    samples[node_idx].qty_produced += produced as f64;
                    samples[node_idx].qty_farmed += produced as f64;
                    samples[node_idx].qty_demanded += produced as f64;
                    charge_banked_ingredient_cost(catalog, plan, node_idx, bone_id, drawn, samples);
                    if !is_root && produced > 0 {
                        *ledger.currencies.entry(node.item_id.clone()).or_insert(0) +=
                            produced as i64;
                    }
                }
                return;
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
                stop_condition: StopCondition::UntilRequiredDepleted,
                progression_mode: prog,
                max_duration_hours: 1_000.0,
                enforce_ingredient_stock: true,
                stop_on_death: true,
                time_weather: req.time_weather.clone(),
                ignore_unlock_requirements: req.preview_locked,
                ..SkillSimConfig::default()
            };
            let res = simulate_skill_trial(catalog, &trial_profile, &sim_loadout, &st, &cfg, rng);
            record_skill_outcome(
                catalog,
                node,
                &res,
                ledger,
                &mut samples[node_idx],
                capture_stats,
            );
            for (iid, &q) in &res.ingredients_consumed {
                let drawn = ledger.draw_item(iid, q);
                charge_banked_ingredient_cost(catalog, plan, node_idx, iid, drawn, samples);
            }
            for (cid, &q) in &res.currency_spent {
                if !is_gp_currency(cid) {
                    ledger.draw_currency(cid, q);
                }
            }
            if !is_root {
                let produced = res.total_produced(&node.item_id);
                if produced > 0 {
                    *ledger.stocks.entry(node.item_id.clone()).or_insert(0) += produced;
                }
            }
        } else if let Some(pt) =
            source_kind_to_passive_target(&node.source_kind, Some(&node.item_id))
        {
            let passive_profile = ledger.apply_to_profile(&req.profile);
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
            let pplan = partition_passive_slots(
                catalog,
                &passive_profile,
                &[demand],
                &schedule,
                req.effective_displace_global_buffs(),
            );
            let res = simulate_passive_trial(catalog, &passive_profile, &pplan, rng);
            *passive_makespan = passive_makespan.max(res.passive_wall_hours);
            let slots_len = pplan
                .allocations
                .first()
                .map_or(0, |a| a.assigned_slots.len());
            let prod = res.products.get(&node.item_id).copied().unwrap_or(0);
            samples[node_idx].passive_wall_hours = samples[node_idx]
                .passive_wall_hours
                .max(res.passive_wall_hours);
            samples[node_idx].active_hours += res.active_overhead_hours;
            samples[node_idx].passive_slots_allocated = slots_len;
            samples[node_idx].qty_produced += prod as f64;
            samples[node_idx].qty_farmed += prod as f64;
            samples[node_idx].qty_demanded += prod as f64;
            samples[node_idx].actions_completed +=
                res.harvests_completed.values().copied().sum::<u64>() as f64;
            samples[node_idx].direct_gp_cost += res.direct_gp_cost as f64;
            for (sid, &xp) in &res.xp_by_skill {
                *samples[node_idx]
                    .xp_by_skill
                    .entry(sid.clone())
                    .or_insert(0.0) += xp;
            }
            for (bid, &q) in &res.byproducts {
                if bid != &node.item_id && q > 0 {
                    ledger.deposit_byproduct(bid, q);
                    *samples[node_idx]
                        .byproducts_produced
                        .entry(bid.clone())
                        .or_insert(0.0) += q as f64;
                }
            }
            for (iid, &q) in &res.ingredients_consumed {
                let drawn = ledger.draw_item(iid, q);
                charge_banked_ingredient_cost(catalog, plan, node_idx, iid, drawn, samples);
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
                    .consumables_consumed
                    .entry(cid.clone())
                    .or_insert(0.0) += q as f64;
                if is_deplete_consumable_on_loadout(catalog, &node.loadout, cid) {
                    let before = consumable_qty_override_for_item(&node.loadout, cid)
                        .unwrap_or_else(|| ledger.available_item(cid));
                    ledger.draw_item(cid, q);
                    if q >= before && before > 0 {
                        samples[node_idx].consumable_depleted.insert(cid.clone());
                    }
                }
                if !node.self_sustain_items.contains(cid) {
                    samples[node_idx].non_self_farmed_consumable_gp_cost +=
                        q as f64 * item_opportunity_value_gp(catalog, cid);
                }
            }
            if !is_root && prod > 0 {
                *ledger.stocks.entry(node.item_id.clone()).or_insert(0) += prod;
            }
        } else if is_root
            && let Some(ct) =
                source_kind_to_combat_target(catalog, &trial_profile, &node.source_kind)
        {
            let cfg = CombatSimConfig {
                progression_mode: prog,
                stop_on_death: true,
                max_duration_hours: 168.0,
                time_weather: req.time_weather.clone(),
                ignore_unlock_requirements: req.preview_locked,
                ..CombatSimConfig::default()
            };
            let res = simulate_combat_trial_with_config(
                catalog,
                &trial_profile,
                &sim_loadout,
                &ct,
                CombatStopCondition::DurationHours(168.0),
                cache,
                &cfg,
                rng,
            );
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

    execute_max_from_stock_node(
        catalog,
        req,
        plan,
        plan.root_idx,
        prog,
        &mut ledger,
        &mut samples,
        &mut passive_makespan,
        cache,
        &mut rng,
        capture_stats,
    );

    finalize_trial_sample(catalog, req, plan, samples, &ledger, 0.0, passive_makespan)
}

// ==================== Multi-Trial Report Aggregator ====================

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
    let denom_h = denominator_hours(mean_active_h, mean_passive_h, req.denominator);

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

    for s in samples {
        for (sid, &xp) in &s.xp_by_skill {
            *xp_by_skill.entry(sid.clone()).or_insert(0.0) += xp / n;
        }
        for (bid, &q) in &s.net_surplus_byproducts {
            *net_surplus_byproducts.entry(bid.clone()).or_insert(0.0) += q / n;
        }
        for (bid, &q) in &s.side_drops_credited {
            *side_drops_credited.entry(bid.clone()).or_insert(0.0) += q / n;
        }
    }

    let safe_div = |num: f64, den: f64| if den > 1e-12 { num / den } else { 0.0 };

    // Resolve reporting target skill from `req.mode`'s explicit `skill_id` first, falling back to
    // `plan.target_skill_id`.
    let report_target_skill_id: Option<String> = match &req.mode {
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
            source_kind: node.source_kind.clone(),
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
            nr.qty_demanded += ns.qty_demanded / n;
            nr.qty_from_side_drops += ns.qty_from_side_drops / n;
            nr.qty_from_bank += ns.qty_from_bank / n;
            nr.qty_farmed += ns.qty_farmed / n;
            nr.qty_produced += ns.qty_produced / n;
            nr.active_hours += ns.active_hours / n;
            nr.passive_wall_hours += ns.passive_wall_hours / n;
            nr.passive_slots_allocated = nr.passive_slots_allocated.max(ns.passive_slots_allocated);
            nr.actions_completed += ns.actions_completed / n;
            nr.direct_gp_cost += ns.direct_gp_cost / n;
            nr.banked_gp_cost += ns.banked_gp_cost / n;
            nr.non_self_farmed_consumable_gp_cost += ns.non_self_farmed_consumable_gp_cost / n;
            ae_sum += ns.auto_eat_triggers / n;
            food_sum += ns.food_consumed / n;
            if ns.died {
                deaths += 1;
            }
            nr.lethal_oneshot_warning |= ns.lethal_oneshot_warning;
            for (sid, &xp) in &ns.xp_by_skill {
                *nr.xp_by_skill.entry(sid.clone()).or_insert(0.0) += xp / n;
            }
            for (bid, &q) in &ns.byproducts_produced {
                *nr.byproducts_produced.entry(bid.clone()).or_insert(0.0) += q / n;
            }
            for (cid, &q) in &ns.consumables_consumed {
                *cons_totals.entry(cid.clone()).or_insert(0.0) += q / n;
            }
            cons_depleted.extend(ns.consumable_depleted.iter().cloned());
            if nr.stat_breakdown.is_none() && ns.stat_breakdown.is_some() {
                nr.stat_breakdown = ns.stat_breakdown.clone();
            }
        }

        let node_h = denominator_hours(nr.active_hours, nr.passive_wall_hours, req.denominator);
        nr.auto_eat_triggers_per_hr = safe_div(ae_sum, node_h);
        nr.food_per_hr = safe_div(food_sum, node_h);
        nr.death_probability = deaths as f64 / n;

        // Populate ConsumableUsageSummary entries
        for (cid, total_consumed) in cons_totals {
            let mode = consumable_mode_for_item(catalog, &node.loadout, &cid);
            let is_curr = catalog.currencies.contains_key(&cid);
            let start_stock = if is_curr || cid == "MelvorBase:PrayerPoints" {
                req.profile.owned_pool.currency(&cid).max(0) as u64
            } else {
                consumable_qty_override_for_item(&node.loadout, &cid)
                    .unwrap_or_else(|| req.profile.owned_pool.consumable_quantity(&cid))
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
            let ctx = ModifierContext::for_skill(sid);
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
        let rate_h = if is_root_node { denom_h } else { node_h };
        let mut drops: Vec<ActivityDropSummary> = Vec::new();
        let mut seen_drop_ids: BTreeSet<String> = BTreeSet::new();

        if !node.is_currency
            && node.artisan_reward_mode_id.is_none()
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
            let kept = should_keep_byproduct(req, plan, None, bid, Some(node));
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
        .filter(|(k, _)| !should_keep_byproduct(req, plan, None, k, Some(root_node)))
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
    if plan.any_cycle_detected {
        warnings
            .push("One or more supply-chain cycles were detected and broken cleanly.".to_string());
    }
    if lethal_oneshot_warning {
        warnings.push("Lethal Auto-Eat one-shot risk detected in chain.".to_string());
    }

    ChainSimulationReport {
        stage,
        trials_completed: samples.len(),
        target: req.target.clone(),
        mode: req.mode.clone(),
        denominator: req.denominator,
        objective: req.objective,
        target_skill_id: report_target_skill_id,
        any_cycle_detected: plan.any_cycle_detected,
        output_quantity: mean_output_qty,
        active_hours: mean_active_h,
        passive_wall_hours: mean_passive_h,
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
        displaced_farming_plots: plan.displaced_farming_plots.clone(),
        displaced_ranching_lands: plan.displaced_ranching_lands.clone(),
        afk_schedule_report: None,
        warnings,
    }
}

fn consumable_mode_for_item(
    catalog: &GameCatalog,
    loadout: &SkillLoadout,
    item_id: &str,
) -> DepletionMode {
    if item_id == "MelvorBase:PrayerPoints" {
        return loadout.prayer_depletion_mode;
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
        if slot.item_id == item_id {
            return slot.depletion_mode;
        }
    }
    for cfg in loadout.extra_consumables.values() {
        if cfg.item_id == item_id {
            return cfg.depletion_mode;
        }
    }
    let is_rune = loadout
        .magic_spell
        .as_deref()
        .and_then(|sid| catalog.magic_spells.get(sid))
        .is_some_and(|sp| sp.rune_costs.iter().any(|rc| rc.item_id == item_id))
        || loadout
            .magic_imbuement
            .as_deref()
            .and_then(|iid| catalog.imbuements.get(iid))
            .is_some_and(|im| im.rune_costs.iter().any(|rc| rc.item_id == item_id));
    if is_rune {
        return loadout.rune_depletion_mode;
    }
    DepletionMode::Deplete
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
