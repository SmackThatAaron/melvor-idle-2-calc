use std::collections::BTreeSet;
use std::sync::OnceLock;

use mi2_data::profile::{
    AgilityTechniqueProgress, AstrologyConstellationState, ConsumableSlotConfig, DepletionMode,
    HuntingAnimalProgress, PlayerProfile, SkillLoadout,
};
use mi2_data::{
    AgilityCourse, AgilityCoursePath, AgilityObstacle, AgilityTechnique, ArtisanRecipe,
    AstrologyBonusesEvent, AstrologyConstellation, AstrologyItemEvent, AstrologyObservationEvent,
    AstrologyTableEvent, ChanceItemQty, ComponentModifier, CookingRecipe, CostBundle, CurrencyQty,
    CurrencyRange, FiremakingBonfire, FiremakingEvent, FiremakingRecipe, FishingBaitCapability,
    FishingLocation, FishingRecipe, FoodCapability, GameCatalog, HerbloreRecipe, HuntingAnimal,
    HuntingAnimalSpecies, HuntingJournalBonus, HuntingLocation, HuntingTrapCapability, Item,
    ItemCapabilities, ItemQty, MasteryGuildTask, MiningRecipe, ModifierBundle, OvergrowthEffect,
    SacrificialAnvilRewardMode, ShopProvides, ShopPurchase, StatKey, ThievingLocation,
    ThievingRecipe, TimedCompletionReward, ToolbeltCapability, ToolbeltSlot, TypedData,
    WeightedEventRef, WeightedItemDrop, WeightedSpeciesRef, WoodcuttingRecipe, load_catalog,
};
use mi2_pck::ExtractedBundle;
use mi2_pck::extract_game_bundle;
use mi2_pck::steam::detect_melvor_install;
use mi2_sim::skills::{
    MilestoneKind, ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, StopReason,
    simulate_skill_trial,
};
use mi2_sim::stats::ModifierSourceKind;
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

fn comp_mod(
    stats_type: &str,
    name: &str,
    value: f64,
    entity: &str,
    component: &str,
) -> ComponentModifier {
    ComponentModifier {
        stat: StatKey {
            stats_type: stats_type.to_string(),
            name: name.to_string(),
        },
        value,
        local_context: Some(json!({
            "Component": { "Entity": entity, "Component": component }
        })),
        from_context: None,
        condition: None,
        scaling: None,
    }
}

fn toolbelt_item(
    id: &str,
    name: &str,
    slot: &str,
    mods: Vec<ComponentModifier>,
    can_equip_quantity: bool,
    consumes_on: Vec<TypedData>,
) -> Item {
    let mut item = make_item(id, name, 10);
    item.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: slot.to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: mods,
            combat_effect: Vec::new(),
        }),
        can_equip_quantity,
        consumes_on,
    });
    item
}

fn food_item(id: &str, name: &str, healing: i64) -> Item {
    let mut item = make_item(id, name, 5);
    item.capabilities.food = Some(FoodCapability {
        base_healing: healing,
        bonuses: None,
    });
    item
}

fn default_cfg(stop_condition: StopCondition) -> SkillSimConfig {
    SkillSimConfig {
        stop_condition,
        progression_mode: ProgressionMode::Dynamic,
        ..SkillSimConfig::default()
    }
}

#[test]
fn test_gathering_woodcutting_mining_fishing_mechanics() {
    let mut catalog = GameCatalog::default();

    // ---------- 1. Woodcutting ----------
    for (id, name) in [
        ("MelvorBase:NormalLog", "Normal Log"),
        ("MelvorBase:BirdNest", "Bird Nest"),
        ("MelvorBase:TreeSap", "Tree Sap"),
    ] {
        catalog.items.insert(id.to_string(), make_item(id, name, 2));
    }
    catalog.woodcutting_recipes.insert(
        "MelvorBase:NormalTree".to_string(),
        WoodcuttingRecipe {
            id: "MelvorBase:NormalTree".to_string(),
            display_name: "Normal Tree".to_string(),
            icon: String::new(),
            category: Some("MelvorBase:StandardTrees".to_string()),
            subcategory: None,
            base_experience: 25.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "MelvorBase:NormalLog".to_string(),
                quantity: 1,
            },
            base_max_health: 5,
            random_products_per_hit: vec![ChanceItemQty {
                item_id: "MelvorBase:BirdNest".to_string(),
                quantity: 1,
                chance: 0.25,
                is_collectable: false,
            }],
            random_products_per_cut: vec![ChanceItemQty {
                item_id: "MelvorBase:TreeSap".to_string(),
                quantity: 1,
                chance: 0.50,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.overgrowth_effects.insert(
        "MelvorBase:LushBark".to_string(),
        OvergrowthEffect {
            id: "MelvorBase:LushBark".to_string(),
            display_name: "Lush Bark".to_string(),
            icon: String::new(),
            applies_to_category: "MelvorBase:StandardTrees".to_string(),
            bonuses: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:WoodcuttingAction".to_string(),
                    name: "FlatProductQuantity".to_string(),
                },
                value: 1.0,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Woodcutting", "Component": "Action" },
                    "Recipe": "Placeholder:Placeholder"
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
        },
    );

    let profile = PlayerProfile::default();
    let base_loadout = SkillLoadout::default();
    let wc_target = SkillActionTarget::Woodcutting {
        recipe_id: "MelvorBase:NormalTree".to_string(),
    };

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(101);
    let wc_base = simulate_skill_trial(
        &catalog,
        &profile,
        &base_loadout,
        &wc_target,
        &default_cfg(StopCondition::Actions(200)),
        &mut rng,
    );
    assert_eq!(wc_base.stop_reason, StopReason::ActionsReached);
    assert_eq!(wc_base.actions_completed, 200);
    // 5 HP * 200 cuts = exactly 1000 hits when no WeakSpot/InstantCut/DoubleDamage.
    assert_eq!(wc_base.sub_actions_performed, 1000);
    assert_eq!(
        wc_base.items_produced.get("MelvorBase:NormalLog").copied(),
        Some(200)
    );
    assert!(
        wc_base
            .byproducts_produced
            .get("MelvorBase:BirdNest")
            .copied()
            .unwrap_or(0)
            > 150,
        "Expected per-hit BirdNest drops across 1000 hits"
    );
    assert!(
        wc_base
            .byproducts_produced
            .get("MelvorBase:TreeSap")
            .copied()
            .unwrap_or(0)
            > 50,
        "Expected per-cut TreeSap drops across 200 cuts"
    );
    assert!((wc_base.elapsed_hours - (1000.0 / 3600.0)).abs() < 1e-4);

    // Now add axe granting WeakSpotChance, DoublingChance, and Overgrowth ApplicationChance.
    let wc_axe = toolbelt_item(
        "MelvorBase:TestAxe",
        "Test Axe",
        "MelvorBase:AxeSlot",
        vec![
            comp_mod(
                "MelvorBase:WoodcuttingAction",
                "WeakSpotChance",
                0.50,
                "MelvorBase:Woodcutting",
                "Action",
            ),
            comp_mod(
                "MelvorBase:WoodcuttingAction",
                "DoublingChance",
                0.50,
                "MelvorBase:Woodcutting",
                "Action",
            ),
            comp_mod(
                "MelvorBase:WoodcuttingAction",
                "ApplicationChance",
                0.25,
                "MelvorBase:Woodcutting",
                "Action",
            ),
        ],
        false,
        Vec::new(),
    );
    catalog.items.insert(wc_axe.id.clone(), wc_axe);
    let mut wc_buffed_loadout = SkillLoadout::default();
    wc_buffed_loadout.toolbelt.insert(
        "MelvorBase:AxeSlot".to_string(),
        "MelvorBase:TestAxe".to_string(),
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(101);
    let wc_buffed = simulate_skill_trial(
        &catalog,
        &profile,
        &wc_buffed_loadout,
        &wc_target,
        &default_cfg(StopCondition::Actions(200)),
        &mut rng,
    );
    assert!(
        wc_buffed.sub_actions_performed < wc_base.sub_actions_performed,
        "WeakSpotChance must reduce tree hits needed for 200 cuts"
    );
    assert!(
        wc_buffed
            .items_produced
            .get("MelvorBase:NormalLog")
            .copied()
            .unwrap_or(0)
            > 250,
        "Doubling + Overgrowth FlatProductQuantity must increase logs produced"
    );

    // ---------- 2. Mining ----------
    for (id, name) in [
        ("MelvorBase:CopperOre", "Copper Ore"),
        ("MelvorBase:Topaz", "Topaz"),
        ("MelvorBase:Stone", "Stone"),
        ("MelvorBase:AirEssence", "Air Essence"),
        ("MelvorBase:CopperBar", "Copper Bar"),
    ] {
        catalog.items.insert(id.to_string(), make_item(id, name, 4));
    }
    catalog
        .mining_stone_items
        .push("MelvorBase:Stone".to_string());
    catalog
        .mining_essence_items
        .push("MelvorBase:AirEssence".to_string());
    catalog.mining_recipes.insert(
        "MelvorBase:CopperRock".to_string(),
        MiningRecipe {
            id: "MelvorBase:CopperRock".to_string(),
            display_name: "Copper Rock".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 1000.0,
            base_product_chance: 0.25,
            product: ItemQty {
                item_id: "MelvorBase:CopperOre".to_string(),
                quantity: 1,
            },
            random_products_per_hit: vec![ChanceItemQty {
                item_id: "MelvorBase:Topaz".to_string(),
                quantity: 1,
                chance: 0.15,
                is_collectable: false,
            }],
            bar_item: Some("MelvorBase:CopperBar".to_string()),
            stone_item: None,
            essence_item: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let pickaxe = toolbelt_item(
        "MelvorBase:TestPickaxe",
        "Test Pickaxe",
        "MelvorBase:PickaxeSlot",
        vec![
            comp_mod(
                "MelvorBase:MiningAction",
                "StoneItemChance",
                0.20,
                "MelvorBase:Mining",
                "Action",
            ),
            comp_mod(
                "MelvorBase:MiningAction",
                "EssenceItemChance",
                0.20,
                "MelvorBase:Mining",
                "Action",
            ),
            comp_mod(
                "MelvorBase:MiningAction",
                "BarItemChance",
                0.25,
                "MelvorBase:Mining",
                "Action",
            ),
            comp_mod(
                "MelvorBase:MiningAction",
                "ShatterChance",
                0.25,
                "MelvorBase:Mining",
                "Action",
            ),
        ],
        false,
        Vec::new(),
    );
    catalog.items.insert(pickaxe.id.clone(), pickaxe);
    let mut mining_loadout = SkillLoadout::default();
    mining_loadout.toolbelt.insert(
        "MelvorBase:PickaxeSlot".to_string(),
        "MelvorBase:TestPickaxe".to_string(),
    );

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(202);
    let mining = simulate_skill_trial(
        &catalog,
        &profile,
        &mining_loadout,
        &SkillActionTarget::Mining {
            recipe_id: "MelvorBase:CopperRock".to_string(),
        },
        &default_cfg(StopCondition::Actions(300)),
        &mut rng,
    );
    assert_eq!(mining.actions_completed, 300);
    // Pity-progress at 0.25 guarantees at most 4 hits per break.
    assert!(mining.sub_actions_performed <= 300 * 4);
    assert!(mining.sub_actions_performed > 300);
    assert!(
        mining
            .items_produced
            .get("MelvorBase:CopperOre")
            .copied()
            .unwrap_or(0)
            > 350,
        "Shatter 3x product multiplier must increase CopperOre above 300"
    );
    assert!(
        mining
            .xp_gained
            .get("MelvorBase:Mining")
            .copied()
            .unwrap_or(0.0)
            > 300.0 * 20.0,
        "Shatter 2x XP multiplier must increase Mining XP above base"
    );
    for side in [
        "MelvorBase:Topaz",
        "MelvorBase:Stone",
        "MelvorBase:AirEssence",
        "MelvorBase:CopperBar",
    ] {
        assert!(
            mining.byproducts_produced.get(side).copied().unwrap_or(0) > 0,
            "Expected Mining side-drop `{side}`"
        );
    }

    // ---------- 3. Fishing ----------
    for (id, name) in [
        ("MelvorBase:RawShrimp", "Raw Shrimp"),
        ("MelvorBase:RawSardine", "Raw Sardine"),
        ("MelvorBase:OldBoot", "Old Boot"),
        ("MelvorBase:FishingChest", "Fishing Chest"),
    ] {
        catalog.items.insert(id.to_string(), make_item(id, name, 3));
    }
    let mut bait_item = make_item("MelvorBase:WormBait", "Worm Bait", 1);
    bait_item.capabilities.fishing_bait = Some(FishingBaitCapability {
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![
                comp_mod(
                    "MelvorBase:FishingAction",
                    "FlatFishChance",
                    0.30,
                    "MelvorBase:Fishing",
                    "Action",
                ),
                comp_mod(
                    "MelvorBase:FishingAction",
                    "SecondSpecialItemChance",
                    0.50,
                    "MelvorBase:Fishing",
                    "Action",
                ),
            ],
            combat_effect: Vec::new(),
        }),
    });
    catalog.items.insert(bait_item.id.clone(), bait_item);
    let rod = toolbelt_item(
        "MelvorBase:TestRod",
        "Test Rod",
        "MelvorBase:RodSlot",
        vec![comp_mod(
            "MelvorBase:FishingBait",
            "PreservationChance",
            0.25,
            "MelvorBase:Fishing",
            "BaitComponent",
        )],
        false,
        Vec::new(),
    );
    catalog.items.insert(rod.id.clone(), rod);
    catalog.fishing_locations.insert(
        "MelvorBase:Shallows".to_string(),
        FishingLocation {
            id: "MelvorBase:Shallows".to_string(),
            display_name: "Shallows".to_string(),
            icon: String::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.fishing_recipes.insert(
        "MelvorBase:ShallowSpot".to_string(),
        FishingRecipe {
            id: "MelvorBase:ShallowSpot".to_string(),
            display_name: "Shallow Spot".to_string(),
            icon: String::new(),
            location: "MelvorBase:Shallows".to_string(),
            subcategory: None,
            base_experience: 15.0,
            base_min_interval: 2000.0,
            base_max_interval: 6000.0,
            fish_chance: 0.65,
            junk_item: Some("MelvorBase:OldBoot".to_string()),
            random_products: vec![
                WeightedItemDrop {
                    item_id: "MelvorBase:RawShrimp".to_string(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 3.0,
                },
                WeightedItemDrop {
                    item_id: "MelvorBase:RawSardine".to_string(),
                    min_quantity: 1,
                    max_quantity: 2,
                    weight: 1.0,
                },
            ],
            special_products: vec![ChanceItemQty {
                item_id: "MelvorBase:FishingChest".to_string(),
                quantity: 1,
                chance: 0.20,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let mut fish_loadout = SkillLoadout::default();
    fish_loadout.toolbelt.insert(
        "MelvorBase:RodSlot".to_string(),
        "MelvorBase:TestRod".to_string(),
    );
    fish_loadout.bait = Some(ConsumableSlotConfig {
        item_id: "MelvorBase:WormBait".to_string(),
        depletion_mode: DepletionMode::Deplete,
        quantity_override: Some(50),
        enabled: true,
    });

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(303);
    let fishing = simulate_skill_trial(
        &catalog,
        &profile,
        &fish_loadout,
        &SkillActionTarget::Fishing {
            recipe_id: "MelvorBase:ShallowSpot".to_string(),
            priority_product_id: None,
        },
        &default_cfg(StopCondition::Actions(300)),
        &mut rng,
    );
    assert_eq!(fishing.actions_completed, 300);
    // Mean interval across [2s, 6s] is ~4s -> 300 catches takes ~1200s = 0.333h (strictly in (0.17h, 0.50h)).
    assert!(fishing.elapsed_hours > 2000.0 * 300.0 / 3_600_000.0);
    assert!(fishing.elapsed_hours < 6000.0 * 300.0 / 3_600_000.0);
    // Bait burns exactly 50 stock and fishing continues unbuffed without halting!
    assert_eq!(
        fishing
            .consumables_consumed
            .get("MelvorBase:WormBait")
            .copied(),
        Some(50)
    );
    assert!(fishing.preservation_procs > 0);
    assert!(
        fishing
            .items_produced
            .get("MelvorBase:RawShrimp")
            .copied()
            .unwrap_or(0)
            > 0
    );
    assert!(
        fishing
            .items_produced
            .get("MelvorBase:RawSardine")
            .copied()
            .unwrap_or(0)
            > 0
    );
    assert!(
        fishing
            .byproducts_produced
            .get("MelvorBase:OldBoot")
            .copied()
            .unwrap_or(0)
            > 0,
        "Junk should drop after bait expires"
    );
    assert!(
        fishing
            .byproducts_produced
            .get("MelvorBase:FishingChest")
            .copied()
            .unwrap_or(0)
            > 20,
        "Special table should drop FishingChest"
    );
    // XP awarded on every catch including junk
    assert!((fishing.xp_gained["MelvorBase:Fishing"] - 300.0 * 15.0).abs() < 1e-6);
}

#[test]
fn test_artisan_cooking_herblore_firemaking_steps_and_preservation() {
    let mut catalog = GameCatalog::default();
    for (id, name, gp) in [
        ("MelvorBase:CopperBar", "Copper Bar", 10),
        ("MelvorBase:CopperDagger", "Copper Dagger", 30),
        ("MelvorBase:MetalScrap", "Metal Scrap", 5),
        ("MelvorBase:RawFish", "Raw Fish", 4),
        ("MelvorBase:CookedFish", "Cooked Fish", 12),
        ("MelvorBase:HerbLeaf", "Herb Leaf", 5),
        ("MelvorBase:SpeedPotion", "Speed Potion", 20),
        ("MelvorBase:NormalLog", "Normal Log", 2),
        ("MelvorBase:Ash", "Ash", 1),
        ("MelvorBase:Charcoal", "Charcoal", 3),
        ("MelvorBase:Ember", "Ember", 4),
        ("MelvorBase:AnvilRelic", "Anvil Relic", 50),
    ] {
        catalog
            .items
            .insert(id.to_string(), make_item(id, name, gp));
    }

    // ---------- 1. Multi-step Artisan (Smithing) ----------
    catalog.artisan_recipes.insert(
        "MelvorBase:SmithCopperDagger".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:SmithCopperDagger".to_string(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: "Copper Dagger".to_string(),
            icon: String::new(),
            category: Some("MelvorBase:Weapons".to_string()),
            subcategory: None,
            base_experience: 40.0,
            base_interval: 1000.0,
            steps: 3,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:CopperBar".to_string(),
                    quantity: 2,
                }],
                currencies: Vec::new(),
            },
            products: vec![
                ChanceItemQty {
                    item_id: "MelvorBase:CopperDagger".to_string(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                },
                ChanceItemQty {
                    item_id: "MelvorBase:MetalScrap".to_string(),
                    quantity: 1,
                    chance: 0.50,
                    is_collectable: false,
                },
            ],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.sacrificial_anvil_reward_modes.insert(
        "MelvorBase:SacrificialAnvil".to_string(),
        SacrificialAnvilRewardMode {
            id: "MelvorBase:SacrificialAnvil".to_string(),
            display_name: "Sacrificial Anvil".to_string(),
            unlock_requirements: Vec::new(),
            bonus_xp_weight: 1.0,
            bonus_xp_multiplier: 2.0,
            bonus_sale_value_weight: 1.0,
            bonus_sale_value_multiplier: 2.0,
            collectable_weight: 2.0,
            collectables: vec![WeightedItemDrop {
                item_id: "MelvorBase:AnvilRelic".to_string(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            allowed_categories: vec!["MelvorBase:Weapons".to_string()],
            disallowed_categories: Vec::new(),
        },
    );
    let hammer = toolbelt_item(
        "MelvorBase:TestHammer",
        "Test Hammer",
        "MelvorBase:HammerSlot",
        vec![
            comp_mod(
                "MelvorBase:ArtisanAction",
                "PreservationChance",
                0.40,
                "MelvorBase:Smithing",
                "Action",
            ),
            comp_mod(
                "MelvorBase:ArtisanAction",
                "DoublingChance",
                0.35,
                "MelvorBase:Smithing",
                "Action",
            ),
            comp_mod(
                "MelvorBase:ArtisanAction",
                "SkipStepChance",
                0.40,
                "MelvorBase:Smithing",
                "Action",
            ),
            comp_mod(
                "MelvorBase:ArtisanAction",
                "FlatProductQuantity",
                1.0,
                "MelvorBase:Smithing",
                "Action",
            ),
        ],
        false,
        Vec::new(),
    );
    catalog.items.insert(hammer.id.clone(), hammer);

    let profile = PlayerProfile::default();
    let mut smith_loadout = SkillLoadout::default();
    smith_loadout.toolbelt.insert(
        "MelvorBase:HammerSlot".to_string(),
        "MelvorBase:TestHammer".to_string(),
    );

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(401);
    let smith = simulate_skill_trial(
        &catalog,
        &profile,
        &smith_loadout,
        &SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Smithing".to_string(),
            recipe_id: "MelvorBase:SmithCopperDagger".to_string(),
            alternative_reward_mode_id: None,
        },
        &default_cfg(StopCondition::Actions(200)),
        &mut rng,
    );
    assert_eq!(smith.actions_completed, 200);
    // 3 steps * 200 = 600 max steps; SkipStepChance 40% must strictly reduce step count.
    assert!(smith.sub_actions_performed < 600);
    // Preservation 40% must reduce CopperBar consumption below 200 * 2 = 400.
    assert!(
        smith
            .ingredients_consumed
            .get("MelvorBase:CopperBar")
            .copied()
            .unwrap_or(0)
            < 350
    );
    assert!(smith.preservation_procs > 40);
    // FlatProductQuantity +1 gives base 2 per craft + 35% doubling -> strictly > 450 daggers.
    assert!(
        smith
            .items_produced
            .get("MelvorBase:CopperDagger")
            .copied()
            .unwrap_or(0)
            > 450
    );
    assert!(
        smith
            .items_produced
            .get("MelvorBase:MetalScrap")
            .copied()
            .unwrap_or(0)
            > 50
    );

    // Alternative reward mode: Sacrificial Anvil yields GP + collectables instead of daggers
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(402);
    let anvil = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Smithing".to_string(),
            recipe_id: "MelvorBase:SmithCopperDagger".to_string(),
            alternative_reward_mode_id: Some("MelvorBase:SacrificialAnvil".to_string()),
        },
        &default_cfg(StopCondition::Actions(100)),
        &mut rng,
    );
    assert!(anvil.items_produced.is_empty());
    assert!(
        anvil
            .currency_gained
            .get("MelvorBase:GoldPieces")
            .copied()
            .unwrap_or(0)
            > 0
    );
    assert!(
        anvil
            .byproducts_produced
            .get("MelvorBase:AnvilRelic")
            .copied()
            .unwrap_or(0)
            > 0
    );

    // ---------- 2. Cooking burn scaling with Difficulty ----------
    catalog.cooking_recipes.insert(
        "MelvorBase:CookFish".to_string(),
        CookingRecipe {
            id: "MelvorBase:CookFish".to_string(),
            display_name: "Cook Fish".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 30.0,
            base_interval: 2000.0,
            difficulty: 50.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:RawFish".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:CookedFish".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let mut low_cook_profile = PlayerProfile::default();
    low_cook_profile.set_skill_level("MelvorBase:Cooking", 1);
    let mut high_cook_profile = PlayerProfile::default();
    high_cook_profile.set_skill_level("MelvorBase:Cooking", 50);

    let cook_target = SkillActionTarget::Cooking {
        recipe_id: "MelvorBase:CookFish".to_string(),
    };
    let mut frozen_cook_cfg = default_cfg(StopCondition::Actions(400));
    frozen_cook_cfg.progression_mode = ProgressionMode::FrozenSnapshot;

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(403);
    let cook_lv1 = simulate_skill_trial(
        &catalog,
        &low_cook_profile,
        &SkillLoadout::default(),
        &cook_target,
        &frozen_cook_cfg,
        &mut rng,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(403);
    let cook_lv50 = simulate_skill_trial(
        &catalog,
        &high_cook_profile,
        &SkillLoadout::default(),
        &cook_target,
        &frozen_cook_cfg,
        &mut rng,
    );
    // At Lv 1 vs Difficulty 50: success = (69+1)/(69+50) = 70/119 ≈ 58.8% -> ~165 burns out of 400.
    assert!(cook_lv1.failures > 110 && cook_lv1.failures < 220);
    assert_eq!(
        cook_lv1.items_produced["MelvorBase:CookedFish"] + cook_lv1.failures,
        400
    );
    assert_eq!(cook_lv50.failures, 0);
    assert_eq!(cook_lv50.items_produced["MelvorBase:CookedFish"], 400);

    // ---------- 3. Herblore 4-stage Preparing/Heating/Stirring/Bottling (10-bottle batch) ----------
    catalog.herblore_recipes.insert(
        "MelvorBase:BrewSpeedPotion".to_string(),
        HerbloreRecipe {
            id: "MelvorBase:BrewSpeedPotion".to_string(),
            display_name: "Speed Potion".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 50.0,
            base_preparing_interval: 2000.0,
            base_heating_interval: 3000.0,
            base_stirring_interval: 4000.0,
            base_bottling_interval: 1000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:HerbLeaf".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:SpeedPotion".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let cauldron = toolbelt_item(
        "MelvorBase:TestCauldron",
        "Test Cauldron",
        "MelvorBase:CauldronSlot",
        vec![comp_mod(
            "MelvorBase:HerbloreAction",
            "PreservationChance",
            0.50,
            "MelvorBase:Herblore",
            "Action",
        )],
        false,
        Vec::new(),
    );
    catalog.items.insert(cauldron.id.clone(), cauldron);
    let mut herb_loadout = SkillLoadout::default();
    herb_loadout.toolbelt.insert(
        "MelvorBase:CauldronSlot".to_string(),
        "MelvorBase:TestCauldron".to_string(),
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(404);
    let herb = simulate_skill_trial(
        &catalog,
        &profile,
        &herb_loadout,
        &SkillActionTarget::Herblore {
            recipe_id: "MelvorBase:BrewSpeedPotion".to_string(),
        },
        &default_cfg(StopCondition::Actions(10)),
        &mut rng,
    );
    // Exact 10-bottle batch = Prep(2s) + Heat(3s) + Stir(4s) + 10 * Bottle(1s) = 19s; 13 total phases.
    assert_eq!(herb.actions_completed, 10);
    assert_eq!(herb.sub_actions_performed, 13);
    assert!((herb.elapsed_hours - (19.0 / 3600.0)).abs() < 1e-5);
    assert_eq!(herb.items_produced["MelvorBase:SpeedPotion"], 10);
    assert!(
        herb.ingredients_consumed
            .get("MelvorBase:HerbLeaf")
            .copied()
            .unwrap_or(0)
            < 10
    );

    // ---------- 4. Firemaking Ash/Charcoal byproducts & ZERO Bonfire bonuses ----------
    catalog.firemaking_recipes.insert(
        "MelvorBase:BurnNormalLog".to_string(),
        FiremakingRecipe {
            id: "MelvorBase:BurnNormalLog".to_string(),
            display_name: "Normal Log".to_string(),
            icon: String::new(),
            category: Some("MelvorBase:Logs".to_string()),
            subcategory: None,
            base_experience: 40.0,
            base_interval: 2000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:NormalLog".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            products: vec![
                ChanceItemQty {
                    item_id: "MelvorBase:Ash".to_string(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                },
                ChanceItemQty {
                    item_id: "MelvorBase:Charcoal".to_string(),
                    quantity: 1,
                    chance: 0.40,
                    is_collectable: false,
                },
            ],
            currency_reward: Some(CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".to_string(),
                quantity: 10,
            }),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.firemaking_events.insert(
        "MelvorBase:EmberEvent".to_string(),
        FiremakingEvent {
            id: "MelvorBase:EmberEvent".to_string(),
            display_name: "Glowing Ember".to_string(),
            icon: String::new(),
            chance: 0.30,
            reward: Some(ItemQty {
                item_id: "MelvorBase:Ember".to_string(),
                quantity: 1,
            }),
            requirements: Vec::new(),
            category: Some("MelvorBase:Logs".to_string()),
        },
    );
    // Inject synthetic disabled Bonfire & UnlockBonfire shop purchase to verify ZERO bonfire bonuses apply!
    catalog.firemaking_bonfires.insert(
        "MelvorBase:NormalBonfire".to_string(),
        FiremakingBonfire {
            id: "MelvorBase:NormalBonfire".to_string(),
            display_name: "Normal Bonfire".to_string(),
            icon: String::new(),
            max_duration: 60_000.0,
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:Experience",
                    "PercentXPGained",
                    10.0,
                    "MelvorBase:Firemaking",
                    "Experience",
                )],
                combat_effect: Vec::new(),
            }),
            requirements: Vec::new(),
        },
    );
    catalog.shop_purchases.insert(
        "MelvorBase:UnlockBonfire".to_string(),
        ShopPurchase {
            id: "MelvorBase:UnlockBonfire".to_string(),
            display_name: "Unlock Bonfire".to_string(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: Vec::new(),
                currencies: Vec::new(),
                bonuses: Some(ModifierBundle {
                    global: Vec::new(),
                    component: vec![comp_mod(
                        "MelvorBase:FiremakingAction",
                        "PercentInterval",
                        -0.90,
                        "MelvorBase:Firemaking",
                        "Action",
                    )],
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
    let mut fm_profile = PlayerProfile::default();
    fm_profile.set_shop_purchase("MelvorBase:UnlockBonfire", 1);

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(405);
    let fm = simulate_skill_trial(
        &catalog,
        &fm_profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Firemaking {
            recipe_id: "MelvorBase:BurnNormalLog".to_string(),
        },
        &default_cfg(StopCondition::Actions(100)),
        &mut rng,
    );
    assert_eq!(fm.actions_completed, 100);
    // Exact 2000ms * 100 = 200s (zero Bonfire interval speedup) and exact 40 * 100 = 4000 XP (zero Bonfire XP bonus)
    assert!((fm.elapsed_hours - (200.0 / 3600.0)).abs() < 1e-5);
    assert!((fm.xp_gained["MelvorBase:Firemaking"] - 4000.0).abs() < 1e-6);
    assert_eq!(fm.byproducts_produced["MelvorBase:Ash"], 100);
    assert!(
        fm.byproducts_produced
            .get("MelvorBase:Charcoal")
            .copied()
            .unwrap_or(0)
            > 15
    );
    assert!(
        fm.byproducts_produced
            .get("MelvorBase:Ember")
            .copied()
            .unwrap_or(0)
            > 10
    );
    assert_eq!(fm.currency_gained["MelvorBase:GoldPieces"], 1000);
}

#[test]
fn test_hunting_journal_dynamic_leveling_speeds_up_run() {
    let mut catalog = GameCatalog::default();
    for (id, name) in [
        ("MelvorBase:RabbitMeat", "Rabbit Meat"),
        ("MelvorBase:RabbitTracks", "Rabbit Tracks"),
        ("MelvorBase:GoldenFur", "Golden Fur"),
        ("MelvorBase:CarrotBait", "Carrot Bait"),
    ] {
        catalog.items.insert(id.to_string(), make_item(id, name, 5));
    }
    let mut snare = make_item("MelvorBase:WoodenSnare", "Wooden Snare", 5);
    snare.capabilities.hunting_trap = Some(HuntingTrapCapability {
        trap_type: "MelvorBase:Snare".to_string(),
        trap_bonuses: vec![comp_mod(
            "MelvorBase:HuntingAction",
            "FlatTrappingSuccessChance",
            0.05,
            "MelvorBase:Hunting",
            "Action",
        )],
        fail_bonuses: vec![comp_mod(
            "MelvorBase:HuntingAction",
            "FlatTrappingSuccessChance",
            0.10,
            "MelvorBase:Hunting",
            "Action",
        )],
    });
    catalog.items.insert(snare.id.clone(), snare);

    catalog.hunting_locations.insert(
        "MelvorBase:Meadow".to_string(),
        HuntingLocation {
            id: "MelvorBase:Meadow".to_string(),
            display_name: "Meadow".to_string(),
            icon: String::new(),
            base_survey_interval: 2000.0,
            base_surveying_experience: 0.0,
            base_insights_chance: 0.0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.hunting_animal_species.insert(
        "MelvorBase:GoldenRabbit".to_string(),
        HuntingAnimalSpecies {
            id: "MelvorBase:GoldenRabbit".to_string(),
            display_name: "Golden Rabbit".to_string(),
            icon: String::new(),
            extra_products: vec![ChanceItemQty {
                item_id: "MelvorBase:GoldenFur".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
        },
    );
    catalog.hunting_animals.insert(
        "MelvorBase:Rabbit".to_string(),
        HuntingAnimal {
            id: "MelvorBase:Rabbit".to_string(),
            display_name: "Rabbit".to_string(),
            icon: String::new(),
            location: "MelvorBase:Meadow".to_string(),
            tool: None,
            preferred_bait: Some("MelvorBase:CarrotBait".to_string()),
            bait_modifier_template: vec![comp_mod(
                "MelvorBase:HuntingAction",
                "FlatTrappingSuccessChance",
                0.05,
                "MelvorBase:Hunting",
                "Action",
            )],
            trap_type: Some("MelvorBase:Snare".to_string()),
            base_experience: 60.0,
            log_to_journal: true,
            base_journal_tracking_experience: 4.0,
            base_journal_trapping_experience: 16.0,
            base_min_tracking_steps: 4,
            base_max_tracking_steps: 6,
            base_min_track_interval: 2500.0,
            base_max_track_interval: 3500.0,
            base_min_trap_interval: 2500.0,
            base_max_trap_interval: 3500.0,
            base_track_success_chance: 0.65,
            base_trap_success_chance: 0.55,
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:RabbitMeat".to_string(),
                quantity: 2,
                chance: 1.0,
                is_collectable: false,
            }],
            surveying_products: vec![ChanceItemQty {
                item_id: "MelvorBase:RabbitTracks".to_string(),
                quantity: 1,
                chance: 0.25,
                is_collectable: false,
            }],
            rare_species: vec![WeightedSpeciesRef {
                species_id: "MelvorBase:GoldenRabbit".to_string(),
                weight: 1.0,
            }],
            base_rare_species_chance: 0.05,
            enable_trapless: false,
            trapless_bonuses: Vec::new(),
            trapless_requirements: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Journal bonuses at Lv 2, Lv 5, and Lv 10 dramatically speed up tracking & trapping.
    catalog.hunting_journal_bonuses.insert(
        "MelvorBase:Level2".to_string(),
        HuntingJournalBonus {
            id: "MelvorBase:Level2".to_string(),
            unlock_level: 2,
            journal_modifier_template: vec![
                comp_mod(
                    "MelvorBase:HuntingAction",
                    "PercentTrackingInterval",
                    -0.15,
                    "MelvorBase:Hunting",
                    "Action",
                ),
                comp_mod(
                    "MelvorBase:HuntingAction",
                    "FlatTrappingSuccessChance",
                    0.10,
                    "MelvorBase:Hunting",
                    "Action",
                ),
            ],
        },
    );
    catalog.hunting_journal_bonuses.insert(
        "MelvorBase:Level5".to_string(),
        HuntingJournalBonus {
            id: "MelvorBase:Level5".to_string(),
            unlock_level: 5,
            journal_modifier_template: vec![
                comp_mod(
                    "MelvorBase:HuntingAction",
                    "FlatTrackingSteps",
                    -1.0,
                    "MelvorBase:Hunting",
                    "Action",
                ),
                comp_mod(
                    "MelvorBase:HuntingAction",
                    "PercentTrappingInterval",
                    -0.20,
                    "MelvorBase:Hunting",
                    "Action",
                ),
            ],
        },
    );
    catalog.hunting_journal_bonuses.insert(
        "MelvorBase:Level10".to_string(),
        HuntingJournalBonus {
            id: "MelvorBase:Level10".to_string(),
            unlock_level: 10,
            journal_modifier_template: vec![
                comp_mod(
                    "MelvorBase:HuntingAction",
                    "PercentTrackingInterval",
                    -0.20,
                    "MelvorBase:Hunting",
                    "Action",
                ),
                comp_mod(
                    "MelvorBase:HuntingAction",
                    "FlatTrappingSuccessChance",
                    0.15,
                    "MelvorBase:Hunting",
                    "Action",
                ),
            ],
        },
    );

    let mut profile = PlayerProfile::default();
    profile.hunting_journal.insert(
        "MelvorBase:Rabbit".to_string(),
        HuntingAnimalProgress {
            discovered: true,
            journal_level: 1,
            journal_xp: 0.0,
        },
    );

    let loadout = SkillLoadout {
        trap: Some(ConsumableSlotConfig::new(
            "MelvorBase:WoodenSnare",
            DepletionMode::Infinite,
        )),
        bait: Some(ConsumableSlotConfig::new(
            "MelvorBase:CarrotBait",
            DepletionMode::Infinite,
        )),
        ..SkillLoadout::default()
    };

    let target = SkillActionTarget::Hunting {
        animal_id: "MelvorBase:Rabbit".to_string(),
    };

    let mut dynamic_cfg = default_cfg(StopCondition::DurationHours(10.0));
    dynamic_cfg.progression_mode = ProgressionMode::Dynamic;
    let mut frozen_cfg = default_cfg(StopCondition::DurationHours(10.0));
    frozen_cfg.progression_mode = ProgressionMode::FrozenSnapshot;

    let mut rng_dyn = Xoshiro256PlusPlus::seed_from_u64(505);
    let dyn_out = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &target,
        &dynamic_cfg,
        &mut rng_dyn,
    );

    let mut rng_frz = Xoshiro256PlusPlus::seed_from_u64(505);
    let frz_out = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &target,
        &frozen_cfg,
        &mut rng_frz,
    );

    let dyn_catches_per_hr = dyn_out.actions_completed as f64 / dyn_out.elapsed_hours;
    let frz_catches_per_hr = frz_out.actions_completed as f64 / frz_out.elapsed_hours;

    assert!(
        dyn_out.final_hunting_journal_levels["MelvorBase:Rabbit"] >= 10,
        "Expected 10h Hunting run to reach Journal Lv 10+, got {}",
        dyn_out.final_hunting_journal_levels["MelvorBase:Rabbit"]
    );
    assert!(
        dyn_out.milestones.iter().any(|m| {
            m.kind == MilestoneKind::HuntingJournalBonusUnlocked
                && m.target_id == "MelvorBase:Level2"
        }),
        "Expected HuntingJournalBonus Level2 milestone to be emitted"
    );
    assert!(
        dyn_out
            .milestones
            .iter()
            .any(|m| { m.kind == MilestoneKind::HuntingJournalLevel && m.new_value == 2 }),
        "Expected HuntingJournalLevel milestone for Lv 2"
    );
    assert!(
        dyn_catches_per_hr > frz_catches_per_hr * 1.15,
        "Dynamic journal leveling ({dyn_catches_per_hr:.2}/hr) must be strictly faster than FrozenSnapshot ({frz_catches_per_hr:.2}/hr)"
    );
    assert!(
        frz_out.milestones.is_empty(),
        "FrozenSnapshot must not emit dynamic leveling milestones"
    );
    assert_eq!(frz_out.final_hunting_journal_levels["MelvorBase:Rabbit"], 1);
    assert!(
        dyn_out
            .byproducts_produced
            .get("MelvorBase:GoldenFur")
            .copied()
            .unwrap_or(0)
            > 0,
        "Expected rare species GoldenRabbit extra product drops across 10h"
    );
    assert!(
        dyn_out
            .consumables_consumed
            .get("MelvorBase:WoodenSnare")
            .copied()
            .unwrap_or(0)
            > 0
    );
    assert!(
        dyn_out
            .consumables_consumed
            .get("MelvorBase:CarrotBait")
            .copied()
            .unwrap_or(0)
            > 0
    );
}

#[test]
fn test_agility_technique_dynamic_leveling_activates_difficulty_met_bonuses() {
    let mut catalog = GameCatalog::default();
    catalog.items.insert(
        "MelvorBase:CookedSteak".to_string(),
        food_item("MelvorBase:CookedSteak", "Cooked Steak", 50),
    );
    catalog.items.insert(
        "MelvorBase:AgilityToken".to_string(),
        make_item("MelvorBase:AgilityToken", "Agility Token", 10),
    );
    catalog.items.insert(
        "MelvorBase:SpeedMedal".to_string(),
        make_item("MelvorBase:SpeedMedal", "Speed Medal", 25),
    );

    catalog.agility_techniques.insert(
        "MelvorBase:Climbing".to_string(),
        AgilityTechnique {
            id: "MelvorBase:Climbing".to_string(),
            display_name: "Climbing".to_string(),
            icon: String::new(),
            level_cap: 50,
            unlock_requirements: Vec::new(),
            difficulty_met_bonuses: vec![
                comp_mod(
                    "MelvorBase:Agility",
                    "RepeatFailedObstacleChance",
                    0.50,
                    "MelvorBase:Agility",
                    "Action",
                ),
                comp_mod(
                    "MelvorBase:Agility",
                    "PercentDamageTaken",
                    -0.50,
                    "MelvorBase:Agility",
                    "Action",
                ),
                comp_mod(
                    "MelvorBase:Agility",
                    "AvoidDamageChance",
                    0.40,
                    "MelvorBase:Agility",
                    "Action",
                ),
            ],
            training_location: None,
        },
    );
    catalog.agility_obstacles.insert(
        "MelvorBase:CliffWall".to_string(),
        AgilityObstacle {
            id: "MelvorBase:CliffWall".to_string(),
            display_name: "Cliff Wall".to_string(),
            icon: String::new(),
            base_interval: 2000.0,
            technique: Some("MelvorBase:Climbing".to_string()),
            difficulty: 5.0,
            damage: 20.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: Vec::new(),
        },
    );
    catalog.agility_obstacles.insert(
        "MelvorBase:RockLedge".to_string(),
        AgilityObstacle {
            id: "MelvorBase:RockLedge".to_string(),
            display_name: "Rock Ledge".to_string(),
            icon: String::new(),
            base_interval: 2000.0,
            technique: Some("MelvorBase:Climbing".to_string()),
            difficulty: 8.0,
            damage: 24.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: Vec::new(),
        },
    );
    catalog.agility_course_paths.insert(
        "MelvorBase:CliffPath".to_string(),
        AgilityCoursePath {
            id: "MelvorBase:CliffPath".to_string(),
            display_name: "Cliff Path".to_string(),
            obstacles: vec![
                "MelvorBase:CliffWall".to_string(),
                "MelvorBase:RockLedge".to_string(),
            ],
            base_experience: 45.0,
            base_technique_experience: 80.0,
            random_obstacle_products: Vec::new(),
        },
    );
    catalog.agility_courses.insert(
        "MelvorBase:CliffCourse".to_string(),
        AgilityCourse {
            id: "MelvorBase:CliffCourse".to_string(),
            display_name: "Cliff Course".to_string(),
            icon: String::new(),
            location: "MelvorBase:Mountains".to_string(),
            paths: vec!["MelvorBase:CliffPath".to_string()],
            entry_cost: None,
            completion_rewards: Some(CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:AgilityToken".to_string(),
                    quantity: 1,
                }],
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".to_string(),
                    quantity: 25,
                }],
            }),
            timed_completion_rewards: vec![TimedCompletionReward {
                time_in_ms: 5000.0,
                chance: 0.50,
                items: vec![ItemQty {
                    item_id: "MelvorBase:SpeedMedal".to_string(),
                    quantity: 1,
                }],
            }],
            gives_technique_xp: true,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hitpoints", 20); // 200 MaxHP
    profile.agility_techniques.insert(
        "MelvorBase:Climbing".to_string(),
        AgilityTechniqueProgress { level: 1, xp: 0.0 },
    );

    let loadout = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:CookedSteak",
            DepletionMode::Infinite,
        )),
        ..SkillLoadout::default()
    };

    let target = SkillActionTarget::Agility {
        course_id: "MelvorBase:CliffCourse".to_string(),
        path_id: "MelvorBase:CliffPath".to_string(),
    };

    let mut dyn_cfg = default_cfg(StopCondition::DurationHours(2.0));
    dyn_cfg.progression_mode = ProgressionMode::Dynamic;
    let mut frz_cfg = default_cfg(StopCondition::DurationHours(2.0));
    frz_cfg.progression_mode = ProgressionMode::FrozenSnapshot;

    let mut rng_dyn = Xoshiro256PlusPlus::seed_from_u64(606);
    let dyn_out = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &target,
        &dyn_cfg,
        &mut rng_dyn,
    );

    let mut rng_frz = Xoshiro256PlusPlus::seed_from_u64(606);
    let frz_out = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &target,
        &frz_cfg,
        &mut rng_frz,
    );

    assert!(
        dyn_out.agility_technique_xp_gained["MelvorBase:Climbing"] > 1000.0,
        "Expected significant Climbing technique XP accrued"
    );
    assert!(
        dyn_out.final_agility_technique_levels["MelvorBase:Climbing"] >= 8,
        "Expected Climbing technique to surpass both obstacle difficulties (5 and 8), got {}",
        dyn_out.final_agility_technique_levels["MelvorBase:Climbing"]
    );
    assert!(
        dyn_out
            .milestones
            .iter()
            .any(|m| m.kind == MilestoneKind::AgilityTechniqueLevel
                && m.target_id == "MelvorBase:Climbing"),
        "Expected AgilityTechniqueLevel milestone"
    );
    assert!(
        dyn_out
            .milestones
            .iter()
            .any(|m| m.kind == MilestoneKind::AgilityDifficultyMet),
        "Expected AgilityDifficultyMet milestone when Climbing level crosses obstacle Difficulty"
    );
    assert!(
        dyn_out.actions_completed > frz_out.actions_completed,
        "Dynamic technique leveling must complete more courses ({}) than FrozenSnapshot ({})",
        dyn_out.actions_completed,
        frz_out.actions_completed
    );
    assert!(
        dyn_out.total_damage_taken < frz_out.total_damage_taken,
        "Dynamic technique leveling + DifficultyMetBonuses must take less damage ({}) than FrozenSnapshot ({})",
        dyn_out.total_damage_taken,
        frz_out.total_damage_taken
    );
    // Final stats provenance should include AgilityDifficultyMet!
    let repeat_bd = dyn_out
        .final_stats
        .component("MelvorBase:Agility", "RepeatFailedObstacleChance");
    assert!(
        repeat_bd
            .contributions
            .iter()
            .any(|c| c.source_kind == ModifierSourceKind::AgilityDifficultyMet),
        "Expected AgilityDifficultyMet provenance in final_stats"
    );
    assert!(
        dyn_out
            .byproducts_produced
            .get("MelvorBase:SpeedMedal")
            .copied()
            .unwrap_or(0)
            > 0,
        "Expected TimedCompletionRewards when completing path under 5000ms"
    );
}

#[test]
fn test_thieving_and_agility_trap_damage_uses_autoeat() {
    let mut catalog = GameCatalog::default();
    catalog.items.insert(
        "MelvorBase:SmallFood".to_string(),
        food_item("MelvorBase:SmallFood", "Small Food", 25),
    );
    catalog.items.insert(
        "MelvorBase:CoinPouch".to_string(),
        make_item("MelvorBase:CoinPouch", "Coin Pouch", 10),
    );

    // High-damage Thieving target (low success at Lv 1, hits 1..=20 -> non-oneshot on 100 HP)
    catalog.thieving_locations.insert(
        "MelvorBase:DangerTown".to_string(),
        ThievingLocation {
            id: "MelvorBase:DangerTown".to_string(),
            display_name: "Danger Town".to_string(),
            icon: String::new(),
            available_distractions: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.thieving_recipes.insert(
        "MelvorBase:Guard".to_string(),
        ThievingRecipe {
            id: "MelvorBase:Guard".to_string(),
            display_name: "Guard".to_string(),
            icon: String::new(),
            category: "MelvorBase:DangerTown".to_string(),
            recipe_type: None,
            base_experience: 25.0,
            base_interval: 1000.0,
            stages: 2,
            damage: 20,
            perception: 400.0,
            base_currency_loot_chance: 0.5,
            currency_reward: Some(CurrencyRange {
                currency_id: "MelvorBase:GoldPieces".to_string(),
                min_quantity: 5,
                max_quantity: 10,
            }),
            base_common_loot_chance: 0.5,
            common_drop_table: vec![WeightedItemDrop {
                item_id: "MelvorBase:CoinPouch".to_string(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            base_rare_loot_chance: 0.0,
            rare_drop_table: Vec::new(),
            completion_drop_table: Vec::new(),
            heist_bonuses: Vec::new(),
            requirements: Vec::new(),
            access_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hitpoints", 10); // 100 MaxHP, AutoEat threshold = 25 HP
    profile.set_skill_level("MelvorBase:Thieving", 1);

    let thieving_target = SkillActionTarget::Thieving {
        recipe_id: "MelvorBase:Guard".to_string(),
    };

    // Part A1: Thieving with limited food (12 food) -> triggers Auto-Eat, consumes all 12 food, then dies!
    let limited_food_loadout = SkillLoadout {
        food: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:SmallFood".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(12),
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(701);
    let thiev_limited = simulate_skill_trial(
        &catalog,
        &profile,
        &limited_food_loadout,
        &thieving_target,
        &default_cfg(StopCondition::DurationHours(2.0)),
        &mut rng,
    );
    assert!(thiev_limited.auto_eat_triggers > 0);
    assert_eq!(thiev_limited.food_eaten, 12);
    assert_eq!(thiev_limited.food_consumed, 12);
    assert_eq!(
        thiev_limited
            .consumables_consumed
            .get("MelvorBase:SmallFood")
            .copied(),
        Some(12)
    );
    assert_eq!(thiev_limited.deaths, 1);
    assert_eq!(thiev_limited.stop_reason, StopReason::PlayerDied);

    // Part A2: Thieving with zero food -> 0 Auto-Eat triggers, dies on lethal damage!
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(702);
    let thiev_no_food = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &thieving_target,
        &default_cfg(StopCondition::DurationHours(2.0)),
        &mut rng,
    );
    assert_eq!(thiev_no_food.auto_eat_triggers, 0);
    assert_eq!(thiev_no_food.food_eaten, 0);
    assert_eq!(thiev_no_food.deaths, 1);
    assert_eq!(thiev_no_food.stop_reason, StopReason::PlayerDied);

    // Part B: Agility trap course (80% trap success -> 20% fail, hits 1..=20)
    catalog.agility_obstacles.insert(
        "MelvorBase:SpikeTrap".to_string(),
        AgilityObstacle {
            id: "MelvorBase:SpikeTrap".to_string(),
            display_name: "Spike Trap".to_string(),
            icon: String::new(),
            base_interval: 1000.0,
            technique: None,
            difficulty: 1.0,
            damage: 20.0,
            is_trap: true,
            shortcut_costs: None,
            shortcut_requirements: Vec::new(),
        },
    );
    catalog.agility_course_paths.insert(
        "MelvorBase:TrapPath".to_string(),
        AgilityCoursePath {
            id: "MelvorBase:TrapPath".to_string(),
            display_name: "Trap Path".to_string(),
            obstacles: vec!["MelvorBase:SpikeTrap".to_string()],
            base_experience: 20.0,
            base_technique_experience: 0.0,
            random_obstacle_products: Vec::new(),
        },
    );
    catalog.agility_courses.insert(
        "MelvorBase:TrapCourse".to_string(),
        AgilityCourse {
            id: "MelvorBase:TrapCourse".to_string(),
            display_name: "Trap Course".to_string(),
            icon: String::new(),
            location: "MelvorBase:Ruins".to_string(),
            paths: vec!["MelvorBase:TrapPath".to_string()],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: Vec::new(),
            gives_technique_xp: false,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let trap_target = SkillActionTarget::Agility {
        course_id: "MelvorBase:TrapCourse".to_string(),
        path_id: "MelvorBase:TrapPath".to_string(),
    };

    // Part B1: Limited food (10 food) -> triggers Auto-Eat, consumes all 10 food, then dies!
    let agi_limited_loadout = SkillLoadout {
        food: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:SmallFood".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(10),
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(703);
    let agi_limited = simulate_skill_trial(
        &catalog,
        &profile,
        &agi_limited_loadout,
        &trap_target,
        &default_cfg(StopCondition::DurationHours(4.0)),
        &mut rng,
    );
    assert!(agi_limited.auto_eat_triggers > 0);
    assert_eq!(agi_limited.food_eaten, 10);
    assert_eq!(agi_limited.food_consumed, 10);
    assert_eq!(
        agi_limited
            .consumables_consumed
            .get("MelvorBase:SmallFood")
            .copied(),
        Some(10)
    );
    assert_eq!(agi_limited.deaths, 1);
    assert_eq!(agi_limited.stop_reason, StopReason::PlayerDied);

    // Part B2: Zero food -> dies with 0 Auto-Eat triggers
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(704);
    let agi_no_food = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &trap_target,
        &default_cfg(StopCondition::DurationHours(4.0)),
        &mut rng,
    );
    assert_eq!(agi_no_food.auto_eat_triggers, 0);
    assert_eq!(agi_no_food.deaths, 1);
    assert_eq!(agi_no_food.stop_reason, StopReason::PlayerDied);

    // Part B3: Lethal one-shot trap (damage 250 on 100 MaxHP) bypasses Auto-Eat even with infinite food!
    catalog.agility_obstacles.insert(
        "MelvorBase:GuillotineTrap".to_string(),
        AgilityObstacle {
            id: "MelvorBase:GuillotineTrap".to_string(),
            display_name: "Guillotine Trap".to_string(),
            icon: String::new(),
            base_interval: 1000.0,
            technique: None,
            difficulty: 1.0,
            damage: 250.0,
            is_trap: true,
            shortcut_costs: None,
            shortcut_requirements: Vec::new(),
        },
    );
    catalog.agility_course_paths.insert(
        "MelvorBase:LethalPath".to_string(),
        AgilityCoursePath {
            id: "MelvorBase:LethalPath".to_string(),
            display_name: "Lethal Path".to_string(),
            obstacles: vec!["MelvorBase:GuillotineTrap".to_string()],
            base_experience: 20.0,
            base_technique_experience: 0.0,
            random_obstacle_products: Vec::new(),
        },
    );
    catalog.agility_courses.insert(
        "MelvorBase:LethalCourse".to_string(),
        AgilityCourse {
            id: "MelvorBase:LethalCourse".to_string(),
            display_name: "Lethal Course".to_string(),
            icon: String::new(),
            location: "MelvorBase:Ruins".to_string(),
            paths: vec!["MelvorBase:LethalPath".to_string()],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: Vec::new(),
            gives_technique_xp: false,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let inf_food_loadout = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:SmallFood",
            DepletionMode::Infinite,
        )),
        ..SkillLoadout::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(705);
    let oneshot = simulate_skill_trial(
        &catalog,
        &profile,
        &inf_food_loadout,
        &SkillActionTarget::Agility {
            course_id: "MelvorBase:LethalCourse".to_string(),
            path_id: "MelvorBase:LethalPath".to_string(),
        },
        &default_cfg(StopCondition::DurationHours(4.0)),
        &mut rng,
    );
    assert_eq!(oneshot.deaths, 1);
    assert_eq!(oneshot.stop_reason, StopReason::PlayerDied);
}

#[test]
fn test_astrology_knowledge_and_events() {
    let mut catalog = GameCatalog::default();
    catalog.items.insert(
        "MelvorBase:Stardust".to_string(),
        make_item("MelvorBase:Stardust", "Stardust", 5),
    );
    catalog.items.insert(
        "MelvorBase:GoldenStardust".to_string(),
        make_item("MelvorBase:GoldenStardust", "Golden Stardust", 25),
    );

    catalog.astrology_observation_events.insert(
        "MelvorBase:MeteorShower".to_string(),
        AstrologyObservationEvent {
            id: "MelvorBase:MeteorShower".to_string(),
            display_name: "Meteor Shower".to_string(),
            icon: String::new(),
            event_type: "MelvorBase:Observation".to_string(),
            chance: 0.30,
            requirements: Vec::new(),
        },
    );
    catalog.astrology_item_events.insert(
        "MelvorBase:StardustDrop".to_string(),
        AstrologyItemEvent {
            id: "MelvorBase:StardustDrop".to_string(),
            display_name: "Stardust Drop".to_string(),
            icon: String::new(),
            event_type: "MelvorBase:Item".to_string(),
            chance: 0.30,
            item_id: "MelvorBase:Stardust".to_string(),
            base_quantity: 2,
            level_scaling_quantity: 0.5,
            requirements: Vec::new(),
        },
    );
    catalog.astrology_item_events.insert(
        "MelvorBase:GoldenDrop".to_string(),
        AstrologyItemEvent {
            id: "MelvorBase:GoldenDrop".to_string(),
            display_name: "Golden Drop".to_string(),
            icon: String::new(),
            event_type: "MelvorBase:Item".to_string(),
            chance: 1.0,
            item_id: "MelvorBase:GoldenStardust".to_string(),
            base_quantity: 1,
            level_scaling_quantity: 0.0,
            requirements: Vec::new(),
        },
    );
    catalog.astrology_table_events.insert(
        "MelvorBase:CosmicTable".to_string(),
        AstrologyTableEvent {
            id: "MelvorBase:CosmicTable".to_string(),
            display_name: "Cosmic Table".to_string(),
            icon: String::new(),
            event_type: "MelvorBase:Table".to_string(),
            chance: 0.35,
            requirements: Vec::new(),
            events: vec![
                WeightedEventRef {
                    event_id: "MelvorBase:GoldenDrop".to_string(),
                    weight: 2.0,
                },
                WeightedEventRef {
                    event_id: "MelvorBase:MeteorShower".to_string(),
                    weight: 1.0,
                },
            ],
        },
    );
    catalog.astrology_bonuses_events.insert(
        "MelvorBase:StarAlignment".to_string(),
        AstrologyBonusesEvent {
            id: "MelvorBase:StarAlignment".to_string(),
            display_name: "Star Alignment".to_string(),
            icon: String::new(),
            event_type: "MelvorBase:Bonus".to_string(),
            chance: 0.25,
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:AstrologyAction",
                    "PercentKnowledge",
                    0.50,
                    "MelvorBase:Astrology",
                    "Action",
                )],
                combat_effect: Vec::new(),
            }),
            charges: 5,
            requirements: Vec::new(),
        },
    );
    catalog
        .astrology_global_events
        .push("MelvorBase:MeteorShower".to_string());
    catalog
        .astrology_global_events
        .push("MelvorBase:CosmicTable".to_string());

    catalog.astrology_constellations.insert(
        "MelvorBase:Terra".to_string(),
        AstrologyConstellation {
            id: "MelvorBase:Terra".to_string(),
            display_name: "Terra".to_string(),
            icon: String::new(),
            base_experience: 30.0,
            base_interval: 1000.0,
            base_knowledge: 15.0,
            minor_node_unlock_knowledge: vec![50, 150, 300, 500],
            minor_nodes: vec![
                "MelvorBase:TerraMinor1".to_string(),
                "MelvorBase:TerraMinor2".to_string(),
                "MelvorBase:TerraMinor3".to_string(),
                "MelvorBase:TerraMinor4".to_string(),
            ],
            minor_nodes_per_major_node: 2,
            major_nodes: vec![
                "MelvorBase:TerraMajor1".to_string(),
                "MelvorBase:TerraMajor2".to_string(),
            ],
            star_nodes: Vec::new(),
            events: vec![
                "MelvorBase:StardustDrop".to_string(),
                "MelvorBase:StarAlignment".to_string(),
            ],
            entities: Vec::new(),
            per_minor_node_bonuses: None,
            requirements: Vec::new(),
            secondary_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Astrology", 10);
    profile.astrology_constellations.insert(
        "MelvorBase:Terra".to_string(),
        AstrologyConstellationState {
            knowledge: 0.0,
            unlocked_minor_nodes: BTreeSet::new(),
            unlocked_major_nodes: BTreeSet::new(),
        },
    );

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(808);
    let out = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Astrology {
            constellation_id: "MelvorBase:Terra".to_string(),
        },
        &default_cfg(StopCondition::Actions(100)),
        &mut rng,
    );

    assert_eq!(out.actions_completed, 100);
    // Base knowledge = 100 * 15 = 1500; StarAlignment (+50% knowledge for 5 charges) must push strictly > 1500!
    assert!(
        out.astrology_knowledge_gained["MelvorBase:Terra"] > 1500.0,
        "Expected StarAlignment bonus event to boost knowledge above 1500, got {}",
        out.astrology_knowledge_gained["MelvorBase:Terra"]
    );
    assert_eq!(
        out.final_astrology_available_minor_nodes["MelvorBase:Terra"],
        4
    );

    // 4 minor node milestones + 2 major node threshold milestones emitted
    let minor_milestones: Vec<u32> = out
        .milestones
        .iter()
        .filter(|m| m.kind == MilestoneKind::AstrologyMinorNodeThreshold)
        .map(|m| m.new_value)
        .collect();
    assert_eq!(minor_milestones, vec![1, 2, 3, 4]);
    let major_milestones: Vec<u32> = out
        .milestones
        .iter()
        .filter(|m| m.kind == MilestoneKind::AstrologyMajorNodeThreshold)
        .map(|m| m.new_value)
        .collect();
    assert_eq!(major_milestones, vec![1, 2]);

    // Observation, Table, Item, and Bonus events all triggered
    for ev_id in [
        "MelvorBase:MeteorShower",
        "MelvorBase:CosmicTable",
        "MelvorBase:StardustDrop",
        "MelvorBase:GoldenDrop",
        "MelvorBase:StarAlignment",
    ] {
        assert!(
            out.astrology_events_triggered
                .get(ev_id)
                .copied()
                .unwrap_or(0)
                > 0,
            "Expected Astrology event `{ev_id}` to trigger"
        );
    }
    assert!(
        out.byproducts_produced
            .get("MelvorBase:Stardust")
            .copied()
            .unwrap_or(0)
            > 0
    );
    assert!(
        out.byproducts_produced
            .get("MelvorBase:GoldenStardust")
            .copied()
            .unwrap_or(0)
            > 0
    );
}

#[test]
fn test_stop_conditions_potion_depletion_and_mastery_guild_hints() {
    let mut catalog = GameCatalog::default();
    catalog.items.insert(
        "MelvorBase:OakLog".to_string(),
        make_item("MelvorBase:OakLog", "Oak Log", 5),
    );
    catalog.toolbelt_slots.insert(
        "MelvorBase:WoodcuttingPotionSlot".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:WoodcuttingPotionSlot".to_string(),
            display_name: "Woodcutting Potion".to_string(),
            skill_id: Some("MelvorBase:Woodcutting".to_string()),
            fits_type: "MelvorBase:Potion".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    let wc_potion = toolbelt_item(
        "MelvorBase:WoodcuttingPotionI",
        "Woodcutting Potion I",
        "MelvorBase:WoodcuttingPotionSlot",
        vec![comp_mod(
            "MelvorBase:WoodcuttingAction",
            "PercentInterval",
            -0.50,
            "MelvorBase:Woodcutting",
            "Action",
        )],
        true,
        vec![TypedData {
            kind: "MelvorBase:CutTree".to_string(),
            data: json!({}),
        }],
    );
    catalog.items.insert(wc_potion.id.clone(), wc_potion);
    catalog.woodcutting_recipes.insert(
        "MelvorBase:OakTree".to_string(),
        WoodcuttingRecipe {
            id: "MelvorBase:OakTree".to_string(),
            display_name: "Oak Tree".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 40.0,
            base_interval: 2000.0,
            product: ItemQty {
                item_id: "MelvorBase:OakLog".to_string(),
                quantity: 1,
            },
            base_max_health: 2,
            random_products_per_hit: Vec::new(),
            random_products_per_cut: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.mastery_guild_tasks.insert(
        "MelvorBase:CutOak50".to_string(),
        MasteryGuildTask {
            id: "MelvorBase:CutOak50".to_string(),
            skill_id: Some("MelvorBase:Woodcutting".to_string()),
            category: "MelvorBase:Easy".to_string(),
            custom_description: Some("Obtain 50 Oak Logs".to_string()),
            goal: Some(json!({
                "Type": "MelvorBase:GainItem",
                "Data": { "Item": "MelvorBase:OakLog", "Quantity": 50 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    let profile = PlayerProfile::default();
    // 10 potions -> first 10 trees take 2*1000ms = 2s each (20s), remaining 50 trees take 2*2000ms = 4s each (200s) -> total 220s!
    let loadout = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:WoodcuttingPotionI".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(10),
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    let target = SkillActionTarget::Woodcutting {
        recipe_id: "MelvorBase:OakTree".to_string(),
    };

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(901);
    let out = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &target,
        &default_cfg(StopCondition::TargetItemQty {
            item_id: "MelvorBase:OakLog".to_string(),
            quantity: 60,
        }),
        &mut rng,
    );
    assert_eq!(out.stop_reason, StopReason::TargetItemReached);
    assert_eq!(out.items_produced["MelvorBase:OakLog"], 60);
    assert_eq!(
        out.consumables_consumed["MelvorBase:WoodcuttingPotionI"],
        10
    );
    assert!(
        (out.elapsed_hours - (220.0 / 3600.0)).abs() < 1e-4,
        "Expected 10 buffed cuts (20s) + 50 unbuffed cuts (200s) = 220s, got {}s",
        out.elapsed_hours * 3600.0
    );
    // Informational Mastery Guild hint emitted when OakLog crosses 50
    assert!(
        out.mastery_guild_hints
            .iter()
            .any(|h| h.task_id == "MelvorBase:CutOak50" && h.achieved_amount >= 50),
        "Expected informational MasteryGuildTaskHint for CutOak50"
    );

    // TargetLevel stop condition: start Lv 1 -> reach Lv 5 (388 XP -> 10 trees * 40 XP = 400 XP)
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(902);
    let lvl_out = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &target,
        &default_cfg(StopCondition::TargetLevel {
            skill_id: None,
            target_level: 5,
        }),
        &mut rng,
    );
    assert_eq!(lvl_out.stop_reason, StopReason::TargetLevelReached);
    assert_eq!(lvl_out.final_skill_levels["MelvorBase:Woodcutting"], 5);
    assert_eq!(lvl_out.actions_completed, 10);

    // Hunting trap depletion halts run cleanly; trapless mode runs with 0 traps and applies TraplessBonuses
    catalog.items.insert(
        "MelvorBase:FoxPelt".to_string(),
        make_item("MelvorBase:FoxPelt", "Fox Pelt", 8),
    );
    let mut box_trap = make_item("MelvorBase:BoxTrap", "Box Trap", 5);
    box_trap.capabilities.hunting_trap = Some(HuntingTrapCapability {
        trap_type: "MelvorBase:Box".to_string(),
        trap_bonuses: Vec::new(),
        fail_bonuses: Vec::new(),
    });
    catalog.items.insert(box_trap.id.clone(), box_trap);
    catalog.hunting_locations.insert(
        "MelvorBase:Woods".to_string(),
        HuntingLocation {
            id: "MelvorBase:Woods".to_string(),
            display_name: "Woods".to_string(),
            icon: String::new(),
            base_survey_interval: 1000.0,
            base_surveying_experience: 0.0,
            base_insights_chance: 0.0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.hunting_animals.insert(
        "MelvorBase:Fox".to_string(),
        HuntingAnimal {
            id: "MelvorBase:Fox".to_string(),
            display_name: "Fox".to_string(),
            icon: String::new(),
            location: "MelvorBase:Woods".to_string(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: Vec::new(),
            trap_type: Some("MelvorBase:Box".to_string()),
            base_experience: 30.0,
            log_to_journal: true,
            base_journal_tracking_experience: 5.0,
            base_journal_trapping_experience: 10.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.0,
            base_max_track_interval: 1000.0,
            base_min_trap_interval: 1000.0,
            base_max_trap_interval: 1000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:FoxPelt".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            surveying_products: Vec::new(),
            rare_species: Vec::new(),
            base_rare_species_chance: 0.0,
            enable_trapless: true,
            trapless_bonuses: vec![comp_mod(
                "MelvorBase:HuntingAction",
                "DoublingChance",
                1.0,
                "MelvorBase:Hunting",
                "Action",
            )],
            trapless_requirements: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let fox_target = SkillActionTarget::Hunting {
        animal_id: "MelvorBase:Fox".to_string(),
    };
    let finite_trap_loadout = SkillLoadout {
        trap: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:BoxTrap".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(5),
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(903);
    let trap_dep = simulate_skill_trial(
        &catalog,
        &profile,
        &finite_trap_loadout,
        &fox_target,
        &default_cfg(StopCondition::UntilRequiredDepleted),
        &mut rng,
    );
    assert_eq!(trap_dep.stop_reason, StopReason::RequiredConsumableDepleted);
    assert_eq!(trap_dep.actions_completed, 5);
    assert_eq!(trap_dep.consumables_consumed["MelvorBase:BoxTrap"], 5);

    let trapless_loadout = SkillLoadout {
        trapless_enabled: true,
        ..SkillLoadout::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(904);
    let trapless_out = simulate_skill_trial(
        &catalog,
        &profile,
        &trapless_loadout,
        &fox_target,
        &default_cfg(StopCondition::Actions(10)),
        &mut rng,
    );
    assert_eq!(trapless_out.actions_completed, 10);
    assert!(trapless_out.consumables_consumed.is_empty());
    assert!(
        trapless_out.doubling_procs >= 10,
        "TraplessBonuses 100% DoublingChance must activate"
    );

    // Agility Shortcut bypass + EntryCost + UntilRequiredDepleted
    catalog.items.insert(
        "MelvorBase:CourseTicket".to_string(),
        make_item("MelvorBase:CourseTicket", "Course Ticket", 10),
    );
    catalog.agility_obstacles.insert(
        "MelvorBase:ShortcutObs".to_string(),
        AgilityObstacle {
            id: "MelvorBase:ShortcutObs".to_string(),
            display_name: "Shortcut Obstacle".to_string(),
            icon: String::new(),
            base_interval: 5000.0,
            technique: None,
            difficulty: 99.0,
            damage: 500.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: Vec::new(),
        },
    );
    catalog.agility_obstacles.insert(
        "MelvorBase:EasyObs".to_string(),
        AgilityObstacle {
            id: "MelvorBase:EasyObs".to_string(),
            display_name: "Easy Obstacle".to_string(),
            icon: String::new(),
            base_interval: 1000.0,
            technique: Some("MelvorBase:Dash".to_string()),
            difficulty: 1.0,
            damage: 5.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: Vec::new(),
        },
    );
    catalog.agility_techniques.insert(
        "MelvorBase:Dash".to_string(),
        AgilityTechnique {
            id: "MelvorBase:Dash".to_string(),
            display_name: "Dash".to_string(),
            icon: String::new(),
            level_cap: 50,
            unlock_requirements: Vec::new(),
            difficulty_met_bonuses: Vec::new(),
            training_location: None,
        },
    );
    catalog.agility_course_paths.insert(
        "MelvorBase:TicketPath".to_string(),
        AgilityCoursePath {
            id: "MelvorBase:TicketPath".to_string(),
            display_name: "Ticket Path".to_string(),
            obstacles: vec![
                "MelvorBase:ShortcutObs".to_string(),
                "MelvorBase:EasyObs".to_string(),
            ],
            base_experience: 20.0,
            base_technique_experience: 10.0,
            random_obstacle_products: Vec::new(),
        },
    );
    catalog.agility_courses.insert(
        "MelvorBase:TicketCourse".to_string(),
        AgilityCourse {
            id: "MelvorBase:TicketCourse".to_string(),
            display_name: "Ticket Course".to_string(),
            icon: String::new(),
            location: "MelvorBase:Arena".to_string(),
            paths: vec!["MelvorBase:TicketPath".to_string()],
            entry_cost: Some(CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:CourseTicket".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            }),
            completion_rewards: None,
            timed_completion_rewards: Vec::new(),
            gives_technique_xp: true,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let mut shortcut_profile = PlayerProfile::default();
    shortcut_profile
        .agility_shortcuts
        .insert("MelvorBase:ShortcutObs".to_string());
    shortcut_profile
        .owned_pool
        .set_bank_quantity("MelvorBase:CourseTicket", 4);
    shortcut_profile.set_agility_technique_level("MelvorBase:Dash", 10);

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(905);
    let agi_sc = simulate_skill_trial(
        &catalog,
        &shortcut_profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Agility {
            course_id: "MelvorBase:TicketCourse".to_string(),
            path_id: "MelvorBase:TicketPath".to_string(),
        },
        &default_cfg(StopCondition::UntilRequiredDepleted),
        &mut rng,
    );
    assert_eq!(agi_sc.stop_reason, StopReason::IngredientsDepleted);
    assert_eq!(agi_sc.actions_completed, 4);
    assert_eq!(agi_sc.ingredients_consumed["MelvorBase:CourseTicket"], 4);
    // ShortcutObs (5000ms, 500 dmg) bypassed in 0 ticks -> only 4 * 1000ms = 4s and 0 damage!
    assert_eq!(agi_sc.total_damage_taken, 0);
    assert!((agi_sc.elapsed_hours - (4.0 / 3600.0)).abs() < 1e-5);
}

struct SharedRealBundle {
    _tempdir: TempDir,
    _bundle: ExtractedBundle,
    catalog: GameCatalog,
}

static REAL_BUNDLE: OnceLock<Option<SharedRealBundle>> = OnceLock::new();

fn real_catalog() -> Option<&'static GameCatalog> {
    REAL_BUNDLE
        .get_or_init(|| {
            let install = detect_melvor_install(None).ok()?;
            let tempdir = TempDir::new().ok()?;
            let bundle = extract_game_bundle(&install, tempdir.path()).ok()?;
            let catalog = load_catalog(&bundle).ok()?;
            Some(SharedRealBundle {
                _tempdir: tempdir,
                _bundle: bundle,
                catalog,
            })
        })
        .as_ref()
        .map(|s| &s.catalog)
}

#[test]
fn test_real_melvor_base_catalog_all_15_active_non_combat_skills() {
    let Some(catalog) = real_catalog() else {
        return;
    };

    let mut profile = PlayerProfile::default();
    for skill_id in catalog.skills.keys() {
        profile.set_skill_level(skill_id, 50);
    }
    profile.set_skill_level("MelvorBase:Hitpoints", 50);

    // Find highest-healing food item in the live catalog so non-oneshot tests survive cleanly
    let food_id = catalog
        .items
        .values()
        .filter_map(|i| {
            i.capabilities
                .food
                .as_ref()
                .filter(|f| f.base_healing > 0)
                .map(|f| (f.base_healing, i.id.clone()))
        })
        .max_by_key(|(heal, _)| *heal)
        .map(|(_, id)| id);

    let mut base_loadout = SkillLoadout::default();
    if let Some(fid) = &food_id {
        base_loadout.food = Some(ConsumableSlotConfig::new(fid, DepletionMode::Infinite));
    }

    let mut targets: Vec<(&str, SkillActionTarget, SkillLoadout)> = Vec::new();

    if let Some(id) = catalog.woodcutting_recipes.keys().next() {
        targets.push((
            "Woodcutting",
            SkillActionTarget::Woodcutting {
                recipe_id: id.clone(),
            },
            base_loadout.clone(),
        ));
    }
    if let Some(id) = catalog.mining_recipes.keys().next() {
        targets.push((
            "Mining",
            SkillActionTarget::Mining {
                recipe_id: id.clone(),
            },
            base_loadout.clone(),
        ));
    }
    if let Some(id) = catalog.fishing_recipes.keys().next() {
        targets.push((
            "Fishing",
            SkillActionTarget::Fishing {
                recipe_id: id.clone(),
                priority_product_id: None,
            },
            base_loadout.clone(),
        ));
    }
    for artisan_skill in [
        "MelvorBase:Smithing",
        "MelvorBase:Fletching",
        "MelvorBase:Crafting",
        "MelvorBase:Runecrafting",
        "MelvorBase:Beastcrafting",
    ] {
        if let Some(r) = catalog
            .artisan_recipes
            .values()
            .find(|r| r.skill_id == artisan_skill)
        {
            targets.push((
                artisan_skill,
                SkillActionTarget::Artisan {
                    skill_id: artisan_skill.to_string(),
                    recipe_id: r.id.clone(),
                    alternative_reward_mode_id: None,
                },
                base_loadout.clone(),
            ));
        }
    }
    if let Some(id) = catalog.cooking_recipes.keys().next() {
        targets.push((
            "Cooking",
            SkillActionTarget::Cooking {
                recipe_id: id.clone(),
            },
            base_loadout.clone(),
        ));
    }
    if let Some(id) = catalog.herblore_recipes.keys().next() {
        targets.push((
            "Herblore",
            SkillActionTarget::Herblore {
                recipe_id: id.clone(),
            },
            base_loadout.clone(),
        ));
    }
    if let Some(id) = catalog.firemaking_recipes.keys().next() {
        targets.push((
            "Firemaking",
            SkillActionTarget::Firemaking {
                recipe_id: id.clone(),
            },
            base_loadout.clone(),
        ));
    }
    if let Some(animal) = catalog.hunting_animals.values().next() {
        let mut hunt_loadout = base_loadout.clone();
        if let Some(trap_type) = &animal.trap_type
            && let Some(trap_item) = catalog.items.values().find(|i| {
                i.capabilities
                    .hunting_trap
                    .as_ref()
                    .is_some_and(|t| &t.trap_type == trap_type)
            })
        {
            hunt_loadout.trap = Some(ConsumableSlotConfig::new(
                &trap_item.id,
                DepletionMode::Infinite,
            ));
        } else if animal.enable_trapless {
            hunt_loadout.trapless_enabled = true;
        }
        targets.push((
            "Hunting",
            SkillActionTarget::Hunting {
                animal_id: animal.id.clone(),
            },
            hunt_loadout,
        ));
    }
    if let Some(course) = catalog
        .agility_courses
        .values()
        .find(|c| !c.paths.is_empty())
    {
        targets.push((
            "Agility",
            SkillActionTarget::Agility {
                course_id: course.id.clone(),
                path_id: course.paths[0].clone(),
            },
            base_loadout.clone(),
        ));
    }
    if let Some(r) = catalog.thieving_recipes.values().min_by(|a, b| {
        a.damage
            .cmp(&b.damage)
            .then_with(|| a.perception.total_cmp(&b.perception))
    }) {
        targets.push((
            "Thieving",
            SkillActionTarget::Thieving {
                recipe_id: r.id.clone(),
            },
            base_loadout.clone(),
        ));
    }
    if let Some(id) = catalog.astrology_constellations.keys().next() {
        targets.push((
            "Astrology",
            SkillActionTarget::Astrology {
                constellation_id: id.clone(),
            },
            base_loadout.clone(),
        ));
    }

    assert_eq!(
        targets.len(),
        15,
        "Expected all 15 active non-combat skills present in live MelvorBase catalog"
    );

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(12345);
    for (label, target, loadout) in targets {
        let out = simulate_skill_trial(
            catalog,
            &profile,
            &loadout,
            &target,
            &default_cfg(StopCondition::Actions(10)),
            &mut rng,
        );
        assert_eq!(
            out.actions_completed, 10,
            "Skill `{label}` failed to complete 10 actions (stop_reason={:?})",
            out.stop_reason
        );
        assert!(
            out.elapsed_hours > 0.0,
            "Skill `{label}` must take positive elapsed time"
        );
    }

    // Also verify real-catalog 10h Hunting Journal dynamic leveling beats FrozenSnapshot on MelvorBase!
    if let Some(animal) = catalog
        .hunting_animals
        .values()
        .find(|a| a.log_to_journal && a.base_journal_trapping_experience > 0.0)
    {
        let mut hunt_profile = profile.clone();
        hunt_profile.hunting_journal.insert(
            animal.id.clone(),
            HuntingAnimalProgress {
                discovered: true,
                journal_level: 1,
                journal_xp: 0.0,
            },
        );
        let mut hunt_loadout = base_loadout.clone();
        if let Some(trap_type) = &animal.trap_type
            && let Some(trap_item) = catalog.items.values().find(|i| {
                i.capabilities
                    .hunting_trap
                    .as_ref()
                    .is_some_and(|t| &t.trap_type == trap_type)
            })
        {
            hunt_loadout.trap = Some(ConsumableSlotConfig::new(
                &trap_item.id,
                DepletionMode::Infinite,
            ));
        } else if animal.enable_trapless {
            hunt_loadout.trapless_enabled = true;
        }
        let target = SkillActionTarget::Hunting {
            animal_id: animal.id.clone(),
        };
        let mut dyn_cfg = default_cfg(StopCondition::DurationHours(10.0));
        dyn_cfg.progression_mode = ProgressionMode::Dynamic;
        let mut frz_cfg = default_cfg(StopCondition::DurationHours(10.0));
        frz_cfg.progression_mode = ProgressionMode::FrozenSnapshot;

        let mut rng_d = Xoshiro256PlusPlus::seed_from_u64(7777);
        let dyn_out = simulate_skill_trial(
            catalog,
            &hunt_profile,
            &hunt_loadout,
            &target,
            &dyn_cfg,
            &mut rng_d,
        );
        let mut rng_f = Xoshiro256PlusPlus::seed_from_u64(7777);
        let frz_out = simulate_skill_trial(
            catalog,
            &hunt_profile,
            &hunt_loadout,
            &target,
            &frz_cfg,
            &mut rng_f,
        );
        assert!(
            dyn_out.final_hunting_journal_levels[&animal.id] >= 2,
            "Real MelvorBase 10h Hunting run must advance Journal level on {}",
            animal.id
        );
        assert!(
            dyn_out
                .milestones
                .iter()
                .any(|m| m.kind == MilestoneKind::HuntingJournalBonusUnlocked),
            "Real MelvorBase 10h Hunting run must unlock HuntingJournalBonus milestones"
        );
        assert!(
            dyn_out.actions_completed > frz_out.actions_completed,
            "Real MelvorBase Dynamic Hunting ({}) must catch more animals than FrozenSnapshot ({})",
            dyn_out.actions_completed,
            frz_out.actions_completed
        );
        // Verify HuntingJournal provenance appears in final_stats
        let has_journal_prov = dyn_out.final_stats.component_stats.values().any(|bd| {
            bd.contributions
                .iter()
                .any(|c| c.source_kind == ModifierSourceKind::HuntingJournal)
        });
        assert!(
            has_journal_prov,
            "Real MelvorBase HuntingJournalBonus must contribute to final_stats provenance"
        );
    }

    // Also verify real-catalog Agility Technique dynamic leveling activates DifficultyMetBonuses!
    if let Some((course, path)) = catalog.agility_courses.values().find_map(|c| {
        if !c.gives_technique_xp {
            return None;
        }
        c.paths.iter().find_map(|pid| {
            let p = catalog.agility_course_paths.get(pid)?;
            let has_low_tech_obs = p.obstacles.iter().any(|oid| {
                catalog.agility_obstacles.get(oid).is_some_and(|o| {
                    !o.is_trap
                        && o.technique.is_some()
                        && o.difficulty >= 2.0
                        && o.difficulty <= 15.0
                })
            });
            if has_low_tech_obs && p.base_technique_experience > 0.0 {
                Some((c, p))
            } else {
                None
            }
        })
    }) {
        let mut agi_profile = profile.clone();
        agi_profile.set_skill_level("MelvorBase:Hitpoints", 99);
        for tid in catalog.agility_techniques.keys() {
            agi_profile
                .agility_techniques
                .insert(tid.clone(), AgilityTechniqueProgress { level: 1, xp: 0.0 });
        }
        let target = SkillActionTarget::Agility {
            course_id: course.id.clone(),
            path_id: path.id.clone(),
        };
        let mut rng_a = Xoshiro256PlusPlus::seed_from_u64(8888);
        let agi_out = simulate_skill_trial(
            catalog,
            &agi_profile,
            &base_loadout,
            &target,
            &default_cfg(StopCondition::DurationHours(10.0)),
            &mut rng_a,
        );
        assert!(
            agi_out
                .milestones
                .iter()
                .any(|m| m.kind == MilestoneKind::AgilityTechniqueLevel),
            "Real MelvorBase 10h Agility run on {} must level up a technique",
            course.id
        );
        assert!(
            agi_out
                .milestones
                .iter()
                .any(|m| m.kind == MilestoneKind::AgilityDifficultyMet),
            "Real MelvorBase 10h Agility run on {} must cross obstacle Difficulty",
            course.id
        );
    }
}
