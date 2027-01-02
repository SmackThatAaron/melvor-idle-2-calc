#![allow(clippy::field_reassign_with_default)]

//! Wave 6 P2 regression tests for `crates/mi2-sim/src/passive.rs`.

use std::collections::{BTreeMap, BTreeSet};

use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, FarmingPlotAssignment, PlayerProfile,
    RanchingAnimalSlot, RanchingAnimalSnapshot, RanchingEnclosureAssignment, RanchingLandSnapshot,
    RanchingSnapshot, SkillLoadout,
};
use mi2_data::{
    ComponentModifier, CompostCapability, CostBundle, CurrencyQty, FarmingCategory, FarmingPlot,
    FarmingRecipe, GameCatalog, Item, ItemCapabilities, ItemQty, ModifierBundle,
    PackSatisfactionBonus, RanchingAnimal, RanchingEnclosure, StatKey, ToolbeltCapability,
    TypedData,
};
use mi2_sim::passive::{
    PassiveDemand, PassiveTarget, RANCHING_PET_COOLDOWN_HOURS, partition_passive_slots,
    simulate_passive_trial,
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

#[allow(clippy::too_many_arguments)]
fn add_farming_crop(
    catalog: &mut GameCatalog,
    plot_id: &str,
    recipe_id: &str,
    product_id: &str,
    product_qty: i64,
    grow_hours: f64,
    can_compost: bool,
    auto_wine_qty: i64,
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
            can_compost,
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
            automation_costs: if auto_wine_qty > 0 {
                CostBundle {
                    items: vec![ItemQty {
                        item_id: "Wine".into(),
                        quantity: auto_wine_qty,
                    }],
                    currencies: vec![],
                }
            } else {
                CostBundle::default()
            },
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: None,
            can_compost: Some(can_compost),
            attracts_disease: None,
            attracts_pests: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
}

#[test]
fn p2_1_target_auto_buy_failure_continuous_lag_schedules_manual_rebuy() {
    // P2 #1: When target `auto_buy` fails in Continuous mode with `lag > 0`, `pending_manual_rebuy`
    // must be scheduled at `next_t + lag` so arriving external stock can restock the pen at that
    // delayed manual check-in rather than stalling permanently.
    let mut catalog = GameCatalog::default();
    catalog.ranching_land_order = vec!["L1".into()];
    for id in ["Meat", "seed_token"] {
        catalog.items.insert(id.into(), basic_item(id));
    }
    let mut pig = simple_animal("Pig", "Meat", 10, vec![], 5.0, 1.0, 0);
    pig.purchase_costs = CostBundle {
        items: vec![ItemQty {
            item_id: "seed_token".into(),
            quantity: 1,
        }],
        currencies: vec![],
    };
    catalog.ranching_animals.insert("Pig".into(), pig);
    catalog
        .ranching_enclosures
        .insert("Pen".into(), simple_enclosure("Pen", &["Pig"], 1));
    add_farming_crop(
        &mut catalog,
        "P1",
        "token_crop",
        "seed_token",
        1,
        1.25,
        false,
        0,
    );

    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Continuous,
        ..Default::default()
    };
    profile.ranching.manual_checkin_lag_hours = 0.5;
    profile.farming.manual_checkin_lag_hours = 0.0;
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
            auto_buy_animals: BTreeSet::from(["Pig".into()]),
            ..Default::default()
        },
    );
    // Initial Pig dies at t = 1.0h; stock has 0 `seed_token` at t = 1.0h so auto-buy fails.
    // Farming delivers 1 `seed_token` at t = 1.25h, before delayed manual check-in at t = 1.5h.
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
                    lifespan_ticks: 60.0,
                    ..Default::default()
                }],
            },
        )]),
    });

    let mut farm = PassiveDemand::farming("token_crop", 1);
    farm.assume_infinite_inputs = false;
    let mut ranch = PassiveDemand::ranching("Pig", None, 0).with_duration_hours(3.0);
    ranch.assume_infinite_inputs = false;

    let plan = partition_passive_slots(
        &catalog,
        &profile,
        &[farm, ranch],
        &AfkSchedule::Continuous,
        true,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
    let out = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);

    assert_eq!(
        out.ingredients_consumed
            .get("seed_token")
            .copied()
            .unwrap_or(0),
        1,
        "delayed manual check-in at t=1.5h must consume seed_token to rebuy Pig"
    );
    assert!(
        out.products.get("Meat").copied().unwrap_or(0) >= 27,
        "rebought Pig must produce at t=2.0h and t=3.0h (total >= 27 Meat), got {:?}",
        out.products
    );
}

#[test]
fn p2_2_unassigned_breed_pre_activate_window_uses_unassigned_tracker_loadout() {
    // P2 #2: During `pre_activate_window` (`batch` is empty), `run_unassigned_breed!` must look up
    // `unassigned_tracker_idx` in `sim_post_depletion_loadouts` (not `batch.first()`), so a
    // Pass-1 depletion of a `FlatHappiness` consumable on `unassigned_tracker_idx` immediately
    // updates breeding happiness for unassigned lands.
    let mut catalog = GameCatalog::default();
    catalog.ranching_land_order = vec!["L1".into(), "L2".into(), "L3".into()];
    for id in ["Meat", "Wool", "Herb", "Fang"] {
        catalog.items.insert(id.into(), basic_item(id));
    }

    // 1-charge Ranching consumable that adds -6000 FlatHappiness while active.
    // Sheep has a pack bonus making base happiness 5000.96 -> 100% deterministic breed chance
    // (`0.0001 * 2 * 5000.96 > 1.0`) when SadCharm is depleted, vs 0.0 (< 0.75, 0% breed chance)
    // while SadCharm is active.
    let mut sad_charm = basic_item("SadCharm");
    sad_charm.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:RanchingUtility".into(),
        requirements: vec![],
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:RanchingAction".into(),
                    name: "FlatHappiness".into(),
                },
                value: -6_000.0,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            combat_effect: vec![],
        }),
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:GainExperience".into(),
            data: serde_json::json!({}),
        }],
    });
    catalog.items.insert("SadCharm".into(), sad_charm);

    catalog.ranching_animals.insert(
        "Pig".into(),
        simple_animal("Pig", "Meat", 10, vec![], 50.0, 10.0, 0),
    );
    let mut sheep = simple_animal("Sheep", "Wool", 10, vec![], 50.0, 1.0, 0);
    sheep.pack_satisfaction_bonuses = vec![PackSatisfactionBonus {
        id: "pack2".into(),
        animal_count: 2,
        satisfaction: 12_500.0,
    }];
    catalog.ranching_animals.insert("Sheep".into(), sheep);
    catalog.ranching_animals.insert(
        "Wolf".into(),
        simple_animal("Wolf", "Fang", 10, vec![], 50.0, 1.0, 0),
    );
    catalog
        .ranching_enclosures
        .insert("PigPen".into(), simple_enclosure("PigPen", &["Pig"], 1));
    catalog.ranching_enclosures.insert(
        "SheepPen".into(),
        simple_enclosure("SheepPen", &["Sheep"], 3),
    );
    catalog
        .ranching_enclosures
        .insert("WolfPen".into(), simple_enclosure("WolfPen", &["Wolf"], 1));
    add_farming_crop(&mut catalog, "P1", "herb_crop", "Herb", 1, 0.5, false, 0);

    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Continuous,
        ..Default::default()
    };
    profile.farming.unlocked_plots.insert("P1".into());
    profile
        .farming
        .plot_assignments
        .insert("P1".into(), FarmingPlotAssignment::default());
    profile
        .owned_pool
        .bank_quantities
        .insert("SadCharm".into(), 1);
    profile
        .owned_pool
        .consumable_quantities
        .insert("SadCharm".into(), 1);
    profile.skill_loadouts.insert(
        "MelvorBase:Ranching".into(),
        SkillLoadout {
            extra_consumables: BTreeMap::from([(
                "MelvorBase:RanchingUtility".into(),
                ConsumableSlotConfig::new("SadCharm", DepletionMode::Deplete),
            )]),
            ..Default::default()
        },
    );
    // Unlock L1 (1 Pig dying at t = 1.0h with auto_buy), L2 (2 Sheep, limit 3, breed_ticks = 1.0h),
    // and L3 (Wolf, Wave 1 starting after Farming finishes at t = 1.5h -> `pre_activate_window`
    // covers `0.0..1.5h` with `batch` empty!).
    for (lid, eid) in [("L1", "PigPen"), ("L2", "SheepPen"), ("L3", "WolfPen")] {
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
        count: 1,
    }];
    profile
        .ranching
        .enclosures
        .get_mut("L1")
        .unwrap()
        .auto_buy_animals
        .insert("Pig".into());
    profile.ranching.enclosures.get_mut("L2").unwrap().animals = vec![RanchingAnimalSlot {
        animal_id: "Sheep".into(),
        variant_id: None,
        count: 2,
    }];
    profile.ranching.snapshot = Some(RanchingSnapshot {
        product_ticks: Some(10 * TICKS_PER_HOUR),
        food_ticks: Some(10 * TICKS_PER_HOUR),
        maintenance_ticks: Some(10 * TICKS_PER_HOUR),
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
                        hunger: 1.0,
                        safety: 1.0,
                        lifespan_ticks: 1.0, // dies on minute 1 (1/60h) -> auto-rebuy depletes SadCharm!
                        ..Default::default()
                    }],
                },
            ),
            (
                "L2".into(),
                RanchingLandSnapshot {
                    enclosure_id: "SheepPen".into(),
                    maintenance: 1.0,
                    custom_ticks: Some(TICKS_PER_MIN),
                    breed_ticks: Some(TICKS_PER_MIN), // fires at minute 1 right after L1.Custom!
                    animals: vec![
                        RanchingAnimalSnapshot {
                            animal_id: "Sheep".into(),
                            hunger: 1.0,
                            safety: 1.0,
                            lifespan_ticks: 3000.0,
                            ..Default::default()
                        },
                        RanchingAnimalSnapshot {
                            animal_id: "Sheep".into(),
                            hunger: 1.0,
                            safety: 1.0,
                            lifespan_ticks: 3000.0,
                            ..Default::default()
                        },
                    ],
                },
            ),
        ]),
    });

    // Make Sheep costly so the post-check Sheep demand cannot manually buy a 3rd Sheep if L2
    // failed to breed during `pre_activate_window`.
    catalog
        .ranching_animals
        .get_mut("Sheep")
        .unwrap()
        .purchase_costs
        .currencies
        .push(CurrencyQty {
            currency_id: GP.into(),
            quantity: 1_000_000,
        });
    catalog
        .farming_recipes
        .get_mut("herb_crop")
        .unwrap()
        .base_interval = 1.5 * 3_600_000.0;

    let mut farm = PassiveDemand::farming("herb_crop", 1);
    farm.assume_infinite_inputs = false;
    let mut wolf = PassiveDemand::ranching("Wolf", None, 0).with_duration_hours(0.5);
    wolf.assume_infinite_inputs = false;

    let mut plan = partition_passive_slots(
        &catalog,
        &profile,
        &[farm, wolf],
        &AfkSchedule::Continuous,
        true,
    );
    for alloc in &mut plan.allocations {
        if matches!(alloc.demand.target, PassiveTarget::Ranching { .. }) {
            alloc.sequential_wave = 1;
        }
    }

    // Subcase A (`pre_activate_window` with empty `batch`): L1 auto-rebuy at t = 1.0h depletes
    // `SadCharm` on `unassigned_tracker_idx`, lifting L2's Sheep happiness from 0.0 to 5000.96
    // so L2 breeds a 3rd Sheep during `pre_activate_window`.
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(1);
    let out = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);
    let mut d_check = PassiveDemand::ranching("Sheep", None, 0).with_duration_hours(1.0);
    d_check.assume_infinite_inputs = false;
    let mut p_check = partition_passive_slots(
        &catalog,
        &profile,
        &[d_check],
        &AfkSchedule::Continuous,
        true,
    );
    p_check.ranching = out.successor_ranching;
    let out_check = simulate_passive_trial(&catalog, &profile, &p_check, &mut rng);
    let sheep_mins = out_check
        .ranching_animal_minutes_alive
        .get("Sheep")
        .copied()
        .unwrap_or(0);
    assert_eq!(
        sheep_mins, 180,
        "expected 3 Sheep (180 animal-minutes) after L2 bred during pre_activate_window using unassigned_tracker_idx post-depletion loadout, got {sheep_mins}"
    );

    // Subcase B (horizon deferred auto-rebuy -> `sim_post_depletion_loadouts`): Wolf runs 0..1m
    // on L3 so at exact horizon t = 1/60h, L1.Custom pops before L2.Breed and defers
    // `pending_auto_rebuys`; `compute_deferred_breed_context!` depletes `SadCharm` on
    // `unassigned_tracker_idx` and `run_unassigned_breed!` uses `u_post_lo` to breed L2's 3rd Sheep.
    let mut wolf_1m = PassiveDemand::ranching("Wolf", None, 0).with_duration_hours(1.0 / 60.0);
    wolf_1m.assume_infinite_inputs = false;
    let plan_b = partition_passive_slots(
        &catalog,
        &profile,
        &[wolf_1m],
        &AfkSchedule::Continuous,
        true,
    );
    let mut rng_b = Xoshiro256PlusPlus::seed_from_u64(1);
    let out_b = simulate_passive_trial(&catalog, &profile, &plan_b, &mut rng_b);
    let mut p_check_b = partition_passive_slots(
        &catalog,
        &profile,
        &[PassiveDemand {
            assume_infinite_inputs: false,
            ..PassiveDemand::ranching("Sheep", None, 0).with_duration_hours(1.0)
        }],
        &AfkSchedule::Continuous,
        true,
    );
    p_check_b.ranching = out_b.successor_ranching;
    let out_check_b = simulate_passive_trial(&catalog, &profile, &p_check_b, &mut rng_b);
    let sheep_mins_b = out_check_b
        .ranching_animal_minutes_alive
        .get("Sheep")
        .copied()
        .unwrap_or(0);
    assert_eq!(
        sheep_mins_b, 180,
        "expected 3 Sheep (180 animal-minutes) after horizon deferred auto-rebuy depleted SadCharm for run_unassigned_breed!, got {sheep_mins_b}"
    );
}

#[test]
fn p2_3_early_finish_records_product_ticks_in_harvests_completed() {
    // P2 #3: If a dormant wave's `just_activated` tick runs a product tick at `active_start_hours`
    // before failing initial purchase (`early_finish = Some(active_start_hours)`),
    // `runs[d_idx].product_ticks` must still be recorded into `outcome.harvests_completed`.
    let mut catalog = GameCatalog::default();
    catalog.ranching_land_order = vec!["L1".into()];
    for id in ["Wool", "Meat"] {
        catalog.items.insert(id.into(), basic_item(id));
    }
    catalog.ranching_animals.insert(
        "Sheep".into(),
        simple_animal("Sheep", "Wool", 10, vec![], 50.0, 0.5, 0),
    );
    catalog.ranching_animals.insert(
        "Pig".into(),
        simple_animal("Pig", "Meat", 10, vec![], 50.0, 1.0, 1_000_000),
    );
    catalog.ranching_enclosures.insert(
        "MixedPen".into(),
        simple_enclosure("MixedPen", &["Sheep", "Pig"], 1),
    );

    let schedule = AfkSchedule::Repeating(vec![1.0]);
    let mut profile = PlayerProfile {
        afk_schedule: schedule.clone(),
        ..Default::default()
    };
    // 0 GP in bank: Wave 2 (`Pig`, 1_000_000 GP) cannot buy its initial Pig at t = 1.0h.
    profile.ranching.unlocked_lands.insert("L1".into());
    profile.ranching.enclosures.insert(
        "L1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "MixedPen".into(),
            ..Default::default()
        },
    );

    // Wave 1 (`Sheep`): reaches target 9 Wool at t = 0.5h (1 product tick).
    // Wave 2 (`Pig`, `sequential_wave = 1`): dormant during 0.5h..1.0h, activates at t = 1.0h.
    // At t = 1.0h, Step 1 fires the product tick for the surviving Sheep (`product_ticks = 1` for
    // `pig_w2`), then `just_activated` evicts Sheep, fails to buy Pig (0 GP), and sets
    // `early_finish = Some(1.0)`.
    let mut w1 = PassiveDemand::ranching("Sheep", None, 9);
    w1.demand_id = "sheep_w1".into();
    let mut w2 = PassiveDemand::ranching("Pig", None, 0).with_duration_hours(2.0);
    w2.demand_id = "pig_w2".into();
    w2.assume_infinite_inputs = false;

    let mut plan = partition_passive_slots(&catalog, &profile, &[w1, w2], &schedule, true);
    for alloc in &mut plan.allocations {
        alloc.sequential_wave = usize::from(alloc.demand.demand_id == "pig_w2");
    }
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(7);
    let out = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);

    assert!(
        out.warnings
            .iter()
            .any(|w| w.contains("pig_w2") && w.contains("insufficient finite stock")),
        "expected early_finish warning for pig_w2, got {:?}",
        out.warnings
    );
    assert_eq!(
        out.harvests_completed.get("pig_w2").copied().unwrap_or(0),
        1,
        "early_finish must record product_ticks fired on just_activated tick into harvests_completed"
    );
}

#[test]
fn p2_4_deferred_pet_aged_one_tick_cleared_after_dormant_gap() {
    // P2 #4: A newborn bred at a Trial 1 horizon (`BreedTimer` before `CustomTick`, setting
    // `deferred_pet_aged_one_tick = true`) that then sits through a dormant gap before being
    // petted in Trial 2 must NOT have its post-pet cooldown shifted 1 minute early.
    let mut catalog = GameCatalog::default();
    catalog.ranching_land_order = vec!["L1".into(), "L2".into()];
    for id in ["Wool", "Meat"] {
        catalog.items.insert(id.into(), basic_item(id));
    }
    let mut dog = simple_animal("Dog", "Wool", 10, vec![], 200.0, 200.0, 1_000_000);
    dog.requires_pets = true;
    // Pack bonus lifts happiness so breeding at t = 1.0h is 100% deterministic.
    dog.pack_satisfaction_bonuses = vec![PackSatisfactionBonus {
        id: "pack2".into(),
        animal_count: 2,
        satisfaction: 12_500.0,
    }];
    catalog.ranching_animals.insert("Dog".into(), dog);
    catalog.ranching_animals.insert(
        "Pig".into(),
        simple_animal("Pig", "Meat", 10, vec![], 200.0, 0.5, 0),
    );
    catalog
        .ranching_enclosures
        .insert("DogPen".into(), simple_enclosure("DogPen", &["Dog"], 3));
    catalog
        .ranching_enclosures
        .insert("PigPen".into(), simple_enclosure("PigPen", &["Pig"], 1));

    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Continuous,
        ..Default::default()
    };
    for (lid, eid) in [("L1", "DogPen"), ("L2", "PigPen")] {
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
        animal_id: "Dog".into(),
        variant_id: None,
        count: 2,
    }];
    // 2 already-petted adult Dogs on L1; `breed_ticks = 1.0h` aligns with `custom_ticks` at
    // t = 1.0h with BreedTimer ordered BEFORE CustomTick (custom_ticks = 1 min, pet_ticks = 2880m).
    // Wait: in `LandTimerQueue`, at t = 1.0h, `BreedTimer` and `CustomTick` tie; let's check
    // snapshot seeding order (or pick breed_ticks = TICKS_PER_HOUR and custom_ticks = TICKS_PER_MIN):
    // when BreedTimer fires before CustomTick at horizon t = 1.0h, the newborn gets
    // `deferred_pet_aged_one_tick = true`.
    profile.ranching.snapshot = Some(RanchingSnapshot {
        product_ticks: Some(200 * TICKS_PER_HOUR),
        food_ticks: Some(200 * TICKS_PER_HOUR),
        maintenance_ticks: Some(200 * TICKS_PER_HOUR),
        treat_ticks: Some(200 * TICKS_PER_HOUR),
        lands: BTreeMap::from([(
            "L1".into(),
            RanchingLandSnapshot {
                enclosure_id: "DogPen".into(),
                maintenance: 1.0,
                custom_ticks: Some(TICKS_PER_MIN),
                breed_ticks: Some(TICKS_PER_HOUR),
                animals: vec![
                    RanchingAnimalSnapshot {
                        animal_id: "Dog".into(),
                        hunger: 1.0,
                        safety: 1.0,
                        wants_pets: false,
                        pet_count: 1,
                        pet_ticks: (RANCHING_PET_COOLDOWN_HOURS * 60.0),
                        lifespan_ticks: 12_000.0,
                        ..Default::default()
                    },
                    RanchingAnimalSnapshot {
                        animal_id: "Dog".into(),
                        hunger: 1.0,
                        safety: 1.0,
                        wants_pets: false,
                        pet_count: 1,
                        pet_ticks: (RANCHING_PET_COOLDOWN_HOURS * 60.0),
                        lifespan_ticks: 12_000.0,
                        ..Default::default()
                    },
                ],
            },
        )]),
    });

    // Trial 1 (`0..1.0h`, Dog on L1, 0 GP so no startup buy!) deterministically breeds a 3rd Dog
    // at horizon t = 1.0h with BreedTimer before CustomTick (`deferred_pet_aged_one_tick = true`).
    let mut d1 = PassiveDemand::ranching("Dog", None, 0).with_duration_hours(1.0);
    d1.assume_infinite_inputs = false;
    let plan1 = partition_passive_slots(&catalog, &profile, &[d1], &AfkSchedule::Continuous, true);
    let mut rng1 = Xoshiro256PlusPlus::seed_from_u64(1);
    let out1 = simulate_passive_trial(&catalog, &profile, &plan1, &mut rng1);
    assert!(
        out1.xp_by_skill
            .get("MelvorBase:Ranching")
            .copied()
            .unwrap_or(0.0)
            >= 10.0,
        "expected Trial 1 to breed a 3rd Dog at horizon t = 1.0h (birth XP >= 10), got {:?}",
        out1.xp_by_skill
    );
    // Sanity check: the newborn was NOT petted during Trial 1 (`at_horizon`).
    assert_eq!(out1.ranching_pets, 0);

    // Trial 2: Wave 0 (`Pig` on L2) runs for 0.5h (0.0h..0.5h).
    // Wave 1 (`Dog` on L1, `sequential_wave = 1`) sits DORMANT during 0.0h..0.5h, activates at
    // t = 0.5h (where Step 6 pets the newborn Dog for the 1st time!), and runs for
    // `RANCHING_PET_COOLDOWN_HOURS - 0.5 / 60.0` (47h 59m 30s, i.e., 30s BEFORE the true 48h
    // cooldown expires at 48.5h, but 30s AFTER the buggy 47h 59m shifted cooldown at 48h 29m!).
    // Note: the two original adult Dogs started Trial 1 with 48h pet cooldown -> 47h remaining at
    // Trial 2 t = 0.0h -> they get petted ONCE each at t = 47.0h (2 pets total).
    // The newborn Dog gets petted ONCE at t = 0.5h (activation), and must NOT be petted a 2nd
    // time before t = 48.5h - 30s! So total pets for `dog_w2` MUST be exactly 3 (not 4)!
    let mut w1 = PassiveDemand::ranching("Pig", None, 0).with_duration_hours(0.5);
    w1.demand_id = "pig_w1".into();
    let mut w2 = PassiveDemand::ranching("Dog", None, 0)
        .with_duration_hours(RANCHING_PET_COOLDOWN_HOURS - 0.5 / 60.0);
    w2.demand_id = "dog_w2".into();
    w2.assume_infinite_inputs = false;

    let mut plan2 = partition_passive_slots(
        &catalog,
        &profile,
        &[w1, w2],
        &AfkSchedule::Continuous,
        true,
    );
    for alloc in &mut plan2.allocations {
        alloc.sequential_wave = usize::from(alloc.demand.demand_id == "dog_w2");
    }
    plan2.ranching = out1.successor_ranching;

    let mut rng2 = Xoshiro256PlusPlus::seed_from_u64(99);
    let out2 = simulate_passive_trial(&catalog, &profile, &plan2, &mut rng2);

    let dog_pets = out2.ranching_pets;
    assert_eq!(
        dog_pets, 3,
        "expected exactly 3 pets (1 for newborn at t=0.5h + 2 for adults at t=47.0h); a 4th pet indicates 1-min premature cooldown shift from stale deferred_pet_aged_one_tick"
    );
}

#[test]
fn p2_5_farming_manual_harvest_auto_compost_missing_wine_allows_manual_compost() {
    // P2 #5: On `was_manual_harvest == true` with `auto_compost == true`, if auto-compost fails
    // because automation Wine is missing (not because compost is missing), manual replant at that
    // same check-in must still apply manual compost from stock (matching delayed manual replant).
    let mut catalog = GameCatalog::default();
    for id in ["Herb", "Wine"] {
        catalog.items.insert(id.into(), basic_item(id));
    }
    let mut compost = basic_item("SuperCompost");
    compost.capabilities.compost = Some(CompostCapability {
        compost_modifier_template: vec![ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:FarmingAction".into(),
                name: "PercentProductQuantity".into(),
            },
            value: 0.50,
            local_context: None,
            from_context: None,
            condition: None,
            scaling: None,
        }],
    });
    catalog.items.insert("SuperCompost".into(), compost);
    add_farming_crop(&mut catalog, "P1", "herb_crop", "Herb", 10, 1.0, true, 1);

    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::Continuous,
        ..Default::default()
    };
    profile.farming.unlocked_plots.insert("P1".into());
    profile.farming.plot_assignments.insert(
        "P1".into(),
        FarmingPlotAssignment {
            recipe_id: None,
            providing_bonuses: false,
            compost_item_id: Some("SuperCompost".into()),
            auto_harvest: false,
            auto_plant: false,
            auto_compost: true,
            auto_water: false,
            ..Default::default()
        },
    );
    // 0 Wine (so auto-compost cannot pay automation cost), 10 SuperCompost in bank!
    profile
        .owned_pool
        .bank_quantities
        .insert("SuperCompost".into(), 10);

    let mut demand = PassiveDemand::farming("herb_crop", 0)
        .with_compost(Some("SuperCompost".into()))
        .with_duration_hours(2.5);
    demand.assume_infinite_inputs = false;

    let plan = partition_passive_slots(
        &catalog,
        &profile,
        &[demand.clone()],
        &AfkSchedule::Continuous,
        true,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(11);
    let out = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);

    // Plant #1 at t=0.0h (manual), Plant #2 at t=1.0h (manual harvest + manual replant fallback),
    // Plant #3 at t=2.0h (manual harvest + manual replant fallback) => 3 SuperCompost consumed!
    assert_eq!(
        out.compost_consumed
            .get("SuperCompost")
            .copied()
            .unwrap_or(0),
        3,
        "manual replant after manual harvest must manually apply SuperCompost when auto-compost lacks Wine"
    );
    assert_eq!(
        out.automation_items_consumed
            .get("Wine")
            .copied()
            .unwrap_or(0),
        0,
        "no Wine should be consumed when 0 Wine is banked"
    );
    // Both harvests (t=1.0h and t=2.0h) should receive the +50% compost yield bonus (15 each = 30).
    assert_eq!(
        out.products.get("Herb").copied().unwrap_or(0),
        30,
        "replanted crop must receive compost yield bonus (15 * 2 = 30 Herb)"
    );

    // Negative control: when Wine IS available (2 Wine) and SuperCompost is 0, auto-compost pays
    // Wine and fails for lack of compost without consuming any compost.
    let mut profile_wine = profile.clone();
    profile_wine
        .owned_pool
        .bank_quantities
        .insert("SuperCompost".into(), 0);
    profile_wine
        .owned_pool
        .bank_quantities
        .insert("Wine".into(), 2);
    let out_wine = simulate_passive_trial(&catalog, &profile_wine, &plan, &mut rng);
    assert_eq!(
        out_wine
            .compost_consumed
            .get("SuperCompost")
            .copied()
            .unwrap_or(0),
        0
    );
    assert_eq!(
        out_wine
            .automation_items_consumed
            .get("Wine")
            .copied()
            .unwrap_or(0),
        2
    );
}
