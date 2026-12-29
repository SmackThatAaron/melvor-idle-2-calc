use std::collections::BTreeSet;

use mi2_data::profile::{
    ActiveAstrologyBonusEvent, AgilityTechniqueProgress, AstrologyConstellationState,
    ConsumableSlotConfig, DepletionMode, HuntingAnimalProgress, PlayerProfile, SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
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
    WeightedEventRef, WeightedItemDrop, WeightedSpeciesRef, WoodcuttingRecipe,
};
use mi2_sim::skills::{
    MilestoneKind, ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, StopReason,
    simulate_skill_trial,
};
use mi2_sim::stats::ModifierSourceKind;
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

#[path = "support/skill_access.rs"]
mod skill_access;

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
        bonuses_component: None,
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

    let mut gated = catalog.clone();
    gated
        .woodcutting_recipes
        .get_mut(wc_target.target_id())
        .unwrap()
        .requirements = vec![level_gate("MelvorBase:Woodcutting", 2)];
    for preview in [false, true] {
        let out = simulate_skill_trial(
            &gated,
            &profile,
            &base_loadout,
            &wc_target,
            &SkillSimConfig {
                ignore_unlock_requirements: preview,
                ..default_cfg(StopCondition::Actions(1))
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(101),
        );
        assert_eq!(out.actions_completed, u64::from(preview));
        if !preview {
            assert_eq!(out.stop_reason, StopReason::InvalidTarget);
            assert!(out.items_produced.is_empty());
        }
    }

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
            priority_requirements: Vec::new(),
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
            goal_categories: Vec::new(),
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

    let mode_id = "MelvorBase:SacrificialAnvil";
    catalog
        .sacrificial_anvil_reward_modes
        .get_mut(mode_id)
        .unwrap()
        .unlock_requirements = vec![level_gate("MelvorBase:Smithing", 2)];
    let run_mode = |catalog: &GameCatalog, id: &str, preview: bool| {
        simulate_skill_trial(
            catalog,
            &profile,
            &smith_loadout,
            &SkillActionTarget::Artisan {
                skill_id: "MelvorBase:Smithing".into(),
                recipe_id: "MelvorBase:SmithCopperDagger".into(),
                alternative_reward_mode_id: Some(id.into()),
            },
            &SkillSimConfig {
                ignore_unlock_requirements: preview,
                ..default_cfg(StopCondition::Actions(1))
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(402),
        )
    };
    let locked = run_mode(&catalog, mode_id, false);
    assert_eq!(locked.stop_reason, StopReason::InvalidTarget);
    assert!(locked.ingredients_consumed.is_empty());
    let preview = run_mode(&catalog, mode_id, true);
    assert_eq!(preview.actions_completed, 1);
    assert!(preview.items_produced.is_empty());
    catalog
        .sacrificial_anvil_reward_modes
        .get_mut(mode_id)
        .unwrap()
        .disallowed_categories = vec!["MelvorBase:Weapons".into()];
    for preview in [false, true] {
        for id in [mode_id, "missing"] {
            assert_eq!(
                run_mode(&catalog, id, preview).stop_reason,
                StopReason::InvalidTarget
            );
        }
    }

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

fn hunting_fixture() -> (GameCatalog, PlayerProfile, SkillLoadout, SkillActionTarget) {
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

    (catalog, profile, loadout, target)
}

fn level_gate(skill_id: &str, level: u32) -> Requirement {
    Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: skill_id.into(),
            level,
        },
    }
}

#[test]
fn hunting_entry_checks_location_before_progress_and_preserves_preview_inputs() {
    let (mut catalog, mut profile, loadout, target) = hunting_fixture();
    catalog
        .hunting_locations
        .get_mut("MelvorBase:Meadow")
        .unwrap()
        .display_requirements = vec![level_gate("MelvorBase:Hunting", 2)];
    let run = |profile: &PlayerProfile, loadout: &SkillLoadout, preview, progression_mode| {
        simulate_skill_trial(
            &catalog,
            profile,
            loadout,
            &target,
            &SkillSimConfig {
                ignore_unlock_requirements: preview,
                progression_mode,
                ..default_cfg(StopCondition::Actions(1))
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(505),
        )
    };
    for mode in [ProgressionMode::Dynamic, ProgressionMode::FrozenSnapshot] {
        profile.set_skill_level("MelvorBase:Hunting", 1);
        let locked = run(&profile, &loadout, false, mode);
        assert_eq!(locked.stop_reason, StopReason::InvalidTarget);
        assert_eq!(locked.elapsed_hours, 0.0);
        assert_eq!(locked.actions_completed, 0);
        assert!(locked.consumables_consumed.is_empty());
        assert_eq!(run(&profile, &loadout, true, mode).actions_completed, 1);
        assert_eq!(
            run(&profile, &SkillLoadout::default(), true, mode).actions_completed,
            0
        );
        profile.set_skill_level("MelvorBase:Hunting", 2);
        assert_eq!(run(&profile, &loadout, false, mode).actions_completed, 1);
    }
}

#[test]
fn hunting_discovery_matches_the_saved_flag_in_both_progression_modes() {
    let (mut catalog, mut profile, loadout, target) = hunting_fixture();
    let animal = catalog
        .hunting_animals
        .get_mut("MelvorBase:Rabbit")
        .unwrap();
    animal.base_min_tracking_steps = 2;
    animal.base_max_tracking_steps = 2;
    animal.base_track_success_chance = 1.0;
    animal.base_trap_success_chance = 1.0;
    catalog.hunting_journal_bonuses.clear();

    // New journal entries start discovered. A saved false flag persists across
    // catches, taking four times as many tracking steps without tracking XP.
    for mode in [ProgressionMode::FrozenSnapshot, ProgressionMode::Dynamic] {
        let mut cfg = default_cfg(StopCondition::Actions(3));
        cfg.progression_mode = mode;
        for flag in [None, Some(true), Some(false)] {
            profile.hunting_journal.clear();
            if let Some(discovered) = flag {
                profile.hunting_journal.insert(
                    "MelvorBase:Rabbit".into(),
                    HuntingAnimalProgress {
                        discovered,
                        ..Default::default()
                    },
                );
            }
            let out = simulate_skill_trial(
                &catalog,
                &profile,
                &loadout,
                &target,
                &cfg,
                &mut Xoshiro256PlusPlus::seed_from_u64(402),
            );
            let discovered = flag.unwrap_or(true);
            assert_eq!(out.actions_completed, 3);
            assert_eq!(out.sub_actions_performed, if discovered { 12 } else { 30 });
            assert_eq!(
                out.hunting_journal_xp_gained["MelvorBase:Rabbit"],
                if discovered { 72.0 } else { 48.0 }
            );
        }
    }
}

#[test]
fn hunting_journal_keeps_partial_xp_and_unlocks_multiple_bonuses_on_one_catch() {
    let (mut catalog, mut profile, loadout, target) = hunting_fixture();
    let id = "MelvorBase:Rabbit";
    let animal = catalog.hunting_animals.get_mut(id).unwrap();
    animal.base_min_tracking_steps = 1;
    animal.base_max_tracking_steps = 1;
    animal.base_track_success_chance = 1.;
    animal.base_trap_success_chance = 1.;
    animal.base_journal_tracking_experience = 0.25;
    animal.base_journal_trapping_experience = 11_245.;
    profile.hunting_journal.insert(
        id.into(),
        HuntingAnimalProgress {
            journal_xp: 29.75,
            ..Default::default()
        },
    );
    for mode in [ProgressionMode::Dynamic, ProgressionMode::FrozenSnapshot] {
        let mut cfg = default_cfg(StopCondition::Actions(2));
        cfg.progression_mode = mode;
        let out = simulate_skill_trial(
            &catalog,
            &profile,
            &loadout,
            &target,
            &cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(27),
        );
        assert_eq!(out.hunting_journal_xp_gained[id], 22_490.5);
        let levels: Vec<_> = out
            .milestones
            .iter()
            .filter(|m| m.kind == MilestoneKind::HuntingJournalLevel)
            .map(|m| (m.at_action, m.old_value, m.new_value))
            .collect();
        let bonuses: Vec<_> = out
            .milestones
            .iter()
            .filter(|m| m.kind == MilestoneKind::HuntingJournalBonusUnlocked)
            .map(|m| (m.at_action, m.new_value))
            .collect();
        if mode == ProgressionMode::Dynamic {
            assert_eq!(levels, [(0, 1, 2), (1, 2, 25)]);
            assert_eq!(bonuses, [(0, 2), (1, 5), (1, 10)]);
            assert_eq!(out.final_hunting_journal_levels[id], 25);
        } else {
            assert!(levels.is_empty() && bonuses.is_empty());
            assert_eq!(out.final_hunting_journal_levels[id], 1);
        }
    }
}

#[test]
fn hunting_only_stops_early_for_unfinishable_bait_tasks() {
    let (mut catalog, profile, mut kit, target) = hunting_fixture();
    let id = "MelvorBase:BaitTask".to_string();
    catalog.mastery_guild_tasks.insert(
        id.clone(),
        MasteryGuildTask {
            id: id.clone(),
            skill_id: Some("MelvorBase:Hunting".into()),
            category: String::new(),
            goal: Some(serde_json::json!({"Type":"MelvorBase:HuntingTrapAnimal",
            "Data":{"Animal":"MelvorBase:Rabbit","UsingBait":true,"MaxProgress":20}})),
            custom_description: None,
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    let bait = kit.bait.as_mut().unwrap();
    bait.depletion_mode = DepletionMode::Deplete;
    bait.quantity_override = Some(5);
    let run = |kit: &SkillLoadout, stop| {
        simulate_skill_trial(
            &catalog,
            &profile,
            kit,
            &target,
            &default_cfg(stop),
            &mut Xoshiro256PlusPlus::seed_from_u64(123),
        )
    };
    let task = |n| StopCondition::MasteryTasks([(id.clone(), n)].into());
    let batch = run(&kit, task(20));
    assert_eq!(batch.stop_reason, StopReason::RequiredConsumableDepleted);
    assert_eq!(batch.consumables_consumed["MelvorBase:CarrotBait"], 5);
    // Failed traps also use bait. No successful unbaited catches may be counted.
    assert!((1..5).contains(&batch.hunting_traps_with_bait));
    assert_eq!(batch.actions_completed, batch.hunting_traps_with_bait);
    assert_eq!(
        run(&kit, task(batch.hunting_traps_with_bait)).stop_reason,
        StopReason::ActionsReached
    );
    let unbounded = run(&kit, StopCondition::Actions(20));
    assert_eq!(
        unbounded.hunting_traps_with_bait,
        batch.hunting_traps_with_bait
    );
    assert_eq!(unbounded.actions_completed, 20);
    kit.bait.as_mut().unwrap().item_id = "MelvorBase:RabbitMeat".into();
    let wrong_bait = run(&kit, task(1));
    assert_eq!(
        wrong_bait.stop_reason,
        StopReason::RequiredConsumableDepleted
    );
    assert_eq!(wrong_bait.actions_completed, 0);
}

#[test]
fn hunting_species_requirements_do_not_reweight_the_live_roll() {
    let (mut catalog, profile, kit, target) = hunting_fixture();
    let animal = catalog
        .hunting_animals
        .get_mut("MelvorBase:Rabbit")
        .unwrap();
    animal.base_rare_species_chance = 1.;
    animal.rare_species[0].weight = 20.;
    animal.rare_species.push(WeightedSpeciesRef {
        species_id: "MelvorBase:Dreamtail".into(),
        weight: 80.,
    });
    let mut species = catalog.hunting_animal_species["MelvorBase:GoldenRabbit"].clone();
    species.id = "MelvorBase:Dreamtail".into();
    species
        .requirements
        .push(level_gate("MelvorBase:Smithing", 99));
    catalog
        .hunting_animal_species
        .insert(species.id.clone(), species);
    let mut config = default_cfg(StopCondition::Actions(2_000));
    config.max_duration_hours = 100.;
    let out = simulate_skill_trial(
        &catalog,
        &profile,
        &kit,
        &target,
        &config,
        &mut Xoshiro256PlusPlus::seed_from_u64(123),
    );
    assert_eq!(out.actions_completed, 2_000);
    assert!((1_500..1_700).contains(&out.hunting_traps_by_species["MelvorBase:Dreamtail"]));
}

#[test]
fn hunting_retry_bonus_resets_and_cached_stats_expire_with_bait() {
    let (mut catalog, profile, mut loadout, target) = hunting_fixture();
    let animal = catalog
        .hunting_animals
        .get_mut("MelvorBase:Rabbit")
        .unwrap();
    animal.base_trap_success_chance = 0.0;
    animal.bait_modifier_template[0].value = 1.0;
    let trap = catalog
        .items
        .get_mut("MelvorBase:WoodenSnare")
        .unwrap()
        .capabilities
        .hunting_trap
        .as_mut()
        .unwrap();
    trap.trap_bonuses.clear();
    trap.fail_bonuses[0].value = 1.0;
    catalog.hunting_journal_bonuses.clear();
    // ConsumeBait updates inventory before rolling success. At zero base
    // chance the last bait is spent on a failed attempt. Its guaranteed
    // retry succeeds unbaited and clears the failure bonus for the next trap.
    for (stock, clean) in [(1, 0), (2, 1), (20, 19), (21, 20)] {
        let bait = loadout.bait.as_mut().unwrap();
        bait.depletion_mode = DepletionMode::Deplete;
        bait.quantity_override = Some(stock);
        let out = simulate_skill_trial(
            &catalog,
            &profile,
            &loadout,
            &target,
            &default_cfg(StopCondition::Actions(20)),
            &mut Xoshiro256PlusPlus::seed_from_u64(402),
        );
        assert_eq!(out.actions_completed, 20);
        assert_eq!(out.hunting_traps_with_bait, clean);
        assert_eq!(out.hunting_traps_without_fail, clean);
        assert_eq!(out.failures, 20 - clean);
        assert_eq!(
            out.consumables_consumed["MelvorBase:CarrotBait"],
            stock.min(20)
        );
        assert_eq!(
            out.consumables_consumed["MelvorBase:WoodenSnare"],
            40 - clean
        );
    }
}

#[test]
fn long_action_respects_the_first_time_limit_and_expires_timed_bonuses() {
    let (mut catalog, mut profile, loadout, target) = hunting_fixture();
    catalog
        .hunting_locations
        .get_mut("MelvorBase:Meadow")
        .unwrap()
        .base_survey_interval = 180_000.;
    profile.active_rare_bonus_events.insert(
        "MelvorBase:Hunting".into(),
        mi2_data::profile::ActiveRareBonusEvent {
            event_id: "rare".into(),
            charges_left: 1,
            is_activated: true,
        },
    );
    for (duration, cap, expected) in [
        (120., 90., StopReason::MaxDurationSafetyCap),
        (90., 120., StopReason::DurationReached),
        (90., 90., StopReason::DurationReached),
    ] {
        let mut cfg = default_cfg(StopCondition::DurationHours(duration / 3600.));
        cfg.max_duration_hours = cap / 3600.;
        let out = simulate_skill_trial(
            &catalog,
            &profile,
            &loadout,
            &target,
            &cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(402),
        );
        assert_eq!(out.stop_reason, expected);
        assert_eq!(out.elapsed_ticks, 90 * 60);
        assert_eq!(out.actions_completed, 0);
        assert_eq!(out.sub_actions_performed, 0);
        assert!(out.final_active_rare_bonus_event.is_none());
    }
}

#[test]
fn test_hunting_journal_dynamic_leveling_speeds_up_run() {
    let (catalog, profile, loadout, target) = hunting_fixture();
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
            consumes_on: vec![TypedData {
                kind: "MelvorBase:GlobalActionPerformed".to_string(),
                data: json!({ "IsSubAction": false }),
            }],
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
            category: None,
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
    // Rolled StarAlignment starts inactive (`IsActivated = false`, manual activation per DLL) ->
    // never silently auto-activates mid-run, so base knowledge = exact 100 * 15 = 1500.0,
    // while rolled events are recorded in `astrology_bonus_events_rolled`.
    assert!(
        (out.astrology_knowledge_gained["MelvorBase:Terra"] - 1500.0).abs() < 1e-6,
        "Expected unactivated rolled bonus events not to auto-activate (exact 1500.0), got {}",
        out.astrology_knowledge_gained["MelvorBase:Terra"]
    );
    assert!(
        !out.astrology_bonus_events_rolled.is_empty(),
        "Expected rolled StarAlignment bonus events to be recorded as outputs"
    );
    assert!(
        out.astrology_bonus_events_rolled
            .iter()
            .all(|e| e.event_id == "MelvorBase:StarAlignment" && e.charges == 5)
    );
    assert!(out.final_active_astrology_bonus_event.is_none());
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

    // Observation, Item (resolved via CosmicTable), and Bonus events triggered;
    // meta `AstrologyTableEvent` (`IsMeta = true`) must NOT be double-counted!
    for ev_id in [
        "MelvorBase:MeteorShower",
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
    assert_eq!(
        out.astrology_events_triggered
            .get("MelvorBase:CosmicTable")
            .copied()
            .unwrap_or(0),
        0,
        "Meta AstrologyTableEvent (`IsMeta = true`) must NOT be counted in astrology_events_triggered"
    );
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
            kind: "MelvorBase:WoodcuttingCutTree".to_string(),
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
                "Type": "MelvorBase:ActionGainItem",
                "Data": { "Item": "MelvorBase:OakLog", "MaxProgress": 50 }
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

    for (n, reason) in [
        (5, StopReason::ActionsReached),
        (6, StopReason::RequiredConsumableDepleted),
    ] {
        let exact = simulate_skill_trial(
            &catalog,
            &profile,
            &finite_trap_loadout,
            &fox_target,
            &default_cfg(StopCondition::Actions(n)),
            &mut Xoshiro256PlusPlus::seed_from_u64(903),
        );
        assert_eq!(exact.actions_completed, 5);
        assert_eq!(exact.stop_reason, reason);
    }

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

#[path = "support/real_catalog.rs"]
mod installed;
use installed::real_catalog;

#[test]
fn test_real_melvor_base_catalog_all_15_active_non_combat_skills() {
    let Some(catalog) = real_catalog() else {
        eprintln!("Skipping live catalog check because Melvor Idle 2 was not detected");
        return;
    };

    let mut profile = PlayerProfile::default();
    for skill_id in catalog.skills.keys() {
        profile.set_skill_level(skill_id, 50);
    }
    skill_access::earn_skill_access(&mut profile);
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

    let unlocked = |requirements: Vec<Requirement>| {
        mi2_data::requirements::evaluate_requirements(&requirements, &profile, catalog)
            .is_unlocked()
    };
    let mut targets: Vec<(&str, SkillActionTarget, SkillLoadout)> = Vec::new();

    if let Some(id) = catalog
        .woodcutting_recipes
        .values()
        .find(|r| unlocked(catalog.effective_woodcutting_recipe_requirements(r)))
        .map(|r| &r.id)
    {
        targets.push((
            "Woodcutting",
            SkillActionTarget::Woodcutting {
                recipe_id: id.clone(),
            },
            base_loadout.clone(),
        ));
    }
    if let Some(id) = catalog
        .mining_recipes
        .values()
        .find(|r| unlocked(catalog.effective_mining_recipe_requirements(r)))
        .map(|r| &r.id)
    {
        targets.push((
            "Mining",
            SkillActionTarget::Mining {
                recipe_id: id.clone(),
            },
            base_loadout.clone(),
        ));
    }
    if let Some(id) = catalog
        .fishing_recipes
        .values()
        .find(|r| unlocked(catalog.effective_fishing_recipe_requirements(r)))
        .map(|r| &r.id)
    {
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
        if let Some(r) = catalog.artisan_recipes.values().find(|r| {
            r.skill_id == artisan_skill
                && unlocked(catalog.effective_artisan_recipe_requirements(r))
        }) {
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
    if let Some(id) = catalog
        .cooking_recipes
        .values()
        .find(|r| unlocked(catalog.effective_cooking_recipe_requirements(r)))
        .map(|r| &r.id)
    {
        targets.push((
            "Cooking",
            SkillActionTarget::Cooking {
                recipe_id: id.clone(),
            },
            base_loadout.clone(),
        ));
    }
    if let Some(id) = catalog
        .herblore_recipes
        .values()
        .find(|r| unlocked(catalog.effective_herblore_recipe_requirements(r)))
        .map(|r| &r.id)
    {
        targets.push((
            "Herblore",
            SkillActionTarget::Herblore {
                recipe_id: id.clone(),
            },
            base_loadout.clone(),
        ));
    }
    if let Some(id) = catalog
        .firemaking_recipes
        .values()
        .find(|r| unlocked(catalog.effective_firemaking_recipe_requirements(r)))
        .map(|r| &r.id)
    {
        targets.push((
            "Firemaking",
            SkillActionTarget::Firemaking {
                recipe_id: id.clone(),
            },
            base_loadout.clone(),
        ));
    }
    if let Some(animal) = catalog
        .hunting_animals
        .values()
        .find(|a| unlocked(catalog.effective_hunting_animal_requirements(a)))
    {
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
        .find(|c| !c.paths.is_empty() && unlocked(catalog.effective_agility_course_requirements(c)))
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
    if let Some(r) = catalog
        .thieving_recipes
        .values()
        .filter(|r| unlocked(catalog.effective_thieving_recipe_requirements(r)))
        .min_by(|a, b| {
            a.damage
                .cmp(&b.damage)
                .then_with(|| a.perception.total_cmp(&b.perception))
        })
    {
        targets.push((
            "Thieving",
            SkillActionTarget::Thieving {
                recipe_id: r.id.clone(),
            },
            base_loadout.clone(),
        ));
    }
    if let Some(id) = catalog
        .astrology_constellations
        .values()
        .find(|r| unlocked(catalog.effective_astrology_constellation_requirements(r)))
        .map(|r| &r.id)
    {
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
    let animal = catalog
        .hunting_animals
        .values()
        .find(|a| {
            a.log_to_journal
                && a.base_journal_trapping_experience > 0.0
                && unlocked(catalog.effective_hunting_animal_requirements(a))
        })
        .expect("unlocked animal awarding journal XP");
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
    let (course, path) = catalog
        .agility_courses
        .values()
        .find_map(|c| {
            if !c.gives_technique_xp || !unlocked(catalog.effective_agility_course_requirements(c))
            {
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
        })
        .expect("unlocked course with a reachable difficulty milestone");
    {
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

#[test]
fn test_astrology_bonus_event_activation_charges_and_child_doubling() {
    let mut catalog = GameCatalog::default();
    catalog.items.insert(
        "MelvorBase:GoldenStardust".to_string(),
        make_item("MelvorBase:GoldenStardust", "Golden Stardust", 25),
    );
    catalog.astrology_item_events.insert(
        "MelvorBase:ChildDust".to_string(),
        AstrologyItemEvent {
            id: "MelvorBase:ChildDust".to_string(),
            display_name: "Child Dust".to_string(),
            icon: String::new(),
            event_type: "MelvorBase:Item".to_string(),
            chance: 1.0,
            item_id: "MelvorBase:GoldenStardust".to_string(),
            base_quantity: 2,
            level_scaling_quantity: 0.0,
            requirements: Vec::new(),
        },
    );
    catalog.astrology_table_events.insert(
        "MelvorBase:ParentTable".to_string(),
        AstrologyTableEvent {
            id: "MelvorBase:ParentTable".to_string(),
            display_name: "Parent Table".to_string(),
            icon: String::new(),
            event_type: "MelvorBase:Table".to_string(),
            chance: 1.0,
            requirements: Vec::new(),
            events: vec![WeightedEventRef {
                event_id: "MelvorBase:ChildDust".to_string(),
                weight: 1.0,
            }],
        },
    );
    catalog.astrology_bonuses_events.insert(
        "MelvorBase:AuroraLike".to_string(),
        AstrologyBonusesEvent {
            id: "MelvorBase:AuroraLike".to_string(),
            display_name: "Aurora Like".to_string(),
            icon: String::new(),
            event_type: "MelvorBase:Bonus".to_string(),
            chance: 1.0,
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
    catalog.astrology_bonuses_events.insert(
        "MelvorBase:BlueMoonLike".to_string(),
        AstrologyBonusesEvent {
            id: "MelvorBase:BlueMoonLike".to_string(),
            display_name: "Blue Moon Like".to_string(),
            icon: String::new(),
            event_type: "MelvorBase:Bonus".to_string(),
            chance: 0.0,
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:AstrologyAction",
                    "PercentKnowledge",
                    1.0,
                    "MelvorBase:Astrology",
                    "Action",
                )],
                combat_effect: Vec::new(),
            }),
            charges: 10,
            consumes_on: vec![TypedData {
                kind: "MelvorBase:CharacterAttacked".to_string(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" }
                }),
            }],
            requirements: Vec::new(),
        },
    );
    // Shop boosts BonusesEventStats.Charges (+100% + 3 => 5 * 2 + 3 = 13) and puts
    // +100% ItemDoublingChance ONLY on `ParentTable` (NOT on `ChildDust`).
    let mut table_only_double = comp_mod(
        "MelvorBase:AstrologyAction",
        "ItemDoublingChance",
        1.0,
        "MelvorBase:Astrology",
        "Action",
    );
    table_only_double.local_context = Some(json!({
        "Component": { "Entity": "MelvorBase:Astrology", "Component": "Action" },
        "Event": "MelvorBase:ParentTable"
    }));
    catalog.shop_purchases.insert(
        "MelvorBase:AstroChargeUpgrade".to_string(),
        ShopPurchase {
            id: "MelvorBase:AstroChargeUpgrade".to_string(),
            display_name: "Astro Charge Upgrade".to_string(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            provides: ShopProvides {
                bonuses: Some(ModifierBundle {
                    global: Vec::new(),
                    component: vec![
                        comp_mod(
                            "MelvorBase:AstrologyBonusesEvent",
                            "PercentBonusesEventCharges",
                            1.0,
                            "MelvorBase:Astrology",
                            "Action",
                        ),
                        comp_mod(
                            "MelvorBase:AstrologyBonusesEvent",
                            "FlatBonusesEventCharges",
                            3.0,
                            "MelvorBase:Astrology",
                            "Action",
                        ),
                        table_only_double,
                    ],
                    combat_effect: Vec::new(),
                }),
                items: Vec::new(),
                currencies: Vec::new(),
            },
        },
    );
    catalog.astrology_constellations.insert(
        "MelvorBase:Lyra".to_string(),
        AstrologyConstellation {
            id: "MelvorBase:Lyra".to_string(),
            display_name: "Lyra".to_string(),
            icon: String::new(),
            base_experience: 10.0,
            base_interval: 1000.0,
            base_knowledge: 20.0,
            minor_node_unlock_knowledge: vec![1000],
            minor_nodes: Vec::new(),
            minor_nodes_per_major_node: 2,
            major_nodes: Vec::new(),
            star_nodes: Vec::new(),
            // ParentTable is in constellation.events; ChildDust is ONLY reachable via ParentTable.
            events: vec![
                "MelvorBase:ParentTable".to_string(),
                "MelvorBase:AuroraLike".to_string(),
            ],
            entities: Vec::new(),
            per_minor_node_bonuses: None,
            requirements: Vec::new(),
            secondary_requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );

    let target = SkillActionTarget::Astrology {
        constellation_id: "MelvorBase:Lyra".to_string(),
    };

    // Case 1: No pre-activated bonus event -> rolled AuroraLike once on action 1 (`CanOccur`
    // returns false for actions 2..10 while the single ActiveBonuses slot is occupied!), has
    // computed charges = 13, does NOT auto-activate (knowledge = exact 10 * 20 = 200), and
    // ChildDust is NEVER doubled by ParentTable's ItemDoublingChance (10 * 2 = 20 GoldenStardust,
    // 0 doubling_procs).
    let mut profile = PlayerProfile::default();
    profile
        .shop_purchases
        .insert("MelvorBase:AstroChargeUpgrade".to_string(), 1);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(3001);
    let out = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &target,
        &default_cfg(StopCondition::Actions(10)),
        &mut rng,
    );
    assert_eq!(out.actions_completed, 10);
    assert!((out.astrology_knowledge_gained["MelvorBase:Lyra"] - 200.0).abs() < 1e-6);
    assert_eq!(
        out.astrology_bonus_events_rolled.len(),
        1,
        "AstrologyBonusesEvent.CanOccur must block rolling again while ActiveBonuses slot is occupied"
    );
    assert!(
        out.astrology_bonus_events_rolled
            .iter()
            .all(|e| e.event_id == "MelvorBase:AuroraLike" && e.charges == 13),
        "BonusesEventStats.Charges must be max(trunc(5 * (1+1.0) + 3), 1) = 13"
    );
    assert_eq!(
        out.astrology_events_triggered
            .get("MelvorBase:ParentTable")
            .copied()
            .unwrap_or(0),
        0,
        "Meta ParentTable must NOT increment astrology_events_triggered"
    );
    assert_eq!(
        out.astrology_events_triggered
            .get("MelvorBase:ChildDust")
            .copied()
            .unwrap_or(0),
        10
    );
    assert!(out.final_active_astrology_bonus_event.is_none());
    assert_eq!(out.byproducts_produced["MelvorBase:GoldenStardust"], 20);
    assert_eq!(
        out.doubling_procs, 0,
        "Child AstrologyItemEvent must look up its own ItemDoublingChance (0.0), not parent TableEvent's"
    );

    // Case 2: Pre-activated combat-only BlueMoonLike (CharacterAttacked) is NOT drained by
    // Astrology studies and is NOT overwritten by rolled AuroraLike events!
    let mut combat_ev_profile = profile.clone();
    combat_ev_profile.active_astrology_bonus_event = Some(ActiveAstrologyBonusEvent {
        event_id: "MelvorBase:BlueMoonLike".to_string(),
        charges_left: 5,
        is_activated: true,
    });
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(3002);
    let combat_out = simulate_skill_trial(
        &catalog,
        &combat_ev_profile,
        &SkillLoadout::default(),
        &target,
        &default_cfg(StopCondition::Actions(10)),
        &mut rng,
    );
    assert_eq!(
        combat_out
            .final_active_astrology_bonus_event
            .as_ref()
            .map(|e| (e.event_id.as_str(), e.charges_left)),
        Some(("MelvorBase:BlueMoonLike", 5)),
        "Combat-only CharacterAttacked event must NOT lose charges during Astrology studies"
    );

    // Case 3: Pre-activated AuroraLike (GlobalActionPerformed { IsSubAction: false }) with 4
    // charges grants +50% knowledge for exactly 4 studies (4 * 30 = 120) then drops off for the
    // remaining 6 studies (6 * 20 = 120) -> total 240.0 knowledge!
    let mut aurora_profile = profile.clone();
    aurora_profile.active_astrology_bonus_event = Some(ActiveAstrologyBonusEvent {
        event_id: "MelvorBase:AuroraLike".to_string(),
        charges_left: 4,
        is_activated: true,
    });
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(3003);
    let aurora_out = simulate_skill_trial(
        &catalog,
        &aurora_profile,
        &SkillLoadout::default(),
        &target,
        &default_cfg(StopCondition::Actions(10)),
        &mut rng,
    );
    assert!(
        (aurora_out.astrology_knowledge_gained["MelvorBase:Lyra"] - 240.0).abs() < 1e-6,
        "Expected 4 buffed studies (120) + 6 unbuffed studies (120) = 240.0, got {}",
        aurora_out.astrology_knowledge_gained["MelvorBase:Lyra"]
    );
    assert!(aurora_out.final_active_astrology_bonus_event.is_none());
}

#[test]
fn test_agility_primary_technique_tie_breaking_and_final_obstacle_trigger() {
    let mut catalog = GameCatalog::default();
    catalog.toolbelt_slots.insert(
        "MelvorBase:AgilityPotion".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:AgilityPotion".to_string(),
            display_name: "Agility Potion".to_string(),
            skill_id: Some("MelvorBase:Agility".to_string()),
            fits_type: "MelvorBase:Potion".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    let agi_pot = toolbelt_item(
        "MelvorBase:TestAgiPot",
        "Test Agility Potion",
        "MelvorBase:AgilityPotion",
        Vec::new(),
        true,
        vec![TypedData {
            kind: "MelvorBase:AgilityObstacleAttempted".to_string(),
            data: json!({
                "Component": { "Entity": "MelvorBase:Agility", "Component": "Action" },
                "MustBeSuccessful": false
            }),
        }],
    );
    let agi_pot_success_only = toolbelt_item(
        "MelvorBase:TestAgiPotSuccessOnly",
        "Success Only Agi Potion",
        "MelvorBase:AgilityPotion",
        Vec::new(),
        true,
        vec![TypedData {
            kind: "MelvorBase:AgilityObstacleAttempted".to_string(),
            data: json!({
                "Component": { "Entity": "MelvorBase:Agility", "Component": "Action" },
                "MustBeSuccessful": true
            }),
        }],
    );
    catalog.items.insert(agi_pot.id.clone(), agi_pot);
    catalog
        .items
        .insert(agi_pot_success_only.id.clone(), agi_pot_success_only);

    for tid in ["MelvorBase:TechA", "MelvorBase:TechB"] {
        catalog.agility_techniques.insert(
            tid.to_string(),
            AgilityTechnique {
                id: tid.to_string(),
                display_name: tid.to_string(),
                icon: String::new(),
                level_cap: 50,
                unlock_requirements: Vec::new(),
                difficulty_met_bonuses: Vec::new(),
                training_location: None,
            },
        );
    }

    let make_obs = |id: &str, tech: Option<&str>, diff: f64| AgilityObstacle {
        id: id.to_string(),
        display_name: id.to_string(),
        icon: String::new(),
        base_interval: 1000.0,
        technique: tech.map(ToString::to_string),
        difficulty: diff,
        damage: 1.0,
        is_trap: false,
        shortcut_costs: None,
        shortcut_requirements: Vec::new(),
    };
    catalog.agility_obstacles.insert(
        "MelvorBase:ObsA1".to_string(),
        make_obs("MelvorBase:ObsA1", Some("MelvorBase:TechA"), 1.0),
    );
    catalog.agility_obstacles.insert(
        "MelvorBase:ObsA2".to_string(),
        make_obs("MelvorBase:ObsA2", Some("MelvorBase:TechA"), 1.0),
    );
    catalog.agility_obstacles.insert(
        "MelvorBase:ObsB1".to_string(),
        make_obs("MelvorBase:ObsB1", Some("MelvorBase:TechB"), 1.0),
    );
    catalog.agility_obstacles.insert(
        "MelvorBase:ObsB2".to_string(),
        make_obs("MelvorBase:ObsB2", Some("MelvorBase:TechB"), 1.0),
    );
    catalog.agility_obstacles.insert(
        "MelvorBase:ObsNone1".to_string(),
        make_obs("MelvorBase:ObsNone1", None, 1.0),
    );
    catalog.agility_obstacles.insert(
        "MelvorBase:ObsNone2".to_string(),
        make_obs("MelvorBase:ObsNone2", None, 1.0),
    );

    // Path 1: 4 obstacles [ObsA1, ObsB1, ObsA2, ObsB2] -> 2-to-2 tie, TechA encountered FIRST!
    catalog.agility_course_paths.insert(
        "MelvorBase:TiePath".to_string(),
        AgilityCoursePath {
            id: "MelvorBase:TiePath".to_string(),
            display_name: "Tie Path".to_string(),
            obstacles: vec![
                "MelvorBase:ObsA1".to_string(),
                "MelvorBase:ObsB1".to_string(),
                "MelvorBase:ObsA2".to_string(),
                "MelvorBase:ObsB2".to_string(),
            ],
            base_experience: 40.0,
            base_technique_experience: 100.0,
            random_obstacle_products: Vec::new(),
        },
    );
    // Path 2: [ObsNone1, ObsA1] -> 1-to-1 tie with None; TechA must NOT be demoted by None!
    catalog.agility_course_paths.insert(
        "MelvorBase:NoneTiePath".to_string(),
        AgilityCoursePath {
            id: "MelvorBase:NoneTiePath".to_string(),
            display_name: "None Tie Path".to_string(),
            obstacles: vec![
                "MelvorBase:ObsNone1".to_string(),
                "MelvorBase:ObsA1".to_string(),
            ],
            base_experience: 20.0,
            base_technique_experience: 100.0,
            random_obstacle_products: Vec::new(),
        },
    );
    // Path 3: [ObsNone1, ObsNone2, ObsA1] -> None strictly wins (2 > 1); TechA gets 25%!
    catalog.agility_course_paths.insert(
        "MelvorBase:NoneWinsPath".to_string(),
        AgilityCoursePath {
            id: "MelvorBase:NoneWinsPath".to_string(),
            display_name: "None Wins Path".to_string(),
            obstacles: vec![
                "MelvorBase:ObsNone1".to_string(),
                "MelvorBase:ObsNone2".to_string(),
                "MelvorBase:ObsA1".to_string(),
            ],
            base_experience: 20.0,
            base_technique_experience: 100.0,
            random_obstacle_products: Vec::new(),
        },
    );
    catalog.agility_courses.insert(
        "MelvorBase:ParityCourse".to_string(),
        AgilityCourse {
            id: "MelvorBase:ParityCourse".to_string(),
            display_name: "Parity Course".to_string(),
            icon: String::new(),
            location: "MelvorBase:Arena".to_string(),
            paths: vec![
                "MelvorBase:TiePath".to_string(),
                "MelvorBase:NoneTiePath".to_string(),
                "MelvorBase:NoneWinsPath".to_string(),
            ],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: Vec::new(),
            gives_technique_xp: true,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hitpoints", 99);
    profile.set_agility_technique_level("MelvorBase:TechA", 10);
    profile.set_agility_technique_level("MelvorBase:TechB", 10);

    // 1. TiePath: 10 clean laps of 4 obstacles -> TechA = 1000 XP (100%), TechB = 250 XP (25%),
    //    AND AgilityObstacleAttempted fires ONLY (4 - 1) * 10 = 30 times (NOT 40!).
    let loadout = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new(
            "MelvorBase:TestAgiPot",
            DepletionMode::Infinite,
        )),
        ..SkillLoadout::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(4001);
    let out = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &SkillActionTarget::Agility {
            course_id: "MelvorBase:ParityCourse".to_string(),
            path_id: "MelvorBase:TiePath".to_string(),
        },
        &default_cfg(StopCondition::Actions(10)),
        &mut rng,
    );
    assert_eq!(out.actions_completed, 10);
    assert_eq!(out.sub_actions_performed, 40);
    assert!((out.agility_technique_xp_gained["MelvorBase:TechA"] - 1000.0).abs() < 1e-6);
    assert!((out.agility_technique_xp_gained["MelvorBase:TechB"] - 250.0).abs() < 1e-6);
    assert_eq!(
        out.consumables_consumed["MelvorBase:TestAgiPot"], 30,
        "Final obstacle calls OnPathCompletion instead of AgilityObstacleAttempted -> 3 attempts/lap * 10 = 30"
    );

    // 2. NoneTiePath: shortcut ObsNone1 so 100% pass; TechA must receive full 100% (100 XP/lap).
    let mut sc_profile = profile.clone();
    sc_profile
        .agility_shortcuts
        .insert("MelvorBase:ObsNone1".to_string());
    sc_profile
        .agility_shortcuts
        .insert("MelvorBase:ObsNone2".to_string());
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(4002);
    let none_tie = simulate_skill_trial(
        &catalog,
        &sc_profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Agility {
            course_id: "MelvorBase:ParityCourse".to_string(),
            path_id: "MelvorBase:NoneTiePath".to_string(),
        },
        &default_cfg(StopCondition::Actions(5)),
        &mut rng,
    );
    assert!(
        (none_tie.agility_technique_xp_gained["MelvorBase:TechA"] - 500.0).abs() < 1e-6,
        "Untyped None obstacle on tie must NOT demote TechA from primary technique"
    );

    // 3. NoneWinsPath: 2 untyped > 1 TechA -> None strictly wins, so TechA gets 25% (25 XP/lap).
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(4003);
    let none_wins = simulate_skill_trial(
        &catalog,
        &sc_profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Agility {
            course_id: "MelvorBase:ParityCourse".to_string(),
            path_id: "MelvorBase:NoneWinsPath".to_string(),
        },
        &default_cfg(StopCondition::Actions(5)),
        &mut rng,
    );
    assert!(
        (none_wins.agility_technique_xp_gained["MelvorBase:TechA"] - 125.0).abs() < 1e-6,
        "When None strictly outnumbers every technique, PrimaryTechnique is None so TechA gets 25%"
    );

    // 4. MustBeSuccessful filter on failed obstacle (ObsNone1 has 60% success without shortcut):
    //    `TestAgiPotSuccessOnly` must consume strictly fewer charges than `TestAgiPot` on failures.
    let mut rng_a = Xoshiro256PlusPlus::seed_from_u64(4004);
    let fail_all = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &SkillActionTarget::Agility {
            course_id: "MelvorBase:ParityCourse".to_string(),
            path_id: "MelvorBase:NoneTiePath".to_string(),
        },
        &default_cfg(StopCondition::Actions(20)),
        &mut rng_a,
    );
    let mut rng_b = Xoshiro256PlusPlus::seed_from_u64(4004);
    let fail_succ_only = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout {
            potion: Some(ConsumableSlotConfig::new(
                "MelvorBase:TestAgiPotSuccessOnly",
                DepletionMode::Infinite,
            )),
            ..SkillLoadout::default()
        },
        &SkillActionTarget::Agility {
            course_id: "MelvorBase:ParityCourse".to_string(),
            path_id: "MelvorBase:NoneTiePath".to_string(),
        },
        &default_cfg(StopCondition::Actions(20)),
        &mut rng_b,
    );
    assert!(fail_all.failures > 0);
    assert_eq!(
        fail_all.consumables_consumed["MelvorBase:TestAgiPot"],
        20 + fail_all.failures
    );
    assert_eq!(
        fail_succ_only.consumables_consumed["MelvorBase:TestAgiPotSuccessOnly"],
        20
    );
}

#[test]
fn test_hunting_incompatible_trap_type_returns_missing_required_input() {
    let mut catalog = GameCatalog::default();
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
        "MelvorBase:Rabbit".to_string(),
        HuntingAnimal {
            id: "MelvorBase:Rabbit".to_string(),
            display_name: "Rabbit".to_string(),
            icon: String::new(),
            location: "MelvorBase:Woods".to_string(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: Vec::new(),
            trap_type: Some("MelvorBase:Snare".to_string()),
            base_experience: 20.0,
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
            products: Vec::new(),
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

    let loadout = SkillLoadout {
        trap: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:BoxTrap".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(10),
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(5001);
    let out = simulate_skill_trial(
        &catalog,
        &PlayerProfile::default(),
        &loadout,
        &SkillActionTarget::Hunting {
            animal_id: "MelvorBase:Rabbit".to_string(),
        },
        &default_cfg(StopCondition::Actions(5)),
        &mut rng,
    );
    assert_eq!(out.stop_reason, StopReason::MissingRequiredInput);
    assert_eq!(out.actions_completed, 0);
    assert_eq!(out.sub_actions_performed, 0);
    assert!(out.consumables_consumed.is_empty());
}

#[test]
fn test_direct_toolbelt_zero_stock_disabled_at_startup_and_hunting_fail_no_xp_trigger() {
    let mut catalog = GameCatalog::default();
    catalog.items.insert(
        "MelvorBase:OakLog".to_string(),
        make_item("MelvorBase:OakLog", "Oak Log", 5),
    );
    catalog.toolbelt_slots.insert(
        "MelvorBase:WoodcuttingUtility".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:WoodcuttingUtility".to_string(),
            display_name: "Woodcutting Utility".to_string(),
            skill_id: Some("MelvorBase:Woodcutting".to_string()),
            fits_type: "MelvorBase:Utility".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    let stake = toolbelt_item(
        "MelvorBase:TestStake",
        "Test Stake",
        "MelvorBase:WoodcuttingUtility",
        vec![comp_mod(
            "MelvorBase:WoodcuttingAction",
            "PercentInterval",
            -0.50,
            "MelvorBase:Woodcutting",
            "Action",
        )],
        true,
        vec![TypedData {
            kind: "MelvorBase:WoodcuttingDamageTree".to_string(),
            data: json!({
                "Component": { "Entity": "MelvorBase:Woodcutting", "Component": "Action" }
            }),
        }],
    );
    catalog.items.insert(stake.id.clone(), stake);
    catalog.woodcutting_recipes.insert(
        "MelvorBase:OakTree".to_string(),
        WoodcuttingRecipe {
            id: "MelvorBase:OakTree".to_string(),
            display_name: "Oak Tree".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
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

    let mut loadout = SkillLoadout::default();
    loadout.toolbelt.insert(
        "MelvorBase:WoodcuttingUtility".to_string(),
        "MelvorBase:TestStake".to_string(),
    );
    let target = SkillActionTarget::Woodcutting {
        recipe_id: "MelvorBase:OakTree".to_string(),
    };

    // 1. Direct toolbelt item with 0 stock + enforce_ingredient_stock -> disabled at startup:
    //    0 phantom buffed hits (5 trees * 2 hits * 2000ms = 20s) and 0 consumption!
    let zero_profile = PlayerProfile::default();
    let mut cfg = default_cfg(StopCondition::Actions(5));
    cfg.enforce_ingredient_stock = true;
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(6001);
    let out_zero = simulate_skill_trial(&catalog, &zero_profile, &loadout, &target, &cfg, &mut rng);
    assert_eq!(out_zero.actions_completed, 5);
    assert!(
        out_zero.consumables_consumed.is_empty(),
        "Zero-stock consuming direct toolbelt item must NOT record consumption"
    );
    assert!(
        (out_zero.elapsed_hours - (20.0 / 3600.0)).abs() < 1e-5,
        "Zero-stock consuming direct toolbelt item must NOT grant 1 phantom buffed hit (got {}s)",
        out_zero.elapsed_hours * 3600.0
    );

    // 2. Also honors StopCondition::UntilRequiredDepleted (even when enforce_ingredient_stock is false)
    let mut cfg_dep = default_cfg(StopCondition::UntilRequiredDepleted);
    cfg_dep.max_duration_hours = 20.0 / 3600.0;
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(6002);
    let out_dep = simulate_skill_trial(
        &catalog,
        &zero_profile,
        &loadout,
        &target,
        &cfg_dep,
        &mut rng,
    );
    assert!(out_dep.consumables_consumed.is_empty());
    assert_eq!(out_dep.sub_actions_performed, 10);

    // 3. With 3 stock: first 3 hits at 1000ms (3s) + remaining 7 hits at 2000ms (14s) = 17s!
    let mut stock_profile = PlayerProfile::default();
    stock_profile
        .owned_pool
        .set_bank_quantity("MelvorBase:TestStake", 3);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(6003);
    let out_3 = simulate_skill_trial(&catalog, &stock_profile, &loadout, &target, &cfg, &mut rng);
    assert_eq!(out_3.consumables_consumed["MelvorBase:TestStake"], 3);
    assert!(
        (out_3.elapsed_hours - (17.0 / 3600.0)).abs() < 1e-5,
        "Expected 3 buffed hits (3s) + 7 unbuffed hits (14s) = 17s, got {}s",
        out_3.elapsed_hours * 3600.0
    );

    // 4. Hunting trap failure must NOT fire GainExperience (potion must NOT deplete on failures!)
    catalog.toolbelt_slots.insert(
        "MelvorBase:HuntingPotion".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:HuntingPotion".to_string(),
            display_name: "Hunting Potion".to_string(),
            skill_id: Some("MelvorBase:Hunting".to_string()),
            fits_type: "MelvorBase:Potion".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    let hunt_pot = toolbelt_item(
        "MelvorBase:TestHuntPot",
        "Test Hunt Potion",
        "MelvorBase:HuntingPotion",
        Vec::new(),
        true,
        vec![TypedData {
            kind: "MelvorBase:GainExperience".to_string(),
            data: json!({
                "Component": { "Entity": "MelvorBase:Hunting", "Component": "Experience" }
            }),
        }],
    );
    catalog.items.insert(hunt_pot.id.clone(), hunt_pot);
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
        "MelvorBase:Elusive".to_string(),
        HuntingAnimal {
            id: "MelvorBase:Elusive".to_string(),
            display_name: "Elusive".to_string(),
            icon: String::new(),
            location: "MelvorBase:Woods".to_string(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: Vec::new(),
            trap_type: None,
            base_experience: 50.0,
            log_to_journal: false,
            base_journal_tracking_experience: 0.0,
            base_journal_trapping_experience: 0.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.0,
            base_max_track_interval: 1000.0,
            base_min_trap_interval: 1000.0,
            base_max_trap_interval: 1000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 0.0,
            products: Vec::new(),
            surveying_products: Vec::new(),
            rare_species: Vec::new(),
            base_rare_species_chance: 0.0,
            enable_trapless: true,
            trapless_bonuses: Vec::new(),
            trapless_requirements: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let hunt_loadout = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:TestHuntPot".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(5),
            enabled: true,
        }),
        trapless_enabled: true,
        ..SkillLoadout::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(6004);
    let fail_hunt = simulate_skill_trial(
        &catalog,
        &PlayerProfile::default(),
        &hunt_loadout,
        &SkillActionTarget::Hunting {
            animal_id: "MelvorBase:Elusive".to_string(),
        },
        &default_cfg(StopCondition::DurationHours(0.05)),
        &mut rng,
    );
    assert!(fail_hunt.failures > 0);
    assert_eq!(fail_hunt.actions_completed, 0);
    assert!(
        fail_hunt.consumables_consumed.is_empty(),
        "Hunting trap failures must NOT fire GainExperience or deplete Hunting potions"
    );
}

#[test]
fn test_real_melvor_base_live_potions_deplete_and_mastery_guild_hints() {
    let Some(catalog) = real_catalog() else {
        eprintln!("Skipping live catalog check because Melvor Idle 2 was not detected");
        return;
    };

    let mut profile = PlayerProfile::default();
    for skill_id in catalog.skills.keys() {
        profile.set_skill_level(skill_id, 50);
    }
    skill_access::earn_skill_access(&mut profile);
    // Unlock HerbloreCatalyst's Astrology prerequisite so SpikemossLeaf is genuinely active.
    profile
        .astrology_constellations
        .entry("MelvorBase:Qimican".to_string())
        .or_default()
        .unlocked_major_nodes
        .insert("MelvorBase:QimicanMajor1".to_string());

    let unlocked = |requirements: Vec<Requirement>| {
        mi2_data::requirements::evaluate_requirements(&requirements, &profile, catalog)
            .is_unlocked()
    };

    // 1. Live Herblore potion (`GainExperience`) + catalyst (`SpikemossLeaf` `ActionGainItem { Chance: 0.1 }`)
    let herb_recipe_id = catalog
        .herblore_recipes
        .values()
        .find(|r| unlocked(catalog.effective_herblore_recipe_requirements(r)))
        .map(|r| &r.id)
        .expect("Herblore recipe in MelvorBase")
        .clone();
    let herb_loadout = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:HerblorePotionP1A".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(5),
            enabled: true,
        }),
        extra_consumables: [(
            "MelvorBase:HerbloreCatalyst".to_string(),
            ConsumableSlotConfig {
                item_id: "MelvorBase:SpikemossLeaf".to_string(),
                depletion_mode: DepletionMode::Deplete,
                quantity_override: Some(100),
                enabled: true,
            },
        )]
        .into_iter()
        .collect(),
        ..SkillLoadout::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(7001);
    let herb_out = simulate_skill_trial(
        catalog,
        &profile,
        &herb_loadout,
        &SkillActionTarget::Herblore {
            recipe_id: herb_recipe_id,
        },
        &default_cfg(StopCondition::Actions(100)),
        &mut rng,
    );
    assert_eq!(herb_out.actions_completed, 100);
    assert_eq!(
        herb_out
            .consumables_consumed
            .get("MelvorBase:HerblorePotionP1A")
            .copied()
            .unwrap_or(0),
        5,
        "Live HerblorePotionP1A (GainExperience) must deplete mid-run"
    );
    let catalyst_used = herb_out
        .consumables_consumed
        .get("MelvorBase:SpikemossLeaf")
        .copied()
        .unwrap_or(0);
    assert!(
        (1..50).contains(&catalyst_used),
        "Live SpikemossLeaf (ActionGainItem Chance: 0.1) over 100 bottles expected ~10 consumed, got {catalyst_used}"
    );

    // 2. Live Hunting potion (`GainExperience` — fires on successful traps only)
    let hunt_animal = catalog
        .hunting_animals
        .values()
        .find(|a| {
            a.base_experience > 0.0 && unlocked(catalog.effective_hunting_animal_requirements(a))
        })
        .expect("Hunting animal in MelvorBase");
    let mut hunt_loadout = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:HuntingPotionP1A".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(4),
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    if let Some(trap_type) = &hunt_animal.trap_type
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
    } else {
        hunt_loadout.trapless_enabled = true;
    }
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(7002);
    let hunt_out = simulate_skill_trial(
        catalog,
        &profile,
        &hunt_loadout,
        &SkillActionTarget::Hunting {
            animal_id: hunt_animal.id.clone(),
        },
        &default_cfg(StopCondition::Actions(10)),
        &mut rng,
    );
    assert_eq!(hunt_out.actions_completed, 10);
    assert_eq!(
        hunt_out
            .consumables_consumed
            .get("MelvorBase:HuntingPotionP1A")
            .copied()
            .unwrap_or(0),
        4,
        "Live HuntingPotionP1A (GainExperience) must deplete mid-run"
    );

    // 3. Live Firemaking potion (`FiremakingBurnRecipe`)
    let fm_recipe_id = catalog
        .firemaking_recipes
        .values()
        .find(|r| unlocked(catalog.effective_firemaking_recipe_requirements(r)))
        .map(|r| &r.id)
        .expect("Firemaking recipe in MelvorBase")
        .clone();
    let fm_loadout = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:FiremakingPotionP1A".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(6),
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(7003);
    let fm_out = simulate_skill_trial(
        catalog,
        &profile,
        &fm_loadout,
        &SkillActionTarget::Firemaking {
            recipe_id: fm_recipe_id,
        },
        &default_cfg(StopCondition::Actions(15)),
        &mut rng,
    );
    assert_eq!(fm_out.actions_completed, 15);
    assert_eq!(
        fm_out
            .consumables_consumed
            .get("MelvorBase:FiremakingPotionP1A")
            .copied()
            .unwrap_or(0),
        6,
        "Live FiremakingPotionP1A (FiremakingBurnRecipe) must deplete mid-run"
    );

    // 4. Live Astrology potion (`AstrologyConstellationStudied`)
    let const_id = catalog
        .astrology_constellations
        .values()
        .find(|r| unlocked(catalog.effective_astrology_constellation_requirements(r)))
        .map(|r| &r.id)
        .expect("Astrology constellation in MelvorBase")
        .clone();
    let astro_loadout = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:AstrologyPotionP1A".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(7),
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(7004);
    let astro_out = simulate_skill_trial(
        catalog,
        &profile,
        &astro_loadout,
        &SkillActionTarget::Astrology {
            constellation_id: const_id,
        },
        &default_cfg(StopCondition::Actions(20)),
        &mut rng,
    );
    assert_eq!(astro_out.actions_completed, 20);
    assert_eq!(
        astro_out
            .consumables_consumed
            .get("MelvorBase:AstrologyPotionP1A")
            .copied()
            .unwrap_or(0),
        7,
        "Live AstrologyPotionP1A (AstrologyConstellationStudied) must deplete mid-run"
    );

    // 5. Live SmithingPotionP1A `MinRecipeSteps: 2` filter
    let one_step_smith = catalog.artisan_recipes.values().find(|r| {
        r.skill_id == "MelvorBase:Smithing"
            && r.steps == 1
            && unlocked(catalog.effective_artisan_recipe_requirements(r))
    });
    let multi_step_smith = catalog.artisan_recipes.values().find(|r| {
        r.skill_id == "MelvorBase:Smithing"
            && r.steps >= 2
            && unlocked(catalog.effective_artisan_recipe_requirements(r))
    });
    let smith_pot_loadout = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:SmithingPotionP1A".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(5),
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    {
        let r1 = one_step_smith.expect("unlocked single-step Smithing recipe");
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(7006);
        let s1 = simulate_skill_trial(
            catalog,
            &profile,
            &smith_pot_loadout,
            &SkillActionTarget::Artisan {
                skill_id: "MelvorBase:Smithing".to_string(),
                recipe_id: r1.id.clone(),
                alternative_reward_mode_id: None,
            },
            &default_cfg(StopCondition::Actions(10)),
            &mut rng,
        );
        assert_eq!(
            s1.consumables_consumed
                .get("MelvorBase:SmithingPotionP1A")
                .copied()
                .unwrap_or(0),
            0,
            "SmithingPotionP1A (MinRecipeSteps: 2) must NOT deplete on 1-step recipe {}",
            r1.id
        );
    }
    {
        let r2 = multi_step_smith.expect("unlocked multi-step Smithing recipe");
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(7007);
        let s2 = simulate_skill_trial(
            catalog,
            &profile,
            &smith_pot_loadout,
            &SkillActionTarget::Artisan {
                skill_id: "MelvorBase:Smithing".to_string(),
                recipe_id: r2.id.clone(),
                alternative_reward_mode_id: None,
            },
            &default_cfg(StopCondition::Actions(10)),
            &mut rng,
        );
        assert_eq!(
            s2.consumables_consumed
                .get("MelvorBase:SmithingPotionP1A")
                .copied()
                .unwrap_or(0),
            5,
            "SmithingPotionP1A (MinRecipeSteps: 2) must deplete on multi-step recipe {}",
            r2.id
        );
    }

    // 6. Live Mastery Guild Hints on `MelvorBase:NormalTree` (verifies MaxProgress Goal + ConditionGoal)
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(7008);
    let wc_hints_out = simulate_skill_trial(
        catalog,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Woodcutting {
            recipe_id: "MelvorBase:NormalTree".to_string(),
        },
        &default_cfg(StopCondition::Actions(250)),
        &mut rng,
    );
    assert_eq!(wc_hints_out.actions_completed, 250);
    assert!(
        !wc_hints_out.mastery_guild_hints.is_empty(),
        "Expected non-empty mastery_guild_hints on live MelvorBase catalog after 250 NormalTree cuts"
    );
    assert!(
        wc_hints_out
            .mastery_guild_hints
            .iter()
            .any(|h| h.task_id == "MelvorBase:WoodcuttingTask1" && h.target_amount == 200),
        "Expected live WoodcuttingTask1 (WoodcuttingCutTree MaxProgress=200) in hints: {:?}",
        wc_hints_out
            .mastery_guild_hints
            .iter()
            .map(|h| &h.task_id)
            .collect::<Vec<_>>()
    );
    assert!(
        wc_hints_out.mastery_guild_hints.iter().any(|h| {
            catalog
                .mastery_guild_tasks
                .get(&h.task_id)
                .is_some_and(|t| t.condition_goal.is_some())
        }),
        "Expected at least one live ConditionGoal (ItemStatistic WoodcuttingItemGained) hint in: {:?}",
        wc_hints_out
            .mastery_guild_hints
            .iter()
            .map(|h| &h.task_id)
            .collect::<Vec<_>>()
    );

    // 7. Live Herblore `GlobalActionPerformed` IsSubAction: false vs true distinction:
    //    over 10 bottles (1 Preparing + 1 Heating + 1 Stirring + 10 Bottling = 13 sub-actions),
    //    `IsSubAction: false` fires 10 times (Bottling only) while `IsSubAction: true` fires 3 times!
    let mut herb_sub_cat = catalog.clone();
    herb_sub_cat.items.insert(
        "MelvorBase:SubOnlyToken".to_string(),
        toolbelt_item(
            "MelvorBase:SubOnlyToken",
            "Sub Only Token",
            "MelvorBase:HerbloreCatalyst",
            Vec::new(),
            true,
            vec![TypedData {
                kind: "MelvorBase:GlobalActionPerformed".to_string(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:EventBus", "Component": "Bus" },
                    "IsSubAction": true
                }),
            }],
        ),
    );
    herb_sub_cat.items.insert(
        "MelvorBase:NonSubOnlyToken".to_string(),
        toolbelt_item(
            "MelvorBase:NonSubOnlyToken",
            "Non-Sub Only Token",
            "MelvorBase:HerblorePotion",
            Vec::new(),
            true,
            vec![TypedData {
                kind: "MelvorBase:GlobalActionPerformed".to_string(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:EventBus", "Component": "Bus" },
                    "IsSubAction": false
                }),
            }],
        ),
    );
    let herb_sub_recipe = catalog
        .herblore_recipes
        .keys()
        .next()
        .expect("Herblore recipe")
        .clone();
    let herb_sub_loadout = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new(
            "MelvorBase:NonSubOnlyToken",
            DepletionMode::Infinite,
        )),
        extra_consumables: [(
            "MelvorBase:HerbloreCatalyst".to_string(),
            ConsumableSlotConfig::new("MelvorBase:SubOnlyToken", DepletionMode::Infinite),
        )]
        .into_iter()
        .collect(),
        ..SkillLoadout::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(7009);
    let herb_sub_out = simulate_skill_trial(
        &herb_sub_cat,
        &profile,
        &herb_sub_loadout,
        &SkillActionTarget::Herblore {
            recipe_id: herb_sub_recipe,
        },
        &default_cfg(StopCondition::Actions(10)),
        &mut rng,
    );
    assert_eq!(herb_sub_out.actions_completed, 10);
    assert_eq!(herb_sub_out.sub_actions_performed, 13);
    assert_eq!(
        herb_sub_out.consumables_consumed["MelvorBase:SubOnlyToken"], 3,
        "IsSubAction: true must fire only on Preparing/Heating/Stirring (3 times)"
    );
    assert_eq!(
        herb_sub_out.consumables_consumed["MelvorBase:NonSubOnlyToken"], 10,
        "IsSubAction: false must fire only on Bottling (10 times)"
    );
}

fn wave_b_shop(id: &str, mods: Vec<ComponentModifier>) -> ShopPurchase {
    ShopPurchase {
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
    }
}

#[test]
fn test_wave_b_fishing_priority_requirements_gating() {
    let mut catalog = GameCatalog::default();
    for id in ["MelvorBase:CommonFish", "MelvorBase:RareFish"] {
        catalog.items.insert(id.to_string(), make_item(id, id, 10));
    }
    catalog.fishing_locations.insert(
        "MelvorBase:GatedBay".to_string(),
        FishingLocation {
            id: "MelvorBase:GatedBay".to_string(),
            display_name: "Gated Bay".to_string(),
            icon: String::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            priority_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Fishing".to_string(),
                    level: 2,
                },
            }],
        },
    );
    catalog.fishing_recipes.insert(
        "MelvorBase:GatedSpot".to_string(),
        FishingRecipe {
            id: "MelvorBase:GatedSpot".to_string(),
            display_name: "Gated Spot".to_string(),
            icon: String::new(),
            location: "MelvorBase:GatedBay".to_string(),
            subcategory: None,
            base_experience: 100.0, // reaches Fishing Lv 2 on action 1!
            base_min_interval: 1000.0,
            base_max_interval: 1000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![
                WeightedItemDrop {
                    item_id: "MelvorBase:CommonFish".to_string(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                },
                WeightedItemDrop {
                    item_id: "MelvorBase:RareFish".to_string(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                },
            ],
            special_products: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Fishing", 1);
    let target = SkillActionTarget::Fishing {
        recipe_id: "MelvorBase:GatedSpot".to_string(),
        priority_product_id: Some("MelvorBase:RareFish".to_string()),
    };

    // (a) FrozenSnapshot at Lv 1 -> priority_requirements unmet -> 50/50 split (~200/400 RareFish)!
    let mut frozen_cfg = default_cfg(StopCondition::Actions(400));
    frozen_cfg.progression_mode = ProgressionMode::FrozenSnapshot;
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(801);
    let out_frozen = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &target,
        &frozen_cfg,
        &mut rng,
    );
    let rare_frozen = out_frozen
        .items_produced
        .get("MelvorBase:RareFish")
        .copied()
        .unwrap_or(0);
    assert!(
        (160..=240).contains(&rare_frozen),
        "unmet priority_requirements must disable priority double-roll (~50%); got {rare_frozen}/400 rare fish"
    );

    // (b) Dynamic starting at Lv 1 -> unlocks Lv 2 after action 1 -> priority double-roll activates (~75% = ~300/400)!
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(801);
    let out_dyn = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &target,
        &default_cfg(StopCondition::Actions(400)),
        &mut rng,
    );
    let rare_dyn = out_dyn
        .items_produced
        .get("MelvorBase:RareFish")
        .copied()
        .unwrap_or(0);
    assert!(
        rare_dyn >= 270,
        "Dynamic Fishing level-up to Lv 2 must unlock priority_requirements mid-run (~75%); got {rare_dyn}/400"
    );

    // (c) ignore_unlock_requirements: true -> ~75% RareFish even at Frozen Lv 1!
    let mut ignore_cfg = frozen_cfg.clone();
    ignore_cfg.ignore_unlock_requirements = true;
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(801);
    let out_ign = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &target,
        &ignore_cfg,
        &mut rng,
    );
    let rare_ign = out_ign
        .items_produced
        .get("MelvorBase:RareFish")
        .copied()
        .unwrap_or(0);
    assert!(
        rare_ign >= 270,
        "ignore_unlock_requirements must enable priority targeting at Lv 1 (~75%); got {rare_ign}/400"
    );
}

#[test]
fn test_wave_b_woodcutting_damage_dealt_reset_order_and_overgrowth_category() {
    let mut catalog = GameCatalog::default();
    catalog.items.insert(
        "MelvorBase:OakLog".to_string(),
        make_item("MelvorBase:OakLog", "Oak Log", 10),
    );
    // Potion that grants -2 FlatMaxHealth on tree, consumes on WoodcuttingTreeCut (1 charge!)
    catalog.toolbelt_slots.insert(
        "MelvorBase:WCPotion".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:WCPotion".to_string(),
            display_name: "WC Potion".to_string(),
            skill_id: Some("MelvorBase:Woodcutting".to_string()),
            fits_type: "MelvorBase:WCPotion".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    catalog.items.insert(
        "MelvorBase:ShortTreePot".to_string(),
        toolbelt_item(
            "MelvorBase:ShortTreePot",
            "Short Tree Pot",
            "MelvorBase:WCPotion",
            vec![comp_mod(
                "MelvorBase:WoodcuttingAction",
                "FlatMaxHealth",
                -2.0,
                "MelvorBase:Woodcutting",
                "Action",
            )],
            true,
            vec![TypedData {
                kind: "MelvorBase:WoodcuttingCutTree".to_string(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:Woodcutting", "Component": "Action" }
                }),
            }],
        ),
    );
    // Guaranteed DoubleDamageChance (+1.0) so each hit deals 2 dmg (tree HP 4 -> 2 hits, tree HP 6 -> 3 hits)
    catalog.shop_purchases.insert(
        "MelvorBase:DoubleDmg".to_string(),
        wave_b_shop(
            "MelvorBase:DoubleDmg",
            vec![
                comp_mod(
                    "MelvorBase:WoodcuttingAction",
                    "DoubleDamageChance",
                    1.0,
                    "MelvorBase:Woodcutting",
                    "Action",
                ),
                // 100% overgrowth chance with wrong-category overgrowth effect
                comp_mod(
                    "MelvorBase:WoodcuttingAction",
                    "OvergrowthChance",
                    1.0,
                    "MelvorBase:Woodcutting",
                    "Action",
                ),
            ],
        ),
    );
    // Only overgrowth effect is for Bushes, NOT StandardTrees!
    catalog.overgrowth_effects.insert(
        "MelvorBase:BushOnly".to_string(),
        OvergrowthEffect {
            id: "MelvorBase:BushOnly".to_string(),
            display_name: "Bush Only".to_string(),
            icon: String::new(),
            applies_to_category: "MelvorBase:Bushes".to_string(),
            bonuses: vec![comp_mod(
                "MelvorBase:WoodcuttingAction",
                "FlatExperience",
                999.0,
                "MelvorBase:Woodcutting",
                "Action",
            )],
        },
    );
    catalog.woodcutting_recipes.insert(
        "MelvorBase:OakTree".to_string(),
        WoodcuttingRecipe {
            id: "MelvorBase:OakTree".to_string(),
            display_name: "Oak Tree".to_string(),
            icon: String::new(),
            category: Some("MelvorBase:StandardTrees".to_string()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "MelvorBase:OakLog".to_string(),
                quantity: 1,
            },
            base_max_health: 6,
            random_products_per_hit: Vec::new(),
            random_products_per_cut: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    // Mastery Guild task: WoodcuttingDamageTree (10 total damage = 5 hits at 2 dmg/hit!)
    catalog.mastery_guild_tasks.insert(
        "MelvorBase:DmgTask".to_string(),
        MasteryGuildTask {
            id: "MelvorBase:DmgTask".to_string(),
            skill_id: Some("MelvorBase:Woodcutting".to_string()),
            category: "MelvorBase:Easy".to_string(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:WoodcuttingDamageTree",
                "Data": { "MaxProgress": 10 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    let mut profile = PlayerProfile::default();
    profile
        .shop_purchases
        .insert("MelvorBase:DoubleDmg".to_string(), 1);
    let loadout = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:ShortTreePot".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(1),
            enabled: true,
        }),
        ..SkillLoadout::default()
    };

    let mut cfg = default_cfg(StopCondition::Actions(2));
    cfg.progression_mode = ProgressionMode::FrozenSnapshot;
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(802);
    let out = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &SkillActionTarget::Woodcutting {
            recipe_id: "MelvorBase:OakTree".to_string(),
        },
        &cfg,
        &mut rng,
    );
    // Tree 1 with potion: max_health = 6 - 2 = 4 -> 2 hits (4 dmg), potion depletes on cut!
    // Tree 2 MUST reset tree_hp AFTER stats rebuild -> max_health = 6 -> 3 hits (6 dmg)!
    // Total hits = 5, total damage = 10 -> Mastery Guild hint "MelvorBase:DmgTask" must be 10/10!
    assert_eq!(out.actions_completed, 2);
    assert_eq!(
        out.sub_actions_performed, 5,
        "Tree 2 must reset to unbuffed max_health=6 (3 hits) after Tree 1 potion depletion"
    );
    // Non-matching overgrowth (Bushes) must NOT grant +999 XP!
    let wc_xp = out
        .xp_gained
        .get("MelvorBase:Woodcutting")
        .copied()
        .unwrap_or(0.0);
    assert!(
        (wc_xp - 20.0).abs() < 1e-6,
        "wrong-category overgrowth must not apply; got XP {wc_xp}"
    );
    let dmg_hint = out
        .mastery_guild_hints
        .iter()
        .find(|h| h.task_id == "MelvorBase:DmgTask")
        .expect("WoodcuttingDamageTree hint");
    assert_eq!(
        dmg_hint.achieved_amount, 10,
        "WoodcuttingDamageTree hint must track woodcutting_damage_dealt (10), not hit count (5)"
    );
    assert_eq!(dmg_hint.target_amount, 10);
}

#[test]
fn test_wave_b_artisan_cooking_item_context_steps_reset_and_goal_category() {
    let mut catalog = GameCatalog::default();
    for id in [
        "MelvorBase:Ore",
        "MelvorBase:MainBar",
        "MelvorBase:SideScrap",
        "MelvorBase:RawSteak",
        "MelvorBase:CookedSteak",
        "MelvorBase:Gravy",
    ] {
        catalog.items.insert(id.to_string(), make_item(id, id, 5));
    }
    // Item-scoped FlatProductQuantity (+3 ONLY on MainBar, +2 ONLY on CookedSteak)
    catalog.shop_purchases.insert(
        "MelvorBase:ItemScopedQty".to_string(),
        wave_b_shop(
            "MelvorBase:ItemScopedQty",
            vec![
                ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:ArtisanAction".to_string(),
                        name: "FlatProductQuantity".to_string(),
                    },
                    value: 3.0,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Smithing", "Component": "Action" },
                        "Item": "MelvorBase:MainBar"
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
                ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:CookingAction".to_string(),
                        name: "FlatProductQuantity".to_string(),
                    },
                    value: 2.0,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Cooking", "Component": "Action" },
                        "Item": "MelvorBase:CookedSteak"
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
            ],
        ),
    );
    // Potion giving -2 FlatSteps on Smithing, consumes on GlobalActionPerformed (IsSubAction: false)
    catalog.toolbelt_slots.insert(
        "MelvorBase:SmithPotSlot".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:SmithPotSlot".to_string(),
            display_name: "Smith Pot".to_string(),
            skill_id: Some("MelvorBase:Smithing".to_string()),
            fits_type: "MelvorBase:SmithPot".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    catalog.items.insert(
        "MelvorBase:StepPot".to_string(),
        toolbelt_item(
            "MelvorBase:StepPot",
            "Step Pot",
            "MelvorBase:SmithPotSlot",
            vec![comp_mod(
                "MelvorBase:ArtisanAction",
                "FlatSteps",
                -2.0,
                "MelvorBase:Smithing",
                "Action",
            )],
            true,
            vec![TypedData {
                kind: "MelvorBase:GlobalActionPerformed".to_string(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:EventBus", "Component": "Bus" },
                    "IsSubAction": false
                }),
            }],
        ),
    );
    catalog.artisan_recipes.insert(
        "MelvorBase:ForgeBar".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:ForgeBar".to_string(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: "Forge Bar".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            steps: 4,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Ore".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            products: vec![
                ChanceItemQty {
                    item_id: "MelvorBase:MainBar".to_string(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                },
                ChanceItemQty {
                    item_id: "MelvorBase:SideScrap".to_string(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                },
            ],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: vec!["MelvorBase:SmithingBars".to_string()],
        },
    );
    catalog.cooking_recipes.insert(
        "MelvorBase:CookSteak".to_string(),
        CookingRecipe {
            id: "MelvorBase:CookSteak".to_string(),
            display_name: "Cook Steak".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            difficulty: 1.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:RawSteak".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            products: vec![
                ChanceItemQty {
                    item_id: "MelvorBase:CookedSteak".to_string(),
                    quantity: 1,
                    chance: 0.5,
                    is_collectable: false,
                },
                ChanceItemQty {
                    item_id: "MelvorBase:Gravy".to_string(),
                    quantity: 1,
                    chance: 0.5,
                    is_collectable: false,
                },
            ],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.mastery_guild_tasks.insert(
        "MelvorBase:GoalCatTask".to_string(),
        MasteryGuildTask {
            id: "MelvorBase:GoalCatTask".to_string(),
            skill_id: Some("MelvorBase:Smithing".to_string()),
            category: "MelvorBase:Easy".to_string(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ArtisanCreateRecipeGoalCategory",
                "Data": { "GoalCategory": "MelvorBase:SmithingBars", "MaxProgress": 8 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Cooking", 99);
    profile
        .shop_purchases
        .insert("MelvorBase:ItemScopedQty".to_string(), 1);
    let smith_ld = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:StepPot".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(1),
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    let mut cfg = default_cfg(StopCondition::Actions(2));
    cfg.progression_mode = ProgressionMode::FrozenSnapshot;
    cfg.enforce_ingredient_stock = false;

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(803);
    let smith_out = simulate_skill_trial(
        &catalog,
        &profile,
        &smith_ld,
        &SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Smithing".to_string(),
            recipe_id: "MelvorBase:ForgeBar".to_string(),
            alternative_reward_mode_id: None,
        },
        &cfg,
        &mut rng,
    );
    // Craft 1: steps = 4 - 2 = 2 (potion depletes). Craft 2: resets after stats rebuild -> steps = 4. Total = 6!
    assert_eq!(smith_out.sub_actions_performed, 6);
    // Per-product Item context: MainBar gets +3 -> 4/craft (8 total), SideScrap gets 1/craft (2 total)!
    assert_eq!(
        smith_out.items_produced.get("MelvorBase:MainBar").copied(),
        Some(8)
    );
    assert_eq!(
        smith_out
            .items_produced
            .get("MelvorBase:SideScrap")
            .copied(),
        Some(2)
    );
    // Mastery Guild GoalCategory hint: total primary output = 8 + 2 = 10 >= 8!
    let goal_hint = smith_out
        .mastery_guild_hints
        .iter()
        .find(|h| h.task_id == "MelvorBase:GoalCatTask")
        .expect("ArtisanCreateRecipeGoalCategory hint");
    assert_eq!(goal_hint.achieved_amount, 10);
    assert_eq!(goal_hint.target_amount, 8);

    // Cooking per-product Item context: CookedSteak gets +2 -> 3/proc, Gravy gets 1/proc!
    let mut cook_cfg = cfg.clone();
    cook_cfg.stop_condition = StopCondition::Actions(40);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(804);
    let cook_out = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Cooking {
            recipe_id: "MelvorBase:CookSteak".to_string(),
        },
        &cook_cfg,
        &mut rng,
    );
    let steak = cook_out
        .items_produced
        .get("MelvorBase:CookedSteak")
        .copied()
        .unwrap_or(0);
    let gravy = cook_out
        .items_produced
        .get("MelvorBase:Gravy")
        .copied()
        .unwrap_or(0);
    assert!(
        steak > 0 && gravy > 0,
        "expected both CookedSteak and Gravy"
    );
    assert_eq!(
        steak % 3,
        0,
        "CookedSteak must produce 3 per proc (got {steak})"
    );
    assert_eq!(
        steak / 3 + gravy,
        40,
        "CookedSteak (3/proc) + Gravy (1/proc) must total 40 cooking completions"
    );
}

#[test]
fn test_wave_b_agility_shortcut_skip_chance_and_fatal_obstacle_event_order() {
    let mut catalog = GameCatalog::default();
    catalog.agility_techniques.insert(
        "MelvorBase:TestClimb".to_string(),
        AgilityTechnique {
            id: "MelvorBase:TestClimb".to_string(),
            display_name: "Test Climb".to_string(),
            icon: String::new(),
            level_cap: 50,
            unlock_requirements: Vec::new(),
            difficulty_met_bonuses: Vec::new(),
            training_location: None,
        },
    );
    let mk_obs = |id: &str, tech: Option<&str>, dmg: f64, is_trap: bool| AgilityObstacle {
        id: id.to_string(),
        display_name: id.to_string(),
        icon: String::new(),
        base_interval: 1000.0,
        technique: tech.map(str::to_string),
        difficulty: 1.0,
        damage: dmg,
        is_trap,
        shortcut_costs: None,
        shortcut_requirements: Vec::new(),
    };
    catalog.agility_obstacles.insert(
        "MelvorBase:Obs1".to_string(),
        mk_obs("MelvorBase:Obs1", Some("MelvorBase:TestClimb"), 0.0, false),
    );
    catalog.agility_obstacles.insert(
        "MelvorBase:Obs2".to_string(),
        mk_obs("MelvorBase:Obs2", Some("MelvorBase:TestClimb"), 0.0, false),
    );
    catalog.agility_obstacles.insert(
        "MelvorBase:Obs3".to_string(),
        mk_obs("MelvorBase:Obs3", Some("MelvorBase:TestClimb"), 0.0, false),
    );
    catalog.agility_obstacles.insert(
        "MelvorBase:FatalObs".to_string(),
        mk_obs("MelvorBase:FatalObs", None, 500.0, true),
    );

    catalog.agility_course_paths.insert(
        "MelvorBase:ShortPath".to_string(),
        AgilityCoursePath {
            id: "MelvorBase:ShortPath".to_string(),
            display_name: "Short Path".to_string(),
            obstacles: vec![
                "MelvorBase:Obs1".to_string(),
                "MelvorBase:Obs2".to_string(),
                "MelvorBase:Obs3".to_string(),
            ],
            base_experience: 10.0,
            base_technique_experience: 0.0,
            random_obstacle_products: Vec::new(),
        },
    );
    catalog.agility_course_paths.insert(
        "MelvorBase:FatalPath".to_string(),
        AgilityCoursePath {
            id: "MelvorBase:FatalPath".to_string(),
            display_name: "Fatal Path".to_string(),
            obstacles: vec!["MelvorBase:FatalObs".to_string()],
            base_experience: 10.0,
            base_technique_experience: 0.0,
            random_obstacle_products: Vec::new(),
        },
    );
    catalog.agility_courses.insert(
        "MelvorBase:TestCourse".to_string(),
        AgilityCourse {
            id: "MelvorBase:TestCourse".to_string(),
            display_name: "Test Course".to_string(),
            icon: String::new(),
            location: "MelvorBase:Hills".to_string(),
            paths: vec![
                "MelvorBase:ShortPath".to_string(),
                "MelvorBase:FatalPath".to_string(),
            ],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: Vec::new(),
            gives_technique_xp: false,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // 100% SkipObstacleChance -> shortcutted Obs1 completes instantly and rolls skip on Obs2 (skipped!),
    // then Obs3 MUST still run (no chained skip after skipped Obs2 -> 1000ms per lap!)
    catalog.shop_purchases.insert(
        "MelvorBase:Skip100".to_string(),
        wave_b_shop(
            "MelvorBase:Skip100",
            vec![comp_mod(
                "MelvorBase:Agility",
                "SkipObstacleChance",
                1.0,
                "MelvorBase:Agility",
                "Action",
            )],
        ),
    );
    // Potion consuming on AgilityObstacleAttempted
    catalog.toolbelt_slots.insert(
        "MelvorBase:AgiPotSlot".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:AgiPotSlot".to_string(),
            display_name: "Agi Pot".to_string(),
            skill_id: Some("MelvorBase:Agility".to_string()),
            fits_type: "MelvorBase:AgiPot".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    catalog.items.insert(
        "MelvorBase:AgiAttemptPot".to_string(),
        toolbelt_item(
            "MelvorBase:AgiAttemptPot",
            "Agi Attempt Pot",
            "MelvorBase:AgiPotSlot",
            Vec::new(),
            true,
            vec![TypedData {
                kind: "MelvorBase:AgilityObstacleAttempted".to_string(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:Agility", "Component": "Action" }
                }),
            }],
        ),
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Agility", 50);
    profile.set_skill_level("MelvorBase:Hitpoints", 10);
    profile.agility_techniques.insert(
        "MelvorBase:TestClimb".to_string(),
        AgilityTechniqueProgress { level: 50, xp: 0.0 },
    );
    profile
        .shop_purchases
        .insert("MelvorBase:Skip100".to_string(), 1);
    profile
        .agility_shortcuts
        .insert("MelvorBase:Obs1".to_string());

    // (a) Shortcutted Obs1 -> rolls SkipObstacleChance on Obs2 -> skips Obs2 -> executes Obs3 (1.0s/lap!)
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(805);
    let out_short = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Agility {
            course_id: "MelvorBase:TestCourse".to_string(),
            path_id: "MelvorBase:ShortPath".to_string(),
        },
        &default_cfg(StopCondition::Actions(5)),
        &mut rng,
    );
    assert_eq!(out_short.actions_completed, 5);
    let elapsed_secs = out_short.elapsed_hours * 3600.0;
    assert!(
        (elapsed_secs - 5.0).abs() < 1e-6,
        "Obs1 shortcut -> Obs2 skipped (no chain skip on Obs3) => 1.0s/lap * 5 = 5.0s; got {elapsed_secs}s"
    );

    // (b) Fatal obstacle hit must still emit AgilityObstacleAttempted (consuming 1 potion) before PlayerDied!
    let mut fatal_profile = PlayerProfile::default();
    fatal_profile.set_skill_level("MelvorBase:Agility", 1);
    fatal_profile.set_skill_level("MelvorBase:Hitpoints", 10);
    let fatal_ld = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new(
            "MelvorBase:AgiAttemptPot",
            DepletionMode::Infinite,
        )),
        ..SkillLoadout::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(806);
    let out_fatal = simulate_skill_trial(
        &catalog,
        &fatal_profile,
        &fatal_ld,
        &SkillActionTarget::Agility {
            course_id: "MelvorBase:TestCourse".to_string(),
            path_id: "MelvorBase:FatalPath".to_string(),
        },
        &default_cfg(StopCondition::Actions(5)),
        &mut rng,
    );
    assert_eq!(out_fatal.deaths, 1);
    assert_eq!(out_fatal.stop_reason, StopReason::PlayerDied);
    assert_eq!(
        out_fatal
            .consumables_consumed
            .get("MelvorBase:AgiAttemptPot")
            .copied(),
        Some(1),
        "fatal Agility obstacle must emit AgilityObstacleAttempted before stopping on death"
    );
}

#[test]
fn test_wave_b_hunting_dynamic_trapless_sync() {
    let mut catalog = GameCatalog::default();
    let mut snare = make_item("MelvorBase:SyncSnare", "Sync Snare", 5);
    snare.capabilities.hunting_trap = Some(HuntingTrapCapability {
        trap_type: "MelvorBase:Snare".to_string(),
        trap_bonuses: vec![comp_mod(
            "MelvorBase:HuntingAction",
            "PercentTrappingInterval",
            -0.50,
            "MelvorBase:Hunting",
            "Action",
        )],
        fail_bonuses: Vec::new(),
    });
    catalog.items.insert(snare.id.clone(), snare);
    catalog.items.insert(
        "MelvorBase:Pelt".to_string(),
        make_item("MelvorBase:Pelt", "Pelt", 10),
    );
    catalog.hunting_locations.insert(
        "MelvorBase:SyncWoods".to_string(),
        HuntingLocation {
            id: "MelvorBase:SyncWoods".to_string(),
            display_name: "Sync Woods".to_string(),
            icon: String::new(),
            base_survey_interval: 1000.0,
            base_surveying_experience: 0.0,
            base_insights_chance: 0.0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.hunting_animals.insert(
        "MelvorBase:SyncFox".to_string(),
        HuntingAnimal {
            id: "MelvorBase:SyncFox".to_string(),
            display_name: "Sync Fox".to_string(),
            icon: String::new(),
            location: "MelvorBase:SyncWoods".to_string(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: Vec::new(),
            trap_type: Some("MelvorBase:Snare".to_string()),
            base_experience: 150.0, // levels up Hunting from 1 -> 2+ on first catch!
            log_to_journal: false,
            base_journal_tracking_experience: 0.0,
            base_journal_trapping_experience: 0.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.0,
            base_max_track_interval: 1000.0,
            base_min_trap_interval: 2000.0,
            base_max_trap_interval: 2000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:Pelt".to_string(),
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
                "PercentTrappingInterval",
                1.0, // would double trap interval to 4000ms if stats.rs desynced!
                "MelvorBase:Hunting",
                "Action",
            )],
            trapless_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Hunting".to_string(),
                    level: 2,
                },
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hunting", 1);
    let loadout = SkillLoadout {
        trap: Some(ConsumableSlotConfig::new(
            "MelvorBase:SyncSnare",
            DepletionMode::Infinite,
        )),
        trapless_enabled: true, // requested trapless, but Lv 1 < Lv 2 -> auto-disabled at startup!
        ..SkillLoadout::default()
    };

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(807);
    let out = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &SkillActionTarget::Hunting {
            animal_id: "MelvorBase:SyncFox".to_string(),
        },
        &default_cfg(StopCondition::Actions(5)),
        &mut rng,
    );
    // Every catch: 1s survey + 1s track + 2s*(1-0.5)=1s trap = 3.0s/catch -> 5 catches = 15.0s, 5 traps consumed!
    // (If stats.rs had flipped to trapless mid-run at Lv 2 while hunting.rs kept consuming traps,
    // trap interval would jump to 4s -> 27.0s!)
    assert_eq!(out.actions_completed, 5);
    assert_eq!(
        out.consumables_consumed
            .get("MelvorBase:SyncSnare")
            .copied(),
        Some(5)
    );
    let elapsed_secs = out.elapsed_hours * 3600.0;
    assert!(
        (elapsed_secs - 15.0).abs() < 1e-6,
        "hunting.rs and stats.rs must remain synchronized on trap mode after mid-run level-up; got {elapsed_secs}s"
    );
}

#[test]
fn test_wave_b_astrology_can_occur_slot_and_non_meta_counting() {
    let mut catalog = GameCatalog::default();
    catalog.items.insert(
        "MelvorBase:Dust".to_string(),
        make_item("MelvorBase:Dust", "Dust", 5),
    );
    catalog.astrology_item_events.insert(
        "MelvorBase:DustEv".to_string(),
        AstrologyItemEvent {
            id: "MelvorBase:DustEv".to_string(),
            display_name: "Dust Ev".to_string(),
            icon: String::new(),
            event_type: "MelvorBase:Item".to_string(),
            chance: 1.0,
            item_id: "MelvorBase:Dust".to_string(),
            base_quantity: 1,
            level_scaling_quantity: 0.0,
            requirements: Vec::new(),
        },
    );
    catalog.astrology_table_events.insert(
        "MelvorBase:MetaTable".to_string(),
        AstrologyTableEvent {
            id: "MelvorBase:MetaTable".to_string(),
            display_name: "Meta Table".to_string(),
            icon: String::new(),
            event_type: "MelvorBase:Table".to_string(),
            chance: 1.0,
            events: vec![WeightedEventRef {
                event_id: "MelvorBase:DustEv".to_string(),
                weight: 1.0,
            }],
            requirements: Vec::new(),
        },
    );
    catalog.astrology_bonuses_events.insert(
        "MelvorBase:BonusEv".to_string(),
        AstrologyBonusesEvent {
            id: "MelvorBase:BonusEv".to_string(),
            display_name: "Bonus Ev".to_string(),
            icon: String::new(),
            event_type: "MelvorBase:Bonuses".to_string(),
            chance: 1.0,
            charges: 3,
            consumes_on: vec![TypedData {
                kind: "MelvorBase:GlobalActionPerformed".to_string(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:EventBus", "Component": "Bus" },
                    "IsSubAction": false
                }),
            }],
            bonuses: None,
            requirements: Vec::new(),
        },
    );
    catalog.astrology_constellations.insert(
        "MelvorBase:SlotConst".to_string(),
        AstrologyConstellation {
            id: "MelvorBase:SlotConst".to_string(),
            display_name: "Slot Const".to_string(),
            icon: String::new(),
            base_experience: 10.0,
            base_interval: 1000.0,
            base_knowledge: 0.0,
            minor_node_unlock_knowledge: Vec::new(),
            minor_nodes: Vec::new(),
            minor_nodes_per_major_node: 0,
            major_nodes: Vec::new(),
            star_nodes: Vec::new(),
            events: vec![
                "MelvorBase:MetaTable".to_string(),
                "MelvorBase:BonusEv".to_string(),
            ],
            entities: Vec::new(),
            per_minor_node_bonuses: None,
            requirements: Vec::new(),
            secondary_requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );

    // (a) Pre-existing UNACTIVATED bonus event with charges_left > 0 occupies the single slot ->
    //     CanOccur == false for all 10 actions (0 new BonusEv rolls!), and MetaTable is never counted!
    let prof_unact = PlayerProfile {
        active_astrology_bonus_event: Some(ActiveAstrologyBonusEvent {
            event_id: "MelvorBase:BonusEv".to_string(),
            charges_left: 3,
            is_activated: false,
        }),
        ..PlayerProfile::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(808);
    let out_unact = simulate_skill_trial(
        &catalog,
        &prof_unact,
        &SkillLoadout::default(),
        &SkillActionTarget::Astrology {
            constellation_id: "MelvorBase:SlotConst".to_string(),
        },
        &default_cfg(StopCondition::Actions(10)),
        &mut rng,
    );
    assert_eq!(
        out_unact.astrology_bonus_events_rolled.len(),
        0,
        "unactivated existing bonus event must block CanOccur"
    );
    assert_eq!(
        out_unact
            .astrology_events_triggered
            .get("MelvorBase:MetaTable")
            .copied()
            .unwrap_or(0),
        0,
        "IsMeta AstrologyTableEvent must not be counted in astrology_events_triggered"
    );
    assert_eq!(
        out_unact
            .astrology_events_triggered
            .get("MelvorBase:DustEv")
            .copied(),
        Some(10),
        "resolved non-meta child event must be counted"
    );

    // (b) Pre-existing ACTIVATED bonus event with charges_left = 2 drains to 0 on action 2 ->
    //     slot becomes free -> action 3 rolls 1 new BonusEv, which occupies the slot for actions 4..=10!
    let prof_act = PlayerProfile {
        active_astrology_bonus_event: Some(ActiveAstrologyBonusEvent {
            event_id: "MelvorBase:BonusEv".to_string(),
            charges_left: 2,
            is_activated: true,
        }),
        ..PlayerProfile::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(809);
    let out_act = simulate_skill_trial(
        &catalog,
        &prof_act,
        &SkillLoadout::default(),
        &SkillActionTarget::Astrology {
            constellation_id: "MelvorBase:SlotConst".to_string(),
        },
        &default_cfg(StopCondition::Actions(10)),
        &mut rng,
    );
    assert_eq!(
        out_act.astrology_bonus_events_rolled.len(),
        1,
        "draining active bonus event must free the slot for exactly 1 new roll"
    );
    assert_eq!(
        out_act
            .astrology_events_triggered
            .get("MelvorBase:BonusEv")
            .copied(),
        Some(1)
    );
}

#[test]
fn step2_skill_fixes_journal_surveying_agility_toolbelt_and_herblore() {
    use mi2_data::requirements::{Requirement, RequirementKind};
    use mi2_data::{
        AgilityCourse, AgilityCoursePath, AgilityObstacle, HerbloreRecipe, HuntingAnimal,
        HuntingLocation, ToolbeltSlot,
    };

    // 1. HuntingJournalLevel terminates in FrozenSnapshot, rejects > cap, and Surveying awards XP.
    let mut h_cat = GameCatalog::default();
    h_cat.hunting_locations.insert(
        "loc:Survey".into(),
        HuntingLocation {
            id: "loc:Survey".into(),
            display_name: "Survey".into(),
            icon: String::new(),
            base_survey_interval: 1000.0,
            base_surveying_experience: 5.0,
            base_insights_chance: 0.0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    h_cat.hunting_animals.insert(
        "ani:Fox".into(),
        HuntingAnimal {
            id: "ani:Fox".into(),
            display_name: "Fox".into(),
            icon: String::new(),
            location: "loc:Survey".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: None,
            base_experience: 10.0,
            log_to_journal: true,
            base_journal_tracking_experience: 0.0,
            base_journal_trapping_experience: 30.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.0,
            base_max_track_interval: 1000.0,
            base_min_trap_interval: 1000.0,
            base_max_trap_interval: 1000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: false,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut h_prof = PlayerProfile::default();
    h_prof.set_skill_level("MelvorBase:Hunting", 1);
    let mut frozen_cfg = default_cfg(StopCondition::HuntingJournalLevel(2));
    frozen_cfg.progression_mode = ProgressionMode::FrozenSnapshot;
    let h_out = simulate_skill_trial(
        &h_cat,
        &h_prof,
        &SkillLoadout::default(),
        &SkillActionTarget::Hunting {
            animal_id: "ani:Fox".into(),
        },
        &frozen_cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(1),
    );
    assert_eq!(h_out.stop_reason, StopReason::ActionsReached);
    assert!(
        h_out.elapsed_hours < 1.0,
        "FrozenSnapshot HuntingJournalLevel(2) must stop quickly"
    );
    assert!(
        h_out
            .xp_gained
            .get("MelvorBase:Hunting")
            .copied()
            .unwrap_or(0.0)
            >= 15.0,
        "Surveying must add +5 XP on top of trapping +10 XP, got {:?}",
        h_out.xp_gained
    );

    let inv_out = simulate_skill_trial(
        &h_cat,
        &h_prof,
        &SkillLoadout::default(),
        &SkillActionTarget::Hunting {
            animal_id: "ani:Fox".into(),
        },
        &default_cfg(StopCondition::HuntingJournalLevel(26)),
        &mut Xoshiro256PlusPlus::seed_from_u64(1),
    );
    assert_eq!(inv_out.stop_reason, StopReason::InvalidTarget);

    // 2. Multi-reward Agility obstacle breaks on first matching slice so ItemA is obtainable,
    //    and shortcut/skip consumable depletion refreshes AgilityCache before Obstacle 1 runs.
    let mut a_cat = GameCatalog::default();
    for id in ["i:A", "i:B"] {
        a_cat.items.insert(id.into(), make_item(id, id, 1));
    }
    let mut ag_pot = make_item("pot:AgSpeed", "Ag Speed Potion", 1);
    ag_pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:AgilityPotion".into(),
        requirements: vec![],
        bonuses: Some(ModifierBundle {
            component: vec![comp_mod(
                "MelvorBase:AgilityAction",
                "PercentInterval",
                -0.5,
                "MelvorBase:Agility",
                "Action",
            )],
            ..Default::default()
        }),
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:AgilityObstacleAttempted".into(),
            data: json!({
                "Component": { "Entity": "MelvorBase:Agility", "Component": "Action" }
            }),
        }],
    });
    a_cat.items.insert(ag_pot.id.clone(), ag_pot);
    a_cat.agility_obstacles.insert(
        "obs:1".into(),
        AgilityObstacle {
            id: "obs:1".into(),
            display_name: "Obs 1".into(),
            icon: String::new(),
            base_interval: 1000.0,
            technique: None,
            difficulty: 0.0,
            damage: 0.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: vec![],
        },
    );
    a_cat.agility_obstacles.insert(
        "obs:2".into(),
        AgilityObstacle {
            id: "obs:2".into(),
            display_name: "Obs 2".into(),
            icon: String::new(),
            base_interval: 2000.0,
            technique: None,
            difficulty: 0.0,
            damage: 0.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: vec![],
        },
    );
    a_cat.agility_course_paths.insert(
        "path:1".into(),
        AgilityCoursePath {
            id: "path:1".into(),
            display_name: "Path".into(),
            obstacles: vec!["obs:1".into()],
            base_experience: 1.0,
            base_technique_experience: 0.0,
            random_obstacle_products: vec![
                ChanceItemQty {
                    item_id: "i:A".into(),
                    quantity: 1,
                    chance: 0.25,
                    is_collectable: false,
                },
                ChanceItemQty {
                    item_id: "i:B".into(),
                    quantity: 1,
                    chance: 0.25,
                    is_collectable: false,
                },
            ],
        },
    );
    a_cat.agility_course_paths.insert(
        "path:Shortcut".into(),
        AgilityCoursePath {
            id: "path:Shortcut".into(),
            display_name: "Shortcut Path".into(),
            obstacles: vec!["obs:1".into(), "obs:2".into()],
            base_experience: 1.0,
            base_technique_experience: 0.0,
            random_obstacle_products: vec![],
        },
    );
    a_cat.agility_courses.insert(
        "course:1".into(),
        AgilityCourse {
            id: "course:1".into(),
            display_name: "Course".into(),
            icon: String::new(),
            location: String::new(),
            paths: vec!["path:1".into(), "path:Shortcut".into()],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: vec![],
            gives_technique_xp: false,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut a_prof = PlayerProfile::default();
    a_prof.set_skill_level("MelvorBase:Agility", 99);
    let a_out = simulate_skill_trial(
        &a_cat,
        &a_prof,
        &SkillLoadout::default(),
        &SkillActionTarget::Agility {
            course_id: "course:1".into(),
            path_id: "path:1".into(),
        },
        &default_cfg(StopCondition::Actions(200)),
        &mut Xoshiro256PlusPlus::seed_from_u64(42),
    );
    assert!(
        a_out.total_produced("i:A") > 0,
        "non-final Agility obstacle reward i:A must be obtainable after adding break;"
    );

    // Shortcut obs:1 consumes the 1-charge speed potion; obs:2 must run at unbuffed 2.0s, not 1.0s.
    a_prof.agility_shortcuts.insert("obs:1".into());
    a_prof.owned_pool.set_bank_quantity("pot:AgSpeed", 1);
    let a_lo = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new(
            "pot:AgSpeed",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    let sc_out = simulate_skill_trial(
        &a_cat,
        &a_prof,
        &a_lo,
        &SkillActionTarget::Agility {
            course_id: "course:1".into(),
            path_id: "path:Shortcut".into(),
        },
        &default_cfg(StopCondition::Actions(1)),
        &mut Xoshiro256PlusPlus::seed_from_u64(7),
    );
    assert_eq!(
        sc_out
            .consumables_consumed
            .get("pot:AgSpeed")
            .copied()
            .unwrap_or(0),
        1
    );
    assert!(
        (sc_out.elapsed_hours * 3600.0 - 2.0).abs() < 0.05,
        "obs:2 must run at refreshed unbuffed 2.0s after shortcut obs:1 depleted potion, got {:.3}s",
        sc_out.elapsed_hours * 3600.0
    );

    // 3. Locked ToolbeltSlot potion must not drain charges.
    let mut tb_cat = GameCatalog::default();
    let mut pot = make_item("pot:Locked", "Locked Potion", 1);
    pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:Potion".into(),
        requirements: vec![],
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:GlobalActionPerformed".into(),
            data: json!({}),
        }],
    });
    tb_cat.items.insert(pot.id.clone(), pot);
    tb_cat.toolbelt_slots.insert(
        "MelvorBase:MiningPotion".into(),
        ToolbeltSlot {
            id: "MelvorBase:MiningPotion".into(),
            display_name: "Mining Potion".into(),
            fits_type: "MelvorBase:Potion".into(),
            skill_id: Some("MelvorBase:Mining".into()),
            unlock_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Mining".into(),
                    level: 50,
                },
            }],
        },
    );
    tb_cat.mining_recipes.insert(
        "g:Ore".into(),
        MiningRecipe {
            id: "g:Ore".into(),
            display_name: "Ore".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 1.0,
            base_interval: 1000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "i:Ore".into(),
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
    tb_cat
        .items
        .insert("i:Ore".into(), make_item("i:Ore", "Ore", 1));
    let mut tb_prof = PlayerProfile::default();
    tb_prof.set_skill_level("MelvorBase:Mining", 1);
    tb_prof.owned_pool.set_bank_quantity("pot:Locked", 10);
    let tb_lo = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new(
            "pot:Locked",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    let tb_out = simulate_skill_trial(
        &tb_cat,
        &tb_prof,
        &tb_lo,
        &SkillActionTarget::Mining {
            recipe_id: "g:Ore".into(),
        },
        &default_cfg(StopCondition::Actions(5)),
        &mut Xoshiro256PlusPlus::seed_from_u64(7),
    );
    assert_eq!(
        tb_out
            .consumables_consumed
            .get("pot:Locked")
            .copied()
            .unwrap_or(0),
        0,
        "locked ToolbeltSlot potion must not drain charges"
    );

    // 4. Herblore records preserved_cost_peaks during Preparing/Heating/Stirring before Bottling.
    let mut hb_cat = GameCatalog::default();
    hb_cat
        .items
        .insert("i:Herb".into(), make_item("i:Herb", "Herb", 1));
    hb_cat
        .items
        .insert("i:P".into(), make_item("i:P", "Potion", 1));
    hb_cat.herblore_recipes.insert(
        "hb:1".into(),
        HerbloreRecipe {
            id: "hb:1".into(),
            display_name: "P".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 1.0,
            base_preparing_interval: 3000.0,
            base_heating_interval: 3000.0,
            base_stirring_interval: 3000.0,
            base_bottling_interval: 2100.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "i:Herb".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "i:P".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut hb_prof = PlayerProfile::default();
    hb_prof.set_skill_level("MelvorBase:Herblore", 1);
    let hb_out = simulate_skill_trial(
        &hb_cat,
        &hb_prof,
        &SkillLoadout::default(),
        &SkillActionTarget::Herblore {
            recipe_id: "hb:1".into(),
        },
        &default_cfg(StopCondition::DurationHours(5.0 / 3600.0)),
        &mut Xoshiro256PlusPlus::seed_from_u64(9),
    );
    assert!(
        hb_out
            .preserved_cost_peaks
            .get("i:Herb")
            .copied()
            .unwrap_or(0)
            >= 1,
        "Herblore Preparing/Heating/Stirring must record cost peaks, got {:?}",
        hb_out.preserved_cost_peaks
    );
}
