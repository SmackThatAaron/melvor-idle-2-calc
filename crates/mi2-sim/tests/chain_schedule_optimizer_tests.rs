use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use mi2_data::acquisition::{AcquisitionIndex, SourceKind};
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, FarmingPlotAssignment, PlayerProfile,
    RanchingAnimalSlot, RanchingEnclosureAssignment, SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, Attack, AttackChance, AttackStance, ChanceItemQty, CombatArea, CombatLevelDef,
    CombatStatDef, CombatStatsBlock, CombatStyle, ComponentModifier, CostBundle, Currency,
    CurrencyQty, CurrencyRange, DamageExperienceGain, DropPool, Dungeon, DungeonWave,
    DungeonWaveEnemy, Enemy, EnemyStanceWeight, EquipmentCapability, EquipmentSetBonus,
    EquipmentSetBonusTier, EquipmentSlot, FarmingCategory, FarmingPlot, FarmingRecipe,
    FoodCapability, GameCatalog, HerbloreRecipe, Item, ItemCapabilities, ItemQty, LevelRatio,
    MagicSpell, MiningRecipe, ModifierBundle, NamedIconEntry, Prayer, PrayerSlot, RanchingAnimal,
    RanchingAnimalVariant, RanchingEnclosure, RanchingLand, RanchingVariantRef, ShopCategory,
    ShopProvides, ShopPurchase, ShopSubcategory, Skill, SlayerMaster, StatKey, ThievingLocation,
    ThievingRecipe, ToolbeltCapability, ToolbeltSlot, TypedData, WeaponCapability, WeaponType,
    WeightedItemDrop, load_catalog,
};
use mi2_pck::steam::detect_melvor_install;
use mi2_pck::{ExtractedBundle, extract_game_bundle};
use mi2_sim::chain::{
    CalcMode, ChainNodeOverride, ChainRequest, ChainTarget, NodeReport, ObjectiveMetric,
    RateDenominator,
};
use mi2_sim::combat::CombatTarget;
use mi2_sim::optimizer::{AutoEquipGoal, AutoEquipTarget};
use mi2_sim::passive::{PassiveDemand, partition_passive_slots, simulate_passive_trial};
use mi2_sim::runner::{CombatLabRequest, SimError, SimJobToken, SimProgressEvent, SimRunner};
use mi2_sim::schedule::{ScheduleStepCandidate, evaluate_afk_schedule_plan};
use mi2_sim::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, simulate_skill_trial,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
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
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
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
            goal_categories: Vec::new(),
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
            goal_categories: Vec::new(),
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
            goal_categories: Vec::new(),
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
            goal_categories: Vec::new(),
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
            goal_categories: Vec::new(),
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
            goal_categories: Vec::new(),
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
            goal_categories: Vec::new(),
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
        bonuses_component: None,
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
            goal_categories: Vec::new(),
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
            goal_categories: Vec::new(),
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
            goal_categories: Vec::new(),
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
            applies_to: Vec::new(),
        },
    );

    // Foods & Potion
    let mut basic_food = make_item("MelvorBase:BasicFood", "Basic Food", 5);
    basic_food.capabilities.food = Some(FoodCapability {
        base_healing: 60,
        bonuses: None,
        bonuses_component: None,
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
        bonuses_component: None,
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

    let chain_rep = runner
        .run_chain_two_stage(&chain_req, &token, |_| {})
        .expect("live Smithing chain succeeds");
    assert!(chain_rep.active_hours > 0.0);
    assert!(chain_rep.effective_target_xp_per_hr > 0.0);
    assert_eq!(chain_rep.net_gp_per_hr_dist.histogram.len(), 24);

    // 2. Alternative previews on root or first child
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

    // 3. Skill Rankings: Firemaking & Farming — verify ZERO FiremakingBonfire / Distillery!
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

    // 4. Auto-Equip Best Owned on live Golbin & verify zero disabled slots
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

    // 5. Combat Lab on live enemy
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

    // 6. AFK Schedule Optimizer on live chain
    let sched_rep = runner
        .optimize_afk_schedule(
            &chain_req,
            &AfkSchedule::Repeating(vec![6.0, 6.0, 12.0]),
            &token,
        )
        .expect("live AFK schedule optimization succeeds");
    assert_eq!(sched_rep.blocks.len(), 3);
    assert!(approx_eq(sched_rep.cycle_hours, 24.0, 1e-6));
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

// ==================== Round 1 Code Review Regression Tests (Findings #1-#9) ====================

#[test]
fn test_review1_infinite_consumable_ignores_rune_deplete_mode() {
    let catalog = Arc::new(build_supply_chain_catalog());
    let mut profile = default_test_profile();
    // Tiny consumable stock (only 3 potions) while rune_depletion_mode == Deplete!
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:SmithingPotion", 3);

    let smith_lo = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:SmithingPotion".to_string(),
            depletion_mode: DepletionMode::Infinite,
            quantity_override: None,
            enabled: true,
        }),
        rune_depletion_mode: DepletionMode::Deplete,
        ..SkillLoadout::default()
    };
    profile
        .skill_loadouts
        .insert("MelvorBase:Smithing".to_string(), smith_lo.clone());

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();

    // 1. Chain execution: Infinite potion on BOTH CopperSwordDry and child CopperBar must NOT
    //    drain shared stock or mark depleted_mid_run even though rune_depletion_mode == Deplete!
    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:CopperSwordDry".to_string(),
        },
    );
    req.mode = CalcMode::TargetQuantity(10);
    req.stage1_trials = 8;
    req.stage2_trials = 8;

    let rep = runner
        .run_chain_two_stage(&req, &token, |_| {})
        .expect("chain with Infinite potion and Deplete runes succeeds");
    let sword_pot = rep
        .root
        .consumables
        .iter()
        .find(|s| s.item_id == "MelvorBase:SmithingPotion")
        .expect("root tracks SmithingPotion");
    assert!(!sword_pot.depleted_mid_run);
    assert!(sword_pot.total_consumed >= 10.0);

    let bar_node = find_node(&rep.root, "MelvorBase:CopperBar").expect("CopperBar child exists");
    let bar_pot = bar_node
        .consumables
        .iter()
        .find(|s| s.item_id == "MelvorBase:SmithingPotion")
        .expect("bar tracks SmithingPotion");
    assert!(!bar_pot.depleted_mid_run);

    // 2. AFK Schedule evaluation: Infinite potion with stock=3 and rune_depletion_mode=Deplete
    //    must emit ZERO P90 shortfall warnings!
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:CopperOre", 50_000);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:ShopFlux", 50_000);
    let step = ScheduleStepCandidate {
        node_path_key: "root".to_string(),
        item_id: "MelvorBase:CopperBar".to_string(),
        activity_label: "Smelt Copper Bar".to_string(),
        target: ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Smithing".to_string(),
            recipe_id: "MelvorBase:SmeltCopperBar".to_string(),
            alternative_reward_mode_id: None,
        }),
        loadout: smith_lo,
        is_input_bounded: true,
    };
    let sched_eval = evaluate_afk_schedule_plan(
        &catalog,
        &profile,
        &AfkSchedule::SingleWindow {
            hours: 2.0,
            offline_cap_hours: None,
        },
        &[step],
        Some("MelvorBase:Smithing"),
        8,
        42,
        None,
        &token,
    )
    .expect("schedule evaluation succeeds");
    assert!(
        sched_eval.p90_shortfall_warnings.is_empty(),
        "Infinite potion must not create AFK shortfall warnings: {:?}",
        sched_eval.p90_shortfall_warnings
    );
    let pot_req = sched_eval.blocks[0]
        .stock_requirements
        .iter()
        .find(|r| r.item_id == "MelvorBase:SmithingPotion")
        .expect("potion P90 requirement tracked");
    assert!(!pot_req.has_p90_shortfall);
    assert!(approx_eq(pot_req.p90_shortfall, 0.0, 1e-6));
}

#[test]
fn test_review2_manual_farming_ranking_uses_wall_clock_hours() {
    let mut cat = build_supply_chain_catalog();
    // Tune FarmHerb to exact 1.0h growth, 100 XP/harvest, 1 herb = 50 GP, 0 disease/pest
    cat.items.get_mut("MelvorBase:FarmHerb").unwrap().sells_for = gp(50);
    let herb_recipe = cat.farming_recipes.get_mut("MelvorBase:GrowHerb").unwrap();
    herb_recipe.base_experience = 100.0;
    herb_recipe.base_interval = 3_600_000.0; // 1.0h
    herb_recipe.product = ItemQty {
        item_id: "MelvorBase:FarmHerb".to_string(),
        quantity: 1,
    };
    herb_recipe.ingredients = CostBundle::default();
    herb_recipe.disease_value_adjuster = -10.0;
    herb_recipe.pest_value_adjuster = -10.0;
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let catalog = Arc::new(cat);
    let mut profile = default_test_profile();
    // Explicitly manual plot (auto_plant=false, auto_harvest=false) -> incurs 2s UI click overhead!
    profile.farming.plot_assignments.insert(
        "MelvorBase:HerbPlot1".to_string(),
        FarmingPlotAssignment {
            recipe_id: None,
            providing_bonuses: false,
            compost_item_id: None,
            auto_plant: false,
            auto_harvest: false,
            auto_compost: false,
            auto_water: false,
            ..FarmingPlotAssignment::default()
        },
    );
    profile.afk_schedule = AfkSchedule::SingleWindow {
        hours: 6.0,
        offline_cap_hours: None,
    };

    let runner = SimRunner::new(Arc::clone(&catalog), profile);
    let token = SimJobToken::new();

    // 1. Continuous ranking (`schedule_aware = false`): ~100 XP/hr & ~50 GP/hr (NOT ~180,000 XP/hr!)
    let rows_cont = runner
        .rank_skill_methods(
            Some("MelvorBase:Farming"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            false,
            &token,
            |_| {},
        )
        .expect("continuous Farming rankings succeed");
    assert_eq!(rows_cont.len(), 1);
    let r_cont = &rows_cont[0];
    assert!(
        (90.0..=110.0).contains(&r_cont.effective_target_xp_per_hr),
        "expected realistic ~100 XP/hr wall-clock rate, got {}",
        r_cont.effective_target_xp_per_hr
    );
    assert!(
        (45.0..=55.0).contains(&r_cont.true_net_gp_per_hr),
        "expected realistic ~50 GP/hr wall-clock rate, got {}",
        r_cont.true_net_gp_per_hr
    );

    // 2. Schedule-aware ranking (`schedule_aware = true`, 6h check-ins): 4 harvests/day = 400 XP/day & 200 GP/day!
    let rows_sched = runner
        .rank_skill_methods(
            Some("MelvorBase:Farming"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            true,
            &token,
            |_| {},
        )
        .expect("schedule-aware Farming rankings succeed");
    assert_eq!(rows_sched.len(), 1);
    let r_sched = &rows_sched[0];
    let xp_day = r_sched.afk_xp_per_day.expect("afk_xp_per_day set");
    let gp_day = r_sched.afk_net_gp_per_day.expect("afk_net_gp_per_day set");
    assert!(
        (380.0..=420.0).contains(&xp_day),
        "expected realistic ~400 XP/day under 6h check-ins, got {xp_day}"
    );
    assert!(
        (190.0..=210.0).contains(&gp_day),
        "expected realistic ~200 GP/day under 6h check-ins, got {gp_day}"
    );
}

#[test]
fn test_review3_multi_passive_batch_exact_xp_byproducts_surplus_and_orders() {
    let mut cat = GameCatalog::default();
    add_base_currencies_and_skills(&mut cat);
    cat.skills.insert(
        "MelvorBase:Ranching".to_string(),
        make_skill("MelvorBase:Ranching", "Ranching", false),
    );
    cat.skills.insert(
        "MelvorBase:Crafting".to_string(),
        make_skill("MelvorBase:Crafting", "Crafting", false),
    );

    for (id, name, sell) in [
        ("MelvorBase:HerbSeed", "Herb Seed", 5),
        ("MelvorBase:SharedHerb", "Shared Herb", 15),
        ("MelvorBase:HerbalThread", "Herbal Thread", 40),
        ("MelvorBase:HerbalDye", "Herbal Dye", 40),
        ("MelvorBase:Wool", "Wool", 12),
        ("MelvorBase:Sheepskin", "Sheepskin", 20),
        ("MelvorBase:AnimalFeed", "Animal Feed", 4),
        ("MelvorBase:HerbalCloak", "Herbal Cloak", 250),
    ] {
        cat.items.insert(id.to_string(), make_item(id, name, sell));
    }

    // Shop sources for HerbSeed (5 GP) and AnimalFeed (4 GP)
    for (sid, item_id, cost) in [
        ("MelvorBase:BuyHerbSeed", "MelvorBase:HerbSeed", 5),
        ("MelvorBase:BuyAnimalFeed", "MelvorBase:AnimalFeed", 4),
    ] {
        cat.shop_purchases.insert(
            sid.to_string(),
            ShopPurchase {
                id: sid.to_string(),
                display_name: sid.to_string(),
                icon: String::new(),
                description: None,
                subcategory: "MelvorBase:General".to_string(),
                provides: ShopProvides {
                    items: vec![ItemQty {
                        item_id: item_id.to_string(),
                        quantity: 1,
                    }],
                    currencies: Vec::new(),
                    bonuses: None,
                },
                costs: CostBundle {
                    items: Vec::new(),
                    currencies: vec![gp(cost)],
                },
                allow_bulk_purchase: true,
                default_buy_limit: 0,
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
    }

    // Farming: SharedHerb (2 per harvest, 1 HerbSeed per harvest, 100 Farming XP, 1h growth)
    cat.farming_categories.insert(
        "MelvorBase:Herb".to_string(),
        FarmingCategory {
            id: "MelvorBase:Herb".to_string(),
            display_name: "Herb".to_string(),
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
    for pid in ["MelvorBase:HerbPlot1", "MelvorBase:HerbPlot2"] {
        cat.farming_plots.insert(
            pid.to_string(),
            FarmingPlot {
                id: pid.to_string(),
                display_name: pid.to_string(),
                category: "MelvorBase:Herb".to_string(),
                costs: CostBundle::default(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
    }
    cat.farming_recipes.insert(
        "MelvorBase:GrowSharedHerb".to_string(),
        FarmingRecipe {
            id: "MelvorBase:GrowSharedHerb".to_string(),
            display_name: "Shared Herb".to_string(),
            icon: String::new(),
            category: "MelvorBase:Herb".to_string(),
            base_experience: 100.0,
            base_interval: 3_600_000.0,
            product: ItemQty {
                item_id: "MelvorBase:SharedHerb".to_string(),
                quantity: 2,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:HerbSeed".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            disease_value_adjuster: -10.0,
            pest_value_adjuster: -10.0,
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

    // Ranching: WoolSheep (2 Wool primary + 1 Sheepskin byproduct per tick, 80 Ranching XP, eats 1 AnimalFeed)
    cat.ranching_lands.insert(
        "MelvorBase:Land1".to_string(),
        RanchingLand {
            id: "MelvorBase:Land1".to_string(),
            display_name: "Land 1".to_string(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.ranching_enclosures.insert(
        "MelvorBase:SheepPen".to_string(),
        RanchingEnclosure {
            id: "MelvorBase:SheepPen".to_string(),
            display_name: "Sheep Pen".to_string(),
            icon: String::new(),
            animals: vec!["MelvorBase:WoolSheep".to_string()],
            animal_limit: 1,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );
    cat.ranching_animal_variants.insert(
        "MelvorBase:SheepBase".to_string(),
        RanchingAnimalVariant {
            id: "MelvorBase:SheepBase".to_string(),
            display_name: "Base Sheep".to_string(),
            icon: String::new(),
            requirements: Vec::new(),
            self_bonuses: Vec::new(),
            global_bonuses: None,
        },
    );
    cat.ranching_animals.insert(
        "MelvorBase:WoolSheep".to_string(),
        RanchingAnimal {
            id: "MelvorBase:WoolSheep".to_string(),
            display_name: "Wool Sheep".to_string(),
            display_name_plural: None,
            icon: String::new(),
            base_experience: 80.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 86_400_000.0 * 100.0,
            product_interval: 7_200_000.0, // 2h (> 1h feed tick so AnimalFeed is consumed!)
            base_variant: Some("MelvorBase:SheepBase".to_string()),
            variants: Vec::new(),
            products: vec![
                ItemQty {
                    item_id: "MelvorBase:Wool".to_string(),
                    quantity: 2,
                },
                ItemQty {
                    item_id: "MelvorBase:Sheepskin".to_string(),
                    quantity: 2,
                },
            ],
            eats: vec![ItemQty {
                item_id: "MelvorBase:AnimalFeed".to_string(),
                quantity: 1,
            }],
            treats: Vec::new(),
            requires_pets: false,
            pack_satisfaction_bonuses: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );

    // Two Crafting branches both requiring 2 SharedHerb, merged at HerbalCloak (+ 2 Wool from Ranching)
    for (rid, prod_id) in [
        ("MelvorBase:MakeHerbalThread", "MelvorBase:HerbalThread"),
        ("MelvorBase:MakeHerbalDye", "MelvorBase:HerbalDye"),
    ] {
        cat.artisan_recipes.insert(
            rid.to_string(),
            ArtisanRecipe {
                id: rid.to_string(),
                skill_id: "MelvorBase:Crafting".to_string(),
                display_name: rid.to_string(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 1_000.0,
                steps: 1,
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "MelvorBase:SharedHerb".to_string(),
                        quantity: 2,
                    }],
                    currencies: Vec::new(),
                },
                products: vec![ChanceItemQty {
                    item_id: prod_id.to_string(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: Vec::new(),
                display_requirements: Vec::new(),
                goal_categories: Vec::new(),
            },
        );
    }
    cat.artisan_recipes.insert(
        "MelvorBase:MakeHerbalCloak".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:MakeHerbalCloak".to_string(),
            skill_id: "MelvorBase:Crafting".to_string(),
            display_name: "Herbal Cloak".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 25.0,
            base_interval: 1_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "MelvorBase:HerbalThread".to_string(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "MelvorBase:HerbalDye".to_string(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "MelvorBase:Wool".to_string(),
                        quantity: 2,
                    },
                ],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:HerbalCloak".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let catalog = Arc::new(cat);
    let mut profile = default_test_profile();
    profile.set_skill_level("MelvorBase:Ranching", 50);
    profile.set_skill_level("MelvorBase:Crafting", 50);
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:HerbPlot1".to_string());
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:HerbPlot2".to_string());
    for pid in ["MelvorBase:HerbPlot1", "MelvorBase:HerbPlot2"] {
        profile.farming.plot_assignments.insert(
            pid.to_string(),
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
    profile
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land1".to_string());
    profile.ranching.enclosures.insert(
        "MelvorBase:Land1".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:SheepPen".to_string(),
            active_upgrades: Default::default(),
            animals: Vec::new(),
            auto_buy_animals: Default::default(),
        },
    );

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "MelvorBase:HerbalCloak".to_string(),
        },
    );
    req.mode = CalcMode::TargetQuantity(1);
    req.stage1_trials = 8;
    req.stage2_trials = 8;

    let rep = runner
        .run_chain_two_stage(&req, &token, |_| {})
        .expect("multi-passive Farming + Ranching chain succeeds");

    // Reference direct passive batch simulation for exact expected Farming + Ranching totals
    let ref_demands = vec![
        PassiveDemand::farming("MelvorBase:GrowSharedHerb", 2),
        PassiveDemand::farming("MelvorBase:GrowSharedHerb", 2),
        PassiveDemand::ranching(
            "MelvorBase:WoolSheep",
            Some("MelvorBase:Wool".to_string()),
            2,
        ),
    ];
    let ref_plan = partition_passive_slots(
        &catalog,
        &req.profile,
        &ref_demands,
        &AfkSchedule::Continuous,
        false,
    );
    let mut ref_rng = Xoshiro256PlusPlus::seed_from_u64(0x1234_5678);
    let ref_out = simulate_passive_trial(&catalog, &req.profile, &ref_plan, &mut ref_rng);
    let expected_farm_xp = ref_out
        .xp_by_skill
        .get("MelvorBase:Farming")
        .copied()
        .unwrap_or(0.0);
    let expected_ranch_xp = ref_out
        .xp_by_skill
        .get("MelvorBase:Ranching")
        .copied()
        .unwrap_or(0.0);
    let expected_sheepskin = ref_out
        .byproducts
        .get("MelvorBase:Sheepskin")
        .copied()
        .unwrap_or(0) as f64;
    let expected_seeds = ref_out
        .ingredients_consumed
        .get("MelvorBase:HerbSeed")
        .copied()
        .unwrap_or(0) as f64;
    let expected_feed = ref_out
        .ingredients_consumed
        .get("MelvorBase:AnimalFeed")
        .copied()
        .unwrap_or(0) as f64;

    // 1. Exact Farming XP and Ranching XP matching the batch (ZERO 50% loss when mixed!)
    let farm_xp = rep
        .xp_by_skill
        .get("MelvorBase:Farming")
        .copied()
        .unwrap_or(0.0);
    let ranch_xp = rep
        .xp_by_skill
        .get("MelvorBase:Ranching")
        .copied()
        .unwrap_or(0.0);
    assert!(
        approx_eq(farm_xp, expected_farm_xp, 1e-6),
        "expected exact {expected_farm_xp} Farming XP across 2 shared-herb allocations, got {farm_xp}"
    );
    assert!(
        approx_eq(ranch_xp, expected_ranch_xp, 1e-6),
        "expected exact {expected_ranch_xp} Ranching XP alongside Farming allocations, got {ranch_xp}"
    );

    // 2. Single-counted Sheepskin byproduct (NOT 3x!) and ZERO phantom SharedHerb surplus!
    let sheepskin = rep
        .net_surplus_byproducts
        .get("MelvorBase:Sheepskin")
        .copied()
        .unwrap_or(0.0);
    assert!(
        expected_sheepskin > 0.0 && approx_eq(sheepskin, expected_sheepskin, 1e-6),
        "expected exact {expected_sheepskin} Sheepskin byproduct (single-counted), got {sheepskin}"
    );
    let phantom_herb = rep
        .net_surplus_byproducts
        .get("MelvorBase:SharedHerb")
        .copied()
        .unwrap_or(0.0);
    assert!(
        approx_eq(phantom_herb, 0.0, 1e-6),
        "expected ZERO phantom SharedHerb surplus, got {phantom_herb}"
    );
    assert!(
        approx_eq(rep.byproduct_gp, expected_sheepskin * 20.0, 1e-6),
        "expected exact {} GP byproduct valuation ({expected_sheepskin} Sheepskin), got {}",
        expected_sheepskin * 20.0,
        rep.byproduct_gp
    );

    // 3. Non-duplicated upstream HerbSeed & AnimalFeed orders across all allocations!
    fn sum_demanded(node: &NodeReport, item_id: &str) -> f64 {
        let own = if node.item_id == item_id {
            node.qty_demanded
        } else {
            0.0
        };
        own + node
            .children
            .iter()
            .map(|c| sum_demanded(c, item_id))
            .sum::<f64>()
    }
    let total_seeds = sum_demanded(&rep.root, "MelvorBase:HerbSeed");
    assert!(
        approx_eq(total_seeds, expected_seeds, 1e-6),
        "expected exact {expected_seeds} total HerbSeed ordered across shared-crop branches, got {total_seeds}"
    );
    let total_feed = sum_demanded(&rep.root, "MelvorBase:AnimalFeed");
    assert!(
        expected_feed > 0.0 && approx_eq(total_feed, expected_feed, 1e-6),
        "expected exact {expected_feed} non-duplicated AnimalFeed order, got {total_feed}"
    );
}

#[test]
fn test_review4_no_food_double_counting_in_chain_and_auto_equip() {
    let mut cat = build_supply_chain_catalog();
    // Food worth 50 GP, farmed deterministically in 2s via MineFood
    let mut bread = make_item("MelvorBase:Bread", "Bread", 50);
    bread.capabilities.food = Some(FoodCapability {
        base_healing: 25,
        bonuses: None,
        bonuses_component: None,
    });
    cat.items.insert(bread.id.clone(), bread);
    cat.items.insert(
        "MelvorBase:StolenCoinPouch".to_string(),
        make_item("MelvorBase:StolenCoinPouch", "Stolen Pouch", 100),
    );
    cat.mining_recipes.insert(
        "MelvorBase:FarmBread".to_string(),
        MiningRecipe {
            id: "MelvorBase:FarmBread".to_string(),
            display_name: "Bake Bread".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:Bread".to_string(),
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
    cat.thieving_locations.insert(
        "MelvorBase:MarketSquare".to_string(),
        ThievingLocation {
            id: "MelvorBase:MarketSquare".to_string(),
            display_name: "Market Square".to_string(),
            icon: String::new(),
            available_distractions: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.thieving_recipes.insert(
        "MelvorBase:PickpocketGuard".to_string(),
        ThievingRecipe {
            id: "MelvorBase:PickpocketGuard".to_string(),
            display_name: "Guard".to_string(),
            icon: String::new(),
            category: "MelvorBase:MarketSquare".to_string(),
            recipe_type: None,
            base_experience: 30.0,
            base_interval: 2_000.0,
            stages: 2,
            damage: 30, // Triggers Auto-Eat without one-shotting 100 HP player!
            perception: 120.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 0.0,
            common_drop_table: Vec::new(),
            base_rare_loot_chance: 0.0,
            rare_drop_table: Vec::new(),
            completion_drop_table: vec![WeightedItemDrop {
                item_id: "MelvorBase:StolenCoinPouch".to_string(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 100.0,
            }],
            heist_bonuses: Vec::new(),
            requirements: Vec::new(),
            access_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let catalog = Arc::new(cat);

    let mut profile = default_test_profile();
    profile.set_skill_level("MelvorBase:Hitpoints", 20); // 200 HP -> Auto-Eat threshold 50 HP
    profile.set_skill_level("MelvorBase:Thieving", 30);

    // Part A: SelfSustain food in chain.rs must demand exact 1x food_consumed (NOT 2x!)
    let ss_lo = SkillLoadout {
        food: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:Bread".to_string(),
            depletion_mode: DepletionMode::SelfSustain,
            quantity_override: None,
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    profile
        .skill_loadouts
        .insert("MelvorBase:Thieving".to_string(), ss_lo);

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();
    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Thieving {
            recipe_id: "MelvorBase:PickpocketGuard".to_string(),
        }),
    );
    req.mode = CalcMode::TargetQuantity(40);
    req.stage1_trials = 16;
    req.stage2_trials = 16;

    let rep = runner
        .run_chain_two_stage(&req, &token, |_| {})
        .expect("Thieving SelfSustain chain succeeds");
    let parent_food_consumed = rep
        .root
        .consumables
        .iter()
        .find(|c| c.item_id == "MelvorBase:Bread")
        .map_or(0.0, |c| c.total_consumed);
    assert!(parent_food_consumed > 0.0, "Thieving should consume food");
    let bread_child = find_node(&rep.root, "MelvorBase:Bread").expect("SelfSustain Bread child");
    assert!(
        approx_eq(bread_child.qty_demanded, parent_food_consumed, 1e-6),
        "SelfSustain food child demanded {} must equal 1x parent food_consumed {} (not 2x!)",
        bread_child.qty_demanded,
        parent_food_consumed
    );
    assert!(approx_eq(rep.gp_non_self_farmed_consumables, 0.0, 1e-6));

    // Part B: optimizer.rs Auto-Equip MaxNetGpPerHr on Thieving deducts exact 1x food GP cost!
    let mut inf_profile = profile;
    let inf_lo = SkillLoadout {
        food: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:Bread".to_string(),
            depletion_mode: DepletionMode::Infinite,
            quantity_override: None,
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    inf_profile
        .skill_loadouts
        .insert("MelvorBase:Thieving".to_string(), inf_lo.clone());

    let thiev_target = SkillActionTarget::Thieving {
        recipe_id: "MelvorBase:PickpocketGuard".to_string(),
    };
    let ae = runner.auto_equip_best_owned(
        &inf_profile,
        &AutoEquipTarget::SkillAction(thiev_target.clone()),
        AutoEquipGoal::MaxNetGpPerHr,
        false,
    );

    // Independently compute expected 1x-food vs 2x-food GP/hr using optimizer's exact 4 seeds & 0.5h window
    let cfg = SkillSimConfig {
        stop_condition: StopCondition::DurationHours(0.5),
        progression_mode: ProgressionMode::FrozenSnapshot,
        max_duration_hours: 1.0,
        enforce_ingredient_stock: false,
        stop_on_death: true,
        time_weather: Some(inf_profile.time_weather.clone()),
        ..SkillSimConfig::default()
    };
    let mut gp_1x_sum = 0.0;
    let mut gp_2x_sum = 0.0;
    let mut food_seen = 0u64;
    for t in 0..4usize {
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(
            0xAE01_2026_0001u64.wrapping_add((t as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
        );
        let res = simulate_skill_trial(
            &catalog,
            &inf_profile,
            &inf_lo,
            &thiev_target,
            &cfg,
            &mut rng,
        );
        food_seen += res.food_consumed;
        let h = res.elapsed_hours.max(1e-6);
        let prod_gp: f64 = res
            .items_produced
            .get("MelvorBase:StolenCoinPouch")
            .copied()
            .unwrap_or(0) as f64
            * 100.0;
        let food_gp = res.food_consumed as f64 * 50.0;
        gp_1x_sum += (prod_gp - food_gp) / h;
        gp_2x_sum += (prod_gp - 2.0 * food_gp) / h;
    }
    assert!(food_seen > 0);
    let expected_1x = gp_1x_sum / 4.0;
    let wrong_2x = gp_2x_sum / 4.0;
    assert!(
        approx_eq(ae.recommended_net_gp_per_hr, expected_1x, 1e-4),
        "Auto-Equip net_gp_per_hr ({}) must match 1x food GP deduction ({}), not 2x ({})",
        ae.recommended_net_gp_per_hr,
        expected_1x,
        wrong_2x
    );
}

#[test]
fn test_review5_passive_displacement_preserves_automation_and_honors_false_override() {
    let mut cat = build_supply_chain_catalog();
    cat.skills.insert(
        "MelvorBase:Ranching".to_string(),
        make_skill("MelvorBase:Ranching", "Ranching", false),
    );
    cat.items.insert(
        "MelvorBase:BonusFlower".to_string(),
        make_item("MelvorBase:BonusFlower", "Bonus Flower", 10),
    );
    cat.items.insert(
        "MelvorBase:Wool".to_string(),
        make_item("MelvorBase:Wool", "Wool", 10),
    );
    cat.items.insert(
        "MelvorBase:DisplacedBundle".to_string(),
        make_item("MelvorBase:DisplacedBundle", "Displaced Bundle", 200),
    );

    // Growing flower in HerbPlot1 grants +50% Mining XP when grown
    cat.farming_recipes.insert(
        "MelvorBase:BonusFlower".to_string(),
        FarmingRecipe {
            id: "MelvorBase:BonusFlower".to_string(),
            display_name: "Bonus Flower".to_string(),
            icon: String::new(),
            category: "MelvorBase:HerbPatch".to_string(),
            base_experience: 10.0,
            base_interval: 3_600_000.0,
            product: ItemQty {
                item_id: "MelvorBase:BonusFlower".to_string(),
                quantity: 1,
            },
            ingredients: CostBundle::default(),
            disease_value_adjuster: -10.0,
            pest_value_adjuster: -10.0,
            automation_costs: CostBundle::default(),
            automation_requirements: Vec::new(),
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:Experience",
                    "PercentXPGained",
                    0.50,
                    Some(json!({
                        "Component": { "Entity": "MelvorBase:Mining", "Component": "Experience" }
                    })),
                )],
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
    // FarmHerb: 1h growth, 1 herb, 0 seeds/disease
    let herb_rec = cat.farming_recipes.get_mut("MelvorBase:GrowHerb").unwrap();
    herb_rec.base_interval = 3_600_000.0;
    herb_rec.product = ItemQty {
        item_id: "MelvorBase:FarmHerb".to_string(),
        quantity: 1,
    };
    herb_rec.ingredients = CostBundle::default();
    herb_rec.disease_value_adjuster = -10.0;
    herb_rec.pest_value_adjuster = -10.0;

    // Ranching enclosure with a variant granting another +50% Mining XP
    cat.ranching_lands.insert(
        "MelvorBase:Land1".to_string(),
        RanchingLand {
            id: "MelvorBase:Land1".to_string(),
            display_name: "Land 1".to_string(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.ranching_enclosures.insert(
        "MelvorBase:SheepPen".to_string(),
        RanchingEnclosure {
            id: "MelvorBase:SheepPen".to_string(),
            display_name: "Sheep Pen".to_string(),
            icon: String::new(),
            animals: vec!["MelvorBase:WoolSheep".to_string()],
            animal_limit: 1,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );
    cat.ranching_animal_variants.insert(
        "MelvorBase:GoldenSheep".to_string(),
        RanchingAnimalVariant {
            id: "MelvorBase:GoldenSheep".to_string(),
            display_name: "Golden Sheep".to_string(),
            icon: String::new(),
            requirements: Vec::new(),
            self_bonuses: Vec::new(),
            global_bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:Experience",
                    "PercentXPGained",
                    0.50,
                    Some(json!({
                        "Component": { "Entity": "MelvorBase:Mining", "Component": "Experience" }
                    })),
                )],
                combat_effect: Vec::new(),
            }),
        },
    );
    cat.ranching_animals.insert(
        "MelvorBase:WoolSheep".to_string(),
        RanchingAnimal {
            id: "MelvorBase:WoolSheep".to_string(),
            display_name: "Wool Sheep".to_string(),
            display_name_plural: None,
            icon: String::new(),
            base_experience: 40.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 86_400_000.0 * 100.0,
            product_interval: 3_600_000.0,
            base_variant: Some("MelvorBase:GoldenSheep".to_string()),
            variants: vec![RanchingVariantRef {
                variant_id: "MelvorBase:GoldenSheep".to_string(),
                weight: 1.0,
            }],
            products: vec![ItemQty {
                item_id: "MelvorBase:Wool".to_string(),
                quantity: 1,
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

    // Bundle needing 1 CopperOre (active Mining) + 1 FarmHerb (Farming) + 1 Wool (Ranching)
    cat.artisan_recipes.insert(
        "MelvorBase:MakeBundle".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:MakeBundle".to_string(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: "Displaced Bundle".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "MelvorBase:CopperOre".to_string(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "MelvorBase:FarmHerb".to_string(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "MelvorBase:Wool".to_string(),
                        quantity: 1,
                    },
                ],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:DisplacedBundle".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let catalog = Arc::new(cat);

    let mut profile = default_test_profile();
    profile.set_skill_level("MelvorBase:Ranching", 50);
    profile.farming.displace_global_buffs = true;
    profile.ranching.displace_global_buffs = true;
    // Automated HerbPlot1 currently growing BonusFlower!
    profile.farming.plot_assignments.insert(
        "MelvorBase:HerbPlot1".to_string(),
        FarmingPlotAssignment {
            recipe_id: Some("MelvorBase:BonusFlower".to_string()),
            providing_bonuses: true,
            compost_item_id: None,
            auto_plant: true,
            auto_harvest: true,
            auto_compost: false,
            auto_water: false,
            ..FarmingPlotAssignment::default()
        },
    );
    // Land1 enclosure currently holding GoldenSheep!
    profile
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land1".to_string());
    profile.ranching.enclosures.insert(
        "MelvorBase:Land1".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:SheepPen".to_string(),
            active_upgrades: Default::default(),
            animals: vec![RanchingAnimalSlot {
                animal_id: "MelvorBase:WoolSheep".to_string(),
                variant_id: Some("MelvorBase:GoldenSheep".to_string()),
                count: 1,
            }],
            auto_buy_animals: Default::default(),
        },
    );

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();

    // Run 1: displace_global_buffs = true (from profile) under 12h check-in schedule.
    // Plot automation MUST remain intact (passive_wall_hours == 1.0h, NOT padded to 12.0h!)
    // AND active Mining XP loses both +50% buffs (base 20 XP/ore, NOT 40 XP/ore!).
    let mut req_disp = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:DisplacedBundle".to_string(),
        },
    );
    req_disp.mode = CalcMode::TargetQuantity(1);
    req_disp.afk_schedule = Some(AfkSchedule::SingleWindow {
        hours: 12.0,
        offline_cap_hours: None,
    });
    req_disp.stage1_trials = 8;
    req_disp.stage2_trials = 8;

    let rep_disp = runner
        .run_chain_two_stage(&req_disp, &token, |_| {})
        .expect("displaced passive chain succeeds");
    assert!(
        rep_disp
            .displaced_farming_plots
            .contains("MelvorBase:HerbPlot1")
    );
    assert!(
        rep_disp
            .displaced_ranching_lands
            .contains("MelvorBase:Land1")
    );
    let herb_node = find_node(&rep_disp.root, "MelvorBase:FarmHerb").expect("FarmHerb node");
    assert!(
        approx_eq(herb_node.passive_wall_hours, 1.0, 0.05),
        "displacing HerbPlot1 must preserve auto_plant/auto_harvest (1.0h, not 12h manual lag), got {}",
        herb_node.passive_wall_hours
    );
    let wool_node = find_node(&rep_disp.root, "MelvorBase:Wool").expect("Wool node");
    assert!(
        wool_node.passive_slots_allocated >= 1 && approx_eq(wool_node.qty_produced, 1.0, 1e-6),
        "displacing Land1 must preserve SheepPen enclosure so WoolSheep still produces Wool"
    );
    let mining_xp_disp = rep_disp
        .xp_by_skill
        .get("MelvorBase:Mining")
        .copied()
        .unwrap_or(0.0);
    assert!(
        approx_eq(mining_xp_disp, 20.0, 1e-6),
        "displaced active Mining XP should be unbuffed 20.0, got {mining_xp_disp}"
    );

    // Run 2: Explicitly override `req.displace_global_buffs = Some(false)` even while
    // `profile.{farming,ranching}.displace_global_buffs == true` -> buffs MUST remain active!
    let mut req_keep = req_disp;
    req_keep.displace_global_buffs = Some(false);
    let rep_keep = runner
        .run_chain_two_stage(&req_keep, &token, |_| {})
        .expect("non-displaced override succeeds");
    assert!(rep_keep.displaced_farming_plots.is_empty());
    assert!(rep_keep.displaced_ranching_lands.is_empty());
    let mining_xp_keep = rep_keep
        .xp_by_skill
        .get("MelvorBase:Mining")
        .copied()
        .unwrap_or(0.0);
    assert!(
        mining_xp_keep > mining_xp_disp + 15.0,
        "req.displace_global_buffs = Some(false) must keep global buffs active (got {mining_xp_keep} vs {mining_xp_disp})"
    );
}

#[test]
fn test_review6_shared_stock_pre_exec_keeps_self_sustain_and_respects_yield() {
    let mut cat = build_supply_chain_catalog();
    cat.currencies.insert(
        "MelvorBase:CraftToken".to_string(),
        Currency {
            id: "MelvorBase:CraftToken".to_string(),
            display_name: "Craft Token".to_string(),
            display_name_short: "CT".to_string(),
            icon: String::new(),
            display_priority: 3,
        },
    );
    let mut shared_pot = make_item("MelvorBase:SharedToolPot", "Shared Tool Potion", 10);
    shared_pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:SmithingPotionSlot".to_string(),
        requirements: Vec::new(),
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:ArtisanCreateRecipe".to_string(),
            data: json!({}),
        }],
    });
    cat.items.insert(shared_pot.id.clone(), shared_pot);

    let mut self_pot = make_item("MelvorBase:SelfBuffPot", "Self Buff Potion", 8);
    self_pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:ExtraPotSlot".to_string(),
        requirements: Vec::new(),
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:ArtisanCreateRecipe".to_string(),
            data: json!({}),
        }],
    });
    cat.items.insert(self_pot.id.clone(), self_pot);
    cat.toolbelt_slots.insert(
        "MelvorBase:ExtraPotSlot".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:ExtraPotSlot".to_string(),
            display_name: "Extra Potion".to_string(),
            skill_id: Some("MelvorBase:Smithing".to_string()),
            fits_type: "MelvorBase:ExtraPotion".to_string(),
            unlock_requirements: Vec::new(),
        },
    );

    cat.items.insert(
        "MelvorBase:ArrowBundle".to_string(),
        make_item("MelvorBase:ArrowBundle", "Arrow Bundle", 5),
    );
    cat.items.insert(
        "MelvorBase:RawShaft".to_string(),
        make_item("MelvorBase:RawShaft", "Raw Shaft", 12),
    );

    // Upstream 1: RawShaft crafted in Smithing using `SharedToolPot` (Deplete!) -> triggers shares_finite_stock_with_descendant!
    cat.artisan_recipes.insert(
        "MelvorBase:MakeRawShaft".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:MakeRawShaft".to_string(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: "Raw Shaft".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1_000.0,
            steps: 1,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:RawShaft".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );
    // Upstream 2: SelfBuffPot gathered deterministically via Mining (1s)
    cat.mining_recipes.insert(
        "MelvorBase:FarmSelfBuffPot".to_string(),
        MiningRecipe {
            id: "MelvorBase:FarmSelfBuffPot".to_string(),
            display_name: "Gather SelfBuffPot".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 5.0,
            base_interval: 1_000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:SelfBuffPot".to_string(),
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
    // Upstream 3: Non-GP currency CraftToken bought in Shop for 5 GP each
    cat.shop_purchases.insert(
        "MelvorBase:BuyCraftToken".to_string(),
        ShopPurchase {
            id: "MelvorBase:BuyCraftToken".to_string(),
            display_name: "Buy Craft Token".to_string(),
            icon: String::new(),
            description: None,
            subcategory: "MelvorBase:General".to_string(),
            provides: ShopProvides {
                items: Vec::new(),
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:CraftToken".to_string(),
                    quantity: 1,
                }],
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

    // Downstream root: ArrowBundle produces **10 per craft** from 1 RawShaft + 1 CraftToken,
    // and uses Deplete SharedToolPot + SelfSustain SelfBuffPot!
    cat.artisan_recipes.insert(
        "MelvorBase:MakeArrowBundle".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:MakeArrowBundle".to_string(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: "Arrow Bundle".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 1_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:RawShaft".to_string(),
                    quantity: 1,
                }],
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:CraftToken".to_string(),
                    quantity: 1,
                }],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:ArrowBundle".to_string(),
                quantity: 10,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let catalog = Arc::new(cat);

    let mut profile = default_test_profile();
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:SharedToolPot", 100);
    let mut smith_lo = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:SharedToolPot".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: None,
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    smith_lo.extra_consumables.insert(
        "MelvorBase:ExtraPotSlot".to_string(),
        ConsumableSlotConfig {
            item_id: "MelvorBase:SelfBuffPot".to_string(),
            depletion_mode: DepletionMode::SelfSustain,
            quantity_override: None,
            enabled: true,
        },
    );
    profile
        .skill_loadouts
        .insert("MelvorBase:Smithing".to_string(), smith_lo);

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "MelvorBase:ArrowBundle".to_string(),
        },
    );
    req.mode = CalcMode::TargetQuantity(100); // 100 ArrowBundle => 10 crafts => 10 RawShaft, 10 CraftToken, 10 SelfBuffPot!
    req.stage1_trials = 8;
    req.stage2_trials = 8;

    let rep = runner
        .run_chain_two_stage(&req, &token, |_| {})
        .expect("shared-stock pre-exec chain succeeds");

    assert!(
        rep.root
            .shared_stock_items
            .contains(&"MelvorBase:SharedToolPot".to_string()),
        "root & descendant share Deplete SharedToolPot"
    );
    // 1. Pre-executed RawShaft MUST respect yield=10 (10 shafts, NOT 100!)
    let shaft_node = find_node(&rep.root, "MelvorBase:RawShaft").expect("RawShaft node");
    assert!(
        approx_eq(shaft_node.qty_demanded, 10.0, 1e-6),
        "expected 10 RawShaft (100 / yield 10), got {}",
        shaft_node.qty_demanded
    );
    // 2. Non-GP currency child CraftToken MUST NOT be skipped (10 tokens = 50 GP)!
    let token_node = find_node(&rep.root, "MelvorBase:CraftToken").expect("CraftToken child");
    assert!(
        approx_eq(token_node.qty_demanded, 10.0, 1e-6),
        "non-GP currency child CraftToken must execute (expected 10), got {}",
        token_node.qty_demanded
    );
    assert!(approx_eq(token_node.direct_gp_cost, 50.0, 1e-6));
    // 3. SelfSustain consumable child SelfBuffPot MUST NOT be skipped!
    let ss_node = find_node(&rep.root, "MelvorBase:SelfBuffPot").expect("SelfBuffPot child");
    assert!(
        ss_node.qty_demanded >= 10.0 && ss_node.active_hours > 0.0,
        "SelfSustain child must execute even when parent pre-executes shared-stock ingredients (demanded={}, h={})",
        ss_node.qty_demanded,
        ss_node.active_hours
    );
}

#[test]
fn test_review7_afk_schedule_combat_consumables_mining_food_and_optional_potion_p90() {
    // Subtest A: Mining with food + optional Deplete MiningPotion (stock=50, 2h block needs ~3600)
    let mut cat = build_supply_chain_catalog();
    let mut bread = make_item("MelvorBase:Bread", "Bread", 5);
    bread.capabilities.food = Some(FoodCapability {
        base_healing: 25,
        bonuses: None,
        bonuses_component: None,
    });
    cat.items.insert(bread.id.clone(), bread);

    let mut mine_pot = make_item("MelvorBase:MiningPotion", "Mining Potion", 10);
    mine_pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:MiningPotionSlot".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:Experience",
                "PercentXPGained",
                0.15,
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
    cat.items.insert(mine_pot.id.clone(), mine_pot);
    cat.toolbelt_slots.insert(
        "MelvorBase:MiningPotionSlot".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:MiningPotionSlot".to_string(),
            display_name: "Mining Potion".to_string(),
            skill_id: Some("MelvorBase:Mining".to_string()),
            fits_type: "MelvorBase:Potion".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let catalog = Arc::new(cat);

    let mut profile = default_test_profile();
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:MiningPotion", 50);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:Bread", 10);
    let mine_lo = SkillLoadout {
        food: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:Bread".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: None,
            enabled: true,
        }),
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:MiningPotion".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: None,
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    profile
        .skill_loadouts
        .insert("MelvorBase:Mining".to_string(), mine_lo);

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();
    let mine_req = ChainRequest::new(
        profile,
        ChainTarget::SkillAction(SkillActionTarget::Mining {
            recipe_id: "MelvorBase:MineCopper".to_string(),
        }),
    );
    let mine_sched = runner
        .optimize_afk_schedule(
            &mine_req,
            &AfkSchedule::SingleWindow {
                hours: 2.0,
                offline_cap_hours: None,
            },
            &token,
        )
        .expect("Mining schedule optimization succeeds");

    assert_eq!(mine_sched.blocks.len(), 1);
    let blk = &mine_sched.blocks[0];
    // Mining is a non-damage skill -> MUST NOT be marked input-bounded merely because food is set!
    assert!(
        !blk.is_input_bounded,
        "Mining must NOT be marked is_input_bounded just because loadout.food is configured"
    );
    // Mining continues unbuffed after 50 potions exhaust, reaching full 2.0h DurationReached...
    assert!(approx_eq(blk.active_hours_used, 2.0, 0.05));
    // ...yet Pass B MUST STILL run and report true ~3600 P90 potion requirement & shortfall!
    let pot_req = blk
        .stock_requirements
        .iter()
        .find(|r| r.item_id == "MelvorBase:MiningPotion")
        .expect("MiningPotion P90 requirement present");
    assert!(
        pot_req.p90_needed > 1_000.0 && pot_req.has_p90_shortfall && pot_req.p90_shortfall > 950.0,
        "optional Deplete potion exhausting mid-block must still report full-block P90 shortfall (got p90={}, shortfall={})",
        pot_req.p90_needed,
        pot_req.p90_shortfall
    );
    assert!(
        !mine_sched.p90_shortfall_warnings.is_empty(),
        "expected P90 shortfall warning for exhausted optional MiningPotion"
    );

    // Subtest B: Combat Mage with finite Deplete runes + DamagePotion
    let mut ccat = build_combat_auto_equip_catalog();
    ccat.skills.insert(
        "MelvorBase:Magic".to_string(),
        make_skill("MelvorBase:Magic", "Magic", true),
    );
    ccat.combat_styles.insert(
        "MelvorBase:Magic".to_string(),
        CombatStyle {
            id: "MelvorBase:Magic".to_string(),
            display_name: "Magic".to_string(),
            icon: String::new(),
            max_hitpoints_level: "MelvorBase:Hitpoints".to_string(),
            max_ward_stat: "MelvorBase:MaximumWard".to_string(),
            armour_stat: "MelvorBase:Armour".to_string(),
            lifesteal_stat: "MelvorBase:Lifesteal".to_string(),
            attack_interval_stat: "MelvorBase:AttackInterval".to_string(),
            accuracy_rating_levels: vec![LevelRatio {
                level_id: "MelvorBase:Magic".to_string(),
                ratio: 1.0,
            }],
            evasion_levels: vec![LevelRatio {
                level_id: "MelvorBase:Defence".to_string(),
                ratio: 1.0,
            }],
            max_hit_formula: Some(TypedData {
                kind: "MelvorBase:MagicDamageBonus".to_string(),
                data: json!({
                    "DamageBonusStat": "MelvorBase:MagicDamageBonus",
                    "SpellMaxHitStat": "MelvorBase:SpellMaxHit"
                }),
            }),
            combat_level_ratios: vec![LevelRatio {
                level_id: "MelvorBase:Magic".to_string(),
                ratio: 0.65,
            }],
            uses_spells: true,
        },
    );
    ccat.attack_stances.insert(
        "MelvorBase:Offensive".to_string(),
        AttackStance {
            id: "MelvorBase:Offensive".to_string(),
            display_name: "Offensive".to_string(),
            icon: String::new(),
            combat_style: "MelvorBase:Magic".to_string(),
            accuracy_stat: "MelvorBase:OffensiveAttackBonus".to_string(),
            evasion_stat: "MelvorBase:SlashDefenceBonus".to_string(),
            experience_gain: vec![DamageExperienceGain {
                skill_id: "MelvorBase:Magic".to_string(),
                experience_per_damage: 0.4,
            }],
            bonuses: None,
        },
    );
    ccat.weapon_types.insert(
        "MelvorBase:Staff".to_string(),
        WeaponType {
            id: "MelvorBase:Staff".to_string(),
            display_name: "Staff".to_string(),
            stances: vec!["MelvorBase:Offensive".to_string()],
        },
    );
    for (id, is_pct) in [
        ("MelvorBase:OffensiveAttackBonus", false),
        ("MelvorBase:MagicDamageBonus", true),
        ("MelvorBase:SpellMaxHit", false),
    ] {
        ccat.combat_stats.insert(
            id.to_string(),
            CombatStatDef {
                id: id.to_string(),
                display_name: id.to_string(),
                display_name_short: None,
                icon: String::new(),
                is_percent: is_pct,
                allow_negative: true,
                display_priority: 0,
                category: None,
            },
        );
    }
    ccat.elements.insert(
        "MelvorBase:Air".to_string(),
        NamedIconEntry {
            id: "MelvorBase:Air".to_string(),
            display_name: "Air".to_string(),
            icon: String::new(),
        },
    );
    ccat.items.insert(
        "MelvorBase:AirRune".to_string(),
        make_item("MelvorBase:AirRune", "Air Rune", 4),
    );
    let mut staff = make_item("MelvorBase:MageStaff", "Mage Staff", 100);
    staff.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".to_string(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([
                ("MelvorBase:AttackInterval".to_string(), 2_000.0),
                ("MelvorBase:OffensiveAttackBonus".to_string(), 60.0),
                ("MelvorBase:MagicDamageBonus".to_string(), 0.25),
            ]),
            power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 80.0)]),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: None,
        can_equip_quantity: false,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    staff.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Staff".to_string(),
        damage_type: "MelvorBase:Normal".to_string(),
        elements: vec!["MelvorBase:Air".to_string()],
        required_ammo_type: None,
    });
    ccat.items.insert(staff.id.clone(), staff);
    ccat.magic_spells.insert(
        "MelvorBase:AirBolt".to_string(),
        MagicSpell {
            id: "MelvorBase:AirBolt".to_string(),
            display_name: "Air Bolt".to_string(),
            icon: String::new(),
            book: "MelvorBase:Standard".to_string(),
            element: "MelvorBase:Air".to_string(),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:SpellMaxHit".to_string(), 50.0)]),
                power_ratings: BTreeMap::new(),
                protection_ratings: BTreeMap::new(),
            },
            rune_costs: vec![ItemQty {
                item_id: "MelvorBase:AirRune".to_string(),
                quantity: 2,
            }],
            unlock_requirements: Vec::new(),
            attack_override: None,
        },
    );
    // Weak safe mob so Mage never dies, only runs out of AirRunes
    let weak_mob = Enemy {
        id: "MelvorBase:WeakGoblin".to_string(),
        display_name: "Weak Goblin".to_string(),
        icon: String::new(),
        levels: BTreeMap::from([
            ("MelvorBase:Hitpoints".to_string(), 20),
            ("MelvorBase:Attack".to_string(), 5),
            ("MelvorBase:Strength".to_string(), 5),
            ("MelvorBase:Defence".to_string(), 5),
        ]),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([
                ("MelvorBase:AttackInterval".to_string(), 3_000.0),
                ("MelvorBase:MeleeStrengthBonus".to_string(), 5.0),
            ]),
            power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 5.0)]),
            protection_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 5.0)]),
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
    };
    ccat.enemies.insert(weak_mob.id.clone(), weak_mob);
    ccat.acquisition_index = AcquisitionIndex::build(&ccat);
    let ccat = Arc::new(ccat);

    let mut cprof = default_test_profile();
    cprof.set_skill_level("MelvorBase:Magic", 40);
    cprof.set_skill_level("MelvorBase:Hitpoints", 40);
    // Only 200 AirRunes (100 casts ~ 3-5 min) + 20 DamagePotions for a 2h block!
    cprof
        .owned_pool
        .set_consumable_quantity("MelvorBase:AirRune", 200);
    cprof
        .owned_pool
        .set_consumable_quantity("MelvorBase:DamagePotion", 20);
    let mut mage_lo = SkillLoadout::default();
    mage_lo.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:MageStaff".to_string(),
    );
    mage_lo.attack_stance = Some("MelvorBase:Offensive".to_string());
    mage_lo.magic_spell = Some("MelvorBase:AirBolt".to_string());
    mage_lo.rune_depletion_mode = DepletionMode::Deplete;
    mage_lo.potion = Some(ConsumableSlotConfig {
        item_id: "MelvorBase:DamagePotion".to_string(),
        depletion_mode: DepletionMode::Deplete,
        quantity_override: None,
        enabled: true,
    });
    cprof
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), mage_lo);

    let crunner = SimRunner::new(Arc::clone(&ccat), cprof.clone());
    let combat_req = ChainRequest::new(
        cprof,
        ChainTarget::Combat(CombatTarget::Enemy("MelvorBase:WeakGoblin".to_string())),
    );
    let combat_sched = crunner
        .optimize_afk_schedule(
            &combat_req,
            &AfkSchedule::SingleWindow {
                hours: 2.0,
                offline_cap_hours: None,
            },
            &token,
        )
        .expect("Combat Mage schedule succeeds");

    let cblk = &combat_sched.blocks[0];
    assert!(
        cblk.is_input_bounded,
        "Combat Mage with magic_spell + rune_depletion_mode=Deplete MUST be marked is_input_bounded"
    );
    assert!(
        cblk.idle_waste_hours > 1.0,
        "Combat Mage with only 200 AirRunes must stall mid-block (got idle_waste={})",
        cblk.idle_waste_hours
    );
    assert!(
        cblk.stock_requirements
            .iter()
            .any(|r| r.item_id == "MelvorBase:AirRune" && r.has_p90_shortfall),
        "AirRune shortfall must be flagged"
    );
    assert!(
        cblk.stock_requirements
            .iter()
            .any(|r| r.item_id == "MelvorBase:DamagePotion" && r.has_p90_shortfall),
        "DamagePotion shortfall must be flagged"
    );
}

#[test]
fn test_review8_preview_excludes_mining_global_bonus_and_combat_lab_dungeon_slayer() {
    // Subtest A: preview_node_alternatives excludes MelvorBase:MiningGlobalBonus
    let mut cat = build_supply_chain_catalog();
    cat.items.insert(
        "MelvorBase:MagicStone".to_string(),
        make_item("MelvorBase:MagicStone", "Magic Stone", 15),
    );
    cat.mining_stone_items
        .push("MelvorBase:MagicStone".to_string());
    cat.shop_purchases.insert(
        "MelvorBase:BuyMagicStone".to_string(),
        ShopPurchase {
            id: "MelvorBase:BuyMagicStone".to_string(),
            display_name: "Buy Magic Stone".to_string(),
            icon: String::new(),
            description: None,
            subcategory: "MelvorBase:General".to_string(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:MagicStone".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
                bonuses: None,
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![gp(25)],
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

    let mut stone_req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "MelvorBase:MagicStone".to_string(),
        },
    );
    stone_req.mode = CalcMode::TargetQuantity(5);
    let alts = runner
        .preview_node_alternatives(&stone_req, &["MelvorBase:MagicStone".to_string()], &token)
        .expect("preview_node_alternatives succeeds");
    assert!(
        !alts.iter().any(|a| matches!(
            &a.source_kind,
            SourceKind::Gathering { recipe_id, .. } if recipe_id == "MelvorBase:MiningGlobalBonus"
        )),
        "MiningGlobalBonus must NEVER leak into preview_node_alternatives: {alts:?}"
    );

    // Subtest B + C: Dungeon Wave 2 lethal warning + SlayerMaster multi-trial per_enemy & final_stats
    let mut ccat = build_combat_auto_equip_catalog();
    ccat.skills.insert(
        "MelvorBase:Slayer".to_string(),
        make_skill("MelvorBase:Slayer", "Slayer", true),
    );
    // Safe enemy A & B (quick kills!)
    for (eid, name) in [
        ("MelvorBase:SafeSlimeA", "Safe Slime A"),
        ("MelvorBase:SafeSlimeB", "Safe Slime B"),
    ] {
        ccat.enemies.insert(
            eid.to_string(),
            Enemy {
                id: eid.to_string(),
                display_name: name.to_string(),
                icon: String::new(),
                levels: BTreeMap::from([
                    ("MelvorBase:Hitpoints".to_string(), 15),
                    ("MelvorBase:Attack".to_string(), 5),
                    ("MelvorBase:Strength".to_string(), 5),
                    ("MelvorBase:Defence".to_string(), 5),
                ]),
                stats: CombatStatsBlock {
                    stats: BTreeMap::from([
                        ("MelvorBase:AttackInterval".to_string(), 3_000.0),
                        ("MelvorBase:MeleeStrengthBonus".to_string(), 2.0),
                    ]),
                    power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 5.0)]),
                    protection_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 5.0)]),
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
    }
    // 2-wave Dungeon: Wave 1 = SafeSlimeA (safe), Wave 2 = HeavyBoss (lethal one-shot without defensive gear!)
    ccat.dungeons.insert(
        "MelvorBase:TwoWaveLair".to_string(),
        Dungeon {
            id: "MelvorBase:TwoWaveLair".to_string(),
            display_name: "Two Wave Lair".to_string(),
            icon: String::new(),
            category: "MelvorBase:Dungeons".to_string(),
            difficulty: None,
            darkness: 0,
            waves: vec![
                DungeonWave {
                    enemies: vec![DungeonWaveEnemy {
                        enemy_id: "MelvorBase:SafeSlimeA".to_string(),
                        weight: 100.0,
                    }],
                    count: 50, // Many safe slimes in Wave 1 so short trial may still be in Wave 1!
                },
                DungeonWave {
                    enemies: vec![DungeonWaveEnemy {
                        enemy_id: "MelvorBase:HeavyBoss".to_string(),
                        weight: 100.0,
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

    // Slayer area with TWO equal enemies + SlayerMaster
    ccat.combat_areas.insert(
        "MelvorBase:SlayerCave".to_string(),
        CombatArea {
            id: "MelvorBase:SlayerCave".to_string(),
            display_name: "Slayer Cave".to_string(),
            icon: String::new(),
            category: "MelvorBase:Slayer".to_string(),
            difficulty: None,
            darkness: 0,
            enemies: vec![
                "MelvorBase:SafeSlimeA".to_string(),
                "MelvorBase:SafeSlimeB".to_string(),
            ],
            passives: Vec::new(),
            effect: None,
            rewards: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    ccat.slayer_masters.insert(
        "MelvorBase:TestMaster".to_string(),
        SlayerMaster {
            id: "MelvorBase:TestMaster".to_string(),
            display_name: "Test Master".to_string(),
            icon: String::new(),
            areas: vec!["MelvorBase:SlayerCave".to_string()],
            unlock_requirements: Vec::new(),
            base_task_length: 25,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".to_string(),
                quantity: 10,
            },
            block_slots: Vec::new(),
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".to_string(),
                quantity: 100,
            },
            reward_currency: "MelvorBase:SlayerCoins".to_string(),
        },
    );
    ccat.acquisition_index = AcquisitionIndex::build(&ccat);
    let ccat = Arc::new(ccat);

    let mut cprof = default_test_profile();
    cprof.set_skill_level("MelvorBase:Hitpoints", 50);
    cprof.set_skill_level("MelvorBase:Attack", 50);
    cprof.set_skill_level("MelvorBase:Strength", 50);
    cprof.set_skill_level("MelvorBase:Defence", 50);
    cprof.set_skill_level("MelvorBase:Slayer", 50);
    let mut naked_sword_lo = SkillLoadout::default();
    naked_sword_lo.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:SteelSword".to_string(),
    );
    naked_sword_lo.attack_stance = Some("MelvorBase:Slash".to_string());
    naked_sword_lo.food = Some(ConsumableSlotConfig {
        item_id: "MelvorBase:BasicFood".to_string(),
        depletion_mode: DepletionMode::Infinite,
        quantity_override: None,
        enabled: true,
    });
    cprof
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), naked_sword_lo.clone());

    let crunner = SimRunner::new(Arc::clone(&ccat), cprof.clone());

    // B: Dungeon lethal warning MUST check ALL waves (Wave 2 boss is lethal even when Wave 1 is safe!)
    let dung_rep = crunner
        .run_combat_lab(
            &CombatLabRequest {
                profile: cprof.clone(),
                target: CombatTarget::Dungeon("MelvorBase:TwoWaveLair".to_string()),
                loadout_override: Some(naked_sword_lo.clone()),
                duration_hours: 0.05, // Short enough that Wave 1 isn't even finished yet!
                trials: 8,
                ..CombatLabRequest::default()
            },
            &token,
        )
        .expect("Dungeon Combat Lab succeeds");
    assert_eq!(dung_rep.dungeon_waves.len(), 2);
    assert!(
        !dung_rep.dungeon_waves[0]
            .encounter_summary
            .lethal_oneshot_warning
    );
    assert!(
        dung_rep.dungeon_waves[1]
            .encounter_summary
            .lethal_oneshot_warning
    );
    assert!(
        dung_rep.lethal_oneshot_warning,
        "Dungeon CombatLabReport.lethal_oneshot_warning must reflect Wave 2 lethality"
    );

    // C: SlayerMaster aggregates slayer_per_enemy across ALL trials AND populates final_stats!
    let slayer_rep = crunner
        .run_combat_lab(
            &CombatLabRequest {
                profile: cprof,
                target: CombatTarget::SlayerMaster("MelvorBase:TestMaster".to_string()),
                loadout_override: Some(naked_sword_lo),
                duration_hours: 0.05, // ~1 short task per trial -> single trial only hits 1 enemy, 32 trials hit BOTH!
                trials: 32,
                ..CombatLabRequest::default()
            },
            &token,
        )
        .expect("SlayerMaster Combat Lab succeeds");
    assert!(
        slayer_rep
            .slayer_per_enemy
            .contains_key("MelvorBase:SafeSlimeA")
            && slayer_rep
                .slayer_per_enemy
                .contains_key("MelvorBase:SafeSlimeB"),
        "SlayerMaster Combat Lab must aggregate per_enemy across all trials (got {:?})",
        slayer_rep.slayer_per_enemy.keys().collect::<Vec<_>>()
    );
    assert!(
        slayer_rep.final_stats.auto_eat_threshold.final_value > 0.0
            || !slayer_rep.final_stats.global_stats.is_empty()
            || !slayer_rep.final_stats.component_stats.is_empty(),
        "SlayerMaster Combat Lab must populate final_stats (got {:?})",
        slayer_rep.final_stats
    );
}

#[test]
fn test_review9_slayer_master_currency_node_honors_loadout_and_consumables() {
    let mut ccat = build_combat_auto_equip_catalog();
    ccat.skills.insert(
        "MelvorBase:Ranged".to_string(),
        make_skill("MelvorBase:Ranged", "Ranged", true),
    );
    ccat.skills.insert(
        "MelvorBase:Slayer".to_string(),
        make_skill("MelvorBase:Slayer", "Slayer", true),
    );
    ccat.skills.insert(
        "MelvorBase:Prayer".to_string(),
        make_skill("MelvorBase:Prayer", "Prayer", true),
    );
    ccat.combat_styles.insert(
        "MelvorBase:Ranged".to_string(),
        CombatStyle {
            id: "MelvorBase:Ranged".to_string(),
            display_name: "Ranged".to_string(),
            icon: String::new(),
            max_hitpoints_level: "MelvorBase:Hitpoints".to_string(),
            max_ward_stat: "MelvorBase:MaximumWard".to_string(),
            armour_stat: "MelvorBase:Armour".to_string(),
            lifesteal_stat: "MelvorBase:Lifesteal".to_string(),
            attack_interval_stat: "MelvorBase:AttackInterval".to_string(),
            accuracy_rating_levels: vec![LevelRatio {
                level_id: "MelvorBase:Ranged".to_string(),
                ratio: 1.0,
            }],
            evasion_levels: vec![LevelRatio {
                level_id: "MelvorBase:Defence".to_string(),
                ratio: 1.0,
            }],
            max_hit_formula: Some(TypedData {
                kind: "MelvorBase:StrengthBonus".to_string(),
                data: json!({
                    "StrengthBonusStat": "MelvorBase:RangedStrengthBonus",
                    "Levels": [{ "Level": "MelvorBase:Ranged", "Ratio": 1.0 }]
                }),
            }),
            combat_level_ratios: vec![LevelRatio {
                level_id: "MelvorBase:Ranged".to_string(),
                ratio: 0.65,
            }],
            uses_spells: false,
        },
    );
    ccat.attack_stances.insert(
        "MelvorBase:Accurate".to_string(),
        AttackStance {
            id: "MelvorBase:Accurate".to_string(),
            display_name: "Accurate".to_string(),
            icon: String::new(),
            combat_style: "MelvorBase:Ranged".to_string(),
            accuracy_stat: "MelvorBase:AccurateAttackBonus".to_string(),
            evasion_stat: "MelvorBase:SlashDefenceBonus".to_string(),
            experience_gain: vec![DamageExperienceGain {
                skill_id: "MelvorBase:Ranged".to_string(),
                experience_per_damage: 0.4,
            }],
            bonuses: None,
        },
    );
    ccat.weapon_types.insert(
        "MelvorBase:Bow".to_string(),
        WeaponType {
            id: "MelvorBase:Bow".to_string(),
            display_name: "Bow".to_string(),
            stances: vec!["MelvorBase:Accurate".to_string()],
        },
    );
    for id in [
        "MelvorBase:AccurateAttackBonus",
        "MelvorBase:RangedStrengthBonus",
    ] {
        ccat.combat_stats.insert(
            id.to_string(),
            CombatStatDef {
                id: id.to_string(),
                display_name: id.to_string(),
                display_name_short: None,
                icon: String::new(),
                is_percent: false,
                allow_negative: true,
                display_priority: 0,
                category: None,
            },
        );
    }
    ccat.equipment_slots.insert(
        "MelvorBase:Ammo".to_string(),
        EquipmentSlot {
            id: "MelvorBase:Ammo".to_string(),
            display_name: "Ammo".to_string(),
            fits_type: "MelvorBase:Ammo".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    ccat.prayer_slots.insert(
        "MelvorBase:CombatPrayer".to_string(),
        PrayerSlot {
            id: "MelvorBase:CombatPrayer".to_string(),
            fits_type: "MelvorBase:CombatPrayer".to_string(),
            unlock_requirements: Vec::new(),
        },
    );

    let mut bow = make_item("MelvorBase:TestBow", "Test Bow", 100);
    bow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".to_string(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([
                ("MelvorBase:AttackInterval".to_string(), 2_000.0),
                ("MelvorBase:AccurateAttackBonus".to_string(), 60.0),
                ("MelvorBase:RangedStrengthBonus".to_string(), 30.0),
            ]),
            power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 80.0)]),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: None,
        can_equip_quantity: false,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    bow.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Bow".to_string(),
        damage_type: "MelvorBase:Normal".to_string(),
        elements: vec!["MelvorBase:Neutral".to_string()],
        required_ammo_type: Some("MelvorBase:Arrows".to_string()),
    });
    ccat.items.insert(bow.id.clone(), bow);

    let mut arrow = make_item("MelvorBase:IronArrow", "Iron Arrow", 6);
    arrow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ammo".to_string(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:RangedStrengthBonus".to_string(), 10.0)]),
            power_ratings: BTreeMap::new(),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: None,
        can_equip_quantity: true,
        attacks: Vec::new(),
        ammo_type: Some("MelvorBase:Arrows".to_string()),
        consumes_on: Vec::new(),
    });
    ccat.items.insert(arrow.id.clone(), arrow);

    ccat.prayers.insert(
        "MelvorBase:SharpEye".to_string(),
        Prayer {
            id: "MelvorBase:SharpEye".to_string(),
            display_name: "Sharp Eye".to_string(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:CombatPrayer".to_string(),
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:Character",
                    "PercentMaxHit",
                    0.10,
                    Some(char_ctx("Player")),
                )],
                combat_effect: Vec::new(),
            }),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".to_string(),
                quantity: 2,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:AttackTurn".to_string(),
                data: json!({
                    "Character": { "Entity": "MelvorBase:Combat", "Component": "Player" }
                }),
            }),
            unlock_requirements: Vec::new(),
        },
    );

    // Slayer mob dropping fixed 100 GoldPieces per kill
    ccat.enemies.insert(
        "MelvorBase:GoldSlime".to_string(),
        Enemy {
            id: "MelvorBase:GoldSlime".to_string(),
            display_name: "Gold Slime".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([
                ("MelvorBase:Hitpoints".to_string(), 25),
                ("MelvorBase:Attack".to_string(), 5),
                ("MelvorBase:Strength".to_string(), 5),
                ("MelvorBase:Defence".to_string(), 5),
            ]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([
                    ("MelvorBase:AttackInterval".to_string(), 3_000.0),
                    ("MelvorBase:MeleeStrengthBonus".to_string(), 2.0),
                ]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 5.0)]),
                protection_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 5.0)]),
            },
            damage_type: Some("MelvorBase:Normal".to_string()),
            element: Some("MelvorBase:Neutral".to_string()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Slash".to_string(),
                weight: 100.0,
            }],
            drops: DropPool {
                fixed_items: Vec::new(),
                item_tables: Vec::new(),
                fixed_currencies: vec![CurrencyRange {
                    currency_id: "MelvorBase:GoldPieces".to_string(),
                    min_quantity: 100,
                    max_quantity: 100,
                }],
            },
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
    ccat.combat_areas.insert(
        "MelvorBase:GoldCave".to_string(),
        CombatArea {
            id: "MelvorBase:GoldCave".to_string(),
            display_name: "Gold Cave".to_string(),
            icon: String::new(),
            category: "MelvorBase:Slayer".to_string(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["MelvorBase:GoldSlime".to_string()],
            passives: Vec::new(),
            effect: None,
            rewards: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    ccat.slayer_masters.insert(
        "MelvorBase:GoldMaster".to_string(),
        SlayerMaster {
            id: "MelvorBase:GoldMaster".to_string(),
            display_name: "Gold Master".to_string(),
            icon: String::new(),
            areas: vec!["MelvorBase:GoldCave".to_string()],
            unlock_requirements: Vec::new(),
            base_task_length: 10,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".to_string(),
                quantity: 5,
            },
            block_slots: Vec::new(),
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".to_string(),
                quantity: 50,
            },
            reward_currency: "MelvorBase:SlayerCoins".to_string(),
        },
    );
    ccat.acquisition_index = AcquisitionIndex::build(&ccat);
    let ccat = Arc::new(ccat);

    let mut profile = default_test_profile();
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    profile.set_skill_level("MelvorBase:Ranged", 50);
    profile.set_skill_level("MelvorBase:Defence", 50);
    profile.set_skill_level("MelvorBase:Slayer", 50);
    profile.set_skill_level("MelvorBase:Prayer", 50);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:IronArrow", 10_000);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:DamagePotion", 10_000);
    profile
        .owned_pool
        .set_currency("MelvorBase:PrayerPoints", 10_000);
    // Notice: profile's default Combat loadout is completely EMPTY (unarmed, no ammo/potion/prayer!)

    // Supply a node-level loadout override equipping Bow + IronArrow + DamagePotion + SharpEye Prayer!
    let mut override_lo = SkillLoadout::default();
    override_lo.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestBow".to_string(),
    );
    override_lo.equipment.insert(
        "MelvorBase:Ammo".to_string(),
        "MelvorBase:IronArrow".to_string(),
    );
    override_lo.attack_stance = Some("MelvorBase:Accurate".to_string());
    override_lo.ammo = Some(ConsumableSlotConfig {
        item_id: "MelvorBase:IronArrow".to_string(),
        depletion_mode: DepletionMode::Deplete,
        quantity_override: None,
        enabled: true,
    });
    override_lo.potion = Some(ConsumableSlotConfig {
        item_id: "MelvorBase:DamagePotion".to_string(),
        depletion_mode: DepletionMode::Deplete,
        quantity_override: None,
        enabled: true,
    });
    override_lo.prayers.insert(
        "MelvorBase:CombatPrayer".to_string(),
        "MelvorBase:SharpEye".to_string(),
    );
    override_lo.prayer_depletion_mode = DepletionMode::Deplete;

    let runner = SimRunner::new(Arc::clone(&ccat), profile.clone());
    let token = SimJobToken::new();
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Currency {
            currency_id: "MelvorBase:SlayerCoins".to_string(),
        },
    );
    req.mode = CalcMode::TargetQuantity(50);
    req.stage1_trials = 8;
    req.stage2_trials = 8;
    req.node_overrides.insert(
        "MelvorBase:SlayerCoins".to_string(),
        ChainNodeOverride {
            loadout: Some(override_lo),
            ..ChainNodeOverride::default()
        },
    );

    let rep = runner
        .run_chain_two_stage(&req, &token, |_| {})
        .expect("SlayerMaster currency chain with loadout override succeeds");

    // 1. Overridden Ranged loadout was actually used -> Ranged XP > 0, IronArrow + DamagePotion + PrayerPoints recorded!
    assert!(
        rep.xp_by_skill
            .get("MelvorBase:Ranged")
            .copied()
            .unwrap_or(0.0)
            > 0.0,
        "SlayerMaster currency node must use node loadout override (expected Ranged XP > 0, got {:?})",
        rep.xp_by_skill
    );
    let cons_qty = |id: &str| {
        rep.root
            .consumables
            .iter()
            .find(|c| c.item_id == id)
            .map_or(0.0, |c| c.total_consumed)
    };
    assert!(
        cons_qty("MelvorBase:IronArrow") > 0.0,
        "SlayerMaster currency node must record ammo_consumed"
    );
    assert!(
        cons_qty("MelvorBase:DamagePotion") > 0.0,
        "SlayerMaster currency node must record consumables_consumed (DamagePotion)"
    );
    assert!(
        cons_qty("MelvorBase:PrayerPoints") > 0.0,
        "SlayerMaster currency node must record prayer_points_consumed"
    );
    // 2. Non-self consumable GP cost reflects ammo + potion cost, and looted GP flows into byproduct_gp!
    assert!(
        rep.gp_non_self_farmed_consumables > 0.0,
        "SlayerMaster currency node must account for ammo + potion GP cost"
    );
    assert!(
        rep.byproduct_gp > 0.0,
        "SlayerMaster currency node must record currency_looted GP into byproduct_gp (got {})",
        rep.byproduct_gp
    );
}

#[test]
fn test_final_review_auto_equip_utility_slots_fits_type_no_duplication_and_potion_unlock() {
    let mut cat = build_supply_chain_catalog();

    // Two sibling live-style Utility slots sharing the same `fits_type` ("MelvorBase:MiningUtility")
    // while having distinct slot IDs ("MelvorBase:MiningUtility1" and "MelvorBase:MiningUtility2").
    for slot_id in ["MelvorBase:MiningUtility1", "MelvorBase:MiningUtility2"] {
        cat.toolbelt_slots.insert(
            slot_id.to_string(),
            ToolbeltSlot {
                id: slot_id.to_string(),
                display_name: slot_id.to_string(),
                skill_id: Some("MelvorBase:Mining".to_string()),
                fits_type: "MelvorBase:MiningUtility".to_string(),
                unlock_requirements: Vec::new(),
            },
        );
    }

    // Also add a live-style Mining Potion slot whose `id` differs from its `fits_type` and is
    // initially gated behind Mining Level 50, to verify stats.rs potion slot unlock matching.
    cat.toolbelt_slots.insert(
        "MelvorBase:MiningPotionSlot1".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:MiningPotionSlot1".to_string(),
            display_name: "Mining Potion Slot 1".to_string(),
            skill_id: Some("MelvorBase:Mining".to_string()),
            fits_type: "MelvorBase:MiningPotion".to_string(),
            unlock_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Mining".to_string(),
                    level: 50,
                },
            }],
        },
    );

    let make_utility = |id: &str, name: &str, speed_reduction: f64| -> Item {
        let mut it = make_item(id, name, 100);
        it.capabilities.toolbelt = Some(ToolbeltCapability {
            fits_in_slot: "MelvorBase:MiningUtility".to_string(),
            requirements: Vec::new(),
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:Action",
                    "PercentInterval",
                    speed_reduction,
                    Some(json!({
                        "Component": { "Entity": "MelvorBase:Mining", "Component": "Action" }
                    })),
                )],
                combat_effect: Vec::new(),
            }),
            can_equip_quantity: false,
            consumes_on: Vec::new(),
        });
        it
    };

    // Two distinct MiningUtility items — UtilA is stronger (-20%), UtilB is second-best (-10%).
    // Also add a 2-piece toolbelt set bonus spanning both to cover set-seed construction too!
    cat.items.insert(
        "MelvorBase:MiningUtilA".to_string(),
        make_utility("MelvorBase:MiningUtilA", "Mining Charm A", -0.20),
    );
    cat.items.insert(
        "MelvorBase:MiningUtilB".to_string(),
        make_utility("MelvorBase:MiningUtilB", "Mining Charm B", -0.10),
    );
    cat.equipment_set_bonuses.insert(
        "MelvorBase:MinerUtilitySet".to_string(),
        EquipmentSetBonus {
            id: "MelvorBase:MinerUtilitySet".to_string(),
            display_name: "Miner Utility Set".to_string(),
            items: vec![
                "MelvorBase:MiningUtilA".to_string(),
                "MelvorBase:MiningUtilB".to_string(),
            ],
            bonuses: vec![EquipmentSetBonusTier {
                item_count: 2,
                modifiers: ModifierBundle {
                    global: Vec::new(),
                    component: vec![comp_mod(
                        "MelvorBase:Experience",
                        "PercentXPGained",
                        0.15,
                        Some(json!({
                            "Component": { "Entity": "MelvorBase:Mining", "Component": "Experience" }
                        })),
                    )],
                    combat_effect: Vec::new(),
                },
            }],
            applies_to: Vec::new(),
        },
    );

    let mut pot = make_item("MelvorBase:MiningPotI", "Mining Potion I", 50);
    pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:MiningPotion".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:Action",
                "PercentInterval",
                -0.12,
                Some(json!({
                    "Component": { "Entity": "MelvorBase:Mining", "Component": "Action" }
                })),
            )],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: true,
        consumes_on: Vec::new(),
    });
    cat.items.insert(pot.id.clone(), pot);

    let mut profile = default_test_profile();
    profile.set_skill_level("MelvorBase:Mining", 20);
    profile
        .owned_pool
        .owned_items
        .insert("MelvorBase:MiningUtilA".to_string());
    profile
        .owned_pool
        .owned_items
        .insert("MelvorBase:MiningUtilB".to_string());
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:MiningPotI", 100);

    // 1. Verify stats.rs potion slot unlock matching `slot_def.fits_type == tb.fits_in_slot`:
    //    Locked at Mining Lv 20 -> potion modifier is NOT applied; unlocked at Lv 50 -> applied!
    let pot_loadout = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:MiningPotI".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: None,
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    let mining_ctx = mi2_sim::stats::ModifierContext::for_skill("MelvorBase:Mining");
    let locked_stats = mi2_sim::stats::aggregate_stats(&cat, &profile, &pot_loadout, &mining_ctx);
    assert!(
        approx_eq(
            locked_stats.component_value("MelvorBase:Action", "PercentInterval"),
            0.0,
            1e-9
        ),
        "locked potion slot matched via fits_type must block potion bonus"
    );
    let mut unlocked_profile = profile.clone();
    unlocked_profile.set_skill_level("MelvorBase:Mining", 50);
    let unlocked_stats =
        mi2_sim::stats::aggregate_stats(&cat, &unlocked_profile, &pot_loadout, &mining_ctx);
    assert!(
        approx_eq(
            unlocked_stats.component_value("MelvorBase:Action", "PercentInterval"),
            -0.12,
            1e-9
        ),
        "unlocked potion slot matched via fits_type must apply potion bonus"
    );

    // 2. Verify Auto-Equip Best Owned equips BOTH distinct `*Utility` items across Utility1 & Utility2
    //    without duplicating one item across sibling slots!
    let cat_arc = Arc::new(cat);
    let runner = SimRunner::new(Arc::clone(&cat_arc), profile.clone());
    let target = AutoEquipTarget::SkillAction(SkillActionTarget::Mining {
        recipe_id: "MelvorBase:MineCopper".to_string(),
    });
    let res = runner.auto_equip_best_owned(&profile, &target, AutoEquipGoal::MaxXpPerHr, false);
    let u1 = res
        .recommended_loadout
        .toolbelt
        .get("MelvorBase:MiningUtility1")
        .map(String::as_str);
    let u2 = res
        .recommended_loadout
        .toolbelt
        .get("MelvorBase:MiningUtility2")
        .map(String::as_str);
    assert!(
        u1.is_some() && u2.is_some(),
        "Auto-Equip must populate both MiningUtility1 and MiningUtility2 (got {:?})",
        res.recommended_loadout.toolbelt
    );
    assert_ne!(
        u1, u2,
        "Auto-Equip must never duplicate one unique utility item across sibling slots (got {:?})",
        res.recommended_loadout.toolbelt
    );
    let equipped_set: std::collections::BTreeSet<&str> = [u1.unwrap(), u2.unwrap()].into();
    assert_eq!(
        equipped_set,
        std::collections::BTreeSet::from(["MelvorBase:MiningUtilA", "MelvorBase:MiningUtilB"])
    );
    assert!(
        res.recommended_xp_per_hr > res.baseline_xp_per_hr,
        "equipping both utility items must improve XP/hr ({} vs {})",
        res.recommended_xp_per_hr,
        res.baseline_xp_per_hr
    );
}

fn build_ranged_prayer_combat_catalog() -> GameCatalog {
    let mut ccat = build_combat_auto_equip_catalog();
    ccat.skills.insert(
        "MelvorBase:Ranged".to_string(),
        make_skill("MelvorBase:Ranged", "Ranged", true),
    );
    ccat.skills.insert(
        "MelvorBase:Prayer".to_string(),
        make_skill("MelvorBase:Prayer", "Prayer", true),
    );
    ccat.currencies.insert(
        "MelvorBase:PrayerPoints".to_string(),
        Currency {
            id: "MelvorBase:PrayerPoints".to_string(),
            display_name: "Prayer Points".to_string(),
            display_name_short: "PP".to_string(),
            icon: String::new(),
            display_priority: 2,
        },
    );
    ccat.combat_styles.insert(
        "MelvorBase:Ranged".to_string(),
        CombatStyle {
            id: "MelvorBase:Ranged".to_string(),
            display_name: "Ranged".to_string(),
            icon: String::new(),
            max_hitpoints_level: "MelvorBase:Hitpoints".to_string(),
            max_ward_stat: "MelvorBase:MaximumWard".to_string(),
            armour_stat: "MelvorBase:Armour".to_string(),
            lifesteal_stat: "MelvorBase:Lifesteal".to_string(),
            attack_interval_stat: "MelvorBase:AttackInterval".to_string(),
            accuracy_rating_levels: vec![LevelRatio {
                level_id: "MelvorBase:Ranged".to_string(),
                ratio: 1.0,
            }],
            evasion_levels: vec![LevelRatio {
                level_id: "MelvorBase:Defence".to_string(),
                ratio: 1.0,
            }],
            max_hit_formula: Some(TypedData {
                kind: "MelvorBase:StrengthBonus".to_string(),
                data: json!({
                    "StrengthBonusStat": "MelvorBase:RangedStrengthBonus",
                    "Levels": [{ "Level": "MelvorBase:Ranged", "Ratio": 1.0 }]
                }),
            }),
            combat_level_ratios: vec![LevelRatio {
                level_id: "MelvorBase:Ranged".to_string(),
                ratio: 0.65,
            }],
            uses_spells: false,
        },
    );
    ccat.attack_stances.insert(
        "MelvorBase:Accurate".to_string(),
        AttackStance {
            id: "MelvorBase:Accurate".to_string(),
            display_name: "Accurate".to_string(),
            icon: String::new(),
            combat_style: "MelvorBase:Ranged".to_string(),
            accuracy_stat: "MelvorBase:AccurateAttackBonus".to_string(),
            evasion_stat: "MelvorBase:SlashDefenceBonus".to_string(),
            experience_gain: vec![
                DamageExperienceGain {
                    skill_id: "MelvorBase:Hitpoints".to_string(),
                    experience_per_damage: 0.133,
                },
                DamageExperienceGain {
                    skill_id: "MelvorBase:Ranged".to_string(),
                    experience_per_damage: 0.4,
                },
            ],
            bonuses: None,
        },
    );
    ccat.weapon_types.insert(
        "MelvorBase:Bow".to_string(),
        WeaponType {
            id: "MelvorBase:Bow".to_string(),
            display_name: "Bow".to_string(),
            stances: vec!["MelvorBase:Accurate".to_string()],
        },
    );
    for id in [
        "MelvorBase:AccurateAttackBonus",
        "MelvorBase:RangedStrengthBonus",
    ] {
        ccat.combat_stats.insert(
            id.to_string(),
            CombatStatDef {
                id: id.to_string(),
                display_name: id.to_string(),
                display_name_short: None,
                icon: String::new(),
                is_percent: false,
                allow_negative: true,
                display_priority: 0,
                category: None,
            },
        );
    }
    ccat.equipment_slots.insert(
        "MelvorBase:Ammo".to_string(),
        EquipmentSlot {
            id: "MelvorBase:Ammo".to_string(),
            display_name: "Ammo".to_string(),
            fits_type: "MelvorBase:Ammo".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    ccat.prayer_slots.insert(
        "MelvorBase:CombatPrayer".to_string(),
        PrayerSlot {
            id: "MelvorBase:CombatPrayer".to_string(),
            fits_type: "MelvorBase:CombatPrayer".to_string(),
            unlock_requirements: Vec::new(),
        },
    );

    let mut bow = make_item("MelvorBase:TestBow", "Test Bow", 100);
    bow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".to_string(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([
                ("MelvorBase:AttackInterval".to_string(), 2_000.0),
                ("MelvorBase:AccurateAttackBonus".to_string(), 25.0),
            ]),
            power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 20.0)]),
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
    bow.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Bow".to_string(),
        damage_type: "MelvorBase:Normal".to_string(),
        elements: vec!["MelvorBase:Neutral".to_string()],
        required_ammo_type: Some("MelvorBase:Arrows".to_string()),
    });
    ccat.items.insert(bow.id.clone(), bow);

    let mut arrow = make_item("MelvorBase:IronArrow", "Iron Arrow", 5);
    arrow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ammo".to_string(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:RangedStrengthBonus".to_string(), 15.0)]),
            power_ratings: BTreeMap::new(),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:Character",
                "PercentMaxHit",
                0.08,
                Some(char_ctx("Player")),
            )],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: true,
        attacks: Vec::new(),
        ammo_type: Some("MelvorBase:Arrows".to_string()),
        consumes_on: Vec::new(),
    });
    ccat.items.insert(arrow.id.clone(), arrow);

    ccat.prayers.insert(
        "MelvorBase:SharpEye".to_string(),
        Prayer {
            id: "MelvorBase:SharpEye".to_string(),
            display_name: "Sharp Eye".to_string(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:CombatPrayer".to_string(),
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:Character",
                    "PercentMaxHit",
                    0.10,
                    Some(char_ctx("Player")),
                )],
                combat_effect: Vec::new(),
            }),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".to_string(),
                quantity: 2,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:AttackTurn".to_string(),
                data: json!({
                    "Character": { "Entity": "MelvorBase:Combat", "Component": "Player" }
                }),
            }),
            unlock_requirements: Vec::new(),
        },
    );

    ccat.enemies.insert(
        "MelvorBase:TargetDummy".to_string(),
        Enemy {
            id: "MelvorBase:TargetDummy".to_string(),
            display_name: "Target Dummy".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([
                ("MelvorBase:Hitpoints".to_string(), 25),
                ("MelvorBase:Attack".to_string(), 1),
                ("MelvorBase:Strength".to_string(), 1),
                ("MelvorBase:Defence".to_string(), 1),
            ]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([
                    ("MelvorBase:AttackInterval".to_string(), 4_000.0),
                    ("MelvorBase:MeleeStrengthBonus".to_string(), 1.0),
                ]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 1.0)]),
                protection_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 1.0)]),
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
    ccat.acquisition_index = AcquisitionIndex::build(&ccat);
    ccat
}

#[test]
fn test_final_review_ranged_ammo_fallback_in_stats_and_combat_when_ammo_slot_unset() {
    let ccat = Arc::new(build_ranged_prayer_combat_catalog());
    let mut profile = default_test_profile();
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    profile.set_skill_level("MelvorBase:Ranged", 50);
    profile.set_skill_level("MelvorBase:Defence", 50);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:IronArrow", 1_000);

    // Equip bow ONLY + configure `loadout.ammo` WITHOUT `loadout.equipment["MelvorBase:Ammo"]`!
    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestBow".to_string(),
    );
    loadout.attack_stance = Some("MelvorBase:Accurate".to_string());
    loadout.ammo = Some(ConsumableSlotConfig {
        item_id: "MelvorBase:IronArrow".to_string(),
        depletion_mode: DepletionMode::Deplete,
        quantity_override: None,
        enabled: true,
    });

    // 1. stats.rs aggregate_stats applies IronArrow's +8% PercentMaxHit modifier
    let combat_ctx = mi2_sim::stats::ModifierContext::for_combat();
    let agg = mi2_sim::stats::aggregate_stats(&ccat, &profile, &loadout, &combat_ctx);
    assert!(
        approx_eq(
            agg.component_value("MelvorBase:Character", "PercentMaxHit"),
            0.08,
            1e-9
        ),
        "stats.rs must fall back to loadout.ammo when MelvorBase:Ammo equipment slot is unset"
    );

    // 2. combat/tick.rs fires arrows, deals damage, earns Ranged XP, and consumes ammo!
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
    let res = mi2_sim::combat::simulate_combat_trial_with_config(
        &ccat,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:TargetDummy".to_string()),
        mi2_sim::combat::CombatStopCondition::Kills(5),
        None,
        &mi2_sim::combat::CombatSimConfig::default(),
        &mut rng,
    );
    assert_eq!(res.kills, 5, "player must kill target using fallback ammo");
    assert!(
        res.ammo_consumed > 0,
        "fallback ammo must be consumed during ranged attacks"
    );
    assert!(
        res.xp_gained
            .get("MelvorBase:Ranged")
            .copied()
            .unwrap_or(0.0)
            > 0.0,
        "fallback ammo must allow ranged XP gain"
    );
}

#[test]
fn test_final_review_prayer_points_supply_tree_mode_and_currency_stock_runtime() {
    let ccat = Arc::new(build_ranged_prayer_combat_catalog());
    let mut profile = default_test_profile();
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    profile.set_skill_level("MelvorBase:Ranged", 50);
    profile.set_skill_level("MelvorBase:Defence", 50);
    profile.set_skill_level("MelvorBase:Prayer", 50);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:IronArrow", 10_000);
    profile
        .owned_pool
        .set_currency("MelvorBase:PrayerPoints", 5_000);

    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestBow".to_string(),
    );
    loadout.equipment.insert(
        "MelvorBase:Ammo".to_string(),
        "MelvorBase:IronArrow".to_string(),
    );
    loadout.attack_stance = Some("MelvorBase:Accurate".to_string());
    loadout.ammo = Some(ConsumableSlotConfig {
        item_id: "MelvorBase:IronArrow".to_string(),
        depletion_mode: DepletionMode::Infinite,
        quantity_override: None,
        enabled: true,
    });
    loadout.prayers.insert(
        "MelvorBase:CombatPrayer".to_string(),
        "MelvorBase:SharpEye".to_string(),
    );
    loadout.prayer_depletion_mode = DepletionMode::Deplete;
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), loadout.clone());

    let runner = SimRunner::new(Arc::clone(&ccat), profile.clone());
    let token = SimJobToken::new();

    // Case 1: Deplete mode -> reports currency stock (5,000) and positive finite stock runtime!
    let mut req_dep = ChainRequest::new(
        profile.clone(),
        ChainTarget::Combat(CombatTarget::Enemy("MelvorBase:TargetDummy".to_string())),
    );
    req_dep.mode = CalcMode::TargetQuantity(20);
    req_dep.stage1_trials = 4;
    req_dep.stage2_trials = 4;
    let rep_dep = runner
        .run_chain_two_stage(&req_dep, &token, |_| {})
        .expect("Deplete prayer chain succeeds");
    let pp_dep = rep_dep
        .root
        .consumables
        .iter()
        .find(|c| c.item_id == "MelvorBase:PrayerPoints")
        .expect("PrayerPoints entry in Supply Tree");
    assert_eq!(pp_dep.depletion_mode, DepletionMode::Deplete);
    assert_eq!(pp_dep.starting_stock, 5_000);
    assert!(
        pp_dep.stock_runtime_hours.is_some_and(|h| h > 0.0),
        "Deplete mode PrayerPoints must compute positive runtime from currency stock (got {:?})",
        pp_dep.stock_runtime_hours
    );

    // Case 2: Infinite mode -> reports DepletionMode::Infinite and None finite runtime!
    loadout.prayer_depletion_mode = DepletionMode::Infinite;
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), loadout);
    let mut req_inf = ChainRequest::new(
        profile,
        ChainTarget::Combat(CombatTarget::Enemy("MelvorBase:TargetDummy".to_string())),
    );
    req_inf.mode = CalcMode::TargetQuantity(20);
    req_inf.stage1_trials = 4;
    req_inf.stage2_trials = 4;
    let rep_inf = runner
        .run_chain_two_stage(&req_inf, &token, |_| {})
        .expect("Infinite prayer chain succeeds");
    let pp_inf = rep_inf
        .root
        .consumables
        .iter()
        .find(|c| c.item_id == "MelvorBase:PrayerPoints")
        .expect("PrayerPoints entry in Supply Tree (Infinite)");
    assert_eq!(pp_inf.depletion_mode, DepletionMode::Infinite);
    assert_eq!(pp_inf.starting_stock, 5_000);
    assert_eq!(pp_inf.stock_runtime_hours, None);
}

#[test]
fn test_final_review_combat_target_level_and_target_xp_default_skill_id_none() {
    let ccat = Arc::new(build_ranged_prayer_combat_catalog());
    let mut profile = default_test_profile();
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    profile.set_skill_level("MelvorBase:Ranged", 10); // Lv 10 = 1,154 XP; Lv 12 = 1,584 XP (~430 XP needed)
    profile.set_skill_level("MelvorBase:Defence", 50);

    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestBow".to_string(),
    );
    loadout.equipment.insert(
        "MelvorBase:Ammo".to_string(),
        "MelvorBase:IronArrow".to_string(),
    );
    loadout.attack_stance = Some("MelvorBase:Accurate".to_string());
    loadout.ammo = Some(ConsumableSlotConfig {
        item_id: "MelvorBase:IronArrow".to_string(),
        depletion_mode: DepletionMode::Infinite,
        quantity_override: None,
        enabled: true,
    });
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), loadout);

    let runner = SimRunner::new(Arc::clone(&ccat), profile.clone());
    let token = SimJobToken::new();

    // 1. TargetLevel with skill_id: None resolves to active AttackStance's primary skill (Ranged),
    //    NOT falling back to 1 kill!
    let mut req_lvl = ChainRequest::new(
        profile.clone(),
        ChainTarget::Combat(CombatTarget::Enemy("MelvorBase:TargetDummy".to_string())),
    );
    req_lvl.mode = CalcMode::TargetLevel {
        skill_id: None,
        target_level: 12,
    };
    req_lvl.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req_lvl.stage1_trials = 4;
    req_lvl.stage2_trials = 4;
    let rep_lvl = runner
        .run_chain_two_stage(&req_lvl, &token, |_| {})
        .expect("TargetLevel with skill_id: None on Combat succeeds");
    let ranged_xp = rep_lvl
        .xp_by_skill
        .get("MelvorBase:Ranged")
        .copied()
        .unwrap_or(0.0);
    let expected_delta =
        mi2_sim::skills::standard_xp_for_level(12) - mi2_sim::skills::standard_xp_for_level(10);
    assert!(
        ranged_xp >= expected_delta - 1.0,
        "TargetLevel(None, 12) must solve Ranged XP >= {} (got {}, kills={})",
        expected_delta,
        ranged_xp,
        rep_lvl.output_quantity
    );
    assert!(
        rep_lvl.output_quantity > 1.5,
        "TargetLevel(None, 12) must take multiple kills, not degenerate to 1 kill (got {})",
        rep_lvl.output_quantity
    );

    // 2. TargetXp with skill_id: None sums all `is_combat` skill XP matching `target_xp_for_map`!
    let mut req_xp = ChainRequest::new(
        profile,
        ChainTarget::Combat(CombatTarget::Enemy("MelvorBase:TargetDummy".to_string())),
    );
    req_xp.mode = CalcMode::TargetXp {
        skill_id: None,
        xp_gain: 500.0,
    };
    req_xp.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req_xp.stage1_trials = 4;
    req_xp.stage2_trials = 4;
    let rep_xp = runner
        .run_chain_two_stage(&req_xp, &token, |_| {})
        .expect("TargetXp with skill_id: None on Combat succeeds");
    let combined_combat_xp: f64 = rep_xp
        .xp_by_skill
        .iter()
        .filter(|(k, _)| ccat.skills.get(*k).is_some_and(|s| s.is_combat))
        .map(|(_, &v)| v)
        .sum();
    assert!(
        combined_combat_xp >= 499.0,
        "TargetXp(None, 500) must reach >= 500 combined combat XP (got {}, kills={})",
        combined_combat_xp,
        rep_xp.output_quantity
    );
    assert!(
        rep_xp.output_quantity > 1.5,
        "TargetXp(None, 500) must take multiple kills (got {})",
        rep_xp.output_quantity
    );
}
