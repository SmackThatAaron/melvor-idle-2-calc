use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

use mi2_data::profile::{
    ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout, SlayerMasterConfig,
    SlayerPreferences,
};
use mi2_data::{
    Attack, AttackChance, AttackStance, CombatArea, CombatAreaEffect, CombatEffectDef,
    CombatLevelDef, CombatPassive, CombatStatDef, CombatStatsBlock, CombatStyle,
    CombatTriangleBonus, ComponentModifier, CurrencyQty, CurrencyRange, DamageExperienceGain,
    DropPool, DropTable, Dungeon, DungeonWave, DungeonWaveEnemy, ElementalBonus, Enemy,
    EnemyStanceWeight, EquipmentCapability, EquipmentSlot, FoodCapability, GameCatalog, Imbuement,
    Item, ItemCapabilities, ItemQty, ItemRange, LevelRatio, MagicSpell, ModifierBundle,
    NamedIconEntry, OvergrowthEffect, Prayer, PrayerSlot, SlayerBlockSlot, SlayerMaster, StatKey,
    ToolbeltCapability, ToolbeltSlot, TypedData, WeaponCapability, WeaponType, WeightedItemDrop,
    load_catalog,
};
use mi2_pck::steam::detect_melvor_install;
use mi2_pck::{ExtractedBundle, extract_game_bundle};
use mi2_sim::combat::{
    CombatSimConfig, CombatStopCondition, CombatStopReason, CombatTarget, MicroBracketCache,
    SlayerStopCondition, build_encounter_summary, compute_accuracy_rating,
    compute_attack_interval_ms, compute_combat_level, compute_evasion_rating,
    compute_final_max_hit, compute_hit_chance, compute_magic_base_max_hit, compute_min_hit,
    compute_prayer_base_xp, compute_resistance, compute_spawn_interval_ms,
    compute_strength_base_max_hit, simulate_combat_trial, simulate_combat_trial_with_config,
    simulate_slayer_master_trial,
};
use mi2_sim::skills::ProgressionMode;
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;
use tempfile::TempDir;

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
            modifiers: vec![comp_mod(
                "MelvorBase:CombatEffect",
                "AvoidanceChance",
                1.0,
                json!({
                    "Component": { "Entity": "Placeholder:Placeholder", "Component": "Placeholder" },
                    "Effect": "MelvorBase:TestStun"
                }),
            )],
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
            modifiers: vec![comp_mod(
                "MelvorBase:Character",
                "PercentDamageTaken",
                0.20,
                placeholder_char_ctx(),
            )],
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
            modifiers: Vec::new(),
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
            modifiers: Vec::new(),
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
            modifiers: Vec::new(),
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
            modifiers: Vec::new(),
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
            modifiers: vec![comp_mod(
                "MelvorBase:Character",
                "PercentMaxHit",
                1.0,
                placeholder_char_ctx(),
            )],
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
            modifiers: vec![comp_mod(
                "MelvorBase:Target",
                "FlatResistance",
                0.20,
                placeholder_char_ctx(),
            )],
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
            modifiers: vec![comp_mod(
                "MelvorBase:Character",
                "PercentDamageDealt",
                0.10,
                placeholder_char_ctx(),
            )],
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

#[test]
fn test_combat_tick_autoeat_and_death_risk() {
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

#[test]
fn test_slayer_master_task_loop_blocks_skips_and_coins() {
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
            modifiers: Vec::new(),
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

    // 2. Live Slayer Master (Kuren) with 1 blocked enemy
    let mut kuren_cfg = SlayerMasterConfig::default();
    kuren_cfg
        .blocked_enemies
        .insert("MelvorBase:Golbin".to_string());
    profile
        .slayer_preferences
        .masters
        .insert("MelvorBase:Kuren".to_string(), kuren_cfg);

    let cache = MicroBracketCache::new();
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
    assert!(!kuren_out.per_enemy.contains_key("MelvorBase:Golbin"));
    assert!(kuren_out.slayer_xp_gained > 0.0);
    assert!(kuren_out.slayer_coins_gross > 0);
    assert!(kuren_out.total_kills > 0);

    // 3. Also test CombatTarget::SlayerMaster dispatch via simulate_combat_trial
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
    assert!(slayer_via_combat.kills >= 20);
    assert!(
        slayer_via_combat
            .xp_gained
            .get("MelvorBase:Slayer")
            .copied()
            .unwrap_or(0.0)
            > 0.0
    );
}
