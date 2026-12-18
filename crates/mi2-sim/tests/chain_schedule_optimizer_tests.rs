use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use mi2_data::acquisition::{AcquisitionIndex, SourceKind};
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, FarmingPlotAssignment, PlayerProfile,
    SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, Attack, AttackChance, AttackStance, ChanceItemQty, CombatArea, CombatLevelDef,
    CombatStatDef, CombatStatsBlock, CombatStyle, ComponentModifier, CostBundle, Currency,
    CurrencyQty, DamageExperienceGain, DropPool, Enemy, EnemyStanceWeight, EquipmentCapability,
    EquipmentSetBonus, EquipmentSetBonusTier, EquipmentSlot, FarmingCategory, FarmingPlot,
    FarmingRecipe, FoodCapability, GameCatalog, HerbloreRecipe, Item, ItemCapabilities, ItemQty,
    LevelRatio, MiningRecipe, ModifierBundle, NamedIconEntry, ShopCategory, ShopProvides,
    ShopPurchase, ShopSubcategory, Skill, StatKey, ThievingLocation, ThievingRecipe,
    ToolbeltCapability, ToolbeltSlot, TypedData, WeaponCapability, WeaponType, WeightedItemDrop,
    load_catalog,
};
use mi2_pck::steam::detect_melvor_install;
use mi2_pck::{ExtractedBundle, extract_game_bundle};
use mi2_sim::chain::{
    CalcMode, ChainNodeOverride, ChainRequest, ChainTarget, NodeReport, ObjectiveMetric,
    RateDenominator,
};
use mi2_sim::combat::CombatTarget;
use mi2_sim::optimizer::{AutoEquipGoal, AutoEquipTarget};
use mi2_sim::runner::{CombatLabRequest, SimError, SimJobToken, SimProgressEvent, SimRunner};
use mi2_sim::schedule::{ScheduleStepCandidate, evaluate_afk_schedule_plan};
use mi2_sim::skills::{ProgressionMode, SkillActionTarget};
use serde_json::json;
use tempfile::TempDir;

fn approx_eq(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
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

fn char_ctx(component: &str) -> serde_json::Value {
    json!({
        "Component": { "Entity": "MelvorBase:Combat", "Component": component }
    })
}

fn gp(quantity: i64) -> CurrencyQty {
    CurrencyQty {
        currency_id: "MelvorBase:GoldPieces".to_string(),
        quantity,
    }
}

fn make_item(id: &str, name: &str, sell_gp: i64) -> Item {
    Item {
        id: id.to_string(),
        display_name: name.to_string(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: gp(sell_gp),
        capabilities: ItemCapabilities::default(),
        bank_tags: Vec::new(),
        ignore_completion: false,
    }
}

fn make_skill(id: &str, name: &str, is_combat: bool) -> Skill {
    Skill {
        id: id.to_string(),
        display_name: name.to_string(),
        icon: String::new(),
        category: None,
        is_combat,
        requirements: Vec::new(),
    }
}

fn add_base_currencies_and_skills(cat: &mut GameCatalog) {
    cat.currencies.insert(
        "MelvorBase:GoldPieces".to_string(),
        Currency {
            id: "MelvorBase:GoldPieces".to_string(),
            display_name: "Gold Pieces".to_string(),
            display_name_short: "GP".to_string(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    cat.currencies.insert(
        "MelvorBase:SlayerCoins".to_string(),
        Currency {
            id: "MelvorBase:SlayerCoins".to_string(),
            display_name: "Slayer Coins".to_string(),
            display_name_short: "SC".to_string(),
            icon: String::new(),
            display_priority: 1,
        },
    );
    cat.currencies.insert(
        "MelvorBase:PrayerPoints".to_string(),
        Currency {
            id: "MelvorBase:PrayerPoints".to_string(),
            display_name: "Prayer Points".to_string(),
            display_name_short: "PP".to_string(),
            icon: String::new(),
            display_priority: 2,
        },
    );

    for (id, name, is_combat) in [
        ("MelvorBase:Mining", "Mining", false),
        ("MelvorBase:Smithing", "Smithing", false),
        ("MelvorBase:Herblore", "Herblore", false),
        ("MelvorBase:Farming", "Farming", false),
        ("MelvorBase:Thieving", "Thieving", false),
        ("MelvorBase:Woodcutting", "Woodcutting", false),
        ("MelvorBase:Combat", "Combat", true),
        ("MelvorBase:Attack", "Attack", true),
        ("MelvorBase:Strength", "Strength", true),
        ("MelvorBase:Defence", "Defence", true),
        ("MelvorBase:Hitpoints", "Hitpoints", true),
    ] {
        cat.skills
            .insert(id.to_string(), make_skill(id, name, is_combat));
    }

    cat.shop_categories.insert(
        "MelvorBase:Materials".to_string(),
        ShopCategory {
            id: "MelvorBase:Materials".to_string(),
            display_name: "Materials".to_string(),
            description: None,
            icon: String::new(),
            skill_id: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.shop_subcategories.insert(
        "MelvorBase:General".to_string(),
        ShopSubcategory {
            id: "MelvorBase:General".to_string(),
            display_name: "General".to_string(),
            icon: String::new(),
            category: "MelvorBase:Materials".to_string(),
        },
    );
}

fn find_node<'a>(node: &'a NodeReport, item_id: &str) -> Option<&'a NodeReport> {
    if node.item_id == item_id {
        return Some(node);
    }
    for child in &node.children {
        if let Some(found) = find_node(child, item_id) {
            return Some(found);
        }
    }
    None
}

/// Builds a synthetic catalog supporting Ore -> Bar -> Sword + Potion + Shop Flux + Passive Herb.
fn build_supply_chain_catalog() -> GameCatalog {
    let mut cat = GameCatalog::default();
    add_base_currencies_and_skills(&mut cat);

    // Items
    cat.items.insert(
        "MelvorBase:CopperOre".to_string(),
        make_item("MelvorBase:CopperOre", "Copper Ore", 10),
    );
    cat.items.insert(
        "MelvorBase:ShopFlux".to_string(),
        make_item("MelvorBase:ShopFlux", "Smelting Flux", 1),
    );
    cat.items.insert(
        "MelvorBase:CopperBar".to_string(),
        make_item("MelvorBase:CopperBar", "Copper Bar", 35),
    );
    cat.items.insert(
        "MelvorBase:HerbSeed".to_string(),
        make_item("MelvorBase:HerbSeed", "Herb Seed", 2),
    );
    cat.items.insert(
        "MelvorBase:FarmHerb".to_string(),
        make_item("MelvorBase:FarmHerb", "Farmed Herb", 5),
    );
    cat.items.insert(
        "MelvorBase:CopperSword".to_string(),
        make_item("MelvorBase:CopperSword", "Copper Sword", 150),
    );
    cat.items.insert(
        "MelvorBase:CopperSwordDry".to_string(),
        make_item(
            "MelvorBase:CopperSwordDry",
            "Copper Sword (Active Only)",
            150,
        ),
    );

    // Smithing Potion (toolbelt consumable consumed on ArtisanAction)
    let mut potion = make_item("MelvorBase:SmithingPotion", "Smithing Potion", 12);
    potion.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:SmithingPotionSlot".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:Experience",
                "PercentXPGained",
                0.10,
                None,
            )],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:ArtisanCreateRecipe".to_string(),
            data: json!({}),
        }],
    });
    cat.items.insert(potion.id.clone(), potion);
    cat.toolbelt_slots.insert(
        "MelvorBase:SmithingPotionSlot".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:SmithingPotionSlot".to_string(),
            display_name: "Smithing Potion".to_string(),
            skill_id: Some("MelvorBase:Smithing".to_string()),
            fits_type: "MelvorBase:Potion".to_string(),
            unlock_requirements: Vec::new(),
        },
    );

    // Mining: Copper Ore (100% chance, 2.0s per ore, 20 XP)
    cat.mining_recipes.insert(
        "MelvorBase:MineCopper".to_string(),
        MiningRecipe {
            id: "MelvorBase:MineCopper".to_string(),
            display_name: "Copper Vein".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 2_000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:CopperOre".to_string(),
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

    // Shop: Flux (costs 5 GP each, bulk unlimited)
    cat.shop_purchases.insert(
        "MelvorBase:BuyFlux".to_string(),
        ShopPurchase {
            id: "MelvorBase:BuyFlux".to_string(),
            display_name: "Smelting Flux".to_string(),
            icon: String::new(),
            description: None,
            subcategory: "MelvorBase:General".to_string(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:ShopFlux".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
                bonuses: None,
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![gp(5)],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Shop: Herb Seed (costs 2 GP each)
    cat.shop_purchases.insert(
        "MelvorBase:BuyHerbSeed".to_string(),
        ShopPurchase {
            id: "MelvorBase:BuyHerbSeed".to_string(),
            display_name: "Herb Seed".to_string(),
            icon: String::new(),
            description: None,
            subcategory: "MelvorBase:General".to_string(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:HerbSeed".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
                bonuses: None,
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![gp(2)],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Farming: Herb (4h growth -> 10 FarmHerb per harvest, no disease/pests)
    cat.farming_categories.insert(
        "MelvorBase:HerbPatch".to_string(),
        FarmingCategory {
            id: "MelvorBase:HerbPatch".to_string(),
            display_name: "Herb Patch".to_string(),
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
    cat.farming_plots.insert(
        "MelvorBase:HerbPlot1".to_string(),
        FarmingPlot {
            id: "MelvorBase:HerbPlot1".to_string(),
            display_name: "Herb Plot 1".to_string(),
            category: "MelvorBase:HerbPatch".to_string(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.farming_recipes.insert(
        "MelvorBase:GrowHerb".to_string(),
        FarmingRecipe {
            id: "MelvorBase:GrowHerb".to_string(),
            display_name: "Grow Herb".to_string(),
            icon: String::new(),
            category: "MelvorBase:HerbPatch".to_string(),
            base_experience: 40.0,
            base_interval: 4.0 * 3_600_000.0, // 4 hours
            product: ItemQty {
                item_id: "MelvorBase:FarmHerb".to_string(),
                quantity: 10,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:HerbSeed".to_string(),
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
        },
    );

    // Herblore: Smithing Potion (1 FarmHerb -> 1 SmithingPotion, 4s total)
    cat.herblore_recipes.insert(
        "MelvorBase:BrewSmithingPotion".to_string(),
        HerbloreRecipe {
            id: "MelvorBase:BrewSmithingPotion".to_string(),
            display_name: "Smithing Potion".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 25.0,
            base_preparing_interval: 1_000.0,
            base_heating_interval: 1_000.0,
            base_stirring_interval: 1_000.0,
            base_bottling_interval: 1_000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:FarmHerb".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:SmithingPotion".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Smithing: Copper Bar (2 CopperOre + 1 ShopFlux -> 1 CopperBar, 1 step, 2.0s, 30 XP)
    cat.artisan_recipes.insert(
        "MelvorBase:SmeltCopperBar".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:SmeltCopperBar".to_string(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: "Copper Bar".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 30.0,
            base_interval: 2_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "MelvorBase:CopperOre".to_string(),
                        quantity: 2,
                    },
                    ItemQty {
                        item_id: "MelvorBase:ShopFlux".to_string(),
                        quantity: 1,
                    },
                ],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:CopperBar".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Smithing: Copper Sword (2 CopperBar + 1 FarmHerb -> 1 CopperSword, 1 step, 2.0s, 60 XP)
    cat.artisan_recipes.insert(
        "MelvorBase:SmithCopperSword".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:SmithCopperSword".to_string(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: "Copper Sword".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 60.0,
            base_interval: 2_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "MelvorBase:CopperBar".to_string(),
                        quantity: 2,
                    },
                    ItemQty {
                        item_id: "MelvorBase:FarmHerb".to_string(),
                        quantity: 1,
                    },
                ],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:CopperSword".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Active-only Copper Sword (2 CopperBar -> 1 CopperSwordDry, no passive herb)
    cat.artisan_recipes.insert(
        "MelvorBase:SmithCopperSwordDry".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:SmithCopperSwordDry".to_string(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: "Copper Sword (Dry)".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 60.0,
            base_interval: 2_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:CopperBar".to_string(),
                    quantity: 2,
                }],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:CopperSwordDry".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    cat.acquisition_index = AcquisitionIndex::build(&cat);
    cat
}

fn default_test_profile() -> PlayerProfile {
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Mining", 50);
    profile.set_skill_level("MelvorBase:Smithing", 50);
    profile.set_skill_level("MelvorBase:Herblore", 50);
    profile.set_skill_level("MelvorBase:Farming", 50);
    profile.set_skill_level("MelvorBase:Thieving", 50);
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    profile.set_skill_level("MelvorBase:Attack", 50);
    profile.set_skill_level("MelvorBase:Strength", 50);
    profile.set_skill_level("MelvorBase:Defence", 50);
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:HerbPlot1".to_string());
    profile.farming.plot_assignments.insert(
        "MelvorBase:HerbPlot1".to_string(),
        FarmingPlotAssignment {
            auto_harvest: true,
            auto_plant: true,
            ..FarmingPlotAssignment::default()
        },
    );
    profile.sync_unlock_mirrors();
    profile
}

// ==================== Test 1 ====================

#[test]
fn test_recursive_chain_true_net_gp_and_effective_xp() {
    let catalog = Arc::new(build_supply_chain_catalog());
    let mut profile = default_test_profile();
    let smithing_loadout = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new(
            "MelvorBase:SmithingPotion",
            DepletionMode::Infinite,
        )),
        ..SkillLoadout::default()
    };
    profile
        .skill_loadouts
        .insert("MelvorBase:Smithing".to_string(), smithing_loadout);

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();

    // ActiveTime denominator
    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:CopperSword".to_string(),
        },
    );
    req.mode = CalcMode::TargetQuantity(10);
    req.denominator = RateDenominator::ActiveTime;
    req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req.stage1_trials = 16;
    req.stage2_trials = 32;

    let report_active = runner
        .run_chain_two_stage(&req, &token, |_| {})
        .expect("active-time chain simulation succeeds");

    // 10 CopperSwords:
    // - 10 swords * 2 bars = 20 CopperBars
    // - 20 bars * 2 ore = 40 CopperOre (sell 10 each = 400 GP)
    // - 20 bars * 1 ShopFlux = 20 ShopFlux (cost 5 GP each = 100 GP direct)
    // - 10 swords * 1 FarmHerb = 10 FarmHerb (1 Farming harvest = 4.0h passive, 1 HerbSeed = 2 GP direct)
    // - SmithingPotion consumed on 10 sword crafts + 20 bar smelts = 30 potions * 12 GP = 360 GP non-self consumable
    assert!(approx_eq(report_active.output_quantity, 10.0, 1e-6));
    assert!(approx_eq(report_active.output_gp, 1_500.0, 1e-6));
    assert!(approx_eq(report_active.direct_gp, 102.0, 1e-6));
    assert!(approx_eq(report_active.banked_gp, 0.0, 1e-6));
    assert!(approx_eq(
        report_active.gp_non_self_farmed_consumables,
        360.0,
        1e-6
    ));
    assert!(report_active.active_hours > 0.0);
    assert!(report_active.passive_wall_hours >= 3.9);
    assert!(approx_eq(
        report_active.denominator_hours,
        report_active.active_hours,
        1e-9
    ));

    // Exact True Net GP/hr identity
    let expected_net_gp_per_hr = (report_active.output_gp + report_active.byproduct_gp
        - report_active.direct_gp
        - report_active.banked_gp
        - report_active.gp_non_self_farmed_consumables)
        / report_active.denominator_hours;
    assert!(approx_eq(
        report_active.true_net_gp_per_hr,
        expected_net_gp_per_hr,
        1e-6
    ));

    // Exact Effective Target XP/hr & Total Combined XP/hr identities
    let target_xp = report_active
        .xp_by_skill
        .get("MelvorBase:Smithing")
        .copied()
        .unwrap_or(0.0);
    let total_xp: f64 = report_active.xp_by_skill.values().sum();
    assert!(target_xp > 0.0);
    assert!(total_xp > target_xp);
    assert!(approx_eq(
        report_active.effective_target_xp_per_hr,
        target_xp / report_active.denominator_hours,
        1e-6
    ));
    assert!(approx_eq(
        report_active.total_combined_xp_per_hr,
        total_xp / report_active.denominator_hours,
        1e-6
    ));

    // Step-only target XP/hr strictly exceeds effective target XP/hr
    assert!(
        report_active.step_only_xp_per_hr > report_active.effective_target_xp_per_hr,
        "step_only_xp_per_hr ({}) must exceed effective_target_xp_per_hr ({})",
        report_active.step_only_xp_per_hr,
        report_active.effective_target_xp_per_hr
    );

    // Opportunity cost margin equals crafting value-add vs selling raw farmed inputs
    // Raw farmed leaf items: 40 CopperOre (400 GP) + 10 FarmHerb (50 GP) - 2 GP seed cost = 448 GP raw net
    // Chain net GP: 1500 - 102 - 360 = 1038 GP
    // Crafting value-add: 1038 - 448 = 590 GP
    assert!(approx_eq(report_active.raw_farmed_inputs_gp, 450.0, 1e-6));
    assert!(approx_eq(
        report_active.opportunity_cost_margin_total,
        590.0,
        1e-6
    ));
    assert!(approx_eq(
        report_active.opportunity_cost_margin_per_hr,
        report_active.opportunity_cost_margin_total / report_active.denominator_hours,
        1e-6
    ));

    // Distribution summary invariants
    assert_eq!(report_active.net_gp_per_hr_dist.histogram.len(), 24);
    assert!(report_active.net_gp_per_hr_dist.p10 <= report_active.net_gp_per_hr_dist.p50 + 1e-9);
    assert!(report_active.net_gp_per_hr_dist.p50 <= report_active.net_gp_per_hr_dist.p90 + 1e-9);

    // Toggle denominator to WallClockMax: T changes cleanly to max(active, passive) = 4.0h!
    let mut req_wall = req.clone();
    req_wall.denominator = RateDenominator::WallClockMax;
    let report_wall = runner
        .run_chain_two_stage(&req_wall, &token, |_| {})
        .expect("wall-clock chain simulation succeeds");

    let expected_wall_t = report_wall.active_hours.max(report_wall.passive_wall_hours);
    assert!(approx_eq(
        report_wall.denominator_hours,
        expected_wall_t,
        1e-9
    ));
    assert!(report_wall.denominator_hours > report_active.denominator_hours * 10.0);
    let ratio = report_active.denominator_hours / report_wall.denominator_hours;
    assert!(approx_eq(
        report_wall.true_net_gp_per_hr,
        report_active.true_net_gp_per_hr * ratio,
        1e-4
    ));
    assert!(approx_eq(
        report_wall.effective_target_xp_per_hr,
        report_active.effective_target_xp_per_hr * ratio,
        1e-4
    ));

    // Verify clean serde roundtrip for Tauri v2 IPC
    let json = serde_json::to_string(&report_wall).expect("serialize ChainSimulationReport");
    let _roundtrip: mi2_sim::chain::ChainSimulationReport =
        serde_json::from_str(&json).expect("deserialize ChainSimulationReport");
}

// ==================== Test 2 ====================

#[test]
fn test_cycle_detection_and_self_sustain_breaker() {
    let mut cat = GameCatalog::default();
    add_base_currencies_and_skills(&mut cat);

    cat.items.insert(
        "MelvorBase:CycleA".to_string(),
        make_item("MelvorBase:CycleA", "Cycle A", 50),
    );
    cat.items.insert(
        "MelvorBase:CycleB".to_string(),
        make_item("MelvorBase:CycleB", "Cycle B", 40),
    );
    cat.items.insert(
        "MelvorBase:PureA".to_string(),
        make_item("MelvorBase:PureA", "Pure Cycle A", 50),
    );
    cat.items.insert(
        "MelvorBase:PureB".to_string(),
        make_item("MelvorBase:PureB", "Pure Cycle B", 40),
    );
    cat.items.insert(
        "MelvorBase:Herb".to_string(),
        make_item("MelvorBase:Herb", "Herb", 5),
    );

    // Self-referential Herblore potion
    let mut self_pot = make_item("MelvorBase:HerbloreSelfPotion", "Herblore Self Potion", 20);
    self_pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:HerblorePotionSlot".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:Experience",
                "PercentXPGained",
                0.05,
                None,
            )],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:GlobalActionPerformed".to_string(),
            data: json!({ "IsSubAction": false }),
        }],
    });
    cat.items.insert(self_pot.id.clone(), self_pot);
    cat.toolbelt_slots.insert(
        "MelvorBase:HerblorePotionSlot".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:HerblorePotionSlot".to_string(),
            display_name: "Herblore Potion".to_string(),
            skill_id: Some("MelvorBase:Herblore".to_string()),
            fits_type: "MelvorBase:Potion".to_string(),
            unlock_requirements: Vec::new(),
        },
    );

    // Mutual cycle A <-> B, with a non-cyclic ShopPurchase fallback on B
    cat.artisan_recipes.insert(
        "MelvorBase:CraftA".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:CraftA".to_string(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: "Craft A".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:CycleB".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:CycleA".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.artisan_recipes.insert(
        "MelvorBase:CraftB".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:CraftB".to_string(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: "Craft B".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:CycleA".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:CycleB".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.shop_purchases.insert(
        "MelvorBase:BuyB".to_string(),
        ShopPurchase {
            id: "MelvorBase:BuyB".to_string(),
            display_name: "Buy Cycle B".to_string(),
            icon: String::new(),
            description: None,
            subcategory: "MelvorBase:General".to_string(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:CycleB".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
                bonuses: None,
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![gp(15)],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Pure cycle PureA <-> PureB with NO non-cyclic fallback other than UseBankStock
    cat.artisan_recipes.insert(
        "MelvorBase:CraftPureA".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:CraftPureA".to_string(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: "Craft Pure A".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:PureB".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:PureA".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.artisan_recipes.insert(
        "MelvorBase:CraftPureB".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:CraftPureB".to_string(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: "Craft Pure B".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:PureA".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:PureB".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Herb from Shop, SelfPotion brewed via Herblore
    cat.shop_purchases.insert(
        "MelvorBase:BuyHerb".to_string(),
        ShopPurchase {
            id: "MelvorBase:BuyHerb".to_string(),
            display_name: "Buy Herb".to_string(),
            icon: String::new(),
            description: None,
            subcategory: "MelvorBase:General".to_string(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Herb".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
                bonuses: None,
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![gp(5)],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.herblore_recipes.insert(
        "MelvorBase:BrewSelfPotion".to_string(),
        HerbloreRecipe {
            id: "MelvorBase:BrewSelfPotion".to_string(),
            display_name: "Herblore Self Potion".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 20.0,
            base_preparing_interval: 1_000.0,
            base_heating_interval: 1_000.0,
            base_stirring_interval: 1_000.0,
            base_bottling_interval: 1_000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Herb".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:HerbloreSelfPotion".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let catalog = Arc::new(cat);
    let mut profile = default_test_profile();
    // Explicitly prefer the cyclic recipe for CycleB to test cycle breaker override -> fallback!
    profile.preferred_sources.insert(
        "MelvorBase:CycleB".to_string(),
        "recipe:MelvorBase:Smithing:MelvorBase:CraftB".to_string(),
    );

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();

    // Case 1: Mutual cycle A <-> B falls back to non-cyclic ShopPurchase with cycle_detected = true
    let mut req_ab = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:CycleA".to_string(),
        },
    );
    req_ab.mode = CalcMode::TargetQuantity(5);
    req_ab.stage1_trials = 8;
    req_ab.stage2_trials = 8;
    let rep_ab = runner
        .run_chain_two_stage(&req_ab, &token, |_| {})
        .expect("cycle A <-> B terminates cleanly");
    assert!(rep_ab.any_cycle_detected);
    let node_b = find_node(&rep_ab.root, "MelvorBase:CycleB").expect("CycleB child node present");
    assert!(node_b.cycle_detected);
    assert!(matches!(
        node_b.source_kind,
        SourceKind::ShopPurchase { .. }
    ));

    // Case 2: Pure cycle PureA <-> PureB with no non-cyclic source falls back to UseBankStock
    let mut req_pure = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:PureA".to_string(),
        },
    );
    req_pure.mode = CalcMode::TargetQuantity(5);
    req_pure.stage1_trials = 8;
    req_pure.stage2_trials = 8;
    let rep_pure = runner
        .run_chain_two_stage(&req_pure, &token, |_| {})
        .expect("pure cycle PureA <-> PureB terminates cleanly");
    assert!(rep_pure.any_cycle_detected);
    let node_pure_b =
        find_node(&rep_pure.root, "MelvorBase:PureB").expect("PureB child node present");
    assert!(node_pure_b.cycle_detected);
    assert_eq!(node_pure_b.source_kind, SourceKind::UseBankStock);

    // Case 3: Herblore potion set to SelfSustain while crafting itself!
    let mut herb_profile = default_test_profile();
    let herb_loadout = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new(
            "MelvorBase:HerbloreSelfPotion",
            DepletionMode::SelfSustain,
        )),
        ..SkillLoadout::default()
    };
    herb_profile
        .skill_loadouts
        .insert("MelvorBase:Herblore".to_string(), herb_loadout);

    let mut req_self = ChainRequest::new(
        herb_profile,
        ChainTarget::Item {
            item_id: "MelvorBase:HerbloreSelfPotion".to_string(),
        },
    );
    req_self.mode = CalcMode::TargetQuantity(5);
    req_self.stage1_trials = 8;
    req_self.stage2_trials = 8;
    let rep_self = runner
        .run_chain_two_stage(&req_self, &token, |_| {})
        .expect("self-sustain Herblore potion terminates cleanly");
    assert!(rep_self.any_cycle_detected);
    let self_child = rep_self
        .root
        .children
        .iter()
        .find(|c| c.is_self_sustain_consumable && c.item_id == "MelvorBase:HerbloreSelfPotion")
        .expect("self-sustain potion child node attached");
    assert!(self_child.cycle_detected);
    assert_eq!(self_child.source_kind, SourceKind::UseBankStock);
}

// ==================== Test 3 ====================

#[test]
fn test_shared_stock_upstream_order_and_no_double_counting() {
    // Part 1: Two branches consuming the same finite Food under Deplete
    let mut cat = build_supply_chain_catalog();

    // Add Food item + 2 Thieving targets with guaranteed fail damage consuming food
    let mut shrimp = make_item("MelvorBase:Shrimp", "Shrimp", 4);
    shrimp.capabilities.food = Some(FoodCapability {
        base_healing: 50,
        bonuses: None,
    });
    cat.items.insert(shrimp.id.clone(), shrimp);

    cat.items.insert(
        "MelvorBase:LootA".to_string(),
        make_item("MelvorBase:LootA", "Stolen Loot A", 20),
    );
    cat.items.insert(
        "MelvorBase:LootB".to_string(),
        make_item("MelvorBase:LootB", "Stolen Loot B", 20),
    );
    cat.items.insert(
        "MelvorBase:CombinedTrophy".to_string(),
        make_item("MelvorBase:CombinedTrophy", "Combined Trophy", 100),
    );

    cat.thieving_locations.insert(
        "MelvorBase:Town".to_string(),
        ThievingLocation {
            id: "MelvorBase:Town".to_string(),
            display_name: "Town".to_string(),
            icon: String::new(),
            available_distractions: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // High perception => frequent fail damage triggering Auto-Eat on Shrimp, while guaranteed completion drop produces loot
    for (rec_id, name, drop_id) in [
        ("MelvorBase:ThieveA", "Mark A", "MelvorBase:LootA"),
        ("MelvorBase:ThieveB", "Mark B", "MelvorBase:LootB"),
    ] {
        cat.thieving_recipes.insert(
            rec_id.to_string(),
            ThievingRecipe {
                id: rec_id.to_string(),
                display_name: name.to_string(),
                icon: String::new(),
                category: "MelvorBase:Town".to_string(),
                recipe_type: None,
                base_experience: 15.0,
                base_interval: 2_000.0,
                stages: 2,
                damage: 45, // triggers Auto-Eat cleanly with HP=100 (threshold 25, or HP=150 -> threshold 37.5)
                perception: 120.0,
                base_currency_loot_chance: 0.0,
                currency_reward: None,
                base_common_loot_chance: 0.0,
                common_drop_table: Vec::new(),
                base_rare_loot_chance: 0.0,
                rare_drop_table: Vec::new(),
                completion_drop_table: vec![WeightedItemDrop {
                    item_id: drop_id.to_string(),
                    weight: 100.0,
                    min_quantity: 1,
                    max_quantity: 1,
                }],
                heist_bonuses: Vec::new(),
                requirements: Vec::new(),
                access_requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
    }

    // Root craft requiring LootA (upstream branch 1) and LootB (downstream branch 2)
    cat.artisan_recipes.insert(
        "MelvorBase:CraftTrophy".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:CraftTrophy".to_string(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: "Combined Trophy".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 50.0,
            base_interval: 2_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "MelvorBase:LootA".to_string(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "MelvorBase:LootB".to_string(),
                        quantity: 1,
                    },
                ],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:CombinedTrophy".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let catalog = Arc::new(cat);

    let mut profile = default_test_profile();
    profile.set_skill_level("MelvorBase:Hitpoints", 20); // 200 HP, Auto-Eat threshold = 50 HP
    profile.set_skill_level("MelvorBase:Thieving", 30);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:Shrimp", 15);
    let thiev_loadout = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:Shrimp",
            DepletionMode::Deplete,
        )),
        ..SkillLoadout::default()
    };
    profile
        .skill_loadouts
        .insert("MelvorBase:Thieving".to_string(), thiev_loadout);

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();

    let mut req_shared = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:CombinedTrophy".to_string(),
        },
    );
    req_shared.mode = CalcMode::TargetQuantity(12);
    req_shared.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req_shared.stage1_trials = 16;
    req_shared.stage2_trials = 32;

    let rep_shared = runner
        .run_chain_two_stage(&req_shared, &token, |_| {})
        .expect("shared finite food simulation succeeds");

    let node_a = find_node(&rep_shared.root, "MelvorBase:LootA").expect("LootA branch");
    let node_b = find_node(&rep_shared.root, "MelvorBase:LootB").expect("LootB branch");
    let food_a = node_a
        .consumables
        .iter()
        .find(|c| c.item_id == "MelvorBase:Shrimp")
        .map_or(0.0, |c| c.total_consumed);
    let food_b = node_b
        .consumables
        .iter()
        .find(|c| c.item_id == "MelvorBase:Shrimp")
        .map_or(0.0, |c| c.total_consumed);
    assert!(food_a > 0.0, "upstream branch A must consume food first");
    assert!(
        food_a + food_b <= 15.0 + 1e-6,
        "total food consumed ({} + {}) must never exceed starting stock (15)",
        food_a,
        food_b
    );
    assert!(
        food_a >= food_b,
        "upstream branch A ({}) draws before downstream branch B ({})",
        food_a,
        food_b
    );
    assert!(
        node_a
            .shared_stock_items
            .contains(&"MelvorBase:Shrimp".to_string())
    );
    assert!(
        node_b
            .shared_stock_items
            .contains(&"MelvorBase:Shrimp".to_string())
    );

    // Part 2: SteadyState ignores bank ore by default vs TargetQuantity consumes bank ore first
    let mut bank_profile = default_test_profile();
    bank_profile
        .owned_pool
        .set_bank_quantity("MelvorBase:CopperOre", 60);

    let mut req_steady = ChainRequest::new(
        bank_profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:CopperBar".to_string(),
        },
    );
    req_steady.mode = CalcMode::SteadyState;
    req_steady.stage1_trials = 8;
    req_steady.stage2_trials = 16;
    let rep_steady = runner
        .run_chain_two_stage(&req_steady, &token, |_| {})
        .expect("steady state succeeds");
    let ore_steady = find_node(&rep_steady.root, "MelvorBase:CopperOre").expect("CopperOre node");
    assert!(approx_eq(ore_steady.qty_from_bank, 0.0, 1e-6));
    assert!(approx_eq(rep_steady.banked_gp, 0.0, 1e-6));
    assert!(ore_steady.qty_farmed > 0.0);

    let mut req_goal = ChainRequest::new(
        bank_profile,
        ChainTarget::Item {
            item_id: "MelvorBase:CopperBar".to_string(),
        },
    );
    req_goal.mode = CalcMode::TargetQuantity(50); // needs 100 CopperOre: 60 from bank + 40 mined
    req_goal.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req_goal.stage1_trials = 8;
    req_goal.stage2_trials = 16;
    let rep_goal = runner
        .run_chain_two_stage(&req_goal, &token, |_| {})
        .expect("target quantity succeeds");
    let ore_goal = find_node(&rep_goal.root, "MelvorBase:CopperOre").expect("CopperOre node");
    assert!(approx_eq(ore_goal.qty_from_bank, 60.0, 1e-6));
    assert!(approx_eq(ore_goal.qty_farmed, 40.0, 1e-6));
    assert!(approx_eq(rep_goal.banked_gp, 600.0, 1e-6)); // 60 * 10 GP

    // Part 3: Potion switched to SelfSustain attaches child DAG node & contributes 0 to gp_non_self_farmed_consumables
    let mut self_profile = default_test_profile();
    let smith_loadout = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new(
            "MelvorBase:SmithingPotion",
            DepletionMode::SelfSustain,
        )),
        ..SkillLoadout::default()
    };
    self_profile
        .skill_loadouts
        .insert("MelvorBase:Smithing".to_string(), smith_loadout);

    let mut req_ss = ChainRequest::new(
        self_profile,
        ChainTarget::Item {
            item_id: "MelvorBase:CopperSwordDry".to_string(),
        },
    );
    req_ss.mode = CalcMode::TargetQuantity(10);
    req_ss.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req_ss.stage1_trials = 8;
    req_ss.stage2_trials = 16;
    let rep_ss = runner
        .run_chain_two_stage(&req_ss, &token, |_| {})
        .expect("self-sustain potion chain succeeds");

    assert!(
        approx_eq(rep_ss.gp_non_self_farmed_consumables, 0.0, 1e-9),
        "SelfSustain potion must contribute 0.0 to gp_non_self_farmed_consumables, got {}",
        rep_ss.gp_non_self_farmed_consumables
    );
    let pot_node = find_node(&rep_ss.root, "MelvorBase:SmithingPotion")
        .expect("SelfSustain SmithingPotion must expand into a child DAG node");
    assert!(pot_node.is_self_sustain_consumable);
    assert!(pot_node.active_hours > 0.0);
}

// ==================== Test 4 ====================

#[test]
fn test_side_drop_crediting_reduces_upstream_farming() {
    let mut cat = GameCatalog::default();
    add_base_currencies_and_skills(&mut cat);

    cat.items.insert(
        "MelvorBase:IronOre".to_string(),
        make_item("MelvorBase:IronOre", "Iron Ore", 15),
    );
    cat.items.insert(
        "MelvorBase:BonusGem".to_string(),
        make_item("MelvorBase:BonusGem", "Bonus Gem", 50),
    );
    cat.items.insert(
        "MelvorBase:JeweledBar".to_string(),
        make_item("MelvorBase:JeweledBar", "Jeweled Bar", 200),
    );

    // Step A: Mining RichRock gives 1 IronOre + guaranteed 2 BonusGem secondary drop per hit!
    cat.mining_recipes.insert(
        "MelvorBase:MineRichRock".to_string(),
        MiningRecipe {
            id: "MelvorBase:MineRichRock".to_string(),
            display_name: "Rich Rock".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 25.0,
            base_interval: 2_000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:IronOre".to_string(),
                quantity: 1,
            },
            random_products_per_hit: vec![ChanceItemQty {
                item_id: "MelvorBase:BonusGem".to_string(),
                quantity: 2,
                chance: 1.0,
                is_collectable: false,
            }],
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Step B: Dedicated GemRock takes 10s per BonusGem
    cat.mining_recipes.insert(
        "MelvorBase:MineGemRock".to_string(),
        MiningRecipe {
            id: "MelvorBase:MineGemRock".to_string(),
            display_name: "Gem Rock".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 10_000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:BonusGem".to_string(),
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

    // Root Craft: 1 JeweledBar requires 2 IronOre (producing 4 BonusGem side-drops!) + 1 BonusGem
    cat.artisan_recipes.insert(
        "MelvorBase:CraftJeweledBar".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:CraftJeweledBar".to_string(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: "Jeweled Bar".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 40.0,
            base_interval: 2_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "MelvorBase:IronOre".to_string(),
                        quantity: 2,
                    },
                    ItemQty {
                        item_id: "MelvorBase:BonusGem".to_string(),
                        quantity: 1,
                    },
                ],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:JeweledBar".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let catalog = Arc::new(cat);
    let profile = default_test_profile();
    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();

    // Force BonusGem's fallback source to MineGemRock so we prove crediting drops its farmed qty to 0!
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "MelvorBase:JeweledBar".to_string(),
        },
    );
    req.mode = CalcMode::TargetQuantity(10);
    req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req.stage1_trials = 8;
    req.stage2_trials = 16;
    req.node_overrides.insert(
        "MelvorBase:BonusGem".to_string(),
        ChainNodeOverride {
            source_id: Some("gather:MelvorBase:Mining:MelvorBase:MineGemRock".to_string()),
            ..ChainNodeOverride::default()
        },
    );

    let report = runner
        .run_chain_two_stage(&req, &token, |_| {})
        .expect("side-drop credit simulation succeeds");

    // 10 JeweledBars -> 20 IronOre mined -> 40 BonusGems dropped -> 10 credited to BonusGem demand -> 0 mined at GemRock -> 30 net surplus * 50 GP = 1500 GP!
    let gem_node = find_node(&report.root, "MelvorBase:BonusGem").expect("BonusGem node");
    assert!(approx_eq(gem_node.qty_from_side_drops, 10.0, 1e-6));
    assert!(approx_eq(gem_node.qty_farmed, 0.0, 1e-6));
    assert!(approx_eq(gem_node.active_hours, 0.0, 1e-6));
    assert!(approx_eq(report.byproduct_gp, 1_500.0, 1e-6));

    // Toggle keep_byproducts for BonusGem -> surplus GP becomes 0.0 while upstream farming stays 0!
    req.keep_byproducts
        .insert("MelvorBase:BonusGem".to_string());
    let report_keep = runner
        .run_chain_two_stage(&req, &token, |_| {})
        .expect("keep_byproducts simulation succeeds");
    let gem_node_keep = find_node(&report_keep.root, "MelvorBase:BonusGem").expect("BonusGem node");
    assert!(approx_eq(gem_node_keep.qty_farmed, 0.0, 1e-6));
    assert!(approx_eq(report_keep.byproduct_gp, 0.0, 1e-6));
}

// ==================== Test 5 ====================

#[test]
fn test_target_duration_total_chain_allocation() {
    let catalog = Arc::new(build_supply_chain_catalog());
    let profile = default_test_profile();
    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();

    // CopperBar = 2s Smithing + 2 * 2s Mining = 6s/bar => 10.0h = 36,000s => 6,000 bars!
    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:CopperBar".to_string(),
        },
    );
    req.mode = CalcMode::TargetDuration(10.0);
    req.denominator = RateDenominator::ActiveTime;
    req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req.stage1_trials = 16;
    req.stage2_trials = 32;

    let report = runner
        .run_chain_two_stage(&req, &token, |_| {})
        .expect("TargetDuration(10.0) succeeds");

    assert!(
        approx_eq(report.active_hours, 10.0, 0.05),
        "total active hours ({}) should match 10.0h ± 0.05h",
        report.active_hours
    );
    assert!(report.active_hours <= 10.0 + 0.01);
    let ore_node = find_node(&report.root, "MelvorBase:CopperOre").expect("CopperOre node");
    assert!(ore_node.active_hours > 6.0 && ore_node.active_hours < 7.0); // ~6.67h mining
    assert!(report.root.active_hours > 3.0 && report.root.active_hours < 3.6); // ~3.33h smithing
    assert!(approx_eq(report.output_quantity, 6_000.0, 10.0));

    // WallClockMax with CopperSword (passive 4h herb gives 10 herbs/harvest -> 2 harvests = 8h for 20 swords, 3 harvests = 12h > 10h!)
    let mut req_wall = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "MelvorBase:CopperSword".to_string(),
        },
    );
    req_wall.mode = CalcMode::TargetDuration(10.0);
    req_wall.denominator = RateDenominator::WallClockMax;
    req_wall.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req_wall.stage1_trials = 8;
    req_wall.stage2_trials = 16;

    let report_wall = runner
        .run_chain_two_stage(&req_wall, &token, |_| {})
        .expect("WallClockMax TargetDuration(10.0) succeeds");
    assert!(
        report_wall.active_hours.max(report_wall.passive_wall_hours) <= 10.05,
        "WallClockMax bottleneck ({}) must not exceed 10.0h",
        report_wall.active_hours.max(report_wall.passive_wall_hours)
    );
    assert!(report_wall.output_quantity >= 15.0 && report_wall.output_quantity <= 25.0);
}

// ==================== Test 6 ====================

#[test]
fn test_afk_schedule_mid_block_food_exhaustion_and_waste() {
    let catalog = Arc::new(build_supply_chain_catalog());
    let mut profile = default_test_profile();
    // 7,200 CopperOre in bank + 3,600 ShopFlux (bought/available):
    // SmeltCopperBar takes 2.0s/bar and consumes 2 CopperOre => 3,600 bars = 7,200s = 2.0h?
    // Make it last EXACTLY 4.0h: 4.0h = 14,400s => 7,200 bars => 14,400 CopperOre!
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:CopperOre", 14_400);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:ShopFlux", 100_000);

    let schedule = AfkSchedule::Repeating(vec![6.0, 6.0, 12.0]);
    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();

    // Part 1: Place 4.0h finite-input craft directly into the 12.0h block -> exact 8.0h idle waste + P90 shortfall warning!
    let bounded_craft = ScheduleStepCandidate {
        node_path_key: "MelvorBase:CopperBar".to_string(),
        item_id: "MelvorBase:CopperBar".to_string(),
        activity_label: "Smithing: Copper Bar".to_string(),
        target: ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Smithing".to_string(),
            recipe_id: "MelvorBase:SmeltCopperBar".to_string(),
            alternative_reward_mode_id: None,
        }),
        loadout: SkillLoadout::default(),
        is_input_bounded: true,
    };
    let unlimited_gather = ScheduleStepCandidate {
        node_path_key: "MelvorBase:CopperOre".to_string(),
        item_id: "MelvorBase:CopperOre".to_string(),
        activity_label: "Mining: Copper Vein".to_string(),
        target: ChainTarget::SkillAction(SkillActionTarget::Mining {
            recipe_id: "MelvorBase:MineCopper".to_string(),
        }),
        loadout: SkillLoadout::default(),
        is_input_bounded: false,
    };

    // Naive placement: [Gather 6h, Gather 6h, Craft 12h] — Craft exhausts at 4h if evaluated on standalone initial stock,
    // wait: if Gather ran first, Gather would add more ore! So test direct placement of bounded craft in Block 0 of [12h, 6h, 6h]
    // OR [bounded_craft (into 12h block)] cleanly!
    let eval_12h = evaluate_afk_schedule_plan(
        &catalog,
        &profile,
        &AfkSchedule::Repeating(vec![12.0, 6.0, 6.0]),
        &[
            bounded_craft.clone(),
            unlimited_gather.clone(),
            unlimited_gather.clone(),
        ],
        Some("MelvorBase:Smithing"),
        16,
        42,
        None,
        &token,
    )
    .expect("direct schedule evaluation succeeds");

    let block0 = &eval_12h.blocks[0];
    assert!(approx_eq(block0.block_hours, 12.0, 1e-6));
    assert!(
        approx_eq(block0.active_hours_used, 4.0, 0.25),
        "expected ~4.0h active before input exhaustion, got {}",
        block0.active_hours_used
    );
    assert!(
        approx_eq(block0.idle_waste_hours, 8.0, 0.25),
        "expected ~8.0h idle waste in 12h block, got {}",
        block0.idle_waste_hours
    );
    assert!(
        block0
            .stock_requirements
            .iter()
            .any(|r| r.item_id == "MelvorBase:CopperOre" && r.has_p90_shortfall),
        "expected P90 shortfall flag on CopperOre in 12h block"
    );
    assert!(
        !block0.warnings.is_empty(),
        "expected P90 shortfall warning on 12h block"
    );

    // Part 2: Auto-balancer under [6h, 6h, 12h] places unlimited gathering into 12h block and bounded crafting into 6h block(s),
    // strictly reducing idle waste and raising true_xp_per_day & true_net_gp_per_day!
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "MelvorBase:CopperBar".to_string(),
        },
    );
    req.mode = CalcMode::AfkSchedule;
    req.objective = ObjectiveMetric::BestAfkSchedule;
    req.stage1_trials = 16;
    req.stage2_trials = 16;

    let report = runner
        .optimize_afk_schedule(&req, &schedule, &token)
        .expect("optimize_afk_schedule succeeds");

    assert_eq!(report.blocks.len(), 3);
    assert!(approx_eq(report.cycle_hours, 24.0, 1e-6));

    // The 12h block (index 2) must receive the unlimited gathering step (CopperOre) — NOT the bounded craft!
    let block_12h = &report.blocks[2];
    assert!(approx_eq(block_12h.block_hours, 12.0, 1e-6));
    assert!(
        !block_12h.is_input_bounded,
        "auto-balancer must assign unlimited step to 12h block, got {}",
        block_12h.activity_label
    );
    assert!(approx_eq(block_12h.idle_waste_hours, 0.0, 0.1));

    // At least one 6h block runs the bounded crafting step
    assert!(
        report.blocks[0..2]
            .iter()
            .any(|b| b.item_id == "MelvorBase:CopperBar"),
        "expected bounded CopperBar craft in a 6h block"
    );

    let baseline = report
        .baseline_evaluation
        .as_ref()
        .expect("baseline evaluation populated");
    assert!(
        report.total_idle_waste_hours < baseline.total_idle_waste_hours,
        "auto-balanced waste ({}) must be strictly lower than baseline ({})",
        report.total_idle_waste_hours,
        baseline.total_idle_waste_hours
    );
    assert!(
        report.true_total_xp_per_day > baseline.true_total_xp_per_day
            || report.true_xp_per_day > baseline.true_target_xp_per_day,
        "auto-balancer must raise daily XP"
    );
    assert!(
        report.true_net_gp_per_day > baseline.true_net_gp_per_day,
        "auto-balanced GP/day ({}) must exceed baseline ({})",
        report.true_net_gp_per_day,
        baseline.true_net_gp_per_day
    );
}

// ==================== Test 7 ====================

#[test]
fn test_auto_expand_preferred_source_and_optimization() {
    let mut cat = GameCatalog::default();
    add_base_currencies_and_skills(&mut cat);

    cat.items.insert(
        "MelvorBase:IronOre".to_string(),
        make_item("MelvorBase:IronOre", "Iron Ore", 20),
    );
    cat.items.insert(
        "MelvorBase:IronBar".to_string(),
        make_item("MelvorBase:IronBar", "Iron Bar", 100),
    );

    // Source 1: Slow Mining (10s/ore)
    cat.mining_recipes.insert(
        "MelvorBase:SlowIron".to_string(),
        MiningRecipe {
            id: "MelvorBase:SlowIron".to_string(),
            display_name: "Slow Iron".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 10_000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:IronOre".to_string(),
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

    // Source 2: Fast Mining (2s/ore)
    cat.mining_recipes.insert(
        "MelvorBase:FastIron".to_string(),
        MiningRecipe {
            id: "MelvorBase:FastIron".to_string(),
            display_name: "Fast Iron".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:IronOre".to_string(),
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

    // Source 3: Locked Ultra-Fast Mining (requires Level 99 Mining — must NOT be chosen when preview_locked = false!)
    cat.mining_recipes.insert(
        "MelvorBase:LockedIron".to_string(),
        MiningRecipe {
            id: "MelvorBase:LockedIron".to_string(),
            display_name: "Locked Iron".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 100.0,
            base_interval: 500.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:IronOre".to_string(),
                quantity: 1,
            },
            random_products_per_hit: Vec::new(),
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Mining".to_string(),
                    level: 99,
                },
            }],
            display_requirements: Vec::new(),
        },
    );

    // Source 4: Overpriced Shop (0s, 400 GP per ore -> huge negative net GP!)
    cat.shop_purchases.insert(
        "MelvorBase:BuyIron".to_string(),
        ShopPurchase {
            id: "MelvorBase:BuyIron".to_string(),
            display_name: "Overpriced Iron".to_string(),
            icon: String::new(),
            description: None,
            subcategory: "MelvorBase:General".to_string(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:IronOre".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
                bonuses: None,
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![gp(400)],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Root: Iron Bar (1 IronOre -> 1 IronBar, 2s, 40 XP)
    cat.artisan_recipes.insert(
        "MelvorBase:SmeltIronBar".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:SmeltIronBar".to_string(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: "Iron Bar".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 40.0,
            base_interval: 2_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:IronOre".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:IronBar".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let catalog = Arc::new(cat);
    let mut profile = default_test_profile();
    profile.set_skill_level("MelvorBase:Mining", 50); // LockedIron (99) is locked!

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();

    // 1. Unpinned under TrueNetGpPerHr -> picks FastIron (skips LockedIron, SlowIron, and money-losing Shop)
    let mut req_gp = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:IronBar".to_string(),
        },
    );
    req_gp.mode = CalcMode::TargetQuantity(10);
    req_gp.objective = ObjectiveMetric::TrueNetGpPerHr;
    req_gp.stage1_trials = 8;
    req_gp.stage2_trials = 8;

    let rep_gp = runner
        .run_chain_two_stage(&req_gp, &token, |_| {})
        .expect("TrueNetGpPerHr auto-expand succeeds");
    let ore_gp = find_node(&rep_gp.root, "MelvorBase:IronOre").expect("IronOre node");
    assert_eq!(
        ore_gp.source_id,
        "gather:MelvorBase:Mining:MelvorBase:FastIron"
    );

    // 2. Unpinned under FastestTime -> picks 0s ShopPurchase (unlocked & strictly fastest!)
    let mut req_fast = req_gp.clone();
    req_fast.objective = ObjectiveMetric::FastestTime;
    let rep_fast = runner
        .run_chain_two_stage(&req_fast, &token, |_| {})
        .expect("FastestTime auto-expand succeeds");
    let ore_fast = find_node(&rep_fast.root, "MelvorBase:IronOre").expect("IronOre node");
    assert_eq!(ore_fast.source_id, "shop:MelvorBase:BuyIron");

    // 3. Pin preferred_sources to SlowIron -> overrides auto-optimization!
    let mut pref_profile = profile;
    pref_profile.preferred_sources.insert(
        "MelvorBase:IronOre".to_string(),
        "gather:MelvorBase:Mining:MelvorBase:SlowIron".to_string(),
    );
    let mut req_pref = req_gp;
    req_pref.profile = pref_profile;
    let rep_pref = runner
        .run_chain_two_stage(&req_pref, &token, |_| {})
        .expect("preferred_sources override succeeds");
    let ore_pref = find_node(&rep_pref.root, "MelvorBase:IronOre").expect("IronOre node");
    assert_eq!(
        ore_pref.source_id,
        "gather:MelvorBase:Mining:MelvorBase:SlowIron"
    );
}

// ==================== Test 8 ====================

fn build_combat_auto_equip_catalog() -> GameCatalog {
    let mut cat = GameCatalog::default();
    add_base_currencies_and_skills(&mut cat);

    // Minimal combat definitions matching Melvor Idle 2 formulas
    for (i, skill) in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
    ]
    .iter()
    .enumerate()
    {
        cat.combat_levels.insert(
            (*skill).to_string(),
            CombatLevelDef {
                id: (*skill).to_string(),
                skill_id: (*skill).to_string(),
                display_priority: i as i64,
            },
        );
    }

    cat.combat_styles.insert(
        "MelvorBase:Melee".to_string(),
        CombatStyle {
            id: "MelvorBase:Melee".to_string(),
            display_name: "Melee".to_string(),
            icon: String::new(),
            max_hitpoints_level: "MelvorBase:Hitpoints".to_string(),
            max_ward_stat: "MelvorBase:MaximumWard".to_string(),
            armour_stat: "MelvorBase:Armour".to_string(),
            lifesteal_stat: "MelvorBase:Lifesteal".to_string(),
            attack_interval_stat: "MelvorBase:AttackInterval".to_string(),
            accuracy_rating_levels: vec![LevelRatio {
                level_id: "MelvorBase:Attack".to_string(),
                ratio: 1.0,
            }],
            evasion_levels: vec![LevelRatio {
                level_id: "MelvorBase:Defence".to_string(),
                ratio: 1.0,
            }],
            max_hit_formula: Some(TypedData {
                kind: "MelvorBase:StrengthBonus".to_string(),
                data: json!({
                    "StrengthBonusStat": "MelvorBase:MeleeStrengthBonus",
                    "Levels": [{ "Level": "MelvorBase:Strength", "Ratio": 1.0 }]
                }),
            }),
            combat_level_ratios: vec![
                LevelRatio {
                    level_id: "MelvorBase:Attack".to_string(),
                    ratio: 0.325,
                },
                LevelRatio {
                    level_id: "MelvorBase:Strength".to_string(),
                    ratio: 0.325,
                },
                LevelRatio {
                    level_id: "MelvorBase:Defence".to_string(),
                    ratio: 0.25,
                },
            ],
            uses_spells: false,
        },
    );
    cat.attack_stances.insert(
        "MelvorBase:Slash".to_string(),
        AttackStance {
            id: "MelvorBase:Slash".to_string(),
            display_name: "Slash".to_string(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".to_string(),
            accuracy_stat: "MelvorBase:SlashAttackBonus".to_string(),
            evasion_stat: "MelvorBase:SlashDefenceBonus".to_string(),
            experience_gain: vec![DamageExperienceGain {
                skill_id: "MelvorBase:Strength".to_string(),
                experience_per_damage: 0.4,
            }],
            bonuses: None,
        },
    );
    cat.weapon_types.insert(
        "MelvorBase:Sword".to_string(),
        WeaponType {
            id: "MelvorBase:Sword".to_string(),
            display_name: "Sword".to_string(),
            stances: vec!["MelvorBase:Slash".to_string()],
        },
    );

    for (id, is_pct, allow_neg) in [
        ("MelvorBase:AttackInterval", false, false),
        ("MelvorBase:SlashAttackBonus", false, true),
        ("MelvorBase:SlashDefenceBonus", false, true),
        ("MelvorBase:MeleeStrengthBonus", false, true),
        ("MelvorBase:MaximumWard", false, false),
        ("MelvorBase:Armour", false, false),
        ("MelvorBase:Lifesteal", true, false),
    ] {
        cat.combat_stats.insert(
            id.to_string(),
            CombatStatDef {
                id: id.to_string(),
                display_name: id.to_string(),
                display_name_short: None,
                icon: String::new(),
                is_percent: is_pct,
                allow_negative: allow_neg,
                display_priority: 0,
                category: None,
            },
        );
    }

    cat.elements.insert(
        "MelvorBase:Neutral".to_string(),
        NamedIconEntry {
            id: "MelvorBase:Neutral".to_string(),
            display_name: "Neutral".to_string(),
            icon: String::new(),
        },
    );

    cat.attacks.insert(
        "MelvorBase:NormalAttack".to_string(),
        Attack {
            id: "MelvorBase:NormalAttack".to_string(),
            display_name: "Normal".to_string(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:NormalDamage", "Data": { "Percent": 1.0 } }
                }]
            })],
            is_avoidable: true,
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );

    // Equipment Slots
    for (slot_id, fits) in [
        ("MelvorBase:Weapon", "MelvorBase:Weapon"),
        ("MelvorBase:Helmet", "MelvorBase:Helmet"),
        ("MelvorBase:Platebody", "MelvorBase:Platebody"),
        ("MelvorBase:Platelegs", "MelvorBase:Platelegs"),
    ] {
        cat.equipment_slots.insert(
            slot_id.to_string(),
            EquipmentSlot {
                id: slot_id.to_string(),
                display_name: slot_id.to_string(),
                fits_type: fits.to_string(),
                unlock_requirements: Vec::new(),
            },
        );
    }

    // Combat Toolbelt Potion Slot
    cat.toolbelt_slots.insert(
        "MelvorBase:CombatPotionSlot".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:CombatPotionSlot".to_string(),
            display_name: "Combat Potion".to_string(),
            skill_id: Some("MelvorBase:Combat".to_string()),
            fits_type: "MelvorBase:Potion".to_string(),
            unlock_requirements: Vec::new(),
        },
    );

    // Weapon (owned sword)
    let mut sword = make_item("MelvorBase:SteelSword", "Steel Sword", 100);
    sword.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Sword".to_string(),
        damage_type: "MelvorBase:Normal".to_string(),
        elements: vec!["MelvorBase:Neutral".to_string()],
        required_ammo_type: None,
    });
    sword.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".to_string(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([
                ("MelvorBase:AttackInterval".to_string(), 2_000.0),
                ("MelvorBase:MeleeStrengthBonus".to_string(), 30.0),
                ("MelvorBase:SlashAttackBonus".to_string(), 40.0),
            ]),
            power_ratings: BTreeMap::new(),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: None,
        can_equip_quantity: false,
        attacks: vec![AttackChance {
            attack_id: "MelvorBase:NormalAttack".to_string(),
            chance: 1.0,
        }],
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    cat.items.insert(sword.id.clone(), sword);

    // Helper for armour pieces
    let add_armour = |cat: &mut GameCatalog,
                      id: &str,
                      name: &str,
                      slot_type: &str,
                      armour: f64,
                      prot: f64,
                      str_bonus: f64| {
        let mut item = make_item(id, name, 50);
        item.capabilities.equipment = Some(EquipmentCapability {
            equipment_type: slot_type.to_string(),
            occupies_slots: Vec::new(),
            requirements: Vec::new(),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([
                    ("MelvorBase:Armour".to_string(), armour),
                    ("MelvorBase:MeleeStrengthBonus".to_string(), str_bonus),
                ]),
                power_ratings: BTreeMap::new(),
                protection_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), prot)]),
            },
            bonuses: None,
            can_equip_quantity: false,
            attacks: Vec::new(),
            ammo_type: None,
            consumes_on: Vec::new(),
        });
        cat.items.insert(item.id.clone(), item);
    };

    // 1. Glass Cannon gear (high Strength = +20 each, ZERO Armour/Protection -> dies to boss one-shot!)
    add_armour(
        &mut cat,
        "MelvorBase:GlassHelm",
        "Glass Cannon Helm",
        "MelvorBase:Helmet",
        0.0,
        0.0,
        20.0,
    );
    add_armour(
        &mut cat,
        "MelvorBase:GlassBody",
        "Glass Cannon Body",
        "MelvorBase:Platebody",
        0.0,
        0.0,
        20.0,
    );
    add_armour(
        &mut cat,
        "MelvorBase:GlassLegs",
        "Glass Cannon Legs",
        "MelvorBase:Platelegs",
        0.0,
        0.0,
        20.0,
    );

    // 2. Plain Defensive gear (Prot=20 each vs Boss Power=40 -> 3 pieces = 60/100 = 60% Res -> 260*0.40 = 104 < 125 SAFE;
    //    swapping even 1 piece for Glass drops Prot to 40/80 = 50% -> 260*0.50 = 130 >= 125 LETHAL!)
    add_armour(
        &mut cat,
        "MelvorBase:PlainDefHelm",
        "Plain Def Helm",
        "MelvorBase:Helmet",
        40.0,
        20.0,
        5.0,
    );
    add_armour(
        &mut cat,
        "MelvorBase:PlainDefBody",
        "Plain Def Body",
        "MelvorBase:Platebody",
        40.0,
        20.0,
        5.0,
    );
    add_armour(
        &mut cat,
        "MelvorBase:PlainDefLegs",
        "Plain Def Legs",
        "MelvorBase:Platelegs",
        40.0,
        20.0,
        5.0,
    );

    // 3. 3-piece Guardian Set (individually LESS Protection & Str than PlainDef so greedy single-slot swaps miss it,
    //    BUT 3-piece Equipment Set Bonus grants -50% PercentDamageTaken + +60% PercentMaxHit -> 100% safe AND highest safe DPS!)
    add_armour(
        &mut cat,
        "MelvorBase:GuardianHelm",
        "Guardian Helm",
        "MelvorBase:Helmet",
        25.0,
        5.0,
        2.0,
    );
    add_armour(
        &mut cat,
        "MelvorBase:GuardianBody",
        "Guardian Body",
        "MelvorBase:Platebody",
        25.0,
        5.0,
        2.0,
    );
    add_armour(
        &mut cat,
        "MelvorBase:GuardianLegs",
        "Guardian Legs",
        "MelvorBase:Platelegs",
        25.0,
        5.0,
        2.0,
    );

    cat.equipment_set_bonuses.insert(
        "MelvorBase:GuardianSet".to_string(),
        EquipmentSetBonus {
            id: "MelvorBase:GuardianSet".to_string(),
            display_name: "Guardian Set".to_string(),
            items: vec![
                "MelvorBase:GuardianHelm".to_string(),
                "MelvorBase:GuardianBody".to_string(),
                "MelvorBase:GuardianLegs".to_string(),
            ],
            bonuses: vec![EquipmentSetBonusTier {
                item_count: 3,
                modifiers: ModifierBundle {
                    global: Vec::new(),
                    component: vec![
                        comp_mod(
                            "MelvorBase:Character",
                            "PercentDamageTaken",
                            -0.50,
                            Some(char_ctx("Player")),
                        ),
                        comp_mod(
                            "MelvorBase:Character",
                            "PercentMaxHit",
                            0.60,
                            Some(char_ctx("Player")),
                        ),
                    ],
                    combat_effect: Vec::new(),
                },
            }],
        },
    );

    // Foods & Potion
    let mut basic_food = make_item("MelvorBase:BasicFood", "Basic Food", 5);
    basic_food.capabilities.food = Some(FoodCapability {
        base_healing: 60,
        bonuses: None,
    });
    cat.items.insert(basic_food.id.clone(), basic_food);

    let mut super_food = make_item("MelvorBase:SuperFood", "Super Food", 25);
    super_food.capabilities.food = Some(FoodCapability {
        base_healing: 250,
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:CombatFood",
                "FlatAutoEatThreshold",
                0.15,
                None,
            )],
            combat_effect: Vec::new(),
        }),
    });
    cat.items.insert(super_food.id.clone(), super_food);

    let mut dmg_potion = make_item("MelvorBase:DamagePotion", "Damage Potion", 20);
    dmg_potion.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:CombatPotionSlot".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:Character",
                "PercentMaxHit",
                0.20,
                Some(char_ctx("Player")),
            )],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:EnemyKilled".to_string(),
            data: json!({}),
        }],
    });
    cat.items.insert(dmg_potion.id.clone(), dmg_potion);

    // Heavy Boss Enemy: hits for ~170 raw damage (Player HP=500 -> Auto-Eat threshold = 125 HP).
    // - With Glass Cannon (Armour 0): effective max hit ~170 >= 125 -> LETHAL ONE-SHOT!
    // - With Plain Defensive (Armour 120): effective max hit ~50 < 125 -> SAFE!
    // - With Guardian 3-piece Set (Armour 75 + 150 = 225, +35% Max Hit): effective max hit ~1 < 125 -> SAFE AND HIGHEST DPS!
    cat.enemies.insert(
        "MelvorBase:HeavyBoss".to_string(),
        Enemy {
            id: "MelvorBase:HeavyBoss".to_string(),
            display_name: "Heavy Boss".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([
                ("MelvorBase:Attack".to_string(), 40),
                ("MelvorBase:Strength".to_string(), 40),
                ("MelvorBase:Defence".to_string(), 30),
                ("MelvorBase:Hitpoints".to_string(), 40),
            ]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([
                    ("MelvorBase:AttackInterval".to_string(), 2_500.0),
                    ("MelvorBase:MeleeStrengthBonus".to_string(), 135.0),
                    ("MelvorBase:SlashAttackBonus".to_string(), 200.0),
                ]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 40.0)]),
                protection_ratings: BTreeMap::new(),
            },
            damage_type: Some("MelvorBase:Normal".to_string()),
            element: Some("MelvorBase:Neutral".to_string()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Slash".to_string(),
                weight: 100.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "MelvorBase:NormalAttack".to_string(),
                chance: 1.0,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );
    cat.combat_areas.insert(
        "MelvorBase:BossArena".to_string(),
        CombatArea {
            id: "MelvorBase:BossArena".to_string(),
            display_name: "Boss Arena".to_string(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["MelvorBase:HeavyBoss".to_string()],
            passives: Vec::new(),
            effect: None,
            rewards: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    cat.acquisition_index = AcquisitionIndex::build(&cat);
    cat
}

#[test]
fn test_auto_equip_best_owned_respects_set_bonuses_and_safe_autoeat() {
    let catalog = Arc::new(build_combat_auto_equip_catalog());
    let mut profile = default_test_profile();
    profile.set_skill_level("MelvorBase:Hitpoints", 50); // 500 HP, threshold = 125 HP
    profile.set_skill_level("MelvorBase:Attack", 50);
    profile.set_skill_level("MelvorBase:Strength", 50);
    profile.set_skill_level("MelvorBase:Defence", 50);

    for item_id in [
        "MelvorBase:SteelSword",
        "MelvorBase:GlassHelm",
        "MelvorBase:GlassBody",
        "MelvorBase:GlassLegs",
        "MelvorBase:PlainDefHelm",
        "MelvorBase:PlainDefBody",
        "MelvorBase:PlainDefLegs",
        "MelvorBase:GuardianHelm",
        "MelvorBase:GuardianBody",
        "MelvorBase:GuardianLegs",
    ] {
        profile.owned_pool.mark_owned(item_id);
    }
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:BasicFood", 10_000);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:SuperFood", 10_000);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:DamagePotion", 1_000);

    // Start player in unsafe Glass Cannon gear with BasicFood and NO potion
    let mut base_loadout = SkillLoadout::default();
    base_loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:SteelSword".to_string(),
    );
    base_loadout.equipment.insert(
        "MelvorBase:Helmet".to_string(),
        "MelvorBase:GlassHelm".to_string(),
    );
    base_loadout.equipment.insert(
        "MelvorBase:Platebody".to_string(),
        "MelvorBase:GlassBody".to_string(),
    );
    base_loadout.equipment.insert(
        "MelvorBase:Platelegs".to_string(),
        "MelvorBase:GlassLegs".to_string(),
    );
    base_loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:BasicFood",
        DepletionMode::Infinite,
    ));
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), base_loadout.clone());

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let target = AutoEquipTarget::Combat(CombatTarget::Enemy("MelvorBase:HeavyBoss".to_string()));

    // 1. include_consumables = false: MUST pick safe 3-piece GuardianSet, 0% death, and NOT touch food/potion!
    let res_no_cons = runner.auto_equip_best_owned(
        &profile,
        &target,
        AutoEquipGoal::BestCombatSafeAutoEat,
        false,
    );
    assert!(
        res_no_cons.baseline_lethal_oneshot_warning || res_no_cons.baseline_death_probability > 0.0,
        "glass cannon baseline must be flagged unsafe"
    );
    assert!(
        approx_eq(res_no_cons.recommended_death_probability, 0.0, 1e-9),
        "recommended safe loadout must have 0% death probability, got {}",
        res_no_cons.recommended_death_probability
    );
    assert!(!res_no_cons.recommended_lethal_oneshot_warning);
    assert!(
        res_no_cons
            .active_set_bonuses
            .contains(&"MelvorBase:GuardianSet".to_string()),
        "expected 3-piece GuardianSet bonus to be active, got {:?}",
        res_no_cons.active_set_bonuses
    );
    assert!(!res_no_cons.consumables_modified);
    assert_eq!(res_no_cons.recommended_loadout.food, base_loadout.food);
    assert_eq!(res_no_cons.recommended_loadout.potion, base_loadout.potion);

    // 2. include_consumables = true: swaps in DamagePotion (higher safe DPS!) while keeping 0% death!
    let res_with_cons = runner.auto_equip_best_owned(
        &profile,
        &target,
        AutoEquipGoal::BestCombatSafeAutoEat,
        true,
    );
    assert!(approx_eq(
        res_with_cons.recommended_death_probability,
        0.0,
        1e-9
    ));
    assert!(!res_with_cons.recommended_lethal_oneshot_warning);
    assert!(res_with_cons.consumables_modified);
    assert_eq!(
        res_with_cons
            .recommended_loadout
            .potion
            .as_ref()
            .map(|p| p.item_id.as_str()),
        Some("MelvorBase:DamagePotion")
    );
    assert!(res_with_cons.recommended_actions_per_hr > res_no_cons.recommended_actions_per_hr);
}

// ==================== Test 9 ====================

#[test]
fn test_alternative_dropdown_deltas_and_two_stage_cancellation() {
    let mut cat = build_supply_chain_catalog();

    // Add a slower alternative Mining source and a Shop source for CopperOre
    cat.mining_recipes.insert(
        "MelvorBase:SlowCopper".to_string(),
        MiningRecipe {
            id: "MelvorBase:SlowCopper".to_string(),
            display_name: "Slow Copper".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 8_000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:CopperOre".to_string(),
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
    cat.shop_purchases.insert(
        "MelvorBase:BuyCopperOre".to_string(),
        ShopPurchase {
            id: "MelvorBase:BuyCopperOre".to_string(),
            display_name: "Buy Copper Ore".to_string(),
            icon: String::new(),
            description: None,
            subcategory: "MelvorBase:General".to_string(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:CopperOre".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
                bonuses: None,
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![gp(20)],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let catalog = Arc::new(cat);
    let profile = default_test_profile();
    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();

    // Base request: CopperBar (currently auto-selects MineCopper for TrueNetGpPerHr)
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "MelvorBase:CopperBar".to_string(),
        },
    );
    req.mode = CalcMode::TargetQuantity(20);
    req.objective = ObjectiveMetric::TrueNetGpPerHr;
    req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req.stage1_trials = 16;
    req.stage2_trials = 32;

    // 1. Two-stage progress events order check
    let events: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let events_cb = Arc::clone(&events);
    let baseline = runner
        .run_chain_two_stage(&req, &token, move |ev| {
            let tag = match ev {
                SimProgressEvent::Stage1Complete { .. } => "stage1",
                SimProgressEvent::Stage2Progress { .. } => "progress",
                SimProgressEvent::Stage2Complete { .. } => "stage2",
            };
            events_cb.lock().unwrap().push(tag.to_string());
        })
        .expect("baseline run succeeds");
    {
        let evs = events.lock().unwrap();
        assert_eq!(evs.first().map(String::as_str), Some("stage1"));
        assert_eq!(evs.last().map(String::as_str), Some("stage2"));
    }

    // 2. Alternative dropdown previews for CopperOre node
    let ore_node = find_node(&baseline.root, "MelvorBase:CopperOre").expect("CopperOre node");
    let previews = runner
        .preview_node_alternatives(&req, &ore_node.node_path, &token)
        .expect("preview_node_alternatives succeeds");

    let cur = previews
        .iter()
        .find(|p| p.is_current_selection)
        .expect("current selection present");
    assert!(approx_eq(cur.delta.delta_time_hours, 0.0, 1e-9));
    assert!(approx_eq(cur.delta.delta_target_xp_per_hr, 0.0, 1e-9));
    assert!(approx_eq(cur.delta.delta_net_gp_per_hr, 0.0, 1e-9));
    assert!(approx_eq(cur.delta.delta_death_pct, 0.0, 1e-9));

    let slow = previews
        .iter()
        .find(|p| p.source_id == "gather:MelvorBase:Mining:MelvorBase:SlowCopper")
        .expect("SlowCopper alternative present");
    assert!(slow.delta.delta_time_hours > 0.0, "slower mining adds time");
    assert!(
        slow.delta.delta_target_xp_per_hr < 0.0,
        "slower mining lowers effective Smithing XP/hr"
    );

    let shop = previews
        .iter()
        .find(|p| p.source_id == "shop:MelvorBase:BuyCopperOre")
        .expect("BuyCopperOre shop alternative present");
    assert!(
        shop.delta.delta_time_hours < 0.0,
        "shop removes mining time"
    );
    assert!(
        shop.delta.delta_target_xp_per_hr > 0.0,
        "shop raises effective Smithing XP/hr"
    );
    assert!(
        shop.delta.delta_net_gp_per_hr < 0.0,
        "paying 40 GP for ore on a 35 GP bar lowers Net GP/hr"
    );

    // Cross-check exact delta parity against direct run with SlowCopper override
    let mut req_slow = req.clone();
    req_slow.stage2_trials = req.stage1_trials;
    req_slow.node_overrides.insert(
        ore_node.node_path_key.clone(),
        ChainNodeOverride {
            source_id: Some("gather:MelvorBase:Mining:MelvorBase:SlowCopper".to_string()),
            ..ChainNodeOverride::default()
        },
    );
    let rep_slow = runner
        .run_chain_two_stage(&req_slow, &token, |_| {})
        .expect("direct SlowCopper run succeeds");
    assert!(approx_eq(
        slow.delta.delta_time_hours,
        rep_slow.denominator_hours - baseline.denominator_hours,
        1e-6
    ));
    assert!(approx_eq(
        slow.delta.delta_target_xp_per_hr,
        rep_slow.effective_target_xp_per_hr - baseline.effective_target_xp_per_hr,
        1e-4
    ));
    assert!(approx_eq(
        slow.delta.delta_net_gp_per_hr,
        rep_slow.true_net_gp_per_hr - baseline.true_net_gp_per_hr,
        1e-4
    ));

    // 3. Atomic cancellation of an in-flight 10,000-trial run!
    let mut req_10k = req.clone();
    req_10k.mode = CalcMode::TargetQuantity(200);
    req_10k.stage1_trials = 64;
    req_10k.stage2_trials = 10_000;

    let cancel_token = SimJobToken::new();
    let bumper = cancel_token.clone();
    let saw_stage2_complete = Arc::new(AtomicBool::new(false));
    let saw_stage2_cb = Arc::clone(&saw_stage2_complete);
    let max_trials_reported = Arc::new(AtomicUsize::new(0));
    let max_trials_cb = Arc::clone(&max_trials_reported);

    let started = Instant::now();
    let res_cancelled = runner.run_chain_two_stage(&req_10k, &cancel_token, move |ev| match ev {
        SimProgressEvent::Stage1Complete {
            trials_completed, ..
        } => {
            max_trials_cb.store(trials_completed, Ordering::SeqCst);
            // Bump token right after Stage 1 completes to abort Stage 2 immediately!
            bumper.bump();
        }
        SimProgressEvent::Stage2Progress {
            trials_completed, ..
        } => {
            max_trials_cb.store(trials_completed, Ordering::SeqCst);
            bumper.bump();
        }
        SimProgressEvent::Stage2Complete { .. } => {
            saw_stage2_cb.store(true, Ordering::SeqCst);
        }
    });
    let elapsed = started.elapsed();

    assert_eq!(res_cancelled, Err(SimError::Cancelled));
    assert!(
        !saw_stage2_complete.load(Ordering::SeqCst),
        "cancelled 10k job must NEVER emit Stage2Complete"
    );
    assert!(
        max_trials_reported.load(Ordering::SeqCst) < 10_000,
        "cancelled job should abort well before 10,000 trials"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "cancellation should be immediate, took {:?}",
        elapsed
    );

    // Also test cross-thread bump mid-flight during 10,000 trials!
    let thread_token = SimJobToken::new();
    let thread_bumper = thread_token.clone();
    let runner_arc = Arc::new(runner);
    let runner_bg = Arc::clone(&runner_arc);
    let req_bg = req_10k.clone();
    let handle =
        std::thread::spawn(move || runner_bg.run_chain_two_stage(&req_bg, &thread_token, |_| {}));
    std::thread::sleep(Duration::from_millis(5));
    thread_bumper.bump();
    let bg_res = handle.join().expect("worker thread joined");
    assert!(
        matches!(bg_res, Err(SimError::Cancelled) | Ok(_)),
        "concurrent bump must cleanly either cancel or finish safely without panic"
    );
}

// ==================== Test 10: Live Steam MelvorBase.json Integration ====================

fn load_live_catalog() -> Option<Arc<GameCatalog>> {
    static LIVE: OnceLock<Option<Arc<GameCatalog>>> = OnceLock::new();
    LIVE.get_or_init(|| {
        let install = detect_melvor_install(None).ok()?;
        let tmp = TempDir::new().ok()?;
        let bundle: ExtractedBundle = extract_game_bundle(&install, tmp.path()).ok()?;
        let cat = load_catalog(&bundle).ok()?;
        Some(Arc::new(cat))
    })
    .clone()
}

#[test]
fn test_live_catalog_supply_chain_rankings_auto_equip_and_combat_lab() {
    let Some(catalog) = load_live_catalog() else {
        eprintln!("Skipping live catalog test (Melvor Idle 2 Steam install not detected)");
        return;
    };

    // Build a mid-level player profile unlocked for starter skills & combat
    let mut profile = PlayerProfile::default();
    for skill_id in catalog.skills.keys() {
        profile.set_skill_level(skill_id, 30);
    }
    for plot_id in catalog.farming_plots.keys().take(4) {
        profile.farming.unlocked_plots.insert(plot_id.clone());
    }
    profile.sync_unlock_mirrors();

    // Give some owned starter equipment & food if present
    for (item_id, item) in &catalog.items {
        if item.capabilities.food.is_some() {
            profile.owned_pool.set_consumable_quantity(item_id, 5_000);
            break;
        }
    }
    let mut eq_added = 0usize;
    for (item_id, item) in &catalog.items {
        if item.capabilities.equipment.is_some() && eq_added < 30 {
            profile.owned_pool.mark_owned(item_id);
            eq_added += 1;
        }
    }

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();

    // 1. Live Smithing chain (prefer Bronze Dagger / Bronze Bar Ore -> Bar -> Item, else first unlocked)
    let lookup = catalog.acquisition_index.lookup();
    let smith_recipe = catalog
        .artisan_recipes
        .values()
        .find(|r| {
            r.skill_id == "MelvorBase:Smithing"
                && r.id.contains("Bronze")
                && !r.products.is_empty()
                && !r.ingredients.items.is_empty()
                && mi2_data::requirements::evaluate_requirements_with_lookup(
                    &r.requirements,
                    &profile,
                    lookup,
                )
                .is_unlocked()
        })
        .or_else(|| {
            catalog.artisan_recipes.values().find(|r| {
                r.skill_id == "MelvorBase:Smithing"
                    && !r.products.is_empty()
                    && !r.ingredients.items.is_empty()
                    && mi2_data::requirements::evaluate_requirements_with_lookup(
                        &r.requirements,
                        &profile,
                        lookup,
                    )
                    .is_unlocked()
            })
        })
        .expect("live unlocked Smithing recipe exists");
    let target_item_id = smith_recipe.products[0].item_id.clone();

    let mut chain_req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: target_item_id.clone(),
        },
    );
    chain_req.mode = CalcMode::TargetQuantity(10);
    chain_req.stage1_trials = 64;
    chain_req.stage2_trials = 256;

    let t0 = Instant::now();
    let chain_rep = runner
        .run_chain_two_stage(&chain_req, &token, |_| {})
        .expect("live Smithing chain succeeds");
    let chain_ms = t0.elapsed().as_millis();
    assert!(chain_rep.active_hours > 0.0);
    assert!(chain_rep.effective_target_xp_per_hr > 0.0);
    assert_eq!(chain_rep.net_gp_per_hr_dist.histogram.len(), 24);
    eprintln!(
        "[LIVE SMOKE] Smithing chain `{}` (256 trials): {} ms, true_net_gp/hr={:.1}, eff_xp/hr={:.1}",
        target_item_id,
        chain_ms,
        chain_rep.true_net_gp_per_hr,
        chain_rep.effective_target_xp_per_hr
    );

    // 2. Alternative previews on root or first child
    let t_alt = Instant::now();
    let preview_path = chain_rep
        .root
        .children
        .first()
        .map(|c| c.node_path.clone())
        .unwrap_or_else(|| chain_rep.root.node_path.clone());
    let alts = runner
        .preview_node_alternatives(&chain_req, &preview_path, &token)
        .expect("live alternative previews succeed");
    assert!(!alts.is_empty());
    eprintln!(
        "[LIVE SMOKE] preview_node_alternatives ({} alts on {:?}): {} ms",
        alts.len(),
        preview_path,
        t_alt.elapsed().as_millis()
    );

    // 3. Skill Rankings: Firemaking & Farming — verify ZERO FiremakingBonfire / Distillery!
    let t_fm = Instant::now();
    let batches_seen = AtomicUsize::new(0);
    let fm_rows = runner
        .rank_skill_methods(
            Some("MelvorBase:Firemaking"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            false,
            &token,
            |batch| {
                if !batch.is_empty() {
                    batches_seen.fetch_add(1, Ordering::SeqCst);
                }
            },
        )
        .expect("Firemaking rankings succeed");
    assert!(!fm_rows.is_empty());
    assert!(batches_seen.load(Ordering::SeqCst) >= 1);
    for row in &fm_rows {
        assert!(!row.target_id.contains("Bonfire"));
    }
    eprintln!(
        "[LIVE SMOKE] rank_skill_methods Firemaking ({} rows): {} ms",
        fm_rows.len(),
        t_fm.elapsed().as_millis()
    );

    let t_farm = Instant::now();
    let farm_rows = runner
        .rank_skill_methods(
            Some("MelvorBase:Farming"),
            ObjectiveMetric::TrueNetGpPerHr,
            true,
            &token,
            |_| {},
        )
        .expect("Farming schedule-aware rankings succeed");
    for row in &farm_rows {
        assert!(!row.target_id.contains("Distillery"));
    }
    eprintln!(
        "[LIVE SMOKE] rank_skill_methods Farming ({} rows, schedule_aware): {} ms",
        farm_rows.len(),
        t_farm.elapsed().as_millis()
    );

    // 4. Auto-Equip Best Owned on live Golbin & verify zero disabled slots
    let t_ae = Instant::now();
    let enemy_id = if catalog.enemies.contains_key("MelvorBase:Golbin") {
        "MelvorBase:Golbin".to_string()
    } else {
        catalog.enemies.keys().next().unwrap().clone()
    };
    let ae = runner.auto_equip_best_owned(
        &profile,
        &AutoEquipTarget::Combat(CombatTarget::Enemy(enemy_id.clone())),
        AutoEquipGoal::BestCombatSafeAutoEat,
        false,
    );
    assert!(
        !ae.recommended_loadout
            .equipment
            .contains_key("MelvorBase:RingSlot2")
    );
    assert!(
        !ae.recommended_loadout
            .prayers
            .contains_key("MelvorBase:UniqueCombatSlot")
    );
    eprintln!(
        "[LIVE SMOKE] auto_equip_best_owned ({} candidates): {} ms",
        ae.candidates_evaluated,
        t_ae.elapsed().as_millis()
    );

    // 5. Combat Lab on live enemy
    let t_lab = Instant::now();
    let lab_req = CombatLabRequest {
        profile: profile.clone(),
        target: CombatTarget::Enemy(enemy_id),
        loadout_override: Some(ae.recommended_loadout),
        duration_hours: 0.5,
        trials: 32,
        ..CombatLabRequest::default()
    };
    let lab_rep = runner
        .run_combat_lab(&lab_req, &token)
        .expect("live Combat Lab succeeds");
    assert!(lab_rep.encounter_summary.is_some());
    assert!(lab_rep.kills_per_hr > 0.0);
    assert_eq!(lab_rep.kills_per_hr_dist.histogram.len(), 24);
    eprintln!(
        "[LIVE SMOKE] run_combat_lab (32 trials): {} ms",
        t_lab.elapsed().as_millis()
    );

    // 6. AFK Schedule Optimizer on live chain
    let t_sched = Instant::now();
    let sched_rep = runner
        .optimize_afk_schedule(
            &chain_req,
            &AfkSchedule::Repeating(vec![6.0, 6.0, 12.0]),
            &token,
        )
        .expect("live AFK schedule optimization succeeds");
    assert_eq!(sched_rep.blocks.len(), 3);
    assert!(approx_eq(sched_rep.cycle_hours, 24.0, 1e-6));
    eprintln!(
        "[LIVE SMOKE] optimize_afk_schedule [6h, 6h, 12h]: {} ms",
        t_sched.elapsed().as_millis()
    );

    // Verify clean BTreeSet import usage if needed
    let _: BTreeSet<String> = BTreeSet::new();
}

#[test]
fn test_calc_modes_max_from_stock_target_level_and_offline_cap() {
    let catalog = Arc::new(build_supply_chain_catalog());
    let mut profile = default_test_profile();
    // 100 CopperOre + 50 ShopFlux in bank => max 50 CopperBar => max 25 CopperSwordDry!
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:CopperOre", 100);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:ShopFlux", 50);

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();

    // 1. Multi-step MaxFromStock converts banked CopperOre -> CopperBar -> CopperSwordDry
    let mut req_max = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:CopperSwordDry".to_string(),
        },
    );
    req_max.mode = CalcMode::MaxFromStock;
    req_max.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req_max.stage1_trials = 8;
    req_max.stage2_trials = 8;

    let rep_max = runner
        .run_chain_two_stage(&req_max, &token, |_| {})
        .expect("MaxFromStock multi-step succeeds");
    assert!(
        approx_eq(rep_max.output_quantity, 25.0, 1e-6),
        "expected 25 CopperSwordDry from 100 CopperOre + 50 Flux, got {}",
        rep_max.output_quantity
    );
    assert!(rep_max.banked_gp > 0.0);

    // 2. TargetXp (+300 Smithing XP) on CopperBar (30 XP/bar => 10 bars!)
    let mut req_xp = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:CopperBar".to_string(),
        },
    );
    req_xp.mode = CalcMode::TargetXp {
        skill_id: Some("MelvorBase:Smithing".to_string()),
        xp_gain: 300.0,
    };
    req_xp.stage1_trials = 8;
    req_xp.stage2_trials = 8;
    let rep_xp = runner
        .run_chain_two_stage(&req_xp, &token, |_| {})
        .expect("TargetXp succeeds");
    let smith_xp = rep_xp
        .xp_by_skill
        .get("MelvorBase:Smithing")
        .copied()
        .unwrap_or(0.0);
    assert!((300.0 - 1e-6..=330.0).contains(&smith_xp));

    // 3. Offline cap enforcement in SingleWindow(24h, cap=12h)
    let capped_sched = AfkSchedule::SingleWindow {
        hours: 24.0,
        offline_cap_hours: Some(12.0),
    };
    let gather_req = ChainRequest::new(
        profile,
        ChainTarget::SkillAction(SkillActionTarget::Mining {
            recipe_id: "MelvorBase:MineCopper".to_string(),
        }),
    );
    let sched_rep = runner
        .optimize_afk_schedule(&gather_req, &capped_sched, &token)
        .expect("offline-capped single window succeeds");
    assert_eq!(sched_rep.blocks.len(), 1);
    assert!(approx_eq(sched_rep.blocks[0].active_hours_used, 12.0, 0.05));
    assert!(approx_eq(
        sched_rep.blocks[0].offline_cap_waste_hours,
        12.0,
        1e-6
    ));
    assert!(approx_eq(sched_rep.blocks[0].idle_waste_hours, 12.0, 0.05));
}
