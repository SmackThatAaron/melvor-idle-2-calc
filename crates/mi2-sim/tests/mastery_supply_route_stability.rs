use mi2_data::{
    ArtisanRecipe, ChanceItemQty, ComponentModifier, CostBundle, CurrencyQty, GameCatalog,
    HuntingAnimal, HuntingTrapCapability, Item, ItemQty, MasteryGuildRank, MasteryGuildTask,
    StatKey, acquisition::AcquisitionIndex, profile::PlayerProfile,
};
use mi2_sim::{
    mastery::{MasteryRushRequest, plan_mastery_rush},
    runner::SimJobToken,
};
use serde_json::json;

const SMITHING: &str = "MelvorBase:Smithing";
const HUNTING: &str = "MelvorBase:Hunting";

fn make_item(id: &str) -> Item {
    Item {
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
    }
}

fn make_recipe(id: &str, ings: &[(&str, i64)], prod: &str, ms: f64) -> ArtisanRecipe {
    ArtisanRecipe {
        id: id.into(),
        skill_id: SMITHING.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: 1.,
        base_interval: ms,
        steps: 1,
        ingredients: CostBundle {
            items: ings
                .iter()
                .map(|&(item_id, quantity)| ItemQty {
                    item_id: item_id.into(),
                    quantity,
                })
                .collect(),
            currencies: vec![],
        },
        products: vec![ChanceItemQty {
            item_id: prod.into(),
            quantity: 1,
            chance: 1.,
            is_collectable: false,
        }],
        requirements: vec![],
        display_requirements: vec![],
        goal_categories: vec![],
    }
}

fn hunting_child_catalog(trapless: bool, alt_craft: bool, trap_ms: Option<f64>) -> GameCatalog {
    let mut catalog = GameCatalog::default();
    for id in ["final", "product", "hide", "trap", "zz_missing"] {
        catalog.items.insert(id.into(), make_item(id));
    }
    catalog
        .items
        .get_mut("trap")
        .unwrap()
        .capabilities
        .hunting_trap = Some(HuntingTrapCapability {
        trap_type: "snare".into(),
        trap_bonuses: vec![ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:HuntingAction".into(),
                name: "PercentTrappingInterval".into(),
            },
            value: -0.8,
            local_context: Some(json!({"Component":{"Entity":HUNTING,"Component":"Action"}})),
            from_context: None,
            condition: None,
            scaling: None,
        }],
        fail_bonuses: vec![],
    });
    // `a_small` consumes `product` (5x) plus an unobtainable item `zz_missing`, so `Estimator`
    // quotes `product` at qty 5 before failing `a_small`, then quotes `product` at qty 10 for `b_large`.
    catalog.artisan_recipes.insert(
        "craft_blocked".into(),
        make_recipe(
            "craft_blocked",
            &[("product", 1), ("zz_missing", 1)],
            "final",
            1_000.,
        ),
    );
    catalog.artisan_recipes.insert(
        "craft_final".into(),
        make_recipe("craft_final", &[("product", 1)], "final", 1_000.),
    );
    catalog.artisan_recipes.insert(
        "make_product".into(),
        make_recipe("make_product", &[("hide", 1)], "product", 1_000.),
    );
    if alt_craft {
        catalog.artisan_recipes.insert(
            "craft_hide".into(),
            make_recipe("craft_hide", &[], "hide", 10_000.),
        );
    }
    if let Some(ms) = trap_ms {
        catalog.artisan_recipes.insert(
            "make_trap".into(),
            make_recipe("make_trap", &[], "trap", ms),
        );
    }
    catalog.hunting_animals.insert(
        "boar".into(),
        HuntingAnimal {
            id: "boar".into(),
            display_name: "Boar".into(),
            icon: String::new(),
            location: String::new(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: Some("snare".into()),
            base_experience: 1.,
            log_to_journal: false,
            base_journal_tracking_experience: 0.,
            base_journal_trapping_experience: 0.,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1_000.,
            base_max_track_interval: 1_000.,
            base_min_trap_interval: 10_000.,
            base_max_trap_interval: 10_000.,
            base_track_success_chance: 1.,
            base_trap_success_chance: 1.,
            products: vec![ChanceItemQty {
                item_id: "hide".into(),
                quantity: 1,
                chance: 1.,
                is_collectable: false,
            }],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.,
            enable_trapless: trapless,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    for (id, recipe, max_progress) in [
        ("a_small", "craft_blocked", 5),
        ("b_large", "craft_final", 10),
    ] {
        catalog.mastery_guild_tasks.insert(
            id.into(),
            MasteryGuildTask {
                id: id.into(),
                skill_id: Some(SMITHING.into()),
                category: "Test".into(),
                custom_description: None,
                goal: Some(json!({
                    "Type": "MelvorBase:ArtisanCreateRecipe",
                    "Data": { "Recipe": recipe, "MaxProgress": max_progress }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
    }
    catalog.mastery_guild_ranks.insert(
        "target".into(),
        MasteryGuildRank {
            id: "target".into(),
            skill_id: Some(SMITHING.into()),
            display_name: "Target".into(),
            point_percent_required: 0.5,
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    catalog
}

#[test]
fn mastery_rush_funds_larger_task_after_small_banked_hunting_child_quote() {
    for (label, trapless, alt_craft, trap_ms, expected_prep_s) in [
        ("trapless fallback", true, false, None, 75.0),
        ("competing craft source", false, true, None, 60.0),
        (
            "expensive trap vs trapless",
            true,
            false,
            Some(100_000.),
            75.0,
        ),
    ] {
        let catalog = hunting_child_catalog(trapless, alt_craft, trap_ms);
        let mut profile = PlayerProfile::default();
        // Enough `hide` to cover the first 5-unit quote completely, but not the 10-unit task.
        profile.owned_pool.set_bank_quantity("hide", 5);
        let report = plan_mastery_rush(
            &catalog,
            &MasteryRushRequest {
                profile,
                skill_id: SMITHING.into(),
                target_rank_id: Some("target".into()),
                use_bank_stock: true,
                include_locked: true,
                min_thieving_success_chance: None,
            },
            None,
            &SimJobToken::new(),
        )
        .unwrap();
        assert!(
            report.can_reach_target,
            "{label}: expected b_large to fund target rank, got {:?}",
            report.all_tasks
        );
        let step = report
            .recommended_steps
            .iter()
            .find(|s| s.task_id == "b_large")
            .unwrap_or_else(|| {
                panic!("{label}: missing b_large in {:?}", report.recommended_steps)
            });
        assert!(
            (step.estimated_hours * 3600. - (10.0 + expected_prep_s)).abs() < 1e-3,
            "{label}: expected {}s total, got {}s",
            10.0 + expected_prep_s,
            step.estimated_hours * 3600.
        );
    }
}

fn survey_catalog(trapless: bool, craft: bool) -> GameCatalog {
    let mut catalog = hunting_child_catalog(trapless, false, craft.then_some(1_000.));
    catalog.items.insert("find".into(), make_item("find"));
    let animal = catalog.hunting_animals.get_mut("boar").unwrap();
    animal.surveying_products.push(ChanceItemQty {
        item_id: "find".into(),
        quantity: 1,
        chance: 1.,
        is_collectable: false,
    });
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    catalog
}

#[test]
fn survey_drops_cannot_skip_the_equipped_trap() {
    use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget};
    use mi2_sim::runner::SimRunner;
    use std::sync::Arc;
    let run = |available, craft, trapless, count| {
        let catalog = survey_catalog(trapless, craft);
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_bank_quantity("trap", available);
        profile
            .owned_pool
            .set_consumable_quantity("trap", available);
        let runner = SimRunner::new(Arc::new(catalog), profile.clone());
        let mut req = ChainRequest::new(
            profile,
            ChainTarget::Item {
                item_id: "find".into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(count);
        req.stage1_trials = 2;
        req.stage2_trials = 2;
        runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .unwrap()
    };
    for count in [1, 2] {
        let short = run(count - 1, false, false, count);
        assert_eq!(
            short.goal_completed_trials,
            Some(0),
            "missed trap for survey {count}"
        );
        let funded = run(count, false, false, count);
        assert_eq!(funded.goal_completed_trials, Some(2));
        let crafted = run(0, true, false, count);
        assert_eq!(crafted.goal_completed_trials, Some(2));
        let traps = crafted
            .root
            .children
            .iter()
            .find(|c| c.item_id == "trap")
            .unwrap();
        assert_eq!(traps.qty_produced, count as f64);
        assert_eq!(traps.actions_completed, count as f64);
        let free = run(0, false, true, count);
        assert_eq!(free.goal_completed_trials, Some(2));
    }
}

#[test]
fn survey_reserves_the_next_setup_without_spending_it() {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, SkillLoadout};
    use mi2_sim::skills::{SkillActionTarget, SkillSimConfig, StopCondition, simulate_skill_trial};
    use rand_core::SeedableRng;
    use rand_xoshiro::Xoshiro256PlusPlus;

    let mut catalog = survey_catalog(true, false);
    catalog
        .hunting_animals
        .get_mut("boar")
        .unwrap()
        .preferred_bait = Some("bait".into());
    let slot = |id| {
        let mut cfg = ConsumableSlotConfig::new(id, DepletionMode::Deplete);
        cfg.quantity_override = Some(2);
        Some(cfg)
    };
    for trapless_enabled in [false, true] {
        let out = simulate_skill_trial(
            &catalog,
            &PlayerProfile::default(),
            &SkillLoadout {
                trapless_enabled,
                trap: slot("trap"),
                bait: slot("bait"),
                ..Default::default()
            },
            &SkillActionTarget::Hunting {
                animal_id: "boar".into(),
            },
            &SkillSimConfig {
                stop_condition: StopCondition::TargetItemQty {
                    item_id: "find".into(),
                    quantity: 2,
                },
                ..Default::default()
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(42),
        );
        assert_eq!(out.total_produced("find"), 2);
        assert_eq!(out.preservation_procs, 0);
        assert_eq!(out.consumables_consumed["bait"], 1);
        assert_eq!(out.preserved_consumable_peaks["bait"], 2);
        if trapless_enabled {
            assert!(!out.preserved_consumable_peaks.contains_key("trap"));
            assert!(!out.consumables_consumed.contains_key("trap"));
        } else {
            assert_eq!(out.consumables_consumed["trap"], 1);
            assert_eq!(out.preserved_consumable_peaks["trap"], 2);
        }
    }
}
