use std::collections::BTreeMap;
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout, SkillProgress,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    AgilityCourse, AgilityCoursePath, AgilityObstacle, ArtisanRecipe, AttackStance, ChanceItemQty,
    CombatArea, CombatStatsBlock, CostBundle, CurrencyQty, DamageExperienceGain, DropPool, Enemy,
    EnemyStanceWeight, EquipmentCapability, EquipmentSlot, FarmingPlot, FarmingRecipe,
    FoodCapability, GameCatalog, HuntingAnimal, HuntingAnimalSpecies, HuntingLocation, Item,
    ItemCapabilities, ItemQty, ItemRange, MagicSpell, MasteryGuildCategory, MasteryGuildRank,
    MasteryGuildTask, Quest, QuestStep, QuestStepTask, RanchingAnimal, RanchingEnclosure,
    RanchingLand, ShopProvides, ShopPurchase, Skill, ThievingRecipe, ToolbeltCapability, TypedData,
    WeaponCapability, WeaponType, WeightedItemDrop, WeightedSpeciesRef, WoodcuttingRecipe,
};
use mi2_sim::chain::{ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::combat::CombatTarget;
use mi2_sim::mastery::{MasteryRushRequest, plan_mastery_rush};
use mi2_sim::optimizer::{AutoEquipGoal, AutoEquipTarget, auto_equip_best_owned};
use mi2_sim::quests::{QuestProgressionRequest, plan_quest_progression};
use mi2_sim::runner::{RankingSimOptions, SimJobToken, SimRunner};
use mi2_sim::seeds::{SeedFinderRequest, SeedTargetQty, plan_seed_finder};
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

fn mk_item(id: &str, name: &str, gp: i64) -> Item {
    Item {
        id: id.into(),
        display_name: name.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".into(),
            quantity: gp,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: vec![],
        ignore_completion: false,
    }
}

fn base_combat_catalog() -> GameCatalog {
    let mut c = GameCatalog::default();
    for (id, name, combat) in [
        ("MelvorBase:Combat", "Combat", true),
        ("MelvorBase:Attack", "Attack", true),
        ("MelvorBase:Strength", "Strength", true),
        ("MelvorBase:Defence", "Defence", true),
        ("MelvorBase:Hitpoints", "Hitpoints", true),
        ("MelvorBase:Ranged", "Ranged", true),
        ("MelvorBase:Magic", "Magic", true),
        ("MelvorBase:Woodcutting", "Woodcutting", false),
        ("MelvorBase:Crafting", "Crafting", false),
        ("MelvorBase:Farming", "Farming", false),
        ("MelvorBase:Ranching", "Ranching", false),
        ("MelvorBase:Hunting", "Hunting", false),
        ("MelvorBase:Thieving", "Thieving", false),
        ("MelvorBase:Agility", "Agility", false),
    ] {
        c.skills.insert(id.into(), mk_skill(id, name, combat));
    }
    for (slot_id, fits) in [
        ("MelvorBase:Weapon", "MelvorBase:Weapon"),
        ("MelvorBase:Offhand", "MelvorBase:Offhand"),
        ("MelvorBase:Ammo", "MelvorBase:Ammo"),
        ("MelvorBase:Helmet", "MelvorBase:Helmet"),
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
        "MelvorBase:Sword".into(),
        WeaponType {
            id: "MelvorBase:Sword".into(),
            display_name: "Sword".into(),
            stances: vec!["MelvorBase:Stab".into()],
        },
    );
    c.weapon_types.insert(
        "MelvorBase:Javelin".into(),
        WeaponType {
            id: "MelvorBase:Javelin".into(),
            display_name: "Javelin".into(),
            stances: vec!["MelvorBase:Rapid".into()],
        },
    );
    c.weapon_types.insert(
        "MelvorBase:Bow".into(),
        WeaponType {
            id: "MelvorBase:Bow".into(),
            display_name: "Bow".into(),
            stances: vec!["MelvorBase:Rapid".into()],
        },
    );
    c.weapon_types.insert(
        "MelvorBase:Staff".into(),
        WeaponType {
            id: "MelvorBase:Staff".into(),
            display_name: "Staff".into(),
            stances: vec!["MelvorBase:Spell".into()],
        },
    );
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
    c.attack_stances.insert(
        "MelvorBase:Spell".into(),
        AttackStance {
            id: "MelvorBase:Spell".into(),
            display_name: "Spell".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Magic".into(),
            evasion_stat: "MelvorBase:MagicEvasion".into(),
            accuracy_stat: "MelvorBase:MagicAccuracy".into(),
            experience_gain: vec![DamageExperienceGain {
                skill_id: "MelvorBase:Magic".into(),
                experience_per_damage: 0.4,
            }],
            bonuses: None,
        },
    );
    let mut enemy_stats = CombatStatsBlock::default();
    enemy_stats
        .stats
        .insert("MelvorBase:MaxHitpoints".into(), 50.0);
    enemy_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 3000.0);
    enemy_stats.stats.insert("MelvorBase:MaxHit".into(), 5.0);
    enemy_stats.stats.insert("MelvorBase:MinHit".into(), 1.0);
    enemy_stats
        .stats
        .insert("MelvorBase:AccuracyRating".into(), 10.0);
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
                ("MelvorBase:Hitpoints".into(), 5),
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
                    item_id: "test:GoblinSeed".into(),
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
    c.items.insert(
        "test:GoblinSeed".into(),
        mk_item("test:GoblinSeed", "Goblin Seed", 10),
    );
    c
}

#[test]
fn aud_opt_01_02_04_self_ammo_and_locked_consumables_and_depletion_mode() {
    let mut c = base_combat_catalog();

    // Self-ammo thrown weapon WITHOUT `occupies_slots: ["MelvorBase:Ammo"]` (like MeteoriteJavelin)
    let mut javelin = mk_item("test:MeteoriteJavelin", "Meteorite Javelin", 100);
    let mut jav_stats = CombatStatsBlock::default();
    jav_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 2000.0);
    jav_stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".into(), 80.0);
    jav_stats
        .stats
        .insert("MelvorBase:RangedAttackBonus".into(), 80.0);
    javelin.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: vec!["MelvorBase:Weapon".into()],
        requirements: vec![],
        stats: jav_stats,
        bonuses: None,
        can_equip_quantity: true,
        attacks: vec![],
        ammo_type: Some("MelvorBase:Javelins".into()),
        consumes_on: vec![],
    });
    javelin.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Javelin".into(),
        damage_type: "MelvorBase:Normal".into(),
        elements: vec![],
        required_ammo_type: Some("MelvorBase:Javelins".into()),
    });
    c.items.insert(javelin.id.clone(), javelin);

    // Arrow in Ammo slot with positive RangedStrengthBonus (so stacking it on top of
    // a self-ammo thrown weapon would strictly increase DPS if eviction were broken).
    let mut arrow = mk_item("test:BronzeArrow", "Bronze Arrow", 1);
    let mut arrow_stats = CombatStatsBlock::default();
    arrow_stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".into(), 15.0);
    arrow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ammo".into(),
        occupies_slots: vec!["MelvorBase:Ammo".into()],
        requirements: vec![],
        stats: arrow_stats,
        bonuses: None,
        can_equip_quantity: true,
        attacks: vec![],
        ammo_type: Some("MelvorBase:Arrows".into()),
        consumes_on: vec![],
    });
    c.items.insert(arrow.id.clone(), arrow);

    // Weak 1H sword vs strong 2H sword occupying Offhand
    let mut sword = mk_item("test:IronSword", "Iron Sword", 10);
    let mut sw_stats = CombatStatsBlock::default();
    sw_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 2500.0);
    sw_stats
        .stats
        .insert("MelvorBase:MeleeStrengthBonus".into(), 12.0);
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

    let mut two_hander = mk_item("test:MegaGreatsword", "Mega Greatsword", 500);
    let mut th_stats = CombatStatsBlock::default();
    th_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1800.0);
    th_stats
        .stats
        .insert("MelvorBase:MeleeStrengthBonus".into(), 80.0);
    two_hander.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: vec!["MelvorBase:Weapon".into(), "MelvorBase:Offhand".into()],
        requirements: vec![],
        stats: th_stats,
        bonuses: None,
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    two_hander.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Sword".into(),
        damage_type: "MelvorBase:Normal".into(),
        elements: vec![],
        required_ammo_type: None,
    });
    c.items.insert(two_hander.id.clone(), two_hander);

    // Consumable Offhand item
    let mut lantern = mk_item("test:LitLantern", "Lit Lantern", 5);
    lantern.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Offhand".into(),
        occupies_slots: vec!["MelvorBase:Offhand".into()],
        requirements: vec![],
        stats: CombatStatsBlock::default(),
        bonuses: None,
        can_equip_quantity: true,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:EnemyKilled".into(),
            data: json!({}),
        }],
    });
    c.items.insert(lantern.id.clone(), lantern);

    let mut bread = mk_item("test:Bread", "Bread", 1);
    bread.capabilities.food = Some(FoodCapability {
        base_healing: 50,
        bonuses: None,
        bonuses_component: None,
    });
    c.items.insert(bread.id.clone(), bread);

    // 1. AUD-OPT-01 + AUD-OPT-04: With include_consumables = true, equipping MeteoriteJavelin
    // clears MelvorBase:Ammo and binds loadout.ammo with Deplete (NOT inheriting BronzeArrow's Infinite).
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hitpoints", 20);
    profile.set_skill_level("MelvorBase:Attack", 10);
    profile.set_skill_level("MelvorBase:Strength", 10);
    profile.set_skill_level("MelvorBase:Ranged", 10);
    for id in [
        "test:MeteoriteJavelin",
        "test:BronzeArrow",
        "test:IronSword",
        "test:LitLantern",
        "test:Bread",
    ] {
        profile.owned_pool.owned_items.insert(id.into());
        profile.owned_pool.set_consumable_quantity(id, 500);
    }
    let mut base_lo = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "test:Bread",
            DepletionMode::Infinite,
        )),
        ..Default::default()
    };
    base_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:IronSword".into());
    base_lo
        .equipment
        .insert("MelvorBase:Ammo".into(), "test:BronzeArrow".into());
    base_lo.ammo = Some(ConsumableSlotConfig::new(
        "test:BronzeArrow",
        DepletionMode::Infinite,
    ));
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), base_lo);

    let res = auto_equip_best_owned(
        &c,
        &profile,
        &AutoEquipTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "test:Goblin".into(),
            area_id: "test:Camp".into(),
        }),
        AutoEquipGoal::MaxXpPerHr,
        true,
        None,
    );
    assert_eq!(
        res.recommended_loadout
            .equipment
            .get("MelvorBase:Weapon")
            .map(String::as_str),
        Some("test:MeteoriteJavelin")
    );
    assert!(
        !res.recommended_loadout
            .equipment
            .contains_key("MelvorBase:Ammo"),
        "equipping self-ammo thrown weapon must clear MelvorBase:Ammo"
    );
    let ammo_cfg = res
        .recommended_loadout
        .ammo
        .as_ref()
        .expect("self-ammo weapon must bind loadout.ammo");
    assert_eq!(ammo_cfg.item_id, "test:MeteoriteJavelin");
    assert_eq!(
        ammo_cfg.depletion_mode,
        DepletionMode::Deplete,
        "different item must default to Deplete instead of inheriting Infinite"
    );

    // 2. AUD-OPT-02: With include_consumables = false, a consumable in Offhand is locked, so
    // MegaGreatsword (2H occupying Offhand) must NOT evict LitLantern or leave orphaned extra_consumables.
    let mut p2 = PlayerProfile::default();
    for id in ["test:IronSword", "test:MegaGreatsword", "test:LitLantern"] {
        p2.owned_pool.owned_items.insert(id.into());
        p2.owned_pool.set_consumable_quantity(id, 50);
    }
    let mut lo2 = SkillLoadout::default();
    lo2.equipment
        .insert("MelvorBase:Weapon".into(), "test:IronSword".into());
    lo2.equipment
        .insert("MelvorBase:Offhand".into(), "test:LitLantern".into());
    lo2.extra_consumables.insert(
        "MelvorBase:Offhand".into(),
        ConsumableSlotConfig::new("test:LitLantern", DepletionMode::Deplete),
    );
    p2.skill_loadouts.insert("MelvorBase:Combat".into(), lo2);

    let res2 = auto_equip_best_owned(
        &c,
        &p2,
        &AutoEquipTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "test:Goblin".into(),
            area_id: "test:Camp".into(),
        }),
        AutoEquipGoal::MaxXpPerHr,
        false,
        None,
    );
    assert_eq!(
        res2.recommended_loadout
            .equipment
            .get("MelvorBase:Offhand")
            .map(String::as_str),
        Some("test:LitLantern"),
        "2H weapon must not evict locked consumable Offhand when include_consumables=false"
    );
    assert_eq!(
        res2.recommended_loadout
            .equipment
            .get("MelvorBase:Weapon")
            .map(String::as_str),
        Some("test:IronSword")
    );
}

#[test]
fn aud_opt_03_and_new_seed_01_depleted_runes_rejected() {
    let mut c = base_combat_catalog();
    c.items.insert(
        "test:AirRune".into(),
        mk_item("test:AirRune", "Air Rune", 1),
    );
    let mut staff = mk_item("test:AirStaff", "Air Staff", 50);
    let mut st_stats = CombatStatsBlock::default();
    st_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 2400.0);
    staff.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: vec!["MelvorBase:Weapon".into()],
        requirements: vec![],
        stats: st_stats,
        bonuses: None,
        can_equip_quantity: false,
        attacks: vec![],
        ammo_type: None,
        consumes_on: vec![],
    });
    staff.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Staff".into(),
        damage_type: "MelvorBase:Normal".into(),
        elements: vec!["MelvorBase:Air".into()],
        required_ammo_type: None,
    });
    c.items.insert(staff.id.clone(), staff);

    let mut sp_stats = CombatStatsBlock::default();
    sp_stats
        .stats
        .insert("MelvorBase:MagicBaseMaxHit".into(), 25.0);
    c.magic_spells.insert(
        "test:WindStrike".into(),
        MagicSpell {
            id: "test:WindStrike".into(),
            display_name: "Wind Strike".into(),
            icon: String::new(),
            book: "MelvorBase:Standard".into(),
            element: "MelvorBase:Air".into(),
            stats: sp_stats,
            rune_costs: vec![ItemQty {
                item_id: "test:AirRune".into(),
                quantity: 2,
            }],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );

    // Seed farming recipe so GoblinSeed is a recognized seed
    c.farming_recipes.insert(
        "test:PlantGoblinSeed".into(),
        FarmingRecipe {
            id: "test:PlantGoblinSeed".into(),
            display_name: "Goblin Crop".into(),
            icon: String::new(),
            category: "MelvorBase:Allotment".into(),
            base_experience: 10.0,
            base_interval: 3_600_000.0,
            product: ItemQty {
                item_id: "test:GoblinSeed".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:GoblinSeed".into(),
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
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Profile with Magic staff + WindStrike selected, Deplete mode, 0 Air Runes!
    let mut profile = PlayerProfile::default();
    profile
        .owned_pool
        .owned_items
        .insert("test:AirStaff".into());
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "test:AirStaff".into());
    lo.attack_stance = Some("MelvorBase:Spell".into());
    lo.magic_spell = Some("test:WindStrike".into());
    lo.rune_depletion_mode = DepletionMode::Deplete;
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo);

    // NEW-SEED-01: Seed finder must reject Combat source when runes are depleted.
    let seed_rep = plan_seed_finder(
        &c,
        &SeedFinderRequest {
            profile: profile.clone(),
            targets: vec![SeedTargetQty {
                item_id: "test:GoblinSeed".into(),
                quantity: 5,
            }],
            use_bank_stock: true,
            allow_shop_purchases: false,
            include_locked: false,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(
        seed_rep.steps.is_empty(),
        "depleted Magic loadout must not be treated as a valid Combat seed source"
    );

    // With runes stocked, Combat source becomes valid!
    profile
        .owned_pool
        .set_consumable_quantity("test:AirRune", 100);
    let seed_rep_ok = plan_seed_finder(
        &c,
        &SeedFinderRequest {
            profile,
            targets: vec![SeedTargetQty {
                item_id: "test:GoblinSeed".into(),
                quantity: 5,
            }],
            use_bank_stock: true,
            allow_shop_purchases: false,
            include_locked: false,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(!seed_rep_ok.steps.is_empty());
}

#[test]
fn aud_seed_01_02_thieving_analytical_and_partial_shop_shortfall() {
    let mut c = base_combat_catalog();
    c.items.insert(
        "test:HerbSeed".into(),
        mk_item("test:HerbSeed", "Herb Seed", 5),
    );
    c.items.insert(
        "test:RareSeed".into(),
        mk_item("test:RareSeed", "Rare Seed", 5),
    );
    c.farming_recipes.insert(
        "test:HerbCrop".into(),
        FarmingRecipe {
            id: "test:HerbCrop".into(),
            display_name: "Herb Crop".into(),
            icon: String::new(),
            category: "MelvorBase:Herb".into(),
            base_experience: 10.0,
            base_interval: 3_600_000.0,
            product: ItemQty {
                item_id: "test:HerbSeed".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:HerbSeed".into(),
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
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_recipes.insert(
        "test:RareCrop".into(),
        FarmingRecipe {
            id: "test:RareCrop".into(),
            display_name: "Rare Crop".into(),
            icon: String::new(),
            category: "MelvorBase:Herb".into(),
            base_experience: 10.0,
            base_interval: 3_600_000.0,
            product: ItemQty {
                item_id: "test:RareSeed".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:RareSeed".into(),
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
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Thieving NPC with rare seed drop
    c.thieving_recipes.insert(
        "test:Farmer".into(),
        ThievingRecipe {
            id: "test:Farmer".into(),
            display_name: "Farmer".into(),
            icon: String::new(),
            category: "test:Village".into(),
            recipe_type: None,
            base_experience: 20.0,
            base_interval: 3000.0,
            stages: 1,
            damage: 5,
            perception: 1.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 1.0,
            common_drop_table: vec![WeightedItemDrop {
                item_id: "test:HerbSeed".into(),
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
        },
    );
    // Shop purchase with buy limit 3 for RareSeed (no drop source)
    c.shop_purchases.insert(
        "test:BuyRareSeed".into(),
        ShopPurchase {
            id: "test:BuyRareSeed".into(),
            display_name: "Buy Rare Seed".into(),
            icon: String::new(),
            description: None,
            subcategory: "test:Seeds".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "test:RareSeed".into(),
                    quantity: 1,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 10,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 3,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut profile = PlayerProfile::default();
    profile
        .owned_pool
        .currencies
        .insert("MelvorBase:GoldPieces".into(), 10_000);
    // Equip a 1-charge depleting potion to verify Thieving stays analytical (AUD-SEED-01)
    let mut pot = mk_item("test:MiniPot", "Mini Potion", 1);
    pot.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:PotionSlot".into(),
        requirements: vec![],
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:Action".into(),
            data: json!({}),
        }],
    });
    c.items.insert(pot.id.clone(), pot);
    profile
        .owned_pool
        .set_consumable_quantity("test:MiniPot", 1);
    let th_lo = SkillLoadout {
        potion: Some(ConsumableSlotConfig::new(
            "test:MiniPot",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    profile
        .skill_loadouts
        .insert("MelvorBase:Thieving".into(), th_lo);

    let rep = plan_seed_finder(
        &c,
        &SeedFinderRequest {
            profile,
            targets: vec![
                SeedTargetQty {
                    item_id: "test:HerbSeed".into(),
                    quantity: 10,
                },
                SeedTargetQty {
                    item_id: "test:RareSeed".into(),
                    quantity: 10,
                },
            ],
            use_bank_stock: true,
            allow_shop_purchases: true,
            include_locked: false,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .unwrap();

    let herb = rep
        .seed_summaries
        .iter()
        .find(|s| s.item_id == "test:HerbSeed")
        .unwrap();
    assert!(herb.unobtainable_reason.is_none());
    assert!(herb.best_single_source_rate_per_hr > 0.0);

    // AUD-SEED-02: Partial shop shortfall (3 / 10 obtainable) must set unobtainable_reason!
    let rare = rep
        .seed_summaries
        .iter()
        .find(|s| s.item_id == "test:RareSeed")
        .unwrap();
    assert!(
        rare.unobtainable_reason.is_some(),
        "partial shop shortfall (3 / 10) must set unobtainable_reason, got {rare:?}"
    );
}

#[test]
fn new_ui_03_and_aud_run_03_04_preview_net_gp_and_combat_screen() {
    let mut c = base_combat_catalog();
    c.items
        .insert("test:Log".into(), mk_item("test:Log", "Log", 25));
    c.woodcutting_recipes.insert(
        "test:TreeA".into(),
        WoodcuttingRecipe {
            id: "test:TreeA".into(),
            display_name: "Tree A".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "test:Log".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    // NEW-UI-03: AlternativePreview exposes net_gp_total
    let runner = SimRunner::new(Arc::new(c.clone()), PlayerProfile::default());
    let req = ChainRequest::new(
        PlayerProfile::default(),
        ChainTarget::Item {
            item_id: "test:Log".into(),
        },
    );
    let previews = runner
        .preview_node_alternatives(&req, &["test:Log".into()], &SimJobToken::new())
        .unwrap();
    assert!(!previews.is_empty());
    assert!(
        previews[0].net_gp_total.is_finite(),
        "AlternativePreview.net_gp_total must be populated"
    );

    // AUD-RUN-03: preview_locked=true screens locked combat area without dropping it to 0 KPH
    let mut c2 = base_combat_catalog();
    c2.combat_areas
        .get_mut("test:Camp")
        .unwrap()
        .unlock_requirements
        .push(Requirement {
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Attack".into(),
                level: 50,
            },
            is_or: false,
        });
    c2.acquisition_index = AcquisitionIndex::build(&c2);
    let mut bread = mk_item("test:Bread", "Bread", 1);
    bread.capabilities.food = Some(FoodCapability {
        base_healing: 20,
        bonuses: None,
        bonuses_component: None,
    });
    c2.items.insert(bread.id.clone(), bread);
    let mut p_run = PlayerProfile::default();
    p_run.set_skill_level("MelvorBase:Hitpoints", 20);
    p_run.skill_loadouts.insert(
        "MelvorBase:Combat".into(),
        SkillLoadout {
            food: Some(ConsumableSlotConfig::new(
                "test:Bread",
                DepletionMode::Infinite,
            )),
            ..Default::default()
        },
    );
    let runner2 = SimRunner::new(Arc::new(c2), p_run.clone());
    let rows = runner2
        .rank_skill_methods_with_config(
            &p_run,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                preview_locked: true,
                trials: 4,
                steady_state_hours: 1.0,
                ..RankingSimOptions::default()
            },
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap();
    let goblin_row = rows.iter().find(|r| r.target_id == "test:Goblin").unwrap();
    assert!(
        goblin_row.kills_per_hr.unwrap_or(0.0) > 0.0,
        "preview_locked combat screening must simulate locked target"
    );
}

#[test]
fn aud_mast_01_agility_lethal_oneshot_gated_analytically() {
    let mut c = base_combat_catalog();
    c.agility_obstacles.insert(
        "test:Spikes".into(),
        AgilityObstacle {
            id: "test:Spikes".into(),
            display_name: "Deadly Spikes".into(),
            icon: String::new(),
            base_interval: 1000.0,
            technique: None, // 60% success -> failable!
            difficulty: 10.0,
            damage: 5000.0, // Far exceeds player's 100 HP!
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: vec![],
        },
    );
    c.agility_course_paths.insert(
        "test:Path1".into(),
        AgilityCoursePath {
            id: "test:Path1".into(),
            display_name: "Path 1".into(),
            obstacles: vec!["test:Spikes".into()],
            base_experience: 100.0,
            base_technique_experience: 10.0,
            random_obstacle_products: vec![],
        },
    );
    c.agility_courses.insert(
        "test:Course1".into(),
        AgilityCourse {
            id: "test:Course1".into(),
            display_name: "Deadly Course".into(),
            icon: String::new(),
            location: "test:Loc".into(),
            paths: vec!["test:Path1".into()],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: vec![],
            gives_technique_xp: false,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_categories.insert(
        "test:Cat".into(),
        MasteryGuildCategory {
            id: "test:Cat".into(),
            display_name: "Cat".into(),
            icon: String::new(),
            base_points: 10,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_ranks.insert(
        "test:Rank1".into(),
        MasteryGuildRank {
            id: "test:Rank1".into(),
            skill_id: Some("MelvorBase:Agility".into()),
            display_name: "Rank 1".into(),
            point_percent_required: 0.1,
        },
    );
    c.mastery_guild_tasks.insert(
        "test:Task1".into(),
        MasteryGuildTask {
            id: "test:Task1".into(),
            skill_id: Some("MelvorBase:Agility".into()),
            category: "test:Cat".into(),
            custom_description: Some("Complete Deadly Course".into()),
            goal: Some(json!({
                "Type": "MelvorBase:AgilityCompleteCourse",
                "Data": { "Course": "test:Course1", "MaxProgress": 5 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    let mut food = mk_item("test:Bread", "Bread", 1);
    food.capabilities.food = Some(FoodCapability {
        base_healing: 20,
        bonuses: None,
        bonuses_component: None,
    });
    c.items.insert(food.id.clone(), food);

    let mut profile = PlayerProfile::default();
    profile
        .owned_pool
        .set_consumable_quantity("test:Bread", 100);
    let ag_lo = SkillLoadout {
        food: Some(ConsumableSlotConfig::new(
            "test:Bread",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    profile
        .skill_loadouts
        .insert("MelvorBase:Agility".into(), ag_lo);

    let rep = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile,
            skill_id: "MelvorBase:Agility".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: false,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    // Course deals 5000 damage > Auto-Eat safe max hit, so it must NOT be selected as a safe step.
    assert!(
        rep.recommended_steps.is_empty(),
        "one-shot lethal Agility course must be gated unsafe in Mastery Rush"
    );
}

#[test]
fn aud_quest_01_02_03_04_quest_cache_species_ranching_farming_and_dedup() {
    let mut c = base_combat_catalog();
    c.items
        .insert("test:Log".into(), mk_item("test:Log", "Log", 2));
    c.items.insert(
        "test:StepItem".into(),
        mk_item("test:StepItem", "Step Item", 2),
    );
    c.items
        .insert("test:Arrow".into(), mk_item("test:Arrow", "Arrow", 1));
    c.items
        .insert("test:Crop".into(), mk_item("test:Crop", "Crop", 5));

    // Gathering source (Woodcutting) — AUD-QUEST-01(a)
    c.woodcutting_recipes.insert(
        "test:Pine".into(),
        WoodcuttingRecipe {
            id: "test:Pine".into(),
            display_name: "Pine".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            product: ItemQty {
                item_id: "test:Log".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Step-gated Artisan recipe — AUD-QUEST-01(a)+(b)
    c.artisan_recipes.insert(
        "test:StepCraft".into(),
        ArtisanRecipe {
            id: "test:StepCraft".into(),
            skill_id: "MelvorBase:Crafting".into(),
            display_name: "Step Craft".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "test:StepItem".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![Requirement {
                kind: RequirementKind::QuestStepActive {
                    quest_id: "test:Q1".into(),
                    step: 0,
                    task: None,
                    goal_id_incomplete: None,
                },
                is_or: false,
            }],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );

    // Multi-output Artisan recipe for UseOutputQuantity + cost_items dedup (AUD-QUEST-04)
    c.artisan_recipes.insert(
        "test:CraftArrows".into(),
        ArtisanRecipe {
            id: "test:CraftArrows".into(),
            skill_id: "MelvorBase:Crafting".into(),
            display_name: "Craft Arrows".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "test:Arrow".into(),
                quantity: 10,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );

    // Farming plots & recipe (3 plots, 1h growth, 5 yield/plot) for AUD-QUEST-03 & AUD-QUEST-04
    for i in 1..=3 {
        c.farming_plots.insert(
            format!("test:Plot{i}"),
            FarmingPlot {
                id: format!("test:Plot{i}"),
                display_name: format!("Plot {i}"),
                category: "MelvorBase:Allotment".into(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    c.farming_recipes.insert(
        "test:CropRecipe".into(),
        FarmingRecipe {
            id: "test:CropRecipe".into(),
            display_name: "Crop".into(),
            icon: String::new(),
            category: "MelvorBase:Allotment".into(),
            base_experience: 100.0,
            base_interval: 3_600_000.0,
            product: ItemQty {
                item_id: "test:Crop".into(),
                quantity: 5,
            },
            ingredients: CostBundle::default(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![],
            free_auto_watering_requirements: vec![],
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Hunting animal + rare species for AUD-QUEST-02
    c.hunting_locations.insert(
        "test:Forest".into(),
        HuntingLocation {
            id: "test:Forest".into(),
            display_name: "Forest".into(),
            icon: String::new(),
            base_survey_interval: 1000.0,
            base_surveying_experience: 1.0,
            base_insights_chance: 0.0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.hunting_animal_species.insert(
        "test:GoldenFox".into(),
        HuntingAnimalSpecies {
            id: "test:GoldenFox".into(),
            display_name: "Golden Fox".into(),
            icon: String::new(),
            extra_products: vec![],
            requirements: vec![],
        },
    );
    c.hunting_animal_species.insert(
        "test:SilverFox".into(),
        HuntingAnimalSpecies {
            id: "test:SilverFox".into(),
            display_name: "Silver Fox".into(),
            icon: String::new(),
            extra_products: vec![],
            requirements: vec![],
        },
    );
    c.hunting_animals.insert(
        "test:Fox".into(),
        HuntingAnimal {
            id: "test:Fox".into(),
            display_name: "Fox".into(),
            icon: String::new(),
            location: "test:Forest".into(),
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
            base_trap_success_chance: 1.0,
            products: vec![],
            surveying_products: vec![],
            rare_species: vec![
                WeightedSpeciesRef {
                    species_id: "test:GoldenFox".into(),
                    weight: 1.0,
                },
                WeightedSpeciesRef {
                    species_id: "test:SilverFox".into(),
                    weight: 3.0,
                },
            ],
            base_rare_species_chance: 0.1,
            enable_trapless: true,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Ranching upgrade chain T1(2) -> T2(4) -> T3(6) for AUD-QUEST-03
    c.ranching_lands.insert(
        "test:Land1".into(),
        RanchingLand {
            id: "test:Land1".into(),
            display_name: "Land 1".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    for (id, limit, next) in [
        ("test:PenT1", 2, Some("test:PenT2")),
        ("test:PenT2", 4, Some("test:PenT3")),
        ("test:PenT3", 6, None),
    ] {
        c.ranching_enclosures.insert(
            id.into(),
            RanchingEnclosure {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                category: None,
                animals: vec!["test:Sheep".into()],
                animal_limit: limit,
                costs: CostBundle::default(),
                upgrades_to: next.map(Into::into),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    c.ranching_animals.insert(
        "test:Sheep".into(),
        RanchingAnimal {
            id: "test:Sheep".into(),
            display_name: "Sheep".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 100.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 3_600_000.0,
            lifespan_interval: 86_400_000.0,
            product_interval: 3_600_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "test:Log".into(),
                quantity: 1,
            }],
            eats: vec![],
            treats: vec![],
            requires_pets: false,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Quest 1: exercises AUD-QUEST-01 (Woodcutting + Combat drop + QuestStepActive recipe),
    // AUD-QUEST-02 (Hunting rare species), AUD-QUEST-04 (FarmingPlantRecipe + UseOutputQuantity + dedup)
    c.quests.insert(
        "test:Q1".into(),
        Quest {
            id: "test:Q1".into(),
            display_name: "Audit Quest 1".into(),
            description: None,
            category: None,
            step_count: 1,
            ignore_completion: false,
            steps: vec![QuestStep {
                id: "s0".into(),
                description: None,
                tasks: vec![QuestStepTask {
                    cost_items: vec![
                        ItemQty {
                            item_id: "test:Log".into(),
                            quantity: 5,
                        },
                        ItemQty {
                            item_id: "test:StepItem".into(),
                            quantity: 2,
                        },
                        ItemQty {
                            item_id: "test:GoblinSeed".into(),
                            quantity: 2,
                        },
                        // Covered completely by CraftArrows UseOutputQuantity=true MaxProgress=20
                        ItemQty {
                            item_id: "test:Arrow".into(),
                            quantity: 20,
                        },
                    ],
                    goals: vec![
                        json!({
                            "Type": "MelvorBase:ArtisanCreateRecipe",
                            "Data": { "Recipe": "test:CraftArrows", "MaxProgress": 20, "UseOutputQuantity": true }
                        }),
                        json!({
                            "Type": "MelvorBase:FarmingPlantRecipe",
                            "Data": { "Recipe": "test:CropRecipe", "MaxProgress": 2 }
                        }),
                        json!({
                            "Type": "MelvorBase:HuntingTrapAnimal",
                            "Data": { "Animal": "test:Fox", "Species": "test:GoldenFox", "MaxProgress": 1 }
                        }),
                    ],
                    ..Default::default()
                }],
                ..Default::default()
            }],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            rewards: Default::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Quest 2: requires Ranching Lv 2 to test AUD-QUEST-03 capacity (must use 6, NOT 2+4+6=12!)
    c.quests.insert(
        "test:Q2".into(),
        Quest {
            id: "test:Q2".into(),
            display_name: "Ranch Quest".into(),
            description: None,
            category: None,
            step_count: 1,
            ignore_completion: false,
            steps: vec![QuestStep {
                id: "s0".into(),
                tasks: vec![QuestStepTask::default()],
                ..Default::default()
            }],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            rewards: Default::default(),
            requirements: vec![Requirement {
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Ranching".into(),
                    level: 2,
                },
                is_or: false,
            }],
            display_requirements: vec![],
        },
    );

    let mut profile = PlayerProfile::default();
    profile.skills.insert(
        "MelvorBase:Hunting".into(),
        SkillProgress { level: 1, xp: 0.0 },
    );
    let h_lo = SkillLoadout {
        trapless_enabled: true,
        ..Default::default()
    };
    profile
        .skill_loadouts
        .insert("MelvorBase:Hunting".into(), h_lo);

    let report = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile,
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .unwrap();

    let q1 = report
        .quests
        .iter()
        .find(|q| q.quest_id == "test:Q1")
        .unwrap();
    assert!(
        q1.ready_to_start,
        "Q1 must be ready_to_start once Woodcutting/Combat/StepCraft/FarmingPlant/RareSpecies are all priced: {q1:?}"
    );
    let objs = &q1.steps[0].objectives;
    // Deduplicated Arrow turn-in must have 0.0h ETA and NOT be marked ETA unavailable
    let arrow_provide = objs
        .iter()
        .find(|o| o.title.contains("Arrow") && o.kind == "Provide")
        .unwrap();
    assert_eq!(arrow_provide.estimated_hours, 0.0);
    assert!(!arrow_provide.detail.contains("ETA unavailable"));
    // CraftArrows with UseOutputQuantity=true produces 10 arrows/s -> 20 arrows takes 2s = 2/3600 h (NOT 20s!)
    let arrow_craft = objs
        .iter()
        .find(|o| o.title.contains("Craft Arrows"))
        .unwrap();
    assert!(
        (arrow_craft.estimated_hours - 2.0 / 3600.0).abs() < 1e-4,
        "UseOutputQuantity=true should take ~2s for 20 arrows at 10/craft, got {}",
        arrow_craft.estimated_hours
    );
    // FarmingPlantRecipe with qty=2 <= 3 plots must have 0.0h ETA and NOT be marked ETA unavailable
    let farm_plant = objs.iter().find(|o| o.kind == "Farming").unwrap();
    assert_eq!(farm_plant.estimated_hours, 0.0);
    assert!(!farm_plant.detail.contains("ETA unavailable"));
    // HuntingTrapAnimal with Species=GoldenFox (chance 0.1 * weight 1/(1+3) = 0.025 -> 40x single-catch ETA!)
    let hunt_obj = objs.iter().find(|o| o.kind == "Hunting").unwrap();
    assert!(hunt_obj.title.contains("Golden Fox"));
    assert!(hunt_obj.detail.contains("Rare species"));
    assert!(
        hunt_obj.estimated_hours > 40.0 * (2.0 / 3600.0) - 1e-4,
        "rare species ETA must divide by rare_species_chance * weight_share (0.025), got {}",
        hunt_obj.estimated_hours
    );

    // AUD-QUEST-03: Ranching XP/hr must use max tier 6 on Land1 -> 600 XP/hr, NOT (2+4+6)*100=1200!
    let q2 = report
        .quests
        .iter()
        .find(|q| q.quest_id == "test:Q2")
        .unwrap();
    let ranch_req = q2
        .skill_requirements
        .iter()
        .find(|r| r.skill_id == "MelvorBase:Ranching")
        .unwrap();
    assert!(
        (ranch_req.best_method_xp_per_hr - 600.0).abs() < 1e-6,
        "Ranching XP/hr must sum only best unlocked tier per land/chain (600), got {}",
        ranch_req.best_method_xp_per_hr
    );
}

#[test]
fn aud_r1_shard_b_thrown_ammo_symmetry_and_enemy_override_baseline_badge() {
    // Part A: equip_item_safely + auto_equip_best_owned never stack MeteoriteJavelin + BronzeArrow.
    let mut c = base_combat_catalog();
    let mut javelin = mk_item("test:Javelin", "Javelin", 100);
    let mut jav_stats = CombatStatsBlock::default();
    jav_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 2000.0);
    jav_stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".into(), 80.0);
    jav_stats
        .stats
        .insert("MelvorBase:RangedAttackBonus".into(), 80.0);
    javelin.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: vec!["MelvorBase:Weapon".into()],
        requirements: vec![],
        stats: jav_stats,
        bonuses: None,
        can_equip_quantity: true,
        attacks: vec![],
        ammo_type: Some("MelvorBase:Javelins".into()),
        consumes_on: vec![],
    });
    javelin.capabilities.weapon = Some(WeaponCapability {
        weapon_type: "MelvorBase:Javelin".into(),
        damage_type: "MelvorBase:Normal".into(),
        elements: vec![],
        required_ammo_type: Some("MelvorBase:Javelins".into()),
    });
    c.items.insert(javelin.id.clone(), javelin);

    let mut arrow = mk_item("test:StrongArrow", "Strong Arrow", 5);
    let mut arrow_stats = CombatStatsBlock::default();
    arrow_stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".into(), 25.0);
    arrow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Ammo".into(),
        occupies_slots: vec!["MelvorBase:Ammo".into()],
        requirements: vec![],
        stats: arrow_stats,
        bonuses: None,
        can_equip_quantity: true,
        attacks: vec![],
        ammo_type: Some("MelvorBase:Arrows".into()),
        consumes_on: vec![],
    });
    c.items.insert(arrow.id.clone(), arrow);

    let mut bow = mk_item("test:Bow", "Bow", 50);
    let mut bow_stats = CombatStatsBlock::default();
    bow_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 2200.0);
    bow_stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".into(), 10.0);
    bow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: vec!["MelvorBase:Weapon".into()],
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

    let mut sword = mk_item("test:StrongSword", "Strong Sword", 50);
    let mut sw_stats = CombatStatsBlock::default();
    sw_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1800.0);
    sw_stats
        .stats
        .insert("MelvorBase:MeleeStrengthBonus".into(), 120.0);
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

    let mut bread = mk_item("test:Bread", "Bread", 5);
    bread.capabilities.food = Some(FoodCapability {
        base_healing: 50,
        bonuses: None,
        bonuses_component: None,
    });
    c.items.insert(bread.id.clone(), bread);

    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p = PlayerProfile::default();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Ranged",
        "MelvorBase:Hitpoints",
    ] {
        p.set_skill_level(s, 30);
    }
    p.owned_pool.mark_owned("test:Javelin");
    p.owned_pool.set_consumable_quantity("test:Javelin", 500);
    p.owned_pool.mark_owned("test:StrongArrow");
    p.owned_pool
        .set_consumable_quantity("test:StrongArrow", 500);
    p.owned_pool.mark_owned("test:Bow");
    p.owned_pool.set_consumable_quantity("test:Bread", 500);
    let mut start_lo = SkillLoadout::default();
    start_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Javelin".into());
    start_lo.ammo = Some(ConsumableSlotConfig::new(
        "test:Javelin",
        DepletionMode::Infinite,
    ));
    start_lo.food = Some(ConsumableSlotConfig::new(
        "test:Bread",
        DepletionMode::Infinite,
    ));
    p.skill_loadouts
        .insert("MelvorBase:Combat".into(), start_lo);

    let res = auto_equip_best_owned(
        &c,
        &p,
        &AutoEquipTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "test:Goblin".into(),
            area_id: "test:Camp".into(),
        }),
        AutoEquipGoal::MaxXpPerHr,
        true,
        None,
    );
    assert_eq!(
        res.recommended_loadout.equipment.get("MelvorBase:Weapon"),
        Some(&"test:Javelin".to_string()),
        "Part A must keep Javelin equipped (non-vacuous): {:?}",
        res.recommended_loadout.equipment
    );
    assert!(
        !res.recommended_loadout
            .equipment
            .contains_key("MelvorBase:Ammo"),
        "auto_equip must never stack a self-ammo thrown weapon with MelvorBase:Ammo: {:?}",
        res.recommended_loadout.equipment
    );

    // Part B: Worse enemy_loadouts override must emit badge + recommended_loadout when generic
    // MelvorBase:Combat baseline (presets[0]) beats it in Stage-1 combat screening.
    p.owned_pool.mark_owned("test:StrongSword");
    let mut bad_ov = SkillLoadout::default();
    bad_ov
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:Bow".into());
    // Missing arrows -> cannot attack / worse than generic StrongSword Combat loadout!
    let mut good_combat = SkillLoadout::default();
    good_combat
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:StrongSword".into());
    good_combat.attack_stance = Some("MelvorBase:Stab".into());
    good_combat.food = Some(ConsumableSlotConfig::new(
        "test:Bread",
        DepletionMode::Infinite,
    ));
    p.skill_loadouts
        .insert("MelvorBase:Combat".into(), good_combat.clone());
    p.slayer_preferences
        .enemy_loadouts
        .insert("test:Goblin".into(), bad_ov.clone());

    let c_arc = Arc::new(c);
    let runner = SimRunner::new(Arc::clone(&c_arc), p.clone());
    let stage1_rows = std::sync::Mutex::new(Vec::new());
    let rows = runner
        .rank_skill_methods_with_config(
            &p,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                optimize_owned_gear: true,
                ..Default::default()
            },
            &SimJobToken::new(),
            |batch| {
                let mut g = stage1_rows.lock().unwrap();
                if g.is_empty() {
                    *g = batch;
                }
            },
        )
        .unwrap();
    let s1 = stage1_rows.into_inner().unwrap();
    let gob_s1 = s1.iter().find(|r| r.target_id == "test:Goblin").unwrap();
    assert!(
        gob_s1
            .auto_selected_badge
            .as_deref()
            .is_some_and(|b| b.starts_with("Melee · Best Owned (")),
        "Stage-1 screen_combat_candidate: when enemy_loadouts override loses to generic Combat baseline, badge must be Melee · Best Owned: s1={gob_s1:?}"
    );
    assert!(
        gob_s1.recommended_loadout.is_some(),
        "Stage-1 screen_combat_candidate: recommended_loadout must be Some"
    );
    let gob = rows.iter().find(|r| r.target_id == "test:Goblin").unwrap();
    assert!(
        gob.auto_selected_badge.is_some(),
        "Stage-2 refined row: when enemy_loadouts override loses to generic Combat baseline, badge must be Some: s1_badge={:?}, final_row={gob:?}",
        gob_s1.auto_selected_badge
    );
    assert!(
        gob.recommended_loadout.is_some(),
        "Stage-2 refined row: recommended_loadout must be Some"
    );

    // Part C: Single-preset profile (presets.len() == 1, only StrongSword + Bread owned) with
    // optimize_owned_gear=true must STILL screen the generic Combat baseline against enemy_loadouts.
    let mut p_single = PlayerProfile::default();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Ranged",
        "MelvorBase:Hitpoints",
    ] {
        p_single.set_skill_level(s, 30);
    }
    p_single.owned_pool.mark_owned("test:StrongSword");
    p_single
        .owned_pool
        .set_consumable_quantity("test:Bread", 500);
    p_single
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), good_combat);
    p_single
        .slayer_preferences
        .enemy_loadouts
        .insert("test:Goblin".into(), bad_ov);

    let runner_single = SimRunner::new(c_arc, p_single.clone());
    let s1_single = std::sync::Mutex::new(Vec::new());
    let rows_single = runner_single
        .rank_skill_methods_with_config(
            &p_single,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                optimize_owned_gear: true,
                ..Default::default()
            },
            &SimJobToken::new(),
            |batch| {
                let mut g = s1_single.lock().unwrap();
                if g.is_empty() {
                    *g = batch;
                }
            },
        )
        .unwrap();
    let s1_s = s1_single.into_inner().unwrap();
    let gob_s1_s = s1_s.iter().find(|r| r.target_id == "test:Goblin").unwrap();
    assert!(
        gob_s1_s
            .auto_selected_badge
            .as_deref()
            .is_some_and(|b| b.starts_with("Melee · Best Owned (")),
        "Part C Stage-1 (presets.len() == 1): badge must be Melee · Best Owned: s1={gob_s1_s:?}"
    );
    assert!(
        gob_s1_s.recommended_loadout.is_some(),
        "Part C Stage-1: recommended_loadout must be Some"
    );
    let gob_s = rows_single
        .iter()
        .find(|r| r.target_id == "test:Goblin")
        .unwrap();
    assert!(
        gob_s.auto_selected_badge.is_some(),
        "Part C Stage-2 (presets.len() == 1): badge must be Some: final_row={gob_s:?}"
    );
    assert!(
        gob_s.recommended_loadout.is_some(),
        "Part C Stage-2: recommended_loadout must be Some"
    );
}

#[test]
fn aud_r3_dungeon_screen_checks_later_waves_for_lethality_when_wave1_zero_dps() {
    let mut c = base_combat_catalog();
    let mut boss = c.enemies["test:Goblin"].clone();
    boss.id = "test:Boss".into();
    boss.display_name = "Lethal Boss".into();
    boss.levels.insert("MelvorBase:Strength".into(), 99);
    boss.stats
        .stats
        .insert("MelvorBase:MeleeStrengthBonus".into(), 5000.0);
    c.enemies.insert(boss.id.clone(), boss);

    c.dungeons.insert(
        "test:LethalBossDungeon".into(),
        mi2_data::Dungeon {
            id: "test:LethalBossDungeon".into(),
            display_name: "Lethal Boss Dungeon".into(),
            icon: String::new(),
            category: "test:Cat".into(),
            difficulty: None,
            darkness: 0,
            waves: vec![
                mi2_data::DungeonWave {
                    enemies: vec![mi2_data::DungeonWaveEnemy {
                        enemy_id: "test:Goblin".into(),
                        weight: 1.0,
                    }],
                    count: 1,
                },
                mi2_data::DungeonWave {
                    enemies: vec![mi2_data::DungeonWaveEnemy {
                        enemy_id: "test:Boss".into(),
                        weight: 1.0,
                    }],
                    count: 1,
                },
            ],
            rewards: DropPool::default(),
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut bow = mk_item("test:Bow", "Bow", 50);
    let mut bow_stats = CombatStatsBlock::default();
    bow_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 2200.0);
    bow_stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".into(), 10.0);
    bow.capabilities.equipment = Some(EquipmentCapability {
        equipment_type: "MelvorBase:Weapon".into(),
        occupies_slots: vec!["MelvorBase:Weapon".into()],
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

    let mut sword = mk_item("test:IronSword", "Iron Sword", 50);
    let mut sw_stats = CombatStatsBlock::default();
    sw_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 2000.0);
    sw_stats
        .stats
        .insert("MelvorBase:MeleeStrengthBonus".into(), 20.0);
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

    let mut bread = mk_item("test:Bread", "Bread", 5);
    bread.capabilities.food = Some(FoodCapability {
        base_healing: 50,
        bonuses: None,
        bonuses_component: None,
    });
    c.items.insert(bread.id.clone(), bread);
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p = PlayerProfile::default();
    for s in [
        "MelvorBase:Attack",
        "MelvorBase:Strength",
        "MelvorBase:Defence",
        "MelvorBase:Ranged",
        "MelvorBase:Hitpoints",
    ] {
        p.set_skill_level(s, 30);
    }
    p.owned_pool.mark_owned("test:Bow");
    p.owned_pool.mark_owned("test:IronSword");
    p.owned_pool.set_consumable_quantity("test:Bread", 500);
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "test:Bow".into());
    lo.food = Some(ConsumableSlotConfig::new(
        "test:Bread",
        DepletionMode::Infinite,
    ));
    p.skill_loadouts.insert("MelvorBase:Combat".into(), lo);

    let runner = SimRunner::new(Arc::new(c), p.clone());
    for optimize_owned_gear in [false, true] {
        let rows = runner
            .rank_skill_methods_with_config(
                &p,
                Some("MelvorBase:Combat"),
                ObjectiveMetric::EffectiveTargetXpPerHr,
                RankingSimOptions {
                    optimize_owned_gear,
                    ..Default::default()
                },
                &SimJobToken::new(),
                |_| {},
            )
            .unwrap();
        let d_row = rows
            .iter()
            .find(|r| r.target_id == "test:LethalBossDungeon")
            .expect("dungeon row present");
        assert!(
            d_row.lethal_oneshot_warning,
            "optimize_owned_gear={optimize_owned_gear}: Wave 1 zero-DPS must not suppress Wave 2 lethal warning: {d_row:?}"
        );
        assert_eq!(d_row.death_probability, 1.0);
        assert!(d_row.blocked_reason.is_some());
    }
}
