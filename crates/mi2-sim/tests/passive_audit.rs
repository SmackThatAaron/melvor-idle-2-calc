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
