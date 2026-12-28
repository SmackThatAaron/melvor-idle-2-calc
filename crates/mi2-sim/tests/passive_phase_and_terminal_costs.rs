use mi2_data::profile::{
    AfkSchedule, FarmingPlotAssignment, PlayerProfile, RanchingEnclosureAssignment,
};
use mi2_data::{
    CostBundle, CurrencyQty, FarmingCategory, FarmingPlot, FarmingRecipe, GameCatalog,
    GrainMillRecipe, ItemQty, RanchingAnimal, RanchingEnclosure, RanchingTreat,
};
use mi2_sim::passive::{
    PassiveDemand, PassiveTrialOutcome, RanchContinuation, partition_passive_slots,
    simulate_passive_trial, simulate_passive_trial_at,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;

fn farm_catalog(grow_hours: f64, regrow_hours: f64, regrows: i64) -> GameCatalog {
    let mut catalog = GameCatalog::default();
    catalog.farming_categories.insert(
        "garden".into(),
        FarmingCategory {
            id: "garden".into(),
            display_name: "Garden".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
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
                display_name: id.into(),
                category: "garden".into(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    catalog.farming_recipes.insert(
        "tree".into(),
        FarmingRecipe {
            id: "tree".into(),
            display_name: "Tree".into(),
            icon: String::new(),
            category: "garden".into(),
            base_experience: 5.0,
            base_interval: grow_hours * 3_600_000.0,
            product: ItemQty {
                item_id: "fruit".into(),
                quantity: 10,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "seed".into(),
                    quantity: 3,
                }],
                currencies: vec![],
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows,
            regrow_interval: regrow_hours * 3_600_000.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog
}

fn ranch_catalog(lifespan_hours: f64, requires_pets: bool) -> GameCatalog {
    let mut catalog = GameCatalog::default();
    catalog.ranching_animals.insert(
        "Pig".into(),
        RanchingAnimal {
            id: "Pig".into(),
            display_name: "Pig".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 5,
                }],
            },
            base_variant_interval: 0.0,
            lifespan_interval: lifespan_hours * 3_600_000.0,
            product_interval: 3_600_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "Meat".into(),
                quantity: 10,
            }],
            eats: vec![ItemQty {
                item_id: "grain".into(),
                quantity: 3,
            }],
            treats: vec![RanchingTreat {
                item_id: "apple".into(),
                quantity: 1,
                satisfaction: 0.2,
            }],
            requires_pets,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.ranching_enclosures.insert(
        "Pen".into(),
        RanchingEnclosure {
            id: "Pen".into(),
            display_name: "Pen".into(),
            icon: String::new(),
            category: None,
            animals: vec!["Pig".into()],
            animal_limit: 1,
            costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "log".into(),
                    quantity: 1000,
                }],
                currencies: vec![],
            },
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog
}

fn ranch_profile(schedule: AfkSchedule, auto_buy: bool) -> PlayerProfile {
    let mut profile = PlayerProfile {
        afk_schedule: schedule,
        ..Default::default()
    };
    for land in ["A", "B"] {
        profile.ranching.unlocked_lands.insert(land.into());
        let mut assignment = RanchingEnclosureAssignment {
            enclosure_id: "Pen".into(),
            ..Default::default()
        };
        if auto_buy {
            assignment.auto_buy_animals.insert("Pig".into());
        }
        profile.ranching.enclosures.insert(land.into(), assignment);
    }
    profile
}

fn run_at(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    demand: PassiveDemand,
    ranching: RanchContinuation,
    elapsed_hours: f64,
) -> PassiveTrialOutcome {
    let mut plan =
        partition_passive_slots(catalog, profile, &[demand], &profile.afk_schedule, false);
    plan.ranching = ranching;
    simulate_passive_trial_at(
        catalog,
        profile,
        &plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(42),
        elapsed_hours,
    )
}

#[test]
fn farming_repeating_schedule_phase_continuity_split_vs_unsplit() {
    let schedule = AfkSchedule::Repeating(vec![2.0, 10.0]);
    let catalog = farm_catalog(1.5, 1.5, 1);
    let mut profile = PlayerProfile {
        afk_schedule: schedule.clone(),
        ..Default::default()
    };
    profile.farming.unlocked_plots.insert("A".into());
    profile.farming.unlocked_plots.insert("B".into());

    // Starting fresh at elapsed=2.0 lands in the 10h window [2, 12), not the 2h window [0, 2).
    let fresh_phase0 = run_at(
        &catalog,
        &profile,
        PassiveDemand::farming("tree", 20),
        Default::default(),
        0.0,
    );
    let fresh_phase2 = run_at(
        &catalog,
        &profile,
        PassiveDemand::farming("tree", 20),
        Default::default(),
        2.0,
    );
    assert!((fresh_phase0.passive_wall_hours - 2.0).abs() < 1e-9);
    assert!((fresh_phase2.passive_wall_hours - 10.0).abs() < 1e-9);

    // Split regrowing manual harvest (20 + 20) vs unsplit (40).
    let unsplit = run_at(
        &catalog,
        &profile,
        PassiveDemand::farming("tree", 40),
        Default::default(),
        0.0,
    );
    assert!((unsplit.passive_wall_hours - 12.0).abs() < 1e-9);

    let b1 = run_at(
        &catalog,
        &profile,
        PassiveDemand::farming("tree", 20),
        Default::default(),
        0.0,
    );
    assert!((b1.passive_wall_hours - 2.0).abs() < 1e-9);
    profile
        .farming
        .plot_assignments
        .extend(b1.successor_plots.clone());
    let b2 = run_at(
        &catalog,
        &profile,
        PassiveDemand::farming("tree", 20),
        Default::default(),
        b1.passive_wall_hours,
    );
    assert!((b2.passive_wall_hours - 10.0).abs() < 1e-9);
    assert!(b2.ingredients_consumed.is_empty());
    assert_eq!(
        b1.products["fruit"] + b2.products["fruit"],
        unsplit.products["fruit"]
    );
    assert_eq!(b2.successor_plots, unsplit.successor_plots);
}

#[test]
fn farming_mid_block_ready_and_offline_cap_split_match_unsplit() {
    // 1) Ready sibling waiting for scheduled check-in at t=8h when auto-harvest plot finishes at t=2h.
    let schedule = AfkSchedule::Repeating(vec![8.0, 16.0]);
    let catalog = farm_catalog(2.0, 2.0, 0);
    let mut profile = PlayerProfile {
        afk_schedule: schedule,
        ..Default::default()
    };
    profile.farming.unlocked_plots.insert("A".into());
    profile.farming.unlocked_plots.insert("B".into());
    profile.farming.plot_assignments.insert(
        "A".into(),
        FarmingPlotAssignment {
            auto_harvest: true,
            ..Default::default()
        },
    );
    profile.farming.plot_assignments.insert(
        "B".into(),
        FarmingPlotAssignment {
            auto_harvest: false,
            ..Default::default()
        },
    );
    let unsplit = run_at(
        &catalog,
        &profile,
        PassiveDemand::farming("tree", 20),
        Default::default(),
        0.0,
    );
    assert!((unsplit.passive_wall_hours - 8.0).abs() < 1e-9);

    // Pin both plots so the split deliberately grows a spare crop for batch 2.
    let b1 = run_at(
        &catalog,
        &profile,
        PassiveDemand::farming("tree", 10).with_slot_override(2),
        Default::default(),
        0.0,
    );
    assert!((b1.passive_wall_hours - 2.0).abs() < 1e-9);
    profile.farming.plot_assignments.extend(b1.successor_plots);
    // Restrict batch 2 to Plot B (already Ready at t=2h) to confirm it waits for t=8h check-in.
    profile.farming.unlocked_plots.remove("A");
    let b2 = run_at(
        &catalog,
        &profile,
        PassiveDemand::farming("tree", 10),
        Default::default(),
        b1.passive_wall_hours,
    );
    assert!((b2.passive_wall_hours - 6.0).abs() < 1e-9);
    assert!(b2.ingredients_consumed.is_empty());

    // 2) Mid-block offline cap continuity on SingleWindow { 12h, cap=6h }.
    let cap_schedule = AfkSchedule::SingleWindow {
        hours: 12.0,
        offline_cap_hours: Some(6.0),
    };
    let cap_catalog = farm_catalog(4.0, 6.0, 1);
    let mut cap_profile = PlayerProfile {
        afk_schedule: cap_schedule,
        ..Default::default()
    };
    cap_profile.farming.unlocked_plots.insert("A".into());
    cap_profile.farming.plot_assignments.insert(
        "A".into(),
        FarmingPlotAssignment {
            auto_harvest: true,
            ..Default::default()
        },
    );
    // Grow (4h active -> t=4h) + regrow (6h active: 2h in [4, 6) + capped [6, 12) + 4h in [12, 16) -> t=16h).
    let unsplit_cap = run_at(
        &cap_catalog,
        &cap_profile,
        PassiveDemand::farming("tree", 20),
        Default::default(),
        0.0,
    );
    assert!((unsplit_cap.passive_wall_hours - 16.0).abs() < 1e-9);

    let cap1 = run_at(
        &cap_catalog,
        &cap_profile,
        PassiveDemand::farming("tree", 10),
        Default::default(),
        0.0,
    );
    assert!((cap1.passive_wall_hours - 4.0).abs() < 1e-9);
    cap_profile
        .farming
        .plot_assignments
        .extend(cap1.successor_plots);
    let cap2 = run_at(
        &cap_catalog,
        &cap_profile,
        PassiveDemand::farming("tree", 10),
        Default::default(),
        cap1.passive_wall_hours,
    );
    assert!((cap2.passive_wall_hours - 12.0).abs() < 1e-9);
    assert_eq!(cap2.successor_plots, unsplit_cap.successor_plots);
}

#[test]
fn ranching_24h_boundary_does_not_refresh_treats_and_preserves_continuation() {
    let schedule = AfkSchedule::Repeating(vec![8.0, 16.0]);
    let catalog = ranch_catalog(100.0, false);
    let profile = ranch_profile(schedule.clone(), true);

    let dur = |h, treats| {
        PassiveDemand::ranching("Pig", None, 0)
            .with_duration_hours(h)
            .with_use_treats(treats)
    };

    // Unsplit 48h: initial treats at t=0 (2) + refresh at t=24h (2), NO refresh at terminal t=48h.
    let unsplit = run_at(&catalog, &profile, dur(48.0, true), Default::default(), 0.0);
    assert_eq!(unsplit.ingredients_consumed["apple"], 4);
    assert_eq!(unsplit.ingredients_consumed["grain"], 48 * 6);

    // Split 24h + 24h (at elapsed=24.0): batch 1 pays 2 apples, batch 2 refreshes 2 apples at t=24h.
    let b1 = run_at(&catalog, &profile, dur(24.0, true), Default::default(), 0.0);
    assert_eq!(b1.ingredients_consumed["apple"], 2);
    assert_eq!(b1.ingredients_consumed["grain"], 24 * 6);

    let b2 = run_at(
        &catalog,
        &profile,
        dur(24.0, true),
        b1.successor_ranching.clone(),
        24.0,
    );
    assert_eq!(b2.ingredients_consumed["apple"], 2);
    assert_eq!(b2.ingredients_consumed["grain"], 24 * 6);
    assert_eq!(
        b1.ingredients_consumed["log"] + b2.ingredients_consumed["log"],
        unsplit.ingredients_consumed["log"]
    );
    assert_eq!(
        b1.products["Meat"] + b2.products["Meat"],
        unsplit.products["Meat"]
    );
    assert_eq!(
        b1.ranching_animal_minutes_alive["Pig"] + b2.ranching_animal_minutes_alive["Pig"],
        unsplit.ranching_animal_minutes_alive["Pig"]
    );
    assert_eq!(b2.successor_ranching, unsplit.successor_ranching);

    // If batch 2 disables treats, the deferred t=24h treat timer expires batch 1's treats immediately
    // without spending apples, yielding strictly less Meat than the treated batch 2.
    let b2_no_treats = run_at(
        &catalog,
        &profile,
        dur(24.0, false),
        b1.successor_ranching,
        24.0,
    );
    assert_eq!(
        b2_no_treats
            .ingredients_consumed
            .get("apple")
            .copied()
            .unwrap_or(0),
        0
    );
    assert!(b2_no_treats.products["Meat"] < b2.products["Meat"]);
}

#[test]
fn ranching_24h_lifespan_collision_does_not_double_charge_treats() {
    let catalog = ranch_catalog(24.0, false);
    let profile = ranch_profile(AfkSchedule::Continuous, true);
    let dur = |h| {
        PassiveDemand::ranching("Pig", None, 0)
            .with_duration_hours(h)
            .with_use_treats(true)
    };

    // Unsplit 48h with 24h lifespan & auto-buy: per DLL `RanchingPassiveComponent.OnTick`,
    // `TreatTimerFiredHandler` refreshes Gen 1 at t=24h BEFORE `LandTimerQueue.Tick()` kills
    // them and `AutoRebuyAnimal` spawns Gen 2 with `Init()` treats -> 2 + 2 + 2 = 6 apples.
    let unsplit = run_at(&catalog, &profile, dur(48.0), Default::default(), 0.0);
    assert_eq!(unsplit.direct_gp_cost, 20);
    assert_eq!(unsplit.ingredients_consumed["apple"], 6);

    // Split 24h + 24h: batch 1 runs Gen 1 init (2 apples) and defers the exact t=24h treat
    // refresh + death/auto-buy to batch 2; batch 2 runs the deferred Gen 1 treat refresh (2 apples)
    // followed by Gen 2 Init() treats (2 apples) -> 2 + 4 = 6 matching unsplit.
    let b1 = run_at(&catalog, &profile, dur(24.0), Default::default(), 0.0);
    assert_eq!(b1.direct_gp_cost, 10);
    assert_eq!(b1.ingredients_consumed["apple"], 2);

    let b2 = run_at(&catalog, &profile, dur(24.0), b1.successor_ranching, 24.0);
    assert_eq!(b2.direct_gp_cost, 10);
    assert_eq!(b2.ingredients_consumed["apple"], 4);
    assert_eq!(
        b1.products["Meat"] + b2.products["Meat"],
        unsplit.products["Meat"]
    );
    assert_eq!(b2.successor_ranching, unsplit.successor_ranching);
}

#[test]
fn ranching_continuous_repair_lag_and_offline_cap_terminal_split_match_unsplit() {
    let catalog = ranch_catalog(100.0, false);
    let dur = |h| {
        PassiveDemand::ranching("Pig", None, 0)
            .with_duration_hours(h)
            .with_use_treats(true)
    };

    // 1) Continuous (lag=0) at exact t=25h maintenance repair threshold:
    // batch 1 defers the t=25h repair (0 logs); batch 2 repairs immediately at t=25h before t=26h.
    let profile = ranch_profile(AfkSchedule::Continuous, true);
    let unsplit30 = run_at(&catalog, &profile, dur(30.0), Default::default(), 0.0);
    let b1 = run_at(&catalog, &profile, dur(25.0), Default::default(), 0.0);
    assert_eq!(b1.ingredients_consumed.get("log").copied().unwrap_or(0), 0);
    let b2 = run_at(&catalog, &profile, dur(5.0), b1.successor_ranching, 25.0);
    assert_eq!(
        b2.ingredients_consumed["log"],
        unsplit30.ingredients_consumed["log"]
    );
    assert_eq!(
        b1.products["Meat"] + b2.products["Meat"],
        unsplit30.products["Meat"]
    );
    assert_eq!(b2.successor_ranching, unsplit30.successor_ranching);

    // 2) Continuous (lag=1h) pending manual rebuy across nonzero elapsed_hours (saved.manual offset).
    let short_cat = ranch_catalog(6.0, false);
    let mut lag_profile = ranch_profile(AfkSchedule::Continuous, false);
    lag_profile.ranching.manual_checkin_lag_hours = 1.0;
    let unsplit10 = run_at(&short_cat, &lag_profile, dur(10.0), Default::default(), 0.0);
    let lag1 = run_at(&short_cat, &lag_profile, dur(6.0), Default::default(), 0.0);
    assert_eq!(lag1.direct_gp_cost, 10);
    let lag2 = run_at(
        &short_cat,
        &lag_profile,
        dur(4.0),
        lag1.successor_ranching,
        6.0,
    );
    assert_eq!(lag2.direct_gp_cost, 10);
    assert_eq!(
        lag1.products["Meat"] + lag2.products["Meat"],
        unsplit10.products["Meat"]
    );
    assert_eq!(
        lag1.ranching_animal_minutes_alive["Pig"] + lag2.ranching_animal_minutes_alive["Pig"],
        unsplit10.ranching_animal_minutes_alive["Pig"]
    );

    // 3) Scheduled mid-block manual death (auto_buy=false, lifespan=6h on Repeating([8, 16])):
    // batch 2 resuming at t=6h waits for the t=8h check-in rather than rebuying immediately at t=6h.
    let sched_manual = ranch_profile(AfkSchedule::Repeating(vec![8.0, 16.0]), false);
    let unsplit_sched = run_at(
        &short_cat,
        &sched_manual,
        dur(10.0),
        Default::default(),
        0.0,
    );
    let sm1 = run_at(&short_cat, &sched_manual, dur(6.0), Default::default(), 0.0);
    assert_eq!(sm1.direct_gp_cost, 10);
    let sm2 = run_at(
        &short_cat,
        &sched_manual,
        dur(4.0),
        sm1.successor_ranching,
        6.0,
    );
    assert_eq!(sm2.direct_gp_cost, 10);
    assert_eq!(
        sm1.products["Meat"] + sm2.products["Meat"],
        unsplit_sched.products["Meat"]
    );
    assert_eq!(
        sm1.ranching_animal_minutes_alive["Pig"] + sm2.ranching_animal_minutes_alive["Pig"],
        unsplit_sched.ranching_animal_minutes_alive["Pig"]
    );
    assert_eq!(sm2.successor_ranching, unsplit_sched.successor_ranching);

    // 4) Offline-capped 48h window (24h active finishing at t=36h, [36, 48) capped):
    // does not charge future treats at t=36h and matches unsplit 72h on continuation.
    let cap_sched = AfkSchedule::SingleWindow {
        hours: 24.0,
        offline_cap_hours: Some(12.0),
    };
    let cap_profile = ranch_profile(cap_sched, true);
    let unsplit72 = run_at(&catalog, &cap_profile, dur(72.0), Default::default(), 0.0);
    assert_eq!(unsplit72.ingredients_consumed["apple"], 4);

    let cap1 = run_at(&catalog, &cap_profile, dur(48.0), Default::default(), 0.0);
    assert_eq!(cap1.ingredients_consumed["apple"], 2);
    let cap2 = run_at(
        &catalog,
        &cap_profile,
        dur(24.0),
        cap1.successor_ranching,
        48.0,
    );
    assert_eq!(cap2.ingredients_consumed["apple"], 2);
    assert_eq!(
        cap1.products["Meat"] + cap2.products["Meat"],
        unsplit72.products["Meat"]
    );
    assert_eq!(
        cap1.ingredients_consumed["log"] + cap2.ingredients_consumed["log"],
        unsplit72.ingredients_consumed["log"]
    );
    assert_eq!(cap2.successor_ranching, unsplit72.successor_ranching);
}

#[test]
fn grain_mill_phase_offset_anchors_hopper_refill_to_repeating_schedule() {
    let mut catalog = GameCatalog::default();
    catalog.grain_mill_recipes.insert(
        "flour".into(),
        GrainMillRecipe {
            id: "flour".into(),
            display_name: "Flour".into(),
            icon: String::new(),
            category: None,
            base_experience: 1.0,
            product: ItemQty {
                item_id: "flour".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "wheat".into(),
                    quantity: 500, // 6000 / 500 = 12 crafts = 1.0h per hopper fill
                }],
                currencies: vec![],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Hopper runs dry after 1.0h (12 crafts). Asking for 13 crafts requires one check-in refill.
    // On Repeating([2.0, 10.0]):
    // - phase 0.0: dry at t=1.0 -> refill at t=2.0 -> 13th craft at t=2h 5m (2.0833h)
    // - phase 2.0: dry at t=3.0 -> refill at t=12.0 -> 13th craft at t=12h 5m -> duration 10.0833h!
    let schedule = AfkSchedule::Repeating(vec![2.0, 10.0]);
    let profile = PlayerProfile {
        afk_schedule: schedule.clone(),
        ..Default::default()
    };
    let demand = PassiveDemand::grain_mill("flour", 13);
    let plan = partition_passive_slots(&catalog, &profile, &[demand], &schedule, false);

    let at0 = simulate_passive_trial(
        &catalog,
        &profile,
        &plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(5),
    );
    let at2 = simulate_passive_trial_at(
        &catalog,
        &profile,
        &plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(5),
        2.0,
    );
    assert!((at0.passive_wall_hours - (2.0 + 5.0 / 60.0)).abs() < 1e-8);
    assert!((at2.passive_wall_hours - (10.0 + 5.0 / 60.0)).abs() < 1e-8);
}

#[test]
#[ignore = "set MI2_BASE_JSON to the extracted MelvorBase.json"]
fn live_catalog_ranching_24h_boundary_and_repeating_phase_split_match_unsplit() {
    let json = std::fs::read_to_string(std::env::var("MI2_BASE_JSON").unwrap()).unwrap();
    let catalog = mi2_data::load_catalog_from_str(&json, "", Default::default()).unwrap();

    // Pick a real Ranching animal with treats and a 96h+ lifespan (deterministic: no variant roll
    // inside 48h if base_variant_interval > 48h, or assert treat & purchase & feed & minutes totals).
    let (animal_id, animal) = catalog
        .ranching_animals
        .iter()
        .find(|(_, a)| !a.treats.is_empty() && a.lifespan_interval >= 96.0 * 3_600_000.0)
        .expect("live catalog has a treat-eating animal with >=96h lifespan");
    let enclosure_id = catalog
        .ranching_enclosures
        .iter()
        .find(|(_, e)| e.animals.contains(animal_id))
        .map(|(id, _)| id.clone())
        .expect("enclosure for animal");
    let land_id = catalog
        .ranching_lands
        .keys()
        .next()
        .cloned()
        .expect("at least one ranching land");

    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Repeating(vec![8.0, 16.0]),
        ..Default::default()
    };
    for skill_id in catalog.skills.keys() {
        profile.set_skill_level(skill_id, mi2_data::requirements::MAX_LIVE_SKILL_LEVEL);
    }
    profile.ranching.unlocked_lands.insert(land_id.clone());
    let mut assignment = RanchingEnclosureAssignment {
        enclosure_id,
        ..Default::default()
    };
    assignment.auto_buy_animals.insert(animal_id.clone());
    profile.ranching.enclosures.insert(land_id, assignment);

    let dur = |h| {
        PassiveDemand::ranching(animal_id, None, 0)
            .with_duration_hours(h)
            .with_use_treats(true)
    };
    let unsplit48 = run_at(&catalog, &profile, dur(48.0), Default::default(), 0.0);
    let b1 = run_at(&catalog, &profile, dur(24.0), Default::default(), 0.0);
    let b2 = run_at(&catalog, &profile, dur(24.0), b1.successor_ranching, 24.0);

    // Each treat is consumed once at t=0 (batch 1) and once at t=24h (batch 2), never at t=48h.
    let limit = catalog.ranching_enclosures[&profile
        .ranching
        .enclosures
        .values()
        .next()
        .unwrap()
        .enclosure_id]
        .animal_limit as u64;
    for treat in &animal.treats {
        let per_cycle = limit * treat.quantity.max(1) as u64;
        assert_eq!(
            b1.ingredients_consumed
                .get(&treat.item_id)
                .copied()
                .unwrap_or(0),
            per_cycle,
            "24h batch must not charge future-cycle treat {}",
            treat.item_id
        );
        assert_eq!(
            b2.ingredients_consumed
                .get(&treat.item_id)
                .copied()
                .unwrap_or(0),
            per_cycle,
            "continued 24..48h batch must refresh deferred treat {}",
            treat.item_id
        );
        assert_eq!(
            unsplit48
                .ingredients_consumed
                .get(&treat.item_id)
                .copied()
                .unwrap_or(0),
            2 * per_cycle,
            "unsplit 48h must charge exactly 2 treat cycles for {}",
            treat.item_id
        );
    }
    assert_eq!(
        b1.ranching_animal_minutes_alive[animal_id] + b2.ranching_animal_minutes_alive[animal_id],
        unsplit48.ranching_animal_minutes_alive[animal_id]
    );
    assert_eq!(
        b1.direct_gp_cost + b2.direct_gp_cost,
        unsplit48.direct_gp_cost
    );
}

#[test]
fn finite_farming_pays_only_for_needed_parallel_plantings() {
    let mut catalog = farm_catalog(6., 0., 0);
    let recipe = catalog.farming_recipes.get_mut("tree").unwrap();
    recipe.automation_costs.items.push(ItemQty {
        item_id: "wine".into(),
        quantity: 13,
    });
    let mut profile = PlayerProfile::default();
    profile
        .farming
        .unlocked_plots
        .extend(["A".into(), "B".into()]);
    // Ten fruit per plot. The third harvest needs one automated replant.
    for (target, slots, seeds, wine, hours) in
        [(4, 1, 3, 13, 6.), (11, 2, 6, 26, 6.), (21, 2, 9, 52, 12.)]
    {
        let demand = PassiveDemand::farming("tree", target)
            .with_automated(true)
            .with_water(false);
        let plan = partition_passive_slots(
            &catalog,
            &profile,
            &[demand],
            &AfkSchedule::Continuous,
            false,
        );
        assert_eq!(plan.allocations[0].assigned_slots.len(), slots);
        let out = simulate_passive_trial(
            &catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(7),
        );
        assert_eq!(out.ingredients_consumed["seed"], seeds);
        assert_eq!(out.automation_items_consumed["wine"], wine);
        assert_eq!(out.passive_wall_hours, hours);
        assert_eq!(out.products["fruit"], target.div_ceil(10) * 10);
    }
}

#[test]
#[ignore = "set MI2_BASE_JSON to the extracted MelvorBase.json"]
fn live_one_sandwich_tomatoes_need_one_planting() {
    let json = std::fs::read_to_string(std::env::var("MI2_BASE_JSON").unwrap()).unwrap();
    let catalog = mi2_data::load_catalog_from_str(&json, "", Default::default()).unwrap();
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Farming", 63);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:TomatoSeed", 6);
    for n in 1..=5 {
        profile
            .farming
            .unlocked_plots
            .insert(format!("MelvorBase:Allotment{n}"));
    }
    for target in [1, 4] {
        let demand = PassiveDemand::farming("MelvorBase:Tomato", target)
            .with_automated(false)
            .with_water(false)
            .with_assume_infinite_inputs(false);
        let plan = partition_passive_slots(
            &catalog,
            &profile,
            &[demand],
            &AfkSchedule::Continuous,
            false,
        );
        assert_eq!(plan.allocations[0].assigned_slots.len(), 1);
        let out = simulate_passive_trial(
            &catalog,
            &profile,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(42),
        );
        assert_eq!(out.ingredients_consumed["MelvorBase:TomatoSeed"], 3);
        assert!(out.products["MelvorBase:Tomato"] >= target);
        assert_eq!(out.passive_wall_hours, 6.);
    }
}

#[test]
fn shared_plot_reservations_do_not_charge_for_spare_plots() {
    let mut catalog = farm_catalog(2., 0., 0);
    let mut spare = catalog.farming_plots["A"].clone();
    spare.id = "C".into();
    catalog.farming_plots.insert("C".into(), spare);
    let mut profile = PlayerProfile::default();
    profile
        .farming
        .unlocked_plots
        .extend(["A".into(), "B".into(), "C".into()]);
    let demands = [
        PassiveDemand::farming("tree", 4).with_demand_id("first"),
        PassiveDemand::farming("tree", 9).with_demand_id("second"),
    ];
    let plan = partition_passive_slots(
        &catalog,
        &profile,
        &demands,
        &AfkSchedule::Continuous,
        false,
    );
    let out = simulate_passive_trial(
        &catalog,
        &profile,
        &plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(7),
    );
    assert_eq!(out.ingredients_consumed["seed"], 6);
    assert_eq!(out.products["fruit"], 20);
    assert_eq!(out.passive_wall_hours, 2.);
}
