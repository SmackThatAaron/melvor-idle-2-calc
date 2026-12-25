use std::collections::{BTreeMap, BTreeSet};

use mi2_data::profile::{
    AstrologyConstellationState, ConsumableSlotConfig, DepletionMode, FarmingPlotAssignment,
    HuntingAnimalProgress, PlayerProfile, RanchingAnimalSlot, RanchingEnclosureAssignment,
    SkillLoadout, TimeWeatherConfig,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    AgilityObstacle, AgilityTechnique, ArtisanRecipe, AstrologyConstellation, AstrologyNode,
    CombatArea, CombatAreaEffect, CombatStatsBlock, ComponentModifier, ComponentRef,
    CompostCapability, CostBundle, CurrencyQty, DaySegment, Dungeon, EquipmentCapability,
    EquipmentSetBonus, EquipmentSetBonusTier, EquipmentSlot, FarmingCategory, FarmingPlot,
    FarmingRecipe, FiremakingBonfire, FoodCapability, GameCatalog, GlobalModifier, HuntingAnimal,
    HuntingJournalBonus, HuntingTrapCapability, Item, ItemCapabilities, ItemQty, MasteryGuildBonus,
    MasteryGuildBonusRewards, MiningRecipe, ModifierBundle, OvergrowthEffect,
    PackSatisfactionBonus, Pet, Prayer, PrayerSlot, RanchingAnimal, RanchingAnimalVariant,
    RanchingEnclosureUpgrade, SchemaWarning, SchemaWarningKind, ShopProvides, ShopPurchase,
    StatKey, ThievingDistraction, ThievingHeistBonus, ThievingLocation, ThievingRecipe,
    ToolbeltCapability, ToolbeltSlot, TypedData, WeatherType, WoodcuttingRecipe,
};
use mi2_sim::stats::{
    AutoEatConfig, AutoEatState, BASE_AUTO_EAT_EFFICIENCY, BASE_AUTO_EAT_LIMIT,
    BASE_AUTO_EAT_THRESHOLD, ModifierContext, ModifierSourceKind, aggregate_stats,
};
use serde_json::json;

fn approx_eq(a: f64, b: f64, eps: f64) -> bool {
    (a - b).abs() <= eps
}

fn empty_item(id: &str, name: &str) -> Item {
    Item {
        id: id.to_string(),
        display_name: name.to_string(),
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

fn wc_component_ctx(recipe: Option<&str>, item: Option<&str>) -> serde_json::Value {
    json!({
        "Component": { "Entity": "MelvorBase:Woodcutting", "Component": "Action" },
        "Recipe": recipe,
        "Item": item,
        "Category": null,
        "Effect": null
    })
}

fn base_time_weather_catalog() -> GameCatalog {
    let mut catalog = GameCatalog::default();
    catalog.day_segments.insert(
        "MelvorBase:Day".to_string(),
        DaySegment {
            id: "MelvorBase:Day".to_string(),
            display_name: "Day".to_string(),
            icon: String::new(),
            start_time: 28800,
        },
    );
    catalog.day_segments.insert(
        "MelvorBase:Sunset".to_string(),
        DaySegment {
            id: "MelvorBase:Sunset".to_string(),
            display_name: "Sunset".to_string(),
            icon: String::new(),
            start_time: 57600,
        },
    );
    catalog.day_segments.insert(
        "MelvorBase:Night".to_string(),
        DaySegment {
            id: "MelvorBase:Night".to_string(),
            display_name: "Night".to_string(),
            icon: String::new(),
            start_time: 72000,
        },
    );
    catalog.weather_types.insert(
        "MelvorBase:Clear".to_string(),
        WeatherType {
            id: "MelvorBase:Clear".to_string(),
            display_name: "Clear".to_string(),
            weight: 9.0,
        },
    );
    catalog.weather_types.insert(
        "MelvorBase:Rain".to_string(),
        WeatherType {
            id: "MelvorBase:Rain".to_string(),
            display_name: "Rain".to_string(),
            weight: 1.0,
        },
    );
    catalog
}

#[test]
fn test_equipment_set_bonus_and_toolbelt_provenance() {
    let mut catalog = base_time_weather_catalog();

    // Equipment slots (Helmet, Torso, Legs)
    for (slot_id, fits) in [
        ("MelvorBase:Helmet", "MelvorBase:Helmet"),
        ("MelvorBase:Torso", "MelvorBase:Torso"),
        ("MelvorBase:Legs", "MelvorBase:Legs"),
    ] {
        catalog.equipment_slots.insert(
            slot_id.to_string(),
            EquipmentSlot {
                id: slot_id.to_string(),
                display_name: slot_id.to_string(),
                fits_type: fits.to_string(),
                unlock_requirements: Vec::new(),
            },
        );
    }

    // Toolbelt slots: 1 unlocked + 1 locked (requires MasteryGuildRank) + 1 potion slot
    catalog.toolbelt_slots.insert(
        "MelvorBase:WoodcuttingAxe".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:WoodcuttingAxe".to_string(),
            display_name: "Woodcutting Axe".to_string(),
            skill_id: Some("MelvorBase:Woodcutting".to_string()),
            fits_type: "MelvorBase:Axe".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    catalog.toolbelt_slots.insert(
        "MelvorBase:WoodcuttingUtility2".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:WoodcuttingUtility2".to_string(),
            display_name: "Locked WC Utility".to_string(),
            skill_id: Some("MelvorBase:Woodcutting".to_string()),
            fits_type: "MelvorBase:WoodcuttingUtility".to_string(),
            unlock_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ShopPurchase {
                    purchase_id: "MelvorBase:UnownedUnlock".to_string(),
                    amount: 1,
                },
            }],
        },
    );
    catalog.toolbelt_slots.insert(
        "MelvorBase:WoodcuttingPotion".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:WoodcuttingPotion".to_string(),
            display_name: "Woodcutting Potion".to_string(),
            skill_id: Some("MelvorBase:Woodcutting".to_string()),
            fits_type: "MelvorBase:WoodcuttingPotion".to_string(),
            unlock_requirements: Vec::new(),
        },
    );

    // 3 matching equipment set pieces (each gives -0.05 WC PercentInterval)
    for (item_id, name, slot_id) in [
        ("MelvorBase:LumberHelm", "Lumber Helm", "MelvorBase:Helmet"),
        ("MelvorBase:LumberBody", "Lumber Body", "MelvorBase:Torso"),
        ("MelvorBase:LumberLegs", "Lumber Legs", "MelvorBase:Legs"),
    ] {
        let mut item = empty_item(item_id, name);
        item.capabilities.equipment = Some(EquipmentCapability {
            equipment_type: slot_id.to_string(),
            occupies_slots: vec![slot_id.to_string()],
            requirements: Vec::new(),
            stats: CombatStatsBlock::default(),
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:WoodcuttingAction".to_string(),
                        name: "PercentInterval".to_string(),
                    },
                    value: -0.05,
                    local_context: Some(wc_component_ctx(None, None)),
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
        });
        catalog.items.insert(item_id.to_string(), item);
    }

    // 2-piece and 3-piece EquipmentSetBonus tiers (both trigger at 3 pieces equipped!)
    catalog.equipment_set_bonuses.insert(
        "MelvorBase:LumberSet".to_string(),
        EquipmentSetBonus {
            id: "MelvorBase:LumberSet".to_string(),
            display_name: "Lumberjack Set".to_string(),
            items: vec![
                "MelvorBase:LumberHelm".to_string(),
                "MelvorBase:LumberBody".to_string(),
                "MelvorBase:LumberLegs".to_string(),
            ],
            bonuses: vec![
                EquipmentSetBonusTier {
                    item_count: 2,
                    modifiers: ModifierBundle {
                        global: Vec::new(),
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:WoodcuttingAction".to_string(),
                                name: "PercentInterval".to_string(),
                            },
                            value: -0.04,
                            local_context: Some(wc_component_ctx(None, None)),
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        combat_effect: Vec::new(),
                    },
                },
                EquipmentSetBonusTier {
                    item_count: 3,
                    modifiers: ModifierBundle {
                        global: Vec::new(),
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:WoodcuttingAction".to_string(),
                                name: "FlatInterval".to_string(),
                            },
                            value: -100.0,
                            local_context: Some(wc_component_ctx(None, None)),
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        combat_effect: Vec::new(),
                    },
                },
            ],
            applies_to: Vec::new(),
        },
    );

    // Unlocked toolbelt axe (-200ms FlatInterval)
    let mut axe = empty_item("MelvorBase:IronAxe", "Iron Axe");
    axe.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:WoodcuttingAxe".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:WoodcuttingAction".to_string(),
                    name: "FlatInterval".to_string(),
                },
                value: -200.0,
                local_context: Some(wc_component_ctx(None, None)),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: false,
        consumes_on: Vec::new(),
    });
    catalog.items.insert(axe.id.clone(), axe);

    // Item placed in a LOCKED toolbelt slot (must be excluded!)
    let mut locked_charm = empty_item("MelvorBase:LockedCharm", "Locked Charm");
    locked_charm.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:WoodcuttingUtility2".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:WoodcuttingAction".to_string(),
                    name: "FlatInterval".to_string(),
                },
                value: -999.0,
                local_context: Some(wc_component_ctx(None, None)),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: false,
        consumes_on: Vec::new(),
    });
    catalog.items.insert(locked_charm.id.clone(), locked_charm);

    // Potion (-0.06 WC PercentInterval)
    let mut potion = empty_item("MelvorBase:WcSpeedPotion", "WC Speed Potion");
    potion.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:WoodcuttingPotion".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:WoodcuttingAction".to_string(),
                    name: "PercentInterval".to_string(),
                },
                value: -0.06,
                local_context: Some(wc_component_ctx(None, None)),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: true,
        consumes_on: Vec::new(),
    });
    catalog.items.insert(potion.id.clone(), potion);

    // Shop upgrade purchased x2 -> GlobalPercentActionInterval -0.025 * 2 = -0.05
    // (propagates into WoodcuttingAction::PercentInterval via StatGroups!)
    catalog.shop_purchases.insert(
        "MelvorBase:QuickHands".to_string(),
        ShopPurchase {
            id: "MelvorBase:QuickHands".to_string(),
            display_name: "Quick Hands".to_string(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: Vec::new(),
                currencies: Vec::new(),
                bonuses: Some(ModifierBundle {
                    global: vec![GlobalModifier {
                        stat_group: "GlobalPercentActionInterval".to_string(),
                        value: -0.025,
                        condition: None,
                        scaling: None,
                    }],
                    component: Vec::new(),
                    combat_effect: Vec::new(),
                }),
            },
            costs: CostBundle::default(),
            allow_bulk_purchase: true,
            default_buy_limit: 5,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_shop_purchase("MelvorBase:QuickHands", 2);

    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Helmet".to_string(),
        "MelvorBase:LumberHelm".to_string(),
    );
    loadout.equipment.insert(
        "MelvorBase:Torso".to_string(),
        "MelvorBase:LumberBody".to_string(),
    );
    loadout.equipment.insert(
        "MelvorBase:Legs".to_string(),
        "MelvorBase:LumberLegs".to_string(),
    );
    loadout.toolbelt.insert(
        "MelvorBase:WoodcuttingAxe".to_string(),
        "MelvorBase:IronAxe".to_string(),
    );
    // Deliberately equip locked slot to ensure aggregator skips it!
    loadout.toolbelt.insert(
        "MelvorBase:WoodcuttingUtility2".to_string(),
        "MelvorBase:LockedCharm".to_string(),
    );
    // Also place potion in BOTH toolbelt & loadout.potion (like .sav import) to verify zero double-counting!
    loadout.toolbelt.insert(
        "MelvorBase:WoodcuttingPotion".to_string(),
        "MelvorBase:WcSpeedPotion".to_string(),
    );
    loadout.potion = Some(ConsumableSlotConfig::new(
        "MelvorBase:WcSpeedPotion",
        DepletionMode::Infinite,
    ));

    let ctx = ModifierContext::for_skill("MelvorBase:Woodcutting");
    let stats = aggregate_stats(&catalog, &profile, &loadout, &ctx);

    // PercentInterval = 3*(-0.05 Equipment) + (-0.04 SetBonus 2pc) + (-0.06 Potion) + 2*(-0.025 Shop Global) = -0.30
    let pct = stats.component("MelvorBase:WoodcuttingAction", "PercentInterval");
    assert!(
        approx_eq(pct.final_value, -0.30, 1e-9),
        "expected PercentInterval -0.30, got {}",
        pct.final_value
    );
    assert_eq!(pct.clamped_from, None);

    // FlatInterval = (-100 SetBonus 3pc) + (-200 Toolbelt IronAxe) = -300 (LockedCharm -999 MUST be excluded!)
    let flat = stats.component("MelvorBase:WoodcuttingAction", "FlatInterval");
    assert!(
        approx_eq(flat.final_value, -300.0, 1e-9),
        "expected FlatInterval -300.0, got {}",
        flat.final_value
    );

    // Group A (WoodcuttingActionStats.Interval): (base + flat) * (1.0 + percent)
    // With base = 3000ms: (3000 - 300) * (1.0 - 0.30) = 2700 * 0.70 = 1890ms
    let interval = stats.compute_group_a(
        "WoodcuttingAction::Interval",
        3000.0,
        ("MelvorBase:WoodcuttingAction", "FlatInterval"),
        ("MelvorBase:WoodcuttingAction", "PercentInterval"),
        Some(mi2_sim::stats::TICK_INTERVAL_MS),
        None,
    );
    assert!(
        approx_eq(interval.final_value, 1890.0, 1e-9),
        "expected Group A interval 1890.0ms, got {}",
        interval.final_value
    );

    // Contrast with Group B (percent before flat): 3000 * 0.70 - 300 = 1800ms
    let group_b = stats.compute_group_b(
        "GroupBCheck",
        3000.0,
        ("MelvorBase:WoodcuttingAction", "FlatInterval"),
        ("MelvorBase:WoodcuttingAction", "PercentInterval"),
        None,
        None,
    );
    assert!(approx_eq(group_b.final_value, 1800.0, 1e-9));

    // Verify provenance contains ALL 5 active sources: Equipment, SetBonus, Toolbelt, Shop, Potion
    let kinds: BTreeSet<ModifierSourceKind> = interval
        .contributions
        .iter()
        .map(|c| c.source_kind)
        .collect();
    for required in [
        ModifierSourceKind::Equipment,
        ModifierSourceKind::SetBonus,
        ModifierSourceKind::Toolbelt,
        ModifierSourceKind::Shop,
        ModifierSourceKind::Potion,
    ] {
        assert!(
            kinds.contains(&required),
            "expected provenance to include {required:?}, got {kinds:?}"
        );
    }

    // Verify Potion contributed exactly once (no double counting across toolbelt + loadout.potion)
    let potion_contribs: Vec<_> = pct
        .contributions
        .iter()
        .filter(|c| c.source_kind == ModifierSourceKind::Potion)
        .collect();
    assert_eq!(potion_contribs.len(), 1);
    assert!(approx_eq(potion_contribs[0].effective_value, -0.06, 1e-9));

    // Verify Shop global contribution is tagged with via_stat_group and source_multiplier = 2.0
    let shop_contribs: Vec<_> = pct
        .contributions
        .iter()
        .filter(|c| c.source_kind == ModifierSourceKind::Shop)
        .collect();
    assert_eq!(shop_contribs.len(), 1);
    assert_eq!(
        shop_contribs[0].via_stat_group.as_deref(),
        Some("GlobalPercentActionInterval")
    );
    assert!(approx_eq(shop_contribs[0].source_multiplier, 2.0, 1e-9));
    assert!(approx_eq(shop_contribs[0].effective_value, -0.05, 1e-9));
}

#[test]
fn test_conditional_day_weather_and_context_scoping() {
    let mut catalog = base_time_weather_catalog();

    // Pet granting:
    // 1. +0.30 WC PercentXPGained during Night (weight 1/2 under AverageFullCycle)
    // 2. +0.50 WC PercentXPGained during Rain (weight 1/10 under AverageFullCycle)
    // 3. +0.20 WC DoublingChance scoped ONLY to Recipe = MelvorBase:OakTree
    // 4. +0.15 WC FlatOnHitItemChance scoped ONLY to Item = MelvorBase:BirdNest
    // 5. +0.004 Mining PercentIncreaseRockBreakChance scaled by Strength level (`MelvorBase:Level`)
    catalog.pets.insert(
        "MelvorBase:WeatherPet".to_string(),
        Pet {
            id: "MelvorBase:WeatherPet".to_string(),
            display_name: "Weather Pet".to_string(),
            skill_id: Some("MelvorBase:Woodcutting".to_string()),
            description: None,
            icon: String::new(),
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:Experience".to_string(),
                            name: "PercentXPGained".to_string(),
                        },
                        value: 0.30,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Woodcutting", "Component": "Experience" }
                        })),
                        from_context: None,
                        condition: Some(TypedData {
                            kind: "MelvorBase:DaySegment".to_string(),
                            data: json!({ "DaySegment": "MelvorBase:Night" }),
                        }),
                        scaling: None,
                    },
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:Experience".to_string(),
                            name: "PercentXPGained".to_string(),
                        },
                        value: 0.50,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Woodcutting", "Component": "Experience" }
                        })),
                        from_context: None,
                        condition: Some(TypedData {
                            kind: "MelvorBase:Weather".to_string(),
                            data: json!({ "Weather": "MelvorBase:Rain" }),
                        }),
                        scaling: None,
                    },
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:WoodcuttingAction".to_string(),
                            name: "DoublingChance".to_string(),
                        },
                        value: 0.20,
                        local_context: Some(wc_component_ctx(Some("MelvorBase:OakTree"), None)),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    },
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:WoodcuttingAction".to_string(),
                            name: "FlatOnHitItemChance".to_string(),
                        },
                        value: 0.15,
                        local_context: Some(wc_component_ctx(None, Some("MelvorBase:BirdNest"))),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    },
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:MiningAction".to_string(),
                            name: "PercentIncreaseRockBreakChance".to_string(),
                        },
                        value: 0.004,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Mining", "Component": "Action" },
                            "Category": null,
                            "Recipe": null,
                            "Item": null
                        })),
                        from_context: None,
                        condition: None,
                        scaling: Some(TypedData {
                            kind: "MelvorBase:Level".to_string(),
                            data: json!({
                                "Experience": { "Entity": "MelvorBase:Strength", "Component": "Experience" }
                            }),
                        }),
                    },
                ],
                combat_effect: Vec::new(),
            }),
        },
    );

    let mut profile = PlayerProfile::default();
    profile
        .owned_pets
        .insert("MelvorBase:WeatherPet".to_string());
    profile.set_skill_level("MelvorBase:Strength", 50);
    profile.time_weather = TimeWeatherConfig::AverageFullCycle;

    let loadout = SkillLoadout::default();

    // 1. Under AverageFullCycle: Night = 1/2 (0.30 * 0.5 = 0.15), Rain = 1/10 (0.50 * 0.1 = 0.05) -> total = 0.20
    let wc_oak = ModifierContext::for_skill("MelvorBase:Woodcutting")
        .with_recipe("MelvorBase:OakTree")
        .with_item("MelvorBase:BirdNest");
    let avg_stats = aggregate_stats(&catalog, &profile, &loadout, &wc_oak);
    let xp_avg = avg_stats.component("MelvorBase:Experience", "PercentXPGained");
    assert!(
        approx_eq(xp_avg.final_value, 0.20, 1e-9),
        "expected AverageFullCycle XP bonus 0.20 (0.15 Night + 0.05 Rain), got {}",
        xp_avg.final_value
    );
    assert!(approx_eq(
        avg_stats.component_value("MelvorBase:WoodcuttingAction", "DoublingChance"),
        0.20,
        1e-9
    ));
    assert!(approx_eq(
        avg_stats.component_value("MelvorBase:WoodcuttingAction", "FlatOnHitItemChance"),
        0.15,
        1e-9
    ));

    // 2. Pinned to Night + Rain -> full 0.30 + 0.50 = 0.80
    let pinned_night_rain = wc_oak.clone().with_time_weather(TimeWeatherConfig::Pinned {
        day_segment: Some("MelvorBase:Night".to_string()),
        weather_type: Some("MelvorBase:Rain".to_string()),
    });
    let nr_stats = aggregate_stats(&catalog, &profile, &loadout, &pinned_night_rain);
    assert!(approx_eq(
        nr_stats.component_value("MelvorBase:Experience", "PercentXPGained"),
        0.80,
        1e-9
    ));

    // 3. Pinned to Day + Clear -> neither Night nor Rain matches -> 0.0
    let pinned_day_clear = wc_oak.clone().with_time_weather(TimeWeatherConfig::Pinned {
        day_segment: Some("MelvorBase:Day".to_string()),
        weather_type: Some("MelvorBase:Clear".to_string()),
    });
    let dc_stats = aggregate_stats(&catalog, &profile, &loadout, &pinned_day_clear);
    assert!(approx_eq(
        dc_stats.component_value("MelvorBase:Experience", "PercentXPGained"),
        0.0,
        1e-9
    ));

    // 4. Non-matching Recipe (NormalTree) and non-matching Item (NormalLog) -> 0.0 for both scoped modifiers!
    let wc_normal = ModifierContext::for_skill("MelvorBase:Woodcutting")
        .with_recipe("MelvorBase:NormalTree")
        .with_item("MelvorBase:NormalLog");
    let normal_stats = aggregate_stats(&catalog, &profile, &loadout, &wc_normal);
    assert!(approx_eq(
        normal_stats.component_value("MelvorBase:WoodcuttingAction", "DoublingChance"),
        0.0,
        1e-9
    ));
    assert!(approx_eq(
        normal_stats.component_value("MelvorBase:WoodcuttingAction", "FlatOnHitItemChance"),
        0.0,
        1e-9
    ));

    // 5. Mining context: Woodcutting XP modifier does NOT leak into Mining, and Strength level scaling (50 * 0.004 = 0.20) applies!
    let mining_ctx = ModifierContext::for_skill("MelvorBase:Mining");
    let mining_stats = aggregate_stats(&catalog, &profile, &loadout, &mining_ctx);
    assert!(approx_eq(
        mining_stats.component_value("MelvorBase:Experience", "PercentXPGained"),
        0.0,
        1e-9
    ));
    let rock_break =
        mining_stats.component("MelvorBase:MiningAction", "PercentIncreaseRockBreakChance");
    assert!(approx_eq(rock_break.final_value, 0.20, 1e-9));
    assert_eq!(rock_break.contributions.len(), 1);
    assert!(approx_eq(
        rock_break.contributions[0].scaling_factor,
        50.0,
        1e-9
    ));
}

#[test]
fn test_autoeat_lethal_oneshot_and_depletion() {
    // Verify base constants match docs/formula-spec.md §4.1
    assert!(approx_eq(BASE_AUTO_EAT_THRESHOLD, 0.25, 1e-12));
    assert!(approx_eq(BASE_AUTO_EAT_LIMIT, 1.0, 1e-12));
    assert!(approx_eq(BASE_AUTO_EAT_EFFICIENCY, 1.0, 1e-12));

    // Scenario 1: Exact Auto-Eat threshold, efficiency, and floor(needed / heal) count
    // MaxHP = 1000, AutoEat2 (+0.05 threshold, +0.05 efficiency) -> threshold = 0.30 (300 HP),
    // limit = 1.00 (1000 HP), efficiency = 1.05, food_healing = 100 -> auto_eat_healing = floor(105) = 105.
    let cfg = AutoEatConfig {
        max_hp: 1000.0,
        threshold_fraction: 0.30,
        limit_fraction: 1.00,
        efficiency: 1.05,
        food_healing: 100.0,
        food_preservation_chance: 0.0,
        infinite_food: false,
    };
    assert!(approx_eq(cfg.threshold_hp(), 300.0, 1e-9));
    assert!(approx_eq(cfg.limit_hp(), 1000.0, 1e-9));
    assert!(approx_eq(cfg.auto_eat_healing(), 105.0, 1e-9));
    assert!(approx_eq(cfg.safe_max_hit(), 300.0, 1e-9));

    let mut state = AutoEatState::new(1000.0, 20);
    // Hit for 699 -> HP drops to 301 (> 300 threshold) -> NO Auto-Eat trigger
    let out0 = state.apply_damage(699.0, &cfg);
    assert!(out0.survived);
    assert_eq!(out0.triggers, 0);
    assert_eq!(out0.food_eaten, 0);
    assert!(approx_eq(out0.hp_after, 301.0, 1e-9));
    assert!(!out0.lethal_oneshot);
    assert!(!out0.food_exhausted);

    // Hit for 61 -> HP drops from 301 to 240 (<= 300 threshold, > 0) -> triggers Auto-Eat!
    // needed_hp = 1000 - 240 = 760. qty = max(1, floor(760 / 105)) = 7.
    // Heals 7 * 105 = 735 -> hp_after = 240 + 735 = 975. Remaining food: 20 - 7 = 13.
    let out1 = state.apply_damage(61.0, &cfg);
    assert!(out1.survived);
    assert_eq!(out1.triggers, 1);
    assert_eq!(out1.food_eaten, 7);
    assert!(approx_eq(out1.hp_after, 975.0, 1e-9));
    assert!(!out1.lethal_oneshot);
    assert!(!out1.food_exhausted);
    assert_eq!(state.food_remaining, 13);

    // Verify FoodPreservationChance (100% preservation): single batch roll preserves all eaten food!
    let mut preserve_cfg = cfg.clone();
    preserve_cfg.food_preservation_chance = 1.0;
    let out_pres = state.apply_damage(735.0, &preserve_cfg); // 975 - 735 = 240 -> eats 7, preserves all 7!
    assert!(out_pres.survived);
    assert_eq!(out_pres.triggers, 1);
    assert_eq!(out_pres.food_eaten, 7);
    assert!(approx_eq(out_pres.hp_after, 975.0, 1e-9));
    assert_eq!(
        state.food_remaining, 13,
        "preserved batch must not decrement stock"
    );
    assert_eq!(state.total_food_preserved, 7);

    // Scenario 2: Lethal one-shot bypasses Auto-Eat (NewValue == 0 -> Auto-Eat does NOT fire!)
    // Standing at threshold_hp + 1 = 301 with 50 food remaining; hit for 301 (>= current_hp) kills instantly!
    let mut oneshot_state = AutoEatState::new(301.0, 50);
    let lethal1 = oneshot_state.apply_damage(301.0, &cfg);
    assert!(!lethal1.survived);
    assert!(lethal1.lethal_oneshot);
    assert_eq!(lethal1.triggers, 0);
    assert_eq!(lethal1.food_eaten, 0);
    assert!(approx_eq(lethal1.hp_after, 0.0, 1e-9));
    assert!(!lethal1.food_exhausted);
    assert_eq!(oneshot_state.food_remaining, 50);

    // Also lethal when below safe margin (current_hp = 250 <= threshold_hp = 300) and hit >= current_hp (300 >= 250)
    let mut margin_state = AutoEatState::new(250.0, 50);
    let lethal2 = margin_state.apply_damage(300.0, &cfg);
    assert!(!lethal2.survived);
    assert!(lethal2.lethal_oneshot);
    assert_eq!(lethal2.triggers, 0);
    assert_eq!(lethal2.food_eaten, 0);
    assert!(approx_eq(lethal2.hp_after, 0.0, 1e-9));

    // Scenario 3: Depleting remaining food mid-hit -> food_exhausted = true, then subsequent lethal hit kills player
    // MaxHP = 1000, threshold = 300, auto_eat_healing = 105, starting with only 2 food left.
    let mut deplete_state = AutoEatState::new(1000.0, 2);
    // Hit for 900 -> HP drops to 100 (<= 300). Needs 8 food, only 2 available -> eats 2 (+210 HP -> 310 HP), food_remaining = 0!
    let mid = deplete_state.apply_damage(900.0, &cfg);
    assert!(mid.survived);
    assert_eq!(mid.triggers, 1);
    assert_eq!(mid.food_eaten, 2);
    assert!(approx_eq(mid.hp_after, 310.0, 1e-9));
    assert!(!mid.lethal_oneshot);
    assert!(mid.food_exhausted);
    assert_eq!(deplete_state.food_remaining, 0);

    // Next hit drops HP from 310 to 150 (<= 300), but 0 food left -> survives hit at 150 HP with food_exhausted = true
    let dry = deplete_state.apply_damage(160.0, &cfg);
    assert!(dry.survived);
    assert_eq!(dry.triggers, 0);
    assert_eq!(dry.food_eaten, 0);
    assert!(approx_eq(dry.hp_after, 150.0, 1e-9));
    assert!(dry.food_exhausted);

    // Subsequent lethal damage (150 >= 150) kills the player due to food exhaustion!
    let kill = deplete_state.apply_damage(150.0, &cfg);
    assert!(!kill.survived);
    assert_eq!(kill.triggers, 0);
    assert_eq!(kill.food_eaten, 0);
    assert!(approx_eq(kill.hp_after, 0.0, 1e-9));
    assert!(kill.food_exhausted);
    assert!(!kill.lethal_oneshot);
}

#[test]
fn test_all_secondary_sources_and_global_buff_displacement() {
    let mut catalog = base_time_weather_catalog();

    // Prayer slot + Prayer
    catalog.prayer_slots.insert(
        "MelvorBase:CombatSlot1".to_string(),
        PrayerSlot {
            id: "MelvorBase:CombatSlot1".to_string(),
            fits_type: "MelvorBase:CombatPrayer".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    catalog.prayers.insert(
        "MelvorBase:Guard".to_string(),
        Prayer {
            id: "MelvorBase:Guard".to_string(),
            display_name: "Guard".to_string(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:CombatPrayer".to_string(),
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Character".to_string(),
                        name: "FlatCombatStatValue".to_string(),
                    },
                    value: 10.0,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                        "CombatStat": "MelvorBase:StabDefenceBonus"
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                combat_effect: Vec::new(),
            }),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".to_string(),
                quantity: 1,
            },
            consumes_on: None,
            unlock_requirements: Vec::new(),
        },
    );

    // Food with passive bonus (active when stock > 0, dropped when quantity_override == Some(0))
    let mut food = empty_item("MelvorBase:BuffPie", "Buff Pie");
    food.capabilities.food = Some(FoodCapability {
        base_healing: 50,
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:Character".to_string(),
                    name: "PercentMaxHit".to_string(),
                },
                value: 0.08,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            combat_effect: Vec::new(),
        }),
        bonuses_component: None,
    });
    catalog.items.insert(food.id.clone(), food);

    // Mastery Guild Bonus unlocked via mastery_guild_ranks
    catalog.mastery_guild_bonuses.insert(
        "MelvorBase:FarmingRank2".to_string(),
        MasteryGuildBonus {
            id: "MelvorBase:FarmingRank2".to_string(),
            skill_id: Some("MelvorBase:Farming".to_string()),
            display_name: "Farming Rank 2".to_string(),
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::MasteryGuildRank {
                    skill_id: "MelvorBase:Farming".to_string(),
                    rank_id: "MelvorBase:ApprenticeFarmer".to_string(),
                },
            }],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                items: Vec::new(),
                currencies: Vec::new(),
                bonuses: Some(ModifierBundle {
                    global: Vec::new(),
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:Experience".to_string(),
                            name: "PercentXPGained".to_string(),
                        },
                        value: 0.10,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Farming", "Component": "Experience" }
                        })),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    combat_effect: Vec::new(),
                }),
            },
        },
    );

    // Astrology Constellation with 2 unlocked minor nodes + PerMinorNodeBonuses (* 2)
    catalog.astrology_nodes.insert(
        "MelvorBase:Minor1".to_string(),
        AstrologyNode {
            id: "MelvorBase:Minor1".to_string(),
            display_name: "Minor 1".to_string(),
            node_type: "Minor".to_string(),
            description: None,
            bonuses: Some(ModifierBundle {
                global: vec![GlobalModifier {
                    stat_group: "GlobalFlatAutoEatThreshold".to_string(),
                    value: 0.05,
                    condition: None,
                    scaling: None,
                }],
                component: Vec::new(),
                combat_effect: Vec::new(),
            }),
            unlock_requirements: Vec::new(),
        },
    );
    catalog.astrology_nodes.insert(
        "MelvorBase:Minor2".to_string(),
        AstrologyNode {
            id: "MelvorBase:Minor2".to_string(),
            display_name: "Minor 2".to_string(),
            node_type: "Minor".to_string(),
            description: None,
            bonuses: None,
            unlock_requirements: Vec::new(),
        },
    );
    catalog.astrology_constellations.insert(
        "MelvorBase:Deedree".to_string(),
        AstrologyConstellation {
            id: "MelvorBase:Deedree".to_string(),
            display_name: "Deedree".to_string(),
            icon: String::new(),
            base_experience: 10.0,
            base_interval: 3000.0,
            base_knowledge: 1.0,
            minor_node_unlock_knowledge: vec![10, 20],
            minor_nodes: vec![
                "MelvorBase:Minor1".to_string(),
                "MelvorBase:Minor2".to_string(),
            ],
            minor_nodes_per_major_node: 3,
            major_nodes: Vec::new(),
            star_nodes: Vec::new(),
            events: Vec::new(),
            entities: Vec::new(),
            per_minor_node_bonuses: Some(ModifierBundle {
                global: vec![GlobalModifier {
                    stat_group: "GlobalPercentXpGained".to_string(),
                    value: 0.01,
                    condition: None,
                    scaling: None,
                }],
                component: Vec::new(),
                combat_effect: Vec::new(),
            }),
            requirements: Vec::new(),
            secondary_requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );

    // Farming plot + crop with BonusesWhenGrown + Watering
    catalog.farming_categories.insert(
        "MelvorBase:Flowers".to_string(),
        FarmingCategory {
            id: "MelvorBase:Flowers".to_string(),
            display_name: "Flowers".to_string(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: true,
            can_compost: true,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:FarmingAction".to_string(),
                    name: "FlatDiseaseProtection".to_string(),
                },
                value: 15.0,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" },
                    "Plot": "Placeholder:Placeholder"
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_plots.insert(
        "MelvorBase:FlowerPlot1".to_string(),
        FarmingPlot {
            id: "MelvorBase:FlowerPlot1".to_string(),
            display_name: "Flower Plot 1".to_string(),
            category: "MelvorBase:Flowers".to_string(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_recipes.insert(
        "MelvorBase:Marigold".to_string(),
        FarmingRecipe {
            id: "MelvorBase:Marigold".to_string(),
            display_name: "Marigold".to_string(),
            icon: String::new(),
            category: "MelvorBase:Flowers".to_string(),
            base_experience: 40.0,
            base_interval: 86400000.0,
            product: ItemQty {
                item_id: "MelvorBase:NormalLog".to_string(),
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
            grown_interval: 0.0,
            bonuses_when_grown: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Experience".to_string(),
                        name: "PercentXPGained".to_string(),
                    },
                    value: 0.10,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Farming", "Component": "Experience" }
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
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

    // Ranching Animal + Variant (GlobalBonuses + SelfBonuses) + EnclosureUpgrade + PackSatisfactionBonuses
    catalog.ranching_animal_variants.insert(
        "MelvorBase:GoldenChicken".to_string(),
        RanchingAnimalVariant {
            id: "MelvorBase:GoldenChicken".to_string(),
            display_name: "Golden Chicken".to_string(),
            icon: String::new(),
            requirements: Vec::new(),
            self_bonuses: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:RanchingAction".to_string(),
                    name: "PercentProductQuantity".to_string(),
                },
                value: 0.25,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Ranching", "Component": "Passive" },
                    "Animal": null,
                    "Item": null
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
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
    catalog.ranching_animals.insert(
        "MelvorBase:Chicken".to_string(),
        RanchingAnimal {
            id: "MelvorBase:Chicken".to_string(),
            display_name: "Chicken".to_string(),
            display_name_plural: None,
            icon: String::new(),
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 3600000.0,
            lifespan_interval: 86400000.0,
            product_interval: 3600000.0,
            base_variant: Some("MelvorBase:GoldenChicken".to_string()),
            variants: Vec::new(),
            products: Vec::new(),
            eats: Vec::new(),
            treats: Vec::new(),
            requires_pets: false,
            pack_satisfaction_bonuses: vec![
                PackSatisfactionBonus {
                    id: "MelvorBase:Pack2".to_string(),
                    animal_count: 2,
                    satisfaction: 0.20,
                },
                PackSatisfactionBonus {
                    id: "MelvorBase:Pack4".to_string(),
                    animal_count: 4,
                    satisfaction: 0.30,
                },
                PackSatisfactionBonus {
                    id: "MelvorBase:Pack6".to_string(),
                    animal_count: 6,
                    satisfaction: 0.50,
                },
            ],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );
    catalog.ranching_enclosure_upgrades.insert(
        "MelvorBase:AshenSupport".to_string(),
        RanchingEnclosureUpgrade {
            id: "MelvorBase:AshenSupport".to_string(),
            display_name: "Ashen Support".to_string(),
            icon: String::new(),
            bonuses: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:RanchingAction".to_string(),
                    name: "EnclosureMaintenanceSkipChance".to_string(),
                },
                value: 0.25,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Ranching", "Component": "Passive" },
                    "Animal": null,
                    "Item": null
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Hunting Animal + Journal Bonus + BaitModifierTemplate + TraplessBonuses + HuntingTrap
    catalog.hunting_journal_bonuses.insert(
        "MelvorBase:Level2".to_string(),
        HuntingJournalBonus {
            id: "MelvorBase:Level2".to_string(),
            unlock_level: 2,
            journal_modifier_template: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:HuntingAction".to_string(),
                    name: "FlatTrappingSuccessChance".to_string(),
                },
                value: 0.01,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Hunting", "Component": "Action" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
        },
    );
    catalog.hunting_journal_bonuses.insert(
        "MelvorBase:Level5".to_string(),
        HuntingJournalBonus {
            id: "MelvorBase:Level5".to_string(),
            unlock_level: 5,
            journal_modifier_template: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:HuntingAction".to_string(),
                    name: "FlatTrappingSuccessChance".to_string(),
                },
                value: 0.05,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Hunting", "Component": "Action" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
        },
    );
    catalog.hunting_animals.insert(
        "MelvorBase:WildChicken".to_string(),
        HuntingAnimal {
            id: "MelvorBase:WildChicken".to_string(),
            display_name: "Wild Chicken".to_string(),
            icon: String::new(),
            location: "MelvorBase:Bushlands".to_string(),
            tool: None,
            preferred_bait: Some("MelvorBase:SeedBait".to_string()),
            bait_modifier_template: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:HuntingAction".to_string(),
                    name: "PercentTrappingInterval".to_string(),
                },
                value: -0.10,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Hunting", "Component": "Action" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            trap_type: Some("MelvorBase:Snare".to_string()),
            base_experience: 10.0,
            log_to_journal: true,
            base_journal_tracking_experience: 1.0,
            base_journal_trapping_experience: 5.0,
            base_min_tracking_steps: 2,
            base_max_tracking_steps: 4,
            base_min_track_interval: 2000.0,
            base_max_track_interval: 3000.0,
            base_min_trap_interval: 2000.0,
            base_max_trap_interval: 3000.0,
            base_track_success_chance: 0.7,
            base_trap_success_chance: 0.7,
            products: Vec::new(),
            surveying_products: Vec::new(),
            rare_species: Vec::new(),
            base_rare_species_chance: 0.05,
            enable_trapless: true,
            trapless_bonuses: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:HuntingAction".to_string(),
                    name: "PercentTrappingInterval".to_string(),
                },
                value: 0.25,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Hunting", "Component": "Action" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            trapless_requirements: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let mut snare = empty_item("MelvorBase:BasicSnare", "Basic Snare");
    snare.capabilities.hunting_trap = Some(HuntingTrapCapability {
        trap_type: "MelvorBase:Snare".to_string(),
        trap_bonuses: vec![ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:HuntingAction".to_string(),
                name: "FlatTrappingSuccessChance".to_string(),
            },
            value: 0.04,
            local_context: Some(json!({
                "Component": { "Entity": "MelvorBase:Hunting", "Component": "Action" }
            })),
            from_context: None,
            condition: None,
            scaling: None,
        }],
        fail_bonuses: vec![ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:HuntingAction".to_string(),
                name: "FlatTrappingSuccessChance".to_string(),
            },
            value: 0.02,
            local_context: Some(json!({
                "Component": { "Entity": "MelvorBase:Hunting", "Component": "Action" }
            })),
            from_context: None,
            condition: None,
            scaling: None,
        }],
    });
    catalog.items.insert(snare.id.clone(), snare);

    // Agility Technique DifficultyMetBonuses + Obstacle
    catalog.agility_techniques.insert(
        "MelvorBase:Climbing".to_string(),
        AgilityTechnique {
            id: "MelvorBase:Climbing".to_string(),
            display_name: "Climbing".to_string(),
            icon: String::new(),
            level_cap: 40,
            unlock_requirements: Vec::new(),
            difficulty_met_bonuses: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:Agility".to_string(),
                    name: "RepeatFailedObstacleChance".to_string(),
                },
                value: 0.20,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Agility", "Component": "Action" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            training_location: None,
        },
    );
    catalog.agility_obstacles.insert(
        "MelvorBase:CliffWall".to_string(),
        AgilityObstacle {
            id: "MelvorBase:CliffWall".to_string(),
            display_name: "Cliff Wall".to_string(),
            icon: String::new(),
            base_interval: 3000.0,
            technique: Some("MelvorBase:Climbing".to_string()),
            difficulty: 10.0,
            damage: 15.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: Vec::new(),
        },
    );

    // Thieving Distraction + Heist Bonus (using Placeholder:Placeholder)
    catalog.thieving_locations.insert(
        "MelvorBase:Market".to_string(),
        ThievingLocation {
            id: "MelvorBase:Market".to_string(),
            display_name: "Market".to_string(),
            icon: String::new(),
            available_distractions: vec!["MelvorBase:PebbleSling".to_string()],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.thieving_distractions.insert(
        "MelvorBase:PebbleSling".to_string(),
        ThievingDistraction {
            id: "MelvorBase:PebbleSling".to_string(),
            display_name: "Pebble Sling".to_string(),
            bonuses: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:ThievingAction".to_string(),
                    name: "PercentStunInterval".to_string(),
                },
                value: -0.05,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Thieving", "Component": "Action" },
                    "Category": "Placeholder:Placeholder"
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            requirements: Vec::new(),
            linked_shop_purchase: None,
        },
    );
    catalog.thieving_recipes.insert(
        "MelvorBase:Merchant".to_string(),
        ThievingRecipe {
            id: "MelvorBase:Merchant".to_string(),
            display_name: "Merchant".to_string(),
            icon: String::new(),
            category: "MelvorBase:Market".to_string(),
            recipe_type: None,
            base_experience: 25.0,
            base_interval: 3000.0,
            stages: 3,
            damage: 10,
            perception: 20.0,
            base_currency_loot_chance: 0.5,
            currency_reward: None,
            base_common_loot_chance: 0.5,
            common_drop_table: Vec::new(),
            base_rare_loot_chance: 0.1,
            rare_drop_table: Vec::new(),
            completion_drop_table: Vec::new(),
            heist_bonuses: vec!["MelvorBase:BackDoor".to_string()],
            requirements: Vec::new(),
            access_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.thieving_heist_bonuses.insert(
        "MelvorBase:BackDoor".to_string(),
        ThievingHeistBonus {
            id: "MelvorBase:BackDoor".to_string(),
            display_name: "Back Door".to_string(),
            bonuses: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:ThievingAction".to_string(),
                    name: "FlatStages".to_string(),
                },
                value: -1.0,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Thieving", "Component": "Action" },
                    "Recipe": "Placeholder:Placeholder"
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            requirements: Vec::new(),
        },
    );

    let mut profile = PlayerProfile::default();
    profile.unlock_mastery_guild_rank("MelvorBase:Farming", "MelvorBase:ApprenticeFarmer");
    profile.astrology_constellations.insert(
        "MelvorBase:Deedree".to_string(),
        AstrologyConstellationState {
            knowledge: 50.0,
            unlocked_minor_nodes: BTreeSet::from([
                "MelvorBase:Minor1".to_string(),
                "MelvorBase:Minor2".to_string(),
            ]),
            unlocked_major_nodes: BTreeSet::new(),
        },
    );
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:FlowerPlot1".to_string());
    profile.farming.plot_assignments.insert(
        "MelvorBase:FlowerPlot1".to_string(),
        FarmingPlotAssignment {
            recipe_id: Some("MelvorBase:Marigold".to_string()),
            providing_bonuses: true,
            ..Default::default()
        },
    );
    profile
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land1".to_string());
    profile.ranching.enclosures.insert(
        "MelvorBase:Land1".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:Coop".to_string(),
            active_upgrades: BTreeSet::from(["MelvorBase:AshenSupport".to_string()]),
            animals: vec![RanchingAnimalSlot {
                animal_id: "MelvorBase:Chicken".to_string(),
                variant_id: Some("MelvorBase:GoldenChicken".to_string()),
                count: 4,
            }],
            auto_buy_animals: BTreeSet::new(),
        },
    );
    profile.hunting_journal.insert(
        "MelvorBase:WildChicken".to_string(),
        HuntingAnimalProgress {
            discovered: true,
            journal_level: 3, // unlocks Level2 (+0.01), NOT Level5 (+0.05)
            journal_xp: 100.0,
        },
    );
    profile.set_agility_technique_level("MelvorBase:Climbing", 10);
    profile
        .thieving_distractions
        .insert("MelvorBase:PebbleSling".to_string());
    profile
        .thieving_heist_bonuses
        .insert("MelvorBase:BackDoor".to_string());

    // 1. Combat context: Prayer + Food bonus + Astrology GlobalAutoEatThreshold
    let mut combat_loadout = SkillLoadout::default();
    combat_loadout.prayers.insert(
        "MelvorBase:CombatSlot1".to_string(),
        "MelvorBase:Guard".to_string(),
    );
    combat_loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:BuffPie",
        DepletionMode::Deplete,
    ));
    let mut combat_ctx = ModifierContext::for_combat();
    combat_ctx.combat_stat = Some("MelvorBase:StabDefenceBonus".to_string());
    let c_stats = aggregate_stats(&catalog, &profile, &combat_loadout, &combat_ctx);
    assert!(approx_eq(
        c_stats.component_value("MelvorBase:Character", "FlatCombatStatValue"),
        10.0,
        1e-9
    ));
    assert!(approx_eq(
        c_stats.component_value("MelvorBase:Character", "PercentMaxHit"),
        0.08,
        1e-9
    ));
    assert!(approx_eq(
        c_stats.auto_eat_threshold.final_value,
        0.30,
        1e-9
    ));

    // Depleted food (quantity_override = Some(0)) removes Food passive bonus!
    combat_loadout.food.as_mut().unwrap().quantity_override = Some(0);
    let c_stats_empty_food = aggregate_stats(&catalog, &profile, &combat_loadout, &combat_ctx);
    assert!(approx_eq(
        c_stats_empty_food.component_value("MelvorBase:Character", "PercentMaxHit"),
        0.0,
        1e-9
    ));

    // 2. Farming context: MasteryGuild (+0.10) + Marigold BonusesWhenGrown (+0.10) + Astrology PerMinorNode (2*0.01 = 0.02) + Ranching GoldenChicken Global (+0.03) = 0.25!
    let mut farm_ctx = ModifierContext::for_skill("MelvorBase:Farming")
        .with_farming_plot("MelvorBase:FlowerPlot1");
    farm_ctx.farming_watered = true;
    let f_stats = aggregate_stats(&catalog, &profile, &SkillLoadout::default(), &farm_ctx);
    assert!(
        approx_eq(
            f_stats.component_value("MelvorBase:Experience", "PercentXPGained"),
            0.25,
            1e-9
        ),
        "expected Farming PercentXPGained = 0.25, got {}",
        f_stats.component_value("MelvorBase:Experience", "PercentXPGained")
    );
    assert!(approx_eq(
        f_stats.component_value("MelvorBase:FarmingAction", "FlatDiseaseProtection"),
        15.0,
        1e-9
    ));

    // With displace_global_buffs = true: drops Marigold (+0.10) AND GoldenChicken Global (+0.03) -> 0.12!
    let displaced_ctx = farm_ctx.clone().with_displace_global_buffs(true);
    let f_displaced = aggregate_stats(&catalog, &profile, &SkillLoadout::default(), &displaced_ctx);
    assert!(
        approx_eq(
            f_displaced.component_value("MelvorBase:Experience", "PercentXPGained"),
            0.12,
            1e-9
        ),
        "expected displaced Farming PercentXPGained = 0.12, got {}",
        f_displaced.component_value("MelvorBase:Experience", "PercentXPGained")
    );

    // 3. Ranching context: PackSatisfactionBonuses (count=4 -> 0.20 + 0.30 = 0.50), EnclosureUpgrade (+0.25), Variant SelfBonuses (+0.25)
    let mut ranch_ctx = ModifierContext::for_skill("MelvorBase:Ranching")
        .with_ranching_animal("MelvorBase:Land1", "MelvorBase:Chicken");
    ranch_ctx.ranching_variant_id = Some("MelvorBase:GoldenChicken".to_string());
    let r_stats = aggregate_stats(&catalog, &profile, &SkillLoadout::default(), &ranch_ctx);
    assert!(approx_eq(
        r_stats.component_value("MelvorBase:RanchingAction", "PercentProductQuantity"),
        0.25,
        1e-9
    ));
    assert!(approx_eq(
        r_stats.component_value(
            "MelvorBase:RanchingAction",
            "EnclosureMaintenanceSkipChance"
        ),
        0.25,
        1e-9
    ));
    let pack = r_stats
        .ranching_pack_satisfaction
        .as_ref()
        .expect("expected ranching_pack_satisfaction");
    assert!(approx_eq(pack.final_value, 0.50, 1e-9));
    assert_eq!(pack.contributions.len(), 2);

    // 4. Hunting context: Journal Level 3 (+0.01) + Snare Trap (+0.04) + 2 Trap Fails (2*0.02 = +0.04) = 0.09, Bait (-0.10)
    let mut hunt_loadout = SkillLoadout {
        trap: Some(ConsumableSlotConfig::new(
            "MelvorBase:BasicSnare",
            DepletionMode::Infinite,
        )),
        bait: Some(ConsumableSlotConfig::new(
            "MelvorBase:SeedBait",
            DepletionMode::Infinite,
        )),
        ..Default::default()
    };
    let mut hunt_ctx = ModifierContext::for_skill("MelvorBase:Hunting")
        .with_hunting_animal("MelvorBase:WildChicken");
    hunt_ctx.hunting_trap_fail_count = 2;
    let h_stats = aggregate_stats(&catalog, &profile, &hunt_loadout, &hunt_ctx);
    assert!(approx_eq(
        h_stats.component_value("MelvorBase:HuntingAction", "FlatTrappingSuccessChance"),
        0.09,
        1e-9
    ));
    assert!(approx_eq(
        h_stats.component_value("MelvorBase:HuntingAction", "PercentTrappingInterval"),
        -0.10,
        1e-9
    ));

    // Trapless mode removes trap/fail bonuses and applies TraplessBonuses (+0.25)
    hunt_loadout.trapless_enabled = true;
    let h_trapless = aggregate_stats(&catalog, &profile, &hunt_loadout, &hunt_ctx);
    assert!(approx_eq(
        h_trapless.component_value("MelvorBase:HuntingAction", "FlatTrappingSuccessChance"),
        0.01, // only Journal Level 2!
        1e-9
    ));
    assert!(approx_eq(
        h_trapless.component_value("MelvorBase:HuntingAction", "PercentTrappingInterval"),
        0.15, // -0.10 bait + 0.25 trapless
        1e-9
    ));

    // 5. Agility DifficultyMetBonuses (Climbing level 10 >= difficulty 10 -> +0.20 RepeatFailedObstacleChance)
    let agi_ctx = ModifierContext::for_skill("MelvorBase:Agility")
        .with_agility_obstacle("MelvorBase:CliffWall");
    let agi_stats = aggregate_stats(&catalog, &profile, &SkillLoadout::default(), &agi_ctx);
    assert!(approx_eq(
        agi_stats.component_value("MelvorBase:Agility", "RepeatFailedObstacleChance"),
        0.20,
        1e-9
    ));
    // Below difficulty (level 9 < 10) -> 0.0
    profile.set_agility_technique_level("MelvorBase:Climbing", 9);
    let agi_low = aggregate_stats(&catalog, &profile, &SkillLoadout::default(), &agi_ctx);
    assert!(approx_eq(
        agi_low.component_value("MelvorBase:Agility", "RepeatFailedObstacleChance"),
        0.0,
        1e-9
    ));

    // 6. Thieving Distraction & Heist Bonus (scoped via Placeholder substitution)
    let thiev_ctx = ModifierContext::for_skill("MelvorBase:Thieving")
        .with_recipe("MelvorBase:Merchant")
        .with_category("MelvorBase:Market");
    let t_stats = aggregate_stats(&catalog, &profile, &SkillLoadout::default(), &thiev_ctx);
    assert!(approx_eq(
        t_stats.component_value("MelvorBase:ThievingAction", "PercentStunInterval"),
        -0.05,
        1e-9
    ));
    assert!(approx_eq(
        t_stats.component_value("MelvorBase:ThievingAction", "FlatStages"),
        -1.0,
        1e-9
    ));
}

#[test]
fn test_unmodeled_modifiers_clamping_and_zero_bonfires() {
    let mut catalog = base_time_weather_catalog();

    // Inject a FiremakingBonfire directly into catalog to prove aggregator NEVER applies bonfires!
    catalog.firemaking_bonfires.insert(
        "MelvorBase:Redwood".to_string(),
        FiremakingBonfire {
            id: "MelvorBase:Redwood".to_string(),
            display_name: "Redwood Bonfire".to_string(),
            icon: String::new(),
            max_duration: 3600000.0,
            bonuses: Some(ModifierBundle {
                global: vec![GlobalModifier {
                    stat_group: "GlobalPercentXpGained".to_string(),
                    value: 9.99,
                    condition: None,
                    scaling: None,
                }],
                component: Vec::new(),
                combat_effect: Vec::new(),
            }),
            requirements: Vec::new(),
        },
    );

    // Inject catalog schema warnings (unmodeled modifier + unrelated field warning)
    catalog.unmodeled_schema_warnings.push(SchemaWarning {
        kind: SchemaWarningKind::UnknownModifier,
        path: "Item.FutureRing.Bonuses[0]".to_string(),
        key: "MelvorBase:FutureSkill::FutureStat".to_string(),
        detail: "Future patch modifier".to_string(),
    });
    catalog.unmodeled_schema_warnings.push(SchemaWarning {
        kind: SchemaWarningKind::UnknownField,
        path: "Package".to_string(),
        key: "FutureFlag".to_string(),
        detail: "Unrelated field".to_string(),
    });

    // Inject excessive AutoEatThreshold (+0.90) + DoublingChance (+1.40) to test clamping & clamped_from!
    catalog.pets.insert(
        "MelvorBase:OvercapPet".to_string(),
        Pet {
            id: "MelvorBase:OvercapPet".to_string(),
            display_name: "Overcap Pet".to_string(),
            skill_id: None,
            description: None,
            icon: String::new(),
            bonuses: Some(ModifierBundle {
                global: vec![GlobalModifier {
                    stat_group: "GlobalFlatAutoEatThreshold".to_string(),
                    value: 0.90,
                    condition: None,
                    scaling: None,
                }],
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:WoodcuttingAction".to_string(),
                        name: "DoublingChance".to_string(),
                    },
                    value: 1.40,
                    local_context: Some(wc_component_ctx(None, None)),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                combat_effect: Vec::new(),
            }),
        },
    );

    let mut profile = PlayerProfile::default();
    profile
        .owned_pets
        .insert("MelvorBase:OvercapPet".to_string());

    let ctx = ModifierContext::for_skill("MelvorBase:Woodcutting");
    let stats = aggregate_stats(&catalog, &profile, &SkillLoadout::default(), &ctx);

    // Zero Bonfire contribution!
    assert!(approx_eq(
        stats.global("GlobalPercentXpGained").final_value,
        0.0,
        1e-9
    ));

    // AutoEatThreshold clamped from 0.25 + 0.90 = 1.15 -> 1.00
    assert!(approx_eq(stats.auto_eat_threshold.final_value, 1.0, 1e-9));
    assert!(
        stats
            .auto_eat_threshold
            .clamped_from
            .is_some_and(|v| approx_eq(v, 1.15, 1e-9)),
        "expected clamped_from Some(1.15), got {:?}",
        stats.auto_eat_threshold.clamped_from
    );

    // Standalone probability DoublingChance clamped from 1.40 -> 1.00
    let dbl = stats.component("MelvorBase:WoodcuttingAction", "DoublingChance");
    assert!(approx_eq(dbl.final_value, 1.0, 1e-9));
    assert!(
        dbl.clamped_from.is_some_and(|v| approx_eq(v, 1.40, 1e-9)),
        "expected clamped_from Some(1.40), got {:?}",
        dbl.clamped_from
    );

    // UnknownModifier warning surfaced cleanly!
    assert!(
        stats
            .unmodeled_modifiers
            .iter()
            .any(|w| w.key == "MelvorBase:FutureSkill::FutureStat"),
        "expected FutureStat in unmodeled_modifiers, got {:?}",
        stats.unmodeled_modifiers
    );
}

#[path = "support/real_catalog.rs"]
mod installed;
use installed::real_catalog;

#[test]
fn test_real_melvor_base_catalog_stats_and_autoeat() {
    let Some(catalog) = real_catalog() else {
        return;
    };

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Strength", 40);
    profile.set_shop_purchase("MelvorBase:AutoEat2", 1);
    profile.set_shop_purchase("MelvorBase:AutoEat3", 1);
    profile.astrology_constellations.insert(
        "MelvorBase:Terra".to_string(),
        AstrologyConstellationState {
            knowledge: 1000.0,
            unlocked_minor_nodes: BTreeSet::new(),
            unlocked_major_nodes: BTreeSet::from(["MelvorBase:TerraMajor2".to_string()]),
        },
    );

    // Equip 3 pieces of real AirWizard set in Combat loadout
    let combat_loadout = SkillLoadout {
        equipment: BTreeMap::from([
            (
                "MelvorBase:Helmet".to_string(),
                "MelvorBase:AirWizardHat".to_string(),
            ),
            (
                "MelvorBase:Torso".to_string(),
                "MelvorBase:AirWizardRobes".to_string(),
            ),
            (
                "MelvorBase:Legs".to_string(),
                "MelvorBase:AirWizardBottoms".to_string(),
            ),
        ]),
        ..Default::default()
    };

    let combat_ctx = ModifierContext::for_combat().with_element("MelvorBase:Air");
    let c_stats = aggregate_stats(catalog, &profile, &combat_loadout, &combat_ctx);

    // AutoEat2 (+0.05/+0.05) + AutoEat3 (+0.05/+0.05) -> Threshold 0.35, Efficiency 1.10, Limit 1.00
    assert!(approx_eq(
        c_stats.auto_eat_threshold.final_value,
        0.35,
        1e-9
    ));
    assert!(approx_eq(
        c_stats.auto_eat_efficiency.final_value,
        1.10,
        1e-9
    ));
    assert!(approx_eq(c_stats.auto_eat_limit.final_value, 1.00, 1e-9));

    // AirWizard 3-piece set bonus: +0.02 RunePreservationChance for Air element
    let rune_pres = c_stats.component("MelvorBase:MagicSpell", "RunePreservationChance");
    assert!(
        rune_pres
            .contributions
            .iter()
            .any(|c| c.source_kind == ModifierSourceKind::SetBonus
                && c.source_id == "MelvorBase:AirWizard"
                && approx_eq(c.effective_value, 0.02, 1e-9)),
        "expected AirWizard SetBonus contribution in {rune_pres:?}"
    );

    // Mining: TerraMajor2 scales +0.004 * Strength(40) = +0.16 PercentIncreaseRockBreakChance
    let mining_ctx = ModifierContext::for_skill("MelvorBase:Mining");
    let m_stats = aggregate_stats(catalog, &profile, &SkillLoadout::default(), &mining_ctx);
    let rock_break = m_stats.component("MelvorBase:MiningAction", "PercentIncreaseRockBreakChance");
    assert!(
        approx_eq(rock_break.final_value, 0.16, 1e-9),
        "expected TerraMajor2 Strength*0.004 = 0.16, got {}",
        rock_break.final_value
    );

    // Real Toolbelt SetBonus: 3-piece EliteWoodcuttingGear triggers SetBonus on Woodcutting toolbelt!
    if let Some(wc_set) = catalog
        .equipment_set_bonuses
        .get("MelvorBase:EliteWoodcuttingGear")
    {
        let mut wc_loadout = SkillLoadout::default();
        for item_id in &wc_set.items {
            if let Some(slot_id) = catalog
                .items
                .get(item_id)
                .and_then(|i| i.capabilities.toolbelt.as_ref())
                .map(|tb| tb.fits_in_slot.clone())
            {
                wc_loadout.toolbelt.insert(slot_id, item_id.clone());
            }
        }
        let wc_ctx = ModifierContext::for_skill("MelvorBase:Woodcutting");
        let wc_stats = aggregate_stats(catalog, &profile, &wc_loadout, &wc_ctx);
        let has_set_contrib = wc_stats.component_stats.values().any(|bd| {
            bd.contributions.iter().any(|c| {
                c.source_kind == ModifierSourceKind::SetBonus
                    && c.source_id == "MelvorBase:EliteWoodcuttingGear"
            })
        });
        assert!(
            has_set_contrib,
            "expected EliteWoodcuttingGear toolbelt SetBonus contribution"
        );
    }

    // End-to-end build_auto_eat_config from real food + AutoEat2 & AutoEat3
    if let Some((food_id, food_item)) = catalog.items.iter().find(|(_, it)| {
        it.capabilities
            .food
            .as_ref()
            .is_some_and(|f| f.base_healing >= 20)
    }) {
        let mut ae_loadout = combat_loadout.clone();
        ae_loadout.food = Some(ConsumableSlotConfig::new(
            food_id.clone(),
            DepletionMode::Deplete,
        ));
        let ae_stats = aggregate_stats(catalog, &profile, &ae_loadout, &combat_ctx);
        let ae_cfg = ae_stats.build_auto_eat_config(catalog, &ae_loadout, 500.0);
        let base_heal = food_item.capabilities.food.as_ref().unwrap().base_healing;
        assert!(approx_eq(ae_cfg.threshold_fraction, 0.35, 1e-9));
        assert!(approx_eq(ae_cfg.efficiency, 1.10, 1e-9));
        assert!(approx_eq(ae_cfg.threshold_hp(), 175.0, 1e-9));
        assert!(ae_cfg.food_healing >= base_heal as f64);

        // Real DesertPlains area effect reduces CombatFood healing by 25%, unless DisableAreaEffect > 0!
        let desert_ctx = combat_ctx
            .clone()
            .with_combat_area("MelvorBase:DesertPlains");
        let desert_stats = aggregate_stats(catalog, &profile, &ae_loadout, &desert_ctx);
        let desert_pct = desert_stats.component("MelvorBase:CombatFood", "PercentHealing");
        assert!(
            desert_pct.contributions.iter().any(|c| {
                c.source_kind == ModifierSourceKind::CombatAreaEffect
                    && c.source_id == "MelvorBase:DesertPlains"
                    && approx_eq(c.effective_value, -0.25, 1e-9)
            }),
            "expected DesertPlains -0.25 CombatFood::PercentHealing, got {desert_pct:?}"
        );
        let desert_ae = desert_stats.build_auto_eat_config(catalog, &ae_loadout, 500.0);
        let expected_reduced = ((base_heal as f64) * 0.75).trunc().max(1.0);
        assert!(
            approx_eq(desert_ae.food_healing, expected_reduced, 1e-9),
            "expected DesertPlains reduced healing {expected_reduced}, got {}",
            desert_ae.food_healing
        );

        // Buy the real ShopPurchase that disables DesertPlains area effect -> restores full healing!
        if let Some(disable_shop_id) = catalog.shop_purchases.values().find_map(|sp| {
            let disables_desert = sp.provides.bonuses.as_ref().is_some_and(|b| {
                b.component.iter().any(|m| {
                    m.stat.stats_type == "MelvorBase:CombatAreas"
                        && m.stat.name == "DisableAreaEffect"
                        && m.local_context
                            .as_ref()
                            .and_then(|lc| lc.get("Area"))
                            .and_then(serde_json::Value::as_str)
                            == Some("MelvorBase:DesertPlains")
                })
            });
            disables_desert.then(|| sp.id.clone())
        }) {
            let mut disabled_profile = profile.clone();
            disabled_profile.set_shop_purchase(disable_shop_id, 1);
            let disabled_stats =
                aggregate_stats(catalog, &disabled_profile, &ae_loadout, &desert_ctx);
            assert!(approx_eq(
                disabled_stats.component_value("MelvorBase:CombatFood", "PercentHealing"),
                0.0,
                1e-9
            ));
            let restored_ae = disabled_stats.build_auto_eat_config(catalog, &ae_loadout, 500.0);
            assert!(approx_eq(restored_ae.food_healing, base_heal as f64, 1e-9));
        }

        // DesertPlains Combat::Food penalty must NOT leak into Agility or Thieving!
        let agi_desert = ModifierContext::for_skill("MelvorBase:Agility")
            .with_combat_area("MelvorBase:DesertPlains");
        let agi_stats = aggregate_stats(catalog, &profile, &ae_loadout, &agi_desert);
        assert!(approx_eq(
            agi_stats.component_value("MelvorBase:CombatFood", "PercentHealing"),
            0.0,
            1e-9
        ));
    }

    // Real BushOvergrowth binds Placeholder:Placeholder to active FlaxBush recipe (and NOT NormalTree)
    if catalog
        .overgrowth_effects
        .contains_key("MelvorBase:BushOvergrowth")
        && catalog
            .woodcutting_recipes
            .contains_key("MelvorBase:FlaxBush")
    {
        let mut bush_ctx =
            ModifierContext::for_skill("MelvorBase:Woodcutting").with_recipe("MelvorBase:FlaxBush");
        bush_ctx
            .active_overgrowth_effects
            .push("MelvorBase:BushOvergrowth".to_string());
        let bush_stats = aggregate_stats(catalog, &profile, &SkillLoadout::default(), &bush_ctx);
        assert!(approx_eq(
            bush_stats.component_value("MelvorBase:WoodcuttingAction", "FlatProductQuantity"),
            1.0,
            1e-9
        ));
        assert!(approx_eq(
            bush_stats.component_value("MelvorBase:WoodcuttingAction", "FlatOnHitItemQuantity"),
            1.0,
            1e-9
        ));
        assert!(approx_eq(
            bush_stats.component_value("MelvorBase:WoodcuttingAction", "FlatOnCutItemQuantity"),
            1.0,
            1e-9
        ));

        let mut tree_ctx = ModifierContext::for_skill("MelvorBase:Woodcutting")
            .with_recipe("MelvorBase:NormalTree");
        tree_ctx
            .active_overgrowth_effects
            .push("MelvorBase:BushOvergrowth".to_string());
        let tree_stats = aggregate_stats(catalog, &profile, &SkillLoadout::default(), &tree_ctx);
        assert!(approx_eq(
            tree_stats.component_value("MelvorBase:WoodcuttingAction", "FlatProductQuantity"),
            0.0,
            1e-9
        ));
    }

    // Real DeedreeMajor3 (`PercentBonusesWhileGrowing = 0.5` for Flowers) activates growing Flower
    // BonusesWhenGrown even when outer query is non-Flower (e.g. an Allotment recipe)!
    if catalog
        .astrology_nodes
        .contains_key("MelvorBase:DeedreeMajor3")
        && catalog.farming_recipes.contains_key("MelvorBase:Marigold")
    {
        let mut farm_profile = PlayerProfile::default();
        farm_profile.astrology_constellations.insert(
            "MelvorBase:Deedree".to_string(),
            AstrologyConstellationState {
                knowledge: 1000.0,
                unlocked_minor_nodes: BTreeSet::new(),
                unlocked_major_nodes: BTreeSet::from(["MelvorBase:DeedreeMajor3".to_string()]),
            },
        );
        farm_profile.farming.plot_assignments.insert(
            "MelvorBase:FlowerPlot1".to_string(),
            FarmingPlotAssignment {
                recipe_id: Some("MelvorBase:Marigold".to_string()),
                providing_bonuses: false,
                ..Default::default()
            },
        );
        let non_flower_farm_ctx =
            ModifierContext::for_skill("MelvorBase:Farming").with_category("MelvorBase:Allotments");
        let f_stats = aggregate_stats(
            catalog,
            &farm_profile,
            &SkillLoadout::default(),
            &non_flower_farm_ctx,
        );
        // Marigold BonusesWhenGrown is +0.10 Farming PercentXPGained; 50% while growing = +0.05!
        assert!(
            approx_eq(
                f_stats.component_value("MelvorBase:Experience", "PercentXPGained"),
                0.05,
                1e-9
            ),
            "expected growing Marigold +0.05 Farming XP on non-Flower query, got {}",
            f_stats.component_value("MelvorBase:Experience", "PercentXPGained")
        );
    }

    // Real cross-collection collision: `MelvorBase:Diamond` exists in BOTH MiningRecipe (`Gem`)
    // and ArtisanRecipe (`Resources`). Verify Crafting resolves `Resources` (not `Gem`).
    if catalog.mining_recipes.contains_key("MelvorBase:Diamond")
        && catalog.artisan_recipes.contains_key("MelvorBase:Diamond")
    {
        assert_eq!(
            catalog.mining_recipes["MelvorBase:Diamond"]
                .category
                .as_deref(),
            Some("MelvorBase:Gem")
        );
        assert_eq!(
            catalog.artisan_recipes["MelvorBase:Diamond"]
                .category
                .as_deref(),
            Some("MelvorBase:Resources")
        );
    }
}

#[test]
fn test_combat_conditions_2h_offhand_and_toolbelt_set_isolation() {
    let mut catalog = base_time_weather_catalog();

    for (slot_id, fits) in [
        ("MelvorBase:Weapon", "MelvorBase:Weapon"),
        ("MelvorBase:Offhand", "MelvorBase:Offhand"),
    ] {
        catalog.equipment_slots.insert(
            slot_id.to_string(),
            EquipmentSlot {
                id: slot_id.to_string(),
                display_name: slot_id.to_string(),
                fits_type: fits.to_string(),
                unlock_requirements: Vec::new(),
            },
        );
    }
    catalog.prayer_slots.insert(
        "MelvorBase:CombatSlot1".to_string(),
        PrayerSlot {
            id: "MelvorBase:CombatSlot1".to_string(),
            fits_type: "MelvorBase:CombatPrayer".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    catalog.prayers.insert(
        "MelvorBase:Protect".to_string(),
        Prayer {
            id: "MelvorBase:Protect".to_string(),
            display_name: "Protect".to_string(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:CombatPrayer".to_string(),
            bonuses: None,
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".to_string(),
                quantity: 1,
            },
            consumes_on: None,
            unlock_requirements: Vec::new(),
        },
    );
    catalog.combat_areas.insert(
        "MelvorBase:DarkCavern".to_string(),
        CombatArea {
            id: "MelvorBase:DarkCavern".to_string(),
            display_name: "Dark Cavern".to_string(),
            icon: String::new(),
            category: "MelvorBase:DarkAreas".to_string(),
            difficulty: None,
            darkness: 10,
            enemies: Vec::new(),
            passives: Vec::new(),
            effect: None,
            rewards: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // 2H weapon with OccupiesSlots = ["MelvorBase:Offhand"] and +0.10 PercentMaxHit
    let mut mallet = empty_item("MelvorBase:StoneMallet", "Stone Mallet");
    mallet.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".to_string(),
        occupies_slots: vec!["MelvorBase:Offhand".to_string()],
        requirements: Vec::new(),
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:Character".to_string(),
                    name: "PercentMaxHit".to_string(),
                },
                value: 0.10,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" }
                })),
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
    });
    catalog.items.insert(mallet.id.clone(), mallet);

    // Shield for 1H + Offhand comparison
    let mut shield = empty_item("MelvorBase:OakShield", "Oak Shield");
    shield.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Offhand".to_string(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock::default(),
        bonuses: None,
        can_equip_quantity: false,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    catalog.items.insert(shield.id.clone(), shield);

    // Pet with 6 conditional combat modifiers:
    // EquipmentSlotEquipped(Offhand), CharacterUsingCombatStyle(Melee), CharacterUsingStance(Powerful),
    // CombatInArea(Category: DarkAreas), FightingSlayerTask, PrayerActive(any), UsingSpell(Gust)
    catalog.pets.insert(
        "MelvorBase:CondPet".to_string(),
        Pet {
            id: "MelvorBase:CondPet".to_string(),
            display_name: "Condition Pet".to_string(),
            skill_id: None,
            description: None,
            icon: String::new(),
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:Character".to_string(),
                            name: "FlatMaxHit".to_string(),
                        },
                        value: 1.0,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" }
                        })),
                        from_context: None,
                        condition: Some(TypedData {
                            kind: "MelvorBase:EquipmentSlotEquipped".to_string(),
                            data: json!({ "Slot": "MelvorBase:Offhand" }),
                        }),
                        scaling: None,
                    },
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:Character".to_string(),
                            name: "FlatMaxHit".to_string(),
                        },
                        value: 2.0,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" }
                        })),
                        from_context: None,
                        condition: Some(TypedData {
                            kind: "MelvorBase:CharacterUsingCombatStyle".to_string(),
                            data: json!({ "Style": "MelvorBase:Melee" }),
                        }),
                        scaling: None,
                    },
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:Character".to_string(),
                            name: "FlatMaxHit".to_string(),
                        },
                        value: 4.0,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" }
                        })),
                        from_context: None,
                        condition: Some(TypedData {
                            kind: "MelvorBase:CharacterUsingStance".to_string(),
                            data: json!({ "Stance": "MelvorBase:Powerful" }),
                        }),
                        scaling: None,
                    },
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:Character".to_string(),
                            name: "FlatMaxHit".to_string(),
                        },
                        value: 8.0,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" }
                        })),
                        from_context: None,
                        condition: Some(TypedData {
                            kind: "MelvorBase:CombatInArea".to_string(),
                            data: json!({ "Area": null, "Category": "MelvorBase:DarkAreas" }),
                        }),
                        scaling: None,
                    },
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:Character".to_string(),
                            name: "FlatMaxHit".to_string(),
                        },
                        value: 16.0,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" }
                        })),
                        from_context: None,
                        condition: Some(TypedData {
                            kind: "MelvorBase:FightingSlayerTask".to_string(),
                            data: json!({}),
                        }),
                        scaling: None,
                    },
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:Character".to_string(),
                            name: "FlatMaxHit".to_string(),
                        },
                        value: 32.0,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" }
                        })),
                        from_context: None,
                        condition: Some(TypedData {
                            kind: "MelvorBase:PrayerActive".to_string(),
                            data: json!({ "Prayer": null }),
                        }),
                        scaling: None,
                    },
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:Character".to_string(),
                            name: "FlatMaxHit".to_string(),
                        },
                        value: 64.0,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" }
                        })),
                        from_context: None,
                        condition: Some(TypedData {
                            kind: "MelvorBase:UsingSpell".to_string(),
                            data: json!({ "Spell": "MelvorBase:Gust" }),
                        }),
                        scaling: None,
                    },
                ],
                combat_effect: Vec::new(),
            }),
        },
    );

    let mut profile = PlayerProfile::default();
    profile.owned_pets.insert("MelvorBase:CondPet".to_string());

    // Equip 2H StoneMallet in BOTH Weapon and Offhand (testing occupied slot dedup & Offhand condition = false!)
    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:StoneMallet".to_string(),
    );
    loadout.equipment.insert(
        "MelvorBase:Offhand".to_string(),
        "MelvorBase:StoneMallet".to_string(),
    );
    loadout.prayers.insert(
        "MelvorBase:CombatSlot1".to_string(),
        "MelvorBase:Protect".to_string(),
    );
    loadout.magic_spell = Some("MelvorBase:Gust".to_string());

    let ctx = ModifierContext::for_combat()
        .with_combat_style("MelvorBase:Melee")
        .with_attack_stance("MelvorBase:Powerful")
        .with_combat_area("MelvorBase:DarkCavern")
        .with_fighting_slayer_task(true);

    let stats_2h = aggregate_stats(&catalog, &profile, &loadout, &ctx);
    // StoneMallet applied ONCE (0.10, NOT 0.20!)
    assert!(approx_eq(
        stats_2h.component_value("MelvorBase:Character", "PercentMaxHit"),
        0.10,
        1e-9
    ));
    // Bitmask: Melee(2) + Powerful(4) + DarkAreas(8) + SlayerTask(16) + Prayer(32) = 62 (Offhand bit 1 and Gust bit 64 are FALSE under Melee!)
    assert!(approx_eq(
        stats_2h.component_value("MelvorBase:Character", "FlatMaxHit"),
        62.0,
        1e-9
    ));

    // Swap to OakShield in Offhand (without 2H weapon) -> Offhand bit 1 turns TRUE (63), Gust bit 64 stays FALSE under Melee!
    loadout.equipment.remove("MelvorBase:Weapon");
    loadout.equipment.insert(
        "MelvorBase:Offhand".to_string(),
        "MelvorBase:OakShield".to_string(),
    );
    let stats_shield = aggregate_stats(&catalog, &profile, &loadout, &ctx);
    assert!(approx_eq(
        stats_shield.component_value("MelvorBase:Character", "FlatMaxHit"),
        63.0,
        1e-9
    ));

    let magic_ctx = ctx.clone().with_combat_style("MelvorBase:Magic");
    let stats_magic = aggregate_stats(&catalog, &profile, &loadout, &magic_ctx);
    // Bitmask: Offhand(1) + Powerful(4) + DarkAreas(8) + SlayerTask(16) + Prayer(32) + Gust(64) = 125 (Melee bit 2 is FALSE, Gust bit 64 turns TRUE!)
    assert!(approx_eq(
        stats_magic.component_value("MelvorBase:Character", "FlatMaxHit"),
        125.0,
        1e-9
    ));
}

#[test]
fn test_farming_while_growing_compost_and_autoeat_bankers_rounding() {
    let mut catalog = base_time_weather_catalog();

    // Farming plot + crop + compost (FromContext Placeholder:Placeholder Plot!) + PercentBonusesWhileGrowing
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
        "MelvorBase:Marigold".to_string(),
        FarmingRecipe {
            id: "MelvorBase:Marigold".to_string(),
            display_name: "Marigold".to_string(),
            icon: String::new(),
            category: "MelvorBase:Allotments".to_string(),
            base_experience: 40.0,
            base_interval: 86400000.0,
            product: ItemQty {
                item_id: "MelvorBase:NormalLog".to_string(),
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
            grown_interval: 0.0,
            bonuses_when_grown: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Experience".to_string(),
                        name: "PercentXPGained".to_string(),
                    },
                    value: 0.20,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Farming", "Component": "Experience" }
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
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
    let mut compost = empty_item("MelvorBase:RichCompost", "Rich Compost");
    compost.capabilities.compost = Some(CompostCapability {
        compost_modifier_template: vec![ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:Experience".to_string(),
                name: "PercentXPGained".to_string(),
            },
            value: 0.15,
            local_context: Some(json!({
                "Component": { "Entity": "MelvorBase:Farming", "Component": "Experience" }
            })),
            from_context: Some(json!({
                "Type": "MelvorBase:FarmingAction",
                "Data": {
                    "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" },
                    "Plot": "Placeholder:Placeholder"
                }
            })),
            condition: None,
            scaling: None,
        }],
    });
    catalog.items.insert(compost.id.clone(), compost);

    // Pet giving PercentBonusesWhileGrowing = 0.50
    catalog.pets.insert(
        "MelvorBase:GrowPet".to_string(),
        Pet {
            id: "MelvorBase:GrowPet".to_string(),
            display_name: "Grow Pet".to_string(),
            skill_id: None,
            description: None,
            icon: String::new(),
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:FarmingAction".to_string(),
                        name: "PercentBonusesWhileGrowing".to_string(),
                    },
                    value: 0.50,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" }
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                combat_effect: Vec::new(),
            }),
        },
    );

    let mut profile = PlayerProfile::default();
    profile.owned_pets.insert("MelvorBase:GrowPet".to_string());
    profile.farming.plot_assignments.insert(
        "MelvorBase:Allotment1".to_string(),
        FarmingPlotAssignment {
            recipe_id: Some("MelvorBase:Marigold".to_string()),
            providing_bonuses: false, // still growing!
            compost_item_id: Some("MelvorBase:RichCompost".to_string()),
            ..Default::default()
        },
    );

    let ctx =
        ModifierContext::for_skill("MelvorBase:Farming").with_farming_plot("MelvorBase:Allotment1");
    let stats = aggregate_stats(&catalog, &profile, &SkillLoadout::default(), &ctx);
    // Growing Marigold (0.20 * 0.50 = 0.10) + RichCompost on Allotment1 (+0.15) = 0.25!
    assert!(approx_eq(
        stats.component_value("MelvorBase:Experience", "PercentXPGained"),
        0.25,
        1e-9
    ));

    // Banker's rounding (ToEven) on threshold_hp:
    // 0.25 * 10 = 2.5 -> 2.0 (even); 0.25 * 30 = 7.5 -> 8.0 (even)
    let cfg_even_down = AutoEatConfig {
        max_hp: 10.0,
        threshold_fraction: 0.25,
        limit_fraction: 1.0,
        efficiency: 1.0,
        food_healing: 5.0,
        food_preservation_chance: 0.0,
        infinite_food: true,
    };
    assert!(approx_eq(cfg_even_down.threshold_hp(), 2.0, 1e-12));

    let cfg_even_up = AutoEatConfig {
        max_hp: 30.0,
        ..cfg_even_down.clone()
    };
    assert!(approx_eq(cfg_even_up.threshold_hp(), 8.0, 1e-12));

    // Exact boundary: HP == threshold_hp (8) triggers Auto-Eat; custom preservation roll hook honored
    let mut s = AutoEatState::new(30.0, 5);
    let mut cfg_fin = cfg_even_up;
    cfg_fin.infinite_food = false;
    cfg_fin.food_preservation_chance = 0.5;
    // 30 - 22 = 8 == threshold_hp -> triggers! needed = 30 - 8 = 22 -> floor(22 / 5) = 4 food -> +20 HP -> 28 HP
    let out = s.apply_damage_with_roll(22.0, &cfg_fin, |_| true);
    assert!(out.survived);
    assert_eq!(out.triggers, 1);
    assert_eq!(out.food_eaten, 4);
    assert!(approx_eq(out.hp_after, 28.0, 1e-9));
    assert_eq!(
        s.food_remaining, 5,
        "custom roll returning true preserves batch"
    );

    // Low-limit safe_max_hit edge case: max_hp = 1000, threshold = 0.30 (300), limit = 0.20 (200), heal = 105
    // From 1 HP, eating 1 food brings HP to 106 -> safe_max_hit = 105 (NOT 300!)
    let low_limit_cfg = AutoEatConfig {
        max_hp: 1000.0,
        threshold_fraction: 0.30,
        limit_fraction: 0.20,
        efficiency: 1.0,
        food_healing: 105.0,
        food_preservation_chance: 0.0,
        infinite_food: true,
    };
    assert!(approx_eq(low_limit_cfg.safe_max_hit(), 105.0, 1e-9));
}

#[test]
fn test_growing_flower_bonuses_while_growing_across_non_flower_queries() {
    let mut catalog = base_time_weather_catalog();

    // Real MelvorBase shape: AstrologyNode[18] (`DeedreeMajor3`) grants +0.50 PercentBonusesWhileGrowing
    // scoped strictly to `Farming::Passive` + `Category: MelvorBase:Flowers`.
    catalog.astrology_nodes.insert(
        "MelvorBase:DeedreeMajor3".to_string(),
        AstrologyNode {
            id: "MelvorBase:DeedreeMajor3".to_string(),
            display_name: "Major 3".to_string(),
            node_type: "Major".to_string(),
            description: None,
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:FarmingAction".to_string(),
                        name: "PercentBonusesWhileGrowing".to_string(),
                    },
                    value: 0.50,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" },
                        "Recipe": null,
                        "Plot": null,
                        "Category": "MelvorBase:Flowers",
                        "Item": null
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                combat_effect: Vec::new(),
            }),
            unlock_requirements: Vec::new(),
        },
    );

    // Growing Flower crop grants GlobalPercentXpGained +0.10 when grown (so +0.05 while growing!)
    catalog.farming_recipes.insert(
        "MelvorBase:GlobalFlower".to_string(),
        FarmingRecipe {
            id: "MelvorBase:GlobalFlower".to_string(),
            display_name: "Global Flower".to_string(),
            icon: String::new(),
            category: "MelvorBase:Flowers".to_string(),
            base_experience: 20.0,
            base_interval: 3600000.0,
            product: ItemQty {
                item_id: "MelvorBase:NormalLog".to_string(),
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
            grown_interval: 0.0,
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

    // Growing Allotment crop (NOT a Flower) must NOT inherit the Flowers-scoped PercentBonusesWhileGrowing!
    catalog.farming_recipes.insert(
        "MelvorBase:AllotmentBuff".to_string(),
        FarmingRecipe {
            id: "MelvorBase:AllotmentBuff".to_string(),
            display_name: "Allotment Buff".to_string(),
            icon: String::new(),
            category: "MelvorBase:Allotments".to_string(),
            base_experience: 20.0,
            base_interval: 3600000.0,
            product: ItemQty {
                item_id: "MelvorBase:NormalLog".to_string(),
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
            grown_interval: 0.0,
            bonuses_when_grown: Some(ModifierBundle {
                global: vec![GlobalModifier {
                    stat_group: "GlobalPercentXpGained".to_string(),
                    value: 0.40,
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

    let mut profile = PlayerProfile::default();
    profile.astrology_constellations.insert(
        "MelvorBase:Deedree".to_string(),
        AstrologyConstellationState {
            knowledge: 500.0,
            unlocked_minor_nodes: BTreeSet::new(),
            unlocked_major_nodes: BTreeSet::from(["MelvorBase:DeedreeMajor3".to_string()]),
        },
    );
    profile.farming.plot_assignments.insert(
        "MelvorBase:FlowerPlot1".to_string(),
        FarmingPlotAssignment {
            recipe_id: Some("MelvorBase:GlobalFlower".to_string()),
            providing_bonuses: false,
            ..Default::default()
        },
    );
    profile.farming.plot_assignments.insert(
        "MelvorBase:Allotment1".to_string(),
        FarmingPlotAssignment {
            recipe_id: Some("MelvorBase:AllotmentBuff".to_string()),
            providing_bonuses: false,
            ..Default::default()
        },
    );

    // Must grant exactly 50% of GlobalFlower (0.05) and 0% of AllotmentBuff during Mining,
    // Woodcutting, and Combat queries!
    for ctx in [
        ModifierContext::for_skill("MelvorBase:Mining"),
        ModifierContext::for_skill("MelvorBase:Woodcutting"),
        ModifierContext::for_combat(),
    ] {
        let stats = aggregate_stats(&catalog, &profile, &SkillLoadout::default(), &ctx);
        let xp = stats.component("MelvorBase:Experience", "PercentXPGained");
        assert!(
            approx_eq(xp.final_value, 0.05, 1e-9),
            "expected +0.05 XP from growing Flower under {:?}, got {}",
            ctx.skill_id,
            xp.final_value
        );
        assert_eq!(xp.contributions.len(), 1);
        assert_eq!(
            xp.contributions[0].source_kind,
            ModifierSourceKind::FarmingGrown
        );
        assert!(approx_eq(xp.contributions[0].source_multiplier, 0.50, 1e-9));
    }
}

#[test]
fn test_overgrowth_effect_placeholder_recipe_binding() {
    let mut catalog = base_time_weather_catalog();

    catalog.woodcutting_recipes.insert(
        "MelvorBase:FlaxBush".to_string(),
        WoodcuttingRecipe {
            id: "MelvorBase:FlaxBush".to_string(),
            display_name: "Flax Bush".to_string(),
            icon: String::new(),
            category: Some("MelvorBase:Bushes".to_string()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 3000.0,
            product: ItemQty {
                item_id: "MelvorBase:Flax".to_string(),
                quantity: 1,
            },
            base_max_health: 5,
            random_products_per_hit: Vec::new(),
            random_products_per_cut: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.woodcutting_recipes.insert(
        "MelvorBase:NormalTree".to_string(),
        WoodcuttingRecipe {
            id: "MelvorBase:NormalTree".to_string(),
            display_name: "Normal Tree".to_string(),
            icon: String::new(),
            category: Some("MelvorBase:Trees".to_string()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 3000.0,
            product: ItemQty {
                item_id: "MelvorBase:NormalLog".to_string(),
                quantity: 1,
            },
            base_max_health: 5,
            random_products_per_hit: Vec::new(),
            random_products_per_cut: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    catalog.overgrowth_effects.insert(
        "MelvorBase:BushOvergrowth".to_string(),
        OvergrowthEffect {
            id: "MelvorBase:BushOvergrowth".to_string(),
            display_name: "Overgrowth".to_string(),
            icon: String::new(),
            applies_to_category: "MelvorBase:Bushes".to_string(),
            bonuses: vec![
                ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:WoodcuttingAction".to_string(),
                        name: "FlatOnHitItemQuantity".to_string(),
                    },
                    value: 1.0,
                    local_context: Some(wc_component_ctx(Some("Placeholder:Placeholder"), None)),
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
                ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:WoodcuttingAction".to_string(),
                        name: "FlatProductQuantity".to_string(),
                    },
                    value: 1.0,
                    local_context: Some(wc_component_ctx(Some("Placeholder:Placeholder"), None)),
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
            ],
        },
    );

    let profile = PlayerProfile::default();
    let loadout = SkillLoadout::default();

    // Matching Bush recipe binds Placeholder:Placeholder -> MelvorBase:FlaxBush
    let mut bush_ctx =
        ModifierContext::for_skill("MelvorBase:Woodcutting").with_recipe("MelvorBase:FlaxBush");
    bush_ctx
        .active_overgrowth_effects
        .push("MelvorBase:BushOvergrowth".to_string());
    let bush_stats = aggregate_stats(&catalog, &profile, &loadout, &bush_ctx);
    assert!(approx_eq(
        bush_stats.component_value("MelvorBase:WoodcuttingAction", "FlatProductQuantity"),
        1.0,
        1e-9
    ));
    assert!(approx_eq(
        bush_stats.component_value("MelvorBase:WoodcuttingAction", "FlatOnHitItemQuantity"),
        1.0,
        1e-9
    ));

    // Non-matching category (Trees) and missing recipe_id must NOT activate BushOvergrowth
    let mut tree_ctx =
        ModifierContext::for_skill("MelvorBase:Woodcutting").with_recipe("MelvorBase:NormalTree");
    tree_ctx
        .active_overgrowth_effects
        .push("MelvorBase:BushOvergrowth".to_string());
    let tree_stats = aggregate_stats(&catalog, &profile, &loadout, &tree_ctx);
    assert!(approx_eq(
        tree_stats.component_value("MelvorBase:WoodcuttingAction", "FlatProductQuantity"),
        0.0,
        1e-9
    ));

    let mut no_recipe_ctx =
        ModifierContext::for_skill("MelvorBase:Woodcutting").with_category("MelvorBase:Bushes");
    no_recipe_ctx
        .active_overgrowth_effects
        .push("MelvorBase:BushOvergrowth".to_string());
    let no_recipe_stats = aggregate_stats(&catalog, &profile, &loadout, &no_recipe_ctx);
    assert!(approx_eq(
        no_recipe_stats.component_value("MelvorBase:WoodcuttingAction", "FlatProductQuantity"),
        0.0,
        1e-9
    ));
}

#[test]
fn test_combat_area_and_dungeon_effect_modifiers_and_disable() {
    let mut catalog = base_time_weather_catalog();

    let mut bread = empty_item("MelvorBase:Bread", "Bread");
    bread.capabilities.food = Some(FoodCapability {
        base_healing: 100,
        bonuses: None,
        bonuses_component: None,
    });
    catalog.items.insert(bread.id.clone(), bread);

    catalog.combat_areas.insert(
        "MelvorBase:DesertPlains".to_string(),
        CombatArea {
            id: "MelvorBase:DesertPlains".to_string(),
            display_name: "Desert Plains".to_string(),
            icon: String::new(),
            category: "MelvorBase:CombatAreas".to_string(),
            difficulty: None,
            darkness: 0,
            enemies: Vec::new(),
            passives: Vec::new(),
            effect: Some(CombatAreaEffect {
                magnitude: 1,
                modifiers: ModifierBundle {
                    global: Vec::new(),
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:CombatFood".to_string(),
                            name: "PercentHealing".to_string(),
                        },
                        value: -0.25,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Combat", "Component": "Food" },
                            "Item": null
                        })),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    combat_effect: Vec::new(),
                },
            }),
            rewards: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    catalog.dungeons.insert(
        "MelvorBase:BloodSanctum".to_string(),
        Dungeon {
            id: "MelvorBase:BloodSanctum".to_string(),
            display_name: "Blood Sanctum".to_string(),
            icon: String::new(),
            category: "MelvorBase:StandardDungeons".to_string(),
            difficulty: None,
            darkness: 0,
            waves: Vec::new(),
            rewards: Default::default(),
            passives: Vec::new(),
            effect: Some(CombatAreaEffect {
                magnitude: 1,
                modifiers: ModifierBundle {
                    global: Vec::new(),
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:Character".to_string(),
                            name: "PercentAccuracyRating".to_string(),
                        },
                        value: -0.20,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" }
                        })),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    combat_effect: Vec::new(),
                },
            }),
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    catalog.shop_purchases.insert(
        "MelvorBase:DesertImmunity".to_string(),
        ShopPurchase {
            id: "MelvorBase:DesertImmunity".to_string(),
            display_name: "Desert Immunity".to_string(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: Vec::new(),
                currencies: Vec::new(),
                bonuses: Some(ModifierBundle {
                    global: Vec::new(),
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:CombatAreas".to_string(),
                            name: "DisableAreaEffect".to_string(),
                        },
                        value: 1.0,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Combat", "Component": "Areas" },
                            "Area": "MelvorBase:DesertPlains",
                            "Category": null
                        })),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    combat_effect: Vec::new(),
                }),
            },
            costs: CostBundle::default(),
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Pet increasing FlatAreaEffectMagnitude by +0.01 -> (int)(0.01 * 100.0) + 1 = 2x magnitude!
    catalog.pets.insert(
        "MelvorBase:CursePet".to_string(),
        Pet {
            id: "MelvorBase:CursePet".to_string(),
            display_name: "Curse Pet".to_string(),
            skill_id: None,
            description: None,
            icon: String::new(),
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:CombatAreas".to_string(),
                        name: "FlatAreaEffectMagnitude".to_string(),
                    },
                    value: 0.01,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Combat", "Component": "Areas" },
                        "Area": null,
                        "Category": null
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                combat_effect: Vec::new(),
            }),
        },
    );

    let mut profile = PlayerProfile::default();
    let loadout = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:Bread",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };

    // 1. DesertPlains reduces 100-heal Bread by 25% -> 75 heal
    let desert_ctx = ModifierContext::for_combat().with_combat_area("MelvorBase:DesertPlains");
    let d_stats = aggregate_stats(&catalog, &profile, &loadout, &desert_ctx);
    assert!(approx_eq(
        d_stats.component_value("MelvorBase:CombatFood", "PercentHealing"),
        -0.25,
        1e-9
    ));
    let ae_cfg = d_stats.build_auto_eat_config(&catalog, &loadout, 500.0);
    assert!(approx_eq(ae_cfg.food_healing, 75.0, 1e-9));

    // 2. FlatAreaEffectMagnitude (+0.01 -> +1 magnitude -> 2x) doubles penalty to -0.50 (50 heal)
    profile.owned_pets.insert("MelvorBase:CursePet".to_string());
    let d_amp = aggregate_stats(&catalog, &profile, &loadout, &desert_ctx);
    assert!(approx_eq(
        d_amp.component_value("MelvorBase:CombatFood", "PercentHealing"),
        -0.50,
        1e-9
    ));
    assert!(approx_eq(
        d_amp
            .build_auto_eat_config(&catalog, &loadout, 500.0)
            .food_healing,
        50.0,
        1e-9
    ));

    // 3. DisableAreaEffect > 0 suppresses DesertPlains effect completely -> back to 100 heal!
    profile.set_shop_purchase("MelvorBase:DesertImmunity", 1);
    let d_off = aggregate_stats(&catalog, &profile, &loadout, &desert_ctx);
    assert!(approx_eq(
        d_off.component_value("MelvorBase:CombatFood", "PercentHealing"),
        0.0,
        1e-9
    ));
    assert!(approx_eq(
        d_off
            .build_auto_eat_config(&catalog, &loadout, 500.0)
            .food_healing,
        100.0,
        1e-9
    ));

    // 4. Dungeon effect applies with amplified magnitude (2 * -0.20 = -0.40 Accuracy)
    let dung_ctx = ModifierContext::for_combat().with_combat_area("MelvorBase:BloodSanctum");
    let dung_stats = aggregate_stats(&catalog, &profile, &loadout, &dung_ctx);
    assert!(approx_eq(
        dung_stats.component_value("MelvorBase:Character", "PercentAccuracyRating"),
        -0.40,
        1e-9
    ));
}

#[test]
fn test_skill_scoped_recipe_enrichment_resolves_cross_collection_collisions() {
    let mut catalog = base_time_weather_catalog();

    // `MelvorBase:Diamond` collides between MiningRecipe (`Category: Gem`) and ArtisanRecipe (`Category: Resources`)
    catalog.mining_recipes.insert(
        "MelvorBase:Diamond".to_string(),
        MiningRecipe {
            id: "MelvorBase:Diamond".to_string(),
            display_name: "Diamond Vein".to_string(),
            icon: String::new(),
            category: Some("MelvorBase:Gem".to_string()),
            subcategory: None,
            base_experience: 50.0,
            base_interval: 3000.0,
            base_product_chance: 0.25,
            product: ItemQty {
                item_id: "MelvorBase:UncutDiamond".to_string(),
                quantity: 1,
            },
            random_products_per_hit: Vec::new(),
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.artisan_recipes.insert(
        "MelvorBase:Diamond".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:Diamond".to_string(),
            skill_id: "MelvorBase:Crafting".to_string(),
            display_name: "Cut Diamond".to_string(),
            icon: String::new(),
            category: Some("MelvorBase:Resources".to_string()),
            subcategory: None,
            base_experience: 60.0,
            base_interval: 2000.0,
            steps: 1,
            ingredients: CostBundle::default(),
            products: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );

    catalog.pets.insert(
        "MelvorBase:GemPet".to_string(),
        Pet {
            id: "MelvorBase:GemPet".to_string(),
            display_name: "Gem Pet".to_string(),
            skill_id: None,
            description: None,
            icon: String::new(),
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:MiningAction".to_string(),
                            name: "DoublingChance".to_string(),
                        },
                        value: 0.20,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Mining", "Component": "Action" },
                            "Category": "MelvorBase:Gem",
                            "Recipe": null,
                            "Item": null
                        })),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    },
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:ArtisanAction".to_string(),
                            name: "DoublingChance".to_string(),
                        },
                        value: 0.15,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Crafting", "Component": "Action" },
                            "Category": "MelvorBase:Resources",
                            "Recipe": null,
                            "Subcategory": null,
                            "Item": null
                        })),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    },
                    // Guard against wrong category match under Crafting
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:ArtisanAction".to_string(),
                            name: "PreservationChance".to_string(),
                        },
                        value: 0.99,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Crafting", "Component": "Action" },
                            "Category": "MelvorBase:Gem",
                            "Recipe": null,
                            "Subcategory": null,
                            "Item": null
                        })),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    },
                ],
                combat_effect: Vec::new(),
            }),
        },
    );

    let mut profile = PlayerProfile::default();
    profile.owned_pets.insert("MelvorBase:GemPet".to_string());

    // Under Crafting, Diamond resolves to ArtisanRecipe (`Category: Resources`, NOT `Gem`)!
    let craft_ctx =
        ModifierContext::for_skill("MelvorBase:Crafting").with_recipe("MelvorBase:Diamond");
    let c_stats = aggregate_stats(&catalog, &profile, &SkillLoadout::default(), &craft_ctx);
    assert!(approx_eq(
        c_stats.component_value("MelvorBase:ArtisanAction", "DoublingChance"),
        0.15,
        1e-9
    ));
    assert!(approx_eq(
        c_stats.component_value("MelvorBase:ArtisanAction", "PreservationChance"),
        0.0,
        1e-9
    ));

    // Under Mining, Diamond resolves to MiningRecipe (`Category: Gem`)!
    let mine_ctx =
        ModifierContext::for_skill("MelvorBase:Mining").with_recipe("MelvorBase:Diamond");
    let m_stats = aggregate_stats(&catalog, &profile, &SkillLoadout::default(), &mine_ctx);
    assert!(approx_eq(
        m_stats.component_value("MelvorBase:MiningAction", "DoublingChance"),
        0.20,
        1e-9
    ));
}

#[test]
fn test_food_component_isolation_across_combat_agility_and_thieving() {
    let mut catalog = base_time_weather_catalog();

    // DesertPlains Combat::Food penalty + distinct Combat/Agility/Thieving/Componentless Food bonuses
    catalog.combat_areas.insert(
        "MelvorBase:DesertPlains".to_string(),
        CombatArea {
            id: "MelvorBase:DesertPlains".to_string(),
            display_name: "Desert Plains".to_string(),
            icon: String::new(),
            category: "MelvorBase:CombatAreas".to_string(),
            difficulty: None,
            darkness: 0,
            enemies: Vec::new(),
            passives: Vec::new(),
            effect: Some(CombatAreaEffect {
                magnitude: 1,
                modifiers: ModifierBundle {
                    global: Vec::new(),
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:CombatFood".to_string(),
                            name: "PercentHealing".to_string(),
                        },
                        value: -0.25,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Combat", "Component": "Food" },
                            "Item": null
                        })),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    combat_effect: Vec::new(),
                },
            }),
            rewards: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    catalog.pets.insert(
        "MelvorBase:FoodScopePet".to_string(),
        Pet {
            id: "MelvorBase:FoodScopePet".to_string(),
            display_name: "Food Scope Pet".to_string(),
            skill_id: None,
            description: None,
            icon: String::new(),
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:CombatFood".to_string(),
                            name: "PercentHealing".to_string(),
                        },
                        value: 0.05,
                        local_context: Some(json!({ "Component": null, "Item": null })),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    },
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:CombatFood".to_string(),
                            name: "PercentHealing".to_string(),
                        },
                        value: 0.10,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Combat", "Component": "Food" },
                            "Item": null
                        })),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    },
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:CombatFood".to_string(),
                            name: "PercentHealing".to_string(),
                        },
                        value: 0.20,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Agility", "Component": "Food" },
                            "Item": null
                        })),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    },
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:CombatFood".to_string(),
                            name: "PercentHealing".to_string(),
                        },
                        value: 0.30,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Thieving", "Component": "Food" },
                            "Item": null
                        })),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    },
                ],
                combat_effect: Vec::new(),
            }),
        },
    );

    let mut profile = PlayerProfile::default();
    profile
        .owned_pets
        .insert("MelvorBase:FoodScopePet".to_string());

    // Combat in DesertPlains: global(0.05) + Combat::Food(0.10) + DesertPlains(-0.25) = -0.10
    let c_ctx = ModifierContext::for_combat().with_combat_area("MelvorBase:DesertPlains");
    let c_stats = aggregate_stats(&catalog, &profile, &SkillLoadout::default(), &c_ctx);
    assert!(approx_eq(
        c_stats.component_value("MelvorBase:CombatFood", "PercentHealing"),
        -0.10,
        1e-9
    ));

    // Agility (even with DesertPlains set): global(0.05) + Agility::Food(0.20) = 0.25 (NO Combat::Food leak!)
    let a_ctx = ModifierContext::for_skill("MelvorBase:Agility")
        .with_combat_area("MelvorBase:DesertPlains");
    let a_stats = aggregate_stats(&catalog, &profile, &SkillLoadout::default(), &a_ctx);
    assert!(approx_eq(
        a_stats.component_value("MelvorBase:CombatFood", "PercentHealing"),
        0.25,
        1e-9
    ));

    // Thieving (even with DesertPlains set): global(0.05) + Thieving::Food(0.30) = 0.35 (NO Combat::Food leak!)
    let t_ctx = ModifierContext::for_skill("MelvorBase:Thieving")
        .with_combat_area("MelvorBase:DesertPlains");
    let t_stats = aggregate_stats(&catalog, &profile, &SkillLoadout::default(), &t_ctx);
    assert!(approx_eq(
        t_stats.component_value("MelvorBase:CombatFood", "PercentHealing"),
        0.35,
        1e-9
    ));
}

#[test]
fn test_autoeat_safe_max_hit_interior_step_down_minima() {
    // Exact review case: max_hp = 1000, threshold = 0.35 (350), limit = 0.50 (500), heal = 200
    // At hp = 1: qty = floor(499 / 200) = 2 -> post_eat = 401
    // At hp = 101 (step-down boundary <= 350): qty = floor(399 / 200) = 1 -> post_eat = 301
    // Therefore a 301 hit kills on the next turn; safe_max_hit MUST be 300.0 (NOT 350.0)!
    let cfg = AutoEatConfig {
        max_hp: 1000.0,
        threshold_fraction: 0.35,
        limit_fraction: 0.50,
        efficiency: 1.0,
        food_healing: 200.0,
        food_preservation_chance: 0.0,
        infinite_food: true,
    };
    assert!(
        approx_eq(cfg.safe_max_hit(), 300.0, 1e-9),
        "expected safe_max_hit == 300.0, got {}",
        cfg.safe_max_hit()
    );

    // Empirically confirm: hit dropping HP to 101 triggers qty = 1 -> hp_after = 301;
    // subsequent 301 hit is a lethal one-shot, whereas 300 survives!
    let mut lethal_run = AutoEatState::new(401.0, 100);
    let drop_to_101 = lethal_run.apply_damage(300.0, &cfg);
    assert!(drop_to_101.survived);
    assert_eq!(drop_to_101.food_eaten, 1);
    assert!(approx_eq(drop_to_101.hp_after, 301.0, 1e-9));

    let mut survive_run = lethal_run.clone();
    let kill = lethal_run.apply_damage(301.0, &cfg);
    assert!(!kill.survived);
    assert!(kill.lethal_oneshot);

    let safe = survive_run.apply_damage(300.0, &cfg);
    assert!(safe.survived);
    assert!(approx_eq(safe.hp_after, 401.0, 1e-9));

    // Exhaustive brute-force check across diverse (max_hp, threshold, limit, heal) configurations
    for &(max_hp, thresh, limit, heal) in &[
        (1000.0, 0.35, 0.50, 200.0),
        (1000.0, 0.35, 1.00, 200.0),
        (1000.0, 0.30, 0.20, 105.0),
        (1000.0, 0.45, 0.70, 130.0),
        (750.0, 0.35, 0.55, 85.0),
        (250.0, 0.25, 0.40, 33.0),
    ] {
        let test_cfg = AutoEatConfig {
            max_hp,
            threshold_fraction: thresh,
            limit_fraction: limit,
            efficiency: 1.0,
            food_healing: heal,
            food_preservation_chance: 0.0,
            infinite_food: true,
        };
        let t_hp = test_cfg.threshold_hp() as i64;
        let l_hp = test_cfg.limit_hp();
        let e_hp = test_cfg.auto_eat_healing();
        let mut brute_min_post = max_hp;
        for h in 1..=t_hp {
            let q = ((l_hp - h as f64) / e_hp).floor().max(1.0);
            let post = (h as f64 + q * e_hp).min(max_hp);
            brute_min_post = brute_min_post.min(post);
        }
        let expected_safe = ((t_hp as f64 + 1.0).min(brute_min_post).min(max_hp) - 1.0).max(0.0);
        assert!(
            approx_eq(test_cfg.safe_max_hit(), expected_safe, 1e-9),
            "safe_max_hit mismatch for ({max_hp}, {thresh}, {limit}, {heal}): got {}, brute expected {expected_safe}",
            test_cfg.safe_max_hit()
        );
    }
}

#[test]
fn test_wave_b_stats_trap_compat_context_sets_food_cross_comp_farming_and_clamping() {
    let mk_shop = |id: &str, mods: Vec<ComponentModifier>| ShopPurchase {
        id: id.to_string(),
        display_name: id.to_string(),
        icon: String::new(),
        description: None,
        subcategory: "Test".to_string(),
        provides: ShopProvides {
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: mods,
                combat_effect: Vec::new(),
            }),
            ..Default::default()
        },
        costs: CostBundle::default(),
        allow_bulk_purchase: false,
        default_buy_limit: 1,
        requirements: Vec::new(),
        display_requirements: Vec::new(),
    };

    // 1. Hunting trap type compatibility (M1)
    {
        let mut catalog = GameCatalog::default();
        let mut snare = empty_item("MelvorBase:SnareTrap", "Snare Trap");
        snare.capabilities.hunting_trap = Some(HuntingTrapCapability {
            trap_type: "MelvorBase:Snare".to_string(),
            trap_bonuses: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:HuntingAction".to_string(),
                    name: "FlatTrapSuccessChance".to_string(),
                },
                value: 0.15,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Hunting", "Component": "Action" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            fail_bonuses: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:HuntingAction".to_string(),
                    name: "FlatTrackSuccessChance".to_string(),
                },
                value: 0.05,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Hunting", "Component": "Action" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
        });
        catalog.items.insert(snare.id.clone(), snare);
        let mk_animal = |id: &str, trap_type: Option<&str>| HuntingAnimal {
            id: id.to_string(),
            display_name: id.to_string(),
            icon: String::new(),
            location: "MelvorBase:Plains".to_string(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: Vec::new(),
            trap_type: trap_type.map(str::to_string),
            base_experience: 10.0,
            log_to_journal: false,
            base_journal_tracking_experience: 0.0,
            base_journal_trapping_experience: 0.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.0,
            base_max_track_interval: 1000.0,
            base_min_trap_interval: 1000.0,
            base_max_trap_interval: 1000.0,
            base_track_success_chance: 0.5,
            base_trap_success_chance: 0.5,
            products: Vec::new(),
            surveying_products: Vec::new(),
            rare_species: Vec::new(),
            base_rare_species_chance: 0.0,
            enable_trapless: false,
            trapless_bonuses: Vec::new(),
            trapless_requirements: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        };
        catalog.hunting_animals.insert(
            "MelvorBase:SnareAnimal".to_string(),
            mk_animal("MelvorBase:SnareAnimal", Some("MelvorBase:Snare")),
        );
        catalog.hunting_animals.insert(
            "MelvorBase:BoxAnimal".to_string(),
            mk_animal("MelvorBase:BoxAnimal", Some("MelvorBase:Box")),
        );
        catalog.hunting_animals.insert(
            "MelvorBase:NoTrapAnimal".to_string(),
            mk_animal("MelvorBase:NoTrapAnimal", None),
        );

        let profile = PlayerProfile::default();
        let loadout = SkillLoadout {
            trap: Some(ConsumableSlotConfig::new(
                "MelvorBase:SnareTrap",
                DepletionMode::Infinite,
            )),
            ..SkillLoadout::default()
        };
        let mut base_ctx = ModifierContext::for_skill("MelvorBase:Hunting");
        base_ctx.hunting_trap_fail_count = 1;

        let match_stats = aggregate_stats(
            &catalog,
            &profile,
            &loadout,
            &base_ctx.clone().with_recipe("MelvorBase:SnareAnimal"),
        );
        assert!(approx_eq(
            match_stats.component_value("MelvorBase:HuntingAction", "FlatTrapSuccessChance"),
            0.15,
            1e-9
        ));
        assert!(approx_eq(
            match_stats.component_value("MelvorBase:HuntingAction", "FlatTrackSuccessChance"),
            0.05,
            1e-9
        ));

        for mismatch in ["MelvorBase:BoxAnimal", "MelvorBase:NoTrapAnimal"] {
            let miss = aggregate_stats(
                &catalog,
                &profile,
                &loadout,
                &base_ctx.clone().with_recipe(mismatch),
            );
            assert!(
                approx_eq(
                    miss.component_value("MelvorBase:HuntingAction", "FlatTrapSuccessChance"),
                    0.0,
                    1e-9
                ),
                "incompatible trap must NOT apply trap_bonuses to {mismatch}"
            );
            assert!(
                approx_eq(
                    miss.component_value("MelvorBase:HuntingAction", "FlatTrackSuccessChance"),
                    0.0,
                    1e-9
                ),
                "incompatible trap must NOT apply fail_bonuses to {mismatch}"
            );
        }
    }

    // 2. build_resolved_context derives ammo_type/elements from validated active equipment (M2)
    {
        let mut catalog = GameCatalog::default();
        for (slot, fits) in [
            ("MelvorBase:Ammo", "MelvorBase:Ammo"),
            ("MelvorBase:Ring1", "MelvorBase:Ring"),
            ("MelvorBase:Ring2", "MelvorBase:Ring"),
        ] {
            catalog.equipment_slots.insert(
                slot.to_string(),
                EquipmentSlot {
                    id: slot.to_string(),
                    display_name: slot.to_string(),
                    fits_type: fits.to_string(),
                    unlock_requirements: Vec::new(),
                },
            );
        }
        let mut arrow = empty_item("MelvorBase:TestArrow", "Test Arrow");
        arrow.capabilities.equipment = Some(EquipmentCapability {
            equipment_type: "MelvorBase:Ammo".to_string(),
            occupies_slots: vec!["MelvorBase:Ammo".to_string()],
            requirements: Vec::new(),
            stats: CombatStatsBlock::default(),
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Character".to_string(),
                        name: "PercentMaxHit".to_string(),
                    },
                    value: 0.12,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                        "AmmoType": "MelvorBase:Arrow"
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                combat_effect: Vec::new(),
            }),
            can_equip_quantity: true,
            attacks: Vec::new(),
            ammo_type: Some("MelvorBase:Arrow".to_string()),
            consumes_on: Vec::new(),
        });
        catalog.items.insert(arrow.id.clone(), arrow);

        // Ring with locked requirement should NOT inject element context into build_resolved_context
        let mut locked_ring = empty_item("MelvorBase:LockedFireRing", "Locked Fire Ring");
        locked_ring.capabilities.equipment = Some(EquipmentCapability {
            equipment_type: "MelvorBase:Ring".to_string(),
            occupies_slots: vec!["MelvorBase:Ring1".to_string()],
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Attack".to_string(),
                    level: 99,
                },
            }],
            stats: CombatStatsBlock {
                stats: BTreeMap::new(),
                power_ratings: BTreeMap::from([("MelvorBase:Fire".to_string(), 10.0)]),
                protection_ratings: BTreeMap::new(),
            },
            bonuses: None,
            can_equip_quantity: false,
            attacks: Vec::new(),
            ammo_type: None,
            consumes_on: Vec::new(),
        });
        catalog.items.insert(locked_ring.id.clone(), locked_ring);

        let mut profile = PlayerProfile::default();
        catalog.shop_purchases.insert(
            "MelvorBase:FireBoost".to_string(),
            mk_shop(
                "MelvorBase:FireBoost",
                vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Character".to_string(),
                        name: "PercentMaxHit".to_string(),
                    },
                    value: 0.20,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                        "Element": "MelvorBase:Fire"
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
            ),
        );
        profile
            .shop_purchases
            .insert("MelvorBase:FireBoost".to_string(), 1);

        let mut loadout = SkillLoadout {
            ammo: Some(ConsumableSlotConfig::new(
                "MelvorBase:TestArrow",
                DepletionMode::Infinite,
            )),
            ..SkillLoadout::default()
        };
        loadout.equipment.insert(
            "MelvorBase:Ring1".to_string(),
            "MelvorBase:LockedFireRing".to_string(),
        );
        let ctx = ModifierContext::for_combat();
        let stats = aggregate_stats(&catalog, &profile, &loadout, &ctx);
        // Arrow AmmoType modifier (+0.12) applies via loadout.ammo; locked Fire ring does NOT leak Fire element!
        assert!(approx_eq(
            stats.component_value("MelvorBase:Character", "PercentMaxHit"),
            0.12,
            1e-9
        ));
    }

    // 3. Set Bonuses applies_to & per-skill toolbelt scoping (M3)
    {
        let mut catalog = GameCatalog::default();
        catalog.toolbelt_slots.insert(
            "MelvorBase:WCSlot1".to_string(),
            ToolbeltSlot {
                id: "MelvorBase:WCSlot1".to_string(),
                display_name: "WC 1".to_string(),
                skill_id: Some("MelvorBase:Woodcutting".to_string()),
                fits_type: "MelvorBase:TestTB".to_string(),
                unlock_requirements: Vec::new(),
            },
        );
        catalog.toolbelt_slots.insert(
            "MelvorBase:WCSlot2".to_string(),
            ToolbeltSlot {
                id: "MelvorBase:WCSlot2".to_string(),
                display_name: "WC 2".to_string(),
                skill_id: Some("MelvorBase:Woodcutting".to_string()),
                fits_type: "MelvorBase:TestTB".to_string(),
                unlock_requirements: Vec::new(),
            },
        );
        catalog.toolbelt_slots.insert(
            "MelvorBase:MiningSlot1".to_string(),
            ToolbeltSlot {
                id: "MelvorBase:MiningSlot1".to_string(),
                display_name: "Mining 1".to_string(),
                skill_id: Some("MelvorBase:Mining".to_string()),
                fits_type: "MelvorBase:TestTB".to_string(),
                unlock_requirements: Vec::new(),
            },
        );
        for (id, slot) in [
            ("MelvorBase:PieceA", "MelvorBase:WCSlot1"),
            ("MelvorBase:PieceB", "MelvorBase:MiningSlot1"),
            ("MelvorBase:PieceC", "MelvorBase:WCSlot2"),
        ] {
            let mut it = empty_item(id, id);
            it.capabilities.toolbelt = Some(ToolbeltCapability {
                fits_in_slot: slot.to_string(),
                requirements: Vec::new(),
                bonuses: None,
                can_equip_quantity: false,
                consumes_on: Vec::new(),
            });
            catalog.items.insert(it.id.clone(), it);
        }
        // Set 1: applies_to = Combat::Equipment ONLY — must NOT trigger from toolbelt items!
        catalog.equipment_set_bonuses.insert(
            "MelvorBase:CombatOnlySet".to_string(),
            EquipmentSetBonus {
                id: "MelvorBase:CombatOnlySet".to_string(),
                display_name: "Combat Only".to_string(),
                items: vec![
                    "MelvorBase:PieceA".to_string(),
                    "MelvorBase:PieceC".to_string(),
                ],
                bonuses: vec![EquipmentSetBonusTier {
                    item_count: 2,
                    modifiers: ModifierBundle {
                        global: Vec::new(),
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:WoodcuttingAction".to_string(),
                                name: "PercentInterval".to_string(),
                            },
                            value: -0.50,
                            local_context: Some(wc_component_ctx(None, None)),
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        combat_effect: Vec::new(),
                    },
                }],
                applies_to: vec![ComponentRef {
                    entity: "MelvorBase:Combat".to_string(),
                    component: "Equipment".to_string(),
                }],
            },
        );
        // Set 2: unrestricted applies_to across 2 pieces — must count PER SKILL toolbelt, not pooled across WC + Mining!
        catalog.equipment_set_bonuses.insert(
            "MelvorBase:CrossSkillSet".to_string(),
            EquipmentSetBonus {
                id: "MelvorBase:CrossSkillSet".to_string(),
                display_name: "Cross Skill".to_string(),
                items: vec![
                    "MelvorBase:PieceA".to_string(),
                    "MelvorBase:PieceB".to_string(),
                    "MelvorBase:PieceC".to_string(),
                ],
                bonuses: vec![EquipmentSetBonusTier {
                    item_count: 2,
                    modifiers: ModifierBundle {
                        global: Vec::new(),
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:WoodcuttingAction".to_string(),
                                name: "FlatExperience".to_string(),
                            },
                            value: 25.0,
                            local_context: Some(wc_component_ctx(None, None)),
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        combat_effect: Vec::new(),
                    },
                }],
                applies_to: Vec::new(),
            },
        );

        let profile = PlayerProfile::default();
        let ctx = ModifierContext::for_skill("MelvorBase:Woodcutting");

        // 1 piece in WC toolbelt + 1 piece in Mining toolbelt -> must NOT pool to 2!
        let mut split_ld = SkillLoadout::default();
        split_ld.toolbelt.insert(
            "MelvorBase:WCSlot1".to_string(),
            "MelvorBase:PieceA".to_string(),
        );
        split_ld.toolbelt.insert(
            "MelvorBase:MiningSlot1".to_string(),
            "MelvorBase:PieceB".to_string(),
        );
        let split_stats = aggregate_stats(&catalog, &profile, &split_ld, &ctx);
        assert!(approx_eq(
            split_stats.component_value("MelvorBase:WoodcuttingAction", "FlatExperience"),
            0.0,
            1e-9
        ));

        // 2 pieces in SAME WC toolbelt -> CrossSkillSet triggers (+25 XP), CombatOnlySet still blocked!
        let mut same_ld = SkillLoadout::default();
        same_ld.toolbelt.insert(
            "MelvorBase:WCSlot1".to_string(),
            "MelvorBase:PieceA".to_string(),
        );
        same_ld.toolbelt.insert(
            "MelvorBase:WCSlot2".to_string(),
            "MelvorBase:PieceC".to_string(),
        );
        let same_stats = aggregate_stats(&catalog, &profile, &same_ld, &ctx);
        assert!(approx_eq(
            same_stats.component_value("MelvorBase:WoodcuttingAction", "FlatExperience"),
            25.0,
            1e-9
        ));
        assert!(approx_eq(
            same_stats.component_value("MelvorBase:WoodcuttingAction", "PercentInterval"),
            0.0,
            1e-9
        ));
    }

    // 4. Food passive bonuses_component isolation (M4)
    {
        let mut catalog = GameCatalog::default();
        let mut combat_food = empty_item("MelvorBase:CombatPie", "Combat Pie");
        combat_food.capabilities.food = Some(FoodCapability {
            base_healing: 100,
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:GlobalSkill".to_string(),
                        name: "PercentExperience".to_string(),
                    },
                    value: 0.10,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                combat_effect: Vec::new(),
            }),
            bonuses_component: Some(ComponentRef {
                entity: "MelvorBase:Combat".to_string(),
                component: "Food".to_string(),
            }),
        });
        catalog.items.insert(combat_food.id.clone(), combat_food);

        let profile = PlayerProfile::default();
        let loadout = SkillLoadout {
            food: Some(ConsumableSlotConfig::new(
                "MelvorBase:CombatPie",
                DepletionMode::Infinite,
            )),
            ..SkillLoadout::default()
        };
        let combat_stats =
            aggregate_stats(&catalog, &profile, &loadout, &ModifierContext::for_combat());
        let agility_stats = aggregate_stats(
            &catalog,
            &profile,
            &loadout,
            &ModifierContext::for_skill("MelvorBase:Agility"),
        );
        assert!(approx_eq(
            combat_stats.component_value("MelvorBase:GlobalSkill", "PercentExperience"),
            0.10,
            1e-9
        ));
        assert!(approx_eq(
            agility_stats.component_value("MelvorBase:GlobalSkill", "PercentExperience"),
            0.0,
            1e-9
        ));
    }

    // 5. StrengthRank4 cross-component Condition (Player CombatStyle modifying Enemy Armour) (Shard 5 H3)
    {
        let mut catalog = GameCatalog::default();
        catalog.shop_purchases.insert(
            "MelvorBase:StrengthRank4Test".to_string(),
            mk_shop(
                "MelvorBase:StrengthRank4Test",
                vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Character".to_string(),
                        name: "PercentCombatStatValue".to_string(),
                    },
                    value: -0.10,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Combat", "Component": "Enemy" },
                        "CombatStat": "MelvorBase:Armour"
                    })),
                    from_context: None,
                    condition: Some(TypedData {
                        kind: "MelvorBase:CharacterUsingCombatStyle".to_string(),
                        data: json!({
                            "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                            "Style": "MelvorBase:Melee"
                        }),
                    }),
                    scaling: None,
                }],
            ),
        );
        let mut profile = PlayerProfile::default();
        profile
            .shop_purchases
            .insert("MelvorBase:StrengthRank4Test".to_string(), 1);
        let loadout = SkillLoadout::default();

        // Enemy is Magic, Player is Melee -> Condition checks Player style -> APPLIES (-0.10)!
        let mut enemy_ctx_player_melee = ModifierContext::for_enemy();
        enemy_ctx_player_melee.combat_style = Some("MelvorBase:Magic".to_string());
        enemy_ctx_player_melee.player_combat_style = Some("MelvorBase:Melee".to_string());
        enemy_ctx_player_melee.combat_stat = Some("MelvorBase:Armour".to_string());
        let s1 = aggregate_stats(&catalog, &profile, &loadout, &enemy_ctx_player_melee);
        assert!(approx_eq(
            s1.component_value("MelvorBase:Character", "PercentCombatStatValue"),
            -0.10,
            1e-9
        ));

        // Enemy is Melee, Player is Magic -> Condition checks Player style -> DOES NOT APPLY (0.0)!
        let mut enemy_ctx_player_magic = ModifierContext::for_enemy();
        enemy_ctx_player_magic.combat_style = Some("MelvorBase:Melee".to_string());
        enemy_ctx_player_magic.player_combat_style = Some("MelvorBase:Magic".to_string());
        enemy_ctx_player_magic.combat_stat = Some("MelvorBase:Armour".to_string());
        let s2 = aggregate_stats(&catalog, &profile, &loadout, &enemy_ctx_player_magic);
        assert!(approx_eq(
            s2.component_value("MelvorBase:Character", "PercentCombatStatValue"),
            0.0,
            1e-9
        ));
    }

    // 6. Farming plot state (is_growing == Some(false), is_watered, can_compost) (Shard 1 H3 / Shard 8 L3)
    {
        let mut catalog = GameCatalog::default();
        catalog.farming_categories.insert(
            "MelvorBase:NoCompostCat".to_string(),
            FarmingCategory {
                id: "MelvorBase:NoCompostCat".to_string(),
                display_name: "No Compost".to_string(),
                icon: String::new(),
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                can_water: true,
                can_compost: false,
                attracts_disease: false,
                attracts_pests: false,
                watering_modifier_template: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:FarmingAction".to_string(),
                        name: "FlatDiseaseProtection".to_string(),
                    },
                    value: 20.0,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" },
                        "Plot": "Placeholder:Placeholder"
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        catalog.farming_plots.insert(
            "MelvorBase:Plot1".to_string(),
            FarmingPlot {
                id: "MelvorBase:Plot1".to_string(),
                display_name: "Plot 1".to_string(),
                category: "MelvorBase:NoCompostCat".to_string(),
                costs: CostBundle::default(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        catalog.farming_recipes.insert(
            "MelvorBase:BonusFlower".to_string(),
            FarmingRecipe {
                id: "MelvorBase:BonusFlower".to_string(),
                display_name: "Bonus Flower".to_string(),
                icon: String::new(),
                category: "MelvorBase:NoCompostCat".to_string(),
                base_experience: 10.0,
                base_interval: 1000.0,
                product: ItemQty {
                    item_id: "MelvorBase:BonusFlowerItem".to_string(),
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
                grown_interval: 1000.0,
                bonuses_when_grown: Some(ModifierBundle {
                    global: Vec::new(),
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:WoodcuttingAction".to_string(),
                            name: "FlatExperience".to_string(),
                        },
                        value: 10.0,
                        local_context: Some(wc_component_ctx(None, None)),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    combat_effect: Vec::new(),
                }),
                can_water: None,
                can_compost: None,
                attracts_disease: None,
                attracts_pests: None,
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        let mut compost = empty_item("MelvorBase:TestCompost", "Test Compost");
        compost.capabilities.compost = Some(CompostCapability {
            compost_modifier_template: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:FarmingAction".to_string(),
                    name: "FlatPestProtection".to_string(),
                },
                value: 30.0,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" },
                    "Plot": "Placeholder:Placeholder"
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
        });
        catalog.items.insert(compost.id.clone(), compost);
        catalog.shop_purchases.insert(
            "MelvorBase:GrowBonusBoost".to_string(),
            mk_shop(
                "MelvorBase:GrowBonusBoost",
                vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:FarmingAction".to_string(),
                        name: "PercentBonusesWhileGrowing".to_string(),
                    },
                    value: 0.5,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" }
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
            ),
        );

        let mut profile = PlayerProfile::default();
        profile
            .shop_purchases
            .insert("MelvorBase:GrowBonusBoost".to_string(), 1);
        profile
            .farming
            .unlocked_plots
            .insert("MelvorBase:Plot1".to_string());
        // Plot with is_growing: Some(false), is_watered: true, compost set on can_compost=false category!
        profile.farming.plot_assignments.insert(
            "MelvorBase:Plot1".to_string(),
            FarmingPlotAssignment {
                recipe_id: Some("MelvorBase:BonusFlower".to_string()),
                compost_item_id: Some("MelvorBase:TestCompost".to_string()),
                auto_water: false,
                is_watered: true,
                providing_bonuses: false,
                is_growing: Some(false),
                ..Default::default()
            },
        );
        let loadout = SkillLoadout::default();
        let wc_s = aggregate_stats(
            &catalog,
            &profile,
            &loadout,
            &ModifierContext::for_skill("MelvorBase:Woodcutting"),
        );
        // is_growing == Some(false) must NOT emit PercentBonusesWhileGrowing phantom bonus!
        assert!(approx_eq(
            wc_s.component_value("MelvorBase:WoodcuttingAction", "FlatExperience"),
            0.0,
            1e-9
        ));
        // Now mark is_growing: Some(true) -> emits 50% of 10.0 = 5.0!
        profile
            .farming
            .plot_assignments
            .get_mut("MelvorBase:Plot1")
            .unwrap()
            .is_growing = Some(true);
        let wc_s_grow = aggregate_stats(
            &catalog,
            &profile,
            &loadout,
            &ModifierContext::for_skill("MelvorBase:Woodcutting"),
        );
        assert!(approx_eq(
            wc_s_grow.component_value("MelvorBase:WoodcuttingAction", "FlatExperience"),
            5.0,
            1e-9
        ));

        // Farming plot context: is_watered applies (+20 DiseaseProtection), can_compost=false blocks compost (0 PestProtection)!
        let farm_ctx =
            ModifierContext::for_skill("MelvorBase:Farming").with_farming_plot("MelvorBase:Plot1");
        let farm_s = aggregate_stats(&catalog, &profile, &loadout, &farm_ctx);
        assert!(approx_eq(
            farm_s.component_value("MelvorBase:FarmingAction", "FlatDiseaseProtection"),
            20.0,
            1e-9
        ));
        assert!(approx_eq(
            farm_s.component_value("MelvorBase:FarmingAction", "FlatPestProtection"),
            0.0,
            1e-9
        ));
    }

    // 7. Standalone probability clamping for SkipStageChance & Equipment::PreservationChance (L1)
    {
        let mut catalog = GameCatalog::default();
        catalog.shop_purchases.insert(
            "MelvorBase:OvercapProbs".to_string(),
            mk_shop(
                "MelvorBase:OvercapProbs",
                vec![
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:ThievingAction".to_string(),
                            name: "SkipStageChance".to_string(),
                        },
                        value: 1.75,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Thieving", "Component": "Action" }
                        })),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    },
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:Equipment".to_string(),
                            name: "PreservationChance".to_string(),
                        },
                        value: -0.40,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Combat", "Component": "Equipment" }
                        })),
                        from_context: None,
                        condition: None,
                        scaling: None,
                    },
                ],
            ),
        );
        let mut profile = PlayerProfile::default();
        profile
            .shop_purchases
            .insert("MelvorBase:OvercapProbs".to_string(), 1);
        let loadout = SkillLoadout::default();
        let th_s = aggregate_stats(
            &catalog,
            &profile,
            &loadout,
            &ModifierContext::for_skill("MelvorBase:Thieving"),
        );
        assert!(approx_eq(
            th_s.component_value("MelvorBase:ThievingAction", "SkipStageChance"),
            1.0,
            1e-9
        ));
        let eq_s = aggregate_stats(&catalog, &profile, &loadout, &ModifierContext::for_combat());
        assert!(approx_eq(
            eq_s.component_value("MelvorBase:Equipment", "PreservationChance"),
            0.0,
            1e-9
        ));
        // Also verify upper bound clamp (> 1.0 -> 1.0) on Equipment::PreservationChance
        catalog.shop_purchases.insert(
            "MelvorBase:EquipPresHigh".to_string(),
            mk_shop(
                "MelvorBase:EquipPresHigh",
                vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Equipment".to_string(),
                        name: "PreservationChance".to_string(),
                    },
                    value: 2.0,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Combat", "Component": "Equipment" }
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
            ),
        );
        profile
            .shop_purchases
            .insert("MelvorBase:EquipPresHigh".to_string(), 1);
        let eq_s_high =
            aggregate_stats(&catalog, &profile, &loadout, &ModifierContext::for_combat());
        assert!(approx_eq(
            eq_s_high.component_value("MelvorBase:Equipment", "PreservationChance"),
            1.0,
            1e-9
        ));
    }
}

#[test]
fn combat_xp_and_loadout_contexts_do_not_leak() {
    use mi2_data::{
        AttackStance, CombatArea, ElementalBonus, Imbuement, MagicSpell, WeaponCapability,
    };

    let mut catalog = GameCatalog::default();
    catalog.combat_areas.insert(
        "MelvorBase:DarkArea".into(),
        CombatArea {
            id: "MelvorBase:DarkArea".into(),
            display_name: "Dark".into(),
            icon: String::new(),
            category: "MelvorBase:DarkAreas".into(),
            difficulty: None,
            darkness: 10,
            enemies: vec![],
            rewards: None,
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.attack_stances.insert(
        "MelvorBase:Stab".into(),
        AttackStance {
            id: "MelvorBase:Stab".into(),
            display_name: "Stab".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            accuracy_stat: "MelvorBase:StabAttackBonus".into(),
            evasion_stat: "MelvorBase:StabDefenceBonus".into(),
            experience_gain: vec![],
            bonuses: Some(ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Character".into(),
                        name: "FlatMaxHit".into(),
                    },
                    value: 99.0,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            }),
        },
    );
    catalog.imbuements.insert(
        "test:Imb".into(),
        Imbuement {
            id: "test:Imb".into(),
            display_name: "Imb".into(),
            icon: String::new(),
            element: "MelvorBase:Fire".into(),
            rune_costs: vec![],
            unlock_requirements: vec![],
            bonuses: Some(ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Character".into(),
                        name: "FlatMaxHit".into(),
                    },
                    value: 40.0,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            }),
        },
    );
    catalog.magic_spells.insert(
        "test:AirSpell".into(),
        MagicSpell {
            id: "test:AirSpell".into(),
            display_name: "Air".into(),
            icon: String::new(),
            book: "MelvorBase:Standard".into(),
            element: "MelvorBase:Air".into(),
            stats: CombatStatsBlock::default(),
            rune_costs: vec![],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );
    catalog.elemental_bonuses.insert(
        "test:FireVsEarth".into(),
        ElementalBonus {
            id: "test:FireVsEarth".into(),
            display_name: "Fire vs Earth".into(),
            player_element: "MelvorBase:Fire".into(),
            enemy_element: "MelvorBase:Earth".into(),
            is_positive_for_player: true,
            bonuses: Some(ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Character".into(),
                        name: "PercentMaxHit".into(),
                    },
                    value: 0.15,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" }
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            }),
        },
    );
    let mut sword = empty_item("test:FireSword", "Fire Sword");
    sword.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "test:Sword".into(),
        damage_type: "MelvorBase:Normal".into(),
        elements: vec!["MelvorBase:Fire".into()],
        required_ammo_type: None,
    });
    catalog.items.insert(sword.id.clone(), sword);
    catalog.shop_purchases.insert(
        "test:BlueMoon".into(),
        ShopPurchase {
            id: "test:BlueMoon".into(),
            display_name: "Blue Moon".into(),
            description: None,
            icon: String::new(),
            subcategory: String::new(),
            provides: ShopProvides::default(),
            costs: CostBundle::default(),
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.shop_purchases.insert(
        "test:XPBoost".into(),
        ShopPurchase {
            id: "test:XPBoost".into(),
            display_name: "XP".into(),
            description: None,
            icon: String::new(),
            subcategory: String::new(),
            provides: ShopProvides {
                bonuses: Some(ModifierBundle {
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:Experience".into(),
                            name: "PercentXPGained".into(),
                        },
                        value: 0.05,
                        local_context: Some(json!({ "Component": null })),
                        from_context: Some(json!({
                            "Type": "MelvorBase:CombatExperience",
                            "Data": { "Component": { "Entity": "MelvorBase:Combat", "Component": "ExperienceGain" } }
                        })),
                        condition: None,
                        scaling: None,
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            },
            costs: CostBundle::default(),
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut profile = PlayerProfile::default();
    profile.shop_purchases.insert("test:XPBoost".into(), 1);
    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:FireSword".into());
    loadout.attack_stance = Some("MelvorBase:Stab".into());
    loadout.magic_spell = Some("test:AirSpell".into());
    loadout.magic_imbuement = Some("test:Imb".into());

    // 1. Combat::ExperienceGain boosts Attack XP, NOT Prayer or Slayer XP.
    let mut atk_ctx = ModifierContext::for_combat().with_combat_area("MelvorBase:DarkArea");
    atk_ctx.experience_skill_id = Some("MelvorBase:Attack".into());
    let mut pray_ctx = atk_ctx.clone();
    pray_ctx.experience_skill_id = Some("MelvorBase:Prayer".into());
    let mut slayer_ctx = atk_ctx.clone();
    slayer_ctx.experience_skill_id = Some("MelvorBase:Slayer".into());
    assert!(approx_eq(
        aggregate_stats(&catalog, &profile, &loadout, &atk_ctx)
            .compute_xp_to_add(100.0)
            .final_value,
        105.0,
        1e-6
    ));
    assert!(approx_eq(
        aggregate_stats(&catalog, &profile, &loadout, &pray_ctx)
            .compute_xp_to_add(100.0)
            .final_value,
        100.0,
        1e-6
    ));
    assert!(approx_eq(
        aggregate_stats(&catalog, &profile, &loadout, &slayer_ctx)
            .compute_xp_to_add(100.0)
            .final_value,
        100.0,
        1e-6
    ));

    // 2. Melee loadout ignores leftover magic_spell and uses weapon Fire element (+15% vs Earth).
    let mut melee_ctx = ModifierContext::for_combat();
    melee_ctx.enemy_element = Some("MelvorBase:Earth".into());
    let melee_stats = aggregate_stats(&catalog, &profile, &loadout, &melee_ctx);
    assert!(approx_eq(
        melee_stats.component_value("MelvorBase:Character", "PercentMaxHit"),
        0.15,
        1e-9
    ));

    // 3. Enemy context ignores player's loadout.attack_stance and loadout.magic_imbuement.
    let enemy_stats = aggregate_stats(&catalog, &profile, &loadout, &ModifierContext::for_enemy());
    assert!(approx_eq(
        enemy_stats.component_value("MelvorBase:Character", "FlatMaxHit"),
        0.0,
        1e-9
    ));

    // 4. ModifierContext::for_skill("Prayer" | "Slayer") also omits Combat::ExperienceGain.
    let pray_skill_ctx =
        ModifierContext::for_skill("MelvorBase:Prayer").with_combat_area("MelvorBase:DarkArea");
    let slayer_skill_ctx =
        ModifierContext::for_skill("MelvorBase:Slayer").with_combat_area("MelvorBase:DarkArea");
    assert!(approx_eq(
        aggregate_stats(&catalog, &profile, &loadout, &pray_skill_ctx)
            .compute_xp_to_add(100.0)
            .final_value,
        100.0,
        1e-6
    ));
    assert!(approx_eq(
        aggregate_stats(&catalog, &profile, &loadout, &slayer_skill_ctx)
            .compute_xp_to_add(100.0)
            .final_value,
        100.0,
        1e-6
    ));

    // 5. Magic weapon with attack_stance = None still resolves loadout.magic_spell under for_combat().
    catalog.weapon_types.insert(
        "test:StaffType".into(),
        mi2_data::WeaponType {
            id: "test:StaffType".into(),
            display_name: "Staff".into(),
            stances: vec!["test:Cast".into()],
        },
    );
    catalog.attack_stances.insert(
        "test:Cast".into(),
        AttackStance {
            id: "test:Cast".into(),
            display_name: "Cast".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Magic".into(),
            accuracy_stat: String::new(),
            evasion_stat: String::new(),
            experience_gain: vec![],
            bonuses: None,
        },
    );
    catalog.items.insert(
        "test:Staff".into(),
        Item {
            id: "test:Staff".into(),
            display_name: "Staff".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GP".into(),
                quantity: 0,
            },
            capabilities: ItemCapabilities {
                weapon: Some(WeaponCapability {
                    weapon_type: "test:StaffType".into(),
                    damage_type: "MelvorBase:Normal".into(),
                    elements: vec!["MelvorBase:Fire".into()],
                    required_ammo_type: None,
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    let mut magic_lo = SkillLoadout::default();
    magic_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Staff".into());
    magic_lo.magic_spell = Some("test:AirSpell".into());
    let mut magic_ctx = ModifierContext::for_combat();
    magic_ctx.enemy_element = Some("MelvorBase:Earth".into());
    // Weapon-inferred Magic style activates AirSpell, overriding the Fire staff element so FireVsEarth (+0.15) is 0.0.
    assert!(approx_eq(
        aggregate_stats(&catalog, &profile, &magic_lo, &magic_ctx)
            .component_value("MelvorBase:Character", "PercentMaxHit"),
        0.0,
        1e-9
    ));
}
