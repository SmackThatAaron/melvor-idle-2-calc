use std::collections::{BTreeMap, BTreeSet, HashSet};

use mi2_data::availability::{
    DISABLED_EQUIPMENT_SLOTS, DISABLED_FARMING_CATEGORIES, DISABLED_PRAYER_SLOTS,
    DISABLED_SHOP_PURCHASES, Tier1FilterStats,
};
use mi2_data::requirements::{Requirement, append_condition_group};
use mi2_data::{CostBundle, CurrencyQty, GameCatalog, Item, ItemQty, SchemaWarning};
use mi2_pck::pck::GameFingerprint;
use mi2_sim::chain::ChainTarget;
use mi2_sim::passive::{BASE_GRAIN_MILL_INTERVAL_MS, PassiveTarget};
use mi2_sim::skills::SkillActionTarget;
use serde::{Deserialize, Serialize};

use crate::icon_protocol::resolve_icon_url;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SkillSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub category: Option<String>,
    pub is_combat: bool,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CurrencySummaryDto {
    pub id: String,
    pub display_name: String,
    pub display_name_short: String,
    pub icon_url: Option<String>,
    pub display_priority: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemRatingDto {
    pub label: String,
    pub value: f64,
    pub unit: String,
}

mod item_effects;
use mi2_data::statistic_inputs;

fn equipment_ratings(catalog: &GameCatalog, item: &Item) -> Vec<ItemRatingDto> {
    let Some(equipment) = &item.capabilities.equipment else {
        return Vec::new();
    };
    let mut ratings = Vec::new();
    for (id, &value) in &equipment.stats.stats {
        if value == 0.0 {
            continue;
        }
        let stat = catalog.combat_stats.get(id);
        let label = stat.map_or_else(
            || id.rsplit(':').next().unwrap_or(id).to_string(),
            |s| s.display_name.clone(),
        );
        let (value, unit) = if id == "MelvorBase:AttackInterval" {
            (value / 1000.0, "s")
        } else if stat.is_some_and(|s| s.is_percent) {
            (value * 100.0, "%")
        } else {
            (value, "")
        };
        ratings.push(ItemRatingDto {
            label,
            value,
            unit: unit.into(),
        });
    }
    for (label, table) in [
        ("Power", &equipment.stats.power_ratings),
        ("Protection", &equipment.stats.protection_ratings),
    ] {
        for (id, &value) in table {
            if value != 0.0 {
                let damage_type = id.rsplit(':').next().unwrap_or(id);
                ratings.push(ItemRatingDto {
                    label: format!("{damage_type} {label}"),
                    value,
                    unit: String::new(),
                });
            }
        }
    }
    ratings
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ItemSummaryDto {
    pub id: String,
    pub display_name: String,
    pub description: Option<String>,
    pub icon_url: Option<String>,
    pub sells_for: CurrencyQty,
    pub bank_tags: Vec<String>,
    pub is_consumable: bool,
    pub is_equipment: bool,
    pub is_toolbelt: bool,
    pub is_weapon: bool,
    pub is_food: bool,
    pub is_compost: bool,
    pub is_openable: bool,
    #[serde(default)]
    pub is_hunting_trap: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hunting_trap_type: Option<String>,
    #[serde(default)]
    pub is_fishing_bait: bool,
    pub equipment_slot_type: Option<String>,
    pub occupies_slots: Vec<String>,
    pub toolbelt_slot: Option<String>,
    pub weapon_type: Option<String>,
    pub damage_type: Option<String>,
    pub elements: Vec<String>,
    pub ammo_type: Option<String>,
    #[serde(default)]
    pub required_ammo_type: Option<String>,
    pub base_healing: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub food_scope: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub food_modifiers: Vec<mi2_data::ComponentModifier>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equipment_ratings: Vec<ItemRatingDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub equipment_effects: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub toolbelt_effects: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub special_attacks: Vec<String>,
    pub can_equip_quantity: bool,
    pub equipment_requirements: Vec<Requirement>,
    pub toolbelt_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EquipmentSlotSummaryDto {
    pub id: String,
    pub display_name: String,
    pub fits_type: String,
    pub unlock_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EquipmentSetBonusSummaryDto {
    pub id: String,
    pub display_name: String,
    pub items: Vec<String>,
    pub tier_counts: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolbeltSlotSummaryDto {
    pub id: String,
    pub display_name: String,
    pub skill_id: Option<String>,
    pub fits_type: String,
    pub unlock_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecipeSummaryDto {
    pub id: String,
    pub skill_id: String,
    pub kind: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub category: Option<String>,
    pub target: ChainTarget,
    pub product_item_ids: Vec<String>,
    pub ingredient_item_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ingredients: Vec<ItemQty>,
    pub base_experience: f64,
    pub base_interval: f64,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnemySummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub levels: BTreeMap<String, u32>,
    pub damage_type: Option<String>,
    pub element: Option<String>,
    pub area_ids: Vec<String>,
    pub drop_item_ids: Vec<String>,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CombatAreaSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub category: String,
    pub difficulty: Option<String>,
    pub darkness: i64,
    pub enemies: Vec<String>,
    pub unlock_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DungeonSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub category: String,
    pub difficulty: Option<String>,
    pub darkness: i64,
    pub wave_count: usize,
    pub enemy_ids: Vec<String>,
    pub reward_item_ids: Vec<String>,
    pub unlock_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlayerMasterSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub areas: Vec<String>,
    pub enemy_ids: Vec<String>,
    pub base_task_length: u32,
    pub reroll_cost: CurrencyQty,
    pub block_slot_count: usize,
    #[serde(default)]
    pub block_slot_requirements: Vec<Vec<Requirement>>,
    pub block_cost: CurrencyQty,
    pub reward_currency: String,
    pub unlock_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShopCategorySummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub skill_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShopPurchaseSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub description: Option<String>,
    pub category_id: Option<String>,
    pub subcategory_id: String,
    pub costs: CostBundle,
    pub default_buy_limit: i64,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuestSummaryDto {
    pub id: String,
    pub display_name: String,
    pub category: Option<String>,
    pub step_count: usize,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PetSummaryDto {
    pub id: String,
    pub display_name: String,
    pub skill_id: Option<String>,
    pub icon_url: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MasteryGuildRankSummaryDto {
    pub id: String,
    pub skill_id: Option<String>,
    pub display_name: String,
    pub point_percent_required: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MasteryGuildBonusSummaryDto {
    pub id: String,
    pub skill_id: Option<String>,
    pub display_name: String,
    pub custom_description: Option<String>,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FishingLocationSummaryDto {
    pub id: String,
    pub display_name: String,
    pub priority_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArtisanRewardModeSummaryDto {
    pub id: String,
    pub skill_id: String,
    pub display_name: String,
    pub allowed_categories: Vec<String>,
    pub disallowed_categories: Vec<String>,
    pub unlock_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HuntingAnimalSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub location: String,
    pub log_to_journal: bool,
    pub preferred_bait: Option<String>,
    pub trap_type: Option<String>,
    pub enable_trapless: bool,
    #[serde(default)]
    pub trapless_requirements: Vec<Requirement>,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgilityTechniqueSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub level_cap: u32,
    pub unlock_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgilityCoursePathSummaryDto {
    pub id: String,
    pub display_name: String,
    pub obstacles: Vec<String>,
    pub base_experience: f64,
    pub base_technique_experience: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgilityCourseSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub location: String,
    pub paths: Vec<AgilityCoursePathSummaryDto>,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgilityObstacleSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub technique: Option<String>,
    pub difficulty: f64,
    pub damage: f64,
    pub is_trap: bool,
    pub has_shortcut: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AstrologyConstellationSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub minor_nodes: Vec<String>,
    pub major_nodes: Vec<String>,
    pub minor_node_unlock_knowledge: Vec<i64>,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AstrologyNodeSummaryDto {
    pub id: String,
    pub display_name: String,
    pub node_type: String,
    pub description: Option<String>,
    pub unlock_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AstrologyBonusEventSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub charges: i64,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RareBonusEventSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub skill_id: Option<String>,
    pub charges: i64,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThievingUnlockSummaryDto {
    pub id: String,
    pub display_name: String,
    pub linked_shop_purchase: Option<String>,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FarmingCategorySummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub can_water: bool,
    pub can_compost: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FarmingPlotSummaryDto {
    pub id: String,
    pub display_name: String,
    pub category: String,
    pub costs: CostBundle,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RanchingLandSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub costs: CostBundle,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RanchingEnclosureSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub animals: Vec<String>,
    pub animal_limit: u32,
    pub costs: CostBundle,
    pub upgrades_to: Option<String>,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RanchingUpgradeSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub costs: CostBundle,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RanchingAnimalSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub base_variant: Option<String>,
    pub variants: Vec<String>,
    pub products: Vec<ItemQty>,
    #[serde(default)]
    pub eats: Vec<ItemQty>,
    #[serde(default)]
    pub treats: Vec<mi2_data::RanchingTreat>,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RanchingVariantSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub has_global_bonuses: bool,
    pub requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DaySegmentSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub start_time: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherTypeSummaryDto {
    pub id: String,
    pub display_name: String,
    pub weight: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrayerSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub fits_in_slot: String,
    pub cost: CurrencyQty,
    pub unlock_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PrayerSlotSummaryDto {
    pub id: String,
    pub fits_type: String,
    pub unlock_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MagicSpellSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub book: String,
    pub element: String,
    pub rune_costs: Vec<ItemQty>,
    pub unlock_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImbuementSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub element: String,
    pub rune_costs: Vec<ItemQty>,
    pub unlock_requirements: Vec<Requirement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttackStanceSummaryDto {
    pub id: String,
    pub display_name: String,
    pub icon_url: Option<String>,
    pub combat_style: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WeaponTypeSummaryDto {
    pub id: String,
    pub display_name: String,
    pub stances: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CatalogIndexDto {
    /// Existing stacks whose size cannot affect acquisition or equipment.
    #[serde(default)]
    pub planner_output_only: BTreeSet<String>,
    /// Absent for unknown rules. Clients then retain every saved counter.
    #[serde(default)]
    pub statistic_inputs: Option<statistic_inputs::StatisticInputs>,
    pub namespace: String,
    pub fingerprint: Option<GameFingerprint>,
    pub skills: Vec<SkillSummaryDto>,
    pub currencies: Vec<CurrencySummaryDto>,
    pub items: Vec<ItemSummaryDto>,
    pub equipment_slots: Vec<EquipmentSlotSummaryDto>,
    pub equipment_set_bonuses: Vec<EquipmentSetBonusSummaryDto>,
    pub toolbelt_slots: Vec<ToolbeltSlotSummaryDto>,
    pub recipes: Vec<RecipeSummaryDto>,
    pub enemies: Vec<EnemySummaryDto>,
    pub combat_areas: Vec<CombatAreaSummaryDto>,
    pub dungeons: Vec<DungeonSummaryDto>,
    pub slayer_masters: Vec<SlayerMasterSummaryDto>,
    pub shop_categories: Vec<ShopCategorySummaryDto>,
    pub shop_purchases: Vec<ShopPurchaseSummaryDto>,
    pub quests: Vec<QuestSummaryDto>,
    pub pets: Vec<PetSummaryDto>,
    pub mastery_guild_ranks: Vec<MasteryGuildRankSummaryDto>,
    pub mastery_guild_bonuses: Vec<MasteryGuildBonusSummaryDto>,
    #[serde(default)]
    pub fishing_locations: Vec<FishingLocationSummaryDto>,
    #[serde(default)]
    pub fishing_priority_items: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub artisan_reward_modes: Vec<ArtisanRewardModeSummaryDto>,
    pub hunting_animals: Vec<HuntingAnimalSummaryDto>,
    pub agility_techniques: Vec<AgilityTechniqueSummaryDto>,
    pub agility_courses: Vec<AgilityCourseSummaryDto>,
    pub agility_obstacles: Vec<AgilityObstacleSummaryDto>,
    pub astrology_constellations: Vec<AstrologyConstellationSummaryDto>,
    pub astrology_nodes: Vec<AstrologyNodeSummaryDto>,
    #[serde(default)]
    pub astrology_bonuses_events: Vec<AstrologyBonusEventSummaryDto>,
    #[serde(default)]
    pub rare_bonuses_events: Vec<RareBonusEventSummaryDto>,
    pub thieving_distractions: Vec<ThievingUnlockSummaryDto>,
    pub thieving_heist_bonuses: Vec<ThievingUnlockSummaryDto>,
    pub farming_categories: Vec<FarmingCategorySummaryDto>,
    pub farming_plots: Vec<FarmingPlotSummaryDto>,
    pub ranching_lands: Vec<RanchingLandSummaryDto>,
    pub ranching_enclosures: Vec<RanchingEnclosureSummaryDto>,
    pub ranching_enclosure_upgrades: Vec<RanchingUpgradeSummaryDto>,
    pub ranching_animals: Vec<RanchingAnimalSummaryDto>,
    pub ranching_animal_variants: Vec<RanchingVariantSummaryDto>,
    pub day_segments: Vec<DaySegmentSummaryDto>,
    pub weather_types: Vec<WeatherTypeSummaryDto>,
    pub prayers: Vec<PrayerSummaryDto>,
    pub prayer_slots: Vec<PrayerSlotSummaryDto>,
    pub magic_spells: Vec<MagicSpellSummaryDto>,
    pub imbuements: Vec<ImbuementSummaryDto>,
    pub attack_stances: Vec<AttackStanceSummaryDto>,
    pub weapon_types: Vec<WeaponTypeSummaryDto>,
    pub icon_urls: BTreeMap<String, String>,
    pub unmodeled_schema_warnings: Vec<SchemaWarning>,
    pub tier1_stats: Tier1FilterStats,
}

fn is_disabled_equipment_slot(slot_id: &str) -> bool {
    DISABLED_EQUIPMENT_SLOTS.contains(&slot_id) || DISABLED_PRAYER_SLOTS.contains(&slot_id)
}

fn is_disabled_prayer_slot(slot_id: &str) -> bool {
    DISABLED_PRAYER_SLOTS.contains(&slot_id)
}

fn is_disabled_farming_category(cat_id: &str) -> bool {
    DISABLED_FARMING_CATEGORIES.contains(&cat_id)
}

fn is_disabled_shop_purchase(purchase_id: &str) -> bool {
    DISABLED_SHOP_PURCHASES.contains(&purchase_id)
}

fn is_consumable_item(item: &Item) -> bool {
    if item.capabilities.food.is_some()
        || item.capabilities.fishing_bait.is_some()
        || item.capabilities.hunting_trap.is_some()
        || item.capabilities.compost.is_some()
        || item.capabilities.bury.is_some()
    {
        return true;
    }
    if let Some(eq) = &item.capabilities.equipment
        && (eq.can_equip_quantity || eq.ammo_type.is_some() || !eq.consumes_on.is_empty())
    {
        return true;
    }
    if let Some(tb) = &item.capabilities.toolbelt
        && (tb.can_equip_quantity || !tb.consumes_on.is_empty())
    {
        return true;
    }
    item.bank_tags.iter().any(|t| {
        t.bank_tag.contains("Potion")
            || t.bank_tag.contains("Rune")
            || t.bank_tag.contains("Food")
            || t.bank_tag.contains("Consumable")
    })
}

fn dedup_sorted(items: impl IntoIterator<Item = String>) -> Vec<String> {
    items
        .into_iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn dedup_preserve_order(items: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in items {
        if seen.insert(item.clone()) {
            out.push(item);
        }
    }
    out
}

fn planner_output_only(c: &GameCatalog) -> BTreeSet<String> {
    // Keep a negative dependency on every possible input, including sources
    // that are currently locked. A newly owned item must still invalidate.
    let mut ids: BTreeSet<_> = c
        .items
        .values()
        .filter(|i| {
            i.capabilities == Default::default() && !i.bank_tags.iter().any(|t| t.is_ingredient)
        })
        .map(|i| i.id.clone())
        .collect();
    let mut costs = |bundle: &CostBundle| {
        for i in &bundle.items {
            ids.remove(&i.item_id);
        }
    };
    for r in c.artisan_recipes.values() {
        costs(&r.ingredients);
    }
    for r in c.cooking_recipes.values() {
        costs(&r.ingredients);
    }
    for r in c.herblore_recipes.values() {
        costs(&r.ingredients);
    }
    for r in c.firemaking_recipes.values() {
        costs(&r.ingredients);
    }
    for r in c.farming_plots.values() {
        costs(&r.costs);
    }
    for r in c.farming_recipes.values() {
        costs(&r.ingredients);
        costs(&r.automation_costs);
    }
    for r in c.grain_mill_recipes.values() {
        costs(&r.ingredients);
    }
    for r in c.ranching_lands.values() {
        costs(&r.costs);
    }
    for r in c.ranching_enclosures.values() {
        costs(&r.costs);
    }
    for r in c.ranching_enclosure_upgrades.values() {
        costs(&r.costs);
    }
    for r in c.ranching_animals.values() {
        costs(&r.purchase_costs);
    }
    for r in c.shop_purchases.values() {
        costs(&r.costs);
    }
    for r in c.item_upgrades.values() {
        costs(&r.costs);
    }
    for bundle in c
        .agility_courses
        .values()
        .filter_map(|r| r.entry_cost.as_ref())
        .chain(
            c.agility_obstacles
                .values()
                .filter_map(|r| r.shortcut_costs.as_ref()),
        )
    {
        costs(bundle);
    }
    for id in c
        .hunting_animals
        .values()
        .filter_map(|a| a.preferred_bait.as_ref())
    {
        ids.remove(id);
    }
    for r in c.ranching_animals.values() {
        for i in &r.eats {
            ids.remove(&i.item_id);
        }
        for i in &r.treats {
            ids.remove(&i.item_id);
        }
    }
    for i in c
        .magic_spells
        .values()
        .flat_map(|r| &r.rune_costs)
        .chain(c.imbuements.values().flat_map(|r| &r.rune_costs))
    {
        ids.remove(&i.item_id);
    }
    for id in c.item_upgrades.values().flat_map(|r| &r.root_items) {
        ids.remove(id);
    }
    for i in c
        .quests
        .values()
        .flat_map(|q| &q.steps)
        .flat_map(|s| &s.tasks)
        .flat_map(|t| &t.cost_items)
    {
        ids.remove(&i.item_id);
    }
    ids
}

/// Builds a lightweight, UI-ready, strictly Tier-1-clean [`CatalogIndexDto`] from `catalog`.
///
/// Guarantees zero Tier-1 stripped entries (`FiremakingBonfire`, `ShopPurchase:UnlockBonfire`,
/// `MelvorBase:Distillery`, `MelvorBase:RingSlot2`, `MelvorBase:UniqueCombatSlot`) and zero
/// `missing_artwork.png` icon URLs are emitted, while preserving live Early Access entries
/// (such as `AutoEat2` / `AutoEat3`) with `icon_url: None` when their icon uses placeholder art.
pub fn build_catalog_index(
    catalog: &GameCatalog,
    fingerprint: Option<GameFingerprint>,
) -> CatalogIndexDto {
    let icon = |res_path: &str| resolve_icon_url(&catalog.icon_manifest, res_path);

    let mut icon_urls = BTreeMap::new();
    for res_path in catalog.icon_manifest.keys() {
        if let Some(url) = resolve_icon_url(&catalog.icon_manifest, res_path) {
            icon_urls.insert(res_path.clone(), url);
        }
    }

    let mut skills: Vec<_> = catalog
        .skills
        .values()
        .map(|s| SkillSummaryDto {
            id: s.id.clone(),
            display_name: s.display_name.clone(),
            icon_url: icon(&s.icon),
            category: s.category.clone(),
            is_combat: s.is_combat,
            requirements: s.requirements.clone(),
        })
        .collect();
    skills.sort_by_key(|s| {
        catalog
            .skill_sidebar_order
            .iter()
            .position(|id| id == &s.id)
            .unwrap_or(usize::MAX)
    });

    let mut currencies: Vec<CurrencySummaryDto> = catalog
        .currencies
        .values()
        .map(|c| CurrencySummaryDto {
            id: c.id.clone(),
            display_name: c.display_name.clone(),
            display_name_short: c.display_name_short.clone(),
            icon_url: icon(&c.icon),
            display_priority: c.display_priority,
        })
        .collect();
    currencies.sort_by(|a, b| {
        a.display_priority
            .cmp(&b.display_priority)
            .then_with(|| a.id.cmp(&b.id))
    });

    let items = catalog
        .items
        .values()
        .map(|it| {
            let eq = it.capabilities.equipment.as_ref();
            let tb = it.capabilities.toolbelt.as_ref();
            let wp = it.capabilities.weapon.as_ref();
            let fd = it.capabilities.food.as_ref();
            ItemSummaryDto {
                id: it.id.clone(),
                display_name: it.display_name.clone(),
                description: it.description.clone(),
                icon_url: icon(&it.icon),
                sells_for: it.sells_for.clone(),
                bank_tags: it.bank_tags.iter().map(|t| t.bank_tag.clone()).collect(),
                is_consumable: is_consumable_item(it),
                is_equipment: eq.is_some(),
                is_toolbelt: tb.is_some(),
                is_weapon: wp.is_some(),
                is_food: fd.is_some(),
                is_compost: it.capabilities.compost.is_some(),
                is_openable: it.capabilities.openable.is_some(),
                is_hunting_trap: it.capabilities.hunting_trap.is_some(),
                hunting_trap_type: it
                    .capabilities
                    .hunting_trap
                    .as_ref()
                    .map(|t| t.trap_type.clone()),
                is_fishing_bait: it.capabilities.fishing_bait.is_some(),
                equipment_slot_type: eq.map(|e| e.equipment_type.clone()),
                occupies_slots: eq
                    .map(|e| {
                        e.occupies_slots
                            .iter()
                            .filter(|s| !is_disabled_equipment_slot(s))
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default(),
                toolbelt_slot: tb.map(|t| t.fits_in_slot.clone()),
                weapon_type: wp.map(|w| w.weapon_type.clone()),
                damage_type: wp.map(|w| w.damage_type.clone()),
                elements: wp.map(|w| w.elements.clone()).unwrap_or_default(),
                ammo_type: eq.and_then(|e| e.ammo_type.clone()),
                required_ammo_type: wp.and_then(|w| w.required_ammo_type.clone()),
                base_healing: fd.map(|f| f.base_healing),
                food_scope: fd
                    .and_then(|f| f.bonuses_component.as_ref())
                    .map(|c| c.entity.clone()),
                food_modifiers: fd
                    .and_then(|f| f.bonuses.as_ref())
                    .map(|bundle| bundle.component.clone())
                    .unwrap_or_default(),
                equipment_ratings: equipment_ratings(catalog, it),
                equipment_effects: eq
                    .map(|e| item_effects::effects(catalog, e.bonuses.as_ref(), &e.consumes_on))
                    .unwrap_or_default(),
                toolbelt_effects: tb
                    .map(|t| item_effects::effects(catalog, t.bonuses.as_ref(), &t.consumes_on))
                    .unwrap_or_default(),
                special_attacks: eq
                    .into_iter()
                    .flat_map(|e| &e.attacks)
                    .map(|attack| item_effects::attack(catalog, attack))
                    .collect(),
                can_equip_quantity: eq.is_some_and(|e| e.can_equip_quantity)
                    || tb.is_some_and(|t| t.can_equip_quantity),
                equipment_requirements: eq.map(|e| e.requirements.clone()).unwrap_or_default(),
                toolbelt_requirements: tb.map(|t| t.requirements.clone()).unwrap_or_default(),
            }
        })
        .collect();

    let equipment_slots = catalog
        .equipment_slots
        .values()
        .filter(|s| !is_disabled_equipment_slot(&s.id))
        .map(|s| EquipmentSlotSummaryDto {
            id: s.id.clone(),
            display_name: s.display_name.clone(),
            fits_type: s.fits_type.clone(),
            unlock_requirements: s.unlock_requirements.clone(),
        })
        .collect();

    let equipment_set_bonuses = catalog
        .equipment_set_bonuses
        .values()
        .map(|sb| EquipmentSetBonusSummaryDto {
            id: sb.id.clone(),
            display_name: sb.display_name.clone(),
            items: sb.items.clone(),
            tier_counts: sb.bonuses.iter().map(|t| t.item_count).collect(),
        })
        .collect();

    let toolbelt_slots = catalog
        .toolbelt_slots
        .values()
        .map(|s| ToolbeltSlotSummaryDto {
            id: s.id.clone(),
            display_name: s.display_name.clone(),
            skill_id: s.skill_id.clone(),
            fits_type: s.fits_type.clone(),
            unlock_requirements: s.unlock_requirements.clone(),
        })
        .collect();

    // Unified searchable recipe index across all live skills (never FiremakingBonfire or Distillery!)
    let mut recipes = Vec::new();
    for r in catalog.woodcutting_recipes.values() {
        let mut products = vec![r.product.item_id.clone()];
        products.extend(r.random_products_per_hit.iter().map(|p| p.item_id.clone()));
        products.extend(r.random_products_per_cut.iter().map(|p| p.item_id.clone()));
        recipes.push(RecipeSummaryDto {
            id: r.id.clone(),
            skill_id: "MelvorBase:Woodcutting".to_string(),
            kind: "woodcutting".to_string(),
            display_name: r.display_name.clone(),
            icon_url: icon(&r.icon),
            category: r.category.clone(),
            target: ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
                recipe_id: r.id.clone(),
            }),
            product_item_ids: dedup_preserve_order(products),
            ingredient_item_ids: Vec::new(),
            ingredients: Vec::new(),
            base_experience: r.base_experience,
            base_interval: r.base_interval,
            requirements: catalog.effective_woodcutting_recipe_requirements(r),
        });
    }

    for r in catalog.mining_recipes.values() {
        let mut products = vec![r.product.item_id.clone()];
        products.extend(r.random_products_per_hit.iter().map(|p| p.item_id.clone()));
        if let Some(b) = &r.bar_item {
            products.push(b.clone());
        }
        if let Some(s) = &r.stone_item {
            products.push(s.clone());
        }
        if let Some(e) = &r.essence_item {
            products.push(e.clone());
        }
        recipes.push(RecipeSummaryDto {
            id: r.id.clone(),
            skill_id: "MelvorBase:Mining".to_string(),
            kind: "mining".to_string(),
            display_name: r.display_name.clone(),
            icon_url: icon(&r.icon),
            category: r.category.clone(),
            target: ChainTarget::SkillAction(SkillActionTarget::Mining {
                recipe_id: r.id.clone(),
            }),
            product_item_ids: dedup_preserve_order(products),
            ingredient_item_ids: Vec::new(),
            ingredients: Vec::new(),
            base_experience: r.base_experience,
            base_interval: r.base_interval,
            requirements: catalog.effective_mining_recipe_requirements(r),
        });
    }

    for r in catalog.fishing_recipes.values() {
        let mut products: Vec<String> = r
            .random_products
            .iter()
            .map(|p| p.item_id.clone())
            .chain(r.special_products.iter().map(|p| p.item_id.clone()))
            .collect();
        if let Some(j) = &r.junk_item
            && r.fish_chance.is_finite()
            && r.fish_chance < 1.0
            && catalog.items.contains_key(j)
        {
            products.push(j.clone());
        }
        recipes.push(RecipeSummaryDto {
            id: r.id.clone(),
            skill_id: "MelvorBase:Fishing".to_string(),
            kind: "fishing".to_string(),
            display_name: r.display_name.clone(),
            icon_url: icon(&r.icon),
            category: Some(r.location.clone()),
            target: ChainTarget::SkillAction(SkillActionTarget::Fishing {
                recipe_id: r.id.clone(),
                priority_product_id: None,
            }),
            product_item_ids: dedup_preserve_order(products),
            ingredient_item_ids: Vec::new(),
            ingredients: Vec::new(),
            base_experience: r.base_experience,
            base_interval: (r.base_min_interval + r.base_max_interval) * 0.5,
            requirements: catalog.effective_fishing_recipe_requirements(r),
        });
    }

    for r in catalog.artisan_recipes.values() {
        recipes.push(RecipeSummaryDto {
            id: r.id.clone(),
            skill_id: r.skill_id.clone(),
            kind: "artisan".to_string(),
            display_name: r.display_name.clone(),
            icon_url: icon(&r.icon),
            category: r.category.clone(),
            target: ChainTarget::SkillAction(SkillActionTarget::Artisan {
                skill_id: r.skill_id.clone(),
                recipe_id: r.id.clone(),
                alternative_reward_mode_id: None,
            }),
            product_item_ids: dedup_preserve_order(
                r.possible_products()
                    .filter(|p| p.quantity > 0)
                    .map(|p| p.item_id.clone()),
            ),
            ingredient_item_ids: dedup_sorted(
                r.ingredients.items.iter().map(|i| i.item_id.clone()),
            ),
            ingredients: r.ingredients.items.clone(),
            base_experience: r.base_experience,
            base_interval: r.base_interval * r.steps.max(1) as f64,
            requirements: catalog.effective_artisan_recipe_requirements(r),
        });
    }

    for r in catalog.cooking_recipes.values() {
        recipes.push(RecipeSummaryDto {
            id: r.id.clone(),
            skill_id: "MelvorBase:Cooking".to_string(),
            kind: "cooking".to_string(),
            display_name: r.display_name.clone(),
            icon_url: icon(&r.icon),
            category: r.category.clone(),
            target: ChainTarget::SkillAction(SkillActionTarget::Cooking {
                recipe_id: r.id.clone(),
            }),
            product_item_ids: dedup_preserve_order(r.products.iter().map(|p| p.item_id.clone())),
            ingredient_item_ids: dedup_sorted(
                r.ingredients.items.iter().map(|i| i.item_id.clone()),
            ),
            ingredients: r.ingredients.items.clone(),
            base_experience: r.base_experience,
            base_interval: r.base_interval,
            requirements: catalog.effective_cooking_recipe_requirements(r),
        });
    }

    for r in catalog.herblore_recipes.values() {
        recipes.push(RecipeSummaryDto {
            id: r.id.clone(),
            skill_id: "MelvorBase:Herblore".to_string(),
            kind: "herblore".to_string(),
            display_name: r.display_name.clone(),
            icon_url: icon(&r.icon),
            category: r.category.clone(),
            target: ChainTarget::SkillAction(SkillActionTarget::Herblore {
                recipe_id: r.id.clone(),
            }),
            product_item_ids: dedup_preserve_order(r.products.iter().map(|p| p.item_id.clone())),
            ingredient_item_ids: dedup_sorted(
                r.ingredients.items.iter().map(|i| i.item_id.clone()),
            ),
            ingredients: r.ingredients.items.clone(),
            base_experience: r.base_experience,
            base_interval: r.base_preparing_interval
                + r.base_heating_interval
                + r.base_stirring_interval
                + r.base_bottling_interval,
            requirements: catalog.effective_herblore_recipe_requirements(r),
        });
    }

    // Strictly live firemaking recipes only (never firemaking_bonfires).
    for r in catalog.firemaking_recipes.values() {
        recipes.push(RecipeSummaryDto {
            id: r.id.clone(),
            skill_id: "MelvorBase:Firemaking".to_string(),
            kind: "firemaking".to_string(),
            display_name: r.display_name.clone(),
            icon_url: icon(&r.icon),
            category: r.category.clone(),
            target: ChainTarget::SkillAction(SkillActionTarget::Firemaking {
                recipe_id: r.id.clone(),
            }),
            product_item_ids: dedup_preserve_order(r.products.iter().map(|p| p.item_id.clone())),
            ingredient_item_ids: dedup_sorted(
                r.ingredients.items.iter().map(|i| i.item_id.clone()),
            ),
            ingredients: r.ingredients.items.clone(),
            base_experience: r.base_experience,
            base_interval: r.base_interval,
            requirements: catalog.effective_firemaking_recipe_requirements(r),
        });
    }

    for a in catalog.hunting_animals.values() {
        let products = a
            .products
            .iter()
            .chain(a.surveying_products.iter())
            .map(|p| p.item_id.clone());
        let avg_steps = (a.base_min_tracking_steps + a.base_max_tracking_steps) as f64 * 0.5;
        let avg_track = (a.base_min_track_interval + a.base_max_track_interval) * 0.5;
        let avg_trap = (a.base_min_trap_interval + a.base_max_trap_interval) * 0.5;
        recipes.push(RecipeSummaryDto {
            id: a.id.clone(),
            skill_id: "MelvorBase:Hunting".to_string(),
            kind: "hunting".to_string(),
            display_name: a.display_name.clone(),
            icon_url: icon(&a.icon),
            category: Some(a.location.clone()),
            target: ChainTarget::SkillAction(SkillActionTarget::Hunting {
                animal_id: a.id.clone(),
            }),
            product_item_ids: dedup_preserve_order(products),
            ingredient_item_ids: Vec::new(),
            ingredients: Vec::new(),
            base_experience: a.base_experience,
            base_interval: avg_steps * avg_track + avg_trap,
            requirements: catalog.effective_hunting_animal_requirements(a),
        });
    }

    for c in catalog.agility_courses.values() {
        let multi_path = c.paths.len() > 1;
        let eff_reqs = catalog.effective_agility_course_requirements(c);
        let ingredients = dedup_sorted(
            c.entry_cost
                .iter()
                .flat_map(|ec| ec.items.iter().map(|i| i.item_id.clone())),
        );
        let ingredient_qtys: Vec<ItemQty> = c
            .entry_cost
            .iter()
            .flat_map(|ec| ec.items.iter().cloned())
            .collect();
        for path_id in &c.paths {
            let path_obj = catalog.agility_course_paths.get(path_id);
            let path_name = path_obj
                .map(|p| p.display_name.as_str())
                .unwrap_or(path_id.as_str());
            let base_experience = path_obj.map_or(0.0, |p| p.base_experience);
            let base_interval: f64 = path_obj.map_or(0.0, |p| {
                p.obstacles
                    .iter()
                    .filter_map(|oid| catalog.agility_obstacles.get(oid))
                    .map(|o| o.base_interval)
                    .sum()
            });
            let mut products: Vec<String> = c
                .completion_rewards
                .iter()
                .flat_map(|cr| cr.items.iter().map(|i| i.item_id.clone()))
                .collect();
            if let Some(p) = path_obj {
                products.extend(p.random_obstacle_products.iter().map(|i| i.item_id.clone()));
            }
            let id = if multi_path {
                format!("{}::{}", c.id, path_id)
            } else {
                c.id.clone()
            };
            let display_name = if multi_path {
                format!("{} ({})", c.display_name, path_name)
            } else {
                c.display_name.clone()
            };
            recipes.push(RecipeSummaryDto {
                id,
                skill_id: "MelvorBase:Agility".to_string(),
                kind: "agility".to_string(),
                display_name,
                icon_url: icon(&c.icon),
                category: Some(c.location.clone()),
                target: ChainTarget::SkillAction(SkillActionTarget::Agility {
                    course_id: c.id.clone(),
                    path_id: path_id.clone(),
                }),
                product_item_ids: dedup_preserve_order(products),
                ingredient_item_ids: ingredients.clone(),
                ingredients: ingredient_qtys.clone(),
                base_experience,
                base_interval,
                requirements: eff_reqs.clone(),
            });
        }
    }

    for r in catalog.thieving_recipes.values() {
        let products = r
            .common_drop_table
            .iter()
            .chain(r.rare_drop_table.iter())
            .chain(r.completion_drop_table.iter())
            .map(|d| d.item_id.clone());
        recipes.push(RecipeSummaryDto {
            id: r.id.clone(),
            skill_id: "MelvorBase:Thieving".to_string(),
            kind: "thieving".to_string(),
            display_name: r.display_name.clone(),
            icon_url: icon(&r.icon),
            category: Some(r.category.clone()),
            target: ChainTarget::SkillAction(SkillActionTarget::Thieving {
                recipe_id: r.id.clone(),
            }),
            product_item_ids: dedup_preserve_order(products),
            ingredient_item_ids: Vec::new(),
            ingredients: Vec::new(),
            base_experience: r.base_experience,
            base_interval: r.base_interval * r.stages.max(1) as f64,
            requirements: catalog.effective_thieving_recipe_requirements(r),
        });
    }

    for c in catalog.astrology_constellations.values() {
        recipes.push(RecipeSummaryDto {
            id: c.id.clone(),
            skill_id: "MelvorBase:Astrology".to_string(),
            kind: "astrology".to_string(),
            display_name: c.display_name.clone(),
            icon_url: icon(&c.icon),
            category: None,
            target: ChainTarget::SkillAction(SkillActionTarget::Astrology {
                constellation_id: c.id.clone(),
            }),
            product_item_ids: Vec::new(),
            ingredient_item_ids: Vec::new(),
            ingredients: Vec::new(),
            base_experience: c.base_experience,
            base_interval: c.base_interval,
            requirements: catalog.effective_astrology_constellation_requirements(c),
        });
    }

    for r in catalog.farming_recipes.values() {
        if is_disabled_farming_category(&r.category) {
            continue;
        }
        recipes.push(RecipeSummaryDto {
            id: r.id.clone(),
            skill_id: "MelvorBase:Farming".to_string(),
            kind: "farming".to_string(),
            display_name: r.display_name.clone(),
            icon_url: icon(&r.icon),
            category: Some(r.category.clone()),
            target: ChainTarget::Passive(PassiveTarget::Farming {
                recipe_id: r.id.clone(),
            }),
            product_item_ids: if r.product.quantity > 0
                && catalog.items.contains_key(&r.product.item_id)
            {
                vec![r.product.item_id.clone()]
            } else {
                Vec::new()
            },
            ingredient_item_ids: dedup_sorted(
                r.ingredients.items.iter().map(|i| i.item_id.clone()),
            ),
            ingredients: r.ingredients.items.clone(),
            base_experience: r.base_experience,
            base_interval: r.base_interval,
            requirements: catalog.effective_farming_recipe_requirements(r),
        });
    }

    for r in catalog.grain_mill_recipes.values() {
        recipes.push(RecipeSummaryDto {
            id: r.id.clone(),
            skill_id: "MelvorBase:Farming".to_string(),
            kind: "grain_mill".to_string(),
            display_name: r.display_name.clone(),
            icon_url: icon(&r.icon),
            category: r.category.clone(),
            target: ChainTarget::Passive(PassiveTarget::GrainMill {
                recipe_id: r.id.clone(),
            }),
            product_item_ids: if r.product.quantity > 0
                && catalog.items.contains_key(&r.product.item_id)
            {
                vec![r.product.item_id.clone()]
            } else {
                Vec::new()
            },
            ingredient_item_ids: dedup_sorted(
                r.ingredients.items.iter().map(|i| i.item_id.clone()),
            ),
            ingredients: r.ingredients.items.clone(),
            base_experience: r.base_experience,
            base_interval: BASE_GRAIN_MILL_INTERVAL_MS,
            requirements: catalog.effective_grain_mill_recipe_requirements(r),
        });
    }

    for a in catalog.ranching_animals.values() {
        recipes.push(RecipeSummaryDto {
            id: a.id.clone(),
            skill_id: "MelvorBase:Ranching".to_string(),
            kind: "ranching".to_string(),
            display_name: a.display_name.clone(),
            icon_url: icon(&a.icon),
            category: None,
            target: ChainTarget::Passive(PassiveTarget::Ranching {
                animal_id: a.id.clone(),
                target_item_id: None,
            }),
            product_item_ids: dedup_preserve_order(a.products.iter().map(|p| p.item_id.clone())),
            ingredient_item_ids: dedup_sorted(a.eats.iter().map(|e| e.item_id.clone())),
            ingredients: a.eats.clone(),
            base_experience: a.base_experience,
            base_interval: a.product_interval,
            requirements: catalog.effective_ranching_animal_requirements(a),
        });
    }

    // Combat areas -> Enemy reverse map
    let mut enemy_to_areas: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for area in catalog.combat_areas.values() {
        for eid in &area.enemies {
            enemy_to_areas
                .entry(eid.clone())
                .or_default()
                .insert(area.id.clone());
        }
    }

    let enemies = catalog
        .enemies
        .values()
        .map(|e| EnemySummaryDto {
            id: e.id.clone(),
            display_name: e.display_name.clone(),
            icon_url: icon(&e.icon),
            levels: e.levels.clone(),
            damage_type: e.damage_type.clone(),
            element: e.element.clone(),
            area_ids: enemy_to_areas
                .get(&e.id)
                .map(|s| s.iter().cloned().collect())
                .unwrap_or_default(),
            drop_item_ids: dedup_sorted(e.drops.all_item_ids()),
            requirements: catalog.effective_enemy_requirements(e),
        })
        .collect();

    let combat_areas = catalog
        .combat_areas
        .values()
        .map(|a| CombatAreaSummaryDto {
            id: a.id.clone(),
            display_name: a.display_name.clone(),
            icon_url: icon(&a.icon),
            category: a.category.clone(),
            difficulty: a.difficulty.clone(),
            darkness: a.darkness,
            enemies: a.enemies.clone(),
            unlock_requirements: catalog.effective_combat_area_requirements(a),
        })
        .collect();

    let dungeons = catalog
        .dungeons
        .values()
        .map(|d| {
            let enemy_ids = dedup_sorted(
                d.waves
                    .iter()
                    .flat_map(|w| w.enemies.iter().map(|we| we.enemy_id.clone())),
            );
            DungeonSummaryDto {
                id: d.id.clone(),
                display_name: d.display_name.clone(),
                icon_url: icon(&d.icon),
                category: d.category.clone(),
                difficulty: d.difficulty.clone(),
                darkness: d.darkness,
                wave_count: d.waves.len(),
                enemy_ids,
                reward_item_ids: dedup_sorted(d.rewards.all_item_ids()),
                unlock_requirements: catalog.effective_dungeon_requirements(d),
            }
        })
        .collect();

    let slayer_masters = catalog
        .slayer_masters
        .values()
        .map(|m| {
            let enemy_ids = dedup_sorted(
                m.areas
                    .iter()
                    .filter_map(|aid| catalog.combat_areas.get(aid))
                    .flat_map(|a| a.enemies.iter().cloned())
                    .chain(
                        m.areas
                            .iter()
                            .filter_map(|aid| catalog.dungeons.get(aid))
                            .flat_map(|d| {
                                d.waves
                                    .iter()
                                    .flat_map(|w| w.enemies.iter().map(|we| we.enemy_id.clone()))
                            }),
                    ),
            );
            SlayerMasterSummaryDto {
                id: m.id.clone(),
                display_name: m.display_name.clone(),
                icon_url: icon(&m.icon),
                areas: m.areas.clone(),
                enemy_ids,
                base_task_length: m.base_task_length,
                reroll_cost: m.reroll_cost.clone(),
                block_slot_count: m.block_slots.len(),
                block_slot_requirements: m
                    .block_slots
                    .iter()
                    .map(|s| s.unlock_requirements.clone())
                    .collect(),
                block_cost: m.block_cost.clone(),
                reward_currency: m.reward_currency.clone(),
                unlock_requirements: catalog.effective_slayer_master_requirements(m),
            }
        })
        .collect();

    let shop_categories = catalog
        .shop_categories
        .values()
        .map(|c| ShopCategorySummaryDto {
            id: c.id.clone(),
            display_name: c.display_name.clone(),
            icon_url: icon(&c.icon),
            skill_id: c.skill_id.clone(),
        })
        .collect();

    let shop_purchases = catalog
        .shop_purchases
        .values()
        .filter(|sp| !is_disabled_shop_purchase(&sp.id))
        .map(|sp| {
            let category_id = catalog
                .shop_subcategories
                .get(&sp.subcategory)
                .map(|sub| sub.category.clone());
            ShopPurchaseSummaryDto {
                id: sp.id.clone(),
                display_name: sp.display_name.clone(),
                icon_url: icon(&sp.icon),
                description: sp.description.clone(),
                category_id,
                subcategory_id: sp.subcategory.clone(),
                costs: sp.costs.clone(),
                default_buy_limit: sp.default_buy_limit,
                requirements: catalog.effective_shop_purchase_requirements(sp),
            }
        })
        .collect();

    let quests = catalog
        .quests
        .values()
        .map(|q| {
            let mut requirements = Vec::new();
            append_condition_group(&mut requirements, &q.requirements);
            append_condition_group(&mut requirements, &q.display_requirements);
            QuestSummaryDto {
                id: q.id.clone(),
                display_name: q.display_name.clone(),
                category: q.category.clone(),
                step_count: q.step_count,
                requirements,
            }
        })
        .collect();

    let pets = catalog
        .pets
        .values()
        .map(|p| PetSummaryDto {
            id: p.id.clone(),
            display_name: p.display_name.clone(),
            skill_id: p.skill_id.clone(),
            icon_url: icon(&p.icon),
            description: p.description.clone(),
        })
        .collect();

    let mastery_guild_ranks = catalog
        .mastery_guild_ranks
        .values()
        .map(|r| MasteryGuildRankSummaryDto {
            id: r.id.clone(),
            skill_id: r.skill_id.clone(),
            display_name: r.display_name.clone(),
            point_percent_required: r.point_percent_required,
        })
        .collect();

    let mastery_guild_bonuses = catalog
        .mastery_guild_bonuses
        .values()
        .map(|b| MasteryGuildBonusSummaryDto {
            id: b.id.clone(),
            skill_id: b.skill_id.clone(),
            display_name: b.display_name.clone(),
            custom_description: b.custom_description.clone(),
            requirements: b.requirements.clone(),
        })
        .collect();

    let fishing_locations = catalog
        .fishing_locations
        .values()
        .map(|loc| FishingLocationSummaryDto {
            id: loc.id.clone(),
            display_name: loc.display_name.clone(),
            priority_requirements: loc.priority_requirements.clone(),
        })
        .collect();

    let fishing_priority_items: BTreeMap<String, Vec<String>> = catalog
        .fishing_recipes
        .values()
        .map(|r| {
            let mut ids: Vec<String> = Vec::new();
            for p in &r.random_products {
                if !ids.contains(&p.item_id) {
                    ids.push(p.item_id.clone());
                }
            }
            (r.id.clone(), ids)
        })
        .collect();

    let mut artisan_reward_modes: Vec<ArtisanRewardModeSummaryDto> = Vec::new();
    for m in catalog.sacrificial_anvil_reward_modes.values() {
        artisan_reward_modes.push(ArtisanRewardModeSummaryDto {
            id: m.id.clone(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: m.display_name.clone(),
            allowed_categories: m.allowed_categories.clone(),
            disallowed_categories: m.disallowed_categories.clone(),
            unlock_requirements: m.unlock_requirements.clone(),
        });
    }
    for m in catalog.astral_offerings_reward_modes.values() {
        artisan_reward_modes.push(ArtisanRewardModeSummaryDto {
            id: m.id.clone(),
            skill_id: "MelvorBase:Beastcrafting".to_string(),
            display_name: m.display_name.clone(),
            allowed_categories: m.allowed_categories.clone(),
            disallowed_categories: m.disallowed_categories.clone(),
            unlock_requirements: m.unlock_requirements.clone(),
        });
    }

    let hunting_animals = catalog
        .hunting_animals
        .values()
        .map(|a| HuntingAnimalSummaryDto {
            id: a.id.clone(),
            display_name: a.display_name.clone(),
            icon_url: icon(&a.icon),
            location: a.location.clone(),
            log_to_journal: a.log_to_journal,
            preferred_bait: a.preferred_bait.clone(),
            trap_type: a.trap_type.clone(),
            enable_trapless: a.enable_trapless,
            trapless_requirements: a.trapless_requirements.clone(),
            requirements: catalog.effective_hunting_animal_requirements(a),
        })
        .collect();

    let agility_techniques = catalog
        .agility_techniques
        .values()
        .map(|t| AgilityTechniqueSummaryDto {
            id: t.id.clone(),
            display_name: t.display_name.clone(),
            icon_url: icon(&t.icon),
            level_cap: t.level_cap,
            unlock_requirements: t.unlock_requirements.clone(),
        })
        .collect();

    let agility_courses = catalog
        .agility_courses
        .values()
        .map(|c| {
            let paths = c
                .paths
                .iter()
                .filter_map(|pid| catalog.agility_course_paths.get(pid))
                .map(|p| AgilityCoursePathSummaryDto {
                    id: p.id.clone(),
                    display_name: p.display_name.clone(),
                    obstacles: p.obstacles.clone(),
                    base_experience: p.base_experience,
                    base_technique_experience: p.base_technique_experience,
                })
                .collect();
            AgilityCourseSummaryDto {
                id: c.id.clone(),
                display_name: c.display_name.clone(),
                icon_url: icon(&c.icon),
                location: c.location.clone(),
                paths,
                requirements: catalog.effective_agility_course_requirements(c),
            }
        })
        .collect();

    let agility_obstacles = catalog
        .agility_obstacles
        .values()
        .map(|o| AgilityObstacleSummaryDto {
            id: o.id.clone(),
            display_name: o.display_name.clone(),
            icon_url: icon(&o.icon),
            technique: o.technique.clone(),
            difficulty: o.difficulty,
            damage: o.damage,
            is_trap: o.is_trap,
            has_shortcut: o.shortcut_costs.is_some() || !o.shortcut_requirements.is_empty(),
        })
        .collect();

    let astrology_constellations = catalog
        .astrology_constellations
        .values()
        .map(|c| AstrologyConstellationSummaryDto {
            id: c.id.clone(),
            display_name: c.display_name.clone(),
            icon_url: icon(&c.icon),
            minor_nodes: c.minor_nodes.clone(),
            major_nodes: c.major_nodes.clone(),
            minor_node_unlock_knowledge: c.minor_node_unlock_knowledge.clone(),
            requirements: catalog.effective_astrology_constellation_requirements(c),
        })
        .collect();

    let astrology_nodes = catalog
        .astrology_nodes
        .values()
        .map(|n| AstrologyNodeSummaryDto {
            id: n.id.clone(),
            display_name: n.display_name.clone(),
            node_type: n.node_type.clone(),
            description: n.description.clone(),
            unlock_requirements: n.unlock_requirements.clone(),
        })
        .collect();

    let astrology_bonuses_events = catalog
        .astrology_bonuses_events
        .values()
        .map(|ev| AstrologyBonusEventSummaryDto {
            id: ev.id.clone(),
            display_name: ev.display_name.clone(),
            icon_url: icon(&ev.icon),
            charges: ev.charges,
            requirements: ev.requirements.clone(),
        })
        .collect();

    let rare_bonuses_events = catalog
        .rare_bonuses_events
        .values()
        .map(|ev| RareBonusEventSummaryDto {
            id: ev.id.clone(),
            display_name: ev.display_name.clone(),
            icon_url: icon(&ev.icon),
            skill_id: ev.skill_id.clone(),
            charges: ev.charges,
            requirements: ev.requirements.clone(),
        })
        .collect();

    let thieving_distractions = catalog
        .thieving_distractions
        .values()
        .map(|d| ThievingUnlockSummaryDto {
            id: d.id.clone(),
            display_name: d.display_name.clone(),
            linked_shop_purchase: d.linked_shop_purchase.clone(),
            requirements: d.requirements.clone(),
        })
        .collect();

    let thieving_heist_bonuses = catalog
        .thieving_heist_bonuses
        .values()
        .map(|h| ThievingUnlockSummaryDto {
            id: h.id.clone(),
            display_name: h.display_name.clone(),
            linked_shop_purchase: None,
            requirements: h.requirements.clone(),
        })
        .collect();

    let farming_categories = catalog
        .farming_categories
        .values()
        .filter(|c| !is_disabled_farming_category(&c.id))
        .map(|c| FarmingCategorySummaryDto {
            id: c.id.clone(),
            display_name: c.display_name.clone(),
            icon_url: icon(&c.icon),
            can_water: c.can_water,
            can_compost: c.can_compost,
        })
        .collect();

    let farming_plots = catalog
        .farming_plots
        .values()
        .filter(|p| !is_disabled_farming_category(&p.category))
        .map(|p| FarmingPlotSummaryDto {
            id: p.id.clone(),
            display_name: p.display_name.clone(),
            category: p.category.clone(),
            costs: p.costs.clone(),
            requirements: catalog.effective_farming_plot_requirements(p),
        })
        .collect();

    let ranching_lands = catalog
        .ranching_lands
        .values()
        .map(|l| RanchingLandSummaryDto {
            id: l.id.clone(),
            display_name: l.display_name.clone(),
            icon_url: icon(&l.icon),
            costs: l.costs.clone(),
            requirements: catalog.effective_ranching_land_requirements(l),
        })
        .collect();

    let ranching_enclosures = catalog
        .ranching_enclosures
        .values()
        .map(|e| RanchingEnclosureSummaryDto {
            id: e.id.clone(),
            display_name: e.display_name.clone(),
            icon_url: icon(&e.icon),
            animals: e.animals.clone(),
            animal_limit: e.animal_limit,
            costs: e.costs.clone(),
            upgrades_to: e.upgrades_to.clone(),
            requirements: catalog.effective_ranching_enclosure_requirements(e),
        })
        .collect();

    let ranching_enclosure_upgrades = catalog
        .ranching_enclosure_upgrades
        .values()
        .map(|u| RanchingUpgradeSummaryDto {
            id: u.id.clone(),
            display_name: u.display_name.clone(),
            icon_url: icon(&u.icon),
            costs: u.costs.clone(),
            requirements: catalog.effective_ranching_enclosure_upgrade_requirements(u),
        })
        .collect();

    let ranching_animals = catalog
        .ranching_animals
        .values()
        .map(|a| RanchingAnimalSummaryDto {
            id: a.id.clone(),
            display_name: a.display_name.clone(),
            icon_url: icon(&a.icon),
            base_variant: a.base_variant.clone(),
            variants: a.variants.iter().map(|v| v.variant_id.clone()).collect(),
            products: a.products.clone(),
            eats: a.eats.clone(),
            treats: a.treats.clone(),
            requirements: catalog.effective_ranching_animal_requirements(a),
        })
        .collect();

    let ranching_animal_variants = catalog
        .ranching_animal_variants
        .values()
        .map(|v| RanchingVariantSummaryDto {
            id: v.id.clone(),
            display_name: v.display_name.clone(),
            icon_url: icon(&v.icon),
            has_global_bonuses: v.global_bonuses.is_some(),
            requirements: v.requirements.clone(),
        })
        .collect();

    let mut day_segments: Vec<DaySegmentSummaryDto> = catalog
        .day_segments
        .values()
        .map(|d| DaySegmentSummaryDto {
            id: d.id.clone(),
            display_name: d.display_name.clone(),
            icon_url: icon(&d.icon),
            start_time: d.start_time,
        })
        .collect();
    day_segments.sort_by(|a, b| {
        a.start_time
            .cmp(&b.start_time)
            .then_with(|| a.id.cmp(&b.id))
    });

    let weather_types = catalog
        .weather_types
        .values()
        .map(|w| WeatherTypeSummaryDto {
            id: w.id.clone(),
            display_name: w.display_name.clone(),
            weight: w.weight,
        })
        .collect();

    let prayers = catalog
        .prayers
        .values()
        .map(|p| PrayerSummaryDto {
            id: p.id.clone(),
            display_name: p.display_name.clone(),
            icon_url: icon(&p.icon),
            fits_in_slot: p.fits_in_slot.clone(),
            cost: p.cost.clone(),
            unlock_requirements: p.unlock_requirements.clone(),
        })
        .collect();

    let prayer_slots = catalog
        .prayer_slots
        .values()
        .filter(|s| !is_disabled_prayer_slot(&s.id))
        .map(|s| PrayerSlotSummaryDto {
            id: s.id.clone(),
            fits_type: s.fits_type.clone(),
            unlock_requirements: s.unlock_requirements.clone(),
        })
        .collect();

    let magic_spells = catalog
        .magic_spells
        .values()
        .map(|s| MagicSpellSummaryDto {
            id: s.id.clone(),
            display_name: s.display_name.clone(),
            icon_url: icon(&s.icon),
            book: s.book.clone(),
            element: s.element.clone(),
            rune_costs: s.rune_costs.clone(),
            unlock_requirements: catalog.effective_magic_spell_requirements(s),
        })
        .collect();

    let imbuements = catalog
        .imbuements
        .values()
        .map(|i| ImbuementSummaryDto {
            id: i.id.clone(),
            display_name: i.display_name.clone(),
            icon_url: icon(&i.icon),
            element: i.element.clone(),
            rune_costs: i.rune_costs.clone(),
            unlock_requirements: i.unlock_requirements.clone(),
        })
        .collect();

    let attack_stances = catalog
        .attack_stances
        .values()
        .map(|s| AttackStanceSummaryDto {
            id: s.id.clone(),
            display_name: s.display_name.clone(),
            icon_url: icon(&s.icon),
            combat_style: s.combat_style.clone(),
        })
        .collect();

    let weapon_types = catalog
        .weapon_types
        .values()
        .map(|w| WeaponTypeSummaryDto {
            id: w.id.clone(),
            display_name: w.display_name.clone(),
            stances: w.stances.clone(),
        })
        .collect();

    CatalogIndexDto {
        planner_output_only: planner_output_only(catalog),
        statistic_inputs: catalog.acquisition_index.statistic_inputs.clone(),
        namespace: catalog.namespace.clone(),
        fingerprint,
        skills,
        currencies,
        items,
        equipment_slots,
        equipment_set_bonuses,
        toolbelt_slots,
        recipes,
        enemies,
        combat_areas,
        dungeons,
        slayer_masters,
        shop_categories,
        shop_purchases,
        quests,
        pets,
        mastery_guild_ranks,
        mastery_guild_bonuses,
        fishing_locations,
        fishing_priority_items,
        artisan_reward_modes,
        hunting_animals,
        agility_techniques,
        agility_courses,
        agility_obstacles,
        astrology_constellations,
        astrology_nodes,
        astrology_bonuses_events,
        rare_bonuses_events,
        thieving_distractions,
        thieving_heist_bonuses,
        farming_categories,
        farming_plots,
        ranching_lands,
        ranching_enclosures,
        ranching_enclosure_upgrades,
        ranching_animals,
        ranching_animal_variants,
        day_segments,
        weather_types,
        prayers,
        prayer_slots,
        magic_spells,
        imbuements,
        attack_stances,
        weapon_types,
        icon_urls,
        unmodeled_schema_warnings: catalog.unmodeled_schema_warnings.clone(),
        tier1_stats: catalog.tier1_stats.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::requirements::RequirementKind;
    use mi2_data::{
        ArtisanRecipe, ChanceItemQty, CombatArea, DropPool, Dungeon, DungeonWave, DungeonWaveEnemy,
        FarmingPlot, ItemCapabilities, MiningRecipe, Quest, QuestRewards, QuestStep, QuestStepTask,
        QuestVisualRequirements, RanchingEnclosure, RanchingEnclosureUpgrade, RanchingLand,
        RecipeCategory, Skill, SlayerMaster, WoodcuttingRecipe,
    };

    fn plain_item(id: &str) -> Item {
        Item {
            id: id.to_string(),
            display_name: id.to_string(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GP".to_string(),
                quantity: 1,
            },
            bank_tags: Vec::new(),
            capabilities: ItemCapabilities::default(),
            ignore_completion: false,
        }
    }

    fn cost_of(item_id: &str, quantity: i64) -> CostBundle {
        CostBundle {
            items: vec![ItemQty {
                item_id: item_id.to_string(),
                quantity,
            }],
            currencies: Vec::new(),
        }
    }

    #[test]
    fn planner_output_only_excludes_ranching_repair_and_plot_land_upgrade_costs() {
        let mut catalog = GameCatalog::default();
        for id in [
            "MelvorBase:RepairPlank",
            "MelvorBase:LandTimber",
            "MelvorBase:UpgradeNail",
            "MelvorBase:PlotStone",
            "MelvorBase:PureOutput",
        ] {
            catalog.items.insert(id.to_string(), plain_item(id));
        }

        catalog.ranching_enclosures.insert(
            "MelvorBase:FencePen".to_string(),
            RanchingEnclosure {
                id: "MelvorBase:FencePen".to_string(),
                display_name: "Fence Pen".to_string(),
                icon: String::new(),
                category: None,
                animals: Vec::new(),
                animal_limit: 2,
                costs: cost_of("MelvorBase:RepairPlank", 25),
                upgrades_to: None,
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        catalog.ranching_lands.insert(
            "MelvorBase:Meadow".to_string(),
            RanchingLand {
                id: "MelvorBase:Meadow".to_string(),
                display_name: "Meadow".to_string(),
                icon: String::new(),
                costs: cost_of("MelvorBase:LandTimber", 50),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        catalog.ranching_enclosure_upgrades.insert(
            "MelvorBase:AutoFeeder".to_string(),
            RanchingEnclosureUpgrade {
                id: "MelvorBase:AutoFeeder".to_string(),
                display_name: "Auto Feeder".to_string(),
                icon: String::new(),
                bonuses: Vec::new(),
                costs: cost_of("MelvorBase:UpgradeNail", 15),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        catalog.farming_plots.insert(
            "MelvorBase:Allotment1".to_string(),
            FarmingPlot {
                id: "MelvorBase:Allotment1".to_string(),
                display_name: "Allotment 1".to_string(),
                category: "MelvorBase:Allotment".to_string(),
                costs: cost_of("MelvorBase:PlotStone", 10),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );

        let dto = build_catalog_index(&catalog, None);
        assert!(
            !dto.planner_output_only.contains("MelvorBase:RepairPlank"),
            "Ranching enclosure repair input must not be marked planner_output_only"
        );
        assert!(
            !dto.planner_output_only.contains("MelvorBase:LandTimber"),
            "Ranching land cost item must not be marked planner_output_only"
        );
        assert!(
            !dto.planner_output_only.contains("MelvorBase:UpgradeNail"),
            "Ranching enclosure upgrade cost item must not be marked planner_output_only"
        );
        assert!(
            !dto.planner_output_only.contains("MelvorBase:PlotStone"),
            "Farming plot cost item must not be marked planner_output_only"
        );
        assert!(
            dto.planner_output_only.contains("MelvorBase:PureOutput"),
            "True output-only item should remain in planner_output_only"
        );
    }

    #[test]
    fn recipe_product_item_ids_preserve_primary_product_before_side_drops() {
        let mut catalog = GameCatalog::default();
        catalog.woodcutting_recipes.insert(
            "MelvorBase:OakTree".to_string(),
            WoodcuttingRecipe {
                id: "MelvorBase:OakTree".to_string(),
                display_name: "Oak Tree".to_string(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 15.0,
                base_interval: 3000.0,
                product: ItemQty {
                    item_id: "MelvorBase:OakLog".to_string(),
                    quantity: 1,
                },
                base_max_health: 10,
                random_products_per_hit: vec![
                    ChanceItemQty {
                        item_id: "MelvorBase:BirdNest".to_string(),
                        quantity: 1,
                        chance: 0.05,
                        is_collectable: false,
                    },
                    ChanceItemQty {
                        item_id: "MelvorBase:OakLog".to_string(),
                        quantity: 1,
                        chance: 0.1,
                        is_collectable: false,
                    },
                ],
                random_products_per_cut: vec![ChanceItemQty {
                    item_id: "MelvorBase:AmberSap".to_string(),
                    quantity: 1,
                    chance: 0.02,
                    is_collectable: false,
                }],
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        catalog.mining_recipes.insert(
            "MelvorBase:TinVein".to_string(),
            MiningRecipe {
                id: "MelvorBase:TinVein".to_string(),
                display_name: "Tin Vein".to_string(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 2000.0,
                base_product_chance: 1.0,
                product: ItemQty {
                    item_id: "MelvorBase:TinOre".to_string(),
                    quantity: 1,
                },
                random_products_per_hit: vec![ChanceItemQty {
                    item_id: "MelvorBase:Geode".to_string(),
                    quantity: 1,
                    chance: 0.05,
                    is_collectable: false,
                }],
                bar_item: Some("MelvorBase:BronzeBar".to_string()),
                stone_item: Some("MelvorBase:Cobblestone".to_string()),
                essence_item: Some("MelvorBase:AirEssence".to_string()),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        catalog.artisan_recipes.insert(
            "MelvorBase:ForgeSteelSword".to_string(),
            ArtisanRecipe {
                id: "MelvorBase:ForgeSteelSword".to_string(),
                skill_id: "MelvorBase:Smithing".to_string(),
                display_name: "Steel Sword".to_string(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 25.0,
                base_interval: 2000.0,
                steps: 1,
                ingredients: CostBundle::default(),
                products: vec![
                    ChanceItemQty {
                        item_id: "MelvorBase:SteelSword".to_string(),
                        quantity: 1,
                        chance: 1.0,
                        is_collectable: false,
                    },
                    ChanceItemQty {
                        item_id: "MelvorBase:AshByproduct".to_string(),
                        quantity: 1,
                        chance: 0.25,
                        is_collectable: false,
                    },
                    ChanceItemQty {
                        item_id: "MelvorBase:SteelSword".to_string(),
                        quantity: 1,
                        chance: 0.1,
                        is_collectable: false,
                    },
                ],
                requirements: Vec::new(),
                display_requirements: Vec::new(),
                goal_categories: Vec::new(),
            },
        );

        let dto = build_catalog_index(&catalog, None);
        let products_of = |id: &str| {
            dto.recipes
                .iter()
                .find(|r| r.id == id)
                .expect("recipe present")
                .product_item_ids
                .clone()
        };

        assert_eq!(
            products_of("MelvorBase:OakTree"),
            vec![
                "MelvorBase:OakLog",
                "MelvorBase:BirdNest",
                "MelvorBase:AmberSap",
            ],
            "Woodcutting primary log must stay at index 0 ahead of alphabetically earlier side drops"
        );
        assert_eq!(
            products_of("MelvorBase:TinVein"),
            vec![
                "MelvorBase:TinOre",
                "MelvorBase:Geode",
                "MelvorBase:BronzeBar",
                "MelvorBase:Cobblestone",
                "MelvorBase:AirEssence",
            ],
            "Mining primary ore must stay at index 0 ahead of Geode/Bar/Stone/Essence side drops"
        );
        assert_eq!(
            products_of("MelvorBase:ForgeSteelSword"),
            vec!["MelvorBase:SteelSword", "MelvorBase:AshByproduct"],
            "Artisan primary product must stay at index 0 ahead of alphabetically earlier byproducts"
        );
    }

    #[test]
    fn slayer_master_and_ranching_dtos_export_effective_requirements() {
        let mut catalog = GameCatalog::default();
        let slayer_skill_req = Requirement {
            is_or: false,
            kind: RequirementKind::QuestComplete {
                quest_id: "MelvorBase:UnlockSlayer".to_string(),
            },
        };
        let ranching_skill_req = Requirement {
            is_or: false,
            kind: RequirementKind::QuestComplete {
                quest_id: "MelvorBase:UnlockRanching".to_string(),
            },
        };
        catalog.skills.insert(
            "MelvorBase:Slayer".to_string(),
            Skill {
                id: "MelvorBase:Slayer".to_string(),
                display_name: "Slayer".to_string(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![slayer_skill_req.clone()],
            },
        );
        catalog.skills.insert(
            "MelvorBase:Ranching".to_string(),
            Skill {
                id: "MelvorBase:Ranching".to_string(),
                display_name: "Ranching".to_string(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![ranching_skill_req.clone()],
            },
        );

        let master_req = Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Slayer".to_string(),
                level: 25,
            },
        };
        catalog.slayer_masters.insert(
            "MelvorBase:TestMaster".to_string(),
            SlayerMaster {
                id: "MelvorBase:TestMaster".to_string(),
                display_name: "Test Master".to_string(),
                icon: String::new(),
                areas: Vec::new(),
                unlock_requirements: vec![master_req.clone()],
                base_task_length: 10,
                reroll_cost: CurrencyQty {
                    currency_id: "MelvorBase:GP".to_string(),
                    quantity: 100,
                },
                block_slots: Vec::new(),
                block_cost: CurrencyQty {
                    currency_id: "MelvorBase:GP".to_string(),
                    quantity: 500,
                },
                reward_currency: "MelvorBase:SlayerCoins".to_string(),
            },
        );

        let cat_req = Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Ranching".to_string(),
                level: 15,
            },
        };
        let cat_disp_req = Requirement {
            is_or: false,
            kind: RequirementKind::QuestComplete {
                quest_id: "MelvorBase:LargePenUnlock".to_string(),
            },
        };
        catalog.ranching_categories.insert(
            "MelvorBase:LargePen".to_string(),
            RecipeCategory {
                id: "MelvorBase:LargePen".to_string(),
                display_name: "Large Pen".to_string(),
                icon: String::new(),
                requirements: vec![cat_req.clone()],
                display_requirements: vec![cat_disp_req.clone()],
            },
        );

        let land_req = Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Ranching".to_string(),
                level: 10,
            },
        };
        let land_disp = Requirement {
            is_or: false,
            kind: RequirementKind::QuestComplete {
                quest_id: "MelvorBase:LandDisplayGate".to_string(),
            },
        };
        catalog.ranching_lands.insert(
            "MelvorBase:Meadow".to_string(),
            RanchingLand {
                id: "MelvorBase:Meadow".to_string(),
                display_name: "Meadow".to_string(),
                icon: String::new(),
                costs: CostBundle::default(),
                requirements: vec![land_req.clone()],
                display_requirements: vec![land_disp.clone()],
            },
        );

        let enc_req = Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Ranching".to_string(),
                level: 20,
            },
        };
        let enc_disp = Requirement {
            is_or: false,
            kind: RequirementKind::QuestComplete {
                quest_id: "MelvorBase:EncDisplayGate".to_string(),
            },
        };
        catalog.ranching_enclosures.insert(
            "MelvorBase:Barn".to_string(),
            RanchingEnclosure {
                id: "MelvorBase:Barn".to_string(),
                display_name: "Barn".to_string(),
                icon: String::new(),
                category: Some("MelvorBase:LargePen".to_string()),
                animals: Vec::new(),
                animal_limit: 4,
                costs: CostBundle::default(),
                upgrades_to: None,
                requirements: vec![enc_req.clone()],
                display_requirements: vec![enc_disp.clone()],
            },
        );

        let upg_req = Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Ranching".to_string(),
                level: 30,
            },
        };
        let upg_disp = Requirement {
            is_or: false,
            kind: RequirementKind::QuestComplete {
                quest_id: "MelvorBase:UpgDisplayGate".to_string(),
            },
        };
        catalog.ranching_enclosure_upgrades.insert(
            "MelvorBase:AutoFeeder".to_string(),
            RanchingEnclosureUpgrade {
                id: "MelvorBase:AutoFeeder".to_string(),
                display_name: "Auto Feeder".to_string(),
                icon: String::new(),
                bonuses: Vec::new(),
                costs: CostBundle::default(),
                requirements: vec![upg_req.clone()],
                display_requirements: vec![upg_disp.clone()],
            },
        );

        let dto = build_catalog_index(&catalog, None);

        let master = dto
            .slayer_masters
            .iter()
            .find(|m| m.id == "MelvorBase:TestMaster")
            .expect("slayer master present");
        assert_eq!(
            master.unlock_requirements,
            vec![slayer_skill_req, master_req]
        );

        let land = dto
            .ranching_lands
            .iter()
            .find(|l| l.id == "MelvorBase:Meadow")
            .expect("ranching land present");
        assert_eq!(
            land.requirements,
            vec![ranching_skill_req.clone(), land_req, land_disp]
        );

        let enclosure = dto
            .ranching_enclosures
            .iter()
            .find(|e| e.id == "MelvorBase:Barn")
            .expect("ranching enclosure present");
        assert_eq!(
            enclosure.requirements,
            vec![
                ranching_skill_req.clone(),
                enc_req,
                enc_disp,
                cat_req,
                cat_disp_req,
            ]
        );

        let upgrade = dto
            .ranching_enclosure_upgrades
            .iter()
            .find(|u| u.id == "MelvorBase:AutoFeeder")
            .expect("ranching upgrade present");
        assert_eq!(
            upgrade.requirements,
            vec![ranching_skill_req, upg_req, upg_disp]
        );
    }

    #[test]
    fn planner_output_only_excludes_quest_task_cost_items() {
        let mut catalog = GameCatalog::default();
        for id in ["MelvorBase:QuestTurnIn", "MelvorBase:PureOutput"] {
            catalog.items.insert(id.to_string(), plain_item(id));
        }

        catalog.quests.insert(
            "MelvorBase:TurnInQuest".to_string(),
            Quest {
                id: "MelvorBase:TurnInQuest".to_string(),
                display_name: "Turn-In Quest".to_string(),
                description: None,
                category: None,
                step_count: 1,
                ignore_completion: false,
                steps: vec![QuestStep {
                    id: "step_0".to_string(),
                    tasks: vec![QuestStepTask {
                        id: "task_0".to_string(),
                        cost_items: vec![ItemQty {
                            item_id: "MelvorBase:QuestTurnIn".to_string(),
                            quantity: 5,
                        }],
                        ..QuestStepTask::default()
                    }],
                    ..QuestStep::default()
                }],
                visual_required: QuestVisualRequirements::default(),
                visual_recommended: QuestVisualRequirements::default(),
                rewards: QuestRewards::default(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );

        let dto = build_catalog_index(&catalog, None);
        assert!(
            !dto.planner_output_only.contains("MelvorBase:QuestTurnIn"),
            "Quest task cost_items input must not be marked planner_output_only"
        );
        assert!(
            dto.planner_output_only.contains("MelvorBase:PureOutput"),
            "Unreferenced output-only item should remain in planner_output_only"
        );
    }

    #[test]
    fn slayer_master_enemy_ids_expand_combat_areas_and_dungeons() {
        let mut catalog = GameCatalog::default();
        catalog.combat_areas.insert(
            "MelvorBase:OpenField".to_string(),
            CombatArea {
                id: "MelvorBase:OpenField".to_string(),
                display_name: "Open Field".to_string(),
                icon: String::new(),
                category: "MelvorBase:Standard".to_string(),
                difficulty: None,
                darkness: 0,
                enemies: vec![
                    "MelvorBase:Goblin".to_string(),
                    "MelvorBase:SharedMob".to_string(),
                ],
                passives: Vec::new(),
                effect: None,
                rewards: None,
                unlock_requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        catalog.dungeons.insert(
            "MelvorBase:CryptDungeon".to_string(),
            Dungeon {
                id: "MelvorBase:CryptDungeon".to_string(),
                display_name: "Crypt Dungeon".to_string(),
                icon: String::new(),
                category: "MelvorBase:Dungeons".to_string(),
                difficulty: None,
                darkness: 0,
                waves: vec![
                    DungeonWave {
                        enemies: vec![
                            DungeonWaveEnemy {
                                enemy_id: "MelvorBase:SharedMob".to_string(),
                                weight: 1.0,
                            },
                            DungeonWaveEnemy {
                                enemy_id: "MelvorBase:CryptGhoul".to_string(),
                                weight: 1.0,
                            },
                        ],
                        count: 2,
                    },
                    DungeonWave {
                        enemies: vec![DungeonWaveEnemy {
                            enemy_id: "MelvorBase:CryptBoss".to_string(),
                            weight: 1.0,
                        }],
                        count: 1,
                    },
                ],
                rewards: DropPool::default(),
                passives: Vec::new(),
                effect: None,
                unlock_requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        catalog.slayer_masters.insert(
            "MelvorBase:DungeonMaster".to_string(),
            SlayerMaster {
                id: "MelvorBase:DungeonMaster".to_string(),
                display_name: "Dungeon Master".to_string(),
                icon: String::new(),
                areas: vec![
                    "MelvorBase:OpenField".to_string(),
                    "MelvorBase:CryptDungeon".to_string(),
                ],
                unlock_requirements: Vec::new(),
                base_task_length: 10,
                reroll_cost: CurrencyQty {
                    currency_id: "MelvorBase:GP".to_string(),
                    quantity: 100,
                },
                block_slots: Vec::new(),
                block_cost: CurrencyQty {
                    currency_id: "MelvorBase:GP".to_string(),
                    quantity: 500,
                },
                reward_currency: "MelvorBase:SlayerCoins".to_string(),
            },
        );

        let dto = build_catalog_index(&catalog, None);
        let master = dto
            .slayer_masters
            .iter()
            .find(|m| m.id == "MelvorBase:DungeonMaster")
            .expect("slayer master present");
        assert_eq!(
            master.enemy_ids,
            vec![
                "MelvorBase:CryptBoss",
                "MelvorBase:CryptGhoul",
                "MelvorBase:Goblin",
                "MelvorBase:SharedMob",
            ]
        );
    }

    #[test]
    fn quest_dto_exports_combined_requirements_and_display_requirements() {
        let mut catalog = GameCatalog::default();
        let req = Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Woodcutting".to_string(),
                level: 10,
            },
        };
        let disp_head = Requirement {
            is_or: true,
            kind: RequirementKind::QuestComplete {
                quest_id: "MelvorBase:IntroQuest".to_string(),
            },
        };
        let disp_alt = Requirement {
            is_or: true,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Mining".to_string(),
                level: 20,
            },
        };
        catalog.quests.insert(
            "MelvorBase:CombinedQuest".to_string(),
            Quest {
                id: "MelvorBase:CombinedQuest".to_string(),
                display_name: "Combined Quest".to_string(),
                description: None,
                category: None,
                step_count: 2,
                ignore_completion: false,
                steps: Vec::new(),
                visual_required: QuestVisualRequirements::default(),
                visual_recommended: QuestVisualRequirements::default(),
                rewards: QuestRewards::default(),
                requirements: vec![req.clone()],
                display_requirements: vec![disp_head.clone(), disp_alt.clone()],
            },
        );

        let dto = build_catalog_index(&catalog, None);
        let quest = dto
            .quests
            .iter()
            .find(|q| q.id == "MelvorBase:CombinedQuest")
            .expect("quest present");
        assert_eq!(
            quest.requirements,
            vec![
                req,
                Requirement {
                    is_or: false,
                    ..disp_head
                },
                disp_alt,
            ]
        );
    }
}
