use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

use mi2_data::profile::{
    ActiveAstrologyBonusEvent, ConsumableSlotConfig, DepletionMode, FarmingPlotAssignment,
    PlayerProfile, SkillLoadout, SlayerMasterConfig, SlayerPreferences,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    AstrologyBonusesEvent, Attack, AttackChance, AttackStance, CombatArea, CombatAreaCategory,
    CombatAreaEffect, CombatEffectDef, CombatLevelDef, CombatPassive, CombatStatDef,
    CombatStatsBlock, CombatStyle, CombatTriangleBonus, ComponentModifier, CostBundle, CurrencyQty,
    CurrencyRange, DamageExperienceGain, DropPool, DropTable, Dungeon, DungeonWave,
    DungeonWaveEnemy, ElementalBonus, Enemy, EnemyStanceWeight, EquipmentCapability, EquipmentSlot,
    FoodCapability, GameCatalog, Imbuement, Item, ItemCapabilities, ItemQty, ItemRange, LevelRatio,
    MagicSpell, ModifierBundle, NamedIconEntry, OvergrowthEffect, Prayer, PrayerSlot, ShopProvides,
    ShopPurchase, SlayerBlockSlot, SlayerMaster, StatKey, ToolbeltCapability, ToolbeltSlot,
    TypedData, WeaponCapability, WeaponType, WeightedItemDrop,
};
use mi2_sim::combat::{
    CombatSimConfig, CombatStopCondition, CombatStopReason, CombatTarget, MicroBracketCache,
    SlayerStopCondition, build_encounter_summary, compute_accuracy_rating,
    compute_attack_interval_ms, compute_combat_level, compute_evasion_rating,
    compute_final_max_hit, compute_hit_chance, compute_magic_base_max_hit, compute_min_hit,
    compute_prayer_base_xp, compute_resistance, compute_spawn_interval_ms,
    compute_strength_base_max_hit, simulate_combat_trial, simulate_combat_trial_with_config,
    simulate_slayer_master_trial, simulate_slayer_master_trial_with_config,
};
use mi2_sim::skills::ProgressionMode;
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

fn approx_eq(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

fn comp_mod(
    stats_type: &str,
    name: &str,
    value: f64,
    local_context: serde_json::Value,
) -> ComponentModifier {
    ComponentModifier {
        stat: StatKey {
            stats_type: stats_type.to_string(),
            name: name.to_string(),
        },
        value,
        local_context: Some(local_context),
        from_context: None,
        condition: None,
        scaling: None,
    }
}

fn char_ctx(component: &str) -> serde_json::Value {
    json!({
        "Component": { "Entity": "MelvorBase:Combat", "Component": component }
    })
}

fn placeholder_char_ctx() -> serde_json::Value {
    json!({
        "Component": { "Entity": "Placeholder:Placeholder", "Component": "Placeholder" }
    })
}

fn simple_item(id: &str, name: &str) -> Item {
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

fn normal_attack(id: &str, pct: f64) -> Attack {
    Attack {
        id: id.to_string(),
        display_name: id.to_string(),
        damage_type: None,
        hits: vec![json!({
            "Count": 1,
            "Interval": 1,
            "Damage": [{
                "Character": "Attacker",
                "Formula": {
                    "Type": "MelvorBase:NormalDamage",
                    "Data": { "Percent": pct }
                }
            }]
        })],
        is_avoidable: true,
        pre_hit_effects: Vec::new(),
        on_hit_effects: Vec::new(),
    }
}

fn base_combat_catalog() -> GameCatalog {
    let mut catalog = GameCatalog::default();

    // Equipment slots
    for (id, fits) in [
        ("MelvorBase:Weapon", "MelvorBase:Weapon"),
        ("MelvorBase:Offhand", "MelvorBase:Offhand"),
        ("MelvorBase:Helmet", "MelvorBase:Helmet"),
        ("MelvorBase:Platebody", "MelvorBase:Platebody"),
        ("MelvorBase:Ammo", "MelvorBase:Ammo"),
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

    // Prayer slots
    for (id, fits) in [
        ("MelvorBase:CombatSlot1", "MelvorBase:CombatPrayer"),
        ("MelvorBase:CombatSlot2", "MelvorBase:CombatPrayer"),
        ("MelvorBase:UniqueCombatSlot", "MelvorBase:CombatPrayer"),
    ] {
        catalog.prayer_slots.insert(
            id.to_string(),
            PrayerSlot {
                id: id.to_string(),
                fits_type: fits.to_string(),
                unlock_requirements: Vec::new(),
            },
        );
    }

    // Toolbelt slots
    for (id, fits) in [
        ("MelvorBase:CombatPotionSlot", "MelvorBase:CombatPotion"),
        ("MelvorBase:CombatUtility1", "MelvorBase:CombatUtility"),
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

    // Combat Levels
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

    // Combat Stats
    for (id, is_pct, allow_neg) in [
        ("MelvorBase:AttackInterval", false, false),
        ("MelvorBase:StabAttackBonus", false, true),
        ("MelvorBase:StabDefenceBonus", false, true),
        ("MelvorBase:SlashAttackBonus", false, true),
        ("MelvorBase:SlashDefenceBonus", false, true),
        ("MelvorBase:CrushAttackBonus", false, true),
        ("MelvorBase:CrushDefenceBonus", false, true),
        ("MelvorBase:BlockAttackBonus", false, true),
        ("MelvorBase:BlockDefenceBonus", false, true),
        ("MelvorBase:AccurateAttackBonus", false, true),
        ("MelvorBase:AccurateDefenceBonus", false, true),
        ("MelvorBase:OffensiveAttackBonus", false, true),
        ("MelvorBase:OffensiveDefenceBonus", false, true),
        ("MelvorBase:MeleeStrengthBonus", false, true),
        ("MelvorBase:RangedStrengthBonus", false, true),
        ("MelvorBase:SpellMaxHit", false, false),
        ("MelvorBase:MagicDamageBonus", true, true),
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

    // Elements
    for el in [
        "MelvorBase:Neutral",
        "MelvorBase:Air",
        "MelvorBase:Earth",
        "MelvorBase:Water",
        "MelvorBase:Fire",
    ] {
        catalog.elements.insert(
            el.to_string(),
            NamedIconEntry {
                id: el.to_string(),
                display_name: el.to_string(),
                icon: String::new(),
            },
        );
    }

    // Combat Styles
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
    catalog.combat_styles.insert(
        "MelvorBase:Ranged".to_string(),
        CombatStyle {
            id: "MelvorBase:Ranged".to_string(),
            display_name: "Ranged".to_string(),
            icon: String::new(),
            max_hitpoints_level: "MelvorBase:Hitpoints".to_string(),
            max_ward_stat: "MelvorBase:MaximumWard".to_string(),
            armour_stat: "MelvorBase:Armour".to_string(),
            lifesteal_stat: "MelvorBase:Lifesteal".to_string(),
            attack_interval_stat: "MelvorBase:AttackInterval".to_string(),
            accuracy_rating_levels: vec![LevelRatio {
                level_id: "MelvorBase:Ranged".to_string(),
                ratio: 1.0,
            }],
            evasion_levels: vec![LevelRatio {
                level_id: "MelvorBase:Defence".to_string(),
                ratio: 1.0,
            }],
            max_hit_formula: Some(TypedData {
                kind: "MelvorBase:StrengthBonus".to_string(),
                data: json!({
                    "StrengthBonusStat": "MelvorBase:RangedStrengthBonus",
                    "Levels": [{ "Level": "MelvorBase:Ranged", "Ratio": 1.0 }]
                }),
            }),
            combat_level_ratios: vec![
                LevelRatio {
                    level_id: "MelvorBase:Ranged".to_string(),
                    ratio: 0.4875,
                },
                LevelRatio {
                    level_id: "MelvorBase:Defence".to_string(),
                    ratio: 0.25,
                },
            ],
            uses_spells: false,
        },
    );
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
            evasion_levels: vec![
                LevelRatio {
                    level_id: "MelvorBase:Defence".to_string(),
                    ratio: 0.3,
                },
                LevelRatio {
                    level_id: "MelvorBase:Magic".to_string(),
                    ratio: 0.7,
                },
            ],
            max_hit_formula: Some(TypedData {
                kind: "MelvorBase:DamageBonus".to_string(),
                data: json!({
                    "MaxHitStat": "MelvorBase:SpellMaxHit",
                    "DamageBonusStat": "MelvorBase:MagicDamageBonus",
                    "Levels": [{ "Level": "MelvorBase:Magic", "Ratio": 1.0 }]
                }),
            }),
            combat_level_ratios: vec![
                LevelRatio {
                    level_id: "MelvorBase:Magic".to_string(),
                    ratio: 0.4875,
                },
                LevelRatio {
                    level_id: "MelvorBase:Defence".to_string(),
                    ratio: 0.25,
                },
            ],
            uses_spells: true,
        },
    );

    // Attack Stances
    for (id, style, acc, eva, xp) in [
        (
            "MelvorBase:Stab",
            "MelvorBase:Melee",
            "MelvorBase:StabAttackBonus",
            "MelvorBase:StabDefenceBonus",
            vec![("MelvorBase:Hitpoints", 0.133), ("MelvorBase:Attack", 0.4)],
        ),
        (
            "MelvorBase:Slash",
            "MelvorBase:Melee",
            "MelvorBase:SlashAttackBonus",
            "MelvorBase:SlashDefenceBonus",
            vec![
                ("MelvorBase:Hitpoints", 0.133),
                ("MelvorBase:Attack", 0.12),
                ("MelvorBase:Strength", 0.28),
            ],
        ),
        (
            "MelvorBase:Crush",
            "MelvorBase:Melee",
            "MelvorBase:CrushAttackBonus",
            "MelvorBase:CrushDefenceBonus",
            vec![
                ("MelvorBase:Hitpoints", 0.133),
                ("MelvorBase:Strength", 0.4),
            ],
        ),
        (
            "MelvorBase:Block",
            "MelvorBase:Melee",
            "MelvorBase:BlockAttackBonus",
            "MelvorBase:BlockDefenceBonus",
            vec![("MelvorBase:Hitpoints", 0.133), ("MelvorBase:Defence", 0.4)],
        ),
        (
            "MelvorBase:Accurate",
            "MelvorBase:Ranged",
            "MelvorBase:AccurateAttackBonus",
            "MelvorBase:AccurateDefenceBonus",
            vec![("MelvorBase:Hitpoints", 0.133), ("MelvorBase:Ranged", 0.4)],
        ),
        (
            "MelvorBase:Offensive",
            "MelvorBase:Magic",
            "MelvorBase:OffensiveAttackBonus",
            "MelvorBase:OffensiveDefenceBonus",
            vec![("MelvorBase:Hitpoints", 0.133), ("MelvorBase:Magic", 0.4)],
        ),
    ] {
        catalog.attack_stances.insert(
            id.to_string(),
            AttackStance {
                id: id.to_string(),
                display_name: id.to_string(),
                icon: String::new(),
                combat_style: style.to_string(),
                evasion_stat: eva.to_string(),
                accuracy_stat: acc.to_string(),
                experience_gain: xp
                    .into_iter()
                    .map(|(skill, rate)| DamageExperienceGain {
                        skill_id: skill.to_string(),
                        experience_per_damage: rate,
                    })
                    .collect(),
                bonuses: None,
            },
        );
    }

    // Weapon Types
    for (id, stances) in [
        (
            "MelvorBase:Melee",
            vec![
                "MelvorBase:Stab",
                "MelvorBase:Slash",
                "MelvorBase:Crush",
                "MelvorBase:Block",
            ],
        ),
        ("MelvorBase:Bow", vec!["MelvorBase:Accurate"]),
        ("MelvorBase:Staff", vec!["MelvorBase:Offensive"]),
    ] {
        catalog.weapon_types.insert(
            id.to_string(),
            WeaponType {
                id: id.to_string(),
                display_name: id.to_string(),
                stances: stances.into_iter().map(String::from).collect(),
            },
        );
    }

    // Combat Triangle Bonuses (`±10% MaxHit`, `±15% Resistance`)
    for (id, p_style, e_style, pos, mh, res) in [
        (
            "MelvorBase:MeleeVsRanged",
            "MelvorBase:Melee",
            "MelvorBase:Ranged",
            true,
            0.10,
            0.15,
        ),
        (
            "MelvorBase:RangedVsMelee",
            "MelvorBase:Ranged",
            "MelvorBase:Melee",
            false,
            -0.10,
            -0.15,
        ),
        (
            "MelvorBase:RangedVsMagic",
            "MelvorBase:Ranged",
            "MelvorBase:Magic",
            true,
            0.10,
            0.15,
        ),
        (
            "MelvorBase:MagicVsRanged",
            "MelvorBase:Magic",
            "MelvorBase:Ranged",
            false,
            -0.10,
            -0.15,
        ),
        (
            "MelvorBase:MagicVsMelee",
            "MelvorBase:Magic",
            "MelvorBase:Melee",
            true,
            0.10,
            0.15,
        ),
        (
            "MelvorBase:MeleeVsMagic",
            "MelvorBase:Melee",
            "MelvorBase:Magic",
            false,
            -0.10,
            -0.15,
        ),
    ] {
        catalog.combat_triangle_bonuses.insert(
            id.to_string(),
            CombatTriangleBonus {
                id: id.to_string(),
                display_name: id.to_string(),
                player_style: p_style.to_string(),
                enemy_style: e_style.to_string(),
                is_positive_for_player: pos,
                bonuses: Some(ModifierBundle {
                    global: Vec::new(),
                    component: vec![
                        comp_mod(
                            "MelvorBase:Character",
                            "MaxHitCombatTriangle",
                            mh,
                            char_ctx("Player"),
                        ),
                        comp_mod(
                            "MelvorBase:Target",
                            "ResistanceCombatTriangle",
                            res,
                            char_ctx("Player"),
                        ),
                    ],
                    combat_effect: Vec::new(),
                }),
            },
        );
    }

    // Elemental Bonuses (`Air > Earth > Water > Fire > Air`, `±15% PercentMaxHit`)
    for (id, p_el, e_el, pos, val) in [
        (
            "MelvorBase:AirVsEarth",
            "MelvorBase:Air",
            "MelvorBase:Earth",
            true,
            0.15,
        ),
        (
            "MelvorBase:EarthVsAir",
            "MelvorBase:Earth",
            "MelvorBase:Air",
            false,
            -0.15,
        ),
        (
            "MelvorBase:EarthVsWater",
            "MelvorBase:Earth",
            "MelvorBase:Water",
            true,
            0.15,
        ),
        (
            "MelvorBase:WaterVsEarth",
            "MelvorBase:Water",
            "MelvorBase:Earth",
            false,
            -0.15,
        ),
        (
            "MelvorBase:WaterVsFire",
            "MelvorBase:Water",
            "MelvorBase:Fire",
            true,
            0.15,
        ),
        (
            "MelvorBase:FireVsWater",
            "MelvorBase:Fire",
            "MelvorBase:Water",
            false,
            -0.15,
        ),
        (
            "MelvorBase:FireVsAir",
            "MelvorBase:Fire",
            "MelvorBase:Air",
            true,
            0.15,
        ),
        (
            "MelvorBase:AirVsFire",
            "MelvorBase:Air",
            "MelvorBase:Fire",
            false,
            -0.15,
        ),
    ] {
        catalog.elemental_bonuses.insert(
            id.to_string(),
            ElementalBonus {
                id: id.to_string(),
                display_name: id.to_string(),
                player_element: p_el.to_string(),
                enemy_element: e_el.to_string(),
                is_positive_for_player: pos,
                bonuses: Some(ModifierBundle {
                    global: Vec::new(),
                    component: vec![comp_mod(
                        "MelvorBase:Character",
                        "PercentMaxHit",
                        val,
                        char_ctx("Player"),
                    )],
                    combat_effect: Vec::new(),
                }),
            },
        );
    }

    // Default Normal Attack
    catalog.attacks.insert(
        "MelvorBase:Normal".to_string(),
        normal_attack("MelvorBase:Normal", 1.0),
    );

    // Basic Food item (heals 80 HP)
    let mut bread = simple_item("MelvorBase:TestFood", "Test Food");
    bread.capabilities.food = Some(FoodCapability {
        base_healing: 80,
        bonuses: None,
        bonuses_component: None,
    });
    catalog.items.insert(bread.id.clone(), bread);

    // Basic Runes & Arrow
    catalog.items.insert(
        "MelvorBase:AirRune".to_string(),
        simple_item("MelvorBase:AirRune", "Air Rune"),
    );
    catalog.items.insert(
        "MelvorBase:FireRune".to_string(),
        simple_item("MelvorBase:FireRune", "Fire Rune"),
    );
    let mut arrow = simple_item("MelvorBase:TestArrow", "Test Arrow");
    arrow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ammo".to_string(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:RangedStrengthBonus".to_string(), 20.0)]),
            power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 10.0)]),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: None,
        can_equip_quantity: true,
        attacks: Vec::new(),
        ammo_type: Some("MelvorBase:Arrows".to_string()),
        consumes_on: Vec::new(),
    });
    catalog.items.insert(arrow.id.clone(), arrow);

    // Basic Sword, Bow, Staff
    let mut sword = simple_item("MelvorBase:TestSword", "Test Sword");
    sword.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".to_string(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([
                ("MelvorBase:AttackInterval".to_string(), 2000.0),
                ("MelvorBase:StabAttackBonus".to_string(), 40.0),
                ("MelvorBase:SlashAttackBonus".to_string(), 40.0),
                ("MelvorBase:CrushAttackBonus".to_string(), 40.0),
                ("MelvorBase:MeleeStrengthBonus".to_string(), 32.0),
            ]),
            power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: None,
        can_equip_quantity: false,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    sword.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Melee".to_string(),
        damage_type: "MelvorBase:Normal".to_string(),
        elements: vec!["MelvorBase:Air".to_string()],
        required_ammo_type: None,
    });
    catalog.items.insert(sword.id.clone(), sword);

    let mut bow = simple_item("MelvorBase:TestBow", "Test Bow");
    bow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".to_string(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([
                ("MelvorBase:AttackInterval".to_string(), 2000.0),
                ("MelvorBase:AccurateAttackBonus".to_string(), 50.0),
                ("MelvorBase:RangedStrengthBonus".to_string(), 20.0),
            ]),
            power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 90.0)]),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: None,
        can_equip_quantity: false,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    bow.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Bow".to_string(),
        damage_type: "MelvorBase:Normal".to_string(),
        elements: vec!["MelvorBase:Neutral".to_string()],
        required_ammo_type: Some("MelvorBase:Arrows".to_string()),
    });
    catalog.items.insert(bow.id.clone(), bow);

    let mut staff = simple_item("MelvorBase:TestStaff", "Test Staff");
    staff.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".to_string(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([
                ("MelvorBase:AttackInterval".to_string(), 2000.0),
                ("MelvorBase:OffensiveAttackBonus".to_string(), 50.0),
                ("MelvorBase:MagicDamageBonus".to_string(), 0.25),
            ]),
            power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: None,
        can_equip_quantity: false,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    staff.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Staff".to_string(),
        damage_type: "MelvorBase:Normal".to_string(),
        elements: vec!["MelvorBase:Air".to_string(), "MelvorBase:Fire".to_string()],
        required_ammo_type: None,
    });
    catalog.items.insert(staff.id.clone(), staff);

    // Basic Magic Spell (Air Strike)
    catalog.magic_spells.insert(
        "MelvorBase:TestAirSpell".to_string(),
        MagicSpell {
            id: "MelvorBase:TestAirSpell".to_string(),
            display_name: "Test Air Spell".to_string(),
            icon: String::new(),
            book: "MelvorBase:Standard".to_string(),
            element: "MelvorBase:Air".to_string(),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:SpellMaxHit".to_string(), 40.0)]),
                power_ratings: BTreeMap::new(),
                protection_ratings: BTreeMap::new(),
            },
            rune_costs: vec![ItemQty {
                item_id: "MelvorBase:AirRune".to_string(),
                quantity: 2,
            }],
            unlock_requirements: Vec::new(),
            attack_override: None,
        },
    );

    // Offensive + Defensive Prayers
    catalog.prayers.insert(
        "MelvorBase:TestOffPrayer".to_string(),
        Prayer {
            id: "MelvorBase:TestOffPrayer".to_string(),
            display_name: "Offensive Prayer".to_string(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:CombatPrayer".to_string(),
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:Character",
                    "PercentMaxHit",
                    0.10,
                    char_ctx("Player"),
                )],
                combat_effect: Vec::new(),
            }),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".to_string(),
                quantity: 4,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:AttackTurn".to_string(),
                data: json!({
                    "Character": { "Entity": "MelvorBase:Combat", "Component": "Player" }
                }),
            }),
            unlock_requirements: Vec::new(),
        },
    );
    catalog.prayers.insert(
        "MelvorBase:TestDefPrayer".to_string(),
        Prayer {
            id: "MelvorBase:TestDefPrayer".to_string(),
            display_name: "Defensive Prayer".to_string(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:CombatPrayer".to_string(),
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:Target",
                    "FlatResistance",
                    0.05,
                    char_ctx("Player"),
                )],
                combat_effect: Vec::new(),
            }),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".to_string(),
                quantity: 3,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:AttackTurn".to_string(),
                data: json!({
                    "Character": { "Entity": "MelvorBase:Combat", "Component": "Enemy" }
                }),
            }),
            unlock_requirements: Vec::new(),
        },
    );

    catalog
}

fn combat_profile(lvl: u32) -> PlayerProfile {
    let mut profile = PlayerProfile::default();
    for skill in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
        "MelvorBase:Ranged",
        "MelvorBase:Magic",
        "MelvorBase:Prayer",
        "MelvorBase:Slayer",
    ] {
        profile.set_skill_level(skill, lvl);
    }
    profile
}

// ==================== Test 1: Formula Spec §7.1–§7.4 Reference Vectors ====================

#[test]
fn test_combat_accuracy_triangle_elemental_dr_and_attack_speed() {
    let mut catalog = base_combat_catalog();

    // 1. Combat Level (§7.1)
    let levels = BTreeMap::from([
        ("MelvorBase:Attack".to_string(), 50),
        ("MelvorBase:Strength".to_string(), 60),
        ("MelvorBase:Defence".to_string(), 40),
        ("MelvorBase:Ranged".to_string(), 70),
        ("MelvorBase:Magic".to_string(), 80),
    ]);
    assert_eq!(
        compute_combat_level(&catalog, &levels, "MelvorBase:Melee"),
        45
    );
    assert_eq!(
        compute_combat_level(&catalog, &levels, "MelvorBase:Ranged"),
        44
    );
    assert_eq!(
        compute_combat_level(&catalog, &levels, "MelvorBase:Magic"),
        49
    );

    // 2. Accuracy, Evasion, Darkness & Hit Chance (§7.2)
    let acc = compute_accuracy_rating(50.0, 40.0, 0.20, 4);
    assert_eq!(acc, 5890);
    // Magic evasion effective level = 0.3 * 40 + 0.7 * 60 = 54.0
    let eva = compute_evasion_rating(54.0, 30.0, 50.0, 0.10, 0);
    assert_eq!(eva, 6564);
    assert!(approx_eq(
        compute_hit_chance(5890, 6564, 0.0),
        2945.0 / 6564.0,
        1e-9
    ));
    assert!(approx_eq(compute_hit_chance(8000, 4000, 0.05), 0.80, 1e-9));

    // 3. Max Hit, Min Hit, Combat Triangle & Elemental (§7.3)
    let base_mh_melee = compute_strength_base_max_hit(50.0, 32.0);
    assert_eq!(base_mh_melee, 105);
    let final_mh = compute_final_max_hit(base_mh_melee, 10.0, 0.15, 0.10);
    assert_eq!(final_mh, 143);
    assert_eq!(compute_min_hit(143, 5.0, 0.20), 34);

    let base_mh_magic = compute_magic_base_max_hit(40.0, 0.25, 50.0);
    assert_eq!(base_mh_magic, 62);

    // 4. Power vs Protection Resistance + 70% cap + Combat Triangle bypass (§7.4)
    // (100/(100+100) + 0.10) * 1.25 = 0.75 -> clamped to 0.70 -> * 1.15 = 0.805
    let res_adv = compute_resistance(100, 100, 0.10, 0.25, 0.15);
    assert!(approx_eq(res_adv, 0.805, 1e-9));
    let res_dis = compute_resistance(100, 100, 0.10, 0.25, -0.15);
    assert!(approx_eq(res_dis, 0.595, 1e-9));

    // 5. Attack Interval & Spawn Interval 250ms floors (§1.1)
    assert!(approx_eq(
        compute_attack_interval_ms(2400, -200.0, -0.25),
        1600.0,
        1e-9
    ));
    assert!(approx_eq(
        compute_attack_interval_ms(400, -100.0, -0.50),
        250.0,
        1e-9
    ));
    assert!(approx_eq(
        compute_spawn_interval_ms(-500.0, -0.50),
        1000.0,
        1e-9
    ));
    assert!(approx_eq(
        compute_spawn_interval_ms(-2500.0, -0.90),
        250.0,
        1e-9
    ));

    // 6. Prayer Base XP (§7.6)
    assert!(approx_eq(
        compute_prayer_base_xp(50, 10),
        103.0_f64.sqrt(),
        1e-9
    ));

    // 7. End-to-end Encounter Summary verification:
    // Player Melee (Air) vs Enemy Ranged (Earth) -> BOTH Combat Triangle (+10% MaxHit, +15% Res)
    // and Elemental (+15% PercentMaxHit) active!
    let mut ring = simple_item("MelvorBase:CritLifestealRing", "Crit Lifesteal Ring");
    ring.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ring".to_string(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([
                ("MelvorBase:Lifesteal".to_string(), 0.20),
                ("MelvorBase:Armour".to_string(), 10.0),
                ("MelvorBase:MaximumWard".to_string(), 2.0),
            ]),
            power_ratings: BTreeMap::new(),
            protection_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
        },
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![
                comp_mod(
                    "MelvorBase:Character",
                    "FlatMaxHit",
                    10.0,
                    char_ctx("Player"),
                ),
                comp_mod(
                    "MelvorBase:Character",
                    "FlatMinHit",
                    5.0,
                    char_ctx("Player"),
                ),
                comp_mod(
                    "MelvorBase:Character",
                    "MinHitBasedOnMaxHit",
                    0.20,
                    char_ctx("Player"),
                ),
                comp_mod(
                    "MelvorBase:Character",
                    "FlatCriticalHitChance",
                    1.0,
                    char_ctx("Player"),
                ),
                comp_mod(
                    "MelvorBase:Character",
                    "FlatCriticalHitMultiplier",
                    0.50,
                    char_ctx("Player"),
                ),
                comp_mod(
                    "MelvorBase:Character",
                    "FlatAttackInterval",
                    -400.0,
                    char_ctx("Player"),
                ),
            ],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: false,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    catalog.items.insert(ring.id.clone(), ring);

    catalog.enemies.insert(
        "MelvorBase:EarthArcher".to_string(),
        Enemy {
            id: "MelvorBase:EarthArcher".to_string(),
            display_name: "Earth Archer".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([
                ("MelvorBase:Ranged".to_string(), 30),
                ("MelvorBase:Defence".to_string(), 20),
                ("MelvorBase:Hitpoints".to_string(), 60),
            ]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([
                    ("MelvorBase:AttackInterval".to_string(), 2400.0),
                    ("MelvorBase:StabDefenceBonus".to_string(), 20.0),
                    ("MelvorBase:AccurateAttackBonus".to_string(), 25.0),
                    ("MelvorBase:RangedStrengthBonus".to_string(), 10.0),
                    ("MelvorBase:Armour".to_string(), 5.0),
                    ("MelvorBase:MaximumWard".to_string(), 1.0),
                ]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
                protection_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
            },
            damage_type: Some("MelvorBase:Normal".to_string()),
            element: Some("MelvorBase:Earth".to_string()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Accurate".to_string(),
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

    let profile = combat_profile(50);
    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    loadout.equipment.insert(
        "MelvorBase:RingSlot1".to_string(),
        "MelvorBase:CritLifestealRing".to_string(),
    );
    loadout.attack_stance = Some("MelvorBase:Stab".to_string());
    loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));

    let summary = build_encounter_summary(
        &catalog,
        &profile,
        &loadout,
        "MelvorBase:EarthArcher",
        None,
        false,
    )
    .expect("encounter summary");

    // BaseMaxHit = 105, PercentMaxHit = +0.15 (Air vs Earth), FlatMaxHit = 10, Triangle = +0.10
    assert_eq!(summary.player_snapshot.base_max_hit, 105);
    assert_eq!(summary.player_snapshot.max_hit, 143);
    assert_eq!(summary.player_snapshot.min_hit, 34);
    assert!(approx_eq(
        summary.player_snapshot.attack_interval_ms,
        1600.0,
        1e-9
    ));
    assert!(approx_eq(summary.player_snapshot.lifesteal, 0.20, 1e-9));
    assert!(approx_eq(summary.player_snapshot.crit_chance, 1.0, 1e-9));
    assert!(approx_eq(
        summary.player_snapshot.crit_multiplier,
        2.0,
        1e-9
    ));
    // Player resistance: Prot 100 / (Pow 100 + Prot 100) = 0.50 * (1 + 0.15 triangle) = 0.575
    assert!(approx_eq(summary.player_resistance, 0.575, 1e-9));
    // Enemy resistance: Prot 100 / (Pow 100 + Prot 100) = 0.50
    assert!(approx_eq(summary.enemy_resistance, 0.50, 1e-9));
    assert!(summary.combat_triangle_bonus_active);
    assert!(summary.elemental_bonus_active);

    // Run a real 5-kill trial verifying crit, lifesteal, and kill bonus XP (`4*BaseArmour + 50*BaseWard`)
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
    let outcome = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:EarthArcher".to_string()),
        CombatStopCondition::Kills(5),
        None,
        &mut rng,
    );
    assert_eq!(outcome.kills, 5);
    assert_eq!(outcome.deaths, 0);
    assert_eq!(outcome.player_crits, outcome.player_hits_landed);
    assert!(outcome.total_lifesteal_healed > 0);
    // Kill bonus XP for Armour=5, Ward=1 is (4*5 + 50*1) = 70 damage-equivalents per kill!
    let expected_atk_xp_floor = (outcome.total_damage_dealt_to_enemy as f64 + 5.0 * 70.0) * 0.4;
    assert!(
        outcome
            .xp_gained
            .get("MelvorBase:Attack")
            .copied()
            .unwrap_or(0.0)
            >= expected_atk_xp_floor - 1e-6
    );

    // Verify Magic spell + Staff max hit vector (`BaseMaxHit == 62`)
    let mut magic_loadout = SkillLoadout::default();
    magic_loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestStaff".to_string(),
    );
    magic_loadout.attack_stance = Some("MelvorBase:Offensive".to_string());
    magic_loadout.magic_spell = Some("MelvorBase:TestAirSpell".to_string());
    let magic_summary = build_encounter_summary(
        &catalog,
        &profile,
        &magic_loadout,
        "MelvorBase:EarthArcher",
        None,
        false,
    )
    .expect("magic summary");
    assert_eq!(magic_summary.player_snapshot.base_max_hit, 62);
    // Magic vs Ranged = -10% triangle, Air vs Earth = +15% PercentMaxHit: floor(62 * 1.15 * 0.90) = floor(64.17) = 64
    assert_eq!(magic_summary.player_snapshot.max_hit, 64);
}

// ==================== Test 2: All Combat Status Effects & Passives ====================

#[test]
fn test_combat_status_effects_and_passives() {
    let mut catalog = base_combat_catalog();

    // 1. StunEffect + RemovalEffect (TurnCountingEffect stun immunity)
    catalog.turn_counting_effects.insert(
        "MelvorBase:StunImmunity".to_string(),
        CombatEffectDef {
            id: "MelvorBase:StunImmunity".to_string(),
            display_name: "Stun Immunity".to_string(),
            icon: String::new(),
            is_positive: true,
            modifiers: (vec![comp_mod(
                "MelvorBase:CombatEffect",
                "AvoidanceChance",
                1.0,
                json!({
                    "Component": { "Entity": "Placeholder:Placeholder", "Component": "Placeholder" },
                    "Effect": "MelvorBase:TestStun"
                }),
            )]).into(),
            default_turns: Some(2),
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
    catalog.stun_effects.insert(
        "MelvorBase:TestStun".to_string(),
        CombatEffectDef {
            id: "MelvorBase:TestStun".to_string(),
            display_name: "Test Stun".to_string(),
            icon: String::new(),
            is_positive: false,
            modifiers: (vec![comp_mod(
                "MelvorBase:Character",
                "PercentDamageTaken",
                0.20,
                placeholder_char_ctx(),
            )])
            .into(),
            default_turns: Some(1),
            default_attacks: None,
            removal_effect: Some(json!({
                "Type": "MelvorBase:TurnCounting",
                "Data": {
                    "Effect": "MelvorBase:StunImmunity",
                    "Configuration": { "Turns": 2 }
                }
            })),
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

    // 2. DamageOverTimeEffect (Burn)
    catalog.damage_over_time_effects.insert(
        "MelvorBase:TestBurn".to_string(),
        CombatEffectDef {
            id: "MelvorBase:TestBurn".to_string(),
            display_name: "Test Burn".to_string(),
            icon: String::new(),
            is_positive: false,
            modifiers: mi2_data::Shared::new(Vec::new()),
            default_turns: None,
            default_attacks: None,
            removal_effect: None,
            proc_interval: Some(300.0),
            proc_count: Some(5),
            damage_per_proc: Some(json!({
                "Character": "Source",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 10 } }
            })),
            percent_damage_dealt_per_proc: None,
            damage_per_turn: None,
            healing_per_turn: None,
            max_stacks: Some(2),
            default_stacks_to_add: Some(1),
            stacks_required: None,
            remove_on_miss: None,
            should_interrupt_turn: Some(false),
            default_min_stacks: None,
            default_max_stacks: None,
        },
    );

    // 3. BleedEffect (20% of last attack damage dealt per proc)
    catalog.bleed_effects.insert(
        "MelvorBase:TestBleed".to_string(),
        CombatEffectDef {
            id: "MelvorBase:TestBleed".to_string(),
            display_name: "Test Bleed".to_string(),
            icon: String::new(),
            is_positive: false,
            modifiers: mi2_data::Shared::new(Vec::new()),
            default_turns: None,
            default_attacks: None,
            removal_effect: None,
            proc_interval: Some(500.0),
            proc_count: Some(4),
            damage_per_proc: None,
            percent_damage_dealt_per_proc: Some(0.25),
            damage_per_turn: None,
            healing_per_turn: None,
            max_stacks: Some(1),
            default_stacks_to_add: Some(1),
            stacks_required: None,
            remove_on_miss: None,
            should_interrupt_turn: Some(false),
            default_min_stacks: None,
            default_max_stacks: None,
        },
    );

    // 4. EndOfTurnDamageEffect + EndOfTurnHealingEffect
    catalog.end_of_turn_damage_effects.insert(
        "MelvorBase:TestExplosive".to_string(),
        CombatEffectDef {
            id: "MelvorBase:TestExplosive".to_string(),
            display_name: "Test Explosive".to_string(),
            icon: String::new(),
            is_positive: false,
            modifiers: mi2_data::Shared::new(Vec::new()),
            default_turns: None,
            default_attacks: None,
            removal_effect: None,
            proc_interval: None,
            proc_count: None,
            damage_per_proc: None,
            percent_damage_dealt_per_proc: None,
            damage_per_turn: Some(json!({
                "Character": "Source",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 12 } }
            })),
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
    catalog.end_of_turn_healing_effects.insert(
        "MelvorBase:TestRegen".to_string(),
        CombatEffectDef {
            id: "MelvorBase:TestRegen".to_string(),
            display_name: "Test Regen".to_string(),
            icon: String::new(),
            is_positive: true,
            modifiers: mi2_data::Shared::new(Vec::new()),
            default_turns: None,
            default_attacks: None,
            removal_effect: None,
            proc_interval: None,
            proc_count: None,
            damage_per_proc: None,
            percent_damage_dealt_per_proc: None,
            damage_per_turn: None,
            healing_per_turn: Some(json!({
                "Character": "Target",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 15 } }
            })),
            max_stacks: None,
            default_stacks_to_add: None,
            stacks_required: None,
            remove_on_miss: None,
            should_interrupt_turn: None,
            default_min_stacks: None,
            default_max_stacks: None,
        },
    );

    // 5. AttackChargingEffect (2 stacks required -> +100% MaxHit on next attack)
    catalog.attack_charging_effects.insert(
        "MelvorBase:TestCharge".to_string(),
        CombatEffectDef {
            id: "MelvorBase:TestCharge".to_string(),
            display_name: "Test Charge".to_string(),
            icon: String::new(),
            is_positive: true,
            modifiers: (vec![comp_mod(
                "MelvorBase:Character",
                "PercentMaxHit",
                1.0,
                placeholder_char_ctx(),
            )])
            .into(),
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
            default_stacks_to_add: Some(1),
            stacks_required: Some(2),
            remove_on_miss: Some(false),
            should_interrupt_turn: None,
            default_min_stacks: None,
            default_max_stacks: None,
        },
    );

    // 6. AttackCountingEffect (2 incoming attacks -> +0.20 FlatResistance)
    catalog.attack_counting_effects.insert(
        "MelvorBase:TestBarrier".to_string(),
        CombatEffectDef {
            id: "MelvorBase:TestBarrier".to_string(),
            display_name: "Test Barrier".to_string(),
            icon: String::new(),
            is_positive: true,
            modifiers: (vec![comp_mod(
                "MelvorBase:Target",
                "FlatResistance",
                0.20,
                placeholder_char_ctx(),
            )])
            .into(),
            default_turns: None,
            default_attacks: Some(2),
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

    // 7. StackingEffect (up to 5 stacks of +10% PercentDamageDealt)
    catalog.stacking_effects.insert(
        "MelvorBase:TestFrenzy".to_string(),
        CombatEffectDef {
            id: "MelvorBase:TestFrenzy".to_string(),
            display_name: "Test Frenzy".to_string(),
            icon: String::new(),
            is_positive: true,
            modifiers: (vec![comp_mod(
                "MelvorBase:Character",
                "PercentDamageDealt",
                0.10,
                placeholder_char_ctx(),
            )])
            .into(),
            default_turns: None,
            default_attacks: None,
            removal_effect: None,
            proc_interval: None,
            proc_count: None,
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
        },
    );

    // 8. OvergrowthEffect entry in catalog (verifies resolution)
    catalog.overgrowth_effects.insert(
        "MelvorBase:BushOvergrowth".to_string(),
        OvergrowthEffect {
            id: "MelvorBase:BushOvergrowth".to_string(),
            display_name: "Overgrowth".to_string(),
            icon: String::new(),
            applies_to_category: "MelvorBase:Bushes".to_string(),
            bonuses: vec![comp_mod(
                "MelvorBase:WoodcuttingAction",
                "FlatProductQuantity",
                1.0,
                json!({
                    "Component": { "Entity": "MelvorBase:Woodcutting", "Component": "Action" },
                    "Recipe": "Placeholder:Placeholder"
                }),
            )],
        },
    );
    assert!(
        mi2_sim::combat::effects::resolve_overgrowth_effect(&catalog, "MelvorBase:BushOvergrowth")
            .is_some()
    );

    // Special attacks applying Stun, Burn, Bleed, Explosive, Frenzy
    catalog.attacks.insert(
        "MelvorBase:StatusAssault".to_string(),
        Attack {
            id: "MelvorBase:StatusAssault".to_string(),
            display_name: "Status Assault".to_string(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:NormalDamage", "Data": { "Percent": 1.0 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![json!({
                "Effect": {
                    "Type": "MelvorBase:Stacking",
                    "Data": { "Effect": "MelvorBase:TestFrenzy", "Configuration": { "StacksToAdd": 1 } }
                },
                "Chance": 1.0,
                "AppliesTo": "Self"
            })],
            on_hit_effects: vec![
                json!({
                    "Effect": {
                        "Type": "MelvorBase:Stun",
                        "Data": { "Effect": "MelvorBase:TestStun", "Configuration": { "Turns": 1 } }
                    },
                    "Chance": 1.0,
                    "AppliesTo": "Target"
                }),
                json!({
                    "Effect": {
                        "Type": "MelvorBase:DamageOverTime",
                        "Data": { "Effect": "MelvorBase:TestBurn", "Configuration": { "StacksToAdd": 1 } }
                    },
                    "Chance": 1.0,
                    "AppliesTo": "Target"
                }),
                json!({
                    "Effect": {
                        "Type": "MelvorBase:DamageOverTime",
                        "Data": { "Effect": "MelvorBase:TestBleed", "Configuration": { "StacksToAdd": 1 } }
                    },
                    "Chance": 1.0,
                    "AppliesTo": "Target"
                }),
                json!({
                    "Effect": {
                        "Type": "MelvorBase:EndOfTurnDamage",
                        "Data": { "Effect": "MelvorBase:TestExplosive" }
                    },
                    "Chance": 1.0,
                    "AppliesTo": "Target"
                }),
            ],
        },
    );

    // CombatPassive granting EndOfTurnHealing at start of fight + AttackCharging on attack + AttackCounting when hit
    catalog.combat_passives.insert(
        "MelvorBase:TestStatusPassive".to_string(),
        CombatPassive {
            id: "MelvorBase:TestStatusPassive".to_string(),
            display_name: "Status Passive".to_string(),
            modifiers: ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:Character",
                    "PercentDamageTaken",
                    -0.10,
                    char_ctx("Enemy"),
                )],
                combat_effect: vec![
                    json!({
                        "Character": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                        "Modifier": {
                            "Effect": { "Type": "MelvorBase:EndOfTurnHealing", "Data": { "Effect": "MelvorBase:TestRegen" } },
                            "Trigger": { "Type": "MelvorBase:AtStartOfFight", "Data": {} },
                            "AppliesTo": "Self"
                        },
                        "Chance": 1.0
                    }),
                    json!({
                        "Character": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                        "Modifier": {
                            "Effect": { "Type": "MelvorBase:AttackCharging", "Data": { "Effect": "MelvorBase:TestCharge", "Configuration": { "StacksToAdd": 1 } } },
                            "Trigger": { "Type": "MelvorBase:OnAttack", "Data": { "Type": "OnHit" } },
                            "AppliesTo": "Self"
                        },
                        "Chance": 1.0
                    }),
                    json!({
                        "Character": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                        "Modifier": {
                            "Effect": { "Type": "MelvorBase:AttackCounting", "Data": { "Effect": "MelvorBase:TestBarrier", "Configuration": { "Attacks": 2 } } },
                            "Trigger": { "Type": "MelvorBase:WhenAttacked", "Data": { "Type": "WhenHit" } },
                            "AppliesTo": "Self"
                        },
                        "Chance": 1.0
                    }),
                ],
            },
        },
    );

    // Give weapon the StatusAssault attack
    catalog
        .items
        .get_mut("MelvorBase:TestSword")
        .unwrap()
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .attacks = vec![AttackChance {
        attack_id: "MelvorBase:StatusAssault".to_string(),
        chance: 1.0,
    }];

    // Tanky dummy enemy so multiple turns, DoT procs, Stuns, Charges, and Barriers all fire!
    catalog.enemies.insert(
        "MelvorBase:StatusDummy".to_string(),
        Enemy {
            id: "MelvorBase:StatusDummy".to_string(),
            display_name: "Status Dummy".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([
                ("MelvorBase:Attack".to_string(), 20),
                ("MelvorBase:Strength".to_string(), 10),
                ("MelvorBase:Defence".to_string(), 10),
                ("MelvorBase:Hitpoints".to_string(), 120),
            ]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 1800.0)]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 20.0)]),
                protection_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 20.0)]),
            },
            damage_type: Some("MelvorBase:Normal".to_string()),
            element: Some("MelvorBase:Neutral".to_string()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".to_string(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: Vec::new(),
            passives: vec!["MelvorBase:TestStatusPassive".to_string()],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );

    let profile = combat_profile(30);
    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    loadout.attack_stance = Some("MelvorBase:Stab".to_string());
    loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(1337);
    let outcome = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:StatusDummy".to_string()),
        CombatStopCondition::Kills(5),
        None,
        &mut rng,
    );

    assert_eq!(outcome.kills, 5);
    assert_eq!(outcome.deaths, 0);
    // Every single effect family must have applied & fired during the 5 fights!
    for eff_id in [
        "MelvorBase:TestStun",
        "MelvorBase:StunImmunity",
        "MelvorBase:TestBurn",
        "MelvorBase:TestBleed",
        "MelvorBase:TestExplosive",
        "MelvorBase:TestRegen",
        "MelvorBase:TestCharge",
        "MelvorBase:TestBarrier",
        "MelvorBase:TestFrenzy",
    ] {
        assert!(
            outcome.effects_applied.get(eff_id).copied().unwrap_or(0) > 0,
            "expected effect {eff_id} to apply, got map: {:?}",
            outcome.effects_applied
        );
    }
    assert!(
        outcome.total_effect_healing > 0,
        "expected EndOfTurnHealingEffect to heal player"
    );
    // Because Stun skipped enemy turns, enemy attacks performed must be noticeably fewer than
    // player attacks performed despite enemy having a faster AttackInterval (1800ms vs 2000ms)!
    assert!(
        outcome.enemy_attacks_performed < outcome.player_attacks_performed,
        "expected Stun to skip enemy attacks (enemy={} vs player={})",
        outcome.enemy_attacks_performed,
        outcome.player_attacks_performed
    );
}

// ==================== Test 3: Auto-Eat, Death Risk & Finite Food Depletion (Review Focus #3) ====================

fn bruiser_catalog() -> GameCatalog {
    let mut catalog = base_combat_catalog();

    // (a) Safe Monster: deals consistent ~30-50 damage vs player with 400 MaxHP (threshold 100 HP)
    catalog.enemies.insert(
        "MelvorBase:SafeBruiser".to_string(),
        Enemy {
            id: "MelvorBase:SafeBruiser".to_string(),
            display_name: "Safe Bruiser".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([
                ("MelvorBase:Attack".to_string(), 60),
                ("MelvorBase:Strength".to_string(), 30),
                ("MelvorBase:Defence".to_string(), 15),
                ("MelvorBase:Hitpoints".to_string(), 80),
            ]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([
                    ("MelvorBase:AttackInterval".to_string(), 1500.0),
                    ("MelvorBase:StabAttackBonus".to_string(), 100.0),
                    ("MelvorBase:MeleeStrengthBonus".to_string(), 10.0),
                ]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
                protection_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 20.0)]),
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

    catalog
}

#[test]
fn food_earned_on_a_kill_supplies_later_fights_only() {
    const FOOD: &str = "MelvorBase:TestFood";
    const ENEMY: &str = "MelvorBase:SafeBruiser";
    let mut catalog = bruiser_catalog();
    let profile = combat_profile(40);
    let supplies = |held: u64| {
        let mut loadout = SkillLoadout::default();
        loadout
            .equipment
            .insert("MelvorBase:Weapon".into(), "MelvorBase:TestStaff".into());
        loadout.attack_stance = Some("MelvorBase:Offensive".into());
        loadout.magic_spell = Some("MelvorBase:TestAirSpell".into());
        loadout.rune_depletion_mode = DepletionMode::Infinite;
        let mut food = ConsumableSlotConfig::new(FOOD, DepletionMode::Deplete);
        food.quantity_override = Some(held);
        loadout.food = Some(food);
        loadout
    };
    let fight = |catalog: &GameCatalog, held: u64, kills| {
        simulate_combat_trial(
            catalog,
            &profile,
            &supplies(held),
            &CombatTarget::Enemy(ENEMY.into()),
            CombatStopCondition::Kills(kills),
            None,
            &mut Xoshiro256PlusPlus::seed_from_u64(101),
        )
    };
    let first = fight(&catalog, 10_000, 1);
    let full = fight(&catalog, 10_000, 20);
    assert!(first.food_consumed > 0 && full.food_consumed > first.food_consumed);
    assert_eq!(full.kills, 20);
    let held = first.food_consumed;
    assert!(fight(&catalog, held, 20).kills < 20);
    catalog
        .enemies
        .get_mut(ENEMY)
        .unwrap()
        .drops
        .fixed_items
        .push(ItemRange {
            item_id: FOOD.into(),
            min_quantity: 1000,
            max_quantity: 1000,
        });
    let prior = fight(&catalog, 0, 20);
    assert_eq!(prior.kills, 0, "a drop cannot fund the fight that earns it");
    let result = fight(&catalog, held, 20);
    assert_eq!(
        result.kills, 20,
        "empty selection must reactivate after the first kill"
    );
    assert_eq!(result.food_consumed, full.food_consumed);
    assert_eq!(result.food_from_loot[FOOD], full.food_consumed - held);
    assert_eq!(result.items_looted[FOOD], 20_000);
    assert!(result.food_exhausted, "the initial stack briefly hit zero");
    let spare = fight(&catalog, held + 1, 20);
    assert!(!spare.food_exhausted);
    assert_eq!(spare.food_consumed, result.food_consumed);
    assert_eq!(result.food_required, first.food_required);
    assert_eq!(result.required_items[FOOD], first.required_items[FOOD]);
    assert_eq!(result.elapsed_ticks, full.elapsed_ticks);

    let cache = MicroBracketCache::with_sample_count(8);
    let cached = simulate_combat_trial(
        &catalog,
        &profile,
        &supplies(10_000),
        &CombatTarget::Enemy(ENEMY.into()),
        CombatStopCondition::Kills(20),
        Some(&cache),
        &mut Xoshiro256PlusPlus::seed_from_u64(101),
    );
    assert_eq!(cached.cache_bootstrapped_encounters, 0);
    assert_eq!(cached.items_looted[FOOD], 20_000);
    assert!(cached.food_from_loot[FOOD] > 0);
    assert!(cached.food_required < cached.food_consumed);

    // This enemy normally drops 1,000 units. The waves give none, and
    // only the completion reward is available to the next clear.
    let dungeon = "test:Pantry";
    let mut rewards = DropPool::default();
    rewards.fixed_items.push(ItemRange {
        item_id: FOOD.into(),
        min_quantity: 500,
        max_quantity: 500,
    });
    catalog.dungeons.insert(
        dungeon.into(),
        Dungeon {
            id: dungeon.into(),
            display_name: "Pantry".into(),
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
            rewards,
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    let clear = |n| {
        simulate_combat_trial(
            &catalog,
            &profile,
            &supplies(10_000),
            &CombatTarget::Dungeon(dungeon.into()),
            CombatStopCondition::DungeonClears(n),
            None,
            &mut Xoshiro256PlusPlus::seed_from_u64(101),
        )
    };
    let one = clear(1);
    let three = clear(3);
    assert!(one.food_from_loot.is_empty());
    assert_eq!(three.dungeon_clears, 3);
    assert_eq!(three.items_looted[FOOD], 1_500);
    assert!(three.food_consumed > one.food_consumed);
    assert_eq!(
        three.food_from_loot[FOOD],
        three.food_consumed - one.food_consumed
    );
    assert_eq!(three.food_required, one.food_required);

    let safe = catalog.enemies.get_mut(ENEMY).unwrap();
    safe.levels = BTreeMap::from([("MelvorBase:Hitpoints".into(), 1)]);
    safe.stats.stats = BTreeMap::from([("MelvorBase:AttackInterval".into(), 300_000.)]);
    safe.drops.fixed_items[0].min_quantity = 1;
    safe.drops.fixed_items[0].max_quantity = 500;
    // The cache clamps sample count to at least 8 timing templates. Sampling
    // 64 seeds and seeing >8 distinct loot rolls proves loot is rerolled per
    // encounter rather than replayed from the cached timing templates.
    let cache = MicroBracketCache::with_sample_count(1);
    let mut draws = BTreeSet::new();
    for seed in 0..64 {
        let roll = simulate_combat_trial(
            &catalog,
            &profile,
            &supplies(10_000),
            &CombatTarget::Enemy(ENEMY.into()),
            CombatStopCondition::Kills(1),
            Some(&cache),
            &mut Xoshiro256PlusPlus::seed_from_u64(seed),
        );
        assert_eq!(roll.cache_bootstrapped_encounters, 1);
        assert!(roll.food_from_loot.is_empty());
        draws.insert(roll.items_looted[FOOD]);
    }
    assert!(
        draws.len() > 8,
        "expected >8 distinct loot draws across 64 cached encounters, got {}",
        draws.len()
    );
}

#[test]
fn test_combat_tick_autoeat_and_death_risk() {
    let mut catalog = bruiser_catalog();

    // (b) Lethal One-Shot Boss: unavoidable MaxHit=200 attack vs player with 400 MaxHP (threshold 100 HP)
    catalog.attacks.insert(
        "MelvorBase:BossSlam".to_string(),
        Attack {
            id: "MelvorBase:BossSlam".to_string(),
            display_name: "Boss Slam".to_string(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 180 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    catalog.enemies.insert(
        "MelvorBase:LethalBoss".to_string(),
        Enemy {
            id: "MelvorBase:LethalBoss".to_string(),
            display_name: "Lethal Boss".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([
                ("MelvorBase:Attack".to_string(), 80),
                ("MelvorBase:Strength".to_string(), 80),
                ("MelvorBase:Defence".to_string(), 40),
                ("MelvorBase:Hitpoints".to_string(), 200),
            ]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 1200.0)]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 500.0)]),
                protection_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 50.0)]),
            },
            damage_type: Some("MelvorBase:Normal".to_string()),
            element: Some("MelvorBase:Neutral".to_string()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".to_string(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "MelvorBase:BossSlam".to_string(),
                chance: 1.0,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );

    let mut profile = combat_profile(40);
    profile
        .owned_pool
        .set_currency("MelvorBase:PrayerPoints", 1_000_000);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:AirRune", 1_000_000);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:TestArrow", 1_000_000);

    // Part (a1): Safe monster with Magic + Prayers (verifies auto-eat, food, prayer points, runes)
    let mut magic_loadout = SkillLoadout::default();
    magic_loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestStaff".to_string(),
    );
    magic_loadout.attack_stance = Some("MelvorBase:Offensive".to_string());
    magic_loadout.magic_spell = Some("MelvorBase:TestAirSpell".to_string());
    magic_loadout.prayers.insert(
        "MelvorBase:CombatSlot1".to_string(),
        "MelvorBase:TestOffPrayer".to_string(),
    );
    magic_loadout.prayers.insert(
        "MelvorBase:CombatSlot2".to_string(),
        "MelvorBase:TestDefPrayer".to_string(),
    );
    magic_loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));
    magic_loadout.rune_depletion_mode = DepletionMode::Infinite;
    magic_loadout.prayer_depletion_mode = DepletionMode::Infinite;

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(101);
    let safe_magic = simulate_combat_trial(
        &catalog,
        &profile,
        &magic_loadout,
        &CombatTarget::Enemy("MelvorBase:SafeBruiser".to_string()),
        CombatStopCondition::DurationHours(0.5),
        None,
        &mut rng,
    );
    assert_eq!(safe_magic.deaths, 0);
    assert_eq!(safe_magic.death_probability, 0.0);
    assert!(!safe_magic.lethal_oneshot_warning);
    assert!(safe_magic.auto_eat_triggers_per_hr > 0.0);
    assert!(safe_magic.food_per_hr > 0.0);
    assert!(safe_magic.prayer_points_per_hr > 0.0);
    assert!(safe_magic.total_runes_per_hr > 0.0);
    assert_eq!(
        safe_magic
            .runes_consumed
            .get("MelvorBase:AirRune")
            .copied()
            .unwrap_or(0),
        safe_magic.player_attacks_performed * 2
    );
    // Prayer points = 4 per player attack turn + 3 per enemy attack turn
    assert_eq!(
        safe_magic.prayer_points_consumed,
        safe_magic.player_attacks_performed * 4 + safe_magic.enemy_attacks_performed * 3
    );

    // Part (a2): Safe monster with Ranged + Ammo (verifies ammo_per_hr)
    let mut ranged_loadout = SkillLoadout::default();
    ranged_loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestBow".to_string(),
    );
    ranged_loadout.equipment.insert(
        "MelvorBase:Ammo".to_string(),
        "MelvorBase:TestArrow".to_string(),
    );
    ranged_loadout.attack_stance = Some("MelvorBase:Accurate".to_string());
    ranged_loadout.ammo = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestArrow",
        DepletionMode::Infinite,
    ));
    ranged_loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));

    let mut rng_r = Xoshiro256PlusPlus::seed_from_u64(202);
    let safe_ranged = simulate_combat_trial(
        &catalog,
        &profile,
        &ranged_loadout,
        &CombatTarget::Enemy("MelvorBase:SafeBruiser".to_string()),
        CombatStopCondition::DurationHours(0.25),
        None,
        &mut rng_r,
    );
    assert_eq!(safe_ranged.death_probability, 0.0);
    assert!(!safe_ranged.lethal_oneshot_warning);
    assert!(safe_ranged.ammo_per_hr > 0.0);
    assert_eq!(
        safe_ranged.ammo_consumed,
        safe_ranged.player_attacks_performed
    );

    // Part (b): Lethal Boss (180 fixed damage >= Auto-Eat threshold 100 HP)
    let mut rng_boss = Xoshiro256PlusPlus::seed_from_u64(303);
    let boss_out = simulate_combat_trial(
        &catalog,
        &profile,
        &magic_loadout,
        &CombatTarget::Enemy("MelvorBase:LethalBoss".to_string()),
        CombatStopCondition::Kills(20),
        None,
        &mut rng_boss,
    );
    assert!(
        boss_out.lethal_oneshot_warning,
        "expected lethal_oneshot_warning == true for boss with 180 damage vs 100 HP threshold"
    );
    assert!(
        boss_out.death_probability > 0.0 && boss_out.deaths >= 1,
        "expected empirical death_probability > 0.0, got deaths={}, p={}",
        boss_out.deaths,
        boss_out.death_probability
    );
    assert_eq!(boss_out.stop_reason, CombatStopReason::PlayerDied);

    // Part (c): Finite food running out mid-run triggers death on subsequent hits
    let mut low_food_profile = profile.clone();
    low_food_profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:TestFood", 4);
    let mut finite_loadout = magic_loadout.clone();
    finite_loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Deplete,
    ));

    let mut rng_deplete = Xoshiro256PlusPlus::seed_from_u64(404);
    let deplete_out = simulate_combat_trial(
        &catalog,
        &low_food_profile,
        &finite_loadout,
        &CombatTarget::Enemy("MelvorBase:SafeBruiser".to_string()),
        CombatStopCondition::DurationHours(2.0),
        None,
        &mut rng_deplete,
    );
    assert!(
        deplete_out.food_exhausted,
        "expected food_exhausted == true"
    );
    assert_eq!(
        deplete_out.food_consumed, 4,
        "must consume all 4 starting food before dying"
    );
    assert_eq!(deplete_out.deaths, 1);
    assert!(deplete_out.food_exhaustion_deaths >= 1);
    assert!(deplete_out.death_probability > 0.0);
    assert_eq!(deplete_out.stop_reason, CombatStopReason::PlayerDied);
}

// ==================== Test 4: Dungeon Wave Progression, Darkness, Passives & Chests ====================

#[test]
fn test_dungeon_wave_progression_and_chest_drops() {
    let mut catalog = base_combat_catalog();

    // Synthetic dungeon verifying sequential waves, Darkness, Passives, EnemiesDropLoot == false,
    // SpawnInterval respawn delays, and completion chest rolls!
    catalog.items.insert(
        "MelvorBase:EnemyTrashDrop".to_string(),
        simple_item("MelvorBase:EnemyTrashDrop", "Enemy Trash Drop"),
    );
    catalog.items.insert(
        "MelvorBase:DungeonChest".to_string(),
        simple_item("MelvorBase:DungeonChest", "Dungeon Chest"),
    );
    catalog.combat_passives.insert(
        "MelvorBase:DungeonChill".to_string(),
        CombatPassive {
            id: "MelvorBase:DungeonChill".to_string(),
            display_name: "Dungeon Chill".to_string(),
            modifiers: ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:Character",
                    "FlatAttackInterval",
                    200.0,
                    char_ctx("Player"),
                )],
                combat_effect: Vec::new(),
            },
        },
    );

    let make_enemy = |id: &str, hp_lvl: u32| Enemy {
        id: id.to_string(),
        display_name: id.to_string(),
        icon: String::new(),
        levels: BTreeMap::from([
            ("MelvorBase:Attack".to_string(), 10),
            ("MelvorBase:Strength".to_string(), 10),
            ("MelvorBase:Defence".to_string(), 5),
            ("MelvorBase:Hitpoints".to_string(), hp_lvl),
        ]),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 3000.0)]),
            power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 10.0)]),
            protection_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 10.0)]),
        },
        damage_type: Some("MelvorBase:Normal".to_string()),
        element: Some("MelvorBase:Neutral".to_string()),
        stances: vec![EnemyStanceWeight {
            stance_id: "MelvorBase:Stab".to_string(),
            weight: 1.0,
        }],
        drops: DropPool {
            fixed_items: vec![ItemRange {
                item_id: "MelvorBase:EnemyTrashDrop".to_string(),
                min_quantity: 1,
                max_quantity: 1,
            }],
            item_tables: Vec::new(),
            fixed_currencies: Vec::new(),
        },
        attacks: Vec::new(),
        passives: Vec::new(),
        requirements: Vec::new(),
        display_requirements: Vec::new(),
        ignore_completion: false,
    };

    catalog.enemies.insert(
        "MelvorBase:Wave1Mob".to_string(),
        make_enemy("MelvorBase:Wave1Mob", 15),
    );
    catalog.enemies.insert(
        "MelvorBase:Wave2Boss".to_string(),
        make_enemy("MelvorBase:Wave2Boss", 30),
    );

    catalog.dungeons.insert(
        "MelvorBase:ShadowCrypt".to_string(),
        Dungeon {
            id: "MelvorBase:ShadowCrypt".to_string(),
            display_name: "Shadow Crypt".to_string(),
            icon: String::new(),
            category: "MelvorBase:Dungeons".to_string(),
            difficulty: None,
            darkness: 10, // 50% accuracy & evasion penalty without light!
            waves: vec![
                DungeonWave {
                    enemies: vec![DungeonWaveEnemy {
                        enemy_id: "MelvorBase:Wave1Mob".to_string(),
                        weight: 1.0,
                    }],
                    count: 2,
                },
                DungeonWave {
                    enemies: vec![DungeonWaveEnemy {
                        enemy_id: "MelvorBase:Wave2Boss".to_string(),
                        weight: 1.0,
                    }],
                    count: 1,
                },
            ],
            rewards: DropPool {
                fixed_items: vec![ItemRange {
                    item_id: "MelvorBase:DungeonChest".to_string(),
                    min_quantity: 1,
                    max_quantity: 1,
                }],
                item_tables: Vec::new(),
                fixed_currencies: vec![CurrencyRange {
                    currency_id: "MelvorBase:GoldPieces".to_string(),
                    min_quantity: 500,
                    max_quantity: 500,
                }],
            },
            passives: vec!["MelvorBase:DungeonChill".to_string()],
            effect: Some(CombatAreaEffect {
                magnitude: 1,
                modifiers: ModifierBundle {
                    global: Vec::new(),
                    component: vec![comp_mod(
                        "MelvorBase:Character",
                        "PercentDamageTaken",
                        0.05,
                        char_ctx("Player"),
                    )],
                    combat_effect: Vec::new(),
                },
            }),
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let profile = combat_profile(50);
    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    loadout.attack_stance = Some("MelvorBase:Stab".to_string());
    loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(505);
    let out = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Dungeon("MelvorBase:ShadowCrypt".to_string()),
        CombatStopCondition::DungeonClears(3),
        None,
        &mut rng,
    );

    assert_eq!(out.stop_reason, CombatStopReason::DungeonClearsReached);
    assert_eq!(out.dungeon_clears, 3);
    // 3 clears × (2 wave-1 mobs + 1 wave-2 boss) = 9 kills
    assert_eq!(out.kills, 9);
    assert_eq!(out.dungeon_enemy_kills["MelvorBase:Wave1Mob"], 6);
    assert_eq!(out.dungeon_enemy_kills["MelvorBase:Wave2Boss"], 3);
    // Dungeon enemies do NOT drop individual loot (`Dungeon.EnemiesDropLoot == false`)
    assert_eq!(
        out.items_looted
            .get("MelvorBase:EnemyTrashDrop")
            .copied()
            .unwrap_or(0),
        0
    );
    // Completion chests & currency awarded exactly once per clear
    assert_eq!(
        out.items_looted
            .get("MelvorBase:DungeonChest")
            .copied()
            .unwrap_or(0),
        3
    );
    assert_eq!(
        out.currency_looted
            .get("MelvorBase:GoldPieces")
            .copied()
            .unwrap_or(0),
        1500
    );
    // Verify Darkness=10 and DungeonChill passive (+200ms AttackInterval -> 2200ms) applied in summary
    let summary = out.encounter_summary.expect("dungeon encounter summary");
    assert_eq!(summary.player_snapshot.darkness_penalty, 10);
    assert!(approx_eq(
        summary.player_snapshot.attack_interval_ms,
        2200.0,
        1e-9
    ));
    // Must include 9 spawns × 3.0s = at least 27 seconds elapsed
    assert!(out.elapsed_hours >= 27.0 / 3600.0);

    // Also run a real Dungeon from live `MelvorBase.json` if Steam install is present
    if let Some(live) = real_catalog() {
        let mut live_profile = PlayerProfile::default();
        for sid in live.skills.keys() {
            live_profile.set_skill_level(sid, 80);
        }
        let best_food = live
            .items
            .values()
            .filter_map(|i| {
                i.capabilities
                    .food
                    .as_ref()
                    .filter(|f| f.base_healing > 0)
                    .map(|f| (f.base_healing, i.id.clone()))
            })
            .max_by_key(|(h, _)| *h)
            .map(|(_, id)| id);
        let mut live_loadout = SkillLoadout::default();
        if let Some(fid) = best_food {
            live_loadout.food = Some(ConsumableSlotConfig::new(fid, DepletionMode::Infinite));
        }
        // Pick HobgolbinCamp (5 enemies across 4 waves, fixed chest reward)
        let dungeon = live
            .dungeons
            .get("MelvorBase:HobgolbinCamp")
            .expect("HobgolbinCamp in live catalog");
        let expected_enemies_per_clear: u64 =
            dungeon.waves.iter().map(|w| u64::from(w.count)).sum();
        let mut rng_live = Xoshiro256PlusPlus::seed_from_u64(707);
        let live_out = simulate_combat_trial(
            live,
            &live_profile,
            &live_loadout,
            &CombatTarget::Dungeon("MelvorBase:HobgolbinCamp".to_string()),
            CombatStopCondition::DungeonClears(2),
            None,
            &mut rng_live,
        );
        assert_eq!(live_out.dungeon_clears, 2);
        assert_eq!(live_out.kills, 2 * expected_enemies_per_clear);
        assert!(
            !live_out.items_looted.is_empty(),
            "expected HobgolbinCamp chest drops"
        );

        // Verify MurkwoodLair Darkness=50 penalty is reflected (without light, clamp(50,0,20) -> 0% multiplier -> Accuracy=1!)
        if live.dungeons.contains_key("MelvorBase:MurkwoodLair") {
            let mut rng_mw = Xoshiro256PlusPlus::seed_from_u64(708);
            let mw_out = simulate_combat_trial(
                live,
                &live_profile,
                &live_loadout,
                &CombatTarget::Dungeon("MelvorBase:MurkwoodLair".to_string()),
                CombatStopCondition::DurationHours(0.05),
                None,
                &mut rng_mw,
            );
            let mw_snap = &mw_out.encounter_summary.as_ref().unwrap().player_snapshot;
            assert_eq!(mw_snap.darkness_penalty, 50);
            assert_eq!(mw_snap.accuracy_rating, 1);
            assert!(
                !mw_snap.evasion_ratings.is_empty()
                    && mw_snap.evasion_ratings.values().all(|&e| e == 1),
                "expected all evasion ratings clamped to 1 under Darkness=50, got {:?}",
                mw_snap.evasion_ratings
            );
        }
    }
}

// ==================== Test 5: Slayer Master Task Loop, Blocks, Skips, Extensions & Coins ====================

fn slayer_task_catalog() -> GameCatalog {
    let mut catalog = base_combat_catalog();

    // Create 4 enemies in 1 Slayer Area:
    // - EnemyBlocked (blocked in slot 1 -> MUST NEVER ROLL)
    // - EnemySkipped (in skipped_enemies -> triggers reroll cost deduction, never fought)
    // - EnemyExtended (in extended_enemies -> extends by +BaseTaskLength, deducts ExtensionCost)
    // - EnemyNormal (uses per-monster Ranged loadout override!)
    let make_slayer_mob = |id: &str, hp_lvl: u32| Enemy {
        id: id.to_string(),
        display_name: id.to_string(),
        icon: String::new(),
        levels: BTreeMap::from([
            ("MelvorBase:Attack".to_string(), 10),
            ("MelvorBase:Strength".to_string(), 10),
            ("MelvorBase:Defence".to_string(), 5),
            ("MelvorBase:Hitpoints".to_string(), hp_lvl),
        ]),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 3000.0)]),
            power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 10.0)]),
            protection_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 10.0)]),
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
    };

    for (id, hp) in [
        ("MelvorBase:EnemyBlocked", 20),
        ("MelvorBase:EnemySkipped", 20),
        ("MelvorBase:EnemyExtended", 20),
        ("MelvorBase:EnemyNormal", 20),
    ] {
        catalog
            .enemies
            .insert(id.to_string(), make_slayer_mob(id, hp));
    }

    catalog.combat_areas.insert(
        "MelvorBase:SlayerCave".to_string(),
        CombatArea {
            id: "MelvorBase:SlayerCave".to_string(),
            display_name: "Slayer Cave".to_string(),
            icon: String::new(),
            category: "MelvorBase:CombatAreas".to_string(),
            difficulty: None,
            darkness: 0,
            enemies: vec![
                "MelvorBase:EnemyBlocked".to_string(),
                "MelvorBase:EnemySkipped".to_string(),
                "MelvorBase:EnemyExtended".to_string(),
                "MelvorBase:EnemyNormal".to_string(),
            ],
            passives: Vec::new(),
            effect: None,
            rewards: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    catalog.slayer_masters.insert(
        "MelvorBase:TestMaster".to_string(),
        SlayerMaster {
            id: "MelvorBase:TestMaster".to_string(),
            display_name: "Test Master".to_string(),
            icon: String::new(),
            areas: vec!["MelvorBase:SlayerCave".to_string()],
            unlock_requirements: Vec::new(),
            base_task_length: 10,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".to_string(),
                quantity: 200,
            },
            block_slots: vec![SlayerBlockSlot {
                id: "MelvorBase:Block1".to_string(),
                unlock_requirements: Vec::new(),
            }],
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".to_string(),
                quantity: 1000,
            },
            reward_currency: "MelvorBase:SlayerCoins".to_string(),
        },
    );

    catalog
}

#[test]
fn combat_guild_records_the_fatal_slayer_enemy_and_stops_on_invalid_or_empty_goals() {
    let mut catalog = slayer_task_catalog();
    let profile = combat_profile(1);
    let setup = SkillLoadout::default();
    let cfg = CombatSimConfig {
        mastery_skill_id: Some("MelvorBase:Slayer".into()),
        stop_on_death: true,
        ..Default::default()
    };
    for enemy in catalog.enemies.values_mut() {
        for stat in [
            "MelvorBase:Attack",
            "MelvorBase:Strength",
            "MelvorBase:Hitpoints",
        ] {
            enemy.levels.insert(stat.into(), 99);
        }
        enemy
            .stats
            .stats
            .insert("MelvorBase:MeleeStrengthBonus".into(), 400.);
    }
    let master = CombatTarget::SlayerMaster("MelvorBase:TestMaster".into());
    let run = |target, stop| {
        simulate_combat_trial_with_config(
            &catalog,
            &profile,
            &setup,
            target,
            stop,
            None,
            &cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(47),
        )
    };
    let out = run(&master, CombatStopCondition::DurationHours(1.));
    assert_eq!(out.stop_reason, CombatStopReason::PlayerDied);
    let summary = out.encounter_summary.as_ref().unwrap();
    assert!(summary.target_id.starts_with("MelvorBase:Enemy"));
    assert!(summary.lethal_oneshot_warning);
    let enemy = CombatTarget::Enemy(summary.target_id.clone());
    for target in [&master, &enemy] {
        for (goals, reason) in [
            (vec![], CombatStopReason::MasteryReached),
            (
                vec![("unknown".into(), 0)],
                CombatStopReason::MasteryReached,
            ),
            (vec![("unknown".into(), 1)], CombatStopReason::InvalidTarget),
        ] {
            let out = run(target, CombatStopCondition::MasteryTasks(goals));
            assert_eq!(out.stop_reason, reason);
            assert_eq!(out.encounters_attempted, 0);
            assert_eq!(out.elapsed_ticks, 0);
        }
    }
}

#[test]
fn test_slayer_master_task_loop_blocks_skips_and_coins() {
    let catalog = slayer_task_catalog();
    let mut profile = combat_profile(50);
    profile.set_skill_level("MelvorBase:Slayer", 10);
    // Start with plenty of Slayer Coins for rerolls/extensions
    profile
        .owned_pool
        .set_currency("MelvorBase:SlayerCoins", 50_000);

    // Default combat loadout: Sword
    let mut default_loadout = SkillLoadout::default();
    default_loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    default_loadout.attack_stance = Some("MelvorBase:Stab".to_string());
    default_loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), default_loadout);

    // Per-monster override for EnemyNormal: Bow + Arrows!
    let mut ranged_override = SkillLoadout::default();
    ranged_override.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestBow".to_string(),
    );
    ranged_override.equipment.insert(
        "MelvorBase:Ammo".to_string(),
        "MelvorBase:TestArrow".to_string(),
    );
    ranged_override.attack_stance = Some("MelvorBase:Accurate".to_string());
    ranged_override.ammo = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestArrow",
        DepletionMode::Infinite,
    ));
    ranged_override.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));

    let mut master_cfg = SlayerMasterConfig::default();
    master_cfg
        .blocked_enemies
        .insert("MelvorBase:EnemyBlocked".to_string());
    master_cfg
        .skipped_enemies
        .insert("MelvorBase:EnemySkipped".to_string());
    master_cfg
        .extended_enemies
        .insert("MelvorBase:EnemyExtended".to_string());

    let mut prefs = SlayerPreferences::default();
    prefs
        .masters
        .insert("MelvorBase:TestMaster".to_string(), master_cfg);
    prefs
        .enemy_loadouts
        .insert("MelvorBase:EnemyNormal".to_string(), ranged_override);
    profile.slayer_preferences = prefs;

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(606);
    let outcome = simulate_slayer_master_trial(
        &catalog,
        &profile,
        "MelvorBase:TestMaster",
        SlayerStopCondition::Tasks(12),
        None,
        &mut rng,
    );

    assert_eq!(outcome.stop_reason, CombatStopReason::TasksReached);
    assert_eq!(outcome.tasks_completed, 12);
    // Blocked enemy must NEVER appear in pool or breakdown!
    assert!(
        !outcome
            .available_pool
            .contains(&"MelvorBase:EnemyBlocked".to_string())
    );
    assert!(!outcome.per_enemy.contains_key("MelvorBase:EnemyBlocked"));
    // Skipped enemy must have incurred reroll costs and 0 kills!
    assert!(
        outcome.tasks_skipped > 0,
        "expected at least 1 skip over 12 tasks"
    );
    assert_eq!(
        outcome.slayer_coins_spent_rerolls,
        outcome.tasks_skipped * 200
    );
    assert_eq!(
        outcome
            .per_enemy
            .get("MelvorBase:EnemySkipped")
            .map_or(0, |b| b.kills),
        0
    );
    // Extended enemy must have incurred extension cost (200/2 = 100 each)
    assert!(outcome.tasks_extended > 0);
    assert_eq!(
        outcome.slayer_coins_spent_extensions,
        outcome.tasks_extended * 100
    );
    // Verify per-monster loadout override worked: Ranged ammo & Ranged XP accrued from EnemyNormal!
    assert!(
        outcome.ammo_consumed > 0,
        "expected EnemyNormal ranged override to consume arrows"
    );
    assert!(
        outcome
            .xp_gained
            .get("MelvorBase:Ranged")
            .copied()
            .unwrap_or(0.0)
            > 0.0,
        "expected Ranged XP from EnemyNormal loadout override"
    );
    assert!(
        outcome
            .xp_gained
            .get("MelvorBase:Attack")
            .copied()
            .unwrap_or(0.0)
            > 0.0,
        "expected Attack XP from EnemyExtended fallback Melee loadout"
    );

    // Exact Slayer XP & Slayer Coins math:
    // Every enemy has BaseMaxHP = 20 * 10 = 200:
    //   SlayerBaseXp = 200 / 8 + 4 = 29.0 per kill
    //   SlayerCoins = floor(0.1 * 200^1.15) = floor(0.1 * 442.847...) = 44 per kill
    let expected_coins_per_kill = (0.1 * 200.0_f64.powf(1.15)) as u64;
    assert_eq!(expected_coins_per_kill, 44);
    assert!(approx_eq(
        outcome.slayer_xp_gained,
        (outcome.total_kills as f64) * 29.0,
        1e-6
    ));
    assert_eq!(
        outcome.slayer_coins_gross,
        outcome.total_kills * expected_coins_per_kill
    );
    assert_eq!(
        outcome.slayer_coins_net,
        outcome.slayer_coins_gross as i64
            - outcome.slayer_coins_spent_rerolls as i64
            - outcome.slayer_coins_spent_extensions as i64
    );
    assert_eq!(
        outcome.final_slayer_coins,
        50_000 + outcome.slayer_coins_net
    );
    assert!(outcome.slayer_xp_per_hr > 0.0);
    // Task lengths must exceed 10 * 12 = 120 (BaseTaskLength=10, SlayerLevel>=10 -> max >= 40, plus extensions)
    assert!(outcome.total_kills >= 12 * 10);
}

// ==================== Test 6: MicroBracketCache Distribution Accuracy & >= 5x Speedup ====================

#[test]
fn test_micro_bracket_cache_matches_direct_tick_distribution() {
    let mut catalog = base_combat_catalog();

    // Non-trivial enemy with moderate HP, multi-hit attack, and Burn DoT so each kill takes
    // many 60Hz ticks (~200-400 ticks) and triggers Auto-Eat regularly across sequential kills.
    catalog.damage_over_time_effects.insert(
        "MelvorBase:CacheBurn".to_string(),
        CombatEffectDef {
            id: "MelvorBase:CacheBurn".to_string(),
            display_name: "Cache Burn".to_string(),
            icon: String::new(),
            is_positive: false,
            modifiers: mi2_data::Shared::new(Vec::new()),
            default_turns: None,
            default_attacks: None,
            removal_effect: None,
            proc_interval: Some(400.0),
            proc_count: Some(5),
            damage_per_proc: Some(json!({
                "Character": "Source",
                "Formula": { "Type": "MelvorBase:MaxHit", "Data": { "Percent": 0.15 } }
            })),
            percent_damage_dealt_per_proc: None,
            damage_per_turn: None,
            healing_per_turn: None,
            max_stacks: Some(1),
            default_stacks_to_add: Some(1),
            stacks_required: None,
            remove_on_miss: None,
            should_interrupt_turn: Some(false),
            default_min_stacks: None,
            default_max_stacks: None,
        },
    );
    catalog.attacks.insert(
        "MelvorBase:FlameSlash".to_string(),
        Attack {
            id: "MelvorBase:FlameSlash".to_string(),
            display_name: "Flame Slash".to_string(),
            damage_type: None,
            hits: vec![json!({
                "Count": 2,
                "Interval": 250,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:NormalDamage", "Data": { "Percent": 0.65 } }
                }]
            })],
            is_avoidable: true,
            pre_hit_effects: Vec::new(),
            on_hit_effects: vec![json!({
                "Effect": {
                    "Type": "MelvorBase:DamageOverTime",
                    "Data": { "Effect": "MelvorBase:CacheBurn", "Configuration": { "StacksToAdd": 1 } }
                },
                "Chance": 0.30,
                "AppliesTo": "Target"
            })],
        },
    );
    catalog.enemies.insert(
        "MelvorBase:FlameKnight".to_string(),
        Enemy {
            id: "MelvorBase:FlameKnight".to_string(),
            display_name: "Flame Knight".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([
                ("MelvorBase:Attack".to_string(), 55),
                ("MelvorBase:Strength".to_string(), 40),
                ("MelvorBase:Defence".to_string(), 45),
                ("MelvorBase:Hitpoints".to_string(), 90),
            ]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([
                    ("MelvorBase:AttackInterval".to_string(), 1800.0),
                    ("MelvorBase:StabAttackBonus".to_string(), 40.0),
                    ("MelvorBase:StabDefenceBonus".to_string(), 30.0),
                    ("MelvorBase:MeleeStrengthBonus".to_string(), 20.0),
                    ("MelvorBase:Armour".to_string(), 4.0),
                ]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
                protection_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 80.0)]),
            },
            damage_type: Some("MelvorBase:Normal".to_string()),
            element: Some("MelvorBase:Fire".to_string()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".to_string(),
                weight: 1.0,
            }],
            drops: DropPool {
                fixed_items: vec![ItemRange {
                    item_id: "MelvorBase:AirRune".to_string(),
                    min_quantity: 2,
                    max_quantity: 5,
                }],
                item_tables: vec![DropTable {
                    chance: 0.5,
                    table: vec![WeightedItemDrop {
                        item_id: "MelvorBase:FireRune".to_string(),
                        min_quantity: 1,
                        max_quantity: 3,
                        weight: 1.0,
                    }],
                }],
                fixed_currencies: vec![CurrencyRange {
                    currency_id: "MelvorBase:GoldPieces".to_string(),
                    min_quantity: 50,
                    max_quantity: 100,
                }],
            },
            attacks: vec![AttackChance {
                attack_id: "MelvorBase:FlameSlash".to_string(),
                chance: 0.40,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );

    let profile = combat_profile(50);
    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    loadout.attack_stance = Some("MelvorBase:Stab".to_string());
    loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));

    // Use FrozenSnapshot so both 1,000-kill runs stay on the exact same stationary bracket!
    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..CombatSimConfig::default()
    };

    let target = CombatTarget::Enemy("MelvorBase:FlameKnight".to_string());
    let run_burning_enemy = |cache| {
        simulate_combat_trial_with_config(
            &catalog,
            &profile,
            &loadout,
            &target,
            CombatStopCondition::Kills(100),
            cache,
            &cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(8080),
        )
    };
    let uncached = run_burning_enemy(None);
    let cache = MicroBracketCache::with_sample_count(128);
    let bypassed = run_burning_enemy(Some(&cache));
    assert!(uncached.food_consumed > 0);
    assert!(!bypassed.used_cache);
    assert_eq!(
        serde_json::to_value(bypassed).unwrap(),
        serde_json::to_value(uncached).unwrap(),
    );

    // Keep the lengthy fight and stochastic loot, with no player damage before the kill.
    let enemy = catalog.enemies.get_mut("MelvorBase:FlameKnight").unwrap();
    enemy.attacks.clear();
    enemy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 300_000.0);

    // 1. Direct literal 1,000 kills (no cache)
    let t0 = Instant::now();
    let mut rng_direct = Xoshiro256PlusPlus::seed_from_u64(8080);
    let direct = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:FlameKnight".to_string()),
        CombatStopCondition::Kills(1000),
        None,
        &cfg,
        &mut rng_direct,
    );
    let direct_elapsed = t0.elapsed();

    // 2. Warm up MicroBracketCache (128 literal samples) then bootstrap 1,000 kills
    let clock = "MelvorBase:CookingTotalTimeSpent";
    catalog.skills.insert(
        "MelvorBase:Cooking".into(),
        mi2_data::Skill {
            id: "MelvorBase:Cooking".into(),
            display_name: "Cooking".into(),
            icon: String::new(),
            is_combat: false,
            category: None,
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ItemStatistic {
                    statistic_id: "Found".into(),
                    item_id: "permit".into(),
                    value: 2.,
                },
            }],
        },
    );
    catalog.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(&catalog);
    let cache = MicroBracketCache::with_sample_count(128);
    let mut rng_warm = Xoshiro256PlusPlus::seed_from_u64(9090);
    let _warm = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:FlameKnight".to_string()),
        CombatStopCondition::Kills(1),
        Some(&cache),
        &cfg,
        &mut rng_warm,
    );

    let t1 = Instant::now();
    let mut rng_cached = Xoshiro256PlusPlus::seed_from_u64(9191);
    let cached = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:FlameKnight".to_string()),
        CombatStopCondition::Kills(1000),
        Some(&cache),
        &cfg,
        &mut rng_cached,
    );
    let cached_elapsed = t1.elapsed();

    assert_eq!(direct.kills, 1000);
    assert_eq!(cached.kills, 1000);
    assert!(cached.used_cache);
    assert_eq!(cached.cache_bootstrapped_encounters, 1000);

    // A reimport can advance an unrelated action clock and loot counters.
    // It must preserve both the warm entry and the draws after a cold start.
    let replay = |p: &PlayerProfile, c: &MicroBracketCache| {
        simulate_combat_trial_with_config(
            &catalog,
            p,
            &loadout,
            &target,
            CombatStopCondition::Kills(1000),
            Some(c),
            &cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(9191),
        )
    };
    let mut next = profile.clone();
    next.simple_statistics.insert(clock.into(), 600_000.);
    let warm = replay(&next, &cache);
    assert_eq!(
        warm.elapsed_ticks, cached.elapsed_ticks,
        "non-gameplay timer changed samples"
    );
    next.item_statistics
        .entry("Found".into())
        .or_default()
        .insert("feather".into(), 3.);
    let fresh = MicroBracketCache::with_sample_count(128);
    for c in [&cache, &fresh] {
        let result = replay(&next, c);
        assert_eq!(result.elapsed_ticks, cached.elapsed_ticks);
        assert_eq!(
            serde_json::to_value(result).unwrap(),
            serde_json::to_value(&cached).unwrap()
        );
        assert_eq!(c.len(), 1);
    }
    next.item_statistics
        .get_mut("Found")
        .unwrap()
        .insert("permit".into(), 2.);
    replay(&next, &cache);
    assert_eq!(cache.len(), 2, "unlock statistic must stay in the key");

    let kph_rel_err = (cached.kills_per_hr - direct.kills_per_hr).abs() / direct.kills_per_hr;
    let fph_rel_err =
        (cached.food_per_hr - direct.food_per_hr).abs() / direct.food_per_hr.max(1e-9);
    let speedup = direct_elapsed.as_secs_f64() / cached_elapsed.as_secs_f64().max(1e-9);

    eprintln!(
        "MicroBracketCache benchmark: direct={:?} (kph={:.2}, fph={:.2}) vs cached={:?} (kph={:.2}, fph={:.2}) | kph_err={:.2}%, fph_err={:.2}%, speedup={:.1}x",
        direct_elapsed,
        direct.kills_per_hr,
        direct.food_per_hr,
        cached_elapsed,
        cached.kills_per_hr,
        cached.food_per_hr,
        kph_rel_err * 100.0,
        fph_rel_err * 100.0,
        speedup
    );

    assert!(
        kph_rel_err <= 0.03,
        "kills/hr relative error {:.2}% exceeded 3% tolerance (direct={:.2}, cached={:.2})",
        kph_rel_err * 100.0,
        direct.kills_per_hr,
        cached.kills_per_hr
    );
    assert!(
        fph_rel_err <= 0.03,
        "food/hr relative error {:.2}% exceeded 3% tolerance (direct={:.2}, cached={:.2})",
        fph_rel_err * 100.0,
        direct.food_per_hr,
        cached.food_per_hr
    );
    assert!(
        speedup >= 5.0,
        "expected MicroBracketCache >= 5x speedup, got {:.2}x (direct={:?}, cached={:?})",
        speedup,
        direct_elapsed,
        cached_elapsed
    );

    // Verify thread-safe concurrent access across threads (Rayon readiness)
    let shared_cache = Arc::new(cache);
    std::thread::scope(|s| {
        let mut handles = Vec::new();
        for tid in 0..4u64 {
            let c_ref = Arc::clone(&shared_cache);
            let cat_ref = &catalog;
            let prof_ref = &profile;
            let load_ref = &loadout;
            let cfg_ref = &cfg;
            handles.push(s.spawn(move || {
                let mut r = Xoshiro256PlusPlus::seed_from_u64(10_000 + tid);
                simulate_combat_trial_with_config(
                    cat_ref,
                    prof_ref,
                    load_ref,
                    &CombatTarget::Enemy("MelvorBase:FlameKnight".to_string()),
                    CombatStopCondition::Kills(250),
                    Some(&c_ref),
                    cfg_ref,
                    &mut r,
                )
            }));
        }
        for h in handles {
            let out = h.join().expect("worker panicked");
            assert_eq!(out.kills, 250);
            assert!(out.used_cache);
        }
    });
}

// ==================== Test 7: Imbuements, Toolbelt/Equipment ConsumesOn & Dynamic Level-Ups ====================

#[test]
fn test_combat_imbuements_consumes_on_and_dynamic_level_ups() {
    let mut catalog = base_combat_catalog();

    // Imbuement adding +20 FlatMaxHit costing 3 Fire Runes per attack turn
    catalog.imbuements.insert(
        "MelvorBase:TestFireImbue".to_string(),
        Imbuement {
            id: "MelvorBase:TestFireImbue".to_string(),
            display_name: "Test Fire Imbue".to_string(),
            icon: String::new(),
            element: "MelvorBase:Fire".to_string(),
            rune_costs: vec![ItemQty {
                item_id: "MelvorBase:FireRune".to_string(),
                quantity: 3,
            }],
            unlock_requirements: Vec::new(),
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:Character",
                    "FlatMaxHit",
                    20.0,
                    char_ctx("Player"),
                )],
                combat_effect: Vec::new(),
            }),
        },
    );

    // Combat potion in toolbelt with CharacterAttacked ConsumesOn
    let mut potion = simple_item("MelvorBase:TestCombatPotion", "Test Combat Potion");
    potion.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:CombatPotionSlot".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:Character",
                "PercentAccuracyRating",
                0.20,
                char_ctx("Player"),
            )],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:CharacterAttacked".to_string(),
            data: json!({
                "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                "Chance": null
            }),
        }],
    });
    catalog.items.insert(potion.id.clone(), potion);

    // Weak enemy for fast dynamic level-ups from Level 1 -> Level 3+
    catalog.enemies.insert(
        "MelvorBase:TrainingGoblin".to_string(),
        Enemy {
            id: "MelvorBase:TrainingGoblin".to_string(),
            display_name: "Training Goblin".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([
                ("MelvorBase:Attack".to_string(), 1),
                ("MelvorBase:Strength".to_string(), 1),
                ("MelvorBase:Defence".to_string(), 1),
                ("MelvorBase:Hitpoints".to_string(), 10),
            ]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 4000.0)]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 1.0)]),
                protection_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 1.0)]),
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

    let mut profile = combat_profile(1);
    profile.set_skill_level("MelvorBase:Hitpoints", 20);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:AirRune", 500);
    // Only 9 Fire Runes -> enough for 3 imbuement turns, then imbuement drops cleanly!
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:FireRune", 9);
    // Only 4 Potion charges -> drops after 4 attacks!
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:TestCombatPotion", 4);

    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestStaff".to_string(),
    );
    loadout.attack_stance = Some("MelvorBase:Offensive".to_string());
    loadout.magic_spell = Some("MelvorBase:TestAirSpell".to_string());
    loadout.magic_imbuement = Some("MelvorBase:TestFireImbue".to_string());
    loadout.rune_depletion_mode = DepletionMode::Deplete;
    loadout.potion = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestCombatPotion",
        DepletionMode::Deplete,
    ));
    loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));

    let cache = MicroBracketCache::with_sample_count(16);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(999);
    let outcome = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:TrainingGoblin".to_string()),
        CombatStopCondition::Kills(15),
        Some(&cache),
        &mut rng,
    );

    assert_eq!(outcome.kills, 15);
    assert_eq!(
        outcome
            .runes_consumed
            .get("MelvorBase:FireRune")
            .copied()
            .unwrap_or(0),
        9,
        "imbuement must consume exactly 9 Fire Runes and then deactivate cleanly"
    );
    assert_eq!(
        outcome
            .consumables_consumed
            .get("MelvorBase:TestCombatPotion")
            .copied()
            .unwrap_or(0),
        4,
        "potion must consume exactly 4 charges on CharacterAttacked and then drop"
    );
    assert!(
        outcome
            .final_skill_levels
            .get("MelvorBase:Magic")
            .copied()
            .unwrap_or(1)
            > 1,
        "expected Magic to level up dynamically from Level 1"
    );
    assert!(
        !outcome.milestones.is_empty(),
        "expected LevelMilestones on dynamic level-ups"
    );
}

// ==================== Live MelvorBase.json Integration Helper & Test ====================

#[path = "support/real_catalog.rs"]
mod installed;
use installed::real_catalog;

#[test]
fn test_live_catalog_combat_enemy_dungeon_and_slayer_master() {
    let Some(catalog) = real_catalog() else {
        return;
    };

    // Confirm WeaponTypes promoted onto GameCatalog cleanly
    assert!(catalog.weapon_types.len() >= 20);
    assert!(catalog.weapon_types.contains_key("MelvorBase:Melee"));

    let mut profile = PlayerProfile::default();
    for sid in catalog.skills.keys() {
        profile.set_skill_level(sid, 50);
    }
    profile.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
    profile.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
    profile
        .owned_pool
        .set_currency("MelvorBase:SlayerCoins", 10_000);

    let food_id = catalog
        .items
        .values()
        .filter_map(|i| {
            i.capabilities
                .food
                .as_ref()
                .filter(|f| f.base_healing > 0)
                .map(|f| (f.base_healing, i.id.clone()))
        })
        .max_by_key(|(h, _)| *h)
        .map(|(_, id)| id)
        .expect("live food");

    let loadout = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(food_id, DepletionMode::Infinite)),
        ..SkillLoadout::default()
    };
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), loadout.clone());

    // 1. Live single enemy (Golbin)
    let mut rng1 = Xoshiro256PlusPlus::seed_from_u64(1111);
    let golbin_out = simulate_combat_trial(
        catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:Golbin".to_string()),
        CombatStopCondition::Kills(10),
        None,
        &mut rng1,
    );
    assert_eq!(golbin_out.kills, 10);
    assert_eq!(golbin_out.deaths, 0);
    assert!(golbin_out.kills_per_hr > 0.0);

    // 2. Live Slayer Master (Kuren) with 1 blocked enemy:
    // Verify locked block slot does NOT block until its unlock_requirements are satisfied!
    let mut kuren_cfg = SlayerMasterConfig::default();
    kuren_cfg
        .blocked_enemies
        .insert("MelvorBase:Golbin".to_string());
    profile
        .slayer_preferences
        .masters
        .insert("MelvorBase:Kuren".to_string(), kuren_cfg);

    let cache = MicroBracketCache::new();
    let mut rng_locked = Xoshiro256PlusPlus::seed_from_u64(2221);
    let kuren_locked = simulate_slayer_master_trial(
        catalog,
        &profile,
        "MelvorBase:Kuren",
        SlayerStopCondition::Tasks(1),
        Some(&cache),
        &mut rng_locked,
    );
    if catalog
        .slayer_masters
        .get("MelvorBase:Kuren")
        .is_some_and(|m| {
            !m.block_slots.is_empty() && !m.block_slots[0].unlock_requirements.is_empty()
        })
    {
        assert!(
            kuren_locked.blocked_enemies_effective.is_empty(),
            "locked block slot must not block enemies before unlock requirements are met"
        );
    }

    // Now unlock Kuren's first block slot by satisfying its requirements from live catalog
    if let Some(kuren) = catalog.slayer_masters.get("MelvorBase:Kuren")
        && let Some(slot0) = kuren.block_slots.first()
    {
        for req in &slot0.unlock_requirements {
            match &req.kind {
                RequirementKind::ShopPurchase {
                    purchase_id,
                    amount,
                } => {
                    profile
                        .shop_purchases
                        .insert(purchase_id.clone(), (*amount).max(1));
                }
                RequirementKind::Level { skill_id, level } => {
                    if profile.skill_level(skill_id) < *level {
                        profile.set_skill_level(skill_id, *level);
                    }
                }
                RequirementKind::QuestComplete { quest_id } => {
                    profile.completed_quests.insert(quest_id.clone());
                }
                RequirementKind::SlayerMasterStatistic {
                    statistic_id,
                    master_id,
                    value,
                } => {
                    profile
                        .slayer_master_statistics
                        .entry(statistic_id.clone())
                        .or_default()
                        .insert(master_id.clone(), *value);
                }
                _ => {}
            }
        }
    }

    let mut rng2 = Xoshiro256PlusPlus::seed_from_u64(2222);
    let kuren_out = simulate_slayer_master_trial(
        catalog,
        &profile,
        "MelvorBase:Kuren",
        SlayerStopCondition::Tasks(3),
        Some(&cache),
        &mut rng2,
    );
    assert_eq!(kuren_out.tasks_completed, 3);
    assert!(
        kuren_out
            .blocked_enemies_effective
            .contains("MelvorBase:Golbin")
    );
    assert!(!kuren_out.per_enemy.contains_key("MelvorBase:Golbin"));
    assert!(kuren_out.slayer_xp_gained > 0.0);
    assert!(kuren_out.slayer_coins_gross > 0);
    assert!(kuren_out.total_kills > 0);

    // 3. Also test CombatTarget::SlayerMaster dispatch via simulate_combat_trial (exact Kills(20))
    let mut rng3 = Xoshiro256PlusPlus::seed_from_u64(3333);
    let slayer_via_combat = simulate_combat_trial(
        catalog,
        &profile,
        &loadout,
        &CombatTarget::SlayerMaster("MelvorBase:Kuren".to_string()),
        CombatStopCondition::Kills(20),
        Some(&cache),
        &mut rng3,
    );
    assert_eq!(
        slayer_via_combat.stop_reason,
        CombatStopReason::KillsReached
    );
    assert_eq!(slayer_via_combat.kills, 20);
    assert!(
        slayer_via_combat
            .xp_gained
            .get("MelvorBase:Slayer")
            .copied()
            .unwrap_or(0.0)
            > 0.0
    );
}

// ==================== Round 1 Review Regression Tests (Findings 1–12) ====================

/// Finding #1: Defender ProtectionRating & Resistance use the ACTUAL incoming DamageType
/// (enemy default DamageType, `Attack.damage_type` override, and `CombatEffect` `damage_type`).
#[test]
fn test_damage_type_per_attack_and_effect_resistance() {
    let mut catalog = base_combat_catalog();

    // Give Player: Normal Power=100, Normal Protection=0, Fire Protection=100, Piercing Protection=0,
    // plus +0.15 FlatResistance scoped ONLY to Fire!
    let mut fire_ward_helm = simple_item("MelvorBase:FireWardHelm", "Fire Ward Helm");
    fire_ward_helm.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Helmet".to_string(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock {
            stats: BTreeMap::new(),
            power_ratings: BTreeMap::new(),
            protection_ratings: BTreeMap::from([("MelvorBase:Fire".to_string(), 100.0)]),
        },
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:Target",
                "FlatResistance",
                0.15,
                json!({
                    "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                    "DamageType": "MelvorBase:Fire"
                }),
            )],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: false,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    catalog
        .items
        .insert(fire_ward_helm.id.clone(), fire_ward_helm);

    // Fire DoT (1 proc at 500ms dealing raw 100 Fire damage -> Player Fire Res = 0.50 + 0.15 = 0.65 -> 35 dmg!)
    catalog.damage_over_time_effects.insert(
        "MelvorBase:FireTickDot".to_string(),
        CombatEffectDef {
            id: "MelvorBase:FireTickDot".to_string(),
            display_name: "Fire Tick".to_string(),
            icon: String::new(),
            is_positive: false,
            modifiers: mi2_data::Shared::new(Vec::new()),
            default_turns: None,
            default_attacks: None,
            removal_effect: None,
            proc_interval: Some(500.0),
            proc_count: Some(1),
            damage_per_proc: Some(json!({
                "Character": "Source",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 100 } }
            })),
            percent_damage_dealt_per_proc: None,
            damage_per_turn: None,
            healing_per_turn: None,
            max_stacks: Some(1),
            default_stacks_to_add: Some(1),
            stacks_required: None,
            remove_on_miss: None,
            should_interrupt_turn: None,
            default_min_stacks: None,
            default_max_stacks: None,
        },
    );

    // Special Attack with `damage_type = Some("MelvorBase:Piercing")` (raw 100 -> Player Piercing Res = 0% -> 100 dmg!)
    // + applies `FireTickDot` (Enemy default DamageType = Fire -> 65% Res -> 35 dmg!)
    catalog.attacks.insert(
        "MelvorBase:PiercingIgnite".to_string(),
        Attack {
            id: "MelvorBase:PiercingIgnite".to_string(),
            display_name: "Piercing Ignite".to_string(),
            damage_type: Some("MelvorBase:Piercing".to_string()),
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 100 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: Vec::new(),
            on_hit_effects: vec![json!({
                "Effect": {
                    "Type": "MelvorBase:DamageOverTime",
                    "Data": { "Effect": "MelvorBase:FireTickDot", "Configuration": { "StacksToAdd": 1 } }
                },
                "Chance": 1.0,
                "AppliesTo": "Target"
            })],
        },
    );

    // Enemy default DamageType = Fire (Power Fire=100, Power Piercing=100, Protection Normal=100, Protection Fire=0)
    catalog.enemies.insert(
        "MelvorBase:FirePiercer".to_string(),
        Enemy {
            id: "MelvorBase:FirePiercer".to_string(),
            display_name: "Fire Piercer".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([
                ("MelvorBase:Attack".to_string(), 10),
                ("MelvorBase:Strength".to_string(), 10),
                ("MelvorBase:Defence".to_string(), 10),
                ("MelvorBase:Hitpoints".to_string(), 1000),
            ]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 2000.0)]),
                power_ratings: BTreeMap::from([
                    ("MelvorBase:Fire".to_string(), 100.0),
                    ("MelvorBase:Piercing".to_string(), 100.0),
                ]),
                protection_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
            },
            damage_type: Some("MelvorBase:Fire".to_string()),
            element: Some("MelvorBase:Neutral".to_string()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".to_string(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "MelvorBase:PiercingIgnite".to_string(),
                chance: 1.0,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );

    let profile = combat_profile(50); // 500 MaxHP
    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    loadout.equipment.insert(
        "MelvorBase:Helmet".to_string(),
        "MelvorBase:FireWardHelm".to_string(),
    );
    loadout.attack_stance = Some("MelvorBase:Stab".to_string());
    loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));

    let summary = build_encounter_summary(
        &catalog,
        &profile,
        &loadout,
        "MelvorBase:FirePiercer",
        None,
        false,
    )
    .expect("summary");
    // Player resistance against Enemy's default Fire: 100/(100+100) + 0.15 = 0.65
    assert!(
        approx_eq(summary.player_resistance, 0.65, 1e-9),
        "expected player_resistance=0.65 against Enemy Fire, got {}",
        summary.player_resistance
    );
    // Enemy resistance against Player's default Normal: 100/(100+100) = 0.50
    assert!(
        approx_eq(summary.enemy_resistance, 0.50, 1e-9),
        "expected enemy_resistance=0.50 against Player Normal, got {}",
        summary.enemy_resistance
    );
    // Worst-case enemy hit uses PiercingIgnite's DamageType=Piercing (0% player resistance -> 100 dmg, NOT 35!)
    assert_eq!(summary.enemy_worst_case_hit, 100);

    // Run for exactly 3.0s spawn + 2.6s fight (5.6s total = 1 enemy attack at 2.0s + 1 Fire DoT proc at 2.5s!)
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(4201);
    let out = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:FirePiercer".to_string()),
        CombatStopCondition::DurationHours(5.6 / 3600.0),
        None,
        &mut rng,
    );
    assert_eq!(out.enemy_attacks_performed, 1);
    // Exact damage taken = 100 (Piercing attack @ 0% res) + 35 (Fire DoT @ 65% res) = 135!
    assert_eq!(
        out.total_damage_taken_by_player, 135,
        "expected 100 Piercing attack + 35 Fire DoT = 135 damage"
    );
}

/// Finding #2: Evasion and Defending contexts preserve the subject's OWN `AttackStance.bonuses`
/// and `CharacterUsingCombatStyle`/`CharacterUsingStance` conditions while matching `LocalContext`
/// against incoming attacker style/stance/element.
#[test]
fn test_evasion_and_defending_contexts_preserve_self_stance_and_style() {
    let mut catalog = base_combat_catalog();

    // Add a `Block` Melee stance granting +500 FlatEvasionRating on Player
    catalog.attack_stances.insert(
        "MelvorBase:Block".to_string(),
        AttackStance {
            id: "MelvorBase:Block".to_string(),
            display_name: "Block".to_string(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".to_string(),
            accuracy_stat: "MelvorBase:StabAttackBonus".to_string(),
            evasion_stat: "MelvorBase:StabDefenceBonus".to_string(),
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:Character",
                    "FlatEvasionRating",
                    500.0,
                    char_ctx("Player"),
                )],
                combat_effect: Vec::new(),
            }),
            experience_gain: vec![DamageExperienceGain {
                skill_id: "MelvorBase:Defence".to_string(),
                experience_per_damage: 0.4,
            }],
        },
    );
    catalog
        .weapon_types
        .get_mut("MelvorBase:Melee")
        .unwrap()
        .stances
        .push("MelvorBase:Block".to_string());

    // Give Ranged `Accurate` stance a huge +10000 FlatEvasionRating bonus (must NEVER bleed onto Player when Enemy uses Accurate!)
    catalog
        .attack_stances
        .get_mut("MelvorBase:Accurate")
        .unwrap()
        .bonuses = Some(ModifierBundle {
        global: Vec::new(),
        component: vec![comp_mod(
            "MelvorBase:Character",
            "FlatEvasionRating",
            10_000.0,
            char_ctx("Player"),
        )],
        combat_effect: Vec::new(),
    });

    // Give Player's shield a conditional modifier: WHILE CharacterUsingCombatStyle(Melee),
    // reduce PercentDamageTakenFrom incoming Ranged attacks by -0.25!
    let mut kite = simple_item("MelvorBase:MeleeAntiRangedShield", "Anti-Ranged Shield");
    kite.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Offhand".to_string(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:Target".to_string(),
                    name: "PercentDamageTakenFrom".to_string(),
                },
                value: -0.25,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                    "CombatStyle": "MelvorBase:Ranged"
                })),
                from_context: None,
                condition: Some(TypedData {
                    kind: "MelvorBase:CharacterUsingCombatStyle".to_string(),
                    data: json!({
                        "Character": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                        "Style": "MelvorBase:Melee"
                    }),
                }),
                scaling: None,
            }],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: false,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    catalog.items.insert(kite.id.clone(), kite);

    // Ranged enemy using `Accurate` stance dealing unavoidable Fixed 100 damage
    catalog.attacks.insert(
        "MelvorBase:Fixed100Arrow".to_string(),
        Attack {
            id: "MelvorBase:Fixed100Arrow".to_string(),
            display_name: "Fixed 100 Arrow".to_string(),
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
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    catalog.enemies.insert(
        "MelvorBase:RangedSniper".to_string(),
        Enemy {
            id: "MelvorBase:RangedSniper".to_string(),
            display_name: "Ranged Sniper".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([
                ("MelvorBase:Ranged".to_string(), 20),
                ("MelvorBase:Defence".to_string(), 10),
                ("MelvorBase:Hitpoints".to_string(), 500),
            ]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 2000.0)]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
                protection_ratings: BTreeMap::new(),
            },
            damage_type: Some("MelvorBase:Normal".to_string()),
            element: Some("MelvorBase:Neutral".to_string()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Accurate".to_string(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "MelvorBase:Fixed100Arrow".to_string(),
                chance: 1.0,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );

    let profile = combat_profile(20); // Defence=20 -> base eva = (20+9)*(0+64) = 1856
    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    loadout.equipment.insert(
        "MelvorBase:Offhand".to_string(),
        "MelvorBase:MeleeAntiRangedShield".to_string(),
    );
    loadout.attack_stance = Some("MelvorBase:Block".to_string());
    loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));

    let summary = build_encounter_summary(
        &catalog,
        &profile,
        &loadout,
        "MelvorBase:RangedSniper",
        None,
        false,
    )
    .expect("summary");
    // Expected EvasionRating = base 1856 + Player's Block bonus 500 = 2356 (NOT Enemy's Accurate +10000!)
    assert_eq!(
        summary
            .player_snapshot
            .evasion_ratings
            .get("MelvorBase:Accurate")
            .copied(),
        Some(2356)
    );
    // Expected damage from Fixed 100 Arrow = 100 * (1 - 0.25) = 75 (proving Melee condition stayed true while defending vs Ranged!)
    assert_eq!(summary.enemy_worst_case_hit, 75);
}

/// Finding #3: Bank-stored food & ammo depleted to 0 NEVER resurrect from `bank_quantities`,
/// and switching Slayer loadouts back and forth NEVER resets `food_remaining` to `quantity_override`.
#[test]
fn test_bank_consumables_never_resurrect_across_slayer_switches() {
    let mut catalog = base_combat_catalog();

    // Two slayer enemies that hit hard enough to consume food, both in one SlayerMaster pool
    catalog.attacks.insert(
        "MelvorBase:Steady80".to_string(),
        Attack {
            id: "MelvorBase:Steady80".to_string(),
            display_name: "Steady 80".to_string(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 80 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    let make_mob = |id: &str| Enemy {
        id: id.to_string(),
        display_name: id.to_string(),
        icon: String::new(),
        levels: BTreeMap::from([
            ("MelvorBase:Attack".to_string(), 10),
            ("MelvorBase:Strength".to_string(), 10),
            ("MelvorBase:Defence".to_string(), 1),
            ("MelvorBase:Hitpoints".to_string(), 25),
        ]),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 1000.0)]),
            power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
            protection_ratings: BTreeMap::new(),
        },
        damage_type: Some("MelvorBase:Normal".to_string()),
        element: Some("MelvorBase:Neutral".to_string()),
        stances: vec![EnemyStanceWeight {
            stance_id: "MelvorBase:Stab".to_string(),
            weight: 1.0,
        }],
        drops: DropPool::default(),
        attacks: vec![AttackChance {
            attack_id: "MelvorBase:Steady80".to_string(),
            chance: 1.0,
        }],
        passives: Vec::new(),
        requirements: Vec::new(),
        display_requirements: Vec::new(),
        ignore_completion: false,
    };
    catalog.enemies.insert(
        "MelvorBase:BankMobA".to_string(),
        make_mob("MelvorBase:BankMobA"),
    );
    catalog.enemies.insert(
        "MelvorBase:BankMobB".to_string(),
        make_mob("MelvorBase:BankMobB"),
    );
    catalog.combat_areas.insert(
        "MelvorBase:BankArea".to_string(),
        CombatArea {
            id: "MelvorBase:BankArea".to_string(),
            display_name: "Bank Area".to_string(),
            icon: String::new(),
            category: "MelvorBase:SlayerAreas".to_string(),
            difficulty: None,
            darkness: 0,
            enemies: vec![
                "MelvorBase:BankMobA".to_string(),
                "MelvorBase:BankMobB".to_string(),
            ],
            rewards: None,
            passives: Vec::new(),
            effect: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.slayer_masters.insert(
        "MelvorBase:BankMaster".to_string(),
        SlayerMaster {
            id: "MelvorBase:BankMaster".to_string(),
            display_name: "Bank Master".to_string(),
            icon: String::new(),
            areas: vec!["MelvorBase:BankArea".to_string()],
            unlock_requirements: Vec::new(),
            base_task_length: 2,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".to_string(),
                quantity: 10,
            },
            block_slots: Vec::new(),
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".to_string(),
                quantity: 100,
            },
            reward_currency: "MelvorBase:SlayerCoins".to_string(),
        },
    );

    // Put Food (qty 3) and Arrows (qty 4) ONLY in `bank_quantities`!
    let mut profile = combat_profile(30); // 300 MaxHP (AutoEat threshold = 75 HP -> 3 hits of 80 -> 60 HP triggers eat of 3 food!)
    profile.set_skill_level("MelvorBase:Slayer", 1);
    profile
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:TestFood".to_string(), 3);
    profile
        .owned_pool
        .bank_quantities
        .insert("MelvorBase:TestArrow".to_string(), 4);

    // Default Melee loadout with food quantity_override=Some(3)
    let mut melee_loadout = SkillLoadout::default();
    melee_loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    melee_loadout.attack_stance = Some("MelvorBase:Stab".to_string());
    melee_loadout.food = Some(ConsumableSlotConfig {
        item_id: "MelvorBase:TestFood".to_string(),
        enabled: true,
        depletion_mode: DepletionMode::Deplete,
        quantity_override: Some(3),
    });

    // Per-monster Ranged loadout for BankMobB using bank-stored Arrows (qty 4) + same food override=Some(3)
    let mut ranged_loadout = SkillLoadout::default();
    ranged_loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestBow".to_string(),
    );
    ranged_loadout.equipment.insert(
        "MelvorBase:Ammo".to_string(),
        "MelvorBase:TestArrow".to_string(),
    );
    ranged_loadout.attack_stance = Some("MelvorBase:Accurate".to_string());
    ranged_loadout.ammo = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestArrow",
        DepletionMode::Deplete,
    ));
    ranged_loadout.food = Some(ConsumableSlotConfig {
        item_id: "MelvorBase:TestFood".to_string(),
        enabled: true,
        depletion_mode: DepletionMode::Deplete,
        quantity_override: Some(3),
    });

    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), melee_loadout);
    profile
        .slayer_preferences
        .enemy_loadouts
        .insert("MelvorBase:BankMobB".to_string(), ranged_loadout);

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(9001);
    let out = simulate_slayer_master_trial(
        &catalog,
        &profile,
        "MelvorBase:BankMaster",
        SlayerStopCondition::Tasks(10),
        None,
        &mut rng,
    );

    assert!(
        out.food_consumed <= 3,
        "depleted food must NEVER resurrect or reset across Slayer switches (consumed={})",
        out.food_consumed
    );
    assert!(
        out.ammo_consumed <= 4,
        "bank-stored arrows must NEVER resurrect after reaching 0 (consumed={})",
        out.ammo_consumed
    );
    assert!(
        matches!(
            out.stop_reason,
            CombatStopReason::PlayerDied | CombatStopReason::CannotAttackDepleted
        ),
        "expected finite food/ammo depletion to stop trial, got {:?}",
        out.stop_reason
    );
}

/// Finding #4 / Wave B H4: Exact `CombatEntity.Tick()` ordering:
/// (a) When Player and Enemy attack timers align on the exact same lethal tick `T`, BOTH
///     `Player.Tick()` and `Enemy.Tick()` execute on tick `T`, then `Player.DeathTick()` runs
///     before `Enemy.DeathTick()` — so simultaneous lethality kills the Player (0 kills, 1 death)!
/// (b) When Player is strictly faster (1000ms vs 1100ms Enemy), Enemy dies on tick 100 and never
///     acts or drains defensive prayers (`kills == 5`, `deaths == 0`, `enemy_attacks_performed == 0`).
#[test]
fn test_dead_combatant_does_not_act_on_killing_tick() {
    let mut catalog = base_combat_catalog();

    // Unavoidable 1-shot attacks for both Player (50 dmg vs 10 HP enemy) and Enemy (999 dmg!)
    catalog.attacks.insert(
        "MelvorBase:PlayerZap".to_string(),
        Attack {
            id: "MelvorBase:PlayerZap".to_string(),
            display_name: "Zap".to_string(),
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
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    catalog.attacks.insert(
        "MelvorBase:EnemyNuke".to_string(),
        Attack {
            id: "MelvorBase:EnemyNuke".to_string(),
            display_name: "Nuke".to_string(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 999 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );

    // Identical 1000 ms AttackInterval on both Player weapon and Enemy!
    let sword = catalog.items.get_mut("MelvorBase:TestSword").unwrap();
    let eq = sword.capabilities.equipment.as_mut().unwrap();
    eq.stats
        .stats
        .insert("MelvorBase:AttackInterval".to_string(), 1000.0);
    eq.attacks = vec![AttackChance {
        attack_id: "MelvorBase:PlayerZap".to_string(),
        chance: 1.0,
    }];

    catalog.enemies.insert(
        "MelvorBase:GlassCannon".to_string(),
        Enemy {
            id: "MelvorBase:GlassCannon".to_string(),
            display_name: "Glass Cannon".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 1)]), // 10 HP!
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 1000.0)]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
                protection_ratings: BTreeMap::new(),
            },
            damage_type: Some("MelvorBase:Normal".to_string()),
            element: Some("MelvorBase:Neutral".to_string()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".to_string(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "MelvorBase:EnemyNuke".to_string(),
                chance: 1.0,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );

    let mut profile = combat_profile(20);
    profile
        .owned_pool
        .set_currency("MelvorBase:PrayerPoints", 10_000);
    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    loadout.attack_stance = Some("MelvorBase:Stab".to_string());
    loadout.prayers.insert(
        "MelvorBase:CombatSlot1".to_string(),
        "MelvorBase:TestOffPrayer".to_string(), // cost 4 on Player turn
    );
    loadout.prayers.insert(
        "MelvorBase:CombatSlot2".to_string(),
        "MelvorBase:TestDefPrayer".to_string(), // cost 3 on Enemy turn
    );
    loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));

    // (a) Same-tick simultaneous lethal strikes (1000ms vs 1000ms):
    // Both Player.Tick() and Enemy.Tick() execute, then Player.DeathTick() kills Player first!
    let mut rng_same = Xoshiro256PlusPlus::seed_from_u64(4004);
    let out_same = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:GlassCannon".to_string()),
        CombatStopCondition::Kills(5),
        None,
        &mut rng_same,
    );
    assert_eq!(
        out_same.kills, 0,
        "Player.DeathTick() must abort fight before Enemy.DeathTick()"
    );
    assert_eq!(out_same.deaths, 1);
    assert_eq!(out_same.stop_reason, CombatStopReason::PlayerDied);
    assert_eq!(out_same.enemy_attacks_performed, 1);

    // (b) Strictly faster Player (1000ms vs 1100ms Enemy): Enemy dies on tick 100 and never acts!
    catalog
        .enemies
        .get_mut("MelvorBase:GlassCannon")
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".to_string(), 1100.0);
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(4004);
    let out = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:GlassCannon".to_string()),
        CombatStopCondition::Kills(5),
        None,
        &mut rng,
    );

    assert_eq!(out.kills, 5);
    assert_eq!(out.deaths, 0);
    assert_eq!(out.enemy_attacks_performed, 0);
    assert_eq!(out.total_damage_taken_by_player, 0);
    // ONLY offensive prayer (5 * 4 = 20) drained; zero defensive prayer drain on enemy death ticks!
    assert_eq!(out.prayer_points_consumed, 20);
}

/// Finding #5: Exact durations & stat refresh for `PreHitEffects`, `AttackChargingEffect`,
/// `AttackCountingEffect`, Stun interruption of executing multi-hit turns, and chained `RemovalEffect`.
#[test]
fn test_effect_timing_prehit_charging_counting_stun_and_removal_exactness() {
    // ---- (a) PreHitEffects immediately modify the hit they precede ----
    {
        let mut catalog = base_combat_catalog();
        catalog.stacking_effects.insert(
            "MelvorBase:PreHitSurge".to_string(),
            CombatEffectDef {
                id: "MelvorBase:PreHitSurge".to_string(),
                display_name: "Pre-Hit Surge".to_string(),
                icon: String::new(),
                is_positive: true,
                modifiers: (vec![comp_mod(
                    "MelvorBase:Character",
                    "PercentDamageDealt",
                    1.0, // +100% damage -> 50 becomes 100!
                    placeholder_char_ctx(),
                )])
                .into(),
                default_turns: None,
                default_attacks: None,
                removal_effect: None,
                proc_interval: None,
                proc_count: None,
                damage_per_proc: None,
                percent_damage_dealt_per_proc: None,
                damage_per_turn: None,
                healing_per_turn: None,
                max_stacks: Some(1),
                default_stacks_to_add: Some(1),
                stacks_required: None,
                remove_on_miss: None,
                should_interrupt_turn: None,
                default_min_stacks: None,
                default_max_stacks: None,
            },
        );
        catalog.attacks.insert(
            "MelvorBase:SurgeStrike".to_string(),
            Attack {
                id: "MelvorBase:SurgeStrike".to_string(),
                display_name: "Surge Strike".to_string(),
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
                    "Effect": {
                        "Type": "MelvorBase:Stacking",
                        "Data": { "Effect": "MelvorBase:PreHitSurge", "Configuration": { "StacksToAdd": 1 } }
                    },
                    "Chance": 1.0,
                    "AppliesTo": "Self"
                })],
                on_hit_effects: Vec::new(),
            },
        );
        let eq = catalog
            .items
            .get_mut("MelvorBase:TestSword")
            .unwrap()
            .capabilities
            .equipment
            .as_mut()
            .unwrap();
        eq.stats
            .stats
            .insert("MelvorBase:AttackInterval".to_string(), 1000.0);
        eq.attacks = vec![AttackChance {
            attack_id: "MelvorBase:SurgeStrike".to_string(),
            chance: 1.0,
        }];
        catalog.enemies.insert(
            "MelvorBase:PreHitDummy".to_string(),
            Enemy {
                id: "MelvorBase:PreHitDummy".to_string(),
                display_name: "Dummy".to_string(),
                icon: String::new(),
                levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 100)]), // 1000 HP
                stats: CombatStatsBlock {
                    stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 10_000.0)]),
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
            },
        );

        let profile = combat_profile(20);
        let mut loadout = SkillLoadout::default();
        loadout.equipment.insert(
            "MelvorBase:Weapon".to_string(),
            "MelvorBase:TestSword".to_string(),
        );
        loadout.attack_stance = Some("MelvorBase:Stab".to_string());
        loadout.food = Some(ConsumableSlotConfig::new(
            "MelvorBase:TestFood",
            DepletionMode::Infinite,
        ));
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(5001);
        // 3.0s spawn + 1.5s fight = exactly 1 Player attack!
        let out = simulate_combat_trial(
            &catalog,
            &profile,
            &loadout,
            &CombatTarget::Enemy("MelvorBase:PreHitDummy".to_string()),
            CombatStopCondition::DurationHours(4.5 / 3600.0),
            None,
            &mut rng,
        );
        assert_eq!(out.player_attacks_performed, 1);
        assert_eq!(
            out.total_damage_dealt_to_enemy, 100,
            "PreHitEffect +100% damage must apply on Hit 1 itself!"
        );
    }

    // ---- (b) AttackChargingEffect (OnAttack, StacksRequired=2) exact cadence: 50, 50, 100, 50, 50 = 300 ----
    {
        let mut catalog = base_combat_catalog();
        catalog.attack_charging_effects.insert(
            "MelvorBase:ExactCharge".to_string(),
            CombatEffectDef {
                id: "MelvorBase:ExactCharge".to_string(),
                display_name: "Exact Charge".to_string(),
                icon: String::new(),
                is_positive: true,
                modifiers: (vec![comp_mod(
                    "MelvorBase:Character",
                    "PercentDamageDealt",
                    1.0,
                    placeholder_char_ctx(),
                )])
                .into(),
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
                default_stacks_to_add: Some(1),
                stacks_required: Some(2),
                remove_on_miss: Some(false),
                should_interrupt_turn: None,
                default_min_stacks: None,
                default_max_stacks: None,
            },
        );
        catalog.attacks.insert(
            "MelvorBase:Fixed50".to_string(),
            Attack {
                id: "MelvorBase:Fixed50".to_string(),
                display_name: "Fixed 50".to_string(),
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
                pre_hit_effects: Vec::new(),
                on_hit_effects: Vec::new(),
            },
        );
        let eq = catalog
            .items
            .get_mut("MelvorBase:TestSword")
            .unwrap()
            .capabilities
            .equipment
            .as_mut()
            .unwrap();
        eq.stats
            .stats
            .insert("MelvorBase:AttackInterval".to_string(), 1000.0);
        eq.attacks = vec![AttackChance {
            attack_id: "MelvorBase:Fixed50".to_string(),
            chance: 1.0,
        }];
        eq.bonuses = Some(ModifierBundle {
            global: Vec::new(),
            component: Vec::new(),
            combat_effect: vec![json!({
                "Character": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                "Modifier": {
                    "Effect": { "Type": "MelvorBase:AttackCharging", "Data": { "Effect": "MelvorBase:ExactCharge", "Configuration": { "StacksToAdd": 1 } } },
                    "Trigger": { "Type": "MelvorBase:OnAttack", "Data": { "Type": "OnHit" } },
                    "AppliesTo": "Self"
                },
                "Chance": 1.0
            })],
        });
        catalog.enemies.insert(
            "MelvorBase:ChargeDummy".to_string(),
            Enemy {
                id: "MelvorBase:ChargeDummy".to_string(),
                display_name: "Charge Dummy".to_string(),
                icon: String::new(),
                levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 100)]),
                stats: CombatStatsBlock {
                    stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 60_000.0)]),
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
            },
        );
        let profile = combat_profile(20);
        let mut loadout = SkillLoadout::default();
        loadout.equipment.insert(
            "MelvorBase:Weapon".to_string(),
            "MelvorBase:TestSword".to_string(),
        );
        loadout.attack_stance = Some("MelvorBase:Stab".to_string());
        loadout.food = Some(ConsumableSlotConfig::new(
            "MelvorBase:TestFood",
            DepletionMode::Infinite,
        ));
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(5002);
        // 3.0s spawn + 5.5s fight = exactly 5 Player attacks!
        let out = simulate_combat_trial(
            &catalog,
            &profile,
            &loadout,
            &CombatTarget::Enemy("MelvorBase:ChargeDummy".to_string()),
            CombatStopCondition::DurationHours(8.5 / 3600.0),
            None,
            &mut rng,
        );
        assert_eq!(out.player_attacks_performed, 5);
        // Hit1: 50 (1/2) -> Hit2: 50 (2/2 charged) -> Hit3: 100 (consumed) -> Hit4: 50 (1/2) -> Hit5: 50 (2/2) = 300!
        assert_eq!(
            out.total_damage_dealt_to_enemy, 300,
            "AttackChargingEffect must buff Hit 3 ONLY (not Hit 4)"
        );
    }

    // ---- (c) AttackCountingEffect (WhenAttacked, Attacks=2) exact cadence: 100, 50, 50, 100, 50 = 350 ----
    {
        let mut catalog = base_combat_catalog();
        catalog.attack_counting_effects.insert(
            "MelvorBase:ExactShield".to_string(),
            CombatEffectDef {
                id: "MelvorBase:ExactShield".to_string(),
                display_name: "Exact Shield".to_string(),
                icon: String::new(),
                is_positive: true,
                modifiers: (vec![comp_mod(
                    "MelvorBase:Character",
                    "PercentDamageTaken",
                    -0.50,
                    placeholder_char_ctx(),
                )])
                .into(),
                default_turns: None,
                default_attacks: Some(2),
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
        catalog.attacks.insert(
            "MelvorBase:EnemyFixed100".to_string(),
            Attack {
                id: "MelvorBase:EnemyFixed100".to_string(),
                display_name: "Enemy Fixed 100".to_string(),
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
                pre_hit_effects: Vec::new(),
                on_hit_effects: Vec::new(),
            },
        );
        let eq = catalog
            .items
            .get_mut("MelvorBase:TestSword")
            .unwrap()
            .capabilities
            .equipment
            .as_mut()
            .unwrap();
        eq.stats
            .stats
            .insert("MelvorBase:AttackInterval".to_string(), 60_000.0);
        eq.bonuses = Some(ModifierBundle {
            global: Vec::new(),
            component: Vec::new(),
            combat_effect: vec![json!({
                "Character": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                "Modifier": {
                    "Effect": { "Type": "MelvorBase:AttackCounting", "Data": { "Effect": "MelvorBase:ExactShield", "Configuration": { "Attacks": 2 } } },
                    "Trigger": { "Type": "MelvorBase:WhenAttacked", "Data": { "Type": "WhenHit" } },
                    "AppliesTo": "Self"
                },
                "Chance": 1.0
            })],
        });
        catalog.enemies.insert(
            "MelvorBase:CountingHitter".to_string(),
            Enemy {
                id: "MelvorBase:CountingHitter".to_string(),
                display_name: "Counting Hitter".to_string(),
                icon: String::new(),
                levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 500)]),
                stats: CombatStatsBlock {
                    stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 1000.0)]),
                    power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
                    protection_ratings: BTreeMap::new(),
                },
                damage_type: Some("MelvorBase:Normal".to_string()),
                element: Some("MelvorBase:Neutral".to_string()),
                stances: vec![EnemyStanceWeight {
                    stance_id: "MelvorBase:Stab".to_string(),
                    weight: 1.0,
                }],
                drops: DropPool::default(),
                attacks: vec![AttackChance {
                    attack_id: "MelvorBase:EnemyFixed100".to_string(),
                    chance: 1.0,
                }],
                passives: Vec::new(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
                ignore_completion: false,
            },
        );
        let profile = combat_profile(60); // 600 MaxHP -> AutoEat threshold 150 > 100
        let mut loadout = SkillLoadout::default();
        loadout.equipment.insert(
            "MelvorBase:Weapon".to_string(),
            "MelvorBase:TestSword".to_string(),
        );
        loadout.attack_stance = Some("MelvorBase:Stab".to_string());
        loadout.food = Some(ConsumableSlotConfig::new(
            "MelvorBase:TestFood",
            DepletionMode::Infinite,
        ));
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(5003);
        // 3.0s spawn + 5.5s fight = exactly 5 Enemy attacks!
        let out = simulate_combat_trial(
            &catalog,
            &profile,
            &loadout,
            &CombatTarget::Enemy("MelvorBase:CountingHitter".to_string()),
            CombatStopCondition::DurationHours(8.5 / 3600.0),
            None,
            &mut rng,
        );
        assert_eq!(out.enemy_attacks_performed, 5);
        // Hit1: 100 (applies 2-atk shield) -> Hit2: 50 (1 left) -> Hit3: 50 (0 left, removed!) -> Hit4: 100 (re-applies!) -> Hit5: 50 = 350!
        assert_eq!(
            out.total_damage_taken_by_player, 350,
            "AttackCountingEffect(2) must protect Hit 2 & Hit 3 ONLY (not Hit 4)"
        );
    }

    // ---- (d) Stun interrupting an executing 2-hit turn + exact 2-turn StunImmunity RemovalEffect ----
    {
        let mut catalog = base_combat_catalog();
        catalog.turn_counting_effects.insert(
            "MelvorBase:ExactStunImmunity".to_string(),
            CombatEffectDef {
                id: "MelvorBase:ExactStunImmunity".to_string(),
                display_name: "Stun Immunity".to_string(),
                icon: String::new(),
                is_positive: true,
                modifiers: (vec![comp_mod(
                    "MelvorBase:CombatEffect",
                    "AvoidanceChance",
                    1.0,
                    json!({
                        "Component": { "Entity": "MelvorBase:Combat", "Component": "Placeholder" },
                        "Effect": "MelvorBase:ExactStun"
                    }),
                )])
                .into(),
                default_turns: Some(2),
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
        catalog.stun_effects.insert(
            "MelvorBase:ExactStun".to_string(),
            CombatEffectDef {
                id: "MelvorBase:ExactStun".to_string(),
                display_name: "Exact Stun".to_string(),
                icon: String::new(),
                is_positive: false,
                modifiers: mi2_data::Shared::new(Vec::new()),
                default_turns: Some(1),
                default_attacks: None,
                removal_effect: Some(json!({
                    "Type": "MelvorBase:TurnCounting",
                    "Data": { "Effect": "MelvorBase:ExactStunImmunity", "Configuration": { "Turns": 2 } }
                })),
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
        // Enemy performs 2-hit attack (500ms apart, AttackInterval=1000ms)
        catalog.attacks.insert(
            "MelvorBase:DoubleTap".to_string(),
            Attack {
                id: "MelvorBase:DoubleTap".to_string(),
                display_name: "Double Tap".to_string(),
                damage_type: None,
                hits: vec![json!({
                    "Count": 2,
                    "Interval": 500,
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
        // Player weapon has WhenHit trigger applying ExactStun(1) to Target (Enemy) while Enemy's 2-hit turn IS executing!
        let eq = catalog
            .items
            .get_mut("MelvorBase:TestSword")
            .unwrap()
            .capabilities
            .equipment
            .as_mut()
            .unwrap();
        eq.stats
            .stats
            .insert("MelvorBase:AttackInterval".to_string(), 60_000.0);
        eq.bonuses = Some(ModifierBundle {
            global: Vec::new(),
            component: Vec::new(),
            combat_effect: vec![json!({
                "Character": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                "Modifier": {
                    "Effect": { "Type": "MelvorBase:Stun", "Data": { "Effect": "MelvorBase:ExactStun", "Configuration": { "Turns": 1 } } },
                    "Trigger": { "Type": "MelvorBase:WhenAttacked", "Data": { "Type": "WhenHit" } },
                    "AppliesTo": "Target"
                },
                "Chance": 1.0
            })],
        });
        catalog.enemies.insert(
            "MelvorBase:StunInterruptDummy".to_string(),
            Enemy {
                id: "MelvorBase:StunInterruptDummy".to_string(),
                display_name: "Stun Interrupt Dummy".to_string(),
                icon: String::new(),
                levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 500)]),
                stats: CombatStatsBlock {
                    stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 1000.0)]),
                    power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
                    protection_ratings: BTreeMap::new(),
                },
                damage_type: Some("MelvorBase:Normal".to_string()),
                element: Some("MelvorBase:Neutral".to_string()),
                stances: vec![EnemyStanceWeight {
                    stance_id: "MelvorBase:Stab".to_string(),
                    weight: 1.0,
                }],
                drops: DropPool::default(),
                attacks: vec![AttackChance {
                    attack_id: "MelvorBase:DoubleTap".to_string(),
                    chance: 1.0,
                }],
                passives: Vec::new(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
                ignore_completion: false,
            },
        );
        let mut profile = combat_profile(50);
        profile
            .owned_pool
            .set_currency("MelvorBase:PrayerPoints", 10_000);
        let mut loadout = SkillLoadout::default();
        loadout.equipment.insert(
            "MelvorBase:Weapon".to_string(),
            "MelvorBase:TestSword".to_string(),
        );
        loadout.attack_stance = Some("MelvorBase:Stab".to_string());
        loadout.prayers.insert(
            "MelvorBase:CombatSlot2".to_string(),
            "MelvorBase:TestDefPrayer".to_string(), // cost 3 on Enemy turn start -> must unbuffer on Stun interrupt!
        );
        loadout.food = Some(ConsumableSlotConfig::new(
            "MelvorBase:TestFood",
            DepletionMode::Infinite,
        ));
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(5004);
        // Exact timeline after 3.0s spawn:
        // t=1.0s: Enemy Turn 1 Hit 1 lands (1 atk, def prayer buffered=3) -> WhenHit Stuns Enemy (interrupts Hit 2, unbuffers def prayer, flips applied_during_turn=false!).
        // t=2.0s: Stun turn 1 completes -> Stun expires -> chains StunImmunity(2 turns, applied_during_turn=false!).
        // t=3.0s & 3.5s: Enemy Turn 2 (immune -> 2 hits land! def prayer=3; TurnEnded: Immunity 2->1).
        // t=4.5s & 5.0s: Enemy Turn 3 (immune -> 2 hits land! def prayer=3; TurnEnded: Immunity 1->0, REMOVED!).
        // t=6.0s: Enemy Turn 4 Hit 1 lands (1 atk, def prayer=3) -> Immunity expired -> STUNNED AGAIN! (Hit 2 canceled!)
        // Stop at 3.0s spawn + 6.4s fight = 9.4s total!
        let out = simulate_combat_trial(
            &catalog,
            &profile,
            &loadout,
            &CombatTarget::Enemy("MelvorBase:StunInterruptDummy".to_string()),
            CombatStopCondition::DurationHours(9.4 / 3600.0),
            None,
            &mut rng,
        );
        assert_eq!(
            out.effects_applied.get("MelvorBase:ExactStun").copied(),
            Some(2),
            "expected ExactStun on Turn 1 and Turn 4 (after EXACTLY 2 immune turns), got {:?}",
            out.effects_applied
        );
        assert_eq!(
            out.effects_applied
                .get("MelvorBase:ExactStunImmunity")
                .copied(),
            Some(1)
        );
        // Total hits = 1 (Turn 1 interrupted) + 2 (Turn 2) + 2 (Turn 3) + 1 (Turn 4 interrupted) = 6!
        assert_eq!(out.enemy_attacks_performed, 6);
        // Defensive prayer cost 3 charged on all 4 Enemy attack turns (proving Turn 1 was unbuffered on Stun!) = 12!
        assert_eq!(out.prayer_points_consumed, 12);
    }
}

/// Finding #6: Kill bonus XP (`4*BaseArmour + 50*BaseWard`) adds `FlatXPGained` ONCE per kill,
/// NOT multiplied by `4*BaseArmour + 50*BaseWard`.
#[test]
fn test_kill_bonus_xp_applies_flat_xp_once_not_multiplied() {
    let mut catalog = base_combat_catalog();
    catalog.attacks.insert(
        "MelvorBase:Exact10".to_string(),
        Attack {
            id: "MelvorBase:Exact10".to_string(),
            display_name: "Exact 10".to_string(),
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
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    let eq = catalog
        .items
        .get_mut("MelvorBase:TestSword")
        .unwrap()
        .capabilities
        .equipment
        .as_mut()
        .unwrap();
    eq.attacks = vec![AttackChance {
        attack_id: "MelvorBase:Exact10".to_string(),
        chance: 1.0,
    }];
    // Add FlatXPGained=+10 and PercentXPGained=+0.50 for Attack!
    eq.bonuses = Some(ModifierBundle {
        global: Vec::new(),
        component: vec![
            comp_mod(
                "MelvorBase:Experience",
                "FlatXPGained",
                10.0,
                json!({ "Component": { "Entity": "MelvorBase:Attack", "Component": "Experience" } }),
            ),
            comp_mod(
                "MelvorBase:Experience",
                "PercentXPGained",
                0.50,
                json!({ "Component": { "Entity": "MelvorBase:Attack", "Component": "Experience" } }),
            ),
        ],
        combat_effect: Vec::new(),
    });

    // Enemy: 10 HP, BaseArmour = 25 (4*25 = 100), BaseWard = 2 (50*2 = 100) -> bonus_equiv = 200
    catalog.enemies.insert(
        "MelvorBase:ArmoredWardedMob".to_string(),
        Enemy {
            id: "MelvorBase:ArmoredWardedMob".to_string(),
            display_name: "Armored Warded Mob".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 1)]), // 10 HP
            stats: CombatStatsBlock {
                stats: BTreeMap::from([
                    ("MelvorBase:AttackInterval".to_string(), 10_000.0),
                    ("MelvorBase:Armour".to_string(), 25.0),
                    ("MelvorBase:MaximumWard".to_string(), 2.0),
                ]),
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
        },
    );

    let profile = combat_profile(30);
    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    loadout.attack_stance = Some("MelvorBase:Stab".to_string()); // 0.4 Attack XP per damage
    loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(6006);
    let out = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:ArmoredWardedMob".to_string()),
        CombatStopCondition::Kills(1),
        None,
        &mut rng,
    );
    assert_eq!(out.kills, 1);
    // Damage XP: ((0.4 + 10.0) * 1.5) * 10 = 156.0
    // Kill bonus XP: ((0.4 * 200.0 + 10.0) * 1.5) = 135.0 (NOT 15.6 * 200 = 3120.0!)
    // Total Attack XP = 291.0!
    let atk_xp = out
        .xp_gained
        .get("MelvorBase:Attack")
        .copied()
        .unwrap_or(0.0);
    assert!(
        approx_eq(atk_xp, 291.0, 1e-6),
        "expected Attack XP = 291.0 (156 damage + 135 kill bonus), got {atk_xp}"
    );
}

/// Finding #7: Static effect-scoped `MelvorBase:CombatEffect` modifiers (`AvoidanceChance`,
/// `PercentDamageTaken`, `EffectLifesteal`) apply selectively to matching `effect_id`s.
#[test]
fn test_static_effect_scoped_avoidance_and_lifesteal() {
    let mut catalog = base_combat_catalog();
    let make_dot = |id: &str| CombatEffectDef {
        id: id.to_string(),
        display_name: id.to_string(),
        icon: String::new(),
        is_positive: false,
        modifiers: mi2_data::Shared::new(Vec::new()),
        default_turns: None,
        default_attacks: None,
        removal_effect: None,
        proc_interval: Some(400.0),
        proc_count: Some(2),
        damage_per_proc: Some(json!({
            "Character": "Source",
            "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 40 } }
        })),
        percent_damage_dealt_per_proc: None,
        damage_per_turn: None,
        healing_per_turn: None,
        max_stacks: Some(1),
        default_stacks_to_add: Some(1),
        stacks_required: None,
        remove_on_miss: None,
        should_interrupt_turn: None,
        default_min_stacks: None,
        default_max_stacks: None,
    };
    catalog.damage_over_time_effects.insert(
        "MelvorBase:EnemyBurn".to_string(),
        make_dot("MelvorBase:EnemyBurn"),
    );
    catalog.damage_over_time_effects.insert(
        "MelvorBase:EnemyVenom".to_string(),
        make_dot("MelvorBase:EnemyVenom"),
    );
    catalog.damage_over_time_effects.insert(
        "MelvorBase:PlayerLeechDot".to_string(),
        make_dot("MelvorBase:PlayerLeechDot"),
    );

    catalog.attacks.insert(
        "MelvorBase:DualDotHit".to_string(),
        Attack {
            id: "MelvorBase:DualDotHit".to_string(),
            display_name: "Dual DoT".to_string(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 30 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: Vec::new(),
            on_hit_effects: vec![
                json!({
                    "Effect": { "Type": "MelvorBase:DamageOverTime", "Data": { "Effect": "MelvorBase:EnemyBurn" } },
                    "Chance": 1.0,
                    "AppliesTo": "Target"
                }),
                json!({
                    "Effect": { "Type": "MelvorBase:DamageOverTime", "Data": { "Effect": "MelvorBase:EnemyVenom" } },
                    "Chance": 1.0,
                    "AppliesTo": "Target"
                }),
            ],
        },
    );
    catalog.attacks.insert(
        "MelvorBase:LeechStrike".to_string(),
        Attack {
            id: "MelvorBase:LeechStrike".to_string(),
            display_name: "Leech Strike".to_string(),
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
            on_hit_effects: vec![json!({
                "Effect": { "Type": "MelvorBase:DamageOverTime", "Data": { "Effect": "MelvorBase:PlayerLeechDot" } },
                "Chance": 1.0,
                "AppliesTo": "Target"
            })],
        },
    );

    // Weapon grants effect-scoped AvoidanceChance=1.0 for EnemyBurn ONLY + EffectLifesteal=0.50 for PlayerLeechDot ONLY!
    let eq = catalog
        .items
        .get_mut("MelvorBase:TestSword")
        .unwrap()
        .capabilities
        .equipment
        .as_mut()
        .unwrap();
    eq.stats
        .stats
        .insert("MelvorBase:AttackInterval".to_string(), 1200.0);
    eq.attacks = vec![AttackChance {
        attack_id: "MelvorBase:LeechStrike".to_string(),
        chance: 1.0,
    }];
    eq.bonuses = Some(ModifierBundle {
        global: Vec::new(),
        component: vec![
            comp_mod(
                "MelvorBase:CombatEffect",
                "AvoidanceChance",
                1.0,
                json!({
                    "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                    "Effect": "MelvorBase:EnemyBurn"
                }),
            ),
            comp_mod(
                "MelvorBase:CombatEffect",
                "EffectLifesteal",
                0.50,
                json!({
                    "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                    "Effect": "MelvorBase:PlayerLeechDot"
                }),
            ),
        ],
        combat_effect: Vec::new(),
    });

    catalog.enemies.insert(
        "MelvorBase:DotCaster".to_string(),
        Enemy {
            id: "MelvorBase:DotCaster".to_string(),
            display_name: "DoT Caster".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 100)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 1000.0)]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
                protection_ratings: BTreeMap::new(),
            },
            damage_type: Some("MelvorBase:Normal".to_string()),
            element: Some("MelvorBase:Neutral".to_string()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".to_string(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "MelvorBase:DualDotHit".to_string(),
                chance: 1.0,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );

    let profile = combat_profile(50);
    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    loadout.attack_stance = Some("MelvorBase:Stab".to_string());
    loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(7007);
    let out = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:DotCaster".to_string()),
        CombatStopCondition::DurationHours(8.0 / 3600.0),
        None,
        &mut rng,
    );
    assert_eq!(
        out.effects_applied
            .get("MelvorBase:EnemyBurn")
            .copied()
            .unwrap_or(0),
        0,
        "effect-scoped AvoidanceChance=1.0 must block EnemyBurn completely"
    );
    assert!(
        out.effects_applied
            .get("MelvorBase:EnemyVenom")
            .copied()
            .unwrap_or(0)
            > 0,
        "unscoped EnemyVenom must still apply"
    );
    assert!(
        out.total_lifesteal_healed > 0,
        "effect-scoped EffectLifesteal=0.50 on PlayerLeechDot must heal player"
    );
}

/// Finding #8: Pins DLL-verified `ActiveCombatEffect.Damage` Ward gate (`if (Target.Ward.Current <= 0)`):
/// while `Ward.Current > 0`, CombatEffect damage is completely blocked (0 damage); when `Ward == 0`,
/// effect damage lands normally.
#[test]
fn test_ward_blocks_effect_damage_matching_dll() {
    let mut catalog = base_combat_catalog();
    // Mark DoT `is_positive = true` solely so it bypasses the negative-application Ward guard and
    // directly exercises `ActiveCombatEffect.Damage`'s `if (Target.Ward.Current <= 0)` gate!
    catalog.damage_over_time_effects.insert(
        "MelvorBase:WardProbeDot".to_string(),
        CombatEffectDef {
            id: "MelvorBase:WardProbeDot".to_string(),
            display_name: "Ward Probe DoT".to_string(),
            icon: String::new(),
            is_positive: true,
            modifiers: mi2_data::Shared::new(Vec::new()),
            default_turns: None,
            default_attacks: None,
            removal_effect: None,
            proc_interval: Some(250.0),
            proc_count: Some(5),
            damage_per_proc: Some(json!({
                "Character": "Source",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 50 } }
            })),
            percent_damage_dealt_per_proc: None,
            damage_per_turn: None,
            healing_per_turn: None,
            max_stacks: Some(1),
            default_stacks_to_add: Some(1),
            stacks_required: None,
            remove_on_miss: None,
            should_interrupt_turn: None,
            default_min_stacks: None,
            default_max_stacks: None,
        },
    );
    let eq = catalog
        .items
        .get_mut("MelvorBase:TestSword")
        .unwrap()
        .capabilities
        .equipment
        .as_mut()
        .unwrap();
    eq.stats
        .stats
        .insert("MelvorBase:AttackInterval".to_string(), 30_000.0); // Player never swings during probe window
    eq.bonuses = Some(ModifierBundle {
        global: Vec::new(),
        component: Vec::new(),
        combat_effect: vec![json!({
            "Character": { "Entity": "MelvorBase:Combat", "Component": "Player" },
            "Modifier": {
                "Effect": { "Type": "MelvorBase:DamageOverTime", "Data": { "Effect": "MelvorBase:WardProbeDot" } },
                "Trigger": { "Type": "MelvorBase:AtStartOfFight", "Data": {} },
                "AppliesTo": "Target"
            },
            "Chance": 1.0
        })],
    });

    let make_ward_mob = |id: &str, ward: f64| Enemy {
        id: id.to_string(),
        display_name: id.to_string(),
        icon: String::new(),
        levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 500)]),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([
                ("MelvorBase:AttackInterval".to_string(), 30_000.0),
                ("MelvorBase:MaximumWard".to_string(), ward),
            ]),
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
    };
    catalog.enemies.insert(
        "MelvorBase:WardedDummy".to_string(),
        make_ward_mob("MelvorBase:WardedDummy", 5.0),
    );
    catalog.enemies.insert(
        "MelvorBase:UnwardedDummy".to_string(),
        make_ward_mob("MelvorBase:UnwardedDummy", 0.0),
    );

    let profile = combat_profile(30);
    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    loadout.attack_stance = Some("MelvorBase:Stab".to_string());
    loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));

    let mut rng_a = Xoshiro256PlusPlus::seed_from_u64(8001);
    let warded = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:WardedDummy".to_string()),
        CombatStopCondition::DurationHours(5.0 / 3600.0),
        None,
        &mut rng_a,
    );
    assert_eq!(
        warded
            .effects_applied
            .get("MelvorBase:WardProbeDot")
            .copied(),
        Some(1)
    );
    assert_eq!(
        warded.total_damage_dealt_to_enemy, 0,
        "ActiveCombatEffect.Damage must deal 0 damage while Target.Ward.Current > 0"
    );

    let mut rng_b = Xoshiro256PlusPlus::seed_from_u64(8002);
    let unwarded = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:UnwardedDummy".to_string()),
        CombatStopCondition::DurationHours(5.0 / 3600.0),
        None,
        &mut rng_b,
    );
    assert_eq!(
        unwarded.total_damage_dealt_to_enemy, 250,
        "With Ward == 0, 5 procs x 50 dmg = 250 effect damage must land"
    );
}

/// Finding #9: `MicroBracketCache` drops to direct simulation on lethal fights, missing/disabled
/// food, and 0-rune/0-ammo `Deplete` starts even at 100% preservation; and `hash_loadout`/`hash_env`
/// distinguish `extra_consumables`, Farming/Ranching state, Farming loadout, and non-combat levels.
#[test]
fn test_micro_bracket_cache_safety_guards_and_key_completeness() {
    let mut catalog = base_combat_catalog();
    catalog.attacks.insert(
        "MelvorBase:OneShot500".to_string(),
        Attack {
            id: "MelvorBase:OneShot500".to_string(),
            display_name: "One Shot".to_string(),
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
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    catalog.enemies.insert(
        "MelvorBase:CacheLethal".to_string(),
        Enemy {
            id: "MelvorBase:CacheLethal".to_string(),
            display_name: "Cache Lethal".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 200)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 1000.0)]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
                protection_ratings: BTreeMap::new(),
            },
            damage_type: Some("MelvorBase:Normal".to_string()),
            element: Some("MelvorBase:Neutral".to_string()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".to_string(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "MelvorBase:OneShot500".to_string(),
                chance: 1.0,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );
    catalog.enemies.insert(
        "MelvorBase:CacheEasy".to_string(),
        Enemy {
            id: "MelvorBase:CacheEasy".to_string(),
            display_name: "Cache Easy".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 2)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 300_000.0)]),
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

    let cache = MicroBracketCache::with_sample_count(16);
    let profile = combat_profile(30); // 300 MaxHP

    // (a1) Lethal fight even with Infinite food -> must drop to direct simulation (never bootstrap fake survival/deaths)
    let mut inf_loadout = SkillLoadout::default();
    inf_loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    inf_loadout.attack_stance = Some("MelvorBase:Stab".to_string());
    inf_loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));
    let mut rng1 = Xoshiro256PlusPlus::seed_from_u64(9011);
    let lethal_out = simulate_combat_trial(
        &catalog,
        &profile,
        &inf_loadout,
        &CombatTarget::Enemy("MelvorBase:CacheLethal".to_string()),
        CombatStopCondition::Kills(5),
        Some(&cache),
        &mut rng1,
    );
    assert_eq!(lethal_out.cache_bootstrapped_encounters, 0);
    assert!(lethal_out.direct_simulated_encounters > 0);
    assert_eq!(lethal_out.deaths, 1);

    // (a2) Missing/disabled food -> must drop to direct simulation!
    let mut no_food_loadout = inf_loadout.clone();
    no_food_loadout.food = None;
    let mut rng2 = Xoshiro256PlusPlus::seed_from_u64(9012);
    let no_food_out = simulate_combat_trial(
        &catalog,
        &profile,
        &no_food_loadout,
        &CombatTarget::Enemy("MelvorBase:CacheEasy".to_string()),
        CombatStopCondition::Kills(5),
        Some(&cache),
        &mut rng2,
    );
    assert_eq!(no_food_out.cache_bootstrapped_encounters, 0);
    assert_eq!(no_food_out.direct_simulated_encounters, 5);

    // (b) 0-rune start under Deplete with 100% RunePreservationChance -> must NOT bootstrap fake kills!
    catalog
        .items
        .get_mut("MelvorBase:TestStaff")
        .unwrap()
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .bonuses = Some(ModifierBundle {
        global: Vec::new(),
        component: vec![comp_mod(
            "MelvorBase:MagicSpell",
            "RunePreservationChance",
            1.0,
            json!({ "Component": { "Entity": "MelvorBase:Combat", "Component": "MagicSpells" } }),
        )],
        combat_effect: Vec::new(),
    });
    let mut zero_rune_loadout = SkillLoadout::default();
    zero_rune_loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestStaff".to_string(),
    );
    zero_rune_loadout.attack_stance = Some("MelvorBase:Offensive".to_string());
    zero_rune_loadout.magic_spell = Some("MelvorBase:TestAirSpell".to_string());
    zero_rune_loadout.rune_depletion_mode = DepletionMode::Deplete;
    zero_rune_loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));
    let mut rng3 = Xoshiro256PlusPlus::seed_from_u64(9013);
    let zero_rune_out = simulate_combat_trial(
        &catalog,
        &profile,
        &zero_rune_loadout,
        &CombatTarget::Enemy("MelvorBase:CacheEasy".to_string()),
        CombatStopCondition::Kills(3),
        Some(&cache),
        &mut rng3,
    );
    assert_eq!(zero_rune_out.cache_bootstrapped_encounters, 0);
    assert_eq!(zero_rune_out.kills, 0);
    assert_eq!(
        zero_rune_out.stop_reason,
        CombatStopReason::CannotAttackDepleted
    );

    // (c) Key completeness: distinct cache entries for extra_consumables, Farming/Ranching state, Farming loadout, and non-combat levels
    let key_cache = MicroBracketCache::with_sample_count(8);
    let mut p = combat_profile(30);
    let mut l = inf_loadout.clone();
    let mut rng_k = Xoshiro256PlusPlus::seed_from_u64(9014);
    let run_one = |prof: &PlayerProfile, ld: &SkillLoadout, rng: &mut Xoshiro256PlusPlus| {
        simulate_combat_trial(
            &catalog,
            prof,
            ld,
            &CombatTarget::Enemy("MelvorBase:CacheEasy".to_string()),
            CombatStopCondition::Kills(2),
            Some(&key_cache),
            rng,
        );
    };
    run_one(&p, &l, &mut rng_k);
    assert_eq!(key_cache.len(), 1);

    l.extra_consumables.insert(
        "MelvorBase:Utility1".to_string(),
        ConsumableSlotConfig::new("MelvorBase:TestFood", DepletionMode::Infinite),
    );
    run_one(&p, &l, &mut rng_k);
    assert_eq!(
        key_cache.len(),
        2,
        "extra_consumables must affect cache key"
    );

    p.farming
        .unlocked_plots
        .insert("MelvorBase:Plot1".to_string());
    run_one(&p, &l, &mut rng_k);
    assert_eq!(
        key_cache.len(),
        3,
        "farming.unlocked_plots must affect cache key"
    );

    p.farming.plot_assignments.insert(
        "MelvorBase:Plot1".to_string(),
        FarmingPlotAssignment {
            recipe_id: Some("MelvorBase:Flower1".to_string()),
            providing_bonuses: true,
            compost_item_id: Some("MelvorBase:Compost".to_string()),
            auto_water: true,
            ..FarmingPlotAssignment::default()
        },
    );
    run_one(&p, &l, &mut rng_k);
    assert_eq!(
        key_cache.len(),
        4,
        "plot compost/auto_water must affect cache key"
    );

    p.skill_loadouts
        .insert("MelvorBase:Farming".to_string(), inf_loadout.clone());
    run_one(&p, &l, &mut rng_k);
    assert_eq!(
        key_cache.len(),
        5,
        "Farming skill loadout must affect cache key"
    );

    p.ranching
        .unlocked_lands
        .insert("MelvorBase:Land1".to_string());
    run_one(&p, &l, &mut rng_k);
    assert_eq!(
        key_cache.len(),
        6,
        "ranching.unlocked_lands must affect cache key"
    );

    p.set_skill_level("MelvorBase:Woodcutting", 75);
    run_one(&p, &l, &mut rng_k);
    assert_eq!(
        key_cache.len(),
        7,
        "non-combat skill levels must affect cache key"
    );
}

/// Finding #10: Slayer Master block-slot unlock requirements, per-monster loadout Slayer rewards,
/// and `CombatTarget::SlayerMaster` honoring explicit caller loadout & exact Kills/TargetItem/TargetLevel stops.
#[test]
fn test_slayer_per_monster_rewards_block_unlocks_and_combat_target_stops() {
    let mut catalog = base_combat_catalog();
    catalog.items.insert(
        "MelvorBase:SlayerGem".to_string(),
        simple_item("MelvorBase:SlayerGem", "Slayer Gem"),
    );

    // Slayer Cape equipping +100% PercentRewardCurrency, +100% Slayer PercentXPGained, and +1.0 TaskDoublingChance
    let mut slayer_cape = simple_item("MelvorBase:SlayerCape", "Slayer Cape");
    slayer_cape.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Helmet".to_string(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock::default(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![
                comp_mod(
                    "MelvorBase:SlayerTasks",
                    "PercentRewardCurrency",
                    1.0,
                    json!({ "Component": { "Entity": "MelvorBase:Slayer", "Component": "Tasks" } }),
                ),
                comp_mod(
                    "MelvorBase:SlayerTasks",
                    "TaskDoublingChance",
                    1.0,
                    json!({ "Component": { "Entity": "MelvorBase:Slayer", "Component": "Tasks" } }),
                ),
                comp_mod(
                    "MelvorBase:Experience",
                    "PercentXPGained",
                    1.0,
                    json!({ "Component": { "Entity": "MelvorBase:Slayer", "Component": "Experience" } }),
                ),
            ],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: false,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    catalog.items.insert(slayer_cape.id.clone(), slayer_cape);

    // Weak weapon vs fast weapon to prove explicit caller loadout overrides profile["MelvorBase:Combat"]
    let mut fast_dagger = simple_item("MelvorBase:FastDagger", "Fast Dagger");
    fast_dagger.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".to_string(),
        occupies_slots: Vec::new(),
        requirements: Vec::new(),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([
                ("MelvorBase:AttackInterval".to_string(), 500.0),
                ("MelvorBase:StabAttackBonus".to_string(), 100.0),
                ("MelvorBase:MeleeStrengthBonus".to_string(), 80.0),
            ]),
            power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: None,
        can_equip_quantity: false,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: Vec::new(),
    });
    fast_dagger.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Melee".to_string(),
        damage_type: "MelvorBase:Normal".to_string(),
        elements: vec!["MelvorBase:Neutral".to_string()],
        required_ammo_type: None,
    });
    catalog.items.insert(fast_dagger.id.clone(), fast_dagger);

    let make_mob = |id: &str| Enemy {
        id: id.to_string(),
        display_name: id.to_string(),
        icon: String::new(),
        levels: BTreeMap::from([
            ("MelvorBase:Attack".to_string(), 5),
            ("MelvorBase:Strength".to_string(), 5),
            ("MelvorBase:Defence".to_string(), 1),
            ("MelvorBase:Hitpoints".to_string(), 8), // 80 BaseMaxHP -> base Slayer XP = 14.0, base coins = 15
        ]),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 4000.0)]),
            power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 10.0)]),
            protection_ratings: BTreeMap::new(),
        },
        damage_type: Some("MelvorBase:Normal".to_string()),
        element: Some("MelvorBase:Neutral".to_string()),
        stances: vec![EnemyStanceWeight {
            stance_id: "MelvorBase:Stab".to_string(),
            weight: 1.0,
        }],
        drops: DropPool {
            fixed_items: vec![ItemRange {
                item_id: "MelvorBase:SlayerGem".to_string(),
                min_quantity: 1,
                max_quantity: 1,
            }],
            item_tables: Vec::new(),
            fixed_currencies: Vec::new(),
        },
        attacks: Vec::new(),
        passives: Vec::new(),
        requirements: Vec::new(),
        display_requirements: Vec::new(),
        ignore_completion: false,
    };
    catalog.enemies.insert(
        "MelvorBase:SlayerTargetA".to_string(),
        make_mob("MelvorBase:SlayerTargetA"),
    );
    catalog.enemies.insert(
        "MelvorBase:SlayerTargetB".to_string(),
        make_mob("MelvorBase:SlayerTargetB"),
    );
    catalog.combat_areas.insert(
        "MelvorBase:SlayerTestArea".to_string(),
        CombatArea {
            id: "MelvorBase:SlayerTestArea".to_string(),
            display_name: "Slayer Test Area".to_string(),
            icon: String::new(),
            category: "MelvorBase:SlayerAreas".to_string(),
            difficulty: None,
            darkness: 0,
            enemies: vec![
                "MelvorBase:SlayerTargetA".to_string(),
                "MelvorBase:SlayerTargetB".to_string(),
            ],
            rewards: None,
            passives: Vec::new(),
            effect: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.slayer_masters.insert(
        "MelvorBase:TestSlayerMaster10".to_string(),
        SlayerMaster {
            id: "MelvorBase:TestSlayerMaster10".to_string(),
            display_name: "Master 10".to_string(),
            icon: String::new(),
            areas: vec!["MelvorBase:SlayerTestArea".to_string()],
            unlock_requirements: Vec::new(),
            base_task_length: 10,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".to_string(),
                quantity: 10,
            },
            block_slots: vec![SlayerBlockSlot {
                id: "MelvorBase:GatedSlot".to_string(),
                unlock_requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::Level {
                        skill_id: "MelvorBase:Slayer".to_string(),
                        level: 50,
                    },
                }],
            }],
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".to_string(),
                quantity: 100,
            },
            reward_currency: "MelvorBase:SlayerCoins".to_string(),
        },
    );

    // (a) Block slot unlock check: Slayer 10 -> blocked_enemies_effective empty; Slayer 50 -> TargetB blocked!
    let mut profile = combat_profile(30);
    profile.set_skill_level("MelvorBase:Slayer", 10);
    let mut base_loadout = SkillLoadout::default();
    base_loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    base_loadout.attack_stance = Some("MelvorBase:Stab".to_string());
    base_loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), base_loadout.clone());
    let mut mcfg = SlayerMasterConfig::default();
    mcfg.blocked_enemies
        .insert("MelvorBase:SlayerTargetB".to_string());
    profile
        .slayer_preferences
        .masters
        .insert("MelvorBase:TestSlayerMaster10".to_string(), mcfg);

    let mut rng_a = Xoshiro256PlusPlus::seed_from_u64(1001);
    let locked_res = simulate_slayer_master_trial(
        &catalog,
        &profile,
        "MelvorBase:TestSlayerMaster10",
        SlayerStopCondition::Kills(1),
        None,
        &mut rng_a,
    );
    assert!(
        locked_res.blocked_enemies_effective.is_empty(),
        "Slayer Level 10 must not unlock a Level-50 block slot"
    );

    // (b) Now raise Slayer to 50 (unlocking the block slot -> ONLY TargetA rolls!) and equip SlayerCape
    // ONLY on TargetA's per-monster override loadout!
    profile.set_skill_level("MelvorBase:Slayer", 50);
    let mut cape_loadout = base_loadout.clone();
    cape_loadout.equipment.insert(
        "MelvorBase:Helmet".to_string(),
        "MelvorBase:SlayerCape".to_string(),
    );
    profile
        .slayer_preferences
        .enemy_loadouts
        .insert("MelvorBase:SlayerTargetA".to_string(), cape_loadout);

    let mut rng_b = Xoshiro256PlusPlus::seed_from_u64(1002);
    let unlocked_res = simulate_slayer_master_trial(
        &catalog,
        &profile,
        "MelvorBase:TestSlayerMaster10",
        SlayerStopCondition::Kills(5),
        None,
        &mut rng_b,
    );
    assert!(
        unlocked_res
            .blocked_enemies_effective
            .contains("MelvorBase:SlayerTargetB")
    );
    assert_eq!(unlocked_res.total_kills, 5);
    // Per kill with SlayerCape: base XP=14 * (1+1.0) * 2 (TaskDoubling=1.0) = 56 XP/kill -> 5 kills = 280 XP!
    assert!(
        approx_eq(unlocked_res.slayer_xp_gained, 280.0, 1e-6),
        "expected per-monster SlayerCape XP=280.0, got {}",
        unlocked_res.slayer_xp_gained
    );
    // Per kill coins: floor(0.1 * 80^1.15 * (1+1.0)) * 2 = floor(30.84) * 2 = 60/kill -> 5 kills = 300 coins!
    assert_eq!(unlocked_res.slayer_coins_gross, 300);

    // (c) CombatTarget::SlayerMaster dispatch:
    // Clear enemy override so default fallback is tested; profile["MelvorBase:Combat"] has slow unarmed/sword,
    // caller passes fast_dagger -> must honor caller's fast_dagger AND stop accurately at Kills(7), TargetItemQty(5), and Attack Level 2!
    profile.slayer_preferences.enemy_loadouts.clear();
    let mut fast_loadout = SkillLoadout::default();
    fast_loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:FastDagger".to_string(),
    );
    fast_loadout.attack_stance = Some("MelvorBase:Stab".to_string());
    fast_loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));

    let mut rng_c1 = Xoshiro256PlusPlus::seed_from_u64(1003);
    let slow_out = simulate_combat_trial(
        &catalog,
        &profile,
        &base_loadout,
        &CombatTarget::SlayerMaster("MelvorBase:TestSlayerMaster10".to_string()),
        CombatStopCondition::Kills(7),
        None,
        &mut rng_c1,
    );
    let mut rng_c2 = Xoshiro256PlusPlus::seed_from_u64(1003);
    let fast_out = simulate_combat_trial(
        &catalog,
        &profile,
        &fast_loadout,
        &CombatTarget::SlayerMaster("MelvorBase:TestSlayerMaster10".to_string()),
        CombatStopCondition::Kills(7),
        None,
        &mut rng_c2,
    );
    assert_eq!(fast_out.stop_reason, CombatStopReason::KillsReached);
    assert_eq!(fast_out.kills, 7);
    assert!(
        fast_out.kills_per_hr > slow_out.kills_per_hr,
        "explicit caller loadout (FastDagger) must override profile['MelvorBase:Combat'] fallback"
    );

    // TargetItemQty(5)
    let mut rng_c3 = Xoshiro256PlusPlus::seed_from_u64(1004);
    let item_out = simulate_combat_trial(
        &catalog,
        &profile,
        &fast_loadout,
        &CombatTarget::SlayerMaster("MelvorBase:TestSlayerMaster10".to_string()),
        CombatStopCondition::TargetItemQty {
            item_id: "MelvorBase:SlayerGem".to_string(),
            quantity: 5,
        },
        None,
        &mut rng_c3,
    );
    assert_eq!(item_out.stop_reason, CombatStopReason::TargetItemReached);
    assert_eq!(
        item_out.items_looted.get("MelvorBase:SlayerGem").copied(),
        Some(5)
    );

    // Non-Slayer TargetLevel (`MelvorBase:Attack` 1 -> 2 in Dynamic mode!)
    let mut dyn_profile = profile.clone();
    dyn_profile.set_skill_level("MelvorBase:Attack", 1);
    let dyn_cfg = CombatSimConfig {
        progression_mode: ProgressionMode::Dynamic,
        ..CombatSimConfig::default()
    };
    let mut rng_c4 = Xoshiro256PlusPlus::seed_from_u64(1005);
    let lvl_out = simulate_combat_trial_with_config(
        &catalog,
        &dyn_profile,
        &fast_loadout,
        &CombatTarget::SlayerMaster("MelvorBase:TestSlayerMaster10".to_string()),
        CombatStopCondition::TargetLevel {
            skill_id: "MelvorBase:Attack".to_string(),
            target_level: 2,
        },
        None,
        &dyn_cfg,
        &mut rng_c4,
    );
    assert_eq!(lvl_out.stop_reason, CombatStopReason::TargetLevelReached);
    assert!(
        lvl_out
            .final_skill_levels
            .get("MelvorBase:Attack")
            .copied()
            .unwrap_or(1)
            >= 2
    );
}

/// Finding #11: Dying on a later Dungeon wave preserves kills earned on earlier waves while
/// keeping `dungeon_clears == 0`.
#[test]
fn test_dungeon_death_preserves_earned_wave_kills() {
    let mut catalog = base_combat_catalog();
    catalog.attacks.insert(
        "MelvorBase:BossInstaKill".to_string(),
        Attack {
            id: "MelvorBase:BossInstaKill".to_string(),
            display_name: "Insta Kill".to_string(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 9999 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    catalog.enemies.insert(
        "MelvorBase:EasyWaveMob".to_string(),
        Enemy {
            id: "MelvorBase:EasyWaveMob".to_string(),
            display_name: "Easy Mob".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 1)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 10_000.0)]),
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
        },
    );
    catalog.enemies.insert(
        "MelvorBase:LethalWaveBoss".to_string(),
        Enemy {
            id: "MelvorBase:LethalWaveBoss".to_string(),
            display_name: "Lethal Boss".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 500)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 500.0)]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
                protection_ratings: BTreeMap::new(),
            },
            damage_type: Some("MelvorBase:Normal".to_string()),
            element: Some("MelvorBase:Neutral".to_string()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".to_string(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "MelvorBase:BossInstaKill".to_string(),
                chance: 1.0,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );
    catalog.dungeons.insert(
        "MelvorBase:PartialKillCrypt".to_string(),
        Dungeon {
            id: "MelvorBase:PartialKillCrypt".to_string(),
            display_name: "Partial Kill Crypt".to_string(),
            icon: String::new(),
            category: "MelvorBase:Dungeons".to_string(),
            difficulty: None,
            darkness: 0,
            waves: vec![
                DungeonWave {
                    enemies: vec![DungeonWaveEnemy {
                        enemy_id: "MelvorBase:EasyWaveMob".to_string(),
                        weight: 1.0,
                    }],
                    count: 2,
                },
                DungeonWave {
                    enemies: vec![DungeonWaveEnemy {
                        enemy_id: "MelvorBase:LethalWaveBoss".to_string(),
                        weight: 1.0,
                    }],
                    count: 1,
                },
            ],
            rewards: DropPool::default(),
            passives: Vec::new(),
            effect: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let profile = combat_profile(30);
    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    loadout.attack_stance = Some("MelvorBase:Stab".to_string());
    loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(1111);
    let out = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Dungeon("MelvorBase:PartialKillCrypt".to_string()),
        CombatStopCondition::DungeonClears(1),
        None,
        &mut rng,
    );
    assert_eq!(out.stop_reason, CombatStopReason::PlayerDied);
    assert_eq!(out.deaths, 1);
    assert_eq!(out.dungeon_clears, 0);
    assert_eq!(
        out.dungeon_enemy_kills,
        BTreeMap::from([("MelvorBase:EasyWaveMob".into(), 2)])
    );
    assert_eq!(
        out.kills, 2,
        "kills earned on Wave 1 before dying on Wave 2 must be preserved!"
    );
}

/// Finding #12: Potion present in BOTH `toolbelt` and `potion` keeps `potion.depletion_mode`
/// (`Infinite` stays `Infinite`), and element-mismatched `magic_imbuement` grants ZERO free bonuses.
#[test]
fn test_potion_in_toolbelt_preserves_infinite_and_mismatched_imbuement_no_bonus() {
    let mut catalog = base_combat_catalog();

    // Combat potion with CharacterAttacked consume trigger & +50% PercentMaxHit
    let mut pot = simple_item("MelvorBase:InfiniteTestPot", "Infinite Test Pot");
    pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:Potion".to_string(),
        requirements: Vec::new(),
        can_equip_quantity: true,
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:Character",
                "PercentMaxHit",
                0.50,
                char_ctx("Player"),
            )],
            combat_effect: Vec::new(),
        }),
        consumes_on: vec![TypedData {
            kind: "MelvorBase:CharacterAttacked".to_string(),
            data: json!({ "Chance": 1.0 }),
        }],
    });
    catalog.items.insert(pot.id.clone(), pot);

    // Fire Imbuement granting +100% PercentMaxHit — must NOT apply to TestSword (which only has Air element!)
    catalog.imbuements.insert(
        "MelvorBase:FireMismatchImb".to_string(),
        Imbuement {
            id: "MelvorBase:FireMismatchImb".to_string(),
            display_name: "Fire Mismatch".to_string(),
            icon: String::new(),
            element: "MelvorBase:Fire".to_string(),
            rune_costs: vec![ItemQty {
                item_id: "MelvorBase:FireRune".to_string(),
                quantity: 1,
            }],
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:Character",
                    "PercentMaxHit",
                    1.0,
                    char_ctx("Player"),
                )],
                combat_effect: Vec::new(),
            }),
            unlock_requirements: Vec::new(),
        },
    );

    catalog.enemies.insert(
        "MelvorBase:PotTarget".to_string(),
        Enemy {
            id: "MelvorBase:PotTarget".to_string(),
            display_name: "Pot Target".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 500)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 10_000.0)]),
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
        },
    );

    let mut profile = combat_profile(30);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:InfiniteTestPot", 1);
    profile
        .owned_pool
        .set_consumable_quantity("MelvorBase:FireRune", 100);

    // (a) Verify element-mismatched Fire imbuement on Air-only TestSword grants ZERO max_hit bonus
    let mut base_ld = SkillLoadout::default();
    base_ld.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    base_ld.attack_stance = Some("MelvorBase:Stab".to_string());
    base_ld.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));

    let mut mismatched_ld = base_ld.clone();
    mismatched_ld.magic_imbuement = Some("MelvorBase:FireMismatchImb".to_string());

    let base_sum = build_encounter_summary(
        &catalog,
        &profile,
        &base_ld,
        "MelvorBase:PotTarget",
        None,
        false,
    )
    .expect("base summary");
    let mism_sum = build_encounter_summary(
        &catalog,
        &profile,
        &mismatched_ld,
        "MelvorBase:PotTarget",
        None,
        false,
    )
    .expect("mismatched summary");
    assert_eq!(
        mism_sum.player_snapshot.max_hit, base_sum.player_snapshot.max_hit,
        "rejected element-mismatched imbuement must NOT grant free PercentMaxHit!"
    );

    // (b) Put InfiniteTestPot in BOTH `toolbelt` AND `potion` (DepletionMode::Infinite) with only 1 in bank!
    // Must stay Infinite (not deplete after 1 attack!) and continue tracking potion charges across attacks.
    let mut both_ld = base_ld.clone();
    both_ld.toolbelt.insert(
        "MelvorBase:PotionSlot".to_string(),
        "MelvorBase:InfiniteTestPot".to_string(),
    );
    both_ld.potion = Some(ConsumableSlotConfig::new(
        "MelvorBase:InfiniteTestPot",
        DepletionMode::Infinite,
    ));

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(1212);
    let out = simulate_combat_trial(
        &catalog,
        &profile,
        &both_ld,
        &CombatTarget::Enemy("MelvorBase:PotTarget".to_string()),
        CombatStopCondition::DurationHours(20.0 / 3600.0), // ~8 attacks
        None,
        &mut rng,
    );
    assert!(out.player_attacks_performed >= 5);
    assert_eq!(
        out.consumables_consumed
            .get("MelvorBase:InfiniteTestPot")
            .copied(),
        Some(out.player_attacks_performed),
        "Infinite potion in both toolbelt and potion must NEVER deplete after 1 charge!"
    );
    // Final encounter summary must STILL include the +50% PercentMaxHit potion bonus!
    assert!(
        out.encounter_summary
            .as_ref()
            .unwrap()
            .player_snapshot
            .max_hit
            > base_sum.player_snapshot.max_hit
    );
}

#[test]
fn test_wave_b_cache_bonus_event_non_poisoning_hash_env_and_equip_ammo_depletion() {
    let mut catalog = base_combat_catalog();
    // Huge Astrology bonus event (+1000% MaxHit, 2 charges on EnemyKilled)
    catalog.astrology_bonuses_events.insert(
        "MelvorBase:MegaDmgStar".to_string(),
        AstrologyBonusesEvent {
            id: "MelvorBase:MegaDmgStar".to_string(),
            display_name: "Mega Dmg Star".to_string(),
            icon: String::new(),
            event_type: "MelvorBase:Bonuses".to_string(),
            chance: 0.0,
            charges: 2,
            consumes_on: vec![TypedData {
                kind: "MelvorBase:EnemyKilled".to_string(),
                data: json!({
                    "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" }
                }),
            }],
            bonuses: Some(ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:Character",
                    "PercentMaxHit",
                    10.0,
                    char_ctx("Player"),
                )],
                combat_effect: Vec::new(),
            }),
            requirements: Vec::new(),
        },
    );
    // Arrow item equipped ONLY via loadout.equipment["MelvorBase:Ammo"] (loadout.ammo == None!)
    let mut arrow = simple_item("MelvorBase:EquipOnlyArrow", "Equip Only Arrow");
    arrow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ammo".to_string(),
        occupies_slots: vec!["MelvorBase:Ammo".to_string()],
        requirements: Vec::new(),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:RangedStrengthBonus".to_string(), 100.0)]),
            power_ratings: BTreeMap::new(),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: None,
        can_equip_quantity: true,
        attacks: Vec::new(),
        ammo_type: Some("MelvorBase:Arrows".to_string()),
        consumes_on: Vec::new(),
    });
    catalog.items.insert(arrow.id.clone(), arrow);

    catalog.enemies.insert(
        "MelvorBase:CacheDummy".to_string(),
        Enemy {
            id: "MelvorBase:CacheDummy".to_string(),
            display_name: "Cache Dummy".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 5)]), // 50 HP
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 2500.0)]),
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

    // (a) Active Astrology bonus event must NOT populate or poison shared MicroBracketCache (C1)!
    let cache = MicroBracketCache::new();
    let mut prof_star = combat_profile(30);
    prof_star.active_astrology_bonus_event = Some(ActiveAstrologyBonusEvent {
        event_id: "MelvorBase:MegaDmgStar".to_string(),
        charges_left: 2,
        is_activated: true,
    });
    let mut melee_ld = SkillLoadout::default();
    melee_ld.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    melee_ld.attack_stance = Some("MelvorBase:Stab".to_string());
    melee_ld.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));
    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..CombatSimConfig::default()
    };

    let mut rng1 = Xoshiro256PlusPlus::seed_from_u64(9001);
    let out_star = simulate_combat_trial_with_config(
        &catalog,
        &prof_star,
        &melee_ld,
        &CombatTarget::Enemy("MelvorBase:CacheDummy".to_string()),
        CombatStopCondition::Kills(30),
        Some(&cache),
        &cfg,
        &mut rng1,
    );
    assert_eq!(out_star.kills, 30);
    // Cache should STILL be empty (or unpoisoned): verify unbuffed run sharing `cache` matches direct uncached run closely!
    let prof_plain = combat_profile(30);
    let mut rng_cached = Xoshiro256PlusPlus::seed_from_u64(9002);
    let out_plain_cached = simulate_combat_trial_with_config(
        &catalog,
        &prof_plain,
        &melee_ld,
        &CombatTarget::Enemy("MelvorBase:CacheDummy".to_string()),
        CombatStopCondition::Kills(30),
        Some(&cache),
        &cfg,
        &mut rng_cached,
    );
    let mut rng_direct = Xoshiro256PlusPlus::seed_from_u64(9002);
    let out_plain_direct = simulate_combat_trial_with_config(
        &catalog,
        &prof_plain,
        &melee_ld,
        &CombatTarget::Enemy("MelvorBase:CacheDummy".to_string()),
        CombatStopCondition::Kills(30),
        None,
        &cfg,
        &mut rng_direct,
    );
    // If MegaDmgStar (+1000% MaxHit) had poisoned the cache, out_plain_cached would be ~3x faster than direct!
    let ratio = out_plain_cached.elapsed_ticks as f64 / out_plain_direct.elapsed_ticks as f64;
    assert!(
        (0.70..=1.35).contains(&ratio),
        "Active Astrology bonus event poisoned MicroBracketCache! cached={} ticks vs direct={} ticks",
        out_plain_cached.elapsed_ticks,
        out_plain_direct.elapsed_ticks
    );

    // (b) Ammo equipped ONLY via equipment["MelvorBase:Ammo"] (loadout.ammo == None) must deplete
    //     at exact owned stock (5 arrows) in BOTH cached and direct combat simulations (C3)!
    let mut prof_ammo = combat_profile(30);
    prof_ammo
        .owned_pool
        .set_consumable_quantity("MelvorBase:EquipOnlyArrow", 5);
    let mut bow_ld = SkillLoadout::default();
    bow_ld.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestBow".to_string(),
    );
    bow_ld.equipment.insert(
        "MelvorBase:Ammo".to_string(),
        "MelvorBase:EquipOnlyArrow".to_string(),
    );
    bow_ld.attack_stance = Some("MelvorBase:Accurate".to_string());
    bow_ld.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));

    let ammo_cache = MicroBracketCache::new();
    for (label, maybe_cache) in [("direct", None), ("cached", Some(&ammo_cache))] {
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(9003);
        let out = simulate_combat_trial_with_config(
            &catalog,
            &prof_ammo,
            &bow_ld,
            &CombatTarget::Enemy("MelvorBase:CacheDummy".to_string()),
            CombatStopCondition::Kills(100),
            maybe_cache,
            &cfg,
            &mut rng,
        );
        assert_eq!(
            out.ammo_consumed, 5,
            "{label}: equipment-only ammo must consume exactly 5 owned arrows and never give infinite free ammo"
        );
        assert_eq!(
            out.stop_reason,
            CombatStopReason::CannotAttackDepleted,
            "{label}: bow requiring arrows must stop with CannotAttackDepleted once equipment-only ammo depletes"
        );
    }
}

#[test]
fn test_wave_b_unaffordable_secondary_prayer_and_imbuement_deactivation() {
    // (a) Unaffordable secondary prayer deactivates synchronously when Player prayer drains (C2)
    {
        let mut catalog = base_combat_catalog();
        catalog.attacks.insert(
            "MelvorBase:Fixed10".to_string(),
            Attack {
                id: "MelvorBase:Fixed10".to_string(),
                display_name: "Fixed 10".to_string(),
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
        catalog.attacks.insert(
            "MelvorBase:EnemyFixed100".to_string(),
            Attack {
                id: "MelvorBase:EnemyFixed100".to_string(),
                display_name: "Enemy Fixed 100".to_string(),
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
                pre_hit_effects: Vec::new(),
                on_hit_effects: Vec::new(),
            },
        );
        // Make TestDefPrayer grant +0.50 FlatResistance (cost 3 on Enemy turn)
        let def_pr = catalog.prayers.get_mut("MelvorBase:TestDefPrayer").unwrap();
        def_pr.bonuses = Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:Target",
                "FlatResistance",
                0.50,
                char_ctx("Player"),
            )],
            combat_effect: Vec::new(),
        });
        let sword = catalog.items.get_mut("MelvorBase:TestSword").unwrap();
        let eq = sword.capabilities.equipment.as_mut().unwrap();
        eq.stats
            .stats
            .insert("MelvorBase:AttackInterval".to_string(), 1000.0);
        eq.attacks = vec![AttackChance {
            attack_id: "MelvorBase:Fixed10".to_string(),
            chance: 1.0,
        }];
        catalog.enemies.insert(
            "MelvorBase:PrayerCheckEnemy".to_string(),
            Enemy {
                id: "MelvorBase:PrayerCheckEnemy".to_string(),
                display_name: "Prayer Check Enemy".to_string(),
                icon: String::new(),
                levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 50)]), // 500 HP
                stats: CombatStatsBlock {
                    stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 1500.0)]),
                    power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
                    protection_ratings: BTreeMap::new(),
                },
                damage_type: Some("MelvorBase:Normal".to_string()),
                element: Some("MelvorBase:Neutral".to_string()),
                stances: vec![EnemyStanceWeight {
                    stance_id: "MelvorBase:Stab".to_string(),
                    weight: 1.0,
                }],
                drops: DropPool::default(),
                attacks: vec![AttackChance {
                    attack_id: "MelvorBase:EnemyFixed100".to_string(),
                    chance: 1.0,
                }],
                passives: Vec::new(),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
                ignore_completion: false,
            },
        );

        let mut profile = combat_profile(50);
        // Only 6 PrayerPoints: Player attacks at t=1.0s consuming 4 (TestOffPrayer) -> 2 left!
        // TestDefPrayer (cost 3 > 2) MUST be immediately deactivated before Enemy attacks at t=1.5s!
        profile
            .owned_pool
            .set_currency("MelvorBase:PrayerPoints", 6);
        let mut loadout = SkillLoadout::default();
        loadout.equipment.insert(
            "MelvorBase:Weapon".to_string(),
            "MelvorBase:TestSword".to_string(),
        );
        loadout.attack_stance = Some("MelvorBase:Stab".to_string());
        loadout.prayers.insert(
            "MelvorBase:CombatSlot1".to_string(),
            "MelvorBase:TestOffPrayer".to_string(), // cost 4
        );
        loadout.prayers.insert(
            "MelvorBase:CombatSlot2".to_string(),
            "MelvorBase:TestDefPrayer".to_string(), // cost 3, +50% DR
        );
        loadout.food = Some(ConsumableSlotConfig::new(
            "MelvorBase:TestFood",
            DepletionMode::Infinite,
        ));

        let mut rng = Xoshiro256PlusPlus::seed_from_u64(9004);
        let out = simulate_combat_trial(
            &catalog,
            &profile,
            &loadout,
            &CombatTarget::Enemy("MelvorBase:PrayerCheckEnemy".to_string()),
            CombatStopCondition::DurationHours(5.0 / 3600.0), // 3.0s spawn + 2.0s fight: 1 player attack at 4.0s, 1 enemy attack at 4.5s
            None,
            &mut rng,
        );
        assert_eq!(out.prayer_points_consumed, 4);
        assert_eq!(out.enemy_attacks_performed, 1);
        // Without TestDefPrayer's +50% DR, EnemyFixed100 deals full 100 damage (not 50)!
        assert_eq!(
            out.total_damage_taken_by_player, 100,
            "Unaffordable TestDefPrayer (cost 3 > 2 left) must deactivate immediately and NOT grant free 50% DR"
        );
    }

    // (b) Imbuement rune exhaustion deactivates imbuement BEFORE the attack hit (M2)
    {
        let mut catalog = base_combat_catalog();
        catalog.items.insert(
            "MelvorBase:TestRune".to_string(),
            simple_item("MelvorBase:TestRune", "Test Rune"),
        );
        catalog.imbuements.insert(
            "MelvorBase:MegaImbue".to_string(),
            Imbuement {
                id: "MelvorBase:MegaImbue".to_string(),
                display_name: "Mega Imbue".to_string(),
                icon: String::new(),
                element: "MelvorBase:Air".to_string(),
                unlock_requirements: Vec::new(),
                rune_costs: vec![ItemQty {
                    item_id: "MelvorBase:TestRune".to_string(),
                    quantity: 2,
                }],
                bonuses: Some(ModifierBundle {
                    global: Vec::new(),
                    component: vec![comp_mod(
                        "MelvorBase:Character",
                        "PercentMaxHit",
                        5.0, // +500% MaxHit when active!
                        char_ctx("Player"),
                    )],
                    combat_effect: Vec::new(),
                }),
            },
        );
        // Unavoidable basic hit using Player's MaxHit
        catalog.attacks.insert(
            "MelvorBase:PlayerMaxHit".to_string(),
            Attack {
                id: "MelvorBase:PlayerMaxHit".to_string(),
                display_name: "Max Hit".to_string(),
                damage_type: None,
                hits: vec![json!({
                    "Count": 1,
                    "Interval": 1,
                    "Damage": [{
                        "Character": "Attacker",
                        "Formula": { "Type": "MelvorBase:MaxHit", "Data": { "Percent": 1.0 } }
                    }]
                })],
                is_avoidable: false,
                pre_hit_effects: Vec::new(),
                on_hit_effects: Vec::new(),
            },
        );
        let sword = catalog.items.get_mut("MelvorBase:TestSword").unwrap();
        let eq = sword.capabilities.equipment.as_mut().unwrap();
        eq.stats
            .stats
            .insert("MelvorBase:AttackInterval".to_string(), 1000.0);
        eq.attacks = vec![AttackChance {
            attack_id: "MelvorBase:PlayerMaxHit".to_string(),
            chance: 1.0,
        }];
        catalog.enemies.insert(
            "MelvorBase:ImbueTarget".to_string(),
            Enemy {
                id: "MelvorBase:ImbueTarget".to_string(),
                display_name: "Imbue Target".to_string(),
                icon: String::new(),
                levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 500)]),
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

        let prof_no_imb = combat_profile(20);
        let mut prof_short_runes = combat_profile(20);
        // Only 1 rune owned (need 2 per attack!) -> cannot afford even attack #1!
        prof_short_runes
            .owned_pool
            .set_consumable_quantity("MelvorBase:TestRune", 1);

        let mut base_ld = SkillLoadout::default();
        base_ld.equipment.insert(
            "MelvorBase:Weapon".to_string(),
            "MelvorBase:TestSword".to_string(),
        );
        base_ld.attack_stance = Some("MelvorBase:Stab".to_string());
        base_ld.food = Some(ConsumableSlotConfig::new(
            "MelvorBase:TestFood",
            DepletionMode::Infinite,
        ));
        let mut imb_ld = base_ld.clone();
        imb_ld.magic_imbuement = Some("MelvorBase:MegaImbue".to_string());

        let cfg = CombatSimConfig {
            progression_mode: ProgressionMode::FrozenSnapshot,
            ..CombatSimConfig::default()
        };
        let mut rng_a = Xoshiro256PlusPlus::seed_from_u64(9005);
        let out_base = simulate_combat_trial_with_config(
            &catalog,
            &prof_no_imb,
            &base_ld,
            &CombatTarget::Enemy("MelvorBase:ImbueTarget".to_string()),
            CombatStopCondition::DurationHours(4.5 / 3600.0), // 3.0s spawn + 1.5s fight (1 attack at 4.0s)
            None,
            &cfg,
            &mut rng_a,
        );
        let mut rng_b = Xoshiro256PlusPlus::seed_from_u64(9005);
        let out_short = simulate_combat_trial_with_config(
            &catalog,
            &prof_short_runes,
            &imb_ld,
            &CombatTarget::Enemy("MelvorBase:ImbueTarget".to_string()),
            CombatStopCondition::DurationHours(4.5 / 3600.0),
            None,
            &cfg,
            &mut rng_b,
        );
        assert_eq!(out_base.player_attacks_performed, 1);
        assert_eq!(out_short.player_attacks_performed, 1);
        assert_eq!(
            out_short.total_damage_dealt_to_enemy, out_base.total_damage_dealt_to_enemy,
            "Unaffordable imbuement must deactivate BEFORE hit so it grants 0 free damage bonus"
        );
    }
}

#[test]
fn test_wave_b_effect_and_reflect_lifesteal_min1_and_reflect_food_eaten() {
    let mut catalog = base_combat_catalog();
    // 1. Burn effect: 100 dmg per proc (interval 400ms, 1 proc)
    catalog.damage_over_time_effects.insert(
        "MelvorBase:BigBurn".to_string(),
        CombatEffectDef {
            id: "MelvorBase:BigBurn".to_string(),
            display_name: "Big Burn".to_string(),
            icon: String::new(),
            is_positive: false,
            modifiers: mi2_data::Shared::new(Vec::new()),
            default_turns: None,
            default_attacks: None,
            removal_effect: None,
            proc_interval: Some(400.0),
            proc_count: Some(1),
            damage_per_proc: Some(json!({
                "Character": "Source",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 100 } }
            })),
            percent_damage_dealt_per_proc: None,
            damage_per_turn: None,
            healing_per_turn: None,
            max_stacks: Some(1),
            default_stacks_to_add: Some(1),
            stacks_required: None,
            remove_on_miss: None,
            should_interrupt_turn: Some(false),
            default_min_stacks: None,
            default_max_stacks: None,
        },
    );
    // Player attack deals 10 dmg and applies BigBurn (100 dmg) to Target
    catalog.attacks.insert(
        "MelvorBase:BurnSlash".to_string(),
        Attack {
            id: "MelvorBase:BurnSlash".to_string(),
            display_name: "Burn Slash".to_string(),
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
            on_hit_effects: vec![json!({
                "AppliesTo": "Target",
                "Chance": 1.0,
                "Effect": {
                    "Type": "MelvorBase:DamageOverTime",
                    "Data": { "Effect": "MelvorBase:BigBurn" }
                }
            })],
        },
    );
    // Enemy attack deals 150 dmg to drop Player HP (500 -> 350, still above 175 auto-eat threshold)
    catalog.attacks.insert(
        "MelvorBase:EnemySlap150".to_string(),
        Attack {
            id: "MelvorBase:EnemySlap150".to_string(),
            display_name: "Slap 150".to_string(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 150 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );

    // Passive giving Enemy tiny reflect (0.01% of 10 dmg => raw_ref == 0 -> min 1 dmg reflected!) + 100% Lifesteal
    catalog.combat_passives.insert(
        "MelvorBase:TinyReflectLifesteal".to_string(),
        CombatPassive {
            id: "MelvorBase:TinyReflectLifesteal".to_string(),
            display_name: "Tiny Reflect Lifesteal".to_string(),
            modifiers: ModifierBundle {
                global: Vec::new(),
                component: vec![
                    comp_mod(
                        "MelvorBase:Character",
                        "PercentAttackReflect",
                        0.001,
                        placeholder_char_ctx(),
                    ),
                    comp_mod(
                        "MelvorBase:Character",
                        "FlatCombatStatValue",
                        1.0,
                        json!({
                            "Component": { "Entity": "Placeholder:Placeholder", "Component": "Placeholder" },
                            "CombatStat": "MelvorBase:Lifesteal"
                        }),
                    ),
                ],
                combat_effect: Vec::new(),
            },
        },
    );
    // Passive giving Enemy massive reflect (5000% of 10 = 500 dmg -> clamped to HP-1, triggering Auto-Eat!)
    catalog.combat_passives.insert(
        "MelvorBase:HugeReflect".to_string(),
        CombatPassive {
            id: "MelvorBase:HugeReflect".to_string(),
            display_name: "Huge Reflect".to_string(),
            modifiers: ModifierBundle {
                global: Vec::new(),
                component: vec![comp_mod(
                    "MelvorBase:Character",
                    "PercentAttackReflect",
                    50.0,
                    placeholder_char_ctx(),
                )],
                combat_effect: Vec::new(),
            },
        },
    );
    // Player Lifesteal = 1.0 via shop purchase
    catalog.shop_purchases.insert(
        "MelvorBase:FullLifesteal".to_string(),
        ShopPurchase {
            id: "MelvorBase:FullLifesteal".to_string(),
            display_name: "Full Lifesteal".to_string(),
            icon: String::new(),
            description: None,
            subcategory: "Test".to_string(),
            provides: ShopProvides {
                bonuses: Some(ModifierBundle {
                    global: Vec::new(),
                    component: vec![comp_mod(
                        "MelvorBase:Character",
                        "FlatCombatStatValue",
                        1.0,
                        json!({
                            "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                            "CombatStat": "MelvorBase:Lifesteal"
                        }),
                    )],
                    combat_effect: Vec::new(),
                }),
                ..Default::default()
            },
            costs: CostBundle::default(),
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    // Consumable triggering on FoodEaten
    catalog.toolbelt_slots.insert(
        "MelvorBase:FoodTrigSlot".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:FoodTrigSlot".to_string(),
            display_name: "Food Trig".to_string(),
            skill_id: Some("MelvorBase:Combat".to_string()),
            fits_type: "MelvorBase:FoodTrig".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    let mut food_trig_pot = simple_item("MelvorBase:FoodTriggerPot", "Food Trigger Pot");
    food_trig_pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:FoodTrigSlot".to_string(),
        requirements: Vec::new(),
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:FoodEaten".to_string(),
            data: json!({
                "Component": { "Entity": "MelvorBase:Combat", "Component": "Player" }
            }),
        }],
    });
    catalog
        .items
        .insert(food_trig_pot.id.clone(), food_trig_pot);

    let sword = catalog.items.get_mut("MelvorBase:TestSword").unwrap();
    let eq = sword.capabilities.equipment.as_mut().unwrap();
    eq.stats
        .stats
        .insert("MelvorBase:AttackInterval".to_string(), 1000.0);
    eq.attacks = vec![AttackChance {
        attack_id: "MelvorBase:BurnSlash".to_string(),
        chance: 1.0,
    }];

    // (a) Tiny reflect (min 1 dmg!) + CombatEffect Lifesteal (H1 + M1):
    // Enemy hits at 0.5s for 150 (Player 500 -> 350). Player hits at 1.0s for 10 (+10 LS, -1 tiny reflect!).
    // Burn ticks at 1.4s for 100 dmg -> Player heals +100 via character Lifesteal (359 -> 459)!
    // Enemy hits again at 2.0s for 150 -> WITHOUT Burn Lifesteal Player would drop to 209 (still >175),
    // wait: use 280 enemy hit at 0.5s (500 -> 220), second 100 hit at 1.8s:
    //   With Burn Lifesteal: 220 + 10 - 1 + 100 = 329 -> 329 - 100 = 229 > 175 => 0 food eaten!
    //   Without Burn Lifesteal: 220 + 10 - 1 = 229 -> 229 - 100 = 129 <= 175 => Auto-Eat triggers!
    catalog
        .attacks
        .get_mut("MelvorBase:EnemySlap150")
        .unwrap()
        .hits = vec![json!({
        "Count": 1,
        "Interval": 1,
        "Damage": [{
            "Character": "Attacker",
            "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 180 } }
        }]
    })];
    catalog.enemies.insert(
        "MelvorBase:ReflectBurnEnemy".to_string(),
        Enemy {
            id: "MelvorBase:ReflectBurnEnemy".to_string(),
            display_name: "Reflect Burn Enemy".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 200)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 800.0)]),
                power_ratings: BTreeMap::from([("MelvorBase:Normal".to_string(), 100.0)]),
                protection_ratings: BTreeMap::new(),
            },
            damage_type: Some("MelvorBase:Normal".to_string()),
            element: Some("MelvorBase:Neutral".to_string()),
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".to_string(),
                weight: 1.0,
            }],
            drops: DropPool::default(),
            attacks: vec![AttackChance {
                attack_id: "MelvorBase:EnemySlap150".to_string(),
                chance: 1.0,
            }],
            passives: vec!["MelvorBase:TinyReflectLifesteal".to_string()],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );
    let mut profile = combat_profile(50); // 500 HP, threshold = 175 HP
    profile
        .shop_purchases
        .insert("MelvorBase:FullLifesteal".to_string(), 1);
    let mut loadout = SkillLoadout::default();
    loadout.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    loadout.attack_stance = Some("MelvorBase:Stab".to_string());
    loadout.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));

    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..CombatSimConfig::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(9006);
    // Run 4.7s (3.0s initial spawn + 1.7s fight):
    // fight t=0.8s: Enemy deals 180 (500 -> 320).
    // fight t=1.0s: Player deals 10 (+10 LS -> 330), TinyReflect reflects min 1 dmg (330 -> 329)!
    // fight t=1.4s: BigBurn deals 100 -> Player Lifesteal heals +100 (329 -> 429)!
    // fight t=1.6s: Enemy deals 180 (429 -> 249 > 175 threshold => 0 food eaten! Without Burn LS: 329-180=149<=175 => eats food!).
    let out = simulate_combat_trial_with_config(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy("MelvorBase:ReflectBurnEnemy".to_string()),
        CombatStopCondition::DurationHours(4.7 / 3600.0),
        None,
        &cfg,
        &mut rng,
    );
    assert_eq!(out.enemy_attacks_performed, 2);
    assert_eq!(out.player_attacks_performed, 1);
    // Total damage taken = 180 + 1 (tiny reflect minimum!) + 180 = 361!
    assert_eq!(
        out.total_damage_taken_by_player, 361,
        "PercentAttackReflect > 0 must reflect at least 1 damage even when raw_ref == 0"
    );
    assert_eq!(
        out.food_consumed, 0,
        "CombatEffect damage must heal Player via character Lifesteal (keeping HP above Auto-Eat threshold)"
    );

    // (b) Huge reflect triggers Auto-Eat -> fires FoodEaten consumable trigger & marks food_active=false on exhaustion (H6)!
    catalog
        .enemies
        .get_mut("MelvorBase:ReflectBurnEnemy")
        .unwrap()
        .passives = vec!["MelvorBase:HugeReflect".to_string()];
    catalog
        .enemies
        .get_mut("MelvorBase:ReflectBurnEnemy")
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".to_string(), 50_000.0);
    let prof_refl = combat_profile(50);
    let mut ld_refl = loadout.clone();
    ld_refl.food = Some(ConsumableSlotConfig {
        item_id: "MelvorBase:TestFood".to_string(),
        depletion_mode: DepletionMode::Deplete,
        quantity_override: Some(1), // exactly 1 food!
        enabled: true,
    });
    ld_refl.potion = Some(ConsumableSlotConfig::new(
        "MelvorBase:FoodTriggerPot",
        DepletionMode::Infinite,
    ));
    let mut rng_r = Xoshiro256PlusPlus::seed_from_u64(9007);
    let out_r = simulate_combat_trial_with_config(
        &catalog,
        &prof_refl,
        &ld_refl,
        &CombatTarget::Enemy("MelvorBase:ReflectBurnEnemy".to_string()),
        CombatStopCondition::DurationHours(4.5 / 3600.0), // 3.0s spawn + 1.5s fight (1 player hit at 4.0s)
        None,
        &cfg,
        &mut rng_r,
    );
    assert_eq!(out_r.food_consumed, 1);
    assert_eq!(
        out_r
            .consumables_consumed
            .get("MelvorBase:FoodTriggerPot")
            .copied(),
        Some(1),
        "Auto-Eat triggered by Reflect must fire FoodEaten consumable triggers"
    );
}

#[test]
fn test_wave_b_spawn_tick180_dot_cnf_extra_consumables_lantern_and_equip_pres() {
    let mut catalog = base_combat_catalog();
    // 1. Spawn-phase tick 180 DoT with Armour subtraction & Auto-Eat (H7)
    // Enemy applies Burn (proc_interval = 1800ms, 1 proc, 100 dmg) at t=0.5s, dies at t=0.6s ->
    // During 1800ms (180-tick) spawn wait, Burn proc lands on tick 170 (or set proc_interval=1900ms -> lands right on tick 180 of spawn!).
    // Attack happens at t=0.5s (tick 50), Enemy dies at t=0.6s (tick 60).
    // 1900ms proc_interval -> timer counts 10 ticks during fight (50..60) + 180 ticks during spawn -> triggers ON spawn tick 180!
    catalog.damage_over_time_effects.insert(
        "MelvorBase:Tick180Burn".to_string(),
        CombatEffectDef {
            id: "MelvorBase:Tick180Burn".to_string(),
            display_name: "Tick 180 Burn".to_string(),
            icon: String::new(),
            is_positive: false,
            modifiers: mi2_data::Shared::new(Vec::new()),
            default_turns: None,
            default_attacks: None,
            removal_effect: None,
            proc_interval: Some(3100.0), // 100ms in fight + 3000ms (180 ticks) spawn -> fires RIGHT ON spawn tick 180!
            proc_count: Some(1),
            damage_per_proc: Some(json!({
                "Character": "Source",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 20 } }
            })),
            percent_damage_dealt_per_proc: None,
            damage_per_turn: None,
            healing_per_turn: None,
            max_stacks: Some(1),
            default_stacks_to_add: Some(1),
            stacks_required: None,
            remove_on_miss: None,
            should_interrupt_turn: Some(false),
            default_min_stacks: None,
            default_max_stacks: None,
        },
    );
    catalog.attacks.insert(
        "MelvorBase:ApplyTick180Burn".to_string(),
        Attack {
            id: "MelvorBase:ApplyTick180Burn".to_string(),
            display_name: "Apply Tick 180 Burn".to_string(),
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
            pre_hit_effects: Vec::new(),
            on_hit_effects: vec![json!({
                "AppliesTo": "Target",
                "Chance": 1.0,
                "Effect": {
                    "Type": "MelvorBase:DamageOverTime",
                    "Data": { "Effect": "MelvorBase:Tick180Burn" }
                }
            })],
        },
    );
    catalog.attacks.insert(
        "MelvorBase:OneShotEnemy".to_string(),
        Attack {
            id: "MelvorBase:OneShotEnemy".to_string(),
            display_name: "One Shot Enemy".to_string(),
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
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    let sword = catalog.items.get_mut("MelvorBase:TestSword").unwrap();
    let eq = sword.capabilities.equipment.as_mut().unwrap();
    eq.stats
        .stats
        .insert("MelvorBase:AttackInterval".to_string(), 600.0);
    eq.attacks = vec![AttackChance {
        attack_id: "MelvorBase:OneShotEnemy".to_string(),
        chance: 1.0,
    }];

    // CombatArea + Category for CNF test (H8) & Lit Lantern test (H9)
    catalog.combat_area_categories.insert(
        "MelvorBase:DarkCat".to_string(),
        CombatAreaCategory {
            id: "MelvorBase:DarkCat".to_string(),
            display_name: "Dark".to_string(),
            icon: String::new(),
            description: None,
            bonuses: None,
        },
    );
    catalog.combat_areas.insert(
        "MelvorBase:DarkZone".to_string(),
        CombatArea {
            id: "MelvorBase:DarkZone".to_string(),
            display_name: "Dark Zone".to_string(),
            icon: String::new(),
            category: "MelvorBase:DarkCat".to_string(),
            difficulty: None,
            darkness: 1,
            enemies: vec!["MelvorBase:SpawnDotMob".to_string()],
            passives: Vec::new(),
            effect: None,
            rewards: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.enemies.insert(
        "MelvorBase:SpawnDotMob".to_string(),
        Enemy {
            id: "MelvorBase:SpawnDotMob".to_string(),
            display_name: "Spawn Dot Mob".to_string(),
            icon: String::new(),
            levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 1)]),
            stats: CombatStatsBlock {
                stats: BTreeMap::from([("MelvorBase:AttackInterval".to_string(), 500.0)]),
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
            attacks: vec![AttackChance {
                attack_id: "MelvorBase:ApplyTick180Burn".to_string(),
                chance: 1.0,
            }],
            passives: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            ignore_completion: false,
        },
    );

    // Extra consumable with CNF ConditionGroup: [InDarkZone(IsOr=false), InOther(IsOr=true), HasWard(IsOr=false)]
    // CNF = (InDarkZone || InOther) && HasWard => TRUE && FALSE == FALSE!
    // Broken DNF would have evaluated (TRUE) || (FALSE && FALSE) == TRUE!
    catalog.toolbelt_slots.insert(
        "MelvorBase:ExtraSlot1".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:ExtraSlot1".to_string(),
            display_name: "Extra 1".to_string(),
            skill_id: Some("MelvorBase:Combat".to_string()),
            fits_type: "MelvorBase:Extra1".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    catalog.toolbelt_slots.insert(
        "MelvorBase:ExtraSlot2".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:ExtraSlot2".to_string(),
            display_name: "Extra 2".to_string(),
            skill_id: Some("MelvorBase:Combat".to_string()),
            fits_type: "MelvorBase:Extra2".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    let mut cnf_pot = simple_item("MelvorBase:CnfFalsePot", "CNF False Pot");
    cnf_pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:ExtraSlot1".to_string(),
        requirements: Vec::new(),
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:CharacterTurnEnded".to_string(),
            data: json!({
                "Conditions": [
                    { "Type": "MelvorBase:CombatInArea", "Data": { "Areas": ["MelvorBase:DarkZone"], "AreaCategories": [], "IsOr": false } },
                    { "Type": "MelvorBase:CombatInArea", "Data": { "Areas": ["MelvorBase:NonExistent"], "AreaCategories": [], "IsOr": true } },
                    { "Type": "MelvorBase:CharacterHasWard", "Data": { "Component": { "Entity": "MelvorBase:Combat", "Component": "Enemy" }, "MinWard": null, "MaxWard": null, "IsOr": false } }
                ]
            }),
        }],
    });
    catalog.items.insert(cnf_pot.id.clone(), cnf_pot);

    // Second extra_consumables item with true condition (verifies extra_consumables trigger registration, H9!)
    let mut extra_true_pot = simple_item("MelvorBase:ExtraTruePot", "Extra True Pot");
    extra_true_pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:ExtraSlot2".to_string(),
        requirements: Vec::new(),
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:CharacterTurnEnded".to_string(),
            data: json!({}),
        }],
    });
    catalog
        .items
        .insert(extra_true_pot.id.clone(), extra_true_pot);

    // Lit Lantern in Offhand: grants +50 Armour, consumes on CharacterAttacked in DarkCat!
    let mut lantern = simple_item("MelvorBase:TestLitLantern", "Test Lit Lantern");
    lantern.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Offhand".to_string(),
        occupies_slots: vec!["MelvorBase:Offhand".to_string()],
        requirements: Vec::new(),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:Armour".to_string(), 10.0)]),
            power_ratings: BTreeMap::new(),
            protection_ratings: BTreeMap::new(),
        },
        bonuses: None,
        can_equip_quantity: true,
        attacks: Vec::new(),
        ammo_type: None,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:CharacterAttacked".to_string(),
            data: json!({
                "Conditions": [
                    { "Type": "MelvorBase:CombatInArea", "Data": { "Areas": [], "AreaCategories": ["MelvorBase:DarkCat"], "IsOr": false } }
                ]
            }),
        }],
    });
    catalog.items.insert(lantern.id.clone(), lantern);

    // Shop purchase granting 100% Equipment::PreservationChance (L1)
    catalog.shop_purchases.insert(
        "MelvorBase:EquipPres100".to_string(),
        ShopPurchase {
            id: "MelvorBase:EquipPres100".to_string(),
            display_name: "Equip Pres 100".to_string(),
            icon: String::new(),
            description: None,
            subcategory: "Test".to_string(),
            provides: ShopProvides {
                bonuses: Some(ModifierBundle {
                    global: Vec::new(),
                    component: vec![comp_mod(
                        "MelvorBase:Equipment",
                        "PreservationChance",
                        1.0,
                        json!({ "Component": { "Entity": "MelvorBase:Combat", "Component": "Equipment" } }),
                    )],
                    combat_effect: Vec::new(),
                }),
                ..Default::default()
            },
            costs: CostBundle::default(),
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    // Run 2 kills (1 full spawn phase between kill 1 & kill 2!) with 0-stock Lit Lantern vs preserved Lantern:
    // (a) 0-stock Lit Lantern in Deplete mode must be deactivated immediately at startup (Armour == 0 -> Burn deals full 20 on tick 180!)
    let prof_zero = combat_profile(20);
    // owned_pool has 0 TestLitLantern!
    let mut ld = SkillLoadout::default();
    ld.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    ld.equipment.insert(
        "MelvorBase:Offhand".to_string(),
        "MelvorBase:TestLitLantern".to_string(),
    );
    ld.attack_stance = Some("MelvorBase:Stab".to_string());
    ld.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));
    ld.extra_consumables.insert(
        "MelvorBase:ExtraSlot1".to_string(),
        ConsumableSlotConfig::new("MelvorBase:CnfFalsePot", DepletionMode::Infinite),
    );
    ld.extra_consumables.insert(
        "MelvorBase:ExtraSlot2".to_string(),
        ConsumableSlotConfig::new("MelvorBase:ExtraTruePot", DepletionMode::Infinite),
    );
    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..CombatSimConfig::default()
    };
    let mut rng_a = Xoshiro256PlusPlus::seed_from_u64(9008);
    let out_zero = simulate_combat_trial_with_config(
        &catalog,
        &prof_zero,
        &ld,
        &CombatTarget::EnemyInArea {
            area_id: "MelvorBase:DarkZone".to_string(),
            enemy_id: "MelvorBase:SpawnDotMob".to_string(),
        },
        CombatStopCondition::Kills(2),
        None,
        &cfg,
        &mut rng_a,
    );
    assert_eq!(out_zero.kills, 2);
    // Kill 1: 1 direct dmg + spawn tick-180 Burn (20 dmg, 0 Armour since 0-stock Lantern depleted!).
    // Kill 2: 1 direct dmg (no spawn wait after last kill!). Total = 22!
    assert_eq!(
        out_zero.total_damage_taken_by_player, 22,
        "Spawn tick 180 Burn must fire for full 20 dmg when 0-stock Lit Lantern is depleted"
    );
    assert_eq!(
        out_zero
            .consumables_consumed
            .get("MelvorBase:CnfFalsePot")
            .copied()
            .unwrap_or(0),
        0,
        "CNF (true || false) && false must evaluate to false"
    );
    assert_eq!(
        out_zero
            .consumables_consumed
            .get("MelvorBase:ExtraTruePot")
            .copied(),
        Some(2),
        "extra_consumables item must fire its ConsumesOn trigger"
    );
    assert_eq!(
        out_zero
            .consumables_consumed
            .get("MelvorBase:TestLitLantern")
            .copied()
            .unwrap_or(0),
        0,
        "0-stock Lit Lantern must stay depleted"
    );

    // (b) Stock = 1 Lit Lantern + 100% Equipment::PreservationChance -> stays active, Armour 10 subtracts from spawn-phase Burn (20 - 10 = 10), and 0 Lantern charges consumed (L1)!
    let mut prof_pres = combat_profile(20);
    prof_pres
        .owned_pool
        .set_consumable_quantity("MelvorBase:TestLitLantern", 1);
    prof_pres
        .shop_purchases
        .insert("MelvorBase:EquipPres100".to_string(), 1);
    let mut rng_b = Xoshiro256PlusPlus::seed_from_u64(9009);
    let out_pres = simulate_combat_trial_with_config(
        &catalog,
        &prof_pres,
        &ld,
        &CombatTarget::EnemyInArea {
            area_id: "MelvorBase:DarkZone".to_string(),
            enemy_id: "MelvorBase:SpawnDotMob".to_string(),
        },
        CombatStopCondition::Kills(2),
        None,
        &cfg,
        &mut rng_b,
    );
    // Kill 1: 1 dmg (min 1 after Armour 10) + spawn tick-180 Burn (20 - 10 Armour = 10!). Kill 2: 1 dmg. Total = 12!
    assert_eq!(
        out_pres.total_damage_taken_by_player, 12,
        "Spawn-phase DoT must subtract live Player Armour (20 - 10 = 10)"
    );
    assert_eq!(
        out_pres
            .consumables_consumed
            .get("MelvorBase:TestLitLantern")
            .copied()
            .unwrap_or(0),
        0,
        "100% Equipment::PreservationChance must preserve Lit Lantern charges"
    );
}

#[test]
fn test_wave_b_slayer_mid_task_potion_depletion_unlock_blocks_and_telemetry() {
    let mut catalog = base_combat_catalog();
    catalog.attacks.insert(
        "MelvorBase:SlayerZap".to_string(),
        Attack {
            id: "MelvorBase:SlayerZap".to_string(),
            display_name: "Slayer Zap".to_string(),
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
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    let sword = catalog.items.get_mut("MelvorBase:TestSword").unwrap();
    let eq = sword.capabilities.equipment.as_mut().unwrap();
    eq.stats
        .stats
        .insert("MelvorBase:AttackInterval".to_string(), 1000.0);
    eq.attacks = vec![AttackChance {
        attack_id: "MelvorBase:SlayerZap".to_string(),
        chance: 1.0,
    }];

    // Slayer potion granting +100% PercentSlayerCoins, consumes on CharacterTurnEnded when FightingSlayerTask!
    catalog.toolbelt_slots.insert(
        "MelvorBase:SlayerPotSlot".to_string(),
        ToolbeltSlot {
            id: "MelvorBase:SlayerPotSlot".to_string(),
            display_name: "Slayer Pot".to_string(),
            skill_id: Some("MelvorBase:Combat".to_string()),
            fits_type: "MelvorBase:SlayerPot".to_string(),
            unlock_requirements: Vec::new(),
        },
    );
    let mut sl_pot = simple_item("MelvorBase:DoubleSlayerCoinsPot", "Double Slayer Coins Pot");
    sl_pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:SlayerPotSlot".to_string(),
        requirements: Vec::new(),
        bonuses: Some(ModifierBundle {
            global: Vec::new(),
            component: vec![comp_mod(
                "MelvorBase:Slayer",
                "PercentSlayerCoins",
                1.0,
                json!({ "Component": { "Entity": "MelvorBase:Slayer", "Component": "Action" } }),
            )],
            combat_effect: Vec::new(),
        }),
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:CharacterTurnEnded".to_string(),
            data: json!({
                "Conditions": [
                    { "Type": "MelvorBase:FightingSlayerTask", "Data": { "IsOr": false } }
                ]
            }),
        }],
    });
    catalog.items.insert(sl_pot.id.clone(), sl_pot);

    // 2 enemies in Master's area + 1 unrelated enemy in AnotherArea
    let mk_enemy = |id: &str| Enemy {
        id: id.to_string(),
        display_name: id.to_string(),
        icon: String::new(),
        levels: BTreeMap::from([("MelvorBase:Hitpoints".to_string(), 10)]), // 100 HP -> 100 base Slayer Coins/kill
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
    };
    catalog.enemies.insert(
        "MelvorBase:SlMobA".to_string(),
        mk_enemy("MelvorBase:SlMobA"),
    );
    catalog.enemies.insert(
        "MelvorBase:SlMobB".to_string(),
        mk_enemy("MelvorBase:SlMobB"),
    );
    catalog.enemies.insert(
        "MelvorBase:ForeignMob".to_string(),
        mk_enemy("MelvorBase:ForeignMob"),
    );

    catalog.combat_areas.insert(
        "MelvorBase:SlayerZone".to_string(),
        CombatArea {
            id: "MelvorBase:SlayerZone".to_string(),
            display_name: "Slayer Zone".to_string(),
            icon: String::new(),
            category: "MelvorBase:NormalAreas".to_string(),
            difficulty: None,
            darkness: 0,
            enemies: vec![
                "MelvorBase:SlMobA".to_string(),
                "MelvorBase:SlMobB".to_string(),
            ],
            passives: Vec::new(),
            effect: None,
            rewards: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.slayer_masters.insert(
        "MelvorBase:GatedMaster".to_string(),
        SlayerMaster {
            id: "MelvorBase:GatedMaster".to_string(),
            display_name: "Gated Master".to_string(),
            icon: String::new(),
            areas: vec!["MelvorBase:SlayerZone".to_string()],
            unlock_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Slayer".to_string(),
                    level: 20,
                },
            }],
            base_task_length: 10, // min=5, max=10 kills/task
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".to_string(),
                quantity: 100,
            },
            block_slots: vec![SlayerBlockSlot {
                id: "MelvorBase:Block1".to_string(),
                unlock_requirements: Vec::new(),
            }],
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".to_string(),
                quantity: 100,
            },
            reward_currency: "MelvorBase:SlayerCoins".to_string(),
        },
    );

    let mut base_ld = SkillLoadout::default();
    base_ld.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestSword".to_string(),
    );
    base_ld.attack_stance = Some("MelvorBase:Stab".to_string());
    base_ld.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));
    base_ld.potion = Some(ConsumableSlotConfig {
        item_id: "MelvorBase:DoubleSlayerCoinsPot".to_string(),
        depletion_mode: DepletionMode::Deplete,
        quantity_override: Some(1), // 1 charge! Depletes on kill #1 of task!
        enabled: true,
    });

    // (a) Unlock requirements enforced when !ignore_unlock_requirements (M5)
    let mut low_prof = combat_profile(10); // Slayer Lv 10 < 20!
    low_prof
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), base_ld.clone());
    let cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        ..CombatSimConfig::default()
    };
    let mut rng_locked = Xoshiro256PlusPlus::seed_from_u64(9010);
    let out_locked = simulate_slayer_master_trial_with_config(
        &catalog,
        &low_prof,
        "MelvorBase:GatedMaster",
        SlayerStopCondition::Tasks(1),
        None,
        &cfg,
        &mut rng_locked,
    );
    assert_eq!(out_locked.stop_reason, CombatStopReason::InvalidTarget);
    assert_eq!(out_locked.tasks_completed, 0);

    // (b) Filtered blocked_enemies + mid-task potion depletion recomputing kill_sl_stats (H10 & M5)!
    let mut ok_prof = combat_profile(25);
    ok_prof
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), base_ld.clone());
    // ForeignMob is NOT in GatedMaster's areas -> must be filtered out BEFORE enforcing max_blocks=1,
    // so SlMobB still fits in the 1 block slot and EVERY task assigns ONLY SlMobA!
    let master_cfg = SlayerMasterConfig {
        blocked_enemies: BTreeSet::from([
            "MelvorBase:ForeignMob".to_string(),
            "MelvorBase:SlMobB".to_string(),
        ]),
        ..SlayerMasterConfig::default()
    };
    ok_prof.slayer_preferences = SlayerPreferences {
        masters: BTreeMap::from([("MelvorBase:GatedMaster".to_string(), master_cfg)]),
        ..Default::default()
    };
    let mut rng_ok = Xoshiro256PlusPlus::seed_from_u64(9011);
    let out_ok = simulate_slayer_master_trial_with_config(
        &catalog,
        &ok_prof,
        "MelvorBase:GatedMaster",
        SlayerStopCondition::Tasks(1),
        None,
        &cfg,
        &mut rng_ok,
    );
    assert_eq!(out_ok.tasks_completed, 1);
    assert_eq!(
        out_ok.blocked_enemies_effective,
        BTreeSet::from(["MelvorBase:SlMobB".to_string()]),
        "ForeignMob outside master's areas must be filtered out before enforcing max_blocks"
    );
    assert_eq!(
        out_ok.per_enemy.keys().collect::<Vec<_>>(),
        vec!["MelvorBase:SlMobA"]
    );
    assert_eq!(
        out_ok
            .consumables_consumed
            .get("MelvorBase:DoubleSlayerCoinsPot")
            .copied(),
        Some(1)
    );
    // Kill #1 (with potion) awards 2x coins (200); remaining (total_kills - 1) kills award 1x coins (100)!
    // NOTE: base coins per kill = enemy max HP (100) * 1.0 = 100.
    // Wait: check if potion depletes BEFORE or ON kill 1's CharacterTurnEnded:
    // On kill 1, CharacterTurnEnded depletes the potion -> on kill 1, kill_sl_stats is computed BEFORE kill 1,
    // or after? Either way, coins MUST be strictly less than 200 * total_kills (proving stale double coins did NOT persist for the whole task)!
    assert!(out_ok.total_kills >= 5);
    assert!(
        out_ok.slayer_coins_gross < 200 * out_ok.total_kills,
        "Mid-task potion depletion must recompute kill_sl_stats (got {} coins for {} kills)",
        out_ok.slayer_coins_gross,
        out_ok.total_kills
    );

    // (c) Slayer Wave C telemetry: food_consumed_by_item, ammo_consumed_by_item, food_exhaustion_deaths!
    let mut arrow = simple_item("MelvorBase:SlayerArrow", "Slayer Arrow");
    arrow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ammo".to_string(),
        occupies_slots: vec!["MelvorBase:Ammo".to_string()],
        requirements: Vec::new(),
        stats: CombatStatsBlock::default(),
        bonuses: None,
        can_equip_quantity: true,
        attacks: Vec::new(),
        ammo_type: Some("MelvorBase:Arrows".to_string()),
        consumes_on: Vec::new(),
    });
    catalog.items.insert(arrow.id.clone(), arrow);
    catalog
        .items
        .get_mut("MelvorBase:TestBow")
        .unwrap()
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .attacks = vec![AttackChance {
        attack_id: "MelvorBase:SlayerZap".to_string(),
        chance: 1.0,
    }];
    let mut bow_ld = SkillLoadout::default();
    bow_ld.equipment.insert(
        "MelvorBase:Weapon".to_string(),
        "MelvorBase:TestBow".to_string(),
    );
    bow_ld.ammo = Some(ConsumableSlotConfig::new(
        "MelvorBase:SlayerArrow",
        DepletionMode::Infinite,
    ));
    bow_ld.attack_stance = Some("MelvorBase:Accurate".to_string());
    bow_ld.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));
    ok_prof
        .skill_loadouts
        .insert("MelvorBase:Combat".to_string(), bow_ld);
    let mut rng_tel = Xoshiro256PlusPlus::seed_from_u64(9012);
    let out_tel = simulate_slayer_master_trial_with_config(
        &catalog,
        &ok_prof,
        "MelvorBase:GatedMaster",
        SlayerStopCondition::Tasks(1),
        None,
        &cfg,
        &mut rng_tel,
    );
    assert_eq!(out_tel.food_exhaustion_deaths, 0);
    assert_eq!(
        out_tel
            .ammo_consumed_by_item
            .get("MelvorBase:SlayerArrow")
            .copied(),
        Some(out_tel.total_kills),
        "SlayerTaskOutcome::ammo_consumed_by_item must track per-item ammo consumed"
    );
}

#[test]
fn slayer_preserves_per_enemy_food_ammo_and_override_deposits() {
    const FOOD_B: &str = "MelvorBase:ExpensiveFood";
    const MASTER: &str = "test:Master";
    const ENEMY_A: &str = "test:Dropper";
    const ENEMY_B: &str = "test:Eater";
    let mut catalog = bruiser_catalog();
    catalog
        .items
        .get_mut("MelvorBase:TestFood")
        .unwrap()
        .sells_for
        .quantity = 2;
    let mut food_b = catalog.items["MelvorBase:TestFood"].clone();
    food_b.id = FOOD_B.into();
    food_b.display_name = "Expensive Food".into();
    food_b.sells_for.quantity = 50;
    food_b.capabilities.food.as_mut().unwrap().bonuses = Some(ModifierBundle {
        global: Vec::new(),
        component: vec![ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:SlayerTasksStats".into(),
                name: "PercentSlayerCoins".into(),
            },
            value: 10.0,
            local_context: None,
            from_context: None,
            condition: None,
            scaling: None,
        }],
        ..Default::default()
    });
    catalog.items.insert(FOOD_B.into(), food_b);
    let mut dropper = catalog.enemies["MelvorBase:SafeBruiser"].clone();
    dropper.id = ENEMY_A.into();
    dropper.levels = BTreeMap::from([("MelvorBase:Hitpoints".into(), 1)]);
    dropper.drops.fixed_items = vec![ItemRange {
        item_id: FOOD_B.into(),
        min_quantity: 10,
        max_quantity: 10,
    }];
    let eater = Enemy {
        id: ENEMY_B.into(),
        display_name: "Eater".into(),
        levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 100)]),
        ..catalog.enemies["MelvorBase:SafeBruiser"].clone()
    };
    catalog.enemies.insert(ENEMY_A.into(), dropper);
    catalog.enemies.insert(ENEMY_B.into(), eater);
    catalog.combat_areas.insert(
        "test:Area".into(),
        CombatArea {
            id: "test:Area".into(),
            display_name: "Area".into(),
            icon: String::new(),
            category: "MelvorBase:CombatAreas".into(),
            difficulty: None,
            darkness: 0,
            enemies: vec![ENEMY_A.into(), ENEMY_B.into()],
            effect: None,
            passives: Vec::new(),
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.slayer_masters.insert(
        MASTER.into(),
        SlayerMaster {
            id: MASTER.into(),
            display_name: "Master".into(),
            icon: String::new(),
            areas: vec!["test:Area".into()],
            unlock_requirements: vec![],
            base_task_length: 1,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 0,
            },
            block_slots: Vec::new(),
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 0,
            },
            reward_currency: "MelvorBase:SlayerCoins".into(),
        },
    );

    // Pre-seeding overrides lets Enemy A's 10 dropped FOOD_B add to Enemy B's override of 2 (= 12).
    let mut profile = combat_profile(40);
    let mut kit_a = SkillLoadout::default();
    kit_a
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:TestStaff".into());
    kit_a.attack_stance = Some("MelvorBase:Offensive".into());
    kit_a.magic_spell = Some("MelvorBase:TestAirSpell".into());
    kit_a.rune_depletion_mode = DepletionMode::Infinite;
    let mut kit_b = kit_a.clone();
    let mut fb_slot = ConsumableSlotConfig::new(FOOD_B, DepletionMode::Deplete);
    fb_slot.quantity_override = Some(2);
    kit_b.food = Some(fb_slot);
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), kit_a.clone());
    profile
        .slayer_preferences
        .enemy_loadouts
        .insert(ENEMY_A.into(), kit_a);
    profile
        .slayer_preferences
        .enemy_loadouts
        .insert(ENEMY_B.into(), kit_b);

    let cfg = CombatSimConfig {
        ignore_unlock_requirements: true,
        stop_on_death: false,
        ..Default::default()
    };
    let mut saw_override_plus_drops = false;
    for seed in 1..60 {
        let out = simulate_slayer_master_trial_with_config(
            &catalog,
            &profile,
            MASTER,
            SlayerStopCondition::Tasks(4),
            None,
            &cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(seed),
        );
        let eaten_b = out.food_consumed_by_item.get(FOOD_B).copied().unwrap_or(0);
        let from_loot_b = out.food_from_loot.get(FOOD_B).copied().unwrap_or(0);
        if eaten_b > 2 && from_loot_b > 0 {
            saw_override_plus_drops = true;
            assert!(
                eaten_b - from_loot_b <= 2,
                "external consumption of FOOD_B ({}) must not exceed its 2-unit starting override (eaten={eaten_b}, from_loot={from_loot_b})",
                eaten_b - from_loot_b
            );
            break;
        }
    }
    assert!(
        saw_override_plus_drops,
        "expected Enemy B to keep Enemy A's dropped FOOD_B on top of its 2-unit override"
    );
}

#[test]
fn zero_starting_food_override_reactivates_passive_bonus_after_kill() {
    const FOOD: &str = "MelvorBase:TestFood";
    const ENEMY: &str = "MelvorBase:SafeBruiser";
    let mut catalog = bruiser_catalog();
    catalog
        .items
        .get_mut(FOOD)
        .unwrap()
        .capabilities
        .food
        .as_mut()
        .unwrap()
        .bonuses = Some(ModifierBundle {
        global: Vec::new(),
        component: vec![ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:Character".into(),
                name: "FlatMaxHit".into(),
            },
            value: 50.0,
            local_context: None,
            from_context: None,
            condition: None,
            scaling: None,
        }],
        ..Default::default()
    });
    let enemy = catalog.enemies.get_mut(ENEMY).unwrap();
    enemy.levels = BTreeMap::from([("MelvorBase:Hitpoints".into(), 100)]);
    enemy.stats.stats = BTreeMap::from([("MelvorBase:AttackInterval".into(), 300_000.)]);
    enemy.drops.fixed_items = vec![ItemRange {
        item_id: FOOD.into(),
        min_quantity: 50,
        max_quantity: 50,
    }];
    let profile = combat_profile(40);
    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:TestStaff".into());
    loadout.attack_stance = Some("MelvorBase:Offensive".into());
    loadout.magic_spell = Some("MelvorBase:TestAirSpell".into());
    loadout.rune_depletion_mode = DepletionMode::Infinite;
    let mut food = ConsumableSlotConfig::new(FOOD, DepletionMode::Deplete);
    food.quantity_override = Some(0);
    loadout.food = Some(food);

    let one_kill = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy(ENEMY.into()),
        CombatStopCondition::Kills(1),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(42),
    );
    let two_kills = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy(ENEMY.into()),
        CombatStopCondition::Kills(2),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(42),
    );
    // Kill 1 fought without the food bonus; the kill-1 drop restores the bonus
    // for the post-kill refresh and subsequent kills despite `quantity_override: Some(0)`.
    assert!(one_kill.items_looted[FOOD] >= 50);
    assert_eq!(
        one_kill
            .final_stats
            .component_value("MelvorBase:Character", "FlatMaxHit"),
        50.0
    );
    let no_drop_cat = {
        let mut c = catalog.clone();
        c.enemies.get_mut(ENEMY).unwrap().drops.fixed_items.clear();
        c
    };
    let no_drop = simulate_combat_trial(
        &no_drop_cat,
        &profile,
        &loadout,
        &CombatTarget::Enemy(ENEMY.into()),
        CombatStopCondition::Kills(1),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(42),
    );
    assert_eq!(
        no_drop
            .final_stats
            .component_value("MelvorBase:Character", "FlatMaxHit"),
        0.0
    );
    assert!(
        two_kills.encounter_summary.unwrap().player_snapshot.max_hit
            > no_drop.encounter_summary.unwrap().player_snapshot.max_hit,
        "kill 2 encounter must receive the restored +50 FlatMaxHit food bonus"
    );
}

#[test]
fn calculator_reports_gross_food_and_prices_net_food_yield() {
    use mi2_data::acquisition::AcquisitionIndex;
    use mi2_sim::chain::{
        CalcMode, ChainNodeOverride, ChainRequest, ChainTarget, ObjectiveMetric, RateDenominator,
    };
    use mi2_sim::runner::{SimJobToken, SimRunner};
    use std::sync::Arc;

    const FOOD: &str = "MelvorBase:TestFood";
    const ENEMY: &str = "MelvorBase:SafeBruiser";
    let mut catalog = bruiser_catalog();
    catalog.items.get_mut(FOOD).unwrap().sells_for.quantity = 10;
    catalog.enemies.get_mut(ENEMY).unwrap().drops.fixed_items = vec![ItemRange {
        item_id: FOOD.into(),
        min_quantity: 100,
        max_quantity: 100,
    }];
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let catalog = Arc::new(catalog);

    let mut profile = combat_profile(40);
    profile.owned_pool.set_bank_quantity(FOOD, 1_000);
    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:TestStaff".into());
    loadout.attack_stance = Some("MelvorBase:Offensive".into());
    loadout.magic_spell = Some("MelvorBase:TestAirSpell".into());
    loadout.rune_depletion_mode = DepletionMode::Infinite;
    loadout.food = Some(ConsumableSlotConfig::new(FOOD, DepletionMode::Deplete));
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), loadout.clone());

    let raw = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy(ENEMY.into()),
        CombatStopCondition::Kills(10),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(42),
    );
    let from_loot = raw.food_from_loot.get(FOOD).copied().unwrap_or(0);
    assert!(from_loot > 0 && raw.food_consumed > from_loot);

    let runner = SimRunner::new(catalog.clone(), profile.clone());
    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Combat(CombatTarget::Enemy(ENEMY.into())),
    );
    req.mode = CalcMode::TargetQuantity(10);
    req.objective = ObjectiveMetric::FastestTime;
    req.denominator = RateDenominator::WallClockMax;
    req.seed = 42;
    req.stage1_trials = 1;
    req.stage2_trials = 1;
    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    let expected_external = raw.food_consumed - from_loot;
    assert_eq!(
        (report.food_per_hr * report.denominator_hours).round() as u64,
        raw.food_consumed,
        "telemetry should report gross food consumed"
    );
    let food_usage = report
        .root
        .consumables
        .iter()
        .find(|u| u.item_id == FOOD)
        .expect("root should record external food usage");
    assert_eq!(
        food_usage.total_consumed.round() as u64,
        expected_external,
        "inventory settlement should charge only net external food"
    );

    // Supplier pricing test: FastEnemy drops 2 selected food/kill and player eats some drops
    // during a 5-kill probe; AltEnemy takes longer per kill than FastEnemy gross, yet shorter
    // per net delivered food after deducting eaten drops.
    let mut cat2 = (*catalog).clone();
    let mut fast_enemy = cat2.enemies[ENEMY].clone();
    fast_enemy.drops.fixed_items = vec![ItemRange {
        item_id: FOOD.into(),
        min_quantity: 2,
        max_quantity: 2,
    }];
    cat2.enemies.insert(ENEMY.into(), fast_enemy);
    let p_probe = simulate_combat_trial(
        &cat2,
        &profile,
        &loadout,
        &CombatTarget::Enemy(ENEMY.into()),
        CombatStopCondition::Kills(5),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(42),
    );
    let eaten = p_probe.food_from_loot.get(FOOD).copied().unwrap_or(0);
    assert!(
        eaten > 0,
        "expected selected food drop to be eaten during 5-kill probe"
    );
    let net = 10u64.saturating_sub(eaten);
    assert!(
        net > 0 && net < 10,
        "expected 0 < net < 10, got net={net} eaten={eaten}"
    );
    let fast_gross_h_per_item = p_probe.elapsed_hours / 10.0;
    let fast_net_h_per_item = p_probe.elapsed_hours / net as f64;
    // Choose a harmless AltDropper whose per-item time lies strictly between
    // SafeBruiser's gross time/item and SafeBruiser's net time/item (after
    // deducting eaten food drops), so gross pricing picks SafeBruiser while
    // net pricing must pick AltDropper.
    let mut alt_enemy = cat2.enemies[ENEMY].clone();
    alt_enemy.id = "test:AltDropper".into();
    alt_enemy
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 300_000.0);
    alt_enemy.drops.fixed_items = vec![ItemRange {
        item_id: FOOD.into(),
        min_quantity: 2,
        max_quantity: 2,
    }];
    let mut picked_hp = None;
    for hp in (50..=5000).step_by(50) {
        alt_enemy.levels = BTreeMap::from([("MelvorBase:Hitpoints".into(), hp)]);
        cat2.enemies
            .insert("test:AltDropper".into(), alt_enemy.clone());
        let p_alt = simulate_combat_trial(
            &cat2,
            &profile,
            &loadout,
            &CombatTarget::Enemy("test:AltDropper".into()),
            CombatStopCondition::Kills(5),
            None,
            &mut Xoshiro256PlusPlus::seed_from_u64(42),
        );
        assert!(
            p_alt.food_from_loot.is_empty(),
            "harmless alt must not eat its drops"
        );
        let alt_h_per_item = p_alt.elapsed_hours / 10.0;
        if alt_h_per_item > fast_gross_h_per_item * 1.05
            && alt_h_per_item < fast_net_h_per_item * 0.95
        {
            picked_hp = Some((hp, alt_h_per_item));
            break;
        }
    }
    let (_hp, alt_h_per_item) = picked_hp.unwrap_or_else(|| {
        panic!("could not bracket alt between gross={fast_gross_h_per_item:.6} and net={fast_net_h_per_item:.6}");
    });
    assert!(alt_h_per_item > fast_gross_h_per_item && alt_h_per_item < fast_net_h_per_item);
    cat2.acquisition_index = AcquisitionIndex::build(&cat2);
    let runner2 = SimRunner::new(Arc::new(cat2), profile.clone());
    let mut food_req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: FOOD.into(),
        },
    );
    food_req.mode = CalcMode::TargetQuantity(5);
    food_req.objective = ObjectiveMetric::FastestTime;
    food_req.denominator = RateDenominator::WallClockMax;
    food_req.seed = 42;
    food_req.stage1_trials = 1;
    food_req.stage2_trials = 1;
    food_req.node_overrides.insert(
        FOOD.into(),
        ChainNodeOverride {
            use_bank_first: Some(false),
            ..Default::default()
        },
    );
    let food_report = runner2
        .run_chain_two_stage(&food_req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(food_report.root.source_id, "enemy:test:AltDropper");
}

#[test]
fn slayer_override_zero_keeps_dropped_food_and_tracks_mixed_finite_debits() {
    const FOOD: &str = "MelvorBase:TestFood";
    const DROPPER: &str = "MelvorBase:DropperMob";
    const HITTER: &str = "MelvorBase:HitterMob";

    let mut catalog = base_combat_catalog();
    catalog.items.get_mut(FOOD).unwrap().capabilities.food = Some(FoodCapability {
        base_healing: 250,
        bonuses: Some(ModifierBundle {
            component: vec![comp_mod(
                "MelvorBase:Character",
                "FlatMaxHit",
                500.0,
                char_ctx("Player"),
            )],
            ..Default::default()
        }),
        bonuses_component: Some(mi2_data::ComponentRef {
            entity: "MelvorBase:Combat".into(),
            component: "Food".into(),
        }),
    });
    catalog.attacks.insert(
        "MelvorBase:Steady80".into(),
        Attack {
            id: "MelvorBase:Steady80".into(),
            display_name: "Steady 80".into(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{
                    "Character": "Attacker",
                    "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 80 } }
                }]
            })],
            is_avoidable: false,
            pre_hit_effects: Vec::new(),
            on_hit_effects: Vec::new(),
        },
    );
    let make_mob = |id: &str, atk_interval: f64, drops: Vec<ItemRange>| Enemy {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        levels: BTreeMap::from([
            ("MelvorBase:Attack".into(), 10),
            ("MelvorBase:Strength".into(), 10),
            ("MelvorBase:Defence".into(), 1),
            ("MelvorBase:Hitpoints".into(), 15),
        ]),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:AttackInterval".into(), atk_interval)]),
            power_ratings: BTreeMap::from([("MelvorBase:Normal".into(), 100.0)]),
            protection_ratings: BTreeMap::new(),
        },
        damage_type: Some("MelvorBase:Normal".into()),
        element: Some("MelvorBase:Neutral".into()),
        stances: vec![EnemyStanceWeight {
            stance_id: "MelvorBase:Stab".into(),
            weight: 1.0,
        }],
        drops: DropPool {
            fixed_items: drops,
            ..Default::default()
        },
        attacks: vec![AttackChance {
            attack_id: "MelvorBase:Steady80".into(),
            chance: 1.0,
        }],
        passives: Vec::new(),
        requirements: Vec::new(),
        display_requirements: Vec::new(),
        ignore_completion: false,
    };
    catalog.enemies.insert(
        DROPPER.into(),
        make_mob(
            DROPPER,
            300_000.0,
            vec![ItemRange {
                item_id: FOOD.into(),
                min_quantity: 10,
                max_quantity: 10,
            }],
        ),
    );
    catalog
        .enemies
        .insert(HITTER.into(), make_mob(HITTER, 1000.0, Vec::new()));
    catalog.combat_areas.insert(
        "MelvorBase:MixArea".into(),
        CombatArea {
            id: "MelvorBase:MixArea".into(),
            display_name: "Mix Area".into(),
            icon: String::new(),
            category: "MelvorBase:SlayerAreas".into(),
            difficulty: None,
            darkness: 0,
            enemies: vec![DROPPER.into(), HITTER.into()],
            rewards: None,
            passives: Vec::new(),
            effect: None,
            unlock_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.slayer_masters.insert(
        "MelvorBase:MixMaster".into(),
        SlayerMaster {
            id: "MelvorBase:MixMaster".into(),
            display_name: "Mix Master".into(),
            icon: String::new(),
            areas: vec!["MelvorBase:MixArea".into()],
            unlock_requirements: Vec::new(),
            base_task_length: 1,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 10,
            },
            block_slots: Vec::new(),
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 100,
            },
            reward_currency: "MelvorBase:SlayerCoins".into(),
        },
    );

    // Part A: HitterMob override has quantity_override = Some(0), yet switching after
    // DropperMob dropped 10 food keeps food active and heals from those drops.
    let mut profile_a = combat_profile(30);
    profile_a.set_skill_level("MelvorBase:Slayer", 1);
    let mut zero_food = ConsumableSlotConfig::new(FOOD, DepletionMode::Deplete);
    zero_food.quantity_override = Some(0);
    let mut base_a = SkillLoadout::default();
    base_a
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:TestSword".into());
    base_a.attack_stance = Some("MelvorBase:Stab".into());
    // Leave base_a.food = None so entering HitterMob actually runs switch_session_loadout.
    let mut hitter_a = base_a.clone();
    hitter_a.food = Some(zero_food);
    profile_a
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), base_a);
    profile_a
        .slayer_preferences
        .enemy_loadouts
        .insert(HITTER.into(), hitter_a);

    let mut verified_zero_override = false;
    for seed in 1..40u64 {
        let out = simulate_slayer_master_trial(
            &catalog,
            &profile_a,
            "MelvorBase:MixMaster",
            SlayerStopCondition::Tasks(8),
            None,
            &mut Xoshiro256PlusPlus::seed_from_u64(seed),
        );
        if out.food_consumed > 0
            && out.items_looted.get(FOOD).copied().unwrap_or(0) >= 10
            && out.food_from_loot.get(FOOD).copied().unwrap_or(0) > 0
        {
            // Compare against a control with no food bonus to confirm the +50 FlatMaxHit
            // bonus remained active after switching to HitterMob with quantity_override=Some(0).
            let mut no_bonus_cat = catalog.clone();
            no_bonus_cat
                .items
                .get_mut(FOOD)
                .unwrap()
                .capabilities
                .food
                .as_mut()
                .unwrap()
                .bonuses = None;
            let control = simulate_slayer_master_trial(
                &no_bonus_cat,
                &profile_a,
                "MelvorBase:MixMaster",
                SlayerStopCondition::Tasks(8),
                None,
                &mut Xoshiro256PlusPlus::seed_from_u64(seed),
            );
            let out_apk = out.player_attacks_performed as f64 / out.total_kills.max(1) as f64;
            let ctrl_apk =
                control.player_attacks_performed as f64 / control.total_kills.max(1) as f64;
            assert!(
                out_apk < ctrl_apk,
                "seed {seed}: dropped food with quantity_override=Some(0) must retain +500 FlatMaxHit bonus (out: {} atk / {} kills = {out_apk:.2} deaths={}, ctrl: {} atk / {} kills = {ctrl_apk:.2} deaths={})",
                out.player_attacks_performed,
                out.total_kills,
                out.deaths,
                control.player_attacks_performed,
                control.total_kills,
                control.deaths,
            );
            verified_zero_override = true;
            break;
        }
    }
    assert!(
        verified_zero_override,
        "expected a seed where DropperMob feeds HitterMob through quantity_override=Some(0)"
    );

    // Part B: Mixed Infinite (default) and Deplete (HitterMob override) food records only
    // finite_item_debits from the Deplete kit, capped at starting stock.
    catalog
        .enemies
        .get_mut(DROPPER)
        .unwrap()
        .drops
        .fixed_items
        .clear();
    catalog
        .enemies
        .get_mut(DROPPER)
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1000.0);
    let mut profile_b = combat_profile(30);
    profile_b.set_skill_level("MelvorBase:Slayer", 1);
    profile_b.owned_pool.set_bank_quantity(FOOD, 5);
    let mut base_b = SkillLoadout::default();
    base_b
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:TestSword".into());
    base_b.attack_stance = Some("MelvorBase:Stab".into());
    base_b.food = Some(ConsumableSlotConfig::new(FOOD, DepletionMode::Infinite));
    let mut hitter_b = base_b.clone();
    hitter_b.food = Some(ConsumableSlotConfig::new(FOOD, DepletionMode::Deplete));
    profile_b
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), base_b);
    profile_b
        .slayer_preferences
        .enemy_loadouts
        .insert(HITTER.into(), hitter_b);

    let mut verified_mixed = false;
    for seed in 1..40u64 {
        let out = simulate_slayer_master_trial(
            &catalog,
            &profile_b,
            "MelvorBase:MixMaster",
            SlayerStopCondition::Tasks(20),
            None,
            &mut Xoshiro256PlusPlus::seed_from_u64(seed),
        );
        let debited = out.finite_item_debits.get(FOOD).copied().unwrap_or(0);
        if debited > 0 && out.food_consumed > debited {
            assert!(
                debited <= 5,
                "finite_item_debits ({debited}) must not exceed starting bank stock 5"
            );
            verified_mixed = true;
            break;
        }
    }
    assert!(
        verified_mixed,
        "expected mixed Infinite/Deplete Slayer trial to debit finite food strictly less than total consumed"
    );
}

#[test]
fn net_negative_food_supplier_is_rejected() {
    use mi2_data::acquisition::AcquisitionIndex;
    use mi2_sim::chain::{
        CalcMode, ChainNodeOverride, ChainRequest, ChainTarget, ObjectiveMetric, RateDenominator,
    };
    use mi2_sim::runner::{SimJobToken, SimRunner};
    use std::sync::Arc;

    const FOOD: &str = "MelvorBase:TestFood";
    const ENEMY: &str = "MelvorBase:SafeBruiser";
    let mut catalog = bruiser_catalog();
    catalog.items.get_mut(FOOD).unwrap().capabilities.food = Some(FoodCapability {
        base_healing: 20,
        bonuses: None,
        bonuses_component: None,
    });
    // SafeBruiser drops 1 food/kill while hitting hard enough that player eats >1 food/kill.
    catalog.enemies.get_mut(ENEMY).unwrap().drops.fixed_items = vec![ItemRange {
        item_id: FOOD.into(),
        min_quantity: 1,
        max_quantity: 1,
    }];
    let mut slow = catalog.enemies[ENEMY].clone();
    slow.id = "test:SlowDropper".into();
    slow.levels = BTreeMap::from([("MelvorBase:Hitpoints".into(), 600)]);
    slow.stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 300_000.0);
    catalog.enemies.insert("test:SlowDropper".into(), slow);
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let catalog = Arc::new(catalog);

    let mut profile = combat_profile(40);
    profile.owned_pool.set_bank_quantity(FOOD, 1_000);
    let mut loadout = SkillLoadout::default();
    loadout
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:TestStaff".into());
    loadout.attack_stance = Some("MelvorBase:Offensive".into());
    loadout.magic_spell = Some("MelvorBase:TestAirSpell".into());
    loadout.rune_depletion_mode = DepletionMode::Infinite;
    loadout.food = Some(ConsumableSlotConfig::new(FOOD, DepletionMode::Deplete));
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), loadout.clone());

    let probe = simulate_combat_trial(
        &catalog,
        &profile,
        &loadout,
        &CombatTarget::Enemy(ENEMY.into()),
        CombatStopCondition::Kills(5),
        None,
        &mut Xoshiro256PlusPlus::seed_from_u64(42),
    );
    assert!(
        probe.food_consumed >= probe.kills,
        "fixture must eat at least 1 food/kill (kills={}, consumed={})",
        probe.kills,
        probe.food_consumed
    );

    let runner = SimRunner::new(catalog, profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: FOOD.into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(5);
    req.objective = ObjectiveMetric::FastestTime;
    req.denominator = RateDenominator::WallClockMax;
    req.seed = 42;
    req.stage1_trials = 1;
    req.stage2_trials = 1;
    req.node_overrides.insert(
        FOOD.into(),
        ChainNodeOverride {
            use_bank_first: Some(false),
            ..Default::default()
        },
    );
    let rep = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(rep.root.source_id, "enemy:test:SlowDropper");
}

#[test]
fn triggered_stun_passive_raises_worst_case_hit_and_smooth_food_pricing_and_combat_xp_rate() {
    use mi2_data::acquisition::AcquisitionIndex;
    use mi2_sim::chain::{
        CalcMode, ChainNodeOverride, ChainRequest, ChainTarget, ObjectiveMetric, RateDenominator,
    };
    use mi2_sim::runner::{SimJobToken, SimRunner};
    use std::sync::Arc;

    // 1. Triggered Stun passive (+10% PercentDamageTaken) raises enemy_worst_case_hit.
    let mut stun_cat = bruiser_catalog();
    stun_cat.combat_passives.insert(
        "test:OpeningStun".into(),
        CombatPassive {
            id: "test:OpeningStun".into(),
            display_name: "Opening Stun".into(),
            modifiers: ModifierBundle {
                combat_effect: vec![json!({
                    "Character": { "Entity": "MelvorBase:Combat", "Component": "Enemy" },
                    "Modifier": {
                        "Effect": { "Type": "MelvorBase:Stun", "Data": { "Effect": "test:StunEff", "Configuration": { "Turns": 1 } } },
                        "Trigger": { "Type": "MelvorBase:AtStartOfFight", "Data": {} },
                        "AppliesTo": "Target"
                    },
                    "Chance": 1.0
                })],
                ..Default::default()
            },
        },
    );
    stun_cat.stun_effects.insert(
        "test:StunEff".into(),
        serde_json::from_value(json!({
            "id": "test:StunEff",
            "display_name": "Stun",
            "icon": "",
            "is_positive": false,
            "default_turns": 1,
            "modifiers": [comp_mod("MelvorBase:Character", "PercentDamageTaken", 0.10, char_ctx("Player"))]
        }))
        .unwrap(),
    );
    let mut base_cat = bruiser_catalog();
    stun_cat.attacks.insert("test:Hit100".into(), {
        Attack {
            id: "test:Hit100".into(),
            display_name: "Hit100".into(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{ "Character": "Attacker", "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 100 } } }]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![],
            on_hit_effects: vec![],
        }
    });
    base_cat.attacks.insert(
        "test:Hit100".into(),
        stun_cat.attacks["test:Hit100"].clone(),
    );
    stun_cat
        .enemies
        .get_mut("MelvorBase:SafeBruiser")
        .unwrap()
        .attacks = vec![AttackChance {
        attack_id: "test:Hit100".into(),
        chance: 1.0,
    }];
    base_cat
        .enemies
        .get_mut("MelvorBase:SafeBruiser")
        .unwrap()
        .attacks = vec![AttackChance {
        attack_id: "test:Hit100".into(),
        chance: 1.0,
    }];
    stun_cat
        .enemies
        .get_mut("MelvorBase:SafeBruiser")
        .unwrap()
        .passives
        .push("test:OpeningStun".into());
    let p_stun = combat_profile(40);
    let mut lo_stun = SkillLoadout::default();
    lo_stun
        .equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:TestSword".into());
    lo_stun.attack_stance = Some("MelvorBase:Stab".into());
    lo_stun.food = Some(ConsumableSlotConfig::new(
        "MelvorBase:TestFood",
        DepletionMode::Infinite,
    ));
    let s_base = build_encounter_summary(
        &base_cat,
        &p_stun,
        &lo_stun,
        "MelvorBase:SafeBruiser",
        None,
        false,
    )
    .unwrap();
    let s_stun = build_encounter_summary(
        &stun_cat,
        &p_stun,
        &lo_stun,
        "MelvorBase:SafeBruiser",
        None,
        false,
    )
    .unwrap();
    assert!(
        s_stun.enemy_worst_case_hit > s_base.enemy_worst_case_hit,
        "triggered Stun passive must raise worst-case hit ({} vs {})",
        s_stun.enemy_worst_case_hit,
        s_base.enemy_worst_case_hit
    );

    // 2. Smooth combat food-drop pricing: 50% preservation, 1 drop/kill, <1 expected burn/kill
    // stays viable even on a seed where discrete preservation fails (gross_eaten > 5).
    const FOOD: &str = "MelvorBase:TestFood";
    let mut food_cat = bruiser_catalog();
    food_cat.items.get_mut(FOOD).unwrap().capabilities.food = Some(FoodCapability {
        base_healing: 50,
        bonuses: Some(ModifierBundle {
            component: vec![comp_mod(
                "MelvorBase:CombatFood",
                "FoodPreservationChance",
                0.50,
                json!({"Component":{"Entity":"MelvorBase:Combat","Component":"Food"}}),
            )],
            ..Default::default()
        }),
        bonuses_component: Some(mi2_data::ComponentRef {
            entity: "MelvorBase:Combat".into(),
            component: "Food".into(),
        }),
    });
    food_cat.attacks.insert(
        "test:Hit78".into(),
        Attack {
            id: "test:Hit78".into(),
            display_name: "Hit78".into(),
            damage_type: None,
            hits: vec![json!({
                "Count": 1,
                "Interval": 1,
                "Damage": [{ "Character": "Attacker", "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": 78 } } }]
            })],
            is_avoidable: false,
            pre_hit_effects: vec![],
            on_hit_effects: vec![],
        },
    );
    let fast = food_cat.enemies.get_mut("MelvorBase:SafeBruiser").unwrap();
    fast.levels = BTreeMap::from([("MelvorBase:Hitpoints".into(), 1)]);
    // 1800ms enemy attack lands once before TestSword's 2000ms one-shot kill:
    // 5 kills deal 5 * 78 = 390 dmg -> 1 Auto-Eat of 7 food (> 5 drops) vs 3.9 expected (< 5 drops).
    fast.stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1800.0);
    fast.attacks = vec![AttackChance {
        attack_id: "test:Hit78".into(),
        chance: 1.0,
    }];
    fast.drops.fixed_items = vec![ItemRange {
        item_id: FOOD.into(),
        min_quantity: 1,
        max_quantity: 1,
    }];
    let mut slow = fast.clone();
    slow.id = "test:SlowFood".into();
    slow.levels = BTreeMap::from([("MelvorBase:Hitpoints".into(), 500)]);
    slow.stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 300_000.0);
    food_cat.enemies.insert("test:SlowFood".into(), slow);
    food_cat.acquisition_index = AcquisitionIndex::build(&food_cat);
    let food_cat = Arc::new(food_cat);

    let mut fp = combat_profile(50);
    fp.owned_pool.set_bank_quantity(FOOD, 1_000);
    let mut flo = SkillLoadout::default();
    flo.equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:TestSword".into());
    flo.attack_stance = Some("MelvorBase:Stab".into());
    flo.food = Some(ConsumableSlotConfig::new(FOOD, DepletionMode::Deplete));
    fp.skill_loadouts
        .insert("MelvorBase:Combat".into(), flo.clone());
    let f_runner = SimRunner::new(food_cat, fp.clone());
    let mut f_req = ChainRequest::new(
        fp.clone(),
        ChainTarget::Item {
            item_id: FOOD.into(),
        },
    );
    f_req.mode = CalcMode::TargetQuantity(5);
    f_req.objective = ObjectiveMetric::FastestTime;
    f_req.denominator = RateDenominator::WallClockMax;
    f_req.stage1_trials = 1;
    f_req.stage2_trials = 1;
    f_req.node_overrides.insert(
        FOOD.into(),
        ChainNodeOverride {
            use_bank_first: Some(false),
            ..Default::default()
        },
    );
    let f_rep = f_runner
        .run_chain_two_stage(&f_req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(f_rep.root.source_id, "enemy:MelvorBase:SafeBruiser");

    // 3. CalcMode::TargetLevel on Combat reports primary combat skill XP/hr, not sum with HP/Prayer.
    let mut xp_cat = bruiser_catalog();
    xp_cat.skills.insert(
        "MelvorBase:Attack".into(),
        mi2_data::Skill {
            id: "MelvorBase:Attack".into(),
            display_name: "Attack".into(),
            icon: String::new(),
            category: None,
            is_combat: true,
            requirements: vec![],
        },
    );
    xp_cat
        .enemies
        .get_mut("MelvorBase:SafeBruiser")
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 300_000.0);
    xp_cat.acquisition_index = AcquisitionIndex::build(&xp_cat);
    let mut xp_p = fp;
    xp_p.skill_loadouts
        .get_mut("MelvorBase:Combat")
        .unwrap()
        .food = Some(ConsumableSlotConfig::new(FOOD, DepletionMode::Infinite));
    let xp_runner = SimRunner::new(Arc::new(xp_cat), xp_p.clone());
    let mut xp_req = ChainRequest::new(
        xp_p,
        ChainTarget::Combat(CombatTarget::Enemy("MelvorBase:SafeBruiser".into())),
    );
    xp_req.mode = CalcMode::TargetLevel {
        skill_id: Some("MelvorBase:Combat".into()),
        target_level: 51,
    };
    xp_req.objective = ObjectiveMetric::FastestTime;
    xp_req.denominator = RateDenominator::WallClockMax;
    xp_req.stage1_trials = 1;
    xp_req.stage2_trials = 1;
    let xp_rep = xp_runner
        .run_chain_two_stage(&xp_req, &SimJobToken::new(), |_| {})
        .unwrap();
    let atk_xp = xp_rep
        .xp_by_skill
        .get("MelvorBase:Attack")
        .copied()
        .unwrap_or(0.0);
    let hp_xp = xp_rep
        .xp_by_skill
        .get("MelvorBase:Hitpoints")
        .copied()
        .unwrap_or(0.0);
    assert!(
        hp_xp > 0.0 && atk_xp > 0.0,
        "expected Attack & Hitpoints XP, got {:?} (denom_h={}, root_src={})",
        xp_rep.xp_by_skill,
        xp_rep.denominator_hours,
        xp_rep.root.source_id
    );
    let expected_rate = atk_xp / xp_rep.denominator_hours;
    assert!(
        (xp_rep.effective_target_xp_per_hr - expected_rate).abs() < 1.0,
        "TargetLevel on Combat must report primary Attack XP/hr ({expected_rate:.1}), got {:.1}",
        xp_rep.effective_target_xp_per_hr
    );
}
