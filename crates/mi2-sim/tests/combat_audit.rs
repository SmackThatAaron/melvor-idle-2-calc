use std::collections::BTreeMap;
use std::sync::Arc;

use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout,
};
use mi2_data::{
    Attack, AttackChance, CombatStatsBlock, ComponentModifier, ComponentRef, CurrencyQty, Enemy,
    FoodCapability, GameCatalog, Item, ItemCapabilities, ModifierBundle, Prayer, StatKey,
    TypedData,
};
use mi2_sim::combat::{
    CombatSimConfig, CombatStopCondition, CombatTarget, build_encounter_summary,
    simulate_combat_trial_with_config,
};
use mi2_sim::planner::combat::{CombatBlockRequest, plan_combat_block};
use mi2_sim::runner::{CombatLabRequest, SimJobToken, SimRunner};
use mi2_sim::stats::{AutoEatConfig, AutoEatState, TICKS_PER_SECOND};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

fn fixed_hit_catalog(damage: i64) -> GameCatalog {
    let mut catalog = GameCatalog::default();
    catalog.attacks.insert(
        "test:FixedHit".into(),
        Attack {
            id: "test:FixedHit".into(),
            display_name: "Fixed Hit".into(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{ "Character": "Attacker", "Formula": {
                    "Type": "MelvorBase:Fixed", "Data": { "Damage": damage }
                } }]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![],
            on_hit_effects: vec![],
        },
    );
    catalog.enemies.insert(
        "test:Attacker".into(),
        Enemy {
            id: "test:Attacker".into(),
            display_name: "Attacker".into(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 200)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 1000.0)]),
                ..Default::default()
            },
            damage_type: None,
            element: None,
            stances: vec![],
            drops: Default::default(),
            attacks: vec![AttackChance {
                attack_id: "test:FixedHit".into(),
                chance: 1.0,
            }],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    catalog.items.insert(
        "test:Food".into(),
        Item {
            id: "test:Food".into(),
            display_name: "Food".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 25,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );
    catalog
}

#[test]
fn combat_lab_separates_available_food_from_hit_risk() {
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hitpoints", 20, 0.0);
    let runner = SimRunner::new(Arc::new(fixed_hit_catalog(26)), profile.clone());
    let mut food = ConsumableSlotConfig::new("test:Food", DepletionMode::Deplete);
    food.quantity_override = Some(2);
    let request = CombatLabRequest {
        profile: profile.clone(),
        target: CombatTarget::Enemy("test:Attacker".into()),
        loadout_override: Some(SkillLoadout {
            food: Some(food.clone()),
            ..Default::default()
        }),
        duration_hours: 0.05,
        trials: 8,
        ..Default::default()
    };
    let token = SimJobToken::new();
    let depleted = runner.run_combat_lab(&request, &token).unwrap();
    let summary = depleted.encounter_summary.unwrap();
    assert_eq!(summary.enemy_worst_case_hit, 26);
    assert_eq!(summary.auto_eat_safe_max_hit, 50.0);
    assert!(!depleted.lethal_oneshot_warning);
    assert_eq!(depleted.death_probability, 1.0);
    assert_eq!(depleted.food_exhaustion_death_rate, 1.0);
    assert_eq!(depleted.window.hit_death_trials, 0);
    assert_eq!(depleted.window.food_starting_quantity, Some(2));
    assert_eq!(depleted.window.average_food_consumed, 2.0);
    assert_eq!(depleted.window.food_depleted_trials, 8);
    assert!(depleted.window.average_death_hours.unwrap() < request.duration_hours);

    let mut reserve_request = request.clone();
    reserve_request.trials = 32;
    let reserve = runner.run_combat_lab(&reserve_request, &token).unwrap();
    assert_eq!(reserve.window.food_budget_trials, 32);
    assert_eq!(reserve.death_probability, 1.0);
    let budget = reserve.window.food_stock_p95.unwrap();
    assert!(budget > 2);
    let mean = reserve.window.food_full_window_mean.unwrap();
    assert!(mean > reserve.window.average_food_consumed);
    assert!(budget as f64 > mean);
    reserve_request
        .loadout_override
        .as_mut()
        .unwrap()
        .food
        .as_mut()
        .unwrap()
        .quantity_override = Some(budget);
    let recheck = runner.run_combat_lab(&reserve_request, &token).unwrap();
    assert!(recheck.window.food_depleted_trials <= 1);
    assert!(
        runner.cache().is_empty(),
        "finite-window trials must not resample stationary encounters"
    );

    for (stock, expected_deaths) in [(None, 1.0), (Some(250), 0.0)] {
        food.quantity_override = stock;
        let mut variant = request.clone();
        variant.loadout_override.as_mut().unwrap().food = stock.map(|_| food.clone());
        let report = runner.run_combat_lab(&variant, &token).unwrap();
        assert_eq!(report.death_probability, expected_deaths);
        assert_eq!(report.food_exhaustion_death_rate, 0.0);
        assert!(!report.lethal_oneshot_warning);
    }

    let full_hp = SimRunner::new(Arc::new(fixed_hit_catalog(200)), profile);
    let report = full_hp.run_combat_lab(&request, &token).unwrap();
    assert!(report.lethal_oneshot_warning);
    assert_eq!(report.window.hit_death_trials, 8);
    assert_eq!(report.food_exhaustion_death_rate, 0.0);
}

#[test]
fn hit_above_the_threshold_after_the_last_food_is_a_depletion_death() {
    let config = AutoEatConfig {
        max_hp: 100.0,
        threshold_fraction: 0.25,
        limit_fraction: 1.0,
        efficiency: 1.0,
        food_healing: 20.0,
        food_preservation_chance: 0.0,
        infinite_food: false,
    };
    let dry = AutoEatState::new(26.0, 0).apply_damage(26.0, &config);
    assert!(!dry.survived && dry.food_exhausted && !dry.lethal_oneshot);
    let stocked = AutoEatState::new(26.0, 5).apply_damage(26.0, &config);
    assert!(!stocked.survived && !stocked.food_exhausted && stocked.lethal_oneshot);
}

#[test]
fn combat_food_bonuses_apply_once_and_expire_at_depletion() {
    let mut catalog = fixed_hit_catalog(40);
    let enemy_id = "test:Attacker";
    catalog
        .enemies
        .get_mut(enemy_id)
        .unwrap()
        .stats
        .power_ratings = BTreeMap::from([("MelvorBase:Normal".into(), 1000.0)]);
    let food = catalog
        .items
        .get_mut("test:Food")
        .unwrap()
        .capabilities
        .food
        .as_mut()
        .unwrap();
    food.bonuses_component = Some(ComponentRef {
        entity: "MelvorBase:Combat".into(),
        component: "Food".into(),
    });
    food.bonuses = Some(ModifierBundle {
        component: [
            ("FlatProtectionRating", 15.0),
            ("PercentEvasionRating", 0.15),
        ]
        .into_iter()
        .map(|(name, value)| ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:Character".into(),
                name: name.into(),
            },
            value,
            local_context: Some(
                json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}}),
            ),
            from_context: None,
            condition: None,
            scaling: None,
        })
        .collect(),
        ..Default::default()
    });

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hitpoints", 20, 0.0);
    let loadout_with_stock = |stock| {
        let mut food = ConsumableSlotConfig::new("test:Food", DepletionMode::Deplete);
        food.quantity_override = Some(stock);
        SkillLoadout {
            food: Some(food),
            ..Default::default()
        }
    };
    let snapshot = |stock| {
        build_encounter_summary(
            &catalog,
            &profile,
            &loadout_with_stock(stock),
            enemy_id,
            None,
            false,
        )
        .unwrap()
        .player_snapshot
    };
    let dry = snapshot(0);
    let stocked = snapshot(1);
    assert_eq!(stocked, snapshot(500));
    assert_eq!(
        stocked.protection_ratings["MelvorBase:Normal"]
            - dry.protection_ratings["MelvorBase:Normal"],
        15
    );
    assert!(stocked.evasion_ratings.values().sum::<i64>() > dry.evasion_ratings.values().sum());

    let loadout = loadout_with_stock(1);
    let cfg = CombatSimConfig::default();
    let target = CombatTarget::Enemy(enemy_id.into());
    let run = |ticks| {
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
        simulate_combat_trial_with_config(
            &catalog,
            &profile,
            &loadout,
            &target,
            CombatStopCondition::DurationHours(ticks as f64 / (TICKS_PER_SECOND * 3600.0)),
            None,
            &cfg,
            &mut rng,
        )
    };
    // Find the first tick on which the single serving is consumed.
    let mut low = 1;
    let mut high = 5_000;
    assert_eq!(run(high).food_consumed, 1);
    while low < high {
        let mid = low + (high - low) / 2;
        if run(mid).food_consumed == 0 {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    let depleted = run(low);
    assert_eq!(depleted.food_consumed, 1);
    assert!(depleted.food_exhausted);
    assert_eq!(depleted.encounter_summary.unwrap().player_snapshot, dry);
    assert_eq!(
        depleted
            .final_stats
            .component_value("MelvorBase:Character", "FlatProtectionRating"),
        0.0,
    );
}

fn guarded_fight() -> (GameCatalog, PlayerProfile, CombatBlockRequest) {
    let mut catalog = fixed_hit_catalog(26);
    catalog
        .enemies
        .get_mut("test:Attacker")
        .unwrap()
        .levels
        .insert("MelvorBase:Hitpoints".into(), 8);
    let prayer_id = "test:Guard";
    catalog.prayers.insert(
        prayer_id.into(),
        Prayer {
            id: prayer_id.into(),
            display_name: "Guard".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:CombatPrayer".into(),
            bonuses: None,
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 2,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:CharacterAttacked".into(),
                data: json!({"Character": {"Entity": "MelvorBase:Combat", "Component": "Enemy"}}),
            }),
            unlock_requirements: vec![],
        },
    );
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hitpoints", 20, 0.0);
    profile.afk_schedule = AfkSchedule::Repeating(vec![0.1, 2.0]);
    profile.offline_cap_hours = Some(0.05);
    profile.owned_pool.set_consumable_quantity("test:Food", 2);
    profile
        .owned_pool
        .set_currency("MelvorBase:PrayerPoints", 7);
    let req = CombatBlockRequest {
        target: CombatTarget::Enemy("test:Attacker".into()),
        loadout_override: Some(SkillLoadout {
            food: Some(ConsumableSlotConfig::new(
                "test:Food",
                DepletionMode::Deplete,
            )),
            prayers: BTreeMap::from([("MelvorBase:CombatSlot1".into(), prayer_id.into())]),
            ..Default::default()
        }),
        trials: 32,
        include_owned_alternatives: false,
        ..Default::default()
    };
    (catalog, profile, req)
}

#[test]
fn repeated_fights_share_stats_without_sharing_prayer_buffers() {
    use mi2_sim::combat::tick::CombatSessionState;
    let (catalog, profile, request) = guarded_fight();
    let cfg = CombatSimConfig::default();
    let loadout = request.loadout_override.unwrap();
    let mut session = CombatSessionState::new(&catalog, &profile, &loadout, 200, &cfg);
    let enemy = &catalog.enemies["test:Attacker"];
    let snapshot = |session: &mut CombatSessionState| {
        session.get_or_build_snapshot(&catalog, enemy, "MelvorBase:Stab", None, false, &cfg)
    };
    let mut first = snapshot(&mut session);
    assert_eq!(first.player_prayers.len(), 1);
    first.player_prayers[0].active = false;
    first.player_prayers[0].buffered = true;
    let second = snapshot(&mut session);
    assert!(std::ptr::eq(
        &first.player_aggregated_stats,
        &second.player_aggregated_stats
    ));
    assert!(second.player_prayers[0].active);
    assert!(!second.player_prayers[0].buffered);

    assert!(session.award_skill_xp("MelvorBase:Attack", 1_000., &cfg));
    let trained = snapshot(&mut session);
    assert!(!std::ptr::eq(
        &second.player_aggregated_stats,
        &trained.player_aggregated_stats
    ));
    assert!(
        trained.player_base_levels["MelvorBase:Attack"]
            > second.player_base_levels["MelvorBase:Attack"]
    );
    session.mask.active_prayer_slots.clear();
    session.invalidate_snapshots();
    assert!(snapshot(&mut session).player_prayers.is_empty());
}

#[test]
fn combat_block_validates_food_and_prayer_together_from_the_configured_window() {
    let (catalog, profile, req) = guarded_fight();
    let run = |workers| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(workers)
            .build()
            .unwrap()
            .install(|| plan_combat_block(&catalog, &profile, &req, &SimJobToken::new()).unwrap())
    };
    let plan = run(1);
    assert_eq!(plan, run(4));
    assert_eq!(plan.duration_hours, 0.05);
    let candidate = &plan.candidates[0];
    assert!(candidate.feasible);
    assert_eq!(candidate.validation.coverage, 1.0);
    assert_eq!(candidate.validation.trials, 32);
    assert!(candidate.validation.average_items_consumed["test:Food"] > 2.0);
    assert!(candidate.validation.average_prayer_points > 7.0);
    assert_eq!(
        candidate.additional_stock.items["test:Food"],
        candidate.recommended_stock.items["test:Food"] - 2
    );
    assert_eq!(
        candidate.additional_stock.prayer_points,
        candidate.recommended_stock.prayer_points - 7
    );

    let cancelled = SimJobToken::new();
    cancelled.cancel();
    assert!(matches!(
        plan_combat_block(&catalog, &profile, &req, &cancelled),
        Err(mi2_sim::runner::SimError::Cancelled)
    ));
}

#[test]
fn stationary_probe_discards_a_fight_that_cannot_finish_within_its_budget() {
    use mi2_sim::combat::{CombatStopReason, MicroBracketCache};
    let catalog = fixed_hit_catalog(1);
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hitpoints", 20, 0.0);
    let loadout = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "test:Food",
            DepletionMode::Infinite,
        )),
        ..Default::default()
    };
    let cache = MicroBracketCache::default();
    let cfg = CombatSimConfig {
        max_duration_hours: 0.01,
        ..Default::default()
    };
    let out = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("test:Attacker".into()),
        CombatStopCondition::Kills(1),
        Some(&cache),
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(100),
    );
    assert_eq!(out.stop_reason, CombatStopReason::MaxDurationSafetyCap);
    assert_eq!(out.kills, 0);
    assert_eq!(out.direct_simulated_encounters, 1);
    assert!(cache.is_empty());
}

#[test]
fn cached_encounters_roll_rare_loot_independently_of_the_fight_pool() {
    use mi2_data::{DropTable, WeightedItemDrop};
    use mi2_sim::combat::MicroBracketCache;
    use mi2_sim::skills::ProgressionMode;
    let mut catalog = fixed_hit_catalog(1);
    let enemy = catalog.enemies.get_mut("test:Attacker").unwrap();
    enemy.levels.insert("MelvorBase:Hitpoints".into(), 1);
    enemy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 300_000.0);
    enemy.drops.item_tables.push(DropTable {
        chance: 0.01,
        table: vec![WeightedItemDrop {
            item_id: "test:Rare".into(),
            min_quantity: 1,
            max_quantity: 1,
            weight: 1.,
        }],
    });
    let mut profile = PlayerProfile::default();
    for skill in ["Attack", "Strength", "Defence", "Hitpoints"] {
        profile.set_skill_progress(format!("MelvorBase:{skill}"), 80, 0.);
    }
    let loadout = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "test:Food",
            DepletionMode::Infinite,
        )),
        ..Default::default()
    };
    let cache = MicroBracketCache::with_sample_count(8);
    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        max_duration_hours: 100.,
        ..Default::default()
    };
    let token = SimJobToken::new();
    let cancelled = CombatSimConfig {
        cancel_token: Some(token.clone()),
        ..cfg.clone()
    };
    assert_eq!(
        serde_json::to_value(&cfg).unwrap(),
        serde_json::to_value(&cancelled).unwrap()
    );
    token.cancel();
    let interrupted = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("test:Attacker".into()),
        CombatStopCondition::Kills(5000),
        Some(&cache),
        &cancelled,
        &mut Xoshiro256PlusPlus::seed_from_u64(100),
    );
    assert_eq!(
        interrupted.stop_reason,
        mi2_sim::combat::CombatStopReason::Cancelled
    );
    assert_eq!((interrupted.elapsed_ticks, interrupted.kills), (0, 0));
    assert!(cache.is_empty());
    // A new job with the same inputs can still build a full encounter pool.
    let out = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("test:Attacker".into()),
        CombatStopCondition::Kills(5_000),
        Some(&cache),
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(100),
    );
    assert_eq!(out.cache_bootstrapped_encounters, 5_000);
    let count = out.items_looted.get("test:Rare").copied().unwrap_or(0);
    assert!(
        (10..100).contains(&count),
        "expected about 50 rare drops, got {count}"
    );
}

#[test]
fn combat_block_with_incompatible_style_is_not_a_feasible_zero_kill_route() {
    use mi2_data::CombatPassive;
    let mut catalog = fixed_hit_catalog(0);
    let immunity = "test:MeleeImmunity";
    catalog.combat_passives.insert(
        immunity.into(),
        CombatPassive {
            id: immunity.into(),
            display_name: "Melee immunity".into(),
            modifiers: ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Target".into(),
                        name: "ImmunityFrom".into(),
                    },
                    value: 1.0,
                    local_context: Some(json!({
                        "Component": {"Entity": "MelvorBase:Combat", "Component": "Enemy"},
                        "CombatStyle": "MelvorBase:Melee"
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            },
        },
    );
    catalog
        .enemies
        .get_mut("test:Attacker")
        .unwrap()
        .passives
        .push(immunity.into());
    let profile = PlayerProfile::default();
    let req = CombatBlockRequest {
        target: CombatTarget::Enemy("test:Attacker".into()),
        duration_hours: Some(0.01),
        trials: 20,
        include_owned_alternatives: false,
        ..Default::default()
    };
    let plan = plan_combat_block(&catalog, &profile, &req, &SimJobToken::new()).unwrap();
    let candidate = &plan.candidates[0];
    assert_eq!(candidate.validation.coverage, 1.0);
    assert_eq!(candidate.validation.average_kills, 0.0);
    assert!(!candidate.feasible);
    assert!(
        candidate
            .actionable_reasons
            .iter()
            .any(|reason| reason.contains("cannot land direct hits on Attacker (Melee)"))
    );
    assert!(
        candidate
            .actionable_reasons
            .iter()
            .any(|reason| reason.contains("No validation block finished a kill"))
    );
}

#[test]
fn combat_block_compares_owned_light_and_budgets_lantern_charges() {
    use mi2_data::{CombatArea, EquipmentCapability, EquipmentSlot};
    let mut catalog = fixed_hit_catalog(1);
    catalog
        .enemies
        .get_mut("test:Attacker")
        .unwrap()
        .levels
        .insert("MelvorBase:Hitpoints".into(), 2);
    let area = "test:DarkArea";
    catalog.combat_areas.insert(
        area.into(),
        CombatArea {
            id: area.into(),
            display_name: "Dark Area".into(),
            icon: String::new(),
            category: "MelvorBase:DarkAreas".into(),
            difficulty: None,
            darkness: 20,
            enemies: vec!["test:Attacker".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    let slot_id = "MelvorBase:Offhand";
    catalog.equipment_slots.insert(
        slot_id.into(),
        EquipmentSlot {
            id: slot_id.into(),
            display_name: "Offhand".into(),
            fits_type: slot_id.into(),
            unlock_requirements: vec![],
        },
    );
    let item_id = "test:LitLantern";
    let mut item = catalog.items["test:Food"].clone();
    item.id = item_id.into();
    item.display_name = "Lit Lantern".into();
    item.capabilities = ItemCapabilities {
        equipment: Some(EquipmentCapability {
            equipment_type: slot_id.into(),
            occupies_slots: vec![],
            requirements: vec![],
            stats: Default::default(),
            bonuses: Some(ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Character".into(),
                        name: "FlatLight".into(),
                    },
                    value: 20.0,
                    local_context: Some(json!({
                        "Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}
                    })),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            }),
            can_equip_quantity: true,
            attacks: vec![],
            ammo_type: None,
            consumes_on: vec![TypedData {
                kind: "MelvorBase:CharacterDefended".into(),
                data: json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}, "WasHit": true}),
            }],
        }),
        ..Default::default()
    };
    catalog.items.insert(item_id.into(), item);
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Attack", 60);
    profile.set_skill_level("MelvorBase:Strength", 60);
    profile.set_skill_level("MelvorBase:Hitpoints", 80);
    profile.owned_pool.set_consumable_quantity(item_id, 1);
    profile.afk_schedule = AfkSchedule::Repeating(vec![1.0]);
    profile.offline_cap_hours = Some(0.02);
    let req = CombatBlockRequest {
        target: CombatTarget::EnemyInArea {
            enemy_id: "test:Attacker".into(),
            area_id: area.into(),
        },
        trials: 20,
        ..Default::default()
    };
    let plan = plan_combat_block(&catalog, &profile, &req, &SimJobToken::new()).unwrap();
    assert_eq!(plan.duration_hours, 0.02);
    let current = &plan.candidates[0];
    let lantern = plan
        .candidates
        .iter()
        .find(|candidate| {
            candidate
                .loadout
                .equipment
                .get(slot_id)
                .is_some_and(|id| id == item_id)
        })
        .unwrap();
    assert!(
        current
            .actionable_reasons
            .iter()
            .any(|reason| reason.contains("costing 100% of accuracy"))
    );
    assert!(lantern.validation.average_kills > current.validation.average_kills);
    assert!(lantern.feasible);
    assert!(lantern.recommended_stock.items[item_id] > 1);
    assert_eq!(
        lantern.additional_stock.items[item_id],
        lantern.recommended_stock.items[item_id] - 1
    );
    assert!(
        !lantern
            .actionable_reasons
            .iter()
            .any(|reason| reason.starts_with("Remaining darkness"))
    );
}

#[test]
fn combat_block_reserves_one_discounted_prayer_charge() {
    let mut catalog = fixed_hit_catalog(1);
    catalog.prayers.insert(
        "test:Guard".into(),
        Prayer {
            id: "test:Guard".into(),
            display_name: "Guard".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:CombatPrayer".into(),
            bonuses: Some(ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Prayer".into(),
                        name: "FlatPrayerCost".into(),
                    },
                    value: -3.0,
                    local_context: Some(json!({"Prayer": "test:Guard"})),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            }),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 9,
            },
            consumes_on: None,
            unlock_requirements: vec![],
        },
    );
    let mut profile = PlayerProfile::default();
    profile
        .owned_pool
        .set_currency("MelvorBase:PrayerPoints", 6);
    let req = CombatBlockRequest {
        target: CombatTarget::Enemy("test:Attacker".into()),
        duration_hours: Some(1.0 / 3600.0),
        loadout_override: Some(SkillLoadout {
            prayers: BTreeMap::from([("MelvorBase:CombatSlot1".into(), "test:Guard".into())]),
            ..Default::default()
        }),
        trials: 20,
        include_owned_alternatives: false,
        ..Default::default()
    };
    let plan = plan_combat_block(&catalog, &profile, &req, &SimJobToken::new()).unwrap();
    let candidate = &plan.candidates[0];
    assert_eq!(candidate.validation.average_prayer_points, 0.0);
    assert_eq!(candidate.recommended_stock.prayer_points, 6);
    assert_eq!(candidate.additional_stock.prayer_points, 0);
}

#[test]
fn combat_block_skips_lethal_enemies_in_zero_count_waves() {
    use mi2_data::{Dungeon, DungeonWave, DungeonWaveEnemy};
    let mut catalog = fixed_hit_catalog(10000);
    let mut easy = catalog.enemies["test:Attacker"].clone();
    easy.id = "test:Easy".into();
    easy.attacks.clear();
    easy.levels.insert("MelvorBase:Hitpoints".into(), 1);
    catalog.enemies.insert(easy.id.clone(), easy);
    let wave = |id: &str, count| DungeonWave {
        enemies: vec![DungeonWaveEnemy {
            enemy_id: id.into(),
            weight: 1.0,
        }],
        count,
    };
    catalog.dungeons.insert(
        "test:Crypt".into(),
        Dungeon {
            id: "test:Crypt".into(),
            display_name: "Crypt".into(),
            icon: String::new(),
            category: "MelvorBase:Dungeons".into(),
            difficulty: None,
            darkness: 0,
            waves: vec![wave("test:Easy", 1), wave("test:Attacker", 0)],
            rewards: Default::default(),
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut profile = PlayerProfile::default();
    for skill in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Hitpoints",
    ] {
        profile.set_skill_level(skill, 80);
    }
    let req = CombatBlockRequest {
        target: CombatTarget::Dungeon("test:Crypt".into()),
        duration_hours: Some(0.02),
        trials: 20,
        include_owned_alternatives: false,
        ..Default::default()
    };
    let plan = plan_combat_block(&catalog, &profile, &req, &SimJobToken::new()).unwrap();
    let candidate = &plan.candidates[0];
    assert!(candidate.validation.average_clears > 0.0);
    assert_eq!(candidate.validation.covered, 20);
    assert!(!candidate.validation.lethal_hit_warning);
    assert!(candidate.feasible);
}

#[test]
fn timeline_separates_dying_on_two_food_from_a_dangerous_hit_with_full_stock() {
    use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget};
    for damage in [26, 250] {
        let mut c = fixed_hit_catalog(damage);
        c.enemies
            .get_mut("test:Attacker")
            .unwrap()
            .levels
            .insert("MelvorBase:Hitpoints".into(), 8);
        c.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&c);
        let mut p = PlayerProfile::default();
        p.set_skill_progress("MelvorBase:Hitpoints", 20, 0.);
        p.owned_pool.set_consumable_quantity("test:Food", 2);
        p.skill_loadouts.insert(
            "MelvorBase:Combat".into(),
            SkillLoadout {
                food: Some(ConsumableSlotConfig::new(
                    "test:Food",
                    DepletionMode::Deplete,
                )),
                ..Default::default()
            },
        );
        let runner = SimRunner::new(Arc::new(c), p.clone());
        let mut req = ChainRequest::new(
            p,
            ChainTarget::Combat(CombatTarget::Enemy("test:Attacker".into())),
        );
        req.mode = CalcMode::AfkSchedule;
        req.fund_gp = true;
        let report = runner
            .optimize_afk_schedule(
                &req,
                &AfkSchedule::Repeating(vec![0.05]),
                &SimJobToken::new(),
            )
            .unwrap();
        let block = &report.blocks[0];
        let supply = block.supplies.as_ref().unwrap();
        assert!(block.death_probability > 0.0);
        if damage == 26 {
            assert_eq!(supply.available["test:Food"], 2);
            assert!(supply.recommended["test:Food"] > 2);
            assert!(!supply.lethal_hit && supply.meets_target, "{supply:?}");
            assert!(supply.covered * 100 >= 95 * supply.trials);
            assert_eq!(supply.deaths, 0);
        } else {
            assert!(supply.lethal_hit && !supply.meets_target, "{supply:?}");
            assert!(!supply.warnings.is_empty());
        }
    }
}

#[test]
fn auto_eat_requires_the_whole_batch_before_preservation() {
    let cfg = AutoEatConfig {
        max_hp: 100.0,
        threshold_fraction: 0.5,
        limit_fraction: 1.0,
        efficiency: 1.0,
        food_healing: 10.0,
        food_preservation_chance: 1.0,
        infinite_food: false,
    };
    let mut short = AutoEatState::new(100.0, 1);
    let hit = short.apply_damage(70.0, &cfg);
    assert_eq!(
        (hit.hp_after, hit.food_eaten, hit.food_required),
        (40.0, 1, 7)
    );
    assert_eq!((short.food_remaining, short.total_food_consumed), (1, 0));
    let mut high_hit = short.clone();
    let died = short.apply_damage(40., &cfg);
    assert!(!died.survived && died.food_exhausted && !died.lethal_oneshot);
    assert!(high_hit.apply_damage(100., &cfg).lethal_oneshot);

    let mut full = AutoEatState::new(100.0, 12);
    full.apply_damage_with_roll(50.0, &cfg, |_| false);
    full.apply_damage_with_roll(70.0, &cfg, |_| true);
    full.apply_damage_with_roll(60.0, &cfg, |_| false);
    assert_eq!((full.food_required, full.total_food_consumed), (12, 11));
    assert_eq!(full.current_hp, 100.0);
}

#[test]
fn combat_block_funds_preserved_heals_without_charging_food() {
    let mut catalog = fixed_hit_catalog(26);
    catalog
        .enemies
        .get_mut("test:Attacker")
        .unwrap()
        .levels
        .insert("MelvorBase:Hitpoints".into(), 8);
    let food = catalog
        .items
        .get_mut("test:Food")
        .unwrap()
        .capabilities
        .food
        .as_mut()
        .unwrap();
    food.bonuses_component = Some(ComponentRef {
        entity: "MelvorBase:Combat".into(),
        component: "Food".into(),
    });
    food.bonuses = Some(ModifierBundle {
        component: vec![ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:CombatFood".into(),
                name: "FoodPreservationChance".into(),
            },
            value: 1.0,
            local_context: None,
            from_context: None,
            condition: None,
            scaling: None,
        }],
        ..Default::default()
    });
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hitpoints", 20, 0.0);
    profile.afk_schedule = AfkSchedule::Repeating(vec![0.05]);
    profile.owned_pool.set_consumable_quantity("test:Food", 1);
    let req = CombatBlockRequest {
        target: CombatTarget::Enemy("test:Attacker".into()),
        loadout_override: Some(SkillLoadout {
            food: Some(ConsumableSlotConfig::new(
                "test:Food",
                DepletionMode::Deplete,
            )),
            ..Default::default()
        }),
        trials: 8,
        include_owned_alternatives: false,
        ..Default::default()
    };
    let plan = plan_combat_block(&catalog, &profile, &req, &SimJobToken::new()).unwrap();
    let candidate = &plan.candidates[0];
    assert!(candidate.feasible, "{candidate:?}");
    assert_eq!(
        candidate
            .validation
            .average_items_consumed
            .get("test:Food")
            .copied()
            .unwrap_or_default(),
        0.0
    );
    assert!(candidate.recommended_stock.items["test:Food"] > 1);

    // A preserved batch can require several servings even though no food
    // ever leaves the bank. The Lab reports actual mean consumption.
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let lab = runner
        .run_combat_lab(
            &CombatLabRequest {
                profile,
                target: req.target,
                loadout_override: req.loadout_override,
                duration_hours: 0.05,
                trials: 32,
                ..Default::default()
            },
            &SimJobToken::new(),
        )
        .unwrap();
    assert!(
        lab.window.food_stock_p95.is_some_and(|q| q > 1),
        "{:?}, lethal {}, deaths {}",
        lab.window,
        lab.lethal_oneshot_warning,
        lab.death_probability
    );
    assert_eq!(lab.window.food_full_window_mean, Some(0.));
    assert_eq!(lab.window.hit_death_trials, 0);
    assert_eq!(lab.food_exhaustion_death_rate, 1.);
}

fn one_enemy_master(catalog: &mut GameCatalog) {
    use mi2_data::{CombatArea, SlayerMaster};
    let fee = CurrencyQty {
        currency_id: "test:Coins".into(),
        quantity: 1,
    };
    catalog.combat_areas.insert(
        "test:Area".into(),
        CombatArea {
            id: "test:Area".into(),
            display_name: "Cave".into(),
            icon: String::new(),
            category: "MelvorBase:CombatAreas".into(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["test:Attacker".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.slayer_masters.insert(
        "test:Master".into(),
        SlayerMaster {
            id: "test:Master".into(),
            display_name: "Master".into(),
            icon: String::new(),
            areas: vec!["test:Area".into()],
            unlock_requirements: vec![],
            base_task_length: 10,
            block_slots: vec![],
            reroll_cost: fee.clone(),
            block_cost: fee,
            reward_currency: "test:Coins".into(),
        },
    );
}

#[test]
fn slayer_timeline_uses_the_enemy_kit_and_never_refills_it_at_check_in() {
    use mi2_sim::chain::ChainTarget;
    use mi2_sim::schedule::{ScheduleStepCandidate, evaluate_afk_schedule_plan};
    let mut catalog = fixed_hit_catalog(26);
    one_enemy_master(&mut catalog);
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hitpoints", 20, 0.);
    let mut food = ConsumableSlotConfig::new("test:Food", DepletionMode::Deplete);
    food.quantity_override = Some(2);
    profile.slayer_preferences.enemy_loadouts.insert(
        "test:Attacker".into(),
        SkillLoadout {
            food: Some(food),
            ..Default::default()
        },
    );
    let step = ScheduleStepCandidate {
        node_path_key: "task".into(),
        item_id: "test:Coins".into(),
        activity_label: "Slayer".into(),
        target: ChainTarget::Combat(CombatTarget::SlayerMaster("test:Master".into())),
        loadout: SkillLoadout::default(),
        is_input_bounded: true,
    };
    let report = evaluate_afk_schedule_plan(
        &catalog,
        &profile,
        &AfkSchedule::Repeating(vec![0.05, 0.05]),
        &[step.clone(), step],
        None,
        8,
        123,
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    for (index, block) in report.blocks.iter().enumerate() {
        let row = block
            .stock_requirements
            .iter()
            .find(|r| r.item_id == "test:Food")
            .expect("enemy food");
        assert!(!row.assumed_supply);
        assert_eq!(row.kind, "Food");
        assert_eq!(
            row.available_at_block_start,
            if index == 0 { 2. } else { 0. }
        );
        assert!(row.mean_consumed > 2. && row.has_p90_shortfall);
        assert_eq!(block.death_probability, 1.);
    }
    assert!(report.blocks[0].active_hours_used > report.blocks[1].active_hours_used);
}

fn defensive_food_catalog(damage: i64, dmg_taken_delta: f64, skill_entity: &str) -> GameCatalog {
    let mut catalog = fixed_hit_catalog(damage);
    let food = catalog
        .items
        .get_mut("test:Food")
        .unwrap()
        .capabilities
        .food
        .as_mut()
        .unwrap();
    food.bonuses_component = Some(ComponentRef {
        entity: skill_entity.into(),
        component: "Food".into(),
    });
    food.bonuses = Some(ModifierBundle {
        component: vec![ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:Character".into(),
                name: "PercentDamageTaken".into(),
            },
            value: dmg_taken_delta,
            local_context: Some(
                json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}}),
            ),
            from_context: None,
            condition: None,
            scaling: None,
        }],
        ..Default::default()
    });
    catalog
}

#[test]
fn defensive_combat_food_depletion_attributes_shortage_and_preserves_p95_budget() {
    use mi2_sim::chain::ChainTarget;
    use mi2_sim::schedule::{ScheduleStepCandidate, evaluate_afk_schedule_plan};

    let catalog = defensive_food_catalog(210, -0.85, "MelvorBase:Combat");
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hitpoints", 20, 0.0);
    let target = CombatTarget::Enemy("test:Attacker".into());
    let cfg = CombatSimConfig::default();

    let loadout_for = |stock: u64| {
        let mut food = ConsumableSlotConfig::new("test:Food", DepletionMode::Deplete);
        food.quantity_override = Some(stock);
        SkillLoadout {
            food: Some(food),
            ..Default::default()
        }
    };

    let run_lab = |stock: u64| {
        let runner = SimRunner::new(Arc::new(catalog.clone()), profile.clone());
        runner
            .run_combat_lab(
                &CombatLabRequest {
                    profile: profile.clone(),
                    target: target.clone(),
                    loadout_override: Some(loadout_for(stock)),
                    duration_hours: 0.05,
                    trials: 32,
                    ..Default::default()
                },
                &SimJobToken::new(),
            )
            .unwrap()
    };

    let eval_schedule = |stock: u64| {
        let step = ScheduleStepCandidate {
            node_path_key: "combat".into(),
            item_id: "test:Attacker".into(),
            activity_label: "Attacker".into(),
            target: ChainTarget::Combat(target.clone()),
            loadout: loadout_for(stock),
            is_input_bounded: true,
        };
        evaluate_afk_schedule_plan(
            &catalog,
            &profile,
            &AfkSchedule::Repeating(vec![0.05]),
            &[step],
            None,
            16,
            42,
            None,
            &SimJobToken::new(),
        )
        .unwrap()
    };

    // 1. Low stock (2 servings): safe while stocked (31 <= 50), loses -85% DR when food runs out.
    let low_trial = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout_for(2),
        &target,
        CombatStopCondition::DurationHours(0.05),
        None,
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(42),
    );
    assert_eq!(low_trial.deaths, 1);
    assert_eq!(low_trial.food_exhaustion_deaths, 1);
    assert_eq!(low_trial.lethal_oneshot_deaths, 0);
    assert!(low_trial.food_exhausted);
    assert!(low_trial.lethal_oneshot_warning);
    assert!(!low_trial.inherent_lethal_oneshot_warning);

    let low_lab = run_lab(2);
    let low_summary = low_lab.encounter_summary.as_ref().unwrap();
    assert_eq!(low_summary.enemy_worst_case_hit, 31);
    assert_eq!(low_summary.auto_eat_safe_max_hit, 50.0);
    assert!(!low_summary.lethal_oneshot_warning);
    assert!(!low_lab.lethal_oneshot_warning);
    assert_eq!(low_lab.death_probability, 1.0);
    assert_eq!(low_lab.food_exhaustion_death_rate, 1.0);
    assert_eq!(low_lab.window.hit_death_trials, 0);
    assert_eq!(low_lab.window.food_starting_quantity, Some(2));
    assert_eq!(low_lab.window.average_food_consumed, 2.0);
    assert_eq!(low_lab.window.food_depleted_trials, 32);
    assert_eq!(low_lab.window.food_budget_trials, 32);
    let budget = low_lab
        .window
        .food_stock_p95
        .expect("defensive food shortage must still report food_stock_p95");
    assert!(budget > 2);
    let mean = low_lab.window.food_full_window_mean.unwrap();
    assert!(mean > 2.0 && budget as f64 > mean);

    let recheck = run_lab(budget);
    assert!(!recheck.lethal_oneshot_warning);
    assert_eq!(recheck.window.hit_death_trials, 0);
    assert!(recheck.window.food_depleted_trials <= 1);

    let low_sched = eval_schedule(2);
    let low_block = &low_sched.blocks[0];
    assert_eq!(low_block.death_probability, 1.0);
    assert!(low_block.lethal_hit);
    assert_eq!(
        low_block.stall_reason.as_deref(),
        Some("Food exhausted mid-block (player died)")
    );
    let low_food_req = low_block
        .stock_requirements
        .iter()
        .find(|r| r.item_id == "test:Food")
        .expect("low stock schedule must include food requirement");
    assert_eq!(low_food_req.available_at_block_start, 2.0);
    assert!(low_food_req.p90_needed > 2.0 && low_food_req.has_p90_shortfall);
    assert!(
        low_block
            .warnings
            .iter()
            .any(|w| w.contains("defensive bonuses expire") && w.contains("Bring sufficient food")),
        "expected food-depletion defensive bonus prompt, got {:?}",
        low_block.warnings
    );
    assert!(
        !low_block
            .warnings
            .iter()
            .any(|w| w.contains("Check damage reduction, style and Auto-Eat coverage.")),
        "must not emit inherent setup warning for food-depletion buff loss: {:?}",
        low_block.warnings
    );

    // 2. Full stock (250 servings): completely safe throughout the window.
    let full_trial = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout_for(250),
        &target,
        CombatStopCondition::DurationHours(0.05),
        None,
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(42),
    );
    assert_eq!(full_trial.deaths, 0);
    assert_eq!(full_trial.food_exhaustion_deaths, 0);
    assert_eq!(full_trial.lethal_oneshot_deaths, 0);
    assert!(!full_trial.food_exhausted);
    assert!(!full_trial.lethal_oneshot_warning);
    assert!(!full_trial.inherent_lethal_oneshot_warning);

    let full_lab = run_lab(250);
    assert!(!full_lab.lethal_oneshot_warning);
    assert_eq!(full_lab.death_probability, 0.0);
    assert_eq!(full_lab.food_exhaustion_death_rate, 0.0);
    assert_eq!(full_lab.window.hit_death_trials, 0);
    assert_eq!(full_lab.window.food_depleted_trials, 0);
    assert!(
        full_lab
            .window
            .food_stock_p95
            .is_some_and(|q| q > 2 && q <= 250)
    );

    let full_sched = eval_schedule(250);
    let full_block = &full_sched.blocks[0];
    assert_eq!(full_block.death_probability, 0.0);
    assert!(!full_block.lethal_hit);
    assert!(full_block.warnings.is_empty(), "{:?}", full_block.warnings);

    // 3. Zero stock (0 servings): truthful 210 max-hit warning when unavailable,
    //    attributed to food exhaustion with P95 food budget and timeline food prompt.
    let zero_summary = build_encounter_summary(
        &catalog,
        &profile,
        &loadout_for(0),
        "test:Attacker",
        None,
        false,
    )
    .unwrap();
    assert_eq!(zero_summary.enemy_worst_case_hit, 210);
    assert!(zero_summary.lethal_oneshot_warning);

    let zero_trial = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout_for(0),
        &target,
        CombatStopCondition::DurationHours(0.05),
        None,
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(42),
    );
    assert_eq!(zero_trial.deaths, 1);
    assert_eq!(zero_trial.food_exhaustion_deaths, 1);
    assert_eq!(zero_trial.lethal_oneshot_deaths, 0);
    assert!(zero_trial.food_exhausted);
    assert!(zero_trial.lethal_oneshot_warning);
    assert!(!zero_trial.inherent_lethal_oneshot_warning);

    let zero_lab = run_lab(0);
    assert_eq!(
        zero_lab
            .encounter_summary
            .as_ref()
            .unwrap()
            .enemy_worst_case_hit,
        210
    );
    assert!(zero_lab.lethal_oneshot_warning);
    assert_eq!(zero_lab.death_probability, 1.0);
    assert_eq!(zero_lab.food_exhaustion_death_rate, 1.0);
    assert_eq!(zero_lab.window.hit_death_trials, 0);
    assert_eq!(zero_lab.window.food_starting_quantity, Some(0));
    assert_eq!(zero_lab.window.food_depleted_trials, 32);
    assert_eq!(zero_lab.window.food_stock_p95, Some(budget));

    let zero_sched = eval_schedule(0);
    let zero_block = &zero_sched.blocks[0];
    assert_eq!(zero_block.death_probability, 1.0);
    assert!(zero_block.lethal_hit);
    assert_eq!(
        zero_block.stall_reason.as_deref(),
        Some("Food exhausted mid-block (player died)")
    );
    let zero_food_req = zero_block
        .stock_requirements
        .iter()
        .find(|r| r.item_id == "test:Food")
        .expect("zero stock schedule must include food requirement");
    assert_eq!(zero_food_req.available_at_block_start, 0.0);
    assert!(zero_food_req.p90_needed > 0.0 && zero_food_req.has_p90_shortfall);
    assert!(
        zero_block
            .warnings
            .iter()
            .any(|w| w.contains("defensive bonuses are inactive")
                && w.contains("Bring sufficient food")),
        "expected zero-stock food prompt, got {:?}",
        zero_block.warnings
    );
    assert!(
        !zero_block
            .warnings
            .iter()
            .any(|w| w.contains("Check damage reduction, style and Auto-Eat coverage.")),
        "must not emit inherent setup warning at zero stock when food fixes it: {:?}",
        zero_block.warnings
    );

    // 4. Bank-owned stock (no quantity_override) at low (2) and zero (0) stock behaves identically.
    let bank_loadout = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "test:Food",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    for bank_qty in [2u64, 0] {
        let mut bank_profile = profile.clone();
        bank_profile
            .owned_pool
            .set_consumable_quantity("test:Food", bank_qty);
        let bank_trial = simulate_combat_trial_with_config(
            &catalog,
            &bank_profile,
            &bank_loadout,
            &target,
            CombatStopCondition::DurationHours(0.05),
            None,
            &cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(42),
        );
        assert_eq!(bank_trial.deaths, 1, "bank qty {bank_qty}");
        assert_eq!(bank_trial.food_exhaustion_deaths, 1, "bank qty {bank_qty}");
        assert_eq!(bank_trial.lethal_oneshot_deaths, 0, "bank qty {bank_qty}");
        assert!(bank_trial.food_exhausted, "bank qty {bank_qty}");
        assert!(bank_trial.lethal_oneshot_warning, "bank qty {bank_qty}");
        assert!(
            !bank_trial.inherent_lethal_oneshot_warning,
            "bank qty {bank_qty}"
        );
    }
}

#[test]
fn bare_danger_and_unrelated_hazards_are_not_attributed_to_food() {
    use mi2_data::PrayerSlot;
    use mi2_sim::chain::ChainTarget;
    use mi2_sim::schedule::{ScheduleStepCandidate, evaluate_afk_schedule_plan};

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hitpoints", 20, 0.0);
    let target = CombatTarget::Enemy("test:Attacker".into());
    let cfg = CombatSimConfig::default();

    let assert_inherent_danger =
        |label: &str, catalog: &GameCatalog, prof: &PlayerProfile, loadout: &SkillLoadout| {
            let trial = simulate_combat_trial_with_config(
                catalog,
                prof,
                loadout,
                &target,
                CombatStopCondition::DurationHours(0.05),
                None,
                &cfg,
                &mut Xoshiro256PlusPlus::seed_from_u64(42),
            );
            assert_eq!(trial.deaths, 1, "{label}: expected death");
            assert_eq!(
                trial.lethal_oneshot_deaths, 1,
                "{label}: expected lethal oneshot death"
            );
            assert_eq!(
                trial.food_exhaustion_deaths, 0,
                "{label}: must not attribute to food exhaustion"
            );
            assert!(
                trial.lethal_oneshot_warning,
                "{label}: expected lethal warning"
            );
            assert!(
                trial.inherent_lethal_oneshot_warning,
                "{label}: expected inherent lethal warning"
            );

            let runner = SimRunner::new(Arc::new(catalog.clone()), prof.clone());
            let lab = runner
                .run_combat_lab(
                    &CombatLabRequest {
                        profile: prof.clone(),
                        target: target.clone(),
                        loadout_override: Some(loadout.clone()),
                        duration_hours: 0.05,
                        trials: 32,
                        ..Default::default()
                    },
                    &SimJobToken::new(),
                )
                .unwrap();
            assert!(lab.lethal_oneshot_warning, "{label}: lab must warn lethal");
            assert_eq!(
                lab.window.hit_death_trials, 32,
                "{label}: all trials are hit deaths"
            );
            assert_eq!(
                lab.food_exhaustion_death_rate, 0.0,
                "{label}: no food exhaustion deaths"
            );
            assert_eq!(
                lab.window.food_stock_p95, None,
                "{label}: must hide food_stock_p95"
            );

            let step = ScheduleStepCandidate {
                node_path_key: "combat".into(),
                item_id: "test:Attacker".into(),
                activity_label: "Attacker".into(),
                target: ChainTarget::Combat(target.clone()),
                loadout: loadout.clone(),
                is_input_bounded: true,
            };
            let sched = evaluate_afk_schedule_plan(
                catalog,
                prof,
                &AfkSchedule::Repeating(vec![0.05]),
                &[step],
                None,
                8,
                42,
                None,
                &SimJobToken::new(),
            )
            .unwrap();
            let block = &sched.blocks[0];
            assert!(block.lethal_hit, "{label}: schedule must flag lethal_hit");
            assert_eq!(
                block.stall_reason.as_deref(),
                Some("Player died mid-block"),
                "{label}: schedule must not blame food exhaustion"
            );
            assert!(
                block
                    .warnings
                    .iter()
                    .any(|w| w.contains("Check damage reduction, style and Auto-Eat coverage.")),
                "{label}: expected inherent setup warning, got {:?}",
                block.warnings
            );
            assert!(
                !block
                    .warnings
                    .iter()
                    .any(|w| w.contains("Bring sufficient food")),
                "{label}: must not tell player to bring food for inherent danger: {:?}",
                block.warnings
            );
        };

    // 1. Bare danger with no food equipped.
    let bare_cat = fixed_hit_catalog(210);
    assert_inherent_danger("no-food", &bare_cat, &profile, &SkillLoadout::default());

    // 2. Bare danger with plain healing food at both zero and low stock.
    for stock in [0u64, 2] {
        let mut food = ConsumableSlotConfig::new("test:Food", DepletionMode::Deplete);
        food.quantity_override = Some(stock);
        let loadout = SkillLoadout {
            food: Some(food),
            ..Default::default()
        };
        assert_inherent_danger(
            &format!("plain-food-stock-{stock}"),
            &bare_cat,
            &profile,
            &loadout,
        );
    }

    // 3. Insufficient defensive food (-50% against 500 hit -> 250 >= 200) at zero and low stock.
    let weak_cat = defensive_food_catalog(500, -0.50, "MelvorBase:Combat");
    for stock in [0u64, 2] {
        let mut food = ConsumableSlotConfig::new("test:Food", DepletionMode::Deplete);
        food.quantity_override = Some(stock);
        let loadout = SkillLoadout {
            food: Some(food),
            ..Default::default()
        };
        assert_inherent_danger(
            &format!("weak-food-stock-{stock}"),
            &weak_cat,
            &profile,
            &loadout,
        );
    }

    // 4. Non-combat food bonus (Woodcutting:Food does not apply in Combat) at zero and low stock.
    let wc_cat = defensive_food_catalog(210, -0.85, "MelvorBase:Woodcutting");
    for stock in [0u64, 2] {
        let mut food = ConsumableSlotConfig::new("test:Food", DepletionMode::Deplete);
        food.quantity_override = Some(stock);
        let loadout = SkillLoadout {
            food: Some(food),
            ..Default::default()
        };
        assert_inherent_danger(
            &format!("non-combat-food-stock-{stock}"),
            &wc_cat,
            &profile,
            &loadout,
        );
    }

    // 5. Unrelated hazard: finite defensive Prayer depletes (0 prayer points) while weak
    //    defensive food (-10% -> 189 > 50 without prayer) is at zero or low stock.
    let mut prayer_cat = defensive_food_catalog(210, -0.10, "MelvorBase:Combat");
    prayer_cat.prayer_slots.insert(
        "MelvorBase:CombatPrayer".into(),
        PrayerSlot {
            id: "MelvorBase:CombatPrayer".into(),
            fits_type: "MelvorBase:CombatPrayer".into(),
            unlock_requirements: vec![],
        },
    );
    prayer_cat.prayers.insert(
        "test:ShieldPrayer".into(),
        Prayer {
            id: "test:ShieldPrayer".into(),
            display_name: "Shield".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:CombatPrayer".into(),
            bonuses: Some(ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Character".into(),
                        name: "PercentDamageTaken".into(),
                    },
                    value: -0.75,
                    local_context: Some(
                        json!({"Component": {"Entity": "MelvorBase:Combat", "Component": "Player"}}),
                    ),
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            }),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 10,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:CharacterAttacked".into(),
                data: json!({"Character": {"Entity": "MelvorBase:Combat", "Component": "Enemy"}}),
            }),
            unlock_requirements: vec![],
        },
    );
    let mut dry_prayer_profile = profile.clone();
    dry_prayer_profile
        .owned_pool
        .set_currency("MelvorBase:PrayerPoints", 0);
    for stock in [0u64, 2] {
        let mut food = ConsumableSlotConfig::new("test:Food", DepletionMode::Deplete);
        food.quantity_override = Some(stock);
        let loadout = SkillLoadout {
            food: Some(food),
            prayers: BTreeMap::from([(
                "MelvorBase:CombatPrayer".into(),
                "test:ShieldPrayer".into(),
            )]),
            prayer_depletion_mode: DepletionMode::Deplete,
            ..Default::default()
        };
        assert_inherent_danger(
            &format!("depleted-prayer-food-stock-{stock}"),
            &prayer_cat,
            &dry_prayer_profile,
            &loadout,
        );
    }

    // 6. Unrelated hazard: live enemy damage buff (+400% damage dealt) pushes hit to 157 > 50
    //    even with -85% defensive food stocked. Lab must warn lethal and hide food_stock_p95.
    let mut buff_cat = defensive_food_catalog(210, -0.85, "MelvorBase:Combat");
    buff_cat.turn_counting_effects.insert(
        "test:Enrage".into(),
        serde_json::from_value(json!({
            "id": "test:Enrage",
            "display_name": "Enrage",
            "icon": "",
            "is_positive": true,
            "modifiers": [{
                "stat": { "stats_type": "MelvorBase:Character", "name": "PercentDamageDealt" },
                "value": 4.0,
                "local_context": {
                    "Component": { "Entity": "Placeholder:Placeholder", "Component": "Placeholder" }
                }
            }],
            "default_turns": 2
        }))
        .unwrap(),
    );
    buff_cat
        .attacks
        .get_mut("test:FixedHit")
        .unwrap()
        .pre_hit_effects
        .push(json!({
            "Effect": {
                "Type": "MelvorBase:TurnCounting",
                "Data": { "Effect": "test:Enrage", "Configuration": { "Turns": 2 } }
            },
            "Chance": 1.0,
            "AppliesTo": "Self"
        }));
    let mut food = ConsumableSlotConfig::new("test:Food", DepletionMode::Deplete);
    food.quantity_override = Some(2);
    let buff_loadout = SkillLoadout {
        food: Some(food),
        ..Default::default()
    };
    let buff_trial = simulate_combat_trial_with_config(
        &buff_cat,
        &profile,
        &buff_loadout,
        &target,
        CombatStopCondition::DurationHours(0.05),
        None,
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(42),
    );
    assert!(buff_trial.lethal_oneshot_warning);
    assert!(buff_trial.inherent_lethal_oneshot_warning);
    let buff_runner = SimRunner::new(Arc::new(buff_cat), profile);
    let buff_lab = buff_runner
        .run_combat_lab(
            &CombatLabRequest {
                profile: buff_runner.default_profile().clone(),
                target,
                loadout_override: Some(buff_loadout),
                duration_hours: 0.05,
                trials: 32,
                ..Default::default()
            },
            &SimJobToken::new(),
        )
        .unwrap();
    assert!(buff_lab.lethal_oneshot_warning);
    assert_eq!(buff_lab.window.food_stock_p95, None);
}

#[path = "combat_audit/planner_window.rs"]
mod planner_window;

#[test]
fn lab_refuses_locked_or_empty_slayer_assignments() {
    use mi2_data::requirements::{Requirement, RequirementKind};
    use mi2_sim::runner::SimError;
    let mut catalog = fixed_hit_catalog(26);
    one_enemy_master(&mut catalog);
    catalog
        .slayer_masters
        .get_mut("test:Master")
        .unwrap()
        .unlock_requirements
        .push(Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Slayer".into(),
                level: 10,
            },
        });
    catalog
        .combat_areas
        .get_mut("test:Area")
        .unwrap()
        .enemies
        .clear();
    let runner = SimRunner::new(Arc::new(catalog), PlayerProfile::default());
    let mut req = CombatLabRequest {
        target: CombatTarget::SlayerMaster("test:Master".into()),
        trials: 2,
        ..Default::default()
    };
    for (level, reason) in [(1, "locked"), (10, "eligible")] {
        req.profile.set_skill_level("MelvorBase:Slayer", level);
        assert!(
            matches!(runner.run_combat_lab(&req,&SimJobToken::new()),Err(SimError::InvalidTarget(msg)) if msg.contains(reason))
        );
    }
}

#[test]
fn lab_slayer_reports_depleted_food_and_respects_short_windows() {
    let mut catalog = fixed_hit_catalog(26);
    one_enemy_master(&mut catalog);
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress("MelvorBase:Hitpoints", 20, 0.);
    profile.owned_pool.set_bank_quantity("test:Food", 2);
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let req = CombatLabRequest {
        profile,
        target: CombatTarget::SlayerMaster("test:Master".into()),
        duration_hours: 0.025,
        trials: 4,
        loadout_override: Some(SkillLoadout {
            food: Some(ConsumableSlotConfig::new(
                "test:Food",
                DepletionMode::Deplete,
            )),
            ..Default::default()
        }),
        ..Default::default()
    };
    let r = runner.run_combat_lab(&req, &SimJobToken::new()).unwrap();
    assert_eq!(r.window.duration_hours, 0.025);
    assert_eq!(r.window.average_food_consumed, 2.);
    assert_eq!(r.window.food_depleted_trials, 4);
    assert_eq!(r.food_exhaustion_death_rate, 1.);
}

#[test]
fn combat_begins_at_imported_hp_and_carries_the_remaining_health() {
    let c = fixed_hit_catalog(26);
    let mut p = PlayerProfile::default();
    p.set_skill_progress("MelvorBase:Hitpoints", 20, 0.);
    let run = |p: &PlayerProfile| {
        simulate_combat_trial_with_config(
            &c,
            p,
            &Default::default(),
            &CombatTarget::Enemy("test:Attacker".into()),
            CombatStopCondition::DurationHours(5. / 3600.),
            None,
            &CombatSimConfig {
                stop_on_death: true,
                ..Default::default()
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(7),
        )
    };
    let control = run(&p);
    let final_hp = control.final_hp.unwrap();
    assert!(final_hp > 0. && final_hp < 200.);
    p.current_hp = Some(199.);
    assert_eq!(run(&p).final_hp, Some(final_hp - 1.));
    p.current_hp = Some(25.);
    assert_eq!(run(&p).deaths, 1);
    p.current_hp = Some(300.);
    assert_eq!(run(&p).final_hp, Some(final_hp));
}

#[test]
fn combat_accepts_only_banked_drops_in_drop_order_without_changing_rolls() {
    let mut c = fixed_hit_catalog(0);
    let enemy = c.enemies.get_mut("test:Attacker").unwrap();
    enemy.levels.insert("MelvorBase:Hitpoints".into(), 1);
    for id in ["test:Z", "test:A"] {
        enemy.drops.fixed_items.push(mi2_data::ItemRange {
            item_id: id.into(),
            min_quantity: 1,
            max_quantity: 1,
        });
    }
    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Attack", 60);
    p.set_skill_level("MelvorBase:Strength", 60);
    let run = |p: &PlayerProfile| {
        simulate_combat_trial_with_config(
            &c,
            p,
            &Default::default(),
            &CombatTarget::Enemy("test:Attacker".into()),
            CombatStopCondition::Kills(5),
            None,
            &CombatSimConfig::default(),
            &mut Xoshiro256PlusPlus::seed_from_u64(12),
        )
    };
    let ctrl = run(&p);
    assert_eq!(ctrl.items_looted.len(), 2);
    for i in 0..99 {
        p.owned_pool.set_bank_quantity(format!("filler{i}"), 1);
    }
    let one = run(&p);
    assert_eq!(one.items_looted, BTreeMap::from([("test:Z".into(), 5)]));
    assert_eq!(one.elapsed_ticks, ctrl.elapsed_ticks);
    p.owned_pool.set_bank_quantity("test:A", 1);
    assert_eq!(run(&p).items_looted, BTreeMap::from([("test:A".into(), 5)]));
    p.owned_pool.set_bank_quantity("test:A", 0);
    p.owned_pool.set_bank_quantity("filler99", 1);
    let full = run(&p);
    assert!(full.items_looted.is_empty());
    assert_eq!(full.xp_gained, ctrl.xp_gained);
}

#[test]
fn afk_lab_finishes_a_saved_task_but_only_switches_with_auto_slayer() {
    let mut c = fixed_hit_catalog(1);
    one_enemy_master(&mut c);
    let old = "test:Attacker";
    let next = "test:Next";
    let master = "test:Master";
    let enemy = c.enemies.get_mut(old).unwrap();
    enemy.levels.insert("MelvorBase:Hitpoints".into(), 1);
    let mut second = enemy.clone();
    second.id = next.into();
    c.enemies.insert(next.into(), second);
    c.combat_areas
        .get_mut("test:Area")
        .unwrap()
        .enemies
        .push(next.into());
    let mut profile = PlayerProfile {
        afk_schedule: AfkSchedule::SingleWindow {
            hours: 0.2,
            offline_cap_hours: None,
        },
        ..Default::default()
    };
    for skill in ["Hitpoints", "Attack", "Defence", "Strength", "Slayer"] {
        profile.set_skill_level(format!("MelvorBase:{skill}"), 99);
    }
    let runner = SimRunner::new(Arc::new(c), profile.clone());
    let run = |auto_slayer| {
        let mut p = profile.clone();
        p.slayer_preferences.masters.insert(
            master.into(),
            mi2_data::profile::SlayerMasterConfig {
                auto_slayer,
                resume_current_task: true,
                current_task_enemy: Some(old.into()),
                current_task_progress: 14,
                current_task_length: 15,
                // A block can apply after assignment. The next roll is forced
                // to a different target without relying on random seeds.
                blocked_enemies: [old.into()].into(),
                ..Default::default()
            },
        );
        runner
            .run_combat_lab(
                &CombatLabRequest {
                    profile: p,
                    target: CombatTarget::SlayerMaster(master.into()),
                    duration_hours: 0.2,
                    trials: 10,
                    seed: 1234567,
                    ..Default::default()
                },
                &SimJobToken::new(),
            )
            .unwrap()
    };
    let off = run(false);
    let on = run(true);
    assert!(off.slayer_blocked_enemies.contains(old));
    assert_eq!(off.slayer_per_enemy[old].tasks_completed, 1.);
    assert!(off.slayer_per_enemy.get(next).is_none_or(|e| e.kills == 0.));
    assert!(on.slayer_per_enemy[next].kills > 0.);
    assert!(on.slayer_coins_per_hr > off.slayer_coins_per_hr);
}
