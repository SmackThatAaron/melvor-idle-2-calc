use std::collections::HashMap;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};

/// Known v0.11.9 `Objects` collection keys in `MelvorBase.json`.
/// Any collection key outside this list is preserved and flagged as an `UnknownObjectCollection` warning.
pub const KNOWN_OBJECT_COLLECTIONS: &[&str] = &[
    "AgilityCourse",
    "AgilityCoursePath",
    "AgilityLocation",
    "AgilityObstacle",
    "AgilityTechnique",
    "AmmoType",
    "ArtisanRecipe",
    "AstralOfferingsRewardMode",
    "AstrologyBonusesEvent",
    "AstrologyConstellation",
    "AstrologyEventType",
    "AstrologyItemEvent",
    "AstrologyNode",
    "AstrologyNodeType",
    "AstrologyObservationEvent",
    "AstrologyStarNode",
    "AstrologyTableEvent",
    "Attack",
    "AttackChargingEffect",
    "AttackCountingEffect",
    "AttackStance",
    "BankNavigationOption",
    "BankTagCategory",
    "BaseCombatArea",
    "BleedEffect",
    "CombatArea",
    "CombatAreaBackground",
    "CombatAreaCategory",
    "CombatAreaDifficulty",
    "CombatLevel",
    "CombatNavigationOption",
    "CombatPassive",
    "CombatStat",
    "CombatStatCategory",
    "CombatStyle",
    "CombatTriangleBonus",
    "CookingRecipe",
    "Currency",
    "CustomNPCIcon",
    "DamageOverTimeEffect",
    "DamageType",
    "DaySegment",
    "Dungeon",
    "Element",
    "ElementalBonus",
    "EndOfTurnDamageEffect",
    "EndOfTurnHealingEffect",
    "Enemy",
    "EntityPage",
    "EquipmentSetBonus",
    "EquipmentSlot",
    "EquipmentStat",
    "EquipmentType",
    "FarmingCategory",
    "FarmingMillCategory",
    "FarmingPlot",
    "FarmingRecipe",
    "FiremakingBonfire",
    "FiremakingEvent",
    "FiremakingRecipe",
    "FishingLocation",
    "FishingRecipe",
    "GrainMill",
    "GrainMillRecipe",
    "HerblorePotionClass",
    "HerblorePotionGroup",
    "HerblorePotionPotency",
    "HerbloreRecipe",
    "HuntingAnimal",
    "HuntingAnimalSpecies",
    "HuntingJournalBonus",
    "HuntingLocation",
    "HuntingTool",
    "HuntingTrapType",
    "Imbuement",
    "Item",
    "ItemUpgrade",
    "LegacySidebarCategory",
    "LegacySkillNavigationOption",
    "LoadoutSlot",
    "MagicSpell",
    "MasteryGuildBonus",
    "MasteryGuildCategory",
    "MasteryGuildRank",
    "MasteryGuildTask",
    "MiningRecipe",
    "MiningRecipeCategory",
    "MusicTrack",
    "NPC",
    "NPCType",
    "OnboardingCategory",
    "OnboardingTask",
    "OvergrowthEffect",
    "Pet",
    "Prayer",
    "PrayerSlot",
    "PrayerSlotType",
    "Quest",
    "QuestCategory",
    "QuestsNavigationOption",
    "RanchingAnimal",
    "RanchingAnimalVariant",
    "RanchingCategory",
    "RanchingEnclosure",
    "RanchingEnclosureUpgrade",
    "RanchingLand",
    "RandomMagnitudeEffect",
    "RareBonusesEvent",
    "RareItemEvent",
    "RareTableEvent",
    "RecipeCategory",
    "RecipeGoalCategory",
    "RecipeSubcategory",
    "SacrificialAnvilRewardMode",
    "ShopCategory",
    "ShopNavigationOption",
    "ShopPurchase",
    "ShopSubcategory",
    "SimpleNavigationOption",
    "SkillNavigationOption",
    "SlayerMaster",
    "SpellBook",
    "StackingEffect",
    "StunEffect",
    "ThievingDistraction",
    "ThievingHeistBonus",
    "ThievingLocation",
    "ThievingRecipe",
    "ThievingRecipeType",
    "ToolbeltSlot",
    "ToolbeltSlotCategory",
    "ToolbeltSlotType",
    "TurnCountingEffect",
    "WeaponType",
    "WeatherType",
    "WoodcuttingRecipe",
    "WoodcuttingRecipeCategory",
];

/// All 7 global modifier `StatGroups` calibrated from `GamesByMalcs.Melvor2.dll`.
pub const KNOWN_GLOBAL_STAT_GROUPS: &[&str] = &[
    "GlobalFlatXpGained",
    "GlobalPercentXpGained",
    "GlobalFlatActionInterval",
    "GlobalPercentActionInterval",
    "GlobalFlatAutoEatThreshold",
    "GlobalFlatAutoEatLimit",
    "GlobalFlatAutoEatEfficiency",
];

/// All 208 component `(StatsType, Name)` pairs calibrated from `GamesByMalcs.Melvor2.dll` / `v0.11.9`.
pub const KNOWN_COMPONENT_STATS: &[(&str, &str)] = &[
    ("MelvorBase:Agility", "AvoidDamageChance"),
    ("MelvorBase:Agility", "DoublingChance"),
    ("MelvorBase:Agility", "EntryCostPreservationChance"),
    ("MelvorBase:Agility", "FlatInterval"),
    ("MelvorBase:Agility", "FlatObstacleDifficulty"),
    ("MelvorBase:Agility", "FlatObstacleRewardQuantity"),
    ("MelvorBase:Agility", "FlatTrapSuccessChance"),
    ("MelvorBase:Agility", "KeepObstacleRewardOnFail"),
    ("MelvorBase:Agility", "PercentDamageTaken"),
    ("MelvorBase:Agility", "PercentInterval"),
    ("MelvorBase:Agility", "RepeatFailedObstacleChance"),
    ("MelvorBase:Agility", "SkipObstacleChance"),
    ("MelvorBase:AmmoConsumption", "AmmoPreservationChance"),
    ("MelvorBase:ArtisanAction", "DoublingChance"),
    ("MelvorBase:ArtisanAction", "FlatInterval"),
    ("MelvorBase:ArtisanAction", "FlatProductQuantity"),
    ("MelvorBase:ArtisanAction", "PercentIngredientCost"),
    ("MelvorBase:ArtisanAction", "PercentInterval"),
    ("MelvorBase:ArtisanAction", "PercentProductQuantity"),
    ("MelvorBase:ArtisanAction", "PreservationChance"),
    ("MelvorBase:ArtisanAction", "SkipStepChance"),
    ("MelvorBase:AstrologyAction", "ItemDoublingChance"),
    ("MelvorBase:AstrologyAction", "PercentEventChance"),
    ("MelvorBase:AstrologyAction", "PercentInterval"),
    ("MelvorBase:AstrologyAction", "PercentKnowledge"),
    (
        "MelvorBase:AstrologyBonusesEvent",
        "FlatBonusesEventCharges",
    ),
    (
        "MelvorBase:AstrologyBonusesEvent",
        "PercentBonusesEventCharges",
    ),
    ("MelvorBase:BankInventory", "FlatMaxStacks"),
    ("MelvorBase:Character", "AttackDamageNegationChance"),
    ("MelvorBase:Character", "DisableLifesteal"),
    ("MelvorBase:Character", "DoubleWardDamageChance"),
    ("MelvorBase:Character", "FlatAttackInterval"),
    ("MelvorBase:Character", "FlatCombatLevel"),
    ("MelvorBase:Character", "FlatCombatStatValue"),
    ("MelvorBase:Character", "FlatCriticalHitChance"),
    ("MelvorBase:Character", "FlatCriticalHitMultiplier"),
    ("MelvorBase:Character", "FlatEvasionRating"),
    ("MelvorBase:Character", "FlatLight"),
    ("MelvorBase:Character", "FlatMaxHit"),
    ("MelvorBase:Character", "FlatMaxHitpoints"),
    ("MelvorBase:Character", "FlatMinHit"),
    ("MelvorBase:Character", "FlatPowerRating"),
    ("MelvorBase:Character", "FlatProtectionRating"),
    ("MelvorBase:Character", "MaxHitCombatTriangle"),
    ("MelvorBase:Character", "MinHitBasedOnMaxHit"),
    ("MelvorBase:Character", "PercentAccuracyRating"),
    ("MelvorBase:Character", "PercentAttackInterval"),
    ("MelvorBase:Character", "PercentAttackReflect"),
    ("MelvorBase:Character", "PercentCombatStatValue"),
    ("MelvorBase:Character", "PercentDamageTaken"),
    ("MelvorBase:Character", "PercentDarkness"),
    ("MelvorBase:Character", "PercentEvasionRating"),
    ("MelvorBase:Character", "PercentMaxHit"),
    ("MelvorBase:Character", "PercentMaxHitpoints"),
    ("MelvorBase:Character", "PercentPowerRating"),
    ("MelvorBase:Character", "PercentProtectionRating"),
    ("MelvorBase:CombatAction", "FlatSpawnInterval"),
    ("MelvorBase:CombatAction", "NoDeathPenalty"),
    ("MelvorBase:CombatAction", "PercentSpawnInterval"),
    ("MelvorBase:CombatAreas", "DisableAreaEffect"),
    ("MelvorBase:CombatAreas", "FlatAreaEffectMagnitude"),
    ("MelvorBase:CombatEffect", "AvoidanceChance"),
    ("MelvorBase:CombatEffect", "EffectLifesteal"),
    ("MelvorBase:CombatEffect", "PercentDamageTaken"),
    ("MelvorBase:CombatFood", "FlatAutoEatEfficiency"),
    ("MelvorBase:CombatFood", "FoodPreservationChance"),
    ("MelvorBase:CombatFood", "PercentHealing"),
    ("MelvorBase:CombatLoot", "BuriableDoublingChance"),
    ("MelvorBase:CombatLoot", "CurrencyDoublingChance"),
    ("MelvorBase:CombatLoot", "ItemDoublingChance"),
    ("MelvorBase:CookingAction", "DoublingChance"),
    ("MelvorBase:CookingAction", "FlatDifficulty"),
    ("MelvorBase:CookingAction", "FlatProficiency"),
    ("MelvorBase:CookingAction", "PercentInterval"),
    ("MelvorBase:CookingAction", "PercentProductQuantity"),
    ("MelvorBase:CookingAction", "PreservationChance"),
    ("MelvorBase:CookingAction", "PreservationChanceOnFail"),
    ("MelvorBase:Experience", "FlatXPGained"),
    ("MelvorBase:Experience", "PercentXPGained"),
    ("MelvorBase:FarmingAction", "CompostPreservationChance"),
    ("MelvorBase:FarmingAction", "DoublingChance"),
    ("MelvorBase:FarmingAction", "FlatDiseaseProtection"),
    ("MelvorBase:FarmingAction", "FlatPestProtection"),
    ("MelvorBase:FarmingAction", "FlatProductQuantity"),
    ("MelvorBase:FarmingAction", "PercentAutomationCost"),
    ("MelvorBase:FarmingAction", "PercentBonusesWhileGrowing"),
    ("MelvorBase:FarmingAction", "PercentInterval"),
    ("MelvorBase:FarmingAction", "PercentProductQuantity"),
    ("MelvorBase:FarmingAction", "PreservationChance"),
    ("MelvorBase:FiremakingAction", "DoublingChance"),
    ("MelvorBase:FiremakingAction", "FlatInterval"),
    ("MelvorBase:FiremakingAction", "FlatProductChance"),
    ("MelvorBase:FiremakingAction", "IncreasedProductChance"),
    ("MelvorBase:FiremakingAction", "PercentCurrencyReward"),
    ("MelvorBase:FiremakingAction", "PercentInterval"),
    ("MelvorBase:FiremakingAction", "PreservationChance"),
    ("MelvorBase:FiremakingBonfire", "FlatBonfireUnlocked"),
    ("MelvorBase:FishingAction", "DoublingChance"),
    ("MelvorBase:FishingAction", "FlatFishChance"),
    ("MelvorBase:FishingAction", "FlatMaxInterval"),
    ("MelvorBase:FishingAction", "FlatMinInterval"),
    ("MelvorBase:FishingAction", "IncreasedSpecialProductChance"),
    ("MelvorBase:FishingAction", "JunkRerollChance"),
    ("MelvorBase:FishingAction", "JunkToGP"),
    ("MelvorBase:FishingAction", "PercentMaxInterval"),
    ("MelvorBase:FishingAction", "PercentMinInterval"),
    ("MelvorBase:FishingAction", "SecondSpecialItemChance"),
    ("MelvorBase:FishingBait", "PreservationChance"),
    ("MelvorBase:GrainMill", "PercentProductQuantity"),
    ("MelvorBase:GrainMillInventory", "FlatMaxStackQuantity"),
    ("MelvorBase:HerbloreAction", "DoublingChance"),
    ("MelvorBase:HerbloreAction", "PercentHeatingInterval"),
    ("MelvorBase:HerbloreAction", "PercentPreparingInterval"),
    ("MelvorBase:HerbloreAction", "PercentProductQuantity"),
    ("MelvorBase:HerbloreAction", "PercentStirringInterval"),
    ("MelvorBase:HerbloreAction", "PreservationChance"),
    ("MelvorBase:HuntingAction", "DoublingChance"),
    ("MelvorBase:HuntingAction", "FlatMaxTrackingInterval"),
    ("MelvorBase:HuntingAction", "FlatMaxTrackingSteps"),
    ("MelvorBase:HuntingAction", "FlatMaxTrappingInterval"),
    ("MelvorBase:HuntingAction", "FlatMinTrackingSteps"),
    ("MelvorBase:HuntingAction", "FlatMinTrappingInterval"),
    ("MelvorBase:HuntingAction", "FlatRareSpeciesChance"),
    ("MelvorBase:HuntingAction", "FlatTrackingSteps"),
    ("MelvorBase:HuntingAction", "FlatTrappingSuccessChance"),
    ("MelvorBase:HuntingAction", "IncreasedRareSpeciesChance"),
    ("MelvorBase:HuntingAction", "PercentMaxTrackingInterval"),
    ("MelvorBase:HuntingAction", "PercentMaxTrappingInterval"),
    ("MelvorBase:HuntingAction", "PercentMinTrackingInterval"),
    ("MelvorBase:HuntingAction", "PercentMinTrappingInterval"),
    ("MelvorBase:HuntingAction", "PercentProductQuantity"),
    ("MelvorBase:HuntingAction", "PercentSurveyInterval"),
    ("MelvorBase:HuntingAction", "PercentTrackingInterval"),
    ("MelvorBase:HuntingAction", "PercentTrappingInterval"),
    ("MelvorBase:HuntingAction", "PreservationChance"),
    ("MelvorBase:HuntingAction", "SkipTrackingStepChance"),
    ("MelvorBase:HuntingAction", "TrappingReattemptChance"),
    ("MelvorBase:ItemBurying", "PercentReward"),
    ("MelvorBase:ItemSale", "PercentPricePerItem"),
    ("MelvorBase:MagicSpell", "FlatRuneCost"),
    ("MelvorBase:MagicSpell", "RunePreservationChance"),
    ("MelvorBase:MiningAction", "AdditionalProductQuantityChance"),
    ("MelvorBase:MiningAction", "BarItemChance"),
    ("MelvorBase:MiningAction", "DoublingChance"),
    ("MelvorBase:MiningAction", "EssenceItemChance"),
    ("MelvorBase:MiningAction", "FlatInterval"),
    ("MelvorBase:MiningAction", "FlatMinimumProspecting"),
    ("MelvorBase:MiningAction", "FlatOnHitItemChance"),
    ("MelvorBase:MiningAction", "FlatProductQuantity"),
    ("MelvorBase:MiningAction", "PercentIncreaseRockBreakChance"),
    ("MelvorBase:MiningAction", "PercentInterval"),
    ("MelvorBase:MiningAction", "PercentOnHitItemChance"),
    ("MelvorBase:MiningAction", "ShatterChance"),
    ("MelvorBase:MiningAction", "StoneItemChance"),
    ("MelvorBase:OfflineProgress", "FlatOfflineTime"),
    ("MelvorBase:Prayer", "CostPreservationChance"),
    ("MelvorBase:Prayer", "FlatPrayerCost"),
    ("MelvorBase:RanchingAction", "DoublingChance"),
    (
        "MelvorBase:RanchingAction",
        "EnclosureMaintenanceSkipChance",
    ),
    ("MelvorBase:RanchingAction", "FlatHappiness"),
    ("MelvorBase:RanchingAction", "FoodPreservationChance"),
    ("MelvorBase:RanchingAction", "PercentEatsQuantity"),
    (
        "MelvorBase:RanchingAction",
        "PercentFoodConsumptionInterval",
    ),
    ("MelvorBase:RanchingAction", "PercentIngredientCost"),
    ("MelvorBase:RanchingAction", "PercentLifespanInterval"),
    ("MelvorBase:RanchingAction", "PercentMaintenanceInterval"),
    ("MelvorBase:RanchingAction", "PercentProductInterval"),
    ("MelvorBase:RanchingAction", "PercentProductQuantity"),
    ("MelvorBase:SlayerTasks", "PercentBlockCost"),
    ("MelvorBase:SlayerTasks", "PercentExtensionCost"),
    ("MelvorBase:SlayerTasks", "PercentRerollCost"),
    ("MelvorBase:SlayerTasks", "PercentRewardCurrency"),
    ("MelvorBase:Target", "FlatHitChance"),
    ("MelvorBase:Target", "ImmunityFrom"),
    ("MelvorBase:Target", "PercentDamageTakenFromAttacks"),
    ("MelvorBase:Target", "PercentResistance"),
    ("MelvorBase:Target", "ResistanceCombatTriangle"),
    ("MelvorBase:ThievingAction", "DamageAvoidanceChance"),
    ("MelvorBase:ThievingAction", "DoublingChance"),
    ("MelvorBase:ThievingAction", "FlatFortune"),
    ("MelvorBase:ThievingAction", "FlatFortuneUnderSuccess"),
    ("MelvorBase:ThievingAction", "FlatPerception"),
    ("MelvorBase:ThievingAction", "FlatStages"),
    ("MelvorBase:ThievingAction", "FlatStealth"),
    ("MelvorBase:ThievingAction", "PercentCommonLootChance"),
    ("MelvorBase:ThievingAction", "PercentCurrencyLootChance"),
    ("MelvorBase:ThievingAction", "PercentCurrencyReward"),
    ("MelvorBase:ThievingAction", "PercentInterval"),
    ("MelvorBase:ThievingAction", "PercentPerception"),
    ("MelvorBase:ThievingAction", "PercentRareLootChance"),
    ("MelvorBase:ThievingAction", "PercentStealth"),
    ("MelvorBase:ThievingAction", "PercentStunInterval"),
    ("MelvorBase:ThievingAction", "SameAreaPickpocketChance"),
    ("MelvorBase:ThievingAction", "StunAvoidanceChance"),
    ("MelvorBase:Toolbelt", "PreservationChance"),
    ("MelvorBase:WoodcuttingAction", "ApplicationChance"),
    ("MelvorBase:WoodcuttingAction", "DoubleDamageChance"),
    ("MelvorBase:WoodcuttingAction", "DoublingChance"),
    ("MelvorBase:WoodcuttingAction", "FlatInterval"),
    ("MelvorBase:WoodcuttingAction", "FlatMaxHealth"),
    ("MelvorBase:WoodcuttingAction", "FlatOnCutItemChance"),
    ("MelvorBase:WoodcuttingAction", "FlatOnCutItemQuantity"),
    ("MelvorBase:WoodcuttingAction", "FlatOnHitItemChance"),
    ("MelvorBase:WoodcuttingAction", "FlatOnHitItemQuantity"),
    ("MelvorBase:WoodcuttingAction", "FlatProductQuantity"),
    ("MelvorBase:WoodcuttingAction", "InstantCutChance"),
    ("MelvorBase:WoodcuttingAction", "PercentInterval"),
    ("MelvorBase:WoodcuttingAction", "PercentMaxHealth"),
    ("MelvorBase:WoodcuttingAction", "PercentOnHitItemChance"),
    ("MelvorBase:WoodcuttingAction", "WeakSpotChance"),
];

pub const KNOWN_CONDITION_TYPES: &[&str] = &[
    "MelvorBase:CharacterUsingCombatStyle",
    "MelvorBase:CharacterUsingStance",
    "MelvorBase:CombatInArea",
    "MelvorBase:EquipmentSlotEquipped",
    "MelvorBase:FightingSlayerTask",
    "MelvorBase:PrayerActive",
    "MelvorBase:UsingSpell",
    "MelvorBase:DaySegment",
    "MelvorBase:Weather",
];

pub const KNOWN_SCALING_TYPES: &[&str] = &["MelvorBase:Level"];

pub fn is_known_global_stat_group(stat_group: &str) -> bool {
    KNOWN_GLOBAL_STAT_GROUPS.contains(&stat_group)
}

pub fn is_known_component_stat(stats_type: &str, name: &str) -> bool {
    use rustc_hash::FxHashSet;
    use std::sync::LazyLock;

    static KNOWN: LazyLock<FxHashSet<(&str, &str)>> =
        LazyLock::new(|| KNOWN_COMPONENT_STATS.iter().copied().collect());
    KNOWN.contains(&(stats_type, name))
}

pub fn is_known_object_collection(key: &str) -> bool {
    KNOWN_OBJECT_COLLECTIONS.binary_search(&key).is_ok()
}

pub fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    let opt = Option::deserialize(deserializer)?;
    Ok(opt.unwrap_or_default())
}

/// Top-level `MelvorBase.json` document.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawMelvorPackage {
    #[serde(default)]
    pub namespace: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub global_modifier_descriptions: Vec<RawGlobalModifierDescription>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub component_modifier_descriptions: Vec<RawComponentModifierDescription>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub objects: RawObjects,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub entity_config: HashMap<String, HashMap<String, serde_json::Value>>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// Priority-tagged ID reference inside `EntityConfig`.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawEntityRef {
    pub id: String,
    #[serde(default)]
    pub priority: i64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawGlobalModifierDescription {
    pub stat_group: String,
    pub template_string: String,
    #[serde(default)]
    pub kind: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawComponentModifierDescription {
    pub key: RawComponentModifierDescKey,
    pub template_string: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawComponentModifierDescKey {
    pub stat: RawStatKey,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub local_context_object_combination: Vec<String>,
    #[serde(default)]
    pub from_context_type: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub from_context_object_combination: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawStatKey {
    pub stats_type: String,
    pub name: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawComponentRef {
    pub entity: String,
    pub component: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
pub enum RawDisplayName {
    Simple(String),
    Plural {
        #[serde(rename = "Singular")]
        singular: String,
        #[serde(rename = "Plural")]
        plural: String,
    },
}

impl RawDisplayName {
    pub fn singular(&self) -> &str {
        match self {
            Self::Simple(s) => s,
            Self::Plural { singular, .. } => singular,
        }
    }

    pub fn plural(&self) -> Option<&str> {
        match self {
            Self::Simple(_) => None,
            Self::Plural { plural, .. } => Some(plural),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawTypedData {
    #[serde(rename = "Type")]
    pub kind: String,
    #[serde(default)]
    pub data: serde_json::Value,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawGlobalModifier {
    pub stat_group: String,
    pub value: f64,
    #[serde(default)]
    pub condition: Option<RawTypedData>,
    #[serde(default)]
    pub scaling: Option<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawComponentModifier {
    pub stat: RawStatKey,
    pub value: f64,
    #[serde(default)]
    pub local_context: Option<serde_json::Value>,
    #[serde(default)]
    pub from_context: Option<serde_json::Value>,
    #[serde(default)]
    pub condition: Option<RawTypedData>,
    #[serde(default)]
    pub scaling: Option<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawModifierBundle {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub global: Vec<RawGlobalModifier>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub component: Vec<RawComponentModifier>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub combat_effect: Vec<serde_json::Value>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawFoodBonuses {
    #[serde(default)]
    pub component: Option<RawComponentRef>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub modifiers: RawModifierBundle,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawItemQty {
    pub item: String,
    pub quantity: i64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawChanceItemQty {
    pub item: String,
    pub quantity: i64,
    pub chance: f64,
    #[serde(default)]
    pub is_collectable: Option<bool>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawCurrencyQty {
    pub currency: String,
    pub quantity: i64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawCurrencyRange {
    pub currency: String,
    pub min_quantity: i64,
    pub max_quantity: i64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawItemRange {
    pub item: String,
    pub min_quantity: i64,
    pub max_quantity: i64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawWeightedItemDrop {
    pub item: String,
    pub min_quantity: i64,
    pub max_quantity: i64,
    pub weight: f64,
    #[serde(default)]
    pub sprite: Option<serde_json::Value>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawCosts {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub items: Vec<RawItemQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub currencies: Vec<RawCurrencyQty>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawDropPool {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub fixed_items: Vec<RawItemRange>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub item_tables: Vec<RawDropTable>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub fixed_currencies: Vec<RawCurrencyRange>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawDropTable {
    pub chance: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub table: Vec<RawWeightedItemDrop>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawCombatStatsBlock {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub stats: Vec<RawCombatStatValue>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub power_ratings: Vec<RawDamageTypeValue>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub protection_ratings: Vec<RawDamageTypeValue>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawCombatStatValue {
    pub stat: String,
    pub value: f64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawDamageTypeValue {
    pub damage_type: String,
    pub value: f64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawAttackChance {
    pub attack: String,
    pub chance: f64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

// ==================== Item & Capabilities ====================

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawItemBankTag {
    pub bank_tag: String,
    #[serde(default)]
    pub is_product: bool,
    #[serde(default)]
    pub is_ingredient: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawItem {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub sells_for: Option<RawCurrencyQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub capabilities: HashMap<String, serde_json::Value>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub bank_tags: Vec<RawItemBankTag>,
    #[serde(default)]
    pub ignore_completion: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawEquipmentCapability {
    #[serde(rename = "Type")]
    pub equipment_type: String,
    #[serde(default)]
    pub occupies_slots: Option<Vec<String>>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub stats: Option<RawCombatStatsBlock>,
    #[serde(default)]
    pub bonuses: Option<RawModifierBundle>,
    #[serde(default)]
    pub can_equip_quantity: bool,
    #[serde(default)]
    pub attacks: Option<Vec<RawAttackChance>>,
    #[serde(default)]
    pub ammo_type: Option<String>,
    #[serde(default)]
    pub consumes_on: Option<Vec<RawTypedData>>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawToolbeltCapability {
    pub fits_in_slot: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub bonuses: Option<RawModifierBundle>,
    #[serde(default)]
    pub can_equip_quantity: bool,
    #[serde(default)]
    pub consumes_on: Option<Vec<RawTypedData>>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawWeaponCapability {
    #[serde(rename = "Type")]
    pub weapon_type: String,
    pub damage_type: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub elements: Vec<String>,
    #[serde(default)]
    pub required_ammo_type: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawFoodCapability {
    pub base_healing: i64,
    #[serde(default)]
    pub bonuses: Option<RawFoodBonuses>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawOpenableCapability {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub always_drops: Vec<RawItemQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub drop_table: Vec<RawWeightedItemDrop>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawHuntingTrapCapability {
    pub trap_type: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub trap_bonuses: Vec<RawComponentModifier>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub fail_bonuses: Vec<RawComponentModifier>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawBuryCapability {
    pub currency_gain: RawCurrencyQty,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawCompostCapability {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub compost_modifier_template: Vec<RawComponentModifier>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawFishingBaitCapability {
    #[serde(default)]
    pub bonuses: Option<RawModifierBundle>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

// ==================== Core Gameplay Objects ====================

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawCurrency {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub display_name_short: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub display_priority: i64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawSkillNavOption {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub page: Option<String>,
    #[serde(default)]
    pub entity: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub highlight_requirements: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawEquipmentSlot {
    pub id: String,
    pub display_name: RawDisplayName,
    pub fits_type: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub unlock_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub grid_position: Option<serde_json::Value>,
    #[serde(default)]
    pub alt_grid_positions: Option<serde_json::Value>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawEquipmentSetBonusTier {
    pub item_count: u32,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub modifiers: RawModifierBundle,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawEquipmentSetBonus {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub items: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub bonuses: Vec<RawEquipmentSetBonusTier>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub applies_to: Vec<RawComponentRef>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawToolbeltSlotType {
    pub id: String,
    #[serde(default)]
    pub display_name: Option<RawDisplayName>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawToolbeltSlot {
    pub id: String,
    pub display_name: RawDisplayName,
    pub fits_type: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub unlock_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub grid_position: Option<serde_json::Value>,
    #[serde(default)]
    pub alt_grid_positions: Option<serde_json::Value>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawLoadoutSlot {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub unlock_requirements: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawItemUpgrade {
    pub id: String,
    pub upgraded_item: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub costs: RawCosts,
    #[serde(
        default = "default_one_i64",
        deserialize_with = "deserialize_null_default_one_i64"
    )]
    pub quantity_per_upgrade: i64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub root_items: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

fn default_one_i64() -> i64 {
    1
}

fn deserialize_null_default_one_i64<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<i64>::deserialize(deserializer)?.unwrap_or(1))
}

// ==================== Gathering & Artisan Recipes ====================

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawRecipeCategory {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub action_audio: Option<String>,
    #[serde(default)]
    pub step_audio: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub only_show_when_recipes_available: bool,
    #[serde(default)]
    pub show_subcategory_buttons: bool,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawRecipeSubcategory {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub action_audio: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawWoodcuttingRecipeCategory {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub category_color_hex: Option<String>,
    #[serde(default)]
    pub hit_audio: Option<String>,
    #[serde(default)]
    pub action_audio: Option<String>,
    #[serde(default)]
    pub step_audio: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub only_show_when_recipes_available: bool,
    #[serde(default)]
    pub show_subcategory_buttons: bool,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawMiningRecipeCategory {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub panel_texture: Option<String>,
    #[serde(default)]
    pub rock_hit_audio: Option<String>,
    #[serde(default)]
    pub action_audio: Option<String>,
    #[serde(default)]
    pub step_audio: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub only_show_when_recipes_available: bool,
    #[serde(default)]
    pub show_subcategory_buttons: bool,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

pub type RawFarmingMillCategory = RawRecipeCategory;
pub type RawRanchingCategory = RawRecipeCategory;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawWoodcuttingRecipe {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub media: Option<String>,
    #[serde(default)]
    pub leaf_media: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub subcategory: Option<String>,
    #[serde(default)]
    pub level: Option<u32>,
    pub base_experience: f64,
    pub base_interval: f64,
    pub product: RawItemQty,
    pub base_max_health: i64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub random_products_per_hit: Vec<RawChanceItemQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub random_products_per_cut: Vec<RawChanceItemQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub goal_categories: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawMiningRecipe {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub media: Option<String>,
    #[serde(default)]
    pub inverted_media: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub subcategory: Option<String>,
    pub base_experience: f64,
    pub base_interval: f64,
    pub base_product_chance: f64,
    pub product: RawItemQty,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub random_products_per_hit: Vec<RawChanceItemQty>,
    #[serde(default)]
    pub bar_item: Option<String>,
    #[serde(default)]
    pub stone_item: Option<String>,
    #[serde(default)]
    pub essence_item: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub goal_categories: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawFishingLocation {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub button_textures: Option<serde_json::Value>,
    #[serde(default)]
    pub catch_special_audio: Option<String>,
    #[serde(default)]
    pub action_audio: Option<String>,
    #[serde(default)]
    pub step_audio: Option<String>,
    #[serde(default)]
    pub left_texture: Option<String>,
    #[serde(default)]
    pub right_texture: Option<String>,
    #[serde(default)]
    pub tiled_texture: Option<String>,
    #[serde(default)]
    pub water_colour_hex: Option<String>,
    #[serde(default)]
    pub water_colour: Option<serde_json::Value>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub priority_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub only_show_when_recipes_available: bool,
    #[serde(default)]
    pub show_subcategory_buttons: bool,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawFishingRecipe {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    pub location: String,
    #[serde(default)]
    pub subcategory: Option<String>,
    pub base_experience: f64,
    pub base_min_interval: f64,
    pub base_max_interval: f64,
    pub fish_chance: f64,
    #[serde(default)]
    pub junk_item: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub random_products: Vec<RawWeightedItemDrop>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub special_products: Vec<RawChanceItemQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub goal_categories: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawArtisanRecipe {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub subcategory: Option<String>,
    pub base_experience: f64,
    pub base_interval: f64,
    pub steps: i64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub ingredients: RawCosts,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub products: Vec<RawChanceItemQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub goal_categories: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawCookingRecipe {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub subcategory: Option<String>,
    pub base_experience: f64,
    pub base_interval: f64,
    pub difficulty: f64,
    #[serde(default)]
    pub steps: i64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub ingredients: RawCosts,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub products: Vec<RawChanceItemQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub goal_categories: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawHerbloreRecipe {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub subcategory: Option<String>,
    #[serde(default)]
    pub potion_group: Option<String>,
    #[serde(default)]
    pub potency: Option<String>,
    #[serde(default)]
    pub potion_class: Option<String>,
    pub base_experience: f64,
    pub base_preparing_interval: f64,
    pub base_heating_interval: f64,
    pub base_stirring_interval: f64,
    pub base_bottling_interval: f64,
    #[serde(default)]
    pub steps: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub ingredients: RawCosts,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub products: Vec<RawChanceItemQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub goal_categories: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawHerblorePotionGroup {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawHerblorePotionPotency {
    pub id: String,
    pub display_name: RawDisplayName,
    pub tier: u32,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawFiremakingRecipe {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub subcategory: Option<String>,
    pub base_experience: f64,
    pub base_interval: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub ingredients: RawCosts,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub products: Vec<RawChanceItemQty>,
    #[serde(default)]
    pub currency_reward: Option<RawCurrencyQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub goal_categories: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawFiremakingBonfire {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub max_duration: f64,
    #[serde(default)]
    pub bonuses: Option<RawModifierBundle>,
    #[serde(default)]
    pub costs: Option<RawCosts>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub previous_bonfire: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawFiremakingEvent {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    pub chance: f64,
    #[serde(default)]
    pub reward: Option<RawItemQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawSacrificialAnvilRewardMode {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub unlock_requirements: Vec<RawTypedData>,
    pub bonus_xp_weight: f64,
    pub bonus_xp_multiplier: f64,
    pub bonus_sale_value_weight: f64,
    pub bonus_sale_value_multiplier: f64,
    pub collectable_weight: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub collectables: Vec<RawWeightedItemDrop>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub allowed_categories: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub disallowed_categories: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawAstralOfferingsReward {
    pub item: String,
    pub quantity: i64,
    pub min_level: u32,
    pub max_level: u32,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawAstralOfferingsRewardMode {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub unlock_requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub rewards: Vec<RawAstralOfferingsReward>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub allowed_categories: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub disallowed_categories: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

// ==================== Hunting ====================

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawHuntingLocation {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub action_audio: Option<String>,
    #[serde(default)]
    pub step_audio: Option<String>,
    pub base_survey_interval: f64,
    pub base_surveying_experience: f64,
    pub base_insights_chance: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub only_show_when_recipes_available: bool,
    #[serde(default)]
    pub show_subcategory_buttons: bool,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawWeightedSpecies {
    pub species: String,
    pub weight: f64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawHuntingAnimal {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub is_scary_spider: bool,
    pub location: String,
    #[serde(default)]
    pub subcategory: Option<String>,
    #[serde(default)]
    pub tool: Option<String>,
    #[serde(default)]
    pub preferred_bait: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub bait_modifier_template: Vec<RawComponentModifier>,
    #[serde(default)]
    pub trap_type: Option<String>,
    #[serde(default)]
    pub size_unit: Option<String>,
    #[serde(default)]
    pub average_size: f64,
    #[serde(default)]
    pub weight_unit: Option<String>,
    #[serde(default)]
    pub average_weight: f64,
    pub base_experience: f64,
    #[serde(default)]
    pub log_to_journal: bool,
    pub base_journal_tracking_experience: f64,
    pub base_journal_trapping_experience: f64,
    pub base_min_tracking_steps: i64,
    pub base_max_tracking_steps: i64,
    pub base_min_track_interval: f64,
    pub base_max_track_interval: f64,
    pub base_min_trap_interval: f64,
    pub base_max_trap_interval: f64,
    pub base_track_success_chance: f64,
    pub base_trap_success_chance: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub products: Vec<RawChanceItemQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub surveying_products: Vec<RawChanceItemQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub rare_species: Vec<RawWeightedSpecies>,
    pub base_rare_species_chance: f64,
    #[serde(default)]
    pub enable_trapless: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub trapless_bonuses: Vec<RawComponentModifier>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub trapless_requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub goal_categories: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawHuntingAnimalSpecies {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub extra_products: Vec<RawChanceItemQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawHuntingJournalBonus {
    pub id: String,
    pub unlock_level: u32,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub journal_modifier_template: Vec<RawComponentModifier>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawSimpleNamedIcon {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

// ==================== Agility ====================

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawAgilityLocation {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub action_audio: Option<String>,
    #[serde(default)]
    pub step_audio: Option<String>,
    #[serde(default)]
    pub is_technique_location: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub only_show_when_recipes_available: bool,
    #[serde(default)]
    pub show_subcategory_buttons: bool,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawAgilityTechnique {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    pub level_cap: u32,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub unlock_requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub difficulty_met_bonuses: Vec<RawComponentModifier>,
    #[serde(default)]
    pub training_location: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawTimedCompletionReward {
    #[serde(rename = "TimeInMS")]
    pub time_in_ms: f64,
    pub chance: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub items: Vec<RawItemQty>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawAgilityCourse {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub media: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    pub location: String,
    #[serde(default)]
    pub subcategory: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub paths: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub entry_cost: Option<RawCosts>,
    #[serde(default)]
    pub completion_rewards: Option<RawCosts>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub timed_completion_rewards: Vec<RawTimedCompletionReward>,
    #[serde(default, rename = "GivesTechniqueXP")]
    pub gives_technique_xp: bool,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub goal_categories: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawAgilityCoursePath {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub obstacles: Vec<String>,
    pub base_experience: f64,
    pub base_technique_experience: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub random_obstacle_products: Vec<RawChanceItemQty>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawAgilityObstacle {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub media: Option<String>,
    pub base_interval: f64,
    #[serde(default)]
    pub technique: Option<String>,
    pub difficulty: f64,
    pub damage: f64,
    #[serde(default)]
    pub is_trap: bool,
    #[serde(default)]
    pub shortcut_costs: Option<RawCosts>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub shortcut_requirements: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

// ==================== Thieving ====================

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawThievingLocation {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub action_audio: Option<String>,
    #[serde(default)]
    pub step_audio: Option<String>,
    #[serde(default)]
    pub fail_audio: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub available_distractions: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub only_show_when_recipes_available: bool,
    #[serde(default)]
    pub show_subcategory_buttons: bool,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(default)]
    pub exclude_from_jump_to_recipe: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawThievingRecipe {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub media: Option<String>,
    pub category: String,
    #[serde(default)]
    pub subcategory: Option<String>,
    #[serde(default)]
    pub recipe_type: Option<String>,
    pub base_experience: f64,
    pub base_interval: f64,
    pub stages: i64,
    pub damage: i64,
    pub perception: f64,
    pub base_currency_loot_chance: f64,
    #[serde(default)]
    pub currency_reward: Option<RawCurrencyRange>,
    pub base_common_loot_chance: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub common_drop_table: Vec<RawWeightedItemDrop>,
    pub base_rare_loot_chance: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub rare_drop_table: Vec<RawWeightedItemDrop>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub completion_drop_table: Vec<RawWeightedItemDrop>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub heist_bonuses: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub access_requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub goal_categories: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawThievingDistraction {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub bonuses: Vec<RawComponentModifier>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub linked_shop_purchase: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawThievingHeistBonus {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub bonuses: Vec<RawComponentModifier>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

// ==================== Astrology ====================

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawAstrologyConstellation {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    pub base_experience: f64,
    pub base_interval: f64,
    pub base_knowledge: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub minor_node_unlock_knowledge: Vec<i64>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub minor_nodes: Vec<String>,
    pub minor_nodes_per_major_node: u32,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub major_nodes: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub star_nodes: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub events: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub entities: Vec<String>,
    #[serde(default)]
    pub per_minor_node_bonuses: Option<RawModifierBundle>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub secondary_requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawAstrologyNode {
    pub id: String,
    pub display_name: RawDisplayName,
    pub node_type: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub bonuses: Option<RawModifierBundle>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub unlock_requirements: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawAstrologyStarNode {
    pub id: String,
    pub node_type: String,
    #[serde(rename = "PositionX")]
    pub position_x: f64,
    #[serde(rename = "PositionY")]
    pub position_y: f64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawAstrologyObservationEvent {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    pub event_type: String,
    pub chance: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub log_to_event_log: bool,
    #[serde(default)]
    pub observation: Option<String>,
    #[serde(default)]
    pub unlock_text: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawWeightedEventRef {
    pub event: String,
    pub weight: f64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawAstrologyTableEvent {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    pub event_type: String,
    pub chance: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub log_to_event_log: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub events: Vec<RawWeightedEventRef>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawAstrologyItemEvent {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    pub event_type: String,
    pub chance: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub log_to_event_log: bool,
    pub item: String,
    pub base_quantity: i64,
    #[serde(default)]
    pub level_scaling_quantity: f64,
    #[serde(default)]
    pub sighting_text: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawAstrologyBonusesEvent {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    pub event_type: String,
    pub chance: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub log_to_event_log: bool,
    #[serde(default)]
    pub bonuses: Option<RawModifierBundle>,
    #[serde(default)]
    pub charges: i64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub consumes_on: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

// ==================== Farming & Ranching ====================

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawFarmingCategory {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub action_audio: Option<String>,
    #[serde(default)]
    pub step_audio: Option<String>,
    #[serde(default)]
    pub disease_value_adjuster: f64,
    #[serde(default)]
    pub pest_value_adjuster: f64,
    #[serde(default)]
    pub can_water: bool,
    #[serde(default)]
    pub can_compost: bool,
    #[serde(default)]
    pub attracts_disease: bool,
    #[serde(default)]
    pub attracts_pests: bool,
    #[serde(default)]
    pub override_plant_terminology: Option<String>,
    #[serde(default)]
    pub override_harvest_terminology: Option<String>,
    #[serde(default)]
    pub override_ingredient_error: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub watering_modifier_template: Vec<RawComponentModifier>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub only_show_when_recipes_available: bool,
    #[serde(default)]
    pub show_subcategory_buttons: bool,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawFarmingPlot {
    pub id: String,
    pub display_name: RawDisplayName,
    pub category: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub costs: RawCosts,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawFarmingRecipe {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    pub category: String,
    #[serde(default)]
    pub subcategory: Option<String>,
    pub base_experience: f64,
    pub base_interval: f64,
    pub product: RawItemQty,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub ingredients: RawCosts,
    #[serde(default)]
    pub disease_value_adjuster: f64,
    #[serde(default)]
    pub pest_value_adjuster: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub automation_costs: RawCosts,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub automation_requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub free_auto_watering_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub growth_stage_images: Option<serde_json::Value>,
    #[serde(default)]
    pub regrows: i64,
    #[serde(default)]
    pub regrow_interval: f64,
    #[serde(default)]
    pub grown_interval: f64,
    #[serde(default)]
    pub bonuses_when_grown: Option<RawModifierBundle>,
    #[serde(default)]
    pub can_water: Option<bool>,
    #[serde(default)]
    pub can_compost: Option<bool>,
    #[serde(default)]
    pub attracts_disease: Option<bool>,
    #[serde(default)]
    pub attracts_pests: Option<bool>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub goal_categories: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawGrainMill {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub storage_items: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawGrainMillRecipe {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub subcategory: Option<String>,
    pub base_experience: f64,
    pub product: RawItemQty,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub ingredients: RawCosts,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub goal_categories: Vec<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawRanchingLand {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub costs: RawCosts,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawRanchingEnclosure {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub animals: Vec<String>,
    pub animal_limit: u32,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub costs: RawCosts,
    #[serde(default)]
    pub upgrades_to: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawRanchingEnclosureUpgrade {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub bonuses: Vec<RawComponentModifier>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub costs: RawCosts,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawRanchingTreat {
    pub item: String,
    pub quantity: i64,
    pub satisfaction: f64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawRanchingVariantRef {
    pub variant: String,
    pub weight: f64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawPackSatisfactionBonus {
    pub id: String,
    pub animal_count: u32,
    pub satisfaction: f64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawRanchingAnimal {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub subcategory: Option<String>,
    pub base_experience: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub purchase_costs: RawCosts,
    pub base_variant_interval: f64,
    pub lifespan_interval: f64,
    pub product_interval: f64,
    #[serde(default)]
    pub base_variant: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub variants: Vec<RawRanchingVariantRef>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub products: Vec<RawItemQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub eats: Vec<RawItemQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub treats: Vec<RawRanchingTreat>,
    #[serde(default)]
    pub requires_pets: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub pack_satisfaction_bonuses: Vec<RawPackSatisfactionBonus>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub goal_categories: Vec<String>,
    #[serde(default)]
    pub sound_effects: Option<serde_json::Value>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawRanchingAnimalVariant {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub sprite: Option<serde_json::Value>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub self_bonuses: Vec<RawComponentModifier>,
    #[serde(default)]
    pub global_bonuses: Option<RawModifierBundle>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

// ==================== Shop, Quests, Pets, Mastery Guild ====================

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawShopCategory {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub skill: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawShopSubcategory {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    pub category: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawShopProvides {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub items: Vec<RawItemQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub currencies: Vec<RawCurrencyQty>,
    #[serde(default)]
    pub bonuses: Option<RawModifierBundle>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawShopPurchase {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub provides: RawShopProvides,
    pub subcategory: String,
    #[serde(default)]
    pub allow_bulk_purchase: bool,
    #[serde(default)]
    pub default_buy_limit: i64,
    #[serde(default)]
    pub show_buy_limit: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub costs: RawCosts,
    #[serde(default)]
    pub show_purchased_indicator: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawQuestRewards {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub items: Vec<RawItemQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub currencies: Vec<RawCurrencyQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub currency: Vec<RawCurrencyQty>,
    #[serde(default)]
    pub custom_rewards: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawQuest {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub steps: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub rewards: RawQuestRewards,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub completion_dialogue: Option<serde_json::Value>,
    #[serde(default)]
    pub ignore_completion: bool,
    #[serde(default)]
    pub visual_only_required_requirements: Option<serde_json::Value>,
    #[serde(default)]
    pub visual_only_recommended_requirements: Option<serde_json::Value>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawQuestVisualRequirements {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub conditions: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub custom_conditions: Vec<String>,
    #[serde(default)]
    pub is_recommended_only: Option<bool>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawQuestStep {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub completed_description: Option<String>,
    #[serde(default)]
    pub dialogue: Option<serde_json::Value>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub tasks_in_order: Vec<serde_json::Value>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawQuestStepTask {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub goals: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub condition_goals: Vec<serde_json::Value>,
    #[serde(default)]
    pub costs: Option<serde_json::Value>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawPet {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub goal: Option<serde_json::Value>,
    #[serde(default)]
    pub trigger: Option<serde_json::Value>,
    #[serde(default)]
    pub bonuses: Option<RawModifierBundle>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawMasteryGuildCategory {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    pub base_points: i64,
    #[serde(default)]
    pub action_audio: Option<String>,
    #[serde(default)]
    pub step_audio: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub only_show_when_recipes_available: bool,
    #[serde(default)]
    pub show_subcategory_buttons: bool,
    #[serde(default)]
    pub show_in_milestones: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawMasteryGuildRank {
    pub id: String,
    pub display_name: RawDisplayName,
    pub point_percent_required: f64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawMasteryGuildBonusRewards {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub items: Vec<RawItemQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub currencies: Vec<RawCurrencyQty>,
    #[serde(default)]
    pub bonuses: Option<RawModifierBundle>,
    #[serde(default)]
    pub component: Option<serde_json::Value>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawMasteryGuildBonus {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub custom_description: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub rewards: RawMasteryGuildBonusRewards,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawMasteryGuildTask {
    pub id: String,
    #[serde(default)]
    pub custom_description: Option<String>,
    #[serde(default)]
    pub media: Option<String>,
    pub category: String,
    #[serde(default)]
    pub goal: Option<serde_json::Value>,
    #[serde(default)]
    pub condition_goal: Option<serde_json::Value>,
    #[serde(default)]
    pub trigger_goal: Option<serde_json::Value>,
    #[serde(default)]
    pub linked_task: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

// ==================== Combat, Slayer, Prayers, Spells, Effects ====================

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawCombatLevel {
    pub id: String,
    pub component: RawComponentRef,
    #[serde(default)]
    pub display_priority: i64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawLevelRatio {
    pub level: String,
    pub ratio: f64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawCombatStyle {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    pub max_hitpoints_level: String,
    pub max_ward_stat: String,
    pub armour_stat: String,
    pub lifesteal_stat: String,
    pub attack_interval_stat: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub accuracy_rating_levels: Vec<RawLevelRatio>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub evasion_levels: Vec<RawLevelRatio>,
    #[serde(default)]
    pub max_hit_formula: Option<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub combat_level_ratios: Vec<RawLevelRatio>,
    #[serde(default)]
    pub uses_spells: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawDamageExperienceGain {
    pub component: RawComponentRef,
    pub experience_per_damage: f64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawAttackStance {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    pub combat_style: String,
    pub evasion_stat: String,
    pub accuracy_stat: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub experience_gain: Vec<RawDamageExperienceGain>,
    #[serde(default)]
    pub bonuses: Option<RawModifierBundle>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawWeaponType {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub stances: Vec<String>,
    #[serde(default)]
    pub attack_audio: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawCombatStat {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub display_name_short: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub number_format: Option<String>,
    #[serde(default)]
    pub display_priority: i64,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub is_percent: bool,
    #[serde(default)]
    pub allow_negative: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawCombatTriangleBonus {
    pub id: String,
    pub display_name: RawDisplayName,
    pub player_style: String,
    pub enemy_style: String,
    pub is_positive_for_player: bool,
    #[serde(default)]
    pub bonuses: Option<RawModifierBundle>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawElementalBonus {
    pub id: String,
    pub display_name: RawDisplayName,
    pub player_element: String,
    pub enemy_element: String,
    pub is_positive_for_player: bool,
    #[serde(default)]
    pub bonuses: Option<RawModifierBundle>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawEnemyLevelEntry {
    pub key: String,
    pub value: u32,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawEnemyStanceEntry {
    pub stance: String,
    pub weight: f64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawEnemy {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub sprite: Option<String>,
    #[serde(default)]
    pub sprite_offset: Option<serde_json::Value>,
    #[serde(default)]
    pub is_scary_spider: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub levels: Vec<RawEnemyLevelEntry>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub stats: RawCombatStatsBlock,
    #[serde(default)]
    pub damage_type: Option<String>,
    #[serde(default)]
    pub element: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub stances: Vec<RawEnemyStanceEntry>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub drops: RawDropPool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub attacks: Vec<RawAttackChance>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub passives: Vec<String>,
    #[serde(default)]
    pub pause_on_spawn: bool,
    #[serde(default)]
    pub height: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub ignore_completion: bool,
    #[serde(default)]
    pub override_music_track: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawCombatAreaEffect {
    #[serde(default)]
    pub magnitude: i32,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub modifiers: RawModifierBundle,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawCombatArea {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub cover_background: Option<String>,
    pub category: String,
    #[serde(default)]
    pub difficulty: Option<String>,
    #[serde(default)]
    pub background: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub unlock_requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub darkness: i64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub enemies: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub passives: Vec<String>,
    #[serde(default)]
    pub effect: Option<RawCombatAreaEffect>,
    #[serde(default)]
    pub rewards: Option<RawDropPool>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawCombatAreaCategory {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub bonuses: Option<RawModifierBundle>,
    #[serde(default)]
    pub only_show_when_recipes_available: bool,
    #[serde(default)]
    pub exclude_from_jump_to_enemy: bool,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawDungeonWaveEnemy {
    pub enemy: String,
    pub weight: f64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawDungeonWave {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub enemies: Vec<RawDungeonWaveEnemy>,
    pub count: u32,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawDungeon {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub cover_background: Option<String>,
    pub category: String,
    #[serde(default)]
    pub difficulty: Option<String>,
    #[serde(default)]
    pub background: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub unlock_requirements: Vec<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub display_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub darkness: i64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub enemies: Vec<RawDungeonWave>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub rewards: RawDropPool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub passives: Vec<String>,
    #[serde(default)]
    pub effect: Option<RawCombatAreaEffect>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawSlayerBlockSlot {
    pub id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub unlock_requirements: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawSlayerMaster {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub areas: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub unlock_requirements: Vec<RawTypedData>,
    pub base_task_length: u32,
    pub reroll_cost: RawCurrencyQty,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub block_slots: Vec<RawSlayerBlockSlot>,
    pub block_cost: RawCurrencyQty,
    pub reward_currency: String,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawAttack {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub damage_type: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub hits: Vec<serde_json::Value>,
    #[serde(default)]
    pub is_avoidable: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub pre_hit_effects: Vec<serde_json::Value>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub on_hit_effects: Vec<serde_json::Value>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawCombatPassive {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub modifiers: RawModifierBundle,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawPrayer {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    pub fits_in_slot: String,
    #[serde(default)]
    pub bonuses: Option<RawModifierBundle>,
    pub cost: RawCurrencyQty,
    #[serde(default)]
    pub consumes_on: Option<RawTypedData>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub unlock_requirements: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawPrayerSlot {
    pub id: String,
    pub fits_type: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub unlock_requirements: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawMagicSpell {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    pub book: String,
    pub element: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub stats: RawCombatStatsBlock,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub rune_costs: Vec<RawItemQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub unlock_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub attack_override: Option<String>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawSpellBook {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawImbuement {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    pub element: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub rune_costs: Vec<RawItemQty>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub unlock_requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub bonuses: Option<RawModifierBundle>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

// ==================== Effects & Time/Weather ====================

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawDaySegment {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    pub start_time: i64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawWeatherType {
    pub id: String,
    pub display_name: RawDisplayName,
    pub weight: f64,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawOvergrowthEffect {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    pub applies_to_category: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub bonuses: Vec<RawComponentModifier>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawCombatEffectBase {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub is_positive: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub modifiers: Vec<RawComponentModifier>,
    #[serde(default)]
    pub default_turns: Option<i64>,
    #[serde(default)]
    pub default_attacks: Option<i64>,
    #[serde(default)]
    pub removal_effect: Option<serde_json::Value>,
    #[serde(default)]
    pub proc_interval: Option<f64>,
    #[serde(default)]
    pub proc_count: Option<i64>,
    #[serde(default)]
    pub damage_per_proc: Option<serde_json::Value>,
    #[serde(default)]
    pub percent_damage_dealt_per_proc: Option<f64>,
    #[serde(default)]
    pub damage_per_turn: Option<serde_json::Value>,
    #[serde(default)]
    pub healing_per_turn: Option<serde_json::Value>,
    #[serde(default)]
    pub max_stacks: Option<i64>,
    #[serde(default)]
    pub default_stacks_to_add: Option<i64>,
    #[serde(default)]
    pub stacks_required: Option<i64>,
    #[serde(default)]
    pub remove_on_miss: Option<bool>,
    #[serde(default)]
    pub should_interrupt_turn: Option<bool>,
    #[serde(default)]
    pub default_min_stacks: Option<i64>,
    #[serde(default)]
    pub default_max_stacks: Option<i64>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawRareBonusesEvent {
    pub id: String,
    pub display_name: RawDisplayName,
    #[serde(default)]
    pub icon: Option<String>,
    pub event_type: String,
    pub chance: f64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub requirements: Vec<RawTypedData>,
    #[serde(default)]
    pub bonuses: Option<RawModifierBundle>,
    #[serde(default)]
    pub charges: i64,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub consumes_on: Vec<RawTypedData>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

// ==================== RawObjects Container ====================

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct RawObjects {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub item: Vec<RawItem>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub currency: Vec<RawCurrency>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub skill_navigation_option: Vec<RawSkillNavOption>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub legacy_skill_navigation_option: Vec<RawSkillNavOption>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub equipment_slot: Vec<RawEquipmentSlot>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub equipment_set_bonus: Vec<RawEquipmentSetBonus>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub toolbelt_slot: Vec<RawToolbeltSlot>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub toolbelt_slot_type: Vec<RawToolbeltSlotType>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub loadout_slot: Vec<RawLoadoutSlot>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub item_upgrade: Vec<RawItemUpgrade>,

    // Recipes
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub recipe_category: Vec<RawRecipeCategory>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub recipe_subcategory: Vec<RawRecipeSubcategory>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub woodcutting_recipe_category: Vec<RawWoodcuttingRecipeCategory>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub woodcutting_recipe: Vec<RawWoodcuttingRecipe>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub mining_recipe_category: Vec<RawMiningRecipeCategory>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub mining_recipe: Vec<RawMiningRecipe>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub fishing_location: Vec<RawFishingLocation>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub fishing_recipe: Vec<RawFishingRecipe>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub artisan_recipe: Vec<RawArtisanRecipe>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub cooking_recipe: Vec<RawCookingRecipe>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub herblore_recipe: Vec<RawHerbloreRecipe>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub herblore_potion_group: Vec<RawHerblorePotionGroup>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub herblore_potion_potency: Vec<RawHerblorePotionPotency>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub firemaking_recipe: Vec<RawFiremakingRecipe>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub firemaking_bonfire: Vec<RawFiremakingBonfire>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub firemaking_event: Vec<RawFiremakingEvent>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub sacrificial_anvil_reward_mode: Vec<RawSacrificialAnvilRewardMode>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub astral_offerings_reward_mode: Vec<RawAstralOfferingsRewardMode>,

    // Hunting
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub hunting_location: Vec<RawHuntingLocation>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub hunting_animal: Vec<RawHuntingAnimal>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub hunting_animal_species: Vec<RawHuntingAnimalSpecies>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub hunting_journal_bonus: Vec<RawHuntingJournalBonus>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub hunting_trap_type: Vec<RawSimpleNamedIcon>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub hunting_tool: Vec<RawSimpleNamedIcon>,

    // Agility
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub agility_location: Vec<RawAgilityLocation>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub agility_technique: Vec<RawAgilityTechnique>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub agility_course: Vec<RawAgilityCourse>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub agility_course_path: Vec<RawAgilityCoursePath>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub agility_obstacle: Vec<RawAgilityObstacle>,

    // Thieving
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub thieving_location: Vec<RawThievingLocation>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub thieving_recipe: Vec<RawThievingRecipe>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub thieving_recipe_type: Vec<RawSimpleNamedIcon>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub thieving_distraction: Vec<RawThievingDistraction>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub thieving_heist_bonus: Vec<RawThievingHeistBonus>,

    // Astrology
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub astrology_constellation: Vec<RawAstrologyConstellation>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub astrology_node: Vec<RawAstrologyNode>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub astrology_star_node: Vec<RawAstrologyStarNode>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub astrology_observation_event: Vec<RawAstrologyObservationEvent>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub astrology_table_event: Vec<RawAstrologyTableEvent>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub astrology_item_event: Vec<RawAstrologyItemEvent>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub astrology_bonuses_event: Vec<RawAstrologyBonusesEvent>,

    // Farming & Ranching
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub farming_category: Vec<RawFarmingCategory>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub farming_mill_category: Vec<RawFarmingMillCategory>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub farming_plot: Vec<RawFarmingPlot>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub farming_recipe: Vec<RawFarmingRecipe>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub grain_mill: Vec<RawGrainMill>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub grain_mill_recipe: Vec<RawGrainMillRecipe>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub ranching_category: Vec<RawRanchingCategory>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub ranching_land: Vec<RawRanchingLand>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub ranching_enclosure: Vec<RawRanchingEnclosure>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub ranching_enclosure_upgrade: Vec<RawRanchingEnclosureUpgrade>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub ranching_animal: Vec<RawRanchingAnimal>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub ranching_animal_variant: Vec<RawRanchingAnimalVariant>,

    // Shop, Quests, Pets, Mastery Guild
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub shop_category: Vec<RawShopCategory>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub shop_subcategory: Vec<RawShopSubcategory>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub shop_purchase: Vec<RawShopPurchase>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub quest: Vec<RawQuest>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub pet: Vec<RawPet>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub mastery_guild_category: Vec<RawMasteryGuildCategory>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub mastery_guild_rank: Vec<RawMasteryGuildRank>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub mastery_guild_bonus: Vec<RawMasteryGuildBonus>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub mastery_guild_task: Vec<RawMasteryGuildTask>,

    // Combat
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub combat_level: Vec<RawCombatLevel>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub combat_style: Vec<RawCombatStyle>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub attack_stance: Vec<RawAttackStance>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub weapon_type: Vec<RawWeaponType>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub combat_stat: Vec<RawCombatStat>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub combat_triangle_bonus: Vec<RawCombatTriangleBonus>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub element: Vec<RawSimpleNamedIcon>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub elemental_bonus: Vec<RawElementalBonus>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub enemy: Vec<RawEnemy>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub combat_area: Vec<RawCombatArea>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub combat_area_category: Vec<RawCombatAreaCategory>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub dungeon: Vec<RawDungeon>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub slayer_master: Vec<RawSlayerMaster>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub attack: Vec<RawAttack>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub combat_passive: Vec<RawCombatPassive>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub prayer: Vec<RawPrayer>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub prayer_slot: Vec<RawPrayerSlot>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub magic_spell: Vec<RawMagicSpell>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub spell_book: Vec<RawSpellBook>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub imbuement: Vec<RawImbuement>,

    // Effects & Time/Weather
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub day_segment: Vec<RawDaySegment>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub weather_type: Vec<RawWeatherType>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub overgrowth_effect: Vec<RawOvergrowthEffect>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub stun_effect: Vec<RawCombatEffectBase>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub damage_over_time_effect: Vec<RawCombatEffectBase>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub bleed_effect: Vec<RawCombatEffectBase>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub end_of_turn_damage_effect: Vec<RawCombatEffectBase>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub end_of_turn_healing_effect: Vec<RawCombatEffectBase>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub turn_counting_effect: Vec<RawCombatEffectBase>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub attack_charging_effect: Vec<RawCombatEffectBase>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub attack_counting_effect: Vec<RawCombatEffectBase>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub stacking_effect: Vec<RawCombatEffectBase>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub random_magnitude_effect: Vec<RawCombatEffectBase>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub rare_bonuses_event: Vec<RawRareBonusesEvent>,

    /// Captures all remaining UI/navigation collections and any future Early Access collections.
    #[serde(flatten)]
    pub extra: HashMap<String, serde_json::Value>,
}

/// Parses a `serde_json::Value` into `T`, returning `None` gracefully on type mismatch.
pub fn parse_json_value<T: DeserializeOwned>(
    value: serde_json::Value,
) -> Result<T, serde_json::Error> {
    serde_json::from_value(value)
}

/// Extracts `Id` entries from an `EntityConfig` array (`[{ "Id": "...", "Priority": ... }]`).
pub fn extract_entity_config_ids(
    entity_config: &HashMap<String, HashMap<String, serde_json::Value>>,
    entity: &str,
    field: &str,
) -> Vec<String> {
    let Some(section) = entity_config.get(entity) else {
        return Vec::new();
    };
    let Some(val) = section.get(field) else {
        return Vec::new();
    };
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|entry| {
            entry
                .get("Id")
                .and_then(|v| v.as_str())
                .map(ToOwned::to_owned)
        })
        .collect()
}
