use mi2_data::MasteryGuildTask;
use mi2_data::profile::{AfkSchedule, PlayerProfile};
use mi2_data::{CostBundle, FarmingCategory, FarmingPlot, FarmingRecipe, GameCatalog, ItemQty};
use mi2_data::{
    CurrencyQty, RanchingAnimal, RanchingEnclosure, profile::RanchingEnclosureAssignment,
};
use mi2_sim::mastery::{MasteryRushRequest, MasteryTaskStatus, plan_mastery_rush};
use mi2_sim::runner::SimJobToken;
use serde_json::json;

fn continuous_profile() -> PlayerProfile {
    PlayerProfile {
        afk_schedule: AfkSchedule::Continuous,
        ..Default::default()
    }
}

fn fixture() -> (GameCatalog, PlayerProfile) {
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
    profile.farming.unlocked_plots.insert("A".into());
    profile.afk_schedule = AfkSchedule::Continuous;
    (catalog, profile)
}

fn rush(
    catalog: &GameCatalog,
    profile: PlayerProfile,
    skill: &str,
    bank: bool,
) -> mi2_sim::mastery::MasteryRushTaskRow {
    plan_mastery_rush(
        catalog,
        &MasteryRushRequest {
            profile,
            skill_id: skill.into(),
            target_rank_id: None,
            use_bank_stock: bank,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .unwrap()
    .all_tasks
    .remove(0)
}

fn farm(n: u64, seeds: u64, bank: bool) -> mi2_sim::mastery::MasteryRushTaskRow {
    let (mut catalog, mut profile) = fixture();
    profile
        .owned_pool
        .bank_quantities
        .insert("seed".into(), seeds);
    harvest_goal(&mut catalog, n);
    rush(&catalog, profile, "MelvorBase:Farming", bank)
}

fn harvest_goal(catalog: &mut GameCatalog, n: u64) {
    catalog.mastery_guild_tasks.insert(
        "harvest".into(),
        MasteryGuildTask {
            id: "harvest".into(),
            skill_id: Some("MelvorBase:Farming".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:FarmingHarvestRecipe",
                "Data": {"Recipe": "tree", "MaxProgress": n}
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
}

#[test]
fn two_plots_finish_in_waves_and_pay_only_for_started_plantings() {
    for (n, seeds, hours) in [(1, 3, 2.), (2, 6, 2.), (3, 6, 3.), (6, 6, 4.), (7, 12, 6.)] {
        let row = farm(n, seeds, true);
        assert_eq!(row.status, MasteryTaskStatus::Ready, "{row:?}");
        assert!((row.estimated_hours - hours).abs() < 1e-8, "{row:?}");
        assert!(
            row.detail.contains(&format!("seed ×{seeds}")),
            "{}",
            row.detail
        );
    }
}

#[test]
fn unfunded_seed_batch_is_blocked() {
    for (n, seeds, bank) in [(1, 0, true), (1, 2, true), (1, 6, false), (7, 11, true)] {
        let row = farm(n, seeds, bank);
        assert_eq!(row.status, MasteryTaskStatus::Locked, "{row:?}");
    }
}

fn ranch(p: &mut PlayerProfile) -> GameCatalog {
    let mut c = GameCatalog::default();
    c.ranching_animals.insert(
        "Pig".into(),
        RanchingAnimal {
            id: "Pig".into(),
            display_name: "Pig".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 1.,
            purchase_costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 5,
                }],
            },
            base_variant_interval: 0.,
            lifespan_interval: 360_000_000.,
            product_interval: 3_600_000.,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                quantity: 2,
                item_id: "Meat".into(),
            }],
            eats: vec![ItemQty {
                item_id: "grain".into(),
                quantity: 3,
            }],
            treats: vec![],
            requires_pets: false,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_enclosures.insert(
        "Pen".into(),
        RanchingEnclosure {
            id: "Pen".into(),
            display_name: "Pen".into(),
            icon: String::new(),
            category: None,
            animals: vec!["Pig".into()],
            animal_limit: 1,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    for land in ["A", "B"] {
        p.ranching.unlocked_lands.insert(land.into());
        p.ranching.enclosures.insert(
            land.into(),
            RanchingEnclosureAssignment {
                enclosure_id: "Pen".into(),
                ..Default::default()
            },
        );
    }
    c
}

fn raise(hours: f64, gold: i64, grain: u64) -> mi2_sim::mastery::MasteryRushTaskRow {
    let mut p = continuous_profile();
    p.owned_pool.set_currency("MelvorBase:GP", gold);
    p.owned_pool.set_bank_quantity("grain", grain);
    let mut c = ranch(&mut p);
    animal_goal(&mut c, hours);
    rush(&c, p, "MelvorBase:Ranching", true)
}

fn animal_goal(c: &mut GameCatalog, hours: f64) {
    c.mastery_guild_tasks.insert(
        "raise".into(),
        MasteryGuildTask {
            id: "raise".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:RanchingAnimalStatistic",
                "Data": {
                    "Animal": "Pig",
                    "Statistic": "MelvorBase:RanchingAnimalTimeSpentAliveStatistic",
                    "Value": hours
                }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
}

#[test]
fn animal_minutes_pay_up_front_and_feed_on_the_hour() {
    let short = raise(1.01, 10, 0);
    assert_eq!(short.status, MasteryTaskStatus::Ready, "{short:?}");
    assert!((short.estimated_hours - 31. / 60.).abs() < 1e-8);
    assert_eq!(raise(1.01, 9, 0).status, MasteryTaskStatus::Locked);
    let hungry = raise(2., 10, 5);
    assert_eq!(hungry.status, MasteryTaskStatus::Locked);
    assert!(hungry.detail.contains("grain"), "{}", hungry.detail);
    let paid = raise(2., 10, 6);
    assert_eq!(paid.status, MasteryTaskStatus::Ready, "{paid:?}");
    // DLL adds `1.0 / 60.0` per animal-minute: 120 additions = 1.9999999999999978 < 2.0,
    // so 2 Pigs need 121 animal-minutes = 61 wall minutes (61/60 h).
    assert!((paid.estimated_hours - 61. / 60.).abs() < 1e-8);
    assert!(paid.detail.contains("grain ×6"));
}

#[test]
fn growing_plot_uses_saved_timer_and_needs_no_new_seeds() {
    use mi2_data::profile::{FarmingCrop, FarmingPlotAssignment};
    let (mut c, mut p) = fixture();
    harvest_goal(&mut c, 1);
    p.farming.plot_assignments.insert(
        "B".into(),
        FarmingPlotAssignment {
            recipe_id: Some("tree".into()),
            crop: Some(FarmingCrop::Growing { ticks_left: 54000 }),
            ..Default::default()
        },
    );
    let row = rush(&c, p.clone(), "MelvorBase:Farming", true);
    assert_eq!(row.status, MasteryTaskStatus::Ready, "{row:?}");
    assert!((row.estimated_hours - 0.25).abs() < 1e-8, "{row:?}");
    let r = route(c, p, "MelvorBase:Farming");
    let step = &r.steps.last().unwrap().step;
    assert_eq!(step.passive_hours, 0.25);
    assert_eq!(step.actions, 1);
    assert!(step.inputs.is_empty());
}

#[test]
fn near_level_xp_requires_a_real_harvest() {
    let (mut c, mut p) = fixture();
    p.farming.unlocked_plots.remove("B");
    harvest_goal(&mut c, 1);
    let task = c.mastery_guild_tasks.get_mut("harvest").unwrap();
    task.goal = None;
    task.condition_goal = Some(json!({
        "Type":"MelvorBase:Level",
        "Data":{"Component":{"Entity":"MelvorBase:Farming"},"Level":2}
    }));
    p.set_skill_progress(
        "MelvorBase:Farming",
        1,
        mi2_sim::skills::standard_xp_for_level(2) - 1.,
    );
    p.owned_pool.set_bank_quantity("seed", 3);
    let row = rush(&c, p.clone(), "MelvorBase:Farming", true);
    assert_eq!(row.status, MasteryTaskStatus::Ready, "{row:?}");
    assert_eq!(row.estimated_hours, 2.);
    assert!(row.detail.contains("seed ×3"));
    let r = route(c, p, "MelvorBase:Farming");
    assert_eq!(r.final_levels["MelvorBase:Farming"], 2);
    assert_eq!(r.steps.last().unwrap().step.outputs["fruit"], 10);
}

#[test]
fn purchase_xp_can_finish_before_first_feed_or_product() {
    let mut p = PlayerProfile::default();
    let mut c = ranch(&mut p);
    harvest_goal(&mut c, 1);
    let task = c.mastery_guild_tasks.get_mut("harvest").unwrap();
    task.skill_id = Some("MelvorBase:Ranching".into());
    task.goal = None;
    task.condition_goal = Some(json!({
        "Type":"MelvorBase:Level",
        "Data":{"Component":{"Entity":"MelvorBase:Ranching"},"Level":2}
    }));
    p.set_skill_progress(
        "MelvorBase:Ranching",
        1,
        mi2_sim::skills::standard_xp_for_level(2) - 1.,
    );
    p.owned_pool.set_currency("MelvorBase:GP", 10);
    let row = rush(&c, p, "MelvorBase:Ranching", true);
    assert_eq!(row.status, MasteryTaskStatus::Ready, "{row:?}");
    assert!(row.estimated_hours < 1. / 3600., "{row:?}");
}

fn route(mut c: GameCatalog, profile: PlayerProfile, skill: &str) -> mi2_sim::planner::Route {
    use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
    use mi2_sim::runner::SimRunner;
    use std::sync::Arc;
    c.mastery_guild_ranks.insert(
        "rank".into(),
        mi2_data::MasteryGuildRank {
            id: "rank".into(),
            skill_id: Some(skill.into()),
            display_name: "Apprentice".into(),
            point_percent_required: 1.,
        },
    );
    c.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&c);
    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());
    let req = PlannerRequest {
        profile,
        goal: Goal::Mastery {
            skill_id: skill.into(),
            rank_id: Some("rank".into()),
            min_thieving_success_chance: None,
        },
        max_upgrades: 0,
        setup_hours: 0.,
        deep: false,
        excluded_skills: Default::default(),
    };
    let report = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
    report
        .fastest
        .unwrap_or_else(|| panic!("{:?}", report.rejected))
}

#[test]
fn planner_harvests_only_remaining_crops_and_banks_actual_yield() {
    let (mut c, mut p) = fixture();
    harvest_goal(&mut c, 5);
    let skill = "MelvorBase:Farming";
    p.mastery_guild_task_progress
        .entry(skill.into())
        .or_default()
        .entry("harvest".into())
        .or_default()
        .progress = 2.;
    p.owned_pool.set_bank_quantity("seed", 6);
    let r = route(c, p, skill);
    let step = &r.steps.last().unwrap().step;
    assert_eq!(step.activity_id, "tree");
    assert_eq!(step.actions, 3);
    assert_eq!(step.inputs["seed"], 6);
    assert_eq!(step.outputs["fruit"], 30);
    assert!(step.xp_by_skill[skill] > 0.);
    assert_eq!(step.passive_hours, 3.);
}

#[test]
fn planner_funds_animal_hours_and_credits_products() {
    let mut p = continuous_profile();
    p.owned_pool.set_currency("MelvorBase:GP", 10);
    p.owned_pool.set_bank_quantity("grain", 6);
    let mut c = ranch(&mut p);
    animal_goal(&mut c, 3.);
    p.ranching_animal_statistics
        .entry("MelvorBase:RanchingAnimalTimeSpentAliveStatistic".into())
        .or_default()
        .insert("Pig".into(), 1.);
    let r = route(c, p, "MelvorBase:Ranching");
    let step = &r.steps.last().unwrap().step;
    // Starting from 1.0, 120 additions of 1/60 = 2.9999999999999942 < 3.0, so 2 Pigs need 61 wall minutes.
    assert!((step.passive_hours - 61. / 60.).abs() < 1e-8);
    assert_eq!(step.inputs["grain"], 6);
    assert_eq!(step.currencies_spent.values().sum::<u64>(), 10);
    // The engine floors the happiness-adjusted yield across both pens.
    assert_eq!(step.outputs["Meat"], 3);
}

use mi2_sim::passive::{
    PassiveDemand, PassiveTrialOutcome, RanchContinuation, partition_passive_slots,
    simulate_passive_trial,
};

fn batch(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    demand: PassiveDemand,
    ranching: RanchContinuation,
) -> PassiveTrialOutcome {
    use rand_core::SeedableRng;
    use rand_xoshiro::Xoshiro256PlusPlus;
    let mut plan = partition_passive_slots(
        catalog,
        profile,
        &[demand.with_assume_infinite_inputs(false)],
        &profile.afk_schedule,
        false,
    );
    plan.ranching = ranching;
    simulate_passive_trial(
        catalog,
        profile,
        &plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(1),
    )
}

#[test]
fn collection_preserves_regrowth_and_partly_grown_sibling_without_replanting() {
    use mi2_data::profile::{FarmingCrop, FarmingPlotAssignment};
    let (c, mut p) = fixture();
    p.farming.plot_assignments.insert(
        "A".into(),
        FarmingPlotAssignment {
            recipe_id: Some("tree".into()),
            crop: Some(FarmingCrop::Regrowing {
                ticks_left: 54000,
                regrows_remaining: 2,
            }),
            ..Default::default()
        },
    );
    p.owned_pool.set_bank_quantity("seed", 3);
    // Deliberately grow a second crop alongside the imported regrowth.
    let collect = |p: &PlayerProfile| {
        batch(
            &c,
            p,
            PassiveDemand::farming("tree", 1).with_slot_override(2),
            Default::default(),
        )
    };
    let first = collect(&p);
    assert_eq!(first.passive_wall_hours, 0.25);
    assert_eq!(first.ingredients_consumed["seed"], 3);
    assert_eq!(first.products["fruit"], 10);
    assert_eq!(
        first.successor_plots["B"].crop,
        Some(FarmingCrop::Growing { ticks_left: 378000 })
    );
    p.owned_pool.set_bank_quantity("seed", 0);
    p.farming.plot_assignments.extend(first.successor_plots);
    let second = collect(&p);
    assert_eq!(second.passive_wall_hours, 1.);
    assert!(second.ingredients_consumed.is_empty());
    assert_eq!(second.products["fruit"], 10);
    assert_eq!(second.successor_plots["A"].crop, None);
    p.farming.plot_assignments.extend(second.successor_plots);
    let third = collect(&p);
    assert_eq!(third.passive_wall_hours, 0.75);
    assert_eq!(third.products["fruit"], 10);
    assert!(third.ingredients_consumed.is_empty());
}

#[test]
fn split_ranching_retains_pets_feed_and_product_timers() {
    let mut p = continuous_profile();
    let mut c = ranch(&mut p);
    c.ranching_animals.get_mut("Pig").unwrap().requires_pets = true;
    p.owned_pool.set_currency("MelvorBase:GP", 10);
    p.owned_pool.set_bank_quantity("grain", 12);
    let duration = |h| PassiveDemand::ranching("Pig", None, 0).with_duration_hours(h);
    let whole = batch(&c, &p, duration(2.), Default::default());
    let first = batch(&c, &p, duration(0.375), Default::default());
    assert_eq!(first.currencies_consumed.values().sum::<u64>(), 10);
    assert_eq!(first.ranching_animal_minutes_alive["Pig"], 44);
    assert!(first.products.is_empty());
    assert_eq!(first.xp_by_skill["MelvorBase:Ranching"], 22.);
    p.owned_pool.set_currency("MelvorBase:GP", 0);
    let second = batch(&c, &p, duration(0.625), first.successor_ranching);
    assert_eq!(second.ranching_animal_minutes_alive["Pig"], 76);
    assert!(second.currencies_consumed.is_empty());
    assert_eq!(second.ingredients_consumed["grain"], 6);
    p.owned_pool.set_bank_quantity("grain", 6);
    let third = batch(&c, &p, duration(1.), second.successor_ranching);
    assert!(third.currencies_consumed.is_empty());
    assert_eq!(third.ingredients_consumed["grain"], 6);
    assert_eq!(
        third.products["Meat"] + second.products["Meat"],
        whole.products["Meat"]
    );
    let skill = "MelvorBase:Ranching";
    assert!(
        (first.xp_by_skill[skill] + second.xp_by_skill[skill] + third.xp_by_skill[skill]
            - whole.xp_by_skill[skill])
            .abs()
            < 1e-9
    );
}

#[test]
fn planner_imports_occupied_pen_without_purchase_or_first_pet_xp() {
    let mut p = continuous_profile();
    let mut c = ranch(&mut p);
    c.ranching_animals.get_mut("Pig").unwrap().requires_pets = true;
    animal_goal(&mut c, 1.);
    p.ranching.enclosures.get_mut("A").unwrap().animals.push(
        mi2_data::profile::RanchingAnimalSlot {
            animal_id: "Pig".into(),
            variant_id: None,
            count: 1,
        },
    );
    p.owned_pool.set_currency("MelvorBase:GP", 5);
    let r = route(c, p, "MelvorBase:Ranching");
    let step = &r.steps.last().unwrap().step;
    assert_eq!(step.passive_hours, 0.5);
    assert_eq!(step.currencies_spent.values().sum::<u64>(), 5);
    assert_eq!(step.xp_by_skill["MelvorBase:Ranching"], 11.);
    assert!(step.outputs.is_empty());
}

#[test]
fn product_collection_does_not_repeat_output_or_drop_the_coincident_feed() {
    let mut p = continuous_profile();
    let c = ranch(&mut p);
    p.owned_pool.set_currency("MelvorBase:GP", 10);
    p.owned_pool.set_bank_quantity("grain", 6);
    let first = batch(
        &c,
        &p,
        PassiveDemand::ranching("Pig", None, 1),
        Default::default(),
    );
    assert_eq!(first.passive_wall_hours, 1.);
    assert_eq!(first.products["Meat"], 3);
    assert!(first.ingredients_consumed.is_empty());
    p.owned_pool.set_currency("MelvorBase:GP", 0);
    let next = batch(
        &c,
        &p,
        PassiveDemand::ranching("Pig", None, 1),
        first.successor_ranching,
    );
    assert_eq!(next.passive_wall_hours, 1.);
    assert_eq!(next.ingredients_consumed["grain"], 6);
    assert!(next.currencies_consumed.is_empty());
    assert_eq!(next.products["Meat"], 3);
    assert_eq!(next.ranching_animal_minutes_alive["Pig"], 120);
}

#[test]
fn planner_continues_purchased_animals_after_level_task() {
    let mut p = continuous_profile();
    p.afk_schedule = AfkSchedule::Repeating(vec![12.]);
    let mut c = ranch(&mut p);
    let skill = "MelvorBase:Ranching";
    c.mastery_guild_tasks.insert(
        "level".into(),
        MasteryGuildTask {
            id: "level".into(),
            skill_id: Some(skill.into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type":"MelvorBase:Level",
                "Data":{"Component":{"Entity":skill},"Level":2}
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    animal_goal(&mut c, 2.);
    let task = c.mastery_guild_tasks.get_mut("raise").unwrap();
    task.linked_task = Some("level".into());
    task.condition_goal = Some(json!({
        "Type": "MelvorBase:ItemStatistic",
        "Data": {"Statistic":"MelvorBase:BankItemFound","Item":"Meat","Value":3}
    }));
    p.set_skill_progress(skill, 1, mi2_sim::skills::standard_xp_for_level(2) - 1.);
    p.owned_pool.set_currency("MelvorBase:GP", 10);
    p.owned_pool.set_bank_quantity("grain", 6);
    let r = route(c, p, skill);
    assert!((r.hours - 1.).abs() < 1e-8, "{:?}", r.steps);
    let steps = r
        .steps
        .iter()
        .map(|s| &s.step)
        .filter(|s| s.activity_id == "Pig")
        .collect::<Vec<_>>();
    assert_eq!(steps.len(), 2, "{steps:?}");
    assert_eq!(steps[0].currencies_spent.values().sum::<u64>(), 10);
    assert!(steps[1].currencies_spent.is_empty());
    assert!((steps[0].passive_hours + steps[1].passive_hours - 1.).abs() < 1e-9);
    assert_eq!(steps[1].outputs["Meat"], 3);
    assert!(steps[1].inputs.is_empty());
}

#[test]
fn single_pen_goal_does_not_combine_pens_or_rebuy_existing_animals() {
    let mut p = continuous_profile();
    let mut c = ranch(&mut p);
    add_treat(&mut c);
    let skill = "MelvorBase:Ranching";
    animal_goal(&mut c, 0.);
    let t = c.mastery_guild_tasks.get_mut("raise").unwrap();
    t.condition_goal = None;
    t.has_trigger_goal = true;
    c.mastery_guild_triggers.insert(
        "raise".into(),
        json!({"Type":"MelvorBase:RanchingSameAnimalCount",
        "Data":{"Animal":"Pig","MinimumCount":2,"SameEnclosure":true}}),
    );
    p.owned_pool.set_currency("MelvorBase:GP", 5);
    for pen in p.ranching.enclosures.values_mut() {
        pen.animals.push(mi2_data::profile::RanchingAnimalSlot {
            animal_id: "Pig".into(),
            variant_id: None,
            count: 1,
        });
    }
    assert_eq!(
        rush(&c, p.clone(), skill, true).status,
        MasteryTaskStatus::Locked
    );
    c.ranching_enclosures.get_mut("Pen").unwrap().animal_limit = 4;
    let plan = route(c, p, skill);
    assert_eq!(plan.steps.len(), 1);
    assert_eq!(plan.steps[0].step.currencies_spent.values().sum::<u64>(), 5);
    assert!(plan.steps[0].step.outputs.is_empty());
    assert!(plan.hours < 1. / 3600.);
}

#[test]
fn petting_charges_the_animals_and_feed_and_stops_on_actual_events() {
    let mut p = continuous_profile();
    p.owned_pool.set_currency("MelvorBase:GP", 10);
    p.owned_pool.set_bank_quantity("grain", 288);
    let mut c = ranch(&mut p);
    c.ranching_animals.get_mut("Pig").unwrap().requires_pets = true;
    animal_goal(&mut c, 0.);
    let t = c.mastery_guild_tasks.get_mut("raise").unwrap();
    t.condition_goal = None;
    t.goal = Some(
        json!({"Type":"MelvorBase:RanchingPetAnimal","Data":{"MaxProgress":3,"Animal":null,"Variant":null}}),
    );
    let skill = "MelvorBase:Ranching";
    let plan = route(c, p, skill);
    let step = &plan.steps[0].step;
    assert_eq!(step.actions, 4);
    assert_eq!(step.currencies_spent.values().sum::<u64>(), 10);
    assert_eq!(step.inputs["grain"], 288);
    assert!((step.passive_hours - 48.).abs() < 1e-8, "{step:?}");
    assert_eq!(plan.steps.len(), 1);
}

fn add_treat(c: &mut GameCatalog) {
    c.ranching_animals
        .get_mut("Pig")
        .unwrap()
        .treats
        .push(mi2_data::RanchingTreat {
            item_id: "apple".into(),
            quantity: 1,
            satisfaction: 0.2,
        });
}

#[test]
fn ranch_treats_are_optional_and_paid_only_when_they_save_a_product_tick() {
    let skill = "MelvorBase:Ranching";
    for (apples, blacklist, treated) in [(0, false, false), (2, true, false), (2, false, true)] {
        let mut p = continuous_profile();
        let mut c = ranch(&mut p);
        add_treat(&mut c);
        c.ranching_animals
            .get_mut("Pig")
            .unwrap()
            .treats
            .push(mi2_data::RanchingTreat {
                item_id: "unavailable".into(),
                quantity: 1,
                satisfaction: 0.2,
            });
        animal_goal(&mut c, 1.);
        c.mastery_guild_tasks
            .get_mut("raise")
            .unwrap()
            .condition_goal = Some(json!({
            "Type":"MelvorBase:ItemStatistic",
            "Data":{"Statistic":"MelvorBase:BankItemFound","Item":"Meat","Value":4}
        }));
        p.owned_pool.set_currency("MelvorBase:GP", 10);
        p.owned_pool.set_bank_quantity("grain", 12);
        p.owned_pool.set_bank_quantity("apple", apples);
        if blacklist {
            p.ranching.blacklisted_treats.insert("apple".into());
        }
        let row = rush(&c, p.clone(), skill, true);
        let label = if treated { "with treats" } else { "no treats" };
        assert!(row.detail.contains(label), "{row:?}");
        let r = route(c, p, skill);
        let step = &r.steps.last().unwrap().step;
        assert!(step.label.contains(label), "{step:?}");
        assert_eq!(step.passive_hours, if treated { 1. } else { 2. });
        assert_eq!(
            step.inputs.get("apple").copied().unwrap_or(0),
            if treated { 2 } else { 0 }
        );
        assert_eq!(step.outputs["Meat"], if treated { 4 } else { 6 });
    }
}

#[test]
fn animal_hours_keep_other_stocked_pens_and_use_banked_treats_on_a_tie() {
    let mut p = continuous_profile();
    let mut c = ranch(&mut p);
    add_treat(&mut c);
    animal_goal(&mut c, 1.);
    p.ranching.enclosures.get_mut("A").unwrap().animals.push(
        mi2_data::profile::RanchingAnimalSlot {
            animal_id: "Cow".into(),
            variant_id: None,
            count: 1,
        },
    );
    p.owned_pool.set_currency("MelvorBase:GP", 10);
    p.owned_pool.set_bank_quantity("grain", 6);
    p.owned_pool.set_bank_quantity("apple", 2);
    let r = route(c, p, "MelvorBase:Ranching");
    let step = &r.steps.last().unwrap().step;
    assert_eq!(step.passive_hours, 1.);
    assert_eq!(step.currencies_spent.values().sum::<u64>(), 5);
    assert_eq!(step.inputs["grain"], 3);
    assert_eq!(step.inputs["apple"], 1);
}

#[test]
fn locked_animal_explains_effective_display_requirement() {
    use mi2_data::requirements::{Requirement, RequirementKind};
    let mut p = PlayerProfile::default();
    let mut c = ranch(&mut p);
    animal_goal(&mut c, 1.);
    c.ranching_animals
        .get_mut("Pig")
        .unwrap()
        .display_requirements
        .push(Requirement {
            is_or: false,
            kind: RequirementKind::Unknown {
                raw_type: "MelvorBase:EnemyTasksCompleted".into(),
                data: json!({}),
            },
        });
    let row = rush(&c, p, "MelvorBase:Ranching", true);
    assert_eq!(row.status, MasteryTaskStatus::Locked);
    assert!(row.detail.contains("EnemyTasksCompleted"), "{row:?}");
}

#[test]
#[ignore = "set MI2_BASE_JSON to the extracted MelvorBase.json"]
fn wolf_hours_and_pen_triggers_report_enemy_task_gate() {
    let json = std::fs::read_to_string(std::env::var("MI2_BASE_JSON").unwrap()).unwrap();
    let mut c = mi2_data::load_catalog_from_str(&json, "", Default::default()).unwrap();
    let mut p = PlayerProfile::default();
    for id in c.skills.keys() {
        p.set_skill_level(id, mi2_data::requirements::MAX_LIVE_SKILL_LEVEL);
    }
    p.set_item_statistic(
        "MelvorBase:WoodcuttingItemGained",
        "MelvorBase:NormalLog",
        200.,
    );
    p.currency_statistics
        .entry("MelvorBase:BankCurrencyFromSale".into())
        .or_default()
        .insert("MelvorBase:GoldPieces".into(), 20_000.);
    let tasks = c
        .mastery_guild_tasks
        .values()
        .filter(|task| {
            task.condition_goal
                .as_ref()
                .or_else(|| c.mastery_guild_triggers.get(&task.id))
                .is_some_and(|g| g["Data"]["Animal"] == "MelvorBase:Wolf")
        })
        .cloned()
        .collect::<Vec<_>>();
    assert!(tasks.iter().any(|t| t.has_trigger_goal));
    assert!(tasks.iter().any(|t| t.condition_goal.is_some()));
    for task in tasks {
        c.mastery_guild_tasks.clear();
        c.mastery_guild_tasks.insert(task.id.clone(), task);
        let row = rush(&c, p.clone(), "MelvorBase:Ranching", true);
        assert_eq!(row.status, MasteryTaskStatus::Locked);
        assert!(row.detail.contains("EnemyTasksCompleted"), "{row:?}");
    }
}

#[test]
fn paid_species_switch_reuses_only_the_planner_stocked_pen() {
    let mut p = continuous_profile();
    let mut c = ranch(&mut p);
    let mut cow = c.ranching_animals["Pig"].clone();
    cow.id = "Cow".into();
    cow.display_name = "Cow".into();
    c.ranching_animals.insert("Cow".into(), cow);
    c.ranching_enclosures
        .get_mut("Pen")
        .unwrap()
        .animals
        .push("Cow".into());
    p.ranching.enclosures.get_mut("A").unwrap().animals.push(
        mi2_data::profile::RanchingAnimalSlot {
            animal_id: "Pig".into(),
            variant_id: None,
            count: 1,
        },
    );
    animal_goal(&mut c, 1.);
    let mut second = c.mastery_guild_tasks["raise"].clone();
    second.id = "second".into();
    second.linked_task = Some("raise".into());
    second.condition_goal.as_mut().unwrap()["Data"]["Animal"] = json!("Cow");
    c.mastery_guild_tasks.insert(second.id.clone(), second);
    p.owned_pool.set_currency("MelvorBase:GP", 10);
    // At hour 1.0, both Land A's live imported Pig (3 grain) and Land B's Cow (3 grain) eat.
    p.owned_pool.set_bank_quantity("grain", 6);
    let r = route(c, p, "MelvorBase:Ranching");
    assert_eq!(r.steps.len(), 2);
    for (row, (animal, hours)) in r.steps.iter().zip([("Pig", 0.5), ("Cow", 1.)]) {
        assert_eq!(row.step.activity_id, animal);
        assert_eq!(row.step.passive_hours, hours);
        assert_eq!(row.step.currencies_spent.values().sum::<u64>(), 5);
    }
}

fn rank_all(
    c: &mut GameCatalog,
    p: &PlayerProfile,
    skill: &str,
) -> mi2_sim::mastery::MasteryRushReport {
    c.mastery_guild_ranks.insert(
        "rank".into(),
        mi2_data::MasteryGuildRank {
            id: "rank".into(),
            skill_id: Some(skill.into()),
            display_name: "Apprentice".into(),
            point_percent_required: 1.,
        },
    );
    c.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(c);
    plan_mastery_rush(
        c,
        &MasteryRushRequest {
            profile: p.clone(),
            skill_id: skill.into(),
            target_rank_id: Some("rank".into()),
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .unwrap()
}

#[test]
fn raising_animals_credits_initial_pets_in_both_estimate_and_replay() {
    let skill = "MelvorBase:Ranching";
    let mut p = continuous_profile();
    p.owned_pool.set_currency("MelvorBase:GP", 10);
    p.owned_pool.set_bank_quantity("grain", 1000);
    let mut c = ranch(&mut p);
    c.ranching_animals.get_mut("Pig").unwrap().requires_pets = true;
    animal_goal(&mut c, 12.);
    let mut pet = c.mastery_guild_tasks["raise"].clone();
    pet.id = "pet".into();
    pet.condition_goal = None;
    pet.goal = Some(json!({"Type":"MelvorBase:RanchingPetAnimal",
        "Data":{"MaxProgress":3,"Animal":"Pig","Variant":null}}));
    c.mastery_guild_tasks.insert(pet.id.clone(), pet);
    let report = rank_all(&mut c, &p, skill);
    assert!(report.can_reach_target);
    assert!(
        (report.total_rush_hours - 48.).abs() < 1e-8,
        "{}",
        report.total_rush_hours
    );
    let pets = report
        .recommended_steps
        .iter()
        .find(|r| r.task_id == "pet")
        .unwrap();
    assert_eq!(pets.current_progress, 2.);
    assert_eq!(pets.remaining_progress, 1.);
    let r = route(c, p, skill);
    assert_eq!(r.steps.len(), 1);
    assert!((r.hours - 48.).abs() < 1e-8);
    assert_eq!(r.steps[0].step.inputs["grain"], 288);
}

#[test]
fn one_pen_run_can_finish_two_animal_hour_goals_before_next_check_in() {
    let skill = "MelvorBase:Ranching";
    let mut p = continuous_profile();
    p.afk_schedule = AfkSchedule::SingleWindow {
        hours: 12.,
        offline_cap_hours: None,
    };
    p.owned_pool.set_currency("MelvorBase:GP", 10);
    p.owned_pool.set_bank_quantity("grain", 100);
    let mut c = ranch(&mut p);
    animal_goal(&mut c, 12.);
    let mut longer = c.mastery_guild_tasks["raise"].clone();
    longer.id = "raise_more".into();
    longer.condition_goal.as_mut().unwrap()["Data"]["Value"] = json!(16.);
    c.mastery_guild_tasks.insert(longer.id.clone(), longer);
    let report = rank_all(&mut c, &p, skill);
    assert!(report.can_reach_target);
    assert!((report.total_rush_hours - 8.).abs() < 1e-8);
    let r = route(c, p, skill);
    assert_eq!(r.steps.len(), 1, "{:?}", r.steps);
    assert!((r.hours - 8.).abs() < 1e-8);
    assert_eq!(r.steps[0].wait_hours, 0.);
    assert_eq!(r.steps[0].step.inputs["grain"], 48);
}

fn seed_tree(c: &mut GameCatalog) {
    c.items.insert(
        "seed".into(),
        mi2_data::Item {
            id: "seed".into(),
            display_name: "Seed".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "GP".into(),
                quantity: 1,
            },
            capabilities: Default::default(),
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    c.woodcutting_recipes.insert(
        "seed_tree".into(),
        mi2_data::WoodcuttingRecipe {
            id: "seed_tree".into(),
            display_name: "Seed tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 1.,
            base_interval: 1_000.,
            product: ItemQty {
                item_id: "seed".into(),
                quantity: 3,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
}

#[test]
fn replenish_only_the_profitable_treat_and_include_the_next_check_in() {
    let skill = "MelvorBase:Ranching";
    for wait in [false, true] {
        let mut p = continuous_profile();
        if wait {
            p.afk_schedule = AfkSchedule::Repeating(vec![2., 5.]);
        }
        let mut c = ranch(&mut p);
        seed_tree(&mut c);
        add_treat(&mut c);
        c.ranching_animals
            .get_mut("Pig")
            .unwrap()
            .treats
            .push(mi2_data::RanchingTreat {
                item_id: "seed".into(),
                quantity: 2,
                satisfaction: 0.2,
            });
        animal_goal(&mut c, 1.);
        c.mastery_guild_tasks
            .get_mut("raise")
            .unwrap()
            .condition_goal = Some(json!({
            "Type":"MelvorBase:ItemStatistic",
            "Data":{"Statistic":"MelvorBase:BankItemFound","Item":"Meat","Value":4}
        }));
        p.owned_pool.set_currency("MelvorBase:GP", 10);
        p.owned_pool.set_bank_quantity("grain", 12);
        p.owned_pool.set_bank_quantity("seed", 1);
        c.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&c);
        let row = rush(&c, p.clone(), skill, true);
        assert_eq!(row.detail.contains("with treats"), !wait, "{row:?}");
        let r = route(c, p, skill);
        let step = &r.steps.last().unwrap().step;
        assert!(!step.inputs.contains_key("apple"));
        assert_eq!(
            step.inputs.get("seed").copied().unwrap_or(0),
            if wait { 0 } else { 4 },
            "{r:?}"
        );
        assert_eq!(r.steps.len(), if wait { 1 } else { 2 });
        assert!(r.hours <= 2.);
    }
}

#[test]
fn gathering_seed_moves_the_harvest_to_the_next_check_in_window() {
    let (mut c, mut p) = fixture();
    p.afk_schedule = AfkSchedule::Repeating(vec![2., 5.]);
    harvest_goal(&mut c, 1);
    // A two-hour manual crop planted now is collected at hour 2. If seed
    // must be gathered first, planting happens then and collection is at 7.
    seed_tree(&mut c);
    let funded = route(c.clone(), p.clone(), "MelvorBase:Farming");
    let harvest = funded.steps.last().unwrap();
    assert_eq!(harvest.start_hours, 2.);
    assert_eq!(harvest.step.passive_hours, 5.);
    assert_eq!(harvest.step.actions, 1);
    assert_eq!(harvest.step.inputs["seed"], 3);
    assert_eq!(funded.hours, 7.);
    p.owned_pool.set_bank_quantity("seed", 3);
    let ready = route(c, p, "MelvorBase:Farming");
    assert_eq!(ready.hours, 2.);
    assert_eq!(ready.steps.len(), 1);
}

fn two_species() -> (GameCatalog, PlayerProfile) {
    let mut p = continuous_profile();
    p.afk_schedule = AfkSchedule::Repeating(vec![12.]);
    let mut c = ranch(&mut p);
    let mut cow = c.ranching_animals["Pig"].clone();
    cow.id = "Cow".into();
    cow.display_name = "Cow".into();
    cow.products[0].item_id = "Milk".into();
    c.ranching_animals.insert(cow.id.clone(), cow);
    let mut pasture = c.ranching_enclosures["Pen"].clone();
    pasture.id = "Pasture".into();
    pasture.animals = vec!["Cow".into()];
    c.ranching_enclosures.insert(pasture.id.clone(), pasture);
    p.ranching.enclosures.get_mut("B").unwrap().enclosure_id = "Pasture".into();
    animal_goal(&mut c, 2.);
    let mut second = c.mastery_guild_tasks["raise"].clone();
    second.id = "milk".into();
    let data = &mut second.condition_goal.as_mut().unwrap()["Data"];
    data["Animal"] = json!("Cow");
    data["Value"] = json!(3.);
    c.mastery_guild_tasks.insert(second.id.clone(), second);
    p.owned_pool.set_currency("MelvorBase:GP", 10);
    // Both Land A's live Pig and Land B's Cow eat 3 grain/hr through hour 3 (18 grain total).
    p.owned_pool.set_bank_quantity("grain", 18);
    (c, p)
}

#[test]
fn separate_pens_share_wall_time_but_pay_for_both_herds() {
    let skill = "MelvorBase:Ranching";
    let (mut c, mut p) = two_species();
    // Estimate runs Pig (2h01m -> 6 grain) then Cow with live Pig on Land A (3h01m -> 18 grain).
    // Parallel replay runs both concurrently over 3h01m (18 grain total).
    p.owned_pool.set_bank_quantity("grain", 24);
    let report = rank_all(&mut c, &p, skill);
    assert!(report.can_reach_target);
    assert!(
        (report.total_rush_hours - 181. / 60.).abs() < 1e-8,
        "{:?}",
        report.recommended_steps
    );
    assert!(
        (report
            .recommended_steps
            .iter()
            .map(|r| r.incremental_hours)
            .sum::<f64>()
            - 181. / 60.)
            .abs()
            < 1e-8
    );
    let r = route(c, p, skill);
    assert_eq!(r.steps.len(), 2);
    assert!((r.hours - 181. / 60.).abs() < 1e-8);
    assert!(r.steps.iter().all(|s| s.start_hours == 0.));
    assert_eq!(
        r.steps
            .iter()
            .map(|s| s.step.inputs.get("grain").copied().unwrap_or(0))
            .sum::<u64>(),
        18
    );
    assert_eq!(
        r.steps
            .iter()
            .map(|s| s.step.currencies_spent.values().sum::<u64>())
            .sum::<u64>(),
        10
    );
    assert!(r.phases.iter().any(|ph| ph.label.contains("Run together")));
}

#[test]
fn concurrent_pens_cannot_reuse_the_same_feed_or_gold() {
    for (gold, grain) in [(10, 14), (9, 15)] {
        let (mut c, mut p) = two_species();
        p.owned_pool.set_currency("MelvorBase:GP", gold);
        p.owned_pool.set_bank_quantity("grain", grain);
        let report = rank_all(&mut c, &p, "MelvorBase:Ranching");
        assert!(!report.can_reach_target, "{:?}", report.recommended_steps);
    }
}

#[test]
fn bonus_animals_keep_their_own_pen_available_during_training() {
    let skill = "MelvorBase:Ranching";
    let mut p = continuous_profile();
    let mut c = ranch(&mut p);
    c.ranching_animal_variants.insert(
        "lucky".into(),
        mi2_data::RanchingAnimalVariant {
            id: "lucky".into(),
            display_name: "Lucky Pig".into(),
            icon: String::new(),
            requirements: vec![],
            self_bonuses: vec![],
            global_bonuses: Some(mi2_data::ModifierBundle {
                global: vec![mi2_data::GlobalModifier {
                    stat_group: "GlobalPercentXpGained".into(),
                    value: 0.05,
                    condition: None,
                    scaling: None,
                }],
                component: vec![],
                combat_effect: vec![],
            }),
        },
    );
    p.ranching.enclosures.remove("B");
    p.ranching.enclosures.get_mut("A").unwrap().animals.push(
        mi2_data::profile::RanchingAnimalSlot {
            animal_id: "Pig".into(),
            variant_id: Some("lucky".into()),
            count: 1,
        },
    );
    p.owned_pool.set_bank_quantity("grain", 3);
    animal_goal(&mut c, 1.);
    for displace in [false, true] {
        p.ranching.displace_global_buffs = displace;
        assert_eq!(rank_all(&mut c, &p, skill).total_rush_hours, 1.);
        let paid = route(c.clone(), p.clone(), skill);
        assert_eq!(paid.hours, 1.);
        assert!(paid.steps[0].step.currencies_spent.is_empty());
    }
}

#[test]
fn an_earlier_pen_keeps_producing_until_its_age_and_item_goals_are_both_met() {
    let skill = "MelvorBase:Ranching";
    let (mut c, mut p) = two_species();
    c.mastery_guild_tasks
        .get_mut("milk")
        .unwrap()
        .condition_goal
        .as_mut()
        .unwrap()["Data"]["Value"] = json!(8.);
    let mut drops = c.mastery_guild_tasks["raise"].clone();
    drops.id = "meat".into();
    drops.condition_goal = Some(json!({
        "Type":"MelvorBase:ItemStatistic",
        "Data":{"Statistic":"MelvorBase:BankItemFound","Item":"Meat","Value":6}
    }));
    c.mastery_guild_tasks.insert(drops.id.clone(), drops);
    p.owned_pool.set_bank_quantity("grain", 100);
    let r = route(c, p, skill);
    assert!((r.hours - 481. / 60.).abs() < 1e-8, "{:?}", r.steps);
    let pig = r
        .steps
        .iter()
        .find(|s| s.step.activity_id == "Pig")
        .unwrap();
    assert_eq!(pig.start_hours, 0.);
    assert!(pig.finish_hours >= 2. && pig.finish_hours < 8.);
    let total_meat: u64 = r
        .steps
        .iter()
        .map(|s| s.step.outputs.get("Meat").copied().unwrap_or(0))
        .sum();
    assert!(total_meat >= 6, "total settled Meat={total_meat}");
    assert_eq!(r.steps.len(), 2);
}

fn construction_fixture() -> (GameCatalog, PlayerProfile) {
    let mut p = continuous_profile();
    let mut c = ranch(&mut p);
    p.ranching.enclosures.remove("B");
    p.ranching.unlocked_lands.remove("B");
    for land in ["A", "B"] {
        c.ranching_lands.insert(
            land.into(),
            mi2_data::RanchingLand {
                id: land.into(),
                display_name: land.into(),
                icon: String::new(),
                costs: CostBundle {
                    items: vec![],
                    currencies: vec![CurrencyQty {
                        currency_id: "MelvorBase:GoldPieces".into(),
                        quantity: 7,
                    }],
                },
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    c.ranching_enclosures
        .get_mut("Pen")
        .unwrap()
        .costs
        .items
        .push(ItemQty {
            item_id: "wood".into(),
            quantity: 3,
        });
    p.owned_pool.set_bank_quantity("wood", 3);
    p.owned_pool.set_bank_quantity("grain", 30);
    p.owned_pool.set_currency("MelvorBase:GP", 17);
    animal_goal(&mut c, 6.);
    (c, p)
}

fn construction_plan(
    mut c: GameCatalog,
    p: PlayerProfile,
    count: usize,
    exclude: bool,
) -> mi2_sim::planner::PlannerReport {
    use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
    use mi2_sim::runner::SimRunner;
    let skill = "MelvorBase:Ranching";
    rank_all(&mut c, &p, skill);
    let runner = SimRunner::new(std::sync::Arc::new(c), PlayerProfile::default());
    let mut req = PlannerRequest {
        profile: p,
        goal: Goal::Mastery {
            skill_id: skill.into(),
            rank_id: Some("rank".into()),
            min_thieving_success_chance: None,
        },
        max_upgrades: count,
        setup_hours: 0.,
        deep: true,
        excluded_skills: Default::default(),
    };
    if exclude {
        req.excluded_skills.insert(skill.into());
    }
    plan_route(&runner, &req, &SimJobToken::new()).unwrap()
}

#[test]
fn no_enclosure_can_start_with_a_paid_land_and_build_even_without_detours() {
    let (c, mut p) = construction_fixture();
    p.ranching = Default::default();
    let report = construction_plan(c.clone(), p.clone(), 0, false);
    let r = report
        .fastest
        .unwrap_or_else(|| panic!("{:?}", report.rejected));
    assert!(r.upgrades.is_empty());
    assert!((r.hours - 361. / 60.).abs() < 1e-8, "{}", r.hours);
    let buy = &r.steps[0].step;
    assert_eq!(buy.actions, 2);
    assert_eq!(buy.inputs["wood"], 3);
    assert_eq!(buy.currencies_spent.values().sum::<u64>(), 7);
    assert_eq!(r.steps[1].step.currencies_spent.values().sum::<u64>(), 5);
    p.owned_pool.set_currency("MelvorBase:GP", 11);
    assert!(
        construction_plan(c.clone(), p.clone(), 0, false)
            .fastest
            .is_none()
    );
    p.owned_pool.set_currency("MelvorBase:GP", 17);
    p.owned_pool.set_bank_quantity("wood", 2);
    assert!(construction_plan(c, p, 0, false).fastest.is_none());
}

#[test]
fn optional_land_and_build_need_two_upgrade_slots_and_respect_exclusions() {
    let (c, p) = construction_fixture();
    for (count, exclude, hours) in [
        (0, false, 361. / 60.),
        (1, false, 361. / 60.),
        (2, true, 361. / 60.),
        (2, false, 181. / 60.),
    ] {
        let r = construction_plan(c.clone(), p.clone(), count, exclude)
            .fastest
            .unwrap();
        assert!(
            (r.hours - hours).abs() < 1e-8,
            "{count} {exclude} got {} expected {hours} {:?}",
            r.hours,
            r.steps
        );
        if hours < 4. {
            assert_eq!(r.upgrade_count, 2);
            assert_eq!(r.upgrades.len(), 1, "Both purchases share a phase");
            assert_eq!(r.steps[0].step.actions, 2);
            assert_eq!(r.steps[0].step.inputs["wood"], 3);
            assert_eq!(r.steps[0].step.currencies_spent.values().sum::<u64>(), 7);
            assert_eq!(r.steps[1].step.currencies_spent.values().sum::<u64>(), 10);
        } else {
            assert!(r.upgrades.is_empty());
        }
    }
}

#[test]
fn an_upgrade_preserves_stock_and_only_buys_the_new_spaces() {
    let (mut c, mut p) = construction_fixture();
    c.ranching_lands.remove("B");
    let mut next = c.ranching_enclosures["Pen"].clone();
    next.id = "Bigger".into();
    next.display_name = "Bigger".into();
    next.animal_limit = 3;
    c.ranching_enclosures.get_mut("Pen").unwrap().upgrades_to = Some(next.id.clone());
    c.ranching_enclosures.insert(next.id.clone(), next);
    p.ranching.enclosures.get_mut("A").unwrap().animals.push(
        mi2_data::profile::RanchingAnimalSlot {
            animal_id: "Pig".into(),
            variant_id: None,
            count: 1,
        },
    );
    p.owned_pool.set_currency("MelvorBase:GP", 10);
    let r = construction_plan(c, p, 1, false).fastest.unwrap();
    assert!((r.hours - 121. / 60.).abs() < 1e-8, "{}", r.hours);
    assert_eq!(r.upgrades.len(), 1);
    assert_eq!(r.steps[0].step.inputs["wood"], 3);
    assert_eq!(r.steps[1].step.currencies_spent.values().sum::<u64>(), 10);
}

#[test]
fn spare_shared_pen_can_stay_with_the_longest_herd_without_a_paid_upgrade() {
    let (mut c, mut p) = two_species();
    p.afk_schedule = AfkSchedule::Continuous;
    p.owned_pool.set_currency("MelvorBase:GP", 20);
    p.owned_pool.set_bank_quantity("grain", 50);
    c.mastery_guild_tasks
        .get_mut("raise")
        .unwrap()
        .condition_goal
        .as_mut()
        .unwrap()["Data"]["Value"] = json!(8.);
    let mut shared = c.ranching_enclosures["Pen"].clone();
    shared.id = "shared".into();
    shared.display_name = "Shared pasture".into();
    shared.animals.push("Cow".into());
    c.ranching_enclosures.insert(shared.id.clone(), shared);
    p.ranching.unlocked_lands.insert("C".into());
    p.ranching.enclosures.insert(
        "C".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "shared".into(),
            ..Default::default()
        },
    );
    let r = construction_plan(c, p, 0, false).fastest.unwrap();
    assert!((r.hours - 241. / 60.).abs() < 1e-8, "{:?}", r.steps);
    assert_eq!(r.upgrade_count, 0);
    assert_eq!(r.steps.len(), 2);
    assert!(r.steps.iter().all(|s| s.start_hours == 0.));
    assert!(
        r.phases
            .iter()
            .any(|phase| phase.label.contains("for Pig only"))
    );
    assert_eq!(
        r.steps
            .iter()
            .map(|s| s.step.currencies_spent.values().sum::<u64>())
            .sum::<u64>(),
        15
    );
}

fn require_enclosure_shop(c: &mut GameCatalog, enc: &str) {
    use mi2_data::requirements::{Requirement, RequirementKind};
    c.shop_purchases.insert(
        "Permit".into(),
        mi2_data::ShopPurchase {
            id: "Permit".into(),
            display_name: "Ranch permit".into(),
            icon: String::new(),
            subcategory: String::new(),
            description: None,
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
            costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "ticket".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            provides: Default::default(),
        },
    );
    c.ranching_enclosures
        .get_mut(enc)
        .unwrap()
        .requirements
        .push(Requirement {
            kind: RequirementKind::ShopPurchase {
                purchase_id: "Permit".into(),
                amount: 1,
            },
            is_or: false,
        });
}

#[test]
fn required_shop_permit_precedes_land_and_pen_with_no_optional_budget() {
    let (mut c, mut p) = construction_fixture();
    p.ranching = Default::default();
    require_enclosure_shop(&mut c, "Pen");
    assert!(
        construction_plan(c.clone(), p.clone(), 0, false)
            .fastest
            .is_none()
    );
    p.owned_pool.set_bank_quantity("ticket", 1);
    let report = construction_plan(c, p, 0, false);
    let r = report
        .fastest
        .unwrap_or_else(|| panic!("{:?}", report.rejected));
    assert_eq!(r.upgrade_count, 0);
    assert!((r.hours - 361. / 60.).abs() < 1e-8, "{}", r.hours);
    assert_eq!(r.steps[0].step.inputs["ticket"], 1);
    assert_eq!(r.steps[1].step.inputs["wood"], 3);
    assert_eq!(r.steps[1].step.currencies_spent.values().sum::<u64>(), 7);
}

fn single_pen_trigger(count: u32) -> (GameCatalog, PlayerProfile) {
    let (mut c, mut p) = construction_fixture();
    c.ranching_lands.remove("B");
    let mut next = c.ranching_enclosures["Pen"].clone();
    next.id = "Bigger".into();
    next.display_name = "Bigger".into();
    next.animal_limit = 3;
    c.ranching_enclosures.get_mut("Pen").unwrap().upgrades_to = Some(next.id.clone());
    c.ranching_enclosures.insert(next.id.clone(), next);
    let t = c.mastery_guild_tasks.get_mut("raise").unwrap();
    t.condition_goal = None;
    t.has_trigger_goal = true;
    c.mastery_guild_triggers.insert(
        "raise".into(),
        json!({"Type":"MelvorBase:RanchingSameAnimalCount",
        "Data":{"Animal":"Pig","MinimumCount":count,"SameEnclosure":true}}),
    );
    p.ranching.enclosures.get_mut("A").unwrap().animals.push(
        mi2_data::profile::RanchingAnimalSlot {
            animal_id: "Pig".into(),
            variant_id: None,
            count: 1,
        },
    );
    (c, p)
}

#[test]
fn reaching_a_count_without_a_new_event_still_requires_a_free_space() {
    let (c, mut p) = single_pen_trigger(1);
    p.owned_pool.set_currency("MelvorBase:GP", 5);
    let report = construction_plan(c, p, 0, false);
    let route = report
        .fastest
        .unwrap_or_else(|| panic!("{:?}", report.rejected));
    assert_eq!(route.upgrade_count, 0);
    assert_eq!(route.steps[0].step.inputs["wood"], 3);
    assert_eq!(
        route
            .steps
            .last()
            .unwrap()
            .step
            .currencies_spent
            .values()
            .sum::<u64>(),
        5
    );
}

#[test]
fn required_same_pen_trigger_trains_to_the_enclosure_tier_and_pays_the_permit() {
    use mi2_data::requirements::{Requirement, RequirementKind};
    let (mut c, mut p) = single_pen_trigger(3);
    require_enclosure_shop(&mut c, "Bigger");
    let skill = "MelvorBase:Ranching";
    c.skills.insert(
        skill.into(),
        mi2_data::Skill {
            id: skill.into(),
            display_name: "Ranching".into(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: vec![],
        },
    );
    c.ranching_enclosures
        .get_mut("Bigger")
        .unwrap()
        .display_requirements
        .push(Requirement {
            kind: RequirementKind::Level {
                skill_id: skill.into(),
                level: 2,
            },
            is_or: false,
        });
    c.ranching_animals.get_mut("Pig").unwrap().base_experience = 1000.;
    p.owned_pool.set_bank_quantity("ticket", 1);
    let report = construction_plan(c, p, 0, false);
    let r = report
        .fastest
        .unwrap_or_else(|| panic!("{:?}", report.rejected));
    assert_eq!(r.upgrade_count, 0);
    let wood = r
        .steps
        .iter()
        .position(|s| s.step.inputs.contains_key("wood"))
        .unwrap();
    let ticket = r
        .steps
        .iter()
        .position(|s| s.step.inputs.contains_key("ticket"))
        .unwrap();
    assert!(ticket < wood);
    assert!(
        r.steps[..wood]
            .iter()
            .any(|s| s.step.activity_id == "Pig" && s.step.passive_hours > 0.)
    );
    assert_eq!(
        r.steps
            .last()
            .unwrap()
            .step
            .currencies_spent
            .values()
            .sum::<u64>(),
        10
    );
}

#[test]
fn supply_orders_keep_other_animals_even_if_the_occupied_pen_has_no_bonus() {
    use mi2_sim::passive::{PassiveDemand, partition_passive_slots};
    let (mut c, mut p) = construction_fixture();
    let pen = c.ranching_enclosures.get_mut("Pen").unwrap();
    pen.animals.push("Goat".into());
    p.ranching.enclosures.get_mut("A").unwrap().animals.push(
        mi2_data::profile::RanchingAnimalSlot {
            animal_id: "Goat".into(),
            variant_id: None,
            count: 1,
        },
    );
    for manual in [None, Some(1)] {
        let mut demand = PassiveDemand::ranching("Pig", Some("Meat".into()), 2);
        demand.slot_override = manual;
        let run = |allow| {
            partition_passive_slots(
                &c,
                &p,
                std::slice::from_ref(&demand),
                &p.afk_schedule,
                allow,
            )
        };
        assert!(run(false).allocations[0].assigned_slots.is_empty());
        assert_eq!(run(true).allocations[0].assigned_slots.len(), 1);
    }
}

#[test]
fn permit_and_pen_also_unlock_item_and_pinned_level_goals() {
    use mi2_sim::chain::ChainTarget;
    use mi2_sim::passive::PassiveTarget;
    use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
    use mi2_sim::runner::SimRunner;
    let (mut c, mut p) = construction_fixture();
    p.ranching = Default::default();
    require_enclosure_shop(&mut c, "Pen");
    p.owned_pool.set_bank_quantity("ticket", 1);
    let skill = "MelvorBase:Ranching";
    c.skills.insert(
        skill.into(),
        mi2_data::Skill {
            id: skill.into(),
            display_name: "Ranching".into(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: vec![],
        },
    );
    c.ranching_animals.get_mut("Pig").unwrap().base_experience = 1000.;
    for id in ["Meat", "grain", "ticket", "wood"] {
        c.items.insert(
            id.into(),
            mi2_data::Item {
                id: id.into(),
                display_name: id.into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "GP".into(),
                    quantity: 1,
                },
                capabilities: Default::default(),
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
    }
    c.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&c);
    let runner = SimRunner::new(std::sync::Arc::new(c), PlayerProfile::default());
    for goal in [
        Goal::Item {
            item_id: "Meat".into(),
            quantity: 2,
            final_bank: false,
        },
        Goal::Level {
            skill_id: skill.into(),
            level: 2,
            pin: Some(ChainTarget::Passive(PassiveTarget::Ranching {
                animal_id: "Pig".into(),
                target_item_id: None,
            })),
        },
        Goal::Level {
            skill_id: skill.into(),
            level: 2,
            pin: None,
        },
    ] {
        let req = PlannerRequest {
            profile: p.clone(),
            goal,
            max_upgrades: 0,
            setup_hours: 0.,
            deep: false,
            excluded_skills: Default::default(),
        };
        let report = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
        let r = report
            .fastest
            .unwrap_or_else(|| panic!("{:?} {:?}", req.goal, report.rejected));
        assert_eq!(r.upgrade_count, 0);
        assert_eq!(r.steps[0].step.inputs["ticket"], 1);
        assert_eq!(r.steps[1].step.inputs["wood"], 3);
        assert!(
            r.steps
                .iter()
                .any(|s| s.step.skill_id == skill && s.step.passive_hours > 0.)
        );
    }
}
