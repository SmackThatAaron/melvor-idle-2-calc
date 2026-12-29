use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    ActiveAstrologyBonusEvent, AfkSchedule, ConsumableSlotConfig, DepletionMode,
    FarmingPlotAssignment, PlayerProfile, RanchingEnclosureAssignment, SkillLoadout,
};
use mi2_data::{
    AgilityCourse, AgilityCoursePath, AgilityObstacle, ArtisanRecipe, AstrologyBonusesEvent,
    Attack, AttackChance, ChanceItemQty, CombatArea, CombatEffectDef, CombatStatsBlock,
    ComponentModifier, CostBundle, CurrencyQty, DropPool, Enemy, EquipmentCapability,
    EquipmentSlot, FarmingCategory, FarmingPlot, FarmingRecipe, GameCatalog, GrainMill,
    GrainMillRecipe, HuntingAnimal, HuntingTrapCapability, Item, ItemCapabilities, ItemQty,
    ModifierBundle, RanchingAnimal, RanchingEnclosure, RanchingLand, Shared, ShopProvides,
    ShopPurchase, SlayerMaster, StatKey, ToolbeltCapability, ToolbeltSlot, TypedData,
};
use mi2_sim::chain::{
    CalcMode, ChainNodeOverride, ChainRequest, ChainTarget, NodeReport, ObjectiveMetric,
    RateDenominator,
};
use mi2_sim::runner::{RankingSimOptions, SimJobToken, SimRunner};

#[path = "support/real_catalog.rs"]
mod real_catalog;
use mi2_sim::combat::cache::build_bracket_key;
use mi2_sim::combat::effects::{
    CombatEffectsStore, CombatSide, ConfiguredEffectSpec, EffectKind, FormulaRollInput,
    compute_dynamic_char_mods,
};
use mi2_sim::combat::tick::{ActiveConsumableMask, build_fight_snapshot};
use mi2_sim::combat::{
    CombatSimConfig, CombatStopCondition, CombatStopReason, CombatTarget, SlayerStopCondition,
    simulate_combat_trial_with_config, simulate_slayer_master_trial_with_config,
};
use mi2_sim::passive::{
    PassiveDemand, partition_passive_slots, passive_rate_horizon, simulate_passive_trial,
};
use mi2_sim::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, simulate_skill_trial,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

fn make_item(id: &str) -> Item {
    Item {
        id: id.to_string(),
        display_name: id.to_string(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".to_string(),
            quantity: 1,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: Vec::new(),
        ignore_completion: false,
    }
}

fn comp_mod(
    stats_type: &str,
    name: &str,
    value: f64,
    local_context: Option<serde_json::Value>,
) -> ComponentModifier {
    ComponentModifier {
        stat: StatKey {
            stats_type: stats_type.to_string(),
            name: name.to_string(),
        },
        value,
        local_context,
        from_context: None,
        condition: None,
        scaling: None,
    }
}

fn make_effect_def(id: &str, is_positive: bool) -> CombatEffectDef {
    CombatEffectDef {
        id: id.to_string(),
        display_name: id.to_string(),
        icon: String::new(),
        is_positive,
        modifiers: Shared::from(Vec::new()),
        default_turns: None,
        default_attacks: None,
        removal_effect: None,
        proc_interval: None,
        proc_count: None,
        damage_per_proc: None,
        percent_damage_dealt_per_proc: None,
        damage_per_turn: None,
        healing_per_turn: None,
        max_stacks: None,
        default_stacks_to_add: None,
        stacks_required: None,
        remove_on_miss: None,
        should_interrupt_turn: None,
        default_min_stacks: None,
        default_max_stacks: None,
    }
}

fn make_farming_catalog() -> GameCatalog {
    let mut catalog = GameCatalog::default();
    for id in ["MelvorBase:PotatoSeed", "MelvorBase:Potato"] {
        catalog.items.insert(id.to_string(), make_item(id));
    }
    for (slot_id, fits_type) in [
        ("MelvorBase:Weapon", "MelvorBase:Weapon"),
        ("MelvorBase:Offhand", "MelvorBase:Offhand"),
    ] {
        catalog.equipment_slots.insert(
            slot_id.to_string(),
            EquipmentSlot {
                id: slot_id.to_string(),
                display_name: slot_id.to_string(),
                fits_type: fits_type.to_string(),
                unlock_requirements: Vec::new(),
            },
        );
    }
    for (slot_id, fits_type) in [
        ("MelvorBase:FarmingPotionSlot", "MelvorBase:FarmingPotion"),
        ("MelvorBase:FarmingUtility1", "MelvorBase:FarmingUtility"),
        ("MelvorBase:FarmingTool1", "MelvorBase:FarmingTool"),
    ] {
        catalog.toolbelt_slots.insert(
            slot_id.to_string(),
            ToolbeltSlot {
                id: slot_id.to_string(),
                display_name: slot_id.to_string(),
                skill_id: Some("MelvorBase:Farming".to_string()),
                fits_type: fits_type.to_string(),
                unlock_requirements: Vec::new(),
            },
        );
    }

    catalog.farming_categories.insert(
        "MelvorBase:Allotments".to_string(),
        FarmingCategory {
            id: "MelvorBase:Allotments".to_string(),
            display_name: "Allotments".to_string(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_plots.insert(
        "MelvorBase:Allotment1".to_string(),
        FarmingPlot {
            id: "MelvorBase:Allotment1".to_string(),
            display_name: "Allotment 1".to_string(),
            category: "MelvorBase:Allotments".to_string(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_recipes.insert(
        "MelvorBase:Potato".to_string(),
        FarmingRecipe {
            id: "MelvorBase:Potato".to_string(),
            display_name: "Potato".to_string(),
            icon: String::new(),
            category: "MelvorBase:Allotments".to_string(),
            base_experience: 10.0,
            base_interval: 7_200_000.0, // 2.0h base
            product: ItemQty {
                item_id: "MelvorBase:Potato".to_string(),
                quantity: 10,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:PotatoSeed".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: Vec::new(),
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
        },
    );
    catalog
}

fn make_bee_ranching_catalog() -> GameCatalog {
    let mut catalog = GameCatalog::default();
    for id in ["MelvorBase:Flower", "MelvorBase:Honey"] {
        catalog.items.insert(id.to_string(), make_item(id));
    }
    catalog.toolbelt_slots.insert(
        "MelvorBase:RanchingUtility1".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:RanchingUtility1".to_string(),
            display_name: "Ranching Utility 1".to_string(),
            skill_id: Some("MelvorBase:Ranching".to_string()),
            fits_type: "MelvorBase:RanchingUtility".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    let mut honeycomb = make_item("MelvorBase:GiantHoneycomb");
    honeycomb.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:RanchingUtility".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:RanchingAction",
                "PercentEatsQuantity",
                -0.10,
                Some(json!({
                    "Component": { "Entity": "MelvorBase:Ranching", "Component": "Passive" },
                    "Animal": null,
                    "Item": null
                })),
            )],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:RanchingAnimalFed".to_string(),
            data: json!({ "Chance": 1.0 }),
        }],
    });
    catalog.items.insert(honeycomb.id.clone(), honeycomb);

    catalog.ranching_lands.insert(
        "MelvorBase:Meadow1".to_string(),
        RanchingLand {
            id: "MelvorBase:Meadow1".to_string(),
            display_name: "Meadow 1".to_string(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.ranching_enclosures.insert(
        "MelvorBase:Hive1".to_string(),
        RanchingEnclosure {
            id: "MelvorBase:Hive1".to_string(),
            display_name: "Hive 1".to_string(),
            icon: String::new(),
            category: None,
            animals: vec!["MelvorBase:Bee".to_string()],
            animal_limit: 1,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.ranching_animals.insert(
        "MelvorBase:Bee".to_string(),
        RanchingAnimal {
            id: "MelvorBase:Bee".to_string(),
            display_name: "Bee".to_string(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 36_000_000.0, // 10h
            product_interval: 3_600_000.0,   // 1h
            base_variant: None,
            variants: Vec::new(),
            products: vec![ItemQty {
                item_id: "MelvorBase:Honey".to_string(),
                quantity: 1,
            }],
            eats: vec![ItemQty {
                item_id: "MelvorBase:Flower".to_string(),
                quantity: 2,
            }],
            treats: Vec::new(),
            requires_pets: false,
            pack_satisfaction_bonuses: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog
}

fn make_ranching_profile() -> PlayerProfile {
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Ranching", 99, 0.0);
    profile
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Meadow1".to_string());
    profile.ranching.enclosures.insert(
        "MelvorBase:Meadow1".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:Hive1".to_string(),
            auto_buy_animals: BTreeSet::from(["MelvorBase:Bee".to_string()]),
            ..RanchingEnclosureAssignment::default()
        },
    );
    profile
}

#[test]
fn test_h2_passive_1_ranching_update_hunger_dll_parity_and_animal_fed_depletion() {
    let catalog = make_bee_ranching_catalog();
    let schedule = AfkSchedule::Continuous;

    // 3.5h -> 3 hourly feed ticks (at t = 1h, 2h, 3h) for 1 Bee with base Recipe.Eats = 2 Flowers.
    let demand = PassiveDemand::ranching("MelvorBase:Bee", Some("MelvorBase:Honey".to_string()), 0)
        .with_duration_hours(3.5)
        .with_demand_id("bee_feed");

    // 1. Control without GiantHoneycomb: 3 ticks * 2 Flowers = 6 Flowers.
    let base_prof = make_ranching_profile();
    let base_plan = partition_passive_slots(
        &catalog,
        &base_prof,
        std::slice::from_ref(&demand),
        &schedule,
        false,
    );
    let base_out = simulate_passive_trial(
        &catalog,
        &base_prof,
        &base_plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(101),
    );
    assert_eq!(
        base_out
            .ingredients_consumed
            .get("MelvorBase:Flower")
            .copied()
            .unwrap_or(0),
        6,
        "2-feed Bee without GiantHoneycomb must consume 6 Flowers across 3 feed ticks"
    );

    // 2. Infinite GiantHoneycomb (-10% PercentEatsQuantity): per DLL UpdateHunger() ->
    // TryConsumeFood(Recipe.Eats), live Melvor 2 still debits unmodified Recipe.Eats = 6 Flowers.
    let mut inf_prof = make_ranching_profile();
    let mut inf_lo = SkillLoadout::default();
    inf_lo.toolbelt.insert(
        "MelvorBase:RanchingUtility1".to_string(),
        "MelvorBase:GiantHoneycomb".to_string(),
    );
    inf_lo.extra_consumables.insert(
        "MelvorBase:RanchingUtility1".to_string(),
        ConsumableSlotConfig::new("MelvorBase:GiantHoneycomb", DepletionMode::Infinite),
    );
    inf_prof
        .skill_loadouts
        .insert("MelvorBase:Ranching".to_string(), inf_lo);
    let inf_plan = partition_passive_slots(
        &catalog,
        &inf_prof,
        std::slice::from_ref(&demand),
        &schedule,
        false,
    );
    let inf_out = simulate_passive_trial(
        &catalog,
        &inf_prof,
        &inf_plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(101),
    );
    assert_eq!(
        inf_out
            .ingredients_consumed
            .get("MelvorBase:Flower")
            .copied()
            .unwrap_or(0),
        6,
        "DLL UpdateHunger() parity: PercentEatsQuantity must not modify base Recipe.Eats"
    );

    // 3. Deplete GiantHoneycomb (stock = 1): consumes 1 Honeycomb on tick 1 and 6 Flowers total.
    let mut dep_prof = make_ranching_profile();
    dep_prof
        .owned_pool
        .set_consumable_quantity("MelvorBase:GiantHoneycomb", 1);
    let mut dep_lo = SkillLoadout::default();
    dep_lo.toolbelt.insert(
        "MelvorBase:RanchingUtility1".to_string(),
        "MelvorBase:GiantHoneycomb".to_string(),
    );
    dep_lo.extra_consumables.insert(
        "MelvorBase:RanchingUtility1".to_string(),
        ConsumableSlotConfig::new("MelvorBase:GiantHoneycomb", DepletionMode::Deplete),
    );
    dep_prof
        .skill_loadouts
        .insert("MelvorBase:Ranching".to_string(), dep_lo);
    let dep_plan = partition_passive_slots(
        &catalog,
        &dep_prof,
        std::slice::from_ref(&demand),
        &schedule,
        false,
    );
    let dep_out = simulate_passive_trial(
        &catalog,
        &dep_prof,
        &dep_plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(101),
    );
    assert_eq!(
        dep_out
            .consumables_consumed
            .get("MelvorBase:GiantHoneycomb")
            .copied()
            .unwrap_or(0),
        1
    );
    assert_eq!(
        dep_out
            .ingredients_consumed
            .get("MelvorBase:Flower")
            .copied()
            .unwrap_or(0),
        6,
        "DLL UpdateHunger() parity: Deplete GiantHoneycomb still consumes base Recipe.Eats = 6"
    );

    // 4. AnimalFed fires BEFORE FoodPreservationChance / TryConsumeFood per DLL UpdateHunger().
    let mut pres_catalog = catalog.clone();
    let mut pres_charm = make_item("MelvorBase:FeedPreserver");
    pres_charm.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:RanchingUtility".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:RanchingAction",
                "FoodPreservationChance",
                1.0,
                Some(json!({
                    "Component": { "Entity": "MelvorBase:Ranching", "Component": "Passive" },
                    "Animal": null,
                    "Item": null
                })),
            )],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:RanchingAnimalFed".to_string(),
            data: json!({ "Chance": 1.0 }),
        }],
    });
    pres_catalog.items.insert(pres_charm.id.clone(), pres_charm);

    let mut pres_inf_prof = make_ranching_profile();
    let mut pres_inf_lo = SkillLoadout::default();
    pres_inf_lo.toolbelt.insert(
        "MelvorBase:RanchingUtility1".to_string(),
        "MelvorBase:FeedPreserver".to_string(),
    );
    pres_inf_lo.extra_consumables.insert(
        "MelvorBase:RanchingUtility1".to_string(),
        ConsumableSlotConfig::new("MelvorBase:FeedPreserver", DepletionMode::Infinite),
    );
    pres_inf_prof
        .skill_loadouts
        .insert("MelvorBase:Ranching".to_string(), pres_inf_lo);
    let pres_inf_plan = partition_passive_slots(
        &pres_catalog,
        &pres_inf_prof,
        std::slice::from_ref(&demand),
        &schedule,
        false,
    );
    let pres_inf_out = simulate_passive_trial(
        &pres_catalog,
        &pres_inf_prof,
        &pres_inf_plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(101),
    );
    assert_eq!(
        pres_inf_out
            .ingredients_consumed
            .get("MelvorBase:Flower")
            .copied()
            .unwrap_or(0),
        0,
        "Infinite +100% FoodPreservationChance must preserve all 3 feed ticks"
    );

    let mut pres_dep_prof = make_ranching_profile();
    pres_dep_prof
        .owned_pool
        .set_consumable_quantity("MelvorBase:FeedPreserver", 1);
    let mut pres_dep_lo = SkillLoadout::default();
    pres_dep_lo.toolbelt.insert(
        "MelvorBase:RanchingUtility1".to_string(),
        "MelvorBase:FeedPreserver".to_string(),
    );
    pres_dep_lo.extra_consumables.insert(
        "MelvorBase:RanchingUtility1".to_string(),
        ConsumableSlotConfig::new("MelvorBase:FeedPreserver", DepletionMode::Deplete),
    );
    pres_dep_prof
        .skill_loadouts
        .insert("MelvorBase:Ranching".to_string(), pres_dep_lo);
    let pres_dep_plan = partition_passive_slots(
        &pres_catalog,
        &pres_dep_prof,
        std::slice::from_ref(&demand),
        &schedule,
        false,
    );
    let pres_dep_out = simulate_passive_trial(
        &pres_catalog,
        &pres_dep_prof,
        &pres_dep_plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(101),
    );
    assert_eq!(
        pres_dep_out
            .consumables_consumed
            .get("MelvorBase:FeedPreserver")
            .copied()
            .unwrap_or(0),
        1
    );
    assert_eq!(
        pres_dep_out
            .ingredients_consumed
            .get("MelvorBase:Flower")
            .copied()
            .unwrap_or(0),
        6,
        "DLL UpdateHunger() parity: AnimalFed depletes the single charge BEFORE FoodPreservationChance roll"
    );

    // 5. Finite feed stock = 1 cannot afford base Recipe.Eats = 2; stock = 2 feeds tick 1.
    let mut finite_demand =
        PassiveDemand::ranching("MelvorBase:Bee", Some("MelvorBase:Honey".to_string()), 10)
            .with_duration_hours(1.5)
            .with_demand_id("bee_finite_stock");
    finite_demand.assume_infinite_inputs = false;
    let mut short_prof = inf_prof.clone();
    short_prof
        .owned_pool
        .set_bank_quantity("MelvorBase:Flower", 1);
    let short_plan = partition_passive_slots(
        &catalog,
        &short_prof,
        std::slice::from_ref(&finite_demand),
        &schedule,
        false,
    );
    let short_out = simulate_passive_trial(
        &catalog,
        &short_prof,
        &short_plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(102),
    );
    assert_eq!(
        short_out
            .ingredients_consumed
            .get("MelvorBase:Flower")
            .copied()
            .unwrap_or(0),
        0,
        "1 Flower cannot afford unmodified Recipe.Eats = 2 even with GiantHoneycomb"
    );

    let mut two_prof = inf_prof;
    two_prof
        .owned_pool
        .set_bank_quantity("MelvorBase:Flower", 2);
    let two_plan = partition_passive_slots(
        &catalog,
        &two_prof,
        std::slice::from_ref(&finite_demand),
        &schedule,
        false,
    );
    let two_out = simulate_passive_trial(
        &catalog,
        &two_prof,
        &two_plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(102),
    );
    assert_eq!(
        two_out
            .ingredients_consumed
            .get("MelvorBase:Flower")
            .copied()
            .unwrap_or(0),
        2,
        "2 Flowers feeds tick 1 for unmodified Recipe.Eats = 2"
    );
}

#[test]
fn test_h2_passive_2_per_slot_stripping_dual_equip_potion_shadow_and_non_consuming_parity() {
    let mut catalog = make_farming_catalog();

    // Dual Equipment + Toolbelt item (`FarmersScythe`):
    // - Equipment (Weapon, non-consuming): -50% Farming interval -> 1.0h
    // - Toolbelt (FarmingTool, consuming): -25% Farming interval -> 0.5h if both active
    let mut scythe = make_item("MelvorBase:FarmersScythe");
    scythe.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".to_string(),
        occupies_slots: vec!["MelvorBase:Weapon".to_string()],
        requirements: Vec::new(),
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:FarmingAction",
                "PercentInterval",
                -0.5,
                None,
            )],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: false,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    scythe.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:FarmingTool".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:FarmingAction",
                "PercentInterval",
                -0.25,
                None,
            )],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:FarmingRecipeHarvested".to_string(),
            data: json!({ "Chance": 1.0 }),
        }],
    });
    catalog.items.insert(scythe.id.clone(), scythe);

    // Consuming Farming potion (-50% interval)
    let mut speed_pot = make_item("MelvorBase:FarmSpeedPot");
    speed_pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:FarmingPotion".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:FarmingAction",
                "PercentInterval",
                -0.5,
                None,
            )],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:FarmingRecipeHarvested".to_string(),
            data: json!({ "Chance": 1.0 }),
        }],
    });
    catalog.items.insert(speed_pot.id.clone(), speed_pot);

    // Non-consuming toolbelt charm (-50% interval)
    let mut static_charm = make_item("MelvorBase:StaticFarmCharm");
    static_charm.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:FarmingUtility".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:FarmingAction",
                "PercentInterval",
                -0.5,
                None,
            )],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: false,
        consumes_on: Vec::new(),
    });
    catalog.items.insert(static_charm.id.clone(), static_charm);

    // Consuming equipment (`FarmLantern`, Offhand, -50% interval)
    let mut lantern = make_item("MelvorBase:FarmLantern");
    lantern.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Offhand".to_string(),
        occupies_slots: vec!["MelvorBase:Offhand".to_string()],
        requirements: Vec::new(),
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:FarmingAction",
                "PercentInterval",
                -0.5,
                None,
            )],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: true,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:FarmingRecipePlanted".to_string(),
            data: json!({ "Chance": 1.0 }),
        }],
    });
    catalog.items.insert(lantern.id.clone(), lantern);

    let make_prof = |loadout: SkillLoadout, stock: &[(&str, u64)]| {
        let mut p = PlayerProfile::default();
        p.set_skill_progress("MelvorBase:Farming", 99, 0.0);
        p.farming
            .unlocked_plots
            .insert("MelvorBase:Allotment1".to_string());
        for &(id, qty) in stock {
            p.owned_pool.set_consumable_quantity(id, qty);
        }
        p.skill_loadouts
            .insert("MelvorBase:Farming".to_string(), loadout);
        p
    };

    let demand = PassiveDemand::farming("MelvorBase:Potato", 10);
    let schedule = AfkSchedule::Continuous;

    // 2a. Dual Equipment + Toolbelt `FarmersScythe` with 0 stock:
    // Toolbelt entry (-25%) is stripped, Equipment entry (-50%) MUST stay intact -> 1.0h (not 2.0h, not 0.5h).
    let mut scythe_lo = SkillLoadout::default();
    scythe_lo.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:FarmersScythe".to_string(),
    );
    scythe_lo.toolbelt.insert(
        "MelvorBase:FarmingTool1".to_string(),
        "MelvorBase:FarmersScythe".to_string(),
    );
    let prof_scythe = make_prof(scythe_lo, &[]);
    let plan_scythe = partition_passive_slots(
        &catalog,
        &prof_scythe,
        std::slice::from_ref(&demand),
        &schedule,
        false,
    );
    let out_scythe = simulate_passive_trial(
        &catalog,
        &prof_scythe,
        &plan_scythe,
        &mut Xoshiro256PlusPlus::seed_from_u64(201),
    );
    assert!(
        (plan_scythe.allocations[0].estimated_wall_hours - 1.0).abs() < 1e-6,
        "H2-PASSIVE-2: estimator must preserve FarmersScythe equipment (-50% -> 1.0h) while stripping 0-stock consuming toolbelt (got {})",
        plan_scythe.allocations[0].estimated_wall_hours
    );
    assert!(
        (out_scythe.passive_wall_hours - 1.0).abs() < 1e-6,
        "H2-PASSIVE-2: Farming sim must preserve FarmersScythe equipment (-50% -> 1.0h) while stripping 0-stock consuming toolbelt (got {})",
        out_scythe.passive_wall_hours
    );

    // 2b. Disabled `potion` must NOT shadow enabled `Infinite` `extra_consumables` sharing the same `item_id`.
    let mut shadow_lo = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:FarmSpeedPot".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: None,
            enabled: false,
        }),
        ..SkillLoadout::default()
    };
    shadow_lo.extra_consumables.insert(
        "MelvorBase:FarmingPotionSlot".to_string(),
        ConsumableSlotConfig::new("MelvorBase:FarmSpeedPot", DepletionMode::Infinite),
    );
    let prof_shadow = make_prof(shadow_lo, &[]);
    let plan_shadow = partition_passive_slots(
        &catalog,
        &prof_shadow,
        std::slice::from_ref(&demand),
        &schedule,
        false,
    );
    let out_shadow = simulate_passive_trial(
        &catalog,
        &prof_shadow,
        &plan_shadow,
        &mut Xoshiro256PlusPlus::seed_from_u64(202),
    );
    assert!(
        (plan_shadow.allocations[0].estimated_wall_hours - 1.0).abs() < 1e-6,
        "H2-PASSIVE-2: disabled potion must not shadow enabled Infinite extra_consumables in estimator (got {})",
        plan_shadow.allocations[0].estimated_wall_hours
    );
    assert!(
        (out_shadow.passive_wall_hours - 1.0).abs() < 1e-6,
        "H2-PASSIVE-2: disabled potion must not shadow enabled Infinite extra_consumables in Farming sim (got {})",
        out_shadow.passive_wall_hours
    );

    // 2c. Non-consuming `extra_consumables` parity between estimator and Farming sim (Deplete @ 0 stock stays active when enabled, stripped when disabled).
    let mut non_cons_lo = SkillLoadout::default();
    non_cons_lo.extra_consumables.insert(
        "MelvorBase:FarmingUtility1".to_string(),
        ConsumableSlotConfig::new("MelvorBase:StaticFarmCharm", DepletionMode::Deplete),
    );
    let prof_nc = make_prof(non_cons_lo, &[]);
    let plan_nc = partition_passive_slots(
        &catalog,
        &prof_nc,
        std::slice::from_ref(&demand),
        &schedule,
        false,
    );
    let out_nc = simulate_passive_trial(
        &catalog,
        &prof_nc,
        &plan_nc,
        &mut Xoshiro256PlusPlus::seed_from_u64(203),
    );
    assert!(
        (plan_nc.allocations[0].estimated_wall_hours - 1.0).abs() < 1e-6
            && (out_nc.passive_wall_hours - 1.0).abs() < 1e-6,
        "H2-PASSIVE-2: enabled non-consuming extra_consumables must stay active in BOTH estimator ({}) and Farming sim ({})",
        plan_nc.allocations[0].estimated_wall_hours,
        out_nc.passive_wall_hours
    );

    // 2d. `FarmLantern` equipment + extra_consumables stripping preserved (`R1-A-P1-1`).
    for (label, qty, cfg) in [
        (
            "disabled",
            10_u64,
            ConsumableSlotConfig {
                item_id: "MelvorBase:FarmLantern".to_string(),
                depletion_mode: DepletionMode::Deplete,
                quantity_override: None,
                enabled: false,
            },
        ),
        (
            "quantity_override=0",
            10_u64,
            ConsumableSlotConfig {
                item_id: "MelvorBase:FarmLantern".to_string(),
                depletion_mode: DepletionMode::Deplete,
                quantity_override: Some(0),
                enabled: true,
            },
        ),
        (
            "0-stock Deplete",
            0_u64,
            ConsumableSlotConfig::new("MelvorBase:FarmLantern", DepletionMode::Deplete),
        ),
    ] {
        let mut lo = SkillLoadout::default();
        lo.equipment.insert(
            "MelvorBase:Offhand".to_string(),
            "MelvorBase:FarmLantern".to_string(),
        );
        lo.extra_consumables
            .insert("MelvorBase:Offhand".to_string(), cfg);
        let prof = make_prof(lo, &[("MelvorBase:FarmLantern", qty)]);
        let plan = partition_passive_slots(
            &catalog,
            &prof,
            std::slice::from_ref(&demand),
            &schedule,
            false,
        );
        let out = simulate_passive_trial(
            &catalog,
            &prof,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(204),
        );
        assert!(
            (plan.allocations[0].estimated_wall_hours - 2.0).abs() < 1e-6
                && (out.passive_wall_hours - 2.0).abs() < 1e-6,
            "H2-PASSIVE-2 / R1-A-P1-1: {label} FarmLantern must strip both extra_consumables and Offhand equipment (est={}, sim={})",
            plan.allocations[0].estimated_wall_hours,
            out.passive_wall_hours
        );
    }
    let mut stocked_lo = SkillLoadout::default();
    stocked_lo.equipment.insert(
        "MelvorBase:Offhand".to_string(),
        "MelvorBase:FarmLantern".to_string(),
    );
    stocked_lo.extra_consumables.insert(
        "MelvorBase:Offhand".to_string(),
        ConsumableSlotConfig::new("MelvorBase:FarmLantern", DepletionMode::Deplete),
    );
    let prof_stocked = make_prof(stocked_lo, &[("MelvorBase:FarmLantern", 10)]);
    let plan_stocked = partition_passive_slots(
        &catalog,
        &prof_stocked,
        std::slice::from_ref(&demand),
        &schedule,
        false,
    );
    assert!(
        (plan_stocked.allocations[0].estimated_wall_hours - 1.0).abs() < 1e-6,
        "H2-PASSIVE-2 positive control: stocked enabled FarmLantern must halve wall hours to 1.0h"
    );
}

#[test]
fn test_h2_agil_1_agility_course_completion_drains_aurora() {
    let mut catalog = GameCatalog::default();
    catalog.astrology_bonuses_events.insert(
        "MelvorBase:Aurora".to_string(),
        AstrologyBonusesEvent {
            id: "MelvorBase:Aurora".to_string(),
            display_name: "Aurora".to_string(),
            icon: String::new(),
            event_type: "MelvorBase:RareEvent".to_string(),
            chance: 1.0,
            bonuses: None,
            charges: 100,
            consumes_on: vec![TypedData {
                kind: "MelvorBase:GlobalActionPerformed".to_string(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:EventBus", "Component": "Bus" },
                    "IsSubAction": false
                }),
            }],
            requirements: Vec::new(),
        },
    );
    for oid in ["test:Obs1", "test:Obs2"] {
        catalog.agility_obstacles.insert(
            oid.to_string(),
            AgilityObstacle {
                id: oid.to_string(),
                display_name: oid.to_string(),
                icon: String::new(),
                base_interval: 1000.0,
                technique: Some("MelvorBase:Jumping".to_string()),
                difficulty: 0.0,
                damage: 0.0,
                is_trap: false,
                shortcut_costs: None,
                shortcut_requirements: Vec::new(),
            },
        );
    }
    catalog.agility_course_paths.insert(
        "test:PathTwo".to_string(),
        AgilityCoursePath {
            id: "test:PathTwo".to_string(),
            display_name: "Two Obstacle Path".to_string(),
            obstacles: vec!["test:Obs1".to_string(), "test:Obs2".to_string()],
            base_experience: 10.0,
            base_technique_experience: 0.0,
            random_obstacle_products: Vec::new(),
        },
    );
    catalog.agility_course_paths.insert(
        "test:PathOne".to_string(),
        AgilityCoursePath {
            id: "test:PathOne".to_string(),
            display_name: "One Obstacle Path".to_string(),
            obstacles: vec!["test:Obs1".to_string()],
            base_experience: 10.0,
            base_technique_experience: 0.0,
            random_obstacle_products: Vec::new(),
        },
    );
    catalog.agility_courses.insert(
        "test:Course".to_string(),
        AgilityCourse {
            id: "test:Course".to_string(),
            display_name: "Test Course".to_string(),
            icon: String::new(),
            location: String::new(),
            paths: vec!["test:PathTwo".to_string(), "test:PathOne".to_string()],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: Vec::new(),
            gives_technique_xp: false,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let run_courses = |path_id: &str, courses: u64, with_shortcut: bool| {
        let mut profile = PlayerProfile::default();
        profile.set_skill_progress("MelvorBase:Agility", 99, 0.0);
        profile.active_astrology_bonus_event = Some(ActiveAstrologyBonusEvent {
            event_id: "MelvorBase:Aurora".to_string(),
            charges_left: 20,
            is_activated: true,
        });
        if with_shortcut {
            profile.agility_shortcuts.insert("test:Obs1".to_string());
        }
        simulate_skill_trial(
            &catalog,
            &profile,
            &SkillLoadout::default(),
            &SkillActionTarget::Agility {
                course_id: "test:Course".to_string(),
                path_id: path_id.to_string(),
            },
            &SkillSimConfig {
                stop_condition: StopCondition::Actions(courses),
                progression_mode: ProgressionMode::FrozenSnapshot,
                max_duration_hours: 10.0,
                stop_on_death: false,
                ..SkillSimConfig::default()
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(301),
        )
    };

    // Per DLL `AgilityObstacleAttemptedEventArgs` (`isSubAction: true`) and
    // `AgilityActionComponent.CourseCompletedHandler` (does not publish `EventBus.ActionPerformed`),
    // `GlobalActionPerformed` triggers requiring `IsSubAction: false` (e.g. Aurora) must NOT drain
    // charges on obstacle attempts or course completions.
    let out_two = run_courses("test:PathTwo", 2, false);
    assert_eq!(out_two.actions_completed, 2);
    assert_eq!(
        out_two
            .final_active_astrology_bonus_event
            .as_ref()
            .map(|e| e.charges_left),
        Some(20),
        "DLL parity: 2-obstacle Agility course must not drain IsSubAction=false Aurora charges"
    );

    let out_one = run_courses("test:PathOne", 3, false);
    assert_eq!(out_one.actions_completed, 3);
    assert_eq!(
        out_one
            .final_active_astrology_bonus_event
            .as_ref()
            .map(|e| e.charges_left),
        Some(20),
        "DLL parity: 1-obstacle Agility course must not drain IsSubAction=false Aurora charges"
    );

    let out_shortcut = run_courses("test:PathOne", 3, true);
    assert_eq!(out_shortcut.actions_completed, 3);
    assert_eq!(
        out_shortcut
            .final_active_astrology_bonus_event
            .as_ref()
            .map(|e| e.charges_left),
        Some(20),
        "DLL parity: 1-obstacle shortcut Agility course must not drain IsSubAction=false Aurora charges"
    );
}

#[test]
fn test_h2_comb_1_scent_of_blood_effect_context_excluded_from_general_char_queries() {
    let mut catalog = GameCatalog::default();

    let mut scent = make_effect_def("MelvorBase:ScentOfBlood", true);
    scent.default_turns = Some(3);
    scent.modifiers = Shared::from(vec![
        comp_mod(
            "MelvorBase:Character",
            "PercentMaxHit",
            0.05,
            Some(json!({ "Effect": "MelvorBase:Bleed" })),
        ),
        comp_mod(
            "MelvorBase:Character",
            "PercentAttackInterval",
            -0.05,
            Some(json!({ "Effect": "MelvorBase:Bleed" })),
        ),
    ]);
    catalog
        .turn_counting_effects
        .insert(scent.id.clone(), scent);

    let mut general = make_effect_def("test:GeneralBuff", true);
    general.default_turns = Some(3);
    general.modifiers = Shared::from(vec![comp_mod(
        "MelvorBase:Character",
        "PercentMaxHit",
        0.10,
        None,
    )]);
    catalog
        .turn_counting_effects
        .insert(general.id.clone(), general);

    let mut store = CombatEffectsStore::default();
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(401);
    let roll = FormulaRollInput {
        min_hit: 10,
        max_hit: 100,
        current_hp: 200,
        max_hp: 200,
        last_attack_damage_dealt: 0,
    };
    let applied = store.apply_effect(
        &catalog,
        &ConfiguredEffectSpec {
            kind: EffectKind::TurnCounting,
            effect_id: "MelvorBase:ScentOfBlood".to_string(),
            turns: Some(3),
            attacks: None,
            stacks_to_add: None,
            min_stacks: None,
            max_stacks: None,
        },
        CombatSide::Player,
        CombatSide::Player,
        0,
        false,
        0.0,
        roll,
        roll,
        "MelvorBase:Normal",
        false,
        false,
        false,
        &mut rng,
    );
    assert!(applied.applied_or_reapplied);

    let mods = compute_dynamic_char_mods(
        &store,
        CombatSide::Player,
        "MelvorBase:Melee",
        "MelvorBase:Slash",
        "MelvorBase:Neutral",
        &["MelvorBase:Normal".to_string()],
        "MelvorBase:Melee",
        "MelvorBase:Slash",
        "MelvorBase:Neutral",
    );
    assert_eq!(
        mods.percent_max_hit, 0.0,
        "H2-COMB-1: LocalContext.Effect (Bleed) PercentMaxHit on ScentOfBlood must not match general Character queries"
    );
    assert_eq!(
        mods.percent_attack_interval, 0.0,
        "H2-COMB-1: LocalContext.Effect (Bleed) PercentAttackInterval on ScentOfBlood must not match general Character queries"
    );

    // Positive control: unscoped Character modifier IS included.
    store.apply_effect(
        &catalog,
        &ConfiguredEffectSpec {
            kind: EffectKind::TurnCounting,
            effect_id: "test:GeneralBuff".to_string(),
            turns: Some(3),
            attacks: None,
            stacks_to_add: None,
            min_stacks: None,
            max_stacks: None,
        },
        CombatSide::Player,
        CombatSide::Player,
        0,
        false,
        0.0,
        roll,
        roll,
        "MelvorBase:Normal",
        false,
        false,
        false,
        &mut rng,
    );
    let mods_with_general = compute_dynamic_char_mods(
        &store,
        CombatSide::Player,
        "MelvorBase:Melee",
        "MelvorBase:Slash",
        "MelvorBase:Neutral",
        &["MelvorBase:Normal".to_string()],
        "MelvorBase:Melee",
        "MelvorBase:Slash",
        "MelvorBase:Neutral",
    );
    assert!(
        (mods_with_general.percent_max_hit - 0.10).abs() < 1e-9,
        "Positive control: unscoped Character modifier must apply cleanly"
    );
}

#[test]
fn test_h2_comb_2_disabled_infinite_extra_consumable_falls_back_to_deplete() {
    let mut catalog = GameCatalog::default();
    catalog.equipment_slots.insert(
        "MelvorBase:Offhand".to_string(),
        EquipmentSlot {
            id: "MelvorBase:Offhand".to_string(),
            display_name: "Offhand".to_string(),
            fits_type: "MelvorBase:Offhand".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    catalog.toolbelt_slots.insert(
        "MelvorBase:CombatUtility1".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:CombatUtility1".to_string(),
            display_name: "Combat Utility 1".to_string(),
            skill_id: Some("MelvorBase:Combat".to_string()),
            fits_type: "MelvorBase:CombatUtility".to_string(),
            unlock_requirements: Vec::new(),
        },
    );

    let mut lantern = make_item("test:LitLantern");
    lantern.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Offhand".to_string(),
        occupies_slots: vec!["MelvorBase:Offhand".to_string()],
        requirements: Vec::new(),
        stats: CombatStatsBlock::default(),
        bonuses: None,
        can_equip_quantity: true,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:CharacterAttacked".to_string(),
            data: json!({ "Chance": 1.0 }),
        }],
    });
    catalog.items.insert(lantern.id.clone(), lantern);

    let mut charm = make_item("test:CombatCharm");
    charm.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:CombatUtility".to_string(),
        requirements: Vec::new(),
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:CharacterAttacked".to_string(),
            data: json!({ "Chance": 1.0 }),
        }],
    });
    catalog.items.insert(charm.id.clone(), charm);

    let enemy = Enemy {
        id: "test:Target".to_string(),
        display_name: "Target".to_string(),
        icon: String::new(),
        levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 100)]),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 2400.0)]),
            ..CombatStatsBlock::default()
        },
        damage_type: None,
        element: None,
        stances: Vec::new(),
        drops: DropPool::default(),
        attacks: Vec::new(),
        passives: Vec::new(),
        requirements: Vec::new(),
        display_requirements: Vec::new(),
        ignore_completion: false,
    };
    catalog.enemies.insert(enemy.id.clone(), enemy.clone());

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hitpoints", 20, 0.0);

    let mut disabled_lo = SkillLoadout::default();
    disabled_lo.equipment.insert(
        "MelvorBase:Offhand".to_string(),
        "test:LitLantern".to_string(),
    );
    disabled_lo.toolbelt.insert(
        "MelvorBase:CombatUtility1".to_string(),
        "test:CombatCharm".to_string(),
    );
    disabled_lo.extra_consumables.insert(
        "MelvorBase:Offhand".to_string(),
        ConsumableSlotConfig {
            item_id: "test:LitLantern".to_string(),
            depletion_mode: DepletionMode::Infinite,
            quantity_override: None,
            enabled: false,
        },
    );
    disabled_lo.extra_consumables.insert(
        "MelvorBase:CombatUtility1".to_string(),
        ConsumableSlotConfig {
            item_id: "test:CombatCharm".to_string(),
            depletion_mode: DepletionMode::Infinite,
            quantity_override: None,
            enabled: false,
        },
    );

    let cfg = CombatSimConfig::default();
    let open_mask = ActiveConsumableMask {
        food_active: false,
        ammo_active: false,
        potion_active: false,
        imbuement_active: false,
        active_prayer_slots: BTreeSet::new(),
        depleted_items: BTreeSet::new(),
    };
    let snap_disabled = build_fight_snapshot(
        &catalog,
        &profile,
        &disabled_lo,
        &open_mask,
        &enemy,
        "",
        None,
        false,
        &cfg,
    );
    let lantern_mode = snap_disabled
        .player_consumable_triggers
        .iter()
        .find(|t| t.item_id == "test:LitLantern")
        .map(|t| t.depletion_mode);
    let charm_mode = snap_disabled
        .player_consumable_triggers
        .iter()
        .find(|t| t.item_id == "test:CombatCharm")
        .map(|t| t.depletion_mode);
    assert_eq!(
        lantern_mode,
        Some(DepletionMode::Deplete),
        "H2-COMB-2: disabled Infinite extra_consumables lantern must fall back to Deplete"
    );
    assert_eq!(
        charm_mode,
        Some(DepletionMode::Deplete),
        "H2-COMB-2: disabled Infinite extra_consumables toolbelt item must fall back to Deplete"
    );

    // Positive control: enabling the Infinite extra_consumables resolves to Infinite.
    let mut enabled_lo = disabled_lo.clone();
    for c in enabled_lo.extra_consumables.values_mut() {
        c.enabled = true;
    }
    let snap_enabled = build_fight_snapshot(
        &catalog,
        &profile,
        &enabled_lo,
        &open_mask,
        &enemy,
        "",
        None,
        false,
        &cfg,
    );
    assert_eq!(
        snap_enabled
            .player_consumable_triggers
            .iter()
            .find(|t| t.item_id == "test:LitLantern")
            .map(|t| t.depletion_mode),
        Some(DepletionMode::Infinite)
    );
    assert_eq!(
        snap_enabled
            .player_consumable_triggers
            .iter()
            .find(|t| t.item_id == "test:CombatCharm")
            .map(|t| t.depletion_mode),
        Some(DepletionMode::Infinite)
    );
}

#[test]
fn test_h2_comb_3_chained_stun_effect_in_combat_trial() {
    let mut catalog = GameCatalog::default();
    let mut stun = make_effect_def("test:ChainedStun", false);
    stun.default_turns = Some(1);
    catalog.stun_effects.insert(stun.id.clone(), stun);

    let mut delayed = make_effect_def("test:DelayedStun", false);
    delayed.default_turns = Some(1);
    delayed.removal_effect = Some(json!({
        "Type": "MelvorBase:Stun",
        "Data": {
            "Effect": "test:ChainedStun",
            "Configuration": { "Turns": 1 }
        }
    }));
    catalog
        .turn_counting_effects
        .insert(delayed.id.clone(), delayed);

    catalog.attacks.insert(
        "test:DelayStunAttack".to_string(),
        Attack {
            id: "test:DelayStunAttack".to_string(),
            display_name: "Delay Stun".to_string(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 100,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 1 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: Vec::new(),
            on_hit_effects: vec![json!({
                "Effect": {
                    "Type": "MelvorBase:TurnCounting",
                    "Data": {
                        "Effect": "test:DelayedStun",
                        "Configuration": { "Turns": 1 }
                    }
                },
                "Chance": 1.0,
                "AppliesTo": "Target"
            })],
        },
    );
    catalog.enemies.insert(
        "test:StunCaster".to_string(),
        Enemy {
            id: "test:StunCaster".to_string(),
            display_name: "Stun Caster".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 80)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 1000.0)]),
                ..CombatStatsBlock::default()
            },
            damage_type: None,
            element: None,
            stances: Vec::new(),
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "test:DelayStunAttack".to_string(),
                chance: 1.0,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hitpoints", 99, 0.0);
    profile.set_skill_progress("MelvorBase:Attack", 1, 0.0);
    profile.set_skill_progress("MelvorBase:Strength", 1, 0.0);

    let cfg = CombatSimConfig {
        max_duration_hours: 0.25,
        ..CombatSimConfig::default()
    };
    let out = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &CombatTarget::Enemy("test:StunCaster".to_string()),
        CombatStopCondition::DurationHours(0.05),
        None,
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(501),
    );
    assert!(
        out.stop_reason != CombatStopReason::PlayerDied,
        "player with 99 HP should survive 1-damage enemy; got {:?}",
        out.stop_reason
    );
    assert!(
        out.effects_applied
            .get("test:ChainedStun")
            .copied()
            .unwrap_or(0)
            >= 1,
        "H2-COMB-3: TurnCounting removal_effect must apply chained StunEffect during combat"
    );
}

#[test]
fn test_h2_comb_4_micro_bracket_key_differs_on_farming_consumable_mode_and_stock() {
    let base_loadout = SkillLoadout::default();
    let mask = ActiveConsumableMask {
        food_active: false,
        ammo_active: false,
        potion_active: false,
        imbuement_active: false,
        active_prayer_slots: BTreeSet::new(),
        depleted_items: BTreeSet::new(),
    };
    let cfg = CombatSimConfig::default();

    let key_for = |profile: &PlayerProfile| {
        build_bracket_key(
            profile,
            &base_loadout,
            &mask,
            "test:Enemy",
            None,
            false,
            &cfg,
        )
    };

    // 1. Farming potion: Deplete @ 0 stock vs Deplete @ 5 stock vs Infinite @ 0 stock
    let mut prof_pot_zero = PlayerProfile::default();
    prof_pot_zero.skill_loadouts.insert(
        "MelvorBase:Farming".to_string(),
        SkillLoadout {
            potion: Some(ConsumableSlotConfig::new(
                "MelvorBase:FarmPot",
                DepletionMode::Deplete,
            )),
            ..SkillLoadout::default()
        },
    );
    let mut prof_pot_stocked = prof_pot_zero.clone();
    prof_pot_stocked
        .owned_pool
        .set_consumable_quantity("MelvorBase:FarmPot", 5);
    let mut prof_pot_more_stock = prof_pot_zero.clone();
    prof_pot_more_stock
        .owned_pool
        .set_consumable_quantity("MelvorBase:FarmPot", 10);
    let mut prof_pot_inf = prof_pot_zero.clone();
    prof_pot_inf
        .skill_loadouts
        .get_mut("MelvorBase:Farming")
        .unwrap()
        .potion
        .as_mut()
        .unwrap()
        .depletion_mode = DepletionMode::Infinite;

    assert_ne!(
        key_for(&prof_pot_zero),
        key_for(&prof_pot_stocked),
        "H2-COMB-4: MicroBracketKey must differ when Farming Deplete potion flips from 0 stock to positive stock"
    );
    assert_eq!(
        key_for(&prof_pot_stocked),
        key_for(&prof_pot_more_stock),
        "H2-COMB-4: MicroBracketKey should stay stable across positive stock levels when Farming potion remains active"
    );
    assert_ne!(
        key_for(&prof_pot_zero),
        key_for(&prof_pot_inf),
        "H2-COMB-4: MicroBracketKey must differ between Deplete@0 and Infinite@0 Farming potion"
    );

    // 2. Farming extra_consumables: Deplete @ 0 stock vs stocked vs Infinite vs quantity_override=Some(3)
    let mut prof_ext_zero = PlayerProfile::default();
    let mut ext_lo = SkillLoadout::default();
    ext_lo.extra_consumables.insert(
        "MelvorBase:FarmingUtility1".to_string(),
        ConsumableSlotConfig::new("MelvorBase:FarmCharm", DepletionMode::Deplete),
    );
    prof_ext_zero
        .skill_loadouts
        .insert("MelvorBase:Farming".to_string(), ext_lo);

    let mut prof_ext_stocked = prof_ext_zero.clone();
    prof_ext_stocked
        .owned_pool
        .set_consumable_quantity("MelvorBase:FarmCharm", 5);
    let mut prof_ext_inf = prof_ext_zero.clone();
    prof_ext_inf
        .skill_loadouts
        .get_mut("MelvorBase:Farming")
        .unwrap()
        .extra_consumables
        .get_mut("MelvorBase:FarmingUtility1")
        .unwrap()
        .depletion_mode = DepletionMode::Infinite;
    let mut prof_ext_ov = prof_ext_zero.clone();
    prof_ext_ov
        .skill_loadouts
        .get_mut("MelvorBase:Farming")
        .unwrap()
        .extra_consumables
        .get_mut("MelvorBase:FarmingUtility1")
        .unwrap()
        .quantity_override = Some(3);

    assert_ne!(
        key_for(&prof_ext_zero),
        key_for(&prof_ext_stocked),
        "H2-COMB-4: MicroBracketKey must differ when Farming Deplete extra_consumables flips from 0 stock to positive stock"
    );
    assert_ne!(
        key_for(&prof_ext_zero),
        key_for(&prof_ext_inf),
        "H2-COMB-4: MicroBracketKey must differ between Deplete@0 and Infinite@0 Farming extra_consumables"
    );
    assert_ne!(
        key_for(&prof_ext_zero),
        key_for(&prof_ext_ov),
        "H2-COMB-4: MicroBracketKey must differ when Farming Deplete extra_consumables gains positive quantity_override"
    );
}

#[test]
fn test_h2_float_1_non_finite_lag_duration_and_max_duration_terminate_cleanly() {
    // 1. Passive Farming + Ranching with NaN / Inf manual_checkin_lag_hours and duration_hours
    let farm_cat = make_farming_catalog();
    let schedule_cap = AfkSchedule::SingleWindow {
        hours: 8.0,
        offline_cap_hours: Some(4.0),
    };
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let mut prof = PlayerProfile::default();
        prof.set_skill_progress("MelvorBase:Farming", 99, 0.0);
        prof.farming
            .unlocked_plots
            .insert("MelvorBase:Allotment1".to_string());
        prof.farming.manual_checkin_lag_hours = bad;

        let demand = PassiveDemand::farming("MelvorBase:Potato", 10);
        let plan = partition_passive_slots(
            &farm_cat,
            &prof,
            std::slice::from_ref(&demand),
            &AfkSchedule::Continuous,
            false,
        );
        let horizon = passive_rate_horizon(&farm_cat, &prof, &plan, &plan.allocations[0], 0.1);
        let out = simulate_passive_trial(
            &farm_cat,
            &prof,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(601),
        );
        assert!(
            plan.allocations[0].estimated_wall_hours.is_finite()
                && horizon.is_finite()
                && out.passive_wall_hours.is_finite(),
            "H2-FLOAT-1: Farming must stay finite for manual_checkin_lag_hours={bad:?}"
        );

        let bad_dur_demand =
            PassiveDemand::farming("MelvorBase:Potato", 0).with_duration_hours(bad);
        let bad_dur_plan = partition_passive_slots(
            &farm_cat,
            &prof,
            std::slice::from_ref(&bad_dur_demand),
            &schedule_cap,
            false,
        );
        let bad_dur_out = simulate_passive_trial(
            &farm_cat,
            &prof,
            &bad_dur_plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(602),
        );
        assert!(
            bad_dur_plan.allocations[0].estimated_wall_hours.is_finite()
                && bad_dur_plan.allocations[0].estimated_wall_hours == 0.0
                && bad_dur_out.passive_wall_hours.is_finite(),
            "H2-FLOAT-1: Farming duration_hours={bad:?} (qty=0) must sanitize estimated_wall_hours and output to 0.0"
        );

        let bad_dur_qty_demand =
            PassiveDemand::farming("MelvorBase:Potato", 5).with_duration_hours(bad);
        let bad_dur_qty_plan = partition_passive_slots(
            &farm_cat,
            &prof,
            std::slice::from_ref(&bad_dur_qty_demand),
            &schedule_cap,
            false,
        );
        assert!(
            bad_dur_qty_plan.allocations[0]
                .estimated_wall_hours
                .is_finite()
                && bad_dur_qty_plan.allocations[0].estimated_wall_hours == 0.0,
            "H2-FLOAT-1: Farming duration_hours={bad:?} (qty>0) must sanitize estimated_wall_hours to 0.0"
        );
    }

    // GrainMill and Ranching estimators must also sanitize non-finite duration_hours_cap to 0.0.
    let mut gm_cat = GameCatalog::default();
    for id in ["MelvorBase:Wheat", "MelvorBase:Flour"] {
        gm_cat.items.insert(id.to_string(), make_item(id));
    }
    gm_cat.grain_mills.insert(
        "MelvorBase:Mill1".to_string(),
        GrainMill {
            id: "MelvorBase:Mill1".to_string(),
            display_name: "Mill 1".to_string(),
            icon: String::new(),
            storage_items: vec!["MelvorBase:Wheat".to_string()],
            requirements: Vec::new(),
        },
    );
    gm_cat.grain_mill_recipes.insert(
        "MelvorBase:GrindFlour".to_string(),
        GrainMillRecipe {
            id: "MelvorBase:GrindFlour".to_string(),
            display_name: "Grind Flour".to_string(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            product: ItemQty {
                item_id: "MelvorBase:Flour".to_string(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Wheat".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let mut gm_prof = PlayerProfile::default();
    gm_prof.set_skill_progress("MelvorBase:Farming", 99, 0.0);
    gm_prof
        .owned_pool
        .set_bank_quantity("MelvorBase:Wheat", 100);
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for qty in [0u64, 5u64] {
            let gm_demand =
                PassiveDemand::grain_mill("MelvorBase:GrindFlour", qty).with_duration_hours(bad);
            let gm_plan = partition_passive_slots(
                &gm_cat,
                &gm_prof,
                std::slice::from_ref(&gm_demand),
                &schedule_cap,
                false,
            );
            assert_eq!(
                gm_plan.allocations[0].estimated_wall_hours, 0.0,
                "H2-FLOAT-1: GrainMill duration_hours={bad:?} qty={qty} must sanitize to 0.0"
            );
        }
    }

    let ranch_cap_cat = make_bee_ranching_catalog();
    let ranch_cap_prof = make_ranching_profile();
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for qty in [0u64, 5u64] {
            let r_demand =
                PassiveDemand::ranching("MelvorBase:Bee", Some("MelvorBase:Honey".into()), qty)
                    .with_duration_hours(bad);
            let r_plan = partition_passive_slots(
                &ranch_cap_cat,
                &ranch_cap_prof,
                std::slice::from_ref(&r_demand),
                &schedule_cap,
                false,
            );
            assert_eq!(
                r_plan.allocations[0].estimated_wall_hours, 0.0,
                "H2-FLOAT-1: Ranching duration_hours={bad:?} qty={qty} must sanitize to 0.0"
            );
        }
    }

    // Immortal Ranching animal (lifespan_interval = 0.0 -> lifespan_hours = INF) under offline cap
    let mut ranch_cat = make_bee_ranching_catalog();
    ranch_cat
        .ranching_animals
        .get_mut("MelvorBase:Bee")
        .unwrap()
        .lifespan_interval = 0.0;
    let mut ranch_prof = make_ranching_profile();
    ranch_prof.ranching.manual_checkin_lag_hours = f64::NAN;
    let ranch_demand =
        PassiveDemand::ranching("MelvorBase:Bee", Some("MelvorBase:Honey".to_string()), 0)
            .with_duration_hours(4.0);
    let ranch_plan = partition_passive_slots(
        &ranch_cat,
        &ranch_prof,
        std::slice::from_ref(&ranch_demand),
        &schedule_cap,
        false,
    );
    let ranch_horizon = passive_rate_horizon(
        &ranch_cat,
        &ranch_prof,
        &ranch_plan,
        &ranch_plan.allocations[0],
        0.1,
    );
    let ranch_out = simulate_passive_trial(
        &ranch_cat,
        &ranch_prof,
        &ranch_plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(603),
    );
    assert!(
        ranch_horizon.is_finite() && ranch_out.passive_wall_hours.is_finite(),
        "H2-FLOAT-1: Immortal Ranching animal + NaN lag under offline cap must stay finite"
    );

    // 2. Combat & Slayer with NaN / Inf max_duration_hours and DurationHours
    let mut combat_cat = GameCatalog::default();
    combat_cat.attacks.insert(
        "test:Poke".to_string(),
        Attack {
            id: "test:Poke".to_string(),
            display_name: "Poke".to_string(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 100,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 1 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    combat_cat.enemies.insert(
        "test:Slime".to_string(),
        Enemy {
            id: "test:Slime".to_string(),
            display_name: "Slime".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 10)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 2000.0)]),
                ..CombatStatsBlock::default()
            },
            damage_type: None,
            element: None,
            stances: Vec::new(),
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "test:Poke".to_string(),
                chance: 1.0,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );
    combat_cat.combat_areas.insert(
        "test:SlimeArea".to_string(),
        CombatArea {
            id: "test:SlimeArea".to_string(),
            display_name: "Slime Area".to_string(),
            icon: String::new(),
            category: "MelvorBase:CombatAreas".to_string(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["test:Slime".to_string()],
            passives: Vec::new(),
            effect: None,
            rewards: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    combat_cat.slayer_masters.insert(
        "test:Master".to_string(),
        SlayerMaster {
            id: "test:Master".to_string(),
            display_name: "Test Master".to_string(),
            icon: String::new(),
            areas: vec!["test:SlimeArea".to_string()],
            unlock_requirements: Vec::new(),
            base_task_length: 3,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".to_string(),
                quantity: 0,
            },
            block_slots: Vec::new(),
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".to_string(),
                quantity: 0,
            },
            reward_currency: "MelvorBase:SlayerCoins".to_string(),
        },
    );

    let mut combat_prof = PlayerProfile::default();
    combat_prof.set_skill_progress("MelvorBase:Hitpoints", 50, 0.0);
    combat_prof.set_skill_progress("MelvorBase:Attack", 50, 0.0);
    combat_prof.set_skill_progress("MelvorBase:Strength", 50, 0.0);
    combat_prof.set_skill_progress("MelvorBase:Slayer", 50, 0.0);

    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let cfg = CombatSimConfig {
            max_duration_hours: bad,
            ..CombatSimConfig::default()
        };

        let combat_kills = simulate_combat_trial_with_config(
            &combat_cat,
            &combat_prof,
            &SkillLoadout::default(),
            &CombatTarget::Enemy("test:Slime".to_string()),
            CombatStopCondition::Kills(1),
            None,
            &cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(604),
        );
        assert_eq!(combat_kills.stop_reason, CombatStopReason::KillsReached);
        assert!(combat_kills.elapsed_hours.is_finite());

        let combat_dur = simulate_combat_trial_with_config(
            &combat_cat,
            &combat_prof,
            &SkillLoadout::default(),
            &CombatTarget::Enemy("test:Slime".to_string()),
            CombatStopCondition::DurationHours(bad),
            None,
            &cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(605),
        );
        assert_eq!(combat_dur.stop_reason, CombatStopReason::DurationReached);
        assert!(combat_dur.elapsed_hours.is_finite());

        let slayer_kills = simulate_slayer_master_trial_with_config(
            &combat_cat,
            &combat_prof,
            "test:Master",
            SlayerStopCondition::Kills(1),
            None,
            &cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(606),
        );
        assert_eq!(slayer_kills.stop_reason, CombatStopReason::KillsReached);
        assert!(slayer_kills.elapsed_hours.is_finite());

        let slayer_dur = simulate_slayer_master_trial_with_config(
            &combat_cat,
            &combat_prof,
            "test:Master",
            SlayerStopCondition::DurationHours(bad),
            None,
            &cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(607),
        );
        assert_eq!(slayer_dur.stop_reason, CombatStopReason::DurationReached);
        assert!(slayer_dur.elapsed_hours.is_finite());
    }
}

fn tree_metrics(node: &NodeReport, depth: usize, total: &mut usize, max_depth: &mut usize) {
    *total += 1;
    *max_depth = (*max_depth).max(depth);
    for child in &node.children {
        tree_metrics(child, depth + 1, total, max_depth);
    }
}

fn find_tree_node<'a>(node: &'a NodeReport, item_id: &str) -> Option<&'a NodeReport> {
    if node.item_id == item_id {
        return Some(node);
    }
    for child in &node.children {
        if let Some(found) = find_tree_node(child, item_id) {
            return Some(found);
        }
    }
    None
}

fn tree_diagnostics(
    node: &NodeReport,
    depth: usize,
    deepest: &mut Vec<(usize, String)>,
    repeats: &mut BTreeMap<(String, String), usize>,
) {
    deepest.push((depth, node.node_path_key.clone()));
    *repeats
        .entry((node.item_id.clone(), node.source_id.clone()))
        .or_default() += 1;
    for child in &node.children {
        tree_diagnostics(child, depth + 1, deepest, repeats);
    }
}

#[test]
fn hunting_supply_pricing_does_not_overwrite_fast_trap_with_slower_byproduct_detour() {
    let mut catalog = GameCatalog::default();
    let make_trap = |id: &str, trap_type: &str| {
        let mut it = make_item(id);
        it.capabilities.hunting_trap = Some(HuntingTrapCapability {
            trap_type: trap_type.to_string(),
            trap_bonuses: Vec::new(),
            fail_bonuses: Vec::new(),
        });
        it
    };
    catalog.items.insert(
        "MelvorBase:TrapA".into(),
        make_trap("MelvorBase:TrapA", "trap_a"),
    );
    catalog.items.insert(
        "MelvorBase:TrapB".into(),
        make_trap("MelvorBase:TrapB", "trap_b"),
    );
    catalog.items.insert(
        "MelvorBase:TargetPelt".into(),
        make_item("MelvorBase:TargetPelt"),
    );
    catalog
        .items
        .insert("MelvorBase:SubPelt".into(), make_item("MelvorBase:SubPelt"));
    let mut gem = make_item("MelvorBase:RichGem");
    gem.sells_for.quantity = 100_000;
    catalog.items.insert("MelvorBase:RichGem".into(), gem);

    catalog.artisan_recipes.insert(
        "MelvorBase:MakeTrapAFast".into(),
        ArtisanRecipe {
            id: "MelvorBase:MakeTrapAFast".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Make Trap A Fast".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 1.0,
            base_interval: 1_000.0,
            steps: 1,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:TrapA".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );
    catalog.artisan_recipes.insert(
        "MelvorBase:MakeTrapASlow".into(),
        ArtisanRecipe {
            id: "MelvorBase:MakeTrapASlow".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Make Trap A Slow".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 1.0,
            base_interval: 100_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:SubPelt".into(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:TrapA".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );
    catalog.artisan_recipes.insert(
        "MelvorBase:MakeTrapB".into(),
        ArtisanRecipe {
            id: "MelvorBase:MakeTrapB".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Make Trap B".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 1.0,
            base_interval: 1_000.0,
            steps: 1,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:TrapB".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );
    catalog.hunting_animals.insert(
        "MelvorBase:AnimalA".into(),
        HuntingAnimal {
            id: "MelvorBase:AnimalA".into(),
            display_name: "Animal A".into(),
            icon: String::new(),
            location: String::new(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: Vec::new(),
            trap_type: Some("trap_a".into()),
            base_experience: 1.0,
            log_to_journal: false,
            base_journal_tracking_experience: 0.0,
            base_journal_trapping_experience: 0.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1_000.0,
            base_max_track_interval: 1_000.0,
            base_min_trap_interval: 1_000.0,
            base_max_trap_interval: 1_000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:TargetPelt".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            surveying_products: Vec::new(),
            rare_species: Vec::new(),
            base_rare_species_chance: 0.0,
            enable_trapless: false,
            trapless_bonuses: Vec::new(),
            trapless_requirements: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.hunting_animals.insert(
        "MelvorBase:AnimalB".into(),
        HuntingAnimal {
            id: "MelvorBase:AnimalB".into(),
            display_name: "Animal B".into(),
            icon: String::new(),
            location: String::new(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: Vec::new(),
            trap_type: Some("trap_b".into()),
            base_experience: 1.0,
            log_to_journal: false,
            base_journal_tracking_experience: 0.0,
            base_journal_trapping_experience: 0.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1_000.0,
            base_max_track_interval: 1_000.0,
            base_min_trap_interval: 1_000.0,
            base_max_trap_interval: 1_000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![
                ChanceItemQty {
                    item_id: "MelvorBase:SubPelt".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                },
                ChanceItemQty {
                    item_id: "MelvorBase:RichGem".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                },
            ],
            surveying_products: Vec::new(),
            rare_species: Vec::new(),
            base_rare_species_chance: 0.0,
            enable_trapless: false,
            trapless_bonuses: Vec::new(),
            trapless_requirements: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    let hunt_lo = SkillLoadout {
        trap: Some(ConsumableSlotConfig::new(
            "MelvorBase:TrapA",
            DepletionMode::SelfSustain,
        )),
        ..Default::default()
    };
    profile
        .skill_loadouts
        .insert("MelvorBase:Hunting".into(), hunt_lo);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "MelvorBase:TargetPelt".into(),
        },
    );
    req.mode = CalcMode::SteadyState;
    req.objective = ObjectiveMetric::TrueNetGpPerHr;
    req.stage1_trials = 4;
    req.stage2_trials = 4;
    let rep = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .expect("hunting supply chain");
    let trap_node = find_tree_node(&rep.root, "MelvorBase:TrapA").expect("TrapA child node");
    assert_eq!(
        trap_node.source_id, "recipe:MelvorBase:Smithing:MelvorBase:MakeTrapAFast",
        "fast base trap must not be overwritten by slower nested Hunting byproduct detour"
    );
    assert!(
        find_tree_node(&rep.root, "MelvorBase:TrapB").is_none(),
        "nested TrapB detour must not be selected when fast direct TrapA exists"
    );
}

#[test]
fn firemaking_no_bank_self_sustain_dags_stay_bounded_live_catalog() {
    let Some(base_cat) = real_catalog::real_catalog() else {
        return;
    };
    let catalog = Arc::new(base_cat.clone());
    let mut profile = PlayerProfile::default();
    for skill in catalog.skills.keys() {
        profile.set_skill_level(skill, 85);
    }
    for sp in catalog.shop_purchases.values() {
        if sp.id.to_lowercase().contains("autoeat") {
            profile.shop_purchases.insert(sp.id.clone(), 1);
        }
    }
    profile.farming.unlocked_plots = catalog.farming_plots.keys().cloned().collect();
    for pid in &profile.farming.unlocked_plots {
        profile.farming.plot_assignments.insert(
            pid.clone(),
            FarmingPlotAssignment {
                auto_harvest: true,
                auto_plant: true,
                ..Default::default()
            },
        );
    }
    profile.ranching.unlocked_lands = catalog.ranching_lands.keys().cloned().collect();
    profile.afk_schedule = AfkSchedule::Repeating(vec![6.0, 6.0, 12.0]);

    let mut combat = SkillLoadout::default();
    combat.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:MapleBow".to_string(),
    );
    combat.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:LobsterSandwich",
        DepletionMode::Deplete,
    ));
    combat.ammo = Some(ConsumableSlotConfig::new(
        "MelvorBase:MithrilArrows",
        DepletionMode::Deplete,
    ));
    combat.potion = Some(ConsumableSlotConfig::new(
        "MelvorBase:RangedPotionP1A",
        DepletionMode::Deplete,
    ));
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), combat);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:LobsterSandwich", 500);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:MithrilArrows", 5_000);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:RangedPotionP1A", 500);
    profile
        .owned_pool
        .mark_owned("MelvorBase:MapleBow".to_string());

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    for tid in [
        "MelvorBase:BlessedLog",
        "MelvorBase:BlessedCore",
        "MelvorBase:Brazier1",
        "MelvorBase:Brazier2",
        "MelvorBase:Brazier3",
        "MelvorBase:StonehopperSmokeOut",
    ] {
        let mut req = ChainRequest::new(
            profile.clone(),
            ChainTarget::SkillAction(SkillActionTarget::Firemaking {
                recipe_id: tid.to_string(),
            }),
        );
        req.mode = CalcMode::SteadyState;
        req.denominator = RateDenominator::WallClockMax;
        req.objective = ObjectiveMetric::TrueNetGpPerHr;
        req.preview_locked = true;
        req.no_bank_consumables = true;
        req.use_bank_for_submaterials = false;
        req.fund_gp = false;
        req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
        req.steady_state_hours = 1.0;
        req.afk_schedule = Some(AfkSchedule::Repeating(vec![6.0, 6.0, 12.0]));
        req.stage1_trials = 4;
        req.stage2_trials = 4;

        let t0 = Instant::now();
        let rep = runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .unwrap_or_else(|e| panic!("{tid} failed: {e:?}"));
        let elapsed_ms = t0.elapsed().as_millis();
        let (mut total_nodes, mut max_depth) = (0usize, 0usize);
        tree_metrics(&rep.root, 0, &mut total_nodes, &mut max_depth);
        eprintln!(
            "fm_bounded {tid}: {elapsed_ms}ms nodes={total_nodes} max_d={max_depth} prod={:.1} act_h={:.2} pass_h={:.2}",
            rep.root.qty_produced, rep.active_hours, rep.passive_wall_hours
        );
        // `BlessedLog`'s legitimate `memo_compatible == false` tier-1 fallback reaches ~192 nodes /
        // depth 16 (vs the pre-fix 3,089-node / depth-34 blowup on 6f36391).
        if total_nodes > 256 || max_depth > 18 {
            let mut deepest = Vec::new();
            let mut repeats = BTreeMap::new();
            tree_diagnostics(&rep.root, 0, &mut deepest, &mut repeats);
            deepest.sort_by_key(|a| std::cmp::Reverse(a.0));
            let mut rep_vec: Vec<_> = repeats.into_iter().collect();
            rep_vec.sort_by_key(|a| std::cmp::Reverse(a.1));
            eprintln!("  deepest5:");
            for (d, p) in deepest.into_iter().take(5) {
                eprintln!("    d={d}: {p}");
            }
            eprintln!("  repeats5:");
            for ((i, s), c) in rep_vec.into_iter().take(5) {
                eprintln!("    x{c}: {i} <- {s}");
            }
        }
        assert!(
            total_nodes <= 256,
            "{tid} exceeded node cap: nodes={total_nodes} max_d={max_depth}"
        );
        assert!(
            max_depth <= 18,
            "{tid} exceeded depth cap: nodes={total_nodes} max_d={max_depth}"
        );
    }

    let t0 = Instant::now();
    let rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Firemaking"),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                schedule_aware: true,
                preview_locked: true,
                use_bank_stock: false,
                optimize_owned_gear: true,
                include_craft_ups: true,
                dynamic_leveling: false,
                steady_state_hours: 1.0,
                trials: 4,
            },
            &SimJobToken::new(),
            |_| {},
        )
        .expect("firemaking ranking succeeds");
    let rank_ms = t0.elapsed().as_millis();
    eprintln!("fm_rank: {rank_ms}ms rows={}", rows.len());
    assert!(
        rows.len() >= 25,
        "expected >= 25 Firemaking rows, got {}",
        rows.len()
    );
    assert!(
        rank_ms < 20_000,
        "Firemaking ranking took too long: {rank_ms}ms"
    );
}

fn make_test_trap(id: &str, trap_type: &str) -> Item {
    let mut it = make_item(id);
    it.capabilities.hunting_trap = Some(HuntingTrapCapability {
        trap_type: trap_type.to_string(),
        trap_bonuses: Vec::new(),
        fail_bonuses: Vec::new(),
    });
    it
}

fn make_test_animal(
    id: &str,
    trap_type: &str,
    interval_ms: f64,
    product_id: &str,
) -> HuntingAnimal {
    HuntingAnimal {
        id: id.to_string(),
        display_name: id.to_string(),
        icon: String::new(),
        location: String::new(),
        tool: None,
        preferred_bait: None,
        bait_modifier_template: Vec::new(),
        trap_type: Some(trap_type.to_string()),
        base_experience: 1.0,
        log_to_journal: false,
        base_journal_tracking_experience: 0.0,
        base_journal_trapping_experience: 0.0,
        base_min_tracking_steps: 1,
        base_max_tracking_steps: 1,
        base_min_track_interval: interval_ms,
        base_max_track_interval: interval_ms,
        base_min_trap_interval: interval_ms,
        base_max_trap_interval: interval_ms,
        base_track_success_chance: 1.0,
        base_trap_success_chance: 1.0,
        products: vec![ChanceItemQty {
            item_id: product_id.to_string(),
            quantity: 1,
            chance: 1.0,
            is_collectable: false,
        }],
        surveying_products: Vec::new(),
        rare_species: Vec::new(),
        base_rare_species_chance: 0.0,
        enable_trapless: false,
        trapless_bonuses: Vec::new(),
        trapless_requirements: Vec::new(),
        requirements: Vec::new(),
        display_requirements: Vec::new(),
    }
}

fn make_test_craft(
    id: &str,
    interval_ms: f64,
    ingredient_id: Option<&str>,
    product_id: &str,
) -> ArtisanRecipe {
    ArtisanRecipe {
        id: id.to_string(),
        skill_id: "MelvorBase:Smithing".to_string(),
        display_name: id.to_string(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: 1.0,
        base_interval: interval_ms,
        steps: 1,
        ingredients: CostBundle {
            items: ingredient_id
                .map(|iid| {
                    vec![ItemQty {
                        item_id: iid.to_string(),
                        quantity: 1,
                    }]
                })
                .unwrap_or_default(),
            currencies: Vec::new(),
        },
        products: vec![ChanceItemQty {
            item_id: product_id.to_string(),
            quantity: 1,
            chance: 1.0,
            is_collectable: false,
        }],
        requirements: Vec::new(),
        display_requirements: Vec::new(),
        goal_categories: Vec::new(),
    }
}

#[test]
fn hunting_steady_state_ancestor_conflict_falls_back_to_tier1_route() {
    let mut catalog = GameCatalog::default();
    catalog.items.insert(
        "MelvorBase:RootItem".into(),
        make_item("MelvorBase:RootItem"),
    );
    catalog
        .items
        .insert("MelvorBase:SubPelt".into(), make_item("MelvorBase:SubPelt"));
    catalog.items.insert(
        "MelvorBase:TrapA".into(),
        make_test_trap("MelvorBase:TrapA", "trap_a"),
    );
    catalog.items.insert(
        "MelvorBase:TrapB".into(),
        make_test_trap("MelvorBase:TrapB", "trap_b"),
    );

    // Fast tier-0 craft consumes RootItem (ancestor cycle when optimizing RootItem).
    catalog.artisan_recipes.insert(
        "MelvorBase:MakeTrapAFast".into(),
        make_test_craft(
            "MelvorBase:MakeTrapAFast",
            1_000.0,
            Some("MelvorBase:RootItem"),
            "MelvorBase:TrapA",
        ),
    );
    // Tier-1 fallback consumes SubPelt from AnimalB -> TrapB (free craft).
    catalog.artisan_recipes.insert(
        "MelvorBase:MakeTrapAFallback".into(),
        make_test_craft(
            "MelvorBase:MakeTrapAFallback",
            5_000.0,
            Some("MelvorBase:SubPelt"),
            "MelvorBase:TrapA",
        ),
    );
    catalog.artisan_recipes.insert(
        "MelvorBase:MakeTrapB".into(),
        make_test_craft("MelvorBase:MakeTrapB", 1_000.0, None, "MelvorBase:TrapB"),
    );
    catalog.hunting_animals.insert(
        "MelvorBase:AnimalA".into(),
        make_test_animal(
            "MelvorBase:AnimalA",
            "trap_a",
            1_000.0,
            "MelvorBase:RootItem",
        ),
    );
    catalog.hunting_animals.insert(
        "MelvorBase:AnimalB".into(),
        make_test_animal(
            "MelvorBase:AnimalB",
            "trap_b",
            1_000.0,
            "MelvorBase:SubPelt",
        ),
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.skill_loadouts.insert(
        "MelvorBase:Hunting".into(),
        SkillLoadout {
            trap: Some(ConsumableSlotConfig::new(
                "MelvorBase:TrapA",
                DepletionMode::SelfSustain,
            )),
            ..Default::default()
        },
    );

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "MelvorBase:RootItem".into(),
        },
    );
    req.mode = CalcMode::SteadyState;
    req.objective = ObjectiveMetric::FastestTime;
    req.stage1_trials = 4;
    req.stage2_trials = 4;

    let rep = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .expect("ancestor-conflict hunting fallback must succeed");
    assert!(
        rep.active_hours.is_finite() && rep.active_hours < 1e6,
        "R1-B-2: expected finite fallback plan, got active_hours={}",
        rep.active_hours
    );
    let trap_a = find_tree_node(&rep.root, "MelvorBase:TrapA").expect("TrapA node");
    assert_eq!(
        trap_a.source_id, "recipe:MelvorBase:Smithing:MelvorBase:MakeTrapAFallback",
        "R1-B-2: TrapA must fall back to MakeTrapAFallback instead of blocking at depth=2"
    );
    assert!(
        find_tree_node(&rep.root, "MelvorBase:TrapB").is_some(),
        "R1-B-2: TrapB must be expanded under the tier-1 fallback route"
    );
}

#[test]
fn hunting_finite_demand_three_hop_chain_stays_feasible() {
    let mut catalog = GameCatalog::default();
    for item in [
        "MelvorBase:TargetPelt",
        "MelvorBase:SubPelt1",
        "MelvorBase:SubPelt2",
    ] {
        catalog.items.insert(item.into(), make_item(item));
    }
    for (trap, tt) in [
        ("MelvorBase:Trap1", "t1"),
        ("MelvorBase:Trap2", "t2"),
        ("MelvorBase:Trap3", "t3"),
    ] {
        catalog.items.insert(trap.into(), make_test_trap(trap, tt));
    }
    catalog.artisan_recipes.insert(
        "MelvorBase:MakeTrap1".into(),
        make_test_craft(
            "MelvorBase:MakeTrap1",
            1_000.0,
            Some("MelvorBase:SubPelt1"),
            "MelvorBase:Trap1",
        ),
    );
    catalog.artisan_recipes.insert(
        "MelvorBase:MakeTrap2".into(),
        make_test_craft(
            "MelvorBase:MakeTrap2",
            1_000.0,
            Some("MelvorBase:SubPelt2"),
            "MelvorBase:Trap2",
        ),
    );
    catalog.shop_purchases.insert(
        "MelvorBase:BuyTrap3".into(),
        ShopPurchase {
            id: "MelvorBase:BuyTrap3".into(),
            display_name: "Buy Trap 3".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Trap3".into(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
                bonuses: None,
            },
            costs: CostBundle::default(),
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.hunting_animals.insert(
        "MelvorBase:Animal0".into(),
        make_test_animal("MelvorBase:Animal0", "t1", 1_000.0, "MelvorBase:TargetPelt"),
    );
    catalog.hunting_animals.insert(
        "MelvorBase:Animal1".into(),
        make_test_animal("MelvorBase:Animal1", "t2", 1_000.0, "MelvorBase:SubPelt1"),
    );
    catalog.hunting_animals.insert(
        "MelvorBase:Animal2".into(),
        make_test_animal("MelvorBase:Animal2", "t3", 1_000.0, "MelvorBase:SubPelt2"),
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.skill_loadouts.insert(
        "MelvorBase:Hunting".into(),
        SkillLoadout {
            trap: Some(ConsumableSlotConfig::new(
                "MelvorBase:Trap1",
                DepletionMode::SelfSustain,
            )),
            ..Default::default()
        },
    );

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "MelvorBase:TargetPelt".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(1);
    req.objective = ObjectiveMetric::FastestTime;
    req.stage1_trials = 4;
    req.stage2_trials = 4;

    let rep = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .expect("3-hop finite-demand hunting chain must succeed");
    assert!(
        rep.active_hours.is_finite() && rep.active_hours < 1e6,
        "R1-B-3: 3-hop finite-demand hunting chain must stay feasible, got active_hours={}",
        rep.active_hours
    );
    let trap3 = find_tree_node(&rep.root, "MelvorBase:Trap3").expect("Trap3 leaf");
    assert_eq!(trap3.source_id, "shop:MelvorBase:BuyTrap3");
}

#[test]
fn hunting_fastest_time_nested_bound_pruning_does_not_leak_context() {
    // Shared-TrapAB design:
    // - Both AnimalA and AnimalB use TrapAB so BranchB finds TrapAB already priced and NEVER
    //   calls `price_hunting_supplies` / `contexts.clear()` between BranchA and BranchB.
    // - MakeTrapABCycle (100ms + BranchA + BranchB = 300ms) wins `quotes_by_tier[*]["TrapAB"]`,
    //   conflicting with BOTH BranchA and BranchB and forcing both into `TrapAB -> SharedSub`
    //   at `depth = 1` (where `time_bound` and `any_viable` are active).
    // - Sub-case A (`time_pruned_1e9_cache`): SlowHuntSub passes `any_viable` (~2.4s << 30.1s bound)
    //   then hits `is_time_pruned -> 1e9` (TrapSlow = 40s, total ~45s > 30.1s). Reverting
    //   `&& time_bound.is_none()` caches `1e9` in `contexts.hunts`, forcing BranchB -> TrapAB onto
    //   MakeTrapABFallback (120s).
    // - Sub-case B (`any_viable_stack_leak`): SlowHuntSub fails `any_viable` (~402s >> 30.1s),
    //   returning early. Reverting `&& time_bound.is_none()` leaks an empty Checks frame onto
    //   `contexts.stack`, causing BranchB -> SharedSub to reuse a bogus FastCraftSub (30.1s) hit
    //   and wrongly pick MakeTrapABAlt instead of MakeTrapABFallback (120s).
    let run_case =
        |case_name: &str, slow_animal_ms: f64, trap_slow_ms: f64| -> Result<(), String> {
            let mut catalog = GameCatalog::default();
            for item in [
                "MelvorBase:RootProduct",
                "MelvorBase:WarmupAB",
                "MelvorBase:WarmupSlow",
                "MelvorBase:BranchA",
                "MelvorBase:BranchB",
                "MelvorBase:SharedSub",
            ] {
                catalog.items.insert(item.into(), make_item(item));
            }
            for (trap, tt) in [
                ("MelvorBase:TrapAB", "t_ab"),
                ("MelvorBase:TrapSlow", "t_slow"),
            ] {
                catalog.items.insert(trap.into(), make_test_trap(trap, tt));
            }

            let mut craft_root = make_test_craft(
                "MelvorBase:CraftRoot",
                1_000.0,
                None,
                "MelvorBase:RootProduct",
            );
            // WarmupAB and WarmupSlow pre-price TrapAB and TrapSlow before BranchA runs so
            // `price_hunting_supplies` never clears `self.hunting.contexts` during BranchA/BranchB.
            craft_root.ingredients = CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "MelvorBase:WarmupAB".into(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "MelvorBase:WarmupSlow".into(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "MelvorBase:BranchA".into(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "MelvorBase:BranchB".into(),
                        quantity: 1,
                    },
                ],
                currencies: Vec::new(),
            };
            catalog
                .artisan_recipes
                .insert("MelvorBase:CraftRoot".into(), craft_root);

            catalog.artisan_recipes.insert(
                "MelvorBase:MakeBranchAFree".into(),
                make_test_craft(
                    "MelvorBase:MakeBranchAFree",
                    100.0,
                    None,
                    "MelvorBase:BranchA",
                ),
            );
            catalog.artisan_recipes.insert(
                "MelvorBase:MakeBranchBFree".into(),
                make_test_craft(
                    "MelvorBase:MakeBranchBFree",
                    100.0,
                    None,
                    "MelvorBase:BranchB",
                ),
            );
            catalog.artisan_recipes.insert(
                "MelvorBase:FastCraftSub".into(),
                make_test_craft(
                    "MelvorBase:FastCraftSub",
                    30_000.0,
                    Some("MelvorBase:BranchB"),
                    "MelvorBase:SharedSub",
                ),
            );
            // "MakeTrapABAlt" sorts before "MakeTrapABCycle" so pricing also visits TrapSlow in Sub-case A.
            catalog.artisan_recipes.insert(
                "MelvorBase:MakeTrapABAlt".into(),
                make_test_craft(
                    "MelvorBase:MakeTrapABAlt",
                    1_000.0,
                    Some("MelvorBase:SharedSub"),
                    "MelvorBase:TrapAB",
                ),
            );
            let mut trap_ab_cycle = make_test_craft(
                "MelvorBase:MakeTrapABCycle",
                100.0,
                None,
                "MelvorBase:TrapAB",
            );
            trap_ab_cycle.ingredients = CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "MelvorBase:BranchA".into(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "MelvorBase:BranchB".into(),
                        quantity: 1,
                    },
                ],
                currencies: Vec::new(),
            };
            catalog
                .artisan_recipes
                .insert("MelvorBase:MakeTrapABCycle".into(), trap_ab_cycle);
            catalog.artisan_recipes.insert(
                "MelvorBase:MakeTrapABFallback".into(),
                make_test_craft(
                    "MelvorBase:MakeTrapABFallback",
                    120_000.0,
                    None,
                    "MelvorBase:TrapAB",
                ),
            );
            catalog.artisan_recipes.insert(
                "MelvorBase:MakeTrapSlow".into(),
                make_test_craft(
                    "MelvorBase:MakeTrapSlow",
                    trap_slow_ms,
                    None,
                    "MelvorBase:TrapSlow",
                ),
            );
            catalog.hunting_animals.insert(
                "MelvorBase:AnimalWarmupAB".into(),
                make_test_animal(
                    "MelvorBase:AnimalWarmupAB",
                    "t_ab",
                    100.0,
                    "MelvorBase:WarmupAB",
                ),
            );
            catalog.hunting_animals.insert(
                "MelvorBase:AnimalWarmupSlow".into(),
                make_test_animal(
                    "MelvorBase:AnimalWarmupSlow",
                    "t_slow",
                    100.0,
                    "MelvorBase:WarmupSlow",
                ),
            );
            catalog.hunting_animals.insert(
                "MelvorBase:AnimalA".into(),
                make_test_animal("MelvorBase:AnimalA", "t_ab", 1_000.0, "MelvorBase:BranchA"),
            );
            catalog.hunting_animals.insert(
                "MelvorBase:AnimalB".into(),
                make_test_animal("MelvorBase:AnimalB", "t_ab", 1_000.0, "MelvorBase:BranchB"),
            );
            catalog.hunting_animals.insert(
                "MelvorBase:SlowHuntSub".into(),
                make_test_animal(
                    "MelvorBase:SlowHuntSub",
                    "t_slow",
                    slow_animal_ms,
                    "MelvorBase:SharedSub",
                ),
            );
            catalog.acquisition_index = AcquisitionIndex::build(&catalog);

            let mut profile = PlayerProfile::default();
            profile.skill_loadouts.insert(
                "MelvorBase:Hunting".into(),
                SkillLoadout {
                    trap: Some(ConsumableSlotConfig::new(
                        "MelvorBase:TrapAB",
                        DepletionMode::SelfSustain,
                    )),
                    ..Default::default()
                },
            );

            let runner = SimRunner::new(Arc::new(catalog), profile.clone());
            let mut req = ChainRequest::new(
                profile,
                ChainTarget::SkillAction(SkillActionTarget::Artisan {
                    skill_id: "MelvorBase:Smithing".into(),
                    recipe_id: "MelvorBase:CraftRoot".into(),
                    alternative_reward_mode_id: None,
                }),
            );
            req.mode = CalcMode::SteadyState;
            req.objective = ObjectiveMetric::FastestTime;
            req.stage1_trials = 4;
            req.stage2_trials = 4;
            // Pin BOTH BranchA and BranchB to their hunts; SharedSub remains unpinned.
            req.node_overrides.insert(
                "MelvorBase:RootProduct/MelvorBase:BranchA".into(),
                ChainNodeOverride {
                    source_id: Some("gather:MelvorBase:Hunting:MelvorBase:AnimalA".into()),
                    ..Default::default()
                },
            );
            req.node_overrides.insert(
                "MelvorBase:RootProduct/MelvorBase:BranchB".into(),
                ChainNodeOverride {
                    source_id: Some("gather:MelvorBase:Hunting:MelvorBase:AnimalB".into()),
                    ..Default::default()
                },
            );

            let rep = runner
                .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
                .map_err(|e| format!("{case_name}: failed: {e:?}"))?;
            if !rep.active_hours.is_finite() || rep.active_hours >= 1e6 {
                return Err(format!(
                    "{case_name}: expected finite plan, got active_hours={}",
                    rep.active_hours
                ));
            }

            let branch_a = rep
                .root
                .children
                .iter()
                .find(|c| c.item_id == "MelvorBase:BranchA")
                .ok_or_else(|| format!("{case_name}: missing BranchA"))?;
            let trap_a = find_tree_node(branch_a, "MelvorBase:TrapAB")
                .ok_or_else(|| format!("{case_name}: missing TrapAB under BranchA"))?;
            if trap_a.source_id != "recipe:MelvorBase:Smithing:MelvorBase:MakeTrapABAlt" {
                return Err(format!(
                    "{case_name}: BranchA TrapAB expected MakeTrapABAlt, got {}",
                    trap_a.source_id
                ));
            }
            let sub_a = find_tree_node(branch_a, "MelvorBase:SharedSub")
                .ok_or_else(|| format!("{case_name}: missing SharedSub under BranchA"))?;
            if sub_a.source_id != "recipe:MelvorBase:Smithing:MelvorBase:FastCraftSub" {
                return Err(format!(
                    "{case_name}: BranchA SharedSub expected FastCraftSub, got {}",
                    sub_a.source_id
                ));
            }

            let branch_b = rep
                .root
                .children
                .iter()
                .find(|c| c.item_id == "MelvorBase:BranchB")
                .ok_or_else(|| format!("{case_name}: missing BranchB"))?;
            let trap_b = find_tree_node(branch_b, "MelvorBase:TrapAB")
                .ok_or_else(|| format!("{case_name}: missing TrapAB under BranchB"))?;
            if case_name == "time_pruned_1e9_cache" {
                if trap_b.source_id != "recipe:MelvorBase:Smithing:MelvorBase:MakeTrapABAlt" {
                    return Err(format!(
                        "{case_name}: BranchB TrapAB expected MakeTrapABAlt (~46s < 120s), got {}",
                        trap_b.source_id
                    ));
                }
                let sub_b = find_tree_node(branch_b, "MelvorBase:SharedSub")
                    .ok_or_else(|| format!("{case_name}: missing SharedSub under BranchB"))?;
                if sub_b.source_id != "gather:MelvorBase:Hunting:MelvorBase:SlowHuntSub" {
                    return Err(format!(
                        "{case_name}: BranchB SharedSub expected SlowHuntSub, got {}",
                        sub_b.source_id
                    ));
                }
            } else if trap_b.source_id != "recipe:MelvorBase:Smithing:MelvorBase:MakeTrapABFallback"
            {
                return Err(format!(
                    "{case_name}: BranchB TrapAB expected MakeTrapABFallback (120s < 404s), got {}",
                    trap_b.source_id
                ));
            }
            Ok(())
        };

    let mut errors = Vec::new();
    for (name, slow_ms, trap_ms) in [
        ("time_pruned_1e9_cache", 200.0, 40_000.0),
        ("any_viable_stack_leak", 200_000.0, 1_000.0),
    ] {
        if let Err(err) = run_case(name, slow_ms, trap_ms) {
            errors.push(err);
        }
    }
    assert!(
        errors.is_empty(),
        "R2-B-2 / R3-B-1 failures:\n{}",
        errors.join("\n")
    );
}

#[test]
fn hunting_deep_branch_does_not_poison_unpriced_trap_for_depth0_sibling() {
    // 5-trap chain (`Trap0 -> Trap1 -> Trap2 -> Trap3 -> Trap4`) where the 4-iteration
    // `price_hunting_supplies` outer loop discovers `Trap4` on iteration 4 (`_outer == 3`),
    // leaving `Trap4` in `requested` when the loop exits. A depth-0 sibling ingredient (`Ing2`)
    // then requires `Trap4`, which must still be priced via `self.hunting.priced`.
    for mode in [CalcMode::SteadyState, CalcMode::TargetQuantity(1)] {
        let mut catalog = GameCatalog::default();
        for item in ["MelvorBase:GoalItem", "MelvorBase:Ing1", "MelvorBase:Ing2"] {
            catalog.items.insert(item.into(), make_item(item));
        }
        for i in 0..=4 {
            let trap_id = format!("MelvorBase:Trap{i}");
            let trap_type = format!("t{i}");
            catalog
                .items
                .insert(trap_id.clone(), make_test_trap(&trap_id, &trap_type));
        }

        let mut craft_goal =
            make_test_craft("MelvorBase:CraftGoal", 1_000.0, None, "MelvorBase:GoalItem");
        craft_goal.ingredients = CostBundle {
            items: vec![
                ItemQty {
                    item_id: "MelvorBase:Ing1".into(),
                    quantity: 1,
                },
                ItemQty {
                    item_id: "MelvorBase:Ing2".into(),
                    quantity: 1,
                },
            ],
            currencies: Vec::new(),
        };
        catalog
            .artisan_recipes
            .insert("MelvorBase:CraftGoal".into(), craft_goal);

        // Ing1 uses Animal0 -> Trap0. Each Trap_i (0..=3) can be hunted via Animal_{i+1} (Trap_{i+1})
        // or bought via a slow shop/craft fallback so Ing1 stays feasible while pricing walks Trap0..Trap4.
        catalog.hunting_animals.insert(
            "MelvorBase:Animal0".into(),
            make_test_animal("MelvorBase:Animal0", "t0", 1_000.0, "MelvorBase:Ing1"),
        );
        for i in 0..=3 {
            let trap_id = format!("MelvorBase:Trap{i}");
            let next_tt = format!("t{}", i + 1);
            let animal_id = format!("MelvorBase:Animal{}", i + 1);
            catalog.hunting_animals.insert(
                animal_id.clone(),
                make_test_animal(&animal_id, &next_tt, 1_000.0, &trap_id),
            );
            let craft_id = format!("MelvorBase:MakeTrap{i}Slow");
            catalog.artisan_recipes.insert(
                craft_id.clone(),
                make_test_craft(&craft_id, 50_000.0, None, &trap_id),
            );
        }

        // Ing2 (depth 0 sibling) uses AnimalSibling -> Trap4 (direct fast craft MakeTrap4).
        catalog.artisan_recipes.insert(
            "MelvorBase:MakeTrap4".into(),
            make_test_craft("MelvorBase:MakeTrap4", 1_000.0, None, "MelvorBase:Trap4"),
        );
        catalog.hunting_animals.insert(
            "MelvorBase:AnimalSibling".into(),
            make_test_animal("MelvorBase:AnimalSibling", "t4", 1_000.0, "MelvorBase:Ing2"),
        );
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);

        let mut profile = PlayerProfile::default();
        profile.skill_loadouts.insert(
            "MelvorBase:Hunting".into(),
            SkillLoadout {
                trap: Some(ConsumableSlotConfig::new(
                    "MelvorBase:Trap0",
                    DepletionMode::SelfSustain,
                )),
                ..Default::default()
            },
        );

        let runner = SimRunner::new(Arc::new(catalog), profile.clone());
        let mut req = ChainRequest::new(
            profile,
            ChainTarget::SkillAction(SkillActionTarget::Artisan {
                skill_id: "MelvorBase:Smithing".into(),
                recipe_id: "MelvorBase:CraftGoal".into(),
                alternative_reward_mode_id: None,
            }),
        );
        req.mode = mode.clone();
        req.objective = ObjectiveMetric::TrueNetGpPerHr;
        req.stage1_trials = 4;
        req.stage2_trials = 4;

        let rep = runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .unwrap_or_else(|e| panic!("R2-B-1 ({mode:?}) failed: {e:?}"));
        assert!(
            rep.active_hours.is_finite() && rep.active_hours < 1e6,
            "R2-B-1 ({mode:?}): unpriced Trap4 poisoned requested set, got active_hours={}",
            rep.active_hours
        );
        let ing2 = rep
            .root
            .children
            .iter()
            .find(|c| c.item_id == "MelvorBase:Ing2")
            .expect("Ing2 child");
        assert_eq!(
            ing2.source_id,
            "gather:MelvorBase:Hunting:MelvorBase:AnimalSibling"
        );
        let trap4 = find_tree_node(ing2, "MelvorBase:Trap4").expect("Trap4 under Ing2");
        assert_eq!(
            trap4.source_id,
            "recipe:MelvorBase:Smithing:MelvorBase:MakeTrap4"
        );
    }
}

#[test]
fn c2_duplicate_bare_toolbelt_items_do_not_double_stack_or_double_consume() {
    let mut catalog = GameCatalog::default();
    catalog.skills.insert(
        "MelvorBase:Woodcutting".into(),
        mi2_data::Skill {
            id: "MelvorBase:Woodcutting".into(),
            display_name: "Woodcutting".into(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: vec![],
        },
    );
    for slot_id in ["MelvorBase:Utility1", "MelvorBase:Utility2"] {
        catalog.toolbelt_slots.insert(
            slot_id.into(),
            ToolbeltSlot {
                id: slot_id.into(),
                display_name: slot_id.into(),
                skill_id: Some("MelvorBase:Woodcutting".into()),
                fits_type: "MelvorBase:Utility".into(),
                unlock_requirements: vec![],
            },
        );
    }
    let mut ring = make_item("MelvorBase:FlatBonusRing");
    ring.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:Utility".into(),
        requirements: vec![],
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:SkillAction".into(),
                    name: "FlatXP".into(),
                },
                value: 25.0,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            combat_effect: vec![],
        }),
        can_equip_quantity: true,
        consumes_on: vec![],
    });
    catalog.items.insert(ring.id.clone(), ring);

    let mut charm = make_item("MelvorBase:FiniteCharm");
    charm.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:Utility".into(),
        requirements: vec![],
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:SkillAction".into(),
                    name: "FlatXP".into(),
                },
                value: 10.0,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            combat_effect: vec![],
        }),
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:ActionComplete".into(),
            data: serde_json::json!({}),
        }],
    });
    catalog.items.insert(charm.id.clone(), charm);
    catalog
        .items
        .insert("MelvorBase:OakLog".into(), make_item("MelvorBase:OakLog"));
    catalog.woodcutting_recipes.insert(
        "MelvorBase:OakTree".into(),
        mi2_data::WoodcuttingRecipe {
            id: "MelvorBase:OakTree".into(),
            display_name: "Oak Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "MelvorBase:OakLog".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut profile = PlayerProfile::default();
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:FlatBonusRing", 1);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:FiniteCharm", 5);
    let mut static_loadout = SkillLoadout::default();
    static_loadout.toolbelt.insert(
        "MelvorBase:Utility1".into(),
        "MelvorBase:FlatBonusRing".into(),
    );
    static_loadout.toolbelt.insert(
        "MelvorBase:Utility2".into(),
        "MelvorBase:FlatBonusRing".into(),
    );
    let ctx = mi2_sim::stats::ModifierContext::for_skill("MelvorBase:Woodcutting");
    let st = mi2_sim::stats::aggregate_stats(&catalog, &profile, &static_loadout, &ctx);
    assert!(
        (st.component_value("MelvorBase:SkillAction", "FlatXP") - 25.0).abs() < 1e-9,
        "duplicate static toolbelt item must apply once, got {}",
        st.component_value("MelvorBase:SkillAction", "FlatXP")
    );

    let mut cons_loadout = SkillLoadout::default();
    cons_loadout.toolbelt.insert(
        "MelvorBase:Utility1".into(),
        "MelvorBase:FiniteCharm".into(),
    );
    cons_loadout.toolbelt.insert(
        "MelvorBase:Utility2".into(),
        "MelvorBase:FiniteCharm".into(),
    );
    let target = SkillActionTarget::Woodcutting {
        recipe_id: "MelvorBase:OakTree".into(),
    };
    let cfg = SkillSimConfig {
        stop_condition: StopCondition::Actions(10),
        progression_mode: ProgressionMode::FrozenSnapshot,
        enforce_ingredient_stock: true,
        ..Default::default()
    };
    let mut rng = rand_xoshiro::Xoshiro256PlusPlus::seed_from_u64(42);
    let out = simulate_skill_trial(&catalog, &profile, &cons_loadout, &target, &cfg, &mut rng);
    let spent = out
        .consumables_consumed
        .get("MelvorBase:FiniteCharm")
        .copied()
        .unwrap_or(0);
    assert!(
        spent <= 5,
        "duplicate bare toolbelt consumable must never consume more than owned stock 5 (spent {spent})"
    );
}

#[test]
fn c2_hours_to_ticks_and_nan_xp_sanitization() {
    let mut catalog = GameCatalog::default();
    catalog.skills.insert(
        "MelvorBase:Woodcutting".into(),
        mi2_data::Skill {
            id: "MelvorBase:Woodcutting".into(),
            display_name: "Woodcutting".into(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: vec![],
        },
    );
    catalog
        .items
        .insert("MelvorBase:OakLog".into(), make_item("MelvorBase:OakLog"));
    catalog.woodcutting_recipes.insert(
        "MelvorBase:OakTree".into(),
        mi2_data::WoodcuttingRecipe {
            id: "MelvorBase:OakTree".into(),
            display_name: "Oak Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 100.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "MelvorBase:OakLog".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let target = SkillActionTarget::Woodcutting {
        recipe_id: "MelvorBase:OakTree".into(),
    };
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Woodcutting", 1, f64::NAN);

    // Trigger A: max_duration_hours = +Inf must NOT collapse max_ticks to 0.
    let cfg_inf = SkillSimConfig {
        stop_condition: StopCondition::Actions(3),
        max_duration_hours: f64::INFINITY,
        progression_mode: ProgressionMode::Dynamic,
        ..Default::default()
    };
    let out_inf = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &target,
        &cfg_inf,
        &mut rand_xoshiro::Xoshiro256PlusPlus::seed_from_u64(1),
    );
    assert_eq!(out_inf.actions_completed, 3);
    let end_wc_level = out_inf
        .final_skill_levels
        .get("MelvorBase:Woodcutting")
        .copied()
        .unwrap_or(1);
    assert!(
        end_wc_level > 1,
        "NaN skill XP must be sanitized so Dynamic leveling still advances (got Lv {end_wc_level})",
    );

    // Trigger B: DurationHours(+Inf) stops at max_duration_hours safety cap, not 0 ticks.
    let cfg_dur_inf = SkillSimConfig {
        stop_condition: StopCondition::DurationHours(f64::INFINITY),
        max_duration_hours: 1.0 / 3600.0 * 5.0,
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..Default::default()
    };
    let out_dur = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &target,
        &cfg_dur_inf,
        &mut rand_xoshiro::Xoshiro256PlusPlus::seed_from_u64(2),
    );
    assert!(out_dur.actions_completed >= 1);
    assert_eq!(
        out_dur.stop_reason,
        mi2_sim::skills::StopReason::MaxDurationSafetyCap
    );

    // Trigger C: max_duration_hours = NaN falls back to default 10,000h cap, not 1 second.
    let cfg_nan = SkillSimConfig {
        stop_condition: StopCondition::Actions(5),
        max_duration_hours: f64::NAN,
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..Default::default()
    };
    let out_nan = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &target,
        &cfg_nan,
        &mut rand_xoshiro::Xoshiro256PlusPlus::seed_from_u64(3),
    );
    assert_eq!(out_nan.actions_completed, 5);

    // +Inf skill XP must be sanitized via working_profile so FrozenSnapshot stops do not
    // immediately terminate at 0 actions.
    let mut inf_xp_profile = PlayerProfile::default();
    inf_xp_profile.set_skill_progress("MelvorBase:Woodcutting", 1, f64::INFINITY);
    let out_target_xp = simulate_skill_trial(
        &catalog,
        &inf_xp_profile,
        &SkillLoadout::default(),
        &target,
        &SkillSimConfig {
            stop_condition: StopCondition::TargetSkillXp {
                skill_id: None,
                target_xp: 25.0,
            },
            progression_mode: ProgressionMode::FrozenSnapshot,
            ..Default::default()
        },
        &mut rand_xoshiro::Xoshiro256PlusPlus::seed_from_u64(4),
    );
    assert!(
        out_target_xp.actions_completed > 0,
        "+Inf skill XP must not halt TargetSkillXp at 0 actions"
    );
    assert_eq!(
        out_target_xp.stop_reason,
        mi2_sim::skills::StopReason::TargetXpReached
    );

    let out_target_lvl = simulate_skill_trial(
        &catalog,
        &inf_xp_profile,
        &SkillLoadout::default(),
        &target,
        &SkillSimConfig {
            stop_condition: StopCondition::TargetLevel {
                skill_id: None,
                target_level: 2,
            },
            progression_mode: ProgressionMode::FrozenSnapshot,
            ..Default::default()
        },
        &mut rand_xoshiro::Xoshiro256PlusPlus::seed_from_u64(5),
    );
    assert!(
        out_target_lvl.actions_completed > 0,
        "+Inf skill XP must not halt TargetLevel at 0 actions"
    );
    assert_eq!(
        out_target_lvl.stop_reason,
        mi2_sim::skills::StopReason::TargetLevelReached
    );

    let out_nan_target = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &target,
        &SkillSimConfig {
            stop_condition: StopCondition::TargetSkillXp {
                skill_id: None,
                target_xp: f64::NAN,
            },
            progression_mode: ProgressionMode::FrozenSnapshot,
            ..Default::default()
        },
        &mut rand_xoshiro::Xoshiro256PlusPlus::seed_from_u64(6),
    );
    assert_eq!(
        out_nan_target.stop_reason,
        mi2_sim::skills::StopReason::InvalidTarget
    );
}

#[test]
fn c2_non_finite_weights_day_segment_overflow_and_thieving_advisory_nan() {
    let make_flat_stealth_mod =
        |value: f64, condition: Option<mi2_data::TypedData>| mi2_data::ComponentModifier {
            stat: mi2_data::StatKey {
                stats_type: "MelvorBase:ThievingAction".into(),
                name: "FlatStealth".into(),
            },
            value,
            local_context: None,
            from_context: None,
            condition,
            scaling: None,
        };
    let weather_cond = |id: &str| {
        Some(mi2_data::TypedData {
            kind: "MelvorBase:Weather".into(),
            data: serde_json::json!({ "Weather": id }),
        })
    };
    let day_cond = |id: &str| {
        Some(mi2_data::TypedData {
            kind: "MelvorBase:DaySegment".into(),
            data: serde_json::json!({ "DaySegment": id }),
        })
    };

    let mut catalog = GameCatalog::default();
    catalog.day_segments.insert(
        "MelvorBase:BadMin".into(),
        mi2_data::DaySegment {
            id: "MelvorBase:BadMin".into(),
            display_name: "BadMin".into(),
            icon: String::new(),
            start_time: i64::MIN,
        },
    );
    catalog.day_segments.insert(
        "MelvorBase:Day".into(),
        mi2_data::DaySegment {
            id: "MelvorBase:Day".into(),
            display_name: "Day".into(),
            icon: String::new(),
            start_time: 100,
        },
    );
    catalog.weather_types.insert(
        "MelvorBase:InfWeather".into(),
        mi2_data::WeatherType {
            id: "MelvorBase:InfWeather".into(),
            display_name: "Inf".into(),
            weight: f64::INFINITY,
        },
    );
    catalog.weather_types.insert(
        "MelvorBase:Clear".into(),
        mi2_data::WeatherType {
            id: "MelvorBase:Clear".into(),
            display_name: "Clear".into(),
            weight: 1.0,
        },
    );
    catalog.skills.insert(
        "MelvorBase:Thieving".into(),
        mi2_data::Skill {
            id: "MelvorBase:Thieving".into(),
            display_name: "Thieving".into(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: vec![],
        },
    );
    for (slot_id, slot_name) in [("MelvorBase:Ring", "Ring"), ("MelvorBase:Helmet", "Helmet")] {
        catalog.equipment_slots.insert(
            slot_id.into(),
            mi2_data::EquipmentSlot {
                id: slot_id.into(),
                display_name: slot_name.into(),
                fits_type: slot_name.into(),
                unlock_requirements: vec![],
            },
        );
    }
    catalog.items.insert(
        "test:WeatherRing".into(),
        mi2_data::Item {
            id: "test:WeatherRing".into(),
            display_name: "Weather Ring".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: mi2_data::CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: mi2_data::ItemCapabilities {
                equipment: Some(mi2_data::EquipmentCapability {
                    equipment_type: "Ring".into(),
                    occupies_slots: vec!["MelvorBase:Ring".into()],
                    requirements: vec![],
                    stats: CombatStatsBlock::default(),
                    bonuses: Some(mi2_data::ModifierBundle {
                        global: vec![
                            mi2_data::GlobalModifier {
                                stat_group: "GlobalFlatXpGained".into(),
                                value: 5.0,
                                condition: None,
                                scaling: None,
                            },
                            mi2_data::GlobalModifier {
                                stat_group: "GlobalFlatXpGained".into(),
                                value: f64::NAN,
                                condition: None,
                                scaling: None,
                            },
                        ],
                        component: vec![
                            make_flat_stealth_mod(20.0, weather_cond("MelvorBase:Clear")),
                            make_flat_stealth_mod(100.0, weather_cond("MelvorBase:InfWeather")),
                            make_flat_stealth_mod(12.0, day_cond("MelvorBase:Day")),
                            make_flat_stealth_mod(f64::NAN, None),
                        ],
                        ..Default::default()
                    }),
                    can_equip_quantity: false,
                    attacks: vec![],
                    ammo_type: None,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    catalog.items.insert(
        "test:AdvisorHelm".into(),
        mi2_data::Item {
            id: "test:AdvisorHelm".into(),
            display_name: "Advisor Helm".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: mi2_data::CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: mi2_data::ItemCapabilities {
                equipment: Some(mi2_data::EquipmentCapability {
                    equipment_type: "Helmet".into(),
                    occupies_slots: vec!["MelvorBase:Helmet".into()],
                    requirements: vec![],
                    stats: CombatStatsBlock::default(),
                    bonuses: Some(mi2_data::ModifierBundle {
                        component: vec![
                            make_flat_stealth_mod(40.0, weather_cond("MelvorBase:Clear")),
                            make_flat_stealth_mod(30.0, day_cond("MelvorBase:Day")),
                            make_flat_stealth_mod(f64::NAN, None),
                        ],
                        ..Default::default()
                    }),
                    can_equip_quantity: false,
                    attacks: vec![],
                    ammo_type: None,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );

    let mut profile = PlayerProfile::default();
    profile
        .owned_pool
        .owned_items
        .insert("test:WeatherRing".into());
    profile
        .owned_pool
        .owned_items
        .insert("test:AdvisorHelm".into());
    let loadout = SkillLoadout {
        equipment: BTreeMap::from([("MelvorBase:Ring".into(), "test:WeatherRing".into())]),
        ..Default::default()
    };
    let ctx = mi2_sim::stats::ModifierContext::for_skill("MelvorBase:Thieving");
    let st = mi2_sim::stats::aggregate_stats(&catalog, &profile, &loadout, &ctx);
    let flat_stealth = st.component_value("MelvorBase:ThievingAction", "FlatStealth");
    assert!(
        flat_stealth.is_finite() && flat_stealth > 20.0 && flat_stealth < 33.0,
        "expected finite FlatStealth from Clear (20) + Day (~11.99), ignoring InfWeather/NaN, got {flat_stealth}"
    );
    assert!(
        (st.global("GlobalFlatXpGained").final_value - 5.0).abs() < 1e-9,
        "expected finite GlobalFlatXpGained == 5.0 ignoring NaN global mod, got {}",
        st.global("GlobalFlatXpGained").final_value
    );
    assert!(
        (st.component_value("MelvorBase:Experience", "FlatXPGained") - 5.0).abs() < 1e-9,
        "expected attached FlatXPGained == 5.0 ignoring NaN global mod, got {}",
        st.component_value("MelvorBase:Experience", "FlatXPGained")
    );

    let recipe = mi2_data::ThievingRecipe {
        id: "MelvorBase:DummyTarget".into(),
        display_name: "Dummy".into(),
        icon: String::new(),
        category: "MelvorBase:Town".into(),
        recipe_type: None,
        base_experience: 10.0,
        base_interval: 3000.0,
        stages: 1,
        damage: 0,
        perception: 200.0,
        base_currency_loot_chance: 0.0,
        currency_reward: None,
        base_common_loot_chance: 0.0,
        common_drop_table: vec![],
        base_rare_loot_chance: 0.0,
        rare_drop_table: vec![],
        completion_drop_table: vec![],
        heist_bonuses: vec![],
        requirements: vec![],
        access_requirements: vec![],
        display_requirements: vec![],
    };
    let adv = mi2_sim::thieving_advisor::evaluate_thieving_advisory(
        &catalog,
        &profile,
        &loadout,
        &recipe,
        f64::NAN,
    );
    assert!(!adv.summary_badge.contains("NaN"));
    let helm_sugg = adv
        .suggestions
        .iter()
        .find(|s| s.id == "test:AdvisorHelm")
        .expect("AdvisorHelm must be suggested when stealth < perception");
    assert!(
        helm_sugg.estimated_stealth_gain.is_finite() && helm_sugg.estimated_stealth_gain > 40.0,
        "expected finite helm stealth gain > 40, got {}",
        helm_sugg.estimated_stealth_gain
    );

    let adv_inf = mi2_sim::thieving_advisor::evaluate_thieving_advisory(
        &catalog,
        &profile,
        &loadout,
        &recipe,
        f64::INFINITY,
    );
    assert!(
        !adv_inf.meets_threshold,
        "+Inf threshold must clamp to 1.0, never 0.0"
    );

    // Degenerate all-Inf weather weights: aggregate_stats and thieving_advisor must agree on
    // uniform 1/N weighting.
    let mut deg_catalog = catalog.clone();
    deg_catalog.weather_types.clear();
    for wid in ["MelvorBase:InfA", "MelvorBase:InfB"] {
        deg_catalog.weather_types.insert(
            wid.into(),
            mi2_data::WeatherType {
                id: wid.into(),
                display_name: wid.into(),
                weight: f64::INFINITY,
            },
        );
    }
    deg_catalog
        .items
        .get_mut("test:WeatherRing")
        .unwrap()
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .bonuses = Some(mi2_data::ModifierBundle {
        component: vec![make_flat_stealth_mod(20.0, weather_cond("MelvorBase:InfA"))],
        ..Default::default()
    });
    deg_catalog
        .items
        .get_mut("test:AdvisorHelm")
        .unwrap()
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .bonuses = Some(mi2_data::ModifierBundle {
        component: vec![make_flat_stealth_mod(40.0, weather_cond("MelvorBase:InfA"))],
        ..Default::default()
    });
    let deg_st = mi2_sim::stats::aggregate_stats(&deg_catalog, &profile, &loadout, &ctx);
    let deg_stealth = deg_st.component_value("MelvorBase:ThievingAction", "FlatStealth");
    assert!(
        (deg_stealth - 10.0).abs() < 1e-9,
        "expected uniform 0.5 weight * 20 = 10 in aggregate_stats, got {deg_stealth}"
    );
    let deg_adv = mi2_sim::thieving_advisor::evaluate_thieving_advisory(
        &deg_catalog,
        &profile,
        &loadout,
        &recipe,
        1.0,
    );
    let deg_helm = deg_adv
        .suggestions
        .iter()
        .find(|s| s.id == "test:AdvisorHelm")
        .expect("AdvisorHelm suggestion under uniform fallback");
    assert!(
        (deg_helm.estimated_stealth_gain - 20.0).abs() < 1e-9,
        "expected uniform 0.5 weight * 40 = 20 in thieving_advisor, got {}",
        deg_helm.estimated_stealth_gain
    );
}

#[test]
fn c2_schedule_combat_cancellation_returns_cancelled() {
    let mut catalog = GameCatalog::default();
    let fixed_attack = |id: &str, dmg: i64| Attack {
        id: id.into(),
        display_name: id.into(),
        damage_type: Some("MelvorBase:Normal".into()),
        hits: vec![serde_json::json!({
            "Count": 1,
            "Interval": 1,
            "Damage": [{
                "Character": "Attacker",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": dmg } }
            }]
        })],
        is_avoidable: false,
        pre_hit_effects: vec![],
        on_hit_effects: vec![],
    };
    catalog
        .attacks
        .insert("test:PlayerHit".into(), fixed_attack("test:PlayerHit", 35));
    catalog
        .attacks
        .insert("test:EnemyPoke".into(), fixed_attack("test:EnemyPoke", 60));
    catalog.attack_stances.insert(
        "MelvorBase:Stab".into(),
        mi2_data::AttackStance {
            id: "MelvorBase:Stab".into(),
            display_name: "Stab".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            accuracy_stat: "MelvorBase:StabAttackBonus".into(),
            evasion_stat: "MelvorBase:StabDefenceBonus".into(),
            bonuses: None,
            experience_gain: vec![],
        },
    );
    catalog.weapon_types.insert(
        "test:SwordType".into(),
        mi2_data::WeaponType {
            id: "test:SwordType".into(),
            display_name: "Sword".into(),
            stances: vec!["MelvorBase:Stab".into()],
        },
    );
    catalog.equipment_slots.insert(
        "MelvorBase:Weapon".into(),
        mi2_data::EquipmentSlot {
            id: "MelvorBase:Weapon".into(),
            display_name: "Weapon".into(),
            fits_type: "MelvorBase:Weapon".into(),
            unlock_requirements: vec![],
        },
    );
    catalog.items.insert(
        "test:Sword".into(),
        mi2_data::Item {
            id: "test:Sword".into(),
            display_name: "Test Sword".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: mi2_data::CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: mi2_data::ItemCapabilities {
                equipment: Some(mi2_data::EquipmentCapability {
                    equipment_type: "MelvorBase:Weapon".into(),
                    occupies_slots: vec!["MelvorBase:Weapon".into()],
                    requirements: vec![],
                    stats: CombatStatsBlock {
                        stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 1000.0)]),
                        ..CombatStatsBlock::default()
                    },
                    bonuses: None,
                    can_equip_quantity: false,
                    attacks: vec![AttackChance {
                        attack_id: "test:PlayerHit".into(),
                        chance: 1.0,
                    }],
                    ammo_type: None,
                    consumes_on: vec![],
                }),
                weapon: Some(mi2_data::WeaponCapability {
                    weapon_type: "test:SwordType".into(),
                    damage_type: "MelvorBase:Normal".into(),
                    elements: vec!["MelvorBase:Neutral".into()],
                    required_ammo_type: None,
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    catalog.items.insert(
        "test:Food".into(),
        mi2_data::Item {
            id: "test:Food".into(),
            display_name: "Test Food".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: mi2_data::CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: mi2_data::ItemCapabilities {
                food: Some(mi2_data::FoodCapability {
                    base_healing: 50,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    catalog.shop_purchases.insert(
        "test:AutoEat".into(),
        mi2_data::ShopPurchase {
            id: "test:AutoEat".into(),
            display_name: "Auto-Eat".into(),
            icon: String::new(),
            subcategory: String::new(),
            description: None,
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
            costs: Default::default(),
            provides: mi2_data::ShopProvides {
                bonuses: Some(mi2_data::ModifierBundle {
                    component: vec![
                        mi2_data::ComponentModifier {
                            stat: mi2_data::StatKey {
                                stats_type: "MelvorBase:AutoEat".into(),
                                name: "Threshold".into(),
                            },
                            value: 0.4,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        mi2_data::ComponentModifier {
                            stat: mi2_data::StatKey {
                                stats_type: "MelvorBase:AutoEat".into(),
                                name: "Efficiency".into(),
                            },
                            value: 1.0,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        mi2_data::ComponentModifier {
                            stat: mi2_data::StatKey {
                                stats_type: "MelvorBase:AutoEat".into(),
                                name: "Limit".into(),
                            },
                            value: 0.8,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            },
        },
    );
    catalog.enemies.insert(
        "test:Enemy".into(),
        Enemy {
            id: "test:Enemy".into(),
            display_name: "Test Enemy".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 50)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 500.0)]),
                ..CombatStatsBlock::default()
            },
            damage_type: Some("MelvorBase:Normal".into()),
            element: None,
            stances: vec![],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "test:EnemyPoke".into(),
                chance: 1.0,
            }],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hitpoints", 20);
    profile.set_skill_level("MelvorBase:Attack", 40);
    profile.set_skill_level("MelvorBase:Strength", 40);
    profile.set_shop_purchase("test:AutoEat", 1);
    profile.owned_pool.owned_items.insert("test:Sword".into());
    // 0 food in bank causes Pass A (stop_on_death: true) to die quickly, entering long Pass B.
    let loadout = SkillLoadout {
        equipment: BTreeMap::from([("MelvorBase:Weapon".into(), "test:Sword".into())]),
        attack_stance: Some("MelvorBase:Stab".into()),
        food: Some(mi2_data::profile::ConsumableSlotConfig::new(
            "test:Food",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    let step = mi2_sim::schedule::ScheduleStepCandidate {
        node_path_key: "combat:test:Enemy".into(),
        item_id: String::new(),
        activity_label: "Test Enemy".into(),
        target: ChainTarget::Combat(CombatTarget::Enemy("test:Enemy".into())),
        loadout,
        is_input_bounded: true,
    };
    let sched = AfkSchedule::SingleWindow {
        hours: 5000.0,
        offline_cap_hours: None,
    };
    let token = SimJobToken::new();
    let cancel_handle = token.clone();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(30));
        cancel_handle.cancel();
    });
    let started = std::time::Instant::now();
    let res = mi2_sim::schedule::evaluate_afk_schedule_plan(
        &catalog,
        &profile,
        &sched,
        &[step],
        None,
        4,
        1,
        None,
        &token,
    );
    let elapsed = started.elapsed();
    canceller.join().expect("canceller thread");
    assert!(
        matches!(res, Err(mi2_sim::runner::SimError::Cancelled)),
        "mid-flight Pass B combat cancellation must return Cancelled, got {res:?}"
    );
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "cancellation took too long: {elapsed:?}"
    );
}

#[test]
fn c3_hunting_access_consumable_depletion_after_successful_trap() {
    let mut catalog = GameCatalog::default();
    catalog
        .items
        .insert("test:Pelt".into(), make_item("test:Pelt"));
    catalog.items.insert(
        "test:Trap".into(),
        Item {
            id: "test:Trap".into(),
            display_name: "Test Trap".into(),
            capabilities: ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "snare".into(),
                    trap_bonuses: Vec::new(),
                    fail_bonuses: Vec::new(),
                }),
                ..Default::default()
            },
            ..make_item("test:Trap")
        },
    );
    catalog.items.insert(
        "test:Pass".into(),
        Item {
            id: "test:Pass".into(),
            display_name: "Single-Use Hunting Pass".into(),
            capabilities: ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:HuntingUtility1".into(),
                    requirements: Vec::new(),
                    bonuses: None,
                    can_equip_quantity: false,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:GlobalActionPerformed".into(),
                        data: json!({
                            "Component": { "Entity": "MelvorBase:EventBus", "Component": "Bus" },
                            "IsSubAction": false
                        }),
                    }],
                }),
                ..Default::default()
            },
            ..make_item("test:Pass")
        },
    );
    catalog.toolbelt_slots.insert(
        "MelvorBase:HuntingUtility1".into(),
        ToolbeltSlot {
            id: "MelvorBase:HuntingUtility1".into(),
            display_name: "Hunting Utility 1".into(),
            skill_id: Some("MelvorBase:Hunting".into()),
            fits_type: "MelvorBase:HuntingUtility".into(),
            unlock_requirements: Vec::new(),
        },
    );
    catalog.hunting_animals.insert(
        "test:Fox".into(),
        HuntingAnimal {
            id: "test:Fox".into(),
            display_name: "Test Fox".into(),
            icon: String::new(),
            location: "test:Forest".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: Vec::new(),
            trap_type: Some("snare".into()),
            base_experience: 10.0,
            log_to_journal: false,
            base_journal_tracking_experience: 0.0,
            base_journal_trapping_experience: 0.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 100.0,
            base_max_track_interval: 100.0,
            base_min_trap_interval: 100.0,
            base_max_trap_interval: 100.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![ChanceItemQty {
                item_id: "test:Pelt".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            surveying_products: Vec::new(),
            rare_species: Vec::new(),
            base_rare_species_chance: 0.0,
            enable_trapless: false,
            trapless_bonuses: Vec::new(),
            trapless_requirements: Vec::new(),
            requirements: vec![mi2_data::requirements::Requirement {
                is_or: false,
                kind: mi2_data::requirements::RequirementKind::ToolbeltItemEquipped {
                    skill_id: "MelvorBase:Hunting".into(),
                    item_id: "test:Pass".into(),
                    quantity: 1,
                },
            }],
            display_requirements: Vec::new(),
        },
    );
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hunting", 10, 0.0);
    profile.owned_pool.set_consumable_quantity("test:Pass", 1);
    profile.owned_pool.set_consumable_quantity("test:Trap", 50);
    let mut lo = SkillLoadout::default();
    lo.toolbelt
        .insert("MelvorBase:HuntingUtility1".into(), "test:Pass".into());
    lo.extra_consumables.insert(
        "MelvorBase:HuntingUtility1".into(),
        ConsumableSlotConfig {
            item_id: "test:Pass".into(),
            depletion_mode: DepletionMode::Deplete,
            enabled: true,
            quantity_override: None,
        },
    );
    lo.trap = Some(ConsumableSlotConfig {
        item_id: "test:Trap".into(),
        depletion_mode: DepletionMode::Deplete,
        enabled: true,
        quantity_override: None,
    });
    let cfg = SkillSimConfig {
        stop_condition: StopCondition::Actions(10),
        max_duration_hours: 1.0,
        ..SkillSimConfig::default()
    };
    let rep = simulate_skill_trial(
        &catalog,
        &profile,
        &lo,
        &SkillActionTarget::Hunting {
            animal_id: "test:Fox".into(),
        },
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(301),
    );
    assert_eq!(rep.actions_completed, 1);
    assert_eq!(
        rep.stop_reason,
        mi2_sim::skills::StopReason::RequiredConsumableDepleted
    );
}

#[test]
fn c3_slayer_target_coins_u64_max_no_i64_wrap() {
    let mut catalog = GameCatalog::default();
    catalog.attacks.insert(
        "test:Hit".into(),
        Attack {
            id: "test:Hit".into(),
            display_name: "Hit".into(),
            damage_type: Some("MelvorBase:Normal".into()),
            is_avoidable: true,
            hits: vec![json!({
                "Count": 1,
                "Interval": 0.0,
                "Damage": [{"Character": "Attacker", "Formula": {"Type": "MelvorBase:StaticDamage", "Data": {"Damage": 100.0}}}]
            })],
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    catalog.enemies.insert(
        "test:Weak".into(),
        Enemy {
            id: "test:Weak".into(),
            display_name: "Weak".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 1)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 5000.0)]),
                ..CombatStatsBlock::default()
            },
            damage_type: None,
            element: None,
            stances: vec![mi2_data::EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "test:Hit".into(),
                chance: 1.0,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );
    catalog.combat_areas.insert(
        "test:Area".into(),
        CombatArea {
            id: "test:Area".into(),
            display_name: "Area".into(),
            icon: String::new(),
            category: "MelvorBase:Standard".into(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["test:Weak".into()],
            passives: Vec::new(),
            effect: None,
            rewards: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.slayer_masters.insert(
        "test:Master".into(),
        SlayerMaster {
            id: "test:Master".into(),
            display_name: "Master".into(),
            icon: String::new(),
            areas: vec!["test:Area".into()],
            unlock_requirements: Vec::new(),
            base_task_length: 3,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 0,
            },
            block_slots: Vec::new(),
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 0,
            },
            reward_currency: "MelvorBase:SlayerCoins".into(),
        },
    );
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hitpoints", 50, 0.0);
    profile.set_skill_progress("MelvorBase:Attack", 50, 0.0);
    profile.set_skill_progress("MelvorBase:Strength", 50, 0.0);
    profile.set_skill_progress("MelvorBase:Slayer", 50, 0.0);
    let cfg = CombatSimConfig {
        max_duration_hours: 0.05,
        ..CombatSimConfig::default()
    };
    let rep = simulate_slayer_master_trial_with_config(
        &catalog,
        &profile,
        "test:Master",
        SlayerStopCondition::TargetSlayerCoins(u64::MAX),
        None,
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(302),
    );
    assert_ne!(
        rep.stop_reason,
        CombatStopReason::TargetCoinsReached,
        "u64::MAX TargetSlayerCoins must not wrap to -1 i64 and stop immediately"
    );
    assert!(rep.total_kills > 0, "expected kills before duration cap");
}

#[test]
fn c3_multi_stance_enemy_analytical_safety_detects_second_stance() {
    let mut catalog = GameCatalog::default();
    catalog.attacks.insert(
        "test:Swing".into(),
        Attack {
            id: "test:Swing".into(),
            display_name: "Swing".into(),
            damage_type: Some("MelvorBase:Normal".into()),
            is_avoidable: false,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{"Character": "Attacker", "Formula": {"Type": "MelvorBase:Fixed", "Data": {"Damage": 50}}}]
            })],
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    catalog.enemies.insert(
        "test:Dual".into(),
        Enemy {
            id: "test:Dual".into(),
            display_name: "Dual Stance".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 10)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([
                    ("MelvorBase:AttackInterval".into(), 2000.0),
                    ("MelvorBase:MaxHit".into(), 50.0),
                ]),
                ..CombatStatsBlock::default()
            },
            damage_type: None,
            element: None,
            stances: vec![
                mi2_data::EnemyStanceWeight {
                    stance_id: "test:SafeStance".into(),
                    weight: 0.9,
                },
                mi2_data::EnemyStanceWeight {
                    stance_id: "test:LethalStance".into(),
                    weight: 0.1,
                },
            ],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "test:Swing".into(),
                chance: 1.0,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );
    catalog.attack_stances.insert(
        "test:SafeStance".into(),
        mi2_data::AttackStance {
            id: "test:SafeStance".into(),
            display_name: "Safe".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            evasion_stat: String::new(),
            accuracy_stat: String::new(),
            experience_gain: Vec::new(),
            bonuses: None,
        },
    );
    catalog.attack_stances.insert(
        "test:LethalStance".into(),
        mi2_data::AttackStance {
            id: "test:LethalStance".into(),
            display_name: "Lethal".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Magic".into(),
            evasion_stat: String::new(),
            accuracy_stat: String::new(),
            experience_gain: Vec::new(),
            bonuses: Some(ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Character".into(),
                        name: "PercentDamageDealt".into(),
                    },
                    value: 2.0,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            }),
        },
    );
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hitpoints", 10, 0.0); // 100 HP
    let loadout = SkillLoadout::default();
    let sum = mi2_sim::combat::build_encounter_summary(
        &catalog,
        &profile,
        &loadout,
        "test:Dual",
        None,
        false,
    )
    .expect("summary");
    assert_eq!(
        sum.enemy_snapshot.attack_stance, "test:LethalStance",
        "build_encounter_summary must choose worst-case stance (test:LethalStance), got {} (hit={})",
        sum.enemy_snapshot.attack_stance, sum.enemy_worst_case_hit
    );
    assert!(sum.enemy_worst_case_hit >= 100);
    assert!(
        sum.lethal_oneshot_warning,
        "multi-stance enemy hitting >= max_hp on stance 1 must flag lethal_oneshot_warning"
    );

    // Control: single-stance enemy with only SafeStance must NOT flag lethal_oneshot_warning
    let mut safe_enemy = catalog.enemies.get("test:Dual").unwrap().clone();
    safe_enemy.id = "test:SafeOnly".into();
    safe_enemy.stances = vec![mi2_data::EnemyStanceWeight {
        stance_id: "test:SafeStance".into(),
        weight: 1.0,
    }];
    catalog.enemies.insert("test:SafeOnly".into(), safe_enemy);
    let safe_sum = mi2_sim::combat::build_encounter_summary(
        &catalog,
        &profile,
        &loadout,
        "test:SafeOnly",
        None,
        false,
    )
    .expect("safe summary");
    assert!(
        !safe_sum.lethal_oneshot_warning,
        "single-stance control with SafeStance only must not flag lethal_oneshot_warning (hit={}, safe={})",
        safe_sum.enemy_worst_case_hit, safe_sum.auto_eat_safe_max_hit
    );

    // Verify runner.run_combat_lab (which uses runner::build_snapshot_and_summary_with_cfg) also detects it
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let lab = runner
        .run_combat_lab(
            &mi2_sim::runner::CombatLabRequest {
                profile,
                target: CombatTarget::Enemy("test:Dual".into()),
                loadout_override: Some(loadout),
                duration_hours: 0.05,
                trials: 5,
                seed: 304,
                ..Default::default()
            },
            &SimJobToken::new(),
        )
        .expect("run_combat_lab");
    assert!(
        lab.lethal_oneshot_warning,
        "run_combat_lab must flag lethal_oneshot_warning for lethal second stance"
    );
}

#[test]
fn c3_food_eaten_stun_interrupt_syncs_turn_and_unbuffers() {
    let mut catalog = GameCatalog::default();
    catalog
        .stun_effects
        .insert("test:Stun1".into(), make_effect_def("test:Stun1", false));
    if let Some(def) = catalog.stun_effects.get_mut("test:Stun1") {
        def.default_turns = Some(1);
    }
    catalog.items.insert(
        "test:Food".into(),
        Item {
            id: "test:Food".into(),
            display_name: "Food".into(),
            capabilities: ItemCapabilities {
                food: Some(mi2_data::FoodCapability {
                    base_healing: 200,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
            ..make_item("test:Food")
        },
    );
    catalog.items.insert(
        "test:StunRing".into(),
        Item {
            id: "test:StunRing".into(),
            display_name: "Stun Ring".into(),
            capabilities: ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Ring".into(),
                    occupies_slots: vec!["MelvorBase:Ring".into()],
                    requirements: Vec::new(),
                    stats: CombatStatsBlock::default(),
                    bonuses: Some(ModifierBundle {
                        combat_effect: vec![json!({
                            "Character": {"Component": "Player"},
                            "Chance": 1.0,
                            "Modifier": {
                                "Effect": {"Type": "MelvorBase:Stun", "Data": {"Effect": "test:Stun1", "Configuration": {"Turns": 1}}},
                                "AppliesTo": "Target",
                                "Trigger": {"Type": "MelvorBase:FoodEaten", "Data": {"IsAutoEat": true}}
                            }
                        })],
                        ..Default::default()
                    }),
                    can_equip_quantity: false,
                    attacks: Vec::new(),
                    ammo_type: None,
                    consumes_on: Vec::new(),
                }),
                ..Default::default()
            },
            ..make_item("test:StunRing")
        },
    );
    catalog.attacks.insert(
        "test:EHit".into(),
        Attack {
            id: "test:EHit".into(),
            display_name: "EHit".into(),
            damage_type: Some("MelvorBase:Normal".into()),
            is_avoidable: false,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{"Character": "Attacker", "Formula": {"Type": "MelvorBase:Fixed", "Data": {"Damage": 180}}}]
            })],
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    catalog.attacks.insert(
        "test:PHit".into(),
        Attack {
            id: "test:PHit".into(),
            display_name: "PHit".into(),
            damage_type: Some("MelvorBase:Normal".into()),
            is_avoidable: false,
            hits: vec![json!({
                "Count": 1,
                "Interval": 0.0,
                "Damage": [{"Character": "Attacker", "Formula": {"Type": "MelvorBase:StaticDamage", "Data": {"Damage": 1.0}}}]
            })],
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    catalog.enemies.insert(
        "test:Bruiser".into(),
        Enemy {
            id: "test:Bruiser".into(),
            display_name: "Bruiser".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 500)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 1000.0)]),
                ..CombatStatsBlock::default()
            },
            damage_type: None,
            element: None,
            stances: vec![mi2_data::EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "test:EHit".into(),
                chance: 1.0,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );
    catalog.shop_purchases.insert(
        "MelvorBase:AutoEatTier1".into(),
        ShopPurchase {
            id: "MelvorBase:AutoEatTier1".into(),
            display_name: "Auto Eat".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            costs: CostBundle::default(),
            provides: ShopProvides {
                items: Vec::new(),
                currencies: Vec::new(),
                bonuses: Some(ModifierBundle {
                    component: vec![
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:AutoEat".into(),
                                name: "Threshold".into(),
                            },
                            value: 0.4,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:AutoEat".into(),
                                name: "Efficiency".into(),
                            },
                            value: 1.0,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:AutoEat".into(),
                                name: "Limit".into(),
                            },
                            value: 1.0,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                    ],
                    ..Default::default()
                }),
            },
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hitpoints", 20, 0.0); // 200 HP
    profile
        .shop_purchases
        .insert("MelvorBase:AutoEatTier1".into(), 1);
    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:Ring".into(), "test:StunRing".into());
    loadout.food = Some(ConsumableSlotConfig {
        item_id: "test:Food".into(),
        depletion_mode: DepletionMode::Infinite,
        enabled: true,
        quantity_override: None,
    });
    let cfg = CombatSimConfig {
        max_duration_hours: 10.0 / 3600.0,
        ..CombatSimConfig::default()
    };
    let rep = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("test:Bruiser".into()),
        CombatStopCondition::DurationHours(10.0 / 3600.0),
        None,
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(305),
    );
    assert!(
        rep.food_consumed >= 4,
        "1-turn stun applied by FoodEaten must end after 1 skipped turn (>=4 hits in 10s), got food_consumed={}",
        rep.food_consumed
    );
}

#[test]
fn c3_upgrade_roi_large_u64_bank_quantity_affordable() {
    let mut catalog = GameCatalog::default();
    catalog
        .items
        .insert("test:Log".into(), make_item("test:Log"));
    catalog
        .items
        .insert("test:Token".into(), make_item("test:Token"));
    catalog.toolbelt_slots.insert(
        "MelvorBase:WoodcuttingAxe".into(),
        ToolbeltSlot {
            id: "MelvorBase:WoodcuttingAxe".into(),
            display_name: "Woodcutting Axe".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            fits_type: "MelvorBase:WoodcuttingAxe".into(),
            unlock_requirements: Vec::new(),
        },
    );
    catalog.items.insert(
        "test:Axe".into(),
        Item {
            id: "test:Axe".into(),
            display_name: "Test Axe".into(),
            capabilities: ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:WoodcuttingAxe".into(),
                    requirements: Vec::new(),
                    bonuses: Some(ModifierBundle {
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:WoodcuttingAction".into(),
                                name: "PercentXPGained".into(),
                            },
                            value: 0.2,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        ..Default::default()
                    }),
                    can_equip_quantity: false,
                    consumes_on: Vec::new(),
                }),
                ..Default::default()
            },
            ..make_item("test:Axe")
        },
    );
    catalog.woodcutting_recipes.insert(
        "test:Chop".into(),
        mi2_data::WoodcuttingRecipe {
            id: "test:Chop".into(),
            display_name: "Chop".into(),
            icon: String::new(),
            category: Some("MelvorBase:Trees".into()),
            subcategory: None,
            product: ItemQty {
                item_id: "test:Log".into(),
                quantity: 1,
            },
            base_experience: 10.0,
            base_interval: 1000.0,
            base_max_health: 1,
            random_products_per_hit: Vec::new(),
            random_products_per_cut: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.shop_purchases.insert(
        "test:BuyAxe".into(),
        ShopPurchase {
            id: "test:BuyAxe".into(),
            display_name: "Buy Test Axe".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:Token".into(),
                    quantity: 1,
                }],
                ..Default::default()
            },
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "test:Axe".into(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
                bonuses: Some(ModifierBundle {
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:Experience".into(),
                            name: "PercentXPGained".into(),
                        },
                        value: 0.2,
                        local_context: None,
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    ..Default::default()
                }),
            },
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Woodcutting", 10, 0.0);
    profile.owned_pool.set_bank_quantity("test:Token", u64::MAX);
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let req = mi2_sim::runner::UpgradeRoiRequest {
        profile,
        target: ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
            recipe_id: "test:Chop".into(),
        }),
        objective: ObjectiveMetric::EffectiveTargetXpPerHr,
        use_bank_stock: true,
        include_unaffordable: true,
        max_results: 12,
        seed: 306,
    };
    let rep = runner
        .evaluate_upgrade_roi(&req, &SimJobToken::new())
        .expect("upgrade roi");
    let entry = rep
        .entries
        .iter()
        .find(|e| e.upgrade_id.contains("test:BuyAxe"))
        .unwrap_or_else(|| {
            panic!(
                "missing test:BuyAxe in {:?}",
                rep.entries
                    .iter()
                    .map(|e| &e.upgrade_id)
                    .collect::<Vec<_>>()
            )
        });
    assert!(
        entry.affordable_now,
        "bank_quantity = u64::MAX must be affordable for qty=1 (no i64 wrap)"
    );
}

#[test]
fn c3_screen_combat_candidate_slayer_uses_sanitized_loadout() {
    let mut catalog = GameCatalog::default();
    catalog.items.insert(
        "test:AreaLantern".into(),
        Item {
            id: "test:AreaLantern".into(),
            display_name: "Area Lantern".into(),
            capabilities: ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:CombatUtility1".into(),
                    requirements: Vec::new(),
                    bonuses: None,
                    can_equip_quantity: false,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:CharacterAttacked".into(),
                        data: json!({
                            "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" }
                        }),
                    }],
                }),
                ..Default::default()
            },
            ..make_item("test:AreaLantern")
        },
    );
    catalog.toolbelt_slots.insert(
        "MelvorBase:CombatUtility1".into(),
        ToolbeltSlot {
            id: "MelvorBase:CombatUtility1".into(),
            display_name: "Combat Utility 1".into(),
            skill_id: Some("MelvorBase:Combat".into()),
            fits_type: "MelvorBase:CombatUtility".into(),
            unlock_requirements: Vec::new(),
        },
    );
    catalog.attacks.insert(
        "test:Hit".into(),
        Attack {
            id: "test:Hit".into(),
            display_name: "Hit".into(),
            damage_type: Some("MelvorBase:Normal".into()),
            is_avoidable: true,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{"Character": "Attacker", "Formula": {"Type": "MelvorBase:Fixed", "Data": {"Damage": 50}}}]
            })],
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    catalog.enemies.insert(
        "test:Goblin".into(),
        Enemy {
            id: "test:Goblin".into(),
            display_name: "Goblin".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 2)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 3000.0)]),
                ..CombatStatsBlock::default()
            },
            damage_type: None,
            element: None,
            stances: vec![mi2_data::EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "test:Hit".into(),
                chance: 1.0,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );
    let mut lantern_mob = catalog.enemies.get("test:Goblin").unwrap().clone();
    lantern_mob.id = "test:LanternMob".into();
    catalog
        .enemies
        .insert("test:LanternMob".into(), lantern_mob);
    catalog.combat_areas.insert(
        "test:LanternArea".into(),
        CombatArea {
            id: "test:LanternArea".into(),
            display_name: "Lantern Area".into(),
            icon: String::new(),
            category: "MelvorBase:Standard".into(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["test:LanternMob".into()],
            passives: Vec::new(),
            effect: None,
            rewards: None,
            unlock_requirements: vec![mi2_data::requirements::Requirement {
                is_or: false,
                kind: mi2_data::requirements::RequirementKind::ToolbeltItemEquipped {
                    skill_id: "MelvorBase:Combat".into(),
                    item_id: "test:AreaLantern".into(),
                    quantity: 1,
                },
            }],
            display_requirements: Vec::new(),
        },
    );
    catalog.combat_areas.insert(
        "test:SlayerArea".into(),
        CombatArea {
            id: "test:SlayerArea".into(),
            display_name: "Slayer Area".into(),
            icon: String::new(),
            category: "MelvorBase:Standard".into(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["test:Goblin".into()],
            passives: Vec::new(),
            effect: None,
            rewards: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.slayer_masters.insert(
        "test:Master".into(),
        SlayerMaster {
            id: "test:Master".into(),
            display_name: "Test Master".into(),
            icon: String::new(),
            areas: vec!["test:SlayerArea".into()],
            unlock_requirements: Vec::new(),
            base_task_length: 3,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 0,
            },
            block_slots: Vec::new(),
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 0,
            },
            reward_currency: "MelvorBase:SlayerCoins".into(),
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hitpoints", 50, 0.0);
    profile.set_skill_progress("MelvorBase:Attack", 50, 0.0);
    profile.set_skill_progress("MelvorBase:Strength", 50, 0.0);
    profile.set_skill_progress("MelvorBase:Slayer", 50, 0.0);
    profile
        .owned_pool
        .set_consumable_quantity("test:AreaLantern", 50);
    let mut combat_lo = SkillLoadout::default();
    combat_lo.toolbelt.insert(
        "MelvorBase:CombatUtility1".into(),
        "test:AreaLantern".into(),
    );
    combat_lo.extra_consumables.insert(
        "MelvorBase:CombatUtility1".into(),
        ConsumableSlotConfig {
            item_id: "test:AreaLantern".into(),
            depletion_mode: DepletionMode::Deplete,
            enabled: true,
            quantity_override: None,
        },
    );
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), combat_lo);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let rows = runner
        .rank_skill_methods_with_progress(
            &profile,
            Some("MelvorBase:Slayer"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                use_bank_stock: false,
                ..RankingSimOptions::default()
            },
            false,
            &SimJobToken::new(),
            |_| {},
            |_, _, _| {},
        )
        .expect("rank slayer methods");
    let master_row = rows
        .iter()
        .find(|r| r.target_id == "test:Master")
        .unwrap_or_else(|| {
            panic!(
                "missing test:Master in {:?}",
                rows.iter().map(|r| &r.target_id).collect::<Vec<_>>()
            )
        });
    assert!(
        master_row.blocked_reason.is_none(),
        "sanitized SlayerMaster must not be blocked by stripped AreaLantern: {:?}",
        master_row.blocked_reason
    );
    assert!(
        master_row.effective_target_xp_per_hr > 0.0,
        "expected positive Slayer XP/hr for test:Master, got {}",
        master_row.effective_target_xp_per_hr
    );
}

#[test]
fn c3_enemy_on_death_stun_fatal_end_of_turn_dot_records_player_death() {
    let mut catalog = GameCatalog::default();
    let mut stun_def = make_effect_def("test:Stun1", false);
    stun_def.default_turns = Some(1);
    catalog.stun_effects.insert("test:Stun1".into(), stun_def);

    let fatal_dot: CombatEffectDef = serde_json::from_value(json!({
        "id": "test:FatalEndDot",
        "display_name": "Fatal End Dot",
        "icon": "",
        "is_positive": false,
        "default_turns": 5,
        "damage_per_turn": {
            "Character": "Source",
            "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 500 } }
        },
        "modifiers": []
    }))
    .expect("fatal dot def");
    catalog
        .end_of_turn_damage_effects
        .insert("test:FatalEndDot".into(), fatal_dot);

    catalog.attacks.insert(
        "test:DoubleHit".into(),
        Attack {
            id: "test:DoubleHit".into(),
            display_name: "Double Hit".into(),
            damage_type: Some("MelvorBase:Normal".into()),
            is_avoidable: false,
            hits: vec![json!({
                "Count": 2,
                "Interval": 2,
                "Damage": [{"Character": "Attacker", "Formula": {"Type": "MelvorBase:Fixed", "Data": {"Damage": 100}}}]
            })],
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    catalog.items.insert(
        "test:DoubleStrikeWeapon".into(),
        Item {
            id: "test:DoubleStrikeWeapon".into(),
            display_name: "Double Strike Weapon".into(),
            capabilities: ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Weapon".into(),
                    occupies_slots: vec!["MelvorBase:Weapon".into()],
                    requirements: Vec::new(),
                    stats: CombatStatsBlock {
                        stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 1000.0)]),
                        ..CombatStatsBlock::default()
                    },
                    bonuses: None,
                    can_equip_quantity: false,
                    attacks: vec![AttackChance {
                        attack_id: "test:DoubleHit".into(),
                        chance: 1.0,
                    }],
                    ammo_type: None,
                    consumes_on: Vec::new(),
                }),
                ..Default::default()
            },
            ..make_item("test:DoubleStrikeWeapon")
        },
    );
    catalog.combat_passives.insert(
        "test:DeathStunPassive".into(),
        mi2_data::CombatPassive {
            id: "test:DeathStunPassive".into(),
            display_name: "Death Stun Passive".into(),
            modifiers: ModifierBundle {
                combat_effect: vec![
                    json!({
                        "Character": { "Entity": "MelvorBase:Combat", "Component": "Enemy" },
                        "Chance": 1.0,
                        "Modifier": {
                            "Effect": { "Type": "MelvorBase:EndOfTurnDamage", "Data": { "Effect": "test:FatalEndDot" } },
                            "AppliesTo": "Target",
                            "Trigger": { "Type": "MelvorBase:AtStartOfFight", "Data": {} }
                        }
                    }),
                    json!({
                        "Character": { "Entity": "MelvorBase:Combat", "Component": "Enemy" },
                        "Chance": 1.0,
                        "Modifier": {
                            "Effect": { "Type": "MelvorBase:Stun", "Data": { "Effect": "test:Stun1", "Configuration": { "Turns": 1 } } },
                            "AppliesTo": "Target",
                            "Trigger": { "Type": "MelvorBase:OnDeath", "Data": {} }
                        }
                    }),
                ],
                ..Default::default()
            },
        },
    );
    catalog.enemies.insert(
        "test:DeathStunMob".into(),
        Enemy {
            id: "test:DeathStunMob".into(),
            display_name: "Death Stun Mob".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 5)]), // 50 HP
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 60000.0)]),
                ..CombatStatsBlock::default()
            },
            damage_type: None,
            element: None,
            stances: vec![mi2_data::EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "test:DoubleHit".into(),
                chance: 1.0,
            }],
            passives: vec!["test:DeathStunPassive".into()],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hitpoints", 10, 0.0); // 100 HP
    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:DoubleStrikeWeapon".into());

    let cfg = CombatSimConfig {
        stop_on_death: true,
        ..CombatSimConfig::default()
    };
    let rep = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("test:DeathStunMob".into()),
        CombatStopCondition::Kills(1),
        None,
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(307),
    );
    assert_eq!(
        rep.stop_reason,
        CombatStopReason::PlayerDied,
        "enemy OnDeath stun -> fatal EndOfTurnDamage must record PlayerDied (kills={}, deaths={}, dmg_taken={})",
        rep.kills,
        rep.deaths,
        rep.total_damage_taken_by_player
    );
    assert_eq!(rep.deaths, 1);
    assert_eq!(rep.kills, 0);
}

#[test]
fn c3_enemy_on_death_stun_removal_effect_does_not_fire_prematurely() {
    let mut catalog = GameCatalog::default();
    let removal_dot: CombatEffectDef = serde_json::from_value(json!({
        "id": "test:RemovalDot",
        "display_name": "Removal Dot",
        "icon": "",
        "is_positive": false,
        "proc_interval": 500.0,
        "proc_count": 5,
        "damage_per_proc": {
            "Character": "Source",
            "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 40 } }
        },
        "modifiers": []
    }))
    .expect("removal dot def");
    catalog
        .damage_over_time_effects
        .insert("test:RemovalDot".into(), removal_dot);

    let mut stun_def = make_effect_def("test:StunWithRemovalDot", false);
    stun_def.default_turns = Some(1);
    stun_def.removal_effect = Some(json!({
        "Type": "MelvorBase:DamageOverTime",
        "Data": { "Effect": "test:RemovalDot", "Configuration": { "StacksToAdd": 1 } }
    }));
    catalog
        .stun_effects
        .insert("test:StunWithRemovalDot".into(), stun_def);

    catalog.attacks.insert(
        "test:DoubleHit".into(),
        Attack {
            id: "test:DoubleHit".into(),
            display_name: "Double Hit".into(),
            damage_type: Some("MelvorBase:Normal".into()),
            is_avoidable: false,
            hits: vec![json!({
                "Count": 2,
                "Interval": 2,
                "Damage": [{"Character": "Attacker", "Formula": {"Type": "MelvorBase:Fixed", "Data": {"Damage": 100}}}]
            })],
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    catalog.items.insert(
        "test:DoubleStrikeWeapon".into(),
        Item {
            id: "test:DoubleStrikeWeapon".into(),
            display_name: "Double Strike Weapon".into(),
            capabilities: ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Weapon".into(),
                    occupies_slots: vec!["MelvorBase:Weapon".into()],
                    requirements: Vec::new(),
                    stats: CombatStatsBlock {
                        stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 1000.0)]),
                        ..CombatStatsBlock::default()
                    },
                    bonuses: None,
                    can_equip_quantity: false,
                    attacks: vec![AttackChance {
                        attack_id: "test:DoubleHit".into(),
                        chance: 1.0,
                    }],
                    ammo_type: None,
                    consumes_on: Vec::new(),
                }),
                ..Default::default()
            },
            ..make_item("test:DoubleStrikeWeapon")
        },
    );
    catalog.combat_passives.insert(
        "test:DeathRemovalStunPassive".into(),
        mi2_data::CombatPassive {
            id: "test:DeathRemovalStunPassive".into(),
            display_name: "Death Removal Stun Passive".into(),
            modifiers: ModifierBundle {
                combat_effect: vec![json!({
                    "Character": { "Entity": "MelvorBase:Combat", "Component": "Enemy" },
                    "Chance": 1.0,
                    "Modifier": {
                        "Effect": { "Type": "MelvorBase:Stun", "Data": { "Effect": "test:StunWithRemovalDot", "Configuration": { "Turns": 1 } } },
                        "AppliesTo": "Target",
                        "Trigger": { "Type": "MelvorBase:OnDeath", "Data": {} }
                    }
                })],
                ..Default::default()
            },
        },
    );
    catalog.enemies.insert(
        "test:DeathRemovalStunMob".into(),
        Enemy {
            id: "test:DeathRemovalStunMob".into(),
            display_name: "Death Removal Stun Mob".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 5)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 60000.0)]),
                ..CombatStatsBlock::default()
            },
            damage_type: None,
            element: None,
            stances: vec![mi2_data::EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "test:DoubleHit".into(),
                chance: 1.0,
            }],
            passives: vec!["test:DeathRemovalStunPassive".into()],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hitpoints", 10, 0.0);
    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:DoubleStrikeWeapon".into());

    let cfg = CombatSimConfig {
        stop_on_death: true,
        ..CombatSimConfig::default()
    };
    let rep = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("test:DeathRemovalStunMob".into()),
        CombatStopCondition::Kills(2),
        None,
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(308),
    );
    assert_eq!(
        rep.stop_reason,
        CombatStopReason::KillsReached,
        "OnDeath 1-turn Stun applied mid-multi-hit must not prematurely expire and fire removal_effect (kills={}, deaths={}, dmg_taken={})",
        rep.kills,
        rep.deaths,
        rep.total_damage_taken_by_player
    );
    assert_eq!(rep.kills, 2);
    assert_eq!(rep.deaths, 0);
    assert_eq!(rep.total_damage_taken_by_player, 0);
}

#[test]
fn perf_wave1_sparse_stock_cow_and_mastery_bonus_invalidation_parity() {
    // 1. OwnedPool Shared<T> CoW isolation & no-op write preservation.
    let mut base = PlayerProfile::default();
    base.owned_pool.set_bank_quantity("test:Food", 100);
    base.owned_pool.set_consumable_quantity("test:Food", 0);
    base.owned_pool.set_currency("MelvorBase:GP", 500);
    let mut clone = base.clone();
    assert!(
        base.owned_pool
            .bank_quantities
            .ptr_eq(&clone.owned_pool.bank_quantities)
    );
    // No-op write keeps Arc pointer shared.
    clone.owned_pool.set_bank_quantity("test:Food", 100);
    assert!(
        base.owned_pool
            .bank_quantities
            .ptr_eq(&clone.owned_pool.bank_quantities)
    );
    // Currency mutation must not CoW-clone bank_quantities.
    clone.owned_pool.set_currency("MelvorBase:GP", 750);
    assert!(
        base.owned_pool
            .bank_quantities
            .ptr_eq(&clone.owned_pool.bank_quantities)
    );
    assert_eq!(base.owned_pool.currency("MelvorBase:GP"), 500);
    assert_eq!(clone.owned_pool.currency("MelvorBase:GP"), 750);

    // 2. Explicit consumable_quantities == 0 must not resurrect from bank in sparse combat mask/session.
    let mut catalog = GameCatalog::default();
    catalog.items.insert(
        "test:Food".into(),
        Item {
            id: "test:Food".into(),
            display_name: "Food".into(),
            capabilities: ItemCapabilities {
                food: Some(mi2_data::FoodCapability {
                    base_healing: 100,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
            ..make_item("test:Food")
        },
    );
    let lo = SkillLoadout {
        food: Some(ConsumableSlotConfig {
            item_id: "test:Food".into(),
            depletion_mode: DepletionMode::Deplete,
            enabled: true,
            quantity_override: None,
        }),
        ..Default::default()
    };
    let mask = ActiveConsumableMask::initial(&catalog, &base, &lo, &CombatSimConfig::default());
    assert!(
        !mask.food_active,
        "consumable_quantities=0 must override bank_quantities=100 in ActiveConsumableMask::initial"
    );

    // 3. Dynamic skill trial with 0 level-ups vs 1 level-up reports exact final_skill_levels
    //    without forcing working_profile.to_mut() on 0 level-ups.
    catalog
        .items
        .insert("test:Log".into(), make_item("test:Log"));
    catalog.woodcutting_recipes.insert(
        "test:Chop".into(),
        mi2_data::WoodcuttingRecipe {
            id: "test:Chop".into(),
            display_name: "Chop".into(),
            icon: String::new(),
            category: Some("MelvorBase:Trees".into()),
            subcategory: None,
            product: ItemQty {
                item_id: "test:Log".into(),
                quantity: 1,
            },
            base_experience: 10.0,
            base_interval: 1000.0,
            base_max_health: 1,
            random_products_per_hit: Vec::new(),
            random_products_per_cut: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let mut wc_prof = PlayerProfile::default();
    wc_prof.set_skill_progress("MelvorBase:Woodcutting", 1, 0.0);
    let no_lvl = simulate_skill_trial(
        &catalog,
        &wc_prof,
        &SkillLoadout::default(),
        &SkillActionTarget::Woodcutting {
            recipe_id: "test:Chop".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(2),
            progression_mode: ProgressionMode::Dynamic,
            ..SkillSimConfig::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(401),
    );
    assert_eq!(
        no_lvl
            .final_skill_levels
            .get("MelvorBase:Woodcutting")
            .copied(),
        Some(1)
    );
    let lvl_up = simulate_skill_trial(
        &catalog,
        &wc_prof,
        &SkillLoadout::default(),
        &SkillActionTarget::Woodcutting {
            recipe_id: "test:Chop".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(15),
            progression_mode: ProgressionMode::Dynamic,
            ..SkillSimConfig::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(402),
    );
    assert!(
        lvl_up
            .final_skill_levels
            .get("MelvorBase:Woodcutting")
            .copied()
            .unwrap_or(1)
            >= 2
    );

    // 4. Synthetic GameCatalog mutated with a Level-gated MasteryGuildBonus (without rebuilding
    //    AcquisitionIndex) must still evaluate Source 7 even when BOTH mastery_guild_bonuses and
    //    mastery_guild_ranks are empty (`R1-P2a`).
    let mut bonus_cat = GameCatalog::default();
    bonus_cat.mastery_guild_bonuses.insert(
        "test:Bonus1".into(),
        mi2_data::MasteryGuildBonus {
            id: "test:Bonus1".into(),
            skill_id: None,
            display_name: "Bonus 1".into(),
            requirements: vec![mi2_data::requirements::Requirement {
                kind: mi2_data::requirements::RequirementKind::Level {
                    skill_id: "MelvorBase:Woodcutting".into(),
                    level: 1,
                },
                is_or: false,
            }],
            custom_description: None,
            rewards: mi2_data::MasteryGuildBonusRewards {
                items: Vec::new(),
                currencies: Vec::new(),
                bonuses: Some(ModifierBundle {
                    global: vec![mi2_data::GlobalModifier {
                        stat_group: "GlobalFlatXpGained".into(),
                        value: 7.0,
                        condition: None,
                        scaling: None,
                    }],
                    ..Default::default()
                }),
            },
        },
    );
    let mut bonus_prof = PlayerProfile::default();
    bonus_prof.set_skill_level("MelvorBase:Woodcutting", 1);
    assert!(bonus_prof.mastery_guild_bonuses.is_empty());
    assert!(bonus_prof.mastery_guild_ranks.is_empty());
    let st = mi2_sim::stats::aggregate_stats(
        &bonus_cat,
        &bonus_prof,
        &SkillLoadout::default(),
        &mi2_sim::stats::ModifierContext::default(),
    );
    assert_eq!(st.global("GlobalFlatXpGained").final_value, 7.0);
}

#[test]
fn perf_wave2_cost_buffer_mastery_hints_and_combat_buff_memo_parity() {
    use mi2_data::requirements::Requirement;
    use mi2_data::requirements::RequirementKind;

    // 1. Multi-step Artisan CostBuffer exact parity:
    //    - 4 steps/craft, 35% preservation, 25% doubling
    //    - Level-gated equipment swaps PercentIngredientCost from 0.0 -> -0.25 at Smithing Lv.2
    //    - Duration ends mid-craft on an unfinished step (health > 0)
    //    Compare unbuffered (`enforce_ingredient_stock: true` with huge stock) vs CostBuffer (`false`).
    let mut artisan_cat = GameCatalog::default();
    for id in ["test:Ore", "test:Bar"] {
        artisan_cat.items.insert(id.into(), make_item(id));
    }
    artisan_cat.equipment_slots.insert(
        "MelvorBase:Weapon".into(),
        EquipmentSlot {
            id: "MelvorBase:Weapon".into(),
            display_name: "Weapon".into(),
            fits_type: "MelvorBase:Weapon".into(),
            unlock_requirements: Vec::new(),
        },
    );
    artisan_cat.equipment_slots.insert(
        "MelvorBase:Ring".into(),
        EquipmentSlot {
            id: "MelvorBase:Ring".into(),
            display_name: "Ring".into(),
            fits_type: "MelvorBase:Ring".into(),
            unlock_requirements: Vec::new(),
        },
    );
    artisan_cat.items.insert(
        "test:Lv2Hammer".into(),
        Item {
            id: "test:Lv2Hammer".into(),
            display_name: "Lv2 Hammer".into(),
            capabilities: ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Weapon".into(),
                    occupies_slots: vec!["MelvorBase:Weapon".into()],
                    requirements: vec![Requirement {
                        kind: RequirementKind::Level {
                            skill_id: "MelvorBase:Smithing".into(),
                            level: 2,
                        },
                        is_or: false,
                    }],
                    stats: CombatStatsBlock::default(),
                    bonuses: Some(ModifierBundle {
                        component: vec![comp_mod(
                            "MelvorBase:ArtisanAction",
                            "PercentIngredientCost",
                            -0.25,
                            None,
                        )],
                        ..Default::default()
                    }),
                    can_equip_quantity: false,
                    attacks: Vec::new(),
                    ammo_type: None,
                    consumes_on: Vec::new(),
                }),
                ..Default::default()
            },
            ..make_item("test:Lv2Hammer")
        },
    );
    artisan_cat.items.insert(
        "test:PresRing".into(),
        Item {
            id: "test:PresRing".into(),
            display_name: "Preservation Ring".into(),
            capabilities: ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Ring".into(),
                    occupies_slots: vec!["MelvorBase:Ring".into()],
                    requirements: Vec::new(),
                    stats: CombatStatsBlock::default(),
                    bonuses: Some(ModifierBundle {
                        component: vec![
                            comp_mod("MelvorBase:ArtisanAction", "PreservationChance", 0.35, None),
                            comp_mod("MelvorBase:ArtisanAction", "DoublingChance", 0.25, None),
                        ],
                        ..Default::default()
                    }),
                    can_equip_quantity: false,
                    attacks: Vec::new(),
                    ammo_type: None,
                    consumes_on: Vec::new(),
                }),
                ..Default::default()
            },
            ..make_item("test:PresRing")
        },
    );
    artisan_cat.artisan_recipes.insert(
        "test:SmeltBar".into(),
        ArtisanRecipe {
            id: "test:SmeltBar".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Smelt Bar".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 40.0,
            base_interval: 1000.0,
            steps: 4,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:Ore".into(),
                    quantity: 4,
                }],
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 10,
                }],
            },
            products: vec![ChanceItemQty {
                item_id: "test:Bar".into(),
                chance: 1.0,
                quantity: 1,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );
    let mut artisan_prof = PlayerProfile::default();
    artisan_prof.set_skill_level("MelvorBase:Smithing", 1);
    artisan_prof
        .owned_pool
        .set_bank_quantity("test:Ore", 1_000_000);
    artisan_prof
        .owned_pool
        .set_currency("MelvorBase:GoldPieces", 1_000_000);
    artisan_prof.owned_pool.mark_owned("test:Lv2Hammer");
    artisan_prof.owned_pool.mark_owned("test:PresRing");
    let artisan_lo = SkillLoadout {
        equipment: BTreeMap::from([
            ("MelvorBase:Weapon".into(), "test:Lv2Hammer".into()),
            ("MelvorBase:Ring".into(), "test:PresRing".into()),
        ]),
        ..Default::default()
    };
    let artisan_target = SkillActionTarget::Artisan {
        skill_id: "MelvorBase:Smithing".into(),
        recipe_id: "test:SmeltBar".into(),
        alternative_reward_mode_id: None,
    };
    // 50s = 12 complete crafts (48s) + 2 unfinished steps of craft #13.
    let dur_hours = 50.0 / 3600.0;
    // A full bank with a stack for the reward keeps the per-step payment
    // path active without rejecting any output.
    let mut full_bank = artisan_prof.clone();
    full_bank.owned_pool.set_bank_quantity("test:Bar", 1);
    full_bank
        .bank_placeholders
        .extend((0..98).map(|i| format!("test:Filler{i}")));
    let unbuffered = simulate_skill_trial(
        &artisan_cat,
        &full_bank,
        &artisan_lo,
        &artisan_target,
        &SkillSimConfig {
            stop_condition: StopCondition::DurationHours(dur_hours),
            progression_mode: ProgressionMode::Dynamic,
            enforce_ingredient_stock: true,
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(0xC057_B0FF),
    );
    let buffered = simulate_skill_trial(
        &artisan_cat,
        &artisan_prof,
        &artisan_lo,
        &artisan_target,
        &SkillSimConfig {
            stop_condition: StopCondition::DurationHours(dur_hours),
            progression_mode: ProgressionMode::Dynamic,
            enforce_ingredient_stock: false,
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(0xC057_B0FF),
    );
    assert_eq!(buffered.stop_reason, unbuffered.stop_reason);
    assert_eq!(buffered.actions_completed, 12);
    assert_eq!(buffered.sub_actions_performed, 50);
    assert_eq!(buffered.actions_completed, unbuffered.actions_completed);
    assert_eq!(
        buffered.sub_actions_performed,
        unbuffered.sub_actions_performed
    );
    assert_eq!(buffered.preservation_procs, unbuffered.preservation_procs);
    assert_eq!(buffered.doubling_procs, unbuffered.doubling_procs);
    assert_eq!(
        buffered.ingredients_consumed,
        unbuffered.ingredients_consumed
    );
    assert_eq!(buffered.currency_spent, unbuffered.currency_spent);
    assert_eq!(buffered.preserved_items, unbuffered.preserved_items);
    assert_eq!(
        buffered.preserved_cost_peaks,
        unbuffered.preserved_cost_peaks
    );
    assert_eq!(buffered.items_produced, unbuffered.items_produced);
    assert_eq!(buffered.xp_gained, unbuffered.xp_gained);
    assert!(
        buffered.final_skill_levels["MelvorBase:Smithing"] >= 2,
        "test must level up mid-trial to exercise PercentIngredientCost rebuild"
    );
    assert!(
        buffered.preservation_procs > 0,
        "test must trigger preservation procs"
    );

    // Compare whole trials, including the next random draw, when either
    // resource runs short or a level change alters the next payment.
    for (ore, gold) in [(3, 100), (4, 10), (17, 200), (200, 43), (200, 200)] {
        full_bank.owned_pool.set_bank_quantity("test:Ore", ore);
        full_bank
            .owned_pool
            .set_currency("MelvorBase:GoldPieces", gold);
        for seed in 0..16 {
            for stop in [
                StopCondition::UntilRequiredDepleted,
                StopCondition::DurationHours(dur_hours),
            ] {
                let run = |ignore_bank_capacity| {
                    let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
                    let outcome = simulate_skill_trial(
                        &artisan_cat,
                        &full_bank,
                        &artisan_lo,
                        &artisan_target,
                        &SkillSimConfig {
                            stop_condition: stop.clone(),
                            progression_mode: ProgressionMode::Dynamic,
                            enforce_ingredient_stock: true,
                            ignore_bank_capacity,
                            ..Default::default()
                        },
                        &mut rng,
                    );
                    (outcome, rng)
                };
                assert_eq!(
                    run(false),
                    run(true),
                    "ore {ore}, gold {gold}, seed {seed}, {stop:?}"
                );
            }
        }
    }

    // 2. evaluate_mastery_hints: false must still enforce StopCondition::MasteryTasks exactly.
    artisan_cat.mastery_guild_tasks.insert(
        "test:SmeltTask".into(),
        mi2_data::MasteryGuildTask {
            id: "test:SmeltTask".into(),
            skill_id: Some("MelvorBase:Smithing".into()),
            category: "Standard".into(),
            custom_description: Some("Smelt 3 bars".into()),
            goal: Some(json!({
                "Type": "MelvorBase:ActionGainItem",
                "Data": { "Item": "test:Bar", "MaxProgress": 3 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    let task_stop = StopCondition::MasteryTasks(BTreeMap::from([("test:SmeltTask".into(), 3)]));
    let with_hints = simulate_skill_trial(
        &artisan_cat,
        &artisan_prof,
        &SkillLoadout::default(),
        &artisan_target,
        &SkillSimConfig {
            stop_condition: task_stop.clone(),
            evaluate_mastery_hints: true,
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(0x4177),
    );
    let without_hints = simulate_skill_trial(
        &artisan_cat,
        &artisan_prof,
        &SkillLoadout::default(),
        &artisan_target,
        &SkillSimConfig {
            stop_condition: task_stop,
            evaluate_mastery_hints: false,
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(0x4177),
    );
    assert_eq!(
        with_hints.stop_reason,
        mi2_sim::skills::StopReason::ActionsReached
    );
    assert_eq!(
        without_hints.stop_reason,
        mi2_sim::skills::StopReason::ActionsReached
    );
    assert_eq!(
        without_hints.actions_completed,
        with_hints.actions_completed
    );
    assert_eq!(without_hints.elapsed_ticks, with_hints.elapsed_ticks);
    assert!(!with_hints.mastery_guild_hints.is_empty());
    assert!(with_hints.mastery_increments.contains_key("test:SmeltTask"));
    assert!(without_hints.mastery_guild_hints.is_empty());
    assert!(without_hints.mastery_increments.is_empty());

    // 3. Combat BuffReqMemo parity with passive-bonus food shared in extra_consumables + imbuement.
    let mut ccat = GameCatalog::default();
    ccat.items
        .insert("test:Rune".into(), make_item("test:Rune"));
    ccat.attacks.insert(
        "test:Hit".into(),
        Attack {
            id: "test:Hit".into(),
            display_name: "Hit".into(),
            damage_type: Some("MelvorBase:Normal".into()),
            hits: vec![serde_json::json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 15 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    ccat.attack_stances.insert(
        "MelvorBase:Stab".into(),
        mi2_data::AttackStance {
            id: "MelvorBase:Stab".into(),
            display_name: "Stab".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            accuracy_stat: "MelvorBase:StabAttackBonus".into(),
            evasion_stat: "MelvorBase:StabDefenceBonus".into(),
            bonuses: None,
            experience_gain: Vec::new(),
        },
    );
    ccat.weapon_types.insert(
        "test:WandType".into(),
        mi2_data::WeaponType {
            id: "test:WandType".into(),
            display_name: "Wand".into(),
            stances: vec!["MelvorBase:Stab".into()],
        },
    );
    ccat.equipment_slots.insert(
        "MelvorBase:Weapon".into(),
        EquipmentSlot {
            id: "MelvorBase:Weapon".into(),
            display_name: "Weapon".into(),
            fits_type: "MelvorBase:Weapon".into(),
            unlock_requirements: Vec::new(),
        },
    );
    ccat.toolbelt_slots.insert(
        "MelvorBase:CombatUtility1".into(),
        ToolbeltSlot {
            id: "MelvorBase:CombatUtility1".into(),
            display_name: "Combat Utility 1".into(),
            skill_id: None,
            fits_type: "MelvorBase:CombatUtility".into(),
            unlock_requirements: Vec::new(),
        },
    );
    ccat.items.insert(
        "test:Wand".into(),
        Item {
            id: "test:Wand".into(),
            display_name: "Test Wand".into(),
            capabilities: ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Weapon".into(),
                    occupies_slots: vec!["MelvorBase:Weapon".into()],
                    requirements: Vec::new(),
                    stats: CombatStatsBlock {
                        stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 700.0)]),
                        ..CombatStatsBlock::default()
                    },
                    bonuses: None,
                    can_equip_quantity: false,
                    attacks: vec![AttackChance {
                        attack_id: "test:Hit".into(),
                        chance: 1.0,
                    }],
                    ammo_type: None,
                    consumes_on: Vec::new(),
                }),
                weapon: Some(mi2_data::WeaponCapability {
                    weapon_type: "test:WandType".into(),
                    damage_type: "MelvorBase:Normal".into(),
                    elements: vec!["MelvorBase:Fire".into()],
                    required_ammo_type: None,
                }),
                ..Default::default()
            },
            ..make_item("test:Wand")
        },
    );
    ccat.items.insert(
        "test:BuffFood".into(),
        Item {
            id: "test:BuffFood".into(),
            display_name: "Buff Food".into(),
            capabilities: ItemCapabilities {
                food: Some(mi2_data::FoodCapability {
                    base_healing: 25,
                    bonuses: Some(ModifierBundle {
                        component: vec![comp_mod(
                            "MelvorBase:Character",
                            "FlatMaxHitpoints",
                            5.0,
                            None,
                        )],
                        ..Default::default()
                    }),
                    bonuses_component: None,
                }),
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:CombatUtility".into(),
                    requirements: Vec::new(),
                    bonuses: None,
                    can_equip_quantity: false,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:CharacterAttack".into(),
                        data: json!({ "Chance": 1.0 }),
                    }],
                }),
                ..Default::default()
            },
            ..make_item("test:BuffFood")
        },
    );
    ccat.imbuements.insert(
        "test:FireImb".into(),
        mi2_data::Imbuement {
            id: "test:FireImb".into(),
            display_name: "Fire Imbuement".into(),
            icon: String::new(),
            element: "MelvorBase:Fire".into(),
            rune_costs: vec![ItemQty {
                item_id: "test:Rune".into(),
                quantity: 2,
            }],
            unlock_requirements: Vec::new(),
            bonuses: Some(ModifierBundle {
                component: vec![comp_mod("MelvorBase:Character", "FlatMaxHit", 2.0, None)],
                ..Default::default()
            }),
        },
    );
    ccat.shop_purchases.insert(
        "test:AutoEat".into(),
        mi2_data::ShopPurchase {
            id: "test:AutoEat".into(),
            display_name: "Auto-Eat".into(),
            icon: String::new(),
            subcategory: String::new(),
            description: None,
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            costs: CostBundle::default(),
            provides: ShopProvides {
                bonuses: Some(ModifierBundle {
                    component: vec![
                        comp_mod("MelvorBase:AutoEat", "Threshold", 0.5, None),
                        comp_mod("MelvorBase:AutoEat", "Efficiency", 1.0, None),
                        comp_mod("MelvorBase:AutoEat", "Limit", 1.0, None),
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            },
        },
    );
    ccat.enemies.insert(
        "test:Dummy".into(),
        Enemy {
            id: "test:Dummy".into(),
            display_name: "Dummy".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 60)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 500.0)]),
                ..CombatStatsBlock::default()
            },
            damage_type: Some("MelvorBase:Normal".into()),
            element: None,
            stances: Vec::new(),
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "test:Hit".into(),
                chance: 1.0,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );
    let mut cprof = PlayerProfile::default();
    cprof.set_skill_level("MelvorBase:Hitpoints", 40);
    cprof.set_skill_level("MelvorBase:Attack", 40);
    cprof.set_skill_level("MelvorBase:Strength", 40);
    cprof.set_shop_purchase("test:AutoEat", 1);
    cprof.owned_pool.mark_owned("test:Wand");
    cprof
        .owned_pool
        .set_consumable_quantity("test:BuffFood", 500);
    cprof.owned_pool.set_consumable_quantity("test:Rune", 500);
    let cloadout = SkillLoadout {
        equipment: BTreeMap::from([("MelvorBase:Weapon".into(), "test:Wand".into())]),
        attack_stance: Some("MelvorBase:Stab".into()),
        toolbelt: BTreeMap::from([("MelvorBase:CombatUtility1".into(), "test:BuffFood".into())]),
        food: Some(ConsumableSlotConfig::new(
            "test:BuffFood",
            DepletionMode::Deplete,
        )),
        extra_consumables: BTreeMap::from([(
            "MelvorBase:CombatUtility1".into(),
            ConsumableSlotConfig::new("test:BuffFood", DepletionMode::Deplete),
        )]),
        magic_imbuement: Some("test:FireImb".into()),
        rune_depletion_mode: DepletionMode::Deplete,
        ..Default::default()
    };
    let cout = simulate_combat_trial_with_config(
        &ccat,
        &cprof,
        &cloadout,
        &CombatTarget::Enemy("test:Dummy".into()),
        CombatStopCondition::Kills(5),
        None,
        &CombatSimConfig::default(),
        &mut Xoshiro256PlusPlus::seed_from_u64(0xB0FF_1E70),
    );
    assert_eq!(cout.kills, 5);
    assert!(
        cout.food_consumed > 0,
        "expected food consumption across 5 kills"
    );
    let runes_used = cout.runes_consumed.get("test:Rune").copied().unwrap_or(0);
    assert!(runes_used > 0, "expected imbuement rune consumption");
    assert!(
        cout.food_required >= cout.food_consumed.saturating_add(1),
        "passive food must retain >= 1 beyond food_consumed (req={}, consumed={})",
        cout.food_required,
        cout.food_consumed
    );
    assert!(
        cout.required_items
            .get("test:BuffFood")
            .copied()
            .unwrap_or(0)
            >= cout.food_consumed.saturating_add(1)
    );
    assert!(
        cout.required_items.get("test:Rune").copied().unwrap_or(0) >= runes_used.max(2),
        "imbuement rune requirement must cover all spent runes (req={:?}, used={runes_used})",
        cout.required_items.get("test:Rune")
    );
}

#[test]
fn perf_wave3_unified_stock_source3_and_source7_index_parity() {
    use mi2_data::requirements::{Requirement, RequirementKind};

    // 1. `R1-P1a`: MaxFromStock respects consumable-only stock (bank=0, cons=50 -> 50 crafts)
    //    and zero-sentinel consumable override (bank=100, cons=0 -> 0 crafts).
    let mut cat = GameCatalog::default();
    for id in ["test:Herb", "test:Potion"] {
        cat.items.insert(id.into(), make_item(id));
    }
    cat.artisan_recipes.insert(
        "test:Mix".into(),
        ArtisanRecipe {
            id: "test:Mix".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Mix".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:Herb".into(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "test:Potion".into(),
                chance: 1.0,
                quantity: 1,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let make_req = |prof: PlayerProfile| {
        let mut req = ChainRequest::new(
            prof,
            ChainTarget::Item {
                item_id: "test:Potion".into(),
            },
        );
        req.mode = CalcMode::MaxFromStock;
        req.seed = 7;
        req.use_bank_for_submaterials = true;
        req.no_bank_consumables = false;
        req
    };
    let runner = SimRunner::new(Arc::new(cat), PlayerProfile::default());
    let mut cons_only_prof = PlayerProfile::default();
    cons_only_prof.set_skill_level("MelvorBase:Smithing", 1);
    cons_only_prof
        .owned_pool
        .set_consumable_quantity("test:Herb", 50);
    let rep_50 = runner
        .run_chain_two_stage(&make_req(cons_only_prof), &SimJobToken::new(), |_| {})
        .expect("consumable-only MaxFromStock should succeed");
    assert_eq!(rep_50.output_quantity.round() as u64, 50);

    let mut zero_sent_prof = PlayerProfile::default();
    zero_sent_prof.set_skill_level("MelvorBase:Smithing", 1);
    zero_sent_prof
        .owned_pool
        .set_bank_quantity("test:Herb", 100);
    zero_sent_prof
        .owned_pool
        .set_consumable_quantity("test:Herb", 0);
    let rep_0 = runner
        .run_chain_two_stage(&make_req(zero_sent_prof), &SimJobToken::new(), |_| {})
        .expect("zero-sentinel MaxFromStock should succeed");
    assert_eq!(rep_0.output_quantity.round() as u64, 0);

    // 2. `W3-1`: Indexed Source 7 (0%-rank Initiate + >0%-rank bonus) & Source 3 (2-piece + 0-piece set).
    let mut scat = GameCatalog::default();
    for id in ["test:Helm", "test:Cape", "test:Other"] {
        scat.items.insert(id.into(), make_item(id));
    }
    scat.equipment_slots.insert(
        "MelvorBase:Helmet".into(),
        EquipmentSlot {
            id: "MelvorBase:Helmet".into(),
            display_name: "Helmet".into(),
            fits_type: "MelvorBase:Helmet".into(),
            unlock_requirements: Vec::new(),
        },
    );
    scat.equipment_slots.insert(
        "MelvorBase:Cape".into(),
        EquipmentSlot {
            id: "MelvorBase:Cape".into(),
            display_name: "Cape".into(),
            fits_type: "MelvorBase:Cape".into(),
            unlock_requirements: Vec::new(),
        },
    );
    scat.mastery_guild_ranks.insert(
        "test:InitRank".into(),
        mi2_data::MasteryGuildRank {
            id: "test:InitRank".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            display_name: "Initiate".into(),
            point_percent_required: 0.0,
        },
    );
    scat.mastery_guild_ranks.insert(
        "test:MidRank".into(),
        mi2_data::MasteryGuildRank {
            id: "test:MidRank".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            display_name: "Mid".into(),
            point_percent_required: 50.0,
        },
    );
    scat.mastery_guild_bonuses.insert(
        "test:MidBonus".into(),
        mi2_data::MasteryGuildBonus {
            id: "test:MidBonus".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            display_name: "Mid Bonus".into(),
            requirements: vec![Requirement {
                kind: RequirementKind::MasteryGuildRank {
                    skill_id: "MelvorBase:Woodcutting".into(),
                    rank_id: "test:MidRank".into(),
                },
                is_or: false,
            }],
            custom_description: None,
            rewards: mi2_data::MasteryGuildBonusRewards {
                items: Vec::new(),
                currencies: Vec::new(),
                bonuses: Some(ModifierBundle {
                    global: vec![mi2_data::GlobalModifier {
                        stat_group: "GlobalFlatXpGained".into(),
                        value: 11.0,
                        condition: None,
                        scaling: None,
                    }],
                    ..Default::default()
                }),
            },
        },
    );
    scat.equipment_set_bonuses.insert(
        "test:ZeroSet".into(),
        mi2_data::EquipmentSetBonus {
            id: "test:ZeroSet".into(),
            display_name: "Zero Set".into(),
            items: vec!["test:Other".into()],
            applies_to: Vec::new(),
            bonuses: vec![mi2_data::EquipmentSetBonusTier {
                item_count: 0,
                modifiers: ModifierBundle {
                    global: vec![mi2_data::GlobalModifier {
                        stat_group: "GlobalFlatXpGained".into(),
                        value: 3.0,
                        condition: None,
                        scaling: None,
                    }],
                    ..Default::default()
                },
            }],
        },
    );
    scat.equipment_set_bonuses.insert(
        "test:TwoSet".into(),
        mi2_data::EquipmentSetBonus {
            id: "test:TwoSet".into(),
            display_name: "Two Set".into(),
            items: vec!["test:Helm".into(), "test:Cape".into()],
            applies_to: Vec::new(),
            bonuses: vec![mi2_data::EquipmentSetBonusTier {
                item_count: 2,
                modifiers: ModifierBundle {
                    global: vec![mi2_data::GlobalModifier {
                        stat_group: "GlobalFlatXpGained".into(),
                        value: 5.0,
                        condition: None,
                        scaling: None,
                    }],
                    ..Default::default()
                },
            }],
        },
    );
    scat.acquisition_index = AcquisitionIndex::build(&scat);
    assert!(
        scat.acquisition_index
            .lookup()
            .mastery_bonuses_always_check
            .is_empty(),
        "0%-rank Initiate must NOT force non-0%-rank mastery bonuses into always_check"
    );
    let mut sprof = PlayerProfile::default();
    sprof.owned_pool.mark_owned("test:Helm");
    sprof.owned_pool.mark_owned("test:Cape");
    let empty_st = mi2_sim::stats::aggregate_stats(
        &scat,
        &sprof,
        &SkillLoadout::default(),
        &mi2_sim::stats::ModifierContext::default(),
    );
    assert_eq!(empty_st.global("GlobalFlatXpGained").final_value, 3.0);
    sprof
        .mastery_guild_ranks
        .entry("MelvorBase:Woodcutting".into())
        .or_default()
        .insert("test:MidRank".into());
    let two_lo = SkillLoadout {
        equipment: BTreeMap::from([
            ("MelvorBase:Helmet".into(), "test:Helm".into()),
            ("MelvorBase:Cape".into(), "test:Cape".into()),
        ]),
        ..Default::default()
    };
    let full_st = mi2_sim::stats::aggregate_stats(
        &scat,
        &sprof,
        &two_lo,
        &mi2_sim::stats::ModifierContext::default(),
    );
    assert_eq!(full_st.global("GlobalFlatXpGained").final_value, 19.0);
}

#[test]
fn perf_wave4_combat_seed_override_flush() {
    use mi2_data::{
        ComponentModifier, CurrencyQty, FoodCapability, GameCatalog, Item, ItemCapabilities,
        ModifierBundle, Prayer, PrayerSlot, StatKey,
    };
    use mi2_sim::combat::CombatSimConfig;
    use mi2_sim::combat::tick::CombatSessionState;

    let mut cat = GameCatalog::default();
    cat.prayer_slots.insert(
        "MelvorBase:CombatPrayer1".into(),
        PrayerSlot {
            id: "MelvorBase:CombatPrayer1".into(),
            fits_type: "MelvorBase:CombatPrayer".into(),
            unlock_requirements: Vec::new(),
        },
    );
    cat.prayers.insert(
        "test:Pray".into(),
        Prayer {
            id: "test:Pray".into(),
            display_name: "Pray".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:CombatPrayer".into(),
            bonuses: None,
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 10,
            },
            consumes_on: None,
            unlock_requirements: Vec::new(),
        },
    );
    cat.items.insert(
        "test:CheapFood".into(),
        Item {
            id: "test:CheapFood".into(),
            display_name: "Cheap Food".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 0,
            },
            capabilities: ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 50,
                    bonuses: Some(ModifierBundle {
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:Prayer".into(),
                                name: "PercentPrayerCost".into(),
                            },
                            value: -0.5,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        ..Default::default()
                    }),
                    bonuses_component: None,
                }),
                ..Default::default()
            },
            bank_tags: Vec::new(),
            ignore_completion: false,
        },
    );
    cat.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&cat);

    let mut prof = PlayerProfile::default();
    prof.set_skill_level("MelvorBase:Prayer", 1);
    prof.owned_pool.set_currency("MelvorBase:PrayerPoints", 5);
    // Pool stock of `test:CheapFood` is 0; `quantity_override: Some(10)` MUST be flushed
    // into `working_profile.owned_pool` before `ActiveConsumableMask::initial_from_stocks`.
    prof.owned_pool.set_consumable_quantity("test:CheapFood", 0);

    let lo = SkillLoadout {
        food: Some(ConsumableSlotConfig {
            item_id: "test:CheapFood".into(),
            enabled: true,
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(10),
        }),
        prayers: std::collections::BTreeMap::from([(
            "MelvorBase:CombatPrayer1".into(),
            "test:Pray".into(),
        )]),
        ..Default::default()
    };

    let cfg = CombatSimConfig::default();
    let session = CombatSessionState::new(&cat, &prof, &lo, 500, &cfg);
    assert!(
        session
            .mask
            .active_prayer_slots
            .contains("MelvorBase:CombatPrayer1"),
        "seed_override must flush before initial_from_stocks so food prayer discount keeps prayer active"
    );
}

#[test]
fn c4_dungeon_strips_fighting_slayer_task_across_snapshot_cache_and_combat_lab() {
    use mi2_data::{
        CombatArea, CombatStatsBlock, ComponentModifier, CurrencyQty, Dungeon, DungeonWave,
        DungeonWaveEnemy, Enemy, EnemyStanceWeight, EquipmentCapability, EquipmentSlot,
        GameCatalog, Item, ItemCapabilities, ModifierBundle, StatKey,
    };
    use mi2_sim::combat::tick::{ActiveConsumableMask, build_fight_snapshot};
    use mi2_sim::combat::{CombatSimConfig, CombatTarget};
    use mi2_sim::runner::{CombatLabRequest, SimJobToken, SimRunner};
    use serde_json::json;
    use std::sync::Arc;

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
        "test:SlayerHelm".into(),
        Item {
            id: "test:SlayerHelm".into(),
            display_name: "Slayer Helm".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 0,
            },
            capabilities: ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Helmet".into(),
                    occupies_slots: Vec::new(),
                    requirements: Vec::new(),
                    stats: CombatStatsBlock::default(),
                    bonuses: Some(ModifierBundle {
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:Character".into(),
                                name: "FlatMaxHit".into(),
                            },
                            value: 500.0,
                            local_context: None,
                            from_context: None,
                            condition: Some(mi2_data::TypedData {
                                kind: "MelvorBase:FightingSlayerTask".into(),
                                data: json!({}),
                            }),
                            scaling: None,
                        }],
                        ..Default::default()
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
    let enemy = Enemy {
        id: "e:Dummy".into(),
        display_name: "Dummy".into(),
        icon: String::new(),
        levels: [("MelvorBase:Hitpoints".into(), 200)].into(),
        stats: CombatStatsBlock::default(),
        damage_type: None,
        element: None,
        stances: vec![EnemyStanceWeight {
            stance_id: "MelvorBase:Stab".into(),
            weight: 1.0,
        }],
        drops: Default::default(),
        attacks: Vec::new(),
        passives: Vec::new(),
        requirements: Vec::new(),
        display_requirements: Vec::new(),
        ignore_completion: false,
    };
    cat.enemies.insert("e:Dummy".into(), enemy.clone());
    cat.combat_areas.insert(
        "a:Field".into(),
        CombatArea {
            id: "a:Field".into(),
            display_name: "Field".into(),
            icon: String::new(),
            category: "MelvorBase:StandardAreas".into(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["e:Dummy".into()],
            passives: Vec::new(),
            effect: None,
            rewards: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.dungeons.insert(
        "d:Vault".into(),
        Dungeon {
            id: "d:Vault".into(),
            display_name: "Vault".into(),
            icon: String::new(),
            category: "MelvorBase:StandardDungeons".into(),
            difficulty: None,
            darkness: 0,
            waves: vec![DungeonWave {
                enemies: vec![DungeonWaveEnemy {
                    enemy_id: "e:Dummy".into(),
                    weight: 1.0,
                }],
                count: 1,
            }],
            rewards: Default::default(),
            passives: Vec::new(),
            effect: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&cat);

    let mut prof = PlayerProfile::default();
    for sid in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
    ] {
        prof.set_skill_level(sid, 40);
    }
    prof.owned_pool.mark_owned("test:SlayerHelm");
    let lo = SkillLoadout {
        equipment: [("MelvorBase:Helmet".into(), "test:SlayerHelm".into())].into(),
        ..Default::default()
    };
    prof.skill_loadouts
        .insert("MelvorBase:Combat".into(), lo.clone());

    let cfg_slayer = CombatSimConfig {
        fighting_slayer_task: true,
        slayer_master_id: Some("MelvorBase:Easy".into()),
        ..Default::default()
    };
    let mask = ActiveConsumableMask::initial(&cat, &prof, &lo, &cfg_slayer);
    let snap_enemy = build_fight_snapshot(
        &cat,
        &prof,
        &lo,
        &mask,
        &enemy,
        "MelvorBase:Stab",
        Some("a:Field"),
        false,
        &cfg_slayer,
    );
    let snap_dungeon = build_fight_snapshot(
        &cat,
        &prof,
        &lo,
        &mask,
        &enemy,
        "MelvorBase:Stab",
        Some("d:Vault"),
        true,
        &cfg_slayer,
    );
    // Per DLL `ActiveSlayerMaster.EnemyKilledHandler`, dungeon enemies DO progress active Slayer
    // tasks and receive `FightingSlayerTaskCondition` modifiers across snapshot, bracket cache,
    // and Combat Lab.
    assert!(snap_enemy.fighting_slayer_task);
    assert!(snap_dungeon.fighting_slayer_task);
    assert_eq!(
        snap_enemy.base_player_live.max_hit, snap_dungeon.base_player_live.max_hit,
        "Dungeon snapshot must retain FightingSlayerTask bonus matching DLL"
    );

    // MicroBracketCache key distinguishes fighting_slayer_task true vs false in dungeons.
    let cfg_plain = CombatSimConfig::default();
    let mask_plain = ActiveConsumableMask::initial(&cat, &prof, &lo, &cfg_plain);
    let k_true = mi2_sim::combat::cache::build_bracket_key(
        &prof,
        &lo,
        &mask,
        "e:Dummy",
        Some("d:Vault"),
        true,
        &cfg_slayer,
    );
    let k_false = mi2_sim::combat::cache::build_bracket_key(
        &prof,
        &lo,
        &mask_plain,
        "e:Dummy",
        Some("d:Vault"),
        true,
        &cfg_plain,
    );
    assert!(k_true.fighting_slayer_task);
    assert_eq!(k_true.slayer_master_id.as_deref(), Some("MelvorBase:Easy"));
    assert_ne!(k_true, k_false);

    // SimRunner::run_combat_lab on Dungeon with fighting_slayer_task = true vs false.
    let runner = SimRunner::new(Arc::new(cat), prof.clone());
    let token = SimJobToken::new();
    let rep_slayer = runner
        .run_combat_lab(
            &CombatLabRequest {
                profile: prof.clone(),
                target: CombatTarget::Dungeon("d:Vault".into()),
                loadout_override: Some(lo.clone()),
                duration_hours: 0.25,
                trials: 8,
                fighting_slayer_task: true,
                slayer_master_id: Some("MelvorBase:Easy".into()),
                seed: 11,
                ..Default::default()
            },
            &token,
        )
        .expect("dungeon lab with slayer flag");
    let rep_plain = runner
        .run_combat_lab(
            &CombatLabRequest {
                profile: prof,
                target: CombatTarget::Dungeon("d:Vault".into()),
                loadout_override: Some(lo),
                duration_hours: 0.25,
                trials: 8,
                fighting_slayer_task: false,
                seed: 11,
                ..Default::default()
            },
            &token,
        )
        .expect("dungeon lab plain");
    assert_eq!(
        rep_slayer.dungeon_clears_per_hr.to_bits(),
        rep_plain.dungeon_clears_per_hr.to_bits(),
        "Dungeon CombatLab blanket fighting_slayer_task flag stays disabled without a matching active assignment"
    );
}

#[test]
fn c4_astrology_non_finite_target_and_starting_knowledge_halt_cleanly() {
    use mi2_data::profile::AstrologyConstellationState;
    use mi2_data::{AstrologyConstellation, GameCatalog};
    use mi2_sim::skills::{
        SkillActionTarget, SkillSimConfig, StopCondition, StopReason, simulate_skill_trial,
    };
    use rand_core::SeedableRng;
    use rand_xoshiro::Xoshiro256PlusPlus;

    let mut cat = GameCatalog::default();
    cat.astrology_constellations.insert(
        "test:Star".into(),
        AstrologyConstellation {
            id: "test:Star".into(),
            display_name: "Star".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            base_knowledge: 5.0,
            minor_node_unlock_knowledge: Vec::new(),
            minor_nodes: Vec::new(),
            minor_nodes_per_major_node: 0,
            major_nodes: Vec::new(),
            star_nodes: Vec::new(),
            events: Vec::new(),
            entities: Vec::new(),
            per_minor_node_bonuses: None,
            requirements: Vec::new(),
            secondary_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&cat);
    let target = SkillActionTarget::Astrology {
        constellation_id: "test:Star".into(),
    };
    let mut prof = PlayerProfile::default();
    prof.set_skill_level("MelvorBase:Astrology", 1);

    for bad_target in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let cfg = SkillSimConfig {
            stop_condition: StopCondition::AstrologyKnowledge(bad_target),
            max_duration_hours: 100.0,
            ..Default::default()
        };
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(1);
        let out = simulate_skill_trial(
            &cat,
            &prof,
            &SkillLoadout::default(),
            &target,
            &cfg,
            &mut rng,
        );
        assert_eq!(out.stop_reason, StopReason::InvalidTarget);
        assert_eq!(out.actions_completed, 0);
    }

    // Non-finite starting knowledge must sanitize to 0.0 and still hit finite target cleanly.
    for bad_start in [f64::NAN, f64::INFINITY, -5.0] {
        let mut p = prof.clone();
        p.astrology_constellations.insert(
            "test:Star".into(),
            AstrologyConstellationState {
                knowledge: bad_start,
                ..Default::default()
            },
        );
        let cfg = SkillSimConfig {
            stop_condition: StopCondition::AstrologyKnowledge(25.0),
            max_duration_hours: 100.0,
            ..Default::default()
        };
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(1);
        let out = simulate_skill_trial(&cat, &p, &SkillLoadout::default(), &target, &cfg, &mut rng);
        assert_eq!(out.stop_reason, StopReason::ActionsReached);
        assert_eq!(
            out.actions_completed, 5,
            "sanitized starting knowledge ({bad_start}) should take 5 actions of +5 knowledge"
        );
    }
}
