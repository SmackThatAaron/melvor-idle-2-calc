use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    AttackStance, ChanceItemQty, CombatArea, ComponentModifier, CookingRecipe, CostBundle,
    Currency, CurrencyQty, DamageExperienceGain, DropPool, Enemy, FarmingCategory, FarmingPlot,
    FarmingRecipe, FishingRecipe, FoodCapability, GameCatalog, Item, ItemCapabilities, ItemQty,
    MasteryGuildCategory, MasteryGuildRank, MasteryGuildTask, ModifierBundle, Quest, QuestRewards,
    QuestStep, QuestStepTask, QuestVisualRequirements, ShopProvides, ShopPurchase, Skill, StatKey,
    ThievingLocation, ThievingRecipe, WeaponType, WeightedItemDrop, WoodcuttingRecipe,
};
use mi2_sim::planner::guide::lp::{LpOverlay, solve_macro_lp};
use mi2_sim::planner::guide::matrix::{ActivityColumn, ActivityKind, ActivityMatrix};
use mi2_sim::planner::guide::plan_guide;
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::runner::{SimJobToken, SimRunner};
use serde_json::json;

const GOLD: &str = "MelvorBase:GoldPieces";
const ATTACK: &str = "MelvorBase:Attack";
const COOKING: &str = "MelvorBase:Cooking";
const FARMING: &str = "MelvorBase:Farming";
const FISHING: &str = "MelvorBase:Fishing";
const HITPOINTS: &str = "MelvorBase:Hitpoints";
const MINING: &str = "MelvorBase:Mining";
const THIEVING: &str = "MelvorBase:Thieving";
const WOODCUTTING: &str = "MelvorBase:Woodcutting";

fn level_req(skill: &str, level: u32) -> Requirement {
    Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: skill.into(),
            level,
        },
    }
}

fn mk_skill(id: &str, name: &str, is_combat: bool) -> Skill {
    Skill {
        id: id.into(),
        display_name: name.into(),
        icon: String::new(),
        category: None,
        is_combat,
        requirements: vec![],
    }
}

fn mk_item(id: &str, name: &str, sell_gp: i64) -> Item {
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

fn mk_food_item(id: &str, name: &str, heal: i64) -> Item {
    let mut item = mk_item(id, name, 1);
    item.capabilities.food = Some(FoodCapability {
        base_healing: heal,
        bonuses: None,
        bonuses_component: None,
    });
    item
}

fn mk_currency(id: &str, name: &str) -> Currency {
    Currency {
        id: id.into(),
        display_name: name.into(),
        display_name_short: name.into(),
        icon: String::new(),
        display_priority: 0,
    }
}

// =========================================================================
// P2 #1: buy_plot preserves pre-existing legacy `unlocked_farming_plots`
// across `sync_unlock_mirrors()` so dual-category Farming tasks stay usable.
// =========================================================================
#[test]
fn w6_01_farming_buy_plot_preserves_legacy_unlocked_plot_for_second_category() {
    let mut catalog = GameCatalog::default();
    catalog
        .skills
        .insert(FARMING.into(), mk_skill(FARMING, "Farming", false));
    catalog
        .currencies
        .insert(GOLD.into(), mk_currency(GOLD, "GP"));
    for (id, name) in [
        ("test:SeedA", "Seed A"),
        ("test:CropA", "Crop A"),
        ("test:SeedB", "Seed B"),
        ("test:CropB", "Crop B"),
    ] {
        catalog.items.insert(id.into(), mk_item(id, name, 1));
    }
    for (cid, name) in [("cat:Allotment", "Allotment"), ("cat:Herb", "Herb")] {
        catalog.farming_categories.insert(
            cid.into(),
            FarmingCategory {
                id: cid.into(),
                display_name: name.into(),
                icon: String::new(),
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                can_water: false,
                can_compost: false,
                attracts_disease: false,
                attracts_pests: false,
                watering_modifier_template: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    catalog.farming_plots.insert(
        "plot:LegacyAllotment".into(),
        FarmingPlot {
            id: "plot:LegacyAllotment".into(),
            display_name: "Legacy Allotment".into(),
            category: "cat:Allotment".into(),
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 50_000,
                }],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_plots.insert(
        "plot:Herb1".into(),
        FarmingPlot {
            id: "plot:Herb1".into(),
            display_name: "Herb Plot 1".into(),
            category: "cat:Herb".into(),
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 20,
                }],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_recipes.insert(
        "farm:CropA".into(),
        FarmingRecipe {
            id: "farm:CropA".into(),
            display_name: "Crop A".into(),
            icon: String::new(),
            category: "cat:Allotment".into(),
            base_experience: 10.0,
            base_interval: 600_000.0,
            product: ItemQty {
                item_id: "test:CropA".into(),
                quantity: 2,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:SeedA".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: Some(false),
            can_compost: Some(false),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_recipes.insert(
        "farm:CropB".into(),
        FarmingRecipe {
            id: "farm:CropB".into(),
            display_name: "Crop B".into(),
            icon: String::new(),
            category: "cat:Herb".into(),
            base_experience: 10.0,
            base_interval: 600_000.0,
            product: ItemQty {
                item_id: "test:CropB".into(),
                quantity: 2,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:SeedB".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: Some(false),
            can_compost: Some(false),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.mastery_guild_categories.insert(
        "cat:Novice".into(),
        MasteryGuildCategory {
            id: "cat:Novice".into(),
            display_name: "Novice".into(),
            icon: String::new(),
            base_points: 100,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    for (tid, recipe) in [("task:CropA", "farm:CropA"), ("task:CropB", "farm:CropB")] {
        catalog.mastery_guild_tasks.insert(
            tid.into(),
            MasteryGuildTask {
                id: tid.into(),
                skill_id: Some(FARMING.into()),
                category: "cat:Novice".into(),
                custom_description: Some(format!("Harvest {recipe}")),
                goal: Some(json!({
                    "Type": "MelvorBase:FarmingHarvestRecipe",
                    "Data": { "Recipe": recipe, "MaxProgress": 2 }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
    }
    catalog.mastery_guild_ranks.insert(
        "rank:Farm1".into(),
        MasteryGuildRank {
            id: "rank:Farm1".into(),
            display_name: "Farm Rank 1".into(),
            skill_id: Some(FARMING.into()),
            point_percent_required: 1.0,
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    // Profile has ONLY legacy `unlocked_farming_plots` set (canonical `farming.unlocked_plots` empty)
    // and only 50 GP — enough to buy `plot:Herb1` (20 GP), nowhere near enough to re-buy `plot:LegacyAllotment` (50,000 GP).
    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Continuous,
        ..Default::default()
    };
    profile.set_skill_level(FARMING, 1);
    profile.owned_pool.set_currency(GOLD, 50);
    profile.owned_pool.set_bank_quantity("test:SeedA", 10);
    profile.owned_pool.set_bank_quantity("test:SeedB", 10);
    profile
        .unlocked_farming_plots
        .insert("plot:LegacyAllotment".into());
    assert!(profile.farming.unlocked_plots.is_empty());

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let report = plan_route(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Mastery {
                skill_id: FARMING.into(),
                rank_id: Some("rank:Farm1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .expect("farming mastery rank route must succeed without dropping legacy plot");

    let route = report
        .fastest
        .unwrap_or_else(|| panic!("fastest route missing, rejected: {:?}", report.rejected));
    assert!(
        route
            .steps
            .iter()
            .any(|s| s.step.activity_id == "farming_plot:plot:Herb1"),
        "route must unlock Herb1 plot"
    );
    assert!(
        !route
            .steps
            .iter()
            .any(|s| s.step.activity_id == "farming_plot:plot:LegacyAllotment"),
        "must never drop and re-buy pre-existing legacy plot"
    );
}

// =========================================================================
// P2 #2: unlock_guild_activity checks shop/quest gates before Op::Rations
// and preserves an already-equipped, stocked higher-healing food.
// =========================================================================
#[test]
fn w6_02_guild_mastery_unlocks_shop_gate_before_rations_without_downgrading_food() {
    let mut catalog = GameCatalog::default();
    for (id, name, combat) in [
        (ATTACK, "Attack", true),
        (HITPOINTS, "Hitpoints", true),
        (COOKING, "Cooking", false),
        (FISHING, "Fishing", false),
    ] {
        catalog.skills.insert(id.into(), mk_skill(id, name, combat));
    }
    catalog
        .currencies
        .insert(GOLD.into(), mk_currency(GOLD, "GP"));
    catalog.attack_stances.insert(
        "MelvorBase:Attack".into(),
        AttackStance {
            id: "MelvorBase:Attack".into(),
            display_name: "Attack".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            evasion_stat: "MelvorBase:CrushDefenceBonus".into(),
            accuracy_stat: "MelvorBase:CrushAttackBonus".into(),
            bonuses: None,
            experience_gain: vec![DamageExperienceGain {
                skill_id: ATTACK.into(),
                experience_per_damage: 0.4,
            }],
        },
    );
    catalog.weapon_types.insert(
        "MelvorBase:Melee".into(),
        WeaponType {
            id: "MelvorBase:Melee".into(),
            display_name: "Unarmed".into(),
            stances: vec!["MelvorBase:Attack".into()],
        },
    );
    catalog.items.insert(
        "test:RawShrimp".into(),
        mk_item("test:RawShrimp", "Raw Shrimp", 1),
    );
    catalog.items.insert(
        "test:Shrimp".into(),
        mk_food_item("test:Shrimp", "Shrimp", 30),
    );
    catalog.items.insert(
        "test:Lobster".into(),
        mk_food_item("test:Lobster", "Lobster", 200),
    );
    catalog.fishing_recipes.insert(
        "fish:Shrimp".into(),
        FishingRecipe {
            id: "fish:Shrimp".into(),
            display_name: "Shrimp Spot".into(),
            icon: String::new(),
            location: "loc:Pond".into(),
            subcategory: None,
            base_experience: 10.0,
            base_min_interval: 1_000.0,
            base_max_interval: 1_000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![WeightedItemDrop {
                item_id: "test:RawShrimp".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 100.0,
            }],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.cooking_recipes.insert(
        "cook:Shrimp".into(),
        CookingRecipe {
            id: "cook:Shrimp".into(),
            display_name: "Shrimp".into(),
            icon: String::new(),
            category: Some("MelvorBase:BasicRecipes".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            difficulty: 0.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:RawShrimp".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "test:Shrimp".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.shop_purchases.insert(
        "shop:ArenaPass".into(),
        ShopPurchase {
            id: "shop:ArenaPass".into(),
            display_name: "Arena Pass".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides::default(),
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 50,
                }],
            },
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.enemies.insert(
        "test:VaultGuard".into(),
        Enemy {
            id: "test:VaultGuard".into(),
            display_name: "Vault Guard".into(),
            icon: String::new(),
            levels: BTreeMap::from([(HITPOINTS.into(), 3), (ATTACK.into(), 1)]),
            stats: Default::default(),
            damage_type: None,
            element: None,
            stances: vec![],
            drops: DropPool::default(),
            attacks: vec![],
            passives: vec![],
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ShopPurchase {
                    purchase_id: "shop:ArenaPass".into(),
                    amount: 1,
                },
            }],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    catalog.combat_areas.insert(
        "area:Arena".into(),
        CombatArea {
            id: "area:Arena".into(),
            display_name: "Arena".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["test:VaultGuard".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.mastery_guild_categories.insert(
        "cat:Novice".into(),
        MasteryGuildCategory {
            id: "cat:Novice".into(),
            display_name: "Novice".into(),
            icon: String::new(),
            base_points: 100,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.mastery_guild_tasks.insert(
        "task:VaultGuard".into(),
        MasteryGuildTask {
            id: "task:VaultGuard".into(),
            skill_id: Some(ATTACK.into()),
            category: "cat:Novice".into(),
            custom_description: Some("Defeat Vault Guard".into()),
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": { "Enemy": "test:VaultGuard", "MaxProgress": 3 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    catalog.mastery_guild_ranks.insert(
        "rank:Atk1".into(),
        MasteryGuildRank {
            id: "rank:Atk1".into(),
            display_name: "Attack Rank 1".into(),
            skill_id: Some(ATTACK.into()),
            point_percent_required: 1.0,
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Continuous,
        ..Default::default()
    };
    profile.set_skill_level(ATTACK, 15);
    profile.set_skill_level(HITPOINTS, 20);
    profile.set_skill_level(COOKING, 1);
    profile.set_skill_level(FISHING, 1);
    profile.set_shop_purchase("MelvorBase:AutoEatTier1", 1);
    profile.owned_pool.set_currency(GOLD, 200);
    profile.owned_pool.set_bank_quantity("test:Lobster", 100);
    profile.skill_loadouts.insert(
        "MelvorBase:Combat".into(),
        SkillLoadout {
            attack_stance: Some("MelvorBase:Attack".into()),
            food: Some(ConsumableSlotConfig::new(
                "test:Lobster",
                DepletionMode::Deplete,
            )),
            ..Default::default()
        },
    );

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let report = plan_route(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Mastery {
                skill_id: ATTACK.into(),
                rank_id: Some("rank:Atk1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .expect("combat mastery rank succeeds");
    let route = report
        .fastest
        .unwrap_or_else(|| panic!("fastest route missing, rejected: {:?}", report.rejected));

    assert!(
        route
            .steps
            .iter()
            .any(|s| s.step.activity_id.contains("shop:ArenaPass")
                || s.step.label.contains("Arena Pass")),
        "must buy shop:ArenaPass gate, steps: {:?}",
        route
            .steps
            .iter()
            .map(|s| (&s.step.activity_id, &s.step.label))
            .collect::<Vec<_>>()
    );
    assert!(
        !route.steps.iter().any(|s| {
            s.step.skill_id == COOKING
                || s.step.skill_id == FISHING
                || s.step.outputs.contains_key("test:Shrimp")
        }),
        "must not cook/equip weaker renewable Shrimp when stocked Lobster is already equipped: {:?}",
        route
            .steps
            .iter()
            .map(|s| (&s.step.activity_id, &s.step.label))
            .collect::<Vec<_>>()
    );
}

// =========================================================================
// P2 #4: LP surplus sale preserves exact exchange rate when raw_ratio > 1e12
// or raw_ratio < 1e-12 (no independent clamp(1e-6, 1e6) distortion).
// =========================================================================
#[test]
fn w6_04_lp_preserves_exact_sell_exchange_rate_for_extreme_raw_ratios() {
    // Case A: raw_ratio > 1e12 (price=1e13, item_scale=1e6, gold_scale=1e6 -> raw_ratio=1e13).
    // Need 1e13 GP -> must sell EXACTLY 1.0 RareGem (not 10.0 as clamped 1e6/1e-6=1e12 produced!).
    let mut high_matrix = ActivityMatrix {
        active_schedule_efficiency: 1.0,
        use_bank_stock: false,
        allow_sell_surplus: true,
        ..Default::default()
    };
    high_matrix
        .item_sell_prices_gp
        .insert("RareGem".into(), 1e13);
    high_matrix.columns.push(ActivityColumn {
        id: "mine_gems".into(),
        label: "Mine Gems".into(),
        kind: ActivityKind::Active,
        // 1e7 items/hr -> item_scale = clamp_scale(1e7 / 10) = 1e6.
        outputs_per_unit: BTreeMap::from([("RareGem".into(), 1e7)]),
        ..Default::default()
    });
    let high_overlay = LpOverlay {
        // 1e13 GP cost -> gold_scale = clamp_scale(1e13 / 10) = 1e6 -> raw_ratio = 1e13.
        extra_currency_costs: BTreeMap::from([(GOLD.into(), 1e13)]),
        ..Default::default()
    };
    let high_sol =
        solve_macro_lp(&high_matrix, &high_overlay, false).expect("extreme high-ratio LP solves");
    assert!(!high_sol.had_deficit);
    let gems_sold = high_sol
        .surplus_sales
        .get("RareGem")
        .copied()
        .unwrap_or(0.0);
    assert!(
        (gems_sold - 1.0).abs() < 1e-3,
        "must sell exact 1.0 RareGem for 1e13 GP at price 1e13 (raw_ratio=1e13), got {gems_sold}"
    );

    // Case B: raw_ratio < 1e-12 (price=1e-7, item_scale=1.0, gold_scale=1e6 -> raw_ratio=1e-13).
    // Must NOT clamp gp_coeff up to 1e-6 and fabricate 10x free GP per Junk item!
    let mut low_matrix = ActivityMatrix {
        active_schedule_efficiency: 1.0,
        use_bank_stock: false,
        allow_sell_surplus: true,
        ..Default::default()
    };
    low_matrix.item_sell_prices_gp.insert("Dust".into(), 1e-7);
    low_matrix.columns.push(ActivityColumn {
        id: "gather_dust".into(),
        label: "Gather Dust".into(),
        kind: ActivityKind::Active,
        outputs_per_unit: BTreeMap::from([("Dust".into(), 10.0)]),
        ..Default::default()
    });
    low_matrix.columns.push(ActivityColumn {
        id: "honest_gp".into(),
        label: "Honest GP".into(),
        kind: ActivityKind::Active,
        currency_net_per_unit: BTreeMap::from([(GOLD.into(), 1e6)]),
        ..Default::default()
    });
    let low_overlay = LpOverlay {
        extra_currency_costs: BTreeMap::from([(GOLD.into(), 1e7)]),
        ..Default::default()
    };
    let low_sol =
        solve_macro_lp(&low_matrix, &low_overlay, false).expect("extreme low-ratio LP solves");
    assert!(!low_sol.had_deficit);
    let honest_h = low_sol
        .column_allocations
        .iter()
        .find(|(idx, _)| *idx == 1)
        .map(|(_, h)| *h)
        .unwrap_or(0.0);
    assert!(
        (honest_h - 10.0).abs() < 1e-2,
        "LP must earn 1e7 GP honestly in 10h instead of fabricating GP from Dust, got {honest_h}h"
    );
    let dust_sold = low_sol.surplus_sales.get("Dust").copied().unwrap_or(0.0);
    assert!(
        dust_sold < 1e-3,
        "must not sell worthless Dust with fabricated GP rate, got {dust_sold}"
    );
}

// =========================================================================
// P2 #5: Quest GP alias canonicalization end-to-end in plan_guide.
// =========================================================================
#[test]
fn w6_05_guide_canonicalizes_quest_gp_alias_costs_and_rewards() {
    let mut catalog = GameCatalog::default();
    catalog.skills.insert(
        WOODCUTTING.into(),
        mk_skill(WOODCUTTING, "Woodcutting", false),
    );
    catalog
        .currencies
        .insert(GOLD.into(), mk_currency(GOLD, "GP"));
    catalog
        .items
        .insert("test:Log".into(), mk_item("test:Log", "Log", 1));
    catalog.woodcutting_recipes.insert(
        "test:Tree".into(),
        WoodcuttingRecipe {
            id: "test:Tree".into(),
            display_name: "Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 10_000.0,
            product: ItemQty {
                item_id: "test:Log".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.shop_purchases.insert(
        "shop:FastAxe".into(),
        ShopPurchase {
            id: "shop:FastAxe".into(),
            display_name: "Fast Axe".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: vec![],
                currencies: vec![],
                bonuses: Some(ModifierBundle {
                    global: vec![],
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:WoodcuttingAction".into(),
                            name: "FlatInterval".into(),
                        },
                        value: -6_000.0,
                        local_context: None,
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    combat_effect: vec![],
                }),
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 500,
                }],
            },
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.quests.insert(
        "quest:Bounty".into(),
        Quest {
            id: "quest:Bounty".into(),
            display_name: "Bounty".into(),
            description: None,
            category: None,
            step_count: 1,
            ignore_completion: false,
            steps: vec![QuestStep {
                id: "s0".into(),
                description: None,
                completed_description: None,
                tasks: vec![QuestStepTask {
                    id: "t0".into(),
                    goals: vec![],
                    condition_goals: vec![],
                    cost_items: vec![],
                    cost_currencies: vec![CurrencyQty {
                        currency_id: "MelvorBase:GP".into(),
                        quantity: 10,
                    }],
                }],
            }],
            visual_required: QuestVisualRequirements::default(),
            visual_recommended: QuestVisualRequirements::default(),
            requirements: vec![],
            display_requirements: vec![],
            rewards: QuestRewards {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GP".into(),
                    quantity: 600,
                }],
                custom_rewards: None,
            },
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(WOODCUTTING, 1);
    profile.owned_pool.set_currency(GOLD, 10);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let report = plan_guide(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Guide {
                targets: BTreeMap::from([(WOODCUTTING.into(), 12)]),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus: true,
                use_bank_stock: true,
            },
            max_upgrades: 3,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
        &SimJobToken::new(),
    )
    .expect("guide with GP-alias quest succeeds");
    assert!(report.fastest.is_some());
}

// =========================================================================
// P2 #6: Guide food unlock skips unobtainable low-HP food and equips
// obtainable higher-HP food on a fresh Thieving save.
// =========================================================================
#[test]
fn w6_06_guide_food_discovery_skips_unobtainable_and_equips_best_obtainable_food() {
    let mut catalog = GameCatalog::default();
    for (id, name, combat) in [
        (THIEVING, "Thieving", false),
        (COOKING, "Cooking", false),
        (HITPOINTS, "Hitpoints", true),
    ] {
        catalog.skills.insert(id.into(), mk_skill(id, name, combat));
    }
    catalog
        .currencies
        .insert(GOLD.into(), mk_currency(GOLD, "GP"));
    // Unobtainable 1-HP food (would sort first under old `a.1.cmp(&b.1)` and abort discovery!).
    catalog.items.insert(
        "test:UnobtainableCrumb".into(),
        mk_food_item("test:UnobtainableCrumb", "Unobtainable Crumb", 1),
    );
    catalog.items.insert(
        "test:Shrimp".into(),
        mk_food_item("test:Shrimp", "Shrimp", 30),
    );
    catalog.items.insert(
        "test:Pie".into(),
        mk_food_item("test:Pie", "Apple Pie", 120),
    );
    for (rid, prod) in [("cook:Shrimp", "test:Shrimp"), ("cook:Pie", "test:Pie")] {
        catalog.cooking_recipes.insert(
            rid.into(),
            CookingRecipe {
                id: rid.into(),
                display_name: rid.into(),
                icon: String::new(),
                category: Some("MelvorBase:BasicRecipes".into()),
                subcategory: None,
                base_experience: 10.0,
                base_interval: 2_000.0,
                difficulty: 0.0,
                ingredients: CostBundle::default(),
                products: vec![ChanceItemQty {
                    item_id: prod.into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    catalog.thieving_locations.insert(
        "loc:Market".into(),
        ThievingLocation {
            id: "loc:Market".into(),
            display_name: "Market".into(),
            icon: String::new(),
            available_distractions: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.thieving_recipes.insert(
        "thief:Merchant".into(),
        ThievingRecipe {
            id: "thief:Merchant".into(),
            display_name: "Merchant".into(),
            icon: String::new(),
            category: "loc:Market".into(),
            recipe_type: None,
            base_experience: 25.0,
            base_interval: 3_000.0,
            stages: 1,
            damage: 25,
            perception: 30.0,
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
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(THIEVING, 1);
    profile.set_skill_level(COOKING, 1);
    profile.set_skill_level(HITPOINTS, 15);
    profile.set_shop_purchase("MelvorBase:AutoEatTier1", 1);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let report = plan_guide(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Guide {
                targets: BTreeMap::from([(THIEVING.into(), 5)]),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus: true,
                use_bank_stock: true,
            },
            max_upgrades: 2,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
        &SimJobToken::new(),
    )
    .expect("fresh thieving guide succeeds despite unobtainable 1-HP food in catalog");
    assert!(report.fastest.is_some());
}

// =========================================================================
// P2 #3 & #7 & #8: End-to-end guide smoke checks for aligned training_cost
// window with proactive passive replenishment, passive early XP-cap reuse,
// and partial surplus-funded ShopBuy instants.
// =========================================================================
#[test]
fn w6_03_07_08_guide_proactive_replenishment_and_partial_surplus_shop_buy() {
    let mut catalog = GameCatalog::default();
    for (id, name) in [
        (WOODCUTTING, "Woodcutting"),
        (MINING, "Mining"),
        (FARMING, "Farming"),
    ] {
        catalog.skills.insert(id.into(), mk_skill(id, name, false));
    }
    catalog
        .currencies
        .insert(GOLD.into(), mk_currency(GOLD, "GP"));
    catalog
        .items
        .insert("test:Log".into(), mk_item("test:Log", "Log", 5));
    catalog
        .items
        .insert("test:Seed".into(), mk_item("test:Seed", "Seed", 1));
    catalog
        .items
        .insert("test:Crop".into(), mk_item("test:Crop", "Crop", 1));
    catalog.woodcutting_recipes.insert(
        "test:Tree".into(),
        WoodcuttingRecipe {
            id: "test:Tree".into(),
            display_name: "Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 2_000.0,
            product: ItemQty {
                item_id: "test:Log".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_categories.insert(
        "cat:Allot".into(),
        FarmingCategory {
            id: "cat:Allot".into(),
            display_name: "Allot".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_plots.insert(
        "plot:Allot1".into(),
        FarmingPlot {
            id: "plot:Allot1".into(),
            display_name: "Allot 1".into(),
            category: "cat:Allot".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_recipes.insert(
        "farm:Crop".into(),
        FarmingRecipe {
            id: "farm:Crop".into(),
            display_name: "Crop".into(),
            icon: String::new(),
            category: "cat:Allot".into(),
            base_experience: 100.0,
            base_interval: 1_800_000.0,
            product: ItemQty {
                item_id: "test:Crop".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:Seed".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: Some(false),
            can_compost: Some(false),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
            requirements: vec![level_req(FARMING, 1)],
            display_requirements: vec![],
        },
    );
    catalog.shop_purchases.insert(
        "shop:SeedPack".into(),
        ShopPurchase {
            id: "shop:SeedPack".into(),
            display_name: "Seed Pack".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "test:Seed".into(),
                    quantity: 5,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 25,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Continuous,
        ..Default::default()
    };
    profile.set_skill_level(WOODCUTTING, 1);
    profile.set_skill_level(FARMING, 1);
    profile.farming.unlocked_plots.insert("plot:Allot1".into());
    profile.unlocked_farming_plots.insert("plot:Allot1".into());
    // Start with 0 GP and 0 seeds -> seeds must be funded by selling newly-produced Logs!
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let report = plan_guide(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Guide {
                targets: BTreeMap::from([(WOODCUTTING.into(), 8), (FARMING.into(), 3)]),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus: true,
                use_bank_stock: true,
            },
            max_upgrades: 2,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .expect("guide succeeds");
    let route = report
        .fastest
        .unwrap_or_else(|| panic!("fastest route missing, rejected: {:?}", report.rejected));
    assert!(
        route.final_levels.get(WOODCUTTING).copied().unwrap_or(0) >= 8,
        "Woodcutting must reach level 8"
    );
    assert!(
        route.final_levels.get(FARMING).copied().unwrap_or(0) >= 3,
        "Farming must reach level 3 via surplus-funded seed shop buys"
    );
}

// =========================================================================
// Wave 6 Planner v2 (#1 & #2): Farming flower bonus ticks are neither
// double-aged in `complete_unfinished_targets` nor frozen when finishing
// early inside `advance_window`.
// =========================================================================
#[test]
fn w6_v2_01_02_farming_flower_bonuses_aged_accurately_end_to_end() {
    let mut catalog = GameCatalog::default();
    for (id, name) in [(WOODCUTTING, "Woodcutting"), (FARMING, "Farming")] {
        catalog.skills.insert(id.into(), mk_skill(id, name, false));
    }
    catalog
        .currencies
        .insert(GOLD.into(), mk_currency(GOLD, "GP"));
    for (id, name) in [
        ("test:Log", "Log"),
        ("test:FlowerSeed", "Flower Seed"),
        ("test:Flower", "Flower"),
    ] {
        catalog.items.insert(id.into(), mk_item(id, name, 2));
    }
    catalog.woodcutting_recipes.insert(
        "test:Tree".into(),
        WoodcuttingRecipe {
            id: "test:Tree".into(),
            display_name: "Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 15.0,
            base_interval: 2_000.0,
            product: ItemQty {
                item_id: "test:Log".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    for (cid, pid) in [
        ("cat:FlowerA", "plot:FlowerA"),
        ("cat:FlowerB", "plot:FlowerB"),
    ] {
        catalog.farming_categories.insert(
            cid.into(),
            FarmingCategory {
                id: cid.into(),
                display_name: cid.into(),
                icon: String::new(),
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                can_water: false,
                can_compost: false,
                attracts_disease: false,
                attracts_pests: false,
                watering_modifier_template: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.farming_plots.insert(
            pid.into(),
            FarmingPlot {
                id: pid.into(),
                display_name: pid.into(),
                category: cid.into(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    catalog.farming_recipes.insert(
        "farm:CropA".into(),
        FarmingRecipe {
            id: "farm:CropA".into(),
            display_name: "Crop A".into(),
            icon: String::new(),
            category: "cat:FlowerA".into(),
            base_experience: 100.0,
            base_interval: 3_600_000.0,
            product: ItemQty {
                item_id: "test:Flower".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:FlowerSeed".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: Some(false),
            can_compost: Some(false),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_recipes.insert(
        "farm:FlowerB".into(),
        FarmingRecipe {
            id: "farm:FlowerB".into(),
            display_name: "Flower B".into(),
            icon: String::new(),
            category: "cat:FlowerB".into(),
            base_experience: 10.0,
            base_interval: 3_600_000.0,
            product: ItemQty {
                item_id: "test:Flower".into(),
                quantity: 1,
            },
            ingredients: CostBundle::default(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 14_400_000.0,
            bonuses_when_grown: Some(ModifierBundle::default()),
            can_water: Some(false),
            can_compost: Some(false),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Continuous,
        ..Default::default()
    };
    profile.set_skill_level(WOODCUTTING, 1);
    profile.set_skill_level(FARMING, 1);
    profile.owned_pool.set_bank_quantity("test:FlowerSeed", 20);
    for pid in ["plot:FlowerA", "plot:FlowerB"] {
        profile.farming.unlocked_plots.insert(pid.into());
        profile.unlocked_farming_plots.insert(pid.into());
    }
    profile.farming.plot_assignments.insert(
        "plot:FlowerB".into(),
        mi2_data::profile::FarmingPlotAssignment {
            recipe_id: Some("farm:FlowerB".into()),
            providing_bonuses: true,
            is_growing: Some(false),
            ..Default::default()
        },
    );
    profile
        .farming
        .bonus_ticks_left
        .insert("plot:FlowerB".into(), 4 * 216_000);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let report = plan_guide(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Guide {
                targets: BTreeMap::from([(WOODCUTTING.into(), 5), (FARMING.into(), 3)]),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus: false,
                use_bank_stock: true,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .expect("guide with farming flower succeeds");
    let route = report
        .fastest
        .unwrap_or_else(|| panic!("fastest route missing, rejected: {:?}", report.rejected));
    assert!(route.final_levels.get(WOODCUTTING).copied().unwrap_or(0) >= 5);
    assert!(route.final_levels.get(FARMING).copied().unwrap_or(0) >= 3);
}

// =========================================================================
// Wave 6 Planner v2 (#3): Off-check-in AFK replenishment snaps to the same
// check-in window as `finish_passive_chunk` so Farming does not starve.
// =========================================================================
#[test]
fn w6_v2_03_afk_checkin_replenishment_funds_farming_without_starvation() {
    let mut catalog = GameCatalog::default();
    for (id, name) in [(WOODCUTTING, "Woodcutting"), (FARMING, "Farming")] {
        catalog.skills.insert(id.into(), mk_skill(id, name, false));
    }
    catalog
        .currencies
        .insert(GOLD.into(), mk_currency(GOLD, "GP"));
    for (id, name) in [
        ("test:Seed", "Seed"),
        ("test:Crop", "Crop"),
        ("test:Log", "Log"),
    ] {
        catalog.items.insert(id.into(), mk_item(id, name, 2));
    }
    catalog.woodcutting_recipes.insert(
        "test:SeedTree".into(),
        WoodcuttingRecipe {
            id: "test:SeedTree".into(),
            display_name: "Seed Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 3_000.0,
            product: ItemQty {
                item_id: "test:Log".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![ChanceItemQty {
                item_id: "test:Seed".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_categories.insert(
        "cat:Allot".into(),
        FarmingCategory {
            id: "cat:Allot".into(),
            display_name: "Allot".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_plots.insert(
        "plot:Allot1".into(),
        FarmingPlot {
            id: "plot:Allot1".into(),
            display_name: "Allot 1".into(),
            category: "cat:Allot".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_recipes.insert(
        "farm:Crop".into(),
        FarmingRecipe {
            id: "farm:Crop".into(),
            display_name: "Crop".into(),
            icon: String::new(),
            category: "cat:Allot".into(),
            base_experience: 100.0,
            base_interval: 3_600_000.0,
            product: ItemQty {
                item_id: "test:Crop".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:Seed".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: Some(false),
            can_compost: Some(false),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    // 24h daily check-in schedule: check-in at t=0, active 0..0.5, AFK 0.5..24.0.
    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Repeating(vec![0.5, 23.5]),
        ..Default::default()
    };
    profile.set_skill_level(WOODCUTTING, 1);
    profile.set_skill_level(FARMING, 1);
    profile.farming.unlocked_plots.insert("plot:Allot1".into());
    profile.unlocked_farming_plots.insert("plot:Allot1".into());

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let report = plan_guide(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Guide {
                targets: BTreeMap::from([(WOODCUTTING.into(), 4), (FARMING.into(), 4)]),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus: false,
                use_bank_stock: true,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .expect("AFK schedule guide with farming replenishment succeeds");
    let route = report
        .fastest
        .unwrap_or_else(|| panic!("fastest route missing, rejected: {:?}", report.rejected));
    assert!(
        route.final_levels.get(FARMING).copied().unwrap_or(0) >= 4,
        "Farming must reach Lv 4 under daily AFK check-in schedule without replenishment starvation"
    );
}

// =========================================================================
// Wave 6 Planner v2 (#4): Food discovery validates ingredient supply
// prerequisites so a high-heal Lv 1 recipe with unobtainable/high-level
// ingredients never shadows genuinely obtainable Shrimp.
// =========================================================================
#[test]
fn w6_v2_04_guide_food_discovery_skips_unobtainable_ingredient_food_for_shrimp() {
    let mut catalog = GameCatalog::default();
    for (id, name, combat) in [
        (THIEVING, "Thieving", false),
        (COOKING, "Cooking", false),
        (FISHING, "Fishing", false),
        (HITPOINTS, "Hitpoints", true),
    ] {
        catalog.skills.insert(id.into(), mk_skill(id, name, combat));
    }
    catalog
        .currencies
        .insert(GOLD.into(), mk_currency(GOLD, "GP"));
    catalog.items.insert(
        "test:MythicSpice".into(),
        mk_item("test:MythicSpice", "Mythic Spice", 1),
    );
    catalog.items.insert(
        "test:RawShrimp".into(),
        mk_item("test:RawShrimp", "Raw Shrimp", 1),
    );
    catalog.items.insert(
        "test:MythicFeast".into(),
        mk_food_item("test:MythicFeast", "Mythic Feast", 500),
    );
    catalog.items.insert(
        "test:Shrimp".into(),
        mk_food_item("test:Shrimp", "Shrimp", 40),
    );
    catalog.fishing_recipes.insert(
        "fish:Shrimp".into(),
        FishingRecipe {
            id: "fish:Shrimp".into(),
            display_name: "Shrimp Spot".into(),
            icon: String::new(),
            location: "loc:Pond".into(),
            subcategory: None,
            base_experience: 10.0,
            base_min_interval: 1_000.0,
            base_max_interval: 1_000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![WeightedItemDrop {
                item_id: "test:RawShrimp".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 100.0,
            }],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    for (rid, ing, prod) in [
        ("cook:MythicFeast", "test:MythicSpice", "test:MythicFeast"),
        ("cook:Shrimp", "test:RawShrimp", "test:Shrimp"),
    ] {
        catalog.cooking_recipes.insert(
            rid.into(),
            CookingRecipe {
                id: rid.into(),
                display_name: rid.into(),
                icon: String::new(),
                category: Some("MelvorBase:BasicRecipes".into()),
                subcategory: None,
                base_experience: 10.0,
                base_interval: 2_000.0,
                difficulty: 0.0,
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: ing.into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                products: vec![ChanceItemQty {
                    item_id: prod.into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    catalog.thieving_locations.insert(
        "loc:Market".into(),
        ThievingLocation {
            id: "loc:Market".into(),
            display_name: "Market".into(),
            icon: String::new(),
            available_distractions: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.thieving_recipes.insert(
        "thief:Merchant".into(),
        ThievingRecipe {
            id: "thief:Merchant".into(),
            display_name: "Merchant".into(),
            icon: String::new(),
            category: "loc:Market".into(),
            recipe_type: None,
            base_experience: 25.0,
            base_interval: 3_000.0,
            stages: 1,
            damage: 25,
            perception: 30.0,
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
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(THIEVING, 1);
    profile.set_skill_level(COOKING, 1);
    profile.set_skill_level(FISHING, 1);
    profile.set_skill_level(HITPOINTS, 15);
    profile.set_shop_purchase("MelvorBase:AutoEatTier1", 1);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let report = plan_guide(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Guide {
                targets: BTreeMap::from([(THIEVING.into(), 5)]),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus: true,
                use_bank_stock: true,
            },
            max_upgrades: 2,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
        &SimJobToken::new(),
    )
    .expect("fresh thieving guide succeeds by skipping unobtainable-ingredient MythicFeast");
    let route = report
        .fastest
        .unwrap_or_else(|| panic!("fastest route missing, rejected: {:?}", report.rejected));
    assert!(route.final_levels.get(THIEVING).copied().unwrap_or(0) >= 5);
}

// =========================================================================
// Wave 6 Planner v2 (#5): Guide FarmingPlot unlock preserves pre-existing
// legacy `unlocked_farming_plots` when canonical `farming.unlocked_plots`
// starts empty.
// =========================================================================
#[test]
fn w6_v2_05_guide_farming_plot_unlock_preserves_legacy_plot() {
    let mut catalog = GameCatalog::default();
    catalog
        .skills
        .insert(FARMING.into(), mk_skill(FARMING, "Farming", false));
    catalog
        .currencies
        .insert(GOLD.into(), mk_currency(GOLD, "GP"));
    for (id, name) in [("test:Seed", "Seed"), ("test:Crop", "Crop")] {
        catalog.items.insert(id.into(), mk_item(id, name, 1));
    }
    catalog.farming_categories.insert(
        "cat:Allot".into(),
        FarmingCategory {
            id: "cat:Allot".into(),
            display_name: "Allot".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_plots.insert(
        "plot:Legacy1".into(),
        FarmingPlot {
            id: "plot:Legacy1".into(),
            display_name: "Legacy Plot 1".into(),
            category: "cat:Allot".into(),
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 50_000,
                }],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_plots.insert(
        "plot:Extra2".into(),
        FarmingPlot {
            id: "plot:Extra2".into(),
            display_name: "Extra Plot 2".into(),
            category: "cat:Allot".into(),
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 20,
                }],
            },
            // Require Farming Lv 2 so Stage 2 `unlocks.rs` discovers and applies `UnlockEffect::FarmingPlot`
            // mid-route after leveling on `plot:Legacy1`, directly exercising `apply_verified_to_profile`.
            requirements: vec![level_req(FARMING, 2)],
            display_requirements: vec![],
        },
    );
    catalog.farming_recipes.insert(
        "farm:Crop".into(),
        FarmingRecipe {
            id: "farm:Crop".into(),
            display_name: "Crop".into(),
            icon: String::new(),
            category: "cat:Allot".into(),
            base_experience: 100.0,
            base_interval: 3_600_000.0,
            product: ItemQty {
                item_id: "test:Crop".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:Seed".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: Some(false),
            can_compost: Some(false),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Continuous,
        ..Default::default()
    };
    profile.set_skill_level(FARMING, 1);
    profile.owned_pool.set_currency(GOLD, 100);
    profile.owned_pool.set_bank_quantity("test:Seed", 50);
    // Only legacy `unlocked_farming_plots` set (canonical `farming.unlocked_plots` empty).
    profile.unlocked_farming_plots.insert("plot:Legacy1".into());
    assert!(profile.farming.unlocked_plots.is_empty());

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let report = plan_guide(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Guide {
                targets: BTreeMap::from([(FARMING.into(), 8)]),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus: false,
                use_bank_stock: true,
            },
            max_upgrades: 2,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
        &SimJobToken::new(),
    )
    .expect("guide with legacy farming plot + extra plot unlock succeeds");
    let route = report
        .fastest
        .unwrap_or_else(|| panic!("fastest route missing, rejected: {:?}", report.rejected));
    assert!(route.final_levels.get(FARMING).copied().unwrap_or(0) >= 8);
    assert!(
        !route
            .steps
            .iter()
            .any(|s| s.step.activity_id == "farming_plot:plot:Legacy1"),
        "must never drop and re-buy pre-existing legacy plot:Legacy1"
    );
}

// =========================================================================
// Wave 6 Planner v2 (#6): Hybrid item+GP ShopBuy funds the maximum batch
// via binary search when the item cost overlaps sellable newly-produced stock.
// =========================================================================
#[test]
fn w6_v2_06_guide_hybrid_item_gp_shop_buy_funds_max_batch() {
    let mut catalog = GameCatalog::default();
    for (id, name) in [(WOODCUTTING, "Woodcutting"), (FARMING, "Farming")] {
        catalog.skills.insert(id.into(), mk_skill(id, name, false));
    }
    catalog
        .currencies
        .insert(GOLD.into(), mk_currency(GOLD, "GP"));
    catalog
        .items
        .insert("test:Gem".into(), mk_item("test:Gem", "Gem", 10));
    catalog
        .items
        .insert("test:Seed".into(), mk_item("test:Seed", "Seed", 1));
    catalog
        .items
        .insert("test:Crop".into(), mk_item("test:Crop", "Crop", 1));
    catalog.woodcutting_recipes.insert(
        "test:GemTree".into(),
        WoodcuttingRecipe {
            id: "test:GemTree".into(),
            display_name: "Gem Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 2_000.0,
            product: ItemQty {
                item_id: "test:Gem".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_categories.insert(
        "cat:Allot".into(),
        FarmingCategory {
            id: "cat:Allot".into(),
            display_name: "Allot".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_plots.insert(
        "plot:Allot1".into(),
        FarmingPlot {
            id: "plot:Allot1".into(),
            display_name: "Allot 1".into(),
            category: "cat:Allot".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_recipes.insert(
        "farm:Crop".into(),
        FarmingRecipe {
            id: "farm:Crop".into(),
            display_name: "Crop".into(),
            icon: String::new(),
            category: "cat:Allot".into(),
            base_experience: 128.0,
            base_interval: 1_800_000.0,
            product: ItemQty {
                item_id: "test:Crop".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:Seed".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: Some(false),
            can_compost: Some(false),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Hybrid item+GP shop: 1 Gem + 10 GP -> 1 Seed (Gem itself sells for 10 GP!).
    // With 0 starting GP and newly produced Gems, binary search funds a multi-copy
    // batch (not 1 copy) so Farming reaches Lv 6.
    catalog.shop_purchases.insert(
        "shop:HybridSeed".into(),
        ShopPurchase {
            id: "shop:HybridSeed".into(),
            display_name: "Hybrid Seed".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "test:Seed".into(),
                    quantity: 1,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:Gem".into(),
                    quantity: 1,
                }],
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

    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Continuous,
        ..Default::default()
    };
    profile.set_skill_level(WOODCUTTING, 1);
    profile.set_skill_level(FARMING, 1);
    profile.farming.unlocked_plots.insert("plot:Allot1".into());
    profile.unlocked_farming_plots.insert("plot:Allot1".into());

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let report = plan_guide(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Guide {
                targets: BTreeMap::from([(WOODCUTTING.into(), 8), (FARMING.into(), 6)]),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus: true,
                use_bank_stock: true,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::new(),
    )
    .expect("guide with hybrid item+GP shop succeeds");
    let route = report
        .fastest
        .unwrap_or_else(|| panic!("fastest route missing, rejected: {:?}", report.rejected));
    assert!(
        route.final_levels.get(WOODCUTTING).copied().unwrap_or(0) >= 8,
        "WC final levels: {:?}",
        route.final_levels
    );
    assert!(
        route.final_levels.get(FARMING).copied().unwrap_or(0) >= 6,
        "Farming final levels: {:?}, steps: {:?}",
        route.final_levels,
        route
            .steps
            .iter()
            .map(|s| (&s.step.activity_id, &s.step.label, &s.step.outputs))
            .collect::<Vec<_>>()
    );
    let bought_seeds: u64 = route
        .steps
        .iter()
        .filter(|s| s.step.activity_id == "shop_buy:shop:HybridSeed")
        .map(|s| s.step.outputs.get("test:Seed").copied().unwrap_or(0))
        .sum();
    assert!(
        bought_seeds >= 4,
        "hybrid ShopBuy must fund a multi-copy batch (>= 4 seeds), got {bought_seeds}"
    );
}
