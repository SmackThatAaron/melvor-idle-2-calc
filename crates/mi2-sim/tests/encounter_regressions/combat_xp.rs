use super::*;
use mi2_sim::skills::standard_xp_for_level;

const ATTACK: &str = "MelvorBase:Attack";
const SLAYER: &str = "MelvorBase:Slayer";
const ENEMY: &str = "MelvorBase:SafeBruiser";
const MASTER: &str = "test:Master";

fn fixture(hp: u32) -> (GameCatalog, SkillLoadout) {
    let mut catalog = regression_catalog();
    let enemy = catalog.enemies.get_mut(ENEMY).unwrap();
    enemy.levels.insert("MelvorBase:Hitpoints".into(), hp);
    enemy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 300_000.0);
    catalog.combat_areas.insert(
        "test:Area".into(),
        CombatArea {
            id: "test:Area".into(),
            display_name: "Test".into(),
            icon: String::new(),
            category: "MelvorBase:CombatAreas".into(),
            difficulty: None,
            darkness: 0,
            enemies: vec![ENEMY.into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    let cost = CurrencyQty {
        currency_id: "MelvorBase:SlayerCoins".into(),
        quantity: 1,
    };
    catalog.slayer_masters.insert(
        MASTER.into(),
        SlayerMaster {
            id: MASTER.into(),
            display_name: "Test".into(),
            icon: String::new(),
            areas: vec!["test:Area".into()],
            unlock_requirements: vec![],
            base_task_length: 10,
            reroll_cost: cost.clone(),
            block_slots: vec![],
            block_cost: cost.clone(),
            reward_currency: cost.currency_id,
        },
    );
    let loadout = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:TestFood",
            DepletionMode::Infinite,
        )),
        ..Default::default()
    };
    catalog.dungeons.insert(
        "test:Dungeon".into(),
        Dungeon {
            id: "test:Dungeon".into(),
            display_name: "Test".into(),
            icon: String::new(),
            category: "MelvorBase:Dungeons".into(),
            difficulty: None,
            darkness: 0,
            waves: vec![DungeonWave {
                enemies: vec![DungeonWaveEnemy {
                    enemy_id: ENEMY.into(),
                    weight: 1.0,
                }],
                count: 2,
            }],
            rewards: DropPool::default(),
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    (catalog, loadout)
}

fn goal(skill: &str, target_level: u32) -> CombatStopCondition {
    CombatStopCondition::TargetLevel {
        skill_id: skill.into(),
        target_level,
    }
}

#[test]
fn stop_on_the_first_qualifying_hit_even_with_a_warm_cache() {
    let (catalog, loadout) = fixture(80);
    let mut profile = combat_profile(98);
    profile.set_skill_progress(ATTACK, 98, standard_xp_for_level(99) - 0.1);
    for target in [
        CombatTarget::Enemy(ENEMY.into()),
        CombatTarget::SlayerMaster(MASTER.into()),
        CombatTarget::Dungeon("test:Dungeon".into()),
    ] {
        for progression_mode in [ProgressionMode::FrozenSnapshot, ProgressionMode::Dynamic] {
            let cfg = CombatSimConfig {
                progression_mode,
                max_duration_hours: 0.5,
                ..Default::default()
            };
            let cache = MicroBracketCache::with_sample_count(8);
            let run = |stop, cache| {
                simulate_combat_trial_with_config(
                    &catalog,
                    &profile,
                    &loadout,
                    &target,
                    stop,
                    cache,
                    &cfg,
                    &mut Xoshiro256PlusPlus::seed_from_u64(17),
                )
            };
            for cache in [None, Some(&cache), Some(&cache)] {
                let out = run(goal(ATTACK, 99), cache);
                assert_eq!(out.stop_reason, CombatStopReason::TargetLevelReached);
                assert_eq!(out.kills, 0);
                assert_eq!(out.encounters_attempted, 1);
                assert!(out.xp_gained[ATTACK] >= 0.1);
                let dynamic = progression_mode == ProgressionMode::Dynamic;
                assert_eq!(
                    out.final_skill_levels[ATTACK],
                    if dynamic { 99 } else { 98 }
                );
                if dynamic {
                    assert_eq!(out.milestones[0].elapsed_hours, out.elapsed_hours);
                }
                if cache.is_none() {
                    let before = run(
                        CombatStopCondition::DurationHours(
                            (out.elapsed_ticks - 1) as f64 / 216000.0,
                        ),
                        None,
                    );
                    assert!(!before.xp_gained.contains_key(ATTACK));
                }
            }
        }
    }
}

#[test]
fn level_only_start_counts_cached_kills_and_stops_at_threshold() {
    let (catalog, loadout) = fixture(1);
    let mut profile = combat_profile(80);
    profile.set_skill_level(ATTACK, 2);
    let needed = standard_xp_for_level(3) - standard_xp_for_level(2);
    for progression_mode in [ProgressionMode::FrozenSnapshot, ProgressionMode::Dynamic] {
        let cfg = CombatSimConfig {
            progression_mode,
            max_duration_hours: 2.0,
            ..Default::default()
        };
        for target in [
            CombatTarget::Enemy(ENEMY.into()),
            CombatTarget::SlayerMaster(MASTER.into()),
        ] {
            let cache = MicroBracketCache::with_sample_count(8);
            let out = simulate_combat_trial_with_config(
                &catalog,
                &profile,
                &loadout,
                &target,
                goal(ATTACK, 3),
                Some(&cache),
                &cfg,
                &mut Xoshiro256PlusPlus::seed_from_u64(202),
            );
            assert!(out.used_cache);
            assert_eq!(out.stop_reason, CombatStopReason::TargetLevelReached);
            assert!((needed..needed + 4.01).contains(&out.xp_gained[ATTACK]));
        }
    }
}

#[test]
fn slayer_kill_at_cap_and_explicit_custom_cap() {
    let (catalog, _) = fixture(1);
    for progression_mode in [ProgressionMode::FrozenSnapshot, ProgressionMode::Dynamic] {
        for cap in [99, 100] {
            let cfg = CombatSimConfig {
                progression_mode,
                skill_level_cap: cap,
                max_duration_hours: 0.1,
                ..Default::default()
            };
            let mut profile = combat_profile(cap - 1);
            profile.set_skill_progress(SLAYER, cap - 1, standard_xp_for_level(cap) - 1.0);
            let run = |profile: &PlayerProfile, level| {
                simulate_slayer_master_trial_with_config(
                    &catalog,
                    profile,
                    MASTER,
                    SlayerStopCondition::TargetSlayerLevel(level),
                    None,
                    &cfg,
                    &mut Xoshiro256PlusPlus::seed_from_u64(17),
                )
            };
            let out = run(&profile, cap);
            assert_eq!(out.stop_reason, CombatStopReason::TargetLevelReached);
            assert_eq!(out.total_kills, 1);
            assert!(out.slayer_xp_gained > 1.0);
            profile.set_skill_progress(SLAYER, cap, standard_xp_for_level(cap + 1));
            let done = run(&profile, cap);
            assert_eq!(done.elapsed_ticks, 0);
            assert_eq!(done.stop_reason, CombatStopReason::TargetLevelReached);
            assert_eq!(
                run(&profile, cap + 1).stop_reason,
                CombatStopReason::InvalidTarget
            );
        }
    }
}

#[test]
fn invalid_goals_stop_immediately_and_partial_xp_is_not_completion() {
    let (catalog, loadout) = fixture(80);
    let profile = combat_profile(80);
    let cfg = CombatSimConfig {
        max_duration_hours: 0.01,
        ..Default::default()
    };
    assert_eq!(cfg.skill_level_cap, 99);
    for target in [
        CombatTarget::Enemy(ENEMY.into()),
        CombatTarget::SlayerMaster(MASTER.into()),
    ] {
        let run = |stop| {
            simulate_combat_trial_with_config(
                &catalog,
                &profile,
                &loadout,
                &target,
                stop,
                None,
                &cfg,
                &mut Xoshiro256PlusPlus::seed_from_u64(17),
            )
        };
        for stop in [
            goal(ATTACK, 0),
            goal(ATTACK, 100),
            goal("MelvorBase:Mining", 99),
            goal("MelvorBase:Magic", 99),
            goal("MelvorBase:Prayer", 99),
        ] {
            let out = run(stop);
            assert_eq!(out.stop_reason, CombatStopReason::InvalidTarget);
            assert_eq!(out.elapsed_ticks, 0);
        }
        let out = run(goal(ATTACK, 99));
        assert_eq!(out.stop_reason, CombatStopReason::MaxDurationSafetyCap);
        assert!(out.xp_gained[ATTACK] > 0.0);
        assert_eq!(out.elapsed_ticks, 2160);
    }
}

#[test]
fn prayer_depletion_leaves_the_goal_incomplete() {
    let (catalog, mut loadout) = fixture(1);
    let mut profile = combat_profile(80);
    profile
        .owned_pool
        .set_currency("MelvorBase:PrayerPoints", 4);
    loadout.prayer_depletion_mode = DepletionMode::Deplete;
    loadout.prayers.insert(
        "MelvorBase:CombatSlot1".into(),
        "MelvorBase:TestOffPrayer".into(),
    );
    for target in [
        CombatTarget::Enemy(ENEMY.into()),
        CombatTarget::SlayerMaster(MASTER.into()),
    ] {
        let out = simulate_combat_trial_with_config(
            &catalog,
            &profile,
            &loadout,
            &target,
            goal("MelvorBase:Prayer", 99),
            None,
            &CombatSimConfig {
                max_duration_hours: 0.25,
                ..Default::default()
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(17),
        );
        assert_eq!(out.prayer_points_consumed, 4);
        assert_eq!(out.stop_reason, CombatStopReason::CannotAttackDepleted);
        assert!(out.elapsed_hours < 0.25);
    }
}
