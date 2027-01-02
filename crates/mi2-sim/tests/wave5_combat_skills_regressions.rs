#![allow(clippy::field_reassign_with_default)]

//! Wave 5 targeted regression tests for 1 P0 + 6 P1 fixes across combat, stats, slayer,
//! agility, hunting, and mining.

#[path = "support/cov_fixtures.rs"]
mod cov_fixtures;

use cov_fixtures::{
    add_combat_foundation, combat_area, comp_mod, enemy, equip_item, item, req_level, req_shop,
    shop_unlock, simple_agility_course, skill, slayer_master,
};
use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    CombatEffectDef, CombatStatsBlock, EquipmentCapability, EquipmentSlot, GameCatalog,
    HuntingAnimal, HuntingLocation, Item, ItemCapabilities, ItemQty, MiningRecipe, ModifierBundle,
    ToolbeltCapability, ToolbeltSlot, TypedData, WeaponCapability,
};
use mi2_sim::combat::slayer::run_slayer_master_trial;
use mi2_sim::combat::tick::{CombatSessionState, run_enemy_encounter};
use mi2_sim::combat::{
    CombatSimConfig, CombatStopCondition, CombatStopReason, CombatTarget, SlayerStopCondition,
    simulate_combat_trial_with_config,
};
use mi2_sim::skills::{
    SkillActionTarget, SkillSimConfig, StopCondition, StopReason, simulate_skill_trial,
};
use mi2_sim::stats::{ModifierContext, aggregate_stats};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

fn rng(seed: u64) -> Xoshiro256PlusPlus {
    Xoshiro256PlusPlus::seed_from_u64(seed)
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

// =========================================================================
// Bug 1 [P0]: Death-with-item-loss must respawn at post-loss max HP (never
// leak final_hp = Some(0.0) into chained blocks), sync profile.skill_loadouts
// ["MelvorBase:Combat"], and refresh out.final_stats to reflect post-loss gear.
// =========================================================================
#[test]
fn p0_death_with_item_loss_respawns_at_post_loss_hp_syncs_profile_and_chains_cleanly() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);
    // Keep only Head slot so unprotected death deterministically strips VitalityHelm.
    catalog.equipment_slots.clear();
    catalog.equipment_slots.insert(
        "MelvorBase:Head".into(),
        EquipmentSlot {
            id: "MelvorBase:Head".into(),
            display_name: "Head".into(),
            fits_type: "MelvorBase:CombatEquipment".into(),
            unlock_requirements: vec![],
        },
    );

    let helm_bonuses = ModifierBundle {
        global: vec![],
        component: vec![comp_mod("MelvorBase:Character", "FlatMaxHitpoints", 500.0)],
        combat_effect: vec![],
    };
    catalog.items.insert(
        "test:VitalityHelm".into(),
        equip_item(
            "test:VitalityHelm",
            100,
            "MelvorBase:Head",
            None,
            Some(helm_bonuses),
            None,
        ),
    );

    // LethalBoss one-shots player (even with 600 HP) on its very fast first swing.
    catalog.enemies.insert(
        "test:LethalBoss".into(),
        enemy("test:LethalBoss", 1000, 99, 99, 5000.0, 200.0),
    );
    // WeakSlime hits slowly for tiny damage (non-lethal at 100 HP, fatal at 0.0 HP).
    catalog.enemies.insert(
        "test:WeakSlime".into(),
        enemy("test:WeakSlime", 1, 99, 1, 0.0, 1500.0),
    );
    catalog.combat_areas.insert(
        "test:Arena".into(),
        combat_area("test:Arena", vec!["test:LethalBoss", "test:WeakSlime"], 0),
    );
    catalog.slayer_masters.insert(
        "test:Master".into(),
        slayer_master("test:Master", vec!["test:Arena"], vec![]),
    );

    let mut profile = combat_profile(10); // base max HP = 100
    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:Head".into(), "test:VitalityHelm".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), loadout.clone());

    let cfg = CombatSimConfig {
        stop_on_death: true,
        ..CombatSimConfig::default()
    };

    // 1. Direct CombatSessionState + run_enemy_encounter check: profile loadout & respawn HP
    let mut session = CombatSessionState::new(&catalog, &profile, &loadout, 600, &cfg);
    let pre_snap = session.get_or_build_snapshot(
        &catalog,
        &catalog.enemies["test:LethalBoss"],
        "MelvorBase:Stab",
        Some("test:Arena"),
        false,
        &cfg,
    );
    assert_eq!(
        pre_snap.base_player_live.max_hitpoints, 600,
        "pre-death snapshot must include VitalityHelm (+500 HP)"
    );
    let (sample, post_snap) = run_enemy_encounter(
        &catalog,
        &mut session,
        &catalog.enemies["test:LethalBoss"],
        Some("test:Arena"),
        false,
        true,
        &cfg,
        None,
        &mut rng(7),
    );
    assert!(!sample.survived);
    assert_eq!(
        sample.items_lost_on_death.get("test:VitalityHelm"),
        Some(&1)
    );
    assert!(
        !session
            .base_loadout
            .equipment
            .contains_key("MelvorBase:Head"),
        "base_loadout must drop lost non-quantity equipment"
    );
    assert!(
        !session
            .profile
            .skill_loadouts
            .get("MelvorBase:Combat")
            .unwrap()
            .equipment
            .contains_key("MelvorBase:Head"),
        "profile.skill_loadouts[\"MelvorBase:Combat\"] must be synced on death item loss"
    );
    assert_eq!(
        post_snap.base_player_live.max_hitpoints, 100,
        "returned post-death snapshot must reflect post-loss max HP (100, not 600)"
    );
    assert_eq!(
        session.auto_eat.current_hp, 100.0,
        "respawn HP must be post-loss full HP (100.0), never 0.0 sentinel"
    );

    // 2. Full trial check: final_hp, final_stats, and chained Block 2 survival
    let out1 = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("test:LethalBoss".into()),
        CombatStopCondition::Kills(1),
        None,
        &cfg,
        &mut rng(11),
    );
    assert_eq!(out1.stop_reason, CombatStopReason::PlayerDied);
    assert_eq!(out1.deaths, 1);
    assert_eq!(out1.items_lost_on_death.get("test:VitalityHelm"), Some(&1));
    assert_eq!(
        out1.final_hp,
        Some(100.0),
        "trial final_hp must be post-loss full HP, never Some(0.0)"
    );
    assert_eq!(
        out1.final_stats
            .component_value("MelvorBase:Character", "FlatMaxHitpoints"),
        0.0,
        "out.final_stats must be refreshed after item loss (VitalityHelm +500 HP removed)"
    );

    // Chain Block 2 using Block 1's final_hp against WeakSlime (hits before player kills it).
    let mut chained_profile = combat_profile(10);
    chained_profile.current_hp = out1.final_hp;
    let post_loss_loadout = SkillLoadout::default();
    chained_profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), post_loss_loadout.clone());
    let out2 = simulate_combat_trial_with_config(
        &catalog,
        &chained_profile,
        &post_loss_loadout,
        &CombatTarget::Enemy("test:WeakSlime".into()),
        CombatStopCondition::Kills(1),
        None,
        &cfg,
        &mut rng(13),
    );
    assert_eq!(
        out2.deaths, 0,
        "chained block must NOT suffer instant death from leaked 0.0 final_hp"
    );
    assert_eq!(out2.kills, 1);
    assert_eq!(out2.stop_reason, CombatStopReason::KillsReached);

    // 3. Slayer trial check: final_hp after death-with-item-loss must also be post-loss full HP.
    let mut slayer_cat = catalog.clone();
    slayer_cat.combat_areas.insert(
        "test:BossOnly".into(),
        combat_area("test:BossOnly", vec!["test:LethalBoss"], 0),
    );
    slayer_cat.slayer_masters.insert(
        "test:BossMaster".into(),
        slayer_master("test:BossMaster", vec!["test:BossOnly"], vec![]),
    );
    let sl_out = run_slayer_master_trial(
        &slayer_cat,
        &profile,
        "test:BossMaster",
        SlayerStopCondition::Tasks(1),
        None,
        &cfg,
        &mut rng(17),
    );
    assert_eq!(sl_out.stop_reason, CombatStopReason::PlayerDied);
    assert_eq!(
        sl_out.items_lost_on_death.get("test:VitalityHelm"),
        Some(&1)
    );
    assert_eq!(
        sl_out.final_hp,
        Some(100.0),
        "slayer final_hp must be post-loss full HP (100.0), never Some(0.0)"
    );
}

// =========================================================================
// Bug 2 [P1]: Snapshot cache must invalidate on both 0 <-> >0 stock boundary
// crossings (including flush_profile_stocks) and quantity > 1 qty_gate
// crossings inside get_or_build_snapshot.
// =========================================================================
#[test]
fn p1_snapshot_cache_invalidates_on_zero_and_qty_gate_transitions() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);

    // Toolbelt slot unlocked only while at least 1 `test:GateAmmo` is equipped (0 <-> >0 gate),
    // and another toolbelt slot unlocked only while at least 5 `test:GateAmmo` are equipped (>1 gate).
    catalog.toolbelt_slots.insert(
        "test:SlotOne".into(),
        ToolbeltSlot {
            id: "test:SlotOne".into(),
            display_name: "SlotOne".into(),
            skill_id: Some("MelvorBase:Combat".into()),
            fits_type: "test:CharmType".into(),
            unlock_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::EquipmentItemEquipped {
                    item_id: "test:GateAmmo".into(),
                    quantity: 1,
                },
            }],
        },
    );
    catalog.toolbelt_slots.insert(
        "test:SlotFive".into(),
        ToolbeltSlot {
            id: "test:SlotFive".into(),
            display_name: "SlotFive".into(),
            skill_id: Some("MelvorBase:Combat".into()),
            fits_type: "test:CharmType".into(),
            unlock_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::EquipmentItemEquipped {
                    item_id: "test:GateAmmo".into(),
                    quantity: 5,
                },
            }],
        },
    );

    catalog.items.insert(
        "test:GateAmmo".into(),
        equip_item(
            "test:GateAmmo",
            1,
            "MelvorBase:Ammo",
            None,
            None,
            Some("arrow"),
        ),
    );
    catalog.items.insert(
        "test:CharmOne".into(),
        item(
            "test:CharmOne",
            1,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "test:CharmType".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![comp_mod("MelvorBase:Character", "FlatMaxHitpoints", 40.0)],
                        combat_effect: vec![],
                    }),
                    can_equip_quantity: false,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    catalog.items.insert(
        "test:CharmFive".into(),
        item(
            "test:CharmFive",
            1,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "test:CharmType".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![comp_mod("MelvorBase:Character", "FlatMaxHitpoints", 60.0)],
                        combat_effect: vec![],
                    }),
                    can_equip_quantity: false,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
        ),
    );

    let mob = enemy("test:Mob", 20, 1, 1, 1.0, 2000.0);
    catalog.enemies.insert("test:Mob".into(), mob.clone());

    let mut profile = combat_profile(10); // base 100 HP
    profile
        .owned_pool
        .set_consumable_quantity("test:GateAmmo", 5);

    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:Ammo".into(), "test:GateAmmo".into());
    loadout.ammo = Some(ConsumableSlotConfig {
        item_id: "test:GateAmmo".into(),
        enabled: true,
        depletion_mode: DepletionMode::Deplete,
        quantity_override: None,
    });
    loadout
        .toolbelt
        .insert("test:SlotOne".into(), "test:CharmOne".into());
    loadout
        .toolbelt
        .insert("test:SlotFive".into(), "test:CharmFive".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), loadout.clone());

    let cfg = CombatSimConfig::default();
    let mut session = CombatSessionState::new(&catalog, &profile, &loadout, 200, &cfg);

    // Qty = 5 -> both SlotOne (+40) and SlotFive (+60) active -> 200 max HP.
    let s5 = session.get_or_build_snapshot(&catalog, &mob, "MelvorBase:Stab", None, false, &cfg);
    assert_eq!(s5.base_player_live.max_hitpoints, 200);

    // Drop qty 5 -> 4 (crosses quantity >= 5 gate while staying > 0).
    // Even without MicroBracketCache, get_or_build_snapshot must NOT return the stale 200-HP snap.
    assert!(session.consume_stock("test:GateAmmo", 1, DepletionMode::Deplete));
    let s4 = session.get_or_build_snapshot(&catalog, &mob, "MelvorBase:Stab", None, false, &cfg);
    assert_eq!(
        s4.base_player_live.max_hitpoints, 140,
        "crossing qty >= 5 gate (5 -> 4) must invalidate snapshot_cache in get_or_build_snapshot"
    );

    // Drop qty 4 -> 0 (crosses 0 <-> >0 boundary).
    assert!(session.consume_stock("test:GateAmmo", 4, DepletionMode::Deplete));
    let s0 = session.get_or_build_snapshot(&catalog, &mob, "MelvorBase:Stab", None, false, &cfg);
    assert_eq!(
        s0.base_player_live.max_hitpoints, 100,
        "crossing 0 <-> >0 boundary (4 -> 0) must invalidate snapshot_cache"
    );

    // Restore qty 0 -> 1 (crosses 0 -> >0 boundary back up).
    session.sync_pool_stock("test:GateAmmo", 1);
    let s1 = session.get_or_build_snapshot(&catalog, &mob, "MelvorBase:Stab", None, false, &cfg);
    assert_eq!(
        s1.base_player_live.max_hitpoints, 140,
        "crossing 0 -> 1 boundary must invalidate snapshot_cache"
    );

    // Restore qty 1 -> 5 (crosses qty >= 5 gate back up).
    session.sync_pool_stock("test:GateAmmo", 5);
    let s5_again =
        session.get_or_build_snapshot(&catalog, &mob, "MelvorBase:Stab", None, false, &cfg);
    assert_eq!(
        s5_again.base_player_live.max_hitpoints, 200,
        "crossing 1 -> 5 qty gate must invalidate snapshot_cache"
    );
}

// =========================================================================
// Bug 3 [P1]: Slayer `stop_on_death: false` must NOT resurrect lost non-quantity
// equipment on the next task (neither default loadout nor per-enemy override)
// and must refresh mid-task `kill_sl_stats` after item loss.
// =========================================================================
#[test]
fn p1_slayer_stop_on_death_false_does_not_resurrect_lost_gear_or_keep_stale_kill_stats() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);
    // Single equipment slot so losing gear on death deterministically removes CursedSlayerCrown.
    catalog.equipment_slots.clear();
    catalog.equipment_slots.insert(
        "MelvorBase:Head".into(),
        EquipmentSlot {
            id: "MelvorBase:Head".into(),
            display_name: "Head".into(),
            fits_type: "MelvorBase:CombatEquipment".into(),
            unlock_requirements: vec![],
        },
    );

    // Wearing CursedSlayerCrown amplifies damage taken by +20000% (guarantees death on Fight 1)
    // and grants +100 flat Slayer Coins & +100% Slayer XP per kill.
    // Once lost on Death 1, the player easily survives and kills every subsequent enemy.
    let crown_bonuses = ModifierBundle {
        global: vec![],
        component: vec![
            comp_mod("MelvorBase:Character", "PercentDamageTaken", 200.0),
            comp_mod("MelvorBase:SlayerTasks", "FlatRewardCurrency", 100.0),
            comp_mod("MelvorBase:Experience", "PercentXPGained", 1.0),
        ],
        combat_effect: vec![],
    };
    catalog.items.insert(
        "test:CursedSlayerCrown".into(),
        equip_item(
            "test:CursedSlayerCrown",
            100,
            "MelvorBase:Head",
            None,
            Some(crown_bonuses),
            None,
        ),
    );

    // Weak enemy hits before unarmed player (1500 ms vs 3000 ms): ~5 dmg without crown (player
    // survives easily with 500 HP and 1-shots it), ~1000 dmg with crown -> instant death & item loss.
    catalog.enemies.insert(
        "test:SlayerMob".into(),
        enemy("test:SlayerMob", 1, 99, 1, 0.0, 1500.0),
    );
    catalog.combat_areas.insert(
        "test:SlayerArea".into(),
        combat_area("test:SlayerArea", vec!["test:SlayerMob"], 0),
    );
    let mut master = slayer_master("test:SlayerMaster", vec!["test:SlayerArea"], vec![]);
    master.base_task_length = 3;
    catalog
        .slayer_masters
        .insert("test:SlayerMaster".into(), master);

    let mut profile = combat_profile(50); // 500 HP, high accuracy/damage
    profile.set_skill_level("MelvorBase:Slayer", 1); // keep task length small (~3 kills) so chip damage never kills without crown
    let mut crown_loadout = SkillLoadout::default();
    crown_loadout
        .equipment
        .insert("MelvorBase:Head".into(), "test:CursedSlayerCrown".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), crown_loadout.clone());

    let cfg = CombatSimConfig {
        stop_on_death: false,
        ..CombatSimConfig::default()
    };

    // Baseline without the crown: measure exact Slayer XP & Coins for 2 tasks.
    let mut baseline_profile = combat_profile(50);
    baseline_profile.set_skill_level("MelvorBase:Slayer", 1);
    let bare_loadout = SkillLoadout::default();
    baseline_profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), bare_loadout.clone());
    let base_out = run_slayer_master_trial(
        &catalog,
        &baseline_profile,
        "test:SlayerMaster",
        SlayerStopCondition::Tasks(2),
        None,
        &cfg,
        &mut rng(21),
    );
    assert_eq!(base_out.deaths, 0);
    assert_eq!(base_out.tasks_completed, 2);
    assert!(base_out.total_kills >= 2);
    let base_coins_per_kill = base_out.slayer_coins_gross / base_out.total_kills;
    let base_xp_per_kill = base_out.slayer_xp_gained / (base_out.total_kills as f64);

    // Case A: Default combat loadout loses CursedSlayerCrown on Fight 1 of Task 1.
    let out = run_slayer_master_trial(
        &catalog,
        &profile,
        "test:SlayerMaster",
        SlayerStopCondition::Tasks(2),
        None,
        &cfg,
        &mut rng(21),
    );
    assert_eq!(out.tasks_completed, 2);
    assert_eq!(
        out.deaths, 1,
        "lost crown must NOT resurrect on Task 2 and cause a second death"
    );
    assert_eq!(
        out.items_lost_on_death.get("test:CursedSlayerCrown"),
        Some(&1),
        "crown must only be lost once across both tasks"
    );
    // Mid-task kill_sl_stats must have refreshed after losing the crown on Fight 1,
    // so NONE of the kills (even Task 1's kills!) receive the lost crown's +100 coins / +100% XP.
    assert_eq!(
        out.slayer_coins_gross,
        base_coins_per_kill * out.total_kills,
        "mid-task kill_sl_stats must drop lost crown's +100 FlatRewardCurrency"
    );
    assert!(
        (out.slayer_xp_gained - base_xp_per_kill * (out.total_kills as f64)).abs() < 1e-6,
        "mid-task kill_sl_stats must drop lost crown's +100% Slayer XP bonus (got {}, expected {})",
        out.slayer_xp_gained,
        base_xp_per_kill * (out.total_kills as f64)
    );

    // Case B: Per-enemy loadout override also must NOT resurrect lost crown on Task 2.
    let mut ov_profile = combat_profile(50);
    ov_profile.set_skill_level("MelvorBase:Slayer", 1);
    ov_profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), crown_loadout.clone());
    ov_profile
        .slayer_preferences
        .enemy_loadouts
        .insert("test:SlayerMob".into(), crown_loadout.clone());
    let ov_out = run_slayer_master_trial(
        &catalog,
        &ov_profile,
        "test:SlayerMaster",
        SlayerStopCondition::Tasks(2),
        None,
        &cfg,
        &mut rng(23),
    );
    assert_eq!(ov_out.tasks_completed, 2);
    assert_eq!(
        ov_out.deaths, 1,
        "per-enemy override must NOT resurrect lost crown on Task 2"
    );
    assert_eq!(
        ov_out.items_lost_on_death.get("test:CursedSlayerCrown"),
        Some(&1)
    );
    assert_eq!(
        ov_out.slayer_coins_gross,
        base_coins_per_kill * ov_out.total_kills
    );
}

// =========================================================================
// Bug 4 [P1]: Locked toolbelt potion slot & unmet `tb.requirements` must be
// enforced consistently in `stats.rs` and `combat/tick.rs` (no stats, no
// combat effects, no charge drain).
// =========================================================================
#[test]
fn p1_locked_toolbelt_potion_and_unmet_tb_requirements_enforced_in_stats_and_tick() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);

    catalog.shop_purchases.insert(
        "test:UnlockPotSlot".into(),
        shop_unlock("test:UnlockPotSlot", 10),
    );
    catalog.toolbelt_slots.insert(
        "test:CombatPotionSlot".into(),
        ToolbeltSlot {
            id: "test:CombatPotionSlot".into(),
            display_name: "Combat Potion Slot".into(),
            skill_id: Some("MelvorBase:Combat".into()),
            fits_type: "test:CombatPotion".into(),
            unlock_requirements: vec![req_shop("test:UnlockPotSlot")],
        },
    );
    catalog.toolbelt_slots.insert(
        "test:OpenUtilitySlot".into(),
        ToolbeltSlot {
            id: "test:OpenUtilitySlot".into(),
            display_name: "Open Utility Slot".into(),
            skill_id: Some("MelvorBase:Combat".into()),
            fits_type: "test:CombatUtility".into(),
            unlock_requirements: vec![],
        },
    );

    // Buff applied on WhenAttacked by the potion's combat effect
    let mut buff_def = empty_effect_def("test:PotionFuryBuff");
    buff_def.default_turns = Some(3);
    buff_def.modifiers = vec![comp_mod("MelvorBase:Combat", "FlatMaxHitpoints", 500.0)].into();
    catalog
        .turn_counting_effects
        .insert("test:PotionFuryBuff".into(), buff_def);

    let on_attack_trigger = TypedData {
        kind: "MelvorBase:EnemyKilled".into(),
        data: json!({}),
    };
    let on_attack_effect = json!({
        "Character": {"Component": "Player"},
        "Chance": 1.0,
        "Modifier": {
            "Trigger": {"Type": "MelvorBase:WhenAttacked", "Data": {"Type": "WhenHit"}},
            "AppliesTo": "Self",
            "Effect": {"Type": "MelvorBase:TurnCounting", "Data": {"Effect": "test:PotionFuryBuff"}}
        }
    });

    // Potion gated by locked slot (`test:CombatPotionSlot`)
    catalog.items.insert(
        "test:LockedSlotPotion".into(),
        item(
            "test:LockedSlotPotion",
            1,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "test:CombatPotion".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![comp_mod("MelvorBase:Combat", "FlatMaxHitpoints", 75.0)],
                        combat_effect: vec![on_attack_effect.clone()],
                    }),
                    can_equip_quantity: true,
                    consumes_on: vec![on_attack_trigger.clone()],
                }),
                ..Default::default()
            },
        ),
    );

    // Utility potion in an UNLOCKED slot, but gated by `tb.requirements` (Attack >= 50)
    catalog.items.insert(
        "test:ReqGatedToolbelt".into(),
        item(
            "test:ReqGatedToolbelt",
            1,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "test:CombatUtility".into(),
                    requirements: vec![req_level("MelvorBase:Attack", 50)],
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![comp_mod("MelvorBase:Combat", "FlatMaxHitpoints", 90.0)],
                        combat_effect: vec![on_attack_effect],
                    }),
                    can_equip_quantity: true,
                    consumes_on: vec![on_attack_trigger],
                }),
                ..Default::default()
            },
        ),
    );

    catalog.items.insert(
        "test:Sword".into(),
        make_melee_weapon("test:Sword", 1000.0, 50.0, 500.0),
    );
    catalog.enemies.insert(
        "test:Dummy".into(),
        enemy("test:Dummy", 10, 1, 1, 1.0, 3000.0),
    );

    // --- Subtest A: Locked toolbelt slot on `loadout.potion` ---
    let mut profile = combat_profile(10);
    profile
        .owned_pool
        .set_consumable_quantity("test:LockedSlotPotion", 20);
    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Sword".into());
    loadout.potion = Some(ConsumableSlotConfig {
        item_id: "test:LockedSlotPotion".into(),
        enabled: true,
        depletion_mode: DepletionMode::Deplete,
        quantity_override: Some(20),
    });
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), loadout.clone());

    let ctx = ModifierContext::for_combat();
    let agg_locked = aggregate_stats(&catalog, &profile, &loadout, &ctx);
    assert_eq!(
        agg_locked.component_value("MelvorBase:Combat", "FlatMaxHitpoints"),
        0.0,
        "locked potion slot must not grant stats"
    );

    let cfg = CombatSimConfig::default();
    let mut session = CombatSessionState::new(&catalog, &profile, &loadout, 100, &cfg);
    let snap_locked = session.get_or_build_snapshot(
        &catalog,
        &catalog.enemies["test:Dummy"],
        "MelvorBase:Stab",
        None,
        false,
        &cfg,
    );
    assert!(
        snap_locked.combat_effect_triggers.is_empty(),
        "locked potion slot must NOT register combat effect triggers"
    );
    let out_locked = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("test:Dummy".into()),
        CombatStopCondition::Kills(3),
        None,
        &cfg,
        &mut rng(31),
    );
    assert_eq!(
        out_locked
            .consumables_consumed
            .get("test:LockedSlotPotion")
            .copied()
            .unwrap_or(0),
        0,
        "locked potion slot must NOT drain potion charges"
    );

    // Unlocking the slot enables stats, triggers, and charge drain.
    let mut unlocked_profile = profile.clone();
    unlocked_profile
        .shop_purchases
        .insert("test:UnlockPotSlot".into(), 1);
    let agg_unlocked = aggregate_stats(&catalog, &unlocked_profile, &loadout, &ctx);
    assert_eq!(
        agg_unlocked.component_value("MelvorBase:Combat", "FlatMaxHitpoints"),
        75.0
    );
    let mut unlocked_session =
        CombatSessionState::new(&catalog, &unlocked_profile, &loadout, 175, &cfg);
    let snap_unlocked = unlocked_session.get_or_build_snapshot(
        &catalog,
        &catalog.enemies["test:Dummy"],
        "MelvorBase:Stab",
        None,
        false,
        &cfg,
    );
    assert!(
        !snap_unlocked.combat_effect_triggers.is_empty(),
        "unlocked potion slot must register combat effect triggers"
    );
    let out_unlocked = simulate_combat_trial_with_config(
        &catalog,
        &unlocked_profile,
        &loadout,
        &CombatTarget::Enemy("test:Dummy".into()),
        CombatStopCondition::Kills(3),
        None,
        &cfg,
        &mut rng(31),
    );
    assert!(
        out_unlocked
            .consumables_consumed
            .get("test:LockedSlotPotion")
            .copied()
            .unwrap_or(0)
            > 0,
        "unlocked potion slot must drain charges as normal"
    );

    // --- Subtest B: Unlocked slot, UNMET `tb.requirements` across potion, toolbelt, extra ---
    let mut low_profile = combat_profile(10); // Attack 10 < 50
    low_profile
        .owned_pool
        .set_consumable_quantity("test:ReqGatedToolbelt", 20);

    // B1: via `loadout.potion`
    let mut pot_loadout = SkillLoadout::default();
    pot_loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Sword".into());
    pot_loadout.potion = Some(ConsumableSlotConfig {
        item_id: "test:ReqGatedToolbelt".into(),
        enabled: true,
        depletion_mode: DepletionMode::Deplete,
        quantity_override: Some(20),
    });
    assert_eq!(
        aggregate_stats(&catalog, &low_profile, &pot_loadout, &ctx)
            .component_value("MelvorBase:Combat", "FlatMaxHitpoints"),
        0.0,
        "unmet tb.requirements on loadout.potion must not grant stats"
    );
    let out_pot_req = simulate_combat_trial_with_config(
        &catalog,
        &low_profile,
        &pot_loadout,
        &CombatTarget::Enemy("test:Dummy".into()),
        CombatStopCondition::Kills(3),
        None,
        &cfg,
        &mut rng(37),
    );
    assert_eq!(
        out_pot_req
            .consumables_consumed
            .get("test:ReqGatedToolbelt")
            .copied()
            .unwrap_or(0),
        0,
        "unmet tb.requirements on loadout.potion must not drain charges"
    );

    // B2: via `loadout.toolbelt`
    let mut tb_loadout = SkillLoadout::default();
    tb_loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Sword".into());
    tb_loadout.toolbelt.insert(
        "test:OpenUtilitySlot".into(),
        "test:ReqGatedToolbelt".into(),
    );
    assert_eq!(
        aggregate_stats(&catalog, &low_profile, &tb_loadout, &ctx)
            .component_value("MelvorBase:Combat", "FlatMaxHitpoints"),
        0.0,
        "unmet tb.requirements on loadout.toolbelt must not grant stats"
    );
    let out_tb_req = simulate_combat_trial_with_config(
        &catalog,
        &low_profile,
        &tb_loadout,
        &CombatTarget::Enemy("test:Dummy".into()),
        CombatStopCondition::Kills(3),
        None,
        &cfg,
        &mut rng(41),
    );
    assert_eq!(
        out_tb_req
            .consumables_consumed
            .get("test:ReqGatedToolbelt")
            .copied()
            .unwrap_or(0),
        0,
        "unmet tb.requirements on loadout.toolbelt must not drain charges"
    );

    // B3: via `loadout.extra_consumables`
    let mut extra_loadout = SkillLoadout::default();
    extra_loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Sword".into());
    extra_loadout.extra_consumables.insert(
        "test:OpenUtilitySlot".into(),
        ConsumableSlotConfig {
            item_id: "test:ReqGatedToolbelt".into(),
            enabled: true,
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(20),
        },
    );
    assert_eq!(
        aggregate_stats(&catalog, &low_profile, &extra_loadout, &ctx)
            .component_value("MelvorBase:Combat", "FlatMaxHitpoints"),
        0.0,
        "unmet tb.requirements on loadout.extra_consumables must not grant stats"
    );
    let out_extra_req = simulate_combat_trial_with_config(
        &catalog,
        &low_profile,
        &extra_loadout,
        &CombatTarget::Enemy("test:Dummy".into()),
        CombatStopCondition::Kills(3),
        None,
        &cfg,
        &mut rng(43),
    );
    assert_eq!(
        out_extra_req
            .consumables_consumed
            .get("test:ReqGatedToolbelt")
            .copied()
            .unwrap_or(0),
        0,
        "unmet tb.requirements on loadout.extra_consumables must not drain charges"
    );

    // Meeting Attack 50 unlocks stats and charge drain!
    let mut high_profile = combat_profile(50);
    high_profile
        .owned_pool
        .set_consumable_quantity("test:ReqGatedToolbelt", 20);
    assert_eq!(
        aggregate_stats(&catalog, &high_profile, &pot_loadout, &ctx)
            .component_value("MelvorBase:Combat", "FlatMaxHitpoints"),
        90.0
    );
    let out_met = simulate_combat_trial_with_config(
        &catalog,
        &high_profile,
        &pot_loadout,
        &CombatTarget::Enemy("test:Dummy".into()),
        CombatStopCondition::Kills(3),
        None,
        &cfg,
        &mut rng(47),
    );
    assert!(
        out_met
            .consumables_consumed
            .get("test:ReqGatedToolbelt")
            .copied()
            .unwrap_or(0)
            > 0
    );
}

// =========================================================================
// Bug 5 [P1]: Agility obstacle fail depleting a required consumable must
// stop immediately with `StopReason::RequiredConsumableDepleted`.
// =========================================================================
#[test]
fn p1_agility_obstacle_fail_depleting_required_consumable_stops_immediately() {
    let mut catalog = GameCatalog::default();
    catalog.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    simple_agility_course(&mut catalog, "test:Course", "test:Obs1", "test:Tech1", 10.0);

    // Make obstacle guaranteed to fail (difficulty far above technique level, 0 damage).
    catalog
        .agility_obstacles
        .get_mut("test:Obs1")
        .unwrap()
        .difficulty = 100.0;
    // Course requires `test:AgiCharm` equipped in Agility toolbelt.
    catalog
        .agility_courses
        .get_mut("test:Course")
        .unwrap()
        .requirements = vec![Requirement {
        is_or: false,
        kind: RequirementKind::ToolbeltItemEquipped {
            skill_id: "MelvorBase:Agility".into(),
            item_id: "test:AgiCharm".into(),
            quantity: 1,
        },
    }];

    catalog.items.insert(
        "test:AgiCharm".into(),
        item(
            "test:AgiCharm",
            1,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:AgilityPotion".into(),
                    requirements: vec![],
                    bonuses: None,
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:AgilityObstacleAttempted".into(),
                        data: json!({}),
                    }],
                }),
                ..Default::default()
            },
        ),
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Agility", 10);
    profile.set_skill_level("MelvorBase:Hitpoints", 10);
    profile
        .owned_pool
        .set_consumable_quantity("test:AgiCharm", 1);

    let mut loadout = SkillLoadout::default();
    loadout.potion = Some(ConsumableSlotConfig {
        item_id: "test:AgiCharm".into(),
        enabled: true,
        depletion_mode: DepletionMode::Deplete,
        quantity_override: Some(1),
    });
    profile
        .skill_loadouts
        .insert("MelvorBase:Agility".into(), loadout.clone());

    let cfg = SkillSimConfig {
        stop_condition: StopCondition::DurationHours(10.0),
        ..SkillSimConfig::default()
    };
    let out = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &SkillActionTarget::Agility {
            course_id: "test:Course".into(),
            path_id: "test:Course_path".into(),
        },
        &cfg,
        &mut rng(53),
    );
    assert_eq!(
        out.stop_reason,
        StopReason::RequiredConsumableDepleted,
        "failing an obstacle while consuming the last required charm must stop immediately"
    );
    assert_eq!(out.failures, 1);
    assert_eq!(out.actions_completed, 0);
}

// =========================================================================
// Bug 6 [P1]: Hunting trap fail depleting a required consumable must stop
// immediately with `StopReason::RequiredConsumableDepleted`.
// =========================================================================
#[test]
fn p1_hunting_trap_fail_depleting_required_consumable_stops_immediately() {
    let mut catalog = GameCatalog::default();
    catalog.skills.insert(
        "MelvorBase:Hunting".into(),
        skill("MelvorBase:Hunting", "Hunting", false),
    );
    catalog.hunting_locations.insert(
        "test:Loc".into(),
        HuntingLocation {
            id: "test:Loc".into(),
            display_name: "Loc".into(),
            icon: String::new(),
            base_survey_interval: 1000.0,
            base_surveying_experience: 1.0,
            base_insights_chance: 0.0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.hunting_animals.insert(
        "test:ElusiveFox".into(),
        HuntingAnimal {
            id: "test:ElusiveFox".into(),
            display_name: "ElusiveFox".into(),
            icon: String::new(),
            location: "test:Loc".into(),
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
            base_trap_success_chance: 0.0, // Always fails trapping!
            products: vec![],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: true,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: "MelvorBase:Hunting".into(),
                    item_id: "test:HuntCharm".into(),
                    quantity: 1,
                },
            }],
            display_requirements: vec![],
        },
    );
    catalog.items.insert(
        "test:HuntCharm".into(),
        item(
            "test:HuntCharm",
            1,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:HuntingPotion".into(),
                    requirements: vec![],
                    bonuses: None,
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:GlobalActionPerformed".into(),
                        data: json!({"IsSubAction": false}),
                    }],
                }),
                ..Default::default()
            },
        ),
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hunting", 10);
    profile
        .owned_pool
        .set_consumable_quantity("test:HuntCharm", 1);

    let mut loadout = SkillLoadout::default();
    loadout.trapless_enabled = true;
    loadout.potion = Some(ConsumableSlotConfig {
        item_id: "test:HuntCharm".into(),
        enabled: true,
        depletion_mode: DepletionMode::Deplete,
        quantity_override: Some(1),
    });
    profile
        .skill_loadouts
        .insert("MelvorBase:Hunting".into(), loadout.clone());

    let cfg = SkillSimConfig {
        stop_condition: StopCondition::DurationHours(10.0),
        ..SkillSimConfig::default()
    };
    let out = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &SkillActionTarget::Hunting {
            animal_id: "test:ElusiveFox".into(),
        },
        &cfg,
        &mut rng(59),
    );
    assert_eq!(
        out.stop_reason,
        StopReason::RequiredConsumableDepleted,
        "failing a trap while consuming the last required charm must stop immediately"
    );
    assert_eq!(out.failures, 1);
    assert_eq!(out.actions_completed, 0);
}

// =========================================================================
// Bug 7 [P1]: Mining `check_output_bound` must account for `mining_stone_items`,
// `recipe.stone_item`, `mining_essence_items`, and `recipe.essence_item` so
// bank capacity is NOT prematurely disabled when free_slots == 2.
// =========================================================================
#[test]
fn p1_mining_output_bound_enforces_bank_capacity_for_stone_and_essence_drops() {
    let mut catalog = GameCatalog::default();
    catalog.skills.insert(
        "MelvorBase:Mining".into(),
        skill("MelvorBase:Mining", "Mining", false),
    );
    for id in [
        "test:CopperOre",
        "test:SharedStone",
        "test:RecipeStone",
        "test:SharedEssence",
        "test:RecipeEssence",
    ] {
        catalog
            .items
            .insert(id.into(), item(id, 1, ItemCapabilities::default()));
    }
    catalog.mining_stone_items = vec!["test:SharedStone".into()];
    catalog.mining_essence_items = vec!["test:SharedEssence".into()];

    catalog.mining_recipes.insert(
        "test:CopperRock".into(),
        MiningRecipe {
            id: "test:CopperRock".into(),
            display_name: "CopperRock".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "test:CopperOre".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: Some("test:RecipeStone".into()),
            essence_item: Some("test:RecipeEssence".into()),
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Guarantee stone + essence drops on every hit via a passive toolbelt charm.
    catalog.items.insert(
        "test:GeoCharm".into(),
        item(
            "test:GeoCharm",
            1,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "test:MiningCharm".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![
                            comp_mod("MelvorBase:MiningAction", "StoneItemChance", 1.0),
                            comp_mod("MelvorBase:MiningAction", "EssenceItemChance", 1.0),
                        ],
                        combat_effect: vec![],
                    }),
                    can_equip_quantity: false,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
        ),
    );

    // Fill 98 of the default 100 bank slots so exactly 2 free slots remain.
    // Previously `check_output_bound(2 + 0)` saw `free_slots (2) >= 2` and disabled capacity!
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Mining", 10);
    for i in 0..98 {
        profile
            .owned_pool
            .set_bank_quantity(format!("test:Filler{i}"), 1);
    }

    let mut loadout = SkillLoadout::default();
    loadout
        .toolbelt
        .insert("test:MiningCharm".into(), "test:GeoCharm".into());

    let cfg = SkillSimConfig {
        stop_condition: StopCondition::DurationHours(1.0),
        enforce_ingredient_stock: true,
        stop_on_bank_full: true,
        ..SkillSimConfig::default()
    };
    let out = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &SkillActionTarget::Mining {
            recipe_id: "test:CopperRock".into(),
        },
        &cfg,
        &mut rng(61),
    );
    assert_eq!(
        out.stop_reason,
        StopReason::BankFull,
        "mining with 2 free bank slots and 5 possible distinct outputs (ore + stones + essences) must enforce BankFull"
    );
}
