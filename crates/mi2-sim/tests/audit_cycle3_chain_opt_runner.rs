use std::collections::BTreeMap;
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout};
use mi2_data::{
    ArtisanRecipe, AstrologyConstellation, AstrologyNode, AttackStance, ChanceItemQty, CombatArea,
    CombatEffectDef, CombatStatsBlock, ComponentModifier, CostBundle, Currency, CurrencyQty,
    DamageExperienceGain, DropPool, Enemy, EnemyStanceWeight, EquipmentCapability, EquipmentSlot,
    FoodCapability, GameCatalog, Item, ItemCapabilities, ItemQty, ItemRange, ModifierBundle,
    ShopProvides, ShopPurchase, Skill, StatKey, ThievingLocation, ThievingRecipe,
    ToolbeltCapability, ToolbeltSlot, TypedData, WeaponCapability, WeaponType, WoodcuttingRecipe,
};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric, SourceSelectionReason};
use mi2_sim::combat::CombatTarget;
use mi2_sim::optimizer::precompute_owned_combat_presets;
use mi2_sim::runner::{SimJobToken, SimRunner, UpgradeKind, UpgradeRoiRequest};
use mi2_sim::skills::SkillActionTarget;
use mi2_sim::thieving_advisor::evaluate_thieving_advisory;
use serde_json::json;

const GP: &str = "MelvorBase:GoldPieces";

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

fn mk_item(id: &str, name: &str, gp: i64) -> Item {
    Item {
        id: id.into(),
        display_name: name.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: GP.into(),
            quantity: gp,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: vec![],
        ignore_completion: false,
    }
}

fn mk_gp_currency() -> Currency {
    Currency {
        id: GP.into(),
        display_name: "Gold Pieces".into(),
        display_name_short: "GP".into(),
        icon: String::new(),
        display_priority: 0,
    }
}

fn comp_mod(
    stats_type: &str,
    name: &str,
    value: f64,
    local_context: Option<serde_json::Value>,
) -> ComponentModifier {
    ComponentModifier {
        stat: StatKey {
            stats_type: stats_type.into(),
            name: name.into(),
        },
        value,
        local_context,
        from_context: None,
        condition: None,
        scaling: None,
    }
}

fn base_combat_catalog() -> GameCatalog {
    let mut c = GameCatalog::default();
    c.currencies.insert(GP.into(), mk_gp_currency());
    for (id, name, is_combat) in [
        ("MelvorBase:Combat", "Combat", true),
        ("MelvorBase:Attack", "Attack", true),
        ("MelvorBase:Strength", "Strength", true),
        ("MelvorBase:Defence", "Defence", true),
        ("MelvorBase:Hitpoints", "Hitpoints", true),
        ("MelvorBase:Ranged", "Ranged", true),
        ("MelvorBase:Magic", "Magic", true),
        ("MelvorBase:Woodcutting", "Woodcutting", false),
        ("MelvorBase:Mining", "Mining", false),
        ("MelvorBase:Smithing", "Smithing", false),
        ("MelvorBase:Thieving", "Thieving", false),
        ("MelvorBase:Astrology", "Astrology", false),
    ] {
        c.skills.insert(id.into(), mk_skill(id, name, is_combat));
    }
    for (slot_id, fits) in [
        ("MelvorBase:Weapon", "MelvorBase:Weapon"),
        ("MelvorBase:Offhand", "MelvorBase:Offhand"),
        ("MelvorBase:Ammo", "MelvorBase:Ammo"),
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
    for (wt_id, stance_id) in [
        ("MelvorBase:Sword", "MelvorBase:Stab"),
        ("MelvorBase:Bow", "MelvorBase:Rapid"),
        ("MelvorBase:Javelin", "MelvorBase:Rapid"),
    ] {
        c.weapon_types.insert(
            wt_id.into(),
            WeaponType {
                id: wt_id.into(),
                display_name: wt_id.into(),
                stances: vec![stance_id.into()],
            },
        );
    }
    c.attack_stances.insert(
        "MelvorBase:Stab".into(),
        AttackStance {
            id: "MelvorBase:Stab".into(),
            display_name: "Stab".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            evasion_stat: "MelvorBase:MeleeEvasion".into(),
            accuracy_stat: "MelvorBase:MeleeAccuracy".into(),
            experience_gain: vec![DamageExperienceGain {
                skill_id: "MelvorBase:Attack".into(),
                experience_per_damage: 0.4,
            }],
            bonuses: None,
        },
    );
    c.attack_stances.insert(
        "MelvorBase:Rapid".into(),
        AttackStance {
            id: "MelvorBase:Rapid".into(),
            display_name: "Rapid".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Ranged".into(),
            evasion_stat: "MelvorBase:RangedEvasion".into(),
            accuracy_stat: "MelvorBase:RangedAccuracy".into(),
            experience_gain: vec![DamageExperienceGain {
                skill_id: "MelvorBase:Ranged".into(),
                experience_per_damage: 0.4,
            }],
            bonuses: None,
        },
    );
    c
}

/// C3-OPT-1:
/// `CombatPresetInventory` replaces 0-stock `Deplete` food (`Shrimp` 0 vs `Shark` 500) and skips
/// 0-stock `Deplete` equipped ammo/thrown weapon (`DragonArrow` 0 vs `IronArrow` 500;
/// `DragonJavelin` 0 vs `IronJavelin` 500), while preserving `Infinite` 0-stock equipped ammo.
#[test]
fn c3_opt_1_combat_presets_skip_zero_stock_deplete_food_and_ammo_preserve_infinite() {
    let mut c = base_combat_catalog();

    // Food: Shrimp (heal 10) vs Shark (heal 100)
    for (id, name, heal) in [("test:Shrimp", "Shrimp", 10), ("test:Shark", "Shark", 100)] {
        let mut it = mk_item(id, name, heal);
        it.capabilities.food = Some(FoodCapability {
            base_healing: heal,
            bonuses: None,
            bonuses_component: None,
        });
        c.items.insert(id.into(), it);
    }

    // Bow requiring Arrows
    let mut bow = mk_item("test:OakBow", "Oak Bow", 50);
    let mut bow_stats = CombatStatsBlock::default();
    bow_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 2000.0);
    bow_stats
        .stats
        .insert("MelvorBase:RangedAttackBonus".into(), 30.0);
    bow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: vec!["MelvorBase:Weapon".into(), "MelvorBase:Offhand".into()],
        requirements: vec![],
        stats: bow_stats,
        bonuses: None,
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    bow.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Bow".into(),
        damage_type: "MelvorBase:Normal".into(),
        elements: vec![],
        required_ammo_type: Some("MelvorBase:Arrows".into()),
    });
    c.items.insert(bow.id.clone(), bow);

    // Arrows: DragonArrow (+80) vs IronArrow (+10)
    for (id, name, str_bonus) in [
        ("test:DragonArrow", "Dragon Arrow", 80.0),
        ("test:IronArrow", "Iron Arrow", 10.0),
    ] {
        let mut arrow = mk_item(id, name, 5);
        let mut st = CombatStatsBlock::default();
        st.stats
            .insert("MelvorBase:RangedStrengthBonus".into(), str_bonus);
        arrow.capabilities.equipment = Some(EquipmentCapability {
            equipment_type: "MelvorBase:Ammo".into(),
            occupies_slots: vec!["MelvorBase:Ammo".into()],
            requirements: vec![],
            stats: st,
            bonuses: None,
            can_equip_quantity: true,
            attacks: vec![],
            ammo_type: Some("MelvorBase:Arrows".into()),
            consumes_on: vec![],
        });
        c.items.insert(id.into(), arrow);
    }

    // Self-ammo thrown weapons: DragonJavelin (+90) vs IronJavelin (+15)
    for (id, name, str_bonus) in [
        ("test:DragonJavelin", "Dragon Javelin", 90.0),
        ("test:IronJavelin", "Iron Javelin", 15.0),
    ] {
        let mut jav = mk_item(id, name, 20);
        let mut st = CombatStatsBlock::default();
        st.stats.insert("MelvorBase:AttackInterval".into(), 2000.0);
        st.stats
            .insert("MelvorBase:RangedStrengthBonus".into(), str_bonus);
        st.stats
            .insert("MelvorBase:RangedAttackBonus".into(), str_bonus);
        jav.capabilities.equipment = Some(EquipmentCapability {
            equipment_type: "MelvorBase:Weapon".into(),
            occupies_slots: vec!["MelvorBase:Weapon".into()],
            requirements: vec![],
            stats: st,
            bonuses: None,
            can_equip_quantity: true,
            attacks: vec![],
            ammo_type: Some("MelvorBase:Javelins".into()),
            consumes_on: vec![],
        });
        jav.capabilities.weapon = Some(WeaponCapability {
            weapon_type: "MelvorBase:Javelin".into(),
            damage_type: "MelvorBase:Normal".into(),
            elements: vec![],
            required_ammo_type: Some("MelvorBase:Javelins".into()),
        });
        c.items.insert(id.into(), jav);
    }
    c.acquisition_index = AcquisitionIndex::build(&c);

    // Part A: 0-stock Deplete Shrimp + 0-stock Deplete DragonArrow vs stocked Shark (500) + IronArrow (500)
    let mut profile_a = PlayerProfile::default();
    profile_a.set_skill_level("MelvorBase:Ranged", 50);
    profile_a.owned_pool.mark_owned("test:OakBow");
    profile_a
        .owned_pool
        .set_consumable_quantity("test:IronArrow", 500);
    profile_a
        .owned_pool
        .set_consumable_quantity("test:Shark", 500);
    let mut lo_a = SkillLoadout::default();
    lo_a.equipment
        .insert("MelvorBase:Weapon".into(), "test:OakBow".into());
    lo_a.equipment
        .insert("MelvorBase:Ammo".into(), "test:DragonArrow".into());
    lo_a.ammo = Some(ConsumableSlotConfig::new(
        "test:DragonArrow",
        DepletionMode::Deplete,
    ));
    lo_a.food = Some(ConsumableSlotConfig::new(
        "test:Shrimp",
        DepletionMode::Deplete,
    ));
    profile_a
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo_a);

    let presets_a = precompute_owned_combat_presets(&c, &profile_a);
    let ranged_a: Vec<_> = presets_a
        .iter()
        .filter(|p| !p.is_equipped_baseline && p.style_label == "Ranged")
        .collect();
    assert!(
        !ranged_a.is_empty(),
        "must produce Ranged preset with stocked IronArrow + Shark: {presets_a:?}"
    );
    for p in &ranged_a {
        assert_eq!(
            p.loadout
                .equipment
                .get("MelvorBase:Ammo")
                .map(String::as_str),
            Some("test:IronArrow"),
            "0-stock Deplete DragonArrow must be replaced by stocked IronArrow: {p:?}"
        );
        assert_eq!(
            p.loadout.food.as_ref().map(|f| f.item_id.as_str()),
            Some("test:Shark"),
            "0-stock Deplete Shrimp must be replaced by stocked Shark: {p:?}"
        );
    }

    // Part B: 0-stock Deplete thrown weapon DragonJavelin vs stocked IronJavelin (500)
    let mut profile_b = PlayerProfile::default();
    profile_b.set_skill_level("MelvorBase:Ranged", 50);
    profile_b
        .owned_pool
        .set_consumable_quantity("test:IronJavelin", 500);
    profile_b
        .owned_pool
        .set_consumable_quantity("test:Shark", 500);
    let mut lo_b = SkillLoadout::default();
    lo_b.equipment
        .insert("MelvorBase:Weapon".into(), "test:DragonJavelin".into());
    lo_b.ammo = Some(ConsumableSlotConfig::new(
        "test:DragonJavelin",
        DepletionMode::Deplete,
    ));
    lo_b.extra_consumables.insert(
        "MelvorBase:Weapon".into(),
        ConsumableSlotConfig::new("test:DragonJavelin", DepletionMode::Deplete),
    );
    profile_b
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo_b);

    let presets_b = precompute_owned_combat_presets(&c, &profile_b);
    let ranged_b: Vec<_> = presets_b
        .iter()
        .filter(|p| !p.is_equipped_baseline && p.style_label == "Ranged")
        .collect();
    assert!(
        !ranged_b.is_empty(),
        "must produce Ranged preset with stocked IronJavelin: {presets_b:?}"
    );
    for p in &ranged_b {
        assert_eq!(
            p.loadout
                .equipment
                .get("MelvorBase:Weapon")
                .map(String::as_str),
            Some("test:IronJavelin"),
            "0-stock Deplete DragonJavelin must be skipped in favor of stocked IronJavelin: {p:?}"
        );
    }

    // Part C: 0-stock Infinite equipped DragonArrow IS preserved and beats stocked IronArrow
    let mut profile_c = profile_a.clone();
    profile_c
        .skill_loadouts
        .get_mut("MelvorBase:Combat")
        .unwrap()
        .ammo = Some(ConsumableSlotConfig::new(
        "test:DragonArrow",
        DepletionMode::Infinite,
    ));
    let presets_c = precompute_owned_combat_presets(&c, &profile_c);
    let ranged_c: Vec<_> = presets_c
        .iter()
        .filter(|p| !p.is_equipped_baseline && p.style_label == "Ranged")
        .collect();
    assert!(
        !ranged_c.is_empty(),
        "must produce Ranged preset preserving Infinite DragonArrow: {presets_c:?}"
    );
    for p in &ranged_c {
        assert_eq!(
            p.loadout
                .equipment
                .get("MelvorBase:Ammo")
                .map(String::as_str),
            Some("test:DragonArrow"),
            "0-stock Infinite DragonArrow must be preserved: {p:?}"
        );
        assert_eq!(
            p.loadout.ammo.as_ref().map(|a| a.depletion_mode),
            Some(DepletionMode::Infinite),
            "Infinite depletion mode must remain intact: {p:?}"
        );
    }

    // Part D (R1-B-P2-1): quantity_override == Some(0) on a stocked Deplete equipped ammo
    // MUST be skipped in favor of stocked IronArrow, and disabled ammo must NOT shadow an
    // enabled extra_consumables entry.
    let mut profile_d = profile_a.clone();
    profile_d
        .owned_pool
        .set_consumable_quantity("test:DragonArrow", 500);
    let lo_d = profile_d
        .skill_loadouts
        .get_mut("MelvorBase:Combat")
        .unwrap();
    lo_d.ammo = Some(ConsumableSlotConfig {
        item_id: "test:DragonArrow".into(),
        depletion_mode: DepletionMode::Deplete,
        quantity_override: Some(0),
        enabled: true,
    });
    let presets_d = precompute_owned_combat_presets(&c, &profile_d);
    let ranged_d: Vec<_> = presets_d
        .iter()
        .filter(|p| !p.is_equipped_baseline && p.style_label == "Ranged")
        .collect();
    assert!(!ranged_d.is_empty());
    for p in &ranged_d {
        assert_eq!(
            p.loadout
                .equipment
                .get("MelvorBase:Ammo")
                .map(String::as_str),
            Some("test:IronArrow"),
            "quantity_override=Some(0) stocked Deplete DragonArrow must be skipped: {p:?}"
        );
    }

    // Part E (R1-B-P2-1): disabled base_loadout.ammo must NOT shadow an enabled Infinite extra_consumables entry.
    let mut profile_e = profile_a.clone();
    let lo_e = profile_e
        .skill_loadouts
        .get_mut("MelvorBase:Combat")
        .unwrap();
    lo_e.ammo = Some(ConsumableSlotConfig {
        item_id: "test:DragonArrow".into(),
        depletion_mode: DepletionMode::Deplete,
        quantity_override: None,
        enabled: false,
    });
    lo_e.extra_consumables.insert(
        "MelvorBase:Ammo".into(),
        ConsumableSlotConfig {
            item_id: "test:DragonArrow".into(),
            depletion_mode: DepletionMode::Infinite,
            quantity_override: None,
            enabled: true,
        },
    );
    let presets_e = precompute_owned_combat_presets(&c, &profile_e);
    let ranged_e: Vec<_> = presets_e
        .iter()
        .filter(|p| !p.is_equipped_baseline && p.style_label == "Ranged")
        .collect();
    assert!(!ranged_e.is_empty());
    for p in &ranged_e {
        assert_eq!(
            p.loadout
                .equipment
                .get("MelvorBase:Ammo")
                .map(String::as_str),
            Some("test:DragonArrow"),
            "enabled Infinite extra_consumables entry must not be shadowed by disabled base_loadout.ammo: {p:?}"
        );
        assert!(
            p.loadout.ammo.as_ref().is_some_and(|a| {
                a.item_id == "test:DragonArrow"
                    && a.enabled
                    && a.depletion_mode == DepletionMode::Infinite
            }),
            "R2-B-P1-1: equip_item_safely must preserve enabled Infinite depletion mode from extra_consumables on loadout.ammo: {p:?}"
        );
    }
}

/// C3-ROI-1 & C3-ROI-2:
/// `evaluate_upgrade_roi` retains `CombatEffect`-only and `CombatStat`-scoped Astrology nodes +
/// `Item`-scoped shop binding + `ChainTarget::Item` scoped shop upgrades, prunes unrelated skills,
/// and marks Major Astrology nodes `affordable_now: false` when `unlocked_minors <
/// minor_nodes_per_major_node` (and `true` once `unlocked_minors >= minor_nodes_per_major_node`).
#[test]
fn c3_roi_1_and_2_retains_combat_effect_combat_stat_item_binding_and_gates_major_astrology() {
    let mut c = base_combat_catalog();

    // Sword & Goblin for Combat ROI
    let mut sword = mk_item("test:Sword", "Sword", 10);
    let mut sw_stats = CombatStatsBlock::default();
    sw_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 2000.0);
    sw_stats
        .stats
        .insert("MelvorBase:MeleeStrengthBonus".into(), 20.0);
    sw_stats
        .stats
        .insert("MelvorBase:MeleeAttackBonus".into(), 50.0);
    sword.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: vec!["MelvorBase:Weapon".into()],
        requirements: vec![],
        stats: sw_stats,
        bonuses: None,
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    sword.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Sword".into(),
        damage_type: "MelvorBase:Normal".into(),
        elements: vec![],
        required_ammo_type: None,
    });
    c.items.insert(sword.id.clone(), sword);
    c.items.insert(
        "test:GoblinLoot".into(),
        mk_item("test:GoblinLoot", "Goblin Loot", 100),
    );

    let mut enemy_stats = CombatStatsBlock::default();
    enemy_stats
        .stats
        .insert("MelvorBase:MaxHitpoints".into(), 200.0);
    enemy_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 4000.0);
    enemy_stats.stats.insert("MelvorBase:MaxHit".into(), 1.0);
    enemy_stats.stats.insert("MelvorBase:MinHit".into(), 1.0);
    enemy_stats
        .stats
        .insert("MelvorBase:AccuracyRating".into(), 5.0);
    c.enemies.insert(
        "test:Goblin".into(),
        Enemy {
            id: "test:Goblin".into(),
            display_name: "Goblin".into(),
            icon: String::new(),
            levels: BTreeMap::from([
                ("MelvorBase:Attack".into(), 1),
                ("MelvorBase:Strength".into(), 1),
                ("MelvorBase:Defence".into(), 1),
                ("MelvorBase:Hitpoints".into(), 20),
            ]),
            stats: enemy_stats,
            damage_type: Some("MelvorBase:Normal".into()),
            element: None,
            stances: vec![EnemyStanceWeight {
                stance_id: "MelvorBase:Stab".into(),
                weight: 1.0,
            }],
            drops: DropPool {
                fixed_items: vec![ItemRange {
                    item_id: "test:GoblinLoot".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                }],
                item_tables: vec![],
                fixed_currencies: vec![],
            },
            attacks: vec![],
            passives: vec![],
            requirements: vec![],
            display_requirements: vec![],
            ignore_completion: false,
        },
    );
    c.combat_areas.insert(
        "test:Camp".into(),
        CombatArea {
            id: "test:Camp".into(),
            display_name: "Camp".into(),
            icon: String::new(),
            category: "MelvorBase:CombatAreas".into(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["test:Goblin".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );

    // CombatEffect definition for CombatEffect-only Astrology node
    let haste: CombatEffectDef = serde_json::from_value(json!({
        "id": "test:HasteEffect",
        "display_name": "Haste",
        "icon": "",
        "is_positive": true,
        "default_turns": 10,
        "modifiers": [{
            "stat": {
                "stats_type": "MelvorBase:Character",
                "name": "PercentAttackInterval"
            },
            "value": -0.25,
            "local_context": {
                "Component": {
                    "Entity": "Placeholder:Placeholder",
                    "Component": "Placeholder"
                }
            },
            "from_context": null,
            "condition": null,
            "scaling": null
        }]
    }))
    .unwrap();
    c.turn_counting_effects.insert(haste.id.clone(), haste);

    // Astrology constellation requiring 2 minor nodes per major node
    c.astrology_nodes.insert(
        "test:AstroCombatEffect".into(),
        AstrologyNode {
            id: "test:AstroCombatEffect".into(),
            display_name: "Opening Haste".into(),
            node_type: "minor".into(),
            description: None,
            bonuses: Some(ModifierBundle {
                combat_effect: vec![json!({
                    "Character": { "Entity": "MelvorBase:Combat", "Component": "Player" },
                    "Modifier": {
                        "Effect": {
                            "Type": "MelvorBase:TurnCounting",
                            "Data": {
                                "Effect": "test:HasteEffect",
                                "Configuration": { "Turns": 10 }
                            }
                        },
                        "Trigger": { "Type": "MelvorBase:AtStartOfFight", "Data": {} },
                        "AppliesTo": "Self"
                    },
                    "Chance": 1.0
                })],
                ..Default::default()
            }),
            unlock_requirements: vec![],
        },
    );
    c.astrology_nodes.insert(
        "test:AstroCombatStat".into(),
        AstrologyNode {
            id: "test:AstroCombatStat".into(),
            display_name: "Might of Mars".into(),
            node_type: "minor".into(),
            description: None,
            bonuses: Some(ModifierBundle {
                component: vec![comp_mod(
                    "MelvorBase:Character",
                    "FlatCombatStatValue",
                    100.0,
                    Some(json!({ "CombatStat": "MelvorBase:MeleeStrengthBonus" })),
                )],
                ..Default::default()
            }),
            unlock_requirements: vec![],
        },
    );
    c.astrology_nodes.insert(
        "test:AstroUnrelatedWC".into(),
        AstrologyNode {
            id: "test:AstroUnrelatedWC".into(),
            display_name: "Forest Breeze".into(),
            node_type: "minor".into(),
            description: None,
            bonuses: Some(ModifierBundle {
                component: vec![comp_mod(
                    "MelvorBase:WoodcuttingAction",
                    "PercentInterval",
                    -0.25,
                    None,
                )],
                ..Default::default()
            }),
            unlock_requirements: vec![],
        },
    );
    c.astrology_nodes.insert(
        "test:AstroMajor".into(),
        AstrologyNode {
            id: "test:AstroMajor".into(),
            display_name: "Starlord Speed".into(),
            node_type: "major".into(),
            description: None,
            bonuses: Some(ModifierBundle {
                component: vec![comp_mod(
                    "MelvorBase:Character",
                    "PercentAttackInterval",
                    -0.20,
                    None,
                )],
                ..Default::default()
            }),
            unlock_requirements: vec![],
        },
    );
    c.astrology_constellations.insert(
        "test:WarStar".into(),
        AstrologyConstellation {
            id: "test:WarStar".into(),
            display_name: "War Star".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 3000.0,
            base_knowledge: 1.0,
            minor_node_unlock_knowledge: vec![0, 0, 0],
            minor_nodes_per_major_node: 2,
            minor_nodes: vec![
                "test:AstroCombatEffect".into(),
                "test:AstroCombatStat".into(),
                "test:AstroUnrelatedWC".into(),
            ],
            major_nodes: vec!["test:AstroMajor".into()],
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Woodcutting setup for Item-scoped shop binding & ChainTarget::Item scoped shop upgrade
    c.items.insert(
        "test:OakLog".into(),
        mk_item("test:OakLog", "Oak Log", 1000),
    );
    c.toolbelt_slots.insert(
        "MelvorBase:WcToolSlot".into(),
        ToolbeltSlot {
            id: "MelvorBase:WcToolSlot".into(),
            display_name: "WC Tool".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            fits_type: "MelvorBase:WcTool".into(),
            unlock_requirements: vec![],
        },
    );
    let mut oil = mk_item("test:OakOil", "Oak Oil", 200);
    oil.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:WcTool".into(),
        requirements: vec![],
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:GainExperience".into(),
            data: json!({
                "Component": { "Entity": "MelvorBase:Woodcutting" },
                "Chance": 1.0
            }),
        }],
    });
    c.items.insert(oil.id.clone(), oil);
    c.woodcutting_recipes.insert(
        "test:CutOak".into(),
        WoodcuttingRecipe {
            id: "test:CutOak".into(),
            display_name: "Cut Oak".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 25.0,
            base_interval: 2000.0,
            product: ItemQty {
                item_id: "test:OakLog".into(),
                quantity: 1,
            },
            base_max_health: 10,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.shop_purchases.insert(
        "test:OilBinding".into(),
        ShopPurchase {
            id: "test:OilBinding".into(),
            display_name: "Oak Oil Binding".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            costs: CostBundle {
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 100,
                }],
                items: vec![],
            },
            provides: ShopProvides {
                bonuses: Some(ModifierBundle {
                    component: vec![comp_mod(
                        "MelvorBase:Toolbelt",
                        "PreservationChance",
                        0.9,
                        Some(json!({
                            "Component": {
                                "Entity": "MelvorBase:Woodcutting",
                                "Component": "Toolbelt"
                            },
                            "Item": "test:OakOil"
                        })),
                    )],
                    ..Default::default()
                }),
                ..Default::default()
            },
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.shop_purchases.insert(
        "test:OakSpeed".into(),
        ShopPurchase {
            id: "test:OakSpeed".into(),
            display_name: "Oak Speed".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            costs: CostBundle {
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 100,
                }],
                items: vec![],
            },
            provides: ShopProvides {
                bonuses: Some(ModifierBundle {
                    component: vec![comp_mod(
                        "MelvorBase:WoodcuttingAction",
                        "PercentInterval",
                        -0.30,
                        Some(json!({
                            "Component": {
                                "Entity": "MelvorBase:Woodcutting",
                                "Component": "Action"
                            },
                            "Recipe": "test:CutOak"
                        })),
                    )],
                    ..Default::default()
                }),
                ..Default::default()
            },
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.shop_purchases.insert(
        "test:MiningSpeed".into(),
        ShopPurchase {
            id: "test:MiningSpeed".into(),
            display_name: "Mining Speed".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            costs: CostBundle {
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 100,
                }],
                items: vec![],
            },
            provides: ShopProvides {
                bonuses: Some(ModifierBundle {
                    component: vec![comp_mod(
                        "MelvorBase:MiningAction",
                        "PercentInterval",
                        -0.30,
                        None,
                    )],
                    ..Default::default()
                }),
                ..Default::default()
            },
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Hitpoints",
        "MelvorBase:Woodcutting",
        "MelvorBase:Astrology",
    ] {
        profile.set_skill_level(s, 50);
    }
    profile.owned_pool.set_currency(GP, 10_000);
    profile.owned_pool.mark_owned("test:Sword");
    profile
        .owned_pool
        .set_consumable_quantity("test:OakOil", 5_000);

    let mut combat_lo = SkillLoadout::default();
    combat_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Sword".into());
    combat_lo.attack_stance = Some("MelvorBase:Stab".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), combat_lo);

    let mut wc_lo = SkillLoadout::default();
    wc_lo
        .toolbelt
        .insert("MelvorBase:WcToolSlot".into(), "test:OakOil".into());
    wc_lo.extra_consumables.insert(
        "MelvorBase:WcToolSlot".into(),
        ConsumableSlotConfig::new("test:OakOil", DepletionMode::Deplete),
    );
    profile
        .skill_loadouts
        .insert("MelvorBase:Woodcutting".into(), wc_lo);

    let runner = SimRunner::new(Arc::new(c), profile.clone());
    let token = SimJobToken::new();

    // 1. Combat ROI with 0 unlocked minors (< minor_nodes_per_major_node = 2)
    let combat_roi_all = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile: profile.clone(),
                target: ChainTarget::Combat(CombatTarget::Enemy("test:Goblin".into())),
                objective: ObjectiveMetric::EffectiveTargetXpPerHr,
                use_bank_stock: true,
                include_unaffordable: true,
                max_results: 20,
                seed: 7,
            },
            &token,
        )
        .unwrap();
    let ce_row = combat_roi_all
        .entries
        .iter()
        .find(|e| e.upgrade_id == "test:AstroCombatEffect")
        .expect("CombatEffect-only Astrology node must be retained and scored");
    assert!(
        ce_row.delta_xp_per_hr > 0.0,
        "CombatEffect haste must improve combat XP/hr: {ce_row:?}"
    );
    let cs_row = combat_roi_all
        .entries
        .iter()
        .find(|e| e.upgrade_id == "test:AstroCombatStat")
        .expect("CombatStat-scoped Astrology node must be retained and scored");
    assert!(
        cs_row.delta_xp_per_hr > 0.0,
        "CombatStat MeleeStrengthBonus must improve combat XP/hr: {cs_row:?}"
    );
    let major_unaff = combat_roi_all
        .entries
        .iter()
        .find(|e| e.upgrade_id == "test:AstroMajor")
        .expect("Major Astrology node must appear when include_unaffordable=true");
    assert!(
        !major_unaff.affordable_now,
        "Major node must be affordable_now=false when unlocked_minors (0) < minor_nodes_per_major_node (2)"
    );
    assert!(
        !combat_roi_all
            .entries
            .iter()
            .any(|e| e.upgrade_id == "test:AstroUnrelatedWC" || e.upgrade_id == "test:MiningSpeed"),
        "Unrelated skill upgrades must remain pruned"
    );

    // 2. Combat ROI with include_unaffordable=false must exclude Major node while unlocked_minors=0
    let combat_roi_aff0 = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile: profile.clone(),
                target: ChainTarget::Combat(CombatTarget::Enemy("test:Goblin".into())),
                objective: ObjectiveMetric::EffectiveTargetXpPerHr,
                use_bank_stock: true,
                include_unaffordable: false,
                max_results: 20,
                seed: 7,
            },
            &token,
        )
        .unwrap();
    assert!(
        !combat_roi_aff0
            .entries
            .iter()
            .any(|e| e.upgrade_id == "test:AstroMajor"),
        "Major node must be filtered out when include_unaffordable=false and unlocked_minors < 2"
    );

    // 3. Unlock 2 minor nodes (>= minor_nodes_per_major_node): Major node becomes affordable_now=true!
    let mut profile_2minors = profile.clone();
    let st = profile_2minors
        .astrology_constellations
        .entry("test:WarStar".into())
        .or_default();
    st.unlocked_minor_nodes
        .insert("test:AstroCombatEffect".into());
    st.unlocked_minor_nodes
        .insert("test:AstroUnrelatedWC".into());
    let combat_roi_aff2 = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile: profile_2minors.clone(),
                target: ChainTarget::Combat(CombatTarget::Enemy("test:Goblin".into())),
                objective: ObjectiveMetric::EffectiveTargetXpPerHr,
                use_bank_stock: true,
                include_unaffordable: false,
                max_results: 20,
                seed: 7,
            },
            &token,
        )
        .unwrap();
    let major_aff = combat_roi_aff2
        .entries
        .iter()
        .find(|e| e.upgrade_id == "test:AstroMajor")
        .expect("Major node must be included once unlocked_minors >= minor_nodes_per_major_node");
    assert!(
        major_aff.affordable_now,
        "Major node must be affordable_now=true once unlocked_minors == 2"
    );

    // 4. Item-scoped Shop Binding on Woodcutting SkillAction target
    let wc_roi = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile: profile.clone(),
                target: ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
                    recipe_id: "test:CutOak".into(),
                }),
                objective: ObjectiveMetric::TrueNetGpPerHr,
                use_bank_stock: true,
                include_unaffordable: false,
                max_results: 20,
                seed: 7,
            },
            &token,
        )
        .unwrap();
    let binding_row = wc_roi
        .entries
        .iter()
        .find(|e| e.upgrade_id == "test:OilBinding")
        .expect("Item-scoped Toolbelt shop binding must be retained on Woodcutting ROI");
    assert_eq!(binding_row.kind, UpgradeKind::ShopPurchase);
    assert!(
        binding_row.delta_gp_per_hr > 0.0,
        "OilBinding preservation must increase net GP/hr: {binding_row:?}"
    );
    assert!(
        !wc_roi
            .entries
            .iter()
            .any(|e| e.upgrade_id == "test:MiningSpeed"),
        "Unrelated Mining upgrade must be pruned on Woodcutting ROI"
    );

    // 5. ChainTarget::Item scoped Shop upgrade (`test:OakSpeed` scoped to Recipe `test:CutOak`)
    let item_roi = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile,
                target: ChainTarget::Item {
                    item_id: "test:OakLog".into(),
                },
                objective: ObjectiveMetric::TrueNetGpPerHr,
                use_bank_stock: true,
                include_unaffordable: false,
                max_results: 20,
                seed: 7,
            },
            &token,
        )
        .unwrap();
    assert!(
        item_roi
            .entries
            .iter()
            .any(|e| e.upgrade_id == "test:OakSpeed" && e.delta_gp_per_hr > 0.0),
        "Recipe-scoped shop upgrade must be retained for ChainTarget::Item: {:?}",
        item_roi.entries
    );
    assert!(
        item_roi
            .entries
            .iter()
            .any(|e| e.upgrade_id == "test:OilBinding" && e.delta_gp_per_hr > 0.0),
        "Item-scoped Toolbelt binding must be retained for ChainTarget::Item: {:?}",
        item_roi.entries
    );
    assert!(
        !item_roi
            .entries
            .iter()
            .any(|e| e.upgrade_id == "test:MiningSpeed"),
        "Unrelated Mining upgrade must be pruned for ChainTarget::Item"
    );

    // 6. R1-B-P2-2: minor_nodes_per_major_node == 0 yields major_slots = 0 -> affordable_now = false
    let mut c_zero_ratio = runner.catalog().as_ref().clone();
    c_zero_ratio
        .astrology_constellations
        .values_mut()
        .for_each(|con| con.minor_nodes_per_major_node = 0);
    let runner_r2 = SimRunner::new(Arc::new(c_zero_ratio), profile_2minors.clone());
    let zero_ratio_roi = runner_r2
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile: profile_2minors,
                target: ChainTarget::Combat(CombatTarget::Enemy("test:Goblin".into())),
                objective: ObjectiveMetric::EffectiveTargetXpPerHr,
                use_bank_stock: true,
                include_unaffordable: true,
                max_results: 20,
                seed: 7,
            },
            &token,
        )
        .unwrap();
    let major_zero_ratio = zero_ratio_roi
        .entries
        .iter()
        .find(|e| e.upgrade_id == "test:AstroMajor")
        .expect("Major node present with include_unaffordable=true");
    assert!(
        !major_zero_ratio.affordable_now,
        "R1-B-P2-2: minor_nodes_per_major_node == 0 must yield affordable_now=false"
    );
}

/// C3-CHAIN-1:
/// `run_stock_trial` with preservation (`need > paid`), `bank < need`, and a `StockSupplement`
/// filling the gap credits `qty_released` / `surplus_gp` to the `StockSupplement` producer and
/// leaves idle `primary_child` with `qty_farmed == 0` and `surplus_gp == 0`.
#[test]
fn c3_chain_1_stock_trial_preservation_credits_stock_supplement_not_idle_primary() {
    let mut c = GameCatalog::default();
    c.currencies.insert(GP.into(), mk_gp_currency());
    c.skills.insert(
        "MelvorBase:Smithing".into(),
        mk_skill("MelvorBase:Smithing", "Smithing", false),
    );
    c.skills.insert(
        "MelvorBase:Woodcutting".into(),
        mk_skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    for (id, gp) in [
        ("test:OreA", 5),
        ("test:OreB", 5),
        ("test:Bar", 100),
        ("test:Sword", 500),
    ] {
        c.items.insert(id.into(), mk_item(id, id, gp));
    }
    // Steady-state gatherers: OreA fast (1s) so BarPrimary is AutoOptimized primary_child,
    // OreB slow (100s) so BarSupplement is only attached as StockSupplement.
    c.woodcutting_recipes.insert(
        "test:GatherOreA".into(),
        WoodcuttingRecipe {
            id: "test:GatherOreA".into(),
            display_name: "Gather OreA".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "test:OreA".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.woodcutting_recipes.insert(
        "test:GatherOreB".into(),
        WoodcuttingRecipe {
            id: "test:GatherOreB".into(),
            display_name: "Gather OreB".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 100_000.0,
            product: ItemQty {
                item_id: "test:OreB".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // 75% Smithing preservation on CraftSword so static expected demand for TargetQuantity(5)
    // is 5 * 2 * 0.25 = 2.5 Bars (> 2 banked OreB), forcing BarPrimary as primary_child while
    // BarSupplement attaches as StockSupplement and supplies the full gap=2 on 0-paid trials.
    c.shop_purchases.insert(
        "test:FullPres".into(),
        ShopPurchase {
            id: "test:FullPres".into(),
            display_name: "Full Preservation".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            costs: CostBundle::default(),
            provides: ShopProvides {
                bonuses: Some(ModifierBundle {
                    component: vec![comp_mod(
                        "MelvorBase:ArtisanAction",
                        "PreservationChance",
                        0.75,
                        Some(json!({
                            "Component": {
                                "Entity": "MelvorBase:Smithing",
                                "Component": "Action"
                            },
                            "Recipe": "test:CraftSword"
                        })),
                    )],
                    ..Default::default()
                }),
                ..Default::default()
            },
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.artisan_recipes.insert(
        "test:BarPrimary".into(),
        ArtisanRecipe {
            id: "test:BarPrimary".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Bar Primary".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:OreA".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "test:Bar".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c.artisan_recipes.insert(
        "test:BarSupplement".into(),
        ArtisanRecipe {
            id: "test:BarSupplement".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Bar Supplement".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 500.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:OreB".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "test:Bar".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c.artisan_recipes.insert(
        "test:CraftSword".into(),
        ArtisanRecipe {
            id: "test:CraftSword".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Craft Sword".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:Bar".into(),
                    quantity: 2,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "test:Sword".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Smithing", 50);
    profile.set_skill_level("MelvorBase:Woodcutting", 50);
    profile.set_shop_purchase("test:FullPres", 1);
    // 10 OreA (> 2 OreB) ensures BarPrimary wins steady-state + TargetQuantity(5) (expected 2.5 Bars > 2 OreB),
    // while 2 OreB allows BarSupplement (faster 500ms craft) to attach as StockSupplement and cover the full gap=2
    // on zero-paid preserved trials.
    profile.owned_pool.set_bank_quantity("test:OreA", 10);
    profile.owned_pool.set_bank_quantity("test:OreB", 2);

    let runner = SimRunner::new(Arc::new(c), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "test:Sword".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(5);
    req.objective = ObjectiveMetric::FastestTime;
    req.use_bank_for_submaterials = true;
    req.stage1_trials = 16;
    req.stage2_trials = 16;

    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(report.output_quantity, 5.0);

    let bar_primary = report
        .root
        .children
        .iter()
        .find(|n| {
            n.item_id == "test:Bar" && n.selection_reason != SourceSelectionReason::StockSupplement
        })
        .expect("primary Bar node present");
    let bar_supp = report
        .root
        .children
        .iter()
        .find(|n| {
            n.item_id == "test:Bar" && n.selection_reason == SourceSelectionReason::StockSupplement
        })
        .expect("StockSupplement Bar node present");

    assert_eq!(
        bar_supp.qty_farmed, 2.0,
        "StockSupplement must craft 2 Bars: {bar_supp:?}"
    );
    assert!(
        bar_supp.surplus_gp > 0.0,
        "StockSupplement must receive surplus_gp on zero-paid preserved trials (was always 0 before fix): {bar_supp:?}"
    );
    assert!(
        bar_primary.surplus_gp <= bar_primary.qty_farmed * 100.0 + 1e-6,
        "primary_child must never receive surplus_gp exceeding its own farmed Bars: {bar_primary:?}"
    );
}

/// C3-THIEV-1:
/// `evaluate_thieving_advisory` does NOT recommend a same-slot Food/Potion/Tool downgrade
/// (e.g. +90 Sushi when +100 Pizza is equipped), DOES recommend a strict same-slot upgrade with
/// net delta (+25 not +125), and DOES suggest food when equipped food is 0-stock `Deplete`.
#[test]
fn c3_thiev_1_thieving_advisor_net_slot_deltas_no_downgrades_and_zero_stock_food() {
    let mut catalog = GameCatalog::default();
    catalog.thieving_locations.insert(
        "loc:Market".into(),
        ThievingLocation {
            id: "loc:Market".into(),
            display_name: "Market".into(),
            icon: String::new(),
            available_distractions: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.toolbelt_slots.insert(
        "MelvorBase:ThievingBoots".into(),
        ToolbeltSlot {
            id: "MelvorBase:ThievingBoots".into(),
            display_name: "Thieving Boots".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            fits_type: "MelvorBase:ThievingBoots".into(),
            unlock_requirements: vec![],
        },
    );
    catalog.toolbelt_slots.insert(
        "MelvorBase:ThievingPotion".into(),
        ToolbeltSlot {
            id: "MelvorBase:ThievingPotion".into(),
            display_name: "Thieving Potion".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            fits_type: "MelvorBase:Potion".into(),
            unlock_requirements: vec![],
        },
    );

    // Foods: Sushi (+90), Pizza (+100), SuperPizza (+125)
    for (id, name, stealth_bonus, heal) in [
        ("food:Sushi", "Sushi", 90.0, 50),
        ("food:Pizza", "Pizza", 100.0, 80),
        ("food:SuperPizza", "Super Pizza", 125.0, 100),
    ] {
        let mut it = mk_item(id, name, 10);
        it.capabilities.food = Some(FoodCapability {
            base_healing: heal,
            bonuses: Some(ModifierBundle {
                component: vec![comp_mod(
                    "MelvorBase:ThievingAction",
                    "FlatStealth",
                    stealth_bonus,
                    None,
                )],
                ..Default::default()
            }),
            bonuses_component: None,
        });
        catalog.items.insert(id.into(), it);
    }

    // Potions: WeakPotion (+10), StrongPotion (+30), GrandPotion (+45)
    for (id, name, stealth_bonus) in [
        ("pot:WeakPotion", "Weak Potion", 10.0),
        ("pot:StrongPotion", "Strong Potion", 30.0),
        ("pot:GrandPotion", "Grand Potion", 45.0),
    ] {
        let mut it = mk_item(id, name, 10);
        it.capabilities.toolbelt = Some(ToolbeltCapability {
            fits_in_slot: "MelvorBase:Potion".into(),
            requirements: vec![],
            bonuses: Some(ModifierBundle {
                component: vec![comp_mod(
                    "MelvorBase:ThievingAction",
                    "FlatStealth",
                    stealth_bonus,
                    None,
                )],
                ..Default::default()
            }),
            can_equip_quantity: true,
            consumes_on: vec![],
        });
        catalog.items.insert(id.into(), it);
    }

    // Toolbelt boots: WeakBoots (+15), StrongBoots (+40), GrandBoots (+60)
    for (id, name, stealth_bonus) in [
        ("tool:WeakBoots", "Weak Boots", 15.0),
        ("tool:StrongBoots", "Strong Boots", 40.0),
        ("tool:GrandBoots", "Grand Boots", 60.0),
    ] {
        let mut it = mk_item(id, name, 10);
        it.capabilities.toolbelt = Some(ToolbeltCapability {
            fits_in_slot: "MelvorBase:ThievingBoots".into(),
            requirements: vec![],
            bonuses: Some(ModifierBundle {
                component: vec![comp_mod(
                    "MelvorBase:ThievingAction",
                    "FlatStealth",
                    stealth_bonus,
                    None,
                )],
                ..Default::default()
            }),
            can_equip_quantity: false,
            consumes_on: vec![],
        });
        catalog.items.insert(id.into(), it);
    }

    let recipe = ThievingRecipe {
        id: "th:Merchant".into(),
        display_name: "Merchant".into(),
        icon: String::new(),
        category: "loc:Market".into(),
        recipe_type: Some("MelvorBase:NPC".into()),
        base_experience: 30.0,
        base_interval: 3000.0,
        stages: 1,
        damage: 20,
        perception: 400.0,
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
    };

    // Case A: Active Pizza (+100), StrongPotion (+30), StrongBoots (+40) equipped
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Thieving", 50);
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    for (id, qty) in [
        ("food:Sushi", 50),
        ("food:Pizza", 50),
        ("food:SuperPizza", 50),
        ("pot:WeakPotion", 50),
        ("pot:StrongPotion", 50),
        ("pot:GrandPotion", 50),
    ] {
        profile.owned_pool.set_consumable_quantity(id, qty);
    }
    for id in ["tool:WeakBoots", "tool:StrongBoots", "tool:GrandBoots"] {
        profile.owned_pool.mark_owned(id);
    }

    let mut lo = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "food:Pizza",
            DepletionMode::Deplete,
        )),
        potion: Some(ConsumableSlotConfig::new(
            "pot:StrongPotion",
            DepletionMode::Deplete,
        )),
        ..SkillLoadout::default()
    };
    lo.toolbelt
        .insert("MelvorBase:ThievingBoots".into(), "tool:StrongBoots".into());

    let adv = evaluate_thieving_advisory(&catalog, &profile, &lo, &recipe, 1.0);
    assert!(
        !adv.suggestions.iter().any(|s| s.id == "food:Sushi"),
        "must not recommend +90 Sushi downgrade over equipped +100 Pizza: {:?}",
        adv.suggestions
    );
    assert!(
        !adv.suggestions.iter().any(|s| s.id == "pot:WeakPotion"),
        "must not recommend +10 WeakPotion downgrade over equipped +30 StrongPotion: {:?}",
        adv.suggestions
    );
    assert!(
        !adv.suggestions.iter().any(|s| s.id == "tool:WeakBoots"),
        "must not recommend +15 WeakBoots downgrade over equipped +40 StrongBoots: {:?}",
        adv.suggestions
    );

    let super_pizza = adv
        .suggestions
        .iter()
        .find(|s| s.id == "food:SuperPizza")
        .expect("strict Food upgrade SuperPizza must be suggested");
    assert_eq!(
        super_pizza.flat_stealth, 25.0,
        "SuperPizza flat_stealth must report net delta (+25 not +125)"
    );
    assert_eq!(
        super_pizza.estimated_stealth_gain, 25.0,
        "SuperPizza estimated_stealth_gain must report net delta (+25 not +125)"
    );

    let grand_pot = adv
        .suggestions
        .iter()
        .find(|s| s.id == "pot:GrandPotion")
        .expect("strict Potion upgrade GrandPotion must be suggested");
    assert_eq!(
        grand_pot.estimated_stealth_gain, 15.0,
        "GrandPotion must report net delta (+15 not +45)"
    );

    let grand_boots = adv
        .suggestions
        .iter()
        .find(|s| s.id == "tool:GrandBoots")
        .expect("strict Toolbelt upgrade GrandBoots must be suggested");
    assert_eq!(
        grand_boots.estimated_stealth_gain, 20.0,
        "GrandBoots must report net delta (+20 not +60)"
    );

    // Case B: Equipped food is 0-stock Deplete Pizza -> Sushi (50 stock) MUST be suggested with full +90 gain!
    let mut profile_empty_pizza = profile.clone();
    profile_empty_pizza
        .owned_pool
        .set_consumable_quantity("food:Pizza", 0);
    let adv_empty = evaluate_thieving_advisory(&catalog, &profile_empty_pizza, &lo, &recipe, 1.0);
    let sushi = adv_empty
        .suggestions
        .iter()
        .find(|s| s.id == "food:Sushi")
        .expect("stocked Sushi must be suggested when equipped Pizza is 0-stock Deplete");
    assert_eq!(
        sushi.estimated_stealth_gain, 90.0,
        "Sushi must report full +90 gain when equipped Pizza has 0 stock: {sushi:?}"
    );
}
