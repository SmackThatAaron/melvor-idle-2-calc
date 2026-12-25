use super::*;

#[path = "ingredients/lifetime.rs"]
mod lifetime;

const PLATE: &str = "MelvorBase:Plate";

#[test]
fn a_banked_slow_ingredient_changes_the_most_profitable_mine() {
    let mut c = smithing_fixture();
    let mine = c.mining_recipes.get_mut(ORE).unwrap();
    mine.base_interval = 60_000.;
    let mine = mine.clone();
    c.items.insert("Gem".into(), item("Gem"));
    c.items.insert("Fuel".into(), item("Fuel"));
    for (id, minutes, gp) in [("Balanced", 2, 50), ("Slow", 10, 100)] {
        let mut extra = mine.clone();
        extra.id = id.into();
        extra.base_interval = minutes as f64 * 60_000.;
        extra.random_products_per_hit = vec![ChanceItemQty {
            item_id: "Gem".into(),
            quantity: gp,
            chance: 1.,
            is_collectable: false,
        }];
        c.mining_recipes.insert(id.into(), extra);
    }
    let mut fuel = mine;
    fuel.id = "Fuel".into();
    fuel.product = item_qty("Fuel");
    fuel.base_interval = 6_000_000.;
    c.mining_recipes.insert(fuel.id.clone(), fuel);
    c.artisan_recipes
        .get_mut(BAR)
        .unwrap()
        .ingredients
        .items
        .push(item_qty("Fuel"));
    c.acquisition_index = AcquisitionIndex::build(&c);
    let p = PlayerProfile::default();
    let runner = SimRunner::new(Arc::new(c), p.clone());
    let mut req = ChainRequest::new(
        p,
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: SMITHING.into(),
            recipe_id: BAR.into(),
            alternative_reward_mode_id: None,
        }),
    );
    req.mode = CalcMode::TargetQuantity(10);
    req.use_bank_for_submaterials = true;
    req.stage1_trials = 8;
    req.stage2_trials = 16;
    req.objective = ObjectiveMetric::TrueNetGpPerHr;
    for (bank, winner, rate) in [(0, "Slow", 101. * 60. / 111.), (10, "Balanced", 1000.)] {
        req.profile
            .owned_pool
            .bank_quantities
            .insert("Fuel".into(), bank);
        let r = runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .unwrap();
        let ore = r.root.children.iter().find(|n| n.item_id == ORE).unwrap();
        assert_eq!(
            ore.source_id,
            format!("gather:MelvorBase:Mining:{winner}"),
            "fuel {bank}"
        );
        assert!(
            (r.true_net_gp_per_hr - rate).abs() < 1e-6,
            "{} vs {rate}",
            r.true_net_gp_per_hr
        );
    }
}

#[test]
fn money_values_the_other_mining_output_only_when_selling_it() {
    // A one-minute mine provides ore. A two-minute mine produces a gem
    // worth 50 GP and an ore. Either order then smelts for one minute.
    let mut c = smithing_fixture();
    let mut gem = item("Gem");
    gem.sells_for.quantity = 50;
    c.items.insert(gem.id.clone(), gem);
    let fast = c.mining_recipes.get_mut(ORE).unwrap();
    fast.base_interval = 60_000.;
    let mut rich = fast.clone();
    rich.id = "GemMine".into();
    rich.base_interval = 120_000.;
    rich.product = item_qty("Gem");
    rich.random_products_per_hit = vec![ChanceItemQty {
        item_id: ORE.into(),
        quantity: 1,
        chance: 1.,
        is_collectable: false,
    }];
    c.mining_recipes.insert(rich.id.clone(), rich);
    c.acquisition_index = AcquisitionIndex::build(&c);
    let p = PlayerProfile::default();
    let runner = SimRunner::new(Arc::new(c), p.clone());
    let mut req = ChainRequest::new(
        p,
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: SMITHING.into(),
            recipe_id: BAR.into(),
            alternative_reward_mode_id: None,
        }),
    );
    req.mode = CalcMode::TargetQuantity(10);
    req.stage1_trials = 4;
    req.stage2_trials = 4;
    req.objective = ObjectiveMetric::TrueNetGpPerHr;
    let check = |q: &ChainRequest, mine: &str, rate: f64| {
        let r = runner
            .run_chain_two_stage(q, &SimJobToken::new(), |_| {})
            .unwrap();
        assert_eq!(
            r.root.children[0].source_id,
            format!("gather:MelvorBase:Mining:{mine}")
        );
        assert!(
            (r.true_net_gp_per_hr - rate).abs() < 1e-6,
            "{}",
            r.true_net_gp_per_hr
        );
    };
    check(&req, "GemMine", 1020.);
    req.keep_byproducts.insert("Gem".into());
    check(&req, ORE, 30.);
    req.keep_byproducts.clear();
    req.profile.keep_items.insert("Gem".into());
    check(&req, ORE, 30.);
    req.node_overrides
        .entry("Gem".into())
        .or_default()
        .keep_byproduct = Some(false);
    check(&req, "GemMine", 1020.);

    // An expensive bar favors the faster mine when sold. Keeping the
    // bar makes the extra gem the only source of revenue.
    let mut c = runner.catalog().as_ref().clone();
    c.items.get_mut(BAR).unwrap().sells_for.quantity = 1_000;
    let richer = SimRunner::new(Arc::new(c), req.profile.clone());
    let sell = richer
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert!((sell.true_net_gp_per_hr - 30_000.).abs() < 1e-6);
    req.keep_byproducts.insert(BAR.into());
    let keep = richer
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(
        keep.root.children[0].source_id,
        "gather:MelvorBase:Mining:GemMine"
    );
    assert!((keep.true_net_gp_per_hr - 1000.).abs() < 1e-6);
}

#[test]
fn marginal_prices_settle_before_committing_to_a_supplier() {
    // Each mine pays a smaller bonus, but each successive complete order
    // earns more per second until the last (fastest) mine. At a zero time
    // price the first mine wins. Pricing time at that order's hourly rate
    // promotes the next mine, and so on. Three updates stop at 20/second.
    let mut c = smithing_fixture();
    c.artisan_recipes.get_mut(BAR).unwrap().base_interval = 1_000.;
    let base = c.mining_recipes.remove(ORE).unwrap();
    c.items.insert("Gem".into(), item("Gem"));
    for (seconds, rate) in [(1280, 5), (320, 10), (80, 15), (20, 20), (4, 25), (1, 8)] {
        let mut mine = base.clone();
        mine.id = format!("Mine{seconds}");
        mine.base_interval = seconds as f64 * 1_000.;
        // The finished bar already contributes one GP and ten XP.
        let bonus = (seconds + 1) * rate;
        mine.base_experience = (bonus - 10) as f64;
        mine.random_products_per_hit = vec![ChanceItemQty {
            item_id: "Gem".into(),
            quantity: bonus - 1,
            chance: 1.,
            is_collectable: false,
        }];
        c.mining_recipes.insert(mine.id.clone(), mine);
    }
    c.acquisition_index = AcquisitionIndex::build(&c);
    let p = PlayerProfile::default();
    let runner = SimRunner::new(Arc::new(c), p.clone());
    let mut req = ChainRequest::new(
        p,
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: SMITHING.into(),
            recipe_id: BAR.into(),
            alternative_reward_mode_id: None,
        }),
    );
    req.mode = CalcMode::TargetQuantity(1);
    req.stage1_trials = 4;
    req.stage2_trials = 4;
    for objective in [
        ObjectiveMetric::TrueNetGpPerHr,
        ObjectiveMetric::TotalXpPerHr,
    ] {
        req.objective = objective;
        let report = runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .unwrap();
        assert_eq!(
            report.root.children[0].source_id, "gather:MelvorBase:Mining:Mine4",
            "{objective:?}"
        );
        assert!((report.true_net_gp_per_hr - 90_000.).abs() < 1e-6);
        assert!((report.total_combined_xp_per_hr - 90_000.).abs() < 1e-6);
    }
}

#[test]
fn combined_xp_prices_ingredient_time_at_the_combined_rate() {
    // Smelting takes one minute and gives 10 Smithing XP. The faster
    // mine takes one minute and gives 50 Mining XP. The other takes nine.
    for (mining_xp, expected) in [(100., 1800.), (390., 2400.)] {
        let mut c = smithing_fixture();
        let fast = c.mining_recipes.get_mut(ORE).unwrap();
        fast.base_interval = 60_000.;
        fast.base_experience = 50.;
        let mut slow = fast.clone();
        slow.id = "SlowMine".into();
        slow.base_interval = 540_000.;
        slow.base_experience = mining_xp;
        c.mining_recipes.insert(slow.id.clone(), slow);
        c.acquisition_index = AcquisitionIndex::build(&c);
        let profile = PlayerProfile::default();
        let runner = SimRunner::new(Arc::new(c), profile.clone());
        let mut req = ChainRequest::new(
            profile,
            ChainTarget::SkillAction(SkillActionTarget::Artisan {
                skill_id: SMITHING.into(),
                recipe_id: BAR.into(),
                alternative_reward_mode_id: None,
            }),
        );
        req.mode = CalcMode::TargetQuantity(1);
        req.stage1_trials = 4;
        req.stage2_trials = 4;
        for (objective, combined) in [
            (ObjectiveMetric::EffectiveTargetXpPerHr, 1800.),
            (ObjectiveMetric::TotalXpPerHr, expected),
        ] {
            req.objective = objective;
            let report = runner
                .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
                .unwrap();
            let rate = report.total_combined_xp_per_hr;
            assert!(
                (rate - combined).abs() < 1e-6,
                "{objective:?} {mining_xp} gave {rate}"
            );
        }
    }
}

fn plate(catalog: &mut GameCatalog) {
    let mut product = item(PLATE);
    product.sells_for.quantity = 20;
    catalog.items.insert(PLATE.into(), product);
    let mut recipe = catalog.artisan_recipes[BAR].clone();
    recipe.id = PLATE.into();
    recipe.display_name = "Forge plate".into();
    recipe.ingredients.items = vec![item_qty(BAR)];
    recipe.products[0].item_id = PLATE.into();
    catalog.artisan_recipes.insert(PLATE.into(), recipe);
    catalog.acquisition_index = AcquisitionIndex::build(catalog);
}

fn quote(runner: &SimRunner, p: &PlayerProfile, bank: bool) -> SkillRankingRow {
    runner
        .rank_skill_methods_with_config(
            p,
            Some(SMITHING),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                trials: 8,
                use_bank_stock: bank,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 1.,
                ..Default::default()
            },
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap()
        .into_iter()
        .find(|r| r.target_id == PLATE)
        .unwrap()
}

#[test]
fn money_guide_prices_smelting_even_if_there_is_no_finished_bar() {
    let mut c = smithing_fixture();
    plate(&mut c);
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(ORE, 12);
    let runner = SimRunner::new(Arc::new(c), p.clone());
    let row = quote(&runner, &p, true);
    assert!(row.uses_bank_stock);
    assert_eq!(row.bank_limited_actions, Some(12));
    assert_eq!(
        row.calculator_settings.unwrap().mode,
        CalcMode::TargetQuantity(12)
    );
    assert!((row.active_hours * 60. - 24.).abs() < 1e-7);
    assert!((row.true_net_gp_per_hr - 570.).abs() < 1e-7);
    let farm = quote(&runner, &p, false);
    assert!(!farm.is_endless && !farm.uses_bank_stock && farm.sustainable_hours.is_none());
    assert!(farm.true_net_gp_per_hr < row.true_net_gp_per_hr);
}

#[test]
fn a_single_bar_does_not_hide_the_cost_of_smelting_the_rest() {
    let mut c = smithing_fixture();
    plate(&mut c);
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(ORE, 12);
    p.owned_pool.set_bank_quantity(BAR, 1);
    let runner = SimRunner::new(Arc::new(c), p.clone());
    let row = quote(&runner, &p, true);
    let settings = row.calculator_settings.unwrap();
    assert_eq!(settings.mode, CalcMode::TargetQuantity(13));
    assert_eq!(row.bank_limited_actions, Some(13));
    assert!((row.sustainable_hours.unwrap() * 60. - 25.).abs() < 1e-7);
    assert!((row.true_net_gp_per_hr - 13. * 19. * 60. / 25.).abs() < 1e-7);
    let mut req = ChainRequest::new(p, row.target);
    req.mode = settings.mode;
    req.objective = settings.objective;
    req.denominator = settings.denominator;
    req.progression_mode = Some(settings.progression_mode);
    req.fund_gp = settings.fund_gp;
    req.afk_schedule = Some(settings.afk_schedule);
    req.stage1_trials = 8;
    req.stage2_trials = 8;
    let rep = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(rep.output_quantity, 13.);
    assert_eq!(rep.root.children[0].qty_from_bank, 1.);
    assert_eq!(rep.root.children[0].actions_completed, 12.);
    assert_eq!(rep.root.children[0].children[0].qty_from_bank, 12.);
    assert_eq!(rep.true_net_gp_per_hr, row.true_net_gp_per_hr);
}

#[test]
fn representative_sample_and_stock_lifetime_are_separate() {
    let mut c = smithing_fixture();
    plate(&mut c);
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(ORE, 600);
    let runner = SimRunner::new(Arc::new(c), p.clone());
    for bars in [0, 1, 7] {
        p.owned_pool.set_bank_quantity(BAR, bars);
        let row = quote(&runner, &p, true);
        assert_eq!(
            row.calculator_settings.unwrap().mode,
            CalcMode::TargetQuantity(500)
        );
        assert_eq!(row.bank_limited_actions, Some(600 + bars));
        assert!((row.active_hours * 60. - (1000 - bars) as f64).abs() < 1e-7);
    }
}

#[test]
fn tiered_bank_estimate_cannot_allocate_the_same_ore_to_plates_and_bars() {
    let mut c = smithing_fixture();
    c.mining_recipes.clear();
    plate(&mut c);
    c.artisan_recipes
        .get_mut(PLATE)
        .unwrap()
        .ingredients
        .items
        .push(item_qty(ORE));
    c.acquisition_index = AcquisitionIndex::build(&c);
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(ORE, 12);
    let runner = SimRunner::new(Arc::new(c), p.clone());
    let row = quote(&runner, &p, true);
    assert_eq!(
        row.calculator_settings.unwrap().mode,
        CalcMode::TargetQuantity(6)
    );
    assert_eq!(row.bank_limited_actions, Some(6));
    assert!((row.active_hours * 60. - 12.).abs() < 1e-7);
    assert!((row.true_net_gp_per_hr - 540.).abs() < 1e-7);
}

#[test]
fn a_shared_shortage_can_be_mined_before_the_first_smelting_action() {
    let mut c = smithing_fixture();
    plate(&mut c);
    c.artisan_recipes
        .get_mut(PLATE)
        .unwrap()
        .ingredients
        .items
        .push(item_qty(ORE));
    c.acquisition_index = AcquisitionIndex::build(&c);
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(ORE, 1);
    let runner = SimRunner::new(Arc::new(c), p.clone());
    let row = quote(&runner, &p, true);
    // One of two ore supplied from bank. Mine the other for six minutes,
    // then spend a minute smelting and a minute forging.
    assert_eq!(
        row.calculator_settings.unwrap().mode,
        CalcMode::TargetQuantity(1)
    );
    assert!(row.uses_bank_stock);
    assert_eq!(row.bank_limited_actions, Some(1));
    assert!((row.active_hours * 60. - 8.).abs() < 1e-7);
    assert!((row.true_net_gp_per_hr - 142.5).abs() < 1e-7);
}

fn plate_with_fast_bars() -> GameCatalog {
    let mut c = smithing_fixture();
    plate(&mut c);
    // An automatic replenishment route can also gather finished bars. It
    // cannot claim 400 more bank-funded crafts by leaving the ore unused.
    let mut bars = c.mining_recipes[ORE].clone();
    bars.id = "GatherBars".into();
    bars.display_name = "Gather bars".into();
    bars.base_interval = 1_000.;
    bars.product = item_qty(BAR);
    c.mining_recipes.insert(bars.id.clone(), bars);
    c.acquisition_index = AcquisitionIndex::build(&c);
    c
}

#[test]
fn xp_order_prices_only_missing_ore_for_the_selected_batch() {
    // A finished bar takes 2 minutes to gather. Smelting it gives 10
    // extra Smithing XP in one minute, plus six minutes per missing ore.
    let mut c = plate_with_fast_bars();
    c.mining_recipes
        .get_mut("GatherBars")
        .unwrap()
        .base_interval = 120_000.;
    c.acquisition_index = AcquisitionIndex::build(&c);
    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());
    for ore in [0, 5, 4] {
        let mut p = PlayerProfile::default();
        p.owned_pool.set_bank_quantity(ORE, ore);
        let mut req = ChainRequest::new(
            p,
            ChainTarget::SkillAction(SkillActionTarget::Artisan {
                skill_id: SMITHING.into(),
                recipe_id: PLATE.into(),
                alternative_reward_mode_id: None,
            }),
        );
        req.mode = CalcMode::TargetQuantity(5);
        req.stage1_trials = 4;
        req.stage2_trials = 4;
        req.use_bank_for_submaterials = true;
        for objective in [
            ObjectiveMetric::EffectiveTargetXpPerHr,
            ObjectiveMetric::TotalXpPerHr,
        ] {
            req.objective = objective;
            let report = runner
                .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
                .unwrap();
            let rate = report.effective_target_xp_per_hr;
            let floor = match ore {
                5 => 600.,
                4 => 375.,
                _ => 200.,
            };
            assert!(rate + 1e-6 >= floor, "{objective:?} {ore} ore gave {rate}");
            assert_eq!(report.goal_completed_trials, Some(4));
        }
    }
}

#[test]
fn gathering_finished_bars_cannot_run_out_of_unused_ore() {
    let c = plate_with_fast_bars();
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(ORE, 400);
    let runner = SimRunner::new(Arc::new(c), p.clone());
    let row = quote(&runner, &p, true);
    assert!(
        row.chain_steps
            .iter()
            .any(|step| step.target_id == "GatherBars")
    );
    assert!(!row.uses_bank_stock);
    assert!(!row.is_endless);
    assert!(row.bank_limited_actions.is_none());
    assert!(row.sustainable_hours.is_none());
}

#[test]
fn lifetime_counts_smelting_when_the_extra_capacity_came_from_ore() {
    let c = plate_with_fast_bars();
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(BAR, 600);
    p.owned_pool.set_bank_quantity(ORE, 400);
    let runner = SimRunner::new(Arc::new(c), p.clone());
    let row = quote(&runner, &p, true);
    assert_eq!(row.bank_limited_actions, Some(1000));
    assert!((row.active_hours * 60. - 500.).abs() < 1e-7);
    assert!(
        (row.sustainable_hours.unwrap() * 60. - 1400.).abs() < 1e-7,
        "{:?}",
        row.sustainable_hours
    );
    assert!((row.bank_target_xp.unwrap() - 14_000.).abs() < 1e-7);
    assert!(row.stock_warning.is_none());
    let larger = row.stock_estimate.unwrap();
    assert_eq!(larger.output_quantity, 1_000.);
    assert!((larger.quoted_elapsed_hours * 60. - 500.).abs() < 1e-7);
    assert!((larger.target_xp - 14_000.).abs() < 1e-7);
    assert_eq!(larger.actions, 1_000.);
    assert!((larger.elapsed_hours * 60. - 1400.).abs() < 1e-7);
    assert!((larger.net_gp_per_hr - 19_000. * 60. / 1400.).abs() < 1e-7);
    assert!(larger.suppliers.iter().any(|s| s.contains("Smelt bar")));
    assert!((row.true_net_gp_per_hr - 1140.).abs() < 1e-7);
}

#[test]
fn many_finished_bars_do_not_hide_raw_ore_after_the_preview() {
    let mut c = smithing_fixture();
    plate(&mut c);
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(BAR, 600);
    p.owned_pool.set_bank_quantity(ORE, 400);
    let runner = SimRunner::new(Arc::new(c), p.clone());
    let row = quote(&runner, &p, true);
    assert_eq!(
        row.calculator_settings.unwrap().mode,
        CalcMode::TargetQuantity(500)
    );
    assert_eq!(row.bank_limited_actions, Some(1000));
    // Ten Smithing XP for every plate and every freshly smelted bar.
    assert!(
        (row.bank_target_xp.unwrap() - 14000.).abs() < 1e-7,
        "bank xp {:?}, rate {}, hours {:?}",
        row.bank_target_xp,
        row.effective_target_xp_per_hr,
        row.sustainable_hours
    );
    assert!((row.sustainable_hours.unwrap() * 60. - 1400.).abs() < 1e-7);
}

#[test]
fn one_shared_ore_is_insufficient_when_there_is_no_mine() {
    let mut c = smithing_fixture();
    c.mining_recipes.clear();
    plate(&mut c);
    c.artisan_recipes
        .get_mut(PLATE)
        .unwrap()
        .ingredients
        .items
        .push(item_qty(ORE));
    c.acquisition_index = AcquisitionIndex::build(&c);
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(ORE, 1);
    let runner = SimRunner::new(Arc::new(c), p.clone());
    let row = quote(&runner, &p, true);
    assert_eq!(row.bank_limited_actions, Some(0));
    assert_eq!(row.sustainable_hours, Some(0.));
    assert_eq!(row.true_net_gp_per_hr, 0.);
    assert!(
        row.blocked_reason
            .as_deref()
            .is_some_and(|s| s.contains(ORE)),
        "{:?}",
        row.blocked_reason
    );
}

#[test]
fn buyable_ingredients_still_use_existing_stock_in_a_bank_first_quote() {
    use mi2_data::{ShopProvides, ShopPurchase};
    let mut c = smithing_fixture();
    plate(&mut c);
    c.artisan_recipes.remove(BAR);
    c.shop_purchases.insert(
        "Shop".into(),
        ShopPurchase {
            id: "Shop".into(),
            display_name: "Buy a bar".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: vec![item_qty(BAR)],
                ..Default::default()
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 15,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(BAR, 3);
    let runner = SimRunner::new(Arc::new(c), p.clone());
    let row = quote(&runner, &p, true);
    // Each owned bar has a one GP sale value. Buying more costs 15 GP.
    assert_eq!(
        row.calculator_settings.unwrap().mode,
        CalcMode::TargetQuantity(3)
    );
    assert_eq!(row.bank_limited_actions, Some(3));
    assert!((row.true_net_gp_per_hr - 1140.).abs() < 1e-7);
    let renew = quote(&runner, &p, false);
    assert!((renew.true_net_gp_per_hr - 300.).abs() < 1e-7);
}

#[test]
fn a_zero_input_budget_still_quotes_one_action_and_identifies_the_material() {
    let catalog = stock_only_smithing_fixture();
    let p = PlayerProfile::default();
    let runner = SimRunner::new(Arc::new(catalog), p.clone());
    let row = rank(&runner, &p, true, false);
    assert_eq!(row.bank_limited_actions, Some(0));
    assert!(!row.uses_bank_stock);
    assert_eq!(
        row.calculator_settings.unwrap().mode,
        CalcMode::TargetQuantity(1)
    );
    assert!(
        row.blocked_reason
            .as_deref()
            .is_some_and(|s| s.contains(ORE)),
        "{:?}",
        row.blocked_reason
    );
}

#[test]
fn a_break_even_method_is_still_available() {
    let c = stock_only_smithing_fixture();
    let n = c.artisan_recipes[BAR].ingredients.items[0].quantity;
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(ORE, n as u64);
    let runner = SimRunner::new(Arc::new(c), p.clone());
    let row = rank(&runner, &p, true, false);
    assert!(row.effective_target_xp_per_hr > 0.);
    assert_eq!(row.true_net_gp_per_hr, 0.);
    assert_eq!(row.blocked_reason, None);
}

#[test]
fn larger_plate_order_replaces_unsafe_automatic_coal_but_respects_a_pin() {
    assert_larger_plate_order_checks_coal_survival(600, 400, 1900.);
}

#[test]
fn larger_plate_order_checks_coal_survival_with_all_bars_banked() {
    assert_larger_plate_order_checks_coal_survival(1000, 0, 1500.);
}

fn assert_larger_plate_order_checks_coal_survival(bars: u64, ore: u64, elapsed_minutes: f64) {
    use mi2_data::{ThievingRecipe, WeightedItemDrop};

    const COAL: &str = "MelvorBase:Coal";
    let mut catalog = smithing_fixture();
    plate(&mut catalog);
    catalog.items.insert(COAL.into(), item(COAL));
    catalog
        .artisan_recipes
        .get_mut(PLATE)
        .unwrap()
        .ingredients
        .items
        .push(item_qty(COAL));
    let mut mine = catalog.mining_recipes[ORE].clone();
    mine.id = "GatherCoal".into();
    mine.display_name = "Mine coal".into();
    mine.base_interval = 30_000.;
    mine.product = item_qty(COAL);
    catalog.mining_recipes.insert(mine.id.clone(), mine);
    // At eight coal per theft the quoted 500 plates are safe on these seeds,
    // but cumulative damage kills a thief during the 1,000-plate order.
    let source = ThievingRecipe {
        id: "MelvorBase:DeadlyTarget".into(),
        display_name: "Deadly Target".into(),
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
            item_id: COAL.into(),
            min_quantity: 8,
            max_quantity: 8,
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
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(BAR, bars);
    p.owned_pool.set_bank_quantity(ORE, ore);
    let runner = SimRunner::new(Arc::new(catalog), p.clone());
    let row = quote(&runner, &p, true);
    p.preferred_sources.insert(
        COAL.into(),
        "gather:MelvorBase:Thieving:MelvorBase:DeadlyTarget".into(),
    );
    let pinned = quote(&runner, &p, true);
    assert_eq!(pinned.bank_limited_actions, Some(500));
    assert!(pinned.death_probability > 0.);
    assert!(pinned.stock_estimate.is_none());
    let warning = pinned.stock_warning.unwrap();
    assert!(warning.contains("Showing only the quoted batch"));
    assert!(warning.contains("Deadly Target"));

    // Retrying the larger order must leave the fast preview intact.
    assert_eq!(
        row.calculator_settings.unwrap().mode,
        CalcMode::TargetQuantity(500)
    );
    assert_eq!(row.active_hours, pinned.active_hours);
    assert_eq!(
        row.bank_limited_actions,
        Some(1000),
        "{:?}",
        row.stock_warning
    );
    assert_eq!(row.death_probability, 0.);
    assert!(row.stock_warning.is_none());
    let larger = row.stock_estimate.unwrap();
    assert_eq!(larger.output_quantity, 1000.);
    assert!(larger.suppliers.iter().any(|s| s.contains("Mine coal")));
    assert!((larger.elapsed_hours * 60. - elapsed_minutes).abs() < 1e-7);
}

const FUEL: &str = "MelvorBase:Fuel";

fn fast_bars_and_fuel() -> GameCatalog {
    let mut c = plate_with_fast_bars();
    let mut coal = c.mining_recipes[ORE].clone();
    coal.id = "GatherFuel".into();
    coal.display_name = "Mine fuel".into();
    coal.product = item_qty(FUEL);
    c.items.insert(FUEL.into(), item(FUEL));
    c.mining_recipes.insert(coal.id.clone(), coal);
    c.artisan_recipes
        .get_mut(PLATE)
        .unwrap()
        .ingredients
        .items
        .push(item_qty(FUEL));
    c.acquisition_index = AcquisitionIndex::build(&c);
    c
}

#[test]
fn spare_ore_cannot_shorten_a_plate_order_using_banked_fuel_and_gathered_bars() {
    let runner = SimRunner::new(Arc::new(fast_bars_and_fuel()), PlayerProfile::default());
    for fuel in [7, 1000] {
        for ore in [0, 1, 6, 500, 601, 2_000] {
            let mut p = PlayerProfile::default();
            p.owned_pool.set_bank_quantity(ORE, ore);
            p.owned_pool.set_bank_quantity(FUEL, fuel);
            let row = quote(&runner, &p, true);
            assert!(
                row.chain_steps
                    .iter()
                    .any(|step| step.target_id == "GatherBars"),
                "{ore} ore, {fuel} fuel: {:?}",
                row.chain_steps
            );
            assert_eq!(
                row.calculator_settings.unwrap().mode,
                CalcMode::TargetQuantity(fuel.min(500)),
                "{ore} ore, {fuel} fuel"
            );
            assert_eq!(
                row.bank_limited_actions,
                Some(fuel),
                "{ore} ore, {fuel} fuel"
            );
            assert!((row.sustainable_hours.unwrap() * 3600. - fuel as f64 * 61.).abs() < 1e-6);
        }
    }
}

#[test]
fn when_smelting_is_chosen_count_the_paid_ore_even_with_other_banked_materials() {
    let mut c = fast_bars_and_fuel();
    c.mining_recipes.remove("GatherBars");
    c.acquisition_index = AcquisitionIndex::build(&c);
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(ORE, 17);
    p.owned_pool.set_bank_quantity(FUEL, 1_000);
    let runner = SimRunner::new(Arc::new(c), p.clone());
    let row = quote(&runner, &p, true);
    assert_eq!(
        row.calculator_settings.unwrap().mode,
        CalcMode::TargetQuantity(17)
    );
    assert_eq!(row.bank_limited_actions, Some(17));
    assert!((row.sustainable_hours.unwrap() * 60. - 34.).abs() < 1e-6);
}

#[test]
fn xp_estimate_delays_smelting_until_the_ready_bars_are_used() {
    let mut c = smithing_fixture();
    plate(&mut c);
    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());
    for (bars, ore) in [(600, 400), (250, 150), (25, 975), (500, 500)] {
        let mut p = PlayerProfile::default();
        p.owned_pool.set_bank_quantity(BAR, bars);
        p.owned_pool.set_bank_quantity(ORE, ore);
        let row = quote(&runner, &p, true);
        let ready = bars as f64;
        if bars == 500 {
            // Already measured at the end of the representative order.
            assert!(row.training_breaks.is_empty());
        } else {
            assert_eq!(
                row.training_breaks.len(),
                1,
                "{bars} ready, {ore} ore: {:?}",
                row.training_breaks
            );
            let point = &row.training_breaks[0];
            assert!((point.actions - ready).abs() < 1e-7);
            assert!((point.elapsed_hours * 60. - ready).abs() < 1e-7);
            assert!((point.target_xp - ready * 10.).abs() < 1e-7);
        }
        // Independent full XP goal. Every additional plate needs another
        // smelt. The table can reuse the same ingredients at every level.
        for extra in [0, 1, ore / 2, ore.min(175), ore] {
            let actions = ready + extra as f64;
            let minutes = actions + extra as f64;
            let mut req = ChainRequest::new(p.clone(), row.target.clone());
            req.mode = CalcMode::TargetXp {
                skill_id: Some(SMITHING.into()),
                xp_gain: minutes * 10.,
            };
            req.use_bank_for_submaterials = true;
            req.stage1_trials = 4;
            req.stage2_trials = 4;
            let report = runner
                .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
                .unwrap();
            assert_eq!(report.goal_completed_trials, Some(4));
            assert_eq!(report.root.actions_completed, actions);
            assert!((report.wall_clock_hours * 60. - minutes).abs() < 1e-7);
        }
    }
}

#[test]
fn upper_stage_stock_defers_both_smelting_and_ore_preparation() {
    let mut c = smithing_fixture();
    c.mining_recipes.clear();
    plate(&mut c);
    c.items.insert("rock".into(), item("rock"));
    let mut ore = c.artisan_recipes[BAR].clone();
    ore.id = ORE.into();
    ore.display_name = "Prepare ore".into();
    ore.ingredients.items = vec![item_qty("rock")];
    ore.products[0].item_id = ORE.into();
    c.artisan_recipes.insert(ORE.into(), ore);
    c.acquisition_index = AcquisitionIndex::build(&c);
    let mut p = PlayerProfile::default();
    for (item, n) in [(BAR, 20), (ORE, 30), ("rock", 50)] {
        p.owned_pool.set_bank_quantity(item, n);
    }
    let runner = SimRunner::new(Arc::new(c), p.clone());
    let row = quote(&runner, &p, true);
    assert_eq!(row.bank_limited_actions, Some(100));
    assert_eq!(row.training_breaks.len(), 2);
    for (point, actions, minutes) in [
        (&row.training_breaks[0], 20., 20.),
        (&row.training_breaks[1], 50., 80.),
    ] {
        assert!((point.actions - actions).abs() < 1e-6);
        assert!((point.elapsed_hours * 60. - minutes).abs() < 1e-6);
        assert!((point.target_xp - minutes * 10.).abs() < 1e-6);
    }
    assert!((row.active_hours * 60. - 230.).abs() < 1e-6);
    let mut req = ChainRequest::new(p, row.target);
    req.mode = CalcMode::TargetXp {
        skill_id: Some(SMITHING.into()),
        xp_gain: 1550.,
    };
    req.stage1_trials = 4;
    req.stage2_trials = 4;
    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(report.goal_completed_trials, Some(4));
    assert_eq!(report.root.actions_completed, 75.);
    assert!((report.wall_clock_hours * 60. - 155.).abs() < 1e-7);
}

#[path = "ingredients/boundaries.rs"]
mod boundaries;
