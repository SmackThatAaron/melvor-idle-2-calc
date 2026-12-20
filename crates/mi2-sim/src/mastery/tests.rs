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
    next.requirements[0].kind = RequirementKind::Level { skill_id: skill.into(), level: 2 };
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
    assert!((steps[0].supply_bill.actions - 1.).abs() < 1e-9, "{}", steps[0].supply_bill.actions);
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
