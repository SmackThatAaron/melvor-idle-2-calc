pub mod acquisition;
pub mod availability;
pub mod profile;
pub mod raw;
pub mod requirements;
pub mod statistic_inputs;

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Weak};

use mi2_pck::ExtractedBundle;
use mi2_pck::po::parse_po;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::acquisition::AcquisitionIndex;
use crate::availability::{Tier1FilterStats, apply_tier1_availability_gate};
pub use crate::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, FarmingProfileState, MasteryTaskProgress,
    OwnedPool, PlayerProfile, RanchingProfileState, Shared, SkillLoadout, SkillProgress,
    SlayerPreferences, TimeWeatherConfig,
};
use crate::raw::{
    KNOWN_CONDITION_TYPES, KNOWN_SCALING_TYPES, RawAttackChance, RawBuryCapability,
    RawChanceItemQty, RawCombatAreaEffect, RawCombatEffectBase, RawCombatStatsBlock,
    RawComponentModifier, RawCompostCapability, RawCosts, RawCurrencyQty, RawCurrencyRange,
    RawDisplayName, RawDropPool, RawEquipmentCapability, RawFishingBaitCapability,
    RawFoodCapability, RawGlobalModifier, RawHuntingTrapCapability, RawItemQty, RawItemRange,
    RawMelvorPackage, RawModifierBundle, RawOpenableCapability, RawPet, RawQuestStep,
    RawQuestStepTask, RawQuestVisualRequirements, RawToolbeltCapability, RawTypedData,
    RawWeaponCapability, RawWeightedItemDrop, extract_entity_config_ids, is_known_component_stat,
    is_known_global_stat_group, is_known_object_collection, parse_json_value,
};
use crate::requirements::{
    Requirement, RequirementStatus, UnmetRequirement, append_condition_group,
    evaluate_requirements_with_lookup, parse_requirements,
};

#[derive(Debug, Error)]
pub enum DataError {
    #[error("I/O error reading game bundle: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON deserialization error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid Melvor package: {0}")]
    InvalidPackage(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SchemaWarningKind {
    UnknownField,
    UnknownObjectCollection,
    UnknownModifier,
    UnknownRequirement,
    UnknownCondition,
    UnknownScaling,
    UnknownCapability,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SchemaWarning {
    pub kind: SchemaWarningKind,
    pub path: String,
    pub key: String,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SelectableEntry {
    pub id: String,
    pub display_name: String,
    pub status: RequirementStatus,
}

// ==================== Shared Normalized Primitives ====================

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct StatKey {
    pub stats_type: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ComponentRef {
    pub entity: String,
    pub component: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TypedData {
    pub kind: String,
    pub data: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GlobalModifier {
    pub stat_group: String,
    pub value: f64,
    pub condition: Option<TypedData>,
    pub scaling: Option<TypedData>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComponentModifier {
    pub stat: StatKey,
    pub value: f64,
    pub local_context: Option<serde_json::Value>,
    pub from_context: Option<serde_json::Value>,
    pub condition: Option<TypedData>,
    pub scaling: Option<TypedData>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModifierBundle {
    pub global: Vec<GlobalModifier>,
    pub component: Vec<ComponentModifier>,
    pub combat_effect: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalModifierDescription {
    pub stat_group: String,
    pub template_string: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentModifierDescription {
    pub stat: StatKey,
    pub local_context_object_combination: Vec<String>,
    pub from_context_type: Option<String>,
    pub from_context_object_combination: Vec<String>,
    pub template_string: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemQty {
    pub item_id: String,
    pub quantity: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChanceItemQty {
    pub item_id: String,
    pub quantity: i64,
    pub chance: f64,
    pub is_collectable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrencyQty {
    pub currency_id: String,
    pub quantity: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrencyRange {
    pub currency_id: String,
    pub min_quantity: i64,
    pub max_quantity: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemRange {
    pub item_id: String,
    pub min_quantity: i64,
    pub max_quantity: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeightedItemDrop {
    pub item_id: String,
    pub min_quantity: i64,
    pub max_quantity: i64,
    pub weight: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostBundle {
    pub items: Vec<ItemQty>,
    pub currencies: Vec<CurrencyQty>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DropTable {
    pub chance: f64,
    pub table: Vec<WeightedItemDrop>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DropPool {
    pub fixed_items: Vec<ItemRange>,
    pub item_tables: Vec<DropTable>,
    pub fixed_currencies: Vec<CurrencyRange>,
}

impl DropPool {
    pub fn all_item_ids(&self) -> Vec<String> {
        let mut out: Vec<String> = self.fixed_items.iter().map(|i| i.item_id.clone()).collect();
        for tb in &self.item_tables {
            out.extend(tb.table.iter().map(|r| r.item_id.clone()));
        }
        out
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CombatStatsBlock {
    pub stats: BTreeMap<String, f64>,
    pub power_ratings: BTreeMap<String, f64>,
    pub protection_ratings: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttackChance {
    pub attack_id: String,
    pub chance: f64,
}

// ==================== Item & 9 Capabilities ====================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EquipmentCapability {
    pub equipment_type: String,
    pub occupies_slots: Vec<String>,
    pub requirements: Vec<Requirement>,
    pub stats: CombatStatsBlock,
    pub bonuses: Option<ModifierBundle>,
    pub can_equip_quantity: bool,
    pub attacks: Vec<AttackChance>,
    pub ammo_type: Option<String>,
    pub consumes_on: Vec<TypedData>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolbeltCapability {
    pub fits_in_slot: String,
    pub requirements: Vec<Requirement>,
    pub bonuses: Option<ModifierBundle>,
    pub can_equip_quantity: bool,
    pub consumes_on: Vec<TypedData>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeaponCapability {
    pub weapon_type: String,
    pub damage_type: String,
    pub elements: Vec<String>,
    pub required_ammo_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FoodCapability {
    pub base_healing: i64,
    pub bonuses: Option<ModifierBundle>,
    #[serde(default)]
    pub bonuses_component: Option<ComponentRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenableCapability {
    pub always_drops: Vec<ItemQty>,
    pub drop_table: Vec<WeightedItemDrop>,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HuntingTrapCapability {
    pub trap_type: String,
    pub trap_bonuses: Vec<ComponentModifier>,
    pub fail_bonuses: Vec<ComponentModifier>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuryCapability {
    pub currency_gain: CurrencyQty,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CompostCapability {
    pub compost_modifier_template: Vec<ComponentModifier>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FishingBaitCapability {
    pub bonuses: Option<ModifierBundle>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ItemCapabilities {
    pub equipment: Option<EquipmentCapability>,
    pub toolbelt: Option<ToolbeltCapability>,
    pub weapon: Option<WeaponCapability>,
    pub food: Option<FoodCapability>,
    pub openable: Option<OpenableCapability>,
    pub hunting_trap: Option<HuntingTrapCapability>,
    pub bury: Option<BuryCapability>,
    pub compost: Option<CompostCapability>,
    pub fishing_bait: Option<FishingBaitCapability>,
    #[serde(default)]
    pub unknown_capabilities: HashMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemBankTag {
    pub bank_tag: String,
    pub is_product: bool,
    pub is_ingredient: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    pub id: String,
    pub display_name: String,
    pub display_name_plural: Option<String>,
    pub description: Option<String>,
    pub icon: String,
    pub sells_for: CurrencyQty,
    pub capabilities: ItemCapabilities,
    pub bank_tags: Vec<ItemBankTag>,
    pub ignore_completion: bool,
}

// ==================== Domain Registries ====================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Currency {
    pub id: String,
    pub display_name: String,
    pub display_name_short: String,
    pub icon: String,
    pub display_priority: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Skill {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub category: Option<String>,
    pub is_combat: bool,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EquipmentSlot {
    pub id: String,
    pub display_name: String,
    pub fits_type: String,
    pub unlock_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EquipmentSetBonusTier {
    pub item_count: u32,
    pub modifiers: ModifierBundle,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EquipmentSetBonus {
    pub id: String,
    pub display_name: String,
    pub items: Vec<String>,
    pub bonuses: Vec<EquipmentSetBonusTier>,
    #[serde(default)]
    pub applies_to: Vec<ComponentRef>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolbeltSlotType {
    pub id: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    pub category: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolbeltSlot {
    pub id: String,
    pub display_name: String,
    pub skill_id: Option<String>,
    pub fits_type: String,
    pub unlock_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoadoutSlot {
    pub id: String,
    pub display_name: String,
    pub unlock_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemUpgrade {
    pub id: String,
    pub upgraded_item: String,
    pub costs: CostBundle,
    pub quantity_per_upgrade: i64,
    pub root_items: Vec<String>,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecipeCategory {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecipeSubcategory {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WoodcuttingRecipe {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub category: Option<String>,
    pub subcategory: Option<String>,
    pub base_experience: f64,
    pub base_interval: f64,
    pub product: ItemQty,
    pub base_max_health: i64,
    pub random_products_per_hit: Vec<ChanceItemQty>,
    pub random_products_per_cut: Vec<ChanceItemQty>,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MiningRecipe {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub category: Option<String>,
    pub subcategory: Option<String>,
    pub base_experience: f64,
    pub base_interval: f64,
    pub base_product_chance: f64,
    pub product: ItemQty,
    pub random_products_per_hit: Vec<ChanceItemQty>,
    pub bar_item: Option<String>,
    pub stone_item: Option<String>,
    pub essence_item: Option<String>,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FishingLocation {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
    #[serde(default)]
    pub priority_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FishingRecipe {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub location: String,
    pub subcategory: Option<String>,
    pub base_experience: f64,
    pub base_min_interval: f64,
    pub base_max_interval: f64,
    pub fish_chance: f64,
    pub junk_item: Option<String>,
    pub random_products: Vec<WeightedItemDrop>,
    pub special_products: Vec<ChanceItemQty>,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArtisanRecipe {
    pub id: String,
    pub skill_id: String,
    pub display_name: String,
    pub icon: String,
    pub category: Option<String>,
    pub subcategory: Option<String>,
    pub base_experience: f64,
    pub base_interval: f64,
    pub steps: i64,
    pub ingredients: CostBundle,
    pub products: Vec<ChanceItemQty>,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
    #[serde(default)]
    pub goal_categories: Vec<String>,
}

impl ArtisanRecipe {
    /// Quest repairs can contain a placeholder with a zero chance. Keep
    /// the raw entries for simulation, excluding them from product choices.
    pub fn possible_products(&self) -> impl Iterator<Item = &ChanceItemQty> {
        self.products.iter().filter(|p| p.chance > 0.0)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CookingRecipe {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub category: Option<String>,
    pub subcategory: Option<String>,
    pub base_experience: f64,
    pub base_interval: f64,
    pub difficulty: f64,
    pub ingredients: CostBundle,
    pub products: Vec<ChanceItemQty>,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HerbloreRecipe {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub category: Option<String>,
    pub subcategory: Option<String>,
    pub potion_group: Option<String>,
    pub potency: Option<String>,
    pub potion_class: Option<String>,
    pub base_experience: f64,
    pub base_preparing_interval: f64,
    pub base_heating_interval: f64,
    pub base_stirring_interval: f64,
    pub base_bottling_interval: f64,
    pub ingredients: CostBundle,
    pub products: Vec<ChanceItemQty>,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HerblorePotionGroup {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub category: Option<String>,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HerblorePotionPotency {
    pub id: String,
    pub display_name: String,
    pub tier: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FiremakingRecipe {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub category: Option<String>,
    pub subcategory: Option<String>,
    pub base_experience: f64,
    pub base_interval: f64,
    pub ingredients: CostBundle,
    pub products: Vec<ChanceItemQty>,
    pub currency_reward: Option<CurrencyQty>,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

/// Permanently stripped in Tier-1 (`catalog.firemaking_bonfires` is always empty).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FiremakingBonfire {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub max_duration: f64,
    pub bonuses: Option<ModifierBundle>,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FiremakingEvent {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub chance: f64,
    pub reward: Option<ItemQty>,
    pub requirements: Vec<Requirement>,
    pub category: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SacrificialAnvilRewardMode {
    pub id: String,
    pub display_name: String,
    pub unlock_requirements: Vec<Requirement>,
    pub bonus_xp_weight: f64,
    pub bonus_xp_multiplier: f64,
    pub bonus_sale_value_weight: f64,
    pub bonus_sale_value_multiplier: f64,
    pub collectable_weight: f64,
    pub collectables: Vec<WeightedItemDrop>,
    pub allowed_categories: Vec<String>,
    pub disallowed_categories: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AstralOfferingsReward {
    pub item_id: String,
    pub quantity: i64,
    pub min_level: u32,
    pub max_level: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AstralOfferingsRewardMode {
    pub id: String,
    pub display_name: String,
    pub unlock_requirements: Vec<Requirement>,
    pub rewards: Vec<AstralOfferingsReward>,
    pub allowed_categories: Vec<String>,
    pub disallowed_categories: Vec<String>,
}

// ==================== Hunting ====================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HuntingLocation {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub base_survey_interval: f64,
    pub base_surveying_experience: f64,
    pub base_insights_chance: f64,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeightedSpeciesRef {
    pub species_id: String,
    pub weight: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HuntingAnimal {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub location: String,
    pub tool: Option<String>,
    pub preferred_bait: Option<String>,
    pub bait_modifier_template: Vec<ComponentModifier>,
    pub trap_type: Option<String>,
    pub base_experience: f64,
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
    pub products: Vec<ChanceItemQty>,
    pub surveying_products: Vec<ChanceItemQty>,
    pub rare_species: Vec<WeightedSpeciesRef>,
    pub base_rare_species_chance: f64,
    pub enable_trapless: bool,
    pub trapless_bonuses: Vec<ComponentModifier>,
    pub trapless_requirements: Vec<Requirement>,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HuntingAnimalSpecies {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub extra_products: Vec<ChanceItemQty>,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HuntingJournalBonus {
    pub id: String,
    pub unlock_level: u32,
    pub journal_modifier_template: Vec<ComponentModifier>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedIconEntry {
    pub id: String,
    pub display_name: String,
    pub icon: String,
}

// ==================== Agility ====================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgilityLocation {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub is_technique_location: bool,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgilityTechnique {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub level_cap: u32,
    pub unlock_requirements: Vec<Requirement>,
    pub difficulty_met_bonuses: Vec<ComponentModifier>,
    pub training_location: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimedCompletionReward {
    pub time_in_ms: f64,
    pub chance: f64,
    pub items: Vec<ItemQty>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgilityCourse {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub location: String,
    pub paths: Vec<String>,
    pub entry_cost: Option<CostBundle>,
    pub completion_rewards: Option<CostBundle>,
    pub timed_completion_rewards: Vec<TimedCompletionReward>,
    pub gives_technique_xp: bool,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgilityCoursePath {
    pub id: String,
    pub display_name: String,
    pub obstacles: Vec<String>,
    pub base_experience: f64,
    pub base_technique_experience: f64,
    pub random_obstacle_products: Vec<ChanceItemQty>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgilityObstacle {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub base_interval: f64,
    pub technique: Option<String>,
    pub difficulty: f64,
    pub damage: f64,
    pub is_trap: bool,
    pub shortcut_costs: Option<CostBundle>,
    pub shortcut_requirements: Vec<Requirement>,
}

// ==================== Thieving ====================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThievingLocation {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub available_distractions: Vec<String>,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThievingRecipe {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub category: String,
    pub recipe_type: Option<String>,
    pub base_experience: f64,
    pub base_interval: f64,
    pub stages: i64,
    pub damage: i64,
    pub perception: f64,
    pub base_currency_loot_chance: f64,
    pub currency_reward: Option<CurrencyRange>,
    pub base_common_loot_chance: f64,
    pub common_drop_table: Vec<WeightedItemDrop>,
    pub base_rare_loot_chance: f64,
    pub rare_drop_table: Vec<WeightedItemDrop>,
    pub completion_drop_table: Vec<WeightedItemDrop>,
    pub heist_bonuses: Vec<String>,
    pub requirements: Vec<Requirement>,
    pub access_requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThievingDistraction {
    pub id: String,
    pub display_name: String,
    pub bonuses: Vec<ComponentModifier>,
    pub requirements: Vec<Requirement>,
    pub linked_shop_purchase: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThievingHeistBonus {
    pub id: String,
    pub display_name: String,
    pub bonuses: Vec<ComponentModifier>,
    pub requirements: Vec<Requirement>,
}

// ==================== Astrology ====================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AstrologyConstellation {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    #[serde(default)]
    pub category: Option<String>,
    pub base_experience: f64,
    pub base_interval: f64,
    pub base_knowledge: f64,
    pub minor_node_unlock_knowledge: Vec<i64>,
    pub minor_nodes: Vec<String>,
    pub minor_nodes_per_major_node: u32,
    pub major_nodes: Vec<String>,
    pub star_nodes: Vec<String>,
    pub events: Vec<String>,
    pub entities: Vec<String>,
    pub per_minor_node_bonuses: Option<ModifierBundle>,
    pub requirements: Vec<Requirement>,
    pub secondary_requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AstrologyNode {
    pub id: String,
    pub display_name: String,
    pub node_type: String,
    pub description: Option<String>,
    pub bonuses: Option<ModifierBundle>,
    pub unlock_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AstrologyStarNode {
    pub id: String,
    pub node_type: String,
    pub position_x: f64,
    pub position_y: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AstrologyObservationEvent {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub event_type: String,
    pub chance: f64,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeightedEventRef {
    pub event_id: String,
    pub weight: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AstrologyTableEvent {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub event_type: String,
    pub chance: f64,
    pub requirements: Vec<Requirement>,
    pub events: Vec<WeightedEventRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AstrologyItemEvent {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub event_type: String,
    pub chance: f64,
    pub item_id: String,
    pub base_quantity: i64,
    pub level_scaling_quantity: f64,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AstrologyBonusesEvent {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub event_type: String,
    pub chance: f64,
    pub bonuses: Option<ModifierBundle>,
    pub charges: i64,
    #[serde(default)]
    pub consumes_on: Vec<TypedData>,
    pub requirements: Vec<Requirement>,
}

// ==================== Farming & Ranching ====================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FarmingCategory {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub disease_value_adjuster: f64,
    pub pest_value_adjuster: f64,
    pub can_water: bool,
    pub can_compost: bool,
    pub attracts_disease: bool,
    pub attracts_pests: bool,
    pub watering_modifier_template: Vec<ComponentModifier>,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FarmingPlot {
    pub id: String,
    pub display_name: String,
    pub category: String,
    pub costs: CostBundle,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FarmingRecipe {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub category: String,
    pub base_experience: f64,
    pub base_interval: f64,
    pub product: ItemQty,
    pub ingredients: CostBundle,
    pub disease_value_adjuster: f64,
    pub pest_value_adjuster: f64,
    pub automation_costs: CostBundle,
    pub automation_requirements: Vec<Requirement>,
    pub free_auto_watering_requirements: Vec<Requirement>,
    pub regrows: i64,
    pub regrow_interval: f64,
    pub grown_interval: f64,
    pub bonuses_when_grown: Option<ModifierBundle>,
    #[serde(default)]
    pub can_water: Option<bool>,
    #[serde(default)]
    pub can_compost: Option<bool>,
    #[serde(default)]
    pub attracts_disease: Option<bool>,
    #[serde(default)]
    pub attracts_pests: Option<bool>,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GrainMill {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub storage_items: Vec<String>,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GrainMillRecipe {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub category: Option<String>,
    pub base_experience: f64,
    pub product: ItemQty,
    pub ingredients: CostBundle,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RanchingLand {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub costs: CostBundle,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RanchingEnclosure {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    #[serde(default)]
    pub category: Option<String>,
    pub animals: Vec<String>,
    pub animal_limit: u32,
    pub costs: CostBundle,
    pub upgrades_to: Option<String>,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RanchingEnclosureUpgrade {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub bonuses: Vec<ComponentModifier>,
    pub costs: CostBundle,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RanchingTreat {
    pub item_id: String,
    pub quantity: i64,
    pub satisfaction: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RanchingVariantRef {
    pub variant_id: String,
    pub weight: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackSatisfactionBonus {
    pub id: String,
    pub animal_count: u32,
    pub satisfaction: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RanchingAnimal {
    pub id: String,
    pub display_name: String,
    pub display_name_plural: Option<String>,
    pub icon: String,
    #[serde(default)]
    pub category: Option<String>,
    pub base_experience: f64,
    pub purchase_costs: CostBundle,
    pub base_variant_interval: f64,
    pub lifespan_interval: f64,
    pub product_interval: f64,
    pub base_variant: Option<String>,
    pub variants: Vec<RanchingVariantRef>,
    pub products: Vec<ItemQty>,
    pub eats: Vec<ItemQty>,
    pub treats: Vec<RanchingTreat>,
    pub requires_pets: bool,
    pub pack_satisfaction_bonuses: Vec<PackSatisfactionBonus>,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RanchingAnimalVariant {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub requirements: Vec<Requirement>,
    pub self_bonuses: Vec<ComponentModifier>,
    pub global_bonuses: Option<ModifierBundle>,
}

// ==================== Shop, Quests, Pets, Mastery Guild ====================

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShopCategory {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub description: Option<String>,
    pub skill_id: Option<String>,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShopSubcategory {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub category: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ShopProvides {
    pub items: Vec<ItemQty>,
    pub currencies: Vec<CurrencyQty>,
    pub bonuses: Option<ModifierBundle>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShopPurchase {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub description: Option<String>,
    pub subcategory: String,
    pub provides: ShopProvides,
    pub costs: CostBundle,
    pub allow_bulk_purchase: bool,
    pub default_buy_limit: i64,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestRewards {
    pub items: Vec<ItemQty>,
    pub currencies: Vec<CurrencyQty>,
    pub custom_rewards: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuestStepTask {
    pub id: String,
    #[serde(default)]
    pub goals: Vec<serde_json::Value>,
    #[serde(default)]
    pub condition_goals: Vec<serde_json::Value>,
    #[serde(default)]
    pub cost_items: Vec<ItemQty>,
    #[serde(default)]
    pub cost_currencies: Vec<CurrencyQty>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuestStep {
    pub id: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub completed_description: Option<String>,
    #[serde(default)]
    pub tasks: Vec<QuestStepTask>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct QuestVisualRequirements {
    #[serde(default)]
    pub conditions: Vec<Requirement>,
    #[serde(default)]
    pub custom_conditions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Quest {
    pub id: String,
    pub display_name: String,
    pub description: Option<String>,
    pub category: Option<String>,
    pub step_count: usize,
    #[serde(default)]
    pub ignore_completion: bool,
    #[serde(default)]
    pub steps: Vec<QuestStep>,
    #[serde(default)]
    pub visual_required: QuestVisualRequirements,
    #[serde(default)]
    pub visual_recommended: QuestVisualRequirements,
    pub rewards: QuestRewards,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pet {
    pub id: String,
    pub display_name: String,
    pub skill_id: Option<String>,
    pub description: Option<String>,
    pub icon: String,
    pub bonuses: Option<ModifierBundle>,
}

/// An unconditional pet unlock roll on a gain of skill XP.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PetXpTrigger {
    pub skill_id: String,
    pub scale_factor: f64,
}

impl PetXpTrigger {
    fn from_raw(pet: &RawPet, namespace: &str, skills: &BTreeMap<String, Skill>) -> Option<Self> {
        let trigger = pet.trigger.as_ref()?.as_object()?;
        if pet.goal.is_some()
            || trigger.get("Type")?.as_str()? != "MelvorBase:ChancePerExperience"
            || trigger
                .keys()
                .any(|key| !matches!(key.as_str(), "Type" | "Data"))
        {
            return None;
        }
        let data = trigger.get("Data")?.as_object()?;
        if data.iter().any(|(key, value)| match key.as_str() {
            "Component" | "ScaleFactor" => false,
            "Chance" | "Conditions" => !value.is_null(),
            _ => true,
        }) {
            return None;
        }
        let component = data.get("Component")?.as_object()?;
        if component.len() != 2 || component.get("Component")?.as_str()? != "Experience" {
            return None;
        }
        let skill_id = qualify(namespace, component.get("Entity")?.as_str()?);
        let scale_factor = data.get("ScaleFactor")?.as_f64()?;
        (skills.contains_key(&skill_id) && scale_factor.is_finite() && scale_factor > 0.0)
            .then_some(Self {
                skill_id,
                scale_factor,
            })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MasteryGuildCategory {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub base_points: i64,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MasteryGuildRank {
    pub id: String,
    pub skill_id: Option<String>,
    pub display_name: String,
    pub point_percent_required: f64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MasteryGuildBonusRewards {
    pub items: Vec<ItemQty>,
    pub currencies: Vec<CurrencyQty>,
    pub bonuses: Option<ModifierBundle>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MasteryGuildBonus {
    pub id: String,
    pub skill_id: Option<String>,
    pub display_name: String,
    pub requirements: Vec<Requirement>,
    pub custom_description: Option<String>,
    pub rewards: MasteryGuildBonusRewards,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MasteryGuildTask {
    pub id: String,
    pub skill_id: Option<String>,
    pub category: String,
    pub custom_description: Option<String>,
    pub goal: Option<serde_json::Value>,
    #[serde(default)]
    pub condition_goal: Option<serde_json::Value>,
    #[serde(default)]
    pub has_trigger_goal: bool,
    pub linked_task: Option<String>,
}

// ==================== Combat, Slayer, Prayers, Spells, Effects ====================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CombatLevelDef {
    pub id: String,
    pub skill_id: String,
    pub display_priority: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LevelRatio {
    pub level_id: String,
    pub ratio: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombatStyle {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub max_hitpoints_level: String,
    pub max_ward_stat: String,
    pub armour_stat: String,
    pub lifesteal_stat: String,
    pub attack_interval_stat: String,
    pub accuracy_rating_levels: Vec<LevelRatio>,
    pub evasion_levels: Vec<LevelRatio>,
    pub max_hit_formula: Option<TypedData>,
    pub combat_level_ratios: Vec<LevelRatio>,
    pub uses_spells: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DamageExperienceGain {
    pub skill_id: String,
    pub experience_per_damage: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AttackStance {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub combat_style: String,
    pub evasion_stat: String,
    pub accuracy_stat: String,
    pub experience_gain: Vec<DamageExperienceGain>,
    pub bonuses: Option<ModifierBundle>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeaponType {
    pub id: String,
    pub display_name: String,
    pub stances: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CombatStatDef {
    pub id: String,
    pub display_name: String,
    pub display_name_short: Option<String>,
    pub icon: String,
    pub is_percent: bool,
    pub allow_negative: bool,
    pub display_priority: i64,
    pub category: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombatTriangleBonus {
    pub id: String,
    pub display_name: String,
    pub player_style: String,
    pub enemy_style: String,
    pub is_positive_for_player: bool,
    pub bonuses: Option<ModifierBundle>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ElementalBonus {
    pub id: String,
    pub display_name: String,
    pub player_element: String,
    pub enemy_element: String,
    pub is_positive_for_player: bool,
    pub bonuses: Option<ModifierBundle>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnemyStanceWeight {
    pub stance_id: String,
    pub weight: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Enemy {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub levels: BTreeMap<String, u32>,
    pub stats: CombatStatsBlock,
    pub damage_type: Option<String>,
    pub element: Option<String>,
    pub stances: Vec<EnemyStanceWeight>,
    pub drops: DropPool,
    pub attacks: Vec<AttackChance>,
    pub passives: Vec<String>,
    pub requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
    pub ignore_completion: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CombatAreaEffect {
    pub magnitude: i32,
    pub modifiers: ModifierBundle,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombatArea {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub category: String,
    pub difficulty: Option<String>,
    pub darkness: i64,
    pub enemies: Vec<String>,
    pub passives: Vec<String>,
    pub effect: Option<CombatAreaEffect>,
    pub rewards: Option<DropPool>,
    pub unlock_requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombatAreaCategory {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub description: Option<String>,
    pub bonuses: Option<ModifierBundle>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DungeonWaveEnemy {
    pub enemy_id: String,
    pub weight: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DungeonWave {
    pub enemies: Vec<DungeonWaveEnemy>,
    pub count: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Dungeon {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub category: String,
    pub difficulty: Option<String>,
    pub darkness: i64,
    pub waves: Vec<DungeonWave>,
    pub rewards: DropPool,
    pub passives: Vec<String>,
    pub effect: Option<CombatAreaEffect>,
    pub unlock_requirements: Vec<Requirement>,
    pub display_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlayerBlockSlot {
    pub id: String,
    pub unlock_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlayerMaster {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub areas: Vec<String>,
    pub unlock_requirements: Vec<Requirement>,
    pub base_task_length: u32,
    pub reroll_cost: CurrencyQty,
    pub block_slots: Vec<SlayerBlockSlot>,
    pub block_cost: CurrencyQty,
    pub reward_currency: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attack {
    pub id: String,
    pub display_name: String,
    pub damage_type: Option<String>,
    pub hits: Vec<serde_json::Value>,
    pub is_avoidable: bool,
    pub pre_hit_effects: Vec<serde_json::Value>,
    pub on_hit_effects: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombatPassive {
    pub id: String,
    pub display_name: String,
    pub modifiers: ModifierBundle,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Prayer {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub fits_in_slot: String,
    pub bonuses: Option<ModifierBundle>,
    pub cost: CurrencyQty,
    pub consumes_on: Option<TypedData>,
    pub unlock_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrayerSlot {
    pub id: String,
    pub fits_type: String,
    pub unlock_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MagicSpell {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub book: String,
    pub element: String,
    pub stats: CombatStatsBlock,
    pub rune_costs: Vec<ItemQty>,
    pub unlock_requirements: Vec<Requirement>,
    pub attack_override: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpellBook {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Imbuement {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub element: String,
    pub rune_costs: Vec<ItemQty>,
    pub unlock_requirements: Vec<Requirement>,
    pub bonuses: Option<ModifierBundle>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaySegment {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub start_time: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherType {
    pub id: String,
    pub display_name: String,
    pub weight: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OvergrowthEffect {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub applies_to_category: String,
    pub bonuses: Vec<ComponentModifier>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombatEffectDef {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub is_positive: bool,
    pub modifiers: Shared<Vec<ComponentModifier>>,
    pub default_turns: Option<i64>,
    pub default_attacks: Option<i64>,
    pub removal_effect: Option<serde_json::Value>,
    pub proc_interval: Option<f64>,
    pub proc_count: Option<i64>,
    pub damage_per_proc: Option<serde_json::Value>,
    pub percent_damage_dealt_per_proc: Option<f64>,
    pub damage_per_turn: Option<serde_json::Value>,
    pub healing_per_turn: Option<serde_json::Value>,
    pub max_stacks: Option<i64>,
    pub default_stacks_to_add: Option<i64>,
    pub stacks_required: Option<i64>,
    pub remove_on_miss: Option<bool>,
    pub should_interrupt_turn: Option<bool>,
    pub default_min_stacks: Option<i64>,
    pub default_max_stacks: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RareBonusesEvent {
    pub id: String,
    pub display_name: String,
    pub icon: String,
    pub event_type: String,
    pub chance: f64,
    pub bonuses: Option<ModifierBundle>,
    pub charges: i64,
    #[serde(default)]
    pub skill_id: Option<String>,
    #[serde(default)]
    pub consumes_on: Vec<TypedData>,
    pub requirements: Vec<Requirement>,
}

// ==================== GameCatalog ====================

/// Unique identity token for a live [`GameCatalog`] instance, used to key
/// cross-job caches without requiring callers to pass an `Arc<GameCatalog>`.
/// Always mints a fresh identity on `Default` and `Clone` so mutated clones
/// never alias cached entries from the original catalog.
#[derive(Debug)]
pub struct CatalogIdentity(Arc<()>);

impl Default for CatalogIdentity {
    fn default() -> Self {
        Self(Arc::new(()))
    }
}

impl Clone for CatalogIdentity {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl PartialEq for CatalogIdentity {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl CatalogIdentity {
    pub fn downgrade(&self) -> Weak<()> {
        Arc::downgrade(&self.0)
    }
}

/// Complete normalized, Tier-1-filtered Melvor Idle 2 game catalog.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GameCatalog {
    #[serde(skip)]
    pub identity: CatalogIdentity,
    pub namespace: String,
    pub global_modifier_descriptions: Vec<GlobalModifierDescription>,
    pub component_modifier_descriptions: Vec<ComponentModifierDescription>,

    // Core
    pub items: BTreeMap<String, Item>,
    pub currencies: BTreeMap<String, Currency>,
    pub skills: BTreeMap<String, Skill>,
    /// Skill IDs in the game's full sidebar. Simulation iteration stays keyed by ID.
    #[serde(default)]
    pub skill_sidebar_order: Vec<String>,
    pub equipment_slots: BTreeMap<String, EquipmentSlot>,
    pub equipment_set_bonuses: BTreeMap<String, EquipmentSetBonus>,
    pub toolbelt_slots: BTreeMap<String, ToolbeltSlot>,
    #[serde(default)]
    pub toolbelt_slot_types: BTreeMap<String, ToolbeltSlotType>,
    pub loadout_slots: BTreeMap<String, LoadoutSlot>,
    pub item_upgrades: BTreeMap<String, ItemUpgrade>,

    // Recipes
    pub recipe_categories: BTreeMap<String, RecipeCategory>,
    pub recipe_subcategories: BTreeMap<String, RecipeSubcategory>,
    #[serde(default)]
    pub woodcutting_recipe_categories: BTreeMap<String, RecipeCategory>,
    pub woodcutting_recipes: BTreeMap<String, WoodcuttingRecipe>,
    #[serde(default)]
    pub mining_recipe_categories: BTreeMap<String, RecipeCategory>,
    pub mining_recipes: BTreeMap<String, MiningRecipe>,
    pub mining_stone_items: Vec<String>,
    pub mining_essence_items: Vec<String>,
    pub fishing_locations: BTreeMap<String, FishingLocation>,
    pub fishing_recipes: BTreeMap<String, FishingRecipe>,
    pub artisan_recipes: BTreeMap<String, ArtisanRecipe>,
    pub cooking_recipes: BTreeMap<String, CookingRecipe>,
    pub herblore_recipes: BTreeMap<String, HerbloreRecipe>,
    pub herblore_potion_groups: BTreeMap<String, HerblorePotionGroup>,
    pub herblore_potion_potencies: BTreeMap<String, HerblorePotionPotency>,
    pub firemaking_recipes: BTreeMap<String, FiremakingRecipe>,
    /// Permanently stripped in Tier-1 (always empty).
    pub firemaking_bonfires: BTreeMap<String, FiremakingBonfire>,
    pub firemaking_events: BTreeMap<String, FiremakingEvent>,
    pub sacrificial_anvil_reward_modes: BTreeMap<String, SacrificialAnvilRewardMode>,
    pub astral_offerings_reward_modes: BTreeMap<String, AstralOfferingsRewardMode>,

    // Hunting
    pub hunting_locations: BTreeMap<String, HuntingLocation>,
    pub hunting_animals: BTreeMap<String, HuntingAnimal>,
    pub hunting_animal_species: BTreeMap<String, HuntingAnimalSpecies>,
    pub hunting_journal_bonuses: BTreeMap<String, HuntingJournalBonus>,
    pub hunting_trap_types: BTreeMap<String, NamedIconEntry>,
    pub hunting_tools: BTreeMap<String, NamedIconEntry>,

    // Agility
    pub agility_locations: BTreeMap<String, AgilityLocation>,
    pub agility_techniques: BTreeMap<String, AgilityTechnique>,
    pub agility_courses: BTreeMap<String, AgilityCourse>,
    pub agility_course_paths: BTreeMap<String, AgilityCoursePath>,
    pub agility_obstacles: BTreeMap<String, AgilityObstacle>,

    // Thieving
    pub thieving_locations: BTreeMap<String, ThievingLocation>,
    pub thieving_recipes: BTreeMap<String, ThievingRecipe>,
    pub thieving_recipe_types: BTreeMap<String, NamedIconEntry>,
    pub thieving_distractions: BTreeMap<String, ThievingDistraction>,
    pub thieving_heist_bonuses: BTreeMap<String, ThievingHeistBonus>,

    // Astrology
    pub astrology_constellations: BTreeMap<String, AstrologyConstellation>,
    pub astrology_nodes: BTreeMap<String, AstrologyNode>,
    pub astrology_star_nodes: BTreeMap<String, AstrologyStarNode>,
    pub astrology_global_events: Vec<String>,
    pub astrology_observation_events: BTreeMap<String, AstrologyObservationEvent>,
    pub astrology_table_events: BTreeMap<String, AstrologyTableEvent>,
    pub astrology_item_events: BTreeMap<String, AstrologyItemEvent>,
    pub astrology_bonuses_events: BTreeMap<String, AstrologyBonusesEvent>,

    // Farming & Ranching
    pub farming_categories: BTreeMap<String, FarmingCategory>,
    #[serde(default)]
    pub farming_mill_categories: BTreeMap<String, RecipeCategory>,
    pub farming_plots: BTreeMap<String, FarmingPlot>,
    pub farming_recipes: BTreeMap<String, FarmingRecipe>,
    pub grain_mills: BTreeMap<String, GrainMill>,
    pub grain_mill_recipes: BTreeMap<String, GrainMillRecipe>,
    #[serde(default)]
    pub ranching_categories: BTreeMap<String, RecipeCategory>,
    pub ranching_lands: BTreeMap<String, RanchingLand>,
    /// Canonical `EntityConfig.Ranching.Land` order from the game catalog (`Land1`, `Land2`, ..., `Land12`),
    /// matching DLL `RanchingPassiveComponent.ActiveLand` iteration order.
    #[serde(default)]
    pub ranching_land_order: Vec<String>,
    /// Hunting compatibility lists follow the item registry, not ID sorting.
    #[serde(default)]
    pub hunting_trap_order: Vec<String>,
    pub ranching_enclosures: BTreeMap<String, RanchingEnclosure>,
    pub ranching_enclosure_upgrades: BTreeMap<String, RanchingEnclosureUpgrade>,
    pub ranching_animals: BTreeMap<String, RanchingAnimal>,
    pub ranching_animal_variants: BTreeMap<String, RanchingAnimalVariant>,

    // Shop, Quests, Pets, Mastery Guild
    pub shop_categories: BTreeMap<String, ShopCategory>,
    pub shop_subcategories: BTreeMap<String, ShopSubcategory>,
    pub shop_purchases: BTreeMap<String, ShopPurchase>,
    pub quests: BTreeMap<String, Quest>,
    pub pets: BTreeMap<String, Pet>,
    /// Simple skill XP triggers keyed by qualified live pet ID.
    #[serde(default)]
    pub pet_xp_triggers: BTreeMap<String, PetXpTrigger>,
    pub mastery_guild_categories: BTreeMap<String, MasteryGuildCategory>,
    pub mastery_guild_ranks: BTreeMap<String, MasteryGuildRank>,
    pub mastery_guild_bonuses: BTreeMap<String, MasteryGuildBonus>,
    pub mastery_guild_tasks: BTreeMap<String, MasteryGuildTask>,
    /// Raw TriggerGoal objects keyed by qualified live mastery guild task ID.
    #[serde(default)]
    pub mastery_guild_triggers: BTreeMap<String, serde_json::Value>,

    // Combat, Slayer, Prayers, Spells, Effects
    pub combat_levels: BTreeMap<String, CombatLevelDef>,
    pub combat_styles: BTreeMap<String, CombatStyle>,
    pub attack_stances: BTreeMap<String, AttackStance>,
    #[serde(default)]
    pub weapon_types: BTreeMap<String, WeaponType>,
    pub combat_stats: BTreeMap<String, CombatStatDef>,
    pub combat_triangle_bonuses: BTreeMap<String, CombatTriangleBonus>,
    pub elements: BTreeMap<String, NamedIconEntry>,
    pub elemental_bonuses: BTreeMap<String, ElementalBonus>,
    pub enemies: BTreeMap<String, Enemy>,
    pub combat_areas: BTreeMap<String, CombatArea>,
    pub combat_area_categories: BTreeMap<String, CombatAreaCategory>,
    pub dungeons: BTreeMap<String, Dungeon>,
    pub slayer_masters: BTreeMap<String, SlayerMaster>,
    pub attacks: BTreeMap<String, Attack>,
    pub combat_passives: BTreeMap<String, CombatPassive>,
    pub prayers: BTreeMap<String, Prayer>,
    pub prayer_slots: BTreeMap<String, PrayerSlot>,
    pub magic_spells: BTreeMap<String, MagicSpell>,
    pub spell_books: BTreeMap<String, SpellBook>,
    pub imbuements: BTreeMap<String, Imbuement>,

    // Effects & Time/Weather
    pub day_segments: BTreeMap<String, DaySegment>,
    pub weather_types: BTreeMap<String, WeatherType>,
    pub overgrowth_effects: BTreeMap<String, OvergrowthEffect>,
    pub stun_effects: BTreeMap<String, CombatEffectDef>,
    pub damage_over_time_effects: BTreeMap<String, CombatEffectDef>,
    pub bleed_effects: BTreeMap<String, CombatEffectDef>,
    pub end_of_turn_damage_effects: BTreeMap<String, CombatEffectDef>,
    pub end_of_turn_healing_effects: BTreeMap<String, CombatEffectDef>,
    pub turn_counting_effects: BTreeMap<String, CombatEffectDef>,
    pub attack_charging_effects: BTreeMap<String, CombatEffectDef>,
    pub attack_counting_effects: BTreeMap<String, CombatEffectDef>,
    pub stacking_effects: BTreeMap<String, CombatEffectDef>,
    pub random_magnitude_effects: BTreeMap<String, CombatEffectDef>,
    pub rare_bonuses_events: BTreeMap<String, RareBonusesEvent>,

    // Localization, Assets, Diagnostics, Acquisition DAG Index
    pub localization: HashMap<String, String>,
    pub icon_manifest: HashMap<String, PathBuf>,
    pub tier1_stats: Tier1FilterStats,
    pub unmodeled_schema_warnings: Vec<SchemaWarning>,
    pub acquisition_index: AcquisitionIndex,
}

impl GameCatalog {
    /// Resolves a localization key against parsed `en_GB.po`, falling back to `key` verbatim.
    pub fn resolve_text<'a>(&'a self, key: &'a str) -> &'a str {
        self.localization
            .get(key)
            .map(String::as_str)
            .unwrap_or(key)
    }

    pub fn selectable_items(
        &self,
        profile: &PlayerProfile,
        preview_locked: bool,
    ) -> Vec<SelectableEntry> {
        let lookup = self.acquisition_index.lookup();
        self.items
            .values()
            .filter_map(|item| {
                let status = match (&item.capabilities.equipment, &item.capabilities.toolbelt) {
                    (Some(eq), Some(tb)) => {
                        let eq_status =
                            evaluate_requirements_with_lookup(&eq.requirements, profile, lookup);
                        let tb_status =
                            evaluate_requirements_with_lookup(&tb.requirements, profile, lookup);
                        if eq_status.is_unlocked() || tb_status.is_unlocked() {
                            RequirementStatus::Unlocked
                        } else {
                            let mut merged: Vec<UnmetRequirement> = Vec::new();
                            for unmet in eq_status.unmet().iter().chain(tb_status.unmet().iter()) {
                                if !merged.contains(unmet) {
                                    merged.push(unmet.clone());
                                }
                            }
                            RequirementStatus::Locked(merged)
                        }
                    }
                    (Some(eq), None) => {
                        evaluate_requirements_with_lookup(&eq.requirements, profile, lookup)
                    }
                    (None, Some(tb)) => {
                        evaluate_requirements_with_lookup(&tb.requirements, profile, lookup)
                    }
                    (None, None) => RequirementStatus::Unlocked,
                };
                (preview_locked || status.is_unlocked()).then(|| SelectableEntry {
                    id: item.id.clone(),
                    display_name: item.display_name.clone(),
                    status,
                })
            })
            .collect()
    }

    pub fn selectable_equipment_items(
        &self,
        profile: &PlayerProfile,
        preview_locked: bool,
    ) -> Vec<SelectableEntry> {
        let lookup = self.acquisition_index.lookup();
        self.items
            .values()
            .filter_map(|item| {
                let eq = item.capabilities.equipment.as_ref()?;
                let status = evaluate_requirements_with_lookup(&eq.requirements, profile, lookup);
                (preview_locked || status.is_unlocked()).then(|| SelectableEntry {
                    id: item.id.clone(),
                    display_name: item.display_name.clone(),
                    status,
                })
            })
            .collect()
    }

    pub fn selectable_toolbelt_items(
        &self,
        profile: &PlayerProfile,
        preview_locked: bool,
    ) -> Vec<SelectableEntry> {
        let lookup = self.acquisition_index.lookup();
        self.items
            .values()
            .filter_map(|item| {
                let tb = item.capabilities.toolbelt.as_ref()?;
                let status = evaluate_requirements_with_lookup(&tb.requirements, profile, lookup);
                (preview_locked || status.is_unlocked()).then(|| SelectableEntry {
                    id: item.id.clone(),
                    display_name: item.display_name.clone(),
                    status,
                })
            })
            .collect()
    }

    // Keep the navigation gate in its own condition group. A recipe's
    // alternatives cannot satisfy the skill's prerequisites (or vice versa).
    pub(crate) fn skill_requirements(&self, skill_id: &str) -> Vec<Requirement> {
        let mut requirements = Vec::new();
        if let Some(skill) = self.skills.get(skill_id) {
            append_condition_group(&mut requirements, &skill.requirements);
        }
        requirements
    }

    pub fn effective_woodcutting_recipe_requirements(
        &self,
        r: &WoodcuttingRecipe,
    ) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Woodcutting");
        append_condition_group(&mut reqs, &r.requirements);
        append_condition_group(&mut reqs, &r.display_requirements);
        if let Some(cat_id) = &r.category
            && let Some(cat) = self.woodcutting_recipe_categories.get(cat_id)
        {
            append_condition_group(&mut reqs, &cat.requirements);
            append_condition_group(&mut reqs, &cat.display_requirements);
        }
        if let Some(sub_id) = &r.subcategory
            && let Some(sub) = self.recipe_subcategories.get(sub_id)
        {
            append_condition_group(&mut reqs, &sub.requirements);
            append_condition_group(&mut reqs, &sub.display_requirements);
        }
        reqs
    }

    pub fn effective_mining_recipe_requirements(&self, r: &MiningRecipe) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Mining");
        append_condition_group(&mut reqs, &r.requirements);
        append_condition_group(&mut reqs, &r.display_requirements);
        if let Some(cat_id) = &r.category
            && let Some(cat) = self.mining_recipe_categories.get(cat_id)
        {
            append_condition_group(&mut reqs, &cat.requirements);
            append_condition_group(&mut reqs, &cat.display_requirements);
        }
        if let Some(sub_id) = &r.subcategory
            && let Some(sub) = self.recipe_subcategories.get(sub_id)
        {
            append_condition_group(&mut reqs, &sub.requirements);
            append_condition_group(&mut reqs, &sub.display_requirements);
        }
        reqs
    }

    pub fn effective_fishing_recipe_requirements(&self, r: &FishingRecipe) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Fishing");
        append_condition_group(&mut reqs, &r.requirements);
        append_condition_group(&mut reqs, &r.display_requirements);
        if let Some(loc) = self.fishing_locations.get(&r.location) {
            append_condition_group(&mut reqs, &loc.requirements);
            append_condition_group(&mut reqs, &loc.display_requirements);
        }
        if let Some(sub_id) = &r.subcategory
            && let Some(sub) = self.recipe_subcategories.get(sub_id)
        {
            append_condition_group(&mut reqs, &sub.requirements);
            append_condition_group(&mut reqs, &sub.display_requirements);
        }
        reqs
    }

    pub fn effective_artisan_recipe_requirements(&self, r: &ArtisanRecipe) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements(&r.skill_id);
        append_condition_group(&mut reqs, &r.requirements);
        append_condition_group(&mut reqs, &r.display_requirements);
        if let Some(cat_id) = &r.category
            && let Some(cat) = self.recipe_categories.get(cat_id)
        {
            append_condition_group(&mut reqs, &cat.requirements);
            append_condition_group(&mut reqs, &cat.display_requirements);
        }
        if let Some(sub_id) = &r.subcategory
            && let Some(sub) = self.recipe_subcategories.get(sub_id)
        {
            append_condition_group(&mut reqs, &sub.requirements);
            append_condition_group(&mut reqs, &sub.display_requirements);
        }
        reqs
    }

    pub fn effective_cooking_recipe_requirements(&self, r: &CookingRecipe) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Cooking");
        append_condition_group(&mut reqs, &r.requirements);
        append_condition_group(&mut reqs, &r.display_requirements);
        if let Some(cat_id) = &r.category
            && let Some(cat) = self.recipe_categories.get(cat_id)
        {
            append_condition_group(&mut reqs, &cat.requirements);
            append_condition_group(&mut reqs, &cat.display_requirements);
        }
        if let Some(sub_id) = &r.subcategory
            && let Some(sub) = self.recipe_subcategories.get(sub_id)
        {
            append_condition_group(&mut reqs, &sub.requirements);
            append_condition_group(&mut reqs, &sub.display_requirements);
        }
        reqs
    }

    pub fn effective_herblore_recipe_requirements(&self, r: &HerbloreRecipe) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Herblore");
        append_condition_group(&mut reqs, &r.requirements);
        append_condition_group(&mut reqs, &r.display_requirements);
        let group = r
            .potion_group
            .as_deref()
            .and_then(|gid| self.herblore_potion_groups.get(gid));
        if let Some(g) = group {
            append_condition_group(&mut reqs, &g.requirements);
            append_condition_group(&mut reqs, &g.display_requirements);
        }
        let cat_id = r
            .category
            .as_deref()
            .or_else(|| group.and_then(|g| g.category.as_deref()));
        if let Some(cat_id) = cat_id
            && let Some(cat) = self.recipe_categories.get(cat_id)
        {
            append_condition_group(&mut reqs, &cat.requirements);
            append_condition_group(&mut reqs, &cat.display_requirements);
        }
        if let Some(sub_id) = &r.subcategory
            && let Some(sub) = self.recipe_subcategories.get(sub_id)
        {
            append_condition_group(&mut reqs, &sub.requirements);
            append_condition_group(&mut reqs, &sub.display_requirements);
        }
        reqs
    }

    pub fn effective_firemaking_recipe_requirements(
        &self,
        r: &FiremakingRecipe,
    ) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Firemaking");
        append_condition_group(&mut reqs, &r.requirements);
        append_condition_group(&mut reqs, &r.display_requirements);
        if let Some(cat_id) = &r.category
            && let Some(cat) = self.recipe_categories.get(cat_id)
        {
            append_condition_group(&mut reqs, &cat.requirements);
            append_condition_group(&mut reqs, &cat.display_requirements);
        }
        if let Some(sub_id) = &r.subcategory
            && let Some(sub) = self.recipe_subcategories.get(sub_id)
        {
            append_condition_group(&mut reqs, &sub.requirements);
            append_condition_group(&mut reqs, &sub.display_requirements);
        }
        reqs
    }

    pub fn effective_hunting_animal_requirements(&self, a: &HuntingAnimal) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Hunting");
        append_condition_group(&mut reqs, &a.requirements);
        append_condition_group(&mut reqs, &a.display_requirements);
        if let Some(loc) = self.hunting_locations.get(&a.location) {
            append_condition_group(&mut reqs, &loc.requirements);
            append_condition_group(&mut reqs, &loc.display_requirements);
        }
        reqs
    }

    pub fn effective_agility_course_requirements(&self, c: &AgilityCourse) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Agility");
        append_condition_group(&mut reqs, &c.requirements);
        append_condition_group(&mut reqs, &c.display_requirements);
        if let Some(loc) = self.agility_locations.get(&c.location) {
            append_condition_group(&mut reqs, &loc.requirements);
            append_condition_group(&mut reqs, &loc.display_requirements);
        }
        reqs
    }

    pub fn effective_thieving_recipe_requirements(&self, r: &ThievingRecipe) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Thieving");
        append_condition_group(&mut reqs, &r.requirements);
        append_condition_group(&mut reqs, &r.access_requirements);
        append_condition_group(&mut reqs, &r.display_requirements);
        if let Some(loc) = self.thieving_locations.get(&r.category) {
            append_condition_group(&mut reqs, &loc.requirements);
            append_condition_group(&mut reqs, &loc.display_requirements);
        }
        reqs
    }

    pub fn effective_astrology_constellation_requirements(
        &self,
        c: &AstrologyConstellation,
    ) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Astrology");
        append_condition_group(&mut reqs, &c.requirements);
        append_condition_group(&mut reqs, &c.secondary_requirements);
        append_condition_group(&mut reqs, &c.display_requirements);
        if let Some(cat_id) = &c.category
            && let Some(cat) = self.recipe_categories.get(cat_id)
        {
            append_condition_group(&mut reqs, &cat.requirements);
            append_condition_group(&mut reqs, &cat.display_requirements);
        }
        reqs
    }

    pub fn effective_farming_recipe_requirements(&self, r: &FarmingRecipe) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Farming");
        append_condition_group(&mut reqs, &r.requirements);
        append_condition_group(&mut reqs, &r.display_requirements);
        if let Some(cat) = self.farming_categories.get(&r.category) {
            append_condition_group(&mut reqs, &cat.requirements);
            append_condition_group(&mut reqs, &cat.display_requirements);
        }
        reqs
    }

    pub fn effective_farming_plot_requirements(&self, p: &FarmingPlot) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Farming");
        if let Some(cat) = self.farming_categories.get(&p.category) {
            append_condition_group(&mut reqs, &cat.requirements);
            append_condition_group(&mut reqs, &cat.display_requirements);
        }
        append_condition_group(&mut reqs, &p.requirements);
        append_condition_group(&mut reqs, &p.display_requirements);
        reqs
    }

    pub fn effective_grain_mill_recipe_requirements(
        &self,
        r: &GrainMillRecipe,
    ) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Farming");
        append_condition_group(&mut reqs, &r.requirements);
        append_condition_group(&mut reqs, &r.display_requirements);
        if let Some(cat_id) = &r.category
            && let Some(cat) = self.farming_mill_categories.get(cat_id)
        {
            append_condition_group(&mut reqs, &cat.requirements);
            append_condition_group(&mut reqs, &cat.display_requirements);
        }
        reqs
    }

    pub fn effective_ranching_land_requirements(&self, l: &RanchingLand) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Ranching");
        append_condition_group(&mut reqs, &l.requirements);
        append_condition_group(&mut reqs, &l.display_requirements);
        reqs
    }

    pub fn effective_ranching_enclosure_requirements(
        &self,
        e: &RanchingEnclosure,
    ) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Ranching");
        append_condition_group(&mut reqs, &e.requirements);
        append_condition_group(&mut reqs, &e.display_requirements);
        if let Some(cat_id) = &e.category
            && let Some(cat) = self.ranching_categories.get(cat_id)
        {
            append_condition_group(&mut reqs, &cat.requirements);
            append_condition_group(&mut reqs, &cat.display_requirements);
        }
        reqs
    }

    pub fn effective_ranching_enclosure_upgrade_requirements(
        &self,
        u: &RanchingEnclosureUpgrade,
    ) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Ranching");
        append_condition_group(&mut reqs, &u.requirements);
        append_condition_group(&mut reqs, &u.display_requirements);
        reqs
    }

    pub fn effective_ranching_animal_requirements(&self, a: &RanchingAnimal) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Ranching");
        append_condition_group(&mut reqs, &a.requirements);
        append_condition_group(&mut reqs, &a.display_requirements);
        if let Some(cat_id) = &a.category
            && let Some(cat) = self.ranching_categories.get(cat_id)
        {
            append_condition_group(&mut reqs, &cat.requirements);
            append_condition_group(&mut reqs, &cat.display_requirements);
        }
        reqs
    }

    /// Returns `(enclosure_display_name, effective_requirements)` groups for each live base
    /// (Tier-I) `RanchingEnclosure` housing `animal_id`. Base enclosures are those not targeted
    /// by any live enclosure's `upgrades_to` chain.
    pub fn ranching_animal_base_enclosure_requirement_groups(
        &self,
        animal_id: &str,
    ) -> Vec<(String, Vec<Requirement>)> {
        let upgraded_targets: std::collections::HashSet<&str> = self
            .ranching_enclosures
            .values()
            .filter_map(|e| e.upgrades_to.as_deref())
            .collect();
        let mut groups = Vec::new();
        for enc in self.ranching_enclosures.values() {
            if upgraded_targets.contains(enc.id.as_str()) {
                continue;
            }
            if !enc.animals.iter().any(|a| a == animal_id) {
                continue;
            }
            let mut reqs = Vec::new();
            append_condition_group(&mut reqs, &enc.requirements);
            append_condition_group(&mut reqs, &enc.display_requirements);
            if let Some(cat_id) = &enc.category
                && let Some(cat) = self.ranching_categories.get(cat_id)
            {
                append_condition_group(&mut reqs, &cat.requirements);
                append_condition_group(&mut reqs, &cat.display_requirements);
            }
            groups.push((enc.display_name.clone(), reqs));
        }
        groups
    }

    pub fn effective_shop_purchase_requirements(&self, sp: &ShopPurchase) -> Vec<Requirement> {
        let mut reqs = Vec::new();
        append_condition_group(&mut reqs, &sp.requirements);
        append_condition_group(&mut reqs, &sp.display_requirements);
        if let Some(sub) = self.shop_subcategories.get(&sp.subcategory)
            && let Some(cat) = self.shop_categories.get(&sub.category)
        {
            append_condition_group(&mut reqs, &cat.requirements);
            append_condition_group(&mut reqs, &cat.display_requirements);
        }
        reqs
    }

    pub fn effective_combat_area_requirements(&self, a: &CombatArea) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Attack");
        append_condition_group(&mut reqs, &a.unlock_requirements);
        append_condition_group(&mut reqs, &a.display_requirements);
        reqs
    }

    pub fn effective_dungeon_requirements(&self, d: &Dungeon) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Attack");
        append_condition_group(&mut reqs, &d.unlock_requirements);
        append_condition_group(&mut reqs, &d.display_requirements);
        reqs
    }

    pub fn effective_slayer_master_requirements(&self, master: &SlayerMaster) -> Vec<Requirement> {
        let mut reqs = self.skill_requirements("MelvorBase:Slayer");
        append_condition_group(&mut reqs, &master.unlock_requirements);
        reqs
    }

    pub fn effective_enemy_requirements(&self, e: &Enemy) -> Vec<Requirement> {
        // The eight combat navigation entries share the same gate.
        let mut reqs = self.skill_requirements("MelvorBase:Attack");
        append_condition_group(&mut reqs, &e.requirements);
        append_condition_group(&mut reqs, &e.display_requirements);
        reqs
    }

    pub fn effective_item_upgrade_requirements(&self, u: &ItemUpgrade) -> Vec<Requirement> {
        let mut reqs = Vec::new();
        append_condition_group(&mut reqs, &u.requirements);
        append_condition_group(&mut reqs, &u.display_requirements);
        reqs
    }

    pub fn effective_magic_spell_requirements(&self, s: &MagicSpell) -> Vec<Requirement> {
        let mut reqs = Vec::new();
        append_condition_group(&mut reqs, &s.unlock_requirements);
        if let Some(book) = self.spell_books.get(&s.book) {
            append_condition_group(&mut reqs, &book.requirements);
        }
        reqs
    }

    pub fn selectable_shop_purchases(
        &self,
        profile: &PlayerProfile,
        preview_locked: bool,
    ) -> Vec<SelectableEntry> {
        let lookup = self.acquisition_index.lookup();
        self.shop_purchases
            .values()
            .filter_map(|sp| {
                let reqs = self.effective_shop_purchase_requirements(sp);
                let status = evaluate_requirements_with_lookup(&reqs, profile, lookup);
                (preview_locked || status.is_unlocked()).then(|| SelectableEntry {
                    id: sp.id.clone(),
                    display_name: sp.display_name.clone(),
                    status,
                })
            })
            .collect()
    }

    pub fn selectable_combat_areas(
        &self,
        profile: &PlayerProfile,
        preview_locked: bool,
    ) -> Vec<SelectableEntry> {
        let lookup = self.acquisition_index.lookup();
        self.combat_areas
            .values()
            .filter_map(|a| {
                let reqs = self.effective_combat_area_requirements(a);
                let status = evaluate_requirements_with_lookup(&reqs, profile, lookup);
                (preview_locked || status.is_unlocked()).then(|| SelectableEntry {
                    id: a.id.clone(),
                    display_name: a.display_name.clone(),
                    status,
                })
            })
            .collect()
    }

    pub fn selectable_dungeons(
        &self,
        profile: &PlayerProfile,
        preview_locked: bool,
    ) -> Vec<SelectableEntry> {
        let lookup = self.acquisition_index.lookup();
        self.dungeons
            .values()
            .filter_map(|d| {
                let reqs = self.effective_dungeon_requirements(d);
                let status = evaluate_requirements_with_lookup(&reqs, profile, lookup);
                (preview_locked || status.is_unlocked()).then(|| SelectableEntry {
                    id: d.id.clone(),
                    display_name: d.display_name.clone(),
                    status,
                })
            })
            .collect()
    }

    pub fn selectable_toolbelt_slots(
        &self,
        profile: &PlayerProfile,
        preview_locked: bool,
    ) -> Vec<SelectableEntry> {
        let lookup = self.acquisition_index.lookup();
        self.toolbelt_slots
            .values()
            .filter_map(|s| {
                let status =
                    evaluate_requirements_with_lookup(&s.unlock_requirements, profile, lookup);
                (preview_locked || status.is_unlocked()).then(|| SelectableEntry {
                    id: s.id.clone(),
                    display_name: s.display_name.clone(),
                    status,
                })
            })
            .collect()
    }

    pub fn selectable_equipment_slots(
        &self,
        profile: &PlayerProfile,
        preview_locked: bool,
    ) -> Vec<SelectableEntry> {
        let lookup = self.acquisition_index.lookup();
        self.equipment_slots
            .values()
            .filter_map(|s| {
                let status =
                    evaluate_requirements_with_lookup(&s.unlock_requirements, profile, lookup);
                (preview_locked || status.is_unlocked()).then(|| SelectableEntry {
                    id: s.id.clone(),
                    display_name: s.display_name.clone(),
                    status,
                })
            })
            .collect()
    }

    pub fn selectable_prayer_slots(
        &self,
        profile: &PlayerProfile,
        preview_locked: bool,
    ) -> Vec<SelectableEntry> {
        let lookup = self.acquisition_index.lookup();
        self.prayer_slots
            .values()
            .filter_map(|s| {
                let status =
                    evaluate_requirements_with_lookup(&s.unlock_requirements, profile, lookup);
                (preview_locked || status.is_unlocked()).then(|| SelectableEntry {
                    id: s.id.clone(),
                    display_name: s.id.clone(),
                    status,
                })
            })
            .collect()
    }
}

/// Loads, normalizes, Tier-1-filters, and indexes a [`GameCatalog`] from an [`ExtractedBundle`].
pub fn load_catalog(bundle: &ExtractedBundle) -> Result<GameCatalog, DataError> {
    let melvor_base_json = fs::read_to_string(&bundle.melvor_base_json)?;
    let en_gb_po = fs::read_to_string(&bundle.en_gb_po)?;
    load_catalog_from_str(&melvor_base_json, &en_gb_po, bundle.icon_manifest.clone())
}

/// Loads a [`GameCatalog`] directly from in-memory `MelvorBase.json` and `en_GB.po` strings.
pub fn load_catalog_from_str(
    melvor_base_json: &str,
    en_gb_po: &str,
    icon_manifest: HashMap<String, PathBuf>,
) -> Result<GameCatalog, DataError> {
    let raw: RawMelvorPackage = serde_json::from_str(melvor_base_json)?;
    if raw.namespace.is_empty() {
        return Err(DataError::InvalidPackage(
            "missing top-level Namespace in MelvorBase.json".to_string(),
        ));
    }

    let localization = parse_po(en_gb_po);
    let mut warnings: Vec<SchemaWarning> = Vec::new();
    let ns = raw.namespace.clone();

    record_extra_fields(&raw.extra, "Package", &mut warnings);
    let mut extra_obj_keys: Vec<&String> = raw.objects.extra.keys().collect();
    extra_obj_keys.sort();
    for key in extra_obj_keys {
        if !is_known_object_collection(key) {
            warnings.push(SchemaWarning {
                kind: SchemaWarningKind::UnknownObjectCollection,
                path: format!("Objects.{key}"),
                key: key.clone(),
                detail: format!("Unmodeled future object collection `{key}` in Objects"),
            });
        }
    }

    let mut catalog = GameCatalog {
        namespace: ns.clone(),
        localization,
        icon_manifest,
        ..GameCatalog::default()
    };

    // Global & Component Modifier Descriptions
    for (idx, desc) in raw.global_modifier_descriptions.iter().enumerate() {
        let p = format!("GlobalModifierDescriptions[{idx}]");
        record_extra_fields(&desc.extra, &p, &mut warnings);
        if !is_known_global_stat_group(&desc.stat_group) {
            warnings.push(SchemaWarning {
                kind: SchemaWarningKind::UnknownModifier,
                path: p,
                key: desc.stat_group.clone(),
                detail: format!("Unmodeled global modifier stat group `{}`", desc.stat_group),
            });
        }
        catalog
            .global_modifier_descriptions
            .push(GlobalModifierDescription {
                stat_group: desc.stat_group.clone(),
                template_string: resolve_po(&catalog.localization, &desc.template_string),
                kind: desc.kind.clone(),
            });
    }

    for (idx, desc) in raw.component_modifier_descriptions.iter().enumerate() {
        let p = format!("ComponentModifierDescriptions[{idx}]");
        record_extra_fields(&desc.extra, &p, &mut warnings);
        record_extra_fields(&desc.key.extra, &format!("{p}.Key"), &mut warnings);
        record_extra_fields(
            &desc.key.stat.extra,
            &format!("{p}.Key.Stat"),
            &mut warnings,
        );
        if !is_known_component_stat(&desc.key.stat.stats_type, &desc.key.stat.name) {
            let full = format!("{}::{}", desc.key.stat.stats_type, desc.key.stat.name);
            warnings.push(SchemaWarning {
                kind: SchemaWarningKind::UnknownModifier,
                path: p,
                key: full.clone(),
                detail: format!("Unmodeled component modifier description `{full}`"),
            });
        }
        catalog
            .component_modifier_descriptions
            .push(ComponentModifierDescription {
                stat: StatKey {
                    stats_type: desc.key.stat.stats_type.clone(),
                    name: desc.key.stat.name.clone(),
                },
                local_context_object_combination: desc.key.local_context_object_combination.clone(),
                from_context_type: desc.key.from_context_type.clone(),
                from_context_object_combination: desc.key.from_context_object_combination.clone(),
                template_string: resolve_po(&catalog.localization, &desc.template_string),
            });
    }

    // Build reverse ownership maps from EntityConfig so normalized entities know their parent skill.
    let artisan_skill_map = build_entity_owner_map(
        &raw.entity_config,
        &[
            "MelvorBase:Smithing",
            "MelvorBase:Fletching",
            "MelvorBase:Crafting",
            "MelvorBase:Runecrafting",
            "MelvorBase:Beastcrafting",
        ],
        "Recipes",
    );
    let toolbelt_skill_map = build_all_entity_owner_map(&raw.entity_config, "ToolbeltSlots");
    let rare_event_skill_map = build_all_entity_owner_map(&raw.entity_config, "GlobalTimedEvents");
    let pet_skill_map = build_all_entity_owner_map(&raw.entity_config, "Pets");
    let mg_rank_skill_map = build_all_entity_owner_map(&raw.entity_config, "MasteryGuildRanks");
    let mg_bonus_skill_map = build_all_entity_owner_map(&raw.entity_config, "MasteryGuildBonuses");
    let mg_task_skill_map = build_all_entity_owner_map(&raw.entity_config, "MasteryGuildTasks");

    // Currencies
    for c in &raw.objects.currency {
        let id = qualify(&ns, &c.id);
        record_extra_fields(&c.extra, &format!("Currency.{id}"), &mut warnings);
        catalog.currencies.insert(
            id.clone(),
            Currency {
                id,
                display_name: resolve_dn(&catalog.localization, &c.display_name),
                display_name_short: c
                    .display_name_short
                    .as_deref()
                    .map(|s| resolve_po(&catalog.localization, s))
                    .unwrap_or_default(),
                icon: c.icon.clone().unwrap_or_default(),
                display_priority: c.display_priority,
            },
        );
    }

    // Skills (from LegacySkillNavigationOption which covers all 25 skills + SkillNavigationOption)
    for (nav_kind, nav) in raw
        .objects
        .legacy_skill_navigation_option
        .iter()
        .map(|n| ("LegacySkillNavigationOption", n))
        .chain(
            raw.objects
                .skill_navigation_option
                .iter()
                .map(|n| ("SkillNavigationOption", n)),
        )
    {
        let nav_id = qualify(&ns, &nav.id);
        let nav_path = format!("{nav_kind}.{nav_id}");
        record_extra_fields(&nav.extra, &nav_path, &mut warnings);
        let Some(raw_entity) = &nav.entity else {
            continue;
        };
        let entity = qualify(&ns, raw_entity);
        let mut reqs = parse_requirements(
            &nav.requirements,
            &format!("{nav_path}.Requirements"),
            &mut warnings,
        );
        let display_reqs = parse_requirements(
            &nav.display_requirements,
            &format!("{nav_path}.DisplayRequirements"),
            &mut warnings,
        );
        append_condition_group(&mut reqs, &display_reqs);
        if let Some(existing) = catalog.skills.get_mut(&entity) {
            if existing.requirements.is_empty() && !reqs.is_empty() {
                existing.requirements = reqs;
            }
            continue;
        }
        let is_combat = nav.category.as_deref() == Some("MelvorBase:Combat");
        catalog.skills.insert(
            entity.clone(),
            Skill {
                id: entity,
                display_name: resolve_dn(&catalog.localization, &nav.display_name),
                icon: nav.icon.clone().unwrap_or_default(),
                category: nav.category.clone(),
                is_combat,
                requirements: reqs,
            },
        );
    }
    // Ensure any skill referenced in EntityConfig with Recipes/Experience still exists in minimal fixtures.
    for entity_id in raw.entity_config.keys() {
        if !catalog.skills.contains_key(entity_id)
            && matches!(
                entity_id.as_str(),
                "MelvorBase:Woodcutting"
                    | "MelvorBase:Mining"
                    | "MelvorBase:Fishing"
                    | "MelvorBase:Cooking"
                    | "MelvorBase:Firemaking"
                    | "MelvorBase:Smithing"
                    | "MelvorBase:Fletching"
                    | "MelvorBase:Crafting"
                    | "MelvorBase:Runecrafting"
                    | "MelvorBase:Herblore"
                    | "MelvorBase:Beastcrafting"
                    | "MelvorBase:Hunting"
                    | "MelvorBase:Agility"
                    | "MelvorBase:Thieving"
                    | "MelvorBase:Astrology"
                    | "MelvorBase:Farming"
                    | "MelvorBase:Ranching"
                    | "MelvorBase:Attack"
                    | "MelvorBase:Strength"
                    | "MelvorBase:Defence"
                    | "MelvorBase:Hitpoints"
                    | "MelvorBase:Ranged"
                    | "MelvorBase:Magic"
                    | "MelvorBase:Prayer"
                    | "MelvorBase:Slayer"
            )
        {
            let local = entity_id
                .rsplit_once(':')
                .map_or(entity_id.as_str(), |(_, l)| l);
            let is_combat = matches!(
                entity_id.as_str(),
                "MelvorBase:Attack"
                    | "MelvorBase:Strength"
                    | "MelvorBase:Defence"
                    | "MelvorBase:Hitpoints"
                    | "MelvorBase:Ranged"
                    | "MelvorBase:Magic"
                    | "MelvorBase:Prayer"
                    | "MelvorBase:Slayer"
            );
            catalog.skills.insert(
                entity_id.clone(),
                Skill {
                    id: entity_id.clone(),
                    display_name: resolve_po(&catalog.localization, local),
                    icon: String::new(),
                    category: None,
                    is_combat,
                    requirements: Vec::new(),
                },
            );
        }
    }

    // Items & all 9 Capabilities
    for raw_item in &raw.objects.item {
        let id = qualify(&ns, &raw_item.id);
        let p = format!("Item.{id}");
        record_extra_fields(&raw_item.extra, &p, &mut warnings);

        let mut caps = ItemCapabilities::default();
        let mut cap_keys: Vec<&String> = raw_item.capabilities.keys().collect();
        cap_keys.sort();
        for cap_key in cap_keys {
            let cap_val = &raw_item.capabilities[cap_key];
            let cp = format!("{p}.Capabilities.{cap_key}");
            match cap_key.as_str() {
                "MelvorBase:Equipment" => {
                    match parse_json_value::<RawEquipmentCapability>(cap_val.clone()) {
                        Ok(eq) => {
                            record_extra_fields(&eq.extra, &cp, &mut warnings);
                            caps.equipment = Some(EquipmentCapability {
                                equipment_type: eq.equipment_type,
                                occupies_slots: eq.occupies_slots.unwrap_or_default(),
                                requirements: parse_requirements(
                                    &eq.requirements,
                                    &format!("{cp}.Requirements"),
                                    &mut warnings,
                                ),
                                stats: eq
                                    .stats
                                    .map(|s| {
                                        normalize_combat_stats(
                                            &s,
                                            &format!("{cp}.Stats"),
                                            &mut warnings,
                                        )
                                    })
                                    .unwrap_or_default(),
                                bonuses: eq.bonuses.map(|b| {
                                    normalize_modifier_bundle(
                                        &b,
                                        &format!("{cp}.Bonuses"),
                                        &mut warnings,
                                    )
                                }),
                                can_equip_quantity: eq.can_equip_quantity,
                                attacks: eq
                                    .attacks
                                    .unwrap_or_default()
                                    .iter()
                                    .map(|a| normalize_attack_chance(a, &cp, &mut warnings))
                                    .collect(),
                                ammo_type: eq.ammo_type,
                                consumes_on: eq
                                    .consumes_on
                                    .unwrap_or_default()
                                    .iter()
                                    .enumerate()
                                    .map(|(i, c)| {
                                        normalize_typed_data(
                                            c,
                                            &format!("{cp}.ConsumesOn[{i}]"),
                                            &mut warnings,
                                        )
                                    })
                                    .collect(),
                            });
                        }
                        Err(err) => {
                            warnings.push(SchemaWarning {
                                kind: SchemaWarningKind::UnknownCapability,
                                path: cp,
                                key: cap_key.clone(),
                                detail: format!(
                                    "Failed to parse Equipment capability cleanly: {err}"
                                ),
                            });
                            caps.unknown_capabilities
                                .insert(cap_key.clone(), cap_val.clone());
                        }
                    }
                }
                "MelvorBase:Toolbelt" => {
                    match parse_json_value::<RawToolbeltCapability>(cap_val.clone()) {
                        Ok(tb) => {
                            record_extra_fields(&tb.extra, &cp, &mut warnings);
                            caps.toolbelt = Some(ToolbeltCapability {
                                fits_in_slot: tb.fits_in_slot,
                                requirements: parse_requirements(
                                    &tb.requirements,
                                    &format!("{cp}.Requirements"),
                                    &mut warnings,
                                ),
                                bonuses: tb.bonuses.map(|b| {
                                    normalize_modifier_bundle(
                                        &b,
                                        &format!("{cp}.Bonuses"),
                                        &mut warnings,
                                    )
                                }),
                                can_equip_quantity: tb.can_equip_quantity,
                                consumes_on: tb
                                    .consumes_on
                                    .unwrap_or_default()
                                    .iter()
                                    .enumerate()
                                    .map(|(i, c)| {
                                        normalize_typed_data(
                                            c,
                                            &format!("{cp}.ConsumesOn[{i}]"),
                                            &mut warnings,
                                        )
                                    })
                                    .collect(),
                            });
                        }
                        Err(err) => {
                            warnings.push(SchemaWarning {
                                kind: SchemaWarningKind::UnknownCapability,
                                path: cp,
                                key: cap_key.clone(),
                                detail: format!(
                                    "Failed to parse Toolbelt capability cleanly: {err}"
                                ),
                            });
                            caps.unknown_capabilities
                                .insert(cap_key.clone(), cap_val.clone());
                        }
                    }
                }
                "MelvorBase:Weapon" => {
                    match parse_json_value::<RawWeaponCapability>(cap_val.clone()) {
                        Ok(w) => {
                            record_extra_fields(&w.extra, &cp, &mut warnings);
                            caps.weapon = Some(WeaponCapability {
                                weapon_type: w.weapon_type,
                                damage_type: w.damage_type,
                                elements: w.elements,
                                required_ammo_type: w.required_ammo_type,
                            });
                        }
                        Err(err) => {
                            warnings.push(SchemaWarning {
                                kind: SchemaWarningKind::UnknownCapability,
                                path: cp,
                                key: cap_key.clone(),
                                detail: format!("Failed to parse Weapon capability cleanly: {err}"),
                            });
                            caps.unknown_capabilities
                                .insert(cap_key.clone(), cap_val.clone());
                        }
                    }
                }
                "MelvorBase:Food" => match parse_json_value::<RawFoodCapability>(cap_val.clone()) {
                    Ok(f) => {
                        record_extra_fields(&f.extra, &cp, &mut warnings);
                        let (bonuses, bonuses_component) = match f.bonuses {
                            Some(fb) => {
                                record_extra_fields(
                                    &fb.extra,
                                    &format!("{cp}.Bonuses"),
                                    &mut warnings,
                                );
                                let comp = fb.component.map(|c| {
                                    record_extra_fields(
                                        &c.extra,
                                        &format!("{cp}.Bonuses.Component"),
                                        &mut warnings,
                                    );
                                    ComponentRef {
                                        entity: c.entity,
                                        component: c.component,
                                    }
                                });
                                let mods = normalize_modifier_bundle(
                                    &fb.modifiers,
                                    &format!("{cp}.Bonuses.Modifiers"),
                                    &mut warnings,
                                );
                                (Some(mods), comp)
                            }
                            None => (None, None),
                        };
                        caps.food = Some(FoodCapability {
                            base_healing: f.base_healing,
                            bonuses,
                            bonuses_component,
                        });
                    }
                    Err(err) => {
                        warnings.push(SchemaWarning {
                            kind: SchemaWarningKind::UnknownCapability,
                            path: cp,
                            key: cap_key.clone(),
                            detail: format!("Failed to parse Food capability cleanly: {err}"),
                        });
                        caps.unknown_capabilities
                            .insert(cap_key.clone(), cap_val.clone());
                    }
                },
                "MelvorBase:Openable" => {
                    match parse_json_value::<RawOpenableCapability>(cap_val.clone()) {
                        Ok(op) => {
                            record_extra_fields(&op.extra, &cp, &mut warnings);
                            caps.openable = Some(OpenableCapability {
                                always_drops: op
                                    .always_drops
                                    .iter()
                                    .map(|i| normalize_item_qty(i, &cp, &mut warnings))
                                    .collect(),
                                drop_table: op
                                    .drop_table
                                    .iter()
                                    .map(|d| normalize_weighted_drop(d, &cp, &mut warnings))
                                    .collect(),
                                requirements: parse_requirements(
                                    &op.requirements,
                                    &format!("{cp}.Requirements"),
                                    &mut warnings,
                                ),
                            });
                        }
                        Err(err) => {
                            warnings.push(SchemaWarning {
                                kind: SchemaWarningKind::UnknownCapability,
                                path: cp,
                                key: cap_key.clone(),
                                detail: format!(
                                    "Failed to parse Openable capability cleanly: {err}"
                                ),
                            });
                            caps.unknown_capabilities
                                .insert(cap_key.clone(), cap_val.clone());
                        }
                    }
                }
                "MelvorBase:HuntingTrap" => {
                    match parse_json_value::<RawHuntingTrapCapability>(cap_val.clone()) {
                        Ok(ht) => {
                            record_extra_fields(&ht.extra, &cp, &mut warnings);
                            caps.hunting_trap = Some(HuntingTrapCapability {
                                trap_type: ht.trap_type,
                                trap_bonuses: normalize_component_modifiers(
                                    &ht.trap_bonuses,
                                    &format!("{cp}.TrapBonuses"),
                                    &mut warnings,
                                ),
                                fail_bonuses: normalize_component_modifiers(
                                    &ht.fail_bonuses,
                                    &format!("{cp}.FailBonuses"),
                                    &mut warnings,
                                ),
                            });
                        }
                        Err(err) => {
                            warnings.push(SchemaWarning {
                                kind: SchemaWarningKind::UnknownCapability,
                                path: cp,
                                key: cap_key.clone(),
                                detail: format!(
                                    "Failed to parse HuntingTrap capability cleanly: {err}"
                                ),
                            });
                            caps.unknown_capabilities
                                .insert(cap_key.clone(), cap_val.clone());
                        }
                    }
                }
                "MelvorBase:Bury" => match parse_json_value::<RawBuryCapability>(cap_val.clone()) {
                    Ok(b) => {
                        record_extra_fields(&b.extra, &cp, &mut warnings);
                        caps.bury = Some(BuryCapability {
                            currency_gain: normalize_currency_qty(
                                &b.currency_gain,
                                &cp,
                                &mut warnings,
                            ),
                        });
                    }
                    Err(err) => {
                        warnings.push(SchemaWarning {
                            kind: SchemaWarningKind::UnknownCapability,
                            path: cp,
                            key: cap_key.clone(),
                            detail: format!("Failed to parse Bury capability cleanly: {err}"),
                        });
                        caps.unknown_capabilities
                            .insert(cap_key.clone(), cap_val.clone());
                    }
                },
                "MelvorBase:Compost" => {
                    match parse_json_value::<RawCompostCapability>(cap_val.clone()) {
                        Ok(c) => {
                            record_extra_fields(&c.extra, &cp, &mut warnings);
                            caps.compost = Some(CompostCapability {
                                compost_modifier_template: normalize_component_modifiers(
                                    &c.compost_modifier_template,
                                    &format!("{cp}.CompostModifierTemplate"),
                                    &mut warnings,
                                ),
                            });
                        }
                        Err(err) => {
                            warnings.push(SchemaWarning {
                                kind: SchemaWarningKind::UnknownCapability,
                                path: cp,
                                key: cap_key.clone(),
                                detail: format!(
                                    "Failed to parse Compost capability cleanly: {err}"
                                ),
                            });
                            caps.unknown_capabilities
                                .insert(cap_key.clone(), cap_val.clone());
                        }
                    }
                }
                "MelvorBase:FishingBait" => {
                    match parse_json_value::<RawFishingBaitCapability>(cap_val.clone()) {
                        Ok(fb) => {
                            record_extra_fields(&fb.extra, &cp, &mut warnings);
                            caps.fishing_bait = Some(FishingBaitCapability {
                                bonuses: fb.bonuses.map(|b| {
                                    normalize_modifier_bundle(
                                        &b,
                                        &format!("{cp}.Bonuses"),
                                        &mut warnings,
                                    )
                                }),
                            });
                        }
                        Err(err) => {
                            warnings.push(SchemaWarning {
                                kind: SchemaWarningKind::UnknownCapability,
                                path: cp,
                                key: cap_key.clone(),
                                detail: format!(
                                    "Failed to parse FishingBait capability cleanly: {err}"
                                ),
                            });
                            caps.unknown_capabilities
                                .insert(cap_key.clone(), cap_val.clone());
                        }
                    }
                }
                other => {
                    warnings.push(SchemaWarning {
                        kind: SchemaWarningKind::UnknownCapability,
                        path: cp,
                        key: other.to_string(),
                        detail: format!("Unmodeled future Item capability `{other}`"),
                    });
                    caps.unknown_capabilities
                        .insert(cap_key.clone(), cap_val.clone());
                }
            }
        }

        let sells_for = raw_item
            .sells_for
            .as_ref()
            .map(|c| normalize_currency_qty(c, &format!("{p}.SellsFor"), &mut warnings))
            .unwrap_or(CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".to_string(),
                quantity: 0,
            });

        if caps.hunting_trap.is_some() {
            catalog.hunting_trap_order.push(id.clone());
        }
        catalog.items.insert(
            id.clone(),
            Item {
                id,
                display_name: resolve_dn(&catalog.localization, &raw_item.display_name),
                display_name_plural: raw_item
                    .display_name
                    .plural()
                    .map(|pl| resolve_po(&catalog.localization, pl)),
                description: raw_item
                    .description
                    .as_deref()
                    .map(|d| resolve_po(&catalog.localization, d)),
                icon: raw_item.icon.clone().unwrap_or_default(),
                sells_for,
                capabilities: caps,
                bank_tags: raw_item
                    .bank_tags
                    .iter()
                    .map(|bt| {
                        record_extra_fields(&bt.extra, &format!("{p}.BankTags"), &mut warnings);
                        ItemBankTag {
                            bank_tag: bt.bank_tag.clone(),
                            is_product: bt.is_product,
                            is_ingredient: bt.is_ingredient,
                        }
                    })
                    .collect(),
                ignore_completion: raw_item.ignore_completion,
            },
        );
    }

    // Equipment Slots, Set Bonuses, Toolbelt Slots, Loadout Slots, Item Upgrades
    for s in &raw.objects.equipment_slot {
        let id = qualify(&ns, &s.id);
        let p = format!("EquipmentSlot.{id}");
        record_extra_fields(&s.extra, &p, &mut warnings);
        catalog.equipment_slots.insert(
            id.clone(),
            EquipmentSlot {
                id,
                display_name: resolve_dn(&catalog.localization, &s.display_name),
                fits_type: s.fits_type.clone(),
                unlock_requirements: parse_requirements(
                    &s.unlock_requirements,
                    &format!("{p}.UnlockRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for sb in &raw.objects.equipment_set_bonus {
        let id = qualify(&ns, &sb.id);
        let p = format!("EquipmentSetBonus.{id}");
        record_extra_fields(&sb.extra, &p, &mut warnings);
        let tiers = sb
            .bonuses
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let tp = format!("{p}.Bonuses[{i}]");
                record_extra_fields(&t.extra, &tp, &mut warnings);
                EquipmentSetBonusTier {
                    item_count: t.item_count,
                    modifiers: normalize_modifier_bundle(
                        &t.modifiers,
                        &format!("{tp}.Modifiers"),
                        &mut warnings,
                    ),
                }
            })
            .collect();
        let applies_to = sb
            .applies_to
            .iter()
            .enumerate()
            .map(|(i, c)| {
                record_extra_fields(&c.extra, &format!("{p}.AppliesTo[{i}]"), &mut warnings);
                ComponentRef {
                    entity: c.entity.clone(),
                    component: c.component.clone(),
                }
            })
            .collect();
        catalog.equipment_set_bonuses.insert(
            id.clone(),
            EquipmentSetBonus {
                id,
                display_name: resolve_dn(&catalog.localization, &sb.display_name),
                items: sb.items.clone(),
                bonuses: tiers,
                applies_to,
            },
        );
    }
    for st in &raw.objects.toolbelt_slot_type {
        let id = qualify(&ns, &st.id);
        let p = format!("ToolbeltSlotType.{id}");
        record_extra_fields(&st.extra, &p, &mut warnings);
        catalog.toolbelt_slot_types.insert(
            id.clone(),
            ToolbeltSlotType {
                id,
                display_name: st
                    .display_name
                    .as_ref()
                    .map(|dn| resolve_dn(&catalog.localization, dn)),
                icon: st.icon.clone(),
                category: st.category.clone(),
            },
        );
    }
    for s in &raw.objects.toolbelt_slot {
        let id = qualify(&ns, &s.id);
        let p = format!("ToolbeltSlot.{id}");
        record_extra_fields(&s.extra, &p, &mut warnings);
        catalog.toolbelt_slots.insert(
            id.clone(),
            ToolbeltSlot {
                skill_id: toolbelt_skill_map.get(&id).cloned(),
                id,
                display_name: resolve_dn(&catalog.localization, &s.display_name),
                fits_type: s.fits_type.clone(),
                unlock_requirements: parse_requirements(
                    &s.unlock_requirements,
                    &format!("{p}.UnlockRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for s in &raw.objects.loadout_slot {
        let id = qualify(&ns, &s.id);
        let p = format!("LoadoutSlot.{id}");
        record_extra_fields(&s.extra, &p, &mut warnings);
        catalog.loadout_slots.insert(
            id.clone(),
            LoadoutSlot {
                id,
                display_name: resolve_dn(&catalog.localization, &s.display_name),
                unlock_requirements: parse_requirements(
                    &s.unlock_requirements,
                    &format!("{p}.UnlockRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for u in &raw.objects.item_upgrade {
        let id = qualify(&ns, &u.id);
        let p = format!("ItemUpgrade.{id}");
        record_extra_fields(&u.extra, &p, &mut warnings);
        catalog.item_upgrades.insert(
            id.clone(),
            ItemUpgrade {
                id,
                upgraded_item: u.upgraded_item.clone(),
                costs: normalize_costs(&u.costs, &format!("{p}.Costs"), &mut warnings),
                quantity_per_upgrade: u.quantity_per_upgrade,
                root_items: u.root_items.clone(),
                requirements: parse_requirements(
                    &u.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &u.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }

    // Recipe Categories & Subcategories
    for c in &raw.objects.recipe_category {
        let id = qualify(&ns, &c.id);
        let p = format!("RecipeCategory.{id}");
        record_extra_fields(&c.extra, &p, &mut warnings);
        catalog.recipe_categories.insert(
            id.clone(),
            RecipeCategory {
                id,
                display_name: resolve_dn(&catalog.localization, &c.display_name),
                icon: c.icon.clone().unwrap_or_default(),
                requirements: parse_requirements(
                    &c.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &c.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for c in &raw.objects.recipe_subcategory {
        let id = qualify(&ns, &c.id);
        let p = format!("RecipeSubcategory.{id}");
        record_extra_fields(&c.extra, &p, &mut warnings);
        catalog.recipe_subcategories.insert(
            id.clone(),
            RecipeSubcategory {
                id,
                display_name: resolve_dn(&catalog.localization, &c.display_name),
                icon: c.icon.clone().unwrap_or_default(),
                requirements: parse_requirements(
                    &c.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &c.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for c in &raw.objects.woodcutting_recipe_category {
        let id = qualify(&ns, &c.id);
        let p = format!("WoodcuttingRecipeCategory.{id}");
        record_extra_fields(&c.extra, &p, &mut warnings);
        catalog.woodcutting_recipe_categories.insert(
            id.clone(),
            RecipeCategory {
                id,
                display_name: resolve_dn(&catalog.localization, &c.display_name),
                icon: c.icon.clone().unwrap_or_default(),
                requirements: parse_requirements(
                    &c.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &c.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for c in &raw.objects.mining_recipe_category {
        let id = qualify(&ns, &c.id);
        let p = format!("MiningRecipeCategory.{id}");
        record_extra_fields(&c.extra, &p, &mut warnings);
        catalog.mining_recipe_categories.insert(
            id.clone(),
            RecipeCategory {
                id,
                display_name: resolve_dn(&catalog.localization, &c.display_name),
                icon: c.icon.clone().unwrap_or_default(),
                requirements: parse_requirements(
                    &c.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &c.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for c in &raw.objects.farming_mill_category {
        let id = qualify(&ns, &c.id);
        let p = format!("FarmingMillCategory.{id}");
        record_extra_fields(&c.extra, &p, &mut warnings);
        catalog.farming_mill_categories.insert(
            id.clone(),
            RecipeCategory {
                id,
                display_name: resolve_dn(&catalog.localization, &c.display_name),
                icon: c.icon.clone().unwrap_or_default(),
                requirements: parse_requirements(
                    &c.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &c.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for c in &raw.objects.ranching_category {
        let id = qualify(&ns, &c.id);
        let p = format!("RanchingCategory.{id}");
        record_extra_fields(&c.extra, &p, &mut warnings);
        catalog.ranching_categories.insert(
            id.clone(),
            RecipeCategory {
                id,
                display_name: resolve_dn(&catalog.localization, &c.display_name),
                icon: c.icon.clone().unwrap_or_default(),
                requirements: parse_requirements(
                    &c.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &c.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }

    // Gathering & Artisan Recipes
    for r in &raw.objects.woodcutting_recipe {
        let id = qualify(&ns, &r.id);
        let p = format!("WoodcuttingRecipe.{id}");
        record_extra_fields(&r.extra, &p, &mut warnings);
        catalog.woodcutting_recipes.insert(
            id.clone(),
            WoodcuttingRecipe {
                id,
                display_name: resolve_dn(&catalog.localization, &r.display_name),
                icon: r.media.clone().unwrap_or_default(),
                category: r.category.clone(),
                subcategory: r.subcategory.clone(),
                base_experience: r.base_experience,
                base_interval: r.base_interval,
                product: normalize_item_qty(&r.product, &format!("{p}.Product"), &mut warnings),
                base_max_health: r.base_max_health,
                random_products_per_hit: r
                    .random_products_per_hit
                    .iter()
                    .map(|x| normalize_chance_item(x, &p, &mut warnings))
                    .collect(),
                random_products_per_cut: r
                    .random_products_per_cut
                    .iter()
                    .map(|x| normalize_chance_item(x, &p, &mut warnings))
                    .collect(),
                requirements: parse_requirements(
                    &r.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &r.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    catalog.mining_stone_items =
        extract_entity_config_ids(&raw.entity_config, "MelvorBase:Mining", "StoneItems");
    catalog.mining_essence_items =
        extract_entity_config_ids(&raw.entity_config, "MelvorBase:Mining", "EssenceItems");
    for r in &raw.objects.mining_recipe {
        let id = qualify(&ns, &r.id);
        let p = format!("MiningRecipe.{id}");
        record_extra_fields(&r.extra, &p, &mut warnings);
        catalog.mining_recipes.insert(
            id.clone(),
            MiningRecipe {
                id,
                display_name: resolve_dn(&catalog.localization, &r.display_name),
                icon: r.media.clone().unwrap_or_default(),
                category: r.category.clone(),
                subcategory: r.subcategory.clone(),
                base_experience: r.base_experience,
                base_interval: r.base_interval,
                base_product_chance: r.base_product_chance,
                product: normalize_item_qty(&r.product, &format!("{p}.Product"), &mut warnings),
                random_products_per_hit: r
                    .random_products_per_hit
                    .iter()
                    .map(|x| normalize_chance_item(x, &p, &mut warnings))
                    .collect(),
                bar_item: r.bar_item.clone(),
                stone_item: r.stone_item.clone(),
                essence_item: r.essence_item.clone(),
                requirements: parse_requirements(
                    &r.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &r.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for l in &raw.objects.fishing_location {
        let id = qualify(&ns, &l.id);
        let p = format!("FishingLocation.{id}");
        record_extra_fields(&l.extra, &p, &mut warnings);
        catalog.fishing_locations.insert(
            id.clone(),
            FishingLocation {
                id,
                display_name: resolve_dn(&catalog.localization, &l.display_name),
                icon: l.icon.clone().unwrap_or_default(),
                requirements: parse_requirements(
                    &l.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &l.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
                priority_requirements: parse_requirements(
                    &l.priority_requirements,
                    &format!("{p}.PriorityRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for r in &raw.objects.fishing_recipe {
        let id = qualify(&ns, &r.id);
        let p = format!("FishingRecipe.{id}");
        record_extra_fields(&r.extra, &p, &mut warnings);
        catalog.fishing_recipes.insert(
            id.clone(),
            FishingRecipe {
                id,
                display_name: resolve_dn(&catalog.localization, &r.display_name),
                icon: r.icon.clone().unwrap_or_default(),
                location: r.location.clone(),
                subcategory: r.subcategory.clone(),
                base_experience: r.base_experience,
                base_min_interval: r.base_min_interval,
                base_max_interval: r.base_max_interval,
                fish_chance: r.fish_chance,
                junk_item: r.junk_item.clone(),
                random_products: r
                    .random_products
                    .iter()
                    .map(|x| normalize_weighted_drop(x, &p, &mut warnings))
                    .collect(),
                special_products: r
                    .special_products
                    .iter()
                    .map(|x| normalize_chance_item(x, &p, &mut warnings))
                    .collect(),
                requirements: parse_requirements(
                    &r.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &r.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for r in &raw.objects.artisan_recipe {
        let id = qualify(&ns, &r.id);
        let p = format!("ArtisanRecipe.{id}");
        record_extra_fields(&r.extra, &p, &mut warnings);
        let skill_id = artisan_skill_map
            .get(&id)
            .cloned()
            .unwrap_or_else(|| "MelvorBase:Artisan".to_string());
        catalog.artisan_recipes.insert(
            id.clone(),
            ArtisanRecipe {
                id,
                skill_id,
                display_name: resolve_dn(&catalog.localization, &r.display_name),
                icon: r.icon.clone().unwrap_or_default(),
                category: r.category.clone(),
                subcategory: r.subcategory.clone(),
                base_experience: r.base_experience,
                base_interval: r.base_interval,
                steps: r.steps,
                ingredients: normalize_costs(
                    &r.ingredients,
                    &format!("{p}.Ingredients"),
                    &mut warnings,
                ),
                products: r
                    .products
                    .iter()
                    .map(|x| normalize_chance_item(x, &p, &mut warnings))
                    .collect(),
                requirements: parse_requirements(
                    &r.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &r.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
                goal_categories: r.goal_categories.clone(),
            },
        );
    }
    for r in &raw.objects.cooking_recipe {
        let id = qualify(&ns, &r.id);
        let p = format!("CookingRecipe.{id}");
        record_extra_fields(&r.extra, &p, &mut warnings);
        catalog.cooking_recipes.insert(
            id.clone(),
            CookingRecipe {
                id,
                display_name: resolve_dn(&catalog.localization, &r.display_name),
                icon: r.icon.clone().unwrap_or_default(),
                category: r.category.clone(),
                subcategory: r.subcategory.clone(),
                base_experience: r.base_experience,
                base_interval: r.base_interval,
                difficulty: r.difficulty,
                ingredients: normalize_costs(
                    &r.ingredients,
                    &format!("{p}.Ingredients"),
                    &mut warnings,
                ),
                products: r
                    .products
                    .iter()
                    .map(|x| normalize_chance_item(x, &p, &mut warnings))
                    .collect(),
                requirements: parse_requirements(
                    &r.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &r.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for r in &raw.objects.herblore_recipe {
        let id = qualify(&ns, &r.id);
        let p = format!("HerbloreRecipe.{id}");
        record_extra_fields(&r.extra, &p, &mut warnings);
        catalog.herblore_recipes.insert(
            id.clone(),
            HerbloreRecipe {
                id,
                display_name: resolve_dn(&catalog.localization, &r.display_name),
                icon: r.icon.clone().unwrap_or_default(),
                category: r.category.clone(),
                subcategory: r.subcategory.clone(),
                potion_group: r.potion_group.clone(),
                potency: r.potency.clone(),
                potion_class: r.potion_class.clone(),
                base_experience: r.base_experience,
                base_preparing_interval: r.base_preparing_interval,
                base_heating_interval: r.base_heating_interval,
                base_stirring_interval: r.base_stirring_interval,
                base_bottling_interval: r.base_bottling_interval,
                ingredients: normalize_costs(
                    &r.ingredients,
                    &format!("{p}.Ingredients"),
                    &mut warnings,
                ),
                products: r
                    .products
                    .iter()
                    .map(|x| normalize_chance_item(x, &p, &mut warnings))
                    .collect(),
                requirements: parse_requirements(
                    &r.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &r.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for g in &raw.objects.herblore_potion_group {
        let id = qualify(&ns, &g.id);
        let p = format!("HerblorePotionGroup.{id}");
        record_extra_fields(&g.extra, &p, &mut warnings);
        catalog.herblore_potion_groups.insert(
            id.clone(),
            HerblorePotionGroup {
                id,
                display_name: resolve_dn(&catalog.localization, &g.display_name),
                icon: g.icon.clone().unwrap_or_default(),
                category: g.category.clone(),
                requirements: parse_requirements(
                    &g.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &g.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for pot in &raw.objects.herblore_potion_potency {
        let id = qualify(&ns, &pot.id);
        record_extra_fields(
            &pot.extra,
            &format!("HerblorePotionPotency.{id}"),
            &mut warnings,
        );
        catalog.herblore_potion_potencies.insert(
            id.clone(),
            HerblorePotionPotency {
                id,
                display_name: resolve_dn(&catalog.localization, &pot.display_name),
                tier: pot.tier,
            },
        );
    }
    for r in &raw.objects.firemaking_recipe {
        let id = qualify(&ns, &r.id);
        let p = format!("FiremakingRecipe.{id}");
        record_extra_fields(&r.extra, &p, &mut warnings);
        catalog.firemaking_recipes.insert(
            id.clone(),
            FiremakingRecipe {
                id,
                display_name: resolve_dn(&catalog.localization, &r.display_name),
                icon: r.icon.clone().unwrap_or_default(),
                category: r.category.clone(),
                subcategory: r.subcategory.clone(),
                base_experience: r.base_experience,
                base_interval: r.base_interval,
                ingredients: normalize_costs(
                    &r.ingredients,
                    &format!("{p}.Ingredients"),
                    &mut warnings,
                ),
                products: r
                    .products
                    .iter()
                    .map(|x| normalize_chance_item(x, &p, &mut warnings))
                    .collect(),
                currency_reward: r
                    .currency_reward
                    .as_ref()
                    .map(|c| normalize_currency_qty(c, &p, &mut warnings)),
                requirements: parse_requirements(
                    &r.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &r.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for b in &raw.objects.firemaking_bonfire {
        let id = qualify(&ns, &b.id);
        let p = format!("FiremakingBonfire.{id}");
        record_extra_fields(&b.extra, &p, &mut warnings);
        catalog.firemaking_bonfires.insert(
            id.clone(),
            FiremakingBonfire {
                id,
                display_name: resolve_dn(&catalog.localization, &b.display_name),
                icon: b.icon.clone().unwrap_or_default(),
                max_duration: b.max_duration,
                bonuses: b
                    .bonuses
                    .as_ref()
                    .map(|m| normalize_modifier_bundle(m, &format!("{p}.Bonuses"), &mut warnings)),
                requirements: parse_requirements(
                    &b.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for e in &raw.objects.firemaking_event {
        let id = qualify(&ns, &e.id);
        let p = format!("FiremakingEvent.{id}");
        record_extra_fields(&e.extra, &p, &mut warnings);
        catalog.firemaking_events.insert(
            id.clone(),
            FiremakingEvent {
                id,
                display_name: resolve_dn(&catalog.localization, &e.display_name),
                icon: e.icon.clone().unwrap_or_default(),
                chance: e.chance,
                reward: e
                    .reward
                    .as_ref()
                    .map(|r| normalize_item_qty(r, &p, &mut warnings)),
                requirements: parse_requirements(
                    &e.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                category: e.category.clone(),
            },
        );
    }
    for rm in &raw.objects.sacrificial_anvil_reward_mode {
        let id = qualify(&ns, &rm.id);
        let p = format!("SacrificialAnvilRewardMode.{id}");
        record_extra_fields(&rm.extra, &p, &mut warnings);
        catalog.sacrificial_anvil_reward_modes.insert(
            id.clone(),
            SacrificialAnvilRewardMode {
                id,
                display_name: resolve_dn(&catalog.localization, &rm.display_name),
                unlock_requirements: parse_requirements(
                    &rm.unlock_requirements,
                    &format!("{p}.UnlockRequirements"),
                    &mut warnings,
                ),
                bonus_xp_weight: rm.bonus_xp_weight,
                bonus_xp_multiplier: rm.bonus_xp_multiplier,
                bonus_sale_value_weight: rm.bonus_sale_value_weight,
                bonus_sale_value_multiplier: rm.bonus_sale_value_multiplier,
                collectable_weight: rm.collectable_weight,
                collectables: rm
                    .collectables
                    .iter()
                    .map(|c| normalize_weighted_drop(c, &p, &mut warnings))
                    .collect(),
                allowed_categories: rm.allowed_categories.clone(),
                disallowed_categories: rm.disallowed_categories.clone(),
            },
        );
    }
    for rm in &raw.objects.astral_offerings_reward_mode {
        let id = qualify(&ns, &rm.id);
        let p = format!("AstralOfferingsRewardMode.{id}");
        record_extra_fields(&rm.extra, &p, &mut warnings);
        let rewards = rm
            .rewards
            .iter()
            .map(|r| {
                record_extra_fields(&r.extra, &format!("{p}.Rewards"), &mut warnings);
                AstralOfferingsReward {
                    item_id: r.item.clone(),
                    quantity: r.quantity,
                    min_level: r.min_level,
                    max_level: r.max_level,
                }
            })
            .collect();
        catalog.astral_offerings_reward_modes.insert(
            id.clone(),
            AstralOfferingsRewardMode {
                id,
                display_name: resolve_dn(&catalog.localization, &rm.display_name),
                unlock_requirements: parse_requirements(
                    &rm.unlock_requirements,
                    &format!("{p}.UnlockRequirements"),
                    &mut warnings,
                ),
                rewards,
                allowed_categories: rm.allowed_categories.clone(),
                disallowed_categories: rm.disallowed_categories.clone(),
            },
        );
    }

    // Hunting
    for l in &raw.objects.hunting_location {
        let id = qualify(&ns, &l.id);
        let p = format!("HuntingLocation.{id}");
        record_extra_fields(&l.extra, &p, &mut warnings);
        catalog.hunting_locations.insert(
            id.clone(),
            HuntingLocation {
                id,
                display_name: resolve_dn(&catalog.localization, &l.display_name),
                icon: l.icon.clone().unwrap_or_default(),
                base_survey_interval: l.base_survey_interval,
                base_surveying_experience: l.base_surveying_experience,
                base_insights_chance: l.base_insights_chance,
                requirements: parse_requirements(
                    &l.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &l.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for a in &raw.objects.hunting_animal {
        let id = qualify(&ns, &a.id);
        let p = format!("HuntingAnimal.{id}");
        record_extra_fields(&a.extra, &p, &mut warnings);
        let rare_species = a
            .rare_species
            .iter()
            .map(|s| {
                record_extra_fields(&s.extra, &format!("{p}.RareSpecies"), &mut warnings);
                WeightedSpeciesRef {
                    species_id: s.species.clone(),
                    weight: s.weight,
                }
            })
            .collect();
        catalog.hunting_animals.insert(
            id.clone(),
            HuntingAnimal {
                id,
                display_name: resolve_dn(&catalog.localization, &a.display_name),
                icon: a.icon.clone().unwrap_or_default(),
                location: a.location.clone(),
                tool: a.tool.clone(),
                preferred_bait: a.preferred_bait.clone(),
                bait_modifier_template: normalize_component_modifiers(
                    &a.bait_modifier_template,
                    &format!("{p}.BaitModifierTemplate"),
                    &mut warnings,
                ),
                trap_type: a.trap_type.clone(),
                base_experience: a.base_experience,
                log_to_journal: a.log_to_journal,
                base_journal_tracking_experience: a.base_journal_tracking_experience,
                base_journal_trapping_experience: a.base_journal_trapping_experience,
                base_min_tracking_steps: a.base_min_tracking_steps,
                base_max_tracking_steps: a.base_max_tracking_steps,
                base_min_track_interval: a.base_min_track_interval,
                base_max_track_interval: a.base_max_track_interval,
                base_min_trap_interval: a.base_min_trap_interval,
                base_max_trap_interval: a.base_max_trap_interval,
                base_track_success_chance: a.base_track_success_chance,
                base_trap_success_chance: a.base_trap_success_chance,
                products: a
                    .products
                    .iter()
                    .map(|x| normalize_chance_item(x, &p, &mut warnings))
                    .collect(),
                surveying_products: a
                    .surveying_products
                    .iter()
                    .map(|x| normalize_chance_item(x, &p, &mut warnings))
                    .collect(),
                rare_species,
                base_rare_species_chance: a.base_rare_species_chance,
                enable_trapless: a.enable_trapless,
                trapless_bonuses: normalize_component_modifiers(
                    &a.trapless_bonuses,
                    &format!("{p}.TraplessBonuses"),
                    &mut warnings,
                ),
                trapless_requirements: parse_requirements(
                    &a.trapless_requirements,
                    &format!("{p}.TraplessRequirements"),
                    &mut warnings,
                ),
                requirements: parse_requirements(
                    &a.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &a.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for sp in &raw.objects.hunting_animal_species {
        let id = qualify(&ns, &sp.id);
        let p = format!("HuntingAnimalSpecies.{id}");
        record_extra_fields(&sp.extra, &p, &mut warnings);
        catalog.hunting_animal_species.insert(
            id.clone(),
            HuntingAnimalSpecies {
                id,
                display_name: resolve_dn(&catalog.localization, &sp.display_name),
                icon: sp.icon.clone().unwrap_or_default(),
                extra_products: sp
                    .extra_products
                    .iter()
                    .map(|x| normalize_chance_item(x, &p, &mut warnings))
                    .collect(),
                requirements: parse_requirements(
                    &sp.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for jb in &raw.objects.hunting_journal_bonus {
        let id = qualify(&ns, &jb.id);
        let p = format!("HuntingJournalBonus.{id}");
        record_extra_fields(&jb.extra, &p, &mut warnings);
        catalog.hunting_journal_bonuses.insert(
            id.clone(),
            HuntingJournalBonus {
                id,
                unlock_level: jb.unlock_level,
                journal_modifier_template: normalize_component_modifiers(
                    &jb.journal_modifier_template,
                    &format!("{p}.JournalModifierTemplate"),
                    &mut warnings,
                ),
            },
        );
    }
    for t in &raw.objects.hunting_trap_type {
        let id = qualify(&ns, &t.id);
        record_extra_fields(&t.extra, &format!("HuntingTrapType.{id}"), &mut warnings);
        catalog.hunting_trap_types.insert(
            id.clone(),
            NamedIconEntry {
                id,
                display_name: resolve_dn(&catalog.localization, &t.display_name),
                icon: t.icon.clone().unwrap_or_default(),
            },
        );
    }
    for t in &raw.objects.hunting_tool {
        let id = qualify(&ns, &t.id);
        record_extra_fields(&t.extra, &format!("HuntingTool.{id}"), &mut warnings);
        catalog.hunting_tools.insert(
            id.clone(),
            NamedIconEntry {
                id,
                display_name: resolve_dn(&catalog.localization, &t.display_name),
                icon: t.icon.clone().unwrap_or_default(),
            },
        );
    }

    // Agility
    for l in &raw.objects.agility_location {
        let id = qualify(&ns, &l.id);
        let p = format!("AgilityLocation.{id}");
        record_extra_fields(&l.extra, &p, &mut warnings);
        catalog.agility_locations.insert(
            id.clone(),
            AgilityLocation {
                id,
                display_name: resolve_dn(&catalog.localization, &l.display_name),
                icon: l.icon.clone().unwrap_or_default(),
                is_technique_location: l.is_technique_location,
                requirements: parse_requirements(
                    &l.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &l.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for t in &raw.objects.agility_technique {
        let id = qualify(&ns, &t.id);
        let p = format!("AgilityTechnique.{id}");
        record_extra_fields(&t.extra, &p, &mut warnings);
        catalog.agility_techniques.insert(
            id.clone(),
            AgilityTechnique {
                id,
                display_name: resolve_dn(&catalog.localization, &t.display_name),
                icon: t.icon.clone().unwrap_or_default(),
                level_cap: t.level_cap,
                unlock_requirements: parse_requirements(
                    &t.unlock_requirements,
                    &format!("{p}.UnlockRequirements"),
                    &mut warnings,
                ),
                difficulty_met_bonuses: normalize_component_modifiers(
                    &t.difficulty_met_bonuses,
                    &format!("{p}.DifficultyMetBonuses"),
                    &mut warnings,
                ),
                training_location: t.training_location.clone(),
            },
        );
    }
    for c in &raw.objects.agility_course {
        let id = qualify(&ns, &c.id);
        let p = format!("AgilityCourse.{id}");
        record_extra_fields(&c.extra, &p, &mut warnings);
        let timed = c
            .timed_completion_rewards
            .iter()
            .map(|tr| {
                record_extra_fields(
                    &tr.extra,
                    &format!("{p}.TimedCompletionRewards"),
                    &mut warnings,
                );
                TimedCompletionReward {
                    time_in_ms: tr.time_in_ms,
                    chance: tr.chance,
                    items: tr
                        .items
                        .iter()
                        .map(|i| normalize_item_qty(i, &p, &mut warnings))
                        .collect(),
                }
            })
            .collect();
        catalog.agility_courses.insert(
            id.clone(),
            AgilityCourse {
                id,
                display_name: resolve_dn(&catalog.localization, &c.display_name),
                icon: c.media.clone().unwrap_or_default(),
                location: c.location.clone(),
                paths: c.paths.clone(),
                entry_cost: c
                    .entry_cost
                    .as_ref()
                    .map(|ec| normalize_costs(ec, &format!("{p}.EntryCost"), &mut warnings)),
                completion_rewards: c.completion_rewards.as_ref().map(|cr| {
                    normalize_costs(cr, &format!("{p}.CompletionRewards"), &mut warnings)
                }),
                timed_completion_rewards: timed,
                gives_technique_xp: c.gives_technique_xp,
                requirements: parse_requirements(
                    &c.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &c.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for path in &raw.objects.agility_course_path {
        let id = qualify(&ns, &path.id);
        let p = format!("AgilityCoursePath.{id}");
        record_extra_fields(&path.extra, &p, &mut warnings);
        catalog.agility_course_paths.insert(
            id.clone(),
            AgilityCoursePath {
                id,
                display_name: resolve_dn(&catalog.localization, &path.display_name),
                obstacles: path.obstacles.clone(),
                base_experience: path.base_experience,
                base_technique_experience: path.base_technique_experience,
                random_obstacle_products: path
                    .random_obstacle_products
                    .iter()
                    .map(|x| normalize_chance_item(x, &p, &mut warnings))
                    .collect(),
            },
        );
    }
    for obs in &raw.objects.agility_obstacle {
        let id = qualify(&ns, &obs.id);
        let p = format!("AgilityObstacle.{id}");
        record_extra_fields(&obs.extra, &p, &mut warnings);
        catalog.agility_obstacles.insert(
            id.clone(),
            AgilityObstacle {
                id,
                display_name: resolve_dn(&catalog.localization, &obs.display_name),
                icon: obs.media.clone().unwrap_or_default(),
                base_interval: obs.base_interval,
                technique: obs.technique.clone(),
                difficulty: obs.difficulty,
                damage: obs.damage,
                is_trap: obs.is_trap,
                shortcut_costs: obs
                    .shortcut_costs
                    .as_ref()
                    .map(|sc| normalize_costs(sc, &format!("{p}.ShortcutCosts"), &mut warnings)),
                shortcut_requirements: parse_requirements(
                    &obs.shortcut_requirements,
                    &format!("{p}.ShortcutRequirements"),
                    &mut warnings,
                ),
            },
        );
    }

    // Thieving
    for l in &raw.objects.thieving_location {
        let id = qualify(&ns, &l.id);
        let p = format!("ThievingLocation.{id}");
        record_extra_fields(&l.extra, &p, &mut warnings);
        catalog.thieving_locations.insert(
            id.clone(),
            ThievingLocation {
                id,
                display_name: resolve_dn(&catalog.localization, &l.display_name),
                icon: l.icon.clone().unwrap_or_default(),
                available_distractions: l.available_distractions.clone(),
                requirements: parse_requirements(
                    &l.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &l.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for r in &raw.objects.thieving_recipe {
        let id = qualify(&ns, &r.id);
        let p = format!("ThievingRecipe.{id}");
        record_extra_fields(&r.extra, &p, &mut warnings);
        catalog.thieving_recipes.insert(
            id.clone(),
            ThievingRecipe {
                id,
                display_name: resolve_dn(&catalog.localization, &r.display_name),
                icon: r.media.clone().unwrap_or_default(),
                category: r.category.clone(),
                recipe_type: r.recipe_type.clone(),
                base_experience: r.base_experience,
                base_interval: r.base_interval,
                stages: r.stages,
                damage: r.damage,
                perception: r.perception,
                base_currency_loot_chance: r.base_currency_loot_chance,
                currency_reward: r
                    .currency_reward
                    .as_ref()
                    .map(|c| normalize_currency_range(c, &p, &mut warnings)),
                base_common_loot_chance: r.base_common_loot_chance,
                common_drop_table: r
                    .common_drop_table
                    .iter()
                    .map(|d| normalize_weighted_drop(d, &p, &mut warnings))
                    .collect(),
                base_rare_loot_chance: r.base_rare_loot_chance,
                rare_drop_table: r
                    .rare_drop_table
                    .iter()
                    .map(|d| normalize_weighted_drop(d, &p, &mut warnings))
                    .collect(),
                completion_drop_table: r
                    .completion_drop_table
                    .iter()
                    .map(|d| normalize_weighted_drop(d, &p, &mut warnings))
                    .collect(),
                heist_bonuses: r.heist_bonuses.clone(),
                requirements: parse_requirements(
                    &r.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                access_requirements: parse_requirements(
                    &r.access_requirements,
                    &format!("{p}.AccessRequirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &r.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for rt in &raw.objects.thieving_recipe_type {
        let id = qualify(&ns, &rt.id);
        record_extra_fields(
            &rt.extra,
            &format!("ThievingRecipeType.{id}"),
            &mut warnings,
        );
        catalog.thieving_recipe_types.insert(
            id.clone(),
            NamedIconEntry {
                id,
                display_name: resolve_dn(&catalog.localization, &rt.display_name),
                icon: rt.icon.clone().unwrap_or_default(),
            },
        );
    }
    for d in &raw.objects.thieving_distraction {
        let id = qualify(&ns, &d.id);
        let p = format!("ThievingDistraction.{id}");
        record_extra_fields(&d.extra, &p, &mut warnings);
        catalog.thieving_distractions.insert(
            id.clone(),
            ThievingDistraction {
                id,
                display_name: resolve_dn(&catalog.localization, &d.display_name),
                bonuses: normalize_component_modifiers(
                    &d.bonuses,
                    &format!("{p}.Bonuses"),
                    &mut warnings,
                ),
                requirements: parse_requirements(
                    &d.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                linked_shop_purchase: d.linked_shop_purchase.clone(),
            },
        );
    }
    for hb in &raw.objects.thieving_heist_bonus {
        let id = qualify(&ns, &hb.id);
        let p = format!("ThievingHeistBonus.{id}");
        record_extra_fields(&hb.extra, &p, &mut warnings);
        catalog.thieving_heist_bonuses.insert(
            id.clone(),
            ThievingHeistBonus {
                id,
                display_name: resolve_dn(&catalog.localization, &hb.display_name),
                bonuses: normalize_component_modifiers(
                    &hb.bonuses,
                    &format!("{p}.Bonuses"),
                    &mut warnings,
                ),
                requirements: parse_requirements(
                    &hb.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
            },
        );
    }

    // Astrology
    catalog.astrology_global_events =
        extract_entity_config_ids(&raw.entity_config, "MelvorBase:Astrology", "GlobalEvents");
    for c in &raw.objects.astrology_constellation {
        let id = qualify(&ns, &c.id);
        let p = format!("AstrologyConstellation.{id}");
        record_extra_fields(&c.extra, &p, &mut warnings);
        catalog.astrology_constellations.insert(
            id.clone(),
            AstrologyConstellation {
                id,
                display_name: resolve_dn(&catalog.localization, &c.display_name),
                icon: c.icon.clone().unwrap_or_default(),
                category: c.category.clone(),
                base_experience: c.base_experience,
                base_interval: c.base_interval,
                base_knowledge: c.base_knowledge,
                minor_node_unlock_knowledge: c.minor_node_unlock_knowledge.clone(),
                minor_nodes: c.minor_nodes.clone(),
                minor_nodes_per_major_node: c.minor_nodes_per_major_node,
                major_nodes: c.major_nodes.clone(),
                star_nodes: c.star_nodes.clone(),
                events: c.events.clone(),
                entities: c.entities.clone(),
                per_minor_node_bonuses: c.per_minor_node_bonuses.as_ref().map(|b| {
                    normalize_modifier_bundle(b, &format!("{p}.PerMinorNodeBonuses"), &mut warnings)
                }),
                requirements: parse_requirements(
                    &c.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                secondary_requirements: parse_requirements(
                    &c.secondary_requirements,
                    &format!("{p}.SecondaryRequirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &c.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for n in &raw.objects.astrology_node {
        let id = qualify(&ns, &n.id);
        let p = format!("AstrologyNode.{id}");
        record_extra_fields(&n.extra, &p, &mut warnings);
        catalog.astrology_nodes.insert(
            id.clone(),
            AstrologyNode {
                id,
                display_name: resolve_dn(&catalog.localization, &n.display_name),
                node_type: n.node_type.clone(),
                description: n
                    .description
                    .as_deref()
                    .map(|d| resolve_po(&catalog.localization, d)),
                bonuses: n
                    .bonuses
                    .as_ref()
                    .map(|b| normalize_modifier_bundle(b, &format!("{p}.Bonuses"), &mut warnings)),
                unlock_requirements: parse_requirements(
                    &n.unlock_requirements,
                    &format!("{p}.UnlockRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for sn in &raw.objects.astrology_star_node {
        let id = qualify(&ns, &sn.id);
        record_extra_fields(&sn.extra, &format!("AstrologyStarNode.{id}"), &mut warnings);
        catalog.astrology_star_nodes.insert(
            id.clone(),
            AstrologyStarNode {
                id,
                node_type: sn.node_type.clone(),
                position_x: sn.position_x,
                position_y: sn.position_y,
            },
        );
    }
    for e in &raw.objects.astrology_observation_event {
        let id = qualify(&ns, &e.id);
        let p = format!("AstrologyObservationEvent.{id}");
        record_extra_fields(&e.extra, &p, &mut warnings);
        catalog.astrology_observation_events.insert(
            id.clone(),
            AstrologyObservationEvent {
                id,
                display_name: resolve_dn(&catalog.localization, &e.display_name),
                icon: e.icon.clone().unwrap_or_default(),
                event_type: e.event_type.clone(),
                chance: e.chance,
                requirements: parse_requirements(
                    &e.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for e in &raw.objects.astrology_table_event {
        let id = qualify(&ns, &e.id);
        let p = format!("AstrologyTableEvent.{id}");
        record_extra_fields(&e.extra, &p, &mut warnings);
        let events = e
            .events
            .iter()
            .map(|r| {
                record_extra_fields(&r.extra, &format!("{p}.Events"), &mut warnings);
                WeightedEventRef {
                    event_id: r.event.clone(),
                    weight: r.weight,
                }
            })
            .collect();
        catalog.astrology_table_events.insert(
            id.clone(),
            AstrologyTableEvent {
                id,
                display_name: resolve_dn(&catalog.localization, &e.display_name),
                icon: e.icon.clone().unwrap_or_default(),
                event_type: e.event_type.clone(),
                chance: e.chance,
                requirements: parse_requirements(
                    &e.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                events,
            },
        );
    }
    for e in &raw.objects.astrology_item_event {
        let id = qualify(&ns, &e.id);
        let p = format!("AstrologyItemEvent.{id}");
        record_extra_fields(&e.extra, &p, &mut warnings);
        catalog.astrology_item_events.insert(
            id.clone(),
            AstrologyItemEvent {
                id,
                display_name: resolve_dn(&catalog.localization, &e.display_name),
                icon: e.icon.clone().unwrap_or_default(),
                event_type: e.event_type.clone(),
                chance: e.chance,
                item_id: e.item.clone(),
                base_quantity: e.base_quantity,
                level_scaling_quantity: e.level_scaling_quantity,
                requirements: parse_requirements(
                    &e.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for e in &raw.objects.astrology_bonuses_event {
        let id = qualify(&ns, &e.id);
        let p = format!("AstrologyBonusesEvent.{id}");
        record_extra_fields(&e.extra, &p, &mut warnings);
        catalog.astrology_bonuses_events.insert(
            id.clone(),
            AstrologyBonusesEvent {
                id,
                display_name: resolve_dn(&catalog.localization, &e.display_name),
                icon: e.icon.clone().unwrap_or_default(),
                event_type: e.event_type.clone(),
                chance: e.chance,
                bonuses: e
                    .bonuses
                    .as_ref()
                    .map(|b| normalize_modifier_bundle(b, &format!("{p}.Bonuses"), &mut warnings)),
                charges: e.charges,
                consumes_on: e
                    .consumes_on
                    .iter()
                    .enumerate()
                    .map(|(i, c)| {
                        normalize_typed_data(c, &format!("{p}.ConsumesOn[{i}]"), &mut warnings)
                    })
                    .collect(),
                requirements: parse_requirements(
                    &e.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
            },
        );
    }

    // Farming & Grain Mill
    for c in &raw.objects.farming_category {
        let id = qualify(&ns, &c.id);
        let p = format!("FarmingCategory.{id}");
        record_extra_fields(&c.extra, &p, &mut warnings);
        catalog.farming_categories.insert(
            id.clone(),
            FarmingCategory {
                id,
                display_name: resolve_dn(&catalog.localization, &c.display_name),
                icon: c.icon.clone().unwrap_or_default(),
                disease_value_adjuster: c.disease_value_adjuster,
                pest_value_adjuster: c.pest_value_adjuster,
                can_water: c.can_water,
                can_compost: c.can_compost,
                attracts_disease: c.attracts_disease,
                attracts_pests: c.attracts_pests,
                watering_modifier_template: normalize_component_modifiers(
                    &c.watering_modifier_template,
                    &format!("{p}.WateringModifierTemplate"),
                    &mut warnings,
                ),
                requirements: parse_requirements(
                    &c.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &c.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for pl in &raw.objects.farming_plot {
        let id = qualify(&ns, &pl.id);
        let p = format!("FarmingPlot.{id}");
        record_extra_fields(&pl.extra, &p, &mut warnings);
        catalog.farming_plots.insert(
            id.clone(),
            FarmingPlot {
                id,
                display_name: resolve_dn(&catalog.localization, &pl.display_name),
                category: pl.category.clone(),
                costs: normalize_costs(&pl.costs, &format!("{p}.Costs"), &mut warnings),
                requirements: parse_requirements(
                    &pl.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &pl.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for r in &raw.objects.farming_recipe {
        let id = qualify(&ns, &r.id);
        let p = format!("FarmingRecipe.{id}");
        record_extra_fields(&r.extra, &p, &mut warnings);
        catalog.farming_recipes.insert(
            id.clone(),
            FarmingRecipe {
                id,
                display_name: resolve_dn(&catalog.localization, &r.display_name),
                icon: r.icon.clone().unwrap_or_default(),
                category: r.category.clone(),
                base_experience: r.base_experience,
                base_interval: r.base_interval,
                product: normalize_item_qty(&r.product, &format!("{p}.Product"), &mut warnings),
                ingredients: normalize_costs(
                    &r.ingredients,
                    &format!("{p}.Ingredients"),
                    &mut warnings,
                ),
                disease_value_adjuster: r.disease_value_adjuster,
                pest_value_adjuster: r.pest_value_adjuster,
                automation_costs: normalize_costs(
                    &r.automation_costs,
                    &format!("{p}.AutomationCosts"),
                    &mut warnings,
                ),
                automation_requirements: parse_requirements(
                    &r.automation_requirements,
                    &format!("{p}.AutomationRequirements"),
                    &mut warnings,
                ),
                free_auto_watering_requirements: parse_requirements(
                    &r.free_auto_watering_requirements,
                    &format!("{p}.FreeAutoWateringRequirements"),
                    &mut warnings,
                ),
                regrows: r.regrows,
                regrow_interval: r.regrow_interval,
                grown_interval: r.grown_interval,
                bonuses_when_grown: r.bonuses_when_grown.as_ref().map(|b| {
                    normalize_modifier_bundle(b, &format!("{p}.BonusesWhenGrown"), &mut warnings)
                }),
                can_water: r.can_water,
                can_compost: r.can_compost,
                attracts_disease: r.attracts_disease,
                attracts_pests: r.attracts_pests,
                requirements: parse_requirements(
                    &r.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &r.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for gm in &raw.objects.grain_mill {
        let id = qualify(&ns, &gm.id);
        let p = format!("GrainMill.{id}");
        record_extra_fields(&gm.extra, &p, &mut warnings);
        catalog.grain_mills.insert(
            id.clone(),
            GrainMill {
                id,
                display_name: resolve_dn(&catalog.localization, &gm.display_name),
                icon: gm.icon.clone().unwrap_or_default(),
                storage_items: gm.storage_items.clone(),
                requirements: parse_requirements(
                    &gm.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for r in &raw.objects.grain_mill_recipe {
        let id = qualify(&ns, &r.id);
        let p = format!("GrainMillRecipe.{id}");
        record_extra_fields(&r.extra, &p, &mut warnings);
        catalog.grain_mill_recipes.insert(
            id.clone(),
            GrainMillRecipe {
                id,
                display_name: resolve_dn(&catalog.localization, &r.display_name),
                icon: r.icon.clone().unwrap_or_default(),
                category: r.category.clone(),
                base_experience: r.base_experience,
                product: normalize_item_qty(&r.product, &format!("{p}.Product"), &mut warnings),
                ingredients: normalize_costs(
                    &r.ingredients,
                    &format!("{p}.Ingredients"),
                    &mut warnings,
                ),
                requirements: parse_requirements(
                    &r.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &r.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }

    // Ranching
    catalog.ranching_land_order =
        extract_entity_config_ids(&raw.entity_config, "MelvorBase:Ranching", "Land");
    for l in &raw.objects.ranching_land {
        let id = qualify(&ns, &l.id);
        let p = format!("RanchingLand.{id}");
        record_extra_fields(&l.extra, &p, &mut warnings);
        catalog.ranching_lands.insert(
            id.clone(),
            RanchingLand {
                id,
                display_name: resolve_dn(&catalog.localization, &l.display_name),
                icon: l.icon.clone().unwrap_or_default(),
                costs: normalize_costs(&l.costs, &format!("{p}.Costs"), &mut warnings),
                requirements: parse_requirements(
                    &l.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &l.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for e in &raw.objects.ranching_enclosure {
        let id = qualify(&ns, &e.id);
        let p = format!("RanchingEnclosure.{id}");
        record_extra_fields(&e.extra, &p, &mut warnings);
        catalog.ranching_enclosures.insert(
            id.clone(),
            RanchingEnclosure {
                id,
                display_name: resolve_dn(&catalog.localization, &e.display_name),
                icon: e.icon.clone().unwrap_or_default(),
                category: e.category.clone(),
                animals: e.animals.clone(),
                animal_limit: e.animal_limit,
                costs: normalize_costs(&e.costs, &format!("{p}.Costs"), &mut warnings),
                upgrades_to: e.upgrades_to.clone(),
                requirements: parse_requirements(
                    &e.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &e.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for u in &raw.objects.ranching_enclosure_upgrade {
        let id = qualify(&ns, &u.id);
        let p = format!("RanchingEnclosureUpgrade.{id}");
        record_extra_fields(&u.extra, &p, &mut warnings);
        catalog.ranching_enclosure_upgrades.insert(
            id.clone(),
            RanchingEnclosureUpgrade {
                id,
                display_name: resolve_dn(&catalog.localization, &u.display_name),
                icon: u.icon.clone().unwrap_or_default(),
                bonuses: normalize_component_modifiers(
                    &u.bonuses,
                    &format!("{p}.Bonuses"),
                    &mut warnings,
                ),
                costs: normalize_costs(&u.costs, &format!("{p}.Costs"), &mut warnings),
                requirements: parse_requirements(
                    &u.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &u.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for a in &raw.objects.ranching_animal {
        let id = qualify(&ns, &a.id);
        let p = format!("RanchingAnimal.{id}");
        record_extra_fields(&a.extra, &p, &mut warnings);
        let treats = a
            .treats
            .iter()
            .map(|t| {
                record_extra_fields(&t.extra, &format!("{p}.Treats"), &mut warnings);
                RanchingTreat {
                    item_id: t.item.clone(),
                    quantity: t.quantity,
                    satisfaction: t.satisfaction,
                }
            })
            .collect();
        let variants = a
            .variants
            .iter()
            .map(|v| {
                record_extra_fields(&v.extra, &format!("{p}.Variants"), &mut warnings);
                RanchingVariantRef {
                    variant_id: v.variant.clone(),
                    weight: v.weight,
                }
            })
            .collect();
        let pack = a
            .pack_satisfaction_bonuses
            .iter()
            .map(|pb| {
                record_extra_fields(
                    &pb.extra,
                    &format!("{p}.PackSatisfactionBonuses"),
                    &mut warnings,
                );
                PackSatisfactionBonus {
                    id: pb.id.clone(),
                    animal_count: pb.animal_count,
                    satisfaction: pb.satisfaction,
                }
            })
            .collect();
        catalog.ranching_animals.insert(
            id.clone(),
            RanchingAnimal {
                id,
                display_name: resolve_dn(&catalog.localization, &a.display_name),
                display_name_plural: a
                    .display_name
                    .plural()
                    .map(|pl| resolve_po(&catalog.localization, pl)),
                icon: a.icon.clone().unwrap_or_default(),
                category: a.category.clone(),
                base_experience: a.base_experience,
                purchase_costs: normalize_costs(
                    &a.purchase_costs,
                    &format!("{p}.PurchaseCosts"),
                    &mut warnings,
                ),
                base_variant_interval: a.base_variant_interval,
                lifespan_interval: a.lifespan_interval,
                product_interval: a.product_interval,
                base_variant: a.base_variant.clone(),
                variants,
                products: a
                    .products
                    .iter()
                    .map(|i| normalize_item_qty(i, &p, &mut warnings))
                    .collect(),
                eats: a
                    .eats
                    .iter()
                    .map(|i| normalize_item_qty(i, &p, &mut warnings))
                    .collect(),
                treats,
                requires_pets: a.requires_pets,
                pack_satisfaction_bonuses: pack,
                requirements: parse_requirements(
                    &a.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &a.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for v in &raw.objects.ranching_animal_variant {
        let id = qualify(&ns, &v.id);
        let p = format!("RanchingAnimalVariant.{id}");
        record_extra_fields(&v.extra, &p, &mut warnings);
        catalog.ranching_animal_variants.insert(
            id.clone(),
            RanchingAnimalVariant {
                id,
                display_name: resolve_dn(&catalog.localization, &v.display_name),
                icon: v.icon.clone().unwrap_or_default(),
                requirements: parse_requirements(
                    &v.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                self_bonuses: normalize_component_modifiers(
                    &v.self_bonuses,
                    &format!("{p}.SelfBonuses"),
                    &mut warnings,
                ),
                global_bonuses: v.global_bonuses.as_ref().map(|b| {
                    normalize_modifier_bundle(b, &format!("{p}.GlobalBonuses"), &mut warnings)
                }),
            },
        );
    }

    // Shop, Quests, Pets, Mastery Guild
    for c in &raw.objects.shop_category {
        let id = qualify(&ns, &c.id);
        let p = format!("ShopCategory.{id}");
        record_extra_fields(&c.extra, &p, &mut warnings);
        catalog.shop_categories.insert(
            id.clone(),
            ShopCategory {
                id,
                display_name: resolve_dn(&catalog.localization, &c.display_name),
                icon: c.icon.clone().unwrap_or_default(),
                description: c
                    .description
                    .as_deref()
                    .map(|d| resolve_po(&catalog.localization, d)),
                skill_id: c.skill.clone(),
                requirements: parse_requirements(
                    &c.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &c.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for s in &raw.objects.shop_subcategory {
        let id = qualify(&ns, &s.id);
        record_extra_fields(&s.extra, &format!("ShopSubcategory.{id}"), &mut warnings);
        catalog.shop_subcategories.insert(
            id.clone(),
            ShopSubcategory {
                id,
                display_name: resolve_dn(&catalog.localization, &s.display_name),
                icon: s.icon.clone().unwrap_or_default(),
                category: s.category.clone(),
            },
        );
    }
    for sp in &raw.objects.shop_purchase {
        let id = qualify(&ns, &sp.id);
        let p = format!("ShopPurchase.{id}");
        record_extra_fields(&sp.extra, &p, &mut warnings);
        record_extra_fields(&sp.provides.extra, &format!("{p}.Provides"), &mut warnings);
        catalog.shop_purchases.insert(
            id.clone(),
            ShopPurchase {
                id,
                display_name: resolve_dn(&catalog.localization, &sp.display_name),
                icon: sp.icon.clone().unwrap_or_default(),
                description: sp
                    .description
                    .as_deref()
                    .map(|d| resolve_po(&catalog.localization, d)),
                subcategory: sp.subcategory.clone(),
                provides: ShopProvides {
                    items: sp
                        .provides
                        .items
                        .iter()
                        .map(|i| normalize_item_qty(i, &p, &mut warnings))
                        .collect(),
                    currencies: sp
                        .provides
                        .currencies
                        .iter()
                        .map(|c| normalize_currency_qty(c, &p, &mut warnings))
                        .collect(),
                    bonuses: sp.provides.bonuses.as_ref().map(|b| {
                        normalize_modifier_bundle(
                            b,
                            &format!("{p}.Provides.Bonuses"),
                            &mut warnings,
                        )
                    }),
                },
                costs: normalize_costs(&sp.costs, &format!("{p}.Costs"), &mut warnings),
                allow_bulk_purchase: sp.allow_bulk_purchase,
                default_buy_limit: sp.default_buy_limit,
                requirements: parse_requirements(
                    &sp.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &sp.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for q in &raw.objects.quest {
        let id = qualify(&ns, &q.id);
        let p = format!("Quest.{id}");
        record_extra_fields(&q.extra, &p, &mut warnings);
        record_extra_fields(&q.rewards.extra, &format!("{p}.Rewards"), &mut warnings);
        let mut currencies: Vec<CurrencyQty> = Vec::new();
        for raw_c in q.rewards.currencies.iter().chain(q.rewards.currency.iter()) {
            let norm = normalize_currency_qty(raw_c, &format!("{p}.Rewards"), &mut warnings);
            if let Some(existing) = currencies
                .iter_mut()
                .find(|c| c.currency_id == norm.currency_id)
            {
                existing.quantity = existing.quantity.saturating_add(norm.quantity);
            } else {
                currencies.push(norm);
            }
        }
        let parse_visual_reqs =
            |val: &Option<serde_json::Value>, label: &str, warnings: &mut Vec<SchemaWarning>| {
                let Some(raw_val) = val.as_ref().filter(|v| !v.is_null()) else {
                    return QuestVisualRequirements::default();
                };
                match serde_json::from_value::<RawQuestVisualRequirements>(raw_val.clone()) {
                    Ok(raw_vr) => {
                        record_extra_fields(&raw_vr.extra, label, warnings);
                        let conditions = parse_requirements(
                            &raw_vr.conditions,
                            &format!("{label}.Conditions"),
                            warnings,
                        );
                        let custom_conditions = raw_vr
                            .custom_conditions
                            .iter()
                            .map(|s| resolve_po(&catalog.localization, s))
                            .collect();
                        QuestVisualRequirements {
                            conditions,
                            custom_conditions,
                        }
                    }
                    Err(err) => {
                        warnings.push(SchemaWarning {
                            kind: SchemaWarningKind::UnknownField,
                            path: label.to_string(),
                            key: label.to_string(),
                            detail: format!("Malformed visual requirements at `{label}`: {err}"),
                        });
                        QuestVisualRequirements::default()
                    }
                }
            };
        let visual_required = parse_visual_reqs(
            &q.visual_only_required_requirements,
            &format!("{p}.VisualOnlyRequiredRequirements"),
            &mut warnings,
        );
        let visual_recommended = parse_visual_reqs(
            &q.visual_only_recommended_requirements,
            &format!("{p}.VisualOnlyRecommendedRequirements"),
            &mut warnings,
        );
        let steps: Vec<QuestStep> = q
            .steps
            .iter()
            .enumerate()
            .map(|(idx, step_val)| {
                let sp = format!("{p}.Steps[{idx}]");
                let raw_step = match serde_json::from_value::<RawQuestStep>(step_val.clone()) {
                    Ok(s) => {
                        record_extra_fields(&s.extra, &sp, &mut warnings);
                        s
                    }
                    Err(err) => {
                        warnings.push(SchemaWarning {
                            kind: SchemaWarningKind::UnknownField,
                            path: sp.clone(),
                            key: "Step".to_string(),
                            detail: format!("Malformed quest step at `{sp}`: {err}"),
                        });
                        return QuestStep {
                            id: idx.to_string(),
                            description: None,
                            completed_description: None,
                            tasks: Vec::new(),
                        };
                    }
                };
                let step_id = raw_step.id.unwrap_or_else(|| idx.to_string());
                let description = raw_step
                    .description
                    .as_deref()
                    .map(|d| resolve_po(&catalog.localization, d));
                let completed_description = raw_step
                    .completed_description
                    .as_deref()
                    .map(|d| resolve_po(&catalog.localization, d));
                let tasks: Vec<QuestStepTask> = raw_step
                    .tasks_in_order
                    .iter()
                    .enumerate()
                    .map(|(tidx, tv)| {
                        let tp = format!("{sp}.TasksInOrder[{tidx}]");
                        let raw_task = match serde_json::from_value::<RawQuestStepTask>(tv.clone())
                        {
                            Ok(t) => {
                                record_extra_fields(&t.extra, &tp, &mut warnings);
                                t
                            }
                            Err(err) => {
                                warnings.push(SchemaWarning {
                                    kind: SchemaWarningKind::UnknownField,
                                    path: tp.clone(),
                                    key: "Task".to_string(),
                                    detail: format!("Malformed quest task at `{tp}`: {err}"),
                                });
                                return QuestStepTask {
                                    id: tidx.to_string(),
                                    goals: Vec::new(),
                                    condition_goals: Vec::new(),
                                    cost_items: Vec::new(),
                                    cost_currencies: Vec::new(),
                                };
                            }
                        };
                        let tid = raw_task.id.unwrap_or_else(|| tidx.to_string());
                        let (cost_items, cost_currencies) =
                            match raw_task.costs.as_ref().filter(|c| !c.is_null()) {
                                Some(costs_val) => {
                                    match serde_json::from_value::<RawCosts>(costs_val.clone()) {
                                        Ok(raw_costs) => {
                                            let normalized = normalize_costs(
                                                &raw_costs,
                                                &format!("{tp}.Costs"),
                                                &mut warnings,
                                            );
                                            (normalized.items, normalized.currencies)
                                        }
                                        Err(err) => {
                                            warnings.push(SchemaWarning {
                                            kind: SchemaWarningKind::UnknownField,
                                            path: format!("{tp}.Costs"),
                                            key: "Costs".to_string(),
                                            detail: format!(
                                                "Malformed quest task costs at `{tp}.Costs`: {err}"
                                            ),
                                        });
                                            (Vec::new(), Vec::new())
                                        }
                                    }
                                }
                                None => (Vec::new(), Vec::new()),
                            };
                        QuestStepTask {
                            id: tid,
                            goals: raw_task.goals,
                            condition_goals: raw_task.condition_goals,
                            cost_items,
                            cost_currencies,
                        }
                    })
                    .collect();
                QuestStep {
                    id: step_id,
                    description,
                    completed_description,
                    tasks,
                }
            })
            .collect();
        catalog.quests.insert(
            id.clone(),
            Quest {
                id,
                display_name: resolve_dn(&catalog.localization, &q.display_name),
                description: q
                    .description
                    .as_deref()
                    .map(|d| resolve_po(&catalog.localization, d)),
                category: q.category.clone(),
                step_count: steps.len(),
                ignore_completion: q.ignore_completion,
                steps,
                visual_required,
                visual_recommended,
                rewards: QuestRewards {
                    items: q
                        .rewards
                        .items
                        .iter()
                        .map(|i| normalize_item_qty(i, &p, &mut warnings))
                        .collect(),
                    currencies,
                    custom_rewards: q.rewards.custom_rewards.clone(),
                },
                requirements: parse_requirements(
                    &q.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &q.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for pet in &raw.objects.pet {
        let id = qualify(&ns, &pet.id);
        let p = format!("Pet.{id}");
        record_extra_fields(&pet.extra, &p, &mut warnings);
        if let Some(trigger) = PetXpTrigger::from_raw(pet, &ns, &catalog.skills) {
            catalog.pet_xp_triggers.insert(id.clone(), trigger);
        } else {
            catalog.pet_xp_triggers.remove(&id);
        }
        catalog.pets.insert(
            id.clone(),
            Pet {
                skill_id: pet_skill_map.get(&id).cloned(),
                id,
                display_name: resolve_dn(&catalog.localization, &pet.display_name),
                description: pet
                    .description
                    .as_deref()
                    .map(|d| resolve_po(&catalog.localization, d)),
                icon: pet.icon.clone().unwrap_or_default(),
                bonuses: pet
                    .bonuses
                    .as_ref()
                    .map(|b| normalize_modifier_bundle(b, &format!("{p}.Bonuses"), &mut warnings)),
            },
        );
    }
    for c in &raw.objects.mastery_guild_category {
        let id = qualify(&ns, &c.id);
        let p = format!("MasteryGuildCategory.{id}");
        record_extra_fields(&c.extra, &p, &mut warnings);
        catalog.mastery_guild_categories.insert(
            id.clone(),
            MasteryGuildCategory {
                id,
                display_name: resolve_dn(&catalog.localization, &c.display_name),
                icon: c.icon.clone().unwrap_or_default(),
                base_points: c.base_points,
                requirements: parse_requirements(
                    &c.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &c.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for r in &raw.objects.mastery_guild_rank {
        let id = qualify(&ns, &r.id);
        record_extra_fields(&r.extra, &format!("MasteryGuildRank.{id}"), &mut warnings);
        catalog.mastery_guild_ranks.insert(
            id.clone(),
            MasteryGuildRank {
                skill_id: mg_rank_skill_map.get(&id).cloned(),
                id,
                display_name: resolve_dn(&catalog.localization, &r.display_name),
                point_percent_required: r.point_percent_required,
            },
        );
    }
    for b in &raw.objects.mastery_guild_bonus {
        let id = qualify(&ns, &b.id);
        let p = format!("MasteryGuildBonus.{id}");
        record_extra_fields(&b.extra, &p, &mut warnings);
        record_extra_fields(&b.rewards.extra, &format!("{p}.Rewards"), &mut warnings);
        catalog.mastery_guild_bonuses.insert(
            id.clone(),
            MasteryGuildBonus {
                skill_id: mg_bonus_skill_map.get(&id).cloned(),
                id,
                display_name: resolve_dn(&catalog.localization, &b.display_name),
                requirements: parse_requirements(
                    &b.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                custom_description: b
                    .custom_description
                    .as_deref()
                    .map(|d| resolve_po(&catalog.localization, d)),
                rewards: MasteryGuildBonusRewards {
                    items: b
                        .rewards
                        .items
                        .iter()
                        .map(|i| normalize_item_qty(i, &p, &mut warnings))
                        .collect(),
                    currencies: b
                        .rewards
                        .currencies
                        .iter()
                        .map(|c| normalize_currency_qty(c, &p, &mut warnings))
                        .collect(),
                    bonuses: b.rewards.bonuses.as_ref().map(|m| {
                        normalize_modifier_bundle(m, &format!("{p}.Rewards.Bonuses"), &mut warnings)
                    }),
                },
            },
        );
    }
    for t in &raw.objects.mastery_guild_task {
        let id = qualify(&ns, &t.id);
        record_extra_fields(&t.extra, &format!("MasteryGuildTask.{id}"), &mut warnings);
        if let Some(trigger) = &t.trigger_goal {
            catalog
                .mastery_guild_triggers
                .insert(id.clone(), trigger.clone());
        } else {
            catalog.mastery_guild_triggers.remove(&id);
        }
        catalog.mastery_guild_tasks.insert(
            id.clone(),
            MasteryGuildTask {
                skill_id: mg_task_skill_map.get(&id).cloned(),
                id,
                category: t.category.clone(),
                custom_description: t
                    .custom_description
                    .as_deref()
                    .map(|d| resolve_po(&catalog.localization, d)),
                goal: t.goal.clone(),
                condition_goal: t.condition_goal.clone(),
                has_trigger_goal: t.trigger_goal.is_some(),
                linked_task: t.linked_task.clone(),
            },
        );
    }

    // Combat, Slayer, Prayers, Spells, Imbuements, Effects, Time/Weather
    for cl in &raw.objects.combat_level {
        let id = qualify(&ns, &cl.id);
        record_extra_fields(&cl.extra, &format!("CombatLevel.{id}"), &mut warnings);
        record_extra_fields(
            &cl.component.extra,
            &format!("CombatLevel.{id}.Component"),
            &mut warnings,
        );
        catalog.combat_levels.insert(
            id.clone(),
            CombatLevelDef {
                id,
                skill_id: cl.component.entity.clone(),
                display_priority: cl.display_priority,
            },
        );
    }
    for cs in &raw.objects.combat_style {
        let id = qualify(&ns, &cs.id);
        let p = format!("CombatStyle.{id}");
        record_extra_fields(&cs.extra, &p, &mut warnings);
        catalog.combat_styles.insert(
            id.clone(),
            CombatStyle {
                id,
                display_name: resolve_dn(&catalog.localization, &cs.display_name),
                icon: cs.icon.clone().unwrap_or_default(),
                max_hitpoints_level: cs.max_hitpoints_level.clone(),
                max_ward_stat: cs.max_ward_stat.clone(),
                armour_stat: cs.armour_stat.clone(),
                lifesteal_stat: cs.lifesteal_stat.clone(),
                attack_interval_stat: cs.attack_interval_stat.clone(),
                accuracy_rating_levels: cs
                    .accuracy_rating_levels
                    .iter()
                    .enumerate()
                    .map(|(i, r)| {
                        record_extra_fields(
                            &r.extra,
                            &format!("{p}.AccuracyRatingLevels[{i}]"),
                            &mut warnings,
                        );
                        LevelRatio {
                            level_id: r.level.clone(),
                            ratio: r.ratio,
                        }
                    })
                    .collect(),
                evasion_levels: cs
                    .evasion_levels
                    .iter()
                    .enumerate()
                    .map(|(i, r)| {
                        record_extra_fields(
                            &r.extra,
                            &format!("{p}.EvasionLevels[{i}]"),
                            &mut warnings,
                        );
                        LevelRatio {
                            level_id: r.level.clone(),
                            ratio: r.ratio,
                        }
                    })
                    .collect(),
                max_hit_formula: cs
                    .max_hit_formula
                    .as_ref()
                    .map(|f| normalize_typed_data(f, &format!("{p}.MaxHitFormula"), &mut warnings)),
                combat_level_ratios: cs
                    .combat_level_ratios
                    .iter()
                    .enumerate()
                    .map(|(i, r)| {
                        record_extra_fields(
                            &r.extra,
                            &format!("{p}.CombatLevelRatios[{i}]"),
                            &mut warnings,
                        );
                        LevelRatio {
                            level_id: r.level.clone(),
                            ratio: r.ratio,
                        }
                    })
                    .collect(),
                uses_spells: cs.uses_spells,
            },
        );
    }
    for st in &raw.objects.attack_stance {
        let id = qualify(&ns, &st.id);
        let p = format!("AttackStance.{id}");
        record_extra_fields(&st.extra, &p, &mut warnings);
        catalog.attack_stances.insert(
            id.clone(),
            AttackStance {
                id,
                display_name: resolve_dn(&catalog.localization, &st.display_name),
                icon: st.icon.clone().unwrap_or_default(),
                combat_style: st.combat_style.clone(),
                evasion_stat: st.evasion_stat.clone(),
                accuracy_stat: st.accuracy_stat.clone(),
                experience_gain: st
                    .experience_gain
                    .iter()
                    .enumerate()
                    .map(|(i, g)| {
                        let gp = format!("{p}.ExperienceGain[{i}]");
                        record_extra_fields(&g.extra, &gp, &mut warnings);
                        record_extra_fields(
                            &g.component.extra,
                            &format!("{gp}.Component"),
                            &mut warnings,
                        );
                        DamageExperienceGain {
                            skill_id: g.component.entity.clone(),
                            experience_per_damage: g.experience_per_damage,
                        }
                    })
                    .collect(),
                bonuses: st
                    .bonuses
                    .as_ref()
                    .map(|b| normalize_modifier_bundle(b, &format!("{p}.Bonuses"), &mut warnings)),
            },
        );
    }
    for wt in &raw.objects.weapon_type {
        let id = qualify(&ns, &wt.id);
        record_extra_fields(&wt.extra, &format!("WeaponType.{id}"), &mut warnings);
        catalog.weapon_types.insert(
            id.clone(),
            WeaponType {
                id,
                display_name: resolve_dn(&catalog.localization, &wt.display_name),
                stances: wt.stances.clone(),
            },
        );
    }
    for st in &raw.objects.combat_stat {
        let id = qualify(&ns, &st.id);
        record_extra_fields(&st.extra, &format!("CombatStat.{id}"), &mut warnings);
        catalog.combat_stats.insert(
            id.clone(),
            CombatStatDef {
                id,
                display_name: resolve_dn(&catalog.localization, &st.display_name),
                display_name_short: st
                    .display_name_short
                    .as_deref()
                    .map(|s| resolve_po(&catalog.localization, s)),
                icon: st.icon.clone().unwrap_or_default(),
                is_percent: st.is_percent,
                allow_negative: st.allow_negative,
                display_priority: st.display_priority,
                category: st.category.clone(),
            },
        );
    }
    for tb in &raw.objects.combat_triangle_bonus {
        let id = qualify(&ns, &tb.id);
        let p = format!("CombatTriangleBonus.{id}");
        record_extra_fields(&tb.extra, &p, &mut warnings);
        catalog.combat_triangle_bonuses.insert(
            id.clone(),
            CombatTriangleBonus {
                id,
                display_name: resolve_dn(&catalog.localization, &tb.display_name),
                player_style: tb.player_style.clone(),
                enemy_style: tb.enemy_style.clone(),
                is_positive_for_player: tb.is_positive_for_player,
                bonuses: tb
                    .bonuses
                    .as_ref()
                    .map(|b| normalize_modifier_bundle(b, &format!("{p}.Bonuses"), &mut warnings)),
            },
        );
    }
    for el in &raw.objects.element {
        let id = qualify(&ns, &el.id);
        record_extra_fields(&el.extra, &format!("Element.{id}"), &mut warnings);
        catalog.elements.insert(
            id.clone(),
            NamedIconEntry {
                id,
                display_name: resolve_dn(&catalog.localization, &el.display_name),
                icon: el.icon.clone().unwrap_or_default(),
            },
        );
    }
    for eb in &raw.objects.elemental_bonus {
        let id = qualify(&ns, &eb.id);
        let p = format!("ElementalBonus.{id}");
        record_extra_fields(&eb.extra, &p, &mut warnings);
        catalog.elemental_bonuses.insert(
            id.clone(),
            ElementalBonus {
                id,
                display_name: resolve_dn(&catalog.localization, &eb.display_name),
                player_element: eb.player_element.clone(),
                enemy_element: eb.enemy_element.clone(),
                is_positive_for_player: eb.is_positive_for_player,
                bonuses: eb
                    .bonuses
                    .as_ref()
                    .map(|b| normalize_modifier_bundle(b, &format!("{p}.Bonuses"), &mut warnings)),
            },
        );
    }
    for e in &raw.objects.enemy {
        let id = qualify(&ns, &e.id);
        let p = format!("Enemy.{id}");
        record_extra_fields(&e.extra, &p, &mut warnings);
        let mut levels = BTreeMap::new();
        for l in &e.levels {
            record_extra_fields(&l.extra, &format!("{p}.Levels"), &mut warnings);
            levels.insert(l.key.clone(), l.value);
        }
        let stances = e
            .stances
            .iter()
            .map(|s| {
                record_extra_fields(&s.extra, &format!("{p}.Stances"), &mut warnings);
                EnemyStanceWeight {
                    stance_id: s.stance.clone(),
                    weight: s.weight,
                }
            })
            .collect();
        catalog.enemies.insert(
            id.clone(),
            Enemy {
                id,
                display_name: resolve_dn(&catalog.localization, &e.display_name),
                icon: e.sprite.clone().unwrap_or_default(),
                levels,
                stats: normalize_combat_stats(&e.stats, &format!("{p}.Stats"), &mut warnings),
                damage_type: e.damage_type.clone(),
                element: e.element.clone(),
                stances,
                drops: normalize_drop_pool(&e.drops, &format!("{p}.Drops"), &mut warnings),
                attacks: e
                    .attacks
                    .iter()
                    .map(|a| normalize_attack_chance(a, &p, &mut warnings))
                    .collect(),
                passives: e.passives.clone(),
                requirements: parse_requirements(
                    &e.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &e.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
                ignore_completion: e.ignore_completion,
            },
        );
    }
    for a in &raw.objects.combat_area {
        let id = qualify(&ns, &a.id);
        let p = format!("CombatArea.{id}");
        record_extra_fields(&a.extra, &p, &mut warnings);
        catalog.combat_areas.insert(
            id.clone(),
            CombatArea {
                id,
                display_name: resolve_dn(&catalog.localization, &a.display_name),
                icon: a.icon.clone().unwrap_or_default(),
                category: a.category.clone(),
                difficulty: a.difficulty.clone(),
                darkness: a.darkness,
                enemies: a.enemies.clone(),
                passives: a.passives.clone(),
                effect: a.effect.as_ref().map(|ef| {
                    normalize_combat_area_effect(ef, &format!("{p}.Effect"), &mut warnings)
                }),
                rewards: a
                    .rewards
                    .as_ref()
                    .map(|r| normalize_drop_pool(r, &format!("{p}.Rewards"), &mut warnings)),
                unlock_requirements: parse_requirements(
                    &a.unlock_requirements,
                    &format!("{p}.UnlockRequirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &a.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for c in &raw.objects.combat_area_category {
        let id = qualify(&ns, &c.id);
        let p = format!("CombatAreaCategory.{id}");
        record_extra_fields(&c.extra, &p, &mut warnings);
        catalog.combat_area_categories.insert(
            id.clone(),
            CombatAreaCategory {
                id,
                display_name: resolve_dn(&catalog.localization, &c.display_name),
                icon: c.icon.clone().unwrap_or_default(),
                description: c
                    .description
                    .as_deref()
                    .map(|d| resolve_po(&catalog.localization, d)),
                bonuses: c
                    .bonuses
                    .as_ref()
                    .map(|b| normalize_modifier_bundle(b, &format!("{p}.Bonuses"), &mut warnings)),
            },
        );
    }
    for d in &raw.objects.dungeon {
        let id = qualify(&ns, &d.id);
        let p = format!("Dungeon.{id}");
        record_extra_fields(&d.extra, &p, &mut warnings);
        let waves = d
            .enemies
            .iter()
            .map(|w| {
                record_extra_fields(&w.extra, &format!("{p}.Enemies"), &mut warnings);
                DungeonWave {
                    count: w.count,
                    enemies: w
                        .enemies
                        .iter()
                        .map(|en| {
                            record_extra_fields(
                                &en.extra,
                                &format!("{p}.Enemies.Enemies"),
                                &mut warnings,
                            );
                            DungeonWaveEnemy {
                                enemy_id: en.enemy.clone(),
                                weight: en.weight,
                            }
                        })
                        .collect(),
                }
            })
            .collect();
        catalog.dungeons.insert(
            id.clone(),
            Dungeon {
                id,
                display_name: resolve_dn(&catalog.localization, &d.display_name),
                icon: d.icon.clone().unwrap_or_default(),
                category: d.category.clone(),
                difficulty: d.difficulty.clone(),
                darkness: d.darkness,
                waves,
                rewards: normalize_drop_pool(&d.rewards, &format!("{p}.Rewards"), &mut warnings),
                passives: d.passives.clone(),
                effect: d.effect.as_ref().map(|ef| {
                    normalize_combat_area_effect(ef, &format!("{p}.Effect"), &mut warnings)
                }),
                unlock_requirements: parse_requirements(
                    &d.unlock_requirements,
                    &format!("{p}.UnlockRequirements"),
                    &mut warnings,
                ),
                display_requirements: parse_requirements(
                    &d.display_requirements,
                    &format!("{p}.DisplayRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for sm in &raw.objects.slayer_master {
        let id = qualify(&ns, &sm.id);
        let p = format!("SlayerMaster.{id}");
        record_extra_fields(&sm.extra, &p, &mut warnings);
        let block_slots = sm
            .block_slots
            .iter()
            .map(|bs| {
                record_extra_fields(&bs.extra, &format!("{p}.BlockSlots"), &mut warnings);
                SlayerBlockSlot {
                    id: bs.id.clone(),
                    unlock_requirements: parse_requirements(
                        &bs.unlock_requirements,
                        &format!("{p}.BlockSlots.UnlockRequirements"),
                        &mut warnings,
                    ),
                }
            })
            .collect();
        catalog.slayer_masters.insert(
            id.clone(),
            SlayerMaster {
                id,
                display_name: resolve_dn(&catalog.localization, &sm.display_name),
                icon: sm.icon.clone().unwrap_or_default(),
                areas: sm.areas.clone(),
                unlock_requirements: parse_requirements(
                    &sm.unlock_requirements,
                    &format!("{p}.UnlockRequirements"),
                    &mut warnings,
                ),
                base_task_length: sm.base_task_length,
                reroll_cost: normalize_currency_qty(&sm.reroll_cost, &p, &mut warnings),
                block_slots,
                block_cost: normalize_currency_qty(&sm.block_cost, &p, &mut warnings),
                reward_currency: sm.reward_currency.clone(),
            },
        );
    }
    for atk in &raw.objects.attack {
        let id = qualify(&ns, &atk.id);
        record_extra_fields(&atk.extra, &format!("Attack.{id}"), &mut warnings);
        catalog.attacks.insert(
            id.clone(),
            Attack {
                id,
                display_name: resolve_dn(&catalog.localization, &atk.display_name),
                damage_type: atk.damage_type.clone(),
                hits: atk.hits.clone(),
                is_avoidable: atk.is_avoidable,
                pre_hit_effects: atk.pre_hit_effects.clone(),
                on_hit_effects: atk.on_hit_effects.clone(),
            },
        );
    }
    for cp in &raw.objects.combat_passive {
        let id = qualify(&ns, &cp.id);
        let p = format!("CombatPassive.{id}");
        record_extra_fields(&cp.extra, &p, &mut warnings);
        catalog.combat_passives.insert(
            id.clone(),
            CombatPassive {
                id,
                display_name: resolve_dn(&catalog.localization, &cp.display_name),
                modifiers: normalize_modifier_bundle(
                    &cp.modifiers,
                    &format!("{p}.Modifiers"),
                    &mut warnings,
                ),
            },
        );
    }
    for pr in &raw.objects.prayer {
        let id = qualify(&ns, &pr.id);
        let p = format!("Prayer.{id}");
        record_extra_fields(&pr.extra, &p, &mut warnings);
        catalog.prayers.insert(
            id.clone(),
            Prayer {
                id,
                display_name: resolve_dn(&catalog.localization, &pr.display_name),
                icon: pr.icon.clone().unwrap_or_default(),
                fits_in_slot: pr.fits_in_slot.clone(),
                bonuses: pr
                    .bonuses
                    .as_ref()
                    .map(|b| normalize_modifier_bundle(b, &format!("{p}.Bonuses"), &mut warnings)),
                cost: normalize_currency_qty(&pr.cost, &p, &mut warnings),
                consumes_on: pr
                    .consumes_on
                    .as_ref()
                    .map(|c| normalize_typed_data(c, &format!("{p}.ConsumesOn"), &mut warnings)),
                unlock_requirements: parse_requirements(
                    &pr.unlock_requirements,
                    &format!("{p}.UnlockRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for ps in &raw.objects.prayer_slot {
        let id = qualify(&ns, &ps.id);
        let p = format!("PrayerSlot.{id}");
        record_extra_fields(&ps.extra, &p, &mut warnings);
        catalog.prayer_slots.insert(
            id.clone(),
            PrayerSlot {
                id,
                fits_type: ps.fits_type.clone(),
                unlock_requirements: parse_requirements(
                    &ps.unlock_requirements,
                    &format!("{p}.UnlockRequirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for sp in &raw.objects.magic_spell {
        let id = qualify(&ns, &sp.id);
        let p = format!("MagicSpell.{id}");
        record_extra_fields(&sp.extra, &p, &mut warnings);
        catalog.magic_spells.insert(
            id.clone(),
            MagicSpell {
                id,
                display_name: resolve_dn(&catalog.localization, &sp.display_name),
                icon: sp.icon.clone().unwrap_or_default(),
                book: sp.book.clone(),
                element: sp.element.clone(),
                stats: normalize_combat_stats(&sp.stats, &format!("{p}.Stats"), &mut warnings),
                rune_costs: sp
                    .rune_costs
                    .iter()
                    .map(|i| normalize_item_qty(i, &p, &mut warnings))
                    .collect(),
                unlock_requirements: parse_requirements(
                    &sp.unlock_requirements,
                    &format!("{p}.UnlockRequirements"),
                    &mut warnings,
                ),
                attack_override: sp.attack_override.clone(),
            },
        );
    }
    for sb in &raw.objects.spell_book {
        let id = qualify(&ns, &sb.id);
        let p = format!("SpellBook.{id}");
        record_extra_fields(&sb.extra, &p, &mut warnings);
        catalog.spell_books.insert(
            id.clone(),
            SpellBook {
                id,
                display_name: resolve_dn(&catalog.localization, &sb.display_name),
                icon: sb.icon.clone().unwrap_or_default(),
                requirements: parse_requirements(
                    &sb.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
            },
        );
    }
    for imb in &raw.objects.imbuement {
        let id = qualify(&ns, &imb.id);
        let p = format!("Imbuement.{id}");
        record_extra_fields(&imb.extra, &p, &mut warnings);
        catalog.imbuements.insert(
            id.clone(),
            Imbuement {
                id,
                display_name: resolve_dn(&catalog.localization, &imb.display_name),
                icon: imb.icon.clone().unwrap_or_default(),
                element: imb.element.clone(),
                rune_costs: imb
                    .rune_costs
                    .iter()
                    .map(|i| normalize_item_qty(i, &p, &mut warnings))
                    .collect(),
                unlock_requirements: parse_requirements(
                    &imb.unlock_requirements,
                    &format!("{p}.UnlockRequirements"),
                    &mut warnings,
                ),
                bonuses: imb
                    .bonuses
                    .as_ref()
                    .map(|b| normalize_modifier_bundle(b, &format!("{p}.Bonuses"), &mut warnings)),
            },
        );
    }

    // Time/Weather & Effects
    for ds in &raw.objects.day_segment {
        let id = qualify(&ns, &ds.id);
        record_extra_fields(&ds.extra, &format!("DaySegment.{id}"), &mut warnings);
        catalog.day_segments.insert(
            id.clone(),
            DaySegment {
                id,
                display_name: resolve_dn(&catalog.localization, &ds.display_name),
                icon: ds.icon.clone().unwrap_or_default(),
                start_time: ds.start_time,
            },
        );
    }
    for wt in &raw.objects.weather_type {
        let id = qualify(&ns, &wt.id);
        record_extra_fields(&wt.extra, &format!("WeatherType.{id}"), &mut warnings);
        catalog.weather_types.insert(
            id.clone(),
            WeatherType {
                id,
                display_name: resolve_dn(&catalog.localization, &wt.display_name),
                weight: wt.weight,
            },
        );
    }
    for og in &raw.objects.overgrowth_effect {
        let id = qualify(&ns, &og.id);
        let p = format!("OvergrowthEffect.{id}");
        record_extra_fields(&og.extra, &p, &mut warnings);
        catalog.overgrowth_effects.insert(
            id.clone(),
            OvergrowthEffect {
                id,
                display_name: resolve_dn(&catalog.localization, &og.display_name),
                icon: og.icon.clone().unwrap_or_default(),
                applies_to_category: og.applies_to_category.clone(),
                bonuses: normalize_component_modifiers(
                    &og.bonuses,
                    &format!("{p}.Bonuses"),
                    &mut warnings,
                ),
            },
        );
    }

    type EffectMapAccessor = fn(&mut GameCatalog) -> &mut BTreeMap<String, CombatEffectDef>;
    let effect_maps: &[(&str, &[RawCombatEffectBase], EffectMapAccessor)] = &[
        ("StunEffect", &raw.objects.stun_effect, |c| {
            &mut c.stun_effects
        }),
        (
            "DamageOverTimeEffect",
            &raw.objects.damage_over_time_effect,
            |c| &mut c.damage_over_time_effects,
        ),
        ("BleedEffect", &raw.objects.bleed_effect, |c| {
            &mut c.bleed_effects
        }),
        (
            "EndOfTurnDamageEffect",
            &raw.objects.end_of_turn_damage_effect,
            |c| &mut c.end_of_turn_damage_effects,
        ),
        (
            "EndOfTurnHealingEffect",
            &raw.objects.end_of_turn_healing_effect,
            |c| &mut c.end_of_turn_healing_effects,
        ),
        (
            "TurnCountingEffect",
            &raw.objects.turn_counting_effect,
            |c| &mut c.turn_counting_effects,
        ),
        (
            "AttackChargingEffect",
            &raw.objects.attack_charging_effect,
            |c| &mut c.attack_charging_effects,
        ),
        (
            "AttackCountingEffect",
            &raw.objects.attack_counting_effect,
            |c| &mut c.attack_counting_effects,
        ),
        ("StackingEffect", &raw.objects.stacking_effect, |c| {
            &mut c.stacking_effects
        }),
        (
            "RandomMagnitudeEffect",
            &raw.objects.random_magnitude_effect,
            |c| &mut c.random_magnitude_effects,
        ),
    ];
    for &(label, raw_list, target_map_fn) in effect_maps {
        for eff in raw_list {
            let id = qualify(&ns, &eff.id);
            let p = format!("{label}.{id}");
            record_extra_fields(&eff.extra, &p, &mut warnings);
            let norm = CombatEffectDef {
                id: id.clone(),
                display_name: resolve_dn(&catalog.localization, &eff.display_name),
                icon: eff.icon.clone().unwrap_or_default(),
                is_positive: eff.is_positive,
                modifiers: Shared::new(normalize_component_modifiers(
                    &eff.modifiers,
                    &format!("{p}.Modifiers"),
                    &mut warnings,
                )),
                default_turns: eff.default_turns,
                default_attacks: eff.default_attacks,
                removal_effect: eff.removal_effect.clone(),
                proc_interval: eff.proc_interval,
                proc_count: eff.proc_count,
                damage_per_proc: eff.damage_per_proc.clone(),
                percent_damage_dealt_per_proc: eff.percent_damage_dealt_per_proc,
                damage_per_turn: eff.damage_per_turn.clone(),
                healing_per_turn: eff.healing_per_turn.clone(),
                max_stacks: eff.max_stacks,
                default_stacks_to_add: eff.default_stacks_to_add,
                stacks_required: eff.stacks_required,
                remove_on_miss: eff.remove_on_miss,
                should_interrupt_turn: eff.should_interrupt_turn,
                default_min_stacks: eff.default_min_stacks,
                default_max_stacks: eff.default_max_stacks,
            };
            target_map_fn(&mut catalog).insert(id, norm);
        }
    }

    for re in &raw.objects.rare_bonuses_event {
        let id = qualify(&ns, &re.id);
        let p = format!("RareBonusesEvent.{id}");
        record_extra_fields(&re.extra, &p, &mut warnings);
        let consumes_on: Vec<TypedData> = re
            .consumes_on
            .iter()
            .enumerate()
            .map(|(i, c)| normalize_typed_data(c, &format!("{p}.ConsumesOn[{i}]"), &mut warnings))
            .collect();
        let skill_id = rare_event_skill_map.get(&id).cloned().or_else(|| {
            consumes_on.iter().find_map(|c| {
                c.data
                    .get("Component")
                    .and_then(|comp| comp.get("Entity"))
                    .and_then(serde_json::Value::as_str)
                    .map(ToOwned::to_owned)
            })
        });
        catalog.rare_bonuses_events.insert(
            id.clone(),
            RareBonusesEvent {
                id,
                display_name: resolve_dn(&catalog.localization, &re.display_name),
                icon: re.icon.clone().unwrap_or_default(),
                event_type: re.event_type.clone(),
                chance: re.chance,
                bonuses: re
                    .bonuses
                    .as_ref()
                    .map(|b| normalize_modifier_bundle(b, &format!("{p}.Bonuses"), &mut warnings)),
                charges: re.charges,
                skill_id,
                consumes_on,
                requirements: parse_requirements(
                    &re.requirements,
                    &format!("{p}.Requirements"),
                    &mut warnings,
                ),
            },
        );
    }

    // Apply strict Tier-1 Availability Gate before indexing acquisition DAG.
    apply_tier1_availability_gate(&mut catalog, &raw.entity_config);
    catalog.skill_sidebar_order = sidebar_skill_order(&raw, &catalog.skills);

    // Record all collected unmodeled schema warnings.
    catalog.unmodeled_schema_warnings = warnings;

    // Build AcquisitionIndex strictly from post-Tier-1 live registries.
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    Ok(catalog)
}

// ==================== Internal Normalization Helpers ====================

fn sidebar_skill_order(raw: &RawMelvorPackage, skills: &BTreeMap<String, Skill>) -> Vec<String> {
    // Layout references navigation IDs, not skill IDs. The full (legacy)
    // sidebar includes combat skills, whereas SidebarOptions omits them.
    let nav = raw
        .objects
        .legacy_skill_navigation_option
        .iter()
        .filter_map(|option| {
            Some((
                qualify(&raw.namespace, &option.id),
                qualify(&raw.namespace, option.entity.as_ref()?),
            ))
        })
        .collect::<HashMap<_, _>>();
    let layout = raw
        .entity_config
        .get(&qualify(&raw.namespace, "Layout"))
        .and_then(|section| section.get("LegacySidebarOptions"))
        .and_then(|v| v.as_array());
    let mut entries: Vec<_> = layout
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let id = nav.get(&qualify(&raw.namespace, entry.get("Id")?.as_str()?))?;
            let priority = entry.get("Priority").and_then(|p| p.as_i64()).unwrap_or(0);
            Some((priority, id.as_str()))
        })
        .collect();
    // Equal priorities preserve the registered order, including all 25 base skills.
    entries.sort_by_key(|(priority, _)| *priority);
    let mut ids = skills.keys().cloned().collect::<Vec<_>>();
    ids.sort_by_key(|id| {
        let skill = &skills[id];
        let group = if skill.is_combat {
            0
        } else if skill.category.as_deref() == Some("MelvorBase:Passive") {
            1
        } else {
            2
        };
        // New skills missing from Layout follow the registered skills of their group.
        (
            group,
            entries
                .iter()
                .position(|(_, key)| *key == id)
                .unwrap_or(usize::MAX),
        )
    });
    ids
}

fn qualify(ns: &str, raw_id: &str) -> String {
    if raw_id.contains(':') {
        raw_id.to_string()
    } else {
        format!("{ns}:{raw_id}")
    }
}

fn resolve_po(localization: &HashMap<String, String>, key: &str) -> String {
    localization
        .get(key)
        .cloned()
        .unwrap_or_else(|| key.to_string())
}

fn resolve_dn(localization: &HashMap<String, String>, dn: &RawDisplayName) -> String {
    resolve_po(localization, dn.singular())
}

fn record_extra_fields(
    extra: &HashMap<String, serde_json::Value>,
    path: &str,
    warnings: &mut Vec<SchemaWarning>,
) {
    let mut keys: Vec<&String> = extra.keys().collect();
    keys.sort();
    for key in keys {
        warnings.push(SchemaWarning {
            kind: SchemaWarningKind::UnknownField,
            path: path.to_string(),
            key: key.clone(),
            detail: format!("Unknown field `{key}` at `{path}`"),
        });
    }
}

fn normalize_typed_data(
    raw: &RawTypedData,
    path: &str,
    warnings: &mut Vec<SchemaWarning>,
) -> TypedData {
    record_extra_fields(&raw.extra, path, warnings);
    TypedData {
        kind: raw.kind.clone(),
        data: raw.data.clone(),
    }
}

fn normalize_condition(
    cond: &Option<RawTypedData>,
    path: &str,
    warnings: &mut Vec<SchemaWarning>,
) -> Option<TypedData> {
    let raw = cond.as_ref()?;
    if !KNOWN_CONDITION_TYPES.contains(&raw.kind.as_str()) {
        warnings.push(SchemaWarning {
            kind: SchemaWarningKind::UnknownCondition,
            path: path.to_string(),
            key: raw.kind.clone(),
            detail: format!("Unmodeled modifier condition `{}`", raw.kind),
        });
    }
    Some(normalize_typed_data(raw, path, warnings))
}

fn normalize_scaling(
    scaling: &Option<RawTypedData>,
    path: &str,
    warnings: &mut Vec<SchemaWarning>,
) -> Option<TypedData> {
    let raw = scaling.as_ref()?;
    if !KNOWN_SCALING_TYPES.contains(&raw.kind.as_str()) {
        warnings.push(SchemaWarning {
            kind: SchemaWarningKind::UnknownScaling,
            path: path.to_string(),
            key: raw.kind.clone(),
            detail: format!("Unmodeled modifier scaling `{}`", raw.kind),
        });
    }
    Some(normalize_typed_data(raw, path, warnings))
}

fn normalize_global_modifiers(
    raw_list: &[RawGlobalModifier],
    path: &str,
    warnings: &mut Vec<SchemaWarning>,
) -> Vec<GlobalModifier> {
    raw_list
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let mp = format!("{path}[{i}]");
            record_extra_fields(&m.extra, &mp, warnings);
            if !is_known_global_stat_group(&m.stat_group) {
                warnings.push(SchemaWarning {
                    kind: SchemaWarningKind::UnknownModifier,
                    path: mp.clone(),
                    key: m.stat_group.clone(),
                    detail: format!("Unmodeled global modifier stat group `{}`", m.stat_group),
                });
            }
            GlobalModifier {
                stat_group: m.stat_group.clone(),
                value: m.value,
                condition: normalize_condition(&m.condition, &format!("{mp}.Condition"), warnings),
                scaling: normalize_scaling(&m.scaling, &format!("{mp}.Scaling"), warnings),
            }
        })
        .collect()
}

fn normalize_component_modifiers(
    raw_list: &[RawComponentModifier],
    path: &str,
    warnings: &mut Vec<SchemaWarning>,
) -> Vec<ComponentModifier> {
    raw_list
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let mp = format!("{path}[{i}]");
            record_extra_fields(&m.extra, &mp, warnings);
            record_extra_fields(&m.stat.extra, &format!("{mp}.Stat"), warnings);
            if !is_known_component_stat(&m.stat.stats_type, &m.stat.name) {
                let key = format!("{}::{}", m.stat.stats_type, m.stat.name);
                warnings.push(SchemaWarning {
                    kind: SchemaWarningKind::UnknownModifier,
                    path: mp.clone(),
                    key: key.clone(),
                    detail: format!("Unmodeled component modifier `{key}`"),
                });
            }
            ComponentModifier {
                stat: StatKey {
                    stats_type: m.stat.stats_type.clone(),
                    name: m.stat.name.clone(),
                },
                value: m.value,
                local_context: m.local_context.clone(),
                from_context: m.from_context.clone(),
                condition: normalize_condition(&m.condition, &format!("{mp}.Condition"), warnings),
                scaling: normalize_scaling(&m.scaling, &format!("{mp}.Scaling"), warnings),
            }
        })
        .collect()
}

fn normalize_combat_area_effect(
    raw: &RawCombatAreaEffect,
    path: &str,
    warnings: &mut Vec<SchemaWarning>,
) -> CombatAreaEffect {
    record_extra_fields(&raw.extra, path, warnings);
    CombatAreaEffect {
        magnitude: raw.magnitude,
        modifiers: normalize_modifier_bundle(
            &raw.modifiers,
            &format!("{path}.Modifiers"),
            warnings,
        ),
    }
}

fn validate_combat_effect_modifiers(
    raw_list: &[serde_json::Value],
    path: &str,
    warnings: &mut Vec<SchemaWarning>,
) {
    const KNOWN_COMBAT_EFFECT_KEYS: &[&str] =
        &["Chance", "Character", "Condition", "Modifier", "Scaling"];

    for (i, eff) in raw_list.iter().enumerate() {
        let ep = format!("{path}[{i}]");
        let Some(obj) = eff.as_object() else {
            warnings.push(SchemaWarning {
                kind: SchemaWarningKind::UnknownField,
                path: ep.clone(),
                key: "CombatEffect".to_string(),
                detail: format!("Non-object CombatEffect modifier at `{ep}`"),
            });
            continue;
        };
        let mut keys: Vec<&String> = obj.keys().collect();
        keys.sort();
        for key in keys {
            if !KNOWN_COMBAT_EFFECT_KEYS.contains(&key.as_str()) {
                warnings.push(SchemaWarning {
                    kind: SchemaWarningKind::UnknownField,
                    path: ep.clone(),
                    key: key.clone(),
                    detail: format!("Unknown field `{key}` at `{ep}`"),
                });
            }
        }
        if let Some(cond_val) = obj.get("Condition").filter(|v| !v.is_null()) {
            match serde_json::from_value::<RawTypedData>(cond_val.clone()) {
                Ok(raw_cond) => {
                    let _ =
                        normalize_condition(&Some(raw_cond), &format!("{ep}.Condition"), warnings);
                }
                Err(err) => {
                    warnings.push(SchemaWarning {
                        kind: SchemaWarningKind::UnknownCondition,
                        path: format!("{ep}.Condition"),
                        key: "Condition".to_string(),
                        detail: format!(
                            "Malformed CombatEffect condition at `{ep}.Condition`: {err}"
                        ),
                    });
                }
            }
        }
        if let Some(scale_val) = obj.get("Scaling").filter(|v| !v.is_null()) {
            match serde_json::from_value::<RawTypedData>(scale_val.clone()) {
                Ok(raw_scale) => {
                    let _ = normalize_scaling(&Some(raw_scale), &format!("{ep}.Scaling"), warnings);
                }
                Err(err) => {
                    warnings.push(SchemaWarning {
                        kind: SchemaWarningKind::UnknownScaling,
                        path: format!("{ep}.Scaling"),
                        key: "Scaling".to_string(),
                        detail: format!("Malformed CombatEffect scaling at `{ep}.Scaling`: {err}"),
                    });
                }
            }
        }
    }
}

fn normalize_modifier_bundle(
    raw: &RawModifierBundle,
    path: &str,
    warnings: &mut Vec<SchemaWarning>,
) -> ModifierBundle {
    record_extra_fields(&raw.extra, path, warnings);
    validate_combat_effect_modifiers(
        &raw.combat_effect,
        &format!("{path}.CombatEffect"),
        warnings,
    );
    ModifierBundle {
        global: normalize_global_modifiers(&raw.global, &format!("{path}.Global"), warnings),
        component: normalize_component_modifiers(
            &raw.component,
            &format!("{path}.Component"),
            warnings,
        ),
        combat_effect: raw.combat_effect.clone(),
    }
}

fn normalize_item_qty(raw: &RawItemQty, path: &str, warnings: &mut Vec<SchemaWarning>) -> ItemQty {
    record_extra_fields(&raw.extra, path, warnings);
    ItemQty {
        item_id: raw.item.clone(),
        quantity: raw.quantity,
    }
}

fn normalize_chance_item(
    raw: &RawChanceItemQty,
    path: &str,
    warnings: &mut Vec<SchemaWarning>,
) -> ChanceItemQty {
    record_extra_fields(&raw.extra, path, warnings);
    ChanceItemQty {
        item_id: raw.item.clone(),
        quantity: raw.quantity,
        chance: raw.chance,
        is_collectable: raw.is_collectable.unwrap_or(false),
    }
}

fn normalize_currency_qty(
    raw: &RawCurrencyQty,
    path: &str,
    warnings: &mut Vec<SchemaWarning>,
) -> CurrencyQty {
    record_extra_fields(&raw.extra, path, warnings);
    CurrencyQty {
        currency_id: raw.currency.clone(),
        quantity: raw.quantity,
    }
}

fn normalize_currency_range(
    raw: &RawCurrencyRange,
    path: &str,
    warnings: &mut Vec<SchemaWarning>,
) -> CurrencyRange {
    record_extra_fields(&raw.extra, path, warnings);
    CurrencyRange {
        currency_id: raw.currency.clone(),
        min_quantity: raw.min_quantity,
        max_quantity: raw.max_quantity,
    }
}

fn normalize_item_range(
    raw: &RawItemRange,
    path: &str,
    warnings: &mut Vec<SchemaWarning>,
) -> ItemRange {
    record_extra_fields(&raw.extra, path, warnings);
    ItemRange {
        item_id: raw.item.clone(),
        min_quantity: raw.min_quantity,
        max_quantity: raw.max_quantity,
    }
}

fn normalize_weighted_drop(
    raw: &RawWeightedItemDrop,
    path: &str,
    warnings: &mut Vec<SchemaWarning>,
) -> WeightedItemDrop {
    record_extra_fields(&raw.extra, path, warnings);
    WeightedItemDrop {
        item_id: raw.item.clone(),
        min_quantity: raw.min_quantity,
        max_quantity: raw.max_quantity,
        weight: raw.weight,
    }
}

fn normalize_costs(raw: &RawCosts, path: &str, warnings: &mut Vec<SchemaWarning>) -> CostBundle {
    record_extra_fields(&raw.extra, path, warnings);
    CostBundle {
        items: raw
            .items
            .iter()
            .map(|i| normalize_item_qty(i, &format!("{path}.Items"), warnings))
            .collect(),
        currencies: raw
            .currencies
            .iter()
            .map(|c| normalize_currency_qty(c, &format!("{path}.Currencies"), warnings))
            .collect(),
    }
}

fn normalize_drop_pool(
    raw: &RawDropPool,
    path: &str,
    warnings: &mut Vec<SchemaWarning>,
) -> DropPool {
    record_extra_fields(&raw.extra, path, warnings);
    DropPool {
        fixed_items: raw
            .fixed_items
            .iter()
            .map(|i| normalize_item_range(i, &format!("{path}.FixedItems"), warnings))
            .collect(),
        item_tables: raw
            .item_tables
            .iter()
            .map(|tb| {
                record_extra_fields(&tb.extra, &format!("{path}.ItemTables"), warnings);
                DropTable {
                    chance: tb.chance,
                    table: tb
                        .table
                        .iter()
                        .map(|d| {
                            normalize_weighted_drop(
                                d,
                                &format!("{path}.ItemTables.Table"),
                                warnings,
                            )
                        })
                        .collect(),
                }
            })
            .collect(),
        fixed_currencies: raw
            .fixed_currencies
            .iter()
            .map(|c| normalize_currency_range(c, &format!("{path}.FixedCurrencies"), warnings))
            .collect(),
    }
}

fn normalize_combat_stats(
    raw: &RawCombatStatsBlock,
    path: &str,
    warnings: &mut Vec<SchemaWarning>,
) -> CombatStatsBlock {
    record_extra_fields(&raw.extra, path, warnings);
    let mut stats = BTreeMap::new();
    for s in &raw.stats {
        record_extra_fields(&s.extra, &format!("{path}.Stats"), warnings);
        *stats.entry(s.stat.clone()).or_insert(0.0) += s.value;
    }
    let mut power_ratings = BTreeMap::new();
    for pr in &raw.power_ratings {
        record_extra_fields(&pr.extra, &format!("{path}.PowerRatings"), warnings);
        *power_ratings.entry(pr.damage_type.clone()).or_insert(0.0) += pr.value;
    }
    let mut protection_ratings = BTreeMap::new();
    for pr in &raw.protection_ratings {
        record_extra_fields(&pr.extra, &format!("{path}.ProtectionRatings"), warnings);
        *protection_ratings
            .entry(pr.damage_type.clone())
            .or_insert(0.0) += pr.value;
    }
    CombatStatsBlock {
        stats,
        power_ratings,
        protection_ratings,
    }
}

fn normalize_attack_chance(
    raw: &RawAttackChance,
    path: &str,
    warnings: &mut Vec<SchemaWarning>,
) -> AttackChance {
    record_extra_fields(&raw.extra, path, warnings);
    AttackChance {
        attack_id: raw.attack.clone(),
        chance: raw.chance,
    }
}

fn build_entity_owner_map(
    entity_config: &HashMap<String, HashMap<String, serde_json::Value>>,
    entities: &[&str],
    field: &str,
) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for entity in entities {
        for id in extract_entity_config_ids(entity_config, entity, field) {
            map.insert(id, (*entity).to_string());
        }
    }
    map
}

fn build_all_entity_owner_map(
    entity_config: &HashMap<String, HashMap<String, serde_json::Value>>,
    field: &str,
) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut entities: Vec<&String> = entity_config.keys().collect();
    entities.sort();
    for entity in entities {
        for id in extract_entity_config_ids(entity_config, entity, field) {
            map.entry(id).or_insert_with(|| entity.clone());
        }
    }
    map
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::requirements::RequirementKind;

    fn req_level(skill_id: &str, level: u32, is_or: bool) -> Requirement {
        Requirement {
            is_or,
            kind: RequirementKind::Level {
                skill_id: skill_id.to_string(),
                level,
            },
        }
    }

    fn req_quest(quest_id: &str, is_or: bool) -> Requirement {
        Requirement {
            is_or,
            kind: RequirementKind::QuestComplete {
                quest_id: quest_id.to_string(),
            },
        }
    }

    #[test]
    fn effective_ranching_land_enclosure_and_upgrade_requirements_include_skill_category_and_display_gates()
     {
        let mut catalog = GameCatalog::default();
        let skill_gate = req_quest("MelvorBase:UnlockRanching", false);
        catalog.skills.insert(
            "MelvorBase:Ranching".to_string(),
            Skill {
                id: "MelvorBase:Ranching".to_string(),
                display_name: "Ranching".to_string(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![skill_gate.clone()],
            },
        );

        let cat_req = req_level("MelvorBase:Ranching", 15, true);
        let cat_disp_req = req_quest("MelvorBase:RanchingTier2", true);
        catalog.ranching_categories.insert(
            "MelvorBase:LargePenCategory".to_string(),
            RecipeCategory {
                id: "MelvorBase:LargePenCategory".to_string(),
                display_name: "Large Pens".to_string(),
                icon: String::new(),
                requirements: vec![cat_req.clone()],
                display_requirements: vec![cat_disp_req.clone()],
            },
        );

        let land_req = req_level("MelvorBase:Ranching", 10, true);
        let land_disp = req_quest("MelvorBase:MeadowQuest", true);
        let land = RanchingLand {
            id: "MelvorBase:Meadow".to_string(),
            display_name: "Meadow".to_string(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![land_req],
            display_requirements: vec![land_disp],
        };

        let enc_req = req_level("MelvorBase:Ranching", 20, true);
        let enc_disp = req_quest("MelvorBase:BarnQuest", true);
        let enclosure = RanchingEnclosure {
            id: "MelvorBase:Barn".to_string(),
            display_name: "Barn".to_string(),
            icon: String::new(),
            category: Some("MelvorBase:LargePenCategory".to_string()),
            animals: Vec::new(),
            animal_limit: 4,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![enc_req],
            display_requirements: vec![enc_disp],
        };

        let upg_req = req_level("MelvorBase:Ranching", 30, true);
        let upg_disp = req_quest("MelvorBase:FeederQuest", true);
        let upgrade = RanchingEnclosureUpgrade {
            id: "MelvorBase:AutoFeeder".to_string(),
            display_name: "Auto Feeder".to_string(),
            icon: String::new(),
            bonuses: Vec::new(),
            costs: CostBundle::default(),
            requirements: vec![upg_req],
            display_requirements: vec![upg_disp],
        };

        assert_eq!(
            catalog.effective_ranching_land_requirements(&land),
            vec![
                skill_gate.clone(),
                req_level("MelvorBase:Ranching", 10, false),
                req_quest("MelvorBase:MeadowQuest", false),
            ],
            "effective_ranching_land_requirements must merge skill, own, and display gates as separate AND groups"
        );

        assert_eq!(
            catalog.effective_ranching_enclosure_requirements(&enclosure),
            vec![
                skill_gate.clone(),
                req_level("MelvorBase:Ranching", 20, false),
                req_quest("MelvorBase:BarnQuest", false),
                req_level("MelvorBase:Ranching", 15, false),
                req_quest("MelvorBase:RanchingTier2", false),
            ],
            "effective_ranching_enclosure_requirements must merge skill, own, display, and category gates"
        );

        assert_eq!(
            catalog.effective_ranching_enclosure_upgrade_requirements(&upgrade),
            vec![
                skill_gate,
                req_level("MelvorBase:Ranching", 30, false),
                req_quest("MelvorBase:FeederQuest", false),
            ],
            "effective_ranching_enclosure_upgrade_requirements must merge skill, own, and display gates"
        );
    }

    #[test]
    fn effective_ranching_enclosure_requirements_without_category_or_skill_gate() {
        let catalog = GameCatalog::default();
        let enclosure = RanchingEnclosure {
            id: "MelvorBase:StarterPen".to_string(),
            display_name: "Starter Pen".to_string(),
            icon: String::new(),
            category: None,
            animals: Vec::new(),
            animal_limit: 2,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![req_level("MelvorBase:Ranching", 1, false)],
            display_requirements: Vec::new(),
        };

        assert_eq!(
            catalog.effective_ranching_enclosure_requirements(&enclosure),
            vec![req_level("MelvorBase:Ranching", 1, false)]
        );
    }
}
