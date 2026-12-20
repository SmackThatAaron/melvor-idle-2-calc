use super::*;
use mi2_data::{ChanceItemQty, ItemQty, WeightedItemDrop};

fn product(id: &str, quantity: i64, chance: f64) -> ChanceItemQty {
    ChanceItemQty {
        item_id: id.into(),
        quantity,
        chance,
        is_collectable: false,
    }
}
fn drop_entry(id: &str, min_quantity: i64, max_quantity: i64) -> WeightedItemDrop {
    WeightedItemDrop {
        item_id: id.into(),
        min_quantity,
        max_quantity,
        weight: 1.,
    }
}
fn check(c: &GameCatalog, target: SkillActionTarget, rates: &[(&str, f64)]) {
    let profile = PlayerProfile::default();
    let loadout = SkillLoadout::default();
    for (n, seeds) in [(25, 128), (2000, 8)] {
        let mut totals = vec![0.; rates.len()];
        for seed in 0..seeds {
            let cfg = SkillSimConfig {
                stop_condition: StopCondition::Actions(n),
                progression_mode: ProgressionMode::FrozenSnapshot,
                ..Default::default()
            };
            let out = simulate_skill_trial(
                c,
                &profile,
                &loadout,
                &target,
                &cfg,
                &mut Xoshiro256PlusPlus::seed_from_u64(seed),
            );
            assert_eq!(
                out.actions_completed, n,
                "{:?} {:?}",
                target, out.stop_reason
            );
            let (expected, _, _, _) =
                compute_analytical_skill_rates(c, &profile, &loadout, &target, &out, 1., 1.);
            let (scaled, _, _, _) = compute_analytical_skill_rates(
                c,
                &profile,
                &loadout,
                &target,
                &out,
                out.elapsed_hours,
                0.5,
            );
            for (i, &(id, per_action)) in rates.iter().enumerate() {
                let reference = per_action * n as f64;
                assert!(
                    (expected[id] - reference).abs() < 1e-8,
                    "{id} {} vs {reference}",
                    expected[id]
                );
                assert!((scaled[id] * 2. * out.elapsed_hours - reference).abs() < 1e-8);
                totals[i] += out.total_produced(id) as f64;
            }
        }
        for (i, &(id, reference)) in rates.iter().enumerate() {
            let observed = totals[i] / (seeds * n) as f64;
            eprintln!("{id} {seeds}x{n}: {observed:.5} vs {reference:.5}");
            assert!(
                (observed - reference).abs() < 0.08 * reference.max(1.),
                "{id}"
            );
        }
    }
}

#[test]
fn thieving_counts_successful_stages_and_completions_separately() {
    let mut c = GameCatalog::default();
    c.thieving_recipes.insert(
        "t".into(),
        mi2_data::ThievingRecipe {
            id: "t".into(),
            display_name: String::new(),
            icon: String::new(),
            category: "a".into(),
            recipe_type: None,
            base_experience: 0.,
            base_interval: 1000.,
            stages: 3,
            damage: 0,
            perception: 102.,
            base_currency_loot_chance: 0.,
            currency_reward: None,
            base_common_loot_chance: 0.25,
            common_drop_table: vec![drop_entry("stage", 1, 3)],
            base_rare_loot_chance: 0.,
            rare_drop_table: vec![],
            completion_drop_table: vec![drop_entry("finish", 2, 2)],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![],
            display_requirements: vec![],
        },
    );
    check(
        &c,
        SkillActionTarget::Thieving {
            recipe_id: "t".into(),
        },
        &[("stage", 1.5), ("finish", 2.)],
    );
    let reference = (1..=100).map(|v| (v as f64 * 1.5).floor()).sum::<f64>() / 100.;
    assert_eq!(expected_drop_qty(1, 100, 50., 0.), reference);
}

#[test]
fn cooking_burns_and_exclusive_rolls() {
    let mut c = GameCatalog::default();
    c.cooking_recipes.insert(
        "c".into(),
        mi2_data::CookingRecipe {
            id: "c".into(),
            display_name: String::new(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 0.,
            base_interval: 1000.,
            difficulty: 71.,
            ingredients: Default::default(),
            products: vec![product("meal", 2, 1.), product("special", 1, 0.25)],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    check(
        &c,
        SkillActionTarget::Cooking {
            recipe_id: "c".into(),
        },
        &[("meal", 0.75), ("special", 0.125)],
    );
}

#[test]
fn fishing_priority_clamped_quantity_and_first_special() {
    let mut c = GameCatalog::default();
    c.fishing_recipes.insert(
        "f".into(),
        mi2_data::FishingRecipe {
            id: "f".into(),
            display_name: String::new(),
            icon: String::new(),
            location: "l".into(),
            subcategory: None,
            base_experience: 0.,
            base_min_interval: 1000.,
            base_max_interval: 1000.,
            fish_chance: 0.5,
            junk_item: Some("junk".into()),
            random_products: vec![drop_entry("fish", 0, 2), drop_entry("other", 1, 1)],
            special_products: vec![product("shell", 1, 0.5), product("pearl", 1, 0.25)],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    check(
        &c,
        SkillActionTarget::Fishing {
            recipe_id: "f".into(),
            priority_product_id: Some("fish".into()),
        },
        &[
            ("fish", 7. / 12.),
            ("junk", 0.375),
            ("shell", 0.375),
            ("pearl", 0.25),
        ],
    );
}

#[test]
fn firemaking_event_uses_burn_seconds() {
    let mut c = GameCatalog::default();
    c.firemaking_recipes.insert(
        "b".into(),
        mi2_data::FiremakingRecipe {
            id: "b".into(),
            display_name: String::new(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 0.,
            base_interval: 2500.,
            ingredients: Default::default(),
            products: vec![product("ash", 2, 0.5)],
            currency_reward: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.firemaking_events.insert(
        "e".into(),
        mi2_data::FiremakingEvent {
            id: "e".into(),
            display_name: String::new(),
            icon: String::new(),
            chance: 0.25,
            reward: Some(ItemQty {
                item_id: "event".into(),
                quantity: 3,
            }),
            requirements: vec![],
            category: None,
        },
    );
    check(
        &c,
        SkillActionTarget::Firemaking {
            recipe_id: "b".into(),
        },
        &[("ash", 1.), ("event", 1.75)],
    );
}

#[test]
fn hunting_floor_integrates_exact_triangle_tails() {
    // Base two, level one. Only the threshold at stat 1.0 can increase the floor.
    let tail = 0.31_f64.powi(2) / 0.32;
    assert!((hunting_expected_primary_qty(2, 0.01, 0., 0.) - (1. + tail)).abs() < 1e-12);
    assert_eq!(hunting_expected_primary_qty(1, 0.01, 1., 0.), 2.);
}

#[test]
fn hunting_surveys_stop_after_first_reward_and_do_not_restart_on_escape() {
    let mut c = GameCatalog::default();
    c.hunting_animals.insert(
        "h".into(),
        mi2_data::HuntingAnimal {
            id: "h".into(),
            display_name: String::new(),
            icon: String::new(),
            location: "l".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: None,
            base_experience: 0.,
            log_to_journal: false,
            base_journal_tracking_experience: 0.,
            base_journal_trapping_experience: 0.,
            base_min_tracking_steps: 2,
            base_max_tracking_steps: 2,
            base_min_track_interval: 1000.,
            base_max_track_interval: 1000.,
            base_min_trap_interval: 1000.,
            base_max_trap_interval: 1000.,
            base_track_success_chance: 0.5,
            base_trap_success_chance: 0.5,
            products: vec![product("hide", 2, 1.)],
            surveying_products: vec![product("survey", 1, 0.5)],
            rare_species: vec![],
            base_rare_species_chance: 0.,
            enable_trapless: false,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    check(
        &c,
        SkillActionTarget::Hunting {
            animal_id: "h".into(),
        },
        &[("hide", 1. + 0.31_f64.powi(2) / 0.32), ("survey", 0.65625)],
    );
}

#[test]
fn mining_separates_per_hit_and_per_break_and_handles_expired_bonuses() {
    let mut c = GameCatalog::default();
    c.mining_recipes.insert(
        "m".into(),
        mi2_data::MiningRecipe {
            id: "m".into(),
            display_name: String::new(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 0.,
            base_interval: 1000.,
            base_product_chance: 0.25,
            product: ItemQty {
                item_id: "ore".into(),
                quantity: 2,
            },
            random_products_per_hit: vec![product("gem", 1, 0.125)],
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut profile = PlayerProfile::default();
    let target = SkillActionTarget::Mining {
        recipe_id: "m".into(),
    };
    let loadout = SkillLoadout::default();
    for n in [25, 2000] {
        for seed in 0..8 {
            let cfg = SkillSimConfig {
                stop_condition: StopCondition::Actions(n),
                progression_mode: ProgressionMode::FrozenSnapshot,
                ..Default::default()
            };
            let out = simulate_skill_trial(
                &c,
                &profile,
                &loadout,
                &target,
                &cfg,
                &mut Xoshiro256PlusPlus::seed_from_u64(seed),
            );
            let (items, _, early, _) =
                compute_analytical_skill_rates(&c, &profile, &loadout, &target, &out, 1., 1.);
            assert_eq!(items["ore"], 2. * n as f64);
            assert_eq!(items["gem"], 0.125 * out.sub_actions_performed as f64);
            assert_eq!(early, 0.25 * out.sub_actions_performed as f64);
        }
    }
    c.rare_bonuses_events.insert(
        "bonus".into(),
        mi2_data::RareBonusesEvent {
            id: "bonus".into(),
            display_name: String::new(),
            icon: String::new(),
            event_type: String::new(),
            chance: 1.,
            charges: 1,
            skill_id: Some(target.skill_id().into()),
            consumes_on: vec![],
            requirements: vec![],
            bonuses: Some(mi2_data::ModifierBundle {
                component: vec![mi2_data::ComponentModifier {
                    stat: mi2_data::StatKey {
                        stats_type: "MelvorBase:MiningAction".into(),
                        name: "FlatProductQuantity".into(),
                    },
                    value: 1.,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            }),
        },
    );
    profile.active_rare_bonus_events.insert(
        target.skill_id().into(),
        mi2_data::profile::ActiveRareBonusEvent {
            event_id: "bonus".into(),
            charges_left: 1,
            is_activated: true,
        },
    );
    for n in [5, 100] {
        for seed in 0..8 {
            let cfg = SkillSimConfig {
                stop_condition: StopCondition::Actions(n),
                progression_mode: ProgressionMode::FrozenSnapshot,
                ..Default::default()
            };
            let out = simulate_skill_trial(
                &c,
                &profile,
                &loadout,
                &target,
                &cfg,
                &mut Xoshiro256PlusPlus::seed_from_u64(seed),
            );
            let (items, _, _, _) =
                compute_analytical_skill_rates(&c, &profile, &loadout, &target, &out, 1., 1.);
            assert_eq!(items["ore"], out.total_produced("ore") as f64);
            if n == 5 {
                assert!(out.final_active_rare_bonus_event.is_some());
                assert_eq!(items["ore"], 15.);
                assert_eq!(items["gem"], 0.125 * out.sub_actions_performed as f64);
            } else {
                assert!(out.final_active_rare_bonus_event.is_none());
                assert!(items["ore"] > 200. && items["ore"] < 300.);
                assert_eq!(
                    items.get("gem").copied().unwrap_or_default(),
                    out.total_produced("gem") as f64
                );
            }
        }
    }
}
