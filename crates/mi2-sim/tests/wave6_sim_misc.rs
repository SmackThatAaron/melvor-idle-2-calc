use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout};
use mi2_data::{
    ChanceItemQty, ComponentModifier, CostBundle, CurrencyQty, FoodCapability, GameCatalog,
    HerbloreRecipe, Item, ItemCapabilities, ModifierBundle, ShopProvides, ShopPurchase, StatKey,
    ThievingRecipe, load_catalog_from_str,
};
use mi2_sim::skills::{
    SkillActionTarget, SkillSimConfig, StopCondition, StopReason, simulate_skill_trial,
};
use mi2_sim::stats::ms_to_ticks;
use mi2_sim::thieving_advisor::evaluate_thieving_advisory;
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

fn astrology_consumable_catalog() -> GameCatalog {
    let data = json!({
        "Namespace": "MelvorBase",
        "Objects": {
            "Item": [{
                "Id": "StarLens",
                "DisplayName": "Star Lens",
                "Capabilities": {
                    "MelvorBase:Toolbelt": {
                        "FitsInSlot": "MelvorBase:AstrologyTool",
                        "ConsumesOn": [{
                            "Type": "MelvorBase:AstrologyConstellationStudied",
                            "Data": {
                                "Component": {
                                    "Entity": "MelvorBase:Astrology",
                                    "Component": "Action"
                                }
                            }
                        }]
                    }
                }
            }],
            "ShopPurchase": [{
                "Id": "BuyStarLens",
                "DisplayName": "Buy Star Lens",
                "Subcategory": "MelvorBase:Tools",
                "Provides": {
                    "Items": [{ "Item": "MelvorBase:StarLens", "Quantity": 1 }]
                }
            }],
            "AstrologyConstellation": [{
                "Id": "Zenith",
                "DisplayName": "Zenith",
                "BaseExperience": 10,
                "BaseInterval": 2000,
                "BaseKnowledge": 2.5,
                "MinorNodeUnlockKnowledge": [5],
                "MinorNodesPerMajorNode": 1,
                "Requirements": [{
                    "Type": "MelvorBase:ToolbeltItemEquipped",
                    "Data": {
                        "Component": { "Entity": "MelvorBase:Astrology" },
                        "Item": "MelvorBase:StarLens",
                        "Quantity": 1
                    }
                }]
            }]
        }
    });
    let catalog = load_catalog_from_str(&data.to_string(), "", Default::default()).unwrap();
    assert!(
        catalog.items.contains_key("MelvorBase:StarLens"),
        "StarLens must survive Tier-1 availability gate"
    );
    catalog
}

#[test]
fn astrology_final_study_on_last_required_consumable_charge_succeeds() {
    let catalog = astrology_consumable_catalog();
    let mut profile = PlayerProfile::default();
    profile
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:StarLens".into(), 1);
    let mut loadout = SkillLoadout::default();
    loadout.toolbelt.insert(
        "MelvorBase:AstrologyTool".into(),
        "MelvorBase:StarLens".into(),
    );
    let target = SkillActionTarget::Astrology {
        constellation_id: "MelvorBase:Zenith".into(),
    };

    // Completing the 1st and final requested action on the last consumable charge
    // must report ActionsReached rather than RequiredConsumableDepleted.
    let by_actions = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &target,
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(1),
            enforce_ingredient_stock: true,
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(1),
    );
    assert_eq!(by_actions.actions_completed, 1);
    assert_eq!(by_actions.stop_reason, StopReason::ActionsReached);
    assert_eq!(by_actions.elapsed_ticks, ms_to_ticks(2000.0));
    assert_eq!(
        by_actions
            .consumables_consumed
            .get("MelvorBase:StarLens")
            .copied(),
        Some(1)
    );
    assert_eq!(
        by_actions.final_astrology_knowledge["MelvorBase:Zenith"],
        2.5
    );

    // Reaching exact knowledge target on the last charge must also succeed.
    let by_knowledge = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &target,
        &SkillSimConfig {
            stop_condition: StopCondition::AstrologyKnowledge(2.5),
            enforce_ingredient_stock: true,
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(1),
    );
    assert_eq!(by_knowledge.actions_completed, 1);
    assert_eq!(by_knowledge.stop_reason, StopReason::ActionsReached);

    // Reaching exact duration on the last charge must report DurationReached.
    let by_duration = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &target,
        &SkillSimConfig {
            stop_condition: StopCondition::DurationHours(2.0 / 3600.0),
            enforce_ingredient_stock: true,
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(1),
    );
    assert_eq!(by_duration.actions_completed, 1);
    assert_eq!(by_duration.stop_reason, StopReason::DurationReached);
}

#[test]
fn astrology_stops_before_next_study_when_required_consumable_depleted() {
    let catalog = astrology_consumable_catalog();
    let mut profile = PlayerProfile::default();
    profile
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:StarLens".into(), 1);
    let mut loadout = SkillLoadout::default();
    loadout.toolbelt.insert(
        "MelvorBase:AstrologyTool".into(),
        "MelvorBase:StarLens".into(),
    );
    let target = SkillActionTarget::Astrology {
        constellation_id: "MelvorBase:Zenith".into(),
    };

    // Requesting 2 actions with only 1 charge must complete action 1 and stop
    // before advancing into action 2 with RequiredConsumableDepleted.
    let depleted = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &target,
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(2),
            enforce_ingredient_stock: true,
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(1),
    );
    assert_eq!(depleted.actions_completed, 1);
    assert_eq!(depleted.elapsed_ticks, ms_to_ticks(2000.0));
    assert_eq!(
        depleted
            .consumables_consumed
            .get("MelvorBase:StarLens")
            .copied(),
        Some(1)
    );
    assert_eq!(depleted.stop_reason, StopReason::RequiredConsumableDepleted);

    // With 2 charges and 2 requested actions, both succeed cleanly.
    profile
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:StarLens".into(), 2);
    let two_ok = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &target,
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(2),
            enforce_ingredient_stock: true,
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(1),
    );
    assert_eq!(two_ok.actions_completed, 2);
    assert_eq!(two_ok.elapsed_ticks, 2 * ms_to_ticks(2000.0));
    assert_eq!(two_ok.stop_reason, StopReason::ActionsReached);
}

#[test]
fn herblore_applies_per_item_flat_and_percent_product_quantity() {
    let mut catalog = GameCatalog::default();
    for id in ["MelvorBase:TargetPotion", "MelvorBase:OtherPotion"] {
        catalog.items.insert(
            id.into(),
            Item {
                id: id.into(),
                display_name: id.into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GP".into(),
                    quantity: 0,
                },
                capabilities: ItemCapabilities::default(),
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
    }

    let make_herblore_recipe = |id: &str, products: Vec<ChanceItemQty>| HerbloreRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: Some("MelvorBase:Potions".into()),
        subcategory: None,
        potion_group: None,
        potency: None,
        potion_class: None,
        base_experience: 10.0,
        base_preparing_interval: 1000.0,
        base_heating_interval: 1000.0,
        base_stirring_interval: 1000.0,
        base_bottling_interval: 1000.0,
        ingredients: CostBundle::default(),
        products,
        requirements: vec![],
        display_requirements: vec![],
    };

    // Single-product recipes for exact per-item checks, plus a dual-product recipe
    // verifying modifiers scoped to one product do not leak onto sibling products.
    catalog.herblore_recipes.insert(
        "MelvorBase:BrewTarget".into(),
        make_herblore_recipe(
            "MelvorBase:BrewTarget",
            vec![ChanceItemQty {
                item_id: "MelvorBase:TargetPotion".into(),
                quantity: 2,
                chance: 1.0,
                is_collectable: false,
            }],
        ),
    );
    catalog.herblore_recipes.insert(
        "MelvorBase:BrewOther".into(),
        make_herblore_recipe(
            "MelvorBase:BrewOther",
            vec![ChanceItemQty {
                item_id: "MelvorBase:OtherPotion".into(),
                quantity: 2,
                chance: 1.0,
                is_collectable: false,
            }],
        ),
    );
    catalog.herblore_recipes.insert(
        "MelvorBase:BrewMixed".into(),
        make_herblore_recipe(
            "MelvorBase:BrewMixed",
            vec![
                ChanceItemQty {
                    item_id: "MelvorBase:TargetPotion".into(),
                    quantity: 2,
                    chance: 0.5,
                    is_collectable: false,
                },
                ChanceItemQty {
                    item_id: "MelvorBase:OtherPotion".into(),
                    quantity: 2,
                    chance: 0.5,
                    is_collectable: false,
                },
            ],
        ),
    );

    // Item-scoped FlatProductQuantity (+2) and PercentProductQuantity (+50%) ONLY for TargetPotion:
    // Group A: (2 + 2) * (1 + 0.5) = 6 per bottle for TargetPotion; 2 per bottle for OtherPotion.
    catalog.shop_purchases.insert(
        "MelvorBase:TargetPotionBoost".into(),
        ShopPurchase {
            id: "MelvorBase:TargetPotionBoost".into(),
            display_name: "Target Potion Boost".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            costs: CostBundle::default(),
            provides: ShopProvides {
                bonuses: Some(ModifierBundle {
                    component: vec![
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:HerbloreAction".into(),
                                name: "FlatProductQuantity".into(),
                            },
                            value: 2.0,
                            local_context: Some(json!({
                                "Component": {
                                    "Entity": "MelvorBase:Herblore",
                                    "Component": "Action"
                                },
                                "Item": "MelvorBase:TargetPotion"
                            })),
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:HerbloreAction".into(),
                                name: "PercentProductQuantity".into(),
                            },
                            value: 0.5,
                            local_context: Some(json!({
                                "Component": {
                                    "Entity": "MelvorBase:Herblore",
                                    "Component": "Action"
                                },
                                "Item": "MelvorBase:TargetPotion"
                            })),
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            },
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut profile = PlayerProfile::default();
    profile
        .shop_purchases
        .insert("MelvorBase:TargetPotionBoost".into(), 1);
    let loadout = SkillLoadout::default();

    let run = |recipe_id: &str, actions: u64| {
        simulate_skill_trial(
            &catalog,
            &profile,
            &loadout,
            &SkillActionTarget::Herblore {
                recipe_id: recipe_id.into(),
            },
            &SkillSimConfig {
                stop_condition: StopCondition::Actions(actions),
                ..Default::default()
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(42),
        )
    };

    let target_out = run("MelvorBase:BrewTarget", 3);
    assert_eq!(target_out.actions_completed, 3);
    assert_eq!(
        target_out
            .items_produced
            .get("MelvorBase:TargetPotion")
            .copied(),
        Some(18),
        "Group A (2 + 2) * 1.5 = 6 per bottle across 3 bottles"
    );

    let other_out = run("MelvorBase:BrewOther", 3);
    assert_eq!(other_out.actions_completed, 3);
    assert_eq!(
        other_out
            .items_produced
            .get("MelvorBase:OtherPotion")
            .copied(),
        Some(6),
        "Unmatched item must stay at base quantity 2 per bottle"
    );

    let mixed_out = run("MelvorBase:BrewMixed", 20);
    assert_eq!(mixed_out.actions_completed, 20);
    let target_qty = mixed_out
        .items_produced
        .get("MelvorBase:TargetPotion")
        .copied()
        .unwrap_or(0);
    let other_qty = mixed_out
        .items_produced
        .get("MelvorBase:OtherPotion")
        .copied()
        .unwrap_or(0);
    assert!(target_qty > 0 && other_qty > 0);
    assert_eq!(target_qty % 6, 0);
    assert_eq!(other_qty % 2, 0);
    assert_eq!(target_qty / 6 + other_qty / 2, 20);
}

#[test]
fn thieving_advisor_treats_zero_quantity_override_as_inactive_even_when_infinite() {
    let mut catalog = GameCatalog::default();
    catalog.items.insert(
        "MelvorBase:Food".into(),
        Item {
            id: "MelvorBase:Food".into(),
            display_name: "Hearty Stew".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GP".into(),
                quantity: 0,
            },
            capabilities: ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 200,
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
        "MelvorBase:AutoEat".into(),
        ShopPurchase {
            id: "MelvorBase:AutoEat".into(),
            display_name: "Auto Eat".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            costs: CostBundle::default(),
            provides: ShopProvides {
                bonuses: Some(ModifierBundle {
                    component: vec![
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:Character".into(),
                                name: "AutoEatThreshold".into(),
                            },
                            value: 0.25,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:Character".into(),
                                name: "AutoEatLimit".into(),
                            },
                            value: 0.80,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:Character".into(),
                                name: "AutoEatEfficiency".into(),
                            },
                            value: 0.60,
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
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let recipe = ThievingRecipe {
        id: "MelvorBase:Merchant".into(),
        display_name: "Merchant".into(),
        icon: String::new(),
        category: "MelvorBase:Town".into(),
        recipe_type: Some("MelvorBase:NPC".into()),
        base_experience: 20.0,
        base_interval: 3000.0,
        stages: 1,
        perception: 200.0,
        damage: 50,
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

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    profile.set_skill_level("MelvorBase:Thieving", 10);
    profile
        .shop_purchases
        .insert("MelvorBase:AutoEat".into(), 1);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:Food", 100);

    // Control: Infinite food with no override is active and safe.
    let active_lo = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:Food",
            DepletionMode::Infinite,
        )),
        ..Default::default()
    };
    let active_adv = evaluate_thieving_advisory(&catalog, &profile, &active_lo, &recipe, 1.0);
    assert!(active_adv.needs_food);
    assert!(!active_adv.lethal_oneshot_warning);
    assert_eq!(
        active_adv.food_equipped_name.as_deref(),
        Some("Hearty Stew")
    );
    assert!(active_adv.estimated_food_per_hr > 0.0);

    // Infinite food with quantity_override == Some(0) must be treated as inactive,
    // matching stats.rs::is_consumable_active and combat/cache.rs.
    let mut zero_infinite_lo = active_lo.clone();
    zero_infinite_lo.food.as_mut().unwrap().quantity_override = Some(0);
    let zero_infinite_adv =
        evaluate_thieving_advisory(&catalog, &profile, &zero_infinite_lo, &recipe, 1.0);
    assert!(zero_infinite_adv.needs_food);
    assert!(zero_infinite_adv.lethal_oneshot_warning);
    assert_eq!(zero_infinite_adv.food_equipped_name, None);
    assert_eq!(zero_infinite_adv.estimated_food_per_hr, 0.0);

    // Deplete food with quantity_override == Some(0) (even with bank stock > 0) is also inactive.
    let mut deplete_food = ConsumableSlotConfig::new("MelvorBase:Food", DepletionMode::Deplete);
    deplete_food.quantity_override = Some(0);
    let zero_deplete_lo = SkillLoadout {
        food: Some(deplete_food),
        ..Default::default()
    };
    let zero_deplete_adv =
        evaluate_thieving_advisory(&catalog, &profile, &zero_deplete_lo, &recipe, 1.0);
    assert!(zero_deplete_adv.lethal_oneshot_warning);
    assert_eq!(zero_deplete_adv.food_equipped_name, None);
}
