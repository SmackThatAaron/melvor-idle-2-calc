use mi2_data::profile::{AfkSchedule, PlayerProfile, RanchingEnclosureAssignment};
use mi2_data::{
    ComponentModifier, CostBundle, GameCatalog, ItemQty, MasteryGuildTask, RanchingAnimal,
    RanchingAnimalVariant, RanchingEnclosure, StatKey,
};
use mi2_sim::mastery::{MasteryRushRequest, plan_mastery_rush};
use mi2_sim::passive::{PassiveDemand, partition_passive_slots, simulate_passive_trial};
use mi2_sim::runner::SimJobToken;
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

#[test]
fn ranching_credits_each_living_animal_and_debits_base_feed() {
    let pig = "MelvorBase:Pig";
    let child = "MelvorBase:PigChild";
    let grain = "MelvorBase:Grain";
    let mut catalog = GameCatalog::default();
    catalog.ranching_animals.insert(
        pig.to_string(),
        RanchingAnimal {
            id: pig.to_string(),
            display_name: "Pig".to_string(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 1.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 5_400_000.0,
            product_interval: 3_600_000.0,
            base_variant: Some(child.to_string()),
            variants: Vec::new(),
            products: vec![ItemQty {
                item_id: "MelvorBase:RawMeat".to_string(),
                quantity: 2,
            }],
            eats: vec![ItemQty {
                item_id: grain.to_string(),
                quantity: 30,
            }],
            treats: Vec::new(),
            requires_pets: false,
            pack_satisfaction_bonuses: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.ranching_animal_variants.insert(
        child.to_string(),
        RanchingAnimalVariant {
            id: child.to_string(),
            display_name: "Child".to_string(),
            icon: String::new(),
            requirements: Vec::new(),
            self_bonuses: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:RanchingAction".to_string(),
                    name: "PercentEatsQuantity".to_string(),
                },
                value: -0.10,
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

    let mut profile = PlayerProfile::default();
    for (land_id, enclosure_id, limit) in [
        ("MelvorBase:Land1", "MelvorBase:PigPen1", 2),
        ("MelvorBase:Land2", "MelvorBase:PigPen2", 3),
    ] {
        catalog.ranching_enclosures.insert(
            enclosure_id.to_string(),
            RanchingEnclosure {
                id: enclosure_id.to_string(),
                display_name: "Pig Pen".to_string(),
                icon: String::new(),
                animals: vec![pig.to_string()],
                animal_limit: limit,
                costs: CostBundle::default(),
                upgrades_to: None,
                requirements: Vec::new(),
                display_requirements: Vec::new(),
                category: None,
            },
        );
        profile.ranching.unlocked_lands.insert(land_id.to_string());
        profile.ranching.enclosures.insert(
            land_id.to_string(),
            RanchingEnclosureAssignment {
                enclosure_id: enclosure_id.to_string(),
                ..RanchingEnclosureAssignment::default()
            },
        );
    }
    let schedule = AfkSchedule::SingleWindow {
        hours: 2.0,
        offline_cap_hours: Some(1.0),
    };
    let demand = PassiveDemand::ranching(pig, None, 0).with_duration_hours(4.0);
    let plan = partition_passive_slots(&catalog, &profile, &[demand], &schedule, false);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
    let outcome = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);

    // The five pigs each live 90 active minutes and eat one full ration before they die.
    assert_eq!(outcome.ranching_animal_minutes_alive.get(pig), Some(&450));
    assert_eq!(outcome.ingredients_consumed.get(grain), Some(&150));

    let statistic = "MelvorBase:RanchingAnimalTimeSpentAliveStatistic";
    profile
        .ranching_animal_statistics
        .entry(statistic.to_string())
        .or_default()
        .insert(pig.to_string(), 299.2);
    profile.afk_schedule = AfkSchedule::Continuous;
    profile.ranching.manual_checkin_lag_hours = 0.0;
    // Isolate animal-time progress from the cost of obtaining feed.
    profile.owned_pool.set_bank_quantity(grain, 20_000);
    catalog.mastery_guild_tasks.insert(
        "MelvorBase:RanchingTask158".to_string(),
        MasteryGuildTask {
            id: "MelvorBase:RanchingTask158".to_string(),
            skill_id: Some("MelvorBase:Ranching".to_string()),
            category: "MelvorBase:Easy".to_string(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:RanchingAnimalStatistic",
                "Data": {"Statistic": statistic, "Animal": pig, "Value": 600, "IsOr": false}
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    let report = plan_mastery_rush(
        &catalog,
        &MasteryRushRequest {
            profile,
            skill_id: "MelvorBase:Ranching".to_string(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .expect("plan ranching mastery");
    let task = &report.all_tasks[0];
    // Each of the five pigs earns credit for completed minutes.
    let hours = (300.8_f64 * 60.0 / 5.0).ceil() / 60.0;
    assert!((task.progress_per_hour - 300.8 / hours).abs() < 1e-9);
    assert!((task.estimated_hours - hours).abs() < 1e-9);
}

#[test]
fn step3_passive_fixes_expired_animal_permanent_flower_tail_minutes_and_mill() {
    use mi2_data::profile::{RanchingAnimalSnapshot, RanchingLandSnapshot, RanchingSnapshot};
    use mi2_data::{FarmingCategory, FarmingPlot, FarmingRecipe, GrainMillRecipe, ModifierBundle};

    let mut catalog = GameCatalog::default();
    catalog.farming_categories.insert(
        "cat:Flower".into(),
        FarmingCategory {
            id: "cat:Flower".into(),
            display_name: "Flower".into(),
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
    catalog.farming_plots.insert(
        "p:Flower".into(),
        FarmingPlot {
            id: "p:Flower".into(),
            display_name: "Flower Plot".into(),
            category: "cat:Flower".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.farming_recipes.insert(
        "r:PermFlower".into(),
        FarmingRecipe {
            id: "r:PermFlower".into(),
            display_name: "Perm Flower".into(),
            icon: String::new(),
            category: "cat:Flower".into(),
            base_experience: 1.0,
            base_interval: 3_600_000.0,
            product: ItemQty {
                item_id: "i:Petal".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "i:Seed".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: Some(ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:FarmingAction".into(),
                        name: "PercentBonusesWhileGrowing".into(),
                    },
                    value: 0.5,
                    local_context: Some(json!({
                        "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" }
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            }),
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut profile = PlayerProfile::default();
    profile.farming.unlocked_plots.insert("p:Flower".into());
    profile.farming.plot_assignments.insert(
        "p:Flower".into(),
        mi2_data::profile::FarmingPlotAssignment {
            recipe_id: Some("r:PermFlower".into()),
            providing_bonuses: false,
            is_growing: Some(false),
            auto_plant: true,
            ..Default::default()
        },
    );
    // Permanent BonusesWhenGrown recipe (grown_interval = 0.0) consumes 1 seed and stays grown.
    profile.owned_pool.set_bank_quantity("i:Seed", 50);
    let f_plan = partition_passive_slots(
        &catalog,
        &profile,
        &[PassiveDemand::farming("r:PermFlower", 0).with_duration_hours(24.0)],
        &AfkSchedule::Continuous,
        true,
    );
    let f_out = simulate_passive_trial(
        &catalog,
        &profile,
        &f_plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(7),
    );
    assert_eq!(
        f_out
            .ingredients_consumed
            .get("i:Seed")
            .copied()
            .unwrap_or(0),
        1,
        "permanent grown_interval=0 flower must plant once instead of replanting every hour"
    );

    // Expired imported Ranching animal is skipped so pen can restock at start_hours,
    // and target_qty > 0 clipped at horizon_end=1.5h credits 90 animal-minutes (not 60).
    let pig = "MelvorBase:Pig";
    catalog.ranching_animals.insert(
        pig.into(),
        RanchingAnimal {
            id: pig.into(),
            display_name: "Pig".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 1.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 7_200_000.0,
            product_interval: 3_600_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "i:Meat".into(),
                quantity: 1,
            }],
            eats: vec![],
            treats: vec![],
            requires_pets: false,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.ranching_enclosures.insert(
        "enc:1".into(),
        RanchingEnclosure {
            id: "enc:1".into(),
            display_name: "Pen".into(),
            icon: String::new(),
            animals: vec![pig.into()],
            animal_limit: 1,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
            category: None,
        },
    );
    let mut r_prof = PlayerProfile::default();
    r_prof.ranching.unlocked_lands.insert("land:1".into());
    r_prof.ranching.enclosures.insert(
        "land:1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "enc:1".into(),
            animals: vec![mi2_data::profile::RanchingAnimalSlot {
                animal_id: pig.into(),
                variant_id: None,
                count: 1,
            }],
            auto_buy_animals: std::collections::BTreeSet::from([pig.into()]),
            ..Default::default()
        },
    );
    r_prof.ranching.snapshot = Some(RanchingSnapshot {
        maintenance_ticks: None,
        food_ticks: None,
        product_ticks: None,
        treat_ticks: None,
        lands: std::collections::BTreeMap::from([(
            "land:1".into(),
            RanchingLandSnapshot {
                enclosure_id: "enc:1".into(),
                maintenance: 1.0,
                custom_ticks: Some(120),
                breed_ticks: None,
                animals: vec![RanchingAnimalSnapshot {
                    animal_id: pig.into(),
                    variant_id: None,
                    active_treats: Default::default(),
                    is_sick: false,
                    hunger: 1.0,
                    safety: 1.0,
                    satisfaction: 0.0,
                    wants_pets: false,
                    pet_count: 0,
                    lifespan_ticks: 2.1,
                    variant_ticks: 0.0,
                    pet_ticks: 0.0,
                }],
            },
        )]),
    });
    let r_plan = partition_passive_slots(
        &catalog,
        &r_prof,
        &[PassiveDemand::ranching(pig, None, 1000).with_duration_hours(1.5)],
        &AfkSchedule::Continuous,
        true,
    );
    let r_out = simulate_passive_trial(
        &catalog,
        &r_prof,
        &r_plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(11),
    );
    assert_eq!(
        r_out
            .ranching_animal_minutes_alive
            .get(pig)
            .copied()
            .unwrap_or(0),
        90,
        "target_qty > 0 clipped at 1.5h must credit full 90 animal-minutes"
    );

    // Grain Mill does not perform a phantom refill at horizon_end (2 crafts fill hopper at t=0,
    // leaving 3000 grain in bank so can_refill_afford == true at t=10m when horizon_end hits).
    catalog.grain_mill_recipes.insert(
        "gm:Flour".into(),
        GrainMillRecipe {
            id: "gm:Flour".into(),
            display_name: "Flour".into(),
            icon: String::new(),
            category: None,
            base_experience: 1.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "i:Grain".into(),
                    quantity: 3000,
                }],
                currencies: vec![],
            },
            product: ItemQty {
                item_id: "i:Flour".into(),
                quantity: 1,
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut gm_prof = PlayerProfile::default();
    gm_prof.owned_pool.set_bank_quantity("i:Grain", 9000);
    let gm_plan = partition_passive_slots(
        &catalog,
        &gm_prof,
        &[PassiveDemand::grain_mill("gm:Flour", 0).with_duration_hours(10.0 / 60.0)],
        &AfkSchedule::Continuous,
        false,
    );
    let gm_out = simulate_passive_trial(
        &catalog,
        &gm_prof,
        &gm_plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(13),
    );
    assert_eq!(
        gm_out.active_overhead_hours, 0.0,
        "Grain Mill must not charge phantom refill overhead at horizon_end"
    );
}
