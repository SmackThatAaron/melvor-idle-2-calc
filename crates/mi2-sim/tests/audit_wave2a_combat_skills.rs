#![allow(clippy::field_reassign_with_default)]

//! Wave 2A audit regression tests covering:
//! - `AUD-COMB-01..05`, `AUD-COMB-07..10`, `NEW-COMB-01`
//! - `AUD-SKILL-01..06`
//! - `AUD-ROUTE-04` (`simulate_astrology_to_knowledge_with_token`)

#[path = "support/cov_fixtures.rs"]
mod cov_fixtures;

use std::collections::BTreeSet;

use cov_fixtures::{
    SC, add_combat_foundation, combat_area, comp_mod, enemy, equip_item, item, req_level, skill,
    slayer_master,
};
use mi2_data::profile::{
    AfkSchedule, AgilityTechniqueProgress, ConsumableSlotConfig, DepletionMode, PlayerProfile,
    RanchingAnimalSlot, RanchingEnclosureAssignment, SkillLoadout, SlayerMasterConfig,
    TimeWeatherConfig,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    AgilityObstacle, AgilityTechnique, AstrologyConstellation, Attack, AttackChance, ChanceItemQty,
    CombatEffectDef, CombatPassive, CombatStatsBlock, ComponentModifier, CostBundle, CurrencyQty,
    FoodCapability, GameCatalog, HuntingAnimal, HuntingAnimalSpecies, HuntingLocation,
    ItemCapabilities, ItemQty, MagicSpell, ModifierBundle, Prayer, PrayerSlot, RanchingAnimal,
    RanchingEnclosure, RanchingLand, Shared, SpellBook, ToolbeltCapability, ToolbeltSlot,
    TypedData, WeaponCapability, WeightedSpeciesRef, WoodcuttingRecipe,
};
use mi2_sim::combat::cache::{MicroBracketCache, build_bracket_key};
use mi2_sim::combat::slayer::run_slayer_master_trial;
use mi2_sim::combat::tick::{
    ActiveConsumableMask, CombatSessionState, build_encounter_summary, build_fight_snapshot,
    compute_enemy_worst_case_hit, run_enemy_encounter,
};
use mi2_sim::combat::{CombatSimConfig, SlayerStopCondition};
use mi2_sim::passive::{PassiveDemand, partition_passive_slots};
use mi2_sim::runner::SimJobToken;
use mi2_sim::skills::{
    SkillActionTarget, SkillSimConfig, StopCondition, StopReason,
    simulate_astrology_to_knowledge_with_token, simulate_skill_trial,
};
use mi2_sim::stats::{ModifierContext, aggregate_stats};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

fn rng(seed: u64) -> Xoshiro256PlusPlus {
    Xoshiro256PlusPlus::seed_from_u64(seed)
}

fn set_item_stock(profile: &mut PlayerProfile, item_id: &str, qty: u64) {
    profile
        .owned_pool
        .bank_quantities
        .insert(item_id.into(), qty);
    profile
        .owned_pool
        .consumable_quantities
        .insert(item_id.into(), qty);
}

fn comp_mod_local(
    stats_type: &str,
    name: &str,
    value: f64,
    local_context: serde_json::Value,
) -> ComponentModifier {
    let mut m = comp_mod(stats_type, name, value);
    m.local_context = Some(local_context);
    m
}

fn char_ctx(component: &str) -> serde_json::Value {
    json!({
        "Component": { "Entity": "MelvorBase:Combat", "Component": component }
    })
}

fn base_effect(id: &str, is_positive: bool, modifiers: Vec<ComponentModifier>) -> CombatEffectDef {
    CombatEffectDef {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        is_positive,
        modifiers: Shared::new(modifiers),
        default_turns: None,
        default_attacks: None,
        removal_effect: None,
        proc_interval: None,
        proc_count: None,
        damage_per_proc: None,
        percent_damage_dealt_per_proc: None,
        damage_per_turn: None,
        healing_per_turn: None,
        max_stacks: None,
        default_stacks_to_add: None,
        stacks_required: None,
        remove_on_miss: None,
        should_interrupt_turn: None,
        default_min_stacks: None,
        default_max_stacks: None,
    }
}

fn make_combat_profile(level: u32) -> PlayerProfile {
    let mut p = PlayerProfile::default();
    for sid in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
        "MelvorBase:Ranged",
        "MelvorBase:Magic",
        "MelvorBase:Prayer",
        "MelvorBase:Slayer",
    ] {
        p.set_skill_level(sid, level);
    }
    p
}

fn add_bow_and_arrow(c: &mut GameCatalog, bow_id: &str, arrow_id: &str, atk_interval_ms: f64) {
    let mut bow = equip_item(
        bow_id,
        10,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Bow".into(),
            damage_type: "MelvorBase:Normal".into(),
            elements: vec!["MelvorBase:Neutral".into()],
            required_ammo_type: Some("MelvorBase:Arrow".into()),
        }),
        None,
        None,
    );
    bow.capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), atk_interval_ms);
    c.items.insert(bow_id.into(), bow);

    let arrow = equip_item(
        arrow_id,
        1,
        "MelvorBase:Ammo",
        None,
        None,
        Some("MelvorBase:Arrow"),
    );
    c.items.insert(arrow_id.into(), arrow);
}

// ==================== AUD-COMB-01 ====================

#[test]
fn aud_comb_01_stalemate_ignores_enemy_self_buffs_and_guards_outhealed_dot() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    add_bow_and_arrow(&mut c, "test:bow", "test:arrow", 1000.0);

    // Part A: Enemy self-buff (non-damaging TurnCounting) must NOT suppress stalemate abort.
    let mut self_buff = base_effect("test:enemy_buff", true, vec![]);
    self_buff.default_turns = Some(50);
    c.turn_counting_effects
        .insert("test:enemy_buff".into(), self_buff);

    c.combat_passives.insert(
        "test:buff_passive".into(),
        CombatPassive {
            id: "test:buff_passive".into(),
            display_name: "BuffPassive".into(),
            modifiers: ModifierBundle {
                combat_effect: vec![json!({
                    "Character": { "Entity": "MelvorBase:Combat", "Component": "Enemy" },
                    "Chance": 1.0,
                    "Modifier": {
                        "AppliesTo": "Self",
                        "Trigger": { "Type": "MelvorBase:AtStartOfFight", "Data": {} },
                        "Effect": {
                            "Type": "MelvorBase:TurnCounting",
                            "Data": { "Effect": "test:enemy_buff", "Configuration": { "Turns": 50 } }
                        }
                    }
                })],
                ..Default::default()
            },
        },
    );

    let mut e_buffed = enemy("test:buff_dummy", 100, 1, 1, 0.0, 60_000.0);
    e_buffed.passives.push("test:buff_passive".into());
    c.enemies.insert(e_buffed.id.clone(), e_buffed.clone());

    let p = make_combat_profile(30);
    let mut l = SkillLoadout::default();
    l.equipment
        .insert("MelvorBase:Weapon".into(), "test:bow".into());
    l.attack_stance = Some("MelvorBase:Accurate".into());
    // No arrows in stock -> CannotAttack on every player turn.
    let cfg = CombatSimConfig {
        ignore_unlock_requirements: true,
        ..Default::default()
    };
    let mut session = CombatSessionState::new(&c, &p, &l, 300, &cfg);
    let (sample_a, _) = run_enemy_encounter(
        &c,
        &mut session,
        &e_buffed,
        None,
        false,
        false,
        &cfg,
        Some(100_000),
        &mut rng(1),
    );
    assert!(
        sample_a.stalled_cannot_attack,
        "non-damaging enemy self-buff must not prevent CannotAttack stalemate abort"
    );
    assert!(
        sample_a.elapsed_ticks < 10_000,
        "stalemate should abort quickly after MAX_STALLED_TURNS, got {} ticks",
        sample_a.elapsed_ticks
    );

    // Part B: Player DoT outhealed by enemy EndOfTurnHealing must abort via net-HP stalemate guard.
    let mut tiny_dot = base_effect("test:tiny_dot", false, vec![]);
    tiny_dot.proc_interval = Some(1000.0);
    tiny_dot.proc_count = Some(999);
    tiny_dot.damage_per_proc = Some(json!({
        "Character": "Source",
        "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 1 } }
    }));
    c.damage_over_time_effects
        .insert("test:tiny_dot".into(), tiny_dot);

    let mut big_heal = base_effect("test:big_heal", true, vec![]);
    big_heal.healing_per_turn = Some(json!({
        "Character": "Target",
        "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 500 } }
    }));
    c.end_of_turn_healing_effects
        .insert("test:big_heal".into(), big_heal);

    c.combat_passives.insert(
        "test:heal_passive".into(),
        CombatPassive {
            id: "test:heal_passive".into(),
            display_name: "HealPassive".into(),
            modifiers: ModifierBundle {
                combat_effect: vec![
                    json!({
                        "Character": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                        "Chance": 1.0,
                        "Modifier": {
                            "AppliesTo": "Target",
                            "Trigger": { "Type": "MelvorBase:AtStartOfFight", "Data": {} },
                            "Effect": {
                                "Type": "MelvorBase:DamageOverTime",
                                "Data": { "Effect": "test:tiny_dot", "Configuration": {} }
                            }
                        }
                    }),
                    json!({
                        "Character": { "Entity": "MelvorBase:Combat", "Component": "Enemy" },
                        "Chance": 1.0,
                        "Modifier": {
                            "AppliesTo": "Self",
                            "Trigger": { "Type": "MelvorBase:AtStartOfFight", "Data": {} },
                            "Effect": {
                                "Type": "MelvorBase:EndOfTurnHealing",
                                "Data": { "Effect": "test:big_heal", "Configuration": {} }
                            }
                        }
                    }),
                ],
                ..Default::default()
            },
        },
    );

    let mut e_healer = enemy("test:heal_dummy", 100, 1, 1, 0.0, 1000.0);
    e_healer.passives.push("test:heal_passive".into());
    c.enemies.insert(e_healer.id.clone(), e_healer.clone());

    let mut session_b = CombatSessionState::new(&c, &p, &l, 300, &cfg);
    let (sample_b, _) = run_enemy_encounter(
        &c,
        &mut session_b,
        &e_healer,
        None,
        false,
        false,
        &cfg,
        Some(100_000),
        &mut rng(2),
    );
    assert!(
        sample_b.stalled_cannot_attack,
        "healing-outpaced DoT must trigger net-HP stalemate guard"
    );
    assert!(
        sample_b.elapsed_ticks < 20_000,
        "net-HP stalemate guard should abort around 2 * MAX_STALLED_TURNS, got {} ticks",
        sample_b.elapsed_ticks
    );
}

// ==================== AUD-COMB-02 ====================

#[test]
fn aud_comb_02_finish_turn_rebuilds_dirty_snapshot_before_next_interval() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    // 1-charge speed potion reducing attack interval by 2000ms (4000ms -> 2000ms),
    // consumed on CharacterTurnEnded.
    c.toolbelt_slots.insert(
        "test:pot_slot".into(),
        ToolbeltSlot {
            id: "test:pot_slot".into(),
            display_name: "PotSlot".into(),
            fits_type: "test:pot_type".into(),
            skill_id: Some("MelvorBase:Combat".into()),
            unlock_requirements: vec![],
        },
    );
    c.items.insert(
        "test:speed_pot".into(),
        item(
            "test:speed_pot",
            1,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "test:pot_type".into(),
                    bonuses: Some(ModifierBundle {
                        component: vec![comp_mod_local(
                            "MelvorBase:Character",
                            "FlatAttackInterval",
                            -2000.0,
                            char_ctx("Player"),
                        )],
                        ..Default::default()
                    }),
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:CharacterTurnEnded".into(),
                        data: json!({}),
                    }],
                    can_equip_quantity: false,
                    requirements: vec![],
                }),
                ..Default::default()
            },
        ),
    );

    // Unavoidable fixed 50-damage weapon attack so the enemy dies on exactly hit #2 (100 HP).
    c.attacks.insert(
        "test:fixed50".into(),
        Attack {
            id: "test:fixed50".into(),
            display_name: "Fixed50".into(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 50 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![],
            on_hit_effects: vec![],
        },
    );
    let mut sword = equip_item("test:sword", 10, "MelvorBase:Weapon", None, None, None);
    sword
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 4000.0);
    sword.capabilities.equipment.as_mut().unwrap().attacks = vec![AttackChance {
        attack_id: "test:fixed50".into(),
        chance: 1.0,
    }];
    c.items.insert("test:sword".into(), sword);

    let e = enemy("test:hp100", 10, 1, 1, 0.0, 60_000.0);
    c.enemies.insert(e.id.clone(), e.clone());

    let mut p = make_combat_profile(30);
    set_item_stock(&mut p, "test:speed_pot", 1);

    let mut l = SkillLoadout::default();
    l.equipment
        .insert("MelvorBase:Weapon".into(), "test:sword".into());
    l.attack_stance = Some("MelvorBase:Stab".into());
    l.potion = Some(ConsumableSlotConfig::new(
        "test:speed_pot",
        DepletionMode::Deplete,
    ));

    let cfg = CombatSimConfig {
        ignore_unlock_requirements: true,
        ..Default::default()
    };
    let mut session = CombatSessionState::new(&c, &p, &l, 300, &cfg);
    let (sample, _) = run_enemy_encounter(
        &c,
        &mut session,
        &e,
        None,
        false,
        false,
        &cfg,
        Some(10_000),
        &mut rng(3),
    );
    assert_eq!(sample.kills, 1);
    assert_eq!(sample.player_attacks_performed, 2);
    // Spawn = 3000ms (180 ticks), Turn 1 = 2000ms (120 ticks, consumes last speed_pot),
    // Turn 2 MUST use rebuilt 4000ms (240 ticks) -> total = 540 ticks (not 420!).
    assert!(
        sample.elapsed_ticks >= 530,
        "turn 2 must observe rebuilt 4000ms interval after CharacterTurnEnded depletion, got {} ticks",
        sample.elapsed_ticks
    );
}

// ==================== AUD-COMB-03 ====================

#[test]
fn aud_comb_03_worst_case_hit_respects_immunity_offense_buffs_and_defense_debuffs() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    // Enemy with base melee attack.
    c.attacks.insert(
        "test:normal".into(),
        Attack {
            id: "test:normal".into(),
            display_name: "Normal".into(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:NormalDamage", "Data": { "Percent": 1.0 } }
                }]
            })],
            is_avoidable: true,
            pre_hit_effects: vec![],
            on_hit_effects: vec![],
        },
    );

    let mut e_base = enemy("test:e_base", 50, 30, 30, 50.0, 2400.0);
    e_base.attacks.push(AttackChance {
        attack_id: "test:normal".into(),
        chance: 1.0,
    });
    c.enemies.insert(e_base.id.clone(), e_base.clone());

    let p = make_combat_profile(30);
    let cfg = CombatSimConfig {
        ignore_unlock_requirements: true,
        ..Default::default()
    };

    // Part A: Player ImmunityFrom > 0 -> worst-case hit is 0; enemy immunity-stripping debuff restores > 0.
    let immune_ring = equip_item(
        "test:immune_ring",
        10,
        "MelvorBase:Head",
        None,
        Some(ModifierBundle {
            component: vec![comp_mod_local(
                "MelvorBase:Target",
                "ImmunityFrom",
                1.0,
                char_ctx("Player"),
            )],
            ..Default::default()
        }),
        None,
    );
    c.items.insert(immune_ring.id.clone(), immune_ring);

    let mut l_immune = SkillLoadout::default();
    l_immune
        .equipment
        .insert("MelvorBase:Head".into(), "test:immune_ring".into());
    let mask_im = ActiveConsumableMask::initial(&c, &p, &l_immune, &cfg);
    let snap_im = build_fight_snapshot(
        &c,
        &p,
        &l_immune,
        &mask_im,
        &e_base,
        "MelvorBase:Stab",
        None,
        false,
        &cfg,
    );
    let worst_immune = compute_enemy_worst_case_hit(
        &c,
        &snap_im,
        &snap_im.base_player_live,
        &snap_im.base_enemy_live,
    );
    assert_eq!(
        worst_immune, 0,
        "player ImmunityFrom > 0 must yield worst-case hit 0"
    );

    // Part B: Stacking enemy offense buff (+FlatMaxHit, +FlatCriticalHitChance, +FlatCriticalHitMultiplier).
    let mut agg_eff = base_effect(
        "test:aggravated",
        true,
        vec![
            comp_mod("MelvorBase:Character", "FlatMaxHit", 20.0),
            comp_mod("MelvorBase:Character", "FlatCriticalHitChance", 0.25),
            comp_mod("MelvorBase:Character", "FlatCriticalHitMultiplier", 0.5),
        ],
    );
    agg_eff.max_stacks = Some(3);
    c.stacking_effects.insert("test:aggravated".into(), agg_eff);

    c.attacks.insert(
        "test:agg_atk".into(),
        Attack {
            id: "test:agg_atk".into(),
            display_name: "AggAtk".into(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:NormalDamage", "Data": { "Percent": 1.0 } }
                }]
            })],
            is_avoidable: true,
            pre_hit_effects: vec![json!({
                "Chance": 1.0,
                "AppliesTo": "Self",
                "Effect": {
                    "Type": "MelvorBase:Stacking",
                    "Data": { "Effect": "test:aggravated", "Configuration": { "StacksToAdd": 1 } }
                }
            })],
            on_hit_effects: vec![],
        },
    );
    let mut e_agg = e_base.clone();
    e_agg.id = "test:e_agg".into();
    e_agg.attacks = vec![AttackChance {
        attack_id: "test:agg_atk".into(),
        chance: 1.0,
    }];
    c.enemies.insert(e_agg.id.clone(), e_agg.clone());

    let plain_l = SkillLoadout::default();
    let mask_plain = ActiveConsumableMask::initial(&c, &p, &plain_l, &cfg);
    let snap_base = build_fight_snapshot(
        &c,
        &p,
        &plain_l,
        &mask_plain,
        &e_base,
        "MelvorBase:Stab",
        None,
        false,
        &cfg,
    );
    let snap_agg = build_fight_snapshot(
        &c,
        &p,
        &plain_l,
        &mask_plain,
        &e_agg,
        "MelvorBase:Stab",
        None,
        false,
        &cfg,
    );
    let worst_base = compute_enemy_worst_case_hit(
        &c,
        &snap_base,
        &snap_base.base_player_live,
        &snap_base.base_enemy_live,
    );
    let worst_agg = compute_enemy_worst_case_hit(
        &c,
        &snap_agg,
        &snap_agg.base_player_live,
        &snap_agg.base_enemy_live,
    );
    assert!(
        worst_agg >= (worst_base + 60) * 2,
        "enemy stacking FlatMaxHit (3*20) + crit (3.0x) must scale worst-case hit: base={worst_base}, agg={worst_agg}"
    );

    // Part C: Player defense + MaxHitpoints debuff lowers safe_max_hit and increases worst hit.
    let mut exsang = base_effect(
        "test:exsanguinate",
        false,
        vec![
            comp_mod("MelvorBase:Target", "PercentDamageTakenFromAttacks", 0.25),
            comp_mod("MelvorBase:Character", "PercentMaxHitpoints", -0.50),
        ],
    );
    exsang.default_turns = Some(3);
    c.turn_counting_effects
        .insert("test:exsanguinate".into(), exsang);

    c.attacks.insert(
        "test:debuff_atk".into(),
        Attack {
            id: "test:debuff_atk".into(),
            display_name: "DebuffAtk".into(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:NormalDamage", "Data": { "Percent": 1.0 } }
                }]
            })],
            is_avoidable: true,
            pre_hit_effects: vec![],
            on_hit_effects: vec![json!({
                "Chance": 1.0,
                "AppliesTo": "Target",
                "Effect": {
                    "Type": "MelvorBase:TurnCounting",
                    "Data": { "Effect": "test:exsanguinate", "Configuration": { "Turns": 3 } }
                }
            })],
        },
    );
    let mut e_deb = e_base.clone();
    e_deb.id = "test:e_deb".into();
    e_deb.attacks = vec![AttackChance {
        attack_id: "test:debuff_atk".into(),
        chance: 1.0,
    }];
    c.enemies.insert(e_deb.id.clone(), e_deb.clone());

    c.items.insert(
        "test:food".into(),
        item(
            "test:food",
            1,
            ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 100,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
        ),
    );
    let mut l_food = SkillLoadout::default();
    l_food.food = Some(ConsumableSlotConfig::new(
        "test:food",
        DepletionMode::Infinite,
    ));

    let sum_base = build_encounter_summary(&c, &p, &l_food, "test:e_base", None, false).unwrap();
    let sum_deb = build_encounter_summary(&c, &p, &l_food, "test:e_deb", None, false).unwrap();
    assert!(
        sum_deb.enemy_worst_case_hit > sum_base.enemy_worst_case_hit,
        "PercentDamageTakenFromAttacks debuff must raise worst-case hit"
    );
    assert!(
        sum_deb.auto_eat_safe_max_hit < sum_base.auto_eat_safe_max_hit,
        "PercentMaxHitpoints debuff must reduce safe_max_hit (base={}, deb={})",
        sum_base.auto_eat_safe_max_hit,
        sum_deb.auto_eat_safe_max_hit
    );
}

// ==================== AUD-COMB-04 ====================

#[test]
fn aud_comb_04_cannot_attack_mid_multi_hit_unbuffers_prayers() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    add_bow_and_arrow(&mut c, "test:bow", "test:arrow", 1000.0);

    // 2-hit bow attack: hit 1 starts the turn (buffering offensive prayer & burning the last arrow),
    // hit 2 hits `!can_attack` while `started_already == true`.
    c.attacks.insert(
        "test:two_hit".into(),
        Attack {
            id: "test:two_hit".into(),
            display_name: "TwoHit".into(),
            damage_type: None,
            hits: vec![json!({
                "Count": 2,
                "Interval": 100,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 5 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![],
            on_hit_effects: vec![],
        },
    );
    c.items
        .get_mut("test:bow")
        .unwrap()
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .attacks = vec![AttackChance {
        attack_id: "test:two_hit".into(),
        chance: 1.0,
    }];

    c.prayer_slots.insert(
        "test:pr_slot".into(),
        PrayerSlot {
            id: "test:pr_slot".into(),
            fits_type: "test:pr_type".into(),
            unlock_requirements: vec![],
        },
    );
    c.prayers.insert(
        "test:off_prayer".into(),
        Prayer {
            id: "test:off_prayer".into(),
            display_name: "OffPrayer".into(),
            icon: String::new(),
            fits_in_slot: "test:pr_type".into(),
            bonuses: Some(ModifierBundle {
                component: vec![comp_mod_local(
                    "MelvorBase:Character",
                    "FlatMaxHit",
                    10.0,
                    char_ctx("Player"),
                )],
                ..Default::default()
            }),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 5,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:OnAttack".into(),
                data: json!({}),
            }),
            unlock_requirements: vec![],
        },
    );

    let e = enemy("test:tank", 100, 1, 1, 0.0, 60_000.0);
    c.enemies.insert(e.id.clone(), e.clone());

    let mut p = make_combat_profile(30);
    set_item_stock(&mut p, "test:arrow", 1);
    p.owned_pool.set_currency("MelvorBase:PrayerPoints", 5);

    let mut l = SkillLoadout::default();
    l.equipment
        .insert("MelvorBase:Weapon".into(), "test:bow".into());
    l.equipment
        .insert("MelvorBase:Ammo".into(), "test:arrow".into());
    l.ammo = Some(ConsumableSlotConfig::new(
        "test:arrow",
        DepletionMode::Deplete,
    ));
    l.attack_stance = Some("MelvorBase:Accurate".into());
    l.prayers
        .insert("test:pr_slot".into(), "test:off_prayer".into());
    l.prayer_depletion_mode = DepletionMode::Deplete;

    let cfg = CombatSimConfig {
        ignore_unlock_requirements: true,
        ..Default::default()
    };
    let mut session = CombatSessionState::new(&c, &p, &l, 300, &cfg);
    // Run long enough for hit 1 (consumes 5 prayer pts & 1 arrow) + hit 2 (CannotAttack)
    // and check BEFORE fight stalemate ends by capping budget right after hit 2!
    // Spawn = 180 ticks, turn 1 = 60 ticks (tick 240), hit 2 = +6 ticks (tick 246).
    let (sample, _) = run_enemy_encounter(
        &c,
        &mut session,
        &e,
        None,
        false,
        false,
        &cfg,
        Some(260),
        &mut rng(4),
    );
    assert_eq!(sample.ammo_consumed, 1);
    assert_eq!(session.prayer_points_remaining, 0);
    assert!(
        !session.mask.active_prayer_slots.contains("test:pr_slot"),
        "prayer must be unbuffered and deactivated immediately when hit 2 aborts with CannotAttack"
    );
}

// ==================== AUD-COMB-05 ====================

#[test]
fn aud_comb_05_overlapping_stun_preserves_timer_and_extends_duration() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    // Stun A: 2 turns applied at fight start (tick 180).
    let mut stun_a = base_effect("test:stun_a", false, vec![]);
    stun_a.default_turns = Some(2);
    c.stun_effects.insert("test:stun_a".into(), stun_a);

    // Stun B immunity chained when Stun B expires after 1 turn so later enemy hits don't re-stun.
    let mut stun_b_imm = base_effect(
        "test:stun_b_imm",
        true,
        vec![comp_mod_local(
            "MelvorBase:CombatEffect",
            "AvoidanceChance",
            1.0,
            json!({ "Effect": "test:stun_b" }),
        )],
    );
    stun_b_imm.default_turns = Some(10);
    c.turn_counting_effects
        .insert("test:stun_b_imm".into(), stun_b_imm);

    // Stun B: 1 turn applied mid-timer by enemy attack at tick 240.
    let mut stun_b = base_effect("test:stun_b", false, vec![]);
    stun_b.default_turns = Some(1);
    stun_b.removal_effect = Some(json!({
        "Type": "MelvorBase:TurnCounting",
        "Data": { "Effect": "test:stun_b_imm", "Configuration": { "Turns": 10 } }
    }));
    c.stun_effects.insert("test:stun_b".into(), stun_b);

    c.combat_passives.insert(
        "test:start_stun_a".into(),
        CombatPassive {
            id: "test:start_stun_a".into(),
            display_name: "StartStunA".into(),
            modifiers: ModifierBundle {
                combat_effect: vec![json!({
                    "Character": { "Entity": "MelvorBase:Combat", "Component": "Enemy" },
                    "Chance": 1.0,
                    "Modifier": {
                        "AppliesTo": "Target",
                        "Trigger": { "Type": "MelvorBase:AtStartOfFight", "Data": {} },
                        "Effect": {
                            "Type": "MelvorBase:Stun",
                            "Data": { "Effect": "test:stun_a", "Configuration": { "Turns": 2 } }
                        }
                    }
                })],
                ..Default::default()
            },
        },
    );

    c.attacks.insert(
        "test:apply_stun_b".into(),
        Attack {
            id: "test:apply_stun_b".into(),
            display_name: "ApplyStunB".into(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 1 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![],
            on_hit_effects: vec![json!({
                "Chance": 1.0,
                "AppliesTo": "Target",
                "Effect": {
                    "Type": "MelvorBase:Stun",
                    "Data": { "Effect": "test:stun_b", "Configuration": { "Turns": 1 } }
                }
            })],
        },
    );

    c.attacks.insert(
        "test:kill500".into(),
        Attack {
            id: "test:kill500".into(),
            display_name: "Kill500".into(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 500 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![],
            on_hit_effects: vec![],
        },
    );
    let mut sword = equip_item(
        "test:sword",
        10,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Melee".into(),
            damage_type: "MelvorBase:Normal".into(),
            elements: vec!["MelvorBase:Neutral".into()],
            required_ammo_type: None,
        }),
        None,
        None,
    );
    sword
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 2000.0);
    sword.capabilities.equipment.as_mut().unwrap().attacks = vec![AttackChance {
        attack_id: "test:kill500".into(),
        chance: 1.0,
    }];
    c.items.insert("test:sword".into(), sword);

    let mut e = enemy("test:stunner", 10, 1, 1, 0.0, 1000.0);
    e.passives.push("test:start_stun_a".into());
    e.attacks = vec![AttackChance {
        attack_id: "test:apply_stun_b".into(),
        chance: 1.0,
    }];
    c.enemies.insert(e.id.clone(), e.clone());

    let p = make_combat_profile(30);
    let mut l = SkillLoadout::default();
    l.equipment
        .insert("MelvorBase:Weapon".into(), "test:sword".into());
    l.attack_stance = Some("MelvorBase:Stab".into());

    let cfg = CombatSimConfig {
        ignore_unlock_requirements: true,
        ..Default::default()
    };
    let mut session = CombatSessionState::new(&c, &p, &l, 300, &cfg);
    // Exact 60Hz timeline:
    // - Tick 180: Spawn ends, AtStartOfFight applies stun_a (2 turns), timer = 120 ticks (-> 300).
    // - Tick 240: Enemy applies stun_b (1 turn) while already stunned; turns_left = max(2, 1) = 2,
    //             running stun timer MUST NOT reset!
    // - Tick 300: Turn 1 ends (stun_a: 2->1, stun_b expires -> chains stun_b_imm), timer (-> 420).
    // - Tick 420: Turn 2 ends (stun_a expires), enters Attack, timer (-> 540).
    // - Tick 540: Player one-shots enemy (kills == 1, elapsed_ticks == 540).
    let (sample, _) = run_enemy_encounter(
        &c,
        &mut session,
        &e,
        None,
        false,
        false,
        &cfg,
        Some(2_000),
        &mut rng(5),
    );
    assert_eq!(sample.kills, 1);
    assert_eq!(
        sample.elapsed_ticks, 540,
        "overlapping stun_b must neither reset the running stun timer nor shorten stun_a (expected 540 ticks, got {})",
        sample.elapsed_ticks
    );
}

// ==================== AUD-COMB-07 ====================

#[test]
fn aud_comb_07_refresh_clamps_ward_and_enemy_hp_when_max_shrinks() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    // Debuff applied on pre-hit that shrinks enemy max_ward by -100% (100 -> 0) and
    // enemy max_hitpoints by -50% (100 -> 50) for 5 turns.
    // `refresh_live_combat_stats` must immediately clamp both `enemy_ward` (to 0) and
    // `enemy_hp` (to 50), so a single fixed 50-damage hit kills the 100-base-HP enemy cleanly
    // without ward reduction!
    let mut shrink_debuff = base_effect(
        "test:shrink_enemy",
        false,
        vec![
            comp_mod_local(
                "MelvorBase:Character",
                "PercentCombatStatValue",
                -1.0,
                json!({ "CombatStat": "MelvorBase:MaximumWard" }),
            ),
            comp_mod("MelvorBase:Character", "PercentMaxHitpoints", -0.50),
        ],
    );
    shrink_debuff.default_turns = Some(5);
    c.turn_counting_effects
        .insert("test:shrink_enemy".into(), shrink_debuff);

    // Apply shrink_debuff via a positive flag so it bypasses enemy ward (modeling a ward-shrinking
    // buff expiry or stat drop) and verify clamping on refresh_live_combat_stats!
    c.turn_counting_effects
        .get_mut("test:shrink_enemy")
        .unwrap()
        .is_positive = true;

    c.attacks.insert(
        "test:shrink_hit50".into(),
        Attack {
            id: "test:shrink_hit50".into(),
            display_name: "ShrinkHit50".into(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 50 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![json!({
                "Chance": 1.0,
                "AppliesTo": "Target",
                "Effect": {
                    "Type": "MelvorBase:TurnCounting",
                    "Data": { "Effect": "test:shrink_enemy", "Configuration": { "Turns": 5 } }
                }
            })],
            on_hit_effects: vec![],
        },
    );

    let mut sword = equip_item("test:sword", 10, "MelvorBase:Weapon", None, None, None);
    sword
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1000.0);
    sword.capabilities.equipment.as_mut().unwrap().attacks = vec![AttackChance {
        attack_id: "test:shrink_hit50".into(),
        chance: 1.0,
    }];
    c.items.insert("test:sword".into(), sword);

    // Enemy starts with 100 HP and 100 MaximumWard (100% ward reduction until ward shrinks/breaks).
    let mut e = enemy("test:ward_enemy", 10, 1, 1, 0.0, 60_000.0);
    e.stats.stats.insert("MelvorBase:MaximumWard".into(), 100.0);
    c.enemies.insert(e.id.clone(), e.clone());

    let p = make_combat_profile(30);
    let mut l = SkillLoadout::default();
    l.equipment
        .insert("MelvorBase:Weapon".into(), "test:sword".into());
    l.attack_stance = Some("MelvorBase:Stab".into());

    let cfg = CombatSimConfig {
        ignore_unlock_requirements: true,
        ..Default::default()
    };
    let mut session = CombatSessionState::new(&c, &p, &l, 300, &cfg);
    let (sample, _) = run_enemy_encounter(
        &c,
        &mut session,
        &e,
        None,
        false,
        false,
        &cfg,
        Some(5_000),
        &mut rng(7),
    );
    assert_eq!(sample.kills, 1);
    assert_eq!(
        sample.player_attacks_performed, 1,
        "clamping enemy_ward -> 0 and enemy_hp -> 50 on PreHit refresh must let a single 50-damage hit kill the enemy"
    );
    assert_eq!(
        sample.total_damage_dealt_to_enemy, 50,
        "clamped enemy_hp = 50 must take exactly 50 damage"
    );
}

// ==================== AUD-COMB-08 ====================

#[test]
fn aud_comb_08_slayer_skip_set_override_does_not_clobber_live_stock() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    c.items.insert(
        "test:shark".into(),
        item(
            "test:shark",
            10,
            ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 100,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
        ),
    );

    // Add Auto-Eat threshold upgrade (0.25 + 0.15 = 0.40 -> 120 HP threshold at 300 max HP)
    // so 90-damage hits trigger Auto-Eat safely with sharks and kill if food stock is zeroed.
    c.shop_purchases.insert(
        "test:auto_eat".into(),
        mi2_data::ShopPurchase {
            id: "test:auto_eat".into(),
            display_name: "AutoEat".into(),
            icon: String::new(),
            description: None,
            subcategory: "misc".into(),
            provides: mi2_data::ShopProvides {
                items: vec![],
                currencies: vec![],
                bonuses: Some(ModifierBundle {
                    global: vec![mi2_data::GlobalModifier {
                        stat_group: "GlobalFlatAutoEatThreshold".into(),
                        value: 0.15,
                        condition: None,
                        scaling: None,
                    }],
                    ..Default::default()
                }),
            },
            costs: CostBundle::default(),
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Enemy hits hard enough to trigger auto-eat, so live food stock is exercised.
    c.attacks.insert(
        "test:hit150".into(),
        Attack {
            id: "test:hit150".into(),
            display_name: "Hit90".into(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 90 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![],
            on_hit_effects: vec![],
        },
    );
    c.attacks.insert(
        "test:player_hit".into(),
        Attack {
            id: "test:player_hit".into(),
            display_name: "PlayerHit".into(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 100 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![],
            on_hit_effects: vec![],
        },
    );
    let mut sword = equip_item(
        "test:sword",
        10,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Melee".into(),
            damage_type: "MelvorBase:Normal".into(),
            elements: vec!["MelvorBase:Neutral".into()],
            required_ammo_type: None,
        }),
        None,
        None,
    );
    sword
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1000.0);
    sword.capabilities.equipment.as_mut().unwrap().attacks = vec![AttackChance {
        attack_id: "test:player_hit".into(),
        chance: 1.0,
    }];
    c.items.insert("test:sword".into(), sword);

    let mut e_keep = enemy("test:keep", 10, 1, 1, 0.0, 900.0);
    e_keep.attacks = vec![AttackChance {
        attack_id: "test:hit150".into(),
        chance: 1.0,
    }];
    let mut e_skip = e_keep.clone();
    e_skip.id = "test:skip".into();
    c.enemies.insert(e_keep.id.clone(), e_keep);
    c.enemies.insert(e_skip.id.clone(), e_skip);
    c.combat_areas.insert(
        "test:area".into(),
        combat_area("test:area", vec!["test:keep", "test:skip"], 0),
    );
    let mut master = slayer_master("test:master", vec!["test:area"], vec![]);
    master.reroll_cost = CurrencyQty {
        currency_id: SC.into(),
        quantity: 100,
    };
    c.slayer_masters.insert(master.id.clone(), master);

    let mut p = make_combat_profile(30);
    p.set_skill_level("MelvorBase:Slayer", 1);
    p.shop_purchases.insert("test:auto_eat".into(), 1);
    set_item_stock(&mut p, "test:shark", 200);
    // 0 Slayer Coins -> skip_set enemy cannot be rerolled when rolled, forcing a switch to it!
    p.owned_pool.set_currency(SC, 0);

    let mut default_kit = SkillLoadout::default();
    default_kit
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:sword".into());
    default_kit.attack_stance = Some("MelvorBase:Stab".into());
    default_kit.food = Some(ConsumableSlotConfig::new(
        "test:shark",
        DepletionMode::Deplete,
    ));

    // Skipped enemy has quantity_override = Some(0) on the shared food item!
    let mut skip_kit = default_kit.clone();
    skip_kit.food.as_mut().unwrap().quantity_override = Some(0);

    p.skill_loadouts
        .insert("MelvorBase:Combat".into(), default_kit);
    p.slayer_preferences
        .enemy_loadouts
        .insert("test:skip".into(), skip_kit);
    p.slayer_preferences.masters.insert(
        "test:master".into(),
        SlayerMasterConfig {
            skipped_enemies: BTreeSet::from(["test:skip".to_string()]),
            ..Default::default()
        },
    );

    let cfg = CombatSimConfig {
        ignore_unlock_requirements: true,
        ..Default::default()
    };
    let out = run_slayer_master_trial(
        &c,
        &p,
        "test:master",
        SlayerStopCondition::Tasks(6),
        None,
        &cfg,
        &mut rng(8),
    );
    assert_eq!(
        out.deaths, 0,
        "skip_set override must never zero out shared food stock"
    );
    assert!(
        out.food_consumed > 0,
        "player must be able to eat from the 20 starting sharks even after visiting skip_set enemy"
    );
}

// ==================== AUD-COMB-09 ====================

#[test]
fn aud_comb_09_cache_hash_discriminants_and_clear_epoch_invalidation() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    let e = enemy("test:gob", 10, 1, 1, 0.0, 60_000.0);
    c.enemies.insert(e.id.clone(), e);

    let p = make_combat_profile(30);
    let cfg = CombatSimConfig {
        ignore_unlock_requirements: true,
        ..Default::default()
    };

    // Discriminants: food=Some(X), potion=None MUST differ from food=None, potion=Some(X).
    let mut l_food = SkillLoadout::default();
    l_food.food = Some(ConsumableSlotConfig::new("test:x", DepletionMode::Infinite));
    let mut l_pot = SkillLoadout::default();
    l_pot.potion = Some(ConsumableSlotConfig::new("test:x", DepletionMode::Infinite));
    let mask = ActiveConsumableMask {
        food_active: true,
        ammo_active: true,
        potion_active: true,
        imbuement_active: false,
        active_prayer_slots: BTreeSet::new(),
        depleted_items: BTreeSet::new(),
    };
    let k_food = build_bracket_key(&p, &l_food, &mask, "test:gob", None, false, &cfg);
    let k_pot = build_bracket_key(&p, &l_pot, &mask, "test:gob", None, false, &cfg);
    assert_ne!(
        k_food.loadout_hash, k_pot.loadout_hash,
        "food vs potion slots must have distinct hash discriminants"
    );

    // quantity_override == Some(0) vs None must differ.
    let mut l_zero = l_food.clone();
    l_zero.food.as_mut().unwrap().quantity_override = Some(0);
    let k_zero = build_bracket_key(&p, &l_zero, &mask, "test:gob", None, false, &cfg);
    assert_ne!(
        k_food.loadout_hash, k_zero.loadout_hash,
        "quantity_override == Some(0) must change loadout hash"
    );

    // Adjacent env_hash loops must not collide across boundaries.
    let mut p_a = p.clone();
    p_a.agility_shortcuts.insert("same_id".into());
    let mut p_b = p.clone();
    p_b.thieving_distractions.insert("same_id".into());
    let k_env_a = build_bracket_key(&p_a, &l_food, &mask, "test:gob", None, false, &cfg);
    let k_env_b = build_bracket_key(&p_b, &l_food, &mask, "test:gob", None, false, &cfg);
    assert_ne!(
        k_env_a.env_hash, k_env_b.env_hash,
        "adjacent profile sets must have length/boundary separation in env_hash"
    );

    // clear_epoch & cache_id invalidation of session.cached_bracket_handle.
    c.items.insert(
        "test:food".into(),
        item(
            "test:food",
            1,
            ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 200,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
        ),
    );
    let mut l_live = SkillLoadout::default();
    l_live.food = Some(ConsumableSlotConfig::new(
        "test:food",
        DepletionMode::Infinite,
    ));
    let mut session = CombatSessionState::new(&c, &p, &l_live, 300, &cfg);
    let cache1 = MicroBracketCache::with_sample_count(8);
    let entry = cache1.get_or_populate(&c, &mut session, "test:gob", None, false, &cfg);
    assert!(
        entry.is_some(),
        "expected cache1 to populate stationary bracket"
    );

    // Distinct cache2 with populate_bracket_cache=false must NOT reuse cache1's session handle.
    let mut cfg_ro = cfg.clone();
    cfg_ro.populate_bracket_cache = false;
    let cache2 = MicroBracketCache::with_sample_count(8);
    assert!(
        cache2
            .get_or_populate(&c, &mut session, "test:gob", None, false, &cfg_ro)
            .is_none(),
        "cache2 must not reuse cached_bracket_handle from cache1"
    );

    // Clearing cache1 must invalidate cache1's own session handle.
    cache1.clear();
    assert!(
        cache1
            .get_or_populate(&c, &mut session, "test:gob", None, false, &cfg_ro)
            .is_none(),
        "cache1.clear() must invalidate session cached_bracket_handle via clear_epoch"
    );
}

// ==================== AUD-COMB-10 & NEW-COMB-01 ====================

#[test]
fn aud_comb_10_and_new_comb_01_spell_requirements_use_simulated_loadout_and_spellbook() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    // Two staves: basic staff & special staff.
    for staff_id in ["test:basic_staff", "test:special_staff"] {
        let mut st = equip_item(
            staff_id,
            10,
            "MelvorBase:Weapon",
            Some(WeaponCapability {
                weapon_type: "MelvorBase:Staff".into(),
                damage_type: "MelvorBase:Normal".into(),
                elements: vec!["MelvorBase:Air".into()],
                required_ammo_type: None,
            }),
            None,
            None,
        );
        st.capabilities
            .equipment
            .as_mut()
            .unwrap()
            .stats
            .stats
            .insert("MelvorBase:AttackInterval".into(), 2400.0);
        c.items.insert(staff_id.into(), st);
    }

    c.spell_books.insert(
        "MelvorBase:StandardSpells".into(),
        SpellBook {
            id: "MelvorBase:StandardSpells".into(),
            display_name: "Standard".into(),
            icon: String::new(),
            requirements: vec![],
        },
    );
    c.spell_books.insert(
        "MelvorBase:AstralSpells".into(),
        SpellBook {
            id: "MelvorBase:AstralSpells".into(),
            display_name: "Astral".into(),
            icon: String::new(),
            requirements: vec![req_level("MelvorBase:Magic", 80)],
        },
    );

    let mut weak_stats = CombatStatsBlock::default();
    weak_stats
        .stats
        .insert("MelvorBase:SpellMaxHit".into(), 10.0);
    c.magic_spells.insert(
        "test:air_basic".into(),
        MagicSpell {
            id: "test:air_basic".into(),
            display_name: "AirBasic".into(),
            icon: String::new(),
            book: "MelvorBase:StandardSpells".into(),
            element: "MelvorBase:Air".into(),
            stats: weak_stats,
            rune_costs: vec![],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );

    let mut staff_stats = CombatStatsBlock::default();
    staff_stats
        .stats
        .insert("MelvorBase:SpellMaxHit".into(), 200.0);
    c.magic_spells.insert(
        "test:staff_spell".into(),
        MagicSpell {
            id: "test:staff_spell".into(),
            display_name: "StaffSpell".into(),
            icon: String::new(),
            book: "MelvorBase:StandardSpells".into(),
            element: "MelvorBase:Air".into(),
            stats: staff_stats,
            rune_costs: vec![],
            unlock_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::EquipmentItemEquipped {
                    item_id: "test:special_staff".into(),
                    quantity: 1,
                },
            }],
            attack_override: None,
        },
    );

    let mut astral_stats = CombatStatsBlock::default();
    astral_stats
        .stats
        .insert("MelvorBase:SpellMaxHit".into(), 300.0);
    c.magic_spells.insert(
        "test:astral_spell".into(),
        MagicSpell {
            id: "test:astral_spell".into(),
            display_name: "AstralSpell".into(),
            icon: String::new(),
            book: "MelvorBase:AstralSpells".into(),
            element: "MelvorBase:Air".into(),
            stats: astral_stats,
            rune_costs: vec![],
            // Empty per-spell unlock_requirements; gated ONLY by AstralSpells SpellBook!
            unlock_requirements: vec![],
            attack_override: None,
        },
    );

    let e = enemy("test:dummy", 50, 1, 1, 0.0, 2400.0);
    c.enemies.insert(e.id.clone(), e);

    // AUD-COMB-10: profile.skill_loadouts["MelvorBase:Combat"] has NO staff equipped,
    // while simulated loadout equips test:special_staff -> staff_spell MUST resolve!
    let mut p = make_combat_profile(50);
    p.skill_loadouts
        .insert("MelvorBase:Combat".into(), SkillLoadout::default());

    let mut l_special = SkillLoadout::default();
    l_special
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:special_staff".into());
    l_special.attack_stance = Some("MelvorBase:MagicStandard".into());
    l_special.magic_spell = Some("test:staff_spell".into());

    let sum_with_staff =
        build_encounter_summary(&c, &p, &l_special, "test:dummy", None, false).unwrap();
    assert!(
        sum_with_staff.player_snapshot.base_max_hit >= 200,
        "simulated loadout equipping special_staff must unlock staff_spell even when profile combat loadout is empty (base_max_hit={})",
        sum_with_staff.player_snapshot.base_max_hit
    );

    // Conversely, if profile HAS special_staff equipped, simulated loadout with basic_staff MUST NOT use staff_spell!
    p.skill_loadouts
        .insert("MelvorBase:Combat".into(), l_special.clone());
    let mut l_basic = l_special.clone();
    l_basic
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:basic_staff".into());
    let sum_without_staff =
        build_encounter_summary(&c, &p, &l_basic, "test:dummy", None, false).unwrap();
    assert!(
        sum_without_staff.player_snapshot.base_max_hit < 100,
        "simulated loadout without special_staff must reject staff_spell even when profile has it equipped (base_max_hit={})",
        sum_without_staff.player_snapshot.base_max_hit
    );

    // NEW-COMB-01: AstralSpells spell book requires Magic 80.
    let mut l_astral = l_basic.clone();
    l_astral.magic_spell = Some("test:astral_spell".into());
    let sum_low_magic =
        build_encounter_summary(&c, &p, &l_astral, "test:dummy", None, false).unwrap();
    assert!(
        sum_low_magic.player_snapshot.base_max_hit < 100,
        "AstralSpells spell must be rejected at Magic 50 (base_max_hit={})",
        sum_low_magic.player_snapshot.base_max_hit
    );

    p.set_skill_level("MelvorBase:Magic", 80);
    let sum_high_magic =
        build_encounter_summary(&c, &p, &l_astral, "test:dummy", None, false).unwrap();
    assert!(
        sum_high_magic.player_snapshot.base_max_hit >= 300,
        "AstralSpells spell must be accepted at Magic 80 (base_max_hit={})",
        sum_high_magic.player_snapshot.base_max_hit
    );
}

// ==================== AUD-SKILL-01 & AUD-SKILL-02 ====================

#[test]
fn aud_skill_01_and_02_equipment_extra_consumables_and_no_toolbelt_double_apply() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    // Offhand Lit Lantern: Equipment capability granting +10 FlatMaxHit.
    let lantern = equip_item(
        "test:lantern",
        10,
        "MelvorBase:Offhand",
        None,
        Some(ModifierBundle {
            component: vec![comp_mod_local(
                "MelvorBase:Character",
                "FlatMaxHit",
                10.0,
                char_ctx("Player"),
            )],
            ..Default::default()
        }),
        None,
    );
    c.items.insert(lantern.id.clone(), lantern);

    // Toolbelt consumable & Potion.
    c.toolbelt_slots.insert(
        "test:tb_slot".into(),
        ToolbeltSlot {
            id: "test:tb_slot".into(),
            display_name: "TbSlot".into(),
            fits_type: "test:tb_type".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            unlock_requirements: vec![],
        },
    );
    c.items.insert(
        "test:tb_item".into(),
        item(
            "test:tb_item",
            5,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "test:tb_type".into(),
                    bonuses: Some(ModifierBundle {
                        component: vec![comp_mod(
                            "MelvorBase:WoodcuttingAction",
                            "DoublingChance",
                            0.10,
                        )],
                        ..Default::default()
                    }),
                    consumes_on: vec![],
                    can_equip_quantity: false,
                    requirements: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.items.insert(
        "test:pot_item".into(),
        item(
            "test:pot_item",
            5,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:Potion".into(),
                    bonuses: Some(ModifierBundle {
                        component: vec![comp_mod(
                            "MelvorBase:WoodcuttingAction",
                            "PreservationChance",
                            0.05,
                        )],
                        ..Default::default()
                    }),
                    consumes_on: vec![],
                    can_equip_quantity: false,
                    requirements: vec![],
                }),
                ..Default::default()
            },
        ),
    );

    let mut p = make_combat_profile(30);
    set_item_stock(&mut p, "test:lantern", 5);
    set_item_stock(&mut p, "test:tb_item", 5);
    set_item_stock(&mut p, "test:pot_item", 5);

    // AUD-SKILL-01: Disabled or 0-stock extra_consumables suppresses Offhand lantern bonuses.
    let mut l_eq = SkillLoadout::default();
    l_eq.equipment
        .insert("MelvorBase:Offhand".into(), "test:lantern".into());
    l_eq.extra_consumables.insert(
        "offhand_cfg".into(),
        ConsumableSlotConfig {
            item_id: "test:lantern".into(),
            depletion_mode: DepletionMode::Deplete,
            enabled: false,
            quantity_override: Some(0),
        },
    );
    let mut ctx_c = ModifierContext::for_combat();
    ctx_c.require_consumable_stock = true;
    let stats_off = aggregate_stats(&c, &p, &l_eq, &ctx_c);
    assert_eq!(
        stats_off.component_value("MelvorBase:Character", "FlatMaxHit"),
        0.0,
        "disabled/0-stock extra_consumables must suppress equipment bonuses"
    );

    l_eq.extra_consumables
        .get_mut("offhand_cfg")
        .unwrap()
        .enabled = true;
    l_eq.extra_consumables
        .get_mut("offhand_cfg")
        .unwrap()
        .quantity_override = Some(3);
    let stats_on = aggregate_stats(&c, &p, &l_eq, &ctx_c);
    assert_eq!(
        stats_on.component_value("MelvorBase:Character", "FlatMaxHit"),
        10.0,
        "active extra_consumables with stock > 0 must grant equipment bonuses"
    );

    // AUD-SKILL-02: Toolbelt + differently-keyed extra_consumables and Potion + extra_consumables
    // must NEVER double-apply modifiers.
    let mut l_sk = SkillLoadout::default();
    l_sk.toolbelt
        .insert("test:tb_slot".into(), "test:tb_item".into());
    l_sk.extra_consumables.insert(
        "different_key_for_tb".into(),
        ConsumableSlotConfig::new("test:tb_item", DepletionMode::Infinite),
    );
    l_sk.potion = Some(ConsumableSlotConfig::new(
        "test:pot_item",
        DepletionMode::Infinite,
    ));
    l_sk.extra_consumables.insert(
        "different_key_for_pot".into(),
        ConsumableSlotConfig::new("test:pot_item", DepletionMode::Infinite),
    );
    let ctx_wc = ModifierContext::for_skill("MelvorBase:Woodcutting");
    let stats_wc = aggregate_stats(&c, &p, &l_sk, &ctx_wc);
    assert!(
        (stats_wc.component_value("MelvorBase:WoodcuttingAction", "DoublingChance") - 0.10).abs()
            < 1e-9,
        "toolbelt item in extra_consumables under a different key must not double-apply"
    );
    assert!(
        (stats_wc.component_value("MelvorBase:WoodcuttingAction", "PreservationChance") - 0.05)
            .abs()
            < 1e-9,
        "potion item in extra_consumables must not double-apply"
    );
}

// ==================== AUD-SKILL-03 ====================

#[test]
fn aud_skill_03_agility_difficulty_met_checks_unlock_and_clamps_level_cap() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    c.agility_obstacles.insert(
        "test:obs".into(),
        AgilityObstacle {
            id: "test:obs".into(),
            display_name: "Obs".into(),
            icon: String::new(),
            base_interval: 1000.0,
            technique: None,
            difficulty: 5.0,
            damage: 0.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: vec![],
        },
    );
    // Locked technique (requires Agility 50)
    c.agility_techniques.insert(
        "test:tech_locked".into(),
        AgilityTechnique {
            id: "test:tech_locked".into(),
            display_name: "Locked".into(),
            icon: String::new(),
            level_cap: 10,
            unlock_requirements: vec![req_level("MelvorBase:Agility", 50)],
            difficulty_met_bonuses: vec![comp_mod(
                "MelvorBase:Agility",
                "FlatObstacleDifficulty",
                100.0,
            )],
            training_location: None,
        },
    );
    // Over-capped technique (level_cap = 3 < difficulty 5.0, even though profile says 10)
    c.agility_techniques.insert(
        "test:tech_capped".into(),
        AgilityTechnique {
            id: "test:tech_capped".into(),
            display_name: "Capped".into(),
            icon: String::new(),
            level_cap: 3,
            unlock_requirements: vec![],
            difficulty_met_bonuses: vec![comp_mod(
                "MelvorBase:AgilityAction",
                "FlatInterval",
                -100.0,
            )],
            training_location: None,
        },
    );
    // Eligible technique (unlocked at Agility 10, level 5 <= cap 10, 5 >= difficulty 5.0)
    c.agility_techniques.insert(
        "test:tech_ok".into(),
        AgilityTechnique {
            id: "test:tech_ok".into(),
            display_name: "Ok".into(),
            icon: String::new(),
            level_cap: 10,
            unlock_requirements: vec![req_level("MelvorBase:Agility", 10)],
            difficulty_met_bonuses: vec![comp_mod(
                "MelvorBase:AgilityAction",
                "FlatInterval",
                -25.0,
            )],
            training_location: None,
        },
    );

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Agility", 10);
    for (id, lvl) in [
        ("test:tech_locked", 10),
        ("test:tech_capped", 10),
        ("test:tech_ok", 5),
    ] {
        p.agility_techniques.insert(
            id.into(),
            AgilityTechniqueProgress {
                level: lvl,
                xp: 0.0,
            },
        );
    }

    let mut ctx = ModifierContext::for_skill("MelvorBase:Agility");
    ctx.agility_obstacle_id = Some("test:obs".into());
    let stats = aggregate_stats(&c, &p, &SkillLoadout::default(), &ctx);
    // Per DLL `AgilityTechniquesComponent.OnDataLoaded` + `ActiveAgilityObstacle.UpdateTechniqueDifficultyModifiers`,
    // every technique exists from level 1 and grants `DifficultyMetBonuses` whenever its
    // `level_cap`-clamped level meets obstacle difficulty (regardless of training `unlock_requirements`).
    assert_eq!(
        stats.component_value("MelvorBase:Agility", "FlatObstacleDifficulty"),
        100.0,
        "DLL parity: AgilityTechnique meeting difficulty grants DifficultyMetBonuses without gating on training unlock_requirements"
    );
    assert_eq!(
        stats.component_value("MelvorBase:AgilityAction", "FlatInterval"),
        -25.0,
        "level_cap-clamped AgilityTechnique below difficulty must not apply"
    );
}

// ==================== AUD-SKILL-04 ====================

#[test]
fn aud_skill_04_consumables_skips_non_toolbelt_and_empty_consumes_on_catalog_items() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    c.items.insert(
        "test:log".into(),
        item("test:log", 1, ItemCapabilities::default()),
    );
    c.woodcutting_recipes.insert(
        "test:tree".into(),
        WoodcuttingRecipe {
            id: "test:tree".into(),
            display_name: "Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "test:log".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Catalog equipment-only item (e.g. Offhand Lit Lantern: no toolbelt capability)
    let lantern = equip_item("test:lantern", 10, "MelvorBase:Offhand", None, None, None);
    c.items.insert(lantern.id.clone(), lantern);
    // Catalog static toolbelt item (empty consumes_on)
    c.items.insert(
        "test:static_tb".into(),
        item(
            "test:static_tb",
            10,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:Tool".into(),
                    bonuses: None,
                    consumes_on: vec![],
                    can_equip_quantity: false,
                    requirements: vec![],
                }),
                ..Default::default()
            },
        ),
    );

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Woodcutting", 10);
    set_item_stock(&mut p, "test:lantern", 5);
    set_item_stock(&mut p, "test:static_tb", 5);

    let mut l = SkillLoadout::default();
    l.extra_consumables.insert(
        "offhand".into(),
        ConsumableSlotConfig::new("test:lantern", DepletionMode::Deplete),
    );
    l.extra_consumables.insert(
        "static_tool".into(),
        ConsumableSlotConfig::new("test:static_tb", DepletionMode::Deplete),
    );

    let cfg = SkillSimConfig {
        stop_condition: StopCondition::Actions(3),
        ignore_unlock_requirements: true,
        ..Default::default()
    };
    let out = simulate_skill_trial(
        &c,
        &p,
        &l,
        &SkillActionTarget::Woodcutting {
            recipe_id: "test:tree".into(),
        },
        &cfg,
        &mut rng(12),
    );
    assert_eq!(out.actions_completed, 3);
    assert!(
        out.consumables_consumed.is_empty(),
        "catalog items without toolbelt capability or with empty consumes_on must not be consumed on skill actions, got {:?}",
        out.consumables_consumed
    );
}

// ==================== AUD-SKILL-05 ====================

#[test]
fn aud_skill_05_hunting_refreshes_rare_species_and_access_when_dirty_on_final_track() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Hunting".into(),
        skill("MelvorBase:Hunting", "Hunting", false),
    );
    c.items.insert(
        "test:pelt".into(),
        item("test:pelt", 1, ItemCapabilities::default()),
    );
    c.items.insert(
        "test:rare_pelt".into(),
        item("test:rare_pelt", 10, ItemCapabilities::default()),
    );
    c.toolbelt_slots.insert(
        "test:hunt_charm_slot".into(),
        ToolbeltSlot {
            id: "test:hunt_charm_slot".into(),
            display_name: "CharmSlot".into(),
            fits_type: "test:hunt_charm_type".into(),
            skill_id: Some("MelvorBase:Hunting".into()),
            unlock_requirements: vec![],
        },
    );
    // 1-charge consumable consumed on GlobalActionPerformed (including tracking sub-action)
    // granting +1.0 FlatRareSpeciesChance.
    c.items.insert(
        "test:rare_charm".into(),
        item(
            "test:rare_charm",
            1,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "test:hunt_charm_type".into(),
                    bonuses: Some(ModifierBundle {
                        component: vec![comp_mod(
                            "MelvorBase:HuntingAction",
                            "FlatRareSpeciesChance",
                            1.0,
                        )],
                        ..Default::default()
                    }),
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:GlobalActionPerformed".into(),
                        data: json!({}),
                    }],
                    can_equip_quantity: false,
                    requirements: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.hunting_locations.insert(
        "test:woods".into(),
        HuntingLocation {
            id: "test:woods".into(),
            display_name: "Woods".into(),
            icon: String::new(),
            base_survey_interval: 1000.0,
            base_surveying_experience: 1.0,
            base_insights_chance: 0.0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.hunting_animal_species.insert(
        "test:rare_fox".into(),
        HuntingAnimalSpecies {
            id: "test:rare_fox".into(),
            display_name: "RareFox".into(),
            icon: String::new(),
            extra_products: vec![ChanceItemQty {
                item_id: "test:rare_pelt".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
        },
    );

    let make_animal = |reqs: Vec<Requirement>| HuntingAnimal {
        id: "test:fox".into(),
        display_name: "Fox".into(),
        icon: String::new(),
        location: "test:woods".into(),
        tool: None,
        preferred_bait: None,
        bait_modifier_template: vec![],
        trap_type: None,
        base_experience: 10.0,
        log_to_journal: false,
        base_journal_tracking_experience: 0.0,
        base_journal_trapping_experience: 0.0,
        base_min_tracking_steps: 1,
        base_max_tracking_steps: 1,
        base_min_track_interval: 1000.0,
        base_max_track_interval: 1000.0,
        base_min_trap_interval: 1000.0,
        base_max_trap_interval: 1000.0,
        base_track_success_chance: 1.0,
        base_trap_success_chance: 1.0,
        products: vec![ChanceItemQty {
            item_id: "test:pelt".into(),
            quantity: 1,
            chance: 1.0,
            is_collectable: false,
        }],
        surveying_products: vec![],
        rare_species: vec![WeightedSpeciesRef {
            species_id: "test:rare_fox".into(),
            weight: 1.0,
        }],
        base_rare_species_chance: 0.0,
        enable_trapless: true,
        trapless_bonuses: vec![],
        trapless_requirements: vec![],
        requirements: reqs,
        display_requirements: vec![],
    };

    // Part A: Charm has 2 charges (1 spent on Surveying, last charge spent on Tracking step 1).
    // Because stats are dirty before rolling rare species, cache must rebuild with rare_species_chance = 0.0!
    c.hunting_animals
        .insert("test:fox".into(), make_animal(vec![]));
    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Hunting", 10);
    set_item_stock(&mut p, "test:rare_charm", 2);

    let mut l = SkillLoadout::default();
    l.toolbelt
        .insert("test:hunt_charm_slot".into(), "test:rare_charm".into());
    l.extra_consumables.insert(
        "test:hunt_charm_slot".into(),
        ConsumableSlotConfig::new("test:rare_charm", DepletionMode::Deplete),
    );
    let cfg = SkillSimConfig {
        stop_condition: StopCondition::Actions(1),
        ..Default::default()
    };
    let out_a = simulate_skill_trial(
        &c,
        &p,
        &l,
        &SkillActionTarget::Hunting {
            animal_id: "test:fox".into(),
        },
        &cfg,
        &mut rng(13),
    );
    assert_eq!(out_a.actions_completed, 1);
    assert_eq!(
        out_a
            .items_produced
            .get("test:rare_pelt")
            .copied()
            .unwrap_or(0),
        0,
        "rare_species_chance must be refreshed after final tracking step depletes charm"
    );

    // Part B: Same depletion when charm is required for animal access -> must stop before Trapping!
    c.hunting_animals.insert(
        "test:fox".into(),
        make_animal(vec![Requirement {
            is_or: false,
            kind: RequirementKind::ToolbeltItemEquipped {
                skill_id: "MelvorBase:Hunting".into(),
                item_id: "test:rare_charm".into(),
                quantity: 1,
            },
        }]),
    );
    let out_b = simulate_skill_trial(
        &c,
        &p,
        &l,
        &SkillActionTarget::Hunting {
            animal_id: "test:fox".into(),
        },
        &cfg,
        &mut rng(13),
    );
    assert_eq!(out_b.stop_reason, StopReason::RequiredConsumableDepleted);
    assert_eq!(
        out_b.actions_completed, 0,
        "losing access on final tracking step must abort before trapping"
    );
}

// ==================== AUD-SKILL-06 ====================

#[test]
fn aud_skill_06_ranching_rate_respects_offline_cap() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Ranching".into(),
        skill("MelvorBase:Ranching", "Ranching", false),
    );
    c.items.insert(
        "test:milk".into(),
        item("test:milk", 5, ItemCapabilities::default()),
    );
    c.ranching_lands.insert(
        "test:land".into(),
        RanchingLand {
            id: "test:land".into(),
            display_name: "Land".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_enclosures.insert(
        "test:pen".into(),
        RanchingEnclosure {
            id: "test:pen".into(),
            display_name: "Pen".into(),
            icon: String::new(),
            category: None,
            animals: vec!["test:cow".into()],
            animal_limit: 1,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_animals.insert(
        "test:cow".into(),
        RanchingAnimal {
            id: "test:cow".into(),
            display_name: "Cow".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            // 10h active lifespan, 1h product interval
            lifespan_interval: 10.0 * 3_600_000.0,
            product_interval: 3_600_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "test:milk".into(),
                quantity: 10,
            }],
            eats: vec![],
            treats: vec![],
            requires_pets: false,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Ranching", 10);
    p.ranching.unlocked_lands.insert("test:land".into());
    p.ranching.enclosures.insert(
        "test:land".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "test:pen".into(),
            active_upgrades: BTreeSet::new(),
            animals: vec![RanchingAnimalSlot {
                animal_id: "test:cow".into(),
                variant_id: None,
                count: 1,
            }],
            auto_buy_animals: BTreeSet::from(["test:cow".to_string()]),
        },
    );

    let sched_uncapped = AfkSchedule::SingleWindow {
        hours: 16.0,
        offline_cap_hours: None,
    };
    let sched_capped = AfkSchedule::SingleWindow {
        hours: 16.0,
        offline_cap_hours: Some(8.0),
    };

    // Case 1: auto_buy = true -> 8h cap out of 16h window = 0.5 duty fraction => 2.0x wall hours.
    let mut demand_auto = PassiveDemand::ranching("test:cow", Some("test:milk".into()), 100);
    demand_auto.automated_override = Some(true);
    let plan_auto_uncapped =
        partition_passive_slots(&c, &p, &[demand_auto.clone()], &sched_uncapped, true);
    let plan_auto_capped = partition_passive_slots(&c, &p, &[demand_auto], &sched_capped, true);
    let ratio_auto = plan_auto_capped.estimated_passive_wall_hours
        / plan_auto_uncapped.estimated_passive_wall_hours;
    assert!(
        (ratio_auto - 2.0).abs() < 1e-6,
        "auto_buy under 8h/16h cap must take 2.0x wall hours, got ratio {ratio_auto}"
    );

    // Case 2: auto_buy = false, 10h lifespan:
    // - uncapped: dies at 10h -> next checkin at 16h (uptime 10/16)
    // - capped (8h/16h): dies at 18h (8h + 2h) -> next checkin at 32h (uptime 10/32 = 0.5x rate => 2.0x wall hours!)
    p.ranching
        .enclosures
        .get_mut("test:land")
        .unwrap()
        .auto_buy_animals
        .clear();
    let mut demand_manual = PassiveDemand::ranching("test:cow", Some("test:milk".into()), 100);
    demand_manual.automated_override = Some(false);
    let plan_man_uncapped =
        partition_passive_slots(&c, &p, &[demand_manual.clone()], &sched_uncapped, true);
    let plan_man_capped = partition_passive_slots(&c, &p, &[demand_manual], &sched_capped, true);
    let ratio_manual = plan_man_capped.estimated_passive_wall_hours
        / plan_man_uncapped.estimated_passive_wall_hours;
    assert!(
        (ratio_manual - 2.0).abs() < 1e-6,
        "manual rebuy with 10h lifespan under 8h/16h cap must take 2.0x wall hours (32h vs 16h cycle), got ratio {ratio_manual}"
    );
}

// ==================== AUD-ROUTE-04 ====================

#[test]
fn aud_route_04_simulate_astrology_to_knowledge_with_token() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Astrology".into(),
        skill("MelvorBase:Astrology", "Astrology", false),
    );
    c.astrology_constellations.insert(
        "test:star".into(),
        AstrologyConstellation {
            id: "test:star".into(),
            display_name: "Star".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            base_knowledge: 5.0,
            minor_node_unlock_knowledge: vec![],
            minor_nodes: vec![],
            minor_nodes_per_major_node: 0,
            major_nodes: vec![],
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.items.insert(
        "test:astro_pot".into(),
        item(
            "test:astro_pot",
            5,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:Potion".into(),
                    bonuses: None,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:GlobalActionPerformed".into(),
                        data: json!({}),
                    }],
                    can_equip_quantity: false,
                    requirements: vec![],
                }),
                ..Default::default()
            },
        ),
    );

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Astrology", 10);
    p.time_weather = TimeWeatherConfig::AverageFullCycle;
    set_item_stock(&mut p, "test:astro_pot", 1);

    // Loadout sets potion to Infinite with a bogus 999 quantity_override.
    // simulate_astrology_to_knowledge_with_token MUST normalize it to Deplete + quantity_override = None!
    let mut astro_loadout = SkillLoadout::default();
    astro_loadout.potion = Some(ConsumableSlotConfig {
        item_id: "test:astro_pot".into(),
        depletion_mode: DepletionMode::Infinite,
        enabled: true,
        quantity_override: Some(999),
    });
    p.skill_loadouts
        .insert("MelvorBase:Astrology".into(), astro_loadout);

    let out = simulate_astrology_to_knowledge_with_token(
        &c,
        &p,
        "test:star",
        25.0,
        10.0,
        &mut rng(15),
        None,
    );
    assert!(out.actions_completed >= 5);
    assert_eq!(
        out.consumables_consumed
            .get("test:astro_pot")
            .copied()
            .unwrap_or(0),
        1,
        "Astrology helper must normalize consumables to Deplete with bank stock (1)"
    );

    // Cancelled SimJobToken must stop immediately.
    let token = SimJobToken::new();
    let _newer = token.next_generation();
    let out_cancelled = simulate_astrology_to_knowledge_with_token(
        &c,
        &p,
        "test:star",
        25.0,
        10.0,
        &mut rng(15),
        Some(&token),
    );
    assert_eq!(out_cancelled.stop_reason, StopReason::Cancelled);
    assert_eq!(out_cancelled.actions_completed, 0);
}

#[test]
fn aud_r1_slayer_override_activates_gated_prayer_and_keeps_default_fallback() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    // Default Melee sword vs override staff required by prayer unlock requirement.
    let mut sword = equip_item(
        "test:melee_sword",
        10,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Melee".into(),
            damage_type: "MelvorBase:Normal".into(),
            elements: vec!["MelvorBase:Neutral".into()],
            required_ammo_type: None,
        }),
        None,
        None,
    );
    sword
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1000.0);
    c.items.insert(sword.id.clone(), sword);

    let mut staff = equip_item(
        "test:staff",
        10,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Staff".into(),
            damage_type: "MelvorBase:Normal".into(),
            elements: vec!["MelvorBase:Fire".into()],
            required_ammo_type: None,
        }),
        None,
        None,
    );
    staff
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1000.0);
    c.items.insert(staff.id.clone(), staff);

    c.spell_books.insert(
        "MelvorBase:Standard".into(),
        SpellBook {
            id: "MelvorBase:Standard".into(),
            display_name: "Standard".into(),
            icon: String::new(),
            requirements: vec![],
        },
    );
    let mut bolt_stats = CombatStatsBlock::default();
    bolt_stats
        .stats
        .insert("MelvorBase:SpellMaxHit".into(), 20.0);
    c.magic_spells.insert(
        "test:bolt".into(),
        MagicSpell {
            id: "test:bolt".into(),
            display_name: "Bolt".into(),
            icon: String::new(),
            book: "MelvorBase:Standard".into(),
            element: "MelvorBase:Fire".into(),
            stats: bolt_stats,
            rune_costs: vec![],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );
    c.prayer_slots.insert(
        "MelvorBase:Prayer1".into(),
        PrayerSlot {
            id: "MelvorBase:Prayer1".into(),
            fits_type: "MelvorBase:Prayer1".into(),
            unlock_requirements: vec![],
        },
    );
    c.prayers.insert(
        "test:staff_prayer".into(),
        Prayer {
            id: "test:staff_prayer".into(),
            display_name: "Staff Prayer".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:Prayer1".into(),
            bonuses: Some(ModifierBundle {
                component: vec![comp_mod_local(
                    "MelvorBase:Character",
                    "FlatMaxHit",
                    5.0,
                    char_ctx("Player"),
                )],
                ..Default::default()
            }),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 1,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:OnAttack".into(),
                data: json!({"Character": {"Component": "Player"}}),
            }),
            unlock_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::EquipmentItemEquipped {
                    item_id: "test:staff".into(),
                    quantity: 1,
                },
            }],
        },
    );

    c.items.insert(
        "test:r1_food".into(),
        item(
            "test:r1_food",
            1,
            ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 50,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
        ),
    );
    let e_melee = enemy("test:e_melee", 5, 1, 1, 0.0, 60_000.0);
    let e_magic = enemy("test:e_magic", 5, 1, 1, 0.0, 60_000.0);
    c.enemies.insert(e_melee.id.clone(), e_melee);
    c.enemies.insert(e_magic.id.clone(), e_magic);
    c.combat_areas.insert(
        "test:area".into(),
        combat_area("test:area", vec!["test:e_melee", "test:e_magic"], 0),
    );
    c.slayer_masters.insert(
        "test:master".into(),
        slayer_master("test:master", vec!["test:area"], vec![]),
    );

    let mut p = make_combat_profile(30);
    p.owned_pool.set_currency("MelvorBase:PrayerPoints", 10_000);
    let mut default_lo = SkillLoadout::default();
    default_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:melee_sword".into());
    default_lo.attack_stance = Some("MelvorBase:Stab".into());
    default_lo.food = Some(ConsumableSlotConfig::new(
        "test:r1_food",
        DepletionMode::Infinite,
    ));
    p.skill_loadouts
        .insert("MelvorBase:Combat".into(), default_lo);

    let mut magic_ov = SkillLoadout::default();
    magic_ov
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:staff".into());
    magic_ov.attack_stance = Some("MelvorBase:MagicStandard".into());
    magic_ov.magic_spell = Some("test:bolt".into());
    magic_ov.food = Some(ConsumableSlotConfig::new(
        "test:r1_food",
        DepletionMode::Infinite,
    ));
    magic_ov
        .prayers
        .insert("MelvorBase:Prayer1".into(), "test:staff_prayer".into());
    p.slayer_preferences
        .enemy_loadouts
        .insert("test:e_magic".into(), magic_ov);
    p.slayer_preferences
        .masters
        .insert("test:master".into(), SlayerMasterConfig::default());

    let cfg = CombatSimConfig::default();
    let out = run_slayer_master_trial(
        &c,
        &p,
        "test:master",
        SlayerStopCondition::Tasks(12),
        None,
        &cfg,
        &mut rng(77),
    );
    assert_eq!(
        out.tasks_completed, 12,
        "stop_reason={:?}, deaths={}, elapsed_hours={}",
        out.stop_reason, out.deaths, out.elapsed_hours
    );
    assert!(
        out.prayer_points_consumed > 0,
        "override's EquipmentItemEquipped-gated prayer must activate during Slayer task switch"
    );
    assert!(
        out.xp_gained
            .get("MelvorBase:Attack")
            .copied()
            .unwrap_or(0.0)
            > 0.0,
        "non-overridden enemy must still fall back to default Melee combat loadout"
    );
}

#[test]
fn aud_r2_duplicate_potion_and_extra_consumable_depletes_without_buff_resurrection() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    c.items.insert(
        "test:log".into(),
        item("test:log", 1, ItemCapabilities::default()),
    );
    c.woodcutting_recipes.insert(
        "test:tree".into(),
        WoodcuttingRecipe {
            id: "test:tree".into(),
            display_name: "Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2000.0,
            product: ItemQty {
                item_id: "test:log".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.toolbelt_slots.insert(
        "test:pot_slot".into(),
        ToolbeltSlot {
            id: "test:pot_slot".into(),
            display_name: "PotSlot".into(),
            fits_type: "test:pot_type".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            unlock_requirements: vec![],
        },
    );
    c.items.insert(
        "test:dup_pot".into(),
        item(
            "test:dup_pot",
            5,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "test:pot_type".into(),
                    bonuses: Some(ModifierBundle {
                        component: vec![comp_mod(
                            "MelvorBase:WoodcuttingAction",
                            "FlatInterval",
                            -500.0,
                        )],
                        ..Default::default()
                    }),
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:WoodcuttingCutTree".into(),
                        data: json!({}),
                    }],
                    can_equip_quantity: false,
                    requirements: vec![],
                }),
                ..Default::default()
            },
        ),
    );

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Woodcutting", 10);
    set_item_stock(&mut p, "test:dup_pot", 2);
    let mut lo = SkillLoadout::default();
    lo.potion = Some(ConsumableSlotConfig::new(
        "test:dup_pot",
        DepletionMode::Deplete,
    ));
    lo.extra_consumables.insert(
        "test:pot_slot".into(),
        ConsumableSlotConfig::new("test:dup_pot", DepletionMode::Deplete),
    );
    p.skill_loadouts
        .insert("MelvorBase:Woodcutting".into(), lo.clone());

    let cfg = SkillSimConfig {
        stop_condition: StopCondition::Actions(20),
        ..Default::default()
    };
    let out = simulate_skill_trial(
        &c,
        &p,
        &lo,
        &SkillActionTarget::Woodcutting {
            recipe_id: "test:tree".into(),
        },
        &cfg,
        &mut rng(99),
    );
    assert_eq!(out.actions_completed, 20);
    assert_eq!(
        out.consumables_consumed
            .get("test:dup_pot")
            .copied()
            .unwrap_or(0),
        2,
        "duplicate potion + extra_consumables must consume exactly 2 charges total"
    );
    // 2 boosted actions (1.5s each = 3.0s) + 18 unboosted actions (2.0s each = 36.0s) = 39.0s.
    // If the shadowed extra_consumables entry resurrected the buff, elapsed time would be 30.0s.
    let elapsed_s = out.elapsed_hours * 3600.0;
    assert!(
        (elapsed_s - 39.0).abs() < 0.2,
        "depleted duplicate consumable must NOT resurrect buff: expected ~39.0s, got {elapsed_s:.3}s"
    );
}
