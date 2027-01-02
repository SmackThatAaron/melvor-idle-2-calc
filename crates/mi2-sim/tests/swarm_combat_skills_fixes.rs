//! Deterministic regression tests for confirmed P1/P2 fixes across
//! Combat (`tick.rs`, `effects.rs`, `slayer.rs`) and Skills (`mod.rs`, `artisan.rs`).

use std::collections::BTreeMap;

use mi2_data::profile::{
    ActiveAstrologyBonusEvent, ActiveRareBonusEvent, ConsumableSlotConfig, DepletionMode,
    PlayerProfile, SkillLoadout, SkillProgress, SlayerMasterConfig,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, AstrologyBonusesEvent, Attack, AttackChance, AttackStance, ChanceItemQty,
    CombatArea, CombatEffectDef, CombatPassive, CombatStatsBlock, ComponentModifier, CookingRecipe,
    CostBundle, CurrencyQty, DamageExperienceGain, DropPool, Dungeon, DungeonWave,
    DungeonWaveEnemy, Enemy, EnemyStanceWeight, EquipmentCapability, EquipmentSlot, FoodCapability,
    GameCatalog, Item, ItemCapabilities, ItemQty, ItemRange, MasteryGuildBonus,
    MasteryGuildBonusRewards, ModifierBundle, Prayer, PrayerSlot, RareBonusesEvent, SchemaWarning,
    SchemaWarningKind, Skill, SlayerMaster, StatKey, ThievingRecipe, TypedData, WeightedItemDrop,
};
use mi2_sim::combat::cache::{MicroBracketCache, build_bracket_key};
use mi2_sim::combat::slayer::run_slayer_master_trial;
use mi2_sim::combat::tick::{ActiveConsumableMask, CombatSessionState};
use mi2_sim::combat::{
    CombatSimConfig, CombatStopCondition, CombatTarget, SlayerStopCondition,
    simulate_combat_trial_with_config,
};
use mi2_sim::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, StopReason,
    simulate_skill_trial, standard_level_from_xp, standard_xp_for_level,
};
use mi2_sim::stats::{ModifierContext, aggregate_stats};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

fn mk_skill(id: &str, name: &str, is_combat: bool) -> Skill {
    Skill {
        id: id.into(),
        display_name: name.into(),
        icon: String::new(),
        category: None,
        is_combat,
        requirements: vec![],
    }
}

fn mk_item(id: &str, name: &str) -> Item {
    Item {
        id: id.into(),
        display_name: name.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".into(),
            quantity: 1,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: vec![],
        ignore_completion: false,
    }
}

fn comp_mod(
    stats_type: &str,
    name: &str,
    value: f64,
    local_context: Option<serde_json::Value>,
) -> ComponentModifier {
    ComponentModifier {
        stat: StatKey {
            stats_type: stats_type.into(),
            name: name.into(),
        },
        value,
        local_context,
        from_context: None,
        condition: None,
        scaling: None,
    }
}

fn base_combat_catalog() -> GameCatalog {
    let mut c = GameCatalog::default();
    for (id, name) in [
        ("MelvorBase:Attack", "Attack"),
        ("MelvorBase:Strength", "Strength"),
        ("MelvorBase:Defence", "Defence"),
        ("MelvorBase:Hitpoints", "Hitpoints"),
        ("MelvorBase:Slayer", "Slayer"),
    ] {
        c.skills.insert(id.into(), mk_skill(id, name, true));
    }
    c.equipment_slots.insert(
        "MelvorBase:Weapon".into(),
        EquipmentSlot {
            id: "MelvorBase:Weapon".into(),
            display_name: "Weapon".into(),
            fits_type: "MelvorBase:Sword".into(),
            unlock_requirements: vec![],
        },
    );
    c.attack_stances.insert(
        "MelvorBase:Stab".into(),
        AttackStance {
            id: "MelvorBase:Stab".into(),
            display_name: "Stab".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            evasion_stat: "MelvorBase:StabDefenceBonus".into(),
            accuracy_stat: "MelvorBase:StabAttackBonus".into(),
            experience_gain: vec![
                DamageExperienceGain {
                    skill_id: "MelvorBase:Attack".into(),
                    experience_per_damage: 0.4,
                },
                DamageExperienceGain {
                    skill_id: "MelvorBase:Hitpoints".into(),
                    experience_per_damage: 0.133,
                },
            ],
            bonuses: None,
        },
    );

    let mut sword = mk_item("MelvorBase:TestSword", "Test Sword");
    sword.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Sword".into(),
        occupies_slots: vec!["MelvorBase:Weapon".into()],
        requirements: vec![],
        stats: CombatStatsBlock {
            stats: BTreeMap::from([
                ("MelvorBase:AttackInterval".into(), 1000.0),
                ("MelvorBase:MeleeStrengthBonus".into(), 40.0),
            ]),
            power_ratings: BTreeMap::from([("MelvorBase:Normal".into(), 200.0)]),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: None,
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    c.items.insert(sword.id.clone(), sword);

    let mut food = mk_item("MelvorBase:TestFood", "Test Food");
    food.capabilities.food = Some(FoodCapability {
        base_healing: 200,
        bonuses: None,
        bonuses_component: None,
    });
    c.items.insert(food.id.clone(), food);

    c.enemies.insert(
        "MelvorBase:TrainingDummy".into(),
        Enemy {
            id: "MelvorBase:TrainingDummy".into(),
            display_name: "Training Dummy".into(),
            icon: String::new(),
            levels: BTreeMap::from([
                ("MelvorBase:Hitpoints".into(), 100),
                ("MelvorBase:Attack".into(), 1),
                ("MelvorBase:Strength".into(), 1),
                ("MelvorBase:Defence".into(), 1),
            ]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), 3000.0)]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".into(), 1.0)]),
                protection_ratings: BTreeMap::new(),
            },
            damage_type: Some("MelvorBase:Normal".into()),
            element: Some("MelvorBase:Neutral".into()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    c
}

fn combat_profile(level: u32) -> PlayerProfile {
    let mut p = PlayerProfile::default();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
        "MelvorBase:Slayer",
    ] {
        p.skills.insert(
            s.into(),
            SkillProgress {
                level,
                xp: standard_xp_for_level(level),
            },
        );
    }
    p
}

fn fixed_attack(id: &str, damage: i64) -> Attack {
    Attack {
        id: id.into(),
        display_name: id.into(),
        damage_type: Some("MelvorBase:Normal".into()),
        hits: vec![json!({
            "Count": 1,
            "Interval": 0,
            "Damage": [{
                "Character": "Source",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": damage } }
            }]
        })],
        is_avoidable: false,
        pre_hit_effects: vec![],
        on_hit_effects: vec![],
    }
}

/// Regression 1a (`combat/tick.rs:8480`): Active `AstrologyBonusesEvent` (`BloodMoon` / `BlueMoon`,
/// `ConsumesOn: CharacterAttacked`) must drain its charges in combat even when the player has
/// NO equipped potions/charms/consuming equipment (`has_compiled_player_triggers == false`).
#[test]
fn astrology_bonus_event_drains_on_attack_without_equipped_consumables() {
    let mut catalog = base_combat_catalog();
    let dummy = catalog.enemies.get_mut("MelvorBase:TrainingDummy").unwrap();
    dummy.levels.insert("MelvorBase:Hitpoints".into(), 20);
    dummy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 60_000.0);
    catalog.astrology_bonuses_events.insert(
        "MelvorBase:BloodMoon".into(),
        AstrologyBonusesEvent {
            id: "MelvorBase:BloodMoon".into(),
            display_name: "Blood Moon".into(),
            icon: String::new(),
            event_type: "MelvorBase:Bonuses".into(),
            chance: 0.0,
            charges: 2,
            consumes_on: vec![TypedData {
                kind: "MelvorBase:CharacterAttacked".into(),
                data: json!({}),
            }],
            bonuses: Some(ModifierBundle {
                component: vec![comp_mod(
                    "MelvorBase:Character",
                    "PercentMaxHit",
                    20.0,
                    Some(json!({ "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" } })),
                )],
                ..Default::default()
            }),
            requirements: vec![],
        },
    );

    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..CombatSimConfig::default()
    };
    let empty_loadout = SkillLoadout::default();

    let mut prof_short = combat_profile(20);
    prof_short.active_astrology_bonus_event = Some(ActiveAstrologyBonusEvent {
        event_id: "MelvorBase:BloodMoon".into(),
        charges_left: 2,
        is_activated: true,
    });
    let mut rng_short = Xoshiro256PlusPlus::seed_from_u64(42);
    let out_short = simulate_combat_trial_with_config(
        &catalog,
        &prof_short,
        &empty_loadout,
        &CombatTarget::Enemy("MelvorBase:TrainingDummy".into()),
        CombatStopCondition::Kills(8),
        None,
        &cfg,
        &mut rng_short,
    );

    let mut prof_long = combat_profile(20);
    prof_long.active_astrology_bonus_event = Some(ActiveAstrologyBonusEvent {
        event_id: "MelvorBase:BloodMoon".into(),
        charges_left: 1000,
        is_activated: true,
    });
    let mut rng_long = Xoshiro256PlusPlus::seed_from_u64(42);
    let out_long = simulate_combat_trial_with_config(
        &catalog,
        &prof_long,
        &empty_loadout,
        &CombatTarget::Enemy("MelvorBase:TrainingDummy".into()),
        CombatStopCondition::Kills(8),
        None,
        &cfg,
        &mut rng_long,
    );

    assert_eq!(out_short.kills, 8);
    assert_eq!(out_long.kills, 8);
    assert!(
        out_short.player_attacks_performed > out_long.player_attacks_performed * 2,
        "BloodMoon with 2 charges must expire after 2 attacks even with no equipped consumables: short_attacks={} vs long_attacks={}",
        out_short.player_attacks_performed,
        out_long.player_attacks_performed
    );
}

/// Regression 1b (`combat/tick.rs:10422`): Active `AstrologyBonusesEvent` consuming on a
/// non-attack combat event (`EnemyKilled`) must also drain without equipped consumables.
#[test]
fn astrology_bonus_event_drains_on_enemy_killed_without_equipped_consumables() {
    let mut catalog = base_combat_catalog();
    let dummy = catalog.enemies.get_mut("MelvorBase:TrainingDummy").unwrap();
    dummy.levels.insert("MelvorBase:Hitpoints".into(), 20);
    dummy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 60_000.0);
    catalog.astrology_bonuses_events.insert(
        "MelvorBase:KillStar".into(),
        AstrologyBonusesEvent {
            id: "MelvorBase:KillStar".into(),
            display_name: "Kill Star".into(),
            icon: String::new(),
            event_type: "MelvorBase:Bonuses".into(),
            chance: 0.0,
            charges: 2,
            consumes_on: vec![TypedData {
                kind: "MelvorBase:EnemyKilled".into(),
                data: json!({}),
            }],
            bonuses: Some(ModifierBundle {
                component: vec![comp_mod(
                    "MelvorBase:Character",
                    "PercentMaxHit",
                    20.0,
                    Some(json!({ "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" } })),
                )],
                ..Default::default()
            }),
            requirements: vec![],
        },
    );

    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..CombatSimConfig::default()
    };
    let empty_loadout = SkillLoadout::default();

    let mut prof_short = combat_profile(20);
    prof_short.active_astrology_bonus_event = Some(ActiveAstrologyBonusEvent {
        event_id: "MelvorBase:KillStar".into(),
        charges_left: 2,
        is_activated: true,
    });
    let mut rng_short = Xoshiro256PlusPlus::seed_from_u64(43);
    let out_short = simulate_combat_trial_with_config(
        &catalog,
        &prof_short,
        &empty_loadout,
        &CombatTarget::Enemy("MelvorBase:TrainingDummy".into()),
        CombatStopCondition::Kills(8),
        None,
        &cfg,
        &mut rng_short,
    );

    let mut prof_long = combat_profile(20);
    prof_long.active_astrology_bonus_event = Some(ActiveAstrologyBonusEvent {
        event_id: "MelvorBase:KillStar".into(),
        charges_left: 1000,
        is_activated: true,
    });
    let mut rng_long = Xoshiro256PlusPlus::seed_from_u64(43);
    let out_long = simulate_combat_trial_with_config(
        &catalog,
        &prof_long,
        &empty_loadout,
        &CombatTarget::Enemy("MelvorBase:TrainingDummy".into()),
        CombatStopCondition::Kills(8),
        None,
        &cfg,
        &mut rng_long,
    );

    assert_eq!(out_short.kills, 8);
    assert_eq!(out_long.kills, 8);
    assert!(
        out_short.player_attacks_performed > out_long.player_attacks_performed * 2,
        "KillStar with 2 charges must expire after 2 kills without equipped consumables: short_attacks={} vs long_attacks={}",
        out_short.player_attacks_performed,
        out_long.player_attacks_performed
    );
}

/// Regression 2 (`combat/tick.rs:7202`): When Enemy's `OnDeath` trigger kills the Player
/// (e.g. interrupting the player's turn and firing lethal `EndOfTurnDamage`), Step 5 must still
/// apply `apply_unprotected_death_penalty`.
#[test]
fn enemy_on_death_killing_player_applies_unprotected_death_penalty() {
    let mut catalog = base_combat_catalog();

    let lethal_eot: CombatEffectDef = serde_json::from_value(json!({
        "id": "MelvorBase:LethalEot",
        "display_name": "Lethal EOT",
        "icon": "",
        "is_positive": false,
        "damage_per_turn": {
            "Character": "Source",
            "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 5000 } }
        },
        "modifiers": []
    }))
    .unwrap();
    catalog
        .end_of_turn_damage_effects
        .insert(lethal_eot.id.clone(), lethal_eot);

    let death_stun: CombatEffectDef = serde_json::from_value(json!({
        "id": "MelvorBase:DeathStun",
        "display_name": "Death Stun",
        "icon": "",
        "is_positive": false,
        "default_turns": 1,
        "modifiers": []
    }))
    .unwrap();
    catalog
        .stun_effects
        .insert(death_stun.id.clone(), death_stun);

    catalog.combat_passives.insert(
        "MelvorBase:Martyrdom".into(),
        CombatPassive {
            id: "MelvorBase:Martyrdom".into(),
            display_name: "Martyrdom".into(),
            modifiers: ModifierBundle {
                combat_effect: vec![
                    json!({
                        "Character": { "Entity": "MelvorBase:Combat", "Component": "Enemy" },
                        "Modifier": {
                            "Effect": { "Type": "MelvorBase:EndOfTurnDamage", "Data": { "Effect": "MelvorBase:LethalEot", "Configuration": {} } },
                            "Trigger": { "Type": "MelvorBase:AtStartOfFight", "Data": {} },
                            "AppliesTo": "Target"
                        },
                        "Chance": 1.0
                    }),
                    json!({
                        "Character": { "Entity": "MelvorBase:Combat", "Component": "Enemy" },
                        "Modifier": {
                            "Effect": { "Type": "MelvorBase:Stun", "Data": { "Effect": "MelvorBase:DeathStun", "Configuration": { "Turns": 1 } } },
                            "Trigger": { "Type": "MelvorBase:OnDeath", "Data": {} },
                            "AppliesTo": "Target"
                        },
                        "Chance": 1.0
                    }),
                ],
                ..Default::default()
            },
        },
    );

    // Multi-hit sword attack so player is still mid-executing turn when hit 1 kills the 10 HP enemy!
    let mut flurry = fixed_attack("MelvorBase:PlayerFlurry", 50);
    flurry.hits[0]["Count"] = json!(2);
    flurry.hits[0]["Interval"] = json!(250);
    catalog.attacks.insert(flurry.id.clone(), flurry);
    catalog
        .items
        .get_mut("MelvorBase:TestSword")
        .unwrap()
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .attacks = vec![AttackChance {
        attack_id: "MelvorBase:PlayerFlurry".into(),
        chance: 1.0,
    }];

    let enemy = catalog.enemies.get_mut("MelvorBase:TrainingDummy").unwrap();
    enemy.levels.insert("MelvorBase:Hitpoints".into(), 1); // 10 HP -> dies on hit 1 of PlayerFlurry
    enemy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 60_000.0);
    enemy.passives.push("MelvorBase:Martyrdom".into());

    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:TestSword".into());
    loadout.attack_stance = Some("MelvorBase:Stab".into());

    let cfg = CombatSimConfig {
        stop_on_death: true,
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..CombatSimConfig::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(77);
    let out = simulate_combat_trial_with_config(
        &catalog,
        &combat_profile(30),
        &loadout,
        &CombatTarget::Enemy("MelvorBase:TrainingDummy".into()),
        CombatStopCondition::Kills(1),
        None,
        &cfg,
        &mut rng,
    );

    assert_eq!(out.deaths, 1, "Enemy OnDeath interrupt must kill player");
    assert_eq!(
        out.items_lost_on_death.get("MelvorBase:TestSword"),
        Some(&1),
        "Unprotected death penalty must drop equipped weapon when Enemy OnDeath kills player"
    );
}

/// Regression 3 (`combat/tick.rs:3842-3934, 4285-4323, 6506-6560, 9240-9283` + `effects.rs`):
/// Worst-case Auto-Eat safety must include `EndOfTurnDamage`, stacked `DamageOverTime`/`Bleed`,
/// and `removal_effect` chains, live effect damage must set `lethal_oneshot_warning`, and weak
/// `Bleed` scaled by `percent_damage_dealt_per_proc` must not false-positive against high HP.
#[test]
fn auto_eat_worst_case_includes_dot_end_of_turn_and_removal_effect_chains() {
    // Player: HP level 50 -> 500 max HP. Auto-Eat threshold 40% (200 HP) -> safe_max_hit = 200.
    let mut profile = combat_profile(50);
    profile.set_shop_purchase("MelvorBase:AutoEatTier1", 1);
    let loadout = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:TestFood",
            DepletionMode::Infinite,
        )),
        ..SkillLoadout::default()
    };
    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..CombatSimConfig::default()
    };

    // Case A: Weak 20-damage attack + lethal 350-damage EndOfTurnDamage -> unsafe!
    {
        let mut catalog = base_combat_catalog();
        let eot: CombatEffectDef = serde_json::from_value(json!({
            "id": "MelvorBase:HeavyEot",
            "display_name": "Heavy EOT",
            "icon": "",
            "is_positive": false,
            "damage_per_turn": {
                "Character": "Source",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 350 } }
            },
            "modifiers": []
        }))
        .unwrap();
        catalog
            .end_of_turn_damage_effects
            .insert(eot.id.clone(), eot);
        let mut atk = fixed_attack("MelvorBase:Poke", 20);
        atk.on_hit_effects.push(json!({
            "Effect": { "Type": "MelvorBase:EndOfTurnDamage", "Data": { "Effect": "MelvorBase:HeavyEot", "Configuration": {} } },
            "AppliesTo": "Target",
            "Chance": 1.0
        }));
        catalog.attacks.insert(atk.id.clone(), atk);
        let enemy = catalog.enemies.get_mut("MelvorBase:TrainingDummy").unwrap();
        enemy.attacks = vec![AttackChance {
            attack_id: "MelvorBase:Poke".into(),
            chance: 1.0,
        }];
        enemy
            .stats
            .stats
            .insert("MelvorBase:AttackInterval".into(), 1000.0);

        let mut rng = Xoshiro256PlusPlus::seed_from_u64(101);
        let out = simulate_combat_trial_with_config(
            &catalog,
            &profile,
            &loadout,
            &CombatTarget::Enemy("MelvorBase:TrainingDummy".into()),
            CombatStopCondition::DurationHours(10.0 / 3600.0),
            None,
            &cfg,
            &mut rng,
        );
        let summary = out.encounter_summary.as_ref().expect("summary");
        assert!(
            summary.enemy_worst_case_hit >= 350,
            "EndOfTurnDamage worst-case hit must be >= 350, got {}",
            summary.enemy_worst_case_hit
        );
        assert!(summary.lethal_oneshot_warning);
        assert!(
            out.lethal_oneshot_warning,
            "Live EndOfTurnDamage exceeding Auto-Eat safe max hit must flag lethal_oneshot_warning"
        );
    }

    // Case B: Weak 20-damage attack + stacked DamageOverTime (max_stacks=5, 70/stack = 350/proc) -> unsafe!
    {
        let mut catalog = base_combat_catalog();
        let dot: CombatEffectDef = serde_json::from_value(json!({
            "id": "MelvorBase:StackingBurn",
            "display_name": "Stacking Burn",
            "icon": "",
            "is_positive": false,
            "max_stacks": 5,
            "default_stacks_to_add": 1,
            "proc_interval": 1000.0,
            "proc_count": 3,
            "damage_per_proc": {
                "Character": "Source",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 70 } }
            },
            "modifiers": []
        }))
        .unwrap();
        catalog.damage_over_time_effects.insert(dot.id.clone(), dot);
        let mut atk = fixed_attack("MelvorBase:BurnPoke", 20);
        atk.on_hit_effects.push(json!({
            "Effect": { "Type": "MelvorBase:DamageOverTime", "Data": { "Effect": "MelvorBase:StackingBurn", "Configuration": { "StacksToAdd": 1 } } },
            "AppliesTo": "Target",
            "Chance": 1.0
        }));
        catalog.attacks.insert(atk.id.clone(), atk);
        catalog
            .enemies
            .get_mut("MelvorBase:TrainingDummy")
            .unwrap()
            .attacks = vec![AttackChance {
            attack_id: "MelvorBase:BurnPoke".into(),
            chance: 1.0,
        }];

        let mut rng = Xoshiro256PlusPlus::seed_from_u64(102);
        let out = simulate_combat_trial_with_config(
            &catalog,
            &profile,
            &loadout,
            &CombatTarget::Enemy("MelvorBase:TrainingDummy".into()),
            CombatStopCondition::Kills(1),
            None,
            &cfg,
            &mut rng,
        );
        let summary = out.encounter_summary.as_ref().expect("summary");
        assert!(
            summary.enemy_worst_case_hit >= 350,
            "Stacked DoT (5 x 70) must report worst-case hit >= 350, got {}",
            summary.enemy_worst_case_hit
        );
        assert!(summary.lethal_oneshot_warning);
    }

    // Case C: Chained `removal_effect`: Stun -> EndOfTurnDamage (400 dmg) -> unsafe!
    {
        let mut catalog = base_combat_catalog();
        let eot: CombatEffectDef = serde_json::from_value(json!({
            "id": "MelvorBase:AftershockEot",
            "display_name": "Aftershock",
            "icon": "",
            "is_positive": false,
            "damage_per_turn": {
                "Character": "Source",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 400 } }
            },
            "modifiers": []
        }))
        .unwrap();
        catalog
            .end_of_turn_damage_effects
            .insert(eot.id.clone(), eot);
        let stun: CombatEffectDef = serde_json::from_value(json!({
            "id": "MelvorBase:ChainedStun",
            "display_name": "Chained Stun",
            "icon": "",
            "is_positive": false,
            "default_turns": 1,
            "removal_effect": {
                "Type": "MelvorBase:EndOfTurnDamage",
                "Data": { "Effect": "MelvorBase:AftershockEot", "Configuration": {} }
            },
            "modifiers": []
        }))
        .unwrap();
        catalog.stun_effects.insert(stun.id.clone(), stun);
        let mut atk = fixed_attack("MelvorBase:StunPoke", 20);
        atk.on_hit_effects.push(json!({
            "Effect": { "Type": "MelvorBase:Stun", "Data": { "Effect": "MelvorBase:ChainedStun", "Configuration": { "Turns": 1 } } },
            "AppliesTo": "Target",
            "Chance": 1.0
        }));
        catalog.attacks.insert(atk.id.clone(), atk);
        catalog
            .enemies
            .get_mut("MelvorBase:TrainingDummy")
            .unwrap()
            .attacks = vec![AttackChance {
            attack_id: "MelvorBase:StunPoke".into(),
            chance: 1.0,
        }];

        let mut rng = Xoshiro256PlusPlus::seed_from_u64(103);
        let out = simulate_combat_trial_with_config(
            &catalog,
            &profile,
            &loadout,
            &CombatTarget::Enemy("MelvorBase:TrainingDummy".into()),
            CombatStopCondition::Kills(1),
            None,
            &cfg,
            &mut rng,
        );
        let summary = out.encounter_summary.as_ref().expect("summary");
        assert!(
            summary.enemy_worst_case_hit >= 400,
            "Chained removal_effect must propagate into worst-case hit (>= 400), got {}",
            summary.enemy_worst_case_hit
        );
        assert!(summary.lethal_oneshot_warning);
    }

    // Case D: Weak 20-damage attack + percent-damage-dealt Bleed (25% x 2 stacks = 10) -> SAFE (no false positive)!
    {
        let mut catalog = base_combat_catalog();
        let bleed: CombatEffectDef = serde_json::from_value(json!({
            "id": "MelvorBase:SmallBleed",
            "display_name": "Small Bleed",
            "icon": "",
            "is_positive": false,
            "max_stacks": 2,
            "default_stacks_to_add": 1,
            "proc_interval": 1000.0,
            "proc_count": 3,
            "percent_damage_dealt_per_proc": 0.25,
            "modifiers": []
        }))
        .unwrap();
        catalog.bleed_effects.insert(bleed.id.clone(), bleed);
        let mut atk = fixed_attack("MelvorBase:BleedPoke", 20);
        atk.on_hit_effects.push(json!({
            "Effect": { "Type": "MelvorBase:Bleed", "Data": { "Effect": "MelvorBase:SmallBleed", "Configuration": { "StacksToAdd": 1 } } },
            "AppliesTo": "Target",
            "Chance": 1.0
        }));
        catalog.attacks.insert(atk.id.clone(), atk);
        catalog
            .enemies
            .get_mut("MelvorBase:TrainingDummy")
            .unwrap()
            .attacks = vec![AttackChance {
            attack_id: "MelvorBase:BleedPoke".into(),
            chance: 1.0,
        }];

        let mut rng = Xoshiro256PlusPlus::seed_from_u64(104);
        let out = simulate_combat_trial_with_config(
            &catalog,
            &profile,
            &loadout,
            &CombatTarget::Enemy("MelvorBase:TrainingDummy".into()),
            CombatStopCondition::Kills(1),
            None,
            &cfg,
            &mut rng,
        );
        let summary = out.encounter_summary.as_ref().expect("summary");
        assert!(
            summary.enemy_worst_case_hit <= 20,
            "Small Bleed on a 20-dmg attack must bound last_attack_damage_dealt by attack hit, got {}",
            summary.enemy_worst_case_hit
        );
        assert!(!summary.lethal_oneshot_warning);
    }
}

/// Regression 4 (`skills/mod.rs:509-535`): `standard_xp_for_level(u32::MAX)` must break early on
/// overflow to `INFINITY` instead of looping 4.29B times or wrapping `i as i32`, and
/// `standard_level_from_xp` must stop cleanly when the next threshold is non-finite.
#[test]
fn standard_xp_for_level_u32_max_terminates_fast_and_level_from_xp_guards_infinity() {
    assert_eq!(standard_xp_for_level(1), 0.0);
    assert_eq!(standard_xp_for_level(2), 83.0);
    assert_eq!(standard_xp_for_level(99), 13_034_427.0);
    assert!(standard_xp_for_level(u32::MAX).is_infinite());
    assert!(standard_xp_for_level(10_000).is_infinite());

    let max_lvl = standard_level_from_xp(f64::MAX, u32::MAX);
    assert!(
        (100..8000).contains(&max_lvl),
        "expected finite max representable level in 100..8000, got {max_lvl}"
    );
    assert!(standard_xp_for_level(max_lvl).is_finite());
    assert!(standard_xp_for_level(max_lvl + 1).is_infinite());
}

/// Regression 5 (`skills/artisan.rs`): Mid-action rare bonus event expiry must flush buffered
/// costs and rebuild stats immediately in `simulate_artisan` (before rolling `skip_step_chance`)
/// and in `simulate_cooking` (before replacing `cache`, so `cost_buf` bills pre-expiry actions
/// at the pre-expiry cost).
#[test]
fn artisan_and_cooking_aurora_expiry_flushes_costs_and_rebuilds_skip_step_stats() {
    // Part A: `simulate_artisan` must NOT roll expired Aurora's +100% SkipStepChance on the
    // step during which Aurora expired.
    {
        let mut c = GameCatalog::default();
        c.skills.insert(
            "MelvorBase:Smithing".into(),
            mk_skill("MelvorBase:Smithing", "Smithing", false),
        );
        c.items
            .insert("MelvorBase:Ore".into(), mk_item("MelvorBase:Ore", "Ore"));
        c.items
            .insert("MelvorBase:Bar".into(), mk_item("MelvorBase:Bar", "Bar"));
        c.rare_bonuses_events.insert(
            "MelvorBase:SkipAurora".into(),
            RareBonusesEvent {
                id: "MelvorBase:SkipAurora".into(),
                display_name: "Skip Aurora".into(),
                icon: String::new(),
                event_type: "MelvorBase:Bonuses".into(),
                chance: 0.0,
                charges: 1,
                skill_id: Some("MelvorBase:Smithing".into()),
                consumes_on: vec![],
                bonuses: Some(ModifierBundle {
                    component: vec![comp_mod(
                        "MelvorBase:ArtisanAction",
                        "SkipStepChance",
                        1.0,
                        None,
                    )],
                    ..Default::default()
                }),
                requirements: vec![],
            },
        );

        let recipe = ArtisanRecipe {
            id: "MelvorBase:TestBar".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Test Bar".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2000.0, // 120 ticks per step
            steps: 3,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Ore".into(),
                    quantity: 2,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:Bar".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        };
        c.artisan_recipes.insert(recipe.id.clone(), recipe);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Smithing", 1);
        // `rare_bonus_timer_ticks` counts elapsed ticks toward 3,600 (60s). Set to 3,540
        // (60 ticks left) so Aurora expires mid-step during the 120-tick step BEFORE skip-step rolls!
        profile
            .rare_bonus_timer_ticks
            .insert("MelvorBase:Smithing".into(), 3_540);
        profile.active_rare_bonus_events.insert(
            "MelvorBase:Smithing".into(),
            ActiveRareBonusEvent {
                event_id: "MelvorBase:SkipAurora".into(),
                charges_left: 1,
                is_activated: true,
            },
        );

        let cfg = SkillSimConfig {
            stop_condition: StopCondition::Actions(1),
            progression_mode: ProgressionMode::FrozenSnapshot,
            ignore_bank_capacity: true,
            ..SkillSimConfig::default()
        };
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(501);
        let out = simulate_skill_trial(
            &c,
            &profile,
            &SkillLoadout::default(),
            &SkillActionTarget::Artisan {
                skill_id: "MelvorBase:Smithing".into(),
                recipe_id: "MelvorBase:TestBar".into(),
                alternative_reward_mode_id: None,
            },
            &cfg,
            &mut rng,
        );
        assert_eq!(out.actions_completed, 1);
        assert_eq!(
            out.artisan_steps_skipped, 0,
            "Expired Aurora's SkipStepChance must not apply after expiring during advance_ticks_for_action"
        );
    }

    // Part B: `simulate_cooking` with `fast_costs = true` (`enforce_ingredient_stock = false`)
    // must flush `cost_buf` before replacing `cache` on mid-action rare bonus expiry.
    {
        let mut c = GameCatalog::default();
        c.skills.insert(
            "MelvorBase:Cooking".into(),
            mk_skill("MelvorBase:Cooking", "Cooking", false),
        );
        c.items.insert(
            "MelvorBase:RawFish".into(),
            mk_item("MelvorBase:RawFish", "Raw Fish"),
        );
        c.items.insert(
            "MelvorBase:CookedFish".into(),
            mk_item("MelvorBase:CookedFish", "Cooked Fish"),
        );
        c.rare_bonuses_events.insert(
            "MelvorBase:CheapCookAurora".into(),
            RareBonusesEvent {
                id: "MelvorBase:CheapCookAurora".into(),
                display_name: "Cheap Cook Aurora".into(),
                icon: String::new(),
                event_type: "MelvorBase:Bonuses".into(),
                chance: 0.0,
                charges: 1,
                skill_id: Some("MelvorBase:Cooking".into()),
                consumes_on: vec![],
                bonuses: Some(ModifierBundle {
                    component: vec![comp_mod(
                        "MelvorBase:CookingAction",
                        "PercentIngredientCost",
                        -0.5,
                        None,
                    )],
                    ..Default::default()
                }),
                requirements: vec![],
            },
        );

        let recipe = CookingRecipe {
            id: "MelvorBase:CookFish".into(),
            display_name: "Cook Fish".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0, // 60 ticks per action
            difficulty: 0.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:RawFish".into(),
                    quantity: 2,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:CookedFish".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        };
        c.cooking_recipes.insert(recipe.id.clone(), recipe);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Cooking", 99);
        // 3 actions = 180 ticks; set elapsed timer to 3,400 (200 ticks left) so actions 1..=3
        // complete while Aurora is active (cost = 1 each), and action 4 crosses tick 3,600 and
        // expires Aurora (cost = 2 for actions 4..=10) -> total expected cost = 3*1 + 7*2 = 17.
        profile
            .rare_bonus_timer_ticks
            .insert("MelvorBase:Cooking".into(), 3_400);
        profile.active_rare_bonus_events.insert(
            "MelvorBase:Cooking".into(),
            ActiveRareBonusEvent {
                event_id: "MelvorBase:CheapCookAurora".into(),
                charges_left: 1,
                is_activated: true,
            },
        );

        let cfg = SkillSimConfig {
            stop_condition: StopCondition::Actions(10),
            progression_mode: ProgressionMode::FrozenSnapshot,
            enforce_ingredient_stock: false,
            ignore_bank_capacity: true,
            ..SkillSimConfig::default()
        };
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(502);
        let out = simulate_skill_trial(
            &c,
            &profile,
            &SkillLoadout::default(),
            &SkillActionTarget::Cooking {
                recipe_id: "MelvorBase:CookFish".into(),
            },
            &cfg,
            &mut rng,
        );
        assert_eq!(out.actions_completed, 10);
        assert_eq!(
            out.ingredients_consumed.get("MelvorBase:RawFish"),
            Some(&17),
            "Cooking must flush cost_buf before replacing cache on Aurora expiry (3*1 + 7*2 = 17)"
        );
    }
}

/// Regression 6 (`skills/mod.rs:2525`): `SimRuntime::apply_player_damage` must debit finite
/// Auto-Eat food from `self.capacity` (`BankCapacity`) so exhausting the last food stack frees
/// its bank slot for subsequent Thieving drops instead of falsely stopping with `BankFull`.
#[test]
fn thieving_auto_eat_depleting_finite_food_frees_bank_slot() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Thieving".into(),
        mk_skill("MelvorBase:Thieving", "Thieving", false),
    );
    c.skills.insert(
        "MelvorBase:Hitpoints".into(),
        mk_skill("MelvorBase:Hitpoints", "Hitpoints", true),
    );
    let mut food = mk_item("MelvorBase:TestFood", "Test Food");
    food.capabilities.food = Some(FoodCapability {
        base_healing: 200,
        bonuses: None,
        bonuses_component: None,
    });
    c.items.insert(food.id.clone(), food);
    c.items.insert(
        "MelvorBase:StolenGem".into(),
        mk_item("MelvorBase:StolenGem", "Stolen Gem"),
    );

    let recipe = ThievingRecipe {
        id: "MelvorBase:TestTarget".into(),
        display_name: "Test Target".into(),
        icon: String::new(),
        category: "MelvorBase:Pickpocket".into(),
        recipe_type: Some("MelvorBase:Pickpocket".into()),
        base_experience: 10.0,
        base_interval: 1000.0,
        stages: 1,
        damage: 70,
        perception: 100.0,
        base_currency_loot_chance: 0.0,
        currency_reward: None,
        base_common_loot_chance: 1.0,
        common_drop_table: vec![WeightedItemDrop {
            item_id: "MelvorBase:StolenGem".into(),
            weight: 1.0,
            min_quantity: 1,
            max_quantity: 1,
        }],
        base_rare_loot_chance: 0.0,
        rare_drop_table: vec![],
        completion_drop_table: vec![],
        heist_bonuses: vec![],
        requirements: vec![],
        access_requirements: vec![],
        display_requirements: vec![],
    };
    c.thieving_recipes.insert(recipe.id.clone(), recipe);

    // Base bank capacity is 100 slots. Fill 99 slots with unrelated items + 1 slot with 1 finite
    // TestFood so the bank is 100/100 full until Auto-Eat consumes that 1 TestFood.
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Thieving", 1);
    profile.set_skill_level("MelvorBase:Hitpoints", 10); // 100 HP
    profile.set_shop_purchase("MelvorBase:AutoEatTier1", 1);
    for i in 0..99 {
        let id = format!("MelvorBase:Filler{i}");
        c.items.insert(id.clone(), mk_item(&id, &id));
        profile.owned_pool.bank_quantities.insert(id, 1);
    }
    profile
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:TestFood".into(), 1);

    let loadout = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:TestFood",
            DepletionMode::Deplete,
        )),
        ..SkillLoadout::default()
    };

    let cfg = SkillSimConfig {
        stop_condition: StopCondition::Actions(10),
        progression_mode: ProgressionMode::FrozenSnapshot,
        enforce_ingredient_stock: true,
        ignore_bank_capacity: false,
        ..SkillSimConfig::default()
    };

    let mut verified_freed_slot = false;
    for seed in 1u64..64 {
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
        let out = simulate_skill_trial(
            &c,
            &profile,
            &loadout,
            &SkillActionTarget::Thieving {
                recipe_id: "MelvorBase:TestTarget".into(),
            },
            &cfg,
            &mut rng,
        );
        if out.food_consumed == 1 && out.actions_completed > out.failures {
            assert_ne!(
                out.stop_reason,
                StopReason::BankFull,
                "seed={seed}: exhausting the only food stack must free its bank slot for StolenGem"
            );
            assert!(
                out.total_produced("MelvorBase:StolenGem") > 0,
                "seed={seed}: StolenGem drop must fit into the freed bank slot"
            );
            verified_freed_slot = true;
            break;
        }
    }
    assert!(
        verified_freed_slot,
        "Expected at least one seed to fail first, eat the 1 food, and then loot StolenGem"
    );
}

/// Regression 7 (`combat/slayer.rs:1697`): When `fresh_slayer_tasks == true` and
/// `enforce_auto_slayer == true` with `auto_slayer == false`, entering the `!same_enemy`
/// off-task branch must NOT populate `out.slayer_task_update`.
#[test]
fn slayer_fresh_slayer_tasks_does_not_leak_task_update_off_task() {
    let mut catalog = base_combat_catalog();
    let mut enemy2 = catalog
        .enemies
        .get("MelvorBase:TrainingDummy")
        .unwrap()
        .clone();
    enemy2.id = "MelvorBase:TrainingDummyTwo".into();
    enemy2.display_name = "Training Dummy Two".into();
    enemy2.levels.insert("MelvorBase:Hitpoints".into(), 1);
    catalog.enemies.insert(enemy2.id.clone(), enemy2);
    catalog
        .enemies
        .get_mut("MelvorBase:TrainingDummy")
        .unwrap()
        .levels
        .insert("MelvorBase:Hitpoints".into(), 1);

    catalog.combat_areas.insert(
        "MelvorBase:SlayerYard".into(),
        CombatArea {
            id: "MelvorBase:SlayerYard".into(),
            display_name: "Slayer Yard".into(),
            icon: String::new(),
            category: "MelvorBase:SlayerArea".into(),
            difficulty: None,
            darkness: 0,
            enemies: vec![
                "MelvorBase:TrainingDummy".into(),
                "MelvorBase:TrainingDummyTwo".into(),
            ],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.slayer_masters.insert(
        "MelvorBase:TestMaster".into(),
        SlayerMaster {
            id: "MelvorBase:TestMaster".into(),
            display_name: "Test Master".into(),
            icon: String::new(),
            areas: vec!["MelvorBase:SlayerYard".into()],
            unlock_requirements: vec![],
            base_task_length: 1,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 0,
            },
            block_slots: vec![],
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 0,
            },
            reward_currency: "MelvorBase:SlayerCoins".into(),
        },
    );

    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:TestSword".into());
    loadout.attack_stance = Some("MelvorBase:Stab".into());

    let mut profile = combat_profile(50);
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), loadout);
    profile.slayer_preferences.masters.insert(
        "MelvorBase:TestMaster".into(),
        SlayerMasterConfig {
            auto_slayer: false,
            ..SlayerMasterConfig::default()
        },
    );

    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        enforce_auto_slayer: true,
        fresh_slayer_tasks: true,
        ..CombatSimConfig::default()
    };

    let mut hit_off_task = false;
    for seed in 1u64..32 {
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
        let out = run_slayer_master_trial(
            &catalog,
            &profile,
            "MelvorBase:TestMaster",
            SlayerStopCondition::Kills(50),
            None,
            &cfg,
            &mut rng,
        );
        assert!(
            out.slayer_task_update.is_none(),
            "seed={seed}: fresh_slayer_tasks=true must never populate slayer_task_update, got {:?}",
            out.slayer_task_update
        );
        if out.tasks_completed == 1 && out.total_kills == 50 {
            hit_off_task = true;
        }
    }
    assert!(
        hit_off_task,
        "Expected at least one seed to roll a different next enemy and continue off-task"
    );
}

/// Regression 8 (`combat/cache.rs:1538-1577, 1742, 1763-1812` from #66):
/// `hash_env` / `hash_equipment_unlocks` must:
/// 1. Disable `statistic_inputs` projection when `unmodeled_schema_warnings` is non-empty or
///    `profile.schema_version != PROFILE_SCHEMA_VERSION`.
/// 2. Include `mastery_guild_bonuses` / `items` equipment/toolbelt unlock groups in
///    `hash_equipment_unlocks`.
/// 3. Include `farming.bonus_ticks_left`, legacy `!has_any_skill_toolbelts()`
///    `equipped_toolbelt_items`, and canonicalize `current_hp` (`-0.0` == `0.0`).
#[test]
fn combat_cache_env_hash_guards_schema_warnings_unlocks_farming_and_current_hp() {
    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..CombatSimConfig::default()
    };
    let loadout = SkillLoadout {
        equipment: BTreeMap::from([("MelvorBase:Weapon".into(), "MelvorBase:TestSword".into())]),
        attack_stance: Some("MelvorBase:Stab".into()),
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:TestFood",
            DepletionMode::Infinite,
        )),
        ..SkillLoadout::default()
    };

    // (a) `farming.bonus_ticks_left`, legacy `equipped_toolbelt_items`, and canonical `current_hp`
    {
        let base_prof = combat_profile(50);
        let mask =
            ActiveConsumableMask::initial(&GameCatalog::default(), &base_prof, &loadout, &cfg);
        let base_key = build_bracket_key(&base_prof, &loadout, &mask, "e", None, false, &cfg);

        let mut bonus_prof = base_prof.clone();
        bonus_prof
            .farming
            .bonus_ticks_left
            .insert("MelvorBase:Plot1".into(), 1200);
        let bonus_key = build_bracket_key(&bonus_prof, &loadout, &mask, "e", None, false, &cfg);
        assert_ne!(
            base_key.env_hash, bonus_key.env_hash,
            "farming.bonus_ticks_left must affect combat env_hash"
        );

        let mut legacy_tb_prof = base_prof.clone();
        legacy_tb_prof
            .equipped_toolbelt_items
            .insert("MelvorBase:Rake".into(), 1);
        let legacy_tb_key =
            build_bracket_key(&legacy_tb_prof, &loadout, &mask, "e", None, false, &cfg);
        assert_ne!(
            base_key.env_hash, legacy_tb_key.env_hash,
            "legacy equipped_toolbelt_items must affect env_hash when !has_any_skill_toolbelts()"
        );

        let mut neg_zero_prof = base_prof.clone();
        neg_zero_prof.current_hp = Some(-0.0);
        let mut pos_zero_prof = base_prof.clone();
        pos_zero_prof.current_hp = Some(0.0);
        let k_neg = build_bracket_key(&neg_zero_prof, &loadout, &mask, "e", None, false, &cfg);
        let k_pos = build_bracket_key(&pos_zero_prof, &loadout, &mask, "e", None, false, &cfg);
        assert_eq!(
            k_neg.env_hash, k_pos.env_hash,
            "current_hp must canonicalize -0.0 and +0.0 identically"
        );
    }

    // (b) `unmodeled_schema_warnings` and `schema_version` mismatch disable `statistic_inputs` projection
    {
        let mut catalog = base_combat_catalog();
        let dummy = catalog.enemies.get_mut("MelvorBase:TrainingDummy").unwrap();
        dummy.levels.insert("MelvorBase:Hitpoints".into(), 1);
        dummy
            .stats
            .stats
            .insert("MelvorBase:AttackInterval".into(), 60_000.0);
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);
        catalog.unmodeled_schema_warnings.push(SchemaWarning {
            kind: SchemaWarningKind::UnknownRequirement,
            path: "test".into(),
            key: "test:warn".into(),
            detail: "synthetic schema warning".into(),
        });

        let cache = MicroBracketCache::new();
        let mut p1 = combat_profile(50);
        p1.set_item_statistic("MelvorBase:UnindexedStat", "MelvorBase:TestSword", 1.0);
        let mut p2 = combat_profile(50);
        p2.set_item_statistic("MelvorBase:UnindexedStat", "MelvorBase:TestSword", 99.0);

        let mut s1 = CombatSessionState::new(&catalog, &p1, &loadout, 500, &cfg);
        let mut s2 = CombatSessionState::new(&catalog, &p2, &loadout, 500, &cfg);
        let e1 = cache
            .get_or_populate(
                &catalog,
                &mut s1,
                "MelvorBase:TrainingDummy",
                None,
                false,
                &cfg,
            )
            .expect("entry 1");
        let e2 = cache
            .get_or_populate(
                &catalog,
                &mut s2,
                "MelvorBase:TrainingDummy",
                None,
                false,
                &cfg,
            )
            .expect("entry 2");
        assert!(
            !std::sync::Arc::ptr_eq(&e1, &e2),
            "unmodeled_schema_warnings must disable statistic_inputs projection and avoid stale hit"
        );

        // Clean catalog + mismatched schema_version must also disable projection
        catalog.unmodeled_schema_warnings.clear();
        let cache_ver = MicroBracketCache::new();
        p1.schema_version = mi2_data::profile::PROFILE_SCHEMA_VERSION + 1;
        p2.schema_version = mi2_data::profile::PROFILE_SCHEMA_VERSION + 1;
        let mut sv1 = CombatSessionState::new(&catalog, &p1, &loadout, 500, &cfg);
        let mut sv2 = CombatSessionState::new(&catalog, &p2, &loadout, 500, &cfg);
        let ev1 = cache_ver
            .get_or_populate(
                &catalog,
                &mut sv1,
                "MelvorBase:TrainingDummy",
                None,
                false,
                &cfg,
            )
            .expect("ver entry 1");
        let ev2 = cache_ver
            .get_or_populate(
                &catalog,
                &mut sv2,
                "MelvorBase:TrainingDummy",
                None,
                false,
                &cfg,
            )
            .expect("ver entry 2");
        assert!(
            !std::sync::Arc::ptr_eq(&ev1, &ev2),
            "mismatched profile.schema_version must disable statistic_inputs projection"
        );
    }

    // (c) `hash_equipment_unlocks` must include `mastery_guild_bonuses` ToolbeltItemEquipped gates
    {
        let mut catalog = base_combat_catalog();
        let dummy = catalog.enemies.get_mut("MelvorBase:TrainingDummy").unwrap();
        dummy.levels.insert("MelvorBase:Hitpoints".into(), 1);
        dummy
            .stats
            .stats
            .insert("MelvorBase:AttackInterval".into(), 60_000.0);
        catalog.mastery_guild_bonuses.insert(
            "MelvorBase:ToolGatedBonus".into(),
            MasteryGuildBonus {
                id: "MelvorBase:ToolGatedBonus".into(),
                display_name: "Tool Gated Bonus".into(),
                skill_id: Some("MelvorBase:Mining".into()),
                custom_description: None,
                rewards: MasteryGuildBonusRewards::default(),
                requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::ToolbeltItemEquipped {
                        skill_id: "MelvorBase:Mining".into(),
                        item_id: "MelvorBase:MagicPick".into(),
                        quantity: 1,
                    },
                }],
            },
        );
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let cache = MicroBracketCache::new();
        let mut p_without = combat_profile(50);
        p_without
            .mastery_guild_bonuses
            .insert("MelvorBase:ToolGatedBonus".into());
        p_without.skill_loadouts.insert(
            "MelvorBase:Mining".into(),
            SkillLoadout {
                toolbelt: BTreeMap::from([(
                    "MelvorBase:PickSlot".into(),
                    "MelvorBase:BronzePick".into(),
                )]),
                ..SkillLoadout::default()
            },
        );
        let mut p_with = p_without.clone();
        p_with.skill_loadouts.insert(
            "MelvorBase:Mining".into(),
            SkillLoadout {
                toolbelt: BTreeMap::from([(
                    "MelvorBase:PickSlot".into(),
                    "MelvorBase:MagicPick".into(),
                )]),
                ..SkillLoadout::default()
            },
        );

        let mut s_without = CombatSessionState::new(&catalog, &p_without, &loadout, 500, &cfg);
        let mut s_with = CombatSessionState::new(&catalog, &p_with, &loadout, 500, &cfg);
        let e_without = cache
            .get_or_populate(
                &catalog,
                &mut s_without,
                "MelvorBase:TrainingDummy",
                None,
                false,
                &cfg,
            )
            .expect("entry without");
        let e_with = cache
            .get_or_populate(
                &catalog,
                &mut s_with,
                "MelvorBase:TrainingDummy",
                None,
                false,
                &cfg,
            )
            .expect("entry with");
        assert!(
            !std::sync::Arc::ptr_eq(&e_without, &e_with),
            "mastery_guild_bonuses ToolbeltItemEquipped gate must partition MicroBracketCache"
        );
    }

    // (d) #72: Crossing 0 <-> >0 stock for a shared `MelvorBase:Farming` consumable via
    // `sync_pool_stock` + `flush_profile_stocks` must invalidate `session.cached_env_hash`
    // so `MicroBracketCache` does not serve a stale pre-depletion bracket entry.
    {
        let mut catalog = base_combat_catalog();
        let dummy = catalog.enemies.get_mut("MelvorBase:TrainingDummy").unwrap();
        dummy.levels.insert("MelvorBase:Hitpoints".into(), 1);
        dummy
            .stats
            .stats
            .insert("MelvorBase:AttackInterval".into(), 60_000.0);
        catalog.items.insert(
            "MelvorBase:SharedPotion".into(),
            mk_item("MelvorBase:SharedPotion", "Shared Potion"),
        );
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let mut profile = combat_profile(50);
        profile
            .owned_pool
            .set_consumable_quantity("MelvorBase:SharedPotion", 1);
        profile.skill_loadouts.insert(
            "MelvorBase:Farming".into(),
            SkillLoadout {
                potion: Some(ConsumableSlotConfig::new(
                    "MelvorBase:SharedPotion",
                    DepletionMode::Deplete,
                )),
                ..SkillLoadout::default()
            },
        );

        let cache = MicroBracketCache::new();
        let mut session = CombatSessionState::new(&catalog, &profile, &loadout, 500, &cfg);
        let e_before = cache
            .get_or_populate(
                &catalog,
                &mut session,
                "MelvorBase:TrainingDummy",
                None,
                false,
                &cfg,
            )
            .expect("entry before depletion");

        // Deplete shared Farming potion stock to 0 (mimicking combat consumption + flush).
        session.sync_pool_stock("MelvorBase:SharedPotion", 0);
        // Simulate a combat loadout mask change (`invalidate_loadout_snapshots` preserves cached_env_hash),
        // or direct lookup after stock hits 0: `flush_profile_stocks` must drop cached_env_hash!
        let e_after = cache
            .get_or_populate(
                &catalog,
                &mut session,
                "MelvorBase:TrainingDummy",
                None,
                false,
                &cfg,
            )
            .expect("entry after depletion");
        assert!(
            !std::sync::Arc::ptr_eq(&e_before, &e_after),
            "Depleting a shared Farming consumable to 0 must invalidate session.cached_env_hash"
        );
    }
}

/// Regression 9 (Wave 3 R04-F1 — `stats.rs:1877`): Prayer-scoped `LocalContext: { "Prayer": "PrayerA" }`
/// must NOT leak into a per-prayer query explicitly targeting `PrayerB` when both prayers are active.
#[test]
fn r04_f1_prayer_scoped_modifier_does_not_leak_to_other_active_prayers() {
    let mut catalog = base_combat_catalog();
    catalog.skills.insert(
        "MelvorBase:Prayer".into(),
        mk_skill("MelvorBase:Prayer", "Prayer", true),
    );
    for (slot_id, ptype) in [
        ("MelvorBase:PrayerSlot1", "MelvorBase:Offensive"),
        ("MelvorBase:PrayerSlot2", "MelvorBase:Defensive"),
    ] {
        catalog.prayer_slots.insert(
            slot_id.into(),
            PrayerSlot {
                id: slot_id.into(),
                fits_type: ptype.into(),
                unlock_requirements: vec![],
            },
        );
    }
    for (pid, slot) in [
        ("MelvorBase:PrayerA", "MelvorBase:Offensive"),
        ("MelvorBase:PrayerB", "MelvorBase:Defensive"),
    ] {
        catalog.prayers.insert(
            pid.into(),
            Prayer {
                id: pid.into(),
                display_name: pid.into(),
                icon: String::new(),
                fits_in_slot: slot.into(),
                bonuses: None,
                cost: CurrencyQty {
                    currency_id: "MelvorBase:PrayerPoints".into(),
                    quantity: 10,
                },
                consumes_on: None,
                unlock_requirements: vec![],
            },
        );
    }
    // Equip a weapon giving `-5 FlatPrayerCost` scoped specifically to `MelvorBase:PrayerA`.
    catalog
        .items
        .get_mut("MelvorBase:TestSword")
        .unwrap()
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .bonuses = Some(ModifierBundle {
        component: vec![comp_mod(
            "MelvorBase:Prayer",
            "FlatPrayerCost",
            -5.0,
            Some(json!({ "Prayer": "MelvorBase:PrayerA" })),
        )],
        ..Default::default()
    });

    let mut profile = combat_profile(50);
    profile.set_skill_level("MelvorBase:Prayer", 50);
    let loadout = SkillLoadout {
        equipment: BTreeMap::from([("MelvorBase:Weapon".into(), "MelvorBase:TestSword".into())]),
        prayers: BTreeMap::from([
            ("MelvorBase:PrayerSlot1".into(), "MelvorBase:PrayerA".into()),
            ("MelvorBase:PrayerSlot2".into(), "MelvorBase:PrayerB".into()),
        ]),
        ..SkillLoadout::default()
    };

    let mut ctx_a = ModifierContext::for_combat();
    ctx_a.prayer_id = Some("MelvorBase:PrayerA".into());
    let agg_a = aggregate_stats(&catalog, &profile, &loadout, &ctx_a);
    assert!(
        (agg_a.component_value("MelvorBase:Prayer", "FlatPrayerCost") - (-5.0)).abs() < 1e-9,
        "PrayerA query must receive its PrayerA-scoped discount"
    );

    let mut ctx_b = ModifierContext::for_combat();
    ctx_b.prayer_id = Some("MelvorBase:PrayerB".into());
    let agg_b = aggregate_stats(&catalog, &profile, &loadout, &ctx_b);
    assert!(
        agg_b
            .component_value("MelvorBase:Prayer", "FlatPrayerCost")
            .abs()
            < 1e-9,
        "PrayerB query must NOT receive PrayerA's scoped modifier even when PrayerA is also active"
    );
}

/// Regression 10 (Wave 3 R05-F3 — `combat/effects.rs` + `combat/tick.rs`):
/// A 1-proc (or final-proc) DoT/Bleed must still apply its own stat modifiers (e.g.
/// `PercentDamageTaken: +1.0`) when resolving its final proc before removal.
#[test]
fn r05_f3_final_dot_proc_retains_own_modifiers_before_removal() {
    let mut catalog = base_combat_catalog();
    let dot: CombatEffectDef = serde_json::from_value(json!({
        "id": "MelvorBase:OneProcVulnBurn",
        "display_name": "One-Proc Vuln Burn",
        "icon": "",
        "is_positive": false,
        "max_stacks": 1,
        "default_stacks_to_add": 1,
        "proc_interval": 1000.0,
        "proc_count": 1,
        "damage_per_proc": {
            "Character": "Source",
            "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 100 } }
        },
        "modifiers": [
            comp_mod(
                "MelvorBase:Character",
                "PercentDamageTaken",
                1.0,
                Some(json!({ "Component": { "Entity": "Placeholder:Placeholder", "Component": "Placeholder" } }))
            )
        ]
    }))
    .unwrap();
    catalog.damage_over_time_effects.insert(dot.id.clone(), dot);
    catalog.combat_passives.insert(
        "MelvorBase:ApplyOneProcBurn".into(),
        CombatPassive {
            id: "MelvorBase:ApplyOneProcBurn".into(),
            display_name: "Apply One-Proc Burn".into(),
            modifiers: ModifierBundle {
                combat_effect: vec![json!({
                    "Character": { "Entity": "MelvorBase:Combat", "Component": "Enemy" },
                    "Modifier": {
                        "Effect": { "Type": "MelvorBase:DamageOverTime", "Data": { "Effect": "MelvorBase:OneProcVulnBurn", "Configuration": { "StacksToAdd": 1 } } },
                        "Trigger": { "Type": "MelvorBase:AtStartOfFight", "Data": {} },
                        "AppliesTo": "Target"
                    },
                    "Chance": 1.0
                })],
                ..Default::default()
            },
        },
    );
    let enemy = catalog.enemies.get_mut("MelvorBase:TrainingDummy").unwrap();
    enemy.passives.push("MelvorBase:ApplyOneProcBurn".into());
    enemy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 60_000.0);

    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..CombatSimConfig::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(301);
    let out = simulate_combat_trial_with_config(
        &catalog,
        &combat_profile(50),
        &SkillLoadout::default(),
        &CombatTarget::Enemy("MelvorBase:TrainingDummy".into()),
        CombatStopCondition::DurationHours(5.0 / 3600.0),
        None,
        &cfg,
        &mut rng,
    );
    assert_eq!(
        out.total_damage_taken_by_player, 200,
        "1-proc DoT (100 raw with +100% PercentDamageTaken) must deal 200, not 100"
    );
}

/// Regression 11 (Wave 3 R05-F4 — `combat/tick.rs:9852`):
/// Applying a DoT with `should_interrupt_turn: true` to a Stunned character must NOT
/// overwrite `TurnActionState::Stunned` with `TurnActionState::Attack`.
#[test]
fn r05_f4_interrupt_turn_dot_does_not_overwrite_stunned_state() {
    let mut catalog = base_combat_catalog();
    let stun: CombatEffectDef = serde_json::from_value(json!({
        "id": "MelvorBase:OpeningStun",
        "display_name": "Opening Stun",
        "icon": "",
        "is_positive": false,
        "default_turns": 2,
        "modifiers": []
    }))
    .unwrap();
    catalog.stun_effects.insert(stun.id.clone(), stun);
    let interrupt_dot: CombatEffectDef = serde_json::from_value(json!({
        "id": "MelvorBase:InterruptBurn",
        "display_name": "Interrupt Burn",
        "icon": "",
        "is_positive": false,
        "max_stacks": 1,
        "default_stacks_to_add": 1,
        "proc_interval": 1000.0,
        "proc_count": 1,
        "should_interrupt_turn": true,
        "damage_per_proc": {
            "Character": "Source",
            "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 5 } }
        },
        "modifiers": []
    }))
    .unwrap();
    catalog
        .damage_over_time_effects
        .insert(interrupt_dot.id.clone(), interrupt_dot);

    catalog.combat_passives.insert(
        "MelvorBase:StartStun".into(),
        CombatPassive {
            id: "MelvorBase:StartStun".into(),
            display_name: "Start Stun".into(),
            modifiers: ModifierBundle {
                combat_effect: vec![json!({
                    "Character": { "Entity": "MelvorBase:Combat", "Component": "Enemy" },
                    "Modifier": {
                        "Effect": { "Type": "MelvorBase:Stun", "Data": { "Effect": "MelvorBase:OpeningStun", "Configuration": { "Turns": 2 } } },
                        "Trigger": { "Type": "MelvorBase:AtStartOfFight", "Data": {} },
                        "AppliesTo": "Target"
                    },
                    "Chance": 1.0
                })],
                ..Default::default()
            },
        },
    );
    let mut interrupt_poke = fixed_attack("MelvorBase:InterruptPoke", 1);
    interrupt_poke.on_hit_effects.push(json!({
        "Effect": { "Type": "MelvorBase:DamageOverTime", "Data": { "Effect": "MelvorBase:InterruptBurn", "Configuration": { "StacksToAdd": 1 } } },
        "AppliesTo": "Target",
        "Chance": 1.0
    }));
    catalog
        .attacks
        .insert(interrupt_poke.id.clone(), interrupt_poke);
    let enemy = catalog.enemies.get_mut("MelvorBase:TrainingDummy").unwrap();
    enemy.passives.push("MelvorBase:StartStun".into());
    enemy.attacks = vec![AttackChance {
        attack_id: "MelvorBase:InterruptPoke".into(),
        chance: 1.0,
    }];
    // Enemy hits at t = 3.5s (0.5s after 3s spawn), while player is mid-stun (sword interval = 1s,
    // 2 stun turns take 2.0s -> player cannot attack until t >= 6.0s!).
    enemy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 500.0);

    let loadout = SkillLoadout {
        equipment: BTreeMap::from([("MelvorBase:Weapon".into(), "MelvorBase:TestSword".into())]),
        attack_stance: Some("MelvorBase:Stab".into()),
        ..SkillLoadout::default()
    };
    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..CombatSimConfig::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(302);
    // Stop at 5.2s (spawn 3s + 2.2s): 2 stun turns end at 5.0s, first attack starts at 5.0s and fires at 6.0s -> 0 attacks!
    let out = simulate_combat_trial_with_config(
        &catalog,
        &combat_profile(50),
        &loadout,
        &CombatTarget::Enemy("MelvorBase:TrainingDummy".into()),
        CombatStopCondition::DurationHours(5.2 / 3600.0),
        None,
        &cfg,
        &mut rng,
    );
    assert!(out.enemy_attacks_performed >= 1);
    assert_eq!(
        out.player_attacks_performed, 0,
        "Interrupt-turn DoT must NOT overwrite Player's active Stunned state with an Attack turn"
    );
}

/// Regression 12 (Wave 3 R05-F5 — `combat/tick.rs:6725, 6815`):
/// Spawn-phase Auto-Eat `FoodEaten` triggers must NOT apply `TargetChar` effects onto the
/// not-yet-spawned next enemy, and any `SelfChar` Stun applied during spawn must synchronize
/// `player_turn` to `Stunned` when `StartFighting()` begins.
#[test]
fn r05_f5_spawn_phase_food_eaten_does_not_leak_enemy_effects_and_syncs_stun() {
    let mut catalog = base_combat_catalog();
    let long_dot: CombatEffectDef = serde_json::from_value(json!({
        "id": "MelvorBase:LingeringBurn",
        "display_name": "Lingering Burn",
        "icon": "",
        "is_positive": false,
        "max_stacks": 1,
        "default_stacks_to_add": 1,
        "proc_interval": 6000.0,
        "proc_count": 1,
        "damage_per_proc": {
            "Character": "Source",
            "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 80 } }
        },
        "modifiers": []
    }))
    .unwrap();
    catalog
        .damage_over_time_effects
        .insert(long_dot.id.clone(), long_dot);
    let leaked_curse: CombatEffectDef = serde_json::from_value(json!({
        "id": "MelvorBase:LeakedCurse",
        "display_name": "Leaked Curse",
        "icon": "",
        "is_positive": false,
        "default_turns": 5,
        "modifiers": []
    }))
    .unwrap();
    catalog
        .turn_counting_effects
        .insert(leaked_curse.id.clone(), leaked_curse);
    let self_stun: CombatEffectDef = serde_json::from_value(json!({
        "id": "MelvorBase:FoodBrainFreeze",
        "display_name": "Food Brain Freeze",
        "icon": "",
        "is_positive": false,
        "default_turns": 2,
        "modifiers": []
    }))
    .unwrap();
    catalog.stun_effects.insert(self_stun.id.clone(), self_stun);

    // Weapon grants a guaranteed 1-hit kill at t=4.0s + `FoodEaten` triggers (one targeting Enemy,
    // one stunning Player) so LingeringBurn's 1.5s proc at t=4.5s lands strictly inside Fight 2's spawn.
    let one_shot = fixed_attack("MelvorBase:GuaranteedOneShot", 500);
    catalog.attacks.insert(one_shot.id.clone(), one_shot);
    let sword_eq = catalog
        .items
        .get_mut("MelvorBase:TestSword")
        .unwrap()
        .capabilities
        .equipment
        .as_mut()
        .unwrap();
    sword_eq.attacks = vec![AttackChance {
        attack_id: "MelvorBase:GuaranteedOneShot".into(),
        chance: 1.0,
    }];
    sword_eq.bonuses = Some(ModifierBundle {
        combat_effect: vec![
            json!({
                "Character": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                "Modifier": {
                    "Effect": { "Type": "MelvorBase:TurnCounting", "Data": { "Effect": "MelvorBase:LeakedCurse", "Configuration": { "Turns": 5 } } },
                    "Trigger": { "Type": "MelvorBase:FoodEaten", "Data": { "IsAutoEat": true } },
                    "AppliesTo": "Target"
                },
                "Chance": 1.0
            }),
            json!({
                "Character": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                "Modifier": {
                    "Effect": { "Type": "MelvorBase:Stun", "Data": { "Effect": "MelvorBase:FoodBrainFreeze", "Configuration": { "Turns": 2 } } },
                    "Trigger": { "Type": "MelvorBase:FoodEaten", "Data": { "IsAutoEat": true } },
                    "AppliesTo": "Self"
                },
                "Chance": 1.0
            }),
        ],
        ..Default::default()
    });

    // Enemy dies on 1 hit after applying LingeringBurn at fight start -> LingeringBurn ticks
    // during spawn countdown of enemy #2, triggering Auto-Eat during spawn!
    catalog.combat_passives.insert(
        "MelvorBase:StartLingeringBurn".into(),
        CombatPassive {
            id: "MelvorBase:StartLingeringBurn".into(),
            display_name: "Start Lingering Burn".into(),
            modifiers: ModifierBundle {
                combat_effect: vec![json!({
                    "Character": { "Entity": "MelvorBase:Combat", "Component": "Enemy" },
                    "Modifier": {
                        "Effect": { "Type": "MelvorBase:DamageOverTime", "Data": { "Effect": "MelvorBase:LingeringBurn", "Configuration": { "StacksToAdd": 1 } } },
                        "Trigger": { "Type": "MelvorBase:AtStartOfFight", "Data": {} },
                        "AppliesTo": "Target"
                    },
                    "Chance": 1.0
                })],
                ..Default::default()
            },
        },
    );
    let enemy = catalog.enemies.get_mut("MelvorBase:TrainingDummy").unwrap();
    enemy.levels.insert("MelvorBase:Hitpoints".into(), 1); // 10 HP -> dies on 1st sword hit
    enemy.passives.push("MelvorBase:StartLingeringBurn".into());
    enemy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 60_000.0);

    // HP Lv 10 = 100 HP, Auto-Eat tier 1 (40% = 40 HP): first LingeringBurn proc deals 80 -> HP drops to 20 -> Auto-Eat fires during spawn of fight 2!
    let mut profile = combat_profile(10);
    profile.set_shop_purchase("MelvorBase:AutoEatTier1", 1);
    let loadout = SkillLoadout {
        equipment: BTreeMap::from([("MelvorBase:Weapon".into(), "MelvorBase:TestSword".into())]),
        attack_stance: Some("MelvorBase:Stab".into()),
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:TestFood",
            DepletionMode::Infinite,
        )),
        ..SkillLoadout::default()
    };
    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..CombatSimConfig::default()
    };

    // Fight 1: 3s spawn + 5s kill = 8s. Fight 2 spawn: 8s..11s; LingeringBurn (6s interval) procs
    // at t=9s strictly during Fight 2's spawn, triggering Auto-Eat (must skip TargetChar LeakedCurse
    // and apply SelfChar FoodBrainFreeze Stun 2 turns). Fight 2 starts at t=11s: an unstunned player
    // would kill Enemy #2 at t=16s, whereas a properly synced Stun keeps kills == 1 at t=16.5s!
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(303);
    let out = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:TrainingDummy".into()),
        CombatStopCondition::DurationHours(16.5 / 3600.0),
        None,
        &cfg,
        &mut rng,
    );
    assert!(
        out.auto_eat_triggers >= 1,
        "Auto-Eat must trigger during spawn"
    );
    assert_eq!(
        out.effects_applied
            .get("MelvorBase:LeakedCurse")
            .copied()
            .unwrap_or(0),
        0,
        "Spawn-phase FoodEaten must NOT apply TargetChar effects to the next enemy (kills={}, ae={}, atk={}, iv={}, effs={:?})",
        out.kills,
        out.auto_eat_triggers,
        out.player_attacks_performed,
        out.encounter_summary
            .as_ref()
            .map_or(0.0, |s| s.player_snapshot.attack_interval_ms),
        out.effects_applied,
    );
    assert!(
        out.effects_applied
            .get("MelvorBase:FoodBrainFreeze")
            .copied()
            .unwrap_or(0)
            >= 1,
        "Spawn-phase FoodEaten SelfChar Stun should apply to player"
    );
    assert_eq!(
        out.kills, 1,
        "Spawn-phase Stun must keep player stunned at StartFighting() so kill #2 cannot land at t=8.0s"
    );
}

/// Regression 13 (Wave 3 R05-F6 — `combat/tick.rs:11450-11490`):
/// Rolling `MelvorBase:Ammo` on unprotected death must penalize the `Ammo`-slot item (not a
/// throwing weapon equipped in `Weapon`), and when quantity gear hits 0 stock it must update
/// `mask.ammo_active`/`depleted_items` and invalidate cached snapshots for subsequent fights.
#[test]
fn r05_f6_unprotected_death_penalty_quantity_gear_depletion_and_ammo_slot_targeting() {
    let mut catalog = base_combat_catalog();
    catalog.equipment_slots.insert(
        "MelvorBase:Weapon".into(),
        EquipmentSlot {
            id: "MelvorBase:Weapon".into(),
            display_name: "Weapon".into(),
            fits_type: "MelvorBase:ThrowingWeapon".into(),
            unlock_requirements: vec![],
        },
    );
    catalog.equipment_slots.insert(
        "MelvorBase:Ammo".into(),
        EquipmentSlot {
            id: "MelvorBase:Ammo".into(),
            display_name: "Ammo".into(),
            fits_type: "MelvorBase:Arrows".into(),
            unlock_requirements: vec![],
        },
    );
    let mut knife = mk_item("MelvorBase:ThrowKnife", "Throw Knife");
    knife.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:ThrowingWeapon".into(),
        occupies_slots: vec!["MelvorBase:Weapon".into()],
        requirements: vec![],
        stats: CombatStatsBlock {
            stats: BTreeMap::from([
                ("MelvorBase:AttackInterval".into(), 10_000.0),
                ("MelvorBase:RangedStrengthBonus".into(), 200.0),
            ]),
            power_ratings: BTreeMap::from([("MelvorBase:Normal".into(), 200.0)]),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: None,
        can_equip_quantity: true,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    catalog.items.insert(knife.id.clone(), knife);

    let mut arrow = mk_item("MelvorBase:IronArrow", "Iron Arrow");
    arrow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Arrows".into(),
        occupies_slots: vec!["MelvorBase:Ammo".into()],
        requirements: vec![],
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:RangedStrengthBonus".into(), 10.0)]),
            power_ratings: BTreeMap::new(),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: None,
        can_equip_quantity: true,
        attacks: vec![],
        ammo_type: Some("MelvorBase:Arrows".into()),
        consumes_on: vec![],
    });
    catalog.items.insert(arrow.id.clone(), arrow);

    // Enemy one-shots player fast so deaths happen quickly.
    let smash = fixed_attack("MelvorBase:Smash", 5000);
    catalog.attacks.insert(smash.id.clone(), smash);
    let enemy = catalog.enemies.get_mut("MelvorBase:TrainingDummy").unwrap();
    enemy.attacks = vec![AttackChance {
        attack_id: "MelvorBase:Smash".into(),
        chance: 1.0,
    }];
    enemy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 500.0);

    let mut profile = combat_profile(20);
    profile.set_skill_level("MelvorBase:Ranged", 20);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:ThrowKnife", 1);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:IronArrow", 100);

    let loadout = SkillLoadout {
        equipment: BTreeMap::from([
            ("MelvorBase:Weapon".into(), "MelvorBase:ThrowKnife".into()),
            ("MelvorBase:Ammo".into(), "MelvorBase:IronArrow".into()),
        ]),
        attack_stance: Some("MelvorBase:Accurate".into()),
        ..SkillLoadout::default()
    };
    let cfg = CombatSimConfig {
        stop_on_death: false,
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..CombatSimConfig::default()
    };

    // Run enough deaths to hit both slots: IronArrow must be lost when Ammo slot rolls, AND
    // once ThrowKnife hits 0 stock on death, final_stats must drop its +200 RangedStrengthBonus.
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(304);
    let out = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:TrainingDummy".into()),
        CombatStopCondition::DurationHours(120.0 / 3600.0),
        None,
        &cfg,
        &mut rng,
    );
    assert!(out.deaths >= 10);
    assert!(
        out.items_lost_on_death
            .get("MelvorBase:IronArrow")
            .copied()
            .unwrap_or(0)
            > 0,
        "Rolling Ammo slot on death must penalize IronArrow in Ammo slot, not ThrowKnife in Weapon"
    );
    assert_eq!(
        out.items_lost_on_death
            .get("MelvorBase:ThrowKnife")
            .copied()
            .unwrap_or(0),
        1,
        "1 ThrowKnife should be lost once when Weapon slot rolls"
    );
    let summary = out.encounter_summary.as_ref().expect("summary");
    assert!(
        summary.player_snapshot.max_hit < 100,
        "After 1-stock quantity ThrowKnife drops to 0 on death, stale snapshot must be invalidated (max_hit={})",
        summary.player_snapshot.max_hit
    );
}

/// Regression 14 (Wave 3 R06-F1 P0 — `combat/cache.rs`):
/// 1. `mastery_guild_bonuses` `ToolbeltItemEquipped` gates must partition `MicroBracketCache`
///    EVEN WHEN `cfg.ignore_unlock_requirements == true` (since `stats.rs` checks them unconditionally).
/// 2. Crossing a `quantity > 1` `EquipmentItemEquipped` threshold via stock consumption must
///    invalidate `cached_env_hash` and drop out of stale `MicroBracketCache` entries.
#[test]
fn r06_f1_cache_unconditional_unlocks_under_ignore_unlock_reqs_and_qty_gt1_gate() {
    let loadout = SkillLoadout {
        equipment: BTreeMap::from([("MelvorBase:Weapon".into(), "MelvorBase:TestSword".into())]),
        attack_stance: Some("MelvorBase:Stab".into()),
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:TestFood",
            DepletionMode::Infinite,
        )),
        ..SkillLoadout::default()
    };

    // (a) Unconditional mastery_guild_bonuses gate under `ignore_unlock_requirements == true`
    {
        let mut catalog = base_combat_catalog();
        let dummy = catalog.enemies.get_mut("MelvorBase:TrainingDummy").unwrap();
        dummy.levels.insert("MelvorBase:Hitpoints".into(), 1);
        dummy
            .stats
            .stats
            .insert("MelvorBase:AttackInterval".into(), 60_000.0);
        catalog.mastery_guild_bonuses.insert(
            "MelvorBase:UncondToolBonus".into(),
            MasteryGuildBonus {
                id: "MelvorBase:UncondToolBonus".into(),
                display_name: "Uncond Tool Bonus".into(),
                skill_id: Some("MelvorBase:Mining".into()),
                custom_description: None,
                rewards: MasteryGuildBonusRewards::default(),
                requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::ToolbeltItemEquipped {
                        skill_id: "MelvorBase:Mining".into(),
                        item_id: "MelvorBase:DragonPick".into(),
                        quantity: 1,
                    },
                }],
            },
        );
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let cfg = CombatSimConfig {
            progression_mode: ProgressionMode::FrozenSnapshot,
            ignore_unlock_requirements: true,
            ..CombatSimConfig::default()
        };
        let cache = MicroBracketCache::new();
        let mut p_off = combat_profile(50);
        p_off
            .mastery_guild_bonuses
            .insert("MelvorBase:UncondToolBonus".into());
        p_off.skill_loadouts.insert(
            "MelvorBase:Mining".into(),
            SkillLoadout {
                toolbelt: BTreeMap::from([(
                    "MelvorBase:PickSlot".into(),
                    "MelvorBase:BronzePick".into(),
                )]),
                ..SkillLoadout::default()
            },
        );
        let mut p_on = p_off.clone();
        p_on.skill_loadouts.insert(
            "MelvorBase:Mining".into(),
            SkillLoadout {
                toolbelt: BTreeMap::from([(
                    "MelvorBase:PickSlot".into(),
                    "MelvorBase:DragonPick".into(),
                )]),
                ..SkillLoadout::default()
            },
        );

        let mut s_off = CombatSessionState::new(&catalog, &p_off, &loadout, 500, &cfg);
        let mut s_on = CombatSessionState::new(&catalog, &p_on, &loadout, 500, &cfg);
        let e_off = cache
            .get_or_populate(
                &catalog,
                &mut s_off,
                "MelvorBase:TrainingDummy",
                None,
                false,
                &cfg,
            )
            .expect("entry off");
        let e_on = cache
            .get_or_populate(
                &catalog,
                &mut s_on,
                "MelvorBase:TrainingDummy",
                None,
                false,
                &cfg,
            )
            .expect("entry on");
        assert!(
            !std::sync::Arc::ptr_eq(&e_off, &e_on),
            "mastery_guild_bonuses ToolbeltItemEquipped gate must partition cache even when ignore_unlock_requirements == true"
        );
    }

    // (b) Crossing a `quantity > 1` `EquipmentItemEquipped` threshold via `sync_pool_stock`
    {
        let mut catalog = base_combat_catalog();
        let dummy = catalog.enemies.get_mut("MelvorBase:TrainingDummy").unwrap();
        dummy.levels.insert("MelvorBase:Hitpoints".into(), 1);
        dummy
            .stats
            .stats
            .insert("MelvorBase:AttackInterval".into(), 60_000.0);
        let mut stack_item = mk_item("MelvorBase:StackShard", "Stack Shard");
        stack_item.capabilities.equipment = Some(EquipmentCapability {
            equipment_type: "MelvorBase:Ammo".into(),
            occupies_slots: vec!["MelvorBase:Ammo".into()],
            requirements: vec![],
            stats: CombatStatsBlock::default(),
            bonuses: None,
            can_equip_quantity: true,
            attacks: vec![],
            ammo_type: Some("MelvorBase:Arrows".into()),
            consumes_on: vec![],
        });
        catalog.items.insert(stack_item.id.clone(), stack_item);
        catalog.mastery_guild_bonuses.insert(
            "MelvorBase:FiveShardGate".into(),
            MasteryGuildBonus {
                id: "MelvorBase:FiveShardGate".into(),
                display_name: "Five Shard Gate".into(),
                skill_id: None,
                custom_description: None,
                rewards: MasteryGuildBonusRewards::default(),
                requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::EquipmentItemEquipped {
                        item_id: "MelvorBase:StackShard".into(),
                        quantity: 5,
                    },
                }],
            },
        );
        catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);

        let mut profile = combat_profile(50);
        profile
            .mastery_guild_bonuses
            .insert("MelvorBase:FiveShardGate".into());
        profile
            .owned_pool
            .set_consumable_quantity("MelvorBase:StackShard", 6);
        let mut kit = loadout.clone();
        kit.equipment
            .insert("MelvorBase:Ammo".into(), "MelvorBase:StackShard".into());
        kit.ammo = Some(ConsumableSlotConfig::new(
            "MelvorBase:StackShard",
            DepletionMode::Deplete,
        ));
        profile
            .skill_loadouts
            .insert("MelvorBase:Combat".into(), kit.clone());

        let cfg = CombatSimConfig {
            progression_mode: ProgressionMode::FrozenSnapshot,
            ..CombatSimConfig::default()
        };
        let cache = MicroBracketCache::new();
        let mut session = CombatSessionState::new(&catalog, &profile, &kit, 500, &cfg);
        let e_above = cache
            .get_or_populate(
                &catalog,
                &mut session,
                "MelvorBase:TrainingDummy",
                None,
                false,
                &cfg,
            )
            .expect("entry above threshold");

        // Consume stock from 6 -> 4 (crossing quantity == 5 without hitting 0!)
        session.sync_pool_stock("MelvorBase:StackShard", 4);
        let e_below = cache
            .get_or_populate(
                &catalog,
                &mut session,
                "MelvorBase:TrainingDummy",
                None,
                false,
                &cfg,
            )
            .expect("entry below threshold");
        assert!(
            !std::sync::Arc::ptr_eq(&e_above, &e_below),
            "Crossing a quantity > 1 EquipmentItemEquipped gate (6 -> 4 across 5) must invalidate cached_env_hash"
        );
    }
}

/// Regression 15 (Wave 3 R06-F2 — `combat/mod.rs:1174`):
/// Active matching Slayer task + food with passive Slayer bonus must keep `food_required_by_item`
/// and `food_required` consistent both when 0 food is eaten and when Auto-Eat consumes food.
#[test]
fn r06_f2_matching_task_credit_keeps_food_required_and_by_item_consistent() {
    let mut catalog = base_combat_catalog();
    catalog
        .items
        .get_mut("MelvorBase:TestFood")
        .unwrap()
        .capabilities
        .food
        .as_mut()
        .unwrap()
        .bonuses = Some(ModifierBundle {
        component: vec![comp_mod(
            "MelvorBase:SlayerAction",
            "PercentSlayerCoins",
            0.25,
            None,
        )],
        ..Default::default()
    });
    catalog.combat_areas.insert(
        "MelvorBase:SlayerYard".into(),
        CombatArea {
            id: "MelvorBase:SlayerYard".into(),
            display_name: "Slayer Yard".into(),
            icon: String::new(),
            category: "MelvorBase:SlayerArea".into(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["MelvorBase:TrainingDummy".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.slayer_masters.insert(
        "MelvorBase:TestMaster".into(),
        SlayerMaster {
            id: "MelvorBase:TestMaster".into(),
            display_name: "Test Master".into(),
            icon: String::new(),
            areas: vec!["MelvorBase:SlayerYard".into()],
            unlock_requirements: vec![],
            base_task_length: 10,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 0,
            },
            block_slots: vec![],
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 0,
            },
            reward_currency: "MelvorBase:SlayerCoins".into(),
        },
    );

    let dummy = catalog.enemies.get_mut("MelvorBase:TrainingDummy").unwrap();
    dummy.levels.insert("MelvorBase:Hitpoints".into(), 1);
    dummy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 60_000.0);

    let mut profile = combat_profile(50);
    profile.set_shop_purchase("MelvorBase:AutoEatTier1", 1);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:TestFood", 50);
    profile.slayer_preferences.masters.insert(
        "MelvorBase:TestMaster".into(),
        SlayerMasterConfig {
            resume_current_task: true,
            current_task_enemy: Some("MelvorBase:TrainingDummy".into()),
            current_task_length: 10,
            current_task_progress: 0,
            ..SlayerMasterConfig::default()
        },
    );

    let loadout = SkillLoadout {
        equipment: BTreeMap::from([("MelvorBase:Weapon".into(), "MelvorBase:TestSword".into())]),
        attack_stance: Some("MelvorBase:Stab".into()),
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:TestFood",
            DepletionMode::Deplete,
        )),
        ..SkillLoadout::default()
    };
    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..CombatSimConfig::default()
    };

    // Case A: 0 food eaten -> passive Slayer food still requires 1 in BOTH food_required_by_item and food_required!
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(305);
    let out = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::EnemyInArea {
            enemy_id: "MelvorBase:TrainingDummy".into(),
            area_id: "MelvorBase:SlayerYard".into(),
        },
        CombatStopCondition::Kills(1),
        None,
        &cfg,
        &mut rng,
    );
    assert_eq!(out.food_consumed, 0);
    assert_eq!(
        out.food_required_by_item
            .get("MelvorBase:TestFood")
            .copied(),
        Some(1)
    );
    assert!(
        out.food_required >= 1,
        "food_required ({}) must sync with food_required_by_item (1) when passive Slayer food is required",
        out.food_required
    );
}

/// Regression 16 (Wave 3 R06-F3 + R06-F4 — `combat/dungeon.rs`, `combat/mod.rs`, `combat/slayer.rs`):
/// 1. Defeating a Dungeon's final wave boss whose Slayer coin award satisfies `TargetCurrencyQty`
///    must STILL award `dungeon_clears == 1` and roll the completion chest (`dungeon.rewards`).
/// 2. When a Dungeon's waves match two distinct active Slayer masters, `out.slayer_task_updates`
///    must preserve BOTH masters' updates without Wave 2 overwriting Wave 1.
#[test]
fn r06_f3_and_r06_f4_dungeon_final_boss_currency_clear_and_multi_master_updates() {
    let mut catalog = base_combat_catalog();
    catalog.items.insert(
        "MelvorBase:DungeonChestLoot".into(),
        mk_item("MelvorBase:DungeonChestLoot", "Dungeon Chest Loot"),
    );

    let mut enemy_a = catalog
        .enemies
        .get("MelvorBase:TrainingDummy")
        .unwrap()
        .clone();
    enemy_a.id = "MelvorBase:WaveEnemyA".into();
    enemy_a.levels.insert("MelvorBase:Hitpoints".into(), 1);
    enemy_a
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 60_000.0);
    let mut enemy_b = enemy_a.clone();
    enemy_b.id = "MelvorBase:WaveEnemyB".into();
    catalog.enemies.insert(enemy_a.id.clone(), enemy_a);
    catalog.enemies.insert(enemy_b.id.clone(), enemy_b);

    catalog.dungeons.insert(
        "MelvorBase:TwinSlayerDungeon".into(),
        Dungeon {
            id: "MelvorBase:TwinSlayerDungeon".into(),
            display_name: "Twin Slayer Dungeon".into(),
            icon: String::new(),
            category: "MelvorBase:Dungeon".into(),
            difficulty: None,
            darkness: 0,
            waves: vec![
                DungeonWave {
                    enemies: vec![DungeonWaveEnemy {
                        enemy_id: "MelvorBase:WaveEnemyA".into(),
                        weight: 1.0,
                    }],
                    count: 1,
                },
                DungeonWave {
                    enemies: vec![DungeonWaveEnemy {
                        enemy_id: "MelvorBase:WaveEnemyB".into(),
                        weight: 1.0,
                    }],
                    count: 1,
                },
            ],
            rewards: DropPool {
                fixed_items: vec![ItemRange {
                    item_id: "MelvorBase:DungeonChestLoot".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                }],
                ..DropPool::default()
            },
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );

    for (area_id, enemy_id, master_id, currency_id) in [
        (
            "MelvorBase:AreaA",
            "MelvorBase:WaveEnemyA",
            "MelvorBase:MasterA",
            "MelvorBase:SlayerCoinsA",
        ),
        (
            "MelvorBase:AreaB",
            "MelvorBase:WaveEnemyB",
            "MelvorBase:MasterB",
            "MelvorBase:SlayerCoinsB",
        ),
    ] {
        catalog.combat_areas.insert(
            area_id.into(),
            CombatArea {
                id: area_id.into(),
                display_name: area_id.into(),
                icon: String::new(),
                category: "MelvorBase:SlayerArea".into(),
                difficulty: None,
                darkness: 0,
                enemies: vec![enemy_id.into()],
                passives: vec![],
                effect: None,
                rewards: None,
                unlock_requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.slayer_masters.insert(
            master_id.into(),
            SlayerMaster {
                id: master_id.into(),
                display_name: master_id.into(),
                icon: String::new(),
                areas: vec![area_id.into()],
                unlock_requirements: vec![],
                base_task_length: 10,
                reroll_cost: CurrencyQty {
                    currency_id: currency_id.into(),
                    quantity: 0,
                },
                block_slots: vec![],
                block_cost: CurrencyQty {
                    currency_id: currency_id.into(),
                    quantity: 0,
                },
                reward_currency: currency_id.into(),
            },
        );
    }

    let mut profile = combat_profile(50);
    profile.slayer_preferences.masters.insert(
        "MelvorBase:MasterA".into(),
        SlayerMasterConfig {
            resume_current_task: true,
            current_task_enemy: Some("MelvorBase:WaveEnemyA".into()),
            current_task_length: 10,
            current_task_progress: 0,
            ..SlayerMasterConfig::default()
        },
    );
    profile.slayer_preferences.masters.insert(
        "MelvorBase:MasterB".into(),
        SlayerMasterConfig {
            resume_current_task: true,
            current_task_enemy: Some("MelvorBase:WaveEnemyB".into()),
            current_task_length: 10,
            current_task_progress: 0,
            ..SlayerMasterConfig::default()
        },
    );

    let loadout = SkillLoadout {
        equipment: BTreeMap::from([("MelvorBase:Weapon".into(), "MelvorBase:TestSword".into())]),
        attack_stance: Some("MelvorBase:Stab".into()),
        ..SkillLoadout::default()
    };
    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..CombatSimConfig::default()
    };

    // Wave 2 awards `MelvorBase:SlayerCoinsB >= 1`, satisfying TargetCurrencyQty ON the final boss!
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(306);
    let out = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Dungeon("MelvorBase:TwinSlayerDungeon".into()),
        CombatStopCondition::TargetCurrencyQty {
            currency_id: "MelvorBase:SlayerCoinsB".into(),
            quantity: 1,
        },
        None,
        &cfg,
        &mut rng,
    );

    assert_eq!(
        out.dungeon_clears, 1,
        "Final-wave boss satisfying TargetCurrencyQty must still award dungeon_clears = 1"
    );
    assert_eq!(
        out.items_looted.get("MelvorBase:DungeonChestLoot").copied(),
        Some(1),
        "Final-wave boss satisfying TargetCurrencyQty must still roll dungeon completion chest"
    );
    assert!(
        out.slayer_task_updates.contains_key("MelvorBase:MasterA")
            && out.slayer_task_updates.contains_key("MelvorBase:MasterB"),
        "Multi-master Dungeon clear must preserve BOTH MasterA and MasterB updates, got {:?}",
        out.slayer_task_updates.keys().collect::<Vec<_>>()
    );
}

/// Regression 17 (Wave 3 R06-F6 — `combat/slayer.rs:1505`):
/// When a non-Slayer combat skill (e.g. Attack) levels up mid-task in Dynamic mode and unlocks
/// equipment granting a Slayer reward bonus, subsequent kills in the SAME task must refresh
/// `kill_sl_stats` and award the unlocked bonus.
#[test]
fn r06_f6_slayer_mid_task_refreshes_on_non_slayer_level_up() {
    let mut catalog = base_combat_catalog();
    // Equip a ring requiring Attack level 2 that gives +200% Slayer Coins.
    catalog.equipment_slots.insert(
        "MelvorBase:RingSlot1".into(),
        EquipmentSlot {
            id: "MelvorBase:RingSlot1".into(),
            display_name: "Ring".into(),
            fits_type: "MelvorBase:Ring".into(),
            unlock_requirements: vec![],
        },
    );
    let mut slayer_ring = mk_item("MelvorBase:Attack2SlayerRing", "Attack 2 Slayer Ring");
    slayer_ring.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ring".into(),
        occupies_slots: vec!["MelvorBase:RingSlot1".into()],
        requirements: vec![Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Attack".into(),
                level: 2,
            },
        }],
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            component: vec![comp_mod(
                "MelvorBase:SlayerTasks",
                "PercentRewardCurrency",
                2.0,
                None,
            )],
            ..Default::default()
        }),
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    catalog.items.insert(slayer_ring.id.clone(), slayer_ring);

    let dummy = catalog.enemies.get_mut("MelvorBase:TrainingDummy").unwrap();
    dummy.levels.insert("MelvorBase:Hitpoints".into(), 10); // 100 HP -> base 100 coins (300 with ring!)
    dummy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 60_000.0);

    catalog.combat_areas.insert(
        "MelvorBase:SlayerYard".into(),
        CombatArea {
            id: "MelvorBase:SlayerYard".into(),
            display_name: "Slayer Yard".into(),
            icon: String::new(),
            category: "MelvorBase:SlayerArea".into(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["MelvorBase:TrainingDummy".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.slayer_masters.insert(
        "MelvorBase:TestMaster".into(),
        SlayerMaster {
            id: "MelvorBase:TestMaster".into(),
            display_name: "Test Master".into(),
            icon: String::new(),
            areas: vec!["MelvorBase:SlayerYard".into()],
            unlock_requirements: vec![],
            base_task_length: 10,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 0,
            },
            block_slots: vec![],
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 0,
            },
            reward_currency: "MelvorBase:SlayerCoins".into(),
        },
    );

    let loadout = SkillLoadout {
        equipment: BTreeMap::from([
            ("MelvorBase:Weapon".into(), "MelvorBase:TestSword".into()),
            (
                "MelvorBase:RingSlot1".into(),
                "MelvorBase:Attack2SlayerRing".into(),
            ),
        ]),
        attack_stance: Some("MelvorBase:Stab".into()),
        ..SkillLoadout::default()
    };

    // Start 1 XP below Attack Lv 2 so kill #1 levels Attack 1 -> 2 mid-task (Slayer stays Lv 1)!
    let mut profile = combat_profile(50);
    profile.set_skill_progress("MelvorBase:Attack", 1, standard_xp_for_level(2) - 1.0);
    profile.set_skill_progress("MelvorBase:Slayer", 50, standard_xp_for_level(50));
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), loadout);
    profile.slayer_preferences.masters.insert(
        "MelvorBase:TestMaster".into(),
        SlayerMasterConfig {
            resume_current_task: true,
            current_task_enemy: Some("MelvorBase:TrainingDummy".into()),
            current_task_length: 10,
            current_task_progress: 0,
            ..SlayerMasterConfig::default()
        },
    );

    let cfg_dyn = CombatSimConfig {
        progression_mode: ProgressionMode::Dynamic,
        ..CombatSimConfig::default()
    };
    let mut rng_dyn = Xoshiro256PlusPlus::seed_from_u64(307);
    let out_dyn = run_slayer_master_trial(
        &catalog,
        &profile,
        "MelvorBase:TestMaster",
        SlayerStopCondition::Kills(3),
        None,
        &cfg_dyn,
        &mut rng_dyn,
    );

    let cfg_frozen = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..CombatSimConfig::default()
    };
    let mut rng_frozen = Xoshiro256PlusPlus::seed_from_u64(307);
    let out_frozen = run_slayer_master_trial(
        &catalog,
        &profile,
        "MelvorBase:TestMaster",
        SlayerStopCondition::Kills(3),
        None,
        &cfg_frozen,
        &mut rng_frozen,
    );

    assert_eq!(out_dyn.total_kills, 3);
    assert!(
        out_dyn.slayer_coins_gross > out_frozen.slayer_coins_gross * 2,
        "Mid-task Attack 1->2 level-up must refresh kill_sl_stats and apply Attack2SlayerRing (+200% coins): dyn={} vs frozen={}",
        out_dyn.slayer_coins_gross,
        out_frozen.slayer_coins_gross
    );
}

/// Regression 18 (Wave 3 R06-F7 — `combat/mod.rs:1066, 1456`):
/// After a Dynamic-mode cached trial levels up a combat skill (a) Attack 1 -> 2 mid-trial
/// followed by cached kills, and (b) Hitpoints 50 -> 51 on the final kill, `out.encounter_summary`
/// must reflect the post-level-up snapshot, not the stale pre-level-up snapshot.
#[test]
fn r06_f7_cached_trial_updates_last_snap_after_dynamic_level_up() {
    let mut catalog = base_combat_catalog();
    let dummy = catalog.enemies.get_mut("MelvorBase:TrainingDummy").unwrap();
    dummy.levels.insert("MelvorBase:Hitpoints".into(), 2); // 20 HP
    dummy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 60_000.0);

    let loadout = SkillLoadout {
        equipment: BTreeMap::from([("MelvorBase:Weapon".into(), "MelvorBase:TestSword".into())]),
        attack_stance: Some("MelvorBase:Stab".into()),
        food: Some(ConsumableSlotConfig::new(
            "MelvorBase:TestFood",
            DepletionMode::Infinite,
        )),
        ..SkillLoadout::default()
    };

    // (a) Attack levels 1 -> 2 on kill #1 (direct), then kills 2..=10 run from MicroBracketCache
    // (HP stays 500 == stationary_hp so cache hits!) -> encounter_summary reflects Attack Lv 2.
    {
        let mut profile = combat_profile(50);
        profile.set_shop_purchase("MelvorBase:AutoEatTier1", 1);
        profile.set_skill_progress("MelvorBase:Attack", 1, standard_xp_for_level(2) - 1.0);
        let cache = MicroBracketCache::new();
        let cfg = CombatSimConfig {
            progression_mode: ProgressionMode::Dynamic,
            ..CombatSimConfig::default()
        };
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(308);
        let out = simulate_combat_trial_with_config(
            &catalog,
            &profile,
            &loadout,
            &CombatTarget::Enemy("MelvorBase:TrainingDummy".into()),
            CombatStopCondition::Kills(10),
            Some(&cache),
            &cfg,
            &mut rng,
        );
        assert_eq!(out.final_skill_levels.get("MelvorBase:Attack"), Some(&2));
        assert!(
            out.used_cache && out.cache_bootstrapped_encounters >= 8,
            "Post-level-up kills must hit MicroBracketCache (used_cache={}, cached={})",
            out.used_cache,
            out.cache_bootstrapped_encounters
        );
        let mut prof_lv2 = combat_profile(50);
        prof_lv2.set_shop_purchase("MelvorBase:AutoEatTier1", 1);
        prof_lv2.set_skill_level("MelvorBase:Attack", 2);
        let out_lv2 = simulate_combat_trial_with_config(
            &catalog,
            &prof_lv2,
            &loadout,
            &CombatTarget::Enemy("MelvorBase:TrainingDummy".into()),
            CombatStopCondition::Kills(1),
            None,
            &CombatSimConfig {
                progression_mode: ProgressionMode::FrozenSnapshot,
                ..CombatSimConfig::default()
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(308),
        );
        assert_eq!(
            out.encounter_summary
                .as_ref()
                .unwrap()
                .player_snapshot
                .accuracy_rating,
            out_lv2
                .encounter_summary
                .as_ref()
                .unwrap()
                .player_snapshot
                .accuracy_rating,
            "Cached post-level-up trial must update last_snap to Attack Lv 2 accuracy"
        );
    }

    // (b) Hitpoints levels 50 -> 51 on the final kill -> post-loop rebuild refreshes max_hitpoints = 510!
    {
        let mut profile = combat_profile(50);
        profile.set_shop_purchase("MelvorBase:AutoEatTier1", 1);
        profile.set_skill_progress("MelvorBase:Hitpoints", 50, standard_xp_for_level(51) - 1.0);
        let cfg = CombatSimConfig {
            progression_mode: ProgressionMode::Dynamic,
            ..CombatSimConfig::default()
        };
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(309);
        let out = simulate_combat_trial_with_config(
            &catalog,
            &profile,
            &loadout,
            &CombatTarget::Enemy("MelvorBase:TrainingDummy".into()),
            CombatStopCondition::Kills(1),
            None,
            &cfg,
            &mut rng,
        );
        assert_eq!(
            out.final_skill_levels.get("MelvorBase:Hitpoints"),
            Some(&51)
        );
        assert_eq!(
            out.encounter_summary
                .as_ref()
                .unwrap()
                .player_snapshot
                .max_hitpoints,
            510,
            "Post-loop rebuild must refresh encounter_summary to Hitpoints Lv 51 (510 HP)"
        );
    }
}
