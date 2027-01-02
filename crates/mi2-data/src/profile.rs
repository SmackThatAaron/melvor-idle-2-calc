use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tempfile::Builder as TempFileBuilder;
use thiserror::Error;

/// Copy-on-write `Arc` wrapper that serializes identically to `T` and makes
/// cloning large rarely-mutated profile/catalog collections O(1).
#[derive(Debug)]
pub struct Shared<T>(Arc<T>);

impl<T> Shared<T> {
    #[inline]
    pub fn new(value: T) -> Self {
        Self(Arc::new(value))
    }

    #[inline]
    pub fn into_inner(self) -> T
    where
        T: Clone,
    {
        Arc::unwrap_or_clone(self.0)
    }

    #[inline]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl<T> Clone for Shared<T> {
    #[inline]
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T: Default> Default for Shared<T> {
    #[inline]
    fn default() -> Self {
        Self(Arc::new(T::default()))
    }
}

impl<T: PartialEq> PartialEq for Shared<T> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        *self.0 == *other.0
    }
}

impl<T: Eq> Eq for Shared<T> {}

impl<T> Deref for Shared<T> {
    type Target = T;

    #[inline]
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T: Clone> DerefMut for Shared<T> {
    #[inline]
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}

impl<T> From<T> for Shared<T> {
    #[inline]
    fn from(value: T) -> Self {
        Self::new(value)
    }
}

impl<T> AsRef<T> for Shared<T> {
    #[inline]
    fn as_ref(&self) -> &T {
        &self.0
    }
}

impl<T: Serialize> Serialize for Shared<T> {
    #[inline]
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Shared<T> {
    #[inline]
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        T::deserialize(deserializer).map(Self::new)
    }
}

impl<'a, T> IntoIterator for &'a Shared<T>
where
    &'a T: IntoIterator,
{
    type Item = <&'a T as IntoIterator>::Item;
    type IntoIter = <&'a T as IntoIterator>::IntoIter;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        (&*self.0).into_iter()
    }
}

impl<'a, T: Clone> IntoIterator for &'a mut Shared<T>
where
    &'a mut T: IntoIterator,
{
    type Item = <&'a mut T as IntoIterator>::Item;
    type IntoIter = <&'a mut T as IntoIterator>::IntoIter;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        Arc::make_mut(&mut self.0).into_iter()
    }
}

/// Current serialized JSON schema version for [`PlayerProfile`].
pub const PROFILE_SCHEMA_VERSION: u32 = 1;
/// Maximum serialized profile JSON file size accepted by [`load_profile`] / [`list_profiles`] (32 MiB).
pub const MAX_PROFILE_JSON_BYTES: u64 = 32 * 1024 * 1024;

fn default_schema_version() -> u32 {
    PROFILE_SCHEMA_VERSION
}

fn default_true() -> bool {
    true
}

fn default_one_u32() -> u32 {
    1
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Errors returned by profile persistence and validation operations.
#[derive(Debug, Error)]
pub enum ProfileError {
    #[error("I/O error during profile persistence: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON serialization/deserialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid profile ID `{0}` (must be 1..=128 ASCII alphanumeric, `-`, or `_` chars)")]
    InvalidProfileId(String),
    #[error("profile `{0}` not found")]
    NotFound(String),
    #[error("profile `{0}` already exists")]
    AlreadyExists(String),
    #[error("invalid AFK schedule: {0}")]
    InvalidSchedule(String),
    #[error("could not determine platform application data directory")]
    NoDataDir,
}

/// Lightweight profile metadata returned by [`list_profiles`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileSummary {
    pub id: String,
    pub name: String,
    pub schema_version: u32,
    pub total_level: u32,
    pub is_demo: bool,
    pub updated_at_epoch_ms: u64,
}

/// Per-skill level and XP progress.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillProgress {
    #[serde(deserialize_with = "deserialize_live_skill_level")]
    pub level: u32,
    pub xp: f64,
}

// Old calculator profiles could be edited above the game's cap. Preserve
// their actual XP and normalize only the standard skill level on input.
fn deserialize_live_skill_level<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<u32, D::Error> {
    Ok(u32::deserialize(deserializer)?.clamp(1, crate::requirements::MAX_LIVE_SKILL_LEVEL))
}

impl Default for SkillProgress {
    fn default() -> Self {
        Self { level: 1, xp: 0.0 }
    }
}

/// Per-task Mastery Guild progress imported from `.sav` (`ActiveMasteryGuildTask`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MasteryTaskProgress {
    #[serde(default)]
    pub progress: f64,
    #[serde(default)]
    pub completed: bool,
    #[serde(default)]
    pub trigger_met: bool,
}

/// Per-animal Hunting Journal progress (levels 1..=25).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HuntingAnimalProgress {
    pub discovered: bool,
    pub journal_level: u32,
    pub journal_xp: f64,
}

impl Default for HuntingAnimalProgress {
    fn default() -> Self {
        Self {
            // HuntingAnimalJournalEntry initializes new animals as discovered.
            discovered: true,
            journal_level: 1,
            journal_xp: 0.0,
        }
    }
}

/// Per-technique Agility Technique progress (levels 1..=LevelCap).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgilityTechniqueProgress {
    pub level: u32,
    pub xp: f64,
}

impl Default for AgilityTechniqueProgress {
    fn default() -> Self {
        Self { level: 1, xp: 0.0 }
    }
}

/// Per-constellation Astrology knowledge and unlocked minor/major nodes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AstrologyConstellationState {
    pub knowledge: f64,
    #[serde(default)]
    pub unlocked_minor_nodes: BTreeSet<String>,
    #[serde(default)]
    pub unlocked_major_nodes: BTreeSet<String>,
}

/// Optional pre-activated (or pending) Astrology bonus event stored on the profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveAstrologyBonusEvent {
    pub event_id: String,
    pub charges_left: i64,
    #[serde(default)]
    pub is_activated: bool,
}

/// Optional pre-activated (or pending) Rare skill Aurora bonus event (`ActiveRareBonusesEvent`),
/// keyed by skill entity ID (e.g. `"MelvorBase:Combat"`, `"MelvorBase:Mining"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveRareBonusEvent {
    pub event_id: String,
    pub charges_left: i64,
    #[serde(default)]
    pub is_activated: bool,
}

/// Player's owned equipment/toolbelt pool, bank & consumable quantities, and currency balances.
#[derive(Debug, Clone, Default, Eq, Serialize, Deserialize)]
pub struct OwnedPool {
    /// Checked-off owned permanent/equippable items (equipment, skill tools, toolbelt gear).
    #[serde(default)]
    pub owned_items: Shared<BTreeSet<String>>,
    /// Exact integer bank stock quantities by item ID (crafting inputs and general inventory).
    #[serde(default)]
    pub bank_quantities: Shared<BTreeMap<String, u64>>,
    /// Exact integer consumable quantities by item ID (potions per group/potency, food, bait,
    /// runes, ammo, traps, feed, charcoal, toolbelt utility charges).
    ///
    /// When an item is present here, [`Self::consumable_quantity`] uses this value directly
    /// (avoiding double-counting against `bank_quantities`); otherwise it falls back to
    /// `bank_quantities`.
    #[serde(default)]
    pub consumable_quantities: Shared<BTreeMap<String, u64>>,
    /// Exact integer currency balances by currency ID (`MelvorBase:GP`, `MelvorBase:SlayerCoins`,
    /// `MelvorBase:PrayerPoints`, etc.).
    #[serde(default)]
    pub currencies: Shared<BTreeMap<String, i64>>,
}

impl PartialEq for OwnedPool {
    fn eq(&self, other: &Self) -> bool {
        (self.owned_items.ptr_eq(&other.owned_items) || self.owned_items == other.owned_items)
            && (self.bank_quantities.ptr_eq(&other.bank_quantities)
                || self.bank_quantities == other.bank_quantities)
            && (self
                .consumable_quantities
                .ptr_eq(&other.consumable_quantities)
                || self.consumable_quantities == other.consumable_quantities)
            && (self.currencies.ptr_eq(&other.currencies) || self.currencies == other.currencies)
    }
}

fn resolve_currency_key(contains: impl Fn(&str) -> bool, id: &str) -> &str {
    let alias = match id {
        "MelvorBase:GoldPieces" => "MelvorBase:GP",
        "MelvorBase:GP" => "MelvorBase:GoldPieces",
        _ => return id,
    };
    if !contains(id) && contains(alias) {
        alias
    } else {
        id
    }
}

/// Some older profiles store gold under GP. Resolve the key against the
/// actual wallet so queries, payments and refunds all use the same balance.
pub fn currency_balance_key<'a, V>(wallet: &BTreeMap<String, V>, id: &'a str) -> &'a str {
    resolve_currency_key(|k| wallet.contains_key(k), id)
}

impl OwnedPool {
    /// Returns `true` if the item is checked off as owned or has positive stock in bank/consumables.
    pub fn is_owned(&self, item_id: &str) -> bool {
        self.owned_items.contains(item_id)
            || self.bank_quantity(item_id) > 0
            || self
                .consumable_quantities
                .get(item_id)
                .copied()
                .unwrap_or(0)
                > 0
    }

    pub fn mark_owned(&mut self, item_id: impl Into<String>) {
        let key = item_id.into();
        if !self.owned_items.contains(&key) {
            self.owned_items.insert(key);
        }
    }

    pub fn bank_quantity(&self, item_id: &str) -> u64 {
        self.bank_quantities.get(item_id).copied().unwrap_or(0)
    }

    pub fn set_bank_quantity(&mut self, item_id: impl Into<String>, quantity: u64) {
        let key = item_id.into();
        if quantity == 0 {
            if self.bank_quantities.contains_key(&key) {
                self.bank_quantities.remove(&key);
            }
            if self.consumable_quantities.get(&key) == Some(&0) {
                self.consumable_quantities.remove(&key);
            }
        } else if self.bank_quantities.get(&key) != Some(&quantity) {
            self.bank_quantities.insert(key, quantity);
        }
    }

    /// Returns the effective consumable stock for `item_id`, preferring `consumable_quantities`
    /// if explicitly recorded and falling back to `bank_quantities` without double-counting.
    pub fn consumable_quantity(&self, item_id: &str) -> u64 {
        self.consumable_quantities
            .get(item_id)
            .or_else(|| self.bank_quantities.get(item_id))
            .copied()
            .unwrap_or(0)
    }

    pub fn set_consumable_quantity(&mut self, item_id: impl Into<String>, quantity: u64) {
        let key = item_id.into();
        if quantity == 0 {
            if self.bank_quantities.contains_key(&key) {
                if self.consumable_quantities.get(&key) != Some(&0) {
                    self.consumable_quantities.insert(key, 0);
                }
            } else if self.consumable_quantities.contains_key(&key) {
                self.consumable_quantities.remove(&key);
            }
        } else if self.consumable_quantities.get(&key) != Some(&quantity) {
            self.consumable_quantities.insert(key, quantity);
        }
    }

    pub fn currency(&self, currency_id: &str) -> i64 {
        self.currencies
            .get(currency_balance_key(&self.currencies, currency_id))
            .copied()
            .unwrap_or(0)
    }

    pub fn set_currency(&mut self, currency_id: impl Into<String>, quantity: i64) {
        let id = currency_id.into();
        let resolved = currency_balance_key(&self.currencies, &id);
        if self.currencies.get(resolved) == Some(&quantity) {
            return;
        }
        let key = resolved.to_owned();
        if let Some(balance) = self.currencies.get_mut(&key) {
            *balance = quantity;
        } else {
            self.currencies.insert(id, quantity);
        }
    }
}

/// How a finite consumable behaves when its entered stock reaches 0 during simulation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DepletionMode {
    /// Runs buffed/active until stock hits 0, then drops optional buff or halts required action.
    #[default]
    Deplete,
    /// Dynamically attaches consumable replenishment as a child supply-chain node.
    SelfSustain,
    /// Ignores stock cap to preview steady-state buffed rates (still deducts GP cost).
    Infinite,
}

/// Configuration for a single active consumable slot (potion, food, bait, ammo, trap, utility).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsumableSlotConfig {
    pub item_id: String,
    #[serde(default)]
    pub depletion_mode: DepletionMode,
    /// Optional per-loadout quantity override; when `None`, draws from `PlayerProfile.owned_pool`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity_override: Option<u64>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl ConsumableSlotConfig {
    pub fn new(item_id: impl Into<String>, depletion_mode: DepletionMode) -> Self {
        Self {
            item_id: item_id.into(),
            depletion_mode,
            quantity_override: None,
            enabled: true,
        }
    }
}

/// Configured equipment, toolbelt, combat, and consumable loadout for a skill (or enemy override).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkillLoadout {
    /// EquipmentSlot ID -> Item ID (respecting 12 live EquipmentSlots & 42 Set Bonuses).
    #[serde(default)]
    pub equipment: BTreeMap<String, String>,
    /// ToolbeltSlot ID -> Item ID (skill tools, potions, and utility slots).
    #[serde(default)]
    pub toolbelt: BTreeMap<String, String>,
    /// Active food slot (shared across Combat, Thieving fail damage, and Agility obstacle/trap damage).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub food: Option<ConsumableSlotConfig>,
    /// Active potion slot config with depletion mode.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub potion: Option<ConsumableSlotConfig>,
    /// Active fishing bait or hunting bait consumable config.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bait: Option<ConsumableSlotConfig>,
    /// Active hunting trap consumable config.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trap: Option<ConsumableSlotConfig>,
    /// Active ranged ammo consumable config.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ammo: Option<ConsumableSlotConfig>,
    /// Additional consumable slots keyed by slot/toolbelt/purpose ID (e.g. toolbelt charges).
    #[serde(default)]
    pub extra_consumables: BTreeMap<String, ConsumableSlotConfig>,
    /// Selected combat attack stance ID (e.g. `MelvorBase:Stab`, `MelvorBase:Slash`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attack_stance: Option<String>,
    /// Selected magic attack spell ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub magic_spell: Option<String>,
    /// Selected magic imbuement ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub magic_imbuement: Option<String>,
    /// Active prayers keyed by PrayerSlot ID -> Prayer ID.
    #[serde(default)]
    pub prayers: BTreeMap<String, String>,
    /// Depletion mode for Magic spell & imbuement runes.
    #[serde(default)]
    pub rune_depletion_mode: DepletionMode,
    /// Depletion mode for Prayer points.
    #[serde(default)]
    pub prayer_depletion_mode: DepletionMode,
    /// Whether Hunting trapless mode is enabled for this loadout.
    #[serde(default)]
    pub trapless_enabled: bool,
}

/// Per-Slayer-Master task rules (blocked enemies, skipped/rerolled enemies, auto-extend, auto-slayer).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlayerMasterConfig {
    /// Enemy IDs placed in unlocked Slayer block slots (excluded from task pool).
    #[serde(default)]
    pub blocked_enemies: BTreeSet<String>,
    /// Enemy IDs rerolled/skipped when assigned (incurs master reroll cost).
    #[serde(default)]
    pub skipped_enemies: BTreeSet<String>,
    /// Enemy IDs extended once when assigned (incurs extension cost).
    #[serde(default)]
    pub extended_enemies: BTreeSet<String>,
    #[serde(default)]
    pub auto_slayer: bool,
    /// Opt in to the saved assignment for finite runs. Steady-state rate
    /// probes always use the full pool of prospective assignments.
    #[serde(default)]
    pub resume_current_task: bool,
    /// Just assigned by a prior simulated kill. Apply the user's skip or
    /// extension policy once when they next choose this master.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending_assignment: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_task_enemy: Option<String>,
    #[serde(default)]
    pub current_task_length: u32,
    #[serde(default)]
    pub current_task_progress: u32,
}

/// Player's Slayer Master preferences, block/skip/extend rules, and per-enemy combat overrides.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlayerPreferences {
    /// SlayerMaster ID -> block/skip/extend/auto-slayer config.
    #[serde(default)]
    pub masters: BTreeMap<String, SlayerMasterConfig>,
    /// Global fallback enemy IDs to skip across all masters.
    #[serde(default)]
    pub global_skip_enemies: BTreeSet<String>,
    /// Optional per-enemy Combat loadout overrides (Enemy ID -> SkillLoadout).
    #[serde(default)]
    pub enemy_loadouts: BTreeMap<String, SkillLoadout>,
}

/// Saved lifecycle of the active recipe. Queue timestamps never cross the IPC boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum FarmingCrop {
    Growing {
        ticks_left: u32,
    },
    Regrowing {
        ticks_left: u32,
        regrows_remaining: u32,
    },
    Ready {
        item_id: String,
        quantity: u32,
        regrows_remaining: u32,
    },
}

/// Configured/imported state of a single Farming plot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FarmingPlotAssignment {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<FarmingCrop>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipe_id: Option<String>,
    /// Whether the plot is actively growing (`FarmingPlotState::Growing`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_growing: Option<bool>,
    /// Whether the plot is currently watered.
    #[serde(default)]
    pub is_watered: bool,
    /// Whether the plot is grown/providing its `BonusesWhenGrown`.
    #[serde(default)]
    pub providing_bonuses: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compost_item_id: Option<String>,
    /// User-selected recipe for auto-planting (distinct from active planted `recipe_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_recipe_id: Option<String>,
    /// User-selected compost for auto-composting (distinct from active `compost_item_id`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_compost_item_id: Option<String>,
    #[serde(default)]
    pub auto_plant: bool,
    #[serde(default)]
    pub auto_harvest: bool,
    #[serde(default)]
    pub auto_compost: bool,
    #[serde(default)]
    pub auto_water: bool,
}

/// The mill uses a separate inventory. Inputs already transferred to it
/// must not be charged to the player's bank a second time.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SavedGrainMill {
    #[serde(default)]
    pub recipe_id: Option<String>,
    #[serde(default)]
    pub ticks_left: Option<u32>,
    #[serde(default)]
    pub hopper: BTreeMap<String, u64>,
    #[serde(default)]
    pub ready: Option<(String, u64)>,
}

/// Player's Farming unlocks, planted global-buff plots, automation flags, and check-in lag settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FarmingProfileState {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub bonus_ticks_left: BTreeMap<String, u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grain_mill: Option<SavedGrainMill>,
    #[serde(default)]
    pub unlocked_plots: BTreeSet<String>,
    #[serde(default)]
    pub plot_assignments: BTreeMap<String, FarmingPlotAssignment>,
    /// Extra harvest/replant check-in lag in hours for non-automated plots in Continuous mode.
    #[serde(default)]
    pub manual_checkin_lag_hours: f64,
    /// Whether dedicating plots to a supply chain displaces planted global-buff crops.
    #[serde(default)]
    pub displace_global_buffs: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_compost_item: Option<String>,
    #[serde(default = "default_true")]
    pub default_water_plots: bool,
}

impl Default for FarmingProfileState {
    fn default() -> Self {
        Self {
            bonus_ticks_left: BTreeMap::new(),
            grain_mill: None,
            unlocked_plots: BTreeSet::new(),
            plot_assignments: BTreeMap::new(),
            manual_checkin_lag_hours: 0.0,
            displace_global_buffs: false,
            default_compost_item: None,
            default_water_plots: true,
        }
    }
}

/// Animal count & variant housed in a Ranching enclosure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RanchingAnimalSlot {
    pub animal_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant_id: Option<String>,
    #[serde(default = "default_one_u32")]
    pub count: u32,
}

/// Constructed enclosure, purchased upgrades, and active animals on a Ranching land.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RanchingEnclosureAssignment {
    pub enclosure_id: String,
    #[serde(default)]
    pub active_upgrades: BTreeSet<String>,
    #[serde(default)]
    pub animals: Vec<RanchingAnimalSlot>,
    #[serde(default)]
    pub auto_buy_animals: BTreeSet<String>,
}

/// Individual state in save order. Animal counters are remaining one-minute
/// enclosure updates and can keep decreasing after passing zero.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RanchingAnimalSnapshot {
    pub animal_id: String,
    pub variant_id: Option<String>,
    pub active_treats: BTreeSet<String>,
    pub is_sick: bool,
    pub hunger: f64,
    pub safety: f64,
    pub satisfaction: f64,
    pub wants_pets: bool,
    pub pet_count: i32,
    pub lifespan_ticks: f64,
    pub variant_ticks: f64,
    pub pet_ticks: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RanchingLandSnapshot {
    pub enclosure_id: String,
    pub maintenance: f64,
    /// Engine ticks until the next one-minute animal update.
    pub custom_ticks: Option<u32>,
    /// Engine ticks until the next hourly `BreedTimer` check.
    pub breed_ticks: Option<u32>,
    pub animals: Vec<RanchingAnimalSnapshot>,
}

/// Remaining engine ticks for running or paused timers, plus individual
/// animal state before any edits to the grouped enclosure assignments.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RanchingSnapshot {
    pub maintenance_ticks: Option<u32>,
    pub food_ticks: Option<u32>,
    pub product_ticks: Option<u32>,
    pub treat_ticks: Option<u32>,
    pub lands: BTreeMap<String, RanchingLandSnapshot>,
}

/// Player's Ranching lands, enclosures, upgrades, active animal variants, and displacement settings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RanchingProfileState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<RanchingSnapshot>,
    #[serde(default)]
    pub unlocked_lands: BTreeSet<String>,
    #[serde(default)]
    pub enclosures: BTreeMap<String, RanchingEnclosureAssignment>,
    #[serde(default)]
    pub discovered_variants: BTreeMap<String, u32>,
    #[serde(default)]
    pub blacklisted_treats: BTreeSet<String>,
    /// Extra check-in lag in hours for non-automated enclosures in Continuous mode.
    #[serde(default)]
    pub manual_checkin_lag_hours: f64,
    /// Whether dedicating enclosures to a supply chain displaces active global-buff variants.
    #[serde(default)]
    pub displace_global_buffs: bool,
}

/// Player check-in & AFK session schedule.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub enum AfkSchedule {
    /// Instant task switching the moment a step finishes.
    #[default]
    Continuous,
    /// Single repeating AFK window in hours (e.g. `24.0` = 1x/day).
    SingleWindow {
        hours: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offline_cap_hours: Option<f64>,
    },
    /// Multi-block repeating check-in pattern in hours (e.g. `vec![6.0, 6.0, 12.0]`).
    Repeating(Vec<f64>),
}

impl AfkSchedule {
    pub fn is_continuous(&self) -> bool {
        matches!(self, Self::Continuous)
    }

    pub fn block_hours(&self) -> Vec<f64> {
        match self {
            Self::Continuous => Vec::new(),
            Self::SingleWindow { hours, .. } => vec![*hours],
            Self::Repeating(blocks) => blocks.clone(),
        }
    }

    pub fn cycle_hours(&self) -> f64 {
        self.block_hours().into_iter().sum()
    }

    pub fn validate(&self) -> Result<(), ProfileError> {
        match self {
            Self::Continuous => Ok(()),
            Self::SingleWindow {
                hours,
                offline_cap_hours,
            } => {
                if !hours.is_finite() || *hours <= 0.0 {
                    return Err(ProfileError::InvalidSchedule(format!(
                        "single AFK window hours must be positive and finite, got {hours}"
                    )));
                }
                if let Some(cap) = offline_cap_hours
                    && (!cap.is_finite() || *cap <= 0.0)
                {
                    return Err(ProfileError::InvalidSchedule(format!(
                        "offline cap hours must be positive and finite, got {cap}"
                    )));
                }
                Ok(())
            }
            Self::Repeating(blocks) => {
                if blocks.is_empty() {
                    return Err(ProfileError::InvalidSchedule(
                        "repeating AFK schedule must contain at least one block".to_string(),
                    ));
                }
                for (i, &h) in blocks.iter().enumerate() {
                    if !h.is_finite() || h <= 0.0 {
                        return Err(ProfileError::InvalidSchedule(format!(
                            "AFK schedule block {i} must be positive and finite, got {h}"
                        )));
                    }
                }
                if !self.cycle_hours().is_finite() {
                    return Err(ProfileError::InvalidSchedule(
                        "repeating AFK schedule total cycle hours must be finite".to_string(),
                    ));
                }
                Ok(())
            }
        }
    }
}

/// Environment Time-of-Day & Weather simulation mode.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimeWeatherConfig {
    /// Weight conditional modifiers across the full 24h Day/Sunset/Night and Clear/Rain cycle.
    #[default]
    AverageFullCycle,
    /// Pin simulation to a specific `DaySegment` and/or `WeatherType` ID.
    Pinned {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        day_segment: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        weather_type: Option<String>,
    },
}

/// Saved state of a single goal inside an active quest task.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuestGoalProgress {
    #[serde(default)]
    pub progress: f64,
    #[serde(default)]
    pub is_complete: bool,
    #[serde(default)]
    pub is_active: bool,
}

/// Saved state of a single task inside an active quest step (`ActiveQuestTask`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuestTaskProgress {
    /// 0-based task index within the quest step (`TasksInOrder`).
    #[serde(default)]
    pub task_index: u32,
    /// Optional task ID string from save data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// Whether this task is currently active (not yet completed and not inactive).
    #[serde(default)]
    pub is_active: bool,
    /// Whether this task is already completed.
    #[serde(default)]
    pub is_complete: bool,
    /// Goal ID -> saved goal progress/flags.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub goals: BTreeMap<String, QuestGoalProgress>,
}

/// Detailed active quest step task/goal progress imported from `.sav` (or set programmatically).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ActiveQuestStepProgress {
    /// 0-based active step index.
    #[serde(default)]
    pub step: u32,
    /// Per-task progress keyed by 0-based task index.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tasks: BTreeMap<u32, QuestTaskProgress>,
}

/// Saved per-animal Hunting configuration (selected trap, bait toggle, trapless toggle).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HuntingAnimalConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_trap: Option<String>,
    #[serde(default)]
    pub use_bait: bool,
    #[serde(default)]
    pub trapless_enabled: bool,
}
/// Receiver recipe ID -> effect ID -> remaining full cuts.
pub type OvergrowthStacks = BTreeMap<String, BTreeMap<String, u32>>;

/// Complete player progression, unlocks, owned-item pool, per-skill loadouts, and schedule profile.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlayerProfile {
    /// Current shared health. Missing in older calculator profiles and fresh characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_hp: Option<f64>,
    /// Reserved stacks remain in the bank even at zero quantity.
    #[serde(default)]
    pub bank_placeholders: Shared<BTreeSet<String>>,
    /// A survey reward was already obtained since the previous successful trap.
    #[serde(default)]
    pub hunting_survey_blocked: bool,
    /// Imported Hunting setting. Explicit simulator kits remain pinned.
    #[serde(default)]
    pub hunting_auto_swap: bool,
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub gamemode: String,
    #[serde(default)]
    pub updated_at_epoch_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_save_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_save_version: Option<i32>,

    /// Skill entity ID (e.g. `"MelvorBase:Woodcutting"`) -> level & XP.
    #[serde(default)]
    pub skills: HashMap<String, SkillProgress>,
    /// Shop purchase ID (e.g. `"MelvorBase:AutoEat2"`) -> purchase count.
    #[serde(default)]
    pub shop_purchases: HashMap<String, u32>,
    /// Claimed quest IDs (e.g. `"MelvorBase:MQ10"`).
    #[serde(default)]
    pub completed_quests: BTreeSet<String>,
    /// Quest IDs with completed objectives and rewards awaiting claim.
    #[serde(default)]
    pub claimable_quests: BTreeSet<String>,
    /// Active quest ID -> current step index (0-based) for `QuestStepActive` requirements.
    #[serde(default)]
    pub active_quest_steps: HashMap<String, u32>,
    /// Optional detailed active quest step task/goal progress (`QuestId -> ActiveQuestStepProgress`).
    /// When absent for a quest/step, `QuestStepActive` / `QuestTaskGoalActive` fall back to
    /// `active_quest_steps` step-index matching so synthetic/legacy profiles remain compatible.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub active_quest_step_progress: HashMap<String, ActiveQuestStepProgress>,
    /// Skill entity ID -> set of unlocked Mastery Guild rank IDs.
    #[serde(default)]
    pub mastery_guild_ranks: HashMap<String, BTreeSet<String>>,
    /// Skill entity ID -> task ID -> saved progress & completion state (from `.sav` import).
    #[serde(default)]
    pub mastery_guild_task_progress: Shared<HashMap<String, BTreeMap<String, MasteryTaskProgress>>>,
    /// Unlocked Mastery Guild bonus IDs.
    #[serde(default)]
    pub mastery_guild_bonuses: BTreeSet<String>,
    /// Unlocked Pet IDs.
    #[serde(default)]
    pub owned_pets: BTreeSet<String>,
    /// Currently equipped combat items (item ID -> quantity; kept synced with Combat loadout).
    #[serde(default)]
    pub equipped_items: HashMap<String, u32>,
    /// Flat toolbelt items fallback (item ID -> quantity; used when no per-skill loadouts are set).
    #[serde(default)]
    pub equipped_toolbelt_items: HashMap<String, u32>,
    /// Discovered/owned item IDs (satisfies `BankItemFound >= 1` when no finer stat is set).
    #[serde(default)]
    pub discovered_items: Shared<BTreeSet<String>>,
    /// Generic statistic trackers keyed by `(statistic_id -> target_id -> value)`.
    #[serde(default)]
    pub item_statistics: Shared<HashMap<String, HashMap<String, f64>>>,
    #[serde(default)]
    pub enemy_statistics: Shared<HashMap<String, HashMap<String, f64>>>,
    #[serde(default)]
    pub dungeon_statistics: Shared<HashMap<String, HashMap<String, f64>>>,
    #[serde(default)]
    pub slayer_master_statistics: Shared<HashMap<String, HashMap<String, f64>>>,
    #[serde(default)]
    pub agility_course_statistics: Shared<HashMap<String, HashMap<String, f64>>>,
    #[serde(default)]
    pub astrology_event_statistics: Shared<HashMap<String, HashMap<String, f64>>>,
    #[serde(default)]
    pub hunting_animal_statistics: Shared<HashMap<String, HashMap<String, f64>>>,
    #[serde(default)]
    pub hunting_species_statistics: Shared<HashMap<String, HashMap<String, f64>>>,
    #[serde(default)]
    pub farming_recipe_statistics: Shared<HashMap<String, HashMap<String, f64>>>,
    #[serde(default)]
    pub currency_statistics: Shared<HashMap<String, HashMap<String, f64>>>,
    #[serde(default)]
    pub ranching_animal_statistics: Shared<HashMap<String, HashMap<String, f64>>>,
    /// Scalar simple statistics keyed by statistic ID (e.g. `ValueStatistic` counters).
    #[serde(default)]
    pub simple_statistics: HashMap<String, f64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub woodcutting_overgrowth: OvergrowthStacks,
    /// Per-animal Hunting Journal state.
    #[serde(default)]
    pub hunting_journal: HashMap<String, HuntingAnimalProgress>,
    /// Currently selected Hunting animal ID (imported from `.sav`, if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunting_selected_animal: Option<String>,
    /// Saved per-animal Hunting configurations (`AnimalId -> HuntingAnimalConfig`), including
    /// non-selected animals imported from `.sav`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub hunting_animal_configs: BTreeMap<String, HuntingAnimalConfig>,
    /// Count of unique rare Hunting species discovered (`HuntingJournalComponent`).
    #[serde(default)]
    pub hunting_unique_rare_species_found: u32,
    /// Count of unique Hunting collectables found (`HuntingJournalComponent`).
    #[serde(default)]
    pub hunting_unique_collectables_found: u32,
    /// Per-technique Agility Technique state.
    #[serde(default)]
    pub agility_techniques: HashMap<String, AgilityTechniqueProgress>,
    /// Agility obstacle IDs with created shortcuts.
    #[serde(default)]
    pub agility_shortcuts: BTreeSet<String>,
    /// Optional active Agility course & path IDs (imported from `.sav` or configured).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_agility_course: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_agility_path: Option<String>,
    /// Per-constellation Astrology state.
    #[serde(default)]
    pub astrology_constellations: HashMap<String, AstrologyConstellationState>,
    /// Optional active/pending Astrology bonus event (`ActiveBonusesEvent`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_astrology_bonus_event: Option<ActiveAstrologyBonusEvent>,
    /// Optional active/pending Rare skill Aurora bonus events keyed by skill entity ID
    /// (e.g. `"MelvorBase:Combat"` -> `MelvorBase:CombatAurora`, `"MelvorBase:Mining"` -> `MelvorBase:MiningAurora`).
    #[serde(default)]
    pub active_rare_bonus_events: BTreeMap<String, ActiveRareBonusEvent>,
    /// Elapsed 60 Hz ticks in each skill's 60-second RareEvents timer.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub rare_bonus_timer_ticks: BTreeMap<String, u32>,
    /// Unlocked Farming plot IDs (mirrored with `farming.unlocked_plots`).
    #[serde(default)]
    pub unlocked_farming_plots: BTreeSet<String>,
    /// Unlocked Ranching land IDs (mirrored with `ranching.unlocked_lands`).
    #[serde(default)]
    pub unlocked_ranching_lands: BTreeSet<String>,
    /// Ranching land ID -> constructed enclosure ID (mirrored with `ranching.enclosures`).
    #[serde(default)]
    pub unlocked_ranching_enclosures: HashMap<String, String>,
    /// Unlocked Thieving distraction IDs.
    #[serde(default)]
    pub thieving_distractions: BTreeSet<String>,
    /// Unlocked Thieving heist bonus IDs.
    #[serde(default)]
    pub thieving_heist_bonuses: BTreeSet<String>,
    /// Optional user-pinned preferred source key per item ID.
    #[serde(default)]
    pub preferred_sources: HashMap<String, String>,
    /// Global Keep List: item IDs the player prefers to keep rather than sell (excluded from GP/hr
    /// in Money Making Guide and used as the default Keep state in Calculator).
    #[serde(default)]
    pub keep_items: BTreeSet<String>,
    /// Bank sale locks, including empty placeholders that can receive new stock.
    #[serde(default)]
    pub locked_bank_items: BTreeSet<String>,
    /// Whether this profile is restricted to demo mode (`DemoLocked` requirements).
    #[serde(default)]
    pub is_demo: bool,

    // ==================== Task 3 Extended Profile Subsystems ====================
    /// Owned gear, exact bank/consumable quantities, and currency balances.
    #[serde(default)]
    pub owned_pool: OwnedPool,
    /// Per-skill configured loadouts keyed by skill entity ID (e.g. `"MelvorBase:Woodcutting"`, `"MelvorBase:Combat"`).
    #[serde(default)]
    pub skill_loadouts: BTreeMap<String, SkillLoadout>,
    /// Slayer Master block/skip/extend rules and per-enemy loadout overrides.
    #[serde(default)]
    pub slayer_preferences: SlayerPreferences,
    /// Slayer Master IDs whose saved active Slayer task has already been extended
    /// (`ActiveSlayerMaster.IsExtended`).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub slayer_current_task_extended: BTreeSet<String>,
    /// Farming plots, planted global-buff assignments, automation flags, and check-in lag.
    #[serde(default)]
    pub farming: FarmingProfileState,
    /// Ranching lands, enclosures, upgrades, active variants, and check-in lag.
    #[serde(default)]
    pub ranching: RanchingProfileState,
    /// Player AFK check-in schedule (`Continuous`, `SingleWindow`, or `Repeating(vec![...])`).
    #[serde(default)]
    pub afk_schedule: AfkSchedule,
    /// Optional offline progress cap in hours enforced across AFK blocks (e.g. `Some(24.0)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offline_cap_hours: Option<f64>,
    /// Environment Time-of-Day & Weather simulation mode.
    #[serde(default)]
    pub time_weather: TimeWeatherConfig,
}

impl Default for PlayerProfile {
    fn default() -> Self {
        Self {
            current_hp: None,
            bank_placeholders: Default::default(),
            hunting_survey_blocked: false,
            hunting_auto_swap: false,
            schema_version: PROFILE_SCHEMA_VERSION,
            id: String::new(),
            name: String::new(),
            gamemode: String::new(),
            updated_at_epoch_ms: 0,
            source_save_path: None,
            source_save_version: None,
            skills: HashMap::new(),
            shop_purchases: HashMap::new(),
            completed_quests: BTreeSet::new(),
            claimable_quests: BTreeSet::new(),
            active_quest_steps: HashMap::new(),
            active_quest_step_progress: HashMap::new(),
            mastery_guild_ranks: HashMap::new(),
            mastery_guild_task_progress: Shared::default(),
            mastery_guild_bonuses: BTreeSet::new(),
            owned_pets: BTreeSet::new(),
            equipped_items: HashMap::new(),
            equipped_toolbelt_items: HashMap::new(),
            discovered_items: Shared::default(),
            item_statistics: Shared::default(),
            enemy_statistics: Shared::default(),
            dungeon_statistics: Shared::default(),
            slayer_master_statistics: Shared::default(),
            agility_course_statistics: Shared::default(),
            astrology_event_statistics: Shared::default(),
            hunting_animal_statistics: Shared::default(),
            hunting_species_statistics: Shared::default(),
            farming_recipe_statistics: Shared::default(),
            currency_statistics: Shared::default(),
            ranching_animal_statistics: Shared::default(),
            simple_statistics: HashMap::new(),
            woodcutting_overgrowth: BTreeMap::new(),
            hunting_journal: HashMap::new(),
            hunting_selected_animal: None,
            hunting_animal_configs: BTreeMap::new(),
            hunting_unique_rare_species_found: 0,
            hunting_unique_collectables_found: 0,
            agility_techniques: HashMap::new(),
            agility_shortcuts: BTreeSet::new(),
            active_agility_course: None,
            active_agility_path: None,
            astrology_constellations: HashMap::new(),
            active_astrology_bonus_event: None,
            active_rare_bonus_events: BTreeMap::new(),
            rare_bonus_timer_ticks: BTreeMap::new(),
            unlocked_farming_plots: BTreeSet::new(),
            unlocked_ranching_lands: BTreeSet::new(),
            unlocked_ranching_enclosures: HashMap::new(),
            thieving_distractions: BTreeSet::new(),
            thieving_heist_bonuses: BTreeSet::new(),
            preferred_sources: HashMap::new(),
            keep_items: BTreeSet::new(),
            locked_bank_items: BTreeSet::new(),
            is_demo: false,
            owned_pool: OwnedPool::default(),
            skill_loadouts: BTreeMap::new(),
            slayer_preferences: SlayerPreferences::default(),
            slayer_current_task_extended: BTreeSet::new(),
            farming: FarmingProfileState::default(),
            ranching: RanchingProfileState::default(),
            afk_schedule: AfkSchedule::default(),
            offline_cap_hours: None,
            time_weather: TimeWeatherConfig::default(),
        }
    }
}

impl PlayerProfile {
    pub fn starting_hp(&self, max_hp: f64) -> f64 {
        self.current_hp
            .filter(|hp| hp.is_finite())
            .unwrap_or(max_hp)
            .clamp(0., max_hp.max(0.))
    }

    /// Returns the player's level for `skill_id`, defaulting to `1` for uninitialized skills.
    pub fn skill_level(&self, skill_id: &str) -> u32 {
        self.skills.get(skill_id).map_or(1, |s| s.level)
    }

    /// Returns the sum of all recorded skill levels.
    pub fn total_level(&self) -> u32 {
        self.skills.values().map(|s| s.level).sum()
    }

    pub fn set_skill_level(&mut self, skill_id: impl Into<String>, level: u32) {
        let entry = self.skills.entry(skill_id.into()).or_default();
        entry.level = level;
    }

    pub fn set_skill_progress(&mut self, skill_id: impl Into<String>, level: u32, xp: f64) {
        self.skills
            .insert(skill_id.into(), SkillProgress { level, xp });
    }

    pub fn shop_purchase_count(&self, purchase_id: &str) -> u32 {
        self.shop_purchases.get(purchase_id).copied().unwrap_or(0)
    }

    pub fn set_shop_purchase(&mut self, purchase_id: impl Into<String>, count: u32) {
        self.shop_purchases.insert(purchase_id.into(), count);
    }

    pub fn has_completed_quest(&self, quest_id: &str) -> bool {
        self.completed_quests.contains(quest_id)
    }

    pub fn complete_quest(&mut self, quest_id: impl Into<String>) {
        let quest_id = quest_id.into();
        self.claimable_quests.remove(&quest_id);
        self.active_quest_steps.remove(&quest_id);
        self.active_quest_step_progress.remove(&quest_id);
        self.completed_quests.insert(quest_id);
    }

    pub fn is_slayer_current_task_extended(&self, master_id: &str) -> bool {
        self.slayer_current_task_extended.contains(master_id)
    }

    pub fn has_mastery_guild_rank(&self, skill_id: &str, rank_id: &str) -> bool {
        self.mastery_guild_ranks
            .get(skill_id)
            .is_some_and(|ranks| ranks.contains(rank_id))
    }

    pub fn unlock_mastery_guild_rank(
        &mut self,
        skill_id: impl Into<String>,
        rank_id: impl Into<String>,
    ) {
        self.mastery_guild_ranks
            .entry(skill_id.into())
            .or_default()
            .insert(rank_id.into());
    }

    pub fn has_astrology_major_node(&self, major_node_id: &str) -> bool {
        self.astrology_constellations
            .values()
            .any(|state| state.unlocked_major_nodes.contains(major_node_id))
    }

    pub fn unlock_astrology_major_node(
        &mut self,
        constellation_id: impl Into<String>,
        major_node_id: impl Into<String>,
    ) {
        self.astrology_constellations
            .entry(constellation_id.into())
            .or_default()
            .unlocked_major_nodes
            .insert(major_node_id.into());
    }

    pub fn agility_technique_level(&self, technique_id: &str) -> u32 {
        self.agility_techniques
            .get(technique_id)
            .map_or(1, |t| t.level)
    }

    pub fn set_agility_technique_level(&mut self, technique_id: impl Into<String>, level: u32) {
        let entry = self
            .agility_techniques
            .entry(technique_id.into())
            .or_default();
        entry.level = level;
    }

    /// Returns the configured [`SkillLoadout`] for `skill_id`, or an empty default loadout.
    pub fn loadout_for_skill(&self, skill_id: &str) -> SkillLoadout {
        self.skill_loadouts
            .get(skill_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Returns the per-enemy Combat loadout override if set, falling back to `MelvorBase:Combat`.
    pub fn loadout_for_enemy(&self, enemy_id: &str) -> SkillLoadout {
        self.slayer_preferences
            .enemy_loadouts
            .get(enemy_id)
            .cloned()
            .unwrap_or_else(|| self.loadout_for_skill("MelvorBase:Combat"))
    }

    /// Returns the equipped quantity of `item_id` in combat equipment slots.
    ///
    /// When `skill_loadouts` contains `"MelvorBase:Combat"`, evaluates strictly from that
    /// loadout (preventing stale `equipped_items` entries from satisfying requirements after
    /// unequipping or swapping gear). Non-stackable equipment reports exact equipped slot count
    /// without inflating from bank stock; stackable ammo honors `quantity_override` explicitly
    /// (with saturating `u64 -> u32` conversion). Falls back to legacy `equipped_items` only
    /// when no Combat loadout exists.
    pub fn equipped_item_quantity(&self, item_id: &str) -> u32 {
        let Some(loadout) = self.skill_loadouts.get("MelvorBase:Combat") else {
            return self.equipped_items.get(item_id).copied().unwrap_or(0);
        };

        let slots_equipped = loadout
            .equipment
            .values()
            .filter(|id| id.as_str() == item_id)
            .count() as u32;

        let has_conflicting_ammo_slot = loadout
            .equipment
            .iter()
            .any(|(slot_id, eq_id)| is_ammo_slot_key(slot_id) && eq_id != item_id);

        let matching_consumable = loadout
            .ammo
            .as_ref()
            .filter(|c| c.item_id == item_id && !has_conflicting_ammo_slot)
            .or_else(|| {
                loadout
                    .extra_consumables
                    .iter()
                    .find(|(slot_id, c)| {
                        c.item_id == item_id
                            && is_equipment_extra_consumable_slot(loadout, slot_id)
                            && loadout
                                .equipment
                                .get(slot_id.as_str())
                                .is_none_or(|eq| eq == item_id)
                    })
                    .map(|(_, c)| c)
            });

        if let Some(cfg) = matching_consumable {
            if !cfg.enabled {
                return 0;
            }
            if let Some(override_qty) = cfg.quantity_override {
                return u32::try_from(override_qty).unwrap_or(u32::MAX);
            }
            let pool_qty =
                u32::try_from(self.owned_pool.consumable_quantity(item_id)).unwrap_or(u32::MAX);
            return if pool_qty > 0 {
                pool_qty
            } else if cfg.depletion_mode == DepletionMode::Deplete {
                0
            } else {
                slots_equipped.max(1)
            };
        }

        slots_equipped
    }

    /// Returns the equipped quantity of `item_id` on `skill_id`'s toolbelt.
    ///
    /// When per-skill toolbelt loadouts exist in `skill_loadouts` (or a loadout entry exists for
    /// `skill_id`), evaluates strictly within `skill_loadouts[skill_id]` without falling back to
    /// flat `equipped_toolbelt_items` or inflating non-stackable tools with bank stock. Stackable
    /// potion / `extra_consumables` slots honor `quantity_override` explicitly (with saturating
    /// `u64 -> u32` conversion). Falls back to `equipped_toolbelt_items` only when no per-skill
    /// toolbelt loadouts exist.
    /// Returns whether any per-skill loadout configures a toolbelt item, potion, or
    /// toolbelt-classified extra consumable (which disables flat `equipped_toolbelt_items`
    /// fallback in [`Self::toolbelt_equipped_quantity`]).
    pub fn has_any_skill_toolbelts(&self) -> bool {
        self.skill_loadouts.values().any(|l| {
            !l.toolbelt.is_empty()
                || l.potion.is_some()
                || l.extra_consumables
                    .keys()
                    .any(|slot_id| is_toolbelt_extra_consumable_slot(l, slot_id))
        })
    }

    pub fn toolbelt_equipped_quantity(&self, skill_id: &str, item_id: &str) -> u32 {
        let has_skill_toolbelts = self.has_any_skill_toolbelts();

        if !has_skill_toolbelts && !self.skill_loadouts.contains_key(skill_id) {
            return self
                .equipped_toolbelt_items
                .get(item_id)
                .copied()
                .unwrap_or(0);
        }

        let Some(loadout) = self.skill_loadouts.get(skill_id) else {
            return 0;
        };
        self.toolbelt_quantity_for_loadout(loadout, item_id)
    }

    /// Equipped quantity if this proposed loadout replaces the active one.
    /// An explicit kit never inherits tools from the legacy flat inventory.
    pub fn toolbelt_quantity_for_loadout(&self, loadout: &SkillLoadout, item_id: &str) -> u32 {
        let slots_equipped = loadout
            .toolbelt
            .values()
            .filter(|id| id.as_str() == item_id)
            .count() as u32;

        let has_conflicting_potion_slot = loadout
            .toolbelt
            .iter()
            .any(|(slot_id, eq_id)| is_potion_slot_key(slot_id) && eq_id != item_id);

        let matching_consumable = loadout
            .potion
            .as_ref()
            .filter(|p| p.item_id == item_id && !has_conflicting_potion_slot)
            .or_else(|| {
                loadout
                    .extra_consumables
                    .iter()
                    .find(|(slot_id, c)| {
                        c.item_id == item_id
                            && is_toolbelt_extra_consumable_slot(loadout, slot_id)
                            && loadout
                                .toolbelt
                                .get(slot_id.as_str())
                                .is_none_or(|eq| eq == item_id)
                    })
                    .map(|(_, c)| c)
            });

        if let Some(cfg) = matching_consumable {
            if !cfg.enabled {
                return 0;
            }
            if let Some(override_qty) = cfg.quantity_override {
                return u32::try_from(override_qty).unwrap_or(u32::MAX);
            }
            let pool_qty =
                u32::try_from(self.owned_pool.consumable_quantity(item_id)).unwrap_or(u32::MAX);
            return if pool_qty > 0 {
                pool_qty
            } else if cfg.depletion_mode == DepletionMode::Deplete {
                0
            } else {
                slots_equipped.max(1)
            };
        }

        slots_equipped
    }

    pub fn is_farming_plot_unlocked(&self, plot_id: &str) -> bool {
        self.farming.unlocked_plots.contains(plot_id)
            || self.unlocked_farming_plots.contains(plot_id)
    }

    pub fn is_ranching_land_unlocked(&self, land_id: &str) -> bool {
        self.ranching.unlocked_lands.contains(land_id)
            || self.unlocked_ranching_lands.contains(land_id)
    }

    /// Synchronizes mirrored unlock fields (`unlocked_farming_plots`, `unlocked_ranching_lands`,
    /// `unlocked_ranching_enclosures`) with canonical `farming` and `ranching` states.
    ///
    /// Legacy mirrors are imported into canonical containers ONLY when the canonical container is
    /// empty, then canonical state is mirrored back out so deletions from canonical never
    /// resurrect stale legacy entries.
    pub fn sync_unlock_mirrors(&mut self) {
        if self.farming.unlocked_plots.is_empty() && !self.unlocked_farming_plots.is_empty() {
            self.farming.unlocked_plots = self.unlocked_farming_plots.clone();
        }
        self.unlocked_farming_plots = self.farming.unlocked_plots.clone();

        if self.ranching.unlocked_lands.is_empty() && !self.unlocked_ranching_lands.is_empty() {
            self.ranching.unlocked_lands = self.unlocked_ranching_lands.clone();
        }
        self.unlocked_ranching_lands = self.ranching.unlocked_lands.clone();

        if self.ranching.enclosures.is_empty() && !self.unlocked_ranching_enclosures.is_empty() {
            for (land_id, enc_id) in &self.unlocked_ranching_enclosures {
                self.ranching.enclosures.insert(
                    land_id.clone(),
                    RanchingEnclosureAssignment {
                        enclosure_id: enc_id.clone(),
                        ..RanchingEnclosureAssignment::default()
                    },
                );
            }
        }
        self.unlocked_ranching_enclosures = self
            .ranching
            .enclosures
            .iter()
            .map(|(land_id, enc)| (land_id.clone(), enc.enclosure_id.clone()))
            .collect();
    }

    pub fn summary(&self) -> ProfileSummary {
        ProfileSummary {
            id: self.id.clone(),
            name: self.name.clone(),
            schema_version: self.schema_version,
            total_level: self.total_level(),
            is_demo: self.is_demo,
            updated_at_epoch_ms: self.updated_at_epoch_ms,
        }
    }

    pub fn item_statistic(&self, stat_id: &str, item_id: &str) -> f64 {
        let recorded = self
            .item_statistics
            .get(stat_id)
            .and_then(|m| m.get(item_id))
            .copied()
            .unwrap_or(0.0);
        if recorded > 0.0 {
            recorded
        } else if stat_id == "MelvorBase:BankItemFound" && self.discovered_items.contains(item_id) {
            1.0
        } else {
            0.0
        }
    }

    pub fn set_item_statistic(
        &mut self,
        stat_id: impl Into<String>,
        item_id: impl Into<String>,
        value: f64,
    ) {
        self.item_statistics
            .entry(stat_id.into())
            .or_default()
            .insert(item_id.into(), value);
    }

    pub fn enemy_statistic(&self, stat_id: &str, enemy_id: &str) -> f64 {
        self.enemy_statistics
            .get(stat_id)
            .and_then(|m| m.get(enemy_id))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn dungeon_statistic(&self, stat_id: &str, dungeon_id: &str) -> f64 {
        self.dungeon_statistics
            .get(stat_id)
            .and_then(|m| m.get(dungeon_id))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn slayer_master_statistic(&self, stat_id: &str, master_id: &str) -> f64 {
        self.slayer_master_statistics
            .get(stat_id)
            .and_then(|m| m.get(master_id))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn agility_course_statistic(&self, stat_id: &str, course_id: &str) -> f64 {
        self.agility_course_statistics
            .get(stat_id)
            .and_then(|m| m.get(course_id))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn astrology_event_statistic(&self, stat_id: &str, event_id: &str) -> f64 {
        self.astrology_event_statistics
            .get(stat_id)
            .and_then(|m| m.get(event_id))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn hunting_animal_statistic(&self, stat_id: &str, animal_id: &str) -> f64 {
        self.hunting_animal_statistics
            .get(stat_id)
            .and_then(|m| m.get(animal_id))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn hunting_species_statistic(&self, stat_id: &str, species_id: &str) -> f64 {
        self.hunting_species_statistics
            .get(stat_id)
            .and_then(|m| m.get(species_id))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn farming_recipe_statistic(&self, stat_id: &str, recipe_id: &str) -> f64 {
        self.farming_recipe_statistics
            .get(stat_id)
            .and_then(|m| m.get(recipe_id))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn currency_statistic(&self, stat_id: &str, currency_id: &str) -> f64 {
        self.currency_statistics
            .get(stat_id)
            .and_then(|m| m.get(resolve_currency_key(|k| m.contains_key(k), currency_id)))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn ranching_animal_statistic(&self, stat_id: &str, animal_id: &str) -> f64 {
        self.ranching_animal_statistics
            .get(stat_id)
            .and_then(|m| m.get(animal_id))
            .copied()
            .unwrap_or(0.0)
    }

    pub fn simple_statistic(&self, stat_id: &str) -> Option<f64> {
        self.simple_statistics.get(stat_id).copied()
    }
}

// ==================== Atomic Cross-Platform JSON Persistence ====================

/// Returns the default platform profile directory (`<data_dir>/melvor-idle-2-calc/profiles`).
pub fn default_profiles_dir() -> Result<PathBuf, ProfileError> {
    let base = dirs::data_dir().ok_or(ProfileError::NoDataDir)?;
    Ok(base.join("melvor-idle-2-calc").join("profiles"))
}

pub fn is_windows_reserved_device_name(stem: &str) -> bool {
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Validates that a profile ID is a safe cross-platform single-segment filename stem
/// (no path traversal and no Windows reserved device names).
pub fn validate_profile_id(profile_id: &str) -> Result<(), ProfileError> {
    if profile_id.is_empty() || profile_id.len() > 128 {
        return Err(ProfileError::InvalidProfileId(profile_id.to_string()));
    }
    let mut chars = profile_id.chars();
    let Some(first) = chars.next() else {
        return Err(ProfileError::InvalidProfileId(profile_id.to_string()));
    };
    if !(first.is_ascii_alphanumeric() || first == '_') {
        return Err(ProfileError::InvalidProfileId(profile_id.to_string()));
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(ProfileError::InvalidProfileId(profile_id.to_string()));
    }
    if is_windows_reserved_device_name(profile_id) {
        return Err(ProfileError::InvalidProfileId(profile_id.to_string()));
    }
    Ok(())
}

fn profile_path(dir: &Path, profile_id: &str) -> Result<PathBuf, ProfileError> {
    validate_profile_id(profile_id)?;
    Ok(dir.join(format!("{profile_id}.json")))
}

fn read_regular_profile_file(path: &Path) -> Result<Vec<u8>, std::io::Error> {
    let sym_meta = fs::symlink_metadata(path)?;
    if !sym_meta.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "profile path is not a regular file",
        ));
    }
    if sym_meta.len() > MAX_PROFILE_JSON_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("profile file exceeds safety limit of {MAX_PROFILE_JSON_BYTES} bytes"),
        ));
    }
    let file = File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "profile path is not a regular file",
        ));
    }
    if meta.len() > MAX_PROFILE_JSON_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("profile file exceeds safety limit of {MAX_PROFILE_JSON_BYTES} bytes"),
        ));
    }
    let mut bytes = Vec::new();
    file.take(MAX_PROFILE_JSON_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if (bytes.len() as u64) > MAX_PROFILE_JSON_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("profile file exceeds safety limit of {MAX_PROFILE_JSON_BYTES} bytes"),
        ));
    }
    Ok(bytes)
}

/// Lists all saved profiles in `dir`, sorted deterministically by display name then ID.
///
/// Returns an empty vector if `dir` does not exist yet.
pub fn list_profiles(dir: &Path) -> Result<Vec<ProfileSummary>, ProfileError> {
    if !dir.exists() {
        return Ok(Vec::new());
    }

    let mut summaries = Vec::new();
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else {
            continue;
        };
        let path = entry.path();
        if !fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file()) {
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !ext.eq_ignore_ascii_case("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if validate_profile_id(stem).is_err() {
            continue;
        }
        let Ok(bytes) = read_regular_profile_file(&path) else {
            continue;
        };
        let Ok(mut profile) = serde_json::from_slice::<PlayerProfile>(&bytes) else {
            continue;
        };
        profile.id = stem.to_string();
        summaries.push(profile.summary());
    }

    summaries.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(summaries)
}

/// Loads a saved [`PlayerProfile`] by ID from `dir`.
pub fn load_profile(dir: &Path, profile_id: &str) -> Result<PlayerProfile, ProfileError> {
    let path = profile_path(dir, profile_id)?;
    let bytes = match read_regular_profile_file(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(ProfileError::NotFound(profile_id.to_string()));
        }
        Err(e) => return Err(ProfileError::Io(e)),
    };
    let mut profile: PlayerProfile = serde_json::from_slice(&bytes)?;
    profile.id = profile_id.to_string();
    validate_profile_timings(&profile)?;
    Ok(profile)
}

fn validate_profile_timings(profile: &PlayerProfile) -> Result<(), ProfileError> {
    profile.afk_schedule.validate()?;
    if let Some(cap) = profile.offline_cap_hours
        && (!cap.is_finite() || cap <= 0.0)
    {
        return Err(ProfileError::InvalidSchedule(format!(
            "offline cap hours must be positive and finite, got {cap}"
        )));
    }
    let farming_lag = profile.farming.manual_checkin_lag_hours;
    if !farming_lag.is_finite() || farming_lag < 0.0 {
        return Err(ProfileError::InvalidSchedule(format!(
            "farming manual_checkin_lag_hours must be non-negative and finite, got {farming_lag}"
        )));
    }
    let ranching_lag = profile.ranching.manual_checkin_lag_hours;
    if !ranching_lag.is_finite() || ranching_lag < 0.0 {
        return Err(ProfileError::InvalidSchedule(format!(
            "ranching manual_checkin_lag_hours must be non-negative and finite, got {ranching_lag}"
        )));
    }
    Ok(())
}

fn write_profile_atomic_impl(
    dir: &Path,
    profile: &PlayerProfile,
    noclobber: bool,
) -> Result<PathBuf, ProfileError> {
    let target = profile_path(dir, &profile.id)?;
    validate_profile_timings(profile)?;
    fs::create_dir_all(dir)?;

    let payload = serde_json::to_vec_pretty(profile)?;
    let mut tmp = TempFileBuilder::new()
        .prefix(".mi2-profile-")
        .suffix(".tmp")
        .tempfile_in(dir)?;
    tmp.write_all(&payload)?;
    tmp.flush()?;
    tmp.as_file().sync_all()?;

    if noclobber {
        tmp.persist_noclobber(&target).map_err(|e| {
            if e.error.kind() == std::io::ErrorKind::AlreadyExists {
                ProfileError::AlreadyExists(profile.id.clone())
            } else {
                ProfileError::Io(e.error)
            }
        })?;
    } else {
        tmp.persist(&target)
            .map_err(|e| ProfileError::Io(e.error))?;
    }
    Ok(target)
}

/// Atomically writes `profile` as pretty-printed JSON into `dir/<profile.id>.json`
/// using a same-directory temporary file, `sync_all`, and atomic rename/replace.
pub fn save_profile_atomic(dir: &Path, profile: &PlayerProfile) -> Result<PathBuf, ProfileError> {
    write_profile_atomic_impl(dir, profile, false)
}

/// Clones an existing profile `source_id` into a new profile `new_id` with `new_name`
/// and saves it atomically in `dir` without clobbering an existing target.
pub fn clone_profile(
    dir: &Path,
    source_id: &str,
    new_id: &str,
    new_name: impl Into<String>,
) -> Result<PlayerProfile, ProfileError> {
    validate_profile_id(source_id)?;
    validate_profile_id(new_id)?;

    let mut cloned = load_profile(dir, source_id)?;
    cloned.id = new_id.to_string();
    cloned.name = new_name.into();
    cloned.source_save_path = None;
    cloned.source_save_version = None;
    cloned.updated_at_epoch_ms = now_epoch_ms();
    write_profile_atomic_impl(dir, &cloned, true)?;
    Ok(cloned)
}

fn is_known_equipment_slot_key(slot_id: &str) -> bool {
    let local = slot_id.rsplit_once(':').map_or(slot_id, |(_, l)| l);
    matches!(
        local,
        "Head"
            | "Helmet"
            | "HelmetSlot"
            | "Torso"
            | "Body"
            | "Platebody"
            | "Legs"
            | "Platelegs"
            | "Feet"
            | "Boots"
            | "Hands"
            | "Gloves"
            | "Back"
            | "Cape"
            | "Neck"
            | "Amulet"
            | "Ring"
            | "Ring1"
            | "Ring2"
            | "RingSlot1"
            | "RingSlot2"
            | "Weapon"
            | "WeaponSlot"
            | "Offhand"
            | "OffhandSlot"
            | "Shield"
            | "Ammo"
            | "AmmoSlot"
            | "Quiver"
    )
}

fn is_ammo_slot_key(slot_id: &str) -> bool {
    let local = slot_id.rsplit_once(':').map_or(slot_id, |(_, l)| l);
    matches!(local, "Ammo" | "AmmoSlot" | "Quiver")
}

fn is_potion_slot_key(slot_id: &str) -> bool {
    let local = slot_id.rsplit_once(':').map_or(slot_id, |(_, l)| l);
    local.contains("Potion") || local.contains("potion")
}

fn is_known_toolbelt_slot_key(slot_id: &str) -> bool {
    let local = slot_id.rsplit_once(':').map_or(slot_id, |(_, l)| l);
    local.contains("Utility")
        || local.contains("utility")
        || is_potion_slot_key(slot_id)
        || local.contains("Toolbelt")
}

fn is_equipment_extra_consumable_slot(loadout: &SkillLoadout, slot_id: &str) -> bool {
    if loadout.toolbelt.contains_key(slot_id) {
        return false;
    }
    if loadout.equipment.contains_key(slot_id) {
        return true;
    }
    if is_known_toolbelt_slot_key(slot_id) {
        return false;
    }
    is_known_equipment_slot_key(slot_id)
}

fn is_toolbelt_extra_consumable_slot(loadout: &SkillLoadout, slot_id: &str) -> bool {
    if loadout.equipment.contains_key(slot_id) {
        return false;
    }
    if loadout.toolbelt.contains_key(slot_id) {
        return true;
    }
    !is_known_equipment_slot_key(slot_id)
}

/// Deletes a saved profile JSON file from `dir`.
pub fn delete_profile(dir: &Path, profile_id: &str) -> Result<(), ProfileError> {
    let path = profile_path(dir, profile_id)?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(ProfileError::NotFound(profile_id.to_string()))
        }
        Err(e) => Err(ProfileError::Io(e)),
    }
}
