pub mod agility;
pub mod artisan;
pub mod astrology;
mod consumables;
pub(crate) mod events;
pub use events::BonusUpdate;
pub mod gathering;
pub mod hunting;
pub mod thieving;

pub use artisan::{
    compute_cooking_proficiency, compute_cooking_success_chance, compute_herblore_total_interval_ms,
};
pub use gathering::compute_fishing_interval_ms;
pub use hunting::{compute_hunting_interval_ms, compute_hunting_tracking_steps};
pub use thieving::{compute_thieving_stealth, compute_thieving_success_chance};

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
const DEFAULT_SKILL_LEVEL_CAP: u32 = mi2_data::requirements::MAX_LIVE_SKILL_LEVEL;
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
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

/// The same product may be banked through several independent skills.
pub(crate) fn earns_item_statistic(stat: &str, source: &str) -> bool {
    stat == "MelvorBase:BankItemFound" || stat.strip_suffix("ItemGained") == Some(source)
}

impl SkillActionTarget {
    pub(crate) fn default_loadout(
        &self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
    ) -> SkillLoadout {
        match self {
            Self::Hunting { animal_id } => hunting::default_loadout(catalog, profile, animal_id),
            _ => profile.loadout_for_skill(self.skill_id()),
        }
    }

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
    /// Stop after this many successful captures without a previous failed trap.
    HuntingFirstAttemptCatches(u64),
    /// Absolute journal milestones, checked after each tracking or trapping event.
    HuntingJournalLevel(u32),
    HuntingSpecies {
        species_id: String,
        count: u64,
    },
    /// Absolute boundaries for funded guild training. Check after a complete
    /// study or lap, including its loot, XP and consumable triggers.
    AstrologyKnowledge(f64),
    AstrologyObservation {
        event_id: String,
        count: u64,
    },
    AgilityTechnique {
        technique_id: String,
        level: u32,
    },
    /// Remaining progress for simultaneous, compatible active Mastery tasks.
    MasteryTasks(BTreeMap<String, u64>),
    /// Stop once total produced quantity (`items_produced + byproducts_produced`) of `item_id`
    /// reaches `quantity`.
    TargetItemQty {
        item_id: String,
        quantity: u64,
    },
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
    /// Runtime only. Long goal-directed batches can be interrupted between actions.
    #[serde(skip)]
    pub cancel_token: Option<crate::runner::SimJobToken>,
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
    /// Default local game setting. A failed grant still resolves the rest of the action.
    #[serde(default = "default_true")]
    pub stop_on_bank_full: bool,
    /// Demand calibration uses synthetic stock and has no physical inventory.
    #[serde(skip)]
    pub ignore_bank_capacity: bool,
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
    /// Evaluate `mastery_guild_hints` and `mastery_increments` in `SimRuntime::finish`.
    /// Does not affect `StopCondition::MasteryTasks`.
    #[serde(default = "default_true")]
    pub evaluate_mastery_hints: bool,
    /// Collect full `ModifierContribution` provenance and `unmodeled_modifiers`.
    /// Internal simulations, optimizers, and planners disable this for numeric-only speed.
    #[serde(default = "default_true")]
    pub collect_stat_provenance: bool,
}

impl Default for SkillSimConfig {
    fn default() -> Self {
        Self {
            cancel_token: None,
            stop_condition: StopCondition::DurationHours(1.0),
            progression_mode: ProgressionMode::Dynamic,
            max_duration_hours: DEFAULT_MAX_DURATION_HOURS,
            enforce_ingredient_stock: false,
            stop_on_bank_full: true,
            ignore_bank_capacity: false,
            stop_on_death: true,
            time_weather: None,
            skill_level_cap: DEFAULT_SKILL_LEVEL_CAP,
            ignore_unlock_requirements: false,
            evaluate_mastery_hints: true,
            collect_stat_provenance: true,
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
    BankFull,
    InvalidTarget,
    MaxDurationSafetyCap,
    Cancelled,
}

/// Complete outcome of a single active non-combat skill simulation trial.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SkillTrialOutcome {
    /// Shared health only for activities that can damage the player.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_hp: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_hunting_survey_blocked: Option<bool>,
    /// Qualifying primary catches. XP, bait and timers still use casts.
    #[serde(default)]
    pub fishing_catches: u64,
    /// Full receiver state after a Woodcutting trial, including expired stacks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_overgrowth: Option<mi2_data::profile::OvergrowthStacks>,
    /// Artisan component events only. These products never entered the bank.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub sacrificed_products: BTreeMap<String, u64>,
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
    /// Progress earned by this trial alone, including unfinished linked goals.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mastery_increments: BTreeMap<String, u64>,
    /// Auto-Eat trigger count (Agility & Thieving damage).
    pub auto_eat_triggers: u64,
    /// Total food eaten by Auto-Eat (including preserved batches).
    pub food_eaten: u64,
    /// Total food removed from inventory by Auto-Eat (after preservation).
    pub food_consumed: u64,
    /// Peak starting stock needed to fund each Auto-Eat batch before preservation.
    #[serde(default)]
    pub food_required: u64,
    /// Player death count (lethal damage leaving HP == 0).
    pub deaths: u64,
    /// `true` if a lethal hit exceeded Auto-Eat safety (`AutoEatOutcome::lethal_oneshot`).
    #[serde(default)]
    pub lethal_oneshot_warning: bool,
    /// Total damage taken (post-avoidance, across Agility & Thieving).
    pub total_damage_taken: u64,
    /// Skill failure count (Cooking burns, Hunting escapes, Agility fails, Thieving fails).
    pub failures: u64,
    /// Preservation proc count (ingredients, traps, bait, entry costs, potions).
    pub preservation_procs: u64,
    /// Actual milestone events, kept separate from ordinary successful actions.
    #[serde(default)]
    pub hunting_traps_without_fail: u64,
    #[serde(default)]
    pub hunting_traps_with_bait: u64,
    #[serde(skip)]
    pub hunting_catches: hunting::Catches,
    #[serde(default)]
    pub hunting_traps_by_species: BTreeMap<String, u64>,
    #[serde(default)]
    pub preserved_items: BTreeMap<String, u64>,
    /// Peak stock to start a preserved or unfinished step, including earlier spending.
    /// These are inventory checks, not additional amounts consumed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub preserved_cost_peaks: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub preserved_consumable_peaks: BTreeMap<String, u64>,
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
    /// Guaranteed yield of ordinary item orders, including modifiers at
    /// craft completion. Used only to carry spare supplies between quotes.
    #[serde(skip)]
    pub guaranteed_artisan_products: BTreeMap<String, u64>,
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

// Use the same rounded thresholds in both directions. A long batch checks
// these curves every action. Compute the live range once and keep the exact
// formulas for callers with a custom cap.
const TABLE_LEN: usize = mi2_data::requirements::MAX_LIVE_SKILL_LEVEL as usize + 1;
struct ExperienceCurve {
    thresholds: [f64; TABLE_LEN],
    threshold: fn(u32) -> f64,
}
impl ExperienceCurve {
    fn new(threshold: fn(u32) -> f64) -> Self {
        Self {
            thresholds: std::array::from_fn(|level| threshold(level as u32)),
            threshold,
        }
    }
    fn xp(&self, level: u32) -> f64 {
        self.thresholds
            .get(level as usize)
            .copied()
            .unwrap_or_else(|| (self.threshold)(level))
    }
    fn level(&self, xp: f64, cap: u32) -> u32 {
        if !xp.is_finite() || xp <= 0.0 || cap <= 1 {
            return 1;
        }
        let last = (cap as usize).min(TABLE_LEN - 1);
        let mut level = 1 + self.thresholds[2..=last].partition_point(|&value| value <= xp) as u32;
        if level as usize == TABLE_LEN - 1 {
            while level < cap {
                let next = (self.threshold)(level + 1);
                if !next.is_finite() || next > xp {
                    break;
                }
                level += 1;
            }
        }
        level
    }
}

fn standard_threshold(level: u32) -> f64 {
    if level <= 1 {
        return 0.0;
    }
    let base = 2.0_f64.powf(1.0 / 7.0);
    let mut xp_sum = 0.0_f64;
    let mut threshold = 0.0_f64;
    for i in 1..level {
        let Ok(exp) = i32::try_from(i) else {
            return f64::INFINITY;
        };
        xp_sum += (f64::from(i) + 300.0 * base.powi(exp)).floor();
        threshold = (0.25 * xp_sum).floor();
        if !threshold.is_finite() {
            return f64::INFINITY;
        }
    }
    threshold
}

fn hunting_journal_threshold(level: u32) -> f64 {
    if level <= 1 {
        return 0.0;
    }
    let l = f64::from(level);
    let base = 2.0_f64.powf(1.0 / 7.0);
    ((1.0 / 12.0) * (l * l - l + 100.0 * ((2.0_f64.powf(l / 3.5) - base) / (base - 1.0)))).floor()
}

fn agility_technique_threshold(level: u32) -> f64 {
    if level <= 1 {
        return 0.0;
    }
    let l = f64::from(level);
    let c = 1.0 / 3.25;
    let two_c = 2.0_f64.powf(c);
    ((1.0 / 6.0) * (l * l - l + 600.0 * ((2.0_f64.powf(l / 3.25) - two_c) / (two_c - 1.0)))).floor()
}

static STANDARD_XP: std::sync::LazyLock<ExperienceCurve> =
    std::sync::LazyLock::new(|| ExperienceCurve::new(standard_threshold));

/// Exact XP threshold in `StandardExperienceTable.Default`.
pub fn standard_xp_for_level(level: u32) -> f64 {
    STANDARD_XP.xp(level)
}

/// Level reached in `StandardExperienceTable.Default`, up to `level_cap`.
pub fn standard_level_from_xp(xp: f64, level_cap: u32) -> u32 {
    STANDARD_XP.level(xp, level_cap)
}

static JOURNAL_XP: std::sync::LazyLock<ExperienceCurve> =
    std::sync::LazyLock::new(|| ExperienceCurve::new(hunting_journal_threshold));

/// Exact XP threshold in `HuntingAnimalExperienceTable`.
pub fn hunting_journal_xp_for_level(level: u32) -> f64 {
    JOURNAL_XP.xp(level)
}

/// Level reached in `HuntingAnimalExperienceTable`, up to `level_cap`.
pub fn hunting_journal_level_from_xp(xp: f64, level_cap: u32) -> u32 {
    JOURNAL_XP.level(xp, level_cap)
}

static TECHNIQUE_XP: std::sync::LazyLock<ExperienceCurve> =
    std::sync::LazyLock::new(|| ExperienceCurve::new(agility_technique_threshold));

/// Exact XP threshold in `AgilityTechniqueExperienceTable`.
pub fn agility_technique_xp_for_level(level: u32) -> f64 {
    TECHNIQUE_XP.xp(level)
}

/// Level reached in `AgilityTechniqueExperienceTable`, up to `level_cap`.
pub fn agility_technique_level_from_xp(xp: f64, level_cap: u32) -> u32 {
    TECHNIQUE_XP.level(xp, level_cap)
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
#[inline(always)]
pub(crate) fn roll_chance(rng: &mut Xoshiro256PlusPlus, chance: f64) -> bool {
    if chance > 0.0 {
        if chance < 1.0 {
            next_double(rng) <= chance
        } else {
            chance.is_finite()
        }
    } else {
        false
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

/// Recipe and category constraints cannot change during one trial. Resolve
/// their catalog and JSON predicates once. Only monotonic counters belong
/// here, so several linked milestones on the same counter reduce to one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Counter {
    Ineligible,
    Actions,
    Successes,
    Damage,
    DoubleDamage,
    InstantCuts,
    EarlyBreaks,
    Steps,
    Skipped,
    Outputs,
    TargetQuantity,
    BaitedCatches,
    FirstAttemptCatches,
}

impl Counter {
    fn read(self, rt: &SimRuntime<'_>) -> u64 {
        match self {
            Self::Ineligible => 0,
            Self::Actions => rt.actions_completed,
            Self::Successes => rt.successful_actions,
            Self::Damage => rt.woodcutting_damage_dealt,
            Self::DoubleDamage => rt.woodcutting_double_damage_procs,
            Self::InstantCuts => rt.woodcutting_instant_cuts,
            Self::EarlyBreaks => rt.mining_early_breaks,
            Self::Steps => rt.completed_artisan_steps,
            Self::Skipped => rt.artisan_steps_skipped,
            Self::Outputs => rt.total_primary_output_qty(),
            Self::TargetQuantity => rt.stop_target_produced,
            Self::BaitedCatches => rt.hunting_traps_with_bait,
            Self::FirstAttemptCatches => rt.hunting_traps_without_fail,
        }
    }
}

pub(crate) struct SimRuntime<'a> {
    counter_goals: Option<Vec<(Counter, u64)>>,
    pub catalog: &'a GameCatalog,
    pub starting_profile: &'a PlayerProfile,
    pub working_profile: std::borrow::Cow<'a, PlayerProfile>,
    pub working_loadout: SkillLoadout,
    pub cfg: &'a SkillSimConfig,
    pub skill_id: String,
    pub target_id: String,
    // The skill, target and catalog stay fixed for the entire trial.
    target_meta: std::cell::OnceCell<TargetMeta>,

    pub duration_limit_ticks: Option<u64>,
    effective_limit_ticks: u64,
    effective_limit_reason: StopReason,
    pub elapsed_ticks: u64,
    pub actions_completed: u64,
    pub successful_actions: u64,
    pub completed_artisan_steps: u64,
    pub sacrificed_products: BTreeMap<String, u64>,
    pub sub_actions_performed: u64,

    pub items_produced: BTreeMap<String, u64>,
    pub byproducts_produced: BTreeMap<String, u64>,
    pub ingredients_consumed: BTreeMap<String, u64>,
    pub consumables_consumed: BTreeMap<String, u64>,
    pub preserved_items: BTreeMap<String, u64>,
    pub preserved_cost_peaks: BTreeMap<String, u64>,
    pub preserved_consumable_peaks: BTreeMap<String, u64>,
    pub currency_spent: BTreeMap<String, u64>,
    pub currency_gained: BTreeMap<String, u64>,
    pub xp_gained: BTreeMap<String, f64>,
    // A trial hunts one animal. Keep the same sequence of XP additions
    // for frozen stop checks, then publish the keyed result once.
    active_journal_xp_gained: f64,
    pub agility_technique_xp_gained: BTreeMap<String, f64>,
    pub astrology_knowledge_gained: BTreeMap<String, f64>,
    pub astrology_events_triggered: BTreeMap<String, u64>,
    pub astrology_bonus_events_rolled: Vec<RolledAstrologyBonusEvent>,
    pub active_astrology_bonus_event: Option<ActiveAstrologyBonusEvent>,
    pub astrology_bonus_slot_occupied: bool,
    pub active_rare_bonus_event: Option<ActiveRareBonusEvent>,
    pub rare_event_timer_ticks: u64,
    deferred_rare_tick: bool,
    pub milestones: Vec<LevelMilestone>,

    // Fine-grained counters for Mastery Guild goal hint matching
    pub woodcutting_damage_dealt: u64,
    pub woodcutting_double_damage_procs: u64,
    pub woodcutting_instant_cuts: u64,
    pub mining_early_breaks: u64,
    pub artisan_steps_skipped: u64,
    pub hunting_traps_without_fail: u64,
    pub hunting_traps_with_bait: u64,
    pub hunting_catches: hunting::Catches,
    pub hunting_traps_by_species: BTreeMap<String, u64>,

    pub failures: u64,
    pub preservation_procs: u64,
    pub doubling_procs: u64,
    pub total_damage_taken: u64,

    pub enforce_ingredients: bool,
    pub bank_stock: BTreeMap<String, u64>,
    pub capacity: Option<crate::stats::BankCapacity>,
    pub currency_stock: BTreeMap<String, u64>,

    consumers: Vec<consumables::Consumer<'a>>,
    pub bait_stock: Option<u64>,
    pub trap_stock: Option<u64>,

    pub auto_eat_state: Option<AutoEatState>,
    pub lethal_oneshot_warning: bool,
    cached_max_hp: Option<f64>,
    toolbelt_pres_cache: BTreeMap<String, f64>,
    stats_dirty: bool,
    active_skill_level: u32,
    active_skill_xp: f64,
    active_skill_next_xp: f64,
    active_skill_xp_dirty: bool,
    active_xp_gained: f64,
    stop_target_item: Option<String>,
    stop_target_produced: u64,
    stop_target_xp: Option<(String, f64, f64, StopReason)>, // (skill_id, start_xp, target_xp, reason)
    advance_calls: u64,
    pub stop_reason: Option<StopReason>,
}

fn hours_to_ticks(hours: f64) -> u64 {
    if hours.is_nan() || hours <= 0.0 {
        return 0;
    }
    if hours.is_infinite() {
        return u64::MAX;
    }
    let ticks = (hours * 3600.0 * TICKS_PER_SECOND).round();
    if !ticks.is_finite() || ticks >= u64::MAX as f64 {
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

/// Keep supply planning, AFK checks and actual item consumption in agreement
/// when a different activity reuses a skill loadout.
pub(crate) fn retain_compatible_bait(
    catalog: &GameCatalog,
    skill: &str,
    activity: &str,
    kit: &mut SkillLoadout,
) {
    if let Some(bait) = &kit.bait {
        let usable = match skill {
            "MelvorBase:Fishing" => catalog
                .items
                .get(&bait.item_id)
                .is_some_and(|item| item.capabilities.fishing_bait.is_some()),
            "MelvorBase:Hunting" => {
                catalog
                    .hunting_animals
                    .get(activity)
                    .and_then(|animal| animal.preferred_bait.as_deref())
                    == Some(bait.item_id.as_str())
            }
            _ => false,
        };
        if !usable {
            kit.bait = None;
        }
    }
}

/// Most counters are updated for the same few items every action.
/// Allocate the owned key only on first use.
#[inline]
fn accumulate<T: std::ops::AddAssign>(counts: &mut BTreeMap<String, T>, id: &str, quantity: T) {
    if let Some(value) = counts.get_mut(id) {
        *value += quantity;
    } else {
        counts.insert(id.to_owned(), quantity);
    }
}

/// Clone the resource ID and look up the starting balance only once per
/// trial. Keep zero entries so a depleted stack can never be reopened.
fn debit_stock(
    balances: &mut BTreeMap<String, u64>,
    id: &str,
    quantity: u64,
    initial: impl FnOnce() -> u64,
) {
    if let Some(balance) = balances.get_mut(id) {
        *balance = balance.saturating_sub(quantity);
    } else {
        balances.insert(id.to_owned(), initial().saturating_sub(quantity));
    }
}

fn normalize_profile<'a>(
    catalog: &GameCatalog,
    profile: &'a PlayerProfile,
    skill_id: &str,
) -> std::borrow::Cow<'a, PlayerProfile> {
    // Most frozen trials can read the normalized save directly. Copy on
    // the first correction or in-trial change, never mutate the caller.
    let mut working_profile = std::borrow::Cow::Borrowed(profile);
    for (id, progress) in &profile.skills {
        let level = progress.level.max(1);
        let min_xp = standard_xp_for_level(level);
        if progress.level != level || !progress.xp.is_finite() || progress.xp < min_xp {
            let entry = working_profile.to_mut().skills.get_mut(id).unwrap();
            entry.level = level;
            if !entry.xp.is_finite() || entry.xp < min_xp {
                entry.xp = min_xp;
            }
        }
    }
    if !profile.skills.contains_key(skill_id) {
        working_profile
            .to_mut()
            .skills
            .entry(skill_id.to_owned())
            .or_default();
    }

    for (aid, entry) in &profile.hunting_journal {
        let cap = if catalog
            .hunting_animals
            .get(aid)
            .is_some_and(|a| !a.log_to_journal)
        {
            1
        } else {
            HUNTING_JOURNAL_LEVEL_CAP
        };
        let level = entry.journal_level.clamp(1, cap);
        let min_xp = hunting_journal_xp_for_level(level);
        if entry.journal_level != level
            || !entry.journal_xp.is_finite()
            || entry.journal_xp < min_xp
        {
            let changed = working_profile
                .to_mut()
                .hunting_journal
                .get_mut(aid)
                .unwrap();
            changed.journal_level = level;
            if !changed.journal_xp.is_finite() || changed.journal_xp < min_xp {
                changed.journal_xp = min_xp;
            }
        }
    }

    for (tid, entry) in &profile.agility_techniques {
        let cap = catalog
            .agility_techniques
            .get(tid)
            .map_or(50, |t| t.level_cap.max(1));
        let level = entry.level.clamp(1, cap);
        let min_xp = agility_technique_xp_for_level(level);
        if entry.level != level || !entry.xp.is_finite() || entry.xp < min_xp {
            let changed = working_profile
                .to_mut()
                .agility_techniques
                .get_mut(tid)
                .unwrap();
            changed.level = level;
            if !changed.xp.is_finite() || changed.xp < min_xp {
                changed.xp = min_xp;
            }
        }
    }

    for (cid, entry) in &profile.astrology_constellations {
        if !entry.knowledge.is_finite() || entry.knowledge < 0.0 {
            let changed = working_profile
                .to_mut()
                .astrology_constellations
                .get_mut(cid)
                .unwrap();
            changed.knowledge = 0.0;
        }
    }

    working_profile
}

impl<'a> SimRuntime<'a> {
    pub fn new(
        catalog: &'a GameCatalog,
        profile: &'a PlayerProfile,
        loadout: &SkillLoadout,
        target: &SkillActionTarget,
        cfg: &'a SkillSimConfig,
    ) -> Self {
        Self::with_initial(catalog, profile, loadout, target, cfg, None)
    }

    fn with_initial(
        catalog: &'a GameCatalog,
        profile: &'a PlayerProfile,
        loadout: &SkillLoadout,
        target: &SkillActionTarget,
        cfg: &'a SkillSimConfig,
        shared: Option<&'a SharedInitialCache>,
    ) -> Self {
        let skill_id = target.skill_id().to_string();
        let target_id = target.target_id().to_string();
        let prepared = shared.and_then(|cache| cache.prepared.as_ref());
        let working_profile = if let Some(setup) = prepared {
            std::borrow::Cow::Borrowed(setup.corrected.as_deref().unwrap_or(profile))
        } else {
            normalize_profile(catalog, profile, &skill_id)
        };

        let enforce_ingredients = cfg.enforce_ingredient_stock
            || matches!(cfg.stop_condition, StopCondition::UntilRequiredDepleted);

        let mut working_loadout = loadout.clone();
        retain_compatible_bait(catalog, &skill_id, &target_id, &mut working_loadout);
        let consumers = consumables::prepare(
            catalog,
            &working_profile,
            &mut working_loadout,
            enforce_ingredients,
            cfg.ignore_unlock_requirements,
        );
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

        let rare_event_timer_ticks = events::timer(&working_profile, &skill_id);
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

        let safe_max_hours = if cfg.max_duration_hours.is_finite() {
            cfg.max_duration_hours.max(1.0 / 3600.0)
        } else {
            DEFAULT_MAX_DURATION_HOURS
        };
        let max_ticks = hours_to_ticks(safe_max_hours);
        let duration_limit_ticks = match cfg.stop_condition {
            StopCondition::DurationHours(h) => Some(hours_to_ticks(h)),
            _ => None,
        };
        let (effective_limit_ticks, effective_limit_reason) = match duration_limit_ticks {
            Some(t) if t <= max_ticks => (t, StopReason::DurationReached),
            _ => (max_ticks, StopReason::MaxDurationSafetyCap),
        };
        let stop_target_item = match &cfg.stop_condition {
            StopCondition::TargetItemQty { item_id, .. } => Some(item_id.clone()),
            _ => None,
        };

        // A trial touches very few of the hundreds of possible balances.
        // Only write a local balance on the first payment, including zero.
        let bank_stock = BTreeMap::new();
        let currency_stock = BTreeMap::new();
        let (active_skill_level, active_skill_xp) = working_profile
            .skills
            .get(&skill_id)
            .map_or((1, 0.0), |s| (s.level.max(1), s.xp));
        let active_skill_next_xp = if active_skill_level < cfg.skill_level_cap {
            standard_xp_for_level(active_skill_level + 1)
        } else {
            f64::INFINITY
        };
        let stop_target_xp = match &cfg.stop_condition {
            StopCondition::TargetSkillXp {
                skill_id: opt_sid,
                target_xp,
            } => {
                if !target_xp.is_finite() {
                    None
                } else {
                    let sid = opt_sid.as_deref().unwrap_or(&skill_id).to_owned();
                    let start_xp = working_profile
                        .skills
                        .get(&sid)
                        .map_or(0.0, |s| s.xp.max(standard_xp_for_level(s.level.max(1))));
                    Some((
                        sid,
                        start_xp,
                        target_xp.max(0.0),
                        StopReason::TargetXpReached,
                    ))
                }
            }
            StopCondition::TargetLevel {
                skill_id: opt_sid,
                target_level,
            } if (1..=cfg.skill_level_cap).contains(target_level) => {
                let sid = opt_sid.as_deref().unwrap_or(&skill_id).to_owned();
                let start_lvl = working_profile.skill_level(&sid);
                let start_xp = working_profile
                    .skills
                    .get(&sid)
                    .map_or(0.0, |s| s.xp.max(standard_xp_for_level(start_lvl)));
                let target_xp = if start_lvl >= *target_level {
                    0.0
                } else {
                    standard_xp_for_level(*target_level)
                };
                Some((sid, start_xp, target_xp, StopReason::TargetLevelReached))
            }
            _ => None,
        };

        let mut runtime = Self {
            counter_goals: None,
            catalog,
            starting_profile: profile,
            working_profile,
            working_loadout,
            cfg,
            skill_id,
            target_id,
            target_meta: Default::default(),
            duration_limit_ticks,
            effective_limit_ticks,
            effective_limit_reason,
            elapsed_ticks: 0,
            actions_completed: 0,
            successful_actions: 0,
            completed_artisan_steps: 0,
            sacrificed_products: BTreeMap::new(),
            sub_actions_performed: 0,
            items_produced: BTreeMap::new(),
            byproducts_produced: BTreeMap::new(),
            ingredients_consumed: BTreeMap::new(),
            consumables_consumed: BTreeMap::new(),
            preserved_items: BTreeMap::new(),
            preserved_cost_peaks: BTreeMap::new(),
            preserved_consumable_peaks: BTreeMap::new(),
            currency_spent: BTreeMap::new(),
            currency_gained: BTreeMap::new(),
            xp_gained: BTreeMap::new(),
            active_journal_xp_gained: 0.0,
            agility_technique_xp_gained: BTreeMap::new(),
            astrology_knowledge_gained: BTreeMap::new(),
            astrology_events_triggered: BTreeMap::new(),
            astrology_bonus_events_rolled: Vec::new(),
            active_astrology_bonus_event,
            astrology_bonus_slot_occupied,
            active_rare_bonus_event,
            rare_event_timer_ticks,
            deferred_rare_tick: false,
            milestones: Vec::new(),
            woodcutting_damage_dealt: 0,
            woodcutting_double_damage_procs: 0,
            woodcutting_instant_cuts: 0,
            mining_early_breaks: 0,
            artisan_steps_skipped: 0,
            hunting_traps_without_fail: 0,
            hunting_traps_with_bait: 0,
            hunting_catches: hunting::Catches::default(),
            hunting_traps_by_species: BTreeMap::new(),
            failures: 0,
            preservation_procs: 0,
            doubling_procs: 0,
            total_damage_taken: 0,
            enforce_ingredients,
            bank_stock,
            capacity: (enforce_ingredients && !cfg.ignore_bank_capacity).then(|| {
                prepared
                    .and_then(|initial| initial.bank.as_ref())
                    .cloned()
                    .unwrap_or_else(|| crate::stats::BankCapacity::new(catalog, profile))
            }),
            currency_stock,
            consumers,
            bait_stock,
            trap_stock,
            auto_eat_state: None,
            lethal_oneshot_warning: false,
            cached_max_hp: None,
            toolbelt_pres_cache: BTreeMap::new(),
            stats_dirty: true,
            active_skill_level,
            active_skill_xp,
            active_skill_next_xp,
            active_skill_xp_dirty: false,
            active_xp_gained: 0.0,
            stop_target_item,
            stop_target_produced: 0,
            stop_target_xp,
            advance_calls: 0,
            stop_reason: None,
        };
        if let StopCondition::MasteryTasks(tasks) = &cfg.stop_condition {
            // Ordinary single-product Artisan recipes have no byproducts.
            // Price thresholds can use the exact same item counter as a
            // quantity stop, including doubled rolls and modified payouts.
            // Alternate modes introduce sacrificed items and other rewards.
            let product = match target {
                SkillActionTarget::Artisan {
                    recipe_id,
                    alternative_reward_mode_id: None,
                    ..
                } => catalog.artisan_recipes.get(recipe_id).and_then(|r| {
                    match r.products.as_slice() {
                        [product] => Some(product.item_id.as_str()),
                        _ => None,
                    }
                }),
                _ => None,
            };
            runtime.counter_goals = runtime.resolve_counter_goals(tasks, product);
            if runtime
                .counter_goals
                .as_ref()
                .is_some_and(|goals| goals.iter().any(|(c, _)| *c == Counter::TargetQuantity))
            {
                runtime.stop_target_item = product.map(str::to_owned);
            }
        }
        runtime
    }

    fn resolve_counter_goals(
        &self,
        tasks: &BTreeMap<String, u64>,
        product: Option<&str>,
    ) -> Option<Vec<(Counter, u64)>> {
        let mut goals = Vec::<(Counter, u64)>::new();
        let meta = self.target_metadata();
        for (id, &n) in tasks {
            let goal = self
                .catalog
                .mastery_guild_tasks
                .get(id)?
                .goal
                .as_ref()?
                .as_object()?;
            let kind = goal.get("Type")?.as_str()?;
            let data = goal
                .get("Data")
                .and_then(serde_json::Value::as_object)
                .unwrap_or(goal);
            let (counter, n) = match (product, kind.rsplit(':').next()?) {
                (
                    _,
                    "HuntingTrapAnimal"
                    | "TrapAnimal"
                    | "TrapAnimalGoal"
                    | "HuntingTrapAnimalLocation",
                ) if self.skill_id == "MelvorBase:Hunting" => {
                    // Invalid filters and combinations still use the full
                    // species-by-attempt table and its bait exhaustion rules.
                    let field = |key: &str| data.get(key).and_then(|v| v.as_str());
                    if field("Animal").is_some_and(|id| id != self.target_id)
                        || field("Location").is_some_and(|id| Some(id) != meta.location.as_deref())
                        || field("Species").is_some_and(|id| !id.is_empty())
                    {
                        return None;
                    }
                    let enabled = |key: &str| data.get(key).and_then(|v| v.as_bool()) == Some(true);
                    let counter = match (enabled("WithoutFail"), enabled("UsingBait")) {
                        (false, false) => Counter::Actions,
                        (true, false) => Counter::FirstAttemptCatches,
                        (false, true) => Counter::BaitedCatches,
                        (true, true) => return None,
                    };
                    (counter, n)
                }
                _ if self.skill_id == "MelvorBase:Hunting" => return None,
                (Some(item), "ActionGainItemValue") => {
                    let price = &self.catalog.items.get(item)?.sells_for;
                    if price.quantity <= 0
                        || data
                            .get("Currency")
                            .and_then(|v| v.as_str())
                            .is_some_and(|s| s != price.currency_id)
                        || data
                            .get("Item")
                            .and_then(|v| v.as_str())
                            .is_some_and(|s| s != item)
                    {
                        (Counter::Ineligible, n)
                    } else {
                        (Counter::TargetQuantity, n.div_ceil(price.quantity as u64))
                    }
                }
                (Some(item), "ActionGainItem" | "GainItem" | "GainItemGoal") => {
                    if data.get("Item").and_then(|v| v.as_str()) == Some(item) {
                        (Counter::TargetQuantity, n)
                    } else {
                        (Counter::Ineligible, n)
                    }
                }
                _ => match self.recipe_counter(kind, data, meta)? {
                    Counter::Outputs if product.is_some() => (Counter::TargetQuantity, n),
                    counter => (counter, n),
                },
            };
            if let Some((_, amount)) = goals.iter_mut().find(|(c, _)| *c == counter) {
                *amount = n.max(*amount);
            } else {
                goals.push((counter, n));
            }
        }
        // A baitless continuation is valid while any non-bait goal
        // remains. Check that work first, regardless of task ID order.
        if let Some(i) = goals.iter().position(|(c, _)| *c == Counter::BaitedCatches) {
            let last = goals.len() - 1;
            goals.swap(i, last);
        }
        Some(goals)
    }

    /// A bounded reward table can use the buffered path when even every
    /// distinct drop together would fit. Count rare and currently gated
    /// drops too, because progress may change rates during the run.
    fn check_output_bound(&mut self, max_stacks: usize) {
        if self
            .capacity
            .as_ref()
            .is_some_and(|bank| bank.free_slots() >= max_stacks)
            && !self.has_triggers()
        {
            self.capacity = None;
        }
    }

    /// Ingredient and product totals may be buffered only if no stop needs
    /// their per-action state. Triggers and capacity checks have separate gates.
    fn needs_live_totals(&self) -> bool {
        matches!(self.cfg.stop_condition, StopCondition::MasteryTasks(_))
            && self.counter_goals.as_ref().is_none_or(|goals| {
                goals
                    .iter()
                    .any(|(counter, _)| *counter == Counter::Outputs)
            })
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

    #[inline]
    pub fn has_triggers(&self) -> bool {
        !self.consumers.is_empty()
            || self
                .active_astrology_bonus_event
                .as_ref()
                .is_some_and(|a| a.is_activated && a.charges_left > 0)
    }

    #[inline]
    fn skill_xp_gained(&self, skill_id: &str) -> f64 {
        let base = self.xp_gained.get(skill_id).copied().unwrap_or(0.0);
        if skill_id == self.skill_id {
            base + self.active_xp_gained
        } else {
            base
        }
    }

    #[inline]
    fn accepts_item(&mut self, item_id: &str, qty: u64) -> bool {
        if qty == 0 {
            return false;
        }
        if self
            .capacity
            .as_mut()
            .is_none_or(|bank| bank.credit(item_id, qty))
        {
            return true;
        }
        // Queue the stop. XP, consumable charges and other rolls from this
        // action are still settled before the next should_stop_now check.
        if self.cfg.stop_on_bank_full {
            self.stop_reason.get_or_insert(StopReason::BankFull);
        }
        false
    }

    #[inline]
    pub fn record_primary_item(&mut self, item_id: &str, qty: u64, rng: &mut Xoshiro256PlusPlus) {
        if self.accepts_item(item_id, qty) {
            accumulate(&mut self.items_produced, item_id, qty);
            if self.stop_target_item.as_deref() == Some(item_id) {
                self.stop_target_produced += qty;
            }
            if self.has_triggers() {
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
    }

    #[inline]
    pub fn record_byproduct(&mut self, item_id: &str, qty: u64, rng: &mut Xoshiro256PlusPlus) {
        if self.accepts_item(item_id, qty) {
            accumulate(&mut self.byproducts_produced, item_id, qty);
            if self.stop_target_item.as_deref() == Some(item_id) {
                self.stop_target_produced += qty;
            }
            if self.has_triggers() {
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
    }

    pub fn record_ingredient(&mut self, item_id: &str, qty: u64) {
        if qty > 0 {
            if let Some(bank) = &mut self.capacity {
                bank.consume(item_id, qty);
            }
            accumulate(&mut self.ingredients_consumed, item_id, qty);
        }
    }

    pub fn record_preserved_costs(
        &mut self,
        item_costs: &[(String, u64)],
        currency_costs: &[(String, u64)],
    ) {
        for (id, qty) in item_costs {
            accumulate(&mut self.preserved_items, id, *qty);
        }
        self.record_cost_peaks(item_costs, currency_costs);
    }

    pub(super) fn flush_cost_buffer(
        &mut self,
        item_costs: &[(String, u64)],
        currency_costs: &[(String, u64)],
        paid: u64,
        preserved: u64,
        peak_at_paid: Option<u64>,
    ) {
        if preserved > 0 {
            for (id, qty) in item_costs {
                accumulate(&mut self.preserved_items, id, qty.saturating_mul(preserved));
            }
        }
        if let Some(p) = peak_at_paid {
            for (costs, spent) in [
                (item_costs, &self.ingredients_consumed),
                (currency_costs, &self.currency_spent),
            ] {
                for (id, qty) in costs {
                    let needed = spent
                        .get(id)
                        .copied()
                        .unwrap_or(0)
                        .saturating_add(qty.saturating_mul(p))
                        .saturating_add(*qty);
                    if let Some(peak) = self.preserved_cost_peaks.get_mut(id) {
                        *peak = (*peak).max(needed);
                    } else {
                        self.preserved_cost_peaks.insert(id.clone(), needed);
                    }
                }
            }
        }
        if paid > 0 {
            self.pay_repeated_costs(item_costs, currency_costs, paid);
        }
    }

    pub fn record_cost_peaks(
        &mut self,
        item_costs: &[(String, u64)],
        currency_costs: &[(String, u64)],
    ) {
        for (costs, spent) in [
            (item_costs, &self.ingredients_consumed),
            (currency_costs, &self.currency_spent),
        ] {
            for (id, qty) in costs {
                let needed = spent.get(id).copied().unwrap_or(0).saturating_add(*qty);
                if let Some(peak) = self.preserved_cost_peaks.get_mut(id) {
                    *peak = (*peak).max(needed);
                } else {
                    self.preserved_cost_peaks.insert(id.clone(), needed);
                }
            }
        }
    }

    pub fn record_preserved_consumable(&mut self, id: &str) {
        self.preservation_procs += 1;
        let spent = self.consumables_consumed.get(id).copied().unwrap_or(0);
        self.record_required_consumable_peak(id, spent, 1);
    }

    pub fn record_consumable(&mut self, item_id: &str, qty: u64) {
        if qty > 0 {
            if let Some(bank) = &mut self.capacity {
                bank.consume(item_id, qty);
            }
            accumulate(&mut self.consumables_consumed, item_id, qty);
        }
    }

    pub fn record_currency_spent(&mut self, currency_id: &str, qty: u64) {
        if qty > 0 {
            accumulate(&mut self.currency_spent, currency_id, qty);
        }
    }

    pub fn record_currency_gained(
        &mut self,
        currency_id: &str,
        qty: u64,
        rng: &mut Xoshiro256PlusPlus,
    ) {
        if qty > 0 {
            accumulate(&mut self.currency_gained, currency_id, qty);
            if self.has_triggers() {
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
    }

    // Charge counts govern expiry. While an event is active its ID alone
    // determines the modifiers in a snapshot of the current action.
    fn active_bonus_ids(&self) -> (Option<&str>, Option<&str>) {
        (
            self.active_astrology_bonus_event
                .as_ref()
                .filter(|e| e.is_activated && e.charges_left > 0)
                .map(|e| e.event_id.as_str()),
            self.active_rare_bonus_event
                .as_ref()
                .filter(|e| e.is_activated && e.charges_left > 0)
                .map(|e| e.event_id.as_str()),
        )
    }

    fn apply_active_bonuses(&self, ctx: &mut ModifierContext) {
        let (astrology, rare) = self.active_bonus_ids();
        if let Some(id) = astrology {
            ctx.active_astrology_bonus_events.push(id.to_owned());
        }
        if let Some(id) = rare {
            ctx.active_rare_bonus_events.push(id.to_owned());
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
        self.apply_active_bonuses(&mut ctx);
        ctx
    }

    /// Aggregates stats against the current working profile & loadout.
    pub fn aggregate(&self, ctx: &ModifierContext) -> AggregatedStats {
        if self.cfg.collect_stat_provenance {
            aggregate_stats(
                self.catalog,
                &self.working_profile,
                &self.working_loadout,
                ctx,
            )
        } else {
            crate::stats::aggregate_stats_numeric(
                self.catalog,
                &self.working_profile,
                &self.working_loadout,
                ctx,
            )
        }
    }

    /// Numeric, scoped lookups never replace the full action breakdown.
    /// Use the same live setup and context when recalculating after a level,
    /// expiring event or depleted consumable.
    fn components<const N: usize>(
        &self,
        ctx: &ModifierContext,
        stats_type: &str,
        names: [&str; N],
    ) -> [f64; N] {
        crate::stats::component_values(
            self.catalog,
            &self.working_profile,
            &self.working_loadout,
            ctx,
            stats_type,
            names,
        )
    }

    /// Advances simulation time by `step_ticks`, respecting `DurationHours` and `max_duration_hours`.
    /// Returns `false` if advancing would cross the duration cap (setting `stop_reason` and clamping
    /// `elapsed_ticks` to the cap so an incomplete action does not finish past the boundary).
    #[cold]
    #[inline(never)]
    fn advance_rare_event_timer_slow(&mut self, step: u64) {
        // `RareEventsComponent.Tick()`: fires `TimedEventTimerFired` every 60,000 ms (3,600 ticks)
        // while `TrackedAction.IsStarted`, decrementing `ActiveRareBonusesEvent.ChargesLeft`.
        self.rare_event_timer_ticks = self.rare_event_timer_ticks.saturating_add(step);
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

    #[inline(always)]
    pub fn advance_ticks(&mut self, step_ticks: u64) -> bool {
        if let Some(t) = self.cfg.cancel_token.as_ref() {
            if (self.advance_calls & 63) == 0 && t.is_cancelled_relaxed() {
                self.stop_reason = Some(StopReason::Cancelled);
                return false;
            }
            self.advance_calls = self.advance_calls.wrapping_add(1);
        }
        let requested = step_ticks.max(1);
        let step = requested.min(
            self.effective_limit_ticks
                .saturating_sub(self.elapsed_ticks),
        );
        self.elapsed_ticks += step;
        if self.active_rare_bonus_event.is_some() {
            self.advance_rare_event_timer_slow(step);
        }
        if step < requested {
            self.stop_reason = Some(self.effective_limit_reason);
            return false;
        }
        true
    }

    /// Whole XP additions below 2^53 give the same balances one at a time
    /// or in a single payment. Include the level-changing action, then stop.
    #[inline]
    fn whole_xp_batch(&self, xp: f64, mut count: u64) -> Option<u64> {
        let whole = |v: f64| v >= 0. && v == v.trunc();
        if xp < 1. || !whole(xp) || !whole(self.active_xp_gained) {
            return None;
        }
        let mut largest = self.active_xp_gained;
        if self.cfg.progression_mode == ProgressionMode::Dynamic {
            if !whole(self.active_skill_xp) {
                return None;
            }
            largest = largest.max(self.active_skill_xp);
            if self.active_skill_level < self.cfg.skill_level_cap {
                let needed = (self.active_skill_next_xp - self.active_skill_xp) as u64;
                count = count.min(needed.div_ceil(xp as u64).max(1));
            }
        }
        (largest + count as f64 * xp < (1u64 << 53) as f64).then_some(count)
    }

    /// Advance a run of guaranteed successes with no triggers or intervening
    /// effects. Stop at the first level change so the caller rebuilds stats.
    /// Callers supply the event/stock limit and settle their own rewards.
    fn complete_fixed_actions(&mut self, limit: u64, steps: u64, interval: u64, xp: f64) -> u64 {
        debug_assert!(!self.has_triggers() && self.active_rare_bonus_event.is_none());
        let interval = interval.max(1);
        let remaining = self
            .effective_limit_ticks
            .saturating_sub(self.elapsed_ticks);
        let mut work = remaining / interval;
        if self.cfg.cancel_token.is_some() {
            work = work.min(64 - (self.advance_calls & 63));
        }
        let mut count = limit.min(work / steps);
        // Leave the last partial interval and the next cancellation poll
        // to the normal loop if no whole batch fits before the boundary.
        if count < 2 || !self.advance_ticks(interval) {
            return 0;
        }
        let mut leveled = false;
        if xp.is_finite() && xp > 0. {
            let dynamic = self.cfg.progression_mode == ProgressionMode::Dynamic;
            if let Some(actions) = self.whole_xp_batch(xp, count) {
                count = actions;
                let gain = count as f64 * xp;
                self.active_xp_gained += gain;
                if dynamic {
                    self.active_skill_xp_dirty = true;
                    self.active_skill_xp += gain;
                    leveled = self.active_skill_level < self.cfg.skill_level_cap
                        && self.active_skill_xp >= self.active_skill_next_xp;
                }
            } else if dynamic {
                // Preserve the per-action addition order for fractional XP.
                self.active_skill_xp_dirty = true;
                for n in 1..=count {
                    self.active_xp_gained += xp;
                    self.active_skill_xp += xp;
                    if self.active_skill_level < self.cfg.skill_level_cap
                        && self.active_skill_xp >= self.active_skill_next_xp
                    {
                        leveled = true;
                        count = n;
                        break;
                    }
                }
            } else {
                for _ in 0..count {
                    self.active_xp_gained += xp;
                }
            }
        }
        let work = count * steps;
        if self.cfg.cancel_token.is_some() {
            self.advance_calls = self.advance_calls.wrapping_add(work - 1);
        }
        self.elapsed_ticks += (work - 1) * interval;
        self.sub_actions_performed += work;
        self.actions_completed += count;
        self.successful_actions += count;
        if leveled {
            self.on_active_skill_level_up_slow();
        }
        count
    }

    /// Advances an action countdown matching DLL entity tick order where `Action.Tick()`
    /// executes BEFORE `RareEvents.Tick()` on the completion tick: ticks `1..=step-1` advance
    /// the rare-event timer immediately (so mid-action expiry removes modifiers before the
    /// action fires), while the completion tick's `RareEvents.Tick()` is deferred until the
    /// caller invokes [`Self::flush_deferred_rare_tick`] after `ActionTimerFiredHandler`.
    #[inline(always)]
    pub fn advance_ticks_for_action(&mut self, step_ticks: u64) -> bool {
        if self.active_rare_bonus_event.is_none() {
            return self.advance_ticks(step_ticks);
        }
        if let Some(t) = self.cfg.cancel_token.as_ref() {
            if (self.advance_calls & 63) == 0 && t.is_cancelled_relaxed() {
                self.stop_reason = Some(StopReason::Cancelled);
                return false;
            }
            self.advance_calls = self.advance_calls.wrapping_add(1);
        }
        let requested = step_ticks.max(1);
        let step = requested.min(
            self.effective_limit_ticks
                .saturating_sub(self.elapsed_ticks),
        );
        self.elapsed_ticks += step;
        if step < requested {
            self.advance_rare_event_timer_slow(step);
            self.stop_reason = Some(self.effective_limit_reason);
            return false;
        }
        if step > 1 {
            self.advance_rare_event_timer_slow(step - 1);
        }
        self.deferred_rare_tick = true;
        true
    }

    /// Flushes the 1-tick rare-event advancement deferred by [`Self::advance_ticks_for_action`]
    /// so same-tick rare-bonus expiry runs AFTER `ActionTimerFiredHandler`.
    #[inline(always)]
    pub fn flush_deferred_rare_tick(&mut self) {
        if self.deferred_rare_tick {
            self.deferred_rare_tick = false;
            if self.active_rare_bonus_event.is_some() {
                self.advance_rare_event_timer_slow(1);
            }
        }
    }

    /// Checks non-time stop conditions (`Actions`, `TargetItemQty`, `TargetSkillXp`, `TargetLevel`,
    /// or zero-duration `DurationHours`). Returns `true` if the trial should stop.
    #[inline(always)]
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
            StopCondition::TargetItemQty { quantity, .. } => {
                if self.stop_target_produced >= *quantity {
                    self.stop_reason = Some(StopReason::TargetItemReached);
                    return true;
                }
                false
            }
            StopCondition::UntilRequiredDepleted => false,
            StopCondition::MasteryTasks(_) => {
                let Some(goals) = &self.counter_goals else {
                    return self.should_stop_now_slow();
                };
                for &(counter, amount) in goals {
                    if counter.read(self) < amount {
                        // Bait is last. Only the generic predicate can
                        // diagnose depletion when no other work remains.
                        return counter == Counter::BaitedCatches
                            && !self
                                .working_loadout
                                .bait
                                .as_ref()
                                .is_some_and(|b| b.enabled)
                            && self.should_stop_now_slow();
                    }
                }
                self.stop_reason = Some(StopReason::ActionsReached);
                true
            }
            _ => self.should_stop_now_slow(),
        }
    }

    #[cold]
    #[inline(never)]
    fn should_stop_now_slow(&mut self) -> bool {
        match &self.cfg.stop_condition {
            StopCondition::HuntingJournalLevel(_)
            | StopCondition::HuntingSpecies { .. }
            | StopCondition::AstrologyKnowledge(_)
            | StopCondition::AstrologyObservation { .. }
            | StopCondition::AgilityTechnique { .. } => {
                let done = match &self.cfg.stop_condition {
                    StopCondition::HuntingJournalLevel(level) => {
                        let max_journal_lvl = if self
                            .catalog
                            .hunting_animals
                            .get(&self.target_id)
                            .is_some_and(|a| !a.log_to_journal)
                        {
                            1
                        } else {
                            HUNTING_JOURNAL_LEVEL_CAP
                        };
                        if !(1..=max_journal_lvl).contains(level) {
                            self.stop_reason = Some(StopReason::InvalidTarget);
                            return true;
                        }
                        if self.cfg.progression_mode == ProgressionMode::Dynamic {
                            self.working_profile
                                .hunting_journal
                                .get(&self.target_id)
                                .is_some_and(|entry| entry.journal_level >= *level)
                        } else {
                            let base_xp = self
                                .working_profile
                                .hunting_journal
                                .get(&self.target_id)
                                .map_or(0.0, |entry| {
                                    entry
                                        .journal_xp
                                        .max(hunting_journal_xp_for_level(entry.journal_level))
                                });
                            base_xp + self.active_journal_xp_gained
                                >= hunting_journal_xp_for_level(*level)
                        }
                    }
                    StopCondition::HuntingSpecies { species_id, count } => {
                        self.starting_profile
                            .hunting_species_statistic(hunting::TRAPPED, species_id)
                            + self
                                .hunting_traps_by_species
                                .get(species_id)
                                .copied()
                                .unwrap_or(0) as f64
                            >= *count as f64
                    }
                    StopCondition::AstrologyKnowledge(target) => {
                        if !target.is_finite() {
                            self.stop_reason = Some(StopReason::InvalidTarget);
                            return true;
                        }
                        let start = self
                            .starting_profile
                            .astrology_constellations
                            .get(&self.target_id)
                            .map_or(0., |s| {
                                if s.knowledge.is_finite() {
                                    s.knowledge.max(0.)
                                } else {
                                    0.
                                }
                            });
                        start
                            + self
                                .astrology_knowledge_gained
                                .get(&self.target_id)
                                .copied()
                                .unwrap_or(0.)
                            >= *target
                    }
                    StopCondition::AstrologyObservation { event_id, count } => {
                        self.starting_profile.astrology_event_statistic(
                            "MelvorBase:AstrologyTimesEventObserved",
                            event_id,
                        ) + self
                            .astrology_events_triggered
                            .get(event_id)
                            .copied()
                            .unwrap_or(0) as f64
                            >= *count as f64
                    }
                    StopCondition::AgilityTechnique {
                        technique_id,
                        level,
                    } => {
                        let max_tech_lvl = self
                            .catalog
                            .agility_techniques
                            .get(technique_id)
                            .map_or(50, |t| t.level_cap.max(1));
                        if !(1..=max_tech_lvl).contains(level) {
                            self.stop_reason = Some(StopReason::InvalidTarget);
                            return true;
                        }
                        if self.cfg.progression_mode == ProgressionMode::Dynamic {
                            self.working_profile
                                .agility_techniques
                                .get(technique_id)
                                .map_or(1, |entry| entry.level)
                                >= *level
                        } else {
                            let base = self
                                .working_profile
                                .agility_techniques
                                .get(technique_id)
                                .map_or(0.0, |p| p.xp.max(agility_technique_xp_for_level(p.level)));
                            base + self
                                .agility_technique_xp_gained
                                .get(technique_id)
                                .copied()
                                .unwrap_or(0.0)
                                >= agility_technique_xp_for_level(*level)
                        }
                    }
                    _ => unreachable!(),
                };
                if done {
                    self.stop_reason = Some(StopReason::ActionsReached);
                }
                done
            }
            StopCondition::MasteryTasks(tasks) => {
                self.sync_active_skill_xp();
                let meta = self.target_metadata();
                let mut done = true;
                let mut needs_bait = self.skill_id == "MelvorBase:Hunting"
                    && self
                        .catalog
                        .hunting_animals
                        .get(self.target_id.as_str())
                        .is_some_and(|animal| !hunting::preferred_bait_is_active(self, animal));
                for (id, &n) in tasks {
                    let Some(goal) = self
                        .catalog
                        .mastery_guild_tasks
                        .get(id)
                        .and_then(|t| t.goal.as_ref())
                        .and_then(|g| g.as_object())
                    else {
                        return false;
                    };
                    let kind = goal
                        .get("Type")
                        .and_then(|s| s.as_str())
                        .unwrap_or_default();
                    let data = goal.get("Data").and_then(|v| v.as_object()).unwrap_or(goal);
                    if self.goal_achieved_amount(kind, data, meta) < n {
                        done = false;
                        needs_bait &= data.get("UsingBait").and_then(serde_json::Value::as_bool)
                            == Some(true);
                        if !needs_bait {
                            return false;
                        }
                    }
                }
                // Ordinary timed hunts continue without bait. A batch with
                // only bait-required tasks remaining cannot make more progress.
                self.stop_reason = Some(if done {
                    StopReason::ActionsReached
                } else {
                    StopReason::RequiredConsumableDepleted
                });
                true
            }
            StopCondition::HuntingFirstAttemptCatches(target) => {
                if self.hunting_traps_without_fail >= *target {
                    self.stop_reason = Some(StopReason::ActionsReached);
                    return true;
                }
                false
            }
            StopCondition::TargetSkillXp { .. } => {
                if let Some((sid, start_xp, target_xp, reason)) = &self.stop_target_xp {
                    let total_xp = start_xp + self.skill_xp_gained(sid.as_str());
                    if total_xp >= *target_xp {
                        self.stop_reason = Some(*reason);
                        return true;
                    }
                    false
                } else {
                    self.stop_reason = Some(StopReason::InvalidTarget);
                    true
                }
            }
            StopCondition::TargetLevel {
                skill_id,
                target_level,
            } => {
                if !(1..=self.cfg.skill_level_cap).contains(target_level) {
                    self.stop_reason = Some(StopReason::InvalidTarget);
                    return true;
                }
                let sid = skill_id.as_deref().unwrap_or(&self.skill_id);
                let reached = match self.cfg.progression_mode {
                    ProgressionMode::Dynamic => {
                        if sid == self.skill_id {
                            self.active_skill_level >= *target_level
                        } else {
                            self.working_profile.skill_level(sid) >= *target_level
                        }
                    }
                    ProgressionMode::FrozenSnapshot => {
                        if let Some((k_sid, start_xp, target_xp, _)) = &self.stop_target_xp
                            && k_sid == sid
                        {
                            start_xp + self.skill_xp_gained(sid) >= *target_xp
                        } else {
                            let start_lvl = self.working_profile.skill_level(sid);
                            let start_xp = self
                                .working_profile
                                .skills
                                .get(sid)
                                .map_or(0.0, |s| s.xp.max(standard_xp_for_level(start_lvl)));
                            let total_xp = start_xp + self.skill_xp_gained(sid);
                            standard_level_from_xp(total_xp, self.cfg.skill_level_cap)
                                .max(start_lvl)
                                >= *target_level
                        }
                    }
                };
                if reached {
                    self.stop_reason = Some(StopReason::TargetLevelReached);
                    return true;
                }
                false
            }
            StopCondition::DurationHours(_)
            | StopCondition::Actions(_)
            | StopCondition::TargetItemQty { .. }
            | StopCondition::UntilRequiredDepleted => false,
        }
    }

    /// Awards skill XP, fires `MelvorBase:GainExperience` when positive, and in
    fn sync_active_skill_xp(&mut self) {
        if self.active_skill_xp_dirty {
            let entry = self
                .working_profile
                .to_mut()
                .skills
                .get_mut(&self.skill_id)
                .expect("active skill initialized at trial start");
            entry.xp = self.active_skill_xp;
            entry.level = self.active_skill_level;
            self.active_skill_xp_dirty = false;
        }
    }

    #[cold]
    #[inline(never)]
    fn on_active_skill_level_up_slow(&mut self) {
        let old_level = self.active_skill_level;
        let new_level =
            standard_level_from_xp(self.active_skill_xp, self.cfg.skill_level_cap).max(old_level);
        if new_level > old_level {
            self.active_skill_level = new_level;
            self.active_skill_next_xp = if new_level < self.cfg.skill_level_cap {
                standard_xp_for_level(new_level + 1)
            } else {
                f64::INFINITY
            };
            self.sync_active_skill_xp();
            let skill_name = self
                .catalog
                .skills
                .get(&self.skill_id)
                .map_or(self.skill_id.as_str(), |s| s.display_name.as_str());
            let elapsed_hours = self.elapsed_hours();
            let at_action = self.actions_completed;
            self.milestones.push(LevelMilestone {
                kind: MilestoneKind::SkillLevel,
                target_id: self.skill_id.clone(),
                label: format!("{skill_name} Lv.{new_level}"),
                old_value: old_level,
                new_value: new_level,
                elapsed_hours,
                at_action,
            });
            self.mark_stats_dirty();
        }
    }

    #[cold]
    #[inline(never)]
    fn emit_active_xp_trigger_slow(&mut self, amount: f64, rng: &mut Xoshiro256PlusPlus) {
        let sid = self.skill_id.clone();
        self.emit_trigger(
            &TriggerEvent {
                kind: "MelvorBase:GainExperience",
                entity: Some(&sid),
                xp_amount: Some(amount),
                ..Default::default()
            },
            rng,
        );
    }

    /// Awards XP directly to the active skill (`self.skill_id`), skipping skill-ID comparisons.
    #[inline(always)]
    pub fn add_active_skill_xp(&mut self, amount: f64, rng: &mut Xoshiro256PlusPlus) {
        if !amount.is_finite() || amount <= 0.0 {
            return;
        }
        self.active_xp_gained += amount;
        if self.cfg.progression_mode == ProgressionMode::Dynamic {
            self.active_skill_xp += amount;
            self.active_skill_xp_dirty = true;
            if self.active_skill_level < self.cfg.skill_level_cap
                && self.active_skill_xp >= self.active_skill_next_xp
            {
                self.on_active_skill_level_up_slow();
            }
        }
        if self.has_triggers() {
            self.emit_active_xp_trigger_slow(amount, rng);
        }
    }

    /// Awards skill XP, fires `MelvorBase:GainExperience` when positive, and in
    /// [`ProgressionMode::Dynamic`] advances skill level & marks stats dirty.
    #[allow(dead_code)]
    #[inline]
    pub fn add_skill_xp(&mut self, skill_id: &str, amount: f64, rng: &mut Xoshiro256PlusPlus) {
        if skill_id == self.skill_id {
            self.add_active_skill_xp(amount, rng);
            return;
        }
        if !amount.is_finite() || amount <= 0.0 {
            return;
        }
        accumulate(&mut self.xp_gained, skill_id, amount);
        if self.cfg.progression_mode == ProgressionMode::Dynamic {
            let entry = self
                .working_profile
                .to_mut()
                .skills
                .entry(skill_id.to_owned())
                .or_default();
            let old_level = entry.level.max(1);
            entry.xp += amount;
            let new_level = if old_level < self.cfg.skill_level_cap
                && entry.xp >= standard_xp_for_level(old_level + 1)
            {
                standard_level_from_xp(entry.xp, self.cfg.skill_level_cap).max(old_level)
            } else {
                old_level
            };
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
        if self.has_triggers() {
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
    }

    /// Validates whether `item_costs` and `currency_costs` can be paid when `enforce_ingredients` is enabled.
    #[inline(always)]
    pub fn can_afford_costs(
        &self,
        item_costs: &[(String, u64)],
        currency_costs: &[(String, u64)],
    ) -> bool {
        if !self.enforce_ingredients {
            return true;
        }
        self.can_afford_costs_slow(item_costs, currency_costs)
    }

    fn item_balance(&self, id: &str) -> u64 {
        self.bank_stock
            .get(id)
            .copied()
            .unwrap_or_else(|| self.starting_profile.owned_pool.bank_quantity(id))
    }

    fn currency_balance(&self, id: &str) -> u64 {
        self.currency_stock
            .get(id)
            .copied()
            .unwrap_or_else(|| self.starting_profile.owned_pool.currency(id).max(0) as u64)
    }

    #[cold]
    #[inline(never)]
    fn can_afford_costs_slow(
        &self,
        item_costs: &[(String, u64)],
        currency_costs: &[(String, u64)],
    ) -> bool {
        item_costs
            .iter()
            .all(|(id, qty)| self.item_balance(id) >= *qty)
            && currency_costs
                .iter()
                .all(|(id, qty)| self.currency_balance(id) >= *qty)
    }

    /// Deducts and records `item_costs` and `currency_costs` (caller checks preservation first).
    pub fn pay_costs(&mut self, item_costs: &[(String, u64)], currency_costs: &[(String, u64)]) {
        self.pay_repeated_costs(item_costs, currency_costs, 1);
    }

    #[inline]
    fn pay_repeated_costs(
        &mut self,
        item_costs: &[(String, u64)],
        currency_costs: &[(String, u64)],
        count: u64,
    ) {
        for (item_id, qty) in item_costs {
            let total = qty.saturating_mul(count);
            self.record_ingredient(item_id, total);
            if self.enforce_ingredients {
                debit_stock(&mut self.bank_stock, item_id, total, || {
                    self.starting_profile.owned_pool.bank_quantity(item_id)
                });
            }
        }
        for (curr_id, qty) in currency_costs {
            let total = qty.saturating_mul(count);
            self.record_currency_spent(curr_id, total);
            if self.enforce_ingredients {
                debit_stock(&mut self.currency_stock, curr_id, total, || {
                    self.starting_profile.owned_pool.currency(curr_id).max(0) as u64
                });
            }
        }
    }

    /// Computes modified ingredient/currency cost lists for a [`CostBundle`] given `PercentIngredientCost`.
    pub fn compute_modified_costs(
        costs: &CostBundle,
        percent_ingredient_cost: f64,
    ) -> (CostList, CostList) {
        // Apply per-line rounding first. The same resource may appear on two
        // lines, in which case the full sum must be available before the roll.
        let mut items = CostList::new();
        let mut currencies = CostList::new();
        let add = |list: &mut CostList, id: &str, base: i64| {
            let qty = ((base as f64) * (1.0 + percent_ingredient_cost))
                .trunc()
                .max(1.0) as u64;
            if let Some((_, total)) = list.iter_mut().find(|(k, _)| k == id) {
                *total = total.saturating_add(qty);
            } else {
                list.push((id.to_owned(), qty));
            }
        };
        for line in &costs.items {
            add(&mut items, &line.item_id, line.quantity);
        }
        for line in &costs.currencies {
            add(&mut currencies, &line.currency_id, line.quantity);
        }
        (items, currencies)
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
        let [val] = self.components(&ctx, "MelvorBase:Toolbelt", ["PreservationChance"]);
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
        self.apply_active_bonuses(&mut ctx);
        let max_hp = crate::stats::compute_player_max_hp(
            self.catalog,
            &self.working_profile,
            &self.working_loadout,
            &ctx,
        );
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
        self.auto_eat_state = Some(AutoEatState::new(
            self.starting_profile.starting_hp(max_hp),
            food_remaining,
        ));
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
        let prev_consumed = ae.total_food_consumed;
        let outcome = ae.apply_damage_with_roll(actual_dmg, &ae_cfg, |p| roll_chance(rng, p));
        let newly_consumed = ae.total_food_consumed.saturating_sub(prev_consumed);
        let food_remaining = ae.food_remaining;
        if outcome.lethal_oneshot {
            self.lethal_oneshot_warning = true;
        }
        let died = !outcome.survived;
        if died {
            // Reset HP to Max on death matching `PlayerComponent.OnDeath` / `AgilityActionComponent`
            ae.current_hp = ae_cfg.max_hp;
        }

        // Debit consumed finite food from live BankCapacity BEFORE disabling the exhausted slot,
        // so freeing the last food stack immediately opens a bank slot for subsequent drops.
        if newly_consumed > 0
            && let Some(food_id) = self
                .working_loadout
                .food
                .as_ref()
                .filter(|f| f.enabled && f.depletion_mode == DepletionMode::Deplete)
                .map(|f| f.item_id.as_str())
            && let Some(bank) = &mut self.capacity
        {
            bank.consume(food_id, newly_consumed);
        }

        // Remove food passive bonuses immediately if finite food stock hits 0 (`docs/formula-spec.md` §4.2).
        if outcome.food_exhausted
            && food_remaining == 0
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
        self.flush_deferred_rare_tick();
        if self.active_xp_gained > 0.0 {
            accumulate(&mut self.xp_gained, &self.skill_id, self.active_xp_gained);
            self.active_xp_gained = 0.0;
        }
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

        // Only goal hints read this trial-local discovery history. Paid
        // replay credits the reported catches and drops on its own ledger.
        if self.cfg.evaluate_mastery_hints && self.skill_id == "MelvorBase:Hunting" {
            if !self.hunting_traps_by_species.is_empty() {
                hunting::credit_species(
                    self.working_profile.to_mut(),
                    &self.hunting_traps_by_species,
                );
            }
            for (id, &n) in self.items_produced.iter().chain(&self.byproducts_produced) {
                if hunting::is_collectable(self.catalog, id) {
                    hunting::credit_found(self.working_profile.to_mut(), id, n);
                }
            }
        }
        let mut mastery_increments = BTreeMap::new();
        let mastery_guild_hints = if self.cfg.evaluate_mastery_hints {
            self.evaluate_mastery_guild_hints(&mut mastery_increments)
        } else {
            Vec::new()
        };

        let mut final_skill_levels = BTreeMap::new();
        for (sid, prog) in &self.working_profile.skills {
            final_skill_levels.insert(sid.clone(), prog.level.max(1));
        }
        if self.active_skill_xp_dirty || self.cfg.progression_mode == ProgressionMode::Dynamic {
            final_skill_levels.insert(self.skill_id.clone(), self.active_skill_level.max(1));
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
            final_hp: self.auto_eat_state.as_ref().map(|ae| ae.current_hp),
            final_hunting_survey_blocked: None,
            fishing_catches: if self.skill_id == "MelvorBase:Fishing" {
                self.successful_actions
            } else {
                0
            },
            sacrificed_products: self.sacrificed_products,
            final_overgrowth: None,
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
            hunting_journal_xp_gained: BTreeMap::new(),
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
            mastery_increments,
            auto_eat_triggers,
            food_eaten,
            food_consumed,
            food_required: self
                .auto_eat_state
                .as_ref()
                .map_or(0, |ae| ae.food_required),
            deaths,
            lethal_oneshot_warning: self.lethal_oneshot_warning,
            total_damage_taken: self.total_damage_taken,
            failures: self.failures,
            preservation_procs: self.preservation_procs,
            hunting_traps_without_fail: self.hunting_traps_without_fail,
            hunting_traps_with_bait: self.hunting_traps_with_bait,
            hunting_catches: self.hunting_catches,
            hunting_traps_by_species: self.hunting_traps_by_species,
            preserved_items: self.preserved_items,
            preserved_cost_peaks: self.preserved_cost_peaks,
            preserved_consumable_peaks: self.preserved_consumable_peaks,
            doubling_procs: self.doubling_procs,
            woodcutting_damage_dealt: self.woodcutting_damage_dealt,
            woodcutting_instant_cuts: self.woodcutting_instant_cuts,
            mining_early_breaks: self.mining_early_breaks,
            artisan_steps_skipped: self.artisan_steps_skipped,
            guaranteed_artisan_products: BTreeMap::new(),
            final_stats,
        }
    }

    /// Resolves current target's category, subcategory, location, recipe_type, potion_group, potency.
    fn target_metadata(&self) -> &TargetMeta {
        self.target_meta
            .get_or_init(|| self.resolve_target_metadata())
    }

    fn resolve_target_metadata(&self) -> TargetMeta {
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
    fn evaluate_mastery_guild_hints(
        &self,
        increments: &mut BTreeMap<String, u64>,
    ) -> Vec<MasteryGuildTaskHint> {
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
                    let achieved = self.goal_achieved_amount(kind, data, meta);
                    if achieved > 0 && task.skill_id.as_deref() == Some(&self.skill_id) {
                        increments.insert(task.id.clone(), achieved);
                    }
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
        self.items_produced
            .values()
            .chain(self.sacrificed_products.values())
            .copied()
            .sum()
    }

    fn recipe_counter(
        &self,
        kind: &str,
        data: &serde_json::Map<String, serde_json::Value>,
        meta: &TargetMeta,
    ) -> Option<Counter> {
        let short = kind.rsplit(':').next().unwrap_or(kind);
        let opt_str = |k: &str| data.get(k).and_then(serde_json::Value::as_str);

        let recipe_ok = |key: &str| opt_str(key).is_none_or(|t| t == self.target_id);
        let cat_ok = || opt_str("Category").is_none_or(|c| meta.category.as_deref() == Some(c));
        let sub_ok =
            || opt_str("Subcategory").is_none_or(|s| meta.subcategory.as_deref() == Some(s));
        let loc_ok = || opt_str("Location").is_none_or(|l| meta.location.as_deref() == Some(l));
        let potency_ok = || opt_str("Potency").is_none_or(|p| meta.potency.as_deref() == Some(p));

        Some(match short {
            "WoodcuttingCutTree" | "CutTree" | "CutTreeGoal" => {
                if self.skill_id == "MelvorBase:Woodcutting"
                    && recipe_ok("Recipe")
                    && recipe_ok("Tree")
                {
                    Counter::Actions
                } else {
                    Counter::Ineligible
                }
            }
            "WoodcuttingDamageTree" | "DamageTree" | "DamageTreeGoal" => {
                if self.skill_id == "MelvorBase:Woodcutting"
                    && recipe_ok("Recipe")
                    && recipe_ok("Tree")
                {
                    Counter::Damage
                } else {
                    Counter::Ineligible
                }
            }
            "WoodcuttingDealDoubleDamage" => {
                if self.skill_id == "MelvorBase:Woodcutting" && recipe_ok("Recipe") {
                    Counter::DoubleDamage
                } else {
                    Counter::Ineligible
                }
            }
            "WoodcuttingInstantCut" => {
                if self.skill_id == "MelvorBase:Woodcutting" && recipe_ok("Recipe") {
                    Counter::InstantCuts
                } else {
                    Counter::Ineligible
                }
            }
            "MiningMineRock" | "MineRock" | "MineRockGoal" => {
                if self.skill_id == "MelvorBase:Mining"
                    && recipe_ok("Recipe")
                    && recipe_ok("Rock")
                    && cat_ok()
                {
                    Counter::Actions
                } else {
                    Counter::Ineligible
                }
            }
            "MiningEarlyBreak" => {
                if self.skill_id == "MelvorBase:Mining" && recipe_ok("Recipe") && cat_ok() {
                    Counter::EarlyBreaks
                } else {
                    Counter::Ineligible
                }
            }
            "FishingFishRecipe" | "FishRecipe" | "FishRecipeGoal" => {
                if self.skill_id == "MelvorBase:Fishing" && recipe_ok("Recipe") {
                    Counter::Successes
                } else {
                    Counter::Ineligible
                }
            }
            "ArtisanCreateRecipe" | "CreateRecipe" | "CreateRecipeGoal" => {
                if recipe_ok("Recipe") && cat_ok() && sub_ok() {
                    let use_qty = data
                        .get("UseOutputQuantity")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false);
                    if use_qty {
                        Counter::Outputs
                    } else {
                        Counter::Actions
                    }
                } else {
                    Counter::Ineligible
                }
            }
            "ArtisanCreateRecipeGoalCategory" => {
                if let Some(gc) = opt_str("GoalCategory")
                    && meta.goal_categories.iter().any(|c| c == gc)
                {
                    Counter::Outputs
                } else {
                    Counter::Ineligible
                }
            }
            "ArtisanCompleteStep" | "CompleteStep" | "CompleteStepGoal" => {
                if recipe_ok("Recipe") && cat_ok() && sub_ok() {
                    Counter::Steps
                } else {
                    Counter::Ineligible
                }
            }
            "ArtisanSkipStep" => {
                if recipe_ok("Recipe") && cat_ok() && sub_ok() {
                    Counter::Skipped
                } else {
                    Counter::Ineligible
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
                        Counter::Outputs
                    } else {
                        Counter::Successes
                    }
                } else {
                    Counter::Ineligible
                }
            }
            "FiremakingBurnRecipe" => {
                if self.skill_id == "MelvorBase:Firemaking" && recipe_ok("Recipe") {
                    Counter::Actions
                } else {
                    Counter::Ineligible
                }
            }
            "HerbloreBrewPotionTimes" | "BrewPotionTimes" | "BrewPotionTimesGoal" => {
                if self.skill_id == "MelvorBase:Herblore" && recipe_ok("Recipe") {
                    Counter::Actions
                } else {
                    Counter::Ineligible
                }
            }
            "HerbloreBrewPotionCategory" => {
                if self.skill_id == "MelvorBase:Herblore" && cat_ok() && potency_ok() {
                    Counter::Outputs
                } else {
                    Counter::Ineligible
                }
            }
            "HerbloreBrewPotionGroup" => {
                let group_ok =
                    opt_str("PotionGroup").is_none_or(|g| meta.potion_group.as_deref() == Some(g));
                if self.skill_id == "MelvorBase:Herblore" && group_ok && potency_ok() {
                    Counter::Outputs
                } else {
                    Counter::Ineligible
                }
            }
            "ThievingPickpocketTarget" | "PickpocketTarget" | "PickpocketTargetGoal" => {
                if self.skill_id == "MelvorBase:Thieving"
                    && recipe_ok("Target")
                    && recipe_ok("Recipe")
                {
                    Counter::Actions
                } else {
                    Counter::Ineligible
                }
            }
            "ThievingPickpocketTargetType" => {
                let type_ok =
                    opt_str("TargetType").is_none_or(|t| meta.recipe_type.as_deref() == Some(t));
                if self.skill_id == "MelvorBase:Thieving" && type_ok && loc_ok() {
                    Counter::Actions
                } else {
                    Counter::Ineligible
                }
            }
            "AgilityCompleteCourse" | "CompleteCourse" | "CompleteCourseGoal" => {
                if self.skill_id == "MelvorBase:Agility" && recipe_ok("Course") {
                    Counter::Actions
                } else {
                    Counter::Ineligible
                }
            }
            "AstrologyStudyConstellation" | "StudyConstellation" | "StudyConstellationGoal" => {
                if self.skill_id == "MelvorBase:Astrology" && recipe_ok("Constellation") {
                    Counter::Actions
                } else {
                    Counter::Ineligible
                }
            }
            _ => return None,
        })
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
        let loc_ok = || opt_str("Location").is_none_or(|l| meta.location.as_deref() == Some(l));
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
                    .chain(&self.sacrificed_products)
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
            "HuntingTrapAnimal" | "TrapAnimal" | "TrapAnimalGoal" | "HuntingTrapAnimalLocation" => {
                if self.skill_id != "MelvorBase:Hunting" || !recipe_ok("Animal") || !loc_ok() {
                    return 0;
                }
                self.hunting_catches.qualifying(
                    opt_str("Species").filter(|s| !s.is_empty()),
                    data.get("WithoutFail")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                    data.get("UsingBait")
                        .and_then(serde_json::Value::as_bool)
                        .unwrap_or(false),
                )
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
            "ExperienceGoal" => self.skill_xp_gained(&self.skill_id).floor().max(0.0) as u64,
            _ => self
                .recipe_counter(kind, data, meta)
                .map_or(0, |counter| counter.read(self)),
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
                let stat_id = opt_str("Statistic")?;
                if !earns_item_statistic(stat_id, &self.skill_id) {
                    return None;
                }
                let run_delta = self.total_produced(item_id);
                if run_delta == 0 {
                    return None;
                }
                let start = self
                    .starting_profile
                    .item_statistic(stat_id, item_id)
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
                let final_lvl = u64::from(self.active_skill_level);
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
            "AgilityNumTechniquesLevel" => {
                if self.skill_id != "MelvorBase:Agility" {
                    return None;
                }
                let req_count = data.get("NumTechniques").and_then(|v| {
                    v.as_u64().or_else(|| {
                        v.as_f64()
                            .filter(|f| f.is_finite() && *f >= 0.0)
                            .map(|f| f as u64)
                    })
                })?;
                let req_lvl = data
                    .get("Level")
                    .and_then(|v| {
                        v.as_u64().or_else(|| {
                            v.as_f64()
                                .filter(|f| f.is_finite() && *f >= 0.0)
                                .map(|f| f as u64)
                        })
                    })
                    .and_then(|v| u32::try_from(v).ok())?;
                let count_at = |profile: &PlayerProfile| -> u64 {
                    if !self.catalog.agility_techniques.is_empty() {
                        self.catalog
                            .agility_techniques
                            .keys()
                            .filter(|tid| profile.agility_technique_level(tid) >= req_lvl)
                            .count() as u64
                    } else {
                        profile
                            .agility_techniques
                            .values()
                            .filter(|t| t.level >= req_lvl)
                            .count() as u64
                    }
                };
                let start_count = count_at(self.starting_profile);
                let final_count = count_at(&self.working_profile);
                (start_count < req_count && final_count >= req_count)
                    .then_some((req_count, final_count))
            }
            _ if self.skill_id == "MelvorBase:Hunting" => {
                let (start, threshold) =
                    hunting::journal_condition(self.starting_profile, short, data)?;
                let (final_count, _) =
                    hunting::journal_condition(&self.working_profile, short, data)?;
                (start < threshold && final_count >= threshold).then_some((threshold, final_count))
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

pub(super) struct RequiredAccessTracker {
    // (item_id, min_quantity, consumed_before, met_before)
    items: Vec<(String, u64, u64, bool)>,
}

impl RequiredAccessTracker {
    pub(super) fn empty() -> Self {
        Self { items: Vec::new() }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    #[inline]
    pub(super) fn snapshot_before(&mut self, rt: &SimRuntime<'_>) {
        if self.items.is_empty() {
            return;
        }
        for (item_id, min_q, before, met_before) in &mut self.items {
            *before = rt.consumables_consumed.get(item_id).copied().unwrap_or(0);
            *met_before = rt.consumer_meets_min(item_id, *min_q);
        }
    }

    #[inline]
    pub(super) fn record_after(&self, rt: &mut SimRuntime<'_>) {
        if self.items.is_empty() {
            return;
        }
        for (item_id, min_q, before, met_before) in &self.items {
            if *met_before {
                let after = rt.consumables_consumed.get(item_id).copied().unwrap_or(0);
                if *min_q > 1 || after == *before {
                    rt.record_required_consumable_peak(item_id, *before, *min_q);
                }
            }
        }
    }
}

fn requirements_contain_loadout_gate(reqs: &[mi2_data::requirements::Requirement]) -> bool {
    use mi2_data::requirements::RequirementKind;
    reqs.iter().any(|r| {
        matches!(
            r.kind,
            RequirementKind::ToolbeltItemEquipped { .. }
                | RequirementKind::EquipmentItemEquipped { .. }
                | RequirementKind::CharacterUsingCombatStyle { .. }
        )
    })
}

impl SimRuntime<'_> {
    fn sync_working_loadout_into_profile(&mut self) {
        let loadout_is_empty = self.working_loadout.toolbelt.is_empty()
            && self.working_loadout.potion.is_none()
            && self.working_loadout.extra_consumables.is_empty()
            && self.working_loadout.equipment.is_empty()
            && self.working_loadout.attack_stance.is_none();
        if loadout_is_empty
            && !self
                .working_profile
                .skill_loadouts
                .contains_key(&self.skill_id)
        {
            return;
        }
        if self.working_profile.skill_loadouts.get(&self.skill_id) != Some(&self.working_loadout) {
            self.working_profile
                .to_mut()
                .skill_loadouts
                .insert(self.skill_id.clone(), self.working_loadout.clone());
        }
    }

    pub(super) fn entry_unlocked_slice(
        &mut self,
        reqs: &[mi2_data::requirements::Requirement],
    ) -> bool {
        if self.cfg.ignore_unlock_requirements {
            return true;
        }
        if !reqs.is_empty() {
            self.sync_active_skill_xp();
        }
        if requirements_contain_loadout_gate(reqs) {
            self.sync_working_loadout_into_profile();
        }
        mi2_data::requirements::evaluate_requirements(reqs, &self.working_profile, self.catalog)
            .is_unlocked()
    }

    /// Tracks active required `ToolbeltItemEquipped` access consumables for this skill so
    /// multi-unit stacks update `working_loadout` on crossing `min - 1`, `is_stats_dirty()`
    /// stops cleanly with `StopReason::RequiredConsumableDepleted`, and startup/preserved-use
    /// peaks are recorded accurately across batches.
    pub(super) fn track_required_access(
        &mut self,
        groups: &[&[mi2_data::requirements::Requirement]],
    ) -> RequiredAccessTracker {
        use mi2_data::requirements::{
            Requirement, RequirementKind, evaluate_requirements, partition_condition_group,
        };
        if self.cfg.ignore_unlock_requirements || self.consumers.is_empty() {
            return RequiredAccessTracker::empty();
        }
        let skill_id = self.skill_id.clone();
        let has_candidate = groups.iter().any(|reqs| {
            reqs.iter().any(|r| {
                matches!(
                    &r.kind,
                    RequirementKind::ToolbeltItemEquipped {
                        skill_id: s,
                        item_id,
                        ..
                    } if s == &skill_id && self.has_active_consumer(item_id)
                )
            })
        });
        if !has_candidate {
            return RequiredAccessTracker::empty();
        }
        self.sync_working_loadout_into_profile();
        let mut by_item: BTreeMap<String, u64> = BTreeMap::new();
        for reqs in groups {
            if reqs.is_empty() {
                continue;
            }
            let (and_entries, or_groups) = partition_condition_group(reqs);
            let mut record = |req: &Requirement| {
                if let RequirementKind::ToolbeltItemEquipped {
                    skill_id: s,
                    item_id,
                    quantity,
                } = &req.kind
                    && s == &skill_id
                    && self.has_active_consumer(item_id)
                {
                    let min_q = u64::from((*quantity).max(1));
                    by_item
                        .entry(item_id.clone())
                        .and_modify(|v| *v = (*v).max(min_q))
                        .or_insert(min_q);
                }
            };
            for req in and_entries {
                record(req);
            }
            for or_group in or_groups {
                let permanently_met = or_group.iter().any(|r| {
                    let is_active_consumer = matches!(
                        &r.kind,
                        RequirementKind::ToolbeltItemEquipped {
                            skill_id: s,
                            item_id,
                            ..
                        } if s == &skill_id && self.has_active_consumer(item_id)
                    );
                    !is_active_consumer
                        && evaluate_requirements(
                            std::slice::from_ref(r),
                            &self.working_profile,
                            self.catalog,
                        )
                        .is_unlocked()
                });
                if !permanently_met {
                    for req in or_group {
                        record(req);
                    }
                }
            }
        }
        let mut items = Vec::with_capacity(by_item.len());
        for (item_id, min_q) in by_item {
            self.set_consumable_min_required(&item_id, min_q);
            items.push((item_id, min_q, 0, false));
        }
        RequiredAccessTracker { items }
    }
}

/// Immutable initial skill stats cache shared across independent seeds inside one `SkillTrials`.
#[derive(Default)]
pub(crate) struct SharedInitialCache {
    stats: std::sync::OnceLock<std::sync::Arc<dyn std::any::Any + Send + Sync>>,
    wood_rolls: Option<std::sync::Arc<gathering::WoodRolls>>,
    // Only SkillTrials binds every seed to the same immutable profile.
    // Chain caches may vary inventory, so they leave this unset.
    prepared: Option<PreparedTrial>,
}
struct PreparedTrial {
    corrected: Option<Box<PlayerProfile>>,
    bank: Option<crate::stats::BankCapacity>,
}

impl SharedInitialCache {
    pub(crate) fn with_wood_rolls(
        wood_rolls: Option<std::sync::Arc<gathering::WoodRolls>>,
    ) -> Self {
        Self {
            wood_rolls,
            ..Default::default()
        }
    }

    pub(super) fn get_or_init<T: Send + Sync + 'static>(
        &self,
        build: impl FnOnce() -> T,
    ) -> std::sync::Arc<T> {
        let cell = self.stats.get_or_init(|| std::sync::Arc::new(build()));
        std::sync::Arc::clone(cell)
            .downcast::<T>()
            .expect("SkillTrials SharedInitialCache type mismatch")
    }
}

/// Independent seeds for one immutable set of trial inputs. The group
/// cannot outlive or be rebound to a different profile, setup or target.
pub(crate) struct SkillTrials<'a> {
    catalog: &'a GameCatalog,
    profile: &'a PlayerProfile,
    setup: SkillLoadout,
    target: &'a SkillActionTarget,
    cfg: SkillSimConfig,
    hunting: hunting::SharedStats,
    initial: SharedInitialCache,
}

impl<'a> SkillTrials<'a> {
    pub(crate) fn new(
        catalog: &'a GameCatalog,
        profile: &'a PlayerProfile,
        setup: SkillLoadout,
        target: &'a SkillActionTarget,
        cfg: SkillSimConfig,
    ) -> Self {
        let corrected = match normalize_profile(catalog, profile, target.skill_id()) {
            std::borrow::Cow::Borrowed(_) => None,
            std::borrow::Cow::Owned(profile) => Some(Box::new(profile)),
        };
        let bank = (!cfg.ignore_bank_capacity
            && (cfg.enforce_ingredient_stock
                || matches!(cfg.stop_condition, StopCondition::UntilRequiredDepleted)))
        .then(|| crate::stats::BankCapacity::new(catalog, profile));
        Self {
            catalog,
            profile,
            setup,
            target,
            cfg,
            hunting: hunting::SharedStats::for_trials(),
            initial: SharedInitialCache {
                prepared: Some(PreparedTrial { corrected, bank }),
                ..Default::default()
            },
        }
    }

    /// One independent calibration seed. Only completion, deaths and
    /// consumption are observed. Never use this result to credit loot or
    /// continue a random stream on the ledger.
    pub(crate) fn measure_demand(&self, seed: u64) -> SkillTrialOutcome {
        use rand_core::SeedableRng;
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
        if self.cfg.ignore_bank_capacity
            && !self.cfg.evaluate_mastery_hints
            && self.cfg.progression_mode == ProgressionMode::Dynamic
            && matches!(self.cfg.stop_condition, StopCondition::TargetLevel { .. })
            && let SkillActionTarget::Thieving { recipe_id } = self.target
        {
            return thieving::simulate_thieving::<true>(
                self.catalog,
                self.profile,
                &self.setup,
                self.target,
                recipe_id,
                &self.cfg,
                &mut rng,
                Some(&self.initial),
            );
        }
        self.run(&mut rng)
    }

    pub(crate) fn run(&self, rng: &mut Xoshiro256PlusPlus) -> SkillTrialOutcome {
        dispatch_skill_trial(
            self.catalog,
            self.profile,
            &self.setup,
            self.target,
            &self.cfg,
            rng,
            Some(&self.hunting),
            Some(&self.initial),
        )
    }
}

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
    dispatch_skill_trial(catalog, profile, loadout, target, cfg, rng, None, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn dispatch_skill_trial(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    target: &SkillActionTarget,
    cfg: &SkillSimConfig,
    rng: &mut Xoshiro256PlusPlus,
    hunting_shared: Option<&hunting::SharedStats>,
    initial_shared: Option<&SharedInitialCache>,
) -> SkillTrialOutcome {
    match target {
        SkillActionTarget::Woodcutting { recipe_id } => gathering::simulate_woodcutting(
            catalog,
            profile,
            loadout,
            target,
            recipe_id,
            cfg,
            rng,
            initial_shared,
        ),
        SkillActionTarget::Mining { recipe_id } => gathering::simulate_mining(
            catalog,
            profile,
            loadout,
            target,
            recipe_id,
            cfg,
            rng,
            initial_shared,
        ),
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
            initial_shared,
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
            initial_shared,
        ),
        SkillActionTarget::Cooking { recipe_id } => artisan::simulate_cooking(
            catalog,
            profile,
            loadout,
            target,
            recipe_id,
            cfg,
            rng,
            None,
            initial_shared,
        ),
        SkillActionTarget::Herblore { recipe_id } => artisan::simulate_herblore(
            catalog,
            profile,
            loadout,
            target,
            recipe_id,
            cfg,
            rng,
            initial_shared,
        ),
        SkillActionTarget::Firemaking { recipe_id } => artisan::simulate_firemaking(
            catalog,
            profile,
            loadout,
            target,
            recipe_id,
            cfg,
            rng,
            initial_shared,
        ),
        SkillActionTarget::Hunting { .. } => hunting::simulate_hunting(
            catalog,
            profile,
            loadout,
            target,
            cfg,
            rng,
            hunting_shared,
            initial_shared,
        ),
        SkillActionTarget::Agility { course_id, path_id } => agility::simulate_agility(
            catalog,
            profile,
            loadout,
            target,
            course_id,
            path_id,
            cfg,
            rng,
            initial_shared,
        ),
        SkillActionTarget::Thieving { recipe_id } => thieving::simulate_thieving::<false>(
            catalog,
            profile,
            loadout,
            target,
            recipe_id,
            cfg,
            rng,
            initial_shared,
        ),
        SkillActionTarget::Astrology { constellation_id } => astrology::simulate_astrology(
            catalog,
            profile,
            loadout,
            target,
            constellation_id,
            cfg,
            None,
            rng,
            initial_shared,
        ),
    }
}

/// Run complete Astrology study actions until the requested cumulative Knowledge is reached,
/// normalizing consumables to `Deplete` with bank stock and honoring `cancel_token`.
pub fn simulate_astrology_to_knowledge_with_token(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    constellation_id: &str,
    target_knowledge: f64,
    max_duration_hours: f64,
    rng: &mut Xoshiro256PlusPlus,
    cancel_token: Option<&crate::runner::SimJobToken>,
) -> SkillTrialOutcome {
    let target = SkillActionTarget::Astrology {
        constellation_id: constellation_id.to_string(),
    };
    let mut loadout = profile.loadout_for_skill(target.skill_id());
    for slot in [
        loadout.food.as_mut(),
        loadout.potion.as_mut(),
        loadout.bait.as_mut(),
        loadout.trap.as_mut(),
        loadout.ammo.as_mut(),
    ]
    .into_iter()
    .flatten()
    .chain(loadout.extra_consumables.values_mut())
    {
        slot.depletion_mode = DepletionMode::Deplete;
        slot.quantity_override = None;
    }
    let cfg = SkillSimConfig {
        cancel_token: cancel_token.cloned(),
        stop_condition: StopCondition::DurationHours(max_duration_hours),
        max_duration_hours,
        enforce_ingredient_stock: true,
        time_weather: Some(profile.time_weather.clone()),
        ..SkillSimConfig::default()
    };
    astrology::simulate_astrology(
        catalog,
        profile,
        &loadout,
        &target,
        constellation_id,
        &cfg,
        Some(target_knowledge),
        rng,
        None,
    )
}

#[test]
fn fixed_crafts_match_each_xp_addition_through_level_changes() {
    let catalog = GameCatalog::default();
    let profile = PlayerProfile::default();
    let loadout = SkillLoadout::default();
    let target = SkillActionTarget::Artisan {
        skill_id: "MelvorBase:Crafting".into(),
        recipe_id: "thread".into(),
        alternative_reward_mode_id: None,
    };
    for progression_mode in [ProgressionMode::Dynamic, ProgressionMode::FrozenSnapshot] {
        for cap in [1, 99] {
            let cfg = SkillSimConfig {
                skill_level_cap: cap,
                progression_mode,
                ..Default::default()
            };
            for start in [0., 0.5, 81., 82., 120., (1u64 << 53) as f64 - 8.] {
                for earned in [0., 0.3, (1u64 << 53) as f64 - 4.] {
                    for xp in [0., 1., 2., 4.23, 1000.] {
                        let mut rt = SimRuntime::new(&catalog, &profile, &loadout, &target, &cfg);
                        rt.active_skill_xp = start;
                        rt.active_xp_gained = earned;
                        let mut expected = start;
                        let mut gained = earned;
                        let mut n = 0;
                        for _ in 0..257 {
                            n += 1;
                            gained += xp;
                            if xp > 0. && progression_mode == ProgressionMode::Dynamic {
                                expected += xp;
                                if cap > 1 && expected >= standard_xp_for_level(2) {
                                    break;
                                }
                            }
                        }
                        assert_eq!(rt.complete_fixed_actions(257, 3, 5, xp), n);
                        assert_eq!(rt.active_xp_gained.to_bits(), gained.to_bits());
                        assert_eq!(rt.active_skill_xp.to_bits(), expected.to_bits());
                        assert_eq!(rt.elapsed_ticks, n * 15);
                        assert_eq!(rt.actions_completed, n);
                    }
                }
            }
        }
    }
}

#[test]
fn long_fixed_actions_only_split_at_a_real_cancellation_poll() {
    let catalog = GameCatalog::default();
    let profile = PlayerProfile::default();
    let loadout = SkillLoadout::default();
    let target = SkillActionTarget::Artisan {
        skill_id: "MelvorBase:Crafting".into(),
        recipe_id: "thread".into(),
        alternative_reward_mode_id: None,
    };
    let mut cfg = SkillSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..Default::default()
    };
    let mut rt = SimRuntime::new(&catalog, &profile, &loadout, &target, &cfg);
    assert_eq!(rt.complete_fixed_actions(7, 67, 3, 5.), 7);
    assert_eq!(rt.elapsed_ticks, 7 * 67 * 3);
    assert_eq!(rt.active_xp_gained, 35.);
    let token = crate::runner::SimJobToken::new();
    cfg.cancel_token = Some(token.clone());
    let mut rt = SimRuntime::new(&catalog, &profile, &loadout, &target, &cfg);
    assert_eq!(rt.complete_fixed_actions(7, 67, 3, 5.), 0);
    assert_eq!(rt.complete_fixed_actions(40, 2, 3, 5.), 32);
    token.cancel();
    assert_eq!(rt.complete_fixed_actions(40, 2, 3, 5.), 0);
    assert_eq!(rt.stop_reason, Some(StopReason::Cancelled));
    assert_eq!(rt.elapsed_ticks, 64 * 3);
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

#[cfg(test)]
#[test]
#[ignore = "manual release timing of mastery, component lookup and aggregation"]
fn synthetic_stat_cost() {
    use mi2_data::raw::{KNOWN_COMPONENT_STATS, is_known_component_stat};
    use std::hint::black_box;
    use std::time::Instant;
    for &(st, _) in KNOWN_COMPONENT_STATS {
        for &(_, name) in KNOWN_COMPONENT_STATS {
            assert_eq!(
                is_known_component_stat(st, name),
                KNOWN_COMPONENT_STATS.binary_search(&(st, name)).is_ok()
            );
        }
    }
    let mut catalog = GameCatalog::default();
    catalog.mining_recipes.insert(
        "rock".into(),
        mi2_data::MiningRecipe {
            id: "rock".into(),
            display_name: "Rock".into(),
            icon: String::new(),
            category: Some("ore".into()),
            subcategory: Some("metal".into()),
            base_experience: 20.,
            base_interval: 1000.,
            base_product_chance: 0.25,
            product: mi2_data::ItemQty {
                item_id: "copper".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.mastery_guild_tasks.insert(
        "task".into(),
        mi2_data::MasteryGuildTask {
            id: "task".into(),
            skill_id: Some("MelvorBase:Mining".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(serde_json::json!({"Type":"MineRock","Data":{"Category":"ore"}})),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    let cfg = SkillSimConfig {
        stop_condition: StopCondition::MasteryTasks(BTreeMap::from([("task".into(), 1_000_000)])),
        ..Default::default()
    };
    let profile = PlayerProfile::default();
    let loadout = SkillLoadout::default();
    let target = SkillActionTarget::Mining {
        recipe_id: "rock".into(),
    };
    let ctx = ModifierContext::for_skill("MelvorBase:Mining").with_recipe("rock");
    for _ in 0..5 {
        let mut rt = SimRuntime::new(&catalog, &profile, &loadout, &target, &cfg);
        let now = Instant::now();
        for i in 0..=1_000_000 {
            rt.actions_completed = i;
            assert_eq!(black_box(&mut rt).should_stop_now(), i == 1_000_000);
        }
        let stop = now.elapsed();
        let now = Instant::now();
        for _ in 0..5000 {
            for &(st, n) in black_box(KNOWN_COMPONENT_STATS) {
                assert!(is_known_component_stat(st, n));
            }
        }
        let lookup = now.elapsed();
        let now = Instant::now();
        for _ in 0..50000 {
            black_box(aggregate_stats(&catalog, &profile, &loadout, &ctx));
        }
        eprintln!(
            "mastery {stop:?}, lookup {lookup:?}, aggregation {:?}",
            now.elapsed()
        );
    }
}
