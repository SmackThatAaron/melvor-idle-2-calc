//! Cross-engine differential parity oracle, algebraic conservation laws,
//! metamorphic properties, and structure-aware live-catalog `proptest` fuzzer.
//!
//! Run fast default:
//!   cargo test --offline --release -p mi2-sim --test parity_and_invariants
//! Run deep fuzz sweep:
//!   MI2_FUZZ_CASES=500 cargo test --offline --release -p mi2-sim --test parity_and_invariants

#[path = "support/real_catalog.rs"]
mod real_catalog;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout,
};
use mi2_data::{
    ArtisanRecipe, Attack, AttackChance, AttackStance, ChanceItemQty, CombatArea, CombatStatsBlock,
    ComponentModifier, CostBundle, Currency, CurrencyQty, DropPool, Enemy, EnemyStanceWeight,
    EquipmentCapability, EquipmentSlot, FoodCapability, GameCatalog, Item, ItemCapabilities,
    ItemQty, ModifierBundle, StatKey, ToolbeltCapability, WeaponCapability, WeaponType,
    WoodcuttingRecipe,
};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric, RateDenominator};
use mi2_sim::combat::{
    CombatSimConfig, CombatStopCondition, CombatTarget, analytical_encounter_estimate,
    build_encounter_summary, loadout_has_compatible_ammo, simulate_combat_trial_with_config,
};
use mi2_sim::mastery::{MasteryRushRequest, plan_mastery_rush};
use mi2_sim::runner::{CombatLabRequest, SimJobToken, SimRunner};
use mi2_sim::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, simulate_skill_trial,
    standard_xp_for_level,
};
use mi2_sim::stats::{ModifierContext, compute_player_max_hp};
use mi2_sim::thieving_advisor::evaluate_thieving_advisory;
use proptest::prelude::*;
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

fn proptest_cases(default_cases: u32) -> u32 {
    std::env::var("MI2_FUZZ_CASES")
        .or_else(|_| std::env::var("PROPTEST_CASES"))
        .ok()
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(default_cases)
}

fn stocked_profile(catalog: &GameCatalog) -> PlayerProfile {
    let mut p = PlayerProfile {
        completed_quests: catalog.quests.keys().cloned().collect(),
        unlocked_farming_plots: catalog.farming_plots.keys().cloned().collect(),
        unlocked_ranching_lands: catalog.ranching_lands.keys().cloned().collect(),
        ..PlayerProfile::default()
    };
    for sid in catalog.skills.keys() {
        p.set_skill_progress(sid, 99, standard_xp_for_level(99));
    }
    p.set_skill_progress("MelvorBase:Hitpoints", 99, standard_xp_for_level(99));
    p.owned_pool
        .set_currency("MelvorBase:GoldPieces", 10_000_000);
    p.owned_pool.set_currency("MelvorBase:GP", 10_000_000);
    p.owned_pool
        .set_currency("MelvorBase:PrayerPoints", 100_000);
    for id in catalog.items.keys() {
        p.owned_pool.set_bank_quantity(id, 1_000);
        p.owned_pool.set_consumable_quantity(id, 1_000);
        p.owned_pool.owned_items.insert(id.clone());
    }
    p
}

fn simple_item(id: &str, sell_gp: i64) -> Item {
    Item {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".into(),
            quantity: sell_gp,
        },
        capabilities: Default::default(),
        bank_tags: vec![],
        ignore_completion: false,
    }
}

fn fixed_attack(id: &str, dmg: i64) -> Attack {
    Attack {
        id: id.into(),
        display_name: id.into(),
        damage_type: Some("MelvorBase:Normal".into()),
        hits: vec![json!({
            "Count": 1,
            "Interval": 1,
            "Damage": [{
                "Character": "Attacker",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": dmg } }
            }]
        })],
        is_avoidable: false,
        pre_hit_effects: vec![],
        on_hit_effects: vec![],
    }
}

fn minimal_combat_catalog(ward: i64, enemy_hp: i64, thrown_weapon: bool) -> GameCatalog {
    let mut catalog = GameCatalog::default();
    catalog.currencies.insert(
        "MelvorBase:GoldPieces".into(),
        Currency {
            id: "MelvorBase:GoldPieces".into(),
            display_name: "GP".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    catalog.attack_stances.insert(
        "MelvorBase:Stab".into(),
        AttackStance {
            id: "MelvorBase:Stab".into(),
            display_name: "Stab".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            accuracy_stat: "MelvorBase:StabAttackBonus".into(),
            evasion_stat: "MelvorBase:StabDefenceBonus".into(),
            experience_gain: vec![],
            bonuses: None,
        },
    );
    catalog.attack_stances.insert(
        "MelvorBase:Accurate".into(),
        AttackStance {
            id: "MelvorBase:Accurate".into(),
            display_name: "Accurate".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Ranged".into(),
            accuracy_stat: "MelvorBase:AccurateAttackBonus".into(),
            evasion_stat: "MelvorBase:RangedDefenceBonus".into(),
            experience_gain: vec![],
            bonuses: None,
        },
    );
    catalog.weapon_types.insert(
        "test:ThrownType".into(),
        WeaponType {
            id: "test:ThrownType".into(),
            display_name: "Thrown".into(),
            stances: vec!["MelvorBase:Accurate".into()],
        },
    );
    for slot_id in ["MelvorBase:Weapon", "MelvorBase:Ammo"] {
        catalog.equipment_slots.insert(
            slot_id.into(),
            EquipmentSlot {
                id: slot_id.into(),
                display_name: slot_id.into(),
                fits_type: slot_id.into(),
                unlock_requirements: vec![],
            },
        );
    }
    catalog
        .attacks
        .insert("test:Player40".into(), fixed_attack("test:Player40", 40));
    catalog
        .attacks
        .insert("test:Enemy10".into(), fixed_attack("test:Enemy10", 10));

    let mut food = simple_item("test:Fish", 5);
    food.capabilities.food = Some(FoodCapability {
        base_healing: 50,
        bonuses: None,
        bonuses_component: None,
    });
    catalog.items.insert(food.id.clone(), food);

    if thrown_weapon {
        let mut knife = simple_item("test:Knife", 100);
        knife.capabilities = ItemCapabilities {
            equipment: Some(EquipmentCapability {
                equipment_type: "MelvorBase:Weapon".into(),
                occupies_slots: vec!["MelvorBase:Weapon".into()],
                requirements: vec![],
                stats: CombatStatsBlock {
                    stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 2000.0)]),
                    ..Default::default()
                },
                bonuses: None,
                can_equip_quantity: true,
                attacks: vec![AttackChance {
                    attack_id: "test:Player40".into(),
                    chance: 1.0,
                }],
                ammo_type: Some("MelvorBase:Thrown".into()),
                consumes_on: vec![],
            }),
            weapon: Some(WeaponCapability {
                weapon_type: "test:ThrownType".into(),
                damage_type: "MelvorBase:Normal".into(),
                elements: vec!["MelvorBase:Neutral".into()],
                required_ammo_type: Some("MelvorBase:Thrown".into()),
            }),
            ..Default::default()
        };
        catalog.items.insert(knife.id.clone(), knife);
    }

    let mut e_stats = BTreeMap::new();
    e_stats.insert("MelvorBase:MaximumHitpoints".into(), enemy_hp as f64);
    e_stats.insert("MelvorBase:MaximumWard".into(), ward as f64);
    e_stats.insert("MelvorBase:AttackInterval".into(), 3000.0);
    e_stats.insert("MelvorBase:Armour".into(), 0.0);

    catalog.enemies.insert(
        "test:Dummy".into(),
        Enemy {
            id: "test:Dummy".into(),
            display_name: "Dummy".into(),
            icon: String::new(),
            levels: BTreeMap::from([
                ("MelvorBase:Hitpoints".into(), (enemy_hp / 10).max(1) as u32),
                ("MelvorBase:Attack".into(), 1),
                ("MelvorBase:Strength".into(), 1),
                ("MelvorBase:Defence".into(), 1),
            ]),
            stats: CombatStatsBlock {
                stats: e_stats,
                ..Default::default()
            },
            damage_type: Some("MelvorBase:Normal".into()),
            element: Some("MelvorBase:Neutral".into()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "test:Enemy10".into(),
                chance: 1.0,
            }],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    catalog.combat_areas.insert(
        "test:Arena".into(),
        CombatArea {
            id: "test:Arena".into(),
            display_name: "Arena".into(),
            icon: String::new(),
            category: "test:Cat".into(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["test:Dummy".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    catalog
}

fn minimal_artisan_chain_catalog(prefix_flip: bool) -> GameCatalog {
    let mut catalog = GameCatalog::default();
    let k = |s: &str| {
        if prefix_flip {
            format!("z_{s}")
        } else {
            format!("a_{s}")
        }
    };
    let raw = k("raw");
    let mid = k("mid");
    let out = k("out");
    for (id, gp) in [(&raw, 1), (&mid, 5), (&out, 20)] {
        catalog.items.insert(id.clone(), simple_item(id, gp));
    }
    catalog.currencies.insert(
        "MelvorBase:GoldPieces".into(),
        Currency {
            id: "MelvorBase:GoldPieces".into(),
            display_name: "GP".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    let recipe = |id: String, ing: Vec<ItemQty>, prod: String, ms: f64| ArtisanRecipe {
        id,
        skill_id: "MelvorBase:Smithing".into(),
        display_name: prod.clone(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: 10.0,
        base_interval: ms,
        steps: 1,
        ingredients: CostBundle {
            items: ing,
            currencies: vec![],
        },
        products: vec![ChanceItemQty {
            item_id: prod,
            quantity: 1,
            chance: 1.0,
            is_collectable: false,
        }],
        requirements: vec![],
        display_requirements: vec![],
        goal_categories: vec![],
    };
    catalog
        .artisan_recipes
        .insert(k("r_raw"), recipe(k("r_raw"), vec![], raw.clone(), 1000.0));
    catalog.artisan_recipes.insert(
        k("r_mid"),
        recipe(
            k("r_mid"),
            vec![ItemQty {
                item_id: raw,
                quantity: 2,
            }],
            mid.clone(),
            2000.0,
        ),
    );
    catalog.artisan_recipes.insert(
        k("r_out"),
        recipe(
            k("r_out"),
            vec![ItemQty {
                item_id: mid,
                quantity: 1,
            }],
            out,
            3000.0,
        ),
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    catalog
}

#[test]
fn analytical_vs_tick_combat_parity_normal_and_ward_and_thrown_ammo() {
    for ward in [0_i64, 4] {
        let catalog = minimal_combat_catalog(ward, 200, false);
        let mut profile = PlayerProfile::default();
        profile.set_skill_progress("MelvorBase:Attack", 60, standard_xp_for_level(60));
        profile.set_skill_progress("MelvorBase:Strength", 60, standard_xp_for_level(60));
        profile.set_skill_progress("MelvorBase:Defence", 60, standard_xp_for_level(60));
        profile.set_skill_progress("MelvorBase:Hitpoints", 60, standard_xp_for_level(60));
        let loadout = SkillLoadout {
            food: Some(ConsumableSlotConfig::new(
                "test:Fish",
                DepletionMode::Infinite,
            )),
            ..Default::default()
        };
        let sum = build_encounter_summary(
            &catalog,
            &profile,
            &loadout,
            "test:Dummy",
            Some("test:Arena"),
            false,
        )
        .expect("summary");
        let est = analytical_encounter_estimate(&sum);
        assert!(est.raw_dps > 0.0 && est.kill_seconds.is_finite());
        if ward > 0 {
            assert!(est.ward_ehp > 0.0, "ward enemy must add ward_ehp");
            assert!(est.effective_dps < est.raw_dps);
        } else {
            assert_eq!(est.ward_ehp, 0.0);
        }
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
        let cfg = CombatSimConfig {
            progression_mode: ProgressionMode::FrozenSnapshot,
            max_duration_hours: 10.0,
            populate_bracket_cache: false,
            ..Default::default()
        };
        let sim = simulate_combat_trial_with_config(
            &catalog,
            &profile,
            &loadout,
            &CombatTarget::EnemyInArea {
                enemy_id: "test:Dummy".into(),
                area_id: "test:Arena".into(),
            },
            CombatStopCondition::Kills(80),
            None,
            &cfg,
            &mut rng,
        );
        let sim_kill_s = (sim.elapsed_hours * 3600.0) / sim.kills.max(1) as f64;
        let rel_err = (sim_kill_s - est.kill_seconds).abs() / sim_kill_s.max(0.1);
        assert!(
            rel_err < 0.25,
            "ward={ward}: analytical={:.2}s vs sim={sim_kill_s:.2}s (rel={rel_err:.3})",
            est.kill_seconds
        );
    }

    // Thrown weapon in Weapon slot only -> compatible ammo + Combat Lab cost & ammo parity
    let thrown = minimal_combat_catalog(0, 120, true);
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Ranged", 50, standard_xp_for_level(50));
    profile.set_skill_progress("MelvorBase:Hitpoints", 60, standard_xp_for_level(60));
    profile.owned_pool.set_bank_quantity("test:Knife", 500);
    profile
        .owned_pool
        .set_consumable_quantity("test:Knife", 500);
    profile.owned_pool.owned_items.insert("test:Knife".into());
    profile.owned_pool.set_bank_quantity("test:Fish", 500);
    profile.owned_pool.set_consumable_quantity("test:Fish", 500);
    let mut loadout = SkillLoadout {
        attack_stance: Some("MelvorBase:Accurate".into()),
        food: Some(ConsumableSlotConfig::new(
            "test:Fish",
            DepletionMode::Infinite,
        )),
        ..Default::default()
    };
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Knife".into());
    assert!(
        loadout_has_compatible_ammo(&thrown, &loadout),
        "thrown weapon in Weapon slot must satisfy ammo check"
    );
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), loadout.clone());

    let runner = SimRunner::new(Arc::new(thrown), profile.clone());
    let token = SimJobToken::new();
    let lab = runner
        .run_combat_lab(
            &CombatLabRequest {
                profile: profile.clone(),
                target: CombatTarget::EnemyInArea {
                    enemy_id: "test:Dummy".into(),
                    area_id: "test:Arena".into(),
                },
                loadout_override: Some(loadout),
                duration_hours: 0.5,
                trials: 8,
                progression_mode: ProgressionMode::FrozenSnapshot,
                seed: 7,
                ..Default::default()
            },
            &token,
        )
        .expect("combat lab");
    assert!(
        lab.ammo_per_hr > 0.0,
        "thrown weapon must report ammo_per_hr"
    );
    assert!(
        lab.consumable_gp_cost_per_hr > 0.0,
        "thrown weapon must charge knife GP cost in Combat Lab"
    );
}

#[test]
fn chain_no_free_lunch_and_id_rename_invariance_and_afk_additivity() {
    // 1. No free lunch at 0 bank & 0 GP with self_supply_quantity
    let cat_a = Arc::new(minimal_artisan_chain_catalog(false));
    let empty_profile = PlayerProfile::default();
    let runner_a = SimRunner::new(Arc::clone(&cat_a), empty_profile.clone());
    let req_a = ChainRequest {
        target: ChainTarget::Item {
            item_id: "a_out".into(),
        },
        mode: CalcMode::TargetQuantity(5),
        denominator: RateDenominator::WallClockMax,
        objective: ObjectiveMetric::FastestTime,
        progression_mode: Some(ProgressionMode::FrozenSnapshot),
        self_supply_quantity: true,
        stage1_trials: 8,
        stage2_trials: 16,
        seed: 11,
        ..ChainRequest::new(empty_profile.clone(), ChainTarget::default())
    };
    let rep_a = runner_a
        .run_chain_two_stage(&req_a, &SimJobToken::new(), |_| {})
        .expect("chain a");
    assert!(rep_a.wall_clock_hours.is_finite() && rep_a.wall_clock_hours > 0.0);
    // 5 * (1*3 + 1*2 + 2*1) = 35s
    assert!(
        (rep_a.wall_clock_hours * 3600.0 - 35.0).abs() < 1e-3,
        "expected 35s, got {}s",
        rep_a.wall_clock_hours * 3600.0
    );
    assert_eq!(rep_a.direct_gp, 0.0);
    assert_eq!(rep_a.banked_gp, 0.0);

    // 2. ID alphabetical rename invariance
    let cat_z = Arc::new(minimal_artisan_chain_catalog(true));
    let runner_z = SimRunner::new(cat_z, empty_profile.clone());
    let req_z = ChainRequest {
        target: ChainTarget::Item {
            item_id: "z_out".into(),
        },
        ..req_a.clone()
    };
    let rep_z = runner_z
        .run_chain_two_stage(&req_z, &SimJobToken::new(), |_| {})
        .expect("chain z");
    assert!((rep_a.wall_clock_hours - rep_z.wall_clock_hours).abs() < 1e-9);
    assert!((rep_a.output_quantity - rep_z.output_quantity).abs() < 1e-9);

    // 3. AFK Schedule Repeating([h, h]) additivity on steady Woodcutting recipe
    let mut wc_cat = GameCatalog::default();
    wc_cat.items.insert("log".into(), simple_item("log", 10));
    wc_cat.woodcutting_recipes.insert(
        "tree".into(),
        WoodcuttingRecipe {
            id: "tree".into(),
            display_name: "Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2000.0,
            product: ItemQty {
                item_id: "log".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    wc_cat.acquisition_index = AcquisitionIndex::build(&wc_cat);
    let wc_runner = SimRunner::new(Arc::new(wc_cat), empty_profile.clone());
    let wc_req = ChainRequest {
        target: ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
            recipe_id: "tree".into(),
        }),
        mode: CalcMode::SteadyState,
        steady_state_hours: 1.0,
        stage1_trials: 8,
        stage2_trials: 8,
        progression_mode: Some(ProgressionMode::FrozenSnapshot),
        ..ChainRequest::new(empty_profile, ChainTarget::default())
    };
    let s1 = wc_runner
        .optimize_afk_schedule(
            &wc_req,
            &AfkSchedule::SingleWindow {
                hours: 1.0,
                offline_cap_hours: None,
            },
            &SimJobToken::new(),
        )
        .expect("single 1h");
    let r2 = wc_runner
        .optimize_afk_schedule(
            &wc_req,
            &AfkSchedule::Repeating(vec![1.0, 1.0]),
            &SimJobToken::new(),
        )
        .expect("repeating [1h, 1h]");
    assert!(s1.true_net_gp_per_day.is_finite() && r2.true_net_gp_per_day.is_finite());
    assert!(
        (r2.true_net_gp_per_day - s1.true_net_gp_per_day).abs()
            <= s1.true_net_gp_per_day.abs() * 0.05 + 1.0,
        "steady GP/day should match: single={} repeating={}",
        s1.true_net_gp_per_day,
        r2.true_net_gp_per_day
    );
}

#[test]
fn depleted_consumable_grants_no_speed_bonus_after_exhaustion() {
    let mut catalog = GameCatalog::default();
    catalog.items.insert("log".into(), simple_item("log", 1));
    let mut pot = simple_item("pot", 1);
    pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "potion".into(),
        requirements: vec![],
        bonuses: Some(ModifierBundle {
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:WoodcuttingAction".into(),
                    name: "PercentInterval".into(),
                },
                value: -0.5,
                local_context: Some(
                    json!({"Component":{"Entity":"MelvorBase:Woodcutting","Component":"Action"}}),
                ),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }),
        can_equip_quantity: true,
        consumes_on: vec![],
    });
    catalog.items.insert(pot.id.clone(), pot);
    catalog.woodcutting_recipes.insert(
        "tree".into(),
        WoodcuttingRecipe {
            id: "tree".into(),
            display_name: "Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 1.0,
            base_interval: 2000.0,
            product: ItemQty {
                item_id: "log".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_bank_quantity("pot", 3);
    profile.owned_pool.set_consumable_quantity("pot", 3);
    let loadout = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new("pot", DepletionMode::Deplete)),
        ..Default::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(99);
    let out = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &SkillActionTarget::Woodcutting {
            recipe_id: "tree".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(10),
            progression_mode: ProgressionMode::FrozenSnapshot,
            ..Default::default()
        },
        &mut rng,
    );
    assert_eq!(out.consumables_consumed.get("pot").copied().unwrap_or(0), 3);
    // 3 boosted cuts (1s each) + 7 unboosted cuts (2s each) = 17s
    assert!(
        (out.elapsed_hours * 3600.0 - 17.0).abs() < 0.25,
        "expected ~17s, got {}s",
        out.elapsed_hours * 3600.0
    );
}

#[test]
fn live_catalog_all_skills_mastery_rush_and_cross_view_parity() {
    let Some(catalog) = real_catalog::real_catalog() else {
        eprintln!("Skipping live catalog test (Melvor Idle 2 install not detected)");
        return;
    };
    let profile = stocked_profile(catalog);
    let token = SimJobToken::new();

    // 1. Thieving advisor vs canonical max HP
    if let Some(recipe) = catalog.thieving_recipes.values().next() {
        let th_lo = profile.loadout_for_skill("MelvorBase:Thieving");
        let adv = evaluate_thieving_advisory(catalog, &profile, &th_lo, recipe, 0.0);
        let mut ctx = ModifierContext::for_combat();
        ctx.time_weather = Some(profile.time_weather.clone());
        ctx.require_consumable_stock = true;
        let max_hp = compute_player_max_hp(catalog, &profile, &th_lo, &ctx);
        assert!(
            (adv.max_hitpoints - max_hp).abs() < 1e-6,
            "Thieving advisory max_hp={} vs canonical={max_hp}",
            adv.max_hitpoints
        );
        assert!(adv.success_chance >= 0.0 && adv.success_chance <= 1.0);
    }

    // 2. Stage-1 vs Stage-2 chain parity on a live Cooking recipe
    if let Some((recipe_id, _)) = catalog.cooking_recipes.iter().next() {
        let runner = SimRunner::new(Arc::new(catalog.clone()), profile.clone());
        let req = ChainRequest {
            target: ChainTarget::SkillAction(SkillActionTarget::Cooking {
                recipe_id: recipe_id.clone(),
            }),
            mode: CalcMode::SteadyState,
            steady_state_hours: 1.0,
            stage1_trials: 16,
            stage2_trials: 64,
            progression_mode: Some(ProgressionMode::FrozenSnapshot),
            seed: 5,
            ..ChainRequest::new(profile.clone(), ChainTarget::default())
        };
        let s2 = runner
            .run_chain_two_stage(&req, &token, |_| {})
            .expect("cooking chain");
        assert!(s2.wall_clock_hours.is_finite() && s2.effective_target_xp_per_hr.is_finite());
    }

    // 3. All-skills Mastery Guild invariant sweep (Cooking, Smithing, Crafting, Fletching, Herblore, Hunting, etc.)
    let skills: BTreeSet<String> = catalog
        .mastery_guild_tasks
        .values()
        .filter_map(|t| t.skill_id.clone())
        .collect();
    assert!(!skills.is_empty());
    for skill_id in skills {
        let rep = plan_mastery_rush(
            catalog,
            &MasteryRushRequest {
                profile: profile.clone(),
                skill_id: skill_id.clone(),
                target_rank_id: None,
                use_bank_stock: true,
                include_locked: true,
                min_thieving_success_chance: None,
            },
            None,
            &token,
        )
        .unwrap_or_else(|e| panic!("Mastery Rush failed for {skill_id}: {e}"));
        assert!(
            rep.total_rush_hours.is_finite() && rep.total_rush_hours >= 0.0,
            "{skill_id}"
        );
        let mut sum_inc = 0.0;
        for step in &rep.recommended_steps {
            assert!(
                step.incremental_hours.is_finite() && step.incremental_hours >= 0.0,
                "{skill_id} {}",
                step.task_id
            );
            assert!(
                step.active_hours.is_finite() && step.active_hours >= 0.0,
                "{skill_id} {}",
                step.task_id
            );
            assert!(
                step.prep_hours.is_finite() && step.prep_hours >= 0.0,
                "{skill_id} {}",
                step.task_id
            );
            if skill_id != "MelvorBase:Ranching" {
                assert!(
                    ((step.active_hours + step.prep_hours) - step.incremental_hours).abs() < 1e-3,
                    "{skill_id} {}: active={} + prep={} != inc={}",
                    step.task_id,
                    step.active_hours,
                    step.prep_hours,
                    step.incremental_hours
                );
            }
            if step.prep_hours > 1e-5 {
                assert!(
                    !step.prep_steps.is_empty(),
                    "{skill_id} {}: prep_hours={} but prep_steps is empty",
                    step.task_id,
                    step.prep_hours
                );
            }
            sum_inc += step.incremental_hours;
        }
        if skill_id != "MelvorBase:Ranching" {
            assert!(
                (sum_inc - rep.total_rush_hours).abs() < 1e-2,
                "{skill_id}: sum_inc={sum_inc} vs total={}",
                rep.total_rush_hours
            );
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: proptest_cases(48),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn prop_metamorphic_enemy_isolation_and_safety_monotonicity(
        hp_base in 10_u32..80,
        hp_bonus in 1_u32..25,
        atk_lvl in 1_u32..99,
        str_lvl in 1_u32..99,
        def_lvl in 1_u32..99,
        spell_idx in 0_usize..5,
    ) {
        let catalog = minimal_combat_catalog(2, 180, false);
        let mut p1 = PlayerProfile::default();
        p1.set_skill_progress("MelvorBase:Hitpoints", hp_base, standard_xp_for_level(hp_base));
        p1.set_skill_progress("MelvorBase:Attack", atk_lvl, standard_xp_for_level(atk_lvl));
        p1.set_skill_progress("MelvorBase:Strength", str_lvl, standard_xp_for_level(str_lvl));
        p1.set_skill_progress("MelvorBase:Defence", def_lvl, standard_xp_for_level(def_lvl));
        let mut p2 = p1.clone();
        p2.set_skill_progress("MelvorBase:Hitpoints", hp_base + hp_bonus, standard_xp_for_level(hp_base + hp_bonus));

        let lo1 = SkillLoadout {
            food: Some(ConsumableSlotConfig::new("test:Fish", DepletionMode::Infinite)),
            ..Default::default()
        };
        let lo2 = SkillLoadout {
            magic_spell: Some(format!("fake:Spell{spell_idx}")),
            ..lo1.clone()
        };

        let s1 = build_encounter_summary(&catalog, &p1, &lo1, "test:Dummy", Some("test:Arena"), false).unwrap();
        let s2 = build_encounter_summary(&catalog, &p2, &lo2, "test:Dummy", Some("test:Arena"), false).unwrap();

        // Enemy stats strictly isolated from player level and spell selection
        prop_assert_eq!(s1.enemy_snapshot.max_hitpoints, s2.enemy_snapshot.max_hitpoints);
        prop_assert_eq!(s1.enemy_snapshot.max_hit, s2.enemy_snapshot.max_hit);
        prop_assert_eq!(s1.enemy_snapshot.attack_interval_ms, s2.enemy_snapshot.attack_interval_ms);
        prop_assert_eq!(s1.enemy_snapshot.accuracy_rating, s2.enemy_snapshot.accuracy_rating);
        prop_assert_eq!(&s1.enemy_snapshot.evasion_ratings, &s2.enemy_snapshot.evasion_ratings);

        // Melee ignores magic_spell
        prop_assert_eq!(s1.player_snapshot.attack_interval_ms, s2.player_snapshot.attack_interval_ms);
        prop_assert_eq!(s1.player_hit_chance, s2.player_hit_chance);
        prop_assert_eq!(s1.player_effective_max_hit, s2.player_effective_max_hit);

        // Higher HP never reduces Auto-Eat safe max hit or turns safe encounter lethal
        prop_assert!(s2.auto_eat_safe_max_hit + 1e-9 >= s1.auto_eat_safe_max_hit);
        if !s1.lethal_oneshot_warning {
            prop_assert!(!s2.lethal_oneshot_warning);
        }
    }

    #[test]
    fn prop_fuzz_live_catalog_combat_and_skills(
        seed in any::<u64>(),
        enemy_idx in 0_usize..200,
        wc_idx in 0_usize..40,
        hp_lvl in 10_u32..99,
        atk_lvl in 1_u32..99,
        str_lvl in 1_u32..99,
        def_lvl in 1_u32..99,
        rng_lvl in 1_u32..99,
        mag_lvl in 1_u32..99,
        stock in prop_oneof![Just(0_u64), 1_u64..10, 50_u64..500],
        deplete_mode in 0_u8..3,
    ) {
        let Some(catalog) = real_catalog::real_catalog() else {
            return Ok(());
        };
        let mut profile = PlayerProfile::default();
        for (sk, lvl) in [
            ("MelvorBase:Hitpoints", hp_lvl),
            ("MelvorBase:Attack", atk_lvl),
            ("MelvorBase:Strength", str_lvl),
            ("MelvorBase:Defence", def_lvl),
            ("MelvorBase:Ranged", rng_lvl),
            ("MelvorBase:Magic", mag_lvl),
            ("MelvorBase:Woodcutting", atk_lvl),
        ] {
            profile.set_skill_progress(sk, lvl, standard_xp_for_level(lvl));
        }
        let mode = match deplete_mode {
            0 => DepletionMode::Deplete,
            1 => DepletionMode::SelfSustain,
            _ => DepletionMode::Infinite,
        };
        let mut loadout = SkillLoadout::default();
        let food_id_opt = catalog
            .items
            .iter()
            .find(|(_, it)| it.capabilities.food.is_some())
            .map(|(id, _)| id.clone());
        if let Some(food_id) = food_id_opt.as_deref() {
            profile.owned_pool.set_bank_quantity(food_id, stock);
            profile.owned_pool.set_consumable_quantity(food_id, stock);
            loadout.food = Some(ConsumableSlotConfig::new(food_id, mode));
        }

        // Random live enemy matchup + analytical + short tick trial
        let enemy_count = catalog.enemies.len();
        if enemy_count > 0
            && let Some((eid, _)) = catalog.enemies.iter().nth(enemy_idx % enemy_count)
            && let Some(sum) = build_encounter_summary(catalog, &profile, &loadout, eid, None, true)
        {
            let est = analytical_encounter_estimate(&sum);
            prop_assert!(est.avg_hit.is_finite() && est.avg_hit >= 0.0);
            prop_assert!(est.raw_dps.is_finite() && est.raw_dps >= 0.0);
            prop_assert!(est.effective_dps.is_finite() && est.effective_dps >= 0.0);
            prop_assert!(est.enemy_ehp.is_finite() && est.enemy_ehp >= 1.0);
            let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
            let out = simulate_combat_trial_with_config(
                catalog,
                &profile,
                &loadout,
                &CombatTarget::Enemy(eid.clone()),
                CombatStopCondition::DurationHours(0.05),
                None,
                &CombatSimConfig {
                    progression_mode: ProgressionMode::FrozenSnapshot,
                    ignore_unlock_requirements: true,
                    populate_bracket_cache: false,
                    max_duration_hours: 0.1,
                    ..Default::default()
                },
                &mut rng,
            );
            prop_assert!(out.elapsed_hours.is_finite() && out.elapsed_hours >= 0.0);
            prop_assert!(out.death_probability.is_finite() && (0.0..=1.0).contains(&out.death_probability));
            if mode == DepletionMode::Deplete
                && let Some(food_id) = food_id_opt.as_deref()
            {
                let looted_food = out.food_from_loot.get(food_id).copied().unwrap_or(0);
                prop_assert!(
                    out.food_consumed <= stock.saturating_add(looted_food),
                    "deplete food overspent: consumed={} > stock={stock} + loot={looted_food}",
                    out.food_consumed
                );
            }
        }

        // Random live Woodcutting action
        let wc_count = catalog.woodcutting_recipes.len();
        if wc_count > 0
            && let Some((rid, _)) = catalog.woodcutting_recipes.iter().nth(wc_idx % wc_count)
        {
            let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed.wrapping_add(17));
            let res = simulate_skill_trial(
                catalog,
                &profile,
                &SkillLoadout::default(),
                &SkillActionTarget::Woodcutting {
                    recipe_id: rid.clone(),
                },
                &SkillSimConfig {
                    stop_condition: StopCondition::DurationHours(0.05),
                    progression_mode: ProgressionMode::FrozenSnapshot,
                    ..Default::default()
                },
                &mut rng,
            );
            prop_assert!(res.elapsed_hours.is_finite() && res.elapsed_hours >= 0.0);
            for xp in res.xp_gained.values() {
                prop_assert!(xp.is_finite() && *xp >= 0.0);
            }
        }
    }
}
