//! Wave 2C coverage matrix for `combat/tick.rs`, `combat/cache.rs`, `combat/slayer.rs`,
//! `combat/mod.rs`, `stats.rs`, `skills/mod.rs`, `skills/artisan.rs`, `skills/gathering.rs`,
//! `planner/search.rs`, `planner/supplies.rs`, `planner/purchases.rs`, `planner/combat.rs`,
//! `planner/ledger.rs`, `planner/upgrades.rs`, `planner/mod.rs`, `planner/search/next/payback.rs`,
//! `planner/mastery*.rs`, `planner/search/pens.rs`, and `planner/search/herblore.rs`.

#[path = "support/cov_fixtures.rs"]
mod cov_fixtures;

use std::collections::BTreeSet;
use std::sync::Arc;

use cov_fixtures::{
    GP, add_combat_foundation, add_rank, combat_area, comp_mod, dungeon, easy_cat, enemy,
    equip_item, item, req_level, req_shop, set_all_levels, shop_unlock, simple_agility_course,
    skill, slayer_master,
};
use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    ActiveRareBonusEvent, AfkSchedule, ConsumableSlotConfig, DepletionMode, FarmingPlotAssignment,
    PlayerProfile, RanchingEnclosureAssignment, SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, AstrologyConstellation, AstrologyNode, AstrologyObservationEvent, Attack,
    AttackChance, ChanceItemQty, CombatAreaCategory, CombatEffectDef, CombatPassive,
    CombatStatsBlock, CombatStyle, ComponentModifier, CostBundle, CurrencyQty, DropPool,
    DungeonWave, DungeonWaveEnemy, FarmingCategory, FarmingPlot, FarmingRecipe, FiremakingRecipe,
    FishingRecipe, FoodCapability, GameCatalog, GlobalModifier, HerbloreRecipe, HuntingAnimal,
    HuntingTrapCapability, Imbuement, Item, ItemCapabilities, ItemQty, ItemRange, LevelRatio,
    MagicSpell, MasteryGuildBonus, MasteryGuildBonusRewards, MasteryGuildTask, MiningRecipe,
    ModifierBundle, Prayer, PrayerSlot, RanchingAnimal, RanchingEnclosure, RanchingLand,
    RareBonusesEvent, SchemaWarningKind, ShopProvides, ShopPurchase, ThievingDistraction,
    ThievingRecipe, ToolbeltCapability, ToolbeltSlot, TypedData, WeaponCapability,
    WoodcuttingRecipe,
};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget};
use mi2_sim::combat::dungeon::roll_wave_enemy;
use mi2_sim::combat::effects::{
    CombatEffectModifierBinding, CombatEffectTriggerKind, CombatSide, OnAttackSubTrigger,
};
use mi2_sim::combat::tick::{CombatTickTimer, ParsedAttack};
use mi2_sim::combat::{
    CombatSimConfig, CombatStopCondition, CombatStopReason, CombatTarget, MicroBracketCache,
    SlayerStopCondition, build_encounter_summary, compute_enemy_combat_level,
    compute_prayer_base_xp, compute_spawn_interval_ms, simulate_combat_trial_with_config,
    simulate_slayer_master_trial_with_config,
};
use mi2_sim::planner::combat::{CombatBlockRequest, plan_combat_block};
use mi2_sim::planner::ledger::Ledger;
use mi2_sim::planner::upgrades::{UpgradeSlot, discover_upgrades};
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::runner::{SimError, SimJobToken, SimRunner};
use mi2_sim::skills::artisan::compute_herblore_total_interval_ms;
use mi2_sim::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, StopReason,
    simulate_skill_trial,
};
use mi2_sim::stats::{
    ModifierContext, Xoshiro256StarStar, aggregate_stats, populate_profile_bonus_events,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

fn empty_effect_def(id: &str, is_positive: bool) -> CombatEffectDef {
    CombatEffectDef {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        is_positive,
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

fn bundle(component: Vec<ComponentModifier>) -> ModifierBundle {
    ModifierBundle {
        global: vec![],
        component,
        combat_effect: vec![],
    }
}

fn comp_mod_ctx(
    stats_type: &str,
    name: &str,
    value: f64,
    local_context: serde_json::Value,
) -> ComponentModifier {
    let mut m = comp_mod(stats_type, name, value);
    m.local_context = Some(local_context);
    m
}

fn shop_selling(id: &str, item_id: &str, gp_cost: i64) -> ShopPurchase {
    let mut sp = shop_unlock(id, gp_cost);
    sp.default_buy_limit = -1;
    sp.allow_bulk_purchase = true;
    sp.provides = ShopProvides {
        items: vec![ItemQty {
            item_id: item_id.into(),
            quantity: 1,
        }],
        currencies: vec![],
        bonuses: None,
    };
    sp
}

fn toolbelt_item(
    id: &str,
    slot: &str,
    consumes_on: Vec<TypedData>,
    bonuses: Option<ModifierBundle>,
) -> Item {
    item(
        id,
        1,
        ItemCapabilities {
            toolbelt: Some(ToolbeltCapability {
                fits_in_slot: slot.into(),
                can_equip_quantity: true,
                requirements: vec![],
                bonuses,
                consumes_on,
            }),
            ..Default::default()
        },
    )
}

fn toolbelt_slot(id: &str) -> ToolbeltSlot {
    ToolbeltSlot {
        id: id.into(),
        display_name: id.into(),
        skill_id: None,
        fits_type: id.into(),
        unlock_requirements: vec![],
    }
}

fn add_autoeat_shop(c: &mut GameCatalog, profile: &mut PlayerProfile, thresh: f64, eff: f64) {
    let mut ae = shop_unlock("shop_ae", 0);
    // Base Auto-Eat threshold is 0.25, limit is 1.0, efficiency is 1.0.
    ae.provides.bonuses = Some(bundle(vec![
        comp_mod(
            "MelvorBase:CombatFood",
            "FlatAutoEatThreshold",
            (thresh - 0.25).max(0.0),
        ),
        comp_mod("MelvorBase:CombatFood", "FlatAutoEatEfficiency", eff - 1.0),
    ]));
    c.shop_purchases.insert("shop_ae".into(), ae);
    profile.shop_purchases.insert("shop_ae".into(), 1);
}

fn add_food(c: &mut GameCatalog, id: &str, healing: i64, bonuses: Option<ModifierBundle>) {
    c.items.insert(
        id.into(),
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
        ),
    );
}

fn add_sword(c: &mut GameCatalog, id: &str, str_bonus: f64, interval_ms: f64) {
    let mut sw = equip_item(
        id,
        10,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Melee".into(),
            damage_type: "MelvorBase:Normal".into(),
            elements: vec![],
            required_ammo_type: None,
        }),
        None,
        None,
    );
    let eq = sw.capabilities.equipment.as_mut().unwrap();
    eq.stats
        .stats
        .insert("MelvorBase:MeleeStrengthBonus".into(), str_bonus);
    eq.stats
        .stats
        .insert("MelvorBase:StabAttackBonus".into(), str_bonus);
    eq.stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), interval_ms);
    c.items.insert(id.into(), sw);
}

fn guild_task(id: &str, skill_id: &str, goal: serde_json::Value) -> MasteryGuildTask {
    MasteryGuildTask {
        id: id.into(),
        skill_id: Some(skill_id.into()),
        category: "easy".into(),
        custom_description: None,
        goal: Some(goal),
        condition_goal: None,
        has_trigger_goal: false,
        linked_task: None,
    }
}

// ============================================================================
// SECTION A: COMBAT TICK ENGINE, EFFECTS, CACHE & SLAYER
// ============================================================================

#[test]
fn combat_tick_math_parsed_attack_and_worst_case_random_magnitude() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    // Populate catalog.combat_styles so compute_enemy_combat_level hits the non-empty branch
    // (combat/tick.rs L97-L101) when enemy.stances is empty.
    c.combat_styles.insert(
        "MelvorBase:Melee".into(),
        CombatStyle {
            id: "MelvorBase:Melee".into(),
            display_name: "Melee".into(),
            icon: String::new(),
            max_hitpoints_level: "MelvorBase:Hitpoints".into(),
            max_ward_stat: "MelvorBase:Ward".into(),
            armour_stat: "MelvorBase:Armour".into(),
            lifesteal_stat: "MelvorBase:Lifesteal".into(),
            attack_interval_stat: "MelvorBase:AttackInterval".into(),
            accuracy_rating_levels: vec![LevelRatio {
                level_id: "MelvorBase:Attack".into(),
                ratio: 1.0,
            }],
            evasion_levels: vec![LevelRatio {
                level_id: "MelvorBase:Defence".into(),
                ratio: 1.0,
            }],
            max_hit_formula: None,
            combat_level_ratios: vec![
                LevelRatio {
                    level_id: "MelvorBase:Attack".into(),
                    ratio: 0.5,
                },
                LevelRatio {
                    level_id: "MelvorBase:Strength".into(),
                    ratio: 0.5,
                },
            ],
            uses_spells: false,
        },
    );

    let e = enemy("mob_nostance", 50, 40, 60, 10.0, 2000.0);
    let cl = compute_enemy_combat_level(&c, &e);
    assert_eq!(cl, 50, "melee combat level ratio 0.5*40 + 0.5*60 = 50");

    // CombatTickTimer stop + spawn interval + prayer XP helpers (L294-L297 etc.)
    let mut timer = CombatTickTimer::default();
    timer.start_with_interval(1000.0);
    assert!(!timer.tick());
    timer.stop();
    assert!(!timer.tick(), "stopped timer must not fire");
    assert_eq!(compute_spawn_interval_ms(-500.0, 0.0), 2500.0);
    assert_eq!(compute_spawn_interval_ms(-5000.0, 0.0), 250.0);
    assert!((compute_prayer_base_xp(100, 5) - (3.0_f64 + 100.0).sqrt()).abs() < 1e-9);

    // ParsedAttack::from_def with empty hits falls back to default single NormalDamage hit (L382-L391)
    let empty_hits_atk = Attack {
        id: "atk_empty_hits".into(),
        display_name: "EmptyHits".into(),
        damage_type: None,
        hits: vec![],
        is_avoidable: true,
        pre_hit_effects: vec![],
        on_hit_effects: vec![],
    };
    let parsed = ParsedAttack::from_def(&c, &empty_hits_atk);
    assert_eq!(parsed.hits.len(), 1);
    assert_eq!(parsed.hits[0].count, 1);

    // RandomMagnitude effect adding PercentDamageTaken + worst-case hit (L3352-L3409)
    let mut rm_eff = empty_effect_def("eff_vuln_rand", false);
    rm_eff.default_min_stacks = Some(2);
    rm_eff.default_max_stacks = Some(5);
    rm_eff.modifiers = vec![comp_mod("MelvorBase:Character", "PercentDamageTaken", 0.10)].into();
    c.random_magnitude_effects
        .insert("eff_vuln_rand".into(), rm_eff);

    let vuln_atk = Attack {
        id: "atk_vuln".into(),
        display_name: "VulnStrike".into(),
        damage_type: None,
        hits: vec![json!({
            "Count": 1,
            "Interval": 1.0,
            "Damage": [{
                "Character": "Attacker",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 100 } }
            }]
        })],
        is_avoidable: false,
        pre_hit_effects: vec![json!({
            "AppliesTo": "Target",
            "Chance": 1.0,
            "Effect": {
                "Type": "MelvorBase:RandomMagnitude",
                "Data": {
                    "Effect": "eff_vuln_rand",
                    "Configuration": { "MinStacks": 2, "MaxStacks": 4 }
                }
            }
        })],
        on_hit_effects: vec![],
    };
    c.attacks.insert("atk_vuln".into(), vuln_atk);

    let mut boss = enemy("mob_vuln", 200, 30, 30, 10.0, 2000.0);
    boss.attacks = vec![AttackChance {
        attack_id: "atk_vuln".into(),
        chance: 1.0,
    }];
    c.enemies.insert("mob_vuln".into(), boss);
    c.combat_areas
        .insert("area_v".into(), combat_area("area_v", vec!["mob_vuln"], 0));

    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 50);
    let summary = build_encounter_summary(
        &c,
        &profile,
        &SkillLoadout::default(),
        "mob_vuln",
        None,
        false,
    )
    .expect("summary builds");
    // 100 fixed * (1 + 4 * 0.10) = 140 worst-case hit
    assert_eq!(
        summary.enemy_worst_case_hit, 140,
        "RandomMagnitude max stacks (4 * +10% damage taken) must scale worst-case hit to 140"
    );

    // Verify CombatSimConfig serde defaults (combat/mod.rs L52-L62)
    let cfg: CombatSimConfig = serde_json::from_str("{}").expect("CombatSimConfig serde defaults");
    assert_eq!(cfg.max_duration_hours, 10_000.0);
    assert!(cfg.stop_on_death);
    assert!(cfg.skill_level_cap >= 99);
}

#[test]
fn combat_tick_spawn_phase_lingering_dot_flush_and_spawn_death() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    add_sword(&mut c, "mega_blade", 200.0, 500.0);
    add_food(&mut c, "apple", 15, None);

    // Fast-ticking lingering DoT that persists well past enemy death into the 3000ms spawn timer
    let mut dot = empty_effect_def("eff_lingering_poison", false);
    dot.proc_interval = Some(250.0);
    dot.proc_count = Some(30);
    dot.damage_per_proc = Some(json!({
        "Character": "Source",
        "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 20 } }
    }));
    c.damage_over_time_effects
        .insert("eff_lingering_poison".into(), dot);

    // Enemy attacks very fast on first strike to apply the lingering DoT, and dies fast to mega_blade
    let poison_atk = Attack {
        id: "atk_poison".into(),
        display_name: "Poison".into(),
        damage_type: None,
        hits: vec![json!({
            "Count": 1,
            "Interval": 1.0,
            "Damage": [{
                "Character": "Attacker",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 5 } }
            }]
        })],
        is_avoidable: false,
        pre_hit_effects: vec![],
        on_hit_effects: vec![json!({
            "AppliesTo": "Target",
            "Chance": 1.0,
            "Effect": {
                "Type": "MelvorBase:DamageOverTime",
                "Data": { "Effect": "eff_lingering_poison" }
            }
        })],
    };
    c.attacks.insert("atk_poison".into(), poison_atk);

    let mut mob = enemy("mob_poison", 5, 30, 30, 10.0, 250.0);
    mob.attacks = vec![AttackChance {
        attack_id: "atk_poison".into(),
        chance: 1.0,
    }];
    c.enemies.insert("mob_poison".into(), mob);
    c.combat_areas.insert(
        "area_p".into(),
        combat_area("area_p", vec!["mob_poison"], 0),
    );

    // Case 1: Player survives spawn-phase DoTs with Auto-Eat and finishes 3 kills,
    // flushing snapshot_dirty (from rare event depletion) before StartFighting (L5099-L5110, L5219-L5240).
    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 30);
    add_autoeat_shop(&mut c, &mut profile, 0.5, 1.0);
    // Rare event with 1 charge that depletes during combat (hits L4209-L4214)
    c.rare_bonuses_events.insert(
        "rare_ev".into(),
        RareBonusesEvent {
            id: "rare_ev".into(),
            display_name: "Rare".into(),
            icon: String::new(),
            event_type: "MelvorBase:Combat".into(),
            chance: 0.0,
            bonuses: Some(bundle(vec![comp_mod(
                "MelvorBase:Character",
                "FlatArmour",
                1.0,
            )])),
            charges: 1,
            skill_id: Some("MelvorBase:Combat".into()),
            consumes_on: vec![],
            requirements: vec![],
        },
    );
    profile.active_rare_bonus_events.insert(
        "MelvorBase:Combat".into(),
        ActiveRareBonusEvent {
            event_id: "rare_ev".into(),
            is_activated: true,
            charges_left: 1,
        },
    );
    profile.owned_pool.set_bank_quantity("apple", 200);
    profile.owned_pool.set_consumable_quantity("apple", 200);
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "mega_blade".into());
    lo.food = Some(ConsumableSlotConfig::new("apple", DepletionMode::Deplete));
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo.clone());

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
    let out = simulate_combat_trial_with_config(
        &c,
        &profile,
        &lo,
        &CombatTarget::Enemy("mob_poison".into()),
        CombatStopCondition::Kills(3),
        None,
        &CombatSimConfig {
            populate_bracket_cache: false,
            ..Default::default()
        },
        &mut rng,
    );
    assert_eq!(out.deaths, 0);
    assert_eq!(out.kills, 3);
    assert!(
        out.food_eaten > 0,
        "lingering DoT during spawn phase should force Auto-Eat"
    );

    // Case 2: No food & 90 HP -> enemy attacks at 250ms (5 dmg + DoT), player 1-shots enemy at 500ms
    // (1 DoT tick = 20 -> 65 HP left), then lingering DoT ticks 4x20 during 3000ms spawn timer -> dies in spawn!
    // (L5197-L5210)
    let mut fragile = PlayerProfile::default();
    set_all_levels(&c, &mut fragile, 30);
    fragile.set_skill_level("MelvorBase:Hitpoints", 9);
    let mut lo_no_food = SkillLoadout::default();
    lo_no_food
        .equipment
        .insert("MelvorBase:Weapon".into(), "mega_blade".into());
    fragile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo_no_food.clone());

    let mut rng2 = Xoshiro256PlusPlus::seed_from_u64(42);
    let out2 = simulate_combat_trial_with_config(
        &c,
        &fragile,
        &lo_no_food,
        &CombatTarget::Enemy("mob_poison".into()),
        CombatStopCondition::Kills(5),
        None,
        &CombatSimConfig {
            stop_on_death: true,
            populate_bracket_cache: false,
            ..Default::default()
        },
        &mut rng2,
    );
    assert_eq!(out2.stop_reason, CombatStopReason::PlayerDied);
    assert_eq!(out2.deaths, 1);
    assert!(
        out2.kills >= 1 && out2.kills < 5,
        "player must kill enemy 1 then die to lingering DoT during spawn phase"
    );
}

#[test]
fn combat_tick_turn_interrupt_both_sides_and_self_effect_damage() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    // Interrupting DoT (should_interrupt_turn: Some(true)) triggers L7784-L7823 for BOTH sides!
    let mut interrupt_dot = empty_effect_def("eff_interrupt_bleed", false);
    interrupt_dot.should_interrupt_turn = Some(true);
    interrupt_dot.proc_interval = Some(500.0);
    interrupt_dot.proc_count = Some(2);
    interrupt_dot.damage_per_proc = Some(json!({
        "Character": "Source",
        "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 3 } }
    }));
    c.damage_over_time_effects
        .insert("eff_interrupt_bleed".into(), interrupt_dot);

    // Self-inflicted DoT (AppliesTo: "Self") triggers (Player, Player) & (Enemy, Enemy) at L7450-L7457
    let mut self_burn = empty_effect_def("eff_self_burn", false);
    self_burn.proc_interval = Some(400.0);
    self_burn.proc_count = Some(2);
    self_burn.damage_per_proc = Some(json!({
        "Character": "Source",
        "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 4 } }
    }));
    c.damage_over_time_effects
        .insert("eff_self_burn".into(), self_burn);

    // Multi-hit attack with 2 hits spaced 600ms apart so the target can be interrupted mid-execution!
    let interrupt_atk = Attack {
        id: "atk_interrupt_self".into(),
        display_name: "InterruptAndRecoil".into(),
        damage_type: None,
        hits: vec![json!({
            "Count": 2,
            "Interval": 600.0,
            "Damage": [{
                "Character": "Attacker",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 15 } }
            }]
        })],
        is_avoidable: false,
        pre_hit_effects: vec![],
        on_hit_effects: vec![
            json!({
                "AppliesTo": "Target",
                "Chance": 1.0,
                "Effect": {
                    "Type": "MelvorBase:DamageOverTime",
                    "Data": { "Effect": "eff_interrupt_bleed" }
                }
            }),
            json!({
                "AppliesTo": "Self",
                "Chance": 1.0,
                "Effect": {
                    "Type": "MelvorBase:DamageOverTime",
                    "Data": { "Effect": "eff_self_burn" }
                }
            }),
        ],
    };
    c.attacks.insert("atk_interrupt_self".into(), interrupt_atk);

    let mut sword = equip_item(
        "interrupt_sword",
        10,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Melee".into(),
            damage_type: "MelvorBase:Normal".into(),
            elements: vec![],
            required_ammo_type: None,
        }),
        None,
        None,
    );
    let eq = sword.capabilities.equipment.as_mut().unwrap();
    eq.stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 900.0);
    eq.stats
        .stats
        .insert("MelvorBase:MeleeStrengthBonus".into(), 50.0);
    eq.attacks = vec![AttackChance {
        attack_id: "atk_interrupt_self".into(),
        chance: 1.0,
    }];
    c.items.insert("interrupt_sword".into(), sword);

    // Enemy has slightly offset attack interval (1000ms vs player 900ms) so both interrupt each other mid-turn
    let mut mob = enemy("mob_interrupter", 25, 30, 30, 10.0, 1000.0);
    mob.attacks = vec![AttackChance {
        attack_id: "atk_interrupt_self".into(),
        chance: 1.0,
    }];
    c.enemies.insert("mob_interrupter".into(), mob);
    c.combat_areas.insert(
        "area_int".into(),
        combat_area("area_int", vec!["mob_interrupter"], 0),
    );

    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 80);
    add_food(&mut c, "int_food", 200, None);
    add_autoeat_shop(&mut c, &mut profile, 0.50, 1.0);
    profile.owned_pool.set_bank_quantity("int_food", 200);
    profile.owned_pool.set_consumable_quantity("int_food", 200);
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "interrupt_sword".into());
    lo.food = Some(ConsumableSlotConfig::new(
        "int_food",
        DepletionMode::Deplete,
    ));
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo.clone());

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(77);
    let out = simulate_combat_trial_with_config(
        &c,
        &profile,
        &lo,
        &CombatTarget::Enemy("mob_interrupter".into()),
        CombatStopCondition::Kills(3),
        None,
        &CombatSimConfig {
            populate_bracket_cache: false,
            ..Default::default()
        },
        &mut rng,
    );
    assert_eq!(out.deaths, 0);
    assert_eq!(out.kills, 3);
    assert!(out.player_attacks_performed >= 3);
}

#[test]
fn combat_tick_food_depletion_effect_lethal_and_consumable_attack_triggers() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    add_sword(&mut c, "slow_sword", 5.0, 1000.0);

    // Defensive food: grants -70% PercentDamageTaken while stocked!
    // Enemy attack deals 160 fixed dmg (48 after -70% -> leaves 52 <= 70 threshold -> eats the 1 pie!).
    // Enemy DoT deals 150 fixed damage:
    //   - With food stocked (-70%): 150 * 0.30 = 45 <= safe_max_hit (70) -> non-lethal
    //   - After food depletes (0%): 150 >= max_hp (100) -> lethal one-shot ->
    //     hits food_restored_prevents_lethal_hit for PlayerDamageKind::Effect (L7073-L7101)!
    add_food(
        &mut c,
        "armour_pie",
        10,
        Some(bundle(vec![comp_mod(
            "MelvorBase:Character",
            "PercentDamageTaken",
            -0.70,
        )])),
    );

    let mut heavy_dot = empty_effect_def("eff_heavy_dot", false);
    heavy_dot.proc_interval = Some(500.0);
    heavy_dot.proc_count = Some(6);
    heavy_dot.damage_per_proc = Some(json!({
        "Character": "Source",
        "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 150 } }
    }));
    c.damage_over_time_effects
        .insert("eff_heavy_dot".into(), heavy_dot);

    let dot_atk = Attack {
        id: "atk_heavy_dot".into(),
        display_name: "HeavyDot".into(),
        damage_type: None,
        hits: vec![json!({
            "Count": 1,
            "Interval": 1.0,
            "Damage": [{
                "Character": "Attacker",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 160 } }
            }]
        })],
        is_avoidable: false,
        pre_hit_effects: vec![],
        on_hit_effects: vec![json!({
            "AppliesTo": "Target",
            "Chance": 1.0,
            "Effect": {
                "Type": "MelvorBase:DamageOverTime",
                "Data": { "Effect": "eff_heavy_dot" }
            }
        })],
    };
    c.attacks.insert("atk_heavy_dot".into(), dot_atk);

    let mut mob = enemy("mob_heavy_dot", 200, 30, 30, 10.0, 600.0);
    mob.attacks = vec![AttackChance {
        attack_id: "atk_heavy_dot".into(),
        chance: 1.0,
    }];
    c.enemies.insert("mob_heavy_dot".into(), mob);
    c.combat_areas.insert(
        "area_hd".into(),
        combat_area("area_hd", vec!["mob_heavy_dot"], 0),
    );

    // Prayer + potion with CharacterAttacked triggers covering WasHit, TotalAttackCount,
    // TotalHitCount, TotalMissCount, Conditions: PrayerActive (L8165-L8171, L8411-L8423, L8583-L8595)
    c.prayer_slots.insert(
        "MelvorBase:Offensive".into(),
        PrayerSlot {
            id: "MelvorBase:Offensive".into(),
            fits_type: "MelvorBase:Offensive".into(),
            unlock_requirements: vec![],
        },
    );
    c.prayers.insert(
        "pray_atk".into(),
        Prayer {
            id: "pray_atk".into(),
            display_name: "PrayAtk".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:Offensive".into(),
            bonuses: Some(bundle(vec![comp_mod(
                "MelvorBase:Character",
                "FlatHitChance",
                0.5,
            )])),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 1,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:PlayerAttacked".into(),
                data: json!({}),
            }),
            unlock_requirements: vec![],
        },
    );

    c.toolbelt_slots.insert(
        "MelvorBase:Potion".into(),
        toolbelt_slot("MelvorBase:Potion"),
    );
    c.items.insert(
        "pot_trigger".into(),
        toolbelt_item(
            "pot_trigger",
            "MelvorBase:Potion",
            vec![TypedData {
                kind: "MelvorBase:CharacterAttacked".into(),
                data: json!({
                    "WasHit": true,
                    "TotalAttackCount": 1,
                    "TotalHitCount": 1,
                    "TotalMissCount": 0,
                    "Chance": 1.0,
                    "Conditions": [{
                        "Type": "MelvorBase:PrayerActive",
                        "Data": { "Prayer": "pray_atk" }
                    }]
                }),
            }],
            Some(bundle(vec![comp_mod(
                "MelvorBase:Character",
                "FlatArmour",
                2.0,
            )])),
        ),
    );
    c.items.insert(
        "pot_zero_stock".into(),
        toolbelt_item(
            "pot_zero_stock",
            "MelvorBase:Potion",
            vec![TypedData {
                kind: "MelvorBase:CharacterAttacked".into(),
                data: json!({
                    "Chance": 1.0,
                    "Conditions": [{
                        "Type": "MelvorBase:PrayerActive",
                        "Data": {}
                    }]
                }),
            }],
            Some(bundle(vec![comp_mod(
                "MelvorBase:Character",
                "FlatArmour",
                1.0,
            )])),
        ),
    );

    // Enemy attack deals 160 fixed dmg (60 after 100 armour -> leaves 40 <= 70 auto-eat threshold -> eats the 1 pie!).
    // Then armour drops to 0, and next 150-dmg DoT tick kills the player -> food_restored_prevents_lethal_hit
    // evaluates PlayerDamageKind::Effect (L7073-L7101) and reclassifies as food_exhaustion_death!
    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 30);
    profile.set_skill_level("MelvorBase:Hitpoints", 10); // 100 HP
    add_autoeat_shop(&mut c, &mut profile, 0.70, 1.0); // threshold=70, safe_max_hit=70 >= 50 with pie, < 150 without pie!
    profile
        .owned_pool
        .set_currency("MelvorBase:PrayerPoints", 100);
    profile.owned_pool.set_bank_quantity("armour_pie", 1);
    profile.owned_pool.set_consumable_quantity("armour_pie", 1);
    profile.owned_pool.set_bank_quantity("pot_trigger", 1);
    profile.owned_pool.set_consumable_quantity("pot_trigger", 1);
    profile.owned_pool.set_bank_quantity("pot_zero_stock", 0);
    profile
        .owned_pool
        .set_consumable_quantity("pot_zero_stock", 0);

    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "slow_sword".into());
    lo.food = Some(ConsumableSlotConfig::new(
        "armour_pie",
        DepletionMode::Deplete,
    ));
    lo.potion = Some(ConsumableSlotConfig::new(
        "pot_trigger",
        DepletionMode::Deplete,
    ));
    lo.extra_consumables.insert(
        "extra_zero".into(),
        ConsumableSlotConfig::new("pot_zero_stock", DepletionMode::Deplete),
    );
    lo.prayers
        .insert("MelvorBase:Offensive".into(), "pray_atk".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo.clone());

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(19);
    let out = simulate_combat_trial_with_config(
        &c,
        &profile,
        &lo,
        &CombatTarget::Enemy("mob_heavy_dot".into()),
        CombatStopCondition::Kills(5),
        None,
        &CombatSimConfig {
            stop_on_death: true,
            populate_bracket_cache: false,
            ..Default::default()
        },
        &mut rng,
    );
    assert_eq!(out.stop_reason, CombatStopReason::PlayerDied);
    assert_eq!(out.deaths, 1);
    assert_eq!(out.food_consumed, 1);
    assert!(
        out.food_exhaustion_deaths >= 1,
        "death from DoT after armour-granting food depleted must classify as food exhaustion death"
    );
    assert!(
        out.required_items.contains_key("pot_zero_stock")
            || out.consumables_consumed.contains_key("pot_trigger"),
        "CharacterAttacked trigger must fire with PrayerActive condition"
    );
}

#[test]
fn combat_tick_slayer_master_required_supplies_and_ammo_spell_resolution() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    // Slayer-master-stat modifier bundle (PercentTaskLength triggers bundle_affects_slayer_master_stats)
    let slayer_len_mod = || {
        bundle(vec![comp_mod(
            "MelvorBase:SlayerTasks",
            "PercentTaskLength",
            0.10,
        )])
    };

    // 1. Food with passive slayer-task-length bonus + slayer kill reward bonus (also drops from enemy!)
    add_food(
        &mut c,
        "slayer_ration",
        50,
        Some(bundle(vec![
            comp_mod("MelvorBase:SlayerTasks", "PercentTaskLength", 0.05),
            comp_mod("MelvorBase:SlayerTasks", "PercentRewardCurrency", 0.10),
        ])),
    );

    // 2. Potion, toolbelt slot item, extra consumable, equipment with consumes_on, imbuement, prayer
    c.toolbelt_slots.insert(
        "MelvorBase:Potion".into(),
        toolbelt_slot("MelvorBase:Potion"),
    );
    c.toolbelt_slots.insert(
        "MelvorBase:SlayerCharm".into(),
        toolbelt_slot("MelvorBase:SlayerCharm"),
    );
    c.items.insert(
        "slayer_pot".into(),
        toolbelt_item(
            "slayer_pot",
            "MelvorBase:Potion",
            vec![TypedData {
                kind: "MelvorBase:EnemyKilled".into(),
                data: json!({}),
            }],
            Some(slayer_len_mod()),
        ),
    );
    c.items.insert(
        "slayer_charm".into(),
        toolbelt_item(
            "slayer_charm",
            "MelvorBase:SlayerCharm",
            vec![TypedData {
                kind: "MelvorBase:EnemyKilled".into(),
                data: json!({}),
            }],
            Some(slayer_len_mod()),
        ),
    );
    c.items.insert(
        "slayer_extra".into(),
        toolbelt_item(
            "slayer_extra",
            "MelvorBase:SlayerCharm",
            vec![TypedData {
                kind: "MelvorBase:EnemyKilled".into(),
                data: json!({}),
            }],
            Some(slayer_len_mod()),
        ),
    );
    let mut helm = equip_item(
        "slayer_helm",
        10,
        "MelvorBase:Head",
        None,
        Some(slayer_len_mod()),
        None,
    );
    helm.capabilities.equipment.as_mut().unwrap().consumes_on = vec![TypedData {
        kind: "MelvorBase:EnemyKilled".into(),
        data: json!({}),
    }];
    c.items.insert("slayer_helm".into(), helm);

    c.items
        .insert("rune_s".into(), item("rune_s", 1, Default::default()));
    c.imbuements.insert(
        "imb_slayer".into(),
        Imbuement {
            id: "imb_slayer".into(),
            display_name: "SlayerImb".into(),
            icon: String::new(),
            element: "MelvorBase:Air".into(),
            rune_costs: vec![ItemQty {
                item_id: "rune_s".into(),
                quantity: 2,
            }],
            bonuses: Some(slayer_len_mod()),
            unlock_requirements: vec![],
        },
    );
    c.prayer_slots.insert(
        "MelvorBase:Utility".into(),
        PrayerSlot {
            id: "MelvorBase:Utility".into(),
            fits_type: "MelvorBase:Utility".into(),
            unlock_requirements: vec![],
        },
    );
    c.prayers.insert(
        "pray_slayer".into(),
        Prayer {
            id: "pray_slayer".into(),
            display_name: "SlayerPray".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:Utility".into(),
            bonuses: Some(slayer_len_mod()),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 3,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:PlayerAttacked".into(),
                data: json!({}),
            }),
            unlock_requirements: vec![],
        },
    );

    // Weapon in Offhand slot (non-Weapon slot!) + arrow only in equipment["MelvorBase:Ammo"]
    // hits resolved_loadout_ammo_id L1590-L1594 and resolved_loadout_spell_id L1679-L1683!
    let mut offhand_staff = equip_item(
        "offhand_wand",
        10,
        "MelvorBase:Offhand",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Staff".into(),
            damage_type: "MelvorBase:Normal".into(),
            elements: vec!["MelvorBase:Air".into()],
            required_ammo_type: None,
        }),
        None,
        None,
    );
    offhand_staff
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1000.0);
    c.items.insert("offhand_wand".into(), offhand_staff);
    c.items.insert(
        "generic_quiver".into(),
        equip_item(
            "generic_quiver",
            1,
            "MelvorBase:Ammo",
            None,
            None,
            Some("MelvorBase:Arrows"),
        ),
    );
    let mut spell_stats = CombatStatsBlock::default();
    spell_stats
        .stats
        .insert("MelvorBase:SpellMaxHit".into(), 80.0);
    c.magic_spells.insert(
        "spell_air".into(),
        MagicSpell {
            id: "spell_air".into(),
            display_name: "AirBolt".into(),
            icon: String::new(),
            book: "MelvorBase:Standard".into(),
            element: "MelvorBase:Air".into(),
            stats: spell_stats,
            rune_costs: vec![ItemQty {
                item_id: "rune_s".into(),
                quantity: 1,
            }],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );

    // Enemy passive granting flat/pct combat stats & flat combat levels (L2163-L2165, L2199-L2201)
    c.combat_passives.insert(
        "pass_en_buff".into(),
        CombatPassive {
            id: "pass_en_buff".into(),
            display_name: "EnemyBuff".into(),
            modifiers: bundle(vec![
                comp_mod_ctx(
                    "MelvorBase:CombatStat",
                    "FlatValue",
                    10.0,
                    json!({ "CombatStat": "MelvorBase:MeleeStrengthBonus" }),
                ),
                comp_mod_ctx(
                    "MelvorBase:CombatStat",
                    "PercentValue",
                    0.10,
                    json!({ "CombatStat": "MelvorBase:MeleeStrengthBonus" }),
                ),
                comp_mod_ctx(
                    "MelvorBase:CombatLevel",
                    "FlatLevel",
                    5.0,
                    json!({ "CombatLevel": "MelvorBase:Strength" }),
                ),
            ]),
        },
    );

    let mut mob = enemy("slayer_gob", 10, 5, 5, 2.0, 2500.0);
    mob.passives = vec!["pass_en_buff".into()];
    mob.drops.fixed_items.push(ItemRange {
        item_id: "slayer_ration".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    c.enemies.insert("slayer_gob".into(), mob);
    c.combat_areas.insert(
        "area_slayer".into(),
        combat_area("area_slayer", vec!["slayer_gob"], 0),
    );
    c.slayer_masters.insert(
        "sm_easy".into(),
        slayer_master("sm_easy", vec!["area_slayer"], vec![]),
    );

    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 40);
    profile.set_skill_level("MelvorBase:Slayer", 1);
    profile
        .owned_pool
        .set_currency("MelvorBase:PrayerPoints", 50_000);
    for id in [
        "slayer_ration",
        "slayer_pot",
        "slayer_charm",
        "slayer_extra",
        "slayer_helm",
        "rune_s",
        "generic_quiver",
    ] {
        profile.owned_pool.set_bank_quantity(id, 50_000);
        profile.owned_pool.set_consumable_quantity(id, 50_000);
    }

    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Offhand".into(), "offhand_wand".into());
    lo.equipment
        .insert("MelvorBase:Head".into(), "slayer_helm".into());
    lo.equipment
        .insert("MelvorBase:Ammo".into(), "generic_quiver".into());
    lo.toolbelt
        .insert("MelvorBase:SlayerCharm".into(), "slayer_charm".into());
    lo.food = Some(ConsumableSlotConfig::new(
        "slayer_ration",
        DepletionMode::Deplete,
    ));
    lo.potion = Some(ConsumableSlotConfig::new(
        "slayer_pot",
        DepletionMode::Deplete,
    ));
    lo.extra_consumables.insert(
        "extra_s".into(),
        ConsumableSlotConfig::new("slayer_extra", DepletionMode::Deplete),
    );
    lo.magic_spell = Some("spell_air".into());
    lo.magic_imbuement = Some("imb_slayer".into());
    lo.prayers
        .insert("MelvorBase:Utility".into(), "pray_slayer".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo.clone());

    let summary = build_encounter_summary(&c, &profile, &lo, "slayer_gob", None, true)
        .expect("offhand staff + enemy passive summary");
    assert!(summary.player_snapshot.max_hit > 0);

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(101);
    let out = simulate_slayer_master_trial_with_config(
        &c,
        &profile,
        "sm_easy",
        SlayerStopCondition::Tasks(2),
        None,
        &CombatSimConfig {
            populate_bracket_cache: false,
            ..Default::default()
        },
        &mut rng,
    );
    assert_eq!(out.deaths, 0);
    assert_eq!(out.tasks_completed, 2);
    for req_id in [
        "slayer_pot",
        "slayer_charm",
        "slayer_extra",
        "slayer_helm",
        "rune_s",
    ] {
        assert!(
            out.required_items.get(req_id).copied().unwrap_or(0) >= 1,
            "slayer master required_items should track {req_id}"
        );
    }
    assert!(out.required_prayer_points >= 3);
    assert!(out.finite_item_debits.contains_key("slayer_extra"));
    assert!(out.items_looted.get("slayer_ration").copied().unwrap_or(0) >= 2);
}

#[test]
fn combat_cache_bracket_debits_finite_ammo_and_consumables() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    // Bow + arrows run with MicroBracketCache populated so cache.rs L661-L667 debits ammo!
    let mut bow = equip_item(
        "fast_bow",
        10,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Bow".into(),
            damage_type: "MelvorBase:Normal".into(),
            elements: vec![],
            required_ammo_type: Some("MelvorBase:Arrows".into()),
        }),
        None,
        None,
    );
    let eq = bow.capabilities.equipment.as_mut().unwrap();
    eq.stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".into(), 60.0);
    eq.stats
        .stats
        .insert("MelvorBase:RangedAttackBonus".into(), 60.0);
    eq.stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1000.0);
    c.items.insert("fast_bow".into(), bow);

    c.items.insert(
        "iron_arrow".into(),
        equip_item(
            "iron_arrow",
            1,
            "MelvorBase:Ammo",
            None,
            None,
            Some("MelvorBase:Arrows"),
        ),
    );
    c.enemies
        .insert("weak_rat".into(), enemy("weak_rat", 5, 1, 1, 0.0, 3000.0));
    c.combat_areas.insert(
        "area_rat".into(),
        combat_area("area_rat", vec!["weak_rat"], 0),
    );

    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 40);
    profile.owned_pool.set_bank_quantity("iron_arrow", 5000);
    profile
        .owned_pool
        .set_consumable_quantity("iron_arrow", 5000);
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "fast_bow".into());
    lo.equipment
        .insert("MelvorBase:Ammo".into(), "iron_arrow".into());
    lo.attack_stance = Some("MelvorBase:Accurate".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo.clone());

    let cache = MicroBracketCache::default();
    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        populate_bracket_cache: true,
        ..Default::default()
    };
    let mut rng1 = Xoshiro256PlusPlus::seed_from_u64(11);
    let out1 = simulate_combat_trial_with_config(
        &c,
        &profile,
        &lo,
        &CombatTarget::Enemy("weak_rat".into()),
        CombatStopCondition::Kills(120),
        Some(&cache),
        &cfg,
        &mut rng1,
    );
    assert_eq!(out1.kills, 120);
    assert!(out1.ammo_consumed >= 120);

    // Second run hits the warm bracket cache and exercises apply_bootstrapped_sample_to_session ammo debit
    let mut rng2 = Xoshiro256PlusPlus::seed_from_u64(22);
    let out2 = simulate_combat_trial_with_config(
        &c,
        &profile,
        &lo,
        &CombatTarget::Enemy("weak_rat".into()),
        CombatStopCondition::Kills(40),
        Some(&cache),
        &cfg,
        &mut rng2,
    );
    assert_eq!(out2.kills, 40);
    assert!(out2.ammo_consumed >= 40);
}

// ============================================================================
// SECTION B: STATS, SKILLS, ARTISAN, GATHERING & GUILD GOALS
// ============================================================================

#[test]
fn stats_rng_context_filters_warnings_and_growing_farming_loadout() {
    // 1. Xoshiro256StarStar::default() (stats.rs L268-L270)
    let mut rng = Xoshiro256StarStar::default();
    let v = rng.next_double();
    assert!((0.0..1.0).contains(&v));

    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills.insert(
        "MelvorBase:Farming".into(),
        skill("MelvorBase:Farming", "Farming", false),
    );
    c.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    c.skills.insert(
        "MelvorBase:Ranching".into(),
        skill("MelvorBase:Ranching", "Ranching", false),
    );

    // Combat area category with bonuses (stats.rs L3436-L3443)
    c.combat_area_categories.insert(
        "cat_elite".into(),
        CombatAreaCategory {
            id: "cat_elite".into(),
            display_name: "Elite".into(),
            icon: String::new(),
            description: None,
            bonuses: Some(bundle(vec![comp_mod(
                "MelvorBase:Character",
                "FlatArmour",
                7.0,
            )])),
        },
    );
    let mut area = combat_area("area_elite", vec![], 0);
    area.category = "cat_elite".into();
    c.combat_areas.insert("area_elite".into(), area);

    // Shop with unknown global stat group + local_context filters (Animal/RanchingAction,
    // Course, Path, Master, SlotType, SlotCategory, Rune, Spell) -> stats.rs L1653-L1820, L2265-L2270
    let mut sp = shop_unlock("shop_filters", 0);
    sp.provides.bonuses = Some(ModifierBundle {
        global: vec![GlobalModifier {
            stat_group: "MelvorBase:BogusUnknownGlobalGroup".into(),
            value: 1.0,
            condition: None,
            scaling: None,
        }],
        component: vec![
            comp_mod_ctx(
                "MelvorBase:RanchingAction",
                "PercentInterval",
                -0.10,
                json!({ "Animal": "cow_a" }),
            ),
            comp_mod_ctx(
                "MelvorBase:AgilityObstacle",
                "FlatInterval",
                -100.0,
                json!({ "Course": "c1", "Path": "p1" }),
            ),
            comp_mod_ctx(
                "MelvorBase:SlayerTasks",
                "PercentTaskLength",
                0.15,
                json!({ "Master": "m1" }),
            ),
            comp_mod_ctx(
                "MelvorBase:Toolbelt",
                "PreservationChance",
                0.05,
                json!({ "SlotType": "st1", "SlotCategory": "sc1" }),
            ),
            comp_mod_ctx(
                "MelvorBase:MagicSpell",
                "RunePreservationChance",
                0.20,
                json!({ "Rune": "r1", "Spell": "sp1" }),
            ),
        ],
        combat_effect: vec![],
    });
    c.shop_purchases.insert("shop_filters".into(), sp);

    // Farming crop providing BonusesWhenGrown while growing -> stats.rs L3585-L3590
    c.farming_categories.insert(
        "fcat".into(),
        FarmingCategory {
            id: "fcat".into(),
            display_name: "Crops".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_compost: true,
            can_water: true,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_plots.insert(
        "fplot1".into(),
        FarmingPlot {
            id: "fplot1".into(),
            display_name: "Plot 1".into(),
            category: "fcat".into(),
            costs: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_recipes.insert(
        "fcrop1".into(),
        FarmingRecipe {
            id: "fcrop1".into(),
            display_name: "Herb".into(),
            icon: String::new(),
            category: "fcat".into(),
            base_experience: 10.0,
            base_interval: 60_000.0,
            product: ItemQty {
                item_id: "herb1".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "seed1".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: Some(bundle(vec![comp_mod(
                "MelvorBase:Character",
                "FlatArmour",
                10.0,
            )])),
            can_water: Some(true),
            can_compost: Some(true),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.toolbelt_slots.insert(
        "MelvorBase:FarmingTool".into(),
        toolbelt_slot("MelvorBase:FarmingTool"),
    );
    c.items.insert(
        "grow_boost_trowel".into(),
        toolbelt_item(
            "grow_boost_trowel",
            "MelvorBase:FarmingTool",
            vec![],
            Some(bundle(vec![comp_mod(
                "MelvorBase:FarmingAction",
                "PercentBonusesWhileGrowing",
                0.50,
            )])),
        ),
    );
    add_sword(&mut c, "plain_sword", 10.0, 2000.0);

    let mut profile = PlayerProfile::default();
    profile.shop_purchases.insert("shop_filters".into(), 1);
    profile.farming.plot_assignments.insert(
        "fplot1".into(),
        FarmingPlotAssignment {
            recipe_id: Some("fcrop1".into()),
            providing_bonuses: false,
            is_growing: Some(true),
            is_watered: true,
            ..Default::default()
        },
    );
    let mut farm_lo = SkillLoadout::default();
    farm_lo
        .toolbelt
        .insert("MelvorBase:FarmingTool".into(), "grow_boost_trowel".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Farming".into(), farm_lo);

    // Query Combat context with non-empty equipment + area_elite so BOTH L3436-L3443 and L3585-L3590 run!
    let mut combat_lo = SkillLoadout::default();
    combat_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "plain_sword".into());
    let mut ctx = ModifierContext::for_combat();
    ctx.combat_area_id = Some("area_elite".into());
    let agg = aggregate_stats(&c, &profile, &combat_lo, &ctx);
    // 7.0 from CombatAreaCategory + 0.50 * 10.0 from growing crop via Farming loadout!
    assert!(
        (agg.component_value("MelvorBase:Character", "FlatArmour") - 12.0).abs() < 1e-9,
        "expected 7 (area category) + 5 (growing crop 50%) = 12 armour"
    );
    assert!(
        agg.unmodeled_modifiers
            .iter()
            .any(|w| w.kind == SchemaWarningKind::UnknownModifier
                && w.key == "MelvorBase:BogusUnknownGlobalGroup"),
        "unknown global stat group must produce UnknownModifier warning"
    );

    // Test matching & non-matching local_context filters (L1653-L1820)
    let mut ranch_ctx = ModifierContext::for_skill("MelvorBase:Ranching");
    ranch_ctx.ranching_animal_id = Some("cow_a".into());
    assert!(
        (aggregate_stats(&c, &profile, &SkillLoadout::default(), &ranch_ctx)
            .component_value("MelvorBase:RanchingAction", "PercentInterval")
            + 0.10)
            .abs()
            < 1e-9
    );
    ranch_ctx.ranching_animal_id = Some("wrong_cow".into());
    assert_eq!(
        aggregate_stats(&c, &profile, &SkillLoadout::default(), &ranch_ctx)
            .component_value("MelvorBase:RanchingAction", "PercentInterval"),
        0.0
    );

    let mut agi_ctx = ModifierContext::for_skill("MelvorBase:Agility");
    agi_ctx.agility_course_id = Some("c1".into());
    agi_ctx.agility_path_id = Some("p1".into());
    assert_eq!(
        aggregate_stats(&c, &profile, &SkillLoadout::default(), &agi_ctx)
            .component_value("MelvorBase:AgilityObstacle", "FlatInterval"),
        -100.0
    );
    agi_ctx.agility_path_id = Some("wrong_p".into());
    assert_eq!(
        aggregate_stats(&c, &profile, &SkillLoadout::default(), &agi_ctx)
            .component_value("MelvorBase:AgilityObstacle", "FlatInterval"),
        0.0
    );

    let mut slayer_ctx = ModifierContext::for_skill("MelvorBase:Slayer");
    slayer_ctx.slayer_master_id = Some("m1".into());
    assert!(
        (aggregate_stats(&c, &profile, &SkillLoadout::default(), &slayer_ctx)
            .component_value("MelvorBase:SlayerTasks", "PercentTaskLength")
            - 0.15)
            .abs()
            < 1e-9
    );
    let mut tb_ctx = ModifierContext::for_combat();
    tb_ctx.slot_type = Some("st1".into());
    tb_ctx.slot_category = Some("sc1".into());
    assert!(
        (aggregate_stats(&c, &profile, &SkillLoadout::default(), &tb_ctx)
            .component_value("MelvorBase:Toolbelt", "PreservationChance")
            - 0.05)
            .abs()
            < 1e-9
    );
    let mut spell_ctx = ModifierContext::for_combat();
    spell_ctx.rune_id = Some("r1".into());
    spell_ctx.spell_id = Some("sp1".into());
    assert!(
        (aggregate_stats(&c, &profile, &SkillLoadout::default(), &spell_ctx)
            .component_value("MelvorBase:MagicSpell", "RunePreservationChance")
            - 0.20)
            .abs()
            < 1e-9
    );

    // populate_profile_bonus_events with skill_id: None falling back to ctx.skill_id (combat skill -> MelvorBase:Combat, L2405-L2410)
    profile.active_rare_bonus_events.insert(
        "MelvorBase:Combat".into(),
        ActiveRareBonusEvent {
            event_id: "rare_combat_ev".into(),
            is_activated: true,
            charges_left: 5,
        },
    );
    let mut atk_ctx = ModifierContext::for_skill("MelvorBase:Attack");
    populate_profile_bonus_events(&mut atk_ctx, &profile, None);
    assert_eq!(
        atk_ctx.active_rare_bonus_events,
        vec!["rare_combat_ev".to_string()]
    );
}

#[test]
fn skills_serde_defaults_herblore_interval_fishing_junk_gp_and_guild_goals() {
    // 1. SkillSimConfig serde defaults (skills/mod.rs L36-L46)
    let sim_cfg: SkillSimConfig = serde_json::from_str(r#"{"stop_condition":{"Actions":1}}"#)
        .expect("SkillSimConfig defaults");
    assert_eq!(sim_cfg.max_duration_hours, 10_000.0);
    assert!(sim_cfg.stop_on_death);
    assert!(sim_cfg.skill_level_cap >= 99);

    // 2. compute_herblore_total_interval_ms (skills/artisan.rs L664-L671)
    assert_eq!(
        compute_herblore_total_interval_ms(1000.0, 2000.0, 1500.0, 500.0),
        1000.0 + 2000.0 + 1500.0 + 500.0 * 10.0
    );

    // 3. Fishing junk converted to GP (skills/gathering.rs L817-L822)
    let mut c = GameCatalog::default();
    for (id, name) in [
        ("MelvorBase:Fishing", "Fishing"),
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Herblore", "Herblore"),
        ("MelvorBase:Thieving", "Thieving"),
        ("MelvorBase:Agility", "Agility"),
        ("MelvorBase:Astrology", "Astrology"),
        ("MelvorBase:Hitpoints", "Hitpoints"),
    ] {
        c.skills
            .insert(id.into(), skill(id, name, id == "MelvorBase:Hitpoints"));
    }
    c.items
        .insert("old_boot".into(), item("old_boot", 100, Default::default()));
    c.fishing_recipes.insert(
        "fish_junk_spot".into(),
        FishingRecipe {
            id: "fish_junk_spot".into(),
            display_name: "Junk Spot".into(),
            icon: String::new(),
            location: "pond".into(),
            subcategory: None,
            base_experience: 10.0,
            base_min_interval: 1000.0,
            base_max_interval: 1000.0,
            fish_chance: 0.0, // 100% junk!
            junk_item: Some("old_boot".into()),
            random_products: vec![],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut junk_gp_shop = shop_unlock("shop_junk_gp", 0);
    junk_gp_shop.provides.bonuses = Some(bundle(vec![comp_mod(
        "MelvorBase:FishingAction",
        "JunkToGP",
        0.50,
    )]));
    c.shop_purchases.insert("shop_junk_gp".into(), junk_gp_shop);

    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 50);
    profile.shop_purchases.insert("shop_junk_gp".into(), 1);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(5);
    let fish_out = simulate_skill_trial(
        &c,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Fishing {
            recipe_id: "fish_junk_spot".into(),
            priority_product_id: None,
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(10),
            ..Default::default()
        },
        &mut rng,
    );
    assert_eq!(fish_out.actions_completed, 10);
    assert!(
        fish_out.currency_gained.get(GP).copied().unwrap_or(0) >= 500,
        "10 boots * 100 GP * 0.50 JunkToGP must yield >= 500 GP"
    );

    // 4. Guild goal types in skills/mod.rs (Woodcutting L2027-L2030, Herblore L2144-L2147,
    //    Thieving L2197-L2203, Agility/Astrology L2216-L2226)
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    c.items
        .insert("log1".into(), item("log1", 2, Default::default()));
    c.woodcutting_recipes.insert(
        "tree1".into(),
        WoodcuttingRecipe {
            id: "tree1".into(),
            display_name: "Tree 1".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "log1".into(),
                quantity: 1,
            },
            base_max_health: 20,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut wc_shop = shop_unlock("shop_wc_procs", 0);
    wc_shop.provides.bonuses = Some(bundle(vec![
        comp_mod("MelvorBase:WoodcuttingAction", "DoubleDamageChance", 1.0),
        comp_mod("MelvorBase:WoodcuttingAction", "InstantCutChance", 0.5),
    ]));
    c.shop_purchases.insert("shop_wc_procs".into(), wc_shop);
    profile.shop_purchases.insert("shop_wc_procs".into(), 1);

    for (tid, sid, g) in [
        (
            "t_wc_dd",
            "MelvorBase:Woodcutting",
            json!({ "Type": "MelvorBase:WoodcuttingDealDoubleDamage", "Data": { "Recipe": "tree1", "MaxProgress": 100 } }),
        ),
        (
            "t_wc_ic",
            "MelvorBase:Woodcutting",
            json!({ "Type": "MelvorBase:WoodcuttingInstantCut", "Data": { "Recipe": "tree1", "MaxProgress": 100 } }),
        ),
        (
            "t_wc_wrong",
            "MelvorBase:Woodcutting",
            json!({ "Type": "MelvorBase:WoodcuttingInstantCut", "Data": { "Recipe": "other_tree", "MaxProgress": 100 } }),
        ),
    ] {
        c.mastery_guild_tasks
            .insert(tid.into(), guild_task(tid, sid, g));
    }

    let wc_out = simulate_skill_trial(
        &c,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Woodcutting {
            recipe_id: "tree1".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(20),
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(9),
    );
    assert!(
        wc_out
            .mastery_increments
            .get("t_wc_dd")
            .copied()
            .unwrap_or(0)
            > 0
    );
    assert!(
        wc_out
            .mastery_increments
            .get("t_wc_ic")
            .copied()
            .unwrap_or(0)
            > 0
    );
    assert_eq!(
        wc_out
            .mastery_increments
            .get("t_wc_wrong")
            .copied()
            .unwrap_or(0),
        0
    );

    // Herblore guild tasks (HerbloreBrewPotionTimes, HerbloreBrewPotionCategory, HerbloreBrewPotionGroup)
    c.items
        .insert("pot_out".into(), item("pot_out", 5, Default::default()));
    c.herblore_recipes.insert(
        "herb_rec".into(),
        HerbloreRecipe {
            id: "herb_rec".into(),
            display_name: "Potion".into(),
            icon: String::new(),
            category: Some("hcat".into()),
            subcategory: None,
            potion_group: Some("hgrp".into()),
            potency: Some("MelvorBase:Potency1".into()),
            potion_class: None,
            base_experience: 10.0,
            base_preparing_interval: 500.0,
            base_heating_interval: 500.0,
            base_stirring_interval: 500.0,
            base_bottling_interval: 500.0,
            ingredients: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "pot_out".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    for (tid, g) in [
        (
            "t_herb_times",
            json!({ "Type": "MelvorBase:HerbloreBrewPotionTimes", "Data": { "Recipe": "herb_rec", "MaxProgress": 100 } }),
        ),
        (
            "t_herb_cat",
            json!({ "Type": "MelvorBase:HerbloreBrewPotionCategory", "Data": { "Category": "hcat", "MaxProgress": 100 } }),
        ),
        (
            "t_herb_grp",
            json!({ "Type": "MelvorBase:HerbloreBrewPotionGroup", "Data": { "PotionGroup": "hgrp", "MaxProgress": 100 } }),
        ),
        (
            "t_herb_wrong",
            json!({ "Type": "MelvorBase:HerbloreBrewPotionTimes", "Data": { "Recipe": "other", "MaxProgress": 100 } }),
        ),
    ] {
        c.mastery_guild_tasks
            .insert(tid.into(), guild_task(tid, "MelvorBase:Herblore", g));
    }
    let herb_out = simulate_skill_trial(
        &c,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Herblore {
            recipe_id: "herb_rec".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(2),
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(10),
    );
    assert_eq!(
        herb_out.mastery_increments.get("t_herb_times").copied(),
        Some(2)
    );
    assert!(
        herb_out
            .mastery_increments
            .get("t_herb_cat")
            .copied()
            .unwrap_or(0)
            >= 2
    );
    assert!(
        herb_out
            .mastery_increments
            .get("t_herb_grp")
            .copied()
            .unwrap_or(0)
            >= 2
    );
    assert_eq!(
        herb_out
            .mastery_increments
            .get("t_herb_wrong")
            .copied()
            .unwrap_or(0),
        0
    );

    // Thieving guild tasks (ThievingPickpocketTarget, ThievingPickpocketTargetType)
    c.thieving_recipes.insert(
        "thief_npc".into(),
        ThievingRecipe {
            id: "thief_npc".into(),
            display_name: "Man".into(),
            icon: String::new(),
            category: "loc_town".into(),
            recipe_type: Some("citizen".into()),
            base_experience: 10.0,
            base_interval: 1000.0,
            stages: 1,
            damage: 1,
            perception: 1.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 0.0,
            common_drop_table: vec![],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![],
            display_requirements: vec![],
        },
    );
    for (tid, g) in [
        (
            "t_thief_tgt",
            json!({ "Type": "MelvorBase:ThievingPickpocketTarget", "Data": { "Target": "thief_npc", "MaxProgress": 100 } }),
        ),
        (
            "t_thief_type",
            json!({ "Type": "MelvorBase:ThievingPickpocketTargetType", "Data": { "TargetType": "citizen", "Location": "loc_town", "MaxProgress": 100 } }),
        ),
        (
            "t_thief_wrong",
            json!({ "Type": "MelvorBase:ThievingPickpocketTargetType", "Data": { "TargetType": "noble", "MaxProgress": 100 } }),
        ),
    ] {
        c.mastery_guild_tasks
            .insert(tid.into(), guild_task(tid, "MelvorBase:Thieving", g));
    }
    let thief_out = simulate_skill_trial(
        &c,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Thieving {
            recipe_id: "thief_npc".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(5),
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(11),
    );
    assert_eq!(
        thief_out.mastery_increments.get("t_thief_tgt").copied(),
        Some(5)
    );
    assert_eq!(
        thief_out.mastery_increments.get("t_thief_type").copied(),
        Some(5)
    );
    assert_eq!(
        thief_out
            .mastery_increments
            .get("t_thief_wrong")
            .copied()
            .unwrap_or(0),
        0
    );

    // Agility guild task (AgilityCompleteCourse)
    simple_agility_course(&mut c, "course_g", "obs_g", "tech_g", 10.0);
    c.mastery_guild_tasks.insert(
        "t_agi_c".into(),
        guild_task(
            "t_agi_c",
            "MelvorBase:Agility",
            json!({ "Type": "MelvorBase:AgilityCompleteCourse", "Data": { "Course": "course_g", "MaxProgress": 100 } }),
        ),
    );
    c.mastery_guild_tasks.insert(
        "t_agi_wrong".into(),
        guild_task(
            "t_agi_wrong",
            "MelvorBase:Agility",
            json!({ "Type": "MelvorBase:AgilityCompleteCourse", "Data": { "Course": "other_c", "MaxProgress": 100 } }),
        ),
    );
    let agi_out = simulate_skill_trial(
        &c,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Agility {
            course_id: "course_g".into(),
            path_id: "course_g_path".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(3),
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(12),
    );
    assert_eq!(agi_out.mastery_increments.get("t_agi_c").copied(), Some(3));
    assert_eq!(
        agi_out
            .mastery_increments
            .get("t_agi_wrong")
            .copied()
            .unwrap_or(0),
        0
    );
}

// ============================================================================
// SECTION C: PLANNER SEARCH, SUPPLIES, PURCHASES, COMBAT, LEDGER & MASTERY
// ============================================================================

#[test]
fn planner_search_afk_gate_pinned_method_and_slayer_fallback() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    c.skills.insert(
        "MelvorBase:Firemaking".into(),
        skill("MelvorBase:Firemaking", "Firemaking", false),
    );
    c.items
        .insert("log_a".into(), item("log_a", 5, Default::default()));
    c.woodcutting_recipes.insert(
        "wc_basic".into(),
        WoodcuttingRecipe {
            id: "wc_basic".into(),
            display_name: "Basic Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 120.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "log_a".into(),
                quantity: 1,
            },
            base_max_health: 5,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Pinned Woodcutting tree gated by a shop purchase AND Firemaking level 2!
    c.shop_purchases
        .insert("shop_axe".into(), shop_unlock("shop_axe", 5));
    c.woodcutting_recipes.insert(
        "wc_gated".into(),
        WoodcuttingRecipe {
            id: "wc_gated".into(),
            display_name: "Gated Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 250.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "log_a".into(),
                quantity: 1,
            },
            base_max_health: 5,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![req_shop("shop_axe"), req_level("MelvorBase:Firemaking", 2)],
            display_requirements: vec![],
        },
    );
    c.firemaking_recipes.insert(
        "fm_basic".into(),
        FiremakingRecipe {
            id: "fm_basic".into(),
            display_name: "Burn Basic".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 150.0,
            base_interval: 1000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "log_a".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![],
            currency_reward: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Slayer master for Slayer skill training fallback (planner/search.rs L1199-L1228)
    add_sword(&mut c, "slay_blade", 80.0, 1000.0);
    c.enemies
        .insert("slay_imp".into(), enemy("slay_imp", 6, 1, 1, 0.0, 3000.0));
    c.combat_areas.insert(
        "area_imp".into(),
        combat_area("area_imp", vec!["slay_imp"], 0),
    );
    c.slayer_masters.insert(
        "sm_novice".into(),
        slayer_master("sm_novice", vec!["area_imp"], vec![]),
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    // 1. Pinned method with unmet ShopPurchase + cross-skill Level + non-continuous AFK schedule
    //    hits BOTH search.rs L665-L677 (non-continuous AFK gate calibration) and L924-L934 (pinned gate)!
    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 1);
    profile.owned_pool.set_currency(GP, 100);
    profile.owned_pool.set_bank_quantity("log_a", 50);
    profile.owned_pool.set_consumable_quantity("log_a", 50);
    profile.afk_schedule = AfkSchedule::SingleWindow {
        hours: 4.0,
        offline_cap_hours: None,
    };

    let runner = SimRunner::new(Arc::new(c.clone()), PlayerProfile::default());
    let report = plan_route(
        &runner,
        &PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Level {
                skill_id: "MelvorBase:Woodcutting".into(),
                level: 2,
                pin: Some(ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
                    recipe_id: "wc_gated".into(),
                })),
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::default(),
    )
    .expect("pinned gated WC plan succeeds");
    assert!(
        report.fastest.is_some(),
        "pinned gated method with AFK schedule should produce a valid route"
    );

    // 2. Slayer level goal -> exercises SlayerMaster fallback scoring in planner/search.rs L1199-L1228
    let mut slay_profile = PlayerProfile::default();
    set_all_levels(&c, &mut slay_profile, 30);
    slay_profile.set_skill_level("MelvorBase:Slayer", 1);
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "slay_blade".into());
    slay_profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo);

    let slay_report = plan_route(
        &runner,
        &PlannerRequest {
            profile: slay_profile,
            goal: Goal::Level {
                skill_id: "MelvorBase:Slayer".into(),
                level: 2,
                pin: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::default(),
    )
    .expect("Slayer level 2 plan succeeds");
    let fastest = slay_report.fastest.expect("Slayer route found");
    assert!(fastest.hours > 0.0);
}

#[test]
fn planner_search_hunting_locked_kits_and_deep_combat_pricing() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills.insert(
        "MelvorBase:Hunting".into(),
        skill("MelvorBase:Hunting", "Hunting", false),
    );
    c.skills.insert(
        "MelvorBase:Crafting".into(),
        skill("MelvorBase:Crafting", "Crafting", false),
    );

    // Hunting trap whose ONLY source is a level-locked Crafting recipe -> hits search.rs L1073-L1106 & L1140-L1146!
    c.items.insert(
        "snare_trap".into(),
        item(
            "snare_trap",
            5,
            ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "MelvorBase:Snare".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.items
        .insert("fur".into(), item("fur", 5, Default::default()));
    c.artisan_recipes.insert(
        "craft_snare".into(),
        ArtisanRecipe {
            id: "craft_snare".into(),
            skill_id: "MelvorBase:Crafting".into(),
            display_name: "Craft Snare".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "snare_trap".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![req_level("MelvorBase:Crafting", 5)],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c.hunting_animals.insert(
        "rabbit".into(),
        HuntingAnimal {
            id: "rabbit".into(),
            display_name: "Rabbit".into(),
            icon: String::new(),
            location: "forest".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: Some("MelvorBase:Snare".into()),
            base_experience: 100.0,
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
                item_id: "fur".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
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

    // Deep combat pricing setup (search.rs L1433-L1455): food sold in shop, player has 0 food in bank
    add_sword(&mut c, "iron_sword", 40.0, 1200.0);
    add_food(&mut c, "shop_bread", 40, None);
    c.shop_purchases.insert(
        "buy_bread".into(),
        shop_selling("buy_bread", "shop_bread", 5),
    );
    c.enemies
        .insert("boar".into(), enemy("boar", 15, 10, 10, 10.0, 1800.0));
    c.combat_areas.insert(
        "area_boar".into(),
        combat_area("area_boar", vec!["boar"], 0),
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let runner = SimRunner::new(Arc::new(c.clone()), PlayerProfile::default());

    // 1. Hunting goal with 0 traps in bank and level-locked trap recipe (Crafting 1 < 5)
    let mut h_profile = PlayerProfile::default();
    set_all_levels(&c, &mut h_profile, 1);
    let h_rep = plan_route(
        &runner,
        &PlannerRequest {
            profile: h_profile,
            goal: Goal::Level {
                skill_id: "MelvorBase:Hunting".into(),
                level: 2,
                pin: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::default(),
    )
    .expect("Hunting level 2 returns report with rejected reason");
    assert!(h_rep.fastest.is_none());
    assert!(
        h_rep
            .rejected
            .iter()
            .any(|r| r.contains("snare_trap requires Crafting Level 5")),
        "unexpected rejected reasons: {:?}",
        h_rep.rejected
    );

    // 2. Deep combat goal with 0 food in bank & GP to buy food -> hits deep `price` closure (L1433-L1455)
    let mut c_profile = PlayerProfile::default();
    set_all_levels(&c, &mut c_profile, 30);
    add_autoeat_shop(&mut c, &mut c_profile, 0.4, 1.0);
    c_profile.owned_pool.set_currency(GP, 100_000);
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "iron_sword".into());
    lo.food = Some(ConsumableSlotConfig::new(
        "shop_bread",
        DepletionMode::Deplete,
    ));
    c_profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo);
    c.acquisition_index = AcquisitionIndex::build(&c);
    let runner2 = SimRunner::new(Arc::new(c), PlayerProfile::default());
    let report = plan_route(
        &runner2,
        &PlannerRequest {
            profile: c_profile,
            goal: Goal::Combat {
                target: CombatTarget::Enemy("boar".into()),
                duration_hours: Some(0.25),
                loadout_override: None,
                fighting_slayer_task: false,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
        &SimJobToken::default(),
    )
    .expect("deep combat plan succeeds");
    assert!(report.fastest.is_some());
    assert!(!report.combat.is_empty());
}

#[test]
fn planner_combat_owned_preset_mismatched_ammo_rewrite() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    add_sword(&mut c, "base_sword", 25.0, 2000.0);

    let mut bow = equip_item(
        "owned_bow",
        20,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Bow".into(),
            damage_type: "MelvorBase:Normal".into(),
            elements: vec![],
            required_ammo_type: Some("MelvorBase:Arrows".into()),
        }),
        None,
        None,
    );
    let beq = bow.capabilities.equipment.as_mut().unwrap();
    beq.stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".into(), 60.0);
    beq.stats
        .stats
        .insert("MelvorBase:RangedAttackBonus".into(), 60.0);
    beq.stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1200.0);
    c.items.insert("owned_bow".into(), bow);

    let mut good_arrow = equip_item(
        "steel_arrow",
        2,
        "MelvorBase:Ammo",
        None,
        None,
        Some("MelvorBase:Arrows"),
    );
    good_arrow
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".into(), 15.0);
    c.items.insert("steel_arrow".into(), good_arrow);

    c.items.insert(
        "stale_bolt".into(),
        equip_item(
            "stale_bolt",
            1,
            "MelvorBase:Ammo",
            None,
            None,
            Some("MelvorBase:Bolts"),
        ),
    );
    c.enemies
        .insert("dummy".into(), enemy("dummy", 10, 1, 1, 0.0, 3000.0));
    c.combat_areas
        .insert("area_d".into(), combat_area("area_d", vec!["dummy"], 0));

    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 40);
    profile.owned_pool.set_bank_quantity("owned_bow", 1);
    profile.owned_pool.set_bank_quantity("steel_arrow", 5000);
    profile
        .owned_pool
        .set_consumable_quantity("steel_arrow", 5000);

    // Key trigger for planner/combat.rs L1564-L1567:
    // Base Melee loadout has `loadout.ammo = Some(stale_bolt)` while owned Ranged preset
    // equips `steel_arrow` in `equipment[AMMO]` -> `slot.item_id != *ammo`!
    let mut base_lo = SkillLoadout::default();
    base_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "base_sword".into());
    base_lo.attack_stance = Some("MelvorBase:Stab".into());
    base_lo.ammo = Some(ConsumableSlotConfig::new(
        "stale_bolt",
        DepletionMode::Deplete,
    ));
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), base_lo);

    let req = CombatBlockRequest {
        target: CombatTarget::Enemy("dummy".into()),
        duration_hours: Some(0.1),
        trials: 4,
        include_owned_alternatives: true,
        ..Default::default()
    };
    let report = plan_combat_block(&c, &profile, &req, &SimJobToken::default())
        .expect("combat block with owned alternatives succeeds");
    let ranged = report
        .candidates
        .iter()
        .find(|cand| {
            cand.loadout
                .equipment
                .get("MelvorBase:Weapon")
                .map(String::as_str)
                == Some("owned_bow")
        })
        .expect("owned Ranged preset must be included");
    assert_eq!(
        ranged.loadout.ammo.as_ref().map(|a| a.item_id.as_str()),
        Some("steel_arrow"),
        "mismatched base ammo slot must be rewritten to steel_arrow"
    );
}

#[test]
fn planner_purchases_agility_shortcut_thieving_distraction_and_unrelated_area_shop() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    c.skills.insert(
        "MelvorBase:Thieving".into(),
        skill("MelvorBase:Thieving", "Thieving", false),
    );

    // 1. Agility course with an obstacle having shortcut_costs -> hits purchases.rs L332-L336, L579-L590, L734-L744!
    simple_agility_course(&mut c, "c_short", "obs_short", "tech_short", 10.0);
    c.agility_obstacles
        .get_mut("obs_short")
        .unwrap()
        .shortcut_costs = Some(CostBundle {
        items: vec![],
        currencies: vec![CurrencyQty {
            currency_id: GP.into(),
            quantity: 10,
        }],
    });
    c.agility_course_paths
        .get_mut("c_short_path")
        .unwrap()
        .base_experience = 80.0;

    // 2. Thieving distraction gated by a shop purchase -> hits purchases.rs L572-L574, L797-L803!
    c.shop_purchases
        .insert("shop_dist".into(), shop_unlock("shop_dist", 10));
    c.thieving_distractions.insert(
        "dist_coin".into(),
        ThievingDistraction {
            id: "dist_coin".into(),
            display_name: "Coin Toss".into(),
            bonuses: vec![comp_mod(
                "MelvorBase:ThievingAction",
                "FlatInterval",
                -300.0,
            )],
            requirements: vec![req_shop("shop_dist")],
            linked_shop_purchase: Some("shop_dist".into()),
        },
    );
    c.thieving_recipes.insert(
        "thief_target".into(),
        ThievingRecipe {
            id: "thief_target".into(),
            display_name: "Target".into(),
            icon: String::new(),
            category: "loc1".into(),
            recipe_type: None,
            base_experience: 60.0,
            base_interval: 1500.0,
            stages: 1,
            damage: 1,
            perception: 1.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 0.0,
            common_drop_table: vec![],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![],
            display_requirements: vec![],
        },
    );

    // 3. Shop purchase whose bonuses ONLY target a DIFFERENT combat area -> hits purchases.rs L312-L316!
    add_sword(&mut c, "club", 40.0, 1200.0);
    add_food(&mut c, "cb_bread", 100, None);
    c.enemies
        .insert("e1".into(), enemy("e1", 10, 1, 1, 0.0, 3000.0));
    c.combat_areas
        .insert("area_1".into(), combat_area("area_1", vec!["e1"], 0));
    c.combat_areas
        .insert("area_2".into(), combat_area("area_2", vec![], 0));
    let mut wrong_area_shop = shop_unlock("shop_area2", 5);
    wrong_area_shop.provides.bonuses = Some(bundle(vec![comp_mod_ctx(
        "MelvorBase:CombatAreas",
        "FlatLight",
        5.0,
        json!({ "Area": "area_2" }),
    )]));
    c.shop_purchases
        .insert("shop_area2".into(), wrong_area_shop);
    c.acquisition_index = AcquisitionIndex::build(&c);

    let runner = SimRunner::new(Arc::new(c.clone()), PlayerProfile::default());

    // Run Agility goal with max_upgrades = 1 to trigger Shortcut candidate discovery, scoring & execution
    let mut agi_profile = PlayerProfile::default();
    set_all_levels(&c, &mut agi_profile, 10);
    agi_profile.set_skill_level("MelvorBase:Agility", 1);
    agi_profile.owned_pool.set_currency(GP, 1000);
    let agi_report = plan_route(
        &runner,
        &PlannerRequest {
            profile: agi_profile,
            goal: Goal::Level {
                skill_id: "MelvorBase:Agility".into(),
                level: 3,
                pin: None,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::default(),
    )
    .expect("Agility shortcut plan succeeds");
    assert!(agi_report.fastest.is_some());

    // Run Thieving goal with max_upgrades = 1 to trigger Distraction purchase discovery & execution
    let mut th_profile = PlayerProfile::default();
    set_all_levels(&c, &mut th_profile, 20);
    th_profile.set_skill_level("MelvorBase:Thieving", 1);
    th_profile.owned_pool.set_currency(GP, 1000);
    let th_report = plan_route(
        &runner,
        &PlannerRequest {
            profile: th_profile,
            goal: Goal::Level {
                skill_id: "MelvorBase:Thieving".into(),
                level: 3,
                pin: None,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::default(),
    )
    .expect("Thieving distraction plan succeeds");
    assert!(th_report.fastest.is_some());

    // Run Combat goal in area_1 with max_upgrades = 1 so shop_area2 hits the unrelated-area filter
    let mut cb_profile = PlayerProfile::default();
    set_all_levels(&c, &mut cb_profile, 20);
    cb_profile.owned_pool.set_currency(GP, 1000);
    cb_profile.owned_pool.set_bank_quantity("cb_bread", 500);
    cb_profile
        .owned_pool
        .set_consumable_quantity("cb_bread", 500);
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "club".into());
    lo.food = Some(ConsumableSlotConfig::new(
        "cb_bread",
        DepletionMode::Deplete,
    ));
    cb_profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo);
    let cb_report = plan_route(
        &runner,
        &PlannerRequest {
            profile: cb_profile,
            goal: Goal::Combat {
                target: CombatTarget::EnemyInArea {
                    enemy_id: "e1".into(),
                    area_id: "area_1".into(),
                },
                duration_hours: Some(0.25),
                loadout_override: None,
                fighting_slayer_task: false,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::default(),
    )
    .expect("Combat area_1 plan succeeds");
    assert!(cb_report.fastest.is_some());
}

#[test]
fn planner_ledger_guard_errors_and_mastery_rank_rewards() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    c.currencies.insert(GP.into(), cov_fixtures::currency(GP));
    c.items
        .insert("oak_log".into(), item("oak_log", 5, Default::default()));
    c.items.insert(
        "guild_prize".into(),
        item("guild_prize", 50, Default::default()),
    );
    c.woodcutting_recipes.insert(
        "wc_oak".into(),
        WoodcuttingRecipe {
            id: "wc_oak".into(),
            display_name: "Oak".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "oak_log".into(),
                quantity: 1,
            },
            base_max_health: 5,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    add_rank(&mut c, "MelvorBase:Woodcutting", "wc_r1", 0.5);
    c.mastery_guild_tasks.insert(
        "wc_t1".into(),
        guild_task(
            "wc_t1",
            "MelvorBase:Woodcutting",
            json!({
                "Type": "MelvorBase:WoodcuttingCutTree",
                "Data": { "Recipe": "wc_oak", "MaxProgress": 2 }
            }),
        ),
    );
    // MasteryGuildBonus with both item AND currency rewards -> planner/mastery.rs L498-L505!
    c.mastery_guild_bonuses.insert(
        "wc_bonus_r1".into(),
        MasteryGuildBonus {
            id: "wc_bonus_r1".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            display_name: "Rank 1 Bonus".into(),
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                items: vec![ItemQty {
                    item_id: "guild_prize".into(),
                    quantity: 3,
                }],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 500,
                }],
                bonuses: None,
            },
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::MasteryGuildRank {
                    skill_id: "MelvorBase:Woodcutting".into(),
                    rank_id: "wc_r1".into(),
                },
            }],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 10);
    profile.owned_pool.set_consumable_quantity("guild_prize", 1);

    // 1. Ledger::apply_chain error guards: MaxFromStock & preview_locked (planner/ledger.rs L575-L582)
    let mut ledger = Ledger::new(profile.clone(), AfkSchedule::Continuous);
    let token = SimJobToken::default();

    let mut req_max = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "oak_log".into(),
        },
    );
    req_max.mode = CalcMode::MaxFromStock;
    let err_max = ledger
        .apply_chain(&c, &req_max, None, 1, &token)
        .expect_err("MaxFromStock must be rejected by planner replay");
    assert!(matches!(err_max, SimError::InvalidTarget(_)));

    let mut req_prev = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "oak_log".into(),
        },
    );
    req_prev.mode = CalcMode::TargetQuantity(5);
    req_prev.preview_locked = true;
    let err_prev = ledger
        .apply_chain(&c, &req_prev, None, 1, &token)
        .expect_err("preview_locked must be rejected by planner replay");
    assert!(matches!(err_prev, SimError::InvalidTarget(_)));

    // 2. Mastery goal reaching rank wc_r1 awards guild_prize (items + consumables) & 500 GP (planner/mastery.rs L498-L505)
    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());
    let m_report = plan_route(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Woodcutting".into(),
                rank_id: Some("wc_r1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &token,
    )
    .expect("WC mastery rank 1 plan succeeds");
    assert!(m_report.fastest.is_some());
}

#[test]
fn planner_next_shared_tool_payback_and_ranching_pet_mastery() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    c.skills.insert(
        "MelvorBase:Mining".into(),
        skill("MelvorBase:Mining", "Mining", false),
    );
    c.skills.insert(
        "MelvorBase:Ranching".into(),
        skill("MelvorBase:Ranching", "Ranching", false),
    );
    c.currencies.insert(GP.into(), cov_fixtures::currency(GP));
    c.items
        .insert("log_x".into(), item("log_x", 5, Default::default()));
    c.items
        .insert("ore_x".into(), item("ore_x", 5, Default::default()));
    c.items
        .insert("milk_x".into(), item("milk_x", 5, Default::default()));

    // Non-depleting tool that speeds up BOTH Woodcutting and Mining -> hits payback.rs L475-L484!
    c.toolbelt_slots.insert(
        "MelvorBase:MultiTool".into(),
        toolbelt_slot("MelvorBase:MultiTool"),
    );
    c.items.insert(
        "omni_charm".into(),
        item(
            "omni_charm",
            10,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:MultiTool".into(),
                    can_equip_quantity: false,
                    requirements: vec![],
                    bonuses: Some(bundle(vec![
                        comp_mod("MelvorBase:WoodcuttingAction", "FlatInterval", -300.0),
                        comp_mod("MelvorBase:MiningAction", "FlatInterval", -300.0),
                    ])),
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.shop_purchases.insert(
        "buy_omni".into(),
        shop_selling("buy_omni", "omni_charm", 20),
    );

    c.woodcutting_recipes.insert(
        "wc_t".into(),
        WoodcuttingRecipe {
            id: "wc_t".into(),
            display_name: "Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 40.0,
            base_interval: 1500.0,
            product: ItemQty {
                item_id: "log_x".into(),
                quantity: 1,
            },
            base_max_health: 5,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mining_recipes.insert(
        "mine_r".into(),
        MiningRecipe {
            id: "mine_r".into(),
            display_name: "Rock".into(),
            icon: String::new(),
            category: Some("ore".into()),
            subcategory: None,
            base_experience: 40.0,
            base_interval: 1500.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "ore_x".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Ranching pet mastery goal -> hits planner/mastery/passive.rs & planner/search/pens.rs L239-L246!
    c.ranching_lands.insert(
        "land1".into(),
        RanchingLand {
            id: "land1".into(),
            display_name: "Pasture".into(),
            icon: String::new(),
            costs: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_enclosures.insert(
        "enc1".into(),
        RanchingEnclosure {
            id: "enc1".into(),
            display_name: "Small Pen".into(),
            icon: String::new(),
            category: None,
            animals: vec!["sheep".into()],
            animal_limit: 2,
            costs: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_animals.insert(
        "sheep".into(),
        RanchingAnimal {
            id: "sheep".into(),
            display_name: "Sheep".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 20.0,
            purchase_costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 5,
                }],
            },
            base_variant_interval: 60_000.0,
            lifespan_interval: 3_600_000.0,
            product_interval: 600_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "milk_x".into(),
                quantity: 1,
            }],
            eats: vec![],
            treats: vec![],
            requires_pets: true,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    add_rank(&mut c, "MelvorBase:Ranching", "ranch_r1", 0.5);
    c.mastery_guild_tasks.insert(
        "ranch_pet_task".into(),
        guild_task(
            "ranch_pet_task",
            "MelvorBase:Ranching",
            json!({
                "Type": "MelvorBase:RanchingPetAnimal",
                "Data": { "MaxProgress": 1 }
            }),
        ),
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let runner = SimRunner::new(Arc::new(c.clone()), PlayerProfile::default());
    let token = SimJobToken::default();

    // 1. Goal::Next with shared omni_charm across WC & Mining (payback.rs L475-L484)
    let mut next_prof = PlayerProfile::default();
    next_prof.set_skill_level("MelvorBase:Woodcutting", 95);
    next_prof.set_skill_level("MelvorBase:Mining", 95);
    next_prof.set_skill_level("MelvorBase:Ranching", 99);
    next_prof.owned_pool.set_currency(GP, 5000);
    let next_report = plan_route(
        &runner,
        &PlannerRequest {
            profile: next_prof,
            goal: Goal::Next {},
            max_upgrades: 2,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &token,
    )
    .expect("Goal::Next with shared tool succeeds");
    assert!(next_report.fastest.is_some());
    assert!(next_report.next.is_some());

    // 2. Ranching Pet mastery goal (pens.rs L239-L246 & mastery/passive.rs pet warning)
    let mut ranch_prof = PlayerProfile::default();
    set_all_levels(&c, &mut ranch_prof, 10);
    ranch_prof.owned_pool.set_currency(GP, 5000);
    ranch_prof.ranching.unlocked_lands.insert("land1".into());
    ranch_prof.ranching.enclosures.insert(
        "land1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "enc1".into(),
            active_upgrades: Default::default(),
            animals: vec![],
            auto_buy_animals: Default::default(),
        },
    );
    ranch_prof.afk_schedule = AfkSchedule::SingleWindow {
        hours: 0.25,
        offline_cap_hours: None,
    };
    let ranch_report = plan_route(
        &runner,
        &PlannerRequest {
            profile: ranch_prof,
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Ranching".into(),
                rank_id: Some("ranch_r1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &token,
    )
    .expect("Ranching pet mastery succeeds");
    assert!(ranch_report.fastest.is_some());
}

// ============================================================================
// SECTION D: SWEEP OF REMAINING COMBAT, SKILL & PLANNER EDGE SPANS
// ============================================================================

#[test]
fn combat_prayer_depletion_dungeon_waves_cache_runes_and_effect_bindings() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);

    // 1. combat/effects.rs L26-L29 & L375-L377: CombatSide::component_name + OnAttack/FoodEaten bindings
    assert_eq!(CombatSide::Player.component_name(), "Player");
    assert_eq!(CombatSide::Enemy.component_name(), "Enemy");
    c.damage_over_time_effects
        .insert("eff_bind".into(), empty_effect_def("eff_bind", false));
    for (sub_name, expected) in [
        ("OnAttack", OnAttackSubTrigger::OnAttack),
        ("OnFirstAttack", OnAttackSubTrigger::OnFirstAttack),
        ("OnHit", OnAttackSubTrigger::OnHit),
        ("OnFirstHit", OnAttackSubTrigger::OnFirstHit),
        ("OnMiss", OnAttackSubTrigger::OnMiss),
        ("OnFirstMiss", OnAttackSubTrigger::OnFirstMiss),
        ("OnFirstAttackHit", OnAttackSubTrigger::OnFirstAttackHit),
        ("OnFirstAttackMiss", OnAttackSubTrigger::OnFirstAttackMiss),
    ] {
        let v = json!({
            "Character": { "Component": "Player" },
            "Modifier": {
                "AppliesTo": "Target",
                "Effect": { "Type": "MelvorBase:DamageOverTime", "Data": { "Effect": "eff_bind" } },
                "Trigger": { "Type": "MelvorBase:OnAttack", "Data": { "Type": sub_name } }
            }
        });
        let b = CombatEffectModifierBinding::from_json(&v, &c).expect("binding parses");
        assert_eq!(b.trigger, CombatEffectTriggerKind::OnAttack(expected));
    }
    let bad_sub = json!({
        "Character": { "Component": "Player" },
        "Modifier": {
            "AppliesTo": "Target",
            "Effect": { "Type": "MelvorBase:DamageOverTime", "Data": { "Effect": "eff_bind" } },
            "Trigger": { "Type": "MelvorBase:OnAttack", "Data": { "Type": "Bogus" } }
        }
    });
    assert!(CombatEffectModifierBinding::from_json(&bad_sub, &c).is_none());
    let food_ev = json!({
        "Character": { "Component": "Enemy" },
        "Modifier": {
            "AppliesTo": "Self",
            "Effect": { "Type": "MelvorBase:DamageOverTime", "Data": { "Effect": "eff_bind" } },
            "Trigger": { "Type": "MelvorBase:FoodEaten", "Data": { "IsAutoEat": true } }
        }
    });
    let fb = CombatEffectModifierBinding::from_json(&food_ev, &c).expect("FoodEaten binding");
    assert_eq!(
        fb.trigger,
        CombatEffectTriggerKind::FoodEaten {
            is_auto_eat: Some(true)
        }
    );

    // 2. combat/dungeon.rs: roll_wave_enemy edge cases (empty, zero weight, multi-enemy weighted)
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(3);
    assert_eq!(
        roll_wave_enemy(
            &DungeonWave {
                count: 1,
                enemies: vec![],
            },
            &mut rng
        ),
        None
    );
    assert_eq!(
        roll_wave_enemy(
            &DungeonWave {
                count: 1,
                enemies: vec![
                    DungeonWaveEnemy {
                        enemy_id: "e_zero1".into(),
                        weight: 0.0,
                    },
                    DungeonWaveEnemy {
                        enemy_id: "e_zero2".into(),
                        weight: 0.0,
                    },
                ],
            },
            &mut rng
        ),
        Some("e_zero1")
    );
    let weighted = DungeonWave {
        count: 1,
        enemies: vec![
            DungeonWaveEnemy {
                enemy_id: "w_a".into(),
                weight: 1.0,
            },
            DungeonWaveEnemy {
                enemy_id: "w_b".into(),
                weight: 3.0,
            },
        ],
    };
    let mut seen = BTreeSet::new();
    for _ in 0..20 {
        seen.insert(roll_wave_enemy(&weighted, &mut rng).unwrap().to_string());
    }
    assert_eq!(seen.len(), 2, "weighted wave must roll both enemies");

    // 3. Prayer depletion mid-fight (combat/tick.rs L6185-L6189) + Dungeon early kill-cap stop
    add_sword(&mut c, "dng_sword", 60.0, 1000.0);
    c.prayer_slots.insert(
        "MelvorBase:Off".into(),
        PrayerSlot {
            id: "MelvorBase:Off".into(),
            fits_type: "MelvorBase:Off".into(),
            unlock_requirements: vec![],
        },
    );
    c.prayers.insert(
        "pray_costly".into(),
        Prayer {
            id: "pray_costly".into(),
            display_name: "Costly".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:Off".into(),
            bonuses: Some(bundle(vec![comp_mod(
                "MelvorBase:Character",
                "FlatHitChance",
                0.2,
            )])),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 5,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:PlayerAttacked".into(),
                data: json!({}),
            }),
            unlock_requirements: vec![],
        },
    );
    c.enemies
        .insert("dng_mob1".into(), enemy("dng_mob1", 15, 5, 5, 0.0, 2500.0));
    c.enemies
        .insert("dng_mob2".into(), enemy("dng_mob2", 15, 5, 5, 0.0, 2500.0));
    c.dungeons.insert(
        "dng_two".into(),
        dungeon(
            "dng_two",
            vec!["dng_mob1", "dng_mob2"],
            0,
            DropPool::default(),
        ),
    );
    c.dungeons.insert(
        "dng_empty".into(),
        dungeon("dng_empty", vec![], 0, DropPool::default()),
    );

    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 40);
    // Only 6 prayer points with cost 5/attack -> affordable on attack 1, unaffordable on attack 2!
    profile
        .owned_pool
        .set_currency("MelvorBase:PrayerPoints", 6);
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "dng_sword".into());
    lo.prayers
        .insert("MelvorBase:Off".into(), "pray_costly".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo.clone());

    // Stop after 1 kill inside a 2-wave dungeon (dungeon.rs early Kills stop + prayer deactivation)
    let out_dng = simulate_combat_trial_with_config(
        &c,
        &profile,
        &lo,
        &CombatTarget::Dungeon("dng_two".into()),
        CombatStopCondition::Kills(1),
        None,
        &CombatSimConfig {
            populate_bracket_cache: false,
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(55),
    );
    assert_eq!(out_dng.kills, 1);
    assert_eq!(out_dng.dungeon_clears, 0);
    assert_eq!(out_dng.prayer_points_consumed, 5);

    // Full 1 clear of 2-wave dungeon so prayer runs dry mid-dungeon
    let out_clear = simulate_combat_trial_with_config(
        &c,
        &profile,
        &lo,
        &CombatTarget::Dungeon("dng_two".into()),
        CombatStopCondition::DungeonClears(1),
        None,
        &CombatSimConfig {
            populate_bracket_cache: false,
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(56),
    );
    assert_eq!(out_clear.dungeon_clears, 1);
    assert_eq!(out_clear.kills, 2);

    // 4. combat/cache.rs: cached Magic fight with finite runes + imbuement runes running below safety margin (L428-L431, L538-L541)
    let mut staff = equip_item(
        "rune_staff",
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
    staff
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1000.0);
    c.items.insert("rune_staff".into(), staff);
    c.items
        .insert("air_rune".into(), item("air_rune", 1, Default::default()));
    c.items
        .insert("imb_rune".into(), item("imb_rune", 1, Default::default()));
    let mut sp_stats = CombatStatsBlock::default();
    sp_stats
        .stats
        .insert("MelvorBase:SpellMaxHit".into(), 120.0);
    c.magic_spells.insert(
        "air_strike".into(),
        MagicSpell {
            id: "air_strike".into(),
            display_name: "Air Strike".into(),
            icon: String::new(),
            book: "MelvorBase:Standard".into(),
            element: "MelvorBase:Air".into(),
            stats: sp_stats,
            rune_costs: vec![ItemQty {
                item_id: "air_rune".into(),
                quantity: 1,
            }],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );
    c.imbuements.insert(
        "air_imb".into(),
        Imbuement {
            id: "air_imb".into(),
            display_name: "Air Imb".into(),
            icon: String::new(),
            element: "MelvorBase:Air".into(),
            rune_costs: vec![ItemQty {
                item_id: "imb_rune".into(),
                quantity: 1,
            }],
            bonuses: None,
            unlock_requirements: vec![],
        },
    );
    c.enemies
        .insert("weak_bug".into(), enemy("weak_bug", 5, 1, 1, 0.0, 3000.0));
    c.combat_areas.insert(
        "area_bug".into(),
        combat_area("area_bug", vec!["weak_bug"], 0),
    );

    let mut m_prof = PlayerProfile::default();
    set_all_levels(&c, &mut m_prof, 40);
    m_prof.owned_pool.set_bank_quantity("air_rune", 5000);
    m_prof.owned_pool.set_consumable_quantity("air_rune", 5000);
    m_prof.owned_pool.set_bank_quantity("imb_rune", 5000);
    m_prof.owned_pool.set_consumable_quantity("imb_rune", 5000);
    let mut m_lo = SkillLoadout::default();
    m_lo.equipment
        .insert("MelvorBase:Weapon".into(), "rune_staff".into());
    m_lo.attack_stance = Some("MelvorBase:MagicStandard".into());
    m_lo.magic_spell = Some("air_strike".into());
    m_lo.magic_imbuement = Some("air_imb".into());
    m_prof
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), m_lo.clone());

    let cache = MicroBracketCache::default();
    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        populate_bracket_cache: true,
        ..Default::default()
    };
    // Warm cache
    let warm = simulate_combat_trial_with_config(
        &c,
        &m_prof,
        &m_lo,
        &CombatTarget::Enemy("weak_bug".into()),
        CombatStopCondition::Kills(100),
        Some(&cache),
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(81),
    );
    assert_eq!(warm.kills, 100);
    assert!(warm.runes_consumed.get("air_rune").copied().unwrap_or(0) >= 100);
    assert!(warm.runes_consumed.get("imb_rune").copied().unwrap_or(0) >= 100);

    // Hit warm cache with tight rune stock (triggers low-margin fallback in cache.rs)
    m_prof.owned_pool.set_bank_quantity("air_rune", 3);
    m_prof.owned_pool.set_consumable_quantity("air_rune", 3);
    let tight = simulate_combat_trial_with_config(
        &c,
        &m_prof,
        &m_lo,
        &CombatTarget::Enemy("weak_bug".into()),
        CombatStopCondition::Kills(10),
        Some(&cache),
        &cfg,
        &mut Xoshiro256PlusPlus::seed_from_u64(82),
    );
    assert!(tight.kills < 10, "3 air runes cannot finish 10 kills");
}

#[test]
fn skills_invalid_targets_and_astrology_guild_goals() {
    let mut c = GameCatalog::default();
    for (id, name) in [
        ("MelvorBase:Astrology", "Astrology"),
        ("MelvorBase:Agility", "Agility"),
        ("MelvorBase:Thieving", "Thieving"),
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Mining", "Mining"),
        ("MelvorBase:Fishing", "Fishing"),
        ("MelvorBase:Herblore", "Herblore"),
        ("MelvorBase:Cooking", "Cooking"),
        ("MelvorBase:Firemaking", "Firemaking"),
        ("MelvorBase:Smithing", "Smithing"),
        ("MelvorBase:Hunting", "Hunting"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }
    simple_agility_course(&mut c, "real_course", "real_obs", "real_tech", 5.0);

    let profile = PlayerProfile::default();
    let cfg = SkillSimConfig {
        stop_condition: StopCondition::Actions(5),
        ..Default::default()
    };

    // Exercise InvalidTarget guards across astrology.rs, agility.rs, thieving.rs, artisan.rs, gathering.rs
    let invalid_targets = vec![
        SkillActionTarget::Astrology {
            constellation_id: "missing_const".into(),
        },
        SkillActionTarget::Agility {
            course_id: "missing_course".into(),
            path_id: "missing_path".into(),
        },
        SkillActionTarget::Agility {
            course_id: "real_course".into(),
            path_id: "wrong_path".into(),
        },
        SkillActionTarget::Thieving {
            recipe_id: "missing_npc".into(),
        },
        SkillActionTarget::Woodcutting {
            recipe_id: "missing_tree".into(),
        },
        SkillActionTarget::Mining {
            recipe_id: "missing_rock".into(),
        },
        SkillActionTarget::Fishing {
            recipe_id: "missing_spot".into(),
            priority_product_id: None,
        },
        SkillActionTarget::Herblore {
            recipe_id: "missing_pot".into(),
        },
        SkillActionTarget::Cooking {
            recipe_id: "missing_cook".into(),
        },
        SkillActionTarget::Firemaking {
            recipe_id: "missing_burn".into(),
        },
        SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Smithing".into(),
            recipe_id: "missing_bar".into(),
            alternative_reward_mode_id: None,
        },
        SkillActionTarget::Hunting {
            animal_id: "missing_animal".into(),
        },
    ];
    for tgt in invalid_targets {
        let out = simulate_skill_trial(
            &c,
            &profile,
            &SkillLoadout::default(),
            &tgt,
            &cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(1),
        );
        assert_eq!(out.stop_reason, StopReason::InvalidTarget);
        assert_eq!(out.actions_completed, 0);
    }

    // Astrology guild tasks: AstrologyStudyConstellation & AstrologyObserveEvent (skills/mod.rs L2216-L2226)
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    c.astrology_observation_events.insert(
        "ev_comet".into(),
        AstrologyObservationEvent {
            id: "ev_comet".into(),
            display_name: "Comet".into(),
            icon: String::new(),
            event_type: "MelvorBase:Observation".into(),
            chance: 1.0,
            requirements: vec![],
        },
    );
    c.astrology_constellations.insert(
        "const_a".into(),
        AstrologyConstellation {
            id: "const_a".into(),
            display_name: "Const A".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            base_knowledge: 5.0,
            minor_node_unlock_knowledge: vec![10],
            minor_nodes: vec![],
            minor_nodes_per_major_node: 1,
            major_nodes: vec![],
            star_nodes: vec![],
            events: vec!["ev_comet".into()],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
    for (tid, g) in [
        (
            "t_astro_study",
            json!({ "Type": "MelvorBase:AstrologyStudyConstellation", "Data": { "Constellation": "const_a", "MaxProgress": 100 } }),
        ),
        (
            "t_astro_study_wrong",
            json!({ "Type": "MelvorBase:AstrologyStudyConstellation", "Data": { "Constellation": "other", "MaxProgress": 100 } }),
        ),
        (
            "t_astro_ev",
            json!({ "Type": "MelvorBase:AstrologyObserveEvent", "Data": { "Event": "ev_comet", "MaxProgress": 100 } }),
        ),
        (
            "t_astro_ev_any",
            json!({ "Type": "MelvorBase:AstrologyObserveEvent", "Data": { "MaxProgress": 100 } }),
        ),
    ] {
        c.mastery_guild_tasks
            .insert(tid.into(), guild_task(tid, "MelvorBase:Astrology", g));
    }
    let astro_out = simulate_skill_trial(
        &c,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Astrology {
            constellation_id: "const_a".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(5),
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(7),
    );
    assert_eq!(
        astro_out.mastery_increments.get("t_astro_study").copied(),
        Some(5)
    );
    assert_eq!(
        astro_out
            .mastery_increments
            .get("t_astro_study_wrong")
            .copied()
            .unwrap_or(0),
        0
    );
    assert!(
        astro_out
            .mastery_increments
            .get("t_astro_ev")
            .copied()
            .unwrap_or(0)
            > 0
            && astro_out
                .mastery_increments
                .get("t_astro_ev_any")
                .copied()
                .unwrap_or(0)
                > 0
    );
}

#[test]
fn planner_upgrades_sources_bank_trap_potion_toolbelt_and_astrology_study() {
    let mut c = GameCatalog::default();
    for (id, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Astrology", "Astrology"),
        ("MelvorBase:Hunting", "Hunting"),
        ("MelvorBase:Crafting", "Crafting"),
        ("MelvorBase:Herblore", "Herblore"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }
    c.currencies.insert(GP.into(), cov_fixtures::currency(GP));
    c.items
        .insert("log_s".into(), item("log_s", 5, Default::default()));
    c.items
        .insert("fur_s".into(), item("fur_s", 5, Default::default()));

    // Woodcutting recipe
    c.woodcutting_recipes.insert(
        "wc_s".into(),
        WoodcuttingRecipe {
            id: "wc_s".into(),
            display_name: "Spruce".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 25.0,
            base_interval: 2000.0,
            product: ItemQty {
                item_id: "log_s".into(),
                quantity: 1,
            },
            base_max_health: 5,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // 1. Item with multiple sources (Shop + Recipe + Gathering) to exercise allowed_item_sources sort (planner/upgrades.rs L621-L633)
    c.toolbelt_slots
        .insert("MelvorBase:Charm".into(), toolbelt_slot("MelvorBase:Charm"));
    c.toolbelt_slots.insert(
        "MelvorBase:Potion".into(),
        toolbelt_slot("MelvorBase:Potion"),
    );
    c.items.insert(
        "wc_charm".into(),
        item(
            "wc_charm",
            10,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:Charm".into(),
                    can_equip_quantity: false,
                    requirements: vec![],
                    bonuses: Some(bundle(vec![comp_mod(
                        "MelvorBase:WoodcuttingAction",
                        "FlatInterval",
                        -200.0,
                    )])),
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.shop_purchases.insert(
        "shop_wc_charm".into(),
        shop_selling("shop_wc_charm", "wc_charm", 10),
    );
    c.artisan_recipes.insert(
        "craft_wc_charm".into(),
        ArtisanRecipe {
            id: "craft_wc_charm".into(),
            skill_id: "MelvorBase:Crafting".into(),
            display_name: "Craft Charm".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "wc_charm".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );

    // 2. Potion already equipped in loadout.toolbelt (exercises is_current_gear Potion toolbelt branch, upgrades.rs L1662-L1665)
    c.items.insert(
        "wc_pot".into(),
        toolbelt_item(
            "wc_pot",
            "MelvorBase:Potion",
            vec![TypedData {
                kind: "MelvorBase:WoodcuttingCutTree".into(),
                data: json!({}),
            }],
            Some(bundle(vec![comp_mod(
                "MelvorBase:WoodcuttingAction",
                "FlatInterval",
                -250.0,
            )])),
        ),
    );
    c.herblore_recipes.insert(
        "brew_wc_pot".into(),
        HerbloreRecipe {
            id: "brew_wc_pot".into(),
            display_name: "Brew WC Pot".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 10.0,
            base_preparing_interval: 500.0,
            base_heating_interval: 500.0,
            base_stirring_interval: 500.0,
            base_bottling_interval: 500.0,
            ingredients: CostBundle {
                items: vec![],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "wc_pot".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // 3. Bank-only hunting trap with NO acquisition source (upgrades.rs L890-L895 -> DepletionMode::Deplete)
    c.items.insert(
        "bank_only_trap".into(),
        item(
            "bank_only_trap",
            5,
            ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "MelvorBase:Pitfall".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.hunting_animals.insert(
        "fox".into(),
        HuntingAnimal {
            id: "fox".into(),
            display_name: "Fox".into(),
            icon: String::new(),
            location: "woods".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: Some("MelvorBase:Pitfall".into()),
            base_experience: 50.0,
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
                item_id: "fur_s".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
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

    // 4. Astrology constellation with minor node boosting WC (UpgradePrep::Study -> planner/mod.rs L565-L581 & ledger.rs L1386-L1390!)
    c.astrology_nodes.insert(
        "node_wc_spd".into(),
        AstrologyNode {
            id: "node_wc_spd".into(),
            display_name: "WC Speed".into(),
            node_type: "Minor".into(),
            description: None,
            bonuses: Some(bundle(vec![comp_mod(
                "MelvorBase:WoodcuttingAction",
                "FlatInterval",
                -900.0,
            )])),
            unlock_requirements: vec![],
        },
    );
    c.astrology_constellations.insert(
        "const_wc".into(),
        AstrologyConstellation {
            id: "const_wc".into(),
            display_name: "Forest Star".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 500.0,
            base_knowledge: 5.0,
            minor_node_unlock_knowledge: vec![5],
            minor_nodes: vec!["node_wc_spd".into()],
            minor_nodes_per_major_node: 1,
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
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 10);
    profile.set_skill_level("MelvorBase:Woodcutting", 1);
    profile.owned_pool.set_currency(GP, 1000);
    profile.owned_pool.set_bank_quantity("bank_only_trap", 5);
    profile
        .owned_pool
        .set_consumable_quantity("bank_only_trap", 5);
    profile
        .preferred_sources
        .insert("wc_charm".into(), "artisan:craft_wc_charm".into());

    // Equip wc_pot in toolbelt with stock > 0 so is_current_gear(Potion) returns true via toolbelt branch
    profile.owned_pool.set_bank_quantity("wc_pot", 5);
    profile.owned_pool.set_consumable_quantity("wc_pot", 5);
    let mut wc_lo = SkillLoadout::default();
    wc_lo
        .toolbelt
        .insert("MelvorBase:Potion".into(), "wc_pot".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Woodcutting".into(), wc_lo);

    let wc_upgs = discover_upgrades(
        &c,
        &profile,
        &ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
            recipe_id: "wc_s".into(),
        }),
        &BTreeSet::new(),
    );
    assert!(
        wc_upgs
            .iter()
            .any(|u| u.id.starts_with("astrology:const_wc:")),
        "Astrology Study upgrade must be discovered"
    );
    assert!(
        !wc_upgs.iter().any(|u| matches!(
            &u.setup,
            mi2_sim::planner::upgrades::UpgradeSetup::Gear {
                slot: UpgradeSlot::Potion(_),
                item_id,
                ..
            } if item_id == "wc_pot"
        )),
        "wc_pot already in toolbelt must be skipped by is_current_gear"
    );

    let hunt_upgs = discover_upgrades(
        &c,
        &profile,
        &ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: "fox".into(),
        }),
        &BTreeSet::new(),
    );
    assert!(
        !hunt_upgs.is_empty(),
        "bank-only hunting trap should yield Deplete hunting kit upgrade"
    );

    // Plan WC level 4 with max_upgrades = 1 so planner executes UpgradePrep::Study (mod.rs L565-L581)
    // and credits astrology_knowledge (ledger.rs L1386-L1390)!
    // Also test potion_prep_variant (search.rs L1715-L1722) by unequipping wc_pot with small bank stock!
    profile.skill_loadouts.remove("MelvorBase:Woodcutting");
    profile.owned_pool.set_bank_quantity("wc_pot", 1);
    profile.owned_pool.set_consumable_quantity("wc_pot", 1);
    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());
    let report = plan_route(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Level {
                skill_id: "MelvorBase:Woodcutting".into(),
                level: 4,
                pin: None,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
        &SimJobToken::default(),
    )
    .expect("WC level 4 with Astrology study + potion prep succeeds");
    assert!(report.fastest.is_some());
    assert!(report.evaluated >= 2);
}

#[test]
fn planner_mastery_combat_fight_task_with_supply_procurement() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    add_sword(&mut c, "m_sword", 35.0, 1200.0);
    add_food(&mut c, "m_bread", 50, None);
    c.shop_purchases.insert(
        "buy_mbread".into(),
        shop_selling("buy_mbread", "m_bread", 2),
    );
    c.enemies
        .insert("m_ogre".into(), enemy("m_ogre", 18, 12, 12, 12.0, 1600.0));
    c.combat_areas.insert(
        "area_ogre".into(),
        combat_area("area_ogre", vec!["m_ogre"], 0),
    );
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    add_rank(&mut c, "MelvorBase:Attack", "atk_m1", 0.5);
    c.mastery_guild_tasks.insert(
        "kill_ogres".into(),
        guild_task(
            "kill_ogres",
            "MelvorBase:Attack",
            json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": { "Enemy": "m_ogre", "MaxProgress": 3 }
            }),
        ),
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    // Player starts with 0 m_bread in bank & GP to buy it -> exercises planner/mastery/fight.rs
    // (pilot_demand, paid_demand, check_fight, quote_fight, fight_task) and planner/supplies.rs!
    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 25);
    add_autoeat_shop(&mut c, &mut profile, 0.45, 1.0);
    profile.owned_pool.set_currency(GP, 50_000);
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "m_sword".into());
    lo.food = Some(ConsumableSlotConfig::new("m_bread", DepletionMode::Deplete));
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo);
    c.acquisition_index = AcquisitionIndex::build(&c);

    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());
    let report = plan_route(
        &runner,
        &PlannerRequest {
            profile,
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Attack".into(),
                rank_id: Some("atk_m1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &SimJobToken::default(),
    )
    .expect("Combat mastery kill task with food procurement succeeds");
    let fastest = report.fastest.expect("Combat mastery route found");
    assert!(fastest.hours > 0.0);
}
