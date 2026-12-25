// Share the synthetic catalog with the combat integration tests.
include!("combat_and_slayer_tests.rs");

#[test]
fn explicit_finite_ammo_is_depleted_when_combat_uses_cache() {
    let mut catalog = regression_catalog();
    let enemy = catalog.enemies.get_mut("MelvorBase:SafeBruiser").unwrap();
    enemy.levels.insert("MelvorBase:Hitpoints".into(), 1);
    enemy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 300_000.0);
    let mut profile = combat_profile(80);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:TestArrow", 12);
    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:TestBow".into());
    loadout.attack_stance = Some("MelvorBase:Accurate".into());
    loadout.ammo = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestArrow",
        DepletionMode::Deplete,
    ));
    loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));

    let target = CombatTarget::Enemy("MelvorBase:SafeBruiser".into());
    let cache = MicroBracketCache::with_sample_count(8);
    for cache in [None, Some(&cache)] {
        let out = simulate_combat_trial(
            &catalog,
            &profile,
            &loadout,
            &target,
            CombatStopCondition::Kills(50),
            cache,
            &mut Xoshiro256PlusPlus::seed_from_u64(202),
        );
        if cache.is_some() {
            assert!(out.used_cache);
        }
        assert_eq!(out.ammo_consumed, 12);
        assert_eq!(out.stop_reason, CombatStopReason::CannotAttackDepleted);
    }
}

#[test]
fn a_requested_duration_respects_the_configured_combat_cap() {
    let cfg = CombatSimConfig {
        max_duration_hours: 0.01,
        ..Default::default()
    };
    let loadout = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:TestFood",
            DepletionMode::Infinite,
        )),
        ..Default::default()
    };
    let out = simulate_combat_trial_with_config(
        &regression_catalog(),
        &combat_profile(80),
        &loadout,
        &CombatTarget::Enemy("MelvorBase:SafeBruiser".into()),
        CombatStopCondition::DurationHours(1.0),
        None,
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(202),
    );
    assert_eq!(out.stop_reason, CombatStopReason::MaxDurationSafetyCap);
    assert_eq!(out.elapsed_ticks, 2160);
}

fn regression_catalog() -> GameCatalog {
    let mut catalog = base_combat_catalog();
    catalog.enemies.insert(
        "MelvorBase:SafeBruiser".to_string(),
        Enemy {
            id: "MelvorBase:SafeBruiser".to_string(),
            display_name: "Safe Bruiser".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([
                ("MelvorBase:Attack".to_string(), 60),
                ("MelvorBase:Strength".to_string(), 30),
                ("MelvorBase:Defence".to_string(), 15),
                ("MelvorBase:Hitpoints".to_string(), 80),
            ]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([
                    ("MelvorBase:AttackInterval".to_string(), 1500.0),
                    ("MelvorBase:StabAttackBonus".to_string(), 100.0),
                    ("MelvorBase:MeleeStrengthBonus".to_string(), 10.0),
                ]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
                protection_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 20.0)]),
            },
            damage_type: Some("MelvorBase:Normal".to_string()),
            element: Some("MelvorBase:Neutral".to_string()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".to_string(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: Vec::new(),
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );
    catalog
}

#[test]
fn dungeon_reports_lethal_hit_risk_from_an_earlier_wave() {
    let mut catalog = regression_catalog();
    let mut first = catalog.enemies["MelvorBase:SafeBruiser"].clone();
    first.id = "MelvorBase:SlowLethal".into();
    first.levels.insert("MelvorBase:Hitpoints".into(), 1);
    first
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 45_000.0);
    let mut attack = normal_attack("MelvorBase:SlowLethalAttack", 100.0);
    attack.hits[0]["Damage"][0]["Formula"] = json!({
        "Type": "MelvorBase:Fixed", "Data": { "Damage": 1000 }
    });
    first.attacks = vec![AttackChance {
        attack_id: attack.id.clone(),
        chance: 1.0,
    }];
    catalog.attacks.insert(attack.id.clone(), attack);
    let first_id = first.id.clone();
    catalog.enemies.insert(first_id.clone(), first);
    let dungeon_id = "MelvorBase:RiskyFirstWave";
    catalog.dungeons.insert(
        dungeon_id.into(),
        Dungeon {
            id: dungeon_id.into(),
            display_name: "Risky First Wave".into(),
            icon: String::new(),
            category: "MelvorBase:Dungeons".into(),
            difficulty: None,
            darkness: 0,
            waves: [first_id.as_str(), "MelvorBase:SafeBruiser"]
                .into_iter()
                .map(|enemy_id| DungeonWave {
                    enemies: vec![DungeonWaveEnemy {
                        enemy_id: enemy_id.into(),
                        weight: 1.0,
                    }],
                    count: 1,
                })
                .collect(),
            rewards: DropPool::default(),
            passives: Vec::new(),
            effect: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let profile = combat_profile(80);
    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:TestSword".into());
    loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));
    assert!(
        build_encounter_summary(
            &catalog,
            &profile,
            &loadout,
            &first_id,
            Some(dungeon_id),
            false
        )
        .unwrap()
        .lethal_oneshot_warning
    );
    let out = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Dungeon(dungeon_id.into()),
        CombatStopCondition::DungeonClears(1),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(202),
    );
    assert_eq!(out.dungeon_clears, 1);
    assert_eq!(out.deaths, 0);
    assert!(out.lethal_oneshot_warning);
}

#[test]
fn empty_dungeon_stops_without_advancing_time() {
    let mut catalog = regression_catalog();
    let id = "MelvorBase:EmptyDungeon";
    catalog.dungeons.insert(
        id.into(),
        Dungeon {
            id: id.into(),
            display_name: "Empty Dungeon".into(),
            icon: String::new(),
            category: "MelvorBase:Dungeons".into(),
            difficulty: None,
            darkness: 0,
            waves: Vec::new(),
            rewards: DropPool::default(),
            passives: Vec::new(),
            effect: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let out = simulate_combat_trial(
        &catalog,
        &combat_profile(80),
        &SkillLoadout::default(),
        &CombatTarget::Dungeon(id.into()),
        CombatStopCondition::DungeonClears(1),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(202),
    );
    assert_eq!(out.stop_reason, CombatStopReason::InvalidTarget);
    assert_eq!(out.elapsed_ticks, 0);
    assert_eq!(out.dungeon_clears, 0);
}

#[test]
fn seeded_tick_trace_crosses_timer_boundaries() {
    let catalog = regression_catalog();
    let profile = combat_profile(40);
    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:TestSword".into());
    loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));
    let target = CombatTarget::Enemy("MelvorBase:SafeBruiser".into());
    let mut trace = 0xcbf29ce484222325u64;
    for seed in 0..32 {
        for ticks in [179, 180, 181, 269, 270, 271, 299, 300, 301, 1_800, 21_600] {
            let outcome = simulate_combat_trial(
                &catalog,
                &profile,
                &loadout,
                &target,
                CombatStopCondition::DurationHours(ticks as f64 / 216_000.0),
                None,
                &mut Xoshiro256PlusPlus::seed_from_u64(seed),
            );
            assert_eq!(outcome.elapsed_ticks, ticks);
            let mut baseline = outcome;
            let food_total = baseline.food_consumed_by_item.values().sum::<u64>();
            assert_eq!(food_total, baseline.food_consumed);
            assert!(baseline.ammo_consumed_by_item.is_empty());
            baseline.food_consumed_by_item.clear();
            baseline.ammo_consumed_by_item.clear();
            for byte in serde_json::to_vec(&baseline).unwrap() {
                trace ^= u64::from(byte);
                trace = trace.wrapping_mul(0x100000001b3);
            }
        }
    }
    // Generated with both idle timer jumps disabled, including the
    // serialized item and prayer activation peaks.
    assert_eq!(trace, 0x881cb166de46f1a3);
}

#[test]
fn health_multipliers_that_change_between_waves_prevent_cache_reuse() {
    let mut catalog = regression_catalog();
    let base = catalog.enemies.get_mut("MelvorBase:SafeBruiser").unwrap();
    base.levels.insert("MelvorBase:Hitpoints".into(), 1);
    base.stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 300_000.0);
    let mut first = base.clone();
    first.id = "MelvorBase:HealthBoostEnemy".into();
    first.passives.push("MelvorBase:FightHealthBoost".into());
    catalog.enemies.insert(first.id.clone(), first);
    catalog.combat_passives.insert(
        "MelvorBase:FightHealthBoost".into(),
        CombatPassive {
            id: "MelvorBase:FightHealthBoost".into(),
            display_name: "Fight Health Boost".into(),
            modifiers: ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:Character",
                    "PercentMaxHitpoints",
                    0.5,
                    char_ctx("Player"),
                )],
                combat_effect: Vec::new(),
            },
        },
    );
    let dungeon_id = "MelvorBase:ChangingHealth";
    catalog.dungeons.insert(
        dungeon_id.into(),
        Dungeon {
            id: dungeon_id.into(),
            display_name: "Changing Health".into(),
            icon: String::new(),
            category: "MelvorBase:Dungeons".into(),
            difficulty: None,
            darkness: 0,
            waves: ["MelvorBase:HealthBoostEnemy", "MelvorBase:SafeBruiser"]
                .map(|enemy_id| DungeonWave {
                    enemies: vec![DungeonWaveEnemy {
                        enemy_id: enemy_id.into(),
                        weight: 1.0,
                    }],
                    count: 1,
                })
                .to_vec(),
            rewards: DropPool::default(),
            passives: Vec::new(),
            effect: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let profile = combat_profile(80);
    let loadout = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:TestFood",
            DepletionMode::Infinite,
        )),
        ..Default::default()
    };
    let first_hp = build_encounter_summary(
        &catalog,
        &profile,
        &loadout,
        "MelvorBase:HealthBoostEnemy",
        Some(dungeon_id),
        false,
    )
    .unwrap()
    .player_snapshot
    .max_hitpoints;
    let second_hp = build_encounter_summary(
        &catalog,
        &profile,
        &loadout,
        "MelvorBase:SafeBruiser",
        Some(dungeon_id),
        false,
    )
    .unwrap()
    .player_snapshot
    .max_hitpoints;
    assert!(first_hp > second_hp);

    let cache = MicroBracketCache::with_sample_count(8);
    let out = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Dungeon(dungeon_id.into()),
        CombatStopCondition::DungeonClears(3),
        Some(&cache),
        &mut Xoshiro256PlusPlus::seed_from_u64(202),
    );
    assert_eq!(out.dungeon_clears, 3);
    assert_eq!(out.enemy_attacks_performed, 0);
    assert!(!out.used_cache);
}

#[test]
fn hit_risk_accounts_for_an_attacks_active_damage_buff() {
    let mut catalog = regression_catalog();
    catalog.turn_counting_effects.insert(
        "MelvorBase:HitRiskBuff".into(),
        serde_json::from_value(json!({
            "id": "MelvorBase:HitRiskBuff",
            "display_name": "Hit Risk Buff",
            "icon": "",
            "is_positive": true,
            "modifiers": [comp_mod(
                "MelvorBase:Character", "PercentDamageDealt", 1.0, placeholder_char_ctx(),
            )],
            "default_turns": 1,
        }))
        .unwrap(),
    );
    let mut attack = normal_attack("MelvorBase:BuffedStrike", 100.0);
    attack.is_avoidable = false;
    attack.hits[0]["Damage"][0]["Formula"] = json!({
        "Type": "MelvorBase:Fixed", "Data": { "Damage": 150 }
    });
    attack.pre_hit_effects.push(json!({
        "Effect": {
            "Type": "MelvorBase:TurnCounting",
            "Data": { "Effect": "MelvorBase:HitRiskBuff", "Configuration": { "Turns": 1 } }
        },
        "Chance": 1.0,
        "AppliesTo": "Self"
    }));
    let enemy_id = "MelvorBase:SafeBruiser";
    catalog.enemies.get_mut(enemy_id).unwrap().attacks = vec![AttackChance {
        attack_id: attack.id.clone(),
        chance: 1.0,
    }];
    catalog.attacks.insert(attack.id.clone(), attack);
    let profile = combat_profile(80);
    let loadout = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:TestFood",
            DepletionMode::Infinite,
        )),
        ..Default::default()
    };
    let starting =
        build_encounter_summary(&catalog, &profile, &loadout, enemy_id, None, false).unwrap();
    assert!(starting.lethal_oneshot_warning);
    assert!(starting.enemy_worst_case_hit as f64 > starting.auto_eat_safe_max_hit);
    let out = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy(enemy_id.into()),
        CombatStopCondition::DurationHours(0.0014),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(202),
    );
    assert_eq!(out.deaths, 0);
    assert_eq!(out.enemy_hits_landed, 1);
    assert!(out.total_damage_taken_by_player as f64 > starting.auto_eat_safe_max_hit);
    assert!(out.lethal_oneshot_warning);
}

#[test]
fn shared_enemy_and_drop_id_keeps_combat_goals_distinct_from_loot() {
    use mi2_data::acquisition::AcquisitionIndex;
    use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget};
    use mi2_sim::runner::{SimJobToken, SimRunner};
    const ID: &str = "MelvorBase:SafeBruiser";
    let mut catalog = regression_catalog();
    let mut drop = catalog.items["MelvorBase:TestFood"].clone();
    drop.id = ID.into();
    catalog.items.insert(ID.into(), drop);
    let enemy = catalog.enemies.get_mut(ID).unwrap();
    enemy.levels.insert("MelvorBase:Hitpoints".into(), 1);
    enemy.drops.fixed_items = vec![ItemRange {
        item_id: ID.into(),
        min_quantity: 2,
        max_quantity: 2,
    }];
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let runner = SimRunner::new(Arc::new(catalog), combat_profile(80));
    let run = |target| {
        let mut request = ChainRequest::new(combat_profile(80), target);
        request.stage1_trials = 1;
        request.stage2_trials = 1;
        request.mode = CalcMode::TargetQuantity(3);
        runner
            .run_chain_two_stage(&request, &SimJobToken::new(), |_| {})
            .unwrap()
    };
    let item = run(ChainTarget::Item { item_id: ID.into() });
    assert_eq!(item.root.actions_completed, 2.);
    assert_eq!(item.output_quantity, 4.);
    assert_eq!(item.root.byproducts_produced.get(ID), None);
    let combat = run(ChainTarget::Combat(CombatTarget::Enemy(ID.into())));
    assert_eq!(combat.root.actions_completed, 3.);
    assert_eq!(combat.output_quantity, 3.);
    assert_eq!(combat.root.byproducts_produced.get(ID), Some(&6.));
    assert_eq!(combat.output_gp, 0.);
}

#[path = "encounter_regressions/combat_xp.rs"]
mod combat_xp;

#[test]
fn combat_block_prices_finite_ammo_and_runes_after_owned_stock() {
    use mi2_sim::planner::combat::{CombatBlockRequest, plan_combat_block};
    use mi2_sim::runner::SimJobToken;

    let mut catalog = regression_catalog();
    let enemy = catalog.enemies.get_mut("MelvorBase:SafeBruiser").unwrap();
    enemy.levels.insert("MelvorBase:Hitpoints".into(), 1);
    for (weapon, stance, supply, cost) in [
        (
            "MelvorBase:TestBow",
            "MelvorBase:Accurate",
            "MelvorBase:TestArrow",
            1,
        ),
        (
            "MelvorBase:TestStaff",
            "MelvorBase:Offensive",
            "MelvorBase:AirRune",
            2,
        ),
    ] {
        let mut profile = combat_profile(80);
        profile.owned_pool.set_consumable_quantity(supply, 1);
        let mut kit = SkillLoadout::default();
        kit.equipment
            .insert("MelvorBase:Weapon".into(), weapon.into());
        kit.attack_stance = Some(stance.into());
        if weapon == "MelvorBase:TestBow" {
            kit.ammo = Some(ConsumableSlotConfig::new(supply, DepletionMode::Infinite));
        } else {
            kit.magic_spell = Some("MelvorBase:TestAirSpell".into());
            kit.rune_depletion_mode = DepletionMode::Infinite;
        }
        let req = CombatBlockRequest {
            target: CombatTarget::Enemy("MelvorBase:SafeBruiser".into()),
            duration_hours: Some(0.02),
            trials: 20,
            include_owned_alternatives: false,
            loadout_override: Some(kit),
            ..Default::default()
        };
        let plan = plan_combat_block(&catalog, &profile, &req, &SimJobToken::new()).unwrap();
        let c = &plan.candidates[0];
        assert!(c.feasible, "{weapon} {:?}", c.actionable_reasons);
        assert!(c.validation.average_items_consumed[supply] > 1.0);
        // This fixture has no preservation or subsequent passive use.
        // The last attack pays once, including a two-rune spell.
        assert_eq!(c.mean_stock.items[supply], 16 * cost);
        assert_eq!(
            c.mean_stock.items[supply],
            (c.calibration.average_items_consumed[supply] - 1e-9).ceil() as u64
        );
        assert_eq!(
            c.additional_stock.items[supply] + 1,
            c.recommended_stock.items[supply]
        );
        assert_eq!(c.validation.stalled, 0);
    }
}

#[test]
fn combat_block_calibrates_self_ammunition_beyond_the_last_weapon() {
    use mi2_sim::planner::combat::{CombatBlockRequest, plan_combat_block};
    use mi2_sim::runner::SimJobToken;

    let mut catalog = regression_catalog();
    let enemy = catalog.enemies.get_mut("MelvorBase:SafeBruiser").unwrap();
    enemy.levels.insert("MelvorBase:Hitpoints".into(), 1);
    enemy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 300_000.0);
    let id = "MelvorBase:TestBow";
    let eq = catalog
        .items
        .get_mut(id)
        .unwrap()
        .capabilities
        .equipment
        .as_mut()
        .unwrap();
    eq.ammo_type = Some("MelvorBase:Arrows".into());
    eq.can_equip_quantity = true;
    let mut profile = combat_profile(80);
    profile.owned_pool.set_consumable_quantity(id, 1);
    let mut kit = SkillLoadout::default();
    kit.equipment.insert("MelvorBase:Weapon".into(), id.into());
    kit.attack_stance = Some("MelvorBase:Accurate".into());
    let req = CombatBlockRequest {
        target: CombatTarget::Enemy("MelvorBase:SafeBruiser".into()),
        duration_hours: Some(0.02),
        trials: 20,
        include_owned_alternatives: false,
        loadout_override: Some(kit),
        ..Default::default()
    };
    let plan = plan_combat_block(&catalog, &profile, &req, &SimJobToken::new()).unwrap();
    let c = &plan.candidates[0];
    assert!(c.calibration.average_items_consumed[id] >= 2.0);
    assert!(c.validation.average_items_consumed[id] >= 2.0);
    assert!(c.feasible);
    assert_eq!(
        c.additional_stock.items[id] + 1,
        c.recommended_stock.items[id]
    );
}
