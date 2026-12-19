pub mod agility;
pub mod artisan;
pub mod astrology;
pub mod gathering;
pub mod hunting;
pub mod thieving;

use std::collections::BTreeMap;

use mi2_data::profile::{
    ActiveAstrologyBonusEvent, ActiveRareBonusEvent, DepletionMode, PlayerProfile, SkillLoadout,
    TimeWeatherConfig,
};
use mi2_data::{CostBundle, GameCatalog, TypedData};
use rand_core::Rng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde::{Deserialize, Serialize};

use crate::stats::{
    AggregatedStats, AutoEatState, ModifierContext, RARE_EVENT_TIMER_TICKS, TICKS_PER_SECOND,
    aggregate_stats, ticks_to_ms,
};

const DEFAULT_MAX_DURATION_HOURS: f64 = 10_000.0;
const DEFAULT_SKILL_LEVEL_CAP: u32 = 99;
pub const HUNTING_JOURNAL_LEVEL_CAP: u32 = 25;

fn default_max_duration_hours() -> f64 {
    DEFAULT_MAX_DURATION_HOURS
}

fn default_skill_level_cap() -> u32 {
    DEFAULT_SKILL_LEVEL_CAP
}

fn default_true() -> bool {
    true
}

// ==================== Public API Types ====================

/// Identifies the active target across all 15 active non-combat skills.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SkillActionTarget {
    Woodcutting {
        recipe_id: String,
    },
    Mining {
        recipe_id: String,
    },
    Fishing {
        recipe_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        priority_product_id: Option<String>,
    },
    /// Multi-step Artisan skills: Smithing, Fletching, Crafting, Runecrafting, Beastcrafting.
    Artisan {
        skill_id: String,
        recipe_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alternative_reward_mode_id: Option<String>,
    },
    Cooking {
        recipe_id: String,
    },
    Herblore {
        recipe_id: String,
    },
    Firemaking {
        recipe_id: String,
    },
    Hunting {
        animal_id: String,
    },
    Agility {
        course_id: String,
        path_id: String,
    },
    Thieving {
        recipe_id: String,
    },
    Astrology {
        constellation_id: String,
    },
}

impl SkillActionTarget {
    /// Canonical skill entity ID for this target (e.g., `"MelvorBase:Woodcutting"`).
    pub fn skill_id(&self) -> &str {
        match self {
            Self::Woodcutting { .. } => "MelvorBase:Woodcutting",
            Self::Mining { .. } => "MelvorBase:Mining",
            Self::Fishing { .. } => "MelvorBase:Fishing",
            Self::Artisan { skill_id, .. } => skill_id.as_str(),
            Self::Cooking { .. } => "MelvorBase:Cooking",
            Self::Herblore { .. } => "MelvorBase:Herblore",
            Self::Firemaking { .. } => "MelvorBase:Firemaking",
            Self::Hunting { .. } => "MelvorBase:Hunting",
            Self::Agility { .. } => "MelvorBase:Agility",
            Self::Thieving { .. } => "MelvorBase:Thieving",
            Self::Astrology { .. } => "MelvorBase:Astrology",
        }
    }

    /// Primary recipe/animal/course/constellation ID targeted by this action.
    pub fn target_id(&self) -> &str {
        match self {
            Self::Woodcutting { recipe_id }
            | Self::Mining { recipe_id }
            | Self::Fishing { recipe_id, .. }
            | Self::Artisan { recipe_id, .. }
            | Self::Cooking { recipe_id }
            | Self::Herblore { recipe_id }
            | Self::Firemaking { recipe_id }
            | Self::Thieving { recipe_id } => recipe_id.as_str(),
            Self::Hunting { animal_id } => animal_id.as_str(),
            Self::Agility { course_id, .. } => course_id.as_str(),
            Self::Astrology { constellation_id } => constellation_id.as_str(),
        }
    }
}

/// Controls whether mid-run XP/proficiency gains dynamically update stats & unlock bonuses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProgressionMode {
    /// Updates Skill XP, Hunting Journal XP, Agility Technique XP, and Astrology Knowledge inline
    /// and recomputes modifiers strictly at threshold crossings (never swapping gear, recipe, or
    /// manual unlocks).
    #[default]
    Dynamic,
    /// Keeps starting skill/journal/technique levels and modifiers frozen at the initial snapshot
    /// for the entire trial (still tracks earned XP/knowledge for reporting).
    FrozenSnapshot,
}

/// Termination criterion for a single skill simulation trial.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum StopCondition {
    /// Stop once simulated elapsed time reaches `hours`.
    DurationHours(f64),
    /// Stop once `actions` primary skill completions have occurred.
    Actions(u64),
    /// Stop once total produced quantity (`items_produced + byproducts_produced`) of `item_id`
    /// reaches `quantity`.
    TargetItemQty { item_id: String, quantity: u64 },
    /// Stop once cumulative XP in `skill_id` (or target skill if `None`) reaches `target_xp`.
    TargetSkillXp {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        skill_id: Option<String>,
        target_xp: f64,
    },
    /// Stop once level in `skill_id` (or target skill if `None`) reaches `target_level`.
    TargetLevel {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        skill_id: Option<String>,
        target_level: u32,
    },
    /// Run until required inputs/consumables (crafting ingredients, course entry cost, traps) are
    /// depleted, bounded by `max_duration_hours`.
    UntilRequiredDepleted,
}

/// Configuration for [`simulate_skill_trial`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillSimConfig {
    pub stop_condition: StopCondition,
    #[serde(default)]
    pub progression_mode: ProgressionMode,
    /// Safety cap on simulated hours (default `10_000.0`).
    #[serde(default = "default_max_duration_hours")]
    pub max_duration_hours: f64,
    /// Enforce bank ingredient & currency stock for crafting/entry costs (automatically enforced
    /// when `stop_condition == StopCondition::UntilRequiredDepleted`).
    #[serde(default)]
    pub enforce_ingredient_stock: bool,
    /// Stop immediately on player death (matches live Melvor Idle 2 `QueueStop = true`).
    #[serde(default = "default_true")]
    pub stop_on_death: bool,
    /// Optional Time-of-Day & Weather override (defaults to `profile.time_weather`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_weather: Option<TimeWeatherConfig>,
    /// Skill level cap for `StandardExperienceTable` (default `99`, supports up to `120+`).
    #[serde(default = "default_skill_level_cap")]
    pub skill_level_cap: u32,
    /// Bypass equipment/toolbelt/rare-species unlock checks during stat aggregation.
    #[serde(default)]
    pub ignore_unlock_requirements: bool,
}

impl Default for SkillSimConfig {
    fn default() -> Self {
        Self {
            stop_condition: StopCondition::DurationHours(1.0),
            progression_mode: ProgressionMode::Dynamic,
            max_duration_hours: DEFAULT_MAX_DURATION_HOURS,
            enforce_ingredient_stock: false,
            stop_on_death: true,
            time_weather: None,
            skill_level_cap: DEFAULT_SKILL_LEVEL_CAP,
            ignore_unlock_requirements: false,
        }
    }
}

/// Classification for a progression threshold crossed mid-run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MilestoneKind {
    SkillLevel,
    HuntingJournalLevel,
    HuntingJournalBonusUnlocked,
    AgilityTechniqueLevel,
    AgilityDifficultyMet,
    AstrologyMinorNodeThreshold,
    AstrologyMajorNodeThreshold,
}

/// Recorded dynamic progression milestone emitted during a [`ProgressionMode::Dynamic`] trial.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LevelMilestone {
    pub kind: MilestoneKind,
    pub target_id: String,
    pub label: String,
    pub old_value: u32,
    pub new_value: u32,
    pub elapsed_hours: f64,
    pub at_action: u64,
}

/// Recorded `AstrologyBonusesEvent` rolled during Astrology study.
/// Per DLL (`ActiveBonusesEvent`), rolled bonus events start inactive (`IsActivated = false`)
/// and are never silently auto-activated mid-run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RolledAstrologyBonusEvent {
    pub event_id: String,
    /// Modified charge count computed via `BonusesEventStats.Charges`.
    pub charges: i64,
    pub elapsed_hours: f64,
    pub at_action: u64,
}

/// Informational hint emitted when simulated output/action counts cross a Mastery Guild task target.
/// Never auto-claims tasks or mutates active modifiers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MasteryGuildTaskHint {
    pub task_id: String,
    pub skill_id: String,
    pub description: String,
    pub target_amount: u64,
    pub achieved_amount: u64,
}

/// Reason why a skill trial terminated.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum StopReason {
    #[default]
    DurationReached,
    ActionsReached,
    TargetItemReached,
    TargetXpReached,
    TargetLevelReached,
    IngredientsDepleted,
    RequiredConsumableDepleted,
    PlayerDied,
    MissingRequiredInput,
    InvalidTarget,
    MaxDurationSafetyCap,
}

/// Complete outcome of a single active non-combat skill simulation trial.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SkillTrialOutcome {
    pub skill_id: String,
    pub target_id: String,
    pub stop_reason: StopReason,
    pub elapsed_ticks: u64,
    pub elapsed_hours: f64,
    /// Primary skill completions (trees cut, rocks broken, fish/junk caught, crafts/bottles
    /// completed, logs burned, animals trapped, agility courses completed, thieving completions,
    /// astrology study ticks).
    pub actions_completed: u64,
    /// Total sub-actions / timer intervals executed (hits, steps, stages, obstacles, attempts).
    pub sub_actions_performed: u64,
    /// Primary items produced (disjoint from `byproducts_produced`).
    pub items_produced: BTreeMap<String, u64>,
    /// Secondary byproducts / side-drops / special drops / Firemaking Ash & Charcoal / Astrology items.
    pub byproducts_produced: BTreeMap<String, u64>,
    /// Recipe ingredients and Agility course entry items consumed.
    pub ingredients_consumed: BTreeMap<String, u64>,
    /// Consumables consumed by item ID (potions, bait, traps, food, toolbelt charges).
    pub consumables_consumed: BTreeMap<String, u64>,
    /// Direct currency spent (ingredient or entry currency costs).
    pub currency_spent: BTreeMap<String, u64>,
    /// Direct currency gained (Firemaking rewards, JunkToGP, Agility completion, Thieving, Sacrificial Anvil).
    pub currency_gained: BTreeMap<String, u64>,
    /// Total XP gained during the trial by skill ID.
    pub xp_gained: BTreeMap<String, f64>,
    /// Final skill levels at trial end.
    pub final_skill_levels: BTreeMap<String, u32>,
    /// Hunting Journal XP gained by animal ID.
    pub hunting_journal_xp_gained: BTreeMap<String, f64>,
    /// Final Hunting Journal levels by animal ID.
    pub final_hunting_journal_levels: BTreeMap<String, u32>,
    /// Agility Technique XP gained by technique ID.
    pub agility_technique_xp_gained: BTreeMap<String, f64>,
    /// Final Agility Technique levels by technique ID.
    pub final_agility_technique_levels: BTreeMap<String, u32>,
    /// Astrology Knowledge gained by constellation ID.
    pub astrology_knowledge_gained: BTreeMap<String, f64>,
    /// Final Astrology Knowledge by constellation ID.
    pub final_astrology_knowledge: BTreeMap<String, f64>,
    /// Final available minor node count by constellation ID.
    pub final_astrology_available_minor_nodes: BTreeMap<String, u32>,
    /// Astrology event trigger counts by event ID.
    pub astrology_events_triggered: BTreeMap<String, u64>,
    /// `AstrologyBonusesEvent`s rolled during study with computed `BonusesEventStats.Charges`
    /// (recorded as inactive outputs; never auto-activated mid-run).
    pub astrology_bonus_events_rolled: Vec<RolledAstrologyBonusEvent>,
    /// Remaining state of a pre-activated `ActiveAstrologyBonusEvent` at trial end (if still active).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_active_astrology_bonus_event: Option<ActiveAstrologyBonusEvent>,
    /// Remaining state of a pre-activated skill `ActiveRareBonusEvent` (Aurora) at trial end (if still active).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_active_rare_bonus_event: Option<ActiveRareBonusEvent>,
    /// Progression milestones crossed during `ProgressionMode::Dynamic`.
    pub milestones: Vec<LevelMilestone>,
    /// Informational Mastery Guild task hints crossed during the trial.
    pub mastery_guild_hints: Vec<MasteryGuildTaskHint>,
    /// Auto-Eat trigger count (Agility & Thieving damage).
    pub auto_eat_triggers: u64,
    /// Total food eaten by Auto-Eat (including preserved batches).
    pub food_eaten: u64,
    /// Total food removed from inventory by Auto-Eat (after preservation).
    pub food_consumed: u64,
    /// Player death count (lethal damage leaving HP == 0).
    pub deaths: u64,
    /// Total damage taken (post-avoidance, across Agility & Thieving).
    pub total_damage_taken: u64,
    /// Skill failure count (Cooking burns, Hunting escapes, Agility fails, Thieving fails).
    pub failures: u64,
    /// Preservation proc count (ingredients, traps, bait, entry costs, potions).
    pub preservation_procs: u64,
    /// Doubling proc count.
    pub doubling_procs: u64,
    /// Total Woodcutting damage dealt to trees during the trial.
    #[serde(default)]
    pub woodcutting_damage_dealt: u64,
    /// Total Woodcutting instant tree cuts triggered during the trial.
    #[serde(default)]
    pub woodcutting_instant_cuts: u64,
    /// Total Mining early rock breaks triggered during the trial.
    #[serde(default)]
    pub mining_early_breaks: u64,
    /// Total Artisan crafting steps skipped during the trial.
    #[serde(default)]
    pub artisan_steps_skipped: u64,
    /// Final `AggregatedStats` provenance snapshot at trial end.
    pub final_stats: AggregatedStats,
}

impl SkillTrialOutcome {
    /// Total produced quantity of `item_id` across both `items_produced` and `byproducts_produced`.
    pub fn total_produced(&self, item_id: &str) -> u64 {
        self.items_produced.get(item_id).copied().unwrap_or(0)
            + self.byproducts_produced.get(item_id).copied().unwrap_or(0)
    }
}

// ==================== Calibrated Experience Curves (docs/formula-spec.md §3) ====================

/// Computes exact standard skill XP threshold for `level` (`StandardExperienceTable.Default`).
pub fn standard_xp_for_level(level: u32) -> f64 {
    if level <= 1 {
        return 0.0;
    }
    let base = 2.0_f64.powf(1.0 / 7.0);
    let mut xp_sum = 0.0_f64;
    let mut threshold = 0.0_f64;
    for i in 1..level {
        xp_sum += (f64::from(i) + 300.0 * base.powi(i as i32)).floor();
        threshold = (0.25 * xp_sum).floor();
    }
    threshold
}

/// Converts standard skill XP to level (`1..=level_cap`) per `StandardExperienceTable.Default`.
pub fn standard_level_from_xp(xp: f64, level_cap: u32) -> u32 {
    if !xp.is_finite() || xp <= 0.0 || level_cap <= 1 {
        return 1;
    }
    let base = 2.0_f64.powf(1.0 / 7.0);
    let mut xp_sum = 0.0_f64;
    let mut level = 1u32;
    for i in 1..level_cap {
        xp_sum += (f64::from(i) + 300.0 * base.powi(i as i32)).floor();
        let next_threshold = (0.25 * xp_sum).floor();
        if xp >= next_threshold {
            level = i + 1;
        } else {
            break;
        }
    }
    level
}

/// Computes exact Hunting Journal XP threshold (`HuntingAnimalExperienceTable`).
pub fn hunting_journal_xp_for_level(level: u32) -> f64 {
    if level <= 1 {
        return 0.0;
    }
    let l = f64::from(level);
    let base = 2.0_f64.powf(1.0 / 7.0);
    ((1.0 / 12.0) * (l * l - l + 100.0 * ((2.0_f64.powf(l / 3.5) - base) / (base - 1.0)))).floor()
}

/// Converts Hunting Journal XP to level (`1..=level_cap`, cap 25).
pub fn hunting_journal_level_from_xp(xp: f64, level_cap: u32) -> u32 {
    if !xp.is_finite() || xp <= 0.0 || level_cap <= 1 {
        return 1;
    }
    let mut level = 1u32;
    for candidate in 2..=level_cap {
        if xp >= hunting_journal_xp_for_level(candidate) {
            level = candidate;
        } else {
            break;
        }
    }
    level
}

/// Computes exact Agility Technique XP threshold (`AgilityTechniqueExperienceTable`).
pub fn agility_technique_xp_for_level(level: u32) -> f64 {
    if level <= 1 {
        return 0.0;
    }
    let l = f64::from(level);
    let c = 1.0 / 3.25;
    let two_c = 2.0_f64.powf(c);
    ((1.0 / 6.0) * (l * l - l + 600.0 * ((2.0_f64.powf(l / 3.25) - two_c) / (two_c - 1.0)))).floor()
}

/// Converts Agility Technique XP to level (`1..=level_cap`).
pub fn agility_technique_level_from_xp(xp: f64, level_cap: u32) -> u32 {
    if !xp.is_finite() || xp <= 0.0 || level_cap <= 1 {
        return 1;
    }
    let mut level = 1u32;
    for candidate in 2..=level_cap {
        if xp >= agility_technique_xp_for_level(candidate) {
            level = candidate;
        } else {
            break;
        }
    }
    level
}

// ==================== PRNG Helpers (docs/formula-spec.md §1.2) ====================

/// Uniform double in `[0.0, 1.0)` matching Melvor Idle 2 `(NextUInt64() >> 11) * 2^-53`.
#[inline]
pub(crate) fn next_double(rng: &mut Xoshiro256PlusPlus) -> f64 {
    ((rng.next_u64() >> 11) as f64) * f64::from_bits(0x3CA0_0000_0000_0000)
}

/// Uniform double in `[min, max)` matching `NextDouble(min, max)`.
#[inline]
pub(crate) fn next_double_range(rng: &mut Xoshiro256PlusPlus, min: f64, max: f64) -> f64 {
    if max <= min {
        min
    } else {
        min + (max - min) * next_double(rng)
    }
}

/// Inclusive probability roll matching `RollChance(double chance)` (`<=` inclusive).
#[inline]
pub(crate) fn roll_chance(rng: &mut Xoshiro256PlusPlus, chance: f64) -> bool {
    if !chance.is_finite() || chance <= 0.0 {
        false
    } else if chance >= 1.0 {
        true
    } else {
        next_double(rng) <= chance
    }
}

/// Unbiased uniform integer in `[min, max]` inclusive.
#[inline]
pub(crate) fn next_inclusive_i64(rng: &mut Xoshiro256PlusPlus, min: i64, max: i64) -> i64 {
    if max <= min {
        return min;
    }
    let span = (max as i128 - min as i128 + 1) as u128;
    if span > u64::MAX as u128 {
        return min;
    }
    let span_u64 = span as u64;
    let zone = u64::MAX - (u64::MAX % span_u64);
    loop {
        let r = rng.next_u64();
        if r < zone {
            return (min as i128 + (r % span_u64) as i128) as i64;
        }
    }
}

/// Unbiased uniform index in `0..len`.
#[inline]
pub(crate) fn next_index(rng: &mut Xoshiro256PlusPlus, len: usize) -> usize {
    if len <= 1 {
        return 0;
    }
    next_inclusive_i64(rng, 0, (len - 1) as i64) as usize
}

/// Rolls an entry from a weighted slice proportional to `weight_fn(entry)`.
pub(crate) fn roll_weighted<'a, T>(
    rng: &mut Xoshiro256PlusPlus,
    items: &'a [T],
    weight_fn: impl Fn(&T) -> f64,
) -> Option<&'a T> {
    let mut total = 0.0;
    let mut last_positive = None;
    for item in items {
        let w = weight_fn(item);
        if w.is_finite() && w > 0.0 {
            total += w;
            last_positive = Some(item);
        }
    }
    if total <= 0.0 {
        return None;
    }
    let roll = next_double(rng) * total;
    let mut acc = 0.0;
    for item in items {
        let w = weight_fn(item);
        if w.is_finite() && w > 0.0 {
            acc += w;
            if roll <= acc {
                return Some(item);
            }
        }
    }
    last_positive
}

// ==================== Trigger Events (DLL Parity) ====================

/// Structured runtime trigger event mirroring Melvor Idle 2's `EventTrigger<TEventArgs>` payloads.
#[derive(Debug, Clone, Default)]
pub(crate) struct TriggerEvent<'a> {
    /// Exact DLL trigger `TypeId` (e.g., `"MelvorBase:GainExperience"`, `"MelvorBase:FiremakingBurnRecipe"`).
    pub kind: &'a str,
    /// Optional component entity override (defaults to `rt.skill_id`).
    pub entity: Option<&'a str>,
    /// If `Some(is_sub)`, also dispatches `MelvorBase:GlobalActionPerformed` with `e.IsSubAction = is_sub`.
    pub global_action_sub: Option<bool>,
    pub recipe_id: Option<&'a str>,
    pub category_id: Option<&'a str>,
    pub subcategory_id: Option<&'a str>,
    pub location_id: Option<&'a str>,
    pub recipe_type: Option<&'a str>,
    pub item_id: Option<&'a str>,
    pub product_id: Option<&'a str>,
    pub currency_id: Option<&'a str>,
    pub quantity: Option<i64>,
    pub course_id: Option<&'a str>,
    pub path_id: Option<&'a str>,
    pub obstacle_id: Option<&'a str>,
    pub constellation_id: Option<&'a str>,
    pub was_successful: Option<bool>,
    pub was_broken: Option<bool>,
    pub was_early: Option<bool>,
    pub recipe_steps: Option<i64>,
    pub damage: Option<i64>,
    pub double_damage: Option<bool>,
    pub instant: Option<bool>,
    pub is_junk: Option<bool>,
    pub xp_amount: Option<f64>,
}

// ==================== Shared Simulation Runtime ====================

pub(crate) type CostList = Vec<(String, u64)>;

pub(crate) struct SimRuntime<'a> {
    pub catalog: &'a GameCatalog,
    pub starting_profile: &'a PlayerProfile,
    pub working_profile: PlayerProfile,
    pub working_loadout: SkillLoadout,
    pub cfg: &'a SkillSimConfig,
    pub skill_id: String,
    pub target_id: String,

    pub max_ticks: u64,
    pub duration_limit_ticks: Option<u64>,
    pub elapsed_ticks: u64,
    pub actions_completed: u64,
    pub successful_actions: u64,
    pub sub_actions_performed: u64,

    pub items_produced: BTreeMap<String, u64>,
    pub byproducts_produced: BTreeMap<String, u64>,
    pub ingredients_consumed: BTreeMap<String, u64>,
    pub consumables_consumed: BTreeMap<String, u64>,
    pub preserved_items: BTreeMap<String, u64>,
    pub currency_spent: BTreeMap<String, u64>,
    pub currency_gained: BTreeMap<String, u64>,
    pub xp_gained: BTreeMap<String, f64>,
    pub hunting_journal_xp_gained: BTreeMap<String, f64>,
    pub agility_technique_xp_gained: BTreeMap<String, f64>,
    pub astrology_knowledge_gained: BTreeMap<String, f64>,
    pub astrology_events_triggered: BTreeMap<String, u64>,
    pub astrology_bonus_events_rolled: Vec<RolledAstrologyBonusEvent>,
    pub active_astrology_bonus_event: Option<ActiveAstrologyBonusEvent>,
    pub astrology_bonus_slot_occupied: bool,
    pub active_rare_bonus_event: Option<ActiveRareBonusEvent>,
    pub rare_event_timer_ticks: u64,
    pub milestones: Vec<LevelMilestone>,

    // Fine-grained counters for Mastery Guild goal hint matching
    pub woodcutting_damage_dealt: u64,
    pub woodcutting_double_damage_procs: u64,
    pub woodcutting_instant_cuts: u64,
    pub mining_early_breaks: u64,
    pub artisan_steps_skipped: u64,
    pub hunting_traps_without_fail: u64,
    pub hunting_traps_with_bait: u64,
    pub hunting_traps_by_species: BTreeMap<String, u64>,

    pub failures: u64,
    pub preservation_procs: u64,
    pub doubling_procs: u64,
    pub total_damage_taken: u64,

    pub enforce_ingredients: bool,
    pub bank_stock: BTreeMap<String, u64>,
    pub currency_stock: BTreeMap<String, i64>,

    pub potion_stock: Option<u64>,
    pub bait_stock: Option<u64>,
    pub trap_stock: Option<u64>,
    pub extra_consumable_stocks: BTreeMap<String, Option<u64>>,
    pub toolbelt_consumable_stocks: BTreeMap<String, Option<u64>>,

    pub auto_eat_state: Option<AutoEatState>,
    cached_max_hp: Option<f64>,
    toolbelt_pres_cache: BTreeMap<String, f64>,
    stats_dirty: bool,
    pub stop_reason: Option<StopReason>,
}

fn hours_to_ticks(hours: f64) -> u64 {
    if !hours.is_finite() || hours <= 0.0 {
        return 0;
    }
    let ticks = (hours * 3600.0 * TICKS_PER_SECOND).round();
    if ticks >= u64::MAX as f64 {
        u64::MAX
    } else {
        ticks as u64
    }
}

fn resolve_consumable_initial_stock(
    cfg: &mi2_data::profile::ConsumableSlotConfig,
    profile: &PlayerProfile,
) -> Option<u64> {
    if !cfg.enabled {
        return Some(0);
    }
    match cfg.depletion_mode {
        DepletionMode::Deplete => Some(
            cfg.quantity_override
                .unwrap_or_else(|| profile.owned_pool.consumable_quantity(&cfg.item_id)),
        ),
        DepletionMode::Infinite | DepletionMode::SelfSustain => None,
    }
}

impl<'a> SimRuntime<'a> {
    pub fn new(
        catalog: &'a GameCatalog,
        profile: &'a PlayerProfile,
        loadout: &SkillLoadout,
        target: &SkillActionTarget,
        cfg: &'a SkillSimConfig,
    ) -> Self {
        let mut working_profile = profile.clone();
        let skill_id = target.skill_id().to_string();
        let target_id = target.target_id().to_string();

        // Normalize starting XP so skill/journal/technique levels set without explicit XP never regress.
        for progress in working_profile.skills.values_mut() {
            if progress.level == 0 {
                progress.level = 1;
            }
            let min_xp = standard_xp_for_level(progress.level);
            if progress.xp < min_xp {
                progress.xp = min_xp;
            }
        }
        working_profile.skills.entry(skill_id.clone()).or_default();

        for (aid, entry) in &mut working_profile.hunting_journal {
            if entry.journal_level == 0 {
                entry.journal_level = 1;
            }
            let cap = catalog
                .hunting_animals
                .get(aid)
                .map_or(HUNTING_JOURNAL_LEVEL_CAP, |a| {
                    if a.log_to_journal {
                        HUNTING_JOURNAL_LEVEL_CAP
                    } else {
                        1
                    }
                });
            let lvl = entry.journal_level.min(cap);
            entry.journal_level = lvl;
            let min_xp = hunting_journal_xp_for_level(lvl);
            if entry.journal_xp < min_xp {
                entry.journal_xp = min_xp;
            }
        }

        for (tid, entry) in &mut working_profile.agility_techniques {
            if entry.level == 0 {
                entry.level = 1;
            }
            let cap = catalog
                .agility_techniques
                .get(tid)
                .map_or(50, |t| t.level_cap.max(1));
            let lvl = entry.level.min(cap);
            entry.level = lvl;
            let min_xp = agility_technique_xp_for_level(lvl);
            if entry.xp < min_xp {
                entry.xp = min_xp;
            }
        }

        let enforce_ingredients = cfg.enforce_ingredient_stock
            || matches!(cfg.stop_condition, StopCondition::UntilRequiredDepleted);

        let mut working_loadout = loadout.clone();
        let potion_stock = working_loadout
            .potion
            .as_ref()
            .and_then(|c| resolve_consumable_initial_stock(c, &working_profile));
        if let Some(p) = working_loadout.potion.as_mut()
            && potion_stock == Some(0)
        {
            p.enabled = false;
            p.quantity_override = Some(0);
        }

        let bait_stock = working_loadout
            .bait
            .as_ref()
            .and_then(|c| resolve_consumable_initial_stock(c, &working_profile));
        if let Some(b) = working_loadout.bait.as_mut()
            && bait_stock == Some(0)
        {
            b.enabled = false;
            b.quantity_override = Some(0);
        }

        let trap_stock = working_loadout
            .trap
            .as_ref()
            .and_then(|c| resolve_consumable_initial_stock(c, &working_profile));
        if let Some(t) = working_loadout.trap.as_mut()
            && trap_stock == Some(0)
        {
            t.enabled = false;
            t.quantity_override = Some(0);
        }

        let mut extra_consumable_stocks = BTreeMap::new();
        for (slot_id, extra_cfg) in &mut working_loadout.extra_consumables {
            let stock = resolve_consumable_initial_stock(extra_cfg, &working_profile);
            if stock == Some(0) {
                extra_cfg.enabled = false;
                extra_cfg.quantity_override = Some(0);
            }
            extra_consumable_stocks.insert(slot_id.clone(), stock);
        }

        // Track stackable/consuming items placed directly in `loadout.toolbelt` not already
        // governed by `potion` or `extra_consumables`. When `enforce_ingredients` is active,
        // disable zero-stock consuming direct toolbelt items immediately at startup so they never
        // grant a phantom buffed action or record consumption at 0 stock.
        let mut toolbelt_consumable_stocks = BTreeMap::new();
        let mut zero_stock_toolbelt_slots = Vec::new();
        let potion_id_opt = working_loadout.potion.as_ref().map(|p| p.item_id.clone());
        for (slot_id, item_id) in &working_loadout.toolbelt {
            if potion_id_opt.as_deref() == Some(item_id.as_str()) {
                continue;
            }
            if working_loadout.extra_consumables.contains_key(slot_id)
                || working_loadout
                    .extra_consumables
                    .values()
                    .any(|c| &c.item_id == item_id)
            {
                continue;
            }
            if let Some(item) = catalog.items.get(item_id)
                && let Some(tb) = &item.capabilities.toolbelt
                && !tb.consumes_on.is_empty()
            {
                if enforce_ingredients {
                    let stock = working_profile.owned_pool.consumable_quantity(item_id);
                    if stock == 0 {
                        zero_stock_toolbelt_slots.push(slot_id.clone());
                    } else {
                        toolbelt_consumable_stocks.insert(slot_id.clone(), Some(stock));
                    }
                } else {
                    toolbelt_consumable_stocks.insert(slot_id.clone(), None);
                }
            }
        }
        for slot_id in zero_stock_toolbelt_slots {
            working_loadout.toolbelt.remove(&slot_id);
        }

        let astrology_bonus_slot_occupied = working_profile
            .active_astrology_bonus_event
            .as_ref()
            .is_some_and(|e| e.charges_left > 0);
        let active_astrology_bonus_event = working_profile
            .active_astrology_bonus_event
            .clone()
            .filter(|e| e.is_activated && e.charges_left > 0);
        let active_rare_bonus_event = working_profile
            .active_rare_bonus_events
            .get(&skill_id)
            .cloned()
            .filter(|e| e.is_activated && e.charges_left > 0);

        let max_ticks = hours_to_ticks(cfg.max_duration_hours.max(1.0 / 3600.0));
        let duration_limit_ticks = match cfg.stop_condition {
            StopCondition::DurationHours(h) => Some(hours_to_ticks(h)),
            _ => None,
        };

        let bank_stock = working_profile.owned_pool.bank_quantities.clone();
        let currency_stock = working_profile.owned_pool.currencies.clone();

        Self {
            catalog,
            starting_profile: profile,
            working_profile,
            working_loadout,
            cfg,
            skill_id,
            target_id,
            max_ticks,
            duration_limit_ticks,
            elapsed_ticks: 0,
            actions_completed: 0,
            successful_actions: 0,
            sub_actions_performed: 0,
            items_produced: BTreeMap::new(),
            byproducts_produced: BTreeMap::new(),
            ingredients_consumed: BTreeMap::new(),
            consumables_consumed: BTreeMap::new(),
            preserved_items: BTreeMap::new(),
            currency_spent: BTreeMap::new(),
            currency_gained: BTreeMap::new(),
            xp_gained: BTreeMap::new(),
            hunting_journal_xp_gained: BTreeMap::new(),
            agility_technique_xp_gained: BTreeMap::new(),
            astrology_knowledge_gained: BTreeMap::new(),
            astrology_events_triggered: BTreeMap::new(),
            astrology_bonus_events_rolled: Vec::new(),
            active_astrology_bonus_event,
            astrology_bonus_slot_occupied,
            active_rare_bonus_event,
            rare_event_timer_ticks: 0,
            milestones: Vec::new(),
            woodcutting_damage_dealt: 0,
            woodcutting_double_damage_procs: 0,
            woodcutting_instant_cuts: 0,
            mining_early_breaks: 0,
            artisan_steps_skipped: 0,
            hunting_traps_without_fail: 0,
            hunting_traps_with_bait: 0,
            hunting_traps_by_species: BTreeMap::new(),
            failures: 0,
            preservation_procs: 0,
            doubling_procs: 0,
            total_damage_taken: 0,
            enforce_ingredients,
            bank_stock,
            currency_stock,
            potion_stock,
            bait_stock,
            trap_stock,
            extra_consumable_stocks,
            toolbelt_consumable_stocks,
            auto_eat_state: None,
            cached_max_hp: None,
            toolbelt_pres_cache: BTreeMap::new(),
            stats_dirty: true,
            stop_reason: None,
        }
    }

    pub fn mark_stats_dirty(&mut self) {
        self.stats_dirty = true;
        self.cached_max_hp = None;
        self.toolbelt_pres_cache.clear();
    }

    pub fn is_stats_dirty(&self) -> bool {
        self.stats_dirty
    }

    pub fn clear_stats_dirty(&mut self) {
        self.stats_dirty = false;
    }

    pub fn elapsed_hours(&self) -> f64 {
        ticks_to_ms(self.elapsed_ticks) / 3_600_000.0
    }

    pub fn total_produced(&self, item_id: &str) -> u64 {
        self.items_produced.get(item_id).copied().unwrap_or(0)
            + self.byproducts_produced.get(item_id).copied().unwrap_or(0)
    }

    pub fn record_primary_item(&mut self, item_id: &str, qty: u64, rng: &mut Xoshiro256PlusPlus) {
        if qty > 0 {
            *self.items_produced.entry(item_id.to_string()).or_default() += qty;
            self.emit_trigger(
                &TriggerEvent {
                    kind: "MelvorBase:ActionGainItem",
                    item_id: Some(item_id),
                    quantity: Some(qty as i64),
                    ..Default::default()
                },
                rng,
            );
        }
    }

    pub fn record_byproduct(&mut self, item_id: &str, qty: u64, rng: &mut Xoshiro256PlusPlus) {
        if qty > 0 {
            *self
                .byproducts_produced
                .entry(item_id.to_string())
                .or_default() += qty;
            self.emit_trigger(
                &TriggerEvent {
                    kind: "MelvorBase:ActionGainItem",
                    item_id: Some(item_id),
                    quantity: Some(qty as i64),
                    ..Default::default()
                },
                rng,
            );
        }
    }

    pub fn record_ingredient(&mut self, item_id: &str, qty: u64) {
        if qty > 0 {
            *self
                .ingredients_consumed
                .entry(item_id.to_string())
                .or_default() += qty;
        }
    }

    pub fn record_preserved_items(&mut self, item_costs: &[(String, u64)]) {
        for (item_id, qty) in item_costs {
            if *qty > 0 {
                *self.preserved_items.entry(item_id.clone()).or_default() += *qty;
            }
        }
    }

    pub fn record_consumable(&mut self, item_id: &str, qty: u64) {
        if qty > 0 {
            *self
                .consumables_consumed
                .entry(item_id.to_string())
                .or_default() += qty;
        }
    }

    pub fn record_currency_spent(&mut self, currency_id: &str, qty: u64) {
        if qty > 0 {
            *self
                .currency_spent
                .entry(currency_id.to_string())
                .or_default() += qty;
        }
    }

    pub fn record_currency_gained(
        &mut self,
        currency_id: &str,
        qty: u64,
        rng: &mut Xoshiro256PlusPlus,
    ) {
        if qty > 0 {
            *self
                .currency_gained
                .entry(currency_id.to_string())
                .or_default() += qty;
            self.emit_trigger(
                &TriggerEvent {
                    kind: "MelvorBase:ActionGainCurrency",
                    currency_id: Some(currency_id),
                    quantity: Some(qty as i64),
                    ..Default::default()
                },
                rng,
            );
        }
    }

    /// Builds a base [`ModifierContext`] populated with trial settings (`time_weather`,
    /// `ignore_unlock_requirements`, `require_consumable_stock: true`, and any pre-activated
    /// `ActiveAstrologyBonusEvent`).
    pub fn base_modifier_context(&self) -> ModifierContext {
        let mut ctx = ModifierContext::for_skill(&self.skill_id);
        ctx.time_weather = self.cfg.time_weather.clone();
        ctx.ignore_unlock_requirements = self.cfg.ignore_unlock_requirements;
        ctx.require_consumable_stock = true;
        if let Some(active) = &self.active_astrology_bonus_event
            && active.is_activated
            && active.charges_left > 0
        {
            ctx.active_astrology_bonus_events = vec![active.event_id.clone()];
        }
        if let Some(active) = &self.active_rare_bonus_event
            && active.is_activated
            && active.charges_left > 0
        {
            ctx.active_rare_bonus_events = vec![active.event_id.clone()];
        }
        ctx
    }

    /// Aggregates stats against the current working profile & loadout.
    pub fn aggregate(&self, ctx: &ModifierContext) -> AggregatedStats {
        aggregate_stats(
            self.catalog,
            &self.working_profile,
            &self.working_loadout,
            ctx,
        )
    }

    /// Advances simulation time by `step_ticks`, respecting `DurationHours` and `max_duration_hours`.
    /// Returns `false` if advancing would cross the duration cap (setting `stop_reason` and clamping
    /// `elapsed_ticks` to the cap so an incomplete action does not finish past the boundary).
    pub fn advance_ticks(&mut self, step_ticks: u64) -> bool {
        let step = step_ticks.max(1);
        if let Some(limit) = self.duration_limit_ticks
            && (self.elapsed_ticks >= limit || self.elapsed_ticks.saturating_add(step) > limit)
        {
            self.elapsed_ticks = limit;
            self.stop_reason = Some(StopReason::DurationReached);
            return false;
        }
        if self.elapsed_ticks >= self.max_ticks
            || self.elapsed_ticks.saturating_add(step) > self.max_ticks
        {
            self.elapsed_ticks = self.max_ticks;
            self.stop_reason = Some(StopReason::MaxDurationSafetyCap);
            return false;
        }
        self.elapsed_ticks += step;
        // `RareEventsComponent.Tick()`: fires `TimedEventTimerFired` every 60,000 ms (3,600 ticks)
        // while `TrackedAction.IsStarted`, decrementing `ActiveRareBonusesEvent.ChargesLeft`.
        if self.active_rare_bonus_event.is_some() {
            self.rare_event_timer_ticks += step;
            let fires = self.rare_event_timer_ticks / RARE_EVENT_TIMER_TICKS;
            if fires > 0 {
                self.rare_event_timer_ticks %= RARE_EVENT_TIMER_TICKS;
                let mut depleted = false;
                if let Some(active) = self.active_rare_bonus_event.as_mut() {
                    active.charges_left = (active.charges_left - fires as i64).max(0);
                    if active.charges_left == 0 {
                        depleted = true;
                    }
                }
                if depleted {
                    self.active_rare_bonus_event = None;
                    self.mark_stats_dirty();
                }
            }
        }
        true
    }

    /// Checks non-time stop conditions (`Actions`, `TargetItemQty`, `TargetSkillXp`, `TargetLevel`,
    /// or zero-duration `DurationHours`). Returns `true` if the trial should stop.
    pub fn should_stop_now(&mut self) -> bool {
        if self.stop_reason.is_some() {
            return true;
        }
        match &self.cfg.stop_condition {
            StopCondition::DurationHours(_) => {
                if let Some(limit) = self.duration_limit_ticks
                    && self.elapsed_ticks >= limit
                {
                    self.stop_reason = Some(StopReason::DurationReached);
                    return true;
                }
                false
            }
            StopCondition::Actions(target) => {
                if self.actions_completed >= *target {
                    self.stop_reason = Some(StopReason::ActionsReached);
                    return true;
                }
                false
            }
            StopCondition::TargetItemQty { item_id, quantity } => {
                if self.total_produced(item_id) >= *quantity {
                    self.stop_reason = Some(StopReason::TargetItemReached);
                    return true;
                }
                false
            }
            StopCondition::TargetSkillXp {
                skill_id,
                target_xp,
            } => {
                let sid = skill_id.as_deref().unwrap_or(&self.skill_id);
                let start_xp = self
                    .starting_profile
                    .skills
                    .get(sid)
                    .map_or(0.0, |s| s.xp.max(standard_xp_for_level(s.level.max(1))));
                let total_xp = start_xp + self.xp_gained.get(sid).copied().unwrap_or(0.0);
                if total_xp >= *target_xp {
                    self.stop_reason = Some(StopReason::TargetXpReached);
                    return true;
                }
                false
            }
            StopCondition::TargetLevel {
                skill_id,
                target_level,
            } => {
                let sid = skill_id.as_deref().unwrap_or(&self.skill_id);
                let start_lvl = self.starting_profile.skill_level(sid);
                let start_xp = self
                    .starting_profile
                    .skills
                    .get(sid)
                    .map_or(0.0, |s| s.xp.max(standard_xp_for_level(start_lvl)));
                let total_xp = start_xp + self.xp_gained.get(sid).copied().unwrap_or(0.0);
                let eff_level = match self.cfg.progression_mode {
                    ProgressionMode::Dynamic => self.working_profile.skill_level(sid),
                    ProgressionMode::FrozenSnapshot => {
                        standard_level_from_xp(total_xp, self.cfg.skill_level_cap).max(start_lvl)
                    }
                };
                if eff_level >= *target_level {
                    self.stop_reason = Some(StopReason::TargetLevelReached);
                    return true;
                }
                false
            }
            StopCondition::UntilRequiredDepleted => false,
        }
    }

    /// Awards skill XP, fires `MelvorBase:GainExperience` when positive, and in
    /// [`ProgressionMode::Dynamic`] advances skill level & marks stats dirty.
    pub fn add_skill_xp(&mut self, skill_id: &str, amount: f64, rng: &mut Xoshiro256PlusPlus) {
        if !amount.is_finite() || amount <= 0.0 {
            return;
        }
        *self.xp_gained.entry(skill_id.to_string()).or_default() += amount;
        if self.cfg.progression_mode == ProgressionMode::Dynamic {
            let entry = self
                .working_profile
                .skills
                .entry(skill_id.to_string())
                .or_default();
            let old_level = entry.level.max(1);
            entry.xp += amount;
            let new_level =
                standard_level_from_xp(entry.xp, self.cfg.skill_level_cap).max(old_level);
            if new_level > old_level {
                entry.level = new_level;
                let skill_name = self
                    .catalog
                    .skills
                    .get(skill_id)
                    .map_or(skill_id, |s| s.display_name.as_str());
                let elapsed_hours = self.elapsed_hours();
                let at_action = self.actions_completed;
                self.milestones.push(LevelMilestone {
                    kind: MilestoneKind::SkillLevel,
                    target_id: skill_id.to_string(),
                    label: format!("{skill_name} Lv.{new_level}"),
                    old_value: old_level,
                    new_value: new_level,
                    elapsed_hours,
                    at_action,
                });
                self.mark_stats_dirty();
            }
        }
        self.emit_trigger(
            &TriggerEvent {
                kind: "MelvorBase:GainExperience",
                entity: Some(skill_id),
                xp_amount: Some(amount),
                ..Default::default()
            },
            rng,
        );
    }

    /// Validates whether `item_costs` and `currency_costs` can be paid when `enforce_ingredients` is enabled.
    pub fn can_afford_costs(
        &self,
        item_costs: &[(String, u64)],
        currency_costs: &[(String, u64)],
    ) -> bool {
        if !self.enforce_ingredients {
            return true;
        }
        for (item_id, qty) in item_costs {
            if self.bank_stock.get(item_id).copied().unwrap_or(0) < *qty {
                return false;
            }
        }
        for (curr_id, qty) in currency_costs {
            if self.currency_stock.get(curr_id).copied().unwrap_or(0) < (*qty as i64) {
                return false;
            }
        }
        true
    }

    /// Deducts and records `item_costs` and `currency_costs` (caller checks preservation first).
    pub fn pay_costs(&mut self, item_costs: &[(String, u64)], currency_costs: &[(String, u64)]) {
        for (item_id, qty) in item_costs {
            self.record_ingredient(item_id, *qty);
            if self.enforce_ingredients {
                let entry = self.bank_stock.entry(item_id.clone()).or_default();
                *entry = entry.saturating_sub(*qty);
            }
        }
        for (curr_id, qty) in currency_costs {
            self.record_currency_spent(curr_id, *qty);
            if self.enforce_ingredients {
                let entry = self.currency_stock.entry(curr_id.clone()).or_default();
                *entry = entry.saturating_sub(*qty as i64);
            }
        }
    }

    /// Computes modified ingredient/currency cost lists for a [`CostBundle`] given `PercentIngredientCost`.
    pub fn compute_modified_costs(
        costs: &CostBundle,
        percent_ingredient_cost: f64,
    ) -> (CostList, CostList) {
        let items = costs
            .items
            .iter()
            .map(|c| {
                let qty = ((c.quantity as f64) * (1.0 + percent_ingredient_cost))
                    .trunc()
                    .max(1.0) as u64;
                (c.item_id.clone(), qty)
            })
            .collect();
        let currencies = costs
            .currencies
            .iter()
            .map(|c| {
                let qty = ((c.quantity as f64) * (1.0 + percent_ingredient_cost))
                    .trunc()
                    .max(1.0) as u64;
                (c.currency_id.clone(), qty)
            })
            .collect();
        (items, currencies)
    }

    /// Dispatches a runtime [`TriggerEvent`] to active potions, `extra_consumables`, consuming
    /// direct `toolbelt` slots, and any pre-activated `ActiveAstrologyBonusEvent`.
    /// Depleted optional buffs drop off cleanly (`mark_stats_dirty()`) and the trial continues unbuffed.
    pub fn emit_trigger(&mut self, ev: &TriggerEvent<'_>, rng: &mut Xoshiro256PlusPlus) {
        let event_entity = ev.entity.unwrap_or(&self.skill_id).to_string();

        // 1. Active Potion (`loadout.potion`)
        let potion_id_opt = self
            .working_loadout
            .potion
            .as_ref()
            .filter(|p| p.enabled)
            .map(|p| p.item_id.clone());
        if let Some(potion_id) = potion_id_opt {
            let triggers_count =
                self.count_matching_item_triggers(&potion_id, ev, &event_entity, true, rng);
            for _ in 0..triggers_count {
                let still_enabled = self
                    .working_loadout
                    .potion
                    .as_ref()
                    .is_some_and(|p| p.enabled);
                if !still_enabled {
                    break;
                }
                let pres_chance = self.toolbelt_preservation_chance(&potion_id);
                if roll_chance(rng, pres_chance) {
                    self.preservation_procs += 1;
                } else {
                    self.record_consumable(&potion_id, 1);
                    if let Some(rem) = self.potion_stock.as_mut() {
                        *rem = rem.saturating_sub(1);
                        if *rem == 0 {
                            if let Some(p) = self.working_loadout.potion.as_mut() {
                                p.enabled = false;
                                p.quantity_override = Some(0);
                            }
                            self.mark_stats_dirty();
                        }
                    }
                }
            }
        }

        // 2. Extra consumables (`loadout.extra_consumables`)
        let active_extras: Vec<(String, String)> = self
            .working_loadout
            .extra_consumables
            .iter()
            .filter(|(_, cfg)| cfg.enabled)
            .map(|(slot_id, cfg)| (slot_id.clone(), cfg.item_id.clone()))
            .collect();
        for (slot_id, item_id) in active_extras {
            let triggers_count =
                self.count_matching_item_triggers(&item_id, ev, &event_entity, true, rng);
            for _ in 0..triggers_count {
                let still_enabled = self
                    .working_loadout
                    .extra_consumables
                    .get(&slot_id)
                    .is_some_and(|c| c.enabled);
                if !still_enabled {
                    break;
                }
                let pres_chance = self.toolbelt_preservation_chance(&item_id);
                if roll_chance(rng, pres_chance) {
                    self.preservation_procs += 1;
                } else {
                    self.record_consumable(&item_id, 1);
                    if let Some(Some(rem)) = self.extra_consumable_stocks.get_mut(&slot_id) {
                        *rem = rem.saturating_sub(1);
                        if *rem == 0 {
                            if let Some(c) =
                                self.working_loadout.extra_consumables.get_mut(&slot_id)
                            {
                                c.enabled = false;
                                c.quantity_override = Some(0);
                            }
                            self.mark_stats_dirty();
                        }
                    }
                }
            }
        }

        // 3. Stackable consuming toolbelt items not covered by potion/extra_consumables
        let active_tb: Vec<(String, String)> = self
            .toolbelt_consumable_stocks
            .keys()
            .filter_map(|slot_id| {
                self.working_loadout
                    .toolbelt
                    .get(slot_id)
                    .map(|item_id| (slot_id.clone(), item_id.clone()))
            })
            .collect();
        for (slot_id, item_id) in active_tb {
            let triggers_count =
                self.count_matching_item_triggers(&item_id, ev, &event_entity, false, rng);
            for _ in 0..triggers_count {
                if !self.working_loadout.toolbelt.contains_key(&slot_id) {
                    break;
                }
                let pres_chance = self.toolbelt_preservation_chance(&item_id);
                if roll_chance(rng, pres_chance) {
                    self.preservation_procs += 1;
                } else {
                    self.record_consumable(&item_id, 1);
                    if let Some(Some(rem)) = self.toolbelt_consumable_stocks.get_mut(&slot_id) {
                        *rem = rem.saturating_sub(1);
                        if *rem == 0 {
                            self.working_loadout.toolbelt.remove(&slot_id);
                            self.mark_stats_dirty();
                        }
                    }
                }
            }
        }

        // 4. Pre-activated `ActiveAstrologyBonusEvent` (`ActiveBonusesEvent.EventConsumesOnActivatedHandler`)
        let active_bonus_id = self
            .active_astrology_bonus_event
            .as_ref()
            .filter(|a| a.is_activated && a.charges_left > 0)
            .map(|a| a.event_id.clone());
        if let Some(bonus_ev_id) = active_bonus_id
            && let Some(ev_def) = self.catalog.astrology_bonuses_events.get(&bonus_ev_id)
        {
            let mut hits = 0_i64;
            for td in &ev_def.consumes_on {
                if trigger_matches(td, ev, &event_entity, rng) {
                    hits += 1;
                }
            }
            if hits > 0 {
                let mut depleted = false;
                if let Some(active) = self.active_astrology_bonus_event.as_mut() {
                    active.charges_left = (active.charges_left - hits).max(0);
                    if active.charges_left == 0 {
                        depleted = true;
                    }
                }
                if depleted {
                    self.active_astrology_bonus_event = None;
                    self.astrology_bonus_slot_occupied = false;
                    self.mark_stats_dirty();
                }
            }
        }
    }

    fn count_matching_item_triggers(
        &self,
        item_id: &str,
        ev: &TriggerEvent<'_>,
        event_entity: &str,
        allow_empty_fallback: bool,
        rng: &mut Xoshiro256PlusPlus,
    ) -> usize {
        let consumes_on = self
            .catalog
            .items
            .get(item_id)
            .and_then(|i| i.capabilities.toolbelt.as_ref())
            .map(|tb| tb.consumes_on.as_slice())
            .unwrap_or(&[]);
        if consumes_on.is_empty() {
            if allow_empty_fallback && ev.global_action_sub == Some(false) {
                return 1;
            }
            return 0;
        }
        let mut count = 0usize;
        for td in consumes_on {
            if trigger_matches(td, ev, event_entity, rng) {
                count += 1;
            }
        }
        count
    }

    fn toolbelt_preservation_chance(&mut self, item_id: &str) -> f64 {
        if self.stats_dirty {
            self.toolbelt_pres_cache.clear();
        }
        if let Some(&cached) = self.toolbelt_pres_cache.get(item_id) {
            return cached;
        }
        let mut ctx = self.base_modifier_context();
        ctx.item_id = Some(item_id.to_string());
        let stats = self.aggregate(&ctx);
        let val = stats.component_value("MelvorBase:Toolbelt", "PreservationChance");
        self.toolbelt_pres_cache.insert(item_id.to_string(), val);
        val
    }

    /// Computes player `MaxHitpoints` matching `docs/formula-spec.md` §7.4 (cached until `stats_dirty`).
    pub fn compute_max_hp(&mut self) -> f64 {
        if !self.stats_dirty
            && let Some(hp) = self.cached_max_hp
        {
            return hp;
        }
        let mut ctx = ModifierContext::for_combat();
        ctx.time_weather = self.cfg.time_weather.clone();
        ctx.ignore_unlock_requirements = self.cfg.ignore_unlock_requirements;
        ctx.require_consumable_stock = true;
        if let Some(active) = &self.active_astrology_bonus_event
            && active.is_activated
            && active.charges_left > 0
        {
            ctx.active_astrology_bonus_events = vec![active.event_id.clone()];
        }
        if let Some(active) = &self.active_rare_bonus_event
            && active.is_activated
            && active.charges_left > 0
        {
            ctx.active_rare_bonus_events = vec![active.event_id.clone()];
        }
        let combat_stats = aggregate_stats(
            self.catalog,
            &self.working_profile,
            &self.working_loadout,
            &ctx,
        );
        let hp_level = self
            .working_profile
            .skill_level("MelvorBase:Hitpoints")
            .max(1);
        let base_hp = f64::from(hp_level) * 10.0;
        let pct = combat_stats.component_value("MelvorBase:Character", "PercentMaxHitpoints");
        let flat = combat_stats.component_value("MelvorBase:Character", "FlatMaxHitpoints");
        let max_hp = (base_hp * (1.0 + pct) + flat).floor().max(1.0);
        self.cached_max_hp = Some(max_hp);
        max_hp
    }

    /// Initializes the shared [`AutoEatState`] for damage-taking skills (Agility, Thieving).
    pub fn init_auto_eat(&mut self) {
        let max_hp = self.compute_max_hp();
        let food_remaining = match self.working_loadout.food.as_ref().filter(|f| f.enabled) {
            Some(f) => match f.depletion_mode {
                DepletionMode::Deplete => f.quantity_override.unwrap_or_else(|| {
                    self.working_profile
                        .owned_pool
                        .consumable_quantity(&f.item_id)
                }),
                DepletionMode::Infinite | DepletionMode::SelfSustain => u64::MAX,
            },
            None => 0,
        };
        if food_remaining == 0
            && let Some(f) = self.working_loadout.food.as_mut()
            && f.depletion_mode == DepletionMode::Deplete
        {
            f.enabled = false;
            f.quantity_override = Some(0);
        }
        self.auto_eat_state = Some(AutoEatState::new(max_hp, food_remaining));
    }

    /// Applies damage directly to the shared player health pool via [`AutoEatState`].
    /// Returns `true` if the player died on this hit.
    pub fn apply_player_damage(
        &mut self,
        damage: f64,
        skill_stats: &AggregatedStats,
        rng: &mut Xoshiro256PlusPlus,
    ) -> bool {
        if self.auto_eat_state.is_none() {
            self.init_auto_eat();
        }
        let max_hp = self.compute_max_hp();
        let ae_cfg = skill_stats.build_auto_eat_config(self.catalog, &self.working_loadout, max_hp);
        let actual_dmg = if damage.is_finite() {
            damage.max(0.0)
        } else {
            0.0
        };
        self.total_damage_taken += actual_dmg.round() as u64;

        let ae = self
            .auto_eat_state
            .as_mut()
            .expect("auto_eat_state initialized above");
        let outcome = ae.apply_damage_with_roll(actual_dmg, &ae_cfg, |p| roll_chance(rng, p));
        let died = !outcome.survived;
        if died {
            // Reset HP to Max on death matching `PlayerComponent.OnDeath` / `AgilityActionComponent`
            ae.current_hp = ae_cfg.max_hp;
        }

        // Remove food passive bonuses immediately if finite food stock hits 0 (`docs/formula-spec.md` §4.2).
        if outcome.food_exhausted
            && let Some(f) = self.working_loadout.food.as_mut()
            && f.enabled
            && f.depletion_mode == DepletionMode::Deplete
        {
            f.enabled = false;
            f.quantity_override = Some(0);
            self.mark_stats_dirty();
        }

        died
    }

    /// Finalizes the simulation runtime into a complete [`SkillTrialOutcome`].
    pub fn finish(mut self, final_stats: AggregatedStats) -> SkillTrialOutcome {
        let mut auto_eat_triggers = 0;
        let mut food_eaten = 0;
        let mut food_consumed = 0;
        let mut deaths = 0;

        if let Some(ae) = &self.auto_eat_state {
            auto_eat_triggers = ae.total_triggers;
            food_eaten = ae.total_food_eaten;
            food_consumed = ae.total_food_consumed;
            deaths = ae.deaths;
            if food_consumed > 0
                && let Some(food_cfg) = self.working_loadout.food.as_ref()
            {
                *self
                    .consumables_consumed
                    .entry(food_cfg.item_id.clone())
                    .or_default() += food_consumed;
            }
        }

        let mastery_guild_hints = self.evaluate_mastery_guild_hints();

        let mut final_skill_levels = BTreeMap::new();
        for (sid, prog) in &self.working_profile.skills {
            final_skill_levels.insert(sid.clone(), prog.level.max(1));
        }

        let mut final_hunting_journal_levels = BTreeMap::new();
        for (aid, entry) in &self.working_profile.hunting_journal {
            final_hunting_journal_levels.insert(aid.clone(), entry.journal_level.max(1));
        }

        let mut final_agility_technique_levels = BTreeMap::new();
        for (tid, entry) in &self.working_profile.agility_techniques {
            final_agility_technique_levels.insert(tid.clone(), entry.level.max(1));
        }

        let mut final_astrology_knowledge = BTreeMap::new();
        let mut final_astrology_available_minor_nodes = BTreeMap::new();
        for (cid, state) in &self.working_profile.astrology_constellations {
            final_astrology_knowledge.insert(cid.clone(), state.knowledge);
            if let Some(constellation) = self.catalog.astrology_constellations.get(cid) {
                let avail = available_minor_nodes(constellation, state.knowledge);
                final_astrology_available_minor_nodes.insert(cid.clone(), avail);
            }
        }

        let elapsed_hours = self.elapsed_hours();
        SkillTrialOutcome {
            skill_id: self.skill_id,
            target_id: self.target_id,
            stop_reason: self.stop_reason.unwrap_or(StopReason::DurationReached),
            elapsed_ticks: self.elapsed_ticks,
            elapsed_hours,
            actions_completed: self.actions_completed,
            sub_actions_performed: self.sub_actions_performed,
            items_produced: self.items_produced,
            byproducts_produced: self.byproducts_produced,
            ingredients_consumed: self.ingredients_consumed,
            consumables_consumed: self.consumables_consumed,
            currency_spent: self.currency_spent,
            currency_gained: self.currency_gained,
            xp_gained: self.xp_gained,
            final_skill_levels,
            hunting_journal_xp_gained: self.hunting_journal_xp_gained,
            final_hunting_journal_levels,
            agility_technique_xp_gained: self.agility_technique_xp_gained,
            final_agility_technique_levels,
            astrology_knowledge_gained: self.astrology_knowledge_gained,
            final_astrology_knowledge,
            final_astrology_available_minor_nodes,
            astrology_events_triggered: self.astrology_events_triggered,
            astrology_bonus_events_rolled: self.astrology_bonus_events_rolled,
            final_active_astrology_bonus_event: self.active_astrology_bonus_event,
            final_active_rare_bonus_event: self.active_rare_bonus_event,
            milestones: self.milestones,
            mastery_guild_hints,
            auto_eat_triggers,
            food_eaten,
            food_consumed,
            deaths,
            total_damage_taken: self.total_damage_taken,
            failures: self.failures,
            preservation_procs: self.preservation_procs,
            doubling_procs: self.doubling_procs,
            woodcutting_damage_dealt: self.woodcutting_damage_dealt,
            woodcutting_instant_cuts: self.woodcutting_instant_cuts,
            mining_early_breaks: self.mining_early_breaks,
            artisan_steps_skipped: self.artisan_steps_skipped,
            final_stats,
        }
    }

    /// Resolves current target's category, subcategory, location, recipe_type, potion_group, potency.
    fn target_metadata(&self) -> TargetMeta {
        let mut meta = TargetMeta::default();
        match self.skill_id.as_str() {
            "MelvorBase:Woodcutting" => {
                if let Some(r) = self.catalog.woodcutting_recipes.get(&self.target_id) {
                    meta.category = r.category.clone();
                    meta.subcategory = r.subcategory.clone();
                }
            }
            "MelvorBase:Mining" => {
                if let Some(r) = self.catalog.mining_recipes.get(&self.target_id) {
                    meta.category = r.category.clone();
                    meta.subcategory = r.subcategory.clone();
                }
            }
            "MelvorBase:Fishing" => {
                if let Some(r) = self.catalog.fishing_recipes.get(&self.target_id) {
                    meta.location = Some(r.location.clone());
                    meta.subcategory = r.subcategory.clone();
                }
            }
            "MelvorBase:Smithing"
            | "MelvorBase:Fletching"
            | "MelvorBase:Crafting"
            | "MelvorBase:Runecrafting"
            | "MelvorBase:Beastcrafting" => {
                if let Some(r) = self.catalog.artisan_recipes.get(&self.target_id) {
                    meta.category = r.category.clone();
                    meta.subcategory = r.subcategory.clone();
                    meta.goal_categories = r.goal_categories.clone();
                }
            }
            "MelvorBase:Cooking" => {
                if let Some(r) = self.catalog.cooking_recipes.get(&self.target_id) {
                    meta.category = r.category.clone();
                    meta.subcategory = r.subcategory.clone();
                }
            }
            "MelvorBase:Herblore" => {
                if let Some(r) = self.catalog.herblore_recipes.get(&self.target_id) {
                    meta.category = r.category.clone();
                    meta.subcategory = r.subcategory.clone();
                    meta.potion_group = r.potion_group.clone();
                    meta.potency = r.potency.clone();
                }
            }
            "MelvorBase:Firemaking" => {
                if let Some(r) = self.catalog.firemaking_recipes.get(&self.target_id) {
                    meta.category = r.category.clone();
                    meta.subcategory = r.subcategory.clone();
                }
            }
            "MelvorBase:Hunting" => {
                if let Some(a) = self.catalog.hunting_animals.get(&self.target_id) {
                    meta.location = Some(a.location.clone());
                }
            }
            "MelvorBase:Agility" => {
                if let Some(c) = self.catalog.agility_courses.get(&self.target_id) {
                    meta.location = Some(c.location.clone());
                }
            }
            "MelvorBase:Thieving" => {
                if let Some(r) = self.catalog.thieving_recipes.get(&self.target_id) {
                    meta.category = Some(r.category.clone());
                    meta.location = Some(r.category.clone());
                    meta.recipe_type = r.recipe_type.clone();
                }
            }
            _ => {}
        }
        meta
    }

    /// Emits informational hints for Mastery Guild tasks whose `Goal` (`MaxProgress`) or
    /// `ConditionGoal` (`Value`) threshold was crossed during this trial (never modifies active
    /// modifiers or auto-claims tasks).
    fn evaluate_mastery_guild_hints(&self) -> Vec<MasteryGuildTaskHint> {
        let meta = self.target_metadata();
        let mut hints = Vec::new();
        for task in self.catalog.mastery_guild_tasks.values() {
            if let Some(tsid) = &task.skill_id
                && tsid != &self.skill_id
            {
                continue;
            }

            // 1. Progress-based `Goal` (`MaxProgress`)
            if let Some(goal) = task.goal.as_ref().and_then(serde_json::Value::as_object) {
                let kind = goal
                    .get("Type")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let data = goal
                    .get("Data")
                    .and_then(serde_json::Value::as_object)
                    .unwrap_or(goal);
                if let Some(comp_entity) = data
                    .get("Component")
                    .and_then(|c| c.get("Entity"))
                    .and_then(serde_json::Value::as_str)
                    && comp_entity != self.skill_id
                    && comp_entity != "MelvorBase:Bank"
                {
                    continue;
                }
                let target_amount = extract_goal_amount(data);
                if target_amount > 0 {
                    let achieved = self.goal_achieved_amount(kind, data, &meta);
                    if achieved >= target_amount {
                        let desc = task
                            .custom_description
                            .clone()
                            .unwrap_or_else(|| format!("{} ({target_amount})", task.id));
                        hints.push(MasteryGuildTaskHint {
                            task_id: task.id.clone(),
                            skill_id: task
                                .skill_id
                                .clone()
                                .unwrap_or_else(|| self.skill_id.clone()),
                            description: desc,
                            target_amount,
                            achieved_amount: achieved,
                        });
                        continue;
                    }
                }
            }

            // 2. Condition-based `ConditionGoal` (`Value` / `Level`)
            if let Some(cgoal) = task
                .condition_goal
                .as_ref()
                .and_then(serde_json::Value::as_object)
            {
                let kind = cgoal
                    .get("Type")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default();
                let data = cgoal
                    .get("Data")
                    .and_then(serde_json::Value::as_object)
                    .unwrap_or(cgoal);
                if let Some((target_amount, achieved)) = self.condition_goal_crossed(kind, data) {
                    let desc = task
                        .custom_description
                        .clone()
                        .unwrap_or_else(|| format!("{} ({target_amount})", task.id));
                    hints.push(MasteryGuildTaskHint {
                        task_id: task.id.clone(),
                        skill_id: task
                            .skill_id
                            .clone()
                            .unwrap_or_else(|| self.skill_id.clone()),
                        description: desc,
                        target_amount,
                        achieved_amount: achieved,
                    });
                }
            }
        }
        hints
    }

    fn total_primary_output_qty(&self) -> u64 {
        self.items_produced.values().copied().sum()
    }

    fn goal_achieved_amount(
        &self,
        kind: &str,
        data: &serde_json::Map<String, serde_json::Value>,
        meta: &TargetMeta,
    ) -> u64 {
        let short = kind.rsplit(':').next().unwrap_or(kind);
        let opt_str = |k: &str| data.get(k).and_then(serde_json::Value::as_str);

        let recipe_ok = |key: &str| opt_str(key).is_none_or(|t| t == self.target_id);
        let cat_ok = || opt_str("Category").is_none_or(|c| meta.category.as_deref() == Some(c));
        let sub_ok =
            || opt_str("Subcategory").is_none_or(|s| meta.subcategory.as_deref() == Some(s));
        let loc_ok = || opt_str("Location").is_none_or(|l| meta.location.as_deref() == Some(l));
        let potency_ok = || opt_str("Potency").is_none_or(|p| meta.potency.as_deref() == Some(p));

        match short {
            "ActionGainItem" | "GainItem" | "GainItemGoal" => {
                opt_str("Item").map_or(0, |item_id| self.total_produced(item_id))
            }
            "ActionSpendItem" | "SpendItem" | "SpendItemGoal" => {
                opt_str("Item").map_or(0, |item_id| {
                    self.ingredients_consumed.get(item_id).copied().unwrap_or(0)
                        + self.consumables_consumed.get(item_id).copied().unwrap_or(0)
                })
            }
            "ActionGainCurrency" | "GainCurrency" | "GainCurrencyGoal" => opt_str("Currency")
                .map_or(0, |cid| self.currency_gained.get(cid).copied().unwrap_or(0)),
            "ActionSpendCurrency" | "SpendCurrency" | "SpendCurrencyGoal" => opt_str("Currency")
                .map_or(0, |cid| self.currency_spent.get(cid).copied().unwrap_or(0)),
            "ActionGainItemValue" => {
                let req_curr = opt_str("Currency");
                let req_item = opt_str("Item");
                let mut total_val: u64 = 0;
                for (item_id, &qty) in self
                    .items_produced
                    .iter()
                    .chain(self.byproducts_produced.iter())
                {
                    if let Some(ri) = req_item
                        && ri != item_id
                    {
                        continue;
                    }
                    if let Some(item) = self.catalog.items.get(item_id)
                        && req_curr.is_none_or(|c| c == item.sells_for.currency_id)
                    {
                        total_val = total_val.saturating_add(
                            qty.saturating_mul(item.sells_for.quantity.max(0) as u64),
                        );
                    }
                }
                total_val
            }
            "WoodcuttingCutTree" | "CutTree" | "CutTreeGoal" => {
                if self.skill_id == "MelvorBase:Woodcutting"
                    && recipe_ok("Recipe")
                    && recipe_ok("Tree")
                {
                    self.actions_completed
                } else {
                    0
                }
            }
            "WoodcuttingDamageTree" | "DamageTree" | "DamageTreeGoal" => {
                if self.skill_id == "MelvorBase:Woodcutting"
                    && recipe_ok("Recipe")
                    && recipe_ok("Tree")
                {
                    self.woodcutting_damage_dealt
                } else {
                    0
                }
            }
            "WoodcuttingDealDoubleDamage" => {
                if self.skill_id == "MelvorBase:Woodcutting" && recipe_ok("Recipe") {
                    self.woodcutting_double_damage_procs
                } else {
                    0
                }
            }
            "WoodcuttingInstantCut" => {
                if self.skill_id == "MelvorBase:Woodcutting" && recipe_ok("Recipe") {
                    self.woodcutting_instant_cuts
                } else {
                    0
                }
            }
            "MiningMineRock" | "MineRock" | "MineRockGoal" => {
                if self.skill_id == "MelvorBase:Mining"
                    && recipe_ok("Recipe")
                    && recipe_ok("Rock")
                    && cat_ok()
                {
                    self.actions_completed
                } else {
                    0
                }
            }
            "MiningEarlyBreak" => {
                if self.skill_id == "MelvorBase:Mining" && recipe_ok("Recipe") && cat_ok() {
                    self.mining_early_breaks
                } else {
                    0
                }
            }
            "FishingFishRecipe" | "FishRecipe" | "FishRecipeGoal" => {
                if self.skill_id == "MelvorBase:Fishing" && recipe_ok("Recipe") {
                    self.actions_completed
                } else {
                    0
                }
            }
            "ArtisanCreateRecipe" | "CreateRecipe" | "CreateRecipeGoal" => {
                if recipe_ok("Recipe") && cat_ok() && sub_ok() {
                    let use_qty = data
                        .get("UseOutputQuantity")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false);
                    if use_qty {
                        self.total_primary_output_qty()
                    } else {
                        self.actions_completed
                    }
                } else {
                    0
                }
            }
            "ArtisanCreateRecipeGoalCategory" => {
                if let Some(gc) = opt_str("GoalCategory")
                    && meta.goal_categories.iter().any(|c| c == gc)
                {
                    self.total_primary_output_qty()
                } else {
                    0
                }
            }
            "ArtisanCompleteStep" | "CompleteStep" | "CompleteStepGoal" => {
                if recipe_ok("Recipe") && cat_ok() && sub_ok() {
                    self.sub_actions_performed
                } else {
                    0
                }
            }
            "ArtisanSkipStep" => {
                if recipe_ok("Recipe") && cat_ok() && sub_ok() {
                    self.artisan_steps_skipped
                } else {
                    0
                }
            }
            "ArtisanPreserveItem"
            | "PreserveCookingItem"
            | "PreserveHerbloreItem"
            | "PreserveFiremakingItem"
            | "PreserveItem"
            | "PreserveItemGoal" => {
                if let Some(item_id) = opt_str("Item") {
                    self.preserved_items.get(item_id).copied().unwrap_or(0)
                } else if !self.preserved_items.is_empty() {
                    self.preserved_items.values().copied().sum()
                } else {
                    self.preservation_procs
                }
            }
            "CookRecipe" => {
                if self.skill_id == "MelvorBase:Cooking"
                    && recipe_ok("Recipe")
                    && cat_ok()
                    && sub_ok()
                {
                    let use_qty = data
                        .get("UseOutputQuantity")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false);
                    if use_qty {
                        self.total_primary_output_qty()
                    } else {
                        self.successful_actions
                    }
                } else {
                    0
                }
            }
            "FiremakingBurnRecipe" => {
                if self.skill_id == "MelvorBase:Firemaking" && recipe_ok("Recipe") {
                    self.actions_completed
                } else {
                    0
                }
            }
            "HerbloreBrewPotionTimes" | "BrewPotionTimes" | "BrewPotionTimesGoal" => {
                if self.skill_id == "MelvorBase:Herblore" && recipe_ok("Recipe") {
                    self.actions_completed
                } else {
                    0
                }
            }
            "HerbloreBrewPotionCategory" => {
                if self.skill_id == "MelvorBase:Herblore" && cat_ok() && potency_ok() {
                    self.total_primary_output_qty()
                } else {
                    0
                }
            }
            "HerbloreBrewPotionGroup" => {
                let group_ok =
                    opt_str("PotionGroup").is_none_or(|g| meta.potion_group.as_deref() == Some(g));
                if self.skill_id == "MelvorBase:Herblore" && group_ok && potency_ok() {
                    self.total_primary_output_qty()
                } else {
                    0
                }
            }
            "HuntingTrapAnimal" | "TrapAnimal" | "TrapAnimalGoal" => {
                if self.skill_id != "MelvorBase:Hunting" || !recipe_ok("Animal") {
                    return 0;
                }
                if let Some(sp) = opt_str("Species") {
                    return self.hunting_traps_by_species.get(sp).copied().unwrap_or(0);
                }
                let without_fail = data
                    .get("WithoutFail")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                let using_bait = data
                    .get("UsingBait")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(false);
                if without_fail {
                    self.hunting_traps_without_fail
                } else if using_bait {
                    self.hunting_traps_with_bait
                } else {
                    self.actions_completed
                }
            }
            "HuntingTrapAnimalLocation" => {
                if self.skill_id == "MelvorBase:Hunting" && loc_ok() {
                    self.actions_completed
                } else {
                    0
                }
            }
            "ThievingPickpocketTarget" | "PickpocketTarget" | "PickpocketTargetGoal" => {
                if self.skill_id == "MelvorBase:Thieving"
                    && recipe_ok("Target")
                    && recipe_ok("Recipe")
                {
                    self.actions_completed
                } else {
                    0
                }
            }
            "ThievingPickpocketTargetType" => {
                let type_ok =
                    opt_str("TargetType").is_none_or(|t| meta.recipe_type.as_deref() == Some(t));
                if self.skill_id == "MelvorBase:Thieving" && type_ok && loc_ok() {
                    self.actions_completed
                } else {
                    0
                }
            }
            "AgilityCompleteCourse" | "CompleteCourse" | "CompleteCourseGoal" => {
                if self.skill_id == "MelvorBase:Agility" && recipe_ok("Course") {
                    self.actions_completed
                } else {
                    0
                }
            }
            "AstrologyStudyConstellation" | "StudyConstellation" | "StudyConstellationGoal" => {
                if self.skill_id == "MelvorBase:Astrology" && recipe_ok("Constellation") {
                    self.actions_completed
                } else {
                    0
                }
            }
            "AstrologyObserveEvent" => {
                if self.skill_id != "MelvorBase:Astrology" {
                    return 0;
                }
                if let Some(ev_id) = opt_str("Event") {
                    self.astrology_events_triggered
                        .get(ev_id)
                        .copied()
                        .unwrap_or(0)
                } else {
                    self.astrology_events_triggered.values().copied().sum()
                }
            }
            "ExperienceGoal" => self
                .xp_gained
                .get(&self.skill_id)
                .copied()
                .unwrap_or(0.0)
                .floor()
                .max(0.0) as u64,
            _ => 0,
        }
    }

    fn condition_goal_crossed(
        &self,
        kind: &str,
        data: &serde_json::Map<String, serde_json::Value>,
    ) -> Option<(u64, u64)> {
        let short = kind.rsplit(':').next().unwrap_or(kind);
        let opt_str = |k: &str| data.get(k).and_then(serde_json::Value::as_str);

        match short {
            "ItemStatistic" => {
                let target_val = extract_condition_value(data)?;
                let item_id = opt_str("Item")?;
                let stat_id = opt_str("Statistic").unwrap_or_default();
                let run_delta = self.total_produced(item_id);
                if run_delta == 0 {
                    return None;
                }
                let start = self
                    .starting_profile
                    .item_statistics
                    .get(stat_id)
                    .and_then(|m| m.get(item_id))
                    .copied()
                    .unwrap_or(0.0)
                    .floor()
                    .max(0.0) as u64;
                let achieved = start.saturating_add(run_delta);
                if achieved >= target_val {
                    Some((target_val, achieved))
                } else {
                    None
                }
            }
            "AgilityCourseStatistic" => {
                let target_val = extract_condition_value(data)?;
                let course_id = opt_str("Course")?;
                if self.skill_id != "MelvorBase:Agility"
                    || course_id != self.target_id
                    || self.actions_completed == 0
                {
                    return None;
                }
                let stat_id = opt_str("Statistic").unwrap_or_default();
                let start = self
                    .starting_profile
                    .agility_course_statistics
                    .get(stat_id)
                    .and_then(|m| m.get(course_id))
                    .copied()
                    .unwrap_or(0.0)
                    .floor()
                    .max(0.0) as u64;
                let achieved = start.saturating_add(self.actions_completed);
                (achieved >= target_val).then_some((target_val, achieved))
            }
            "HuntingAnimalStatistic" => {
                let target_val = extract_condition_value(data)?;
                let animal_id = opt_str("Animal")?;
                if self.skill_id != "MelvorBase:Hunting"
                    || animal_id != self.target_id
                    || self.actions_completed == 0
                {
                    return None;
                }
                let stat_id = opt_str("Statistic").unwrap_or_default();
                let start = self
                    .starting_profile
                    .hunting_animal_statistics
                    .get(stat_id)
                    .and_then(|m| m.get(animal_id))
                    .copied()
                    .unwrap_or(0.0)
                    .floor()
                    .max(0.0) as u64;
                let achieved = start.saturating_add(self.actions_completed);
                (achieved >= target_val).then_some((target_val, achieved))
            }
            "AstrologyEventStatistic" => {
                let target_val = extract_condition_value(data)?;
                let ev_id = opt_str("Event")?;
                let run_delta = self
                    .astrology_events_triggered
                    .get(ev_id)
                    .copied()
                    .unwrap_or(0);
                if run_delta == 0 {
                    return None;
                }
                let stat_id = opt_str("Statistic").unwrap_or_default();
                let start = self
                    .starting_profile
                    .astrology_event_statistics
                    .get(stat_id)
                    .and_then(|m| m.get(ev_id))
                    .copied()
                    .unwrap_or(0.0)
                    .floor()
                    .max(0.0) as u64;
                let achieved = start.saturating_add(run_delta);
                (achieved >= target_val).then_some((target_val, achieved))
            }
            "Level" => {
                let skill_id = data
                    .get("Component")
                    .and_then(|c| c.get("Entity"))
                    .and_then(serde_json::Value::as_str)
                    .or_else(|| {
                        data.get("Experience")
                            .and_then(|e| e.get("Entity"))
                            .and_then(serde_json::Value::as_str)
                    })
                    .or_else(|| opt_str("Skill"))?;
                if skill_id != self.skill_id {
                    return None;
                }
                let req_lvl = data.get("Level").and_then(serde_json::Value::as_u64)?;
                let start_lvl = u64::from(self.starting_profile.skill_level(skill_id));
                let final_lvl = u64::from(self.working_profile.skill_level(skill_id));
                if final_lvl > start_lvl && final_lvl >= req_lvl {
                    Some((req_lvl, final_lvl))
                } else {
                    None
                }
            }
            "AgilityTechniqueLevel" => {
                if self.skill_id != "MelvorBase:Agility" {
                    return None;
                }
                let tech_id = opt_str("Technique")?;
                let req_lvl = data.get("Level").and_then(serde_json::Value::as_u64)?;
                let start_lvl = u64::from(self.starting_profile.agility_technique_level(tech_id));
                let final_lvl = u64::from(self.working_profile.agility_technique_level(tech_id));
                if final_lvl > start_lvl && final_lvl >= req_lvl {
                    Some((req_lvl, final_lvl))
                } else {
                    None
                }
            }
            "HuntingAnimalSpecies" => {
                if self.skill_id != "MelvorBase:Hunting" {
                    return None;
                }
                let target_val = extract_condition_value(data)?;
                let species_id = opt_str("Species")?;
                let run_delta = self
                    .hunting_traps_by_species
                    .get(species_id)
                    .copied()
                    .unwrap_or(0);
                if run_delta >= target_val {
                    Some((target_val, run_delta))
                } else {
                    None
                }
            }
            _ => None,
        }
    }
}

#[derive(Default)]
struct TargetMeta {
    category: Option<String>,
    subcategory: Option<String>,
    location: Option<String>,
    recipe_type: Option<String>,
    potion_group: Option<String>,
    potency: Option<String>,
    goal_categories: Vec<String>,
}

pub(crate) fn available_minor_nodes(
    constellation: &mi2_data::AstrologyConstellation,
    knowledge: f64,
) -> u32 {
    let k = knowledge.floor().max(0.0) as i64;
    constellation
        .minor_node_unlock_knowledge
        .iter()
        .filter(|&&threshold| k >= threshold)
        .count() as u32
}

fn extract_goal_amount(data: &serde_json::Map<String, serde_json::Value>) -> u64 {
    for key in [
        "MaxProgress",
        "Quantity",
        "Amount",
        "Count",
        "Target",
        "Goal",
    ] {
        if let Some(v) = data.get(key) {
            if let Some(u) = v.as_u64() {
                return u;
            }
            if let Some(f) = v.as_f64()
                && f > 0.0
            {
                return f.trunc() as u64;
            }
        }
    }
    0
}

fn extract_condition_value(data: &serde_json::Map<String, serde_json::Value>) -> Option<u64> {
    let v = data.get("Value")?;
    let val = if let Some(u) = v.as_u64() {
        u
    } else if let Some(f) = v.as_f64()
        && f > 0.0
    {
        f.trunc() as u64
    } else {
        0
    };
    (val > 0).then_some(val)
}

fn trigger_matches(
    td: &TypedData,
    ev: &TriggerEvent<'_>,
    event_entity: &str,
    rng: &mut Xoshiro256PlusPlus,
) -> bool {
    let td_short = td.kind.rsplit(':').next().unwrap_or(&td.kind);
    let ev_short = ev.kind.rsplit(':').next().unwrap_or(ev.kind);

    let data = td.data.as_object();
    let opt_str = |k: &str| {
        data.and_then(|d| d.get(k))
            .and_then(serde_json::Value::as_str)
    };
    let opt_bool = |k: &str| {
        data.and_then(|d| d.get(k))
            .and_then(serde_json::Value::as_bool)
    };
    let opt_i64 = |k: &str| {
        data.and_then(|d| d.get(k))
            .and_then(serde_json::Value::as_i64)
    };
    let opt_f64 = |k: &str| {
        data.and_then(|d| d.get(k))
            .and_then(serde_json::Value::as_f64)
    };

    // 1. Check TypeId match (`GlobalActionPerformed`, `ChancePerExperience`, or exact DLL trigger TypeId)
    let is_global_action =
        td_short == "GlobalActionPerformed" || td_short == "GlobalActionPerformedTrigger";
    let is_chance_per_xp = td_short == "ChancePerExperience";

    if is_global_action {
        let Some(is_sub) = ev.global_action_sub else {
            return false;
        };
        if let Some(req_sub) = opt_bool("IsSubAction")
            && is_sub != req_sub
        {
            return false;
        }
    } else if is_chance_per_xp {
        if ev_short != "GainExperience" {
            return false;
        }
        let Some(xp) = ev.xp_amount.filter(|&x| x > 0.0) else {
            return false;
        };
        if let Some(comp_entity) = data
            .and_then(|d| d.get("Component"))
            .and_then(|c| c.get("Entity"))
            .and_then(serde_json::Value::as_str)
            && comp_entity != event_entity
        {
            return false;
        }
        let scale = opt_f64("ScaleFactor").unwrap_or(1.0);
        if scale <= 0.0 || !roll_chance(rng, xp / scale) {
            return false;
        }
        if let Some(chance) = opt_f64("Chance")
            && !roll_chance(rng, chance)
        {
            return false;
        }
        return true;
    } else {
        if td.kind != ev.kind && td_short != ev_short {
            return false;
        }
        // Component.Entity matching (ignore EventBus; allow Bank for Inventory/Wallet triggers)
        if let Some(comp_entity) = data
            .and_then(|d| d.get("Component"))
            .and_then(|c| c.get("Entity"))
            .and_then(serde_json::Value::as_str)
            && comp_entity != "MelvorBase:EventBus"
            && !(comp_entity == "MelvorBase:Bank"
                && matches!(
                    td_short,
                    "ActionGainItem"
                        | "ActionGainCurrency"
                        | "InventoryItemsGained"
                        | "WalletCurrencyGained"
                ))
            && comp_entity != event_entity
        {
            return false;
        }
    }

    // 2. Evaluate all typed DLL trigger `Data` filters
    if let Some(req) = opt_str("Recipe")
        && ev.recipe_id != Some(req)
    {
        return false;
    }
    if let Some(req) = opt_str("Category")
        && ev.category_id != Some(req)
    {
        return false;
    }
    if let Some(req) = opt_str("Subcategory")
        && ev.subcategory_id != Some(req)
    {
        return false;
    }
    if let Some(req) = opt_str("Location")
        && ev.location_id != Some(req)
    {
        return false;
    }
    if let Some(req) = opt_str("RecipeType")
        && ev.recipe_type != Some(req)
    {
        return false;
    }
    if let Some(req) = opt_str("Item")
        && ev.item_id != Some(req)
    {
        return false;
    }
    if let Some(req) = opt_str("Product")
        && ev.product_id != Some(req)
    {
        return false;
    }
    if let Some(req) = opt_str("Currency")
        && ev.currency_id != Some(req)
    {
        return false;
    }
    if let Some(req) = opt_str("Course")
        && ev.course_id != Some(req)
    {
        return false;
    }
    if let Some(req) = opt_str("Path")
        && ev.path_id != Some(req)
    {
        return false;
    }
    if let Some(req) = opt_str("Obstacle")
        && ev.obstacle_id != Some(req)
    {
        return false;
    }
    if let Some(req) = opt_str("Constellation")
        && ev.constellation_id != Some(req)
    {
        return false;
    }
    if let Some(min_q_f) = opt_f64("MinQuantity") {
        let actual = ev.xp_amount.or_else(|| ev.quantity.map(|q| q as f64));
        if actual.is_none_or(|v| v < min_q_f) {
            return false;
        }
    }
    if let Some(max_q_f) = opt_f64("MaxQuantity") {
        let actual = ev.xp_amount.or_else(|| ev.quantity.map(|q| q as f64));
        if actual.is_none_or(|v| v > max_q_f) {
            return false;
        }
    }
    if let Some(min_steps) = opt_i64("MinRecipeSteps")
        && ev.recipe_steps.is_none_or(|s| s < min_steps)
    {
        return false;
    }
    if let Some(req_junk) = opt_bool("IsJunk")
        && ev.is_junk != Some(req_junk)
    {
        return false;
    }
    if let Some(req_broken) = opt_bool("WasBroken")
        && ev.was_broken != Some(req_broken)
    {
        return false;
    }
    if let Some(req_early) = opt_bool("WasEarly")
        && ev.was_early != Some(req_early)
    {
        return false;
    }
    if opt_bool("MustBeSuccessful") == Some(true) && ev.was_successful != Some(true) {
        return false;
    }
    if opt_bool("SuccessfulActionOnly") == Some(true) && ev.was_successful != Some(true) {
        return false;
    }
    if opt_bool("FailedActionOnly") == Some(true) && ev.was_successful != Some(false) {
        return false;
    }
    if let Some(req_inst) = opt_bool("Instant")
        && ev.instant != Some(req_inst)
    {
        return false;
    }
    if let Some(req_dd) = opt_bool("DoubleDamage")
        && ev.double_damage != Some(req_dd)
    {
        return false;
    }
    if let Some(min_dmg) = opt_i64("MinDamage")
        && ev.damage.is_none_or(|d| d < min_dmg)
    {
        return false;
    }
    if let Some(max_dmg) = opt_i64("MaxDamage")
        && ev.damage.is_none_or(|d| d > max_dmg)
    {
        return false;
    }

    // 3. Base `EventTrigger.Chance` roll (e.g., `SpikemossLeaf` `Chance: 0.1`)
    if let Some(chance) = opt_f64("Chance")
        && !roll_chance(rng, chance)
    {
        return false;
    }

    true
}

// ==================== Top-Level Dispatcher ====================

/// Simulates a single trial for any of the 15 active non-combat skills using exact formulas
/// calibrated against `GamesByMalcs.Melvor2.dll` (`docs/formula-spec.md`).
pub fn simulate_skill_trial(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &SkillActionTarget,
    cfg: &SkillSimConfig,
    rng: &mut Xoshiro256PlusPlus,
) -> SkillTrialOutcome {
    match target {
        SkillActionTarget::Woodcutting { recipe_id } => {
            gathering::simulate_woodcutting(catalog, profile, loadout, target, recipe_id, cfg, rng)
        }
        SkillActionTarget::Mining { recipe_id } => {
            gathering::simulate_mining(catalog, profile, loadout, target, recipe_id, cfg, rng)
        }
        SkillActionTarget::Fishing {
            recipe_id,
            priority_product_id,
        } => gathering::simulate_fishing(
            catalog,
            profile,
            loadout,
            target,
            recipe_id,
            priority_product_id.as_deref(),
            cfg,
            rng,
        ),
        SkillActionTarget::Artisan {
            skill_id,
            recipe_id,
            alternative_reward_mode_id,
        } => artisan::simulate_artisan(
            catalog,
            profile,
            loadout,
            target,
            skill_id,
            recipe_id,
            alternative_reward_mode_id.as_deref(),
            cfg,
            rng,
        ),
        SkillActionTarget::Cooking { recipe_id } => {
            artisan::simulate_cooking(catalog, profile, loadout, target, recipe_id, cfg, rng)
        }
        SkillActionTarget::Herblore { recipe_id } => {
            artisan::simulate_herblore(catalog, profile, loadout, target, recipe_id, cfg, rng)
        }
        SkillActionTarget::Firemaking { recipe_id } => {
            artisan::simulate_firemaking(catalog, profile, loadout, target, recipe_id, cfg, rng)
        }
        SkillActionTarget::Hunting { animal_id } => {
            hunting::simulate_hunting(catalog, profile, loadout, target, animal_id, cfg, rng)
        }
        SkillActionTarget::Agility { course_id, path_id } => agility::simulate_agility(
            catalog, profile, loadout, target, course_id, path_id, cfg, rng,
        ),
        SkillActionTarget::Thieving { recipe_id } => {
            thieving::simulate_thieving(catalog, profile, loadout, target, recipe_id, cfg, rng)
        }
        SkillActionTarget::Astrology { constellation_id } => astrology::simulate_astrology(
            catalog,
            profile,
            loadout,
            target,
            constellation_id,
            cfg,
            rng,
        ),
    }
}

#[cfg(test)]
mod xp_curve_tests {
    use super::*;

    #[test]
    fn test_all_three_xp_curves_match_formula_spec() {
        // Standard skill curve (`docs/formula-spec.md` §3.1)
        assert_eq!(standard_xp_for_level(1), 0.0);
        assert_eq!(standard_xp_for_level(2), 83.0);
        assert_eq!(standard_xp_for_level(10), 1_154.0);
        assert_eq!(standard_xp_for_level(20), 4_470.0);
        assert_eq!(standard_xp_for_level(40), 37_222.0);
        assert_eq!(standard_xp_for_level(50), 101_331.0);
        assert_eq!(standard_xp_for_level(60), 273_740.0);
        assert_eq!(standard_xp_for_level(70), 737_625.0);
        assert_eq!(standard_xp_for_level(80), 1_986_065.0);
        assert_eq!(standard_xp_for_level(90), 5_346_329.0);
        assert_eq!(standard_xp_for_level(99), 13_034_427.0);
        assert_eq!(standard_xp_for_level(100), 14_391_157.0);
        assert_eq!(standard_xp_for_level(110), 38_737_657.0);
        assert_eq!(standard_xp_for_level(120), 104_273_162.0);
        assert_eq!(standard_level_from_xp(13_034_426.9, 99), 98);
        assert_eq!(standard_level_from_xp(13_034_427.0, 99), 99);

        // Hunting Journal curve (`docs/formula-spec.md` §3.2)
        assert_eq!(hunting_journal_xp_for_level(1), 0.0);
        assert_eq!(hunting_journal_xp_for_level(2), 30.0);
        assert_eq!(hunting_journal_xp_for_level(5), 128.0);
        assert_eq!(hunting_journal_xp_for_level(10), 499.0);
        assert_eq!(hunting_journal_xp_for_level(15), 1_490.0);
        assert_eq!(hunting_journal_xp_for_level(20), 4_146.0);
        assert_eq!(hunting_journal_xp_for_level(25), 11_275.0);

        // Agility Technique curve (`docs/formula-spec.md` §3.3)
        assert_eq!(agility_technique_xp_for_level(1), 0.0);
        assert_eq!(agility_technique_xp_for_level(2), 124.0);
        assert_eq!(agility_technique_xp_for_level(5), 704.0);
        assert_eq!(agility_technique_xp_for_level(10), 3_043.0);
        assert_eq!(agility_technique_xp_for_level(20), 29_493.0);
        assert_eq!(agility_technique_xp_for_level(30), 252_356.0);
        assert_eq!(agility_technique_xp_for_level(40), 2_132_329.0);
        assert_eq!(agility_technique_xp_for_level(50), 17_994_955.0);
    }
}
