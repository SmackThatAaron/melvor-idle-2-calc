//! Deterministic regression tests for confirmed P1/P2 fixes across
//! Combat (`tick.rs`, `effects.rs`, `slayer.rs`) and Skills (`mod.rs`, `artisan.rs`).

use std::collections::BTreeMap;

use mi2_data::profile::{
    ActiveAstrologyBonusEvent, ActiveRareBonusEvent, ConsumableSlotConfig, DepletionMode,
    PlayerProfile, SkillLoadout, SkillProgress, SlayerMasterConfig,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, AstrologyBonusesEvent, Attack, AttackChance, ChanceItemQty, CombatArea,
    CombatEffectDef, CombatPassive, CombatStatsBlock, ComponentModifier, CookingRecipe, CostBundle,
    CurrencyQty, DropPool, Enemy, EnemyStanceWeight, EquipmentCapability, EquipmentSlot,
    FoodCapability, GameCatalog, Item, ItemCapabilities, ItemQty, MasteryGuildBonus,
    MasteryGuildBonusRewards, ModifierBundle, RareBonusesEvent, SchemaWarning, SchemaWarningKind,
    Skill, SlayerMaster, StatKey, ThievingRecipe, TypedData, WeightedItemDrop,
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
