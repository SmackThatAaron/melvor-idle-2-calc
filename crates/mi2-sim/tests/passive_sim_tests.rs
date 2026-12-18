use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use mi2_data::profile::{
    AfkSchedule, FarmingPlotAssignment, PlayerProfile, RanchingAnimalSlot,
    RanchingEnclosureAssignment, SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ComponentModifier, CompostCapability, CostBundle, CurrencyQty, FarmingCategory, FarmingPlot,
    FarmingRecipe, GameCatalog, GlobalModifier, GrainMill, GrainMillRecipe, Item, ItemCapabilities,
    ItemQty, ModifierBundle, PackSatisfactionBonus, RanchingAnimal, RanchingAnimalVariant,
    RanchingEnclosure, RanchingEnclosureUpgrade, RanchingLand, RanchingTreat, RanchingVariantRef,
    StatKey, load_catalog,
};
use mi2_pck::ExtractedBundle;
use mi2_pck::extract_game_bundle;
use mi2_pck::steam::detect_melvor_install;
use mi2_sim::passive::{
    PassiveDemand, PassiveSlotRef, partition_passive_slots, simulate_passive_trial,
};
use mi2_sim::stats::{ModifierContext, ModifierSourceKind, aggregate_stats};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;
use tempfile::TempDir;

fn make_item(id: &str, name: &str, sell_gp: i64) -> Item {
    Item {
        id: id.to_string(),
        display_name: name.to_string(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".to_string(),
            quantity: sell_gp,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: Vec::new(),
        ignore_completion: false,
    }
}

fn farming_plot_mod(stats_type: &str, name: &str, value: f64) -> ComponentModifier {
    ComponentModifier {
        stat: StatKey {
            stats_type: stats_type.to_string(),
            name: name.to_string(),
        },
        value,
        local_context: Some(json!({
            "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" },
            "Plot": "Placeholder:Placeholder"
        })),
        from_context: None,
        condition: None,
        scaling: None,
    }
}

fn make_compost_item(id: &str, name: &str, mods: Vec<ComponentModifier>) -> Item {
    let mut item = make_item(id, name, 10);
    item.capabilities.compost = Some(CompostCapability {
        compost_modifier_template: mods,
    });
    item
}

fn make_allotment_category() -> FarmingCategory {
    FarmingCategory {
        id: "MelvorBase:Allotments".to_string(),
        display_name: "Allotments".to_string(),
        icon: String::new(),
        disease_value_adjuster: 3.0,
        pest_value_adjuster: 3.0,
        can_water: true,
        can_compost: true,
        attracts_disease: true,
        attracts_pests: true,
        watering_modifier_template: vec![farming_plot_mod(
            "MelvorBase:FarmingAction",
            "FlatDiseaseProtection",
            15.0,
        )],
        requirements: Vec::new(),
        display_requirements: Vec::new(),
    }
}

fn make_plot(id: &str, category: &str) -> FarmingPlot {
    FarmingPlot {
        id: id.to_string(),
        display_name: id.to_string(),
        category: category.to_string(),
        costs: CostBundle::default(),
        requirements: Vec::new(),
        display_requirements: Vec::new(),
    }
}

fn shop_req(purchase_id: &str) -> Requirement {
    Requirement {
        is_or: false,
        kind: RequirementKind::ShopPurchase {
            purchase_id: purchase_id.to_string(),
            amount: 1,
        },
    }
}

fn base_farming_catalog() -> GameCatalog {
    let mut catalog = GameCatalog::default();
    for (id, name) in [
        ("MelvorBase:Potato", "Potato"),
        ("MelvorBase:PotatoSeed", "Potato Seed"),
        ("MelvorBase:Onion", "Onion"),
        ("MelvorBase:OnionSeed", "Onion Seed"),
        ("MelvorBase:Cabbage", "Cabbage"),
        ("MelvorBase:CabbageSeed", "Cabbage Seed"),
        ("MelvorBase:Orange", "Orange"),
        ("MelvorBase:OrangeTreeSeed", "Orange Tree Seed"),
        ("MelvorBase:Wheat", "Wheat"),
        ("MelvorBase:Flour", "Flour"),
        ("MelvorBase:Wine", "Wine"),
        ("MelvorBase:MarigoldSeed", "Marigold Seed"),
    ] {
        catalog.items.insert(id.to_string(), make_item(id, name, 5));
    }

    // Compost providing both disease/pest protection and +40% product quantity
    catalog.items.insert(
        "MelvorBase:ProtectiveCompost".to_string(),
        make_compost_item(
            "MelvorBase:ProtectiveCompost",
            "Protective Compost",
            vec![
                farming_plot_mod("MelvorBase:FarmingAction", "FlatDiseaseProtection", 20.0),
                farming_plot_mod("MelvorBase:FarmingAction", "FlatPestProtection", 35.0),
                farming_plot_mod("MelvorBase:FarmingAction", "PercentProductQuantity", 0.40),
            ],
        ),
    );

    catalog.farming_categories.insert(
        "MelvorBase:Allotments".to_string(),
        make_allotment_category(),
    );
    catalog.farming_categories.insert(
        "MelvorBase:Orchard".to_string(),
        FarmingCategory {
            id: "MelvorBase:Orchard".to_string(),
            display_name: "Orchard".to_string(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: true,
            can_compost: true,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: vec![farming_plot_mod(
                "MelvorBase:FarmingAction",
                "FlatDiseaseProtection",
                15.0,
            )],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    for i in 1..=6 {
        let pid = format!("MelvorBase:Allotment{i}");
        catalog
            .farming_plots
            .insert(pid.clone(), make_plot(&pid, "MelvorBase:Allotments"));
    }
    catalog.farming_plots.insert(
        "MelvorBase:Orchard1".to_string(),
        make_plot("MelvorBase:Orchard1", "MelvorBase:Orchard"),
    );

    // 2h Potato recipe (disease = 3 + (-3) = 0, pest = 3 + (-3) = 0 -> clean 50/harvest)
    catalog.farming_recipes.insert(
        "MelvorBase:Potato".to_string(),
        FarmingRecipe {
            id: "MelvorBase:Potato".to_string(),
            display_name: "Potato".to_string(),
            icon: String::new(),
            category: "MelvorBase:Allotments".to_string(),
            base_experience: 40.0,
            base_interval: 7_200_000.0, // 2h
            product: ItemQty {
                item_id: "MelvorBase:Potato".to_string(),
                quantity: 50,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:PotatoSeed".to_string(),
                    quantity: 3,
                }],
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".to_string(),
                    quantity: 10,
                }],
            },
            disease_value_adjuster: -3.0,
            pest_value_adjuster: -3.0,
            automation_costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Wine".to_string(),
                    quantity: 2,
                }],
                currencies: Vec::new(),
            },
            automation_requirements: vec![shop_req("MelvorBase:FarmhandI")],
            free_auto_watering_requirements: vec![shop_req("MelvorBase:SprinklersI")],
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

    // 2h Onion recipe
    catalog.farming_recipes.insert(
        "MelvorBase:Onion".to_string(),
        FarmingRecipe {
            id: "MelvorBase:Onion".to_string(),
            display_name: "Onion".to_string(),
            icon: String::new(),
            category: "MelvorBase:Allotments".to_string(),
            base_experience: 50.0,
            base_interval: 7_200_000.0, // 2h
            product: ItemQty {
                item_id: "MelvorBase:Onion".to_string(),
                quantity: 50,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:OnionSeed".to_string(),
                    quantity: 3,
                }],
                currencies: Vec::new(),
            },
            disease_value_adjuster: -3.0,
            pest_value_adjuster: -3.0,
            automation_costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Wine".to_string(),
                    quantity: 2,
                }],
                currencies: Vec::new(),
            },
            automation_requirements: vec![shop_req("MelvorBase:FarmhandI")],
            free_auto_watering_requirements: vec![shop_req("MelvorBase:SprinklersI")],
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

    // High disease/pest Cabbage: disease = 3+32=35, pest = 3+32=35 -> 70% penalty without protection!
    catalog.farming_recipes.insert(
        "MelvorBase:Cabbage".to_string(),
        FarmingRecipe {
            id: "MelvorBase:Cabbage".to_string(),
            display_name: "Cabbage".to_string(),
            icon: String::new(),
            category: "MelvorBase:Allotments".to_string(),
            base_experience: 100.0,
            base_interval: 14_400_000.0, // 4h
            product: ItemQty {
                item_id: "MelvorBase:Cabbage".to_string(),
                quantity: 50,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:CabbageSeed".to_string(),
                    quantity: 3,
                }],
                currencies: Vec::new(),
            },
            disease_value_adjuster: 32.0,
            pest_value_adjuster: 32.0,
            automation_costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Wine".to_string(),
                    quantity: 5,
                }],
                currencies: Vec::new(),
            },
            automation_requirements: vec![shop_req("MelvorBase:FarmhandI")],
            free_auto_watering_requirements: vec![shop_req("MelvorBase:SprinklersI")],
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

    // Regrowing Orchard tree: 10h initial growth, 2 regrows of 2h each -> 3 harvests in 14h for 1 seed + 1 compost!
    catalog.farming_recipes.insert(
        "MelvorBase:OrangeTree".to_string(),
        FarmingRecipe {
            id: "MelvorBase:OrangeTree".to_string(),
            display_name: "Orange Tree".to_string(),
            icon: String::new(),
            category: "MelvorBase:Orchard".to_string(),
            base_experience: 120.0,
            base_interval: 36_000_000.0, // 10h
            product: ItemQty {
                item_id: "MelvorBase:Orange".to_string(),
                quantity: 100,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:OrangeTreeSeed".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Wine".to_string(),
                    quantity: 4,
                }],
                currencies: Vec::new(),
            },
            automation_requirements: vec![shop_req("MelvorBase:FarmhandI")],
            free_auto_watering_requirements: vec![shop_req("MelvorBase:SprinklersI")],
            regrows: 2,
            regrow_interval: 7_200_000.0, // 2h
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

    // Grain Mill + Flour recipe (5 min = 300_000 ms, 10 Wheat -> 50 Flour, 2 XP)
    catalog.grain_mills.insert(
        "MelvorBase:GrainMill".to_string(),
        GrainMill {
            id: "MelvorBase:GrainMill".to_string(),
            display_name: "Grain Mill".to_string(),
            icon: String::new(),
            storage_items: vec!["MelvorBase:Wheat".to_string()],
            requirements: vec![shop_req("MelvorBase:GrainMill")],
        },
    );
    catalog.grain_mill_recipes.insert(
        "MelvorBase:Flour".to_string(),
        GrainMillRecipe {
            id: "MelvorBase:Flour".to_string(),
            display_name: "Flour".to_string(),
            icon: String::new(),
            category: Some("MelvorBase:TheMill".to_string()),
            base_experience: 2.0,
            product: ItemQty {
                item_id: "MelvorBase:Flour".to_string(),
                quantity: 50,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Wheat".to_string(),
                    quantity: 10,
                }],
                currencies: Vec::new(),
            },
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    catalog
}

#[test]
fn test_farming_growth_regrow_compost_and_grain_mill() {
    let catalog = base_farming_catalog();

    // 1. Disease/Pest yield loss WITHOUT water/compost vs WITH watering + ProtectiveCompost
    let mut profile = PlayerProfile::default();
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:Allotment1".to_string());
    profile.farming.default_water_plots = false;

    let demand_unprotected = PassiveDemand::farming("MelvorBase:Cabbage", 15)
        .with_water(false)
        .with_compost(None);
    let plan_unprot = partition_passive_slots(
        &catalog,
        &profile,
        &[demand_unprotected],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(101);
    let out_unprot = simulate_passive_trial(&catalog, &profile, &plan_unprot, &mut rng);
    // Cabbage: disease=35, pest=35 -> qty_adj = 1 - 0.70 = 0.30 -> 50 * 0.30 = 15 in 4h
    assert_eq!(
        out_unprot.products.get("MelvorBase:Cabbage").copied(),
        Some(15)
    );
    assert!((out_unprot.passive_wall_hours - 4.0).abs() < 1e-6);
    assert_eq!(
        out_unprot
            .ingredients_consumed
            .get("MelvorBase:CabbageSeed")
            .copied(),
        Some(3)
    );
    assert!(out_unprot.compost_consumed.is_empty());

    // Now add watering (+15 FlatDiseaseProtection) + ProtectiveCompost (+20 disease, +35 pest, +40% qty):
    // disease_prot = 35 >= 35, pest_prot = 35 >= 35 -> qty_adj = 1.0 -> floor(50 * 1.40 * 1.0) = 70 per harvest!
    let demand_protected = PassiveDemand::farming("MelvorBase:Cabbage", 70)
        .with_water(true)
        .with_compost(Some("MelvorBase:ProtectiveCompost".to_string()));
    let plan_prot = partition_passive_slots(
        &catalog,
        &profile,
        &[demand_protected],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(102);
    let out_prot = simulate_passive_trial(&catalog, &profile, &plan_prot, &mut rng);
    assert_eq!(
        out_prot.products.get("MelvorBase:Cabbage").copied(),
        Some(70)
    );
    assert!((out_prot.passive_wall_hours - 4.0).abs() < 1e-6);
    assert_eq!(
        out_prot
            .compost_consumed
            .get("MelvorBase:ProtectiveCompost")
            .copied(),
        Some(1)
    );
    assert!(
        (out_prot
            .xp_by_skill
            .get("MelvorBase:Farming")
            .copied()
            .unwrap_or(0.0)
            - 100.0)
            .abs()
            < 1e-6
    );

    // 2. Regrow lifecycle + Automation costs (with vs without FreeAutoWateringRequirements)
    // OrangeTree: 10h growth + 2 regrows * 2h = 14h for 3 harvests (300 oranges), ONLY 1 seed & 1 compost!
    let mut orchard_profile = PlayerProfile::default();
    orchard_profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:Orchard1".to_string());
    orchard_profile.set_shop_purchase("MelvorBase:FarmhandI", 1);
    orchard_profile.farming.plot_assignments.insert(
        "MelvorBase:Orchard1".to_string(),
        FarmingPlotAssignment {
            recipe_id: None,
            providing_bonuses: false,
            compost_item_id: Some("MelvorBase:ProtectiveCompost".to_string()),
            auto_plant: true,
            auto_harvest: true,
            auto_compost: true,
            auto_water: true,
            ..FarmingPlotAssignment::default()
        },
    );

    // Without SprinklersI: auto_water pays 4 Wine on plant, auto_harvest pays 4 Wine * 3 harvests = 12 Wine -> 16 Wine total for 300 oranges (14h).
    // Note: ProtectiveCompost gives +40% product quantity -> 140 oranges/harvest -> 3 harvests = 420 oranges.
    let demand_orchard = PassiveDemand::farming("MelvorBase:OrangeTree", 420)
        .with_water(true)
        .with_compost(Some("MelvorBase:ProtectiveCompost".to_string()));
    let plan_orchard = partition_passive_slots(
        &catalog,
        &orchard_profile,
        std::slice::from_ref(&demand_orchard),
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(103);
    let out_orchard = simulate_passive_trial(&catalog, &orchard_profile, &plan_orchard, &mut rng);
    assert_eq!(
        out_orchard.products.get("MelvorBase:Orange").copied(),
        Some(420)
    );
    assert!((out_orchard.passive_wall_hours - 14.0).abs() < 1e-6);
    assert_eq!(
        out_orchard
            .ingredients_consumed
            .get("MelvorBase:OrangeTreeSeed")
            .copied(),
        Some(1),
        "regrow harvests must NOT consume extra seeds"
    );
    assert_eq!(
        out_orchard
            .compost_consumed
            .get("MelvorBase:ProtectiveCompost")
            .copied(),
        Some(1),
        "regrow harvests must NOT consume extra compost"
    );
    // 1 lifecycle (initial plant + 3 harvests, ends right at 3rd harvest so no replant yet):
    // auto_water (1 * 4) + auto_harvest (3 * 4) = 16 Wine!
    assert_eq!(
        out_orchard
            .automation_items_consumed
            .get("MelvorBase:Wine")
            .copied(),
        Some(16)
    );
    assert_eq!(out_orchard.active_overhead_hours, 0.0);

    // Now unlock SprinklersI (FreeAutoWateringRequirements): auto_water becomes FREE -> 12 Wine!
    orchard_profile.set_shop_purchase("MelvorBase:SprinklersI", 1);
    let plan_free_water = partition_passive_slots(
        &catalog,
        &orchard_profile,
        &[demand_orchard],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(104);
    let out_free_water =
        simulate_passive_trial(&catalog, &orchard_profile, &plan_free_water, &mut rng);
    assert_eq!(
        out_free_water
            .automation_items_consumed
            .get("MelvorBase:Wine")
            .copied(),
        Some(12)
    );

    // 3. Direct GP ingredient cost on Potato planting
    let mut gp_profile = PlayerProfile::default();
    gp_profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:Allotment1".to_string());
    let plan_gp = partition_passive_slots(
        &catalog,
        &gp_profile,
        &[PassiveDemand::farming("MelvorBase:Potato", 100)],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(105);
    let out_gp = simulate_passive_trial(&catalog, &gp_profile, &plan_gp, &mut rng);
    assert_eq!(out_gp.products.get("MelvorBase:Potato").copied(), Some(100));
    assert_eq!(out_gp.direct_gp_cost, 20); // 2 plantings * 10 GP
    assert_eq!(
        out_gp
            .ingredients_consumed
            .get("MelvorBase:PotatoSeed")
            .copied(),
        Some(6)
    );

    // 4. Grain Mill conversion (5 min per craft: 10 Wheat -> 50 Flour, 2 Farming XP)
    // Without GrainMill shop purchase -> 0 slots allocated & warning emitted
    let mill_demand = PassiveDemand::grain_mill("MelvorBase:Flour", 600); // 12 crafts = 1.0 hour
    let locked_mill_plan = partition_passive_slots(
        &catalog,
        &gp_profile,
        std::slice::from_ref(&mill_demand),
        &AfkSchedule::Continuous,
        false,
    );
    assert!(
        locked_mill_plan.allocations[0].assigned_slots.is_empty(),
        "locked Grain Mill must allocate 0 slots"
    );

    // Unlock GrainMill -> 12 crafts * 5 min = 1.0h, 120 Wheat consumed, 600 Flour produced, 24 Farming XP!
    gp_profile.set_shop_purchase("MelvorBase:GrainMill", 1);
    let mill_plan = partition_passive_slots(
        &catalog,
        &gp_profile,
        &[mill_demand],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(106);
    let mill_out = simulate_passive_trial(&catalog, &gp_profile, &mill_plan, &mut rng);
    assert_eq!(
        mill_out.products.get("MelvorBase:Flour").copied(),
        Some(600)
    );
    assert_eq!(
        mill_out
            .ingredients_consumed
            .get("MelvorBase:Wheat")
            .copied(),
        Some(120)
    );
    assert!((mill_out.passive_wall_hours - 1.0).abs() < 1e-6);
    assert!(
        (mill_out
            .xp_by_skill
            .get("MelvorBase:Farming")
            .copied()
            .unwrap_or(0.0)
            - 24.0)
            .abs()
            < 1e-6
    );

    // 4b. Grain Mill hopper refill under a 24h AFK schedule:
    //     40 Wheat/craft (FineGrain-style) hits 6000 max stack after 150 crafts (12.5h),
    //     then waits until the 24.0h check-in to refill before finishing crafts 151..162!
    let mut hopper_cat = catalog.clone();
    hopper_cat.grain_mill_recipes.insert(
        "MelvorBase:HeavyGrain".to_string(),
        GrainMillRecipe {
            id: "MelvorBase:HeavyGrain".to_string(),
            display_name: "Heavy Grain".to_string(),
            icon: String::new(),
            category: Some("MelvorBase:TheMill".to_string()),
            base_experience: 10.0,
            product: ItemQty {
                item_id: "MelvorBase:Flour".to_string(),
                quantity: 10,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Wheat".to_string(),
                    quantity: 40,
                }],
                currencies: Vec::new(),
            },
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let hopper_plan = partition_passive_slots(
        &hopper_cat,
        &gp_profile,
        &[PassiveDemand::grain_mill("MelvorBase:HeavyGrain", 1620)], // 162 crafts (150 + 12)
        &AfkSchedule::SingleWindow {
            hours: 24.0,
            offline_cap_hours: None,
        },
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(107);
    let hopper_out = simulate_passive_trial(&hopper_cat, &gp_profile, &hopper_plan, &mut rng);
    assert_eq!(
        hopper_out.products.get("MelvorBase:Flour").copied(),
        Some(1620)
    );
    // 150 crafts = 12.5h -> waits until 24.0h check-in refill -> 12 more crafts = 1.0h -> 25.0h!
    assert!(
        (hopper_out.passive_wall_hours - 25.0).abs() < 1e-6,
        "expected Grain Mill hopper refill pause until 24h check-in + 1h = 25.0h, got {}",
        hopper_out.passive_wall_hours
    );

    // 4c. Zero-duration edge case consumes zero seeds/GP
    let zero_plan = partition_passive_slots(
        &catalog,
        &gp_profile,
        &[PassiveDemand::farming("MelvorBase:Potato", 0).with_duration_hours(0.0)],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(108);
    let zero_out = simulate_passive_trial(&catalog, &gp_profile, &zero_plan, &mut rng);
    assert_eq!(zero_out.passive_wall_hours, 0.0);
    assert_eq!(zero_out.direct_gp_cost, 0);
    assert!(zero_out.ingredients_consumed.is_empty());

    // 5. Tier-1 Distillery defense-in-depth: even if injected into a synthetic catalog, never executes!
    let mut dist_cat = catalog.clone();
    dist_cat.farming_recipes.insert(
        "MelvorBase:FakeDistilleryRecipe".to_string(),
        FarmingRecipe {
            id: "MelvorBase:FakeDistilleryRecipe".to_string(),
            display_name: "Distillery Brew".to_string(),
            icon: String::new(),
            category: "MelvorBase:Distillery".to_string(),
            base_experience: 10.0,
            base_interval: 3_600_000.0,
            product: ItemQty {
                item_id: "MelvorBase:Wine".to_string(),
                quantity: 10,
            },
            ingredients: CostBundle::default(),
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
    let dist_plan = partition_passive_slots(
        &dist_cat,
        &gp_profile,
        &[PassiveDemand::farming(
            "MelvorBase:FakeDistilleryRecipe",
            10,
        )],
        &AfkSchedule::Continuous,
        false,
    );
    assert!(dist_plan.allocations[0].assigned_slots.is_empty());
    assert!(!dist_plan.warnings.is_empty());
}

fn base_ranching_catalog() -> GameCatalog {
    let mut catalog = GameCatalog::default();
    for (id, name) in [
        ("MelvorBase:Egg", "Egg"),
        ("MelvorBase:Feathers", "Feathers"),
        ("MelvorBase:Wool", "Wool"),
        ("MelvorBase:Milk", "Milk"),
        ("MelvorBase:Grain", "Grain"),
        ("MelvorBase:Corn", "Corn"),
        ("MelvorBase:NormalLog", "Normal Log"),
    ] {
        catalog.items.insert(id.to_string(), make_item(id, name, 5));
    }

    for i in 1..=4 {
        let lid = format!("MelvorBase:Land{i}");
        catalog.ranching_lands.insert(
            lid.clone(),
            RanchingLand {
                id: lid.clone(),
                display_name: lid,
                icon: String::new(),
                costs: CostBundle::default(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
    }

    // Small Coop (limit 2, below PackSatisfaction threshold of 4) vs Large Coop (limit 4, triggers PackSatisfaction +0.50!)
    catalog.ranching_enclosures.insert(
        "MelvorBase:ChickenCoopSmall".to_string(),
        RanchingEnclosure {
            id: "MelvorBase:ChickenCoopSmall".to_string(),
            display_name: "Small Chicken Coop".to_string(),
            icon: String::new(),
            animals: vec!["MelvorBase:Chicken".to_string()],
            animal_limit: 2,
            costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:NormalLog".to_string(),
                    quantity: 1000,
                }],
                currencies: Vec::new(),
            },
            upgrades_to: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );
    catalog.ranching_enclosures.insert(
        "MelvorBase:ChickenCoopLarge".to_string(),
        RanchingEnclosure {
            id: "MelvorBase:ChickenCoopLarge".to_string(),
            display_name: "Large Chicken Coop".to_string(),
            icon: String::new(),
            animals: vec!["MelvorBase:Chicken".to_string()],
            animal_limit: 4,
            costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:NormalLog".to_string(),
                    quantity: 1000,
                }],
                currencies: Vec::new(),
            },
            upgrades_to: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );

    // Enclosure upgrade: 100% maintenance skip + 0.10 FlatHappiness
    catalog.ranching_enclosure_upgrades.insert(
        "MelvorBase:PerfectSupport".to_string(),
        RanchingEnclosureUpgrade {
            id: "MelvorBase:PerfectSupport".to_string(),
            display_name: "Perfect Support".to_string(),
            icon: String::new(),
            bonuses: vec![
                ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:RanchingAction".to_string(),
                        name: "EnclosureMaintenanceSkipChance".to_string(),
                    },
                    value: 1.0,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Ranching", "Component": "Passive" }
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
                ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:RanchingAction".to_string(),
                        name: "FlatHappiness".to_string(),
                    },
                    value: 0.10,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Ranching", "Component": "Passive" }
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
            ],
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Variants: ChickenChild (-50% prod while young) -> grows after 2h into StandardHen (weight 3, +0%) or GoldenHen (weight 1, +100% self prod!)
    catalog.ranching_animal_variants.insert(
        "MelvorBase:ChickenChild".to_string(),
        RanchingAnimalVariant {
            id: "MelvorBase:ChickenChild".to_string(),
            display_name: "Chick".to_string(),
            icon: String::new(),
            requirements: Vec::new(),
            self_bonuses: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:RanchingAction".to_string(),
                    name: "PercentProductQuantity".to_string(),
                },
                value: -0.5,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Ranching", "Component": "Passive" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            global_bonuses: None,
        },
    );
    catalog.ranching_animal_variants.insert(
        "MelvorBase:StandardHen".to_string(),
        RanchingAnimalVariant {
            id: "MelvorBase:StandardHen".to_string(),
            display_name: "Standard Hen".to_string(),
            icon: String::new(),
            requirements: Vec::new(),
            self_bonuses: Vec::new(),
            global_bonuses: None,
        },
    );
    catalog.ranching_animal_variants.insert(
        "MelvorBase:ChonkyHen".to_string(),
        RanchingAnimalVariant {
            id: "MelvorBase:ChonkyHen".to_string(),
            display_name: "Chonky Hen".to_string(),
            icon: String::new(),
            requirements: Vec::new(),
            self_bonuses: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:RanchingAction".to_string(),
                    name: "PercentProductQuantity".to_string(),
                },
                value: 1.0,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Ranching", "Component": "Passive" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            global_bonuses: None,
        },
    );

    // Chicken: ProductInterval = 1h, BaseVariantInterval = 2h, LifespanInterval = 6h,
    // Eats = 10 Grain/hr, Treats = 1 Corn/24h (+0.25 satisfaction), PackSatisfaction: 4+ -> +0.50 satisfaction
    catalog.ranching_animals.insert(
        "MelvorBase:Chicken".to_string(),
        RanchingAnimal {
            id: "MelvorBase:Chicken".to_string(),
            display_name: "Chicken".to_string(),
            display_name_plural: Some("Chickens".to_string()),
            icon: String::new(),
            base_experience: 20.0,
            purchase_costs: CostBundle {
                items: Vec::new(),
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".to_string(),
                    quantity: 500,
                }],
            },
            base_variant_interval: 7_200_000.0, // 2h
            lifespan_interval: 21_600_000.0,    // 6h
            product_interval: 3_600_000.0,      // 1h
            base_variant: Some("MelvorBase:ChickenChild".to_string()),
            variants: vec![
                RanchingVariantRef {
                    variant_id: "MelvorBase:StandardHen".to_string(),
                    weight: 1.0,
                },
                RanchingVariantRef {
                    variant_id: "MelvorBase:ChonkyHen".to_string(),
                    weight: 1.0,
                },
            ],
            products: vec![
                ItemQty {
                    item_id: "MelvorBase:Egg".to_string(),
                    quantity: 10,
                },
                ItemQty {
                    item_id: "MelvorBase:Feathers".to_string(),
                    quantity: 5,
                },
            ],
            eats: vec![ItemQty {
                item_id: "MelvorBase:Grain".to_string(),
                quantity: 10,
            }],
            treats: vec![RanchingTreat {
                item_id: "MelvorBase:Corn".to_string(),
                quantity: 1,
                satisfaction: 0.25,
            }],
            requires_pets: false,
            pack_satisfaction_bonuses: vec![PackSatisfactionBonus {
                id: "pack4".to_string(),
                animal_count: 4,
                satisfaction: 0.50,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );

    catalog
}

#[test]
fn test_ranching_enclosures_variants_feed_and_pack_satisfaction() {
    let catalog = base_ranching_catalog();

    // Compare Small Coop (2 chickens, NO pack bonus) vs Large Coop (4 chickens, WITH +0.50 PackSatisfactionBonuses!)
    // Run for 12 hours (2 full 6h lifespans with auto-buy!) with Deterministic seed & Treats enabled vs disabled.
    let mut small_profile = PlayerProfile::default();
    small_profile
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land1".to_string());
    small_profile.ranching.enclosures.insert(
        "MelvorBase:Land1".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:ChickenCoopSmall".to_string(),
            active_upgrades: ["MelvorBase:PerfectSupport".to_string()]
                .into_iter()
                .collect(),
            animals: Vec::new(),
            auto_buy_animals: ["MelvorBase:Chicken".to_string()].into_iter().collect(),
        },
    );

    let mut large_profile = PlayerProfile::default();
    large_profile
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land1".to_string());
    large_profile.ranching.enclosures.insert(
        "MelvorBase:Land1".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:ChickenCoopLarge".to_string(),
            active_upgrades: ["MelvorBase:PerfectSupport".to_string()]
                .into_iter()
                .collect(),
            animals: Vec::new(),
            auto_buy_animals: ["MelvorBase:Chicken".to_string()].into_iter().collect(),
        },
    );

    // First verify PackSatisfactionBonuses & Treats deterministically with StandardHen only (100% weight)
    let mut det_catalog = catalog.clone();
    det_catalog
        .ranching_animals
        .get_mut("MelvorBase:Chicken")
        .unwrap()
        .variants = vec![RanchingVariantRef {
        variant_id: "MelvorBase:StandardHen".to_string(),
        weight: 1.0,
    }];

    // Run 6 hours (= 1 exact lifespan: 2h as Child at -50% prod + 4h as StandardHen at 100% prod;
    // at t=6h animals die and auto-buy purchases the 2nd generation? Wait: if duration_hours_cap = 5.99 vs 6.0, let's test 12h!)
    // For 12h with lifespan=6h:
    //   Small (2 animals): initial buy = 2 * 500 = 1000 GP; at t=6h die & rebuy 2 * 500 = 1000 GP;
    //   Happiness (Small, with Corn treat +0.25, PerfectSupport FlatHappiness +0.10):
    //     sat = 0.5 (hunger) + 0.4 (safety) + 0.25 (treat) = 1.15
    //     happiness = 1.0*0.3 + 1.0*0.3 + 1.15*0.4 + 0.10 = 1.16
    //   Happiness (Large, 4 animals -> +0.50 PackSatisfactionBonuses):
    //     sat = 0.5 + 0.4 + 0.25 + 0.50 = 1.65
    //     happiness = 0.3 + 0.3 + 1.65*0.4 + 0.10 = 1.36 (> 1.16!)
    //   Per-animal output in Large MUST strictly exceed per-animal output in Small!
    let demand_12h =
        PassiveDemand::ranching("MelvorBase:Chicken", Some("MelvorBase:Egg".to_string()), 0)
            .with_duration_hours(12.0)
            .with_use_treats(true);

    let plan_small = partition_passive_slots(
        &det_catalog,
        &small_profile,
        std::slice::from_ref(&demand_12h),
        &AfkSchedule::Continuous,
        false,
    );
    let plan_large = partition_passive_slots(
        &det_catalog,
        &large_profile,
        std::slice::from_ref(&demand_12h),
        &AfkSchedule::Continuous,
        false,
    );

    let mut rng_s = Xoshiro256PlusPlus::seed_from_u64(201);
    let out_small = simulate_passive_trial(&det_catalog, &small_profile, &plan_small, &mut rng_s);
    let mut rng_l = Xoshiro256PlusPlus::seed_from_u64(201);
    let out_large = simulate_passive_trial(&det_catalog, &large_profile, &plan_large, &mut rng_l);

    let eggs_small = out_small.products["MelvorBase:Egg"];
    let eggs_large = out_large.products["MelvorBase:Egg"];
    let feathers_large = out_large.byproducts["MelvorBase:Feathers"];
    // Exact DLL `OnTick()` ordering: `_productTimer` runs BEFORE `TickVariant`, so each 6h lifespan
    // produces 2 hours as `ChickenChild` (-50%) + 4 hours as `StandardHen` (100%):
    //   Small (2 animals, happiness 1.16): 2 * (floor(2*5.8)*2 + floor(2*11.6)*4) = 2 * (22 + 92) = 228 Eggs
    //   Large (4 animals, happiness 1.36): 2 * (floor(4*6.8)*2 + floor(4*13.6)*4) = 2 * (54 + 216) = 540 Eggs
    assert_eq!(eggs_small, 228);
    assert_eq!(eggs_large, 540);
    assert!(
        feathers_large > 0,
        "co-products must be recorded in byproducts"
    );
    // Large has 2x the animals AND higher happiness (1.36 vs 1.16), so eggs_large > 2 * eggs_small!
    assert!(
        eggs_large > 2 * eggs_small,
        "PackSatisfactionBonuses must boost per-animal Egg yield: large={eggs_large}, 2*small={}",
        2 * eggs_small
    );

    // Feed (`Eats`: 10 Grain/hr per animal) and `Treats` (1 Corn on birth) must be consumed!
    assert_eq!(
        out_large
            .ingredients_consumed
            .get("MelvorBase:Grain")
            .copied(),
        Some(4 * 10 * 12), // 4 animals * 10 Grain * 12 food ticks
        "expected exact Eats feed consumption"
    );
    assert!(
        out_large
            .ingredients_consumed
            .get("MelvorBase:Corn")
            .copied()
            .unwrap_or(0)
            >= 8,
        "expected Treats (Corn) consumed for initial + rebought animals"
    );
    // Purchase GP cost: 4 initial + 4 rebought at t=6h = 8 * 500 = 4000 GP (or +4 if rebought right at t=12h; >= 4000 GP)
    assert!(
        out_large.direct_gp_cost >= 4000,
        "expected LifespanInterval rebuy GP cost >= 4000, got {}",
        out_large.direct_gp_cost
    );

    // Disable treats -> happiness drops -> strictly fewer Eggs produced and 0 Corn consumed!
    let demand_no_treats =
        PassiveDemand::ranching("MelvorBase:Chicken", Some("MelvorBase:Egg".to_string()), 0)
            .with_duration_hours(12.0)
            .with_use_treats(false);
    let plan_no_treats = partition_passive_slots(
        &det_catalog,
        &large_profile,
        &[demand_no_treats],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng_nt = Xoshiro256PlusPlus::seed_from_u64(201);
    let out_no_treats =
        simulate_passive_trial(&det_catalog, &large_profile, &plan_no_treats, &mut rng_nt);
    assert_eq!(
        out_no_treats
            .ingredients_consumed
            .get("MelvorBase:Corn")
            .copied()
            .unwrap_or(0),
        0
    );
    assert!(
        out_no_treats.products["MelvorBase:Egg"] < eggs_large,
        "Treats must increase Happiness & Egg yield: no_treats={} vs with_treats={eggs_large}",
        out_no_treats.products["MelvorBase:Egg"]
    );

    // Verify stochastic variant rolls (50/50 StandardHen vs ChonkyHen over 60h = 10 lifespans * 4 animals = 40 rolls!)
    let demand_variants =
        PassiveDemand::ranching("MelvorBase:Chicken", Some("MelvorBase:Egg".to_string()), 0)
            .with_duration_hours(60.0);
    let plan_variants = partition_passive_slots(
        &catalog,
        &large_profile,
        &[demand_variants],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng_v = Xoshiro256PlusPlus::seed_from_u64(202);
    let out_variants = simulate_passive_trial(&catalog, &large_profile, &plan_variants, &mut rng_v);
    let std_rolls = out_variants
        .variant_rolls
        .get("MelvorBase:StandardHen")
        .copied()
        .unwrap_or(0);
    let chonky_rolls = out_variants
        .variant_rolls
        .get("MelvorBase:ChonkyHen")
        .copied()
        .unwrap_or(0);
    assert!(
        std_rolls > 0 && chonky_rolls > 0,
        "expected both variants rolled over 40 growth events: std={std_rolls}, chonky={chonky_rolls}"
    );
    // Also verify non-automated (!auto_buy) Ranching check-in alignment:
    // Lifespan = 6h, 24h AFK schedule: without auto_buy, animals die at t=6h and sit empty until t=24h check-in!
    let mut manual_ranch_profile = large_profile.clone();
    manual_ranch_profile
        .ranching
        .enclosures
        .get_mut("MelvorBase:Land1")
        .unwrap()
        .auto_buy_animals
        .clear();
    let sched_24h = AfkSchedule::SingleWindow {
        hours: 24.0,
        offline_cap_hours: None,
    };
    let demand_24h_ranch =
        PassiveDemand::ranching("MelvorBase:Chicken", Some("MelvorBase:Egg".to_string()), 0)
            .with_duration_hours(24.0);
    let plan_ranch_manual = partition_passive_slots(
        &det_catalog,
        &manual_ranch_profile,
        std::slice::from_ref(&demand_24h_ranch),
        &sched_24h,
        false,
    );
    let plan_ranch_auto = partition_passive_slots(
        &det_catalog,
        &large_profile,
        &[demand_24h_ranch],
        &sched_24h,
        false,
    );
    let mut rng_rm = Xoshiro256PlusPlus::seed_from_u64(203);
    let out_ranch_manual = simulate_passive_trial(
        &det_catalog,
        &manual_ranch_profile,
        &plan_ranch_manual,
        &mut rng_rm,
    );
    let mut rng_ra = Xoshiro256PlusPlus::seed_from_u64(203);
    let out_ranch_auto =
        simulate_passive_trial(&det_catalog, &large_profile, &plan_ranch_auto, &mut rng_ra);
    assert!(
        out_ranch_manual.products["MelvorBase:Egg"] * 3 < out_ranch_auto.products["MelvorBase:Egg"],
        "without auto_buy, 6h-lifespan animals on 24h check-in produce ~1/4 of automated output: manual={} vs auto={}",
        out_ranch_manual.products["MelvorBase:Egg"],
        out_ranch_auto.products["MelvorBase:Egg"]
    );
}

#[test]
fn test_multi_crop_slot_partitioning_minimizes_max_passive_time() {
    let catalog = base_farming_catalog();

    // 6 unlocked Allotment plots, automated with FarmhandI
    let mut profile = PlayerProfile::default();
    profile.set_shop_purchase("MelvorBase:FarmhandI", 1);
    for i in 1..=6 {
        let pid = format!("MelvorBase:Allotment{i}");
        profile.farming.unlocked_plots.insert(pid.clone());
        profile.farming.plot_assignments.insert(
            pid,
            FarmingPlotAssignment {
                recipe_id: None,
                providing_bonuses: false,
                compost_item_id: None,
                auto_plant: true,
                auto_harvest: true,
                auto_compost: false,
                auto_water: false,
                ..FarmingPlotAssignment::default()
            },
        );
    }

    // Crop A (Potato, 2h, 50/harvest) needs 400 (8 harvests); Crop B (Onion, 2h, 50/harvest) needs 200 (4 harvests).
    // Competing for 6 unlocked plots:
    //   4 plots to Potato -> ceil(8/4) * 2h = 4.0h
    //   2 plots to Onion  -> ceil(4/2) * 2h = 4.0h
    //   => max(T_A, T_B) = 4.0h (strictly optimal; (3,3) gives 6.0h, (5,1) gives 8.0h!)
    let demands = vec![
        PassiveDemand::farming("MelvorBase:Potato", 400).with_demand_id("potato"),
        PassiveDemand::farming("MelvorBase:Onion", 200).with_demand_id("onion"),
    ];
    let plan = partition_passive_slots(
        &catalog,
        &profile,
        &demands,
        &AfkSchedule::Continuous,
        false,
    );
    let alloc_a = plan.allocation_for("potato").expect("potato allocation");
    let alloc_b = plan.allocation_for("onion").expect("onion allocation");
    assert_eq!(alloc_a.assigned_slots.len(), 4);
    assert_eq!(alloc_b.assigned_slots.len(), 2);
    assert!((plan.estimated_passive_wall_hours - 4.0).abs() < 1e-6);

    // Ensure assigned plot IDs are disjoint across the two allocations
    let mut all_plot_ids = BTreeSet::new();
    for s in alloc_a
        .assigned_slots
        .iter()
        .chain(alloc_b.assigned_slots.iter())
    {
        if let PassiveSlotRef::FarmingPlot { plot_id, .. } = &s.slot {
            assert!(
                all_plot_ids.insert(plot_id.clone()),
                "plot {plot_id} allocated twice!"
            );
        } else {
            panic!("expected FarmingPlot slot");
        }
    }
    assert_eq!(all_plot_ids.len(), 6);

    // Simulate trial and verify actual passive_wall_hours == 4.0h AND exact multi-plot planting/automation costs
    // (batch-harvest at t=4.0h must NOT replant N-1 sibling plots at completion!)
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(301);
    let out = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);
    assert!((out.passive_wall_hours - 4.0).abs() < 1e-6);
    assert_eq!(out.products.get("MelvorBase:Potato").copied(), Some(400));
    assert_eq!(out.products.get("MelvorBase:Onion").copied(), Some(200));
    // Potato: 4 plots * 2 waves = 8 plantings exact (NOT 11!) -> 24 PotatoSeed & 80 GP
    assert_eq!(
        out.ingredients_consumed
            .get("MelvorBase:PotatoSeed")
            .copied(),
        Some(24)
    );
    // Onion: 2 plots * 2 waves = 4 plantings exact (NOT 5!) -> 12 OnionSeed
    assert_eq!(
        out.ingredients_consumed
            .get("MelvorBase:OnionSeed")
            .copied(),
        Some(12)
    );
    assert_eq!(out.direct_gp_cost, 80);
    // Wine: Potato = (4 wave-1 auto_plant + 8 auto_harvest) * 2 = 24; Onion = (2 wave-1 auto_plant + 4 auto_harvest) * 2 = 12 -> 36 exact!
    assert_eq!(
        out.automation_items_consumed
            .get("MelvorBase:Wine")
            .copied(),
        Some(36)
    );

    // Plateau test: Potato needs 250 (5 harvests), Onion needs 50 (1 harvest) across 6 plots -> must split (5, 1) for 2.0h!
    let demands_plateau = vec![
        PassiveDemand::farming("MelvorBase:Potato", 250).with_demand_id("potato"),
        PassiveDemand::farming("MelvorBase:Onion", 50).with_demand_id("onion"),
    ];
    let plan_plateau = partition_passive_slots(
        &catalog,
        &profile,
        &demands_plateau,
        &AfkSchedule::Continuous,
        false,
    );
    assert_eq!(
        plan_plateau
            .allocation_for("potato")
            .unwrap()
            .assigned_slots
            .len(),
        5
    );
    assert_eq!(
        plan_plateau
            .allocation_for("onion")
            .unwrap()
            .assigned_slots
            .len(),
        1
    );
    assert!((plan_plateau.estimated_passive_wall_hours - 2.0).abs() < 1e-6);

    // Manual per-node slot override: pin Potato to 2 plots -> Potato gets 2 (8.0h), Onion gets remaining 4 (2.0h)
    let demands_override = vec![
        PassiveDemand::farming("MelvorBase:Potato", 400)
            .with_demand_id("potato")
            .with_slot_override(2),
        PassiveDemand::farming("MelvorBase:Onion", 200).with_demand_id("onion"),
    ];
    let plan_override = partition_passive_slots(
        &catalog,
        &profile,
        &demands_override,
        &AfkSchedule::Continuous,
        false,
    );
    assert_eq!(
        plan_override
            .allocation_for("potato")
            .unwrap()
            .assigned_slots
            .len(),
        2
    );
    assert_eq!(
        plan_override
            .allocation_for("onion")
            .unwrap()
            .assigned_slots
            .len(),
        4
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(302);
    let out_override = simulate_passive_trial(&catalog, &profile, &plan_override, &mut rng);
    assert!((out_override.passive_wall_hours - 8.0).abs() < 1e-6);

    // Multi-species Ranching enclosure partitioning (Sheep + Cow competing for 4 shared CowSheepEnclosures):
    let mut ranch_cat = base_ranching_catalog();
    ranch_cat.ranching_enclosures.insert(
        "MelvorBase:CowSheepEnc".to_string(),
        RanchingEnclosure {
            id: "MelvorBase:CowSheepEnc".to_string(),
            display_name: "Cow & Sheep Enclosure".to_string(),
            icon: String::new(),
            animals: vec!["MelvorBase:Sheep".to_string(), "MelvorBase:Cow".to_string()],
            animal_limit: 4,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );
    ranch_cat.ranching_animals.insert(
        "MelvorBase:Sheep".to_string(),
        RanchingAnimal {
            id: "MelvorBase:Sheep".to_string(),
            display_name: "Sheep".to_string(),
            display_name_plural: Some("Sheep".to_string()),
            icon: String::new(),
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 86_400_000.0,
            product_interval: 3_600_000.0,
            base_variant: None,
            variants: Vec::new(),
            products: vec![ItemQty {
                item_id: "MelvorBase:Wool".to_string(),
                quantity: 10,
            }],
            eats: Vec::new(),
            treats: Vec::new(),
            requires_pets: false,
            pack_satisfaction_bonuses: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );
    ranch_cat.ranching_animals.insert(
        "MelvorBase:Cow".to_string(),
        RanchingAnimal {
            id: "MelvorBase:Cow".to_string(),
            display_name: "Cow".to_string(),
            display_name_plural: Some("Cows".to_string()),
            icon: String::new(),
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 86_400_000.0,
            product_interval: 3_600_000.0,
            base_variant: None,
            variants: Vec::new(),
            products: vec![ItemQty {
                item_id: "MelvorBase:Milk".to_string(),
                quantity: 10,
            }],
            eats: Vec::new(),
            treats: Vec::new(),
            requires_pets: false,
            pack_satisfaction_bonuses: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );
    let mut ranch_prof = PlayerProfile::default();
    for i in 1..=4 {
        let lid = format!("MelvorBase:Land{i}");
        ranch_prof.ranching.unlocked_lands.insert(lid.clone());
        ranch_prof.ranching.enclosures.insert(
            lid,
            RanchingEnclosureAssignment {
                enclosure_id: "MelvorBase:CowSheepEnc".to_string(),
                active_upgrades: ["MelvorBase:PerfectSupport".to_string()]
                    .into_iter()
                    .collect(),
                animals: Vec::new(),
                auto_buy_animals: ["MelvorBase:Sheep".to_string(), "MelvorBase:Cow".to_string()]
                    .into_iter()
                    .collect(),
            },
        );
    }
    // Sheep needs 3x as much Wool (600) as Cow needs Milk (200) -> optimal split across 4 lands is (3, 1)!
    let ranch_demands = vec![
        PassiveDemand::ranching("MelvorBase:Sheep", Some("MelvorBase:Wool".to_string()), 600)
            .with_demand_id("sheep"),
        PassiveDemand::ranching("MelvorBase:Cow", Some("MelvorBase:Milk".to_string()), 200)
            .with_demand_id("cow"),
    ];
    let ranch_plan = partition_passive_slots(
        &ranch_cat,
        &ranch_prof,
        &ranch_demands,
        &AfkSchedule::Continuous,
        false,
    );
    assert_eq!(
        ranch_plan
            .allocation_for("sheep")
            .unwrap()
            .assigned_slots
            .len(),
        3
    );
    assert_eq!(
        ranch_plan
            .allocation_for("cow")
            .unwrap()
            .assigned_slots
            .len(),
        1
    );
}

#[test]
fn test_non_automated_checkin_harvest_alignment() {
    let catalog = base_farming_catalog();

    // 1 unlocked Allotment plot, 2h Potato crop (50/harvest), under a 24h AFK schedule
    let schedule_24h = AfkSchedule::SingleWindow {
        hours: 24.0,
        offline_cap_hours: None,
    };

    // Case A: WITHOUT Farmhand automation -> 1 harvest per 24h cycle (50 Potatoes, NOT 12/day = 600!)
    let mut manual_profile = PlayerProfile::default();
    manual_profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:Allotment1".to_string());

    let demand_24h = PassiveDemand::farming("MelvorBase:Potato", 0)
        .with_demand_id("potato_24h")
        .with_duration_hours(24.0);
    let plan_manual = partition_passive_slots(
        &catalog,
        &manual_profile,
        std::slice::from_ref(&demand_24h),
        &schedule_24h,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(401);
    let out_manual = simulate_passive_trial(&catalog, &manual_profile, &plan_manual, &mut rng);
    assert_eq!(
        out_manual.harvests_completed.get("potato_24h").copied(),
        Some(1),
        "2h non-automated crop on 24h AFK schedule must yield exactly 1 harvest/day, NOT 12!"
    );
    assert_eq!(
        out_manual.products.get("MelvorBase:Potato").copied(),
        Some(50)
    );
    assert!(
        out_manual.active_overhead_hours > 0.0,
        "manual harvest/replant should record minimal active overhead"
    );

    // Target quantity = 100 (2 harvests) on 24h schedule -> takes 48.0h!
    let plan_manual_2 = partition_passive_slots(
        &catalog,
        &manual_profile,
        &[PassiveDemand::farming("MelvorBase:Potato", 100)],
        &schedule_24h,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(402);
    let out_manual_2 = simulate_passive_trial(&catalog, &manual_profile, &plan_manual_2, &mut rng);
    assert!((out_manual_2.passive_wall_hours - 48.0).abs() < 1e-6);
    assert_eq!(
        out_manual_2.products.get("MelvorBase:Potato").copied(),
        Some(100)
    );

    // Case B: WITH Farmhand automation -> continuous 12 harvests per 24h cycle (600 Potatoes)!
    let mut auto_profile = manual_profile.clone();
    auto_profile.set_shop_purchase("MelvorBase:FarmhandI", 1);
    auto_profile.farming.plot_assignments.insert(
        "MelvorBase:Allotment1".to_string(),
        FarmingPlotAssignment {
            recipe_id: None,
            providing_bonuses: false,
            compost_item_id: None,
            auto_plant: true,
            auto_harvest: true,
            auto_compost: false,
            auto_water: false,
            ..FarmingPlotAssignment::default()
        },
    );
    let plan_auto = partition_passive_slots(
        &catalog,
        &auto_profile,
        std::slice::from_ref(&demand_24h),
        &schedule_24h,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(403);
    let out_auto = simulate_passive_trial(&catalog, &auto_profile, &plan_auto, &mut rng);
    assert_eq!(
        out_auto.harvests_completed.get("potato_24h").copied(),
        Some(12),
        "automated 2h crop must achieve full 12 continuous harvests in 24h"
    );
    assert_eq!(
        out_auto.products.get("MelvorBase:Potato").copied(),
        Some(600)
    );
    assert_eq!(out_auto.active_overhead_hours, 0.0);

    // Case C: Repeating schedule [6h, 6h, 12h] -> non-automated 2h crop yields 3 harvests/24h (at 6h, 12h, 24h)
    let schedule_rep = AfkSchedule::Repeating(vec![6.0, 6.0, 12.0]);
    let plan_rep = partition_passive_slots(
        &catalog,
        &manual_profile,
        std::slice::from_ref(&demand_24h),
        &schedule_rep,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(404);
    let out_rep = simulate_passive_trial(&catalog, &manual_profile, &plan_rep, &mut rng);
    assert_eq!(
        out_rep.harvests_completed.get("potato_24h").copied(),
        Some(3)
    );
    assert_eq!(
        out_rep.products.get("MelvorBase:Potato").copied(),
        Some(150)
    );

    // Case D: Offline progress cap = 12h inside a 24h window -> even automated 2h crop only gets 6 harvests!
    let schedule_capped = AfkSchedule::SingleWindow {
        hours: 24.0,
        offline_cap_hours: Some(12.0),
    };
    let plan_capped = partition_passive_slots(
        &catalog,
        &auto_profile,
        std::slice::from_ref(&demand_24h),
        &schedule_capped,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(405);
    let out_capped = simulate_passive_trial(&catalog, &auto_profile, &plan_capped, &mut rng);
    assert_eq!(
        out_capped.harvests_completed.get("potato_24h").copied(),
        Some(6)
    );

    // Case E: Continuous schedule with manual_checkin_lag_hours = 1.0 -> 2h crop harvests every 3h -> 8 harvests in 24h
    let mut lag_profile = manual_profile.clone();
    lag_profile.farming.manual_checkin_lag_hours = 1.0;
    let plan_lag = partition_passive_slots(
        &catalog,
        &lag_profile,
        &[demand_24h],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(406);
    let out_lag = simulate_passive_trial(&catalog, &lag_profile, &plan_lag, &mut rng);
    assert_eq!(
        out_lag.harvests_completed.get("potato_24h").copied(),
        Some(8)
    );
}

#[test]
fn test_global_buff_displacement_flag() {
    let mut catalog = base_farming_catalog();

    // Add a Marigold recipe in Allotments with BonusesWhenGrown (+0.10 GlobalPercentXpGained)
    catalog.farming_recipes.insert(
        "MelvorBase:Marigold".to_string(),
        FarmingRecipe {
            id: "MelvorBase:Marigold".to_string(),
            display_name: "Marigold".to_string(),
            icon: String::new(),
            category: "MelvorBase:Allotments".to_string(),
            base_experience: 10.0,
            base_interval: 86_400_000.0,
            product: ItemQty {
                item_id: "MelvorBase:Potato".to_string(),
                quantity: 0,
            },
            ingredients: CostBundle::default(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: Vec::new(),
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 172_800_000.0,
            bonuses_when_grown: Some(ModifierBundle {
                global: vec![GlobalModifier {
                    stat_group: "GlobalPercentXpGained".to_string(),
                    value: 0.10,
                    condition: None,
                    scaling: None,
                }],
                component: Vec::new(),
                combat_effect: Vec::new(),
            }),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
        },
    );

    // Add Ranching lands/enclosure + GoldenSheep variant with GlobalBonuses (+0.05 GlobalPercentXpGained)
    let ranch_cat = base_ranching_catalog();
    catalog.ranching_lands = ranch_cat.ranching_lands;
    catalog.ranching_enclosures = ranch_cat.ranching_enclosures;
    catalog.ranching_animals = ranch_cat.ranching_animals;
    catalog.ranching_animal_variants = ranch_cat.ranching_animal_variants;
    for (id, item) in ranch_cat.items {
        catalog.items.entry(id).or_insert(item);
    }

    catalog.ranching_animal_variants.insert(
        "MelvorBase:GoldenChicken".to_string(),
        RanchingAnimalVariant {
            id: "MelvorBase:GoldenChicken".to_string(),
            display_name: "Golden Chicken".to_string(),
            icon: String::new(),
            requirements: Vec::new(),
            self_bonuses: Vec::new(),
            global_bonuses: Some(ModifierBundle {
                global: vec![GlobalModifier {
                    stat_group: "GlobalPercentXpGained".to_string(),
                    value: 0.05,
                    condition: None,
                    scaling: None,
                }],
                component: Vec::new(),
                combat_effect: Vec::new(),
            }),
        },
    );

    // Profile has:
    //   Allotment1 = grown Marigold (+0.10 GlobalPercentXpGained), Allotment2 = empty
    //   Land1 = ChickenCoopSmall with GoldenChicken (+0.05 GlobalPercentXpGained), Land2 = empty ChickenCoopSmall
    let mut profile = PlayerProfile::default();
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:Allotment1".to_string());
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:Allotment2".to_string());
    profile.farming.plot_assignments.insert(
        "MelvorBase:Allotment1".to_string(),
        FarmingPlotAssignment {
            recipe_id: Some("MelvorBase:Marigold".to_string()),
            providing_bonuses: true,
            ..FarmingPlotAssignment::default()
        },
    );

    profile
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land1".to_string());
    profile
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land2".to_string());
    profile.ranching.enclosures.insert(
        "MelvorBase:Land1".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:ChickenCoopSmall".to_string(),
            active_upgrades: BTreeSet::new(),
            animals: vec![RanchingAnimalSlot {
                animal_id: "MelvorBase:Chicken".to_string(),
                variant_id: Some("MelvorBase:GoldenChicken".to_string()),
                count: 2,
            }],
            auto_buy_animals: BTreeSet::new(),
        },
    );
    profile.ranching.enclosures.insert(
        "MelvorBase:Land2".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:ChickenCoopSmall".to_string(),
            active_upgrades: BTreeSet::new(),
            animals: Vec::new(),
            auto_buy_animals: BTreeSet::new(),
        },
    );

    let demands = vec![
        PassiveDemand::farming("MelvorBase:Potato", 100).with_demand_id("potato"),
        PassiveDemand::ranching("MelvorBase:Chicken", Some("MelvorBase:Egg".to_string()), 50)
            .with_demand_id("egg"),
    ];

    // 1. displace_global_buffs = false: protects Allotment1 & Land1 -> allocates only 1 plot & 1 land, 0 displacements!
    let plan_keep = partition_passive_slots(
        &catalog,
        &profile,
        &demands,
        &AfkSchedule::Continuous,
        false,
    );
    assert_eq!(
        plan_keep
            .allocation_for("potato")
            .unwrap()
            .assigned_slots
            .len(),
        1
    );
    assert_eq!(
        plan_keep
            .allocation_for("egg")
            .unwrap()
            .assigned_slots
            .len(),
        1
    );
    assert!(plan_keep.displaced_global_bonuses.is_empty());
    assert!(plan_keep.displaced_farming_plots.is_empty());
    assert!(plan_keep.displaced_ranching_lands.is_empty());

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(501);
    let out_keep = simulate_passive_trial(&catalog, &profile, &plan_keep, &mut rng);
    assert!(out_keep.displaced_global_bonuses.is_empty());

    let mut wc_ctx_keep = ModifierContext::for_skill("MelvorBase:Woodcutting");
    out_keep.apply_displacements_to_context(&mut wc_ctx_keep);
    let wc_stats_keep = aggregate_stats(&catalog, &profile, &SkillLoadout::default(), &wc_ctx_keep);
    assert!(
        (wc_stats_keep.global("GlobalPercentXpGained").final_value - 0.15).abs() < 1e-9,
        "non-displaced active skill must retain +0.15 GlobalPercentXpGained"
    );

    // 2. displace_global_buffs = true: dedicates BOTH plots & BOTH lands, reports BOTH displaced bonuses,
    //    and applying displacements to active skill ModifierContext removes them from aggregate_stats!
    let plan_displace =
        partition_passive_slots(&catalog, &profile, &demands, &AfkSchedule::Continuous, true);
    assert_eq!(
        plan_displace
            .allocation_for("potato")
            .unwrap()
            .assigned_slots
            .len(),
        2
    );
    assert_eq!(
        plan_displace
            .allocation_for("egg")
            .unwrap()
            .assigned_slots
            .len(),
        2
    );
    assert!(
        plan_displace
            .displaced_farming_plots
            .contains("MelvorBase:Allotment1")
    );
    assert!(
        plan_displace
            .displaced_ranching_lands
            .contains("MelvorBase:Land1")
    );
    assert!(plan_displace.displaced_global_bonuses.iter().any(|b| {
        b.source_kind == ModifierSourceKind::FarmingGrown && b.slot_id == "MelvorBase:Allotment1"
    }));
    assert!(plan_displace.displaced_global_bonuses.iter().any(|b| {
        b.source_kind == ModifierSourceKind::RanchingGlobal
            && b.slot_id == "MelvorBase:Land1"
            && b.variant_id.as_deref() == Some("MelvorBase:GoldenChicken")
    }));

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(502);
    let out_displace = simulate_passive_trial(&catalog, &profile, &plan_displace, &mut rng);
    assert_eq!(out_displace.displaced_global_bonuses.len(), 2);

    let mut wc_ctx_disp = ModifierContext::for_skill("MelvorBase:Woodcutting");
    out_displace.apply_displacements_to_context(&mut wc_ctx_disp);
    let wc_stats_disp = aggregate_stats(&catalog, &profile, &SkillLoadout::default(), &wc_ctx_disp);
    assert!(
        wc_stats_disp
            .global("GlobalPercentXpGained")
            .final_value
            .abs()
            < 1e-9,
        "displaced active skill must have 0.0 GlobalPercentXpGained, got {}",
        wc_stats_disp.global("GlobalPercentXpGained").final_value
    );

    // 3. Even when displace_global_buffs = true, manual slot_override = Some(1) prefers free slot first (0 displacements!)
    let demands_one = vec![
        PassiveDemand::farming("MelvorBase:Potato", 100)
            .with_demand_id("potato")
            .with_slot_override(1),
        PassiveDemand::ranching("MelvorBase:Chicken", Some("MelvorBase:Egg".to_string()), 50)
            .with_demand_id("egg")
            .with_slot_override(1),
    ];
    let plan_prefer_free = partition_passive_slots(
        &catalog,
        &profile,
        &demands_one,
        &AfkSchedule::Continuous,
        true,
    );
    assert!(
        plan_prefer_free.displaced_global_bonuses.is_empty(),
        "free non-buff slots must be allocated before displacing global-buff slots"
    );

    // 4. Regression for profile.{farming,ranching}.displace_global_buffs = true with partial displacement:
    //    Add an UNDISPLACED Flower plot (Sunflower +0.07) and UNDISPLACED Land3 (GoldenSheep +0.03),
    //    set profile.{farming,ranching}.displace_global_buffs = true, and assert only the actually
    //    displaced slots (Allotment1 +0.10, Land1 +0.05) are removed while Flower1 (+0.07) & Land3 (+0.03) stay active!
    catalog.farming_categories.insert(
        "MelvorBase:Flowers".to_string(),
        FarmingCategory {
            id: "MelvorBase:Flowers".to_string(),
            display_name: "Flowers".to_string(),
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
        "MelvorBase:Flower1".to_string(),
        make_plot("MelvorBase:Flower1", "MelvorBase:Flowers"),
    );
    catalog.farming_recipes.insert(
        "MelvorBase:Sunflower".to_string(),
        FarmingRecipe {
            id: "MelvorBase:Sunflower".to_string(),
            display_name: "Sunflower".to_string(),
            icon: String::new(),
            category: "MelvorBase:Flowers".to_string(),
            base_experience: 10.0,
            base_interval: 86_400_000.0,
            product: ItemQty {
                item_id: "MelvorBase:Potato".to_string(),
                quantity: 0,
            },
            ingredients: CostBundle::default(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: Vec::new(),
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 172_800_000.0,
            bonuses_when_grown: Some(ModifierBundle {
                global: vec![GlobalModifier {
                    stat_group: "GlobalPercentXpGained".to_string(),
                    value: 0.07,
                    condition: None,
                    scaling: None,
                }],
                component: Vec::new(),
                combat_effect: Vec::new(),
            }),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
        },
    );
    catalog.ranching_enclosures.insert(
        "MelvorBase:SheepPen".to_string(),
        RanchingEnclosure {
            id: "MelvorBase:SheepPen".to_string(),
            display_name: "Sheep Pen".to_string(),
            icon: String::new(),
            animals: vec!["MelvorBase:Sheep".to_string()],
            animal_limit: 2,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );
    catalog.ranching_animal_variants.insert(
        "MelvorBase:GoldenSheep".to_string(),
        RanchingAnimalVariant {
            id: "MelvorBase:GoldenSheep".to_string(),
            display_name: "Golden Sheep".to_string(),
            icon: String::new(),
            requirements: Vec::new(),
            self_bonuses: Vec::new(),
            global_bonuses: Some(ModifierBundle {
                global: vec![GlobalModifier {
                    stat_group: "GlobalPercentXpGained".to_string(),
                    value: 0.03,
                    condition: None,
                    scaling: None,
                }],
                component: Vec::new(),
                combat_effect: Vec::new(),
            }),
        },
    );

    let mut partial_profile = profile.clone();
    partial_profile.farming.displace_global_buffs = true;
    partial_profile.ranching.displace_global_buffs = true;
    partial_profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:Flower1".to_string());
    partial_profile.farming.plot_assignments.insert(
        "MelvorBase:Flower1".to_string(),
        FarmingPlotAssignment {
            recipe_id: Some("MelvorBase:Sunflower".to_string()),
            providing_bonuses: true,
            ..FarmingPlotAssignment::default()
        },
    );
    partial_profile
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land3".to_string());
    partial_profile.ranching.enclosures.insert(
        "MelvorBase:Land3".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:SheepPen".to_string(),
            active_upgrades: BTreeSet::new(),
            animals: vec![RanchingAnimalSlot {
                animal_id: "MelvorBase:Sheep".to_string(),
                variant_id: Some("MelvorBase:GoldenSheep".to_string()),
                count: 1,
            }],
            auto_buy_animals: BTreeSet::new(),
        },
    );

    let plan_partial = partition_passive_slots(
        &catalog,
        &partial_profile,
        &demands,
        &AfkSchedule::Continuous,
        true,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(503);
    let out_partial = simulate_passive_trial(&catalog, &partial_profile, &plan_partial, &mut rng);
    let mut wc_ctx_partial = ModifierContext::for_skill("MelvorBase:Woodcutting");
    out_partial.apply_displacements_to_context(&mut wc_ctx_partial);
    let wc_stats_partial = aggregate_stats(
        &catalog,
        &partial_profile,
        &SkillLoadout::default(),
        &wc_ctx_partial,
    );
    // Only Allotment1 (+0.10) & Land1 (+0.05) were displaced; Flower1 (+0.07) & Land3 (+0.03) MUST remain!
    assert!(
        (wc_stats_partial.global("GlobalPercentXpGained").final_value - 0.10).abs() < 1e-9,
        "partial displacement must keep undisplaced Flower1 (+0.07) + Land3 (+0.03) = 0.10 even when profile.displace_global_buffs=true, got {}",
        wc_stats_partial.global("GlobalPercentXpGained").final_value
    );

    // Zero-displacement override with profile.displace_global_buffs=true keeps ALL 0.25!
    let plan_zero_disp = partition_passive_slots(
        &catalog,
        &partial_profile,
        &demands_one,
        &AfkSchedule::Continuous,
        true,
    );
    let mut wc_ctx_zero = ModifierContext::for_skill("MelvorBase:Woodcutting");
    plan_zero_disp.apply_displacements_to_context(&mut wc_ctx_zero);
    let wc_stats_zero = aggregate_stats(
        &catalog,
        &partial_profile,
        &SkillLoadout::default(),
        &wc_ctx_zero,
    );
    assert!(
        (wc_stats_zero.global("GlobalPercentXpGained").final_value - 0.25).abs() < 1e-9,
        "0 displaced slots must retain all 0.25 GlobalPercentXpGained, got {}",
        wc_stats_zero.global("GlobalPercentXpGained").final_value
    );
}

#[test]
fn test_saved_plot_compost_suppression_compost_first_order_and_manual_overhead() {
    let mut catalog = base_farming_catalog();

    // Add a compost that ALSO cuts seed cost by 50% (3 -> 1 seed) to verify compost-first ordering!
    catalog.items.insert(
        "MelvorBase:SeedSaverCompost".to_string(),
        make_compost_item(
            "MelvorBase:SeedSaverCompost",
            "Seed Saver Compost",
            vec![
                farming_plot_mod("MelvorBase:FarmingAction", "FlatDiseaseProtection", 20.0),
                farming_plot_mod("MelvorBase:FarmingAction", "FlatPestProtection", 35.0),
                farming_plot_mod("MelvorBase:FarmingAction", "PercentProductQuantity", 0.40),
                farming_plot_mod("MelvorBase:FarmingAction", "PercentIngredientCost", -0.50),
            ],
        ),
    );

    let mut profile = PlayerProfile::default();
    profile.set_shop_purchase("MelvorBase:FarmhandI", 1);
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:Allotment1".to_string());
    // Saved plot has ProtectiveCompost assigned!
    profile.farming.plot_assignments.insert(
        "MelvorBase:Allotment1".to_string(),
        FarmingPlotAssignment {
            recipe_id: None,
            providing_bonuses: false,
            compost_item_id: Some("MelvorBase:ProtectiveCompost".to_string()),
            auto_plant: true,
            auto_harvest: true,
            auto_compost: false,
            auto_water: false,
            ..FarmingPlotAssignment::default()
        },
    );

    // 1a. Explicit `with_compost(None)` MUST NOT inherit saved ProtectiveCompost (yields 15, NOT 70)
    let plan_none = partition_passive_slots(
        &catalog,
        &profile,
        &[PassiveDemand::farming("MelvorBase:Cabbage", 15)
            .with_water(false)
            .with_compost(None)],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(601);
    let out_none = simulate_passive_trial(&catalog, &profile, &plan_none, &mut rng);
    assert_eq!(
        out_none.products.get("MelvorBase:Cabbage").copied(),
        Some(15)
    );
    assert!(out_none.compost_consumed.is_empty());

    // 1b. Partial automation (`auto_plant: true, auto_compost: false`) with saved compost:
    //     Harvest 1 (initial manual plant with compost + water) = 70;
    //     Harvest 2 (auto-replanted without compost & without water) = 15 -> total 85 (NOT 140!)
    let plan_partial = partition_passive_slots(
        &catalog,
        &profile,
        &[PassiveDemand::farming("MelvorBase:Cabbage", 0)
            .with_water(true)
            .with_duration_hours(8.0)],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(602);
    let out_partial = simulate_passive_trial(&catalog, &profile, &plan_partial, &mut rng);
    assert_eq!(
        out_partial.products.get("MelvorBase:Cabbage").copied(),
        Some(85),
        "auto_plant && !auto_compost must yield 70 (cycle 1) + 15 (cycle 2) = 85"
    );
    assert_eq!(
        out_partial
            .compost_consumed
            .get("MelvorBase:ProtectiveCompost")
            .copied(),
        Some(1)
    );

    // 1c. Finite compost exhaustion with SeedSaverCompost (-50% seed cost: 1 seed with compost, 3 seeds without):
    //     Bank has 4 CabbageSeed + 1 SeedSaverCompost.
    //     Cycle 1 consumes 1 compost + 1 seed -> yields 70 Cabbage;
    //     Cycle 2 has 0 compost left -> evaluates uncomposted stats FIRST -> consumes 3 seeds -> yields 22 Cabbage (watered)!
    let mut finite_profile = profile.clone();
    finite_profile
        .farming
        .plot_assignments
        .get_mut("MelvorBase:Allotment1")
        .unwrap()
        .compost_item_id = Some("MelvorBase:SeedSaverCompost".to_string());
    finite_profile
        .farming
        .plot_assignments
        .get_mut("MelvorBase:Allotment1")
        .unwrap()
        .auto_compost = true;
    finite_profile
        .farming
        .plot_assignments
        .get_mut("MelvorBase:Allotment1")
        .unwrap()
        .auto_water = true;
    finite_profile
        .owned_pool
        .set_bank_quantity("MelvorBase:CabbageSeed", 4);
    finite_profile
        .owned_pool
        .set_bank_quantity("MelvorBase:SeedSaverCompost", 1);

    let plan_finite = partition_passive_slots(
        &catalog,
        &finite_profile,
        &[PassiveDemand::farming("MelvorBase:Cabbage", 0)
            .with_water(true)
            .with_duration_hours(8.0)
            .with_assume_infinite_inputs(false)],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(603);
    let out_finite = simulate_passive_trial(&catalog, &finite_profile, &plan_finite, &mut rng);
    assert_eq!(
        out_finite
            .compost_consumed
            .get("MelvorBase:SeedSaverCompost")
            .copied(),
        Some(1)
    );
    assert_eq!(
        out_finite
            .ingredients_consumed
            .get("MelvorBase:CabbageSeed")
            .copied(),
        Some(4),
        "cycle 1 must consume 1 composted seed and cycle 2 must consume 3 uncomposted seeds"
    );
    // Cycle 1: 70 Cabbage; Cycle 2 (watered +15 disease prot, no compost): 50 * (1 - (20+35)/100) = floor(22.5) = 22 -> 92 total!
    assert_eq!(
        out_finite.products.get("MelvorBase:Cabbage").copied(),
        Some(92)
    );

    // 1d. Manual plot (`!auto_harvest && !auto_plant`) WITH paid `auto_water` still records initial manual planting overhead!
    let mut manual_water_profile = PlayerProfile::default();
    manual_water_profile.set_shop_purchase("MelvorBase:FarmhandI", 1);
    manual_water_profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:Allotment1".to_string());
    manual_water_profile.farming.plot_assignments.insert(
        "MelvorBase:Allotment1".to_string(),
        FarmingPlotAssignment {
            auto_water: true,
            ..FarmingPlotAssignment::default()
        },
    );
    let plan_mw = partition_passive_slots(
        &catalog,
        &manual_water_profile,
        &[PassiveDemand::farming("MelvorBase:Potato", 50).with_water(true)],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(604);
    let out_mw = simulate_passive_trial(&catalog, &manual_water_profile, &plan_mw, &mut rng);
    assert_eq!(
        out_mw
            .automation_items_consumed
            .get("MelvorBase:Wine")
            .copied(),
        Some(2)
    );
    // Must record BOTH initial manual plant overhead AND manual harvest overhead (2 * 2/3600 hours)!
    assert!(
        (out_mw.active_overhead_hours - 4.0 / 3600.0).abs() < 1e-9,
        "paid auto_water must NOT skip initial manual planting overhead: got {}",
        out_mw.active_overhead_hours
    );

    // 1e. Category with `can_compost == false` MUST NOT inherit saved `plot_assignments[plot_id].compost_item_id`!
    let mut no_compost_cat = make_allotment_category();
    no_compost_cat.id = "MelvorBase:NoCompostCat".to_string();
    no_compost_cat.display_name = "No Compost Cat".to_string();
    no_compost_cat.can_compost = false;
    no_compost_cat.can_water = false;
    catalog
        .farming_categories
        .insert(no_compost_cat.id.clone(), no_compost_cat);
    catalog.farming_plots.insert(
        "MelvorBase:NoCompostPlot1".to_string(),
        make_plot("MelvorBase:NoCompostPlot1", "MelvorBase:NoCompostCat"),
    );
    let mut no_compost_cabbage = catalog.farming_recipes["MelvorBase:Cabbage"].clone();
    no_compost_cabbage.id = "MelvorBase:NoCompostCabbage".to_string();
    no_compost_cabbage.category = "MelvorBase:NoCompostCat".to_string();
    catalog
        .farming_recipes
        .insert(no_compost_cabbage.id.clone(), no_compost_cabbage);

    let mut no_compost_prof = PlayerProfile::default();
    no_compost_prof
        .farming
        .unlocked_plots
        .insert("MelvorBase:NoCompostPlot1".to_string());
    no_compost_prof.farming.plot_assignments.insert(
        "MelvorBase:NoCompostPlot1".to_string(),
        FarmingPlotAssignment {
            compost_item_id: Some("MelvorBase:ProtectiveCompost".to_string()),
            ..FarmingPlotAssignment::default()
        },
    );
    let plan_nc = partition_passive_slots(
        &catalog,
        &no_compost_prof,
        &[PassiveDemand::farming("MelvorBase:NoCompostCabbage", 15)],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(605);
    let out_nc = simulate_passive_trial(&catalog, &no_compost_prof, &plan_nc, &mut rng);
    assert_eq!(
        out_nc.products.get("MelvorBase:Cabbage").copied(),
        Some(15),
        "can_compost==false category must NOT inherit saved plot compost (expected 15, not 70)"
    );
    assert!(out_nc.compost_consumed.is_empty());
}

#[test]
fn test_ranching_continuous_petting_unvariated_enclosure_stats_and_per_slot_waves() {
    let mut catalog = base_ranching_catalog();

    // 1. Unvariated enclosure stats (`variant_id = None`) vs `ChickenChild` (`BaseVariant`) `SelfBonuses`:
    //    Give `ChickenChild` custom modifiers on Purchase cost (-50%), MaintenanceSkip (1.0), and FoodInterval (+100%).
    //    Per DLL, NONE of these three may affect purchase GP cost, enclosure maintenance decay, or food interval!
    let child = catalog
        .ranching_animal_variants
        .get_mut("MelvorBase:ChickenChild")
        .unwrap();
    child.self_bonuses.push(ComponentModifier {
        stat: StatKey {
            stats_type: "MelvorBase:RanchingAction".to_string(),
            name: "PercentIngredientCost".to_string(),
        },
        value: -0.50,
        local_context: Some(json!({
            "Component": { "Entity": "MelvorBase:Ranching", "Component": "Passive" }
        })),
        from_context: None,
        condition: None,
        scaling: None,
    });
    child.self_bonuses.push(ComponentModifier {
        stat: StatKey {
            stats_type: "MelvorBase:RanchingAction".to_string(),
            name: "EnclosureMaintenanceSkipChance".to_string(),
        },
        value: 1.0,
        local_context: Some(json!({
            "Component": { "Entity": "MelvorBase:Ranching", "Component": "Passive" }
        })),
        from_context: None,
        condition: None,
        scaling: None,
    });
    child.self_bonuses.push(ComponentModifier {
        stat: StatKey {
            stats_type: "MelvorBase:RanchingAction".to_string(),
            name: "PercentFoodConsumptionInterval".to_string(),
        },
        value: 1.0,
        local_context: Some(json!({
            "Component": { "Entity": "MelvorBase:Ranching", "Component": "Passive" }
        })),
        from_context: None,
        condition: None,
        scaling: None,
    });

    // Enable `requires_pets = true` on Chicken and use deterministic StandardHen
    let chicken = catalog
        .ranching_animals
        .get_mut("MelvorBase:Chicken")
        .unwrap();
    chicken.requires_pets = true;
    chicken.variants = vec![RanchingVariantRef {
        variant_id: "MelvorBase:StandardHen".to_string(),
        weight: 1.0,
    }];

    let mut profile = PlayerProfile::default();
    profile
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land1".to_string());
    // No PerfectSupport upgrade -> maintenance MUST decay and trigger repair at t=26h!
    profile.ranching.enclosures.insert(
        "MelvorBase:Land1".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:ChickenCoopSmall".to_string(),
            active_upgrades: BTreeSet::new(),
            animals: Vec::new(),
            auto_buy_animals: ["MelvorBase:Chicken".to_string()].into_iter().collect(),
        },
    );

    let demand_30h =
        PassiveDemand::ranching("MelvorBase:Chicken", Some("MelvorBase:Egg".to_string()), 0)
            .with_duration_hours(30.0);
    let plan = partition_passive_slots(
        &catalog,
        &profile,
        std::slice::from_ref(&demand_30h),
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(701);
    let out = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);

    // 5 generations (t=0, 6, 12, 18, 24) * 2 chickens * 500 GP = 5000 GP (NOT 2500 GP!)
    assert_eq!(
        out.direct_gp_cost, 5000,
        "purchase GP must use unvariated enclosure_stats, not ChickenChild SelfBonuses"
    );
    // 30 hourly food ticks * 2 chickens * 10 Grain = 600 Grain (NOT 300 from ChickenChild +100% food interval!)
    assert_eq!(
        out.ingredients_consumed.get("MelvorBase:Grain").copied(),
        Some(600),
        "food interval must use unvariated enclosure_stats"
    );
    // Maintenance decayed 25 times -> repaired at t=25/26h, consuming NormalLog repair items!
    assert!(
        out.ingredients_consumed
            .get("MelvorBase:NormalLog")
            .copied()
            .unwrap_or(0)
            > 0,
        "maintenance skip must NOT inherit ChickenChild SelfBonuses"
    );

    // 2. Auto-bought pet-requiring animals in Continuous mode (lag=0 vs lag=1 vs 24h schedule):
    //    With lag=0, auto-bought Gen 2..5 are petted immediately -> strictly higher Egg yield & XP than 24h schedule!
    let mut lag_profile = profile.clone();
    lag_profile.ranching.manual_checkin_lag_hours = 1.0;
    let plan_lag = partition_passive_slots(
        &catalog,
        &lag_profile,
        std::slice::from_ref(&demand_30h),
        &AfkSchedule::Continuous,
        false,
    );
    let plan_sched = partition_passive_slots(
        &catalog,
        &profile,
        std::slice::from_ref(&demand_30h),
        &AfkSchedule::SingleWindow {
            hours: 24.0,
            offline_cap_hours: None,
        },
        false,
    );
    let mut rng_lag = Xoshiro256PlusPlus::seed_from_u64(702);
    let out_lag = simulate_passive_trial(&catalog, &lag_profile, &plan_lag, &mut rng_lag);
    let mut rng_sched = Xoshiro256PlusPlus::seed_from_u64(702);
    let out_sched = simulate_passive_trial(&catalog, &profile, &plan_sched, &mut rng_sched);
    // Gen 1 (t=0, 2 chickens) + Gen 2..5 auto-bought (8 chickens):
    // Continuous lag=0 pets all 10 chickens (+100 pet XP), lag=1 pets all 10 chickens (+100 pet XP),
    // whereas 24h schedule never pets Gen 2/3/4 (died at 12h/18h/24h before next check-in)!
    assert!(
        out.xp_by_skill["MelvorBase:Ranching"]
            > out_sched.xp_by_skill["MelvorBase:Ranching"] + 40.0,
        "Continuous lag=0 must pet auto-bought animals: cont={} vs sched={}",
        out.xp_by_skill["MelvorBase:Ranching"],
        out_sched.xp_by_skill["MelvorBase:Ranching"]
    );
    assert!(
        out_lag.xp_by_skill["MelvorBase:Ranching"]
            > out_sched.xp_by_skill["MelvorBase:Ranching"] + 30.0,
        "Continuous lag=1 must schedule petting for auto-bought animals: lag={} vs sched={}",
        out_lag.xp_by_skill["MelvorBase:Ranching"],
        out_sched.xp_by_skill["MelvorBase:Ranching"]
    );

    // 3. Per-concrete-slot wave scheduling:
    //    Land1 (`CowSheepEnc`) runs Sheep (Wave 0, ~4h) -> Cow (Wave 1, ~4h) = ~8h sequential on Land1.
    //    Land2 (`ChickenCoopLarge`) runs Chicken (Wave 0, ~20h) independently!
    //    Total passive_wall_hours MUST be ~20h (`max(8h, 20h)`), NOT 24h (`20h + 4h`)!
    let mut wave_cat = base_ranching_catalog();
    wave_cat.ranching_enclosures.insert(
        "MelvorBase:CowSheepEnc".to_string(),
        RanchingEnclosure {
            id: "MelvorBase:CowSheepEnc".to_string(),
            display_name: "Cow & Sheep".to_string(),
            icon: String::new(),
            animals: vec!["MelvorBase:Sheep".to_string(), "MelvorBase:Cow".to_string()],
            animal_limit: 2,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );
    for (aid, prod) in [
        ("MelvorBase:Sheep", "MelvorBase:Wool"),
        ("MelvorBase:Cow", "MelvorBase:Milk"),
    ] {
        wave_cat.ranching_animals.insert(
            aid.to_string(),
            RanchingAnimal {
                id: aid.to_string(),
                display_name: aid.to_string(),
                display_name_plural: None,
                icon: String::new(),
                base_experience: 10.0,
                purchase_costs: CostBundle::default(),
                base_variant_interval: 0.0,
                lifespan_interval: 86_400_000.0,
                product_interval: 3_600_000.0,
                base_variant: None,
                variants: Vec::new(),
                products: vec![ItemQty {
                    item_id: prod.to_string(),
                    quantity: 10,
                }],
                eats: Vec::new(),
                treats: Vec::new(),
                requires_pets: false,
                pack_satisfaction_bonuses: Vec::new(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
                category: None,
            },
        );
    }
    wave_cat
        .ranching_animals
        .get_mut("MelvorBase:Chicken")
        .unwrap()
        .variants = vec![RanchingVariantRef {
        variant_id: "MelvorBase:StandardHen".to_string(),
        weight: 1.0,
    }];
    let mut wave_prof = PlayerProfile::default();
    wave_prof
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land1".to_string());
    wave_prof
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land2".to_string());
    wave_prof.ranching.enclosures.insert(
        "MelvorBase:Land1".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:CowSheepEnc".to_string(),
            active_upgrades: ["MelvorBase:PerfectSupport".to_string()]
                .into_iter()
                .collect(),
            animals: Vec::new(),
            auto_buy_animals: ["MelvorBase:Sheep".to_string(), "MelvorBase:Cow".to_string()]
                .into_iter()
                .collect(),
        },
    );
    wave_prof.ranching.enclosures.insert(
        "MelvorBase:Land2".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:ChickenCoopLarge".to_string(),
            active_upgrades: ["MelvorBase:PerfectSupport".to_string()]
                .into_iter()
                .collect(),
            animals: Vec::new(),
            auto_buy_animals: ["MelvorBase:Chicken".to_string()].into_iter().collect(),
        },
    );
    let wave_demands = vec![
        PassiveDemand::ranching("MelvorBase:Sheep", Some("MelvorBase:Wool".to_string()), 80)
            .with_demand_id("sheep"),
        PassiveDemand::ranching("MelvorBase:Cow", Some("MelvorBase:Milk".to_string()), 80)
            .with_demand_id("cow"),
        PassiveDemand::ranching("MelvorBase:Chicken", Some("MelvorBase:Egg".to_string()), 0)
            .with_demand_id("chicken_20h")
            .with_duration_hours(20.0),
    ];
    let wave_plan = partition_passive_slots(
        &wave_cat,
        &wave_prof,
        &wave_demands,
        &AfkSchedule::Continuous,
        false,
    );
    assert!(
        (wave_plan.estimated_passive_wall_hours - 20.0).abs() < 1e-6,
        "independent Land2 (20h) must run concurrently with Land1 Wave0+Wave1 (~8h), got est {}",
        wave_plan.estimated_passive_wall_hours
    );
    let mut rng_w = Xoshiro256PlusPlus::seed_from_u64(703);
    let wave_out = simulate_passive_trial(&wave_cat, &wave_prof, &wave_plan, &mut rng_w);
    assert!(
        (wave_out.passive_wall_hours - 20.0).abs() < 1e-6,
        "independent Ranching lands must not serialize across waves: got {}",
        wave_out.passive_wall_hours
    );
}

#[test]
fn test_finite_stock_exhaustion_grain_mill_and_ranching() {
    // 1. Grain Mill finite bank stock exhaustion under 24h AFK schedule:
    //    20 Wheat in bank = 2 crafts of Flour (100 Flour in 10 min = 1/6 h).
    //    Must halt at 1/6 h with warning, NOT jump to t=24.0h or charge refill overhead!
    let f_cat = base_farming_catalog();
    let mut f_prof = PlayerProfile::default();
    f_prof.set_shop_purchase("MelvorBase:GrainMill", 1);
    f_prof.owned_pool.set_bank_quantity("MelvorBase:Wheat", 20);

    let gm_plan = partition_passive_slots(
        &f_cat,
        &f_prof,
        &[PassiveDemand::grain_mill("MelvorBase:Flour", 500).with_assume_infinite_inputs(false)],
        &AfkSchedule::SingleWindow {
            hours: 24.0,
            offline_cap_hours: None,
        },
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(801);
    let gm_out = simulate_passive_trial(&f_cat, &f_prof, &gm_plan, &mut rng);
    assert_eq!(gm_out.products.get("MelvorBase:Flour").copied(), Some(100));
    assert!(
        (gm_out.passive_wall_hours - (10.0 / 60.0)).abs() < 1e-6,
        "Grain Mill must halt cleanly at 1/6 h without advancing to 24h check-in, got {}",
        gm_out.passive_wall_hours
    );
    assert_eq!(gm_out.active_overhead_hours, 0.0);
    assert!(!gm_out.warnings.is_empty());

    // 2. Ranching finite feed exhaustion: 0 Grain in bank, long lifespan, target=5000 Eggs (no duration cap):
    //    Starves from hunger=1.0 -> 0.0 over 10h and halts cleanly around 10h (NOT 100_000h!) with warning!
    let mut r_cat = base_ranching_catalog();
    r_cat
        .ranching_animals
        .get_mut("MelvorBase:Chicken")
        .unwrap()
        .lifespan_interval = 360_000_000.0; // 100h
    let mut r_prof = PlayerProfile::default();
    r_prof
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land1".to_string());
    r_prof.ranching.enclosures.insert(
        "MelvorBase:Land1".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:ChickenCoopSmall".to_string(),
            active_upgrades: ["MelvorBase:PerfectSupport".to_string()]
                .into_iter()
                .collect(),
            animals: Vec::new(),
            auto_buy_animals: ["MelvorBase:Chicken".to_string()].into_iter().collect(),
        },
    );
    let r_plan = partition_passive_slots(
        &r_cat,
        &r_prof,
        &[PassiveDemand::ranching(
            "MelvorBase:Chicken",
            Some("MelvorBase:Egg".to_string()),
            5000,
        )
        .with_assume_infinite_inputs(false)],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(802);
    let r_out = simulate_passive_trial(&r_cat, &r_prof, &r_plan, &mut rng);
    assert!(
        r_out.passive_wall_hours < 20.0,
        "starved Ranching must halt cleanly instead of spinning to 100,000h: got {}",
        r_out.passive_wall_hours
    );
    assert!(!r_out.warnings.is_empty());

    // 3. Ranching enclosure repair stock validation (`assume_infinite_inputs = false`, 0 NormalLog in bank):
    //    Without PerfectSupport and 0 NormalLog, repair MUST NOT occur or consume phantom NormalLog!
    let mut rep_cat = base_ranching_catalog();
    rep_cat
        .ranching_animals
        .get_mut("MelvorBase:Chicken")
        .unwrap()
        .eats
        .clear();
    let mut rep_prof = PlayerProfile::default();
    rep_prof
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land1".to_string());
    rep_prof.ranching.enclosures.insert(
        "MelvorBase:Land1".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:ChickenCoopSmall".to_string(),
            active_upgrades: BTreeSet::new(),
            animals: Vec::new(),
            auto_buy_animals: ["MelvorBase:Chicken".to_string()].into_iter().collect(),
        },
    );
    let rep_plan = partition_passive_slots(
        &rep_cat,
        &rep_prof,
        &[PassiveDemand::ranching(
            "MelvorBase:Chicken",
            Some("MelvorBase:Egg".to_string()),
            100_000,
        )
        .with_assume_infinite_inputs(false)],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(803);
    let rep_out = simulate_passive_trial(&rep_cat, &rep_prof, &rep_plan, &mut rng);
    assert_eq!(
        rep_out
            .ingredients_consumed
            .get("MelvorBase:NormalLog")
            .copied()
            .unwrap_or(0),
        0,
        "finite stock with 0 NormalLog must NOT repair enclosure"
    );
    assert!(
        rep_out.passive_wall_hours <= 105.0,
        "unrepairable broken enclosure must halt cleanly around t=100h, got {}",
        rep_out.passive_wall_hours
    );
    assert!(!rep_out.warnings.is_empty());
}

#[test]
fn test_minimax_unreserved_plots_and_infinite_row_slack() {
    let mut catalog = base_farming_catalog();

    // Add a BonusesWhenGrown recipe in Allotments (0 harvestable yield -> f64::INFINITY row when target_quantity > 0!)
    catalog.farming_recipes.insert(
        "MelvorBase:Marigold".to_string(),
        FarmingRecipe {
            id: "MelvorBase:Marigold".to_string(),
            display_name: "Marigold".to_string(),
            icon: String::new(),
            category: "MelvorBase:Allotments".to_string(),
            base_experience: 10.0,
            base_interval: 86_400_000.0,
            product: ItemQty {
                item_id: "MelvorBase:Potato".to_string(),
                quantity: 0,
            },
            ingredients: CostBundle::default(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: Vec::new(),
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 172_800_000.0,
            bonuses_when_grown: Some(ModifierBundle::default()),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
        },
    );

    // 1. Unreserved plots after manual override:
    //    Allotment1 is automated (FarmhandI), Allotment2..6 are manual.
    //    Demand 0 pins 1 plot via slot_override (claiming automated Allotment1).
    //    Demands 1 (Potato, 4h/2h) & 2 (Onion, 2h) must be partitioned using the remaining 5 MANUAL plots
    //    under SingleWindow(24h), NOT assuming Allotment1's automation!
    let mut profile = PlayerProfile::default();
    profile.set_shop_purchase("MelvorBase:FarmhandI", 1);
    for i in 1..=6 {
        let pid = format!("MelvorBase:Allotment{i}");
        profile.farming.unlocked_plots.insert(pid.clone());
        if i == 1 {
            profile.farming.plot_assignments.insert(
                pid,
                FarmingPlotAssignment {
                    auto_plant: true,
                    auto_harvest: true,
                    ..FarmingPlotAssignment::default()
                },
            );
        }
    }

    let demands = vec![
        PassiveDemand::farming("MelvorBase:Cabbage", 50)
            .with_demand_id("pinned_auto")
            .with_slot_override(1),
        PassiveDemand::farming("MelvorBase:Potato", 200).with_demand_id("potato_manual"),
        PassiveDemand::farming("MelvorBase:Onion", 50).with_demand_id("onion_manual"),
    ];
    let plan = partition_passive_slots(
        &catalog,
        &profile,
        &demands,
        &AfkSchedule::SingleWindow {
            hours: 24.0,
            offline_cap_hours: None,
        },
        false,
    );
    // Pinned demand got Allotment1 (automated); remaining 5 manual plots split (4, 1) so Potato finishes in 24h (4*50=200)
    // and Onion finishes in 24h (1*50=50) -> estimated_passive_wall_hours == 24.0h!
    assert_eq!(
        plan.allocation_for("pinned_auto")
            .unwrap()
            .assigned_slots
            .len(),
        1
    );
    assert!(
        plan.allocation_for("pinned_auto").unwrap().assigned_slots[0].auto_harvest,
        "manual slot_override must claim top automated Allotment1"
    );
    assert_eq!(
        plan.allocation_for("potato_manual")
            .unwrap()
            .assigned_slots
            .len(),
        4
    );
    assert_eq!(
        plan.allocation_for("onion_manual")
            .unwrap()
            .assigned_slots
            .len(),
        1
    );
    assert!((plan.estimated_passive_wall_hours - 24.0).abs() < 1e-6);

    // 2. Slack distribution skips f64::INFINITY rows:
    //    Demand A (BonusesWhenGrown Marigold with target_quantity=100 -> unsatisfiable/0-yield -> f64::INFINITY?
    //    Wait: also test a zero-yield crop with `bonuses_when_grown: None` and impossible growth vs finite Potato!)
    //    Inject a crop whose interval exceeds MAX_PASSIVE_WALL_HOURS so its row is all f64::INFINITY:
    catalog.farming_recipes.insert(
        "MelvorBase:ImpossibleCrop".to_string(),
        FarmingRecipe {
            id: "MelvorBase:ImpossibleCrop".to_string(),
            display_name: "Impossible Crop".to_string(),
            icon: String::new(),
            category: "MelvorBase:Allotments".to_string(),
            base_experience: 1.0,
            base_interval: 500_000.0 * 3_600_000.0, // > MAX_PASSIVE_WALL_HOURS -> f64::INFINITY
            product: ItemQty {
                item_id: "MelvorBase:Potato".to_string(),
                quantity: 1,
            },
            ingredients: CostBundle::default(),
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
    let slack_demands = vec![
        PassiveDemand::farming("MelvorBase:ImpossibleCrop", 10).with_demand_id("impossible"),
        PassiveDemand::farming("MelvorBase:Potato", 200).with_demand_id("finite_potato"),
    ];
    let slack_plan = partition_passive_slots(
        &catalog,
        &profile,
        &slack_demands,
        &AfkSchedule::Continuous,
        false,
    );
    assert_eq!(
        slack_plan
            .allocation_for("impossible")
            .unwrap()
            .assigned_slots
            .len(),
        1,
        "unsatisfiable f64::INFINITY row must NOT steal slack plots"
    );
    assert_eq!(
        slack_plan
            .allocation_for("finite_potato")
            .unwrap()
            .assigned_slots
            .len(),
        5,
        "all remaining slack plots must go to finite demands"
    );
}

static LIVE_CATALOG: OnceLock<Option<(TempDir, ExtractedBundle, GameCatalog)>> = OnceLock::new();

fn live_catalog() -> Option<&'static GameCatalog> {
    LIVE_CATALOG
        .get_or_init(|| {
            let install = detect_melvor_install(None).ok()?;
            let dir = TempDir::new().ok()?;
            let bundle = extract_game_bundle(&install, dir.path()).ok()?;
            let cat = load_catalog(&bundle).ok()?;
            Some((dir, bundle, cat))
        })
        .as_ref()
        .map(|(_, _, cat)| cat)
}

#[test]
fn test_live_catalog_passive_farming_grain_mill_and_ranching_smoke() {
    let Some(catalog) = live_catalog() else {
        return;
    };

    // Tier-1 exclusion invariant: Distillery must never exist in live catalog
    assert!(
        !catalog
            .farming_categories
            .contains_key("MelvorBase:Distillery")
    );
    assert_eq!(catalog.farming_plots.len(), 47);
    assert_eq!(catalog.farming_recipes.len(), 49);
    assert_eq!(catalog.grain_mill_recipes.len(), 6);
    assert_eq!(catalog.ranching_lands.len(), 15);
    assert_eq!(catalog.ranching_enclosures.len(), 53);
    assert_eq!(catalog.ranching_animals.len(), 20);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Farming", 99);
    profile.set_skill_level("MelvorBase:Ranching", 99);
    profile.set_shop_purchase("MelvorBase:FarmhandI", 1);
    profile.set_shop_purchase("MelvorBase:FarmhandIV", 1);
    profile.set_shop_purchase("MelvorBase:SprinklersI", 1);
    profile.set_shop_purchase("MelvorBase:GrainMill", 1);

    // Unlock 4 Allotment plots, 1 Orchard plot, 2 Ranching lands (ChickenCoopV + CowSheepEnclosureVI)
    for pid in [
        "MelvorBase:Allotment1",
        "MelvorBase:Allotment2",
        "MelvorBase:Allotment3",
        "MelvorBase:Allotment4",
        "MelvorBase:Orchard1",
    ] {
        profile.farming.unlocked_plots.insert(pid.to_string());
        profile.farming.plot_assignments.insert(
            pid.to_string(),
            FarmingPlotAssignment {
                recipe_id: None,
                providing_bonuses: false,
                compost_item_id: Some("MelvorBase:Compost".to_string()),
                auto_plant: true,
                auto_harvest: true,
                auto_compost: true,
                auto_water: true,
                ..FarmingPlotAssignment::default()
            },
        );
    }

    for (land, enc, animal) in [
        (
            "MelvorBase:Land1",
            "MelvorBase:ChickenCoopV",
            "MelvorBase:Chicken",
        ),
        (
            "MelvorBase:Land2",
            "MelvorBase:CowSheepEnclosureVI",
            "MelvorBase:Cow",
        ),
    ] {
        profile.ranching.unlocked_lands.insert(land.to_string());
        profile.ranching.enclosures.insert(
            land.to_string(),
            RanchingEnclosureAssignment {
                enclosure_id: enc.to_string(),
                active_upgrades: ["MelvorBase:AshenEnclosureSupport".to_string()]
                    .into_iter()
                    .collect(),
                animals: Vec::new(),
                auto_buy_animals: [animal.to_string()].into_iter().collect(),
            },
        );
    }

    // Check first available Orchard recipe ID dynamically from live catalog
    let orchard_recipe_id = catalog
        .farming_recipes
        .values()
        .find(|r| r.category == "MelvorBase:Orchard" && r.regrows > 0)
        .expect("live regrowing orchard recipe")
        .id
        .clone();

    let demands = vec![
        PassiveDemand::farming("MelvorBase:Potato", 200).with_demand_id("potato"),
        PassiveDemand::farming("MelvorBase:Onion", 200).with_demand_id("onion"),
        PassiveDemand::farming(&orchard_recipe_id, 400).with_demand_id("orchard"),
        PassiveDemand::grain_mill("MelvorBase:Flour", 500).with_demand_id("flour"),
        PassiveDemand::ranching(
            "MelvorBase:Chicken",
            Some("MelvorBase:Egg".to_string()),
            100,
        )
        .with_demand_id("eggs"),
        PassiveDemand::ranching("MelvorBase:Cow", Some("MelvorBase:Milk".to_string()), 100)
            .with_demand_id("milk"),
    ];

    let plan = partition_passive_slots(
        catalog,
        &profile,
        &demands,
        &AfkSchedule::Repeating(vec![6.0, 6.0, 12.0]),
        false,
    );
    assert!(
        plan.warnings.is_empty(),
        "unexpected live plan warnings: {:?}",
        plan.warnings
    );
    assert_eq!(plan.allocations.len(), 6);
    assert!(
        plan.allocation_for("potato").unwrap().assigned_slots.len()
            + plan.allocation_for("onion").unwrap().assigned_slots.len()
            == 4
    );

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(9001);
    let out = simulate_passive_trial(catalog, &profile, &plan, &mut rng);

    assert!(out.passive_wall_hours > 0.0);
    assert!(out.products.get("MelvorBase:Potato").copied().unwrap_or(0) >= 200);
    assert!(out.products.get("MelvorBase:Onion").copied().unwrap_or(0) >= 200);
    assert!(out.products.get("MelvorBase:Flour").copied().unwrap_or(0) >= 500);
    assert!(out.products.get("MelvorBase:Egg").copied().unwrap_or(0) >= 100);
    assert!(out.products.get("MelvorBase:Milk").copied().unwrap_or(0) >= 100);
    assert!(
        out.byproducts
            .get("MelvorBase:Feathers")
            .copied()
            .unwrap_or(0)
            > 0
    );
    assert!(
        out.ingredients_consumed
            .get("MelvorBase:Grain")
            .copied()
            .unwrap_or(0)
            > 0
    );
    assert!(
        out.automation_items_consumed
            .get("MelvorBase:Wine")
            .copied()
            .unwrap_or(0)
            > 0
    );
    assert!(out.direct_gp_cost > 0);
    assert!(
        out.xp_by_skill
            .get("MelvorBase:Farming")
            .copied()
            .unwrap_or(0.0)
            > 0.0
    );
    assert!(
        out.xp_by_skill
            .get("MelvorBase:Ranching")
            .copied()
            .unwrap_or(0.0)
            > 0.0
    );

    // Ensure BTreeMap fields are populated cleanly without NaN
    let _: &BTreeMap<String, f64> = &out.xp_by_skill;
    for (skill, &xp) in &out.xp_by_skill {
        assert!(xp.is_finite() && xp >= 0.0, "invalid XP for {skill}: {xp}");
    }
}

// =========================================================================
// Wave C1 Regression Tests (C1, H1, H2, H3, H5, M1-M5, Shard 7 H6, L1-L3)
// =========================================================================

fn make_passive_consumable_item(
    id: &str,
    name: &str,
    fits_in_slot: &str,
    mods: Vec<ComponentModifier>,
    consumes_on: Vec<mi2_data::TypedData>,
) -> Item {
    let mut item = make_item(id, name, 25);
    item.capabilities.toolbelt = Some(mi2_data::ToolbeltCapability {
        fits_in_slot: fits_in_slot.to_string(),
        requirements: Vec::new(),
        bonuses: if mods.is_empty() {
            None
        } else {
            Some(ModifierBundle {
                component: mods,
                ..ModifierBundle::default()
            })
        },
        can_equip_quantity: true,
        consumes_on,
    });
    item
}

#[test]
fn test_wave_c1_ranching_gain_experience_and_action_gain_item_consumables() {
    use mi2_data::TypedData;
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};

    let mut catalog = base_ranching_catalog();
    // Make Chicken deterministic: requires_pets = true, single StandardHen variant (no ChonkyHen variance),
    // base_variant = StandardHen so tick 1 & tick 2 are identical baseline except for consumables!
    {
        let chicken = catalog
            .ranching_animals
            .get_mut("MelvorBase:Chicken")
            .unwrap();
        chicken.requires_pets = true;
        chicken.base_variant = Some("MelvorBase:StandardHen".to_string());
        chicken.variants = vec![RanchingVariantRef {
            variant_id: "MelvorBase:StandardHen".to_string(),
            weight: 1.0,
        }];
        chicken.base_variant_interval = 36_000_000.0;
        chicken.lifespan_interval = 72_000_000.0;
        chicken.pack_satisfaction_bonuses.clear();
        chicken.treats.clear();
    }
    // Single-animal coop so counts are exact
    catalog
        .ranching_enclosures
        .get_mut("MelvorBase:ChickenCoopSmall")
        .unwrap()
        .animal_limit = 1;

    // 1. Ranching Potion consuming on GainExperience (+100% Ranching XP)
    catalog.items.insert(
        "MelvorBase:TestRanchingPotion".to_string(),
        make_passive_consumable_item(
            "MelvorBase:TestRanchingPotion",
            "Test Ranching Potion",
            "MelvorBase:RanchingPotion",
            vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:Experience".to_string(),
                    name: "PercentXPGained".to_string(),
                },
                value: 1.0,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Ranching", "Component": "Experience" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            vec![TypedData {
                kind: "MelvorBase:GainExperience".to_string(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:Ranching", "Component": "Skill" },
                    "Chance": 1.0
                }),
            }],
        ),
    );

    // 2. Repair Kit consuming on ActionGainItem (+100% Ranching Product Quantity)
    catalog.items.insert(
        "MelvorBase:TestRepairKit".to_string(),
        make_passive_consumable_item(
            "MelvorBase:TestRepairKit",
            "Test Repair Kit",
            "MelvorBase:RanchingUtility",
            vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:RanchingAction".to_string(),
                    name: "PercentProductQuantity".to_string(),
                },
                value: 1.0,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Ranching", "Component": "Passive" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            vec![TypedData {
                kind: "MelvorBase:ActionGainItem".to_string(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:Ranching", "Component": "Passive" },
                    "Chance": 1.0
                }),
            }],
        ),
    );

    let make_profile =
        |pot_mode: DepletionMode, pot_qty: u64, kit_mode: DepletionMode, kit_qty: u64| {
            let mut p = PlayerProfile::default();
            p.ranching
                .unlocked_lands
                .insert("MelvorBase:Land1".to_string());
            p.ranching.enclosures.insert(
                "MelvorBase:Land1".to_string(),
                RanchingEnclosureAssignment {
                    enclosure_id: "MelvorBase:ChickenCoopSmall".to_string(),
                    active_upgrades: ["MelvorBase:PerfectSupport".to_string()]
                        .into_iter()
                        .collect(),
                    animals: Vec::new(),
                    auto_buy_animals: ["MelvorBase:Chicken".to_string()].into_iter().collect(),
                },
            );
            let mut lo = SkillLoadout {
                potion: Some(ConsumableSlotConfig {
                    item_id: "MelvorBase:TestRanchingPotion".to_string(),
                    depletion_mode: pot_mode,
                    quantity_override: Some(pot_qty),
                    enabled: true,
                }),
                ..SkillLoadout::default()
            };
            lo.extra_consumables.insert(
                "MelvorBase:RanchingUtility".to_string(),
                ConsumableSlotConfig {
                    item_id: "MelvorBase:TestRepairKit".to_string(),
                    depletion_mode: kit_mode,
                    quantity_override: Some(kit_qty),
                    enabled: true,
                },
            );
            p.skill_loadouts
                .insert("MelvorBase:Ranching".to_string(), lo);
            p
        };

    // 3 potion charges: (1) AddNewAnimal XP, (2) first Pet() +10 XP, (3) Product tick 1 GrantRewards() XP -> depletes!
    // 2 repair kit charges: Product tick 1 adds Egg + Feathers (2 distinct items > 0) -> depletes!
    let demand =
        PassiveDemand::ranching("MelvorBase:Chicken", Some("MelvorBase:Egg".to_string()), 0)
            .with_duration_hours(2.5)
            .with_demand_id("c1_ranch");

    let dep_profile = make_profile(DepletionMode::Deplete, 3, DepletionMode::Deplete, 2);
    let plan_dep = partition_passive_slots(
        &catalog,
        &dep_profile,
        std::slice::from_ref(&demand),
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng_dep = Xoshiro256PlusPlus::seed_from_u64(42);
    let out_dep = simulate_passive_trial(&catalog, &dep_profile, &plan_dep, &mut rng_dep);

    let inf_profile = make_profile(DepletionMode::Infinite, 100, DepletionMode::Infinite, 100);
    let plan_inf = partition_passive_slots(
        &catalog,
        &inf_profile,
        std::slice::from_ref(&demand),
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng_inf = Xoshiro256PlusPlus::seed_from_u64(42);
    let out_inf = simulate_passive_trial(&catalog, &inf_profile, &plan_inf, &mut rng_inf);

    // Exact consumption counts:
    assert_eq!(
        out_dep
            .consumables_consumed
            .get("MelvorBase:TestRanchingPotion")
            .copied()
            .unwrap_or(0),
        3,
        "GainExperience must fire on AddNewAnimal, first Pet(), and tick 1 GrantRewards()"
    );
    assert_eq!(
        out_dep
            .consumables_consumed
            .get("MelvorBase:TestRepairKit")
            .copied()
            .unwrap_or(0),
        2,
        "ActionGainItem must fire once per distinct product item (Egg + Feathers = 2) on tick 1"
    );
    // Infinite baseline consumes 4 potion charges (spawn + pet + tick 1 + tick 2) and 4 repair kit charges (2 ticks * 2 items)
    assert_eq!(
        out_inf
            .consumables_consumed
            .get("MelvorBase:TestRanchingPotion")
            .copied()
            .unwrap_or(0),
        4
    );
    assert_eq!(
        out_inf
            .consumables_consumed
            .get("MelvorBase:TestRepairKit")
            .copied()
            .unwrap_or(0),
        4
    );

    // Immediate rebuild after tick 1 depletion means tick 2 gets UNBUFFED XP and UNBUFFED Eggs/Feathers!
    let dep_xp = out_dep
        .xp_by_skill
        .get("MelvorBase:Ranching")
        .copied()
        .unwrap_or(0.0);
    let inf_xp = out_inf
        .xp_by_skill
        .get("MelvorBase:Ranching")
        .copied()
        .unwrap_or(0.0);
    assert!(
        dep_xp < inf_xp - 5.0,
        "Depleted Ranching potion must immediately rebuild XP stats for tick 2 (dep={dep_xp}, inf={inf_xp})"
    );
    let dep_eggs = out_dep.products.get("MelvorBase:Egg").copied().unwrap_or(0);
    let inf_eggs = out_inf.products.get("MelvorBase:Egg").copied().unwrap_or(0);
    assert!(
        dep_eggs < inf_eggs,
        "Depleted ActionGainItem RepairKit must immediately rebuild product qty for tick 2 (dep={dep_eggs}, inf={inf_eggs})"
    );
}

#[test]
fn test_wave_c1_farming_initial_plant_and_batch_harvest_immediate_rebuild() {
    use mi2_data::TypedData;
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};

    let mut catalog = base_farming_catalog();

    // H1 potion: consumes on FarmingRecipePlanted, grants +100% PercentProductQuantity
    catalog.items.insert(
        "MelvorBase:TestPlantPotion".to_string(),
        make_passive_consumable_item(
            "MelvorBase:TestPlantPotion",
            "Test Plant Potion",
            "MelvorBase:FarmingPotion",
            vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:FarmingAction".to_string(),
                    name: "PercentProductQuantity".to_string(),
                },
                value: 1.0,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            vec![TypedData {
                kind: "MelvorBase:FarmingRecipePlanted".to_string(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" },
                    "Chance": 1.0
                }),
            }],
        ),
    );

    // H2 potion: consumes on FarmingRecipeGrown, grants +100% PercentProductQuantity AND +100% Farming XP
    catalog.items.insert(
        "MelvorBase:TestGrownPotion".to_string(),
        make_passive_consumable_item(
            "MelvorBase:TestGrownPotion",
            "Test Grown Potion",
            "MelvorBase:FarmingPotion",
            vec![
                ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:FarmingAction".to_string(),
                        name: "PercentProductQuantity".to_string(),
                    },
                    value: 1.0,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" }
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
                ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Experience".to_string(),
                        name: "PercentXPGained".to_string(),
                    },
                    value: 1.0,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Farming", "Component": "Experience" }
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
            ],
            vec![TypedData {
                kind: "MelvorBase:FarmingRecipeGrown".to_string(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" },
                    "Chance": 1.0
                }),
            }],
        ),
    );

    // --- H1: 1 plot, 1-charge RecipePlanted potion depletes on initial plant of plot 0 ---
    let mut profile_h1 = PlayerProfile::default();
    profile_h1
        .farming
        .unlocked_plots
        .insert("MelvorBase:Allotment1".to_string());
    profile_h1.farming.default_water_plots = false;
    let lo_h1 = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:TestPlantPotion".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(1),
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    profile_h1
        .skill_loadouts
        .insert("MelvorBase:Farming".to_string(), lo_h1);

    let demand_h1 = PassiveDemand::farming("MelvorBase:Potato", 0)
        .with_duration_hours(2.5)
        .with_demand_id("h1_potato");
    let plan_h1 = partition_passive_slots(
        &catalog,
        &profile_h1,
        &[demand_h1],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng_h1 = Xoshiro256PlusPlus::seed_from_u64(1);
    let out_h1 = simulate_passive_trial(&catalog, &profile_h1, &plan_h1, &mut rng_h1);
    assert_eq!(
        out_h1
            .consumables_consumed
            .get("MelvorBase:TestPlantPotion")
            .copied()
            .unwrap_or(0),
        1
    );
    // Base Potato product = 50; because plot 0 depleted on initial planting, its own init_stats MUST rebuild to 50 (not stale 100)!
    assert_eq!(
        out_h1
            .products
            .get("MelvorBase:Potato")
            .copied()
            .unwrap_or(0),
        50,
        "H1: plot 0 must rebuild its own init_stats immediately when initial planting depletes a potion"
    );

    // --- H2: 2 plots maturing at identical t=2h with 1-charge RecipeGrown potion ---
    let mut profile_h2 = PlayerProfile::default();
    profile_h2
        .farming
        .unlocked_plots
        .insert("MelvorBase:Allotment1".to_string());
    profile_h2
        .farming
        .unlocked_plots
        .insert("MelvorBase:Allotment2".to_string());
    profile_h2.farming.default_water_plots = false;
    let lo_h2 = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:TestGrownPotion".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(1),
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    profile_h2
        .skill_loadouts
        .insert("MelvorBase:Farming".to_string(), lo_h2);

    let demand_h2 = PassiveDemand::farming("MelvorBase:Potato", 0)
        .with_duration_hours(2.5)
        .with_demand_id("h2_potato");
    let plan_h2 = partition_passive_slots(
        &catalog,
        &profile_h2,
        &[demand_h2],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng_h2 = Xoshiro256PlusPlus::seed_from_u64(2);
    let out_h2 = simulate_passive_trial(&catalog, &profile_h2, &plan_h2, &mut rng_h2);
    assert_eq!(
        out_h2
            .consumables_consumed
            .get("MelvorBase:TestGrownPotion")
            .copied()
            .unwrap_or(0),
        1
    );
    // Plot 0 snapshotted 100 product in GrownState before RecipeGrown fired, then depleted ->
    // Plot 0 harvest XP immediately rebuilt to unbuffed 40, and Plot 1 (same batch timestamp!)
    // immediately rebuilt to unbuffed 50 product + 40 XP! Total: 150 Potato, 80 XP.
    assert_eq!(
        out_h2
            .products
            .get("MelvorBase:Potato")
            .copied()
            .unwrap_or(0),
        150,
        "H2: batch harvest depletion on plot 0 must immediately rebuild plot 1 in the same batch (100 + 50 = 150)"
    );
    let h2_xp = out_h2
        .xp_by_skill
        .get("MelvorBase:Farming")
        .copied()
        .unwrap_or(0.0);
    assert!(
        (h2_xp - 80.0).abs() < 1e-6,
        "H2: batch harvest depletion on RecipeGrown must immediately rebuild live harvest XP for both plots (expected 80, got {h2_xp})"
    );
}

#[test]
fn test_wave_c1_ranching_animal_fed_unconditional_grazing_and_starving() {
    use mi2_data::TypedData;
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};

    let mut catalog = base_ranching_catalog();
    // Grazing Sheep with EMPTY eats!
    catalog.ranching_animals.insert(
        "MelvorBase:GrazingSheep".to_string(),
        RanchingAnimal {
            id: "MelvorBase:GrazingSheep".to_string(),
            display_name: "Grazing Sheep".to_string(),
            display_name_plural: Some("Grazing Sheep".to_string()),
            icon: String::new(),
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 36_000_000.0,
            lifespan_interval: 72_000_000.0,
            product_interval: 3_600_000.0,
            base_variant: Some("MelvorBase:StandardHen".to_string()),
            variants: vec![RanchingVariantRef {
                variant_id: "MelvorBase:StandardHen".to_string(),
                weight: 1.0,
            }],
            products: vec![ItemQty {
                item_id: "MelvorBase:Wool".to_string(),
                quantity: 10,
            }],
            eats: Vec::new(),
            treats: Vec::new(),
            requires_pets: false,
            pack_satisfaction_bonuses: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );
    catalog.ranching_enclosures.insert(
        "MelvorBase:SheepPen1".to_string(),
        RanchingEnclosure {
            id: "MelvorBase:SheepPen1".to_string(),
            display_name: "Sheep Pen".to_string(),
            icon: String::new(),
            animals: vec![
                "MelvorBase:GrazingSheep".to_string(),
                "MelvorBase:Chicken".to_string(),
            ],
            animal_limit: 1,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );
    // Deterministic Chicken
    {
        let ch = catalog
            .ranching_animals
            .get_mut("MelvorBase:Chicken")
            .unwrap();
        ch.base_variant = Some("MelvorBase:StandardHen".to_string());
        ch.variants = vec![RanchingVariantRef {
            variant_id: "MelvorBase:StandardHen".to_string(),
            weight: 1.0,
        }];
        ch.lifespan_interval = 72_000_000.0;
        ch.treats.clear();
    }

    // GiantHoneycomb: consumes on RanchingAnimalFed (+100% product quantity)
    catalog.items.insert(
        "MelvorBase:GiantHoneycomb".to_string(),
        make_passive_consumable_item(
            "MelvorBase:GiantHoneycomb",
            "Giant Honeycomb",
            "MelvorBase:RanchingUtility",
            vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:RanchingAction".to_string(),
                    name: "PercentProductQuantity".to_string(),
                },
                value: 1.0,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Ranching", "Component": "Passive" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            vec![TypedData {
                kind: "MelvorBase:RanchingAnimalFed".to_string(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:Ranching", "Component": "Passive" },
                    "Chance": 1.0
                }),
            }],
        ),
    );

    let make_p = |qty: u64, mode: DepletionMode| {
        let mut p = PlayerProfile::default();
        p.ranching
            .unlocked_lands
            .insert("MelvorBase:Land1".to_string());
        p.ranching.enclosures.insert(
            "MelvorBase:Land1".to_string(),
            RanchingEnclosureAssignment {
                enclosure_id: "MelvorBase:SheepPen1".to_string(),
                active_upgrades: ["MelvorBase:PerfectSupport".to_string()]
                    .into_iter()
                    .collect(),
                animals: Vec::new(),
                auto_buy_animals: [
                    "MelvorBase:GrazingSheep".to_string(),
                    "MelvorBase:Chicken".to_string(),
                ]
                .into_iter()
                .collect(),
            },
        );
        let mut lo = SkillLoadout::default();
        lo.extra_consumables.insert(
            "MelvorBase:RanchingUtility".to_string(),
            ConsumableSlotConfig {
                item_id: "MelvorBase:GiantHoneycomb".to_string(),
                depletion_mode: mode,
                quantity_override: Some(qty),
                enabled: true,
            },
        );
        p.skill_loadouts
            .insert("MelvorBase:Ranching".to_string(), lo);
        p
    };

    // Case 1: Grazing Sheep (empty eats) fires RanchingAnimalFed on tick 1, depletes 1 charge, and rebuilds stats!
    let demand_sheep = PassiveDemand::ranching(
        "MelvorBase:GrazingSheep",
        Some("MelvorBase:Wool".to_string()),
        0,
    )
    .with_duration_hours(3.5)
    .with_demand_id("grazing");
    let p_dep = make_p(1, DepletionMode::Deplete);
    let plan_dep = partition_passive_slots(
        &catalog,
        &p_dep,
        std::slice::from_ref(&demand_sheep),
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng1 = Xoshiro256PlusPlus::seed_from_u64(11);
    let out_dep = simulate_passive_trial(&catalog, &p_dep, &plan_dep, &mut rng1);
    assert_eq!(
        out_dep
            .consumables_consumed
            .get("MelvorBase:GiantHoneycomb")
            .copied()
            .unwrap_or(0),
        1,
        "H3: RanchingAnimalFed must fire unconditionally for grazing animals with empty eats"
    );

    let p_inf = make_p(100, DepletionMode::Infinite);
    let plan_inf = partition_passive_slots(
        &catalog,
        &p_inf,
        std::slice::from_ref(&demand_sheep),
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng2 = Xoshiro256PlusPlus::seed_from_u64(11);
    let out_inf = simulate_passive_trial(&catalog, &p_inf, &plan_inf, &mut rng2);
    assert!(
        out_dep
            .products
            .get("MelvorBase:Wool")
            .copied()
            .unwrap_or(0)
            < out_inf
                .products
                .get("MelvorBase:Wool")
                .copied()
                .unwrap_or(0),
        "H3: depleting GiantHoneycomb on grazing food tick must immediately rebuild Ranching stats"
    );

    // Case 2: Starving Chicken with finite stock = 0 Grain still fires RanchingAnimalFed!
    let mut demand_starve =
        PassiveDemand::ranching("MelvorBase:Chicken", Some("MelvorBase:Egg".to_string()), 0)
            .with_duration_hours(2.5)
            .with_demand_id("starving");
    demand_starve.assume_infinite_inputs = false;
    let p_starve = make_p(2, DepletionMode::Deplete);
    let plan_starve = partition_passive_slots(
        &catalog,
        &p_starve,
        &[demand_starve],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng3 = Xoshiro256PlusPlus::seed_from_u64(12);
    let out_starve = simulate_passive_trial(&catalog, &p_starve, &plan_starve, &mut rng3);
    assert_eq!(
        out_starve
            .consumables_consumed
            .get("MelvorBase:GiantHoneycomb")
            .copied()
            .unwrap_or(0),
        2,
        "H3: RanchingAnimalFed must still fire when finite feed consumption fails"
    );
    assert_eq!(
        out_starve
            .ingredients_consumed
            .get("MelvorBase:Grain")
            .copied()
            .unwrap_or(0),
        0
    );
}

#[test]
fn test_wave_c1_shared_bank_and_consumable_stocks_across_allocations() {
    use mi2_data::TypedData;
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};

    let mut catalog = base_farming_catalog();
    catalog.items.insert(
        "MelvorBase:SharedHarvestPotion".to_string(),
        make_passive_consumable_item(
            "MelvorBase:SharedHarvestPotion",
            "Shared Harvest Potion",
            "MelvorBase:FarmingPotion",
            vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:FarmingAction".to_string(),
                    name: "PercentProductQuantity".to_string(),
                },
                value: 0.5,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            vec![TypedData {
                kind: "MelvorBase:FarmingRecipeHarvested".to_string(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" },
                    "Chance": 1.0
                }),
            }],
        ),
    );

    let mut profile = PlayerProfile::default();
    profile
        .shop_purchases
        .insert("MelvorBase:GrainMill".to_string(), 1);
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:Allotment1".to_string());
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:Allotment2".to_string());
    profile.farming.default_compost_item = Some("MelvorBase:ProtectiveCompost".to_string());
    profile.farming.default_water_plots = false;
    // Strict finite shared stocks:
    // - Only 2 ProtectiveCompost across BOTH Potato & Onion allocations
    // - Only 2 SharedHarvestPotion charges across BOTH Potato & Onion allocations
    // - Only 30 Wheat across BOTH Grain Mill allocations (enough for 3 ticks = 150 Flour total, NOT 300!)
    profile
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:PotatoSeed".to_string(), 30);
    profile
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:OnionSeed".to_string(), 30);
    profile
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:ProtectiveCompost".to_string(), 2);
    profile
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:SharedHarvestPotion".to_string(), 2);
    profile
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:Wheat".to_string(), 30);

    let lo = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:SharedHarvestPotion".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: None,
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    profile
        .skill_loadouts
        .insert("MelvorBase:Farming".to_string(), lo);

    let mut d_potato = PassiveDemand::farming("MelvorBase:Potato", 200).with_demand_id("p1");
    d_potato.assume_infinite_inputs = false;
    let mut d_onion = PassiveDemand::farming("MelvorBase:Onion", 200).with_demand_id("p2");
    d_onion.assume_infinite_inputs = false;
    let mut d_mill1 = PassiveDemand::grain_mill("MelvorBase:Flour", 200).with_demand_id("m1");
    d_mill1.assume_infinite_inputs = false;
    let mut d_mill2 = PassiveDemand::grain_mill("MelvorBase:Flour", 200).with_demand_id("m2");
    d_mill2.assume_infinite_inputs = false;

    let plan = partition_passive_slots(
        &catalog,
        &profile,
        &[d_potato, d_onion, d_mill1, d_mill2],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(55);
    let out = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);

    assert!(
        out.compost_consumed
            .get("MelvorBase:ProtectiveCompost")
            .copied()
            .unwrap_or(0)
            <= 2,
        "H5: finite compost must never be double-spent across sibling Farming allocations (consumed={:?})",
        out.compost_consumed
    );
    assert!(
        out.consumables_consumed
            .get("MelvorBase:SharedHarvestPotion")
            .copied()
            .unwrap_or(0)
            <= 2,
        "H5: finite potion must never be double-spent across sibling Farming allocations (consumed={:?})",
        out.consumables_consumed
    );
    assert!(
        out.ingredients_consumed
            .get("MelvorBase:Wheat")
            .copied()
            .unwrap_or(0)
            <= 30,
        "H5: finite grain must never be double-spent across sequential Grain Mill allocations (consumed={:?})",
        out.ingredients_consumed
    );
    assert!(
        out.products.get("MelvorBase:Flour").copied().unwrap_or(0) <= 150,
        "H5: 30 Wheat can produce at most 150 Flour across both Grain Mill demands (got {:?})",
        out.products.get("MelvorBase:Flour")
    );
}

#[test]
fn test_wave_c1_grain_mill_checkin_topup_no_doubling_preservation_and_ranching_tiebreak() {
    let mut catalog = base_farming_catalog();
    // M1: 5 min/craft (12 crafts/hr), 10 Wheat/craft -> 50 Flour/craft.
    // Give +1490 max_stack (default 10? Wait: default hopper stack is 100 in passive.rs? Let's boost via FlatMaxItemStack!)
    // Actually check base max_stack = 100, add +1400 -> 1500 Wheat = 150 crafts = 12.5h hopper!
    catalog.items.insert(
        "MelvorBase:MillBooster".to_string(),
        make_passive_consumable_item(
            "MelvorBase:MillBooster",
            "Mill Booster",
            "MelvorBase:FarmingTool",
            vec![
                // L1 check: +100% DoublingChance & +100% PreservationChance MUST be ignored by Grain Mill!
                ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:FarmingAction".to_string(),
                        name: "DoublingChance".to_string(),
                    },
                    value: 1.0,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" }
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
                ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:FarmingAction".to_string(),
                        name: "PreservationChance".to_string(),
                    },
                    value: 1.0,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" }
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
                ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:FarmingGrainMill".to_string(),
                        name: "FlatMaxItemStack".to_string(),
                    },
                    value: 1400.0,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Farming", "Component": "GrainMill" }
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
            ],
            Vec::new(),
        ),
    );

    let mut profile = PlayerProfile::default();
    profile
        .shop_purchases
        .insert("MelvorBase:GrainMill".to_string(), 1);
    let mut lo = SkillLoadout::default();
    lo.toolbelt.insert(
        "MelvorBase:FarmingTool".to_string(),
        "MelvorBase:MillBooster".to_string(),
    );
    profile
        .skill_loadouts
        .insert("MelvorBase:Farming".to_string(), lo);

    // 162 crafts = 8,100 Flour = 13.5h total; hopper holds 1,500 Wheat = 12.5h.
    // Under SingleWindow { hours: 12.0 }, scheduled check-in at t=12h MUST top up the hopper
    // so total wall time is 13.5h (NOT 24h + 1h = 25h!).
    let demand_m1 = PassiveDemand::grain_mill("MelvorBase:Flour", 8_100).with_demand_id("m1_mill");
    let sched = AfkSchedule::SingleWindow {
        hours: 12.0,
        offline_cap_hours: None,
    };
    let plan = partition_passive_slots(&catalog, &profile, &[demand_m1], &sched, false);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(77);
    let out = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);

    assert!(
        (out.passive_wall_hours - 13.5).abs() < 0.05,
        "M1: Grain Mill must top up hopper on scheduled check-in at t=12h and finish at 13.5h (got {})",
        out.passive_wall_hours
    );
    // L1: Deterministic 162 crafts * 50 Flour = 8,100 (NO doubling) and 162 * 10 Wheat = 1,620 (NO preservation)!
    assert_eq!(
        out.products.get("MelvorBase:Flour").copied().unwrap_or(0),
        8_100,
        "L1: Grain Mill must NOT apply DoublingChance"
    );
    assert_eq!(
        out.ingredients_consumed
            .get("MelvorBase:Wheat")
            .copied()
            .unwrap_or(0),
        1_620,
        "L1: Grain Mill must NOT apply PreservationChance"
    );

    // --- M2: Ranching Step B tie-breaker (4 identical lands, 2 equal fixed-duration demands -> 2/2 split) ---
    let rcat = base_ranching_catalog();
    let mut rprof = PlayerProfile::default();
    for i in 1..=4 {
        let lid = format!("MelvorBase:Land{i}");
        rprof.ranching.unlocked_lands.insert(lid.clone());
        rprof.ranching.enclosures.insert(
            lid,
            RanchingEnclosureAssignment {
                enclosure_id: "MelvorBase:ChickenCoopLarge".to_string(),
                active_upgrades: ["MelvorBase:PerfectSupport".to_string()]
                    .into_iter()
                    .collect(),
                animals: Vec::new(),
                auto_buy_animals: ["MelvorBase:Chicken".to_string()].into_iter().collect(),
            },
        );
    }
    let rd1 = PassiveDemand::ranching("MelvorBase:Chicken", Some("MelvorBase:Egg".to_string()), 0)
        .with_duration_hours(24.0)
        .with_demand_id("r1");
    let rd2 = PassiveDemand::ranching("MelvorBase:Chicken", Some("MelvorBase:Egg".to_string()), 0)
        .with_duration_hours(24.0)
        .with_demand_id("r2");
    let rplan =
        partition_passive_slots(&rcat, &rprof, &[rd1, rd2], &AfkSchedule::Continuous, false);
    assert_eq!(
        rplan.allocation_for("r1").unwrap().assigned_slots.len(),
        2,
        "M2: Ranching Step B must tie-break equal est_h by fewest assigned enclosures (2/2 split)"
    );
    assert_eq!(
        rplan.allocation_for("r2").unwrap().assigned_slots.len(),
        2,
        "M2: Ranching Step B must tie-break equal est_h by fewest assigned enclosures (2/2 split)"
    );
}

#[test]
fn test_wave_c1_flower_replant_finite_wine_locked_potion_serde_and_regrow_rebuild() {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
    use mi2_data::{ToolbeltSlot, TypedData};

    let mut catalog = base_farming_catalog();

    // Add Marigold flower (BonusesWhenGrown, product.quantity = 0, 1h grow, 1h grown)
    catalog.farming_recipes.insert(
        "MelvorBase:Marigold".to_string(),
        FarmingRecipe {
            id: "MelvorBase:Marigold".to_string(),
            display_name: "Marigold".to_string(),
            icon: String::new(),
            category: "MelvorBase:Allotments".to_string(),
            base_experience: 10.0,
            base_interval: 3_600_000.0, // 1h grow
            product: ItemQty {
                item_id: "MelvorBase:Potato".to_string(),
                quantity: 0,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:MarigoldSeed".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            disease_value_adjuster: -3.0,
            pest_value_adjuster: -3.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![shop_req("MelvorBase:FarmhandI")],
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 3_600_000.0, // 1h grown
            bonuses_when_grown: Some(ModifierBundle::default()),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
        },
    );

    // Locked Farming potion slot (M5)
    catalog.toolbelt_slots.insert(
        "MelvorBase:FarmingPotionSlot".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:FarmingPotionSlot".to_string(),
            display_name: "Farming Potion Slot".to_string(),
            skill_id: Some("MelvorBase:Farming".to_string()),
            fits_type: "MelvorBase:FarmingPotion".to_string(),
            unlock_requirements: vec![shop_req("MelvorBase:UnlockFarmingPotionSlot")],
        },
    );

    // Plant potion granting +2 FlatRegrows (tests M3, M5, L3!)
    catalog.items.insert(
        "MelvorBase:RegrowPlantPotion".to_string(),
        make_passive_consumable_item(
            "MelvorBase:RegrowPlantPotion",
            "Regrow Plant Potion",
            "MelvorBase:FarmingPotion",
            vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:FarmingAction".to_string(),
                    name: "FlatRegrows".to_string(),
                },
                value: 2.0,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            vec![TypedData {
                kind: "MelvorBase:FarmingRecipePlanted".to_string(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" },
                    "Chance": 1.0
                }),
            }],
        ),
    );

    // --- Shard 7 H6: PassiveDemand.compost_override double_option serde ---
    let d_omitted: PassiveDemand = serde_json::from_value(json!({
        "demand_id": "d1",
        "target": { "Farming": { "recipe_id": "MelvorBase:Potato" } },
        "target_quantity": 50
    }))
    .expect("deserialize omitted compost_override");
    assert_eq!(d_omitted.compost_override, None);

    let d_null: PassiveDemand = serde_json::from_value(json!({
        "demand_id": "d2",
        "target": { "Farming": { "recipe_id": "MelvorBase:Potato" } },
        "target_quantity": 50,
        "compost_override": null
    }))
    .expect("deserialize explicit null compost_override");
    assert_eq!(d_null.compost_override, Some(None));

    let d_some: PassiveDemand = serde_json::from_value(json!({
        "demand_id": "d3",
        "target": { "Farming": { "recipe_id": "MelvorBase:Potato" } },
        "target_quantity": 50,
        "compost_override": "MelvorBase:ProtectiveCompost"
    }))
    .expect("deserialize explicit Some compost_override");
    assert_eq!(
        d_some.compost_override,
        Some(Some("MelvorBase:ProtectiveCompost".to_string()))
    );

    // --- M5: Locked potion slot does NOT consume potion charges ---
    let mut prof_locked = PlayerProfile::default();
    prof_locked
        .farming
        .unlocked_plots
        .insert("MelvorBase:Allotment1".to_string());
    prof_locked.farming.default_water_plots = false;
    let lo_pot = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:RegrowPlantPotion".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(5),
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    prof_locked
        .skill_loadouts
        .insert("MelvorBase:Farming".to_string(), lo_pot.clone());
    let d_pot_1 = PassiveDemand::farming("MelvorBase:Potato", 50).with_demand_id("locked_pot");
    let plan_locked = partition_passive_slots(
        &catalog,
        &prof_locked,
        std::slice::from_ref(&d_pot_1),
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng_l = Xoshiro256PlusPlus::seed_from_u64(1);
    let out_locked = simulate_passive_trial(&catalog, &prof_locked, &plan_locked, &mut rng_l);
    assert_eq!(
        out_locked
            .consumables_consumed
            .get("MelvorBase:RegrowPlantPotion")
            .copied()
            .unwrap_or(0),
        0,
        "M5: locked potion toolbelt slot must NOT consume potion charges"
    );

    // Unlock the potion slot -> now consumes!
    let mut prof_unlocked = prof_locked.clone();
    prof_unlocked
        .shop_purchases
        .insert("MelvorBase:UnlockFarmingPotionSlot".to_string(), 1);
    let plan_unlocked = partition_passive_slots(
        &catalog,
        &prof_unlocked,
        &[d_pot_1],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng_u = Xoshiro256PlusPlus::seed_from_u64(1);
    let out_unlocked = simulate_passive_trial(&catalog, &prof_unlocked, &plan_unlocked, &mut rng_u);
    assert_eq!(
        out_unlocked
            .consumables_consumed
            .get("MelvorBase:RegrowPlantPotion")
            .copied()
            .unwrap_or(0),
        1,
        "M5: unlocked potion toolbelt slot must consume potion charges"
    );

    // --- M3 & L2: Flower replant fires FarmingRecipePlanted & records manual overhead; uncapped target_quantity > 0 doesn't steal slack ---
    let mut prof_flower = prof_unlocked.clone();
    prof_flower
        .farming
        .unlocked_plots
        .insert("MelvorBase:Allotment2".to_string());
    prof_flower
        .farming
        .unlocked_plots
        .insert("MelvorBase:Allotment3".to_string());
    // L2: Potato (needs 100) vs uncapped Marigold (target_quantity = 50 -> Infinity -> shouldn't steal slack plots!)
    let plan_l2 = partition_passive_slots(
        &catalog,
        &prof_flower,
        &[
            PassiveDemand::farming("MelvorBase:Potato", 200).with_demand_id("pot"),
            PassiveDemand::farming("MelvorBase:Marigold", 50).with_demand_id("mar"),
        ],
        &AfkSchedule::Continuous,
        false,
    );
    assert_eq!(
        plan_l2.allocation_for("pot").unwrap().assigned_slots.len(),
        2,
        "L2: uncapped BonusesWhenGrown demand must return INFINITY and not steal slack plots from real crop"
    );

    // M3: Single-plot Marigold over 3.5h (1h grow + 1h grown -> replant at t=2h) fires RecipePlanted twice & records manual overhead
    let mut prof_m3 = prof_unlocked.clone();
    prof_m3.farming.unlocked_plots.clear();
    prof_m3
        .farming
        .unlocked_plots
        .insert("MelvorBase:Allotment1".to_string());
    let d_m3 = PassiveDemand::farming("MelvorBase:Marigold", 0)
        .with_duration_hours(3.5)
        .with_automated(false)
        .with_demand_id("m3_flower");
    let plan_m3 =
        partition_passive_slots(&catalog, &prof_m3, &[d_m3], &AfkSchedule::Continuous, false);
    let mut rng_m3 = Xoshiro256PlusPlus::seed_from_u64(3);
    let out_m3 = simulate_passive_trial(&catalog, &prof_m3, &plan_m3, &mut rng_m3);
    assert_eq!(
        out_m3
            .consumables_consumed
            .get("MelvorBase:RegrowPlantPotion")
            .copied()
            .unwrap_or(0),
        2,
        "M3: Flower initial plant + replant must fire FarmingRecipePlanted both times"
    );
    assert!(
        out_m3.active_overhead_hours > 0.0,
        "M3: Manual Flower replant must record manual check-in active overhead"
    );

    // --- M4: Finite Wine automation stock check ---
    let mut prof_m4 = PlayerProfile::default();
    prof_m4
        .shop_purchases
        .insert("MelvorBase:FarmhandI".to_string(), 1);
    prof_m4
        .farming
        .unlocked_plots
        .insert("MelvorBase:Allotment1".to_string());
    prof_m4.farming.plot_assignments.insert(
        "MelvorBase:Allotment1".to_string(),
        FarmingPlotAssignment {
            auto_harvest: true,
            auto_plant: true,
            auto_water: true,
            ..FarmingPlotAssignment::default()
        },
    );
    prof_m4
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:PotatoSeed".to_string(), 100);
    prof_m4
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:Wine".to_string(), 2); // Only enough for ONE automation payment (cost=2 Wine)
    let mut d_m4 = PassiveDemand::farming("MelvorBase:Potato", 150).with_demand_id("m4_wine");
    d_m4.assume_infinite_inputs = false;
    let plan_m4 = partition_passive_slots(
        &catalog,
        &prof_m4,
        &[d_m4],
        &AfkSchedule::SingleWindow {
            hours: 12.0,
            offline_cap_hours: None,
        },
        false,
    );
    let mut rng_m4 = Xoshiro256PlusPlus::seed_from_u64(4);
    let out_m4 = simulate_passive_trial(&catalog, &prof_m4, &plan_m4, &mut rng_m4);
    assert!(
        out_m4
            .automation_items_consumed
            .get("MelvorBase:Wine")
            .copied()
            .unwrap_or(0)
            <= 2,
        "M4: finite Wine automation stock must never be over-spent (consumed={:?})",
        out_m4.automation_items_consumed
    );
    assert!(
        out_m4.passive_wall_hours >= 12.0,
        "M4: after Wine runs out, subsequent harvests must fall back to manual 12h check-in (wall={})",
        out_m4.passive_wall_hours
    );

    // --- L3: Regrowing OrangeTree regrows_left cleanly rebuilt after initial plant depletes +2 FlatRegrows potion ---
    let mut prof_l3 = prof_unlocked.clone();
    prof_l3.farming.unlocked_plots.clear();
    prof_l3
        .farming
        .unlocked_plots
        .insert("MelvorBase:Orchard1".to_string());
    if let Some(pot) = prof_l3
        .skill_loadouts
        .get_mut("MelvorBase:Farming")
        .and_then(|l| l.potion.as_mut())
    {
        pot.quantity_override = Some(1);
    }
    // 10h initial + 2*2h regrows = 14h -> 3 harvests = 300 Orange using 1 seed (base regrows=2).
    // If stale regrows=4 persisted after initial plant depleted the 1-charge potion, 4 harvests (400 Orange)
    // would occur by t=16.5h using only 1 seed! With L3 fix, plot must replant after 3 harvests (consuming 2 seeds by t=16.5h or yielding 300 by t=17h)!
    let d_l3 = PassiveDemand::farming("MelvorBase:OrangeTree", 0)
        .with_duration_hours(17.0)
        .with_demand_id("l3_orange");
    let plan_l3 =
        partition_passive_slots(&catalog, &prof_l3, &[d_l3], &AfkSchedule::Continuous, false);
    let mut rng_l3 = Xoshiro256PlusPlus::seed_from_u64(5);
    let out_l3 = simulate_passive_trial(&catalog, &prof_l3, &plan_l3, &mut rng_l3);
    // 3 harvests at t=10h, 12h, 14h -> replants at t=14h (takes 10h -> t=24h > 17h), so EXACTLY 300 Orange & 2 seeds!
    assert_eq!(
        out_l3
            .products
            .get("MelvorBase:Orange")
            .copied()
            .unwrap_or(0),
        300,
        "L3: post-depletion regrows_left must reflect rebuilt base regrows=2 (3 harvests = 300, not 4+ harvests)"
    );
    assert_eq!(
        out_l3
            .ingredients_consumed
            .get("MelvorBase:OrangeTreeSeed")
            .copied()
            .unwrap_or(0),
        2,
        "L3: OrangeTree must replant after 2 regrows (2 seeds planted: t=0 and t=14h)"
    );
}
