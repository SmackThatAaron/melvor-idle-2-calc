#[path = "support/skill_access.rs"]
mod skill_access;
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

    // Ore and bar prep overlap the grow cycle. Smithing needs the harvested herbs.
    let mut req_wall = req.clone();
    req_wall.denominator = RateDenominator::WallClockMax;
    let report_wall = runner
        .run_chain_two_stage(&req_wall, &token, |_| {})
        .expect("wall-clock chain simulation succeeds");

    let expected_wall_t = report_wall.passive_wall_hours + report_wall.root.active_hours;
    assert!(
        approx_eq(report_wall.denominator_hours, expected_wall_t, 1e-9),
        "elapsed {} expected {} active {} grow {} crafting {}",
        report_wall.denominator_hours,
        expected_wall_t,
        report_wall.active_hours,
        report_wall.passive_wall_hours,
        report_wall.root.active_hours
    );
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

    req_goal.self_supply_quantity = true;
    let self_supplied = runner
        .run_chain_two_stage(&req_goal, &token, |_| {})
        .expect("self-supplied quantity succeeds");
    let ore = find_node(&self_supplied.root, "MelvorBase:CopperOre").expect("CopperOre node");
    assert!(approx_eq(ore.qty_from_bank, 0.0, 1e-6));
    assert!(approx_eq(ore.qty_farmed, 100.0, 1e-6));
    assert!(approx_eq(self_supplied.banked_gp, 0.0, 1e-6));

    req_goal.mode = CalcMode::TargetLevel {
        skill_id: Some("MelvorBase:Smithing".to_string()),
        target_level: 51,
    };
    for self_supply in [true, false] {
        req_goal.self_supply_quantity = self_supply;
        let level_plan = runner
            .run_chain_two_stage(&req_goal, &token, |_| {})
            .expect("smithing level goal succeeds");
        let ore = find_node(&level_plan.root, "MelvorBase:CopperOre").expect("CopperOre node");
        assert!(ore.qty_farmed > 0.0);
        let expected_bank = if self_supply { 0.0 } else { 60.0 };
        assert!(approx_eq(ore.qty_from_bank, expected_bank, 1e-6));
    }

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
    // Keep the two-second wall limit independent of unrelated multisecond
    // catalog tests queued ahead of this preview on the global worker pool.
    rayon::ThreadPoolBuilder::new()
        .num_threads(2)
        .build()
        .unwrap()
        .install(alternative_dropdown_deltas_and_two_stage_cancellation);
}

fn alternative_dropdown_deltas_and_two_stage_cancellation() {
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
    skill_access::earn_skill_access(&mut profile);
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

    // 1. Live Smithing chain (prefer Copper/Bronze Ore -> Bar -> Item, else first truly unlocked recipe)
    let lookup = catalog.acquisition_index.lookup();
    let smith_recipe = catalog
        .artisan_recipes
        .values()
        .find(|r| {
            r.skill_id == "MelvorBase:Smithing"
                && (r.id.contains("Bronze") || r.id.contains("Copper"))
                && !r.products.is_empty()
                && !r.ingredients.items.is_empty()
                && mi2_data::requirements::evaluate_requirements_with_lookup(
                    &catalog.effective_artisan_recipe_requirements(r),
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
                        &catalog.effective_artisan_recipe_requirements(r),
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
                quantity: 2, // 2 * 0.96 happiness = 1.92 -> floor = 1 Wool/hr!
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

    // A free second plot can supply one herb without removing the flower.
    let mut extra = (*catalog).clone();
    let mut plot = extra.farming_plots["MelvorBase:HerbPlot1"].clone();
    plot.id = "MelvorBase:HerbPlot2".into();
    let mut order = req_disp.clone();
    order.profile.farming.unlocked_plots.insert(plot.id.clone());
    order.profile.farming.plot_assignments.insert(
        plot.id.clone(),
        FarmingPlotAssignment {
            auto_harvest: true,
            auto_plant: true,
            ..Default::default()
        },
    );
    extra.farming_plots.insert(plot.id.clone(), plot);
    // Two different crops share the category. Banking one frees the flower.
    let mut shared = extra.clone();
    let mut other = shared.farming_recipes["MelvorBase:GrowHerb"].clone();
    other.id = "MelvorBase:GrowOther".into();
    other.product.item_id = "MelvorBase:Other".into();
    shared.items.insert(
        other.product.item_id.clone(),
        make_item("MelvorBase:Other", "Other", 1),
    );
    shared
        .artisan_recipes
        .get_mut("MelvorBase:MakeBundle")
        .unwrap()
        .ingredients
        .items
        .push(other.product.clone());
    shared.farming_recipes.insert(other.id.clone(), other);
    shared.acquisition_index = AcquisitionIndex::build(&shared);
    let both = SimRunner::new(Arc::new(shared), order.profile.clone());
    for bank in [0, 1] {
        let mut mixed = order.clone();
        mixed
            .profile
            .owned_pool
            .set_bank_quantity("MelvorBase:Other", bank);
        let result = both.run_chain_two_stage(&mixed, &token, |_| {}).unwrap();
        assert_eq!(result.displaced_farming_plots.len(), usize::from(bank == 0));
        assert_eq!(
            result.xp_by_skill["MelvorBase:Mining"],
            if bank == 0 { 20. } else { 30. }
        );
    }

    let two = SimRunner::new(Arc::new(extra), order.profile.clone());
    let check = |order: &ChainRequest, slots, xp| {
        let result = two.run_chain_two_stage(order, &token, |_| {}).unwrap();
        let herb = find_node(&result.root, "MelvorBase:FarmHerb").unwrap();
        assert_eq!(herb.passive_slots_allocated, slots);
        assert_eq!(
            result.displaced_farming_plots.len(),
            usize::from(slots == 2)
        );
        assert!(approx_eq(result.xp_by_skill["MelvorBase:Mining"], xp, 1e-6));
    };
    check(&order, 1, 30.);
    order.node_overrides.insert(
        "MelvorBase:FarmHerb".into(),
        ChainNodeOverride {
            passive_slots: Some(2),
            ..Default::default()
        },
    );
    check(&order, 2, 20.);
    order.node_overrides.clear();
    order.mode = CalcMode::TargetQuantity(2);
    check(&order, 2, 40.);
    let mut saved = order.clone();
    let ready = saved
        .profile
        .farming
        .plot_assignments
        .get_mut("MelvorBase:HerbPlot2")
        .unwrap();
    ready.recipe_id = Some("MelvorBase:GrowHerb".into());
    ready.crop = Some(mi2_data::profile::FarmingCrop::Ready {
        item_id: "MelvorBase:FarmHerb".into(),
        quantity: 2,
        regrows_remaining: 0,
    });
    check(&saved, 1, 60.);

    let mut crop = order.clone();
    crop.target = ChainTarget::Item {
        item_id: "MelvorBase:FarmHerb".into(),
    };
    for (mode, slots) in [
        (
            CalcMode::TargetXp {
                skill_id: Some("MelvorBase:Farming".into()),
                xp_gain: 1.,
            },
            1,
        ),
        (CalcMode::TargetDuration(2.), 2),
        (CalcMode::SteadyState, 2),
    ] {
        crop.mode = mode;
        crop.steady_state_hours = 24.;
        let result = two.run_chain_two_stage(&crop, &token, |_| {}).unwrap();
        assert_eq!(
            result.root.passive_slots_allocated, slots,
            "{:?}",
            crop.mode
        );
        assert_eq!(
            result.displaced_farming_plots.len(),
            slots - 1,
            "{:?}",
            crop.mode
        );
    }

    order
        .profile
        .owned_pool
        .set_bank_quantity("MelvorBase:FarmHerb", 1);
    check(&order, 1, 60.);
    order
        .profile
        .owned_pool
        .set_bank_quantity("MelvorBase:FarmHerb", 2);
    check(&order, 0, 60.);

    // Allowing supply replants must never grant permission to empty a
    // Ranching pen, and vice versa. Each remaining +50% buff adds 10 XP.
    for (farm, ranch) in [(true, false), (false, true)] {
        let mut req = req_disp.clone();
        req.profile.farming.displace_global_buffs = farm;
        req.profile.ranching.displace_global_buffs = ranch;
        let partial = runner.run_chain_two_stage(&req, &token, |_| {}).unwrap();
        assert_eq!(
            partial
                .displaced_farming_plots
                .contains("MelvorBase:HerbPlot1"),
            farm
        );
        assert_eq!(
            partial
                .displaced_ranching_lands
                .contains("MelvorBase:Land1"),
            ranch
        );
        assert!(approx_eq(
            partial.xp_by_skill["MelvorBase:Mining"],
            30.,
            1e-6
        ));
    }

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

// =========================================================================
// Wave C1 Regression Tests (C2-C7, H4, H6-H10, Shard 9 H2, Shard 7 H6, M6-M8, L4-L5)
// =========================================================================

#[test]
fn test_wave_c1_flower_excluded_zero_slot_penalized_and_no_phantom_passive() {
    let mut cat = build_supply_chain_catalog();

    // Add a BonusesWhenGrown Flower recipe referencing MelvorBase:FarmHerb with product.quantity = 0
    cat.farming_recipes.insert(
        "MelvorBase:HerbFlower".to_string(),
        FarmingRecipe {
            id: "MelvorBase:HerbFlower".to_string(),
            display_name: "Herb Flower".to_string(),
            icon: String::new(),
            category: "MelvorBase:HerbPatch".to_string(),
            base_experience: 10.0,
            base_interval: 3_600_000.0,
            product: ItemQty {
                item_id: "MelvorBase:FarmHerb".to_string(),
                quantity: 0,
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
            grown_interval: 3_600_000.0,
            bonuses_when_grown: Some(ModifierBundle::default()),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
        },
    );
    // Add a Shop source for FarmHerb (10 GP each)
    cat.shop_purchases.insert(
        "MelvorBase:BuyFarmHerb".to_string(),
        ShopPurchase {
            id: "MelvorBase:BuyFarmHerb".to_string(),
            display_name: "Buy Farm Herb".to_string(),
            icon: String::new(),
            description: None,
            subcategory: "MelvorBase:General".to_string(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:FarmHerb".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
                bonuses: None,
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![gp(10)],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let arc_cat = Arc::new(cat);
    let token = SimJobToken::new();

    // 1. With 0 unlocked plots, DagOptimizer MUST penalize the 0-slot Farming source
    //    and choose BuyFarmHerb (Shop) rather than picking a broken 0-slot passive source!
    //    AND MelvorBase:HerbFlower must NEVER be chosen or ranked as a viable production source!
    let mut prof_no_plots = default_test_profile();
    prof_no_plots.farming.unlocked_plots.clear();
    prof_no_plots.unlocked_farming_plots.clear();
    prof_no_plots.farming.plot_assignments.clear();
    let runner_no_plots = SimRunner::new(Arc::clone(&arc_cat), prof_no_plots.clone());
    let mut req_opt = ChainRequest::new(
        prof_no_plots.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:FarmHerb".to_string(),
        },
    );
    req_opt.mode = CalcMode::TargetQuantity(10);
    req_opt.stage1_trials = 4;
    req_opt.stage2_trials = 4;
    let rep_opt = runner_no_plots
        .run_chain_two_stage(&req_opt, &token, |_| {})
        .expect("0-slot passive optimization falls back cleanly to Shop");
    assert_eq!(
        rep_opt.root.source_id, "shop:MelvorBase:BuyFarmHerb",
        "C2: 0-slot passive source must be penalized so optimizer chooses viable Shop source"
    );

    // Also verify Flower is excluded even when plots ARE unlocked and GrowHerb is removed!
    let mut cat_flower_only = (*arc_cat).clone();
    cat_flower_only
        .farming_recipes
        .remove("MelvorBase:GrowHerb");
    cat_flower_only.acquisition_index = AcquisitionIndex::build(&cat_flower_only);
    let r_fl = SimRunner::new(Arc::new(cat_flower_only), default_test_profile());
    let mut req_fl = ChainRequest::new(
        default_test_profile(),
        ChainTarget::Item {
            item_id: "MelvorBase:FarmHerb".to_string(),
        },
    );
    req_fl.mode = CalcMode::TargetQuantity(10);
    req_fl.stage1_trials = 4;
    req_fl.stage2_trials = 4;
    let rep_fl = r_fl
        .run_chain_two_stage(&req_fl, &token, |_| {})
        .expect("Flower-only farming falls back to Shop");
    assert_eq!(
        rep_fl.root.source_id, "shop:MelvorBase:BuyFarmHerb",
        "C2: BonusesWhenGrown Flower (product.quantity == 0) must be excluded from production sources"
    );

    // 2. Forcing the 0-slot Farming source via node_overrides MUST produce 0.0 (NEVER fabricate phantom items!)
    let mut req_forced = ChainRequest::new(
        prof_no_plots,
        ChainTarget::Item {
            item_id: "MelvorBase:FarmHerb".to_string(),
        },
    );
    req_forced.mode = CalcMode::TargetQuantity(10);
    req_forced.stage1_trials = 4;
    req_forced.stage2_trials = 4;
    req_forced.node_overrides.insert(
        "MelvorBase:FarmHerb".to_string(),
        ChainNodeOverride {
            source_id: Some("passive:MelvorBase:Farming:MelvorBase:GrowHerb".to_string()),
            ..ChainNodeOverride::default()
        },
    );
    let rep_forced = runner_no_plots
        .run_chain_two_stage(&req_forced, &token, |_| {})
        .expect("forced 0-slot passive source completes without panic");
    assert!(
        rep_forced.output_quantity <= 1e-9,
        "C2: 0-output passive source must report 0.0 produced, NEVER fabricate phantom items (got {})",
        rep_forced.output_quantity
    );
}

#[test]
fn test_wave_c1_zero_yield_no_fabrication_gp_no_double_count_and_dead_combat_penalized() {
    use mi2_data::ItemRange;

    // --- C3a: Zero-yield Mining item MUST report 0.0 produced (never fabricated from actions_completed) ---
    let mut cat = build_supply_chain_catalog();
    cat.items.insert(
        "MelvorBase:PhantomDust".to_string(),
        make_item("MelvorBase:PhantomDust", "Phantom Dust", 100),
    );
    cat.mining_recipes.insert(
        "MelvorBase:MinePhantomDust".to_string(),
        MiningRecipe {
            id: "MelvorBase:MinePhantomDust".to_string(),
            display_name: "Zero Chance Vein".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            base_product_chance: 0.0, // 0% chance!
            product: ItemQty {
                item_id: "MelvorBase:PhantomDust".to_string(),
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

    // --- C3b: Thieving NPC granting 100 GP per action for Currency("GoldPieces") root ---
    cat.thieving_locations.insert(
        "MelvorBase:TownSquare".to_string(),
        ThievingLocation {
            id: "MelvorBase:TownSquare".to_string(),
            display_name: "Town Square".to_string(),
            icon: String::new(),
            available_distractions: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.thieving_recipes.insert(
        "MelvorBase:PickpocketMerchant".to_string(),
        ThievingRecipe {
            id: "MelvorBase:PickpocketMerchant".to_string(),
            display_name: "Merchant".to_string(),
            icon: String::new(),
            category: "MelvorBase:TownSquare".to_string(),
            recipe_type: None,
            base_experience: 15.0,
            base_interval: 3_000.0,
            stages: 1,
            damage: 0,
            perception: 1.0,
            base_currency_loot_chance: 1.0,
            currency_reward: Some(CurrencyRange {
                currency_id: "MelvorBase:GoldPieces".to_string(),
                min_quantity: 100,
                max_quantity: 100,
            }),
            base_common_loot_chance: 0.0,
            common_drop_table: Vec::new(),
            base_rare_loot_chance: 0.0,
            rare_drop_table: Vec::new(),
            completion_drop_table: Vec::new(),
            heist_bonuses: Vec::new(),
            requirements: Vec::new(),
            access_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let arc_cat = Arc::new(cat);
    let mut prof = default_test_profile();
    prof.set_skill_level("MelvorBase:Thieving", 99);
    let runner = SimRunner::new(Arc::clone(&arc_cat), prof.clone());
    let token = SimJobToken::new();

    // C3a check
    let mut req_zero = ChainRequest::new(
        prof.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:PhantomDust".to_string(),
        },
    );
    req_zero.mode = CalcMode::TargetDuration(0.05);
    req_zero.stage1_trials = 4;
    req_zero.stage2_trials = 4;
    let rep_zero = runner
        .run_chain_two_stage(&req_zero, &token, |_| {})
        .expect("zero-yield mining runs cleanly");
    assert!(
        rep_zero.output_quantity <= 1e-9,
        "C3: zero-yield real item must NOT fabricate output from actions_completed (got {})",
        rep_zero.output_quantity
    );

    // C3b check: GoldPieces root records actual GP gained (100 GP/action) and NEVER double-counts in byproduct_gp!
    let mut req_gp = ChainRequest::new(
        prof,
        ChainTarget::Currency {
            currency_id: "MelvorBase:GoldPieces".to_string(),
        },
    );
    req_gp.mode = CalcMode::TargetQuantity(500);
    req_gp.stage1_trials = 4;
    req_gp.stage2_trials = 4;
    let rep_gp = runner
        .run_chain_two_stage(&req_gp, &token, |_| {})
        .expect("GP currency chain succeeds");
    assert!(
        approx_eq(rep_gp.output_quantity, 500.0, 1e-6),
        "C3: GP currency root must record actual GP gained (500), got {}",
        rep_gp.output_quantity
    );
    assert!(
        rep_gp.byproduct_gp <= 1e-6,
        "C3: GP currency root must NOT double-count root direct_gp_gained in byproduct_gp (got {})",
        rep_gp.byproduct_gp
    );
    assert!(
        approx_eq(
            rep_gp.output_gp + rep_gp.byproduct_gp - rep_gp.direct_gp,
            500.0,
            1e-6
        ),
        "C3: GP currency net GP must equal 500 (not 1000 double-counted!), got out={} byp={}",
        rep_gp.output_gp,
        rep_gp.byproduct_gp
    );

    // --- C5: Dead combat probe (lethal boss with deaths > 0 && kills == 0) penalized vs survivable enemy ---
    let mut ccat = build_ranged_prayer_combat_catalog();
    ccat.items.insert(
        "MelvorBase:BossTrophy".to_string(),
        make_item("MelvorBase:BossTrophy", "Boss Trophy", 500),
    );
    // Give TargetDummy (survivable) a 100% BossTrophy fixed drop
    ccat.enemies
        .get_mut("MelvorBase:TargetDummy")
        .unwrap()
        .drops = DropPool {
        fixed_items: vec![ItemRange {
            item_id: "MelvorBase:BossTrophy".to_string(),
            min_quantity: 1,
            max_quantity: 1,
        }],
        item_tables: Vec::new(),
        fixed_currencies: Vec::new(),
    };
    // Add LethalBoss that one-shots the player with massive stats & 10x Trophy drop
    let mut boss = ccat.enemies["MelvorBase:TargetDummy"].clone();
    boss.id = "MelvorBase:LethalBoss".to_string();
    boss.display_name = "Lethal Boss".to_string();
    boss.levels
        .insert("MelvorBase:Hitpoints".to_string(), 9_999);
    boss.levels.insert("MelvorBase:Attack".to_string(), 999);
    boss.levels.insert("MelvorBase:Strength".to_string(), 999);
    boss.levels.insert("MelvorBase:Defence".to_string(), 999);
    boss.stats
        .stats
        .insert("MelvorBase:AttackInterval".to_string(), 1_000.0);
    boss.stats
        .stats
        .insert("MelvorBase:MeleeStrengthBonus".to_string(), 5_000.0);
    boss.stats
        .power_ratings
        .insert("MelvorBase:Normal".to_string(), 10_000.0);
    boss.stats
        .protection_ratings
        .insert("MelvorBase:Normal".to_string(), 10_000.0);
    boss.drops = DropPool {
        fixed_items: vec![ItemRange {
            item_id: "MelvorBase:BossTrophy".to_string(),
            min_quantity: 10,
            max_quantity: 10,
        }],
        item_tables: Vec::new(),
        fixed_currencies: Vec::new(),
    };
    ccat.enemies.insert(boss.id.clone(), boss);
    ccat.acquisition_index = AcquisitionIndex::build(&ccat);

    let arc_ccat = Arc::new(ccat);
    let mut cprof = default_test_profile();
    cprof.set_skill_level("MelvorBase:Hitpoints", 20);
    cprof.set_skill_level("MelvorBase:Ranged", 50);
    let mut clo = SkillLoadout::default();
    clo.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestBow".to_string(),
    );
    clo.equipment.insert(
        "MelvorBase:Ammo".to_string(),
        "MelvorBase:IronArrow".to_string(),
    );
    clo.attack_stance = Some("MelvorBase:Accurate".to_string());
    clo.ammo = Some(ConsumableSlotConfig {
        item_id: "MelvorBase:IronArrow".to_string(),
        depletion_mode: DepletionMode::Infinite,
        quantity_override: None,
        enabled: true,
    });
    cprof
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), clo);

    let crunner = SimRunner::new(arc_ccat, cprof.clone());
    let mut req_boss = ChainRequest::new(
        cprof,
        ChainTarget::Item {
            item_id: "MelvorBase:BossTrophy".to_string(),
        },
    );
    req_boss.mode = CalcMode::TargetQuantity(5);
    req_boss.stage1_trials = 4;
    req_boss.stage2_trials = 4;
    let rep_boss = crunner
        .run_chain_two_stage(&req_boss, &token, |_| {})
        .expect("combat optimization avoids lethal boss");
    assert_eq!(
        rep_boss.root.source_id, "enemy:MelvorBase:TargetDummy",
        "C5: lethal boss (deaths > 0 && kills == 0) must be penalized so optimizer chooses survivable TargetDummy"
    );
    assert!(rep_boss.output_quantity >= 5.0);
}

#[test]
fn test_wave_c1_ranching_treats_repairs_passive_self_sustain_and_deplete() {
    use mi2_data::RanchingTreat;

    let mut cat = build_supply_chain_catalog();
    for (id, name, gp_val) in [
        ("MelvorBase:Egg", "Egg", 50),
        ("MelvorBase:Grain", "Grain", 5),
        ("MelvorBase:Corn", "Corn", 10),
        ("MelvorBase:BadTreat", "Bad Treat", 100),
        ("MelvorBase:RepairLog", "Repair Log", 20),
    ] {
        cat.items
            .insert(id.to_string(), make_item(id, name, gp_val));
    }

    // Shop sources for Grain, Corn, BadTreat
    for (shop_id, item_id, price) in [
        ("MelvorBase:BuyGrain", "MelvorBase:Grain", 5),
        ("MelvorBase:BuyCorn", "MelvorBase:Corn", 10),
        ("MelvorBase:BuyBadTreat", "MelvorBase:BadTreat", 100),
    ] {
        cat.shop_purchases.insert(
            shop_id.to_string(),
            ShopPurchase {
                id: shop_id.to_string(),
                display_name: shop_id.to_string(),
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
                    currencies: vec![gp(price)],
                },
                allow_bulk_purchase: true,
                default_buy_limit: 0,
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
    }

    // Ranching Potion brewed from CopperOre, consumed on GainExperience
    let mut rpot = make_item("MelvorBase:RanchPotion", "Ranch Potion", 15);
    rpot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:RanchPotionSlot".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            component: vec![comp_mod(
                "MelvorBase:Experience",
                "PercentXPGained",
                0.25,
                Some(json!({
                    "Component": { "Entity": "MelvorBase:Ranching", "Component": "Experience" }
                })),
            )],
            ..ModifierBundle::default()
        }),
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:GainExperience".to_string(),
            data: json!({
                "Component": { "Entity": "MelvorBase:Ranching", "Component": "Skill" },
                "Chance": 1.0
            }),
        }],
    });
    cat.items.insert(rpot.id.clone(), rpot);
    cat.herblore_recipes.insert(
        "MelvorBase:BrewRanchPotion".to_string(),
        HerbloreRecipe {
            id: "MelvorBase:BrewRanchPotion".to_string(),
            display_name: "Ranch Potion".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 20.0,
            base_preparing_interval: 500.0,
            base_heating_interval: 500.0,
            base_stirring_interval: 500.0,
            base_bottling_interval: 500.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:CopperOre".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:RanchPotion".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Ranching Land + Enclosure (with RepairLog maintenance cost!) + Chicken with Corn + BadTreat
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
        "MelvorBase:Coop1".to_string(),
        RanchingEnclosure {
            id: "MelvorBase:Coop1".to_string(),
            display_name: "Coop 1".to_string(),
            icon: String::new(),
            animals: vec!["MelvorBase:Chicken".to_string()],
            animal_limit: 2,
            costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:RepairLog".to_string(),
                    quantity: 100,
                }],
                currencies: Vec::new(),
            },
            upgrades_to: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );
    cat.ranching_animal_variants.insert(
        "MelvorBase:StdHen".to_string(),
        RanchingAnimalVariant {
            id: "MelvorBase:StdHen".to_string(),
            display_name: "Std Hen".to_string(),
            icon: String::new(),
            requirements: Vec::new(),
            self_bonuses: Vec::new(),
            global_bonuses: None,
        },
    );
    cat.ranching_animals.insert(
        "MelvorBase:Chicken".to_string(),
        RanchingAnimal {
            id: "MelvorBase:Chicken".to_string(),
            display_name: "Chicken".to_string(),
            display_name_plural: Some("Chickens".to_string()),
            icon: String::new(),
            base_experience: 20.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 36_000_000.0,
            lifespan_interval: 72_000_000.0,
            product_interval: 3_600_000.0,
            base_variant: Some("MelvorBase:StdHen".to_string()),
            variants: vec![RanchingVariantRef {
                variant_id: "MelvorBase:StdHen".to_string(),
                weight: 1.0,
            }],
            products: vec![ItemQty {
                item_id: "MelvorBase:Egg".to_string(),
                quantity: 10,
            }],
            eats: vec![ItemQty {
                item_id: "MelvorBase:Grain".to_string(),
                quantity: 5,
            }],
            treats: vec![
                RanchingTreat {
                    item_id: "MelvorBase:Corn".to_string(),
                    quantity: 1,
                    satisfaction: 0.25,
                },
                RanchingTreat {
                    item_id: "MelvorBase:BadTreat".to_string(),
                    quantity: 1,
                    satisfaction: 0.25,
                },
            ],
            requires_pets: false,
            pack_satisfaction_bonuses: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let arc_cat = Arc::new(cat);
    let token = SimJobToken::new();

    let make_rprof = |pot_mode: DepletionMode, pot_bank: u64| {
        let mut p = default_test_profile();
        p.ranching
            .unlocked_lands
            .insert("MelvorBase:Land1".to_string());
        p.ranching
            .blacklisted_treats
            .insert("MelvorBase:BadTreat".to_string());
        p.ranching.enclosures.insert(
            "MelvorBase:Land1".to_string(),
            RanchingEnclosureAssignment {
                enclosure_id: "MelvorBase:Coop1".to_string(),
                active_upgrades: std::collections::BTreeSet::new(),
                animals: Vec::new(),
                auto_buy_animals: ["MelvorBase:Chicken".to_string()].into_iter().collect(),
            },
        );
        if pot_bank > 0 {
            p.owned_pool
                .bank_quantities
                .insert("MelvorBase:RanchPotion".to_string(), pot_bank);
        }
        let rlo = SkillLoadout {
            potion: Some(ConsumableSlotConfig {
                item_id: "MelvorBase:RanchPotion".to_string(),
                depletion_mode: pot_mode,
                quantity_override: None,
                enabled: true,
            }),
            ..SkillLoadout::default()
        };
        p.skill_loadouts
            .insert("MelvorBase:Ranching".to_string(), rlo);
        p
    };

    // Case A: SelfSustain RanchPotion + Corn treat child (skipping BadTreat!) + enclosure repair logs billed
    let mut p_ss = make_rprof(DepletionMode::SelfSustain, 0);
    p_ss.owned_pool.set_bank_quantity("MelvorBase:Corn", 200);
    p_ss.owned_pool
        .set_bank_quantity("MelvorBase:BadTreat", 200);
    let runner_ss = SimRunner::new(Arc::clone(&arc_cat), p_ss.clone());
    let mut req_ss = ChainRequest::new(
        p_ss,
        ChainTarget::Item {
            item_id: "MelvorBase:Egg".to_string(),
        },
    );
    req_ss.mode = CalcMode::TargetQuantity(600);
    req_ss.stage1_trials = 4;
    req_ss.stage2_trials = 4;
    let rep_ss = runner_ss
        .run_chain_two_stage(&req_ss, &token, |_| {})
        .expect("Ranching SelfSustain chain succeeds");

    assert!(
        find_node(&rep_ss.root, "MelvorBase:Corn")
            .is_some_and(|n| n.qty_from_bank > 0. && n.qty_farmed == 0.),
        "C4: enabled Ranching treat Corn must be expanded as a DAG child"
    );
    assert!(
        find_node(&rep_ss.root, "MelvorBase:BadTreat").is_none(),
        "C4: blacklisted Ranching treat BadTreat must NOT be expanded"
    );
    let pot_node = find_node(&rep_ss.root, "MelvorBase:RanchPotion")
        .expect("C4: SelfSustain Ranching potion must be expanded as a child node");
    assert!(
        pot_node.qty_produced > 0.0,
        "C4: passive SelfSustain consumable must dispatch consumed qty to child_for_consumable (got {})",
        pot_node.qty_produced
    );
    // Repair logs (unchilded ingredient) must be billed into gp_non_self_farmed_consumables!
    assert!(
        rep_ss.gp_non_self_farmed_consumables > 0.0
            && rep_ss
                .root
                .consumables
                .iter()
                .any(|c| c.item_id == "MelvorBase:RepairLog" && c.total_consumed > 0.0),
        "C4: unchilded enclosure repair logs must be billed into gp_non_self_farmed_consumables (got gp={}, cons={:?})",
        rep_ss.gp_non_self_farmed_consumables,
        rep_ss.root.consumables
    );

    // A refill can be worth buying when it saves more time than it takes
    // to acquire. Include a partly stocked case so a bank row cannot block
    // the comparison, and compare against the same order with treats off.
    let quote =
        |catalog: &Arc<GameCatalog>, corn: u64, enabled: bool, objective: ObjectiveMetric| {
            let mut profile = make_rprof(DepletionMode::Deplete, 0);
            profile
                .owned_pool
                .set_currency("MelvorBase:GoldPieces", 100_000);
            profile
                .owned_pool
                .set_bank_quantity("MelvorBase:Grain", 10_000);
            profile
                .owned_pool
                .set_bank_quantity("MelvorBase:RepairLog", 10_000);
            profile
                .owned_pool
                .set_bank_quantity("MelvorBase:Corn", corn);
            if !enabled {
                profile
                    .ranching
                    .blacklisted_treats
                    .insert("MelvorBase:Corn".into());
            }
            let runner = SimRunner::new(Arc::clone(catalog), profile.clone());
            let mut req = ChainRequest::new(
                profile,
                ChainTarget::Item {
                    item_id: "MelvorBase:Egg".into(),
                },
            );
            req.mode = CalcMode::TargetQuantity(600);
            req.objective = objective;
            req.denominator = RateDenominator::WallClockMax;
            req.fund_gp = true;
            req.stage1_trials = 16;
            req.stage2_trials = 48;
            runner.run_chain_two_stage(&req, &token, |_| {}).unwrap()
        };
    let order = |catalog: &Arc<GameCatalog>, corn: u64, enabled: bool| {
        quote(catalog, corn, enabled, ObjectiveMetric::FastestTime)
    };
    let disabled = order(&arc_cat, 0, false);
    assert!(find_node(&disabled.root, "MelvorBase:Corn").is_none());
    for amount in [0, 1] {
        let paid = order(&arc_cat, amount, true);
        let refill = find_node(&paid.root, "MelvorBase:Corn")
            .unwrap_or_else(|| panic!("expected faster funded refill: {:?}", paid.warnings));
        assert!((refill.qty_from_bank - amount as f64).abs() < 1e-9);
        assert!(refill.qty_farmed > 0., "{amount}: {:?}", paid.warnings);
        assert!(paid.wall_clock_hours < disabled.wall_clock_hours);
        assert!(
            paid.warnings
                .iter()
                .any(|s| s.contains("extra treats saved"))
        );
        assert!(find_node(&paid.root, "MelvorBase:BadTreat").is_none());
    }
    // Faster growth is insufficient for a money order if the purchase
    // destroys the profit. A time order may still choose that purchase.
    let mut costly = (*arc_cat).clone();
    costly
        .shop_purchases
        .get_mut("MelvorBase:BuyCorn")
        .unwrap()
        .costs
        .currencies = vec![gp(4_000)];
    costly.acquisition_index = AcquisitionIndex::build(&costly);
    let costly = Arc::new(costly);
    let fast = order(&costly, 0, true);
    assert!(fast.wall_clock_hours < disabled.wall_clock_hours);
    assert!(fast.true_net_gp_per_hr < disabled.true_net_gp_per_hr);
    let money = quote(&costly, 0, true, ObjectiveMetric::TrueNetGpPerHr);
    assert_eq!(money.true_net_gp_per_hr, disabled.true_net_gp_per_hr);
    assert!(find_node(&money.root, "MelvorBase:Corn").is_none());

    // A single lucky preview finishes in the first pair of hens' lifetime.
    // Later trials need replacements and a second payment. Price-only
    // orders must check that payment too, even with GP procurement off.
    let mut varied = (*arc_cat).clone();
    varied
        .ranching_animal_variants
        .get_mut("MelvorBase:StdHen")
        .unwrap()
        .self_bonuses
        .push(ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:RanchingAction".into(),
                name: "DoublingChance".into(),
            },
            value: 0.5,
            local_context: None,
            from_context: None,
            condition: None,
            scaling: None,
        });
    let mut p = make_rprof(DepletionMode::Deplete, 0);
    p.owned_pool.set_bank_quantity("MelvorBase:Grain", 10_000);
    p.owned_pool
        .set_bank_quantity("MelvorBase:RepairLog", 10_000);
    let varied_runner = SimRunner::new(Arc::new(varied), p.clone());
    let price_only = |wallet| {
        let mut req = ChainRequest::new(
            p.clone(),
            ChainTarget::Item {
                item_id: "MelvorBase:Egg".into(),
            },
        );
        req.profile
            .owned_pool
            .set_currency("MelvorBase:GoldPieces", wallet);
        req.mode = CalcMode::TargetQuantity(600);
        req.objective = ObjectiveMetric::FastestTime;
        req.denominator = RateDenominator::WallClockMax;
        req.fund_gp = false;
        req.stage1_trials = 1;
        req.stage2_trials = 48;
        let preview = AtomicBool::new(false);
        let report = varied_runner
            .run_chain_two_stage(&req, &token, |ev| {
                if let SimProgressEvent::Stage1Complete { report, .. } = ev {
                    assert_eq!(report.direct_gp, 20.);
                    preview.store(true, Ordering::Relaxed);
                }
            })
            .unwrap();
        assert!(preview.load(Ordering::Relaxed));
        report
    };
    let rejected = price_only(20);
    assert_eq!(rejected.direct_gp, 0.);
    assert!(find_node(&rejected.root, "MelvorBase:Corn").is_none());
    let accepted = price_only(40);
    assert!(accepted.direct_gp > 20.);
    assert!(accepted.wall_clock_hours < rejected.wall_clock_hours);
    // The exact same bonus is too expensive when the only source takes
    // longer than the entire untreated order. Keep any free first dose.
    let mut slow = (*arc_cat).clone();
    slow.shop_purchases.remove("MelvorBase:BuyCorn");
    let mut harvest = slow.mining_recipes["MelvorBase:MineCopper"].clone();
    harvest.id = "MelvorBase:SlowCorn".into();
    harvest.product.item_id = "MelvorBase:Corn".into();
    harvest.base_interval = 48. * 3_600_000.;
    slow.mining_recipes.insert(harvest.id.clone(), harvest);
    slow.acquisition_index = AcquisitionIndex::build(&slow);
    let slow = Arc::new(slow);
    let no_refill = order(&slow, 0, true);
    assert_eq!(no_refill.wall_clock_hours, disabled.wall_clock_hours);
    assert!(find_node(&no_refill.root, "MelvorBase:Corn").is_none());
    let partial = order(&slow, 1, true);
    let corn = find_node(&partial.root, "MelvorBase:Corn").unwrap();
    assert!((corn.qty_from_bank - 1.).abs() < 1e-9);
    assert_eq!(corn.qty_farmed, 0.);
    assert!(
        partial
            .warnings
            .iter()
            .any(|w| w.contains("available treats only"))
    );

    // Case B: Deplete RanchPotion with finite bank stock = 2 -> draws from ledger & marks depleted_mid_run!
    let p_dep = make_rprof(DepletionMode::Deplete, 2);
    let runner_dep = SimRunner::new(arc_cat, p_dep.clone());
    let mut req_dep = ChainRequest::new(
        p_dep,
        ChainTarget::Item {
            item_id: "MelvorBase:Egg".to_string(),
        },
    );
    req_dep.mode = CalcMode::TargetQuantity(100);
    req_dep.stage1_trials = 4;
    req_dep.stage2_trials = 4;
    let rep_dep = runner_dep
        .run_chain_two_stage(&req_dep, &token, |_| {})
        .expect("Ranching Deplete chain succeeds");
    let dep_cons = rep_dep
        .root
        .consumables
        .iter()
        .find(|c| c.item_id == "MelvorBase:RanchPotion")
        .expect("RanchPotion summary in root consumables");
    assert!(
        dep_cons.total_consumed <= 2.0 + 1e-6 && dep_cons.total_consumed >= 1.5,
        "C4: Deplete passive potion must draw at most starting stock 2 (got {})",
        dep_cons.total_consumed
    );
    assert!(
        dep_cons.depleted_mid_run,
        "C4: Deplete passive potion exhausting 2 stock across 100 Eggs must mark depleted_mid_run = true"
    );
}

#[test]
fn test_wave_c1_max_from_stock_sources_and_banked_intermediate_gp_cost() {
    use mi2_data::{BuryCapability, ItemUpgrade, OpenableCapability};

    let mut cat = build_supply_chain_catalog();

    // 1. Openable: TestChest -> always drops 2 CopperOre
    let mut chest = make_item("MelvorBase:TestChest", "Test Chest", 15);
    chest.capabilities.openable = Some(OpenableCapability {
        always_drops: vec![ItemQty {
            item_id: "MelvorBase:CopperOre".to_string(),
            quantity: 2,
        }],
        drop_table: Vec::new(),
        requirements: Vec::new(),
    });
    cat.items.insert(chest.id.clone(), chest);

    // 2. ItemUpgrade: 2 CopperSword -> 1 GoldSword
    cat.items.insert(
        "MelvorBase:GoldSword".to_string(),
        make_item("MelvorBase:GoldSword", "Gold Sword", 400),
    );
    cat.item_upgrades.insert(
        "MelvorBase:UpgradeGoldSword".to_string(),
        ItemUpgrade {
            id: "MelvorBase:UpgradeGoldSword".to_string(),
            upgraded_item: "MelvorBase:GoldSword".to_string(),
            costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:CopperSword".to_string(),
                    quantity: 2,
                }],
                currencies: Vec::new(),
            },
            quantity_per_upgrade: 1,
            root_items: vec!["MelvorBase:CopperSword".to_string()],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // 3. BuryItem: TestBone -> 4 PrayerPoints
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
    let mut bone = make_item("MelvorBase:TestBone", "Test Bone", 5);
    bone.capabilities.bury = Some(BuryCapability {
        currency_gain: CurrencyQty {
            currency_id: "MelvorBase:PrayerPoints".to_string(),
            quantity: 4,
        },
    });
    cat.items.insert(bone.id.clone(), bone);
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let arc_cat = Arc::new(cat);
    let token = SimJobToken::new();

    // C6a-1: Openable MaxFromStock (10 chests -> 20 CopperOre)
    let mut p_open = default_test_profile();
    p_open
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:TestChest".to_string(), 10);
    let r_open = SimRunner::new(Arc::clone(&arc_cat), p_open.clone());
    let mut req_open = ChainRequest::new(
        p_open,
        ChainTarget::Item {
            item_id: "MelvorBase:CopperOre".to_string(),
        },
    );
    req_open.mode = CalcMode::MaxFromStock;
    req_open.stage1_trials = 4;
    req_open.stage2_trials = 4;
    req_open.node_overrides.insert(
        "MelvorBase:CopperOre".to_string(),
        ChainNodeOverride {
            source_id: Some("openable:MelvorBase:TestChest".to_string()),
            ..ChainNodeOverride::default()
        },
    );
    let rep_open = r_open
        .run_chain_two_stage(&req_open, &token, |_| {})
        .expect("MaxFromStock Openable succeeds");
    assert!(
        approx_eq(rep_open.output_quantity, 20.0, 1e-6),
        "C6: MaxFromStock Openable (10 chests * 2) must yield 20.0, got {}",
        rep_open.output_quantity
    );

    // C6a-2: ItemUpgrade MaxFromStock (6 CopperSwords -> 3 GoldSwords)
    let mut p_upg = default_test_profile();
    p_upg
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:CopperSword".to_string(), 6);
    let r_upg = SimRunner::new(Arc::clone(&arc_cat), p_upg.clone());
    let mut req_upg = ChainRequest::new(
        p_upg,
        ChainTarget::Item {
            item_id: "MelvorBase:GoldSword".to_string(),
        },
    );
    req_upg.mode = CalcMode::MaxFromStock;
    req_upg.stage1_trials = 4;
    req_upg.stage2_trials = 4;
    let rep_upg = r_upg
        .run_chain_two_stage(&req_upg, &token, |_| {})
        .expect("MaxFromStock ItemUpgrade succeeds");
    assert!(
        approx_eq(rep_upg.output_quantity, 3.0, 1e-6),
        "C6: MaxFromStock ItemUpgrade (6 swords / 2) must yield 3.0, got {}",
        rep_upg.output_quantity
    );

    // C6a-3: BuryItem MaxFromStock (5 TestBones -> 20 PrayerPoints)
    let mut p_bury = default_test_profile();
    p_bury
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:TestBone".to_string(), 5);
    let r_bury = SimRunner::new(Arc::clone(&arc_cat), p_bury.clone());
    let mut req_bury = ChainRequest::new(
        p_bury,
        ChainTarget::Currency {
            currency_id: "MelvorBase:PrayerPoints".to_string(),
        },
    );
    req_bury.mode = CalcMode::MaxFromStock;
    req_bury.stage1_trials = 4;
    req_bury.stage2_trials = 4;
    let rep_bury = r_bury
        .run_chain_two_stage(&req_bury, &token, |_| {})
        .expect("MaxFromStock BuryItem succeeds");
    assert!(
        approx_eq(rep_bury.output_quantity, 20.0, 1e-6),
        "C6: MaxFromStock BuryItem (5 bones * 4) must yield 20.0 PrayerPoints, got {}",
        rep_bury.output_quantity
    );

    // C6a-4: PassiveTarget MaxFromStock (3 HerbSeeds -> 30 FarmHerb via GrowHerb)
    let mut p_farm = default_test_profile();
    p_farm
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:HerbSeed".to_string(), 3);
    let r_farm = SimRunner::new(Arc::clone(&arc_cat), p_farm.clone());
    let mut req_farm = ChainRequest::new(
        p_farm,
        ChainTarget::Item {
            item_id: "MelvorBase:FarmHerb".to_string(),
        },
    );
    req_farm.mode = CalcMode::MaxFromStock;
    req_farm.stage1_trials = 4;
    req_farm.stage2_trials = 4;
    let rep_farm = r_farm
        .run_chain_two_stage(&req_farm, &token, |_| {})
        .expect("MaxFromStock PassiveTarget succeeds");
    assert!(
        approx_eq(rep_farm.output_quantity, 30.0, 1e-6),
        "C6: MaxFromStock PassiveTarget (3 seeds * 10 FarmHerb) must yield 30.0, got {}",
        rep_farm.output_quantity
    );

    // C6b: Banked intermediate CopperBar GP cost!
    // Bank: 10 CopperOre (sell 10 GP -> smelts 5 CopperBar) + 5 pre-banked CopperBar (sell 35 GP) + 100 ShopFlux (sell 1 GP).
    // CopperSwordDry requires 2 CopperBar -> 5 swords total (using 5 crafted bars + 5 pre-banked bars).
    // Expected banked_gp = 10*10 (ore) + 5*1 (flux) + 5*35 (pre-banked CopperBar) = 280 GP!
    let mut p_mix = default_test_profile();
    p_mix
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:CopperOre".to_string(), 10);
    p_mix
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:ShopFlux".to_string(), 100);
    p_mix
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:CopperBar".to_string(), 5);
    let r_mix = SimRunner::new(arc_cat, p_mix.clone());
    let mut req_mix = ChainRequest::new(
        p_mix,
        ChainTarget::Item {
            item_id: "MelvorBase:CopperSwordDry".to_string(),
        },
    );
    req_mix.mode = CalcMode::MaxFromStock;
    req_mix.stage1_trials = 4;
    req_mix.stage2_trials = 4;
    let rep_mix = r_mix
        .run_chain_two_stage(&req_mix, &token, |_| {})
        .expect("MaxFromStock mixed banked intermediate succeeds");
    assert!(
        approx_eq(rep_mix.output_quantity, 5.0, 1e-6),
        "C6b: 5 crafted + 5 banked bars must craft 5 swords, got {}",
        rep_mix.output_quantity
    );
    assert!(
        approx_eq(rep_mix.banked_gp, 280.0, 1e-6),
        "C6b: banked_gp must charge 5 pre-banked CopperBars (175 GP) + 10 Ore (100 GP) + 5 Flux (5 GP) = 280 GP, got {}",
        rep_mix.banked_gp
    );
}

#[test]
fn test_wave_c1_gp_leaf_roots_passive_leaf_sequential_makespan_and_lifecycle_amortization() {
    let mut cat = build_supply_chain_catalog();

    // Add CropB on the SAME HerbPatch category (only 1 HerbPlot1 unlocked!) + an Artisan root requiring both FarmHerb + CropB
    cat.items.insert(
        "MelvorBase:CropB".to_string(),
        make_item("MelvorBase:CropB", "Crop B", 5),
    );
    cat.items.insert(
        "MelvorBase:HerbMix".to_string(),
        make_item("MelvorBase:HerbMix", "Herb Mix", 200),
    );
    cat.farming_recipes.insert(
        "MelvorBase:GrowCropB".to_string(),
        FarmingRecipe {
            id: "MelvorBase:GrowCropB".to_string(),
            display_name: "Grow Crop B".to_string(),
            icon: String::new(),
            category: "MelvorBase:HerbPatch".to_string(),
            base_experience: 40.0,
            base_interval: 3.0 * 3_600_000.0, // 3h
            product: ItemQty {
                item_id: "MelvorBase:CropB".to_string(),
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
    cat.artisan_recipes.insert(
        "MelvorBase:CraftHerbMix".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:CraftHerbMix".to_string(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: "Herb Mix".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "MelvorBase:FarmHerb".to_string(),
                        quantity: 10,
                    },
                    ItemQty {
                        item_id: "MelvorBase:CropB".to_string(),
                        quantity: 10,
                    },
                ],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:HerbMix".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            goal_categories: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Add a Regrowing Farming Tree (10h initial + 2 * 2h regrows = 14h lifecycle) for H6!
    cat.items.insert(
        "MelvorBase:RegrowFruit".to_string(),
        make_item("MelvorBase:RegrowFruit", "Regrow Fruit", 10),
    );
    cat.farming_recipes.insert(
        "MelvorBase:GrowRegrowTree".to_string(),
        FarmingRecipe {
            id: "MelvorBase:GrowRegrowTree".to_string(),
            display_name: "Regrow Tree".to_string(),
            icon: String::new(),
            category: "MelvorBase:HerbPatch".to_string(),
            base_experience: 100.0,
            base_interval: 10.0 * 3_600_000.0, // 10h
            product: ItemQty {
                item_id: "MelvorBase:RegrowFruit".to_string(),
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
            regrows: 2,
            regrow_interval: 2.0 * 3_600_000.0, // 2h each -> 14h full lifecycle!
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

    // Add a Farming potion for C7 passive leaf consumable check
    let mut fpot = make_item("MelvorBase:FarmLeafPotion", "Farm Leaf Potion", 10);
    fpot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:FarmPotSlot".to_string(),
        requirements: Vec::new(),
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:FarmingRecipeHarvested".to_string(),
            data: json!({
                "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" },
                "Chance": 1.0
            }),
        }],
    });
    cat.items.insert(fpot.id.clone(), fpot);
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let arc_cat = Arc::new(cat);
    let token = SimJobToken::new();

    // --- C7a: GP-only ShopPurchase & UseBankStock roots in SteadyState & TargetDuration ---
    let mut prof = default_test_profile();
    prof.owned_pool
        .bank_quantities
        .insert("MelvorBase:CopperOre".to_string(), 50);
    let runner = SimRunner::new(Arc::clone(&arc_cat), prof.clone());

    let mut req_shop = ChainRequest::new(
        prof.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:ShopFlux".to_string(),
        },
    );
    req_shop.mode = CalcMode::SteadyState;
    req_shop.stage1_trials = 4;
    req_shop.stage2_trials = 4;
    let rep_shop = runner
        .run_chain_two_stage(&req_shop, &token, |_| {})
        .expect("ShopPurchase root SteadyState succeeds");
    assert!(
        rep_shop.output_quantity > 0.0 && rep_shop.direct_gp > 0.0,
        "C7: GP-only ShopPurchase root in SteadyState must produce > 0 with GP cost (qty={}, gp_cost={})",
        rep_shop.output_quantity,
        rep_shop.direct_gp
    );

    let mut req_bank = ChainRequest::new(
        prof.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:CopperOre".to_string(),
        },
    );
    req_bank.mode = CalcMode::TargetDuration(1.0);
    req_bank.stage1_trials = 4;
    req_bank.stage2_trials = 4;
    req_bank.node_overrides.insert(
        "MelvorBase:CopperOre".to_string(),
        ChainNodeOverride {
            source_id: Some("bank_stock".to_string()),
            ..ChainNodeOverride::default()
        },
    );
    let rep_bank = runner
        .run_chain_two_stage(&req_bank, &token, |_| {})
        .expect("UseBankStock root TargetDuration succeeds");
    assert!(
        rep_bank.output_quantity > 0.0,
        "C7: UseBankStock root in TargetDuration must not zero out via unhandled leaf shortcut (got {})",
        rep_bank.output_quantity
    );

    // --- C7b: Passive leaf TargetDuration accounts for consumables ---
    let mut p_pleaf = default_test_profile();
    p_pleaf
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:FarmLeafPotion".to_string(), 1);
    let flo = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:FarmLeafPotion".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: None,
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    p_pleaf
        .skill_loadouts
        .insert("MelvorBase:Farming".to_string(), flo);
    let r_pleaf = SimRunner::new(Arc::clone(&arc_cat), p_pleaf.clone());
    let mut req_pleaf = ChainRequest::new(
        p_pleaf,
        ChainTarget::Item {
            item_id: "MelvorBase:FarmHerb".to_string(),
        },
    );
    req_pleaf.mode = CalcMode::TargetDuration(9.0);
    req_pleaf.stage1_trials = 4;
    req_pleaf.stage2_trials = 4;
    let rep_pleaf = r_pleaf
        .run_chain_two_stage(&req_pleaf, &token, |_| {})
        .expect("Passive leaf TargetDuration succeeds");
    let fpot_summary = rep_pleaf
        .root
        .consumables
        .iter()
        .find(|c| c.item_id == "MelvorBase:FarmLeafPotion")
        .expect("C7: Passive leaf TargetDuration must record Farming potion usage");
    assert!(
        fpot_summary.total_consumed >= 1.0 - 1e-6 && fpot_summary.depleted_mid_run,
        "C7: Passive leaf must record consumable consumption and depletion (got {:?})",
        fpot_summary
    );

    // --- H4: Sequential passive waves sum makespan (4h FarmHerb + 3h CropB on 1 plot = 7h, NOT max(4,3)=4h!) ---
    let mut req_seq = ChainRequest::new(
        default_test_profile(),
        ChainTarget::Item {
            item_id: "MelvorBase:HerbMix".to_string(),
        },
    );
    req_seq.mode = CalcMode::TargetQuantity(1);
    req_seq.stage1_trials = 4;
    req_seq.stage2_trials = 4;
    let rep_seq = runner
        .run_chain_two_stage(&req_seq, &token, |_| {})
        .expect("Sequential passive waves chain succeeds");
    assert!(
        rep_seq.passive_wall_hours >= 7.0 - 0.05,
        "H4: 4h FarmHerb + 3h CropB sharing 1 plot must sum makespan to >= 7.0h (got {})",
        rep_seq.passive_wall_hours
    );

    // --- H6: Regrowing Farming lifecycle amortization in SteadyState (>= 14h lifecycle!) ---
    let mut req_h6 = ChainRequest::new(
        default_test_profile(),
        ChainTarget::Item {
            item_id: "MelvorBase:RegrowFruit".to_string(),
        },
    );
    req_h6.mode = CalcMode::SteadyState;
    req_h6.stage1_trials = 4;
    req_h6.stage2_trials = 4;
    let rep_h6 = runner
        .run_chain_two_stage(&req_h6, &token, |_| {})
        .expect("Regrowing tree SteadyState succeeds");
    assert!(
        rep_h6.passive_wall_hours >= 14.0 - 0.05,
        "H6: SteadyState for regrowing Farming (10h + 2*2h = 14h) must cover at least one full lifecycle (got {}h)",
        rep_h6.passive_wall_hours
    );
    assert!(
        rep_h6.output_quantity >= 30.0 - 1e-6,
        "H6: Full lifecycle must yield all 3 harvests (30 RegrowFruit, got {})",
        rep_h6.output_quantity
    );
}

#[test]
fn test_wave_c1_step_gp_target_xp_overrides_qty_override_runes_serde_bundles_and_display() {
    let mut cat = build_supply_chain_catalog();

    // Add Shop source for CopperOre (100 GP each) so we can force it via H10 node_overrides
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
                currencies: vec![gp(100)],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // M7/M8: Shop bundle buying 10 PrimaryBundle + 5 BonusShard for 50 GP!
    cat.items.insert(
        "MelvorBase:PrimaryBundle".to_string(),
        make_item("MelvorBase:PrimaryBundle", "Primary Bundle", 20),
    );
    cat.items.insert(
        "MelvorBase:BonusShard".to_string(),
        make_item("MelvorBase:BonusShard", "Bonus Shard", 30),
    );
    cat.shop_purchases.insert(
        "MelvorBase:BuyBundlePack".to_string(),
        ShopPurchase {
            id: "MelvorBase:BuyBundlePack".to_string(),
            display_name: "Bundle Pack".to_string(),
            icon: String::new(),
            description: None,
            subcategory: "MelvorBase:General".to_string(),
            provides: ShopProvides {
                items: vec![
                    ItemQty {
                        item_id: "MelvorBase:PrimaryBundle".to_string(),
                        quantity: 10,
                    },
                    ItemQty {
                        item_id: "MelvorBase:BonusShard".to_string(),
                        quantity: 5,
                    },
                ],
                currencies: Vec::new(),
                bonuses: None,
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![gp(50)],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // H7: Thieving NPC dropping BOTH 100 GP direct + 1 CopperOre (sell 10 GP) per 3s action!
    cat.thieving_locations.insert(
        "MelvorBase:Market".to_string(),
        ThievingLocation {
            id: "MelvorBase:Market".to_string(),
            display_name: "Market".to_string(),
            icon: String::new(),
            available_distractions: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.thieving_recipes.insert(
        "MelvorBase:PickpocketRichMiner".to_string(),
        ThievingRecipe {
            id: "MelvorBase:PickpocketRichMiner".to_string(),
            display_name: "Rich Miner".to_string(),
            icon: String::new(),
            category: "MelvorBase:Market".to_string(),
            recipe_type: None,
            base_experience: 10.0,
            base_interval: 3_000.0,
            stages: 1,
            damage: 0,
            perception: 1.0,
            base_currency_loot_chance: 1.0,
            currency_reward: Some(CurrencyRange {
                currency_id: "MelvorBase:GoldPieces".to_string(),
                min_quantity: 100,
                max_quantity: 100,
            }),
            base_common_loot_chance: 0.0,
            common_drop_table: Vec::new(),
            base_rare_loot_chance: 0.0,
            rare_drop_table: Vec::new(),
            completion_drop_table: vec![WeightedItemDrop {
                item_id: "MelvorBase:CopperOre".to_string(),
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

    let arc_cat = Arc::new(cat);
    let token = SimJobToken::new();

    // --- Shard 7 H6: ChainNodeOverride.compost_override double_option serde ---
    let ov_omitted: ChainNodeOverride = serde_json::from_value(json!({})).unwrap();
    assert_eq!(ov_omitted.compost_override, None);
    let ov_null: ChainNodeOverride =
        serde_json::from_value(json!({ "compost_override": null })).unwrap();
    assert_eq!(ov_null.compost_override, Some(None));
    let ov_some: ChainNodeOverride =
        serde_json::from_value(json!({ "compost_override": "MelvorBase:Compost" })).unwrap();
    assert_eq!(
        ov_some.compost_override,
        Some(Some("MelvorBase:Compost".to_string()))
    );

    // --- H7a: step_only_gp_per_hr includes root direct_gp_gained ---
    let mut p_thief = default_test_profile();
    p_thief.set_skill_level("MelvorBase:Thieving", 99);
    let r_thief = SimRunner::new(Arc::clone(&arc_cat), p_thief.clone());
    let mut req_h7a = ChainRequest::new(
        p_thief,
        ChainTarget::Item {
            item_id: "MelvorBase:CopperOre".to_string(),
        },
    );
    req_h7a.mode = CalcMode::TargetQuantity(10);
    req_h7a.stage1_trials = 4;
    req_h7a.stage2_trials = 4;
    req_h7a.node_overrides.insert(
        "MelvorBase:CopperOre".to_string(),
        ChainNodeOverride {
            source_id: Some(
                "gather:MelvorBase:Thieving:MelvorBase:PickpocketRichMiner".to_string(),
            ),
            ..ChainNodeOverride::default()
        },
    );
    let rep_h7a = r_thief
        .run_chain_two_stage(&req_h7a, &token, |_| {})
        .expect("Thieving direct GP step_only_gp_per_hr succeeds");
    // 10 actions * 3s = 30s = 1/120 hr -> output (10*10=100 GP) + direct_gp (10*100=1000 GP) = 1100 GP / (1/120 hr) = 132,000 GP/hr!
    assert!(
        rep_h7a.step_only_gp_per_hr > 100_000.0,
        "H7: step_only_gp_per_hr must include root direct_gp_gained (expected ~132k, got {})",
        rep_h7a.step_only_gp_per_hr
    );

    // --- H7b: step_only_gp_per_hr deducts root SelfSustain consumable opportunity value ---
    let mut p_no_pot = default_test_profile();
    p_no_pot.skill_loadouts.clear();
    let r_np = SimRunner::new(Arc::clone(&arc_cat), p_no_pot.clone());
    let mut req_np = ChainRequest::new(
        p_no_pot,
        ChainTarget::Item {
            item_id: "MelvorBase:CopperSwordDry".to_string(),
        },
    );
    req_np.mode = CalcMode::TargetQuantity(10);
    req_np.stage1_trials = 4;
    req_np.stage2_trials = 4;
    let rep_np = r_np.run_chain_two_stage(&req_np, &token, |_| {}).unwrap();

    let mut p_ss_pot = default_test_profile();
    let slo = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:SmithingPotion".to_string(),
            depletion_mode: DepletionMode::SelfSustain,
            quantity_override: None,
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    p_ss_pot
        .skill_loadouts
        .insert("MelvorBase:Smithing".to_string(), slo);
    let r_sp = SimRunner::new(Arc::clone(&arc_cat), p_ss_pot.clone());
    let mut req_sp = ChainRequest::new(
        p_ss_pot,
        ChainTarget::Item {
            item_id: "MelvorBase:CopperSwordDry".to_string(),
        },
    );
    req_sp.mode = CalcMode::TargetQuantity(10);
    req_sp.stage1_trials = 4;
    req_sp.stage2_trials = 4;
    let rep_sp = r_sp.run_chain_two_stage(&req_sp, &token, |_| {}).unwrap();
    assert!(
        rep_sp.step_only_gp_per_hr < rep_np.step_only_gp_per_hr - 1.0,
        "H7: root SelfSustain consumable (SmithingPotion, 12 GP each) must be deducted from step_only_gp_per_hr (with_pot={}, without={})",
        rep_sp.step_only_gp_per_hr,
        rep_np.step_only_gp_per_hr
    );

    // --- H8: TargetXp doubles probe past 50 banked CopperBars AND reports explicit skill_id ---
    let mut p_bank50 = default_test_profile();
    p_bank50
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:CopperBar".to_string(), 50);
    let r_b50 = SimRunner::new(Arc::clone(&arc_cat), p_bank50.clone());
    let mut req_h8 = ChainRequest::new(
        p_bank50,
        ChainTarget::Item {
            item_id: "MelvorBase:CopperSwordDry".to_string(),
        },
    );
    req_h8.mode = CalcMode::TargetXp {
        skill_id: Some("MelvorBase:Mining".to_string()),
        xp_gain: 200.0,
    };
    req_h8.node_overrides.insert(
        "MelvorBase:CopperOre".to_string(),
        ChainNodeOverride {
            source_id: Some("gather:MelvorBase:Mining:MelvorBase:MineCopper".to_string()),
            ..ChainNodeOverride::default()
        },
    );
    req_h8.stage1_trials = 4;
    req_h8.stage2_trials = 4;
    let rep_h8 = r_b50
        .run_chain_two_stage(&req_h8, &token, |_| {})
        .expect("H8 TargetXp past 50 banked swords succeeds");
    let mining_xp = rep_h8
        .xp_by_skill
        .get("MelvorBase:Mining")
        .copied()
        .unwrap_or(0.0);
    assert!(
        mining_xp >= 199.0,
        "H8: TargetXp must double probe past 50 banked items and reach >= 200 Mining XP (got {})",
        mining_xp
    );
    assert_eq!(
        rep_h8.target_skill_id.as_deref(),
        Some("MelvorBase:Mining"),
        "H8: report target_skill_id must reflect req.mode's explicit skill_id"
    );
    assert!(
        rep_h8.effective_target_xp_per_hr > 0.0,
        "H8: effective_target_xp_per_hr must be positive for explicit target skill"
    );

    // --- H10a: DagOptimizer respects req.node_overrides (forcing BuyCopperOre instead of MineCopper) ---
    let p_ov = default_test_profile();
    let r_ov = SimRunner::new(Arc::clone(&arc_cat), p_ov.clone());
    let mut req_h10a = ChainRequest::new(
        p_ov,
        ChainTarget::Item {
            item_id: "MelvorBase:CopperBar".to_string(),
        },
    );
    req_h10a.mode = CalcMode::TargetQuantity(5);
    req_h10a.stage1_trials = 4;
    req_h10a.stage2_trials = 4;
    req_h10a.node_overrides.insert(
        "MelvorBase:CopperOre".to_string(),
        ChainNodeOverride {
            source_id: Some("shop:MelvorBase:BuyCopperOre".to_string()),
            ..ChainNodeOverride::default()
        },
    );
    let rep_h10a = r_ov
        .run_chain_two_stage(&req_h10a, &token, |_| {})
        .expect("H10a node_overrides succeeds");
    let ore_node = find_node(&rep_h10a.root, "MelvorBase:CopperOre").unwrap();
    assert_eq!(
        ore_node.source_id, "shop:MelvorBase:BuyCopperOre",
        "H10: DagOptimizer must respect req.node_overrides source_id"
    );

    // --- H10b: prepare_sim_loadout honors explicit quantity_override: Some(500) even with 0 bank stock ---
    let mut p_qo = default_test_profile();
    p_qo.owned_pool.bank_quantities.clear();
    p_qo.owned_pool.consumable_quantities.clear();
    let qo_lo = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:SmithingPotion".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(500),
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    p_qo.skill_loadouts
        .insert("MelvorBase:Smithing".to_string(), qo_lo);
    let r_qo = SimRunner::new(Arc::clone(&arc_cat), p_qo.clone());
    let mut req_qo = ChainRequest::new(
        p_qo,
        ChainTarget::Item {
            item_id: "MelvorBase:CopperBar".to_string(),
        },
    );
    req_qo.mode = CalcMode::TargetQuantity(10);
    req_qo.stage1_trials = 4;
    req_qo.stage2_trials = 4;
    let rep_qo = r_qo
        .run_chain_two_stage(&req_qo, &token, |_| {})
        .expect("H10b explicit quantity_override succeeds");
    let pot_sum = rep_qo
        .root
        .consumables
        .iter()
        .find(|c| c.item_id == "MelvorBase:SmithingPotion")
        .expect("SmithingPotion summary present");
    assert_eq!(
        pot_sum.starting_stock, 500,
        "H10: explicit quantity_override: Some(500) must NOT be crushed to 0 when bank stock is 0"
    );
    assert!(
        pot_sum.total_consumed >= 9.5 && !pot_sum.depleted_mid_run,
        "H10: explicit quantity_override: Some(500) must actually consume potions across 10 crafts without depleting (got {:?})",
        pot_sum
    );

    // --- M7 & M8: ShopPurchase bundle surplus/secondary items + ChainNodeOverride.keep_byproduct ---
    let r_bun = SimRunner::new(Arc::clone(&arc_cat), default_test_profile());
    let mut req_sell = ChainRequest::new(
        default_test_profile(),
        ChainTarget::Item {
            item_id: "MelvorBase:PrimaryBundle".to_string(),
        },
    );
    req_sell.mode = CalcMode::TargetQuantity(3); // Buys 1 pack -> 10 PrimaryBundle (in output_gp=200) + 5 BonusShard (5*30=150 GP byproduct!)
    req_sell.stage1_trials = 4;
    req_sell.stage2_trials = 4;
    req_sell.node_overrides.insert(
        "MelvorBase:PrimaryBundle".to_string(),
        ChainNodeOverride {
            keep_byproduct: Some(false),
            ..ChainNodeOverride::default()
        },
    );
    let rep_sell = r_bun
        .run_chain_two_stage(&req_sell, &token, |_| {})
        .expect("M7/M8 bundle sell succeeds");
    assert!(
        approx_eq(rep_sell.output_quantity, 10.0, 1e-6),
        "M7: ShopPurchase bundle root produces full 10 PrimaryBundle (got {})",
        rep_sell.output_quantity
    );
    assert!(
        approx_eq(rep_sell.byproduct_gp, 150.0, 1e-6),
        "M7/M8: ShopPurchase bundle secondary items (5*30) must credit 150 GP byproducts when keep_byproduct=false (got {})",
        rep_sell.byproduct_gp
    );

    let mut req_keep = req_sell.clone();
    req_keep
        .node_overrides
        .get_mut("MelvorBase:PrimaryBundle")
        .unwrap()
        .keep_byproduct = Some(true);
    let rep_keep = r_bun
        .run_chain_two_stage(&req_keep, &token, |_| {})
        .expect("M8 keep_byproduct=true succeeds");
    assert!(
        rep_keep.byproduct_gp <= 1e-6,
        "M8: keep_byproduct: Some(true) must suppress byproduct liquidation to 0.0 GP (got {})",
        rep_keep.byproduct_gp
    );

    // --- Shard 9 H2 (Magic Rune consumable_modes override) & L5 (Currency ConsumableUsageSummary.display_name) ---
    let mut ccat = build_ranged_prayer_combat_catalog();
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
        make_item("MelvorBase:AirRune", "Air Rune", 2),
    );
    let mut staff = make_item("MelvorBase:TestStaff", "Test Staff", 100);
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
        "MelvorBase:WindStrike".to_string(),
        MagicSpell {
            id: "MelvorBase:WindStrike".to_string(),
            display_name: "Wind Strike".to_string(),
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
    ccat.acquisition_index = AcquisitionIndex::build(&ccat);
    let arc_ccat = Arc::new(ccat);
    let mut p_magic = default_test_profile();
    p_magic.set_skill_level("MelvorBase:Hitpoints", 50);
    p_magic.set_skill_level("MelvorBase:Magic", 50);
    p_magic.set_skill_level("MelvorBase:Prayer", 50);
    p_magic
        .owned_pool
        .currencies
        .insert("MelvorBase:PrayerPoints".to_string(), 5_000);
    // 0 Air Runes in bank + profile rune_depletion_mode = Deplete!
    let mut mlo = SkillLoadout::default();
    mlo.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestStaff".to_string(),
    );
    mlo.attack_stance = Some("MelvorBase:Offensive".to_string());
    mlo.magic_spell = Some("MelvorBase:WindStrike".to_string());
    mlo.rune_depletion_mode = DepletionMode::Deplete;
    mlo.prayers.insert(
        "MelvorBase:CombatPrayer".to_string(),
        "MelvorBase:SharpEye".to_string(),
    );
    mlo.prayer_depletion_mode = DepletionMode::Deplete;
    p_magic
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), mlo);

    let r_magic = SimRunner::new(arc_ccat, p_magic.clone());
    let mut req_magic = ChainRequest::new(
        p_magic,
        ChainTarget::Combat(CombatTarget::Enemy("MelvorBase:TargetDummy".to_string())),
    );
    req_magic.mode = CalcMode::TargetQuantity(5);
    req_magic.stage1_trials = 4;
    req_magic.stage2_trials = 4;
    // Shard 9 H2: Override AirRune mode to Infinite via node_overrides.consumable_modes!
    let mut ov_magic = ChainNodeOverride::default();
    ov_magic
        .consumable_modes
        .insert("MelvorBase:AirRune".to_string(), DepletionMode::Infinite);
    req_magic
        .node_overrides
        .insert("MelvorBase:TargetDummy".to_string(), ov_magic);

    let rep_magic = r_magic
        .run_chain_two_stage(&req_magic, &token, |_| {})
        .expect("Shard 9 H2 & L5 combat magic/prayer chain succeeds");
    // Shard 9 H2: AirRune mode must be Infinite (not Deplete!)
    let rune_sum = rep_magic
        .root
        .consumables
        .iter()
        .find(|c| c.item_id == "MelvorBase:AirRune")
        .expect("AirRune summary present");
    assert_eq!(
        rune_sum.depletion_mode,
        DepletionMode::Infinite,
        "Shard 9 H2: consumable_modes override on AirRune must switch rune_depletion_mode to Infinite"
    );
    // L5: PrayerPoints summary must use currency display_name "Prayer Points" (not raw ID!)
    let pp_sum = rep_magic
        .root
        .consumables
        .iter()
        .find(|c| c.item_id == "MelvorBase:PrayerPoints")
        .expect("PrayerPoints consumable summary present");
    assert_eq!(
        pp_sum.display_name, "Prayer Points",
        "L5: ConsumableUsageSummary.display_name must resolve currency display name"
    );
}

#[test]
fn test_wave_c1_currency_bank_first_and_combat_self_sustain_cycle_breaker() {
    use mi2_data::{BuryCapability, ItemRange};

    // --- M7: Non-GP currency use_bank_first draws from owned_pool.currencies ---
    let mut cat = build_supply_chain_catalog();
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
    let mut bone = make_item("MelvorBase:TestBone", "Test Bone", 5);
    bone.capabilities.bury = Some(BuryCapability {
        currency_gain: CurrencyQty {
            currency_id: "MelvorBase:PrayerPoints".to_string(),
            quantity: 4,
        },
    });
    cat.items.insert(bone.id.clone(), bone);
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let mut p_curr = default_test_profile();
    p_curr
        .owned_pool
        .currencies
        .insert("MelvorBase:PrayerPoints".to_string(), 100);
    p_curr
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:TestBone".to_string(), 10);
    let r_curr = SimRunner::new(Arc::new(cat), p_curr.clone());
    let token = SimJobToken::new();
    let mut req_curr = ChainRequest::new(
        p_curr,
        ChainTarget::Currency {
            currency_id: "MelvorBase:PrayerPoints".to_string(),
        },
    );
    req_curr.mode = CalcMode::TargetQuantity(50); // Covered entirely by 100 banked PrayerPoints!
    req_curr.node_overrides.insert(
        "MelvorBase:PrayerPoints".to_string(),
        ChainNodeOverride {
            use_bank_first: Some(true),
            ..ChainNodeOverride::default()
        },
    );
    req_curr.stage1_trials = 4;
    req_curr.stage2_trials = 4;
    let rep_curr = r_curr
        .run_chain_two_stage(&req_curr, &token, |_| {})
        .expect("M7 non-GP currency use_bank_first succeeds");
    assert!(
        approx_eq(rep_curr.root.qty_from_bank, 50.0, 1e-6),
        "M7: non-GP currency TargetQuantity must draw from banked currency stock when use_bank_first is active (got {})",
        rep_curr.root.qty_from_bank
    );

    // --- L4: Combat SelfSustain food drop cycle breaker (Enemy drops Food, player eats Food in SelfSustain) ---
    let mut ccat = build_ranged_prayer_combat_catalog();
    let mut berry = make_item("MelvorBase:DropBerry", "Drop Berry", 5);
    berry.capabilities.food = Some(FoodCapability {
        base_healing: 50,
        bonuses: None,
        bonuses_component: None,
    });
    ccat.items.insert(berry.id.clone(), berry);
    ccat.enemies
        .get_mut("MelvorBase:TargetDummy")
        .unwrap()
        .drops = DropPool {
        fixed_items: vec![ItemRange {
            item_id: "MelvorBase:DropBerry".to_string(),
            min_quantity: 1,
            max_quantity: 1,
        }],
        item_tables: Vec::new(),
        fixed_currencies: Vec::new(),
    };
    ccat.acquisition_index = AcquisitionIndex::build(&ccat);

    let mut p_cyc = default_test_profile();
    p_cyc.set_skill_level("MelvorBase:Hitpoints", 50);
    p_cyc.set_skill_level("MelvorBase:Ranged", 50);
    let mut clo = SkillLoadout::default();
    clo.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestBow".to_string(),
    );
    clo.equipment.insert(
        "MelvorBase:Ammo".to_string(),
        "MelvorBase:IronArrow".to_string(),
    );
    clo.attack_stance = Some("MelvorBase:Accurate".to_string());
    clo.ammo = Some(ConsumableSlotConfig {
        item_id: "MelvorBase:IronArrow".to_string(),
        depletion_mode: DepletionMode::Infinite,
        quantity_override: None,
        enabled: true,
    });
    clo.food = Some(ConsumableSlotConfig {
        item_id: "MelvorBase:DropBerry".to_string(),
        depletion_mode: DepletionMode::SelfSustain,
        quantity_override: None,
        enabled: true,
    });
    p_cyc
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), clo);

    let r_cyc = SimRunner::new(Arc::new(ccat), p_cyc.clone());
    let mut req_cyc = ChainRequest::new(
        p_cyc,
        ChainTarget::Item {
            item_id: "MelvorBase:DropBerry".to_string(),
        },
    );
    req_cyc.mode = CalcMode::TargetQuantity(5);
    req_cyc.stage1_trials = 4;
    req_cyc.stage2_trials = 4;
    let rep_cyc = r_cyc
        .run_chain_two_stage(&req_cyc, &token, |_| {})
        .expect("L4 combat SelfSustain food cycle breaks cleanly");
    assert!(
        rep_cyc.any_cycle_detected,
        "L4: SelfSustain food whose only source is the combat enemy dropping it must break cleanly via cycle fallback"
    );
    assert!(rep_cyc.output_quantity >= 5.0);
}

// ==================== Audit Fix Wave C2 Regression Tests ====================

#[test]
fn test_wave_c2_schedule_target_xp_autobuy_p90_carryover_prayer_and_passive_credit() {
    let catalog = Arc::new(build_supply_chain_catalog());
    let token = SimJobToken::new();

    // 1. C1: Target-skill XP fallback returns 0.0 for non-matching skill & sums is_combat for MelvorBase:Combat
    let profile = default_test_profile();
    let mine_step = ScheduleStepCandidate {
        node_path_key: "MelvorBase:CopperOre".to_string(),
        item_id: "MelvorBase:CopperOre".to_string(),
        activity_label: "Mining: Copper Vein".to_string(),
        target: ChainTarget::SkillAction(SkillActionTarget::Mining {
            recipe_id: "MelvorBase:MineCopper".to_string(),
        }),
        loadout: SkillLoadout::default(),
        is_input_bounded: false,
    };
    let eval_mismatch = evaluate_afk_schedule_plan(
        &catalog,
        &profile,
        &AfkSchedule::SingleWindow {
            hours: 1.0,
            offline_cap_hours: None,
        },
        std::slice::from_ref(&mine_step),
        Some("MelvorBase:Smithing"),
        4,
        101,
        None,
        &token,
    )
    .expect("C1 non-matching target skill eval succeeds");
    assert!(
        eval_mismatch.true_total_xp_per_day > 0.0,
        "Mining step must produce total XP/day"
    );
    assert!(
        approx_eq(eval_mismatch.true_target_xp_per_day, 0.0, 1e-6),
        "C1: non-matching target skill must report 0.0 target XP/day (not total XP {}), got {}",
        eval_mismatch.true_total_xp_per_day,
        eval_mismatch.true_target_xp_per_day
    );

    let ccat = Arc::new(build_ranged_prayer_combat_catalog());
    let mut cprof = default_test_profile();
    cprof.set_skill_level("MelvorBase:Ranged", 50);
    cprof.set_skill_level("MelvorBase:Prayer", 50);
    cprof
        .owned_pool
        .set_bank_quantity("MelvorBase:IronArrow", 100_000);
    cprof
        .owned_pool
        .currencies
        .insert("MelvorBase:PrayerPoints".to_string(), 200);
    let mut ranged_prayer_lo = SkillLoadout {
        attack_stance: Some("MelvorBase:Accurate".to_string()),
        ammo: Some(ConsumableSlotConfig::new(
            "MelvorBase:IronArrow",
            DepletionMode::Infinite,
        )),
        prayer_depletion_mode: DepletionMode::Deplete,
        ..SkillLoadout::default()
    };
    ranged_prayer_lo.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestBow".to_string(),
    );
    ranged_prayer_lo.equipment.insert(
        "MelvorBase:Ammo".to_string(),
        "MelvorBase:IronArrow".to_string(),
    );
    ranged_prayer_lo.prayers.insert(
        "MelvorBase:CombatPrayer".to_string(),
        "MelvorBase:SharpEye".to_string(),
    );
    let combat_step = ScheduleStepCandidate {
        node_path_key: "MelvorBase:TargetDummy".to_string(),
        item_id: "MelvorBase:TargetDummy".to_string(),
        activity_label: "Combat: Target Dummy".to_string(),
        target: ChainTarget::Combat(CombatTarget::Enemy("MelvorBase:TargetDummy".to_string())),
        loadout: ranged_prayer_lo,
        is_input_bounded: false,
    };
    let combat_eval = evaluate_afk_schedule_plan(
        &ccat,
        &cprof,
        &AfkSchedule::Repeating(vec![0.5, 0.5]),
        &[combat_step.clone(), combat_step],
        Some("MelvorBase:Combat"),
        4,
        202,
        None,
        &token,
    )
    .expect("C1 + H5 combat PrayerPoints carry-over eval succeeds");
    assert!(
        combat_eval.true_target_xp_per_day > 0.0,
        "C1: MelvorBase:Combat target skill must sum is_combat skill XP, got {}",
        combat_eval.true_target_xp_per_day
    );
    // H5: PrayerPoints must appear in stock_requirements and carry over across blocks
    let pp_b0 = combat_eval.blocks[0]
        .stock_requirements
        .iter()
        .find(|r| r.item_id == "MelvorBase:PrayerPoints")
        .expect("H5: PrayerPoints must be tracked in block 0 stock_requirements");
    let pp_b1 = combat_eval.blocks[1]
        .stock_requirements
        .iter()
        .find(|r| r.item_id == "MelvorBase:PrayerPoints")
        .expect("H5: PrayerPoints must be tracked in block 1 stock_requirements");
    assert_eq!(pp_b0.kind, "Prayer");
    assert!(
        approx_eq(pp_b0.available_at_block_start, 200.0, 1e-6),
        "block 0 should start with 200 PrayerPoints, got {}",
        pp_b0.available_at_block_start
    );
    assert!(
        pp_b1.available_at_block_start < pp_b0.available_at_block_start,
        "H5: PrayerPoints must carry over and decrease from block 0 ({}) to block 1 ({})",
        pp_b0.available_at_block_start,
        pp_b1.available_at_block_start
    );

    // 2. C4: Auto-buy shop items (ShopFlux) must NOT stall when bank holds a small non-zero balance (e.g. 1)
    let mut flux_prof = default_test_profile();
    flux_prof
        .owned_pool
        .set_bank_quantity("MelvorBase:CopperOre", 50_000);
    flux_prof
        .owned_pool
        .set_bank_quantity("MelvorBase:ShopFlux", 1); // Previously `.or_insert(10_000_000)` left this at 1!
    let flux_runner = SimRunner::new(Arc::clone(&catalog), flux_prof.clone());
    let mut flux_req = ChainRequest::new(
        flux_prof,
        ChainTarget::Item {
            item_id: "MelvorBase:CopperBar".to_string(),
        },
    );
    flux_req.stage1_trials = 8;
    flux_req.stage2_trials = 8;
    let flux_rep = flux_runner
        .optimize_afk_schedule(&flux_req, &AfkSchedule::Repeating(vec![2.0, 2.0]), &token)
        .expect("C4 shop-flux schedule succeeds");
    let bar_block = flux_rep
        .blocks
        .iter()
        .find(|b| b.item_id == "MelvorBase:CopperBar")
        .expect("CopperBar block assigned");
    assert!(
        bar_block.active_hours_used > 1.9,
        "C4: ShopFlux with small bank balance=1 must auto-buy cleanly without stalling (got active={}h)",
        bar_block.active_hours_used
    );
    // M2: xp_per_day_gain tracks target XP delta and total_xp_per_day_gain tracks total XP delta
    let base_eval = flux_rep
        .baseline_evaluation
        .as_ref()
        .expect("baseline evaluation populated");
    assert!(approx_eq(
        flux_rep.xp_per_day_gain,
        flux_rep.true_xp_per_day - base_eval.true_target_xp_per_day,
        1e-6
    ));
    assert!(approx_eq(
        flux_rep.total_xp_per_day_gain,
        flux_rep.true_total_xp_per_day - base_eval.true_total_xp_per_day,
        1e-6
    ));

    // 3. H5: quantity_override seeds block 0 and carries over (does NOT magically reset in block 1)
    let mut ov_prof = default_test_profile();
    ov_prof
        .owned_pool
        .set_bank_quantity("MelvorBase:CopperOre", 100_000);
    ov_prof
        .owned_pool
        .set_bank_quantity("MelvorBase:ShopFlux", 100_000);
    ov_prof
        .owned_pool
        .set_bank_quantity("MelvorBase:SmithingPotion", 5_000);
    let pot_lo = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:SmithingPotion".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(100),
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    let smelt_with_pot = ScheduleStepCandidate {
        node_path_key: "MelvorBase:CopperBar".to_string(),
        item_id: "MelvorBase:CopperBar".to_string(),
        activity_label: "Smithing: Copper Bar".to_string(),
        target: ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Smithing".to_string(),
            recipe_id: "MelvorBase:SmeltCopperBar".to_string(),
            alternative_reward_mode_id: None,
        }),
        loadout: pot_lo,
        is_input_bounded: true,
    };
    let ov_eval = evaluate_afk_schedule_plan(
        &catalog,
        &ov_prof,
        &AfkSchedule::Repeating(vec![1.0, 1.0]),
        &[smelt_with_pot.clone(), smelt_with_pot],
        Some("MelvorBase:Smithing"),
        4,
        303,
        None,
        &token,
    )
    .expect("H5 quantity_override carry-over succeeds");
    let pot_b0 = ov_eval.blocks[0]
        .stock_requirements
        .iter()
        .find(|r| r.item_id == "MelvorBase:SmithingPotion")
        .expect("block 0 potion req present");
    let pot_b1 = ov_eval.blocks[1]
        .stock_requirements
        .iter()
        .find(|r| r.item_id == "MelvorBase:SmithingPotion")
        .expect("block 1 potion req present");
    assert!(
        approx_eq(pot_b0.available_at_block_start, 100.0, 1e-6),
        "H5: block 0 must start with explicit quantity_override=100, got {}",
        pot_b0.available_at_block_start
    );
    assert!(
        approx_eq(pot_b1.available_at_block_start, 0.0, 1e-6),
        "H5: block 1 must carry over 0 remaining potions (NOT reset to 100!), got {}",
        pot_b1.available_at_block_start
    );

    // 4. H7: Passive Farming cycle alignment + crediting passive harvests between AFK blocks
    let mut herb_prof = default_test_profile();
    herb_prof
        .owned_pool
        .set_bank_quantity("MelvorBase:FarmHerb", 0);
    let herb_runner = SimRunner::new(Arc::clone(&catalog), herb_prof.clone());
    let mut herb_req = ChainRequest::new(
        herb_prof,
        ChainTarget::SkillAction(SkillActionTarget::Herblore {
            recipe_id: "MelvorBase:BrewSmithingPotion".to_string(),
        }),
    );
    herb_req.stage1_trials = 8;
    herb_req.stage2_trials = 8;
    let herb_rep = herb_runner
        .optimize_afk_schedule(
            &herb_req,
            &AfkSchedule::Repeating(vec![6.0, 6.0, 12.0]),
            &token,
        )
        .expect("H7 passive-fed schedule succeeds");
    assert!(
        herb_rep.passive_wall_hours_aligned >= 20.0,
        "H7: passive alignment must size to the 24h cycle horizon (got {}h)",
        herb_rep.passive_wall_hours_aligned
    );
    assert!(
        herb_rep.blocks[1].active_hours_used > 0.0 && herb_rep.blocks[2].active_hours_used > 0.0,
        "H7: passive FarmHerb harvests must be credited between blocks so blocks 1 & 2 craft instead of stalling at 0h (b1={}, b2={})",
        herb_rep.blocks[1].active_hours_used,
        herb_rep.blocks[2].active_hours_used
    );

    // 5. H4: Zero-pad P90 & mean stock samples when many trials consume 0 units
    let mut h4_cat = (*catalog).clone();
    let mut pres_ring = make_item("MelvorBase:PresRing", "90% Preservation Ring", 10);
    pres_ring.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:SmithingPotionSlot".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:ArtisanAction",
                "PreservationChance",
                0.80, // Capped at 80% preservation -> ~80% of 1-action trials consume 0 CopperOre!
                None,
            )],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: false,
        consumes_on: Vec::new(),
    });
    h4_cat.items.insert(pres_ring.id.clone(), pres_ring);
    h4_cat.acquisition_index = AcquisitionIndex::build(&h4_cat);
    let mut h4_lo = SkillLoadout::default();
    h4_lo.toolbelt.insert(
        "MelvorBase:SmithingPotionSlot".to_string(),
        "MelvorBase:PresRing".to_string(),
    );
    let h4_step = ScheduleStepCandidate {
        node_path_key: "MelvorBase:CopperBar".to_string(),
        item_id: "MelvorBase:CopperBar".to_string(),
        activity_label: "Smithing: Copper Bar".to_string(),
        target: ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Smithing".to_string(),
            recipe_id: "MelvorBase:SmeltCopperBar".to_string(),
            alternative_reward_mode_id: None,
        }),
        loadout: h4_lo,
        is_input_bounded: true,
    };
    let mut h4_prof = default_test_profile();
    h4_prof
        .owned_pool
        .set_bank_quantity("MelvorBase:CopperOre", 100);
    h4_prof
        .owned_pool
        .set_bank_quantity("MelvorBase:ShopFlux", 100);
    // 2.5s window = exactly 1 SmeltCopperBar action per trial; ~80% preserve (0 consumed), ~20% consume 2!
    let h4_eval = evaluate_afk_schedule_plan(
        &h4_cat,
        &h4_prof,
        &AfkSchedule::SingleWindow {
            hours: 2.5 / 3600.0,
            offline_cap_hours: None,
        },
        &[h4_step],
        Some("MelvorBase:Smithing"),
        64,
        404,
        None,
        &token,
    )
    .expect("H4 zero-padded P90 eval succeeds");
    let ore_req = h4_eval.blocks[0]
        .stock_requirements
        .iter()
        .find(|r| r.item_id == "MelvorBase:CopperOre")
        .expect("CopperOre requirement present");
    assert!(
        ore_req.mean_consumed > 0.0 && ore_req.mean_consumed < 1.0,
        "H4: zero-padded mean across ~80% zero-consumption trials must be ~0.4 (< 1.0), not unpadded 2.0 (got {})",
        ore_req.mean_consumed
    );
    // All trials, including the preserved ones, had to start with a whole craft.
    assert_eq!((ore_req.mean_needed, ore_req.p90_needed), (2.0, 2.0));

    // 6. H6: Tiny stalled root slice (4 seconds) must NOT beat full-utilization upstream gathering
    let mut h6_cat = (*catalog).clone();
    h6_cat.items.insert(
        "MelvorBase:RareCatalyst".to_string(),
        make_item("MelvorBase:RareCatalyst", "Rare Catalyst", 100),
    );
    h6_cat
        .artisan_recipes
        .get_mut("MelvorBase:SmeltCopperBar")
        .unwrap()
        .ingredients
        .items
        .push(ItemQty {
            item_id: "MelvorBase:RareCatalyst".to_string(),
            quantity: 1,
        });
    h6_cat.acquisition_index = AcquisitionIndex::build(&h6_cat);
    let h6_cat = Arc::new(h6_cat);
    let mut h6_prof = default_test_profile();
    h6_prof
        .owned_pool
        .set_bank_quantity("MelvorBase:CopperOre", 10_000);
    h6_prof
        .owned_pool
        .set_bank_quantity("MelvorBase:RareCatalyst", 2); // Only 4 seconds of root crafting possible!
    let h6_runner = SimRunner::new(Arc::clone(&h6_cat), h6_prof.clone());
    let mut h6_req = ChainRequest::new(
        h6_prof,
        ChainTarget::Item {
            item_id: "MelvorBase:CopperBar".to_string(),
        },
    );
    h6_req.stage1_trials = 8;
    h6_req.stage2_trials = 8;
    let h6_rep = h6_runner
        .optimize_afk_schedule(
            &h6_req,
            &AfkSchedule::Repeating(vec![6.0, 6.0, 12.0]),
            &token,
        )
        .expect("H6 tiny root stall schedule succeeds");
    assert!(
        h6_rep.total_idle_waste_hours < 0.25,
        "H6: 4s of root work must NOT beat 24h of zero-waste gathering (got idle_waste={}h)",
        h6_rep.total_idle_waste_hours
    );
}

#[test]
fn test_wave_c2_optimizer_no_double_potion_coupled_2h_ranged_chain_and_cancel() {
    // 1. C3: Double-potion stacking exploit prevented when `base_loadout.toolbelt` already holds a potion
    let mut sc_cat = build_supply_chain_catalog();
    let mut pot_strong = make_item(
        "MelvorBase:SmithingPotionStrong",
        "Strong Smithing Potion",
        20,
    );
    pot_strong.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:SmithingPotionSlot".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:Experience",
                "PercentXPGained",
                0.25,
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
    sc_cat.items.insert(pot_strong.id.clone(), pot_strong);
    sc_cat.acquisition_index = AcquisitionIndex::build(&sc_cat);
    let sc_cat = Arc::new(sc_cat);

    let mut pot_prof = default_test_profile();
    pot_prof.owned_pool.mark_owned("MelvorBase:SmithingPotion");
    pot_prof
        .owned_pool
        .set_consumable_quantity("MelvorBase:SmithingPotion", 500);
    pot_prof
        .owned_pool
        .mark_owned("MelvorBase:SmithingPotionStrong");
    pot_prof
        .owned_pool
        .set_consumable_quantity("MelvorBase:SmithingPotionStrong", 500);
    let mut tb_pot_lo = SkillLoadout::default();
    tb_pot_lo.toolbelt.insert(
        "MelvorBase:SmithingPotionSlot".to_string(),
        "MelvorBase:SmithingPotion".to_string(),
    );
    pot_prof
        .skill_loadouts
        .insert("MelvorBase:Smithing".to_string(), tb_pot_lo);

    let sc_runner = SimRunner::new(Arc::clone(&sc_cat), pot_prof.clone());
    let smelt_target = AutoEquipTarget::SkillAction(SkillActionTarget::Artisan {
        skill_id: "MelvorBase:Smithing".to_string(),
        recipe_id: "MelvorBase:SmeltCopperBar".to_string(),
        alternative_reward_mode_id: None,
    });
    let pot_res =
        sc_runner.auto_equip_best_owned(&pot_prof, &smelt_target, AutoEquipGoal::MaxXpPerHr, true);
    assert_eq!(
        pot_res
            .recommended_loadout
            .potion
            .as_ref()
            .map(|p| p.item_id.as_str()),
        Some("MelvorBase:SmithingPotionStrong")
    );
    assert!(
        !pot_res
            .recommended_loadout
            .toolbelt
            .contains_key("MelvorBase:SmithingPotionSlot"),
        "C3: setting loadout.potion must strip potion slots from toolbelt so two potions never stack!"
    );
    // Base CopperBar = 30 XP / 2s = 54,000 XP/hr; +25% = 67,500 XP/hr (NOT +35% = 72,900 XP/hr!)
    assert!(
        pot_res.recommended_xp_per_hr < 70_000.0,
        "C3: recommended XP/hr must reflect single +25% potion (~67.5k), not stacked +35% ({})",
        pot_res.recommended_xp_per_hr
    );

    // M4: MaxNetGpPerHr evaluates `potion = None` to drop an overpriced potion
    let mut gp_cat = (*sc_cat).clone();
    gp_cat
        .items
        .get_mut("MelvorBase:SmithingPotionStrong")
        .unwrap()
        .sells_for = gp(5_000);
    let gp_runner = SimRunner::new(Arc::new(gp_cat), pot_prof.clone());
    let mut expensive_prof = pot_prof.clone();
    expensive_prof.skill_loadouts.insert(
        "MelvorBase:Smithing".to_string(),
        SkillLoadout {
            potion: Some(ConsumableSlotConfig::new(
                "MelvorBase:SmithingPotionStrong",
                DepletionMode::Deplete,
            )),
            ..SkillLoadout::default()
        },
    );
    let gp_res = gp_runner.auto_equip_best_owned(
        &expensive_prof,
        &smelt_target,
        AutoEquipGoal::MaxNetGpPerHr,
        true,
    );
    assert!(
        gp_res.recommended_loadout.potion.is_none(),
        "M4: MaxNetGpPerHr must unequip a net-GP-negative potion"
    );

    // 2. H2: `def_seed` 2H guard + coupled `2H -> 1H + Offhand` swap in coordinate ascent
    let mut ccat = build_combat_auto_equip_catalog();
    ccat.equipment_slots.insert(
        "MelvorBase:Offhand".to_string(),
        EquipmentSlot {
            id: "MelvorBase:Offhand".to_string(),
            display_name: "Offhand".to_string(),
            fits_type: "MelvorBase:Offhand".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    let mut weak_2h = make_item("MelvorBase:Armour2HSword", "Armour 2H Sword", 200);
    let mut w2h_stats = CombatStatsBlock::default();
    w2h_stats
        .stats
        .insert("MelvorBase:AttackInterval".to_string(), 2_400.0);
    w2h_stats
        .stats
        .insert("MelvorBase:MeleeStrengthBonus".to_string(), 30.0);
    w2h_stats.stats.insert("MelvorBase:Armour".to_string(), 1.0); // +1 Armour tricks naive 2H def_seed!
    weak_2h.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".to_string(),
        occupies_slots: vec![
            "MelvorBase:Weapon".to_string(),
            "MelvorBase:Offhand".to_string(),
        ],
        requirements: Vec::new(),
        stats: w2h_stats,
        bonuses: None,
        can_equip_quantity: false,
        attacks: vec![AttackChance {
            attack_id: "MelvorBase:BasicSlash".to_string(),
            chance: 1.0,
        }],
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    weak_2h.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Sword".to_string(),
        damage_type: "MelvorBase:Physical".to_string(),
        elements: Vec::new(),
        required_ammo_type: None,
    });
    ccat.items.insert(weak_2h.id.clone(), weak_2h);

    let mut tower_shield = make_item("MelvorBase:TowerShield", "Tower Shield", 500);
    let mut sh_stats = CombatStatsBlock::default();
    sh_stats
        .stats
        .insert("MelvorBase:Armour".to_string(), 500.0);
    sh_stats
        .protection_ratings
        .insert("MelvorBase:Physical".to_string(), 2_000.0);
    tower_shield.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Offhand".to_string(),
        occupies_slots: vec!["MelvorBase:Offhand".to_string()],
        requirements: Vec::new(),
        stats: sh_stats,
        bonuses: None,
        can_equip_quantity: false,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    ccat.items.insert(tower_shield.id.clone(), tower_shield);
    ccat.acquisition_index = AcquisitionIndex::build(&ccat);
    let ccat = Arc::new(ccat);

    let mut cprof = default_test_profile();
    cprof.set_skill_level("MelvorBase:Hitpoints", 40);
    cprof.set_skill_level("MelvorBase:Attack", 50);
    cprof.set_skill_level("MelvorBase:Strength", 50);
    cprof.set_skill_level("MelvorBase:Defence", 50);
    cprof
        .shop_purchases
        .insert("MelvorBase:AutoEat1".to_string(), 1);
    cprof.owned_pool.mark_owned("MelvorBase:Armour2HSword");
    cprof.owned_pool.mark_owned("MelvorBase:SteelSword");
    cprof.owned_pool.mark_owned("MelvorBase:TowerShield");
    cprof
        .owned_pool
        .set_consumable_quantity("MelvorBase:BasicFood", 10_000);
    let mut start_2h_lo = SkillLoadout {
        attack_stance: Some("MelvorBase:Slash".to_string()),
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:BasicFood",
            DepletionMode::Infinite,
        )),
        ..SkillLoadout::default()
    };
    start_2h_lo.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:Armour2HSword".to_string(),
    );
    cprof
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), start_2h_lo);

    let crunner = SimRunner::new(Arc::clone(&ccat), cprof.clone());
    let safe_res = crunner.auto_equip_best_owned(
        &cprof,
        &AutoEquipTarget::Combat(CombatTarget::Enemy("MelvorBase:HeavyBoss".to_string())),
        AutoEquipGoal::BestCombatSafeAutoEat,
        false,
    );
    assert_eq!(
        safe_res
            .recommended_loadout
            .equipment
            .get("MelvorBase:Offhand")
            .map(String::as_str),
        Some("MelvorBase:TowerShield"),
        "H2: BestCombatSafeAutoEat must drop +1 Armour 2H sword to equip 1H + TowerShield"
    );
    assert_eq!(
        safe_res
            .recommended_loadout
            .equipment
            .get("MelvorBase:Weapon")
            .map(String::as_str),
        Some("MelvorBase:SteelSword"),
        "H2: Coupled 2H->1H+Offhand must equip owned 1H SteelSword alongside TowerShield"
    );

    // 3. H1 & H2: Ranged ammo `consumable_quantity > 0` filter + ammo sync + `consumables_modified`
    let mut rcat = build_ranged_prayer_combat_catalog();
    let mut zero_arrow = rcat.items.get("MelvorBase:IronArrow").unwrap().clone();
    zero_arrow.id = "MelvorBase:ZeroStockSuperArrow".to_string();
    zero_arrow.display_name = "Zero Stock Super Arrow".to_string();
    zero_arrow
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".to_string(), 999.0);
    rcat.items.insert(zero_arrow.id.clone(), zero_arrow);
    rcat.acquisition_index = AcquisitionIndex::build(&rcat);
    let rcat = Arc::new(rcat);

    let mut rprof = default_test_profile();
    rprof.set_skill_level("MelvorBase:Ranged", 50);
    rprof.owned_pool.mark_owned("MelvorBase:TestBow");
    rprof
        .owned_pool
        .mark_owned("MelvorBase:ZeroStockSuperArrow"); // owned, but 0 consumable qty!
    rprof.owned_pool.mark_owned("MelvorBase:IronArrow");
    rprof
        .owned_pool
        .set_consumable_quantity("MelvorBase:IronArrow", 500);
    rprof.skill_loadouts.insert(
        "MelvorBase:Combat".to_string(),
        SkillLoadout {
            attack_stance: Some("MelvorBase:Accurate".to_string()),
            ..SkillLoadout::default()
        },
    );
    let rrunner = SimRunner::new(Arc::clone(&rcat), rprof.clone());
    let ranged_res = rrunner.auto_equip_best_owned(
        &rprof,
        &AutoEquipTarget::Combat(CombatTarget::Enemy("MelvorBase:TargetDummy".to_string())),
        AutoEquipGoal::MaxXpPerHr,
        true,
    );
    assert_eq!(
        ranged_res
            .recommended_loadout
            .equipment
            .get("MelvorBase:Weapon")
            .map(String::as_str),
        Some("MelvorBase:TestBow")
    );
    assert_eq!(
        ranged_res
            .recommended_loadout
            .equipment
            .get("MelvorBase:Ammo")
            .map(String::as_str),
        Some("MelvorBase:IronArrow"),
        "H1+H2: Ranged weapon must pair with in-stock IronArrow and skip 0-quantity ZeroStockSuperArrow"
    );
    assert_eq!(
        ranged_res
            .recommended_loadout
            .ammo
            .as_ref()
            .map(|a| a.item_id.as_str()),
        Some("MelvorBase:IronArrow"),
        "H1: loadout.ammo must stay synchronized with equipment[MelvorBase:Ammo]"
    );
    assert!(
        ranged_res.consumables_modified,
        "H1: equipping ammo must set consumables_modified = true"
    );

    // 4. H3: AutoEquipTarget::Chain updates root node_overrides.loadout & uses passed `profile` (not stale req.profile)
    let mut chain_req = ChainRequest::new(
        PlayerProfile::default(), // Intentionally stale empty profile!
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Smithing".to_string(),
            recipe_id: "MelvorBase:SmeltCopperBar".to_string(),
            alternative_reward_mode_id: None,
        }),
    );
    chain_req.node_overrides.insert(
        "MelvorBase:CopperBar".to_string(),
        ChainNodeOverride {
            loadout: Some(SkillLoadout::default()),
            ..ChainNodeOverride::default()
        },
    );
    let chain_res = sc_runner.auto_equip_best_owned(
        &pot_prof,
        &AutoEquipTarget::Chain(Box::new(chain_req)),
        AutoEquipGoal::MaxXpPerHr,
        true,
    );
    assert_eq!(
        chain_res
            .recommended_loadout
            .potion
            .as_ref()
            .map(|p| p.item_id.as_str()),
        Some("MelvorBase:SmithingPotionStrong"),
        "H3: AutoEquipTarget::Chain must use passed profile and update root node_overrides.loadout"
    );

    // 5. M4: Cancelable `auto_equip_best_owned_with_token` honors SimJobToken immediately
    let cancelled = SimJobToken::new();
    cancelled.cancel();
    let cancel_err = sc_runner.auto_equip_best_owned_with_token(
        &pot_prof,
        &smelt_target,
        AutoEquipGoal::MaxXpPerHr,
        false,
        &cancelled,
    );
    assert_eq!(cancel_err, Err(SimError::Cancelled));
}

#[test]
fn test_wave_c2_runner_worst_dungeon_wave_fractional_slayer_tier2_and_multipath_agility() {
    use mi2_data::{
        AgilityCourse, AgilityCoursePath, AgilityLocation, AgilityObstacle, GrainMill,
        GrainMillRecipe, RecipeCategory,
    };

    // 1. H10: Multi-enemy Dungeon wave picks WORST-CASE enemy (slot #2 LethalBoss beats slot #1 SafeSlime)
    let mut ccat = build_ranged_prayer_combat_catalog();
    ccat.skills.insert(
        "MelvorBase:Slayer".to_string(),
        make_skill("MelvorBase:Slayer", "Slayer", true),
    );
    let mut safe_slime = ccat.enemies.get("MelvorBase:TargetDummy").unwrap().clone();
    safe_slime.id = "MelvorBase:SafeSlime".to_string();
    safe_slime.display_name = "Safe Slime".to_string();
    ccat.enemies
        .insert(safe_slime.id.clone(), safe_slime.clone());
    let mut slime_b = safe_slime;
    slime_b.id = "MelvorBase:SafeSlimeB".to_string();
    slime_b.display_name = "Safe Slime B".to_string();
    ccat.enemies.insert(slime_b.id.clone(), slime_b);

    ccat.dungeons.insert(
        "MelvorBase:MixedWaveLair".to_string(),
        Dungeon {
            id: "MelvorBase:MixedWaveLair".to_string(),
            display_name: "Mixed Wave Lair".to_string(),
            icon: String::new(),
            category: "MelvorBase:Dungeons".to_string(),
            difficulty: None,
            darkness: 0,
            waves: vec![DungeonWave {
                count: 2,
                enemies: vec![
                    DungeonWaveEnemy {
                        enemy_id: "MelvorBase:SafeSlime".to_string(),
                        weight: 1.0,
                    },
                    DungeonWaveEnemy {
                        enemy_id: "MelvorBase:HeavyBoss".to_string(),
                        weight: 1.0,
                    },
                ],
            }],
            passives: Vec::new(),
            effect: None,
            rewards: DropPool::default(),
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    ccat.combat_areas.insert(
        "MelvorBase:MixedSlimeArea".to_string(),
        CombatArea {
            id: "MelvorBase:MixedSlimeArea".to_string(),
            display_name: "Mixed Slime Area".to_string(),
            icon: String::new(),
            category: "MelvorBase:CombatAreas".to_string(),
            difficulty: None,
            darkness: 0,
            enemies: vec![
                "MelvorBase:SafeSlime".to_string(),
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
        "MelvorBase:WaveC2Master".to_string(),
        SlayerMaster {
            id: "MelvorBase:WaveC2Master".to_string(),
            display_name: "Wave C2 Master".to_string(),
            icon: String::new(),
            areas: vec!["MelvorBase:MixedSlimeArea".to_string()],
            unlock_requirements: Vec::new(),
            base_task_length: 8,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".to_string(),
                quantity: 10,
            },
            block_slots: Vec::new(),
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".to_string(),
                quantity: 20,
            },
            reward_currency: "MelvorBase:SlayerCoins".to_string(),
        },
    );
    ccat.acquisition_index = AcquisitionIndex::build(&ccat);
    let ccat = Arc::new(ccat);

    let mut cprof = default_test_profile();
    cprof.set_skill_level("MelvorBase:Hitpoints", 40);
    cprof.set_skill_level("MelvorBase:Slayer", 50);
    cprof
        .shop_purchases
        .insert("MelvorBase:AutoEat1".to_string(), 1);
    let mut sword_lo = SkillLoadout {
        attack_stance: Some("MelvorBase:Slash".to_string()),
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:BasicFood",
            DepletionMode::Infinite,
        )),
        ..SkillLoadout::default()
    };
    sword_lo.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:SteelSword".to_string(),
    );
    cprof
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), sword_lo.clone());

    let crunner = SimRunner::new(Arc::clone(&ccat), cprof.clone());
    let token = SimJobToken::new();
    let dung_rep = crunner
        .run_combat_lab(
            &CombatLabRequest {
                profile: cprof.clone(),
                target: CombatTarget::Dungeon("MelvorBase:MixedWaveLair".to_string()),
                loadout_override: Some(sword_lo.clone()),
                duration_hours: 0.05,
                trials: 8,
                ..CombatLabRequest::default()
            },
            &token,
        )
        .expect("H10 multi-enemy dungeon wave succeeds");
    assert_eq!(dung_rep.dungeon_waves.len(), 1);
    assert_eq!(
        dung_rep.dungeon_waves[0].enemy_id, "MelvorBase:HeavyBoss",
        "H10: wave summary must select worst-case enemy HeavyBoss even when in slot #2"
    );
    assert!(
        dung_rep.dungeon_waves[0]
            .encounter_summary
            .lethal_oneshot_warning
    );
    assert!(
        dung_rep
            .encounter_summary
            .as_ref()
            .is_some_and(|s| s.lethal_oneshot_warning),
        "H10: top-level Dungeon encounter_summary must reflect lethal worst-case enemy"
    );

    // 2. H10: Fractional SlayerEnemyAvgBreakdown preserved across multi-trial runs
    let slayer_rep = crunner
        .run_combat_lab(
            &CombatLabRequest {
                profile: cprof,
                target: CombatTarget::SlayerMaster("MelvorBase:WaveC2Master".to_string()),
                loadout_override: Some(sword_lo),
                duration_hours: 0.05,
                trials: 24,
                ..CombatLabRequest::default()
            },
            &token,
        )
        .expect("H10 fractional Slayer Combat Lab succeeds");
    let sum_assigned: f64 = slayer_rep
        .slayer_per_enemy
        .values()
        .map(|e| e.tasks_assigned)
        .sum();
    assert!(
        sum_assigned > 0.0
            && slayer_rep
                .slayer_per_enemy
                .values()
                .all(|e| e.tasks_assigned > 0.0 && e.kills > 0.0),
        "H10: SlayerEnemyAvgBreakdown must preserve fractional >0.0 averages instead of rounding to 0 (got {:?})",
        slayer_rep.slayer_per_enemy
    );

    // 3. H8 & H9: Unified Tier-2 unlock gating (category/display/GrainMill) & Multi-path Agility in Rankings
    let mut rcat = build_supply_chain_catalog();
    rcat.skills.insert(
        "MelvorBase:Agility".to_string(),
        make_skill("MelvorBase:Agility", "Agility", false),
    );
    rcat.recipe_categories.insert(
        "MelvorBase:MasterSmithingCat".to_string(),
        RecipeCategory {
            id: "MelvorBase:MasterSmithingCat".to_string(),
            display_name: "Master Smithing".to_string(),
            icon: String::new(),
            requirements: vec![Requirement {
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Smithing".to_string(),
                    level: 90,
                },
                is_or: false,
            }],
            display_requirements: Vec::new(),
        },
    );
    let mut gated_bar = rcat
        .artisan_recipes
        .get("MelvorBase:SmeltCopperBar")
        .unwrap()
        .clone();
    gated_bar.id = "MelvorBase:MasterGatedBar".to_string();
    gated_bar.display_name = "Master Gated Bar".to_string();
    gated_bar.category = Some("MelvorBase:MasterSmithingCat".to_string());
    gated_bar.requirements = Vec::new(); // Own requirements empty; parent category requires Smithing 90!
    rcat.artisan_recipes.insert(gated_bar.id.clone(), gated_bar);

    rcat.grain_mills.insert(
        "MelvorBase:GrandMill".to_string(),
        GrainMill {
            id: "MelvorBase:GrandMill".to_string(),
            display_name: "Grand Mill".to_string(),
            icon: String::new(),
            storage_items: Vec::new(),
            requirements: vec![Requirement {
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Farming".to_string(),
                    level: 85,
                },
                is_or: false,
            }],
        },
    );
    rcat.grain_mill_recipes.insert(
        "MelvorBase:MillFlour".to_string(),
        GrainMillRecipe {
            id: "MelvorBase:MillFlour".to_string(),
            display_name: "Mill Flour".to_string(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            product: ItemQty {
                item_id: "MelvorBase:CopperOre".to_string(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:FarmHerb".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            requirements: Vec::new(), // Own requirements empty; mill itself requires Farming 85!
            display_requirements: Vec::new(),
        },
    );

    // Multi-path Agility course
    rcat.agility_locations.insert(
        "MelvorBase:TwinLoc".to_string(),
        AgilityLocation {
            id: "MelvorBase:TwinLoc".to_string(),
            display_name: "Twin Ridge".to_string(),
            icon: String::new(),
            is_technique_location: false,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    rcat.agility_obstacles.insert(
        "MelvorBase:JumpGap".to_string(),
        AgilityObstacle {
            id: "MelvorBase:JumpGap".to_string(),
            display_name: "Jump Gap".to_string(),
            icon: String::new(),
            base_interval: 3_000.0,
            technique: None,
            difficulty: 1.0,
            damage: 0.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: Vec::new(),
        },
    );
    rcat.agility_course_paths.insert(
        "MelvorBase:PathLeft".to_string(),
        AgilityCoursePath {
            id: "MelvorBase:PathLeft".to_string(),
            display_name: "Left Route".to_string(),
            obstacles: vec!["MelvorBase:JumpGap".to_string()],
            base_experience: 25.0,
            base_technique_experience: 5.0,
            random_obstacle_products: Vec::new(),
        },
    );
    rcat.agility_course_paths.insert(
        "MelvorBase:PathRight".to_string(),
        AgilityCoursePath {
            id: "MelvorBase:PathRight".to_string(),
            display_name: "Right Route".to_string(),
            obstacles: vec!["MelvorBase:JumpGap".to_string()],
            base_experience: 40.0,
            base_technique_experience: 5.0,
            random_obstacle_products: Vec::new(),
        },
    );
    rcat.agility_courses.insert(
        "MelvorBase:TwinCourse".to_string(),
        AgilityCourse {
            id: "MelvorBase:TwinCourse".to_string(),
            display_name: "Twin Course".to_string(),
            icon: String::new(),
            location: "MelvorBase:TwinLoc".to_string(),
            paths: vec![
                "MelvorBase:PathLeft".to_string(),
                "MelvorBase:PathRight".to_string(),
            ],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: Vec::new(),
            gives_technique_xp: false,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    rcat.acquisition_index = AcquisitionIndex::build(&rcat);
    let rcat = Arc::new(rcat);

    let mut rprof = default_test_profile();
    rprof.set_skill_level("MelvorBase:Agility", 20);
    let rrunner = SimRunner::new(Arc::clone(&rcat), rprof.clone());

    // H8: Category-gated Smithing recipe & Mill-gated GrainMill recipe must be excluded when preview_locked = false
    let unlocked_smith = rrunner
        .rank_skill_methods_for_profile(
            &rprof,
            Some("MelvorBase:Smithing"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            false,
            false,
            &token,
            |_| {},
        )
        .expect("Smithing rankings succeed");
    assert!(
        unlocked_smith
            .iter()
            .all(|r| r.target_id != "MelvorBase:MasterGatedBar"),
        "H8: parent category requirement must lock MasterGatedBar at Smithing 50"
    );
    let unlocked_farm = rrunner
        .rank_skill_methods_for_profile(
            &rprof,
            Some("MelvorBase:Farming"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            false,
            false,
            &token,
            |_| {},
        )
        .expect("Farming rankings succeed");
    assert!(
        unlocked_farm
            .iter()
            .all(|r| r.target_id != "MelvorBase:MillFlour"),
        "H8: GrainMill base requirement must lock MillFlour at Farming 50"
    );

    // H9: Multi-path Agility course must emit BOTH paths with disambiguated target_id and display_name
    let agi_rows = rrunner
        .rank_skill_methods_for_profile(
            &rprof,
            Some("MelvorBase:Agility"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            false,
            false,
            &token,
            |_| {},
        )
        .expect("Agility rankings succeed");
    assert_eq!(
        agi_rows.len(),
        2,
        "H9: multi-path Agility course must emit both paths, got {:?}",
        agi_rows.iter().map(|r| &r.target_id).collect::<Vec<_>>()
    );
    assert!(agi_rows.iter().any(
        |r| r.target_id == "MelvorBase:TwinCourse::MelvorBase:PathLeft"
            && r.display_name == "Twin Course (Left Route)"
    ));
    assert!(agi_rows.iter().any(
        |r| r.target_id == "MelvorBase:TwinCourse::MelvorBase:PathRight"
            && r.display_name == "Twin Course (Right Route)"
    ));
}

#[test]
fn test_continuous_and_single_window_multistep_schedule_never_reports_zero_target_xp() {
    let catalog = Arc::new(build_supply_chain_catalog());
    // Multi-step chain: CopperOre (Mining) -> CopperBar (Smithing), with only a tiny starting
    // bank of CopperOre so naive 24h Smithing stalls early.
    let mut profile = default_test_profile();
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:CopperOre", 50);
    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();

    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Smithing".to_string(),
            recipe_id: "MelvorBase:SmeltCopperBar".to_string(),
            alternative_reward_mode_id: None,
        }),
    );
    req.objective = ObjectiveMetric::TrueNetGpPerHr;
    req.target_skill_id = Some("MelvorBase:Smithing".to_string());
    req.stage1_trials = 8;

    // 1. Continuous mode must proportionally split the 24h day across upstream Mining + root Smithing
    let cont_report = runner
        .optimize_afk_schedule(&req, &AfkSchedule::Continuous, &token)
        .expect("Continuous schedule optimization succeeds");
    assert!(
        cont_report.blocks.len() >= 2,
        "Continuous multi-step schedule must split into upstream + root blocks, got {:?}",
        cont_report.blocks
    );
    assert!(
        approx_eq(cont_report.cycle_hours, 24.0, 1e-3),
        "Continuous cycle must sum to 24h, got {}",
        cont_report.cycle_hours
    );
    assert!(
        cont_report.true_xp_per_day > 1_000.0,
        "Continuous schedule must earn substantial target Smithing XP/day (never 0!), got {}",
        cont_report.true_xp_per_day
    );
    assert!(
        cont_report.xp_per_day_gain > 0.0,
        "Continuous auto-balanced schedule must beat stalled root baseline on target XP/day, got gain {}",
        cont_report.xp_per_day_gain
    );
    assert!(
        cont_report.idle_waste_fraction < 0.1,
        "Continuous proportional split should have near-zero idle waste, got {}",
        cont_report.idle_waste_fraction
    );

    // 2. SingleWindow (24h once-a-day check-in) on a multi-step chain must expand to a 2-window
    // alternating cycle (gather -> craft) instead of abandoning Smithing at 0 XP/day!
    let single_report = runner
        .optimize_afk_schedule(
            &req,
            &AfkSchedule::SingleWindow {
                hours: 24.0,
                offline_cap_hours: None,
            },
            &token,
        )
        .expect("SingleWindow schedule optimization succeeds");
    assert_eq!(
        single_report.blocks.len(),
        2,
        "Stalled SingleWindow multi-step chain should expand to a 2-window alternating cycle"
    );
    assert!(
        single_report.true_xp_per_day > 1_000.0,
        "SingleWindow multi-step schedule must earn real Smithing XP/day (never 0!), got {}",
        single_report.true_xp_per_day
    );
}

#[test]
fn test_openable_opportunity_value_and_bank_limited_vs_endless_rankings() {
    let mut catalog = build_supply_chain_catalog();
    // The finite order also has to fund the Flux. Give the real ore source
    // its live category so freshly mined ore can be sold for those 500 GP.
    catalog
        .mining_recipes
        .get_mut("MelvorBase:MineCopper")
        .unwrap()
        .category = Some("MelvorBase:Ore".into());
    // Add an unobtainable 1-GP openable container that drops a 5,000-GP gem AND CopperOre.
    // Previously, DagOptimizer picked Open(Geode) -> phantom UseBankStock at 1 GP and reported
    // millions of GP/hr in byproducts!
    catalog.items.insert(
        "MelvorBase:DiamondGem".to_string(),
        make_item("MelvorBase:DiamondGem", "Diamond Gem", 5_000),
    );
    let mut geode = make_item("MelvorBase:PhantomGeode", "Phantom Geode", 1);
    geode.capabilities.openable = Some(mi2_data::OpenableCapability {
        always_drops: vec![ItemQty {
            item_id: "MelvorBase:DiamondGem".to_string(),
            quantity: 1,
        }],
        drop_table: vec![mi2_data::WeightedItemDrop {
            item_id: "MelvorBase:CopperOre".to_string(),
            min_quantity: 1,
            max_quantity: 1,
            weight: 100.0,
        }],
        requirements: Vec::new(),
    });
    catalog
        .items
        .insert("MelvorBase:PhantomGeode".to_string(), geode);
    catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

    // 1. Openable container opportunity value must reflect expected loot (~5,010 GP), never 1 GP!
    let opp = mi2_sim::chain::item_opportunity_value_gp(&catalog, "MelvorBase:PhantomGeode");
    assert!(
        opp >= 5_000.0,
        "Openable opportunity value must include expected loot (>= 5000 GP), got {opp}"
    );

    let catalog = Arc::new(catalog);
    let mut profile = default_test_profile();
    // Put 200 CopperOre in bank, 0 PhantomGeode
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:CopperOre", 200);
    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();

    // 2. Use Bank = true: SmeltCopperBar uses banked CopperOre (finite, bank-limited) and NEVER
    //    conjures PhantomGeode byproducts!
    let bank_rows = runner
        .rank_skill_methods_for_profile_with_options(
            &profile,
            Some("MelvorBase:Smithing"),
            ObjectiveMetric::TrueNetGpPerHr,
            false,
            false,
            true,
            &token,
            |_| {},
        )
        .expect("bank-first rankings succeed");
    let smelt_bank = bank_rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:SmeltCopperBar")
        .expect("SmeltCopperBar present in bank-first rankings");
    assert!(
        smelt_bank.uses_bank_stock && !smelt_bank.is_endless,
        "SmeltCopperBar with banked CopperOre should be bank-limited (not endless), got {:?}",
        smelt_bank
    );
    assert!(
        smelt_bank
            .sustainable_hours
            .is_some_and(|h| h > 0.0 && h < 10.0),
        "SmeltCopperBar should report realistic finite bank-stock hours, got {:?}",
        smelt_bank.sustainable_hours
    );
    assert!(
        smelt_bank.true_net_gp_per_hr < 500_000.0,
        "SmeltCopperBar must NOT be inflated by phantom openable byproducts, got {}",
        smelt_bank.true_net_gp_per_hr
    );

    // 3. Use Bank = false (No Bank / Farm All): SmeltCopperBar mines CopperOre endlessly
    //    and NEVER picks PhantomGeode -> bank_stock!
    let nobank_rows = runner
        .rank_skill_methods_for_profile_with_options(
            &profile,
            Some("MelvorBase:Smithing"),
            ObjectiveMetric::TrueNetGpPerHr,
            false,
            false,
            false,
            &token,
            |_| {},
        )
        .expect("no-bank rankings succeed");
    let smelt_nobank = nobank_rows
        .iter()
        .find(|r| r.target_id == "MelvorBase:SmeltCopperBar")
        .expect("SmeltCopperBar present in no-bank rankings");
    assert!(
        !smelt_nobank.uses_bank_stock
            && !smelt_nobank.is_endless
            && smelt_nobank.blocked_reason.is_none(),
        "SmeltCopperBar in No Bank mode requires CopperOre so it is not core-producer Endless, got {:?}",
        smelt_nobank
    );
    assert!(
        smelt_nobank.sustainable_hours.is_none(),
        "Renewable input-requiring method should have sustainable_hours = None, got {:?}",
        smelt_nobank.sustainable_hours
    );
    assert!(
        smelt_nobank.true_net_gp_per_hr < 500_000.0,
        "No-bank SmeltCopperBar must NOT be inflated by phantom openables, got {}",
        smelt_nobank.true_net_gp_per_hr
    );
}

#[test]
fn test_whole_activity_drop_pool_fishing_hunting_combat_ev_and_keep_list() {
    let (Some(cache_path), Some(save_path)) = (
        std::env::var_os("MI2_TEST_CATALOG").map(std::path::PathBuf::from),
        std::env::var_os("MI2_TEST_PROFILE").map(std::path::PathBuf::from),
    ) else {
        eprintln!(
            "Skipping live-save whole-activity test (MI2_TEST_CATALOG/MI2_TEST_PROFILE not set)"
        );
        return;
    };
    if !cache_path.exists() || !save_path.exists() {
        eprintln!("Skipping live-save whole-activity test (cache or profile not present)");
        return;
    }

    let raw_json = std::fs::read_to_string(&cache_path).expect("read cached MelvorBase.json");
    let catalog = Arc::new(
        mi2_data::load_catalog_from_str(&raw_json, "MelvorBase", std::collections::HashMap::new())
            .expect("load live catalog from cache"),
    );
    let save_json = std::fs::read_to_string(&save_path).expect("read real player profile");
    let mut profile: PlayerProfile =
        serde_json::from_str(&save_json).expect("parse player profile");

    // The local character may already have progressed beyond the unlock under test.
    profile
        .mastery_guild_ranks
        .entry("MelvorBase:Fishing".to_string())
        .or_default()
        .remove("MelvorBase:SkilledAngler");
    profile
        .mastery_guild_bonuses
        .remove("MelvorBase:FishingRank4");

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();

    // 1. Fishing without SkilledAngler (Rank 4).
    //    So Priority Fishing MUST NOT be applied, Gusty Cliffside must show its whole spot name
    //    and multiple drops, and rankings must emit 1 row per spot with auto_selected_badge = None!
    let fish_rows = runner
        .rank_skill_methods_for_profile_with_options(
            &profile,
            Some("MelvorBase:Fishing"),
            ObjectiveMetric::TrueNetGpPerHr,
            false,
            false,
            true,
            &token,
            |_| {},
        )
        .expect("fishing rankings succeed");
    assert!(!fish_rows.is_empty(), "expected unlocked fishing spots");
    let gusty = fish_rows
        .iter()
        .find(|r| r.display_name == "Gusty Cliffside")
        .expect("Gusty Cliffside present in fishing rankings");
    assert!(
        gusty.auto_selected_badge.is_none(),
        "Priority Fishing must NOT be auto-selected when SkilledAngler is not unlocked: {:?}",
        gusty.auto_selected_badge
    );
    assert!(
        gusty.drops.len() >= 2,
        "Gusty Cliffside must evaluate its full drop pool (>= 2 drops), got {:?}",
        gusty.drops
    );
    assert!(
        !gusty.active_buffs.is_empty(),
        "Gusty Cliffside must report player's actual active buffs (Mastery/Astrology/Gear), got empty"
    );

    // Unlock SkilledAngler (Rank 4) on a cloned profile -> Priority Fishing MUST now auto-select!
    let mut prio_profile = profile.clone();
    prio_profile
        .mastery_guild_ranks
        .entry("MelvorBase:Fishing".to_string())
        .or_default()
        .insert("MelvorBase:SkilledAngler".to_string());
    let prio_fish_rows = runner
        .rank_skill_methods_for_profile_with_options(
            &prio_profile,
            Some("MelvorBase:Fishing"),
            ObjectiveMetric::TrueNetGpPerHr,
            false,
            false,
            true,
            &token,
            |_| {},
        )
        .expect("priority-unlocked fishing rankings succeed");
    let gusty_prio = prio_fish_rows
        .iter()
        .find(|r| r.display_name == "Gusty Cliffside")
        .expect("Gusty Cliffside present with Priority Fishing unlocked");
    assert!(
        gusty_prio
            .auto_selected_badge
            .as_deref()
            .is_some_and(|b| b.starts_with("Priority: ")),
        "With SkilledAngler unlocked, Gusty Cliffside should auto-pick best Priority Fish, got {:?}",
        gusty_prio.auto_selected_badge
    );

    // 2. Hunting: Eclipse has Lv 70 Hunting, Lv 59 Strength, and owned traps in bank (loadout.trap = None).
    //    Hunting rankings MUST resolve unlocked Trapless / owned traps from bank, value Survey Findings
    //    at EV, and never return all 0s!
    let hunt_rows = runner
        .rank_skill_methods_for_profile_with_options(
            &profile,
            Some("MelvorBase:Hunting"),
            ObjectiveMetric::TrueNetGpPerHr,
            false,
            false,
            true,
            &token,
            |_| {},
        )
        .expect("hunting rankings succeed");
    let positive_hunt: Vec<_> = hunt_rows
        .iter()
        .filter(|r| r.true_net_gp_per_hr > 0.0)
        .collect();
    assert!(
        !positive_hunt.is_empty(),
        "Hunting rankings should produce positive GP/hr using player's unlocked Trapless & owned traps"
    );
    let top_hunt = positive_hunt[0];
    assert!(
        top_hunt.drops.len() >= 2,
        "Top Hunting animal `{}` should expose full drop pool, got {:?}",
        top_hunt.display_name,
        top_hunt.drops
    );
    assert!(
        top_hunt.auto_selected_badge.is_some(),
        "Hunting animal `{}` should badge chosen Trapless or owned Trap",
        top_hunt.display_name
    );

    // Verify openable container EV (SmallSurveyFindings, Geode, BirdNest) > raw sell price
    for cid in [
        "MelvorBase:SmallSurveyFindings",
        "MelvorBase:Geode",
        "MelvorBase:BirdNest",
    ] {
        if catalog.items.contains_key(cid) {
            let raw = mi2_sim::chain::item_sell_price_gp(&catalog, cid);
            let (ev, is_ev) = mi2_sim::chain::item_drop_value_gp(&catalog, cid);
            assert!(
                is_ev && ev > raw,
                "{cid} must be valued at opened EV ({ev} > raw {raw})"
            );
        }
    }

    // 3. Combat: Red Slime must display as "Red Slime", include full drop pool + active player buffs
    let mut combat_req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Combat(CombatTarget::Enemy("MelvorBase:RedSlime".to_string())),
    );
    combat_req.stage1_trials = 8;
    combat_req.stage2_trials = 16;
    let combat_rep = runner
        .run_chain_two_stage(&combat_req, &token, |_| {})
        .expect("Red Slime sim succeeds");
    assert_eq!(combat_rep.root.display_name, "Red Slime");
    assert!(
        !combat_rep.activity_drops.is_empty(),
        "Red Slime must populate activity_drops"
    );

    // 4. Profile global Keep List (`profile.keep_items`) + per-run override:
    let top_fish_drop = gusty
        .drops
        .iter()
        .find(|d| !d.is_currency && d.gp_per_hr > 0.0)
        .expect("Gusty Cliffside has at least one valuable non-currency drop");
    let mut keep_profile = profile.clone();
    keep_profile
        .keep_items
        .insert(top_fish_drop.item_id.clone());

    let mut base_req = ChainRequest::new(profile.clone(), gusty.target.clone());
    base_req.stage1_trials = 12;
    base_req.stage2_trials = 24;
    let base_rep = runner
        .run_chain_two_stage(&base_req, &token, |_| {})
        .expect("base Gusty Cliffside sim");
    assert_eq!(base_rep.root.display_name, "Gusty Cliffside");

    let mut kept_req = ChainRequest::new(keep_profile.clone(), gusty.target.clone());
    kept_req.stage1_trials = 12;
    kept_req.stage2_trials = 24;
    let kept_rep = runner
        .run_chain_two_stage(&kept_req, &token, |_| {})
        .expect("kept Gusty Cliffside sim");
    assert!(
        kept_rep.true_net_gp_per_hr < base_rep.true_net_gp_per_hr,
        "Global keep_items should reduce GP/hr: kept={} vs base={}",
        kept_rep.true_net_gp_per_hr,
        base_rep.true_net_gp_per_hr
    );
    let kept_entry = kept_rep
        .activity_drops
        .iter()
        .find(|d| d.item_id == top_fish_drop.item_id)
        .expect("kept drop still visible in activity_drops");
    assert!(kept_entry.kept && kept_entry.kept_globally && kept_entry.gp_per_hr == 0.0);

    // Per-run override (`keep_byproduct: Some(false)`) sells that drop even though it's kept globally!
    let mut sell_override_req = kept_req.clone();
    sell_override_req.node_overrides.insert(
        top_fish_drop.item_id.clone(),
        ChainNodeOverride {
            keep_byproduct: Some(false),
            ..ChainNodeOverride::default()
        },
    );
    let sell_ov_rep = runner
        .run_chain_two_stage(&sell_override_req, &token, |_| {})
        .expect("sell-override Gusty Cliffside sim");
    assert!(
        sell_ov_rep.true_net_gp_per_hr > kept_rep.true_net_gp_per_hr,
        "Per-run Sell override must restore GP/hr over global keep_items: {} vs {}",
        sell_ov_rep.true_net_gp_per_hr,
        kept_rep.true_net_gp_per_hr
    );

    // Print concise live-save audit summary for verification
    println!("\n=== LIVE ECLIPSE SAVE AUDIT ===");
    println!(
        "Gusty Cliffside (Rank 3, no Priority): {:.0} GP/hr | {} drops | buffs: {:?}",
        gusty.true_net_gp_per_hr,
        gusty.drops.len(),
        gusty
            .active_buffs
            .iter()
            .map(|b| format!("{}({})", b.category, b.sources.len()))
            .collect::<Vec<_>>()
    );
    println!(
        "Top Hunting (Use Bank): {} [{:?}] {:.0} GP/hr ({} drops, endless={})",
        top_hunt.display_name,
        top_hunt.auto_selected_badge,
        top_hunt.true_net_gp_per_hr,
        top_hunt.drops.len(),
        top_hunt.is_endless
    );
    println!(
        "Red Slime Combat: {:.0} GP/hr | {} drops",
        combat_rep.true_net_gp_per_hr,
        combat_rep.activity_drops.len()
    );
}

#[test]
fn test_wave2_deep_mc_best_owned_sacrificial_anvil_and_upgrade_roi() {
    let (Some(cache_path), Some(save_path)) = (
        std::env::var_os("MI2_TEST_CATALOG").map(std::path::PathBuf::from),
        std::env::var_os("MI2_TEST_PROFILE").map(std::path::PathBuf::from),
    ) else {
        eprintln!("Skipping live-save Wave 2 test (MI2_TEST_CATALOG/MI2_TEST_PROFILE not set)");
        return;
    };
    if !cache_path.exists() || !save_path.exists() {
        eprintln!("Skipping live-save Wave 2 test (cache or profile not present)");
        return;
    }

    let raw_json = std::fs::read_to_string(&cache_path).expect("read cached MelvorBase.json");
    let catalog = Arc::new(
        mi2_data::load_catalog_from_str(&raw_json, "MelvorBase", std::collections::HashMap::new())
            .expect("load live catalog"),
    );
    let save_json = std::fs::read_to_string(&save_path).expect("read real player profile");
    let profile: PlayerProfile = serde_json::from_str(&save_json).expect("parse player profile");

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();

    // 1. 1,152h (48 x 24h) Dynamic Pure MC + Best Owned on Fishing
    let t0 = std::time::Instant::now();
    let fish_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Fishing"),
            ObjectiveMetric::TrueNetGpPerHr,
            mi2_sim::runner::RankingSimOptions::default(),
            &token,
            |_| {},
        )
        .expect("deep 1,152h Fishing rankings succeed");
    let fish_elapsed = t0.elapsed();
    assert!(!fish_rows.is_empty());
    println!(
        "\n=== WAVE 2 LIVE AUDIT (1,152h Dynamic Pure MC + Best Owned) ===\nFishing ({} spots) in {:.2}s -> Top: {} [{:?}] {:.0} GP/hr",
        fish_rows.len(),
        fish_elapsed.as_secs_f64(),
        fish_rows[0].display_name,
        fish_rows[0].auto_selected_badge,
        fish_rows[0].true_net_gp_per_hr
    );

    // 2. Sacrificial Anvil auto-evaluated on Smithing (Eclipse unlocked IridanMajor1!)
    let smith_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Smithing"),
            ObjectiveMetric::TrueNetGpPerHr,
            mi2_sim::runner::RankingSimOptions {
                trials: 8,
                steady_state_hours: 4.0,
                ..mi2_sim::runner::RankingSimOptions::default()
            },
            &token,
            |_| {},
        )
        .expect("Smithing rankings succeed");
    assert!(!smith_rows.is_empty());
    let anvil_count = smith_rows
        .iter()
        .filter(|r| {
            r.auto_selected_badge
                .as_deref()
                .is_some_and(|b| b.contains("Sacrificial Anvil"))
        })
        .count();
    println!(
        "Smithing ({} recipes): {} won with Sacrificial Anvil | Top: {} [{:?}] {:.0} GP/hr",
        smith_rows.len(),
        anvil_count,
        smith_rows[0].display_name,
        smith_rows[0].auto_selected_badge,
        smith_rows[0].true_net_gp_per_hr
    );

    // 3. Next-Upgrade ROI Advisor on Gusty Cliffside
    let roi_t0 = std::time::Instant::now();
    let roi = runner
        .evaluate_upgrade_roi(
            &mi2_sim::runner::UpgradeRoiRequest {
                profile: profile.clone(),
                target: fish_rows[0].target.clone(),
                objective: ObjectiveMetric::TrueNetGpPerHr,
                use_bank_stock: true,
                include_unaffordable: true,
                max_results: 8,
                seed: 0x51A7_E571,
            },
            &token,
        )
        .expect("Upgrade ROI succeeds");
    println!(
        "Upgrade ROI on {} ({} candidates evaluated in {:.2}s): {} positive upgrades",
        roi.target_label,
        roi.candidates_evaluated,
        roi_t0.elapsed().as_secs_f64(),
        roi.entries.len()
    );
    for e in roi.entries.iter().take(4) {
        assert!(
            profile.shop_purchase_count(&e.upgrade_id) == 0
                || e.kind == mi2_sim::runner::UpgradeKind::ShopPurchase,
            "ROI entry must not suggest already-maxed upgrades"
        );
        println!(
            "  - {} [{:?}] cost={} | +{:.0} GP/hr | +{:.0} XP/hr | payback={:?}h | affordable={}",
            e.display_name,
            e.kind,
            e.cost_label,
            e.delta_gp_per_hr,
            e.delta_xp_per_hr,
            e.payback_hours,
            e.affordable_now
        );
    }
}

#[test]
fn live_hunting_no_bank_craft_ups_and_expanded_upgrade_roi() {
    let Some(catalog) = load_live_catalog() else {
        eprintln!(
            "skipping live_hunting_no_bank_craft_ups_and_expanded_upgrade_roi (Steam install not found)"
        );
        return;
    };
    let mut profile = PlayerProfile::default();
    skill_access::earn_skill_access(&mut profile);
    for sk in catalog.skills.keys() {
        profile.set_skill_level(sk, 80);
    }
    // Clear any Hunting trap in default loadout so we prove sub-node Hunting auto-resolution works!
    profile.skill_loadouts.remove("MelvorBase:Hunting");

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();

    // 1. Hunting rankings under No Bank with include_craft_ups = true must include BOTH raw
    //    Hunting animals AND downstream unlocked craft-up recipes (Cooking/Crafting/etc.), with
    //    multi-step `chain_steps` (accounting for gathering + crafting time) and `craft_up_options`!
    let rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Hunting"),
            ObjectiveMetric::TrueNetGpPerHr,
            mi2_sim::runner::RankingSimOptions {
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: true,
                trials: 8,
                steady_state_hours: 4.0,
                ..mi2_sim::runner::RankingSimOptions::default()
            },
            &token,
            |_| {},
        )
        .expect("Hunting + craft-up rankings succeed");

    let raw_hunting_count = rows
        .iter()
        .filter(|r| r.skill_id == "MelvorBase:Hunting")
        .count();
    let craft_up_count = rows
        .iter()
        .filter(|r| r.skill_id != "MelvorBase:Hunting" && r.chain_steps.len() > 1)
        .count();
    let annotated_raw_count = rows
        .iter()
        .filter(|r| !r.craft_up_options.is_empty())
        .count();

    assert!(
        raw_hunting_count > 0,
        "expected unlocked Hunting animals in Hunting rankings"
    );
    assert!(
        craft_up_count > 0,
        "expected downstream multi-step craft-up chains from Hunting drops under No Bank"
    );
    assert!(
        annotated_raw_count > 0,
        "expected raw Hunting rows to be annotated with craft_up_options stopping points"
    );
    for row in rows.iter().filter(|r| r.chain_steps.len() > 1) {
        let share_sum: f64 = row.chain_steps.iter().map(|s| s.time_share).sum();
        assert!(
            (share_sum - 1.0).abs() < 0.05,
            "chain_steps time_share should sum to ~1.0 (got {share_sum}) for {}",
            row.display_name
        );
    }

    // 1b. Single-skill XP ranking (Hunting + EffectiveTargetXpPerHr) must NEVER include cross-skill
    //     downstream craft-up recipes (e.g. Crafting traps) even if include_craft_ups == true!
    let xp_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Hunting"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            mi2_sim::runner::RankingSimOptions {
                use_bank_stock: true,
                optimize_owned_gear: false,
                include_craft_ups: true,
                trials: 8,
                steady_state_hours: 4.0,
                ..mi2_sim::runner::RankingSimOptions::default()
            },
            &token,
            |_| {},
        )
        .expect("Hunting XP rankings succeed");
    assert!(!xp_rows.is_empty(), "expected Hunting XP rows");
    assert!(
        xp_rows.iter().all(|r| r.skill_id == "MelvorBase:Hunting"),
        "Hunting EffectiveTargetXpPerHr must strictly contain MelvorBase:Hunting rows, found: {:?}",
        xp_rows
            .iter()
            .filter(|r| r.skill_id != "MelvorBase:Hunting")
            .map(|r| (&r.display_name, &r.skill_id))
            .collect::<Vec<_>>()
    );

    // 2. Expanded Upgrade ROI on a Thieving or Agility activity must evaluate non-Shop/Astrology
    //    upgrades (Agility Shortcuts/Techniques, Thieving Distractions/Heists, Gear, Mastery, Pets)!
    if let Some(course) = catalog
        .agility_courses
        .values()
        .find(|c| !c.paths.is_empty())
    {
        let agil_target = ChainTarget::SkillAction(SkillActionTarget::Agility {
            course_id: course.id.clone(),
            path_id: course.paths[0].clone(),
        });
        let roi = runner
            .evaluate_upgrade_roi(
                &mi2_sim::runner::UpgradeRoiRequest {
                    profile: profile.clone(),
                    target: agil_target,
                    objective: ObjectiveMetric::TrueNetGpPerHr,
                    use_bank_stock: false,
                    include_unaffordable: true,
                    max_results: 20,
                    seed: 0x51A7_E571,
                },
                &token,
            )
            .expect("Agility expanded ROI succeeds");
        assert!(
            roi.candidates_evaluated > 0,
            "expected expanded ROI candidates for Agility"
        );
    }
}

#[test]
fn test_live_save_two_stage_combat_rankings_speed_and_accuracy() {
    let (Some(cache_path), Some(save_path)) = (
        std::env::var_os("MI2_TEST_CATALOG").map(std::path::PathBuf::from),
        std::env::var_os("MI2_TEST_PROFILE").map(std::path::PathBuf::from),
    ) else {
        eprintln!(
            "Skipping live-save two-stage combat test (MI2_TEST_CATALOG/MI2_TEST_PROFILE not set)"
        );
        return;
    };
    if !cache_path.exists() || !save_path.exists() {
        eprintln!("Skipping live-save two-stage combat test (cache or profile not present)");
        return;
    }

    let raw_json = std::fs::read_to_string(&cache_path).expect("read cached MelvorBase.json");
    let catalog = Arc::new(
        mi2_data::load_catalog_from_str(&raw_json, "MelvorBase", std::collections::HashMap::new())
            .expect("load live catalog"),
    );
    let save_json = std::fs::read_to_string(&save_path).expect("read real player profile");
    let profile: PlayerProfile = serde_json::from_str(&save_json).expect("parse player profile");

    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let token = SimJobToken::new();

    let t0 = std::time::Instant::now();
    let combat_xp_rows = runner
        .rank_skill_methods_with_progress(
            &profile,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            mi2_sim::runner::RankingSimOptions {
                use_bank_stock: true,
                optimize_owned_gear: true,
                include_craft_ups: false,
                ..mi2_sim::runner::RankingSimOptions::default()
            },
            false,
            &token,
            |_| {},
            |_, _, _| {},
        )
        .expect("Combat XP rankings succeed");
    let xp_elapsed = t0.elapsed().as_secs_f64();

    let t1 = std::time::Instant::now();
    let combat_gp_rows = runner
        .rank_skill_methods_with_progress(
            &profile,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::TrueNetGpPerHr,
            mi2_sim::runner::RankingSimOptions {
                use_bank_stock: true,
                optimize_owned_gear: true,
                include_craft_ups: false,
                ..mi2_sim::runner::RankingSimOptions::default()
            },
            false,
            &token,
            |_| {},
            |_, _, _| {},
        )
        .expect("Combat GP rankings succeed");
    let gp_elapsed = t1.elapsed().as_secs_f64();

    for row in combat_xp_rows.iter().chain(&combat_gp_rows) {
        let combined: f64 = row.combat_xp_per_hr.values().sum();
        assert!(
            approx_eq(combined, row.total_combined_xp_per_hr, 1e-6),
            "{} has {combined} XP/hr across skills, expected {}",
            row.target_id,
            row.total_combined_xp_per_hr,
        );
    }

    let safe_xp: Vec<_> = combat_xp_rows
        .iter()
        .filter(|r| !r.lethal_oneshot_warning && r.death_probability <= 0.0001)
        .collect();
    let lethal_count = combat_xp_rows
        .iter()
        .filter(|r| r.lethal_oneshot_warning)
        .count();

    println!("\n=== TWO-STAGE ADAPTIVE COMBAT BENCHMARK (Live Save) ===");
    println!(
        "Combat XP/hr ({} targets, {} safe, {} lethal) in {:.2}s:",
        combat_xp_rows.len(),
        safe_xp.len(),
        lethal_count,
        xp_elapsed
    );
    for r in safe_xp.iter().take(5) {
        println!(
            "  - {} | {:.0} XP/hr | {:.0} GP/hr | {:.0} KPH | {:?}",
            r.display_name,
            r.effective_target_xp_per_hr,
            r.true_net_gp_per_hr,
            r.kills_per_hr.unwrap_or(0.0),
            r.auto_selected_badge
        );
    }
    println!(
        "Combat GP/hr ({} targets) in {:.2}s:",
        combat_gp_rows.len(),
        gp_elapsed
    );
    for r in combat_gp_rows
        .iter()
        .filter(|r| !r.lethal_oneshot_warning)
        .take(5)
    {
        println!(
            "  - {} | {:.0} GP/hr | {:.0} XP/hr | {:.0} KPH | {:?}",
            r.display_name,
            r.true_net_gp_per_hr,
            r.effective_target_xp_per_hr,
            r.kills_per_hr.unwrap_or(0.0),
            r.auto_selected_badge
        );
    }

    assert!(!combat_xp_rows.is_empty());
    assert!(!combat_gp_rows.is_empty());
}

#[test]
fn test_live_save_mastery_rush_next_unlock_optimizer() {
    let Ok(install) = mi2_pck::steam::detect_melvor_install(None) else {
        eprintln!("skipping test_live_save_mastery_rush_next_unlock_optimizer (Steam not found)");
        return;
    };
    let saves = mi2_save::discover_local_saves();
    let Some(first_save) = saves.first() else {
        eprintln!("skipping test_live_save_mastery_rush_next_unlock_optimizer (no local save)");
        return;
    };

    let tmp = tempfile::tempdir().expect("tempdir");
    let bundle = mi2_pck::extract_game_bundle(&install, tmp.path()).expect("extract");
    let catalog = Arc::new(mi2_data::load_catalog(&bundle).expect("load catalog"));
    let imported = mi2_save::import_save_file(&first_save.path, &catalog).expect("import save");
    let profile = imported.profile;
    assert!(
        !profile.mastery_guild_task_progress.is_empty(),
        "imported save must populate per-task mastery_guild_task_progress"
    );

    let token = mi2_sim::runner::SimJobToken::new();
    for skill_id in [
        "MelvorBase:Woodcutting",
        "MelvorBase:Mining",
        "MelvorBase:Hunting",
        "MelvorBase:Fishing",
        "MelvorBase:Smithing",
        "MelvorBase:Cooking",
    ] {
        let t0 = std::time::Instant::now();
        let req = mi2_sim::mastery::MasteryRushRequest {
            profile: profile.clone(),
            skill_id: skill_id.to_string(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        };
        let rep = mi2_sim::mastery::plan_mastery_rush(&catalog, &req, None, &token)
            .expect("mastery rush succeeds");
        let elapsed_ms = t0.elapsed().as_millis();
        println!(
            "\n=== MASTERY RUSH: {} ({elapsed_ms}ms) ===",
            rep.skill_name
        );
        println!(
            "Points: {}/{} ({:.1}%) | Completed: {}/{} | Next Rank: {:?} (need {} pts)",
            rep.earned_points,
            rep.total_points,
            rep.earned_percent,
            rep.completed_task_count,
            rep.total_task_count,
            rep.target_rank.as_ref().map(|r| &r.display_name),
            rep.points_needed
        );
        println!(
            "Optimal Plan: {} steps -> +{} pts in {:.2}h (reachable={})",
            rep.recommended_steps.len(),
            rep.rush_points_gained,
            rep.total_rush_hours,
            rep.can_reach_target
        );
        for (i, s) in rep.recommended_steps.iter().take(6).enumerate() {
            println!(
                "  {}. [{}] {} (+{} pts) via {} -> +{:.2}h (cumul {:.2}h, +{} pts)",
                i + 1,
                s.category_name,
                s.title,
                s.points,
                s.detail,
                s.incremental_hours,
                s.cumulative_hours,
                s.cumulative_points
            );
            assert_eq!(s.status, mi2_sim::mastery::MasteryTaskStatus::Ready);
            assert!(s.in_recommended_plan);
        }
        assert!(rep.total_points > 0);
        assert!(rep.has_saved_task_progress);
        if rep.points_needed > 0 && rep.can_reach_target {
            assert!(rep.rush_points_gained >= rep.points_needed);
            assert!(rep.total_rush_hours > 0.0);
        }
    }

    // Verify Priority Fish recommendations once Skilled Angler (Priority Fishing) is unlocked!
    let mut prio_profile = profile.clone();
    prio_profile
        .mastery_guild_ranks
        .entry("MelvorBase:Fishing".to_string())
        .or_default()
        .insert("MelvorBase:SkilledAngler".to_string());
    let fish_rep = mi2_sim::mastery::plan_mastery_rush(
        &catalog,
        &mi2_sim::mastery::MasteryRushRequest {
            profile: prio_profile,
            skill_id: "MelvorBase:Fishing".to_string(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &token,
    )
    .expect("fishing priority rush succeeds");
    println!(
        "\n=== FISHING WITH PRIORITY FISH UNLOCKED (Next Rank: {:?}, need {} pts) ===",
        fish_rep.target_rank.as_ref().map(|r| &r.display_name),
        fish_rep.points_needed
    );
    let mut prio_count = 0usize;
    for (i, s) in fish_rep.recommended_steps.iter().take(8).enumerate() {
        println!(
            "  {}. [{}] {} (+{} pts) | Priority: {:?} | {} -> +{:.2}h",
            i + 1,
            s.category_name,
            s.title,
            s.points,
            s.priority_fish_name,
            s.detail,
            s.incremental_hours
        );
        if s.priority_fish_name.is_some() {
            prio_count += 1;
        }
    }
    assert!(
        prio_count > 0,
        "when Skilled Angler is unlocked, Fishing Mastery Rush must recommend Priority Fish!"
    );

    // Verify dynamic mid-plan level-ups unlock new Mastery tasks!
    // Simulate a Lv 10 Woodcutting character needing Skilled Woodcutter (28 pts):
    // completing early tree tasks levels Woodcutting up and unlocks higher-tier trees mid-plan!
    let mut low_wc_profile = profile.clone();
    if let Some(wc) = low_wc_profile.skills.get_mut("MelvorBase:Woodcutting") {
        wc.level = 10;
        wc.xp = mi2_sim::skills::standard_xp_for_level(10);
    }
    low_wc_profile
        .mastery_guild_task_progress
        .remove("MelvorBase:Woodcutting");
    low_wc_profile
        .mastery_guild_ranks
        .remove("MelvorBase:Woodcutting");
    let dyn_rep = mi2_sim::mastery::plan_mastery_rush(
        &catalog,
        &mi2_sim::mastery::MasteryRushRequest {
            profile: low_wc_profile,
            skill_id: "MelvorBase:Woodcutting".to_string(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &token,
    )
    .expect("dynamic low-level woodcutting rush succeeds");
    println!(
        "\n=== DYNAMIC LEVEL-UP MASTERY RUSH: Lv {} -> Lv {} ({} mid-plan unlocks, {} steps, {:.2}h) ===",
        dyn_rep.starting_skill_level,
        dyn_rep.projected_skill_level,
        dyn_rep.mid_plan_unlocks_count,
        dyn_rep.recommended_steps.len(),
        dyn_rep.total_rush_hours
    );
    for (i, s) in dyn_rep.recommended_steps.iter().take(10).enumerate() {
        println!(
            "  {}. [{}] {} (+{} pts) | unlocked_at={:?} -> after_lv={:?} | +{:.2}h",
            i + 1,
            s.category_name,
            s.title,
            s.points,
            s.unlocked_at_level,
            s.level_after_step,
            s.incremental_hours
        );
    }
    assert!(
        dyn_rep.projected_skill_level > dyn_rep.starting_skill_level,
        "expected dynamic solver to project skill level-ups during mastery rush"
    );
    assert!(
        dyn_rep.mid_plan_unlocks_count > 0,
        "expected leveling up during early mastery tasks to unlock new tasks mid-plan"
    );
}

#[test]
fn test_analytical_drop_rates_align_with_game_data_and_monte_carlo() {
    let Ok(install) = mi2_pck::steam::detect_melvor_install(None) else {
        return;
    };
    let saves = mi2_save::discover_local_saves();
    let Some(first_save) = saves.first() else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let bundle = mi2_pck::extract_game_bundle(&install, tmp.path()).expect("extract");
    let catalog = mi2_data::load_catalog(&bundle).expect("load catalog");
    let imported =
        mi2_save::import_save_file(&first_save.path, &catalog).expect("import live save");
    let profile = imported.profile;
    let token = SimJobToken::new();

    // 1. Thieving Mastery Rush: check Citizen -> Lemon (`ThievingTask88`) and all Thieving rare drops!
    let thiev_rep = mi2_sim::mastery::plan_mastery_rush(
        &catalog,
        &mi2_sim::mastery::MasteryRushRequest {
            profile: profile.clone(),
            skill_id: "MelvorBase:Thieving".to_string(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &token,
    )
    .expect("thieving mastery rush succeeds");

    println!("\n=== THIEVING MASTERY RUSH AUDIT ===");
    println!(
        "Points: {}/{} | Next Rank: {:?} | Plan: {} steps in {:.2}h",
        thiev_rep.earned_points,
        thiev_rep.total_points,
        thiev_rep.target_rank.as_ref().map(|r| &r.display_name),
        thiev_rep.recommended_steps.len(),
        thiev_rep.total_rush_hours
    );
    for (i, s) in thiev_rep.recommended_steps.iter().take(10).enumerate() {
        println!(
            "  {}. [{}] {} (+{} pts) | {} -> +{:.2}h",
            i + 1,
            s.category_name,
            s.title,
            s.points,
            s.detail,
            s.incremental_hours
        );
    }

    let lemon_task = thiev_rep
        .all_tasks
        .iter()
        .find(|t| t.task_id == "MelvorBase:ThievingTask88")
        .expect("ThievingTask88 (Obtain 1 Lemon) must exist");
    println!(
        "\nLemon Task (ThievingTask88): status={:?} | rate={:.6}/hr | est={:.2}h | detail={}",
        lemon_task.status,
        lemon_task.progress_per_hour,
        lemon_task.estimated_hours,
        lemon_task.detail
    );

    // Cross-check Citizen -> Lemon with a 25,000-hour direct Monte Carlo simulation!
    let thiev_loadout = profile.loadout_for_skill("MelvorBase:Thieving");
    let mut rng = rand_xoshiro::Xoshiro256PlusPlus::seed_from_u64(0x1337_C0DE);
    let mc_cfg = mi2_sim::skills::SkillSimConfig {
        stop_condition: mi2_sim::skills::StopCondition::DurationHours(25_000.0),
        progression_mode: mi2_sim::skills::ProgressionMode::FrozenSnapshot,
        max_duration_hours: 25_001.0,
        enforce_ingredient_stock: false,
        stop_on_death: true,
        time_weather: Some(profile.time_weather.clone()),
        ..mi2_sim::skills::SkillSimConfig::default()
    };
    let mc_res = mi2_sim::skills::simulate_skill_trial(
        &catalog,
        &profile,
        &thiev_loadout,
        &SkillActionTarget::Thieving {
            recipe_id: "MelvorBase:Citizen".to_string(),
        },
        &mc_cfg,
        &mut rng,
    );
    let mc_lemon_hr = mc_res.total_produced("MelvorBase:Lemon") as f64 / mc_res.elapsed_hours;
    let mc_ring_hr =
        mc_res.total_produced("MelvorBase:SilverTopazRing") as f64 / mc_res.elapsed_hours;
    let mc_succ_hr = mc_res.actions_completed as f64 / mc_res.elapsed_hours;
    println!(
        "25,000h MC Citizen: succ/hr={:.1} | Lemon={:.5}/hr ({:.2}h each) | SilverTopazRing={:.3}/hr",
        mc_succ_hr,
        mc_lemon_hr,
        1.0 / mc_lemon_hr.max(1e-9),
        mc_ring_hr
    );
    assert!(
        lemon_task.estimated_hours > 3.0 && lemon_task.estimated_hours < 20.0,
        "Lemon task ETA must reflect ~1/8,696 rare drop (~5-12h), NOT 1h! Got {:.2}h ({:.5}/hr)",
        lemon_task.estimated_hours,
        lemon_task.progress_per_hour
    );
    if lemon_task.detail.contains("Citizen") {
        let rel_err = (lemon_task.progress_per_hour - mc_lemon_hr).abs() / mc_lemon_hr.max(1e-9);
        assert!(
            rel_err < 0.06,
            "Analytical Citizen->Lemon rate ({:.6}/hr) must match 25,000h MC ({:.6}/hr) within 6%, got {:.1}%",
            lemon_task.progress_per_hour,
            mc_lemon_hr,
            rel_err * 100.0
        );
    }

    // 2. Check ALL Thieving ItemStatistic tasks — no unlocked rare item should be falsely Locked or quantized to 1.0/hr!
    let mut thiev_rare_items: Vec<_> = thiev_rep
        .all_tasks
        .iter()
        .filter(|t| t.title.starts_with("Obtain "))
        .collect();
    thiev_rare_items.sort_by(|a, b| a.estimated_hours.total_cmp(&b.estimated_hours));
    println!("\nSample Thieving 'Obtain' tasks (analytical):");
    for t in thiev_rare_items.iter().take(12) {
        println!(
            "  {} [{:?}]: {:.4}/hr ({:.2}h) -> {}",
            t.title, t.status, t.progress_per_hour, t.estimated_hours, t.detail
        );
    }

    // 3. Check Fishing, Woodcutting, Mining, Astrology, Prayer (CombatItemGained!)
    for (sk, label) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Fishing", "Fishing"),
        ("MelvorBase:Mining", "Mining"),
        ("MelvorBase:Astrology", "Astrology"),
        ("MelvorBase:Prayer", "Prayer/Combat"),
    ] {
        let rep = mi2_sim::mastery::plan_mastery_rush(
            &catalog,
            &mi2_sim::mastery::MasteryRushRequest {
                profile: profile.clone(),
                skill_id: sk.to_string(),
                target_rank_id: None,
                use_bank_stock: true,
                include_locked: true,
                min_thieving_success_chance: None,
            },
            None,
            &token,
        )
        .expect("mastery rush succeeds");
        let ready_obtain: Vec<_> = rep
            .all_tasks
            .iter()
            .filter(|t| {
                t.status == mi2_sim::mastery::MasteryTaskStatus::Ready
                    && (t.title.starts_with("Obtain ")
                        || t.title.starts_with("Observe ")
                        || t.title.contains("Damage")
                        || t.title.contains("Event")
                        || t.title.contains("damage")
                        || t.title.contains("Instant")
                        || t.title.contains("Early"))
            })
            .collect();
        println!(
            "\n=== {} AUDIT: {} ready obtain/damage/event tasks ===",
            label,
            ready_obtain.len()
        );
        for t in ready_obtain.iter().take(8) {
            println!(
                "  {} -> {:.4}/hr ({:.2}h) | {}",
                t.title, t.progress_per_hour, t.estimated_hours, t.detail
            );
        }
    }
}

#[test]
fn test_live_save_thieving_filter_and_quest_progression_planner() {
    let Ok(install) = mi2_pck::steam::detect_melvor_install(None) else {
        return;
    };
    let saves = mi2_save::discover_local_saves();
    let Some(first_save) = saves.first() else {
        return;
    };
    let tmp = tempfile::tempdir().expect("tempdir");
    let bundle = mi2_pck::extract_game_bundle(&install, tmp.path()).expect("extract");
    let catalog = mi2_data::load_catalog(&bundle).expect("load catalog");
    let imported = mi2_save::import_save_file(&first_save.path, &catalog).expect("import save");
    let profile = imported.profile;
    let token = SimJobToken::new();

    // 1. Test Thieving min_success_chance filter (95%) + stealth/food/gear advisory
    let rep_95 = mi2_sim::mastery::plan_mastery_rush(
        &catalog,
        &mi2_sim::mastery::MasteryRushRequest {
            profile: profile.clone(),
            skill_id: "MelvorBase:Thieving".to_string(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: Some(0.95),
        },
        None,
        &token,
    )
    .expect("thieving rush with 95% min succeeds");

    println!("\n=== THIEVING MIN-SUCCESS 95% FILTER ===");
    for s in rep_95.recommended_steps.iter().take(6) {
        if let Some(adv) = &s.thieving_advisory {
            assert!(
                adv.success_chance + 1e-6 >= 0.95,
                "Recommended step {} has success {:.1}% < 95%!",
                s.title,
                adv.success_chance * 100.0
            );
            println!(
                "  READY: {} | {} | suggestions={}",
                s.title,
                adv.summary_badge,
                adv.suggestions.len()
            );
        }
    }
    let blocked_by_stealth: Vec<_> = rep_95
        .all_tasks
        .iter()
        .filter(|t| {
            t.status == mi2_sim::mastery::MasteryTaskStatus::Locked
                && t.thieving_advisory
                    .as_ref()
                    .is_some_and(|a| !a.meets_threshold)
        })
        .collect();
    println!(
        "Blocked by <95% min success threshold: {} tasks",
        blocked_by_stealth.len()
    );
    for t in blocked_by_stealth.iter().take(4) {
        let adv = t.thieving_advisory.as_ref().unwrap();
        println!(
            "  BLOCKED: {} | {} | top suggestions: {:?}",
            t.title,
            adv.summary_badge,
            adv.suggestions
                .iter()
                .take(3)
                .map(|s| format!("{} [{}]", s.display_name, s.status_label))
                .collect::<Vec<_>>()
        );
    }

    // 2. Test Quest Progression Planner on live save
    let t0 = std::time::Instant::now();
    let qrep = mi2_sim::quests::plan_quest_progression(
        &catalog,
        &mi2_sim::quests::QuestProgressionRequest {
            profile: profile.clone(),
            use_bank_stock: true,
            min_thieving_success_chance: Some(0.85),
        },
        &token,
    )
    .expect("quest progression plan succeeds");
    println!(
        "\n=== QUEST PROGRESSION PLANNER ({}ms) ===",
        t0.elapsed().as_millis()
    );
    println!(
        "Total: {} | Completed: {} | InProgress: {} | Available: {} | Next: {:?}",
        qrep.total_quests,
        qrep.completed_quests,
        qrep.in_progress_quests,
        qrep.available_quests,
        qrep.next_recommended_quest_id
    );
    assert!(
        qrep.total_quests >= 17,
        "expected all 17 live Act 1 & Act 2 main quests, got {}",
        qrep.total_quests
    );
    for q in &qrep.quests {
        println!(
            "  [{:?}] {} ({}) | step {}/{} | skills={} | combat={} | thiev={} | prep={:.1}h exec={:.1}h",
            q.status,
            q.display_name,
            q.category_name,
            q.current_step_index,
            q.total_steps,
            q.skill_requirements.len(),
            q.combat_advisories.len(),
            q.thieving_advisories.len(),
            q.skill_prep_hours,
            q.execution_hours
        );
    }
}
