use std::collections::BTreeMap;
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::PlayerProfile;
use mi2_data::{
    ChanceItemQty, CookingRecipe, CostBundle, Currency, CurrencyQty, FiremakingRecipe,
    FishingRecipe, GameCatalog, Item, ItemCapabilities, ItemQty, MasteryGuildCategory,
    MasteryGuildRank, MasteryGuildTask, Quest, QuestStep, QuestStepTask, QuestVisualRequirements,
    Skill, WeightedItemDrop, WoodcuttingRecipe,
};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::mastery::{MasteryRushRequest, plan_mastery_rush};
use mi2_sim::quests::{QuestProgressionRequest, plan_quest_progression};
use mi2_sim::runner::{SimJobToken, SimRunner};
use serde_json::json;

const COOKING: &str = "MelvorBase:Cooking";
const FISHING: &str = "MelvorBase:Fishing";
const GOLD: &str = "MelvorBase:GoldPieces";

fn mk_item(id: &str, name: &str) -> Item {
    Item {
        id: id.into(),
        display_name: name.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: GOLD.into(),
            quantity: 10,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: vec![],
        ignore_completion: false,
    }
}

fn mk_cooking_soup_catalog() -> GameCatalog {
    let mut c = GameCatalog::default();
    for (id, name) in [(COOKING, "Cooking"), (FISHING, "Fishing")] {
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
        ("MelvorBase:Onion", "Onion"),
        ("MelvorBase:Garlic", "Garlic"),
        ("MelvorBase:Water", "Bucket of Water"),
        ("MelvorBase:SoupBase", "Soup Base"),
        ("MelvorBase:RawSalmon", "Raw Salmon"),
        ("MelvorBase:RawSeaBream", "Raw Sea Bream"),
        ("MelvorBase:RawShark", "Raw Shark"),
        ("MelvorBase:SalmonSoup", "Salmon Soup"),
        ("MelvorBase:SeaBreamSoup", "Sea Bream Soup"),
        ("MelvorBase:SharkSoup", "Shark Soup"),
        ("MelvorBase:SoupFeast", "Soup Feast"),
    ] {
        c.items.insert(id.into(), mk_item(id, name));
    }

    // Gatherable raw fish
    for (rid, prod) in [
        ("MelvorBase:FishSalmon", "MelvorBase:RawSalmon"),
        ("MelvorBase:FishSeaBream", "MelvorBase:RawSeaBream"),
        ("MelvorBase:FishShark", "MelvorBase:RawShark"),
    ] {
        c.fishing_recipes.insert(
            rid.into(),
            FishingRecipe {
                id: rid.into(),
                display_name: rid.into(),
                icon: String::new(),
                location: "MelvorBase:Coast".into(),
                subcategory: None,
                base_experience: 10.0,
                base_min_interval: 1_000.0,
                base_max_interval: 1_000.0,
                fish_chance: 1.0,
                junk_item: None,
                random_products: vec![WeightedItemDrop {
                    item_id: prod.into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                }],
                special_products: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }

    // Soup Base crafted from Onion + Garlic + Water (takes 6s each so craft time is unmistakably visible)
    c.cooking_recipes.insert(
        "MelvorBase:SoupBase".into(),
        CookingRecipe {
            id: "MelvorBase:SoupBase".into(),
            display_name: "Soup Base".into(),
            icon: String::new(),
            category: Some("MelvorBase:RecipeBases".into()),
            subcategory: Some("MelvorBase:CookingRecipeBase".into()),
            base_experience: 6.0,
            base_interval: 6_000.0,
            ingredients: CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "MelvorBase:Onion".into(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "MelvorBase:Garlic".into(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "MelvorBase:Water".into(),
                        quantity: 1,
                    },
                ],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:SoupBase".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            difficulty: 1.0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Three distinct soup recipes, each consuming 1 SoupBase + 1 raw fish -> 6 soup bowls
    for (rid, name, fish, prod) in [
        (
            "MelvorBase:SalmonSoup",
            "Salmon Soup",
            "MelvorBase:RawSalmon",
            "MelvorBase:SalmonSoup",
        ),
        (
            "MelvorBase:SeaBreamSoup",
            "Sea Bream Soup",
            "MelvorBase:RawSeaBream",
            "MelvorBase:SeaBreamSoup",
        ),
        (
            "MelvorBase:SharkSoup",
            "Shark Soup",
            "MelvorBase:RawShark",
            "MelvorBase:SharkSoup",
        ),
    ] {
        c.cooking_recipes.insert(
            rid.into(),
            CookingRecipe {
                id: rid.into(),
                display_name: name.into(),
                icon: String::new(),
                category: Some("MelvorBase:Soups".into()),
                subcategory: Some("MelvorBase:CookingSoup".into()),
                base_experience: 30.0,
                base_interval: 2_000.0,
                ingredients: CostBundle {
                    items: vec![
                        ItemQty {
                            item_id: "MelvorBase:SoupBase".into(),
                            quantity: 1,
                        },
                        ItemQty {
                            item_id: fish.into(),
                            quantity: 1,
                        },
                    ],
                    currencies: vec![],
                },
                products: vec![ChanceItemQty {
                    item_id: prod.into(),
                    quantity: 6,
                    chance: 1.0,
                    is_collectable: false,
                }],
                difficulty: 1.0,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }

    // Cooking recipe requiring two distinct soups that both share SoupBase upstream
    c.cooking_recipes.insert(
        "MelvorBase:SoupFeast".into(),
        CookingRecipe {
            id: "MelvorBase:SoupFeast".into(),
            display_name: "Soup Feast".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 50.0,
            base_interval: 2_000.0,
            ingredients: CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "MelvorBase:SalmonSoup".into(),
                        quantity: 6,
                    },
                    ItemQty {
                        item_id: "MelvorBase:SeaBreamSoup".into(),
                        quantity: 6,
                    },
                ],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:SoupFeast".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            difficulty: 1.0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.mastery_guild_categories.insert(
        "MelvorBase:Novice".into(),
        MasteryGuildCategory {
            id: "MelvorBase:Novice".into(),
            display_name: "Novice".into(),
            icon: String::new(),
            base_points: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_ranks.insert(
        "MelvorBase:ChefRank1".into(),
        MasteryGuildRank {
            id: "MelvorBase:ChefRank1".into(),
            skill_id: Some(COOKING.into()),
            display_name: "Chef Rank 1".into(),
            point_percent_required: 1.0,
        },
    );

    // 4 soup mastery tasks: two stacked on SeaBreamSoup + SalmonSoup + SharkSoup
    for (tid, recipe, max_p, linked) in [
        ("t:Bream1", "MelvorBase:SeaBreamSoup", 60, None),
        ("t:Bream2", "MelvorBase:SeaBreamSoup", 180, Some("t:Bream1")),
        ("t:Salmon", "MelvorBase:SalmonSoup", 120, None),
        ("t:Shark", "MelvorBase:SharkSoup", 120, None),
    ] {
        c.mastery_guild_tasks.insert(
            tid.into(),
            MasteryGuildTask {
                id: tid.into(),
                skill_id: Some(COOKING.into()),
                category: "MelvorBase:Novice".into(),
                custom_description: None,
                goal: Some(json!({
                    "Type": "MelvorBase:CookRecipe",
                    "Data": {
                        "Component": { "Entity": COOKING, "Component": "Action" },
                        "Recipe": recipe,
                        "MaxProgress": max_p,
                        "UseOutputQuantity": true
                    }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: linked.map(str::to_string),
            },
        );
    }

    c.acquisition_index = AcquisitionIndex::build(&c);
    c
}

#[test]
fn cooking_mastery_never_double_counts_limited_soup_base_and_emits_banked_subingredients() {
    let catalog = mk_cooking_soup_catalog();

    // Limited bank: 15 Soup Base, plenty of Onion/Garlic/Water + raw fish
    let mut limited = PlayerProfile::default();
    limited.set_skill_level(COOKING, 70);
    limited.set_skill_level(FISHING, 70);
    limited.owned_pool.set_bank_quantity("MelvorBase:SoupBase", 15);
    limited.owned_pool.set_bank_quantity("MelvorBase:Onion", 500);
    limited.owned_pool.set_bank_quantity("MelvorBase:Garlic", 500);
    limited.owned_pool.set_bank_quantity("MelvorBase:Water", 500);
    limited.owned_pool.set_bank_quantity("MelvorBase:RawSalmon", 500);
    limited.owned_pool.set_bank_quantity("MelvorBase:RawSeaBream", 500);
    limited.owned_pool.set_bank_quantity("MelvorBase:RawShark", 500);

    // Abundant bank: 500 Soup Base (no Soup Base crafting needed at all)
    let mut abundant = limited.clone();
    abundant.owned_pool.set_bank_quantity("MelvorBase:SoupBase", 500);

    let token = SimJobToken::new();
    let rush_limited = plan_mastery_rush(
        &catalog,
        &MasteryRushRequest {
            profile: limited.clone(),
            skill_id: COOKING.into(),
            target_rank_id: Some("MelvorBase:ChefRank1".into()),
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &token,
    )
    .expect("limited rush");
    let rush_abundant = plan_mastery_rush(
        &catalog,
        &MasteryRushRequest {
            profile: abundant,
            skill_id: COOKING.into(),
            target_rank_id: Some("MelvorBase:ChefRank1".into()),
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &token,
    )
    .expect("abundant rush");

    assert!(rush_limited.can_reach_target);
    assert_eq!(rush_limited.recommended_steps.len(), 4);

    // Total Soup Base drawn from starting bank across ALL recommended steps must NEVER exceed 15!
    let mut soup_bank_used: u64 = 0;
    let mut soup_crafted: u64 = 0;
    let mut soup_craft_hours: f64 = 0.0;
    let mut banked_onion_seen: u64 = 0;
    for step in &rush_limited.recommended_steps {
        for bi in &step.bank_inputs {
            if bi.item_id == "MelvorBase:SoupBase" {
                soup_bank_used += bi.qty_from_bank;
            }
        }
        for ps in &step.prep_steps {
            if ps.item_id == "MelvorBase:SoupBase" {
                soup_bank_used += ps.qty_from_bank;
                soup_crafted += ps.qty_to_produce;
                soup_craft_hours += ps.hours;
            }
            if ps.item_id == "MelvorBase:Onion" && ps.depth > 0 {
                assert_eq!(ps.kind, "bank");
                banked_onion_seen += ps.qty_from_bank;
            }
        }
    }
    assert_eq!(
        soup_bank_used, 15,
        "SoupBase starting-bank draw across all 4 soup tasks must equal 15 (never exceed starting stock); steps={:#?}",
        rush_limited.recommended_steps
    );
    // Total soup actions: 30 (Bream) + 20 (Salmon) + 20 (Shark) = 70 Soup Base total -> at least 55 crafted!
    assert!(
        soup_crafted >= 55,
        "Expected >= 55 SoupBase crafted after exhausting 15 in bank, got {soup_crafted}"
    );
    assert!(
        soup_craft_hours > 0.05,
        "Must account for time to craft extra SoupBase; got {soup_craft_hours}h"
    );
    assert!(
        rush_limited.total_rush_hours > rush_abundant.total_rush_hours + 0.05,
        "Limited SoupBase route ({:.4}h) must take strictly longer than abundant SoupBase route ({:.4}h)",
        rush_limited.total_rush_hours,
        rush_abundant.total_rush_hours
    );
    assert!(
        banked_onion_seen >= 55,
        "Depth-1 banked Onion used to craft extra SoupBase must appear in prep_steps; got {banked_onion_seen}"
    );

    // Verify all_tasks planned rows match recommended_steps incremental detail (never stale opening-bank text)
    let rec_by_id: BTreeMap<&str, &mi2_sim::mastery::MasteryRushTaskRow> = rush_limited
        .recommended_steps
        .iter()
        .map(|s| (s.task_id.as_str(), s))
        .collect();
    for task in &rush_limited.all_tasks {
        if let Some(rec) = rec_by_id.get(task.task_id.as_str()) {
            assert_eq!(
                task.detail, rec.detail,
                "Planned all_tasks row {} must sync sequential detail from recommended_steps",
                task.task_id
            );
            assert_eq!(task.bank_inputs, rec.bank_inputs);
            assert!(
                (task.estimated_hours - rec.incremental_hours).abs() < 1e-9,
                "Planned all_tasks row {} must sync sequential estimated_hours ({}) to incremental_hours ({})",
                task.task_id,
                task.estimated_hours,
                rec.incremental_hours
            );
            if rec.incremental_hours > 0.0 {
                let expected_pph = task.points as f64 / rec.incremental_hours;
                assert!(
                    (task.points_per_hour - expected_pph).abs() < 1e-6,
                    "Planned all_tasks row {} must sync points_per_hour ({} vs {})",
                    task.task_id,
                    task.points_per_hour,
                    expected_pph
                );
            }
        }
    }
}

#[test]
fn quests_debit_shared_soup_base_across_steps_and_include_upstream_craft_time() {
    let mut catalog = mk_cooking_soup_catalog();
    // 2-step quest: Step 0 asks to provide 60 Salmon Soup (needs 10 Soup Base);
    // Step 1 asks to provide 60 Sea Bream Soup (needs 10 more Soup Base).
    catalog.quests.insert(
        "q:SoupChain".into(),
        Quest {
            id: "q:SoupChain".into(),
            display_name: "Soup Chain Quest".into(),
            description: None,
            category: None,
            step_count: 2,
            ignore_completion: false,
            steps: vec![
                QuestStep {
                    id: "s0".into(),
                    description: None,
                    completed_description: None,
                    tasks: vec![QuestStepTask {
                        id: "t0".into(),
                        goals: vec![],
                        condition_goals: vec![],
                        cost_items: vec![ItemQty {
                            item_id: "MelvorBase:SalmonSoup".into(),
                            quantity: 60,
                        }],
                        cost_currencies: vec![],
                    }],
                },
                QuestStep {
                    id: "s1".into(),
                    description: None,
                    completed_description: None,
                    tasks: vec![QuestStepTask {
                        id: "t1".into(),
                        goals: vec![],
                        condition_goals: vec![],
                        cost_items: vec![ItemQty {
                            item_id: "MelvorBase:SeaBreamSoup".into(),
                            quantity: 60,
                        }],
                        cost_currencies: vec![],
                    }],
                },
            ],
            visual_required: QuestVisualRequirements::default(),
            visual_recommended: QuestVisualRequirements::default(),
            rewards: Default::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile_10 = PlayerProfile::default();
    profile_10.set_skill_level(COOKING, 70);
    profile_10.set_skill_level(FISHING, 70);
    profile_10.owned_pool.set_bank_quantity("MelvorBase:SoupBase", 10);
    profile_10.owned_pool.set_bank_quantity("MelvorBase:Onion", 200);
    profile_10.owned_pool.set_bank_quantity("MelvorBase:Garlic", 200);
    profile_10.owned_pool.set_bank_quantity("MelvorBase:Water", 200);
    profile_10.owned_pool.set_bank_quantity("MelvorBase:RawSalmon", 200);
    profile_10.owned_pool.set_bank_quantity("MelvorBase:RawSeaBream", 200);

    let mut profile_20 = profile_10.clone();
    profile_20.owned_pool.set_bank_quantity("MelvorBase:SoupBase", 20);

    let rep_10 = plan_quest_progression(
        &catalog,
        &QuestProgressionRequest {
            profile: profile_10,
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("quest 10");
    let rep_20 = plan_quest_progression(
        &catalog,
        &QuestProgressionRequest {
            profile: profile_20,
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("quest 20");

    let q10 = rep_10.quests.iter().find(|q| q.quest_id == "q:SoupChain").unwrap();
    let q20 = rep_20.quests.iter().find(|q| q.quest_id == "q:SoupChain").unwrap();

    let s0_h = q10.steps[0].estimated_hours;
    let s1_h = q10.steps[1].estimated_hours;
    assert!(
        s1_h > s0_h + 0.01,
        "Step 1 must take strictly longer than Step 0 because Step 0 consumed all 10 banked SoupBase (s0={s0_h:.5}h, s1={s1_h:.5}h)"
    );
    assert!(
        q10.total_estimated_hours > q20.total_estimated_hours + 0.01,
        "Quest with 10 SoupBase ({:.5}h) must include time to craft 10 extra SoupBase vs 20 SoupBase ({:.5}h)",
        q10.total_estimated_hours,
        q20.total_estimated_hours
    );
}

#[test]
fn chain_sibling_branches_never_double_count_shared_soup_base() {
    let catalog = Arc::new(mk_cooking_soup_catalog());
    let mut profile_10 = PlayerProfile::default();
    profile_10.set_skill_level(COOKING, 70);
    profile_10.set_skill_level(FISHING, 70);
    profile_10.owned_pool.set_bank_quantity("MelvorBase:SoupBase", 10);
    profile_10.owned_pool.set_bank_quantity("MelvorBase:Onion", 500);
    profile_10.owned_pool.set_bank_quantity("MelvorBase:Garlic", 500);
    profile_10.owned_pool.set_bank_quantity("MelvorBase:Water", 500);
    profile_10.owned_pool.set_bank_quantity("MelvorBase:RawSalmon", 500);
    profile_10.owned_pool.set_bank_quantity("MelvorBase:RawSeaBream", 500);

    let mut profile_20 = profile_10.clone();
    profile_20.owned_pool.set_bank_quantity("MelvorBase:SoupBase", 20);

    let run = |p: PlayerProfile| {
        let runner = SimRunner::new(Arc::clone(&catalog), p.clone());
        let mut req = ChainRequest::new(
            p,
            ChainTarget::Item {
                item_id: "MelvorBase:SoupFeast".into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(10);
        req.objective = ObjectiveMetric::FastestTime;
        req.use_bank_for_submaterials = true;
        runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .expect("chain sim")
    };

    let rep_10 = run(profile_10);
    let rep_20 = run(profile_20);

    fn sum_soup_base_bank(node: &mi2_sim::chain::NodeReport) -> f64 {
        let own = if node.item_id == "MelvorBase:SoupBase" {
            node.qty_from_bank
        } else {
            0.0
        };
        own + node.children.iter().map(sum_soup_base_bank).sum::<f64>()
    }

    let bank_used_10 = sum_soup_base_bank(&rep_10.root);
    assert!(
        bank_used_10 <= 10.0 + 1e-6,
        "Sibling soup branches must never draw more than 10 SoupBase from bank; drew {bank_used_10}"
    );
    assert!(
        rep_10.active_hours > rep_20.active_hours + 0.01,
        "10 SoupBase chain ({:.5}h) must include crafting time for 10 extra SoupBase vs 20 SoupBase ({:.5}h)",
        rep_10.active_hours,
        rep_20.active_hours
    );
}

#[test]
fn chain_stage1_selects_competing_recipe_when_sibling_exhausts_shared_bank() {
    let mut catalog = mk_cooking_soup_catalog();
    // Competing recipe for SeaBreamSoup without SoupBase: 3.5s vs 2.0s (banked SoupBase)
    // vs 8.0s (craft 6s SoupBase + 2s cook). When SalmonSoup exhausts the 10 banked SoupBase,
    // Stage 1 DagOptimizer must pick this direct recipe for SeaBreamSoup instead of double-counting!
    catalog.cooking_recipes.insert(
        "MelvorBase:SeaBreamDirectBroth".into(),
        CookingRecipe {
            id: "MelvorBase:SeaBreamDirectBroth".into(),
            display_name: "Direct Sea Bream Broth".into(),
            icon: String::new(),
            category: Some("MelvorBase:Soups".into()),
            subcategory: Some("MelvorBase:CookingSoup".into()),
            base_experience: 10.0,
            base_interval: 3_500.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:RawSeaBream".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:SeaBreamSoup".into(),
                quantity: 6,
                chance: 1.0,
                is_collectable: false,
            }],
            difficulty: 1.0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let catalog = Arc::new(catalog);

    let mut profile_10 = PlayerProfile::default();
    profile_10.set_skill_level(COOKING, 70);
    profile_10.set_skill_level(FISHING, 70);
    profile_10.owned_pool.set_bank_quantity("MelvorBase:SoupBase", 10);
    profile_10.owned_pool.set_bank_quantity("MelvorBase:Onion", 500);
    profile_10.owned_pool.set_bank_quantity("MelvorBase:Garlic", 500);
    profile_10.owned_pool.set_bank_quantity("MelvorBase:Water", 500);
    profile_10.owned_pool.set_bank_quantity("MelvorBase:RawSalmon", 500);
    profile_10.owned_pool.set_bank_quantity("MelvorBase:RawSeaBream", 500);

    let mut profile_20 = profile_10.clone();
    profile_20.owned_pool.set_bank_quantity("MelvorBase:SoupBase", 20);

    let run = |p: PlayerProfile| {
        let runner = SimRunner::new(Arc::clone(&catalog), p.clone());
        let mut req = ChainRequest::new(
            p,
            ChainTarget::Item {
                item_id: "MelvorBase:SoupFeast".into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(10);
        req.objective = ObjectiveMetric::FastestTime;
        req.use_bank_for_submaterials = true;
        runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .expect("chain sim")
    };

    let rep_10 = run(profile_10);
    let rep_20 = run(profile_20);

    let bream_src_10 = rep_10
        .root
        .children
        .iter()
        .find(|n| n.item_id == "MelvorBase:SeaBreamSoup")
        .map(|n| n.source_id.as_str())
        .expect("SeaBreamSoup child in 10-bank plan");
    let bream_src_20 = rep_20
        .root
        .children
        .iter()
        .find(|n| n.item_id == "MelvorBase:SeaBreamSoup")
        .map(|n| n.source_id.as_str())
        .expect("SeaBreamSoup child in 20-bank plan");

    assert_eq!(
        bream_src_20, "recipe:MelvorBase:Cooking:MelvorBase:SeaBreamSoup",
        "With 20 SoupBase in bank, both soups should use the fast 2s SoupBase recipe"
    );
    assert_eq!(
        bream_src_10, "recipe:MelvorBase:Cooking:MelvorBase:SeaBreamDirectBroth",
        "With only 10 SoupBase in bank (exhausted by SalmonSoup), Stage 1 must pick the 3.5s non-SoupBase recipe for SeaBreamSoup instead of double-counting SoupBase"
    );
}

#[test]
fn quests_firemaking_debits_shared_log_bank_and_adds_woodcutting_eta() {
    let mut c = GameCatalog::default();
    for (id, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Firemaking", "Firemaking"),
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
    c.items
        .insert("MelvorBase:OakLog".into(), mk_item("MelvorBase:OakLog", "Oak Log"));
    c.woodcutting_recipes.insert(
        "MelvorBase:OakTree".into(),
        WoodcuttingRecipe {
            id: "MelvorBase:OakTree".into(),
            display_name: "Oak Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 15.0,
            base_interval: 6_000.0,
            product: ItemQty {
                item_id: "MelvorBase:OakLog".into(),
                quantity: 1,
            },
            base_max_health: 0,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.firemaking_recipes.insert(
        "MelvorBase:BurnOak".into(),
        FiremakingRecipe {
            id: "MelvorBase:BurnOak".into(),
            display_name: "Oak Log".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 2_000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:OakLog".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![],
            currency_reward: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let fm_goal = json!({
        "Type": "MelvorBase:FiremakingBurnRecipe",
        "Data": {
            "Component": { "Entity": "MelvorBase:Firemaking", "Component": "Action" },
            "Recipe": "MelvorBase:BurnOak",
            "MaxProgress": 10
        }
    });
    c.quests.insert(
        "q:TwoBonfires".into(),
        Quest {
            id: "q:TwoBonfires".into(),
            display_name: "Two Bonfires".into(),
            description: None,
            category: None,
            step_count: 2,
            ignore_completion: false,
            steps: vec![
                QuestStep {
                    id: "s0".into(),
                    description: None,
                    completed_description: None,
                    tasks: vec![QuestStepTask {
                        id: "t0".into(),
                        goals: vec![fm_goal.clone()],
                        condition_goals: vec![],
                        cost_items: vec![],
                        cost_currencies: vec![],
                    }],
                },
                QuestStep {
                    id: "s1".into(),
                    description: None,
                    completed_description: None,
                    tasks: vec![QuestStepTask {
                        id: "t1".into(),
                        goals: vec![fm_goal],
                        condition_goals: vec![],
                        cost_items: vec![],
                        cost_currencies: vec![],
                    }],
                },
            ],
            visual_required: QuestVisualRequirements::default(),
            visual_recommended: QuestVisualRequirements::default(),
            rewards: Default::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile_10 = PlayerProfile::default();
    profile_10.set_skill_level("MelvorBase:Woodcutting", 50);
    profile_10.set_skill_level("MelvorBase:Firemaking", 50);
    profile_10.owned_pool.set_bank_quantity("MelvorBase:OakLog", 10);

    let mut profile_20 = profile_10.clone();
    profile_20.owned_pool.set_bank_quantity("MelvorBase:OakLog", 20);

    let rep_10 = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile: profile_10,
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("fm quest 10");
    let rep_20 = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile: profile_20,
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("fm quest 20");

    let q10 = rep_10.quests.iter().find(|q| q.quest_id == "q:TwoBonfires").unwrap();
    let q20 = rep_20.quests.iter().find(|q| q.quest_id == "q:TwoBonfires").unwrap();
    assert!(
        q10.steps[1].estimated_hours > q10.steps[0].estimated_hours + 0.01,
        "Step 1 must include Woodcutting ETA after Step 0 burns all 10 banked Oak Logs (s0={:.5}h, s1={:.5}h)",
        q10.steps[0].estimated_hours,
        q10.steps[1].estimated_hours
    );
    assert!(
        q10.total_estimated_hours > q20.total_estimated_hours + 0.01,
        "10-log Firemaking quest ({:.5}h) must take strictly longer than 20-log quest ({:.5}h)",
        q10.total_estimated_hours,
        q20.total_estimated_hours
    );
}
