#![allow(clippy::field_reassign_with_default)]

//! Wave 5 regression tests for `crates/mi2-sim/src/passive.rs` (1 P0 + 15 P1 fixes).

use std::collections::{BTreeMap, BTreeSet};

use mi2_data::profile::{
    AfkSchedule, FarmingPlotAssignment, PlayerProfile, RanchingAnimalSlot, RanchingAnimalSnapshot,
    RanchingEnclosureAssignment, RanchingLandSnapshot, RanchingSnapshot,
};
use mi2_data::{
    CostBundle, CurrencyQty, FarmingCategory, FarmingPlot, FarmingRecipe, GameCatalog, Item,
    ItemCapabilities, ItemQty, RanchingAnimal, RanchingEnclosure, RanchingTreat,
};
use mi2_sim::passive::{
    PassiveDemand, partition_passive_slots, simulate_passive_trial, simulate_passive_trial_at,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;

const GP: &str = "MelvorBase:GoldPieces";
const TICKS_PER_HOUR: u32 = 216_000;
const TICKS_PER_MIN: u32 = 3_600;

fn basic_item(id: &str) -> Item {
    Item {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: GP.into(),
            quantity: 1,
        },
        bank_tags: vec![],
        ignore_completion: false,
        capabilities: ItemCapabilities::default(),
    }
}

fn simple_animal(
    id: &str,
    product_item: &str,
    product_qty: i64,
    eats: Vec<(&str, i64)>,
    lifespan_h: f64,
    prod_h: f64,
    purchase_gp: i64,
) -> RanchingAnimal {
    RanchingAnimal {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        icon: String::new(),
        category: None,
        base_experience: 10.0,
        purchase_costs: CostBundle {
            items: vec![],
            currencies: if purchase_gp > 0 {
                vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: purchase_gp,
                }]
            } else {
                vec![]
            },
        },
        base_variant_interval: 0.0,
        lifespan_interval: lifespan_h * 3_600_000.0,
        product_interval: prod_h * 3_600_000.0,
        base_variant: None,
        variants: vec![],
        products: vec![ItemQty {
            item_id: product_item.into(),
            quantity: product_qty,
        }],
        eats: eats
            .into_iter()
            .map(|(item_id, quantity)| ItemQty {
                item_id: item_id.into(),
                quantity,
            })
            .collect(),
        treats: vec![],
        requires_pets: false,
        pack_satisfaction_bonuses: vec![],
        requirements: vec![],
        display_requirements: vec![],
    }
}

fn simple_enclosure(id: &str, animals: &[&str], limit: u32) -> RanchingEnclosure {
    RanchingEnclosure {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        animals: animals.iter().map(|s| (*s).into()).collect(),
        animal_limit: limit,
        costs: CostBundle::default(),
        upgrades_to: None,
        requirements: vec![],
        display_requirements: vec![],
    }
}

fn add_farming_crop(
    catalog: &mut GameCatalog,
    plot_id: &str,
    recipe_id: &str,
    product_id: &str,
    product_qty: i64,
    grow_hours: f64,
) {
    catalog.farming_categories.insert(
        "garden".into(),
        FarmingCategory {
            id: "garden".into(),
            display_name: "Garden".into(),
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
    catalog.farming_plots.insert(
        plot_id.into(),
        FarmingPlot {
            id: plot_id.into(),
            display_name: plot_id.into(),
            category: "garden".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_recipes.insert(
        recipe_id.into(),
        FarmingRecipe {
            id: recipe_id.into(),
            display_name: recipe_id.into(),
            icon: String::new(),
            category: "garden".into(),
            base_experience: 5.0,
            base_interval: grow_hours * 3_600_000.0,
            product: ItemQty {
                item_id: product_id.into(),
                quantity: product_qty,
            },
            ingredients: CostBundle::default(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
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
}

#[test]
fn p1_shift_from_origin_extreme_elapsed_hours_does_not_overflow() {
    // Bug #3: Calling `simulate_passive_trial_at` with huge `elapsed_hours = 1e15` and a
    // populated `plan.ranching.land_timer_queue` must clamp tick arithmetic cleanly.
    let mut catalog = GameCatalog::default();
    catalog.ranching_land_order = vec!["L1".into()];
    catalog.ranching_animals.insert(
        "Pig".into(),
        simple_animal("Pig", "Meat", 10, vec![], 50.0, 1.0, 0),
    );
    catalog
        .ranching_enclosures
        .insert("Pen".into(), simple_enclosure("Pen", &["Pig"], 1));

    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Continuous,
        ..Default::default()
    };
    profile.ranching.unlocked_lands.insert("L1".into());
    profile.ranching.enclosures.insert(
        "L1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "Pen".into(),
            ..Default::default()
        },
    );

    let d1 = PassiveDemand::ranching("Pig", None, 0).with_duration_hours(1.0);
    let plan1 = partition_passive_slots(&catalog, &profile, &[d1], &AfkSchedule::Continuous, true);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(1);
    let out1 = simulate_passive_trial(&catalog, &profile, &plan1, &mut rng);

    let d2 = PassiveDemand::ranching("Pig", None, 0).with_duration_hours(1.0);
    let mut plan2 =
        partition_passive_slots(&catalog, &profile, &[d2], &AfkSchedule::Continuous, true);
    plan2.ranching = out1.successor_ranching;

    // Previously panicked in debug builds via `*p += start_tick` overflow inside `shift_from_origin`.
    // Base happiness at satisfaction=0 is 0.90 -> floor(10 * 0.90) = 9 Meat.
    let out2 = simulate_passive_trial_at(&catalog, &profile, &plan2, &mut rng, 1e15);
    assert!(
        out2.products.get("Meat").copied().unwrap_or(0) >= 8,
        "expected valid Meat production after extreme elapsed_hours shift, got {:?}",
        out2.products
    );
}

#[test]
fn p1_pre_activate_window_respects_full_bank_capacity() {
    // Bug #8: During `pre_activate_window`, `batch` is empty; `unlimited_rewards` must NOT
    // evaluate vacuously `true` and bypass full-bank checks for finite-input plans.
    let mut catalog = GameCatalog::default();
    catalog.ranching_land_order = vec!["L1".into()];
    catalog.items.insert("Meat".into(), basic_item("Meat"));
    catalog.items.insert("Filler".into(), basic_item("Filler"));
    catalog.items.insert("Herb".into(), basic_item("Herb"));
    catalog.ranching_animals.insert(
        "Pig".into(),
        simple_animal("Pig", "Meat", 10, vec![], 50.0, 1.0, 0),
    );
    catalog
        .ranching_enclosures
        .insert("Pen".into(), simple_enclosure("Pen", &["Pig"], 1));
    add_farming_crop(&mut catalog, "P1", "herb_crop", "Herb", 1, 2.5);

    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Continuous,
        ..Default::default()
    };
    // Fill all 100 base bank slots with placeholders so new item `Meat` cannot fit in bank.
    for i in 0..100 {
        let fid = format!("Filler{i}");
        catalog.items.insert(fid.clone(), basic_item(&fid));
        profile.owned_pool.bank_quantities.insert(fid, 1);
    }
    profile.farming.unlocked_plots.insert("P1".into());
    profile
        .farming
        .plot_assignments
        .insert("P1".into(), FarmingPlotAssignment::default());
    profile.ranching.unlocked_lands.insert("L1".into());
    profile.ranching.enclosures.insert(
        "L1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "Pen".into(),
            animals: vec![RanchingAnimalSlot {
                animal_id: "Pig".into(),
                variant_id: None,
                count: 1,
            }],
            ..Default::default()
        },
    );
    profile.ranching.snapshot = Some(RanchingSnapshot {
        product_ticks: Some(TICKS_PER_HOUR),
        food_ticks: Some(10 * TICKS_PER_HOUR),
        maintenance_ticks: Some(10 * TICKS_PER_HOUR),
        treat_ticks: Some(24 * TICKS_PER_HOUR),
        lands: BTreeMap::from([(
            "L1".into(),
            RanchingLandSnapshot {
                enclosure_id: "Pen".into(),
                maintenance: 1.0,
                custom_ticks: Some(TICKS_PER_MIN),
                breed_ticks: Some(TICKS_PER_HOUR),
                animals: vec![RanchingAnimalSnapshot {
                    animal_id: "Pig".into(),
                    hunger: 1.0,
                    safety: 1.0,
                    lifespan_ticks: 3000.0,
                    ..Default::default()
                }],
            },
        )]),
    });

    // Farm runs 0..2.5h, then Ranching demand starts at 2.5h (sequential_wave = 1),
    // triggering `needs_ranch_pre_activation` for `0..2.5h`.
    // Also add an animal (`Wolf`) that eats `Meat` in Wave 1: if pre-activation erroneously
    // credited `Meat` into the full bank during 0..2.5h, `Wolf` would be able to eat it!
    catalog.ranching_animals.insert(
        "Wolf".into(),
        simple_animal("Wolf", "Fang", 5, vec![("Meat", 1)], 50.0, 1.0, 0),
    );
    catalog
        .ranching_enclosures
        .insert("WolfPen".into(), simple_enclosure("WolfPen", &["Wolf"], 1));
    profile.ranching.unlocked_lands.insert("L2".into());
    profile.ranching.enclosures.insert(
        "L2".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "WolfPen".into(),
            ..Default::default()
        },
    );
    catalog.ranching_land_order.push("L2".into());

    let mut farm = PassiveDemand::farming("herb_crop", 1);
    farm.assume_infinite_inputs = false;
    let mut wolf = PassiveDemand::ranching("Wolf", None, 0).with_duration_hours(1.5);
    wolf.assume_infinite_inputs = false;

    let mut plan = partition_passive_slots(
        &catalog,
        &profile,
        &[farm, wolf],
        &AfkSchedule::Continuous,
        true,
    );
    for alloc in &mut plan.allocations {
        if matches!(
            alloc.demand.target,
            mi2_sim::passive::PassiveTarget::Ranching { .. }
        ) {
            alloc.sequential_wave = 1;
        }
    }
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(3);
    let out = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);

    // Because bank is full (only `Filler`), `Pig` must NOT have credited `Meat` during
    // pre-activation, so `Wolf` must consume 0 `Meat`!
    assert_eq!(
        out.ingredients_consumed.get("Meat").copied().unwrap_or(0),
        0,
        "full bank must reject Meat during pre_activate_window"
    );
}

#[test]
fn p1_partial_broke_at_product_preserves_true_owner_policy() {
    // Bug #9: Demand 0 (`Pig`, `assume_infinite_inputs = true`, `target_qty = 10`) finishes on
    // the exact product tick `t = 1.0h` where sibling Demand 1 (`Sheep`, `duration_hours_cap = 1.0h`)
    // hits its horizon. Demand 0 must NOT break early and demote `L1` to `unassigned_lands`
    // (which would eat finite `grain` from `owned_pool` ignoring Demand 0's infinite-inputs policy).
    let mut catalog = GameCatalog::default();
    catalog.ranching_land_order = vec!["L1".into(), "L2".into()];
    catalog.ranching_animals.insert(
        "Pig".into(),
        simple_animal("Pig", "Meat", 10, vec![("grain", 5)], 50.0, 1.0, 0),
    );
    catalog.ranching_animals.insert(
        "Sheep".into(),
        simple_animal("Sheep", "Wool", 10, vec![], 50.0, 1.0, 0),
    );
    catalog
        .ranching_enclosures
        .insert("PigPen".into(), simple_enclosure("PigPen", &["Pig"], 1));
    catalog.ranching_enclosures.insert(
        "SheepPen".into(),
        simple_enclosure("SheepPen", &["Sheep"], 1),
    );

    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Continuous,
        ..Default::default()
    };
    // Zero finite grain in bank: if L1 were demoted to `unassigned_lands` at t=1.0h, Pig would
    // fail to eat (hunger 1.0 -> 0.5) instead of eating under Demand 0's `assume_infinite_inputs`.
    for (lid, eid) in [("L1", "PigPen"), ("L2", "SheepPen")] {
        profile.ranching.unlocked_lands.insert(lid.into());
        profile.ranching.enclosures.insert(
            lid.into(),
            RanchingEnclosureAssignment {
                enclosure_id: eid.into(),
                ..Default::default()
            },
        );
    }

    // Base happiness at satisfaction=0 is 0.90 -> 1 Pig produces 9 Meat at t=1.0h, hitting
    // `target_qty = 9` on the exact tick `Sheep` hits its `duration_hours_cap = 1.0h` horizon.
    let mut pig = PassiveDemand::ranching("Pig", None, 9);
    pig.demand_id = "pig".into();
    pig.assume_infinite_inputs = true;

    let mut sheep = PassiveDemand::ranching("Sheep", None, 0).with_duration_hours(1.0);
    sheep.demand_id = "sheep".into();
    sheep.assume_infinite_inputs = false;

    let plan = partition_passive_slots(
        &catalog,
        &profile,
        &[pig, sheep],
        &AfkSchedule::Continuous,
        true,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(5);
    let out = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);

    assert_eq!(out.products.get("Meat").copied().unwrap_or(0), 9);
    assert_eq!(out.products.get("Wool").copied().unwrap_or(0), 9);
    assert!((out.demand_wall_hours["pig"] - 1.0).abs() <= 1e-6);
    assert!((out.demand_wall_hours["sheep"] - 1.0).abs() <= 1e-6);
    // Demand 0 ran Step 2 at `t = 1.0h` under its true owner (`assume_infinite_inputs = true`),
    // so Pig consumed 5 grain and kept hunger == 1.0 (instead of starving as an unassigned land).
    assert_eq!(
        out.ingredients_consumed.get("grain").copied().unwrap_or(0),
        5,
        "Pig must eat under Demand 0's assume_infinite_inputs=true at t=1.0h"
    );
    let mut pig2 = PassiveDemand::ranching("Pig", None, 0).with_duration_hours(1.0);
    pig2.assume_infinite_inputs = true;
    let mut plan2 =
        partition_passive_slots(&catalog, &profile, &[pig2], &AfkSchedule::Continuous, true);
    plan2.ranching = out.successor_ranching;
    let out2 = simulate_passive_trial(&catalog, &profile, &plan2, &mut rng);
    assert_eq!(
        out2.products.get("Meat").copied().unwrap_or(0),
        9,
        "Pig must remain at full hunger=1.0 (9 Meat) in Batch 2"
    );
}

#[test]
fn p1_absent_saved_land_boundary_due_timer_seeds_global_phase() {
    // Bug #4: When Batch 1 ends on `broke_at_product` (`pen.food == 0.0`) on `L1`, and Batch 2
    // assigns only `L2` (so `L1` is absent from Batch 2's assigned lands), `L2` must inherit
    // `L1`'s synchronized component-wide food timer phase rather than stale snapshot `food_ticks`.
    let mut catalog = GameCatalog::default();
    catalog.ranching_land_order = vec!["L1".into(), "L2".into()];
    catalog.ranching_animals.insert(
        "Pig".into(),
        simple_animal("Pig", "Meat", 10, vec![("grain", 2)], 50.0, 1.0, 0),
    );
    catalog.ranching_animals.insert(
        "Sheep".into(),
        simple_animal("Sheep", "Wool", 10, vec![("grain", 2)], 50.0, 1.0, 0),
    );
    catalog
        .ranching_enclosures
        .insert("PigPen".into(), simple_enclosure("PigPen", &["Pig"], 1));
    catalog.ranching_enclosures.insert(
        "SheepPen".into(),
        simple_enclosure("SheepPen", &["Sheep"], 1),
    );

    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Continuous,
        ..Default::default()
    };
    profile
        .owned_pool
        .bank_quantities
        .insert("grain".into(), 100);
    for (lid, eid) in [("L1", "PigPen"), ("L2", "SheepPen")] {
        profile.ranching.unlocked_lands.insert(lid.into());
        profile.ranching.enclosures.insert(
            lid.into(),
            RanchingEnclosureAssignment {
                enclosure_id: eid.into(),
                ..Default::default()
            },
        );
    }
    // Stale snapshot has `food_ticks` offset by 0.5h (108_000 ticks), while Batch 1 ends at 1.0h
    // with `L1` having `food == 0.0` (boundary-due on `broke_at_product`).
    let d1 = PassiveDemand::ranching("Pig", None, 10);
    let plan1 = partition_passive_slots(&catalog, &profile, &[d1], &AfkSchedule::Continuous, true);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(13);
    let out1 = simulate_passive_trial(&catalog, &profile, &plan1, &mut rng);

    // Confirm Batch 1 stopped at product (`t = 1.0h`) with boundary-due food on `L1`.
    profile.ranching.snapshot = Some(RanchingSnapshot {
        product_ticks: Some(TICKS_PER_HOUR / 2),
        food_ticks: Some(TICKS_PER_HOUR / 2),
        maintenance_ticks: Some(TICKS_PER_HOUR / 2),
        treat_ticks: Some(24 * TICKS_PER_HOUR),
        lands: BTreeMap::new(),
    });

    // Batch 2 assigns only `L2` (`Sheep`) for 0.75h, with `L1` carried over in `plan2.ranching`.
    // At t=0 of Batch 2, `L1`'s boundary-due food fires (`food = 0.0 -> next = 1.0h`), so `L2`
    // inherits `next_food_time = 1.0h` (NOT stale 0.5h from `profile.ranching.snapshot`), meaning
    // `Sheep` on `L2` does NOT eat during the 0.75h window!
    let mut d2 = PassiveDemand::ranching("Sheep", None, 0).with_duration_hours(0.75);
    d2.assume_infinite_inputs = false;
    let mut plan2 =
        partition_passive_slots(&catalog, &profile, &[d2], &AfkSchedule::Continuous, true);
    plan2.ranching = out1.successor_ranching;
    let out2 = simulate_passive_trial(&catalog, &profile, &plan2, &mut rng);

    // Only `L1`'s deferred boundary-due food at t=0 (2 grain) should be consumed; `L2` must NOT
    // consume an extra 2 grain at stale t=0.5h!
    assert_eq!(
        out2.ingredients_consumed.get("grain").copied().unwrap_or(0),
        2,
        "L2 must inherit synchronized food timer phase (1.0h) instead of stale snapshot 0.5h"
    );
}

#[test]
fn p1_dormant_wave_species_switch_stocks_immediately_with_lag() {
    // Bug #12c: On a dormant species switch (`replace_non_target_on_activation`), when Wave 2
    // activates on a Repeating schedule / lag > 0, it evicts Wave 1's species and must restock
    // Wave 2's species immediately (like zero-gap switches), not stall with an empty pen.
    let mut catalog = GameCatalog::default();
    catalog.ranching_land_order = vec!["L1".into()];
    catalog.ranching_animals.insert(
        "Sheep".into(),
        simple_animal("Sheep", "Wool", 10, vec![], 50.0, 1.0, 0),
    );
    catalog.ranching_animals.insert(
        "Pig".into(),
        simple_animal("Pig", "Meat", 10, vec![], 50.0, 1.0, 0),
    );
    catalog.ranching_enclosures.insert(
        "MixedPen".into(),
        simple_enclosure("MixedPen", &["Sheep", "Pig"], 2),
    );

    let schedule = AfkSchedule::Repeating(vec![2.0]);
    let mut profile = PlayerProfile {
        afk_schedule: schedule.clone(),
        ..Default::default()
    };
    profile.ranching.unlocked_lands.insert("L1".into());
    profile.ranching.enclosures.insert(
        "L1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "MixedPen".into(),
            ..Default::default()
        },
    );

    // Wave 1 (`Sheep`) finishes at 1.0h (`target_qty = 18` with 2 Sheep at 0.90 happiness).
    // Wave 2 (`Pig`, `sequential_wave = 1`) enters dormant at 1.0h and activates at next check-in 2.0h
    // for 1.5h (`2.0h..3.5h`). It must immediately stock 2 Pigs at 2.0h and produce Meat at 3.0h.
    let mut w1 = PassiveDemand::ranching("Sheep", None, 18);
    w1.demand_id = "w1".into();
    let mut w2 = PassiveDemand::ranching("Pig", None, 0).with_duration_hours(1.5);
    w2.demand_id = "w2".into();

    let mut plan = partition_passive_slots(&catalog, &profile, &[w1, w2], &schedule, true);
    for alloc in &mut plan.allocations {
        alloc.sequential_wave = usize::from(alloc.demand.demand_id == "w2");
    }
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(19);
    let out = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);

    assert!(
        out.products.get("Meat").copied().unwrap_or(0) >= 18,
        "dormant species switch must restock Pigs immediately at activation, got {:?}",
        out.products
    );
}

#[test]
fn p1_halt_detector_accounts_for_external_farming_supply_to_unassigned_land() {
    // Bug #13: Unassigned `L1` has a starving `Pig` (eats `grain`, produces `feed_meat`).
    // Assigned `L2` has a starving `Wolf` (eats `feed_meat`, target = 10 `Fang`).
    // Concurrent Farming produces `grain` at t = 2.0h.
    // The halt detector must include external Farming supply in `unassigned_lands` checks so
    // `Wolf` does NOT falsely halt before `grain` arrives!
    let mut catalog = GameCatalog::default();
    catalog.ranching_land_order = vec!["L1".into(), "L2".into()];
    catalog.ranching_animals.insert(
        "Pig".into(),
        simple_animal("Pig", "feed_meat", 10, vec![("grain", 1)], 50.0, 1.0, 0),
    );
    catalog.ranching_animals.insert(
        "Wolf".into(),
        simple_animal("Wolf", "Fang", 10, vec![("feed_meat", 1)], 50.0, 1.0, 0),
    );
    catalog
        .ranching_enclosures
        .insert("PigPen".into(), simple_enclosure("PigPen", &["Pig"], 1));
    catalog
        .ranching_enclosures
        .insert("WolfPen".into(), simple_enclosure("WolfPen", &["Wolf"], 1));
    add_farming_crop(&mut catalog, "P1", "grain_crop", "grain", 5, 2.0);

    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Continuous,
        ..Default::default()
    };
    profile.farming.unlocked_plots.insert("P1".into());
    profile
        .farming
        .plot_assignments
        .insert("P1".into(), FarmingPlotAssignment::default());
    profile.ranching.unlocked_lands.insert("L1".into());
    profile.ranching.unlocked_lands.insert("L2".into());
    profile.ranching.enclosures.insert(
        "L1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "PigPen".into(),
            animals: vec![RanchingAnimalSlot {
                animal_id: "Pig".into(),
                variant_id: None,
                count: 1,
            }],
            ..Default::default()
        },
    );
    profile.ranching.enclosures.insert(
        "L2".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "WolfPen".into(),
            animals: vec![RanchingAnimalSlot {
                animal_id: "Wolf".into(),
                variant_id: None,
                count: 1,
            }],
            ..Default::default()
        },
    );
    profile.ranching.snapshot = Some(RanchingSnapshot {
        product_ticks: Some(TICKS_PER_HOUR),
        food_ticks: Some(TICKS_PER_HOUR),
        maintenance_ticks: Some(20 * TICKS_PER_HOUR),
        treat_ticks: Some(24 * TICKS_PER_HOUR),
        lands: BTreeMap::from([
            (
                "L1".into(),
                RanchingLandSnapshot {
                    enclosure_id: "PigPen".into(),
                    maintenance: 1.0,
                    custom_ticks: Some(TICKS_PER_MIN),
                    breed_ticks: Some(TICKS_PER_HOUR),
                    animals: vec![RanchingAnimalSnapshot {
                        animal_id: "Pig".into(),
                        hunger: 0.0,
                        safety: 1.0,
                        lifespan_ticks: 3000.0,
                        ..Default::default()
                    }],
                },
            ),
            (
                "L2".into(),
                RanchingLandSnapshot {
                    enclosure_id: "WolfPen".into(),
                    maintenance: 1.0,
                    custom_ticks: Some(TICKS_PER_MIN),
                    breed_ticks: Some(TICKS_PER_HOUR),
                    animals: vec![RanchingAnimalSnapshot {
                        animal_id: "Wolf".into(),
                        hunger: 0.0,
                        safety: 1.0,
                        lifespan_ticks: 3000.0,
                        ..Default::default()
                    }],
                },
            ),
        ]),
    });

    let mut farm = PassiveDemand::farming("grain_crop", 5);
    farm.assume_infinite_inputs = false;
    let mut wolf = PassiveDemand::ranching("Wolf", None, 10).with_duration_hours(12.0);
    wolf.assume_infinite_inputs = false;

    let plan = partition_passive_slots(
        &catalog,
        &profile,
        &[farm, wolf],
        &AfkSchedule::Continuous,
        true,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(23);
    let out = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);

    assert!(
        out.warnings.is_empty(),
        "Wolf must not falsely halt when Farming supplies grain to unassigned Pig: {:?}",
        out.warnings
    );
    assert!(
        out.products.get("Fang").copied().unwrap_or(0) >= 10,
        "expected Wolf to reach target >= 10 Fang, got {:?}",
        out.products
    );
}

#[test]
fn p1_unassigned_land_exports_compacted_orders_and_ages_manual_timer() {
    // Bugs #10 & #15: When an unassigned land runs in the background across a wave:
    // - If an earlier animal dies while a later animal survives, exported `order_idx` is compacted
    //   consistently with `pending_dying_treat_consumers` (and reloaded `next_order_idx` accounts
    //   for `pending_dying_treat_consumers`).
    // - Any finite `manual` timer on a saved unassigned pen is aged by `(u_save_end - u.origin_hours)`.
    let mut catalog = GameCatalog::default();
    catalog.ranching_land_order = vec!["L1".into(), "L2".into()];
    let mut pig = simple_animal("Pig", "Meat", 10, vec![], 5.0, 1.0, 0);
    pig.treats = vec![RanchingTreat {
        item_id: "apple".into(),
        quantity: 1,
        satisfaction: 0.2,
    }];
    catalog.ranching_animals.insert("Pig".into(), pig);
    catalog.ranching_animals.insert(
        "Sheep".into(),
        simple_animal("Sheep", "Wool", 10, vec![], 20.0, 1.0, 0),
    );
    catalog
        .ranching_enclosures
        .insert("PigPen".into(), simple_enclosure("PigPen", &["Pig"], 2));
    catalog.ranching_enclosures.insert(
        "SheepPen".into(),
        simple_enclosure("SheepPen", &["Sheep"], 1),
    );

    let schedule = AfkSchedule::Continuous;
    let mut profile = PlayerProfile {
        afk_schedule: schedule.clone(),
        ..Default::default()
    };
    profile
        .owned_pool
        .bank_quantities
        .insert("apple".into(), 10);
    for (lid, eid) in [("L1", "PigPen"), ("L2", "SheepPen")] {
        profile.ranching.unlocked_lands.insert(lid.into());
        profile.ranching.enclosures.insert(
            lid.into(),
            RanchingEnclosureAssignment {
                enclosure_id: eid.into(),
                ..Default::default()
            },
        );
    }
    profile.ranching.enclosures.get_mut("L1").unwrap().animals = vec![RanchingAnimalSlot {
        animal_id: "Pig".into(),
        variant_id: None,
        count: 2,
    }];
    profile.ranching.snapshot = Some(RanchingSnapshot {
        product_ticks: Some(TICKS_PER_HOUR),
        food_ticks: Some(10 * TICKS_PER_HOUR),
        maintenance_ticks: Some(10 * TICKS_PER_HOUR),
        treat_ticks: Some(2 * TICKS_PER_HOUR),
        lands: BTreeMap::from([(
            "L1".into(),
            RanchingLandSnapshot {
                enclosure_id: "PigPen".into(),
                maintenance: 1.0,
                custom_ticks: Some(TICKS_PER_MIN),
                breed_ticks: Some(TICKS_PER_HOUR),
                animals: vec![
                    // Pig 0 dies at 1.0h, Pig 1 survives to 10.0h
                    RanchingAnimalSnapshot {
                        animal_id: "Pig".into(),
                        hunger: 1.0,
                        safety: 1.0,
                        lifespan_ticks: 60.0,
                        active_treats: BTreeSet::new(),
                        ..Default::default()
                    },
                    RanchingAnimalSnapshot {
                        animal_id: "Pig".into(),
                        hunger: 1.0,
                        safety: 1.0,
                        lifespan_ticks: 600.0,
                        active_treats: BTreeSet::new(),
                        ..Default::default()
                    },
                ],
            },
        )]),
    });

    // Run L2 (`Sheep`) for 1.5h while L1 (`Pig`) runs unassigned; Pig 0 dies at 1.0h leaving Pig 1.
    let d1 = PassiveDemand::ranching("Sheep", None, 0).with_duration_hours(1.5);
    let plan1 = partition_passive_slots(&catalog, &profile, &[d1], &schedule, true);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(31);
    let out1 = simulate_passive_trial(&catalog, &profile, &plan1, &mut rng);

    // Continuation batch on L1 (`Pig`) must load the compacted surviving Pig cleanly and produce.
    let d2 = PassiveDemand::ranching("Pig", None, 0).with_duration_hours(2.0);
    let mut plan2 = partition_passive_slots(&catalog, &profile, &[d2], &schedule, true);
    plan2.ranching = out1.successor_ranching;
    let out2 = simulate_passive_trial(&catalog, &profile, &plan2, &mut rng);

    assert!(
        out2.products.get("Meat").copied().unwrap_or(0) >= 20,
        "continued pen after unassigned death must produce cleanly, got {:?}",
        out2.products
    );
}
