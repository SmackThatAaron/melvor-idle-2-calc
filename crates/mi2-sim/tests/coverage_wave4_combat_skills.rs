#![allow(clippy::field_reassign_with_default)]

//! Wave 4D targeted synthetic integration tests for remaining uncovered production lines in
//! `combat/*`, `skills/*`, and `stats.rs`.

#[path = "support/cov_fixtures.rs"]
mod cov_fixtures;

use std::collections::BTreeMap;
use std::sync::Arc;

use cov_fixtures::{
    GP, SC, add_combat_foundation, combat_area, comp_mod, enemy, equip_item, item, req_level,
    req_shop, shop_unlock, simple_agility_course, skill, slayer_master,
};
use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    ActiveRareBonusEvent, ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout,
    TimeWeatherConfig,
};
use mi2_data::{
    AgilityCourse, AgilityCoursePath, AgilityObstacle, AgilityTechnique, ArtisanRecipe,
    AstralOfferingsReward, AstralOfferingsRewardMode, AstrologyBonusesEvent,
    AstrologyConstellation, Attack, AttackChance, ChanceItemQty, CombatEffectDef, CombatStatsBlock,
    ComponentModifier, ComponentRef, CostBundle, CurrencyQty, CurrencyRange, DropPool, DungeonWave,
    DungeonWaveEnemy, EnemyStanceWeight, EquipmentCapability, FoodCapability, GameCatalog,
    HuntingAnimal, HuntingLocation, HuntingTrapCapability, Imbuement, Item, ItemCapabilities,
    ItemQty, ItemRange, MagicSpell, ModifierBundle, OvergrowthEffect, Prayer, PrayerSlot,
    RareBonusesEvent, StatKey, ThievingRecipe, TimedCompletionReward, ToolbeltCapability,
    ToolbeltSlot, TypedData, WeaponCapability, WeightedItemDrop, WoodcuttingRecipe,
};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::combat::cache::{
    MicroBracketCache, apply_bootstrapped_sample_to_session, can_safely_bootstrap_next,
};
use mi2_sim::combat::dungeon::roll_wave_enemy;
use mi2_sim::combat::effects::{
    CombatEffectsStore, CombatSide, ConfiguredEffectSpec, EffectKind, FormulaRollInput,
};
use mi2_sim::combat::slayer::run_slayer_master_trial;
use mi2_sim::combat::tick::{
    ActiveConsumableMask, CombatSessionState, EncounterSample, build_encounter_summary,
    build_fight_snapshot, check_stop_condition, roll_drop_pool, roll_enemy_stance,
    run_enemy_encounter,
};
use mi2_sim::combat::{
    CombatSimConfig, CombatStopCondition, CombatStopReason, CombatTarget, CombatTrialOutcome,
    SlayerStopCondition, simulate_combat_trial, simulate_combat_trial_with_config,
};
use mi2_sim::runner::{SimJobToken, SimRunner};
use mi2_sim::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, StopReason,
    simulate_skill_trial,
};
use mi2_sim::stats::{ModifierContext, aggregate_stats};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

fn rng(seed: u64) -> Xoshiro256PlusPlus {
    Xoshiro256PlusPlus::seed_from_u64(seed)
}

fn empty_effect_def(id: &str) -> CombatEffectDef {
    CombatEffectDef {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        is_positive: true,
        modifiers: Vec::new().into(),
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

fn food_item(id: &str, healing: i64, bonuses: Option<ModifierBundle>) -> Item {
    item(
        id,
        1,
        ItemCapabilities {
            food: Some(FoodCapability {
                base_healing: healing,
                bonuses,
                bonuses_component: None,
            }),
            ..Default::default()
        },
    )
}

fn toolbelt_item(
    id: &str,
    fits_in_slot: &str,
    bonuses: Option<ModifierBundle>,
    consumes_on: Vec<TypedData>,
) -> Item {
    item(
        id,
        1,
        ItemCapabilities {
            toolbelt: Some(ToolbeltCapability {
                fits_in_slot: fits_in_slot.into(),
                requirements: vec![],
                bonuses,
                can_equip_quantity: true,
                consumes_on,
            }),
            ..Default::default()
        },
    )
}

fn make_bow(id: &str, ammo_type: &str, interval_ms: f64, str_bonus: f64) -> Item {
    let mut stats = CombatStatsBlock::default();
    stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), interval_ms);
    stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".into(), str_bonus);
    stats
        .stats
        .insert("MelvorBase:RangedAttackBonus".into(), 1000.0);
    item(
        id,
        10,
        ItemCapabilities {
            equipment: Some(EquipmentCapability {
                equipment_type: "MelvorBase:CombatEquipment".into(),
                occupies_slots: vec!["MelvorBase:Weapon".into()],
                requirements: vec![],
                stats,
                bonuses: None,
                can_equip_quantity: false,
                attacks: vec![],
                ammo_type: None,
                consumes_on: vec![],
            }),
            weapon: Some(WeaponCapability {
                weapon_type: "MelvorBase:Bow".into(),
                elements: vec!["MelvorBase:None".into()],
                damage_type: "MelvorBase:Normal".into(),
                required_ammo_type: Some(ammo_type.into()),
            }),
            ..Default::default()
        },
    )
}

fn make_melee_weapon(id: &str, interval_ms: f64, str_bonus: f64, atk_bonus: f64) -> Item {
    let mut stats = CombatStatsBlock::default();
    stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), interval_ms);
    stats
        .stats
        .insert("MelvorBase:MeleeStrengthBonus".into(), str_bonus);
    stats
        .stats
        .insert("MelvorBase:StabAttackBonus".into(), atk_bonus);
    item(
        id,
        10,
        ItemCapabilities {
            equipment: Some(EquipmentCapability {
                equipment_type: "MelvorBase:CombatEquipment".into(),
                occupies_slots: vec!["MelvorBase:Weapon".into()],
                requirements: vec![],
                stats,
                bonuses: None,
                can_equip_quantity: false,
                attacks: vec![],
                ammo_type: None,
                consumes_on: vec![],
            }),
            weapon: Some(WeaponCapability {
                weapon_type: "MelvorBase:Melee".into(),
                elements: vec!["MelvorBase:None".into()],
                damage_type: "MelvorBase:Normal".into(),
                required_ammo_type: None,
            }),
            ..Default::default()
        },
    )
}

fn make_staff(id: &str, element: &str, interval_ms: f64) -> Item {
    let mut stats = CombatStatsBlock::default();
    stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), interval_ms);
    stats
        .stats
        .insert("MelvorBase:MagicAttackBonus".into(), 1000.0);
    item(
        id,
        10,
        ItemCapabilities {
            equipment: Some(EquipmentCapability {
                equipment_type: "MelvorBase:CombatEquipment".into(),
                occupies_slots: vec!["MelvorBase:Weapon".into()],
                requirements: vec![],
                stats,
                bonuses: None,
                can_equip_quantity: false,
                attacks: vec![],
                ammo_type: None,
                consumes_on: vec![],
            }),
            weapon: Some(WeaponCapability {
                weapon_type: "MelvorBase:Staff".into(),
                elements: vec![element.into()],
                damage_type: "MelvorBase:Normal".into(),
                required_ammo_type: None,
            }),
            ..Default::default()
        },
    )
}

fn combat_profile(lvl: u32) -> PlayerProfile {
    let mut p = PlayerProfile::default();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
        "MelvorBase:Ranged",
        "MelvorBase:Magic",
        "MelvorBase:Slayer",
        "MelvorBase:Prayer",
    ] {
        p.set_skill_level(s, lvl);
    }
    p
}

// =========================================================================
// 1. Infinite-weight fallbacks + wide-span next_inclusive_i64
// Covers:
//   - combat/dungeon.rs:29 (`roll_wave_enemy` loop fallthrough)
//   - combat/tick.rs:4484 (`roll_enemy_stance` loop fallthrough)
//   - combat/tick.rs:498 (`roll_next_attack` loop fallthrough)
//   - skills/mod.rs:567 (`next_inclusive_i64` span > u64::MAX)
// =========================================================================
#[test]
fn dungeon_stance_attack_fallthroughs_and_wide_span_drop_pool() {
    // Find a seed whose first next_double is > 0.5 so finite equal weights pick index 1,
    // proving the infinite-weight path specifically hits the loop fallthrough returning index 0.
    let mut chosen_seed = 0u64;
    for seed in 1..200u64 {
        let wave_fin = DungeonWave {
            count: 1,
            enemies: vec![
                DungeonWaveEnemy {
                    enemy_id: "e0".into(),
                    weight: 1.0,
                },
                DungeonWaveEnemy {
                    enemy_id: "e1".into(),
                    weight: 1.0,
                },
            ],
        };
        if roll_wave_enemy(&wave_fin, &mut rng(seed)) == Some("e1") {
            chosen_seed = seed;
            break;
        }
    }
    assert_ne!(chosen_seed, 0);

    // combat/dungeon.rs:29 — total = inf, r = next_double * inf = inf, inf - 1e308 = inf > 0
    let wave_inf = DungeonWave {
        count: 1,
        enemies: vec![
            DungeonWaveEnemy {
                enemy_id: "e0".into(),
                weight: 1e308,
            },
            DungeonWaveEnemy {
                enemy_id: "e1".into(),
                weight: 1e308,
            },
        ],
    };
    assert_eq!(
        roll_wave_enemy(&wave_inf, &mut rng(chosen_seed)),
        Some("e0")
    );

    // combat/tick.rs:4484 — roll_enemy_stance fallthrough with infinite total weight
    let mut e_fin = enemy("e_st", 10, 1, 1, 0.0, 2000.0);
    e_fin.stances = vec![
        EnemyStanceWeight {
            stance_id: "MelvorBase:Stab".into(),
            weight: 1.0,
        },
        EnemyStanceWeight {
            stance_id: "MelvorBase:Crush".into(),
            weight: 1.0,
        },
    ];
    assert_eq!(
        roll_enemy_stance(&e_fin, &mut rng(chosen_seed)),
        "MelvorBase:Crush"
    );

    let mut e_inf = e_fin.clone();
    e_inf.stances[0].weight = 1e308;
    e_inf.stances[1].weight = 1e308;
    assert_eq!(
        roll_enemy_stance(&e_inf, &mut rng(chosen_seed)),
        "MelvorBase:Stab"
    );

    // combat/tick.rs:498 — roll_next_attack fallthrough when normalized attack chance is NaN
    // (AttackChance with chance = INFINITY produces grouped[id]/total = inf/inf = NaN,
    // so `roll < acc` is always false and roll_next_attack returns `&attacks[0].attack`).
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.attacks.insert(
        "atk:inf_first".into(),
        Attack {
            id: "atk:inf_first".into(),
            display_name: "InfFirst".into(),
            damage_type: Some("MelvorBase:Normal".into()),
            hits: vec![json!({
                "Delay": 0.0,
                "RepeatCount": 1,
                "RepeatInterval": 0.0,
                "Damage": [{"Character": "Source", "Formula": {"Type": "MelvorBase:Fixed", "Data": {"Damage": 5}}}]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![],
            on_hit_effects: vec![json!({
                "Effect": {"Type": "MelvorBase:TurnCounting", "Data": {"Effect": "eff:mark"}},
                "AppliesTo": "Target",
                "Chance": 1.0
            })],
        },
    );
    let mut mark_eff = empty_effect_def("eff:mark");
    mark_eff.default_turns = Some(2);
    c.turn_counting_effects.insert("eff:mark".into(), mark_eff);
    let mut e_atk = enemy("e_inf_atk", 500, 1, 1, 0.0, 500.0);
    e_atk.attacks = vec![AttackChance {
        attack_id: "atk:inf_first".into(),
        chance: f64::INFINITY,
    }];
    c.enemies.insert("e_inf_atk".into(), e_atk);
    c.items.insert(
        "w:slow".into(),
        make_melee_weapon("w:slow", 5000.0, 50.0, 500.0),
    );
    let p = combat_profile(50);
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "w:slow".into());
    let out = simulate_combat_trial(
        &c,
        &p,
        &lo,
        &CombatTarget::Enemy("e_inf_atk".into()),
        CombatStopCondition::DurationHours(5.0 / 3600.0),
        None,
        &mut rng(7),
    );
    assert!(
        out.effects_applied.get("eff:mark").copied().unwrap_or(0) >= 1,
        "fallthrough attack[0] must execute and apply eff:mark"
    );

    // skills/mod.rs:567 — next_inclusive_i64 span > u64::MAX (min=i64::MIN, max=i64::MAX)
    let pool = DropPool {
        fixed_items: vec![ItemRange {
            item_id: "item:wide".into(),
            min_quantity: i64::MIN,
            max_quantity: i64::MAX,
        }],
        ..Default::default()
    };
    let mut items_out = BTreeMap::new();
    let mut curr_out = BTreeMap::new();
    roll_drop_pool(
        &c,
        &pool,
        0.0,
        0.0,
        0.0,
        &mut items_out,
        &mut curr_out,
        &mut rng(11),
    );
    // next_inclusive_i64 returns min (i64::MIN), then .max(0) produces 0 -> nothing inserted
    assert_eq!(items_out.get("item:wide").copied().unwrap_or(0), 0);
}

// =========================================================================
// 2. AttackCharging remove_on_miss + ApplyChainedEffect unbuffer on turn end
// Covers:
//   - combat/effects.rs:1504 (`remove_on_miss && !was_hit` -> `remove_now = true`)
//   - combat/tick.rs:7634 (`ApplyChainedEffect` calls `unbuffer_after_attack_turn`)
// =========================================================================
#[test]
fn attack_charging_remove_on_miss_and_chained_effect_unbuffer() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    // AttackCharging effect with stacks_required = 3, remove_on_miss = true
    let mut charge_def = empty_effect_def("eff:charge");
    charge_def.stacks_required = Some(3);
    charge_def.remove_on_miss = Some(true);
    charge_def.modifiers = vec![comp_mod("MelvorBase:Character", "FlatMaxHit", 100.0)].into();
    c.attack_charging_effects
        .insert("eff:charge".into(), charge_def);

    // Direct store verification of combat/effects.rs:1504
    let mut store = CombatEffectsStore::default();
    let spec = ConfiguredEffectSpec {
        kind: EffectKind::AttackCharging,
        effect_id: "eff:charge".into(),
        stacks_to_add: Some(1),
        turns: None,
        attacks: None,
        min_stacks: None,
        max_stacks: None,
    };
    let zero_roll = FormulaRollInput {
        min_hit: 0,
        max_hit: 0,
        current_hp: 100,
        max_hp: 100,
        last_attack_damage_dealt: 0,
    };
    let applied = store.apply_effect(
        &c,
        &spec,
        CombatSide::Player,
        CombatSide::Player,
        0,
        false,
        0.0,
        zero_roll,
        zero_roll,
        "MelvorBase:Normal",
        false,
        false,
        false,
        &mut rng(1),
    );
    assert!(applied.applied_or_reapplied);
    assert_eq!(store.player.len(), 1);
    let gen_before = store.generation;
    // Miss while stacks (1) < stacks_required (3) with remove_on_miss == true -> removed!
    store.on_attacked(CombatSide::Player, false);
    assert!(
        store.player.is_empty(),
        "AttackCharging must be removed on miss"
    );
    assert_ne!(store.generation, gen_before);

    // combat/tick.rs:7634 — TurnCounting expires on player turn end and chains a Stun onto Player
    // while player_turn is still `Attack { is_started: true }` -> triggers `unbuffer_after_attack_turn`.
    let mut stun_def = empty_effect_def("eff:chained_stun");
    stun_def.is_positive = false;
    stun_def.default_turns = Some(1);
    c.stun_effects.insert("eff:chained_stun".into(), stun_def);

    let mut tc_def = empty_effect_def("eff:chain_holder");
    tc_def.default_turns = Some(1);
    tc_def.removal_effect = Some(json!({
        "Type": "MelvorBase:Stun",
        "Data": {"Effect": "eff:chained_stun", "Turns": 1}
    }));
    c.turn_counting_effects
        .insert("eff:chain_holder".into(), tc_def);

    c.attacks.insert(
        "atk:apply_holder".into(),
        Attack {
            id: "atk:apply_holder".into(),
            display_name: "ApplyHolder".into(),
            damage_type: Some("MelvorBase:Normal".into()),
            hits: vec![json!({
                "Delay": 0.0,
                "RepeatCount": 1,
                "RepeatInterval": 0.0,
                "Damage": [{"Character": "Source", "Formula": {"Type": "MelvorBase:Fixed", "Data": {"Damage": 1}}}]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![],
            on_hit_effects: vec![json!({
                "Effect": {"Type": "MelvorBase:TurnCounting", "Data": {"Effect": "eff:chain_holder", "Turns": 1}},
                "AppliesTo": "Self",
                "Chance": 1.0
            })],
        },
    );

    let mut w = make_melee_weapon("w:chainer", 1000.0, 1.0, 5000.0);
    w.capabilities.equipment.as_mut().unwrap().attacks = vec![AttackChance {
        attack_id: "atk:apply_holder".into(),
        chance: 1.0,
    }];
    c.items.insert("w:chainer".into(), w);
    c.enemies
        .insert("e:tank".into(), enemy("e:tank", 500, 1, 1, 0.0, 10000.0));

    let p = combat_profile(50);
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "w:chainer".into());
    let out = simulate_combat_trial(
        &c,
        &p,
        &lo,
        &CombatTarget::Enemy("e:tank".into()),
        CombatStopCondition::DurationHours(10.0 / 3600.0),
        None,
        &mut rng(2),
    );
    assert!(
        out.effects_applied
            .get("eff:chain_holder")
            .copied()
            .unwrap_or(0)
            >= 1,
        "TurnCounting holder effect must be applied"
    );
    assert!(
        out.effects_applied
            .get("eff:chained_stun")
            .copied()
            .unwrap_or(0)
            >= 1,
        "expiration of TurnCounting must chain Stun onto player and hit unbuffer_after_attack_turn"
    );
}

// =========================================================================
// 3. Locked equipment/toolbelt slots, depleted toolbelt item, disabled ammo override, missing ammo stall
// Covers:
//   - combat/tick.rs:1440 (toolbelt consuming item with 0 stock -> depleted_items)
//   - combat/tick.rs:1763, 1765 (locked equipment slot skipped in build_fight_snapshot)
//   - combat/tick.rs:1942 (ammo slot enabled=false -> DepletionMode::Deplete)
//   - combat/tick.rs:2390 (locked extra_consumables toolbelt slot skipped in build_fight_snapshot)
//   - combat/tick.rs:3119 (locked extra_consumables toolbelt slot skipped in configured_supplies)
//   - combat/tick.rs:5888 (step_character_turn fallback require_item on player_ammo_item_id)
//   - combat/tick.rs:5895 (can_attack = false when required_ammo_type has no ammo equipped)
// =========================================================================
#[test]
fn combat_locked_slots_depleted_toolbelt_and_ammo_edge_cases() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    // Lock Head slot behind Defence 50
    c.equipment_slots
        .get_mut("MelvorBase:Head")
        .unwrap()
        .unlock_requirements = vec![req_level("MelvorBase:Defence", 50)];
    // Add locked toolbelt slot behind Attack 50
    c.toolbelt_slots.insert(
        "tb:locked".into(),
        ToolbeltSlot {
            id: "tb:locked".into(),
            display_name: "LockedTB".into(),
            skill_id: Some("MelvorBase:Combat".into()),
            fits_type: "tb:locked".into(),
            unlock_requirements: vec![req_level("MelvorBase:Attack", 50)],
        },
    );
    c.toolbelt_slots.insert(
        "tb:open".into(),
        ToolbeltSlot {
            id: "tb:open".into(),
            display_name: "OpenTB".into(),
            skill_id: Some("MelvorBase:Combat".into()),
            fits_type: "tb:open".into(),
            unlock_requirements: vec![],
        },
    );

    let helm_bonus = ModifierBundle {
        component: vec![comp_mod("MelvorBase:Character", "FlatMaxHit", 100.0)],
        ..Default::default()
    };
    c.items.insert(
        "eq:helm".into(),
        equip_item(
            "eq:helm",
            10,
            "MelvorBase:Head",
            None,
            Some(helm_bonus),
            None,
        ),
    );
    let tb_locked_item = toolbelt_item(
        "item:tb_locked",
        "tb:locked",
        Some(ModifierBundle {
            component: vec![comp_mod("MelvorBase:Character", "FlatMaxHit", 200.0)],
            ..Default::default()
        }),
        vec![TypedData {
            kind: "MelvorBase:EnemyKilled".into(),
            data: json!({}),
        }],
    );
    let tb_zero_item = toolbelt_item(
        "item:tb_zero",
        "tb:open",
        Some(ModifierBundle {
            component: vec![comp_mod("MelvorBase:Character", "FlatMaxHit", 300.0)],
            ..Default::default()
        }),
        vec![TypedData {
            kind: "MelvorBase:EnemyKilled".into(),
            data: json!({}),
        }],
    );
    c.items.insert("item:tb_locked".into(), tb_locked_item);
    c.items.insert("item:tb_zero".into(), tb_zero_item);

    c.items
        .insert("w:bow".into(), make_bow("w:bow", "Arrows", 500.0, 20.0));
    c.items.insert(
        "ammo:arrow".into(),
        equip_item(
            "ammo:arrow",
            1,
            "MelvorBase:Ammo",
            None,
            None,
            Some("Arrows"),
        ),
    );
    c.enemies
        .insert("e:weak".into(), enemy("e:weak", 5, 1, 1, 0.0, 10000.0));

    let mut p = combat_profile(10);
    p.owned_pool.set_consumable_quantity("item:tb_locked", 10);
    p.owned_pool.set_consumable_quantity("ammo:arrow", 5);
    // item:tb_zero intentionally has 0 stock!

    // Case A: locked Head + locked extra_consumables + 0-stock toolbelt item + disabled loadout.ammo with equipped ammo
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "w:bow".into());
    lo.equipment
        .insert("MelvorBase:Head".into(), "eq:helm".into());
    lo.equipment
        .insert("MelvorBase:Ammo".into(), "ammo:arrow".into());
    // Disabled ammo slot config with Infinite mode -> L1942 forces Deplete AND configured_supplies.ammo is None -> L5888 fires!
    lo.ammo = Some(ConsumableSlotConfig {
        item_id: "ammo:arrow".into(),
        enabled: false,
        depletion_mode: DepletionMode::Infinite,
        quantity_override: None,
    });
    lo.toolbelt.insert("tb:open".into(), "item:tb_zero".into());
    lo.extra_consumables.insert(
        "tb:locked".into(),
        ConsumableSlotConfig::new("item:tb_locked", DepletionMode::Deplete),
    );

    let cfg = CombatSimConfig::default();
    let mask = ActiveConsumableMask::initial(&c, &p, &lo, &cfg);
    // L1440: consuming toolbelt item with 0 stock is placed into depleted_items
    assert!(
        mask.depleted_items.contains("item:tb_zero"),
        "0-stock toolbelt consuming item must be marked depleted"
    );

    let mut mask_ammo_on = mask.clone();
    mask_ammo_on.ammo_active = true;
    let snap = build_fight_snapshot(
        &c,
        &p,
        &lo,
        &mask_ammo_on,
        &c.enemies["e:weak"],
        "MelvorBase:Stab",
        None,
        false,
        &cfg,
    );
    // L1763, L1765: Head slot is locked at Defence 10
    assert!(
        !snap
            .active_equip_slots
            .iter()
            .any(|s| s == "MelvorBase:Head")
    );
    // L1942: disabled ammo config falls back to Deplete
    assert_eq!(snap.player_ammo_depletion_mode, DepletionMode::Deplete);
    // L2390 & L3119: locked extra_consumables slot excluded from triggers and required_items
    assert!(
        !snap
            .player_consumable_triggers
            .iter()
            .any(|t| t.item_id == "item:tb_locked")
    );

    // Run encounter with ammo_active=true while base_loadout.ammo.enabled=false:
    // L5888 records required_items["ammo:arrow"] even though configured_supplies.ammo is None,
    // and arrows actually deplete (proving L1942 Deplete mode)!
    let mut sess_ammo = CombatSessionState::new(&c, &p, &lo, 100, &cfg);
    sess_ammo.mask.ammo_active = true;
    let (sample_ammo, _) = run_enemy_encounter(
        &c,
        &mut sess_ammo,
        &c.enemies["e:weak"],
        None,
        false,
        true,
        &cfg,
        None,
        &mut rng(3),
    );
    assert_eq!(sample_ammo.kills, 1);
    assert!(sample_ammo.ammo_consumed >= 1);
    assert!(
        sample_ammo
            .required_items
            .get("ammo:arrow")
            .copied()
            .unwrap_or(0)
            >= 1,
        "L5888 must record ammo requirement when configured_supplies.ammo is None"
    );
    assert_eq!(
        sample_ammo
            .required_items
            .get("item:tb_locked")
            .copied()
            .unwrap_or(0),
        0,
        "L3119 locked extra_consumables slot must not be required"
    );

    // Case B: L5895 — Bow with NO ammo equipped at all stalls with CannotAttackDepleted
    let mut lo_no_ammo = SkillLoadout::default();
    lo_no_ammo
        .equipment
        .insert("MelvorBase:Weapon".into(), "w:bow".into());
    let out_no_ammo = simulate_combat_trial(
        &c,
        &p,
        &lo_no_ammo,
        &CombatTarget::Enemy("e:weak".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut rng(4),
    );
    assert_eq!(
        out_no_ammo.stop_reason,
        CombatStopReason::CannotAttackDepleted
    );
    assert_eq!(out_no_ammo.player_attacks_performed, 0);
}

// =========================================================================
// 4. Analytical lethal warning stacking max_stacks + double ward damage
// Covers:
//   - combat/tick.rs:3412 (`EffectKind::Stacking | DamageOverTime | Bleed` max_stacks scaling)
//   - combat/tick.rs:6647 (double_ward_damage_chance deals 2 ward damage to enemy)
// =========================================================================
#[test]
fn combat_analytical_lethal_stacking_and_double_ward_damage() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    let mut stack_def = empty_effect_def("eff:vuln");
    stack_def.is_positive = false;
    stack_def.max_stacks = Some(5);
    stack_def.modifiers = vec![comp_mod("MelvorBase:Character", "PercentDamageTaken", 0.50)].into();
    c.stacking_effects.insert("eff:vuln".into(), stack_def);

    c.attacks.insert(
        "atk:vuln_hit".into(),
        Attack {
            id: "atk:vuln_hit".into(),
            display_name: "VulnHit".into(),
            damage_type: Some("MelvorBase:Normal".into()),
            hits: vec![json!({
                "Delay": 0.0,
                "RepeatCount": 1,
                "RepeatInterval": 0.0,
                "Damage": [{"Character": "Source", "Formula": {"Type": "MelvorBase:Fixed", "Data": {"Damage": 12}}}]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![json!({
                "Effect": {"Type": "MelvorBase:Stacking", "Data": {"Effect": "eff:vuln"}},
                "AppliesTo": "Target",
                "Chance": 1.0
            })],
            on_hit_effects: vec![],
        },
    );
    let mut e_vuln = enemy("e:vuln", 100, 10, 10, 0.0, 2000.0);
    e_vuln.attacks = vec![AttackChance {
        attack_id: "atk:vuln_hit".into(),
        chance: 1.0,
    }];
    c.enemies.insert("e:vuln".into(), e_vuln);
    c.items
        .insert("food:basic".into(), food_item("food:basic", 50, None));

    // Player has 100 HP -> Auto-Eat safe max hit is 25 (25% threshold).
    // Fixed hit 12 * (1 + 5 * 0.50) = 42 > 25 (lethal!), whereas with max_stacks=1 -> 12 * 1.5 = 18 <= 25 (safe!).
    let p = combat_profile(10);
    let mut lo = SkillLoadout::default();
    lo.food = Some(ConsumableSlotConfig::new(
        "food:basic",
        DepletionMode::Infinite,
    ));
    let summary_5 = build_encounter_summary(&c, &p, &lo, "e:vuln", None, false).unwrap();
    assert!(
        summary_5.lethal_oneshot_warning,
        "5 stacks of +50% damage taken must trigger analytical lethal warning"
    );

    c.stacking_effects.get_mut("eff:vuln").unwrap().max_stacks = Some(1);
    let summary_1 = build_encounter_summary(&c, &p, &lo, "e:vuln", None, false).unwrap();
    assert!(
        !summary_1.lethal_oneshot_warning,
        "1 stack of +50% damage taken must stay safe, proving max_stacks multiplier at L3412"
    );

    // combat/tick.rs:6647 — Player DoubleWardDamageChance deals 2 ward damage (vs 1) to Enemy:
    // Enemy has 50 HP and 4 MaxWard; player deals fixed 100 dmg.
    //   With DoubleWardDamageChance=1.0: hit 1 (4/4 ward -> 1 dmg, ward 4->2), hit 2 (2/4 ward -> 50 dmg -> kill!) = 2 attacks.
    //   With DoubleWardDamageChance=0.0: hit 1 (4/4 -> 1 dmg, ward 4->3), hit 2 (3/4 -> 25 dmg, ward 3->2), hit 3 (2/4 -> 50 dmg -> kill!) = 3 attacks.
    c.attacks.insert(
        "atk:fixed100".into(),
        Attack {
            id: "atk:fixed100".into(),
            display_name: "Fixed100".into(),
            damage_type: Some("MelvorBase:Normal".into()),
            hits: vec![json!({
                "Delay": 0.0,
                "RepeatCount": 1,
                "RepeatInterval": 0.0,
                "Damage": [{"Character": "Source", "Formula": {"Type": "MelvorBase:Fixed", "Data": {"Damage": 100}}}]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![],
            on_hit_effects: vec![],
        },
    );
    let mut e_ward = enemy("e:ward", 5, 1, 1, 0.0, 20000.0);
    e_ward
        .stats
        .stats
        .insert("MelvorBase:MaximumWard".into(), 4.0);
    c.enemies.insert("e:ward".into(), e_ward);
    let mut w_acc = make_melee_weapon("w:accurate", 500.0, 200.0, 100_000.0);
    w_acc.capabilities.equipment.as_mut().unwrap().attacks = vec![AttackChance {
        attack_id: "atk:fixed100".into(),
        chance: 1.0,
    }];
    c.items.insert("w:accurate".into(), w_acc);
    c.items.insert(
        "eq:ward_breaker".into(),
        equip_item(
            "eq:ward_breaker",
            10,
            "MelvorBase:Head",
            None,
            Some(ModifierBundle {
                component: vec![comp_mod(
                    "MelvorBase:Character",
                    "DoubleWardDamageChance",
                    1.0,
                )],
                ..Default::default()
            }),
            None,
        ),
    );
    let mut lo_w = SkillLoadout::default();
    lo_w.equipment
        .insert("MelvorBase:Weapon".into(), "w:accurate".into());
    let out_nodbl = simulate_combat_trial(
        &c,
        &p,
        &lo_w,
        &CombatTarget::Enemy("e:ward".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut rng(5),
    );
    assert_eq!(out_nodbl.player_attacks_performed, 3);

    lo_w.equipment
        .insert("MelvorBase:Head".into(), "eq:ward_breaker".into());
    let out_dbl = simulate_combat_trial(
        &c,
        &p,
        &lo_w,
        &CombatTarget::Enemy("e:ward".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut rng(5),
    );
    assert_eq!(out_dbl.kills, 1);
    assert_eq!(
        out_dbl.player_attacks_performed, 2,
        "L6647 double ward damage must drop enemy ward 4->2 on hit 1 so hit 2 kills (2 attacks vs 3)"
    );
}

// =========================================================================
// 5. record_spawn_interval_requirements across food, ammo, consumable, imbuement, prayer
// Covers:
//   - combat/tick.rs:4664-4667, 4672, 4676, 4682-4689, 4694
// =========================================================================
#[test]
fn combat_spawn_interval_requirements_all_supplies() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    let spawn_bonus = || {
        Some(ModifierBundle {
            component: vec![comp_mod(
                "MelvorBase:CombatAction",
                "FlatSpawnInterval",
                -100.0,
            )],
            ..Default::default()
        })
    };

    c.items.insert(
        "food:spawn".into(),
        food_item("food:spawn", 10, spawn_bonus()),
    );
    c.items.insert(
        "ammo:spawn".into(),
        equip_item(
            "ammo:spawn",
            1,
            "MelvorBase:Ammo",
            None,
            spawn_bonus(),
            Some("Arrows"),
        ),
    );
    c.items.insert(
        "w:bow_spawn".into(),
        make_bow("w:bow_spawn", "Arrows", 2000.0, 10.0),
    );
    c.items.insert(
        "pot:spawn".into(),
        toolbelt_item(
            "pot:spawn",
            "MelvorBase:CombatPotion",
            spawn_bonus(),
            vec![],
        ),
    );
    c.items.insert(
        "rune:imb".into(),
        item("rune:imb", 1, ItemCapabilities::default()),
    );
    c.imbuements.insert(
        "imb:spawn".into(),
        Imbuement {
            id: "imb:spawn".into(),
            display_name: "SpawnImb".into(),
            icon: String::new(),
            element: "MelvorBase:None".into(),
            rune_costs: vec![ItemQty {
                item_id: "rune:imb".into(),
                quantity: 2,
            }],
            unlock_requirements: vec![],
            bonuses: spawn_bonus(),
        },
    );
    c.prayer_slots.insert(
        "pslot:off".into(),
        PrayerSlot {
            id: "pslot:off".into(),
            fits_type: "Offensive".into(),
            unlock_requirements: vec![],
        },
    );
    c.prayers.insert(
        "pr:spawn".into(),
        Prayer {
            id: "pr:spawn".into(),
            display_name: "SpawnPrayer".into(),
            icon: String::new(),
            fits_in_slot: "Offensive".into(),
            bonuses: spawn_bonus(),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 3,
            },
            consumes_on: None,
            unlock_requirements: vec![],
        },
    );
    c.enemies
        .insert("e:dummy".into(), enemy("e:dummy", 50, 1, 1, 0.0, 2000.0));

    let mut p = combat_profile(50);
    p.owned_pool.set_consumable_quantity("food:spawn", 10);
    p.owned_pool.set_consumable_quantity("ammo:spawn", 10);
    p.owned_pool.set_consumable_quantity("pot:spawn", 10);
    p.owned_pool.set_consumable_quantity("rune:imb", 10);
    p.owned_pool.set_currency("MelvorBase:PrayerPoints", 50);

    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "w:bow_spawn".into());
    lo.food = Some(ConsumableSlotConfig::new(
        "food:spawn",
        DepletionMode::Deplete,
    ));
    lo.ammo = Some(ConsumableSlotConfig::new(
        "ammo:spawn",
        DepletionMode::Deplete,
    ));
    lo.potion = Some(ConsumableSlotConfig::new(
        "pot:spawn",
        DepletionMode::Deplete,
    ));
    lo.magic_imbuement = Some("imb:spawn".into());
    lo.prayers.insert("pslot:off".into(), "pr:spawn".into());

    // Stop after 0.5 seconds (during spawn wait, BEFORE any combat attack!)
    let out = simulate_combat_trial(
        &c,
        &p,
        &lo,
        &CombatTarget::Enemy("e:dummy".into()),
        CombatStopCondition::DurationHours(0.5 / 3600.0),
        None,
        &mut rng(6),
    );
    assert_eq!(
        out.player_attacks_performed, 0,
        "must stop during spawn phase"
    );
    assert!(out.food_required >= 1, "L4664-4667 food spawn requirement");
    assert!(out.required_items.get("food:spawn").copied().unwrap_or(0) >= 1);
    assert!(
        out.required_items.get("ammo:spawn").copied().unwrap_or(0) >= 1,
        "L4672 ammo spawn requirement"
    );
    assert!(
        out.required_items.get("pot:spawn").copied().unwrap_or(0) >= 1,
        "L4676 consumable spawn requirement"
    );
    assert!(
        out.required_items.get("rune:imb").copied().unwrap_or(0) >= 2,
        "L4682-4689 imbuement initial + turn rune spawn requirement"
    );
    assert!(
        out.required_prayer_points >= 3,
        "L4694 prayer spawn requirement"
    );
}

// =========================================================================
// 6. Spawn-phase RareBonusesEvent expiry triggering snapshot rebuild
// Covers:
//   - combat/tick.rs:5099-5110 (rebuild inside spawn loop when lingering DoT ticks after dirty)
//   - combat/tick.rs:5219-5240 (rebuild right after spawn loop when no DoT ticks after dirty)
// =========================================================================
#[test]
fn combat_spawn_phase_rare_event_expiry_rebuilds_snapshot() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    // Rare bonus event lasting 1 charge (60 seconds = 3600 ticks) granting +100 FlatMaxHit
    c.rare_bonuses_events.insert(
        "rare:surge".into(),
        RareBonusesEvent {
            id: "rare:surge".into(),
            display_name: "Surge".into(),
            icon: String::new(),
            event_type: "Combat".into(),
            chance: 0.0,
            bonuses: Some(ModifierBundle {
                component: vec![comp_mod("MelvorBase:Character", "FlatMaxHit", 100.0)],
                ..Default::default()
            }),
            charges: 1,
            skill_id: Some("MelvorBase:Combat".into()),
            consumes_on: vec![],
            requirements: vec![],
        },
    );

    // Lingering DoT: 10 procs every 500ms so it keeps ticking across Encounter 2's 3000ms spawn wait!
    let mut dot_def = empty_effect_def("eff:linger_dot");
    dot_def.is_positive = false;
    dot_def.proc_interval = Some(500.0);
    dot_def.proc_count = Some(20);
    dot_def.damage_per_proc = Some(json!({
        "Character": "Source",
        "Formula": {"Type": "MelvorBase:Fixed", "Data": {"Damage": 1}}
    }));
    c.damage_over_time_effects
        .insert("eff:linger_dot".into(), dot_def);

    c.attacks.insert(
        "atk:dot".into(),
        Attack {
            id: "atk:dot".into(),
            display_name: "DotAtk".into(),
            damage_type: Some("MelvorBase:Normal".into()),
            hits: vec![json!({
                "Delay": 0.0,
                "RepeatCount": 1,
                "RepeatInterval": 0.0,
                "Damage": [{"Character": "Source", "Formula": {"Type": "MelvorBase:Fixed", "Data": {"Damage": 1}}}]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![],
            on_hit_effects: vec![json!({
                "Effect": {"Type": "MelvorBase:DamageOverTime", "Data": {"Effect": "eff:linger_dot"}},
                "AppliesTo": "Target",
                "Chance": 1.0
            })],
        },
    );

    // Set spawn wait = 3s (default 180 ticks).
    // Give player weapon with fixed 56s attack interval so Encounter 1 takes:
    //   3s spawn + 56s attack = 59s (3540 ticks)!
    // Then Encounter 2's spawn wait covers 59s..62s (ticks 3540..3720),
    // so RareBonusesEvent expires at tick 3600 (1s into Encounter 2's spawn wait)!
    c.items.insert(
        "w:56s".into(),
        make_melee_weapon("w:56s", 56_000.0, 500.0, 100_000.0),
    );
    c.items
        .insert("food:inf".into(), food_item("food:inf", 500, None));

    // Enemy A applies lingering DoT at 55s (right before player kills it at 56s) -> DoT ticks during Encounter 2's spawn wait AFTER tick 3600 -> L5099-5110!
    let mut e_dot = enemy("e:dot_59s", 1, 1, 1, 0.0, 55_000.0);
    e_dot.attacks = vec![AttackChance {
        attack_id: "atk:dot".into(),
        chance: 1.0,
    }];
    c.enemies.insert("e:dot_59s".into(), e_dot);

    // Enemy B has NO DoT -> rare event expires at tick 3600 during Encounter 2's spawn wait,
    // leaving snapshot_dirty=true until after spawn loop ends -> L5219-5240!
    let e_nodot = enemy("e:nodot_59s", 1, 1, 1, 0.0, 100_000.0);
    c.enemies.insert("e:nodot_59s".into(), e_nodot);

    let mut p = combat_profile(50);
    p.active_rare_bonus_events.insert(
        "MelvorBase:Combat".into(),
        ActiveRareBonusEvent {
            event_id: "rare:surge".into(),
            charges_left: 1,
            is_activated: true,
        },
    );
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "w:56s".into());
    lo.food = Some(ConsumableSlotConfig::new(
        "food:inf",
        DepletionMode::Infinite,
    ));

    // Case A: hits L5099-5110
    let out_a = simulate_combat_trial(
        &c,
        &p,
        &lo,
        &CombatTarget::Enemy("e:dot_59s".into()),
        CombatStopCondition::Kills(2),
        None,
        &mut rng(7),
    );
    assert_eq!(out_a.kills, 2);
    assert!(
        out_a
            .effects_applied
            .get("eff:linger_dot")
            .copied()
            .unwrap_or(0)
            >= 1,
        "lingering DoT must tick during Encounter 2 spawn wait after rare event expiry"
    );
    assert!(out_a.total_damage_taken_by_player >= 2);

    // Case B: hits L5219-5240
    let out_b = simulate_combat_trial(
        &c,
        &p,
        &lo,
        &CombatTarget::Enemy("e:nodot_59s".into()),
        CombatStopCondition::Kills(2),
        None,
        &mut rng(8),
    );
    assert_eq!(out_b.kills, 2);
    // Final snapshot must no longer include rare:surge's +100 FlatMaxHit
    let final_flat = out_b
        .final_stats
        .component_value("MelvorBase:Character", "FlatMaxHit");
    assert_eq!(
        final_flat, 0.0,
        "rare:surge bonus must be rebuilt away at L5219-5240 before Encounter 2 starts"
    );
}

// =========================================================================
// 7. Imbuement & Prayer mid-fight deactivation + MicroBracketCache guards/paths + level goal/stop checks
// Covers:
//   - combat/tick.rs:5984-5987 (imbuement deactivated mid-fight when unaffordable)
//   - combat/tick.rs:6185-6189 (2nd offensive prayer deactivated mid-turn-start when unaffordable)
//   - combat/tick.rs:4248-4252 (has_missing_configured_supply returns true for missing ammo)
//   - combat/tick.rs:4344 (set_level_goal rejects non-finite XP threshold -> InvalidTarget)
//   - combat/tick.rs:8874 (check_stop_condition TargetLevelReached via profile.skill_level)
//   - combat/cache.rs:385 (can_safely_bootstrap_next rejects worst_case_hit > safe_max_hit)
//   - combat/cache.rs:406 (can_safely_bootstrap_next rejects low finite prayer points)
//   - combat/cache.rs:428-430 (can_safely_bootstrap_next rejects low imbuement rune stock)
//   - combat/cache.rs:663-665 (apply_bootstrapped_sample_to_session fallback resolved_loadout_ammo_id)
//   - combat/cache.rs:734-735 (populate_bracket sets matching extra_consumables ammo to Infinite)
//   - combat/cache.rs:739 (populate_bracket sets stationary_loadout.ammo to Infinite on melee kit)
//   - combat/cache.rs:1148-1150 (hash_cfg_env hashes TimeWeatherConfig::Pinned)
// =========================================================================
#[test]
fn combat_deactivations_cache_guards_and_stop_checks() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    c.items
        .insert("food:inf".into(), food_item("food:inf", 200, None));
    c.items.insert(
        "rune:spell".into(),
        item("rune:spell", 1, ItemCapabilities::default()),
    );
    c.items.insert(
        "rune:imb".into(),
        item("rune:imb", 1, ItemCapabilities::default()),
    );
    c.items.insert(
        "w:staff".into(),
        make_staff("w:staff", "MelvorBase:Fire", 500.0),
    );
    c.items
        .insert("w:bow".into(), make_bow("w:bow", "Arrows", 500.0, 50.0));
    c.items.insert(
        "w:sword".into(),
        make_melee_weapon("w:sword", 500.0, 100.0, 10_000.0),
    );
    c.items.insert(
        "ammo:arrow".into(),
        equip_item(
            "ammo:arrow",
            1,
            "MelvorBase:Ammo",
            None,
            None,
            Some("Arrows"),
        ),
    );

    let mut sp_stats = CombatStatsBlock::default();
    sp_stats.stats.insert("MelvorBase:SpellMaxHit".into(), 50.0);
    c.magic_spells.insert(
        "sp:bolt".into(),
        MagicSpell {
            id: "sp:bolt".into(),
            display_name: "Bolt".into(),
            icon: String::new(),
            book: "Standard".into(),
            element: "MelvorBase:Fire".into(),
            stats: sp_stats,
            rune_costs: vec![ItemQty {
                item_id: "rune:spell".into(),
                quantity: 1,
            }],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );
    c.imbuements.insert(
        "imb:fire".into(),
        Imbuement {
            id: "imb:fire".into(),
            display_name: "FireImb".into(),
            icon: String::new(),
            element: "MelvorBase:Fire".into(),
            rune_costs: vec![ItemQty {
                item_id: "rune:imb".into(),
                quantity: 6,
            }],
            unlock_requirements: vec![],
            bonuses: Some(ModifierBundle {
                component: vec![comp_mod("MelvorBase:Character", "FlatMaxHit", 1.0)],
                ..Default::default()
            }),
        },
    );
    for (slot_id, pr_id) in [("pslot:1", "pr:off1"), ("pslot:2", "pr:off2")] {
        c.prayer_slots.insert(
            slot_id.into(),
            PrayerSlot {
                id: slot_id.into(),
                fits_type: "Offensive".into(),
                unlock_requirements: vec![],
            },
        );
        c.prayers.insert(
            pr_id.into(),
            Prayer {
                id: pr_id.into(),
                display_name: pr_id.into(),
                icon: String::new(),
                fits_in_slot: "Offensive".into(),
                bonuses: Some(ModifierBundle {
                    component: vec![comp_mod("MelvorBase:Character", "FlatMaxHit", 2.0)],
                    ..Default::default()
                }),
                cost: CurrencyQty {
                    currency_id: "MelvorBase:PrayerPoints".into(),
                    quantity: 5,
                },
                consumes_on: None,
                unlock_requirements: vec![],
            },
        );
    }

    c.enemies
        .insert("e:tough".into(), enemy("e:tough", 15, 1, 1, 0.0, 10000.0));
    c.enemies
        .insert("e:easy".into(), enemy("e:easy", 2, 1, 1, 0.0, 10000.0));

    // A) combat/tick.rs:5984-5987 (imbuement deactivated mid-fight) + combat/tick.rs:6185-6189 (2nd prayer deactivated on turn 1!)
    //    Start with 6 rune:imb (enough for Turn 1 only -> Turn 2 hits L5984-5987!)
    //    Start with 7 prayer points (Prayer 1 costs 5 -> leaves 2 -> Prayer 2 costs 5 -> hits L6185-6189 on Turn 1!)
    let mut p_deact = combat_profile(50);
    p_deact
        .owned_pool
        .set_consumable_quantity("rune:spell", 100);
    p_deact.owned_pool.set_consumable_quantity("rune:imb", 6);
    p_deact
        .owned_pool
        .set_currency("MelvorBase:PrayerPoints", 7);
    let mut lo_deact = SkillLoadout::default();
    lo_deact
        .equipment
        .insert("MelvorBase:Weapon".into(), "w:staff".into());
    lo_deact.magic_spell = Some("sp:bolt".into());
    lo_deact.magic_imbuement = Some("imb:fire".into());
    lo_deact.rune_depletion_mode = DepletionMode::Deplete;
    lo_deact.prayer_depletion_mode = DepletionMode::Deplete;
    lo_deact.prayers.insert("pslot:1".into(), "pr:off1".into());
    lo_deact.prayers.insert("pslot:2".into(), "pr:off2".into());
    lo_deact.food = Some(ConsumableSlotConfig::new(
        "food:inf",
        DepletionMode::Infinite,
    ));

    let out_deact = simulate_combat_trial(
        &c,
        &p_deact,
        &lo_deact,
        &CombatTarget::Enemy("e:tough".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut rng(9),
    );
    assert_eq!(out_deact.kills, 1);
    assert!(out_deact.player_attacks_performed >= 2);
    assert_eq!(
        out_deact
            .runes_consumed
            .get("rune:imb")
            .copied()
            .unwrap_or(0),
        6,
        "imbuement must consume 6 runes on turn 1 then deactivate at L5984-5987"
    );
    assert_eq!(
        out_deact.prayer_points_consumed, 5,
        "only prayer 1 must consume 5 pts while prayer 2 deactivates at L6185-6189"
    );
    assert!(out_deact.required_prayer_points >= 10);

    // B) combat/cache.rs:428-430 (imbuement rune stock check) + L406 (prayer margin check) + L385 (worst_case_hit > safe_max_hit)
    let mut p_cache = combat_profile(50);
    p_cache
        .owned_pool
        .set_consumable_quantity("rune:spell", 1000);
    p_cache.owned_pool.set_consumable_quantity("rune:imb", 1000);
    p_cache
        .owned_pool
        .set_currency("MelvorBase:PrayerPoints", 1000);
    let cache = MicroBracketCache::new();
    let cfg = CombatSimConfig::default();
    let mut session = CombatSessionState::new(&c, &p_cache, &lo_deact, 500, &cfg);
    let entry = cache
        .get_or_populate(&c, &mut session, "e:easy", None, false, &cfg)
        .expect("entry should populate for safe easy enemy");
    assert!(can_safely_bootstrap_next(&c, &session, &entry));

    // L385: worst_case_hit > auto_eat_safe_max_hit -> false
    let mut unsafe_entry = (*entry).clone();
    unsafe_entry.enemy_worst_case_hit = (unsafe_entry.auto_eat_safe_max_hit as i64) + 50;
    assert!(
        !can_safely_bootstrap_next(&c, &session, &unsafe_entry),
        "L385 must reject entry when enemy_worst_case_hit > auto_eat_safe_max_hit"
    );

    // L406: finite prayer points below safety margin -> false
    session.prayer_points_remaining = 1;
    assert!(
        !can_safely_bootstrap_next(&c, &session, &entry),
        "L406 must reject when finite prayer points <= margin"
    );
    session.prayer_points_remaining = 1000;

    // L428-430: imbuement rune stock below cost (6) while spell runes are abundant -> false
    session.sync_pool_stock("rune:imb", 2);
    assert!(
        !can_safely_bootstrap_next(&c, &session, &entry),
        "L428-430 must reject when imbuement rune stock < turn cost"
    );

    // C) combat/tick.rs:4248-4252 — has_missing_configured_supply returns true for depleted ammo
    //    Cover all 3 disjuncts: (1) L4248 loadout.ammo configured, (2) L4249 equipment["MelvorBase:Ammo"],
    //    (3) L4250 resolved_loadout_ammo_id (thrown weapon-as-ammo).
    let mut p_no_arrow = combat_profile(50);
    p_no_arrow
        .owned_pool
        .set_consumable_quantity("ammo:arrow", 0);
    let mut lo_miss_ammo = SkillLoadout::default();
    lo_miss_ammo
        .equipment
        .insert("MelvorBase:Weapon".into(), "w:sword".into());
    lo_miss_ammo.food = Some(ConsumableSlotConfig::new(
        "food:inf",
        DepletionMode::Infinite,
    ));
    lo_miss_ammo.ammo = Some(ConsumableSlotConfig::new(
        "ammo:arrow",
        DepletionMode::Deplete,
    ));
    let mut session_miss = CombatSessionState::new(&c, &p_no_arrow, &lo_miss_ammo, 500, &cfg);
    assert!(!session_miss.mask.ammo_active);
    assert!(
        cache
            .get_or_populate(&c, &mut session_miss, "e:easy", None, false, &cfg)
            .is_none(),
        "L4248 must prevent cache lookup when configured loadout.ammo is missing"
    );

    // L4249: loadout.ammo disabled (!slot_is_configured), equipment["MelvorBase:Ammo"] present
    let mut lo_miss_eq_ammo = SkillLoadout::default();
    lo_miss_eq_ammo
        .equipment
        .insert("MelvorBase:Weapon".into(), "w:bow".into());
    lo_miss_eq_ammo
        .equipment
        .insert("MelvorBase:Ammo".into(), "ammo:arrow".into());
    lo_miss_eq_ammo.food = Some(ConsumableSlotConfig::new(
        "food:inf",
        DepletionMode::Infinite,
    ));
    lo_miss_eq_ammo.ammo = Some(ConsumableSlotConfig {
        item_id: "ammo:arrow".into(),
        enabled: false,
        depletion_mode: DepletionMode::Deplete,
        quantity_override: None,
    });
    let mut session_miss_eq = CombatSessionState::new(&c, &p_no_arrow, &lo_miss_eq_ammo, 500, &cfg);
    assert!(!session_miss_eq.mask.ammo_active && session_miss_eq.mask.depleted_items.is_empty());
    assert!(
        cache
            .get_or_populate(&c, &mut session_miss_eq, "e:easy", None, false, &cfg)
            .is_none(),
        "L4249 must prevent cache lookup when equipment Ammo slot is missing"
    );

    // L4250: thrown weapon-as-ammo (no MelvorBase:Ammo slot, disabled loadout.ammo matching weapon)
    let mut w_jav = make_bow("w:jav", "Javelins", 500.0, 20.0);
    w_jav.capabilities.equipment.as_mut().unwrap().ammo_type = Some("Javelins".into());
    c.items.insert("w:jav".into(), w_jav);
    let mut lo_miss_jav = SkillLoadout::default();
    lo_miss_jav
        .equipment
        .insert("MelvorBase:Weapon".into(), "w:jav".into());
    lo_miss_jav.food = Some(ConsumableSlotConfig::new(
        "food:inf",
        DepletionMode::Infinite,
    ));
    lo_miss_jav.ammo = Some(ConsumableSlotConfig {
        item_id: "w:jav".into(),
        enabled: false,
        depletion_mode: DepletionMode::Deplete,
        quantity_override: None,
    });
    let mut session_miss_jav = CombatSessionState::new(&c, &p_no_arrow, &lo_miss_jav, 500, &cfg);
    assert!(!session_miss_jav.mask.ammo_active && session_miss_jav.mask.depleted_items.is_empty());
    assert!(
        cache
            .get_or_populate(&c, &mut session_miss_jav, "e:easy", None, false, &cfg)
            .is_none(),
        "L4250 must prevent cache lookup when resolved_loadout_ammo_id is Some (thrown weapon)"
    );

    // D) combat/cache.rs:734-735 (extra_consumables matches ammo_id in populate_bracket)
    //    + combat/cache.rs:663-665 (apply_bootstrapped_sample_to_session fallback resolved_loadout_ammo_id)
    let mut p_bow = combat_profile(50);
    p_bow.owned_pool.set_consumable_quantity("ammo:arrow", 500);
    let mut lo_bow_extra = SkillLoadout::default();
    lo_bow_extra
        .equipment
        .insert("MelvorBase:Weapon".into(), "w:bow".into());
    lo_bow_extra.food = Some(ConsumableSlotConfig::new(
        "food:inf",
        DepletionMode::Infinite,
    ));
    lo_bow_extra.ammo = Some(ConsumableSlotConfig::new(
        "ammo:arrow",
        DepletionMode::Deplete,
    ));
    lo_bow_extra.extra_consumables.insert(
        "extra_ammo".into(),
        ConsumableSlotConfig::new("ammo:arrow", DepletionMode::Deplete),
    );
    let out_bow_cache = simulate_combat_trial_with_config(
        &c,
        &p_bow,
        &lo_bow_extra,
        &CombatTarget::Enemy("e:easy".into()),
        CombatStopCondition::Kills(3),
        Some(&cache),
        &cfg,
        &mut rng(10),
    );
    assert!(
        out_bow_cache.used_cache,
        "L734-735 bow+extra_consumables should populate & use cache"
    );

    // L663-665: call apply_bootstrapped_sample_to_session with entry.snapshot = None and ammo_consumed = 3
    let mut sess_ammo = CombatSessionState::new(&c, &p_bow, &lo_bow_extra, 500, &cfg);
    let mut entry_no_snap = (*entry).clone();
    entry_no_snap.snapshot = None;
    let mut sample_ammo = EncounterSample::default();
    sample_ammo.ammo_consumed = 3;
    apply_bootstrapped_sample_to_session(&c, &mut sess_ammo, &sample_ammo, &entry_no_snap, &cfg);
    assert_eq!(
        sess_ammo.stock_of("ammo:arrow"),
        497,
        "L663-665 must deduct ammo via resolved_loadout_ammo_id when entry.snapshot is None"
    );

    // E) combat/cache.rs:739 (populate_bracket sets stationary_loadout.ammo to Infinite on melee weapon)
    //    + combat/cache.rs:1148-1150 (hash_cfg_env hashes TimeWeatherConfig::Pinned)
    let mut lo_melee_ammo = SkillLoadout::default();
    lo_melee_ammo
        .equipment
        .insert("MelvorBase:Weapon".into(), "w:sword".into());
    lo_melee_ammo.food = Some(ConsumableSlotConfig::new(
        "food:inf",
        DepletionMode::Infinite,
    ));
    lo_melee_ammo.ammo = Some(ConsumableSlotConfig::new(
        "ammo:arrow",
        DepletionMode::Deplete,
    ));
    let pinned_cache = MicroBracketCache::new();
    let cfg_day = CombatSimConfig {
        time_weather: Some(TimeWeatherConfig::Pinned {
            day_segment: Some("MelvorBase:Day".into()),
            weather_type: Some("MelvorBase:Clear".into()),
        }),
        ..Default::default()
    };
    let cfg_rain = CombatSimConfig {
        time_weather: Some(TimeWeatherConfig::Pinned {
            day_segment: Some("MelvorBase:Night".into()),
            weather_type: Some("MelvorBase:Rain".into()),
        }),
        ..Default::default()
    };
    let out_day = simulate_combat_trial_with_config(
        &c,
        &p_bow,
        &lo_melee_ammo,
        &CombatTarget::Enemy("e:easy".into()),
        CombatStopCondition::Kills(2),
        Some(&pinned_cache),
        &cfg_day,
        &mut rng(11),
    );
    let out_rain = simulate_combat_trial_with_config(
        &c,
        &p_bow,
        &lo_melee_ammo,
        &CombatTarget::Enemy("e:easy".into()),
        CombatStopCondition::Kills(2),
        Some(&pinned_cache),
        &cfg_rain,
        &mut rng(12),
    );
    assert!(out_day.used_cache && out_rain.used_cache);
    assert_eq!(
        pinned_cache.len(),
        2,
        "L1148-1150 distinct Pinned time/weather configs must produce 2 cache keys"
    );

    // F) combat/tick.rs:4344 — set_level_goal rejects non-finite XP threshold (level 10_000 -> f64::INFINITY)
    let cfg_huge_cap = CombatSimConfig {
        skill_level_cap: 10_000,
        ..Default::default()
    };
    let out_inf_lvl = simulate_combat_trial_with_config(
        &c,
        &p_bow,
        &lo_melee_ammo,
        &CombatTarget::Enemy("e:easy".into()),
        CombatStopCondition::TargetLevel {
            skill_id: "MelvorBase:Attack".into(),
            target_level: 10_000,
        },
        None,
        &cfg_huge_cap,
        &mut rng(13),
    );
    assert_eq!(
        out_inf_lvl.stop_reason,
        CombatStopReason::InvalidTarget,
        "L4344 must reject non-finite target level XP threshold"
    );

    // G) combat/tick.rs:8874 — check_stop_condition TargetLevelReached via profile.skill_level
    let sess_lvl = CombatSessionState::new(&c, &p_bow, &lo_melee_ammo, 500, &cfg);
    let reason = check_stop_condition(
        &CombatStopCondition::TargetLevel {
            skill_id: "MelvorBase:Attack".into(),
            target_level: 50,
        },
        &CombatTrialOutcome::default(),
        &sess_lvl,
        10_000,
    );
    assert_eq!(reason, Some(CombatStopReason::TargetLevelReached));
}

// =========================================================================
// 8. food_restored_prevents_lethal_hit: dynamic HP drop (L7041)
// Covers:
//   - combat/tick.rs:7041 (`stocked_ae.threshold_hp() <= 0.0` -> `return false`)
// (Note: combat/tick.rs:7101 `PlayerDamageKind::Reflect` is provably unreachable because enemy
//  reflect damage at L6495 is clamped to `(cur_hp - 1).max(0)` and can never kill the player.)
// =========================================================================
#[test]
fn combat_food_restored_prevents_lethal_dynamic_hp_drop() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    // Food with 1 healing; stock = 0 in Deplete mode so food_restored_snapshot is Some from start!
    c.items
        .insert("food:tiny".into(), food_item("food:tiny", 1, None));
    c.items.insert(
        "w:slow".into(),
        make_melee_weapon("w:slow", 50_000.0, 1.0, 1.0),
    );

    // L7041 (stocked_ae.threshold_hp() drops to 0.0 under dynamic max HP debuff):
    // Static: Hitpoints Lv.5 (50 HP), FlatAutoEatThreshold = -0.23 -> threshold_fraction = 0.02
    //   -> static threshold_hp = round(50 * 0.02) = 1.0 > 0, safe_max_hit = 1.0 >= enemy static max hit (1).
    // Hit 1 deals 1 dmg, applies eff:shrink (FlatMaxHitpoints = -40 -> live max_hp = 10 ->
    //   stocked_ae.threshold_hp() = round(10 * 0.02) = 0.0) and eff:rage (PercentDamageDealt = +10000%).
    // Hit 2 deals 101 dmg -> kills player -> food_restored_prevents_lethal_hit hits L7041 -> false!
    let mut shrink_def = empty_effect_def("eff:shrink");
    shrink_def.is_positive = false;
    shrink_def.default_turns = Some(50);
    shrink_def.modifiers = vec![comp_mod("MelvorBase:Character", "FlatMaxHitpoints", -40.0)].into();
    c.turn_counting_effects
        .insert("eff:shrink".into(), shrink_def);

    let mut rage_def = empty_effect_def("eff:rage");
    rage_def.default_turns = Some(50);
    rage_def.modifiers = vec![comp_mod(
        "MelvorBase:Character",
        "PercentDamageDealt",
        100.0,
    )]
    .into();
    c.turn_counting_effects.insert("eff:rage".into(), rage_def);

    c.attacks.insert(
        "atk:shrink_rage".into(),
        Attack {
            id: "atk:shrink_rage".into(),
            display_name: "ShrinkRage".into(),
            damage_type: Some("MelvorBase:Normal".into()),
            hits: vec![json!({
                "Delay": 0.0,
                "RepeatCount": 1,
                "RepeatInterval": 0.0,
                "Damage": [{"Character": "Source", "Formula": {"Type": "MelvorBase:Fixed", "Data": {"Damage": 1}}}]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![],
            on_hit_effects: vec![
                json!({
                    "Effect": {"Type": "MelvorBase:TurnCounting", "Data": {"Effect": "eff:shrink", "Turns": 50}},
                    "AppliesTo": "Target",
                    "Chance": 1.0
                }),
                json!({
                    "Effect": {"Type": "MelvorBase:TurnCounting", "Data": {"Effect": "eff:rage", "Turns": 50}},
                    "AppliesTo": "Self",
                    "Chance": 1.0
                }),
            ],
        },
    );
    let mut e_shrink = enemy("e:shrink", 500, 1, 1, 0.0, 200.0);
    e_shrink.attacks = vec![AttackChance {
        attack_id: "atk:shrink_rage".into(),
        chance: 1.0,
    }];
    c.enemies.insert("e:shrink".into(), e_shrink);
    c.items.insert(
        "eq:low_ae".into(),
        equip_item(
            "eq:low_ae",
            1,
            "MelvorBase:Head",
            None,
            Some(ModifierBundle {
                component: vec![comp_mod(
                    "MelvorBase:CombatFood",
                    "FlatAutoEatThreshold",
                    -0.23,
                )],
                ..Default::default()
            }),
            None,
        ),
    );
    let mut p_shrink = combat_profile(5); // 50 HP
    p_shrink.owned_pool.set_consumable_quantity("food:tiny", 0);
    let mut lo_shrink = SkillLoadout::default();
    lo_shrink
        .equipment
        .insert("MelvorBase:Weapon".into(), "w:slow".into());
    lo_shrink
        .equipment
        .insert("MelvorBase:Head".into(), "eq:low_ae".into());
    lo_shrink.food = Some(ConsumableSlotConfig::new(
        "food:tiny",
        DepletionMode::Deplete,
    ));

    // Verify the stocked snapshot itself passes the L6983 pre-check (safe_max_hit > 0, no analytical lethal warning),
    // proving the lethal death below genuinely reached L7041 (`stocked_ae.threshold_hp() <= 0.0` after eff:shrink)!
    let mut p_stocked = p_shrink.clone();
    p_stocked
        .owned_pool
        .set_consumable_quantity("food:tiny", 10);
    let stocked_summary =
        build_encounter_summary(&c, &p_stocked, &lo_shrink, "e:shrink", None, false).unwrap();
    assert!(
        stocked_summary.lethal_oneshot_warning && stocked_summary.auto_eat_safe_max_hit <= 0.0,
        "stocked snapshot must detect dynamic HP debuff and damage buff analytically"
    );

    let out_shrink = simulate_combat_trial(
        &c,
        &p_shrink,
        &lo_shrink,
        &CombatTarget::Enemy("e:shrink".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut rng(15),
    );
    assert_eq!(out_shrink.stop_reason, CombatStopReason::PlayerDied);
    assert!(
        out_shrink
            .effects_applied
            .get("eff:shrink")
            .copied()
            .unwrap_or(0)
            >= 1
    );
    assert_eq!(
        out_shrink.lethal_oneshot_deaths, 1,
        "L7041 dynamic threshold_hp == 0.0 must classify death as lethal_oneshot_death"
    );
    assert_eq!(out_shrink.food_exhaustion_deaths, 0);
}

// =========================================================================
// 9. combat_trigger_conditions_met (all variants) + consume_triggers_for_event* edge cases
// Covers:
//   - combat/tick.rs:8140, 8159, 8175-8181, 8184-8190, 8193-8194, 8197-8200,
//     8205, 8212, 8214, 8217, 8219, 8224, 8227
//   - combat/tick.rs:8339, 8418, 8459, 8461, 8493
// =========================================================================
#[test]
fn combat_trigger_conditions_all_variants_and_consumable_edges() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    c.items.insert(
        "rune:s".into(),
        item("rune:s", 1, ItemCapabilities::default()),
    );
    c.items.insert(
        "w:staff_cond".into(),
        make_staff("w:staff_cond", "MelvorBase:Fire", 300.0),
    );
    let mut sp_stats = CombatStatsBlock::default();
    sp_stats
        .stats
        .insert("MelvorBase:SpellMaxHit".into(), 100.0);
    c.magic_spells.insert(
        "sp:cond".into(),
        MagicSpell {
            id: "sp:cond".into(),
            display_name: "CondSpell".into(),
            icon: String::new(),
            book: "Standard".into(),
            element: "MelvorBase:Fire".into(),
            stats: sp_stats,
            rune_costs: vec![ItemQty {
                item_id: "rune:s".into(),
                quantity: 1,
            }],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );
    // Give Player +5 BaseMaxWard on Head item
    let mut head_item = equip_item("eq:ward_head", 1, "MelvorBase:Head", None, None, None);
    head_item
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:MaximumWard".into(), 5.0);
    c.items.insert("eq:ward_head".into(), head_item);

    // Helper to register an EnemyKilled consumable with specific Conditions JSON
    let mut add_cond_item = |id: &str, event_kind: &str, data: serde_json::Value| {
        c.items.insert(
            id.into(),
            toolbelt_item(
                id,
                id,
                None,
                vec![TypedData {
                    kind: event_kind.into(),
                    data,
                }],
            ),
        );
    };

    // Matching conditions (MUST consume)
    add_cond_item(
        "c:no_type",
        "MelvorBase:EnemyKilled",
        json!({"Conditions": [{}]}),
    ); // L8140
    add_cond_item(
        "c:p_style",
        "MelvorBase:EnemyKilled",
        json!({"Conditions": [{"Type": "MelvorBase:CharacterUsingCombatStyle", "Data": {"Style": "MelvorBase:Magic"}}]}),
    ); // L8175, 8179, 8181
    add_cond_item(
        "c:e_style",
        "MelvorBase:EnemyKilled",
        json!({"Conditions": [{"Type": "MelvorBase:CharacterUsingCombatStyle", "Data": {"Component": {"Component": "Enemy"}, "Style": "MelvorBase:Melee"}}]}),
    ); // L8176-8177
    add_cond_item(
        "c:p_stance",
        "MelvorBase:EnemyKilled",
        json!({"Conditions": [{"Type": "MelvorBase:CharacterUsingStance", "Data": {"Stance": "MelvorBase:MagicStandard"}}]}),
    ); // L8184, 8188, 8190
    add_cond_item(
        "c:e_stance",
        "MelvorBase:EnemyKilled",
        json!({"Conditions": [{"Type": "MelvorBase:CharacterUsingStance", "Data": {"Component": {"Component": "Enemy"}, "Stance": "MelvorBase:Stab"}}]}),
    ); // L8185-8186
    add_cond_item(
        "c:spell",
        "MelvorBase:EnemyKilled",
        json!({"Conditions": [{"Type": "MelvorBase:UsingSpell", "Data": {"Spell": "sp:cond"}}]}),
    ); // L8193-8194
    add_cond_item(
        "c:slot_ok",
        "MelvorBase:EnemyKilled",
        json!({"Conditions": [{"Type": "MelvorBase:EquipmentSlotEquipped", "Data": {"Slot": "MelvorBase:Head"}}]}),
    ); // L8197, 8200
    add_cond_item(
        "c:ward_ok",
        "MelvorBase:EnemyKilled",
        json!({"Conditions": [{"Type": "MelvorBase:CharacterHasWard", "Data": {"Component": {"Component": "Player"}, "MinWard": 2, "MaxWard": 10}}]}),
    ); // L8205, 8224
    add_cond_item(
        "c:unknown_cond",
        "MelvorBase:EnemyKilled",
        json!({"Conditions": [{"Type": "Custom:UnknownCond", "Data": {}}]}),
    ); // L8227

    // Non-matching conditions (MUST NOT consume)
    add_cond_item(
        "c:not_slayer",
        "MelvorBase:EnemyKilled",
        json!({"Conditions": [{"Type": "MelvorBase:FightingSlayerTask", "Data": {}}]}),
    ); // L8159
    add_cond_item(
        "c:slot_missing",
        "MelvorBase:EnemyKilled",
        json!({"Conditions": [{"Type": "MelvorBase:EquipmentSlotEquipped", "Data": {}}]}),
    ); // L8198
    add_cond_item(
        "c:ward_low",
        "MelvorBase:EnemyKilled",
        json!({"Conditions": [{"Type": "MelvorBase:CharacterHasWard", "Data": {"Component": {"Component": "Player"}, "MinWard": 10}}]}),
    ); // L8212, 8214
    add_cond_item(
        "c:ward_high",
        "MelvorBase:EnemyKilled",
        json!({"Conditions": [{"Type": "MelvorBase:CharacterHasWard", "Data": {"Component": {"Component": "Player"}, "MaxWard": 2}}]}),
    ); // L8217, 8219

    // L8459, L8461 & L8493: 0-stock items that fail WasHit / Conditions on CharacterAttacked
    add_cond_item(
        "c:miss_atk_hit",
        "MelvorBase:CharacterAttacked",
        json!({"WasHit": false}),
    );
    add_cond_item(
        "c:miss_atk_cond",
        "MelvorBase:CharacterAttacked",
        json!({"Conditions": [{"Type": "MelvorBase:FightingSlayerTask", "Data": {}}]}),
    );
    // Already-missing item to hit L8339:
    // Give 1 stock with an unconditional CharacterAttacked trigger FIRST (consumes the 1 stock on hit 1,
    // marking it depleted_items with items_consumed=1) plus a SECOND failing EnemyKilled trigger so on kill 1
    // the second trigger enters the `already_missing` loop and skips without requiring a 2nd unit (required_items stays 1)!
    c.items.insert(
        "c:miss_kill_cond".into(),
        toolbelt_item(
            "c:miss_kill_cond",
            "c:miss_kill_cond",
            None,
            vec![
                TypedData {
                    kind: "MelvorBase:CharacterAttacked".into(),
                    data: json!({}),
                },
                TypedData {
                    kind: "MelvorBase:EnemyKilled".into(),
                    data: json!({"Conditions": [{"Type": "MelvorBase:FightingSlayerTask", "Data": {}}]}),
                },
            ],
        ),
    );

    // L8418: Potion with 1 stock and TWO EnemyKilled consumes_on entries ->
    // 1st entry consumes 1->0, 2nd entry fails consume_stock -> else-if branch sets potion_active = false!
    c.items.insert(
        "pot:double_kill".into(),
        toolbelt_item(
            "pot:double_kill",
            "MelvorBase:CombatPotion",
            None,
            vec![
                TypedData {
                    kind: "MelvorBase:EnemyKilled".into(),
                    data: json!({}),
                },
                TypedData {
                    kind: "MelvorBase:EnemyKilled".into(),
                    data: json!({}),
                },
            ],
        ),
    );

    c.enemies
        .insert("e:onehit".into(), enemy("e:onehit", 1, 1, 1, 0.0, 10000.0));

    let mut p = combat_profile(50);
    p.owned_pool.set_consumable_quantity("rune:s", 100);
    p.owned_pool.set_consumable_quantity("pot:double_kill", 1);

    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "w:staff_cond".into());
    lo.equipment
        .insert("MelvorBase:Head".into(), "eq:ward_head".into());
    lo.magic_spell = Some("sp:cond".into());
    lo.potion = Some(ConsumableSlotConfig::new(
        "pot:double_kill",
        DepletionMode::Deplete,
    ));

    let stocked_items = [
        "c:no_type",
        "c:p_style",
        "c:e_style",
        "c:p_stance",
        "c:e_stance",
        "c:spell",
        "c:slot_ok",
        "c:ward_ok",
        "c:unknown_cond",
        "c:not_slayer",
        "c:slot_missing",
        "c:ward_low",
        "c:ward_high",
    ];
    for id in stocked_items {
        p.owned_pool.set_consumable_quantity(id, 5);
        lo.extra_consumables.insert(
            id.into(),
            ConsumableSlotConfig::new(id, DepletionMode::Deplete),
        );
    }
    p.owned_pool.set_consumable_quantity("c:miss_kill_cond", 1);
    lo.extra_consumables.insert(
        "c:miss_kill_cond".into(),
        ConsumableSlotConfig::new("c:miss_kill_cond", DepletionMode::Deplete),
    );
    for id in ["c:miss_atk_hit", "c:miss_atk_cond"] {
        p.owned_pool.set_consumable_quantity(id, 0);
        lo.extra_consumables.insert(
            id.into(),
            ConsumableSlotConfig::new(id, DepletionMode::Deplete),
        );
    }

    let out = simulate_combat_trial(
        &c,
        &p,
        &lo,
        &CombatTarget::Enemy("e:onehit".into()),
        CombatStopCondition::Kills(1),
        None,
        &mut rng(16),
    );
    assert_eq!(out.kills, 1);

    for should_consume in [
        "c:no_type",
        "c:p_style",
        "c:e_style",
        "c:p_stance",
        "c:e_stance",
        "c:spell",
        "c:slot_ok",
        "c:ward_ok",
        "c:unknown_cond",
        "pot:double_kill",
    ] {
        assert_eq!(
            out.consumables_consumed
                .get(should_consume)
                .copied()
                .unwrap_or(0),
            1,
            "expected {should_consume} to be consumed once"
        );
    }
    for should_skip in [
        "c:not_slayer",
        "c:slot_missing",
        "c:ward_low",
        "c:ward_high",
    ] {
        assert_eq!(
            out.consumables_consumed
                .get(should_skip)
                .copied()
                .unwrap_or(0),
            0,
            "expected {should_skip} NOT to be consumed"
        );
    }
    // c:miss_kill_cond consumed its 1 stock on CharacterAttacked (becoming missing before EnemyKilled),
    // then EnemyKilled skipped its failing condition at L8339 so required_items stays 1 (not 2)!
    assert_eq!(
        out.consumables_consumed
            .get("c:miss_kill_cond")
            .copied()
            .unwrap_or(0),
        1
    );
    assert_eq!(
        out.required_items
            .get("c:miss_kill_cond")
            .copied()
            .unwrap_or(0),
        1,
        "L8339 failing EnemyKilled condition on depleted item must not require a 2nd unit"
    );
    for missing_skipped in ["c:miss_atk_hit", "c:miss_atk_cond"] {
        assert_eq!(
            out.consumables_consumed
                .get(missing_skipped)
                .copied()
                .unwrap_or(0),
            0
        );
        // Active buff requirement is 1; failing WasHit (L8459-8461) / Conditions (L8493) must not raise it.
        assert_eq!(
            out.required_items
                .get(missing_skipped)
                .copied()
                .unwrap_or(0),
            1
        );
    }
}

// =========================================================================
// 10. Slayer mid-task Ammo slot unlock -> fallback resolved_loadout_ammo_id
// Covers:
//   - combat/slayer.rs:664 (finite_item_debits ammo fallback when check_snap.player_ammo_item_id is None)
//   - combat/slayer.rs:744 (ammo_consumed_by_item fallback when check_snap.player_ammo_item_id is None)
// =========================================================================
#[test]
fn slayer_mid_task_ammo_unlock_triggers_resolved_loadout_ammo_fallback() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    // Gate MelvorBase:Ammo behind Slayer Lv. 2!
    c.equipment_slots
        .get_mut("MelvorBase:Ammo")
        .unwrap()
        .unlock_requirements = vec![req_level("MelvorBase:Slayer", 2)];

    c.items.insert(
        "w:sl_bow".into(),
        make_bow("w:sl_bow", "Arrows", 500.0, 50.0),
    );
    c.items.insert(
        "ammo:sl_arrow".into(),
        equip_item(
            "ammo:sl_arrow",
            1,
            "MelvorBase:Ammo",
            None,
            None,
            Some("Arrows"),
        ),
    );
    // Give player a WhenHit CombatEffect DoT on Head so kill 1 dies to DoT even while Ammo slot is locked at Slayer Lv. 1:
    // Enemy attacks at 200ms (before player's 500ms turn, so enemy has active DoT preventing stall!).
    // Each DoT proc deals 200 dmg every 300ms (3 procs = 600 dmg kills 500-HP enemy on kill 1, awarding >= 83 Slayer XP -> Lv. 2!).
    // On kill 2 (Ammo now unlocked!), at 500ms the enemy still has 300 HP left after 1 DoT proc, so w:sl_bow fires arrows!
    let mut sl_dot = empty_effect_def("eff:sl_burn");
    sl_dot.is_positive = false;
    sl_dot.proc_interval = Some(300.0);
    sl_dot.proc_count = Some(3);
    sl_dot.damage_per_proc = Some(json!({
        "Character": "Source",
        "Formula": {"Type": "MelvorBase:Fixed", "Data": {"Damage": 200}}
    }));
    c.damage_over_time_effects
        .insert("eff:sl_burn".into(), sl_dot);
    c.items.insert(
        "eq:thorns".into(),
        equip_item(
            "eq:thorns",
            1,
            "MelvorBase:Head",
            None,
            Some(ModifierBundle {
                combat_effect: vec![json!({
                    "Character": {"Component": "Player"},
                    "Chance": 1.0,
                    "Modifier": {
                        "Trigger": {"Type": "MelvorBase:WhenAttacked", "Data": {"Type": "WhenHit"}},
                        "AppliesTo": "Target",
                        "Effect": {"Type": "MelvorBase:DamageOverTime", "Data": {"Effect": "eff:sl_burn"}}
                    }
                })],
                ..Default::default()
            }),
            None,
        ),
    );
    // Enemy has 100 HP (gives 100 Slayer XP -> instantly crosses Slayer Lv. 2 at 83 XP!) and attacks fast (200ms) with unavoidable 1 dmg!
    c.attacks.insert(
        "atk:tap".into(),
        Attack {
            id: "atk:tap".into(),
            display_name: "Tap".into(),
            damage_type: Some("MelvorBase:Normal".into()),
            hits: vec![json!({
                "Delay": 0.0,
                "RepeatCount": 1,
                "RepeatInterval": 0.0,
                "Damage": [{"Character": "Source", "Formula": {"Type": "MelvorBase:Fixed", "Data": {"Damage": 1}}}]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![],
            on_hit_effects: vec![],
        },
    );
    let mut e_sl = enemy("e:slayer_target", 50, 1, 1, 0.0, 200.0);
    e_sl.attacks = vec![AttackChance {
        attack_id: "atk:tap".into(),
        chance: 1.0,
    }];
    c.enemies.insert("e:slayer_target".into(), e_sl);
    c.combat_areas.insert(
        "area:sl".into(),
        combat_area("area:sl", vec!["e:slayer_target"], 0),
    );
    let mut master = slayer_master("master:sl", vec!["area:sl"], vec![]);
    master.base_task_length = 2; // 2 kills in the SAME task!
    c.slayer_masters.insert("master:sl".into(), master);

    let mut p = combat_profile(50);
    p.set_skill_level("MelvorBase:Slayer", 1);
    p.owned_pool.set_consumable_quantity("ammo:sl_arrow", 50);

    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "w:sl_bow".into());
    lo.equipment
        .insert("MelvorBase:Head".into(), "eq:thorns".into());
    lo.ammo = Some(ConsumableSlotConfig::new(
        "ammo:sl_arrow",
        DepletionMode::Deplete,
    ));
    p.skill_loadouts.insert("MelvorBase:Combat".into(), lo);

    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::Dynamic,
        ..Default::default()
    };
    let out = run_slayer_master_trial(
        &c,
        &p,
        "master:sl",
        SlayerStopCondition::Tasks(1),
        None,
        &cfg,
        &mut rng(17),
    );
    assert_eq!(out.tasks_completed, 1);
    assert!(out.total_kills >= 2);
    assert!(
        out.ammo_consumed >= 1,
        "after Slayer Lv.2 unlocks Ammo mid-task, kill 2 must fire arrows"
    );
    assert_eq!(
        out.finite_item_debits
            .get("ammo:sl_arrow")
            .copied()
            .unwrap_or(0),
        out.ammo_consumed,
        "combat/slayer.rs:664 must resolve ammo_id via fallback into finite_item_debits"
    );
    assert_eq!(
        out.ammo_consumed_by_item
            .get("ammo:sl_arrow")
            .copied()
            .unwrap_or(0),
        out.ammo_consumed,
        "combat/slayer.rs:744 must resolve ammo_id via fallback into ammo_consumed_by_item"
    );
}

// =========================================================================
// 11. stats.rs: Experience components without skill_id, Placeholder misses, CombatInArea no-area
// Covers:
//   - stats.rs:1030 (`skill_id: None, component_ref: None, experience_skill_id: Some`)
//   - stats.rs:1033 (`skill_id: None, component_ref: Some, experience_skill_id: Some`)
//   - stats.rs:1583 (`Recipe: Placeholder` when binding.recipe_id is None)
//   - stats.rs:1599 (`Category: Placeholder` when binding.category_id is None)
//   - stats.rs:1745 (`Plot: Placeholder` when binding.plot_id is None)
//   - stats.rs:1942 (`CombatInArea` condition when combat_area_id & combat_area_category_id are None)
// =========================================================================
#[test]
fn stats_experience_components_placeholders_and_combat_in_area_none() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    let make_mod =
        |name: &str, val: f64, local_ctx: Option<serde_json::Value>, cond: Option<TypedData>| {
            ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:Experience".into(),
                    name: name.into(),
                },
                value: val,
                local_context: local_ctx,
                from_context: None,
                condition: cond,
                scaling: None,
            }
        };

    let bonuses = ModifierBundle {
        component: vec![
            // Targets Attack Experience component (tests L1030)
            make_mod(
                "PercentXPGained",
                0.25,
                Some(
                    json!({"Component": {"Entity": "MelvorBase:Attack", "Component": "Experience"}}),
                ),
                None,
            ),
            // Targets Defence Experience component (tests L1033)
            make_mod(
                "PercentXPGained",
                0.35,
                Some(
                    json!({"Component": {"Entity": "MelvorBase:Defence", "Component": "Experience"}}),
                ),
                None,
            ),
            // L1583: Recipe placeholder on equipment (binding.recipe_id is None -> must NOT apply)
            make_mod(
                "FlatXPGained",
                10.0,
                Some(json!({"Recipe": "MelvorBase:Placeholder"})),
                None,
            ),
            // L1599: Category placeholder on equipment (binding.category_id is None -> must NOT apply)
            make_mod(
                "FlatXPGained",
                20.0,
                Some(json!({"Category": "MelvorBase:Placeholder"})),
                None,
            ),
            // L1745: Plot placeholder on equipment (binding.plot_id is None -> must NOT apply)
            make_mod(
                "FlatXPGained",
                30.0,
                Some(json!({"Plot": "MelvorBase:Placeholder"})),
                None,
            ),
            // L1942: CombatInArea condition when no area/category is set -> returns 0.0
            make_mod(
                "FlatXPGained",
                40.0,
                None,
                Some(TypedData {
                    kind: "MelvorBase:CombatInArea".into(),
                    data: json!({"Area": "area:1"}),
                }),
            ),
        ],
        ..Default::default()
    };
    c.items.insert(
        "eq:stats_helm".into(),
        equip_item(
            "eq:stats_helm",
            1,
            "MelvorBase:Head",
            None,
            Some(bonuses),
            None,
        ),
    );
    c.combat_areas
        .insert("area:1".into(), combat_area("area:1", vec![], 0));

    let p = combat_profile(50);
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Head".into(), "eq:stats_helm".into());

    // L1030: skill_id=None, component_ref=None, experience_skill_id=Some("MelvorBase:Attack")
    // Also exercises L1583, L1599, L1745, L1942 (no area set)!
    let mut ctx_1030 = ModifierContext::default();
    ctx_1030.experience_skill_id = Some("MelvorBase:Attack".into());
    let st_1030 = aggregate_stats(&c, &p, &lo, &ctx_1030);
    assert!(
        (st_1030.component_value("MelvorBase:Experience", "PercentXPGained") - 0.25).abs() < 1e-9,
        "L1030 must activate Attack::Experience component"
    );
    assert_eq!(
        st_1030.component_value("MelvorBase:Experience", "FlatXPGained"),
        0.0,
        "L1583/L1599/L1745 placeholders and L1942 CombatInArea(None) must all evaluate to 0.0"
    );

    // Positive control for CombatInArea when area:1 IS set
    let mut ctx_area = ctx_1030.clone();
    ctx_area.combat_area_id = Some("area:1".into());
    let st_area = aggregate_stats(&c, &p, &lo, &ctx_area);
    assert!((st_area.component_value("MelvorBase:Experience", "FlatXPGained") - 40.0).abs() < 1e-9);

    // L1033: skill_id=None, component_ref=Some(...), experience_skill_id=Some("MelvorBase:Defence")
    let mut ctx_1033 = ModifierContext::default();
    ctx_1033.component_ref = Some(ComponentRef {
        entity: "MelvorBase:Combat".into(),
        component: "Passive".into(),
    });
    ctx_1033.experience_skill_id = Some("MelvorBase:Defence".into());
    let st_1033 = aggregate_stats(&c, &p, &lo, &ctx_1033);
    assert!(
        (st_1033.component_value("MelvorBase:Experience", "PercentXPGained") - 0.35).abs() < 1e-9,
        "L1033 must activate Defence::Experience component when component_ref is Some"
    );
}

// =========================================================================
// 12. skills/agility.rs: timed_yield (L297, L313), timed_path_estimate (L437, L440, L448, L471),
//     non-finite tech XP (L519), shortcut 0-tick safety cap (L836)
// =========================================================================
#[test]
fn skills_agility_timed_yield_chain_estimates_and_shortcut_cap() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    c.currencies.insert(GP.into(), cov_fixtures::currency(GP));
    c.items.insert(
        "item:timed".into(),
        item("item:timed", 1, ItemCapabilities::default()),
    );

    // A) L297 (timed_yield mass[0] <= 0.0 -> None): trap with FlatTrapSuccessChance = -1.0 -> 0% success!
    c.agility_obstacles.insert(
        "obs:zero_trap".into(),
        AgilityObstacle {
            id: "obs:zero_trap".into(),
            display_name: "ZeroTrap".into(),
            icon: String::new(),
            base_interval: 1000.0,
            technique: None,
            difficulty: 1.0,
            damage: 0.0,
            is_trap: true,
            shortcut_costs: None,
            shortcut_requirements: vec![],
        },
    );
    c.agility_course_paths.insert(
        "path:zero".into(),
        AgilityCoursePath {
            id: "path:zero".into(),
            display_name: "ZeroPath".into(),
            obstacles: vec!["obs:zero_trap".into()],
            base_experience: 10.0,
            base_technique_experience: 10.0,
            random_obstacle_products: vec![],
        },
    );
    c.agility_courses.insert(
        "course:zero".into(),
        AgilityCourse {
            id: "course:zero".into(),
            display_name: "ZeroCourse".into(),
            icon: String::new(),
            location: "loc1".into(),
            paths: vec!["path:zero".into()],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: vec![TimedCompletionReward {
                time_in_ms: 5000.0,
                chance: 1.0,
                items: vec![ItemQty {
                    item_id: "item:timed".into(),
                    quantity: 1,
                }],
            }],
            gives_technique_xp: false,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut trap_curse_shop = shop_unlock("shop:trap_curse", 1);
    trap_curse_shop.provides.bonuses = Some(ModifierBundle {
        component: vec![comp_mod(
            "MelvorBase:Agility",
            "FlatTrapSuccessChance",
            -1.0,
        )],
        ..Default::default()
    });
    c.shop_purchases
        .insert("shop:trap_curse".into(), trap_curse_shop);
    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Agility", 99);
    p.set_skill_level("MelvorBase:Hitpoints", 99);
    let mut p_curse = p.clone();
    p_curse.shop_purchases.insert("shop:trap_curse".into(), 1);
    let cfg_timed = SkillSimConfig {
        stop_condition: StopCondition::TargetItemQty {
            item_id: "item:timed".into(),
            quantity: 1,
        },
        max_duration_hours: 1.0 / 3600.0,
        progression_mode: ProgressionMode::FrozenSnapshot,
        stop_on_death: false,
        ..Default::default()
    };
    let out_zero = simulate_skill_trial(
        &c,
        &p_curse,
        &SkillLoadout::default(),
        &SkillActionTarget::Agility {
            course_id: "course:zero".into(),
            path_id: "path:zero".into(),
        },
        &cfg_timed,
        &mut rng(20),
    );
    // timed_yield returns None (NOT Some((0.0, _))) at L297 -> does NOT stop with InvalidTarget, runs until MaxDurationSafetyCap!
    assert_eq!(out_zero.stop_reason, StopReason::MaxDurationSafetyCap);
    assert!(out_zero.failures > 0);

    // B) L313 (timed_yield contribution == 0.0 -> None via subnormal underflow):
    //    difficulty = 13500 -> success = 0.95^(6750) ~ 1e-150 > 0.0 (passes L297!),
    //    tier.chance = 1e-200 -> contribution = 1e-150 * 1e-200 = 0.0 -> hits L313!
    simple_agility_course(&mut c, "course:under", "obs:under", "tech:under", 10.0);
    c.agility_obstacles.get_mut("obs:under").unwrap().difficulty = 13_500.0;
    c.agility_courses
        .get_mut("course:under")
        .unwrap()
        .timed_completion_rewards = vec![TimedCompletionReward {
        time_in_ms: 5000.0,
        chance: 1e-200,
        items: vec![ItemQty {
            item_id: "item:timed".into(),
            quantity: 1,
        }],
    }];
    let out_under = simulate_skill_trial(
        &c,
        &p,
        &SkillLoadout::default(),
        &SkillActionTarget::Agility {
            course_id: "course:under".into(),
            path_id: "course:under_path".into(),
        },
        &cfg_timed,
        &mut rng(21),
    );
    assert_eq!(
        out_under.stop_reason,
        StopReason::MaxDurationSafetyCap,
        "L313 underflow must return None (inconclusive), not InvalidTarget"
    );

    // C) L519 (add_agility_technique_xp ignores non-finite amount)
    //    + L836 (shortcutted 0-tick lap hits MaxDurationSafetyCap on rt.advance_ticks(1))
    simple_agility_course(
        &mut c,
        "course:inf_tech",
        "obs:sc",
        "tech:inf",
        f64::INFINITY,
    );
    let mut p_sc = p.clone();
    p_sc.agility_shortcuts.insert("obs:sc".into());
    let cfg_sc = SkillSimConfig {
        stop_condition: StopCondition::Actions(10_000),
        max_duration_hours: 1.0 / 3600.0, // 60 ticks safety cap
        progression_mode: ProgressionMode::Dynamic,
        ..Default::default()
    };
    let out_sc = simulate_skill_trial(
        &c,
        &p_sc,
        &SkillLoadout::default(),
        &SkillActionTarget::Agility {
            course_id: "course:inf_tech".into(),
            path_id: "course:inf_tech_path".into(),
        },
        &cfg_sc,
        &mut rng(22),
    );
    assert_eq!(
        out_sc.stop_reason,
        StopReason::MaxDurationSafetyCap,
        "L836 0-tick shortcut loop must stop at MaxDurationSafetyCap"
    );
    assert_eq!(out_sc.actions_completed, 60);
    assert!(
        out_sc.agility_technique_xp_gained.is_empty(),
        "L519 must ignore non-finite technique XP"
    );

    // D) timed_path_estimate branches via SimRunner::run_chain_two_stage:
    //    L437 (empty path obstacles), L448 (missing obstacle ID), L440 (!timed_only), L471 (timing_can_change)
    let run_timed_chain = |mut cat: GameCatalog, prof: PlayerProfile| {
        cat.acquisition_index = AcquisitionIndex::build(&cat);
        let runner = SimRunner::new(Arc::new(cat), prof.clone());
        let mut req = ChainRequest::new(
            prof,
            ChainTarget::Item {
                item_id: "item:timed".into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(1);
        req.objective = ObjectiveMetric::FastestTime;
        req.progression_mode = Some(ProgressionMode::Dynamic);
        req.stage1_trials = 1;
        req.stage2_trials = 1;
        runner.run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
    };

    // Subcase D1: L437 (path with empty obstacles) + L448 (path with missing obstacle ID) + viable path
    let mut c_chain1 = GameCatalog::default();
    c_chain1.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    c_chain1
        .currencies
        .insert(GP.into(), cov_fixtures::currency(GP));
    c_chain1.items.insert(
        "item:timed".into(),
        item("item:timed", 1, ItemCapabilities::default()),
    );
    simple_agility_course(&mut c_chain1, "course:c1", "obs:ok", "tech:ok", 10.0);
    c_chain1.agility_course_paths.insert(
        "path:empty".into(),
        AgilityCoursePath {
            id: "path:empty".into(),
            display_name: "Empty".into(),
            obstacles: vec![],
            base_experience: 10.0,
            base_technique_experience: 10.0,
            random_obstacle_products: vec![],
        },
    );
    c_chain1.agility_course_paths.insert(
        "path:missing_obs".into(),
        AgilityCoursePath {
            id: "path:missing_obs".into(),
            display_name: "MissingObs".into(),
            obstacles: vec!["obs:does_not_exist".into()],
            base_experience: 10.0,
            base_technique_experience: 10.0,
            random_obstacle_products: vec![],
        },
    );
    let course_c1 = c_chain1.agility_courses.get_mut("course:c1").unwrap();
    course_c1.paths = vec![
        "path:empty".into(),
        "path:missing_obs".into(),
        "course:c1_path".into(),
    ];
    course_c1.timed_completion_rewards = vec![TimedCompletionReward {
        time_in_ms: 5000.0,
        chance: 1.0,
        items: vec![ItemQty {
            item_id: "item:timed".into(),
            quantity: 1,
        }],
    }];
    let rep1 =
        run_timed_chain(c_chain1, p.clone()).expect("chain with fallback viable path succeeds");
    assert!(
        matches!(
            rep1.root.source_kind,
            mi2_data::acquisition::SourceKind::AgilityReward {
                path_id: Some(ref pid),
                ..
            } if pid == "course:c1_path"
        ),
        "L437 empty path & L448 missing-obstacle path must be skipped in favor of viable path"
    );

    // Subcase D2: L440 (!timed_only because item:timed is ALSO in path.random_obstacle_products)
    let mut c_chain2 = GameCatalog::default();
    c_chain2.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    c_chain2
        .currencies
        .insert(GP.into(), cov_fixtures::currency(GP));
    c_chain2.items.insert(
        "item:timed".into(),
        item("item:timed", 1, ItemCapabilities::default()),
    );
    simple_agility_course(&mut c_chain2, "course:c2", "obs:c2", "tech:c2", 10.0);
    c_chain2
        .agility_course_paths
        .get_mut("course:c2_path")
        .unwrap()
        .random_obstacle_products = vec![ChanceItemQty {
        item_id: "item:timed".into(),
        quantity: 1,
        chance: 1.0,
        is_collectable: false,
    }];
    c_chain2
        .agility_courses
        .get_mut("course:c2")
        .unwrap()
        .timed_completion_rewards = vec![TimedCompletionReward {
        time_in_ms: 5000.0,
        chance: 1.0,
        items: vec![ItemQty {
            item_id: "item:timed".into(),
            quantity: 1,
        }],
    }];
    let rep2 = run_timed_chain(c_chain2, p.clone()).expect("L440 non-timed-only path succeeds");
    assert_eq!(rep2.goal_completed_trials, Some(1));

    // Subcase D3: L471 (timed_yield == 0.0 initially because interval 2000ms > tier 1000ms,
    //             AND timing_can_change == true because technique has difficulty_met_bonuses & level < difficulty <= level_cap!)
    let mut c_chain3 = GameCatalog::default();
    c_chain3.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    c_chain3
        .currencies
        .insert(GP.into(), cov_fixtures::currency(GP));
    c_chain3.items.insert(
        "item:timed".into(),
        item("item:timed", 1, ItemCapabilities::default()),
    );
    c_chain3.agility_techniques.insert(
        "tech:fast".into(),
        AgilityTechnique {
            id: "tech:fast".into(),
            display_name: "Fast".into(),
            icon: String::new(),
            level_cap: 10,
            unlock_requirements: vec![],
            difficulty_met_bonuses: vec![comp_mod("MelvorBase:Agility", "FlatInterval", -1500.0)],
            training_location: None,
        },
    );
    c_chain3.agility_obstacles.insert(
        "obs:slow".into(),
        AgilityObstacle {
            id: "obs:slow".into(),
            display_name: "Slow".into(),
            icon: String::new(),
            base_interval: 2000.0,
            technique: Some("tech:fast".into()),
            difficulty: 2.0,
            damage: 0.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: vec![],
        },
    );
    c_chain3.agility_course_paths.insert(
        "path:slow".into(),
        AgilityCoursePath {
            id: "path:slow".into(),
            display_name: "SlowPath".into(),
            obstacles: vec!["obs:slow".into()],
            base_experience: 10.0,
            base_technique_experience: 100.0,
            random_obstacle_products: vec![],
        },
    );
    c_chain3.agility_courses.insert(
        "course:c3".into(),
        AgilityCourse {
            id: "course:c3".into(),
            display_name: "SlowCourse".into(),
            icon: String::new(),
            location: "loc1".into(),
            paths: vec!["path:slow".into()],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: vec![TimedCompletionReward {
                time_in_ms: 1000.0,
                chance: 1.0,
                items: vec![ItemQty {
                    item_id: "item:timed".into(),
                    quantity: 1,
                }],
            }],
            gives_technique_xp: true,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let rep3 = run_timed_chain(c_chain3, p.clone())
        .expect("L471 timing_can_change must keep course viable so tech Lv.2 unlocks fast lap");
    assert_eq!(rep3.goal_completed_trials, Some(1));
}

// =========================================================================
// 13. Artisan, Astrology, Gathering (Woodcutting), Hunting, Thieving, and skills/mod.rs
// Covers:
//   - skills/artisan.rs:203 (reward_recipe_level skips non-Level requirement)
//   - skills/astrology.rs:191 (AstrologyBonusesEvent skipped when requirements unmet)
//   - skills/gathering.rs:189 (Woodcutting tree_hp clamped when overgrowth changes max_health mid-tree)
//   - skills/hunting.rs:283 (HuntingCacheVariants pops at len == 16 after 17 consecutive failures)
//   - skills/thieving.rs:202 (roll_thieving_table returns early on all-zero weights)
//   - skills/mod.rs:1238 (SimRuntime::should_stop_now returns true when stop_reason is Some)
//   - skills/mod.rs:1413 (SimRuntime::add_skill_xp inserts secondary skill in Dynamic mode)
//   - skills/mod.rs:1619, 1626 (SimRuntime::apply_player_damage lazily inits auto_eat & clamps NaN to 0.0)
//   - skills/mod.rs:2581, 2589, 2591, 2660, 2662, 2665, 2667, 2670, 2672 (trigger_matches filters)
// =========================================================================
#[test]
fn skills_artisan_astrology_gathering_hunting_thieving_and_triggers() {
    let mut c = GameCatalog::default();
    for (id, name) in [
        ("MelvorBase:Beastcrafting", "Beastcrafting"),
        ("MelvorBase:Astrology", "Astrology"),
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Hunting", "Hunting"),
        ("MelvorBase:Thieving", "Thieving"),
        ("MelvorBase:Hitpoints", "Hitpoints"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }
    c.currencies.insert(GP.into(), cov_fixtures::currency(GP));
    c.currencies.insert(SC.into(), cov_fixtures::currency(SC));

    // --- A) skills/artisan.rs:203 ---
    c.shop_purchases
        .insert("shop:art".into(), shop_unlock("shop:art", 1));
    c.items.insert(
        "item:bar".into(),
        item("item:bar", 1, ItemCapabilities::default()),
    );
    c.items.insert(
        "item:astral".into(),
        item("item:astral", 1, ItemCapabilities::default()),
    );
    c.artisan_recipes.insert(
        "rec:art".into(),
        ArtisanRecipe {
            id: "rec:art".into(),
            skill_id: "MelvorBase:Beastcrafting".into(),
            display_name: "Bar".into(),
            icon: String::new(),
            category: Some("cat:art".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 16.0,
            steps: 1000,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "item:bar".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            // Non-Level req FIRST (hits L203 `_ => None`), then Level 5 req!
            requirements: vec![
                req_shop("shop:art"),
                req_level("MelvorBase:Beastcrafting", 5),
            ],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c.astral_offerings_reward_modes.insert(
        "mode:astral".into(),
        AstralOfferingsRewardMode {
            id: "mode:astral".into(),
            display_name: "Astral".into(),
            unlock_requirements: vec![],
            rewards: vec![AstralOfferingsReward {
                item_id: "item:astral".into(),
                quantity: 1,
                min_level: 5,
                max_level: 10,
            }],
            allowed_categories: vec![],
            disallowed_categories: vec![],
        },
    );
    let mut p = PlayerProfile::default();
    for s in c.skills.keys() {
        p.set_skill_level(s, 50);
    }
    p.shop_purchases.insert("shop:art".into(), 1);
    let out_art = simulate_skill_trial(
        &c,
        &p,
        &SkillLoadout::default(),
        &SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Beastcrafting".into(),
            recipe_id: "rec:art".into(),
            alternative_reward_mode_id: Some("mode:astral".into()),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(1),
            ..Default::default()
        },
        &mut rng(30),
    );
    assert_eq!(out_art.actions_completed, 1);
    assert_eq!(
        out_art
            .byproducts_produced
            .get("item:astral")
            .copied()
            .unwrap_or(0),
        1,
        "L203 must skip ShopPurchase req and find Level 5 for AstralOfferings reward"
    );

    // --- B) skills/astrology.rs:191 ---
    c.shop_purchases
        .insert("shop:astro_lock".into(), shop_unlock("shop:astro_lock", 1));
    c.astrology_bonuses_events.insert(
        "ev:astro_locked".into(),
        AstrologyBonusesEvent {
            id: "ev:astro_locked".into(),
            display_name: "LockedEvent".into(),
            icon: String::new(),
            event_type: "Bonus".into(),
            chance: 1.0,
            bonuses: None,
            charges: 5,
            consumes_on: vec![],
            requirements: vec![req_shop("shop:astro_lock")],
        },
    );
    c.astrology_constellations.insert(
        "const:1".into(),
        AstrologyConstellation {
            id: "const:1".into(),
            display_name: "C1".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 500.0,
            base_knowledge: 10.0,
            minor_node_unlock_knowledge: vec![],
            minor_nodes: vec![],
            minor_nodes_per_major_node: 0,
            major_nodes: vec![],
            star_nodes: vec![],
            events: vec!["ev:astro_locked".into()],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
    let out_astro_locked = simulate_skill_trial(
        &c,
        &p,
        &SkillLoadout::default(),
        &SkillActionTarget::Astrology {
            constellation_id: "const:1".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(1),
            ignore_unlock_requirements: false,
            ..Default::default()
        },
        &mut rng(31),
    );
    assert_eq!(out_astro_locked.actions_completed, 1);
    assert!(
        out_astro_locked.astrology_bonus_events_rolled.is_empty(),
        "L191 must skip AstrologyBonusesEvent whose requirements are unmet"
    );
    // Positive control: once shop_unlock is owned, the event rolls!
    let mut p_astro_ok = p.clone();
    p_astro_ok
        .shop_purchases
        .insert("shop:astro_lock".into(), 1);
    let out_astro_ok = simulate_skill_trial(
        &c,
        &p_astro_ok,
        &SkillLoadout::default(),
        &SkillActionTarget::Astrology {
            constellation_id: "const:1".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(1),
            ignore_unlock_requirements: false,
            ..Default::default()
        },
        &mut rng(31),
    );
    assert_eq!(out_astro_ok.astrology_bonus_events_rolled.len(), 1);

    // --- C) skills/gathering.rs:189 + skills/mod.rs:2581, 2660, 2662, 2665, 2667, 2670, 2672 ---
    c.items.insert(
        "item:log".into(),
        item("item:log", 1, ItemCapabilities::default()),
    );
    c.woodcutting_recipes.insert(
        "wc:tree".into(),
        WoodcuttingRecipe {
            id: "wc:tree".into(),
            display_name: "Tree".into(),
            icon: String::new(),
            category: Some("cat:tree".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 500.0,
            product: ItemQty {
                item_id: "item:log".into(),
                quantity: 1,
            },
            base_max_health: 10,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.overgrowth_effects.insert(
        "og:shrink".into(),
        OvergrowthEffect {
            id: "og:shrink".into(),
            display_name: "Shrink".into(),
            icon: String::new(),
            applies_to_category: "cat:tree".into(),
            bonuses: vec![comp_mod(
                "MelvorBase:WoodcuttingAction",
                "FlatMaxHealth",
                -7.0,
            )],
        },
    );
    let mut og_shop = shop_unlock("shop:og_applier", 1);
    og_shop.provides.bonuses = Some(ModifierBundle {
        component: vec![ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:WoodcuttingAction".into(),
                name: "ApplicationChance".into(),
            },
            value: 1.0,
            local_context: Some(json!({"Effect": "og:shrink"})),
            from_context: None,
            condition: None,
            scaling: None,
        }],
        ..Default::default()
    });
    c.shop_purchases.insert("shop:og_applier".into(), og_shop);
    p.shop_purchases.insert("shop:og_applier".into(), 1);
    // Add trigger-filter consumables for skills/mod.rs:2581, 2660-2672:
    let wc_filters = [
        (
            "c:wc_prod",
            "MelvorBase:WoodcuttingCutTree",
            json!({"Product": "item:wrong"}),
        ), // L2581
        (
            "c:wc_dd",
            "MelvorBase:WoodcuttingDamageTree",
            json!({"DoubleDamage": true}),
        ), // L2660, 2662
        (
            "c:wc_mindmg",
            "MelvorBase:WoodcuttingDamageTree",
            json!({"MinDamage": 5}),
        ), // L2665, 2667
        (
            "c:wc_maxdmg",
            "MelvorBase:WoodcuttingDamageTree",
            json!({"MaxDamage": 0}),
        ), // L2670, 2672
    ];
    let mut lo_wc = SkillLoadout::default();
    for (id, kind, data) in &wc_filters {
        c.items.insert(
            (*id).into(),
            toolbelt_item(
                id,
                id,
                None,
                vec![TypedData {
                    kind: (*kind).into(),
                    data: data.clone(),
                }],
            ),
        );
        p.owned_pool.set_consumable_quantity(*id, 5);
        lo_wc.extra_consumables.insert(
            (*id).into(),
            ConsumableSlotConfig::new(*id, DepletionMode::Deplete),
        );
    }

    let out_wc = simulate_skill_trial(
        &c,
        &p,
        &lo_wc,
        &SkillActionTarget::Woodcutting {
            recipe_id: "wc:tree".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(1),
            ..Default::default()
        },
        &mut rng(32),
    );
    assert_eq!(out_wc.actions_completed, 1);
    // Hit 1: tree_hp 10 -> 9, overgrowth applies (max_health becomes 3).
    // Hit 2: L189 clamps tree_hp = 9.min(3).max(1) = 3, deals 1 -> 2.
    // Hit 3: 2 -> 1. Hit 4: 1 -> 0 (cut!). Total = 4 hits instead of 10!
    assert_eq!(
        out_wc.sub_actions_performed, 4,
        "L189 must clamp tree_hp to new max_health (3) mid-tree -> 4 total hits"
    );
    for (id, _, _) in wc_filters {
        assert_eq!(
            out_wc.consumables_consumed.get(id).copied().unwrap_or(0),
            0,
            "mismatched trigger filter {id} must NOT consume"
        );
    }

    // --- D) skills/thieving.rs:202 + skills/mod.rs:2589, 2591 (Currency mismatch filter) ---
    c.items.insert(
        "item:zero_w".into(),
        item("item:zero_w", 1, ItemCapabilities::default()),
    );
    c.thieving_recipes.insert(
        "th:zero".into(),
        ThievingRecipe {
            id: "th:zero".into(),
            display_name: "ZeroDrop".into(),
            icon: String::new(),
            category: "loc:th".into(),
            recipe_type: None,
            base_experience: 10.0,
            base_interval: 500.0,
            stages: 1,
            damage: 0,
            perception: 0.0,
            base_currency_loot_chance: 1.0,
            currency_reward: Some(CurrencyRange {
                currency_id: GP.into(),
                min_quantity: 5,
                max_quantity: 5,
            }),
            base_common_loot_chance: 1.0,
            // Non-empty drop table with weight 0.0 -> roll_weighted returns None -> hits thieving.rs:202!
            common_drop_table: vec![WeightedItemDrop {
                item_id: "item:zero_w".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 0.0,
            }],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Consumable triggered on GainCurrency with Currency = SlayerCoins (mismatches GP -> hits skills/mod.rs:2589, 2591!)
    c.items.insert(
        "c:curr_mismatch".into(),
        toolbelt_item(
            "c:curr_mismatch",
            "c:curr_mismatch",
            None,
            vec![TypedData {
                kind: "MelvorBase:GainCurrency".into(),
                data: json!({"Currency": SC}),
            }],
        ),
    );
    p.owned_pool.set_consumable_quantity("c:curr_mismatch", 5);
    let mut lo_th = SkillLoadout::default();
    lo_th.extra_consumables.insert(
        "c:curr_mismatch".into(),
        ConsumableSlotConfig::new("c:curr_mismatch", DepletionMode::Deplete),
    );
    let out_th = simulate_skill_trial(
        &c,
        &p,
        &lo_th,
        &SkillActionTarget::Thieving {
            recipe_id: "th:zero".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(1),
            ..Default::default()
        },
        &mut rng(33),
    );
    assert_eq!(out_th.actions_completed, 1);
    assert_eq!(out_th.currency_gained.get(GP).copied().unwrap_or(0), 5);
    assert!(
        out_th.items_produced.is_empty(),
        "thieving.rs:202 zero-weight table must return early without producing items"
    );
    assert_eq!(
        out_th
            .consumables_consumed
            .get("c:curr_mismatch")
            .copied()
            .unwrap_or(0),
        0,
        "skills/mod.rs:2589-2591 mismatched Currency filter must NOT consume"
    );

    // --- E) skills/hunting.rs:283 (HuntingCacheVariants cap == 16 pops oldest/last on 17th fail) ---
    c.hunting_locations.insert(
        "hloc:1".into(),
        HuntingLocation {
            id: "hloc:1".into(),
            display_name: "HLoc".into(),
            icon: String::new(),
            base_survey_interval: 100.0,
            base_surveying_experience: 0.0,
            base_insights_chance: 0.0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.items.insert(
        "trap:weak".into(),
        item(
            "trap:weak",
            1,
            ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "Snare".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![comp_mod(
                        "MelvorBase:HuntingAction",
                        "FlatTrappingSuccessChance",
                        0.0,
                    )],
                }),
                ..Default::default()
            },
        ),
    );
    c.hunting_animals.insert(
        "han:elusive".into(),
        HuntingAnimal {
            id: "han:elusive".into(),
            display_name: "Elusive".into(),
            icon: String::new(),
            location: "hloc:1".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: Some("Snare".into()),
            base_experience: 10.0,
            log_to_journal: false,
            base_journal_tracking_experience: 0.0,
            base_journal_trapping_experience: 0.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 100.0,
            base_max_track_interval: 100.0,
            base_min_trap_interval: 100.0,
            base_max_trap_interval: 100.0,
            base_track_success_chance: 1.0,
            // 0% trap success -> guaranteed consecutive failures 0..20, pushing variants past cap 16!
            base_trap_success_chance: 0.0,
            products: vec![],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: false,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut lo_hunt = SkillLoadout::default();
    lo_hunt.trap = Some(ConsumableSlotConfig::new(
        "trap:weak",
        DepletionMode::Infinite,
    ));
    let out_hunt = simulate_skill_trial(
        &c,
        &p,
        &lo_hunt,
        &SkillActionTarget::Hunting {
            animal_id: "han:elusive".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::DurationHours(10.0 / 3600.0),
            ..Default::default()
        },
        &mut rng(34),
    );
    assert!(
        out_hunt.failures >= 20,
        "hunting.rs:283 must accumulate >= 20 consecutive trap failures to exercise variant cap pop at 16"
    );
}
