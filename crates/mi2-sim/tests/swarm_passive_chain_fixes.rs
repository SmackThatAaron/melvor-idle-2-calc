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

/// R07-F3 regression: Consuming equipment in `loadout.extra_consumables` (e.g. `FarmLantern`
/// in `MelvorBase:Offhand`) must register into `PassiveConsumableTracker`, deplete on trigger,
/// and strip ONLY its tracked equipment slot on exhaustion without touching non-consuming
/// equipment (`FarmersScythe`).
#[test]
fn r07_f3_consuming_equipment_in_extra_consumables_depletes_and_strips() {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, SkillLoadout};
    use mi2_data::{
        CombatStatsBlock, EquipmentCapability, FarmingCategory, FarmingPlot, FarmingRecipe,
        ModifierBundle, TypedData,
    };

    let mut catalog = GameCatalog::default();
    catalog.items.insert(
        "MelvorBase:Potato".into(),
        make_item("MelvorBase:Potato", 10),
    );
    catalog.items.insert(
        "MelvorBase:PotatoSeed".into(),
        make_item("MelvorBase:PotatoSeed", 1),
    );

    // Consuming Offhand equipment: +100% Farming product quantity, consumes 1 on FarmingRecipePlanted
    let mut lantern = make_item("MelvorBase:FarmLantern", 50);
    lantern.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Offhand".into(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:FarmingAction".into(),
                    name: "PercentProductQuantity".into(),
                },
                value: 1.0,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: true,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:FarmingRecipePlanted".into(),
            data: json!({}),
        }],
    });
    catalog
        .items
        .insert("MelvorBase:FarmLantern".into(), lantern);

    // Non-consuming Weapon equipment: +20% Farming product quantity (must survive lantern depletion!)
    let mut scythe = make_item("MelvorBase:FarmersScythe", 100);
    scythe.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:FarmingAction".into(),
                    name: "PercentProductQuantity".into(),
                },
                value: 0.2,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: false,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    catalog
        .items
        .insert("MelvorBase:FarmersScythe".into(), scythe);

    catalog.farming_categories.insert(
        "MelvorBase:Allotments".into(),
        FarmingCategory {
            id: "MelvorBase:Allotments".into(),
            display_name: "Allotments".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_plots.insert(
        "MelvorBase:Plot1".into(),
        FarmingPlot {
            id: "MelvorBase:Plot1".into(),
            display_name: "Plot 1".into(),
            category: "MelvorBase:Allotments".into(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_recipes.insert(
        "MelvorBase:Potato".into(),
        FarmingRecipe {
            id: "MelvorBase:Potato".into(),
            display_name: "Potato".into(),
            icon: String::new(),
            category: "MelvorBase:Allotments".into(),
            base_experience: 10.0,
            base_interval: 3_600_000.0, // 1h
            product: ItemQty {
                item_id: "MelvorBase:Potato".into(),
                quantity: 10,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:PotatoSeed".into(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: Vec::new(),
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            can_water: Some(false),
            can_compost: Some(false),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Farming", 50);
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:Plot1".into());
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:PotatoSeed", 10);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:FarmLantern", 1);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:FarmLantern", 1);

    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Offhand".into(), "MelvorBase:FarmLantern".into());
    lo.equipment.insert(
        "MelvorBase:Weapon".into(),
        "MelvorBase:FarmersScythe".into(),
    );
    lo.extra_consumables.insert(
        "MelvorBase:Offhand".into(),
        ConsumableSlotConfig::new("MelvorBase:FarmLantern", DepletionMode::Deplete),
    );
    profile
        .skill_loadouts
        .insert("MelvorBase:Farming".into(), lo);

    // Run 2.5h = 2 harvests. Plant #1 consumes the single FarmLantern charge and strips Offhand
    // immediately on depletion (so harvest #1 & #2 both yield 10 * 1.2 = 12, total 24 — vs 44 if
    // FarmLantern stayed permanently equipped!).
    let demand = PassiveDemand::farming("MelvorBase:Potato", 0)
        .with_duration_hours(2.5)
        .with_assume_infinite_inputs(false);
    let plan = partition_passive_slots(
        &catalog,
        &profile,
        &[demand],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(3);
    let out = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);

    assert_eq!(
        out.consumables_consumed
            .get("MelvorBase:FarmLantern")
            .copied()
            .unwrap_or(0),
        1,
        "Consuming equipment in extra_consumables must deplete 1 charge on FarmingRecipePlanted"
    );
    // Harvests get FarmersScythe (+20% => 12 each, 24 total) and NOT permanent FarmLantern (+120% => 22 each, 44 total).
    let potatoes = out.products.get("MelvorBase:Potato").copied().unwrap_or(0);
    assert_eq!(
        potatoes, 24,
        "Depleted FarmLantern must be stripped while FarmersScythe (+20%) remains active (expected 24 Potatoes, got {potatoes})"
    );
}

/// R07-F4 regression: Farming flower expiry must run before initial plot setup at `start_hours`
/// AND anchor `flower_expiries` to `earliest` (`flower_origin`) even on Wave 2 (`allow_imported = false`).
#[test]
fn r07_f4_farming_flower_expiry_at_start_hours_and_wave2_anchor() {
    use mi2_data::profile::FarmingPlotAssignment;
    use mi2_data::{FarmingCategory, FarmingPlot, FarmingRecipe, ModifierBundle};
    use mi2_sim::passive::simulate_passive_trial_at;

    let mut catalog = GameCatalog::default();
    for id in ["CropA", "CropB", "SeedA", "SeedB", "Flower"] {
        catalog.items.insert(id.into(), make_item(id, 5));
    }
    catalog.farming_categories.insert(
        "Allotments".into(),
        FarmingCategory {
            id: "Allotments".into(),
            display_name: "Allotments".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_categories.insert(
        "Flowers".into(),
        FarmingCategory {
            id: "Flowers".into(),
            display_name: "Flowers".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_plots.insert(
        "PlotA".into(),
        FarmingPlot {
            id: "PlotA".into(),
            display_name: "Plot A".into(),
            category: "Allotments".into(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_plots.insert(
        "PlotFlower".into(),
        FarmingPlot {
            id: "PlotFlower".into(),
            display_name: "Plot Flower".into(),
            category: "Flowers".into(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    // SpeedFlower gives -50% Farming interval (2h crop -> 1h crop while active).
    catalog.farming_recipes.insert(
        "SpeedFlower".into(),
        FarmingRecipe {
            id: "SpeedFlower".into(),
            display_name: "Speed Flower".into(),
            icon: String::new(),
            category: "Flowers".into(),
            base_experience: 0.0,
            base_interval: 3_600_000.0,
            product: ItemQty {
                item_id: "Flower".into(),
                quantity: 0,
            },
            ingredients: CostBundle::default(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: Vec::new(),
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 7_200_000.0, // 2h full duration
            bonuses_when_grown: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:FarmingAction".into(),
                        name: "PercentInterval".into(),
                    },
                    value: -0.5,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                combat_effect: Vec::new(),
            }),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            can_water: Some(false),
            can_compost: Some(false),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
        },
    );
    for (rid, pid, sid, iv_ms) in [
        ("CropARecipe", "CropA", "SeedA", 7_200_000.0), // 2h base (1h with flower)
        ("CropBRecipe", "CropB", "SeedB", 7_200_000.0), // 2h base (1h with flower)
    ] {
        catalog.farming_recipes.insert(
            rid.into(),
            FarmingRecipe {
                id: rid.into(),
                display_name: rid.into(),
                icon: String::new(),
                category: "Allotments".into(),
                base_experience: 10.0,
                base_interval: iv_ms,
                product: ItemQty {
                    item_id: pid.into(),
                    quantity: 10,
                },
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: sid.into(),
                        quantity: 1,
                    }],
                    currencies: Vec::new(),
                },
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                automation_costs: CostBundle::default(),
                automation_requirements: Vec::new(),
                free_auto_watering_requirements: Vec::new(),
                regrows: 0,
                regrow_interval: 0.0,
                grown_interval: 0.0,
                bonuses_when_grown: None,
                requirements: Vec::new(),
                display_requirements: Vec::new(),
                can_water: Some(false),
                can_compost: Some(false),
                attracts_disease: Some(false),
                attracts_pests: Some(false),
            },
        );
    }

    let make_profile = |flower_ticks_left: u32| {
        let mut p = PlayerProfile::default();
        p.set_skill_level("MelvorBase:Farming", 50);
        p.farming.unlocked_plots.insert("PlotA".into());
        p.farming.unlocked_plots.insert("PlotFlower".into());
        p.farming.plot_assignments.insert(
            "PlotFlower".into(),
            FarmingPlotAssignment {
                recipe_id: Some("SpeedFlower".into()),
                providing_bonuses: true,
                ..Default::default()
            },
        );
        p.farming
            .bonus_ticks_left
            .insert("PlotFlower".into(), flower_ticks_left);
        p
    };

    // Part A: Flower has 0.5h (108,000 ticks) left at elapsed_hours = 0.0.
    // Wave 1 (CropA, 10 qty) plants at t = 0.0 with flower (-50% => 1.0h), finishes at t = 1.0h.
    // Wave 2 (CropB, 10 qty) starts at t = 1.0h AFTER flower expired at t = 0.5h -> MUST take 2.0h (not 1.0h)!
    let p_a = make_profile(108_000);
    let plan_a = partition_passive_slots(
        &catalog,
        &p_a,
        &[
            PassiveDemand::farming("CropARecipe", 10),
            PassiveDemand::farming("CropBRecipe", 10),
        ],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng_a = Xoshiro256PlusPlus::seed_from_u64(1);
    let out_a = simulate_passive_trial_at(&catalog, &p_a, &plan_a, &mut rng_a, 0.0);
    let wave2_wall = out_a
        .demand_wall_hours
        .get("farming:CropBRecipe")
        .copied()
        .unwrap_or(0.0);
    assert!(
        (wave2_wall - 2.0).abs() < 1e-4,
        "Wave 2 planting after flower expired at 0.5h must take full 2.0h, got {wave2_wall:.4}h"
    );

    // Part B: elapsed_hours = 5.0 with flower having 1.5h (324,000 ticks) left -> expires at t = 6.5h.
    // Wave 1 (CropA) finishes at t = 6.0h; Wave 2 (CropB) starts at t = 6.0h (< 6.5h) -> MUST STILL
    // receive the -50% flower bonus (1.0h) instead of falsely expiring at 0.0 + 1.5 = 1.5h!
    let p_b = make_profile(324_000);
    let plan_b = partition_passive_slots(
        &catalog,
        &p_b,
        &[
            PassiveDemand::farming("CropARecipe", 10),
            PassiveDemand::farming("CropBRecipe", 10),
        ],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng_b = Xoshiro256PlusPlus::seed_from_u64(1);
    let out_b = simulate_passive_trial_at(&catalog, &p_b, &plan_b, &mut rng_b, 5.0);
    let wave2_wall_b = out_b
        .demand_wall_hours
        .get("farming:CropBRecipe")
        .copied()
        .unwrap_or(0.0);
    assert!(
        (wave2_wall_b - 1.0).abs() < 1e-4,
        "Wave 2 starting at 6.0h while flower expires at 5.0+1.5=6.5h must still get 1.0h interval, got {wave2_wall_b:.4}h"
    );
}

/// R07-F6 regression: `PassiveStock::Overlay` debiting an equipped non-bank consumable (present in
/// `consumable_quantities` but absent from `bank_quantities`) must NOT steal a phantom bank slot in
/// `BankCapacity::accepts_after`.
#[test]
fn r07_f6_overlay_equipped_consumable_debit_does_not_steal_bank_slot() {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, SkillLoadout};
    use mi2_data::{FarmingCategory, FarmingPlot, FarmingRecipe, ToolbeltCapability, TypedData};

    let mut catalog = GameCatalog::default();
    catalog
        .items
        .insert("Potato".into(), make_item("Potato", 10));
    catalog
        .items
        .insert("PotatoSeed".into(), make_item("PotatoSeed", 1));
    let mut pot = make_item("FarmPotion", 5);
    pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:Potion".into(),
        requirements: Vec::new(),
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:FarmingRecipePlanted".into(),
            data: json!({}),
        }],
    });
    catalog.items.insert("FarmPotion".into(), pot);
    catalog.farming_categories.insert(
        "Allotments".into(),
        FarmingCategory {
            id: "Allotments".into(),
            display_name: "Allotments".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_plots.insert(
        "Plot1".into(),
        FarmingPlot {
            id: "Plot1".into(),
            display_name: "Plot 1".into(),
            category: "Allotments".into(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_recipes.insert(
        "Potato".into(),
        FarmingRecipe {
            id: "Potato".into(),
            display_name: "Potato".into(),
            icon: String::new(),
            category: "Allotments".into(),
            base_experience: 10.0,
            base_interval: 3_600_000.0,
            product: ItemQty {
                item_id: "Potato".into(),
                quantity: 10,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "PotatoSeed".into(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: Vec::new(),
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            can_water: Some(false),
            can_compost: Some(false),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Farming", 50);
    profile.farming.unlocked_plots.insert("Plot1".into());
    // Default base bank slots = 100:
    // 1 PotatoSeed stack + 98 filler stacks = 99/100 slots used -> 1 free slot left for Potato!
    profile.owned_pool.set_bank_quantity("PotatoSeed", 5);
    for i in 0..98 {
        let fid = format!("Filler{i}");
        catalog.items.insert(fid.clone(), make_item(&fid, 1));
        profile.owned_pool.set_bank_quantity(&fid, 1);
    }
    // Equipped FarmPotion has 10 charges in consumable_quantities ONLY (0 in bank_quantities!).
    profile.owned_pool.set_consumable_quantity("FarmPotion", 10);
    let lo = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new(
            "FarmPotion",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    profile
        .skill_loadouts
        .insert("MelvorBase:Farming".into(), lo);

    let demand = PassiveDemand::farming("Potato", 10).with_assume_infinite_inputs(false);
    let plan = partition_passive_slots(
        &catalog,
        &profile,
        &[demand],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(9);
    let out = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);
    assert_eq!(out.consumables_consumed.get("FarmPotion").copied(), Some(1));
    assert_eq!(
        out.products.get("Potato").copied(),
        Some(10),
        "Equipped non-bank FarmPotion debit must not steal the last bank slot; warnings={:?}",
        out.warnings
    );
    assert!(
        !out.warnings.iter().any(|w| w.contains("Bank full")),
        "Should not emit false Bank full warning: {:?}",
        out.warnings
    );
}

/// R07-F2 regression: Yielded `RanchProgress.next_time` must include pending `unassigned_lands`
/// events so an unassigned land's `1.5h` auto-rebuy executes BEFORE a sibling Farming allocation's
/// `1.75h` GP-spending replant instead of executing backwards in time at `3.0h`.
#[test]
fn r07_f2_yielded_ranch_progress_wakes_for_unassigned_land_events() {
    use mi2_data::{FarmingCategory, FarmingPlot, FarmingRecipe};

    let mut catalog = make_ranching_fixture();
    // Add a second Ranching land (Land2) for the unassigned Cow pen.
    catalog.ranching_lands.insert(
        "MelvorBase:Land2".into(),
        RanchingLand {
            id: "MelvorBase:Land2".into(),
            display_name: "Land 2".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.ranching_land_order = vec!["MelvorBase:Land1".into(), "MelvorBase:Land2".into()];
    // Chicken enclosure on Land1 has product_interval = 3.0h (first Ranching event on Land1 is at 3.0h).
    if let Some(ch) = catalog.ranching_animals.get_mut("MelvorBase:Chicken") {
        ch.product_interval = 10_800_000.0; // 3.0h
    }
    // Cow on unassigned Land2 has adult lifespan = 1.5h (dies & auto-rebuys at t = 1.5h for 200 GP).
    if let Some(cow) = catalog.ranching_animals.get_mut("MelvorBase:Cow") {
        cow.lifespan_interval = 5_400_000.0; // 1.5h
        cow.product_interval = 10_800_000.0; // 3.0h
    }
    // Add a Farming crop that plants at t = 0 (0 GP? No, 100 GP) and replants at t = 1.75h (200 GP).
    // Give Farming harvest #1 at t = 1.25h (free seed, 0 GP -> triggers Ranching yield at 1.25h)
    // and harvest #2 + replant at t = 1.75h? Wait: uniform interval 0.875h gives events at 0.875h and 1.75h!
    // At t = 0.875h: Farming finishes harvest #1 & replants (0 GP? Wait: 200 GP at 0, 200 GP at 0.875h, 200 GP at 1.75h).
    // Total GP = 600:
    //   t=0.0: Farming plants (200 GP -> 400 left), Land1 Chicken already stocked (0 GP)
    //   t=0.875: Ranching yields at 0.875h; Farming harvests #1 & replants (200 GP -> 200 left)
    //   t=1.5: Unassigned Land2 Cow dies & auto-rebuys (200 GP -> 0 left) BEFORE Farming's 1.75h replant!
    //   t=1.75: Farming harvests #2, cannot afford 200 GP replant (halts at 2 harvests instead of 3!).
    // Without R07-F2 fix: Ranching sets next_time = 3.0h after yielding at 0.875h, so Farming's
    // 1.75h replant runs BEFORE Land2's 1.5h Cow auto-rebuy, stealing the 200 GP and getting 3 harvests!
    catalog.items.insert("Herb".into(), make_item("Herb", 5));
    catalog
        .items
        .insert("HerbSeed".into(), make_item("HerbSeed", 1));
    catalog.farming_categories.insert(
        "Allotments".into(),
        FarmingCategory {
            id: "Allotments".into(),
            display_name: "Allotments".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_plots.insert(
        "Plot1".into(),
        FarmingPlot {
            id: "Plot1".into(),
            display_name: "Plot 1".into(),
            category: "Allotments".into(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_recipes.insert(
        "HerbRecipe".into(),
        FarmingRecipe {
            id: "HerbRecipe".into(),
            display_name: "Herb".into(),
            icon: String::new(),
            category: "Allotments".into(),
            base_experience: 10.0,
            base_interval: 3_150_000.0, // 0.875h -> harvests at 0.875h, 1.75h, 2.625h
            product: ItemQty {
                item_id: "Herb".into(),
                quantity: 10,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "HerbSeed".into(),
                    quantity: 1,
                }],
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 200,
                }],
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: Vec::new(),
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            can_water: Some(false),
            can_compost: Some(false),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Farming", 50);
    profile.set_skill_level("MelvorBase:Ranching", 50);
    profile.farming.unlocked_plots.insert("Plot1".into());
    profile
        .unlocked_ranching_lands
        .insert("MelvorBase:Land1".into());
    profile
        .unlocked_ranching_lands
        .insert("MelvorBase:Land2".into());
    profile.owned_pool.set_bank_quantity("HerbSeed", 10);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Grain", 500);
    profile
        .owned_pool
        .currencies
        .insert("MelvorBase:GoldPieces".into(), 600);
    // Land1: already full with 2 Chickens (assigned to Chicken demand; 0 GP startup cost).
    profile.ranching.enclosures.insert(
        "MelvorBase:Land1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:MixedPen".into(),
            active_upgrades: BTreeSet::new(),
            animals: vec![RanchingAnimalSlot {
                animal_id: "MelvorBase:Chicken".into(),
                variant_id: None,
                count: 2,
            }],
            auto_buy_animals: BTreeSet::new(),
        },
    );
    // Land2: unassigned pen with 1 AdultCow (dies at 1.5h, auto_buy = true -> spends 200 GP at 1.5h).
    profile.ranching.enclosures.insert(
        "MelvorBase:Land2".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:MixedPen".into(),
            active_upgrades: BTreeSet::new(),
            animals: vec![RanchingAnimalSlot {
                animal_id: "MelvorBase:Cow".into(),
                variant_id: Some("MelvorBase:AdultCow".into()),
                count: 1,
            }],
            auto_buy_animals: BTreeSet::from(["MelvorBase:Cow".into()]),
        },
    );

    let d_farm = PassiveDemand::farming("HerbRecipe", 0)
        .with_duration_hours(3.0)
        .with_assume_infinite_inputs(false);
    let d_ranch = PassiveDemand::ranching("MelvorBase:Chicken", None, 0)
        .with_duration_hours(3.0)
        .with_use_treats(false)
        .with_assume_infinite_inputs(false);
    let plan = partition_passive_slots(
        &catalog,
        &profile,
        &[d_farm, d_ranch],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(23);
    let out = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);

    // Unassigned Land2 Cow's 1.5h auto-rebuy runs before Farming's 1.75h replant and claims the last 200 GP,
    // so Farming completes exactly 2 harvests (20 Herb) instead of 3 (30 Herb).
    assert_eq!(
        out.products.get("Herb").copied().unwrap_or(0),
        20,
        "Unassigned Land2's 1.5h auto-rebuy must wake Ranching before Farming's 1.75h replant and claim the 200 GP"
    );
}

/// R08-F1 regression: Seeded non-root GP memo must credit `+1.0` GP/GP instead of double-charging
/// GP costs on Shop sources under `fund_gp = true`.
#[test]
fn r08_f1_seeded_gp_memo_does_not_double_charge_non_root_shop_fee() {
    use mi2_data::{ShopProvides, ShopPurchase, WoodcuttingRecipe};

    let mut catalog = GameCatalog::default();
    // Target widget sells for 50 GP:
    // - Route A (Shop): costs 100 GP, instant 0h; funded by 1h Woodcutting Log selling for 100 GP
    //   => true net GP = +50 GP in 1.0h (+50 GP/hr).
    //   With R08-F1 bug (double-charging -100 GP), Route A scored (50 - 100)/1 = -50 GP/hr and LOST!
    // - Route B (Slow Mine): 0 GP, 10.0h => true net GP = +50 GP in 10.0h (+5 GP/hr).
    catalog.items.insert(
        "MelvorBase:Widget".into(),
        make_item("MelvorBase:Widget", 50),
    );
    catalog
        .items
        .insert("MelvorBase:Log".into(), make_item("MelvorBase:Log", 100));
    catalog.woodcutting_recipes.insert(
        "MelvorBase:ChopLog".into(),
        WoodcuttingRecipe {
            id: "MelvorBase:ChopLog".into(),
            display_name: "Chop Log".into(),
            icon: String::new(),
            category: Some("MelvorBase:Trees".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 3_600_000.0, // 1h for 100 GP
            product: ItemQty {
                item_id: "MelvorBase:Log".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: Vec::new(),
            random_products_per_cut: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.mining_recipes.insert(
        "MelvorBase:SlowWidget".into(),
        MiningRecipe {
            id: "MelvorBase:SlowWidget".into(),
            display_name: "Slow Widget".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 36_000_000.0, // 10h
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:Widget".into(),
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
    catalog.shop_purchases.insert(
        "MelvorBase:BuyWidget".into(),
        ShopPurchase {
            id: "MelvorBase:BuyWidget".into(),
            display_name: "Buy Widget".into(),
            icon: String::new(),
            description: None,
            subcategory: "General".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Widget".into(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
                bonuses: None,
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 100,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let runner = SimRunner::new(Arc::new(catalog), PlayerProfile::default());
    let mut req = ChainRequest::new(
        PlayerProfile::default(),
        ChainTarget::Item {
            item_id: "MelvorBase:Widget".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(5);
    req.fund_gp = true;
    req.objective = ObjectiveMetric::TrueNetGpPerHr;
    req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req.stage1_trials = 2;
    req.stage2_trials = 2;

    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .expect("chain sim should succeed");
    assert_eq!(
        report.root.source_id, "shop:MelvorBase:BuyWidget",
        "Route A (Shop funded by 1h Woodcutting = +50 GP/hr) must beat 10h Mining (+5 GP/hr); double-charged GP memo would wrongly pick Mining"
    );
}

/// R08-F2 regression: `source_cycle_checked` must detect `SellItem::harvest_source_id` against
/// `ancestor_sources` so a multi-fish Fishing spot requiring shop-bought `SelfSustain` bait never
/// funds itself by selling another fish from the same Fishing spot.
#[test]
fn r08_f2_sell_item_harvest_source_cycle_breaks_multi_fish_bait_loop() {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, SkillLoadout};
    use mi2_data::{
        FishingBaitCapability, FishingLocation, FishingRecipe, ShopProvides, ShopPurchase,
        WoodcuttingRecipe,
    };

    let mut catalog = GameCatalog::default();
    catalog
        .items
        .insert("MelvorBase:FishA".into(), make_item("MelvorBase:FishA", 10));
    // FishB has huge sell price (1000 GP) so without cycle check DagOptimizer prefers selling FishB from the same spot!
    catalog.items.insert(
        "MelvorBase:FishB".into(),
        make_item("MelvorBase:FishB", 1000),
    );
    catalog
        .items
        .insert("MelvorBase:Log".into(), make_item("MelvorBase:Log", 10));
    let mut bait = make_item("MelvorBase:Bait", 1);
    bait.capabilities.fishing_bait = Some(FishingBaitCapability { bonuses: None });
    catalog.items.insert("MelvorBase:Bait".into(), bait);

    catalog.fishing_locations.insert(
        "MelvorBase:Pond".into(),
        FishingLocation {
            id: "MelvorBase:Pond".into(),
            display_name: "Pond".into(),
            icon: String::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            priority_requirements: Vec::new(),
        },
    );
    catalog.fishing_recipes.insert(
        "MelvorBase:PondSpot".into(),
        FishingRecipe {
            id: "MelvorBase:PondSpot".into(),
            display_name: "Pond Spot".into(),
            icon: String::new(),
            location: "MelvorBase:Pond".into(),
            subcategory: None,
            base_experience: 10.0,
            base_min_interval: 1_000.0,
            base_max_interval: 1_000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![
                WeightedItemDrop {
                    item_id: "MelvorBase:FishA".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                },
                WeightedItemDrop {
                    item_id: "MelvorBase:FishB".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 1.0,
                },
            ],
            special_products: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.shop_purchases.insert(
        "MelvorBase:BuyBait".into(),
        ShopPurchase {
            id: "MelvorBase:BuyBait".into(),
            display_name: "Buy Bait".into(),
            icon: String::new(),
            description: None,
            subcategory: "Fishing".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Bait".into(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
                bonuses: None,
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 5,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.woodcutting_recipes.insert(
        "MelvorBase:ChopLog".into(),
        WoodcuttingRecipe {
            id: "MelvorBase:ChopLog".into(),
            display_name: "Chop Log".into(),
            icon: String::new(),
            category: Some("MelvorBase:Trees".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 5_000.0,
            product: ItemQty {
                item_id: "MelvorBase:Log".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: Vec::new(),
            random_products_per_cut: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    let fish_lo = SkillLoadout {
        bait: Some(ConsumableSlotConfig::new(
            "MelvorBase:Bait",
            DepletionMode::SelfSustain,
        )),
        ..Default::default()
    };
    profile
        .skill_loadouts
        .insert("MelvorBase:Fishing".into(), fish_lo);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "MelvorBase:FishA".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(5);
    req.fund_gp = true;
    req.objective = ObjectiveMetric::FastestTime;
    req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req.stage1_trials = 2;
    req.stage2_trials = 2;

    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .expect("chain sim should break cyclic Fishing FishB sale and pick Woodcutting Log");
    assert!(
        !report.any_cycle_detected,
        "Should select non-cyclic Woodcutting Log GP source without CycleFallback"
    );
    assert!(
        report.output_quantity >= 5.0,
        "FishA chain must complete cleanly using non-cyclic GP funding, got {}",
        report.output_quantity
    );
}

/// R08-F3 regression: `ObjectiveMetric::BestAfkSchedule` must credit `+ 0.1 * u.total_xp` on
/// non-root supplier nodes in `score_unit` so Dinkelbach marginal pricing matches the root objective.
#[test]
fn r08_f3_best_afk_schedule_credits_non_root_xp_in_dinkelbach() {
    use mi2_data::{ShopProvides, ShopPurchase};

    let mut catalog = GameCatalog::default();
    catalog
        .items
        .insert("MelvorBase:Ing".into(), make_item("MelvorBase:Ing", 1));
    catalog
        .items
        .insert("MelvorBase:Final".into(), make_item("MelvorBase:Final", 50));
    catalog.artisan_recipes.insert(
        "MelvorBase:MakeFinal".into(),
        ArtisanRecipe {
            id: "MelvorBase:MakeFinal".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Make Final".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 0.0,
            base_interval: 3_600_000.0, // 1.0h
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Ing".into(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:Final".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );
    // Shop: 10 GP, 0 XP, 0h -> BestAfkSchedule root score with Shop = (50 - 10)/1 = 40/hr.
    catalog.shop_purchases.insert(
        "MelvorBase:BuyIng".into(),
        ShopPurchase {
            id: "MelvorBase:BuyIng".into(),
            display_name: "Buy Ing".into(),
            icon: String::new(),
            description: None,
            subcategory: "General".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Ing".into(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
                bonuses: None,
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 10,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    // Mining: 0 GP, 50_000 XP, 0.5h -> BestAfkSchedule root score with Mining = (50 + 5000)/1.5 = 3366/hr!
    // Without R08-F3 fix, non-root Mining got 0 XP credit (-time_price*0.5 = -20) vs Shop (-10), so Shop won!
    catalog.mining_recipes.insert(
        "MelvorBase:MineIng".into(),
        MiningRecipe {
            id: "MelvorBase:MineIng".into(),
            display_name: "Mine Ing".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 50_000.0,
            base_interval: 1_800_000.0, // 0.5h
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:Ing".into(),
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
            item_id: "MelvorBase:Final".into(),
        },
    );
    req.mode = CalcMode::SteadyState;
    req.objective = ObjectiveMetric::BestAfkSchedule;
    req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req.stage1_trials = 2;
    req.stage2_trials = 2;

    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .expect("BestAfkSchedule chain should succeed");
    let ing_child = report
        .root
        .children
        .iter()
        .find(|c| c.item_id == "MelvorBase:Ing")
        .expect("root must have Ing child");
    assert_eq!(
        ing_child.source_id, "gather:MelvorBase:Mining:MelvorBase:MineIng",
        "BestAfkSchedule must credit +0.1*total_xp on non-root Mining (3366/hr) over 0-XP Shop (40/hr)"
    );
}

/// R08-F4 regression: Farming compost consumed during passive batch execution must be debited from
/// `TrialStockLedger` even when `fund_gp == false` in `TargetQuantity` mode so a single banked
/// compost cannot be double-spent by downstream active ingredient branches (`Crop2` [Farming using
/// `Z_RichCompost`] -> `HerbSeed` [Artisan recipe taking `1 Z_RichCompost`] -> `Z_RichCompost`
/// [Shop, 1 in bank]).
#[test]
fn r08_f4_passive_compost_and_automation_debited_when_fund_gp_false() {
    use mi2_data::profile::FarmingPlotAssignment;
    use mi2_data::{
        ArtisanRecipe, CompostCapability, FarmingCategory, FarmingPlot, FarmingRecipe,
        ShopProvides, ShopPurchase,
    };

    let mut catalog = GameCatalog::default();
    for id in ["MelvorBase:HerbSeed", "MelvorBase:Crop2"] {
        catalog.items.insert(id.into(), make_item(id, 10));
    }
    // Compost gives +100% product quantity on Farming.
    let mut compost = make_item("MelvorBase:Z_RichCompost", 5);
    compost.capabilities.compost = Some(CompostCapability {
        compost_modifier_template: vec![ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:FarmingAction".into(),
                name: "PercentProductQuantity".into(),
            },
            value: 1.0,
            local_context: Some(json!({
                "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" }
            })),
            from_context: None,
            condition: None,
            scaling: None,
        }],
    });
    catalog
        .items
        .insert("MelvorBase:Z_RichCompost".into(), compost);

    catalog.farming_categories.insert(
        "MelvorBase:Allotments".into(),
        FarmingCategory {
            id: "MelvorBase:Allotments".into(),
            display_name: "Allotments".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: true,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_plots.insert(
        "MelvorBase:Plot1".into(),
        FarmingPlot {
            id: "MelvorBase:Plot1".into(),
            display_name: "Plot 1".into(),
            category: "MelvorBase:Allotments".into(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    // Passive root: Crop2 uses Z_RichCompost on Plot1 and requires 1 HerbSeed.
    catalog.farming_recipes.insert(
        "MelvorBase:Crop2".into(),
        FarmingRecipe {
            id: "MelvorBase:Crop2".into(),
            display_name: "Crop 2".into(),
            icon: String::new(),
            category: "MelvorBase:Allotments".into(),
            base_experience: 10.0,
            base_interval: 3_600_000.0,
            product: ItemQty {
                item_id: "MelvorBase:Crop2".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:HerbSeed".into(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: Vec::new(),
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            can_water: Some(false),
            can_compost: Some(true),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
        },
    );
    // Active child: HerbSeed crafted from 1 Z_RichCompost.
    catalog.artisan_recipes.insert(
        "MelvorBase:MakeSeed".into(),
        ArtisanRecipe {
            id: "MelvorBase:MakeSeed".into(),
            skill_id: "MelvorBase:Crafting".into(),
            display_name: "Make Seed".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 5.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Z_RichCompost".into(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:HerbSeed".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );
    // Grandchild source: Shop sells Z_RichCompost for 1 GP.
    catalog.shop_purchases.insert(
        "MelvorBase:BuyCompost".into(),
        ShopPurchase {
            id: "MelvorBase:BuyCompost".into(),
            display_name: "Buy Compost".into(),
            icon: String::new(),
            description: None,
            subcategory: "Farming".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Z_RichCompost".into(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
                bonuses: None,
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 1,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Farming", 50);
    profile.set_skill_level("MelvorBase:Crafting", 50);
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:Plot1".into());
    profile.farming.plot_assignments.insert(
        "MelvorBase:Plot1".into(),
        FarmingPlotAssignment {
            compost_item_id: Some("MelvorBase:Z_RichCompost".into()),
            ..Default::default()
        },
    );
    // Only 1 Z_RichCompost in bank! Passive Farming (Crop2) consumes it when planting and MUST
    // debit TrialStockLedger even when fund_gp == false, so downstream HerbSeed crafting sees 0
    // banked Z_RichCompost and must buy 1 from Shop instead of double-spending the banked unit!
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Z_RichCompost", 1);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "MelvorBase:Crop2".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(1);
    req.fund_gp = false; // Default that triggered R08-F4!
    req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req.stage1_trials = 2;
    req.stage2_trials = 2;

    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .expect("Farming -> Crafting -> Compost chain should succeed");

    let seed_child = report
        .root
        .children
        .iter()
        .find(|c| c.item_id == "MelvorBase:HerbSeed")
        .expect("Crop2 must have HerbSeed child");
    let compost_grandchild = seed_child
        .children
        .iter()
        .find(|c| c.item_id == "MelvorBase:Z_RichCompost")
        .expect("HerbSeed must have Z_RichCompost grandchild");
    assert!(
        compost_grandchild.qty_from_bank < 1e-6,
        "Farming consumed the sole banked Z_RichCompost; HerbSeed must not double-spend it from bank (qty_from_bank={}, qty_farmed={})",
        compost_grandchild.qty_from_bank,
        compost_grandchild.qty_farmed
    );
    assert!(
        compost_grandchild.qty_farmed >= 1.0 - 1e-6,
        "HerbSeed must buy 1 Z_RichCompost from Shop after Farming debited the banked unit (qty_farmed={})",
        compost_grandchild.qty_farmed
    );
}
