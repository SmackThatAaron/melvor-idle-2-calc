use std::collections::BTreeMap;
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, ChanceItemQty, ComponentModifier, CostBundle, Currency, CurrencyQty,
    FarmingPlot, FarmingRecipe, FoodCapability, GameCatalog, Item, ItemCapabilities, ItemQty,
    MasteryGuildCategory, MasteryGuildRank, MasteryGuildTask, MiningRecipe, ModifierBundle,
    OpenableCapability, Quest, QuestStep, QuestStepTask, QuestVisualRequirements, ShopProvides,
    ShopPurchase, Skill, StatKey, ThievingRecipe, ToolbeltCapability, ToolbeltSlot, TypedData,
    WeightedItemDrop, WoodcuttingRecipe,
};
use mi2_sim::chain::{
    CalcMode, ChainNodeOverride, ChainRequest, ChainTarget, NodeReport, ObjectiveMetric,
};
use mi2_sim::mastery::{MasteryRushRequest, MasteryTaskStatus, plan_mastery_rush};
use mi2_sim::optimizer::{AutoEquipGoal, AutoEquipTarget, auto_equip_best_owned};
use mi2_sim::quests::{QuestProgressionRequest, plan_quest_progression};
use mi2_sim::runner::{SimJobToken, SimRunner};
use mi2_sim::seeds::{SeedFinderRequest, SeedTargetQty, plan_seed_finder};
use mi2_sim::skills::SkillActionTarget;
use serde_json::json;

const GOLD: &str = "MelvorBase:GoldPieces";
const SLAYER_COINS: &str = "MelvorBase:SlayerCoins";
const SMITHING: &str = "MelvorBase:Smithing";
const MINING: &str = "MelvorBase:Mining";
const WOODCUTTING: &str = "MelvorBase:Woodcutting";
const THIEVING: &str = "MelvorBase:Thieving";
const FARMING: &str = "MelvorBase:Farming";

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

fn find_node_by_path<'a>(node: &'a NodeReport, path_key: &str) -> Option<&'a NodeReport> {
    if node.node_path_key == path_key {
        return Some(node);
    }
    for ch in &node.children {
        if let Some(found) = find_node_by_path(ch, path_key) {
            return Some(found);
        }
    }
    None
}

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

fn mk_potion(id: &str, name: &str, consumes_kind: &str, modifiers: Vec<ComponentModifier>) -> Item {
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

fn mk_bonus_food(id: &str, name: &str, modifiers: Vec<ComponentModifier>) -> Item {
    let mut item = mk_item(id, name, 10);
    item.capabilities.food = Some(FoodCapability {
        base_healing: 25,
        bonuses: Some(ModifierBundle {
            component: modifiers,
            ..ModifierBundle::default()
        }),
        bonuses_component: None,
    });
    item
}

/// P2 #1: `slot_available_stock` must honor `loadout.food` `quantity_override` for Deplete food.
#[test]
fn p2_1_mastery_food_slot_quantity_override_caps_finite_segment() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(SMITHING.into(), mk_skill(SMITHING, "Smithing"));
    c.currencies
        .insert(GOLD.into(), mk_currency(GOLD, "Gold Pieces", "GP"));
    c.items
        .insert("test:Widget".into(), mk_item("test:Widget", "Widget", 10));

    let mut speed_food = mk_bonus_food(
        "test:SpeedPie",
        "Speed Pie",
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
    );
    speed_food.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:Food".into(),
        requirements: vec![],
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:ArtisanCreateRecipe".into(),
            data: json!({}),
        }],
    });
    c.items.insert("test:SpeedPie".into(), speed_food);

    c.artisan_recipes.insert(
        "test:Craft".into(),
        ArtisanRecipe {
            id: "test:Craft".into(),
            skill_id: SMITHING.into(),
            display_name: "Craft".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 3_600.0,
            steps: 1,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "test:Widget".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c.mastery_guild_categories.insert(
        "test:Cat".into(),
        MasteryGuildCategory {
            id: "test:Cat".into(),
            display_name: "Cat".into(),
            icon: String::new(),
            base_points: 10,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_ranks.insert(
        "test:Rank1".into(),
        MasteryGuildRank {
            id: "test:Rank1".into(),
            skill_id: Some(SMITHING.into()),
            display_name: "Rank 1".into(),
            point_percent_required: 1.0,
        },
    );
    c.mastery_guild_tasks.insert(
        "test:Task1".into(),
        MasteryGuildTask {
            id: "test:Task1".into(),
            skill_id: Some(SMITHING.into()),
            category: "test:Cat".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ArtisanCreateRecipe",
                "Data": { "Recipe": "test:Craft", "MaxProgress": 10.0 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(SMITHING, 1);
    profile.owned_pool.set_bank_quantity("test:SpeedPie", 100);
    let mut food_slot = ConsumableSlotConfig::new("test:SpeedPie", DepletionMode::Deplete);
    food_slot.quantity_override = Some(2);
    let mut lo = SkillLoadout {
        food: Some(food_slot),
        ..Default::default()
    };
    lo.toolbelt
        .insert("MelvorBase:Food".into(), "test:SpeedPie".into());
    profile.skill_loadouts.insert(SMITHING.into(), lo);

    let report = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile,
            skill_id: SMITHING.into(),
            target_rank_id: Some("test:Rank1".into()),
            use_bank_stock: true,
            include_locked: false,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .expect("mastery rush");
    let row = report
        .all_tasks
        .iter()
        .find(|s| s.task_id == "test:Task1")
        .expect("Task1 row");
    assert_eq!(row.status, MasteryTaskStatus::Ready);
    // 2 crafts at 1.8s (3.6s) + 8 crafts at 3.6s (28.8s) = 32.4s = 0.009h.
    // Without food quantity_override honored, all 10 crafts would run at 1.8s = 18.0s = 0.005h!
    assert!(
        (row.estimated_hours - 0.009).abs() < 1e-4,
        "food quantity_override=2 must cap charged segment to 2 crafts (expected ~0.009h, got {}h)",
        row.estimated_hours
    );
}

/// P2 #5: `source_cycle_checked` must pass `path_key` to `find_override(req, path_key, item_id)`
/// so path-qualified `node_overrides["A/B"]` are respected during Stage 1 cycle pruning.
#[test]
fn p2_5_chain_stage1_cycle_pruning_respects_path_qualified_override() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(SMITHING.into(), mk_skill(SMITHING, "Smithing"));
    c.skills
        .insert(THIEVING.into(), mk_skill(THIEVING, "Thieving"));
    c.skills.insert(MINING.into(), mk_skill(MINING, "Mining"));
    c.currencies
        .insert(GOLD.into(), mk_currency(GOLD, "Gold Pieces", "GP"));

    c.items
        .insert("test:ItemB".into(), mk_item("test:ItemB", "Item B", 10));
    // ItemA is a passive-bonus food so equipping ItemA as SelfSustain food on B's Thieving source creates A -> B -> A cycle.
    c.items.insert(
        "test:ItemA".into(),
        mk_bonus_food("test:ItemA", "Item A", vec![]),
    );

    // Recipe A requires 1x B.
    c.artisan_recipes.insert(
        "test:MakeA".into(),
        ArtisanRecipe {
            id: "test:MakeA".into(),
            skill_id: SMITHING.into(),
            display_name: "Make A".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:ItemB".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "test:ItemA".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );

    // Fast Thieving source for B (1s, 100% drop, deals damage -> checks passive food on override).
    c.thieving_recipes.insert(
        "test:ThieveB".into(),
        ThievingRecipe {
            id: "test:ThieveB".into(),
            display_name: "Thieve B".into(),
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
                item_id: "test:ItemB".into(),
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

    // Slower Mining source for B (5s, safe, non-cyclic).
    c.mining_recipes.insert(
        "test:MineB".into(),
        MiningRecipe {
            id: "test:MineB".into(),
            display_name: "Mine B".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 5_000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "test:ItemB".into(),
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
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(SMITHING, 50);
    profile.set_skill_level(THIEVING, 50);
    profile.set_skill_level(MINING, 50);
    profile.set_skill_level("MelvorBase:Hitpoints", 50);

    // Path-qualified override on "test:ItemA/test:ItemB" pins a loadout with SelfSustain food = ItemA,
    // making ThieveB cyclic ONLY along path "test:ItemA/test:ItemB"!
    let path_lo = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "test:ItemA",
            DepletionMode::SelfSustain,
        )),
        ..Default::default()
    };
    let mut overrides = BTreeMap::new();
    overrides.insert(
        "test:ItemA/test:ItemB".to_string(),
        ChainNodeOverride {
            loadout: Some(path_lo),
            ..ChainNodeOverride::default()
        },
    );

    let runner = SimRunner::new(Arc::new(c), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "test:ItemA".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(2);
    req.objective = ObjectiveMetric::FastestTime;
    req.stage1_trials = 1;
    req.stage2_trials = 1;
    req.use_bank_for_submaterials = false;
    req.node_overrides = overrides;

    let rep = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .expect("chain run");

    let node_b = find_node_by_item(&rep.root, "test:ItemB").expect("ItemB node");
    assert_eq!(
        node_b.source_id, "gather:MelvorBase:Mining:test:MineB",
        "path-qualified override making ThieveB cyclic must prune ThieveB in Stage 1 and pick MineB, got {}",
        node_b.source_id
    );
}

/// P2 #6: `fund_batch` in `run_stock_trial` (`CalcMode::MaxFromStock`) must attribute
/// `banked_gp_cost` onto `samples[child]` when `child.is_some()` (matching `execute_dag_node_demand`).
#[test]
fn p2_6_max_from_stock_attributes_banked_gp_cost_to_child_node() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(SMITHING.into(), mk_skill(SMITHING, "Smithing"));
    c.currencies
        .insert(GOLD.into(), mk_currency(GOLD, "Gold Pieces", "GP"));
    c.items
        .insert("test:Ore".into(), mk_item("test:Ore", "Ore", 50));
    c.items
        .insert("test:Bar".into(), mk_item("test:Bar", "Bar", 120));
    c.artisan_recipes.insert(
        "test:SmeltBar".into(),
        ArtisanRecipe {
            id: "test:SmeltBar".into(),
            skill_id: SMITHING.into(),
            display_name: "Smelt Bar".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:Ore".into(),
                    quantity: 2,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "test:Bar".into(),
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

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(SMITHING, 1);
    profile.owned_pool.set_bank_quantity("test:Ore", 10);

    let runner = SimRunner::new(Arc::new(c), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "test:Bar".into(),
        },
    );
    req.mode = CalcMode::MaxFromStock;
    req.objective = ObjectiveMetric::FastestTime;
    req.stage1_trials = 1;
    req.stage2_trials = 1;
    req.use_bank_for_submaterials = true;

    let rep = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .expect("MaxFromStock chain");

    let root = &rep.root;
    let ore_node = find_node_by_item(&rep.root, "test:Ore").expect("Ore child node");
    assert!(
        root.banked_gp_cost.abs() < 1e-6,
        "root recipe node must not carry child Ore's banked_gp_cost, got {}",
        root.banked_gp_cost
    );
    assert!(
        (ore_node.banked_gp_cost - 500.0).abs() < 1e-6,
        "child Ore node must receive banked_gp_cost = 10 * 50 = 500 GP, got {}",
        ore_node.banked_gp_cost
    );
}

/// P2 #7: Preserved unconsumed non-bank child stock (`unused - from_bank`) must be deposited
/// into `byproduct_pool` under `child_idx` so discarding an unfunded parent does not wipe
/// genuinely gathered child stock.
#[test]
fn p2_7_unfunded_parent_does_not_wipe_preserved_gathered_child_stock() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(SMITHING.into(), mk_skill(SMITHING, "Smithing"));
    c.skills.insert(MINING.into(), mk_skill(MINING, "Mining"));
    c.currencies
        .insert(GOLD.into(), mk_currency(GOLD, "Gold Pieces", "GP"));

    c.items
        .insert("test:Ore".into(), mk_item("test:Ore", "Ore", 25));
    c.items.insert(
        "test:UnobtainableGem".into(),
        mk_item("test:UnobtainableGem", "Unobtainable Gem", 100),
    );
    c.items
        .insert("test:Relic".into(), mk_item("test:Relic", "Relic", 500));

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

    c.mining_recipes.insert(
        "test:MineOre".into(),
        MiningRecipe {
            id: "test:MineOre".into(),
            display_name: "Mine Ore".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "test:Ore".into(),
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
    c.artisan_recipes.insert(
        "test:MakeRelic".into(),
        ArtisanRecipe {
            id: "test:MakeRelic".into(),
            skill_id: SMITHING.into(),
            display_name: "Make Relic".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "test:Ore".into(),
                        quantity: 2,
                    },
                    ItemQty {
                        item_id: "test:UnobtainableGem".into(),
                        quantity: 1,
                    },
                ],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "test:Relic".into(),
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

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(SMITHING, 1);
    profile.set_skill_level(MINING, 1);
    profile.shop_purchases.insert("test:PreserveAll".into(), 1);

    let runner = SimRunner::new(Arc::new(c), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "test:Relic".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(1);
    req.objective = ObjectiveMetric::FastestTime;
    req.stage1_trials = 1;
    req.stage2_trials = 1;
    req.use_bank_for_submaterials = true;

    let rep = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .expect("chain run");

    let root = &rep.root;
    assert!(
        root.qty_produced < 0.5,
        "Relic must be unfunded (missing UnobtainableGem), got {}",
        root.qty_produced
    );
    let ore_node = find_node_by_item(&rep.root, "test:Ore").expect("Ore node");
    assert!(
        ore_node.qty_farmed >= 2.0 - 1e-6,
        "Ore child must genuinely mine 2 Ore, got {}",
        ore_node.qty_farmed
    );
    let ore_surplus = rep
        .net_surplus_byproducts
        .get("test:Ore")
        .copied()
        .unwrap_or(0.0);
    assert!(
        ore_surplus >= 2.0 - 1e-6,
        "discarding unfunded parent Relic must NOT wipe genuinely gathered Ore from byproduct_pool (got surplus={ore_surplus})"
    );
}

/// P2 #8: Ancestor-cycle fallback in `expand_dag_node` must pass
/// `access::is_goal_procurement_mode(&req.mode)` as `promote_thieving_access` to
/// `effective_loadout_for_source` so non-cyclic Thieving alternatives requiring an access
/// consumable are recognized even when `preview_locked == false`.
#[test]
fn p2_8_ancestor_cycle_fallback_promotes_thieving_access_in_goal_mode() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(SMITHING.into(), mk_skill(SMITHING, "Smithing"));
    c.skills
        .insert(THIEVING.into(), mk_skill(THIEVING, "Thieving"));
    c.currencies
        .insert(GOLD.into(), mk_currency(GOLD, "Gold Pieces", "GP"));

    c.items
        .insert("test:Gem".into(), mk_item("test:Gem", "Gem", 50));
    c.toolbelt_slots.insert(
        "MelvorBase:Thieving".into(),
        ToolbeltSlot {
            id: "MelvorBase:Thieving".into(),
            display_name: "Thieving Toolbelt".into(),
            skill_id: Some(THIEVING.into()),
            fits_type: "MelvorBase:Thieving".into(),
            unlock_requirements: vec![],
        },
    );
    let mut lockpick = mk_item("test:Lockpick", "Lockpick", 5);
    lockpick.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:Thieving".into(),
        requirements: vec![],
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:ThievingAction".into(),
            data: json!({}),
        }],
    });
    c.items.insert("test:Lockpick".into(), lockpick);

    c.shop_purchases.insert(
        "test:BuyLockpick".into(),
        ShopPurchase {
            id: "test:BuyLockpick".into(),
            display_name: "Buy Lockpick".into(),
            icon: String::new(),
            description: None,
            subcategory: "test:Shop".into(),
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 5,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "test:Lockpick".into(),
                    quantity: 1,
                }],
                ..ShopProvides::default()
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Self-cyclic artisan recipe: MakeGem produces Gem and requires 1x Gem!
    // Targeting SkillAction(MakeGem) directly makes root preselected (`Gem` in `ancestor_items`),
    // forcing child `Gem` directly into `expand_dag_node`'s ancestor-cycle fallback!
    c.artisan_recipes.insert(
        "test:MakeGem".into(),
        ArtisanRecipe {
            id: "test:MakeGem".into(),
            skill_id: SMITHING.into(),
            display_name: "Make Gem".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:Gem".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "test:Gem".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );

    // Non-cyclic Thieving source for Gem requiring Lockpick in toolbelt (`access_requirements`).
    c.thieving_recipes.insert(
        "test:StealGem".into(),
        ThievingRecipe {
            id: "test:StealGem".into(),
            display_name: "Steal Gem".into(),
            icon: String::new(),
            category: "test:Cat".into(),
            recipe_type: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            stages: 1,
            damage: 0,
            perception: 0.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 1.0,
            common_drop_table: vec![WeightedItemDrop {
                item_id: "test:Gem".into(),
                weight: 100.0,
                min_quantity: 1,
                max_quantity: 1,
            }],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: THIEVING.into(),
                    item_id: "test:Lockpick".into(),
                    quantity: 1,
                },
            }],
            display_requirements: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(SMITHING, 50);
    profile.set_skill_level(THIEVING, 50);
    profile.owned_pool.set_currency(GOLD, 1000);
    // Equip Lockpick on Thieving toolbelt with 0 stock in bank (default Deplete mode);
    // goal-procurement mode must promote it to SelfSustain even when preview_locked == false!
    let mut thieving_lo = SkillLoadout::default();
    thieving_lo
        .toolbelt
        .insert("MelvorBase:Thieving".into(), "test:Lockpick".into());
    profile.skill_loadouts.insert(THIEVING.into(), thieving_lo);

    let runner = SimRunner::new(Arc::new(c), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: SMITHING.into(),
            recipe_id: "test:MakeGem".into(),
            alternative_reward_mode_id: None,
        }),
    );
    req.mode = CalcMode::TargetQuantity(2);
    req.objective = ObjectiveMetric::FastestTime;
    req.stage1_trials = 1;
    req.stage2_trials = 1;
    req.use_bank_for_submaterials = true;
    req.preview_locked = false;

    let rep = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .expect("chain run");

    let cycle_gem =
        find_node_by_path(&rep.root, "test:Gem/test:Gem").expect("ancestor-cycle Gem child node");
    assert_eq!(
        cycle_gem.source_id, "gather:MelvorBase:Thieving:test:StealGem",
        "ancestor-cycle fallback in TargetQuantity mode must promote Thieving access even when preview_locked=false, got {}",
        cycle_gem.source_id
    );
}

/// P2 #10: `auto_equip_best_owned_with_token` must check `base_loadout.extra_consumables` for
/// toolbelt-slotted potion `pot_mode`, preserve `quantity_override` when keeping the same
/// food/potion item, and clear `quantity_override` when swapping to a different item.
#[test]
fn p2_10_auto_equip_preserves_toolbelt_potion_mode_and_quantity_override() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(SMITHING.into(), mk_skill(SMITHING, "Smithing"));
    c.currencies
        .insert(GOLD.into(), mk_currency(GOLD, "Gold Pieces", "GP"));
    c.items
        .insert("test:Bar".into(), mk_item("test:Bar", "Bar", 10));
    c.toolbelt_slots.insert(
        "MelvorBase:Potion".into(),
        ToolbeltSlot {
            id: "MelvorBase:Potion".into(),
            display_name: "Potion".into(),
            skill_id: None,
            fits_type: "MelvorBase:Potion".into(),
            unlock_requirements: vec![],
        },
    );

    c.items.insert(
        "test:GoodPot".into(),
        mk_potion(
            "test:GoodPot",
            "Good Pot",
            "MelvorBase:ArtisanCreateRecipe",
            vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:ArtisanAction".into(),
                    name: "PercentInterval".into(),
                },
                value: -0.4,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
        ),
    );
    c.items.insert(
        "test:BetterPot".into(),
        mk_potion(
            "test:BetterPot",
            "Better Pot",
            "MelvorBase:ArtisanCreateRecipe",
            vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:ArtisanAction".into(),
                    name: "PercentInterval".into(),
                },
                value: -0.6,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
        ),
    );
    c.artisan_recipes.insert(
        "test:Smelt".into(),
        ArtisanRecipe {
            id: "test:Smelt".into(),
            skill_id: SMITHING.into(),
            display_name: "Smelt".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 100.0,
            base_interval: 3_000.0,
            steps: 1,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "test:Bar".into(),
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

    // Case A: Toolbelt-slotted GoodPot in `extra_consumables` with SelfSustain + quantity_override=Some(7)
    // (disabled on base_loadout so enabling it in `potion` strictly improves XP/hr).
    // Also include a disabled bonus food in `base_loadout.food` with Infinite + quantity_override=Some(12).
    c.items.insert(
        "test:BonusPie".into(),
        mk_bonus_food(
            "test:BonusPie",
            "Bonus Pie",
            vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:ArtisanAction".into(),
                    name: "PercentInterval".into(),
                },
                value: -0.2,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
        ),
    );
    c.items.insert(
        "test:SuperPie".into(),
        mk_bonus_food(
            "test:SuperPie",
            "Super Pie",
            vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:ArtisanAction".into(),
                    name: "PercentInterval".into(),
                },
                value: -0.4,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
        ),
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile_keep = PlayerProfile::default();
    profile_keep.set_skill_level(SMITHING, 50);
    profile_keep
        .owned_pool
        .set_bank_quantity("test:GoodPot", 50);
    profile_keep
        .owned_pool
        .set_bank_quantity("test:BonusPie", 50);
    let mut tb_pot = ConsumableSlotConfig::new("test:GoodPot", DepletionMode::SelfSustain);
    tb_pot.enabled = false;
    tb_pot.quantity_override = Some(7);
    let mut base_food = ConsumableSlotConfig::new("test:BonusPie", DepletionMode::Infinite);
    base_food.enabled = false;
    base_food.quantity_override = Some(12);
    let mut lo = SkillLoadout {
        food: Some(base_food),
        ..Default::default()
    };
    lo.toolbelt
        .insert("MelvorBase:Potion".into(), "test:GoodPot".into());
    lo.extra_consumables
        .insert("MelvorBase:Potion".into(), tb_pot);
    profile_keep.skill_loadouts.insert(SMITHING.into(), lo);

    let target = AutoEquipTarget::SkillAction(SkillActionTarget::Artisan {
        skill_id: SMITHING.into(),
        recipe_id: "test:Smelt".into(),
        alternative_reward_mode_id: None,
    });
    let res_keep = auto_equip_best_owned(
        &c,
        &profile_keep,
        &target,
        AutoEquipGoal::MaxXpPerHr,
        true,
        None,
    );
    let kept_pot = res_keep
        .recommended_loadout
        .potion
        .as_ref()
        .expect("GoodPot must be promoted to potion slot");
    assert_eq!(kept_pot.item_id, "test:GoodPot");
    assert_eq!(
        kept_pot.depletion_mode,
        DepletionMode::SelfSustain,
        "toolbelt-slotted potion depletion_mode must be preserved from base_loadout.extra_consumables"
    );
    assert_eq!(
        kept_pot.quantity_override,
        Some(7),
        "keeping the same potion must preserve quantity_override"
    );
    let kept_food = res_keep
        .recommended_loadout
        .food
        .as_ref()
        .expect("BonusPie must be equipped in food slot");
    assert_eq!(kept_food.item_id, "test:BonusPie");
    assert_eq!(kept_food.depletion_mode, DepletionMode::Infinite);
    assert_eq!(
        kept_food.quantity_override,
        Some(12),
        "keeping the same food must preserve quantity_override"
    );

    // Case B: Player also owns ample BetterPot & SuperPie -> optimizer swaps and clears quantity_override to None!
    let mut profile_swap = profile_keep.clone();
    profile_swap
        .owned_pool
        .set_bank_quantity("test:BetterPot", 5_000);
    profile_swap
        .owned_pool
        .set_bank_quantity("test:SuperPie", 5_000);
    let res_swap = auto_equip_best_owned(
        &c,
        &profile_swap,
        &target,
        AutoEquipGoal::MaxXpPerHr,
        true,
        None,
    );
    let swapped_pot = res_swap
        .recommended_loadout
        .potion
        .as_ref()
        .expect("BetterPot must be equipped");
    assert_eq!(swapped_pot.item_id, "test:BetterPot");
    assert_eq!(
        swapped_pot.quantity_override, None,
        "swapping to a different potion must clear quantity_override"
    );
    let swapped_food = res_swap
        .recommended_loadout
        .food
        .as_ref()
        .expect("SuperPie must be equipped");
    assert_eq!(swapped_food.item_id, "test:SuperPie");
    assert_eq!(
        swapped_food.quantity_override, None,
        "swapping to a different food must clear quantity_override"
    );
}

/// P2 #11: Seed finder LP converges cleanly on degenerate tied-nest drop tables.
#[test]
fn p2_11_seed_finder_degenerate_tied_nests_cover_all_targets() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(WOODCUTTING.into(), mk_skill(WOODCUTTING, "Woodcutting"));
    c.skills
        .insert(FARMING.into(), mk_skill(FARMING, "Farming"));
    c.currencies
        .insert(GOLD.into(), mk_currency(GOLD, "Gold Pieces", "GP"));

    for sid in ["test:Seed1", "test:Seed2", "test:Seed3"] {
        c.items.insert(sid.into(), mk_item(sid, sid, 1));
    }
    let mk_nest = |id: &str, drops: Vec<(&str, f64)>| {
        let mut it = mk_item(id, id, 1);
        it.capabilities.openable = Some(OpenableCapability {
            always_drops: vec![],
            drop_table: drops
                .into_iter()
                .map(|(s, w)| WeightedItemDrop {
                    item_id: s.into(),
                    weight: w,
                    min_quantity: 1,
                    max_quantity: 1,
                })
                .collect(),
            requirements: vec![],
        });
        it
    };
    c.items.insert(
        "test:NestA".into(),
        mk_nest(
            "test:NestA",
            vec![("test:Seed1", 50.0), ("test:Seed2", 50.0)],
        ),
    );
    c.items.insert(
        "test:NestB".into(),
        mk_nest(
            "test:NestB",
            vec![("test:Seed2", 50.0), ("test:Seed3", 50.0)],
        ),
    );
    c.items
        .insert("test:Log".into(), mk_item("test:Log", "Log", 1));

    for (tid, nest) in [
        ("test:TreeA1", "test:NestA"),
        ("test:TreeA2", "test:NestA"),
        ("test:TreeB1", "test:NestB"),
        ("test:TreeB2", "test:NestB"),
    ] {
        c.woodcutting_recipes.insert(
            tid.into(),
            WoodcuttingRecipe {
                id: tid.into(),
                display_name: tid.into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.0,
                base_interval: 3_600.0,
                product: ItemQty {
                    item_id: "test:Log".into(),
                    quantity: 1,
                },
                base_max_health: 1,
                random_products_per_hit: vec![],
                random_products_per_cut: vec![ChanceItemQty {
                    item_id: nest.into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(WOODCUTTING, 50);
    let rep = plan_seed_finder(
        &c,
        &SeedFinderRequest {
            profile,
            targets: vec![
                SeedTargetQty {
                    item_id: "test:Seed1".into(),
                    quantity: 10,
                },
                SeedTargetQty {
                    item_id: "test:Seed2".into(),
                    quantity: 10,
                },
                SeedTargetQty {
                    item_id: "test:Seed3".into(),
                    quantity: 10,
                },
            ],
            use_bank_stock: false,
            allow_shop_purchases: false,
            include_locked: false,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .expect("seed finder plan");

    assert!(rep.total_hours.is_finite() && rep.total_hours > 0.0);
    for s in &rep.seed_summaries {
        assert!(
            s.expected_obtained + 1e-6 >= s.requested_quantity as f64,
            "seed {} under-covered: got {} < {}",
            s.item_id,
            s.expected_obtained,
            s.requested_quantity
        );
    }
}

/// P2 #12: `quests::eta_hours_with_ingredients_opt` must debit `FarmingPlantRecipe` seeds
/// from `remaining_bank` (adding upstream seed ETA when short) and enforce non-zero
/// `r.ingredients.currencies` safely.
#[test]
fn p2_12_quests_farming_plant_seed_debit_and_recipe_currency_costs() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(FARMING.into(), mk_skill(FARMING, "Farming"));
    c.skills
        .insert(WOODCUTTING.into(), mk_skill(WOODCUTTING, "Woodcutting"));
    c.skills
        .insert(SMITHING.into(), mk_skill(SMITHING, "Smithing"));
    c.currencies
        .insert(GOLD.into(), mk_currency(GOLD, "Gold Pieces", "GP"));
    c.currencies.insert(
        SLAYER_COINS.into(),
        mk_currency(SLAYER_COINS, "Slayer Coins", "SC"),
    );

    c.items.insert(
        "test:HerbSeed".into(),
        mk_item("test:HerbSeed", "Herb Seed", 1),
    );
    c.items
        .insert("test:Herb".into(), mk_item("test:Herb", "Herb", 5));
    c.items.insert(
        "test:TokenBar".into(),
        mk_item("test:TokenBar", "Token Bar", 10),
    );

    for idx in 1..=4 {
        c.farming_plots.insert(
            format!("test:Plot{idx}"),
            FarmingPlot {
                id: format!("test:Plot{idx}"),
                display_name: format!("Plot {idx}"),
                category: "test:HerbCat".into(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    c.farming_recipes.insert(
        "test:PlantHerb".into(),
        FarmingRecipe {
            id: "test:PlantHerb".into(),
            display_name: "Plant Herb".into(),
            icon: String::new(),
            category: "test:HerbCat".into(),
            base_experience: 10.0,
            base_interval: 3_600_000.0,
            product: ItemQty {
                item_id: "test:Herb".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:HerbSeed".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: Default::default(),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.woodcutting_recipes.insert(
        "test:SeedTree".into(),
        WoodcuttingRecipe {
            id: "test:SeedTree".into(),
            display_name: "Seed Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 36_000.0,
            product: ItemQty {
                item_id: "test:HerbSeed".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.artisan_recipes.insert(
        "test:ForgeTokenBar".into(),
        ArtisanRecipe {
            id: "test:ForgeTokenBar".into(),
            skill_id: SMITHING.into(),
            display_name: "Forge Token Bar".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 3_600.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: SLAYER_COINS.into(),
                    quantity: 100,
                }],
            },
            products: vec![ChanceItemQty {
                item_id: "test:TokenBar".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );

    c.quests.insert(
        "test:FarmAndCurrencyQuest".into(),
        Quest {
            id: "test:FarmAndCurrencyQuest".into(),
            display_name: "Farm & Currency Quest".into(),
            description: None,
            category: None,
            step_count: 4,
            ignore_completion: false,
            requirements: vec![],
            display_requirements: vec![],
            visual_required: QuestVisualRequirements::default(),
            visual_recommended: QuestVisualRequirements::default(),
            steps: vec![
                QuestStep {
                    id: "s1".into(),
                    description: None,
                    completed_description: None,
                    tasks: vec![QuestStepTask {
                        id: "t1".into(),
                        goals: vec![json!({
                            "Type": "MelvorBase:FarmingPlantRecipe",
                            "Data": { "Recipe": "test:PlantHerb", "MaxProgress": 3 }
                        })],
                        condition_goals: vec![],
                        cost_items: vec![],
                        cost_currencies: vec![],
                    }],
                },
                QuestStep {
                    id: "s2".into(),
                    description: None,
                    completed_description: None,
                    tasks: vec![QuestStepTask {
                        id: "t2".into(),
                        goals: vec![json!({
                            "Type": "MelvorBase:FarmingPlantRecipe",
                            "Data": { "Recipe": "test:PlantHerb", "MaxProgress": 3 }
                        })],
                        condition_goals: vec![],
                        cost_items: vec![],
                        cost_currencies: vec![],
                    }],
                },
                QuestStep {
                    id: "s3".into(),
                    description: None,
                    completed_description: None,
                    tasks: vec![QuestStepTask {
                        id: "t3".into(),
                        goals: vec![json!({
                            "Type": "MelvorBase:ArtisanCreateRecipe",
                            "Data": { "Recipe": "test:ForgeTokenBar", "MaxProgress": 1 }
                        })],
                        condition_goals: vec![],
                        cost_items: vec![],
                        cost_currencies: vec![],
                    }],
                },
                QuestStep {
                    id: "s4".into(),
                    description: None,
                    completed_description: None,
                    tasks: vec![QuestStepTask {
                        id: "t4".into(),
                        goals: vec![json!({
                            "Type": "MelvorBase:ArtisanCreateRecipe",
                            "Data": { "Recipe": "test:ForgeTokenBar", "MaxProgress": 1 }
                        })],
                        condition_goals: vec![],
                        cost_items: vec![],
                        cost_currencies: vec![],
                    }],
                },
            ],
            rewards: Default::default(),
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(FARMING, 1);
    profile.set_skill_level(WOODCUTTING, 1);
    profile.set_skill_level(SMITHING, 1);
    profile.owned_pool.set_bank_quantity("test:HerbSeed", 4);
    profile.owned_pool.set_currency(SLAYER_COINS, 100);

    let rep = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile,
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("quest progression");
    let qp = &rep.quests[0];

    assert!(
        qp.steps[0].objectives[0].estimated_hours.abs() < 1e-9,
        "step 1 has 4 banked seeds for 3 plantings -> 0h, got {}",
        qp.steps[0].objectives[0].estimated_hours
    );
    assert!(
        (qp.steps[1].objectives[0].estimated_hours - 0.02).abs() < 1e-4,
        "step 2 must debit remaining_bank (1 left) and add upstream ETA for 2 short seeds (~0.02h), got {}",
        qp.steps[1].objectives[0].estimated_hours
    );
    assert!(
        qp.steps[2].objectives[0].estimated_hours > 0.0,
        "step 3 has 100 SlayerCoins -> must be priced (>0h), got {}",
        qp.steps[2].objectives[0].estimated_hours
    );
    assert!(
        qp.steps[3].objectives[0].estimated_hours.abs() < 1e-9,
        "step 4 lacks SlayerCoins after step 3 debited them -> must return unpriced (0h), got {}",
        qp.steps[3].objectives[0].estimated_hours
    );
}
