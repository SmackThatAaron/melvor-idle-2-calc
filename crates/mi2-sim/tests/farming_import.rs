use mi2_data::profile::{AfkSchedule, FarmingCrop, FarmingPlotAssignment, PlayerProfile};
use mi2_data::{CostBundle, FarmingCategory, FarmingPlot, FarmingRecipe, GameCatalog, ItemQty};
use mi2_sim::passive::{
    PassiveDemand, PassiveTrialOutcome, partition_passive_slots, simulate_passive_trial,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;

fn fixture(crop: FarmingCrop) -> (GameCatalog, PlayerProfile) {
    let mut catalog = GameCatalog::default();
    catalog.farming_categories.insert(
        "garden".into(),
        FarmingCategory {
            id: "garden".into(),
            display_name: String::new(),
            icon: String::new(),
            disease_value_adjuster: 0.,
            pest_value_adjuster: 0.,
            can_water: true,
            can_compost: true,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    for id in ["A", "B"] {
        catalog.farming_plots.insert(
            id.into(),
            FarmingPlot {
                id: id.into(),
                display_name: String::new(),
                category: "garden".into(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    let cost = |id: &str| CostBundle {
        items: vec![ItemQty {
            item_id: id.into(),
            quantity: 3,
        }],
        currencies: vec![],
    };
    catalog.farming_recipes.insert(
        "tree".into(),
        FarmingRecipe {
            id: "tree".into(),
            display_name: String::new(),
            icon: String::new(),
            category: "garden".into(),
            base_experience: 5.,
            base_interval: 7_200_000.,
            product: ItemQty {
                item_id: "fruit".into(),
                quantity: 10,
            },
            ingredients: cost("seed"),
            disease_value_adjuster: 0.,
            pest_value_adjuster: 0.,
            automation_costs: cost("wine"),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 2,
            regrow_interval: 3_600_000.,
            grown_interval: 0.,
            bonuses_when_grown: None,
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut profile = PlayerProfile::default();
    profile.farming.unlocked_plots.insert("B".into());
    profile.farming.plot_assignments.insert(
        "B".into(),
        FarmingPlotAssignment {
            recipe_id: Some("tree".into()),
            crop: Some(crop),
            ..Default::default()
        },
    );
    (catalog, profile)
}

fn run(
    c: &GameCatalog,
    p: &PlayerProfile,
    demands: &[PassiveDemand],
    schedule: AfkSchedule,
    hours: f64,
) -> PassiveTrialOutcome {
    let plan = partition_passive_slots(c, p, demands, &schedule, false);
    assert!(
        (plan.estimated_passive_wall_hours - hours).abs() < 1e-8,
        "{plan:?}"
    );
    let out = simulate_passive_trial(c, p, &plan, &mut Xoshiro256PlusPlus::seed_from_u64(42));
    assert!((out.passive_wall_hours - hours).abs() < 1e-8, "{out:?}");
    out
}

fn ready() -> FarmingCrop {
    FarmingCrop::Ready {
        item_id: "fruit".into(),
        quantity: 7,
        regrows_remaining: 0,
    }
}

#[test]
fn saved_ready_is_collected_once_even_across_zero_time_waves() {
    let (c, mut p) = fixture(ready());
    let mut first = PassiveDemand::farming("tree", 7);
    first.assume_infinite_inputs = false;
    let mut second = PassiveDemand::farming("tree", 10);
    second.demand_id = "later".into();
    let out = run(
        &c,
        &p,
        &[first.clone(), second],
        AfkSchedule::Continuous,
        2.,
    );
    assert_eq!(out.products["fruit"], 17);
    assert_eq!(out.ingredients_consumed["seed"], 3);
    assert_eq!(out.xp_by_skill["MelvorBase:Farming"], 10.);
    p.farming.unlocked_plots.insert("A".into());
    first.assume_infinite_inputs = true;
    let out = run(&c, &p, &[first], AfkSchedule::Continuous, 0.);
    assert_eq!(out.products["fruit"], 7);
    assert!(out.ingredients_consumed.is_empty());
}

#[test]
fn growth_uses_saved_ticks_and_only_pays_for_harvest() {
    let (c, mut p) = fixture(FarmingCrop::Growing { ticks_left: 54000 });
    let mut d = PassiveDemand::farming("tree", 10);
    d.assume_infinite_inputs = false;
    let out = run(
        &c,
        &p,
        &[d.clone()],
        AfkSchedule::Repeating(vec![1., 2.]),
        1.,
    );
    assert_eq!(out.products["fruit"], 10);
    assert!(out.ingredients_consumed.is_empty());
    let a = p.farming.plot_assignments.get_mut("B").unwrap();
    a.auto_harvest = true;
    a.auto_water = true;
    d.assume_infinite_inputs = true;
    let out = run(&c, &p, &[d], AfkSchedule::Continuous, 0.25);
    assert_eq!(out.automation_items_consumed["wine"], 3);
}

#[test]
fn regrow_count_includes_the_current_timer() {
    let (c, p) = fixture(FarmingCrop::Regrowing {
        ticks_left: 54000,
        regrows_remaining: 2,
    });
    let out = run(
        &c,
        &p,
        &[PassiveDemand::farming("tree", 30)],
        AfkSchedule::Continuous,
        3.25,
    );
    assert_eq!(out.products["fruit"], 30);
    assert_eq!(out.ingredients_consumed["seed"], 3);
}

#[test]
fn assignment_round_trip_and_legacy_fallback() {
    let (c, mut p) = fixture(ready());
    let a = p.farming.plot_assignments.get_mut("B").unwrap();
    let mut json = serde_json::to_value(&*a).unwrap();
    assert_eq!(json["crop"]["state"], "ready");
    assert_eq!(
        serde_json::from_value::<FarmingPlotAssignment>(json.clone()).unwrap(),
        *a
    );
    json.as_object_mut().unwrap().remove("crop");
    *a = serde_json::from_value(json).unwrap();
    let out = run(
        &c,
        &p,
        &[PassiveDemand::farming("tree", 7)],
        AfkSchedule::Continuous,
        2.,
    );
    assert_eq!(out.products["fruit"], 10);
    assert_eq!(out.ingredients_consumed["seed"], 3);
}

#[test]
fn saved_yield_uses_live_harvest_doubling_and_keeps_water_for_regrowth() {
    use mi2_data::{ComponentModifier, StatKey};
    let (mut c, mut p) = fixture(FarmingCrop::Ready {
        item_id: "fruit".into(),
        quantity: 7,
        regrows_remaining: 1,
    });
    let category = c.farming_categories.get_mut("garden").unwrap();
    for name in ["DoublingChance", "PercentProductQuantity"] {
        category.watering_modifier_template.push(ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:FarmingAction".into(),
                name: name.into(),
            },
            value: 1.,
            local_context: Some(serde_json::json!({
                "Component":{"Entity":"MelvorBase:Farming","Component":"Passive"},
                "Plot":"Placeholder:Placeholder"
            })),
            from_context: None,
            condition: None,
            scaling: None,
        });
    }
    let plot = p.farming.plot_assignments.get_mut("B").unwrap();
    plot.is_watered = true;
    plot.auto_harvest = true;
    p.farming.manual_checkin_lag_hours = 0.5;
    let out = run(
        &c,
        &p,
        &[PassiveDemand::farming("tree", 54).with_water(false)],
        AfkSchedule::Continuous,
        1.5,
    );
    // Saved 7 doubles on collection. Regrowth rolls a new watered yield of 20, then doubles.
    assert_eq!(out.products["fruit"], 54);
    assert_eq!(out.automation_items_consumed["wine"], 3);
    assert!(out.ingredients_consumed.is_empty());
}

#[test]
fn funded_harvest_uses_real_wine_and_falls_back_at_the_next_check_in() {
    use mi2_data::{CurrencyQty, Item, acquisition::AcquisitionIndex};
    use mi2_sim::{
        chain::{CalcMode, ChainRequest, ChainTarget},
        planner::ledger::Ledger,
        runner::SimJobToken,
    };
    let (mut c, mut profile) = fixture(FarmingCrop::Growing { ticks_left: 54_000 });
    for name in ["fruit", "seed", "wine"] {
        c.items.insert(
            name.into(),
            Item {
                id: name.into(),
                display_name: name.into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                capabilities: Default::default(),
                sells_for: CurrencyQty {
                    currency_id: "GP".into(),
                    quantity: 1,
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
    }
    c.acquisition_index = AcquisitionIndex::build(&c);
    profile
        .farming
        .plot_assignments
        .get_mut("B")
        .unwrap()
        .auto_harvest = true;
    profile.owned_pool.set_bank_quantity("seed", 3);
    for (wine, finish, left) in [(0, 8., 0), (2, 8., 2), (3, 0.25, 0), (5, 0.25, 2)] {
        profile.owned_pool.set_bank_quantity("wine", wine);
        let mut request = ChainRequest::new(
            profile.clone(),
            ChainTarget::Item {
                item_id: "fruit".into(),
            },
        );
        request.mode = CalcMode::TargetQuantity(10);
        request.fund_gp = true;
        let mut ledger = Ledger::new(profile.clone(), AfkSchedule::Repeating(vec![8.]));
        let result = ledger
            .apply_chain(&c, &request, None, 42, &SimJobToken::new())
            .unwrap();
        assert!(result.complete, "stock {wine}: {result:?}");
        assert!(
            (ledger.elapsed_hours - finish).abs() < 1e-8,
            "stock {wine}: {:?}",
            ledger.steps
        );
        assert_eq!(ledger.profile.owned_pool.bank_quantity("wine"), left);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("seed"), 3);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("fruit"), 10);
    }
}

#[test]
fn saved_growth_covers_a_small_order_but_does_not_delay_a_larger_one() {
    let (catalog, mut profile) = fixture(FarmingCrop::Growing { ticks_left: 54_000 });
    profile.farming.unlocked_plots.insert("A".into());
    for (qty, hours, seeds) in [(10, 0.25, 0), (21, 2., 3)] {
        let out = run(
            &catalog,
            &profile,
            &[PassiveDemand::farming("tree", qty)],
            AfkSchedule::Continuous,
            hours,
        );
        assert_eq!(
            out.ingredients_consumed.get("seed").copied().unwrap_or(0),
            seeds
        );
    }
}
