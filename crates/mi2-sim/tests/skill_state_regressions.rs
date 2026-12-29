//! Real rules, synthetic players. No saved character or network access.
#[path = "support/real_catalog.rs"]
mod installed;
#[path = "support/skill_access.rs"]
mod skill_access;
use installed::real_catalog;
use mi2_data::profile::*;
use mi2_sim::{passive::*, skills::*};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;

fn player(skills: &[(&str, u32)]) -> PlayerProfile {
    let mut p = PlayerProfile::default();
    for &(skill, level) in skills {
        p.set_skill_progress(
            format!("MelvorBase:{skill}"),
            level,
            standard_xp_for_level(level),
        );
    }
    p
}

fn fishing(p: &PlayerProfile, cfg: SkillSimConfig) -> SkillTrialOutcome {
    simulate_skill_trial(
        real_catalog().unwrap(),
        p,
        &SkillLoadout::default(),
        &SkillActionTarget::Fishing {
            recipe_id: "MelvorBase:ShallowPools".into(),
            priority_product_id: None,
        },
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(7),
    )
}

#[test]
fn split_citizen_trials_carry_injuries_at_identical_rng_positions() {
    let Some(catalog) = real_catalog() else {
        return;
    };
    let p = player(&[("Cooking", 10), ("Hitpoints", 10)]);
    let run = |p: &PlayerProfile, n, rng: &mut Xoshiro256PlusPlus| {
        simulate_skill_trial(
            catalog,
            p,
            &SkillLoadout::default(),
            &SkillActionTarget::Thieving {
                recipe_id: "MelvorBase:Citizen".into(),
            },
            &SkillSimConfig {
                stop_condition: StopCondition::Actions(n),
                progression_mode: ProgressionMode::FrozenSnapshot,
                ..Default::default()
            },
            rng,
        )
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(2);
    let whole = run(&p, 30, &mut rng.clone());
    let first = run(&p, 15, &mut rng);
    let mut mid = p;
    mid.current_hp = first.final_hp;
    assert!(mid.current_hp.is_some_and(|hp| hp > 0.0 && hp < 100.0));
    let second = run(&mid, 15, &mut rng);
    assert_eq!(whole.stop_reason, StopReason::PlayerDied);
    assert_eq!(whole.stop_reason, second.stop_reason);
    assert_eq!(
        whole.actions_completed,
        first.actions_completed + second.actions_completed
    );
    assert_eq!(
        whole.total_damage_taken,
        first.total_damage_taken + second.total_damage_taken
    );
}

#[test]
fn fishing_expiry_preserves_scheduled_interval_but_recomputes_payout() {
    if real_catalog().is_none() {
        return;
    }
    let mut p = player(&[("Woodcutting", 2)]);
    let key = "MelvorBase:Fishing";
    p.active_rare_bonus_events.insert(
        key.into(),
        ActiveRareBonusEvent {
            event_id: "MelvorBase:FishingAurora".into(),
            charges_left: 1,
            is_activated: true,
        },
    );
    for (elapsed, expected) in [
        (0, 8.24),
        (3600 - 246, 8.24),
        (3600 - 245, 8.0),
        (3599, 8.0),
    ] {
        p.rare_bonus_timer_ticks.insert(key.into(), elapsed);
        let r = fishing(
            &p,
            SkillSimConfig {
                stop_condition: StopCondition::Actions(1),
                ..Default::default()
            },
        );
        assert_eq!(r.elapsed_ticks, 246);
        assert!((r.xp_gained[key] - expected).abs() < 1e-8);
        assert_eq!(r.final_active_rare_bonus_event.is_some(), elapsed == 0);
    }
}

#[test]
fn fishing_stops_after_a_failed_grant_but_settles_the_cast() {
    if real_catalog().is_none() {
        return;
    }
    let mut p = player(&[("Woodcutting", 2)]);
    for i in 0..100 {
        p.owned_pool.set_bank_quantity(format!("filler{i}"), 1);
    }
    let mut cfg = SkillSimConfig {
        stop_condition: StopCondition::Actions(100),
        enforce_ingredient_stock: true,
        ..Default::default()
    };
    let first = fishing(&p, cfg.clone());
    assert_eq!(first.stop_reason, StopReason::BankFull);
    assert_eq!(first.xp_gained["MelvorBase:Fishing"], 8.);
    assert!(first.items_produced.is_empty() && first.byproducts_produced.is_empty());
    let mut upgraded = p.clone();
    upgraded.set_shop_purchase("MelvorBase:BankSpaceFishing1", 1);
    let open = fishing(&upgraded, cfg.clone());
    assert_eq!(open.stop_reason, StopReason::ActionsReached);
    assert_eq!(open.byproducts_produced["MelvorBase:Junk"], 21);
    cfg.stop_on_bank_full = false;
    p.owned_pool.set_bank_quantity("filler0", 0);
    p.bank_placeholders.insert("MelvorBase:RawShrimp".into());
    let second = fishing(&p, cfg);
    assert_eq!(second.stop_reason, StopReason::ActionsReached);
    assert_eq!(second.items_produced["MelvorBase:RawShrimp"], 79);
    assert!(second.byproducts_produced.is_empty());
}

#[test]
fn nested_catch_thresholds_and_fixed_cast_control_have_identical_rolls() {
    if real_catalog().is_none() {
        return;
    }
    let p = player(&[("Woodcutting", 2), ("Fishing", 99)]);
    let all = StopCondition::MasteryTasks(
        [
            ("MelvorBase:FishingTask7".into(), 200),
            ("MelvorBase:FishingTask8".into(), 2000),
            ("MelvorBase:FishingTask9".into(), 10000),
        ]
        .into(),
    );
    let goals = fishing(
        &p,
        SkillSimConfig {
            stop_condition: all,
            ..Default::default()
        },
    );
    assert_eq!(goals.fishing_catches, 10000);
    assert_eq!(goals.actions_completed, 12446);
    let control = fishing(
        &p,
        SkillSimConfig {
            stop_condition: StopCondition::Actions(goals.actions_completed),
            ..Default::default()
        },
    );
    assert_eq!(goals, control);
}

#[test]
fn survey_permission_auto_swap_and_journal_boundary_follow_the_trap() {
    let Some(catalog) = real_catalog() else {
        return;
    };
    let mut p = player(&[("Hunting", 15), ("Crafting", 15), ("Woodcutting", 15)]);
    let snare = "MelvorBase:BasicSnare";
    let other = "MelvorBase:ReinforcedSnare";
    let chicken = "MelvorBase:WildChicken";
    p.set_item_statistic("MelvorBase:CraftingItemGained", snare, 5.);
    p.owned_pool.set_bank_quantity(snare, 5);
    let run = |p: &PlayerProfile, stop_condition, rng: &mut Xoshiro256PlusPlus| {
        simulate_skill_trial(
            catalog,
            p,
            &SkillLoadout {
                trap: Some(ConsumableSlotConfig::new(snare, DepletionMode::Deplete)),
                ..Default::default()
            },
            &SkillActionTarget::Hunting {
                animal_id: chicken.into(),
            },
            &SkillSimConfig {
                stop_condition,
                ..Default::default()
            },
            rng,
        )
    };
    let goal = StopCondition::TargetItemQty {
        item_id: "MelvorBase:SmallSurveyFindings".into(),
        quantity: 1,
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(59);
    let first = run(&p, goal.clone(), &mut rng);
    assert_eq!(first.final_hunting_survey_blocked, Some(true));
    assert!(first.consumables_consumed.is_empty());
    p.hunting_survey_blocked = first.final_hunting_survey_blocked.unwrap();
    let second = run(&p, goal, &mut rng);
    assert_eq!(second.consumables_consumed[snare], 5);
    assert!(second.byproducts_produced.is_empty());
    p.hunting_survey_blocked = false;
    p.owned_pool.set_bank_quantity(snare, 1);
    p.owned_pool.set_bank_quantity(other, 10);
    for swap in [false, true] {
        p.hunting_auto_swap = swap;
        let outcome = run(
            &p,
            StopCondition::Actions(2),
            &mut Xoshiro256PlusPlus::seed_from_u64(7),
        );
        assert_eq!(outcome.actions_completed, if swap { 2 } else { 1 });
        assert_eq!(outcome.consumables_consumed.contains_key(other), swap);
    }
    p.hunting_auto_swap = false;
    p.owned_pool.set_bank_quantity(snare, 250);
    let journal = p.hunting_journal.entry(chicken.into()).or_default();
    journal.journal_level = 19;
    journal.journal_xp = hunting_journal_xp_for_level(20) - 9.;
    assert!((0..32).any(|seed| {
        let r = run(
            &p,
            StopCondition::Actions(1),
            &mut Xoshiro256PlusPlus::seed_from_u64(seed),
        );
        r.hunting_journal_xp_gained[chicken] < 19.
            && r.final_hunting_journal_levels[chicken] == 20
            && r.doubling_procs > 0
    }));
}

#[test]
fn farm_ages_imported_flowers_and_applies_automation_independently() {
    let Some(catalog) = real_catalog() else {
        return;
    };
    let mut p = player(&[("Farming", 65)]);
    let plot = "MelvorBase:Allotment1";
    let flower = "MelvorBase:Flower1";
    let crop = "MelvorBase:Potato";
    p.set_item_statistic(
        "MelvorBase:WoodcuttingItemGained",
        "MelvorBase:BirdNest",
        1.,
    );
    p.set_item_statistic("MelvorBase:BankItemFound", "MelvorBase:PotatoSeed", 300.);
    p.farming
        .unlocked_plots
        .extend([plot.into(), flower.into()]);
    p.set_shop_purchase("MelvorBase:FarmhandI", 1);
    p.set_shop_purchase("MelvorBase:SprinklersI", 1);
    p.farming.plot_assignments.insert(
        flower.into(),
        FarmingPlotAssignment {
            recipe_id: Some("MelvorBase:Marigold".into()),
            providing_bonuses: true,
            is_growing: Some(false),
            ..Default::default()
        },
    );
    let run = |p: &PlayerProfile, order| {
        let plan = partition_passive_slots(catalog, p, &[order], &AfkSchedule::Continuous, false);
        simulate_passive_trial(catalog, p, &plan, &mut Xoshiro256PlusPlus::seed_from_u64(7))
    };
    let request = PassiveDemand::farming(crop, 0)
        .with_duration_hours(96.)
        .with_water(false);
    let fresh = run(&p, request.clone());
    assert!((fresh.xp_by_skill["MelvorBase:Farming"] - 2284.8).abs() < 1e-6);
    assert_eq!(fresh.products[crop], 3200);
    p.farming.bonus_ticks_left.insert(flower.into(), 1);
    let old = run(&p, request);
    assert!((old.xp_by_skill["MelvorBase:Farming"] - 2176.).abs() < 1e-6);
    p.farming.plot_assignments.insert(
        plot.into(),
        FarmingPlotAssignment {
            auto_harvest: false,
            auto_plant: true,
            selected_recipe_id: Some(crop.into()),
            ..Default::default()
        },
    );
    let auto = run(&p, PassiveDemand::farming(crop, 75).with_water(false));
    assert_eq!(auto.automation_items_consumed["MelvorBase:Wine"], 1);
    let ready = FarmingCrop::Ready {
        item_id: crop.into(),
        quantity: 48,
        regrows_remaining: 0,
    };
    p.farming.plot_assignments.insert(
        plot.into(),
        FarmingPlotAssignment {
            recipe_id: Some(crop.into()),
            crop: Some(ready.clone()),
            ..Default::default()
        },
    );
    for i in 0..100 {
        p.owned_pool.set_bank_quantity(format!("filler{i}"), 1);
    }
    let blocked = run(
        &p,
        PassiveDemand::farming(crop, 48).with_assume_infinite_inputs(false),
    );
    assert!(blocked.products.is_empty() && blocked.xp_by_skill.is_empty());
    assert_eq!(blocked.successor_plots[plot].crop, Some(ready));
    assert!(blocked.warnings.iter().any(|w| w.contains("Bank full")));
}

#[test]
fn a_running_mill_uses_loaded_grain_and_only_the_remaining_ticks() {
    use mi2_data::{CostBundle, GameCatalog, GrainMillRecipe, ItemQty};
    let mut catalog = GameCatalog::default();
    catalog.grain_mill_recipes.insert(
        "Flour".into(),
        GrainMillRecipe {
            id: "Flour".into(),
            display_name: "Flour".into(),
            icon: String::new(),
            category: None,
            base_experience: 2.,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "Wheat".into(),
                    quantity: 10,
                }],
                currencies: vec![],
            },
            product: ItemQty {
                item_id: "Flour".into(),
                quantity: 50,
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut p = PlayerProfile::default();
    p.farming.grain_mill = Some(SavedGrainMill {
        recipe_id: Some("Flour".into()),
        ticks_left: Some(60),
        hopper: [("Wheat".into(), 10)].into(),
        ready: None,
    });
    let goal = PassiveDemand::grain_mill("Flour", 50).with_assume_infinite_inputs(false);
    let run = |p: &PlayerProfile| {
        let plan = partition_passive_slots(
            &catalog,
            p,
            std::slice::from_ref(&goal),
            &AfkSchedule::Continuous,
            false,
        );
        simulate_passive_trial(
            &catalog,
            p,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(7),
        )
    };
    let mut full = p.clone();
    for i in 0..100 {
        full.owned_pool.set_bank_quantity(format!("filler{i}"), 1);
    }
    let lost = run(&full);
    assert!(lost.products.is_empty());
    assert_eq!(lost.xp_by_skill["MelvorBase:Farming"], 2.);
    assert!(lost.warnings.iter().any(|w| w.contains("Bank full")));
    let out = run(&p);
    assert_eq!(out.products.get("Flour"), Some(&50), "{out:?}");
    assert_eq!(out.xp_by_skill["MelvorBase:Farming"], 2.);
    assert!(out.ingredients_consumed.is_empty());
    assert!((out.passive_wall_hours * 3600. - 1.).abs() < 1e-7);
    p.farming.grain_mill = out.successor_mill;
    let next = run(&p);
    assert!(next.products.is_empty());
}

#[test]
fn artisan_gp_threshold_is_exact_for_partial_units_and_mixed_goals() {
    let Some(catalog) = real_catalog() else {
        return;
    };
    let mut catalog = catalog.clone();
    let mut p = player(&[
        ("Woodcutting", 30),
        ("Mining", 30),
        ("Smithing", 30),
        ("Crafting", 30),
    ]);
    skill_access::earn_skill_access(&mut p);
    let target = SkillActionTarget::Artisan {
        skill_id: "MelvorBase:Crafting".into(),
        recipe_id: "MelvorBase:SilverTopazRing".into(),
        alternative_reward_mode_id: None,
    };
    let item = "MelvorBase:SilverTopazRing";
    let price = catalog.items[item].sells_for.quantity as u64;
    assert!(price > 1);
    let goal = "MelvorBase:CraftingTask69";
    // An unrelated zero threshold forces the generic per-step predicate
    // evaluator for a control run, without changing any of its stops.
    let mut control = catalog.mastery_guild_tasks[goal].clone();
    control.goal = Some(serde_json::json!({"Type": "ExperienceGoal"}));
    catalog
        .mastery_guild_tasks
        .insert("control".into(), control);
    let run = |goals| {
        simulate_skill_trial(
            &catalog,
            &p,
            &SkillLoadout::default(),
            &target,
            &SkillSimConfig {
                stop_condition: StopCondition::MasteryTasks(goals),
                ..Default::default()
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(61),
        )
    };
    let amount = price * 300 + 1;
    let optimized = run([(goal.into(), amount)].into());
    assert_eq!(optimized.stop_reason, StopReason::ActionsReached);
    assert!(optimized.total_produced(item) >= 301);
    assert_eq!(
        optimized,
        run([(goal.into(), amount), ("control".into(), 0)].into())
    );
}

#[test]
fn mill_xp_loses_marigold_bonus_when_saved_timer_runs_out() {
    let Some(catalog) = real_catalog() else {
        return;
    };
    let mut p = player(&[("Farming", 99)]);
    p.set_shop_purchase("MelvorBase:GrainMill", 1);
    p.set_item_statistic(
        "MelvorBase:WoodcuttingItemGained",
        "MelvorBase:BirdNest",
        1.,
    );
    p.set_item_statistic("MelvorBase:BankItemFound", "MelvorBase:PotatoSeed", 300.);
    let flower = "MelvorBase:Flower1";
    p.farming.unlocked_plots.insert(flower.into());
    p.farming.plot_assignments.insert(
        flower.into(),
        FarmingPlotAssignment {
            recipe_id: Some("MelvorBase:Marigold".into()),
            providing_bonuses: true,
            is_growing: Some(false),
            ..Default::default()
        },
    );
    let req = PassiveDemand::grain_mill("MelvorBase:Flour", 500);
    // Each cycle lasts five minutes. Place expiry one tick after a reward.
    for (ticks, expected) in [(1, 20.), (18001, 20.2), (54001, 20.6), (180001, 22.)] {
        p.farming.bonus_ticks_left.insert(flower.into(), ticks);
        let plan = partition_passive_slots(
            catalog,
            &p,
            std::slice::from_ref(&req),
            &AfkSchedule::Continuous,
            false,
        );
        let trial = simulate_passive_trial_at(
            catalog,
            &p,
            &plan,
            &mut Xoshiro256PlusPlus::seed_from_u64(5),
            10.,
        );
        assert_eq!(trial.products["MelvorBase:Flour"], 500);
        assert!((trial.passive_wall_hours - 50. / 60.).abs() < 1e-6);
        assert!(
            (trial.xp_by_skill["MelvorBase:Farming"] - expected).abs() < 1e-6,
            "ticks={ticks}, xp={:?}",
            trial.xp_by_skill
        );
    }
}

#[test]
fn hunting_counters_match_full_predicate_when_bait_runs_out() {
    let Some(catalog) = real_catalog() else {
        return;
    };
    let mut p = player(&[("Hunting", 99), ("Crafting", 99), ("Woodcutting", 99)]);
    p.set_item_statistic("MelvorBase:CraftingItemGained", "MelvorBase:BasicSnare", 5.);
    p.owned_pool
        .set_bank_quantity("MelvorBase:BasicSnare", 5000);
    let kit = SkillLoadout {
        trap: Some(ConsumableSlotConfig::new(
            "MelvorBase:BasicSnare",
            DepletionMode::Deplete,
        )),
        bait: Some(ConsumableSlotConfig::new(
            "MelvorBase:SeedBait",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    let target = SkillActionTarget::Hunting {
        animal_id: "MelvorBase:WildChicken".into(),
    };
    for (bait, reason) in [
        (1, StopReason::RequiredConsumableDepleted),
        (5000, StopReason::ActionsReached),
    ] {
        p.owned_pool.set_bank_quantity("MelvorBase:SeedBait", bait);
        let run = |full| {
            let mut tasks = std::collections::BTreeMap::from([
                ("MelvorBase:HuntingTask25".to_owned(), 20),
                ("MelvorBase:HuntingTask27".to_owned(), 1200),
                ("MelvorBase:HuntingTask60".to_owned(), 10),
                ("MelvorBase:HuntingTask62".to_owned(), 1200),
            ]);
            // Swamps is the wrong location. A completed task there uses
            // the general evaluator without adding any work.
            if full {
                tasks.insert("MelvorBase:HuntingTask35".into(), 0);
            }
            let cfg = SkillSimConfig {
                stop_condition: StopCondition::MasteryTasks(tasks),
                evaluate_mastery_hints: false,
                collect_stat_provenance: false,
                ..Default::default()
            };
            let mut rng = Xoshiro256PlusPlus::seed_from_u64(7);
            let result = simulate_skill_trial(catalog, &p, &kit, &target, &cfg, &mut rng);
            (result, rng)
        };
        let (trial, rng) = run(false);
        assert_eq!(trial.actions_completed, 1200);
        assert_eq!(trial.stop_reason, reason);
        assert_eq!((trial, rng), run(true));
    }
}
