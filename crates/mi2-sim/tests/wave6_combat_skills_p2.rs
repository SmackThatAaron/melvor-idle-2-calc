#![allow(clippy::field_reassign_with_default)]

//! Wave 6 targeted regression tests for all 7 Wave 5 P2 fixes across combat, stats, and skills.

#[path = "support/cov_fixtures.rs"]
mod cov_fixtures;

use std::collections::BTreeMap;

use cov_fixtures::{
    add_combat_foundation, add_rank, combat_area, comp_mod, easy_cat, enemy, equip_item, item,
    req_level, simple_agility_course, skill, slayer_master,
};
use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    CombatEffectDef, CombatPassive, CombatStatsBlock, CurrencyQty, EquipmentCapability,
    FoodCapability, GameCatalog, Item, ItemCapabilities, MasteryGuildTask, ModifierBundle, Prayer,
    PrayerSlot, ThievingRecipe, ToolbeltCapability, ToolbeltSlot, TypedData, WeaponCapability,
    WeightedItemDrop,
};
use mi2_sim::combat::tick::{CombatSessionState, run_enemy_encounter};
use mi2_sim::combat::{
    CombatSimConfig, CombatStopCondition, CombatTarget, simulate_combat_trial_with_config,
};
use mi2_sim::mastery::{MasteryRushRequest, MasteryTaskStatus, plan_mastery_rush};
use mi2_sim::runner::SimJobToken;
use mi2_sim::skills::thieving::evaluate_thieving_analytical;
use mi2_sim::skills::{SkillActionTarget, SkillSimConfig, StopCondition, simulate_skill_trial};
use mi2_sim::stats::{BankCapacity, ModifierContext, aggregate_stats};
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

fn make_ranged_weapon(id: &str, interval_ms: f64) -> Item {
    let mut stats = CombatStatsBlock::default();
    stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), interval_ms);
    stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".into(), 50.0);
    stats
        .stats
        .insert("MelvorBase:RangedAttackBonus".into(), 500.0);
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
// P2 #1: `combat/tick.rs` — `immune_zero_dmg` stall exit must guard
// `!enemy_is_dying` so a final-proc player DoT killing an immune enemy in
// Step 1 on turn 30 is credited as a kill in Step 5 instead of exiting as
// `stalled_cannot_attack = true` (`kills = 0`).
// =========================================================================
#[test]
fn p2_1_immune_zero_dmg_does_not_stall_when_final_dot_proc_kills_on_turn_30() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);

    // Player AttackInterval = 1000 ms (60 ticks), Normal 1-hit attack resolves on the turn tick.
    // Turn 1 fires at fight tick 60, ..., Turn 30 fires at exact fight tick 30 * 60 = 1800 (30_000 ms)!
    // 1-proc player DoT applied AtStartOfFight (fight tick 0) deals lethal 500 dmg on exact tick 1800.
    let mut fatal_dot = empty_effect_def("test:Turn30FatalDot");
    fatal_dot.is_positive = false;
    fatal_dot.proc_count = Some(1);
    fatal_dot.proc_interval = Some(30_000.0);
    fatal_dot.max_stacks = Some(1);
    fatal_dot.default_stacks_to_add = Some(1);
    fatal_dot.damage_per_proc = Some(json!({
        "Character": "Source",
        "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 500 } }
    }));
    catalog
        .damage_over_time_effects
        .insert("test:Turn30FatalDot".into(), fatal_dot);

    // Enemy self-immunity buff applied on Enemy's first attack (at tick 30, BEFORE player's turn 1 at tick 60).
    let mut immune_buff = empty_effect_def("test:SelfImmune");
    immune_buff.is_positive = true;
    immune_buff.default_turns = Some(999);
    immune_buff.modifiers = vec![comp_mod("MelvorBase:Target", "ImmunityFrom", 1.0)].into();
    catalog
        .turn_counting_effects
        .insert("test:SelfImmune".into(), immune_buff);

    catalog.combat_passives.insert(
        "test:EnemyBecomesImmune".into(),
        CombatPassive {
            id: "test:EnemyBecomesImmune".into(),
            display_name: "Enemy Becomes Immune".into(),
            modifiers: ModifierBundle {
                global: vec![],
                component: vec![],
                combat_effect: vec![json!({
                    "Character": {"Component": "Enemy"},
                    "Chance": 1.0,
                    "Modifier": {
                        "Trigger": {"Type": "MelvorBase:OnAttack", "Data": {"Type": "OnFirstAttack"}},
                        "AppliesTo": "Self",
                        "Effect": {"Type": "MelvorBase:TurnCounting", "Data": {"Effect": "test:SelfImmune"}}
                    }
                })],
            },
        },
    );

    // Player helm applies the Turn-30 fatal DoT to Enemy AtStartOfFight (while Enemy is not yet immune).
    let helm_bonuses = ModifierBundle {
        global: vec![],
        component: vec![],
        combat_effect: vec![json!({
            "Character": {"Component": "Player"},
            "Chance": 1.0,
            "Modifier": {
                "Trigger": {"Type": "MelvorBase:AtStartOfFight", "Data": {}},
                "AppliesTo": "Target",
                "Effect": {"Type": "MelvorBase:DamageOverTime", "Data": {"Effect": "test:Turn30FatalDot"}}
            }
        })],
    };
    catalog.items.insert(
        "test:DotHelm".into(),
        equip_item(
            "test:DotHelm",
            10,
            "MelvorBase:Head",
            None,
            Some(helm_bonuses),
            None,
        ),
    );
    catalog.items.insert(
        "test:Sword".into(),
        make_melee_weapon("test:Sword", 1000.0, 20.0, 500.0),
    );

    let mut mob = enemy("test:ImmuneBoss", 10, 1, 1, 0.0, 500.0);
    mob.passives.push("test:EnemyBecomesImmune".into());
    catalog
        .enemies
        .insert("test:ImmuneBoss".into(), mob.clone());
    catalog.combat_areas.insert(
        "test:Arena".into(),
        combat_area("test:Arena", vec!["test:ImmuneBoss"], 0),
    );

    let profile = combat_profile(99);
    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Sword".into());
    loadout
        .equipment
        .insert("MelvorBase:Head".into(), "test:DotHelm".into());

    let cfg = CombatSimConfig::default();
    let mut session = CombatSessionState::new(&catalog, &profile, &loadout, 990, &cfg);
    let mut r = rng(42);
    let (sample, _snap) = run_enemy_encounter(
        &catalog,
        &mut session,
        &mob,
        Some("test:Arena"),
        false,
        false,
        &cfg,
        None,
        &mut r,
    );

    assert!(sample.survived, "player must survive the encounter");
    assert!(
        !sample.stalled_cannot_attack,
        "final-proc DoT killing an immune enemy on turn 30 must not exit as stalled_cannot_attack"
    );
    assert!(
        sample.elapsed_ticks >= 1800,
        "kill must happen on exact turn 30 (elapsed_ticks={}), not before enemy gained immunity",
        sample.elapsed_ticks
    );
    assert!(
        sample.total_damage_dealt_to_enemy >= 100,
        "enemy must die to the turn-30 DoT proc (got dmg={})",
        sample.total_damage_dealt_to_enemy
    );
}

// =========================================================================
// P2 #2: `combat/effects.rs` — `apply_effect` must skip already-expired DoTs
// (`procs_done >= proc_count`) during `tick_all_deferred()` ->
// `process_effect_events()` (e.g. via `FoodEaten`) before `purge_expired_dots()`.
// =========================================================================
#[test]
fn p2_2_apply_effect_skips_expired_dot_on_food_eaten_before_purge() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);

    // 1-proc DoT (`max_stacks = 1`) dealing 80 fixed damage after 1000 ms (60 ticks).
    // On a 100-HP player (threshold 25), 80 dmg drops HP to 20 -> triggers Auto-Eat ->
    // emits `FoodEaten` -> item trigger re-applies the SAME DoT ID onto Player BEFORE
    // `purge_expired_dots()` runs!
    let mut dot = empty_effect_def("test:RecoilDot");
    dot.is_positive = false;
    dot.proc_count = Some(1);
    dot.proc_interval = Some(1000.0);
    dot.max_stacks = Some(1);
    dot.default_stacks_to_add = Some(1);
    dot.damage_per_proc = Some(json!({
        "Character": "Source",
        "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 80 } }
    }));
    catalog
        .damage_over_time_effects
        .insert("test:RecoilDot".into(), dot);

    // Food heals 80 HP so each Auto-Eat restores player from 20 -> 100 HP.
    catalog.items.insert(
        "test:HeartyPie".into(),
        item(
            "test:HeartyPie",
            1,
            ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 80,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
        ),
    );

    // Player helm:
    // 1) AtStartOfFight: applies `test:RecoilDot` to Self (1 proc at 1000 ms).
    // 2) FoodEaten: re-applies `test:RecoilDot` to Self during Step 1 before purge!
    // Without the fix, FoodEaten matches the expired `test:RecoilDot` (`procs_done == 1 >= 1`)
    // and fails to reapply (since `stacks == max_stacks == 1`), so only 1 Auto-Eat ever fires.
    // With the fix, FoodEaten creates a fresh `test:RecoilDot`, chaining Auto-Eat every 1000 ms!
    let helm_bonuses = ModifierBundle {
        global: vec![],
        component: vec![],
        combat_effect: vec![
            json!({
                "Character": {"Component": "Player"},
                "Chance": 1.0,
                "Modifier": {
                    "Trigger": {"Type": "MelvorBase:AtStartOfFight", "Data": {}},
                    "AppliesTo": "Self",
                    "Effect": {"Type": "MelvorBase:DamageOverTime", "Data": {"Effect": "test:RecoilDot"}}
                }
            }),
            json!({
                "Character": {"Component": "Player"},
                "Chance": 1.0,
                "Modifier": {
                    "Trigger": {"Type": "MelvorBase:FoodEaten", "Data": {}},
                    "AppliesTo": "Self",
                    "Effect": {"Type": "MelvorBase:DamageOverTime", "Data": {"Effect": "test:RecoilDot"}}
                }
            }),
        ],
    };
    catalog.items.insert(
        "test:ChainHelm".into(),
        equip_item(
            "test:ChainHelm",
            10,
            "MelvorBase:Head",
            None,
            Some(helm_bonuses),
            None,
        ),
    );
    // Slow sword kills a 50-HP enemy after ~4000 ms, giving multiple 1000 ms DoT cycles.
    catalog.items.insert(
        "test:SlowSword".into(),
        make_melee_weapon("test:SlowSword", 4500.0, 200.0, 500.0),
    );

    let mob = enemy("test:PunchingBag", 5, 1, 1, 0.0, 60_000.0);
    catalog
        .enemies
        .insert("test:PunchingBag".into(), mob.clone());
    catalog.combat_areas.insert(
        "test:Arena".into(),
        combat_area("test:Arena", vec!["test:PunchingBag"], 0),
    );

    let profile = combat_profile(10); // 100 HP (threshold = 25)
    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:SlowSword".into());
    loadout
        .equipment
        .insert("MelvorBase:Head".into(), "test:ChainHelm".into());
    loadout.food = Some(ConsumableSlotConfig {
        item_id: "test:HeartyPie".into(),
        enabled: true,
        depletion_mode: DepletionMode::Infinite,
        quantity_override: None,
    });

    let cfg = CombatSimConfig::default();
    let mut session = CombatSessionState::new(&catalog, &profile, &loadout, 100, &cfg);
    let mut r = rng(7);
    let (sample, _snap) = run_enemy_encounter(
        &catalog,
        &mut session,
        &mob,
        Some("test:Arena"),
        false,
        false,
        &cfg,
        None,
        &mut r,
    );

    assert!(sample.survived);
    assert!(
        session.auto_eat.total_triggers >= 3,
        "FoodEaten must create a fresh DoT instead of matching the expired DoT awaiting purge (triggers={})",
        session.auto_eat.total_triggers
    );
}

// =========================================================================
// P2 #3: `combat/guild.rs` — `CharacterHasArmour` & `CharacterHasWard`
// require `> 0` when both Min and Max are omitted (still matching explicit
// `Max: 0`), and `FightingSlayerTask` honors optional `Data.PlayerStyle`.
// =========================================================================
#[test]
fn p2_3_guild_ward_armour_and_slayer_player_style_conditions() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);

    let add_guild_kill_task = |cat: &mut GameCatalog, id: &str, cond: serde_json::Value| {
        cat.mastery_guild_tasks.insert(
            id.into(),
            MasteryGuildTask {
                id: id.into(),
                skill_id: Some("MelvorBase:Attack".into()),
                category: "easy".into(),
                custom_description: None,
                goal: Some(json!({
                    "Type": "MelvorBase:CombatKillEnemy",
                    "Data": {
                        "Conditions": [cond]
                    }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
    };

    // 1. CharacterHasArmour with MinArmour/MaxArmour omitted -> requires base_armour > 0.
    add_guild_kill_task(
        &mut catalog,
        "task:HasArmourAny",
        json!({
            "Type": "MelvorBase:CharacterHasArmour",
            "Data": { "Component": { "Component": "Player" } }
        }),
    );
    // 2. CharacterHasWard with MinWard/MaxWard omitted -> requires base_max_ward > 0.
    add_guild_kill_task(
        &mut catalog,
        "task:HasWardAny",
        json!({
            "Type": "MelvorBase:CharacterHasWard",
            "Data": { "Component": { "Component": "Player" } }
        }),
    );
    // 3. CharacterHasWard with explicit MaxWard: 0 -> matches base_max_ward == 0.
    add_guild_kill_task(
        &mut catalog,
        "task:ZeroWardExplicit",
        json!({
            "Type": "MelvorBase:CharacterHasWard",
            "Data": { "Component": { "Component": "Player" }, "MaxWard": 0 }
        }),
    );
    // 4. FightingSlayerTask with PlayerStyle = Ranged -> rejects Melee even on Slayer task.
    add_guild_kill_task(
        &mut catalog,
        "task:SlayerRangedOnly",
        json!({
            "Type": "MelvorBase:FightingSlayerTask",
            "Data": { "PlayerStyle": "MelvorBase:Ranged" }
        }),
    );
    // 5. FightingSlayerTask with PlayerStyle omitted -> accepts any style on Slayer task.
    add_guild_kill_task(
        &mut catalog,
        "task:SlayerAnyStyle",
        json!({
            "Type": "MelvorBase:FightingSlayerTask",
            "Data": {}
        }),
    );

    // Gear giving nonzero Armour & Ward.
    let mut plate_stats = CombatStatsBlock::default();
    plate_stats.stats.insert("MelvorBase:Armour".into(), 25.0);
    plate_stats
        .stats
        .insert("MelvorBase:MaximumWard".into(), 40.0);
    catalog.items.insert(
        "test:WardPlateHelm".into(),
        item(
            "test:WardPlateHelm",
            10,
            ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:CombatEquipment".into(),
                    occupies_slots: vec!["MelvorBase:Head".into()],
                    requirements: vec![],
                    stats: plate_stats,
                    bonuses: None,
                    can_equip_quantity: false,
                    attacks: vec![],
                    ammo_type: None,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    catalog.items.insert(
        "test:Sword".into(),
        make_melee_weapon("test:Sword", 1000.0, 50.0, 500.0),
    );
    catalog
        .items
        .insert("test:Bow".into(), make_ranged_weapon("test:Bow", 1000.0));

    let mob = enemy("test:Slime", 1, 1, 1, 0.0, 3000.0);
    catalog.enemies.insert("test:Slime".into(), mob);
    catalog.combat_areas.insert(
        "test:Area".into(),
        combat_area("test:Area", vec!["test:Slime"], 0),
    );
    catalog.slayer_masters.insert(
        "test:Master".into(),
        slayer_master("test:Master", vec!["test:Area"], vec![]),
    );

    let profile = combat_profile(50);
    let target = CombatTarget::Enemy("test:Slime".into());
    let mut cfg = CombatSimConfig::default();
    cfg.fighting_slayer_task = true;
    cfg.slayer_master_id = Some("test:Master".into());
    cfg.observe_all_combat_guilds = true;

    // Case A: Melee with 0 Armour and 0 Ward on a Slayer task.
    let mut melee_bare = SkillLoadout::default();
    melee_bare
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Sword".into());
    melee_bare.attack_stance = Some("MelvorBase:Stab".into());

    let out_a = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &melee_bare,
        &target,
        CombatStopCondition::Kills(1),
        None,
        &cfg,
        &mut rng(11),
    );
    assert_eq!(out_a.kills, 1);
    assert_eq!(
        out_a
            .mastery_increments
            .get("task:HasArmourAny")
            .copied()
            .unwrap_or(0),
        0,
        "omitted MinArmour/MaxArmour must require base_armour > 0"
    );
    assert_eq!(
        out_a
            .mastery_increments
            .get("task:HasWardAny")
            .copied()
            .unwrap_or(0),
        0,
        "omitted MinWard/MaxWard must require base_max_ward > 0"
    );
    assert_eq!(
        out_a
            .mastery_increments
            .get("task:ZeroWardExplicit")
            .copied()
            .unwrap_or(0),
        1,
        "explicit MaxWard: 0 must qualify when base_max_ward == 0"
    );
    assert_eq!(
        out_a
            .mastery_increments
            .get("task:SlayerRangedOnly")
            .copied()
            .unwrap_or(0),
        0,
        "FightingSlayerTask with PlayerStyle=Ranged must not qualify for Melee"
    );
    assert_eq!(
        out_a
            .mastery_increments
            .get("task:SlayerAnyStyle")
            .copied()
            .unwrap_or(0),
        1,
        "FightingSlayerTask without PlayerStyle must qualify for Melee"
    );

    // Case B: Ranged with nonzero Armour and Ward on a Slayer task.
    let mut ranged_armoured = SkillLoadout::default();
    ranged_armoured
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Bow".into());
    ranged_armoured
        .equipment
        .insert("MelvorBase:Head".into(), "test:WardPlateHelm".into());
    ranged_armoured.attack_stance = Some("MelvorBase:Accurate".into());

    let out_b = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &ranged_armoured,
        &target,
        CombatStopCondition::Kills(1),
        None,
        &cfg,
        &mut rng(12),
    );
    assert_eq!(out_b.kills, 1);
    assert_eq!(
        out_b
            .mastery_increments
            .get("task:HasArmourAny")
            .copied()
            .unwrap_or(0),
        1
    );
    assert_eq!(
        out_b
            .mastery_increments
            .get("task:HasWardAny")
            .copied()
            .unwrap_or(0),
        1
    );
    assert_eq!(
        out_b
            .mastery_increments
            .get("task:ZeroWardExplicit")
            .copied()
            .unwrap_or(0),
        0
    );
    assert_eq!(
        out_b
            .mastery_increments
            .get("task:SlayerRangedOnly")
            .copied()
            .unwrap_or(0),
        1
    );
    assert_eq!(
        out_b
            .mastery_increments
            .get("task:SlayerAnyStyle")
            .copied()
            .unwrap_or(0),
        1
    );
}

// =========================================================================
// P2 #4: `stats.rs` — `BankCapacity::accepts_after` must diff `overrides`
// against live effective quantities (`changed` overlaid on `original`),
// not stale `original`, so it stays accurate after `credit` / `consume`.
// =========================================================================
#[test]
fn p2_4_bank_capacity_accepts_after_diffs_against_changed_state() {
    let catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    // Fill 99 of the default 100 bank slots -> 1 free slot initially.
    for i in 0..99 {
        profile
            .owned_pool
            .bank_quantities
            .insert(format!("test:Init{i}"), 1);
    }

    let mut cap = BankCapacity::new(&catalog, &profile);
    assert_eq!(cap.free_slots(), 1);

    // 1. Consume an original stack (`test:Init0`: 1 -> 0): `used` drops 99 -> 98 (2 free slots).
    cap.consume("test:Init0", 1);
    assert_eq!(cap.free_slots(), 2);

    // Credit two new stacks -> bank is now completely FULL (`used == 100`, `free_slots == 0`).
    assert!(cap.credit("test:NewA", 5));
    assert!(cap.credit("test:NewB", 5));
    assert_eq!(cap.free_slots(), 0);

    let empty = BTreeMap::new();
    // `test:NewA` is currently in `changed` with qty 5 (not in `original`): must be accepted!
    assert!(
        cap.accepts_after("test:NewA", &empty),
        "credited stack present in `changed` must be accepted even when bank is full"
    );
    // `test:Init0` was consumed to 0 in `changed` (still 1 in `original`): must NOT be accepted!
    assert!(
        !cap.accepts_after("test:Init0", &empty),
        "consumed stack (0 in `changed`, 1 in `original`) must not be treated as existing when bank is full"
    );

    // 2. Now consume `test:NewB` -> `used == 99` (1 free slot).
    // Pass overrides `{ "test:Init0": 0, "test:Extra": 1 }`:
    // `test:Init0` is ALREADY 0 in `changed`, so setting it to 0 must NOT double-free a slot!
    // Effective used = 99 + 0 (Init0 unchanged) + 1 (Extra new) = 100 -> `BrandNew` must be rejected!
    cap.consume("test:NewB", 5);
    assert_eq!(cap.free_slots(), 1);
    let overrides = BTreeMap::from([("test:Init0".into(), 0), ("test:Extra".into(), 1)]);
    assert!(
        !cap.accepts_after("test:BrandNew", &overrides),
        "override setting an already-consumed stack to 0 must not double-decrement `used`"
    );

    // 3. Conversely, if `test:NewA` is already credited (qty 5 in `changed`, 0 in `original`),
    // an override `{ "test:NewA": 10 }` must NOT double-increment `used`!
    // Effective used = 99 + 0 = 99 < 100 -> `BrandNew` must be accepted!
    let overrides_existing = BTreeMap::from([("test:NewA".into(), 10)]);
    assert!(
        cap.accepts_after("test:BrandNew", &overrides_existing),
        "override updating an already-credited stack must not double-increment `used`"
    );
}

// =========================================================================
// P2 #5: `skills/thieving.rs` — `evaluate_thieving_analytical` must strip
// 0-stock bare toolbelt consumables before syncing `synced_profile` for
// same-area peer `access_requirements`.
// =========================================================================
#[test]
fn p2_5_thieving_analytical_strips_zero_stock_bare_toolbelt_for_peer_access() {
    let mut catalog = GameCatalog::default();
    catalog.skills.insert(
        "MelvorBase:Thieving".into(),
        skill("MelvorBase:Thieving", "Thieving", false),
    );
    catalog.toolbelt_slots.insert(
        "test:CharmSlot".into(),
        ToolbeltSlot {
            id: "test:CharmSlot".into(),
            display_name: "Charm Slot".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            fits_type: "MelvorBase:SkillToolbelt".into(),
            unlock_requirements: vec![],
        },
    );
    catalog.equipment_slots.insert(
        "MelvorBase:Head".into(),
        mi2_data::EquipmentSlot {
            id: "MelvorBase:Head".into(),
            display_name: "Head".into(),
            fits_type: "MelvorBase:CombatEquipment".into(),
            unlock_requirements: vec![],
        },
    );

    // Consumable toolbelt item required by peer's `access_requirements`.
    catalog.items.insert(
        "test:KeyCharm".into(),
        item(
            "test:KeyCharm",
            1,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "test:CharmSlot".into(),
                    requirements: vec![],
                    bonuses: None,
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:ThievingAction".into(),
                        data: json!({}),
                    }],
                }),
                ..Default::default()
            },
        ),
    );
    // Permanent helm granting 100% SameAreaPickpocketChance.
    catalog.items.insert(
        "test:PickpocketCrown".into(),
        equip_item(
            "test:PickpocketCrown",
            10,
            "MelvorBase:Head",
            None,
            Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod(
                    "MelvorBase:ThievingAction",
                    "SameAreaPickpocketChance",
                    1.0,
                )],
                combat_effect: vec![],
            }),
            None,
        ),
    );
    catalog.items.insert(
        "test:MainCoin".into(),
        item("test:MainCoin", 10, ItemCapabilities::default()),
    );
    catalog.items.insert(
        "test:PeerGem".into(),
        item("test:PeerGem", 1000, ItemCapabilities::default()),
    );

    let main_recipe = ThievingRecipe {
        id: "test:MainTarget".into(),
        display_name: "Main Target".into(),
        icon: String::new(),
        category: "test:Market".into(),
        recipe_type: None,
        base_experience: 10.0,
        base_interval: 2000.0,
        stages: 1,
        damage: 0,
        perception: 0.0,
        base_currency_loot_chance: 0.0,
        currency_reward: None,
        base_common_loot_chance: 1.0,
        common_drop_table: vec![WeightedItemDrop {
            item_id: "test:MainCoin".into(),
            min_quantity: 1,
            max_quantity: 1,
            weight: 1.0,
        }],
        base_rare_loot_chance: 0.0,
        rare_drop_table: vec![],
        completion_drop_table: vec![],
        heist_bonuses: vec![],
        requirements: vec![],
        access_requirements: vec![],
        display_requirements: vec![],
    };
    let peer_recipe = ThievingRecipe {
        id: "test:PeerTarget".into(),
        display_name: "Peer Target".into(),
        icon: String::new(),
        category: "test:Market".into(),
        recipe_type: None,
        base_experience: 10.0,
        base_interval: 2000.0,
        stages: 1,
        damage: 0,
        perception: 0.0,
        base_currency_loot_chance: 0.0,
        currency_reward: None,
        base_common_loot_chance: 1.0,
        common_drop_table: vec![WeightedItemDrop {
            item_id: "test:PeerGem".into(),
            min_quantity: 1,
            max_quantity: 1,
            weight: 1.0,
        }],
        base_rare_loot_chance: 0.0,
        rare_drop_table: vec![],
        completion_drop_table: vec![],
        heist_bonuses: vec![],
        requirements: vec![],
        access_requirements: vec![Requirement {
            is_or: false,
            kind: RequirementKind::ToolbeltItemEquipped {
                skill_id: "MelvorBase:Thieving".into(),
                item_id: "test:KeyCharm".into(),
                quantity: 1,
            },
        }],
        display_requirements: vec![],
    };
    catalog
        .thieving_recipes
        .insert(main_recipe.id.clone(), main_recipe.clone());
    catalog
        .thieving_recipes
        .insert(peer_recipe.id.clone(), peer_recipe);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Thieving", 50);

    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:Head".into(), "test:PickpocketCrown".into());
    // Bare toolbelt consumable with ZERO stock in `profile.owned_pool`!
    loadout
        .toolbelt
        .insert("test:CharmSlot".into(), "test:KeyCharm".into());

    let zero_stock = evaluate_thieving_analytical(&catalog, &profile, &loadout, &main_recipe);
    assert!(
        !zero_stock.drops.iter().any(|d| d.item_id == "test:PeerGem"),
        "0-stock bare toolbelt consumable must be stripped before checking same-area peer access_requirements"
    );

    // Positive control: with stock == 1, the peer IS unlocked and `test:PeerGem` appears.
    profile
        .owned_pool
        .bank_quantities
        .insert("test:KeyCharm".into(), 1);
    let with_stock = evaluate_thieving_analytical(&catalog, &profile, &loadout, &main_recipe);
    assert!(
        with_stock.drops.iter().any(|d| d.item_id == "test:PeerGem"),
        "stocked toolbelt consumable should unlock same-area peer drops"
    );
}

// =========================================================================
// P2 #6: `skills/mod.rs` — With `stop_on_death == false` and a preserved
// undersized food stack causing death (`limited == true` in `AutoEatState`),
// `working_loadout.food` must remain enabled while `ae.food_remaining > 0`.
// =========================================================================
#[test]
fn p2_6_preserved_undersized_food_death_keeps_food_enabled_while_stock_remains() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);
    catalog.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    simple_agility_course(&mut catalog, "test:Course", "test:Obs", "test:Tech", 0.0);
    // High difficulty so every attempt almost always fails, and max_damage = 20 (<= safe_max_hit = 25).
    let obs = catalog.agility_obstacles.get_mut("test:Obs").unwrap();
    obs.difficulty = 999.0;
    obs.damage = 20.0;

    // 1-heal food with 100% food preservation AND a distinctive passive bonus (+50 FlatXPGained).
    // With max_hp = 100, threshold_hp = 25, heal = 1, qty = 1:
    // Taking <= 20 dmg drops HP into <= 25, Auto-Eat heals +1 (still <= 25 -> `limited_heal = true`)
    // and preserves the 1 food (`food_remaining` stays 1!). Subsequent hit kills player with
    // `limited = true` -> `outcome.food_exhausted = true` even though `ae.food_remaining == 1`!
    catalog.items.insert(
        "test:TinyEternalBerry".into(),
        item(
            "test:TinyEternalBerry",
            1,
            ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 1,
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![
                            comp_mod("MelvorBase:CombatFood", "FoodPreservationChance", 1.0),
                            comp_mod("MelvorBase:Experience", "FlatXPGained", 50.0),
                        ],
                        combat_effect: vec![],
                    }),
                    bonuses_component: None,
                }),
                ..Default::default()
            },
        ),
    );

    let mut profile = combat_profile(10); // 100 max HP
    profile.set_skill_level("MelvorBase:Agility", 10);
    profile
        .owned_pool
        .bank_quantities
        .insert("test:TinyEternalBerry".into(), 1);

    let mut loadout = SkillLoadout::default();
    loadout.food = Some(ConsumableSlotConfig {
        item_id: "test:TinyEternalBerry".into(),
        enabled: true,
        depletion_mode: DepletionMode::Deplete,
        quantity_override: Some(1),
    });

    let cfg = SkillSimConfig {
        stop_condition: StopCondition::DurationHours(0.5),
        stop_on_death: false,
        ..Default::default()
    };
    let target = SkillActionTarget::Agility {
        course_id: "test:Course".into(),
        path_id: "test:Course_path".into(),
    };
    let out = simulate_skill_trial(&catalog, &profile, &loadout, &target, &cfg, &mut rng(99));

    assert!(
        out.deaths >= 2,
        "expected multiple deaths to exercise continuing after limited-heal death (deaths={})",
        out.deaths
    );
    assert_eq!(
        out.food_consumed, 0,
        "100% preserved food stack must remain unconsumed"
    );
    assert!(
        out.final_stats
            .component_value("MelvorBase:Experience", "FlatXPGained")
            >= 50.0,
        "food passive bonus must remain active while preserved food stock > 0"
    );
    assert!(
        out.food_eaten > out.deaths,
        "Auto-Eat must keep triggering across lives after limited-heal death (eaten={}, deaths={})",
        out.food_eaten,
        out.deaths
    );
}

// =========================================================================
// P2 #7: `skills/agility.rs` — `max_damage` must return `0` when
// `obs.damage <= 0.0` (only flooring to `>= 1.0` when `obs.damage > 0.0`).
// =========================================================================
#[test]
fn p2_7_agility_zero_damage_obstacle_deals_zero_damage_on_fail() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);
    catalog.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    simple_agility_course(
        &mut catalog,
        "test:ZeroCourse",
        "test:ZeroObs",
        "test:Tech",
        0.0,
    );
    {
        let obs = catalog.agility_obstacles.get_mut("test:ZeroObs").unwrap();
        obs.difficulty = 999.0; // guarantees frequent failures
        obs.damage = 0.0;
    }

    let mut profile = combat_profile(10);
    profile.set_skill_level("MelvorBase:Agility", 10);
    let loadout = SkillLoadout::default();
    let cfg = SkillSimConfig {
        stop_condition: StopCondition::DurationHours(0.1),
        stop_on_death: false,
        ..Default::default()
    };

    let out_zero = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &SkillActionTarget::Agility {
            course_id: "test:ZeroCourse".into(),
            path_id: "test:ZeroCourse_path".into(),
        },
        &cfg,
        &mut rng(123),
    );
    assert!(
        out_zero.failures > 0,
        "high-difficulty obstacle must produce failures"
    );
    assert_eq!(
        out_zero.total_damage_taken, 0,
        "obs.damage == 0.0 obstacle must deal 0 damage on failure"
    );
    assert_eq!(out_zero.deaths, 0);

    // Positive control: `obs.damage > 0.0` (even fractional 0.5) still floors to >= 1 damage.
    catalog
        .agility_obstacles
        .get_mut("test:ZeroObs")
        .unwrap()
        .damage = 0.5;
    let out_pos = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &SkillActionTarget::Agility {
            course_id: "test:ZeroCourse".into(),
            path_id: "test:ZeroCourse_path".into(),
        },
        &cfg,
        &mut rng(123),
    );
    assert!(out_pos.failures > 0);
    assert_eq!(
        out_pos.total_damage_taken, out_pos.failures,
        "obs.damage == 0.5 (> 0.0) must still floor to 1 damage per failure"
    );
}

// =========================================================================
// Sibling Parity P1 #1: `combat/tick.rs:9262` — Guard `ae_out.food_exhausted`
// deactivation of `session.mask.food_active` with `!snap.auto_eat_cfg.infinite_food`
// and `session.auto_eat.food_remaining == 0` so preserved undersized stacks and
// infinite zero-healing food never lose their passive bonuses.
// =========================================================================
#[test]
fn sibling_p1_1_combat_food_active_preserved_on_limited_heal_and_infinite_zero_heal() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);

    // 1-heal finite food with 100% preservation and +50 FlatMaxHitpoints passive.
    catalog.items.insert(
        "test:TinyEternalPie".into(),
        item(
            "test:TinyEternalPie",
            1,
            ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 1,
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![
                            comp_mod("MelvorBase:CombatFood", "FoodPreservationChance", 1.0),
                            comp_mod("MelvorBase:Character", "FlatMaxHitpoints", 50.0),
                        ],
                        combat_effect: vec![],
                    }),
                    bonuses_component: None,
                }),
                ..Default::default()
            },
        ),
    );
    // Zero-healing infinite food with +50 FlatMaxHitpoints passive.
    catalog.items.insert(
        "test:PassiveSpice".into(),
        item(
            "test:PassiveSpice",
            1,
            ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 0,
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![comp_mod("MelvorBase:Character", "FlatMaxHitpoints", 50.0)],
                        combat_effect: vec![],
                    }),
                    bonuses_component: None,
                }),
                ..Default::default()
            },
        ),
    );

    // Fixed 15-damage DoT every 500 ms applied AtStartOfFight to Player (so damage is
    // strictly deterministic, <= safe_max_hit = 37.5 on 150 HP, and kills player quickly).
    let mut dot = empty_effect_def("test:ChipDot");
    dot.is_positive = false;
    dot.proc_count = Some(20);
    dot.proc_interval = Some(500.0);
    dot.max_stacks = Some(1);
    dot.default_stacks_to_add = Some(1);
    dot.damage_per_proc = Some(json!({
        "Character": "Source",
        "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 15 } }
    }));
    catalog
        .damage_over_time_effects
        .insert("test:ChipDot".into(), dot);

    catalog.combat_passives.insert(
        "test:ChipAura".into(),
        CombatPassive {
            id: "test:ChipAura".into(),
            display_name: "Chip Aura".into(),
            modifiers: ModifierBundle {
                global: vec![],
                component: vec![],
                combat_effect: vec![json!({
                    "Character": {"Component": "Enemy"},
                    "Chance": 1.0,
                    "Modifier": {
                        "Trigger": {"Type": "MelvorBase:AtStartOfFight", "Data": {}},
                        "AppliesTo": "Target",
                        "Effect": {"Type": "MelvorBase:DamageOverTime", "Data": {"Effect": "test:ChipDot"}}
                    }
                })],
            },
        },
    );

    let mut mob = enemy("test:Chipper", 500, 1, 1, 0.0, 60_000.0);
    mob.passives.push("test:ChipAura".into());
    catalog.enemies.insert("test:Chipper".into(), mob.clone());
    catalog.combat_areas.insert(
        "test:Arena".into(),
        combat_area("test:Arena", vec!["test:Chipper"], 0),
    );

    let mut profile = combat_profile(10); // base 100 HP (+50 from food = 150 HP)
    profile
        .owned_pool
        .bank_quantities
        .insert("test:TinyEternalPie".into(), 1);

    // Case A: Finite preserved undersized food stack (qty 1, heal 1, 100% preserve).
    let mut loadout_a = SkillLoadout::default();
    loadout_a.food = Some(ConsumableSlotConfig {
        item_id: "test:TinyEternalPie".into(),
        enabled: true,
        depletion_mode: DepletionMode::Deplete,
        quantity_override: Some(1),
    });
    let cfg = CombatSimConfig::default();
    let mut session_a = CombatSessionState::new(&catalog, &profile, &loadout_a, 150, &cfg);
    let mut r = rng(101);
    let (sample_a1, snap_a1) = run_enemy_encounter(
        &catalog,
        &mut session_a,
        &mob,
        Some("test:Arena"),
        false,
        false,
        &cfg,
        None,
        &mut r,
    );
    assert!(!sample_a1.survived, "expected limited-heal death");
    assert_eq!(session_a.auto_eat.food_remaining, 1);
    assert!(
        session_a.mask.food_active,
        "preserved undersized food (food_remaining > 0) must keep session.mask.food_active true"
    );
    assert_eq!(snap_a1.base_player_live.max_hitpoints, 150);
    let triggers_after_first = session_a.auto_eat.total_triggers;
    assert!(triggers_after_first >= 1);

    // Second encounter must still have food active (+50 HP passive & Auto-Eat triggers again).
    let (sample_a2, snap_a2) = run_enemy_encounter(
        &catalog,
        &mut session_a,
        &mob,
        Some("test:Arena"),
        false,
        false,
        &cfg,
        None,
        &mut r,
    );
    assert!(!sample_a2.survived);
    assert!(session_a.mask.food_active);
    assert_eq!(snap_a2.base_player_live.max_hitpoints, 150);
    assert!(
        session_a.auto_eat.total_triggers > triggers_after_first,
        "Auto-Eat must keep triggering on subsequent lives"
    );

    // Case B: Infinite zero-healing food (`auto_eat_heal <= 0.0` sets `ae_out.food_exhausted = true`).
    let mut loadout_b = SkillLoadout::default();
    loadout_b.food = Some(ConsumableSlotConfig {
        item_id: "test:PassiveSpice".into(),
        enabled: true,
        depletion_mode: DepletionMode::Infinite,
        quantity_override: None,
    });
    let mut session_b = CombatSessionState::new(&catalog, &profile, &loadout_b, 150, &cfg);
    let (sample_b, snap_b) = run_enemy_encounter(
        &catalog,
        &mut session_b,
        &mob,
        Some("test:Arena"),
        false,
        false,
        &cfg,
        None,
        &mut r,
    );
    assert!(!sample_b.survived);
    assert!(
        session_b.mask.food_active,
        "infinite zero-healing food must never disable session.mask.food_active"
    );
    assert_eq!(
        snap_b.base_player_live.max_hitpoints, 150,
        "passive bonus from infinite zero-healing food must stay active"
    );
}

// =========================================================================
// Sibling Parity P1 #2: `combat/tick.rs:6876,7486,7573` — Death exits in
// `run_enemy_encounter_inner` must rebuild `snap` whenever `snapshot_dirty`
// is true even when `items_lost_on_death` is empty, so `current_hp` and
// exported `final_hp` use the post-death max HP.
// =========================================================================
#[test]
fn sibling_p1_2_combat_death_rebuilds_snapshot_hp_when_snapshot_dirty_without_item_loss() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);

    catalog.prayer_slots.insert(
        "test:PrayerSlot1".into(),
        PrayerSlot {
            id: "test:PrayerSlot1".into(),
            fits_type: "MelvorBase:CombatPrayer".into(),
            unlock_requirements: vec![],
        },
    );
    catalog.prayers.insert(
        "test:VitalityPrayer".into(),
        Prayer {
            id: "test:VitalityPrayer".into(),
            display_name: "Vitality Prayer".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:CombatPrayer".into(),
            bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod("MelvorBase:Character", "FlatMaxHitpoints", 50.0)],
                combat_effect: vec![],
            }),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 1,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:CharacterAttacked".into(),
                data: json!({ "Character": { "Component": "Enemy" } }),
            }),
            unlock_requirements: vec![],
        },
    );

    // Enemy one-shots a 150-HP player on its first attack (consuming the last prayer point
    // on EnemyAttack; `unbuffer_all_prayers_on_fight_end` then deactivates the prayer and
    // marks `snapshot_dirty = true` while `items_lost_on_death` stays empty since player
    // has no equipment equipped!).
    let mut killer = enemy("test:OneShotBoss", 500, 99, 99, 0.0, 1000.0);
    killer
        .stats
        .stats
        .insert("MelvorBase:MeleeStrengthBonus".into(), 500.0);
    killer
        .stats
        .stats
        .insert("MelvorBase:StabAttackBonus".into(), 5000.0);
    catalog
        .enemies
        .insert("test:OneShotBoss".into(), killer.clone());
    catalog.combat_areas.insert(
        "test:Arena".into(),
        combat_area("test:Arena", vec!["test:OneShotBoss"], 0),
    );

    let mut profile = combat_profile(10); // base 100 HP (+50 with prayer = 150 HP)
    profile
        .owned_pool
        .currencies
        .insert("MelvorBase:PrayerPoints".into(), 1);

    let mut loadout = SkillLoadout::default();
    loadout
        .prayers
        .insert("test:PrayerSlot1".into(), "test:VitalityPrayer".into());
    loadout.prayer_depletion_mode = DepletionMode::Deplete;

    let mut cfg = CombatSimConfig::default();
    cfg.stop_on_death = true;

    let out = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("test:OneShotBoss".into()),
        CombatStopCondition::Kills(1),
        None,
        &cfg,
        &mut rng(77),
    );
    assert_eq!(out.deaths, 1);
    assert!(
        out.items_lost_on_death.is_empty(),
        "test relies on death without item loss"
    );
    assert_eq!(
        out.final_hp,
        Some(100.0),
        "post-death final_hp must reflect rebuilt max HP (100) after prayer deactivation, not stale 150"
    );
}

// =========================================================================
// Sibling Parity P1 #3: `skills/consumables.rs` — Non-combat skill trials
// must enforce `toolbelt_potion_is_eligible` / `toolbelt_entry_is_eligible`
// so ineligible potions, extra_consumables, and bare toolbelt items neither
// grant stats nor consume charges / remain retained.
// =========================================================================
#[test]
fn sibling_p1_3_non_combat_toolbelt_enforces_item_and_slot_eligibility() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);
    catalog.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    simple_agility_course(&mut catalog, "test:Course", "test:Obs", "test:Tech", 0.0);
    catalog
        .agility_obstacles
        .get_mut("test:Obs")
        .unwrap()
        .damage = 0.0;

    catalog.toolbelt_slots.insert(
        "test:UnlockedSlot".into(),
        ToolbeltSlot {
            id: "test:UnlockedSlot".into(),
            display_name: "Unlocked Slot".into(),
            skill_id: Some("MelvorBase:Agility".into()),
            fits_type: "MelvorBase:SkillToolbelt".into(),
            unlock_requirements: vec![],
        },
    );
    catalog.toolbelt_slots.insert(
        "test:LockedSlot".into(),
        ToolbeltSlot {
            id: "test:LockedSlot".into(),
            display_name: "Locked Slot".into(),
            skill_id: Some("MelvorBase:Agility".into()),
            fits_type: "MelvorBase:LockedToolbelt".into(),
            unlock_requirements: vec![req_level("MelvorBase:Agility", 99)],
        },
    );

    let make_tb_consumable = |id: &str, fits_in_slot: &str, reqs: Vec<Requirement>| {
        item(
            id,
            1,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: fits_in_slot.into(),
                    requirements: reqs,
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![comp_mod("MelvorBase:Experience", "FlatXPGained", 50.0)],
                        combat_effect: vec![],
                    }),
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:AgilityCourseCompleted".into(),
                        data: json!({}),
                    }],
                }),
                ..Default::default()
            },
        )
    };

    catalog.items.insert(
        "test:EligibleTool".into(),
        make_tb_consumable("test:EligibleTool", "test:UnlockedSlot", vec![]),
    );

    catalog.items.insert(
        "test:LockedReqPotion".into(),
        make_tb_consumable(
            "test:LockedReqPotion",
            "test:UnlockedSlot",
            vec![req_level("MelvorBase:Agility", 99)],
        ),
    );
    catalog.items.insert(
        "test:LockedSlotExtra".into(),
        make_tb_consumable("test:LockedSlotExtra", "test:LockedSlot", vec![]),
    );
    catalog.items.insert(
        "test:LockedReqExtra".into(),
        make_tb_consumable(
            "test:LockedReqExtra",
            "test:UnlockedSlot",
            vec![req_level("MelvorBase:Agility", 99)],
        ),
    );
    catalog.items.insert(
        "test:LockedReqTool".into(),
        make_tb_consumable(
            "test:LockedReqTool",
            "test:UnlockedSlot",
            vec![req_level("MelvorBase:Agility", 99)],
        ),
    );
    catalog.items.insert(
        "test:UnknownSlotTool".into(),
        make_tb_consumable("test:UnknownSlotTool", "test:UnlockedSlot", vec![]),
    );

    let mut profile = combat_profile(10);
    profile.set_skill_level("MelvorBase:Agility", 10);
    for id in [
        "test:EligibleTool",
        "test:LockedReqPotion",
        "test:LockedSlotExtra",
        "test:LockedReqExtra",
        "test:LockedReqTool",
        "test:UnknownSlotTool",
    ] {
        profile.owned_pool.bank_quantities.insert(id.into(), 20);
    }

    let mut loadout = SkillLoadout::default();
    loadout.potion = Some(ConsumableSlotConfig {
        item_id: "test:LockedReqPotion".into(),
        enabled: true,
        depletion_mode: DepletionMode::Deplete,
        quantity_override: Some(20),
    });
    loadout.extra_consumables.insert(
        "test:ArbitraryKey".into(),
        ConsumableSlotConfig {
            item_id: "test:LockedSlotExtra".into(),
            enabled: true,
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(20),
        },
    );
    loadout.extra_consumables.insert(
        "test:UnlockedSlot".into(),
        ConsumableSlotConfig {
            item_id: "test:LockedReqExtra".into(),
            enabled: true,
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(20),
        },
    );
    loadout
        .toolbelt
        .insert("test:UnlockedSlot".into(), "test:LockedReqTool".into());
    loadout
        .toolbelt
        .insert("test:UnknownSlot".into(), "test:UnknownSlotTool".into());

    let target = SkillActionTarget::Agility {
        course_id: "test:Course".into(),
        path_id: "test:Course_path".into(),
    };
    let cfg = SkillSimConfig {
        stop_condition: StopCondition::Actions(5),
        enforce_ingredient_stock: true,
        ignore_unlock_requirements: false,
        ..Default::default()
    };
    let out = simulate_skill_trial(&catalog, &profile, &loadout, &target, &cfg, &mut rng(55));
    assert_eq!(out.actions_completed, 5);
    assert_eq!(
        out.final_stats
            .component_value("MelvorBase:Experience", "FlatXPGained"),
        0.0,
        "ineligible toolbelt/potion/extra items must grant 0 stats"
    );
    assert!(
        out.consumables_consumed.is_empty(),
        "ineligible toolbelt/potion/extra items must consume 0 charges (got {:?})",
        out.consumables_consumed
    );

    // Even with `ignore_unlock_requirements: true`, an unknown `slot_id` in `loadout.toolbelt`
    // grants 0 stats in `stats.rs` when `!catalog.toolbelt_slots.is_empty()`, so it must also
    // consume 0 charges.
    let mut unknown_only = SkillLoadout::default();
    unknown_only
        .toolbelt
        .insert("test:UnknownSlot".into(), "test:UnknownSlotTool".into());
    let cfg_ignore = SkillSimConfig {
        stop_condition: StopCondition::Actions(5),
        enforce_ingredient_stock: true,
        ignore_unlock_requirements: true,
        ..Default::default()
    };
    let out_ign = simulate_skill_trial(
        &catalog,
        &profile,
        &unknown_only,
        &target,
        &cfg_ignore,
        &mut rng(56),
    );
    assert_eq!(out_ign.actions_completed, 5);
    assert_eq!(
        out_ign
            .final_stats
            .component_value("MelvorBase:Experience", "FlatXPGained"),
        0.0
    );
    assert!(
        out_ign.consumables_consumed.is_empty(),
        "unknown slot_id in loadout.toolbelt must consume 0 charges even with ignore_unlock_requirements=true (got {:?})",
        out_ign.consumables_consumed
    );

    // Positive control: an eligible item in `test:UnlockedSlot` grants +50 FlatXPGained
    // AND consumes charges on `MelvorBase:AgilityCourseCompleted`.
    let mut eligible_only = SkillLoadout::default();
    eligible_only
        .toolbelt
        .insert("test:UnlockedSlot".into(), "test:EligibleTool".into());
    let out_pos = simulate_skill_trial(
        &catalog,
        &profile,
        &eligible_only,
        &target,
        &cfg,
        &mut rng(57),
    );
    assert_eq!(out_pos.actions_completed, 5);
    assert_eq!(
        out_pos
            .final_stats
            .component_value("MelvorBase:Experience", "FlatXPGained"),
        50.0
    );
    assert!(
        out_pos
            .consumables_consumed
            .get("test:EligibleTool")
            .copied()
            .unwrap_or(0)
            >= 5,
        "positive control: eligible toolbelt consumable must consume charges (got {:?})",
        out_pos.consumables_consumed
    );
}

// =========================================================================
// Sibling Parity P2 #4: `stats.rs` & `combat/tick.rs` — `toolbelt_entry_is_eligible`
// rejects unknown `slot_id`s for `loadout.toolbelt` (`allow_slot_fallback = false`)
// when `!catalog.toolbelt_slots.is_empty()`, while still allowing fallback resolution
// for `loadout.extra_consumables` (`allow_slot_fallback = true`).
// =========================================================================
#[test]
fn sibling_p2_4_toolbelt_entry_unknown_slot_rejected_for_toolbelt_allowed_for_extra() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);

    catalog.toolbelt_slots.insert(
        "test:CombatCharmSlot".into(),
        ToolbeltSlot {
            id: "test:CombatCharmSlot".into(),
            display_name: "Combat Charm Slot".into(),
            skill_id: Some("MelvorBase:Combat".into()),
            fits_type: "MelvorBase:CombatToolbelt".into(),
            unlock_requirements: vec![],
        },
    );
    catalog.items.insert(
        "test:CombatCharm".into(),
        item(
            "test:CombatCharm",
            1,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "test:CombatCharmSlot".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![comp_mod("MelvorBase:Character", "FlatMaxHitpoints", 25.0)],
                        combat_effect: vec![],
                    }),
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:CharacterAttacked".into(),
                        data: json!({}),
                    }],
                }),
                ..Default::default()
            },
        ),
    );
    catalog.items.insert(
        "test:Sword".into(),
        make_melee_weapon("test:Sword", 1000.0, 50.0, 500.0),
    );
    let mob = enemy("test:Slime", 1, 1, 1, 0.0, 3000.0);
    catalog.enemies.insert("test:Slime".into(), mob);
    catalog.combat_areas.insert(
        "test:Arena".into(),
        combat_area("test:Arena", vec!["test:Slime"], 0),
    );

    let mut profile = combat_profile(50);
    profile
        .owned_pool
        .bank_quantities
        .insert("test:CombatCharm".into(), 20);

    let target = CombatTarget::Enemy("test:Slime".into());
    let cfg = CombatSimConfig::default();

    // Case A: Placed in `loadout.toolbelt` under an unknown `slot_id` -> 0 stats AND 0 consumed.
    let mut tb_loadout = SkillLoadout::default();
    tb_loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Sword".into());
    tb_loadout
        .toolbelt
        .insert("test:UnknownSlot".into(), "test:CombatCharm".into());

    let tb_stats = aggregate_stats(
        &catalog,
        &profile,
        &tb_loadout,
        &ModifierContext {
            skill_id: Some("MelvorBase:Combat".into()),
            ..Default::default()
        },
    );
    assert_eq!(
        tb_stats.component_value("MelvorBase:Character", "FlatMaxHitpoints"),
        0.0
    );
    let out_tb = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &tb_loadout,
        &target,
        CombatStopCondition::Kills(3),
        None,
        &cfg,
        &mut rng(201),
    );
    assert_eq!(out_tb.kills, 3);
    assert_eq!(
        out_tb
            .consumables_consumed
            .get("test:CombatCharm")
            .copied()
            .unwrap_or(0),
        0,
        "unknown slot_id in loadout.toolbelt must not consume charges in combat"
    );

    // Case B: Placed in `loadout.extra_consumables` under an unknown `slot_id` -> fallback
    // resolves `test:CombatCharmSlot`, granting +25 FlatMaxHitpoints AND consuming charges!
    let mut extra_loadout = SkillLoadout::default();
    extra_loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Sword".into());
    extra_loadout.extra_consumables.insert(
        "test:UnknownSlot".into(),
        ConsumableSlotConfig {
            item_id: "test:CombatCharm".into(),
            enabled: true,
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(20),
        },
    );

    let extra_stats = aggregate_stats(
        &catalog,
        &profile,
        &extra_loadout,
        &ModifierContext {
            skill_id: Some("MelvorBase:Combat".into()),
            ..Default::default()
        },
    );
    assert_eq!(
        extra_stats.component_value("MelvorBase:Character", "FlatMaxHitpoints"),
        25.0
    );
    let out_extra = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &extra_loadout,
        &target,
        CombatStopCondition::Kills(3),
        None,
        &cfg,
        &mut rng(202),
    );
    assert_eq!(out_extra.kills, 3);
    assert!(
        out_extra
            .consumables_consumed
            .get("test:CombatCharm")
            .copied()
            .unwrap_or(0)
            >= 3,
        "extra_consumables with unknown key must fall back to fits_in_slot and consume charges"
    );
}

// =========================================================================
// Sibling Parity P2 #5: `mastery/matchup.rs` — `explain` uses `has_within`
// for `CharacterHasArmour` / `CharacterHasWard` (requiring > 0 when Min/Max
// omitted) and checks `FightingSlayerTask.PlayerStyle` when `check_player`.
// =========================================================================
#[test]
fn sibling_p2_5_mastery_matchup_armour_ward_and_slayer_player_style() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);
    catalog
        .mastery_guild_categories
        .insert("easy".into(), easy_cat());
    add_rank(&mut catalog, "MelvorBase:Attack", "r1", 1.0);

    catalog.items.insert(
        "test:Sword".into(),
        make_melee_weapon("test:Sword", 1000.0, 50.0, 500.0),
    );

    // Single available enemy has 0 armour and 0 ward.
    let mob = enemy("test:BareMob", 2, 1, 1, 0.0, 3000.0);
    catalog.enemies.insert("test:BareMob".into(), mob);
    catalog.combat_areas.insert(
        "test:Area".into(),
        combat_area("test:Area", vec!["test:BareMob"], 0),
    );
    catalog.slayer_masters.insert(
        "test:Master".into(),
        slayer_master("test:Master", vec!["test:Area"], vec![]),
    );

    let add_task = |cat: &mut GameCatalog, id: &str, cond: serde_json::Value| {
        cat.mastery_guild_tasks.insert(
            id.into(),
            MasteryGuildTask {
                id: id.into(),
                skill_id: Some("MelvorBase:Attack".into()),
                category: "easy".into(),
                custom_description: None,
                goal: Some(json!({
                    "Type": "MelvorBase:CombatKillEnemy",
                    "Data": { "Amount": 1, "Conditions": [cond] }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
    };

    // Omitted bounds require enemy armour/ward > 0 -> must report no matching opponent!
    add_task(
        &mut catalog,
        "task:EnemyHasArmour",
        json!({
            "Type": "MelvorBase:CharacterHasArmour",
            "Data": { "Component": { "Component": "Enemy" } }
        }),
    );
    add_task(
        &mut catalog,
        "task:EnemyHasWard",
        json!({
            "Type": "MelvorBase:CharacterHasWard",
            "Data": { "Component": { "Component": "Enemy" } }
        }),
    );
    // Slayer task restricted to PlayerStyle=Ranged when player only owns Melee sword ->
    // must report Missing required player stance or style (not ManualOrRng)!
    add_task(
        &mut catalog,
        "task:SlayerRanged",
        json!({
            "Type": "MelvorBase:FightingSlayerTask",
            "Data": { "PlayerStyle": "MelvorBase:Ranged" }
        }),
    );

    let mut profile = combat_profile(50);
    profile
        .owned_pool
        .bank_quantities
        .insert("test:Sword".into(), 1);
    let req = MasteryRushRequest {
        profile,
        skill_id: "MelvorBase:Attack".into(),
        target_rank_id: Some("r1".into()),
        use_bank_stock: true,
        include_locked: true,
        min_thieving_success_chance: None,
    };
    let report =
        plan_mastery_rush(&catalog, &req, None, &SimJobToken::new()).expect("plan_mastery_rush");

    let row = |id: &str| {
        report
            .all_tasks
            .iter()
            .find(|t| t.task_id == id)
            .unwrap_or_else(|| panic!("missing task row {id}"))
    };

    let armour_row = row("task:EnemyHasArmour");
    assert_eq!(armour_row.status, MasteryTaskStatus::Locked);
    assert!(
        armour_row
            .lock_reason
            .as_deref()
            .unwrap_or("")
            .contains("No matching opponent"),
        "expected No matching opponent for 0-armour enemy, got {:?}",
        armour_row.lock_reason
    );

    let ward_row = row("task:EnemyHasWard");
    assert_eq!(ward_row.status, MasteryTaskStatus::Locked);
    assert!(
        ward_row
            .lock_reason
            .as_deref()
            .unwrap_or("")
            .contains("No matching opponent"),
        "expected No matching opponent for 0-ward enemy, got {:?}",
        ward_row.lock_reason
    );

    let slayer_row = row("task:SlayerRanged");
    assert_eq!(slayer_row.status, MasteryTaskStatus::Locked);
    assert!(
        slayer_row
            .lock_reason
            .as_deref()
            .unwrap_or("")
            .contains("Missing required player stance or style"),
        "expected Missing required player stance or style for FightingSlayerTask PlayerStyle=Ranged, got {:?}",
        slayer_row.lock_reason
    );
}
