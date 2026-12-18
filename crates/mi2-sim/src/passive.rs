use std::collections::{BTreeMap, BTreeSet};

use mi2_data::profile::{
    AfkSchedule, DepletionMode, FarmingPlotAssignment, PlayerProfile, RanchingEnclosureAssignment,
    SkillLoadout,
};
use mi2_data::requirements::evaluate_requirements;
use mi2_data::{
    ComponentRef, CostBundle, FarmingCategory, FarmingRecipe, GameCatalog, GrainMillRecipe,
    ModifierBundle, RanchingAnimal, RanchingEnclosure, TypedData,
};
use rand_xoshiro::Xoshiro256PlusPlus;
use serde::{Deserialize, Serialize};

use crate::skills::{roll_chance, roll_weighted};
use crate::stats::{
    ModifierContext, ModifierSourceKind, TICK_INTERVAL_MS, aggregate_stats, combine_group_a,
    populate_profile_bonus_events,
};

/// Base Grain Mill processing interval (`FarmingGrainMillComponent._baseGrainMillInterval = 300,000 ms` = 5 min).
pub const BASE_GRAIN_MILL_INTERVAL_MS: f64 = 300_000.0;
/// Base Grain Mill storage capacity per stack (`GrainMillInventoryComponent.BaseMaxStackQuantity = 6000`).
pub const BASE_GRAIN_MILL_MAX_STACK: f64 = 6_000.0;
/// Base Ranching maintenance decay interval (`RanchingPassiveComponent.BaseMaintenanceCooldown = 3,600,000 ms` = 1h).
pub const BASE_RANCHING_MAINTENANCE_MS: f64 = 3_600_000.0;
/// Base Ranching product tick interval (`RanchingPassiveComponent.BaseProductCooldown = 3,600,000 ms` = 1h).
pub const BASE_RANCHING_PRODUCT_MS: f64 = 3_600_000.0;
/// Base Ranching food consumption interval (`RanchingPassiveComponent.BaseFoodConsumptionCooldown = 3,600,000 ms` = 1h).
pub const BASE_RANCHING_FOOD_MS: f64 = 3_600_000.0;
/// Base Ranching treat interval (`RanchingPassiveComponent.BaseTreatCooldown = 86,400,000 ms` = 24h).
pub const BASE_RANCHING_TREAT_HOURS: f64 = 24.0;
/// Ranching breeding roll interval (`ActiveRanchingEnclosure.BreedInterval = 3,600,000 ms` = 1h).
pub const RANCHING_BREED_INTERVAL_HOURS: f64 = 1.0;
/// Ranching pet cooldown (`ActiveRanchingAnimal._petCooldown = 172,800,000 ms` = 48h).
pub const RANCHING_PET_COOLDOWN_HOURS: f64 = 48.0;
/// Ranching breeding happiness requirement (`ActiveRanchingEnclosure._breedingHappinessRequirement = 0.75`).
const RANCHING_BREED_HAPPINESS_REQ: f64 = 0.75;
/// Ranching base breed chance (`ActiveRanchingEnclosure._baseBreedChance = 0.0001`).
const RANCHING_BASE_BREED_CHANCE: f64 = 0.0001;
/// Minimal active UI interaction overhead per manual (non-automated) check-in action (2 seconds).
const MANUAL_INTERACTION_OVERHEAD_HOURS: f64 = 2.0 / 3600.0;
/// Safety ceiling on simulated passive wall-clock hours to prevent unbounded loops on unsatisfiable demands.
const MAX_PASSIVE_WALL_HOURS: f64 = 100_000.0;
/// Safety ceiling on discrete events per demand.
const MAX_PASSIVE_EVENTS: usize = 500_000;
/// Epsilon for check-in boundary and horizon comparisons (hours).
const TIME_EPS: f64 = 1e-9;
/// Tier-1 permanently disabled Farming category ID.
const DISABLED_DISTILLERY_CATEGORY: &str = "MelvorBase:Distillery";

fn default_true() -> bool {
    true
}

/// Custom serde module for `Option<Option<T>>` preserving 3-state JSON semantics:
/// omitted field -> `None` (inherit default), explicit `null` -> `Some(None)` (disable),
/// explicit value -> `Some(Some(val))`.
pub(crate) mod double_option {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn deserialize<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
    where
        T: Deserialize<'de>,
        D: Deserializer<'de>,
    {
        Deserialize::deserialize(deserializer).map(Some)
    }

    pub fn serialize<T, S>(value: &Option<Option<T>>, serializer: S) -> Result<S::Ok, S::Error>
    where
        T: Serialize,
        S: Serializer,
    {
        match value {
            Some(inner) => inner.serialize(serializer),
            None => serializer.serialize_none(),
        }
    }
}

fn is_gp_currency(currency_id: &str) -> bool {
    matches!(currency_id, "MelvorBase:GoldPieces" | "MelvorBase:GP")
}

// ==================== Public Types ====================

/// Identifies the specific passive activity fulfilling a [`PassiveDemand`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PassiveTarget {
    /// Farming crop/herb/tree/orchard/compost-bin/flower recipe (`FarmingRecipe` ID).
    Farming { recipe_id: String },
    /// Grain Mill passive conversion recipe (`GrainMillRecipe` ID).
    GrainMill { recipe_id: String },
    /// Ranching animal species (`RanchingAnimal` ID).
    Ranching {
        animal_id: String,
        /// Primary demanded product item ID; if `None`, defaults to `animal.products[0]`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_item_id: Option<String>,
    },
}

impl PassiveTarget {
    pub fn skill_id(&self) -> &'static str {
        match self {
            Self::Farming { .. } | Self::GrainMill { .. } => "MelvorBase:Farming",
            Self::Ranching { .. } => "MelvorBase:Ranching",
        }
    }

    pub fn target_id(&self) -> &str {
        match self {
            Self::Farming { recipe_id } | Self::GrainMill { recipe_id } => recipe_id.as_str(),
            Self::Ranching { animal_id, .. } => animal_id.as_str(),
        }
    }
}

/// Demand for passive production submitted to [`partition_passive_slots`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PassiveDemand {
    /// Unique identifier for this demand node (used to match allocations & per-demand metrics).
    pub demand_id: String,
    /// Target Farming recipe, Grain Mill recipe, or Ranching animal.
    pub target: PassiveTarget,
    /// Target quantity of the primary product to produce (`0` when running purely on `duration_hours_cap`).
    pub target_quantity: u64,
    /// Optional wall-clock horizon cap in hours.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_hours_cap: Option<f64>,
    /// Optional manual per-node slot count override (number of Farming plots or Ranching enclosures).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot_override: Option<usize>,
    /// Optional manual compost item override for Farming (`Some(None)` explicitly disables compost).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "double_option"
    )]
    pub compost_override: Option<Option<String>>,
    /// Optional manual watering override for Farming.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub water_override: Option<bool>,
    /// Optional automation override (`Some(true)` enables automation where unlocked; `Some(false)` forces manual).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub automated_override: Option<bool>,
    /// Optional skill loadout override (defaults to `profile.loadout_for_skill(...)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loadout_override: Option<SkillLoadout>,
    /// Whether Ranching animals consume non-blacklisted treats (default `true`).
    #[serde(default = "default_true")]
    pub use_treats: bool,
    /// Whether upstream inputs (seeds, grain, feed, treats) are treated as available and logged in
    /// `ingredients_consumed` (default `true`); if `false`, depletes from `profile.owned_pool`.
    #[serde(default = "default_true")]
    pub assume_infinite_inputs: bool,
}

impl PassiveDemand {
    pub fn farming(recipe_id: impl Into<String>, target_quantity: u64) -> Self {
        let recipe_id = recipe_id.into();
        Self {
            demand_id: format!("farming:{recipe_id}"),
            target: PassiveTarget::Farming { recipe_id },
            target_quantity,
            duration_hours_cap: None,
            slot_override: None,
            compost_override: None,
            water_override: None,
            automated_override: None,
            loadout_override: None,
            use_treats: true,
            assume_infinite_inputs: true,
        }
    }

    pub fn grain_mill(recipe_id: impl Into<String>, target_quantity: u64) -> Self {
        let recipe_id = recipe_id.into();
        Self {
            demand_id: format!("grain_mill:{recipe_id}"),
            target: PassiveTarget::GrainMill { recipe_id },
            target_quantity,
            duration_hours_cap: None,
            slot_override: None,
            compost_override: None,
            water_override: None,
            automated_override: None,
            loadout_override: None,
            use_treats: true,
            assume_infinite_inputs: true,
        }
    }

    pub fn ranching(
        animal_id: impl Into<String>,
        target_item_id: Option<String>,
        target_quantity: u64,
    ) -> Self {
        let animal_id = animal_id.into();
        Self {
            demand_id: format!("ranching:{animal_id}"),
            target: PassiveTarget::Ranching {
                animal_id,
                target_item_id,
            },
            target_quantity,
            duration_hours_cap: None,
            slot_override: None,
            compost_override: None,
            water_override: None,
            automated_override: None,
            loadout_override: None,
            use_treats: true,
            assume_infinite_inputs: true,
        }
    }

    pub fn with_demand_id(mut self, id: impl Into<String>) -> Self {
        self.demand_id = id.into();
        self
    }

    pub fn with_slot_override(mut self, count: usize) -> Self {
        self.slot_override = Some(count);
        self
    }

    pub fn with_duration_hours(mut self, hours: f64) -> Self {
        self.duration_hours_cap = Some(hours);
        self
    }

    pub fn with_compost(mut self, compost_item_id: Option<String>) -> Self {
        self.compost_override = Some(compost_item_id);
        self
    }

    pub fn with_water(mut self, watered: bool) -> Self {
        self.water_override = Some(watered);
        self
    }

    pub fn with_automated(mut self, automated: bool) -> Self {
        self.automated_override = Some(automated);
        self
    }

    pub fn with_use_treats(mut self, use_treats: bool) -> Self {
        self.use_treats = use_treats;
        self
    }

    pub fn with_assume_infinite_inputs(mut self, assume_infinite: bool) -> Self {
        self.assume_infinite_inputs = assume_infinite;
        self
    }

    pub fn with_loadout(mut self, loadout: SkillLoadout) -> Self {
        self.loadout_override = Some(loadout);
        self
    }
}

/// Identifies an allocated passive slot (Farming plot, Grain Mill, or Ranching land/enclosure).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PassiveSlotRef {
    FarmingPlot {
        plot_id: String,
        category_id: String,
    },
    GrainMill {
        mill_id: String,
    },
    RanchingEnclosure {
        land_id: String,
        enclosure_id: String,
        animal_limit: u32,
    },
}

impl PassiveSlotRef {
    fn slot_key(&self) -> String {
        match self {
            Self::FarmingPlot { plot_id, .. } => format!("farm_plot:{plot_id}"),
            Self::GrainMill { mill_id } => format!("grain_mill:{mill_id}"),
            Self::RanchingEnclosure { land_id, .. } => format!("ranch_land:{land_id}"),
        }
    }
}

/// Resolved per-slot configuration inside a [`PassiveAllocation`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassiveSlotDetail {
    pub slot: PassiveSlotRef,
    /// Farming: effective auto-harvest enabled (`auto_harvest && automation_requirements met`).
    pub auto_harvest: bool,
    /// Farming: effective auto-plant enabled (`auto_plant && automation_requirements met`).
    pub auto_plant: bool,
    /// Farming: effective auto-compost enabled (`auto_compost && automation_requirements met`).
    pub auto_compost: bool,
    /// Farming: effective auto-water enabled (`free_auto_water || (auto_water && automation_requirements met)`).
    pub auto_water: bool,
    /// Farming: whether `FreeAutoWateringRequirements` are met (0 automation cost for watering).
    pub free_auto_water: bool,
    /// Farming: whether the plot is watered on manual check-ins / planting.
    pub watered: bool,
    /// Farming: compost item applied when planting (if category supports compost).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compost_item_id: Option<String>,
    /// Ranching: whether dead animals are automatically rebought.
    pub auto_buy: bool,
    /// Ranching: active `RanchingEnclosureUpgrade` IDs installed on this land.
    #[serde(default)]
    pub active_upgrades: BTreeSet<String>,
    /// True if allocating this slot displaced an active global buff (`BonusesWhenGrown` or `GlobalBonuses`).
    pub displaces_global_buff: bool,
}

/// Allocated slots and wave scheduling for a single [`PassiveDemand`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PassiveAllocation {
    pub demand: PassiveDemand,
    pub assigned_slots: Vec<PassiveSlotDetail>,
    /// `0` runs concurrently from `t = 0`; higher waves run sequentially after the previous wave completes
    /// (used when demands share the single Grain Mill or outnumber unlocked slots).
    pub sequential_wave: usize,
    /// Deterministic expected wall-clock hours for this demand under the planned slots & schedule.
    pub estimated_wall_hours: f64,
}

/// A global buff displaced from a Farming plot (`BonusesWhenGrown`) or Ranching land (`GlobalBonuses`)
/// when `displace_global_buffs = true` dedicates that slot to a supply-chain demand.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplacedGlobalBonus {
    pub source_kind: ModifierSourceKind,
    /// Farming plot ID or Ranching land ID that was displaced.
    pub slot_id: String,
    /// Displaced `FarmingRecipe` ID or `RanchingAnimal` ID.
    pub target_id: String,
    /// Displaced `RanchingAnimalVariant` ID (for Ranching global buffs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant_id: Option<String>,
    pub display_name: String,
    pub bonuses: ModifierBundle,
    /// Effective multiplier that was active prior to displacement (`1.0` for grown/Ranching,
    /// or `PercentBonusesWhileGrowing` for growing Farming buff crops).
    pub multiplier: f64,
}

/// Complete integer slot partition plan produced by [`partition_passive_slots`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlotPartitionPlan {
    pub allocations: Vec<PassiveAllocation>,
    pub schedule: AfkSchedule,
    pub displace_global_buffs: bool,
    pub displaced_global_bonuses: Vec<DisplacedGlobalBonus>,
    pub displaced_farming_plots: BTreeSet<String>,
    pub displaced_ranching_lands: BTreeSet<String>,
    pub estimated_passive_wall_hours: f64,
    pub warnings: Vec<String>,
}

impl SlotPartitionPlan {
    pub fn allocation_for(&self, demand_id: &str) -> Option<&PassiveAllocation> {
        self.allocations
            .iter()
            .find(|a| a.demand.demand_id == demand_id)
    }

    /// Propagates all displaced Farming plots & Ranching lands into an active skill's [`ModifierContext`]
    /// so `aggregate_stats` excludes only their `BonusesWhenGrown` / `GlobalBonuses` (never wiping out
    /// non-displaced buff slots even if `profile.{farming,ranching}.displace_global_buffs == true`).
    pub fn apply_displacements_to_context(&self, ctx: &mut ModifierContext) {
        ctx.displace_global_buffs = Some(false);
        ctx.displaced_farming_plots
            .extend(self.displaced_farming_plots.iter().cloned());
        ctx.displaced_ranching_lands
            .extend(self.displaced_ranching_lands.iter().cloned());
    }
}

/// Complete outcome of a single stochastic passive trial produced by [`simulate_passive_trial`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PassiveTrialOutcome {
    /// Total passive wall-clock bottleneck hours across all concurrent/sequential passive allocations.
    pub passive_wall_hours: f64,
    /// Minimal active interaction overhead hours for manual (non-automated) check-in operations.
    pub active_overhead_hours: f64,
    /// Primary demanded products produced (item ID -> quantity).
    pub products: BTreeMap<String, u64>,
    /// Secondary co-products / byproducts produced (item ID -> quantity).
    pub byproducts: BTreeMap<String, u64>,
    /// Direct Gold Pieces spent (seeds/animal currency costs, enclosure repair GP fees, automation GP).
    pub direct_gp_cost: u64,
    /// Total XP gained by skill ID (`MelvorBase:Farming`, `MelvorBase:Ranching`).
    pub xp_by_skill: BTreeMap<String, f64>,
    /// Displaced Farming `BonusesWhenGrown` / Ranching `GlobalBonuses` for upstream chain-solver stat removal.
    pub displaced_global_bonuses: Vec<DisplacedGlobalBonus>,
    /// Consumed seeds, Grain Mill ingredients, Ranching feed (`Eats`), `Treats`, purchase items, and repair items.
    pub ingredients_consumed: BTreeMap<String, u64>,
    /// Automation items consumed (e.g. `MelvorBase:Wine` for Farmhand auto-plant/harvest/compost/water).
    pub automation_items_consumed: BTreeMap<String, u64>,
    /// Compost items consumed across Farming lifecycles (post-`CompostPreservationChance`).
    pub compost_consumed: BTreeMap<String, u64>,
    /// Farming & Ranching toolbelt/potion consumables consumed via `ConsumesOn` triggers
    /// (`FarmingPotion*`, `SuperFarmingPotion*`, `*Scarecrow`, `PoisonPod`, `FirefliesinaJarFarming`,
    /// `GiantHoneycomb`), post-`Toolbelt::PreservationChance`.
    #[serde(default)]
    pub consumables_consumed: BTreeMap<String, u64>,
    /// All direct currencies spent (currency ID -> quantity).
    pub currencies_consumed: BTreeMap<String, u64>,
    /// Harvest/craft/production cycle counts keyed by `demand_id`.
    pub harvests_completed: BTreeMap<String, u64>,
    /// Ranching adult variant rolls keyed by `RanchingAnimalVariant` ID.
    pub variant_rolls: BTreeMap<String, u64>,
    /// Wall-clock completion hours keyed by `demand_id`.
    pub demand_wall_hours: BTreeMap<String, f64>,
    /// Displaced Farming plot IDs (directly pluggable into `ModifierContext::displaced_farming_plots`).
    pub displaced_farming_plots: BTreeSet<String>,
    /// Displaced Ranching land IDs (directly pluggable into `ModifierContext::displaced_ranching_lands`).
    pub displaced_ranching_lands: BTreeSet<String>,
    /// Non-fatal diagnostic warnings emitted during planning or simulation.
    pub warnings: Vec<String>,
}

impl PassiveTrialOutcome {
    /// Propagates all displaced Farming plots & Ranching lands into an active skill's [`ModifierContext`]
    /// so `aggregate_stats` removes only those displaced bonuses from active skill calculations.
    pub fn apply_displacements_to_context(&self, ctx: &mut ModifierContext) {
        ctx.displace_global_buffs = Some(false);
        ctx.displaced_farming_plots
            .extend(self.displaced_farming_plots.iter().cloned());
        ctx.displaced_ranching_lands
            .extend(self.displaced_ranching_lands.iter().cloned());
    }
}

// ==================== AFK Schedule & Offline Cap Helpers ====================

fn effective_offline_cap_hours(schedule: &AfkSchedule, profile: &PlayerProfile) -> Option<f64> {
    let sched_cap = match schedule {
        AfkSchedule::SingleWindow {
            offline_cap_hours, ..
        } => *offline_cap_hours,
        AfkSchedule::Continuous | AfkSchedule::Repeating(_) => None,
    };
    sched_cap
        .or(profile.offline_cap_hours)
        .filter(|c| c.is_finite() && *c > 0.0)
}

/// Returns the earliest check-in timestamp `>= ready_hours` under `schedule` (or `ready_hours + manual_lag_hours`
/// in `Continuous` mode).
fn next_checkin_at_or_after(
    ready_hours: f64,
    schedule: &AfkSchedule,
    manual_lag_hours: f64,
) -> f64 {
    if !ready_hours.is_finite() {
        return f64::INFINITY;
    }
    let ready = ready_hours.max(0.0);
    match schedule {
        AfkSchedule::Continuous => ready + manual_lag_hours.max(0.0),
        AfkSchedule::SingleWindow { hours, .. } => {
            if !hours.is_finite() || *hours <= 0.0 {
                return ready + manual_lag_hours.max(0.0);
            }
            if ready <= TIME_EPS {
                return 0.0;
            }
            let k = ((ready - TIME_EPS) / *hours).ceil().max(1.0);
            k * *hours
        }
        AfkSchedule::Repeating(blocks) => {
            let cycle: f64 = blocks
                .iter()
                .copied()
                .filter(|b| b.is_finite() && *b > 0.0)
                .sum();
            if cycle <= 0.0 {
                return ready + manual_lag_hours.max(0.0);
            }
            if ready <= TIME_EPS {
                return 0.0;
            }
            let valid_blocks: Vec<f64> = blocks
                .iter()
                .copied()
                .filter(|b| b.is_finite() && *b > 0.0)
                .collect();
            let k = ((ready - TIME_EPS) / cycle).floor().max(0.0);
            let rem = ready - k * cycle;
            let mut acc = 0.0;
            for &b in &valid_blocks {
                acc += b;
                if acc >= rem - TIME_EPS {
                    return k * cycle + acc;
                }
            }
            (k + 1.0) * cycle
        }
    }
}

/// Returns the strictly next check-in timestamp `> current_hours` under `schedule`.
/// In `Continuous` mode, returns `None` (no fixed periodic check-in windows).
fn next_strict_scheduled_checkin(current_hours: f64, schedule: &AfkSchedule) -> Option<f64> {
    match schedule {
        AfkSchedule::Continuous => None,
        AfkSchedule::SingleWindow { hours, .. } => {
            if !hours.is_finite() || *hours <= 0.0 {
                return None;
            }
            let k = ((current_hours + TIME_EPS) / *hours).floor().max(0.0) + 1.0;
            Some(k * *hours)
        }
        AfkSchedule::Repeating(blocks) => {
            let valid_blocks: Vec<f64> = blocks
                .iter()
                .copied()
                .filter(|b| b.is_finite() && *b > 0.0)
                .collect();
            let cycle: f64 = valid_blocks.iter().sum();
            if cycle <= 0.0 {
                return None;
            }
            let k = ((current_hours + TIME_EPS) / cycle).floor().max(0.0);
            let rem = current_hours - k * cycle;
            let mut acc = 0.0;
            for &b in &valid_blocks {
                acc += b;
                if acc > rem + TIME_EPS {
                    return Some(k * cycle + acc);
                }
            }
            Some((k + 1.0) * cycle + valid_blocks[0])
        }
    }
}

/// Advances a passive timer of active duration `duration_hours` starting at wall-clock `start_hours`,
/// honoring any offline progress cap (`offline_cap_hours`) across scheduled AFK windows.
fn advance_passive_timer(
    start_hours: f64,
    duration_hours: f64,
    schedule: &AfkSchedule,
    offline_cap: Option<f64>,
) -> f64 {
    if duration_hours <= 0.0 {
        return start_hours;
    }
    let Some(cap) = offline_cap.filter(|c| c.is_finite() && *c > 0.0) else {
        return start_hours + duration_hours;
    };

    match schedule {
        AfkSchedule::Continuous => start_hours + duration_hours,
        AfkSchedule::SingleWindow { hours, .. } => {
            if !hours.is_finite() || *hours <= 0.0 || cap >= *hours - TIME_EPS {
                return start_hours + duration_hours;
            }
            let mut remaining = duration_hours;
            let win_idx = (start_hours / *hours).floor().max(0.0);
            let w_start = win_idx * *hours;
            let active_end = w_start + cap;
            let pos = start_hours;
            let avail = (active_end - pos).max(0.0);
            if remaining <= avail + TIME_EPS {
                return pos + remaining;
            }
            remaining -= avail;
            let next_w_start = w_start + *hours;
            let full_wins = ((remaining - TIME_EPS) / cap).floor().max(0.0);
            remaining -= full_wins * cap;
            next_w_start + full_wins * *hours + remaining
        }
        AfkSchedule::Repeating(blocks) => {
            let valid_blocks: Vec<f64> = blocks
                .iter()
                .copied()
                .filter(|b| b.is_finite() && *b > 0.0)
                .collect();
            if valid_blocks.is_empty() || valid_blocks.iter().all(|&b| cap >= b - TIME_EPS) {
                return start_hours + duration_hours;
            }
            let cycle: f64 = valid_blocks.iter().sum();
            let active_per_cycle: f64 = valid_blocks.iter().map(|&b| b.min(cap)).sum();
            if active_per_cycle <= 0.0 {
                return f64::INFINITY;
            }

            let mut remaining = duration_hours;
            let mut k = (start_hours / cycle).floor().max(0.0);
            let mut pos = start_hours;

            // Locate starting block within cycle `k`
            let rem_in_cycle = start_hours - k * cycle;
            let mut acc = 0.0;
            let mut block_idx = 0usize;
            for (i, &b) in valid_blocks.iter().enumerate() {
                if rem_in_cycle < acc + b - TIME_EPS {
                    block_idx = i;
                    break;
                }
                acc += b;
                if i + 1 == valid_blocks.len() {
                    k += 1.0;
                    acc = 0.0;
                    block_idx = 0;
                }
            }

            // Finish partial current cycle first
            while block_idx < valid_blocks.len() {
                let b = valid_blocks[block_idx];
                let w_start = k * cycle + acc;
                let active_end = w_start + b.min(cap);
                let avail = (active_end - pos).max(0.0);
                if remaining <= avail + TIME_EPS {
                    return pos + remaining;
                }
                remaining -= avail;
                acc += b;
                pos = k * cycle + acc;
                block_idx += 1;
            }

            // Fast-forward full cycles
            k += 1.0;
            let full_cycles = ((remaining - TIME_EPS) / active_per_cycle).floor().max(0.0);
            remaining -= full_cycles * active_per_cycle;
            k += full_cycles;
            pos = k * cycle;
            acc = 0.0;

            for &b in &valid_blocks {
                let w_start = k * cycle + acc;
                let active_end = w_start + b.min(cap);
                let avail = (active_end - pos).max(0.0);
                if remaining <= avail + TIME_EPS {
                    return pos + remaining;
                }
                remaining -= avail;
                acc += b;
                pos = k * cycle + acc;
            }
            pos
        }
    }
}

// ==================== Global Buff Inspection Helpers ====================

fn detect_farming_plot_global_buff(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    plot_id: &str,
) -> Option<DisplacedGlobalBonus> {
    let assignment = profile.farming.plot_assignments.get(plot_id)?;
    let recipe_id = assignment.recipe_id.as_deref()?;
    let recipe = catalog.farming_recipes.get(recipe_id)?;
    let bonuses = recipe.bonuses_when_grown.as_ref()?;
    if bonuses.global.is_empty() && bonuses.component.is_empty() && bonuses.combat_effect.is_empty()
    {
        return None;
    }
    let mult = if assignment.providing_bonuses {
        1.0
    } else {
        let mut plot_ctx = ModifierContext::for_skill("MelvorBase:Farming")
            .with_farming_plot(plot_id)
            .with_recipe(recipe_id)
            .with_category(&recipe.category)
            .with_time_weather(profile.time_weather.clone())
            .with_displace_global_buffs(true);
        plot_ctx.farming_watered = assignment.auto_water;
        plot_ctx.farming_compost_item_id = assignment.compost_item_id.clone();
        let loadout = profile.loadout_for_skill("MelvorBase:Farming");
        let stats = aggregate_stats(catalog, profile, &loadout, &plot_ctx);
        stats
            .component_value("MelvorBase:FarmingAction", "PercentBonusesWhileGrowing")
            .max(0.0)
    };
    if mult <= 0.0 {
        return None;
    }
    Some(DisplacedGlobalBonus {
        source_kind: ModifierSourceKind::FarmingGrown,
        slot_id: plot_id.to_string(),
        target_id: recipe.id.clone(),
        variant_id: None,
        display_name: recipe.display_name.clone(),
        bonuses: bonuses.clone(),
        multiplier: mult,
    })
}

fn detect_ranching_land_global_buffs(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    land_id: &str,
) -> Vec<DisplacedGlobalBonus> {
    let Some(enc) = profile.ranching.enclosures.get(land_id) else {
        return Vec::new();
    };
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut displaced = Vec::new();
    for slot in &enc.animals {
        if slot.count == 0 {
            continue;
        }
        let variant_id = slot.variant_id.as_deref().or_else(|| {
            catalog
                .ranching_animals
                .get(&slot.animal_id)
                .and_then(|a| a.base_variant.as_deref())
        });
        let Some(vid) = variant_id else {
            continue;
        };
        if !seen.insert((slot.animal_id.clone(), vid.to_string())) {
            continue;
        }
        if let Some(variant) = catalog.ranching_animal_variants.get(vid)
            && let Some(global_bonuses) = &variant.global_bonuses
            && (!global_bonuses.global.is_empty()
                || !global_bonuses.component.is_empty()
                || !global_bonuses.combat_effect.is_empty())
        {
            displaced.push(DisplacedGlobalBonus {
                source_kind: ModifierSourceKind::RanchingGlobal,
                slot_id: land_id.to_string(),
                target_id: slot.animal_id.clone(),
                variant_id: Some(variant.id.clone()),
                display_name: variant.display_name.clone(),
                bonuses: global_bonuses.clone(),
                multiplier: 1.0,
            });
        }
    }
    displaced
}

// ==================== Farming Stat Computation ====================

#[derive(Debug, Clone)]
struct ComputedFarmingStats {
    grow_hours: f64,
    regrow_hours: f64,
    grown_hours: f64,
    regrows: u32,
    product_qty: u64,
    doubling_chance: f64,
    preservation_chance: f64,
    compost_preservation_chance: f64,
    item_costs: Vec<(String, u64)>,
    currency_costs: Vec<(String, u64)>,
    auto_item_costs: Vec<(String, u64)>,
    auto_currency_costs: Vec<(String, u64)>,
    xp_per_harvest: f64,
}

#[allow(clippy::too_many_arguments)]
fn compute_farming_plot_stats(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    recipe: &FarmingRecipe,
    category: &FarmingCategory,
    plot_id: &str,
    watered: bool,
    compost_item_id: Option<&str>,
    displaced_farming_plots: &BTreeSet<String>,
    displaced_ranching_lands: &BTreeSet<String>,
) -> ComputedFarmingStats {
    let mut ctx = ModifierContext::for_skill("MelvorBase:Farming")
        .with_farming_plot(plot_id)
        .with_recipe(&recipe.id)
        .with_category(&recipe.category)
        .with_time_weather(profile.time_weather.clone())
        .with_displace_global_buffs(false);
    ctx.farming_watered = watered && category.can_water;
    ctx.suppress_profile_compost = true;
    ctx.farming_compost_item_id = if category.can_compost {
        compost_item_id.map(str::to_string)
    } else {
        None
    };
    ctx.displaced_farming_plots = displaced_farming_plots.clone();
    ctx.displaced_ranching_lands = displaced_ranching_lands.clone();
    populate_profile_bonus_events(&mut ctx, profile, Some("MelvorBase:Farming"));

    let stats = aggregate_stats(catalog, profile, loadout, &ctx);

    let flat_interval = stats.component_value("MelvorBase:FarmingAction", "FlatInterval");
    let pct_interval = stats.component_value("MelvorBase:FarmingAction", "PercentInterval");
    let grow_ms = combine_group_a(recipe.base_interval, flat_interval, pct_interval)
        .floor()
        .max(TICK_INTERVAL_MS);
    let regrow_ms = if recipe.regrow_interval > 0.0 {
        combine_group_a(recipe.regrow_interval, flat_interval, pct_interval)
            .floor()
            .max(TICK_INTERVAL_MS)
    } else {
        0.0
    };
    let grown_ms = if recipe.grown_interval > 0.0 {
        recipe.grown_interval.max(TICK_INTERVAL_MS)
    } else {
        0.0
    };
    let flat_regrows = stats.component_value("MelvorBase:FarmingAction", "FlatRegrows");
    let regrows = ((recipe.regrows as f64) + flat_regrows).max(0.0) as u32;

    let disease_value = if category.attracts_disease {
        recipe.disease_value_adjuster + category.disease_value_adjuster
    } else {
        0.0
    };
    let pest_value = if category.attracts_pests {
        recipe.pest_value_adjuster + category.pest_value_adjuster
    } else {
        0.0
    };
    let disease_prot = stats.component_value("MelvorBase:FarmingAction", "FlatDiseaseProtection");
    let pest_prot = stats.component_value("MelvorBase:FarmingAction", "FlatPestProtection");
    let qty_adj =
        1.0 - ((pest_value - pest_prot).max(0.0) + (disease_value - disease_prot).max(0.0)) / 100.0;

    let flat_prod = stats.component_value("MelvorBase:FarmingAction", "FlatProductQuantity");
    let pct_prod = stats.component_value("MelvorBase:FarmingAction", "PercentProductQuantity");
    let product_qty = if recipe.bonuses_when_grown.is_some() {
        0
    } else {
        (((recipe.product.quantity as f64 + flat_prod) * (1.0 + pct_prod) * qty_adj) as i64).max(1)
            as u64
    };

    let pct_ing = stats.component_value("MelvorBase:FarmingAction", "PercentIngredientCost");
    let item_costs = recipe
        .ingredients
        .items
        .iter()
        .map(|i| {
            let q = ((i.quantity as f64 * (1.0 + pct_ing)) as i64).max(1) as u64;
            (i.item_id.clone(), q)
        })
        .collect();
    let currency_costs = recipe
        .ingredients
        .currencies
        .iter()
        .map(|c| {
            let q = ((c.quantity as f64 * (1.0 + pct_ing)) as i64).max(1) as u64;
            (c.currency_id.clone(), q)
        })
        .collect();

    let flat_auto = stats.component_value("MelvorBase:FarmingAction", "FlatAutomationCost");
    let pct_auto = stats.component_value("MelvorBase:FarmingAction", "PercentAutomationCost");
    let auto_item_costs = recipe
        .automation_costs
        .items
        .iter()
        .map(|i| {
            let q =
                (((i.quantity as f64 + flat_auto) * (1.0 + pct_auto)).ceil() as i64).max(0) as u64;
            (i.item_id.clone(), q)
        })
        .collect();
    let auto_currency_costs = recipe
        .automation_costs
        .currencies
        .iter()
        .map(|c| {
            let q =
                (((c.quantity as f64 + flat_auto) * (1.0 + pct_auto)).ceil() as i64).max(0) as u64;
            (c.currency_id.clone(), q)
        })
        .collect();

    ComputedFarmingStats {
        grow_hours: grow_ms / 3_600_000.0,
        regrow_hours: regrow_ms / 3_600_000.0,
        grown_hours: grown_ms / 3_600_000.0,
        regrows,
        product_qty,
        doubling_chance: stats.component_value("MelvorBase:FarmingAction", "DoublingChance"),
        preservation_chance: stats
            .component_value("MelvorBase:FarmingAction", "PreservationChance"),
        compost_preservation_chance: stats
            .component_value("MelvorBase:FarmingAction", "CompostPreservationChance"),
        item_costs,
        currency_costs,
        auto_item_costs,
        auto_currency_costs,
        xp_per_harvest: stats
            .compute_xp_to_add(recipe.base_experience)
            .final_value
            .max(0.0),
    }
}

fn resolve_farming_slot_detail(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    demand: &PassiveDemand,
    recipe: &FarmingRecipe,
    category: &FarmingCategory,
    plot_id: &str,
    displaces_global_buff: bool,
) -> PassiveSlotDetail {
    let assignment = profile.farming.plot_assignments.get(plot_id);
    let can_automate = recipe.automation_requirements.is_empty()
        || evaluate_requirements(&recipe.automation_requirements, profile, catalog).is_unlocked();
    let free_auto_water = !recipe.free_auto_watering_requirements.is_empty()
        && evaluate_requirements(&recipe.free_auto_watering_requirements, profile, catalog)
            .is_unlocked();

    let raw_compost = match &demand.compost_override {
        Some(ov) => ov.clone(),
        None => assignment
            .and_then(|a| a.compost_item_id.clone())
            .or_else(|| profile.farming.default_compost_item.clone()),
    };
    let compost_item_id = if category.can_compost {
        raw_compost.filter(|cid| {
            catalog
                .items
                .get(cid)
                .is_some_and(|item| item.capabilities.compost.is_some())
        })
    } else {
        None
    };

    let watered = if category.can_water {
        demand
            .water_override
            .unwrap_or(profile.farming.default_water_plots)
    } else {
        false
    };

    let (auto_harvest, auto_plant, auto_compost, auto_water) = match demand.automated_override {
        Some(true) => (
            can_automate,
            can_automate,
            can_automate && compost_item_id.is_some(),
            watered && (free_auto_water || can_automate),
        ),
        Some(false) => (false, false, false, watered && free_auto_water),
        None => {
            let def = FarmingPlotAssignment::default();
            let a = assignment.unwrap_or(&def);
            (
                can_automate && a.auto_harvest,
                can_automate && a.auto_plant,
                can_automate && a.auto_compost && compost_item_id.is_some(),
                watered && (free_auto_water || (can_automate && a.auto_water)),
            )
        }
    };

    PassiveSlotDetail {
        slot: PassiveSlotRef::FarmingPlot {
            plot_id: plot_id.to_string(),
            category_id: category.id.clone(),
        },
        auto_harvest,
        auto_plant,
        auto_compost,
        auto_water,
        free_auto_water,
        watered,
        compost_item_id,
        auto_buy: false,
        active_upgrades: BTreeSet::new(),
        displaces_global_buff,
    }
}

/// Deterministic wall-clock hours for a Farming demand across potentially heterogeneous plots
/// (handling mixed automation, partial automation `init_stats` vs `replant_stats`, regrows, and check-ins).
#[allow(clippy::too_many_arguments)]
fn estimate_farming_demand_hours(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    demand: &PassiveDemand,
    recipe: &FarmingRecipe,
    category: &FarmingCategory,
    slots: &[PassiveSlotDetail],
    schedule: &AfkSchedule,
    displaced_farming_plots: &BTreeSet<String>,
    displaced_ranching_lands: &BTreeSet<String>,
) -> f64 {
    if slots.is_empty() {
        return f64::INFINITY;
    }
    if let Some(cap) = demand.duration_hours_cap
        && (demand.target_quantity == 0 || cap <= 0.0)
    {
        return cap.max(0.0);
    }
    if demand.target_quantity == 0 {
        return demand.duration_hours_cap.map(|c| c.max(0.0)).unwrap_or(0.0);
    }
    if recipe.bonuses_when_grown.is_some() {
        return demand
            .duration_hours_cap
            .map(|c| c.max(0.0))
            .unwrap_or(f64::INFINITY);
    }

    let loadout = demand
        .loadout_override
        .clone()
        .unwrap_or_else(|| profile.loadout_for_skill("MelvorBase:Farming"));
    let offline_cap = effective_offline_cap_hours(schedule, profile);
    let lag = profile.farming.manual_checkin_lag_hours;

    struct EstPlot {
        detail: PassiveSlotDetail,
        init_stats: ComputedFarmingStats,
        replant_stats: ComputedFarmingStats,
        using_init: bool,
        regrows_left: u32,
        next_t: f64,
    }

    let mut plots: Vec<EstPlot> = Vec::with_capacity(slots.len());
    for slot in slots {
        let PassiveSlotRef::FarmingPlot { plot_id, .. } = &slot.slot else {
            continue;
        };
        let init_stats = compute_farming_plot_stats(
            catalog,
            profile,
            &loadout,
            recipe,
            category,
            plot_id,
            slot.watered,
            slot.compost_item_id.as_deref(),
            displaced_farming_plots,
            displaced_ranching_lands,
        );
        let replant_stats = compute_farming_plot_stats(
            catalog,
            profile,
            &loadout,
            recipe,
            category,
            plot_id,
            slot.auto_water,
            if slot.auto_compost {
                slot.compost_item_id.as_deref()
            } else {
                None
            },
            displaced_farming_plots,
            displaced_ranching_lands,
        );
        let ready = advance_passive_timer(0.0, init_stats.grow_hours, schedule, offline_cap);
        let first_t = if slot.auto_harvest {
            ready
        } else {
            next_checkin_at_or_after(ready, schedule, lag)
        };
        plots.push(EstPlot {
            detail: slot.clone(),
            regrows_left: init_stats.regrows,
            init_stats,
            replant_stats,
            using_init: true,
            next_t: first_t,
        });
    }
    if plots.is_empty() {
        return f64::INFINITY;
    }

    let target = demand.target_quantity as f64;
    let mut produced = 0.0_f64;
    let mut last_t = 0.0_f64;
    let mut steps = 0usize;

    while produced + TIME_EPS < target && steps < MAX_PASSIVE_EVENTS {
        let Some((idx, ev_t)) = plots
            .iter()
            .enumerate()
            .map(|(i, p)| (i, p.next_t))
            .filter(|(_, t)| t.is_finite())
            .min_by(|(_, a), (_, b)| a.total_cmp(b))
        else {
            return f64::INFINITY;
        };
        if ev_t > MAX_PASSIVE_WALL_HOURS {
            return demand
                .duration_hours_cap
                .map(|c| c.max(0.0))
                .unwrap_or(f64::INFINITY);
        }
        steps += 1;
        last_t = ev_t;
        let p = &mut plots[idx];
        let st = if p.using_init {
            &p.init_stats
        } else {
            &p.replant_stats
        };
        produced += (st.product_qty as f64) * (1.0 + st.doubling_chance);
        if produced + TIME_EPS >= target {
            break;
        }
        if p.regrows_left > 0 {
            p.regrows_left -= 1;
            let ready = advance_passive_timer(ev_t, st.regrow_hours, schedule, offline_cap);
            p.next_t = if p.detail.auto_harvest {
                ready
            } else {
                next_checkin_at_or_after(ready, schedule, lag)
            };
        } else {
            let (replant_t, is_auto) = if !p.detail.auto_harvest {
                (ev_t, false)
            } else if p.detail.auto_plant {
                (ev_t, true)
            } else {
                (next_checkin_at_or_after(ev_t, schedule, lag), false)
            };
            p.using_init = !is_auto;
            let nst = if p.using_init {
                &p.init_stats
            } else {
                &p.replant_stats
            };
            p.regrows_left = nst.regrows;
            let ready = advance_passive_timer(replant_t, nst.grow_hours, schedule, offline_cap);
            p.next_t = if p.detail.auto_harvest {
                ready
            } else {
                next_checkin_at_or_after(ready, schedule, lag)
            };
        }
    }

    if produced + TIME_EPS < target {
        return demand
            .duration_hours_cap
            .map(|c| c.max(0.0))
            .unwrap_or(f64::INFINITY);
    }

    match demand.duration_hours_cap {
        Some(cap) => last_t.min(cap.max(0.0)),
        None => last_t,
    }
}

// ==================== Grain Mill Stat Computation ====================

#[derive(Debug, Clone)]
struct ComputedGrainMillStats {
    interval_hours: f64,
    product_qty: u64,
    item_costs: Vec<(String, u64)>,
    currency_costs: Vec<(String, u64)>,
    xp_per_action: f64,
    max_stack: u64,
}

fn compute_grain_mill_stats(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    recipe: &GrainMillRecipe,
    displaced_farming_plots: &BTreeSet<String>,
    displaced_ranching_lands: &BTreeSet<String>,
) -> ComputedGrainMillStats {
    let mut ctx = ModifierContext::for_skill("MelvorBase:Farming")
        .with_recipe(&recipe.id)
        .with_time_weather(profile.time_weather.clone())
        .with_displace_global_buffs(false);
    ctx.component_ref = Some(ComponentRef {
        entity: "MelvorBase:Farming".to_string(),
        component: "GrainMill".to_string(),
    });
    if let Some(cat) = &recipe.category {
        ctx.category_id = Some(cat.clone());
    }
    ctx.displaced_farming_plots = displaced_farming_plots.clone();
    ctx.displaced_ranching_lands = displaced_ranching_lands.clone();
    populate_profile_bonus_events(&mut ctx, profile, Some("MelvorBase:Farming"));

    let stats = aggregate_stats(catalog, profile, loadout, &ctx);

    let flat_interval = stats.component_value("MelvorBase:GrainMill", "FlatInterval");
    let pct_interval = stats.component_value("MelvorBase:GrainMill", "PercentInterval");
    let interval_ms = combine_group_a(BASE_GRAIN_MILL_INTERVAL_MS, flat_interval, pct_interval)
        .floor()
        .max(TICK_INTERVAL_MS);

    let flat_prod = stats.component_value("MelvorBase:GrainMill", "FlatProductQuantity");
    let pct_prod = stats.component_value("MelvorBase:GrainMill", "PercentProductQuantity");
    let product_qty =
        (((recipe.product.quantity as f64 + flat_prod) * (1.0 + pct_prod)) as i64).max(1) as u64;

    let pct_ing = stats.component_value("MelvorBase:GrainMill", "PercentIngredientCost");
    let item_costs = recipe
        .ingredients
        .items
        .iter()
        .map(|i| {
            let q = ((i.quantity as f64 * (1.0 + pct_ing)) as i64).max(1) as u64;
            (i.item_id.clone(), q)
        })
        .collect();
    let currency_costs = recipe
        .ingredients
        .currencies
        .iter()
        .map(|c| {
            let q = ((c.quantity as f64 * (1.0 + pct_ing)) as i64).max(1) as u64;
            (c.currency_id.clone(), q)
        })
        .collect();

    let max_stack = (BASE_GRAIN_MILL_MAX_STACK
        + stats.component_value("MelvorBase:GrainMillInventory", "FlatMaxStackQuantity"))
    .max(1.0) as u64;

    ComputedGrainMillStats {
        interval_hours: interval_ms / 3_600_000.0,
        product_qty,
        item_costs,
        currency_costs,
        xp_per_action: stats
            .compute_xp_to_add(recipe.base_experience)
            .final_value
            .max(0.0),
        max_stack,
    }
}

fn estimate_grain_mill_demand_hours(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    demand: &PassiveDemand,
    recipe: &GrainMillRecipe,
    schedule: &AfkSchedule,
    displaced_farming_plots: &BTreeSet<String>,
    displaced_ranching_lands: &BTreeSet<String>,
) -> f64 {
    if let Some(cap) = demand.duration_hours_cap
        && demand.target_quantity == 0
    {
        return cap.max(0.0);
    }
    if demand.target_quantity == 0 {
        return 0.0;
    }
    let loadout = demand
        .loadout_override
        .clone()
        .unwrap_or_else(|| profile.loadout_for_skill("MelvorBase:Farming"));
    let gm = compute_grain_mill_stats(
        catalog,
        profile,
        &loadout,
        recipe,
        displaced_farming_plots,
        displaced_ranching_lands,
    );
    // Per DLL `FarmingGrainMillComponent.GrainTimerFiredHandler`: no Doubling or Preservation rolls.
    let expected_prod = gm.product_qty.max(1) as f64;
    let crafts = ((demand.target_quantity as f64) / expected_prod)
        .ceil()
        .max(1.0) as u64;
    let offline_cap = effective_offline_cap_hours(schedule, profile);
    let lag = profile.farming.manual_checkin_lag_hours;

    // Max crafts per full hopper limited by `GrainMillInventory` max stack
    let crafts_per_batch = gm
        .item_costs
        .iter()
        .filter(|(_, q)| *q > 0)
        .map(|(_, q)| (gm.max_stack / *q).max(1))
        .min()
        .unwrap_or(u64::MAX);

    let mut t = 0.0;
    let mut rem = crafts;
    let mut hopper_crafts = crafts_per_batch;
    let mut next_checkin = next_strict_scheduled_checkin(0.0, schedule).unwrap_or(f64::INFINITY);
    let mut steps = 0usize;
    while rem > 0 && steps < MAX_PASSIVE_EVENTS {
        steps += 1;
        if hopper_crafts == 0 {
            t = next_checkin_at_or_after(t, schedule, lag);
            hopper_crafts = crafts_per_batch;
            next_checkin = next_strict_scheduled_checkin(t, schedule).unwrap_or(f64::INFINITY);
        }
        let next_t = advance_passive_timer(t, gm.interval_hours, schedule, offline_cap);
        if next_checkin < next_t - TIME_EPS {
            if hopper_crafts < crafts_per_batch {
                hopper_crafts = crafts_per_batch;
            }
            next_checkin =
                next_strict_scheduled_checkin(next_checkin, schedule).unwrap_or(f64::INFINITY);
            continue;
        }
        t = next_t;
        hopper_crafts = hopper_crafts.saturating_sub(1);
        rem -= 1;
        if rem > 0 && next_checkin <= t + TIME_EPS {
            if hopper_crafts < crafts_per_batch {
                hopper_crafts = crafts_per_batch;
            }
            next_checkin = next_strict_scheduled_checkin(t, schedule).unwrap_or(f64::INFINITY);
        }
    }
    match demand.duration_hours_cap {
        Some(cap) => t.min(cap.max(0.0)),
        None => t,
    }
}

// ==================== Ranching Stat Computation ====================

#[derive(Debug, Clone)]
struct ComputedRanchingVariantStats {
    product_interval_hours: f64,
    lifespan_hours: f64,
    base_variant_hours: f64,
    maintenance_interval_hours: f64,
    food_interval_hours: f64,
    maintenance_skip_chance: f64,
    food_preservation_chance: f64,
    doubling_chance: f64,
    flat_happiness: f64,
    products_base: Vec<(String, f64)>,
    eats: Vec<(String, u64)>,
    purchase_item_costs: Vec<(String, u64)>,
    purchase_currency_costs: Vec<(String, u64)>,
    xp_to_add: f64,
}

#[allow(clippy::too_many_arguments)]
fn compute_ranching_variant_stats(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    animal: &RanchingAnimal,
    land_id: &str,
    variant_id: Option<&str>,
    same_species_count: u32,
    displaced_farming_plots: &BTreeSet<String>,
    displaced_ranching_lands: &BTreeSet<String>,
) -> ComputedRanchingVariantStats {
    let mut ctx = ModifierContext::for_skill("MelvorBase:Ranching")
        .with_ranching_animal(land_id, &animal.id)
        .with_time_weather(profile.time_weather.clone())
        .with_displace_global_buffs(false);
    ctx.ranching_variant_id = variant_id.map(str::to_string);
    ctx.ranching_same_species_count = Some(same_species_count);
    ctx.displaced_farming_plots = displaced_farming_plots.clone();
    ctx.displaced_ranching_lands = displaced_ranching_lands.clone();
    populate_profile_bonus_events(&mut ctx, profile, Some("MelvorBase:Ranching"));

    let stats = aggregate_stats(catalog, profile, loadout, &ctx);

    let base_prod_ms = if animal.product_interval > 0.0 {
        animal.product_interval
    } else {
        BASE_RANCHING_PRODUCT_MS
    };
    let prod_ms = combine_group_a(
        base_prod_ms,
        stats.component_value("MelvorBase:RanchingAction", "FlatProductInterval"),
        stats.component_value("MelvorBase:RanchingAction", "PercentProductInterval"),
    )
    .floor()
    .max(TICK_INTERVAL_MS);

    // Exact DLL `ActiveRanchingAnimal.Init`:
    //   LifespanTicks = Math.Floor(Stats.Interval.Value / 1000.0 / 60.0) (ticked every 60,000 ms)
    let raw_life_ms = combine_group_a(
        animal.lifespan_interval,
        stats.component_value("MelvorBase:RanchingAction", "FlatLifespanInterval"),
        stats.component_value("MelvorBase:RanchingAction", "PercentLifespanInterval"),
    )
    .floor();
    let lifespan_hours = if raw_life_ms >= 60_000.0 {
        (raw_life_ms / 60_000.0).floor() / 60.0
    } else if raw_life_ms > 0.0 {
        raw_life_ms.max(TICK_INTERVAL_MS) / 3_600_000.0
    } else {
        f64::INFINITY
    };

    let raw_var_ms = if animal.base_variant_interval > 0.0 {
        combine_group_a(
            animal.base_variant_interval,
            stats.component_value("MelvorBase:RanchingAction", "FlatBaseVariantInterval"),
            stats.component_value("MelvorBase:RanchingAction", "PercentBaseVariantInterval"),
        )
        .floor()
    } else {
        0.0
    };
    let base_variant_hours = if raw_var_ms >= 60_000.0 {
        (raw_var_ms / 60_000.0).floor() / 60.0
    } else if raw_var_ms > 0.0 {
        raw_var_ms.max(TICK_INTERVAL_MS) / 3_600_000.0
    } else {
        0.0
    };

    let maint_ms = combine_group_a(
        BASE_RANCHING_MAINTENANCE_MS,
        stats.component_value("MelvorBase:RanchingAction", "FlatMaintenanceInterval"),
        stats.component_value("MelvorBase:RanchingAction", "PercentMaintenanceInterval"),
    )
    .floor()
    .max(TICK_INTERVAL_MS);

    // Exact DLL typo: `FlatFoodConsumptionterval` (also accept `FlatFoodConsumptionInterval` if ever fixed)
    let flat_food_int = stats
        .component_value("MelvorBase:RanchingAction", "FlatFoodConsumptionterval")
        + stats.component_value("MelvorBase:RanchingAction", "FlatFoodConsumptionInterval");
    let food_ms = combine_group_a(
        BASE_RANCHING_FOOD_MS,
        flat_food_int,
        stats.component_value(
            "MelvorBase:RanchingAction",
            "PercentFoodConsumptionInterval",
        ),
    )
    .floor()
    .max(TICK_INTERVAL_MS);

    let flat_prod = stats.component_value("MelvorBase:RanchingAction", "FlatProductQuantity");
    let pct_prod = stats.component_value("MelvorBase:RanchingAction", "PercentProductQuantity");
    let products_base = animal
        .products
        .iter()
        .map(|p| {
            let q = ((p.quantity as f64 + flat_prod) * (1.0 + pct_prod)).max(0.0);
            (p.item_id.clone(), q)
        })
        .collect();

    let flat_eats = stats.component_value("MelvorBase:RanchingAction", "FlatEatsQuantity");
    let pct_eats = stats.component_value("MelvorBase:RanchingAction", "PercentEatsQuantity");
    let eats = animal
        .eats
        .iter()
        .map(|e| {
            let q = (((e.quantity as f64 + flat_eats) * (1.0 + pct_eats)) as i64).max(1) as u64;
            (e.item_id.clone(), q)
        })
        .collect();

    let pct_ing = stats.component_value("MelvorBase:RanchingAction", "PercentIngredientCost");
    let purchase_item_costs = animal
        .purchase_costs
        .items
        .iter()
        .map(|i| {
            let q = ((i.quantity as f64 * (1.0 + pct_ing)) as i64).max(1) as u64;
            (i.item_id.clone(), q)
        })
        .collect();
    let purchase_currency_costs = animal
        .purchase_costs
        .currencies
        .iter()
        .map(|c| {
            let q = ((c.quantity as f64 * (1.0 + pct_ing)) as i64).max(1) as u64;
            (c.currency_id.clone(), q)
        })
        .collect();

    ComputedRanchingVariantStats {
        product_interval_hours: prod_ms / 3_600_000.0,
        lifespan_hours,
        base_variant_hours,
        maintenance_interval_hours: maint_ms / 3_600_000.0,
        food_interval_hours: food_ms / 3_600_000.0,
        maintenance_skip_chance: stats.component_value(
            "MelvorBase:RanchingAction",
            "EnclosureMaintenanceSkipChance",
        ),
        food_preservation_chance: stats
            .component_value("MelvorBase:RanchingAction", "FoodPreservationChance"),
        doubling_chance: stats.component_value("MelvorBase:RanchingAction", "DoublingChance"),
        flat_happiness: stats.component_value("MelvorBase:RanchingAction", "FlatHappiness"),
        products_base,
        eats,
        purchase_item_costs,
        purchase_currency_costs,
        xp_to_add: stats
            .compute_xp_to_add(animal.base_experience)
            .final_value
            .max(0.0),
    }
}

fn ranching_primary_item(animal: &RanchingAnimal, target_item_id: Option<&str>) -> Option<String> {
    if let Some(tid) = target_item_id {
        return Some(tid.to_string());
    }
    animal.products.first().map(|p| p.item_id.clone())
}

#[allow(clippy::too_many_arguments)]
fn compute_ranching_happiness(
    animal: &RanchingAnimal,
    hunger: f64,
    safety: f64,
    wants_pets: bool,
    is_sick: bool,
    active_treats: &BTreeSet<String>,
    same_species_count: u32,
    flat_happiness: f64,
) -> f64 {
    let mut satisfaction = 0.0;
    if hunger >= 0.5 {
        satisfaction += 0.5;
    }
    if safety >= 0.5 {
        satisfaction += 0.4;
    }
    for treat in &animal.treats {
        if active_treats.contains(&treat.item_id) {
            satisfaction += treat.satisfaction;
        }
    }
    if animal.requires_pets && !wants_pets {
        satisfaction += 0.04;
    }
    for pack in &animal.pack_satisfaction_bonuses {
        if same_species_count >= pack.animal_count {
            satisfaction += pack.satisfaction;
        }
    }
    let eff_safety = if safety >= 0.75 { 1.0 } else { safety };
    let sick_penalty = if is_sick { 0.3 } else { 0.0 };
    (hunger * 0.3 + eff_safety * 0.3 + satisfaction * 0.4 - sick_penalty + flat_happiness).max(0.0)
}

/// Deterministic expected production rate (primary items per wall-clock hour) for one Ranching enclosure.
#[allow(clippy::too_many_arguments)]
fn estimate_ranching_enclosure_rate_per_hour(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    demand: &PassiveDemand,
    animal: &RanchingAnimal,
    primary_item: &str,
    slot: &PassiveSlotDetail,
    schedule: &AfkSchedule,
    displaced_farming_plots: &BTreeSet<String>,
    displaced_ranching_lands: &BTreeSet<String>,
) -> f64 {
    let PassiveSlotRef::RanchingEnclosure {
        land_id,
        animal_limit,
        ..
    } = &slot.slot
    else {
        return 0.0;
    };
    let count = (*animal_limit).max(1);
    let loadout = demand
        .loadout_override
        .clone()
        .unwrap_or_else(|| profile.loadout_for_skill("MelvorBase:Ranching"));

    let active_treats: BTreeSet<String> = if demand.use_treats {
        animal
            .treats
            .iter()
            .filter(|t| !profile.ranching.blacklisted_treats.contains(&t.item_id))
            .map(|t| t.item_id.clone())
            .collect()
    } else {
        BTreeSet::new()
    };

    let enclosure_stats = compute_ranching_variant_stats(
        catalog,
        profile,
        &loadout,
        animal,
        land_id,
        None,
        count,
        displaced_farming_plots,
        displaced_ranching_lands,
    );
    let base_stats = if animal.base_variant.is_some() {
        compute_ranching_variant_stats(
            catalog,
            profile,
            &loadout,
            animal,
            land_id,
            animal.base_variant.as_deref(),
            count,
            displaced_farming_plots,
            displaced_ranching_lands,
        )
    } else {
        enclosure_stats.clone()
    };

    // Weighted average adult variant rate
    let eligible_variants: Vec<(&str, f64)> = animal
        .variants
        .iter()
        .filter_map(|vr| {
            let v = catalog.ranching_animal_variants.get(&vr.variant_id)?;
            if vr.weight > 0.0
                && (v.requirements.is_empty()
                    || evaluate_requirements(&v.requirements, profile, catalog).is_unlocked())
            {
                Some((vr.variant_id.as_str(), vr.weight))
            } else {
                None
            }
        })
        .collect();

    let product_interval_hours = enclosure_stats.product_interval_hours;
    let per_animal_rate = |vstats: &ComputedRanchingVariantStats| -> f64 {
        let happiness = compute_ranching_happiness(
            animal,
            1.0,
            1.0,
            false,
            false,
            &active_treats,
            count,
            vstats.flat_happiness,
        );
        let base_qty = vstats
            .products_base
            .iter()
            .find(|(id, _)| id == primary_item)
            .map_or(0.0, |(_, q)| *q);
        if product_interval_hours <= 0.0 {
            return 0.0;
        }
        (base_qty * happiness * (1.0 + vstats.doubling_chance)) / product_interval_hours
    };

    let child_rate = per_animal_rate(&base_stats);
    let adult_rate = if eligible_variants.is_empty() {
        child_rate
    } else {
        let total_w: f64 = eligible_variants.iter().map(|(_, w)| *w).sum();
        eligible_variants
            .iter()
            .map(|(vid, w)| {
                let vs = compute_ranching_variant_stats(
                    catalog,
                    profile,
                    &loadout,
                    animal,
                    land_id,
                    Some(vid),
                    count,
                    displaced_farming_plots,
                    displaced_ranching_lands,
                );
                per_animal_rate(&vs) * (*w / total_w)
            })
            .sum()
    };

    let life_h = base_stats.lifespan_hours;
    let var_h = base_stats.base_variant_hours.min(life_h);
    let alive_avg_rate = if life_h.is_finite() && life_h > 0.0 {
        (child_rate * var_h + adult_rate * (life_h - var_h)) / life_h
    } else {
        adult_rate
    };

    // Account for downtime when !auto_buy under scheduled check-ins or manual lag
    let uptime_fraction = if slot.auto_buy || !life_h.is_finite() {
        1.0
    } else {
        let cycle_h =
            next_checkin_at_or_after(life_h, schedule, profile.ranching.manual_checkin_lag_hours);
        if cycle_h > 0.0 {
            (life_h / cycle_h).min(1.0)
        } else {
            1.0
        }
    };

    (count as f64) * alive_avg_rate * uptime_fraction
}

#[allow(clippy::too_many_arguments)]
fn estimate_ranching_demand_hours(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    demand: &PassiveDemand,
    animal: &RanchingAnimal,
    primary_item: &str,
    slots: &[PassiveSlotDetail],
    schedule: &AfkSchedule,
    displaced_farming_plots: &BTreeSet<String>,
    displaced_ranching_lands: &BTreeSet<String>,
) -> f64 {
    if slots.is_empty() {
        return f64::INFINITY;
    }
    if let Some(cap) = demand.duration_hours_cap
        && demand.target_quantity == 0
    {
        return cap.max(0.0);
    }
    if demand.target_quantity == 0 {
        return 0.0;
    }
    let total_rate: f64 = slots
        .iter()
        .map(|s| {
            estimate_ranching_enclosure_rate_per_hour(
                catalog,
                profile,
                demand,
                animal,
                primary_item,
                s,
                schedule,
                displaced_farming_plots,
                displaced_ranching_lands,
            )
        })
        .sum();
    if total_rate <= 0.0 {
        return f64::INFINITY;
    }
    let est = (demand.target_quantity as f64) / total_rate;
    match demand.duration_hours_cap {
        Some(cap) => est.min(cap.max(0.0)),
        None => est,
    }
}

// ==================== Slot Partitioning (`partition_passive_slots`) ====================

/// Partitions eligible unlocked Farming plots, the Grain Mill, and Ranching enclosures across all
/// simultaneous [`PassiveDemand`]s to minimize `max(T_passive)`, respecting manual per-node slot
/// overrides and the `displace_global_buffs` protection toggle.
pub fn partition_passive_slots(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    demands: &[PassiveDemand],
    schedule: &AfkSchedule,
    displace_global_buffs: bool,
) -> SlotPartitionPlan {
    let mut warnings: Vec<String> = Vec::new();
    let mut allocations: Vec<Option<PassiveAllocation>> = vec![None; demands.len()];
    let mut displaced_global_bonuses: Vec<DisplacedGlobalBonus> = Vec::new();
    let mut displaced_farming_plots: BTreeSet<String> = BTreeSet::new();
    let mut displaced_ranching_lands: BTreeSet<String> = BTreeSet::new();

    // Group demand indices by passive subsystem
    let mut farming_by_category: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut grain_mill_indices: Vec<usize> = Vec::new();
    let mut ranching_indices: Vec<usize> = Vec::new();

    for (idx, demand) in demands.iter().enumerate() {
        match &demand.target {
            PassiveTarget::Farming { recipe_id } => {
                let Some(recipe) = catalog.farming_recipes.get(recipe_id) else {
                    warnings.push(format!(
                        "Farming recipe `{recipe_id}` not found in catalog for demand `{}`",
                        demand.demand_id
                    ));
                    allocations[idx] = Some(PassiveAllocation {
                        demand: demand.clone(),
                        assigned_slots: Vec::new(),
                        sequential_wave: 0,
                        estimated_wall_hours: 0.0,
                    });
                    continue;
                };
                if recipe.category == DISABLED_DISTILLERY_CATEGORY
                    || !catalog.farming_categories.contains_key(&recipe.category)
                {
                    warnings.push(format!(
                        "Farming recipe `{recipe_id}` belongs to unavailable/Tier-1 excluded category `{}`",
                        recipe.category
                    ));
                    allocations[idx] = Some(PassiveAllocation {
                        demand: demand.clone(),
                        assigned_slots: Vec::new(),
                        sequential_wave: 0,
                        estimated_wall_hours: 0.0,
                    });
                    continue;
                }
                farming_by_category
                    .entry(recipe.category.clone())
                    .or_default()
                    .push(idx);
            }
            PassiveTarget::GrainMill { recipe_id } => {
                if !catalog.grain_mill_recipes.contains_key(recipe_id) {
                    warnings.push(format!(
                        "Grain Mill recipe `{recipe_id}` not found in catalog for demand `{}`",
                        demand.demand_id
                    ));
                    allocations[idx] = Some(PassiveAllocation {
                        demand: demand.clone(),
                        assigned_slots: Vec::new(),
                        sequential_wave: 0,
                        estimated_wall_hours: 0.0,
                    });
                    continue;
                }
                grain_mill_indices.push(idx);
            }
            PassiveTarget::Ranching { animal_id, .. } => {
                if !catalog.ranching_animals.contains_key(animal_id) {
                    warnings.push(format!(
                        "Ranching animal `{animal_id}` not found in catalog for demand `{}`",
                        demand.demand_id
                    ));
                    allocations[idx] = Some(PassiveAllocation {
                        demand: demand.clone(),
                        assigned_slots: Vec::new(),
                        sequential_wave: 0,
                        estimated_wall_hours: 0.0,
                    });
                    continue;
                }
                ranching_indices.push(idx);
            }
        }
    }

    // ---------- 1. Partition Farming Plots per Category ----------
    for (cat_id, cat_demands) in farming_by_category {
        let category = &catalog.farming_categories[&cat_id];
        let mut non_buff_plots: Vec<String> = Vec::new();
        let mut buff_plots: Vec<(String, DisplacedGlobalBonus)> = Vec::new();

        for (plot_id, plot) in &catalog.farming_plots {
            if plot.category != cat_id {
                continue;
            }
            if !profile.is_farming_plot_unlocked(plot_id) {
                continue;
            }
            if let Some(gb) = detect_farming_plot_global_buff(catalog, profile, plot_id) {
                if displace_global_buffs {
                    buff_plots.push((plot_id.clone(), gb));
                }
            } else {
                non_buff_plots.push(plot_id.clone());
            }
        }

        // Order eligible plots: non-buff plots first (so overrides avoid unnecessary displacement),
        // preferring automated plots before manual plots, then global-buff plots (only included if
        // `displace_global_buffs == true`), breaking ties deterministically by plot ID.
        let is_plot_auto = |plot_id: &str| -> bool {
            profile
                .farming
                .plot_assignments
                .get(plot_id)
                .is_some_and(|a| a.auto_harvest && a.auto_plant)
        };
        non_buff_plots.sort_by(|a, b| is_plot_auto(b).cmp(&is_plot_auto(a)).then_with(|| a.cmp(b)));
        buff_plots.sort_by(|a, b| {
            is_plot_auto(&b.0)
                .cmp(&is_plot_auto(&a.0))
                .then_with(|| a.0.cmp(&b.0))
        });
        let eligible_plots: Vec<(String, Option<DisplacedGlobalBonus>)> = non_buff_plots
            .into_iter()
            .map(|p| (p, None))
            .chain(buff_plots.into_iter().map(|(p, gb)| (p, Some(gb))))
            .collect();

        if eligible_plots.is_empty() {
            warnings.push(format!(
                "No eligible unlocked Farming plots available in category `{cat_id}` (displace_global_buffs={displace_global_buffs})"
            ));
            for &idx in &cat_demands {
                allocations[idx] = Some(PassiveAllocation {
                    demand: demands[idx].clone(),
                    assigned_slots: Vec::new(),
                    sequential_wave: 0,
                    estimated_wall_hours: 0.0,
                });
            }
            continue;
        }

        // Split demands into manual overrides vs auto-partitioned
        let mut manual_counts: BTreeMap<usize, usize> = BTreeMap::new();
        let mut auto_indices: Vec<usize> = Vec::new();
        let mut remaining_slots = eligible_plots.len();

        for &idx in &cat_demands {
            if let Some(ov) = demands[idx].slot_override {
                let granted = ov.min(remaining_slots);
                if granted < ov {
                    warnings.push(format!(
                        "Manual slot_override={ov} for `{}` clamped to {granted} remaining plots in `{cat_id}`",
                        demands[idx].demand_id
                    ));
                }
                manual_counts.insert(idx, granted);
                remaining_slots -= granted;
            } else {
                auto_indices.push(idx);
            }
        }

        // Exact discrete minimax integer partitioning for `auto_indices` over the remaining unreserved plots
        let reserved_by_manual = eligible_plots.len() - remaining_slots;
        let unreserved_plots = &eligible_plots[reserved_by_manual..];
        let mut auto_counts: BTreeMap<usize, usize> = BTreeMap::new();
        let mut wave_by_idx: BTreeMap<usize, usize> = BTreeMap::new();

        if !auto_indices.is_empty() {
            if remaining_slots == 0 {
                // Manual overrides consumed all plots; schedule auto demands in sequential wave 1 sharing eligible plots
                let wave_cap = eligible_plots.len().max(1);
                for (pos, &idx) in auto_indices.iter().enumerate() {
                    auto_counts.insert(idx, 1);
                    wave_by_idx.insert(idx, 1 + pos / wave_cap);
                }
            } else if remaining_slots < auto_indices.len() {
                // More simultaneous crops than plots: wave-pack 1 plot per demand sequentially
                for (pos, &idx) in auto_indices.iter().enumerate() {
                    auto_counts.insert(idx, 1);
                    wave_by_idx.insert(idx, pos / remaining_slots);
                }
            } else {
                // Build exact time table `time_table[pos][n]` for `n = 1..=remaining_slots`
                // using the actual remaining unreserved plots (after manual `slot_override` claims).
                let d_count = auto_indices.len();
                let mut time_table: Vec<Vec<f64>> = Vec::with_capacity(d_count);
                let empty_set = BTreeSet::new();
                let fixed_duration_only = auto_indices.iter().all(|&idx| {
                    demands[idx].target_quantity == 0 && demands[idx].duration_hours_cap.is_some()
                });

                if fixed_duration_only {
                    // Round-robin split for fixed-duration runs
                    let base = remaining_slots / d_count;
                    let extra = remaining_slots % d_count;
                    for (pos, &idx) in auto_indices.iter().enumerate() {
                        auto_counts.insert(idx, base + usize::from(pos < extra));
                    }
                } else {
                    for &idx in &auto_indices {
                        let demand = &demands[idx];
                        let PassiveTarget::Farming { recipe_id } = &demand.target else {
                            unreachable!();
                        };
                        let recipe = &catalog.farming_recipes[recipe_id];
                        let unreserved_details: Vec<PassiveSlotDetail> = unreserved_plots
                            .iter()
                            .map(|(pid, gb)| {
                                resolve_farming_slot_detail(
                                    catalog,
                                    profile,
                                    demand,
                                    recipe,
                                    category,
                                    pid,
                                    gb.is_some(),
                                )
                            })
                            .collect();
                        let mut row = vec![f64::INFINITY; remaining_slots + 1];
                        for (n, cell) in
                            row.iter_mut().enumerate().take(remaining_slots + 1).skip(1)
                        {
                            *cell = estimate_farming_demand_hours(
                                catalog,
                                profile,
                                demand,
                                recipe,
                                category,
                                &unreserved_details[..n],
                                schedule,
                                &empty_set,
                                &empty_set,
                            );
                        }
                        time_table.push(row);
                    }

                    // Collect sorted unique candidate makespans `T*`
                    let mut candidates: Vec<f64> = time_table
                        .iter()
                        .flat_map(|row| row.iter().skip(1).copied())
                        .filter(|v| v.is_finite())
                        .collect();
                    candidates.sort_by(|a, b| a.total_cmp(b));
                    candidates.dedup_by(|a, b| (*a - *b).abs() <= TIME_EPS);

                    // Find smallest feasible makespan `T*` across satisfiable (finite) rows
                    let row_has_finite: Vec<bool> = time_table
                        .iter()
                        .map(|row| row.iter().skip(1).any(|v| v.is_finite()))
                        .collect();
                    let mut chosen = vec![1usize; d_count];
                    for &t_star in &candidates {
                        let mut req = Vec::with_capacity(d_count);
                        let mut feasible = true;
                        for (pos, row) in time_table.iter().enumerate() {
                            if !row_has_finite[pos] {
                                req.push(1);
                                continue;
                            }
                            if let Some(n) =
                                (1..=remaining_slots).find(|&n| row[n] <= t_star + TIME_EPS)
                            {
                                req.push(n);
                            } else {
                                feasible = false;
                                break;
                            }
                        }
                        if feasible && req.iter().sum::<usize>() <= remaining_slots {
                            chosen = req;
                            break;
                        }
                    }

                    // Distribute any remaining slack slots greedily across finite rows (skipping f64::INFINITY rows)
                    let mut used: usize = chosen.iter().sum();
                    while used < remaining_slots {
                        let mut best_pos: Option<usize> = None;
                        let mut best_gain = -1.0_f64;
                        let mut best_cur = -1.0_f64;
                        for pos in 0..d_count {
                            let cur_n = chosen[pos];
                            if cur_n >= remaining_slots {
                                continue;
                            }
                            let cur_t = time_table[pos][cur_n];
                            let next_t = time_table[pos][cur_n + 1];
                            if !cur_t.is_finite() || !next_t.is_finite() {
                                continue;
                            }
                            let gain = (cur_t - next_t).max(0.0);
                            if best_pos.is_none()
                                || gain > best_gain + TIME_EPS
                                || ((gain - best_gain).abs() <= TIME_EPS
                                    && cur_t > best_cur + TIME_EPS)
                            {
                                best_gain = gain;
                                best_cur = cur_t;
                                best_pos = Some(pos);
                            }
                        }
                        let pick = best_pos.unwrap_or_else(|| {
                            (0..d_count).min_by_key(|&pos| chosen[pos]).unwrap_or(0)
                        });
                        chosen[pick] += 1;
                        used += 1;
                    }

                    for (pos, &idx) in auto_indices.iter().enumerate() {
                        auto_counts.insert(idx, chosen[pos]);
                    }
                }
            }
        }

        // Materialize concrete plot assignments:
        // 1. Manual `slot_override` demands claim `eligible_plots[0..reserved_by_manual]`.
        // 2. Auto-partitioned wave-0 demands claim disjoint slices of `unreserved_plots`.
        // 3. Higher sequential waves reuse `eligible_plots`.
        let mut manual_cursor = 0usize;
        let mut auto_cursor = 0usize;
        let mut wave_cursors: BTreeMap<usize, usize> = BTreeMap::new();
        for &idx in &cat_demands {
            let demand = &demands[idx];
            let PassiveTarget::Farming { recipe_id } = &demand.target else {
                unreachable!();
            };
            let recipe = &catalog.farming_recipes[recipe_id];
            let wave = wave_by_idx.get(&idx).copied().unwrap_or(0);
            let is_manual = manual_counts.contains_key(&idx);
            let count = manual_counts
                .get(&idx)
                .copied()
                .or_else(|| auto_counts.get(&idx).copied())
                .unwrap_or(0);

            let mut assigned = Vec::with_capacity(count);
            for _ in 0..count {
                let plot_entry = if is_manual {
                    let entry = &eligible_plots[manual_cursor];
                    manual_cursor += 1;
                    entry
                } else if wave == 0 {
                    let entry = &unreserved_plots[auto_cursor];
                    auto_cursor += 1;
                    entry
                } else {
                    let w_cur = wave_cursors.entry(wave).or_insert(0);
                    let entry = &eligible_plots[*w_cur % eligible_plots.len()];
                    *w_cur += 1;
                    entry
                };
                if let Some(gb) = &plot_entry.1
                    && displaced_farming_plots.insert(plot_entry.0.clone())
                {
                    displaced_global_bonuses.push(gb.clone());
                }
                assigned.push(resolve_farming_slot_detail(
                    catalog,
                    profile,
                    demand,
                    recipe,
                    category,
                    &plot_entry.0,
                    plot_entry.1.is_some(),
                ));
            }
            allocations[idx] = Some(PassiveAllocation {
                demand: demand.clone(),
                assigned_slots: assigned,
                sequential_wave: wave,
                estimated_wall_hours: 0.0,
            });
        }
    }

    // ---------- 2. Partition Grain Mill (Single Shared Facility) ----------
    if !grain_mill_indices.is_empty() {
        let mill_entry: Option<String> = if catalog.grain_mills.is_empty() {
            Some("MelvorBase:GrainMill".to_string())
        } else {
            catalog
                .grain_mills
                .values()
                .find(|m| {
                    m.requirements.is_empty()
                        || evaluate_requirements(&m.requirements, profile, catalog).is_unlocked()
                })
                .map(|m| m.id.clone())
        };

        for (wave, &idx) in grain_mill_indices.iter().enumerate() {
            let demand = &demands[idx];
            let mut assigned = Vec::new();
            if demand.slot_override == Some(0) {
                // Explicitly 0 slots
            } else if let Some(mid) = &mill_entry {
                assigned.push(PassiveSlotDetail {
                    slot: PassiveSlotRef::GrainMill {
                        mill_id: mid.clone(),
                    },
                    auto_harvest: true,
                    auto_plant: true,
                    auto_compost: false,
                    auto_water: false,
                    free_auto_water: false,
                    watered: false,
                    compost_item_id: None,
                    auto_buy: false,
                    active_upgrades: BTreeSet::new(),
                    displaces_global_buff: false,
                });
            } else {
                warnings.push(format!(
                    "Grain Mill is locked for demand `{}`",
                    demand.demand_id
                ));
            }
            allocations[idx] = Some(PassiveAllocation {
                demand: demand.clone(),
                assigned_slots: assigned,
                sequential_wave: wave,
                estimated_wall_hours: 0.0,
            });
        }
    }

    // ---------- 3. Partition Ranching Enclosures (Lands) ----------
    if !ranching_indices.is_empty() {
        let check_ranching_unlocks = !profile.ranching.unlocked_lands.is_empty()
            || !profile.unlocked_ranching_lands.is_empty();

        // Collect all unlocked lands with built enclosures (checking mirrored fields too)
        struct CandidateLand<'a> {
            land_id: String,
            enclosure: &'a RanchingEnclosure,
            assignment: RanchingEnclosureAssignment,
            global_buffs: Vec<DisplacedGlobalBonus>,
        }

        let mut land_ids: BTreeSet<String> = BTreeSet::new();
        land_ids.extend(profile.ranching.enclosures.keys().cloned());
        land_ids.extend(profile.unlocked_ranching_enclosures.keys().cloned());

        let mut candidates: Vec<CandidateLand<'_>> = Vec::new();
        for land_id in land_ids {
            if check_ranching_unlocks && !profile.is_ranching_land_unlocked(&land_id) {
                continue;
            }
            let assignment = profile
                .ranching
                .enclosures
                .get(&land_id)
                .cloned()
                .unwrap_or_else(|| RanchingEnclosureAssignment {
                    enclosure_id: profile
                        .unlocked_ranching_enclosures
                        .get(&land_id)
                        .cloned()
                        .unwrap_or_default(),
                    ..RanchingEnclosureAssignment::default()
                });
            let Some(enclosure) = catalog.ranching_enclosures.get(&assignment.enclosure_id) else {
                continue;
            };
            let global_buffs = detect_ranching_land_global_buffs(catalog, profile, &land_id);
            if !global_buffs.is_empty() && !displace_global_buffs {
                continue;
            }
            candidates.push(CandidateLand {
                land_id,
                enclosure,
                assignment,
                global_buffs,
            });
        }

        // Prefer non-buff lands first, then higher animal_limit, then deterministic land_id
        candidates.sort_by(|a, b| {
            a.global_buffs
                .is_empty()
                .cmp(&b.global_buffs.is_empty())
                .reverse()
                .then_with(|| b.enclosure.animal_limit.cmp(&a.enclosure.animal_limit))
                .then_with(|| a.land_id.cmp(&b.land_id))
        });

        let make_slot_detail =
            |cand: &CandidateLand<'_>, demand: &PassiveDemand, animal_id: &str| {
                let auto_buy = demand
                    .automated_override
                    .unwrap_or_else(|| cand.assignment.auto_buy_animals.contains(animal_id));
                PassiveSlotDetail {
                    slot: PassiveSlotRef::RanchingEnclosure {
                        land_id: cand.land_id.clone(),
                        enclosure_id: cand.enclosure.id.clone(),
                        animal_limit: cand.enclosure.animal_limit.max(1),
                    },
                    auto_harvest: auto_buy,
                    auto_plant: auto_buy,
                    auto_compost: false,
                    auto_water: false,
                    free_auto_water: false,
                    watered: false,
                    compost_item_id: None,
                    auto_buy,
                    active_upgrades: cand.assignment.active_upgrades.clone(),
                    displaces_global_buff: !cand.global_buffs.is_empty(),
                }
            };

        let mut used_lands: BTreeSet<usize> = BTreeSet::new();
        let mut assigned_per_demand: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        let mut wave_per_demand: BTreeMap<usize, usize> = BTreeMap::new();

        // First honor manual `slot_override` demands
        let mut auto_ranch_indices: Vec<usize> = Vec::new();
        for &idx in &ranching_indices {
            let demand = &demands[idx];
            let PassiveTarget::Ranching { animal_id, .. } = &demand.target else {
                unreachable!();
            };
            if let Some(ov) = demand.slot_override {
                let mut picked = Vec::new();
                for (c_idx, cand) in candidates.iter().enumerate() {
                    if picked.len() >= ov {
                        break;
                    }
                    if !used_lands.contains(&c_idx)
                        && cand.enclosure.animals.iter().any(|a| a == animal_id)
                    {
                        used_lands.insert(c_idx);
                        picked.push(c_idx);
                    }
                }
                if picked.len() < ov {
                    warnings.push(format!(
                        "Manual slot_override={ov} for Ranching demand `{}` clamped to {} eligible enclosures",
                        demand.demand_id,
                        picked.len()
                    ));
                }
                assigned_per_demand.insert(idx, picked);
            } else {
                auto_ranch_indices.push(idx);
                assigned_per_demand.insert(idx, Vec::new());
            }
        }

        // Greedy bottleneck minimization across remaining eligible enclosures
        let empty_set = BTreeSet::new();

        // Step A: assign lands eligible for exactly 1 auto demand immediately
        for (c_idx, cand) in candidates.iter().enumerate() {
            if used_lands.contains(&c_idx) {
                continue;
            }
            let eligible_demands: Vec<usize> = auto_ranch_indices
                .iter()
                .copied()
                .filter(|&idx| {
                    let PassiveTarget::Ranching { animal_id, .. } = &demands[idx].target else {
                        return false;
                    };
                    cand.enclosure.animals.iter().any(|a| a == animal_id)
                })
                .collect();
            if eligible_demands.len() == 1 {
                used_lands.insert(c_idx);
                assigned_per_demand
                    .entry(eligible_demands[0])
                    .or_default()
                    .push(c_idx);
            }
        }

        // Step B: assign contested lands one by one to the eligible demand with the highest current estimated wall time
        for (c_idx, cand) in candidates.iter().enumerate() {
            if used_lands.contains(&c_idx) {
                continue;
            }
            let eligible_demands: Vec<usize> = auto_ranch_indices
                .iter()
                .copied()
                .filter(|&idx| {
                    let PassiveTarget::Ranching { animal_id, .. } = &demands[idx].target else {
                        return false;
                    };
                    cand.enclosure.animals.iter().any(|a| a == animal_id)
                })
                .collect();
            if eligible_demands.is_empty() {
                continue;
            }
            // Pick demand with largest current estimated wall time (preferring demands with 0 slots first,
            // breaking ties on equal `est_h` by choosing the demand with the fewest assigned enclosures).
            let mut best_idx = eligible_demands[0];
            let mut best_t = -1.0_f64;
            let mut best_assigned = usize::MAX;
            let mut has_best = false;
            for &idx in &eligible_demands {
                let demand = &demands[idx];
                let PassiveTarget::Ranching {
                    animal_id,
                    target_item_id,
                } = &demand.target
                else {
                    continue;
                };
                let cur_cands = &assigned_per_demand[&idx];
                let cur_assigned = cur_cands.len();
                let cur_t = if cur_cands.is_empty() {
                    f64::INFINITY
                } else {
                    let animal = &catalog.ranching_animals[animal_id];
                    let Some(primary) = ranching_primary_item(animal, target_item_id.as_deref())
                    else {
                        continue;
                    };
                    let slots: Vec<PassiveSlotDetail> = cur_cands
                        .iter()
                        .map(|&ci| make_slot_detail(&candidates[ci], demand, animal_id))
                        .collect();
                    estimate_ranching_demand_hours(
                        catalog, profile, demand, animal, &primary, &slots, schedule, &empty_set,
                        &empty_set,
                    )
                };
                let better = if !has_best || (cur_t.is_infinite() && !best_t.is_infinite()) {
                    true
                } else if !cur_t.is_infinite() && best_t.is_infinite() {
                    false
                } else if cur_t.is_infinite() && best_t.is_infinite() {
                    cur_assigned < best_assigned
                        || (cur_assigned == best_assigned
                            && demand.target_quantity > demands[best_idx].target_quantity)
                } else {
                    cur_t > best_t + TIME_EPS
                        || ((cur_t - best_t).abs() <= TIME_EPS && cur_assigned < best_assigned)
                };
                if better {
                    has_best = true;
                    best_t = cur_t;
                    best_assigned = cur_assigned;
                    best_idx = idx;
                }
            }
            used_lands.insert(c_idx);
            assigned_per_demand.entry(best_idx).or_default().push(c_idx);
        }

        // Step C: if any auto demand still has 0 lands because contested enclosures were outnumbered,
        // schedule it in a sequential wave sharing an eligible enclosure.
        let mut next_wave_for_land: BTreeMap<usize, usize> = BTreeMap::new();
        for &idx in &auto_ranch_indices {
            if !assigned_per_demand[&idx].is_empty() {
                continue;
            }
            let PassiveTarget::Ranching { animal_id, .. } = &demands[idx].target else {
                continue;
            };
            if let Some((c_idx, _)) = candidates
                .iter()
                .enumerate()
                .find(|(_, c)| c.enclosure.animals.iter().any(|a| a == animal_id))
            {
                let wave = next_wave_for_land.entry(c_idx).or_insert(1);
                assigned_per_demand.entry(idx).or_default().push(c_idx);
                wave_per_demand.insert(idx, *wave);
                *wave += 1;
            } else {
                warnings.push(format!(
                    "No eligible unlocked Ranching enclosure for `{animal_id}` (demand `{}`)",
                    demands[idx].demand_id
                ));
            }
        }

        // Materialize Ranching allocations & record displaced global buffs
        for &idx in &ranching_indices {
            let demand = &demands[idx];
            let PassiveTarget::Ranching { animal_id, .. } = &demand.target else {
                unreachable!();
            };
            let picked = assigned_per_demand.get(&idx).cloned().unwrap_or_default();
            let mut slots = Vec::with_capacity(picked.len());
            for c_idx in picked {
                let cand = &candidates[c_idx];
                if !cand.global_buffs.is_empty()
                    && displaced_ranching_lands.insert(cand.land_id.clone())
                {
                    displaced_global_bonuses.extend(cand.global_buffs.iter().cloned());
                }
                slots.push(make_slot_detail(cand, demand, animal_id));
            }
            allocations[idx] = Some(PassiveAllocation {
                demand: demand.clone(),
                assigned_slots: slots,
                sequential_wave: wave_per_demand.get(&idx).copied().unwrap_or(0),
                estimated_wall_hours: 0.0,
            });
        }
    }

    // ---------- 4. Finalize Estimated Wall-Clock Hours with Per-Concrete-Slot Clocks ----------
    let mut final_allocs: Vec<PassiveAllocation> = allocations
        .into_iter()
        .map(|opt| opt.expect("every demand must have an allocation entry"))
        .collect();

    for alloc in &mut final_allocs {
        let est = match &alloc.demand.target {
            PassiveTarget::Farming { recipe_id } => {
                if let Some(recipe) = catalog.farming_recipes.get(recipe_id)
                    && let Some(cat) = catalog.farming_categories.get(&recipe.category)
                    && !alloc.assigned_slots.is_empty()
                {
                    estimate_farming_demand_hours(
                        catalog,
                        profile,
                        &alloc.demand,
                        recipe,
                        cat,
                        &alloc.assigned_slots,
                        schedule,
                        &displaced_farming_plots,
                        &displaced_ranching_lands,
                    )
                } else {
                    0.0
                }
            }
            PassiveTarget::GrainMill { recipe_id } => {
                if let Some(recipe) = catalog.grain_mill_recipes.get(recipe_id)
                    && !alloc.assigned_slots.is_empty()
                {
                    estimate_grain_mill_demand_hours(
                        catalog,
                        profile,
                        &alloc.demand,
                        recipe,
                        schedule,
                        &displaced_farming_plots,
                        &displaced_ranching_lands,
                    )
                } else {
                    0.0
                }
            }
            PassiveTarget::Ranching {
                animal_id,
                target_item_id,
            } => {
                if let Some(animal) = catalog.ranching_animals.get(animal_id)
                    && let Some(primary) = ranching_primary_item(animal, target_item_id.as_deref())
                    && !alloc.assigned_slots.is_empty()
                {
                    estimate_ranching_demand_hours(
                        catalog,
                        profile,
                        &alloc.demand,
                        animal,
                        &primary,
                        &alloc.assigned_slots,
                        schedule,
                        &displaced_farming_plots,
                        &displaced_ranching_lands,
                    )
                } else {
                    0.0
                }
            }
        };
        alloc.estimated_wall_hours = if est.is_finite() { est } else { 0.0 };
    }

    // Track per-concrete-slot finish times across sequential waves so independent plots/lands
    // run concurrently rather than serializing behind unrelated waves in the same skill.
    let mut order: Vec<usize> = (0..final_allocs.len()).collect();
    order.sort_by_key(|&i| (final_allocs[i].sequential_wave, i));
    let mut slot_clock: BTreeMap<String, f64> = BTreeMap::new();
    for idx in order {
        let alloc = &final_allocs[idx];
        if alloc.assigned_slots.is_empty() {
            continue;
        }
        let start = alloc
            .assigned_slots
            .iter()
            .map(|s| slot_clock.get(&s.slot.slot_key()).copied().unwrap_or(0.0))
            .fold(0.0_f64, f64::max);
        let finish = start + alloc.estimated_wall_hours;
        for s in &alloc.assigned_slots {
            slot_clock.insert(s.slot.slot_key(), finish);
        }
    }
    let estimated_passive_wall_hours = slot_clock.values().copied().fold(0.0_f64, f64::max);

    SlotPartitionPlan {
        allocations: final_allocs,
        schedule: schedule.clone(),
        displace_global_buffs,
        displaced_global_bonuses,
        displaced_farming_plots,
        displaced_ranching_lands,
        estimated_passive_wall_hours,
        warnings,
    }
}

// ==================== Stochastic Trial Simulation (`simulate_passive_trial`) ====================

fn add_u64(map: &mut BTreeMap<String, u64>, key: &str, qty: u64) {
    if qty > 0 {
        *map.entry(key.to_string()).or_insert(0) += qty;
    }
}

fn record_currency_cost(outcome: &mut PassiveTrialOutcome, currency_id: &str, qty: u64) {
    if qty == 0 {
        return;
    }
    add_u64(&mut outcome.currencies_consumed, currency_id, qty);
    if is_gp_currency(currency_id) {
        outcome.direct_gp_cost = outcome.direct_gp_cost.saturating_add(qty);
    }
}

fn record_xp(outcome: &mut PassiveTrialOutcome, skill_id: &str, amount: f64) {
    if amount > 0.0 && amount.is_finite() {
        *outcome
            .xp_by_skill
            .entry(skill_id.to_string())
            .or_insert(0.0) += amount;
    }
}

fn try_consume_from_stock(
    assume_infinite: bool,
    stock: &mut BTreeMap<String, u64>,
    items: &[(String, u64)],
) -> bool {
    if assume_infinite {
        return true;
    }
    for (id, qty) in items {
        if stock.get(id).copied().unwrap_or(0) < *qty {
            return false;
        }
    }
    for (id, qty) in items {
        if let Some(v) = stock.get_mut(id) {
            *v -= *qty;
        }
    }
    true
}

/// Runs a single stochastic passive trial across all allocated Farming plots, Grain Mill recipes,
/// and Ranching enclosures in `plan`.
pub fn simulate_passive_trial(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    plan: &SlotPartitionPlan,
    rng: &mut Xoshiro256PlusPlus,
) -> PassiveTrialOutcome {
    let mut outcome = PassiveTrialOutcome {
        displaced_global_bonuses: plan.displaced_global_bonuses.clone(),
        displaced_farming_plots: plan.displaced_farming_plots.clone(),
        displaced_ranching_lands: plan.displaced_ranching_lands.clone(),
        warnings: plan.warnings.clone(),
        ..PassiveTrialOutcome::default()
    };

    // Single shared mutable bank & consumable stock maps + shared per-skill consumable trackers
    // across all Farming, Grain Mill, and Ranching allocations so finite potions, compost, seeds,
    // grain, Wine, and feed can never be double-spent across sibling allocations!
    let mut shared_bank: BTreeMap<String, u64> = profile.owned_pool.bank_quantities.clone();
    let mut shared_consumable_stocks: BTreeMap<String, u64> =
        profile.owned_pool.bank_quantities.clone();
    for (k, &v) in &profile.owned_pool.consumable_quantities {
        shared_consumable_stocks.insert(k.clone(), v);
    }
    let mut shared_trackers: Vec<(String, SkillLoadout, PassiveConsumableTracker)> = Vec::new();

    // Execute allocations in wave order using per-concrete-slot clocks so independent plots/lands
    // run concurrently while demands sharing a specific plot/land/Grain Mill serialize cleanly.
    let mut order: Vec<usize> = (0..plan.allocations.len()).collect();
    order.sort_by_key(|&i| (plan.allocations[i].sequential_wave, i));

    let mut slot_clock: BTreeMap<String, f64> = BTreeMap::new();
    for idx in order {
        let alloc = &plan.allocations[idx];
        if alloc.assigned_slots.is_empty() {
            outcome
                .demand_wall_hours
                .insert(alloc.demand.demand_id.clone(), 0.0);
            continue;
        }
        let wave_start = alloc
            .assigned_slots
            .iter()
            .map(|s| slot_clock.get(&s.slot.slot_key()).copied().unwrap_or(0.0))
            .fold(0.0_f64, f64::max);

        let bank_backed_before: BTreeMap<String, u64> = shared_bank
            .iter()
            .filter(|(k, _)| !profile.owned_pool.consumable_quantities.contains_key(*k))
            .map(|(k, &v)| (k.clone(), v))
            .collect();

        let finish_t = match &alloc.demand.target {
            PassiveTarget::Farming { recipe_id } => {
                let base_loadout = alloc
                    .demand
                    .loadout_override
                    .clone()
                    .unwrap_or_else(|| profile.loadout_for_skill("MelvorBase:Farming"));
                let tracker = get_or_create_shared_tracker(
                    &mut shared_trackers,
                    catalog,
                    profile,
                    &base_loadout,
                    "MelvorBase:Farming",
                    &plan.displaced_farming_plots,
                    &plan.displaced_ranching_lands,
                    &shared_consumable_stocks,
                );
                simulate_farming_allocation(
                    catalog,
                    profile,
                    plan,
                    alloc,
                    recipe_id,
                    wave_start,
                    &mut shared_bank,
                    &mut shared_consumable_stocks,
                    tracker,
                    &mut outcome,
                    rng,
                )
            }
            PassiveTarget::GrainMill { recipe_id } => simulate_grain_mill_allocation(
                catalog,
                profile,
                plan,
                alloc,
                recipe_id,
                wave_start,
                &mut shared_bank,
                &mut outcome,
            ),
            PassiveTarget::Ranching {
                animal_id,
                target_item_id,
            } => {
                let base_loadout = alloc
                    .demand
                    .loadout_override
                    .clone()
                    .unwrap_or_else(|| profile.loadout_for_skill("MelvorBase:Ranching"));
                let tracker = get_or_create_shared_tracker(
                    &mut shared_trackers,
                    catalog,
                    profile,
                    &base_loadout,
                    "MelvorBase:Ranching",
                    &plan.displaced_farming_plots,
                    &plan.displaced_ranching_lands,
                    &shared_consumable_stocks,
                );
                simulate_ranching_allocation(
                    catalog,
                    profile,
                    plan,
                    alloc,
                    animal_id,
                    target_item_id.as_deref(),
                    wave_start,
                    &mut shared_bank,
                    &mut shared_consumable_stocks,
                    tracker,
                    &mut outcome,
                    rng,
                )
            }
        };
        // Keep shared_bank and shared_consumable_stocks synchronized for items backed by
        // bank_quantities (not explicitly separated in owned_pool.consumable_quantities).
        for (k, prev) in bank_backed_before {
            let b = shared_bank.get(&k).copied().unwrap_or(0);
            let c = shared_consumable_stocks.get(&k).copied().unwrap_or(0);
            let delta = prev
                .saturating_sub(b)
                .saturating_add(prev.saturating_sub(c));
            let synced = prev.saturating_sub(delta);
            shared_bank.insert(k.clone(), synced);
            shared_consumable_stocks.insert(k, synced);
        }

        let elapsed = (finish_t - wave_start).max(0.0);
        outcome
            .demand_wall_hours
            .insert(alloc.demand.demand_id.clone(), elapsed);
        for s in &alloc.assigned_slots {
            slot_clock.insert(s.slot.slot_key(), finish_t);
        }
    }

    outcome.passive_wall_hours = slot_clock.values().copied().fold(0.0_f64, f64::max);
    outcome
}

// ==================== Passive Toolbelt / Potion Consumable Tracker ====================

struct PassiveConsumableEntry {
    item_id: String,
    depletion_mode: DepletionMode,
    remaining: Option<u64>,
    has_qty_override: bool,
    preservation_chance: f64,
    consumes_on: Vec<TypedData>,
}

/// Tracks Farming & Ranching toolbelt/potion `ConsumesOn` depletion (`FarmingRecipePlanted`,
/// `FarmingRecipeGrown`, `FarmingRecipeHarvested`, `RanchingAnimalFed`, `GainExperience`,
/// `ActionGainItem`), honoring `Toolbelt::PreservationChance` (including `SlotCategory:
/// MelvorBase:Potion`), `DepletionMode`, and dynamic loadout stripping on stock exhaustion.
struct PassiveConsumableTracker {
    skill_id: String,
    working_loadout: SkillLoadout,
    entries: Vec<PassiveConsumableEntry>,
}

#[allow(clippy::too_many_arguments)]
fn get_or_create_shared_tracker<'a>(
    shared_trackers: &'a mut Vec<(String, SkillLoadout, PassiveConsumableTracker)>,
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    base_loadout: &SkillLoadout,
    skill_id: &str,
    displaced_farming_plots: &BTreeSet<String>,
    displaced_ranching_lands: &BTreeSet<String>,
    shared_consumable_stocks: &BTreeMap<String, u64>,
) -> &'a mut PassiveConsumableTracker {
    if let Some(pos) = shared_trackers
        .iter()
        .position(|(sid, lo, _)| sid == skill_id && lo == base_loadout)
    {
        let tracker = &mut shared_trackers[pos].2;
        tracker.sync_with_shared_stocks(
            catalog,
            profile,
            displaced_farming_plots,
            displaced_ranching_lands,
            shared_consumable_stocks,
        );
        return &mut shared_trackers[pos].2;
    }
    let tracker = PassiveConsumableTracker::new(
        catalog,
        profile,
        base_loadout,
        skill_id,
        displaced_farming_plots,
        displaced_ranching_lands,
        shared_consumable_stocks,
    );
    shared_trackers.push((skill_id.to_string(), base_loadout.clone(), tracker));
    &mut shared_trackers.last_mut().expect("just pushed").2
}

impl PassiveConsumableTracker {
    fn new(
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        base_loadout: &SkillLoadout,
        skill_id: &str,
        displaced_farming_plots: &BTreeSet<String>,
        displaced_ranching_lands: &BTreeSet<String>,
        shared_consumable_stocks: &BTreeMap<String, u64>,
    ) -> Self {
        let mut working_loadout = base_loadout.clone();
        let mut entries: Vec<PassiveConsumableEntry> = Vec::new();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        let mut depleted_now: BTreeSet<String> = BTreeSet::new();

        let mut inspect_item =
            |item_id: &str, mode: DepletionMode, qty_override: Option<u64>, enabled: bool| {
                if !seen.insert(item_id.to_string()) {
                    return;
                }
                if !enabled || qty_override == Some(0) {
                    depleted_now.insert(item_id.to_string());
                    return;
                }
                let Some(item) = catalog.items.get(item_id) else {
                    return;
                };
                let Some(tb) = &item.capabilities.toolbelt else {
                    return;
                };
                if tb.consumes_on.is_empty() {
                    return;
                }
                let remaining = if mode == DepletionMode::Deplete {
                    let stock = qty_override.unwrap_or_else(|| {
                        shared_consumable_stocks.get(item_id).copied().unwrap_or(0)
                    });
                    if stock == 0 {
                        depleted_now.insert(item_id.to_string());
                        return;
                    }
                    Some(stock)
                } else {
                    None
                };
                entries.push(PassiveConsumableEntry {
                    item_id: item_id.to_string(),
                    depletion_mode: mode,
                    remaining,
                    has_qty_override: qty_override.is_some(),
                    preservation_chance: 0.0,
                    consumes_on: tb.consumes_on.clone(),
                });
            };

        if let Some(pot) = &base_loadout.potion {
            // Matching-toolbelt-slot unlock check (mirroring `stats.rs` potion slot unlock logic)
            let potion_slot_unlocked = catalog
                .items
                .get(&pot.item_id)
                .and_then(|it| it.capabilities.toolbelt.as_ref())
                .is_some_and(|tb| {
                    let matching_slots: Vec<&mi2_data::ToolbeltSlot> = catalog
                        .toolbelt_slots
                        .iter()
                        .filter(|(slot_id, slot_def)| {
                            *slot_id == &tb.fits_in_slot || slot_def.fits_type == tb.fits_in_slot
                        })
                        .map(|(_, slot_def)| slot_def)
                        .collect();
                    matching_slots.is_empty()
                        || matching_slots.iter().any(|slot_def| {
                            slot_def.unlock_requirements.is_empty()
                                || evaluate_requirements(
                                    &slot_def.unlock_requirements,
                                    profile,
                                    catalog,
                                )
                                .is_unlocked()
                        })
                });
            if potion_slot_unlocked {
                inspect_item(
                    &pot.item_id,
                    pot.depletion_mode,
                    pot.quantity_override,
                    pot.enabled,
                );
            }
        }
        for (slot_id, extra) in &base_loadout.extra_consumables {
            if let Some(slot_def) = catalog.toolbelt_slots.get(slot_id)
                && !slot_def.unlock_requirements.is_empty()
                && !evaluate_requirements(&slot_def.unlock_requirements, profile, catalog)
                    .is_unlocked()
            {
                continue;
            }
            inspect_item(
                &extra.item_id,
                extra.depletion_mode,
                extra.quantity_override,
                extra.enabled,
            );
        }
        for (slot_id, item_id) in &base_loadout.toolbelt {
            if let Some(slot_def) = catalog.toolbelt_slots.get(slot_id)
                && !slot_def.unlock_requirements.is_empty()
                && !evaluate_requirements(&slot_def.unlock_requirements, profile, catalog)
                    .is_unlocked()
            {
                continue;
            }
            let extra_cfg = base_loadout.extra_consumables.get(slot_id).or_else(|| {
                base_loadout
                    .extra_consumables
                    .values()
                    .find(|c| c.item_id == *item_id)
            });
            let (mode, qty_ov, enabled) = extra_cfg
                .map(|c| (c.depletion_mode, c.quantity_override, c.enabled))
                .unwrap_or((DepletionMode::Deplete, None, true));
            inspect_item(item_id, mode, qty_ov, enabled);
        }

        if !depleted_now.is_empty() {
            Self::strip_items(&mut working_loadout, &depleted_now);
        }

        let mut tracker = Self {
            skill_id: skill_id.to_string(),
            working_loadout,
            entries,
        };
        tracker.refresh_preservation(
            catalog,
            profile,
            displaced_farming_plots,
            displaced_ranching_lands,
        );
        tracker
    }

    fn sync_with_shared_stocks(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        displaced_farming_plots: &BTreeSet<String>,
        displaced_ranching_lands: &BTreeSet<String>,
        shared_consumable_stocks: &BTreeMap<String, u64>,
    ) {
        let mut newly_depleted: BTreeSet<String> = BTreeSet::new();
        for entry in &mut self.entries {
            if entry.depletion_mode == DepletionMode::Deplete && !entry.has_qty_override {
                let avail = shared_consumable_stocks
                    .get(&entry.item_id)
                    .copied()
                    .unwrap_or(0);
                let cur = entry.remaining.unwrap_or(0).min(avail);
                entry.remaining = Some(cur);
                if cur == 0 {
                    newly_depleted.insert(entry.item_id.clone());
                }
            }
        }
        if !newly_depleted.is_empty() {
            Self::strip_items(&mut self.working_loadout, &newly_depleted);
            self.entries
                .retain(|e| !newly_depleted.contains(&e.item_id));
            self.refresh_preservation(
                catalog,
                profile,
                displaced_farming_plots,
                displaced_ranching_lands,
            );
        }
    }

    fn strip_items(loadout: &mut SkillLoadout, depleted: &BTreeSet<String>) {
        if loadout
            .potion
            .as_ref()
            .is_some_and(|p| depleted.contains(&p.item_id))
        {
            loadout.potion = None;
        }
        loadout.toolbelt.retain(|_, v| !depleted.contains(v));
        loadout
            .extra_consumables
            .retain(|_, c| !depleted.contains(&c.item_id));
    }

    fn refresh_preservation(
        &mut self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        displaced_farming_plots: &BTreeSet<String>,
        displaced_ranching_lands: &BTreeSet<String>,
    ) {
        for entry in &mut self.entries {
            let mut ctx = ModifierContext::for_skill(&self.skill_id)
                .with_item(&entry.item_id)
                .with_time_weather(profile.time_weather.clone())
                .with_displace_global_buffs(false);
            ctx.displaced_farming_plots = displaced_farming_plots.clone();
            ctx.displaced_ranching_lands = displaced_ranching_lands.clone();
            populate_profile_bonus_events(&mut ctx, profile, Some(&self.skill_id));
            entry.preservation_chance =
                aggregate_stats(catalog, profile, &self.working_loadout, &ctx)
                    .component_value("MelvorBase:Toolbelt", "PreservationChance");
        }
    }

    /// Emits a passive `ConsumesOn` event (`FarmingRecipePlanted`, `FarmingRecipeGrown`,
    /// `FarmingRecipeHarvested`, `RanchingAnimalFed`, `GainExperience`, `ActionGainItem`),
    /// rolling trigger chance & `Toolbelt::PreservationChance`, updating `outcome.consumables_consumed`
    /// and `shared_consumable_stocks`, and returning `true` if any finite consumable reached `0`
    /// stock (requiring immediate plot/enclosure stat rebuild).
    #[allow(clippy::too_many_arguments)]
    fn fire(
        &mut self,
        event_kind: &str,
        recipe_id: Option<&str>,
        category_id: Option<&str>,
        plot_id: Option<&str>,
        animal_id: Option<&str>,
        item_id: Option<&str>,
        quantity: Option<f64>,
        shared_consumable_stocks: &mut BTreeMap<String, u64>,
        outcome: &mut PassiveTrialOutcome,
        rng: &mut Xoshiro256PlusPlus,
    ) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        let mut newly_depleted: BTreeSet<String> = BTreeSet::new();
        for entry in &mut self.entries {
            if entry.remaining == Some(0) {
                continue;
            }
            for co in &entry.consumes_on {
                if co.kind != event_kind {
                    continue;
                }
                if let Some(ent) = co
                    .data
                    .get("Component")
                    .and_then(|c| c.get("Entity"))
                    .and_then(serde_json::Value::as_str)
                    && ent != "MelvorBase:EventBus"
                    && !(ent == "MelvorBase:Bank" && event_kind == "MelvorBase:ActionGainItem")
                    && ent != self.skill_id
                {
                    continue;
                }
                if let Some(req_r) = co.data.get("Recipe").and_then(serde_json::Value::as_str)
                    && recipe_id != Some(req_r)
                {
                    continue;
                }
                if let Some(req_c) = co.data.get("Category").and_then(serde_json::Value::as_str)
                    && category_id != Some(req_c)
                {
                    continue;
                }
                if let Some(req_p) = co.data.get("Plot").and_then(serde_json::Value::as_str)
                    && plot_id != Some(req_p)
                {
                    continue;
                }
                if let Some(req_a) = co.data.get("Animal").and_then(serde_json::Value::as_str)
                    && animal_id != Some(req_a)
                {
                    continue;
                }
                if let Some(req_i) = co.data.get("Item").and_then(serde_json::Value::as_str)
                    && item_id != Some(req_i)
                {
                    continue;
                }
                if let Some(min_q) = co
                    .data
                    .get("MinQuantity")
                    .and_then(serde_json::Value::as_f64)
                    && quantity.is_none_or(|q| q < min_q)
                {
                    continue;
                }
                if let Some(max_q) = co
                    .data
                    .get("MaxQuantity")
                    .and_then(serde_json::Value::as_f64)
                    && quantity.is_none_or(|q| q > max_q)
                {
                    continue;
                }
                let chance = co
                    .data
                    .get("Chance")
                    .and_then(serde_json::Value::as_f64)
                    .unwrap_or(1.0);
                if !roll_chance(rng, chance) {
                    continue;
                }
                if roll_chance(rng, entry.preservation_chance) {
                    continue;
                }
                add_u64(&mut outcome.consumables_consumed, &entry.item_id, 1);
                if entry.depletion_mode == DepletionMode::Deplete
                    && let Some(rem) = entry.remaining.as_mut()
                {
                    *rem = rem.saturating_sub(1);
                    if !entry.has_qty_override
                        && let Some(shared) = shared_consumable_stocks.get_mut(&entry.item_id)
                    {
                        *shared = shared.saturating_sub(1);
                    }
                    if *rem == 0 {
                        newly_depleted.insert(entry.item_id.clone());
                        break;
                    }
                }
            }
        }
        if !newly_depleted.is_empty() {
            Self::strip_items(&mut self.working_loadout, &newly_depleted);
            self.entries
                .retain(|e| !newly_depleted.contains(&e.item_id));
            true
        } else {
            false
        }
    }
}

// ==================== Farming Discrete-Event Simulation ====================

struct PlotSimState {
    plot_id: String,
    detail: PassiveSlotDetail,
    init_stats: ComputedFarmingStats,
    init_no_compost_stats: ComputedFarmingStats,
    replant_stats: ComputedFarmingStats,
    replant_no_compost_stats: ComputedFarmingStats,
    /// True if currently using `init_*` (full manual watering), false if using `replant_*`.
    using_init_stats: bool,
    /// True if compost was actually applied for the current lifecycle.
    compost_applied: bool,
    /// True if currently in `RegrowingState` (rather than initial `GrowingState`).
    is_regrowing: bool,
    /// Snapshotted product quantity from `GrownState` when auto-harvest failed due to finite
    /// automation stock and fell back to waiting for a manual check-in.
    pending_manual_harvest_qty: Option<u64>,
    /// Recomputed unwatered stats for the current lifecycle when finite auto-water failed.
    unwatered_fallback: Option<ComputedFarmingStats>,
    regrows_left: u32,
    next_event_time: f64,
    in_providing_bonuses: bool,
}

impl PlotSimState {
    fn active_stats(&self) -> &ComputedFarmingStats {
        if let Some(ref fallback) = self.unwatered_fallback {
            return fallback;
        }
        match (self.using_init_stats, self.compost_applied) {
            (true, true) => &self.init_stats,
            (true, false) => &self.init_no_compost_stats,
            (false, true) => &self.replant_stats,
            (false, false) => &self.replant_no_compost_stats,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn simulate_farming_allocation(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    plan: &SlotPartitionPlan,
    alloc: &PassiveAllocation,
    recipe_id: &str,
    start_hours: f64,
    stock: &mut BTreeMap<String, u64>,
    shared_consumable_stocks: &mut BTreeMap<String, u64>,
    consumables: &mut PassiveConsumableTracker,
    outcome: &mut PassiveTrialOutcome,
    rng: &mut Xoshiro256PlusPlus,
) -> f64 {
    let Some(recipe) = catalog.farming_recipes.get(recipe_id) else {
        return start_hours;
    };
    if recipe.category == DISABLED_DISTILLERY_CATEGORY {
        return start_hours;
    }
    let Some(category) = catalog.farming_categories.get(&recipe.category) else {
        return start_hours;
    };

    let demand = &alloc.demand;
    let offline_cap = effective_offline_cap_hours(&plan.schedule, profile);
    let lag = profile.farming.manual_checkin_lag_hours;

    let rebuild_farming_plot_stats = |plot: &mut PlotSimState, cur_loadout: &SkillLoadout| {
        plot.init_stats = compute_farming_plot_stats(
            catalog,
            profile,
            cur_loadout,
            recipe,
            category,
            &plot.plot_id,
            plot.detail.watered,
            plot.detail.compost_item_id.as_deref(),
            &plan.displaced_farming_plots,
            &plan.displaced_ranching_lands,
        );
        plot.init_no_compost_stats = if plot.detail.compost_item_id.is_some() {
            compute_farming_plot_stats(
                catalog,
                profile,
                cur_loadout,
                recipe,
                category,
                &plot.plot_id,
                plot.detail.watered,
                None,
                &plan.displaced_farming_plots,
                &plan.displaced_ranching_lands,
            )
        } else {
            plot.init_stats.clone()
        };
        plot.replant_stats = compute_farming_plot_stats(
            catalog,
            profile,
            cur_loadout,
            recipe,
            category,
            &plot.plot_id,
            plot.detail.auto_water,
            if plot.detail.auto_compost {
                plot.detail.compost_item_id.as_deref()
            } else {
                None
            },
            &plan.displaced_farming_plots,
            &plan.displaced_ranching_lands,
        );
        plot.replant_no_compost_stats =
            if plot.detail.auto_compost && plot.detail.compost_item_id.is_some() {
                compute_farming_plot_stats(
                    catalog,
                    profile,
                    cur_loadout,
                    recipe,
                    category,
                    &plot.plot_id,
                    plot.detail.auto_water,
                    None,
                    &plan.displaced_farming_plots,
                    &plan.displaced_ranching_lands,
                )
            } else {
                plot.replant_stats.clone()
            };
        if plot.unwatered_fallback.is_some() {
            plot.unwatered_fallback = Some(compute_farming_plot_stats(
                catalog,
                profile,
                cur_loadout,
                recipe,
                category,
                &plot.plot_id,
                false,
                if plot.compost_applied {
                    plot.detail.compost_item_id.as_deref()
                } else {
                    None
                },
                &plan.displaced_farming_plots,
                &plan.displaced_ranching_lands,
            ));
        }
    };

    let horizon_end = demand
        .duration_hours_cap
        .map(|h| start_hours + h.max(0.0))
        .unwrap_or(start_hours + MAX_PASSIVE_WALL_HOURS);
    let target_qty = demand.target_quantity;
    if (target_qty == 0 && demand.duration_hours_cap.is_none())
        || demand.duration_hours_cap.is_some_and(|h| h <= 0.0)
    {
        return start_hours;
    }
    if recipe.bonuses_when_grown.is_some() && target_qty > 0 && demand.duration_hours_cap.is_none()
    {
        outcome.warnings.push(format!(
            "Farming recipe `{recipe_id}` provides BonusesWhenGrown and yields 0 harvestable items"
        ));
        return start_hours;
    }

    // Initialize plots at `start_hours`
    let mut plots: Vec<PlotSimState> = Vec::with_capacity(alloc.assigned_slots.len());
    for slot_detail in &alloc.assigned_slots {
        let PassiveSlotRef::FarmingPlot { plot_id, .. } = &slot_detail.slot else {
            continue;
        };
        let init_stats = compute_farming_plot_stats(
            catalog,
            profile,
            &consumables.working_loadout,
            recipe,
            category,
            plot_id,
            slot_detail.watered,
            slot_detail.compost_item_id.as_deref(),
            &plan.displaced_farming_plots,
            &plan.displaced_ranching_lands,
        );
        let init_no_compost_stats = if slot_detail.compost_item_id.is_some() {
            compute_farming_plot_stats(
                catalog,
                profile,
                &consumables.working_loadout,
                recipe,
                category,
                plot_id,
                slot_detail.watered,
                None,
                &plan.displaced_farming_plots,
                &plan.displaced_ranching_lands,
            )
        } else {
            init_stats.clone()
        };
        let replant_stats = compute_farming_plot_stats(
            catalog,
            profile,
            &consumables.working_loadout,
            recipe,
            category,
            plot_id,
            slot_detail.auto_water,
            if slot_detail.auto_compost {
                slot_detail.compost_item_id.as_deref()
            } else {
                None
            },
            &plan.displaced_farming_plots,
            &plan.displaced_ranching_lands,
        );
        let replant_no_compost_stats =
            if slot_detail.auto_compost && slot_detail.compost_item_id.is_some() {
                compute_farming_plot_stats(
                    catalog,
                    profile,
                    &consumables.working_loadout,
                    recipe,
                    category,
                    plot_id,
                    slot_detail.auto_water,
                    None,
                    &plan.displaced_farming_plots,
                    &plan.displaced_ranching_lands,
                )
            } else {
                replant_stats.clone()
            };

        let mut plot_state = PlotSimState {
            plot_id: plot_id.clone(),
            detail: slot_detail.clone(),
            regrows_left: init_stats.regrows,
            init_stats,
            init_no_compost_stats,
            replant_stats,
            replant_no_compost_stats,
            using_init_stats: true,
            compost_applied: false,
            is_regrowing: false,
            pending_manual_harvest_qty: None,
            unwatered_fallback: None,
            next_event_time: f64::INFINITY,
            in_providing_bonuses: false,
        };

        // Apply initial compost + seed costs at `t = start_hours` (compost resolved first per DLL)
        let (planted, compost_applied) = apply_farming_plant_costs(
            &plot_state.init_stats,
            &plot_state.init_no_compost_stats,
            &plot_state.detail,
            plot_state.detail.compost_item_id.as_deref(),
            false,
            demand.assume_infinite_inputs,
            stock,
            outcome,
            rng,
        );
        if !planted {
            continue;
        }
        plot_state.compost_applied = compost_applied;

        // `ActiveFarmingPlot.Plant()` fires `RecipePlanted` (`FarmingPotionP2B`, `SuperFarmingPotion*`).
        // Rebuild BOTH `plot_state` (plot `i`) AND previously pushed `plots[0..i]` immediately on depletion!
        let depleted = consumables.fire(
            "MelvorBase:FarmingRecipePlanted",
            Some(&recipe.id),
            Some(&recipe.category),
            Some(plot_id),
            None,
            None,
            None,
            shared_consumable_stocks,
            outcome,
            rng,
        );
        if depleted {
            consumables.refresh_preservation(
                catalog,
                profile,
                &plan.displaced_farming_plots,
                &plan.displaced_ranching_lands,
            );
            rebuild_farming_plot_stats(&mut plot_state, &consumables.working_loadout);
            for existing in &mut plots {
                rebuild_farming_plot_stats(existing, &consumables.working_loadout);
            }
        }

        // Per DLL `ActiveFarmingPlot.Plant()`: PerformAutoWater runs immediately upon planting.
        // At initial check-in (`t = start_hours`), if paid `auto_water` cannot afford finite
        // automation stock (`Wine`), skip auto-watering cost and fall back to manual watering
        // (recording manual overhead if not already charged below).
        let mut paid_initial_auto_water = false;
        if slot_detail.watered && slot_detail.auto_water && !slot_detail.free_auto_water {
            paid_initial_auto_water = try_pay_farming_automation_costs(
                plot_state.active_stats(),
                demand.assume_infinite_inputs,
                stock,
                outcome,
            );
            if !paid_initial_auto_water && (slot_detail.auto_harvest || slot_detail.auto_plant) {
                outcome.active_overhead_hours += MANUAL_INTERACTION_OVERHEAD_HOURS;
            }
        }
        let _ = paid_initial_auto_water;
        if !slot_detail.auto_harvest && !slot_detail.auto_plant {
            outcome.active_overhead_hours += MANUAL_INTERACTION_OVERHEAD_HOURS;
        }

        let active_init = plot_state.active_stats();
        let ready = advance_passive_timer(
            start_hours,
            active_init.grow_hours,
            &plan.schedule,
            offline_cap,
        );
        let first_event = if recipe.bonuses_when_grown.is_some() || slot_detail.auto_harvest {
            ready
        } else {
            next_checkin_at_or_after(ready, &plan.schedule, lag)
        };
        plot_state.regrows_left = active_init.regrows;
        plot_state.next_event_time = first_event;
        plots.push(plot_state);
    }

    if plots.is_empty() {
        return start_hours;
    }

    let mut produced = 0u64;
    let mut harvests = 0u64;
    let mut last_time = start_hours;
    let mut events = 0usize;

    while events < MAX_PASSIVE_EVENTS {
        // Pick earliest next event timestamp across all assigned plots
        let Some(ev_time) = plots
            .iter()
            .map(|p| p.next_event_time)
            .filter(|t| t.is_finite())
            .min_by(|a, b| a.total_cmp(b))
        else {
            break;
        };

        if ev_time > horizon_end + TIME_EPS {
            last_time = if demand.duration_hours_cap.is_some() {
                horizon_end
            } else {
                last_time
            };
            break;
        }

        // Batch ALL plots maturing at this coincident timestamp `ev_time` so we harvest every
        // ready sibling plot and check target completion BEFORE replanting any of them.
        let due_indices: Vec<usize> = plots
            .iter()
            .enumerate()
            .filter(|(_, p)| p.next_event_time <= ev_time + TIME_EPS)
            .map(|(i, _)| i)
            .collect();

        events += 1;
        last_time = ev_time;

        if recipe.bonuses_when_grown.is_some() {
            for p_idx in due_indices {
                // Growing -> ProvidingBonuses -> Empty -> Replant
                if !plots[p_idx].in_providing_bonuses {
                    plots[p_idx].in_providing_bonuses = true;
                    let grown_h = plots[p_idx].active_stats().grown_hours;
                    plots[p_idx].next_event_time =
                        advance_passive_timer(ev_time, grown_h, &plan.schedule, offline_cap);
                } else {
                    plots[p_idx].in_providing_bonuses = false;
                    plots[p_idx].unwatered_fallback = None;
                    let can_auto_plant_now = plots[p_idx].detail.auto_plant
                        && can_afford_items(
                            demand.assume_infinite_inputs,
                            stock,
                            &plots[p_idx].replant_no_compost_stats.auto_item_costs,
                        );
                    let (replant_t, is_auto_replant) = if can_auto_plant_now {
                        (ev_time, true)
                    } else {
                        (
                            next_checkin_at_or_after(ev_time, &plan.schedule, lag),
                            false,
                        )
                    };
                    if replant_t > horizon_end + TIME_EPS {
                        plots[p_idx].next_event_time = f64::INFINITY;
                        continue;
                    }
                    plots[p_idx].using_init_stats = !is_auto_replant;
                    let compost_id = if is_auto_replant && !plots[p_idx].detail.auto_compost {
                        None
                    } else {
                        plots[p_idx].detail.compost_item_id.clone()
                    };
                    let (planted, compost_applied) = {
                        let plot = &plots[p_idx];
                        let (with_compost, without_compost) = if plot.using_init_stats {
                            (&plot.init_stats, &plot.init_no_compost_stats)
                        } else {
                            (&plot.replant_stats, &plot.replant_no_compost_stats)
                        };
                        apply_farming_plant_costs(
                            with_compost,
                            without_compost,
                            &plot.detail,
                            compost_id.as_deref(),
                            is_auto_replant,
                            demand.assume_infinite_inputs,
                            stock,
                            outcome,
                            rng,
                        )
                    };
                    if !planted {
                        plots[p_idx].next_event_time = f64::INFINITY;
                        continue;
                    }
                    plots[p_idx].compost_applied = compost_applied;
                    if !is_auto_replant {
                        outcome.active_overhead_hours += MANUAL_INTERACTION_OVERHEAD_HOURS;
                    }
                    let plot_id_copy = plots[p_idx].plot_id.clone();
                    let replant_depleted = consumables.fire(
                        "MelvorBase:FarmingRecipePlanted",
                        Some(&recipe.id),
                        Some(&recipe.category),
                        Some(&plot_id_copy),
                        None,
                        None,
                        None,
                        shared_consumable_stocks,
                        outcome,
                        rng,
                    );
                    if replant_depleted {
                        consumables.refresh_preservation(
                            catalog,
                            profile,
                            &plan.displaced_farming_plots,
                            &plan.displaced_ranching_lands,
                        );
                        for p in &mut plots {
                            rebuild_farming_plot_stats(p, &consumables.working_loadout);
                        }
                    }
                    if plots[p_idx].detail.watered
                        && plots[p_idx].detail.auto_water
                        && !plots[p_idx].detail.free_auto_water
                    {
                        let water_paid = try_pay_farming_automation_costs(
                            plots[p_idx].active_stats(),
                            demand.assume_infinite_inputs,
                            stock,
                            outcome,
                        );
                        if !water_paid && is_auto_replant {
                            let pid = plots[p_idx].plot_id.clone();
                            let comp = if plots[p_idx].compost_applied {
                                plots[p_idx].detail.compost_item_id.clone()
                            } else {
                                None
                            };
                            plots[p_idx].unwatered_fallback = Some(compute_farming_plot_stats(
                                catalog,
                                profile,
                                &consumables.working_loadout,
                                recipe,
                                category,
                                &pid,
                                false,
                                comp.as_deref(),
                                &plan.displaced_farming_plots,
                                &plan.displaced_ranching_lands,
                            ));
                        }
                    }
                    plots[p_idx].next_event_time = advance_passive_timer(
                        replant_t,
                        plots[p_idx].active_stats().grow_hours,
                        &plan.schedule,
                        offline_cap,
                    );
                }
            }
            continue;
        }

        // Phase 1: Grown -> Harvest all due plots at `ev_time` first
        let mut harvested_entries: Vec<(usize, bool)> = Vec::with_capacity(due_indices.len());
        let mut target_reached = false;
        for p_idx in due_indices {
            let plot_id_copy = plots[p_idx].plot_id.clone();
            let already_grown_waiting_manual = plots[p_idx].pending_manual_harvest_qty.is_some();

            // Per DLL `ActiveFarmingPlot.GrowingState/RegrowingState.TimerFiredHandler`:
            // `ReadyToHarvestProduct` (and initial `RegrowsRemaining` on first growth) are snapshotted
            // when entering `GrownState`, immediately followed by `RecipeGrown` trigger and then `Harvest()`
            // which reads live `DoublingChance`, `Experience`, and `AutomationItemCost`!
            let ready_product_qty = if let Some(q) = plots[p_idx].pending_manual_harvest_qty.take()
            {
                q
            } else {
                let snap_qty = plots[p_idx].active_stats().product_qty;
                if !plots[p_idx].is_regrowing {
                    plots[p_idx].regrows_left = plots[p_idx].active_stats().regrows;
                }
                // `ActiveFarmingPlot.HandleStateChange(GrownState)` fires `FarmingRecipeGrown`
                // (`FarmingPotion*`, `SuperFarmingPotion*`, `*Scarecrow`, `PoisonPod`).
                if consumables.fire(
                    "MelvorBase:FarmingRecipeGrown",
                    Some(&recipe.id),
                    Some(&recipe.category),
                    Some(&plot_id_copy),
                    None,
                    None,
                    None,
                    shared_consumable_stocks,
                    outcome,
                    rng,
                ) {
                    consumables.refresh_preservation(
                        catalog,
                        profile,
                        &plan.displaced_farming_plots,
                        &plan.displaced_ranching_lands,
                    );
                    for p in &mut plots {
                        rebuild_farming_plot_stats(p, &consumables.working_loadout);
                    }
                }
                snap_qty
            };

            let mut was_manual_harvest =
                !plots[p_idx].detail.auto_harvest || already_grown_waiting_manual;
            if !was_manual_harvest {
                let paid = try_pay_farming_automation_costs(
                    plots[p_idx].active_stats(),
                    demand.assume_infinite_inputs,
                    stock,
                    outcome,
                );
                if !paid {
                    let manual_t = next_checkin_at_or_after(ev_time, &plan.schedule, lag);
                    if (manual_t - ev_time).abs() <= TIME_EPS {
                        was_manual_harvest = true;
                    } else {
                        plots[p_idx].pending_manual_harvest_qty = Some(ready_product_qty);
                        plots[p_idx].next_event_time = manual_t;
                        continue;
                    }
                }
            }
            if was_manual_harvest {
                outcome.active_overhead_hours += MANUAL_INTERACTION_OVERHEAD_HOURS;
            }

            let (doubling_chance, harvest_xp) = {
                let stats_ref = plots[p_idx].active_stats();
                (stats_ref.doubling_chance, stats_ref.xp_per_harvest)
            };
            let mut qty = ready_product_qty;
            if roll_chance(rng, doubling_chance) {
                qty = qty.saturating_mul(2);
            }
            add_u64(&mut outcome.products, &recipe.product.item_id, qty);
            record_xp(outcome, "MelvorBase:Farming", harvest_xp);
            produced = produced.saturating_add(qty);
            harvests += 1;
            harvested_entries.push((p_idx, was_manual_harvest));

            // `ActiveFarmingPlot.Harvest()` fires `GainExperience` + `FarmingRecipeHarvested`
            // (`FirefliesinaJarFarming`), rebuilding remaining sibling plots immediately on depletion!
            if harvest_xp > 0.0
                && consumables.fire(
                    "MelvorBase:GainExperience",
                    Some(&recipe.id),
                    Some(&recipe.category),
                    Some(&plot_id_copy),
                    None,
                    None,
                    Some(harvest_xp),
                    shared_consumable_stocks,
                    outcome,
                    rng,
                )
            {
                consumables.refresh_preservation(
                    catalog,
                    profile,
                    &plan.displaced_farming_plots,
                    &plan.displaced_ranching_lands,
                );
                for p in &mut plots {
                    rebuild_farming_plot_stats(p, &consumables.working_loadout);
                }
            }
            if consumables.fire(
                "MelvorBase:FarmingRecipeHarvested",
                Some(&recipe.id),
                Some(&recipe.category),
                Some(&plot_id_copy),
                None,
                Some(&recipe.product.item_id),
                Some(qty as f64),
                shared_consumable_stocks,
                outcome,
                rng,
            ) {
                consumables.refresh_preservation(
                    catalog,
                    profile,
                    &plan.displaced_farming_plots,
                    &plan.displaced_ranching_lands,
                );
                for p in &mut plots {
                    rebuild_farming_plot_stats(p, &consumables.working_loadout);
                }
            }

            if target_qty > 0 && produced >= target_qty {
                target_reached = true;
                break;
            }
        }

        if target_reached {
            break;
        }

        // Phase 2: Transition harvested plots to Regrowing OR Empty -> Replant only if target not yet met
        for (p_idx, was_manual_harvest) in harvested_entries {
            if plots[p_idx].regrows_left > 0 {
                plots[p_idx].regrows_left -= 1;
                plots[p_idx].is_regrowing = true;
                let cur_regrow_hours = plots[p_idx].active_stats().regrow_hours;
                let ready =
                    advance_passive_timer(ev_time, cur_regrow_hours, &plan.schedule, offline_cap);
                plots[p_idx].next_event_time = if plots[p_idx].detail.auto_harvest {
                    ready
                } else {
                    next_checkin_at_or_after(ready, &plan.schedule, lag)
                };
            } else {
                // Replant:
                // If harvest was manual (either `!auto_harvest` or auto-harvest fell back to check-in),
                // player is ALREADY at a check-in right now -> manual replant!
                // If harvest was automatic (`auto_harvest`):
                //   - if `auto_plant` and automation stock suffices: immediately auto-compost/auto-plant/auto-water
                //   - else: wait for next check-in, then manually compost/plant/water.
                plots[p_idx].is_regrowing = false;
                plots[p_idx].unwatered_fallback = None;
                let can_auto_plant_now = plots[p_idx].detail.auto_plant
                    && can_afford_items(
                        demand.assume_infinite_inputs,
                        stock,
                        &plots[p_idx].replant_no_compost_stats.auto_item_costs,
                    );
                let (replant_t, mut is_auto_replant) = if was_manual_harvest {
                    (ev_time, false)
                } else if can_auto_plant_now {
                    (ev_time, true)
                } else {
                    (
                        next_checkin_at_or_after(ev_time, &plan.schedule, lag),
                        false,
                    )
                };

                if replant_t >= horizon_end - TIME_EPS && demand.duration_hours_cap.is_some() {
                    plots[p_idx].next_event_time = f64::INFINITY;
                    continue;
                }

                // If auto-compost consumes the last automation item before auto-plant can pay,
                // fall back gracefully to manual planting at the next check-in.
                let mut effective_replant_t = replant_t;
                plots[p_idx].using_init_stats = !is_auto_replant;
                let compost_id = if is_auto_replant && !plots[p_idx].detail.auto_compost {
                    None
                } else {
                    plots[p_idx].detail.compost_item_id.clone()
                };

                let (planted, compost_applied, fell_back_manual) = {
                    let plot = &plots[p_idx];
                    let (with_compost, without_compost) = if plot.using_init_stats {
                        (&plot.init_stats, &plot.init_no_compost_stats)
                    } else {
                        (&plot.replant_stats, &plot.replant_no_compost_stats)
                    };
                    apply_farming_plant_costs_with_fallback(
                        with_compost,
                        without_compost,
                        &plot.detail,
                        compost_id.as_deref(),
                        is_auto_replant,
                        demand.assume_infinite_inputs,
                        stock,
                        outcome,
                        rng,
                    )
                };
                if !planted {
                    plots[p_idx].next_event_time = f64::INFINITY;
                    continue;
                }
                if fell_back_manual {
                    is_auto_replant = false;
                    effective_replant_t = next_checkin_at_or_after(ev_time, &plan.schedule, lag);
                    if effective_replant_t >= horizon_end - TIME_EPS
                        && demand.duration_hours_cap.is_some()
                    {
                        plots[p_idx].next_event_time = f64::INFINITY;
                        continue;
                    }
                    plots[p_idx].using_init_stats = true;
                }

                plots[p_idx].compost_applied = compost_applied;
                let plot_id_copy = plots[p_idx].plot_id.clone();
                let replant_depleted = consumables.fire(
                    "MelvorBase:FarmingRecipePlanted",
                    Some(&recipe.id),
                    Some(&recipe.category),
                    Some(&plot_id_copy),
                    None,
                    None,
                    None,
                    shared_consumable_stocks,
                    outcome,
                    rng,
                );
                if replant_depleted {
                    consumables.refresh_preservation(
                        catalog,
                        profile,
                        &plan.displaced_farming_plots,
                        &plan.displaced_ranching_lands,
                    );
                    for p in &mut plots {
                        rebuild_farming_plot_stats(p, &consumables.working_loadout);
                    }
                }

                if !is_auto_replant && !was_manual_harvest {
                    // Separate manual replant check-in
                    outcome.active_overhead_hours += MANUAL_INTERACTION_OVERHEAD_HOURS;
                }
                if plots[p_idx].detail.watered
                    && plots[p_idx].detail.auto_water
                    && !plots[p_idx].detail.free_auto_water
                {
                    let water_paid = try_pay_farming_automation_costs(
                        plots[p_idx].active_stats(),
                        demand.assume_infinite_inputs,
                        stock,
                        outcome,
                    );
                    if !water_paid && is_auto_replant {
                        let pid = plots[p_idx].plot_id.clone();
                        let comp = if plots[p_idx].compost_applied {
                            plots[p_idx].detail.compost_item_id.clone()
                        } else {
                            None
                        };
                        plots[p_idx].unwatered_fallback = Some(compute_farming_plot_stats(
                            catalog,
                            profile,
                            &consumables.working_loadout,
                            recipe,
                            category,
                            &pid,
                            false,
                            comp.as_deref(),
                            &plan.displaced_farming_plots,
                            &plan.displaced_ranching_lands,
                        ));
                    }
                }

                // Read `regrows` and `grow_hours` AFTER `replant_depleted` rebuild & watering resolution!
                let next_regrows = plots[p_idx].active_stats().regrows;
                let next_grow_hours = plots[p_idx].active_stats().grow_hours;
                plots[p_idx].regrows_left = next_regrows;
                let ready = advance_passive_timer(
                    effective_replant_t,
                    next_grow_hours,
                    &plan.schedule,
                    offline_cap,
                );
                plots[p_idx].next_event_time = if plots[p_idx].detail.auto_harvest {
                    ready
                } else {
                    next_checkin_at_or_after(ready, &plan.schedule, lag)
                };
            }
        }
    }

    add_u64(&mut outcome.harvests_completed, &demand.demand_id, harvests);
    if demand.duration_hours_cap.is_some() && (target_qty == 0 || produced < target_qty) {
        horizon_end
    } else {
        last_time
    }
}

fn try_pay_farming_automation_costs(
    stats: &ComputedFarmingStats,
    assume_infinite: bool,
    stock: &mut BTreeMap<String, u64>,
    outcome: &mut PassiveTrialOutcome,
) -> bool {
    if !try_consume_from_stock(assume_infinite, stock, &stats.auto_item_costs) {
        return false;
    }
    for (item_id, qty) in &stats.auto_item_costs {
        add_u64(&mut outcome.automation_items_consumed, item_id, *qty);
    }
    for (curr_id, qty) in &stats.auto_currency_costs {
        record_currency_cost(outcome, curr_id, *qty);
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn apply_farming_plant_costs(
    stats_with_compost: &ComputedFarmingStats,
    stats_without_compost: &ComputedFarmingStats,
    slot: &PassiveSlotDetail,
    compost_item_id: Option<&str>,
    is_auto_replant: bool,
    assume_infinite_inputs: bool,
    stock: &mut BTreeMap<String, u64>,
    outcome: &mut PassiveTrialOutcome,
    rng: &mut Xoshiro256PlusPlus,
) -> (bool, bool) {
    let (planted, compost_applied, _) = apply_farming_plant_costs_with_fallback(
        stats_with_compost,
        stats_without_compost,
        slot,
        compost_item_id,
        is_auto_replant,
        assume_infinite_inputs,
        stock,
        outcome,
        rng,
    );
    (planted, compost_applied)
}

#[allow(clippy::too_many_arguments)]
fn apply_farming_plant_costs_with_fallback(
    stats_with_compost: &ComputedFarmingStats,
    stats_without_compost: &ComputedFarmingStats,
    slot: &PassiveSlotDetail,
    compost_item_id: Option<&str>,
    is_auto_replant: bool,
    assume_infinite_inputs: bool,
    stock: &mut BTreeMap<String, u64>,
    outcome: &mut PassiveTrialOutcome,
    rng: &mut Xoshiro256PlusPlus,
) -> (bool, bool, bool) {
    // Per DLL `ActiveFarmingPlot.PerformStateChangeAutomation()`:
    // Resolve compost availability FIRST (`PerformAutoCompost` runs before `PerformAutoPlant`),
    // then evaluate seed/preservation/automation costs against the resulting stats.
    let has_compost_stock = compost_item_id
        .is_some_and(|cid| assume_infinite_inputs || stock.get(cid).copied().unwrap_or(0) >= 1);
    let can_afford_auto_compost = !is_auto_replant
        || !slot.auto_compost
        || can_afford_items(
            assume_infinite_inputs,
            stock,
            &stats_without_compost.auto_item_costs,
        );
    let can_compost_now = has_compost_stock && can_afford_auto_compost;
    let effective_stats = if can_compost_now {
        stats_with_compost
    } else {
        stats_without_compost
    };

    // Validate seed/ingredient stock BEFORE committing compost or rolling PreservationChance.
    if !assume_infinite_inputs {
        for (id, qty) in &effective_stats.item_costs {
            if stock.get(id).copied().unwrap_or(0) < *qty {
                return (false, false, false);
            }
        }
    }

    let mut compost_applied = false;
    if let Some(cid) = compost_item_id
        && can_compost_now
    {
        let auto_compost_ok = if is_auto_replant && slot.auto_compost {
            try_pay_farming_automation_costs(
                stats_without_compost,
                assume_infinite_inputs,
                stock,
                outcome,
            )
        } else {
            true
        };
        if auto_compost_ok {
            if !roll_chance(rng, stats_without_compost.compost_preservation_chance) {
                let cost = [(cid.to_string(), 1u64)];
                let _ = try_consume_from_stock(assume_infinite_inputs, stock, &cost);
                add_u64(&mut outcome.compost_consumed, cid, 1);
            }
            compost_applied = true;
        }
    }

    let effective_stats = if compost_applied {
        stats_with_compost
    } else {
        stats_without_compost
    };

    let mut fell_back_manual = false;
    if is_auto_replant
        && !try_pay_farming_automation_costs(
            effective_stats,
            assume_infinite_inputs,
            stock,
            outcome,
        )
    {
        // Auto-plant could not afford finite automation cost (`Wine`) -> fall back to manual check-in!
        fell_back_manual = true;
    }

    let preserved = roll_chance(rng, effective_stats.preservation_chance);
    if !preserved {
        let _ = try_consume_from_stock(assume_infinite_inputs, stock, &effective_stats.item_costs);
        for (item_id, qty) in &effective_stats.item_costs {
            add_u64(&mut outcome.ingredients_consumed, item_id, *qty);
        }
        for (curr_id, qty) in &effective_stats.currency_costs {
            record_currency_cost(outcome, curr_id, *qty);
        }
    }

    (true, compost_applied, fell_back_manual)
}

// ==================== Grain Mill Simulation ====================

#[allow(clippy::too_many_arguments)]
fn simulate_grain_mill_allocation(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    plan: &SlotPartitionPlan,
    alloc: &PassiveAllocation,
    recipe_id: &str,
    start_hours: f64,
    bank_stock: &mut BTreeMap<String, u64>,
    outcome: &mut PassiveTrialOutcome,
) -> f64 {
    let Some(recipe) = catalog.grain_mill_recipes.get(recipe_id) else {
        return start_hours;
    };
    let demand = &alloc.demand;
    let loadout = demand
        .loadout_override
        .clone()
        .unwrap_or_else(|| profile.loadout_for_skill("MelvorBase:Farming"));
    let gm = compute_grain_mill_stats(
        catalog,
        profile,
        &loadout,
        recipe,
        &plan.displaced_farming_plots,
        &plan.displaced_ranching_lands,
    );
    let offline_cap = effective_offline_cap_hours(&plan.schedule, profile);
    let lag = profile.farming.manual_checkin_lag_hours;

    let horizon_end = demand
        .duration_hours_cap
        .map(|h| start_hours + h.max(0.0))
        .unwrap_or(start_hours + MAX_PASSIVE_WALL_HOURS);
    let target_qty = demand.target_quantity;
    if (target_qty == 0 && demand.duration_hours_cap.is_none())
        || demand.duration_hours_cap.is_some_and(|h| h <= 0.0)
    {
        return start_hours;
    }

    // Mill internal hopper (`GrainMillInventory`) filled up to `gm.max_stack` at initial check-in
    let mut hopper: BTreeMap<String, u64> = BTreeMap::new();
    let refill_hopper = |hopper: &mut BTreeMap<String, u64>,
                         bank: &mut BTreeMap<String, u64>,
                         assume_inf: bool|
     -> bool {
        let mut deposited_any = false;
        for (item_id, _) in &gm.item_costs {
            let cur = hopper.get(item_id).copied().unwrap_or(0);
            let space = gm.max_stack.saturating_sub(cur);
            if space == 0 {
                continue;
            }
            let deposit = if assume_inf {
                space
            } else {
                let avail = bank.get(item_id).copied().unwrap_or(0);
                let take = avail.min(space);
                if let Some(v) = bank.get_mut(item_id) {
                    *v -= take;
                }
                take
            };
            if deposit > 0 {
                *hopper.entry(item_id.clone()).or_insert(0) += deposit;
                deposited_any = true;
            }
        }
        deposited_any
    };
    let hopper_can_mill = |hopper: &BTreeMap<String, u64>| -> bool {
        gm.item_costs
            .iter()
            .all(|(id, q)| hopper.get(id).copied().unwrap_or(0) >= *q)
    };
    let hopper_below_max = |hopper: &BTreeMap<String, u64>| -> bool {
        gm.item_costs
            .iter()
            .any(|(id, _)| hopper.get(id).copied().unwrap_or(0) < gm.max_stack)
    };

    refill_hopper(&mut hopper, bank_stock, demand.assume_infinite_inputs);

    let mut t = start_hours;
    let mut produced = 0u64;
    let mut crafts = 0u64;
    let mut next_checkin =
        next_strict_scheduled_checkin(start_hours, &plan.schedule).unwrap_or(f64::INFINITY);
    let mut next_grain_tick: Option<f64> = if hopper_can_mill(&hopper) {
        Some(advance_passive_timer(
            t,
            gm.interval_hours,
            &plan.schedule,
            offline_cap,
        ))
    } else {
        None
    };

    while crafts < MAX_PASSIVE_EVENTS as u64 {
        let Some(tick_t) = next_grain_tick else {
            // Hopper ran dry: check whether bank stock can refill the hopper for at least one cycle
            // BEFORE advancing time to a future check-in or adding manual refill overhead.
            let can_refill_afford = demand.assume_infinite_inputs
                || gm.item_costs.iter().all(|(id, q)| {
                    let cur = hopper.get(id).copied().unwrap_or(0);
                    let bank_avail = bank_stock.get(id).copied().unwrap_or(0);
                    let deposit = bank_avail.min(gm.max_stack.saturating_sub(cur));
                    cur.saturating_add(deposit) >= *q
                });
            if !can_refill_afford {
                outcome.warnings.push(format!(
                    "Grain Mill recipe `{recipe_id}` halted: insufficient input stock for demand `{}`",
                    demand.demand_id
                ));
                break;
            }
            let refill_t = next_checkin_at_or_after(t, &plan.schedule, lag);
            if refill_t > horizon_end + TIME_EPS {
                break;
            }
            t = refill_t;
            refill_hopper(&mut hopper, bank_stock, demand.assume_infinite_inputs);
            outcome.active_overhead_hours += MANUAL_INTERACTION_OVERHEAD_HOURS;
            next_checkin =
                next_strict_scheduled_checkin(t, &plan.schedule).unwrap_or(f64::INFINITY);
            next_grain_tick = Some(advance_passive_timer(
                t,
                gm.interval_hours,
                &plan.schedule,
                offline_cap,
            ));
            continue;
        };

        if tick_t > horizon_end + TIME_EPS {
            break;
        }

        // Advance to `min(next_grain_tick, next_checkin)`: top up the hopper on any scheduled
        // check-in occurring strictly before the next grain tick while hopper is below max capacity.
        if next_checkin < tick_t - TIME_EPS {
            if hopper_below_max(&hopper)
                && refill_hopper(&mut hopper, bank_stock, demand.assume_infinite_inputs)
            {
                outcome.active_overhead_hours += MANUAL_INTERACTION_OVERHEAD_HOURS;
            }
            next_checkin = next_strict_scheduled_checkin(next_checkin, &plan.schedule)
                .unwrap_or(f64::INFINITY);
            continue;
        }

        t = tick_t;

        // Per DLL `FarmingGrainMillComponent.GrainTimerFiredHandler`: deterministic input removal,
        // product grant, and Farming XP (no Doubling or Preservation rolls).
        for (item_id, qty) in &gm.item_costs {
            if let Some(h) = hopper.get_mut(item_id) {
                *h = h.saturating_sub(*qty);
            }
            add_u64(&mut outcome.ingredients_consumed, item_id, *qty);
        }
        for (curr_id, qty) in &gm.currency_costs {
            record_currency_cost(outcome, curr_id, *qty);
        }

        let qty = gm.product_qty;
        add_u64(&mut outcome.products, &recipe.product.item_id, qty);
        record_xp(outcome, "MelvorBase:Farming", gm.xp_per_action);
        produced = produced.saturating_add(qty);
        crafts += 1;

        if target_qty > 0 && produced >= target_qty {
            break;
        }

        // Handle coincident scheduled check-in right at `t` (top up hopper if below max capacity)
        if next_checkin <= t + TIME_EPS {
            if hopper_below_max(&hopper)
                && refill_hopper(&mut hopper, bank_stock, demand.assume_infinite_inputs)
            {
                outcome.active_overhead_hours += MANUAL_INTERACTION_OVERHEAD_HOURS;
            }
            next_checkin =
                next_strict_scheduled_checkin(t, &plan.schedule).unwrap_or(f64::INFINITY);
        }

        next_grain_tick = if hopper_can_mill(&hopper) {
            Some(advance_passive_timer(
                t,
                gm.interval_hours,
                &plan.schedule,
                offline_cap,
            ))
        } else {
            None
        };
    }

    // Return any unmilled items sitting in the hopper back to shared bank stock for sibling allocations
    if !demand.assume_infinite_inputs {
        for (item_id, leftover) in hopper {
            if leftover > 0 {
                *bank_stock.entry(item_id).or_insert(0) += leftover;
            }
        }
    }

    add_u64(&mut outcome.harvests_completed, &demand.demand_id, crafts);
    if demand.duration_hours_cap.is_some() && (target_qty == 0 || produced < target_qty) {
        horizon_end
    } else {
        t
    }
}

// ==================== Ranching Discrete-Event Simulation ====================

struct ActiveAnimalSim {
    variant_id: Option<String>,
    grew_up: bool,
    hunger: f64,
    wants_pets: bool,
    pet_count: u32,
    is_sick: bool,
    active_treats: BTreeSet<String>,
    grow_up_time: f64,
    death_time: f64,
    next_pet_time: f64,
}

struct EnclosureSimState {
    land_id: String,
    enclosure_costs: CostBundle,
    animal_limit: u32,
    auto_buy: bool,
    maintenance: f64,
    animals: Vec<ActiveAnimalSim>,
    /// Unvariated enclosure-level stats (`variant_id = None`) used for MaintenanceInterval,
    /// FoodConsumptionInterval, ProductInterval, EnclosureMaintenanceSkipChance, and GetAnimalCosts.
    enclosure_stats: ComputedRanchingVariantStats,
    variant_stats: BTreeMap<Option<String>, ComputedRanchingVariantStats>,
    next_product_time: f64,
    next_food_time: f64,
    next_maint_time: f64,
    next_treat_time: f64,
    next_breed_time: f64,
    next_checkin_time: f64,
}

fn repair_quantity_dll(base_qty: i64, maintenance: f64) -> u64 {
    let scaled = ((base_qty / 1000) as f64) * (100.0 * (1.0 - maintenance));
    (scaled.ceil() as i64).max(1) as u64
}

fn try_repair_enclosure(
    enc: &mut EnclosureSimState,
    assume_infinite: bool,
    stock: &mut BTreeMap<String, u64>,
    outcome: &mut PassiveTrialOutcome,
) -> bool {
    if enc.maintenance >= 1.0 - TIME_EPS {
        return false;
    }
    let repair_items: Vec<(String, u64)> = enc
        .enclosure_costs
        .items
        .iter()
        .map(|item| {
            (
                item.item_id.clone(),
                repair_quantity_dll(item.quantity, enc.maintenance),
            )
        })
        .collect();
    if !try_consume_from_stock(assume_infinite, stock, &repair_items) {
        return false;
    }
    for (item_id, qty) in repair_items {
        add_u64(&mut outcome.ingredients_consumed, &item_id, qty);
    }
    for curr in &enc.enclosure_costs.currencies {
        let q = repair_quantity_dll(curr.quantity, enc.maintenance);
        record_currency_cost(outcome, &curr.currency_id, q);
    }
    enc.maintenance = 1.0;
    true
}

fn can_afford_items(
    assume_infinite: bool,
    stock: &BTreeMap<String, u64>,
    items: &[(String, u64)],
) -> bool {
    assume_infinite
        || items
            .iter()
            .all(|(id, qty)| stock.get(id).copied().unwrap_or(0) >= *qty)
}

#[allow(clippy::too_many_arguments)]
fn simulate_ranching_allocation(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    plan: &SlotPartitionPlan,
    alloc: &PassiveAllocation,
    animal_id: &str,
    target_item_id: Option<&str>,
    start_hours: f64,
    stock: &mut BTreeMap<String, u64>,
    shared_consumable_stocks: &mut BTreeMap<String, u64>,
    consumables: &mut PassiveConsumableTracker,
    outcome: &mut PassiveTrialOutcome,
    rng: &mut Xoshiro256PlusPlus,
) -> f64 {
    let Some(animal) = catalog.ranching_animals.get(animal_id) else {
        return start_hours;
    };
    let Some(primary_item) = ranching_primary_item(animal, target_item_id) else {
        return start_hours;
    };

    let demand = &alloc.demand;
    let offline_cap = effective_offline_cap_hours(&plan.schedule, profile);
    let lag = profile.ranching.manual_checkin_lag_hours;

    let horizon_end = demand
        .duration_hours_cap
        .map(|h| start_hours + h.max(0.0))
        .unwrap_or(start_hours + MAX_PASSIVE_WALL_HOURS);
    let target_qty = demand.target_quantity;
    if (target_qty == 0 && demand.duration_hours_cap.is_none())
        || demand.duration_hours_cap.is_some_and(|h| h <= 0.0)
    {
        return start_hours;
    }

    let eligible_variants: Vec<(String, f64)> = animal
        .variants
        .iter()
        .filter_map(|vr| {
            let v = catalog.ranching_animal_variants.get(&vr.variant_id)?;
            if vr.weight > 0.0
                && (v.requirements.is_empty()
                    || evaluate_requirements(&v.requirements, profile, catalog).is_unlocked())
            {
                Some((vr.variant_id.clone(), vr.weight))
            } else {
                None
            }
        })
        .collect();

    let build_enclosure_stat_bundle = |land_id: &str,
                                       animal_limit: u32,
                                       cur_loadout: &SkillLoadout|
     -> (
        ComputedRanchingVariantStats,
        BTreeMap<Option<String>, ComputedRanchingVariantStats>,
    ) {
        let enc_stats = compute_ranching_variant_stats(
            catalog,
            profile,
            cur_loadout,
            animal,
            land_id,
            None,
            animal_limit,
            &plan.displaced_farming_plots,
            &plan.displaced_ranching_lands,
        );
        let mut variant_stats: BTreeMap<Option<String>, ComputedRanchingVariantStats> =
            BTreeMap::new();
        let base_stats = if animal.base_variant.is_some() {
            compute_ranching_variant_stats(
                catalog,
                profile,
                cur_loadout,
                animal,
                land_id,
                animal.base_variant.as_deref(),
                animal_limit,
                &plan.displaced_farming_plots,
                &plan.displaced_ranching_lands,
            )
        } else {
            enc_stats.clone()
        };
        variant_stats.insert(animal.base_variant.clone(), base_stats);
        for (vid, _) in &eligible_variants {
            let vs = compute_ranching_variant_stats(
                catalog,
                profile,
                cur_loadout,
                animal,
                land_id,
                Some(vid.as_str()),
                animal_limit,
                &plan.displaced_farming_plots,
                &plan.displaced_ranching_lands,
            );
            variant_stats.insert(Some(vid.clone()), vs);
        }
        (enc_stats, variant_stats)
    };

    let rebuild_ranching_stats =
        |enclosures: &mut [EnclosureSimState], consumables: &mut PassiveConsumableTracker| {
            consumables.refresh_preservation(
                catalog,
                profile,
                &plan.displaced_farming_plots,
                &plan.displaced_ranching_lands,
            );
            for enc in enclosures.iter_mut() {
                let (enc_stats, vmap) = build_enclosure_stat_bundle(
                    &enc.land_id,
                    enc.animal_limit,
                    &consumables.working_loadout,
                );
                enc.enclosure_stats = enc_stats;
                enc.variant_stats = vmap;
            }
        };

    let spawn_animal = |t_now: f64,
                        is_free: bool,
                        enclosure_stats: &ComputedRanchingVariantStats,
                        base_stats: &ComputedRanchingVariantStats,
                        pet_immediately: bool,
                        stock: &mut BTreeMap<String, u64>,
                        shared_consumable_stocks: &mut BTreeMap<String, u64>,
                        consumables: &mut PassiveConsumableTracker,
                        outcome: &mut PassiveTrialOutcome,
                        rng: &mut Xoshiro256PlusPlus|
     -> Option<(ActiveAnimalSim, bool)> {
        if !is_free {
            // Per DLL `ActiveRanchingEnclosure.GetAnimalCosts`: purchase costs use unvariated
            // `_dummyActiveAnimals` stats (`enclosure_stats`), not `BaseVariant` (`*Child`) bonuses.
            if !try_consume_from_stock(
                demand.assume_infinite_inputs,
                stock,
                &enclosure_stats.purchase_item_costs,
            ) {
                return None;
            }
            for (item_id, qty) in &enclosure_stats.purchase_item_costs {
                add_u64(&mut outcome.ingredients_consumed, item_id, *qty);
            }
            for (curr_id, qty) in &enclosure_stats.purchase_currency_costs {
                record_currency_cost(outcome, curr_id, *qty);
            }
        }

        // Birth/purchase XP (`ActiveRanchingEnclosure.AddNewAnimal`, after `Init()` applies `BaseVariant`)
        let mut any_depleted = false;
        if base_stats.xp_to_add > 0.0 && base_stats.xp_to_add.is_finite() {
            record_xp(outcome, "MelvorBase:Ranching", base_stats.xp_to_add);
            any_depleted |= consumables.fire(
                "MelvorBase:GainExperience",
                None,
                None,
                None,
                Some(&animal.id),
                None,
                Some(base_stats.xp_to_add),
                shared_consumable_stocks,
                outcome,
                rng,
            );
        }

        // Initial treats consumed on `ActiveRanchingAnimal.Init()`
        let mut active_treats = BTreeSet::new();
        if demand.use_treats {
            for treat in &animal.treats {
                if profile.ranching.blacklisted_treats.contains(&treat.item_id) {
                    continue;
                }
                let q = treat.quantity.max(1) as u64;
                let req = [(treat.item_id.clone(), q)];
                if try_consume_from_stock(demand.assume_infinite_inputs, stock, &req) {
                    add_u64(&mut outcome.ingredients_consumed, &treat.item_id, q);
                    active_treats.insert(treat.item_id.clone());
                }
            }
        }

        let immediate_continuous_pet = plan.schedule.is_continuous() && lag <= 0.0;
        let (wants_pets, pet_count, next_pet_time) = if animal.requires_pets {
            if pet_immediately || immediate_continuous_pet {
                record_xp(outcome, "MelvorBase:Ranching", 10.0);
                any_depleted |= consumables.fire(
                    "MelvorBase:GainExperience",
                    None,
                    None,
                    None,
                    Some(&animal.id),
                    None,
                    Some(10.0),
                    shared_consumable_stocks,
                    outcome,
                    rng,
                );
                if !pet_immediately {
                    outcome.active_overhead_hours += MANUAL_INTERACTION_OVERHEAD_HOURS;
                }
                (
                    false,
                    1,
                    advance_passive_timer(
                        t_now,
                        RANCHING_PET_COOLDOWN_HOURS,
                        &plan.schedule,
                        offline_cap,
                    ),
                )
            } else {
                (true, 0, f64::INFINITY)
            }
        } else {
            (false, 0, f64::INFINITY)
        };

        let grow_up_time = if !eligible_variants.is_empty() && base_stats.base_variant_hours > 0.0 {
            advance_passive_timer(
                t_now,
                base_stats.base_variant_hours,
                &plan.schedule,
                offline_cap,
            )
        } else {
            f64::INFINITY
        };
        let death_time = if base_stats.lifespan_hours.is_finite() {
            advance_passive_timer(
                t_now,
                base_stats.lifespan_hours,
                &plan.schedule,
                offline_cap,
            )
        } else {
            f64::INFINITY
        };

        Some((
            ActiveAnimalSim {
                variant_id: animal.base_variant.clone(),
                grew_up: eligible_variants.is_empty() || base_stats.base_variant_hours <= 0.0,
                hunger: 1.0,
                wants_pets,
                pet_count,
                is_sick: false,
                active_treats,
                grow_up_time,
                death_time,
                next_pet_time,
            },
            any_depleted,
        ))
    };

    // Build enclosure states across all allocated lands
    let mut enclosures: Vec<EnclosureSimState> = Vec::with_capacity(alloc.assigned_slots.len());
    for slot_detail in &alloc.assigned_slots {
        let PassiveSlotRef::RanchingEnclosure {
            land_id,
            enclosure_id,
            animal_limit,
        } = &slot_detail.slot
        else {
            continue;
        };
        let enclosure_costs = catalog
            .ranching_enclosures
            .get(enclosure_id)
            .map(|e| e.costs.clone())
            .unwrap_or_default();

        // Compute unvariated enclosure stats (`variant_id = None`) separately from `BaseVariant` (`*Child`).
        let (mut enclosure_stats, mut variant_stats) =
            build_enclosure_stat_bundle(land_id, *animal_limit, &consumables.working_loadout);

        let mut animals = Vec::with_capacity(*animal_limit as usize);
        for _ in 0..*animal_limit {
            let base_stats_cur = variant_stats[&animal.base_variant].clone();
            if let Some((a, depleted)) = spawn_animal(
                start_hours,
                false,
                &enclosure_stats,
                &base_stats_cur,
                true,
                stock,
                shared_consumable_stocks,
                consumables,
                outcome,
                rng,
            ) {
                animals.push(a);
                if depleted {
                    rebuild_ranching_stats(&mut enclosures, consumables);
                    let (new_enc, new_vmap) = build_enclosure_stat_bundle(
                        land_id,
                        *animal_limit,
                        &consumables.working_loadout,
                    );
                    enclosure_stats = new_enc;
                    variant_stats = new_vmap;
                }
            }
        }
        if !slot_detail.auto_buy && !animals.is_empty() {
            outcome.active_overhead_hours += MANUAL_INTERACTION_OVERHEAD_HOURS;
        }

        let next_checkin_time =
            next_strict_scheduled_checkin(start_hours, &plan.schedule).unwrap_or(f64::INFINITY);

        enclosures.push(EnclosureSimState {
            land_id: land_id.clone(),
            enclosure_costs,
            animal_limit: *animal_limit,
            auto_buy: slot_detail.auto_buy,
            maintenance: 1.0,
            animals,
            next_product_time: advance_passive_timer(
                start_hours,
                enclosure_stats.product_interval_hours,
                &plan.schedule,
                offline_cap,
            ),
            next_food_time: advance_passive_timer(
                start_hours,
                enclosure_stats.food_interval_hours,
                &plan.schedule,
                offline_cap,
            ),
            next_maint_time: advance_passive_timer(
                start_hours,
                enclosure_stats.maintenance_interval_hours,
                &plan.schedule,
                offline_cap,
            ),
            next_treat_time: advance_passive_timer(
                start_hours,
                BASE_RANCHING_TREAT_HOURS,
                &plan.schedule,
                offline_cap,
            ),
            next_breed_time: advance_passive_timer(
                start_hours,
                RANCHING_BREED_INTERVAL_HOURS,
                &plan.schedule,
                offline_cap,
            ),
            next_checkin_time,
            enclosure_stats,
            variant_stats,
        });
    }

    if enclosures.is_empty() {
        return start_hours;
    }
    if enclosures.iter().all(|e| e.animals.is_empty()) {
        outcome.warnings.push(format!(
            "Ranching animal `{animal_id}` halted: insufficient finite stock to purchase initial animals for demand `{}`",
            demand.demand_id
        ));
        return start_hours;
    }

    let mut produced_primary = 0u64;
    let mut product_ticks = 0u64;
    let mut last_time = start_hours;
    let mut events = 0usize;

    // Continuous-mode pending manual check-in timestamps per enclosure (rebuy, repair, petting)
    let mut pending_manual_rebuy: Vec<f64> = vec![f64::INFINITY; enclosures.len()];

    while events < MAX_PASSIVE_EVENTS {
        // Find minimum next event timestamp across all enclosures
        let mut next_t = f64::INFINITY;
        for (e_idx, enc) in enclosures.iter().enumerate() {
            next_t = next_t
                .min(enc.next_product_time)
                .min(enc.next_food_time)
                .min(enc.next_maint_time)
                .min(enc.next_treat_time)
                .min(enc.next_breed_time)
                .min(enc.next_checkin_time)
                .min(pending_manual_rebuy[e_idx]);
            for a in &enc.animals {
                next_t = next_t
                    .min(a.grow_up_time)
                    .min(a.death_time)
                    .min(a.next_pet_time);
            }
        }

        if !next_t.is_finite() || next_t > horizon_end + TIME_EPS {
            break;
        }
        events += 1;
        last_time = next_t;

        // Exact DLL `RanchingPassiveComponent.OnTick()` order:
        //   1. _productTimer.Tick()
        //   2. _foodConsumptionTimer.Tick()
        //   3. _maintenanceTimer.Tick()
        //   4. _treatTimer.Tick()
        //   5. LandTimerQueue.Tick() (TickLifespan, TickVariant, TickPet, BreedTimer)
        //   6. Scheduled / Continuous-lag manual check-ins (rebuy, repair, pet)

        // 1. Product tick FIRST: per DLL `RanchingPassiveComponent.ProductTimerFiredHandler()`:
        //    (a) Sum products across all active enclosures/animals, floor per item, call `TryAddItem`
        //        -> fires `ActionGainItem` once per distinct item with `qty > 0` (`IronsteelRepairKit`,
        //        `DragonruneRepairKit`), immediately rebuilding stats on depletion!
        //    (b) Call `GrantRewards()` per animal -> grants XP & fires `GainExperience`
        //        (`RanchingPotion*`, `SuperRanchingPotion*`, `FirefliesinaJarRanching`), immediately
        //        rebuilding stats on depletion!
        let due_product_enclosures: Vec<usize> = enclosures
            .iter()
            .enumerate()
            .filter(|(_, enc)| enc.next_product_time <= next_t + TIME_EPS)
            .map(|(i, _)| i)
            .collect();
        if !due_product_enclosures.is_empty() {
            let mut tick_totals: BTreeMap<String, f64> = BTreeMap::new();
            for &e_idx in &due_product_enclosures {
                let enc = &enclosures[e_idx];
                let alive_count = enc.animals.len() as u32;
                let base_stats = &enc.variant_stats[&animal.base_variant];
                for a in &enc.animals {
                    let vstats = enc.variant_stats.get(&a.variant_id).unwrap_or(base_stats);
                    let happiness = compute_ranching_happiness(
                        animal,
                        a.hunger,
                        enc.maintenance,
                        a.wants_pets,
                        a.is_sick,
                        &a.active_treats,
                        alive_count,
                        vstats.flat_happiness,
                    );
                    if a.hunger > 0.0 && enc.maintenance > 0.0 {
                        for (item_id, base_mod) in &vstats.products_base {
                            let mut amt = *base_mod * happiness;
                            if roll_chance(rng, vstats.doubling_chance) {
                                amt *= 2.0;
                            }
                            *tick_totals.entry(item_id.clone()).or_insert(0.0) += amt;
                        }
                    }
                }
            }

            for (item_id, total_f64) in tick_totals {
                let qty = total_f64.floor().max(0.0) as u64;
                if qty == 0 {
                    continue;
                }
                if item_id == primary_item {
                    add_u64(&mut outcome.products, &item_id, qty);
                    produced_primary = produced_primary.saturating_add(qty);
                } else {
                    add_u64(&mut outcome.byproducts, &item_id, qty);
                }
                if consumables.fire(
                    "MelvorBase:ActionGainItem",
                    None,
                    None,
                    None,
                    Some(&animal.id),
                    Some(&item_id),
                    Some(qty as f64),
                    shared_consumable_stocks,
                    outcome,
                    rng,
                ) {
                    rebuild_ranching_stats(&mut enclosures, consumables);
                }
            }

            // Per-animal `GrantRewards()` XP + `GainExperience` trigger
            for &e_idx in &due_product_enclosures {
                let animal_len = enclosures[e_idx].animals.len();
                let alive_count = animal_len as u32;
                for a_idx in 0..animal_len {
                    let xp = {
                        let enc = &enclosures[e_idx];
                        let base_stats = &enc.variant_stats[&animal.base_variant];
                        let a = &enc.animals[a_idx];
                        let vstats = enc.variant_stats.get(&a.variant_id).unwrap_or(base_stats);
                        let happiness = compute_ranching_happiness(
                            animal,
                            a.hunger,
                            enc.maintenance,
                            a.wants_pets,
                            a.is_sick,
                            &a.active_treats,
                            alive_count,
                            vstats.flat_happiness,
                        );
                        vstats.xp_to_add * happiness
                    };
                    if xp > 0.0 && xp.is_finite() {
                        record_xp(outcome, "MelvorBase:Ranching", xp);
                        if consumables.fire(
                            "MelvorBase:GainExperience",
                            None,
                            None,
                            None,
                            Some(&animal.id),
                            None,
                            Some(xp),
                            shared_consumable_stocks,
                            outcome,
                            rng,
                        ) {
                            rebuild_ranching_stats(&mut enclosures, consumables);
                        }
                    }
                }
                let prod_interval = enclosures[e_idx].enclosure_stats.product_interval_hours;
                enclosures[e_idx].next_product_time =
                    advance_passive_timer(next_t, prod_interval, &plan.schedule, offline_cap);
            }

            product_ticks += 1;

            if target_qty > 0 && produced_primary >= target_qty {
                break;
            }
        }

        // 2-4. Food consumption, Maintenance decay, and Treats
        for e_idx in 0..enclosures.len() {
            if enclosures[e_idx].next_food_time <= next_t + TIME_EPS {
                let animal_len = enclosures[e_idx].animals.len();
                for a_idx in 0..animal_len {
                    // Per DLL `ActiveRanchingAnimal.UpdateHunger()`: `AnimalFed` (`GiantHoneycomb`)
                    // fires UNCONDITIONALLY on every food timer tick for every active animal —
                    // even grazing animals with empty `Eats` and even when food consumption fails!
                    if consumables.fire(
                        "MelvorBase:RanchingAnimalFed",
                        None,
                        None,
                        None,
                        Some(&animal.id),
                        None,
                        None,
                        shared_consumable_stocks,
                        outcome,
                        rng,
                    ) {
                        rebuild_ranching_stats(&mut enclosures, consumables);
                    }

                    let enc = &mut enclosures[e_idx];
                    let base_stats = &enc.variant_stats[&animal.base_variant];
                    let a = &mut enc.animals[a_idx];
                    let vstats = enc.variant_stats.get(&a.variant_id).unwrap_or(base_stats);
                    if roll_chance(rng, vstats.food_preservation_chance) {
                        // Preserved: hunger unchanged per DLL
                    } else if vstats.eats.is_empty() {
                        a.hunger = 1.0;
                    } else if try_consume_from_stock(
                        demand.assume_infinite_inputs,
                        stock,
                        &vstats.eats,
                    ) {
                        for (item_id, qty) in &vstats.eats {
                            add_u64(&mut outcome.ingredients_consumed, item_id, *qty);
                        }
                        a.hunger = 1.0;
                    } else {
                        a.hunger = (a.hunger - 0.1).max(0.0);
                    }
                }
                let food_interval = enclosures[e_idx].enclosure_stats.food_interval_hours;
                enclosures[e_idx].next_food_time =
                    advance_passive_timer(next_t, food_interval, &plan.schedule, offline_cap);
            }

            let enc = &mut enclosures[e_idx];
            if enc.next_maint_time <= next_t + TIME_EPS {
                if !enc.animals.is_empty()
                    && !roll_chance(rng, enc.enclosure_stats.maintenance_skip_chance)
                {
                    enc.maintenance = (enc.maintenance - 0.01).max(0.0);
                }
                // In Continuous mode, repair when Safety reaches the 0.75 threshold (immediately if lag == 0,
                // or after `lag` hours if `manual_checkin_lag_hours > 0`).
                if plan.schedule.is_continuous() && enc.maintenance < 0.75 + TIME_EPS {
                    if lag <= 0.0 {
                        if try_repair_enclosure(enc, demand.assume_infinite_inputs, stock, outcome)
                        {
                            outcome.active_overhead_hours += MANUAL_INTERACTION_OVERHEAD_HOURS;
                        }
                    } else {
                        let repair_t = next_checkin_at_or_after(next_t, &plan.schedule, lag);
                        pending_manual_rebuy[e_idx] = pending_manual_rebuy[e_idx].min(repair_t);
                    }
                }
                enc.next_maint_time = advance_passive_timer(
                    next_t,
                    enc.enclosure_stats.maintenance_interval_hours,
                    &plan.schedule,
                    offline_cap,
                );
            }

            if enc.next_treat_time <= next_t + TIME_EPS {
                for a in &mut enc.animals {
                    a.active_treats.clear();
                    if demand.use_treats {
                        for treat in &animal.treats {
                            if profile.ranching.blacklisted_treats.contains(&treat.item_id) {
                                continue;
                            }
                            let q = treat.quantity.max(1) as u64;
                            let req = [(treat.item_id.clone(), q)];
                            if try_consume_from_stock(demand.assume_infinite_inputs, stock, &req) {
                                add_u64(&mut outcome.ingredients_consumed, &treat.item_id, q);
                                a.active_treats.insert(treat.item_id.clone());
                            }
                        }
                    }
                }
                enc.next_treat_time = advance_passive_timer(
                    next_t,
                    BASE_RANCHING_TREAT_HOURS,
                    &plan.schedule,
                    offline_cap,
                );
            }
        }

        // 5. LandTimerQueue: TickLifespan (deaths & auto-buy), TickVariant, TickPet, and BreedTimer
        let at_horizon = demand.duration_hours_cap.is_some() && next_t >= horizon_end - TIME_EPS;
        for e_idx in 0..enclosures.len() {
            // 5a. TickLifespan
            let before = enclosures[e_idx].animals.len();
            enclosures[e_idx]
                .animals
                .retain(|a| a.death_time > next_t + TIME_EPS);
            let died = before - enclosures[e_idx].animals.len();
            if died > 0 && !at_horizon {
                if enclosures[e_idx].auto_buy {
                    for _ in 0..died {
                        let enc_stats = enclosures[e_idx].enclosure_stats.clone();
                        let base_stats =
                            enclosures[e_idx].variant_stats[&animal.base_variant].clone();
                        if let Some((new_a, depleted)) = spawn_animal(
                            next_t,
                            false,
                            &enc_stats,
                            &base_stats,
                            false,
                            stock,
                            shared_consumable_stocks,
                            consumables,
                            outcome,
                            rng,
                        ) {
                            if new_a.wants_pets && plan.schedule.is_continuous() && lag > 0.0 {
                                let pet_t = next_checkin_at_or_after(next_t, &plan.schedule, lag);
                                pending_manual_rebuy[e_idx] =
                                    pending_manual_rebuy[e_idx].min(pet_t);
                            }
                            enclosures[e_idx].animals.push(new_a);
                            if depleted {
                                rebuild_ranching_stats(&mut enclosures, consumables);
                            }
                        }
                    }
                } else if plan.schedule.is_continuous() {
                    let rebuy_t = next_checkin_at_or_after(next_t, &plan.schedule, lag);
                    pending_manual_rebuy[e_idx] = pending_manual_rebuy[e_idx].min(rebuy_t);
                }
            }

            // 5b. TickVariant (`BaseVariantInterval`)
            for a in &mut enclosures[e_idx].animals {
                if !a.grew_up && a.grow_up_time <= next_t + TIME_EPS {
                    a.grew_up = true;
                    a.grow_up_time = f64::INFINITY;
                    if let Some((rolled_vid, _)) =
                        roll_weighted(rng, &eligible_variants, |(_, w)| *w)
                    {
                        a.variant_id = Some(rolled_vid.clone());
                        add_u64(&mut outcome.variant_rolls, rolled_vid, 1);
                    }
                }
            }

            // 5c. TickPet (`_petCooldown`)
            let animal_len = enclosures[e_idx].animals.len();
            for a_idx in 0..animal_len {
                let mut gained_first_pet_xp = false;
                {
                    let a = &mut enclosures[e_idx].animals[a_idx];
                    if animal.requires_pets && a.next_pet_time <= next_t + TIME_EPS {
                        if plan.schedule.is_continuous() && lag <= 0.0 {
                            a.pet_count += 1;
                            if a.pet_count == 1 {
                                record_xp(outcome, "MelvorBase:Ranching", 10.0);
                                gained_first_pet_xp = true;
                            }
                            a.wants_pets = false;
                            a.next_pet_time = advance_passive_timer(
                                next_t,
                                RANCHING_PET_COOLDOWN_HOURS,
                                &plan.schedule,
                                offline_cap,
                            );
                        } else {
                            a.wants_pets = true;
                            a.next_pet_time = f64::INFINITY;
                            if plan.schedule.is_continuous() && lag > 0.0 {
                                let pet_t = next_checkin_at_or_after(next_t, &plan.schedule, lag);
                                pending_manual_rebuy[e_idx] =
                                    pending_manual_rebuy[e_idx].min(pet_t);
                            }
                        }
                    }
                }
                if gained_first_pet_xp
                    && consumables.fire(
                        "MelvorBase:GainExperience",
                        None,
                        None,
                        None,
                        Some(&animal.id),
                        None,
                        Some(10.0),
                        shared_consumable_stocks,
                        outcome,
                        rng,
                    )
                {
                    rebuild_ranching_stats(&mut enclosures, consumables);
                }
            }

            // 5d. BreedTimer (`BreedInterval` every 1h when `2 <= alive < animal_limit`)
            if enclosures[e_idx].next_breed_time <= next_t + TIME_EPS {
                let alive = enclosures[e_idx].animals.len() as u32;
                let limit = enclosures[e_idx].animal_limit;
                if alive >= 2 && alive < limit && !at_horizon {
                    let chance = {
                        let enc = &enclosures[e_idx];
                        let base_stats = &enc.variant_stats[&animal.base_variant];
                        let mut eligible_cnt = 0usize;
                        let mut sum_h = 0.0;
                        for a in &enc.animals {
                            let vstats = enc.variant_stats.get(&a.variant_id).unwrap_or(base_stats);
                            let h = compute_ranching_happiness(
                                animal,
                                a.hunger,
                                enc.maintenance,
                                a.wants_pets,
                                a.is_sick,
                                &a.active_treats,
                                alive,
                                vstats.flat_happiness,
                            );
                            sum_h += h;
                            if h >= RANCHING_BREED_HAPPINESS_REQ {
                                eligible_cnt += 1;
                            }
                        }
                        let avg_h = sum_h / (alive as f64);
                        RANCHING_BASE_BREED_CHANCE * (eligible_cnt as f64) * avg_h
                    };
                    if roll_chance(rng, chance) {
                        let enc_stats = enclosures[e_idx].enclosure_stats.clone();
                        let bs = enclosures[e_idx].variant_stats[&animal.base_variant].clone();
                        if let Some((baby, depleted)) = spawn_animal(
                            next_t,
                            true,
                            &enc_stats,
                            &bs,
                            false,
                            stock,
                            shared_consumable_stocks,
                            consumables,
                            outcome,
                            rng,
                        ) {
                            if baby.wants_pets && plan.schedule.is_continuous() && lag > 0.0 {
                                let pet_t = next_checkin_at_or_after(next_t, &plan.schedule, lag);
                                pending_manual_rebuy[e_idx] =
                                    pending_manual_rebuy[e_idx].min(pet_t);
                            }
                            enclosures[e_idx].animals.push(baby);
                            if depleted {
                                rebuild_ranching_stats(&mut enclosures, consumables);
                            }
                        }
                    }
                }
                enclosures[e_idx].next_breed_time = advance_passive_timer(
                    next_t,
                    RANCHING_BREED_INTERVAL_HOURS,
                    &plan.schedule,
                    offline_cap,
                );
            }
        }

        // 6. Scheduled check-in / continuous delayed manual check-in (rebuy empty slots, repair maintenance, pet)
        for e_idx in 0..enclosures.len() {
            let sched_due = enclosures[e_idx].next_checkin_time <= next_t + TIME_EPS;
            let manual_due = pending_manual_rebuy[e_idx] <= next_t + TIME_EPS;
            if !sched_due && !manual_due {
                continue;
            }

            if !at_horizon {
                let mut did_manual = false;
                let missing = (enclosures[e_idx].animal_limit as usize)
                    .saturating_sub(enclosures[e_idx].animals.len());
                if missing > 0 {
                    for _ in 0..missing {
                        let enc_stats = enclosures[e_idx].enclosure_stats.clone();
                        let base_stats =
                            enclosures[e_idx].variant_stats[&animal.base_variant].clone();
                        if let Some((new_a, depleted)) = spawn_animal(
                            next_t,
                            false,
                            &enc_stats,
                            &base_stats,
                            true,
                            stock,
                            shared_consumable_stocks,
                            consumables,
                            outcome,
                            rng,
                        ) {
                            enclosures[e_idx].animals.push(new_a);
                            did_manual = true;
                            if depleted {
                                rebuild_ranching_stats(&mut enclosures, consumables);
                            }
                        }
                    }
                }
                if try_repair_enclosure(
                    &mut enclosures[e_idx],
                    demand.assume_infinite_inputs,
                    stock,
                    outcome,
                ) {
                    did_manual = true;
                }
                let animal_len = enclosures[e_idx].animals.len();
                for a_idx in 0..animal_len {
                    let mut gained_first_pet_xp = false;
                    {
                        let a = &mut enclosures[e_idx].animals[a_idx];
                        if animal.requires_pets && a.wants_pets {
                            a.pet_count += 1;
                            if a.pet_count == 1 {
                                record_xp(outcome, "MelvorBase:Ranching", 10.0);
                                gained_first_pet_xp = true;
                            }
                            a.wants_pets = false;
                            a.next_pet_time = advance_passive_timer(
                                next_t,
                                RANCHING_PET_COOLDOWN_HOURS,
                                &plan.schedule,
                                offline_cap,
                            );
                            did_manual = true;
                        }
                    }
                    if gained_first_pet_xp
                        && consumables.fire(
                            "MelvorBase:GainExperience",
                            None,
                            None,
                            None,
                            Some(&animal.id),
                            None,
                            Some(10.0),
                            shared_consumable_stocks,
                            outcome,
                            rng,
                        )
                    {
                        rebuild_ranching_stats(&mut enclosures, consumables);
                    }
                }
                if did_manual {
                    outcome.active_overhead_hours += MANUAL_INTERACTION_OVERHEAD_HOURS;
                }
            }

            if manual_due {
                pending_manual_rebuy[e_idx] = f64::INFINITY;
            }
            if sched_due {
                enclosures[e_idx].next_checkin_time =
                    next_strict_scheduled_checkin(next_t, &plan.schedule).unwrap_or(f64::INFINITY);
            }
        }

        // Early halt if finite stock prevents any future production (all dead & unrebuyable, or permanently starved/broken)
        if !demand.assume_infinite_inputs {
            let any_possible_future_output = enclosures.iter().any(|enc| {
                let can_repair = enc.maintenance > 0.0 || {
                    let repair_items: Vec<(String, u64)> = enc
                        .enclosure_costs
                        .items
                        .iter()
                        .map(|item| {
                            (
                                item.item_id.clone(),
                                repair_quantity_dll(item.quantity, enc.maintenance),
                            )
                        })
                        .collect();
                    can_afford_items(false, stock, &repair_items)
                };
                if !can_repair {
                    return false;
                }
                let can_rebuy =
                    can_afford_items(false, stock, &enc.enclosure_stats.purchase_item_costs);
                if (enc.animals.len() as u32) < enc.animal_limit && can_rebuy {
                    return true;
                }
                let base_stats = &enc.variant_stats[&animal.base_variant];
                enc.animals.iter().any(|a| {
                    let vstats = enc.variant_stats.get(&a.variant_id).unwrap_or(base_stats);
                    a.hunger > 0.0
                        || vstats.eats.is_empty()
                        || can_afford_items(false, stock, &vstats.eats)
                })
            });
            if !any_possible_future_output {
                outcome.warnings.push(format!(
                    "Ranching animal `{animal_id}` halted: finite input/feed/repair stock exhausted for demand `{}`",
                    demand.demand_id
                ));
                break;
            }
        }
    }

    add_u64(
        &mut outcome.harvests_completed,
        &demand.demand_id,
        product_ticks,
    );
    if demand.duration_hours_cap.is_some() && (target_qty == 0 || produced_primary < target_qty) {
        horizon_end
    } else {
        last_time
    }
}
