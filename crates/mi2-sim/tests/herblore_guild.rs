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
            match row.status {
                MasteryTaskStatus::Ready => {
                    assert!(row.progress_per_hour > 0.0 && row.progress_per_hour.is_finite());
                    counts[i][0] += 1;
                }
                MasteryTaskStatus::Locked => counts[i][1] += 1,
                _ => panic!("{}", row.task_id),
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
    for recipe in c.herblore_recipes.values() {
        for cost in &recipe.ingredients.items {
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
