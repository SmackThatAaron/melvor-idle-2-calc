use mi2_data::profile::PlayerProfile;
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    CurrencyQty, GameCatalog, Item, ItemQty, Quest, QuestStep, QuestStepTask, WoodcuttingRecipe,
};
use mi2_sim::{quests::*, runner::SimJobToken, seeds::*};
use serde_json::json;

fn catalog() -> GameCatalog {
    let mut c = GameCatalog::default();
    c.items.insert(
        "Seed".into(),
        Item {
            id: "Seed".into(),
            display_name: "Seed".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "GP".into(),
                quantity: 1,
            },
            capabilities: Default::default(),
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    c.woodcutting_recipes.insert(
        "Tree".into(),
        WoodcuttingRecipe {
            id: "Tree".into(),
            display_name: "Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.,
            base_interval: 1000.,
            product: ItemQty {
                item_id: "Seed".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![Requirement {
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Woodcutting".into(),
                    level: 2,
                },
                is_or: false,
            }],
            display_requirements: vec![],
        },
    );
    let goal = json!({
        "Type": "MelvorBase:WoodcuttingCutTree",
        "Data": {"Recipe": "Tree", "MaxProgress": 20}
    });
    c.quests.insert(
        "Quest".into(),
        Quest {
            id: "Quest".into(),
            display_name: "Quest".into(),
            description: None,
            category: None,
            step_count: 1,
            ignore_completion: false,
            steps: vec![QuestStep {
                tasks: vec![QuestStepTask {
                    goals: vec![goal],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            rewards: Default::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c
}

fn seeds(c: &GameCatalog, include_locked: bool) -> SeedFinderReport {
    plan_seed_finder(
        c,
        &SeedFinderRequest {
            profile: PlayerProfile::default(),
            targets: vec![SeedTargetQty {
                item_id: "Seed".into(),
                quantity: 20,
            }],
            use_bank_stock: true,
            allow_shop_purchases: false,
            include_locked,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .unwrap()
}

#[test]
fn preview_retains_lock_and_matches_unlocked_time() {
    let mut c = catalog();
    assert!(seeds(&c, false).steps.is_empty());
    let preview = seeds(&c, true);
    assert!(preview.total_hours > 0.);
    assert!(!preview.steps[0].is_unlocked);
    assert!(preview.steps[0].lock_reason.is_some());
    c.woodcutting_recipes
        .get_mut("Tree")
        .unwrap()
        .requirements
        .clear();
    let real = seeds(&c, false);
    assert!(real.steps[0].is_unlocked);
    assert_eq!(real.total_hours, preview.total_hours);
    assert_eq!(real, seeds(&c, true));
}

fn quests(c: &GameCatalog) -> QuestProgressionReport {
    plan_quest_progression(
        c,
        &QuestProgressionRequest {
            profile: PlayerProfile::default(),
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .unwrap()
}

#[test]
fn claim_precedes_new_work_and_unlocks_followup_only_after_collection() {
    let mut c = catalog();
    let mut second = c.quests["Quest"].clone();
    second.id = "Second".into();
    second.requirements = vec![Requirement {
        is_or: false,
        kind: RequirementKind::QuestComplete {
            quest_id: "Quest".into(),
        },
    }];
    c.quests.insert(second.id.clone(), second);
    let mut req = QuestProgressionRequest {
        profile: PlayerProfile::default(),
        use_bank_stock: true,
        min_thieving_success_chance: None,
    };
    req.profile.claimable_quests.insert("Quest".into());
    let plan = |req: &QuestProgressionRequest| {
        plan_quest_progression(&c, req, &SimJobToken::new()).unwrap()
    };
    let report = plan(&req);
    assert_eq!(report.next_recommended_quest_id.as_deref(), Some("Quest"));
    assert_eq!(report.completed_quests, 0);
    let first = &report.quests[0];
    assert_eq!(first.status, QuestStatus::Claimable);
    assert_eq!(first.current_step_index, first.total_steps);
    assert_eq!(first.total_estimated_hours, 0.);
    assert!(!first.ready_to_start);
    assert!(first.steps[0].completed);
    assert!(first.steps[0].objectives[0].is_satisfied);
    assert_eq!(first.steps[0].objectives[0].remaining_quantity, 0);
    assert_eq!(report.quests[1].status, QuestStatus::Locked);
    req.profile.complete_quest("Quest");
    let after = plan(&req);
    assert_eq!(after.completed_quests, 1);
    assert_eq!(after.quests[0].status, QuestStatus::Completed);
    assert_eq!(after.quests[1].status, QuestStatus::Available);
}

#[test]
fn inaccessible_tree_is_not_a_timed_recommendation() {
    let mut c = catalog();
    let locked = quests(&c);
    let q = &locked.quests[0];
    assert_eq!(q.total_estimated_hours, 0.);
    assert!(!q.ready_to_start);
    assert!(!q.steps[0].objectives[0].is_satisfied);
    assert!(q.steps[0].objectives[0].detail.contains("ETA unavailable"));
    assert!(locked.next_recommended_quest_id.is_none());
    c.woodcutting_recipes
        .get_mut("Tree")
        .unwrap()
        .requirements
        .clear();
    let open = quests(&c);
    assert_eq!(open.next_recommended_quest_id.as_deref(), Some("Quest"));
    assert!(open.quests[0].ready_to_start);
    assert!((open.quests[0].execution_hours - 20. / 3600.).abs() < 0.00001);
}

#[test]
fn quest_selection_skips_blocked_work_and_prices_only_observed_output() {
    let mut c = catalog();
    let mut alt = c.quests["Quest"].clone();
    alt.id = "Second".into();
    let task = &mut alt.steps[0].tasks[0];
    task.goals.clear();
    task.cost_items.push(ItemQty {
        item_id: "Seed".into(),
        quantity: 20,
    });
    c.quests.insert(alt.id.clone(), alt);
    for id in ["A", "B"] {
        c.artisan_recipes.insert(
            id.into(),
            mi2_data::ArtisanRecipe {
                id: id.into(),
                skill_id: "MelvorBase:Crafting".into(),
                display_name: id.into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 10.,
                base_interval: 1000.,
                steps: 1,
                ingredients: Default::default(),
                products: vec![mi2_data::ChanceItemQty {
                    item_id: "Seed".into(),
                    quantity: 2,
                    chance: 1.,
                    is_collectable: false,
                }],
                requirements: if id == "A" {
                    c.woodcutting_recipes["Tree"].requirements.clone()
                } else {
                    vec![]
                },
                display_requirements: vec![],
                goal_categories: vec![],
            },
        );
    }
    let report = quests(&c);
    assert_eq!(report.next_recommended_quest_id.as_deref(), Some("Second"));
    let second = report
        .quests
        .iter()
        .find(|q| q.quest_id == "Second")
        .unwrap();
    assert!(
        (second.execution_hours - 10. / 3600.).abs() < 0.00001,
        "{second:?}"
    );
    c.artisan_recipes.get_mut("B").unwrap().products[0].chance = 0.;
    let report = quests(&c);
    let second = report
        .quests
        .iter()
        .find(|q| q.quest_id == "Second")
        .unwrap();
    assert_eq!(second.execution_hours, 0.);
    assert!(!second.ready_to_start);

    c.artisan_recipes.remove("B");
    let report = quests(&c);
    assert!(report.next_recommended_quest_id.is_none());
    assert!(report.quests.iter().all(|q| q.execution_hours == 0.0));
}
