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
