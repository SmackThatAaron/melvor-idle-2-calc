use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, PlayerProfile, RanchingAnimalSlot, RanchingEnclosureAssignment, SavedGrainMill,
};
use mi2_data::{
    ArtisanRecipe, ChanceItemQty, ComponentModifier, CostBundle, CurrencyQty, GameCatalog,
    GrainMill, GrainMillRecipe, Item, ItemCapabilities, ItemQty, MiningRecipe, RanchingAnimal,
    RanchingAnimalVariant, RanchingEnclosure, RanchingLand, RanchingTreat, RanchingVariantRef,
    SacrificialAnvilRewardMode, StatKey, WeightedItemDrop,
};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::passive::{
    BASE_GRAIN_MILL_INTERVAL_MS, PassiveDemand, partition_passive_slots, simulate_passive_trial,
};
use mi2_sim::runner::{SimJobToken, SimRunner};
use mi2_sim::skills::ProgressionMode;
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

fn make_item(id: &str, sell_gp: i64) -> Item {
    Item {
        id: id.to_string(),
        display_name: id.to_string(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".to_string(),
            quantity: sell_gp,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: Vec::new(),
        ignore_completion: false,
    }
}

fn make_ranching_fixture() -> GameCatalog {
    let mut catalog = GameCatalog::default();
    for id in [
        "MelvorBase:Egg",
        "MelvorBase:Milk",
        "MelvorBase:Grain",
        "MelvorBase:Apple",
        "MelvorBase:NormalLog",
    ] {
        catalog.items.insert(id.to_string(), make_item(id, 10));
    }

    catalog.ranching_lands.insert(
        "MelvorBase:Land1".to_string(),
        RanchingLand {
            id: "MelvorBase:Land1".to_string(),
            display_name: "Land 1".to_string(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.ranching_land_order = vec!["MelvorBase:Land1".to_string()];

    catalog.ranching_enclosures.insert(
        "MelvorBase:MixedPen".to_string(),
        RanchingEnclosure {
            id: "MelvorBase:MixedPen".to_string(),
            display_name: "Mixed Pen".to_string(),
            icon: String::new(),
            animals: vec![
                "MelvorBase:Chicken".to_string(),
                "MelvorBase:Cow".to_string(),
            ],
            animal_limit: 2,
            costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:NormalLog".to_string(),
                    quantity: 1000,
                }],
                currencies: Vec::new(),
            },
            upgrades_to: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );

    // Calf base variant doubles lifespan (+100% PercentLifespanInterval) vs unvariated adult stats.
    catalog.ranching_animal_variants.insert(
        "MelvorBase:Calf".to_string(),
        RanchingAnimalVariant {
            id: "MelvorBase:Calf".to_string(),
            display_name: "Calf".to_string(),
            icon: String::new(),
            requirements: Vec::new(),
            self_bonuses: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:RanchingAction".to_string(),
                    name: "PercentLifespanInterval".to_string(),
                },
                value: 1.0,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Ranching", "Component": "Passive" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            global_bonuses: None,
        },
    );
    catalog.ranching_animal_variants.insert(
        "MelvorBase:AdultCow".to_string(),
        RanchingAnimalVariant {
            id: "MelvorBase:AdultCow".to_string(),
            display_name: "Adult Cow".to_string(),
            icon: String::new(),
            requirements: Vec::new(),
            self_bonuses: Vec::new(),
            global_bonuses: None,
        },
    );

    catalog.ranching_animals.insert(
        "MelvorBase:Chicken".to_string(),
        RanchingAnimal {
            id: "MelvorBase:Chicken".to_string(),
            display_name: "Chicken".to_string(),
            display_name_plural: Some("Chickens".to_string()),
            icon: String::new(),
            base_experience: 10.0,
            purchase_costs: CostBundle {
                items: Vec::new(),
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".to_string(),
                    quantity: 100,
                }],
            },
            base_variant_interval: 0.0,
            lifespan_interval: 36_000_000.0, // 10h
            product_interval: 3_600_000.0,   // 1h
            base_variant: None,
            variants: Vec::new(),
            products: vec![ItemQty {
                item_id: "MelvorBase:Egg".to_string(),
                quantity: 10,
            }],
            eats: vec![ItemQty {
                item_id: "MelvorBase:Grain".to_string(),
                quantity: 1,
            }],
            treats: vec![RanchingTreat {
                item_id: "MelvorBase:Apple".to_string(),
                quantity: 1,
                satisfaction: 0.25,
            }],
            requires_pets: false,
            pack_satisfaction_bonuses: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );

    catalog.ranching_animals.insert(
        "MelvorBase:Cow".to_string(),
        RanchingAnimal {
            id: "MelvorBase:Cow".to_string(),
            display_name: "Cow".to_string(),
            display_name_plural: Some("Cows".to_string()),
            icon: String::new(),
            base_experience: 20.0,
            purchase_costs: CostBundle {
                items: Vec::new(),
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".to_string(),
                    quantity: 200,
                }],
            },
            base_variant_interval: 3_600_000.0, // 1h
            lifespan_interval: 7_200_000.0,     // 2h adult, 4h Calf (+100% lifespan)
            product_interval: 3_600_000.0,      // 1h
            base_variant: Some("MelvorBase:Calf".to_string()),
            variants: vec![RanchingVariantRef {
                variant_id: "MelvorBase:AdultCow".to_string(),
                weight: 1.0,
            }],
            products: vec![ItemQty {
                item_id: "MelvorBase:Milk".to_string(),
                quantity: 5,
            }],
            eats: vec![ItemQty {
                item_id: "MelvorBase:Grain".to_string(),
                quantity: 1,
            }],
            treats: Vec::new(),
            requires_pets: false,
            pack_satisfaction_bonuses: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );

    catalog
}

/// P1 regression: `treat_is_provided` must respect `assume_infinite_inputs == false` even when
/// `supplied_treats` is `Some(non_empty)`, so finite-stock simulations never conjure treats out
/// of thin air.
#[test]
fn p1_treat_is_provided_respects_finite_stock_with_supplied_treats() {
    let catalog = make_ranching_fixture();
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Ranching", 50);
    profile
        .unlocked_ranching_lands
        .insert("MelvorBase:Land1".to_string());
    profile
        .owned_pool
        .currencies
        .insert("MelvorBase:GoldPieces".to_string(), 10_000);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Grain", 500);
    // Explicitly 0 Apples in bank.
    profile.owned_pool.set_bank_quantity("MelvorBase:Apple", 0);
    profile.ranching.enclosures.insert(
        "MelvorBase:Land1".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:MixedPen".to_string(),
            active_upgrades: BTreeSet::new(),
            animals: Vec::new(),
            auto_buy_animals: BTreeSet::new(),
        },
    );

    let mut demand = PassiveDemand::ranching("MelvorBase:Chicken", None, 0)
        .with_duration_hours(3.0)
        .with_use_treats(true)
        .with_assume_infinite_inputs(false);
    demand.supplied_treats = Some(BTreeSet::from(["MelvorBase:Apple".to_string()]));

    let plan = partition_passive_slots(
        &catalog,
        &profile,
        &[demand],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
    let out = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);
    assert_eq!(
        out.ingredients_consumed
            .get("MelvorBase:Apple")
            .copied()
            .unwrap_or(0),
        0,
        "Finite-stock Ranching must not conjure Apples when bank stock is 0 even with supplied_treats=Some(Apple)"
    );

    // Now place exactly 1 Apple in bank while 2 Chickens spawn -> at most 1 Apple may be consumed.
    profile.owned_pool.set_bank_quantity("MelvorBase:Apple", 1);
    let mut rng2 = Xoshiro256PlusPlus::seed_from_u64(42);
    let out_one = simulate_passive_trial(&catalog, &profile, &plan, &mut rng2);
    assert_eq!(
        out_one
            .ingredients_consumed
            .get("MelvorBase:Apple")
            .copied()
            .unwrap_or(0),
        1,
        "Finite-stock Ranching with 1 banked Apple and 2 Chickens must consume at most 1 Apple"
    );
}

/// P1 regression: `estimate_grain_mill_demand_hours` must preserve saved partial
/// `first_mill_interval` on Continuous schedules instead of discarding it during fast-forward.
#[test]
fn p1_grain_mill_continuous_estimate_preserves_saved_first_mill_interval() {
    let mut catalog = GameCatalog::default();
    catalog.items.insert(
        "MelvorBase:Wheat".to_string(),
        make_item("MelvorBase:Wheat", 5),
    );
    catalog.items.insert(
        "MelvorBase:Flour".to_string(),
        make_item("MelvorBase:Flour", 10),
    );
    catalog.grain_mills.insert(
        "MelvorBase:GrainMill".to_string(),
        GrainMill {
            id: "MelvorBase:GrainMill".to_string(),
            display_name: "Grain Mill".to_string(),
            icon: String::new(),
            storage_items: vec!["MelvorBase:Wheat".to_string()],
            requirements: Vec::new(),
        },
    );
    catalog.grain_mill_recipes.insert(
        "MelvorBase:Flour".to_string(),
        GrainMillRecipe {
            id: "MelvorBase:Flour".to_string(),
            display_name: "Flour".to_string(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Wheat".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            product: ItemQty {
                item_id: "MelvorBase:Flour".to_string(),
                quantity: 1,
            },
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Farming", 50);
    let mut hopper = BTreeMap::new();
    hopper.insert("MelvorBase:Wheat".to_string(), 20);
    profile.farming.grain_mill = Some(SavedGrainMill {
        recipe_id: Some("MelvorBase:Flour".to_string()),
        // 60 ticks at 60 TPS = 1 second = 1/3600 hour left on craft #1
        ticks_left: Some(60),
        hopper,
        ready: None,
    });

    let demand = PassiveDemand::grain_mill("MelvorBase:Flour", 5);
    let plan = partition_passive_slots(
        &catalog,
        &profile,
        &[demand],
        &AfkSchedule::Continuous,
        false,
    );
    let est = plan.allocations[0].estimated_wall_hours;
    let base_interval_h = BASE_GRAIN_MILL_INTERVAL_MS / 3_600_000.0;
    let expected = 4.0 * base_interval_h + 1.0 / 3600.0;
    assert!(
        (est - expected).abs() < 1e-4,
        "Expected ~{expected:.6}h (preserving 1s saved first_mill_interval + 4 full crafts), got {est:.6}h"
    );
}

/// P1 regression: Co-housed child animals (both fallback manual assignment and auto-rebuy spawn)
/// must use `base_stats.lifespan_hours` (matching target `spawn_animal` & `spawn_unassigned_animal!`),
/// not `adult_stats.lifespan_hours`.
#[test]
fn p1_ranching_cohoused_child_uses_base_variant_lifespan() {
    let catalog = make_ranching_fixture();
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Ranching", 50);
    profile
        .unlocked_ranching_lands
        .insert("MelvorBase:Land1".to_string());
    profile
        .owned_pool
        .currencies
        .insert("MelvorBase:GoldPieces".to_string(), 100_000);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Grain", 10_000);

    // Part A: Fallback manual enclosure with 1 Chicken + 1 Calf (base_stats lifespan = 4h vs adult 2h).
    // Simulate for 3.0h: Calf must still be alive at 3.0h (not dead at 2.0h) and produce 3h of Milk.
    profile.ranching.enclosures.insert(
        "MelvorBase:Land1".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:MixedPen".to_string(),
            active_upgrades: BTreeSet::new(),
            animals: vec![
                RanchingAnimalSlot {
                    animal_id: "MelvorBase:Chicken".to_string(),
                    variant_id: None,
                    count: 1,
                },
                RanchingAnimalSlot {
                    animal_id: "MelvorBase:Cow".to_string(),
                    variant_id: Some("MelvorBase:Calf".to_string()),
                    count: 1,
                },
            ],
            auto_buy_animals: BTreeSet::new(),
        },
    );

    let demand = PassiveDemand::ranching("MelvorBase:Chicken", None, 0)
        .with_duration_hours(3.0)
        .with_use_treats(false);
    let plan = partition_passive_slots(
        &catalog,
        &profile,
        &[demand],
        &AfkSchedule::Continuous,
        true,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(7);
    let out = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);
    let milk_3h = out.byproducts.get("MelvorBase:Milk").copied().unwrap_or(0);
    // At 3.0h with adult lifespan (2h), Cow would die at 2.0h and miss the 3.0h tick (producing only 2 ticks = 8 Milk).
    // With base_stats lifespan (4h), Cow survives past 3.0h and produces all 3 ticks (12 Milk).
    assert_eq!(
        milk_3h, 12,
        "Co-housed Calf (4h base_stats lifespan) must survive past 2h and produce 3 ticks of Milk, got {milk_3h}"
    );

    // Part B: Co-housed AdultCow dies at 2.0h and auto-rebuys a newborn Calf (4h lifespan, until 6.0h).
    // Run for 5.0h with auto_buy_animals = {Cow}: only 1 rebuy should happen (at 2.0h), NOT 2 rebuys (at 2.0h and 4.0h).
    profile.ranching.enclosures.insert(
        "MelvorBase:Land1".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:MixedPen".to_string(),
            active_upgrades: BTreeSet::new(),
            animals: vec![
                RanchingAnimalSlot {
                    animal_id: "MelvorBase:Chicken".to_string(),
                    variant_id: None,
                    count: 1,
                },
                RanchingAnimalSlot {
                    animal_id: "MelvorBase:Cow".to_string(),
                    variant_id: Some("MelvorBase:AdultCow".to_string()),
                    count: 1,
                },
            ],
            auto_buy_animals: BTreeSet::from(["MelvorBase:Cow".to_string()]),
        },
    );
    let demand_5h = PassiveDemand::ranching("MelvorBase:Chicken", None, 0)
        .with_duration_hours(5.0)
        .with_use_treats(false);
    let plan_5h = partition_passive_slots(
        &catalog,
        &profile,
        &[demand_5h],
        &AfkSchedule::Continuous,
        true,
    );
    let mut rng_b = Xoshiro256PlusPlus::seed_from_u64(11);
    let out_5h = simulate_passive_trial(&catalog, &profile, &plan_5h, &mut rng_b);
    let gp_spent = out_5h
        .currencies_consumed
        .get("MelvorBase:GoldPieces")
        .copied()
        .unwrap_or(0);
    // Cow costs 200 GP; 1 auto-rebuy at t=2h -> 200 GP. If newborn Calf erroneously got 2h adult lifespan,
    // a 2nd auto-rebuy would happen at t=4h -> 400 GP.
    assert_eq!(
        gp_spent, 200,
        "Auto-rebought co-housed Calf must live 4h (1 rebuy = 200 GP in 5h), not 2h (2 rebuys = 400 GP); got {gp_spent}"
    );
}

/// P1 regression: Ranching under an offline-capped `SingleWindow` schedule with immortal animals
/// (`lifespan_interval = 0.0` -> `death_time = f64::INFINITY`) must never produce `NaN` via
/// `passive_active_hours_at(INFINITY, ..)`.
#[test]
fn p1_ranching_offline_cap_infinite_timers_never_produce_nan() {
    let mut catalog = make_ranching_fixture();
    // Immortal Chicken + non-finite variant weight edge case
    if let Some(ch) = catalog.ranching_animals.get_mut("MelvorBase:Chicken") {
        ch.lifespan_interval = 0.0;
        ch.variants.push(RanchingVariantRef {
            variant_id: "MelvorBase:AdultCow".to_string(),
            weight: f64::INFINITY,
        });
    }
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Ranching", 50);
    profile
        .unlocked_ranching_lands
        .insert("MelvorBase:Land1".to_string());
    profile
        .owned_pool
        .currencies
        .insert("MelvorBase:GoldPieces".to_string(), 10_000);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Grain", 500);
    profile.ranching.enclosures.insert(
        "MelvorBase:Land1".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:MixedPen".to_string(),
            active_upgrades: BTreeSet::new(),
            animals: Vec::new(),
            auto_buy_animals: BTreeSet::new(),
        },
    );

    let schedule = AfkSchedule::SingleWindow {
        hours: 12.0,
        offline_cap_hours: Some(6.0),
    };
    let demand = PassiveDemand::ranching("MelvorBase:Chicken", None, 0)
        .with_duration_hours(10.0)
        .with_use_treats(false);
    let plan = partition_passive_slots(&catalog, &profile, &[demand], &schedule, false);
    assert!(
        plan.allocations[0].estimated_wall_hours.is_finite(),
        "Estimated wall hours must remain finite even with infinite variant weight"
    );

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(19);
    let out = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);
    assert!(out.passive_wall_hours.is_finite());
    for v in out.xp_by_skill.values() {
        assert!(v.is_finite(), "XP must not be NaN/Inf under offline cap");
    }
}

/// P1 regression: Sacrificial Anvil reward modes with zero/non-finite collectable weights or zero
/// total mode weight must never divide by zero and poison `estimate_source_unit_standalone` with `NaN`.
#[test]
fn p1_sacrificial_anvil_zero_weight_reward_mode_never_produces_nan() {
    let mut catalog = GameCatalog::default();
    for id in ["MelvorBase:Ore", "MelvorBase:Bar", "MelvorBase:Relic"] {
        catalog.items.insert(id.to_string(), make_item(id, 25));
    }
    catalog.mining_recipes.insert(
        "MelvorBase:MineOre".to_string(),
        MiningRecipe {
            id: "MelvorBase:MineOre".to_string(),
            display_name: "Mine Ore".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1_000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:Ore".to_string(),
                quantity: 1,
            },
            random_products_per_hit: Vec::new(),
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.artisan_recipes.insert(
        "MelvorBase:SmeltBar".to_string(),
        ArtisanRecipe {
            id: "MelvorBase:SmeltBar".to_string(),
            skill_id: "MelvorBase:Smithing".to_string(),
            display_name: "Smelt Bar".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 1_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Ore".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:Bar".to_string(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );
    // Zero-weight collectable drop + zero mode weights -> previously produced 0.0 / 0.0 = NaN.
    catalog.sacrificial_anvil_reward_modes.insert(
        "MelvorBase:BrokenAnvil".to_string(),
        SacrificialAnvilRewardMode {
            id: "MelvorBase:BrokenAnvil".to_string(),
            display_name: "Broken Anvil".to_string(),
            unlock_requirements: Vec::new(),
            allowed_categories: Vec::new(),
            disallowed_categories: Vec::new(),
            bonus_xp_weight: 0.0,
            bonus_xp_multiplier: 1.0,
            bonus_sale_value_weight: 0.0,
            bonus_sale_value_multiplier: 1.0,
            collectable_weight: 0.0,
            collectables: vec![WeightedItemDrop {
                item_id: "MelvorBase:Relic".to_string(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 0.0,
            }],
        },
    );
    // Valid alternative source for Relic so optimizer compares both.
    catalog.mining_recipes.insert(
        "MelvorBase:MineRelic".to_string(),
        MiningRecipe {
            id: "MelvorBase:MineRelic".to_string(),
            display_name: "Mine Relic".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:Relic".to_string(),
                quantity: 1,
            },
            random_products_per_hit: Vec::new(),
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let runner = SimRunner::new(Arc::new(catalog), PlayerProfile::default());
    let mut req = ChainRequest::new(
        PlayerProfile::default(),
        ChainTarget::Item {
            item_id: "MelvorBase:Relic".to_string(),
        },
    );
    req.mode = CalcMode::TargetQuantity(5);
    req.objective = ObjectiveMetric::FastestTime;
    req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req.stage1_trials = 2;
    req.stage2_trials = 2;

    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .expect("chain sim should succeed without NaN poisoning");
    assert!(report.active_hours.is_finite());
    assert!(report.true_net_gp_per_hr.is_finite());
    assert!(report.effective_target_xp_per_hr.is_finite());
    assert!(report.output_quantity >= 5.0);
}

/// P1 regression: Non-finite `CalcMode::TargetDuration`, `CalcMode::TargetXp`, and
/// `steady_state_hours` must terminate promptly with finite metrics and accurate goal status.
#[test]
fn p1_chain_nonfinite_duration_xp_and_steady_state_hours_terminate_cleanly() {
    let mut catalog = GameCatalog::default();
    catalog.items.insert(
        "MelvorBase:Ore".to_string(),
        make_item("MelvorBase:Ore", 10),
    );
    catalog.mining_recipes.insert(
        "MelvorBase:MineOre".to_string(),
        MiningRecipe {
            id: "MelvorBase:MineOre".to_string(),
            display_name: "Mine Ore".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1_000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:Ore".to_string(),
                quantity: 1,
            },
            random_products_per_hit: Vec::new(),
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let runner = SimRunner::new(Arc::new(catalog), PlayerProfile::default());

    let make_req = |mode: CalcMode, steady_h: f64| {
        let mut req = ChainRequest::new(
            PlayerProfile::default(),
            ChainTarget::Item {
                item_id: "MelvorBase:Ore".to_string(),
            },
        );
        req.mode = mode;
        req.steady_state_hours = steady_h;
        req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
        req.stage1_trials = 2;
        req.stage2_trials = 2;
        req
    };

    // 1. TargetDuration(INFINITY) and TargetDuration(NAN)
    for bad_dur in [f64::INFINITY, f64::NAN, f64::NEG_INFINITY] {
        let req = make_req(CalcMode::TargetDuration(bad_dur), 1.0);
        let rep = runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .expect("non-finite TargetDuration must not error or hang");
        assert!(rep.active_hours.is_finite());
        assert_eq!(rep.output_quantity, 0.0);
    }

    // 2. TargetXp(INFINITY) and TargetXp(NAN) must terminate immediately with goal unmet
    for bad_xp in [f64::INFINITY, f64::NAN] {
        let req = make_req(
            CalcMode::TargetXp {
                skill_id: Some("MelvorBase:Mining".to_string()),
                xp_gain: bad_xp,
            },
            1.0,
        );
        let rep = runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .expect("non-finite TargetXp must not error or hang");
        assert!(rep.active_hours.is_finite());
        assert_eq!(
            rep.goal_completed_trials,
            Some(0),
            "Non-finite TargetXp({bad_xp:?}) must report 0 completed trials, not claim goal met"
        );
    }

    // 3. SteadyState with non-finite steady_state_hours falls back cleanly to finite default window
    for bad_steady in [f64::INFINITY, f64::NAN] {
        let req = make_req(CalcMode::SteadyState, bad_steady);
        let rep = runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .expect("non-finite steady_state_hours must fall back cleanly");
        assert!(rep.active_hours.is_finite() && rep.active_hours > 0.0);
        assert!(rep.effective_target_xp_per_hr.is_finite() && rep.effective_target_xp_per_hr > 0.0);
    }
}
