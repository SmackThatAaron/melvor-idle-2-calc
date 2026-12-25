use super::*;

const BAIT: &str = "MelvorBase:BoarBait";

#[test]
fn less_than_one_traps_wood_cannot_limit_renewable_hunting() {
    let (mut catalog, profile) = finite_traps();
    add_source(&mut catalog, "wood");
    catalog
        .artisan_recipes
        .get_mut("MelvorBase:MakeTrap")
        .unwrap()
        .ingredients
        .items[0]
        .quantity = 5;
    let row = rank(catalog, &profile, true);
    assert!(row.effective_target_xp_per_hr > 0.);
    assert_eq!(row.bank_limited_actions, None);
    assert_eq!(row.sustainable_hours, None);
    assert_eq!(row.stock_warning, None);
    assert!(!row.is_endless);
}

fn add_unfunded_bait_recipe(catalog: &mut GameCatalog) {
    let mut herb = catalog.items["wood"].clone();
    herb.id = "RareHerb".into();
    herb.display_name = "Rare Herb".into();
    let mut craft = catalog.artisan_recipes["MelvorBase:MakeTrap"].clone();
    craft.id = "MelvorBase:MakeBait".into();
    craft.display_name = "Make bait".into();
    craft.base_interval = 1_000.;
    craft.ingredients.items[0].item_id = herb.id.clone();
    craft.products[0].item_id = BAIT.into();
    catalog.items.insert(herb.id.clone(), herb);
    catalog.artisan_recipes.insert(craft.id.clone(), craft);
}

#[test]
fn an_unfunded_recipe_cannot_make_a_fatal_bait_order_safe() {
    let (mut catalog, mut profile) = dangerous_bait();
    add_unfunded_bait_recipe(&mut catalog);
    profile.owned_pool.set_bank_quantity("MelvorBase:Trap", 100);
    profile.owned_pool.set_bank_quantity(BAIT, 1);
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: "MelvorBase:Boar".into(),
        }),
    );
    req.mode = CalcMode::SteadyState;
    req.self_supply_quantity = true;
    req.use_bank_for_submaterials = true;
    req.stage1_trials = 4;
    req.stage2_trials = 4;
    let report = SimRunner::new(Arc::new(catalog.clone()), profile.clone())
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(report.death_probability, 1.);
    let row = rank(catalog, &profile, true);
    assert_eq!(row.death_probability, 1.);
    assert_eq!(row.effective_target_xp_per_hr, 0.);
    assert!(row.blocked_reason.unwrap().contains("Deadly Target"));
}

#[test]
fn an_unfunded_recipe_cannot_hide_fatal_bait_resupply_after_the_quote() {
    let (mut catalog, mut profile) = fatal_resupply();
    add_unfunded_bait_recipe(&mut catalog);
    add_source(&mut catalog, "wood");
    profile.owned_pool.set_bank_quantity("wood", 1_000);
    profile.owned_pool.set_bank_quantity("MelvorBase:Trap", 449);
    profile.owned_pool.set_bank_quantity(BAIT, 500);
    let row = rank(catalog.clone(), &profile, true);
    let quote = reopen(catalog, profile, &row);
    assert_eq!(quote.death_probability, 0.);
    assert!(quote.root.actions_completed > 0.);
    assert_eq!(row.death_probability, 1.);
    assert!(row.bank_limited_actions.unwrap() <= quote.root.actions_completed as u64);
    assert!(row.stock_warning.unwrap().contains("Deadly Target"));
}

#[test]
fn a_safer_supplier_has_to_make_at_least_one_extra_bait() {
    for (cost, stock) in [(1, 1), (1, 99), (1, 9_500), (2, 1)] {
        let (mut catalog, mut profile) = dangerous_bait();
        add_unfunded_bait_recipe(&mut catalog);
        catalog
            .artisan_recipes
            .get_mut("MelvorBase:MakeBait")
            .unwrap()
            .ingredients
            .items[0]
            .quantity = cost;
        profile.owned_pool.set_bank_quantity("RareHerb", stock);
        profile
            .owned_pool
            .set_bank_quantity("MelvorBase:Trap", 10_000);
        profile.owned_pool.set_bank_quantity(BAIT, 500);
        let row = rank(catalog, &profile, true);
        assert_eq!(row.bank_limited_actions, Some(500 + stock / cost as u64));
        if stock < cost as u64 {
            assert_eq!(row.death_probability, 1.);
            assert!(row.stock_warning.unwrap().contains("Deadly Target"));
        } else {
            assert_eq!(row.death_probability, 0.);
            assert_eq!(row.stock_warning, None);
        }
    }
}

#[test]
fn an_unaffordable_substitute_cannot_hide_danger_during_the_first_order() {
    let (mut catalog, mut profile) = dangerous_bait();
    add_unfunded_bait_recipe(&mut catalog);
    catalog
        .artisan_recipes
        .get_mut("MelvorBase:MakeBait")
        .unwrap()
        .ingredients
        .items[0]
        .quantity = 2;
    profile.owned_pool.set_bank_quantity("RareHerb", 1);
    profile.owned_pool.set_bank_quantity("MelvorBase:Trap", 100);
    profile.owned_pool.set_bank_quantity(BAIT, 1);
    let row = rank(catalog, &profile, true);
    assert_eq!(row.death_probability, 1.);
    assert!(row.blocked_reason.unwrap().contains("Deadly Target"));
}

#[test]
fn unstocked_ingredients_are_not_an_alternative_for_ten_thousand_traps() {
    for containers in [false, true] {
        let (mut catalog, mut profile) = dangerous_bait();
        if containers {
            let mut item = catalog.items["wood"].clone();
            item.id = "BaitBox".into();
            item.display_name = "Bait box".into();
            item.capabilities.openable = Some(mi2_data::OpenableCapability {
                always_drops: vec![ItemQty {
                    item_id: BAIT.into(),
                    quantity: 1,
                }],
                drop_table: vec![],
                requirements: vec![],
            });
            catalog.items.insert(item.id.clone(), item);
        } else {
            add_unfunded_bait_recipe(&mut catalog);
        }
        profile
            .owned_pool
            .set_bank_quantity("MelvorBase:Trap", 10_000);
        profile.owned_pool.set_bank_quantity(BAIT, 500);
        let row = rank(catalog, &profile, true);
        assert_eq!(row.death_probability, 1., "container {containers}");
        assert_eq!(row.bank_limited_actions, Some(500));
        assert!(row.stock_warning.unwrap().contains("Deadly Target"));
    }
}

#[test]
fn an_unaffordable_xp_probe_cannot_charge_a_sibling_thieving_death() {
    let (mut catalog, mut profile) = wood_and_cord();
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    for mode in [
        CalcMode::TargetXp {
            skill_id: Some("MelvorBase:Hunting".into()),
            xp_gain: 50.,
        },
        CalcMode::TargetLevel {
            skill_id: Some("MelvorBase:Hunting".into()),
            target_level: 2,
        },
    ] {
        for (wood, cord) in [(0, 0), (0, 1), (5, 5), (5, 6), (4, 5)] {
            profile.owned_pool.set_bank_quantity("wood", wood);
            profile.owned_pool.set_bank_quantity("cord", cord);
            let mut req = ChainRequest::new(
                profile.clone(),
                ChainTarget::SkillAction(SkillActionTarget::Hunting {
                    animal_id: "MelvorBase:Boar".into(),
                }),
            );
            req.mode = mode.clone();
            req.use_bank_for_submaterials = true;
            req.stage1_trials = 4;
            req.stage2_trials = 4;
            let report = SimRunner::new(Arc::new(catalog.clone()), profile.clone())
                .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
                .unwrap();
            let case = format!("{mode:?}, wood {wood}, cord {cord}");
            assert_eq!(report.goal_completed_trials, Some(0), "{case}");
            assert!(
                report
                    .warnings
                    .iter()
                    .any(|w| w.contains("fell short of the requested skill XP goal")),
                "{case}: {:?}",
                report.warnings
            );
            if wood == cord {
                assert_eq!(report.output_quantity, wood as f64, "{case}");
                assert_eq!(report.death_probability, 0., "{case}");
                assert!(!report.lethal_oneshot_warning, "{case}");
                let expected_seconds = wood as f64 * 7.;
                assert!(
                    (report.active_hours * 3600. - expected_seconds).abs() < 1e-6,
                    "{case}: active hours {}",
                    report.active_hours
                );
                assert!(
                    (report.wall_clock_hours * 3600. - expected_seconds).abs() < 1e-6,
                    "{case}: elapsed hours {}",
                    report.wall_clock_hours
                );
                assert!(report.warnings.iter().any(|w| w.contains("Cord")), "{case}");
            } else {
                assert_eq!(report.death_probability, 1., "{case}");
                assert!(report.active_hours > 0., "{case}");
            }
        }
    }
}

#[test]
fn hunting_duration_orders_stop_at_the_first_reachable_resupply_failure() {
    let (mut catalog, mut profile) = wood_and_cord();
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    for (seconds, wood, cord, output, died) in [
        (3600., 0, 0, 0., false),
        (3600., 0, 1, 0., true),
        (3600., 5, 5, 5., false),
        (3600., 5, 6, 5., true),
        (3600., 4, 5, 4., true),
        (0.5, 0, 1, 0., false),
        (35., 5, 6, 5., false),
        (35.5, 5, 6, 5., false),
        (36.5, 5, 6, 5., true),
    ] {
        for mode in [
            CalcMode::TargetDuration(seconds / 3600.),
            CalcMode::AfkSchedule,
        ] {
            profile.owned_pool.set_bank_quantity("wood", wood);
            profile.owned_pool.set_bank_quantity("cord", cord);
            let mut req = ChainRequest::new(
                profile.clone(),
                ChainTarget::SkillAction(SkillActionTarget::Hunting {
                    animal_id: "MelvorBase:Boar".into(),
                }),
            );
            req.mode = mode.clone();
            if matches!(mode, CalcMode::AfkSchedule) {
                req.afk_schedule = Some(mi2_data::profile::AfkSchedule::SingleWindow {
                    hours: seconds / 3600.,
                    offline_cap_hours: None,
                });
            }
            req.use_bank_for_submaterials = true;
            req.stage1_trials = 4;
            req.stage2_trials = 4;
            let report = SimRunner::new(Arc::new(catalog.clone()), profile.clone())
                .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
                .unwrap();
            let case = format!("{mode:?}, {seconds}s, wood {wood}, cord {cord}");
            assert_eq!(report.output_quantity, output, "{case}");
            assert_eq!(
                report.death_probability,
                if died { 1. } else { 0. },
                "{case}"
            );
            let active_seconds = output * 7. + if died { 1. } else { 0. };
            assert!(
                (report.active_hours * 3600. - active_seconds).abs() < 1e-6,
                "{case}"
            );
            let wall_seconds = match mode {
                CalcMode::AfkSchedule if output > 0. && died => 2. * seconds + 1.,
                CalcMode::AfkSchedule if output > 0. => seconds + output * 4.,
                _ => active_seconds,
            };
            assert!(
                (report.wall_clock_hours * 3600. - wall_seconds).abs() < 1e-6,
                "{case}: wall clock was {}s",
                report.wall_clock_hours * 3600.
            );
            assert_eq!(
                report
                    .xp_by_skill
                    .get("MelvorBase:Smithing")
                    .copied()
                    .unwrap_or(0.),
                output,
                "{case}"
            );
            assert_eq!(
                report.xp_by_skill.contains_key("MelvorBase:Hunting"),
                output > 0.,
                "{case}"
            );
        }
    }
}

#[test]
fn replacing_a_shared_deadly_supplier_preserves_the_wood_limit() {
    let (mut catalog, mut profile) = fatal_resupply();
    profile.owned_pool.set_bank_quantity("wood", 10_000);
    profile.owned_pool.set_bank_quantity(BAIT, 500);
    let thief = catalog
        .thieving_recipes
        .get_mut("MelvorBase:DeadlyTarget")
        .unwrap();
    thief.damage = 3;
    thief.perception = 3.;
    thief.base_experience = 0.;
    thief.common_drop_table.push(WeightedItemDrop {
        item_id: "wood".into(),
        ..thief.common_drop_table[0].clone()
    });
    for item in ["wood", BAIT] {
        add_source(&mut catalog, item);
        catalog
            .mining_recipes
            .get_mut(&format!("Gather{item}"))
            .unwrap()
            .base_interval = 30_000.;
    }
    let row = rank_by(catalog, &profile, true, ObjectiveMetric::FastestTime);
    assert_eq!(row.death_probability, 0.);
    assert_eq!(row.stock_warning, None);
    assert_eq!(row.bank_limited_actions, Some(10_000));
    let seconds = 10_000. * 7. + 9_500. * 30.;
    assert!((row.sustainable_hours.unwrap() * 3600. - seconds).abs() < 1e-6);
}
