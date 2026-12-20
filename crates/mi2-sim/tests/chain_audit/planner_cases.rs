use super::*;
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::skills::standard_xp_for_level;

fn setup() -> (SimRunner, PlannerRequest) {
    let mut c = fixture();
    for id in [SMITHING, MINING] {
        c.skills.insert(
            id.into(),
            mi2_data::Skill {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![],
            },
        );
    }
    let craft = recipe("MelvorBase:Slow", &[ORE], &[FINISHED]);
    let mut fast = recipe("MelvorBase:New", &[ORE], &[FINISHED]);
    fast.base_experience = 300.;
    fast.requirements.push(Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: SMITHING.into(),
            level: 2,
        },
    });
    c.artisan_recipes.insert(fast.id.clone(), fast);
    c.artisan_recipes.insert(craft.id.clone(), craft);
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(SMITHING, 1, standard_xp_for_level(2) - 1.);
    profile.owned_pool.set_bank_quantity(ORE, 40);
    let goal = Goal::Level {
        skill_id: SMITHING.into(),
        level: 3,
        pin: None,
    };
    (
        runner(c),
        PlannerRequest {
            profile,
            goal,
            max_upgrades: 0,
            setup_hours: 0.,
            deep: true,
            excluded_skills: Default::default(),
        },
    )
}
#[test]
fn unlock_then_switch_and_stop_at_actual_level() {
    let (r, mut q) = setup();
    for pinned in [false, true] {
        if pinned {
            q.goal = Goal::Level {
                skill_id: SMITHING.into(),
                level: 3,
                pin: Some(ChainTarget::SkillAction(SkillActionTarget::Artisan {
                    skill_id: SMITHING.into(),
                    recipe_id: "MelvorBase:New".into(),
                    alternative_reward_mode_id: None,
                })),
            };
        }
        let report = plan_route(&r, &q, &SimJobToken::new()).unwrap();
        let best = report
            .fastest
            .as_ref()
            .unwrap_or_else(|| panic!("{:?}", report.rejected));
        let ids: Vec<_> = best
            .steps
            .iter()
            .map(|s| s.step.activity_id.as_str())
            .collect();
        assert_eq!(ids, ["MelvorBase:Slow", "MelvorBase:New"]);
        assert_eq!(best.steps[0].step.actions, 1);
        let craft = best
            .crafts
            .iter()
            .find(|c| c.recipe_id == "MelvorBase:New")
            .unwrap();
        assert_eq!(craft.mean_actions, 1.);
        assert_eq!(craft.mean_products[FINISHED], 1.);
        assert_eq!((craft.min_actions, craft.max_actions), (1, 1));
        assert!(best.final_levels[SMITHING] >= 3);
        assert_eq!(best.manual_switches, 1);
        assert_eq!(q.profile.owned_pool.bank_quantity(ORE), 40);
        assert_eq!(best.setup_hours, 0.);
    }
}
#[test]
fn additional_and_final_counts_and_out_of_stock_wait() {
    let (r, mut q) = setup();
    q.profile.owned_pool.set_bank_quantity(FINISHED, 3);
    q.profile.owned_pool.set_bank_quantity(ORE, 0);
    q.profile.afk_schedule = AfkSchedule::Repeating(vec![4., 6.]);
    q.excluded_skills.insert(MINING.to_owned());
    for (n, final_bank, expected) in [(5, false, 5), (5, true, 2), (1, true, 0)] {
        q.goal = Goal::Item {
            item_id: FINISHED.into(),
            quantity: n,
            final_bank,
        };
        let report = plan_route(&r, &q, &SimJobToken::new()).unwrap();
        let best = report
            .fastest
            .as_ref()
            .unwrap_or_else(|| panic!("{:?}", report.rejected));
        if expected == 0 {
            assert!(best.steps.is_empty());
            assert_eq!(best.hours, 0.);
            continue;
        }
        assert_eq!(best.steps[0].step.skill_id, MINING);
        assert_eq!(best.steps.last().unwrap().step.outputs[FINISHED], expected);
        assert_eq!(best.steps.last().unwrap().leftovers[FINISHED], expected + 3);
        assert_eq!(best.steps.last().unwrap().start_hours, 4.);
        assert!(best.hours > 4. && best.hours < 5.);
        assert_eq!(best.next_interaction_hours, 10.);
        assert_eq!(best.setup_hours, 0.);
    }
}
#[test]
fn cancelled_or_invalid_requests_and_parallel_reproducibility() {
    let (r, mut q) = setup();
    let token = SimJobToken::new();
    token.cancel();
    assert!(matches!(
        plan_route(&r, &q, &token),
        Err(SimError::Cancelled)
    ));
    let run = |n| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(n)
            .build()
            .unwrap()
            .install(|| {
                serde_json::to_value(plan_route(&r, &q, &SimJobToken::new()).unwrap()).unwrap()
            })
    };
    assert_eq!(run(1), run(3));
    q.setup_hours = -1.;
    assert!(plan_route(&r, &q, &SimJobToken::new()).is_err());
}

#[test]
fn a_locked_sole_source_trains_its_required_skill_even_without_optional_upgrades() {
    let mut c = fixture();
    c.skills.insert(
        SMITHING.into(),
        mi2_data::Skill {
            id: SMITHING.into(),
            display_name: "Smithing".into(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: vec![],
        },
    );
    let early = recipe("MelvorBase:Training", &[ORE], &[MISSING]);
    let mut locked = recipe("MelvorBase:Locked", &[ORE], &[FINISHED]);
    locked.requirements.push(Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: SMITHING.into(),
            level: 2,
        },
    });
    c.artisan_recipes.insert(early.id.clone(), early);
    c.artisan_recipes.insert(locked.id.clone(), locked);
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(SMITHING, 1, standard_xp_for_level(2) - 1.);
    profile.owned_pool.set_bank_quantity(ORE, 3);
    let goal = Goal::Item {
        item_id: FINISHED.into(),
        quantity: 2,
        final_bank: true,
    };
    let req = PlannerRequest {
        profile,
        goal,
        max_upgrades: 0,
        setup_hours: 0.,
        deep: true,
        excluded_skills: Default::default(),
    };
    let rep = plan_route(&runner(c), &req, &SimJobToken::new()).unwrap();
    let route = rep.fastest.unwrap_or_else(|| panic!("{:?}", rep.rejected));
    assert_eq!(route.final_levels[SMITHING], 2);
    assert_eq!(route.steps.last().unwrap().leftovers[FINISHED], 2);
    assert_eq!(route.steps.last().unwrap().leftovers[ORE], 0);
    assert_eq!(route.setup_hours, 0.);
    assert_eq!(route.phases[0].kind, "Prepare");
}

#[test]
fn linked_crafts_count_once_across_rank_changes_and_start_with_saved_progress() {
    let mut c = fixture();
    let id = "MelvorBase:MakeMetal";
    c.skills.insert(
        SMITHING.into(),
        mi2_data::Skill {
            id: SMITHING.into(),
            display_name: "Smithing".into(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: vec![],
        },
    );
    c.artisan_recipes
        .insert(id.into(), recipe(id, &[ORE], &[FINISHED]));
    for (key, percent, goal, link) in [("First", 0.5, 4, None), ("Second", 1.0, 9, Some("First"))] {
        c.mastery_guild_ranks.insert(
            key.into(),
            mi2_data::MasteryGuildRank {
                id: key.into(),
                skill_id: Some(SMITHING.into()),
                display_name: key.into(),
                point_percent_required: percent,
            },
        );
        c.mastery_guild_tasks.insert(key.into(),mi2_data::MasteryGuildTask{id:key.into(),skill_id:Some(SMITHING.into()),category:"test".into(),custom_description:None,goal:Some(serde_json::json!({"Type":"MelvorBase:ArtisanCreateRecipe","Data":{"Recipe":id,"MaxProgress":goal}})),condition_goal:None,has_trigger_goal:false,linked_task:link.map(str::to_owned)});
    }
    let r = runner(c);
    let mut profile = PlayerProfile::default();
    profile
        .mastery_guild_task_progress
        .entry(SMITHING.into())
        .or_default()
        .entry("First".into())
        .or_default()
        .progress = 2.;
    profile.owned_pool.set_bank_quantity(ORE, 7);
    let goal = Goal::Mastery {
        skill_id: SMITHING.into(),
        rank_id: Some("Second".into()),
        min_thieving_success_chance: None,
    };
    let q = PlannerRequest {
        profile,
        goal,
        max_upgrades: 0,
        setup_hours: 0.,
        deep: true,
        excluded_skills: Default::default(),
    };
    let report = plan_route(&r, &q, &SimJobToken::new()).unwrap();
    let route = report
        .fastest
        .unwrap_or_else(|| panic!("{:?}", report.rejected));
    assert_eq!(route.crafts[0].mean_actions, 7.);
    assert_eq!(route.steps.last().unwrap().leftovers[FINISHED], 7);
    assert!(!route.steps.iter().any(|s| s.step.skill_id == MINING));
    assert!(
        route
            .phases
            .iter()
            .any(|p| p.kind == "Milestone" && p.label.contains("Second"))
    );
    assert_eq!(q.profile.owned_pool.bank_quantity(ORE), 7);
}

#[test]
fn a_running_batch_polls_its_own_job_and_never_credits_an_interrupted_action() {
    use mi2_sim::skills::{SkillSimConfig, StopCondition, StopReason, simulate_skill_trial};
    use rand_core::SeedableRng;
    let (runner, request) = setup();
    let token = SimJobToken::new();
    let cfg = SkillSimConfig {
        stop_condition: StopCondition::Actions(500_000),
        cancel_token: Some(token.clone()),
        ..Default::default()
    };
    let method = SkillActionTarget::Artisan {
        skill_id: SMITHING.into(),
        recipe_id: "MelvorBase:Slow".into(),
        alternative_reward_mode_id: None,
    };
    let fresh = token.next_generation();
    let out = simulate_skill_trial(
        runner.catalog(),
        &request.profile,
        &Default::default(),
        &method,
        &cfg,
        &mut rand_xoshiro::Xoshiro256PlusPlus::seed_from_u64(42),
    );
    assert_eq!(out.stop_reason, StopReason::Cancelled);
    assert_eq!(out.actions_completed, 0);
    assert!(out.items_produced.is_empty());
    assert!(!fresh.is_cancelled());
}

#[test]
fn afk_stock_for_two_consecutive_methods_can_be_prepared_in_one_order() {
    let (runner, mut req) = setup();
    req.profile.owned_pool.set_bank_quantity(ORE, 0);
    req.profile.afk_schedule = AfkSchedule::Repeating(vec![4.]);
    req.goal = Goal::Level {
        skill_id: SMITHING.into(),
        level: 3,
        pin: Some(ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: SMITHING.into(),
            recipe_id: "MelvorBase:New".into(),
            alternative_reward_mode_id: None,
        })),
    };
    let result = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
    let route = result
        .fastest
        .unwrap_or_else(|| panic!("{:?}", result.rejected));
    assert!(
        route.bulk_prep.is_some(),
        "{:?} {:?}",
        route.phases,
        result.rejected
    );
    assert_eq!(
        route
            .steps
            .iter()
            .filter(|s| s.step.skill_id == MINING)
            .count(),
        1
    );
    assert_eq!(route.steps[0].step.outputs[ORE], 2);
    assert_eq!(route.steps.last().unwrap().leftovers[ORE], 0);
    assert_eq!(route.buffers.len(), 2);
    assert_eq!(route.manual_switches, 2);
    assert_eq!(route.steps.last().unwrap().start_hours, 8.);
    assert!(route.hours >= 8. && route.hours < 9.);
    assert!(route.buffers.iter().all(|b| b.covered == b.trials));
}

#[test]
fn locked_mandatory_ingredient_trains_its_supplier_without_spending_optional_budget() {
    let (base, mut req) = setup();
    let mut catalog = base.catalog().as_ref().clone();
    let ore = catalog
        .mining_recipes
        .get_mut("MelvorBase:MineOre")
        .unwrap();
    let mut training = ore.clone();
    training.id = "MelvorBase:Practice".into();
    training.product = item_qty(MISSING);
    ore.requirements.push(Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: MINING.into(),
            level: 2,
        },
    });
    catalog.mining_recipes.insert(training.id.clone(), training);
    req.goal = Goal::Level {
        skill_id: SMITHING.into(),
        level: 2,
        pin: None,
    };
    req.profile.owned_pool.set_bank_quantity(ORE, 0);
    req.profile
        .set_skill_progress(MINING, 1, standard_xp_for_level(2) - 1.);
    req.excluded_skills.insert(MINING.to_owned());
    catalog.mastery_guild_ranks.insert(
        "Apprentice".into(),
        mi2_data::MasteryGuildRank {
            id: "Apprentice".into(),
            skill_id: Some(SMITHING.into()),
            display_name: "Apprentice".into(),
            point_percent_required: 1.,
        },
    );
    catalog.mastery_guild_tasks.insert("Forge".into(),mi2_data::MasteryGuildTask{
        id:"Forge".into(),skill_id:Some(SMITHING.into()),category:"test".into(),custom_description:None,goal:Some(serde_json::json!({"Type":"MelvorBase:ArtisanCreateRecipe","Data":{"Recipe":"MelvorBase:Slow","MaxProgress":1}})),
        condition_goal:None,has_trigger_goal:false,linked_task:None
    });
    let runner = runner(catalog);
    for goal in [
        req.goal.clone(),
        Goal::Mastery {
            skill_id: SMITHING.to_owned(),
            rank_id: Some("Apprentice".to_owned()),
            min_thieving_success_chance: None,
        },
    ] {
        req.goal = goal;
        let result = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
        let route = result
            .fastest
            .unwrap_or_else(|| panic!("{:?}", result.rejected));
        assert_eq!(
            route
                .steps
                .iter()
                .map(|s| s.step.activity_id.as_str())
                .collect::<Vec<_>>(),
            [
                "MelvorBase:Practice",
                "MelvorBase:MineOre",
                "MelvorBase:Slow"
            ]
        );
        assert_eq!(route.setup_hours, 0.);
        assert_eq!(route.final_levels[MINING], 2);
        assert_eq!(route.final_levels[SMITHING], 2);
    }
}

#[test]
fn amounts_reserved_for_a_batch_remain_visible_until_spent() {
    let (runner, mut req) = setup();
    req.profile.set_skill_progress(SMITHING, 1, 0.);
    req.profile.owned_pool.set_bank_quantity(ORE, 1);
    req.goal = Goal::Level {
        skill_id: SMITHING.into(),
        level: 2,
        pin: None,
    };
    let result = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
    let route = result
        .fastest
        .unwrap_or_else(|| panic!("{:?}", result.rejected));
    let prep = &route.steps[0];
    let craft = &route.steps[1];
    assert_eq!(prep.step.skill_id, MINING);
    assert_eq!(prep.leftovers[ORE], 1 + prep.step.outputs[ORE]);
    assert_eq!(
        craft.leftovers[ORE] + craft.step.inputs[ORE],
        prep.leftovers[ORE]
    );
}

#[test]
fn next_step_credits_shared_training_once_and_uses_the_actual_bank() {
    let (runner, mut req) = setup();
    req.goal = serde_json::from_str(r#"{"Next":{}}"#).unwrap();
    assert_eq!(serde_json::to_string(&req.goal).unwrap(), r#"{"Next":{}}"#);
    let cap = standard_xp_for_level(99);
    req.profile.set_skill_progress(MINING, 98, cap - 38.);
    req.profile.set_skill_progress(SMITHING, 98, cap - 1_100.);
    req.profile.owned_pool.set_bank_quantity(ORE, 0);
    for deep in [false, true] {
        req.deep = deep;
        let result = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
        let next = result.next.unwrap();
        assert_eq!((next.at_99, next.total), (0, 2));
        assert!((next.useful_xp[MINING] - 38.).abs() < 1e-8);
        assert!((next.useful_xp[SMITHING] - 1_100.).abs() < 1e-8);
        let route = result.fastest.unwrap();
        assert_eq!(route.steps[0].step.activity_id, "MelvorBase:MineOre");
        assert_eq!(route.steps[0].step.actions, 4);
        assert_eq!(route.steps[1].step.activity_id, "MelvorBase:New");
        assert_eq!(route.steps[1].step.actions, 4);
        assert_eq!(req.profile.owned_pool.bank_quantity(ORE), 0);
    }
    req.profile.set_skill_level(MINING, 100);
    req.profile.owned_pool.set_bank_quantity(ORE, 4);
    let result = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
    let next = result.next.unwrap();
    assert_eq!(next.at_99, 1);
    assert!(!next.useful_xp.contains_key(MINING));
    assert_eq!(
        result.fastest.unwrap().steps[0].step.activity_id,
        "MelvorBase:New"
    );

    req.profile.set_skill_level(SMITHING, 99);
    let done = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
    assert_eq!(done.next.unwrap().at_99, 2);
    assert!(done.fastest.is_none() && done.rejected.is_empty());
    assert_eq!(done.evaluated, 0);
}

#[test]
fn next_step_combines_limited_banked_ingredients_with_gathering() {
    let (r, mut req) = setup();
    let mut catalog = r.catalog().as_ref().clone();
    catalog.artisan_recipes.clear();
    let mix = recipe("MelvorBase:Mixed", &[MISSING, ORE], &[FINISHED]);
    catalog.artisan_recipes.insert(mix.id.clone(), mix);
    let r = runner(catalog);
    req.goal = Goal::Next {};
    req.profile.set_skill_level(MINING, 99);
    req.profile.set_skill_level(SMITHING, 45);
    req.profile.owned_pool.set_bank_quantity(ORE, 0);
    req.profile.owned_pool.set_bank_quantity(MISSING, 7);
    let result = plan_route(&r, &req, &SimJobToken::new()).unwrap();
    let plan = result
        .fastest
        .unwrap_or_else(|| panic!("{:?}", result.rejected));
    assert_eq!(plan.steps[0].step.outputs[ORE], 7);
    assert_eq!(plan.steps[1].step.inputs[MISSING], 7);
    assert_eq!(plan.steps[1].step.actions, 7);
    assert_eq!(result.next.unwrap().useful_xp[SMITHING], 140.);
}

#[test]
fn next_step_respects_checkins_offline_cap_and_cancellation() {
    let (runner, mut req) = setup();
    req.goal = Goal::Next {};
    req.profile.set_skill_level(SMITHING, 99);
    req.profile.afk_schedule = AfkSchedule::Repeating(vec![4., 8.]);
    req.profile.offline_cap_hours = Some(0.5);
    let result = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
    let route = result.fastest.unwrap();
    assert!((route.hours - 0.5).abs() < 1e-8);
    assert_eq!(route.next_interaction_hours, 4.);
    assert_eq!(route.steps[0].step.actions, 1_800);
    let token = SimJobToken::new();
    token.cancel();
    assert!(matches!(
        plan_route(&runner, &req, &token),
        Err(SimError::Cancelled)
    ));
}

#[test]
fn next_step_distinguishes_locked_progress_from_a_finished_account() {
    let (r, mut req) = setup();
    let mut catalog = r.catalog().as_ref().clone();
    catalog.mining_recipes.clear();
    let r = runner(catalog);
    req.goal = Goal::Next {};
    req.profile.set_skill_level(SMITHING, 99);
    let result = plan_route(&r, &req, &SimJobToken::new()).unwrap();
    let next = result.next.unwrap();
    assert_eq!((next.at_99, next.total), (1, 2));
    assert!(result.fastest.is_none());
    assert!(result.rejected[0].contains("Mining"));
}
