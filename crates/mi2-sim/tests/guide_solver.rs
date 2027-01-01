//! End-to-end integration tests for the tailored multi-skill Leveling Guide engine.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::PlayerProfile;
use mi2_data::{
    ArtisanRecipe, ChanceItemQty, ComponentModifier, CostBundle, Currency, CurrencyQty,
    GameCatalog, Item, ItemCapabilities, ItemQty, MiningRecipe, ModifierBundle, ShopProvides,
    ShopPurchase, Skill, StatKey, ToolbeltCapability, ToolbeltSlot,
};
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::runner::{SimJobToken, SimRunner};

const GOLD: &str = "MelvorBase:GoldPieces";
const MINING: &str = "MelvorBase:Mining";
const SMITHING: &str = "MelvorBase:Smithing";
const RUNECRAFTING: &str = "MelvorBase:Runecrafting";

fn basic_item(id: &str, name: &str, sell_gp: i64) -> Item {
    Item {
        id: id.into(),
        display_name: name.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: GOLD.into(),
            quantity: sell_gp,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: vec![],
        ignore_completion: false,
    }
}

fn build_mining_smithing_rc_catalog() -> GameCatalog {
    let mut c = GameCatalog::default();
    c.currencies.insert(
        GOLD.into(),
        Currency {
            id: GOLD.into(),
            display_name: "Gold Pieces".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    for (id, name) in [
        (MINING, "Mining"),
        (SMITHING, "Smithing"),
        (RUNECRAFTING, "Runecrafting"),
    ] {
        c.skills.insert(
            id.into(),
            Skill {
                id: id.into(),
                display_name: name.into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
    }

    c.items.insert(
        "MelvorBase:Coal".into(),
        basic_item("MelvorBase:Coal", "Coal", 10),
    );
    c.items.insert(
        "MelvorBase:RuneEssence".into(),
        basic_item("MelvorBase:RuneEssence", "Rune Essence", 2),
    );
    c.items.insert(
        "MelvorBase:SteelBar".into(),
        basic_item("MelvorBase:SteelBar", "Steel Bar", 50),
    );
    c.items.insert(
        "MelvorBase:AirRune".into(),
        basic_item("MelvorBase:AirRune", "Air Rune", 5),
    );
    c.items.insert(
        "MelvorBase:RareRelic".into(),
        basic_item("MelvorBase:RareRelic", "Rare Relic", 50_000),
    );

    // Mining toolbelt slot + Essence Imbued Pickaxe granting EssenceItemChance!
    c.toolbelt_slots.insert(
        "MelvorBase:MiningTool".into(),
        ToolbeltSlot {
            id: "MelvorBase:MiningTool".into(),
            display_name: "Mining Tool".into(),
            skill_id: Some(MINING.into()),
            fits_type: "MelvorBase:MiningTool".into(),
            unlock_requirements: vec![],
        },
    );
    let mut ess_pick = basic_item(
        "MelvorBase:EssenceImbuedPickaxe",
        "Essence Imbued Pickaxe",
        100,
    );
    ess_pick.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:MiningTool".into(),
        requirements: vec![],
        bonuses: Some(ModifierBundle {
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:MiningAction".into(),
                    name: "EssenceItemChance".into(),
                },
                value: 1.0,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }),
        can_equip_quantity: false,
        consumes_on: vec![],
    });
    c.items.insert(ess_pick.id.clone(), ess_pick);

    c.mining_essence_items.push("MelvorBase:RuneEssence".into());

    // Mining recipes: Coal (gives Coal + Essence when Essence Pickaxe equipped) and standalone Essence
    c.mining_recipes.insert(
        "MelvorBase:Coal".into(),
        MiningRecipe {
            id: "MelvorBase:Coal".into(),
            display_name: "Coal".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 40.0,
            base_interval: 2000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:Coal".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: None,
            essence_item: Some("MelvorBase:RuneEssence".into()),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mining_recipes.insert(
        "MelvorBase:RuneEssence".into(),
        MiningRecipe {
            id: "MelvorBase:RuneEssence".into(),
            display_name: "Rune Essence".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 5.0,
            base_interval: 2500.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:RuneEssence".into(),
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

    // Smithing consumes Coal
    c.artisan_recipes.insert(
        "MelvorBase:SteelBar".into(),
        ArtisanRecipe {
            id: "MelvorBase:SteelBar".into(),
            skill_id: SMITHING.into(),
            display_name: "Steel Bar".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 60.0,
            base_interval: 2000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Coal".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:SteelBar".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: true,
            }],
            steps: 1,
            goal_categories: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Runecrafting consumes Rune Essence
    c.artisan_recipes.insert(
        "MelvorBase:AirRune".into(),
        ArtisanRecipe {
            id: "MelvorBase:AirRune".into(),
            skill_id: RUNECRAFTING.into(),
            display_name: "Air Rune".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 70.0,
            base_interval: 2000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:RuneEssence".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:AirRune".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: true,
            }],
            steps: 1,
            goal_categories: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Shop upgrade: Mining Speed boost (costs 200 GP, huge speedup!)
    c.shop_purchases.insert(
        "MelvorBase:SuperPickaxeHead".into(),
        ShopPurchase {
            id: "MelvorBase:SuperPickaxeHead".into(),
            display_name: "Super Pickaxe Head".into(),
            icon: String::new(),
            description: None,
            subcategory: "MelvorBase:Mining".into(),
            provides: ShopProvides {
                items: vec![],
                currencies: vec![],
                bonuses: Some(ModifierBundle {
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:MiningAction".into(),
                            name: "PercentInterval".into(),
                        },
                        value: -0.35,
                        local_context: None,
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    ..Default::default()
                }),
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 200,
                }],
            },
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.acquisition_index = AcquisitionIndex::build(&c);
    c
}

#[test]
fn guide_discovers_essence_pickaxe_synergy_and_shop_unlock_end_to_end() {
    let catalog = build_mining_smithing_rc_catalog();
    let mut profile = PlayerProfile::default();
    // Character owns Essence Imbued Pickaxe in bank (not yet equipped) and 500 GP + a Rare Relic.
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:EssenceImbuedPickaxe", 1);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:RareRelic", 5);
    profile.owned_pool.set_currency(GOLD, 500);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let req = PlannerRequest {
        profile,
        goal: Goal::Guide {
            targets: BTreeMap::from([
                (MINING.into(), 50),
                (SMITHING.into(), 50),
                (RUNECRAFTING.into(), 50),
            ]),
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            allow_sell_surplus: true,
            use_bank_stock: true,
        },
        max_upgrades: 6,
        setup_hours: 10.0,
        excluded_skills: BTreeSet::new(),
        deep: true,
    };

    let report = plan_route(&runner, &req, &SimJobToken::new()).expect("guide succeeds");
    let guide = report.guide.expect("guide report present");
    let fastest = guide.fastest.expect("fastest strategy present");

    assert!(!fastest.is_preview);
    assert!(fastest.total_hours > 0.0);
    assert!(fastest.route.trials >= 8);
    assert_eq!(fastest.route.completed, fastest.route.trials);
    assert!(fastest.what_to_do_next.is_some());

    // Must discover the profitable Super Pickaxe Head shop unlock!
    assert!(
        fastest
            .unlock_summary
            .iter()
            .any(|u| u.label.contains("Super Pickaxe Head")),
        "Expected Super Pickaxe Head shop unlock, got {:?}",
        fastest.unlock_summary
    );

    // Must use Essence Imbued Pickaxe on Coal so NO standalone Rune Essence mining is needed!
    assert!(
        fastest
            .route
            .steps
            .iter()
            .any(|s| s.step.label.contains("Coal")
                && s.step.outputs.contains_key("MelvorBase:RuneEssence")),
        "Expected Coal mining with Essence Imbued Pickaxe to output Rune Essence!"
    );
    // Supply buffer must be folded into the initial material step — never a separate step!
    assert!(
        !fastest
            .route
            .steps
            .iter()
            .any(|s| s.step.label.contains("(supply buffer)")),
        "Supply buffer must be built into the initial material step, not a separate step!"
    );
    for ps in &fastest.route.steps {
        for (iid, &req_qty) in &ps.required_outputs {
            let got = ps.step.outputs.get(iid).copied().unwrap_or(0);
            assert!(
                got > req_qty && req_qty > 0,
                "required_outputs[{iid}]={req_qty} must be strictly below buffered output {got}"
            );
        }
    }
    assert!(
        !fastest
            .route
            .steps
            .iter()
            .any(|s| s.step.activity_id == "MelvorBase:RuneEssence"),
        "Should not waste time mining standalone Rune Essence when Essence Pickaxe feeds Runecrafting!"
    );

    // Must NEVER liquidate starting bank Rare Relic!
    assert!(
        !fastest
            .route
            .steps
            .iter()
            .any(|s| s.step.activity_id == "sell:surplus"
                && s.step.inputs.contains_key("MelvorBase:RareRelic")),
        "Starting bank items must never be sold!"
    );

    // All three target skills must reach their exact target level (50) in validated Ledger replay!
    assert!(
        fastest.route.final_levels.get(MINING).copied().unwrap_or(1) >= 50,
        "Mining must reach exact target 50, got {:?}",
        fastest.route.final_levels.get(MINING)
    );
    assert!(
        fastest
            .route
            .final_levels
            .get(SMITHING)
            .copied()
            .unwrap_or(1)
            >= 50,
        "Smithing must reach exact target 50, got {:?}",
        fastest.route.final_levels.get(SMITHING)
    );
    assert!(
        fastest
            .route
            .final_levels
            .get(RUNECRAFTING)
            .copied()
            .unwrap_or(1)
            >= 50,
        "Runecrafting must reach exact target 50, got {:?}",
        fastest.route.final_levels.get(RUNECRAFTING)
    );
}

#[test]
fn guide_handles_already_complete_skills_gracefully() {
    let catalog = build_mining_smithing_rc_catalog();
    let mut profile = PlayerProfile::default();
    profile.set_skill_level(MINING, 50);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let req = PlannerRequest {
        profile,
        goal: Goal::Guide {
            targets: BTreeMap::from([(MINING.into(), 30)]),
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            allow_sell_surplus: true,
            use_bank_stock: true,
        },
        max_upgrades: 4,
        setup_hours: 10.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };

    let report = plan_route(&runner, &req, &SimJobToken::new()).expect("guide succeeds");
    let guide = report.guide.expect("guide report");
    assert!(guide.targets.is_empty());
    assert_eq!(guide.already_complete.get(MINING).copied(), Some(50));
    assert!(guide.fastest.is_none());
}

#[test]
fn guide_fails_honestly_when_ingredients_cannot_be_supplied() {
    let mut catalog = GameCatalog::default();
    catalog.currencies.insert(
        GOLD.into(),
        Currency {
            id: GOLD.into(),
            display_name: "Gold Pieces".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    catalog.skills.insert(
        SMITHING.into(),
        Skill {
            id: SMITHING.into(),
            display_name: "Smithing".into(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: vec![],
        },
    );
    catalog.items.insert(
        "MelvorBase:Unobtanium".into(),
        basic_item("MelvorBase:Unobtanium", "Unobtanium", 1),
    );
    catalog.items.insert(
        "MelvorBase:MythicBar".into(),
        basic_item("MelvorBase:MythicBar", "Mythic Bar", 10),
    );
    catalog.artisan_recipes.insert(
        "MelvorBase:MythicBar".into(),
        ArtisanRecipe {
            id: "MelvorBase:MythicBar".into(),
            skill_id: SMITHING.into(),
            display_name: "Mythic Bar".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 100.0,
            base_interval: 2000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Unobtanium".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:MythicBar".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: true,
            }],
            steps: 1,
            goal_categories: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    // Only 2 Unobtanium in bank: enough for ~200 XP (level 3), nowhere near level 30!
    let mut profile = PlayerProfile::default();
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Unobtanium", 2);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let req = PlannerRequest {
        profile,
        goal: Goal::Guide {
            targets: BTreeMap::from([(SMITHING.into(), 30)]),
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            allow_sell_surplus: false,
            use_bank_stock: true,
        },
        max_upgrades: 2,
        setup_hours: 4.0,
        excluded_skills: BTreeSet::new(),
        deep: true,
    };

    let report = plan_route(&runner, &req, &SimJobToken::new()).expect("guide returns report");
    let guide = report.guide.expect("guide present");
    if let Some(fastest) = guide.fastest {
        assert_eq!(
            fastest.route.completed, 0,
            "Shortfall route must NEVER falsely claim completed trials!"
        );
        assert!(
            fastest
                .route
                .final_levels
                .get(SMITHING)
                .copied()
                .unwrap_or(1)
                < 30,
            "Shortfall route must NEVER fabricate XP beyond real stock!"
        );
    }
}

#[test]
fn guide_executes_instant_shop_buy_and_respects_use_bank_stock_false() {
    let mut catalog = build_mining_smithing_rc_catalog();
    // Add a shop pack that sells 10 Rune Essence for 10 GP, and make Runecrafting target 20
    // while Mining is excluded so the ONLY way to get Rune Essence without bank stock is buying it!
    catalog.shop_purchases.insert(
        "MelvorBase:EssencePack".into(),
        ShopPurchase {
            id: "MelvorBase:EssencePack".into(),
            display_name: "Essence Pack".into(),
            icon: String::new(),
            description: None,
            subcategory: "MelvorBase:Materials".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:RuneEssence".into(),
                    quantity: 10,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 10,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    // Put 5000 Rune Essence in bank AND 5000 GP; with use_bank_stock = false and Mining excluded,
    // the guide must buy Essence Packs from the shop instead of consuming bank stock or Mining!
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:RuneEssence", 5000);
    profile.owned_pool.set_currency(GOLD, 5000);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let req = PlannerRequest {
        profile,
        goal: Goal::Guide {
            targets: BTreeMap::from([(RUNECRAFTING.into(), 20)]),
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            allow_sell_surplus: false,
            use_bank_stock: false,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::from([MINING.into()]),
        deep: true,
    };

    let report = plan_route(&runner, &req, &SimJobToken::new()).expect("guide succeeds");
    let guide = report.guide.expect("guide report present");
    let fastest = guide.fastest.expect("fastest strategy present");

    assert_eq!(fastest.route.completed, fastest.route.trials);
    assert!(
        fastest
            .route
            .final_levels
            .get(RUNECRAFTING)
            .copied()
            .unwrap_or(1)
            >= 20,
        "Runecrafting must reach level 20 via instant shop buys!"
    );
    assert!(
        fastest
            .route
            .steps
            .iter()
            .any(|s| s.step.activity_id.contains("EssencePack")),
        "Expected validated Ledger to execute ShopBuy instant step for EssencePack, steps={:?}",
        fastest
            .route
            .steps
            .iter()
            .map(|s| &s.step.activity_id)
            .collect::<Vec<_>>()
    );
    assert!(
        !fastest
            .route
            .steps
            .iter()
            .any(|s| s.step.skill_id == MINING),
        "Excluded skill Mining must never be scheduled!"
    );
    // With use_bank_stock = false, every Rune Essence consumed must be newly purchased via ShopBuy!
    let essence_bought: u64 = fastest
        .route
        .steps
        .iter()
        .filter(|s| s.step.activity_id.contains("EssencePack"))
        .map(|s| {
            s.step
                .outputs
                .get("MelvorBase:RuneEssence")
                .copied()
                .unwrap_or(0)
        })
        .sum();
    let essence_used: u64 = fastest
        .route
        .steps
        .iter()
        .map(|s| {
            s.step
                .inputs
                .get("MelvorBase:RuneEssence")
                .copied()
                .unwrap_or(0)
        })
        .sum();
    assert!(
        essence_used > 0 && essence_bought >= essence_used,
        "With use_bank_stock = false, Essence bought ({essence_bought}) must fully cover Essence used ({essence_used})!"
    );
}

#[test]
fn guide_discovers_and_prices_astrology_and_herblore_potion_detours() {
    use mi2_data::requirements::{Requirement, RequirementKind};
    use mi2_data::{
        AstrologyConstellation, AstrologyNode, GlobalModifier, ToolbeltCapability, ToolbeltSlot,
        WoodcuttingRecipe,
    };

    let mut catalog = build_mining_smithing_rc_catalog();
    const HERBLORE: &str = "MelvorBase:Herblore";
    const ASTROLOGY: &str = "MelvorBase:Astrology";
    const WOODCUTTING: &str = "MelvorBase:Woodcutting";

    for (id, name, reqs) in [
        (HERBLORE, "Herblore", vec![]),
        (WOODCUTTING, "Woodcutting", vec![]),
        (
            ASTROLOGY,
            "Astrology",
            vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: WOODCUTTING.into(),
                    level: 5,
                },
            }],
        ),
    ] {
        catalog.skills.insert(
            id.into(),
            Skill {
                id: id.into(),
                display_name: name.into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: reqs,
            },
        );
    }

    // Woodcutting starter tree so Woodcutting 5 can be earned as a real detour to unlock Astrology!
    catalog.items.insert(
        "MelvorBase:NormalLogs".into(),
        basic_item("MelvorBase:NormalLogs", "Normal Logs", 2),
    );
    catalog.woodcutting_recipes.insert(
        "MelvorBase:NormalTree".into(),
        WoodcuttingRecipe {
            id: "MelvorBase:NormalTree".into(),
            display_name: "Normal Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 120.0,
            base_interval: 1500.0,
            product: ItemQty {
                item_id: "MelvorBase:NormalLogs".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Astrology constellation granting a huge +100% Mining XP bonus after fast study!
    catalog.astrology_nodes.insert(
        "MelvorBase:TerraMinor".into(),
        AstrologyNode {
            id: "MelvorBase:TerraMinor".into(),
            display_name: "Terra Mining Focus".into(),
            node_type: "Minor".into(),
            description: None,
            bonuses: Some(ModifierBundle {
                global: vec![GlobalModifier {
                    stat_group: "GlobalPercentXpGained".into(),
                    value: 1.0,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            }),
            unlock_requirements: vec![],
        },
    );
    catalog.astrology_constellations.insert(
        "MelvorBase:Terra".into(),
        AstrologyConstellation {
            id: "MelvorBase:Terra".into(),
            display_name: "Terra".into(),
            icon: String::new(),
            category: None,
            base_experience: 20.0,
            base_interval: 1000.0,
            base_knowledge: 50.0,
            minor_node_unlock_knowledge: vec![100],
            minor_nodes: vec!["MelvorBase:TerraMinor".into()],
            minor_nodes_per_major_node: 4,
            major_nodes: vec![],
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Herblore potion slot + fast-brewing Mining Potion cutting Mining interval by 50%!
    catalog.toolbelt_slots.insert(
        "MelvorBase:MiningPotion".into(),
        ToolbeltSlot {
            id: "MelvorBase:MiningPotion".into(),
            display_name: "Mining Potion".into(),
            skill_id: Some(MINING.into()),
            fits_type: "MelvorBase:MiningPotion".into(),
            unlock_requirements: vec![],
        },
    );
    let mut mining_pot = basic_item("MelvorBase:MiningPotionI", "Mining Potion I", 10);
    mining_pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:MiningPotion".into(),
        requirements: vec![],
        bonuses: Some(ModifierBundle {
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:MiningAction".into(),
                    name: "PercentInterval".into(),
                },
                value: -0.45,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }),
        can_equip_quantity: true,
        consumes_on: vec![mi2_data::TypedData {
            kind: "MelvorBase:ChancePerExperience".into(),
            data: serde_json::json!({"ScaleFactor": 400.0}),
        }],
    });
    catalog.items.insert(mining_pot.id.clone(), mining_pot);
    catalog.artisan_recipes.insert(
        "MelvorBase:BrewMiningPotion".into(),
        ArtisanRecipe {
            id: "MelvorBase:BrewMiningPotion".into(),
            skill_id: HERBLORE.into(),
            display_name: "Mining Potion I".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 40.0,
            base_interval: 1000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:NormalLogs".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:MiningPotionI".into(),
                quantity: 10,
                chance: 1.0,
                is_collectable: true,
            }],
            steps: 1,
            goal_categories: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let profile = PlayerProfile::default();
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let req = PlannerRequest {
        profile,
        goal: Goal::Guide {
            targets: BTreeMap::from([(MINING.into(), 60)]),
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            allow_sell_surplus: false,
            use_bank_stock: true,
        },
        max_upgrades: 6,
        setup_hours: 20.0,
        excluded_skills: BTreeSet::new(),
        deep: true,
    };

    let report = plan_route(&runner, &req, &SimJobToken::new()).expect("guide succeeds");
    let guide = report.guide.expect("guide report present");
    let fastest = guide.fastest.expect("fastest strategy present");

    assert_eq!(fastest.route.completed, fastest.route.trials);
    assert!(
        fastest.route.final_levels.get(MINING).copied().unwrap_or(1) >= 60,
        "Mining must reach exact target level 60!"
    );
    assert!(
        fastest.unlock_summary.iter().any(|u| u.kind == "Astrology"),
        "Expected solver to discover Astrology detour, got {:?}",
        fastest.unlock_summary
    );
    assert!(
        fastest
            .unlock_summary
            .iter()
            .any(|u| u.label.contains("Mining Potion")),
        "Expected solver to discover consumable Herblore Mining Potion unlock (with non-empty consumes_on!), got {:?}",
        fastest.unlock_summary
    );
}

#[test]
fn guide_completes_max_mastery_guild_targets_alongside_levels() {
    use mi2_data::{MasteryGuildCategory, MasteryGuildRank, MasteryGuildTask};
    use serde_json::json;

    let mut catalog = build_mining_smithing_rc_catalog();
    catalog.mastery_guild_categories.insert(
        "Novice".into(),
        MasteryGuildCategory {
            id: "Novice".into(),
            display_name: "Novice".into(),
            icon: String::new(),
            base_points: 100,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.mastery_guild_tasks.insert(
        "MelvorBase:MineCoalTask".into(),
        MasteryGuildTask {
            id: "MelvorBase:MineCoalTask".into(),
            skill_id: Some(MINING.into()),
            category: "Novice".into(),
            custom_description: Some("Mine 25 Coal".into()),
            goal: Some(json!({
                "Type": "MelvorBase:MiningMineRock",
                "Data": { "Recipe": "MelvorBase:Coal", "MaxProgress": 25 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    catalog.mastery_guild_ranks.insert(
        "MelvorBase:ApprenticeMiner".into(),
        MasteryGuildRank {
            id: "MelvorBase:ApprenticeMiner".into(),
            skill_id: Some(MINING.into()),
            display_name: "Apprentice Miner".into(),
            point_percent_required: 0.5,
        },
    );
    catalog.mastery_guild_ranks.insert(
        "MelvorBase:MasterMiner".into(),
        MasteryGuildRank {
            id: "MelvorBase:MasterMiner".into(),
            skill_id: Some(MINING.into()),
            display_name: "Master Miner".into(),
            point_percent_required: 1.0,
        },
    );

    // Profiles can contain only the highest rank, alongside partial task counters.
    let mut owned = PlayerProfile::default();
    owned.unlock_mastery_guild_rank(MINING, "MelvorBase:MasterMiner");
    owned
        .mastery_guild_task_progress
        .entry(MINING.into())
        .or_default()
        .entry("MelvorBase:MineCoalTask".into())
        .or_default()
        .progress = 2.;
    let runner = SimRunner::new(Arc::new(catalog.clone()), owned.clone());
    let earlier = BTreeMap::from([(MINING.into(), "MelvorBase:ApprenticeMiner".into())]);
    let guide = plan_route(
        &runner,
        &PlannerRequest {
            profile: owned,
            goal: Goal::Guide {
                targets: BTreeMap::from([(MINING.into(), 1)]),
                mastery_targets: earlier.clone(),
                max_all_masteries: false,
                allow_sell_surplus: false,
                use_bank_stock: true,
            },
            max_upgrades: 0,
            setup_hours: 0.,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .unwrap()
    .guide
    .unwrap();
    assert_eq!(guide.already_complete_masteries, earlier);
    assert!(guide.mastery_targets.is_empty());
    assert!(guide.fastest.is_none());

    // 1. Combined level + max_all_masteries guide reaches both target level and highest Mastery rank!
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(MINING, 1, 0.0);
    let runner = SimRunner::new(Arc::new(catalog.clone()), profile.clone());
    let req = PlannerRequest {
        profile: profile.clone(),
        goal: Goal::Guide {
            targets: BTreeMap::from([(MINING.into(), 20)]),
            mastery_targets: BTreeMap::new(),
            max_all_masteries: true,
            allow_sell_surplus: false,
            use_bank_stock: true,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };
    let report = plan_route(&runner, &req, &SimJobToken::new()).expect("guide succeeds");
    let guide = report.guide.expect("guide report");
    assert_eq!(
        guide.mastery_targets.get(MINING).map(String::as_str),
        Some("MelvorBase:MasterMiner")
    );
    let fastest = guide.fastest.expect("fastest strategy");
    assert_eq!(fastest.route.completed, fastest.route.trials);
    assert!(fastest.route.final_levels.get(MINING).copied().unwrap_or(1) >= 20);
    assert!(
        fastest
            .final_mastery_ranks
            .get(MINING)
            .is_some_and(|ranks| ranks.iter().any(|r| r == "MelvorBase:MasterMiner")),
        "Expected MasterMiner rank to be unlocked, got {:?}",
        fastest.final_mastery_ranks
    );

    // 2. Mastery-only guide on a profile already at target level still executes and unlocks rank!
    let mut maxed = PlayerProfile::default();
    maxed.set_skill_progress(MINING, 99, 14_000_000.0);
    let runner2 = SimRunner::new(Arc::new(catalog), maxed.clone());
    let req2 = PlannerRequest {
        profile: maxed,
        goal: Goal::Guide {
            targets: BTreeMap::from([(MINING.into(), 99)]),
            mastery_targets: BTreeMap::new(),
            max_all_masteries: true,
            allow_sell_surplus: false,
            use_bank_stock: true,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };
    let report2 = plan_route(&runner2, &req2, &SimJobToken::new()).expect("mastery-only guide");
    let guide2 = report2.guide.expect("guide2 report");
    assert!(guide2.targets.is_empty());
    assert_eq!(
        guide2.mastery_targets.get(MINING).map(String::as_str),
        Some("MelvorBase:MasterMiner")
    );
    let fastest2 = guide2.fastest.expect("fastest2 strategy");
    let tasks = fastest2
        .route
        .steps
        .iter()
        .find_map(|step| step.mastery.as_ref())
        .unwrap();
    assert_eq!(tasks.skill_id, MINING);
    assert_eq!(tasks.task_ids, ["MelvorBase:MineCoalTask"]);
    assert_eq!(fastest2.route.completed, fastest2.route.trials);
    assert!(
        fastest2
            .final_mastery_ranks
            .get(MINING)
            .is_some_and(|ranks| ranks.iter().any(|r| r == "MelvorBase:MasterMiner")),
        "Expected mastery-only run to unlock MasterMiner, got {:?}",
        fastest2.final_mastery_ranks
    );
    assert!(
        fastest2.macro_phases.iter().any(|p| p.kind == "Mastery"),
        "Expected Mastery phase in roadmap"
    );
}
