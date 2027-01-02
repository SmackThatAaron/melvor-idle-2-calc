use std::collections::{BTreeMap, BTreeSet};

use mi2_data::profile::{
    ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout, TimeWeatherConfig,
};
use mi2_data::raw::{is_known_component_stat, is_known_global_stat_group};
use mi2_data::requirements::requirements_met;
use mi2_data::{
    ComponentModifier, ComponentRef, GameCatalog, GlobalModifier, ModifierBundle, SchemaWarning,
    SchemaWarningKind, TypedData,
};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

/// Base Auto-Eat threshold fraction (`FoodComponent.BaseAutoEatThreshold = 0.25`).
pub const BASE_AUTO_EAT_THRESHOLD: f64 = 0.25;
/// Base Auto-Eat heal-to limit fraction (`FoodComponent.BaseAutoEatLimit = 1.0`).
pub const BASE_AUTO_EAT_LIMIT: f64 = 1.0;
/// Base Auto-Eat efficiency multiplier (`FoodComponent.BaseAutoEatEfficiency = 1.0`).
pub const BASE_AUTO_EAT_EFFICIENCY: f64 = 1.0;

/// Simulation tick rate (`60` physics ticks/second).
pub const TICKS_PER_SECOND: f64 = 60.0;
/// Duration of one simulation tick in milliseconds (`1000 / 60`).
pub const TICK_INTERVAL_MS: f64 = 1000.0 / 60.0;
/// Hard floor for combat `AttackInterval` and `SpawnInterval` in milliseconds.
pub const COMBAT_MIN_INTERVAL_MS: f64 = 250.0;
/// `RareEventsComponent._timedEventTimerInterval = 60,000 ms` (60 s = 3,600 ticks per Skill Aurora charge).
pub const RARE_EVENT_TIMER_INTERVAL_MS: f64 = 60_000.0;
pub const RARE_EVENT_TIMER_TICKS: u64 = 3_600;

const SECONDS_PER_DAY: f64 = 86_400.0;
const PLACEHOLDER_ID: &str = "Placeholder:Placeholder";

/// Tier-1 permanently disabled IDs that must never contribute modifiers even on synthetic catalogs.
const DISABLED_SLOT_IDS: &[&str] = &["MelvorBase:RingSlot2", "MelvorBase:UniqueCombatSlot"];
const DISABLED_SHOP_IDS: &[&str] = &["MelvorBase:UnlockBonfire"];

/// Exact DLL-verified `Global StatGroup -> Component (StatsType, Name)` attachments
/// extracted from `GamesByMalcs.Melvor2.dll`.
const GLOBAL_STAT_GROUP_ATTACHMENTS: &[(&str, &[(&str, &str)])] = &[
    (
        "GlobalFlatXpGained",
        &[("MelvorBase:Experience", "FlatXPGained")],
    ),
    (
        "GlobalPercentXpGained",
        &[("MelvorBase:Experience", "PercentXPGained")],
    ),
    (
        "GlobalFlatActionInterval",
        &[
            ("MelvorBase:ArtisanAction", "FlatInterval"),
            ("MelvorBase:Agility", "FlatInterval"),
            ("MelvorBase:AstrologyAction", "FlatInterval"),
            ("MelvorBase:CookingAction", "FlatInterval"),
            ("MelvorBase:FarmingAction", "FlatInterval"),
            ("MelvorBase:GrainMill", "FlatInterval"),
            ("MelvorBase:FiremakingAction", "FlatInterval"),
            ("MelvorBase:FishingAction", "FlatMinInterval"),
            ("MelvorBase:FishingAction", "FlatMaxInterval"),
            ("MelvorBase:HerbloreAction", "FlatPreparingInterval"),
            ("MelvorBase:HerbloreAction", "FlatHeatingInterval"),
            ("MelvorBase:HerbloreAction", "FlatStirringInterval"),
            ("MelvorBase:HerbloreAction", "FlatBottlingInterval"),
            ("MelvorBase:HuntingAction", "FlatTrackingInterval"),
            ("MelvorBase:HuntingAction", "FlatTrappingInterval"),
            ("MelvorBase:MiningAction", "FlatInterval"),
            ("MelvorBase:ThievingAction", "FlatInterval"),
            ("MelvorBase:WoodcuttingAction", "FlatInterval"),
        ],
    ),
    (
        "GlobalPercentActionInterval",
        &[
            ("MelvorBase:ArtisanAction", "PercentInterval"),
            ("MelvorBase:Agility", "PercentInterval"),
            ("MelvorBase:AstrologyAction", "PercentInterval"),
            ("MelvorBase:CookingAction", "PercentInterval"),
            ("MelvorBase:FarmingAction", "PercentInterval"),
            ("MelvorBase:GrainMill", "PercentInterval"),
            ("MelvorBase:FiremakingAction", "PercentInterval"),
            ("MelvorBase:FishingAction", "PercentMinInterval"),
            ("MelvorBase:FishingAction", "PercentMaxInterval"),
            ("MelvorBase:HerbloreAction", "PercentPreparingInterval"),
            ("MelvorBase:HerbloreAction", "PercentHeatingInterval"),
            ("MelvorBase:HerbloreAction", "PercentStirringInterval"),
            ("MelvorBase:HerbloreAction", "PercentBottlingInterval"),
            ("MelvorBase:HuntingAction", "PercentTrackingInterval"),
            ("MelvorBase:HuntingAction", "PercentTrappingInterval"),
            ("MelvorBase:MiningAction", "PercentInterval"),
            ("MelvorBase:ThievingAction", "PercentInterval"),
            ("MelvorBase:WoodcuttingAction", "PercentInterval"),
        ],
    ),
    (
        "GlobalFlatAutoEatThreshold",
        &[("MelvorBase:CombatFood", "FlatAutoEatThreshold")],
    ),
    (
        "GlobalFlatAutoEatLimit",
        &[("MelvorBase:CombatFood", "FlatAutoEatLimit")],
    ),
    (
        "GlobalFlatAutoEatEfficiency",
        &[("MelvorBase:CombatFood", "FlatAutoEatEfficiency")],
    ),
];

/// Returns `true` if `(stats_type, name)` is a standalone 0-base probability stat fed directly
/// into `RNG.RollChance` and therefore clamped to `[0.0, 1.0]` after summing all contributions.
fn is_standalone_probability_stat(stats_type: &str, name: &str) -> bool {
    matches!(
        (stats_type, name),
        ("MelvorBase:Agility", "AvoidDamageChance")
            | ("MelvorBase:Agility", "DoublingChance")
            | ("MelvorBase:Agility", "EntryCostPreservationChance")
            | ("MelvorBase:Agility", "RepeatFailedObstacleChance")
            | ("MelvorBase:Agility", "SkipObstacleChance")
            | ("MelvorBase:AmmoConsumption", "AmmoPreservationChance")
            | ("MelvorBase:ArtisanAction", "DoublingChance")
            | ("MelvorBase:ArtisanAction", "PreservationChance")
            | ("MelvorBase:ArtisanAction", "SkipStepChance")
            | ("MelvorBase:AstrologyAction", "ItemDoublingChance")
            | ("MelvorBase:Character", "AttackDamageNegationChance")
            | ("MelvorBase:Character", "DoubleWardDamageChance")
            | ("MelvorBase:Character", "FlatCriticalHitChance")
            | ("MelvorBase:CombatEffect", "AvoidanceChance")
            | ("MelvorBase:CombatFood", "FoodPreservationChance")
            | ("MelvorBase:CombatLoot", "BuriableDoublingChance")
            | ("MelvorBase:CombatLoot", "CurrencyDoublingChance")
            | ("MelvorBase:CombatLoot", "ItemDoublingChance")
            | ("MelvorBase:CookingAction", "DoublingChance")
            | ("MelvorBase:CookingAction", "PreservationChance")
            | ("MelvorBase:CookingAction", "PreservationChanceOnFail")
            | ("MelvorBase:Equipment", "PreservationChance")
            | ("MelvorBase:FarmingAction", "CompostPreservationChance")
            | ("MelvorBase:FarmingAction", "DoublingChance")
            | ("MelvorBase:FarmingAction", "PreservationChance")
            | ("MelvorBase:FiremakingAction", "DoublingChance")
            | ("MelvorBase:FiremakingAction", "PreservationChance")
            | ("MelvorBase:FishingAction", "DoublingChance")
            | ("MelvorBase:FishingAction", "JunkRerollChance")
            | ("MelvorBase:FishingAction", "SecondSpecialItemChance")
            | ("MelvorBase:FishingBait", "PreservationChance")
            | ("MelvorBase:GrainMill", "DoublingChance")
            | ("MelvorBase:GrainMill", "PreservationChance")
            | ("MelvorBase:HerbloreAction", "DoublingChance")
            | ("MelvorBase:HerbloreAction", "PreservationChance")
            | ("MelvorBase:HuntingAction", "DoublingChance")
            | ("MelvorBase:HuntingAction", "PreservationChance")
            | ("MelvorBase:HuntingAction", "SkipTrackingStepChance")
            | ("MelvorBase:HuntingAction", "TrappingReattemptChance")
            | ("MelvorBase:MagicSpell", "RunePreservationChance")
            | ("MelvorBase:MiningAction", "AdditionalProductQuantityChance")
            | ("MelvorBase:MiningAction", "BarItemChance")
            | ("MelvorBase:MiningAction", "DoublingChance")
            | ("MelvorBase:MiningAction", "EssenceItemChance")
            | ("MelvorBase:MiningAction", "ShatterChance")
            | ("MelvorBase:MiningAction", "StoneItemChance")
            | ("MelvorBase:Prayer", "CostPreservationChance")
            | ("MelvorBase:RanchingAction", "DoublingChance")
            | (
                "MelvorBase:RanchingAction",
                "EnclosureMaintenanceSkipChance"
            )
            | ("MelvorBase:RanchingAction", "FoodPreservationChance")
            | ("MelvorBase:SlayerTasks", "TaskDoublingChance")
            | ("MelvorBase:ThievingAction", "DamageAvoidanceChance")
            | ("MelvorBase:ThievingAction", "DoublingChance")
            | ("MelvorBase:ThievingAction", "SameAreaPickpocketChance")
            | ("MelvorBase:ThievingAction", "SkipStageChance")
            | ("MelvorBase:ThievingAction", "StunAvoidanceChance")
            | ("MelvorBase:Toolbelt", "PreservationChance")
            | ("MelvorBase:WoodcuttingAction", "ApplicationChance")
            | ("MelvorBase:WoodcuttingAction", "DoubleDamageChance")
            | ("MelvorBase:WoodcuttingAction", "DoublingChance")
            | ("MelvorBase:WoodcuttingAction", "InstantCutChance")
            | ("MelvorBase:WoodcuttingAction", "WeakSpotChance")
    )
}

/// Converts milliseconds to simulation ticks using C# banker's rounding (`MidpointRounding.ToEven`),
/// enforcing the minimum 1-tick (`TickTimer.WaitTicks >= 1`) invariant.
pub fn ms_to_ticks(interval_ms: f64) -> u64 {
    let ticks = (interval_ms / TICK_INTERVAL_MS).round_ties_even();
    ticks.max(1.0) as u64
}

/// Converts simulation ticks back to milliseconds (`ticks * 1000.0 / 60.0`).
pub fn ticks_to_ms(ticks: u64) -> f64 {
    (ticks as f64) * TICK_INTERVAL_MS
}

/// Group A — Flat BEFORE Percent (`docs/formula-spec.md` §2.2): `(base + flat) * (1.0 + percent)`.
pub fn combine_group_a(base: f64, flat: f64, percent: f64) -> f64 {
    (base + flat) * (1.0 + percent)
}

/// Group B — Percent BEFORE Flat (`docs/formula-spec.md` §2.2): `base * (1.0 + percent) + flat`.
pub fn combine_group_b(base: f64, flat: f64, percent: f64) -> f64 {
    base * (1.0 + percent) + flat
}

/// Group C — Additive-Base-Scaled Chance (`docs/formula-spec.md` §2.2):
/// `clamp(base + flat + base * increased, 0.0, 1.0)`.
pub fn combine_group_c(base: f64, flat: f64, increased: f64) -> f64 {
    (base + flat + base * increased).clamp(0.0, 1.0)
}

/// Formats canonical component stat key `"<StatsType>::<Name>"`.
pub fn component_stat_key(stats_type: &str, name: &str) -> String {
    let mut key = String::with_capacity(stats_type.len() + 2 + name.len());
    key.push_str(stats_type);
    key.push_str("::");
    key.push_str(name);
    key
}

/// Melvor Idle 2 `Xoshiro256StarStarRandom` PRNG (`docs/formula-spec.md` §1.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Xoshiro256StarStar {
    state: [u64; 4],
}

impl Xoshiro256StarStar {
    pub fn from_seed(mut seed: u64) -> Self {
        let mut next = || {
            seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = seed;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        };
        let state = [next(), next(), next(), next()];
        Self { state }
    }

    pub fn next_u64(&mut self) -> u64 {
        let result = self.state[1].wrapping_mul(5).rotate_left(7).wrapping_mul(9);
        let t = self.state[1] << 17;
        self.state[2] ^= self.state[0];
        self.state[3] ^= self.state[1];
        self.state[1] ^= self.state[2];
        self.state[0] ^= self.state[3];
        self.state[2] ^= t;
        self.state[3] = self.state[3].rotate_left(45);
        result
    }

    /// Returns a uniform double in `[0.0, 1.0)` matching `(NextUInt64() >> 11) * 2^-53`.
    pub fn next_double(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) * f64::from_bits(0x3CA0_0000_0000_0000)
    }

    /// Matches `Xoshiro256StarStarRandom.RollChance(double chance)` (`<=` inclusive).
    pub fn roll_chance(&mut self, chance: f64) -> bool {
        if chance <= 0.0 {
            false
        } else if chance >= 1.0 {
            true
        } else {
            self.next_double() <= chance
        }
    }
}

impl Default for Xoshiro256StarStar {
    fn default() -> Self {
        Self::from_seed(0x4D49_325F_5349_4D01)
    }
}

/// Source classification for modifier provenance tracking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ModifierSourceKind {
    Equipment,
    SetBonus,
    Toolbelt,
    Potion,
    Prayer,
    Food,
    Shop,
    MasteryGuild,
    Quest,
    Pet,
    AstrologyNode,
    AstrologyPerMinorNode,
    AgilityDifficultyMet,
    FarmingGrown,
    FarmingWatering,
    FarmingCompost,
    RanchingGlobal,
    RanchingSelf,
    RanchingEnclosureUpgrade,
    RanchingPackSatisfaction,
    HuntingJournal,
    HuntingTrap,
    HuntingTrapFail,
    HuntingTrapless,
    HuntingBait,
    FishingBait,
    ThievingDistraction,
    ThievingHeist,
    AttackStance,
    Imbuement,
    CombatTriangle,
    ElementalBonus,
    CombatPassive,
    CombatAreaCategory,
    CombatAreaEffect,
    OvergrowthEffect,
    AstrologyBonusesEvent,
    RareBonusesEvent,
    Custom,
}

/// Runtime query context matching Melvor Idle 2's `ModifierContext` (`LocalContext ∪ FromContext`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModifierContext {
    pub skill_id: Option<String>,
    pub experience_skill_id: Option<String>,
    pub component_ref: Option<ComponentRef>,
    pub is_enemy: bool,

    pub recipe_id: Option<String>,
    pub category_id: Option<String>,
    pub subcategory_id: Option<String>,
    pub recipe_type: Option<String>,
    pub location_id: Option<String>,
    pub item_id: Option<String>,
    pub currency_id: Option<String>,
    pub slot_type: Option<String>,
    pub slot_category: Option<String>,

    // Combat context
    pub combat_style: Option<String>,
    pub attack_stance: Option<String>,
    /// Optional explicit Player/Enemy combat style & stance for cross-component conditions
    /// (e.g. `StrengthRank4` modifying `Combat::Enemy` gated on `Condition.Data.Component == Player`).
    #[serde(default)]
    pub player_combat_style: Option<String>,
    #[serde(default)]
    pub player_attack_stance: Option<String>,
    #[serde(default)]
    pub enemy_combat_style: Option<String>,
    #[serde(default)]
    pub enemy_attack_stance: Option<String>,
    /// Optional `LocalContext` overrides for EvasionRating / `TargetCharacterStats` defending
    /// queries so the subject's own `combat_style`/`attack_stance`/`element` stay intact for
    /// `AttackStance.bonuses`, Combat Triangle / Elemental bonuses, and `CharacterUsing*`
    /// conditions while `LocalContext` matches against the incoming attacker's style/stance/element.
    #[serde(default)]
    pub local_combat_style: Option<String>,
    #[serde(default)]
    pub local_attack_stance: Option<String>,
    #[serde(default)]
    pub local_element: Option<String>,
    pub combat_level: Option<String>,
    pub combat_stat: Option<String>,
    pub damage_type: Option<String>,
    pub element: Option<String>,
    pub effect: Option<String>,
    pub ammo_type: Option<String>,
    pub spell_id: Option<String>,
    pub rune_id: Option<String>,
    pub prayer_id: Option<String>,
    pub combat_area_id: Option<String>,
    pub combat_area_category_id: Option<String>,
    pub enemy_id: Option<String>,
    pub enemy_style: Option<String>,
    pub enemy_element: Option<String>,
    pub fighting_slayer_task: bool,
    pub slayer_master_id: Option<String>,
    pub active_combat_passives: Vec<String>,

    // Skill-specific context
    pub hunting_animal_id: Option<String>,
    pub hunting_tool_id: Option<String>,
    pub hunting_trap_type: Option<String>,
    pub hunting_trap_fail_count: u32,
    pub hunting_bait_active: bool,

    pub agility_course_id: Option<String>,
    pub agility_path_id: Option<String>,
    pub agility_obstacle_id: Option<String>,
    pub agility_technique_id: Option<String>,

    pub astrology_constellation_id: Option<String>,
    pub astrology_event_id: Option<String>,

    pub farming_plot_id: Option<String>,
    pub farming_watered: bool,
    pub farming_compost_item_id: Option<String>,
    /// When `true` and `farming_compost_item_id` is `None`, suppresses fallback to
    /// `profile.farming.plot_assignments[plot_id].compost_item_id`.
    #[serde(default)]
    pub suppress_profile_compost: bool,

    pub ranching_land_id: Option<String>,
    pub ranching_animal_id: Option<String>,
    pub ranching_variant_id: Option<String>,
    pub ranching_same_species_count: Option<u32>,

    pub active_overgrowth_effects: Vec<String>,
    pub active_astrology_bonus_events: Vec<String>,
    pub active_rare_bonus_events: Vec<String>,

    // Environment & displacement overrides
    pub time_weather: Option<TimeWeatherConfig>,
    pub displace_global_buffs: Option<bool>,
    pub displaced_farming_plots: BTreeSet<String>,
    pub displaced_ranching_lands: BTreeSet<String>,

    // Validation controls
    pub ignore_unlock_requirements: bool,
    pub require_consumable_stock: bool,

    // Extensible extra context objects
    pub extra_context: BTreeMap<String, String>,
}

impl ModifierContext {
    pub fn for_skill(skill_id: impl Into<String>) -> Self {
        Self {
            skill_id: Some(skill_id.into()),
            ..Self::default()
        }
    }

    pub fn for_combat() -> Self {
        Self::for_skill("MelvorBase:Combat")
    }

    pub fn for_enemy() -> Self {
        Self {
            skill_id: Some("MelvorBase:Combat".to_string()),
            is_enemy: true,
            ..Self::default()
        }
    }

    pub fn with_recipe(mut self, recipe_id: impl Into<String>) -> Self {
        self.recipe_id = Some(recipe_id.into());
        self
    }

    pub fn with_category(mut self, category_id: impl Into<String>) -> Self {
        self.category_id = Some(category_id.into());
        self
    }

    pub fn with_item(mut self, item_id: impl Into<String>) -> Self {
        self.item_id = Some(item_id.into());
        self
    }

    pub fn with_location(mut self, location_id: impl Into<String>) -> Self {
        self.location_id = Some(location_id.into());
        self
    }

    pub fn with_time_weather(mut self, cfg: TimeWeatherConfig) -> Self {
        self.time_weather = Some(cfg);
        self
    }

    pub fn with_displace_global_buffs(mut self, displace: bool) -> Self {
        self.displace_global_buffs = Some(displace);
        self
    }

    pub fn with_combat_style(mut self, style: impl Into<String>) -> Self {
        self.combat_style = Some(style.into());
        self
    }

    pub fn with_attack_stance(mut self, stance: impl Into<String>) -> Self {
        self.attack_stance = Some(stance.into());
        self
    }

    pub fn with_spell(mut self, spell: impl Into<String>) -> Self {
        self.spell_id = Some(spell.into());
        self
    }

    pub fn with_rune(mut self, rune: impl Into<String>) -> Self {
        self.rune_id = Some(rune.into());
        self
    }

    pub fn with_element(mut self, element: impl Into<String>) -> Self {
        self.element = Some(element.into());
        self
    }

    pub fn with_combat_area(mut self, area_id: impl Into<String>) -> Self {
        self.combat_area_id = Some(area_id.into());
        self
    }

    pub fn with_fighting_slayer_task(mut self, fighting: bool) -> Self {
        self.fighting_slayer_task = fighting;
        self
    }

    pub fn with_hunting_animal(mut self, animal_id: impl Into<String>) -> Self {
        self.hunting_animal_id = Some(animal_id.into());
        self
    }

    pub fn with_agility_obstacle(mut self, obstacle_id: impl Into<String>) -> Self {
        self.agility_obstacle_id = Some(obstacle_id.into());
        self
    }

    pub fn with_farming_plot(mut self, plot_id: impl Into<String>) -> Self {
        self.farming_plot_id = Some(plot_id.into());
        self
    }

    pub fn with_ranching_animal(
        mut self,
        land_id: impl Into<String>,
        animal_id: impl Into<String>,
    ) -> Self {
        self.ranching_land_id = Some(land_id.into());
        self.ranching_animal_id = Some(animal_id.into());
        self
    }
}

/// Single active modifier contribution recorded for full stat provenance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModifierContribution {
    pub source_kind: ModifierSourceKind,
    pub source_id: String,
    pub source_name: String,
    pub base_value: f64,
    pub source_multiplier: f64,
    pub scaling_factor: f64,
    pub condition_weight: f64,
    pub effective_value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via_stat_group: Option<String>,
}

/// Complete stat breakdown with final value, optional pre-clamp value, and provenance list.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct StatBreakdown {
    pub stat_key: String,
    pub final_value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clamped_from: Option<f64>,
    pub contributions: Vec<ModifierContribution>,
}

impl StatBreakdown {
    pub fn empty(stat_key: impl Into<String>) -> Self {
        Self {
            stat_key: stat_key.into(),
            final_value: 0.0,
            clamped_from: None,
            contributions: Vec::new(),
        }
    }

    fn apply_clamp(raw: f64, min: Option<f64>, max: Option<f64>) -> (f64, Option<f64>) {
        let lo = min.filter(|v| v.is_finite());
        let hi = max.filter(|v| v.is_finite());
        let mut clamped = if raw.is_finite() {
            raw
        } else if raw.is_infinite() && raw.is_sign_positive() {
            hi.or(lo).unwrap_or(0.0)
        } else {
            lo.unwrap_or(0.0)
        };
        if let Some(lo) = lo
            && clamped < lo
        {
            clamped = lo;
        }
        if let Some(hi) = hi
            && clamped > hi
        {
            clamped = hi;
        }
        let clamped_from = if raw.is_finite() && (clamped - raw).abs() > 0.0 {
            Some(raw)
        } else {
            None
        };
        (clamped, clamped_from)
    }

    fn from_contributions(
        stat_key: impl Into<String>,
        contributions: Vec<ModifierContribution>,
        min: Option<f64>,
        max: Option<f64>,
    ) -> Self {
        let raw: f64 = contributions.iter().map(|c| c.effective_value).sum();
        let (final_value, clamped_from) = Self::apply_clamp(raw, min, max);
        Self {
            stat_key: stat_key.into(),
            final_value,
            clamped_from,
            contributions,
        }
    }
}

/// Aggregated Global and Component stat breakdowns with full provenance and unmodeled warnings.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AggregatedStats {
    pub global_stats: BTreeMap<String, StatBreakdown>,
    pub component_stats: BTreeMap<String, StatBreakdown>,
    pub auto_eat_threshold: StatBreakdown,
    pub auto_eat_limit: StatBreakdown,
    pub auto_eat_efficiency: StatBreakdown,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ranching_pack_satisfaction: Option<StatBreakdown>,
    pub unmodeled_modifiers: Vec<SchemaWarning>,
}

impl AggregatedStats {
    /// Returns the aggregated [`StatBreakdown`] for a Global `StatGroup` (or a zero breakdown if absent).
    pub fn global(&self, stat_group: &str) -> StatBreakdown {
        self.global_stats
            .get(stat_group)
            .cloned()
            .unwrap_or_else(|| StatBreakdown::empty(stat_group))
    }

    /// Returns the aggregated [`StatBreakdown`] for a Component `(stats_type, name)` pair,
    /// including any attached Global `StatGroup` contributions.
    pub fn component(&self, stats_type: &str, name: &str) -> StatBreakdown {
        let key = component_stat_key(stats_type, name);
        self.component_stats
            .get(&key)
            .cloned()
            .unwrap_or_else(|| StatBreakdown::empty(key))
    }

    /// Convenience accessor returning the final numeric value for a Component stat.
    pub fn component_value(&self, stats_type: &str, name: &str) -> f64 {
        let len = stats_type.len() + 2 + name.len();
        if len <= 160 {
            let mut buf = [0u8; 160];
            let a = stats_type.len();
            buf[..a].copy_from_slice(stats_type.as_bytes());
            buf[a] = b':';
            buf[a + 1] = b':';
            buf[a + 2..len].copy_from_slice(name.as_bytes());
            // Both inputs are valid UTF-8 and "::" is ASCII.
            let key = unsafe { std::str::from_utf8_unchecked(&buf[..len]) };
            return self
                .component_stats
                .get(key)
                .map_or(0.0, |stat| stat.final_value);
        }
        self.component_stats
            .get(&component_stat_key(stats_type, name))
            .map_or(0.0, |stat| stat.final_value)
    }

    /// Computes a Group A combined stat (`(base + flat) * (1.0 + percent)`) with merged provenance.
    pub fn compute_group_a(
        &self,
        stat_key: impl Into<String>,
        base: f64,
        flat_stat: (&str, &str),
        percent_stat: (&str, &str),
        min: Option<f64>,
        max: Option<f64>,
    ) -> StatBreakdown {
        let flat = self.component(flat_stat.0, flat_stat.1);
        let pct = self.component(percent_stat.0, percent_stat.1);
        let raw = combine_group_a(base, flat.final_value, pct.final_value);
        let (final_value, clamped_from) = StatBreakdown::apply_clamp(raw, min, max);
        let mut contributions = flat.contributions;
        contributions.extend(pct.contributions);
        StatBreakdown {
            stat_key: stat_key.into(),
            final_value,
            clamped_from,
            contributions,
        }
    }

    /// Computes a Group B combined stat (`base * (1.0 + percent) + flat`) with merged provenance.
    pub fn compute_group_b(
        &self,
        stat_key: impl Into<String>,
        base: f64,
        flat_stat: (&str, &str),
        percent_stat: (&str, &str),
        min: Option<f64>,
        max: Option<f64>,
    ) -> StatBreakdown {
        let flat = self.component(flat_stat.0, flat_stat.1);
        let pct = self.component(percent_stat.0, percent_stat.1);
        let raw = combine_group_b(base, flat.final_value, pct.final_value);
        let (final_value, clamped_from) = StatBreakdown::apply_clamp(raw, min, max);
        let mut contributions = flat.contributions;
        contributions.extend(pct.contributions);
        StatBreakdown {
            stat_key: stat_key.into(),
            final_value,
            clamped_from,
            contributions,
        }
    }

    /// Computes a Group C additive-base-scaled chance (`clamp(base + flat + base * increased, 0, 1)`).
    pub fn compute_group_c(
        &self,
        stat_key: impl Into<String>,
        base: f64,
        flat_stat: (&str, &str),
        increased_stat: (&str, &str),
    ) -> StatBreakdown {
        let flat = self.component(flat_stat.0, flat_stat.1);
        let inc = self.component(increased_stat.0, increased_stat.1);
        let raw = base + flat.final_value + base * inc.final_value;
        let (final_value, clamped_from) = StatBreakdown::apply_clamp(raw, Some(0.0), Some(1.0));
        let mut contributions = flat.contributions;
        contributions.extend(inc.contributions);
        StatBreakdown {
            stat_key: stat_key.into(),
            final_value,
            clamped_from,
            contributions,
        }
    }

    /// Computes `ExperienceStats.XpToAdd = (base_xp + FlatXPGained) * (1.0 + PercentXPGained)`
    /// (Group A, automatically including `GlobalFlatXpGained` and `GlobalPercentXpGained`).
    pub fn compute_xp_to_add(&self, base_xp: f64) -> StatBreakdown {
        self.compute_group_a(
            "MelvorBase:Experience::XpToAdd",
            base_xp,
            ("MelvorBase:Experience", "FlatXPGained"),
            ("MelvorBase:Experience", "PercentXPGained"),
            Some(0.0),
            None,
        )
    }

    /// Computes `CombatFoodStats.Healing = max((int)(base_healing * (1 + PercentHealing) + FlatHealing), 1)`.
    pub fn compute_food_healing(&self, base_healing: i64) -> StatBreakdown {
        let flat = self.component("MelvorBase:CombatFood", "FlatHealing");
        let pct = self.component("MelvorBase:CombatFood", "PercentHealing");
        let raw = ((base_healing as f64) * (1.0 + pct.final_value) + flat.final_value).trunc();
        let (final_value, clamped_from) = StatBreakdown::apply_clamp(raw, Some(1.0), None);
        let mut contributions = flat.contributions;
        contributions.extend(pct.contributions);
        StatBreakdown {
            stat_key: "MelvorBase:CombatFood::Healing".to_string(),
            final_value,
            clamped_from,
            contributions,
        }
    }

    /// Builds a calibrated [`AutoEatConfig`] from aggregated `CombatFood` stats and `loadout.food`.
    pub fn build_auto_eat_config(
        &self,
        catalog: &GameCatalog,
        loadout: &SkillLoadout,
        max_hp: f64,
    ) -> AutoEatConfig {
        let (food_healing, infinite_food) = match loadout.food.as_ref().filter(|f| f.enabled) {
            Some(food_cfg) => {
                let base_heal = catalog
                    .items
                    .get(&food_cfg.item_id)
                    .and_then(|item| item.capabilities.food.as_ref())
                    .map_or(0, |f| f.base_healing);
                let healing = if base_heal > 0 {
                    self.compute_food_healing(base_heal).final_value
                } else {
                    0.0
                };
                let infinite = matches!(
                    food_cfg.depletion_mode,
                    DepletionMode::Infinite | DepletionMode::SelfSustain
                );
                (healing, infinite)
            }
            None => (0.0, false),
        };

        AutoEatConfig {
            max_hp: max_hp.max(1.0),
            threshold_fraction: self.auto_eat_threshold.final_value,
            limit_fraction: self.auto_eat_limit.final_value,
            efficiency: self.auto_eat_efficiency.final_value,
            food_healing,
            food_preservation_chance: self
                .component_value("MelvorBase:CombatFood", "FoodPreservationChance"),
            infinite_food,
        }
    }
}

// ==================== Internal Context Resolution & Matching ====================

struct ResolvedContext<'a> {
    raw: &'a ModifierContext,
    active_components: Vec<(&'a str, &'a str)>,
    recipe_id: Option<String>,
    category_id: Option<String>,
    subcategory_id: Option<String>,
    recipe_type: Option<String>,
    location_id: Option<String>,
    item_id: Option<String>,
    food_item_id: Option<String>,
    bait_item_id: Option<String>,
    currency_id: Option<String>,
    slot_type: Option<String>,
    slot_category: Option<String>,

    combat_style: Option<String>,
    attack_stance: Option<String>,
    player_combat_style: Option<String>,
    player_attack_stance: Option<String>,
    enemy_combat_style: Option<String>,
    enemy_attack_stance: Option<String>,
    local_combat_style: Option<String>,
    local_attack_stance: Option<String>,
    local_element: Option<String>,
    combat_level: Option<String>,
    combat_stat: Option<String>,
    damage_type: Option<String>,
    elements: BTreeSet<String>,
    effect: Option<String>,
    ammo_type: Option<String>,
    spell_id: Option<String>,
    rune_id: Option<String>,
    prayer_id: Option<String>,
    combat_area_id: Option<String>,
    combat_area_category_id: Option<String>,
    enemy_style: Option<String>,
    enemy_element: Option<String>,
    slayer_master_id: Option<String>,

    hunting_animal_id: Option<String>,
    hunting_tool_id: Option<String>,
    hunting_trap_type: Option<String>,

    agility_course_id: Option<String>,
    agility_path_id: Option<String>,
    agility_obstacle_id: Option<String>,
    agility_technique_id: Option<String>,

    astrology_constellation_id: Option<String>,
    astrology_event_id: Option<String>,

    farming_plot_id: Option<String>,
    ranching_land_id: Option<String>,
    ranching_animal_id: Option<String>,
    ranching_variant_id: Option<String>,

    active_equipment_slots: FxHashSet<&'a str>,
    occupied_only_equipment_slots: FxHashSet<&'a str>,
    active_prayers: FxHashSet<&'a str>,

    time_weather: TimeWeatherConfig,
    day_segment_weights: std::sync::Arc<BTreeMap<String, f64>>,
    weather_weights: std::sync::Arc<BTreeMap<String, f64>>,
}

#[derive(Default)]
struct TemplateBinding<'a> {
    plot_id: Option<&'a str>,
    category_id: Option<&'a str>,
    recipe_id: Option<&'a str>,
    component_override: Option<(&'a str, &'a str)>,
}

pub(crate) fn is_combat_skill(skill_id: &str) -> bool {
    matches!(
        skill_id,
        "MelvorBase:Combat"
            | "MelvorBase:Attack"
            | "MelvorBase:Strength"
            | "MelvorBase:Defence"
            | "MelvorBase:Hitpoints"
            | "MelvorBase:Ranged"
            | "MelvorBase:Magic"
            | "MelvorBase:Prayer"
            | "MelvorBase:Slayer"
    )
}

type WeightMapArc = std::sync::Arc<BTreeMap<String, f64>>;

fn cached_time_weather_weights(catalog: &GameCatalog) -> (WeightMapArc, WeightMapArc) {
    type WeightCache = (
        std::sync::Weak<()>,
        std::sync::Arc<BTreeMap<String, f64>>,
        std::sync::Arc<BTreeMap<String, f64>>,
    );
    static CACHE: std::sync::OnceLock<std::sync::RwLock<Option<WeightCache>>> =
        std::sync::OnceLock::new();
    let lock = CACHE.get_or_init(|| std::sync::RwLock::new(None));
    let id = catalog.identity.downgrade();
    if let Ok(guard) = lock.read()
        && let Some((w, ds, wt)) = guard.as_ref()
        && w.ptr_eq(&id)
    {
        return (std::sync::Arc::clone(ds), std::sync::Arc::clone(wt));
    }
    let ds = std::sync::Arc::new(compute_day_segment_weights(catalog));
    let wt = std::sync::Arc::new(compute_weather_weights(catalog));
    let mut guard = match lock.write() {
        Ok(g) => g,
        Err(e) => {
            lock.clear_poison();
            e.into_inner()
        }
    };
    *guard = Some((id, std::sync::Arc::clone(&ds), std::sync::Arc::clone(&wt)));
    (ds, wt)
}

fn compute_day_segment_weights(catalog: &GameCatalog) -> BTreeMap<String, f64> {
    let day_max = SECONDS_PER_DAY as i64;
    let mut segments: Vec<(&str, i64)> = catalog
        .day_segments
        .values()
        .map(|s| (s.id.as_str(), s.start_time.clamp(0, day_max)))
        .collect();
    if segments.is_empty() {
        return BTreeMap::from([
            ("MelvorBase:Day".to_string(), 28_800.0 / SECONDS_PER_DAY),
            ("MelvorBase:Sunset".to_string(), 14_400.0 / SECONDS_PER_DAY),
            ("MelvorBase:Night".to_string(), 43_200.0 / SECONDS_PER_DAY),
        ]);
    }
    segments.sort_by_key(|&(_, start)| start);
    let mut weights = BTreeMap::new();
    let n = segments.len();
    for i in 0..n {
        let (id, start) = segments[i];
        let duration = if i + 1 < n {
            segments[i + 1].1.saturating_sub(start).max(0) as f64
        } else {
            day_max
                .saturating_sub(start)
                .saturating_add(segments[0].1)
                .max(0) as f64
        };
        weights.insert(id.to_string(), duration / SECONDS_PER_DAY);
    }
    weights
}

fn compute_weather_weights(catalog: &GameCatalog) -> BTreeMap<String, f64> {
    if catalog.weather_types.is_empty() {
        return BTreeMap::from([
            ("MelvorBase:Clear".to_string(), 0.9),
            ("MelvorBase:Rain".to_string(), 0.1),
        ]);
    }
    let total: f64 = catalog
        .weather_types
        .values()
        .map(|w| {
            if w.weight.is_finite() && w.weight > 0.0 {
                w.weight
            } else {
                0.0
            }
        })
        .sum();
    let mut weights = BTreeMap::new();
    if total.is_finite() && total > 0.0 {
        for w in catalog.weather_types.values() {
            let wt = if w.weight.is_finite() && w.weight > 0.0 {
                w.weight
            } else {
                0.0
            };
            weights.insert(w.id.clone(), wt / total);
        }
    } else {
        let uniform = 1.0 / catalog.weather_types.len() as f64;
        for w in catalog.weather_types.values() {
            weights.insert(w.id.clone(), uniform);
        }
    }
    weights
}

fn is_consumable_active(
    cfg: &ConsumableSlotConfig,
    profile: &PlayerProfile,
    require_stock: bool,
) -> bool {
    if !cfg.enabled {
        return false;
    }
    if cfg.quantity_override == Some(0) {
        return false;
    }
    if require_stock && cfg.depletion_mode == DepletionMode::Deplete {
        let stock = cfg
            .quantity_override
            .unwrap_or_else(|| profile.owned_pool.consumable_quantity(&cfg.item_id));
        return stock > 0;
    }
    true
}

fn is_slot_unlocked(
    reqs: &[mi2_data::requirements::Requirement],
    profile: &PlayerProfile,
    catalog: &GameCatalog,
    ignore_unlocks: bool,
) -> bool {
    ignore_unlocks || requirements_met(reqs, profile, catalog)
}

/// Returns the best unlocked toolbelt slot for a toolbelt capability, or `Err(())` if matching
/// slot(s) exist in `catalog.toolbelt_slots` and none are unlocked.
/// Returns `Ok(None)` when `catalog.toolbelt_slots` has no matching slot definitions (e.g.
/// minimal test catalogs) and `Ok(Some(slot))` when an unlocked matching slot exists.
fn resolve_unlocked_toolbelt_slot<'a>(
    catalog: &'a GameCatalog,
    profile: &PlayerProfile,
    tb: &mi2_data::ToolbeltCapability,
    preferred_skill_id: Option<&str>,
    ignore_unlocks: bool,
) -> Result<Option<&'a mi2_data::ToolbeltSlot>, ()> {
    let mut found_matching = false;
    let mut best_unlocked: Option<&'a mi2_data::ToolbeltSlot> = None;
    for (slot_id, slot_def) in &catalog.toolbelt_slots {
        if slot_id != &tb.fits_in_slot && slot_def.fits_type != tb.fits_in_slot {
            continue;
        }
        found_matching = true;
        if !is_slot_unlocked(
            &slot_def.unlock_requirements,
            profile,
            catalog,
            ignore_unlocks,
        ) {
            continue;
        }
        let better = match best_unlocked {
            None => true,
            Some(cur) => {
                let cur_pref = cur.skill_id.as_deref() == preferred_skill_id;
                let new_pref = slot_def.skill_id.as_deref() == preferred_skill_id;
                new_pref && !cur_pref
            }
        };
        if better {
            best_unlocked = Some(slot_def);
        }
    }
    if !found_matching || best_unlocked.is_some() {
        Ok(best_unlocked)
    } else {
        Err(())
    }
}

/// Shared eligibility check for `loadout.potion` (toolbelt slot unlock + `tb.requirements`)
/// so `stats.rs` and `combat/tick.rs` agree on whether a potion is active.
pub(crate) fn toolbelt_potion_is_eligible(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    item_id: &str,
    preferred_skill_id: Option<&str>,
    ignore_unlocks: bool,
) -> bool {
    let Some(tb) = catalog
        .items
        .get(item_id)
        .and_then(|item| item.capabilities.toolbelt.as_ref())
    else {
        return true;
    };
    if !is_slot_unlocked(&tb.requirements, profile, catalog, ignore_unlocks) {
        return false;
    }
    resolve_unlocked_toolbelt_slot(catalog, profile, tb, preferred_skill_id, ignore_unlocks).is_ok()
}

/// Shared eligibility check for an explicit toolbelt slot + item (`loadout.toolbelt` or
/// `loadout.extra_consumables`), enforcing both slot unlock requirements and `tb.requirements`.
/// Pass `allow_slot_fallback = false` for `loadout.toolbelt` so unknown `slot_id`s return `false`
/// whenever `!catalog.toolbelt_slots.is_empty()` (matching `aggregate_selected`), and `true` for
/// `loadout.extra_consumables`.
pub(crate) fn toolbelt_entry_is_eligible(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    slot_id: &str,
    item_id: &str,
    preferred_skill_id: Option<&str>,
    ignore_unlocks: bool,
    allow_slot_fallback: bool,
) -> bool {
    let tb_opt = catalog
        .items
        .get(item_id)
        .and_then(|item| item.capabilities.toolbelt.as_ref());
    if let Some(slot_def) = catalog.toolbelt_slots.get(slot_id) {
        if !is_slot_unlocked(
            &slot_def.unlock_requirements,
            profile,
            catalog,
            ignore_unlocks,
        ) {
            return false;
        }
    } else if !allow_slot_fallback && !catalog.toolbelt_slots.is_empty() {
        return false;
    } else if allow_slot_fallback
        && let Some(tb) = tb_opt
        && resolve_unlocked_toolbelt_slot(catalog, profile, tb, preferred_skill_id, ignore_unlocks)
            .is_err()
    {
        return false;
    }
    if let Some(tb) = tb_opt
        && !is_slot_unlocked(&tb.requirements, profile, catalog, ignore_unlocks)
    {
        return false;
    }
    true
}

/// Keep combat costs, effects and stat grants on the same set of prayers.
pub(crate) fn prayer_is_eligible(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    slot_id: &str,
    prayer_id: &str,
    ignore_unlocks: bool,
) -> bool {
    if DISABLED_SLOT_IDS.contains(&slot_id) {
        return false;
    }
    let Some(prayer) = catalog.prayers.get(prayer_id) else {
        return false;
    };
    // Partial catalogs used by standalone simulations can omit slot definitions.
    if !catalog.prayer_slots.is_empty() {
        let Some(slot) = catalog.prayer_slots.get(slot_id) else {
            return false;
        };
        if slot.fits_type != prayer.fits_in_slot
            || !is_slot_unlocked(&slot.unlock_requirements, profile, catalog, ignore_unlocks)
        {
            return false;
        }
    }
    is_slot_unlocked(
        &prayer.unlock_requirements,
        profile,
        catalog,
        ignore_unlocks,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_resolved_context<'a>(
    catalog: &'a GameCatalog,
    profile: &'a PlayerProfile,
    loadout: &'a SkillLoadout,
    ctx: &'a ModifierContext,
    active_equipment_items: &[(&'a str, &'a str)],
    skip_duplicate_equip_slots: &FxHashSet<&'a str>,
    active_equipment_slots: FxHashSet<&'a str>,
    occupied_only_equipment_slots: FxHashSet<&'a str>,
    active_prayers: FxHashSet<&'a str>,
) -> ResolvedContext<'a> {
    let mut active_components: Vec<(&str, &str)> = Vec::with_capacity(16);

    if let Some(cref) = &ctx.component_ref {
        active_components.push((cref.entity.as_str(), cref.component.as_str()));
    }

    if let Some(skill) = &ctx.skill_id {
        active_components.push((skill.as_str(), "Action"));
        active_components.push((skill.as_str(), "Passive"));
        active_components.push((skill.as_str(), "Toolbelt"));

        let exp_skill = ctx.experience_skill_id.as_ref().unwrap_or(skill);
        active_components.push((exp_skill.as_str(), "Experience"));

        if skill == "MelvorBase:Fishing" {
            active_components.push(("MelvorBase:Fishing", "BaitComponent"));
        } else if skill == "MelvorBase:Farming" {
            active_components.push(("MelvorBase:Farming", "GrainMill"));
            active_components.push(("MelvorBase:Farming", "GrainMillInventory"));
        } else if is_combat_skill(skill) {
            add_combat_components(
                &mut active_components,
                ctx.is_enemy,
                Some(exp_skill.as_str()),
            );
        }
    } else if ctx.component_ref.is_none() {
        add_combat_components(
            &mut active_components,
            ctx.is_enemy,
            ctx.experience_skill_id.as_deref(),
        );
        if let Some(exp_skill) = &ctx.experience_skill_id {
            active_components.push((exp_skill.as_str(), "Experience"));
        }
    } else if let Some(exp_skill) = &ctx.experience_skill_id {
        active_components.push((exp_skill.as_str(), "Experience"));
    }

    if !ctx.is_enemy {
        match ctx.skill_id.as_deref() {
            Some("MelvorBase:Agility") => {
                active_components.push(("MelvorBase:Agility", "Food"));
            }
            Some("MelvorBase:Thieving") => {
                active_components.push(("MelvorBase:Thieving", "Food"));
            }
            Some(skill) if is_combat_skill(skill) => {
                active_components.push(("MelvorBase:Combat", "Food"));
            }
            None if ctx.component_ref.is_none() => {
                active_components.push(("MelvorBase:Combat", "Food"));
            }
            _ => {}
        }
        active_components.push(("MelvorBase:Bank", "Inventory"));
        active_components.push(("MelvorBase:Bank", "ItemBurying"));
        active_components.push(("MelvorBase:Bank", "ItemSale"));
    }

    let mut recipe_id = ctx.recipe_id.clone();
    let mut category_id = ctx.category_id.clone();
    let mut subcategory_id = ctx.subcategory_id.clone();
    let mut recipe_type = ctx.recipe_type.clone();
    let mut location_id = ctx.location_id.clone();

    let mut hunting_animal_id = ctx.hunting_animal_id.clone();
    let mut hunting_tool_id = ctx.hunting_tool_id.clone();
    let mut hunting_trap_type = ctx.hunting_trap_type.clone();

    let mut astrology_constellation_id = ctx.astrology_constellation_id.clone();
    let mut ranching_animal_id = ctx.ranching_animal_id.clone();

    // Sync skill-specific target IDs <-> recipe_id
    if ctx.skill_id.as_deref() == Some("MelvorBase:Hunting") {
        if hunting_animal_id.is_none() {
            hunting_animal_id.clone_from(&recipe_id);
        } else if recipe_id.is_none() {
            recipe_id.clone_from(&hunting_animal_id);
        }
    }
    if ctx.skill_id.as_deref() == Some("MelvorBase:Astrology") {
        if astrology_constellation_id.is_none() {
            astrology_constellation_id.clone_from(&recipe_id);
        } else if recipe_id.is_none() {
            recipe_id.clone_from(&astrology_constellation_id);
        }
    }
    if ctx.skill_id.as_deref() == Some("MelvorBase:Ranching") && ranching_animal_id.is_none() {
        ranching_animal_id.clone_from(&recipe_id);
    }

    // Auto-enrich category/subcategory/location from recipe registries, dispatching on `ctx.skill_id`
    // first so cross-collection ID collisions (e.g. gems shared between `MiningRecipe` and
    // `ArtisanRecipe`) resolve cleanly to the active skill's recipe definition.
    if let Some(rid) = recipe_id.as_deref() {
        enrich_recipe_context(
            catalog,
            ctx.skill_id.as_deref(),
            ctx.component_ref.as_ref().map(|c| c.component.as_str()),
            rid,
            &mut category_id,
            &mut subcategory_id,
            &mut location_id,
            &mut recipe_type,
        );
    }

    if let Some(aid) = hunting_animal_id.as_deref()
        && let Some(animal) = catalog.hunting_animals.get(aid)
    {
        if location_id.is_none() {
            location_id = Some(animal.location.clone());
        }
        if hunting_tool_id.is_none() {
            hunting_tool_id.clone_from(&animal.tool);
        }
        if hunting_trap_type.is_none() {
            hunting_trap_type.clone_from(&animal.trap_type);
        }
    }

    let mut agility_technique_id = ctx.agility_technique_id.clone();
    if let Some(obs_id) = ctx.agility_obstacle_id.as_deref()
        && let Some(obs) = catalog.agility_obstacles.get(obs_id)
        && agility_technique_id.is_none()
    {
        agility_technique_id.clone_from(&obs.technique);
    }
    if let Some(course_id) = ctx.agility_course_id.as_deref()
        && let Some(course) = catalog.agility_courses.get(course_id)
        && location_id.is_none()
    {
        location_id = Some(course.location.clone());
    }

    if let Some(plot_id) = ctx.farming_plot_id.as_deref()
        && let Some(plot) = catalog.farming_plots.get(plot_id)
        && category_id.is_none()
    {
        category_id = Some(plot.category.clone());
    }

    let attack_stance = ctx.attack_stance.clone().or_else(|| {
        (!ctx.is_enemy)
            .then(|| loadout.attack_stance.clone())
            .flatten()
    });
    let mut combat_style = ctx.combat_style.clone();
    if combat_style.is_none()
        && let Some(stance_id) = attack_stance.as_deref()
        && let Some(stance) = catalog.attack_stances.get(stance_id)
    {
        combat_style = Some(stance.combat_style.clone());
    }
    if !ctx.is_enemy && combat_style.is_none() {
        let weapon_item_id = loadout
            .equipment
            .get("MelvorBase:Weapon")
            .map(String::as_str)
            .or_else(|| {
                active_equipment_items
                    .iter()
                    .find_map(|&(slot_id, item_id)| {
                        (!skip_duplicate_equip_slots.contains(slot_id)
                            && catalog
                                .items
                                .get(item_id)
                                .is_some_and(|i| i.capabilities.weapon.is_some()))
                        .then_some(item_id)
                    })
            });
        if let Some(wcap) = weapon_item_id
            .and_then(|wid| catalog.items.get(wid))
            .and_then(|i| i.capabilities.weapon.as_ref())
            && let Some(first_stance) = catalog
                .weapon_types
                .get(&wcap.weapon_type)
                .and_then(|wt| wt.stances.first())
            && let Some(stance) = catalog.attack_stances.get(first_stance)
        {
            combat_style = Some(stance.combat_style.clone());
        }
    }
    let player_attack_stance = ctx.player_attack_stance.clone();
    let mut player_combat_style = ctx.player_combat_style.clone();
    if player_combat_style.is_none()
        && let Some(stance_id) = player_attack_stance.as_deref()
        && let Some(stance) = catalog.attack_stances.get(stance_id)
    {
        player_combat_style = Some(stance.combat_style.clone());
    }
    let enemy_attack_stance = ctx.enemy_attack_stance.clone();
    let mut enemy_combat_style = ctx.enemy_combat_style.clone();
    if enemy_combat_style.is_none()
        && let Some(stance_id) = enemy_attack_stance.as_deref()
        && let Some(stance) = catalog.attack_stances.get(stance_id)
    {
        enemy_combat_style = Some(stance.combat_style.clone());
    }

    let spell_id = ctx.spell_id.clone().or_else(|| {
        (!ctx.is_enemy
            && combat_style.as_deref().is_some_and(|st| {
                catalog
                    .combat_styles
                    .get(st)
                    .map(|cs| cs.uses_spells)
                    .unwrap_or(st == "MelvorBase:Magic")
            }))
        .then(|| loadout.magic_spell.clone())
        .flatten()
    });
    let mut elements = std::collections::BTreeSet::new();
    if let Some(el) = &ctx.element {
        elements.insert(el.clone());
    }
    if elements.is_empty()
        && let Some(sid) = spell_id.as_deref()
        && let Some(spell) = catalog.magic_spells.get(sid)
    {
        elements.insert(spell.element.clone());
    }
    let mut damage_type = ctx.damage_type.clone();
    let mut ammo_type = ctx.ammo_type.clone();
    if !ctx.is_enemy {
        for &(slot_id, item_id) in active_equipment_items {
            if skip_duplicate_equip_slots.contains(slot_id) {
                continue;
            }
            if let Some(item) = catalog.items.get(item_id) {
                if let Some(w) = &item.capabilities.weapon {
                    if damage_type.is_none() {
                        damage_type = Some(w.damage_type.clone());
                    }
                    if elements.is_empty() {
                        for el in &w.elements {
                            elements.insert(el.clone());
                        }
                    }
                }
                if ammo_type.is_none()
                    && let Some(eq) = &item.capabilities.equipment
                    && eq.ammo_type.is_some()
                {
                    ammo_type.clone_from(&eq.ammo_type);
                }
            }
        }
    }

    let mut combat_area_category_id = ctx.combat_area_category_id.clone();
    if combat_area_category_id.is_none()
        && let Some(area_id) = ctx.combat_area_id.as_deref()
    {
        if let Some(area) = catalog.combat_areas.get(area_id) {
            combat_area_category_id = Some(area.category.clone());
        } else if let Some(dungeon) = catalog.dungeons.get(area_id) {
            combat_area_category_id = Some(dungeon.category.clone());
        }
    }

    let mut enemy_element = ctx.enemy_element.clone();
    if enemy_element.is_none()
        && let Some(eid) = ctx.enemy_id.as_deref()
        && let Some(enemy) = catalog.enemies.get(eid)
    {
        enemy_element.clone_from(&enemy.element);
    }

    let food_item_id = loadout
        .food
        .as_ref()
        .filter(|f| is_consumable_active(f, profile, ctx.require_consumable_stock))
        .map(|f| f.item_id.clone());
    let bait_item_id = loadout
        .bait
        .as_ref()
        .filter(|b| is_consumable_active(b, profile, ctx.require_consumable_stock))
        .map(|b| b.item_id.clone());

    let mut slot_type = ctx.slot_type.clone();
    let mut slot_category = ctx.slot_category.clone();
    if slot_type.is_none()
        && let Some(iid) = ctx.item_id.as_deref()
        && let Some(item) = catalog.items.get(iid)
        && let Some(tb) = &item.capabilities.toolbelt
    {
        slot_type = Some(tb.fits_in_slot.clone());
    }
    if slot_category.is_none()
        && let Some(st) = slot_type.as_deref()
    {
        slot_category = catalog
            .toolbelt_slot_types
            .get(st)
            .and_then(|def| def.category.clone())
            .or_else(|| {
                if st.contains("Potion") {
                    Some("MelvorBase:Potion".to_string())
                } else {
                    None
                }
            });
    }

    let time_weather = ctx
        .time_weather
        .clone()
        .unwrap_or_else(|| profile.time_weather.clone());

    let (day_segment_weights, weather_weights) = cached_time_weather_weights(catalog);
    ResolvedContext {
        raw: ctx,
        active_components,
        recipe_id,
        category_id,
        subcategory_id,
        recipe_type,
        location_id,
        item_id: ctx.item_id.clone(),
        food_item_id,
        bait_item_id,
        currency_id: ctx.currency_id.clone(),
        slot_type,
        slot_category,
        combat_style,
        attack_stance,
        player_combat_style,
        player_attack_stance,
        enemy_combat_style,
        enemy_attack_stance,
        local_combat_style: ctx.local_combat_style.clone(),
        local_attack_stance: ctx.local_attack_stance.clone(),
        local_element: ctx.local_element.clone(),
        combat_level: ctx.combat_level.clone(),
        combat_stat: ctx.combat_stat.clone(),
        damage_type,
        elements,
        effect: ctx.effect.clone(),
        ammo_type,
        spell_id,
        rune_id: ctx.rune_id.clone(),
        prayer_id: ctx.prayer_id.clone(),
        combat_area_id: ctx.combat_area_id.clone(),
        combat_area_category_id,
        enemy_style: ctx.enemy_style.clone(),
        enemy_element,
        slayer_master_id: ctx.slayer_master_id.clone(),
        hunting_animal_id,
        hunting_tool_id,
        hunting_trap_type,
        agility_course_id: ctx.agility_course_id.clone(),
        agility_path_id: ctx.agility_path_id.clone(),
        agility_obstacle_id: ctx.agility_obstacle_id.clone(),
        agility_technique_id,
        astrology_constellation_id,
        astrology_event_id: ctx.astrology_event_id.clone(),
        farming_plot_id: ctx.farming_plot_id.clone(),
        ranching_land_id: ctx.ranching_land_id.clone(),
        ranching_animal_id,
        ranching_variant_id: ctx.ranching_variant_id.clone(),
        active_equipment_slots,
        occupied_only_equipment_slots,
        active_prayers,
        time_weather,
        day_segment_weights,
        weather_weights,
    }
}

#[allow(clippy::too_many_arguments)]
fn enrich_recipe_context(
    catalog: &GameCatalog,
    skill_id: Option<&str>,
    component_id: Option<&str>,
    rid: &str,
    category_id: &mut Option<String>,
    subcategory_id: &mut Option<String>,
    location_id: &mut Option<String>,
    recipe_type: &mut Option<String>,
) {
    let apply_cat_sub = |cat: &Option<String>,
                         sub: &Option<String>,
                         category_id: &mut Option<String>,
                         subcategory_id: &mut Option<String>| {
        if category_id.is_none() {
            category_id.clone_from(cat);
        }
        if subcategory_id.is_none() {
            subcategory_id.clone_from(sub);
        }
    };

    match skill_id {
        Some("MelvorBase:Woodcutting") => {
            if let Some(r) = catalog.woodcutting_recipes.get(rid) {
                apply_cat_sub(&r.category, &r.subcategory, category_id, subcategory_id);
            }
        }
        Some("MelvorBase:Mining") => {
            if let Some(r) = catalog.mining_recipes.get(rid) {
                apply_cat_sub(&r.category, &r.subcategory, category_id, subcategory_id);
            }
        }
        Some("MelvorBase:Fishing") => {
            if let Some(r) = catalog.fishing_recipes.get(rid) {
                if location_id.is_none() {
                    *location_id = Some(r.location.clone());
                }
                if subcategory_id.is_none() {
                    subcategory_id.clone_from(&r.subcategory);
                }
            }
        }
        Some(
            "MelvorBase:Smithing"
            | "MelvorBase:Fletching"
            | "MelvorBase:Crafting"
            | "MelvorBase:Runecrafting"
            | "MelvorBase:Beastcrafting",
        ) => {
            if let Some(r) = catalog.artisan_recipes.get(rid) {
                apply_cat_sub(&r.category, &r.subcategory, category_id, subcategory_id);
            }
        }
        Some("MelvorBase:Cooking") => {
            if let Some(r) = catalog.cooking_recipes.get(rid) {
                apply_cat_sub(&r.category, &r.subcategory, category_id, subcategory_id);
            }
        }
        Some("MelvorBase:Herblore") => {
            if let Some(r) = catalog.herblore_recipes.get(rid) {
                apply_cat_sub(&r.category, &r.subcategory, category_id, subcategory_id);
            }
        }
        Some("MelvorBase:Firemaking") => {
            if let Some(r) = catalog.firemaking_recipes.get(rid) {
                apply_cat_sub(&r.category, &r.subcategory, category_id, subcategory_id);
            }
        }
        Some("MelvorBase:Thieving") => {
            if let Some(r) = catalog.thieving_recipes.get(rid) {
                if category_id.is_none() {
                    *category_id = Some(r.category.clone());
                }
                if location_id.is_none() {
                    *location_id = Some(r.category.clone());
                }
                if recipe_type.is_none() {
                    recipe_type.clone_from(&r.recipe_type);
                }
            }
        }
        Some("MelvorBase:Farming") => {
            if component_id == Some("GrainMill") {
                if let Some(r) = catalog.grain_mill_recipes.get(rid) {
                    if category_id.is_none() {
                        category_id.clone_from(&r.category);
                    }
                } else if let Some(r) = catalog.farming_recipes.get(rid)
                    && category_id.is_none()
                {
                    *category_id = Some(r.category.clone());
                }
            } else if let Some(r) = catalog.farming_recipes.get(rid) {
                if category_id.is_none() {
                    *category_id = Some(r.category.clone());
                }
            } else if let Some(r) = catalog.grain_mill_recipes.get(rid)
                && category_id.is_none()
            {
                category_id.clone_from(&r.category);
            }
        }
        Some(_) => {}
        None => {
            if let Some(r) = catalog.woodcutting_recipes.get(rid) {
                apply_cat_sub(&r.category, &r.subcategory, category_id, subcategory_id);
            } else if let Some(r) = catalog.mining_recipes.get(rid) {
                apply_cat_sub(&r.category, &r.subcategory, category_id, subcategory_id);
            } else if let Some(r) = catalog.fishing_recipes.get(rid) {
                if location_id.is_none() {
                    *location_id = Some(r.location.clone());
                }
                if subcategory_id.is_none() {
                    subcategory_id.clone_from(&r.subcategory);
                }
            } else if let Some(r) = catalog.artisan_recipes.get(rid) {
                apply_cat_sub(&r.category, &r.subcategory, category_id, subcategory_id);
            } else if let Some(r) = catalog.cooking_recipes.get(rid) {
                apply_cat_sub(&r.category, &r.subcategory, category_id, subcategory_id);
            } else if let Some(r) = catalog.herblore_recipes.get(rid) {
                apply_cat_sub(&r.category, &r.subcategory, category_id, subcategory_id);
            } else if let Some(r) = catalog.firemaking_recipes.get(rid) {
                apply_cat_sub(&r.category, &r.subcategory, category_id, subcategory_id);
            } else if let Some(r) = catalog.thieving_recipes.get(rid) {
                if category_id.is_none() {
                    *category_id = Some(r.category.clone());
                }
                if location_id.is_none() {
                    *location_id = Some(r.category.clone());
                }
                if recipe_type.is_none() {
                    recipe_type.clone_from(&r.recipe_type);
                }
            } else if let Some(r) = catalog.farming_recipes.get(rid) {
                if category_id.is_none() {
                    *category_id = Some(r.category.clone());
                }
            } else if let Some(r) = catalog.grain_mill_recipes.get(rid)
                && category_id.is_none()
            {
                category_id.clone_from(&r.category);
            }
        }
    }
}

fn add_combat_components(
    active: &mut Vec<(&str, &str)>,
    is_enemy: bool,
    experience_skill_id: Option<&str>,
) {
    active.push((
        "MelvorBase:Combat",
        if is_enemy { "Enemy" } else { "Player" },
    ));
    active.push(("MelvorBase:Combat", "Action"));
    active.push(("MelvorBase:Combat", "Loot"));
    active.push(("MelvorBase:Combat", "Areas"));
    active.push(("MelvorBase:Combat", "MagicSpells"));
    active.push(("MelvorBase:Combat", "Prayer"));
    if !matches!(
        experience_skill_id,
        Some("MelvorBase:Prayer" | "MelvorBase:Slayer")
    ) {
        active.push(("MelvorBase:Combat", "ExperienceGain"));
    }
    active.push(("MelvorBase:Combat", "Toolbelt"));
    if !is_enemy {
        active.push(("MelvorBase:Combat", "Equipment"));
    }
    active.push(("MelvorBase:Slayer", "Tasks"));
}

impl ResolvedContext<'_> {
    fn matches_context_object(
        &self,
        stats_type: &str,
        obj: &serde_json::Map<String, serde_json::Value>,
        binding: &TemplateBinding<'_>,
        is_local_context: bool,
    ) -> bool {
        for (key, val) in obj {
            if val.is_null() {
                continue;
            }
            match key.as_str() {
                "Component" => {
                    let Some(cobj) = val.as_object() else {
                        return false;
                    };
                    let entity = cobj
                        .get("Entity")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default();
                    let comp = cobj
                        .get("Component")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default();
                    let (eff_e, eff_c) = if entity == PLACEHOLDER_ID || comp == "Placeholder" {
                        if let Some((be, bc)) = binding.component_override {
                            (be, bc)
                        } else {
                            continue;
                        }
                    } else {
                        (entity, comp)
                    };
                    if !self.active_components.contains(&(eff_e, eff_c)) {
                        return false;
                    }
                }
                "Recipe" => {
                    let Some(raw_s) = val.as_str() else {
                        return false;
                    };
                    let target = if raw_s == PLACEHOLDER_ID {
                        match binding.recipe_id {
                            Some(b) => b,
                            None => return false,
                        }
                    } else {
                        raw_s
                    };
                    if self.recipe_id.as_deref() != Some(target) {
                        return false;
                    }
                }
                "Category" => {
                    let Some(raw_s) = val.as_str() else {
                        return false;
                    };
                    let target = if raw_s == PLACEHOLDER_ID {
                        match binding.category_id {
                            Some(b) => b,
                            None => return false,
                        }
                    } else {
                        raw_s
                    };
                    let matched = if stats_type == "MelvorBase:CombatAreas" {
                        self.combat_area_category_id.as_deref() == Some(target)
                            || self.category_id.as_deref() == Some(target)
                    } else if stats_type == "MelvorBase:ThievingAction" {
                        self.category_id.as_deref() == Some(target)
                            || self.location_id.as_deref() == Some(target)
                    } else {
                        self.category_id.as_deref() == Some(target)
                    };
                    if !matched {
                        return false;
                    }
                }
                "Subcategory" => {
                    if !matches_opt(val, self.subcategory_id.as_deref()) {
                        return false;
                    }
                }
                "RecipeType" => {
                    if !matches_opt(val, self.recipe_type.as_deref()) {
                        return false;
                    }
                }
                "Location" => {
                    if !matches_opt(val, self.location_id.as_deref()) {
                        return false;
                    }
                }
                "Item" => {
                    let effective_item = self.item_id.as_deref().or(match stats_type {
                        "MelvorBase:CombatFood" => self.food_item_id.as_deref(),
                        "MelvorBase:FishingBait" => self.bait_item_id.as_deref(),
                        _ => None,
                    });
                    if !matches_opt(val, effective_item) {
                        return false;
                    }
                }
                "Currency" => {
                    if !matches_opt(val, self.currency_id.as_deref()) {
                        return false;
                    }
                }
                "Animal" => {
                    let active = if stats_type == "MelvorBase:RanchingAction" {
                        self.ranching_animal_id
                            .as_deref()
                            .or(self.recipe_id.as_deref())
                    } else {
                        self.hunting_animal_id
                            .as_deref()
                            .or(self.ranching_animal_id.as_deref())
                            .or(self.recipe_id.as_deref())
                    };
                    if !matches_opt(val, active) {
                        return false;
                    }
                }
                "Tool" => {
                    if !matches_opt(val, self.hunting_tool_id.as_deref()) {
                        return false;
                    }
                }
                "TrapType" => {
                    if !matches_opt(val, self.hunting_trap_type.as_deref()) {
                        return false;
                    }
                }
                "Area" => {
                    if !matches_opt(val, self.combat_area_id.as_deref()) {
                        return false;
                    }
                }
                "CombatStyle" => {
                    let active = if is_local_context {
                        self.local_combat_style
                            .as_deref()
                            .or(self.combat_style.as_deref())
                    } else {
                        self.combat_style.as_deref()
                    };
                    if !matches_opt(val, active) {
                        return false;
                    }
                }
                "AttackStance" => {
                    let active = if is_local_context {
                        self.local_attack_stance
                            .as_deref()
                            .or(self.attack_stance.as_deref())
                    } else {
                        self.attack_stance.as_deref()
                    };
                    if !matches_opt(val, active) {
                        return false;
                    }
                }
                "CombatLevel" => {
                    if !matches_opt(val, self.combat_level.as_deref()) {
                        return false;
                    }
                }
                "CombatStat" => {
                    if !matches_opt(val, self.combat_stat.as_deref()) {
                        return false;
                    }
                }
                "DamageType" => {
                    if !matches_opt(val, self.damage_type.as_deref()) {
                        return false;
                    }
                }
                "Element" => {
                    let Some(s) = val.as_str() else {
                        return false;
                    };
                    if is_local_context && let Some(loc_el) = self.local_element.as_deref() {
                        if loc_el != s {
                            return false;
                        }
                    } else if !self.elements.contains(s) {
                        return false;
                    }
                }
                "Effect" => {
                    if !matches_opt(val, self.effect.as_deref()) {
                        return false;
                    }
                }
                "AmmoType" => {
                    if !matches_opt(val, self.ammo_type.as_deref()) {
                        return false;
                    }
                }
                "Plot" => {
                    let Some(raw_s) = val.as_str() else {
                        return false;
                    };
                    let target = if raw_s == PLACEHOLDER_ID {
                        match binding.plot_id {
                            Some(b) => b,
                            None => return false,
                        }
                    } else {
                        raw_s
                    };
                    if self.farming_plot_id.as_deref() != Some(target) {
                        return false;
                    }
                }
                "Constellation" => {
                    let active = self
                        .astrology_constellation_id
                        .as_deref()
                        .or(self.recipe_id.as_deref());
                    if !matches_opt(val, active) {
                        return false;
                    }
                }
                "Event" => {
                    if !matches_opt(val, self.astrology_event_id.as_deref()) {
                        return false;
                    }
                }
                "Course" => {
                    if !matches_opt(val, self.agility_course_id.as_deref()) {
                        return false;
                    }
                }
                "Path" => {
                    if !matches_opt(val, self.agility_path_id.as_deref()) {
                        return false;
                    }
                }
                "Obstacle" => {
                    if !matches_opt(val, self.agility_obstacle_id.as_deref()) {
                        return false;
                    }
                }
                "Technique" => {
                    if !matches_opt(val, self.agility_technique_id.as_deref()) {
                        return false;
                    }
                }
                "Master" => {
                    if !matches_opt(val, self.slayer_master_id.as_deref()) {
                        return false;
                    }
                }
                "Prayer" => {
                    let Some(s) = val.as_str() else {
                        return false;
                    };
                    let matched = match self.prayer_id.as_deref() {
                        Some(pid) => pid == s,
                        None => self.active_prayers.contains(s),
                    };
                    if !matched {
                        return false;
                    }
                }
                "SlotType" => {
                    if !matches_opt(val, self.slot_type.as_deref()) {
                        return false;
                    }
                }
                "SlotCategory" => {
                    if !matches_opt(val, self.slot_category.as_deref()) {
                        return false;
                    }
                }
                "Rune" => {
                    let active = self.rune_id.as_deref().or(self.item_id.as_deref());
                    if !matches_opt(val, active) {
                        return false;
                    }
                }
                "Spell" => {
                    if !matches_opt(val, self.spell_id.as_deref()) {
                        return false;
                    }
                }
                "Type" | "Data" => {
                    // Handled at FromContext wrapper level.
                }
                other => {
                    let Some(s) = val.as_str() else {
                        return false;
                    };
                    if self.raw.extra_context.get(other).map(String::as_str) != Some(s) {
                        return false;
                    }
                }
            }
        }
        true
    }

    fn matches_component_modifier(
        &self,
        modifier: &ComponentModifier,
        binding: &TemplateBinding<'_>,
    ) -> bool {
        if let Some(lc) = &modifier.local_context
            && let Some(obj) = lc.as_object()
            && !self.matches_context_object(&modifier.stat.stats_type, obj, binding, true)
        {
            return false;
        }
        if let Some(fc) = &modifier.from_context
            && let Some(fc_obj) = fc.as_object()
        {
            if let Some(data_obj) = fc_obj.get("Data").and_then(serde_json::Value::as_object)
                && !self.matches_context_object(&modifier.stat.stats_type, data_obj, binding, false)
            {
                return false;
            }
            if !self.matches_context_object(&modifier.stat.stats_type, fc_obj, binding, false) {
                return false;
            }
        }
        true
    }

    fn evaluate_condition(
        &self,
        cond: Option<&TypedData>,
        unmodeled: &mut Vec<SchemaWarning>,
        source_path: &str,
    ) -> f64 {
        let Some(cond) = cond else {
            return 1.0;
        };
        let data = &cond.data;
        match cond.kind.as_str() {
            "MelvorBase:CharacterUsingCombatStyle" => {
                let target = data.get("Style").and_then(serde_json::Value::as_str);
                let cond_comp = data
                    .get("Component")
                    .and_then(|c| c.get("Component"))
                    .and_then(serde_json::Value::as_str);
                let active_style = match cond_comp {
                    Some("Player") => {
                        self.player_combat_style
                            .as_deref()
                            .or(if !self.raw.is_enemy {
                                self.combat_style.as_deref()
                            } else {
                                None
                            })
                    }
                    Some("Enemy") => self
                        .enemy_combat_style
                        .as_deref()
                        .or(self.enemy_style.as_deref())
                        .or(if self.raw.is_enemy {
                            self.combat_style.as_deref()
                        } else {
                            None
                        }),
                    _ => self.combat_style.as_deref(),
                };
                if target.is_some() && active_style == target {
                    1.0
                } else {
                    0.0
                }
            }
            "MelvorBase:CharacterUsingStance" => {
                let target = data.get("Stance").and_then(serde_json::Value::as_str);
                let cond_comp = data
                    .get("Component")
                    .and_then(|c| c.get("Component"))
                    .and_then(serde_json::Value::as_str);
                let active_stance = match cond_comp {
                    Some("Player") => {
                        self.player_attack_stance
                            .as_deref()
                            .or(if !self.raw.is_enemy {
                                self.attack_stance.as_deref()
                            } else {
                                None
                            })
                    }
                    Some("Enemy") => self
                        .enemy_attack_stance
                        .as_deref()
                        .or(if self.raw.is_enemy {
                            self.attack_stance.as_deref()
                        } else {
                            None
                        }),
                    _ => self.attack_stance.as_deref(),
                };
                if target.is_some() && active_stance == target {
                    1.0
                } else {
                    0.0
                }
            }
            "MelvorBase:CombatInArea" => {
                if self.combat_area_id.is_none() && self.combat_area_category_id.is_none() {
                    return 0.0;
                }
                let area = data.get("Area").and_then(serde_json::Value::as_str);
                let cat = data.get("Category").and_then(serde_json::Value::as_str);
                let area_ok = area.is_none_or(|a| self.combat_area_id.as_deref() == Some(a));
                let cat_ok = cat.is_none_or(|c| self.combat_area_category_id.as_deref() == Some(c));
                if area_ok && cat_ok { 1.0 } else { 0.0 }
            }
            "MelvorBase:EquipmentSlotEquipped" => {
                let Some(slot) = data.get("Slot").and_then(serde_json::Value::as_str) else {
                    return 0.0;
                };
                if self.active_equipment_slots.contains(slot)
                    && !self.occupied_only_equipment_slots.contains(slot)
                {
                    1.0
                } else {
                    0.0
                }
            }
            "MelvorBase:FightingSlayerTask" => {
                if !self.raw.fighting_slayer_task {
                    return 0.0;
                }
                let style = data.get("PlayerStyle").and_then(serde_json::Value::as_str);
                let active_player_style =
                    self.player_combat_style
                        .as_deref()
                        .or(if !self.raw.is_enemy {
                            self.combat_style.as_deref()
                        } else {
                            None
                        });
                if style.is_none_or(|s| active_player_style == Some(s)) {
                    1.0
                } else {
                    0.0
                }
            }
            "MelvorBase:PrayerActive" => {
                let prayer = data.get("Prayer").and_then(serde_json::Value::as_str);
                match prayer {
                    None => {
                        if self.active_prayers.is_empty() {
                            0.0
                        } else {
                            1.0
                        }
                    }
                    Some(p) => {
                        if self.active_prayers.contains(p) {
                            1.0
                        } else {
                            0.0
                        }
                    }
                }
            }
            "MelvorBase:UsingSpell" => {
                let target = data.get("Spell").and_then(serde_json::Value::as_str);
                if target.is_some() && self.spell_id.as_deref() == target {
                    1.0
                } else {
                    0.0
                }
            }
            "MelvorBase:DaySegment" => {
                let target = data
                    .get("DaySegment")
                    .or_else(|| data.get("Segment"))
                    .and_then(serde_json::Value::as_str);
                let Some(seg_id) = target else {
                    return 0.0;
                };
                match &self.time_weather {
                    TimeWeatherConfig::Pinned {
                        day_segment: Some(pinned),
                        ..
                    } => {
                        if pinned == seg_id {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    TimeWeatherConfig::AverageFullCycle
                    | TimeWeatherConfig::Pinned {
                        day_segment: None, ..
                    } => self.day_segment_weights.get(seg_id).copied().unwrap_or(0.0),
                }
            }
            "MelvorBase:Weather" => {
                let target = data
                    .get("Weather")
                    .or_else(|| data.get("WeatherType"))
                    .and_then(serde_json::Value::as_str);
                let Some(weather_id) = target else {
                    return 0.0;
                };
                match &self.time_weather {
                    TimeWeatherConfig::Pinned {
                        weather_type: Some(pinned),
                        ..
                    } => {
                        if pinned == weather_id {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    TimeWeatherConfig::AverageFullCycle
                    | TimeWeatherConfig::Pinned {
                        weather_type: None, ..
                    } => self.weather_weights.get(weather_id).copied().unwrap_or(0.0),
                }
            }
            other => {
                unmodeled.push(SchemaWarning {
                    kind: SchemaWarningKind::UnknownCondition,
                    path: source_path.to_string(),
                    key: other.to_string(),
                    detail: format!(
                        "Unmodeled runtime modifier condition `{other}` evaluated conservatively as inactive"
                    ),
                });
                0.0
            }
        }
    }
}

fn matches_opt(val: &serde_json::Value, active: Option<&str>) -> bool {
    let Some(target) = val.as_str() else {
        return false;
    };
    active == Some(target)
}

fn evaluate_scaling(
    scaling: Option<&TypedData>,
    profile: &PlayerProfile,
    unmodeled: &mut Vec<SchemaWarning>,
    source_path: &str,
) -> f64 {
    let Some(scaling) = scaling else {
        return 1.0;
    };
    match scaling.kind.as_str() {
        "MelvorBase:Level" => {
            let entity = scaling
                .data
                .get("Experience")
                .and_then(|e| e.get("Entity"))
                .and_then(serde_json::Value::as_str)
                .or_else(|| {
                    scaling
                        .data
                        .get("Skill")
                        .and_then(serde_json::Value::as_str)
                });
            match entity {
                Some(skill_id) => f64::from(profile.skill_level(skill_id)),
                None => 0.0,
            }
        }
        other => {
            unmodeled.push(SchemaWarning {
                kind: SchemaWarningKind::UnknownScaling,
                path: source_path.to_string(),
                key: other.to_string(),
                detail: format!(
                    "Unmodeled runtime modifier scaling `{other}` defaulted to factor 1.0"
                ),
            });
            1.0
        }
    }
}

// ==================== Modifier Collector ====================

mod combat_queries;
pub(crate) use combat_queries::CombatQueries;
use combat_queries::CombatSelectors;
#[cfg(test)]
mod selection_tests;

/// Secondary queries in a fight ask for a few values under a changed
/// context (e.g. one rune or combat level). Keep the ordinary aggregation
/// order, conditions and caps. Only omit independent contributions.
#[derive(Clone, Copy)]
enum StatSelection<'a> {
    Names {
        stats_type: &'a str,
        names: &'a [&'a str],
    },
    Types(&'a [&'a str]),
}

impl StatSelection<'_> {
    fn contains(self, stats_type: &str, name: &str) -> bool {
        match self {
            Self::Names {
                stats_type: ty,
                names,
            } => ty == stats_type && names.contains(&name),
            Self::Types(types) => types.contains(&stats_type),
        }
    }

    fn needs(self, stats_type: &str, name: &str) -> bool {
        // Pass two reads these raw sums before applying the final modifiers.
        self.contains(stats_type, name)
            || matches!(
                (stats_type, name),
                (
                    "MelvorBase:CombatAreas",
                    "DisableAreaEffect" | "FlatAreaEffectMagnitude"
                ) | ("MelvorBase:Agility", "FlatObstacleDifficulty")
            )
    }
}

#[inline]
fn matches_stat_key(key: &str, stats_type: &str, name: &str) -> bool {
    let a = stats_type.len();
    key.len() == a + 2 + name.len()
        && key.as_bytes()[a] == b':'
        && key.as_bytes()[a + 1] == b':'
        && &key[..a] == stats_type
        && &key[a + 2..] == name
}

enum GlobalNumAccum {
    One(f64),
    Many(Vec<f64>),
}

impl GlobalNumAccum {
    #[inline]
    fn push(&mut self, val: f64) {
        match self {
            Self::One(first) => *self = Self::Many(vec![*first, val]),
            Self::Many(vals) => vals.push(val),
        }
    }

    #[inline]
    fn sum(&self) -> f64 {
        match self {
            Self::One(v) => *v,
            Self::Many(vals) => vals.iter().copied().sum(),
        }
    }

    #[inline]
    fn add_into(&self, acc: &mut f64) {
        match self {
            Self::One(v) => *acc += *v,
            Self::Many(vals) => {
                for &v in vals {
                    *acc += v;
                }
            }
        }
    }
}

struct Collector<'a, 'sel, 'query> {
    selectors: Option<&'query mut CombatSelectors>,
    selection: Option<StatSelection<'sel>>,
    numeric_only: bool,
    profile: &'a PlayerProfile,
    resolved: &'a ResolvedContext<'a>,
    global_contribs: BTreeMap<String, Vec<ModifierContribution>>,
    component_contribs: BTreeMap<String, Vec<ModifierContribution>>,
    global_nums: Vec<(&'static str, Vec<f64>)>,
    component_nums: Vec<(String, Vec<f64>)>,
    all_global_nums: FxHashMap<String, GlobalNumAccum>,
    all_component_nums: FxHashMap<String, f64>,
    key_buf: String,
    unmodeled: Vec<SchemaWarning>,
}

impl<'a, 'sel, 'query> Collector<'a, 'sel, 'query> {
    fn new(
        catalog: &GameCatalog,
        profile: &'a PlayerProfile,
        resolved: &'a ResolvedContext<'a>,
        selection: Option<StatSelection<'sel>>,
        selectors: Option<&'query mut CombatSelectors>,
        numeric_only: bool,
    ) -> Self {
        let numeric_only = numeric_only || selection.is_some();
        let unmodeled: Vec<SchemaWarning> = if numeric_only {
            Vec::new()
        } else {
            catalog
                .unmodeled_schema_warnings
                .iter()
                .filter(|w| {
                    matches!(
                        w.kind,
                        SchemaWarningKind::UnknownModifier
                            | SchemaWarningKind::UnknownCondition
                            | SchemaWarningKind::UnknownScaling
                    )
                })
                .cloned()
                .collect()
        };

        Self {
            selection,
            selectors,
            numeric_only,
            profile,
            resolved,
            global_contribs: BTreeMap::new(),
            component_contribs: BTreeMap::new(),
            global_nums: Vec::new(),
            component_nums: Vec::new(),
            all_global_nums: FxHashMap::default(),
            all_component_nums: FxHashMap::default(),
            key_buf: String::new(),
            unmodeled,
        }
    }

    fn apply_bundle(
        &mut self,
        source_kind: ModifierSourceKind,
        source_id: &str,
        source_name: &str,
        bundle: &ModifierBundle,
        source_multiplier: f64,
        binding: &TemplateBinding<'_>,
    ) {
        if source_multiplier == 0.0 {
            return;
        }
        for g in &bundle.global {
            self.apply_global(source_kind, source_id, source_name, g, source_multiplier);
        }
        for c in &bundle.component {
            self.apply_component(
                source_kind,
                source_id,
                source_name,
                c,
                source_multiplier,
                binding,
            );
        }
    }

    fn apply_components(
        &mut self,
        source_kind: ModifierSourceKind,
        source_id: &str,
        source_name: &str,
        mods: &[ComponentModifier],
        source_multiplier: f64,
        binding: &TemplateBinding<'_>,
    ) {
        if source_multiplier == 0.0 {
            return;
        }
        for c in mods {
            self.apply_component(
                source_kind,
                source_id,
                source_name,
                c,
                source_multiplier,
                binding,
            );
        }
    }

    fn apply_global(
        &mut self,
        source_kind: ModifierSourceKind,
        source_id: &str,
        source_name: &str,
        modifier: &GlobalModifier,
        source_multiplier: f64,
    ) {
        let matched_group: Option<&'static str> = if let Some(selection) = self.selection {
            GLOBAL_STAT_GROUP_ATTACHMENTS
                .iter()
                .find(|(group, targets)| {
                    *group == modifier.stat_group
                        && targets
                            .iter()
                            .any(|(ty, name)| selection.contains(ty, name))
                })
                .map(|(group, _)| *group)
        } else {
            None
        };
        if self.selection.is_some() && matched_group.is_none() {
            return;
        }
        if !self.numeric_only && !is_known_global_stat_group(&modifier.stat_group) {
            self.unmodeled.push(SchemaWarning {
                kind: SchemaWarningKind::UnknownModifier,
                path: format!("{source_kind:?}:{source_id}"),
                key: modifier.stat_group.clone(),
                detail: format!("Unmodeled global stat group `{}`", modifier.stat_group),
            });
        }
        let cond_weight = self.resolved.evaluate_condition(
            modifier.condition.as_ref(),
            &mut self.unmodeled,
            source_id,
        );
        if cond_weight == 0.0 {
            return;
        }
        let scaling = evaluate_scaling(
            modifier.scaling.as_ref(),
            self.profile,
            &mut self.unmodeled,
            source_id,
        );
        let effective = modifier.value * source_multiplier * scaling * cond_weight;
        if !effective.is_finite() || effective == 0.0 {
            return;
        }
        if self.numeric_only {
            if let Some(group_static) = matched_group {
                if let Some((_, vals)) = self
                    .global_nums
                    .iter_mut()
                    .find(|(g, _)| *g == group_static)
                {
                    vals.push(effective);
                } else {
                    self.global_nums.push((group_static, vec![effective]));
                }
            } else if let Some(acc) = self.all_global_nums.get_mut(modifier.stat_group.as_str()) {
                acc.push(effective);
            } else {
                self.all_global_nums
                    .insert(modifier.stat_group.clone(), GlobalNumAccum::One(effective));
            }
            return;
        }
        self.global_contribs
            .entry(modifier.stat_group.clone())
            .or_default()
            .push(ModifierContribution {
                source_kind,
                source_id: source_id.to_string(),
                source_name: source_name.to_string(),
                base_value: modifier.value,
                source_multiplier,
                scaling_factor: scaling,
                condition_weight: cond_weight,
                effective_value: effective,
                via_stat_group: None,
            });
    }

    fn apply_component(
        &mut self,
        source_kind: ModifierSourceKind,
        source_id: &str,
        source_name: &str,
        modifier: &ComponentModifier,
        source_multiplier: f64,
        binding: &TemplateBinding<'_>,
    ) {
        if let Some(selection) = self.selection
            && !selection.needs(&modifier.stat.stats_type, &modifier.stat.name)
        {
            return;
        }
        if !self.numeric_only
            && !is_known_component_stat(&modifier.stat.stats_type, &modifier.stat.name)
        {
            let full = component_stat_key(&modifier.stat.stats_type, &modifier.stat.name);
            self.unmodeled.push(SchemaWarning {
                kind: SchemaWarningKind::UnknownModifier,
                path: format!("{source_kind:?}:{source_id}"),
                key: full.clone(),
                detail: format!("Unmodeled component stat `{full}`"),
            });
        }
        if let Some(selectors) = &mut self.selectors {
            selectors.record(modifier);
        }
        if !self.resolved.matches_component_modifier(modifier, binding) {
            return;
        }
        let cond_weight = self.resolved.evaluate_condition(
            modifier.condition.as_ref(),
            &mut self.unmodeled,
            source_id,
        );
        if cond_weight == 0.0 {
            return;
        }
        let scaling = evaluate_scaling(
            modifier.scaling.as_ref(),
            self.profile,
            &mut self.unmodeled,
            source_id,
        );
        let effective = modifier.value * source_multiplier * scaling * cond_weight;
        if !effective.is_finite() || effective == 0.0 {
            return;
        }
        if self.numeric_only {
            if self.selection.is_some() {
                if let Some((_, vals)) = self.component_nums.iter_mut().find(|(k, _)| {
                    matches_stat_key(k, &modifier.stat.stats_type, &modifier.stat.name)
                }) {
                    vals.push(effective);
                } else {
                    let key = component_stat_key(&modifier.stat.stats_type, &modifier.stat.name);
                    self.component_nums.push((key, vec![effective]));
                }
            } else {
                self.key_buf.clear();
                self.key_buf.push_str(&modifier.stat.stats_type);
                self.key_buf.push_str("::");
                self.key_buf.push_str(&modifier.stat.name);
                if let Some(acc) = self.all_component_nums.get_mut(self.key_buf.as_str()) {
                    *acc += effective;
                } else {
                    self.all_component_nums
                        .insert(self.key_buf.clone(), effective);
                }
            }
            return;
        }
        let key = component_stat_key(&modifier.stat.stats_type, &modifier.stat.name);
        self.component_contribs
            .entry(key)
            .or_default()
            .push(ModifierContribution {
                source_kind,
                source_id: source_id.to_string(),
                source_name: source_name.to_string(),
                base_value: modifier.value,
                source_multiplier,
                scaling_factor: scaling,
                condition_weight: cond_weight,
                effective_value: effective,
                via_stat_group: None,
            });
    }

    fn current_component_sum(&self, stats_type: &str, name: &str) -> f64 {
        if self.numeric_only {
            if self.selection.is_some() {
                return self
                    .component_nums
                    .iter()
                    .find(|(k, _)| matches_stat_key(k, stats_type, name))
                    .map_or(0.0, |(_, v)| v.iter().copied().sum());
            }
            let key = component_stat_key(stats_type, name);
            return self.all_component_nums.get(&key).copied().unwrap_or(0.0);
        }
        let key = component_stat_key(stats_type, name);
        self.component_contribs
            .get(&key)
            .map_or(0.0, |v| v.iter().map(|c| c.effective_value).sum())
    }
}

/// Populates `ctx.active_astrology_bonus_events` and `ctx.active_rare_bonus_events` from `profile`
/// for standalone `aggregate_stats` queries (matching `ActiveBonusesEvent.IsActivated && ChargesLeft > 0`
/// and `ActiveRareBonusesEvent.IsActivated && ChargesLeft > 0`).
pub fn populate_profile_bonus_events(
    ctx: &mut ModifierContext,
    profile: &PlayerProfile,
    skill_id: Option<&str>,
) {
    if ctx.active_astrology_bonus_events.is_empty()
        && let Some(active) = &profile.active_astrology_bonus_event
        && active.is_activated
        && active.charges_left > 0
    {
        ctx.active_astrology_bonus_events
            .push(active.event_id.clone());
    }
    if ctx.active_rare_bonus_events.is_empty() {
        let lookup_key = skill_id
            .map(|s| {
                if is_combat_skill(s) {
                    "MelvorBase:Combat"
                } else {
                    s
                }
            })
            .or_else(|| {
                ctx.skill_id.as_deref().map(|s| {
                    if is_combat_skill(s) {
                        "MelvorBase:Combat"
                    } else {
                        s
                    }
                })
            });
        if let Some(key) = lookup_key
            && let Some(active) = profile.active_rare_bonus_events.get(key)
            && active.is_activated
            && active.charges_left > 0
        {
            ctx.active_rare_bonus_events.push(active.event_id.clone());
        }
    }
}

/// Aggregates all active Global and Component modifiers across every live Melvor Idle 2 source
/// for `(catalog, profile, loadout, ctx)`, recording full provenance, clamps, and unmodeled warnings.
pub fn aggregate_stats(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    ctx: &ModifierContext,
) -> AggregatedStats {
    aggregate_selected(catalog, profile, loadout, ctx, None, None, false)
}

/// Numeric-only aggregation for internal simulations, optimizers, and planners that never
/// inspect `ModifierContribution` provenance or `unmodeled_modifiers`.
pub(crate) fn aggregate_stats_numeric(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    ctx: &ModifierContext,
) -> AggregatedStats {
    let stats = aggregate_selected(catalog, profile, loadout, ctx, None, None, true);
    #[cfg(feature = "verify-stat-selection")]
    {
        let reference = aggregate_stats(catalog, profile, loadout, ctx);
        assert_eq!(stats.global_stats.len(), reference.global_stats.len());
        for (k, r) in &reference.global_stats {
            let v = stats.global_stats.get(k).expect("missing global stat key");
            assert_eq!(
                v.final_value.to_bits(),
                r.final_value.to_bits(),
                "numeric global {k} differs ({} vs {})",
                v.final_value,
                r.final_value
            );
            assert_eq!(
                v.clamped_from.map(f64::to_bits),
                r.clamped_from.map(f64::to_bits)
            );
        }
        assert_eq!(stats.component_stats.len(), reference.component_stats.len());
        for (k, r) in &reference.component_stats {
            let v = stats
                .component_stats
                .get(k)
                .expect("missing component stat key");
            assert_eq!(
                v.final_value.to_bits(),
                r.final_value.to_bits(),
                "numeric component {k} differs ({} vs {})",
                v.final_value,
                r.final_value
            );
            assert_eq!(
                v.clamped_from.map(f64::to_bits),
                r.clamped_from.map(f64::to_bits)
            );
        }
        assert_eq!(
            stats.auto_eat_threshold.final_value.to_bits(),
            reference.auto_eat_threshold.final_value.to_bits()
        );
        assert_eq!(
            stats.auto_eat_limit.final_value.to_bits(),
            reference.auto_eat_limit.final_value.to_bits()
        );
        assert_eq!(
            stats.auto_eat_efficiency.final_value.to_bits(),
            reference.auto_eat_efficiency.final_value.to_bits()
        );
        assert_eq!(
            stats
                .ranching_pack_satisfaction
                .as_ref()
                .map(|b| b.final_value.to_bits()),
            reference
                .ranching_pack_satisfaction
                .as_ref()
                .map(|b| b.final_value.to_bits())
        );
    }
    stats
}

/// Numeric queries never expose a partial breakdown to the stat inspector.
pub(crate) fn component_values<const N: usize>(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    ctx: &ModifierContext,
    stats_type: &str,
    names: [&str; N],
) -> [f64; N] {
    let selection = StatSelection::Names {
        stats_type,
        names: &names,
    };
    let stats = aggregate_selected(catalog, profile, loadout, ctx, Some(selection), None, true);
    let values = names.map(|name| stats.component_value(stats_type, name));
    #[cfg(feature = "verify-stat-selection")]
    {
        let reference = aggregate_stats(catalog, profile, loadout, ctx);
        for (name, value) in names.into_iter().zip(values) {
            let expected = reference.component_value(stats_type, name);
            assert_eq!(
                value.to_bits(),
                expected.to_bits(),
                "{stats_type}::{name} differs from the full breakdown ({value} vs {expected})"
            );
        }
    }
    values
}

/// Internal calculations that read an action and its XP together. Never
/// use this partial result to display the full stat breakdown.
pub(crate) fn action_stats(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    ctx: &ModifierContext,
    types: &[&str],
) -> AggregatedStats {
    let selection = StatSelection::Types(types);
    let stats = aggregate_selected(catalog, profile, loadout, ctx, Some(selection), None, true);
    #[cfg(feature = "verify-stat-selection")]
    {
        let reference = aggregate_stats(catalog, profile, loadout, ctx);
        for key in reference
            .component_stats
            .keys()
            .chain(stats.component_stats.keys())
        {
            if let Some((ty, name)) = key.rsplit_once("::")
                && selection.contains(ty, name)
            {
                assert_eq!(
                    stats.component_value(ty, name).to_bits(),
                    reference.component_value(ty, name).to_bits(),
                    "{key} differs from the full breakdown",
                );
            }
        }
    }
    stats
}

fn aggregate_selected<'a>(
    catalog: &'a GameCatalog,
    profile: &'a PlayerProfile,
    loadout: &'a SkillLoadout,
    ctx: &'a ModifierContext,
    selection: Option<StatSelection<'_>>,
    selectors: Option<&mut CombatSelectors>,
    numeric_only: bool,
) -> AggregatedStats {
    // 1. Validate active equipment slots (12 live slots; strip Tier-1 disabled RingSlot2; handle 2H occupies_slots)
    let mut active_equipment_slots: FxHashSet<&'a str> = FxHashSet::default();
    let mut occupied_only_equipment_slots: FxHashSet<&'a str> = FxHashSet::default();
    let mut active_equipment_items: Vec<(&'a str, &'a str)> =
        Vec::with_capacity(loadout.equipment.len() + 1); // sorted slot -> item_id

    for (slot_id, item_id) in &loadout.equipment {
        if DISABLED_SLOT_IDS.contains(&slot_id.as_str()) {
            continue;
        }
        if !catalog.equipment_slots.is_empty() {
            let Some(slot_def) = catalog.equipment_slots.get(slot_id) else {
                continue;
            };
            if !is_slot_unlocked(
                &slot_def.unlock_requirements,
                profile,
                catalog,
                ctx.ignore_unlock_requirements,
            ) {
                continue;
            }
        }
        // Respect ammo consumable config if this slot holds ammo governed by `loadout.ammo`
        if let Some(ammo_cfg) = &loadout.ammo
            && ammo_cfg.item_id == *item_id
            && !is_consumable_active(ammo_cfg, profile, ctx.require_consumable_stock)
        {
            continue;
        }
        // Respect `extra_consumables` config if this equipment slot or item is governed there
        // (e.g. Offhand Lit Lanterns that are disabled or out of stock).
        if let Some(extra_cfg) = loadout.extra_consumables.get(slot_id).or_else(|| {
            loadout
                .extra_consumables
                .values()
                .find(|c| c.item_id == *item_id)
        }) && !is_consumable_active(extra_cfg, profile, ctx.require_consumable_stock)
        {
            continue;
        }
        active_equipment_slots.insert(slot_id.as_str());
        active_equipment_items.push((slot_id.as_str(), item_id.as_str()));
    }

    // Fall back to `loadout.ammo` (when active) if the `"MelvorBase:Ammo"` equipment slot is unset
    if !loadout.equipment.contains_key("MelvorBase:Ammo")
        && let Some(ammo_cfg) = &loadout.ammo
        && is_consumable_active(ammo_cfg, profile, ctx.require_consumable_stock)
    {
        let ammo_slot_ok = if catalog.equipment_slots.is_empty() {
            true
        } else {
            catalog
                .equipment_slots
                .get("MelvorBase:Ammo")
                .is_some_and(|slot_def| {
                    is_slot_unlocked(
                        &slot_def.unlock_requirements,
                        profile,
                        catalog,
                        ctx.ignore_unlock_requirements,
                    )
                })
        };
        if ammo_slot_ok
            && !active_equipment_items
                .iter()
                .any(|&(_, id)| id == ammo_cfg.item_id.as_str())
        {
            active_equipment_slots.insert("MelvorBase:Ammo");
            if let Err(pos) =
                active_equipment_items.binary_search_by_key(&"MelvorBase:Ammo", |&(slot, _)| slot)
            {
                active_equipment_items.insert(pos, ("MelvorBase:Ammo", ammo_cfg.item_id.as_str()));
            }
        }
    }

    // Identify secondary slots occupied by multi-slot (2H) weapons (e.g., `StoneMallet` with
    // `Type = MelvorBase:Weapon`, `OccupiesSlots = ["MelvorBase:Offhand"]`) so we neither
    // double-count nor falsely satisfy `EquipmentSlotEquipped(Offhand)`.
    let mut skip_duplicate_equip_slots: FxHashSet<&'a str> = FxHashSet::default();
    for &(slot_id, item_id) in &active_equipment_items {
        if let Some(item) = catalog.items.get(item_id)
            && let Some(eq) = &item.capabilities.equipment
            && !eq.occupies_slots.is_empty()
        {
            let is_secondary = eq.occupies_slots.iter().any(|occ| occ == slot_id)
                && catalog
                    .equipment_slots
                    .get(slot_id)
                    .is_none_or(|s| s.fits_type != eq.equipment_type);
            if is_secondary {
                occupied_only_equipment_slots.insert(slot_id);
                skip_duplicate_equip_slots.insert(slot_id);
                continue;
            }
            for occ in &eq.occupies_slots {
                if occ != slot_id {
                    occupied_only_equipment_slots.insert(occ.as_str());
                    if active_equipment_items
                        .iter()
                        .any(|&(s, i)| s == occ.as_str() && i == item_id)
                    {
                        skip_duplicate_equip_slots.insert(occ.as_str());
                    }
                }
            }
        }
    }

    // 2. Validate active prayers (strip Tier-1 disabled UniqueCombatSlot; check slot unlock)
    let mut active_prayers: FxHashSet<&'a str> = FxHashSet::default();
    let mut active_prayer_entries: Vec<(&'a str, &'a str)> = Vec::new();
    for (slot_id, prayer_id) in &loadout.prayers {
        if prayer_is_eligible(
            catalog,
            profile,
            slot_id,
            prayer_id,
            ctx.ignore_unlock_requirements,
        ) && active_prayers.insert(prayer_id.as_str())
        {
            active_prayer_entries.push((slot_id.as_str(), prayer_id.as_str()));
        }
    }

    let resolved = build_resolved_context(
        catalog,
        profile,
        loadout,
        ctx,
        &active_equipment_items,
        &skip_duplicate_equip_slots,
        active_equipment_slots,
        occupied_only_equipment_slots,
        active_prayers,
    );

    let mut collector = Collector::new(
        catalog,
        profile,
        &resolved,
        selection,
        selectors,
        numeric_only,
    );
    let default_binding = TemplateBinding::default();

    // ==================== Source 1: Equipment ====================
    let mut unique_equipped_item_ids: FxHashSet<&'a str> = FxHashSet::default();
    for &(slot_id, item_id) in &active_equipment_items {
        if skip_duplicate_equip_slots.contains(slot_id) {
            continue;
        }
        unique_equipped_item_ids.insert(item_id);
        if let Some(item) = catalog.items.get(item_id)
            && let Some(eq) = &item.capabilities.equipment
            && let Some(bonuses) = &eq.bonuses
        {
            collector.apply_bundle(
                ModifierSourceKind::Equipment,
                &item.id,
                &item.display_name,
                bonuses,
                1.0,
                &default_binding,
            );
        }
    }

    // ==================== Source 2: Toolbelt Slots (175) & Potions ====================
    let potion_item_id = loadout.potion.as_ref().map(|p| p.item_id.as_str());
    let mut toolbelt_items_by_skill: FxHashMap<Option<&'a str>, FxHashSet<&'a str>> =
        FxHashMap::default();
    let mut applied_extra_slots: FxHashSet<&'a str> = FxHashSet::default();
    let mut applied_toolbelt_items: FxHashSet<&'a str> = FxHashSet::default();

    for (slot_id, item_id) in &loadout.toolbelt {
        let slot_skill_id: Option<&'a str> = if !catalog.toolbelt_slots.is_empty() {
            let Some(slot_def) = catalog.toolbelt_slots.get(slot_id) else {
                continue;
            };
            if !is_slot_unlocked(
                &slot_def.unlock_requirements,
                profile,
                catalog,
                ctx.ignore_unlock_requirements,
            ) {
                continue;
            }
            slot_def.skill_id.as_deref().or(ctx.skill_id.as_deref())
        } else {
            ctx.skill_id.as_deref()
        };

        // If this item is governed by `loadout.potion`, apply it once under the Potion step below
        // (prevents double-counting saves that populate both `toolbelt` and `potion`).
        if potion_item_id == Some(item_id.as_str()) {
            continue;
        }

        // Respect `extra_consumables` config if this slot or item is governed there.
        let matched_extra = loadout
            .extra_consumables
            .get_key_value(slot_id)
            .or_else(|| {
                loadout
                    .extra_consumables
                    .iter()
                    .find(|(_, c)| c.item_id == *item_id)
            });
        if let Some((extra_key, extra_cfg)) = matched_extra {
            applied_extra_slots.insert(extra_key.as_str());
            if !is_consumable_active(extra_cfg, profile, ctx.require_consumable_stock) {
                applied_extra_slots.insert(slot_id.as_str());
                continue;
            }
        }
        applied_extra_slots.insert(slot_id.as_str());
        let tb_opt = catalog
            .items
            .get(item_id)
            .and_then(|item| item.capabilities.toolbelt.as_ref());
        if let Some(tb) = tb_opt
            && !is_slot_unlocked(
                &tb.requirements,
                profile,
                catalog,
                ctx.ignore_unlock_requirements,
            )
        {
            continue;
        }
        if !applied_toolbelt_items.insert(item_id.as_str()) {
            continue;
        }
        toolbelt_items_by_skill
            .entry(slot_skill_id)
            .or_default()
            .insert(item_id.as_str());

        if let Some(item) = catalog.items.get(item_id)
            && let Some(tb) = &item.capabilities.toolbelt
            && let Some(bonuses) = &tb.bonuses
        {
            let kind = if slot_id.contains("Potion") || tb.fits_in_slot.contains("Potion") {
                ModifierSourceKind::Potion
            } else {
                ModifierSourceKind::Toolbelt
            };
            collector.apply_bundle(
                kind,
                &item.id,
                &item.display_name,
                bonuses,
                1.0,
                &default_binding,
            );
        }
    }

    // Active Potion (from `loadout.potion`)
    if let Some(potion_cfg) = &loadout.potion
        && is_consumable_active(potion_cfg, profile, ctx.require_consumable_stock)
        && let Some(item) = catalog.items.get(&potion_cfg.item_id)
        && let Some(tb) = &item.capabilities.toolbelt
        && is_slot_unlocked(
            &tb.requirements,
            profile,
            catalog,
            ctx.ignore_unlock_requirements,
        )
        && let Ok(unlocked_slot) = resolve_unlocked_toolbelt_slot(
            catalog,
            profile,
            tb,
            ctx.skill_id.as_deref(),
            ctx.ignore_unlock_requirements,
        )
    {
        let skill_key = unlocked_slot
            .and_then(|s| s.skill_id.as_deref())
            .or(ctx.skill_id.as_deref());
        applied_toolbelt_items.insert(item.id.as_str());
        toolbelt_items_by_skill
            .entry(skill_key)
            .or_default()
            .insert(item.id.as_str());
        if let Some(bonuses) = &tb.bonuses {
            collector.apply_bundle(
                ModifierSourceKind::Potion,
                &item.id,
                &item.display_name,
                bonuses,
                1.0,
                &default_binding,
            );
        }
    }

    // Extra consumables configured outside `loadout.toolbelt`
    for (slot_id, extra_cfg) in &loadout.extra_consumables {
        if applied_extra_slots.contains(slot_id.as_str())
            || applied_toolbelt_items.contains(extra_cfg.item_id.as_str())
        {
            continue;
        }
        if !is_consumable_active(extra_cfg, profile, ctx.require_consumable_stock) {
            continue;
        }
        if let Some(item) = catalog.items.get(&extra_cfg.item_id)
            && let Some(tb) = &item.capabilities.toolbelt
        {
            if !is_slot_unlocked(
                &tb.requirements,
                profile,
                catalog,
                ctx.ignore_unlock_requirements,
            ) {
                continue;
            }
            let slot_skill_id = if let Some(slot_def) = catalog.toolbelt_slots.get(slot_id) {
                if !is_slot_unlocked(
                    &slot_def.unlock_requirements,
                    profile,
                    catalog,
                    ctx.ignore_unlock_requirements,
                ) {
                    continue;
                }
                slot_def.skill_id.as_deref().or(ctx.skill_id.as_deref())
            } else {
                let Ok(unlocked_slot) = resolve_unlocked_toolbelt_slot(
                    catalog,
                    profile,
                    tb,
                    ctx.skill_id.as_deref(),
                    ctx.ignore_unlock_requirements,
                ) else {
                    continue;
                };
                unlocked_slot
                    .and_then(|s| s.skill_id.as_deref())
                    .or(ctx.skill_id.as_deref())
            };
            applied_toolbelt_items.insert(item.id.as_str());
            toolbelt_items_by_skill
                .entry(slot_skill_id)
                .or_default()
                .insert(item.id.as_str());
            if let Some(bonuses) = &tb.bonuses {
                collector.apply_bundle(
                    ModifierSourceKind::Toolbelt,
                    &item.id,
                    &item.display_name,
                    bonuses,
                    1.0,
                    &default_binding,
                );
            }
        }
    }

    // ==================== Source 3: Equipment & Toolbelt Set Bonuses (42 sets) ====================
    let req_lookup = catalog.acquisition_index.lookup();
    let eval_set_bonus = |collector: &mut Collector<'_, '_, '_>,
                          set_bonus: &mi2_data::EquipmentSetBonus| {
        let applies_to_equipment = set_bonus.applies_to.is_empty()
            || set_bonus
                .applies_to
                .iter()
                .any(|c| c.entity == "MelvorBase:Combat" && c.component == "Equipment");
        let eq_count = if applies_to_equipment {
            set_bonus
                .items
                .iter()
                .filter(|id| unique_equipped_item_ids.contains(id.as_str()))
                .count() as u32
        } else {
            0
        };
        let tb_count = toolbelt_items_by_skill
            .iter()
            .filter(|(skill_opt, _)| {
                set_bonus.applies_to.is_empty()
                    || skill_opt.is_some_and(|skill| {
                        set_bonus
                            .applies_to
                            .iter()
                            .any(|c| c.entity == skill && c.component == "Toolbelt")
                    })
            })
            .map(|(_, items)| {
                set_bonus
                    .items
                    .iter()
                    .filter(|id| items.contains(id.as_str()))
                    .count() as u32
            })
            .max()
            .unwrap_or(0);
        for tier in &set_bonus.bonuses {
            if eq_count >= tier.item_count || tb_count >= tier.item_count {
                if collector.numeric_only {
                    collector.apply_bundle(
                        ModifierSourceKind::SetBonus,
                        &set_bonus.id,
                        "",
                        &tier.modifiers,
                        1.0,
                        &default_binding,
                    );
                } else {
                    let owned = format!("{} ({}-piece)", set_bonus.display_name, tier.item_count);
                    collector.apply_bundle(
                        ModifierSourceKind::SetBonus,
                        &set_bonus.id,
                        &owned,
                        &tier.modifiers,
                        1.0,
                        &default_binding,
                    );
                }
            }
        }
    };
    if req_lookup.set_bonus_count == catalog.equipment_set_bonuses.len()
        && req_lookup.set_bonus_ordered.len() <= 64
    {
        let mut mask = req_lookup.zero_count_set_bonus_mask;
        for &id in &unique_equipped_item_ids {
            if let Some(indices) = req_lookup.item_to_set_bonuses.get(id) {
                for &idx in indices {
                    mask |= 1u64 << idx;
                }
            }
        }
        for items in toolbelt_items_by_skill.values() {
            for &id in items {
                if let Some(indices) = req_lookup.item_to_set_bonuses.get(id) {
                    for &idx in indices {
                        mask |= 1u64 << idx;
                    }
                }
            }
        }
        #[cfg(feature = "verify-stat-selection")]
        let checked_mask = mask;
        while mask != 0 {
            let idx = mask.trailing_zeros() as usize;
            mask &= mask - 1;
            if let Some(set_bonus) = catalog
                .equipment_set_bonuses
                .get(&req_lookup.set_bonus_ordered[idx])
            {
                eval_set_bonus(&mut collector, set_bonus);
            }
        }
        #[cfg(feature = "verify-stat-selection")]
        for (idx, set_bonus) in catalog.equipment_set_bonuses.values().enumerate() {
            if (checked_mask & (1u64 << idx)) != 0 {
                continue;
            }
            let eq_count = set_bonus
                .items
                .iter()
                .filter(|id| unique_equipped_item_ids.contains(id.as_str()))
                .count() as u32;
            let tb_count = toolbelt_items_by_skill
                .iter()
                .map(|(_, items)| {
                    set_bonus
                        .items
                        .iter()
                        .filter(|id| items.contains(id.as_str()))
                        .count() as u32
                })
                .max()
                .unwrap_or(0);
            for tier in &set_bonus.bonuses {
                assert!(
                    eq_count < tier.item_count && tb_count < tier.item_count,
                    "Source 3 inverted index skipped active set bonus {}",
                    set_bonus.id
                );
            }
        }
    } else {
        for set_bonus in catalog.equipment_set_bonuses.values() {
            eval_set_bonus(&mut collector, set_bonus);
        }
    }

    // ==================== Source 4: Prayers ====================
    for &(_slot_id, prayer_id) in &active_prayer_entries {
        if let Some(prayer) = catalog.prayers.get(prayer_id)
            && let Some(bonuses) = &prayer.bonuses
        {
            collector.apply_bundle(
                ModifierSourceKind::Prayer,
                &prayer.id,
                &prayer.display_name,
                bonuses,
                1.0,
                &default_binding,
            );
        }
    }

    // ==================== Source 5: Food Passive Bonuses ====================
    if let Some(food_cfg) = &loadout.food
        && is_consumable_active(food_cfg, profile, ctx.require_consumable_stock)
        && let Some(item) = catalog.items.get(&food_cfg.item_id)
        && let Some(food_cap) = &item.capabilities.food
        && let Some(bonuses) = &food_cap.bonuses
        && food_cap.bonuses_component.as_ref().is_none_or(|cref| {
            resolved
                .active_components
                .contains(&(cref.entity.as_str(), cref.component.as_str()))
        })
    {
        collector.apply_bundle(
            ModifierSourceKind::Food,
            &item.id,
            &item.display_name,
            bonuses,
            1.0,
            &default_binding,
        );
    }

    // ==================== Source 6: Shop Purchases (multiplier = purchase count) ====================
    let mut shop_ids: Vec<&String> = profile.shop_purchases.keys().collect();
    shop_ids.sort();
    for purchase_id in shop_ids {
        if DISABLED_SHOP_IDS.contains(&purchase_id.as_str()) {
            continue;
        }
        let count = profile.shop_purchase_count(purchase_id);
        if count == 0 {
            continue;
        }
        if let Some(sp) = catalog.shop_purchases.get(purchase_id)
            && let Some(bonuses) = &sp.provides.bonuses
        {
            collector.apply_bundle(
                ModifierSourceKind::Shop,
                &sp.id,
                &sp.display_name,
                bonuses,
                f64::from(count),
                &default_binding,
            );
        }
    }

    // ==================== Source 7: Mastery Guild Ranks & Bonuses ====================
    let index_fresh = req_lookup.mastery_bonus_count == catalog.mastery_guild_bonuses.len()
        && req_lookup.mastery_rank_count == catalog.mastery_guild_ranks.len();
    let eval_mastery_bonus = |collector: &mut Collector<'_, '_, '_>,
                              bonus: &mi2_data::MasteryGuildBonus| {
        let Some(bonuses) = &bonus.rewards.bonuses else {
            return;
        };
        let active = profile.mastery_guild_bonuses.contains(&bonus.id)
            || (!bonus.requirements.is_empty()
                && requirements_met(&bonus.requirements, profile, catalog));
        if active {
            collector.apply_bundle(
                ModifierSourceKind::MasteryGuild,
                &bonus.id,
                &bonus.display_name,
                bonuses,
                1.0,
                &default_binding,
            );
        }
    };
    if index_fresh {
        if !(profile.mastery_guild_bonuses.is_empty()
            && profile.mastery_guild_ranks.is_empty()
            && req_lookup.mastery_bonuses_always_check.is_empty())
        {
            if req_lookup.mastery_bonuses_ordered.len() <= 256 {
                let mut bits = [0u64; 4];
                for &idx in &req_lookup.mastery_bonuses_always_check {
                    bits[idx >> 6] |= 1u64 << (idx & 63);
                }
                for skill_id in profile.mastery_guild_ranks.keys() {
                    if let Some(indices) = req_lookup.mastery_bonuses_by_skill.get(skill_id) {
                        for &idx in indices {
                            bits[idx >> 6] |= 1u64 << (idx & 63);
                        }
                    }
                }
                for bonus_id in &profile.mastery_guild_bonuses {
                    if let Some(&idx) = req_lookup.mastery_bonus_index.get(bonus_id) {
                        bits[idx >> 6] |= 1u64 << (idx & 63);
                    }
                }
                #[cfg(feature = "verify-stat-selection")]
                let checked_bits = bits;
                for (word_idx, word) in bits.iter().copied().enumerate() {
                    let mut w = word;
                    while w != 0 {
                        let bit = w.trailing_zeros() as usize;
                        w &= w - 1;
                        let idx = (word_idx << 6) | bit;
                        if let Some(bonus) = catalog
                            .mastery_guild_bonuses
                            .get(&req_lookup.mastery_bonuses_ordered[idx])
                        {
                            eval_mastery_bonus(&mut collector, bonus);
                        }
                    }
                }
                #[cfg(feature = "verify-stat-selection")]
                for (idx, bonus_id) in req_lookup.mastery_bonuses_ordered.iter().enumerate() {
                    if (checked_bits[idx >> 6] & (1u64 << (idx & 63))) != 0 {
                        continue;
                    }
                    if let Some(bonus) = catalog.mastery_guild_bonuses.get(bonus_id) {
                        let active = profile.mastery_guild_bonuses.contains(&bonus.id)
                            || (!bonus.requirements.is_empty()
                                && requirements_met(&bonus.requirements, profile, catalog));
                        assert!(
                            !active,
                            "Source 7 per-skill index skipped active bonus {}",
                            bonus.id
                        );
                    }
                }
            } else {
                for bonus in catalog.mastery_guild_bonuses.values() {
                    eval_mastery_bonus(&mut collector, bonus);
                }
            }
        } else {
            #[cfg(feature = "verify-stat-selection")]
            for bonus in catalog.mastery_guild_bonuses.values() {
                if bonus.rewards.bonuses.is_none() {
                    continue;
                }
                let active = profile.mastery_guild_bonuses.contains(&bonus.id)
                    || (!bonus.requirements.is_empty()
                        && requirements_met(&bonus.requirements, profile, catalog));
                assert!(
                    !active,
                    "Source 7 fast-skip missed active bonus {}",
                    bonus.id
                );
            }
        }
    } else {
        for bonus in catalog.mastery_guild_bonuses.values() {
            eval_mastery_bonus(&mut collector, bonus);
        }
    }

    // ==================== Source 8: Pets ====================
    for pet_id in &profile.owned_pets {
        if let Some(pet) = catalog.pets.get(pet_id)
            && let Some(bonuses) = &pet.bonuses
        {
            collector.apply_bundle(
                ModifierSourceKind::Pet,
                &pet.id,
                &pet.display_name,
                bonuses,
                1.0,
                &default_binding,
            );
        }
    }

    // ==================== Source 9: Astrology Nodes & PerMinorNodeBonuses ====================
    let mut const_ids: Vec<&String> = profile.astrology_constellations.keys().collect();
    const_ids.sort();
    for const_id in const_ids {
        let Some(state) = profile.astrology_constellations.get(const_id) else {
            continue;
        };
        for minor_id in &state.unlocked_minor_nodes {
            if let Some(node) = catalog.astrology_nodes.get(minor_id)
                && let Some(bonuses) = &node.bonuses
            {
                collector.apply_bundle(
                    ModifierSourceKind::AstrologyNode,
                    &node.id,
                    &node.display_name,
                    bonuses,
                    1.0,
                    &default_binding,
                );
            }
        }
        for major_id in &state.unlocked_major_nodes {
            if let Some(node) = catalog.astrology_nodes.get(major_id)
                && let Some(bonuses) = &node.bonuses
            {
                collector.apply_bundle(
                    ModifierSourceKind::AstrologyNode,
                    &node.id,
                    &node.display_name,
                    bonuses,
                    1.0,
                    &default_binding,
                );
            }
        }
        if let Some(constellation) = catalog.astrology_constellations.get(const_id)
            && let Some(per_minor) = &constellation.per_minor_node_bonuses
        {
            let minor_count = if constellation.minor_nodes.is_empty() {
                state.unlocked_minor_nodes.len()
            } else {
                state
                    .unlocked_minor_nodes
                    .iter()
                    .filter(|id| constellation.minor_nodes.contains(*id))
                    .count()
            };
            if minor_count > 0 {
                collector.apply_bundle(
                    ModifierSourceKind::AstrologyPerMinorNode,
                    &constellation.id,
                    &format!("{} (Per Minor Node)", constellation.display_name),
                    per_minor,
                    minor_count as f64,
                    &default_binding,
                );
            }
        }
    }

    // ==================== Source 10: Fishing Bait ====================
    if ctx.skill_id.as_deref() == Some("MelvorBase:Fishing")
        && let Some(bait_cfg) = &loadout.bait
        && is_consumable_active(bait_cfg, profile, ctx.require_consumable_stock)
        && let Some(item) = catalog.items.get(&bait_cfg.item_id)
        && let Some(fb) = &item.capabilities.fishing_bait
        && let Some(bonuses) = &fb.bonuses
    {
        collector.apply_bundle(
            ModifierSourceKind::FishingBait,
            &item.id,
            &item.display_name,
            bonuses,
            1.0,
            &default_binding,
        );
    }

    // ==================== Source 11: Hunting Journal, Trapless, Bait, Trap & Fail Bonuses ====================
    if let Some(animal_id) = resolved.hunting_animal_id.as_deref()
        && let Some(animal) = catalog.hunting_animals.get(animal_id)
    {
        // Hunting Journal Bonuses (UnlockLevel <= journal_level when log_to_journal)
        if animal.log_to_journal {
            let journal_level = profile
                .hunting_journal
                .get(&animal.id)
                .map_or(1, |j| j.journal_level);
            for jbonus in catalog.hunting_journal_bonuses.values() {
                if jbonus.unlock_level <= journal_level {
                    collector.apply_components(
                        ModifierSourceKind::HuntingJournal,
                        &jbonus.id,
                        &format!("{} Journal Lv.{}", animal.display_name, jbonus.unlock_level),
                        &jbonus.journal_modifier_template,
                        1.0,
                        &default_binding,
                    );
                }
            }
        }

        // Trapless vs Trap + TrapFailCount
        let trapless_active = loadout.trapless_enabled
            && animal.enable_trapless
            && is_slot_unlocked(
                &animal.trapless_requirements,
                profile,
                catalog,
                ctx.ignore_unlock_requirements,
            );
        if trapless_active {
            collector.apply_components(
                ModifierSourceKind::HuntingTrapless,
                &animal.id,
                &format!("{} (Trapless)", animal.display_name),
                &animal.trapless_bonuses,
                1.0,
                &default_binding,
            );
        } else if let Some(trap_cfg) = &loadout.trap
            && is_consumable_active(trap_cfg, profile, ctx.require_consumable_stock)
            && let Some(trap_item) = catalog.items.get(&trap_cfg.item_id)
            && let Some(ht) = &trap_item.capabilities.hunting_trap
            && animal.trap_type.as_deref() == Some(ht.trap_type.as_str())
        {
            collector.apply_components(
                ModifierSourceKind::HuntingTrap,
                &trap_item.id,
                &trap_item.display_name,
                &ht.trap_bonuses,
                1.0,
                &default_binding,
            );
            if ctx.hunting_trap_fail_count > 0 {
                collector.apply_components(
                    ModifierSourceKind::HuntingTrapFail,
                    &trap_item.id,
                    &format!("{} (Trap Fail Bonus)", trap_item.display_name),
                    &ht.fail_bonuses,
                    f64::from(ctx.hunting_trap_fail_count),
                    &default_binding,
                );
            }
        }

        // Preferred Bait Modifier Template
        let bait_active = ctx.hunting_bait_active
            || loadout.bait.as_ref().is_some_and(|bait_cfg| {
                is_consumable_active(bait_cfg, profile, ctx.require_consumable_stock)
                    && animal.preferred_bait.as_deref() == Some(bait_cfg.item_id.as_str())
            });
        if bait_active && !animal.bait_modifier_template.is_empty() {
            collector.apply_components(
                ModifierSourceKind::HuntingBait,
                &animal.id,
                &format!("{} (Preferred Bait)", animal.display_name),
                &animal.bait_modifier_template,
                1.0,
                &default_binding,
            );
        }
    }

    // ==================== Source 12: Thieving Distractions & Heist Bonuses ====================
    if ctx.skill_id.as_deref() == Some("MelvorBase:Thieving") {
        for loc in catalog.thieving_locations.values() {
            for dist_id in &loc.available_distractions {
                let Some(dist) = catalog.thieving_distractions.get(dist_id) else {
                    continue;
                };
                let derived_ok = (!dist.requirements.is_empty()
                    || dist.linked_shop_purchase.is_some())
                    && dist
                        .linked_shop_purchase
                        .as_deref()
                        .is_none_or(|p| profile.shop_purchase_count(p) > 0)
                    && requirements_met(&dist.requirements, profile, catalog);
                if !profile.thieving_distractions.contains(dist_id) && !derived_ok {
                    continue;
                }
                let binding = TemplateBinding {
                    category_id: Some(&loc.id),
                    ..Default::default()
                };
                collector.apply_components(
                    ModifierSourceKind::ThievingDistraction,
                    &dist.id,
                    &dist.display_name,
                    &dist.bonuses,
                    1.0,
                    &binding,
                );
            }
        }
        for recipe in catalog.thieving_recipes.values() {
            for heist_id in &recipe.heist_bonuses {
                let Some(heist) = catalog.thieving_heist_bonuses.get(heist_id) else {
                    continue;
                };
                let derived_ok = !heist.requirements.is_empty()
                    && requirements_met(&heist.requirements, profile, catalog);
                if !profile.thieving_heist_bonuses.contains(heist_id) && !derived_ok {
                    continue;
                }
                let binding = TemplateBinding {
                    recipe_id: Some(&recipe.id),
                    ..Default::default()
                };
                collector.apply_components(
                    ModifierSourceKind::ThievingHeist,
                    &heist.id,
                    &heist.display_name,
                    &heist.bonuses,
                    1.0,
                    &binding,
                );
            }
        }
    }

    // ==================== Source 13: Farming Watering & Compost (plot-scoped) ====================
    if let Some(plot_id) = resolved.farming_plot_id.as_deref() {
        let plot_binding = TemplateBinding {
            plot_id: Some(plot_id),
            ..Default::default()
        };
        let plot_cat = catalog
            .farming_plots
            .get(plot_id)
            .and_then(|plot| catalog.farming_categories.get(&plot.category));
        let plot_watered = ctx.farming_watered
            || (!ctx.suppress_profile_compost
                && profile
                    .farming
                    .plot_assignments
                    .get(plot_id)
                    .is_some_and(|a| a.is_watered || a.auto_water));
        if plot_watered
            && let Some(cat) = plot_cat
            && cat.can_water
        {
            collector.apply_components(
                ModifierSourceKind::FarmingWatering,
                &cat.id,
                &format!("{} (Watering)", cat.display_name),
                &cat.watering_modifier_template,
                1.0,
                &plot_binding,
            );
        }
        let can_compost = plot_cat.is_none_or(|cat| cat.can_compost);
        let compost_id = if !can_compost {
            None
        } else {
            ctx.farming_compost_item_id.as_deref().or_else(|| {
                if ctx.suppress_profile_compost {
                    None
                } else {
                    profile
                        .farming
                        .plot_assignments
                        .get(plot_id)
                        .and_then(|a| a.compost_item_id.as_deref())
                }
            })
        };
        if let Some(cid) = compost_id
            && let Some(item) = catalog.items.get(cid)
            && let Some(compost) = &item.capabilities.compost
        {
            collector.apply_components(
                ModifierSourceKind::FarmingCompost,
                &item.id,
                &item.display_name,
                &compost.compost_modifier_template,
                1.0,
                &plot_binding,
            );
        }
    }

    // ==================== Source 14: Ranching GlobalBonuses, SelfBonuses, Upgrades & PackSatisfaction ====================
    let ranching_displaced = ctx
        .displace_global_buffs
        .unwrap_or(profile.ranching.displace_global_buffs);
    let check_ranching_unlocks =
        !profile.ranching.unlocked_lands.is_empty() || !profile.unlocked_ranching_lands.is_empty();

    if !ranching_displaced {
        // Deduplicate by (animal_id, variant_id) matching `ActiveRanchingAnimal`:
        // `Component.Modifiers.AddOrUpdate(Recipe, variant.Variant.GlobalBonuses)`.
        let mut applied_ranch_globals: BTreeSet<(String, String)> = BTreeSet::new();
        for (land_id, enc) in &profile.ranching.enclosures {
            if ctx.displaced_ranching_lands.contains(land_id) {
                continue;
            }
            if check_ranching_unlocks && !profile.is_ranching_land_unlocked(land_id) {
                continue;
            }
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
                let dedup_key = (slot.animal_id.clone(), vid.to_string());
                if !applied_ranch_globals.insert(dedup_key) {
                    continue;
                }
                if let Some(variant) = catalog.ranching_animal_variants.get(vid)
                    && let Some(global_bonuses) = &variant.global_bonuses
                {
                    collector.apply_bundle(
                        ModifierSourceKind::RanchingGlobal,
                        &variant.id,
                        &variant.display_name,
                        global_bonuses,
                        1.0,
                        &default_binding,
                    );
                }
            }
        }
    }

    // Local Ranching variant SelfBonuses & EnclosureUpgrades
    if let Some(vid) = resolved.ranching_variant_id.as_deref()
        && let Some(variant) = catalog.ranching_animal_variants.get(vid)
    {
        collector.apply_components(
            ModifierSourceKind::RanchingSelf,
            &variant.id,
            &variant.display_name,
            &variant.self_bonuses,
            1.0,
            &default_binding,
        );
    }
    if let Some(land_id) = resolved.ranching_land_id.as_deref()
        && let Some(enc) = profile.ranching.enclosures.get(land_id)
    {
        for upg_id in &enc.active_upgrades {
            if let Some(upg) = catalog.ranching_enclosure_upgrades.get(upg_id) {
                collector.apply_components(
                    ModifierSourceKind::RanchingEnclosureUpgrade,
                    &upg.id,
                    &upg.display_name,
                    &upg.bonuses,
                    1.0,
                    &default_binding,
                );
            }
        }
    }

    // Ranching PackSatisfactionBonuses (`docs/formula-spec.md` §6.6)
    let ranching_pack_satisfaction = resolved.ranching_animal_id.as_deref().and_then(|aid| {
        let animal = catalog.ranching_animals.get(aid)?;
        let same_species_count = ctx.ranching_same_species_count.unwrap_or_else(|| {
            resolved
                .ranching_land_id
                .as_deref()
                .and_then(|lid| profile.ranching.enclosures.get(lid))
                .map_or(0, |enc| {
                    enc.animals
                        .iter()
                        .filter(|s| s.animal_id == aid)
                        .map(|s| s.count)
                        .sum()
                })
        });
        if collector.numeric_only {
            let mut raw = 0.0_f64;
            for bonus in &animal.pack_satisfaction_bonuses {
                if same_species_count >= bonus.animal_count {
                    raw += bonus.satisfaction;
                }
            }
            let (final_value, clamped_from) = StatBreakdown::apply_clamp(raw, None, None);
            return Some(StatBreakdown {
                stat_key: "MelvorBase:RanchingAction::PackSatisfaction".to_string(),
                final_value,
                clamped_from,
                contributions: Vec::new(),
            });
        }
        let mut contribs = Vec::new();
        for bonus in &animal.pack_satisfaction_bonuses {
            if same_species_count >= bonus.animal_count {
                contribs.push(ModifierContribution {
                    source_kind: ModifierSourceKind::RanchingPackSatisfaction,
                    source_id: bonus.id.clone(),
                    source_name: format!(
                        "{} Pack ({}+ animals)",
                        animal.display_name, bonus.animal_count
                    ),
                    base_value: bonus.satisfaction,
                    source_multiplier: 1.0,
                    scaling_factor: 1.0,
                    condition_weight: 1.0,
                    effective_value: bonus.satisfaction,
                    via_stat_group: None,
                });
            }
        }
        Some(StatBreakdown::from_contributions(
            "MelvorBase:RanchingAction::PackSatisfaction",
            contribs,
            None,
            None,
        ))
    });

    // ==================== Source 15: Combat Contextual Sources ====================
    if let Some(stance_id) = resolved.attack_stance.as_deref()
        && let Some(stance) = catalog.attack_stances.get(stance_id)
        && let Some(bonuses) = &stance.bonuses
    {
        collector.apply_bundle(
            ModifierSourceKind::AttackStance,
            &stance.id,
            &stance.display_name,
            bonuses,
            1.0,
            &default_binding,
        );
    }
    if !ctx.is_enemy
        && let Some(imb_id) = loadout.magic_imbuement.as_deref()
        && let Some(imb) = catalog.imbuements.get(imb_id)
        && let Some(bonuses) = &imb.bonuses
    {
        collector.apply_bundle(
            ModifierSourceKind::Imbuement,
            &imb.id,
            &imb.display_name,
            bonuses,
            1.0,
            &default_binding,
        );
    }
    if !ctx.is_enemy {
        if let (Some(p_style), Some(e_style)) = (
            resolved.combat_style.as_deref(),
            resolved.enemy_style.as_deref(),
        ) {
            for tri in catalog.combat_triangle_bonuses.values() {
                if tri.player_style == p_style
                    && tri.enemy_style == e_style
                    && let Some(bonuses) = &tri.bonuses
                {
                    collector.apply_bundle(
                        ModifierSourceKind::CombatTriangle,
                        &tri.id,
                        &tri.display_name,
                        bonuses,
                        1.0,
                        &default_binding,
                    );
                }
            }
        }
        if let Some(e_el) = resolved.enemy_element.as_deref() {
            for p_el in &resolved.elements {
                for eb in catalog.elemental_bonuses.values() {
                    if eb.player_element == *p_el
                        && eb.enemy_element == e_el
                        && let Some(bonuses) = &eb.bonuses
                    {
                        collector.apply_bundle(
                            ModifierSourceKind::ElementalBonus,
                            &eb.id,
                            &eb.display_name,
                            bonuses,
                            1.0,
                            &default_binding,
                        );
                    }
                }
            }
        }
    }
    if let Some(cat_id) = resolved.combat_area_category_id.as_deref()
        && let Some(cat) = catalog.combat_area_categories.get(cat_id)
        && let Some(bonuses) = &cat.bonuses
    {
        collector.apply_bundle(
            ModifierSourceKind::CombatAreaCategory,
            &cat.id,
            &cat.display_name,
            bonuses,
            1.0,
            &default_binding,
        );
    }

    let mut passive_ids: BTreeSet<&str> = ctx
        .active_combat_passives
        .iter()
        .map(String::as_str)
        .collect();
    if let Some(area_id) = resolved.combat_area_id.as_deref() {
        if let Some(area) = catalog.combat_areas.get(area_id) {
            for pid in &area.passives {
                passive_ids.insert(pid.as_str());
            }
        } else if let Some(dungeon) = catalog.dungeons.get(area_id) {
            for pid in &dungeon.passives {
                passive_ids.insert(pid.as_str());
            }
        }
    }
    for pid in passive_ids {
        if let Some(passive) = catalog.combat_passives.get(pid) {
            collector.apply_bundle(
                ModifierSourceKind::CombatPassive,
                &passive.id,
                &passive.display_name,
                &passive.modifiers,
                1.0,
                &default_binding,
            );
        }
    }

    for eff_id in &ctx.active_overgrowth_effects {
        if let Some(eff) = catalog.overgrowth_effects.get(eff_id)
            && resolved.recipe_id.is_some()
            && (eff.applies_to_category.is_empty()
                || resolved.category_id.as_deref() == Some(eff.applies_to_category.as_str()))
        {
            let binding = TemplateBinding {
                recipe_id: resolved.recipe_id.as_deref(),
                ..Default::default()
            };
            collector.apply_components(
                ModifierSourceKind::OvergrowthEffect,
                &eff.id,
                &eff.display_name,
                &eff.bonuses,
                1.0,
                &binding,
            );
        }
    }
    for ev_id in &ctx.active_astrology_bonus_events {
        if let Some(ev) = catalog.astrology_bonuses_events.get(ev_id)
            && let Some(bonuses) = &ev.bonuses
        {
            collector.apply_bundle(
                ModifierSourceKind::AstrologyBonusesEvent,
                &ev.id,
                &ev.display_name,
                bonuses,
                1.0,
                &default_binding,
            );
        }
    }
    for ev_id in &ctx.active_rare_bonus_events {
        if let Some(ev) = catalog.rare_bonuses_events.get(ev_id)
            && let Some(bonuses) = &ev.bonuses
        {
            collector.apply_bundle(
                ModifierSourceKind::RareBonusesEvent,
                &ev.id,
                &ev.display_name,
                bonuses,
                1.0,
                &default_binding,
            );
        }
    }

    // ==================== Pass 2a: Farming `BonusesWhenGrown` (honoring displacement & per-plot `PercentBonusesWhileGrowing`) ====================
    let farming_displaced = ctx
        .displace_global_buffs
        .unwrap_or(profile.farming.displace_global_buffs);
    if !farming_displaced {
        let check_farming_unlocks = !profile.farming.unlocked_plots.is_empty()
            || !profile.unlocked_farming_plots.is_empty();

        for (plot_id, assignment) in &profile.farming.plot_assignments {
            if ctx.displaced_farming_plots.contains(plot_id) {
                continue;
            }
            if check_farming_unlocks && !profile.is_farming_plot_unlocked(plot_id) {
                continue;
            }
            let Some(recipe_id) = assignment.recipe_id.as_deref() else {
                continue;
            };
            let Some(recipe) = catalog.farming_recipes.get(recipe_id) else {
                continue;
            };
            let Some(bonuses) = &recipe.bonuses_when_grown else {
                continue;
            };
            // Pre-filter before spawning a nested `PercentBonusesWhileGrowing` query.
            if let Some(sel) = selection {
                let relevant = bonuses
                    .component
                    .iter()
                    .any(|c| sel.needs(&c.stat.stats_type, &c.stat.name))
                    || bonuses.global.iter().any(|g| {
                        GLOBAL_STAT_GROUP_ATTACHMENTS
                            .iter()
                            .any(|(group, targets)| {
                                *group == g.stat_group
                                    && targets.iter().any(|(ty, nm)| sel.contains(ty, nm))
                            })
                    });
                if !relevant {
                    continue;
                }
            }
            let mult = if assignment.providing_bonuses {
                1.0
            } else if assignment.is_growing == Some(false) {
                0.0
            } else {
                // Matches `ActiveFarmingPlot.GrowingState.AddBonusesWhileGrowing`: each growing
                // plot evaluates `PercentBonusesWhileGrowing` against its own Farming context
                // (`Farming::Passive`, `plot_id`, `recipe_id`, `recipe.category`).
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
                    .with_time_weather(resolved.time_weather.clone())
                    .with_displace_global_buffs(true);
                plot_ctx.farming_watered =
                    can_water && (assignment.is_watered || assignment.auto_water);
                plot_ctx.farming_compost_item_id = if can_compost {
                    assignment.compost_item_id.clone()
                } else {
                    None
                };
                plot_ctx.suppress_profile_compost = !can_compost;
                plot_ctx.ignore_unlock_requirements = ctx.ignore_unlock_requirements;
                plot_ctx.require_consumable_stock = ctx.require_consumable_stock;

                let owned_plot_loadout;
                let plot_loadout: &SkillLoadout =
                    if ctx.skill_id.as_deref() == Some("MelvorBase:Farming") {
                        loadout
                    } else if let Some(fl) = profile.skill_loadouts.get("MelvorBase:Farming") {
                        let mut merged = fl.clone();
                        if !loadout.equipment.is_empty() {
                            merged.equipment = loadout.equipment.clone();
                        }
                        owned_plot_loadout = merged;
                        &owned_plot_loadout
                    } else {
                        loadout
                    };

                let [bonus] = component_values(
                    catalog,
                    profile,
                    plot_loadout,
                    &plot_ctx,
                    "MelvorBase:FarmingAction",
                    ["PercentBonusesWhileGrowing"],
                );
                bonus.max(0.0)
            };
            if mult > 0.0 {
                collector.apply_bundle(
                    ModifierSourceKind::FarmingGrown,
                    &format!("{plot_id}:{recipe_id}"),
                    &format!("{} ({plot_id})", recipe.display_name),
                    bonuses,
                    mult,
                    &default_binding,
                );
            }
        }
    }

    // ==================== Pass 2b: Agility `DifficultyMetBonuses` ====================
    if let Some(obs_id) = resolved.agility_obstacle_id.as_deref()
        && let Some(obstacle) = catalog.agility_obstacles.get(obs_id)
    {
        let flat_diff =
            collector.current_component_sum("MelvorBase:Agility", "FlatObstacleDifficulty");
        let effective_difficulty = (obstacle.difficulty + flat_diff).max(0.0);
        // Per DLL `AgilityTechniquesComponent.OnDataLoaded` + `ActiveAgilityObstacle.UpdateTechniqueDifficultyModifiers`:
        // every technique exists from level 1 and grants its difficulty-met bonuses whenever
        // `effective_level >= effective_difficulty`, without gating on training unlock requirements.
        for tech in catalog.agility_techniques.values() {
            let effective_level = profile
                .agility_technique_level(&tech.id)
                .clamp(1, tech.level_cap.max(1));
            if f64::from(effective_level) >= effective_difficulty {
                collector.apply_components(
                    ModifierSourceKind::AgilityDifficultyMet,
                    &tech.id,
                    &format!("{} (Difficulty Met)", tech.display_name),
                    &tech.difficulty_met_bonuses,
                    1.0,
                    &default_binding,
                );
            }
        }
    }

    // ==================== Pass 2c: CombatArea & Dungeon `Effect.Modifiers` ====================
    // Matches `CombatAreasComponent.AddCurrentArea` & `CombatAreasStats.ModifyAreaEffectMagnitude`:
    //   multiplier = (DisableAreaEffect > 0.0) ? 0 : max(0, (int)(FlatAreaEffectMagnitude * 100.0) + Effect.Magnitude)
    if let Some(area_id) = resolved.combat_area_id.as_deref() {
        let area_effect: Option<(&str, &str, &mi2_data::CombatAreaEffect)> = catalog
            .combat_areas
            .get(area_id)
            .and_then(|a| {
                a.effect
                    .as_ref()
                    .map(|e| (a.id.as_str(), a.display_name.as_str(), e))
            })
            .or_else(|| {
                catalog.dungeons.get(area_id).and_then(|d| {
                    d.effect
                        .as_ref()
                        .map(|e| (d.id.as_str(), d.display_name.as_str(), e))
                })
            });
        if let Some((src_id, src_name, effect)) = area_effect {
            let disable =
                collector.current_component_sum("MelvorBase:CombatAreas", "DisableAreaEffect");
            if disable <= 0.0 {
                let flat_mag = collector
                    .current_component_sum("MelvorBase:CombatAreas", "FlatAreaEffectMagnitude");
                let effective_mag = ((flat_mag * 100.0).trunc() as i32 + effect.magnitude).max(0);
                if effective_mag > 0 {
                    collector.apply_bundle(
                        ModifierSourceKind::CombatAreaEffect,
                        src_id,
                        &format!("{src_name} (Area Effect)"),
                        &effect.modifiers,
                        f64::from(effective_mag),
                        &default_binding,
                    );
                }
            }
        }
    }

    // Note: `catalog.firemaking_bonfires` is permanently disabled in Tier-1 and is intentionally
    // never queried or applied here.

    // ==================== Finalize Global & Attached Component StatBreakdowns ====================
    if collector.numeric_only && collector.selection.is_some() {
        let mut merged_nums = collector.component_nums;
        for &(group_name, targets) in GLOBAL_STAT_GROUP_ATTACHMENTS {
            if let Some((_, g_vals)) = collector.global_nums.iter().find(|(g, _)| *g == group_name)
            {
                for &(stats_type, stat_name) in targets {
                    if let Some((_, dst)) = merged_nums
                        .iter_mut()
                        .find(|(k, _)| matches_stat_key(k, stats_type, stat_name))
                    {
                        dst.extend_from_slice(g_vals);
                    } else {
                        merged_nums
                            .push((component_stat_key(stats_type, stat_name), g_vals.clone()));
                    }
                }
            }
        }
        let mut component_stats: BTreeMap<String, StatBreakdown> = BTreeMap::new();
        for (key, vals) in merged_nums {
            let raw: f64 = vals.into_iter().sum();
            let (min, max) = match key.split_once("::") {
                Some((st, nm)) if is_standalone_probability_stat(st, nm) => (Some(0.0), Some(1.0)),
                _ => (None, None),
            };
            let (final_value, clamped_from) = StatBreakdown::apply_clamp(raw, min, max);
            component_stats.insert(
                key.clone(),
                StatBreakdown {
                    stat_key: key,
                    final_value,
                    clamped_from,
                    contributions: Vec::new(),
                },
            );
        }
        return AggregatedStats {
            global_stats: BTreeMap::new(),
            component_stats,
            auto_eat_threshold: StatBreakdown::empty("MelvorBase:CombatFood::AutoEatThreshold"),
            auto_eat_limit: StatBreakdown::empty("MelvorBase:CombatFood::AutoEatLimit"),
            auto_eat_efficiency: StatBreakdown::empty("MelvorBase:CombatFood::AutoEatEfficiency"),
            ranching_pack_satisfaction: None,
            unmodeled_modifiers: Vec::new(),
        };
    }

    if collector.numeric_only {
        let mut global_stats: BTreeMap<String, StatBreakdown> = BTreeMap::new();
        for (group, accum) in &collector.all_global_nums {
            let raw = accum.sum();
            let (final_value, clamped_from) = StatBreakdown::apply_clamp(raw, None, None);
            global_stats.insert(
                group.clone(),
                StatBreakdown {
                    stat_key: group.clone(),
                    final_value,
                    clamped_from,
                    contributions: Vec::new(),
                },
            );
        }

        let mut merged_nums = collector.all_component_nums;
        for &(group_name, targets) in GLOBAL_STAT_GROUP_ATTACHMENTS {
            if let Some(accum) = collector.all_global_nums.get(group_name) {
                for &(stats_type, stat_name) in targets {
                    let key = component_stat_key(stats_type, stat_name);
                    let dst = merged_nums.entry(key).or_insert(0.0);
                    accum.add_into(dst);
                }
            }
        }

        let mut component_stats: BTreeMap<String, StatBreakdown> = BTreeMap::new();
        for (key, raw) in merged_nums {
            let (min, max) = match key.split_once("::") {
                Some((st, nm)) if is_standalone_probability_stat(st, nm) => (Some(0.0), Some(1.0)),
                _ => (None, None),
            };
            let (final_value, clamped_from) = StatBreakdown::apply_clamp(raw, min, max);
            component_stats.insert(
                key.clone(),
                StatBreakdown {
                    stat_key: key,
                    final_value,
                    clamped_from,
                    contributions: Vec::new(),
                },
            );
        }

        let flat_ae_threshold = component_stats
            .get("MelvorBase:CombatFood::FlatAutoEatThreshold")
            .map_or(0.0, |b| b.final_value);
        let (ae_thresh_val, ae_thresh_clamped) = StatBreakdown::apply_clamp(
            BASE_AUTO_EAT_THRESHOLD + flat_ae_threshold,
            Some(0.0),
            Some(1.0),
        );
        let auto_eat_threshold = StatBreakdown {
            stat_key: "MelvorBase:CombatFood::AutoEatThreshold".to_string(),
            final_value: ae_thresh_val,
            clamped_from: ae_thresh_clamped,
            contributions: Vec::new(),
        };

        let flat_ae_limit = component_stats
            .get("MelvorBase:CombatFood::FlatAutoEatLimit")
            .map_or(0.0, |b| b.final_value);
        let (ae_limit_val, ae_limit_clamped) =
            StatBreakdown::apply_clamp(BASE_AUTO_EAT_LIMIT + flat_ae_limit, Some(0.0), Some(1.0));
        let auto_eat_limit = StatBreakdown {
            stat_key: "MelvorBase:CombatFood::AutoEatLimit".to_string(),
            final_value: ae_limit_val,
            clamped_from: ae_limit_clamped,
            contributions: Vec::new(),
        };

        let flat_ae_eff = component_stats
            .get("MelvorBase:CombatFood::FlatAutoEatEfficiency")
            .map_or(0.0, |b| b.final_value);
        let (ae_eff_val, ae_eff_clamped) =
            StatBreakdown::apply_clamp(BASE_AUTO_EAT_EFFICIENCY + flat_ae_eff, Some(0.01), None);
        let auto_eat_efficiency = StatBreakdown {
            stat_key: "MelvorBase:CombatFood::AutoEatEfficiency".to_string(),
            final_value: ae_eff_val,
            clamped_from: ae_eff_clamped,
            contributions: Vec::new(),
        };

        return AggregatedStats {
            global_stats,
            component_stats,
            auto_eat_threshold,
            auto_eat_limit,
            auto_eat_efficiency,
            ranching_pack_satisfaction,
            unmodeled_modifiers: Vec::new(),
        };
    }

    let mut global_stats: BTreeMap<String, StatBreakdown> = BTreeMap::new();
    for (group, contribs) in &collector.global_contribs {
        global_stats.insert(
            group.clone(),
            StatBreakdown::from_contributions(group.clone(), contribs.clone(), None, None),
        );
    }

    // Merge attached Global StatGroup contributions into corresponding Component stats
    // (mirroring `ModifierQuery` attaching `ModifiableStatTables[stat]` + `StatGroupTables[group]`).
    let mut merged_component = collector.component_contribs;
    for &(group_name, targets) in GLOBAL_STAT_GROUP_ATTACHMENTS {
        if let Some(group_contribs) = collector.global_contribs.get(group_name) {
            for &(stats_type, stat_name) in targets {
                let key = component_stat_key(stats_type, stat_name);
                let dst = merged_component.entry(key).or_default();
                for c in group_contribs {
                    let mut cloned = c.clone();
                    cloned.via_stat_group = Some(group_name.to_string());
                    dst.push(cloned);
                }
            }
        }
    }

    let mut component_stats: BTreeMap<String, StatBreakdown> = BTreeMap::new();
    for (key, contribs) in merged_component {
        let (min, max) = match key.split_once("::") {
            Some((st, nm)) if is_standalone_probability_stat(st, nm) => (Some(0.0), Some(1.0)),
            _ => (None, None),
        };
        component_stats.insert(
            key.clone(),
            StatBreakdown::from_contributions(key, contribs, min, max),
        );
    }

    // Derived Auto-Eat StatBreakdowns (`docs/formula-spec.md` §4.1)
    let flat_ae_threshold = component_stats
        .get("MelvorBase:CombatFood::FlatAutoEatThreshold")
        .cloned()
        .unwrap_or_else(|| StatBreakdown::empty("MelvorBase:CombatFood::FlatAutoEatThreshold"));
    let (ae_thresh_val, ae_thresh_clamped) = StatBreakdown::apply_clamp(
        BASE_AUTO_EAT_THRESHOLD + flat_ae_threshold.final_value,
        Some(0.0),
        Some(1.0),
    );
    let auto_eat_threshold = StatBreakdown {
        stat_key: "MelvorBase:CombatFood::AutoEatThreshold".to_string(),
        final_value: ae_thresh_val,
        clamped_from: ae_thresh_clamped,
        contributions: flat_ae_threshold.contributions,
    };

    let flat_ae_limit = component_stats
        .get("MelvorBase:CombatFood::FlatAutoEatLimit")
        .cloned()
        .unwrap_or_else(|| StatBreakdown::empty("MelvorBase:CombatFood::FlatAutoEatLimit"));
    let (ae_limit_val, ae_limit_clamped) = StatBreakdown::apply_clamp(
        BASE_AUTO_EAT_LIMIT + flat_ae_limit.final_value,
        Some(0.0),
        Some(1.0),
    );
    let auto_eat_limit = StatBreakdown {
        stat_key: "MelvorBase:CombatFood::AutoEatLimit".to_string(),
        final_value: ae_limit_val,
        clamped_from: ae_limit_clamped,
        contributions: flat_ae_limit.contributions,
    };

    let flat_ae_eff = component_stats
        .get("MelvorBase:CombatFood::FlatAutoEatEfficiency")
        .cloned()
        .unwrap_or_else(|| StatBreakdown::empty("MelvorBase:CombatFood::FlatAutoEatEfficiency"));
    let (ae_eff_val, ae_eff_clamped) = StatBreakdown::apply_clamp(
        BASE_AUTO_EAT_EFFICIENCY + flat_ae_eff.final_value,
        Some(0.01),
        None,
    );
    let auto_eat_efficiency = StatBreakdown {
        stat_key: "MelvorBase:CombatFood::AutoEatEfficiency".to_string(),
        final_value: ae_eff_val,
        clamped_from: ae_eff_clamped,
        contributions: flat_ae_eff.contributions,
    };

    AggregatedStats {
        global_stats,
        component_stats,
        auto_eat_threshold,
        auto_eat_limit,
        auto_eat_efficiency,
        ranching_pack_satisfaction,
        unmodeled_modifiers: collector.unmodeled,
    }
}

// ==================== Shared Auto-Eat Engine (`docs/formula-spec.md` §4) ====================

/// Shared Auto-Eat configuration matching `FoodComponent` & `CombatFoodStats`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutoEatConfig {
    pub max_hp: f64,
    /// Clamped Auto-Eat threshold fraction in `[0.0, 1.0]` (`clamp(0.25 + FlatAutoEatThreshold, 0, 1)`).
    pub threshold_fraction: f64,
    /// Clamped Auto-Eat heal-to limit fraction in `[0.0, 1.0]` (`clamp(1.0 + FlatAutoEatLimit, 0, 1)`).
    pub limit_fraction: f64,
    /// Clamped Auto-Eat efficiency multiplier `>= 0.01` (`max(1.0 + FlatAutoEatEfficiency, 0.01)`).
    pub efficiency: f64,
    /// Per-food healing after `CombatFoodStats.Healing` (`max((int)(base * (1 + pct) + flat), 1)`).
    /// Set to `0.0` if no food is equipped.
    pub food_healing: f64,
    /// Single-batch food preservation chance in `[0.0, 1.0]`.
    pub food_preservation_chance: f64,
    /// If `true`, food stock never decrements (e.g. `DepletionMode::Infinite` / `SelfSustain`).
    pub infinite_food: bool,
}

impl AutoEatConfig {
    /// Returns a clone with `max_hp` updated to a live dynamic MaxHitpoints value (e.g. from active combat effects).
    pub fn with_max_hp(&self, max_hp: f64) -> Self {
        let mut out = self.clone();
        out.max_hp = max_hp.max(1.0);
        out
    }

    /// Exact trigger threshold in HP: `Math.Round(AutoEatThreshold * Health.Max)` (banker's rounding `ToEven`).
    pub fn threshold_hp(&self) -> f64 {
        (self.threshold_fraction.clamp(0.0, 1.0) * self.max_hp.max(1.0)).round_ties_even()
    }

    /// Exact Auto-Eat heal target in HP (`AutoEatLimit * Health.Max`).
    pub fn limit_hp(&self) -> f64 {
        self.limit_fraction.clamp(0.0, 1.0) * self.max_hp.max(1.0)
    }

    /// Exact HP healed per food consumed by Auto-Eat: `max((int)(Healing * AutoEatEfficiency), 1)`
    /// (returns `0.0` when `food_healing <= 0.0`, i.e., no food selected).
    pub fn auto_eat_healing(&self) -> f64 {
        if self.food_healing <= 0.0 {
            return 0.0;
        }
        (self.food_healing.max(1.0) * self.efficiency.max(0.01))
            .trunc()
            .max(1.0)
    }

    /// Largest single integer damage instance guaranteed not to one-shot a player standing at the
    /// lowest reachable steady-state HP (accounting for both `threshold_hp + 1` and all worst-case
    /// post-Auto-Eat minima including interior step-down boundaries of `floor((limit_hp - hp) / heal)`),
    /// assuming food is available.
    pub fn safe_max_hit(&self) -> f64 {
        let heal = self.auto_eat_healing();
        if heal <= 0.0 {
            return 0.0;
        }
        let max_hp = self.max_hp.max(1.0);
        let threshold_hp = self.threshold_hp();
        if threshold_hp <= 0.0 {
            return 0.0;
        }
        let limit_hp = self.limit_hp();
        let post_eat = |h: f64| -> f64 {
            let qty = ((limit_hp - h) / heal).floor().max(1.0);
            (h + qty * heal).min(max_hp)
        };

        let mut min_post_eat_hp = post_eat(1.0);
        let k = ((limit_hp - 1.0) / heal).floor();
        if k >= 2.0 {
            let h_step = (limit_hp - k * heal).floor() + 1.0;
            for cand in [h_step - 1.0, h_step, h_step + 1.0] {
                if cand >= 1.0 && cand <= threshold_hp {
                    min_post_eat_hp = min_post_eat_hp.min(post_eat(cand));
                }
            }
        }

        let min_standing_hp = (threshold_hp + 1.0).min(min_post_eat_hp).min(max_hp);
        (min_standing_hp - 1.0).max(0.0)
    }
}

/// Stack admission for finite inventory simulations. An existing stack can
/// receive any amount even when no free slots remain. Track only changed
/// balances so a trial never copies an entire large bank.
#[derive(Clone, Debug)]
pub struct BankCapacity {
    original: mi2_data::profile::Shared<BTreeMap<String, u64>>,
    placeholders: mi2_data::profile::Shared<BTreeSet<String>>,
    changed: FxHashMap<String, u64>,
    used: usize,
    limit: usize,
}

impl BankCapacity {
    fn stack_limit(catalog: &GameCatalog, profile: &PlayerProfile) -> usize {
        // BankInventoryComponentStats.ComputeMaxStacks. All live slot
        // bonuses come from unconditional Bank shop purchases.
        let mut extra = 0.;
        for (id, count) in &profile.shop_purchases {
            let Some(bonuses) = catalog
                .shop_purchases
                .get(id)
                .and_then(|p| p.provides.bonuses.as_ref())
            else {
                continue;
            };
            for modifier in &bonuses.component {
                if modifier.stat.stats_type == "MelvorBase:BankInventory"
                    && modifier.stat.name == "FlatMaxStacks"
                    && modifier.condition.is_none()
                    && modifier.scaling.is_none()
                {
                    extra += modifier.value * f64::from(*count);
                }
            }
        }
        100_i64.saturating_add(extra as i64).max(1) as usize
    }

    pub fn new(catalog: &GameCatalog, profile: &PlayerProfile) -> Self {
        let original = profile.owned_pool.bank_quantities.clone();
        let placeholders = profile.bank_placeholders.clone();
        Self {
            used: original.values().filter(|&&q| q != 0).count()
                + placeholders
                    .iter()
                    .filter(|id| original.get(*id).copied().unwrap_or(0) == 0)
                    .count(),
            original,
            placeholders,
            changed: FxHashMap::default(),
            limit: Self::stack_limit(catalog, profile),
        }
    }

    fn current_qty(&self, id: &str) -> u64 {
        self.changed
            .get(id)
            .copied()
            .unwrap_or_else(|| self.original.get(id).copied().unwrap_or(0))
    }

    pub fn free_slots(&self) -> usize {
        self.limit.saturating_sub(self.used)
    }

    pub fn would_free_stack(&self, id: &str, qty: u64) -> bool {
        qty > 0
            && self
                .changed
                .get(id)
                .or_else(|| self.original.get(id))
                .is_some_and(|&n| n > 0 && n <= qty)
            && !self.placeholders.contains(id)
    }

    /// Overlay quantities replace current stacks. A zero means the stack
    /// was already consumed, except where the player reserved it.
    pub fn accepts_after(&self, id: &str, overrides: &BTreeMap<String, u64>) -> bool {
        if self.placeholders.contains(id)
            || overrides
                .get(id)
                .copied()
                .unwrap_or_else(|| self.current_qty(id))
                > 0
        {
            return true;
        }
        let mut used = self.used;
        for (key, &qty) in overrides {
            if self.placeholders.contains(key) {
                continue;
            }
            let current = self.current_qty(key);
            if current == 0 && qty > 0 {
                used += 1;
            }
            if current > 0 && qty == 0 {
                used -= 1;
            }
        }
        used < self.limit
    }

    pub fn credit(&mut self, id: &str, qty: u64) -> bool {
        if qty == 0 {
            return true;
        }
        if let Some(n) = self.changed.get_mut(id) {
            if *n == 0 && !self.placeholders.contains(id) {
                if self.used >= self.limit {
                    return false;
                }
                self.used += 1;
            }
            *n = n.saturating_add(qty);
        } else {
            let n = self.original.get(id).copied().unwrap_or(0);
            if n == 0 && !self.placeholders.contains(id) {
                if self.used >= self.limit {
                    return false;
                }
                self.used += 1;
            }
            self.changed.insert(id.to_owned(), n.saturating_add(qty));
        }
        true
    }

    pub fn consume(&mut self, id: &str, qty: u64) {
        let n = if let Some(n) = self.changed.get_mut(id) {
            n
        } else {
            let Some(&initial) = self.original.get(id) else {
                return;
            };
            self.changed.entry(id.to_owned()).or_insert(initial)
        };
        if *n > 0 && *n <= qty && !self.placeholders.contains(id) {
            self.used -= 1;
        }
        *n = n.saturating_sub(qty);
    }
}

/// Shared mutable Auto-Eat & health pool state across Combat, Thieving, and Agility.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutoEatState {
    pub current_hp: f64,
    pub food_remaining: u64,
    pub total_triggers: u64,
    pub total_food_eaten: u64,
    pub total_food_consumed: u64,
    #[serde(default)]
    pub food_required: u64,
    pub total_food_preserved: u64,
    /// A preserved but undersized stack can leave HP below the normal
    /// post-eat floor while the bank still holds food.
    #[serde(default)]
    limited_heal: bool,
    pub total_healing: f64,
    pub deaths: u64,
    rng: Xoshiro256StarStar,
}

impl AutoEatState {
    pub fn new(current_hp: f64, food_remaining: u64) -> Self {
        Self::with_seed(current_hp, food_remaining, 0x4D49_325F_5349_4D01)
    }

    pub fn with_seed(current_hp: f64, food_remaining: u64, seed: u64) -> Self {
        Self {
            current_hp,
            food_remaining,
            total_triggers: 0,
            total_food_eaten: 0,
            total_food_consumed: 0,
            food_required: 0,
            total_food_preserved: 0,
            limited_heal: false,
            total_healing: 0.0,
            deaths: 0,
            rng: Xoshiro256StarStar::from_seed(seed),
        }
    }

    /// Applies `raw_damage` to `current_hp` and synchronously executes Melvor Idle 2's Auto-Eat
    /// check (`NewValue < OldValue && NewValue != 0`), using this state's deterministic
    /// [`Xoshiro256StarStar`] PRNG for `FoodPreservationChance`.
    pub fn apply_damage(&mut self, raw_damage: f64, cfg: &AutoEatConfig) -> AutoEatOutcome {
        let mut rng = self.rng.clone();
        let outcome = self.apply_damage_with_roll(raw_damage, cfg, |p| rng.roll_chance(p));
        self.rng = rng;
        outcome
    }

    /// Applies `raw_damage` with an explicit preservation roll closure (`|chance| -> bool`),
    /// enabling Monte Carlo simulators to drive preservation from their trial PRNG.
    pub fn apply_damage_with_roll(
        &mut self,
        raw_damage: f64,
        cfg: &AutoEatConfig,
        mut roll_preserve: impl FnMut(f64) -> bool,
    ) -> AutoEatOutcome {
        let max_hp = cfg.max_hp.max(1.0);
        let damage = if raw_damage.is_finite() {
            raw_damage.max(0.0)
        } else {
            0.0
        };
        let threshold_hp = cfg.threshold_hp();

        if self.current_hp <= 0.0 {
            return AutoEatOutcome {
                survived: false,
                triggers: 0,
                food_eaten: 0,
                food_required: 0,
                hp_after: 0.0,
                lethal_oneshot: false,
                food_exhausted: !cfg.infinite_food && self.food_remaining == 0,
            };
        }

        // `CharacterHealth.Damage`: clamp actual damage to `Current` and update `Current` synchronously.
        let old_hp = self.current_hp;
        let actual = damage.min(old_hp);
        let new_hp = (old_hp - actual).max(0.0);
        self.current_hp = new_hp;

        // `FoodComponent.HealthSelfCurrentChangedHandler`:
        // fires AutoEat ONLY when `e.NewValue < e.OldValue && e.NewValue != 0`.
        // Lethal hits reducing HP to 0 bypass Auto-Eat completely!
        if new_hp <= 0.0 {
            self.deaths += 1;
            let limited =
                self.limited_heal && old_hp <= threshold_hp && damage <= cfg.safe_max_hit();
            self.limited_heal = false;
            let food_exhausted = !cfg.infinite_food && (self.food_remaining == 0 || limited);
            let lethal_oneshot = damage >= max_hp
                || (!food_exhausted && threshold_hp > 0.0 && cfg.auto_eat_healing() > 0.0);
            return AutoEatOutcome {
                survived: false,
                triggers: 0,
                food_eaten: 0,
                food_required: 0,
                hp_after: 0.0,
                lethal_oneshot,
                food_exhausted,
            };
        }

        // Zero damage or still strictly above threshold -> no Auto-Eat trigger.
        if new_hp >= old_hp || new_hp > threshold_hp {
            return AutoEatOutcome {
                survived: true,
                triggers: 0,
                food_eaten: 0,
                food_required: 0,
                hp_after: new_hp,
                lethal_oneshot: false,
                food_exhausted: false,
            };
        }

        // `FoodComponent.AutoEat()`: `Health.Current <= thresholdHp && Health.Current > 0`
        let auto_eat_heal = cfg.auto_eat_healing();
        if auto_eat_heal <= 0.0 || (!cfg.infinite_food && self.food_remaining == 0) {
            return AutoEatOutcome {
                survived: true,
                triggers: 0,
                food_eaten: 0,
                food_required: 0,
                hp_after: new_hp,
                lethal_oneshot: false,
                food_exhausted: true,
            };
        }

        let needed_hp = cfg.limit_hp() - new_hp;
        let desired_qty = (needed_hp / auto_eat_heal).floor().max(1.0) as u64;
        // A short stack caps healing even when the entire batch is preserved.
        self.food_required = self
            .food_required
            .max(self.total_food_consumed.saturating_add(desired_qty));
        let qty = if cfg.infinite_food {
            desired_qty
        } else {
            desired_qty.min(self.food_remaining)
        };

        // `Health.Heal(qty * AutoEatHealing)` clamped to `Health.Max`
        let healed_hp = (new_hp + (qty as f64) * auto_eat_heal).min(max_hp);
        let actual_heal = (healed_hp - new_hp).max(0.0);
        self.current_hp = healed_hp;
        self.limited_heal = qty < desired_qty && healed_hp <= threshold_hp;

        // Single preservation roll for the entire batch `qty`!
        let preserved = roll_preserve(cfg.food_preservation_chance.clamp(0.0, 1.0));
        if preserved {
            self.total_food_preserved += qty;
        } else {
            if !cfg.infinite_food {
                self.food_remaining = self.food_remaining.saturating_sub(qty);
            }
            self.total_food_consumed += qty;
        }

        self.total_triggers += 1;
        self.total_food_eaten += qty;
        self.total_healing += actual_heal;

        let food_exhausted = !cfg.infinite_food && self.food_remaining == 0;
        AutoEatOutcome {
            survived: true,
            triggers: 1,
            food_required: desired_qty,
            food_eaten: u32::try_from(qty).unwrap_or(u32::MAX),
            hp_after: self.current_hp,
            lethal_oneshot: false,
            food_exhausted,
        }
    }
}

/// Result of applying a single damage event through [`AutoEatState::apply_damage`].
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct AutoEatOutcome {
    pub survived: bool,
    pub triggers: u32,
    pub food_eaten: u32,
    #[serde(default)]
    pub food_required: u64,
    pub hp_after: f64,
    /// A hit that could kill at full HP or that killed with operational Auto-Eat.
    pub lethal_oneshot: bool,
    pub food_exhausted: bool,
}

/// Computes `ExperienceStats.ModifyBaseXP = max((base_xp + flat_xp) * (1.0 + pct_xp), 0.0)`.
pub fn compute_base_xp_modified(base_xp: f64, flat_xp: f64, pct_xp: f64) -> f64 {
    combine_group_a(base_xp, flat_xp, pct_xp).max(0.0)
}

/// Canonical Melvor Idle 2 Max Hitpoints formula:
/// `max(1, floor(base_hp * (1 + percent_max_hp) + flat_max_hp))`.
#[inline]
pub fn compute_max_hitpoints(base_hp: i64, flat_max_hp: f64, percent_max_hp: f64) -> i64 {
    (((base_hp as f64) * (1.0 + percent_max_hp) + flat_max_hp).floor() as i64).max(1)
}

/// Canonical Melvor Idle 2 Max Hitpoints formula:
/// `max(1, floor((base_hp_level * 10) * (1 + percent_max_hp) + flat_max_hp))`.
#[inline]
pub fn compute_max_hitpoints_from_values(
    base_hp_level: u32,
    flat_max_hp: f64,
    percent_max_hp: f64,
) -> i64 {
    compute_max_hitpoints(i64::from(base_hp_level) * 10, flat_max_hp, percent_max_hp)
}

/// Canonical player Max Hitpoints helper evaluated against the supplied combat `ModifierContext`.
pub fn compute_player_max_hp(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    loadout: &SkillLoadout,
    ctx: &ModifierContext,
) -> f64 {
    let [flat_hp, pct_hp] = component_values(
        catalog,
        profile,
        loadout,
        ctx,
        "MelvorBase:Character",
        ["FlatMaxHitpoints", "PercentMaxHitpoints"],
    );
    let hp_level = profile.skill_level("MelvorBase:Hitpoints").max(1);
    compute_max_hitpoints_from_values(hp_level, flat_hp, pct_hp) as f64
}

#[cfg(test)]
mod apply_clamp_tests {
    use super::StatBreakdown;

    #[test]
    fn apply_clamp_handles_non_finite_without_leaking_clamped_from() {
        let (v, from) = StatBreakdown::apply_clamp(f64::INFINITY, Some(0.0), Some(1.0));
        assert_eq!((v, from), (1.0, None));

        let (v, from) = StatBreakdown::apply_clamp(f64::NEG_INFINITY, Some(0.0), Some(1.0));
        assert_eq!((v, from), (0.0, None));

        let (v, from) = StatBreakdown::apply_clamp(f64::NAN, Some(0.0), Some(1.0));
        assert_eq!((v, from), (0.0, None));

        let (v, from) = StatBreakdown::apply_clamp(1.5, Some(0.0), Some(1.0));
        assert_eq!((v, from), (1.0, Some(1.5)));

        let bd = StatBreakdown {
            stat_key: "test".into(),
            final_value: 0.0,
            clamped_from: StatBreakdown::apply_clamp(f64::NAN, Some(0.0), Some(1.0)).1,
            contributions: vec![],
        };
        assert_eq!(bd, bd);
    }

    #[test]
    fn aggregate_stats_numeric_matches_full_breakdown_bit_for_bit() {
        use super::{ModifierContext, aggregate_stats, aggregate_stats_numeric};
        use mi2_data::profile::{PlayerProfile, SkillLoadout};
        use mi2_data::{
            ComponentModifier, EquipmentCapability, EquipmentSlot, GameCatalog, GlobalModifier,
            Item, ItemCapabilities, ModifierBundle, StatKey,
        };
        let mut cat = GameCatalog::default();
        cat.equipment_slots.insert(
            "MelvorBase:Helmet".into(),
            EquipmentSlot {
                id: "MelvorBase:Helmet".into(),
                display_name: "Helmet".into(),
                fits_type: "MelvorBase:Helmet".into(),
                unlock_requirements: Vec::new(),
            },
        );
        cat.items.insert(
            "test:Helm".into(),
            Item {
                id: "test:Helm".into(),
                display_name: "Helm".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 0,
                },
                capabilities: ItemCapabilities {
                    equipment: Some(EquipmentCapability {
                        equipment_type: "MelvorBase:Helmet".into(),
                        occupies_slots: Vec::new(),
                        requirements: Vec::new(),
                        stats: mi2_data::CombatStatsBlock::default(),
                        bonuses: Some(ModifierBundle {
                            global: vec![GlobalModifier {
                                stat_group: "GlobalFlatXpGained".into(),
                                value: 4.5,
                                condition: None,
                                scaling: None,
                            }],
                            component: vec![ComponentModifier {
                                stat: StatKey {
                                    stats_type: "MelvorBase:CombatFood".into(),
                                    name: "FlatAutoEatThreshold".into(),
                                },
                                value: 0.15,
                                local_context: None,
                                from_context: None,
                                condition: None,
                                scaling: None,
                            }],
                            combat_effect: Vec::new(),
                        }),
                        can_equip_quantity: false,
                        attacks: Vec::new(),
                        ammo_type: None,
                        consumes_on: Vec::new(),
                    }),
                    ..Default::default()
                },
                bank_tags: Vec::new(),
                ignore_completion: false,
            },
        );
        cat.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&cat);
        let mut prof = PlayerProfile::default();
        prof.owned_pool.mark_owned("test:Helm");
        let lo = SkillLoadout {
            equipment: std::collections::BTreeMap::from([(
                "MelvorBase:Helmet".into(),
                "test:Helm".into(),
            )]),
            ..Default::default()
        };
        let ctx = ModifierContext::for_skill("MelvorBase:Woodcutting");
        let full = aggregate_stats(&cat, &prof, &lo, &ctx);
        let num = aggregate_stats_numeric(&cat, &prof, &lo, &ctx);
        assert_eq!(num.global_stats.len(), full.global_stats.len());
        for (k, r) in &full.global_stats {
            assert_eq!(
                num.global_stats[k].final_value.to_bits(),
                r.final_value.to_bits()
            );
            assert!(num.global_stats[k].contributions.is_empty());
        }
        assert_eq!(num.component_stats.len(), full.component_stats.len());
        for (k, r) in &full.component_stats {
            assert_eq!(
                num.component_stats[k].final_value.to_bits(),
                r.final_value.to_bits()
            );
            assert!(num.component_stats[k].contributions.is_empty());
        }
        assert_eq!(
            num.auto_eat_threshold.final_value.to_bits(),
            full.auto_eat_threshold.final_value.to_bits()
        );
        assert_eq!(num.global("GlobalFlatXpGained").final_value, 4.5);
        assert_eq!(
            num.component_value("MelvorBase:Experience", "FlatXPGained"),
            4.5
        );

        let cq_prov = super::CombatQueries::new_with_provenance(&cat, &prof, &lo, &ctx, true).base;
        let cq_num = super::CombatQueries::new_with_provenance(&cat, &prof, &lo, &ctx, false).base;
        assert!(
            !cq_prov
                .global("GlobalFlatXpGained")
                .contributions
                .is_empty(),
            "CombatQueries with provenance must preserve contributions"
        );
        assert_eq!(
            cq_prov.global("GlobalFlatXpGained").contributions,
            full.global("GlobalFlatXpGained").contributions
        );
        assert!(
            cq_num.global("GlobalFlatXpGained").contributions.is_empty(),
            "CombatQueries numeric-only must drop contributions"
        );
        assert_eq!(
            cq_num.global("GlobalFlatXpGained").final_value.to_bits(),
            cq_prov.global("GlobalFlatXpGained").final_value.to_bits()
        );
    }
}
