use super::*;
use mi2_data::{Currency, CurrencyRange, ShopProvides, ShopPurchase, ThievingRecipe};

const GP: &str = "MelvorBase:GoldPieces";

fn fastest(runner: &SimRunner, p: &PlayerProfile) -> SkillRankingRow {
    runner
        .rank_skill_methods_with_config(
            p,
            Some(SMITHING),
            ObjectiveMetric::FastestTime,
            RankingSimOptions {
                trials: 8,
                use_bank_stock: true,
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

fn check(mut c: GameCatalog, p: PlayerProfile, ready: f64) {
    c.acquisition_index = AcquisitionIndex::build(&c);
    let runner = SimRunner::new(Arc::new(c), p.clone());
    let row = fastest(&runner, &p);
    assert_eq!(row.training_breaks.len(), 1, "{:?}", row.training_breaks);
    let point = &row.training_breaks[0];
    assert!(
        (point.actions - ready).abs() < 1e-7,
        "{:?}",
        row.training_breaks
    );
    assert!((point.elapsed_hours * 60. - ready).abs() < 1e-7);
    assert!((point.target_xp - ready * 10.).abs() < 1e-7);

    let mut req = ChainRequest::new(p, row.target);
    req.objective = ObjectiveMetric::FastestTime;
    req.mode = CalcMode::TargetXp {
        skill_id: Some(SMITHING.into()),
        xp_gain: ready * 10.,
    };
    req.use_bank_for_submaterials = true;
    req.stage1_trials = 4;
    req.stage2_trials = 4;
    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(report.goal_completed_trials, Some(4));
    assert_eq!(report.root.actions_completed, ready);
    assert!((report.wall_clock_hours - point.elapsed_hours).abs() < 1e-7);
}

#[test]
fn split_smelters_share_the_finished_bar_stack() {
    let mut c = smithing_fixture();
    plate(&mut c);
    c.mining_recipes.get_mut(ORE).unwrap().base_interval = 100_000.;
    c.artisan_recipes.get_mut(BAR).unwrap().base_interval = 1000.;
    let mut b = c.artisan_recipes[BAR].clone();
    b.id = "SmeltBarB".into();
    b.display_name = b.id.clone();
    b.base_interval = 2000.;
    b.ingredients.items = vec![item_qty("OreB")];
    c.items.insert("OreB".into(), item("OreB"));
    c.artisan_recipes.insert(b.id.clone(), b);
    let mut p = PlayerProfile::default();
    for (id, n) in [(BAR, 100), (ORE, 50), ("OreB", 150)] {
        p.owned_pool.set_bank_quantity(id, n);
    }
    check(c, p, 100.);
}

#[test]
fn both_purchases_draw_from_one_wallet() {
    let mut c = smithing_fixture();
    plate(&mut c);
    c.artisan_recipes.get_mut(PLATE).unwrap().ingredients.items =
        vec![item_qty("A"), item_qty("B"), item_qty("Fuel")];
    c.currencies.insert(
        GP.into(),
        Currency {
            id: GP.into(),
            display_name: "Gold".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    for id in ["A", "B"] {
        c.items.insert(id.into(), item(id));
        c.shop_purchases.insert(
            id.into(),
            ShopPurchase {
                id: id.into(),
                display_name: "Buy ingredient".into(),
                icon: String::new(),
                description: None,
                subcategory: String::new(),
                provides: ShopProvides {
                    items: vec![item_qty(id)],
                    ..Default::default()
                },
                costs: CostBundle {
                    items: vec![],
                    currencies: vec![CurrencyQty {
                        currency_id: GP.into(),
                        quantity: 10,
                    }],
                },
                allow_bulk_purchase: true,
                default_buy_limit: 0,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    c.items.insert("Fuel".into(), item("Fuel"));
    c.thieving_recipes.insert(
        "MelvorBase:PickpocketMerchant".to_string(),
        ThievingRecipe {
            id: "MelvorBase:PickpocketMerchant".to_string(),
            display_name: "Merchant".to_string(),
            icon: String::new(),
            category: "MelvorBase:TownSquare".to_string(),
            recipe_type: None,
            base_experience: 15.0,
            base_interval: 60_000.0,
            stages: 1,
            damage: 0,
            perception: 1.0,
            base_currency_loot_chance: 1.0,
            currency_reward: Some(CurrencyRange {
                currency_id: GP.into(),
                min_quantity: 10,
                max_quantity: 10,
            }),
            base_common_loot_chance: 0.0,
            common_drop_table: Vec::new(),
            base_rare_loot_chance: 0.0,
            rare_drop_table: Vec::new(),
            completion_drop_table: Vec::new(),
            heist_bonuses: Vec::new(),
            requirements: Vec::new(),
            access_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Thieving", 99);
    p.owned_pool.set_currency(GP, 600);
    p.owned_pool.set_bank_quantity("Fuel", 100);
    check(c.clone(), p.clone(), 30.);
    // The first purchase is fully banked in the full-order report.
    p.owned_pool.set_currency(GP, 1200);
    check(c, p, 60.);
}
