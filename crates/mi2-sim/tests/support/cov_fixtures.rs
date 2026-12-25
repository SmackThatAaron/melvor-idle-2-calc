//! Shared synthetic catalog and profile builders for coverage matrix tests.
#![allow(dead_code)]

use std::collections::BTreeMap;

use mi2_data::profile::PlayerProfile;
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    AgilityCourse, AgilityCoursePath, AgilityObstacle, AgilityTechnique, AttackStance, CombatArea,
    CombatStatsBlock, ComponentModifier, CostBundle, Currency, CurrencyQty, DamageExperienceGain,
    DropPool, Dungeon, DungeonWave, DungeonWaveEnemy, Enemy, EquipmentCapability, EquipmentSlot,
    GameCatalog, Item, ItemCapabilities, MasteryGuildCategory, MasteryGuildRank, ModifierBundle,
    ShopProvides, ShopPurchase, Skill, SlayerMaster, StatKey, WeaponCapability, WeaponType,
};

pub const GP: &str = "MelvorBase:GoldPieces";
pub const SC: &str = "MelvorBase:SlayerCoins";

pub fn skill(id: &str, name: &str, is_combat: bool) -> Skill {
    Skill {
        id: id.into(),
        display_name: name.into(),
        icon: String::new(),
        category: None,
        is_combat,
        requirements: vec![],
    }
}

pub fn currency(id: &str) -> Currency {
    Currency {
        id: id.into(),
        display_name: id.into(),
        display_name_short: id.into(),
        icon: String::new(),
        display_priority: 0,
    }
}

pub fn item(id: &str, sell: i64, capabilities: ItemCapabilities) -> Item {
    Item {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: GP.into(),
            quantity: sell,
        },
        capabilities,
        bank_tags: vec![],
        ignore_completion: false,
    }
}

pub fn comp_mod(stats_type: &str, name: &str, value: f64) -> ComponentModifier {
    ComponentModifier {
        stat: StatKey {
            stats_type: stats_type.into(),
            name: name.into(),
        },
        value,
        local_context: None,
        from_context: None,
        condition: None,
        scaling: None,
    }
}

pub fn equip_item(
    id: &str,
    sell: i64,
    slot: &str,
    weapon: Option<WeaponCapability>,
    bonuses: Option<ModifierBundle>,
    ammo_type: Option<&str>,
) -> Item {
    item(
        id,
        sell,
        ItemCapabilities {
            equipment: Some(EquipmentCapability {
                equipment_type: "MelvorBase:CombatEquipment".into(),
                occupies_slots: vec![slot.into()],
                requirements: vec![],
                stats: CombatStatsBlock::default(),
                bonuses,
                can_equip_quantity: slot == "MelvorBase:Ammo",
                attacks: vec![],
                ammo_type: ammo_type.map(Into::into),
                consumes_on: vec![],
            }),
            weapon,
            ..Default::default()
        },
    )
}

pub fn shop_unlock(id: &str, gp_cost: i64) -> ShopPurchase {
    ShopPurchase {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        description: None,
        subcategory: "misc".into(),
        provides: ShopProvides {
            items: vec![],
            currencies: vec![],
            bonuses: None,
        },
        costs: CostBundle {
            items: vec![],
            currencies: vec![CurrencyQty {
                currency_id: GP.into(),
                quantity: gp_cost,
            }],
        },
        allow_bulk_purchase: false,
        default_buy_limit: 1,
        requirements: vec![],
        display_requirements: vec![],
    }
}

pub fn req_shop(id: &str) -> Requirement {
    Requirement {
        is_or: false,
        kind: RequirementKind::ShopPurchase {
            purchase_id: id.into(),
            amount: 1,
        },
    }
}

pub fn req_level(skill_id: &str, level: u32) -> Requirement {
    Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: skill_id.into(),
            level,
        },
    }
}

pub fn easy_cat() -> MasteryGuildCategory {
    MasteryGuildCategory {
        id: "easy".into(),
        display_name: "Easy".into(),
        icon: String::new(),
        base_points: 1,
        requirements: vec![],
        display_requirements: vec![],
    }
}

pub fn add_rank(c: &mut GameCatalog, skill_id: &str, id: &str, pct: f64) {
    c.mastery_guild_ranks.insert(
        id.into(),
        MasteryGuildRank {
            id: id.into(),
            skill_id: Some(skill_id.into()),
            display_name: id.into(),
            point_percent_required: pct,
        },
    );
}

pub fn add_combat_foundation(c: &mut GameCatalog) {
    for (id, name) in [
        ("MelvorBase:Attack", "Attack"),
        ("MelvorBase:Strength", "Strength"),
        ("MelvorBase:Defence", "Defence"),
        ("MelvorBase:Hitpoints", "Hitpoints"),
        ("MelvorBase:Ranged", "Ranged"),
        ("MelvorBase:Magic", "Magic"),
        ("MelvorBase:Slayer", "Slayer"),
        ("MelvorBase:Prayer", "Prayer"),
    ] {
        c.skills.insert(id.into(), skill(id, name, true));
    }
    c.currencies.insert(GP.into(), currency(GP));
    c.currencies.insert(SC.into(), currency(SC));
    for (id, style, skill_id, name, acc, eva) in [
        (
            "MelvorBase:Stab",
            "MelvorBase:Melee",
            "MelvorBase:Attack",
            "Stab",
            "MelvorBase:StabAttackBonus",
            "MelvorBase:StabDefenceBonus",
        ),
        (
            "MelvorBase:Crush",
            "MelvorBase:Melee",
            "MelvorBase:Strength",
            "Crush",
            "MelvorBase:CrushAttackBonus",
            "MelvorBase:CrushDefenceBonus",
        ),
        (
            "MelvorBase:Accurate",
            "MelvorBase:Ranged",
            "MelvorBase:Ranged",
            "Accurate",
            "MelvorBase:RangedAttackBonus",
            "MelvorBase:RangedDefenceBonus",
        ),
        (
            "MelvorBase:MagicStandard",
            "MelvorBase:Magic",
            "MelvorBase:Magic",
            "Standard",
            "MelvorBase:MagicAttackBonus",
            "MelvorBase:MagicDefenceBonus",
        ),
    ] {
        c.attack_stances.insert(
            id.into(),
            AttackStance {
                id: id.into(),
                display_name: name.into(),
                icon: String::new(),
                combat_style: style.into(),
                evasion_stat: eva.into(),
                accuracy_stat: acc.into(),
                bonuses: None,
                experience_gain: vec![DamageExperienceGain {
                    skill_id: skill_id.into(),
                    experience_per_damage: 0.4,
                }],
            },
        );
    }
    c.weapon_types.insert(
        "MelvorBase:Melee".into(),
        WeaponType {
            id: "MelvorBase:Melee".into(),
            display_name: "Melee".into(),
            stances: vec!["MelvorBase:Stab".into(), "MelvorBase:Crush".into()],
        },
    );
    c.weapon_types.insert(
        "MelvorBase:Bow".into(),
        WeaponType {
            id: "MelvorBase:Bow".into(),
            display_name: "Bow".into(),
            stances: vec!["MelvorBase:Accurate".into()],
        },
    );
    c.weapon_types.insert(
        "MelvorBase:Staff".into(),
        WeaponType {
            id: "MelvorBase:Staff".into(),
            display_name: "Staff".into(),
            stances: vec!["MelvorBase:MagicStandard".into()],
        },
    );
    for slot_id in [
        "MelvorBase:Weapon",
        "MelvorBase:Offhand",
        "MelvorBase:Ammo",
        "MelvorBase:Head",
    ] {
        c.equipment_slots.insert(
            slot_id.into(),
            EquipmentSlot {
                id: slot_id.into(),
                display_name: slot_id.into(),
                fits_type: "MelvorBase:CombatEquipment".into(),
                unlock_requirements: vec![],
            },
        );
    }
}

pub fn enemy(id: &str, hp: u32, atk: u32, str_lvl: u32, str_bonus: f64, atk_int_ms: f64) -> Enemy {
    let mut levels = BTreeMap::new();
    levels.insert("MelvorBase:Hitpoints".into(), hp);
    levels.insert("MelvorBase:Attack".into(), atk);
    levels.insert("MelvorBase:Strength".into(), str_lvl);
    let mut stats = CombatStatsBlock::default();
    stats
        .stats
        .insert("MelvorBase:MeleeStrengthBonus".into(), str_bonus);
    stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), atk_int_ms);
    Enemy {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        levels,
        stats,
        damage_type: None,
        element: None,
        stances: vec![],
        drops: DropPool::default(),
        attacks: vec![],
        passives: vec![],
        requirements: vec![],
        display_requirements: vec![],
        ignore_completion: false,
    }
}

pub fn combat_area(id: &str, enemies: Vec<&str>, darkness: i64) -> CombatArea {
    CombatArea {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: String::new(),
        difficulty: None,
        darkness,
        enemies: enemies.into_iter().map(Into::into).collect(),
        passives: vec![],
        effect: None,
        rewards: None,
        unlock_requirements: vec![],
        display_requirements: vec![],
    }
}

pub fn dungeon(id: &str, enemy_ids: Vec<&str>, darkness: i64, rewards: DropPool) -> Dungeon {
    Dungeon {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: String::new(),
        difficulty: None,
        darkness,
        waves: enemy_ids
            .into_iter()
            .map(|eid| DungeonWave {
                count: 1,
                enemies: vec![DungeonWaveEnemy {
                    enemy_id: eid.into(),
                    weight: 1.0,
                }],
            })
            .collect(),
        rewards,
        passives: vec![],
        effect: None,
        unlock_requirements: vec![],
        display_requirements: vec![],
    }
}

pub fn slayer_master(
    id: &str,
    areas: Vec<&str>,
    unlock_requirements: Vec<Requirement>,
) -> SlayerMaster {
    SlayerMaster {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        areas: areas.into_iter().map(Into::into).collect(),
        unlock_requirements,
        base_task_length: 1,
        reroll_cost: CurrencyQty {
            currency_id: SC.into(),
            quantity: 0,
        },
        block_slots: vec![],
        block_cost: CurrencyQty {
            currency_id: SC.into(),
            quantity: 10,
        },
        reward_currency: SC.into(),
    }
}

pub fn simple_agility_course(
    c: &mut GameCatalog,
    course_id: &str,
    obs_id: &str,
    tech_id: &str,
    base_tech_xp: f64,
) {
    c.agility_techniques.insert(
        tech_id.into(),
        AgilityTechnique {
            id: tech_id.into(),
            display_name: tech_id.into(),
            icon: String::new(),
            level_cap: 10,
            unlock_requirements: vec![],
            difficulty_met_bonuses: vec![],
            training_location: None,
        },
    );
    c.agility_obstacles.insert(
        obs_id.into(),
        AgilityObstacle {
            id: obs_id.into(),
            display_name: obs_id.into(),
            icon: String::new(),
            base_interval: 1000.0,
            technique: Some(tech_id.into()),
            difficulty: 1.0,
            damage: 0.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: vec![],
        },
    );
    let path_id = format!("{course_id}_path");
    c.agility_course_paths.insert(
        path_id.clone(),
        AgilityCoursePath {
            id: path_id.clone(),
            display_name: path_id.clone(),
            obstacles: vec![obs_id.into()],
            base_experience: 10.0,
            base_technique_experience: base_tech_xp,
            random_obstacle_products: vec![],
        },
    );
    c.agility_courses.insert(
        course_id.into(),
        AgilityCourse {
            id: course_id.into(),
            display_name: course_id.into(),
            icon: String::new(),
            location: "loc1".into(),
            paths: vec![path_id],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: vec![],
            gives_technique_xp: true,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
}

pub fn set_all_levels(catalog: &GameCatalog, profile: &mut PlayerProfile, level: u32) {
    for sid in catalog.skills.keys() {
        profile.set_skill_level(sid, level);
    }
}
