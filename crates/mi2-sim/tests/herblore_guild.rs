use mi2_data::profile::PlayerProfile;
use mi2_data::requirements::{MAX_LIVE_SKILL_LEVEL, RequirementKind};
use mi2_sim::mastery::{MasteryRushRequest, MasteryTaskStatus, plan_mastery_rush};
use mi2_sim::runner::SimJobToken;

#[test]
#[ignore = "set MI2_BASE_JSON to the extracted MelvorBase.json"]
fn banked_potions_do_not_replace_brewing_history() {
    let json = std::fs::read_to_string(std::env::var("MI2_BASE_JSON").unwrap()).unwrap();
    let c = mi2_data::load_catalog_from_str(&json, "", Default::default()).unwrap();
    let skill = "MelvorBase:Herblore";
    let mut p = PlayerProfile::default();
    p.farming_recipe_statistics
        .entry("MelvorBase:FarmingRecipeHarvested".into())
        .or_default()
        .insert("MelvorBase:PenrilHerb".into(), 1.);
    for id in c.skills.keys() {
        p.set_skill_level(id, MAX_LIVE_SKILL_LEVEL);
    }
    for id in c.items.keys() {
        p.owned_pool.set_bank_quantity(id, 1_000_000_000);
    }
    for shop in c
        .shop_purchases
        .values()
        .filter(|s| s.provides.items.is_empty())
    {
        p.set_shop_purchase(&shop.id, 1);
    }
    for rank in c
        .mastery_guild_ranks
        .values()
        .filter(|r| r.skill_id.as_deref() == Some(skill))
    {
        p.unlock_mastery_guild_rank(skill, rank.id.clone());
    }
    let census = |p: &PlayerProfile| {
        let req = MasteryRushRequest {
            profile: p.clone(),
            skill_id: skill.into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        };
        let report = plan_mastery_rush(&c, &req, None, &SimJobToken::new()).unwrap();
        // Both direct tasks and tasks with a payable lower-tier brew are
        // Ready. Only a direct task can name a single action to start.
        let mut counts = [[0; 2]; 2];
        for row in report.all_tasks {
            let Some(goal) = &c.mastery_guild_tasks[&row.task_id].goal else {
                continue;
            };
            let i = match goal["Type"].as_str() {
                Some("MelvorBase:HerbloreBrewPotionGroup") => 0,
                Some("MelvorBase:HerbloreBrewPotionCategory") => 1,
                _ => continue,
            };
            assert_eq!(row.status, MasteryTaskStatus::Ready, "{}", row.task_id);
            assert!(row.progress_per_hour > 0.0 && row.progress_per_hour.is_finite());
            if row.best_activity_target.is_some() {
                counts[i][0] += 1;
            } else {
                assert!(row.detail.contains(" to unlock "), "{}", row.detail);
                counts[i][1] += 1;
            }
        }
        counts
    };
    assert_eq!(census(&p), [[0, 138], [12, 18]]);
    for recipe in c.herblore_recipes.values() {
        for req in c.effective_herblore_recipe_requirements(recipe) {
            if let RequirementKind::ItemStatistic {
                statistic_id,
                item_id,
                value,
            } = req.kind
            {
                assert_eq!(statistic_id, "MelvorBase:HerbloreItemGained");
                let previous = p.item_statistic(&statistic_id, &item_id);
                p.set_item_statistic(statistic_id, item_id, previous.max(value));
            }
        }
    }
    assert_eq!(census(&p), [[138, 0], [30, 0]]);
}

#[test]
#[ignore = "set MI2_BASE_JSON to the extracted MelvorBase.json"]
fn planner_brews_only_missing_history_before_the_matching_guild_task() {
    use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
    use mi2_sim::runner::SimRunner;
    use std::sync::Arc;

    let json = std::fs::read_to_string(std::env::var("MI2_BASE_JSON").unwrap()).unwrap();
    let mut c = mi2_data::load_catalog_from_str(&json, "", Default::default()).unwrap();
    let skill = "MelvorBase:Herblore";
    let lower = "MelvorBase:WoodcuttingPotionP1A";
    let stat = "MelvorBase:HerbloreItemGained";
    c.mastery_guild_tasks
        .retain(|_, task| task.id == "MelvorBase:HerbloreTask72");
    let mut p = PlayerProfile::default();
    p.set_skill_level(skill, MAX_LIVE_SKILL_LEVEL);
    p.set_skill_level("MelvorBase:Woodcutting", 5);
    p.set_skill_level("MelvorBase:Crafting", 10);
    p.set_skill_level("MelvorBase:Farming", 5);
    p.farming_recipe_statistics
        .entry("MelvorBase:FarmingRecipeHarvested".into())
        .or_default()
        .insert("MelvorBase:PenrilHerb".into(), 1.);
    // Provision only these three recipes. Stocking the entire catalog of
    // reagents fills the starter bank and blocks the first new potion stack.
    for recipe in [
        lower,
        "MelvorBase:WoodcuttingPotionP2A",
        "MelvorBase:FishingPotionP1A",
    ] {
        for cost in &c.herblore_recipes[recipe].ingredients.items {
            p.owned_pool.set_bank_quantity(&cost.item_id, 100_000);
        }
    }
    p.owned_pool.set_bank_quantity(lower, 5000);
    let solve = |c, history| {
        let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());
        let mut profile = p.clone();
        profile.set_item_statistic(stat, lower, history);
        let req = PlannerRequest {
            profile,
            goal: Goal::Mastery {
                skill_id: skill.into(),
                rank_id: None,
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.,
            deep: false,
            excluded_skills: Default::default(),
        };
        let report = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
        report.fastest
    };
    // One bottle yields 15. The 1,000 threshold is absolute across replays.
    let partial = solve(c.clone(), 985.).unwrap();
    let complete = solve(c.clone(), 1000.).unwrap();
    assert_eq!(partial.steps.len(), complete.steps.len() + 1);
    assert_eq!(partial.steps[0].leftovers[lower], 5015);
    assert!(partial.steps[0].step.active_hours > 0.);
    assert_eq!(partial.steps[0].leftovers["MelvorBase:EmptyVial"], 99_999);

    // Add a synthetic second dependency, then close the loop.
    let fishing = "MelvorBase:FishingPotionP1A";
    let requires = |item: &str| mi2_data::requirements::Requirement {
        is_or: false,
        kind: RequirementKind::ItemStatistic {
            statistic_id: stat.into(),
            item_id: item.into(),
            value: 1000.,
        },
    };
    c.herblore_recipes
        .get_mut(lower)
        .unwrap()
        .requirements
        .push(requires(fishing));
    let nested = solve(c.clone(), 985.).unwrap();
    assert_eq!(nested.steps[0].leftovers[fishing], 1002);
    assert_eq!(nested.steps[1].leftovers[lower], 5015);
    c.herblore_recipes
        .get_mut(fishing)
        .unwrap()
        .requirements
        .push(requires(lower));
    assert!(solve(c, 985.).is_none());
}

#[test]
fn synthetic_herblore_unlock_brews_recursive_history_with_partial_progress() {
    use mi2_data::requirements::Requirement;
    use mi2_data::{
        ChanceItemQty, CostBundle, CurrencyQty, GameCatalog, HerbloreRecipe, Item,
        ItemCapabilities, ItemQty, MasteryGuildCategory, MasteryGuildTask, Skill,
    };
    use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
    use mi2_sim::runner::SimRunner;
    use serde_json::json;
    use std::sync::Arc;

    let skill = "MelvorBase:Herblore";
    let stat = "MelvorBase:HerbloreItemGained";
    let mut c = GameCatalog::default();
    c.skills.insert(
        skill.into(),
        Skill {
            id: skill.into(),
            display_name: "Herblore".into(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: vec![],
        },
    );
    let make_item = |id: &str| Item {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".into(),
            quantity: 1,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: vec![],
        ignore_completion: false,
    };
    for id in ["herb", "p1", "p2", "p3", "p3_alt"] {
        c.items.insert(id.into(), make_item(id));
    }
    let make_recipe = |id: &str, group: &str, prod: &str, reqs: Vec<Requirement>| HerbloreRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: Some("cat_a".into()),
        subcategory: None,
        potion_group: Some(group.into()),
        potency: Some("pot1".into()),
        potion_class: None,
        base_experience: 10.0,
        base_preparing_interval: 100.0,
        base_heating_interval: 100.0,
        base_stirring_interval: 100.0,
        base_bottling_interval: 100.0,
        ingredients: CostBundle {
            items: vec![ItemQty {
                item_id: "herb".into(),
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
        requirements: reqs,
        display_requirements: vec![],
    };
    let req_gained = |item: &str, val: f64, is_or: bool| Requirement {
        is_or,
        kind: RequirementKind::ItemStatistic {
            statistic_id: stat.into(),
            item_id: item.into(),
            value: val,
        },
    };
    // T1 -> T2 (requires 10 p1) -> T3 (requires 5 p2).
    // One Herblore batch yields 10 bottles (1+1+1+10 stages).
    c.herblore_recipes
        .insert("t1".into(), make_recipe("t1", "g1", "p1", vec![]));
    c.herblore_recipes.insert(
        "t2".into(),
        make_recipe("t2", "g2", "p2", vec![req_gained("p1", 10.0, false)]),
    );
    c.herblore_recipes.insert(
        "t3".into(),
        make_recipe("t3", "g3", "p3", vec![req_gained("p2", 5.0, false)]),
    );
    c.mastery_guild_categories.insert(
        "easy".into(),
        MasteryGuildCategory {
            id: "easy".into(),
            display_name: "Easy".into(),
            icon: String::new(),
            base_points: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_tasks.insert(
        "brew_g3".into(),
        MasteryGuildTask {
            id: "brew_g3".into(),
            skill_id: Some(skill.into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:HerbloreBrewPotionGroup",
                "Data": {
                    "Component": { "Entity": skill, "Component": "Action" },
                    "Id": "0",
                    "PotionGroup": "g3",
                    "Potency": "pot1",
                    "MaxProgress": 1
                }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_ranks.insert(
        "rank1".into(),
        mi2_data::MasteryGuildRank {
            id: "rank1".into(),
            skill_id: Some(skill.into()),
            display_name: "Rank 1".into(),
            point_percent_required: 1.0,
        },
    );

    let mut p = PlayerProfile::default();
    p.set_skill_level(skill, 99);
    p.owned_pool.set_bank_quantity("herb", 10_000);
    // Partial progress: 4/10 p1 already brewed, so only 6 more p1 needed (1 batch of t1 yields 10 p1 -> 14 total).
    p.set_item_statistic(stat, "p1", 4.0);

    let run = |cat: GameCatalog, prof: PlayerProfile| {
        let runner = SimRunner::new(Arc::new(cat), PlayerProfile::default());
        let req = PlannerRequest {
            profile: prof,
            goal: Goal::Mastery {
                skill_id: skill.into(),
                rank_id: None,
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            deep: false,
            excluded_skills: Default::default(),
        };
        plan_route(&runner, &req, &SimJobToken::new())
            .unwrap()
            .fastest
    };

    let route = run(c.clone(), p.clone()).expect("recursive herblore unlock route");
    // Step 0 brews only the missing 6 p1 (4 prior + 6 = 10), Step 1 brews 5 p2, Step 2 brews t3.
    assert_eq!(route.steps.len(), 3, "unexpected steps: {:?}", route.steps);
    assert_eq!(route.steps[0].leftovers["p1"], 6);
    assert_eq!(route.steps[1].leftovers["p2"], 5);

    // An OR-group ItemStatistic requirement must NOT be forcibly split/brewed.
    let mut or_cat = c.clone();
    or_cat.herblore_recipes.get_mut("t3").unwrap().requirements =
        vec![req_gained("p2", 5.0, false), req_gained("p1", 999.0, true)];
    let or_route = run(or_cat, p.clone());
    assert!(
        or_route.is_none(),
        "OR-group ItemStatistic should not trigger mandatory history brewing"
    );

    // An already-unlocked recipe in the same potion group bypasses history brewing.
    let mut alt_cat = c;
    alt_cat.herblore_recipes.insert(
        "t3_alt".into(),
        make_recipe("t3_alt", "g3", "p3_alt", vec![]),
    );
    let alt_route = run(alt_cat, p).expect("unlocked same-group route");
    assert_eq!(alt_route.steps.len(), 1);
}
