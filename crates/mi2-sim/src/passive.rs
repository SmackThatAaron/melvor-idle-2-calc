use std::collections::{BTreeMap, BTreeSet};

use mi2_data::profile::{
    AfkSchedule, DepletionMode, FarmingCrop, FarmingPlotAssignment, PlayerProfile,
    RanchingEnclosureAssignment, SkillLoadout, currency_balance_key,
};
use mi2_data::requirements::evaluate_requirements;
use mi2_data::{
    ComponentRef, CostBundle, FarmingCategory, FarmingRecipe, GameCatalog, GrainMillRecipe,
    ModifierBundle, RanchingAnimal, RanchingEnclosure, TypedData,
};
use rand_core::{Rng, SeedableRng};
use rand_xoshiro::Xoshiro256PlusPlus;
use serde::{Deserialize, Serialize};

use crate::schedule::effective_offline_cap_hours;
use crate::skills::{roll_chance, roll_weighted};
use crate::stats::{
    ModifierContext, ModifierSourceKind, TICK_INTERVAL_MS, action_stats, combine_group_a,
    component_values, populate_profile_bonus_events,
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
    /// For a supply order, only these treats may be replenished. Other treats
    /// are attempted independently against finite stock. Standalone passive
    /// simulations may leave this unset to use assume_infinite_inputs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supplied_treats: Option<BTreeSet<String>>,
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
            supplied_treats: None,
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
            supplied_treats: None,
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
            supplied_treats: None,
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

    fn provides_treat(&self, id: &str) -> bool {
        self.assume_infinite_inputs
            && self
                .supplied_treats
                .as_ref()
                .is_none_or(|ids| ids.contains(id))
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
    /// In-memory continuation for sequential Mastery batches.
    #[serde(skip)]
    pub ranching: RanchContinuation,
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

/// Per-order events for a shared trial. A second demand for the same
/// animal must not claim a sibling's pet actions or minutes alive.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct PassiveEvents {
    slots: Option<(BTreeMap<String, FarmingPlotAssignment>, RanchContinuation)>,
    pets: u64,
    minutes: u64,
    peak: u64,
}

/// Complete outcome of a single stochastic passive trial produced by [`simulate_passive_trial`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PassiveTrialOutcome {
    #[serde(skip)]
    pub successor_plots: BTreeMap<String, FarmingPlotAssignment>,
    #[serde(skip)]
    pub successor_ranching: RanchContinuation,
    /// Actual pet actions, including a first pet on purchase. A full pen
    /// observed at the start of a trial is not an animal-count event.
    #[serde(skip)]
    pub ranching_pets: u64,
    #[serde(skip)]
    pub(crate) events_by_demand: BTreeMap<String, PassiveEvents>,
    /// Unavailable optional treats by demand. A failed treat never blocks feeding.
    #[serde(skip)]
    pub(crate) missed_treats: BTreeMap<String, BTreeSet<String>>,
    #[serde(skip)]
    pub ranching_pen_peaks: BTreeMap<String, u64>,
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
    /// Only collected for guide quotes. Independent plots and enclosures
    /// can then share one XP stop without assuming continuous production.
    #[serde(skip)]
    pub(crate) leveling_events: Option<Vec<(f64, f64)>>,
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
    /// Total simulated minutes alive across individuals, keyed by species ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ranching_animal_minutes_alive: BTreeMap<String, u64>,
    /// Wall-clock completion hours keyed by `demand_id`.
    pub demand_wall_hours: BTreeMap<String, f64>,
    /// Actual wall-clock start hours used when simulating each `demand_id`.
    #[serde(skip)]
    pub(crate) demand_start_hours: BTreeMap<String, f64>,
    /// Displaced Farming plot IDs (directly pluggable into `ModifierContext::displaced_farming_plots`).
    pub displaced_farming_plots: BTreeSet<String>,
    /// Displaced Ranching land IDs (directly pluggable into `ModifierContext::displaced_ranching_lands`).
    pub displaced_ranching_lands: BTreeSet<String>,
    /// Non-fatal diagnostic warnings emitted during planning or simulation.
    pub warnings: Vec<String>,
}

impl PassiveTrialOutcome {
    /// Limit progress to the demand whose inputs and time were committed.
    /// Products, costs and XP are already settled by the chain ledger.
    pub(crate) fn replay_progress(
        &self,
        target: &PassiveTarget,
        demand: &str,
        slots: &BTreeSet<String>,
    ) -> Self {
        let mut part = Self::default();
        if let Some(&n) = self.harvests_completed.get(demand) {
            part.harvests_completed.insert(demand.into(), n);
        }
        let (plots, pens) = self
            .events_by_demand
            .get(demand)
            .and_then(|e| e.slots.as_ref())
            .map_or(
                (&self.successor_plots, &self.successor_ranching),
                |(p, r)| (p, r),
            );
        for key in slots {
            if let Some(id) = key.strip_prefix("farm_plot:")
                && let Some(plot) = plots.get(id)
            {
                part.successor_plots.insert(id.into(), plot.clone());
            }
            if let Some(id) = key.strip_prefix("ranch_land:")
                && let Some(pen) = pens.lands.get(id)
                && pen.species == target.target_id()
            {
                part.successor_ranching.lands.insert(id.into(), pen.clone());
            }
        }
        if let Some(e) = self.events_by_demand.get(demand) {
            part.ranching_pets = e.pets;
            if e.peak > 0 {
                part.ranching_pen_peaks
                    .insert(target.target_id().into(), e.peak);
            }
            if e.minutes > 0 {
                part.ranching_animal_minutes_alive
                    .insert(target.target_id().into(), e.minutes);
            }
        }
        part
    }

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

fn passive_active_hours_at(
    wall_hours: f64,
    schedule: &AfkSchedule,
    offline_cap: Option<f64>,
) -> f64 {
    let Some(cap) = offline_cap else {
        return wall_hours;
    };
    match schedule {
        AfkSchedule::SingleWindow { hours, .. } if hours.is_finite() && *hours > 0.0 => {
            let windows = (wall_hours / hours).floor();
            windows * hours.min(cap) + (wall_hours - windows * hours).min(cap)
        }
        AfkSchedule::Repeating(blocks) => {
            let blocks = blocks.iter().copied().filter(|b| b.is_finite() && *b > 0.0);
            let cycle = blocks.clone().sum::<f64>();
            if cycle <= 0.0 {
                return wall_hours;
            }
            let cycles = (wall_hours / cycle).floor();
            let mut remaining = wall_hours - cycles * cycle;
            let mut active = cycles * blocks.clone().map(|b| b.min(cap)).sum::<f64>();
            for block in blocks {
                active += remaining.min(block).min(cap);
                remaining = (remaining - block).max(0.0);
            }
            active
        }
        _ => wall_hours,
    }
}

fn sanitize_lag_hours(manual_lag_hours: f64) -> f64 {
    if manual_lag_hours.is_finite() {
        manual_lag_hours.max(0.0)
    } else {
        0.0
    }
}

#[inline]
fn sanitize_duration_cap(cap: f64) -> f64 {
    if cap.is_finite() { cap.max(0.0) } else { 0.0 }
}

/// Returns the earliest check-in timestamp `>= ready_hours` under `schedule` (or `ready_hours + manual_lag_hours`
/// in `Continuous` mode).
pub(crate) fn next_checkin_at_or_after(
    ready_hours: f64,
    schedule: &AfkSchedule,
    manual_lag_hours: f64,
) -> f64 {
    if !ready_hours.is_finite() {
        return f64::INFINITY;
    }
    let ready = ready_hours.max(0.0);
    let lag = sanitize_lag_hours(manual_lag_hours);
    match schedule {
        AfkSchedule::Continuous => ready + lag,
        AfkSchedule::SingleWindow { hours, .. } => {
            if !hours.is_finite() || *hours <= 0.0 {
                return ready + lag;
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
                return ready + lag;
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
    if !start_hours.is_finite() || !duration_hours.is_finite() || duration_hours <= 0.0 {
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

pub(crate) fn detect_farming_plot_global_buff(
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
    } else if assignment.is_growing == Some(false) {
        return None;
    } else {
        let plot_cat = catalog
            .farming_plots
            .get(plot_id)
            .and_then(|p| catalog.farming_categories.get(&p.category))
            .or_else(|| catalog.farming_categories.get(&recipe.category));
        let can_water = plot_cat.is_none_or(|c| c.can_water);
        let can_compost = plot_cat.is_none_or(|c| c.can_compost);
        let mut plot_ctx = ModifierContext::for_skill("MelvorBase:Farming")
            .with_farming_plot(plot_id)
            .with_recipe(recipe_id)
            .with_category(&recipe.category)
            .with_time_weather(profile.time_weather.clone())
            .with_displace_global_buffs(true);
        plot_ctx.farming_watered = can_water && (assignment.is_watered || assignment.auto_water);
        plot_ctx.farming_compost_item_id = can_compost
            .then(|| assignment.compost_item_id.clone())
            .flatten();
        plot_ctx.suppress_profile_compost = !can_compost;
        let mut loadout = profile.loadout_for_skill("MelvorBase:Farming");
        strip_zero_stock_passive_consumables(catalog, profile, &mut loadout, None);
        let [bonus] = component_values(
            catalog,
            profile,
            &loadout,
            &plot_ctx,
            "MelvorBase:FarmingAction",
            ["PercentBonusesWhileGrowing"],
        );
        bonus.max(0.0)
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

pub(crate) fn detect_ranching_land_global_buffs(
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

/// Computes `FarmingActionStats.GetProductQuantityAdjustment`.
pub fn compute_farming_qty_adjustment(
    disease_value: f64,
    disease_prot: f64,
    pest_value: f64,
    pest_prot: f64,
) -> f64 {
    1.0 - ((pest_value - pest_prot).max(0.0) + (disease_value - disease_prot).max(0.0)) / 100.0
}

/// Computes `FarmingActionStats.GetRegrows`.
pub fn compute_farming_regrows(base_regrows: i64, flat_regrows: f64) -> u32 {
    ((base_regrows as f64) + flat_regrows).max(0.0) as u32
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

    let stats = action_stats(
        catalog,
        profile,
        loadout,
        &ctx,
        &["MelvorBase:FarmingAction", "MelvorBase:Experience"],
    );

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
    let regrows = compute_farming_regrows(recipe.regrows, flat_regrows);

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
        compute_farming_qty_adjustment(disease_value, disease_prot, pest_value, pest_prot);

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

/// Effective single-harvest cycle duration (hours) for discrete plot-wave sizing.
/// For regrowing crops that already exceed one initial growth cycle, returns the
/// smaller regrow cadence so multi-harvest waves are not masked as one wave.
pub(crate) fn farming_cycle_hours(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    recipe: &FarmingRecipe,
    quoted_hours: f64,
) -> f64 {
    let Some(category) = catalog.farming_categories.get(&recipe.category) else {
        return (recipe.base_interval / 3_600_000.0).max(TICK_INTERVAL_MS / 3_600_000.0);
    };
    let plot_id = catalog
        .farming_plots
        .values()
        .find(|p| p.category == recipe.category && profile.is_farming_plot_unlocked(&p.id))
        .map_or("", |p| p.id.as_str());
    let loadout = profile.loadout_for_skill("MelvorBase:Farming");
    let watered = category.can_water && profile.farming.default_water_plots;
    let empty = BTreeSet::new();
    let stats = compute_farming_plot_stats(
        catalog, profile, &loadout, recipe, category, plot_id, watered, None, &empty, &empty,
    );
    if stats.regrows > 0 && stats.regrow_hours > 0. && quoted_hours > stats.grow_hours + 1e-6 {
        stats.regrow_hours.min(stats.grow_hours)
    } else {
        stats.grow_hours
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
            .and_then(|a| {
                if a.crop.is_some() {
                    a.selected_compost_item_id.clone()
                } else {
                    a.compost_item_id.clone()
                }
            })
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

// A saved planting belongs to the first use of this plot only. A selected
// auto-plant recipe is not evidence that a crop is already in the ground.
struct ImportedCrop {
    ticks: u32,
    ready_qty: Option<u64>,
    regrows_after_harvest: Option<u32>,
}

impl ImportedCrop {
    fn hours(&self) -> f64 {
        f64::from(self.ticks) / (crate::stats::TICKS_PER_SECOND * 3600.0)
    }
}

fn imported_crop(
    profile: &PlayerProfile,
    plot: &str,
    recipe: &FarmingRecipe,
) -> Option<ImportedCrop> {
    let assignment = profile.farming.plot_assignments.get(plot)?;
    if assignment.recipe_id.as_deref() != Some(&recipe.id) || recipe.bonuses_when_grown.is_some() {
        return None;
    }
    let (ticks, ready_qty, regrows_after_harvest) = match assignment.crop.as_ref()? {
        FarmingCrop::Growing { ticks_left } => (*ticks_left, None, None),
        // RegrowingState decrements its counter when the timer fires.
        FarmingCrop::Regrowing {
            ticks_left,
            regrows_remaining,
        } => (*ticks_left, None, Some(regrows_remaining.saturating_sub(1))),
        FarmingCrop::Ready {
            item_id,
            quantity,
            regrows_remaining,
        } if *item_id == recipe.product.item_id => {
            (0, Some(u64::from(*quantity)), Some(*regrows_remaining))
        }
        FarmingCrop::Ready { .. } => return None,
    };
    Some(ImportedCrop {
        ticks,
        ready_qty,
        regrows_after_harvest,
    })
}

struct FirstHarvest<'a> {
    ready: f64,
    quantity: u64,
    automation: Option<&'a ComputedFarmingStats>,
    scheduled: bool,
}

#[derive(Clone, Copy)]
enum StockLookup<'a, 'b> {
    Map(&'a BTreeMap<String, u64>),
    Stock(&'a PassiveStock<'b>),
}

impl StockLookup<'_, '_> {
    #[inline]
    fn get(&self, id: &str) -> u64 {
        match self {
            Self::Map(m) => m.get(id).copied().unwrap_or(0),
            Self::Stock(s) => s.get(id),
        }
    }
}

/// Remaining items and currencies for compost and automatic harvests.
type HarvestBalances<'a, 'b> = (StockLookup<'a, 'b>, &'a BTreeMap<String, u64>);

// Forecast one collection per plot. Reserve paid automation in event order,
// including the candidate, without spending real stock or rolling preservation.
fn covered_before_planting<'a>(
    pending: impl Iterator<Item = FirstHarvest<'a>>,
    candidate: FirstHarvest<'a>,
    schedule: &AfkSchedule,
    lag: f64,
    balances: Option<HarvestBalances<'_, '_>>,
    target: u64,
) -> bool {
    let mut events: Vec<_> = pending.chain([candidate]).enumerate().collect();
    let last = events.len() - 1;
    events.sort_by(|a, b| a.1.ready.total_cmp(&b.1.ready));
    let mut items = BTreeMap::new();
    let mut currencies = BTreeMap::new();
    let mut deadline = 0.;
    let mut collections = Vec::with_capacity(last);
    for (idx, harvest) in events {
        let auto = harvest.automation.is_some_and(|stats| {
            let Some((stock, funds)) = balances else {
                return true;
            };
            if stats.auto_item_costs.is_empty() && stats.auto_currency_costs.is_empty() {
                return true;
            }
            for (id, _) in &stats.auto_item_costs {
                items.entry(id.clone()).or_insert_with(|| stock.get(id));
            }
            for (id, _) in &stats.auto_currency_costs {
                let key = currency_balance_key(funds, id);
                currencies
                    .entry(key.to_owned())
                    .or_insert_with(|| funds.get(key).copied().unwrap_or(0));
            }
            try_pay_bundle(
                false,
                &mut PassiveStock::Owned(&mut items),
                &mut currencies,
                &stats.auto_item_costs,
                &stats.auto_currency_costs,
            )
        });
        let at = if auto || harvest.scheduled {
            harvest.ready
        } else {
            next_checkin_at_or_after(harvest.ready, schedule, lag)
        };
        if idx == last {
            deadline = at;
        } else {
            collections.push((at, harvest.quantity));
        }
    }
    collections
        .into_iter()
        .filter(|(at, _)| *at <= deadline + TIME_EPS)
        .fold(0u64, |sum, (_, qty)| sum.saturating_add(qty))
        >= target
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
    first_wave: bool,
    schedule: &AfkSchedule,
    displaced_farming_plots: &BTreeSet<String>,
    displaced_ranching_lands: &BTreeSet<String>,
) -> f64 {
    estimate_farming_demand_hours_memo(
        catalog,
        profile,
        demand,
        recipe,
        category,
        slots,
        first_wave,
        schedule,
        displaced_farming_plots,
        displaced_ranching_lands,
        None,
    )
}

type FarmingStatsMemo = rustc_hash::FxHashMap<(String, bool, Option<String>), ComputedFarmingStats>;

#[allow(clippy::too_many_arguments)]
fn estimate_farming_demand_hours_memo(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    demand: &PassiveDemand,
    recipe: &FarmingRecipe,
    category: &FarmingCategory,
    slots: &[PassiveSlotDetail],
    first_wave: bool,
    schedule: &AfkSchedule,
    displaced_farming_plots: &BTreeSet<String>,
    displaced_ranching_lands: &BTreeSet<String>,
    mut stats_memo: Option<&mut FarmingStatsMemo>,
) -> f64 {
    if slots.is_empty() {
        return f64::INFINITY;
    }
    if let Some(cap) = demand.duration_hours_cap {
        let cap = sanitize_duration_cap(cap);
        if demand.target_quantity == 0 || cap <= 0.0 {
            return cap;
        }
    }
    if demand.target_quantity == 0 {
        return 0.0;
    }
    if recipe.bonuses_when_grown.is_some() {
        return demand
            .duration_hours_cap
            .map(sanitize_duration_cap)
            .unwrap_or(f64::INFINITY);
    }

    let mut loadout = demand
        .loadout_override
        .clone()
        .unwrap_or_else(|| profile.loadout_for_skill("MelvorBase:Farming"));
    strip_zero_stock_passive_consumables(catalog, profile, &mut loadout, None);
    let offline_cap = effective_offline_cap_hours(schedule, profile);
    let lag = sanitize_lag_hours(profile.farming.manual_checkin_lag_hours);

    struct EstPlot {
        detail: PassiveSlotDetail,
        init_stats: ComputedFarmingStats,
        replant_stats: ComputedFarmingStats,
        using_init: bool,
        regrows_left: u32,
        next_t: f64,
        imported_stats: Option<ComputedFarmingStats>,
        ready_qty: Option<u64>,
    }

    let mut plots: Vec<EstPlot> = Vec::with_capacity(slots.len());
    for slot in slots {
        let PassiveSlotRef::FarmingPlot { plot_id, .. } = &slot.slot else {
            continue;
        };
        let mut get_plot_stats = |pid: &str, watered: bool, compost: Option<&str>| {
            if let Some(memo) = stats_memo.as_deref_mut() {
                let key = (pid.to_owned(), watered, compost.map(str::to_owned));
                if let Some(st) = memo.get(&key) {
                    return st.clone();
                }
                let st = compute_farming_plot_stats(
                    catalog,
                    profile,
                    &loadout,
                    recipe,
                    category,
                    pid,
                    watered,
                    compost,
                    displaced_farming_plots,
                    displaced_ranching_lands,
                );
                memo.insert(key, st.clone());
                st
            } else {
                compute_farming_plot_stats(
                    catalog,
                    profile,
                    &loadout,
                    recipe,
                    category,
                    pid,
                    watered,
                    compost,
                    displaced_farming_plots,
                    displaced_ranching_lands,
                )
            }
        };
        let init_stats = get_plot_stats(plot_id, slot.watered, slot.compost_item_id.as_deref());
        let replant_compost = if slot.auto_compost {
            slot.compost_item_id.as_deref()
        } else {
            None
        };
        let replant_stats = if slot.auto_water == slot.watered
            && replant_compost == slot.compost_item_id.as_deref()
        {
            init_stats.clone()
        } else {
            get_plot_stats(plot_id, slot.auto_water, replant_compost)
        };
        let crop = if first_wave {
            imported_crop(profile, plot_id, recipe)
        } else {
            None
        };
        let imported_stats = crop.as_ref().map(|_| {
            let a = &profile.farming.plot_assignments[plot_id];
            if a.is_watered == slot.watered
                && a.compost_item_id.as_deref() == slot.compost_item_id.as_deref()
            {
                init_stats.clone()
            } else {
                get_plot_stats(plot_id, a.is_watered, a.compost_item_id.as_deref())
            }
        });
        let ready_qty = crop.as_ref().and_then(|c| c.ready_qty);
        let regrows_left = crop
            .as_ref()
            .and_then(|c| c.regrows_after_harvest)
            .unwrap_or_else(|| imported_stats.as_ref().unwrap_or(&init_stats).regrows);
        let ready = advance_passive_timer(
            0.0,
            crop.map_or(init_stats.grow_hours, |c| c.hours()),
            schedule,
            offline_cap,
        );
        let first_t = if slot.auto_harvest && ready_qty.is_none() {
            ready
        } else {
            next_checkin_at_or_after(ready, schedule, lag)
        };
        plots.push(EstPlot {
            detail: slot.clone(),
            regrows_left,
            imported_stats,
            ready_qty,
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
                .map(sanitize_duration_cap)
                .unwrap_or(f64::INFINITY);
        }
        steps += 1;
        last_t = ev_t;
        let p = &mut plots[idx];
        let st = if let Some(stats) = &p.imported_stats {
            stats
        } else if p.using_init {
            &p.init_stats
        } else {
            &p.replant_stats
        };
        let saved_qty = p.ready_qty.take();
        produced += (saved_qty.unwrap_or(st.product_qty) as f64) * (1.0 + st.doubling_chance);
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
            p.imported_stats = None;
            let (replant_t, is_auto) = if saved_qty.is_some() || !p.detail.auto_harvest {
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
            .map(sanitize_duration_cap)
            .unwrap_or(f64::INFINITY);
    }

    match demand.duration_hours_cap {
        Some(cap) => last_t.min(sanitize_duration_cap(cap)),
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

    let stats = action_stats(
        catalog,
        profile,
        loadout,
        &ctx,
        &[
            "MelvorBase:GrainMill",
            "MelvorBase:GrainMillInventory",
            "MelvorBase:Experience",
        ],
    );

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
    let mut item_costs = BTreeMap::new();
    for item in &recipe.ingredients.items {
        let quantity = ((item.quantity as f64 * (1.0 + pct_ing)) as i64).max(1) as u64;
        add_u64(&mut item_costs, &item.item_id, quantity);
    }
    let item_costs = item_costs.into_iter().collect();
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
    if let Some(cap) = demand.duration_hours_cap {
        let cap = sanitize_duration_cap(cap);
        if demand.target_quantity == 0 || cap <= 0.0 {
            return cap;
        }
    }
    if demand.target_quantity == 0 {
        return 0.0;
    }
    let mut loadout = demand
        .loadout_override
        .clone()
        .unwrap_or_else(|| profile.loadout_for_skill("MelvorBase:Farming"));
    strip_zero_stock_passive_consumables(catalog, profile, &mut loadout, None);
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
    let lag = sanitize_lag_hours(profile.farming.manual_checkin_lag_hours);

    // Max crafts per full hopper limited by `GrainMillInventory` max stack
    let crafts_per_batch = gm
        .item_costs
        .iter()
        .filter(|(_, q)| *q > 0)
        .map(|(_, q)| gm.max_stack / *q)
        .min()
        .unwrap_or(u64::MAX);
    if crafts_per_batch == 0 {
        return f64::INFINITY;
    }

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
        // Fast-forward k-1 interior crafts within a single continuous active window.
        let can_fast_forward = gm.interval_hours > 0.0
            && (schedule.is_continuous()
                || (offline_cap.is_none() && (next_t - t - gm.interval_hours).abs() <= TIME_EPS));
        if can_fast_forward && rem > 1 && hopper_crafts > 1 && steps < MAX_PASSIVE_EVENTS {
            let cap_t = demand
                .duration_hours_cap
                .map(sanitize_duration_cap)
                .unwrap_or(f64::INFINITY);
            let limit_t = next_checkin.min(cap_t);
            let time_k = if limit_t.is_finite() {
                ((limit_t - TIME_EPS - t) / gm.interval_hours)
                    .floor()
                    .max(1.0) as u64
            } else {
                rem
            };
            let k = rem
                .min(hopper_crafts)
                .min(time_k)
                .min((MAX_PASSIVE_EVENTS - steps + 1) as u64);
            if k > 1 {
                let bulk = k - 1;
                for _ in 0..bulk {
                    t += gm.interval_hours;
                }
                hopper_crafts -= bulk;
                rem -= bulk;
                steps += bulk as usize - 1;
                continue;
            }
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
        Some(cap) => t.min(sanitize_duration_cap(cap)),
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
    eats_costs: Vec<(String, u64)>,
    purchase_item_costs: Vec<(String, u64)>,
    purchase_currency_costs: Vec<(String, u64)>,
    xp_to_add: f64,
    first_pet_xp: f64,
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

    let stats = action_stats(
        catalog,
        profile,
        loadout,
        &ctx,
        &["MelvorBase:RanchingAction", "MelvorBase:Experience"],
    );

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

    // Per `GamesByMalcs.Melvor2.dll` (`ActiveRanchingAnimal.UpdateHunger()` ->
    // `TryConsumeFood(Recipe.Eats)` -> `GetFoodConsumptionTransaction(items)`), the live
    // game debits unmodified `Recipe.Eats` rather than `Stats.Eats` (`FlatEatsQuantity` /
    // `PercentEatsQuantity`). Matches `passive_audit.rs` and `catalog_feature_audit.rs`.
    let eats_costs = animal
        .eats
        .iter()
        .filter(|food| food.quantity > 0)
        .map(|food| (food.item_id.clone(), food.quantity as u64))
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
        eats_costs,
        purchase_item_costs,
        purchase_currency_costs,
        xp_to_add: stats
            .compute_xp_to_add(animal.base_experience)
            .final_value
            .max(0.0),
        first_pet_xp: stats.compute_xp_to_add(10.0).final_value.max(0.0),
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
    raw_satisfaction: f64,
    safety: f64,
    wants_pets: bool,
    is_sick: bool,
    active_treats: &BTreeSet<String>,
    same_species_count: u32,
    flat_happiness: f64,
) -> f64 {
    let mut satisfaction = raw_satisfaction;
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
    let mut loadout = demand
        .loadout_override
        .clone()
        .unwrap_or_else(|| profile.loadout_for_skill("MelvorBase:Ranching"));
    strip_zero_stock_passive_consumables(catalog, profile, &mut loadout, None);

    let active_treats: BTreeSet<String> = if demand.use_treats {
        animal
            .treats
            .iter()
            .filter(|t| !profile.ranching.blacklisted_treats.contains(&t.item_id))
            .filter(|t| {
                demand.provides_treat(&t.item_id)
                    || profile.owned_pool.bank_quantity(&t.item_id) >= t.quantity.max(1) as u64
            })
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
            0.0,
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

    // Account for offline progress cap and downtime when !auto_buy under scheduled check-ins or manual lag
    let offline_cap = effective_offline_cap_hours(schedule, profile);
    let uptime_fraction = if slot.auto_buy || !life_h.is_finite() {
        match offline_cap.filter(|c| c.is_finite() && *c > 0.0) {
            None => 1.0,
            Some(cap) => match schedule {
                AfkSchedule::Continuous => 1.0,
                AfkSchedule::SingleWindow { hours, .. } => {
                    if hours.is_finite() && *hours > 0.0 {
                        (hours.min(cap) / *hours).clamp(0.0, 1.0)
                    } else {
                        1.0
                    }
                }
                AfkSchedule::Repeating(blocks) => {
                    let valid_blocks: Vec<f64> = blocks
                        .iter()
                        .copied()
                        .filter(|b| b.is_finite() && *b > 0.0)
                        .collect();
                    let wall_per_cycle: f64 = valid_blocks.iter().sum();
                    if wall_per_cycle > 0.0 {
                        let active_per_cycle: f64 = valid_blocks.iter().map(|&b| b.min(cap)).sum();
                        (active_per_cycle / wall_per_cycle).clamp(0.0, 1.0)
                    } else {
                        1.0
                    }
                }
            },
        }
    } else {
        let death_wall = advance_passive_timer(0.0, life_h, schedule, offline_cap);
        let cycle_wall = next_checkin_at_or_after(
            death_wall,
            schedule,
            profile.ranching.manual_checkin_lag_hours,
        );
        if cycle_wall.is_finite() && cycle_wall > 0.0 {
            (life_h / cycle_wall).clamp(0.0, 1.0)
        } else if !cycle_wall.is_finite() {
            0.0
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
    if let Some(cap) = demand.duration_hours_cap {
        let cap = sanitize_duration_cap(cap);
        if demand.target_quantity == 0 || cap <= 0.0 {
            return cap;
        }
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
        Some(cap) => est.min(sanitize_duration_cap(cap)),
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
    partition_slots(
        catalog,
        profile,
        demands,
        schedule,
        Some(displace_global_buffs),
        None,
        false,
    )
}

/// A request override covers both skills. Without one each skill keeps its
/// own permission, including when they share a production or AFK plan.
pub(crate) fn partition_supply_slots(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    demands: &[PassiveDemand],
    schedule: &AfkSchedule,
    allow_displacement: Option<bool>,
    banked_extras: bool,
) -> SlotPartitionPlan {
    // Match the execution mode. A chain may replenish seeds separately
    // while still paying for compost and auto-harvest from the bank.
    partition_slots(
        catalog,
        profile,
        demands,
        schedule,
        allow_displacement,
        None,
        banked_extras,
    )
}

// Supply chains may reserve bonus enclosures. Training the animals already
// in a pen never evicts them, so their existing buffs and timers still apply.
pub(crate) fn training_slots(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    demand: PassiveDemand,
) -> SlotPartitionPlan {
    let training = match &demand.target {
        PassiveTarget::Ranching { animal_id, .. } => Some(animal_id.as_str()),
        // Mastery sets the real harvest or XP goal after it requests slots.
        PassiveTarget::Farming { recipe_id } => Some(recipe_id.as_str()),
        _ => None,
    };
    partition_slots(
        catalog,
        profile,
        std::slice::from_ref(&demand),
        &profile.afk_schedule,
        None,
        training,
        false,
    )
}

/// Read the active assignments before the legacy mirrors. A built pen on
/// locked land cannot supply a chain even if its blueprint is unlocked.
pub(crate) fn built_enclosures<'a>(
    catalog: &'a GameCatalog,
    profile: &'a PlayerProfile,
) -> impl Iterator<Item = (String, &'a RanchingEnclosure, RanchingEnclosureAssignment)> {
    let check_lands =
        !profile.ranching.unlocked_lands.is_empty() || !profile.unlocked_ranching_lands.is_empty();
    let lands: BTreeSet<_> = profile
        .ranching
        .enclosures
        .keys()
        .chain(profile.unlocked_ranching_enclosures.keys())
        .collect();
    lands.into_iter().filter_map(move |land| {
        if check_lands && !profile.is_ranching_land_unlocked(land) {
            return None;
        }
        let assignment = match profile.ranching.enclosures.get(land) {
            Some(assignment) => assignment.clone(),
            None => RanchingEnclosureAssignment {
                enclosure_id: profile.unlocked_ranching_enclosures.get(land)?.clone(),
                ..Default::default()
            },
        };
        let pen = catalog.ranching_enclosures.get(&assignment.enclosure_id)?;
        Some((land.clone(), pen, assignment))
    })
}

fn partition_slots(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    demands: &[PassiveDemand],
    schedule: &AfkSchedule,
    allow_displacement: Option<bool>,
    training: Option<&str>,
    banked_extras: bool,
) -> SlotPartitionPlan {
    let allow_farm = allow_displacement.unwrap_or(profile.farming.displace_global_buffs);
    let allow_ranch = allow_displacement.unwrap_or(profile.ranching.displace_global_buffs);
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
                if allow_farm {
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
        let mut eligible_plots: Vec<(String, Option<DisplacedGlobalBonus>)> = non_buff_plots
            .into_iter()
            .map(|p| (p, None))
            .chain(buff_plots.into_iter().map(|(p, gb)| (p, Some(gb))))
            .collect();

        if eligible_plots.is_empty() {
            warnings.push(format!(
                "No eligible unlocked Farming plots available in category `{cat_id}` (displace_global_buffs={allow_farm})"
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
        // Keep the existing automation order for ties and avoid displacing
        // another demand's imported planting when an empty plot is available.
        let priority = |idx: usize, pid: &str| {
            let recipe = &catalog.farming_recipes[demands[idx].target.target_id()];
            if let Some(crop) = imported_crop(profile, pid, recipe) {
                (0, crop.ticks)
            } else {
                let occupied = profile
                    .farming
                    .plot_assignments
                    .get(pid)
                    .is_some_and(|a| a.crop.is_some());
                (if occupied { 2 } else { 1 }, 0)
            }
        };
        let mut reserved = 0;
        for (&idx, &count) in &manual_counts {
            eligible_plots[reserved..].sort_by_key(|(pid, gb)| (gb.is_some(), priority(idx, pid)));
            reserved += count;
        }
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

                if d_count == 1 || fixed_duration_only {
                    // A lone crop can use all remaining plots. Trim redundant
                    // plantings once we know the actual plots below.
                    // Fixed-duration demands split round-robin.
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
                        let mut unreserved_details: Vec<PassiveSlotDetail> = unreserved_plots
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
                        unreserved_details.sort_by_key(|slot| match &slot.slot {
                            PassiveSlotRef::FarmingPlot { plot_id, .. } => {
                                (slot.displaces_global_buff, priority(idx, plot_id))
                            }
                            _ => unreachable!(),
                        });
                        let mut row = vec![f64::INFINITY; remaining_slots + 1];
                        let mut plot_stats_memo = FarmingStatsMemo::default();
                        for (n, cell) in
                            row.iter_mut().enumerate().take(remaining_slots + 1).skip(1)
                        {
                            *cell = estimate_farming_demand_hours_memo(
                                catalog,
                                profile,
                                demand,
                                recipe,
                                category,
                                &unreserved_details[..n],
                                true,
                                schedule,
                                &empty_set,
                                &empty_set,
                                Some(&mut plot_stats_memo),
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
        let mut auto_plots: Vec<_> = unreserved_plots.iter().collect();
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

            if !is_manual && wave == 0 {
                auto_plots[auto_cursor..]
                    .sort_by_key(|(pid, gb)| (gb.is_some(), priority(idx, pid)));
            }
            let mut assigned = Vec::with_capacity(count);
            let mut ready_quantity = 0u64;
            // Preserve minimax reservations for competing crops and explicit counts.
            let trim = training.is_none()
                && !is_manual
                && cat_demands.len() == 1
                && count > 1
                && demand.target_quantity > 0
                && demand.duration_hours_cap.is_none()
                && recipe.bonuses_when_grown.is_none();
            let loadout = trim.then(|| {
                let mut loadout = demand
                    .loadout_override
                    .clone()
                    .unwrap_or_else(|| profile.loadout_for_skill("MelvorBase:Farming"));
                // A charge can expire on planting or on a sibling's harvest.
                let expiring = loadout
                    .toolbelt
                    .values()
                    .chain(loadout.potion.iter().map(|p| &p.item_id))
                    .chain(loadout.extra_consumables.values().map(|c| &c.item_id))
                    .filter(|id| {
                        catalog
                            .items
                            .get(*id)
                            .and_then(|i| i.capabilities.toolbelt.as_ref())
                            .is_some_and(|tb| !tb.consumes_on.is_empty())
                    })
                    .cloned()
                    .collect();
                PassiveConsumableTracker::strip_items(&mut loadout, &expiring);
                loadout
            });
            let finite = !demand.assume_infinite_inputs || banked_extras;
            let available = |id: &str| {
                profile
                    .owned_pool
                    .consumable_quantities
                    .get(id)
                    .copied()
                    .unwrap_or_else(|| profile.owned_pool.bank_quantity(id))
            };
            let mut balances = (trim && finite).then(|| {
                let stock: BTreeMap<_, _> = recipe
                    .automation_costs
                    .items
                    .iter()
                    .map(|item| (item.item_id.clone(), available(&item.item_id)))
                    .collect();
                let funds = profile
                    .owned_pool
                    .currencies
                    .iter()
                    .map(|(id, n)| (id.clone(), (*n).max(0) as u64))
                    .collect();
                (stock, funds)
            });
            let mut first_harvests = Vec::new();
            let mut reserved_compost: Vec<Option<String>> = Vec::new();
            for _ in 0..count {
                let plot_entry = if is_manual {
                    let entry = &eligible_plots[manual_cursor];
                    manual_cursor += 1;
                    entry
                } else if wave == 0 {
                    let entry = auto_plots[auto_cursor];
                    auto_cursor += 1;
                    entry
                } else {
                    let w_cur = wave_cursors.entry(wave).or_insert(0);
                    let entry = &eligible_plots[*w_cur % eligible_plots.len()];
                    *w_cur += 1;
                    entry
                };
                if wave == 0
                    && demand.target_quantity > 0
                    && profile.farming.manual_checkin_lag_hours <= 0.0
                {
                    if ready_quantity >= demand.target_quantity {
                        continue;
                    }
                    ready_quantity = ready_quantity.saturating_add(
                        imported_crop(profile, &plot_entry.0, recipe)
                            .and_then(|c| c.ready_qty)
                            .unwrap_or(0),
                    );
                }
                let slot = resolve_farming_slot_detail(
                    catalog,
                    profile,
                    demand,
                    recipe,
                    category,
                    &plot_entry.0,
                    plot_entry.1.is_some(),
                );
                if let Some(loadout) = &loadout {
                    // A displacement invalidates every earlier plot's stats. Rebuild
                    // the prefix only after such a change, keeping saved timers intact.
                    let mut used_compost = None;
                    for detail in assigned.iter().chain([&slot]).skip(first_harvests.len()) {
                        let PassiveSlotRef::FarmingPlot { plot_id: pid, .. } = &detail.slot else {
                            unreachable!()
                        };
                        let crop = imported_crop(profile, pid, recipe);
                        let saved = crop
                            .as_ref()
                            .map(|_| &profile.farming.plot_assignments[pid]);
                        let compost = if let Some(a) = saved {
                            a.compost_item_id.as_deref()
                        } else if first_harvests.len() < assigned.len() {
                            // Previously reserved compost survives a stats refresh.
                            reserved_compost[first_harvests.len()].as_deref()
                        } else {
                            used_compost = detail.compost_item_id.clone().filter(|id| {
                                balances.as_mut().is_none_or(|(stock, _)| {
                                    *stock.entry(id.clone()).or_insert_with(|| available(id)) > 0
                                })
                            });
                            used_compost.as_deref()
                        };
                        let stats = compute_farming_plot_stats(
                            catalog,
                            profile,
                            loadout,
                            recipe,
                            category,
                            pid,
                            saved.map_or(detail.watered, |a| a.is_watered),
                            compost,
                            &displaced_farming_plots,
                            &displaced_ranching_lands,
                        );
                        let qty = crop.as_ref().and_then(|c| c.ready_qty);
                        let grow = crop.as_ref().map_or(stats.grow_hours, ImportedCrop::hours);
                        let ready = advance_passive_timer(
                            0.0,
                            grow,
                            schedule,
                            effective_offline_cap_hours(schedule, profile),
                        );
                        first_harvests.push((
                            ready,
                            qty.unwrap_or(stats.product_qty),
                            detail.auto_harvest && qty.is_none(),
                            stats,
                        ));
                    }
                    let mut events =
                        first_harvests
                            .iter()
                            .map(|(ready, qty, auto, stats)| FirstHarvest {
                                ready: *ready,
                                quantity: *qty,
                                scheduled: false,
                                automation: auto.then_some(stats),
                            });
                    let candidate = events.next_back().unwrap();
                    if covered_before_planting(
                        events,
                        candidate,
                        schedule,
                        profile.farming.manual_checkin_lag_hours,
                        balances.as_ref().map(|(s, f)| (StockLookup::Map(s), f)),
                        demand.target_quantity,
                    ) {
                        first_harvests.pop();
                        continue;
                    }
                    if let (Some((stock, _)), Some(id)) = (&mut balances, &used_compost) {
                        *stock.get_mut(id).unwrap() -= 1;
                    }
                    reserved_compost.push(used_compost);
                }
                if let Some(gb) = &plot_entry.1
                    && displaced_farming_plots.insert(plot_entry.0.clone())
                {
                    displaced_global_bonuses.push(gb.clone());
                    first_harvests.clear();
                }
                assigned.push(slot);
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
        struct CandidateLand<'a> {
            land_id: String,
            enclosure: &'a RanchingEnclosure,
            assignment: RanchingEnclosureAssignment,
            global_buffs: Vec<DisplacedGlobalBonus>,
        }

        let mut candidates: Vec<CandidateLand<'_>> = Vec::new();
        for (land_id, enclosure, assignment) in built_enclosures(catalog, profile) {
            let keeps_stock = training.is_some_and(|id| {
                assignment
                    .animals
                    .iter()
                    .all(|a| a.count == 0 || a.animal_id == id)
            });
            let global_buffs = if keeps_stock {
                Vec::new()
            } else {
                detect_ranching_land_global_buffs(catalog, profile, &land_id)
            };
            if !global_buffs.is_empty() && !allow_ranch {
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

        // Supply routes must not silently replace an imported herd, even
        // when it has no bonus. Training separately tracks which pens it
        // stocked itself and can legally reuse for a later species.
        let eligible = |cand: &CandidateLand<'_>, animal: &str| {
            cand.enclosure.animals.iter().any(|id| id == animal)
                && (training.is_some()
                    || allow_ranch
                    || cand
                        .assignment
                        .animals
                        .iter()
                        .all(|slot| slot.count == 0 || slot.animal_id == animal))
        };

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
                    if !used_lands.contains(&c_idx) && eligible(cand, animal_id) {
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
                    eligible(cand, animal_id)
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
        let mut ranch_rate_memo: rustc_hash::FxHashMap<(usize, usize), f64> =
            rustc_hash::FxHashMap::default();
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
                    eligible(cand, animal_id)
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
                } else if let Some(cap) = demand.duration_hours_cap
                    && (demand.target_quantity == 0 || sanitize_duration_cap(cap) <= 0.0)
                {
                    sanitize_duration_cap(cap)
                } else if demand.target_quantity == 0 {
                    0.0
                } else {
                    let animal = &catalog.ranching_animals[animal_id];
                    let Some(primary) = ranching_primary_item(animal, target_item_id.as_deref())
                    else {
                        continue;
                    };
                    let total_rate: f64 = cur_cands
                        .iter()
                        .map(|&ci| {
                            *ranch_rate_memo.entry((idx, ci)).or_insert_with(|| {
                                let slot = make_slot_detail(&candidates[ci], demand, animal_id);
                                estimate_ranching_enclosure_rate_per_hour(
                                    catalog, profile, demand, animal, &primary, &slot, schedule,
                                    &empty_set, &empty_set,
                                )
                            })
                        })
                        .sum();
                    if total_rate <= 0.0 {
                        f64::INFINITY
                    } else {
                        let est = (demand.target_quantity as f64) / total_rate;
                        match demand.duration_hours_cap {
                            Some(cap) => est.min(sanitize_duration_cap(cap)),
                            None => est,
                        }
                    }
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
                .find(|(_, c)| eligible(c, animal_id))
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
                        alloc.sequential_wave == 0,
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
        ranching: RanchContinuation::default(),
        allocations: final_allocs,
        schedule: schedule.clone(),
        displace_global_buffs: match demands.first().map(|d| &d.target) {
            Some(PassiveTarget::Ranching { .. }) if demands.len() == 1 => allow_ranch,
            Some(_) if demands.len() == 1 => allow_farm,
            _ => allow_farm || allow_ranch,
        },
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
        if let Some(v) = map.get_mut(key) {
            *v += qty;
        } else {
            map.insert(key.to_string(), qty);
        }
    }
}

fn record_arrival(
    timeline: &mut Option<&mut PassiveScheduleTimeline>,
    wall_hours: f64,
    item_id: &str,
    quantity: u64,
) {
    if let Some(timeline) = timeline {
        timeline
            .arrivals
            .push((wall_hours, item_id.to_owned(), quantity));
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

fn record_xp(outcome: &mut PassiveTrialOutcome, skill_id: &str, amount: f64, at: f64) {
    if amount > 0.0 && amount.is_finite() {
        if let Some(events) = &mut outcome.leveling_events {
            events.push((at, amount));
        }
        if let Some(v) = outcome.xp_by_skill.get_mut(skill_id) {
            *v += amount;
        } else {
            outcome.xp_by_skill.insert(skill_id.to_string(), amount);
        }
    }
}

enum PassiveStock<'a> {
    Owned(&'a mut BTreeMap<String, u64>),
    Overlay {
        pool: &'a mi2_data::profile::OwnedPool,
        overrides: BTreeMap<String, u64>,
    },
}

impl PassiveStock<'_> {
    #[inline]
    fn get(&self, id: &str) -> u64 {
        match self {
            Self::Owned(map) => map.get(id).copied().unwrap_or(0),
            Self::Overlay { pool, overrides } => overrides
                .get(id)
                .copied()
                .unwrap_or_else(|| pool.consumable_quantity(id)),
        }
    }

    #[inline]
    fn debit(&mut self, id: &str, qty: u64) {
        if qty == 0 {
            return;
        }
        match self {
            Self::Owned(map) => {
                if let Some(v) = map.get_mut(id) {
                    *v = v.saturating_sub(qty);
                }
            }
            Self::Overlay { pool, overrides } => {
                if let Some(v) = overrides.get_mut(id) {
                    *v = v.saturating_sub(qty);
                } else {
                    let cur = pool.consumable_quantity(id);
                    overrides.insert(id.to_owned(), cur.saturating_sub(qty));
                }
            }
        }
    }

    #[inline]
    fn credit(&mut self, id: String, qty: u64) {
        if qty == 0 {
            return;
        }
        match self {
            Self::Owned(map) => {
                *map.entry(id).or_insert(0) += qty;
            }
            Self::Overlay { pool, overrides } => {
                if let Some(v) = overrides.get_mut(&id) {
                    *v = v.saturating_add(qty);
                } else {
                    let cur = pool.consumable_quantity(&id);
                    overrides.insert(id, cur.saturating_add(qty));
                }
            }
        }
    }
}

fn can_afford_stock(
    assume_infinite: bool,
    stock: &PassiveStock<'_>,
    items: &[(String, u64)],
) -> bool {
    assume_infinite
        || items.iter().enumerate().all(|(idx, (id, qty))| {
            let total = items[..idx]
                .iter()
                .filter(|(previous, _)| previous == id)
                .fold(*qty, |total, (_, amount)| total.saturating_add(*amount));
            stock.get(id) >= total
        })
}

fn try_consume_from_stock(
    assume_infinite: bool,
    stock: &mut PassiveStock<'_>,
    items: &[(String, u64)],
) -> bool {
    if assume_infinite {
        return true;
    }
    if !can_afford_stock(false, stock, items) {
        return false;
    }
    for (id, qty) in items {
        stock.debit(id, *qty);
    }
    true
}

fn debit_affordable(stock: &mut BTreeMap<String, u64>, costs: &[(String, u64)]) {
    for (id, qty) in costs {
        if let Some(v) = stock.get_mut(currency_balance_key(stock, id)) {
            *v -= *qty;
        }
    }
}

// Check the entire bundle before debiting either balance. Repeated entries
// for one currency must be affordable together, just like repeated ingredients.
fn try_pay_bundle(
    infinite: bool,
    stock: &mut PassiveStock<'_>,
    funds: &mut BTreeMap<String, u64>,
    items: &[(String, u64)],
    currencies: &[(String, u64)],
) -> bool {
    if infinite {
        return true;
    }
    if !can_afford_items(false, funds, currencies) || !try_consume_from_stock(false, stock, items) {
        return false;
    }
    debit_affordable(funds, currencies);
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
    simulate_passive_trial_at(catalog, profile, plan, rng, 0.0)
}

/// Runs a single stochastic passive trial anchored at wall-clock schedule phase `elapsed_hours`.
///
/// Returned `passive_wall_hours` and `demand_wall_hours` measure elapsed duration from
/// `elapsed_hours`, while all AFK check-ins and offline progress caps align to the repeating
/// schedule anchored at `t = 0`.
pub fn simulate_passive_trial_at(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    plan: &SlotPartitionPlan,
    rng: &mut Xoshiro256PlusPlus,
    elapsed_hours: f64,
) -> PassiveTrialOutcome {
    let mut stock = PassiveStock::Overlay {
        pool: &profile.owned_pool,
        overrides: BTreeMap::new(),
    };
    let stop = PassiveStop {
        token: None,
        banked_extras: false,
        ..Default::default()
    };
    simulate_passive_trial_inner(
        catalog,
        profile,
        plan,
        rng,
        &mut stock,
        None,
        stop,
        elapsed_hours,
        None,
    )
}

/// Seeds and feed can be acquired by the recipe graph. Optional automation
/// and compost outside that graph can use only what the player has. When
/// finite, use the ordinary in-game fallback at a manual interaction.
/// Anchors passive events to `elapsed_hours`, with optional per-demand ready
/// start times (`demand_starts`) for overlapping parallel jobs whose upstream
/// preparation finishes at different check-ins.
#[allow(clippy::too_many_arguments)]
pub(crate) fn simulate_passive_order_at(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    plan: &SlotPartitionPlan,
    rng: &mut Xoshiro256PlusPlus,
    banked_extras: bool,
    token: Option<&crate::runner::SimJobToken>,
    elapsed_hours: f64,
    demand_starts: Option<&BTreeMap<String, f64>>,
) -> PassiveTrialOutcome {
    let mut stock = PassiveStock::Overlay {
        pool: &profile.owned_pool,
        overrides: BTreeMap::new(),
    };
    let stop = PassiveStop {
        token,
        banked_extras,
        ..Default::default()
    };
    simulate_passive_trial_inner(
        catalog,
        profile,
        plan,
        rng,
        &mut stock,
        None,
        stop,
        elapsed_hours,
        demand_starts,
    )
}

/// A single guild order follows the same event stream as a normal allocation.
/// Checking the actual payout avoids rerunning the prefix for guessed product
/// counts. Only time-alive goals add a clock event between ordinary ticks.
#[derive(Clone, Copy)]
pub(crate) enum PassiveGoal<'a> {
    Harvests(u64),
    Experience(f64),
    LevelingQuote(f64),
    AnimalMinutes(u64),
    Ranching {
        minutes: u64,
        items: &'a BTreeMap<String, u64>,
    },
    Pets(u64),
    Item(&'a str, u64),
    Value {
        item: Option<&'a str>,
        currency: Option<&'a str>,
        required: u64,
    },
}

impl PassiveTrialOutcome {
    pub(crate) fn item_value(
        &self,
        catalog: &GameCatalog,
        item: Option<&str>,
        currency: Option<&str>,
    ) -> u64 {
        self.products
            .iter()
            .chain(&self.byproducts)
            .filter(|(id, _)| item.is_none_or(|key| key == *id))
            .filter_map(|(id, n)| Some((&catalog.items.get(id)?.sells_for, n)))
            .filter(|(price, _)| currency.is_none_or(|key| key == price.currency_id))
            .fold(0u64, |sum, (price, n)| {
                sum.saturating_add((price.quantity.max(0) as u64).saturating_mul(*n))
            })
    }
}

#[derive(Clone, Copy, Default)]
struct PassiveStop<'a> {
    banked_extras: bool,
    token: Option<&'a crate::runner::SimJobToken>,
    goal: Option<PassiveGoal<'a>>,
}

impl PassiveStop<'_> {
    fn reached(
        self,
        catalog: &GameCatalog,
        out: &PassiveTrialOutcome,
        harvests: u64,
        minutes: u64,
    ) -> bool {
        match self.goal {
            None => false,
            Some(PassiveGoal::Harvests(n)) => harvests >= n,
            Some(PassiveGoal::Experience(xp) | PassiveGoal::LevelingQuote(xp)) => {
                out.xp_by_skill.values().sum::<f64>() + 1e-9 >= xp
            }
            Some(PassiveGoal::AnimalMinutes(n)) => minutes >= n,
            Some(PassiveGoal::Ranching {
                minutes: required,
                items,
            }) => {
                minutes >= required
                    && items.iter().all(|(id, &n)| {
                        out.products
                            .get(id)
                            .copied()
                            .unwrap_or_default()
                            .saturating_add(out.byproducts.get(id).copied().unwrap_or_default())
                            >= n
                    })
            }
            Some(PassiveGoal::Pets(n)) => out.ranching_pets >= n,
            Some(PassiveGoal::Item(id, n)) => {
                out.products
                    .get(id)
                    .copied()
                    .unwrap_or_default()
                    .saturating_add(out.byproducts.get(id).copied().unwrap_or_default())
                    >= n
            }
            Some(PassiveGoal::Value {
                item,
                currency,
                required,
            }) => out.item_value(catalog, item, currency) >= required,
        }
    }

    fn cancelled(self) -> bool {
        self.token
            .is_some_and(crate::runner::SimJobToken::is_cancelled)
    }
}

#[cfg(test)]
pub(crate) fn simulate_passive_goal(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    plan: &SlotPartitionPlan,
    rng: &mut Xoshiro256PlusPlus,
    token: &crate::runner::SimJobToken,
    goal: Option<PassiveGoal<'_>>,
) -> Option<PassiveTrialOutcome> {
    simulate_passive_goal_at(catalog, profile, plan, rng, token, goal, 0.0)
}

/// Simulates a single passive goal anchored at wall-clock schedule phase `elapsed_hours`.
///
/// Preserves exact `simulate_passive_goal` semantics when `elapsed_hours == 0.0`.
/// Returned `passive_wall_hours` and `demand_wall_hours` are batch durations relative to
/// `elapsed_hours`, while all AFK schedule check-ins, offline caps, and saved-state timers
/// advance on the schedule anchored at `t = 0`.
pub(crate) fn simulate_passive_goal_at(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    plan: &SlotPartitionPlan,
    rng: &mut Xoshiro256PlusPlus,
    token: &crate::runner::SimJobToken,
    goal: Option<PassiveGoal<'_>>,
    elapsed_hours: f64,
) -> Option<PassiveTrialOutcome> {
    let out = simulate_passive_window(catalog, profile, plan, rng, token, goal, elapsed_hours)?;
    let stop = PassiveStop {
        token: Some(token),
        goal,
        banked_extras: false,
    };
    let completed = goal.is_none()
        || stop.reached(
            catalog,
            &out,
            out.harvests_completed.values().sum(),
            out.ranching_animal_minutes_alive.values().sum(),
        );
    (completed && !stop.cancelled()).then_some(out)
}

/// A scheduled window commits partial work up to the cap. A goal still
/// ends the window early, but reaching it is not a condition for retaining
/// paid inputs, harvests, or the exact time left on a growing crop.
pub(crate) fn simulate_passive_window(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    plan: &SlotPartitionPlan,
    rng: &mut Xoshiro256PlusPlus,
    token: &crate::runner::SimJobToken,
    goal: Option<PassiveGoal<'_>>,
    elapsed_hours: f64,
) -> Option<PassiveTrialOutcome> {
    let mut stock = PassiveStock::Overlay {
        pool: &profile.owned_pool,
        overrides: BTreeMap::new(),
    };
    let stop = PassiveStop {
        token: Some(token),
        goal,
        banked_extras: false,
    };
    let out = simulate_passive_trial_inner(
        catalog,
        profile,
        plan,
        rng,
        &mut stock,
        None,
        stop,
        elapsed_hours,
        None,
    );
    (!stop.cancelled()).then_some(out)
}

pub(crate) struct PassiveScheduleTimeline {
    pub(crate) start: f64,
    pub(crate) horizon: f64,
    pub(crate) arrivals: Vec<(f64, String, u64)>,
}

pub(crate) fn simulate_passive_trial_until(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    plan: &SlotPartitionPlan,
    rng: &mut Xoshiro256PlusPlus,
    stock: &mut BTreeMap<String, u64>,
    timeline: &mut PassiveScheduleTimeline,
) -> PassiveTrialOutcome {
    let mut stock_view = PassiveStock::Owned(stock);
    simulate_passive_trial_inner(
        catalog,
        profile,
        plan,
        rng,
        &mut stock_view,
        Some(timeline),
        Default::default(),
        0.0,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn simulate_passive_trial_inner(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    plan: &SlotPartitionPlan,
    rng: &mut Xoshiro256PlusPlus,
    stock: &mut PassiveStock<'_>,
    mut timeline: Option<&mut PassiveScheduleTimeline>,
    stop: PassiveStop<'_>,
    start_offset: f64,
    demand_starts: Option<&BTreeMap<String, f64>>,
) -> PassiveTrialOutcome {
    let mut outcome = PassiveTrialOutcome {
        leveling_events: matches!(stop.goal, Some(PassiveGoal::LevelingQuote(_))).then(Vec::new),
        displaced_global_bonuses: plan.displaced_global_bonuses.clone(),
        displaced_farming_plots: plan.displaced_farming_plots.clone(),
        displaced_ranching_lands: plan.displaced_ranching_lands.clone(),
        warnings: plan.warnings.clone(),
        ..PassiveTrialOutcome::default()
    };

    // Keep currency IDs separate from item IDs. Unlimited estimates record costs
    // without drawing from the balances shared by finite slots and waves.
    let mut funds = profile
        .owned_pool
        .currencies
        .iter()
        .map(|(id, amount)| (id.clone(), (*amount).max(0) as u64))
        .collect::<BTreeMap<_, _>>();

    // Finite inputs and consumable triggers spend the same stock across allocations.
    let mut shared_trackers: Vec<(String, SkillLoadout, PassiveConsumableTracker)> = Vec::new();

    let start_offset = if start_offset.is_finite() {
        start_offset.max(0.0)
    } else {
        0.0
    };
    let earliest = timeline.as_ref().map_or(start_offset, |t| t.start);
    let alloc_starts: Vec<f64> = plan
        .allocations
        .iter()
        .map(|alloc| {
            demand_starts
                .and_then(|starts| starts.get(&alloc.demand.demand_id).copied())
                .filter(|t| t.is_finite())
                .map_or(earliest, |t| t.max(earliest))
        })
        .collect();

    // Execute allocations in ready/wave order using per-concrete-slot clocks so independent
    // plots/lands run concurrently while demands sharing a specific plot/land/Grain Mill
    // serialize cleanly.
    let mut order: Vec<usize> = (0..plan.allocations.len()).collect();
    order.sort_by(|&a, &b| {
        alloc_starts[a]
            .total_cmp(&alloc_starts[b])
            .then_with(|| {
                plan.allocations[a]
                    .sequential_wave
                    .cmp(&plan.allocations[b].sequential_wave)
            })
            .then_with(|| a.cmp(&b))
    });

    // A slot can start only after its previous owner has finished. Independent
    // allocations yield at event boundaries so a future replant cannot preempt a
    // sibling's earlier planting, harvest or consumable trigger.
    let mut previous_owner = BTreeMap::new();
    let mut predecessors = vec![Vec::new(); plan.allocations.len()];
    let mut finished = vec![None::<f64>; plan.allocations.len()];
    let mut farming: Vec<Option<FarmingProgress>> = order.iter().map(|_| None).collect();
    let mut mills: Vec<Option<MillProgress>> = order.iter().map(|_| None).collect();
    let mut ranches: Vec<Option<RanchProgress>> = order.iter().map(|_| None).collect();
    let mut streams = vec![None; order.len()];
    for &idx in &order {
        for slot in &plan.allocations[idx].assigned_slots {
            if let Some(prev) = previous_owner.insert(slot.slot.slot_key(), idx) {
                predecessors[idx].push(prev);
            }
        }
        if timeline.is_some() && !plan.allocations[idx].assigned_slots.is_empty() {
            streams[idx] = Some(Xoshiro256PlusPlus::seed_from_u64(rng.next_u64()));
        }
    }
    loop {
        if stop.cancelled() {
            break;
        }
        let ready = order.iter().filter_map(|&idx| {
            if finished[idx].is_some() {
                return None;
            }
            let start = predecessors[idx]
                .iter()
                .try_fold(alloc_starts[idx], |t, &prev| {
                    finished[prev].map(|end| t.max(end))
                })?;
            let start = if !predecessors[idx].is_empty() && !plan.schedule.is_continuous() {
                next_checkin_at_or_after(start, &plan.schedule, 0.0)
            } else {
                start
            };
            let time = farming[idx]
                .as_ref()
                .map(|state| state.next_time)
                .or_else(|| mills[idx].as_ref().map(|state| state.next_time))
                .or_else(|| ranches[idx].as_ref().map(|state| state.next_time))
                .unwrap_or(start);
            Some((idx, start, time))
        });
        let Some((idx, wave_start, event_time)) = ready.clone().min_by(|a, b| a.2.total_cmp(&b.2))
        else {
            break;
        };
        // Run uninterrupted until another slot needs the bank. Re-enter the
        // scheduler for ties so wave and allocation order remain authoritative.
        let run_until = ready
            .filter(|e| e.0 != idx)
            .map(|e| e.2)
            .fold(f64::INFINITY, f64::min);
        let run_until = (run_until - 2. * TIME_EPS).max(event_time);
        let alloc = &plan.allocations[idx];
        if alloc.assigned_slots.is_empty() {
            finished[idx] = Some(if timeline.is_some() { 0.0 } else { earliest });
            outcome
                .demand_start_hours
                .insert(alloc.demand.demand_id.clone(), wave_start);
            outcome
                .demand_wall_hours
                .insert(alloc.demand.demand_id.clone(), 0.0);
            continue;
        }

        let mut clipped;
        let alloc = if let Some(horizon) = timeline.as_ref().map(|timeline| timeline.horizon) {
            let remaining = (horizon - wave_start).max(0.0);
            clipped = alloc.clone();
            clipped.demand.duration_hours_cap = Some(
                alloc
                    .demand
                    .duration_hours_cap
                    .map_or(remaining, |cap| sanitize_duration_cap(cap).min(remaining)),
            );
            &clipped
        } else {
            alloc
        };

        // A delayed first use still owns the imported crop or herd. Only a
        // previous allocation on the same slot or an earlier timeline block
        // can have consumed it. Waiting for supplies does not clear it.
        let allow_imported =
            predecessors[idx].is_empty() && (timeline.is_none() || wave_start == 0.0);
        let rng = streams[idx].as_mut().unwrap_or(&mut *rng);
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
                    stock,
                );
                simulate_farming_allocation(
                    catalog,
                    profile,
                    plan,
                    alloc,
                    recipe_id,
                    wave_start,
                    run_until,
                    allow_imported.then_some(earliest),
                    &mut farming[idx],
                    stock,
                    &mut funds,
                    tracker,
                    &mut outcome,
                    timeline.as_deref_mut(),
                    rng,
                    stop,
                )
            }
            PassiveTarget::GrainMill { recipe_id } => simulate_grain_mill_allocation(
                catalog,
                profile,
                plan,
                alloc,
                recipe_id,
                wave_start,
                run_until,
                &mut mills[idx],
                stock,
                &mut funds,
                &mut outcome,
                timeline.as_deref_mut(),
                stop,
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
                    stock,
                );
                simulate_ranching_allocation(
                    catalog,
                    profile,
                    plan,
                    alloc,
                    animal_id,
                    target_item_id.as_deref(),
                    wave_start,
                    run_until,
                    allow_imported,
                    &mut ranches[idx],
                    stock,
                    &mut funds,
                    tracker,
                    &mut outcome,
                    timeline.as_deref_mut(),
                    rng,
                    stop,
                )
            }
        };
        if farming[idx].is_some() || mills[idx].is_some() || ranches[idx].is_some() {
            continue;
        }
        // An allocation later in the schedule can reuse a slot. Keep the
        // state at this demand's own finish in case a sibling cannot pay.
        if plan.allocations.len() > 1 {
            let mut plots = BTreeMap::new();
            let mut pens = RanchContinuation::default();
            for assigned in &alloc.assigned_slots {
                match &assigned.slot {
                    PassiveSlotRef::FarmingPlot { plot_id, .. } => {
                        if let Some(plot) = outcome.successor_plots.get(plot_id) {
                            plots.insert(plot_id.clone(), plot.clone());
                        }
                    }
                    PassiveSlotRef::RanchingEnclosure { land_id, .. } => {
                        if let Some(pen) = outcome.successor_ranching.lands.get(land_id) {
                            pens.lands.insert(land_id.clone(), pen.clone());
                        }
                    }
                    PassiveSlotRef::GrainMill { .. } => {}
                }
            }
            outcome
                .events_by_demand
                .entry(alloc.demand.demand_id.clone())
                .or_default()
                .slots = Some((plots, pens));
        }
        finished[idx] = Some(finish_t);
        let elapsed = (finish_t - wave_start).max(0.0);
        outcome
            .demand_start_hours
            .insert(alloc.demand.demand_id.clone(), wave_start);
        outcome
            .demand_wall_hours
            .insert(alloc.demand.demand_id.clone(), elapsed);
    }

    outcome.passive_wall_hours = if timeline.is_some() {
        finished.into_iter().flatten().fold(0.0_f64, f64::max)
    } else {
        let max_finish = finished.into_iter().flatten().fold(earliest, f64::max);
        (max_finish - earliest).max(0.0)
    };
    outcome
}

/// Extends a rate probe to cover one full lifecycle for every assigned slot.
pub fn passive_rate_horizon(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    plan: &SlotPartitionPlan,
    allocation: &PassiveAllocation,
    minimum_hours: f64,
) -> f64 {
    let offline_cap = effective_offline_cap_hours(&plan.schedule, profile);
    let mut loadout = allocation
        .demand
        .loadout_override
        .clone()
        .unwrap_or_else(|| profile.loadout_for_skill(allocation.demand.target.skill_id()));
    strip_zero_stock_passive_consumables(catalog, profile, &mut loadout, None);
    let mut horizon = minimum_hours;
    for slot in &allocation.assigned_slots {
        let cycle_end = match (&allocation.demand.target, &slot.slot) {
            (PassiveTarget::Farming { recipe_id }, PassiveSlotRef::FarmingPlot { plot_id, .. }) => {
                let recipe = &catalog.farming_recipes[recipe_id];
                let stats = compute_farming_plot_stats(
                    catalog,
                    profile,
                    &loadout,
                    recipe,
                    &catalog.farming_categories[&recipe.category],
                    plot_id,
                    slot.watered,
                    slot.compost_item_id.as_deref(),
                    &plan.displaced_farming_plots,
                    &plan.displaced_ranching_lands,
                );
                let mut end = 0.0;
                for harvest in 0..=stats.regrows {
                    let grow = if harvest == 0 {
                        stats.grow_hours
                    } else {
                        stats.regrow_hours
                    };
                    end = advance_passive_timer(end, grow, &plan.schedule, offline_cap);
                    if !slot.auto_harvest {
                        end = next_checkin_at_or_after(
                            end,
                            &plan.schedule,
                            profile.farming.manual_checkin_lag_hours,
                        );
                    }
                }
                end
            }
            (
                PassiveTarget::Ranching { animal_id, .. },
                PassiveSlotRef::RanchingEnclosure {
                    land_id,
                    animal_limit,
                    ..
                },
            ) => {
                let animal = &catalog.ranching_animals[animal_id];
                let stats = compute_ranching_variant_stats(
                    catalog,
                    profile,
                    &loadout,
                    animal,
                    land_id,
                    animal.base_variant.as_deref(),
                    *animal_limit,
                    &plan.displaced_farming_plots,
                    &plan.displaced_ranching_lands,
                );
                let death =
                    advance_passive_timer(0.0, stats.lifespan_hours, &plan.schedule, offline_cap);
                if slot.auto_buy {
                    death
                } else {
                    next_checkin_at_or_after(
                        death,
                        &plan.schedule,
                        profile.ranching.manual_checkin_lag_hours,
                    )
                }
            }
            _ => continue,
        };
        if cycle_end.is_finite() {
            horizon = horizon.max(cycle_end);
        }
    }
    horizon
}

// ==================== Passive Toolbelt / Potion Consumable Tracker ====================

/// Evaluates passive `potion`, `extra_consumables`, and bare `toolbelt` slots per-slot:
/// - Strips disabled, `quantity_override == Some(0)`, or zero-stock consuming `Deplete` entries
///   from their own slots without blindly deleting unrelated `loadout.equipment` or `loadout.ammo`
///   slots (protecting dual Equipment+Toolbelt items such as `MelvorBase:FarmersScythe`), while
///   still stripping matched consuming equipment slots (such as `FarmLantern`).
/// - Prevents a stripped `potion` from shadowing an enabled `extra_consumables` entry sharing the
///   same `item_id`.
/// - Keeps non-consuming `extra_consumables` behavior identical between estimators/Grain Mill and
///   Farming/Ranching simulations.
/// - Returns deduplicated active consuming toolbelt/potion tracker entries.
fn prepare_passive_loadout_consumables(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &mut SkillLoadout,
    stock_override: Option<&PassiveStock<'_>>,
    check_slot_unlocks: bool,
) -> Vec<PassiveConsumableEntry> {
    let stock_of = |item_id: &str, qty_override: Option<u64>| -> u64 {
        qty_override.unwrap_or_else(|| {
            stock_override.map_or_else(
                || profile.owned_pool.consumable_quantity(item_id),
                |map| map.get(item_id),
            )
        })
    };

    let mut entries: Vec<PassiveConsumableEntry> = Vec::new();
    let mut seen_entries: BTreeSet<String> = BTreeSet::new();
    let mut active_backed_items: BTreeSet<String> = BTreeSet::new();

    // 1. Evaluate `loadout.potion`
    let mut stripped_potion_item: Option<String> = None;
    if let Some(pot) = loadout.potion.clone() {
        let tb = catalog
            .items
            .get(&pot.item_id)
            .and_then(|item| item.capabilities.toolbelt.as_ref());
        let is_consuming = tb.is_some_and(|t| !t.consumes_on.is_empty());
        let stock = stock_of(&pot.item_id, pot.quantity_override);
        let strip = !pot.enabled
            || pot.quantity_override == Some(0)
            || (is_consuming && pot.depletion_mode == DepletionMode::Deplete && stock == 0);

        if strip {
            loadout.potion = None;
            stripped_potion_item = Some(pot.item_id);
        } else {
            active_backed_items.insert(pot.item_id.clone());
            // Matching-toolbelt-slot unlock check (mirroring `stats.rs` potion slot unlock logic)
            let potion_slot_unlocked = !check_slot_unlocks
                || tb.is_some_and(|tb| {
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
            if potion_slot_unlocked
                && is_consuming
                && let Some(tb) = tb
                && seen_entries.insert(pot.item_id.clone())
            {
                entries.push(PassiveConsumableEntry {
                    item_id: pot.item_id.clone(),
                    depletion_mode: pot.depletion_mode,
                    remaining: (pot.depletion_mode == DepletionMode::Deplete).then_some(stock),
                    has_qty_override: pot.quantity_override.is_some(),
                    preservation_chance: 0.0,
                    consumes_on: tb.consumes_on.clone(),
                });
            }
        }
    }

    // 2. Evaluate `loadout.extra_consumables` per-slot
    let mut stripped_extra_toolbelt: Vec<(String, String)> = Vec::new();
    let extra_snapshot: Vec<(String, mi2_data::profile::ConsumableSlotConfig)> = loadout
        .extra_consumables
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (slot_id, extra) in extra_snapshot {
        let is_eq_slot = loadout
            .equipment
            .get(&slot_id)
            .is_some_and(|eq_id| eq_id == &extra.item_id);
        let item = catalog.items.get(&extra.item_id);
        let eq_cap = item.and_then(|it| it.capabilities.equipment.as_ref());
        let tb_cap = item.and_then(|it| it.capabilities.toolbelt.as_ref());
        let is_consuming = if is_eq_slot {
            eq_cap.is_some_and(|eq| !eq.consumes_on.is_empty())
        } else {
            tb_cap.is_some_and(|tb| !tb.consumes_on.is_empty())
        };
        let stock = stock_of(&extra.item_id, extra.quantity_override);
        let strip = !extra.enabled
            || extra.quantity_override == Some(0)
            || (is_consuming && extra.depletion_mode == DepletionMode::Deplete && stock == 0);

        if strip {
            loadout.extra_consumables.remove(&slot_id);
            if is_eq_slot {
                loadout.equipment.remove(&slot_id);
            } else {
                stripped_extra_toolbelt.push((slot_id, extra.item_id));
            }
        } else {
            active_backed_items.insert(extra.item_id.clone());
            let slot_unlocked = !check_slot_unlocks
                || catalog.toolbelt_slots.get(&slot_id).is_none_or(|slot_def| {
                    slot_def.unlock_requirements.is_empty()
                        || evaluate_requirements(&slot_def.unlock_requirements, profile, catalog)
                            .is_unlocked()
                });
            if !is_eq_slot
                && slot_unlocked
                && is_consuming
                && let Some(tb) = tb_cap
                && seen_entries.insert(extra.item_id.clone())
            {
                entries.push(PassiveConsumableEntry {
                    item_id: extra.item_id.clone(),
                    depletion_mode: extra.depletion_mode,
                    remaining: (extra.depletion_mode == DepletionMode::Deplete).then_some(stock),
                    has_qty_override: extra.quantity_override.is_some(),
                    preservation_chance: 0.0,
                    consumes_on: tb.consumes_on.clone(),
                });
            }
        }
    }

    if let Some(pot_id) = stripped_potion_item
        && !active_backed_items.contains(&pot_id)
    {
        loadout.toolbelt.retain(|_, v| v != &pot_id);
    }
    for (slot_id, item_id) in stripped_extra_toolbelt {
        if !active_backed_items.contains(&item_id) {
            if loadout
                .toolbelt
                .get(&slot_id)
                .is_some_and(|tb_id| tb_id == &item_id)
            {
                loadout.toolbelt.remove(&slot_id);
            } else {
                loadout.toolbelt.retain(|_, v| v != &item_id);
            }
        }
    }

    // 3. Evaluate bare `loadout.toolbelt` slots not backed by an active potion or `extra_consumables`
    let mut toolbelt_to_remove: Vec<String> = Vec::new();
    for (slot_id, item_id) in &loadout.toolbelt {
        if active_backed_items.contains(item_id) {
            continue;
        }
        let Some(tb) = catalog
            .items
            .get(item_id)
            .and_then(|item| item.capabilities.toolbelt.as_ref())
        else {
            continue;
        };
        if tb.consumes_on.is_empty() {
            continue;
        }
        let stock = stock_of(item_id, None);
        if stock == 0 {
            toolbelt_to_remove.push(slot_id.clone());
            continue;
        }
        let slot_unlocked = !check_slot_unlocks
            || catalog.toolbelt_slots.get(slot_id).is_none_or(|slot_def| {
                slot_def.unlock_requirements.is_empty()
                    || evaluate_requirements(&slot_def.unlock_requirements, profile, catalog)
                        .is_unlocked()
            });
        if slot_unlocked && seen_entries.insert(item_id.clone()) {
            entries.push(PassiveConsumableEntry {
                item_id: item_id.clone(),
                depletion_mode: DepletionMode::Deplete,
                remaining: Some(stock),
                has_qty_override: false,
                preservation_chance: 0.0,
                consumes_on: tb.consumes_on.clone(),
            });
        }
    }
    for slot_id in toolbelt_to_remove {
        loadout.toolbelt.remove(&slot_id);
    }

    entries
}

/// Strips any disabled, `quantity_override == Some(0)`, or zero-stock `Deplete` consuming potion,
/// `extra_consumables` entry, or bare consuming `toolbelt` slot (`!tb.consumes_on.is_empty()`)
/// from `loadout`. Preserves `Infinite`/`SelfSustain`, non-consuming items, dual-capability
/// equipment slots, and positive-stock consumables.
fn strip_zero_stock_passive_consumables(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &mut SkillLoadout,
    stock_override: Option<&PassiveStock<'_>>,
) {
    let _ = prepare_passive_loadout_consumables(catalog, profile, loadout, stock_override, false);
}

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
    shared_consumable_stocks: &PassiveStock<'_>,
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
        shared_consumable_stocks: &PassiveStock<'_>,
    ) -> Self {
        let mut working_loadout = base_loadout.clone();
        let entries = prepare_passive_loadout_consumables(
            catalog,
            profile,
            &mut working_loadout,
            Some(shared_consumable_stocks),
            true,
        );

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
        shared_consumable_stocks: &PassiveStock<'_>,
    ) {
        let mut newly_depleted: BTreeSet<String> = BTreeSet::new();
        for entry in &mut self.entries {
            if entry.depletion_mode == DepletionMode::Deplete && !entry.has_qty_override {
                let avail = shared_consumable_stocks.get(&entry.item_id);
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
            let [pres] = component_values(
                catalog,
                profile,
                &self.working_loadout,
                &ctx,
                "MelvorBase:Toolbelt",
                ["PreservationChance"],
            );
            entry.preservation_chance = pres;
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
        shared_consumable_stocks: &mut PassiveStock<'_>,
        outcome: &mut PassiveTrialOutcome,
        rng: &mut Xoshiro256PlusPlus,
    ) -> bool {
        if self.entries.is_empty() {
            return false;
        }
        let mut newly_depleted: BTreeSet<String> = BTreeSet::new();
        for entry in &mut self.entries {
            if entry.depletion_mode == DepletionMode::Deplete && !entry.has_qty_override {
                let available = shared_consumable_stocks.get(&entry.item_id);
                entry.remaining = Some(entry.remaining.unwrap_or(0).min(available));
            }
            if entry.remaining == Some(0) {
                newly_depleted.insert(entry.item_id.clone());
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
                    if !entry.has_qty_override {
                        shared_consumable_stocks.debit(&entry.item_id, 1);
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

struct FarmingProgress {
    plots: Vec<PlotSimState>,
    produced: u64,
    harvests: u64,
    events: usize,
    last_time: f64,
    next_time: f64,
    loadout: SkillLoadout,
}

struct PlotSimState {
    imported_stats: Option<ComputedFarmingStats>,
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
    /// Product quantity at maturity, before a later manual collection.
    pending_manual_harvest_qty: Option<u64>,
    pending_manual_plant: bool,
    /// Recomputed unwatered stats for the current lifecycle when finite auto-water failed.
    unwatered_fallback: Option<ComputedFarmingStats>,
    regrows_left: u32,
    next_event_time: f64,
    in_providing_bonuses: bool,
}

impl PlotSimState {
    fn active_stats(&self) -> &ComputedFarmingStats {
        if let Some(stats) = &self.imported_stats {
            return stats;
        }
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
    run_until: f64,
    imported_at: Option<f64>,
    pending: &mut Option<FarmingProgress>,
    stock: &mut PassiveStock<'_>,
    funds: &mut BTreeMap<String, u64>,
    consumables: &mut PassiveConsumableTracker,
    outcome: &mut PassiveTrialOutcome,
    mut timeline: Option<&mut PassiveScheduleTimeline>,
    rng: &mut Xoshiro256PlusPlus,
    stop: PassiveStop<'_>,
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
    let unlimited_extras = demand.assume_infinite_inputs && !stop.banked_extras;
    let offline_cap = effective_offline_cap_hours(&plan.schedule, profile);
    let lag = sanitize_lag_hours(profile.farming.manual_checkin_lag_hours);

    let saved_stats = |plot_id: &str, loadout: &SkillLoadout| {
        let a = &profile.farming.plot_assignments[plot_id];
        compute_farming_plot_stats(
            catalog,
            profile,
            loadout,
            recipe,
            category,
            plot_id,
            a.is_watered,
            a.compost_item_id.as_deref(),
            &plan.displaced_farming_plots,
            &plan.displaced_ranching_lands,
        )
    };
    let rebuild_farming_plot_stats = |plot: &mut PlotSimState, cur_loadout: &SkillLoadout| {
        if plot.imported_stats.is_some() {
            plot.imported_stats = Some(saved_stats(&plot.plot_id, cur_loadout));
        }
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
        .map(|h| {
            if h.is_finite() {
                start_hours + h.max(0.0)
            } else {
                start_hours
            }
        })
        .unwrap_or(start_hours + MAX_PASSIVE_WALL_HOURS);
    let target_qty = demand.target_quantity;
    if (target_qty == 0 && demand.duration_hours_cap.is_none() && stop.goal.is_none())
        || demand
            .duration_hours_cap
            .is_some_and(|h| !h.is_finite() || h <= 0.0)
    {
        return start_hours;
    }
    if recipe.bonuses_when_grown.is_some()
        && (target_qty > 0 || stop.goal.is_some())
        && demand.duration_hours_cap.is_none()
    {
        outcome.warnings.push(format!(
            "Farming recipe `{recipe_id}` provides BonusesWhenGrown and yields 0 harvestable items"
        ));
        return start_hours;
    }

    // A shared minimax reservation may include spare plots. Charge only for
    // crops that can help finish this order, using the actual schedule phase.
    let covered_without_planting =
        |plots: &[PlotSimState],
         plot: &PlotSimState,
         auto_replant: bool,
         already_composted: bool,
         start: f64,
         produced: u64,
         tracker: &PassiveConsumableTracker,
         stock: &PassiveStock<'_>,
         funds: &BTreeMap<String, u64>| {
            if target_qty == 0
                || demand.duration_hours_cap.is_some()
                || stop.goal.is_some()
                || demand.slot_override.is_some()
                || plots.is_empty()
                || tracker
                    .entries
                    .iter()
                    .any(|e| e.remaining.is_some_and(|n| n > 0))
            {
                return false;
            }
            let (with, without) = if auto_replant {
                (&plot.replant_stats, &plot.replant_no_compost_stats)
            } else {
                (&plot.init_stats, &plot.init_no_compost_stats)
            };
            let compost = already_composted
                || ((!auto_replant || plot.detail.auto_compost)
                    && can_apply_compost(
                        with,
                        without,
                        plot.detail.compost_item_id.as_deref(),
                        auto_replant,
                        demand.assume_infinite_inputs,
                        unlimited_extras,
                        stock,
                        funds,
                    ));
            let stats = if compost { with } else { without };
            let ready = advance_passive_timer(start, stats.grow_hours, &plan.schedule, offline_cap);
            let candidate = FirstHarvest {
                ready,
                quantity: 0,
                scheduled: false,
                automation: plot.detail.auto_harvest.then_some(stats),
            };
            let pending = plots
                .iter()
                .filter(|p| p.next_event_time.is_finite() && !p.pending_manual_plant)
                .map(|p| FirstHarvest {
                    ready: p.next_event_time,
                    scheduled: p.pending_manual_harvest_qty.is_some(),
                    quantity: p
                        .pending_manual_harvest_qty
                        .unwrap_or(p.active_stats().product_qty),
                    automation: (p.pending_manual_harvest_qty.is_none() && p.detail.auto_harvest)
                        .then_some(p.active_stats()),
                });
            covered_before_planting(
                pending,
                candidate,
                &plan.schedule,
                lag,
                (!unlimited_extras).then_some((StockLookup::Stock(stock), funds)),
                target_qty.saturating_sub(produced),
            )
        };

    // Initialize plots at `start_hours`
    let FarmingProgress {
        mut plots,
        mut produced,
        mut harvests,
        mut last_time,
        mut events,
        loadout,
        ..
    } = pending.take().unwrap_or_else(|| FarmingProgress {
        plots: Vec::with_capacity(alloc.assigned_slots.len()),
        produced: 0,
        harvests: 0,
        last_time: start_hours,
        next_time: start_hours,
        events: 0,
        loadout: consumables.working_loadout.clone(),
    });
    if loadout != consumables.working_loadout {
        for plot in &mut plots {
            rebuild_farming_plot_stats(plot, &consumables.working_loadout);
        }
    }
    let initial_slots = if plots.is_empty() {
        alloc.assigned_slots.as_slice()
    } else {
        &[]
    };
    for slot_detail in initial_slots {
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
        let replant_compost = if slot_detail.auto_compost {
            slot_detail.compost_item_id.as_deref()
        } else {
            None
        };
        let replant_stats = if slot_detail.auto_water == slot_detail.watered
            && replant_compost == slot_detail.compost_item_id.as_deref()
        {
            init_stats.clone()
        } else if slot_detail.auto_water == slot_detail.watered && replant_compost.is_none() {
            init_no_compost_stats.clone()
        } else {
            compute_farming_plot_stats(
                catalog,
                profile,
                &consumables.working_loadout,
                recipe,
                category,
                plot_id,
                slot_detail.auto_water,
                replant_compost,
                &plan.displaced_farming_plots,
                &plan.displaced_ranching_lands,
            )
        };
        let replant_no_compost_stats =
            if slot_detail.auto_compost && slot_detail.compost_item_id.is_some() {
                if slot_detail.auto_water == slot_detail.watered {
                    init_no_compost_stats.clone()
                } else {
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
                }
            } else {
                replant_stats.clone()
            };

        let mut plot_state = PlotSimState {
            imported_stats: None,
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
            pending_manual_plant: false,
            unwatered_fallback: None,
            next_event_time: f64::INFINITY,
            in_providing_bonuses: false,
        };

        if let Some(imported_at) = imported_at
            && let Some(crop) = imported_crop(profile, plot_id, recipe)
        {
            plot_state.imported_stats = Some(saved_stats(plot_id, &consumables.working_loadout));
            plot_state.is_regrowing = crop.regrows_after_harvest.is_some();
            plot_state.regrows_left = crop
                .regrows_after_harvest
                .unwrap_or(plot_state.active_stats().regrows);
            // A saved GrownState already fired RecipeGrown and attempted automation.
            plot_state.pending_manual_harvest_qty = crop.ready_qty;
            plot_state.next_event_time = if crop.ready_qty.is_some() {
                next_checkin_at_or_after(start_hours, &plan.schedule, lag)
            } else {
                // The timer was running while we obtained the next planting's
                // seeds. Respect the offline cap and never credit a harvest
                // before this allocation has access to the plot.
                advance_passive_timer(imported_at, crop.hours(), &plan.schedule, offline_cap)
                    .max(start_hours)
            };
            plots.push(plot_state);
            continue;
        }

        if covered_without_planting(
            &plots,
            &plot_state,
            false,
            false,
            start_hours,
            produced,
            consumables,
            stock,
            funds,
        ) {
            continue;
        }

        // Apply initial compost + seed costs at `t = start_hours` (compost resolved first per DLL)
        let (planted, compost_applied, _) = apply_farming_plant_costs(
            &plot_state.init_stats,
            &plot_state.init_no_compost_stats,
            &plot_state.detail,
            plot_state.detail.compost_item_id.as_deref(),
            false,
            demand.assume_infinite_inputs,
            unlimited_extras,
            stock,
            funds,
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
            stock,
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
                unlimited_extras,
                stock,
                funds,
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
        plot_state.regrows_left = active_init.regrows;
        plot_state.next_event_time = ready;
        plots.push(plot_state);
    }

    if plots.is_empty() {
        return start_hours;
    }

    while events < MAX_PASSIVE_EVENTS {
        if events.is_multiple_of(256) && stop.cancelled() {
            break;
        }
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

        if ev_time > run_until + TIME_EPS {
            *pending = Some(FarmingProgress {
                plots,
                produced,
                harvests,
                last_time,
                events,
                next_time: ev_time,
                loadout: consumables.working_loadout.clone(),
            });
            return last_time;
        }

        // Process coincident harvests up to the target before any replanting.
        let due_indices: Vec<usize> = plots
            .iter()
            .enumerate()
            .filter(|(_, p)| p.next_event_time <= ev_time + TIME_EPS)
            .map(|(i, _)| i)
            .collect();

        events += 1;
        last_time = ev_time;

        // Phase 1: Grown -> Harvest all due plots at `ev_time` first
        let mut harvested_entries: Vec<(usize, bool)> = Vec::with_capacity(due_indices.len());
        let mut target_reached = false;
        for p_idx in due_indices {
            let plot_id_copy = plots[p_idx].plot_id.clone();
            if plots[p_idx].pending_manual_plant {
                harvested_entries.push((p_idx, false));
                continue;
            }
            if recipe.bonuses_when_grown.is_some() {
                // Bonus plots expire without a harvest and then use the same
                // manual/automatic planting transaction as an empty food plot.
                if plots[p_idx].in_providing_bonuses {
                    plots[p_idx].in_providing_bonuses = false;
                    plots[p_idx].regrows_left = 0;
                    harvested_entries.push((p_idx, false));
                } else {
                    plots[p_idx].in_providing_bonuses = true;
                    let grown_h = plots[p_idx].active_stats().grown_hours;
                    plots[p_idx].next_event_time = if grown_h > 0.0 {
                        advance_passive_timer(ev_time, grown_h, &plan.schedule, offline_cap)
                    } else {
                        f64::INFINITY
                    };
                }
                continue;
            }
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
                    stock,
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

            let was_manual_harvest = already_grown_waiting_manual
                || !plots[p_idx].detail.auto_harvest
                || !try_pay_farming_automation_costs(
                    plots[p_idx].active_stats(),
                    unlimited_extras,
                    stock,
                    funds,
                    outcome,
                );
            if was_manual_harvest && !already_grown_waiting_manual {
                let manual_t = next_checkin_at_or_after(ev_time, &plan.schedule, lag);
                if manual_t > ev_time + TIME_EPS {
                    plots[p_idx].pending_manual_harvest_qty = Some(ready_product_qty);
                    plots[p_idx].next_event_time = manual_t;
                    continue;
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
            record_arrival(&mut timeline, ev_time, &recipe.product.item_id, qty);
            record_xp(outcome, "MelvorBase:Farming", harvest_xp, ev_time);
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
                    stock,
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
                stock,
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

            if (target_qty > 0 && produced >= target_qty)
                || stop.reached(catalog, outcome, harvests, 0)
            {
                target_reached = true;
                break;
            }
        }

        // Regrowth starts on collection even for the last harvest. An empty
        // plot, however, needs no new seeds until a later demand starts.
        // Clear spent timers first so siblings still awaiting a replant decision
        // cannot be counted as another crop in flight.
        for &(idx, _) in &harvested_entries {
            plots[idx].next_event_time = f64::INFINITY;
        }
        // Schedule free regrowth before considering another paid planting.
        harvested_entries.sort_by_key(|&(idx, _)| plots[idx].regrows_left == 0);
        for (p_idx, was_manual_harvest) in harvested_entries {
            if plots[p_idx].regrows_left > 0 {
                plots[p_idx].regrows_left -= 1;
                plots[p_idx].is_regrowing = true;
                let cur_regrow_hours = plots[p_idx].active_stats().regrow_hours;
                let ready =
                    advance_passive_timer(ev_time, cur_regrow_hours, &plan.schedule, offline_cap);
                plots[p_idx].next_event_time = ready;
            } else {
                if target_reached {
                    plots[p_idx].next_event_time = f64::INFINITY;
                    continue;
                }
                // Replant:
                // If harvest was manual (either `!auto_harvest` or auto-harvest fell back to check-in),
                // player is ALREADY at a check-in right now -> manual replant!
                // If harvest was automatic (`auto_harvest`):
                //   - if `auto_plant` and automation stock suffices: immediately auto-compost/auto-plant/auto-water
                //   - else: wait for next check-in, then manually compost/plant/water.
                plots[p_idx].imported_stats = None;
                plots[p_idx].is_regrowing = false;
                plots[p_idx].unwatered_fallback = None;
                let can_auto_plant_now = plots[p_idx].detail.auto_plant
                    && can_afford_stock(
                        unlimited_extras,
                        stock,
                        &plots[p_idx].replant_no_compost_stats.auto_item_costs,
                    )
                    && can_afford_items(
                        unlimited_extras,
                        funds,
                        &plots[p_idx].replant_no_compost_stats.auto_currency_costs,
                    );
                let manual_plant_due = std::mem::take(&mut plots[p_idx].pending_manual_plant);
                let (replant_t, is_auto_replant) = if was_manual_harvest || manual_plant_due {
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

                if replant_t > ev_time + TIME_EPS {
                    plots[p_idx].compost_applied = false;
                    plots[p_idx].pending_manual_plant = true;
                    plots[p_idx].next_event_time = replant_t;
                    continue;
                }

                let plot = &plots[p_idx];
                let already_composted = manual_plant_due && plot.compost_applied;
                if covered_without_planting(
                    &plots,
                    plot,
                    is_auto_replant,
                    already_composted,
                    replant_t,
                    produced,
                    consumables,
                    stock,
                    funds,
                ) {
                    continue;
                }

                // If auto-compost consumes the last automation item before auto-plant can pay,
                // fall back gracefully to manual planting at the next check-in.
                plots[p_idx].using_init_stats = !is_auto_replant;
                let compost_id = if already_composted
                    || (is_auto_replant && !plots[p_idx].detail.auto_compost)
                {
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
                    apply_farming_plant_costs(
                        with_compost,
                        if already_composted {
                            with_compost
                        } else {
                            without_compost
                        },
                        &plot.detail,
                        compost_id.as_deref(),
                        is_auto_replant,
                        demand.assume_infinite_inputs,
                        unlimited_extras,
                        stock,
                        funds,
                        outcome,
                        rng,
                    )
                };
                plots[p_idx].compost_applied = already_composted || compost_applied;
                if fell_back_manual {
                    plots[p_idx].pending_manual_plant = true;
                    plots[p_idx].next_event_time =
                        next_checkin_at_or_after(ev_time, &plan.schedule, lag);
                    continue;
                }
                if !planted {
                    plots[p_idx].next_event_time = f64::INFINITY;
                    continue;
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
                    stock,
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
                        unlimited_extras,
                        stock,
                        funds,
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
                let ready =
                    advance_passive_timer(replant_t, next_grow_hours, &plan.schedule, offline_cap);
                plots[p_idx].next_event_time = ready;
            }
        }
        if target_reached {
            break;
        }
    }

    add_u64(&mut outcome.harvests_completed, &demand.demand_id, harvests);
    let reached_goal = stop.reached(catalog, outcome, harvests, 0);
    let end = if !reached_goal
        && demand.duration_hours_cap.is_some()
        && (target_qty == 0 || produced < target_qty)
    {
        horizon_end
    } else {
        last_time
    };
    let active = |t| passive_active_hours_at(t, &plan.schedule, offline_cap);
    for plot in plots {
        let mut saved = profile
            .farming
            .plot_assignments
            .get(&plot.plot_id)
            .cloned()
            .unwrap_or_default();
        saved.recipe_id = Some(recipe.id.clone());
        saved.providing_bonuses = plot.in_providing_bonuses;
        if plot.imported_stats.is_none() {
            saved.is_watered = if plot.using_init_stats {
                plot.detail.watered
            } else {
                plot.detail.auto_water && plot.unwatered_fallback.is_none()
            };
            saved.compost_item_id = plot.detail.compost_item_id.filter(|_| plot.compost_applied);
        }
        saved.crop = if !plot.next_event_time.is_finite()
            || plot.pending_manual_plant
            || plot.in_providing_bonuses
        {
            None
        } else if let Some(quantity) = plot.pending_manual_harvest_qty {
            Some(FarmingCrop::Ready {
                item_id: recipe.product.item_id.clone(),
                quantity: quantity.min(u32::MAX as u64) as u32,
                regrows_remaining: plot.regrows_left,
            })
        } else {
            let ticks_left = ((active(plot.next_event_time) - active(end)).max(0.0)
                * crate::stats::TICKS_PER_SECOND
                * 3600.)
                .round() as u32;
            Some(if plot.is_regrowing {
                FarmingCrop::Regrowing {
                    ticks_left,
                    // The imported counter includes the regrowth now in flight.
                    regrows_remaining: plot.regrows_left.saturating_add(1),
                }
            } else {
                FarmingCrop::Growing { ticks_left }
            })
        };
        saved.is_growing = Some(matches!(saved.crop, Some(FarmingCrop::Growing { .. })));
        if saved.crop.is_none() && !saved.providing_bonuses {
            saved.recipe_id = None;
            saved.compost_item_id = None;
            saved.is_watered = false;
        }
        outcome.successor_plots.insert(plot.plot_id, saved);
    }
    end
}

fn try_pay_farming_automation_costs(
    stats: &ComputedFarmingStats,
    assume_infinite: bool,
    stock: &mut PassiveStock<'_>,
    funds: &mut BTreeMap<String, u64>,
    outcome: &mut PassiveTrialOutcome,
) -> bool {
    if !try_pay_bundle(
        assume_infinite,
        stock,
        funds,
        &stats.auto_item_costs,
        &stats.auto_currency_costs,
    ) {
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
fn can_apply_compost(
    stats_with_compost: &ComputedFarmingStats,
    stats_without_compost: &ComputedFarmingStats,
    compost_item_id: Option<&str>,
    auto_compost: bool,
    assume_infinite_inputs: bool,
    unlimited_extras: bool,
    stock: &PassiveStock<'_>,
    funds: &BTreeMap<String, u64>,
) -> bool {
    // Per DLL `ActiveFarmingPlot.PerformStateChangeAutomation()`:
    // Resolve compost availability FIRST (`PerformAutoCompost` runs before `PerformAutoPlant`),
    // then evaluate seed/preservation/automation costs against the resulting stats.
    compost_item_id.is_some_and(|id| {
        if unlimited_extras {
            return true;
        }
        let mut costs = if assume_infinite_inputs {
            Vec::new()
        } else {
            stats_with_compost.item_costs.clone()
        };
        costs.push((id.to_owned(), 1));
        if auto_compost {
            costs.extend(stats_without_compost.auto_item_costs.iter().cloned());
        }
        let mut currencies = if assume_infinite_inputs {
            Vec::new()
        } else {
            stats_with_compost.currency_costs.clone()
        };
        if auto_compost {
            currencies.extend(stats_without_compost.auto_currency_costs.iter().cloned());
        }
        can_afford_stock(false, stock, &costs) && can_afford_items(false, funds, &currencies)
    })
}

#[allow(clippy::too_many_arguments)]
fn apply_farming_plant_costs(
    stats_with_compost: &ComputedFarmingStats,
    stats_without_compost: &ComputedFarmingStats,
    slot: &PassiveSlotDetail,
    compost_item_id: Option<&str>,
    is_auto_replant: bool,
    assume_infinite_inputs: bool,
    unlimited_extras: bool,
    stock: &mut PassiveStock<'_>,
    funds: &mut BTreeMap<String, u64>,
    outcome: &mut PassiveTrialOutcome,
    rng: &mut Xoshiro256PlusPlus,
) -> (bool, bool, bool) {
    let can_compost_now = can_apply_compost(
        stats_with_compost,
        stats_without_compost,
        compost_item_id,
        is_auto_replant && slot.auto_compost,
        assume_infinite_inputs,
        unlimited_extras,
        stock,
        funds,
    );
    let effective_stats = if can_compost_now {
        stats_with_compost
    } else {
        stats_without_compost
    };

    // Reserve the recipe ingredients so automation cannot spend them in
    // the same transaction. A successful preservation roll returns the reservation.
    if !try_pay_bundle(
        assume_infinite_inputs,
        stock,
        funds,
        &effective_stats.item_costs,
        &effective_stats.currency_costs,
    ) {
        return (false, false, false);
    }

    let mut compost_applied = false;
    if let Some(cid) = compost_item_id
        && can_compost_now
    {
        let auto_compost_ok = if is_auto_replant && slot.auto_compost {
            try_pay_farming_automation_costs(
                stats_without_compost,
                unlimited_extras,
                stock,
                funds,
                outcome,
            )
        } else {
            true
        };
        if auto_compost_ok {
            if !roll_chance(rng, stats_without_compost.compost_preservation_chance) {
                let cost = [(cid.to_string(), 1u64)];
                let _ = try_consume_from_stock(unlimited_extras, stock, &cost);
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

    if is_auto_replant
        && !try_pay_farming_automation_costs(
            effective_stats,
            unlimited_extras,
            stock,
            funds,
            outcome,
        )
    {
        // Auto-plant could not afford finite automation cost (`Wine`) -> fall back to manual check-in!
        // Compost has already been applied, but no planting happened.
        // Release seeds until the check-in, even if it falls outside the trial.
        if !assume_infinite_inputs {
            for (id, qty) in &effective_stats.currency_costs {
                add_u64(funds, currency_balance_key(funds, id), *qty);
            }
            for (id, qty) in &effective_stats.item_costs {
                stock.credit(id.clone(), *qty);
            }
        }
        return (false, compost_applied, true);
    }

    let preserved = roll_chance(rng, effective_stats.preservation_chance);
    if preserved {
        if !assume_infinite_inputs {
            for (id, qty) in &effective_stats.currency_costs {
                add_u64(funds, currency_balance_key(funds, id), *qty);
            }
            for (item_id, qty) in &effective_stats.item_costs {
                stock.credit(item_id.clone(), *qty);
            }
        }
    } else {
        for (item_id, qty) in &effective_stats.item_costs {
            add_u64(&mut outcome.ingredients_consumed, item_id, *qty);
        }
        for (curr_id, qty) in &effective_stats.currency_costs {
            record_currency_cost(outcome, curr_id, *qty);
        }
    }

    (true, compost_applied, false)
}

// ==================== Grain Mill Simulation ====================

struct MillProgress {
    hopper: BTreeMap<String, u64>,
    t: f64,
    produced: u64,
    crafts: u64,
    next_checkin: f64,
    next_grain_tick: Option<f64>,
    next_time: f64,
}

#[allow(clippy::too_many_arguments)]
fn simulate_grain_mill_allocation(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    plan: &SlotPartitionPlan,
    alloc: &PassiveAllocation,
    recipe_id: &str,
    start_hours: f64,
    run_until: f64,
    pending: &mut Option<MillProgress>,
    bank_stock: &mut PassiveStock<'_>,
    funds: &mut BTreeMap<String, u64>,
    outcome: &mut PassiveTrialOutcome,
    mut timeline: Option<&mut PassiveScheduleTimeline>,
    stop: PassiveStop<'_>,
) -> f64 {
    let Some(recipe) = catalog.grain_mill_recipes.get(recipe_id) else {
        return start_hours;
    };
    let demand = &alloc.demand;
    let mut loadout = demand
        .loadout_override
        .clone()
        .unwrap_or_else(|| profile.loadout_for_skill("MelvorBase:Farming"));
    strip_zero_stock_passive_consumables(catalog, profile, &mut loadout, Some(bank_stock));
    let gm = compute_grain_mill_stats(
        catalog,
        profile,
        &loadout,
        recipe,
        &plan.displaced_farming_plots,
        &plan.displaced_ranching_lands,
    );
    let offline_cap = effective_offline_cap_hours(&plan.schedule, profile);
    let lag = sanitize_lag_hours(profile.farming.manual_checkin_lag_hours);

    let horizon_end = demand
        .duration_hours_cap
        .map(|h| {
            if h.is_finite() {
                start_hours + h.max(0.0)
            } else {
                start_hours
            }
        })
        .unwrap_or(start_hours + MAX_PASSIVE_WALL_HOURS);
    let target_qty = demand.target_quantity;
    if (target_qty == 0 && demand.duration_hours_cap.is_none() && stop.goal.is_none())
        || demand
            .duration_hours_cap
            .is_some_and(|h| !h.is_finite() || h <= 0.0)
    {
        return start_hours;
    }

    if gm.item_costs.iter().any(|(_, qty)| *qty > gm.max_stack) {
        outcome.warnings.push(format!(
            "Grain Mill recipe `{recipe_id}` needs more input per craft than its hopper can hold"
        ));
        return start_hours;
    }

    // Mill internal hopper (`GrainMillInventory`) filled up to `gm.max_stack` at initial check-in

    let refill_hopper = |hopper: &mut BTreeMap<String, u64>,
                         bank: &mut PassiveStock<'_>,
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
                let avail = bank.get(item_id);
                let take = avail.min(space);
                bank.debit(item_id, take);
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

    let MillProgress {
        mut hopper,
        mut t,
        mut produced,
        mut crafts,
        mut next_checkin,
        mut next_grain_tick,
        ..
    } = pending.take().unwrap_or_else(|| {
        let mut hopper = BTreeMap::new();
        refill_hopper(&mut hopper, bank_stock, demand.assume_infinite_inputs);
        MillProgress {
            next_grain_tick: hopper_can_mill(&hopper).then(|| {
                advance_passive_timer(start_hours, gm.interval_hours, &plan.schedule, offline_cap)
            }),
            hopper,
            t: start_hours,
            produced: 0,
            crafts: 0,
            next_checkin: next_strict_scheduled_checkin(start_hours, &plan.schedule)
                .unwrap_or(f64::INFINITY),
            next_time: start_hours,
        }
    });

    while crafts < MAX_PASSIVE_EVENTS as u64 {
        if crafts.is_multiple_of(256) && stop.cancelled() {
            break;
        }
        if !can_afford_items(demand.assume_infinite_inputs, funds, &gm.currency_costs) {
            outcome.warnings.push(format!(
                "Grain Mill recipe `{recipe_id}` halted: insufficient currency for demand `{}`",
                demand.demand_id
            ));
            break;
        }
        if next_grain_tick.is_none() {
            // Hopper ran dry: check whether bank stock can refill the hopper for at least one cycle
            // BEFORE advancing time to a future check-in or adding manual refill overhead.
            let can_refill_afford = demand.assume_infinite_inputs
                || gm.item_costs.iter().all(|(id, q)| {
                    let cur = hopper.get(id).copied().unwrap_or(0);
                    let bank_avail = bank_stock.get(id);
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
        }
        // Interior ticks only spend the hopper. Yield before interacting with
        // the shared bank or returning unmilled stock at completion.
        let next_time = next_grain_tick.map_or_else(
            || next_checkin_at_or_after(t, &plan.schedule, lag),
            |tick| tick.min(next_checkin),
        );
        if next_time > run_until + TIME_EPS && next_time <= horizon_end + TIME_EPS {
            *pending = Some(MillProgress {
                hopper,
                t,
                produced,
                crafts,
                next_checkin,
                next_grain_tick,
                next_time,
            });
            return t;
        }
        let Some(tick_t) = next_grain_tick else {
            let refill_t = next_checkin_at_or_after(t, &plan.schedule, lag);
            if refill_t > horizon_end + TIME_EPS
                || (demand.duration_hours_cap.is_some() && refill_t >= horizon_end - TIME_EPS)
            {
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

        // Exact O(1) batch fast-forward across interior ticks within a single continuous
        // active window when no per-craft arrival timeline or extra stop predicate is needed.
        if timeline.is_none()
            && stop.goal.is_none()
            && gm.interval_hours > 0.0
            && (plan.schedule.is_continuous()
                || (offline_cap.is_none() && (tick_t - t - gm.interval_hours).abs() <= TIME_EPS))
        {
            let limit_t = next_checkin.min(horizon_end).min(run_until);
            let time_k = if limit_t.is_finite() {
                ((limit_t - TIME_EPS - tick_t) / gm.interval_hours)
                    .floor()
                    .max(0.0) as u64
            } else {
                MAX_PASSIVE_EVENTS as u64
            };
            let hopper_k = {
                let mut per_item: rustc_hash::FxHashMap<&str, u64> =
                    rustc_hash::FxHashMap::default();
                for (id, q) in &gm.item_costs {
                    if *q > 0 {
                        let sum = per_item.entry(id.as_str()).or_insert(0);
                        *sum = sum.saturating_add(*q);
                    }
                }
                per_item
                    .into_iter()
                    .map(|(id, q)| hopper.get(id).copied().unwrap_or(0) / q)
                    .min()
                    .unwrap_or(u64::MAX)
            };
            let funds_k = if demand.assume_infinite_inputs {
                u64::MAX
            } else {
                let mut per_curr: rustc_hash::FxHashMap<&str, u64> =
                    rustc_hash::FxHashMap::default();
                for (id, q) in &gm.currency_costs {
                    if *q > 0 {
                        let key = currency_balance_key(funds, id);
                        let sum = per_curr.entry(key).or_insert(0);
                        *sum = sum.saturating_add(*q);
                    }
                }
                per_curr
                    .into_iter()
                    .map(|(key, q)| funds.get(key).copied().unwrap_or(0) / q)
                    .min()
                    .unwrap_or(u64::MAX)
            };
            let target_k = if target_qty > 0 {
                target_qty
                    .saturating_sub(produced)
                    .div_ceil(gm.product_qty.max(1))
            } else {
                u64::MAX
            };
            let cap_k = (MAX_PASSIVE_EVENTS as u64).saturating_sub(crafts);
            let k = time_k.min(hopper_k).min(funds_k).min(target_k).min(cap_k);
            if k > 1 {
                let bulk = k - 1;
                t = tick_t;
                for _ in 1..bulk {
                    t += gm.interval_hours;
                }
                for (item_id, qty) in &gm.item_costs {
                    let spent = qty.saturating_mul(bulk);
                    if let Some(h) = hopper.get_mut(item_id) {
                        *h = h.saturating_sub(spent);
                    }
                    add_u64(&mut outcome.ingredients_consumed, item_id, spent);
                }
                if !demand.assume_infinite_inputs {
                    for (curr_id, qty) in &gm.currency_costs {
                        let spent = qty.saturating_mul(bulk);
                        let key = currency_balance_key(funds, curr_id);
                        if let Some(f) = funds.get_mut(key) {
                            *f = f.saturating_sub(spent);
                        }
                    }
                }
                for (curr_id, qty) in &gm.currency_costs {
                    record_currency_cost(outcome, curr_id, qty.saturating_mul(bulk));
                }
                let total_prod = gm.product_qty.saturating_mul(bulk);
                add_u64(&mut outcome.products, &recipe.product.item_id, total_prod);
                // Preserve exact left-fold IEEE-754 summation order for XP.
                let mut xp_sum = outcome
                    .xp_by_skill
                    .get("MelvorBase:Farming")
                    .copied()
                    .unwrap_or(0.0);
                if gm.xp_per_action > 0.0 && gm.xp_per_action.is_finite() {
                    for _ in 0..bulk {
                        xp_sum += gm.xp_per_action;
                    }
                    outcome
                        .xp_by_skill
                        .insert("MelvorBase:Farming".to_string(), xp_sum);
                }
                produced = produced.saturating_add(total_prod);
                crafts += bulk;
                next_grain_tick = Some(t + gm.interval_hours);
                continue;
            }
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
        if !demand.assume_infinite_inputs {
            debit_affordable(funds, &gm.currency_costs);
        }
        for (curr_id, qty) in &gm.currency_costs {
            record_currency_cost(outcome, curr_id, *qty);
        }

        let qty = gm.product_qty;
        add_u64(&mut outcome.products, &recipe.product.item_id, qty);
        record_arrival(&mut timeline, t, &recipe.product.item_id, qty);
        record_xp(outcome, "MelvorBase:Farming", gm.xp_per_action, t);
        produced = produced.saturating_add(qty);
        crafts += 1;

        if (target_qty > 0 && produced >= target_qty) || stop.reached(catalog, outcome, crafts, 0) {
            break;
        }

        // Handle coincident scheduled check-in right at `t` (top up hopper if below max capacity)
        if next_checkin <= t + TIME_EPS
            && !(demand.duration_hours_cap.is_some() && t >= horizon_end - TIME_EPS)
        {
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
                bank_stock.credit(item_id, leftover);
            }
        }
    }

    add_u64(&mut outcome.harvests_completed, &demand.demand_id, crafts);
    let reached_goal = stop.reached(catalog, outcome, crafts, 0);
    if !reached_goal
        && demand.duration_hours_cap.is_some()
        && (target_qty == 0 || produced < target_qty)
    {
        horizon_end
    } else {
        t
    }
}

// ==================== Ranching Discrete-Event Simulation ====================

mod snapshot;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RanchContinuation {
    pub(crate) reserved: BTreeMap<String, String>,
    imported_lands: BTreeSet<String>,
    lands: BTreeMap<String, SavedPen>,
}

#[derive(Debug, Clone, PartialEq)]
struct SavedPen {
    first_minute: f64,
    species: String,
    enclosure: String,
    animals: Vec<ActiveAnimalSim>,
    maintenance: f64,
    product: f64,
    food: f64,
    upkeep: f64,
    treat: f64,
    breed: f64,
    manual: f64,
}

impl RanchContinuation {
    pub(crate) fn occupied(&self) -> impl Iterator<Item = &String> {
        self.lands.keys()
    }

    pub(crate) fn upgrade_pen(&mut self, land: &str, enclosure: &str) {
        if let Some(pen) = self.lands.get_mut(land) {
            pen.enclosure = enclosure.to_owned();
        }
    }

    pub(crate) fn continues(&self, land: &str, species: &str, enclosure: &str) -> bool {
        self.lands
            .get(land)
            .is_some_and(|p| p.species == species && p.enclosure == enclosure)
    }

    // A planner purchase can be replaced at the next stage. Keep imported
    // animals protected even after a batch has advanced their timers.
    pub(crate) fn can_stock(&self, profile: &PlayerProfile, land: &str, species: &str) -> bool {
        if self
            .reserved
            .get(land)
            .is_some_and(|animal| animal != species)
        {
            return false;
        }
        (self.lands.contains_key(land) && !self.imported_lands.contains(land))
            || profile.ranching.enclosures.get(land).is_none_or(|pen| {
                pen.animals
                    .iter()
                    .all(|a| a.count == 0 || a.animal_id == species)
            })
    }

    pub(crate) fn apply(&mut self, next: Self, profile: &mut PlayerProfile) {
        if next.lands.is_empty() {
            return;
        }
        for (land, pen) in next.lands {
            let assignment = profile.ranching.enclosures.entry(land.clone()).or_default();
            if !self.lands.contains_key(&land) && assignment.animals.iter().any(|a| a.count > 0) {
                self.imported_lands.insert(land.clone());
            }
            assignment.enclosure_id = pen.enclosure.clone();
            assignment.animals = pen
                .animals
                .iter()
                .map(|a| mi2_data::profile::RanchingAnimalSlot {
                    animal_id: pen.species.clone(),
                    variant_id: a.variant_id.clone(),
                    count: 1,
                })
                .collect();
            self.lands.insert(land, pen);
        }
    }
}

pub(crate) fn ranching_has_housed_fed_animal(
    ranching: &RanchContinuation,
    profile: &PlayerProfile,
    land_id: &str,
    enclosure_id: &str,
    animal_id: &str,
) -> bool {
    if let Some(pen) = ranching.lands.get(land_id) {
        pen.species == animal_id
            && pen.enclosure == enclosure_id
            && pen.animals.iter().any(|a| a.hunger > 0.0)
    } else if let Some(imported) = snapshot::matching_land(profile, land_id, enclosure_id) {
        imported
            .animals
            .iter()
            .any(|a| a.animal_id == animal_id && a.hunger > 0.0)
    } else {
        profile.ranching.enclosures.get(land_id).is_some_and(|e| {
            e.enclosure_id == enclosure_id
                && e.animals
                    .iter()
                    .any(|a| a.animal_id == animal_id && a.count > 0)
        })
    }
}

pub(crate) struct RanchingEffectiveCosts {
    pub(crate) eats_costs: Vec<(String, u64)>,
    pub(crate) purchase_item_costs: Vec<(String, u64)>,
    pub(crate) purchase_currency_costs: Vec<(String, u64)>,
}

pub(crate) fn ranching_effective_costs(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    animal: &RanchingAnimal,
    land_id: &str,
    animal_limit: u32,
    displaced_farming_plots: &BTreeSet<String>,
    displaced_ranching_lands: &BTreeSet<String>,
) -> RanchingEffectiveCosts {
    let mut loadout = profile.loadout_for_skill("MelvorBase:Ranching");
    strip_zero_stock_passive_consumables(catalog, profile, &mut loadout, None);
    let stats = compute_ranching_variant_stats(
        catalog,
        profile,
        &loadout,
        animal,
        land_id,
        None,
        animal_limit,
        displaced_farming_plots,
        displaced_ranching_lands,
    );
    RanchingEffectiveCosts {
        eats_costs: stats.eats_costs,
        purchase_item_costs: stats.purchase_item_costs,
        purchase_currency_costs: stats.purchase_currency_costs,
    }
}

#[derive(Debug, Clone, PartialEq)]
struct ActiveAnimalSim {
    variant_id: Option<String>,
    grew_up: bool,
    hunger: f64,
    safety: Option<f64>,
    satisfaction: f64,
    wants_pets: bool,
    pet_count: u32,
    is_sick: bool,
    active_treats: BTreeSet<String>,
    grow_up_time: f64,
    death_time: f64,
    next_pet_time: f64,
}

struct EnclosureSimState {
    first_minute: f64,
    enclosure_id: String,
    land_id: String,
    enclosure_costs: CostBundle,
    animal_limit: u32,
    auto_buy: bool,
    maintenance: f64,
    animals: Vec<ActiveAnimalSim>,
    /// Unvariated enclosure-level stats (`variant_id = None`) used for MaintenanceInterval,
    /// FoodConsumptionInterval, ProductInterval, EnclosureMaintenanceSkipChance, and GetAnimalCosts.
    enclosure_stats: ComputedRanchingVariantStats,
    /// `variant_stats[0]` is `animal.base_variant`; `variant_stats[1 + i]` is `eligible_variants[i]`.
    variant_stats: Vec<ComputedRanchingVariantStats>,
    next_product_time: f64,
    next_food_time: f64,
    next_maint_time: f64,
    next_treat_time: f64,
    next_breed_time: f64,
    next_checkin_time: f64,
    /// When resuming a deferred treat tick at `start_hours`, animals at indices `>= idx`
    /// were newly spawned at `start_hours` and already received initial treats via `Init()`.
    treat_skip_from_idx: Option<usize>,
}

fn repair_quantity_dll(base_qty: i64, maintenance: f64) -> u64 {
    let scaled = ((base_qty / 1000) as f64) * (100.0 * (1.0 - maintenance));
    (scaled.ceil() as i64).max(1) as u64
}

fn repair_currencies(enc: &EnclosureSimState) -> Vec<(String, u64)> {
    enc.enclosure_costs
        .currencies
        .iter()
        .map(|cost| {
            (
                cost.currency_id.clone(),
                repair_quantity_dll(cost.quantity, enc.maintenance),
            )
        })
        .collect()
}

fn try_repair_enclosure(
    enc: &mut EnclosureSimState,
    assume_infinite: bool,
    stock: &mut PassiveStock<'_>,
    funds: &mut BTreeMap<String, u64>,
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
    let currencies = repair_currencies(enc);
    if !try_pay_bundle(assume_infinite, stock, funds, &repair_items, &currencies) {
        return false;
    }
    for (item_id, qty) in repair_items {
        add_u64(&mut outcome.ingredients_consumed, &item_id, qty);
    }
    for (id, qty) in currencies {
        record_currency_cost(outcome, &id, qty);
    }
    enc.maintenance = 1.0;
    for a in &mut enc.animals {
        a.safety = None;
    }
    true
}

fn can_afford_items(
    assume_infinite: bool,
    stock: &BTreeMap<String, u64>,
    items: &[(String, u64)],
) -> bool {
    assume_infinite
        || items.iter().enumerate().all(|(idx, (id, qty))| {
            let key = currency_balance_key(stock, id);
            let total = items[..idx]
                .iter()
                .filter(|(previous, _)| currency_balance_key(stock, previous) == key)
                .fold(*qty, |total, (_, amount)| total.saturating_add(*amount));
            stock.get(key).copied().unwrap_or(0) >= total
        })
}

fn record_pet(outcome: &mut PassiveTrialOutcome, demand: &PassiveDemand) {
    outcome.ranching_pets += 1;
    outcome
        .events_by_demand
        .entry(demand.demand_id.clone())
        .or_default()
        .pets += 1;
}

fn record_pen_count(outcome: &mut PassiveTrialOutcome, demand: &PassiveDemand, id: &str, n: usize) {
    let events = outcome
        .events_by_demand
        .entry(demand.demand_id.clone())
        .or_default();
    events.peak = events.peak.max(n as u64);
    let peak = outcome.ranching_pen_peaks.entry(id.to_owned()).or_default();
    *peak = (*peak).max(n as u64);
}

struct RanchProgress {
    enclosures: Vec<EnclosureSimState>,
    produced_primary: u64,
    product_ticks: u64,
    last_time: f64,
    events: usize,
    animal_minutes_alive: u64,
    pending_manual_rebuy: Vec<f64>,
    next_time: f64,
    loadout: SkillLoadout,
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
    run_until: f64,
    allow_imported: bool,
    pending: &mut Option<RanchProgress>,
    stock: &mut PassiveStock<'_>,
    funds: &mut BTreeMap<String, u64>,
    consumables: &mut PassiveConsumableTracker,
    outcome: &mut PassiveTrialOutcome,
    mut timeline: Option<&mut PassiveScheduleTimeline>,
    rng: &mut Xoshiro256PlusPlus,
    stop: PassiveStop<'_>,
) -> f64 {
    let Some(animal) = catalog.ranching_animals.get(animal_id) else {
        return start_hours;
    };
    let Some(primary_item) = ranching_primary_item(animal, target_item_id) else {
        return start_hours;
    };

    let demand = &alloc.demand;
    // ActiveRanchingAnimal.ConsumeTreats attempts each enabled treat at
    // purchase and on the shared cooldown. A missing item loses its bonus.
    let consume_treats = |stock: &mut PassiveStock<'_>, outcome: &mut PassiveTrialOutcome| {
        let mut active = BTreeSet::new();
        if demand.use_treats {
            for treat in &animal.treats {
                let id = &treat.item_id;
                if profile.ranching.blacklisted_treats.contains(id) {
                    continue;
                }
                let qty = treat.quantity.max(1) as u64;
                if try_consume_from_stock(demand.provides_treat(id), stock, &[(id.clone(), qty)]) {
                    add_u64(&mut outcome.ingredients_consumed, id, qty);
                    active.insert(id.clone());
                } else if demand.supplied_treats.is_some() {
                    outcome
                        .missed_treats
                        .entry(demand.demand_id.clone())
                        .or_default()
                        .insert(id.clone());
                }
            }
        }
        active
    };
    let offline_cap = effective_offline_cap_hours(&plan.schedule, profile);
    let lag = sanitize_lag_hours(profile.ranching.manual_checkin_lag_hours);

    let horizon_end = demand
        .duration_hours_cap
        .map(|h| {
            if h.is_finite() {
                start_hours + h.max(0.0)
            } else {
                start_hours
            }
        })
        .unwrap_or(start_hours + MAX_PASSIVE_WALL_HOURS);
    let target_qty = demand.target_quantity;
    if (target_qty == 0 && demand.duration_hours_cap.is_none() && stop.goal.is_none())
        || demand
            .duration_hours_cap
            .is_some_and(|h| !h.is_finite() || h <= 0.0)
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

    let variant_index = |vid: Option<&str>| -> usize {
        let Some(vid) = vid else {
            return 0;
        };
        if animal.base_variant.as_deref() == Some(vid) {
            return 0;
        }
        eligible_variants
            .iter()
            .position(|(id, _)| id == vid)
            .map_or(0, |i| i + 1)
    };

    let build_enclosure_stat_bundle = |land_id: &str,
                                       animal_limit: u32,
                                       cur_loadout: &SkillLoadout|
     -> (
        ComputedRanchingVariantStats,
        Vec<ComputedRanchingVariantStats>,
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
        let mut variant_stats: Vec<ComputedRanchingVariantStats> =
            Vec::with_capacity(1 + eligible_variants.len());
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
        variant_stats.push(base_stats);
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
            variant_stats.push(vs);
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
                        stock: &mut PassiveStock<'_>,
                        funds: &mut BTreeMap<String, u64>,
                        consumables: &mut PassiveConsumableTracker,
                        outcome: &mut PassiveTrialOutcome,
                        rng: &mut Xoshiro256PlusPlus|
     -> Option<(ActiveAnimalSim, bool)> {
        if !is_free {
            // Per DLL `ActiveRanchingEnclosure.GetAnimalCosts`: purchase costs use unvariated
            // `_dummyActiveAnimals` stats (`enclosure_stats`), not `BaseVariant` (`*Child`) bonuses.
            if !try_pay_bundle(
                demand.assume_infinite_inputs,
                stock,
                funds,
                &enclosure_stats.purchase_item_costs,
                &enclosure_stats.purchase_currency_costs,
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
            record_xp(outcome, "MelvorBase:Ranching", base_stats.xp_to_add, t_now);
            any_depleted |= consumables.fire(
                "MelvorBase:GainExperience",
                None,
                None,
                None,
                Some(&animal.id),
                None,
                Some(base_stats.xp_to_add),
                stock,
                outcome,
                rng,
            );
        }

        // Initial treats consumed on `ActiveRanchingAnimal.Init()`
        let active_treats = consume_treats(stock, outcome);

        let immediate_continuous_pet = plan.schedule.is_continuous() && lag <= 0.0;
        let (wants_pets, pet_count, next_pet_time) = if animal.requires_pets {
            if pet_immediately || immediate_continuous_pet {
                record_pet(outcome, demand);
                let pet_xp = base_stats.first_pet_xp;
                if pet_xp > 0.0 && pet_xp.is_finite() {
                    record_xp(outcome, "MelvorBase:Ranching", pet_xp, t_now);
                    any_depleted |= consumables.fire(
                        "MelvorBase:GainExperience",
                        None,
                        None,
                        None,
                        Some(&animal.id),
                        None,
                        Some(pet_xp),
                        stock,
                        outcome,
                        rng,
                    );
                }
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
                safety: None,
                satisfaction: 0.,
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

    let initial_active_hours = passive_active_hours_at(start_hours, &plan.schedule, offline_cap);
    let global = profile.ranching.snapshot.as_ref();
    // Build enclosure states across all allocated lands
    let initial = pending.is_none();
    let RanchProgress {
        mut enclosures,
        mut produced_primary,
        mut product_ticks,
        mut last_time,
        mut events,
        mut animal_minutes_alive,
        mut pending_manual_rebuy,
        loadout,
        ..
    } = pending.take().unwrap_or_else(|| RanchProgress {
        enclosures: Vec::with_capacity(alloc.assigned_slots.len()),
        produced_primary: 0,
        product_ticks: 0,
        last_time: start_hours,
        events: 0,
        animal_minutes_alive: 0,
        pending_manual_rebuy: Vec::new(),
        next_time: start_hours,
        loadout: consumables.working_loadout.clone(),
    });
    if loadout != consumables.working_loadout {
        rebuild_ranching_stats(&mut enclosures, consumables);
    }
    let slots = if initial {
        alloc.assigned_slots.as_slice()
    } else {
        &[]
    };
    let mut attempted_initial_buy = false;
    for slot_detail in slots {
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
        let resume = |hours: f64| {
            if hours.is_finite() {
                advance_passive_timer(start_hours, hours, &plan.schedule, offline_cap)
            } else {
                f64::INFINITY
            }
        };
        let first = allow_imported;
        let saved = plan
            .ranching
            .lands
            .get(land_id)
            .filter(|p| first && p.species == animal_id && p.enclosure == *enclosure_id);
        let imported = if first && !plan.ranching.lands.contains_key(land_id) {
            snapshot::matching_land(profile, land_id, enclosure_id)
        } else {
            None
        };
        // Counter deadlines use the original first update, while future
        // animal-minute credit starts at the next update after this batch begins.
        let custom_ticks = imported.and_then(|p| p.custom_ticks);
        let counter_origin = snapshot::remaining(custom_ticks, 0., 1. / 60.)
            - if custom_ticks.is_some() {
                initial_active_hours
            } else {
                0.
            };
        let first_minute = saved.map_or_else(
            || snapshot::remaining(custom_ticks, initial_active_hours, 1. / 60.),
            |p| p.first_minute,
        );
        if let Some(pen) = saved {
            animals.clone_from(&pen.animals);
            animals.truncate(*animal_limit as usize);
            for a in &mut animals {
                a.grow_up_time = resume(a.grow_up_time);
                a.death_time = resume(a.death_time);
                a.next_pet_time = resume(a.next_pet_time);
            }
        } else if let Some(pen) = imported {
            animals.extend(
                pen.animals
                    .iter()
                    .filter(|a| {
                        a.animal_id == animal_id
                            && !(a.lifespan_ticks > 0.0
                                && counter_origin + (a.lifespan_ticks.ceil() - 1.0) / 60.0
                                    <= TIME_EPS)
                    })
                    .take(*animal_limit as usize)
                    .map(|a| snapshot::animal(a, animal, counter_origin, resume)),
            );
        } else if first
            && let Some(assignment) = profile.ranching.enclosures.get(land_id)
            && assignment.enclosure_id == *enclosure_id
        {
            // Manual assignments and older profiles have no matching live state.
            for slot in assignment
                .animals
                .iter()
                .filter(|s| s.animal_id == animal_id)
            {
                let variant = slot
                    .variant_id
                    .clone()
                    .or_else(|| animal.base_variant.clone());
                let stats = &variant_stats[0];
                let child = variant == animal.base_variant
                    && !eligible_variants.is_empty()
                    && stats.base_variant_hours > 0.;
                for _ in 0..(slot.count as usize).min(*animal_limit as usize - animals.len()) {
                    animals.push(ActiveAnimalSim {
                        variant_id: variant.clone(),
                        grew_up: !child,
                        hunger: 1.,
                        safety: None,
                        satisfaction: 0.,
                        wants_pets: false,
                        pet_count: u32::from(animal.requires_pets),
                        is_sick: false,
                        active_treats: BTreeSet::new(),
                        grow_up_time: if child {
                            resume(stats.base_variant_hours)
                        } else {
                            f64::INFINITY
                        },
                        death_time: resume(stats.lifespan_hours),
                        next_pet_time: if animal.requires_pets {
                            resume(RANCHING_PET_COOLDOWN_HOURS)
                        } else {
                            f64::INFINITY
                        },
                    });
                }
            }
        }
        let existing = animals.len();
        let mut saved_manual = saved.map_or(f64::INFINITY, |p| {
            if p.manual.is_finite() {
                start_hours + p.manual
            } else {
                f64::INFINITY
            }
        });
        if let Some(pen) = imported
            && plan.schedule.is_continuous()
            && (pen.maintenance <= 0.75 || animals.iter().any(|a| a.wants_pets))
        {
            saved_manual = next_checkin_at_or_after(start_hours, &plan.schedule, lag);
        }
        let at_scheduled_checkin = next_strict_scheduled_checkin(start_hours, &plan.schedule)
            .is_some()
            && next_checkin_at_or_after(start_hours, &plan.schedule, 0.0) <= start_hours + TIME_EPS;
        let can_buy_at_start = if saved.is_some() {
            if slot_detail.auto_buy {
                true
            } else if plan.schedule.is_continuous() {
                lag <= 0.0
            } else {
                at_scheduled_checkin
            }
        } else {
            true
        };
        let pet_at_start = if saved.is_some() && slot_detail.auto_buy {
            if plan.schedule.is_continuous() {
                lag <= 0.0
            } else {
                at_scheduled_checkin
            }
        } else {
            true
        };
        if can_buy_at_start {
            for _ in existing..*animal_limit as usize {
                attempted_initial_buy = true;
                let base_stats_cur = variant_stats[0].clone();
                if let Some((a, depleted)) = spawn_animal(
                    start_hours,
                    false,
                    &enclosure_stats,
                    &base_stats_cur,
                    pet_at_start,
                    stock,
                    funds,
                    consumables,
                    outcome,
                    rng,
                ) {
                    if a.wants_pets && plan.schedule.is_continuous() && lag > 0.0 {
                        let pet_t = next_checkin_at_or_after(start_hours, &plan.schedule, lag);
                        saved_manual = saved_manual.min(pet_t);
                    }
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
        } else if existing < *animal_limit as usize && plan.schedule.is_continuous() && lag > 0.0 {
            let rebuy_t = next_checkin_at_or_after(start_hours, &plan.schedule, lag);
            saved_manual = saved_manual.min(rebuy_t);
        }
        if animals.len() > existing {
            record_pen_count(outcome, demand, animal_id, animals.len());
        }
        if !slot_detail.auto_buy && animals.len() > existing {
            outcome.active_overhead_hours += MANUAL_INTERACTION_OVERHEAD_HOURS;
        }

        let next_checkin_time = match next_strict_scheduled_checkin(start_hours, &plan.schedule) {
            Some(strict_next) => {
                if saved.is_some() && at_scheduled_checkin {
                    start_hours
                } else {
                    strict_next
                }
            }
            None => f64::INFINITY,
        };

        let timer = |ticks, interval| snapshot::remaining(ticks, initial_active_hours, interval);
        let saved_treat_due = saved.is_some_and(|p| p.treat <= TIME_EPS);
        let next_treat_time = if saved_treat_due && existing == 0 {
            resume(BASE_RANCHING_TREAT_HOURS)
        } else {
            resume(saved.map_or_else(
                || {
                    timer(
                        global.and_then(|g| g.treat_ticks),
                        BASE_RANCHING_TREAT_HOURS,
                    )
                },
                |p| p.treat,
            ))
        };
        let treat_skip_from_idx = if saved_treat_due && existing > 0 && animals.len() > existing {
            Some(existing)
        } else {
            None
        };

        pending_manual_rebuy.push(saved_manual);
        enclosures.push(EnclosureSimState {
            first_minute,
            enclosure_id: enclosure_id.clone(),
            land_id: land_id.clone(),
            enclosure_costs,
            animal_limit: *animal_limit,
            auto_buy: slot_detail.auto_buy,
            maintenance: saved
                .map_or_else(|| imported.map_or(1., |p| p.maintenance), |p| p.maintenance),
            animals,
            next_product_time: resume(saved.map_or_else(
                || {
                    timer(
                        global.and_then(|g| g.product_ticks),
                        enclosure_stats.product_interval_hours,
                    )
                },
                |p| p.product,
            )),
            next_food_time: resume(saved.map_or_else(
                || {
                    timer(
                        global.and_then(|g| g.food_ticks),
                        enclosure_stats.food_interval_hours,
                    )
                },
                |p| p.food,
            )),
            next_maint_time: resume(saved.map_or_else(
                || {
                    timer(
                        global.and_then(|g| g.maintenance_ticks),
                        enclosure_stats.maintenance_interval_hours,
                    )
                },
                |p| p.upkeep,
            )),
            next_treat_time,
            next_breed_time: resume(saved.map_or(RANCHING_BREED_INTERVAL_HOURS, |p| p.breed)),
            next_checkin_time,
            treat_skip_from_idx,
            enclosure_stats,
            variant_stats,
        });
    }

    if enclosures.is_empty() {
        return start_hours;
    }
    if initial && attempted_initial_buy && enclosures.iter().all(|e| e.animals.is_empty()) {
        outcome.warnings.push(format!(
            "Ranching animal `{animal_id}` halted: insufficient finite stock to purchase initial animals for demand `{}`",
            demand.demand_id
        ));
        return start_hours;
    }

    let elapsed =
        |hours| passive_active_hours_at(hours, &plan.schedule, offline_cap) - initial_active_hours;
    let minutes_at = |enc: &EnclosureSimState, active: f64| {
        (((active - enc.first_minute + TIME_EPS) * 60.).floor() + 1.) as u64
    };
    let animal_minutes_between = |enclosures: &[EnclosureSimState], from, to| {
        let (from, to) = (elapsed(from), elapsed(to));
        enclosures
            .iter()
            .map(|enc| {
                let minutes = minutes_at(enc, to).saturating_sub(minutes_at(enc, from));
                minutes.saturating_mul(enc.animals.len() as u64)
            })
            .sum::<u64>()
    };

    let catch_up_breed = |enc: &mut EnclosureSimState, limit: f64, inclusive: bool| {
        if !enc.next_breed_time.is_finite() || !limit.is_finite() {
            return;
        }
        while if inclusive {
            enc.next_breed_time <= limit + TIME_EPS
        } else {
            enc.next_breed_time < limit - TIME_EPS
        } {
            enc.next_breed_time = advance_passive_timer(
                enc.next_breed_time,
                RANCHING_BREED_INTERVAL_HOURS,
                &plan.schedule,
                offline_cap,
            );
        }
    };

    // Continuous-mode pending manual check-in timestamps per enclosure (rebuy, repair, petting)
    debug_assert_eq!(pending_manual_rebuy.len(), enclosures.len());
    let mut updates = Vec::new();
    let mut happiness_cache: Vec<Vec<f64>> = Vec::new();
    let mut hit_horizon = false;
    let mut broke_at_product = false;

    while events < MAX_PASSIVE_EVENTS {
        if events.is_multiple_of(256) && stop.cancelled() {
            break;
        }
        if stop.reached(catalog, outcome, product_ticks, animal_minutes_alive) {
            break;
        }
        // Find minimum next event timestamp across all enclosures
        let mut next_t = f64::INFINITY;
        for (e_idx, enc) in enclosures.iter().enumerate() {
            next_t = next_t
                .min(enc.next_product_time)
                .min(enc.next_food_time)
                .min(enc.next_maint_time)
                .min(enc.next_treat_time)
                .min(enc.next_checkin_time)
                .min(pending_manual_rebuy[e_idx]);
            let alive = enc.animals.len() as u32;
            if alive >= 2 && alive < enc.animal_limit {
                next_t = next_t.min(enc.next_breed_time);
            }
            for a in &enc.animals {
                next_t = next_t
                    .min(a.grow_up_time)
                    .min(a.death_time)
                    .min(a.next_pet_time);
            }
        }

        // Once animal time is met, continue to the next real production
        // event when a product counter is still outstanding.
        if let Some(
            PassiveGoal::AnimalMinutes(required)
            | PassiveGoal::Ranching {
                minutes: required, ..
            },
        ) = stop.goal
            && required > animal_minutes_alive
        {
            let population = enclosures
                .iter()
                .map(|enc| enc.animals.len() as u64)
                .sum::<u64>();
            let needed = required - animal_minutes_alive;
            if let Some(cycles) = (needed - 1).checked_div(population) {
                // Skip complete minutes, then stop on the pen update that
                // supplies the final credit. Land timers can be out of phase.
                let now = elapsed(last_time);
                updates.clear();
                updates.extend(
                    enclosures
                        .iter()
                        .filter(|e| !e.animals.is_empty())
                        .map(|e| {
                            (
                                e.first_minute + (minutes_at(e, now) + cycles) as f64 / 60.,
                                e.animals.len() as u64,
                            )
                        }),
                );
                updates.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
                let mut left = needed - cycles * population;
                let mut active = now;
                for &(time, count) in &updates {
                    active = time;
                    if left <= count {
                        break;
                    }
                    left -= count;
                }
                let deadline =
                    advance_passive_timer(start_hours, active, &plan.schedule, offline_cap);
                next_t = next_t.min(deadline);
            }
        }

        if !next_t.is_finite() || next_t > horizon_end + TIME_EPS {
            hit_horizon = next_t > horizon_end + TIME_EPS;
            break;
        }
        if next_t > run_until + TIME_EPS {
            for enc in &mut enclosures {
                catch_up_breed(enc, run_until, true);
            }
            *pending = Some(RanchProgress {
                enclosures,
                produced_primary,
                product_ticks,
                last_time,
                events,
                animal_minutes_alive,
                pending_manual_rebuy,
                next_time: next_t,
                loadout: consumables.working_loadout.clone(),
            });
            return last_time;
        }
        events += 1;
        // The minute tick credits every animal before processing deaths or replacements.
        animal_minutes_alive = animal_minutes_alive.saturating_add(animal_minutes_between(
            &enclosures,
            last_time,
            next_t,
        ));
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
            happiness_cache.clear();
            let mut tick_totals: BTreeMap<String, f64> = BTreeMap::new();
            for &e_idx in &due_product_enclosures {
                let enc = &enclosures[e_idx];
                let alive_count = enc.animals.len() as u32;
                let mut h_row = Vec::with_capacity(enc.animals.len());
                for a in &enc.animals {
                    let vstats = &enc.variant_stats[variant_index(a.variant_id.as_deref())];
                    let happiness = compute_ranching_happiness(
                        animal,
                        a.hunger,
                        a.satisfaction,
                        a.safety.unwrap_or(enc.maintenance),
                        a.wants_pets,
                        a.is_sick,
                        &a.active_treats,
                        alive_count,
                        vstats.flat_happiness,
                    );
                    h_row.push(happiness);
                    if a.hunger > 0.0 && a.safety.unwrap_or(enc.maintenance) > 0.0 {
                        for (item_id, base_mod) in &vstats.products_base {
                            let mut amt = *base_mod * happiness;
                            if roll_chance(rng, vstats.doubling_chance) {
                                amt *= 2.0;
                            }
                            *tick_totals.entry(item_id.clone()).or_insert(0.0) += amt;
                        }
                    }
                }
                happiness_cache.push(h_row);
            }

            let mut stats_dirty = false;
            for (item_id, total_f64) in tick_totals {
                let qty = total_f64.floor().max(0.0) as u64;
                if qty == 0 {
                    continue;
                }
                record_arrival(&mut timeline, next_t, &item_id, qty);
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
                    stock,
                    outcome,
                    rng,
                ) {
                    rebuild_ranching_stats(&mut enclosures, consumables);
                    stats_dirty = true;
                }
            }

            // Per-animal `GrantRewards()` XP + `GainExperience` trigger
            for (pos, &e_idx) in due_product_enclosures.iter().enumerate() {
                let animal_len = enclosures[e_idx].animals.len();
                let alive_count = animal_len as u32;
                for (a_idx, &cached_happiness) in
                    happiness_cache[pos].iter().enumerate().take(animal_len)
                {
                    let xp = {
                        let enc = &enclosures[e_idx];
                        let a = &enc.animals[a_idx];
                        let vstats = &enc.variant_stats[variant_index(a.variant_id.as_deref())];
                        let happiness = if !stats_dirty {
                            cached_happiness
                        } else {
                            compute_ranching_happiness(
                                animal,
                                a.hunger,
                                a.satisfaction,
                                a.safety.unwrap_or(enc.maintenance),
                                a.wants_pets,
                                a.is_sick,
                                &a.active_treats,
                                alive_count,
                                vstats.flat_happiness,
                            )
                        };
                        vstats.xp_to_add * happiness
                    };
                    if xp > 0.0 && xp.is_finite() {
                        record_xp(outcome, "MelvorBase:Ranching", xp, next_t);
                        if consumables.fire(
                            "MelvorBase:GainExperience",
                            None,
                            None,
                            None,
                            Some(&animal.id),
                            None,
                            Some(xp),
                            stock,
                            outcome,
                            rng,
                        ) {
                            rebuild_ranching_stats(&mut enclosures, consumables);
                            stats_dirty = true;
                        }
                    }
                }
                let prod_interval = enclosures[e_idx].enclosure_stats.product_interval_hours;
                enclosures[e_idx].next_product_time =
                    advance_passive_timer(next_t, prod_interval, &plan.schedule, offline_cap);
            }

            product_ticks += 1;

            if (target_qty > 0 && produced_primary >= target_qty)
                || (matches!(
                    stop.goal,
                    Some(
                        PassiveGoal::Item(..)
                            | PassiveGoal::Value { .. }
                            | PassiveGoal::Experience(..)
                            | PassiveGoal::LevelingQuote(..)
                            | PassiveGoal::Harvests(..)
                            | PassiveGoal::Ranching { .. }
                    )
                ) && stop.reached(catalog, outcome, product_ticks, animal_minutes_alive))
            {
                broke_at_product = true;
                break;
            }
        }

        // Terminal boundary: no future active ticks remain in this batch (or goal already met).
        // Defer pre-paid charges that only serve future cycles (treat refresh, repairs, rebuys,
        // breeding, scheduled check-ins) while keeping their timers intact for continuation.
        let horizon_active = demand
            .duration_hours_cap
            .map(|_| passive_active_hours_at(horizon_end, &plan.schedule, offline_cap));
        let mut at_horizon = (demand.duration_hours_cap.is_some()
            && (next_t >= horizon_end - TIME_EPS
                || horizon_active.is_some_and(|ha| {
                    ha <= passive_active_hours_at(next_t, &plan.schedule, offline_cap) + TIME_EPS
                })))
            || stop.reached(catalog, outcome, product_ticks, animal_minutes_alive);

        // 2-4. Food consumption, Maintenance decay, and Treats
        for e_idx in 0..enclosures.len() {
            if enclosures[e_idx].next_food_time <= next_t + TIME_EPS {
                let animal_len = enclosures[e_idx].animals.len();
                for a_idx in 0..animal_len {
                    // Per DLL `ActiveRanchingAnimal.UpdateHunger()`: `AnimalFed` (`GiantHoneycomb`)
                    // fires BEFORE `RollChance(Stats.FoodPreservationChance)` and
                    // `TryConsumeFood(Recipe.Eats)` — unconditionally on every food timer tick
                    // for every active animal, even grazing animals with empty `Eats`.
                    if consumables.fire(
                        "MelvorBase:RanchingAnimalFed",
                        None,
                        None,
                        None,
                        Some(&animal.id),
                        None,
                        None,
                        stock,
                        outcome,
                        rng,
                    ) {
                        rebuild_ranching_stats(&mut enclosures, consumables);
                    }

                    let enc = &mut enclosures[e_idx];
                    let a = &mut enc.animals[a_idx];
                    let vstats = &enc.variant_stats[variant_index(a.variant_id.as_deref())];
                    if roll_chance(rng, vstats.food_preservation_chance) {
                        // Preserved: hunger unchanged per DLL
                    } else if try_consume_from_stock(
                        demand.assume_infinite_inputs,
                        stock,
                        &vstats.eats_costs,
                    ) {
                        for (item_id, qty) in &vstats.eats_costs {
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
                    for a in &mut enc.animals {
                        a.safety = None;
                    }
                }
                // In Continuous mode, repair when Safety reaches the 0.75 threshold (immediately if lag == 0,
                // or after `lag` hours if `manual_checkin_lag_hours > 0`). On a terminal boundary, defer the
                // immediate repair to continuation so it is not charged solely for a future cycle.
                if plan.schedule.is_continuous() && enc.maintenance < 0.75 + TIME_EPS {
                    if lag <= 0.0 {
                        if at_horizon {
                            pending_manual_rebuy[e_idx] = pending_manual_rebuy[e_idx].min(next_t);
                        } else if try_repair_enclosure(
                            enc,
                            demand.assume_infinite_inputs,
                            stock,
                            funds,
                            outcome,
                        ) {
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

            if !at_horizon && enc.next_treat_time <= next_t + TIME_EPS {
                let skip_from = enc.treat_skip_from_idx.take().unwrap_or(usize::MAX);
                for (a_idx, a) in enc.animals.iter_mut().enumerate() {
                    if a_idx >= skip_from {
                        continue;
                    }
                    a.active_treats.clear();
                    if a.death_time <= next_t + TIME_EPS {
                        continue;
                    }
                    a.active_treats = consume_treats(stock, outcome);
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
        for e_idx in 0..enclosures.len() {
            // 5a. TickLifespan
            let before = enclosures[e_idx].animals.len();
            let was_breed_active =
                (before as u32) >= 2 && (before as u32) < enclosures[e_idx].animal_limit;
            enclosures[e_idx]
                .animals
                .retain(|a| a.death_time > next_t + TIME_EPS);
            let died = before - enclosures[e_idx].animals.len();
            if died > 0 {
                record_pen_count(outcome, demand, animal_id, enclosures[e_idx].animals.len());
            }
            if died > 0 && !at_horizon {
                if enclosures[e_idx].auto_buy {
                    for _ in 0..died {
                        let enc_stats = enclosures[e_idx].enclosure_stats.clone();
                        let base_stats = enclosures[e_idx].variant_stats[0].clone();
                        if let Some((new_a, depleted)) = spawn_animal(
                            next_t,
                            false,
                            &enc_stats,
                            &base_stats,
                            false,
                            stock,
                            funds,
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
                            record_pen_count(
                                outcome,
                                demand,
                                animal_id,
                                enclosures[e_idx].animals.len(),
                            );
                            if depleted {
                                rebuild_ranching_stats(&mut enclosures, consumables);
                            }
                        }
                    }
                } else if plan.schedule.is_continuous() {
                    let rebuy_t = next_checkin_at_or_after(next_t, &plan.schedule, lag);
                    pending_manual_rebuy[e_idx] = pending_manual_rebuy[e_idx].min(rebuy_t);
                }
            } else if died > 0
                && at_horizon
                && !enclosures[e_idx].auto_buy
                && plan.schedule.is_continuous()
                && lag > 0.0
            {
                let rebuy_t = next_checkin_at_or_after(next_t, &plan.schedule, lag);
                pending_manual_rebuy[e_idx] = pending_manual_rebuy[e_idx].min(rebuy_t);
            }
            if !was_breed_active {
                let alive_now = enclosures[e_idx].animals.len() as u32;
                if alive_now >= 2 && alive_now < enclosures[e_idx].animal_limit {
                    catch_up_breed(&mut enclosures[e_idx], next_t, false);
                }
            }
            if at_horizon
                && enclosures[e_idx].animals.is_empty()
                && enclosures[e_idx].next_treat_time <= next_t + TIME_EPS
            {
                enclosures[e_idx].next_treat_time = advance_passive_timer(
                    next_t,
                    BASE_RANCHING_TREAT_HOURS,
                    &plan.schedule,
                    offline_cap,
                );
            }

            // 5b. TickVariant (`BaseVariantInterval`)
            for a in enclosures[e_idx].animals.iter_mut().rev() {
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
            for a_idx in (0..animal_len).rev() {
                let mut first_pet_xp = 0.0;
                {
                    let enc = &mut enclosures[e_idx];
                    let a = &mut enc.animals[a_idx];
                    if animal.requires_pets && a.next_pet_time <= next_t + TIME_EPS {
                        if plan.schedule.is_continuous() && lag <= 0.0 {
                            record_pet(outcome, demand);
                            a.pet_count += 1;
                            if a.pet_count == 1 {
                                let v_idx = variant_index(a.variant_id.as_deref());
                                let pet_xp = enc.variant_stats[v_idx].first_pet_xp;
                                if pet_xp > 0.0 && pet_xp.is_finite() {
                                    record_xp(outcome, "MelvorBase:Ranching", pet_xp, next_t);
                                    first_pet_xp = pet_xp;
                                }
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
                if first_pet_xp > 0.0
                    && consumables.fire(
                        "MelvorBase:GainExperience",
                        None,
                        None,
                        None,
                        Some(&animal.id),
                        None,
                        Some(first_pet_xp),
                        stock,
                        outcome,
                        rng,
                    )
                {
                    rebuild_ranching_stats(&mut enclosures, consumables);
                }
            }

            // 5d. BreedTimer (`BreedInterval` every 1h when `2 <= alive < animal_limit`)
            let alive = enclosures[e_idx].animals.len() as u32;
            let limit = enclosures[e_idx].animal_limit;
            if alive >= 2 && alive < limit && enclosures[e_idx].next_breed_time <= next_t + TIME_EPS
            {
                if !at_horizon {
                    let chance = {
                        let enc = &enclosures[e_idx];
                        let mut eligible_cnt = 0usize;
                        let mut sum_h = 0.0;
                        for a in &enc.animals {
                            let vstats = &enc.variant_stats[variant_index(a.variant_id.as_deref())];
                            let h = compute_ranching_happiness(
                                animal,
                                a.hunger,
                                a.satisfaction,
                                a.safety.unwrap_or(enc.maintenance),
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
                        let bs = enclosures[e_idx].variant_stats[0].clone();
                        if let Some((baby, depleted)) = spawn_animal(
                            next_t,
                            true,
                            &enc_stats,
                            &bs,
                            false,
                            stock,
                            funds,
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
                            record_pen_count(
                                outcome,
                                demand,
                                animal_id,
                                enclosures[e_idx].animals.len(),
                            );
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
        at_horizon |= stop.reached(catalog, outcome, product_ticks, animal_minutes_alive);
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
                        let base_stats = enclosures[e_idx].variant_stats[0].clone();
                        if let Some((new_a, depleted)) = spawn_animal(
                            next_t,
                            false,
                            &enc_stats,
                            &base_stats,
                            true,
                            stock,
                            funds,
                            consumables,
                            outcome,
                            rng,
                        ) {
                            enclosures[e_idx].animals.push(new_a);
                            record_pen_count(
                                outcome,
                                demand,
                                animal_id,
                                enclosures[e_idx].animals.len(),
                            );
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
                    funds,
                    outcome,
                ) {
                    did_manual = true;
                }
                let animal_len = enclosures[e_idx].animals.len();
                for a_idx in 0..animal_len {
                    let mut first_pet_xp = 0.0;
                    {
                        let enc = &mut enclosures[e_idx];
                        let a = &mut enc.animals[a_idx];
                        if animal.requires_pets && a.wants_pets {
                            record_pet(outcome, demand);
                            a.pet_count += 1;
                            if a.pet_count == 1 {
                                let v_idx = variant_index(a.variant_id.as_deref());
                                let pet_xp = enc.variant_stats[v_idx].first_pet_xp;
                                if pet_xp > 0.0 && pet_xp.is_finite() {
                                    record_xp(outcome, "MelvorBase:Ranching", pet_xp, next_t);
                                    first_pet_xp = pet_xp;
                                }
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
                    if first_pet_xp > 0.0
                        && consumables.fire(
                            "MelvorBase:GainExperience",
                            None,
                            None,
                            None,
                            Some(&animal.id),
                            None,
                            Some(first_pet_xp),
                            stock,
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
                if manual_due {
                    pending_manual_rebuy[e_idx] = f64::INFINITY;
                }
                if sched_due {
                    enclosures[e_idx].next_checkin_time =
                        next_strict_scheduled_checkin(next_t, &plan.schedule)
                            .unwrap_or(f64::INFINITY);
                }
                let alive_after = enclosures[e_idx].animals.len() as u32;
                if alive_after >= 2 && alive_after < enclosures[e_idx].animal_limit {
                    catch_up_breed(&mut enclosures[e_idx], next_t, true);
                }
            }
        }

        if at_horizon || stop.reached(catalog, outcome, product_ticks, animal_minutes_alive) {
            break;
        }

        // Early halt if finite stock prevents any future production (all dead & unrebuyable, or permanently starved/broken)
        if target_qty > 0 && !demand.assume_infinite_inputs {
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
                    can_afford_stock(false, stock, &repair_items)
                        && can_afford_items(false, funds, &repair_currencies(enc))
                };
                if !can_repair {
                    return false;
                }
                let can_rebuy =
                    can_afford_stock(false, stock, &enc.enclosure_stats.purchase_item_costs)
                        && can_afford_items(
                            false,
                            funds,
                            &enc.enclosure_stats.purchase_currency_costs,
                        );
                if (enc.animals.len() as u32) < enc.animal_limit && can_rebuy {
                    return true;
                }
                enc.animals.iter().any(|a| a.hunger > 0.0)
                    || enc.animals.iter().any(|a| {
                        let vstats = &enc.variant_stats[variant_index(a.variant_id.as_deref())];
                        can_afford_stock(false, stock, &vstats.eats_costs)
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

    let reached_goal = stop.reached(catalog, outcome, product_ticks, animal_minutes_alive);
    if hit_horizon
        && (target_qty == 0 || produced_primary < target_qty)
        && demand.duration_hours_cap.is_some()
        && events < MAX_PASSIVE_EVENTS
        && !reached_goal
    {
        animal_minutes_alive = animal_minutes_alive.saturating_add(animal_minutes_between(
            &enclosures,
            last_time,
            horizon_end,
        ));
    }
    outcome
        .events_by_demand
        .entry(demand.demand_id.clone())
        .or_default()
        .minutes += animal_minutes_alive;
    add_u64(
        &mut outcome.ranching_animal_minutes_alive,
        animal_id,
        animal_minutes_alive,
    );
    add_u64(
        &mut outcome.harvests_completed,
        &demand.demand_id,
        product_ticks,
    );
    let end = if reached_goal {
        last_time.max(start_hours + TICK_INTERVAL_MS / 3_600_000.)
    } else if demand.duration_hours_cap.is_some()
        && (target_qty == 0 || produced_primary < target_qty)
    {
        horizon_end
    } else {
        last_time
    };
    let active = |t| passive_active_hours_at(t, &plan.schedule, offline_cap);
    let remaining = |t: f64| {
        if t.is_finite() {
            (active(t) - active(end)).max(0.)
        } else {
            t
        }
    };
    let duration = elapsed(end);
    for (mut enc, manual) in enclosures.into_iter().zip(pending_manual_rebuy) {
        if hit_horizon {
            catch_up_breed(&mut enc, horizon_end, true);
        } else if broke_at_product {
            catch_up_breed(&mut enc, last_time, false);
        } else {
            catch_up_breed(&mut enc, last_time, true);
        }
        let first_minute = enc.first_minute + (minutes_at(&enc, duration) as f64 / 60. - duration);
        for a in &mut enc.animals {
            a.grow_up_time = remaining(a.grow_up_time);
            a.death_time = remaining(a.death_time);
            a.next_pet_time = remaining(a.next_pet_time);
        }
        outcome.successor_ranching.lands.insert(
            enc.land_id,
            SavedPen {
                first_minute,
                species: animal_id.to_owned(),
                enclosure: enc.enclosure_id,
                animals: enc.animals,
                maintenance: enc.maintenance,
                product: remaining(enc.next_product_time),
                food: remaining(enc.next_food_time),
                upkeep: remaining(enc.next_maint_time),
                treat: remaining(enc.next_treat_time),
                breed: remaining(enc.next_breed_time),
                manual: (manual - end).max(0.),
            },
        );
    }
    end
}

#[cfg(test)]
mod phase_and_terminal_tests {
    use super::*;
    use crate::runner::SimJobToken;
    use mi2_data::{CurrencyQty, FarmingPlot, ItemQty, RanchingTreat};

    fn farm_fixture(schedule: AfkSchedule) -> (GameCatalog, PlayerProfile) {
        let mut catalog = GameCatalog::default();
        catalog.farming_categories.insert(
            "garden".into(),
            FarmingCategory {
                id: "garden".into(),
                display_name: "Garden".into(),
                icon: String::new(),
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                can_water: true,
                can_compost: true,
                attracts_disease: false,
                attracts_pests: false,
                watering_modifier_template: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        for id in ["A", "B"] {
            catalog.farming_plots.insert(
                id.into(),
                FarmingPlot {
                    id: id.into(),
                    display_name: id.into(),
                    category: "garden".into(),
                    costs: CostBundle::default(),
                    requirements: vec![],
                    display_requirements: vec![],
                },
            );
        }
        catalog.farming_recipes.insert(
            "tree".into(),
            FarmingRecipe {
                id: "tree".into(),
                display_name: "Tree".into(),
                icon: String::new(),
                category: "garden".into(),
                base_experience: 5.0,
                base_interval: 5_400_000.0, // 1.5h
                product: ItemQty {
                    item_id: "fruit".into(),
                    quantity: 10,
                },
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "seed".into(),
                        quantity: 3,
                    }],
                    currencies: vec![],
                },
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                automation_costs: CostBundle::default(),
                automation_requirements: vec![],
                free_auto_watering_requirements: vec![],
                regrows: 1,
                regrow_interval: 5_400_000.0, // 1.5h
                grown_interval: 0.0,
                bonuses_when_grown: None,
                can_water: None,
                can_compost: None,
                attracts_disease: None,
                attracts_pests: None,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        let mut profile = PlayerProfile {
            afk_schedule: schedule,
            ..Default::default()
        };
        profile.farming.unlocked_plots.insert("A".into());
        profile.farming.unlocked_plots.insert("B".into());
        (catalog, profile)
    }

    fn finite_plot_fixture() -> (GameCatalog, PlayerProfile) {
        let (mut catalog, mut profile) = farm_fixture(AfkSchedule::Continuous);
        let recipe = catalog.farming_recipes.get_mut("tree").unwrap();
        recipe.base_interval = 3_600_000.;
        recipe.regrows = 0;
        let mut third = catalog.farming_plots["A"].clone();
        third.id = "C".into();
        catalog.farming_plots.insert("C".into(), third);
        profile.farming.unlocked_plots.insert("C".into());
        profile.owned_pool.bank_quantities.insert("seed".into(), 30);
        (catalog, profile)
    }

    fn farm_modifier(name: &str, value: f64) -> mi2_data::ComponentModifier {
        mi2_data::ComponentModifier {
            stat: mi2_data::StatKey {
                stats_type: "MelvorBase:FarmingAction".into(),
                name: name.into(),
            },
            value,
            local_context: None,
            from_context: None,
            condition: None,
            scaling: None,
        }
    }

    fn finite_plot_trial(
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        demand: PassiveDemand,
        banked: bool,
    ) -> (usize, PassiveTrialOutcome) {
        let plan = partition_supply_slots(
            catalog,
            profile,
            &[demand],
            &profile.afk_schedule,
            Some(true),
            banked,
        );
        let out = simulate_passive_order_at(
            catalog,
            profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(7),
            banked,
            None,
            0.,
            None,
        );
        (plan.allocations[0].assigned_slots.len(), out)
    }

    #[test]
    fn finite_plot_displacement_reprices_prior_plots() {
        let (mut catalog, mut profile) = finite_plot_fixture();
        for (id, bonus) in [("B", 1.), ("C", 0.)] {
            let mut buff = catalog.farming_recipes["tree"].clone();
            buff.id = id.into();
            buff.bonuses_when_grown = Some(mi2_data::ModifierBundle {
                component: vec![farm_modifier("PercentProductQuantity", bonus)],
                global: vec![],
                combat_effect: vec![],
            });
            catalog.farming_recipes.insert(id.into(), buff);
            profile.farming.plot_assignments.insert(
                id.into(),
                FarmingPlotAssignment {
                    recipe_id: Some(id.into()),
                    providing_bonuses: true,
                    ..Default::default()
                },
            );
        }
        for (goal, expected) in [(20, 1), (30, 3)] {
            let (slots, out) = finite_plot_trial(
                &catalog,
                &profile,
                PassiveDemand::farming("tree", goal),
                false,
            );
            assert_eq!((slots, out.passive_wall_hours), (expected, 1.));
            assert_eq!(out.displaced_farming_plots.len(), expected - 1);
            assert_eq!(out.ingredients_consumed["seed"], 3 * expected as u64);
        }
    }

    #[test]
    fn finite_plot_compost_stock() {
        let (mut catalog, mut profile) = finite_plot_fixture();
        let cat = catalog.farming_categories.get_mut("garden").unwrap();
        cat.attracts_disease = true;
        cat.disease_value_adjuster = 50.;
        let mut protection = farm_modifier("FlatDiseaseProtection", 50.);
        protection.local_context = Some(serde_json::json!({
            "Component": {"Entity":"MelvorBase:Farming","Component":"Passive"},
            "Plot":"Placeholder:Placeholder"
        }));
        catalog.items.insert(
            "compost".into(),
            mi2_data::Item {
                id: "compost".into(),
                display_name: "Compost".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                bank_tags: vec![],
                ignore_completion: false,
                sells_for: CurrencyQty {
                    currency_id: "gp".into(),
                    quantity: 1,
                },
                capabilities: mi2_data::ItemCapabilities {
                    compost: Some(mi2_data::CompostCapability {
                        compost_modifier_template: vec![protection],
                    }),
                    ..Default::default()
                },
            },
        );
        for (stock, goal, infinite, banked, expected) in [
            (0, 10, true, false, 1),
            (0, 10, false, false, 2),
            (0, 10, true, true, 2),
            (1, 20, false, false, 3),
            (1, 20, true, true, 3),
            (1, 10, true, true, 1),
        ] {
            if stock == 0 {
                profile.farming.unlocked_plots.remove("C");
            } else {
                profile.farming.unlocked_plots.insert("C".into());
            }
            profile
                .owned_pool
                .bank_quantities
                .insert("compost".into(), stock);
            let mut d = PassiveDemand::farming("tree", goal).with_compost(Some("compost".into()));
            d.assume_infinite_inputs = infinite;
            let (slots, out) = finite_plot_trial(&catalog, &profile, d, banked);
            assert_eq!((slots, out.passive_wall_hours), (expected, 1.));
            assert_eq!(out.ingredients_consumed["seed"], 3 * expected as u64);
            assert_eq!(
                out.compost_consumed.values().sum::<u64>(),
                if infinite && !banked { 1 } else { stock }
            );
        }
    }

    #[test]
    fn finite_plot_wine_fallback_avoids_redundant_seeds() {
        let (mut catalog, mut profile) = finite_plot_fixture();
        profile.farming.unlocked_plots.remove("C");
        profile.afk_schedule = AfkSchedule::Repeating(vec![4.]);
        catalog
            .farming_recipes
            .get_mut("tree")
            .unwrap()
            .automation_costs
            .items
            .push(ItemQty {
                item_id: "wine".into(),
                quantity: 1,
            });
        profile
            .farming
            .plot_assignments
            .entry("B".into())
            .or_default()
            .auto_harvest = true;
        for (banked, explicit, seeds, hours) in [
            (false, false, 6, 1.),
            (true, true, 6, 4.),
            (true, false, 3, 4.),
        ] {
            let mut d = PassiveDemand::farming("tree", 10);
            if explicit {
                d.slot_override = Some(2);
            }
            let (_, out) = finite_plot_trial(&catalog, &profile, d, banked);
            assert_eq!(
                (out.ingredients_consumed["seed"], out.passive_wall_hours),
                (seeds, hours)
            );
        }
        // Reserve two plots with wine available, then exhaust it before planting.
        // The runtime check must still skip B even though partitioning retained it.
        profile.owned_pool.bank_quantities.insert("wine".into(), 1);
        let plan = partition_supply_slots(
            &catalog,
            &profile,
            &[PassiveDemand::farming("tree", 10)],
            &profile.afk_schedule,
            None,
            true,
        );
        assert_eq!(plan.allocations[0].assigned_slots.len(), 2);
        profile.owned_pool.bank_quantities.remove("wine");
        let out = simulate_passive_order_at(
            &catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(7),
            true,
            None,
            0.,
            None,
        );
        assert_eq!(
            (out.ingredients_consumed["seed"], out.passive_wall_hours),
            (3, 4.)
        );

        profile.farming.unlocked_plots.insert("C".into());
        profile
            .farming
            .plot_assignments
            .entry("C".into())
            .or_default()
            .auto_harvest = true;
        profile.owned_pool.bank_quantities.insert("wine".into(), 1);
        for banked in [false, true] {
            let mut d = PassiveDemand::farming("tree", 20);
            d.assume_infinite_inputs = banked;
            let (slots, out) = finite_plot_trial(&catalog, &profile, d, banked);
            assert_eq!((slots, out.passive_wall_hours), (2, 4.));
            assert_eq!(out.ingredients_consumed["seed"], 6);
            assert_eq!(out.automation_items_consumed["wine"], 1);
        }
    }

    pub(super) fn ranch_fixture(
        schedule: AfkSchedule,
        lifespan_hours: f64,
        requires_pets: bool,
    ) -> (GameCatalog, PlayerProfile) {
        let mut catalog = GameCatalog::default();
        catalog.ranching_animals.insert(
            "Pig".into(),
            RanchingAnimal {
                id: "Pig".into(),
                display_name: "Pig".into(),
                display_name_plural: None,
                icon: String::new(),
                category: None,
                base_experience: 10.0,
                purchase_costs: CostBundle {
                    items: vec![],
                    currencies: vec![CurrencyQty {
                        currency_id: "MelvorBase:GoldPieces".into(),
                        quantity: 5,
                    }],
                },
                base_variant_interval: 0.0,
                lifespan_interval: lifespan_hours * 3_600_000.0,
                product_interval: 3_600_000.0,
                base_variant: None,
                variants: vec![],
                products: vec![ItemQty {
                    item_id: "Meat".into(),
                    quantity: 10,
                }],
                eats: vec![ItemQty {
                    item_id: "grain".into(),
                    quantity: 3,
                }],
                treats: vec![RanchingTreat {
                    item_id: "apple".into(),
                    quantity: 1,
                    satisfaction: 0.2,
                }],
                requires_pets,
                pack_satisfaction_bonuses: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.ranching_enclosures.insert(
            "Pen".into(),
            RanchingEnclosure {
                id: "Pen".into(),
                display_name: "Pen".into(),
                icon: String::new(),
                category: None,
                animals: vec!["Pig".into()],
                animal_limit: 1,
                costs: CostBundle {
                    items: vec![ItemQty {
                        item_id: "log".into(),
                        quantity: 1000,
                    }],
                    currencies: vec![],
                },
                upgrades_to: None,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        let mut profile = PlayerProfile {
            afk_schedule: schedule,
            ..Default::default()
        };
        for land in ["A", "B"] {
            profile.ranching.unlocked_lands.insert(land.into());
            profile.ranching.enclosures.insert(
                land.into(),
                RanchingEnclosureAssignment {
                    enclosure_id: "Pen".into(),
                    ..Default::default()
                },
            );
        }
        (catalog, profile)
    }

    #[test]
    fn simulate_passive_goal_at_zero_preserves_old_semantics() {
        let token = SimJobToken::new();
        let (catalog, profile) = farm_fixture(AfkSchedule::Repeating(vec![2.0, 10.0]));
        let demand = PassiveDemand::farming("tree", 0);
        let plan =
            partition_passive_slots(&catalog, &profile, &[demand], &profile.afk_schedule, false);
        let base = simulate_passive_goal(
            &catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(7),
            &token,
            Some(PassiveGoal::Harvests(2)),
        )
        .unwrap();
        for elapsed in [0.0, -5.0, f64::NAN] {
            let at = simulate_passive_goal_at(
                &catalog,
                &profile,
                &plan,
                &mut Xoshiro256PlusPlus::seed_from_u64(7),
                &token,
                Some(PassiveGoal::Harvests(2)),
                elapsed,
            )
            .unwrap();
            assert_eq!(at, base, "elapsed={elapsed}");
        }
    }

    #[test]
    fn farming_goal_split_matches_unsplit_on_repeating_schedule() {
        let token = SimJobToken::new();
        let schedule = AfkSchedule::Repeating(vec![2.0, 10.0]);
        let (catalog, mut profile) = farm_fixture(schedule.clone());
        let demand = PassiveDemand::farming("tree", 0);
        let plan = partition_passive_slots(
            &catalog,
            &profile,
            std::slice::from_ref(&demand),
            &schedule,
            false,
        );

        // Unsplit: 4 harvests across 2 plots with 1 regrow each.
        // Wave 1 ready at 1.5h -> manual check-in at 2.0h (2 harvests).
        // Regrow ready at 3.5h -> manual check-in at 12.0h (2 harvests).
        let unsplit = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(11),
            &token,
            Some(PassiveGoal::Harvests(4)),
            0.0,
        )
        .unwrap();
        assert!((unsplit.passive_wall_hours - 12.0).abs() < 1e-9);
        assert_eq!(unsplit.ingredients_consumed["seed"], 6);

        // Split into 2 + 2 harvests, passing elapsed_hours = 2.0 into batch 2.
        let batch1 = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(11),
            &token,
            Some(PassiveGoal::Harvests(2)),
            0.0,
        )
        .unwrap();
        assert!((batch1.passive_wall_hours - 2.0).abs() < 1e-9);
        assert_eq!(batch1.ingredients_consumed["seed"], 6);

        // Starting a fresh empty planting after 2.0h of prep also anchors to the 10h block [2, 12).
        let fresh_after_prep = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(11),
            &token,
            Some(PassiveGoal::Harvests(2)),
            2.0,
        )
        .unwrap();
        assert!((fresh_after_prep.passive_wall_hours - 10.0).abs() < 1e-9);

        profile
            .farming
            .plot_assignments
            .extend(batch1.successor_plots.clone());
        let plan2 = partition_passive_slots(&catalog, &profile, &[demand], &schedule, false);
        let batch2 = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan2,
            &mut Xoshiro256PlusPlus::seed_from_u64(11),
            &token,
            Some(PassiveGoal::Harvests(2)),
            batch1.passive_wall_hours,
        )
        .unwrap();
        assert!((batch2.passive_wall_hours - 10.0).abs() < 1e-9);
        assert!(batch2.ingredients_consumed.is_empty());
        assert!(
            (batch1.passive_wall_hours + batch2.passive_wall_hours - unsplit.passive_wall_hours)
                .abs()
                < 1e-9
        );
        assert_eq!(
            batch1.products["fruit"] + batch2.products["fruit"],
            unsplit.products["fruit"]
        );
        assert_eq!(batch2.successor_plots, unsplit.successor_plots);
    }

    #[test]
    fn ranching_animal_minutes_and_experience_at_24h_avoid_future_treats_and_match_unsplit() {
        let token = SimJobToken::new();
        let schedule = AfkSchedule::Repeating(vec![8.0, 16.0]);
        let (catalog, mut profile) = ranch_fixture(schedule.clone(), 100.0, false);
        let demand = PassiveDemand::ranching("Pig", None, 0).with_use_treats(true);
        let plan = partition_passive_slots(
            &catalog,
            &profile,
            std::slice::from_ref(&demand),
            &schedule,
            false,
        );

        // Unsplit 48h AnimalMinutes (2 pigs * 48h * 60 = 5760 min):
        // treats at t=0 (2) and t=24 (2), NOT at terminal t=48.
        let unsplit = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(19),
            &token,
            Some(PassiveGoal::AnimalMinutes(5760)),
            0.0,
        )
        .unwrap();
        assert!((unsplit.passive_wall_hours - 48.0).abs() < 1e-9);
        assert_eq!(unsplit.ingredients_consumed["apple"], 4);
        assert_eq!(unsplit.ingredients_consumed["grain"], 48 * 6);

        // Split 24h + 24h at elapsed_hours = 24.0:
        let b1 = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(19),
            &token,
            Some(PassiveGoal::AnimalMinutes(2880)),
            0.0,
        )
        .unwrap();
        assert!((b1.passive_wall_hours - 24.0).abs() < 1e-9);
        assert_eq!(b1.ingredients_consumed["apple"], 2);
        assert_eq!(b1.ingredients_consumed["grain"], 24 * 6);
        assert_eq!(b1.successor_ranching.lands["A"].treat, 0.0);

        let mut ranching = RanchContinuation::default();
        ranching.apply(b1.successor_ranching.clone(), &mut profile);
        let mut plan2 = partition_passive_slots(
            &catalog,
            &profile,
            std::slice::from_ref(&demand),
            &schedule,
            false,
        );
        plan2.ranching = ranching;
        let b2 = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan2,
            &mut Xoshiro256PlusPlus::seed_from_u64(19),
            &token,
            Some(PassiveGoal::AnimalMinutes(2880)),
            b1.passive_wall_hours,
        )
        .unwrap();
        assert!((b2.passive_wall_hours - 24.0).abs() < 1e-9);
        assert_eq!(b2.ingredients_consumed["apple"], 2);
        assert_eq!(b2.ingredients_consumed["grain"], 24 * 6);
        assert_eq!(
            b1.ingredients_consumed["log"] + b2.ingredients_consumed["log"],
            unsplit.ingredients_consumed["log"]
        );
        assert_eq!(
            b1.products["Meat"] + b2.products["Meat"],
            unsplit.products["Meat"]
        );
        assert_eq!(b2.successor_ranching, unsplit.successor_ranching);

        // Experience goal satisfied by Step 1 product XP right at t=24h breaks before Steps 2-6
        // (so 23 hourly feeds, 2 initial apples, no t=24h treat/feed/repair) and continuing to 25h
        // runs the deferred t=24h feed/maint/treat/repair exactly matching unsplit 25h.
        let (catalog, mut profile) = ranch_fixture(schedule.clone(), 100.0, false);
        let plan = partition_passive_slots(
            &catalog,
            &profile,
            std::slice::from_ref(&demand),
            &schedule,
            false,
        );
        let xp_at_24 = b1.xp_by_skill["MelvorBase:Ranching"];
        let exp24 = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(19),
            &token,
            Some(PassiveGoal::Experience(xp_at_24)),
            0.0,
        )
        .unwrap();
        assert!((exp24.passive_wall_hours - 24.0).abs() < 1e-9);
        assert_eq!(exp24.ingredients_consumed["apple"], 2);
        assert_eq!(exp24.ingredients_consumed["grain"], 23 * 6);

        let mut ranching = RanchContinuation::default();
        ranching.apply(exp24.successor_ranching.clone(), &mut profile);
        let mut plan_next =
            partition_passive_slots(&catalog, &profile, &[demand], &schedule, false);
        plan_next.ranching = ranching;
        let exp_next = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan_next,
            &mut Xoshiro256PlusPlus::seed_from_u64(19),
            &token,
            Some(PassiveGoal::Experience(1.0)),
            exp24.passive_wall_hours,
        )
        .unwrap();
        assert!((exp_next.passive_wall_hours - 1.0).abs() < 1e-9);
        assert_eq!(exp_next.ingredients_consumed["apple"], 2);
        assert_eq!(exp_next.ingredients_consumed["grain"], 6);

        let unsplit25 = simulate_passive_goal_at(
            &catalog,
            &ranch_fixture(schedule, 100.0, false).1,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(19),
            &token,
            Some(PassiveGoal::Experience(xp_at_24 + 1.0)),
            0.0,
        )
        .unwrap();
        assert!((unsplit25.passive_wall_hours - 25.0).abs() < 1e-9);
        assert_eq!(
            exp24.ingredients_consumed["apple"] + exp_next.ingredients_consumed["apple"],
            unsplit25.ingredients_consumed["apple"]
        );
        assert_eq!(
            exp24.ingredients_consumed["grain"] + exp_next.ingredients_consumed["grain"],
            unsplit25.ingredients_consumed["grain"]
        );
        assert_eq!(
            exp24.ingredients_consumed["log"] + exp_next.ingredients_consumed["log"],
            unsplit25.ingredients_consumed["log"]
        );
        assert_eq!(
            exp24.products["Meat"] + exp_next.products["Meat"],
            unsplit25.products["Meat"]
        );
        assert_eq!(exp_next.successor_ranching, unsplit25.successor_ranching);
    }

    #[test]
    fn ranching_pets_at_48h_keeps_real_ontick_treat_charge_and_matches_unsplit_72h() {
        let token = SimJobToken::new();
        let schedule = AfkSchedule::Continuous;
        let (catalog, mut profile) = ranch_fixture(schedule.clone(), 100.0, true);
        let demand = PassiveDemand::ranching("Pig", None, 0).with_use_treats(true);
        let plan = partition_passive_slots(
            &catalog,
            &profile,
            std::slice::from_ref(&demand),
            &schedule,
            false,
        );

        // At t=48h, OnTick runs _treatTimer (Step 4) BEFORE TickPet (Step 5c).
        let pets = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(23),
            &token,
            Some(PassiveGoal::Pets(3)),
            0.0,
        )
        .unwrap();
        assert!((pets.passive_wall_hours - 48.0).abs() < 1e-9);
        assert_eq!(pets.ranching_pets, 4);
        let slots = pets
            .successor_ranching
            .lands
            .keys()
            .map(|id| format!("ranch_land:{id}"))
            .collect();
        let replay = pets.replay_progress(&demand.target, &demand.demand_id, &slots);
        assert_eq!(replay.ranching_pets, pets.ranching_pets);
        assert_eq!(
            replay.ranching_animal_minutes_alive,
            pets.ranching_animal_minutes_alive
        );
        assert_eq!(replay.ranching_pen_peaks, pets.ranching_pen_peaks);
        assert_eq!(
            replay.successor_ranching.lands,
            pets.successor_ranching.lands
        );
        assert!(!replay.successor_ranching.lands.is_empty());
        assert_eq!(pets.ingredients_consumed["apple"], 6);
        assert_eq!(pets.ingredients_consumed["grain"], 48 * 6);

        // Continuing [48, 72] uses the already-refreshed t=48h treats without re-charging at 48h or 72h.
        let mut ranching = RanchContinuation::default();
        ranching.apply(pets.successor_ranching.clone(), &mut profile);
        let mut plan2 = partition_passive_slots(&catalog, &profile, &[demand], &schedule, false);
        plan2.ranching = ranching;
        let tail = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan2,
            &mut Xoshiro256PlusPlus::seed_from_u64(23),
            &token,
            Some(PassiveGoal::AnimalMinutes(2880)),
            pets.passive_wall_hours,
        )
        .unwrap();
        assert!((tail.passive_wall_hours - 24.0).abs() < 1e-9);
        assert_eq!(
            tail.ingredients_consumed.get("apple").copied().unwrap_or(0),
            0
        );

        let unsplit72 = simulate_passive_goal_at(
            &catalog,
            &ranch_fixture(schedule, 100.0, true).1,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(23),
            &token,
            Some(PassiveGoal::AnimalMinutes(72 * 60 * 2)),
            0.0,
        )
        .unwrap();
        assert_eq!(
            pets.ingredients_consumed["apple"]
                + tail.ingredients_consumed.get("apple").copied().unwrap_or(0),
            unsplit72.ingredients_consumed["apple"]
        );
        assert_eq!(
            pets.products["Meat"] + tail.products["Meat"],
            unsplit72.products["Meat"]
        );
        assert_eq!(tail.successor_ranching, unsplit72.successor_ranching);
    }

    #[test]
    fn ranching_mid_block_offline_cap_split_matches_unsplit() {
        let token = SimJobToken::new();
        let schedule = AfkSchedule::SingleWindow {
            hours: 12.0,
            offline_cap_hours: Some(6.0),
        };
        let (catalog, mut profile) = ranch_fixture(schedule.clone(), 100.0, false);
        let demand = PassiveDemand::ranching("Pig", None, 0).with_use_treats(true);
        let plan = partition_passive_slots(
            &catalog,
            &profile,
            std::slice::from_ref(&demand),
            &schedule,
            false,
        );

        // 2 pigs need 7.0 active hours (840 animal-minutes):
        // Window 0 [0, 12) gives 6.0 active hours, [6, 12) is capped, Window 1 [12, 13) gives 1.0 -> 13.0h.
        let unsplit = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(31),
            &token,
            Some(PassiveGoal::AnimalMinutes(840)),
            0.0,
        )
        .unwrap();
        assert!((unsplit.passive_wall_hours - 13.0).abs() < 1e-9);

        // Split at 4.0h mid-block (480 animal-minutes) + remaining 3.0 active hours (360 animal-minutes).
        let b1 = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(31),
            &token,
            Some(PassiveGoal::AnimalMinutes(480)),
            0.0,
        )
        .unwrap();
        assert!((b1.passive_wall_hours - 4.0).abs() < 1e-9);

        let mut ranching = RanchContinuation::default();
        ranching.apply(b1.successor_ranching.clone(), &mut profile);
        let mut plan2 = partition_passive_slots(&catalog, &profile, &[demand], &schedule, false);
        plan2.ranching = ranching;
        let b2 = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan2,
            &mut Xoshiro256PlusPlus::seed_from_u64(31),
            &token,
            Some(PassiveGoal::AnimalMinutes(360)),
            b1.passive_wall_hours,
        )
        .unwrap();
        assert!((b2.passive_wall_hours - 9.0).abs() < 1e-9);
        assert!(
            (b1.passive_wall_hours + b2.passive_wall_hours - unsplit.passive_wall_hours).abs()
                < 1e-9
        );
        assert_eq!(
            b1.products["Meat"] + b2.products["Meat"],
            unsplit.products["Meat"]
        );
        assert_eq!(b2.successor_ranching, unsplit.successor_ranching);
    }

    #[test]
    fn ranching_pets_goal_anchors_checkin_wait_to_elapsed_schedule_phase() {
        let token = SimJobToken::new();
        // Check-ins at 0, 10, 30, 40, 60, 70, ...
        let schedule = AfkSchedule::Repeating(vec![10.0, 20.0]);
        let (catalog, profile) = ranch_fixture(schedule.clone(), 100.0, true);
        let demand = PassiveDemand::ranching("Pig", None, 0).with_use_treats(false);
        let plan = partition_passive_slots(&catalog, &profile, &[demand], &schedule, false);

        // At phase 0: pet cooldown expires at t=48 -> next check-in is t=60 (duration 60h).
        let at0 = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(37),
            &token,
            Some(PassiveGoal::Pets(3)),
            0.0,
        )
        .unwrap();
        assert!((at0.passive_wall_hours - 60.0).abs() < 1e-9);

        // At phase 10 (after a 10h prep block): pet cooldown expires at t=58 -> next check-in is t=60 (duration 50h).
        let at10 = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(37),
            &token,
            Some(PassiveGoal::Pets(3)),
            10.0,
        )
        .unwrap();
        assert!((at10.passive_wall_hours - 50.0).abs() < 1e-9);
    }

    #[test]
    fn ranching_mixed_pen_24h_boundary_refreshes_survivor_without_double_charging_replacement() {
        let token = SimJobToken::new();
        let schedule = AfkSchedule::Continuous;
        let (mut catalog, mut profile) = ranch_fixture(schedule.clone(), 36.0, false);
        catalog
            .ranching_enclosures
            .get_mut("Pen")
            .unwrap()
            .animal_limit = 2;
        profile.ranching.unlocked_lands.remove("B");
        profile.ranching.enclosures.remove("B");
        profile
            .ranching
            .enclosures
            .get_mut("A")
            .unwrap()
            .auto_buy_animals
            .insert("Pig".into());

        // Construct a 2-animal pen at t=12h where animal 0 dies in 12h (at t=24h) and animal 1
        // dies in 24h (at t=36h), with treat refresh due in 12h (at t=24h).
        let mut initial = RanchContinuation::default();
        initial.lands.insert(
            "A".into(),
            SavedPen {
                first_minute: 1. / 60.,
                species: "Pig".into(),
                enclosure: "Pen".into(),
                animals: vec![
                    ActiveAnimalSim {
                        variant_id: None,
                        grew_up: true,
                        hunger: 1.0,
                        safety: None,
                        satisfaction: 0.,
                        wants_pets: false,
                        pet_count: 0,
                        is_sick: false,
                        active_treats: BTreeSet::from(["apple".to_string()]),
                        grow_up_time: f64::INFINITY,
                        death_time: 12.0,
                        next_pet_time: f64::INFINITY,
                    },
                    ActiveAnimalSim {
                        variant_id: None,
                        grew_up: true,
                        hunger: 1.0,
                        safety: None,
                        satisfaction: 0.,
                        wants_pets: false,
                        pet_count: 0,
                        is_sick: false,
                        active_treats: BTreeSet::from(["apple".to_string()]),
                        grow_up_time: f64::INFINITY,
                        death_time: 24.0,
                        next_pet_time: f64::INFINITY,
                    },
                ],
                maintenance: 1.0,
                product: 1.0,
                food: 1.0,
                upkeep: 1.0,
                treat: 12.0,
                breed: 1.0,
                manual: f64::INFINITY,
            },
        );

        let dur = |h| {
            PassiveDemand::ranching("Pig", None, 0)
                .with_duration_hours(h)
                .with_use_treats(true)
        };
        let mut plan_unsplit =
            partition_passive_slots(&catalog, &profile, &[dur(24.0)], &schedule, false);
        plan_unsplit.ranching = initial.clone();
        // Unsplit [12, 36]: at t=24h animal 0 dies & is replaced (1 apple via Init) and animal 1
        // survives & refreshes (1 apple via Step 4) -> 2 apples total (NOT 3).
        let unsplit = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan_unsplit,
            &mut Xoshiro256PlusPlus::seed_from_u64(41),
            &token,
            None,
            12.0,
        )
        .unwrap();
        assert_eq!(unsplit.ingredients_consumed["apple"], 2);

        // Split [12, 24] + [24, 36]:
        // Batch 1 ends at t=24h: animal 0 dies, animal 1 survives, 0 apples spent at terminal t=24h.
        let mut plan1 = partition_passive_slots(&catalog, &profile, &[dur(12.0)], &schedule, false);
        plan1.ranching = initial;
        let b1 = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan1,
            &mut Xoshiro256PlusPlus::seed_from_u64(41),
            &token,
            None,
            12.0,
        )
        .unwrap();
        assert_eq!(
            b1.ingredients_consumed.get("apple").copied().unwrap_or(0),
            0
        );
        assert_eq!(b1.successor_ranching.lands["A"].animals.len(), 1);
        assert_eq!(b1.successor_ranching.lands["A"].treat, 0.0);

        // Batch 2 starts at t=24h: replaces dead slot (1 apple via Init) + refreshes survivor (1 apple via Step 4) = 2 apples.
        let mut plan2 = partition_passive_slots(&catalog, &profile, &[dur(12.0)], &schedule, false);
        plan2.ranching = b1.successor_ranching;
        let b2 = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan2,
            &mut Xoshiro256PlusPlus::seed_from_u64(41),
            &token,
            None,
            24.0,
        )
        .unwrap();
        assert_eq!(b2.ingredients_consumed["apple"], 2);
        assert_eq!(
            b1.products["Meat"] + b2.products["Meat"],
            unsplit.products["Meat"]
        );
        assert_eq!(b2.successor_ranching, unsplit.successor_ranching);
    }

    #[test]
    fn detect_farming_plot_global_buff_skips_empty_and_respects_watering() {
        use mi2_data::profile::FarmingPlotAssignment;
        use mi2_data::{ComponentModifier, FarmingPlot, StatKey};

        let mut catalog = GameCatalog::default();
        catalog.farming_categories.insert(
            "cat:Flower".into(),
            FarmingCategory {
                id: "cat:Flower".into(),
                display_name: "Flower".into(),
                icon: String::new(),
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                can_water: true,
                can_compost: false,
                attracts_disease: false,
                attracts_pests: false,
                watering_modifier_template: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:FarmingAction".into(),
                        name: "PercentBonusesWhileGrowing".into(),
                    },
                    value: 0.5,
                    local_context: Some(serde_json::json!({
                        "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" }
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.farming_plots.insert(
            "p:Flower".into(),
            FarmingPlot {
                id: "p:Flower".into(),
                display_name: "Flower Plot".into(),
                category: "cat:Flower".into(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.farming_recipes.insert(
            "r:Rose".into(),
            FarmingRecipe {
                id: "r:Rose".into(),
                display_name: "Rose".into(),
                icon: String::new(),
                category: "cat:Flower".into(),
                base_experience: 1.0,
                base_interval: 3_600_000.0,
                product: ItemQty {
                    item_id: "i:Rose".into(),
                    quantity: 1,
                },
                ingredients: CostBundle::default(),
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                automation_costs: CostBundle::default(),
                automation_requirements: vec![],
                free_auto_watering_requirements: vec![],
                regrows: 0,
                regrow_interval: 0.0,
                grown_interval: 0.0,
                bonuses_when_grown: Some(ModifierBundle {
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:Experience".into(),
                            name: "PercentXPGained".into(),
                        },
                        value: 0.05,
                        local_context: None,
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    ..Default::default()
                }),
                can_water: None,
                can_compost: None,
                attracts_disease: None,
                attracts_pests: None,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        let mut profile = PlayerProfile::default();
        profile.farming.plot_assignments.insert(
            "p:Flower".into(),
            FarmingPlotAssignment {
                recipe_id: Some("r:Rose".into()),
                providing_bonuses: false,
                is_growing: Some(false),
                is_watered: true,
                auto_water: false,
                ..Default::default()
            },
        );
        assert!(detect_farming_plot_global_buff(&catalog, &profile, "p:Flower").is_none());

        profile
            .farming
            .plot_assignments
            .get_mut("p:Flower")
            .unwrap()
            .is_growing = Some(true);
        let buff = detect_farming_plot_global_buff(&catalog, &profile, "p:Flower")
            .expect("manually watered growing plot must detect displaced buff");
        assert!((buff.multiplier - 0.5).abs() < 1e-9);
    }

    #[test]
    fn expired_imported_ranching_animal_is_replaced_at_start_hours() {
        use mi2_data::profile::{
            RanchingAnimalSnapshot, RanchingEnclosureAssignment, RanchingLandSnapshot,
            RanchingSnapshot,
        };
        use mi2_data::{RanchingAnimal, RanchingEnclosure};

        let pig = "MelvorBase:Pig";
        let mut catalog = GameCatalog::default();
        catalog.ranching_animals.insert(
            pig.into(),
            RanchingAnimal {
                id: pig.into(),
                display_name: "Pig".into(),
                display_name_plural: None,
                icon: String::new(),
                category: None,
                base_experience: 1.0,
                purchase_costs: CostBundle::default(),
                base_variant_interval: 0.0,
                lifespan_interval: 7_200_000.0,
                product_interval: 3_600_000.0,
                base_variant: None,
                variants: vec![],
                products: vec![ItemQty {
                    item_id: "i:Meat".into(),
                    quantity: 2,
                }],
                eats: vec![],
                treats: vec![],
                requires_pets: false,
                pack_satisfaction_bonuses: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.ranching_enclosures.insert(
            "enc:1".into(),
            RanchingEnclosure {
                id: "enc:1".into(),
                display_name: "Pen".into(),
                icon: String::new(),
                animals: vec![pig.into()],
                animal_limit: 1,
                costs: CostBundle::default(),
                upgrades_to: None,
                requirements: vec![],
                display_requirements: vec![],
                category: None,
            },
        );
        let mut profile = PlayerProfile::default();
        profile.ranching.unlocked_lands.insert("land:1".into());
        profile.ranching.enclosures.insert(
            "land:1".into(),
            RanchingEnclosureAssignment {
                enclosure_id: "enc:1".into(),
                animals: vec![mi2_data::profile::RanchingAnimalSlot {
                    animal_id: pig.into(),
                    variant_id: None,
                    count: 1,
                }],
                // auto_buy disabled so only start_hours initial restocking can fill the pen.
                ..Default::default()
            },
        );
        profile.ranching.snapshot = Some(RanchingSnapshot {
            maintenance_ticks: None,
            food_ticks: None,
            product_ticks: None,
            treat_ticks: None,
            lands: BTreeMap::from([(
                "land:1".into(),
                RanchingLandSnapshot {
                    enclosure_id: "enc:1".into(),
                    maintenance: 1.0,
                    custom_ticks: Some(120),
                    animals: vec![RanchingAnimalSnapshot {
                        animal_id: pig.into(),
                        variant_id: None,
                        active_treats: Default::default(),
                        is_sick: false,
                        hunger: 1.0,
                        safety: 1.0,
                        satisfaction: 0.0,
                        wants_pets: false,
                        pet_count: 0,
                        lifespan_ticks: 2.1, // dies at 122s, before start_hours = 180s
                        variant_ticks: 0.0,
                        pet_ticks: 0.0,
                    }],
                },
            )]),
        });
        let schedule = AfkSchedule::Repeating(vec![8.0]);
        let demand = PassiveDemand::ranching(pig, None, 0).with_duration_hours(2.0);
        let plan = partition_passive_slots(&catalog, &profile, &[demand], &schedule, true);
        let out = simulate_passive_goal_at(
            &catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(19),
            &crate::runner::SimJobToken::new(),
            None,
            180.0 / 3600.0,
        )
        .expect("simulate ranching");
        assert!(
            out.products.get("i:Meat").copied().unwrap_or(0) >= 1,
            "expired imported animal must be filtered out at start_hours so a fresh pig stocks and produces Meat, got {:?}",
            out.products
        );
        assert_eq!(
            out.ranching_animal_minutes_alive
                .get(pig)
                .copied()
                .unwrap_or(0),
            120
        );
    }

    #[test]
    fn non_finite_lag_and_duration_timers_stay_finite() {
        let schedules = [
            AfkSchedule::Continuous,
            AfkSchedule::SingleWindow {
                hours: 8.0,
                offline_cap_hours: Some(4.0),
            },
            AfkSchedule::Repeating(vec![6.0, 10.0]),
        ];
        for schedule in &schedules {
            for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
                let t = next_checkin_at_or_after(2.5, schedule, bad);
                assert!(
                    t.is_finite() && t >= 2.5 - TIME_EPS,
                    "next_checkin_at_or_after must stay finite for bad lag {bad:?} under {schedule:?}, got {t}"
                );
                let adv = advance_passive_timer(3.0, bad, schedule, Some(4.0));
                assert_eq!(
                    adv, 3.0,
                    "advance_passive_timer must return start_hours for non-finite duration {bad:?}"
                );
            }
        }
        assert_eq!(
            next_checkin_at_or_after(2.5, &AfkSchedule::Continuous, f64::NAN),
            2.5
        );
        assert_eq!(
            next_checkin_at_or_after(2.5, &AfkSchedule::Continuous, f64::INFINITY),
            2.5
        );
    }
}
