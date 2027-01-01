use super::*;
use mi2_data::{ArtisanRecipe, ChanceItemQty, CostBundle, ItemQty, MasteryGuildTask};

#[test]
fn guild_steps_require_completed_and_paid_crafts() {
    let skill = "MelvorBase:Beastcrafting";
    let mut catalog = GameCatalog::default();
    catalog.artisan_recipes.insert(
        "hat".into(),
        ArtisanRecipe {
            id: "hat".into(),
            skill_id: skill.into(),
            display_name: "Hat".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 75.,
            base_interval: 3000.,
            steps: 5,
            ingredients: CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "fang".into(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "feathers".into(),
                        quantity: 2,
                    },
                ],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "hat".into(),
                quantity: 1,
                chance: 1.,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    let mut profile = PlayerProfile::default();
    for (id, cap, progress) in [("early", 150, 150.), ("late", 900, 894.)] {
        catalog.mastery_guild_tasks.insert(id.into(), MasteryGuildTask {
            id: id.into(),
            skill_id: Some(skill.into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(serde_json::json!({"Type":"ArtisanCompleteStep","Data":{"Recipe":"hat","MaxProgress":cap}})),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        });
        let task = profile
            .mastery_guild_task_progress
            .entry(skill.into())
            .or_default()
            .entry(id.into())
            .or_default();
        task.progress = progress;
        task.completed = id == "early";
    }
    profile.owned_pool.set_bank_quantity("fang", 2);
    profile.owned_pool.set_bank_quantity("feathers", 4);
    let runner = SimRunner::new(std::sync::Arc::new(catalog), profile.clone());
    let req = PlannerRequest {
        profile,
        goal: Goal::Level {
            skill_id: skill.into(),
            level: 2,
            pin: None,
        },
        max_upgrades: 0,
        setup_hours: 0.,
        excluded_skills: Default::default(),
        deep: false,
    };
    let ctx = Context {
        runner: &runner,
        req: &req,
        token: &SimJobToken::new(),
        plans: ledger::Plans::for_goal(&req.goal),
    };
    let mut batch = Batch {
        target: SkillActionTarget::Artisan {
            skill_id: skill.into(),
            recipe_id: "hat".into(),
            alternative_reward_mode_id: None,
        },
        setup: SkillLoadout::default(),
        stop: StopCondition::MasteryTasks(Stock::from([
            ("early".into(), 150),
            ("late".into(), 900),
        ])),
        label: "Hat".into(),
        item_statistic: None,
        mastery: None,
        guard_hours: None,
        buffer: None,
    };
    let mut path = Path::new(&req);
    let forecast = batch.run(&ctx, &req.profile, false, SEED);
    assert_eq!(
        (forecast.sub_actions_performed, forecast.actions_completed),
        (10, 2)
    );
    let order = Stock::from([("fang".into(), 2), ("feathers".into(), 4)]);
    assert_eq!(demand(&forecast, &batch.setup), order);
    let mut short = req.profile.clone();
    short.owned_pool.set_bank_quantity("feathers", 3);
    assert_eq!(
        batch.run(&ctx, &short, true, SEED).stop_reason,
        StopReason::IngredientsDepleted
    );

    // Continuous routes forecast each draw again, using the progress earned
    // during preparation. Even one remaining step needs a funded recipe.
    for progress in [899., 895.] {
        let mut staged = Path::new(&req);
        let profile = &mut staged.ledger.profile;
        profile
            .mastery_guild_task_progress
            .get_mut(skill)
            .unwrap()
            .get_mut("late")
            .unwrap()
            .progress = progress;
        profile.owned_pool.set_bank_quantity("fang", 1);
        profile.owned_pool.set_bank_quantity("feathers", 2);
        let draw = batch.run(&ctx, profile, false, SEED + 1);
        assert_eq!(
            demand(&draw, &batch.setup),
            Stock::from([("fang".into(), 1), ("feathers".into(), 2)])
        );
        ctx.skill(&mut staged, &batch, SEED + 1).unwrap();
        assert!(batch.done(ctx.catalog(), &staged.ledger.profile));
        assert_eq!(staged.ledger.profile.owned_pool.bank_quantity("fang"), 0);
    }

    batch.calibrate(&ctx, &req.profile).unwrap();
    let buffer = batch.buffer.as_ref().unwrap();
    assert_eq!(buffer.recommended, order);
    assert_eq!((buffer.covered, buffer.trials), (40, 40));
    ctx.skill(&mut path, &batch, SEED).unwrap();
    assert!(batch.done(ctx.catalog(), &path.ledger.profile));
    let pool = &path.ledger.profile.owned_pool;
    assert_eq!(
        (pool.bank_quantity("fang"), pool.bank_quantity("feathers")),
        (0, 0)
    );
    assert_eq!(pool.bank_quantity("hat"), 2);
    path.ledger.profile.owned_pool.set_bank_quantity("fang", 1);
    path.ledger
        .profile
        .owned_pool
        .set_bank_quantity("feathers", 2);
    batch.stop = StopCondition::Actions(1);
    batch.calibrate(&ctx, &path.ledger.profile).unwrap();
    ctx.skill(&mut path, &batch, SEED + 1).unwrap();
    let pool = &path.ledger.profile.owned_pool;
    assert_eq!(
        (pool.bank_quantity("fang"), pool.bank_quantity("feathers")),
        (0, 0)
    );
    assert_eq!(pool.bank_quantity("hat"), 3);
    assert_eq!(path.buffers.len(), 2);
}
