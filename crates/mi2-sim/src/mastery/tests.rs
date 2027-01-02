use super::*;
use serde_json::json;

fn score(goal: serde_json::Value, act: ActivityRate) -> (f64, MasteryTaskStatus) {
    let task = MasteryGuildTask {
        id: "T".into(),
        skill_id: None,
        category: "Test".into(),
        custom_description: None,
        goal: Some(goal),
        condition_goal: None,
        has_trigger_goal: false,
        linked_task: None,
    };
    let catalog = GameCatalog::default();
    let profile = PlayerProfile::default();
    let token = SimJobToken::new();
    let mut prices = supplies::Estimator::new(&catalog, &profile, true, None, &token);
    let (rate, _, status, _, _) =
        match_task_to_best_activity(&catalog, &profile, "Test", &task, 10., &[act], &mut prices);
    (rate, status)
}

#[test]
fn bait_clean_and_species_goals_only_credit_qualifying_catches() {
    let mut a = ActivityRate {
        actions_per_hr: 42.,
        ..Default::default()
    };
    a.inputs.clean = 12.;
    a.inputs.species.insert("Rare".into(), 0.4);
    for (data, expected) in [
        (json!({}), 42.),
        (json!({"UsingBait":true}), 0.),
        (json!({"UsingBait":true,"WithoutFail":true}), 0.),
        (json!({"UsingBait":true,"Species":"Rare"}), 0.),
        (json!({"WithoutFail":true}), 12.),
        (json!({"Species":"Rare"}), 0.4),
    ] {
        let result = score(
            json!({"Type":"MelvorBase:HuntingTrapAnimal","Data":data}),
            a.clone(),
        );
        assert_eq!(result.0, expected);
        assert_eq!(result.1 == MasteryTaskStatus::Ready, expected > 0.);
    }
    assert_eq!(
        score(
            json!({"Type":"MelvorBase:HuntingTrapAnimalLocation","Data":{"UsingBait":true}}),
            a.clone()
        )
        .0,
        0.
    );
    a.inputs.baited = 30.;
    let mut observed = crate::skills::hunting::Catches::default();
    observed.record(Some("Rare"), true, false);
    observed.record(Some("Other"), true, true);
    observed.record(Some("Rare"), false, true);
    a.inputs.qualified = Some((observed.clone(), 1.));
    let combined = json!({"Data":{"UsingBait":true,"WithoutFail":true,"Species":"Rare"}});
    assert_eq!(a.inputs.catches(&combined, 42.), 0.);
    observed.record(Some("Rare"), true, true);
    a.inputs.qualified = Some((observed, 1.));
    assert_eq!(a.inputs.catches(&combined, 42.), 1.);
    assert_eq!(
        score(
            json!({"Type":"MelvorBase:HuntingTrapAnimal","Data":{"UsingBait":true}}),
            a
        )
        .0,
        30.
    );
}

#[test]
fn incidental_progress_uses_only_catches_before_bait_runs_out() {
    let mut a = ActivityRate {
        actions_per_hr: 100.,
        ..Default::default()
    };
    a.inputs.baited = 25.;
    for goal in [
        "MelvorBase:HuntingTrapAnimal",
        "MelvorBase:HuntingTrapAnimalLocation",
    ] {
        let t = MasteryGuildTask {
            id: "Baited".into(),
            skill_id: None,
            category: "Test".into(),
            custom_description: None,
            goal: Some(json!({"Type":goal,"Data":{"UsingBait":true,"MaxProgress":100}})),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        };
        let mut progress = HashMap::from([("Baited", (0., 100., false))]);
        credit_incidental_task_progress(
            &GameCatalog::default(),
            &[&t],
            &HashSet::new(),
            &a,
            1.,
            100.,
            &mut progress,
            &mut PlayerProfile::default(),
            None,
            None,
            false,
            None,
        );
        assert_eq!(progress["Baited"], (25., 100., false), "{goal}");
        let mut progress = HashMap::from([("Baited", (0., 25., false))]);
        let mut near = a.clone();
        near.inputs.baited = 25. - 1e-12;
        credit_incidental_task_progress(
            &GameCatalog::default(),
            &[&t],
            &HashSet::new(),
            &near,
            1.,
            100.,
            &mut progress,
            &mut PlayerProfile::default(),
            None,
            None,
            false,
            None,
        );
        assert_eq!(progress["Baited"], (25., 25., false), "{goal}");
    }
}

#[test]
fn brew_and_category_goals_count_outputs_and_preservation_is_item_specific() {
    let a = ActivityRate {
        actions_per_hr: 50.,
        outputs_per_hr: 1000.,
        preservation_per_hr: 30.,
        preserved_per_hr: HashMap::from([("Herb".into(), 9.), ("Vial".into(), 21.)]),
        ..Default::default()
    };
    for kind in [
        "HerbloreBrewPotionCategory",
        "HerbloreBrewPotionGroup",
        "ArtisanCreateRecipeGoalCategory",
    ] {
        assert_eq!(
            score(
                json!({"Type":format!("MelvorBase:{kind}"),"Data":{}}),
                a.clone()
            )
            .0,
            1000.
        );
    }
    assert_eq!(
        score(
            json!({"Type":"MelvorBase:ArtisanCreateRecipe","Data":{}}),
            a.clone()
        )
        .0,
        50.
    );
    assert_eq!(
        score(
            json!({"Type":"MelvorBase:PreserveHerbloreItem","Data":{"Item":"Herb"}}),
            a
        )
        .0,
        9.
    );
}

#[test]
fn linked_milestones_only_spend_incremental_stock_and_exhaustion_blocks_a_new_batch() {
    let catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_bank_quantity("Trap", 8);
    profile.owned_pool.set_consumable_quantity("Trap", 8);
    let mut inputs = supplies::Inputs::default();
    inputs.per_hour.insert("Trap".into(), 4.);
    let token = SimJobToken::new();
    let mut prices = supplies::Estimator::new(&catalog, &profile, true, None, &token);
    let first = prices.quote(&inputs, 1.).unwrap();
    let second = prices.quote(&inputs, 2.).unwrap();
    assert_eq!(first.hours, 0.);
    assert!(prices.quote(&inputs, 2.25).is_none());
    let rate = ActivityRate {
        inputs: inputs.clone(),
        ..Default::default()
    };
    let reason = prices.shortfall(&[(&rate, 4.)], 9.);
    assert!(reason.contains("Trap"));
    assert!(!reason.contains("gear"));
    first.commit(&catalog, &mut profile, &Default::default());
    assert_eq!(profile.owned_pool.consumable_quantity("Trap"), 4);
    second.commit(&catalog, &mut profile, &first);
    assert_eq!(profile.owned_pool.bank_quantity("Trap"), 0);
    assert_eq!(profile.owned_pool.consumable_quantity("Trap"), 0);
    let mut prices = supplies::Estimator::new(&catalog, &profile, true, None, &token);
    assert!(prices.quote(&inputs, 1.).is_none());
}

#[test]
fn preserved_stock_is_required_once_and_can_fund_the_next_milestone() {
    let catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    let mut inputs = supplies::Inputs::default();
    inputs.per_hour.insert("Trap".into(), 0.);
    inputs.minimum.insert("Trap".into(), 1);
    inputs.reserve.insert("Trap".into(), 1.);
    let token = SimJobToken::new();
    let mut prices = supplies::Estimator::new(&catalog, &profile, true, None, &token);
    assert!(prices.quote(&inputs, 1.).is_none());
    profile.owned_pool.set_bank_quantity("Trap", 1);
    let mut prices = supplies::Estimator::new(&catalog, &profile, true, None, &token);
    let first = prices.quote(&inputs, 500.).unwrap();
    assert_eq!(first.needs["Trap"], 1);
    inputs.per_hour.insert("Trap".into(), 1.);
    assert!(prices.quote(&inputs, 1.).is_none());
    inputs.reserve.clear();
    let paid = prices.quote(&inputs, 1.).unwrap();
    first.commit(&catalog, &mut profile, &Default::default());
    assert_eq!(profile.owned_pool.bank_quantity("Trap"), 1);
    paid.commit(&catalog, &mut profile, &first);
    assert_eq!(profile.owned_pool.bank_quantity("Trap"), 0);
}

fn rush(catalog: &GameCatalog, skill: &str) -> MasteryRushReport {
    rush_with(catalog, skill, PlayerProfile::default())
}

fn rush_with(catalog: &GameCatalog, skill: &str, profile: PlayerProfile) -> MasteryRushReport {
    plan_mastery_rush(
        catalog,
        &MasteryRushRequest {
            profile,
            skill_id: skill.into(),
            target_rank_id: Some("final".into()),
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .unwrap()
}

fn add_task(catalog: &mut GameCatalog, skill: &str, id: &str, goal: serde_json::Value) {
    let active = goal["Data"]["MaxProgress"].is_number();
    catalog.mastery_guild_tasks.insert(
        id.into(),
        MasteryGuildTask {
            id: id.into(),
            skill_id: Some(skill.into()),
            category: "Test".into(),
            custom_description: None,
            goal: active.then(|| goal.clone()),
            condition_goal: (!active).then_some(goal),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    catalog.mastery_guild_ranks.insert(
        "final".into(),
        mi2_data::MasteryGuildRank {
            id: "final".into(),
            skill_id: Some(skill.into()),
            display_name: "Final".into(),
            point_percent_required: 1.,
        },
    );
}

fn item(id: &str) -> mi2_data::Item {
    mi2_data::Item {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: mi2_data::CurrencyQty {
            currency_id: "GP".into(),
            quantity: 1,
        },
        capabilities: Default::default(),
        bank_tags: vec![],
        ignore_completion: false,
    }
}

fn trees() -> GameCatalog {
    use mi2_data::{ItemQty, WoodcuttingRecipe, requirements::Requirement};
    let skill = "MelvorBase:Woodcutting";
    let mut catalog = GameCatalog::default();
    let gate = Requirement {
        kind: RequirementKind::MasteryGuildRank {
            skill_id: skill.into(),
            rank_id: "first".into(),
        },
        is_or: false,
    };
    for (id, n, requirements) in [("A", 2, vec![]), ("B", 3, vec![gate])] {
        catalog.woodcutting_recipes.insert(
            id.into(),
            WoodcuttingRecipe {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 0.,
                base_interval: 1000.,
                product: ItemQty {
                    item_id: format!("{id}Log"),
                    quantity: 1,
                },
                base_max_health: 1,
                random_products_per_hit: vec![],
                random_products_per_cut: vec![],
                requirements,
                display_requirements: vec![],
            },
        );
        add_task(
            &mut catalog,
            skill,
            id,
            json!({
                "Type":"MelvorBase:WoodcuttingCutTree","Data":{"Recipe":id,"MaxProgress":n}
            }),
        );
    }
    let mut first = catalog.mastery_guild_ranks["final"].clone();
    first.id = "first".into();
    first.point_percent_required = 0.5;
    catalog.mastery_guild_ranks.insert(first.id.clone(), first);
    catalog.items.insert("BLog".into(), item("BLog"));
    catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);
    catalog
}

#[test]
fn sparse_saved_counters_do_not_reset_earlier_ranks_or_double_count_the_floor() {
    let skill = "MelvorBase:Woodcutting";
    let mut catalog = trees();
    let mut middle = catalog.mastery_guild_ranks["first"].clone();
    middle.id = "middle".into();
    middle.point_percent_required = 0.6;
    catalog
        .mastery_guild_ranks
        .insert(middle.id.clone(), middle);
    add_task(
        &mut catalog,
        skill,
        "C",
        json!({
            "Type":"MelvorBase:WoodcuttingCutTree","Data":{"Recipe":"A","MaxProgress":10}
        }),
    );
    catalog
        .mastery_guild_ranks
        .get_mut("first")
        .unwrap()
        .point_percent_required = 0.3;
    let mut profile = PlayerProfile::default();
    profile.unlock_mastery_guild_rank(skill, "middle");
    let tasks = profile
        .mastery_guild_task_progress
        .entry(skill.into())
        .or_default();
    tasks.entry("B".into()).or_default().progress = 1.;
    let req = MasteryRushRequest {
        profile,
        skill_id: skill.into(),
        target_rank_id: None,
        use_bank_stock: true,
        include_locked: true,
        min_thieving_success_chance: None,
    };
    let report = plan_mastery_rush(&catalog, &req, None, &SimJobToken::new()).unwrap();
    assert_eq!(report.target_rank.unwrap().id, "final");
    assert_eq!((report.earned_points, report.points_needed), (2, 1));
    assert_eq!(report.completed_task_count, 0);
    assert_eq!(report.rush_points_gained, 1);
    assert!(report.can_reach_target);
    let earlier = plan_mastery_rush(
        &catalog,
        &MasteryRushRequest {
            target_rank_id: Some("first".into()),
            ..req
        },
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(earlier.recommended_steps.is_empty());
    assert_eq!(earlier.points_needed, 0);
}

#[test]
fn rank_unlock_refreshes_activities_and_supply_routes_without_leveling() {
    let skill = "MelvorBase:Woodcutting";
    let catalog = trees();
    let mut profile = PlayerProfile::default();
    let mut inputs = supplies::Inputs::default();
    inputs.per_hour.insert("BLog".into(), 3.);
    let token = SimJobToken::new();
    let quote = |p: &PlayerProfile| {
        supplies::Estimator::new(&catalog, p, true, None, &token).quote(&inputs, 1.)
    };
    assert!(quote(&profile).is_none());
    profile.unlock_mastery_guild_rank(skill, "first");
    assert!((quote(&profile).unwrap().hours * 3600. - 3.).abs() < 0.01);
    let report = rush(&catalog, skill);
    assert!(report.can_reach_target, "{report:#?}");
    assert_eq!(report.projected_skill_level, 1);
    assert_eq!(report.recommended_steps[1].task_id, "B");
    let second = report.all_tasks.iter().find(|r| r.task_id == "B").unwrap();
    assert!(second.lock_reason.is_none());
    assert!(second.progress_per_hour > 0.);
    assert!((report.total_rush_hours * 3600. - 5.).abs() < 0.01);
}

const BOAR: &str = "test:Boar";
const HUNT: &str = "MelvorBase:Hunting";

fn boar() -> mi2_data::HuntingAnimal {
    use mi2_data::HuntingAnimal;
    HuntingAnimal {
        id: BOAR.into(),
        display_name: "Boar".into(),
        icon: String::new(),
        location: String::new(),
        tool: None,
        preferred_bait: None,
        bait_modifier_template: vec![],
        trap_type: None,
        base_experience: 0.0,
        log_to_journal: true,
        base_journal_tracking_experience: 0.0,
        base_journal_trapping_experience: 30.0,
        base_min_tracking_steps: 1,
        base_max_tracking_steps: 1,
        base_min_track_interval: 1000.0,
        base_max_track_interval: 1000.0,
        base_min_trap_interval: 1000.0,
        base_max_trap_interval: 1000.0,
        base_track_success_chance: 1.0,
        base_trap_success_chance: 1.0,
        products: vec![],
        surveying_products: vec![],
        rare_species: vec![],
        base_rare_species_chance: 0.0,
        enable_trapless: true,
        trapless_bonuses: vec![],
        trapless_requirements: vec![],
        requirements: vec![],
        display_requirements: vec![],
    }
}

fn bait_hunt(chance: f64) -> GameCatalog {
    let mut catalog = GameCatalog::default();
    let mut animal = boar();
    animal.log_to_journal = false;
    animal.base_journal_trapping_experience = 0.;
    animal.base_experience = 1.;
    animal.base_trap_success_chance = 0.5;
    animal.preferred_bait = Some("part".into());
    animal
        .bait_modifier_template
        .push(mi2_data::ComponentModifier {
            stat: mi2_data::StatKey {
                stats_type: "MelvorBase:HuntingAction".into(),
                name: "FlatTrappingSuccessChance".into(),
            },
            value: chance - 0.5,
            local_context: Some(json!({"Component":{"Entity":HUNT,"Component":"Action"}})),
            from_context: None,
            condition: None,
            scaling: None,
        });
    catalog.items.insert("part".into(), item("part"));
    catalog.hunting_animals.insert(BOAR.into(), animal);
    catalog
}

#[test]
fn rush_retries_a_refined_hunt_only_when_bait_is_optional() {
    // At these fixed seeds the pilot needs 11 bait, the stopped batch 12.
    let mut catalog = bait_hunt(0.915);
    let mut profile = PlayerProfile::default();
    for (required, stock) in [(false, 11), (true, 11), (true, 12)] {
        profile.owned_pool.set_bank_quantity("part", stock);
        add_task(
            &mut catalog,
            HUNT,
            "hunt",
            json!({"Type":"MelvorBase:HuntingTrapAnimal","Data":{"Animal":BOAR,"UsingBait":required,"MaxProgress":10}}),
        );
        let report = rush_with(&catalog, HUNT, profile.clone());
        let row = &report.all_tasks[0];
        assert_eq!(report.can_reach_target, !required || stock == 12, "{row:?}");
        if stock == 12 {
            assert_eq!(row.supply_bill.needs["part"], 12);
        } else if !required {
            assert!(row.supply_bill.needs.is_empty(), "{row:?}");
        }
    }
}

#[test]
fn matching_baited_tasks_share_the_same_whole_catches() {
    let mut catalog = bait_hunt(1.);
    for id in ["first", "sibling"] {
        add_task(
            &mut catalog,
            HUNT,
            id,
            json!({"Type":"MelvorBase:HuntingTrapAnimal","Data":{"Animal":BOAR,"UsingBait":true,"MaxProgress":2}}),
        );
    }
    catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_bank_quantity("part", 2);
    profile.owned_pool.set_consumable_quantity("part", 2);
    let report = rush_with(&catalog, HUNT, profile);
    assert!(report.can_reach_target, "{:?}", report.recommended_steps);
    // Both guild tasks are listed, but only one row buys bait and traps.
    assert_eq!(report.recommended_steps.len(), 2);
    assert_eq!(
        report
            .recommended_steps
            .iter()
            .filter(|s| s.active_hours > 0.)
            .count(),
        1
    );
    assert_eq!(
        report
            .recommended_steps
            .iter()
            .map(|s| s.supply_bill.actions)
            .sum::<f64>(),
        2.
    );
    assert_eq!(
        report
            .recommended_steps
            .iter()
            .filter_map(|s| s.supply_bill.needs.get("part"))
            .sum::<u64>(),
        2
    );
}

#[test]
fn rush_purchase_unlocks_animal_without_leveling() {
    let mut catalog = bait_hunt(1.);
    let pack = supplies::batch_tests::pack_fixture(1);
    catalog.shop_purchases = pack.shop_purchases;
    let mut bonus = catalog.hunting_animals[BOAR].bait_modifier_template[0].clone();
    bonus.stat.name = "PercentTrappingInterval".into();
    bonus.value = -0.5;
    catalog
        .shop_purchases
        .get_mut("pack")
        .unwrap()
        .provides
        .bonuses = Some(mi2_data::ModifierBundle {
        component: vec![bonus],
        ..Default::default()
    });
    catalog.currencies = pack.currencies;
    catalog.items.extend(pack.items);
    let mut next = boar();
    next.id = "second".into();
    next.base_journal_trapping_experience = 0.;
    next.requirements.push(mi2_data::requirements::Requirement {
        kind: RequirementKind::ShopPurchase {
            purchase_id: "pack".into(),
            amount: 1,
        },
        is_or: false,
    });
    catalog.hunting_animals.insert(next.id.clone(), next);
    add_task(
        &mut catalog,
        HUNT,
        "four",
        json!({"Type":"MelvorBase:HuntingTrapAnimal","Data":{"Animal":BOAR,"UsingBait":true,"MaxProgress":4}}),
    );
    for (id, n) in [(BOAR, 2), ("second", 1)] {
        add_task(
            &mut catalog,
            HUNT,
            id,
            json!({"Type":"MelvorBase:HuntingTrapAnimal","Data":{"Animal":id,"UsingBait":id==BOAR,"MaxProgress":n}}),
        );
    }
    catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_currency("coins", 15);
    let report = rush_with(&catalog, HUNT, profile);
    assert!(report.can_reach_target, "{:?}", report.recommended_steps);
    assert_eq!(report.projected_skill_level, 1);
    assert_eq!(report.recommended_steps[0].supply_bill.purchases["pack"], 1);
    assert!(
        report
            .recommended_steps
            .iter()
            .any(|r| r.task_id == "second")
    );
    let first = &report.recommended_steps[0];
    let next = report
        .recommended_steps
        .iter()
        .find(|r| r.task_id == "four")
        .unwrap();
    assert_eq!(next.current_progress, 2.);
    assert_eq!(next.supply_bill.needs["part"], 2);
    assert!(next.supply_bill.purchases.is_empty());
    assert!(next.incremental_hours < first.incremental_hours);
    assert!((next.xp_gained_during_step - first.xp_gained_during_step).abs() < 1e-8);
}

#[test]
fn journal_level_credits_condition_and_unlocks_animal_at_constant_skill_level() {
    use mi2_data::requirements::Requirement;
    let skill = HUNT;
    let mut catalog = GameCatalog::default();
    catalog.hunting_animals.insert(BOAR.into(), boar());
    let mut next = catalog.hunting_animals[BOAR].clone();
    next.id = "second".into();
    next.requirements.push(Requirement {
        kind: RequirementKind::HuntingMaxLevelAnimals { level: 2, count: 1 },
        is_or: false,
    });
    catalog.hunting_animals.insert(next.id.clone(), next);
    for id in [BOAR, "second"] {
        add_task(
            &mut catalog,
            skill,
            id,
            json!({
                "Type":"MelvorBase:HuntingTrapAnimal","Data":{"Animal":id,"MaxProgress":1}
            }),
        );
    }
    add_task(
        &mut catalog,
        skill,
        "journal",
        json!({
            "Type":"MelvorBase:HuntingMaxLevelAnimals","Data":{"Level":2,"Count":1}
        }),
    );
    catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);
    let report = rush(&catalog, skill);
    assert!(report.can_reach_target, "{report:#?}");
    assert_eq!(report.projected_skill_level, 1);
    assert_eq!(report.recommended_steps[1].task_id, "journal");
    assert_eq!(report.recommended_steps[1].incremental_hours, 0.);
    assert_eq!(report.recommended_steps[2].task_id, "second");
}

#[test]
fn count_whole_payouts_before_pricing_and_unlocking_the_next_tree() {
    let skill = "MelvorBase:Woodcutting";
    let mut catalog = trees();
    catalog.mastery_guild_ranks.remove("first");
    catalog.mastery_guild_tasks.clear();
    let tree = catalog.woodcutting_recipes.get_mut("A").unwrap();
    tree.base_experience = 25.;
    tree.product.quantity = 2;
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(skill, 1, standard_xp_for_level(2) - 20.);
    for (id, item, target) in [("first", "ALog", 1), ("second", "BLog", 5)] {
        add_task(
            &mut catalog,
            skill,
            id,
            json!({
                "Type":"MelvorBase:ItemStatistic",
                "Data":{"Statistic":"MelvorBase:WoodcuttingItemGained","Item":item,"Value":target}
            }),
        );
    }
    let next = catalog.woodcutting_recipes.get_mut("B").unwrap();
    next.requirements[0].kind = RequirementKind::Level {
        skill_id: skill.into(),
        level: 2,
    };
    let mut slow = next.clone();
    slow.requirements.clear();
    slow.id = "Slow".into();
    slow.display_name = slow.id.clone();
    slow.base_interval = 10_000.;
    catalog.woodcutting_recipes.insert(slow.id.clone(), slow);
    let report = rush_with(&catalog, skill, profile);
    assert!(report.can_reach_target);
    let steps = report.recommended_steps;
    assert_eq!(steps.len(), 2);
    assert!(
        (steps[0].supply_bill.actions - 1.).abs() < 1e-9,
        "{}",
        steps[0].supply_bill.actions
    );
    assert!((steps[0].xp_gained_during_step - 25.).abs() < 1e-9);
    assert_eq!(steps[0].level_after_step, Some(2));
    assert_eq!(steps[1].best_activity_name.as_deref(), Some("B"));
    assert!((report.total_rush_hours * 3600. - 6.).abs() < 1e-9);
}

#[test]
fn level_bonus_reprices_an_already_available_tree_and_preserves_item_progress() {
    let skill = "MelvorBase:Woodcutting";
    let mut catalog = trees();
    catalog.mastery_guild_ranks.remove("first");
    catalog
        .woodcutting_recipes
        .get_mut("A")
        .unwrap()
        .base_experience = 50.;
    catalog
        .woodcutting_recipes
        .get_mut("B")
        .unwrap()
        .requirements
        .clear();
    add_task(
        &mut catalog,
        skill,
        "logs",
        json!({
            "Type":"MelvorBase:ItemStatistic",
            "Data":{"Statistic":"MelvorBase:BankItemFound","Item":"ALog","Value":4}
        }),
    );
    catalog.mastery_guild_bonuses.insert(
        "speed".into(),
        MasteryGuildBonus {
            id: "speed".into(),
            skill_id: Some(skill.into()),
            display_name: "Speed".into(),
            custom_description: None,
            requirements: vec![mi2_data::requirements::Requirement {
                kind: RequirementKind::Level {
                    skill_id: skill.into(),
                    level: 2,
                },
                is_or: false,
            }],
            rewards: mi2_data::MasteryGuildBonusRewards {
                bonuses: Some(mi2_data::ModifierBundle {
                    component: vec![mi2_data::ComponentModifier {
                        stat: mi2_data::StatKey {
                            stats_type: "MelvorBase:WoodcuttingAction".into(),
                            name: "FlatInterval".into(),
                        },
                        value: -500.,
                        local_context: None,
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            },
        },
    );
    catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);
    // Force A to finish before B when the four-log bundle would otherwise be longer.
    catalog
        .mastery_guild_tasks
        .get_mut("B")
        .unwrap()
        .goal
        .as_mut()
        .unwrap()["Data"]["MaxProgress"] = json!(5);
    let report = rush(&catalog, skill);
    assert!(report.can_reach_target);
    assert_eq!(report.recommended_steps[0].task_id, "A");
    assert!((report.recommended_steps[1].current_progress - 2.).abs() < 1e-8);
    assert!(
        (report.total_rush_hours * 3600. - 5.5).abs() < 0.01,
        "{report:#?}"
    );
}

#[test]
fn a_short_group_does_not_hide_a_later_production_unlock_without_bank_stock() {
    let skill = "MelvorBase:Crafting";
    let mut c = GameCatalog::default();
    c.items.insert("product".into(), item("product"));
    for (id, category, interval) in [
        ("quick", "A", 1_000.),
        ("slow", "B", 60_000.),
        ("fast", "B", 1_000.),
    ] {
        c.artisan_recipes.insert(
            id.into(),
            mi2_data::ArtisanRecipe {
                id: id.into(),
                skill_id: skill.into(),
                display_name: id.into(),
                icon: String::new(),
                category: Some(category.into()),
                subcategory: None,
                base_experience: 1.,
                base_interval: interval,
                steps: 1,
                ingredients: Default::default(),
                products: vec![mi2_data::ChanceItemQty {
                    item_id: "product".into(),
                    quantity: 1,
                    chance: 1.,
                    is_collectable: false,
                }],
                requirements: (id == "fast")
                    .then(|| mi2_data::requirements::Requirement {
                        is_or: false,
                        kind: RequirementKind::Level {
                            skill_id: skill.into(),
                            level: 2,
                        },
                    })
                    .into_iter()
                    .collect(),
                display_requirements: vec![],
                goal_categories: vec![],
            },
        );
    }
    for (cat, count) in [("A", 1), ("B", 200)] {
        add_task(
            &mut c,
            skill,
            cat,
            json!({
                "Type": "MelvorBase:ArtisanCreateRecipe",
                "Data": {"Category":cat, "MaxProgress":count}
            }),
        );
    }
    c.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&c);
    let report = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile: Default::default(),
            skill_id: skill.into(),
            target_rank_id: Some("final".into()),
            use_bank_stock: false,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(report.can_reach_target);
    assert_eq!(report.recommended_steps[0].task_id, "A");
    assert_eq!(
        report
            .recommended_steps
            .last()
            .unwrap()
            .best_activity_name
            .as_deref(),
        Some("fast")
    );
    // One short task, the rest of level 2 on quick, then 200 fast crafts.
    assert!((report.total_rush_hours * 3600. - (standard_xp_for_level(2) + 200.)).abs() < 1e-6);
}

#[test]
fn milling_wait_precedes_active_craft_and_banked_flour_skips_it() {
    use mi2_data::{ArtisanRecipe, ChanceItemQty, CostBundle, GrainMillRecipe, ItemQty};
    let skill = "MelvorBase:Crafting";
    let mut catalog = GameCatalog::default();
    let flour = ItemQty {
        item_id: "flour".into(),
        quantity: 1,
    };
    catalog.items.insert("flour".into(), item("flour"));
    catalog.grain_mill_recipes.insert(
        "mill".into(),
        GrainMillRecipe {
            id: "mill".into(),
            display_name: "Mill".into(),
            icon: String::new(),
            category: None,
            base_experience: 1.,
            product: flour.clone(),
            ingredients: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.artisan_recipes.insert(
        "craft".into(),
        ArtisanRecipe {
            id: "craft".into(),
            skill_id: skill.into(),
            display_name: "Craft".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 25.,
            base_interval: 60_000.,
            steps: 1,
            ingredients: CostBundle {
                items: vec![flour],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "product".into(),
                quantity: 1,
                chance: 1.,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    add_task(
        &mut catalog,
        skill,
        "one",
        json!({
            "Type":"MelvorBase:ArtisanCreateRecipe","Data":{"Recipe":"craft","MaxProgress":1}
        }),
    );
    catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);
    let report = rush(&catalog, skill);
    assert!(report.can_reach_target, "{report:#?}");
    let row = &report.recommended_steps[0];
    assert!((row.supply_bill.hours * 60. - 5.).abs() < 1e-6, "{row:#?}");
    assert!((report.total_rush_hours * 60. - 6.).abs() < 1e-6);
    assert!((row.xp_gained_during_step - 25.).abs() < 1e-6);
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_bank_quantity("flour", 1);
    let token = SimJobToken::new();
    let mut inputs = supplies::Inputs::default();
    inputs.per_hour.insert("flour".into(), 1.);
    let mut prices = supplies::Estimator::new(&catalog, &profile, true, None, &token);
    assert_eq!(prices.quote(&inputs, 1.).unwrap().hours, 0.);
}

#[test]
fn projected_rank_rewards_are_spendable_once() {
    let skill = "MelvorBase:Woodcutting";
    let mut catalog = trees();
    let ranks = rush(&catalog, skill).all_ranks;
    catalog.mastery_guild_bonuses.insert(
        "reward".into(),
        MasteryGuildBonus {
            id: "reward".into(),
            skill_id: Some(skill.into()),
            display_name: "Reward".into(),
            custom_description: None,
            requirements: catalog.woodcutting_recipes["B"].requirements.clone(),
            rewards: mi2_data::MasteryGuildBonusRewards {
                items: vec![mi2_data::ItemQty {
                    item_id: "BLog".into(),
                    quantity: 2,
                }],
                ..Default::default()
            },
        },
    );
    let mut profile = PlayerProfile::default();
    assert!(grant_projected_ranks(
        &catalog,
        &mut profile,
        skill,
        &ranks,
        1
    ));
    assert!(!grant_projected_ranks(
        &catalog,
        &mut profile,
        skill,
        &ranks,
        1
    ));
    assert_eq!(profile.owned_pool.consumable_quantity("BLog"), 2);
    assert!(profile.mastery_guild_bonuses.contains("reward"));
}

#[test]
fn multi_tier_prep_steps_and_linked_subtraction_preserve_totals() {
    use mi2_data::{
        ArtisanRecipe, ChanceItemQty, CostBundle, ItemQty, acquisition::AcquisitionIndex,
    };
    let skill = "MelvorBase:Smithing";
    let mut catalog = GameCatalog::default();
    for id in ["wheat", "flour", "dough", "pancake"] {
        catalog.items.insert(id.into(), item(id));
    }
    let make_recipe =
        |id: &str, rskill: &str, ing: Option<(&str, i64)>, prod: &str, ms: f64| ArtisanRecipe {
            id: id.into(),
            skill_id: rskill.into(),
            display_name: id.into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 1.0,
            base_interval: ms,
            steps: 1,
            ingredients: CostBundle {
                items: ing
                    .map(|(item_id, quantity)| ItemQty {
                        item_id: item_id.into(),
                        quantity,
                    })
                    .into_iter()
                    .collect(),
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
            goal_categories: vec![],
        };
    // wheat (1s) -> flour (2s) -> dough (3s) -> pancake (4s)
    catalog.artisan_recipes.insert(
        "r_wheat".into(),
        make_recipe("r_wheat", skill, None, "wheat", 1000.0),
    );
    catalog.artisan_recipes.insert(
        "r_flour".into(),
        make_recipe("r_flour", skill, Some(("wheat", 1)), "flour", 2000.0),
    );
    catalog.artisan_recipes.insert(
        "r_dough".into(),
        make_recipe("r_dough", skill, Some(("flour", 1)), "dough", 3000.0),
    );
    catalog.artisan_recipes.insert(
        "r_pancake".into(),
        make_recipe("r_pancake", skill, Some(("dough", 1)), "pancake", 4000.0),
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    add_task(
        &mut catalog,
        skill,
        "t1",
        json!({"Type":"MelvorBase:ArtisanCreateRecipe","Data":{"Recipe":"r_pancake","MaxProgress":2}}),
    );
    add_task(
        &mut catalog,
        skill,
        "t2",
        json!({"Type":"MelvorBase:ArtisanCreateRecipe","Data":{"Recipe":"r_pancake","MaxProgress":5}}),
    );
    catalog
        .mastery_guild_tasks
        .get_mut("t2")
        .unwrap()
        .linked_task = Some("t1".into());

    // Empty bank: 5 pancakes = 20s active + 5*(3+2+1)s = 30s prep -> 50s total
    let rep_empty = rush(&catalog, skill);
    assert_eq!(rep_empty.recommended_steps.len(), 2);
    let total_active_s: f64 = rep_empty
        .recommended_steps
        .iter()
        .map(|s| s.active_hours * 3600.0)
        .sum();
    let total_prep_s: f64 = rep_empty
        .recommended_steps
        .iter()
        .map(|s| s.prep_hours * 3600.0)
        .sum();
    assert!((total_active_s - 20.0).abs() < 1e-4, "{total_active_s}");
    assert!((total_prep_s - 30.0).abs() < 1e-4, "{total_prep_s}");
    for step in &rep_empty.recommended_steps {
        assert!(
            ((step.active_hours + step.prep_hours) - step.incremental_hours).abs() < 1e-9,
            "{step:#?}"
        );
    }
    let dough_qty: u64 = rep_empty
        .recommended_steps
        .iter()
        .flat_map(|s| &s.prep_steps)
        .filter(|p| p.item_id == "dough" && p.kind != "bank")
        .map(|p| p.qty_to_produce)
        .sum();
    let flour_qty: u64 = rep_empty
        .recommended_steps
        .iter()
        .flat_map(|s| &s.prep_steps)
        .filter(|p| p.item_id == "flour" && p.kind != "bank")
        .map(|p| p.qty_to_produce)
        .sum();
    let wheat_qty: u64 = rep_empty
        .recommended_steps
        .iter()
        .flat_map(|s| &s.prep_steps)
        .filter(|p| p.item_id == "wheat" && p.kind != "bank")
        .map(|p| p.qty_to_produce)
        .sum();
    assert_eq!(dough_qty, 5);
    assert_eq!(flour_qty, 5);
    assert_eq!(wheat_qty, 5);
    assert!(
        rep_empty.recommended_steps[0]
            .prep_steps
            .iter()
            .any(|p| p.item_id == "dough" && p.depth == 0)
    );
    assert!(
        rep_empty.recommended_steps[0]
            .prep_steps
            .iter()
            .any(|p| p.item_id == "flour" && p.depth == 1)
    );
    assert!(
        rep_empty.recommended_steps[0]
            .prep_steps
            .iter()
            .any(|p| p.item_id == "wheat" && p.depth == 2)
    );

    // Partial bank: 1 dough and 2 flour on hand -> emits bank_inputs for dough and bank leaf for flour
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_bank_quantity("dough", 1);
    profile.owned_pool.set_bank_quantity("flour", 2);
    let rep_bank = rush_with(&catalog, skill, profile);
    assert!(
        rep_bank.recommended_steps[0]
            .bank_inputs
            .iter()
            .any(|b| b.item_id == "dough" && b.qty_from_bank == 1)
    );
    let flour_banked: u64 = rep_bank
        .recommended_steps
        .iter()
        .flat_map(|s| &s.prep_steps)
        .filter(|p| p.item_id == "flour")
        .map(|p| p.qty_from_bank)
        .sum();
    let flour_crafted: u64 = rep_bank
        .recommended_steps
        .iter()
        .flat_map(|s| &s.prep_steps)
        .filter(|p| p.item_id == "flour")
        .map(|p| p.qty_to_produce)
        .sum();
    assert_eq!(flour_banked, 2, "{:#?}", rep_bank.recommended_steps);
    assert_eq!(flour_crafted, 2, "{:#?}", rep_bank.recommended_steps);
    let bank_prep_s: f64 = rep_bank
        .recommended_steps
        .iter()
        .map(|s| s.prep_hours * 3600.0)
        .sum();
    // 4 dough (12s) + 2 flour (4s) + 2 wheat (2s) = 18s
    assert!((bank_prep_s - 18.0).abs() < 1e-4, "{bank_prep_s}");
}

#[test]
fn non_hunting_self_sustain_consumables_are_priced_in_inputs_and_prep_steps() {
    use mi2_data::{
        ArtisanRecipe, ChanceItemQty, CostBundle, ItemQty, ToolbeltCapability,
        acquisition::AcquisitionIndex,
        profile::{ConsumableSlotConfig, DepletionMode},
    };
    let skill = "MelvorBase:Smithing";
    let mut catalog = GameCatalog::default();
    for id in ["bar", "potion"] {
        catalog.items.insert(id.into(), item(id));
    }
    catalog
        .items
        .get_mut("potion")
        .unwrap()
        .capabilities
        .toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "potion".into(),
        requirements: vec![],
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![],
    });
    catalog.artisan_recipes.insert(
        "r_potion".into(),
        ArtisanRecipe {
            id: "r_potion".into(),
            skill_id: skill.into(),
            display_name: "Potion".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 1.0,
            base_interval: 5000.0,
            steps: 1,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "potion".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    catalog.artisan_recipes.insert(
        "r_bar".into(),
        ArtisanRecipe {
            id: "r_bar".into(),
            skill_id: skill.into(),
            display_name: "Bar".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 1.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "bar".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    let _ = ItemQty {
        item_id: String::new(),
        quantity: 0,
    };
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let outcome = SkillTrialOutcome {
        actions_completed: 4,
        consumables_consumed: std::collections::BTreeMap::from([("potion".into(), 4)]),
        ..Default::default()
    };
    let loadout = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new(
            "potion",
            DepletionMode::SelfSustain,
        )),
        ..Default::default()
    };
    let inputs = supplies::Inputs::from_trial(&outcome, Some(&loadout), false, false, 1.0);
    assert_eq!(inputs.per_hour.get("potion").copied(), Some(4.0));
    let deplete_lo = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new("potion", DepletionMode::Deplete)),
        ..Default::default()
    };
    let depleted_inputs =
        supplies::Inputs::from_trial(&outcome, Some(&deplete_lo), false, false, 1.0);
    assert!(!depleted_inputs.per_hour.contains_key("potion"));
    let profile = PlayerProfile::default();
    let token = SimJobToken::new();
    let mut prices = supplies::Estimator::new(&catalog, &profile, true, None, &token);
    let bill = prices.quote(&inputs, 1.0).unwrap();
    assert!((bill.hours * 3600.0 - 20.0).abs() < 1e-4, "{bill:#?}");
    assert!(
        bill.prep_steps
            .iter()
            .any(|p| p.item_id == "potion" && p.qty_to_produce == 4)
    );
}

#[test]
fn subtract_breakdown_deducts_bank_to_craft_transition_without_double_count() {
    let mk = |source_label: &str,
              kind: &str,
              qty_needed: u64,
              qty_from_bank: u64,
              qty_to_produce: u64,
              hours: f64| {
        MasteryPrepStep {
            item_id: "flour".into(),
            item_name: "Flour".into(),
            icon: String::new(),
            source_label: source_label.into(),
            skill_id: (kind != "bank").then(|| "MelvorBase:Cooking".into()),
            skill_name: (kind != "bank").then(|| "Cooking".into()),
            kind: kind.into(),
            qty_needed,
            qty_from_bank,
            qty_to_produce,
            hours,
            is_passive: false,
            gp_cost: 0.0,
            depth: 1,
            parent_item_id: Some("dough".into()),
            parent_item_name: Some("Dough".into()),
            target: None,
        }
    };
    let step1 = supplies::Bill {
        prep_steps: vec![mk("Flour (from bank)", "bank", 2, 2, 0, 0.0)],
        ..Default::default()
    };
    let mut step2 = supplies::Bill {
        prep_steps: vec![mk("Mill Flour", "craft", 4, 2, 2, 4.0 / 3600.0)],
        ..Default::default()
    };
    step2.subtract_breakdown(&step1);
    assert_eq!(step2.prep_steps.len(), 1, "{:#?}", step2.prep_steps);
    let flour = &step2.prep_steps[0];
    assert_eq!(flour.qty_needed, 2);
    assert_eq!(flour.qty_from_bank, 0);
    assert_eq!(flour.qty_to_produce, 2);
    assert!((flour.hours * 3600.0 - 4.0).abs() < 1e-6);
    assert_eq!(step1.prep_steps[0].qty_from_bank + flour.qty_from_bank, 2);

    // Also handle supplier change across different depth/parent (item_id fallback).
    let prev_alt = supplies::Bill {
        prep_steps: vec![MasteryPrepStep {
            depth: 2,
            parent_item_id: Some("batter".into()),
            ..mk("Buy Flour", "shop", 1, 0, 1, 0.0)
        }],
        ..Default::default()
    };
    let mut cur_alt = supplies::Bill {
        prep_steps: vec![mk("Mill Flour", "craft", 3, 0, 3, 6.0 / 3600.0)],
        ..Default::default()
    };
    cur_alt.subtract_breakdown(&prev_alt);
    assert_eq!(cur_alt.prep_steps[0].qty_to_produce, 2);
    assert_eq!(cur_alt.prep_steps[0].qty_needed, 2);
}

#[test]
fn companion_xp_and_cumulative_kills_open_a_dungeon_mid_rank() {
    let Some(catalog) = crate::planner::guide::game::real_catalog() else {
        return;
    };
    let mut p = PlayerProfile::default();
    p.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
    p.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
    let hp = "MelvorBase:Hitpoints";
    let enemy = "MelvorBase:JackOLantern";
    let dungeon = "MelvorBase:HarvestFarm";
    p.set_skill_progress(hp, 10, standard_xp_for_level(10));
    let reqs = catalog.effective_dungeon_requirements(&catalog.dungeons[dungeon]);
    let a = ActivityRate {
        target: ChainTarget::Combat(CombatTarget::Enemy(enemy.into())),
        is_safe_combat: true,
        enemy_kills_per_hr: BTreeMap::from([(enemy.into(), 20.)]),
        other_xp_per_hr: BTreeMap::from([(
            hp.into(),
            standard_xp_for_level(11) - standard_xp_for_level(10),
        )]),
        ..Default::default()
    };
    assert!(!projections::advance_combat(catalog, &mut p, &a, 0.95));
    assert_eq!(
        p.enemy_statistic("MelvorBase:CombatEnemyKilled", enemy),
        19.
    );
    assert!(!evaluate_requirements(&reqs, &p, catalog).is_unlocked());
    assert!(projections::advance_combat(catalog, &mut p, &a, 0.05));
    assert_eq!(p.skill_level(hp), 11);
    assert!(evaluate_requirements(&reqs, &p, catalog).is_unlocked());
    let wave = ActivityRate {
        target: ChainTarget::Combat(CombatTarget::Dungeon(dungeon.into())),
        is_safe_combat: true,
        actions_per_hr: 4.,
        enemy_kills_per_hr: BTreeMap::from([("MelvorBase:Morgis".into(), 4.)]),
        ..Default::default()
    };
    projections::advance_combat(catalog, &mut p, &wave, 0.25);
    assert_eq!(
        p.dungeon_statistic("MelvorBase:CombatDungeonCompleted", dungeon),
        1.
    );
    assert_eq!(
        p.enemy_statistic("MelvorBase:CombatEnemyKilled", "MelvorBase:Morgis"),
        1.
    );
}

#[test]
fn projected_brews_earn_higher_tiers_without_creating_bank_stock() {
    let Some(catalog) = crate::planner::guide::game::real_catalog() else {
        return;
    };
    let mut p = PlayerProfile::default();
    let item = "MelvorBase:WoodcuttingPotionP1A";
    let stat = "MelvorBase:HerbloreItemGained";
    let a = ActivityRate {
        target: ChainTarget::SkillAction(SkillActionTarget::Herblore {
            recipe_id: item.into(),
        }),
        items_per_hr: BTreeMap::from([(item.into(), 500.)]),
        ..Default::default()
    };
    assert!(!project_brews(catalog, &mut p, &a, 1.998));
    assert_eq!(p.item_statistic(stat, item), 999.);
    assert!(project_brews(catalog, &mut p, &a, 0.002));
    assert_eq!(p.item_statistic(stat, item), 1000.);
    assert_eq!(p.owned_pool.bank_quantity(item), 0);
    assert!(!project_brews(catalog, &mut p, &a, 0.1));
}

#[test]
fn crush_can_use_stocked_food_and_exclusions_filter_the_actual_stance() {
    let Some(catalog) = crate::planner::guide::game::real_catalog() else {
        return;
    };
    let mut p = PlayerProfile::default();
    p.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
    p.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
    p.owned_pool.set_bank_quantity("MelvorBase:StoneSword", 1);
    p.owned_pool.set_bank_quantity("MelvorBase:Shrimp", 10);
    let kit = gear::alternatives(catalog, &p, "MelvorBase:Strength")
        .into_iter()
        .map(|(_, k)| k)
        .find(|k| k.attack_stance.as_deref() == Some("MelvorBase:Crush"))
        .unwrap();
    assert!(
        kit.food
            .as_ref()
            .is_some_and(|f| f.item_id == "MelvorBase:Shrimp" && f.enabled)
    );
    let mut a = ActivityRate {
        target: ChainTarget::Combat(CombatTarget::Enemy("MelvorBase:Golbin".into())),
        action_setup: Some(kit),
        ..Default::default()
    };
    let attack = BTreeSet::from(["MelvorBase:Attack".to_string()]);
    assert!(projections::permitted(catalog, &p, &attack, &a));
    a.action_setup.as_mut().unwrap().attack_stance = Some("MelvorBase:Offensive".into());
    assert!(!projections::permitted(catalog, &p, &attack, &a));
    a.target = ChainTarget::Combat(CombatTarget::SlayerMaster("MelvorBase:Kuren".into()));
    assert!(!projections::permitted(
        catalog,
        &p,
        &BTreeSet::from(["MelvorBase:Slayer".into()]),
        &a
    ));
}

#[test]
fn renewable_kits_survive_a_looted_stack_and_exclusions_before_the_cap() {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
    let Some(c) = crate::planner::guide::game::real_catalog() else {
        return;
    };
    let mut p = PlayerProfile::default();
    for (sid, lvl) in [
        ("Woodcutting", 2),
        ("Ranged", 21),
        ("Hitpoints", 14),
        ("Defence", 11),
    ] {
        p.set_skill_progress(
            format!("MelvorBase:{sid}"),
            lvl,
            crate::skills::standard_xp_for_level(lvl),
        );
    }
    p.set_item_statistic("MelvorBase:FishingItemGained", "MelvorBase:RawShrimp", 20.);
    p.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
    p.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
    p.enemy_statistics
        .entry("MelvorBase:CombatEnemyKilled".into())
        .or_default()
        .insert("MelvorBase:Golbin".into(), 1.);
    let combat = "MelvorBase:Combat";
    let shrimp = "MelvorBase:Shrimp";
    let lo = p.skill_loadouts.entry(combat.into()).or_default();
    lo.food = Some(ConsumableSlotConfig::new(shrimp, DepletionMode::Deplete));
    if let Some(prayers) = gear::prayer_sets(c, &p).first() {
        p.skill_loadouts.get_mut(combat).unwrap().prayers = prayers.clone();
    }
    for (id, count) in [
        ("Beef", 5),
        ("StoneArrows", 100),
        ("StingerArrow", 10),
        ("NormalBow", 1),
        ("StoneSword", 1),
        ("AirWand", 1),
    ] {
        p.owned_pool
            .set_bank_quantity(format!("MelvorBase:{id}"), count);
    }
    let excluded = BTreeSet::from(["MelvorBase:Defence".into(), "MelvorBase:Prayer".into()]);
    let choices = gear::permitted_alternatives(c, &p, "MelvorBase:Ranged", &excluded);
    assert!(choices.iter().all(|(_, k)| k.prayers.is_empty()
        && !crate::chain::probes::combat_setup_excluded(c, k, &excluded)));
    assert!(
        choices.iter().any(|(_, k)| k
            .equipment
            .get("MelvorBase:Ammo")
            .is_some_and(|id| id == "MelvorBase:StoneArrows")
            && k.food.as_ref().is_some_and(|f| f.item_id == shrimp)),
        "{choices:?}"
    );
    let defence = gear::alternatives(c, &p, "MelvorBase:Defence");
    assert!(
        defence
            .iter()
            .any(|(_, k)| k.food.as_ref().is_some_and(|f| f.item_id == shrimp))
    );
    assert_eq!(p.owned_pool.bank_quantity(shrimp), 0);
    // The second ammo recipe is unlocked before its tips. A scarce drop
    // or a higher Fletching level must not displace basic Stone Arrows.
    p.set_skill_progress(
        "MelvorBase:Fletching",
        5,
        crate::skills::standard_xp_for_level(5),
    );
    p.owned_pool.set_bank_quantity("MelvorBase:StoneArrows", 0);
    assert!(crate::optimizer::ammo::refill(c, &p, "MelvorBase:CopperArrows", &excluded).is_some());
    let available = gear::permitted_alternatives(c, &p, "MelvorBase:Ranged", &excluded);
    assert!(available.iter().any(|(_, k)| {
        k.equipment
            .get("MelvorBase:Ammo")
            .is_some_and(|id| id == "MelvorBase:StoneArrows")
            && k.food.as_ref().is_some_and(|f| f.item_id == shrimp)
    }));
}

#[test]
fn combat_order_counts_only_the_remaining_xp_to_a_level_task() {
    let Some(c) = crate::planner::guide::game::real_catalog() else {
        return;
    };
    let skill = "MelvorBase:Ranged";
    let task = &c.mastery_guild_tasks["MelvorBase:RangedTask4"];
    let finish = standard_xp_for_level(30);
    let mut p = PlayerProfile::default();
    p.set_skill_progress(skill, 29, finish - 500.);
    let activity = ActivityRate {
        xp_per_hr: 250.,
        is_safe_combat: true,
        target: ChainTarget::Combat(CombatTarget::Enemy("MelvorBase:Golbin".into())),
        ..Default::default()
    };
    assert_eq!(shared_fraction(c, &p, task, &activity, 1., 1.), 0.5);
    assert_eq!(shared_fraction(c, &p, task, &activity, 3., 1.), 1.);
}

#[test]
fn a_looted_crossbow_does_not_displace_the_best_producible_arrows() {
    let Some(c) = crate::planner::guide::game::real_catalog() else {
        return;
    };
    let mut p = PlayerProfile::default();
    for (skill, level) in [
        ("Ranged", 50),
        ("Woodcutting", 5),
        ("Fletching", 46),
        ("Mining", 35),
        ("Smithing", 35),
        ("Hitpoints", 32),
    ] {
        p.set_skill_progress(
            format!("MelvorBase:{skill}"),
            level,
            standard_xp_for_level(level),
        );
    }
    p.enemy_statistics
        .entry("MelvorBase:CombatEnemyKilled".into())
        .or_default()
        .insert("MelvorBase:Golbin".into(), 1.);
    p.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
    p.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
    for id in ["MelvorBase:OakBow", "MelvorBase:SteelCrossbow"] {
        p.owned_pool.set_bank_quantity(id, 1);
    }
    let excluded = BTreeSet::new();
    let ready = |id| {
        crate::optimizer::ammo::refill(c, &p, id, &excluded)
            .unwrap()
            .ready
    };
    assert!(!ready("MelvorBase:AdamantArrows"));
    assert!(ready("MelvorBase:MithrilArrows"));
    let setups = gear::permitted_alternatives(c, &p, "MelvorBase:Ranged", &excluded);
    for id in ["MelvorBase:StoneArrows", "MelvorBase:MithrilArrows"] {
        assert!(
            setups.iter().any(|(_, k)| k
                .equipment
                .get("MelvorBase:Weapon")
                .is_some_and(|w| w == "MelvorBase:OakBow")
                && k.equipment.get("MelvorBase:Ammo").is_some_and(|x| x == id)),
            "missing {id} in {:?}",
            setups.iter().map(|s| &s.0).collect::<Vec<_>>()
        );
    }
}

#[test]
fn projected_pet_chance_never_spends_the_points_or_reuses_a_rank_floor() {
    let skill = "MelvorBase:Woodcutting";
    let mut catalog = trees();
    catalog
        .mastery_guild_ranks
        .get_mut("first")
        .unwrap()
        .point_percent_required = 0.30;
    for r in catalog.woodcutting_recipes.values_mut() {
        r.base_experience = 10.;
    }
    let pet = "Test:Beaver";
    add_task(
        &mut catalog,
        skill,
        "last_pet",
        json!({
            "Type":"MelvorBase:PetUnlocked","Data":{"Pet":pet}
        }),
    );
    catalog.pet_xp_triggers.insert(
        pet.into(),
        mi2_data::PetXpTrigger {
            skill_id: skill.into(),
            scale_factor: 100.,
        },
    );
    let mut p = PlayerProfile::default();
    p.unlock_mastery_guild_rank(skill, "first");
    let report = rush_with(&catalog, skill, p.clone());
    assert_eq!(report.earned_points, 1);
    assert_eq!(report.total_points, 3);
    assert!(!report.can_reach_target);
    assert_eq!(report.rush_points_gained, 1);
    let pending = &report.pending_pets[0];
    assert!(pending.required_for_target);
    assert_eq!(pending.points, 1);
    assert_eq!(pending.projected_xp, 50.);
    assert!((pending.estimated_chance.unwrap() - (1. - (-0.5_f64).exp())).abs() < 1e-9);
    assert!(
        !report
            .recommended_steps
            .iter()
            .any(|row| row.task_id == "last_pet")
    );
    catalog.pet_xp_triggers.get_mut(pet).unwrap().skill_id = "Other".into();
    let unknown = rush_with(&catalog, skill, p.clone());
    assert_eq!(unknown.pending_pets[0].estimated_chance, None);
    p.owned_pets.insert(pet.into());
    let earned = rush_with(&catalog, skill, p);
    assert!(earned.pending_pets.is_empty());
    assert!(earned.can_reach_target);
    assert_eq!(earned.earned_points + earned.rush_points_gained, 3);
}

#[test]
fn supplying_a_crop_and_logs_prices_the_longer_lane_and_credits_linked_xp_once() {
    let Some(c) = crate::planner::guide::game::real_catalog() else {
        return;
    };
    let mut p = PlayerProfile::default();
    p.set_item_statistic(
        "MelvorBase:WoodcuttingItemGained",
        "MelvorBase:BirdNest",
        1.,
    );
    p.set_item_statistic("MelvorBase:BankItemFound", "MelvorBase:PotatoSeed", 3.);
    let farm = "MelvorBase:Farming";
    let wood = "MelvorBase:Woodcutting";
    let seed = "MelvorBase:PenrilHerbSeed";
    let herb = "MelvorBase:PenrilHerb";
    let log = "MelvorBase:NormalLog";
    p.set_skill_progress(farm, 5, standard_xp_for_level(5));
    p.farming.unlocked_plots.insert("MelvorBase:Herb1".into());
    p.owned_pool.set_bank_quantity(seed, 2);
    p.owned_pool.set_bank_quantity(herb, 7);
    p.owned_pool.set_bank_quantity(log, 3);
    let token = SimJobToken::new();
    for (water, harvest) in [(false, 80.), (true, 90.)] {
        p.farming.default_water_plots = water;
        let mut prices = supplies::Estimator::new(c, &p, true, None, &token);
        let planted = prices
            .quote(
                &supplies::Inputs {
                    per_hour: BTreeMap::from([(herb.into(), harvest + 7.)]),
                    ..Default::default()
                },
                1.,
            )
            .unwrap();
        let split = prices
            .quote_order(
                &supplies::Inputs {
                    per_hour: BTreeMap::from([(log.into(), 1203.)]),
                    ..Default::default()
                },
                1.,
                planted,
            )
            .unwrap();
        assert!(
            (split.hours - 3.).abs() < 1e-6,
            "separate brews must pay both windows"
        );
        assert_eq!(split.stock[seed], 2);
        let mut prev = supplies::Bill::default();
        let mut state = p.clone();
        for n in [1200., 3600.] {
            let inputs = supplies::Inputs {
                per_hour: BTreeMap::from([(log.into(), n + 3.), (herb.into(), harvest + 7.)]),
                ..Default::default()
            };
            let mut bill = prices
                .quote(&inputs, 1.)
                .expect("affordable from two seeds");
            assert!((bill.hours - 2_f64.max(n / 1200.)).abs() < 1e-6, "{bill:?}");
            assert_eq!(bill.stock[seed], 2);
            assert_eq!(bill.stock[herb], 7);
            assert_eq!(bill.stock[log], 3);
            assert!(bill.supplier_xp[farm] > 0. && bill.supplier_xp[wood] > 0.);
            bill.commit(c, &mut state, &prev);
            bill.project_suppliers(&mut state, &prev, "MelvorBase:Herblore");
            bill.remember_supplier_levels(&state, "MelvorBase:Herblore");
            let banked = supplies::Bill::default();
            let expected = supplies::Bill::expected_supplier_levels(
                c,
                &p,
                "MelvorBase:Herblore",
                [&bill, &banked],
            );
            assert_eq!(expected.skills[wood], state.skill_level(wood));
            assert_eq!(expected.skills[farm], state.skill_level(farm));
            assert_eq!(
                expected.skills["MelvorBase:Mining"],
                p.skill_level("MelvorBase:Mining")
            );
            assert!(!expected.skills.contains_key("MelvorBase:Herblore"));
            let mut ahead = state.clone();
            ahead.set_skill_level(wood, state.skill_level(wood) + 1);
            ahead.set_skill_level("MelvorBase:Mining", 12);
            assert_ne!(expected.skills[wood], ahead.skill_level(wood));
            assert_ne!(
                expected.skills["MelvorBase:Mining"],
                ahead.skill_level("MelvorBase:Mining")
            );
            assert_eq!(
                state.skills[farm].xp,
                standard_xp_for_level(5) + bill.supplier_xp[farm]
            );
            assert!((state.skills[wood].xp - bill.supplier_xp[wood]).abs() < 1e-7);
            assert_eq!(state.owned_pool.bank_quantity(seed), 0);
            let mut own = p.clone();
            bill.project_suppliers(&mut own, &supplies::Bill::default(), farm);
            assert_eq!(own.skills[farm].xp, p.skills[farm].xp);
            prev = bill;
        }
    }
}

#[test]
fn evaluate_passive_batches_bounded_matches_unbounded_with_treats_and_pruning() {
    let mut catalog = GameCatalog::default();
    catalog.ranching_lands.insert(
        "Land1".into(),
        mi2_data::RanchingLand {
            id: "Land1".into(),
            display_name: "Land1".into(),
            icon: String::new(),
            costs: mi2_data::CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.ranching_land_order.push("Land1".into());
    catalog.ranching_enclosures.insert(
        "Pen1".into(),
        mi2_data::RanchingEnclosure {
            id: "Pen1".into(),
            display_name: "Pen1".into(),
            icon: String::new(),
            category: None,
            animal_limit: 2,
            animals: vec!["FastBase".into(), "TreatBoosted".into()],
            costs: mi2_data::CostBundle::default(),
            upgrades_to: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let mk_item = |id: &str| mi2_data::Item {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: mi2_data::CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".into(),
            quantity: 1,
        },
        capabilities: mi2_data::ItemCapabilities::default(),
        bank_tags: Vec::new(),
        ignore_completion: false,
    };
    for id in ["SharedDrop", "MagicTreat"] {
        catalog.items.insert(id.into(), mk_item(id));
    }
    // Animal 1 ("FastBase"): 5 SharedDrop/hr, no treats -> higher unbuffed pilot rate.
    // Animal 2 ("TreatBoosted"): 4 SharedDrop/hr unbuffed (slower pilot!), but with
    // MagicTreat (+0.5 satisfaction -> +50% yield -> 6 SharedDrop/hr) beats FastBase!
    let mk_animal =
        |id: &str, qty: i64, treats: Vec<mi2_data::RanchingTreat>| mi2_data::RanchingAnimal {
            id: id.into(),
            display_name: id.into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            purchase_costs: mi2_data::CostBundle::default(),
            base_experience: 10.0,
            lifespan_interval: 360_000_000.0,
            product_interval: 3_600_000.0,
            base_variant: Some(format!("{id}Adult")),
            base_variant_interval: 360_000_000.0,
            variants: Vec::new(),
            eats: Vec::new(),
            products: vec![mi2_data::ItemQty {
                item_id: "SharedDrop".into(),
                quantity: qty,
            }],
            treats,
            requires_pets: false,
            pack_satisfaction_bonuses: Vec::new(),
        };
    catalog
        .ranching_animals
        .insert("FastBase".into(), mk_animal("FastBase", 5, Vec::new()));
    catalog.ranching_animals.insert(
        "TreatBoosted".into(),
        mk_animal(
            "TreatBoosted",
            4,
            vec![mi2_data::RanchingTreat {
                item_id: "MagicTreat".into(),
                quantity: 1,
                satisfaction: 1.0,
            }],
        ),
    );
    // Supply MagicTreat from a fast renewable Woodcutting recipe with ZERO banked treats,
    // so the bank-only baseline genuinely records `missed_treats` and forces the bounded
    // evaluator to evaluate the supplied treat subset!
    catalog.skills.insert(
        "MelvorBase:Woodcutting".into(),
        mi2_data::Skill {
            id: "MelvorBase:Woodcutting".into(),
            display_name: "Woodcutting".into(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: Vec::new(),
        },
    );
    catalog.woodcutting_recipes.insert(
        "test:TreatTree".into(),
        mi2_data::WoodcuttingRecipe {
            id: "test:TreatTree".into(),
            display_name: "Treat Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1_000.0,
            product: mi2_data::ItemQty {
                item_id: "MagicTreat".into(),
                quantity: 50,
            },
            base_max_health: 1,
            random_products_per_hit: Vec::new(),
            random_products_per_cut: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Ranching", 99);
    profile.set_skill_level("MelvorBase:Woodcutting", 99);
    profile.ranching.unlocked_lands.insert("Land1".into());
    // Zero banked MagicTreat: baseline cannot consume treats from bank and must record
    // `missed_treats`, exercising the supplied treat subset in evaluate_passive_batches_bounded!
    profile.ranching.enclosures.insert(
        "Land1".into(),
        mi2_data::profile::RanchingEnclosureAssignment {
            enclosure_id: "Pen1".into(),
            active_upgrades: BTreeSet::new(),
            animals: Vec::new(),
            auto_buy_animals: BTreeSet::new(),
        },
    );

    let mk_rate = |animal_id: &str, pilot_item_rate: f64| -> ActivityRate {
        let mut d =
            crate::passive::PassiveDemand::ranching(animal_id, Some("SharedDrop".into()), 1);
        d.use_treats = false;
        let plan = crate::passive::partition_passive_slots(
            &catalog,
            &profile,
            &[d],
            &mi2_data::profile::AfkSchedule::Continuous,
            false,
        );
        let mut a = ActivityRate {
            target_id: animal_id.into(),
            display_name: animal_id.into(),
            target: ChainTarget::Passive(PassiveTarget::Ranching {
                animal_id: animal_id.into(),
                target_item_id: Some("SharedDrop".into()),
            }),
            xp_per_hr: 20.0,
            is_safe_combat: true,
            passive: Some(std::sync::Arc::new((plan, 42))),
            ..Default::default()
        };
        a.items_per_hr.insert("SharedDrop".into(), pilot_item_rate);
        a
    };

    let rates = vec![mk_rate("FastBase", 10.0), mk_rate("TreatBoosted", 8.0)];
    let goal = json!({
        "Type": "MelvorBase:ItemStatistic",
        "Data": { "Item": "SharedDrop", "Statistic": "MelvorBase:RanchingItemGained", "Value": 60 }
    });
    let task = MasteryGuildTask {
        id: "test:RanchShared".into(),
        skill_id: Some("MelvorBase:Ranching".into()),
        category: "Test".into(),
        custom_description: None,
        goal: None,
        condition_goal: Some(goal.clone()),
        has_trigger_goal: false,
        linked_task: None,
    };
    let ranching = crate::passive::RanchContinuation::default();
    let token = SimJobToken::new();

    // Bounded evaluation must still discover TreatBoosted (with treats) even though
    // FastBase has a higher unbuffed pilot rate and sets an initial best_total_h cap
    // that prunes TreatBoosted's slower unbuffed baseline!
    let mut prices_bounded = supplies::Estimator::new(&catalog, &profile, true, None, &token);
    let bounded = evaluate_passive_batches_bounded(
        &catalog,
        &ranching,
        &profile,
        &rates,
        Some(&goal),
        60.0,
        &token,
        0.0,
        None,
        None,
        &mut prices_bounded,
    );
    let (rate_b, best_b, status_b, _, _) = match_task_to_best_activity(
        &catalog,
        &profile,
        "MelvorBase:Ranching",
        &task,
        60.0,
        &bounded,
        &mut prices_bounded,
    );

    // Compare against completely unbounded evaluation (manually running passive_batch with
    // quote_limit = None for every animal & treat subset).
    let mut unbounded = Vec::new();
    for a in &rates {
        if let Some(b) = passive_batch(
            &catalog,
            &ranching,
            &profile,
            a,
            Some(&goal),
            60.0,
            &token,
            (a.target_id == "TreatBoosted").then(BTreeSet::new),
            0.0,
            None,
        ) {
            unbounded.push(b);
        }
        if a.target_id == "TreatBoosted"
            && let Some(b) = passive_batch(
                &catalog,
                &ranching,
                &profile,
                a,
                Some(&goal),
                60.0,
                &token,
                Some(BTreeSet::from(["MagicTreat".to_string()])),
                0.0,
                None,
            )
        {
            unbounded.push(b);
        }
    }
    let mut prices_unbounded = supplies::Estimator::new(&catalog, &profile, true, None, &token);
    let (rate_u, best_u, status_u, _, _) = match_task_to_best_activity(
        &catalog,
        &profile,
        "MelvorBase:Ranching",
        &task,
        60.0,
        &unbounded,
        &mut prices_unbounded,
    );

    assert_eq!(status_b, MasteryTaskStatus::Ready);
    assert_eq!(status_b, status_u);
    assert_eq!(
        best_b.map(|a| a.target_id.as_str()),
        Some("TreatBoosted"),
        "Bounded evaluator must still find TreatBoosted with treats beating FastBase"
    );
    assert_eq!(
        best_b.map(|a| a.display_name.as_str()),
        best_u.map(|a| a.display_name.as_str())
    );
    assert!(
        best_b.is_some_and(|a| a.display_name.contains("(with treats)")),
        "Winning TreatBoosted batch must come from the supplied-treat subset"
    );
    assert!(
        bounded.iter().any(|b| {
            b.target_id == "TreatBoosted"
                && b.display_name.contains("(with treats)")
                && b.inputs.per_hour.get("MagicTreat").copied().unwrap_or(0.0) > 0.0
        }),
        "Zero-bank fixture must require supplying MagicTreat via the renewable supplier"
    );
    assert!(
        (rate_b - rate_u).abs() < 1e-9,
        "Bounded rate {rate_b} must exactly match unbounded rate {rate_u}"
    );

    // Tight max_total_hours strictly below every candidate's true completion time must prune
    // all candidates and return an empty batch list.
    let best_hours = best_u.and_then(|a| a.batch_hours).unwrap();
    assert!(
        best_hours >= 2.0,
        "expected multi-hour task, got {best_hours}"
    );
    let mut prices_pruned = supplies::Estimator::new(&catalog, &profile, true, None, &token);
    let pruned = evaluate_passive_batches_bounded(
        &catalog,
        &ranching,
        &profile,
        &rates,
        Some(&goal),
        60.0,
        &token,
        0.0,
        None,
        Some((best_hours - 1.5).max(0.1)),
        &mut prices_pruned,
    );
    assert!(
        pruned.is_empty(),
        "All candidates slower than max_total_hours must be pruned, got {} batches",
        pruned.len()
    );

    // Astra v3 P1: when two treat-free Ranching animals tie on completion time (1h) and treat
    // count (0), with the second animal having a higher pilot rate than the first, restoring
    // original candidate order must preserve the first animal as the tie-break winner.
    catalog
        .ranching_animals
        .insert("TieA".into(), mk_animal("TieA", 4, Vec::new()));
    catalog
        .ranching_enclosures
        .get_mut("Pen1")
        .unwrap()
        .animals
        .push("TieA".into());
    let mk_tie_rate = |animal_id: &str, pilot_item_rate: f64| -> ActivityRate {
        let mut d =
            crate::passive::PassiveDemand::ranching(animal_id, Some("SharedDrop".into()), 1);
        d.use_treats = false;
        let plan = crate::passive::partition_passive_slots(
            &catalog,
            &profile,
            &[d],
            &mi2_data::profile::AfkSchedule::Continuous,
            false,
        );
        let mut a = ActivityRate {
            target_id: animal_id.into(),
            display_name: animal_id.into(),
            target: ChainTarget::Passive(PassiveTarget::Ranching {
                animal_id: animal_id.into(),
                target_item_id: Some("SharedDrop".into()),
            }),
            xp_per_hr: 20.0,
            is_safe_combat: true,
            passive: Some(std::sync::Arc::new((plan, 42))),
            ..Default::default()
        };
        a.items_per_hr.insert("SharedDrop".into(), pilot_item_rate);
        a
    };
    let tie_rates = vec![mk_tie_rate("TieA", 8.0), mk_tie_rate("FastBase", 10.0)];
    let tie_goal = json!({
        "Type": "MelvorBase:ItemStatistic",
        "Data": { "Item": "SharedDrop", "Statistic": "MelvorBase:RanchingItemGained", "Value": 1 }
    });
    let tie_task = MasteryGuildTask {
        id: "test:RanchTie".into(),
        skill_id: Some("MelvorBase:Ranching".into()),
        category: "Test".into(),
        custom_description: None,
        goal: None,
        condition_goal: Some(tie_goal.clone()),
        has_trigger_goal: false,
        linked_task: None,
    };
    let mut tie_prices = supplies::Estimator::new(&catalog, &profile, true, None, &token);
    let tie_batches = evaluate_passive_batches_bounded(
        &catalog,
        &ranching,
        &profile,
        &tie_rates,
        Some(&tie_goal),
        1.0,
        &token,
        0.0,
        None,
        None,
        &mut tie_prices,
    );
    let (_, tie_best, tie_status, _, _) = match_task_to_best_activity(
        &catalog,
        &profile,
        "MelvorBase:Ranching",
        &tie_task,
        1.0,
        &tie_batches,
        &mut tie_prices,
    );
    let tie_unbounded: Vec<ActivityRate> = tie_rates
        .iter()
        .filter_map(|a| {
            passive_batch(
                &catalog,
                &ranching,
                &profile,
                a,
                Some(&tie_goal),
                1.0,
                &token,
                None,
                0.0,
                None,
            )
        })
        .collect();
    let mut tie_prices_u = supplies::Estimator::new(&catalog, &profile, true, None, &token);
    let (_, tie_best_u, _, _, _) = match_task_to_best_activity(
        &catalog,
        &profile,
        "MelvorBase:Ranching",
        &tie_task,
        1.0,
        &tie_unbounded,
        &mut tie_prices_u,
    );
    assert_eq!(tie_status, MasteryTaskStatus::Ready);
    assert_eq!(
        tie_best.map(|a| a.target_id.as_str()),
        Some("TieA"),
        "Equal-hour / equal-treat Ranching tie must keep original candidate order (TieA before FastBase)"
    );
    assert_eq!(
        tie_best.map(|a| a.target_id.as_str()),
        tie_best_u.map(|a| a.target_id.as_str())
    );
}

#[test]
fn evaluate_passive_batches_bounded_preserves_farming_chained_tie_break() {
    let mut catalog = GameCatalog::default();
    catalog.farming_categories.insert(
        "test:Allotment".into(),
        mi2_data::FarmingCategory {
            id: "test:Allotment".into(),
            display_name: "Allotment".into(),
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
    catalog.farming_plots.insert(
        "Plot1".into(),
        mi2_data::FarmingPlot {
            id: "Plot1".into(),
            display_name: "Plot 1".into(),
            category: "test:Allotment".into(),
            costs: mi2_data::CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Three fully stocked crops completing in 3,600s, 3,615s, and 3,630s with successively
    // higher GP/hr. Pairwise differences are < 0.5% (3615/3600 = 1.00417, 3630/3615 = 1.00415),
    // while C vs A is 0.83% (> 0.5%). Unbounded Farming picks B over A, then C over B.
    let specs = [
        ("CropA", 3_600_000.0, 100i64),
        ("CropB", 3_615_000.0, 200i64),
        ("CropC", 3_630_000.0, 300i64),
    ];
    for &(name, interval_ms, gp) in &specs {
        let seed_id = format!("test:{name}Seed");
        let prod_id = format!("test:{name}Prod");
        let mk_item = |id: &str, price: i64| mi2_data::Item {
            id: id.into(),
            display_name: id.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: mi2_data::CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: price,
            },
            capabilities: mi2_data::ItemCapabilities::default(),
            bank_tags: Vec::new(),
            ignore_completion: false,
        };
        catalog.items.insert(seed_id.clone(), mk_item(&seed_id, 1));
        catalog.items.insert(prod_id.clone(), mk_item(&prod_id, gp));
        catalog.farming_recipes.insert(
            format!("test:{name}"),
            mi2_data::FarmingRecipe {
                id: format!("test:{name}"),
                display_name: name.into(),
                icon: String::new(),
                category: "test:Allotment".into(),
                base_experience: 100.0,
                base_interval: interval_ms,
                product: mi2_data::ItemQty {
                    item_id: prod_id,
                    quantity: 10,
                },
                ingredients: mi2_data::CostBundle {
                    items: vec![mi2_data::ItemQty {
                        item_id: seed_id,
                        quantity: 1,
                    }],
                    currencies: Vec::new(),
                },
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                automation_costs: mi2_data::CostBundle::default(),
                automation_requirements: Vec::new(),
                free_auto_watering_requirements: Vec::new(),
                regrows: 0,
                regrow_interval: 0.0,
                grown_interval: 0.0,
                bonuses_when_grown: None,
                can_water: Some(false),
                can_compost: Some(false),
                attracts_disease: Some(false),
                attracts_pests: Some(false),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
    }

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Farming", 99);
    profile.farming.unlocked_plots.insert("Plot1".into());
    for &(name, _, _) in &specs {
        profile
            .owned_pool
            .set_bank_quantity(format!("test:{name}Seed"), 100);
    }

    let rates: Vec<ActivityRate> = specs
        .iter()
        .map(|&(name, interval_ms, gp)| {
            let rid = format!("test:{name}");
            let d = crate::passive::PassiveDemand::farming(&rid, 1);
            let plan = crate::passive::partition_passive_slots(
                &catalog,
                &profile,
                &[d],
                &mi2_data::profile::AfkSchedule::Continuous,
                false,
            );
            let h = interval_ms / 3_600_000.0;
            ActivityRate {
                target_id: rid.clone(),
                display_name: name.into(),
                category: Some("test:Allotment".into()),
                target: ChainTarget::Passive(PassiveTarget::Farming { recipe_id: rid }),
                actions_per_hr: 1.0 / h,
                xp_per_hr: 100.0 / h,
                value_per_hr: (10.0 * gp as f64) / h,
                is_safe_combat: true,
                passive: Some(std::sync::Arc::new((plan, 11))),
                ..Default::default()
            }
        })
        .collect();

    let goal = json!({
        "Type": "MelvorBase:FarmingHarvestRecipe",
        "Data": { "Category": "test:Allotment", "Value": 1 }
    });
    let task = MasteryGuildTask {
        id: "test:FarmTieBreak".into(),
        skill_id: Some("MelvorBase:Farming".into()),
        category: "Test".into(),
        custom_description: None,
        goal: Some(goal.clone()),
        condition_goal: None,
        has_trigger_goal: false,
        linked_task: None,
    };
    let ranching = crate::passive::RanchContinuation::default();
    let token = SimJobToken::new();

    let mut prices_b = supplies::Estimator::new(&catalog, &profile, true, None, &token);
    let bounded = evaluate_passive_batches_bounded(
        &catalog,
        &ranching,
        &profile,
        &rates,
        Some(&goal),
        1.0,
        &token,
        0.0,
        None,
        None,
        &mut prices_b,
    );
    let (rate_b, best_b, status_b, _, _) = match_task_to_best_activity(
        &catalog,
        &profile,
        "MelvorBase:Farming",
        &task,
        1.0,
        &bounded,
        &mut prices_b,
    );

    let unbounded: Vec<ActivityRate> = rates
        .iter()
        .filter_map(|a| {
            passive_batch(
                &catalog,
                &ranching,
                &profile,
                a,
                Some(&goal),
                1.0,
                &token,
                None,
                0.0,
                None,
            )
        })
        .collect();
    let mut prices_u = supplies::Estimator::new(&catalog, &profile, true, None, &token);
    let (rate_u, best_u, status_u, _, _) = match_task_to_best_activity(
        &catalog,
        &profile,
        "MelvorBase:Farming",
        &task,
        1.0,
        &unbounded,
        &mut prices_u,
    );

    assert_eq!(status_b, MasteryTaskStatus::Ready);
    assert_eq!(status_b, status_u);
    assert_eq!(
        best_b.map(|a| a.target_id.as_str()),
        Some("test:CropC"),
        "Farming bounded evaluator must preserve chained 0.5% GP/hr tie-break to CropC"
    );
    assert_eq!(
        best_b.map(|a| a.target_id.as_str()),
        best_u.map(|a| a.target_id.as_str())
    );
    assert!((rate_b - rate_u).abs() < 1e-9);

    // Also verify Astra v2 P1 #1: when three crops tie on harvest duration (3,600s) with
    // ascending pilot XP/hr & GP/hr and ascending seed prep costs (0s / 15s / 30s), preserving
    // original Farming evaluation order keeps the exact A -> B -> C chain winner (CropC).
    let mut cat2 = catalog.clone();
    cat2.skills.insert(
        "MelvorBase:Woodcutting".into(),
        mi2_data::Skill {
            id: "MelvorBase:Woodcutting".into(),
            display_name: "Woodcutting".into(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: Vec::new(),
        },
    );
    for (name, interval_ms) in [("CropB", 15_000.0), ("CropC", 30_000.0)] {
        cat2.woodcutting_recipes.insert(
            format!("test:{name}SeedTree"),
            mi2_data::WoodcuttingRecipe {
                id: format!("test:{name}SeedTree"),
                display_name: format!("{name} Seed Tree"),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 1.0,
                base_interval: interval_ms,
                product: mi2_data::ItemQty {
                    item_id: format!("test:{name}Seed"),
                    quantity: 1,
                },
                base_max_health: 1,
                random_products_per_hit: Vec::new(),
                random_products_per_cut: Vec::new(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
    }
    for (name, xp) in [("CropA", 100.0), ("CropB", 120.0), ("CropC", 140.0)] {
        let r = cat2
            .farming_recipes
            .get_mut(&format!("test:{name}"))
            .unwrap();
        r.base_interval = 3_600_000.0;
        r.base_experience = xp;
    }
    cat2.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&cat2);

    let mut prof2 = PlayerProfile::default();
    prof2.set_skill_level("MelvorBase:Farming", 1);
    prof2.set_skill_level("MelvorBase:Woodcutting", 99);
    prof2.farming.unlocked_plots.insert("Plot1".into());
    prof2.owned_pool.set_bank_quantity("test:CropASeed", 10);
    // Zero banked seeds for B and C so seed prep costs are 15s and 30s respectively.

    let rates2: Vec<ActivityRate> = [
        ("CropA", 100.0, 100i64),
        ("CropB", 120.0, 200),
        ("CropC", 140.0, 300),
    ]
    .iter()
    .map(|&(name, xp, gp)| {
        let rid = format!("test:{name}");
        let d = crate::passive::PassiveDemand::farming(&rid, 1);
        let plan = crate::passive::partition_passive_slots(
            &cat2,
            &prof2,
            &[d],
            &mi2_data::profile::AfkSchedule::Continuous,
            false,
        );
        ActivityRate {
            target_id: rid.clone(),
            display_name: name.into(),
            category: Some("test:Allotment".into()),
            target: ChainTarget::Passive(PassiveTarget::Farming { recipe_id: rid }),
            actions_per_hr: 1.0,
            xp_per_hr: xp,
            value_per_hr: 10.0 * gp as f64,
            is_safe_combat: true,
            passive: Some(std::sync::Arc::new((plan, 11))),
            ..Default::default()
        }
    })
    .collect();
    let lvl_goal = json!({
        "Type": "MelvorBase:Level",
        "Data": { "Component": { "Entity": "MelvorBase:Farming" }, "Level": 2 }
    });
    let lvl_task = MasteryGuildTask {
        id: "test:FarmLevelTieBreak".into(),
        skill_id: Some("MelvorBase:Farming".into()),
        category: "Test".into(),
        custom_description: None,
        goal: None,
        condition_goal: Some(lvl_goal.clone()),
        has_trigger_goal: false,
        linked_task: None,
    };
    let rem_xp = remaining_level_xp(&prof2, "MelvorBase:Farming", 2);
    let mut pb2 = supplies::Estimator::new(&cat2, &prof2, true, None, &token);
    let b2 = evaluate_passive_batches_bounded(
        &cat2,
        &ranching,
        &prof2,
        &rates2,
        Some(&lvl_goal),
        rem_xp,
        &token,
        0.0,
        None,
        None,
        &mut pb2,
    );
    let (rb2, best_b2, st_b2, _, _) = match_task_to_best_activity(
        &cat2,
        &prof2,
        "MelvorBase:Farming",
        &lvl_task,
        rem_xp,
        &b2,
        &mut pb2,
    );
    let u2: Vec<ActivityRate> = rates2
        .iter()
        .filter_map(|a| {
            passive_batch(
                &cat2,
                &ranching,
                &prof2,
                a,
                Some(&lvl_goal),
                rem_xp,
                &token,
                None,
                0.0,
                None,
            )
        })
        .collect();
    let mut pu2 = supplies::Estimator::new(&cat2, &prof2, true, None, &token);
    let (ru2, best_u2, st_u2, _, _) = match_task_to_best_activity(
        &cat2,
        &prof2,
        "MelvorBase:Farming",
        &lvl_task,
        rem_xp,
        &u2,
        &mut pu2,
    );
    assert_eq!(st_b2, MasteryTaskStatus::Ready);
    assert_eq!(st_b2, st_u2);
    assert_eq!(
        best_b2.map(|a| a.target_id.as_str()),
        Some("test:CropC"),
        "Preserving Farming order must keep A -> B -> C chained winner (CropC), not reverse to CropA"
    );
    assert_eq!(
        best_b2.map(|a| a.target_id.as_str()),
        best_u2.map(|a| a.target_id.as_str())
    );
    assert!((rb2 - ru2).abs() < 1e-9);
}

#[test]
fn bounded_match_preserves_unbounded_winner_and_never_poisons_orders_cache() {
    use mi2_data::{
        FarmingCategory, FarmingPlot, FarmingRecipe, Item, MasteryGuildTask,
        acquisition::AcquisitionIndex,
    };
    let mut cat = GameCatalog::default();
    cat.farming_categories.insert(
        "Allotment".into(),
        FarmingCategory {
            id: "Allotment".into(),
            display_name: "Allotment".into(),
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
    cat.farming_plots.insert(
        "Plot1".into(),
        FarmingPlot {
            id: "Plot1".into(),
            display_name: "Plot 1".into(),
            category: "Allotment".into(),
            costs: mi2_data::CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    cat.farming_recipes.insert(
        "SlowHerb".into(),
        FarmingRecipe {
            id: "SlowHerb".into(),
            display_name: "Slow Herb".into(),
            category: "Allotment".into(),
            icon: String::new(),
            base_experience: 10.0,
            base_interval: 36_000_000.0, // 10.0h per unit
            product: mi2_data::ItemQty {
                item_id: "SlowHerbItem".into(),
                quantity: 1,
            },
            ingredients: mi2_data::CostBundle {
                items: vec![mi2_data::ItemQty {
                    item_id: "SlowSeed".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: mi2_data::CostBundle::default(),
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
    for id in ["SlowSeed", "SlowHerbItem"] {
        cat.items.insert(
            id.into(),
            Item {
                id: id.into(),
                display_name: id.into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 1,
                },
                bank_tags: vec![],
                ignore_completion: false,
                capabilities: Default::default(),
            },
        );
    }
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Farming", 50);
    profile.set_skill_level("MelvorBase:Runecrafting", 50);
    profile.farming.unlocked_plots.insert("Plot1".into());
    profile.owned_pool.set_bank_quantity("SlowSeed", 500);

    // 10 candidates (> chunk size 8) with a slow passive candidate at index 0,
    // a 3-step 0.5% GP/hr tie-break chain at indices 1..=3, and slower tail candidates.
    let mk_act = |id: &str, xp_hr: f64, gp_hr: f64, needs_herb: bool| -> ActivityRate {
        let mut inputs = supplies::Inputs::default();
        if needs_herb {
            inputs.per_hour.insert("SlowHerbItem".into(), 10.0);
        }
        ActivityRate {
            target: ChainTarget::SkillAction(SkillActionTarget::Artisan {
                skill_id: "MelvorBase:Runecrafting".into(),
                recipe_id: id.into(),
                alternative_reward_mode_id: None,
            }),
            target_id: id.into(),
            display_name: id.into(),
            xp_per_hr: xp_hr,
            actions_per_hr: xp_hr,
            value_per_hr: gp_hr,
            is_safe_combat: true,
            inputs,
            ..Default::default()
        }
    };
    let rates = vec![
        mk_act("SlowPassive", 200.0, 10_000.0, true), // 0.5h active + 50h passive = 50.5h
        mk_act("ChainA", 100.0, 100.0, false),        // 1.000h
        mk_act("ChainB", 99.6, 200.0, false),         // 1.0040h (beats A within 0.5%)
        mk_act("ChainC", 99.2, 300.0, false),         // 1.0081h (beats B within 0.5%)
        mk_act("Tail1", 90.0, 500.0, false),
        mk_act("Tail2", 85.0, 600.0, false),
        mk_act("Tail3", 80.0, 700.0, false),
        mk_act("Tail4", 75.0, 800.0, false),
        mk_act("Tail5", 70.0, 900.0, false),
        mk_act("Tail6", 65.0, 1000.0, false),
    ];
    let task = MasteryGuildTask {
        id: "test:XpTask".into(),
        skill_id: Some("MelvorBase:Runecrafting".into()),
        category: "MelvorBase:Novice".into(),
        custom_description: None,
        goal: Some(serde_json::json!({
            "Type": "MelvorBase:ArtisanCreateRecipe",
            "Data": { "MaxProgress": 100.0 }
        })),
        condition_goal: None,
        has_trigger_goal: false,
        linked_task: None,
    };

    let token = SimJobToken::new();
    let shared_orders = std::sync::Arc::new(supplies::Orders::default());
    let mut est_bounded =
        supplies::Estimator::new(&cat, &profile, true, None, &token).with_orders(&shared_orders);
    let mut selected = None;
    let (r_b, act_b, st_b, _, _) = match_task_to_best_activity_with_ceiling(
        &cat,
        &profile,
        "MelvorBase:Runecrafting",
        &task,
        100.0,
        &rates,
        &mut est_bounded,
        1.1,
        &mut selected,
    );
    let winner = selected.expect("priced the winning activity");
    assert!(std::ptr::eq(winner.activity, act_b.unwrap()));
    assert_eq!(winner.hours, 100. / r_b);
    assert_eq!(winner.bill.hours, 0.);

    let mut est_unbounded = supplies::Estimator::new(&cat, &profile, true, None, &token);
    let (r_u, act_u, st_u, _, _) = match_task_to_best_activity(
        &cat,
        &profile,
        "MelvorBase:Runecrafting",
        &task,
        100.0,
        &rates,
        &mut est_unbounded,
    );
    assert_eq!(st_b, MasteryTaskStatus::Ready);
    assert_eq!(st_b, st_u);
    assert_eq!(act_b.map(|a| a.target_id.as_str()), Some("ChainC"));
    assert_eq!(
        act_b.map(|a| a.target_id.as_str()),
        act_u.map(|a| a.target_id.as_str())
    );
    assert!((r_b - r_u).abs() < 1e-9);

    // SlowPassive aborted via budget cutoff during bounded match; verify that retrying
    // SlowHerbItem on the SAME shared `Orders` at a sufficient budget (60h) still succeeds!
    let mut herb_inputs = supplies::Inputs::default();
    herb_inputs.per_hour.insert("SlowHerbItem".into(), 10.0);
    let mut est_retry =
        supplies::Estimator::new(&cat, &profile, true, None, &token).with_orders(&shared_orders);
    assert!(
        est_retry.quote_bounded(&herb_inputs, 0.5, 2.0).is_none(),
        "Tight 2h budget must abort the 50h passive order"
    );
    let recovered = est_retry
        .quote_bounded(&herb_inputs, 0.5, 60.0)
        .expect("Aborted tight budget must not poison shared Orders for a higher 60h budget");
    assert!((recovered.hours - 50.0).abs() < 1e-6);

    // P1 #3 regression: ceiling-pruned READY task must NEVER pollute `blocked_inputs`
    // or fall through to a below-threshold Thieving stealth advisory.
    let mut below_thieving = mk_act("BelowThreshold", 1000.0, 100.0, false);
    below_thieving.thieving_advisory = Some(crate::thieving_advisor::ThievingSafetyAdvisory {
        recipe_id: "BelowThreshold".into(),
        stealth: 10.0,
        perception: 100.0,
        success_chance: 0.4,
        min_success_threshold: 0.8,
        meets_threshold: false,
        stealth_needed_for_threshold: 50,
        stealth_needed_for_100: 90,
        levels_needed_for_threshold: 5,
        levels_needed_for_100: 10,
        max_damage: 10,
        damage_avoidance_chance: 0.0,
        stun_avoidance_chance: 0.0,
        max_hitpoints: 100.0,
        auto_eat_threshold_hp: 40.0,
        needs_food: false,
        lethal_oneshot_warning: false,
        food_equipped_name: None,
        estimated_food_per_hr: 0.0,
        damage_per_hr: 0.0,
        summary_badge: String::new(),
        suggestions: Vec::new(),
    });
    let pruned_rates = vec![mk_act("SlowPassive", 200.0, 10_000.0, true), below_thieving];
    let mut est_pruned = supplies::Estimator::new(&cat, &profile, true, None, &token);
    let (_, act_p, st_p, reason_p, _) = match_task_to_best_activity_with_ceiling(
        &cat,
        &profile,
        "MelvorBase:Thieving",
        &task,
        100.0,
        &pruned_rates,
        &mut est_pruned,
        1.0, // strictly below SlowPassive's 50.5h
        &mut None,
    );
    assert_eq!(st_p, MasteryTaskStatus::Locked);
    assert!(
        act_p.is_none() && reason_p.is_none(),
        "Ceiling-pruned above-threshold candidate must not emit below-threshold Thieving advisory: {reason_p:?}"
    );
    assert!(
        est_pruned.pilots.blocked_inputs.is_empty(),
        "Ceiling-pruned candidate must never pollute blocked_inputs: {:?}",
        est_pruned.pilots.blocked_inputs
    );
}

#[test]
fn ingredient_growth_overlaps_only_the_remaining_unbanked_plots() {
    let Some(c) = crate::planner::guide::game::real_catalog() else {
        return;
    };
    let mut c = c.clone();
    use crate::skills::standard_xp_for_level;
    let mut p = PlayerProfile::default();
    for (st, i, n) in [
        ("FishingItemGained", "RawShrimp", 20.),
        ("WoodcuttingItemGained", "BirdNest", 1.),
        ("BankItemFound", "PotatoSeed", 3.),
    ] {
        p.set_item_statistic(format!("MelvorBase:{st}"), format!("MelvorBase:{i}"), n);
    }
    for skill in ["Farming", "Cooking"] {
        p.set_skill_progress(format!("MelvorBase:{skill}"), 15, standard_xp_for_level(15));
    }
    for plot in ["Allotment1", "Herb1"] {
        p.farming
            .unlocked_plots
            .insert(format!("MelvorBase:{plot}"));
    }
    for (item, n) in [("LettuceSeed", 3), ("PenrilHerbSeed", 2)] {
        p.owned_pool
            .set_bank_quantity(format!("MelvorBase:{item}"), n);
    }
    let id = "MelvorBase:CookingTask40";
    let mut task = c.mastery_guild_tasks[id].clone();
    task.linked_task = None;
    let d = &mut task.goal.as_mut().unwrap()["Data"];
    d["Recipe"] = "MelvorBase:VegeBait".into();
    d["MaxProgress"] = 4.into();
    c.mastery_guild_tasks.clear();
    c.mastery_guild_tasks.insert(id.into(), task);
    for (a, b, expected) in [(0, 0, 2.5), (1, 0, 2.), (0, 1, 2.5), (1, 1, 0.)] {
        p.owned_pool.set_bank_quantity("MelvorBase:Lettuce", a);
        p.owned_pool.set_bank_quantity("MelvorBase:PenrilHerb", b);
        let r = plan_mastery_rush(
            &c,
            &MasteryRushRequest {
                profile: p.clone(),
                skill_id: "MelvorBase:Cooking".into(),
                target_rank_id: None,
                use_bank_stock: true,
                include_locked: true,
                min_thieving_success_chance: None,
            },
            None,
            &SimJobToken::new(),
        )
        .unwrap();
        let row = &r.all_tasks.iter().find(|x| x.task_id == id).unwrap();
        assert!(
            (row.prep_hours - expected).abs() < 1e-6,
            "{a} {b} {:?}",
            row.prep_hours
        );
    }
}

#[test]
fn mastery_potions_only_probe_eligible_woodcutting_brews() {
    let Some(catalog) = crate::planner::guide::game::real_catalog() else {
        return;
    };
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Woodcutting", 5);
    profile.set_skill_level("MelvorBase:Farming", 5);
    profile.set_skill_level("MelvorBase:Crafting", 10);
    let measure = |profile: &PlayerProfile| {
        let rates = precompute_skill_activity_rates(
            catalog,
            profile,
            "MelvorBase:Woodcutting",
            0.,
            &BTreeSet::new(),
            None,
            None,
            &SimJobToken::new(),
        )
        .unwrap();
        assert!(rates.iter().any(|r| r.action_setup.is_none()));
        let mut seen = BTreeSet::new();
        for rate in &rates {
            if let Some(potion) = rate.action_setup.as_ref().and_then(|s| s.potion.as_ref()) {
                seen.insert(potion.item_id.clone());
                assert!(rate.inputs.per_hour[&potion.item_id] > 0.);
            }
        }
        seen
    };
    assert!(measure(&profile).is_empty());
    profile
        .farming_recipe_statistics
        .entry("MelvorBase:FarmingRecipeHarvested".into())
        .or_default()
        .insert("MelvorBase:PenrilHerb".into(), 1.);
    assert_eq!(
        measure(&profile),
        BTreeSet::from(["MelvorBase:WoodcuttingPotionP1A".to_string()])
    );
}

#[test]
fn mastery_potions_combat_and_passive_pilots_charge_real_triggers() {
    let Some(c) = crate::planner::guide::game::real_catalog() else {
        return;
    };
    let mut p = PlayerProfile::default();
    p.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
    p.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
    p.set_item_statistic(
        "MelvorBase:WoodcuttingItemGained",
        "MelvorBase:BirdNest",
        1.,
    );
    p.set_item_statistic("MelvorBase:BankItemFound", "MelvorBase:PotatoSeed", 3.);
    p.set_item_statistic(
        "MelvorBase:WoodcuttingItemGained",
        "MelvorBase:NormalLog",
        200.,
    );
    p.currency_statistics
        .entry("MelvorBase:BankCurrencyFromSale".into())
        .or_default()
        .insert("MelvorBase:GoldPieces".into(), 20000.);
    p.owned_pool.set_currency("MelvorBase:GoldPieces", 100000);
    p.owned_pool.set_bank_quantity("MelvorBase:Shrimp", 10000);
    p.owned_pool.set_bank_quantity("MelvorBase:StoneSword", 1);
    p.set_skill_level("MelvorBase:Hitpoints", 99);
    p.farming
        .unlocked_plots
        .insert("MelvorBase:Allotment1".into());
    p.ranching.unlocked_lands.insert("MelvorBase:Land1".into());
    p.ranching.enclosures.insert(
        "MelvorBase:Land1".into(),
        mi2_data::profile::RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:CowSheepEnclosureI".into(),
            active_upgrades: BTreeSet::new(),
            animals: vec![],
            auto_buy_animals: BTreeSet::new(),
        },
    );
    let token = SimJobToken::new();
    for (skill, potion) in [
        ("MelvorBase:Farming", "MelvorBase:FarmingPotionP1A"),
        ("MelvorBase:Ranching", "MelvorBase:RanchingPotionP1A"),
        ("MelvorBase:Attack", "MelvorBase:MeleePotionP1A"),
    ] {
        p.owned_pool.set_bank_quantity(potion, 10000);
        let rates =
            precompute_skill_activity_rates(c, &p, skill, 0., &BTreeSet::new(), None, None, &token)
                .unwrap();
        let boosted = rates
            .iter()
            .find(|a| a.is_safe_combat && a.inputs.per_hour.get(potion).is_some_and(|n| *n > 0.))
            .unwrap_or_else(|| panic!("No charged {skill} among {} options", rates.len()));
        assert_eq!(
            boosted
                .action_setup
                .as_ref()
                .unwrap()
                .potion
                .as_ref()
                .unwrap()
                .item_id,
            potion
        );
        assert!(
            rates
                .iter()
                .any(|r| r.target == boosted.target && r.action_setup.is_none())
        );
        if boosted.passive.is_some() {
            let batch = passive_batch(
                c,
                &Default::default(),
                &p,
                boosted,
                None,
                1.,
                &token,
                None,
                0.,
                None,
            )
            .unwrap();
            assert_eq!(batch.inputs.minimum[potion], 1);
            assert_eq!(
                batch
                    .passive_result
                    .as_ref()
                    .unwrap()
                    .consumables_consumed
                    .get(potion)
                    .copied()
                    .unwrap_or(0) as f64,
                (batch.inputs.per_hour[potion] * batch.batch_hours.unwrap()).round()
            );
        }
    }
}

#[test]
fn combat_and_passive_potions_must_beat_total_time_and_be_funded() {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
    let catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_bank_quantity("dose", 1);
    let token = SimJobToken::new();
    for (skill, target) in [
        (
            "MelvorBase:Attack",
            ChainTarget::Combat(CombatTarget::Enemy("enemy".into())),
        ),
        (
            "MelvorBase:Farming",
            ChainTarget::Passive(PassiveTarget::Farming {
                recipe_id: "crop".into(),
            }),
        ),
        (
            "MelvorBase:Ranching",
            ChainTarget::Passive(PassiveTarget::Ranching {
                animal_id: "animal".into(),
                target_item_id: None,
            }),
        ),
    ] {
        let task = MasteryGuildTask {
            id: "reach_level".into(),
            skill_id: Some(skill.into()),
            category: "test".into(),
            goal: None,
            condition_goal: Some(
                json!({"Type":"MelvorBase:Level","Data":{"Component":{"Entity":skill},"Level":2}}),
            ),
            custom_description: None,
            has_trigger_goal: false,
            linked_task: None,
        };
        let normal = ActivityRate {
            target,
            xp_per_hr: standard_xp_for_level(2),
            is_safe_combat: true,
            ..Default::default()
        };
        for (hours, bank, safe, win) in [
            (0.5, true, true, true),
            (0.5, false, true, false),
            (0.5, true, false, false),
            (1.0, true, true, false),
            (1.001, true, true, false),
        ] {
            let mut boost = normal.clone();
            boost.is_safe_combat = safe;
            boost.xp_per_hr /= hours;
            boost.value_per_hr = 1000.;
            boost.action_setup = Some(SkillLoadout {
                potion: Some(ConsumableSlotConfig::new(
                    "dose",
                    DepletionMode::SelfSustain,
                )),
                ..Default::default()
            });
            boost.inputs.per_hour.insert("dose".into(), 0.5);
            let rates = [boost, normal.clone()];
            let mut prices = supplies::Estimator::new(&catalog, &profile, bank, None, &token);
            let (_, best, _, _, _) = match_task_to_best_activity(
                &catalog,
                &profile,
                skill,
                &task,
                1.,
                &rates,
                &mut prices,
            );
            assert_eq!(
                best.unwrap().action_setup.is_some(),
                win,
                "{skill} {hours} bank={bank} safe={safe}"
            );
        }
    }
}

#[test]
fn agility_techniques_do_not_double_spend_deplete_and_self_sustain_potions() {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
    let mut catalog = GameCatalog::default();
    for tid in ["test:TechA", "test:TechB"] {
        catalog.agility_techniques.insert(
            tid.into(),
            mi2_data::AgilityTechnique {
                id: tid.into(),
                display_name: tid.into(),
                icon: String::new(),
                level_cap: 50,
                difficulty_met_bonuses: vec![],
                unlock_requirements: vec![],
                training_location: None,
            },
        );
    }
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_consumable_quantity("test:Pot", 2);
    let xp_l2 = crate::skills::agility_technique_xp_for_level(2);

    let mk_seg = |hours: f64, actions_per_hr: f64, tech: &str, burn_rate: f64| {
        let mut ag_xp = HashMap::new();
        ag_xp.insert(tech.to_string(), actions_per_hr * xp_l2);
        finite_consumables::Segment {
            hours,
            is_safe: true,
            burn_per_hour: if burn_rate > 0.0 {
                vec![("test:Pot".into(), burn_rate)]
            } else {
                Vec::new()
            },
            reserved_for_later: Vec::new(),
            is_initial_charged: burn_rate > 0.0,
            requires_prev_active: false,
            inputs: supplies::Inputs::default(),
            xp_per_hr: 100.0,
            journal_xp_per_hr: 0.0,
            actions_per_hr,
            outputs_per_hr: actions_per_hr,
            cooked_per_hr: None,
            catches_per_hr: 0.0,
            instant_or_skip_per_hr: 0.0,
            woodcutting_damage_per_hr: 0.0,
            preservation_per_hr: 0.0,
            preserved_per_hr: BTreeMap::new(),
            items_per_hr: BTreeMap::new(),
            sacrificed_per_hr: Vec::new(),
            astrology_knowledge_per_hr: 0.0,
            astrology_events_per_hr: BTreeMap::new(),
            agility_technique_xp_per_hr: ag_xp,
            payouts: payout::Payouts::default(),
        }
    };

    let mk_deplete = |course: &str, tech: &str, pots_per_lap: f64| {
        let charged_rate = 100.0; // 0.01h per lap
        let tail_rate = 50.0; // 0.02h per lap
        let burn_hr = pots_per_lap * charged_rate;
        let mut act = ActivityRate {
            target: ChainTarget::SkillAction(SkillActionTarget::Agility {
                course_id: course.into(),
                path_id: format!("{course}Path"),
            }),
            target_id: course.into(),
            display_name: course.into(),
            actions_per_hr: charged_rate,
            is_safe_combat: true,
            agility_technique_xp_per_hr: HashMap::from([(tech.into(), charged_rate * xp_l2)]),
            ..Default::default()
        };
        act.payouts.finite_consumables = Some(Box::new(finite_consumables::Projection {
            initial_stock: BTreeMap::from([("test:Pot".into(), 2.0)]),
            segments: vec![
                mk_seg(2.0 / burn_hr, charged_rate, tech, burn_hr),
                mk_seg(f64::INFINITY, tail_rate, tech, 0.0),
            ],
            agility_course_table: None,
            agility_bonus_replay: None,
            astrology_replay: None,
        }));
        act
    };

    let mk_self_sustain = |course: &str, tech: &str, pots_per_lap: f64| {
        let charged_rate = 100.0; // 0.01h per lap
        let mut inputs = supplies::Inputs::default();
        inputs
            .per_hour
            .insert("test:Pot".into(), pots_per_lap * charged_rate);
        inputs.minimum.insert("test:Pot".into(), 1);
        ActivityRate {
            target: ChainTarget::SkillAction(SkillActionTarget::Agility {
                course_id: course.into(),
                path_id: format!("{course}Path"),
            }),
            target_id: course.into(),
            display_name: format!("{course} · Pot"),
            actions_per_hr: charged_rate,
            is_safe_combat: true,
            agility_technique_xp_per_hr: HashMap::from([(tech.into(), charged_rate * xp_l2)]),
            action_setup: Some(SkillLoadout {
                potion: Some(ConsumableSlotConfig::new(
                    "test:Pot",
                    DepletionMode::SelfSustain,
                )),
                ..Default::default()
            }),
            inputs,
            ..Default::default()
        }
    };

    // CourseA burns 2 potions/lap; CourseB burns 1 potion/lap. With only 2 potions in bank
    // (recipe locked), both legs CANNOT run buffed simultaneously (needs 3 > 2).
    let rates = vec![
        mk_deplete("test:CourseA", "test:TechA", 2.0),
        mk_deplete("test:CourseB", "test:TechB", 1.0),
        mk_self_sustain("test:CourseA", "test:TechA", 2.0),
        mk_self_sustain("test:CourseB", "test:TechB", 1.0),
    ];
    let task = MasteryGuildTask {
        id: "test:TwoTechs".into(),
        skill_id: Some("MelvorBase:Agility".into()),
        category: "test".into(),
        custom_description: None,
        goal: None,
        condition_goal: Some(json!({
            "Type": "MelvorBase:AgilityNumTechniquesLevel",
            "Data": { "Level": 2, "NumTechniques": 2 }
        })),
        has_trigger_goal: false,
        linked_task: None,
    };
    let token = SimJobToken::new();
    let mut prices = supplies::Estimator::new(&catalog, &profile, true, None, &token);
    let q = training::quote(&catalog, &profile, &task, 2.0, &rates, &mut prices, &token)
        .expect("special quote")
        .expect("feasible quote");
    // Optimal physically valid route runs CourseB first (1 potion -> 0.01h, leaving 1 potion),
    // then CourseA with the 1 remaining potion (0.5 buffed lap = 0.005h + 0.5 unbuffed lap = 0.01h
    // = 0.015h), total = 0.025h. Double-spending Deplete + SelfSustain would falsely quote 0.020h.
    assert!(
        (q.bill.active_hours - 0.025).abs() < 1e-6,
        "2 banked potions must not double-spend across Deplete + SelfSustain legs (got {:.6}h, expected 0.025h; double-spend would be 0.020h)",
        q.bill.active_hours
    );
    let work = q.bill.training.as_ref().expect("training work");
    assert!(
        work.legs.iter().all(|leg| leg.setup.is_none()),
        "All legs must stay on the Deplete setup without mixing SelfSustain"
    );
}

#[test]
fn agility_self_sustain_obstacle_potion_reserves_one_bottle_for_final_obstacle() {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
    let mut catalog = GameCatalog::default();
    catalog.agility_course_paths.insert(
        "test:MultiPath".into(),
        mi2_data::AgilityCoursePath {
            id: "test:MultiPath".into(),
            display_name: "Multi".into(),
            obstacles: vec!["o1".into(), "o2".into(), "o3".into()],
            base_experience: 10.0,
            base_technique_experience: 10.0,
            random_obstacle_products: vec![],
        },
    );
    catalog.agility_course_paths.insert(
        "test:SinglePath".into(),
        mi2_data::AgilityCoursePath {
            id: "test:SinglePath".into(),
            display_name: "Single".into(),
            obstacles: vec!["o1".into()],
            base_experience: 10.0,
            base_technique_experience: 10.0,
            random_obstacle_products: vec![],
        },
    );
    let mk_pot = |id: &str, trigger: &str| mi2_data::Item {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        display_name_plural: None,
        description: None,
        bank_tags: vec![],
        sells_for: mi2_data::CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".into(),
            quantity: 1,
        },
        capabilities: mi2_data::ItemCapabilities {
            toolbelt: Some(mi2_data::ToolbeltCapability {
                fits_in_slot: "MelvorBase:AgilityPotion".into(),
                requirements: vec![],
                bonuses: None,
                can_equip_quantity: true,
                consumes_on: vec![mi2_data::TypedData {
                    kind: trigger.into(),
                    data: json!({}),
                }],
            }),
            ..Default::default()
        },
        ignore_completion: false,
    };
    catalog.items.insert(
        "test:ObsPot".into(),
        mk_pot("test:ObsPot", "MelvorBase:AgilityObstacleAttempted"),
    );
    catalog.items.insert(
        "test:CoursePot".into(),
        mk_pot("test:CoursePot", "MelvorBase:AgilityCourseCompleted"),
    );

    let mut res = SkillTrialOutcome {
        actions_completed: 1,
        ..Default::default()
    };
    res.consumables_consumed.insert("test:ObsPot".into(), 2);
    res.consumables_consumed.insert("test:CoursePot".into(), 1);

    let obs_lo = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new(
            "test:ObsPot",
            DepletionMode::SelfSustain,
        )),
        ..Default::default()
    };
    let multi_sa = SkillActionTarget::Agility {
        course_id: "test:Course".into(),
        path_id: "test:MultiPath".into(),
    };
    let multi_inputs = finite_consumables::build_trial_inputs(
        &catalog,
        &multi_sa,
        &res,
        &obs_lo,
        false,
        true,
        &[],
        0.01,
    );
    assert_eq!(
        multi_inputs.reserve.get("test:ObsPot").copied(),
        Some(1.0),
        "Multi-obstacle Agility SelfSustain obstacle potion must reserve 1 bottle for final obstacle"
    );

    // 1-obstacle path and course-completion-only potion must NOT add an extra reserve.
    let single_sa = SkillActionTarget::Agility {
        course_id: "test:Course".into(),
        path_id: "test:SinglePath".into(),
    };
    let single_inputs = finite_consumables::build_trial_inputs(
        &catalog,
        &single_sa,
        &res,
        &obs_lo,
        false,
        true,
        &[],
        0.01,
    );
    assert_eq!(single_inputs.reserve.get("test:ObsPot").copied(), None);

    let course_lo = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new(
            "test:CoursePot",
            DepletionMode::SelfSustain,
        )),
        ..Default::default()
    };
    let course_inputs = finite_consumables::build_trial_inputs(
        &catalog,
        &multi_sa,
        &res,
        &course_lo,
        false,
        true,
        &[],
        0.01,
    );
    assert_eq!(course_inputs.reserve.get("test:CoursePot").copied(), None);
}

#[test]
fn herblore_brews_stage_blends_finite_potions_and_forbids_mixed_setup_double_spend() {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
    let mut catalog = GameCatalog::default();
    let mk_recipe = |id: &str, prod: &str, group: &str, gate_item: Option<(&str, f64)>| {
        mi2_data::HerbloreRecipe {
            id: id.into(),
            display_name: id.into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: Some(group.into()),
            potency: None,
            potion_class: None,
            base_experience: 10.0,
            base_preparing_interval: 1000.0,
            base_heating_interval: 1000.0,
            base_stirring_interval: 1000.0,
            base_bottling_interval: 1000.0,
            ingredients: mi2_data::CostBundle::default(),
            products: vec![mi2_data::ChanceItemQty {
                item_id: prod.into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: gate_item
                .map(|(item, val)| {
                    vec![mi2_data::requirements::Requirement {
                        kind: mi2_data::requirements::RequirementKind::ItemStatistic {
                            statistic_id: training::brews::STAT.into(),
                            item_id: item.into(),
                            value: val,
                        },
                        is_or: false,
                    }]
                })
                .unwrap_or_default(),
            display_requirements: vec![],
        }
    };
    catalog.herblore_recipes.insert(
        "test:BaseBrew".into(),
        mk_recipe("test:BaseBrew", "test:PotA", "test:GroupA", None),
    );
    catalog.herblore_recipes.insert(
        "test:NextBrew".into(),
        mk_recipe(
            "test:NextBrew",
            "test:PotB",
            "test:GroupB",
            Some(("test:PotA", 10.0)),
        ),
    );
    let mut profile = PlayerProfile::default();
    profile
        .owned_pool
        .set_consumable_quantity("test:HerbPot", 1);

    let mk_seg = |hours: f64, rate: f64, item: &str, burn: f64| finite_consumables::Segment {
        hours,
        is_safe: true,
        burn_per_hour: if burn > 0.0 {
            vec![("test:HerbPot".into(), burn)]
        } else {
            Vec::new()
        },
        reserved_for_later: Vec::new(),
        is_initial_charged: burn > 0.0,
        requires_prev_active: false,
        inputs: supplies::Inputs::default(),
        xp_per_hr: rate * 10.0,
        journal_xp_per_hr: 0.0,
        actions_per_hr: rate,
        outputs_per_hr: rate,
        cooked_per_hr: None,
        catches_per_hr: 0.0,
        instant_or_skip_per_hr: 0.0,
        woodcutting_damage_per_hr: 0.0,
        preservation_per_hr: 0.0,
        preserved_per_hr: BTreeMap::new(),
        items_per_hr: BTreeMap::from([(item.into(), rate)]),
        sacrificed_per_hr: Vec::new(),
        astrology_knowledge_per_hr: 0.0,
        astrology_events_per_hr: BTreeMap::new(),
        agility_technique_xp_per_hr: HashMap::new(),
        payouts: payout::Payouts::default(),
    };
    let mk_deplete = |recipe: &str, item: &str, group: &str| {
        let mut act = ActivityRate {
            target: ChainTarget::SkillAction(SkillActionTarget::Herblore {
                recipe_id: recipe.into(),
            }),
            target_id: recipe.into(),
            display_name: recipe.into(),
            potion_group: Some(group.into()),
            actions_per_hr: 20.0,
            outputs_per_hr: 20.0,
            xp_per_hr: 200.0,
            items_per_hr: BTreeMap::from([(item.into(), 20.0)]),
            is_safe_combat: true,
            ..Default::default()
        };
        act.payouts.finite_consumables = Some(Box::new(finite_consumables::Projection {
            initial_stock: BTreeMap::from([("test:HerbPot".into(), 1.0)]),
            segments: vec![
                mk_seg(0.05, 20.0, item, 20.0),         // 1 charged brew in 0.05h
                mk_seg(f64::INFINITY, 10.0, item, 0.0), // unbuffed 10/hr tail
            ],
            agility_course_table: None,
            agility_bonus_replay: None,
            astrology_replay: None,
        }));
        act
    };
    let mk_self_sustain = |recipe: &str, item: &str, group: &str| {
        let mut inputs = supplies::Inputs::default();
        inputs.per_hour.insert("test:HerbPot".into(), 20.0);
        inputs.minimum.insert("test:HerbPot".into(), 1);
        ActivityRate {
            target: ChainTarget::SkillAction(SkillActionTarget::Herblore {
                recipe_id: recipe.into(),
            }),
            target_id: recipe.into(),
            display_name: format!("{recipe} · HerbPot"),
            potion_group: Some(group.into()),
            actions_per_hr: 20.0,
            outputs_per_hr: 20.0,
            xp_per_hr: 200.0,
            items_per_hr: BTreeMap::from([(item.into(), 20.0)]),
            is_safe_combat: true,
            action_setup: Some(SkillLoadout {
                potion: Some(ConsumableSlotConfig::new(
                    "test:HerbPot",
                    DepletionMode::SelfSustain,
                )),
                ..Default::default()
            }),
            inputs,
            ..Default::default()
        }
    };

    let base_rates = vec![
        mk_deplete("test:BaseBrew", "test:PotA", "test:GroupA"),
        mk_self_sustain("test:BaseBrew", "test:PotA", "test:GroupA"),
    ];
    let next_rates = std::sync::Arc::new(vec![
        mk_deplete("test:NextBrew", "test:PotB", "test:GroupB"),
        mk_self_sustain("test:NextBrew", "test:PotB", "test:GroupB"),
    ]);
    let stage = training::brews::Stage::new(&catalog, &profile, |_| {
        Ok(std::sync::Arc::clone(&next_rates))
    })
    .expect("brews stage");
    let task = MasteryGuildTask {
        id: "test:BrewGroupB".into(),
        skill_id: Some("MelvorBase:Herblore".into()),
        category: "test".into(),
        custom_description: None,
        goal: Some(json!({
            "Type": "MelvorBase:HerbloreBrewPotionGroup",
            "Data": { "PotionGroup": "test:GroupB", "MaxProgress": 10 }
        })),
        condition_goal: None,
        has_trigger_goal: false,
        linked_task: None,
    };
    let token = SimJobToken::new();
    let mut prices = supplies::Estimator::new(&catalog, &profile, true, None, &token);
    let q = stage
        .quote(&catalog, &profile, &task, 10.0, &base_rates, &mut prices)
        .expect("brews quote")
        .expect("feasible quote");
    // Leg 1 (10 PotA): 1 charged brew (0.05h) + 9 unbuffed brews (0.90h) = 0.95h (exhausts 1 HerbPot).
    // Leg 2 (10 PotB): all 10 unbuffed brews = 1.00h. Total = 1.95h.
    assert!(
        (q.bill.active_hours - 1.95).abs() < 1e-6,
        "brews::Stage must blend finite Deplete potions across both legs (got {:.6}h, expected 1.95h)",
        q.bill.active_hours
    );
}

#[test]
fn r09_f1_supplier_deplete_quantity_override_clamped_and_committed() {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
    // Reuse the supplies finite_boost_catalog helper pattern: a gathering supplier (`mine_ore`)
    // that produces `part` with a `Deplete` speed potion (`potion`) whose `quantity_override` is set.
    let mut catalog = GameCatalog::default();
    let mk_item = |id: &str, name: &str| mi2_data::Item {
        id: id.into(),
        display_name: name.into(),
        icon: String::new(),
        display_name_plural: None,
        description: None,
        bank_tags: vec![],
        sells_for: mi2_data::CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".into(),
            quantity: 1,
        },
        capabilities: mi2_data::ItemCapabilities::default(),
        ignore_completion: false,
    };
    catalog
        .items
        .insert("test:Ore".into(), mk_item("test:Ore", "Test Ore"));
    let mut pot = mk_item("test:MinePot", "Mine Potion");
    pot.capabilities.toolbelt = Some(mi2_data::ToolbeltCapability {
        fits_in_slot: "MelvorBase:MiningPotion".into(),
        requirements: vec![],
        bonuses: Some(mi2_data::ModifierBundle {
            component: vec![mi2_data::ComponentModifier {
                stat: mi2_data::StatKey {
                    stats_type: "MelvorBase:MiningAction".into(),
                    name: "FlatInterval".into(),
                },
                value: -500.0,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }),
        can_equip_quantity: true,
        consumes_on: vec![mi2_data::TypedData {
            kind: "MelvorBase:GlobalActionPerformed".into(),
            data: json!({"IsSubAction": false}),
        }],
    });
    catalog.items.insert("test:MinePot".into(), pot);
    catalog.mining_recipes.insert(
        "test:Rock".into(),
        mi2_data::MiningRecipe {
            id: "test:Rock".into(),
            display_name: "Test Rock".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2000.0,
            base_product_chance: 1.0,
            product: mi2_data::ItemQty {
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
    catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Mining", 10);
    profile.owned_pool.set_bank_quantity("test:MinePot", 2);
    profile
        .owned_pool
        .set_consumable_quantity("test:MinePot", 2);
    let mut mining_lo = SkillLoadout::default();
    let mut pot_slot = ConsumableSlotConfig::new("test:MinePot", DepletionMode::Deplete);
    pot_slot.quantity_override = Some(2);
    mining_lo.potion = Some(pot_slot);
    profile
        .skill_loadouts
        .insert("MelvorBase:Mining".into(), mining_lo);

    let mut inputs = supplies::Inputs::default();
    inputs.per_hour.insert("test:Ore".into(), 2.0);
    let token = SimJobToken::new();

    // Case A: use_bank == false must clamp Deplete quantity_override to 0 rather than failing quote.
    let mut no_bank_est = supplies::Estimator::new(&catalog, &profile, false, None, &token);
    let no_bank_bill = no_bank_est
        .quote(&inputs, 1.0)
        .expect("use_bank=false must succeed with clamped quantity_override");
    assert_eq!(
        no_bank_bill.stock.get("test:MinePot").copied().unwrap_or(0),
        0,
        "use_bank=false must not debit MinePot stock"
    );

    // Case B: use_bank == true commits stage 1 and decrements quantity_override so stage 2 still works.
    let mut bank_est = supplies::Estimator::new(&catalog, &profile, true, None, &token);
    let bill1 = bank_est
        .quote(&inputs, 1.0)
        .expect("stage 1 quote with 2 MinePot must succeed");
    assert!(
        bill1.stock.get("test:MinePot").copied().unwrap_or(0) > 0,
        "stage 1 must spend banked MinePot"
    );
    let mut stage2_profile = profile.clone();
    bill1.commit(&catalog, &mut stage2_profile, &supplies::Bill::default());
    let committed_qty = stage2_profile
        .owned_pool
        .consumable_quantity("test:MinePot");
    let committed_override = stage2_profile
        .skill_loadouts
        .get("MelvorBase:Mining")
        .and_then(|lo| lo.potion.as_ref())
        .and_then(|p| p.quantity_override);
    assert_eq!(
        committed_override,
        Some(committed_qty),
        "Bill::commit must decrement supplier Deplete quantity_override to match owned_pool"
    );
    let mut est2 = supplies::Estimator::new(&catalog, &stage2_profile, true, None, &token);
    assert!(
        est2.quote(&inputs, 1.0).is_some(),
        "stage 2 quote after exhausting supplier Deplete stock must not lock"
    );
}

#[test]
fn r09_f3_herblore_brews_stage_surfaces_leg1_shortfall_when_leg1_unfunded() {
    let mut catalog = GameCatalog::default();
    catalog.items.insert(
        "test:MissingHerb".into(),
        mi2_data::Item {
            id: "test:MissingHerb".into(),
            display_name: "Mystic Herb".into(),
            icon: String::new(),
            display_name_plural: None,
            description: None,
            bank_tags: vec![],
            sells_for: mi2_data::CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: mi2_data::ItemCapabilities::default(),
            ignore_completion: false,
        },
    );
    catalog.herblore_recipes.insert(
        "test:BaseBrew".into(),
        mi2_data::HerbloreRecipe {
            id: "test:BaseBrew".into(),
            display_name: "Base Brew".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: Some("test:GroupA".into()),
            potency: None,
            potion_class: None,
            base_experience: 10.0,
            base_preparing_interval: 1000.0,
            base_heating_interval: 1000.0,
            base_stirring_interval: 1000.0,
            base_bottling_interval: 1000.0,
            ingredients: mi2_data::CostBundle::default(),
            products: vec![mi2_data::ChanceItemQty {
                item_id: "test:PotA".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.herblore_recipes.insert(
        "test:NextBrew".into(),
        mi2_data::HerbloreRecipe {
            id: "test:NextBrew".into(),
            display_name: "Next Brew".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: Some("test:GroupB".into()),
            potency: None,
            potion_class: None,
            base_experience: 10.0,
            base_preparing_interval: 1000.0,
            base_heating_interval: 1000.0,
            base_stirring_interval: 1000.0,
            base_bottling_interval: 1000.0,
            ingredients: mi2_data::CostBundle::default(),
            products: vec![mi2_data::ChanceItemQty {
                item_id: "test:PotB".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![mi2_data::requirements::Requirement {
                kind: mi2_data::requirements::RequirementKind::ItemStatistic {
                    statistic_id: training::brews::STAT.into(),
                    item_id: "test:PotA".into(),
                    value: 5.0,
                },
                is_or: false,
            }],
            display_requirements: vec![],
        },
    );
    let profile = PlayerProfile::default();
    let mut base_inputs = supplies::Inputs::default();
    base_inputs.per_hour.insert("test:MissingHerb".into(), 10.0);
    let base_rates = vec![ActivityRate {
        target: ChainTarget::SkillAction(SkillActionTarget::Herblore {
            recipe_id: "test:BaseBrew".into(),
        }),
        target_id: "test:BaseBrew".into(),
        display_name: "Base Brew".into(),
        potion_group: Some("test:GroupA".into()),
        actions_per_hr: 10.0,
        outputs_per_hr: 10.0,
        items_per_hr: BTreeMap::from([("test:PotA".into(), 10.0)]),
        is_safe_combat: true,
        inputs: base_inputs,
        ..Default::default()
    }];
    let next_rates = std::sync::Arc::new(vec![ActivityRate {
        target: ChainTarget::SkillAction(SkillActionTarget::Herblore {
            recipe_id: "test:NextBrew".into(),
        }),
        target_id: "test:NextBrew".into(),
        display_name: "Next Brew".into(),
        potion_group: Some("test:GroupB".into()),
        actions_per_hr: 10.0,
        outputs_per_hr: 10.0,
        items_per_hr: BTreeMap::from([("test:PotB".into(), 10.0)]),
        is_safe_combat: true,
        ..Default::default()
    }]);
    let stage = training::brews::Stage::new(&catalog, &profile, |_| {
        Ok(std::sync::Arc::clone(&next_rates))
    })
    .expect("stage");
    let task = MasteryGuildTask {
        id: "test:BrewB".into(),
        skill_id: Some("MelvorBase:Herblore".into()),
        category: "test".into(),
        custom_description: None,
        goal: Some(json!({
            "Type": "MelvorBase:HerbloreBrewPotionGroup",
            "Data": { "PotionGroup": "test:GroupB", "MaxProgress": 5 }
        })),
        condition_goal: None,
        has_trigger_goal: false,
        linked_task: None,
    };
    let token = SimJobToken::new();
    let mut prices = supplies::Estimator::new(&catalog, &profile, true, None, &token);
    let err = stage
        .quote(&catalog, &profile, &task, 5.0, &base_rates, &mut prices)
        .expect("quote option")
        .err()
        .expect("unfunded Leg 1 must fail");
    assert!(
        err.contains("Mystic Herb"),
        "Unfunded Leg 1 must preserve its missing ingredient diagnostic (got: {err})"
    );
}

#[test]
fn r09_f4_baseline_with_equipped_potion_cannot_beat_no_potion_via_gp_tiebreak() {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
    let catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    profile.skill_loadouts.insert(
        "MelvorBase:Woodcutting".into(),
        SkillLoadout {
            potion: Some(ConsumableSlotConfig::new(
                "test:LootPot",
                DepletionMode::Deplete,
            )),
            ..Default::default()
        },
    );
    let task = MasteryGuildTask {
        id: "test:CutLogs".into(),
        skill_id: Some("MelvorBase:Woodcutting".into()),
        category: "test".into(),
        custom_description: None,
        goal: Some(json!({
            "Type": "MelvorBase:WoodcuttingCutTree",
            "Data": {}
        })),
        condition_goal: None,
        has_trigger_goal: false,
        linked_task: None,
    };
    let baseline = ActivityRate {
        target: ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
            recipe_id: "test:Tree".into(),
        }),
        target_id: "test:Tree".into(),
        display_name: "Tree".into(),
        actions_per_hr: 100.0,
        value_per_hr: 9_999.0,
        is_safe_combat: true,
        action_setup: None, // inherits profile's equipped LootPot!
        ..Default::default()
    };
    for no_pot_rate in [100.0, 100.2] {
        let no_pot = ActivityRate {
            display_name: "Tree · no potion".into(),
            actions_per_hr: no_pot_rate,
            value_per_hr: 10.0,
            action_setup: Some(SkillLoadout::default()),
            ..baseline.clone()
        };
        let rates = [baseline.clone(), no_pot];
        let token = SimJobToken::new();
        let mut prices = supplies::Estimator::new(&catalog, &profile, true, None, &token);
        let (_, best, _, _, _) = match_task_to_best_activity(
            &catalog,
            &profile,
            "MelvorBase:Woodcutting",
            &task,
            100.0,
            &rates,
            &mut prices,
        );
        assert!(
            best.expect("winner").action_setup.is_some(),
            "no-potion variant (rate={no_pot_rate}) must beat equipped-potion baseline (rate=100.0, high GP)"
        );
    }
}

#[test]
fn r09_f6_one_drop_rare_item_uses_bernoulli_miss_across_finite_and_overgrowth() {
    let catalog = GameCatalog::default();
    let task = MasteryGuildTask {
        id: "test:FindRare".into(),
        skill_id: Some("MelvorBase:Woodcutting".into()),
        category: "test".into(),
        custom_description: None,
        goal: None,
        condition_goal: Some(json!({
            "Type": "MelvorBase:ItemStatistic",
            "Data": {
                "Statistic": "MelvorBase:WoodcuttingItemGained",
                "Item": "test:RareGem",
                "Value": 1
            }
        })),
        has_trigger_goal: false,
        linked_task: None,
    };

    // Case A: finite_consumables speed boost (1h at 10 cuts/hr = 10 cuts + 18h at 5 cuts/hr = 90 cuts,
    // 1% drop chance/cut -> 1.0 expected drops total, exact miss = 0.99^100 ≈ 0.36603).
    let mk_drop_payouts = |actions_hr: f64, chance: f64| {
        let mut p = payout::Payouts::default();
        p.add_at_rate(
            "test:RareGem",
            Some(actions_hr),
            actions_hr * chance,
            1.0,
            0.0,
        );
        p
    };
    let seg0 = finite_consumables::Segment {
        hours: 1.0,
        is_safe: true,
        burn_per_hour: vec![("test:Pot".into(), 1.0)],
        reserved_for_later: Vec::new(),
        is_initial_charged: true,
        requires_prev_active: false,
        inputs: supplies::Inputs::default(),
        xp_per_hr: 100.0,
        journal_xp_per_hr: 0.0,
        actions_per_hr: 10.0,
        outputs_per_hr: 10.0,
        cooked_per_hr: None,
        catches_per_hr: 0.0,
        instant_or_skip_per_hr: 0.0,
        woodcutting_damage_per_hr: 0.0,
        preservation_per_hr: 0.0,
        preserved_per_hr: BTreeMap::new(),
        items_per_hr: BTreeMap::from([("test:RareGem".into(), 0.1)]),
        sacrificed_per_hr: Vec::new(),
        astrology_knowledge_per_hr: 0.0,
        astrology_events_per_hr: BTreeMap::new(),
        agility_technique_xp_per_hr: HashMap::new(),
        payouts: mk_drop_payouts(10.0, 0.01),
    };
    let seg1 = finite_consumables::Segment {
        hours: f64::INFINITY,
        burn_per_hour: Vec::new(),
        is_initial_charged: false,
        actions_per_hr: 5.0,
        outputs_per_hr: 5.0,
        items_per_hr: BTreeMap::from([("test:RareGem".into(), 0.05)]),
        payouts: mk_drop_payouts(5.0, 0.01),
        ..seg0.clone()
    };
    let mut act_fc = ActivityRate {
        target: ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
            recipe_id: "test:Tree".into(),
        }),
        target_id: "test:Tree".into(),
        actions_per_hr: 10.0,
        items_per_hr: BTreeMap::from([("test:RareGem".into(), 0.1)]),
        payouts: mk_drop_payouts(10.0, 0.01),
        ..Default::default()
    };
    act_fc.payouts.finite_consumables = Some(Box::new(finite_consumables::Projection {
        initial_stock: BTreeMap::from([("test:Pot".into(), 1.0)]),
        segments: vec![seg0, seg1],
        agility_course_table: None,
        agility_bonus_replay: None,
        astrology_replay: None,
    }));
    let mut prog_fc = HashMap::from([(task.id.as_str(), (0.0, 1.0, false))]);
    let mut prof = PlayerProfile::default();
    credit_incidental_task_progress(
        &catalog,
        &[&task],
        &HashSet::new(),
        &act_fc,
        19.0,
        100.0,
        &mut prog_fc,
        &mut prof,
        None,
        None,
        false,
        None,
    );
    let expected_fc = 1.0 - 0.99_f64.powf(100.0);
    let got_fc = prog_fc[task.id.as_str()].0;
    assert!(
        (got_fc - expected_fc).abs() < 1e-6 && got_fc < 0.7,
        "1-drop rare with finite_consumables must use exact Bernoulli survival ({expected_fc:.6}), NOT additive 1.0 (got {got_fc:.6})"
    );

    // Case B: Woodcutting overgrowth (1h at 2% chance/cut = 10 cuts + 8h at 1% chance/cut = 80 cuts ->
    // 1.0 expected drops total, exact miss = 0.98^10 * 0.99^80 ≈ 0.36522).
    let mut og_proj = overgrowth::Projection::from_probe(
        &PlayerProfile {
            woodcutting_overgrowth: BTreeMap::from([(
                "test:Tree".into(),
                BTreeMap::from([("eff".into(), 10)]),
            )]),
            ..Default::default()
        },
        &SkillActionTarget::Woodcutting {
            recipe_id: "test:Tree".into(),
        },
        &SkillTrialOutcome {
            actions_completed: 10,
            final_overgrowth: Some(BTreeMap::new()),
            ..Default::default()
        },
        1.0,
    )
    .expect("overgrowth proj");
    og_proj.extra.insert("test:RareGem".into(), 0.1);
    og_proj.charged_payouts = Some(Box::new(mk_drop_payouts(10.0, 0.02)));
    let mut act_og = ActivityRate {
        target: ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
            recipe_id: "test:Tree".into(),
        }),
        target_id: "test:Tree".into(),
        actions_per_hr: 10.0,
        items_per_hr: BTreeMap::from([("test:RareGem".into(), 0.1)]),
        payouts: mk_drop_payouts(10.0, 0.01),
        ..Default::default()
    };
    act_og.payouts.overgrowth = Some(og_proj);
    let mut prog_og = HashMap::from([(task.id.as_str(), (0.0, 1.0, false))]);
    credit_incidental_task_progress(
        &catalog,
        &[&task],
        &HashSet::new(),
        &act_og,
        9.0,
        90.0,
        &mut prog_og,
        &mut prof,
        None,
        None,
        false,
        None,
    );
    let expected_og = 1.0 - 0.98_f64.powf(10.0) * 0.99_f64.powf(80.0);
    let got_og = prog_og[task.id.as_str()].0;
    assert!(
        (got_og - expected_og).abs() < 1e-6 && got_og < 0.7,
        "1-drop rare with overgrowth must use exact Bernoulli survival ({expected_og:.6}), NOT additive 1.0 (got {got_og:.6})"
    );
}

#[test]
fn r09_f5_level_bridge_and_task_bill_use_blended_finite_actions_and_xp_per_input() {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
    // Synthetic Smithing skill: recipe `bar` needs 1 `ore`, yields 100 XP/action.
    // Level 1 -> Level 2 requires 83 XP -> 1 action; Level 1 -> Level 5 requires 388 XP -> 4 actions.
    // Equipped finite 1-charge speed + 50%-preservation potion (`pot`, qty=1):
    // - Charged seg: 0.01h (1 action, 100 actions/hr, 10000 XP/hr, 50 ore/hr = 0.5 ore).
    // - Tail seg: 10 actions/hr, 1000 XP/hr, 10 ore/hr = 1.0 ore/action.
    // Task1 requires Level 5 (unlocked via LevelBridge, since Task2 requires Lv 5!):
    // Actually we test `plan_mastery_rush` with a Lv 5-locked task so a LevelBridge runs Lv 1 -> Lv 5!
    let mut catalog = GameCatalog::default();
    let mk_item = |id: &str| mi2_data::Item {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        display_name_plural: None,
        description: None,
        bank_tags: vec![],
        sells_for: mi2_data::CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".into(),
            quantity: 1,
        },
        capabilities: mi2_data::ItemCapabilities::default(),
        ignore_completion: false,
    };
    catalog.items.insert("test:Ore".into(), mk_item("test:Ore"));
    catalog.items.insert("test:Bar".into(), mk_item("test:Bar"));
    let mut pot = mk_item("test:FastPot");
    pot.capabilities.toolbelt = Some(mi2_data::ToolbeltCapability {
        fits_in_slot: "MelvorBase:SmithingPotion".into(),
        requirements: vec![],
        bonuses: Some(mi2_data::ModifierBundle {
            component: vec![
                mi2_data::ComponentModifier {
                    stat: mi2_data::StatKey {
                        stats_type: "MelvorBase:ArtisanAction".into(),
                        name: "FlatInterval".into(),
                    },
                    value: -1500.0,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
                mi2_data::ComponentModifier {
                    stat: mi2_data::StatKey {
                        stats_type: "MelvorBase:ArtisanAction".into(),
                        name: "PreservationChance".into(),
                    },
                    value: 0.5,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                },
            ],
            ..Default::default()
        }),
        can_equip_quantity: true,
        consumes_on: vec![mi2_data::TypedData {
            kind: "MelvorBase:GlobalActionPerformed".into(),
            data: json!({"IsSubAction": false}),
        }],
    });
    catalog.items.insert("test:FastPot".into(), pot);
    let mk_smith = |id: &str, req_lv: u32| mi2_data::ArtisanRecipe {
        id: id.into(),
        skill_id: "MelvorBase:Smithing".into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        goal_categories: vec![],
        base_experience: 100.0,
        base_interval: 2000.0,
        steps: 1,
        ingredients: mi2_data::CostBundle {
            items: vec![mi2_data::ItemQty {
                item_id: "test:Ore".into(),
                quantity: 1,
            }],
            ..Default::default()
        },
        products: vec![mi2_data::ChanceItemQty {
            item_id: "test:Bar".into(),
            quantity: 1,
            chance: 1.0,
            is_collectable: false,
        }],
        requirements: if req_lv > 1 {
            vec![mi2_data::requirements::Requirement {
                kind: mi2_data::requirements::RequirementKind::Level {
                    skill_id: "MelvorBase:Smithing".into(),
                    level: req_lv,
                },
                is_or: false,
            }]
        } else {
            vec![]
        },
        display_requirements: vec![],
    };
    catalog
        .artisan_recipes
        .insert("test:Lv1Bar".into(), mk_smith("test:Lv1Bar", 1));
    catalog
        .artisan_recipes
        .insert("test:Lv5Bar".into(), mk_smith("test:Lv5Bar", 5));
    catalog.mastery_guild_categories.insert(
        "test:Cat".into(),
        mi2_data::MasteryGuildCategory {
            id: "test:Cat".into(),
            display_name: "Test".into(),
            icon: String::new(),
            base_points: 10,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.mastery_guild_ranks.insert(
        "test:Rank1".into(),
        mi2_data::MasteryGuildRank {
            id: "test:Rank1".into(),
            skill_id: Some("MelvorBase:Smithing".into()),
            display_name: "Rank 1".into(),
            point_percent_required: 1.0,
        },
    );
    catalog.mastery_guild_tasks.insert(
        "test:MakeLv5".into(),
        MasteryGuildTask {
            id: "test:MakeLv5".into(),
            skill_id: Some("MelvorBase:Smithing".into()),
            category: "test:Cat".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ArtisanCreateRecipe",
                "Data": { "Recipe": "test:Lv5Bar", "MaxProgress": 10 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Smithing", 1);
    profile.owned_pool.set_bank_quantity("test:Ore", 10_000);
    profile
        .owned_pool
        .set_consumable_quantity("test:FastPot", 1);
    profile.skill_loadouts.insert(
        "MelvorBase:Smithing".into(),
        SkillLoadout {
            potion: Some(ConsumableSlotConfig::new(
                "test:FastPot",
                DepletionMode::Deplete,
            )),
            ..Default::default()
        },
    );

    let report = plan_mastery_rush(
        &catalog,
        &MasteryRushRequest {
            profile,
            skill_id: "MelvorBase:Smithing".into(),
            target_rank_id: Some("test:Rank1".into()),
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .expect("plan mastery rush");

    let bridge = report
        .recommended_steps
        .iter()
        .find(|s| s.category_id == "LevelBridge")
        .expect("LevelBridge step");
    // Lv 1 -> Lv 5 needs 388 XP = 3.88 actions (at 100 XP/action), NOT ~14 actions from unblended charged rate!
    assert!(
        (bridge.supply_bill.actions - 3.88).abs() < 0.25,
        "LevelBridge bill.actions must use blended finite_consumables actions (~3.88), NOT unblended charged (~14); got {:.3}",
        bridge.supply_bill.actions
    );
    // Charged XP/hr is 720,000 (0.5s/action); tail XP/hr is 180,000 (2s/action).
    // Blended XP/hr over 1 fast + 2.88 slow actions is ~223k, strictly far below charged 720k.
    assert!(
        bridge.progress_per_hour < 350_000.0,
        "LevelBridge progress_per_hour must reflect blended XP/hr (~223k), NOT charged 720k (got {:.0})",
        bridge.progress_per_hour
    );
}

#[test]
fn r09_f7_hunting_batch_requires_self_sustain_potion_even_with_zero_procs() {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
    let mut catalog = GameCatalog::default();
    catalog.items.insert(
        "test:ZeroProcPot".into(),
        mi2_data::Item {
            id: "test:ZeroProcPot".into(),
            display_name: "Zero Proc Hunt Potion".into(),
            icon: String::new(),
            display_name_plural: None,
            description: None,
            bank_tags: vec![],
            sells_for: mi2_data::CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: mi2_data::ItemCapabilities {
                toolbelt: Some(mi2_data::ToolbeltCapability {
                    fits_in_slot: "MelvorBase:HuntingPotion".into(),
                    requirements: vec![],
                    bonuses: None,
                    can_equip_quantity: true,
                    consumes_on: vec![mi2_data::TypedData {
                        kind: "MelvorBase:GlobalActionPerformed".into(),
                        data: json!({"IsSubAction": false, "Chance": 0.0}),
                    }],
                }),
                ..Default::default()
            },
            ignore_completion: false,
        },
    );
    catalog.hunting_animals.insert(
        "test:Rabbit".into(),
        mi2_data::HuntingAnimal {
            id: "test:Rabbit".into(),
            display_name: "Rabbit".into(),
            icon: String::new(),
            location: "test:Woods".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: None,
            base_experience: 10.0,
            log_to_journal: true,
            base_journal_tracking_experience: 1.0,
            base_journal_trapping_experience: 1.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.0,
            base_max_track_interval: 1000.0,
            base_min_trap_interval: 1000.0,
            base_max_trap_interval: 1000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: true,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let profile = PlayerProfile::default();
    let setup = SkillLoadout {
        trapless_enabled: true,
        potion: Some(ConsumableSlotConfig::new(
            "test:ZeroProcPot",
            DepletionMode::SelfSustain,
        )),
        ..Default::default()
    };
    let act = ActivityRate {
        target: ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: "test:Rabbit".into(),
        }),
        target_id: "test:Rabbit".into(),
        display_name: "Rabbit · Zero Proc Hunt Potion".into(),
        action_setup: Some(setup),
        is_safe_combat: true,
        ..Default::default()
    };
    let goal = json!({
        "Type": "MelvorBase:HuntingTrapAnimal",
        "Data": { "Animal": "test:Rabbit" }
    });
    let shared = std::sync::Arc::new(hunts::StageBatches::default());
    let mut batches = hunts::Batches::with_shared(&profile, &shared);
    let batch = batches
        .measure(&catalog, &act, &goal, 1.0, &SimJobToken::new())
        .expect("hunting batch");
    assert_eq!(
        batch.inputs.minimum.get("test:ZeroProcPot").copied(),
        Some(1),
        "Hunting batch with SelfSustain potion must require minimum 1 bottle even with 0 consumption procs"
    );
    assert!(
        batch.inputs.per_hour.contains_key("test:ZeroProcPot"),
        "Hunting batch inputs must list SelfSustain potion in per_hour so Estimator checks minimum"
    );
}
