use super::*;
use mi2_data::{ShopProvides, ShopPurchase, ThievingRecipe, WeightedItemDrop};

#[test]
fn a_partial_stack_does_not_force_an_unused_conversion_into_either_order() {
    let runner = SimRunner::new(Arc::new(fast_bars_and_fuel()), PlayerProfile::default());
    for ore in [6, 499, 500, 600, 2000] {
        let mut p = PlayerProfile::default();
        p.owned_pool.set_bank_quantity(BAR, 1);
        p.owned_pool.set_bank_quantity(ORE, ore);
        p.owned_pool.set_bank_quantity(FUEL, 1000);
        let row = quote(&runner, &p, true);
        assert_eq!(
            row.calculator_settings.unwrap().mode,
            CalcMode::TargetQuantity(500),
            "{ore}"
        );
        assert_eq!(row.bank_limited_actions, Some(1000), "{ore}");
        assert!((row.active_hours * 3600. - 30499.).abs() < 1e-6);
        assert!(
            (row.sustainable_hours.unwrap() * 3600. - 60999.).abs() < 1e-6,
            "{ore}"
        );
        assert!((row.bank_target_xp.unwrap() - 10000.).abs() < 1e-6);
        let longer = row.stock_estimate.unwrap();
        assert!(
            longer
                .suppliers
                .iter()
                .any(|name| name.contains("Gather bars"))
        );
        assert!(
            !longer
                .suppliers
                .iter()
                .any(|name| name.contains("Smelt bar"))
        );
    }
}

fn deadly_bars(mine: bool, shop: bool) -> GameCatalog {
    let mut catalog = smithing_fixture();
    plate(&mut catalog);
    if !mine {
        catalog.mining_recipes.clear();
    }
    let source = ThievingRecipe {
        id: "DeadlyBars".into(),
        display_name: "Deadly Bars".into(),
        icon: String::new(),
        category: "MelvorBase:Town".into(),
        recipe_type: None,
        base_experience: 0.0,
        base_interval: 1_000.0,
        stages: 1,
        damage: 3,
        perception: 3.0,
        base_currency_loot_chance: 0.0,
        currency_reward: None,
        base_common_loot_chance: 1.0,
        common_drop_table: vec![WeightedItemDrop {
            item_id: BAR.into(),
            min_quantity: 1,
            max_quantity: 1,
            weight: 1.0,
        }],
        base_rare_loot_chance: 0.0,
        rare_drop_table: Vec::new(),
        completion_drop_table: Vec::new(),
        heist_bonuses: Vec::new(),
        requirements: Vec::new(),
        access_requirements: Vec::new(),
        display_requirements: Vec::new(),
    };
    catalog.thieving_recipes.insert(source.id.clone(), source);

    if shop {
        catalog.items.insert(FUEL.into(), item(FUEL));
        catalog
            .artisan_recipes
            .get_mut(PLATE)
            .unwrap()
            .ingredients
            .items
            .push(item_qty(FUEL));
        catalog.shop_purchases.insert(
            "Shop".into(),
            ShopPurchase {
                id: "Shop".into(),
                display_name: "Buy fuel".into(),
                icon: String::new(),
                description: None,
                subcategory: String::new(),
                provides: ShopProvides {
                    items: vec![item_qty(FUEL)],
                    ..Default::default()
                },
                costs: CostBundle {
                    items: vec![],
                    currencies: vec![CurrencyQty {
                        currency_id: "MelvorBase:GoldPieces".into(),
                        quantity: 1,
                    }],
                },
                allow_bulk_purchase: true,
                default_buy_limit: 0,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    catalog
}

#[test]
fn a_faster_finished_item_shop_does_not_derail_a_supplier_retry() {
    let mut c = deadly_bars(true, true);
    plate(&mut c);
    let shop = c.shop_purchases.get_mut("Shop").unwrap();
    shop.display_name = "Buy plate".into();
    shop.provides.items = vec![item_qty(PLATE)];
    shop.costs.currencies[0].quantity = 2_000;
    c.acquisition_index = AcquisitionIndex::build(&c);
    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());
    let mut req = ChainRequest::new(
        PlayerProfile::default(),
        ChainTarget::Item {
            item_id: PLATE.into(),
        },
    );
    req.stage1_trials = 8;
    req.stage2_trials = 8;
    req.steady_state_hours = 24.;
    req.mode = CalcMode::TargetQuantity(500);
    let run = |q: &ChainRequest| {
        runner
            .run_chain_two_stage(q, &SimJobToken::new(), |_| {})
            .unwrap()
    };
    req.objective = ObjectiveMetric::FastestTime;
    assert_eq!(run(&req).root.source_id, "shop:Shop");
    req.objective = ObjectiveMetric::TrueNetGpPerHr;
    for mode in [CalcMode::TargetQuantity(500), CalcMode::SteadyState] {
        req.mode = mode;
        for preview in [false, true] {
            req.preview_locked = preview;
            let report = run(&req);
            assert_eq!(report.root.source_id, format!("recipe:{SMITHING}:{PLATE}"));
            assert_eq!(
                report.root.selection_reason,
                mi2_sim::chain::SourceSelectionReason::AutoOptimized
            );
            assert_eq!(
                report.death_probability, 0.,
                "{:?}, preview {preview}",
                req.mode
            );
            assert!(report.true_net_gp_per_hr > 0.);
            assert_eq!(
                report.root.children[0].source_id,
                format!("recipe:{SMITHING}:{BAR}")
            );
        }
    }
    req.node_overrides.entry(BAR.into()).or_default().source_id =
        Some("gather:MelvorBase:Thieving:DeadlyBars".into());
    assert!(run(&req).death_probability > 0.);
}

#[test]
fn a_short_unfunded_probe_never_certifies_theft_for_a_day() {
    for (mine, shop) in [(false, false), (false, true), (true, false)] {
        let mut p = PlayerProfile::default();
        if shop {
            p.owned_pool.set_currency("MelvorBase:GoldPieces", 10000);
        }
        let runner = SimRunner::new(Arc::new(deadly_bars(mine, shop)), p.clone());
        let rank = |profile: &PlayerProfile| {
            runner
                .rank_skill_methods_with_config(
                    profile,
                    Some(SMITHING),
                    ObjectiveMetric::TrueNetGpPerHr,
                    RankingSimOptions {
                        trials: 8,
                        use_bank_stock: true,
                        optimize_owned_gear: false,
                        include_craft_ups: false,
                        dynamic_leveling: false,
                        steady_state_hours: 24.,
                        ..Default::default()
                    },
                    &SimJobToken::new(),
                    |_| {},
                )
                .unwrap()
                .into_iter()
                .find(|row| row.target_id == PLATE)
                .unwrap()
        };
        let no_spare = rank(&p);
        assert_eq!(no_spare.death_probability, if mine { 0. } else { 1. });
        assert_eq!(
            no_spare.calculator_settings.as_ref().unwrap().mode,
            CalcMode::SteadyState
        );
        p.owned_pool.set_bank_quantity(ORE, 1);
        let spare = rank(&p);
        assert_eq!(
            spare.calculator_settings.as_ref().unwrap().mode,
            CalcMode::SteadyState,
            "mine={mine} shop={shop}"
        );
        assert_eq!(spare.death_probability, no_spare.death_probability);
        assert_eq!(spare.is_endless, no_spare.is_endless);
        assert_eq!(spare.blocked_reason, no_spare.blocked_reason);
        assert_eq!(
            spare.effective_target_xp_per_hr,
            no_spare.effective_target_xp_per_hr
        );
    }
}

#[test]
fn an_input_made_with_gathered_coal_still_spends_existing_oil_only_once() {
    let mut c = smithing_fixture();
    plate(&mut c);
    const OIL: &str = "Oil";
    const COAL: &str = "Coal";
    for id in [OIL, COAL, FUEL] {
        c.items.insert(id.into(), item(id));
    }
    for (id, ms) in [(OIL, 3600000.), (COAL, 60000.)] {
        let mut mine = c.mining_recipes[ORE].clone();
        mine.id = format!("Mine{id}");
        mine.display_name = format!("Mine {id}");
        mine.base_interval = ms;
        mine.product = item_qty(id);
        c.mining_recipes.insert(mine.id.clone(), mine);
    }
    let mut fuel = c.artisan_recipes[BAR].clone();
    fuel.id = "MakeFuel".into();
    fuel.display_name = "Make fuel".into();
    fuel.base_experience = 0.;
    fuel.ingredients.items = vec![item_qty(COAL), item_qty(OIL)];
    fuel.products[0].item_id = FUEL.into();
    c.artisan_recipes.insert(fuel.id.clone(), fuel);
    c.artisan_recipes
        .get_mut(PLATE)
        .unwrap()
        .ingredients
        .items
        .push(item_qty(FUEL));
    c.acquisition_index = AcquisitionIndex::build(&c);
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(BAR, 1000);
    let runner = SimRunner::new(Arc::new(c), p.clone());
    // Move the same shortage to either side of the visible 500-plate order.
    for oil in [450, 499, 500, 501, 700, 999] {
        p.owned_pool.set_bank_quantity(OIL, oil);
        let row = quote(&runner, &p, true);
        let first = 25. + 500u64.saturating_sub(oil) as f64;
        let expected = 50. + (1000 - oil) as f64;
        assert!(
            (row.active_hours - first).abs() < 1e-7,
            "{oil} oil, {} h",
            row.active_hours
        );
        assert_eq!(row.bank_limited_actions, Some(1000), "{oil} oil");
        assert!(
            (row.sustainable_hours.unwrap() - expected).abs() < 1e-7,
            "{oil} oil, {:?} h",
            row.sustainable_hours
        );
        let full = row.stock_estimate.unwrap();
        assert!((full.target_xp - 10000.).abs() < 1e-6);
        assert!((full.elapsed_hours - expected).abs() < 1e-7);
        if oil != 500 {
            assert_eq!(row.training_breaks.len(), 1);
            assert!((row.training_breaks[0].actions - oil as f64).abs() < 1e-7);
        }
    }
}

#[test]
fn a_locked_recipe_can_retry_deadly_suppliers_without_changing_its_unlock() {
    use mi2_data::requirements::{Requirement, RequirementKind};
    let mut c = deadly_bars(true, false);
    c.artisan_recipes
        .get_mut(PLATE)
        .unwrap()
        .requirements
        .push(Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: SMITHING.into(),
                level: 50,
            },
        });
    c.acquisition_index = AcquisitionIndex::build(&c);
    let mut p = PlayerProfile::default();
    let runner = SimRunner::new(Arc::new(c), p.clone());
    for objective in [
        ObjectiveMetric::EffectiveTargetXpPerHr,
        ObjectiveMetric::TrueNetGpPerHr,
        ObjectiveMetric::FastestTime,
    ] {
        let rank = |p: &PlayerProfile| {
            runner
                .rank_skill_methods_with_config(
                    p,
                    Some(SMITHING),
                    objective,
                    RankingSimOptions {
                        preview_locked: true,
                        use_bank_stock: false,
                        steady_state_hours: 24.,
                        optimize_owned_gear: false,
                        include_craft_ups: false,
                        dynamic_leveling: false,
                        trials: 8,
                        ..Default::default()
                    },
                    &SimJobToken::new(),
                    |_| {},
                )
                .unwrap()
                .into_iter()
                .find(|r| r.target_id == PLATE)
                .unwrap()
        };
        let row = rank(&p);
        assert!(!row.requirement_status.is_unlocked());
        assert!(row.calculator_settings.as_ref().unwrap().preview_locked);
        assert_eq!(
            row.death_probability, 0.,
            "{objective:?} {:?}",
            row.blocked_reason
        );
        assert!(row.chain_steps.iter().any(|s| s.target_id == ORE));
        assert!(row.effective_target_xp_per_hr > 0.);
        p.preferred_sources
            .insert(BAR.into(), "gather:MelvorBase:Thieving:DeadlyBars".into());
        let pinned = rank(&p);
        assert!(pinned.death_probability > 0.);
        assert!(
            pinned
                .blocked_reason
                .as_ref()
                .is_some_and(|s| s.contains("Deadly Bars"))
        );
        p.preferred_sources.remove(BAR);
    }
}
