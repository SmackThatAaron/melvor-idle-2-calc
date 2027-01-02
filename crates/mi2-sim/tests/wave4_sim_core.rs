//! Wave 4 deterministic regression tests for `mi2-sim` core hardening sweep (Items 1–11).

use std::collections::BTreeMap;
use std::sync::Arc;

use mi2_data::acquisition::{AcquisitionIndex, SourceKind};
use mi2_data::profile::{
    ActiveRareBonusEvent, AfkSchedule, DepletionMode, PlayerProfile, SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    Attack, AttackChance, AttackStance, BuryCapability, ChanceItemQty, CombatArea, CombatEffectDef,
    CombatPassive, CombatStatsBlock, ComponentModifier, CostBundle, Currency, CurrencyQty,
    DamageExperienceGain, DropPool, DungeonWave, DungeonWaveEnemy, Enemy, EnemyStanceWeight,
    EquipmentCapability, EquipmentSlot, FarmingCategory, FarmingPlot, FarmingRecipe,
    FiremakingEvent, FiremakingRecipe, GameCatalog, Item, ItemCapabilities, ItemQty, MagicSpell,
    MasteryGuildBonus, MasteryGuildBonusRewards, ModifierBundle, Quest, QuestStep, QuestStepTask,
    QuestVisualRequirements, RareBonusesEvent, ShopCategory, ShopProvides, ShopPurchase,
    ShopSubcategory, Skill, SlayerMaster, SpellBook, StatKey, WeaponCapability, WeaponType,
};
use mi2_sim::chain::{CalcMode, ChainNodeOverride, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::combat::cache::MicroBracketCache;
use mi2_sim::combat::dungeon::roll_wave_enemy;
use mi2_sim::combat::tick::{CombatSessionState, run_enemy_encounter};
use mi2_sim::combat::{
    CombatSimConfig, CombatStopCondition, CombatStopReason, CombatTarget,
    simulate_combat_trial_with_config,
};
use mi2_sim::passive::{PassiveDemand, partition_passive_slots, simulate_passive_trial_at};
use mi2_sim::quests::{QuestProgressionRequest, plan_quest_progression};
use mi2_sim::runner::{CombatLabRequest, SimJobToken, SimRunner};
use mi2_sim::seeds::{SeedFinderRequest, SeedTargetQty, plan_seed_finder};
use mi2_sim::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, simulate_skill_trial,
};
use mi2_sim::stats::RARE_EVENT_TIMER_TICKS;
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

fn mk_item(id: &str, name: &str, sell_gp: i64) -> Item {
    Item {
        id: id.into(),
        display_name: name.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".into(),
            quantity: sell_gp,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: vec![],
        ignore_completion: false,
    }
}

fn mk_area(id: &str, enemies: Vec<&str>, passives: Vec<&str>) -> CombatArea {
    CombatArea {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: "MelvorBase:CombatAreas".into(),
        difficulty: None,
        darkness: 0,
        enemies: enemies.into_iter().map(str::to_string).collect(),
        passives: passives.into_iter().map(str::to_string).collect(),
        effect: None,
        rewards: None,
        unlock_requirements: vec![],
        display_requirements: vec![],
    }
}

fn mk_basic_combat_catalog() -> GameCatalog {
    let mut c = GameCatalog::default();
    for (id, name, is_combat) in [
        ("MelvorBase:Combat", "Combat", true),
        ("MelvorBase:Attack", "Attack", true),
        ("MelvorBase:Strength", "Strength", true),
        ("MelvorBase:Defence", "Defence", true),
        ("MelvorBase:Hitpoints", "Hitpoints", true),
        ("MelvorBase:Ranged", "Ranged", true),
        ("MelvorBase:Magic", "Magic", true),
        ("MelvorBase:Prayer", "Prayer", true),
        ("MelvorBase:Slayer", "Slayer", true),
        ("MelvorBase:Firemaking", "Firemaking", false),
        ("MelvorBase:Farming", "Farming", false),
        ("MelvorBase:Ranching", "Ranching", false),
    ] {
        c.skills.insert(id.into(), mk_skill(id, name, is_combat));
    }
    for (id, name, short) in [
        ("MelvorBase:GoldPieces", "Gold Pieces", "GP"),
        ("MelvorBase:PrayerPoints", "Prayer Points", "PP"),
        ("MelvorBase:SlayerCoins", "Slayer Coins", "SC"),
    ] {
        c.currencies.insert(
            id.into(),
            Currency {
                id: id.into(),
                display_name: name.into(),
                display_name_short: short.into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
    }
    for (slot_id, fits) in [
        ("MelvorBase:Weapon", "MelvorBase:Weapon"),
        ("MelvorBase:Chest", "MelvorBase:Chest"),
    ] {
        c.equipment_slots.insert(
            slot_id.into(),
            EquipmentSlot {
                id: slot_id.into(),
                display_name: slot_id.into(),
                fits_type: fits.into(),
                unlock_requirements: vec![],
            },
        );
    }
    c.weapon_types.insert(
        "MelvorBase:Melee".into(),
        WeaponType {
            id: "MelvorBase:Melee".into(),
            display_name: "Unarmed".into(),
            stances: vec!["MelvorBase:Stab".into()],
        },
    );
    c.weapon_types.insert(
        "MelvorBase:Wand".into(),
        WeaponType {
            id: "MelvorBase:Wand".into(),
            display_name: "Wand".into(),
            stances: vec!["MelvorBase:Magic".into()],
        },
    );
    c.attack_stances.insert(
        "MelvorBase:Stab".into(),
        AttackStance {
            id: "MelvorBase:Stab".into(),
            display_name: "Stab".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            accuracy_stat: "MelvorBase:MeleeAccuracy".into(),
            evasion_stat: "MelvorBase:MeleeEvasion".into(),
            experience_gain: vec![DamageExperienceGain {
                skill_id: "MelvorBase:Attack".into(),
                experience_per_damage: 4.0,
            }],
            bonuses: None,
        },
    );
    c.attack_stances.insert(
        "MelvorBase:Magic".into(),
        AttackStance {
            id: "MelvorBase:Magic".into(),
            display_name: "Magic".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Magic".into(),
            accuracy_stat: "MelvorBase:MagicAccuracy".into(),
            evasion_stat: "MelvorBase:MagicEvasion".into(),
            experience_gain: vec![DamageExperienceGain {
                skill_id: "MelvorBase:Magic".into(),
                experience_per_damage: 4.0,
            }],
            bonuses: None,
        },
    );
    c
}

fn mk_enemy(id: &str, max_hp: f64, max_hit: f64, stances: Vec<EnemyStanceWeight>) -> Enemy {
    let mut stats = BTreeMap::new();
    stats.insert("MelvorBase:MaxHitpoints".into(), max_hp);
    stats.insert("MelvorBase:MinHit".into(), max_hit);
    stats.insert("MelvorBase:MaxHit".into(), max_hit);
    stats.insert("MelvorBase:AttackInterval".into(), 2000.0);
    stats.insert("MelvorBase:MeleeAccuracy".into(), 100.0);
    stats.insert("MelvorBase:MeleeEvasion".into(), 10.0);
    stats.insert("MelvorBase:MagicEvasion".into(), 10.0);
    Enemy {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        levels: BTreeMap::new(),
        stats: CombatStatsBlock {
            stats,
            ..Default::default()
        },
        element: None,
        stances,
        damage_type: Some("MelvorBase:Normal".into()),
        drops: DropPool::default(),
        attacks: vec![],
        passives: vec![],
        requirements: vec![],
        display_requirements: vec![],
        ignore_completion: false,
    }
}

fn mk_combat_profile(level: u32) -> PlayerProfile {
    let mut p = PlayerProfile::default();
    for sk in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
        "MelvorBase:Ranged",
        "MelvorBase:Magic",
        "MelvorBase:Prayer",
        "MelvorBase:Slayer",
    ] {
        p.set_skill_level(sk, level);
    }
    p
}

// ---------------------------------------------------------------------------
// Item 1 (R04-F4): Firemaking captures burn_wait_ms before mid-burn rebuild
//                  and flushes buffered costs before replacing cache.
// ---------------------------------------------------------------------------
#[test]
fn firemaking_mid_burn_rebuild_uses_pre_rebuild_burn_wait_ms_and_flushes_costs() {
    let mut cat = mk_basic_combat_catalog();
    cat.items
        .insert("test:Log".into(), mk_item("test:Log", "Log", 10));
    cat.items
        .insert("test:EventAsh".into(), mk_item("test:EventAsh", "Ash", 5));

    // Base interval = 4000ms (240 ticks). Rare bonus applies -50% interval (2000ms = 120 ticks)
    // and +100% ingredient cost (2 logs/burn while active vs 1 log/burn after expiry).
    cat.firemaking_recipes.insert(
        "test:BurnLog".into(),
        FiremakingRecipe {
            id: "test:BurnLog".into(),
            display_name: "Burn Log".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 4000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:Log".into(),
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
    // 100%-chance event with reward.quantity = 10 -> scales by (burn_wait_ms / 1000.0).
    // Under 2000ms burn_wait_ms: 10 * 2.0 = 20 ash. Under post-rebuild 4000ms: 10 * 4.0 = 40 ash!
    cat.firemaking_events.insert(
        "test:AlwaysAsh".into(),
        FiremakingEvent {
            id: "test:AlwaysAsh".into(),
            display_name: "Always Ash".into(),
            icon: String::new(),
            chance: 1.0,
            reward: Some(ItemQty {
                item_id: "test:EventAsh".into(),
                quantity: 10,
            }),
            requirements: vec![],
            category: None,
        },
    );
    cat.rare_bonuses_events.insert(
        "test:FmFastExpensive".into(),
        RareBonusesEvent {
            id: "test:FmFastExpensive".into(),
            display_name: "Fast Expensive".into(),
            icon: String::new(),
            event_type: "MelvorBase:RareBonus".into(),
            chance: 0.0,
            skill_id: Some("MelvorBase:Firemaking".into()),
            bonuses: Some(ModifierBundle {
                component: vec![
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:FiremakingAction".into(),
                            name: "PercentInterval".into(),
                        },
                        value: -0.5,
                        local_context: None,
                        from_context: None,
                        condition: None,
                        scaling: None,
                    },
                    ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:FiremakingAction".into(),
                            name: "PercentIngredientCost".into(),
                        },
                        value: 1.0,
                        local_context: None,
                        from_context: None,
                        condition: None,
                        scaling: None,
                    },
                ],
                ..Default::default()
            }),
            charges: 1,
            consumes_on: vec![],
            requirements: vec![],
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Firemaking", 10);
    profile.owned_pool.set_bank_quantity("test:Log", 100);
    profile.active_rare_bonus_events.insert(
        "MelvorBase:Firemaking".into(),
        ActiveRareBonusEvent {
            event_id: "test:FmFastExpensive".into(),
            charges_left: 1,
            is_activated: true,
        },
    );
    // Burn 1 completes at 120 ticks; burn 2 starts at 120 ticks with 2000ms interval and
    // rare event expires mid-burn at tick 180 (60 ticks into burn 2)!
    profile.rare_bonus_timer_ticks.insert(
        "MelvorBase:Firemaking".into(),
        (RARE_EVENT_TIMER_TICKS - 180) as u32,
    );

    let cfg = SkillSimConfig {
        stop_condition: StopCondition::Actions(2),
        progression_mode: ProgressionMode::FrozenSnapshot,
        enforce_ingredient_stock: true,
        max_duration_hours: 1.0,
        ..SkillSimConfig::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
    let out = simulate_skill_trial(
        &cat,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Firemaking {
            recipe_id: "test:BurnLog".into(),
        },
        &cfg,
        &mut rng,
    );

    assert_eq!(out.actions_completed, 2);
    // Burn 1 paid 2 logs (buffered while rare active, flushed BEFORE mid-burn rebuild on burn 2)
    // and Burn 2 paid 1 log (post-rebuild cost) => total 3 logs consumed (NOT 2!).
    assert_eq!(
        out.ingredients_consumed.get("test:Log").copied(),
        Some(3),
        "buffered costs from burn 1 must flush before mid-burn cache rebuild"
    );
    // Both burns ran with 2000ms wait time (burn 2 captured burn_wait_ms=2000ms before mid-burn rebuild):
    // 20 + 20 = 40 EventAsh (NOT 20 + 40 = 60!).
    assert_eq!(
        out.byproducts_produced.get("test:EventAsh").copied(),
        Some(40),
        "firemaking event reward must scale by pre-rebuild burn_wait_ms (2000ms), not post-rebuild 4000ms"
    );
}

// ---------------------------------------------------------------------------
// Item 2a (R05-F7): Zero-damage immune stalemate aborts cleanly instead of
//                   running until max_duration_hours.
// ---------------------------------------------------------------------------
#[test]
fn combat_immune_zero_damage_stalemate_aborts_early() {
    let mut cat = mk_basic_combat_catalog();
    cat.combat_passives.insert(
        "test:ImmuneAll".into(),
        CombatPassive {
            id: "test:ImmuneAll".into(),
            display_name: "Immune".into(),
            modifiers: ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Target".into(),
                        name: "ImmunityFrom".into(),
                    },
                    value: 1.0,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            },
        },
    );
    let mut enemy = mk_enemy(
        "test:ImmuneDummy",
        500.0,
        0.0,
        vec![EnemyStanceWeight {
            stance_id: "MelvorBase:Stab".into(),
            weight: 1.0,
        }],
    );
    enemy.passives.push("test:ImmuneAll".into());
    cat.enemies.insert(enemy.id.clone(), enemy);
    cat.combat_areas
        .insert("test:Area".into(), mk_area("test:Area", vec!["test:ImmuneDummy"], vec![]));

    let profile = mk_combat_profile(30);
    let cfg = CombatSimConfig {
        max_duration_hours: 10.0,
        ..CombatSimConfig::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(7);
    let out = simulate_combat_trial_with_config(
        &cat,
        &profile,
        &SkillLoadout::default(),
        &CombatTarget::EnemyInArea {
            enemy_id: "test:ImmuneDummy".into(),
            area_id: "test:Area".into(),
        },
        CombatStopCondition::DurationHours(10.0),
        None,
        &cfg,
        &mut rng,
    );

    assert_eq!(out.stop_reason, CombatStopReason::CannotAttackDepleted);
    assert_eq!(out.kills, 0);
    assert!(
        out.elapsed_hours < 0.05,
        "immune stalemate must abort after MAX_STALLED_TURNS, not burn full 10h horizon (got {}h)",
        out.elapsed_hours
    );
}

// ---------------------------------------------------------------------------
// Item 2b (R05-F7): Post-death HP resets to post-clear base Max HP (or 0.0
//                   when equipment is lost so next encounter rebuilds max HP).
// ---------------------------------------------------------------------------
#[test]
fn combat_post_death_hp_uses_post_clear_base_max_hp_and_zero_on_item_loss() {
    let mut cat = mk_basic_combat_catalog();
    // Effect that halves player's MaxHitpoints while active in combat.
    cat.turn_counting_effects.insert(
        "test:HpDebuff".into(),
        CombatEffectDef {
            id: "test:HpDebuff".into(),
            display_name: "HP Debuff".into(),
            icon: String::new(),
            is_positive: false,
            modifiers: mi2_data::Shared::from(vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:Character".into(),
                    name: "PercentMaxHitpoints".into(),
                },
                value: -0.5,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }]),
            default_turns: Some(5),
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
        },
    );
    // Attack applies HpDebuff pre-hit and deals lethal MaxHit damage on hit.
    cat.attacks.insert(
        "test:DebuffLethal".into(),
        Attack {
            id: "test:DebuffLethal".into(),
            display_name: "Debuff Lethal".into(),
            damage_type: Some("MelvorBase:Normal".into()),
            hits: vec![json!({
                "Interval": 0,
                "Count": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:MaxHit", "Data": { "Percent": 1.0 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![json!({
                "AppliesTo": "Target",
                "Chance": 1.0,
                "Effect": {
                    "Type": "MelvorBase:TurnCounting",
                    "Data": { "Effect": "test:HpDebuff", "Configuration": { "Turns": 5 } }
                }
            })],
            on_hit_effects: vec![],
        },
    );

    let mut enemy = mk_enemy(
        "test:Reaper",
        5000.0,
        99999.0,
        vec![EnemyStanceWeight {
            stance_id: "MelvorBase:Stab".into(),
            weight: 1.0,
        }],
    );
    enemy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 500.0);
    enemy.attacks.push(AttackChance {
        attack_id: "test:DebuffLethal".into(),
        chance: 1.0,
    });
    cat.enemies.insert(enemy.id.clone(), enemy.clone());

    // Armor granting +500 FlatMaxHitpoints.
    let mut chest = mk_item("test:HpChest", "HP Chest", 100);
    chest.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Chest".into(),
        occupies_slots: vec![],
        can_equip_quantity: false,
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:Character".into(),
                    name: "FlatMaxHitpoints".into(),
                },
                value: 500.0,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }),
        requirements: vec![],
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    cat.items.insert(chest.id.clone(), chest);

    // Case A: Protected death (NoDeathPenalty via passive) -> no equipment lost.
    // Post-death current_hp MUST equal base_player_live.max_hitpoints (NOT the 50%-debuffed p_stats.max_hitpoints!).
    let mut cat_protected = cat.clone();
    cat_protected.combat_passives.insert(
        "test:SafeArea".into(),
        CombatPassive {
            id: "test:SafeArea".into(),
            display_name: "Safe".into(),
            modifiers: ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:CombatAction".into(),
                        name: "NoDeathPenalty".into(),
                    },
                    value: 1.0,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            },
        },
    );
    cat_protected.combat_areas.insert(
        "test:SafeZone".into(),
        mk_area("test:SafeZone", vec!["test:Reaper"], vec!["test:SafeArea"]),
    );

    let mut profile = mk_combat_profile(10);
    profile.owned_pool.mark_owned("test:HpChest");
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Chest".into(), "test:HpChest".into());
    let cfg = CombatSimConfig::default();

    let mut session_a = CombatSessionState::new(&cat_protected, &profile, &lo, 1000, &cfg);
    let mut rng_a = Xoshiro256PlusPlus::seed_from_u64(1);
    let (sample_a, snap_a) = run_enemy_encounter(
        &cat_protected,
        &mut session_a,
        &enemy,
        Some("test:SafeZone"),
        false,
        false,
        &cfg,
        None,
        &mut rng_a,
    );
    assert!(!sample_a.survived);
    assert!(sample_a.items_lost_on_death.is_empty());
    assert_eq!(
        session_a.auto_eat.current_hp,
        snap_a.base_player_live.max_hitpoints as f64,
        "protected death under MaxHP debuff must restore post-clear base max HP, not debuffed HP"
    );

    // Case B: Unprotected death where equipment is lost -> immediately rebuilds post-death max HP
    // (without the lost +500 HP chest) rather than leaving a 0.0 HP sentinel that poisons chained blocks.
    cat.equipment_slots.remove("MelvorBase:Weapon"); // Only Chest slot exists -> 100% lost on death
    let mut session_b = CombatSessionState::new(&cat, &profile, &lo, 1000, &cfg);
    let mut rng_b = Xoshiro256PlusPlus::seed_from_u64(2);
    let (sample_b, snap_b) = run_enemy_encounter(
        &cat,
        &mut session_b,
        &enemy,
        None,
        false,
        false,
        &cfg,
        None,
        &mut rng_b,
    );
    assert!(!sample_b.survived);
    assert_eq!(
        sample_b.items_lost_on_death.get("test:HpChest").copied(),
        Some(1)
    );
    assert_eq!(
        session_b.auto_eat.current_hp,
        snap_b.base_player_live.max_hitpoints as f64,
        "equipment loss on death must immediately rebuild post-loss snapshot and respawn at post-loss max HP"
    );
    assert!(
        snap_b.base_player_live.max_hitpoints < snap_a.base_player_live.max_hitpoints,
        "post-loss snapshot must reflect lower base max HP without the lost HP chest (got {}, protected {})",
        snap_b.base_player_live.max_hitpoints,
        snap_a.base_player_live.max_hitpoints
    );
    // Run a 1-tick follow-up encounter (spawn phase) and verify current_hp matches post-loss max HP.
    let (_sample_next, snap_next) = run_enemy_encounter(
        &cat,
        &mut session_b,
        &enemy,
        None,
        false,
        false,
        &cfg,
        Some(1),
        &mut rng_b,
    );
    assert_eq!(
        session_b.auto_eat.current_hp,
        snap_next.base_player_live.max_hitpoints as f64
    );
    assert_eq!(
        snap_next.base_player_live.max_hitpoints, snap_b.base_player_live.max_hitpoints,
        "next encounter after losing HP chest must keep the rebuilt post-loss base max HP"
    );
}

// ---------------------------------------------------------------------------
// Item 3 (R06-F8): roll_wave_enemy skips non-positive/non-finite weights,
//                  uses strict r < w, and falls back to last positive enemy.
// ---------------------------------------------------------------------------
#[test]
fn dungeon_roll_wave_enemy_skips_nonpositive_nonfinite_and_uses_strict_bound() {
    let wave = DungeonWave {
        count: 1,
        enemies: vec![
            DungeonWaveEnemy {
                enemy_id: "zero".into(),
                weight: 0.0,
            },
            DungeonWaveEnemy {
                enemy_id: "neg".into(),
                weight: -5.0,
            },
            DungeonWaveEnemy {
                enemy_id: "nan".into(),
                weight: f64::NAN,
            },
            DungeonWaveEnemy {
                enemy_id: "inf".into(),
                weight: f64::INFINITY,
            },
            DungeonWaveEnemy {
                enemy_id: "valid_a".into(),
                weight: 1.0,
            },
            DungeonWaveEnemy {
                enemy_id: "valid_b".into(),
                weight: 3.0,
            },
        ],
    };
    let mut seen_a = 0usize;
    let mut seen_b = 0usize;
    for seed in 0..500u64 {
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
        let picked = roll_wave_enemy(&wave, &mut rng).expect("valid enemy");
        match picked {
            "valid_a" => seen_a += 1,
            "valid_b" => seen_b += 1,
            other => panic!("must never pick non-positive/non-finite enemy, got {other}"),
        }
    }
    assert!(seen_a > 0 && seen_b > 0);

    // Overflowing positive weights (f64::MAX + f64::MAX = inf) must fall back to last positive.
    let overflow_wave = DungeonWave {
        count: 1,
        enemies: vec![
            DungeonWaveEnemy {
                enemy_id: "zero_first".into(),
                weight: 0.0,
            },
            DungeonWaveEnemy {
                enemy_id: "huge_a".into(),
                weight: f64::MAX,
            },
            DungeonWaveEnemy {
                enemy_id: "huge_b".into(),
                weight: f64::MAX,
            },
            DungeonWaveEnemy {
                enemy_id: "zero_last".into(),
                weight: 0.0,
            },
        ],
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(0);
    assert_eq!(roll_wave_enemy(&overflow_wave, &mut rng), Some("huge_a"));
}

// ---------------------------------------------------------------------------
// Item 4: Public MicroBracketCache::get_or_populate detects non-level profile
//         and loadout/mask edits (not just handle.levels).
// ---------------------------------------------------------------------------
#[test]
fn combat_bracket_cache_get_or_populate_detects_non_level_profile_and_loadout_edits() {
    let mut cat = mk_basic_combat_catalog();
    let mut enemy = mk_enemy(
        "test:Target",
        5.0,
        0.0,
        vec![EnemyStanceWeight {
            stance_id: "MelvorBase:Stab".into(),
            weight: 1.0,
        }],
    );
    enemy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 300_000.0);
    cat.enemies.insert(enemy.id.clone(), enemy);
    cat.combat_areas
        .insert("test:Area".into(), mk_area("test:Area", vec!["test:Target"], vec![]));
    // Auto-Eat modifier so `min_safe > 0.0` allows stationary bracket caching.
    cat.mastery_guild_bonuses.insert(
        "test:AutoEat".into(),
        MasteryGuildBonus {
            id: "test:AutoEat".into(),
            skill_id: Some("MelvorBase:Combat".into()),
            display_name: "AutoEat".into(),
            requirements: vec![],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                bonuses: Some(ModifierBundle {
                    component: vec![
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:Character".into(),
                                name: "AutoEatThreshold".into(),
                            },
                            value: 0.4,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:Character".into(),
                                name: "AutoEatHPLimit".into(),
                            },
                            value: 0.6,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:Character".into(),
                                name: "AutoEatEfficiency".into(),
                            },
                            value: 1.0,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            },
        },
    );
    // Mastery guild bonus modifying combat accuracy without changing any skill level.
    cat.mastery_guild_bonuses.insert(
        "test:AccBonus".into(),
        MasteryGuildBonus {
            id: "test:AccBonus".into(),
            skill_id: Some("MelvorBase:Combat".into()),
            display_name: "Acc Bonus".into(),
            requirements: vec![],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                bonuses: Some(ModifierBundle {
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:Character".into(),
                            name: "FlatMeleeAccuracy".into(),
                        },
                        value: 500.0,
                        local_context: None,
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            },
        },
    );

    let mut food = mk_item("test:Bread", "Bread", 1);
    food.capabilities.food = Some(mi2_data::FoodCapability {
        base_healing: 50,
        bonuses: None,
        bonuses_component: None,
    });
    cat.items.insert(food.id.clone(), food);

    let mut profile = mk_combat_profile(40);
    profile.mastery_guild_bonuses.insert("test:AutoEat".into());
    profile.owned_pool.set_consumable_quantity("test:Bread", 100);
    let lo = SkillLoadout {
        food: Some(mi2_data::profile::ConsumableSlotConfig::new(
            "test:Bread",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    let cfg = CombatSimConfig::default();
    let cache = MicroBracketCache::with_capacity(16, 64);

    let mut session = CombatSessionState::new(&cat, &profile, &lo, 500, &cfg);
    let before = cache
        .get_or_populate(&cat, &mut session, "test:Target", Some("test:Area"), false, &cfg)
        .expect("initial bracket");

    // Mutate profile WITHOUT changing any skill level (add mastery guild bonus).
    session
        .profile
        .mastery_guild_bonuses
        .insert("test:AccBonus".into());
    let after_env_edit = cache
        .get_or_populate(&cat, &mut session, "test:Target", Some("test:Area"), false, &cfg)
        .expect("updated bracket after non-level profile edit");

    assert!(
        !Arc::ptr_eq(&before, &after_env_edit),
        "get_or_populate must detect non-level profile mutations via env_hash"
    );

    // Must match a brand-new session constructed from the mutated profile!
    let mut fresh = CombatSessionState::new(&cat, &session.profile, &lo, 500, &cfg);
    let canonical = cache
        .get_or_populate(&cat, &mut fresh, "test:Target", Some("test:Area"), false, &cfg)
        .expect("canonical bracket");
    assert!(
        Arc::ptr_eq(&after_env_edit, &canonical),
        "refreshed get_or_populate entry must match fresh session canonical entry"
    );
}

// ---------------------------------------------------------------------------
// Item 5 (R07-F7, R07-F8): Bounded horizon cap and mid-trial flower
//                          bonus_ticks_left export.
// ---------------------------------------------------------------------------
#[test]
fn passive_bounded_cap_and_flower_bonus_ticks_exported_on_mid_trial_maturity() {
    let mut cat = mk_basic_combat_catalog();
    cat.items
        .insert("test:FlowerSeed".into(), mk_item("test:FlowerSeed", "Seed", 1));
    cat.farming_categories.insert(
        "test:Flowers".into(),
        FarmingCategory {
            id: "test:Flowers".into(),
            display_name: "Flowers".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    cat.farming_plots.insert(
        "test:Plot1".into(),
        FarmingPlot {
            id: "test:Plot1".into(),
            display_name: "Plot 1".into(),
            category: "test:Flowers".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // 1.0h grow time + 4.0h grown bonus duration (`bonuses_when_grown = Some`).
    cat.farming_recipes.insert(
        "test:SunFlower".into(),
        FarmingRecipe {
            id: "test:SunFlower".into(),
            display_name: "SunFlower".into(),
            icon: String::new(),
            category: "test:Flowers".into(),
            base_experience: 10.0,
            base_interval: 3_600_000.0,
            product: ItemQty {
                item_id: "test:FlowerSeed".into(),
                quantity: 0,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:FlowerSeed".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 4.0 * 3_600_000.0,
            bonuses_when_grown: Some(ModifierBundle::default()),
            requirements: vec![],
            display_requirements: vec![],
            can_water: Some(false),
            can_compost: Some(false),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Farming", 50);
    profile.farming.unlocked_plots.insert("test:Plot1".into());
    profile.owned_pool.set_bank_quantity("test:FlowerSeed", 10);

    // 5a: Adversarial duration cap (`f64::MAX`) is bounded cleanly to <= 1_000_000.0h.
    let huge_demand = PassiveDemand::farming("test:SunFlower", 0).with_duration_hours(f64::MAX);
    let huge_plan = partition_passive_slots(
        &cat,
        &profile,
        &[huge_demand],
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(1);
    let huge_out = simulate_passive_trial_at(&cat, &profile, &huge_plan, &mut rng, 0.0);
    assert!(huge_out.passive_wall_hours.is_finite());
    assert!(
        huge_out.passive_wall_hours <= 100_000.0,
        "sanitize_duration_cap must clamp huge finite caps to MAX_PASSIVE_WALL_HOURS, got {}",
        huge_out.passive_wall_hours
    );

    // 5b: Flower planted at t=0 matures at t=1.0h with 4.0h grown_interval (expires at t=5.0h).
    // Trial ends at t=2.5h -> 2.5h (540_000 ticks) of bonus duration remain!
    let mid_demand = PassiveDemand::farming("test:SunFlower", 0).with_duration_hours(2.5);
    let mid_plan = partition_passive_slots(
        &cat,
        &profile,
        &[mid_demand],
        &AfkSchedule::Continuous,
        false,
    );
    let mid_out = simulate_passive_trial_at(&cat, &profile, &mid_plan, &mut rng, 0.0);
    assert!(
        mid_out
            .successor_plots
            .get("test:Plot1")
            .is_some_and(|p| p.providing_bonuses),
        "flower maturing at 1.0h must still be providing bonuses at 2.5h"
    );
    let expected_ticks = (2.5 * 60.0 * 3600.0_f64).round() as u32;
    assert_eq!(
        mid_out.successor_bonus_ticks_left.get("test:Plot1").copied(),
        Some(expected_ticks),
        "must export exact remaining bonus_ticks_left for flower maturing mid-trial"
    );
}

// ---------------------------------------------------------------------------
// Item 6 (R08-F6, R08-F7): Root GoldPieces bank draw adds banked_gp_cost,
//                          BuryItem releases surplus, preview_locked spell
//                          forwards to effective_loadout_for_source.
// ---------------------------------------------------------------------------
#[test]
fn chain_root_gp_bank_draw_costs_banked_gp_bury_releases_surplus_and_preview_locked_spell() {
    let mut cat = mk_basic_combat_catalog();
    cat.items
        .insert("test:AirRune".into(), mk_item("test:AirRune", "Air Rune", 5));
    let mut wand = mk_item("test:Wand", "Wand", 100);
    wand.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: vec![],
        can_equip_quantity: false,
        stats: CombatStatsBlock::default(),
        bonuses: None,
        requirements: vec![],
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    wand.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Wand".into(),
        damage_type: "MelvorBase:Normal".into(),
        elements: vec!["MelvorBase:Air".into()],
        required_ammo_type: None,
    });
    cat.items.insert(wand.id.clone(), wand);
    cat.spell_books.insert(
        "test:Book".into(),
        SpellBook {
            id: "test:Book".into(),
            display_name: "Book".into(),
            icon: String::new(),
            requirements: vec![],
        },
    );
    cat.magic_spells.insert(
        "test:LockedBlast".into(),
        MagicSpell {
            id: "test:LockedBlast".into(),
            display_name: "Locked Blast".into(),
            icon: String::new(),
            book: "test:Book".into(),
            element: "MelvorBase:Air".into(),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:SpellMaxHit".into(), 50.0)]),
                ..Default::default()
            },
            rune_costs: vec![ItemQty {
                item_id: "test:AirRune".into(),
                quantity: 1,
            }],
            unlock_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Magic".into(),
                    level: 99,
                },
            }],
            attack_override: None,
        },
    );
    let enemy = mk_enemy(
        "test:Goblin",
        50.0,
        1.0,
        vec![EnemyStanceWeight {
            stance_id: "MelvorBase:Stab".into(),
            weight: 1.0,
        }],
    );
    cat.enemies.insert(enemy.id.clone(), enemy);
    cat.combat_areas
        .insert("test:Fields".into(), mk_area("test:Fields", vec!["test:Goblin"], vec![]));
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let cat_arc = Arc::new(cat);

    // 6a: Root GoldPieces bank draw must record banked_gp_cost = drawn so net GP is not inflated!
    let mut gp_prof = mk_combat_profile(10);
    gp_prof
        .owned_pool
        .set_currency("MelvorBase:GoldPieces", 1000);
    let mut gp_req = ChainRequest::new(
        gp_prof.clone(),
        ChainTarget::Currency {
            currency_id: "MelvorBase:GoldPieces".into(),
        },
    );
    gp_req.mode = CalcMode::TargetQuantity(500);
    gp_req.objective = ObjectiveMetric::FastestTime;
    gp_req.stage1_trials = 1;
    gp_req.stage2_trials = 1;
    let runner = SimRunner::new(Arc::clone(&cat_arc), gp_prof);
    let gp_res = runner
        .run_chain_two_stage(&gp_req, &SimJobToken::new(), |_| {})
        .expect("root GP chain");
    assert!(
        (gp_res.banked_gp - 500.0).abs() < 1e-6,
        "root GoldPieces bank draw must add drawn GP to banked_gp (got {})",
        gp_res.banked_gp
    );
    let net_gp = gp_res.output_gp + gp_res.byproduct_gp
        - gp_res.direct_gp
        - gp_res.banked_gp
        - gp_res.gp_non_self_farmed_consumables;
    assert!(
        net_gp.abs() < 1e-6,
        "withdrawing own GP from bank must have ~0 true net GP profit (got {net_gp})"
    );

    // 6b: preview_locked forwards to resolved_loadout_spell_id in effective_loadout_for_source
    // so consumable_modes override on the locked spell's rune switches rune_depletion_mode!
    let mut mage_prof = mk_combat_profile(10);
    mage_prof.owned_pool.mark_owned("test:Wand");
    mage_prof.owned_pool.set_consumable_quantity("test:AirRune", 0);
    let mut combat_lo = SkillLoadout::default();
    combat_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Wand".into());
    combat_lo.attack_stance = Some("MelvorBase:Magic".into());
    combat_lo.magic_spell = Some("test:LockedBlast".into());
    combat_lo.rune_depletion_mode = DepletionMode::Deplete;
    mage_prof
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), combat_lo);

    let mut mage_req = ChainRequest::new(
        mage_prof.clone(),
        ChainTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "test:Goblin".into(),
            area_id: "test:Fields".into(),
        }),
    );
    mage_req.mode = CalcMode::TargetQuantity(1);
    mage_req.objective = ObjectiveMetric::FastestTime;
    mage_req.preview_locked = true;
    mage_req.stage1_trials = 1;
    mage_req.stage2_trials = 1;
    mage_req.node_overrides.insert(
        "test:Goblin".into(),
        ChainNodeOverride {
            consumable_modes: BTreeMap::from([("test:AirRune".into(), DepletionMode::Infinite)]),
            ..ChainNodeOverride::default()
        },
    );
    let mage_res = runner
        .run_chain_two_stage(&mage_req, &SimJobToken::new(), |_| {})
        .expect("preview_locked combat chain");
    assert!(
        mage_res.output_quantity >= 1.0,
        "preview_locked must forward to resolved_loadout_spell_id so AirRune Infinite override lets combat kill the enemy"
    );

    // 6c: BuryItem as a non-root supplier releases surplus PrayerPoints to sibling nodes.
    // Craft FinalItem from PartA (4 PP via ShopA) + PartB (4 PP via ShopB).
    // 1 Bone buries for 10 PP -> PartA uses 4 PP and releases 6 surplus PP -> PartB draws 4 PP
    // from surplus and buries 0 extra bones (total bones buried = 1, NOT 2!).
    let mut bury_cat = mk_basic_combat_catalog();
    bury_cat.skills.insert(
        "MelvorBase:Smithing".into(),
        mk_skill("MelvorBase:Smithing", "Smithing", false),
    );
    bury_cat
        .items
        .insert("test:BigBones".into(), mk_item("test:BigBones", "Big Bones", 5));
    bury_cat
        .items
        .get_mut("test:BigBones")
        .unwrap()
        .capabilities
        .bury = Some(BuryCapability {
        currency_gain: CurrencyQty {
            currency_id: "MelvorBase:PrayerPoints".into(),
            quantity: 10,
        },
    });
    for id in ["test:PartA", "test:PartB", "test:FinalItem"] {
        bury_cat.items.insert(id.into(), mk_item(id, id, 10));
    }
    bury_cat.shop_categories.insert(
        "test:ShopCat".into(),
        ShopCategory {
            id: "test:ShopCat".into(),
            display_name: "Shop".into(),
            icon: String::new(),
            description: None,
            skill_id: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    bury_cat.shop_subcategories.insert(
        "test:ShopSub".into(),
        ShopSubcategory {
            id: "test:ShopSub".into(),
            display_name: "Sub".into(),
            icon: String::new(),
            category: "test:ShopCat".into(),
        },
    );
    for (sp_id, out_item) in [("test:BuyA", "test:PartA"), ("test:BuyB", "test:PartB")] {
        bury_cat.shop_purchases.insert(
            sp_id.into(),
            ShopPurchase {
                id: sp_id.into(),
                display_name: sp_id.into(),
                icon: String::new(),
                description: None,
                subcategory: "test:ShopSub".into(),
                costs: CostBundle {
                    items: vec![],
                    currencies: vec![CurrencyQty {
                        currency_id: "MelvorBase:PrayerPoints".into(),
                        quantity: 4,
                    }],
                },
                provides: ShopProvides {
                    items: vec![ItemQty {
                        item_id: out_item.into(),
                        quantity: 1,
                    }],
                    ..Default::default()
                },
                allow_bulk_purchase: true,
                default_buy_limit: 0,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    bury_cat.artisan_recipes.insert(
        "test:CraftFinal".into(),
        mi2_data::ArtisanRecipe {
            id: "test:CraftFinal".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Craft Final".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "test:PartA".into(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "test:PartB".into(),
                        quantity: 1,
                    },
                ],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "test:FinalItem".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    bury_cat.acquisition_index = AcquisitionIndex::build(&bury_cat);

    let mut bury_prof = mk_combat_profile(10);
    bury_prof.set_skill_level("MelvorBase:Smithing", 10);
    bury_prof.owned_pool.set_bank_quantity("test:BigBones", 10);
    bury_prof
        .owned_pool
        .set_currency("MelvorBase:PrayerPoints", 0);

    let mut bury_req = ChainRequest::new(
        bury_prof.clone(),
        ChainTarget::Item {
            item_id: "test:FinalItem".into(),
        },
    );
    bury_req.mode = CalcMode::TargetQuantity(1);
    bury_req.objective = ObjectiveMetric::FastestTime;
    bury_req.stage1_trials = 1;
    bury_req.stage2_trials = 1;
    let bury_runner = SimRunner::new(Arc::new(bury_cat), bury_prof);
    let bury_res = bury_runner
        .run_chain_two_stage(&bury_req, &SimJobToken::new(), |_| {})
        .expect("bury surplus chain");
    fn sum_bury_actions(node: &mi2_sim::chain::NodeReport) -> f64 {
        let own = if matches!(node.source_kind, SourceKind::BuryItem { .. }) {
            node.actions_completed
        } else {
            0.0
        };
        own + node.children.iter().map(sum_bury_actions).sum::<f64>()
    }
    let total_bones_buried = sum_bury_actions(&bury_res.root);
    assert!(
        (total_bones_buried - 1.0).abs() < 1e-6,
        "BuryItem must release surplus PrayerPoints to sibling nodes (expected 1 bone buried, got {total_bones_buried})"
    );
}

// ---------------------------------------------------------------------------
// Item 8: quick_target_eta_hours_opt aggregates across all enemy stances
//         (and marks ETA incomplete when any active stance is unkillable).
// ---------------------------------------------------------------------------
#[test]
fn quests_quick_eta_aggregates_all_enemy_stances_and_rejects_immune_stance() {
    let mut cat = mk_basic_combat_catalog();
    cat.attack_stances.insert(
        "test:TankStance".into(),
        AttackStance {
            id: "test:TankStance".into(),
            display_name: "Tank".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            accuracy_stat: "MelvorBase:MeleeAccuracy".into(),
            evasion_stat: "MelvorBase:MeleeEvasion".into(),
            experience_gain: vec![],
            bonuses: Some(ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Character".into(),
                        name: "PercentDamageTaken".into(),
                    },
                    value: -0.8,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            }),
        },
    );
    cat.attack_stances.insert(
        "test:ImmuneStance".into(),
        AttackStance {
            id: "test:ImmuneStance".into(),
            display_name: "Immune".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            accuracy_stat: "MelvorBase:MeleeAccuracy".into(),
            evasion_stat: "MelvorBase:MeleeEvasion".into(),
            experience_gain: vec![],
            bonuses: Some(ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Target".into(),
                        name: "ImmunityFrom".into(),
                    },
                    value: 1.0,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            }),
        },
    );

    let run_eta = |stances: Vec<EnemyStanceWeight>| {
        let mut c = cat.clone();
        c.items.insert(
            "test:BossToken".into(),
            mk_item("test:BossToken", "Boss Token", 10),
        );
        let mut enemy = mk_enemy("test:MultiStanceBoss", 200.0, 1.0, stances);
        enemy.drops.fixed_items.push(mi2_data::ItemRange {
            item_id: "test:BossToken".into(),
            min_quantity: 1,
            max_quantity: 1,
        });
        c.enemies.insert(enemy.id.clone(), enemy);
        c.combat_areas.insert(
            "test:Arena".into(),
            mk_area("test:Arena", vec!["test:MultiStanceBoss"], vec![]),
        );
        c.quests.insert(
            "test:KillBoss".into(),
            Quest {
                id: "test:KillBoss".into(),
                display_name: "Kill Boss".into(),
                description: None,
                category: None,
                step_count: 1,
                ignore_completion: false,
                steps: vec![QuestStep {
                    id: "s0".into(),
                    description: Some("Collect 10 Boss Tokens".into()),
                    completed_description: None,
                    tasks: vec![QuestStepTask {
                        id: "task:1".into(),
                        goals: vec![],
                        condition_goals: vec![],
                        cost_items: vec![ItemQty {
                            item_id: "test:BossToken".into(),
                            quantity: 10,
                        }],
                        cost_currencies: vec![],
                    }],
                }],
                visual_required: QuestVisualRequirements::default(),
                visual_recommended: QuestVisualRequirements::default(),
                rewards: Default::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        c.acquisition_index = AcquisitionIndex::build(&c);
        let profile = mk_combat_profile(30);
        let plan = plan_quest_progression(
            &c,
            &QuestProgressionRequest {
                profile,
                use_bank_stock: true,
                min_thieving_success_chance: None,
            },
            &SimJobToken::new(),
        )
        .expect("quest progression");
        plan.quests
            .into_iter()
            .find(|q| q.quest_id == "test:KillBoss")
            .expect("quest plan entry")
    };

    let single = run_eta(vec![EnemyStanceWeight {
        stance_id: "MelvorBase:Stab".into(),
        weight: 1.0,
    }]);
    let dual = run_eta(vec![
        EnemyStanceWeight {
            stance_id: "MelvorBase:Stab".into(),
            weight: 1.0,
        },
        EnemyStanceWeight {
            stance_id: "test:TankStance".into(),
            weight: 1.0,
        },
    ]);
    let immune = run_eta(vec![
        EnemyStanceWeight {
            stance_id: "MelvorBase:Stab".into(),
            weight: 1.0,
        },
        EnemyStanceWeight {
            stance_id: "test:ImmuneStance".into(),
            weight: 1.0,
        },
    ]);

    assert!(!single.timing_incomplete && single.total_estimated_hours > 0.0);
    assert!(!dual.timing_incomplete);
    assert!(
        dual.total_estimated_hours > single.total_estimated_hours * 1.1,
        "dual-stance ETA ({}) must reflect slower second stance vs single-stance ({})",
        dual.total_estimated_hours,
        single.total_estimated_hours
    );
    assert!(
        immune.timing_incomplete,
        "enemy with an immune active stance must mark quest ETA timing_incomplete"
    );
}

// ---------------------------------------------------------------------------
// Item 9 (R13-F8, R13-F9): Runner populates Slayer metadata when
//                          effective_block_cost == 0.
// ---------------------------------------------------------------------------
#[test]
fn runner_slayer_zero_block_cost_populates_metadata() {
    let mut cat = mk_basic_combat_catalog();
    let enemy = mk_enemy(
        "test:SlayerMob",
        40.0,
        1.0,
        vec![EnemyStanceWeight {
            stance_id: "MelvorBase:Stab".into(),
            weight: 1.0,
        }],
    );
    cat.enemies.insert(enemy.id.clone(), enemy);
    cat.combat_areas.insert(
        "test:SlayerCave".into(),
        mk_area("test:SlayerCave", vec!["test:SlayerMob"], vec![]),
    );
    cat.slayer_masters.insert(
        "test:FreeBlockMaster".into(),
        SlayerMaster {
            id: "test:FreeBlockMaster".into(),
            display_name: "Free Block Master".into(),
            icon: String::new(),
            areas: vec!["test:SlayerCave".into()],
            unlock_requirements: vec![],
            base_task_length: 10,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 5,
            },
            block_slots: vec![],
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 0,
            },
            reward_currency: "MelvorBase:SlayerCoins".into(),
        },
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let profile = mk_combat_profile(30);
    let runner = SimRunner::new(Arc::new(cat), profile.clone());
    // Normal Slayer run with block_cost.quantity == 0 populates full Slayer metadata.
    let out = runner
        .run_combat_lab(
            &CombatLabRequest {
                profile,
                target: CombatTarget::SlayerMaster("test:FreeBlockMaster".into()),
                duration_hours: 0.25,
                trials: 2,
                seed: 1,
                ..CombatLabRequest::default()
            },
            &SimJobToken::new(),
        )
        .expect("slayer combat lab run");
    assert!(out.slayer_effective_block_cost.is_some());
    assert_eq!(out.slayer_effective_reroll_cost, Some(5));
    assert!(out.slayer_min_task_length.is_some());
    assert!(out.slayer_max_task_length.is_some());
    assert_eq!(out.slayer_available_enemies, vec!["test:SlayerMob"]);
}

// ---------------------------------------------------------------------------
// Item 11: Seed finder chains ranked unlocked shop offers across default_buy_limit.
// ---------------------------------------------------------------------------
#[test]
fn seeds_plan_chains_ranked_shop_offers_across_default_buy_limit() {
    let mut cat = mk_basic_combat_catalog();
    cat.items
        .insert("test:HerbSeed".into(), mk_item("test:HerbSeed", "Herb Seed", 5));
    cat.shop_categories.insert(
        "test:ShopCat".into(),
        ShopCategory {
            id: "test:ShopCat".into(),
            display_name: "Shop".into(),
            icon: String::new(),
            description: None,
            skill_id: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    cat.shop_subcategories.insert(
        "test:SeedsSub".into(),
        ShopSubcategory {
            id: "test:SeedsSub".into(),
            display_name: "Seeds".into(),
            icon: String::new(),
            category: "test:ShopCat".into(),
        },
    );
    // Offer 1: cheap (10 GP/seed), limited to 5 buys.
    cat.shop_purchases.insert(
        "test:CheapOffer".into(),
        ShopPurchase {
            id: "test:CheapOffer".into(),
            display_name: "Cheap Seed".into(),
            icon: String::new(),
            description: None,
            subcategory: "test:SeedsSub".into(),
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 10,
                }],
            },
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "test:HerbSeed".into(),
                    quantity: 1,
                }],
                ..Default::default()
            },
            allow_bulk_purchase: true,
            default_buy_limit: 5,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Offer 2: pricier (25 GP/seed), limited to 10 buys.
    cat.shop_purchases.insert(
        "test:BackupOffer".into(),
        ShopPurchase {
            id: "test:BackupOffer".into(),
            display_name: "Backup Seed".into(),
            icon: String::new(),
            description: None,
            subcategory: "test:SeedsSub".into(),
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 25,
                }],
            },
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "test:HerbSeed".into(),
                    quantity: 1,
                }],
                ..Default::default()
            },
            allow_bulk_purchase: true,
            default_buy_limit: 10,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_currency("MelvorBase:GoldPieces", 1000);
    let plan = plan_seed_finder(
        &cat,
        &SeedFinderRequest {
            profile,
            targets: vec![SeedTargetQty {
                item_id: "test:HerbSeed".into(),
                quantity: 8,
            }],
            use_bank_stock: true,
            include_locked: false,
            allow_shop_purchases: true,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .expect("seed finder plan");

    assert_eq!(plan.steps.len(), 2, "must chain both ranked shop offers");
    assert_eq!(plan.steps[0].activity_id, "shop:test:CheapOffer");
    assert_eq!(plan.steps[0].shop_purchases_count, 5);
    assert!((plan.steps[0].shop_gp_cost - 50.0).abs() < 1e-6);
    assert_eq!(plan.steps[1].activity_id, "shop:test:BackupOffer");
    assert_eq!(plan.steps[1].shop_purchases_count, 3);
    assert!((plan.steps[1].shop_gp_cost - 75.0).abs() < 1e-6);
    assert!((plan.total_shop_gp_cost - 125.0).abs() < 1e-6);
    assert!(plan.total_hours.abs() < 1e-9);
}

// ---------------------------------------------------------------------------
// P1 #3 (#133): eta_hours_with_ingredients_opt accounts for product chance
//               when sizing ingredient actions.
// ---------------------------------------------------------------------------
#[test]
fn quests_p1_3_eta_with_ingredients_scales_by_product_chance() {
    let mut cat = mk_basic_combat_catalog();
    cat.skills.insert(
        "MelvorBase:Smithing".into(),
        mk_skill("MelvorBase:Smithing", "Smithing", false),
    );
    cat.skills.insert(
        "MelvorBase:Woodcutting".into(),
        mk_skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    cat.items
        .insert("test:RawMat".into(), mk_item("test:RawMat", "Raw Mat", 1));
    cat.items
        .insert("test:RareOut".into(), mk_item("test:RareOut", "Rare Out", 10));
    // Gathering 1 RawMat takes 36s (0.01h).
    cat.woodcutting_recipes.insert(
        "test:CutMat".into(),
        mi2_data::WoodcuttingRecipe {
            id: "test:CutMat".into(),
            display_name: "Cut Mat".into(),
            icon: String::new(),
            category: Some("MelvorBase:Trees".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 36_000.0,
            product: ItemQty {
                item_id: "test:RawMat".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Crafting RareOut consumes 1 RawMat per craft, 1s craft time, 20% product chance!
    // Obtaining 10 RareOut expects 50 crafts -> 50 RawMat -> ~0.50h gathering (NOT 10 RawMat = 0.10h!).
    cat.artisan_recipes.insert(
        "test:CraftRare".into(),
        mi2_data::ArtisanRecipe {
            id: "test:CraftRare".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Craft Rare".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:RawMat".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "test:RareOut".into(),
                quantity: 1,
                chance: 0.2,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    cat.quests.insert(
        "test:RareCraftQuest".into(),
        Quest {
            id: "test:RareCraftQuest".into(),
            display_name: "Rare Craft".into(),
            description: None,
            category: None,
            step_count: 1,
            ignore_completion: false,
            steps: vec![QuestStep {
                id: "s0".into(),
                description: None,
                completed_description: None,
                tasks: vec![QuestStepTask {
                    id: "t0".into(),
                    goals: vec![json!({
                        "Type": "MelvorBase:ArtisanCreateRecipe",
                        "Data": {
                            "Recipe": "test:CraftRare",
                            "MaxProgress": 10,
                            "UseOutputQuantity": true
                        }
                    })],
                    condition_goals: vec![],
                    cost_items: vec![],
                    cost_currencies: vec![],
                }],
            }],
            visual_required: QuestVisualRequirements::default(),
            visual_recommended: QuestVisualRequirements::default(),
            rewards: Default::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Smithing", 10);
    profile.set_skill_level("MelvorBase:Woodcutting", 10);
    // Start with 10 RawMat in bank: if chance=0.2 were ignored (10 actions), 0 gathering would be priced!
    // With chance=0.2 (50 actions), 40 extra RawMat must be gathered (~0.40h).
    profile.owned_pool.set_bank_quantity("test:RawMat", 10);

    let rep = plan_quest_progression(
        &cat,
        &QuestProgressionRequest {
            profile,
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("quest plan");
    let q = rep
        .quests
        .iter()
        .find(|q| q.quest_id == "test:RareCraftQuest")
        .expect("RareCraftQuest");
    assert!(
        q.total_estimated_hours >= 0.35,
        "20% chance recipe needing 10 outputs must size 50 actions (40 extra RawMat ~0.40h), got {}h",
        q.total_estimated_hours
    );
}

// ---------------------------------------------------------------------------
// P1 #4 (#133): Same-task Provide + ActionGainItem preserves starting bank
//               balance and reports accurate owned_in_bank.
// ---------------------------------------------------------------------------
#[test]
fn quests_p1_4_same_task_provide_and_action_gain_preserves_bank_for_next_step() {
    let mut cat = mk_basic_combat_catalog();
    cat.skills.insert(
        "MelvorBase:Woodcutting".into(),
        mk_skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    cat.items
        .insert("test:PineLog".into(), mk_item("test:PineLog", "Pine Log", 5));
    // Gathering 1 PineLog takes 36s (0.01h).
    cat.woodcutting_recipes.insert(
        "test:CutPine".into(),
        mi2_data::WoodcuttingRecipe {
            id: "test:CutPine".into(),
            display_name: "Cut Pine".into(),
            icon: String::new(),
            category: Some("MelvorBase:Trees".into()),
            subcategory: None,
            base_experience: 10.0,
            base_interval: 36_000.0,
            product: ItemQty {
                item_id: "test:PineLog".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Step 0: Task has BOTH `Provide 10× PineLog` AND `ActionGainItem 10× PineLog`.
    // Step 1: Task has `Provide 10× PineLog`.
    // Player starts with 10 PineLog in bank -> Step 0 produces 10 and turns in 10 (still has 10 left!)
    // -> Step 1 turns in those remaining 10 with 0.0h gathering!
    cat.quests.insert(
        "test:ProvideAndGain".into(),
        Quest {
            id: "test:ProvideAndGain".into(),
            display_name: "Provide And Gain".into(),
            description: None,
            category: None,
            step_count: 2,
            ignore_completion: false,
            steps: vec![
                QuestStep {
                    id: "s0".into(),
                    description: None,
                    completed_description: None,
                    tasks: vec![QuestStepTask {
                        id: "t0".into(),
                        goals: vec![json!({
                            "Type": "MelvorBase:ActionGainItem",
                            "Data": {
                                "Item": "test:PineLog",
                                "MaxProgress": 10
                            }
                        })],
                        condition_goals: vec![],
                        cost_items: vec![ItemQty {
                            item_id: "test:PineLog".into(),
                            quantity: 10,
                        }],
                        cost_currencies: vec![],
                    }],
                },
                QuestStep {
                    id: "s1".into(),
                    description: None,
                    completed_description: None,
                    tasks: vec![QuestStepTask {
                        id: "t1".into(),
                        goals: vec![],
                        condition_goals: vec![],
                        cost_items: vec![ItemQty {
                            item_id: "test:PineLog".into(),
                            quantity: 10,
                        }],
                        cost_currencies: vec![],
                    }],
                },
            ],
            visual_required: QuestVisualRequirements::default(),
            visual_recommended: QuestVisualRequirements::default(),
            rewards: Default::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Woodcutting", 10);
    profile.owned_pool.set_bank_quantity("test:PineLog", 10);

    let rep = plan_quest_progression(
        &cat,
        &QuestProgressionRequest {
            profile,
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("quest plan");
    let q = rep
        .quests
        .iter()
        .find(|q| q.quest_id == "test:ProvideAndGain")
        .expect("ProvideAndGain");
    let s0 = &q.steps[0];
    let s1 = &q.steps[1];
    let gain_obj = s0
        .objectives
        .iter()
        .find(|o| o.kind != "Provide")
        .expect("ActionGainItem objective");
    assert_eq!(
        gain_obj.owned_in_bank, 10,
        "ActionGainItem in same task as Provide must report true pre-task owned_in_bank (10), not 0"
    );
    let s1_provide = &s1.objectives[0];
    assert_eq!(
        s1_provide.owned_in_bank, 10,
        "Step 1 must still see 10 PineLog in remaining_bank after Step 0 produced 10 and provided 10"
    );
    assert!(
        s1_provide.estimated_hours.abs() < 1e-9,
        "Step 1 Provide 10× PineLog should be covered by remaining bank (got {}h)",
        s1_provide.estimated_hours
    );
}

// ---------------------------------------------------------------------------
// P1 #5 (#133): flush_profile_stocks() crossing a `quantity > 1` gate still
//               invalidates MicroBracketCache handle on next lookup.
// ---------------------------------------------------------------------------
#[test]
fn combat_p1_5_flush_profile_stocks_does_not_bypass_qty_gate_cache_invalidation() {
    let mut cat = mk_basic_combat_catalog();
    let mut enemy = mk_enemy(
        "test:GateTarget",
        5.0,
        0.0,
        vec![EnemyStanceWeight {
            stance_id: "MelvorBase:Stab".into(),
            weight: 1.0,
        }],
    );
    enemy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 300_000.0);
    cat.enemies.insert(enemy.id.clone(), enemy.clone());
    cat.combat_areas.insert(
        "test:GateArea".into(),
        mk_area("test:GateArea", vec!["test:GateTarget"], vec![]),
    );
    let mut food = mk_item("test:Bread", "Bread", 1);
    food.capabilities.food = Some(mi2_data::FoodCapability {
        base_healing: 50,
        bonuses: None,
        bonuses_component: None,
    });
    cat.items.insert(food.id.clone(), food);

    // Quantity-equipped charm gated on `EquipmentItemEquipped { quantity: 5 }` via a passive bonus.
    let mut charm = mk_item("test:StackCharm", "Stack Charm", 10);
    charm.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Chest".into(),
        occupies_slots: vec![],
        can_equip_quantity: true,
        stats: CombatStatsBlock::default(),
        bonuses: None,
        requirements: vec![],
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    cat.items.insert(charm.id.clone(), charm);

    // Mastery guild bonus with an `EquipmentItemEquipped { quantity: 5 }` requirement!
    cat.mastery_guild_bonuses.insert(
        "test:AutoEat".into(),
        MasteryGuildBonus {
            id: "test:AutoEat".into(),
            skill_id: Some("MelvorBase:Combat".into()),
            display_name: "AutoEat".into(),
            requirements: vec![],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                bonuses: Some(ModifierBundle {
                    component: vec![
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:Character".into(),
                                name: "AutoEatThreshold".into(),
                            },
                            value: 0.4,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:Character".into(),
                                name: "AutoEatHPLimit".into(),
                            },
                            value: 0.6,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:Character".into(),
                                name: "AutoEatEfficiency".into(),
                            },
                            value: 1.0,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                    ],
                    ..Default::default()
                }),
                ..Default::default()
            },
        },
    );
    // Add a MasteryGuildBonus gated on `EquipmentItemEquipped { item_id: StackCharm, quantity: 5 }`
    // so `collect_qty_gate_thresholds` registers `test:StackCharm -> [5]` and `hash_env` depends on it!
    cat.mastery_guild_bonuses.insert(
        "test:StackGateBonus".into(),
        MasteryGuildBonus {
            id: "test:StackGateBonus".into(),
            skill_id: Some("MelvorBase:Combat".into()),
            display_name: "Stack Gate Bonus".into(),
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::EquipmentItemEquipped {
                    item_id: "test:StackCharm".into(),
                    quantity: 5,
                },
            }],
            custom_description: None,
            rewards: MasteryGuildBonusRewards::default(),
        },
    );

    let mut profile = mk_combat_profile(40);
    profile.mastery_guild_bonuses.insert("test:AutoEat".into());
    profile.owned_pool.mark_owned("test:StackCharm");
    profile.owned_pool.set_consumable_quantity("test:Bread", 100);
    profile
        .owned_pool
        .set_consumable_quantity("test:StackCharm", 10);
    let mut lo = SkillLoadout {
        food: Some(mi2_data::profile::ConsumableSlotConfig::new(
            "test:Bread",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    lo.equipment
        .insert("MelvorBase:Chest".into(), "test:StackCharm".into());
    lo.extra_consumables.insert(
        "MelvorBase:Chest".into(),
        mi2_data::profile::ConsumableSlotConfig::new("test:StackCharm", DepletionMode::Deplete),
    );
    let cfg = CombatSimConfig::default();
    let cache = MicroBracketCache::with_capacity(16, 64);

    let mut session = CombatSessionState::new(&cat, &profile, &lo, 500, &cfg);
    let before = cache
        .get_or_populate(
            &cat,
            &mut session,
            "test:GateTarget",
            Some("test:GateArea"),
            false,
            &cfg,
        )
        .expect("bracket at qty=10");

    // Simulate stock crossing the quantity=5 gate (10 -> 4, staying > 0!), followed by an
    // intermediate snapshot lookup (which triggers `flush_profile_stocks()` and clears `profile_stocks_dirty`!).
    session.sync_pool_stock("test:StackCharm", 4);
    let _ = session.get_or_build_snapshot(
        &cat,
        &enemy,
        "MelvorBase:Stab",
        Some("test:GateArea"),
        false,
        &cfg,
    );

    // Next bracket lookup via `get_or_populate` / `get_for_trial` MUST NOT reuse the stale qty=10 handle!
    let mut fresh_4 = CombatSessionState::new(&cat, &session.profile, &lo, 500, &cfg);
    let canonical_4 = cache
        .get_or_populate(
            &cat,
            &mut fresh_4,
            "test:GateTarget",
            Some("test:GateArea"),
            false,
            &cfg,
        )
        .expect("canonical bracket at qty=4");
    assert!(
        !Arc::ptr_eq(&before, &canonical_4),
        "crossing quantity=5 EquipmentItemEquipped gate must produce a distinct bracket entry"
    );

    let after = cache
        .get_or_populate(
            &cat,
            &mut session,
            "test:GateTarget",
            Some("test:GateArea"),
            false,
            &cfg,
        )
        .expect("bracket after flush crossing qty=5 gate");
    assert!(
        Arc::ptr_eq(&after, &canonical_4),
        "intermediate flush_profile_stocks() must not hide quantity>1 gate crossing from MicroBracketCache"
    );
}
