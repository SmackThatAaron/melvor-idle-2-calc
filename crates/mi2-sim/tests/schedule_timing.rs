use mi2_data::profile::{AfkSchedule, PlayerProfile};
use mi2_data::{CostBundle, FarmingCategory, FarmingPlot, FarmingRecipe, GameCatalog, ItemQty};
use mi2_sim::passive::{
    PassiveDemand, PassiveTrialOutcome, partition_passive_slots, simulate_passive_trial,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;

fn crops(
    order: &[&str],
    seeds: u64,
    target: u64,
    horizon: f64,
    schedule: AfkSchedule,
) -> PassiveTrialOutcome {
    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_bank_quantity("Seed", seeds);
    profile.offline_cap_hours = Some(1.);
    catalog.farming_categories.insert(
        "Field".into(),
        FarmingCategory {
            id: "Field".into(),
            display_name: "Field".into(),
            icon: String::new(),
            disease_value_adjuster: 0.,
            pest_value_adjuster: 0.,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut demands = vec![];
    for &id in order {
        if id == "Pig" {
            use mi2_data::profile::RanchingEnclosureAssignment;
            use mi2_data::{RanchingAnimal, RanchingEnclosure};
            catalog.ranching_animals.insert(
                id.into(),
                RanchingAnimal {
                    id: id.into(),
                    display_name: id.into(),
                    display_name_plural: None,
                    icon: String::new(),
                    category: None,
                    base_experience: 1.,
                    purchase_costs: CostBundle::default(),
                    base_variant_interval: 0.,
                    lifespan_interval: 7_200_000.,
                    product_interval: 3_600_000.,
                    base_variant: None,
                    variants: vec![],
                    products: vec![ItemQty {
                        item_id: "Meat".into(),
                        quantity: 1,
                    }],
                    eats: vec![ItemQty {
                        item_id: "Seed".into(),
                        quantity: 1,
                    }],
                    treats: vec![],
                    requires_pets: false,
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
                    animals: vec![id.into()],
                    animal_limit: 1,
                    costs: CostBundle::default(),
                    upgrades_to: None,
                    requirements: vec![],
                    display_requirements: vec![],
                    category: None,
                },
            );
            profile.ranching.unlocked_lands.insert("Land".into());
            profile.ranching.enclosures.insert(
                "Land".into(),
                RanchingEnclosureAssignment {
                    enclosure_id: "Pen".into(),
                    ..Default::default()
                },
            );
            let mut demand = PassiveDemand::ranching(id, None, 0).with_duration_hours(horizon);
            demand.assume_infinite_inputs = false;
            demands.push(demand);
            continue;
        }
        if id == "Mill" {
            catalog.grain_mill_recipes.insert(
                id.into(),
                mi2_data::GrainMillRecipe {
                    id: id.into(),
                    display_name: id.into(),
                    icon: String::new(),
                    category: None,
                    base_experience: 1.,
                    product: ItemQty {
                        item_id: "Flour".into(),
                        quantity: 1,
                    },
                    ingredients: CostBundle {
                        items: vec![ItemQty {
                            item_id: "Seed".into(),
                            quantity: 6000,
                        }],
                        currencies: vec![],
                    },
                    requirements: vec![],
                    display_requirements: vec![],
                },
            );
            let mut demand = PassiveDemand::grain_mill(id, target).with_duration_hours(horizon);
            demand.assume_infinite_inputs = false;
            demands.push(demand);
            continue;
        }
        let plot = format!("Plot{id}");
        profile.farming.unlocked_plots.insert(plot.clone());
        catalog.farming_plots.insert(
            plot.clone(),
            FarmingPlot {
                id: plot.clone(),
                display_name: plot,
                category: "Field".into(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.farming_recipes.insert(
            id.into(),
            FarmingRecipe {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                category: "Field".into(),
                base_experience: 10.,
                base_interval: if id == "Slow" { 7_200_000. } else { 3_600_000. },
                product: ItemQty {
                    item_id: id.into(),
                    quantity: 1,
                },
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "Seed".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                disease_value_adjuster: 0.,
                pest_value_adjuster: 0.,
                automation_costs: if id == "Auto" {
                    CostBundle {
                        items: vec![ItemQty {
                            item_id: "Seed".into(),
                            quantity: 1,
                        }],
                        currencies: vec![],
                    }
                } else {
                    CostBundle::default()
                },
                automation_requirements: vec![],
                free_auto_watering_requirements: vec![],
                regrows: 0,
                regrow_interval: 0.,
                grown_interval: 0.,
                bonuses_when_grown: None,
                requirements: vec![],
                display_requirements: vec![],
                can_water: None,
                can_compost: None,
                attracts_disease: None,
                attracts_pests: None,
            },
        );
        let mut demand = PassiveDemand::farming(id, target).with_duration_hours(horizon);
        demand.assume_infinite_inputs = false;
        demand.automated_override = Some(id == "Auto");
        demand.slot_override = Some(1);
        demands.push(demand);
    }
    let plan = partition_passive_slots(&catalog, &profile, &demands, &schedule, false);
    simulate_passive_trial(
        &catalog,
        &profile,
        &plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(77),
    )
}

#[test]
fn shared_seeds_fund_initial_plantings_then_the_first_replant() {
    for order in [["Slow", "Fast"], ["Fast", "Slow"]] {
        for seeds in [2, 3] {
            let result = crops(&order, seeds, 0, 5., AfkSchedule::Continuous);
            assert_eq!(result.ingredients_consumed["Seed"], seeds);
            assert_eq!(result.products.get("Slow"), Some(&1), "{order:?} {seeds}");
            assert_eq!(result.products.get("Fast"), Some(&(seeds - 1)));
        }
    }
}

#[test]
fn capped_manual_harvest_waits_for_collection_and_stops_before_replant() {
    let run = |h| crops(&["Slow"], 4, 1, h, AfkSchedule::Repeating(vec![3., 5.]));
    let partial = run(7.);
    assert!(partial.products.is_empty());
    assert_eq!(partial.ingredients_consumed["Seed"], 1);
    assert_eq!(partial.passive_wall_hours, 7.);
    let complete = run(24.);
    assert_eq!(complete.products["Slow"], 1);
    assert_eq!(complete.ingredients_consumed["Seed"], 1);
    assert_eq!(complete.passive_wall_hours, 8.);
}

#[test]
fn failed_auto_plant_keeps_the_seed_until_manual_checkin() {
    let run = |h| crops(&["Auto"], 3, 0, h, AfkSchedule::Repeating(vec![3., 5.]));
    let partial = run(3.);
    assert_eq!(partial.products["Auto"], 1);
    assert_eq!(partial.automation_items_consumed["Seed"], 1);
    assert_eq!(partial.ingredients_consumed["Seed"], 1);
    let full = run(8.);
    assert_eq!(full.ingredients_consumed["Seed"], 2);
    assert_eq!(full.automation_items_consumed["Seed"], 1);
    assert_eq!(full.products["Auto"], 2);
}

#[test]
fn steady_arrivals_allow_long_crafts_to_finish() {
    let report = milling(false, 7., &AfkSchedule::Continuous);
    assert_eq!(report.true_xp_per_day, 205. * 25.);
}

#[test]
fn upstream_work_supplies_the_mill_then_the_craft() {
    use mi2_sim::chain::ObjectiveMetric;

    for schedule in [
        AfkSchedule::Continuous,
        AfkSchedule::Repeating(vec![1., 1., 1.]),
    ] {
        // A final mill tick at the deadline cannot fund another craft.
        // Offline, the first window funds 12 flour available after window two.
        let daily_crafts = if schedule.is_continuous() {
            143.
        } else {
            12. * 8.
        };
        let expected_xp = daily_crafts * 25.;
        let expected_flat_gp = if schedule.is_continuous() { 144. } else { 192. };

        // With 1 GP wheat/flour/product, crafting adds 0 net GP while idling 80% of its window,
        // so SteadyState TrueNetGpPerHr maximizes GP via 24h Prep (12 wheat/hr * 24 = 288 GP/day).
        let flat_gp = milling_with(
            true,
            1.,
            1,
            ObjectiveMetric::TrueNetGpPerHr,
            None,
            &schedule,
        );
        assert_eq!(flat_gp.true_net_gp_per_day, 288., "{schedule:?}");
        assert_eq!(flat_gp.true_xp_per_day, 0., "{schedule:?}");
        assert_eq!(flat_gp.total_idle_waste_hours, 0., "{schedule:?}");

        // Target-XP and AFK-schedule objectives select the upstream -> mill -> craft handoff.
        for objective in [
            ObjectiveMetric::EffectiveTargetXpPerHr,
            ObjectiveMetric::BestAfkSchedule,
        ] {
            let report = milling_with(true, 1., 1, objective, None, &schedule);
            assert_eq!(
                report.true_xp_per_day, expected_xp,
                "{schedule:?} {objective:?}"
            );
            assert_eq!(
                report.true_net_gp_per_day, expected_flat_gp,
                "{schedule:?} {objective:?}"
            );
        }

        // When the crafted product adds net GP (+2 GP/craft at 3 GP sell price), TrueNetGpPerHr
        // also selects the handoff: 144 + 143*2 = 430 GP/day (Continuous), (24 + 12*2)*8 = 384 (Repeating).
        let gp_positive = milling_with(
            true,
            1.,
            3,
            ObjectiveMetric::TrueNetGpPerHr,
            None,
            &schedule,
        );
        let expected_profit_gp = expected_flat_gp + daily_crafts * 2.;
        assert_eq!(
            gp_positive.true_xp_per_day, expected_xp,
            "profitable {schedule:?}"
        );
        assert_eq!(
            gp_positive.true_net_gp_per_day, expected_profit_gp,
            "profitable {schedule:?}"
        );
    }
}

fn milling(
    prep: bool,
    minutes: f64,
    schedule: &AfkSchedule,
) -> mi2_sim::schedule::AfkScheduleReport {
    milling_with(
        prep,
        minutes,
        1,
        mi2_sim::chain::ObjectiveMetric::TrueNetGpPerHr,
        None,
        schedule,
    )
}

fn milling_with(
    prep: bool,
    minutes: f64,
    product_sell_gp: i64,
    objective: mi2_sim::chain::ObjectiveMetric,
    target_skill_id: Option<&str>,
    schedule: &AfkSchedule,
) -> mi2_sim::schedule::AfkScheduleReport {
    use mi2_data::GrainMillRecipe;
    use mi2_sim::chain::ChainTarget;
    use mi2_sim::runner::SimJobToken;
    use mi2_sim::skills::SkillActionTarget;
    const WHEAT: &str = "MelvorBase:TestWheat";
    const FLOUR: &str = "MelvorBase:TestFlour";
    let wheat_stock = if prep { 0 } else { 288 };
    use mi2_data::acquisition::AcquisitionIndex;
    use mi2_data::{ArtisanRecipe, ChanceItemQty, CurrencyQty, Item};
    use mi2_sim::chain::ChainRequest;
    use mi2_sim::runner::SimRunner;
    use std::sync::Arc;

    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_bank_quantity(WHEAT, wheat_stock);
    let item_costs = |ids: &[&str]| CostBundle {
        items: ids
            .iter()
            .map(|id| ItemQty {
                item_id: (*id).into(),
                quantity: 1,
            })
            .collect(),
        currencies: Vec::new(),
    };
    {
        let id = FLOUR;
        catalog.grain_mill_recipes.insert(
            id.into(),
            GrainMillRecipe {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                category: None,
                base_experience: 1.0,
                product: ItemQty {
                    item_id: id.into(),
                    quantity: 1,
                },
                ingredients: item_costs(&[WHEAT]),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
    }
    let skill = "MelvorBase:Crafting";
    let recipe_id = "MelvorBase:TestCraft";
    catalog.artisan_recipes.insert(
        recipe_id.into(),
        ArtisanRecipe {
            id: recipe_id.into(),
            skill_id: skill.into(),
            display_name: "Test Craft".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 25.0,
            base_interval: minutes * 60_000.0,
            steps: 1,
            ingredients: item_costs(&[FLOUR]),
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:TestProduct".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );
    for (id, price) in [
        (FLOUR, 1),
        (WHEAT, 1),
        ("MelvorBase:TestProduct", product_sell_gp),
    ] {
        catalog.items.insert(
            id.into(),
            Item {
                id: id.into(),
                display_name: id.into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: price,
                },
                capabilities: Default::default(),
                bank_tags: Vec::new(),
                ignore_completion: false,
            },
        );
    }
    if prep {
        let mut wheat = catalog.artisan_recipes[recipe_id].clone();
        wheat.id = "MelvorBase:Prep".into();
        wheat.skill_id = "MelvorBase:Smithing".into();
        wheat.ingredients = CostBundle::default();
        wheat.products[0].item_id = WHEAT.into();
        wheat.base_interval = 300_000.;
        catalog.artisan_recipes.insert(wheat.id.clone(), wheat);
    }
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let mut request = ChainRequest::new(
        profile,
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: skill.into(),
            recipe_id: recipe_id.into(),
            alternative_reward_mode_id: None,
        }),
    );
    request.objective = objective;
    request.target_skill_id = target_skill_id.map(str::to_owned);
    runner
        .optimize_afk_schedule(&request, schedule, &SimJobToken::new())
        .unwrap()
}

#[test]
fn mill_refill_cannot_take_an_earlier_planting() {
    for order in [["Mill", "Fast"], ["Fast", "Mill"]] {
        let result = crops(&order, 12000, 2, 3., AfkSchedule::Continuous);
        assert_eq!(result.products.get("Fast"), Some(&2), "{order:?}");
        assert_eq!(result.products.get("Flour"), Some(&1));
    }
}

#[test]
fn later_feed_cannot_take_an_earlier_planting() {
    for order in [["Pig", "Slow"], ["Slow", "Pig"]] {
        let result = crops(&order, 1, 1, 2., AfkSchedule::Continuous);
        assert_eq!(result.products.get("Slow"), Some(&1), "{order:?}");
        assert!(result.ranching_animal_minutes_alive["Pig"] > 0);
        assert_eq!(result.ingredients_consumed["Seed"], 1);
    }
}

fn ore_bar_catalog(
    ore_interval_ms: f64,
    bar_interval_ms: f64,
    ore_per_bar: i64,
    bar_sell_gp: i64,
    extra_catalyst: bool,
) -> GameCatalog {
    use mi2_data::acquisition::AcquisitionIndex;
    use mi2_data::{ArtisanRecipe, ChanceItemQty, CurrencyQty, Item, MiningRecipe};

    let item = |id: &str, price: i64| Item {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".into(),
            quantity: price,
        },
        capabilities: Default::default(),
        bank_tags: Vec::new(),
        ignore_completion: false,
    };
    let mut catalog = GameCatalog::default();
    catalog.items.insert("Test:Ore".into(), item("Test:Ore", 1));
    catalog
        .items
        .insert("Test:Bar".into(), item("Test:Bar", bar_sell_gp));
    if extra_catalyst {
        catalog
            .items
            .insert("Test:Catalyst".into(), item("Test:Catalyst", 1));
    }
    catalog.mining_recipes.insert(
        "Test:MineOre".into(),
        MiningRecipe {
            id: "Test:MineOre".into(),
            display_name: "Mine Ore".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 0.0,
            base_interval: ore_interval_ms,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "Test:Ore".into(),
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
    let mut ingredients = vec![ItemQty {
        item_id: "Test:Ore".into(),
        quantity: ore_per_bar,
    }];
    if extra_catalyst {
        ingredients.push(ItemQty {
            item_id: "Test:Catalyst".into(),
            quantity: 1,
        });
    }
    catalog.artisan_recipes.insert(
        "Test:SmeltBar".into(),
        ArtisanRecipe {
            id: "Test:SmeltBar".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Smelt Bar".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: bar_interval_ms,
            steps: 1,
            ingredients: CostBundle {
                items: ingredients,
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "Test:Bar".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    catalog
}

#[test]
fn split_and_unsplit_windows_preserve_meaningful_and_handoff_progress() {
    use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
    use mi2_sim::runner::{SimJobToken, SimRunner};
    use mi2_sim::skills::SkillActionTarget;
    use std::sync::Arc;

    // 1. Splitting a funded 0.375h window in a 24h cycle into [0.1875, 0.1875] must match unsplit
    // [0.375] even when TrueNetGpPerHr with target_skill_id relies on meaningful root work (>= 0.25h/day).
    let catalog = Arc::new(ore_bar_catalog(45_000., 45_000., 1, 1, false));
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_bank_quantity("Test:Ore", 30);
    let runner = SimRunner::new(catalog, profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Smithing".into(),
            recipe_id: "Test:SmeltBar".into(),
            alternative_reward_mode_id: None,
        }),
    );
    req.mode = CalcMode::SteadyState;
    req.objective = ObjectiveMetric::TrueNetGpPerHr;
    req.target_skill_id = Some("MelvorBase:Smithing".into());
    req.stage1_trials = 8;

    let unsplit = runner
        .optimize_afk_schedule(
            &req,
            &AfkSchedule::Repeating(vec![0.375, 23.625]),
            &SimJobToken::new(),
        )
        .unwrap();
    let split = runner
        .optimize_afk_schedule(
            &req,
            &AfkSchedule::Repeating(vec![0.1875, 0.1875, 23.625]),
            &SimJobToken::new(),
        )
        .unwrap();
    assert_eq!(unsplit.true_xp_per_day, 300.);
    assert_eq!(split.true_xp_per_day, unsplit.true_xp_per_day);
    assert_eq!(split.true_net_gp_per_day, unsplit.true_net_gp_per_day);
    assert_eq!(split.total_idle_waste_hours, 0.);

    // 2. Continuous passive delivery splitting (144 5m sub-blocks at 4m/5m = 80% active)
    // must still count as meaningful root work when target_skill_id is set.
    let cont_split = milling_with(
        true,
        4.,
        1,
        ObjectiveMetric::TrueNetGpPerHr,
        Some("MelvorBase:Crafting"),
        &AfkSchedule::Continuous,
    );
    assert_eq!(cont_split.true_xp_per_day, 143. * 25.);

    // 3. A short first window (3m < 5m Prep) in a split repeating cycle must keep the
    // passive handoff armed until Block 1 (57m -> 11 wheat) supplies the mill.
    let split_handoff = milling_with(
        true,
        1.,
        1,
        ObjectiveMetric::EffectiveTargetXpPerHr,
        None,
        &AfkSchedule::Repeating(vec![0.05, 0.95, 1., 1.]),
    );
    assert_eq!(split_handoff.true_xp_per_day, 11. * 8. * 25.);
}

#[test]
fn steady_arrivals_allow_long_cooking_crafts_to_finish() {
    use mi2_data::acquisition::AcquisitionIndex;
    use mi2_data::{ChanceItemQty, CookingRecipe, CurrencyQty, GrainMillRecipe, Item};
    use mi2_sim::chain::{ChainRequest, ChainTarget, ObjectiveMetric};
    use mi2_sim::runner::{SimJobToken, SimRunner};
    use mi2_sim::skills::SkillActionTarget;
    use std::sync::Arc;

    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_bank_quantity("Test:Wheat", 288);
    for id in ["Test:Wheat", "Test:Flour", "Test:Bread"] {
        catalog.items.insert(
            id.into(),
            Item {
                id: id.into(),
                display_name: id.into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 1,
                },
                capabilities: Default::default(),
                bank_tags: Vec::new(),
                ignore_completion: false,
            },
        );
    }
    catalog.grain_mill_recipes.insert(
        "Test:Flour".into(),
        GrainMillRecipe {
            id: "Test:Flour".into(),
            display_name: "Flour".into(),
            icon: String::new(),
            category: None,
            base_experience: 1.0,
            product: ItemQty {
                item_id: "Test:Flour".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "Test:Wheat".into(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.cooking_recipes.insert(
        "Test:Bread".into(),
        CookingRecipe {
            id: "Test:Bread".into(),
            display_name: "Bread".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 25.0,
            base_interval: 7. * 60_000.0,
            difficulty: 0.0,
            products: vec![ChanceItemQty {
                item_id: "Test:Bread".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "Test:Flour".into(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::SkillAction(SkillActionTarget::Cooking {
            recipe_id: "Test:Bread".into(),
        }),
    );
    req.objective = ObjectiveMetric::EffectiveTargetXpPerHr;
    let report = runner
        .optimize_afk_schedule(&req, &AfkSchedule::Continuous, &SimJobToken::new())
        .unwrap();
    assert_eq!(report.true_xp_per_day, 205. * 25.);
}

#[test]
fn slow_first_activity_does_not_displace_faster_funded_batches() {
    use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
    use mi2_sim::runner::{SimJobToken, SimRunner};
    use mi2_sim::skills::SkillActionTarget;
    use std::sync::Arc;

    // 1. Slow 20m MineOre in a 15m window finishes 0 ore; must not displace 15 funded 1m bars.
    let catalog = Arc::new(ore_bar_catalog(1_200_000., 60_000., 1, 3, false));
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_bank_quantity("Test:Ore", 15);
    let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Smithing".into(),
            recipe_id: "Test:SmeltBar".into(),
            alternative_reward_mode_id: None,
        }),
    );
    req.mode = CalcMode::AfkSchedule;
    req.stage1_trials = 8;

    for objective in [
        ObjectiveMetric::EffectiveTargetXpPerHr,
        ObjectiveMetric::TotalXpPerHr,
        ObjectiveMetric::TrueNetGpPerHr,
        ObjectiveMetric::BestAfkSchedule,
    ] {
        req.objective = objective;
        let report = runner
            .optimize_afk_schedule(
                &req,
                &AfkSchedule::Repeating(vec![0.25, 0.75]),
                &SimJobToken::new(),
            )
            .unwrap();
        assert_eq!(report.blocks[0].item_id, "Test:Bar", "{objective:?}");
        assert_eq!(report.blocks[0].completed_actions, 15., "{objective:?}");
        assert_eq!(report.blocks[1].item_id, "Test:Ore", "{objective:?}");
        assert_eq!(report.blocks[1].completed_actions, 2., "{objective:?}");
        assert_eq!(report.total_idle_waste_hours, 0., "{objective:?}");
    }

    // 2. On [0.25, 0.25] with 20 banked ore, an aborted 15m MineOre swing (0 ore)
    // must not claim 0% waste and displace 5 extra funded bars in Window 2.
    let mut prof20 = PlayerProfile::default();
    prof20.owned_pool.set_bank_quantity("Test:Ore", 20);
    let runner20 = SimRunner::new(catalog, prof20.clone());
    let mut req20 = req.clone();
    req20.profile = prof20;
    req20.objective = ObjectiveMetric::BestAfkSchedule;
    let rep20 = runner20
        .optimize_afk_schedule(
            &req20,
            &AfkSchedule::Repeating(vec![0.25, 0.25]),
            &SimJobToken::new(),
        )
        .unwrap();
    let total_bars: f64 = rep20
        .blocks
        .iter()
        .map(|b| b.items_produced.get("Test:Bar").copied().unwrap_or(0.))
        .sum();
    assert_eq!(total_bars, 20.);

    // 3. In Continuous mode with slow 10m MineOre and 1,200 funded banked ore (20h),
    // the split must consume the 20h funded batch (~1,221 bars) instead of 21.8h mining (130 bars).
    let cont_cat = Arc::new(ore_bar_catalog(600_000., 60_000., 1, 3, false));
    let mut cont_prof = PlayerProfile::default();
    cont_prof.owned_pool.set_bank_quantity("Test:Ore", 1_200);
    let cont_runner = SimRunner::new(cont_cat, cont_prof.clone());
    let mut cont_req = req20;
    cont_req.profile = cont_prof;
    let cont_rep = cont_runner
        .optimize_afk_schedule(&cont_req, &AfkSchedule::Continuous, &SimJobToken::new())
        .unwrap();
    let cont_bars: f64 = cont_rep
        .blocks
        .iter()
        .map(|b| b.items_produced.get("Test:Bar").copied().unwrap_or(0.))
        .sum();
    assert!(
        cont_bars >= 1_220.,
        "expected funded batch + tail, got {cont_bars}"
    );
    assert!(
        cont_rep.idle_waste_fraction < 0.01,
        "idle={}",
        cont_rep.idle_waste_fraction
    );

    // 4. Slow upstream > 1h (2h/ore) still gets profiled and funds crafting on [2.0, 1.0].
    let very_slow = Arc::new(ore_bar_catalog(7_200_000., 60_000., 1, 3, false));
    let slow_prof = PlayerProfile::default();
    let slow_runner = SimRunner::new(very_slow, slow_prof.clone());
    let mut slow_req = cont_req;
    slow_req.profile = slow_prof;
    slow_req.objective = ObjectiveMetric::EffectiveTargetXpPerHr;
    let slow_rep = slow_runner
        .optimize_afk_schedule(
            &slow_req,
            &AfkSchedule::Repeating(vec![2., 1.]),
            &SimJobToken::new(),
        )
        .unwrap();
    assert_eq!(slow_rep.blocks[0].completed_actions, 1.);
    assert_eq!(slow_rep.blocks[1].completed_actions, 1.);
    assert_eq!(slow_rep.true_xp_per_day, 80.);
}

#[test]
fn missing_supplies_do_not_displace_funded_work_or_stall_continuous() {
    use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
    use mi2_sim::runner::{SimJobToken, SimRunner};
    use mi2_sim::skills::SkillActionTarget;
    use std::sync::Arc;

    // 1. Partial bank batch (1 ore when recipe requires 2) must not be consumed as 0.5 phantom bars.
    let two_ore_cat = Arc::new(ore_bar_catalog(3_600_000., 60_000., 2, 5, false));
    let mut partial_prof = PlayerProfile::default();
    partial_prof.owned_pool.set_bank_quantity("Test:Ore", 1);
    let partial_runner = SimRunner::new(two_ore_cat, partial_prof.clone());
    let mut req = ChainRequest::new(
        partial_prof,
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Smithing".into(),
            recipe_id: "Test:SmeltBar".into(),
            alternative_reward_mode_id: None,
        }),
    );
    req.mode = CalcMode::AfkSchedule;
    req.objective = ObjectiveMetric::EffectiveTargetXpPerHr;
    req.stage1_trials = 8;
    let partial_rep = partial_runner
        .optimize_afk_schedule(
            &req,
            &AfkSchedule::Repeating(vec![1., 1.]),
            &SimJobToken::new(),
        )
        .unwrap();
    assert_eq!(partial_rep.blocks[0].item_id, "Test:Ore");
    assert_eq!(partial_rep.blocks[1].item_id, "Test:Bar");
    assert_eq!(partial_rep.blocks[1].completed_actions, 1.);

    // 2. Missing unproducible catalyst (0 in bank) in Continuous mode must run 24h MineOre (0% waste),
    // never splitting into 12h MineOre + 12h stalled SmeltBar.
    let cat_missing = Arc::new(ore_bar_catalog(60_000., 60_000., 1, 5, true));
    let zero_prof = PlayerProfile::default();
    let zero_runner = SimRunner::new(Arc::clone(&cat_missing), zero_prof.clone());
    let mut zero_req = req.clone();
    zero_req.profile = zero_prof;
    zero_req.objective = ObjectiveMetric::BestAfkSchedule;
    let zero_rep = zero_runner
        .optimize_afk_schedule(&zero_req, &AfkSchedule::Continuous, &SimJobToken::new())
        .unwrap();
    assert_eq!(zero_rep.blocks.len(), 1);
    assert_eq!(zero_rep.blocks[0].item_id, "Test:Ore");
    assert_eq!(zero_rep.total_idle_waste_hours, 0.);

    // 3. Scarce unproducible catalyst (120 = 2h) in Continuous mode crafts all 120 funded bars
    // and fills the remaining 22h with MineOre (0% waste).
    let mut scarce_prof = PlayerProfile::default();
    scarce_prof
        .owned_pool
        .set_bank_quantity("Test:Catalyst", 120);
    let scarce_runner = SimRunner::new(cat_missing, scarce_prof.clone());
    let mut scarce_req = zero_req;
    scarce_req.profile = scarce_prof;
    let scarce_rep = scarce_runner
        .optimize_afk_schedule(&scarce_req, &AfkSchedule::Continuous, &SimJobToken::new())
        .unwrap();
    let bars: f64 = scarce_rep
        .blocks
        .iter()
        .map(|b| b.items_produced.get("Test:Bar").copied().unwrap_or(0.))
        .sum();
    assert_eq!(bars, 120.);
    assert!(
        scarce_rep.idle_waste_fraction < 1e-6,
        "idle={}",
        scarce_rep.idle_waste_fraction
    );

    // 4. SingleWindow with offline_cap and full stock for effective_cap must stay 1 block.
    let cap_cat = Arc::new(ore_bar_catalog(60_000., 60_000., 1, 3, false));
    let mut cap_prof = PlayerProfile::default();
    cap_prof.owned_pool.set_bank_quantity("Test:Ore", 720);
    let cap_runner = SimRunner::new(cap_cat, cap_prof.clone());
    let mut cap_req = scarce_req;
    cap_req.profile = cap_prof;
    let cap_rep = cap_runner
        .optimize_afk_schedule(
            &cap_req,
            &AfkSchedule::SingleWindow {
                hours: 24.,
                offline_cap_hours: Some(12.),
            },
            &SimJobToken::new(),
        )
        .unwrap();
    assert_eq!(cap_rep.blocks.len(), 1);
    assert_eq!(cap_rep.blocks[0].completed_actions, 720.);
    assert_eq!(cap_rep.blocks[0].active_hours_used, 12.);
}
