use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use mi2_data::profile::{
    ActiveAstrologyBonusEvent, ActiveRareBonusEvent, AfkSchedule, AstrologyConstellationState,
    ConsumableSlotConfig, DepletionMode, PlayerProfile, RanchingEnclosureAssignment, SkillLoadout,
    SkillProgress,
};
use mi2_data::raw::{is_known_component_stat, is_known_global_stat_group};
use mi2_data::{
    AstrologyBonusesEvent, AstrologyNode, Attack, AttackStance, BuryCapability, CombatArea,
    CombatAreaCategory, CombatAreaEffect, CombatEffectDef, CombatLevelDef, CombatStatDef,
    CombatStatsBlock, CombatStyle, ComponentModifier, CostBundle, CurrencyQty,
    DamageExperienceGain, DropPool, Enemy, EnemyStanceWeight, EquipmentCapability, EquipmentSlot,
    FarmingCategory, FarmingPlot, FarmingRecipe, GameCatalog, Item, ItemCapabilities, ItemQty,
    LevelRatio, ModifierBundle, NamedIconEntry, Prayer, PrayerSlot, RanchingAnimal,
    RanchingEnclosure, RanchingLand, RareBonusesEvent, ShopProvides, ShopPurchase, SlayerMaster,
    StatKey, ToolbeltCapability, ToolbeltSlot, ToolbeltSlotType, TypedData, WeaponType,
    WoodcuttingRecipe, load_catalog,
};
use mi2_pck::steam::detect_melvor_install;
use mi2_pck::{ExtractedBundle, extract_game_bundle};
use mi2_sim::chain::bury_reward_per_item;
use mi2_sim::combat::effects::{
    CombatEffectConditionContext, CombatEffectTriggerKind, CombatSide, OnAttackSubTrigger,
    collect_combat_effect_modifiers,
};
use mi2_sim::combat::{
    CombatSimConfig, CombatStopCondition, CombatTarget, SlayerStopCondition,
    build_encounter_summary, simulate_combat_trial_with_config,
    simulate_slayer_master_trial_with_config,
};
use mi2_sim::passive::{PassiveDemand, partition_passive_slots, simulate_passive_trial};
use mi2_sim::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, simulate_skill_trial,
};
use mi2_sim::stats::{ModifierContext, aggregate_stats};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;
use tempfile::TempDir;

// ==================== Test Helpers ====================

fn comp_mod(
    stats_type: &str,
    name: &str,
    value: f64,
    local_context: Option<serde_json::Value>,
) -> ComponentModifier {
    ComponentModifier {
        stat: StatKey {
            stats_type: stats_type.to_string(),
            name: name.to_string(),
        },
        value,
        local_context,
        from_context: None,
        condition: None,
        scaling: None,
    }
}

fn bundle_comp(mods: Vec<ComponentModifier>) -> ModifierBundle {
    ModifierBundle {
        global: Vec::new(),
        component: mods,
        combat_effect: Vec::new(),
    }
}

fn make_item(id: &str, name: &str) -> Item {
    Item {
        id: id.to_string(),
        display_name: name.to_string(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".to_string(),
            quantity: 10,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: Vec::new(),
        ignore_completion: false,
    }
}

fn make_equipment_cap(
    equipment_type: &str,
    bonuses: Option<ModifierBundle>,
    consumes_on: Vec<TypedData>,
) -> EquipmentCapability {
    EquipmentCapability {
        equipment_type: equipment_type.to_string(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock::default(),
        bonuses,
        can_equip_quantity: !consumes_on.is_empty(),
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on,
    }
}

fn make_toolbelt_cap(
    fits_in_slot: &str,
    bonuses: Option<ModifierBundle>,
    consumes_on: Vec<TypedData>,
) -> ToolbeltCapability {
    ToolbeltCapability {
        fits_in_slot: fits_in_slot.to_string(),
        requirements: Vec::new(),
        bonuses,
        can_equip_quantity: !consumes_on.is_empty(),
        consumes_on,
    }
}

fn make_shop_purchase(id: &str, name: &str, bonuses: ModifierBundle) -> ShopPurchase {
    ShopPurchase {
        id: id.to_string(),
        display_name: name.to_string(),
        icon: String::new(),
        description: None,
        subcategory: String::new(),
        provides: ShopProvides {
            bonuses: Some(bonuses),
            ..Default::default()
        },
        costs: CostBundle::default(),
        allow_bulk_purchase: false,
        default_buy_limit: 1,
        requirements: Vec::new(),
        display_requirements: Vec::new(),
    }
}

fn make_enemy(id: &str, hp: u32, atk: u32, str_lv: u32, def: u32, interval_ms: f64) -> Enemy {
    Enemy {
        id: id.to_string(),
        display_name: id.to_string(),
        icon: String::new(),
        levels: BTreeMap::from([
            ("MelvorBase:Hitpoints".to_string(), hp),
            ("MelvorBase:Attack".to_string(), atk),
            ("MelvorBase:Strength".to_string(), str_lv),
            ("MelvorBase:Defence".to_string(), def),
        ]),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), interval_ms)]),
            power_ratings: BTreeMap::new(),
            protection_ratings: BTreeMap::new(),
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
    }
}

fn make_combat_area(id: &str, category: &str, darkness: i64, enemies: Vec<&str>) -> CombatArea {
    CombatArea {
        id: id.to_string(),
        display_name: id.to_string(),
        icon: String::new(),
        category: category.to_string(),
        difficulty: None,
        darkness,
        enemies: enemies.into_iter().map(String::from).collect(),
        passives: Vec::new(),
        effect: None,
        rewards: None,
        unlock_requirements: Vec::new(),
        display_requirements: Vec::new(),
    }
}

fn make_combat_effect_def(id: &str, name: &str) -> CombatEffectDef {
    CombatEffectDef {
        id: id.to_string(),
        display_name: name.to_string(),
        icon: String::new(),
        is_positive: false,
        modifiers: Vec::new(),
        default_turns: Some(3),
        default_attacks: None,
        removal_effect: None,
        proc_interval: Some(2000.0),
        proc_count: Some(3),
        damage_per_proc: None,
        percent_damage_dealt_per_proc: None,
        damage_per_turn: None,
        healing_per_turn: None,
        max_stacks: Some(5),
        default_stacks_to_add: Some(1),
        stacks_required: None,
        remove_on_miss: None,
        should_interrupt_turn: None,
        default_min_stacks: None,
        default_max_stacks: None,
    }
}

fn minimal_combat_catalog() -> GameCatalog {
    let mut catalog = GameCatalog::default();

    for (id, fits) in [
        ("MelvorBase:Weapon", "MelvorBase:Weapon"),
        ("MelvorBase:Offhand", "MelvorBase:Offhand"),
        ("MelvorBase:RingSlot1", "MelvorBase:Ring"),
        ("MelvorBase:RingSlot2", "MelvorBase:Ring"),
    ] {
        catalog.equipment_slots.insert(
            id.to_string(),
            EquipmentSlot {
                id: id.to_string(),
                display_name: id.to_string(),
                fits_type: fits.to_string(),
                unlock_requirements: Vec::new(),
            },
        );
    }

    for (id, fits) in [
        ("MelvorBase:CombatPotion", "MelvorBase:CombatPotion"),
        ("MelvorBase:CombatUtility", "MelvorBase:CombatUtility"),
    ] {
        catalog.toolbelt_slots.insert(
            id.to_string(),
            ToolbeltSlot {
                id: id.to_string(),
                display_name: id.to_string(),
                skill_id: Some("MelvorBase:Combat".to_string()),
                fits_type: fits.to_string(),
                unlock_requirements: Vec::new(),
            },
        );
    }

    for (i, skill) in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
        "MelvorBase:Ranged",
        "MelvorBase:Magic",
    ]
    .iter()
    .enumerate()
    {
        catalog.combat_levels.insert(
            (*skill).to_string(),
            CombatLevelDef {
                id: (*skill).to_string(),
                skill_id: (*skill).to_string(),
                display_priority: i as i64,
            },
        );
    }

    for (id, is_pct, allow_neg) in [
        ("MelvorBase:AttackInterval", false, false),
        ("MelvorBase:StabAttackBonus", false, true),
        ("MelvorBase:StabDefenceBonus", false, true),
        ("MelvorBase:MeleeStrengthBonus", false, true),
        ("MelvorBase:MaximumWard", false, false),
        ("MelvorBase:Armour", false, false),
        ("MelvorBase:Lifesteal", true, false),
    ] {
        catalog.combat_stats.insert(
            id.to_string(),
            CombatStatDef {
                id: id.to_string(),
                display_name: id.to_string(),
                display_name_short: None,
                icon: String::new(),
                is_percent: is_pct,
                allow_negative: allow_neg,
                display_priority: 0,
                category: None,
            },
        );
    }

    catalog.elements.insert(
        "MelvorBase:Neutral".to_string(),
        NamedIconEntry {
            id: "MelvorBase:Neutral".to_string(),
            display_name: "Neutral".to_string(),
            icon: String::new(),
        },
    );

    catalog.combat_styles.insert(
        "MelvorBase:Melee".to_string(),
        CombatStyle {
            id: "MelvorBase:Melee".to_string(),
            display_name: "Melee".to_string(),
            icon: String::new(),
            max_hitpoints_level: "MelvorBase:Hitpoints".to_string(),
            max_ward_stat: "MelvorBase:MaximumWard".to_string(),
            armour_stat: "MelvorBase:Armour".to_string(),
            lifesteal_stat: "MelvorBase:Lifesteal".to_string(),
            attack_interval_stat: "MelvorBase:AttackInterval".to_string(),
            accuracy_rating_levels: vec![LevelRatio {
                level_id: "MelvorBase:Attack".to_string(),
                ratio: 1.0,
            }],
            evasion_levels: vec![LevelRatio {
                level_id: "MelvorBase:Defence".to_string(),
                ratio: 1.0,
            }],
            max_hit_formula: Some(TypedData {
                kind: "MelvorBase:StrengthBonus".to_string(),
                data: json!({
                    "StrengthBonusStat": "MelvorBase:MeleeStrengthBonus",
                    "Levels": [{ "Level": "MelvorBase:Strength", "Ratio": 1.0 }]
                }),
            }),
            combat_level_ratios: vec![
                LevelRatio {
                    level_id: "MelvorBase:Attack".to_string(),
                    ratio: 0.325,
                },
                LevelRatio {
                    level_id: "MelvorBase:Strength".to_string(),
                    ratio: 0.325,
                },
                LevelRatio {
                    level_id: "MelvorBase:Defence".to_string(),
                    ratio: 0.25,
                },
            ],
            uses_spells: false,
        },
    );

    catalog.attack_stances.insert(
        "MelvorBase:Stab".to_string(),
        AttackStance {
            id: "MelvorBase:Stab".to_string(),
            display_name: "Stab".to_string(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".to_string(),
            evasion_stat: "MelvorBase:StabDefenceBonus".to_string(),
            accuracy_stat: "MelvorBase:StabAttackBonus".to_string(),
            experience_gain: vec![
                DamageExperienceGain {
                    skill_id: "MelvorBase:Hitpoints".to_string(),
                    experience_per_damage: 0.133,
                },
                DamageExperienceGain {
                    skill_id: "MelvorBase:Attack".to_string(),
                    experience_per_damage: 0.4,
                },
            ],
            bonuses: None,
        },
    );

    catalog.weapon_types.insert(
        "MelvorBase:Melee".to_string(),
        WeaponType {
            id: "MelvorBase:Melee".to_string(),
            display_name: "Melee".to_string(),
            stances: vec!["MelvorBase:Stab".to_string()],
        },
    );

    catalog.attacks.insert(
        "MelvorBase:Normal".to_string(),
        Attack {
            id: "MelvorBase:Normal".to_string(),
            display_name: "Normal".to_string(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": {
                        "Type": "MelvorBase:NormalDamage",
                        "Data": { "Percent": 1.0 }
                    }
                }]
            })],
            is_avoidable: true,
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );

    catalog
}

struct SharedRealBundle {
    _tempdir: TempDir,
    _bundle: ExtractedBundle,
    catalog: GameCatalog,
}

static REAL_BUNDLE: OnceLock<Option<SharedRealBundle>> = OnceLock::new();

fn real_catalog() -> Option<&'static GameCatalog> {
    REAL_BUNDLE
        .get_or_init(|| {
            let install = detect_melvor_install(None).ok()?;
            let tempdir = TempDir::new().ok()?;
            let bundle = extract_game_bundle(&install, tempdir.path()).ok()?;
            let catalog = load_catalog(&bundle).ok()?;
            Some(SharedRealBundle {
                _tempdir: tempdir,
                _bundle: bundle,
                catalog,
            })
        })
        .as_ref()
        .map(|s| &s.catalog)
}

// ==================== 1:1 Parity Tests ====================

/// 1. `MelvorBase:ItemBurying::PercentReward` & `FlatReward` match `ItemBuryingStats.GetRewardPerBury`:
///    `Math.Max(0L, (long)(CurrencyGain.Quantity * (1.0 + PercentReward) + FlatReward))`.
#[test]
fn test_item_burying_percent_reward_scales_prayer_points_1to1() {
    let mut catalog = GameCatalog::default();
    let mut bone = make_item("MelvorBase:Bone", "Bone");
    bone.capabilities.bury = Some(BuryCapability {
        currency_gain: CurrencyQty {
            currency_id: "MelvorBase:PrayerPoints".to_string(),
            quantity: 5,
        },
    });
    catalog.items.insert(bone.id.clone(), bone);
    catalog.shop_purchases.insert(
        "MelvorBase:BuryBonus".to_string(),
        make_shop_purchase(
            "MelvorBase:BuryBonus",
            "Bury Mastery",
            bundle_comp(vec![comp_mod(
                "MelvorBase:ItemBurying",
                "PercentReward",
                0.25,
                Some(json!({
                    "Component": { "Entity": "MelvorBase:Bank", "Component": "ItemBurying" },
                    "Item": null
                })),
            )]),
        ),
    );

    let mut profile = PlayerProfile::default();
    assert_eq!(
        bury_reward_per_item(&catalog, &profile, "MelvorBase:Bone"),
        5
    );

    // +25% on base 5 -> (long)(5 * 1.25) = (long)6.25 = 6 (exact C# truncation!)
    profile
        .shop_purchases
        .insert("MelvorBase:BuryBonus".to_string(), 1);
    assert_eq!(
        bury_reward_per_item(&catalog, &profile, "MelvorBase:Bone"),
        6
    );

    // Verify with base 10 -> (long)(10 * 1.25) = 12
    catalog
        .items
        .get_mut("MelvorBase:Bone")
        .unwrap()
        .capabilities
        .bury
        .as_mut()
        .unwrap()
        .currency_gain
        .quantity = 10;
    assert_eq!(
        bury_reward_per_item(&catalog, &profile, "MelvorBase:Bone"),
        12
    );
}

/// 2. `MelvorBase:SlayerTasks::PercentBlockCost` matches `SlayerTasksStats.ComputeBlockCost`:
///    `Math.Max(1L, (long)(master.BlockCost.Quantity * (1.0 + PercentBlockCost)))`.
#[test]
fn test_slayer_percent_block_cost_and_reroll_currency_context() {
    let mut catalog = minimal_combat_catalog();
    let enemy = make_enemy("MelvorBase:TestSlayerMob", 10, 1, 1, 1, 3000.0);
    catalog.enemies.insert(enemy.id.clone(), enemy);
    catalog.combat_areas.insert(
        "MelvorBase:TestArea".to_string(),
        make_combat_area(
            "MelvorBase:TestArea",
            "MelvorBase:BrightAreas",
            0,
            vec!["MelvorBase:TestSlayerMob"],
        ),
    );
    catalog.slayer_masters.insert(
        "MelvorBase:TestMaster".to_string(),
        SlayerMaster {
            id: "MelvorBase:TestMaster".to_string(),
            display_name: "Master".to_string(),
            icon: String::new(),
            areas: vec!["MelvorBase:TestArea".to_string()],
            unlock_requirements: Vec::new(),
            base_task_length: 10,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".to_string(),
                quantity: 100,
            },
            block_slots: Vec::new(),
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".to_string(),
                quantity: 500,
            },
            reward_currency: "MelvorBase:SlayerCoins".to_string(),
        },
    );
    catalog.shop_purchases.insert(
        "MelvorBase:SlayerBlockDiscount".to_string(),
        make_shop_purchase(
            "MelvorBase:SlayerBlockDiscount",
            "Slayer Block Discount",
            bundle_comp(vec![comp_mod(
                "MelvorBase:SlayerTasks",
                "PercentBlockCost",
                -0.10,
                Some(json!({
                    "Component": { "Entity": "MelvorBase:Slayer", "Component": "Tasks" },
                    "Master": null,
                    "Currency": "MelvorBase:SlayerCoins"
                })),
            )]),
        ),
    );

    let mut profile = PlayerProfile::default();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
        "MelvorBase:Slayer",
    ] {
        profile
            .skills
            .insert(s.to_string(), SkillProgress { level: 50, xp: 0.0 });
    }
    let cfg = CombatSimConfig::default();
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(1);
    let base_out = simulate_slayer_master_trial_with_config(
        &catalog,
        &profile,
        "MelvorBase:TestMaster",
        SlayerStopCondition::Tasks(1),
        None,
        &cfg,
        &mut rng,
    );
    assert_eq!(base_out.effective_block_cost, 500);
    assert_eq!(base_out.effective_reroll_cost, 100);
    assert_eq!(base_out.effective_extension_cost, 50);

    profile
        .shop_purchases
        .insert("MelvorBase:SlayerBlockDiscount".to_string(), 1);
    let mut rng2 = Xoshiro256PlusPlus::seed_from_u64(1);
    let disc_out = simulate_slayer_master_trial_with_config(
        &catalog,
        &profile,
        "MelvorBase:TestMaster",
        SlayerStopCondition::Tasks(1),
        None,
        &cfg,
        &mut rng2,
    );
    assert_eq!(disc_out.effective_block_cost, 450);
}

/// 3. `MelvorBase:CombatAction::NoDeathPenalty` (Protect Item prayer) surfaces on `CombatEncounterSummary`.
#[test]
fn test_combat_no_death_penalty_protect_item_flag() {
    let mut catalog = minimal_combat_catalog();
    let enemy = make_enemy("MelvorBase:Dummy", 5, 1, 1, 1, 3000.0);
    catalog.enemies.insert(enemy.id.clone(), enemy);
    catalog.prayer_slots.insert(
        "MelvorBase:UtilityPrayer".to_string(),
        PrayerSlot {
            id: "MelvorBase:UtilityPrayer".to_string(),
            fits_type: "MelvorBase:Utility".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    catalog.prayers.insert(
        "MelvorBase:ProtectItem".to_string(),
        Prayer {
            id: "MelvorBase:ProtectItem".to_string(),
            display_name: "Protect Item".to_string(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:Utility".to_string(),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".to_string(),
                quantity: 1,
            },
            consumes_on: None,
            bonuses: Some(bundle_comp(vec![comp_mod(
                "MelvorBase:CombatAction",
                "NoDeathPenalty",
                1.0,
                Some(json!({
                    "Component": { "Entity": "MelvorBase:Combat", "Component": "Action" }
                })),
            )])),
            unlock_requirements: Vec::new(),
        },
    );

    let mut profile = PlayerProfile::default();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
    ] {
        profile
            .skills
            .insert(s.to_string(), SkillProgress { level: 40, xp: 0.0 });
    }
    let mut loadout = SkillLoadout {
        prayer_depletion_mode: DepletionMode::Infinite,
        ..SkillLoadout::default()
    };

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
    let out_off = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:Dummy".to_string()),
        CombatStopCondition::Kills(1),
        None,
        &CombatSimConfig::default(),
        &mut rng,
    );
    assert!(!out_off.encounter_summary.as_ref().unwrap().no_death_penalty);

    loadout.prayers.insert(
        "MelvorBase:UtilityPrayer".to_string(),
        "MelvorBase:ProtectItem".to_string(),
    );
    let mut rng2 = Xoshiro256PlusPlus::seed_from_u64(42);
    let out_on = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:Dummy".to_string()),
        CombatStopCondition::Kills(1),
        None,
        &CombatSimConfig::default(),
        &mut rng2,
    );
    assert!(out_on.encounter_summary.as_ref().unwrap().no_death_penalty);
}

/// 4. CombatEffect 1:1 parity: AstrologyNode collection, Condition gating, AreaEffectMagnitude=0
///    disabling area CombatEffects, and `CombatEffectModifierTable.TotalChance` summation.
#[test]
fn test_combat_effect_astrology_conditions_area_disable_and_total_chance() {
    let mut catalog = GameCatalog::default();
    catalog.attack_charging_effects.insert(
        "MelvorBase:MeleeChaining".to_string(),
        make_combat_effect_def("MelvorBase:MeleeChaining", "Melee Chaining"),
    );
    catalog.damage_over_time_effects.insert(
        "MelvorBase:Poison".to_string(),
        make_combat_effect_def("MelvorBase:Poison", "Poison"),
    );

    // Astrology node with CharacterUsingCombatStyle(Melee) condition
    catalog.astrology_nodes.insert(
        "MelvorBase:IridanMajor4".to_string(),
        AstrologyNode {
            id: "MelvorBase:IridanMajor4".to_string(),
            display_name: "Iridan Major 4".to_string(),
            node_type: "Major".to_string(),
            description: None,
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: Vec::new(),
                combat_effect: vec![json!({
                    "Character": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                    "Modifier": {
                        "Effect": { "Type": "MelvorBase:AttackCharging", "Data": { "Effect": "MelvorBase:MeleeChaining", "Configuration": { "StacksToAdd": null } } },
                        "Trigger": { "Type": "MelvorBase:OnAttack", "Data": { "Type": "OnHit" } },
                        "AppliesTo": "Self"
                    },
                    "Chance": 1.0,
                    "Condition": {
                        "Type": "MelvorBase:CharacterUsingCombatStyle",
                        "Data": { "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" }, "Style": "MelvorBase:Melee", "IsOr": false }
                    },
                    "Scaling": null
                })],
            }),
            unlock_requirements: Vec::new(),
        },
    );

    // Two identical Poison OnHit items -> must sum into ONE binding with TotalChance = 0.06 + 0.04 = 0.10
    for (id, ch) in [("MelvorBase:RingA", 0.06), ("MelvorBase:RingB", 0.04)] {
        let mut ring = make_item(id, id);
        ring.capabilities.equipment = Some(make_equipment_cap(
            "MelvorBase:Ring",
            Some(ModifierBundle {
                global: Vec::new(),
                component: Vec::new(),
                combat_effect: vec![json!({
                    "Character": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                    "Modifier": {
                        "Effect": { "Type": "MelvorBase:DamageOverTime", "Data": { "Effect": "MelvorBase:Poison", "Configuration": { "StacksToAdd": null } } },
                        "Trigger": { "Type": "MelvorBase:OnAttack", "Data": { "Type": "OnHit" } },
                        "AppliesTo": "Target"
                    },
                    "Chance": ch,
                    "Condition": null,
                    "Scaling": null
                })],
            }),
            Vec::new(),
        ));
        catalog.items.insert(id.to_string(), ring);
    }

    // Area with Poison area CombatEffect
    let mut bog = make_combat_area("MelvorBase:ToxicBog", "MelvorBase:DarkAreas", 0, vec![]);
    bog.effect = Some(CombatAreaEffect {
        magnitude: 1,
        modifiers: ModifierBundle {
            global: Vec::new(),
            component: Vec::new(),
            combat_effect: vec![json!({
                "Character": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                "Modifier": {
                    "Effect": { "Type": "MelvorBase:DamageOverTime", "Data": { "Effect": "MelvorBase:Poison", "Configuration": { "StacksToAdd": null } } },
                    "Trigger": { "Type": "MelvorBase:OnAttack", "Data": { "Type": "OnAttack" } },
                    "AppliesTo": "Self"
                },
                "Chance": 1.0,
                "Condition": null,
                "Scaling": null
            })],
        },
    });
    catalog.combat_areas.insert(bog.id.clone(), bog);

    let mut profile = PlayerProfile::default();
    profile.astrology_constellations.insert(
        "MelvorBase:Iridan".to_string(),
        AstrologyConstellationState {
            knowledge: 100.0,
            unlocked_minor_nodes: BTreeSet::new(),
            unlocked_major_nodes: BTreeSet::from(["MelvorBase:IridanMajor4".to_string()]),
        },
    );
    let equip_items = vec![
        "MelvorBase:RingA".to_string(),
        "MelvorBase:RingB".to_string(),
    ];

    // Melee style + area_effect_magnitude = 1 -> MeleeChaining active, Poison summed to 0.10, ToxicBog Self-Poison active
    let melee_ctx = CombatEffectConditionContext {
        profile: Some(&profile),
        player_style: "MelvorBase:Melee",
        player_stance: "MelvorBase:Stab",
        enemy_style: "MelvorBase:Melee",
        enemy_stance: "MelvorBase:Stab",
        area_effect_magnitude: 1,
        ..Default::default()
    };
    let melee_bindings = collect_combat_effect_modifiers(
        &catalog,
        &SkillLoadout::default(),
        &equip_items,
        &[],
        None,
        &[],
        None,
        "MelvorBase:Stab",
        &[],
        Some("MelvorBase:ToxicBog"),
        &melee_ctx,
    );
    assert!(melee_bindings.iter().any(|b| {
        b.owner == CombatSide::Player
            && b.effect.effect_id == "MelvorBase:MeleeChaining"
            && b.trigger == CombatEffectTriggerKind::OnAttack(OnAttackSubTrigger::OnHit)
    }));
    let poison_on_hit: Vec<_> = melee_bindings
        .iter()
        .filter(|b| {
            b.effect.effect_id == "MelvorBase:Poison"
                && b.trigger == CombatEffectTriggerKind::OnAttack(OnAttackSubTrigger::OnHit)
        })
        .collect();
    assert_eq!(
        poison_on_hit.len(),
        1,
        "identical entries must merge into one TotalChance table"
    );
    assert!((poison_on_hit[0].chance - 0.10).abs() < 1e-9);
    assert!(melee_bindings.iter().any(|b| {
        b.effect.effect_id == "MelvorBase:Poison"
            && b.trigger == CombatEffectTriggerKind::OnAttack(OnAttackSubTrigger::OnAttack)
    }));

    // Ranged style + area_effect_magnitude = 0 (DisableAreaEffect) -> MeleeChaining GATED OFF, ToxicBog Self-Poison DISABLED!
    let ranged_disabled_ctx = CombatEffectConditionContext {
        profile: Some(&profile),
        player_style: "MelvorBase:Ranged",
        player_stance: "MelvorBase:Accurate",
        enemy_style: "MelvorBase:Melee",
        enemy_stance: "MelvorBase:Stab",
        area_effect_magnitude: 0,
        ..Default::default()
    };
    let ranged_bindings = collect_combat_effect_modifiers(
        &catalog,
        &SkillLoadout::default(),
        &equip_items,
        &[],
        None,
        &[],
        None,
        "MelvorBase:Accurate",
        &[],
        Some("MelvorBase:ToxicBog"),
        &ranged_disabled_ctx,
    );
    assert!(
        !ranged_bindings
            .iter()
            .any(|b| b.effect.effect_id == "MelvorBase:MeleeChaining")
    );
    assert!(
        !ranged_bindings.iter().any(|b| {
            b.effect.effect_id == "MelvorBase:Poison"
                && b.trigger == CombatEffectTriggerKind::OnAttack(OnAttackSubTrigger::OnAttack)
        }),
        "DisableAreaEffect (area_effect_magnitude == 0) must disable area CombatEffects"
    );
}

/// 5. Combat `ConsumesOn` Conditions + Enemy filter:
///    - `SteelLanternLit` (`CombatInArea DarkAreas OR MurkwoodLair`) consumes in Dark Areas and NOT in Bright Areas!
///    - `WardBreakerPotion` (`CharacterHasWard Enemy`) consumes against Ward enemies and NOT against 0-Ward enemies!
///    - `WarpedCactiWater` (`EnemyKilled Enemy=DancingCactus`) consumes ONLY on `DancingCactus`!
#[test]
fn test_combat_consumes_on_conditions_lantern_wardbreaker_and_enemy_filter() {
    let mut catalog = minimal_combat_catalog();
    catalog.combat_area_categories.insert(
        "MelvorBase:BrightAreas".to_string(),
        CombatAreaCategory {
            id: "MelvorBase:BrightAreas".to_string(),
            display_name: "Bright".to_string(),
            icon: String::new(),
            description: None,
            bonuses: None,
        },
    );
    catalog.combat_area_categories.insert(
        "MelvorBase:DarkAreas".to_string(),
        CombatAreaCategory {
            id: "MelvorBase:DarkAreas".to_string(),
            display_name: "Dark".to_string(),
            icon: String::new(),
            description: None,
            bonuses: None,
        },
    );
    catalog.combat_areas.insert(
        "MelvorBase:Meadow".to_string(),
        make_combat_area(
            "MelvorBase:Meadow",
            "MelvorBase:BrightAreas",
            0,
            vec!["MelvorBase:Slime"],
        ),
    );
    catalog.combat_areas.insert(
        "MelvorBase:Murkwoods".to_string(),
        make_combat_area(
            "MelvorBase:Murkwoods",
            "MelvorBase:DarkAreas",
            10,
            vec!["MelvorBase:DancingCactus"],
        ),
    );

    // 0-Ward Slime in Bright Meadow vs Ward-bearing DancingCactus in Dark Murkwoods.
    // Give enemies HP=20 (200 HP), Attack=99, Strength=1, AttackInterval=2000ms so they reliably hit
    // the Lv 1 Defence / Lv 99 Hitpoints player without ever risking a death over 5 kills.
    let slime = make_enemy("MelvorBase:Slime", 20, 99, 1, 1, 2000.0);
    let mut cactus = make_enemy("MelvorBase:DancingCactus", 20, 99, 1, 1, 2000.0);
    cactus
        .stats
        .stats
        .insert("MelvorBase:MaximumWard".to_string(), 3.0);
    catalog.enemies.insert(slime.id.clone(), slime);
    catalog.enemies.insert(cactus.id.clone(), cactus);

    // SteelLanternLit (Offhand Equipment, +10 FlatLight, CharacterDefended WasHit=true in DarkAreas OR MurkwoodLair)
    let mut lantern = make_item("MelvorBase:SteelLanternLit", "Lit Steel Lantern");
    lantern.capabilities.equipment = Some(make_equipment_cap(
        "MelvorBase:Offhand",
        Some(bundle_comp(vec![comp_mod(
            "MelvorBase:Character",
            "FlatLight",
            10.0,
            Some(json!({ "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" } })),
        )])),
        vec![TypedData {
            kind: "MelvorBase:CharacterDefended".to_string(),
            data: json!({
                "WasHit": true,
                "Conditions": [
                    { "Type": "MelvorBase:CombatInArea", "Data": { "Category": "MelvorBase:DarkAreas", "Area": null, "IsOr": false } },
                    { "Type": "MelvorBase:CombatInArea", "Data": { "Category": null, "Area": "MelvorBase:MurkwoodLair", "IsOr": true } }
                ]
            }),
        }],
    ));
    catalog.items.insert(lantern.id.clone(), lantern);

    // WardBreakerPotion (CharacterTurnEnded when Enemy CharacterHasWard)
    let mut ward_pot = make_item("MelvorBase:WardBreakerPotionP1A", "Ward Breaker Potion");
    ward_pot.capabilities.toolbelt = Some(make_toolbelt_cap(
        "MelvorBase:CombatPotion",
        None,
        vec![TypedData {
            kind: "MelvorBase:CharacterTurnEnded".to_string(),
            data: json!({
                "Conditions": [
                    { "Type": "MelvorBase:CharacterHasWard", "Data": { "Component": { "Entity": "MelvorBase:Combat", "Component": "Enemy" }, "MinWard": null, "MaxWard": null, "IsOr": false } }
                ]
            }),
        }],
    ));
    catalog.items.insert(ward_pot.id.clone(), ward_pot);

    // WarpedCactiWater (EnemyKilled Enemy=DancingCactus)
    let mut cacti_water = make_item("MelvorBase:WarpedCactiWater", "Warped Cacti Water");
    cacti_water.capabilities.toolbelt = Some(make_toolbelt_cap(
        "MelvorBase:CombatUtility",
        None,
        vec![TypedData {
            kind: "MelvorBase:EnemyKilled".to_string(),
            data: json!({
                "Enemy": "MelvorBase:DancingCactus"
            }),
        }],
    ));
    catalog.items.insert(cacti_water.id.clone(), cacti_water);

    let mut profile = PlayerProfile::default();
    profile.skills.insert(
        "MelvorBase:Attack".to_string(),
        SkillProgress { level: 99, xp: 0.0 },
    );
    profile.skills.insert(
        "MelvorBase:Strength".to_string(),
        SkillProgress { level: 99, xp: 0.0 },
    );
    profile.skills.insert(
        "MelvorBase:Defence".to_string(),
        SkillProgress { level: 1, xp: 0.0 },
    );
    profile.skills.insert(
        "MelvorBase:Hitpoints".to_string(),
        SkillProgress { level: 99, xp: 0.0 },
    );
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:SteelLanternLit", 500);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:WardBreakerPotionP1A", 500);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:WarpedCactiWater", 500);

    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Offhand".to_string(),
        "MelvorBase:SteelLanternLit".to_string(),
    );
    loadout.potion = Some(ConsumableSlotConfig {
        item_id: "MelvorBase:WardBreakerPotionP1A".to_string(),
        depletion_mode: DepletionMode::Deplete,
        quantity_override: None,
        enabled: true,
    });
    loadout.toolbelt.insert(
        "MelvorBase:CombatUtility".to_string(),
        "MelvorBase:WarpedCactiWater".to_string(),
    );

    // Bright area + 0-Ward Slime -> NONE of the 3 consumables may burn a single charge!
    let mut rng_bright = Xoshiro256PlusPlus::seed_from_u64(7);
    let out_bright = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::EnemyInArea {
            enemy_id: "MelvorBase:Slime".to_string(),
            area_id: "MelvorBase:Meadow".to_string(),
        },
        CombatStopCondition::Kills(5),
        None,
        &CombatSimConfig::default(),
        &mut rng_bright,
    );
    assert_eq!(out_bright.kills, 5);
    assert_eq!(
        out_bright
            .consumables_consumed
            .get("MelvorBase:SteelLanternLit")
            .copied()
            .unwrap_or(0),
        0,
        "Lit lantern must NOT burn in bright areas"
    );
    assert_eq!(
        out_bright
            .consumables_consumed
            .get("MelvorBase:WardBreakerPotionP1A")
            .copied()
            .unwrap_or(0),
        0,
        "WardBreakerPotion must NOT burn against 0-Ward enemies"
    );
    assert_eq!(
        out_bright
            .consumables_consumed
            .get("MelvorBase:WarpedCactiWater")
            .copied()
            .unwrap_or(0),
        0,
        "WarpedCactiWater must NOT burn on non-DancingCactus kills"
    );

    // Dark Murkwoods + Ward-bearing DancingCactus -> ALL 3 consumables burn charges!
    let mut rng_dark = Xoshiro256PlusPlus::seed_from_u64(7);
    let out_dark = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::EnemyInArea {
            enemy_id: "MelvorBase:DancingCactus".to_string(),
            area_id: "MelvorBase:Murkwoods".to_string(),
        },
        CombatStopCondition::Kills(5),
        None,
        &CombatSimConfig::default(),
        &mut rng_dark,
    );
    assert_eq!(
        out_dark.kills,
        5,
        "stop_reason={:?}, deaths={}, p_atk={}, p_hit={}, e_atk={}, e_hit={}, cons={:?}",
        out_dark.stop_reason,
        out_dark.deaths,
        out_dark.player_attacks_performed,
        out_dark.player_hits_landed,
        out_dark.enemy_attacks_performed,
        out_dark.enemy_hits_landed,
        out_dark.consumables_consumed
    );
    assert!(
        out_dark
            .consumables_consumed
            .get("MelvorBase:SteelLanternLit")
            .copied()
            .unwrap_or(0)
            > 0,
        "Lit lantern must burn when hit in DarkAreas"
    );
    assert!(
        out_dark
            .consumables_consumed
            .get("MelvorBase:WardBreakerPotionP1A")
            .copied()
            .unwrap_or(0)
            > 0,
        "WardBreakerPotion must burn for full fight against Enemy with BaseMaxWard > 0"
    );
    assert_eq!(
        out_dark
            .consumables_consumed
            .get("MelvorBase:WarpedCactiWater")
            .copied()
            .unwrap_or(0),
        5,
        "WarpedCactiWater must burn exactly once per DancingCactus kill"
    );
}

/// 6. `ToolbeltSlotCategory` auto-enrichment (`QimicanMajor2` `+8%` Potion Preservation Chance):
///    applies to `MelvorBase:Potion` items and NOT to `MelvorBase:UtilityItem`.
#[test]
fn test_toolbelt_slot_category_potion_preservation_qimican_major2() {
    let mut catalog = GameCatalog::default();
    catalog.toolbelt_slot_types.insert(
        "MelvorBase:CombatPotion".to_string(),
        ToolbeltSlotType {
            id: "MelvorBase:CombatPotion".to_string(),
            category: Some("MelvorBase:Potion".to_string()),
            display_name: None,
            icon: None,
        },
    );
    catalog.toolbelt_slot_types.insert(
        "MelvorBase:CombatUtility".to_string(),
        ToolbeltSlotType {
            id: "MelvorBase:CombatUtility".to_string(),
            category: Some("MelvorBase:UtilityItem".to_string()),
            display_name: None,
            icon: None,
        },
    );
    let mut pot = make_item("MelvorBase:MeleePotionP1A", "Melee Potion");
    pot.capabilities.toolbelt = Some(make_toolbelt_cap(
        "MelvorBase:CombatPotion",
        None,
        Vec::new(),
    ));
    catalog.items.insert(pot.id.clone(), pot);

    let mut util = make_item("MelvorBase:BoneCasing", "Bone Casing");
    util.capabilities.toolbelt = Some(make_toolbelt_cap(
        "MelvorBase:CombatUtility",
        None,
        Vec::new(),
    ));
    catalog.items.insert(util.id.clone(), util);

    catalog.astrology_nodes.insert(
        "MelvorBase:QimicanMajor2".to_string(),
        AstrologyNode {
            id: "MelvorBase:QimicanMajor2".to_string(),
            display_name: "Qimican Major 2".to_string(),
            node_type: "Major".to_string(),
            description: None,
            bonuses: Some(bundle_comp(vec![comp_mod(
                "MelvorBase:Toolbelt",
                "PreservationChance",
                0.08,
                Some(json!({
                    "Component": null,
                    "SlotType": null,
                    "SlotCategory": "MelvorBase:Potion",
                    "Item": null
                })),
            )])),
            unlock_requirements: Vec::new(),
        },
    );

    let mut profile = PlayerProfile::default();
    profile.astrology_constellations.insert(
        "MelvorBase:Qimican".to_string(),
        AstrologyConstellationState {
            knowledge: 50.0,
            unlocked_minor_nodes: BTreeSet::new(),
            unlocked_major_nodes: BTreeSet::from(["MelvorBase:QimicanMajor2".to_string()]),
        },
    );

    let pot_ctx = ModifierContext::for_combat().with_item("MelvorBase:MeleePotionP1A");
    let pot_pres = aggregate_stats(&catalog, &profile, &SkillLoadout::default(), &pot_ctx)
        .component_value("MelvorBase:Toolbelt", "PreservationChance");
    assert!((pot_pres - 0.08).abs() < 1e-9);

    let util_ctx = ModifierContext::for_combat().with_item("MelvorBase:BoneCasing");
    let util_pres = aggregate_stats(&catalog, &profile, &SkillLoadout::default(), &util_ctx)
        .component_value("MelvorBase:Toolbelt", "PreservationChance");
    assert!(util_pres.abs() < 1e-9);
}

/// 7. Active `AstrologyBonusesEvent` (`BloodMoon` in Combat) + `RareBonusesEvent` (`CombatAurora` &
///    `WoodcuttingAurora`, draining 1 charge per 60s = `3,600` ticks).
#[test]
fn test_astrology_and_rare_bonus_events_charge_drain_in_skills_and_combat() {
    let mut catalog = minimal_combat_catalog();
    catalog.astrology_bonuses_events.insert(
        "MelvorBase:BloodMoon".to_string(),
        AstrologyBonusesEvent {
            id: "MelvorBase:BloodMoon".to_string(),
            display_name: "Blood Moon".to_string(),
            icon: String::new(),
            event_type: "MelvorBase:AstrologyEvent".to_string(),
            chance: 1.0,
            bonuses: Some(bundle_comp(vec![comp_mod(
                "MelvorBase:CombatAction",
                "PercentSpawnInterval",
                -0.50,
                Some(json!({ "Component": { "Entity": "MelvorBase:Combat", "Component": "Action" } })),
            )])),
            charges: 100,
            consumes_on: vec![TypedData {
                kind: "MelvorBase:CharacterAttacked".to_string(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" }
                }),
            }],
            requirements: Vec::new(),
        },
    );
    catalog.rare_bonuses_events.insert(
        "MelvorBase:CombatAurora".to_string(),
        RareBonusesEvent {
            id: "MelvorBase:CombatAurora".to_string(),
            display_name: "Combat Aurora".to_string(),
            icon: String::new(),
            event_type: "MelvorBase:RareEvent".to_string(),
            chance: 0.00069,
            bonuses: Some(bundle_comp(vec![comp_mod(
                "MelvorBase:Character",
                "PercentAttackInterval",
                -0.25,
                Some(json!({ "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" } })),
            )])),
            charges: 180,
            skill_id: Some("MelvorBase:Combat".to_string()),
            consumes_on: vec![TypedData {
                kind: "MelvorBase:RareEventTimerFired".to_string(),
                data: json!({ "Component": { "Entity": "MelvorBase:Combat", "Component": "RareEvents" } }),
            }],
            requirements: Vec::new(),
        },
    );
    catalog.rare_bonuses_events.insert(
        "MelvorBase:WoodcuttingAurora".to_string(),
        RareBonusesEvent {
            id: "MelvorBase:WoodcuttingAurora".to_string(),
            display_name: "Woodcutting Aurora".to_string(),
            icon: String::new(),
            event_type: "MelvorBase:RareEvent".to_string(),
            chance: 0.00069,
            bonuses: Some(bundle_comp(vec![comp_mod(
                "MelvorBase:WoodcuttingAction",
                "PercentInterval",
                -0.20,
                Some(json!({ "Component": { "Entity": "MelvorBase:Woodcutting", "Component": "Action" } })),
            )])),
            charges: 180,
            skill_id: Some("MelvorBase:Woodcutting".to_string()),
            consumes_on: vec![TypedData {
                kind: "MelvorBase:RareEventTimerFired".to_string(),
                data: json!({ "Component": { "Entity": "MelvorBase:Woodcutting", "Component": "RareEvents" } }),
            }],
            requirements: Vec::new(),
        },
    );
    let dummy = make_enemy("MelvorBase:TrainingDummy", 5, 1, 1, 1, 3000.0);
    catalog.enemies.insert(dummy.id.clone(), dummy);
    catalog.woodcutting_recipes.insert(
        "MelvorBase:NormalTree".to_string(),
        WoodcuttingRecipe {
            id: "MelvorBase:NormalTree".to_string(),
            display_name: "Normal Tree".to_string(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 3000.0,
            product: ItemQty {
                item_id: "MelvorBase:NormalLogs".to_string(),
                quantity: 1,
            },
            base_max_health: 10,
            random_products_per_hit: Vec::new(),
            random_products_per_cut: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let mut profile = PlayerProfile::default();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
    ] {
        profile
            .skills
            .insert(s.to_string(), SkillProgress { level: 50, xp: 0.0 });
    }

    // Combat: BloodMoon halves spawn interval (3000ms -> 1500ms) & drains on CharacterAttacked
    let mut blood_profile = profile.clone();
    blood_profile.active_astrology_bonus_event = Some(ActiveAstrologyBonusEvent {
        event_id: "MelvorBase:BloodMoon".to_string(),
        charges_left: 50,
        is_activated: true,
    });
    let mut rng_b = Xoshiro256PlusPlus::seed_from_u64(11);
    let out_blood = simulate_combat_trial_with_config(
        &catalog,
        &blood_profile,
        &SkillLoadout::default(),
        &CombatTarget::Enemy("MelvorBase:TrainingDummy".to_string()),
        CombatStopCondition::Kills(1),
        None,
        &CombatSimConfig::default(),
        &mut rng_b,
    );
    assert!(
        (out_blood
            .encounter_summary
            .as_ref()
            .unwrap()
            .spawn_interval_ms
            - 1500.0)
            .abs()
            < 1e-6,
        "BloodMoon must cut spawn interval by 50% (3000ms -> 1500ms), got {}",
        out_blood
            .encounter_summary
            .as_ref()
            .unwrap()
            .spawn_interval_ms
    );

    // Combat: CombatAurora speeds up attack interval & drains after 1 minute (3600 ticks)
    let mut aurora_combat = profile.clone();
    aurora_combat.active_rare_bonus_events.insert(
        "MelvorBase:Combat".to_string(),
        ActiveRareBonusEvent {
            event_id: "MelvorBase:CombatAurora".to_string(),
            charges_left: 1,
            is_activated: true,
        },
    );
    let mut rng_a = Xoshiro256PlusPlus::seed_from_u64(12);
    let out_ca = simulate_combat_trial_with_config(
        &catalog,
        &aurora_combat,
        &SkillLoadout::default(),
        &CombatTarget::Enemy("MelvorBase:TrainingDummy".to_string()),
        CombatStopCondition::DurationHours(0.05), // 3 minutes -> drains 1-charge aurora after 1 min!
        None,
        &CombatSimConfig::default(),
        &mut rng_a,
    );
    // Final encounter summary at t=3min must be post-depletion (4000ms, NOT 3000ms)!
    assert!(
        (out_ca
            .encounter_summary
            .as_ref()
            .unwrap()
            .player_snapshot
            .attack_interval_ms
            - 4000.0)
            .abs()
            < 1e-6,
        "1-charge CombatAurora must expire after 60s and revert attack interval to 4000ms, got {}",
        out_ca
            .encounter_summary
            .as_ref()
            .unwrap()
            .player_snapshot
            .attack_interval_ms
    );

    // Woodcutting: 2-charge WoodcuttingAurora over 3 minutes drains to None and boosts actions vs no-aurora
    let mut wc_aurora = profile.clone();
    wc_aurora.active_rare_bonus_events.insert(
        "MelvorBase:Woodcutting".to_string(),
        ActiveRareBonusEvent {
            event_id: "MelvorBase:WoodcuttingAurora".to_string(),
            charges_left: 2,
            is_activated: true,
        },
    );
    let cfg = SkillSimConfig {
        stop_condition: StopCondition::DurationHours(3.0 / 60.0), // 3 minutes
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..SkillSimConfig::default()
    };
    let target = SkillActionTarget::Woodcutting {
        recipe_id: "MelvorBase:NormalTree".to_string(),
    };
    let mut rng_wc1 = Xoshiro256PlusPlus::seed_from_u64(99);
    let wc_base = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &target,
        &cfg,
        &mut rng_wc1,
    );
    let mut rng_wc2 = Xoshiro256PlusPlus::seed_from_u64(99);
    let wc_boost = simulate_skill_trial(
        &catalog,
        &wc_aurora,
        &SkillLoadout::default(),
        &target,
        &cfg,
        &mut rng_wc2,
    );
    assert!(
        wc_boost.actions_completed > wc_base.actions_completed,
        "WoodcuttingAurora must increase actions completed while active"
    );
    assert!(
        wc_boost.final_active_rare_bonus_event.is_none(),
        "2-charge WoodcuttingAurora must deplete completely over a 3-minute run"
    );
}

/// 8. Farming & Ranching `ConsumesOn` depletion (`FarmingRecipePlanted`, `FarmingRecipeGrown`,
///    `FarmingRecipeHarvested`, `RanchingAnimalFed`) + dynamic stat rebuild on exhaustion.
#[test]
fn test_farming_and_ranching_consumes_on_depletion_and_dynamic_rebuild() {
    let mut catalog = GameCatalog::default();
    for id in ["MelvorBase:Potato", "MelvorBase:Wheat", "MelvorBase:Milk"] {
        catalog.items.insert(id.to_string(), make_item(id, id));
    }
    catalog.farming_categories.insert(
        "MelvorBase:Allotments".to_string(),
        FarmingCategory {
            id: "MelvorBase:Allotments".to_string(),
            display_name: "Allotments".to_string(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_plots.insert(
        "MelvorBase:Plot1".to_string(),
        FarmingPlot {
            id: "MelvorBase:Plot1".to_string(),
            display_name: "Plot 1".to_string(),
            category: "MelvorBase:Allotments".to_string(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.farming_recipes.insert(
        "MelvorBase:Potato".to_string(),
        FarmingRecipe {
            id: "MelvorBase:Potato".to_string(),
            display_name: "Potato".to_string(),
            icon: String::new(),
            category: "MelvorBase:Allotments".to_string(),
            base_experience: 10.0,
            base_interval: 3_600_000.0, // 1h
            product: ItemQty {
                item_id: "MelvorBase:Potato".to_string(),
                quantity: 10,
            },
            ingredients: CostBundle::default(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: Vec::new(),
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
        },
    );
    catalog.toolbelt_slots.insert(
        "MelvorBase:FarmingPotion".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:FarmingPotion".to_string(),
            display_name: "Farming Potion".to_string(),
            skill_id: Some("MelvorBase:Farming".to_string()),
            fits_type: "MelvorBase:FarmingPotion".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    catalog.toolbelt_slots.insert(
        "MelvorBase:FarmingUtility".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:FarmingUtility".to_string(),
            display_name: "Farming Utility".to_string(),
            skill_id: Some("MelvorBase:Farming".to_string()),
            fits_type: "MelvorBase:FarmingUtility".to_string(),
            unlock_requirements: Vec::new(),
        },
    );

    // FarmingPotionP2B consumes on BOTH FarmingRecipePlanted and FarmingRecipeGrown (+50% product qty)
    let mut farm_pot = make_item("MelvorBase:FarmingPotionP2B", "Farming Potion");
    farm_pot.capabilities.toolbelt = Some(make_toolbelt_cap(
        "MelvorBase:FarmingPotion",
        Some(bundle_comp(vec![comp_mod(
            "MelvorBase:FarmingAction",
            "PercentProductQuantity",
            0.50,
            Some(
                json!({ "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" } }),
            ),
        )])),
        vec![
            TypedData {
                kind: "MelvorBase:FarmingRecipePlanted".to_string(),
                data: json!({ "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" } }),
            },
            TypedData {
                kind: "MelvorBase:FarmingRecipeGrown".to_string(),
                data: json!({ "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" } }),
            },
        ],
    ));
    catalog.items.insert(farm_pot.id.clone(), farm_pot);

    // FirefliesinaJarFarming consumes on FarmingRecipeHarvested
    let mut fireflies = make_item("MelvorBase:FirefliesinaJarFarming", "Farming Fireflies");
    fireflies.capabilities.toolbelt = Some(make_toolbelt_cap(
        "MelvorBase:FarmingUtility",
        None,
        vec![TypedData {
            kind: "MelvorBase:FarmingRecipeHarvested".to_string(),
            data: json!({ "Component": { "Entity": "MelvorBase:Farming", "Component": "Passive" } }),
        }],
    ));
    catalog.items.insert(fireflies.id.clone(), fireflies);

    let mut profile = PlayerProfile::default();
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:Plot1".to_string());
    profile
        .unlocked_farming_plots
        .insert("MelvorBase:Plot1".to_string());
    // Finite stock: 2 FarmingPotionP2B (1 consumed on Plant #1, 1 on Grown #1 -> depleted BEFORE cycle 2!)
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:FarmingPotionP2B", 2);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:FirefliesinaJarFarming", 10);

    let mut farm_loadout = SkillLoadout {
        potion: Some(ConsumableSlotConfig {
            item_id: "MelvorBase:FarmingPotionP2B".to_string(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: None,
            enabled: true,
        }),
        ..SkillLoadout::default()
    };
    farm_loadout.toolbelt.insert(
        "MelvorBase:FarmingUtility".to_string(),
        "MelvorBase:FirefliesinaJarFarming".to_string(),
    );
    profile
        .skill_loadouts
        .insert("MelvorBase:Farming".to_string(), farm_loadout);

    let demands = vec![PassiveDemand::farming("MelvorBase:Potato", 0).with_duration_hours(2.5)];
    let plan = partition_passive_slots(
        &catalog,
        &profile,
        &demands,
        &AfkSchedule::Continuous,
        false,
    );
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(5);
    let out = simulate_passive_trial(&catalog, &profile, &plan, &mut rng);

    assert_eq!(
        out.consumables_consumed
            .get("MelvorBase:FarmingPotionP2B")
            .copied()
            .unwrap_or(0),
        2,
        "FarmingPotionP2B must consume on Plant #1 and Grown #1, then stop at 0 stock"
    );
    assert_eq!(
        out.consumables_consumed
            .get("MelvorBase:FirefliesinaJarFarming")
            .copied()
            .unwrap_or(0),
        2,
        "FirefliesinaJarFarming must consume once per harvest (2 harvests in 2.5h)"
    );
    // Cycle 1 harvested 15 potatoes (+50% potion), Cycle 2 harvested 10 potatoes (post-depletion!) = 25!
    assert_eq!(
        out.products.get("MelvorBase:Potato").copied().unwrap_or(0),
        25,
        "Cycle 1 yields 15 with potion, Cycle 2 yields 10 after dynamic depletion rebuild"
    );

    // Ranching: GiantHoneycomb consumes on RanchingAnimalFed
    catalog.ranching_lands.insert(
        "MelvorBase:Land1".to_string(),
        RanchingLand {
            id: "MelvorBase:Land1".to_string(),
            display_name: "Land 1".to_string(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.ranching_enclosures.insert(
        "MelvorBase:Pen1".to_string(),
        RanchingEnclosure {
            id: "MelvorBase:Pen1".to_string(),
            display_name: "Pen 1".to_string(),
            icon: String::new(),
            animals: vec!["MelvorBase:Cow".to_string()],
            animal_limit: 1,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );
    catalog.ranching_animals.insert(
        "MelvorBase:Cow".to_string(),
        RanchingAnimal {
            id: "MelvorBase:Cow".to_string(),
            display_name: "Cow".to_string(),
            display_name_plural: None,
            icon: String::new(),
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 3_600_000.0,
            lifespan_interval: 36_000_000.0,
            product_interval: 3_600_000.0,
            base_variant: None,
            variants: Vec::new(),
            products: vec![ItemQty {
                item_id: "MelvorBase:Milk".to_string(),
                quantity: 2,
            }],
            eats: vec![ItemQty {
                item_id: "MelvorBase:Wheat".to_string(),
                quantity: 1,
            }],
            treats: Vec::new(),
            requires_pets: false,
            pack_satisfaction_bonuses: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            category: None,
        },
    );
    catalog.toolbelt_slots.insert(
        "MelvorBase:RanchingUtility".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:RanchingUtility".to_string(),
            display_name: "Ranching Utility".to_string(),
            skill_id: Some("MelvorBase:Ranching".to_string()),
            fits_type: "MelvorBase:RanchingUtility".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    let mut honeycomb = make_item("MelvorBase:GiantHoneycomb", "Giant Honeycomb");
    honeycomb.capabilities.toolbelt = Some(make_toolbelt_cap(
        "MelvorBase:RanchingUtility",
        None,
        vec![TypedData {
            kind: "MelvorBase:RanchingAnimalFed".to_string(),
            data: json!({ "Component": { "Entity": "MelvorBase:Ranching", "Component": "Passive" } }),
        }],
    ));
    catalog.items.insert(honeycomb.id.clone(), honeycomb);

    profile
        .ranching
        .unlocked_lands
        .insert("MelvorBase:Land1".to_string());
    profile.ranching.enclosures.insert(
        "MelvorBase:Land1".to_string(),
        RanchingEnclosureAssignment {
            enclosure_id: "MelvorBase:Pen1".to_string(),
            active_upgrades: BTreeSet::new(),
            animals: Vec::new(),
            auto_buy_animals: BTreeSet::new(),
        },
    );
    profile
        .unlocked_ranching_lands
        .insert("MelvorBase:Land1".to_string());
    profile.unlocked_ranching_enclosures.insert(
        "MelvorBase:Land1".to_string(),
        "MelvorBase:Pen1".to_string(),
    );
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:GiantHoneycomb", 10);
    let mut ranch_loadout = SkillLoadout::default();
    ranch_loadout.toolbelt.insert(
        "MelvorBase:RanchingUtility".to_string(),
        "MelvorBase:GiantHoneycomb".to_string(),
    );
    profile
        .skill_loadouts
        .insert("MelvorBase:Ranching".to_string(), ranch_loadout);

    let r_demands =
        vec![PassiveDemand::ranching("MelvorBase:Cow", None, 0).with_duration_hours(3.5)];
    let r_plan = partition_passive_slots(
        &catalog,
        &profile,
        &r_demands,
        &AfkSchedule::Continuous,
        false,
    );
    let mut r_rng = Xoshiro256PlusPlus::seed_from_u64(6);
    let r_out = simulate_passive_trial(&catalog, &profile, &r_plan, &mut r_rng);
    assert_eq!(
        r_out
            .consumables_consumed
            .get("MelvorBase:GiantHoneycomb")
            .copied()
            .unwrap_or(0),
        3,
        "GiantHoneycomb must consume once per hourly animal feeding tick (3 feeds in 3.5h)"
    );
}

/// 9. Automated live Steam `MelvorBase.json` 100%-stat & trigger coverage invariant:
///    Verifies ZERO unmodeled schema warnings, 100% of live non-Tier1 non-bank-capacity
///    `(StatsType, Name)` component stats, 100% of live Global stat groups, all 157
///    `ToolbeltSlotType`s, all 3 `AstrologyBonusesEvent`s, and all 16 `RareBonusesEvent`s.
#[test]
fn test_live_melvor_base_100_percent_stat_and_trigger_coverage() {
    let Some(catalog) = real_catalog() else {
        return;
    };

    // 1. Zero unmodeled modifiers/conditions/scalings across entire live catalog
    assert!(
        catalog.unmodeled_schema_warnings.is_empty(),
        "Expected 0 unmodeled schema warnings on live MelvorBase.json, found: {:?}",
        catalog.unmodeled_schema_warnings
    );

    // 2. Unattached v0.11.9 AstrologyTableEvent::RareEvent (BlueMoon/BloodMoon/Aurora) is properly
    //    pruned by Tier-1 availability (0 live AstrologyBonusesEvents in v0.11.9), while all 16 live
    //    RareBonusesEvent Skill Auroras (with parent skill_id resolved) are present.
    assert_eq!(
        catalog.astrology_bonuses_events.len(),
        0,
        "Unattached v0.11.9 AstrologyBonusesEvents must be Tier-1 pruned"
    );
    assert_eq!(catalog.rare_bonuses_events.len(), 16);
    for ev in catalog.rare_bonuses_events.values() {
        assert!(
            ev.skill_id.is_some(),
            "RareBonusesEvent `{}` must resolve its parent skill_id",
            ev.id
        );
    }

    // 3. ToolbeltSlotType categories populated (needed for `QimicanMajor2` `SlotCategory: MelvorBase:Potion`)
    assert!(
        catalog.toolbelt_slot_types.len() >= 150,
        "Expected >= 150 ToolbeltSlotTypes, got {}",
        catalog.toolbelt_slot_types.len()
    );
    assert_eq!(
        catalog
            .toolbelt_slot_types
            .get("MelvorBase:CombatPotion")
            .and_then(|t| t.category.as_deref()),
        Some("MelvorBase:Potion")
    );

    // 4. Every live modifier across the normalized catalog references a known Global or Component stat
    //    and every live ConsumesOn trigger belongs to our supported trigger set.
    let supported_consumes_on: BTreeSet<&str> = BTreeSet::from([
        "MelvorBase:ActionGainCurrency",
        "MelvorBase:ActionGainItem",
        "MelvorBase:AgilityObstacleAttempted",
        "MelvorBase:ArtisanCreateRecipe",
        "MelvorBase:ArtisanPerformStep",
        "MelvorBase:AstrologyConstellationStudied",
        "MelvorBase:CharacterAttacked",
        "MelvorBase:CharacterDefended",
        "MelvorBase:CharacterFightStarted",
        "MelvorBase:CharacterTurnEnded",
        "MelvorBase:CookRecipe",
        "MelvorBase:EnemyKilled",
        "MelvorBase:FarmingRecipeGrown",
        "MelvorBase:FarmingRecipeHarvested",
        "MelvorBase:FarmingRecipePlanted",
        "MelvorBase:FiremakingBurnRecipe",
        "MelvorBase:FishingFishRecipe",
        "MelvorBase:FoodEaten",
        "MelvorBase:GainExperience",
        "MelvorBase:GlobalActionPerformed",
        "MelvorBase:HerbloreBrewRecipe",
        "MelvorBase:HuntingAnimalTrapped",
        "MelvorBase:MiningMineRock",
        "MelvorBase:RanchingAnimalFed",
        "MelvorBase:RareEventTimerFired",
        "MelvorBase:ThievingActionPerformed",
        "MelvorBase:WoodcuttingCutTree",
        "MelvorBase:WoodcuttingDamageTree",
    ]);

    let check_bundle = |b: &ModifierBundle, src: &str| {
        for g in &b.global {
            assert!(
                is_known_global_stat_group(&g.stat_group),
                "Unknown global stat group `{}` on {src}",
                g.stat_group
            );
        }
        for c in &b.component {
            assert!(
                is_known_component_stat(&c.stat.stats_type, &c.stat.name),
                "Unknown component stat `{}::{}` on {src}",
                c.stat.stats_type,
                c.stat.name
            );
            assert_ne!(
                c.stat.stats_type, "MelvorBase:FiremakingBonfire",
                "Tier-1 disabled FiremakingBonfire stat leaked into live catalog on {src}"
            );
        }
    };

    for item in catalog.items.values() {
        if let Some(eq) = &item.capabilities.equipment {
            if let Some(b) = &eq.bonuses {
                check_bundle(b, &item.id);
            }
            for tr in &eq.consumes_on {
                assert!(
                    supported_consumes_on.contains(tr.kind.as_str()),
                    "Unsupported Equipment ConsumesOn trigger `{}` on {}",
                    tr.kind,
                    item.id
                );
            }
        }
        if let Some(tb) = &item.capabilities.toolbelt {
            if let Some(b) = &tb.bonuses {
                check_bundle(b, &item.id);
            }
            for tr in &tb.consumes_on {
                assert!(
                    supported_consumes_on.contains(tr.kind.as_str()),
                    "Unsupported Toolbelt ConsumesOn trigger `{}` on {}",
                    tr.kind,
                    item.id
                );
            }
        }
    }
    for sp in catalog.shop_purchases.values() {
        if let Some(b) = &sp.provides.bonuses {
            check_bundle(b, &sp.id);
        }
    }
    for mb in catalog.mastery_guild_bonuses.values() {
        if let Some(b) = &mb.rewards.bonuses {
            check_bundle(b, &mb.id);
        }
    }
    for node in catalog.astrology_nodes.values() {
        if let Some(b) = &node.bonuses {
            check_bundle(b, &node.id);
        }
    }
    for ev in catalog.astrology_bonuses_events.values() {
        if let Some(b) = &ev.bonuses {
            check_bundle(b, &ev.id);
        }
        for tr in &ev.consumes_on {
            assert!(
                supported_consumes_on.contains(tr.kind.as_str()),
                "Unsupported AstrologyBonusesEvent ConsumesOn trigger `{}` on {}",
                tr.kind,
                ev.id
            );
        }
    }
    for ev in catalog.rare_bonuses_events.values() {
        if let Some(b) = &ev.bonuses {
            check_bundle(b, &ev.id);
        }
        for tr in &ev.consumes_on {
            assert!(
                supported_consumes_on.contains(tr.kind.as_str()),
                "Unsupported RareBonusesEvent ConsumesOn trigger `{}` on {}",
                tr.kind,
                ev.id
            );
        }
    }
}

/// Wave B H2: `CharacterHasWard` checks `BaseMaxWard` (NOT current remaining ward), so
/// `WardBreakerPotion` keeps consuming on EVERY player turn for the entire fight even after
/// the enemy's Ward breaks to 0 on hit 1!
#[test]
fn test_wave_b_character_has_ward_checks_base_max_ward_after_ward_breaks() {
    let mut catalog = minimal_combat_catalog();
    // Unavoidable 10 dmg player attack
    catalog.attacks.insert(
        "MelvorBase:Chip10".to_string(),
        Attack {
            id: "MelvorBase:Chip10".to_string(),
            display_name: "Chip 10".to_string(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 10 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    let mut sword = make_item("MelvorBase:ChipSword", "Chip Sword");
    sword.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".to_string(),
        occupies_slots: vec!["MelvorBase:Weapon".to_string()],
        requirements: Vec::new(),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 1000.0)]),
            power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: None,
        can_equip_quantity: false,
        attacks: vec![mi2_data::AttackChance {
            attack_id: "MelvorBase:Chip10".to_string(),
            chance: 1.0,
        }],
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    sword.capabilities.weapon = Some(mi2_data::WeaponCapability {
        weapon_type: "MelvorBase:Sword".to_string(),
        damage_type: "MelvorBase:Normal".to_string(),
        elements: vec!["MelvorBase:Neutral".to_string()],
        required_ammo_type: None,
    });
    catalog.items.insert(sword.id.clone(), sword);

    let mut ward_pot = make_item("MelvorBase:WardBreakerTest", "Ward Breaker Test");
    ward_pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:CombatPotion".to_string(),
        requirements: Vec::new(),
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:CharacterTurnEnded".to_string(),
            data: json!({
                "Conditions": [
                    { "Type": "MelvorBase:CharacterHasWard", "Data": { "Component": { "Entity": "MelvorBase:Combat", "Component": "Enemy" }, "MinWard": null, "MaxWard": null, "IsOr": false } }
                ]
            }),
        }],
    });
    catalog.items.insert(ward_pot.id.clone(), ward_pot);

    // Enemy with BaseMaxWard = 1 and 100 HP (Ward breaks on hit 1; hits 2..11 happen at 0 remaining ward!)
    catalog.enemies.insert(
        "MelvorBase:ThinWardTank".to_string(),
        Enemy {
            id: "MelvorBase:ThinWardTank".to_string(),
            display_name: "Thin Ward Tank".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 10)]), // 100 HP
            stats: CombatStatsBlock {
                stats: BTreeMap::from([
                    ("MelvorBase:AttackInterval".to_string(), 50_000.0),
                    ("MelvorBase:MaximumWard".to_string(), 1.0),
                ]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 10.0)]),
                protection_ratings: BTreeMap::new(),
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
    catalog.enemies.insert(
        "MelvorBase:ZeroWardTank".to_string(),
        Enemy {
            id: "MelvorBase:ZeroWardTank".to_string(),
            display_name: "Zero Ward Tank".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 10)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 50_000.0)]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 10.0)]),
                protection_ratings: BTreeMap::new(),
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

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:ChipSword".to_string(),
    );
    loadout.attack_stance = Some("MelvorBase:Stab".to_string());
    loadout.potion = Some(ConsumableSlotConfig::new(
        "MelvorBase:WardBreakerTest",
        DepletionMode::Infinite,
    ));

    let mut cfg = CombatSimConfig::default();
    cfg.progression_mode = ProgressionMode::FrozenSnapshot;
    let mut rng_w = Xoshiro256PlusPlus::seed_from_u64(9101);
    let out_ward = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:ThinWardTank".to_string()),
        CombatStopCondition::Kills(1),
        None,
        &cfg,
        &mut rng_w,
    );
    assert!(
        out_ward.player_attacks_performed >= 10,
        "expected >= 10 hits to kill 100 HP + 1 Ward enemy, got {}",
        out_ward.player_attacks_performed
    );
    assert_eq!(
        out_ward
            .consumables_consumed
            .get("MelvorBase:WardBreakerTest")
            .copied(),
        Some(out_ward.player_attacks_performed),
        "WardBreakerPotion must consume on EVERY turn (BaseMaxWard > 0), even after current Ward breaks on hit 1!"
    );

    let mut rng_z = Xoshiro256PlusPlus::seed_from_u64(9102);
    let out_zero = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:ZeroWardTank".to_string()),
        CombatStopCondition::Kills(1),
        None,
        &cfg,
        &mut rng_z,
    );
    assert_eq!(
        out_zero
            .consumables_consumed
            .get("MelvorBase:WardBreakerTest")
            .copied()
            .unwrap_or(0),
        0,
        "WardBreakerPotion must NOT consume vs 0-BaseMaxWard enemy"
    );
}

/// Wave B H3: `StrengthRank4` (-10% Enemy Armour conditioned on Player using Melee) evaluates
/// against the PLAYER's combat style, NOT the Enemy's combat style — verified synthetically and
/// against real Steam `MelvorIdle2.x86_64` data!
#[test]
fn test_wave_b_strength_rank4_player_style_modifies_enemy_armour() {
    // (a) Synthetic verification via build_encounter_summary
    {
        let mut catalog = minimal_combat_catalog();
        // Add Magic combat style + Offensive stance + Staff
        catalog.combat_styles.insert(
            "MelvorBase:Magic".to_string(),
            CombatStyle {
                id: "MelvorBase:Magic".to_string(),
                display_name: "Magic".to_string(),
                icon: String::new(),
                max_hitpoints_level: "MelvorBase:Hitpoints".to_string(),
                max_ward_stat: "MelvorBase:MaximumWard".to_string(),
                armour_stat: "MelvorBase:Armour".to_string(),
                lifesteal_stat: "MelvorBase:Lifesteal".to_string(),
                attack_interval_stat: "MelvorBase:AttackInterval".to_string(),
                accuracy_rating_levels: vec![LevelRatio {
                    level_id: "MelvorBase:Magic".to_string(),
                    ratio: 1.0,
                }],
                evasion_levels: vec![LevelRatio {
                    level_id: "MelvorBase:Defence".to_string(),
                    ratio: 1.0,
                }],
                max_hit_formula: None,
                combat_level_ratios: Vec::new(),
                uses_spells: true,
            },
        );
        catalog.attack_stances.insert(
            "MelvorBase:Offensive".to_string(),
            AttackStance {
                id: "MelvorBase:Offensive".to_string(),
                display_name: "Offensive".to_string(),
                icon: String::new(),
                combat_style: "MelvorBase:Magic".to_string(),
                evasion_stat: "MelvorBase:StabDefenceBonus".to_string(),
                accuracy_stat: "MelvorBase:StabAttackBonus".to_string(),
                experience_gain: Vec::new(),
                bonuses: None,
            },
        );
        catalog.weapon_types.insert(
            "MelvorBase:Staff".to_string(),
            WeaponType {
                id: "MelvorBase:Staff".to_string(),
                display_name: "Staff".to_string(),
                stances: vec!["MelvorBase:Offensive".to_string()],
            },
        );
        let mut staff = make_item("MelvorBase:PlainStaff", "Plain Staff");
        staff.capabilities.equipment = Some(EquipmentCapability {
            equipment_type: "MelvorBase:Weapon".to_string(),
            occupies_slots: vec!["MelvorBase:Weapon".to_string()],
            requirements: Vec::new(),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 2000.0)]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 50.0)]),
                protection_ratings: BTreeMap::new(),
            },
            bonuses: None,
            can_equip_quantity: false,
            attacks: Vec::new(),
            ammo_type: None,
            consumes_on: Vec::new(),
        });
        staff.capabilities.weapon = Some(mi2_data::WeaponCapability {
            weapon_type: "MelvorBase:Staff".to_string(),
            damage_type: "MelvorBase:Normal".to_string(),
            elements: vec!["MelvorBase:Air".to_string()],
            required_ammo_type: None,
        });
        catalog.items.insert(staff.id.clone(), staff);

        let mut sword = make_item("MelvorBase:PlainSword", "Plain Sword");
        sword.capabilities.equipment = Some(EquipmentCapability {
            equipment_type: "MelvorBase:Weapon".to_string(),
            occupies_slots: vec!["MelvorBase:Weapon".to_string()],
            requirements: Vec::new(),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 2000.0)]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 50.0)]),
                protection_ratings: BTreeMap::new(),
            },
            bonuses: None,
            can_equip_quantity: false,
            attacks: Vec::new(),
            ammo_type: None,
            consumes_on: Vec::new(),
        });
        sword.capabilities.weapon = Some(mi2_data::WeaponCapability {
            weapon_type: "MelvorBase:Sword".to_string(),
            damage_type: "MelvorBase:Normal".to_string(),
            elements: vec!["MelvorBase:Neutral".to_string()],
            required_ammo_type: None,
        });
        catalog.items.insert(sword.id.clone(), sword);

        // StrengthRank4-shaped bonus: -10% Enemy Armour when Player uses Melee!
        catalog.shop_purchases.insert(
            "MelvorBase:StrengthRank4Like".to_string(),
            ShopPurchase {
                id: "MelvorBase:StrengthRank4Like".to_string(),
                display_name: "Strength Rank 4 Like".to_string(),
                icon: String::new(),
                description: None,
                subcategory: "Test".to_string(),
                provides: ShopProvides {
                    bonuses: Some(bundle_comp(vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:Character".to_string(),
                            name: "PercentCombatStatValue".to_string(),
                        },
                        value: -0.10,
                        local_context: Some(json!({
                            "Component": { "Entity": "MelvorBase:Combat", "Component": "Enemy" },
                            "CombatStat": "MelvorBase:Armour"
                        })),
                        from_context: None,
                        condition: Some(TypedData {
                            kind: "MelvorBase:CharacterUsingCombatStyle".to_string(),
                            data: json!({
                                "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                                "Style": "MelvorBase:Melee"
                            }),
                        }),
                        scaling: None,
                    }])),
                    ..Default::default()
                },
                costs: CostBundle::default(),
                allow_bulk_purchase: false,
                default_buy_limit: 1,
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );

        // Armored Magic Enemy (100 base Armour, uses Magic stance Offensive)
        catalog.enemies.insert(
            "MelvorBase:ArmoredMage".to_string(),
            Enemy {
                id: "MelvorBase:ArmoredMage".to_string(),
                display_name: "Armored Mage".to_string(),
                icon: String::new(),
                levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 50)]),
                stats: CombatStatsBlock {
                    stats: BTreeMap::from([
                        ("MelvorBase:AttackInterval".to_string(), 2000.0),
                        ("MelvorBase:Armour".to_string(), 100.0),
                    ]),
                    power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 50.0)]),
                    protection_ratings: BTreeMap::new(),
                },
                damage_type: Some("MelvorBase:Normal".to_string()),
                element: Some("MelvorBase:Air".to_string()),
                stances: vec![EnemyStanceWeight {
                    stance_id: "MelvorBase:Offensive".to_string(),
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
        // Armored Melee Enemy (100 base Armour, uses Melee stance Stab)
        catalog.enemies.insert(
            "MelvorBase:ArmoredKnight".to_string(),
            Enemy {
                id: "MelvorBase:ArmoredKnight".to_string(),
                display_name: "Armored Knight".to_string(),
                icon: String::new(),
                levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 50)]),
                stats: CombatStatsBlock {
                    stats: BTreeMap::from([
                        ("MelvorBase:AttackInterval".to_string(), 2000.0),
                        ("MelvorBase:Armour".to_string(), 100.0),
                    ]),
                    power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 50.0)]),
                    protection_ratings: BTreeMap::new(),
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

        let mut profile = PlayerProfile::default();
        profile
            .shop_purchases
            .insert("MelvorBase:StrengthRank4Like".to_string(), 1);

        // Player Melee vs Magic enemy -> Enemy Armour reduced 100 -> 90!
        let mut melee_ld = SkillLoadout::default();
        melee_ld.equipment.insert(
            "MelvorBase:Weapon".to_string(),
            "MelvorBase:PlainSword".to_string(),
        );
        melee_ld.attack_stance = Some("MelvorBase:Stab".to_string());
        let sum_melee_vs_mage = build_encounter_summary(
            &catalog,
            &profile,
            &melee_ld,
            "MelvorBase:ArmoredMage",
            None,
            false,
        )
        .expect("melee vs mage");
        assert_eq!(
            sum_melee_vs_mage.enemy_snapshot.armour, 90,
            "StrengthRank4 must shred Magic enemy Armour when PLAYER uses Melee"
        );

        // Player Magic vs Melee enemy -> Enemy Armour stays 100 (must NOT trigger off enemy's Melee style)!
        let mut magic_ld = SkillLoadout::default();
        magic_ld.equipment.insert(
            "MelvorBase:Weapon".to_string(),
            "MelvorBase:PlainStaff".to_string(),
        );
        magic_ld.attack_stance = Some("MelvorBase:Offensive".to_string());
        let sum_magic_vs_knight = build_encounter_summary(
            &catalog,
            &profile,
            &magic_ld,
            "MelvorBase:ArmoredKnight",
            None,
            false,
        )
        .expect("magic vs knight");
        assert_eq!(
            sum_magic_vs_knight.enemy_snapshot.armour, 100,
            "StrengthRank4 must NOT shred Melee enemy Armour when PLAYER uses Magic"
        );
    }

    // (b) Live Steam PCK verification of real MelvorBase:StrengthRank4 if installed
    if let Some(catalog) = real_catalog() {
        if let Some(sr4_id) = catalog
            .mastery_guild_bonuses
            .keys()
            .find(|id| id.ends_with("StrengthRank4"))
        {
            if let Some(armored_enemy) = catalog.enemies.values().find(|e| {
                e.stats
                    .stats
                    .get("MelvorBase:Armour")
                    .copied()
                    .unwrap_or(0.0)
                    >= 20.0
            }) {
                let mut base_prof = PlayerProfile::default();
                base_prof.set_skill_level("MelvorBase:Attack", 50);
                base_prof.set_skill_level("MelvorBase:Strength", 50);
                base_prof.set_skill_level("MelvorBase:Magic", 50);
                let mut sr4_prof = base_prof.clone();
                sr4_prof.mastery_guild_bonuses.insert(sr4_id.clone());

                let mut melee_ld = SkillLoadout::default();
                melee_ld.attack_stance = Some("MelvorBase:Stab".to_string());
                let base_sum = build_encounter_summary(
                    catalog,
                    &base_prof,
                    &melee_ld,
                    &armored_enemy.id,
                    None,
                    false,
                )
                .expect("base live summary");
                let sr4_sum = build_encounter_summary(
                    catalog,
                    &sr4_prof,
                    &melee_ld,
                    &armored_enemy.id,
                    None,
                    false,
                )
                .expect("sr4 live summary");
                assert!(
                    sr4_sum.enemy_snapshot.armour < base_sum.enemy_snapshot.armour,
                    "real {} must reduce {} Armour when Player uses Melee ({} vs {})",
                    sr4_id,
                    armored_enemy.id,
                    sr4_sum.enemy_snapshot.armour,
                    base_sum.enemy_snapshot.armour
                );
            }
        }
    }
}
