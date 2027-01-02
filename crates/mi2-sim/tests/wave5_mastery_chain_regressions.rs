use std::collections::BTreeMap;
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, ChanceItemQty, ComponentModifier, CostBundle, Currency, CurrencyQty,
    FarmingCategory, FarmingPlot, FarmingRecipe, FoodCapability, GameCatalog, HerblorePotionGroup,
    HerblorePotionPotency, HerbloreRecipe, Item, ItemCapabilities, ItemQty, MasteryGuildCategory,
    MasteryGuildRank, MasteryGuildTask, ModifierBundle, OvergrowthEffect, RanchingAnimal,
    RanchingEnclosure, RanchingLand, RanchingTreat, ShopProvides, ShopPurchase, Skill, StatKey,
    ThievingRecipe, ToolbeltCapability, TypedData, WeightedItemDrop, WoodcuttingRecipe,
};
use mi2_sim::chain::{
    CalcMode, ChainNodeOverride, ChainRequest, ChainTarget, NodeReport, ObjectiveMetric,
    RateDenominator,
};
use mi2_sim::mastery::{MasteryRushRequest, MasteryTaskStatus, plan_mastery_rush};
use mi2_sim::runner::{SimJobToken, SimRunner};
use serde_json::json;

const GOLD: &str = "MelvorBase:GoldPieces";
const SMITHING: &str = "MelvorBase:Smithing";
const HERBLORE: &str = "MelvorBase:Herblore";
const RANCHING: &str = "MelvorBase:Ranching";
const WOODCUTTING: &str = "MelvorBase:Woodcutting";
const FARMING: &str = "MelvorBase:Farming";
const THIEVING: &str = "MelvorBase:Thieving";

fn mk_skill(id: &str, name: &str) -> Skill {
    Skill {
        id: id.into(),
        display_name: name.into(),
        icon: String::new(),
        category: None,
        is_combat: false,
        requirements: vec![],
    }
}

fn mk_currency(id: &str, name: &str, short: &str) -> Currency {
    Currency {
        id: id.into(),
        display_name: name.into(),
        display_name_short: short.into(),
        icon: String::new(),
        display_priority: 0,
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

fn mk_deplete_potion(
    id: &str,
    name: &str,
    consumes_kind: &str,
    modifiers: Vec<ComponentModifier>,
) -> Item {
    let mut item = mk_item(id, name, 10);
    item.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:Potion".into(),
        requirements: vec![],
        bonuses: Some(ModifierBundle {
            component: modifiers,
            ..ModifierBundle::default()
        }),
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: consumes_kind.into(),
            data: json!({}),
        }],
    });
    item
}

fn mk_rank_and_cat(c: &mut GameCatalog, skill_id: &str, cat_id: &str, base_points: i64) {
    c.mastery_guild_categories.insert(
        cat_id.into(),
        MasteryGuildCategory {
            id: cat_id.into(),
            display_name: "Test".into(),
            icon: String::new(),
            base_points,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_ranks.insert(
        format!("{skill_id}:Rank1"),
        MasteryGuildRank {
            id: format!("{skill_id}:Rank1"),
            skill_id: Some(skill_id.into()),
            display_name: "Rank 1".into(),
            point_percent_required: 1.0,
        },
    );
}

fn mk_task(id: &str, skill_id: &str, cat_id: &str, goal: serde_json::Value) -> MasteryGuildTask {
    MasteryGuildTask {
        id: id.into(),
        skill_id: Some(skill_id.into()),
        category: cat_id.into(),
        custom_description: None,
        goal: Some(goal),
        condition_goal: None,
        has_trigger_goal: false,
        linked_task: None,
    }
}

/// Bug 1: `Segment::goal_rate` must apply discrete `Payouts` completion overshoot
/// (`ArtisanCompleteStep` whole-craft rounding, `output_rate` for output-quantity goals,
/// and `item_rate` for `ItemStatistic`) on non-initial depletion segments.
#[test]
fn bug1_finite_consumable_non_initial_segment_discrete_overshoot() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(SMITHING.into(), mk_skill(SMITHING, "Smithing"));
    c.currencies
        .insert(GOLD.into(), mk_currency(GOLD, "Gold Pieces", "GP"));
    c.items.insert(
        "MelvorBase:Widget".into(),
        mk_item("MelvorBase:Widget", "Widget", 10),
    );
    // Potion gives -50% interval (4.5s/craft instead of 9s/craft) and consumes 1 charge per craft.
    c.items.insert(
        "MelvorBase:SpeedPot".into(),
        mk_deplete_potion(
            "MelvorBase:SpeedPot",
            "Speed Potion",
            "MelvorBase:ArtisanCreateRecipe",
            vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:ArtisanAction".into(),
                    name: "PercentInterval".into(),
                },
                value: -0.5,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
        ),
    );
    // 3 steps * 3s = 9s/craft unbuffed (400 crafts/hr), 4.5s/craft with SpeedPot (800 crafts/hr).
    // Each craft produces 4 Widgets (and 3 steps).
    c.artisan_recipes.insert(
        "MelvorBase:BigCraft".into(),
        ArtisanRecipe {
            id: "MelvorBase:BigCraft".into(),
            skill_id: SMITHING.into(),
            display_name: "Big Craft".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 3_000.0,
            steps: 3,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:Widget".into(),
                quantity: 4,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );

    let cat_id = "MelvorBase:SmithCat";
    mk_rank_and_cat(&mut c, SMITHING, cat_id, 10);

    // Each task requires 1 craft on segment 0 (charged: 4.5s) + partial craft on segment 1 (unbuffed tail: 9.0s whole craft).
    // Total expected time = 13.5s = 0.00375h.
    // Without Bug 1 fix, segment 1 uses steady continuous rate -> 4.5s + 3.0s = 7.5s (steps) or 4.5s + 2.25s = 6.75s (qty/item).
    let tasks: [(&str, Option<serde_json::Value>, Option<serde_json::Value>); 3] = [
        (
            "MelvorBase:StepTask",
            Some(json!({
                "Type": "MelvorBase:ArtisanCompleteStep",
                "Data": { "Recipe": "MelvorBase:BigCraft", "MaxProgress": 4.0 }
            })),
            None,
        ),
        (
            "MelvorBase:OutputQtyTask",
            Some(json!({
                "Type": "MelvorBase:ArtisanCreateRecipe",
                "Data": { "Recipe": "MelvorBase:BigCraft", "UseOutputQuantity": true, "MaxProgress": 5.0 }
            })),
            None,
        ),
        (
            "MelvorBase:ItemStatTask",
            None,
            Some(json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": {
                    "Statistic": "MelvorBase:SmithingItemGained",
                    "Item": "MelvorBase:Widget",
                    "Value": 5.0
                }
            })),
        ),
    ];

    for (tid, goal, cond_goal) in tasks {
        let mut cat = c.clone();
        let mut task = MasteryGuildTask {
            id: tid.into(),
            skill_id: Some(SMITHING.into()),
            category: cat_id.into(),
            custom_description: None,
            goal,
            condition_goal: cond_goal,
            has_trigger_goal: false,
            linked_task: None,
        };
        if task.goal.is_none() {
            task.has_trigger_goal = false;
        }
        cat.mastery_guild_tasks.insert(tid.into(), task);
        cat.acquisition_index = AcquisitionIndex::build(&cat);

        let mut p = PlayerProfile::default();
        p.set_skill_level(SMITHING, 1);
        p.owned_pool.set_bank_quantity("MelvorBase:SpeedPot", 1);
        p.owned_pool
            .set_consumable_quantity("MelvorBase:SpeedPot", 1);
        let lo = SkillLoadout {
            potion: Some(ConsumableSlotConfig::new(
                "MelvorBase:SpeedPot",
                DepletionMode::Deplete,
            )),
            ..SkillLoadout::default()
        };
        p.skill_loadouts.insert(SMITHING.into(), lo);

        let req = MasteryRushRequest {
            profile: p,
            skill_id: SMITHING.into(),
            target_rank_id: Some(format!("{SMITHING}:Rank1")),
            use_bank_stock: true,
            include_locked: false,
            min_thieving_success_chance: None,
        };
        let report = plan_mastery_rush(&cat, &req, None, &SimJobToken::new()).unwrap();
        let row = report
            .all_tasks
            .iter()
            .find(|r| r.task_id == tid)
            .expect("task present");
        assert_eq!(row.status, MasteryTaskStatus::Ready, "{tid}");
        let expected_h = 13.5 / 3_600.0;
        assert!(
            (row.estimated_hours - expected_h).abs() < 1e-4,
            "{tid}: expected whole-craft overshoot hours ~{expected_h:.6}h (13.5s), got {:.6}h ({:.2}s)",
            row.estimated_hours,
            row.estimated_hours * 3_600.0
        );
    }
}

/// Bug 2: `project_brews` must evaluate finite-consumable blended item rates (respecting
/// `spent_before_leg`) and check `effective_herblore_recipe_requirements` (including group/category
/// requirements, not just raw `recipe.requirements`).
#[test]
fn bug2_project_brews_respects_finite_consumables_and_effective_requirements() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(HERBLORE.into(), mk_skill(HERBLORE, "Herblore"));
    c.currencies
        .insert(GOLD.into(), mk_currency(GOLD, "Gold Pieces", "GP"));
    c.items.insert(
        "MelvorBase:PotT1".into(),
        mk_item("MelvorBase:PotT1", "Pot T1", 10),
    );
    c.items.insert(
        "MelvorBase:PotT2".into(),
        mk_item("MelvorBase:PotT2", "Pot T2", 20),
    );
    // Finite Deplete potion: +100% DoublingChance (2x output per brew while charged, 1x unbuffed)
    // consuming 1 charge per brew. With 50 charges, first 50 brews produce 100 PotT1; thereafter 1 per brew.
    c.items.insert(
        "MelvorBase:DoubleBrewPot".into(),
        mk_deplete_potion(
            "MelvorBase:DoubleBrewPot",
            "Double Brew Potion",
            "MelvorBase:HerbloreBrewPotionTimes",
            vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:HerbloreAction".into(),
                    name: "DoublingChance".into(),
                },
                value: 1.0,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
        ),
    );

    c.herblore_potion_potencies.insert(
        "MelvorBase:Tier1".into(),
        HerblorePotionPotency {
            id: "MelvorBase:Tier1".into(),
            display_name: "Tier 1".into(),
            tier: 1,
        },
    );
    c.herblore_potion_potencies.insert(
        "MelvorBase:Tier2".into(),
        HerblorePotionPotency {
            id: "MelvorBase:Tier2".into(),
            display_name: "Tier 2".into(),
            tier: 2,
        },
    );

    c.herblore_potion_groups.insert(
        "MelvorBase:GroupT1".into(),
        HerblorePotionGroup {
            id: "MelvorBase:GroupT1".into(),
            display_name: "Group T1".into(),
            icon: String::new(),
            category: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Put the HerbloreItemGained unlock requirement on the GROUP (not raw recipe.requirements)
    // so only `effective_herblore_recipe_requirements` discovers it!
    c.herblore_potion_groups.insert(
        "MelvorBase:GroupT2".into(),
        HerblorePotionGroup {
            id: "MelvorBase:GroupT2".into(),
            display_name: "Group T2".into(),
            icon: String::new(),
            category: None,
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ItemStatistic {
                    statistic_id: "MelvorBase:HerbloreItemGained".into(),
                    item_id: "MelvorBase:PotT1".into(),
                    value: 400.0,
                },
            }],
            display_requirements: vec![],
        },
    );

    // 1 prepare (1s) + 1 heat (1s) + 1 stir (0.6s) + 10 bottles (0.1s each = 1s) = 3.6s/brew = 1000 brews/hr!
    c.herblore_recipes.insert(
        "MelvorBase:BrewT1".into(),
        HerbloreRecipe {
            id: "MelvorBase:BrewT1".into(),
            display_name: "Brew T1".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: Some("MelvorBase:GroupT1".into()),
            potency: Some("MelvorBase:Tier1".into()),
            potion_class: None,
            base_experience: 10.0,
            base_preparing_interval: 1_000.0,
            base_heating_interval: 1_000.0,
            base_stirring_interval: 600.0,
            base_bottling_interval: 100.0,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:PotT1".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.herblore_recipes.insert(
        "MelvorBase:BrewT2".into(),
        HerbloreRecipe {
            id: "MelvorBase:BrewT2".into(),
            display_name: "Brew T2".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: Some("MelvorBase:GroupT2".into()),
            potency: Some("MelvorBase:Tier2".into()),
            potion_class: None,
            base_experience: 10.0,
            base_preparing_interval: 1_000.0,
            base_heating_interval: 1_000.0,
            base_stirring_interval: 600.0,
            base_bottling_interval: 100.0,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:PotT2".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let cat_id = "MelvorBase:HerbCat";
    mk_rank_and_cat(&mut c, HERBLORE, cat_id, 10);
    // Task 1: Brew 300 PotT1 (takes 50 charged brews -> 100 PotT1 + 200 unbuffed brews -> 200 PotT1 = 250 brews = 0.25h).
    // At initial charged rate (2000/hr), 0.25h * 2000 = 500 >= 400 -> BUG would falsely unlock GroupT2!
    // True blended production is 300 < 400, so GroupT2 must remain locked until 100 more PotT1 are brewed!
    c.mastery_guild_tasks.insert(
        "MelvorBase:TaskT1".into(),
        mk_task(
            "MelvorBase:TaskT1",
            HERBLORE,
            cat_id,
            json!({
                "Type": "MelvorBase:HerbloreBrewPotionGroup",
                "Data": { "PotionGroup": "MelvorBase:GroupT1", "MaxProgress": 300.0 }
            }),
        ),
    );
    c.mastery_guild_tasks.insert(
        "MelvorBase:TaskT2".into(),
        mk_task(
            "MelvorBase:TaskT2",
            HERBLORE,
            cat_id,
            json!({
                "Type": "MelvorBase:HerbloreBrewPotionGroup",
                "Data": { "PotionGroup": "MelvorBase:GroupT2", "MaxProgress": 50.0 }
            }),
        ),
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    // Part A: TaskT1 produces 300 PotT1 (< 400 threshold). TaskT2 must still include the unlock leg!
    let mut p = PlayerProfile::default();
    p.set_skill_level(HERBLORE, 1);
    p.owned_pool
        .set_bank_quantity("MelvorBase:DoubleBrewPot", 50);
    p.owned_pool
        .set_consumable_quantity("MelvorBase:DoubleBrewPot", 50);
    let lo = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new(
            "MelvorBase:DoubleBrewPot",
            DepletionMode::Deplete,
        )),
        ..SkillLoadout::default()
    };
    p.skill_loadouts.insert(HERBLORE.into(), lo);

    let req = MasteryRushRequest {
        profile: p.clone(),
        skill_id: HERBLORE.into(),
        target_rank_id: Some(format!("{HERBLORE}:Rank1")),
        use_bank_stock: true,
        include_locked: true,
        min_thieving_success_chance: None,
    };
    let report = plan_mastery_rush(&c, &req, None, &SimJobToken::new()).unwrap();
    let t2 = report
        .recommended_steps
        .iter()
        .find(|s| s.task_id == "MelvorBase:TaskT2")
        .expect("TaskT2 in plan");
    assert!(
        t2.detail.contains(" to unlock "),
        "TaskT1 only produced 300 PotT1 (<400), so TaskT2 must still brew an unlock leg (not falsely unlock via charged rate); got detail: {}",
        t2.detail
    );

    // Part B: Give player 100 starting HerbloreItemGained of PotT1 so TaskT1's 300 reaches 400.
    // Because the 400 requirement is on GroupT2 (only in `effective_herblore_recipe_requirements`),
    // `project_brews` must detect the crossing, refresh rates, and execute TaskT2 directly!
    let mut p_unlock = p;
    p_unlock.set_item_statistic("MelvorBase:HerbloreItemGained", "MelvorBase:PotT1", 100.0);
    let req_unlock = MasteryRushRequest {
        profile: p_unlock,
        skill_id: HERBLORE.into(),
        target_rank_id: Some(format!("{HERBLORE}:Rank1")),
        use_bank_stock: true,
        include_locked: true,
        min_thieving_success_chance: None,
    };
    let report_unlock = plan_mastery_rush(&c, &req_unlock, None, &SimJobToken::new()).unwrap();
    let t2_unlocked = report_unlock
        .recommended_steps
        .iter()
        .find(|s| s.task_id == "MelvorBase:TaskT2")
        .expect("TaskT2 in plan");
    assert!(
        !t2_unlocked.detail.contains(" to unlock "),
        "TaskT1 brought PotT1 to 400 (crossing GroupT2's effective requirement), so TaskT2 must execute directly without an unlock leg; got detail: {}",
        t2_unlocked.detail
    );
}

/// Bug 3: Multi-leg `quote_order` (e.g. `training::brews`) must merge shared ingredients into a
/// single `bank_inputs` entry and single detail line instead of appending duplicates.
#[test]
fn bug3_multi_leg_herblore_quote_merges_bank_inputs_and_detail_lines() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(HERBLORE.into(), mk_skill(HERBLORE, "Herblore"));
    c.currencies
        .insert(GOLD.into(), mk_currency(GOLD, "Gold Pieces", "GP"));
    c.items.insert(
        "MelvorBase:EmptyVial".into(),
        mk_item("MelvorBase:EmptyVial", "Empty Vial", 2),
    );
    c.items.insert(
        "MelvorBase:HerbA".into(),
        mk_item("MelvorBase:HerbA", "Herb A", 5),
    );
    c.items.insert(
        "MelvorBase:HerbB".into(),
        mk_item("MelvorBase:HerbB", "Herb B", 5),
    );
    c.items.insert(
        "MelvorBase:Pot1".into(),
        mk_item("MelvorBase:Pot1", "Pot 1", 10),
    );
    c.items.insert(
        "MelvorBase:Pot2".into(),
        mk_item("MelvorBase:Pot2", "Pot 2", 20),
    );

    // Shop sells Empty Vials for 5 GP each (so missing vials beyond bank are fundable).
    c.shop_purchases.insert(
        "MelvorBase:BuyVial".into(),
        ShopPurchase {
            id: "MelvorBase:BuyVial".into(),
            display_name: "Empty Vial".into(),
            icon: String::new(),
            description: None,
            subcategory: "General".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:EmptyVial".into(),
                    quantity: 1,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 5,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.herblore_potion_potencies.insert(
        "MelvorBase:P1".into(),
        HerblorePotionPotency {
            id: "MelvorBase:P1".into(),
            display_name: "I".into(),
            tier: 1,
        },
    );
    c.herblore_potion_potencies.insert(
        "MelvorBase:P2".into(),
        HerblorePotionPotency {
            id: "MelvorBase:P2".into(),
            display_name: "II".into(),
            tier: 2,
        },
    );
    c.herblore_potion_groups.insert(
        "MelvorBase:Grp".into(),
        HerblorePotionGroup {
            id: "MelvorBase:Grp".into(),
            display_name: "Test Potions".into(),
            icon: String::new(),
            category: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.herblore_recipes.insert(
        "MelvorBase:Pot1".into(),
        HerbloreRecipe {
            id: "MelvorBase:Pot1".into(),
            display_name: "Pot 1".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: Some("MelvorBase:Grp".into()),
            potency: Some("MelvorBase:P1".into()),
            potion_class: None,
            base_experience: 10.0,
            base_preparing_interval: 1_000.0,
            base_heating_interval: 1_000.0,
            base_stirring_interval: 600.0,
            base_bottling_interval: 100.0,
            ingredients: CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "MelvorBase:EmptyVial".into(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "MelvorBase:HerbA".into(),
                        quantity: 1,
                    },
                ],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:Pot1".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.herblore_recipes.insert(
        "MelvorBase:Pot2".into(),
        HerbloreRecipe {
            id: "MelvorBase:Pot2".into(),
            display_name: "Pot 2".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: Some("MelvorBase:Grp".into()),
            potency: Some("MelvorBase:P2".into()),
            potion_class: None,
            base_experience: 20.0,
            base_preparing_interval: 1_000.0,
            base_heating_interval: 1_000.0,
            base_stirring_interval: 600.0,
            base_bottling_interval: 100.0,
            ingredients: CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "MelvorBase:EmptyVial".into(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "MelvorBase:HerbB".into(),
                        quantity: 1,
                    },
                ],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:Pot2".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ItemStatistic {
                    statistic_id: "MelvorBase:HerbloreItemGained".into(),
                    item_id: "MelvorBase:Pot1".into(),
                    value: 10.0,
                },
            }],
            display_requirements: vec![],
        },
    );

    let cat_id = "MelvorBase:HerbCat";
    mk_rank_and_cat(&mut c, HERBLORE, cat_id, 10);
    c.mastery_guild_tasks.insert(
        "MelvorBase:BrewP2Task".into(),
        mk_task(
            "MelvorBase:BrewP2Task",
            HERBLORE,
            cat_id,
            json!({
                "Type": "MelvorBase:HerbloreBrewPotionGroup",
                "Data": { "PotionGroup": "MelvorBase:Grp", "Potency": "MelvorBase:P2", "MaxProgress": 10.0 }
            }),
        ),
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p = PlayerProfile::default();
    p.set_skill_level(HERBLORE, 1);
    p.owned_pool.set_currency(GOLD, 10_000);
    // 15 vials in bank: Leg 1 (10 Pot1) draws 10, Leg 2 (10 Pot2) draws remaining 5 and buys 5.
    p.owned_pool.set_bank_quantity("MelvorBase:EmptyVial", 15);
    p.owned_pool.set_bank_quantity("MelvorBase:HerbA", 100);
    p.owned_pool.set_bank_quantity("MelvorBase:HerbB", 100);

    let req = MasteryRushRequest {
        profile: p,
        skill_id: HERBLORE.into(),
        target_rank_id: Some(format!("{HERBLORE}:Rank1")),
        use_bank_stock: true,
        include_locked: true,
        min_thieving_success_chance: None,
    };
    let report = plan_mastery_rush(&c, &req, None, &SimJobToken::new()).unwrap();
    let step = report
        .recommended_steps
        .iter()
        .find(|s| s.task_id == "MelvorBase:BrewP2Task")
        .expect("BrewP2Task in plan");

    let vial_entries: Vec<_> = step
        .bank_inputs
        .iter()
        .filter(|b| b.item_id == "MelvorBase:EmptyVial")
        .collect();
    assert_eq!(
        vial_entries.len(),
        1,
        "shared EmptyVial across 2 legs must be merged into 1 bank_inputs entry, got: {:?}",
        step.bank_inputs
    );
    assert_eq!(vial_entries[0].qty_needed, 20);
    assert_eq!(vial_entries[0].qty_from_bank, 15);
    assert_eq!(
        step.detail.matches("Empty Vial").count(),
        1,
        "detail must list Empty Vial once (merged), got: {}",
        step.detail
    );
    assert!(
        step.detail.contains("Empty Vial ×20 (15 bank, 5 to get)"),
        "expected merged detail line for Empty Vial, got: {}",
        step.detail
    );
}

/// Bug 4: `finite_consumables::advance` must debit `remaining_starting_bank` so subsequent
/// in-plan pack/craft surplus of that same item is reported in `carryover_inputs`, not `bank_inputs`.
#[test]
fn bug4_finite_consumable_debits_update_remaining_starting_bank() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(SMITHING.into(), mk_skill(SMITHING, "Smithing"));
    c.currencies
        .insert(GOLD.into(), mk_currency(GOLD, "Gold Pieces", "GP"));
    c.items.insert(
        "MelvorBase:BarA".into(),
        mk_item("MelvorBase:BarA", "Bar A", 10),
    );
    c.items.insert(
        "MelvorBase:BarB".into(),
        mk_item("MelvorBase:BarB", "Bar B", 10),
    );
    c.items.insert(
        "MelvorBase:BarC".into(),
        mk_item("MelvorBase:BarC", "Bar C", 10),
    );
    // FocusPot is BOTH a Deplete potion (gives -50% interval on Smithing) AND an ingredient for BarB/BarC!
    c.items.insert(
        "MelvorBase:FocusPot".into(),
        mk_deplete_potion(
            "MelvorBase:FocusPot",
            "Focus Potion",
            "MelvorBase:ArtisanCreateRecipe",
            vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:ArtisanAction".into(),
                    name: "PercentInterval".into(),
                },
                value: -0.5,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
        ),
    );
    // Shop sells FocusPot in packs of 10 for 10 GP so buying for BarB (4 needed) leaves 6 surplus carryover!
    c.shop_purchases.insert(
        "MelvorBase:BuyFocusPack".into(),
        ShopPurchase {
            id: "MelvorBase:BuyFocusPack".into(),
            display_name: "Focus Pack".into(),
            icon: String::new(),
            description: None,
            subcategory: "General".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:FocusPot".into(),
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

    // Recipe A: 0 ingredients, fast (1s) -> runs FIRST, burns all 10 starting-bank FocusPot charges!
    c.artisan_recipes.insert(
        "MelvorBase:MakeBarA".into(),
        ArtisanRecipe {
            id: "MelvorBase:MakeBarA".into(),
            skill_id: SMITHING.into(),
            display_name: "Make Bar A".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1_000.0,
            steps: 1,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:BarA".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    // Recipe B: needs 1 FocusPot per craft (4 crafts = 4 needed -> buys 10-pack -> 6 carried over!).
    c.artisan_recipes.insert(
        "MelvorBase:MakeBarB".into(),
        ArtisanRecipe {
            id: "MelvorBase:MakeBarB".into(),
            skill_id: SMITHING.into(),
            display_name: "Make Bar B".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 10_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:FocusPot".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:BarB".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    // Recipe C: needs 1 FocusPot per craft (6 crafts = 6 needed -> fulfilled by the 6 surplus from Task B!).
    c.artisan_recipes.insert(
        "MelvorBase:MakeBarC".into(),
        ArtisanRecipe {
            id: "MelvorBase:MakeBarC".into(),
            skill_id: SMITHING.into(),
            display_name: "Make Bar C".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 20_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:FocusPot".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:BarC".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );

    let cat_id = "MelvorBase:SmithCat";
    mk_rank_and_cat(&mut c, SMITHING, cat_id, 10);
    c.mastery_guild_tasks.insert(
        "MelvorBase:TaskA".into(),
        mk_task(
            "MelvorBase:TaskA",
            SMITHING,
            cat_id,
            json!({
                "Type": "MelvorBase:ArtisanCreateRecipe",
                "Data": { "Recipe": "MelvorBase:MakeBarA", "MaxProgress": 10.0 }
            }),
        ),
    );
    c.mastery_guild_tasks.insert(
        "MelvorBase:TaskB".into(),
        mk_task(
            "MelvorBase:TaskB",
            SMITHING,
            cat_id,
            json!({
                "Type": "MelvorBase:ArtisanCreateRecipe",
                "Data": { "Recipe": "MelvorBase:MakeBarB", "MaxProgress": 4.0 }
            }),
        ),
    );
    c.mastery_guild_tasks.insert(
        "MelvorBase:TaskC".into(),
        mk_task(
            "MelvorBase:TaskC",
            SMITHING,
            cat_id,
            json!({
                "Type": "MelvorBase:ArtisanCreateRecipe",
                "Data": { "Recipe": "MelvorBase:MakeBarC", "MaxProgress": 6.0 }
            }),
        ),
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p = PlayerProfile::default();
    p.set_skill_level(SMITHING, 1);
    p.owned_pool.set_currency(GOLD, 10_000);
    p.owned_pool.set_bank_quantity("MelvorBase:FocusPot", 10);
    p.owned_pool
        .set_consumable_quantity("MelvorBase:FocusPot", 10);
    let lo = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new(
            "MelvorBase:FocusPot",
            DepletionMode::Deplete,
        )),
        ..SkillLoadout::default()
    };
    p.skill_loadouts.insert(SMITHING.into(), lo);

    let req = MasteryRushRequest {
        profile: p,
        skill_id: SMITHING.into(),
        target_rank_id: Some(format!("{SMITHING}:Rank1")),
        use_bank_stock: true,
        include_locked: false,
        min_thieving_success_chance: None,
    };
    let report = plan_mastery_rush(&c, &req, None, &SimJobToken::new()).unwrap();
    assert_eq!(report.recommended_steps.len(), 3);
    assert_eq!(report.recommended_steps[0].task_id, "MelvorBase:TaskA");
    assert_eq!(report.recommended_steps[1].task_id, "MelvorBase:TaskB");
    let step_c = &report.recommended_steps[2];
    assert_eq!(step_c.task_id, "MelvorBase:TaskC");
    assert!(
        step_c
            .bank_inputs
            .iter()
            .all(|b| b.item_id != "MelvorBase:FocusPot"),
        "starting bank FocusPot was already burned by TaskA; TaskC must NOT report FocusPot in bank_inputs: {:?}",
        step_c.bank_inputs
    );
    let carry = step_c
        .carryover_inputs
        .iter()
        .find(|b| b.item_id == "MelvorBase:FocusPot")
        .expect("TaskC must report FocusPot in carryover_inputs");
    assert_eq!(carry.qty_from_bank, 6);
}

/// Bug 5: Stage 1 Ranching probe (`estimate_source_unit_standalone`) must pass
/// `should_use_bank_first(req, false, None, false, false)` to `treats::configure` instead of
/// hardcoding `true`, so `SteadyState` (`use_bank_for_submaterials = false`) and
/// `self_supply_quantity = true` do not overestimate treat-boosted Ranching output.
#[test]
fn bug5_ranching_stage1_probe_respects_allow_stock_for_treats() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(RANCHING.into(), mk_skill(RANCHING, "Ranching"));
    c.skills
        .insert(SMITHING.into(), mk_skill(SMITHING, "Smithing"));
    c.currencies
        .insert(GOLD.into(), mk_currency(GOLD, "Gold Pieces", "GP"));
    for id in [
        "MelvorBase:Egg",
        "MelvorBase:Grain",
        "MelvorBase:SuperTreat",
    ] {
        c.items.insert(id.into(), mk_item(id, id, 10));
    }

    c.ranching_lands.insert(
        "MelvorBase:Land1".into(),
        RanchingLand {
            id: "MelvorBase:Land1".into(),
            display_name: "Land 1".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_land_order = vec!["MelvorBase:Land1".into()];
    c.ranching_enclosures.insert(
        "MelvorBase:Pen1".into(),
        RanchingEnclosure {
            id: "MelvorBase:Pen1".into(),
            display_name: "Pen 1".into(),
            icon: String::new(),
            animals: vec!["MelvorBase:Chicken".into()],
            animal_limit: 1,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
            category: None,
        },
    );
    c.ranching_animals.insert(
        "MelvorBase:Chicken".into(),
        RanchingAnimal {
            id: "MelvorBase:Chicken".into(),
            display_name: "Chicken".into(),
            display_name_plural: Some("Chickens".into()),
            icon: String::new(),
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 36_000_000.0, // 10h
            product_interval: 3_600_000.0,   // 1h
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "MelvorBase:Egg".into(),
                quantity: 10,
            }],
            eats: vec![],
            treats: vec![RanchingTreat {
                item_id: "MelvorBase:SuperTreat".into(),
                quantity: 1,
                satisfaction: 5.0,
            }],
            requires_pets: false,
            category: None,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.artisan_recipes.insert(
        "MelvorBase:SynthEgg".into(),
        ArtisanRecipe {
            id: "MelvorBase:SynthEgg".into(),
            skill_id: SMITHING.into(),
            display_name: "Synth Egg".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_500_000.0, // 10 eggs per 2500s = 14.4 eggs/hr
            steps: 1,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:Egg".into(),
                quantity: 10,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p = PlayerProfile::default();
    p.set_skill_level(RANCHING, 1);
    p.set_skill_level(SMITHING, 1);
    p.owned_pool
        .set_bank_quantity("MelvorBase:SuperTreat", 10_000);
    p.ranching.enclosures.insert(
        "MelvorBase:Land1".into(),
        mi2_data::profile::RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:Pen1".into(),
            animals: vec![],
            active_upgrades: Default::default(),
            auto_buy_animals: Default::default(),
        },
    );

    let catalog = Arc::new(c);
    let runner = SimRunner::new(Arc::clone(&catalog), p.clone());

    // First verify that WITH bank submaterials (allow_stock = true), Chicken beats SynthEgg (proves treat boost!).
    let mut req_bank = ChainRequest::new(
        p.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:Egg".into(),
        },
    );
    req_bank.mode = CalcMode::SteadyState;
    req_bank.denominator = RateDenominator::WallClockMax;
    req_bank.objective = ObjectiveMetric::FastestTime;
    req_bank.use_bank_for_submaterials = true;
    let rep_bank = runner
        .run_chain_two_stage(&req_bank, &SimJobToken::new(), |_| {})
        .unwrap();
    let chicken_with_treat_rate = rep_bank.output_quantity / rep_bank.wall_clock_hours.max(1e-9);

    // Now disable bank submaterials in SteadyState (`allow_stock = false`): Stage 1 MUST NOT use banked SuperTreat!
    let mut req_no_bank = ChainRequest::new(
        p.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:Egg".into(),
        },
    );
    req_no_bank.mode = CalcMode::SteadyState;
    req_no_bank.denominator = RateDenominator::WallClockMax;
    req_no_bank.objective = ObjectiveMetric::FastestTime;
    req_no_bank.use_bank_for_submaterials = false;
    let rep_no_bank = runner
        .run_chain_two_stage(&req_no_bank, &SimJobToken::new(), |_| {})
        .unwrap();

    assert!(
        chicken_with_treat_rate > 14.5,
        "sanity: with banked SuperTreat, Chicken should exceed 14.4/hr (got {chicken_with_treat_rate:.2}/hr, source={})",
        rep_bank.root.source_id
    );
    assert!(
        rep_bank.root.source_id.contains("Chicken"),
        "with banked treats enabled, Chicken should be selected, got {}",
        rep_bank.root.source_id
    );
    assert!(
        rep_no_bank.root.source_id.contains("SynthEgg"),
        "SteadyState with use_bank_for_submaterials=false must NOT probe banked treats in Stage 1 and pick slower treatless Chicken; got {} ({:.2}/hr)",
        rep_no_bank.root.source_id,
        rep_no_bank.output_quantity / rep_no_bank.wall_clock_hours.max(1e-9)
    );

    // Also verify TargetQuantity with `self_supply_quantity = true` (`allow_stock = false`):
    let mut req_self = ChainRequest::new(
        p,
        ChainTarget::Item {
            item_id: "MelvorBase:Egg".into(),
        },
    );
    req_self.mode = CalcMode::TargetQuantity(20);
    req_self.denominator = RateDenominator::WallClockMax;
    req_self.objective = ObjectiveMetric::FastestTime;
    req_self.self_supply_quantity = true;
    let rep_self = runner
        .run_chain_two_stage(&req_self, &SimJobToken::new(), |_| {})
        .unwrap();
    assert!(
        rep_self.root.source_id.contains("SynthEgg"),
        "TargetQuantity with self_supply_quantity=true must NOT probe banked treats in Stage 1; got {} ({:.2}h)",
        rep_self.root.source_id,
        rep_self.wall_clock_hours
    );
}

/// Bug 6: `CalcMode::MaxFromStock` must execute root `SourceKind::ShopPurchase` and
/// `SourceKind::SellItem` in Stage 2 `simulate_conversion` instead of silently dropping to 0.
#[test]
fn bug6_max_from_stock_executes_root_shop_purchase_and_sell_item() {
    let mut c = GameCatalog::default();
    c.currencies
        .insert(GOLD.into(), mk_currency(GOLD, "Gold Pieces", "GP"));
    c.items.insert(
        "MelvorBase:RareSeed".into(),
        mk_item("MelvorBase:RareSeed", "Rare Seed", 5),
    );
    c.items.insert(
        "MelvorBase:Token".into(),
        mk_item("MelvorBase:Token", "Token", 1),
    );
    c.items.insert(
        "MelvorBase:BonusDust".into(),
        mk_item("MelvorBase:BonusDust", "Bonus Dust", 1),
    );
    c.items.insert(
        "MelvorBase:Gem".into(),
        mk_item("MelvorBase:Gem", "Gem", 40),
    );

    c.shop_purchases.insert(
        "MelvorBase:BuyRareSeedPack".into(),
        ShopPurchase {
            id: "MelvorBase:BuyRareSeedPack".into(),
            display_name: "Rare Seed Pack".into(),
            icon: String::new(),
            description: None,
            subcategory: "General".into(),
            provides: ShopProvides {
                items: vec![
                    ItemQty {
                        item_id: "MelvorBase:RareSeed".into(),
                        quantity: 5,
                    },
                    ItemQty {
                        item_id: "MelvorBase:BonusDust".into(),
                        quantity: 1,
                    },
                ],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Token".into(),
                    quantity: 2,
                }],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 100,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 10,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let catalog = Arc::new(c);

    // Part A1: ShopPurchase limited by GP (350 GP / 100 = 3 buys; 10 Tokens / 2 = 5 buys; limit = 10 -> 3 buys = 15 RareSeed)
    let mut p_shop = PlayerProfile::default();
    p_shop.owned_pool.set_currency(GOLD, 350);
    p_shop.owned_pool.set_bank_quantity("MelvorBase:Token", 10);

    let runner = SimRunner::new(Arc::clone(&catalog), p_shop.clone());
    let mut req_shop = ChainRequest::new(
        p_shop.clone(),
        ChainTarget::Item {
            item_id: "MelvorBase:RareSeed".into(),
        },
    );
    req_shop.mode = CalcMode::MaxFromStock;
    req_shop.objective = ObjectiveMetric::FastestTime;
    let rep_shop = runner
        .run_chain_two_stage(&req_shop, &SimJobToken::new(), |_| {})
        .unwrap();
    assert!(
        (rep_shop.output_quantity - 15.0).abs() < 1e-6,
        "MaxFromStock root ShopPurchase must buy 3 packs = 15 RareSeed, got {}",
        rep_shop.output_quantity
    );
    assert!(
        (rep_shop.direct_gp - 300.0).abs() < 1e-6,
        "expected 300 GP spent, got {}",
        rep_shop.direct_gp
    );

    // Part A2: ShopPurchase limited by remaining buy limit (default 10 - already bought 8 = 2 buys = 10 RareSeed)
    let mut p_limit = p_shop;
    p_limit.owned_pool.set_currency(GOLD, 10_000);
    p_limit
        .owned_pool
        .set_bank_quantity("MelvorBase:Token", 100);
    p_limit.set_shop_purchase("MelvorBase:BuyRareSeedPack", 8);
    let mut req_limit = ChainRequest::new(
        p_limit,
        ChainTarget::Item {
            item_id: "MelvorBase:RareSeed".into(),
        },
    );
    req_limit.mode = CalcMode::MaxFromStock;
    req_limit.objective = ObjectiveMetric::FastestTime;
    let rep_limit = runner
        .run_chain_two_stage(&req_limit, &SimJobToken::new(), |_| {})
        .unwrap();
    assert!(
        (rep_limit.output_quantity - 10.0).abs() < 1e-6,
        "MaxFromStock root ShopPurchase must honor remaining_shop_purchases (2 buys = 10), got {}",
        rep_limit.output_quantity
    );

    // Part A3: ShopPurchase whose item cost (`Token`) can be crafted from banked `Shard`s
    let mut c_conv = (*catalog).clone();
    c_conv
        .skills
        .insert(SMITHING.into(), mk_skill(SMITHING, "Smithing"));
    c_conv.items.insert(
        "MelvorBase:Shard".into(),
        mk_item("MelvorBase:Shard", "Shard", 1),
    );
    c_conv.artisan_recipes.insert(
        "MelvorBase:ForgeToken".into(),
        ArtisanRecipe {
            id: "MelvorBase:ForgeToken".into(),
            skill_id: SMITHING.into(),
            display_name: "Forge Token".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Shard".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:Token".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c_conv.acquisition_index = AcquisitionIndex::build(&c_conv);
    let mut p_conv = PlayerProfile::default();
    p_conv.set_skill_level(SMITHING, 1);
    p_conv.owned_pool.set_currency(GOLD, 10_000);
    // 2 banked Tokens + 6 banked Shards -> 8 total Tokens -> 4 packs * 5 = 20 RareSeed!
    p_conv.owned_pool.set_bank_quantity("MelvorBase:Token", 2);
    p_conv.owned_pool.set_bank_quantity("MelvorBase:Shard", 6);
    let runner_conv = SimRunner::new(Arc::new(c_conv), p_conv.clone());
    let mut req_conv = ChainRequest::new(
        p_conv,
        ChainTarget::Item {
            item_id: "MelvorBase:RareSeed".into(),
        },
    );
    req_conv.mode = CalcMode::MaxFromStock;
    req_conv.objective = ObjectiveMetric::FastestTime;
    let rep_conv = runner_conv
        .run_chain_two_stage(&req_conv, &SimJobToken::new(), |_| {})
        .unwrap();
    assert!(
        (rep_conv.output_quantity - 20.0).abs() < 1e-6,
        "MaxFromStock root ShopPurchase with convertible Token child must buy 4 packs = 20 RareSeed, got {}",
        rep_conv.output_quantity
    );
    assert!(
        (rep_conv.direct_gp - 400.0).abs() < 1e-6,
        "expected 400 GP spent for 4 packs, got {}",
        rep_conv.direct_gp
    );
}

fn find_node_by_item<'a>(node: &'a NodeReport, item_id: &str) -> Option<&'a NodeReport> {
    if node.item_id == item_id {
        return Some(node);
    }
    for ch in &node.children {
        if let Some(found) = find_node_by_item(ch, item_id) {
            return Some(found);
        }
    }
    None
}

/// Bug 7 (Wave 6 P1 #1): `finite_consumables::build_projection` must decrement
/// `seg_profile.woodcutting_overgrowth` across finite segments so post-depletion segments
/// and `tail_seg` do not double-count Bush Overgrowth, and `rate_with_spent` must evaluate
/// per-segment `seg.goal_rate` (including `seg.is_initial_charged`, with finite `cap` using
/// `seg_duration = seg_h`) for `ItemStatistic` and `ActionGainItemValue` overgrowth goals.
#[test]
fn bug7_finite_consumable_overgrowth_no_double_count_and_exact_segment_cap() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(WOODCUTTING.into(), mk_skill(WOODCUTTING, "Woodcutting"));
    c.currencies
        .insert(GOLD.into(), mk_currency(GOLD, "Gold Pieces", "GP"));
    c.items.insert(
        "MelvorBase:Berry".into(),
        mk_item("MelvorBase:Berry", "Berry", 10),
    );
    // Finite Deplete potion: -50% WoodcuttingAction interval (2s/cut charged vs 4s/cut unbuffed),
    // burning 1 charge per tree/bush cut.
    c.items.insert(
        "MelvorBase:ChopPot".into(),
        mk_deplete_potion(
            "MelvorBase:ChopPot",
            "Chop Potion",
            "MelvorBase:WoodcuttingCutTree",
            vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:WoodcuttingAction".into(),
                    name: "PercentInterval".into(),
                },
                value: -0.5,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
        ),
    );
    // Bush recipe: 1 HP, 4s/cut unbuffed (900 cuts/hr), 2s/cut charged (1800 cuts/hr), 1 Berry/cut base.
    c.woodcutting_recipes.insert(
        "MelvorBase:BerryBush".into(),
        WoodcuttingRecipe {
            id: "MelvorBase:BerryBush".into(),
            display_name: "Berry Bush".into(),
            icon: String::new(),
            category: Some("MelvorBase:Bushes".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 4_000.0,
            product: ItemQty {
                item_id: "MelvorBase:Berry".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Overgrowth effect: +2 FlatProductQuantity (3 Berries/cut while overgrown, 1/cut after).
    c.overgrowth_effects.insert(
        "MelvorBase:LushGrowth".into(),
        OvergrowthEffect {
            id: "MelvorBase:LushGrowth".into(),
            display_name: "Lush Growth".into(),
            icon: String::new(),
            applies_to_category: "MelvorBase:Bushes".into(),
            bonuses: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:WoodcuttingAction".into(),
                    name: "FlatProductQuantity".into(),
                },
                value: 2.0,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
        },
    );

    let cat_id = "MelvorBase:WcCat";
    mk_rank_and_cat(&mut c, WOODCUTTING, cat_id, 10);

    let mk_profile = |pot_charges: u64, og_charges: u32| {
        let mut p = PlayerProfile::default();
        p.set_skill_level(WOODCUTTING, 1);
        p.owned_pool
            .set_bank_quantity("MelvorBase:ChopPot", pot_charges);
        p.owned_pool
            .set_consumable_quantity("MelvorBase:ChopPot", pot_charges);
        p.skill_loadouts.insert(
            WOODCUTTING.into(),
            SkillLoadout {
                potion: Some(ConsumableSlotConfig::new(
                    "MelvorBase:ChopPot",
                    DepletionMode::Deplete,
                )),
                ..SkillLoadout::default()
            },
        );
        if og_charges > 0 {
            p.woodcutting_overgrowth.insert(
                "MelvorBase:BerryBush".into(),
                BTreeMap::from([("MelvorBase:LushGrowth".into(), og_charges)]),
            );
        }
        p
    };

    // Subcase A & B: 5 overgrowth charges (< 10 potion charges).
    // Seg 0 (10 cuts @ 2s = 20s): 5 overgrown * 3 + 5 normal * 1 = 20 Berries.
    // Tail (80 cuts @ 4s = 320s): 80 normal * 1 = 80 Berries (0 overgrowth left!).
    // Exact total = 340s = 340 / 3600 h for BOTH ItemStatistic (100 Berries) and ActionGainItemValue (1000 GP).
    let tasks_expiring_in_seg0: [(&str, Option<serde_json::Value>, Option<serde_json::Value>); 2] = [
        (
            "MelvorBase:BerryItemTask",
            None,
            Some(json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": {
                    "Statistic": "MelvorBase:WoodcuttingItemGained",
                    "Item": "MelvorBase:Berry",
                    "Value": 100.0
                }
            })),
        ),
        (
            "MelvorBase:BerryValueTask",
            Some(json!({
                "Type": "MelvorBase:ActionGainItemValue",
                "Data": {
                    "Currency": GOLD,
                    "Item": "MelvorBase:Berry",
                    "MaxProgress": 1000.0
                }
            })),
            None,
        ),
    ];
    for (tid, goal, cond_goal) in tasks_expiring_in_seg0 {
        let mut cat = c.clone();
        cat.mastery_guild_tasks.insert(
            tid.into(),
            MasteryGuildTask {
                id: tid.into(),
                skill_id: Some(WOODCUTTING.into()),
                category: cat_id.into(),
                custom_description: None,
                goal,
                condition_goal: cond_goal,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        cat.acquisition_index = AcquisitionIndex::build(&cat);
        let req = MasteryRushRequest {
            profile: mk_profile(10, 5),
            skill_id: WOODCUTTING.into(),
            target_rank_id: Some(format!("{WOODCUTTING}:Rank1")),
            use_bank_stock: true,
            include_locked: false,
            min_thieving_success_chance: None,
        };
        let report = plan_mastery_rush(&cat, &req, None, &SimJobToken::new()).unwrap();
        let row = report
            .all_tasks
            .iter()
            .find(|r| r.task_id == tid)
            .expect("task row");
        assert_eq!(row.status, MasteryTaskStatus::Ready, "{tid}");
        let expected_h = 340.0 / 3_600.0;
        assert!(
            (row.estimated_hours - expected_h).abs() < 1e-4,
            "{tid} (5 og, 10 pot): expected 340s ({expected_h:.6}h), got {:.2}s ({:.6}h)",
            row.estimated_hours * 3_600.0,
            row.estimated_hours
        );
    }

    // Subcase C: 15 overgrowth charges (> 10 potion charges).
    // Seg 0 (10 cuts @ 2s = 20s): 10 overgrown * 3 = 30 Berries -> 5 overgrowth charges left for tail!
    // Tail: 5 overgrown * 3 = 15 Berries @ 4s (20s) + 55 normal * 1 = 55 Berries @ 4s (220s) = 240s.
    // Exact total = 260s = 260 / 3600 h (double-counting all 15 in tail would wrongly give 180s!).
    {
        let mut cat = c.clone();
        cat.mastery_guild_tasks.insert(
            "MelvorBase:SpanningTask".into(),
            MasteryGuildTask {
                id: "MelvorBase:SpanningTask".into(),
                skill_id: Some(WOODCUTTING.into()),
                category: cat_id.into(),
                custom_description: None,
                goal: None,
                condition_goal: Some(json!({
                    "Type": "MelvorBase:ItemStatistic",
                    "Data": {
                        "Statistic": "MelvorBase:WoodcuttingItemGained",
                        "Item": "MelvorBase:Berry",
                        "Value": 100.0
                    }
                })),
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        cat.acquisition_index = AcquisitionIndex::build(&cat);
        let req = MasteryRushRequest {
            profile: mk_profile(10, 15),
            skill_id: WOODCUTTING.into(),
            target_rank_id: Some(format!("{WOODCUTTING}:Rank1")),
            use_bank_stock: true,
            include_locked: false,
            min_thieving_success_chance: None,
        };
        let report = plan_mastery_rush(&cat, &req, None, &SimJobToken::new()).unwrap();
        let row = report
            .all_tasks
            .iter()
            .find(|r| r.task_id == "MelvorBase:SpanningTask")
            .expect("spanning task row");
        assert_eq!(row.status, MasteryTaskStatus::Ready);
        let expected_h = 260.0 / 3_600.0;
        assert!(
            (row.estimated_hours - expected_h).abs() < 1e-4,
            "spanning (15 og, 10 pot): expected 260s ({expected_h:.6}h), got {:.2}s ({:.6}h)",
            row.estimated_hours * 3_600.0,
            row.estimated_hours
        );
    }

    // Subcase D: Incidental progress (`duration > 0.0` branch in `rate_with_spent`).
    // Primary fast task: Cut 30 BerryBush (10*2s + 20*4s = 100s), with 5 og + 10 pot.
    // Incidental task: Gain 100 Berries.
    // During those 100s, player gains 5*3 + 5*1 + 20*1 = 40 Berries (remaining = 60 Berries @ 4s = 240s).
    // Total plan hours across both tasks = 100s + 240s = 340s!
    {
        let mut cat = c;
        cat.mastery_guild_tasks.insert(
            "MelvorBase:Cut30".into(),
            mk_task(
                "MelvorBase:Cut30",
                WOODCUTTING,
                cat_id,
                json!({
                    "Type": "MelvorBase:WoodcuttingCutTree",
                    "Data": { "Recipe": "MelvorBase:BerryBush", "MaxProgress": 30.0 }
                }),
            ),
        );
        cat.mastery_guild_tasks.insert(
            "MelvorBase:Gain100".into(),
            MasteryGuildTask {
                id: "MelvorBase:Gain100".into(),
                skill_id: Some(WOODCUTTING.into()),
                category: cat_id.into(),
                custom_description: None,
                goal: None,
                condition_goal: Some(json!({
                    "Type": "MelvorBase:ItemStatistic",
                    "Data": {
                        "Statistic": "MelvorBase:WoodcuttingItemGained",
                        "Item": "MelvorBase:Berry",
                        "Value": 100.0
                    }
                })),
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        cat.acquisition_index = AcquisitionIndex::build(&cat);
        let req = MasteryRushRequest {
            profile: mk_profile(10, 5),
            skill_id: WOODCUTTING.into(),
            target_rank_id: Some(format!("{WOODCUTTING}:Rank1")),
            use_bank_stock: true,
            include_locked: false,
            min_thieving_success_chance: None,
        };
        let report = plan_mastery_rush(&cat, &req, None, &SimJobToken::new()).unwrap();
        assert_eq!(report.recommended_steps.len(), 2);
        let total_s: f64 = report
            .recommended_steps
            .iter()
            .map(|s| s.estimated_hours * 3_600.0)
            .sum();
        assert!(
            (total_s - 340.0).abs() < 1.0,
            "incidental progress over 100s (5 og, 10 pot) must yield 40 Berries leaving 240s (total 340s), got {total_s:.2}s (steps={:?})",
            report
                .recommended_steps
                .iter()
                .map(|s| (&s.task_id, s.estimated_hours * 3_600.0))
                .collect::<Vec<_>>()
        );
    }
}

/// Bug 8 (Wave 6 P1 #2): `resolve_pending_passive_nodes` must deposit `deferred_passive_surplus`
/// into `byproduct_pool` under `nidx` (the passive child) rather than `entry.parent_idx`, so:
/// (A) `discard_unfunded_production` on an unfunded parent does not wipe genuinely harvested
/// passive child stock, and
/// (B) on a funded parent, `surplus_gp` and `keep_byproduct` attribution belong to the passive child.
#[test]
fn bug8_deferred_passive_surplus_attributed_to_passive_child() {
    let build_catalog = |include_unobtainable: bool| {
        let mut c = GameCatalog::default();
        c.skills
            .insert(SMITHING.into(), mk_skill(SMITHING, "Smithing"));
        c.skills
            .insert(FARMING.into(), mk_skill(FARMING, "Farming"));
        c.currencies
            .insert(GOLD.into(), mk_currency(GOLD, "Gold Pieces", "GP"));

        c.items
            .insert("test:Herb".into(), mk_item("test:Herb", "Herb", 25));
        c.items.insert(
            "test:UnobtainableGem".into(),
            mk_item("test:UnobtainableGem", "Unobtainable Gem", 100),
        );
        c.items
            .insert("test:Elixir".into(), mk_item("test:Elixir", "Elixir", 500));

        // 100% PreservationChance so Artisan crafts require 2 Herb upfront (demanding passive harvest)
        // while consuming 0 Herb (`actual = 0 < required = 2` -> `deferred_passive_surplus` fires!).
        c.shop_purchases.insert(
            "test:PreserveAll".into(),
            ShopPurchase {
                id: "test:PreserveAll".into(),
                display_name: "Preserve All".into(),
                icon: String::new(),
                description: None,
                subcategory: "test:Shop".into(),
                costs: CostBundle::default(),
                allow_bulk_purchase: false,
                default_buy_limit: 1,
                provides: ShopProvides {
                    bonuses: Some(ModifierBundle {
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:ArtisanAction".into(),
                                name: "PreservationChance".into(),
                            },
                            value: 1.0,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        ..ModifierBundle::default()
                    }),
                    ..ShopProvides::default()
                },
                requirements: vec![],
                display_requirements: vec![],
            },
        );

        c.farming_categories.insert(
            "test:HerbCat".into(),
            FarmingCategory {
                id: "test:HerbCat".into(),
                display_name: "Herb Patch".into(),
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
        c.farming_plots.insert(
            "test:HerbPlot".into(),
            FarmingPlot {
                id: "test:HerbPlot".into(),
                display_name: "Herb Plot".into(),
                category: "test:HerbCat".into(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        c.farming_recipes.insert(
            "test:GrowHerb".into(),
            FarmingRecipe {
                id: "test:GrowHerb".into(),
                display_name: "Grow Herb".into(),
                icon: String::new(),
                category: "test:HerbCat".into(),
                base_experience: 10.0,
                base_interval: 60_000.0,
                product: ItemQty {
                    item_id: "test:Herb".into(),
                    quantity: 2,
                },
                ingredients: CostBundle::default(),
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

        let mut items = vec![ItemQty {
            item_id: "test:Herb".into(),
            quantity: 2,
        }];
        if include_unobtainable {
            items.push(ItemQty {
                item_id: "test:UnobtainableGem".into(),
                quantity: 1,
            });
        }
        c.artisan_recipes.insert(
            "test:MakeElixir".into(),
            ArtisanRecipe {
                id: "test:MakeElixir".into(),
                skill_id: SMITHING.into(),
                display_name: "Make Elixir".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 2_000.0,
                steps: 1,
                ingredients: CostBundle {
                    items,
                    currencies: vec![],
                },
                products: vec![ChanceItemQty {
                    item_id: "test:Elixir".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
                goal_categories: vec![],
            },
        );
        c.acquisition_index = AcquisitionIndex::build(&c);
        Arc::new(c)
    };

    let mk_profile = || {
        let mut p = PlayerProfile::default();
        p.set_skill_level(SMITHING, 1);
        p.set_skill_level(FARMING, 1);
        p.shop_purchases.insert("test:PreserveAll".into(), 1);
        p.farming.unlocked_plots.insert("test:HerbPlot".into());
        p.sync_unlock_mirrors();
        p
    };

    // Part A: Unfunded parent (missing UnobtainableGem). Passive Farming child genuinely harvests
    // 2 Herb, which must survive `discard_unfunded_production` in `net_surplus_byproducts`!
    {
        let cat = build_catalog(true);
        let p = mk_profile();
        let runner = SimRunner::new(Arc::clone(&cat), p.clone());
        let mut req = ChainRequest::new(
            p,
            ChainTarget::Item {
                item_id: "test:Elixir".into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(1);
        req.objective = ObjectiveMetric::FastestTime;
        req.stage1_trials = 1;
        req.stage2_trials = 1;
        req.use_bank_for_submaterials = true;
        let rep = runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .expect("unfunded parent chain");
        assert!(
            rep.root.qty_produced < 0.5,
            "Elixir must be unfunded, got {}",
            rep.root.qty_produced
        );
        let herb_node = find_node_by_item(&rep.root, "test:Herb").expect("Herb passive child");
        assert!(
            herb_node.qty_farmed >= 2.0 - 1e-6,
            "passive Farming child must harvest 2 Herb, got {}",
            herb_node.qty_farmed
        );
        let herb_surplus = rep
            .net_surplus_byproducts
            .get("test:Herb")
            .copied()
            .unwrap_or(0.0);
        assert!(
            herb_surplus >= 2.0 - 1e-6,
            "unfunded parent must NOT wipe deferred passive child surplus Herb from byproduct_pool (got {herb_surplus})"
        );
    }

    // Part B: Funded parent. Preserved passive Herb surplus GP must be attributed to the passive
    // Herb child node (NOT root Elixir), and a path-qualified `keep_byproduct` override on
    // `"test:Elixir/test:Herb"` must silence `byproduct_gp`!
    {
        let cat = build_catalog(false);
        let p = mk_profile();
        let runner = SimRunner::new(Arc::clone(&cat), p.clone());
        let mut req = ChainRequest::new(
            p.clone(),
            ChainTarget::Item {
                item_id: "test:Elixir".into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(1);
        req.objective = ObjectiveMetric::FastestTime;
        req.stage1_trials = 1;
        req.stage2_trials = 1;
        req.use_bank_for_submaterials = true;
        let rep = runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .expect("funded parent chain");
        let herb_node = find_node_by_item(&rep.root, "test:Herb").expect("Herb passive child");
        assert!(
            rep.root.surplus_gp.abs() < 1e-6,
            "parent Elixir must NOT receive passive child Herb's surplus_gp, got {}",
            rep.root.surplus_gp
        );
        assert!(
            (herb_node.surplus_gp - 50.0).abs() < 1e-6,
            "passive child Herb must receive surplus_gp = 2 * 25 = 50 GP, got {}",
            herb_node.surplus_gp
        );

        let mut req_keep = req;
        req_keep.node_overrides.insert(
            "test:Elixir/test:Herb".into(),
            ChainNodeOverride {
                keep_byproduct: Some(true),
                ..ChainNodeOverride::default()
            },
        );
        let rep_keep = runner
            .run_chain_two_stage(&req_keep, &SimJobToken::new(), |_| {})
            .expect("funded parent chain with keep_byproduct");
        assert!(
            rep_keep.byproduct_gp.abs() < 1e-6,
            "path-qualified keep_byproduct on passive child must be honored for deferred_passive_surplus, got byproduct_gp={}",
            rep_keep.byproduct_gp
        );
    }
}

/// Bug 9 (Wave 6 P2 #3): `source_would_cycle` must accept and forward `path_key` at all
/// callers (`chain/stock.rs`, `chain/stock/mix.rs`, `runner/sourcing.rs`) so path-qualified
/// overrides equipping cyclic `SelfSustain` access consumables or passive foods are pruned.
#[test]
fn bug9_source_would_cycle_respects_path_key_in_stock_mix_and_sourcing() {
    // Part A: `chain/stock.rs` + `chain/stock/mix.rs` under `CalcMode::MaxFromStock` with
    // `no_bank_consumables = true`.
    // Root `test:RootPot` is crafted from `1x test:Mid` (`MakeRoot`).
    // `test:Mid` has two artisan conversions:
    //   - `MakeMidCyclic`: 1x RawA -> 1x Mid, requires ToolbeltItemEquipped(Smithing, RootPot)
    //     (10 RawA in bank, so looks higher-capacity unless cycle-pruned via path_key!)
    //   - `MakeMidSafe`: 1x RawB -> 1x Mid (4 RawB in bank, no access requirement).
    // Path-qualified override `"test:RootPot/test:Mid"` equips `RootPot` as `SelfSustain` potion,
    // making `MakeMidCyclic` cyclic ONLY along `"test:RootPot/test:Mid"`!
    {
        let mut c = GameCatalog::default();
        c.skills
            .insert(SMITHING.into(), mk_skill(SMITHING, "Smithing"));
        c.currencies
            .insert(GOLD.into(), mk_currency(GOLD, "Gold Pieces", "GP"));
        c.items
            .insert("test:Mid".into(), mk_item("test:Mid", "Mid", 10));
        c.items
            .insert("test:RawA".into(), mk_item("test:RawA", "Raw A", 5));
        c.items
            .insert("test:RawB".into(), mk_item("test:RawB", "Raw B", 5));
        c.items.insert(
            "test:RootPot".into(),
            mk_deplete_potion(
                "test:RootPot",
                "Root Potion",
                "MelvorBase:ArtisanCreateRecipe",
                vec![],
            ),
        );

        c.artisan_recipes.insert(
            "test:MakeRoot".into(),
            ArtisanRecipe {
                id: "test:MakeRoot".into(),
                skill_id: SMITHING.into(),
                display_name: "Make Root".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 2_000.0,
                steps: 1,
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "test:Mid".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                products: vec![ChanceItemQty {
                    item_id: "test:RootPot".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
                goal_categories: vec![],
            },
        );
        c.artisan_recipes.insert(
            "test:MakeMidCyclic".into(),
            ArtisanRecipe {
                id: "test:MakeMidCyclic".into(),
                skill_id: SMITHING.into(),
                display_name: "Make Mid Cyclic".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 1_000.0,
                steps: 1,
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "test:RawA".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                products: vec![ChanceItemQty {
                    item_id: "test:Mid".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::ToolbeltItemEquipped {
                        skill_id: SMITHING.into(),
                        item_id: "test:RootPot".into(),
                        quantity: 1,
                    },
                }],
                display_requirements: vec![],
                goal_categories: vec![],
            },
        );
        c.artisan_recipes.insert(
            "test:MakeMidSafe".into(),
            ArtisanRecipe {
                id: "test:MakeMidSafe".into(),
                skill_id: SMITHING.into(),
                display_name: "Make Mid Safe".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 2_000.0,
                steps: 1,
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "test:RawB".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                products: vec![ChanceItemQty {
                    item_id: "test:Mid".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
                goal_categories: vec![],
            },
        );
        c.acquisition_index = AcquisitionIndex::build(&c);

        let mut p = PlayerProfile::default();
        p.set_skill_level(SMITHING, 1);
        p.owned_pool.set_bank_quantity("test:RawA", 10);
        p.owned_pool.set_bank_quantity("test:RawB", 4);
        // Equip RootPot on base loadout so MakeMidCyclic's ToolbeltItemEquipped requirement is unlocked,
        // while the path-qualified override `"test:RootPot/test:Mid"` sets it to SelfSustain.
        p.owned_pool.set_bank_quantity("test:RootPot", 20);
        p.owned_pool.set_consumable_quantity("test:RootPot", 20);
        let mut base_lo = SkillLoadout {
            potion: Some(ConsumableSlotConfig::new(
                "test:RootPot",
                DepletionMode::Deplete,
            )),
            ..SkillLoadout::default()
        };
        base_lo
            .toolbelt
            .insert("MelvorBase:Potion".into(), "test:RootPot".into());
        p.skill_loadouts.insert(SMITHING.into(), base_lo);

        let mut path_lo = SkillLoadout {
            potion: Some(ConsumableSlotConfig::new(
                "test:RootPot",
                DepletionMode::SelfSustain,
            )),
            ..SkillLoadout::default()
        };
        path_lo
            .toolbelt
            .insert("MelvorBase:Potion".into(), "test:RootPot".into());

        let runner = SimRunner::new(Arc::new(c), p.clone());
        let mut req = ChainRequest::new(
            p,
            ChainTarget::Item {
                item_id: "test:RootPot".into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(4);
        req.objective = ObjectiveMetric::FastestTime;
        req.stage1_trials = 1;
        req.stage2_trials = 1;
        req.use_bank_for_submaterials = true;
        req.node_overrides.insert(
            "test:RootPot/test:Mid".into(),
            ChainNodeOverride {
                loadout: Some(path_lo),
                ..ChainNodeOverride::default()
            },
        );

        let rep = runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .expect("TargetQuantity chain with path-cyclic access consumable");
        assert!(
            (rep.output_quantity - 4.0).abs() < 1e-6,
            "stock pricing/selection must prune path-cyclic MakeMidCyclic and produce 4 via MakeMidSafe, got {}",
            rep.output_quantity
        );
        let has_cyclic = rep
            .root
            .children
            .iter()
            .any(|ch| ch.source_id.contains("MakeMidCyclic"));
        assert!(
            !has_cyclic,
            "MakeMidCyclic must NOT be selected or supplemented as a StockSupplement branch: {:?}",
            rep.root
                .children
                .iter()
                .map(|c| &c.source_id)
                .collect::<Vec<_>>()
        );
    }

    // Part B: `runner/sourcing.rs` safety/exhaustion fallback discovery must pass
    // `Some(&node.node_path_key)` to `source_would_cycle` so a path-qualified override equipping
    // `test:RootFood` as `SelfSustain` passive food on `"test:RootFood/test:Mid"` prunes the cyclic
    // Thieving alternative rather than selecting it.
    {
        let mut c = GameCatalog::default();
        c.skills
            .insert(SMITHING.into(), mk_skill(SMITHING, "Smithing"));
        c.skills
            .insert(THIEVING.into(), mk_skill(THIEVING, "Thieving"));
        c.currencies
            .insert(GOLD.into(), mk_currency(GOLD, "Gold Pieces", "GP"));

        let mut root_food = mk_item("test:RootFood", "Root Food", 10);
        root_food.capabilities.food = Some(FoodCapability {
            base_healing: 25,
            bonuses: Some(ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:ThievingAction".into(),
                        name: "PercentInterval".into(),
                    },
                    value: -0.1,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..ModifierBundle::default()
            }),
            bonuses_component: None,
        });
        c.items.insert("test:RootFood".into(), root_food);
        c.items
            .insert("test:Mid".into(), mk_item("test:Mid", "Mid", 10));
        c.items
            .insert("test:Scarce".into(), mk_item("test:Scarce", "Scarce", 5));

        c.artisan_recipes.insert(
            "test:MakeRootFood".into(),
            ArtisanRecipe {
                id: "test:MakeRootFood".into(),
                skill_id: SMITHING.into(),
                display_name: "Make Root Food".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 2_000.0,
                steps: 1,
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "test:Mid".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                products: vec![ChanceItemQty {
                    item_id: "test:RootFood".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
                goal_categories: vec![],
            },
        );
        // Bank-limited artisan source for Mid (only 1 Scarce in bank; cannot meet TargetQuantity(3)).
        c.artisan_recipes.insert(
            "test:MakeMidFromScarce".into(),
            ArtisanRecipe {
                id: "test:MakeMidFromScarce".into(),
                skill_id: SMITHING.into(),
                display_name: "Make Mid From Scarce".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 1_000.0,
                steps: 1,
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "test:Scarce".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                products: vec![ChanceItemQty {
                    item_id: "test:Mid".into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
                goal_categories: vec![],
            },
        );
        // Thieving source for Mid: deals damage -> checks path-qualified SelfSustain passive food!
        c.thieving_recipes.insert(
            "test:ThieveMid".into(),
            ThievingRecipe {
                id: "test:ThieveMid".into(),
                display_name: "Thieve Mid".into(),
                icon: String::new(),
                category: "test:Cat".into(),
                recipe_type: None,
                base_experience: 10.0,
                base_interval: 1_000.0,
                stages: 1,
                damage: 5,
                perception: 0.0,
                base_currency_loot_chance: 0.0,
                currency_reward: None,
                base_common_loot_chance: 1.0,
                common_drop_table: vec![WeightedItemDrop {
                    item_id: "test:Mid".into(),
                    weight: 100.0,
                    min_quantity: 1,
                    max_quantity: 1,
                }],
                base_rare_loot_chance: 0.0,
                rare_drop_table: vec![],
                completion_drop_table: vec![],
                heist_bonuses: vec![],
                requirements: vec![],
                access_requirements: vec![],
                display_requirements: vec![],
            },
        );
        c.acquisition_index = AcquisitionIndex::build(&c);

        let mut p = PlayerProfile::default();
        p.set_skill_level(SMITHING, 50);
        p.set_skill_level(THIEVING, 50);
        p.set_skill_level("MelvorBase:Hitpoints", 50);
        p.owned_pool.set_bank_quantity("test:Scarce", 1);

        let path_lo = SkillLoadout {
            food: Some(ConsumableSlotConfig::new(
                "test:RootFood",
                DepletionMode::SelfSustain,
            )),
            ..SkillLoadout::default()
        };

        let runner = SimRunner::new(Arc::new(c), p.clone());
        let mut req = ChainRequest::new(
            p,
            ChainTarget::Item {
                item_id: "test:RootFood".into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(3);
        req.objective = ObjectiveMetric::FastestTime;
        req.stage1_trials = 1;
        req.stage2_trials = 1;
        req.use_bank_for_submaterials = true;
        req.node_overrides.insert(
            "test:RootFood/test:Mid".into(),
            ChainNodeOverride {
                loadout: Some(path_lo),
                ..ChainNodeOverride::default()
            },
        );

        let rep = runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .expect("chain with exhausted bank and path-cyclic ThieveMid");
        let mid_node = find_node_by_item(&rep.root, "test:Mid").expect("Mid node");
        assert!(
            mid_node.source_id.contains("MakeMidFromScarce"),
            "sourcing fallback must prune path-cyclic ThieveMid via node_path_key and keep MakeMidFromScarce, got {}",
            mid_node.source_id
        );
    }
}
