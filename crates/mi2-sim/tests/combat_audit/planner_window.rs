//! The check-in following food prep determines how long combat is unattended.
use super::*;
use mi2_data::{ItemQty, WoodcuttingRecipe};
use mi2_sim::planner::{Goal, PlannerReport, PlannerRequest, plan_route};
fn run(
    blocks: Vec<f64>,
    yield_qty: i64,
    cap: Option<f64>,
    duration: Option<f64>,
    bank: u64,
) -> PlannerReport {
    with_setup(blocks, yield_qty, cap, duration, bank, |_, _| {})
}

fn with_setup(
    blocks: Vec<f64>,
    yield_qty: i64,
    cap: Option<f64>,
    duration: Option<f64>,
    bank: u64,
    configure: impl FnOnce(&mut GameCatalog, &mut PlayerProfile),
) -> PlannerReport {
    let mut catalog = fixed_hit_catalog(26);
    catalog
        .enemies
        .get_mut("test:Attacker")
        .unwrap()
        .levels
        .insert("MelvorBase:Hitpoints".into(), 2);
    if yield_qty > 0 {
        catalog.woodcutting_recipes.insert(
            "test:Gather".into(),
            WoodcuttingRecipe {
                id: "test:Gather".into(),
                display_name: "Gather Food".into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 1.,
                base_interval: 1000.,
                product: ItemQty {
                    item_id: "test:Food".into(),
                    quantity: yield_qty,
                },
                base_max_health: 1,
                random_products_per_hit: vec![],
                random_products_per_cut: vec![],
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    let mut profile = PlayerProfile::default();
    for (id, level) in [("Hitpoints", 20), ("Attack", 30), ("Strength", 30)] {
        profile.set_skill_level(format!("MelvorBase:{id}"), level);
    }
    profile.afk_schedule = AfkSchedule::Repeating(blocks);
    profile.offline_cap_hours = cap;
    profile
        .owned_pool
        .set_consumable_quantity("test:Food", bank);
    configure(&mut catalog, &mut profile);
    catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);
    let req = PlannerRequest {
        profile,
        goal: Goal::Combat {
            target: CombatTarget::Enemy("test:Attacker".into()),
            duration_hours: duration,
            loadout_override: Some(Box::new(SkillLoadout {
                food: Some(ConsumableSlotConfig::new(
                    "test:Food",
                    DepletionMode::Deplete,
                )),
                ..Default::default()
            })),
            fighting_slayer_task: false,
        },
        max_upgrades: 0,
        setup_hours: 0.,
        deep: false,
        excluded_skills: Default::default(),
    };
    plan_route(
        &SimRunner::new(Arc::new(catalog), PlayerProfile::default()),
        &req,
        &SimJobToken::new(),
    )
    .unwrap()
}

#[test]
fn food_order_and_validation_cover_the_window_after_prep() {
    let r = run(vec![0.05, 0.5], 20, None, None, 0);
    let fastest = r
        .fastest
        .as_ref()
        .unwrap_or_else(|| panic!("{:?}", r.rejected));
    let fight = fastest.steps.last().unwrap();
    let c = &r.combat[0];
    assert_eq!(fight.start_hours, 0.05);
    assert_eq!(fight.step.active_hours, 0.5);
    assert!((fastest.hours - 0.55).abs() < 1e-9);
    assert!(c.feasible && c.validation.coverage >= 0.95 && c.validation.deaths == 0);
    assert!((c.validation.average_elapsed_hours - 0.5).abs() < 0.001);
    assert!(c.recommended_stock.items["test:Food"] > 500);
    assert_eq!(
        fastest.buffers[0].recommended["test:Food"],
        c.recommended_stock.items["test:Food"]
    );
    assert!(fastest.steps[0].step.outputs["test:Food"] >= c.recommended_stock.items["test:Food"]);
}

#[test]
fn preparing_a_larger_order_can_move_the_fight_back_to_a_short_window() {
    let r = run(vec![0.05, 0.5], 1, None, None, 0);
    let fastest = r
        .fastest
        .as_ref()
        .unwrap_or_else(|| panic!("{:?}", r.rejected));
    let fight = fastest.steps.last().unwrap();
    assert!((fight.start_hours - 0.55).abs() < 1e-9);
    assert_eq!(fight.step.active_hours, 0.05);
    assert!((fastest.hours - 0.60).abs() < 1e-9);
    assert!((fight.wait_hours - (fight.start_hours - fastest.steps[0].finish_hours)).abs() < 1e-9);
    assert!(fastest.warnings.iter().any(|s| s.contains("check-in")));
    assert!(r.combat[0].recommended_stock.items["test:Food"] < 250);
}

#[test]
fn combat_window_honors_explicit_duration_cap_bank_and_shorter_next_block() {
    for (blocks, cap, explicit, bank, expected) in [
        (vec![0.05, 0.5], None, Some(0.07), 0, 0.07),
        (vec![0.05, 0.5], Some(0.1), None, 0, 0.1),
        (vec![0.05, 0.5], None, None, 5000, 0.05),
        (vec![0.5, 0.05], None, None, 0, 0.05),
    ] {
        let r = run(blocks, 20, cap, explicit, bank);
        let route = r.fastest.unwrap_or_else(|| panic!("{:?}", r.rejected));
        let fight = route.steps.last().unwrap();
        assert!((fight.step.active_hours - expected).abs() < 1e-9);
        assert!((r.combat[0].validation.average_elapsed_hours - expected).abs() < 0.001);
    }
}

#[test]
fn combat_setup_cannot_be_feasible_with_unobtainable_food() {
    let r = run(vec![0.05, 0.5], 0, None, None, 0);
    assert!(r.fastest.is_none());
    assert!(!r.combat[0].feasible);
    assert!(
        r.combat[0]
            .actionable_reasons
            .iter()
            .any(|s| s.contains("preparation failed"))
    );
}

#[test]
fn safe_fight_is_not_a_fundable_route_when_only_the_pilot_gets_enough_food() {
    let simulate = |stock| {
        with_setup(vec![0.05], 0, None, None, 0, |catalog, profile| {
            // Each piece of raw food makes ten meals half of the time.
            let mut raw = catalog.items["test:Food"].clone();
            raw.id = "test:Raw".into();
            raw.capabilities = Default::default();
            catalog.items.insert(raw.id.clone(), raw);
            profile.owned_pool.set_bank_quantity("test:Raw", stock);
            catalog.artisan_recipes.insert(
                "test:Make".into(),
                mi2_data::ArtisanRecipe {
                    id: "test:Make".into(),
                    skill_id: "MelvorBase:Smithing".into(),
                    display_name: "Make food".into(),
                    icon: String::new(),
                    category: None,
                    subcategory: None,
                    base_experience: 1.,
                    base_interval: 1000.,
                    steps: 1,
                    ingredients: mi2_data::CostBundle {
                        items: vec![ItemQty {
                            item_id: "test:Raw".into(),
                            quantity: 1,
                        }],
                        currencies: vec![],
                    },
                    products: vec![mi2_data::ChanceItemQty {
                        item_id: "test:Food".into(),
                        quantity: 10,
                        chance: 0.5,
                        is_collectable: false,
                    }],
                    requirements: vec![],
                    display_requirements: vec![],
                    goal_categories: vec![],
                },
            );
        })
    };
    let short = simulate(22);
    let checked = &short.combat[0];
    assert_eq!(checked.validation.deaths, 0);
    assert!(checked.validation.coverage >= 0.95);
    assert!(short.fastest.is_none());
    assert!(short.rejected[0].contains("1/5"), "{:?}", short.rejected);
    assert!(!checked.feasible);
    assert!(checked.actionable_reasons.iter().any(|s| s.contains("1/5")));
    let stocked = simulate(52);
    assert!(stocked.combat[0].feasible && stocked.fastest.is_some());
}
