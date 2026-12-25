#![allow(clippy::field_reassign_with_default)]

//! Wave 2B coverage tests targeting `runner.rs`, `mastery.rs`, `optimizer.rs`,
//! `quests.rs`, `seeds.rs`, `thieving_advisor.rs`, and their submodules.
//!
//! Uses deterministic synthetic catalogs and synthetic profiles only (plus
//! read-only real-catalog checks with synthetic profiles where appropriate —
//! never personal `.sav` files).

#[path = "support/cov_fixtures.rs"]
mod cov_fixtures;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

use cov_fixtures::{
    GP, add_combat_foundation, add_rank, combat_area, comp_mod, currency, dungeon, easy_cat, enemy,
    equip_item, item, req_level, set_all_levels, shop_unlock, simple_agility_course, skill,
    slayer_master,
};
use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, MasteryTaskProgress, PlayerProfile,
    RanchingEnclosureAssignment, SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, AstrologyBonusesEvent, AstrologyConstellation, AstrologyItemEvent,
    AstrologyNode, Attack, AttackChance, ChanceItemQty, CombatStatsBlock, CookingRecipe,
    CostBundle, CurrencyQty, CurrencyRange, DropPool, Dungeon, DungeonWave, DungeonWaveEnemy,
    EquipmentCapability, EquipmentSlot, FarmingCategory, FarmingPlot, FarmingRecipe,
    FiremakingRecipe, FishingLocation, FishingRecipe, FoodCapability, GameCatalog, GlobalModifier,
    GrainMillRecipe, HerbloreRecipe, HuntingAnimal, HuntingAnimalSpecies, HuntingTrapCapability,
    ItemCapabilities, ItemQty, ItemRange, MagicSpell, MasteryGuildBonus, MasteryGuildBonusRewards,
    MasteryGuildTask, MiningRecipe, ModifierBundle, OpenableCapability, Pet, PetXpTrigger, Prayer,
    PrayerSlot, Quest, QuestRewards, QuestStep, QuestStepTask, QuestVisualRequirements,
    RanchingAnimal, RanchingEnclosure, RanchingLand, RanchingTreat, ThievingHeistBonus,
    ThievingLocation, ThievingRecipe, ToolbeltCapability, ToolbeltSlot, TypedData,
    WeaponCapability, WeightedItemDrop, WeightedSpeciesRef, WoodcuttingRecipe,
};
use mi2_sim::chain::{CalcMode, ChainNodeOverride, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::combat::CombatTarget;
use mi2_sim::mastery::{MasteryRushRequest, MasteryTaskStatus, plan_mastery_rush};
use mi2_sim::optimizer::{AutoEquipGoal, AutoEquipTarget, auto_equip_best_owned};
use mi2_sim::passive::PassiveTarget;
use mi2_sim::quests::{QuestProgressionRequest, QuestStatus, plan_quest_progression};
use mi2_sim::runner::{
    CombatLabRequest, RankingSimOptions, SimError, SimJobToken, SimRunner, UpgradeRoiRequest,
};
use mi2_sim::seeds::{SeedFinderRequest, SeedTargetQty, list_farming_seeds, plan_seed_finder};
use mi2_sim::skills::{ProgressionMode, SkillActionTarget};
use mi2_sim::thieving_advisor::evaluate_thieving_advisory;
use serde_json::json;

const PRAYER_PTS: &str = "MelvorBase:PrayerPoints";
const DISABLED_DISTILLERY_CATEGORY: &str = "MelvorBase:Distillery";

fn finalize_catalog(mut catalog: GameCatalog) -> GameCatalog {
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    catalog
}

fn fixed_drop(item_id: &str, qty: i64) -> ItemRange {
    ItemRange {
        item_id: item_id.into(),
        min_quantity: qty,
        max_quantity: qty,
    }
}

fn set_typed_combat_slots(c: &mut GameCatalog) {
    for (slot_id, fits) in [
        ("MelvorBase:Weapon", "MelvorBase:Weapon"),
        ("MelvorBase:Offhand", "MelvorBase:Offhand"),
        ("MelvorBase:Ammo", "MelvorBase:Ammo"),
        ("MelvorBase:Head", "MelvorBase:Head"),
    ] {
        if let Some(s) = c.equipment_slots.get_mut(slot_id) {
            s.fits_type = fits.into();
        }
    }
}

fn weapon_item(
    id: &str,
    sell: i64,
    weapon_type: &str,
    occupies_slots: Vec<&str>,
    stats: BTreeMap<String, f64>,
    required_ammo_type: Option<&str>,
    bonuses: Option<ModifierBundle>,
) -> mi2_data::Item {
    let mut cs = CombatStatsBlock::default();
    cs.stats = stats;
    item(
        id,
        sell,
        ItemCapabilities {
            equipment: Some(EquipmentCapability {
                equipment_type: "MelvorBase:Weapon".into(),
                occupies_slots: occupies_slots.into_iter().map(Into::into).collect(),
                requirements: vec![],
                stats: cs,
                bonuses,
                can_equip_quantity: false,
                attacks: vec![],
                ammo_type: None,
                consumes_on: vec![],
            }),
            weapon: Some(WeaponCapability {
                weapon_type: weapon_type.into(),
                damage_type: "MelvorBase:Normal".into(),
                elements: vec![],
                required_ammo_type: required_ammo_type.map(Into::into),
            }),
            ..Default::default()
        },
    )
}

fn armor_item(
    id: &str,
    sell: i64,
    slot: &str,
    stats: BTreeMap<String, f64>,
    bonuses: Option<ModifierBundle>,
) -> mi2_data::Item {
    let mut cs = CombatStatsBlock::default();
    cs.stats = stats;
    item(
        id,
        sell,
        ItemCapabilities {
            equipment: Some(EquipmentCapability {
                equipment_type: slot.into(),
                occupies_slots: vec![slot.into()],
                requirements: vec![],
                stats: cs,
                bonuses,
                can_equip_quantity: false,
                attacks: vec![],
                ammo_type: None,
                consumes_on: vec![],
            }),
            ..Default::default()
        },
    )
}

fn food_item(id: &str, sell: i64, heal: i64, bonuses: Option<ModifierBundle>) -> mi2_data::Item {
    item(
        id,
        sell,
        ItemCapabilities {
            food: Some(FoodCapability {
                base_healing: heal,
                bonuses,
                bonuses_component: None,
            }),
            ..Default::default()
        },
    )
}

fn ammo_item(id: &str, sell: i64, ammo_type: &str, ranged_str: f64) -> mi2_data::Item {
    let mut cs = CombatStatsBlock::default();
    cs.stats
        .insert("MelvorBase:RangedStrengthBonus".into(), ranged_str);
    item(
        id,
        sell,
        ItemCapabilities {
            equipment: Some(EquipmentCapability {
                equipment_type: "MelvorBase:Ammo".into(),
                occupies_slots: vec!["MelvorBase:Ammo".into()],
                requirements: vec![],
                stats: cs,
                bonuses: None,
                can_equip_quantity: true,
                attacks: vec![],
                ammo_type: Some(ammo_type.into()),
                consumes_on: vec![],
            }),
            ..Default::default()
        },
    )
}

fn add_autoeat_tier(c: &mut GameCatalog, profile: &mut PlayerProfile, thresh: f64, limit: f64) {
    let mut sp = shop_unlock("MelvorBase:AutoEat1", 100);
    sp.provides.bonuses = Some(ModifierBundle {
        component: vec![
            comp_mod("MelvorBase:CombatFood", "FlatAutoEatThreshold", thresh),
            comp_mod("MelvorBase:CombatFood", "FlatAutoEatLimit", limit),
            comp_mod("MelvorBase:CombatFood", "FlatAutoEatEfficiency", 1.0),
        ],
        ..Default::default()
    });
    c.shop_purchases.insert(sp.id.clone(), sp);
    profile
        .shop_purchases
        .insert("MelvorBase:AutoEat1".into(), 1);
}

fn farming_category(id: &str, name: &str) -> FarmingCategory {
    FarmingCategory {
        id: id.into(),
        display_name: name.into(),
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
    }
}

fn farming_recipe(
    id: &str,
    cat: &str,
    seed_id: Option<&str>,
    crop_id: &str,
    crop_qty: i64,
    reqs: Vec<Requirement>,
) -> FarmingRecipe {
    FarmingRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: "farm.png".into(),
        category: cat.into(),
        base_experience: 20.0,
        base_interval: 600_000.0,
        product: ItemQty {
            item_id: crop_id.into(),
            quantity: crop_qty,
        },
        ingredients: CostBundle {
            items: seed_id
                .map(|s| ItemQty {
                    item_id: s.into(),
                    quantity: 1,
                })
                .into_iter()
                .collect(),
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
        requirements: reqs,
        display_requirements: vec![],
    }
}

fn add_ranching_land_and_pen(
    c: &mut GameCatalog,
    profile: &mut PlayerProfile,
    land_id: &str,
    pen_id: &str,
    animals: Vec<&str>,
    limit: u32,
) {
    c.ranching_lands.insert(
        land_id.into(),
        RanchingLand {
            id: land_id.into(),
            display_name: land_id.into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_enclosures.insert(
        pen_id.into(),
        RanchingEnclosure {
            id: pen_id.into(),
            display_name: pen_id.into(),
            icon: String::new(),
            category: None,
            animals: animals.into_iter().map(Into::into).collect(),
            animal_limit: limit,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    profile.ranching.unlocked_lands.insert(land_id.into());
    profile.ranching.enclosures.insert(
        land_id.into(),
        RanchingEnclosureAssignment {
            enclosure_id: pen_id.into(),
            active_upgrades: BTreeSet::new(),
            animals: vec![],
            auto_buy_animals: BTreeSet::new(),
        },
    );
}

// ============================================================================
// 1. RUNNER: TOKENS, ACCESSORS, UPGRADE ROI, COMBAT LAB, RANKINGS & SOURCING
// ============================================================================

#[test]
fn runner_token_accessors_and_default_profile() {
    let shared = Arc::new(AtomicU64::new(7));
    let tok = SimJobToken::from_shared(Arc::clone(&shared));
    assert_eq!(tok.generation(), 7);
    assert_eq!(tok.current_generation(), 7);
    assert!(!tok.is_cancelled());

    let shared2 = tok.shared_counter();
    assert!(Arc::ptr_eq(&shared, &shared2));

    let next = tok.next_generation();
    assert!(tok.is_cancelled());
    assert!(!next.is_cancelled());
    assert_eq!(next.generation(), 8);
    assert_eq!(tok.current_generation(), 8);

    next.cancel();
    assert!(next.is_cancelled());
    assert_eq!(next.current_generation(), 9);

    let c = Arc::new(finalize_catalog(GameCatalog::default()));
    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Woodcutting", 12);
    let mut runner = SimRunner::new(Arc::clone(&c), p);
    assert_eq!(
        runner
            .default_profile()
            .skill_level("MelvorBase:Woodcutting"),
        12
    );

    let mut p2 = PlayerProfile::default();
    p2.set_skill_level("MelvorBase:Woodcutting", 45);
    runner.set_default_profile(p2);
    assert_eq!(
        runner
            .default_profile()
            .skill_level("MelvorBase:Woodcutting"),
        45
    );

    let runner2 = SimRunner::with_shared_cache(
        Arc::clone(&c),
        Arc::clone(runner.cache()),
        runner.default_profile().clone(),
    );
    assert_eq!(
        runner2
            .default_profile()
            .skill_level("MelvorBase:Woodcutting"),
        45
    );
}

#[test]
fn runner_upgrade_roi_combat_slot_conflict_and_thieving_heist_bonuses() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    set_typed_combat_slots(&mut c);
    c.skills.insert(
        "MelvorBase:Thieving".into(),
        skill("MelvorBase:Thieving", "Thieving", false),
    );

    let sword_1h = weapon_item(
        "Test:Sword1H",
        10,
        "MelvorBase:Melee",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:AttackInterval".into(), 2600.0),
            ("MelvorBase:StabAttackBonus".into(), 10.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 10.0),
        ]),
        None,
        None,
    );
    let shield_oh = armor_item(
        "Test:ShieldOH",
        10,
        "MelvorBase:Offhand",
        BTreeMap::from([("MelvorBase:StabDefenceBonus".into(), 5.0)]),
        None,
    );
    // 2H greatsword occupying Weapon + Offhand (conflicts with existing Weapon AND Offhand!)
    let mut gs_stats = CombatStatsBlock::default();
    gs_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 2200.0);
    gs_stats
        .stats
        .insert("MelvorBase:StabAttackBonus".into(), 90.0);
    gs_stats
        .stats
        .insert("MelvorBase:MeleeStrengthBonus".into(), 95.0);
    gs_stats
        .power_ratings
        .insert("MelvorBase:Melee".into(), 40.0);
    gs_stats
        .protection_ratings
        .insert("MelvorBase:Melee".into(), 15.0);
    let greatsword_2h = item(
        "Test:Greatsword2H",
        500,
        ItemCapabilities {
            equipment: Some(EquipmentCapability {
                equipment_type: "MelvorBase:Weapon".into(),
                occupies_slots: vec!["MelvorBase:Weapon".into(), "MelvorBase:Offhand".into()],
                requirements: vec![],
                stats: gs_stats,
                bonuses: None,
                can_equip_quantity: false,
                attacks: vec![],
                ammo_type: None,
                consumes_on: vec![],
            }),
            weapon: Some(WeaponCapability {
                weapon_type: "MelvorBase:Melee".into(),
                damage_type: "MelvorBase:Normal".into(),
                elements: vec![],
                required_ammo_type: None,
            }),
            ..Default::default()
        },
    );
    let mut buy_gs = shop_unlock("Test:BuyGreatsword2H", 250);
    buy_gs.provides.items.push(ItemQty {
        item_id: "Test:Greatsword2H".into(),
        quantity: 1,
    });
    let mut buckler_stats = CombatStatsBlock::default();
    buckler_stats
        .stats
        .insert("MelvorBase:MeleeStrengthBonus".into(), 40.0);
    buckler_stats
        .protection_ratings
        .insert("MelvorBase:Melee".into(), 30.0);
    let buckler = item(
        "Test:PowerBuckler",
        200,
        ItemCapabilities {
            equipment: Some(EquipmentCapability {
                equipment_type: "MelvorBase:Offhand".into(),
                occupies_slots: vec!["MelvorBase:Offhand".into()],
                requirements: vec![],
                stats: buckler_stats,
                bonuses: None,
                can_equip_quantity: false,
                attacks: vec![],
                ammo_type: None,
                consumes_on: vec![],
            }),
            ..Default::default()
        },
    );
    let mut buy_buckler = shop_unlock("Test:BuyBuckler", 150);
    buy_buckler.provides.items.push(ItemQty {
        item_id: "Test:PowerBuckler".into(),
        quantity: 1,
    });

    let mut target_enemy = enemy("Test:Dummy", 30, 1, 1, 0.0, 3000.0);
    target_enemy.drops.fixed_currencies.push(CurrencyRange {
        currency_id: GP.into(),
        min_quantity: 50,
        max_quantity: 50,
    });

    for it in [sword_1h, shield_oh, greatsword_2h, buckler] {
        c.items.insert(it.id.clone(), it);
    }
    c.shop_purchases.insert(buy_gs.id.clone(), buy_gs);
    c.shop_purchases.insert(buy_buckler.id.clone(), buy_buckler);
    c.enemies.insert(target_enemy.id.clone(), target_enemy);
    c.combat_areas.insert(
        "Test:Arena".into(),
        combat_area("Test:Arena", vec!["Test:Dummy"], 0),
    );

    // Thieving recipe with heist_bonuses
    c.thieving_locations.insert(
        "Test:Town".into(),
        ThievingLocation {
            id: "Test:Town".into(),
            display_name: "Town".into(),
            icon: String::new(),
            available_distractions: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.thieving_heist_bonuses.insert(
        "Test:HeistLocked".into(),
        ThievingHeistBonus {
            id: "Test:HeistLocked".into(),
            display_name: "Secret Vault Bonus".into(),
            bonuses: vec![
                comp_mod("MelvorBase:ThievingAction", "FlatStealth", 50.0),
                comp_mod("MelvorBase:ThievingAction", "PercentActionInterval", -0.20),
            ],
            requirements: vec![req_level("MelvorBase:Thieving", 80)],
        },
    );
    c.thieving_heist_bonuses.insert(
        "Test:HeistAlreadyMet".into(),
        ThievingHeistBonus {
            id: "Test:HeistAlreadyMet".into(),
            display_name: "Met Bonus".into(),
            bonuses: vec![comp_mod("MelvorBase:ThievingAction", "FlatStealth", 10.0)],
            requirements: vec![req_level("MelvorBase:Thieving", 1)],
        },
    );
    c.thieving_recipes.insert(
        "Test:Merchant".into(),
        ThievingRecipe {
            id: "Test:Merchant".into(),
            display_name: "Merchant".into(),
            icon: String::new(),
            category: "Test:Town".into(),
            recipe_type: Some("MelvorBase:Npc".into()),
            base_experience: 40.0,
            base_interval: 2500.0,
            stages: 1,
            damage: 0,
            perception: 120.0,
            base_currency_loot_chance: 1.0,
            currency_reward: Some(CurrencyRange {
                currency_id: GP.into(),
                min_quantity: 100,
                max_quantity: 100,
            }),
            base_common_loot_chance: 0.0,
            common_drop_table: vec![],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![
                "Test:HeistLocked".into(),
                "Test:HeistAlreadyMet".into(),
                "Test:HeistMissing".into(),
            ],
            requirements: vec![],
            access_requirements: vec![],
            display_requirements: vec![],
        },
    );

    let c = Arc::new(finalize_catalog(c));
    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 40);
    profile.owned_pool.set_currency(GP, 10_000);
    profile.owned_pool.owned_items.insert("Test:Sword1H".into());
    profile
        .owned_pool
        .owned_items
        .insert("Test:ShieldOH".into());
    let mut combat_lo = SkillLoadout::default();
    combat_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "Test:Sword1H".into());
    combat_lo
        .equipment
        .insert("MelvorBase:Offhand".into(), "Test:ShieldOH".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), combat_lo);

    let runner = SimRunner::new(Arc::clone(&c), profile.clone());
    let tok = SimJobToken::new();

    // 1. Combat upgrade ROI: 2H greatsword replaces Weapon + Offhand cleanly and improves GP/hr
    let combat_roi = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile: profile.clone(),
                target: ChainTarget::Combat(CombatTarget::EnemyInArea {
                    enemy_id: "Test:Dummy".into(),
                    area_id: "Test:Arena".into(),
                }),
                objective: ObjectiveMetric::TrueNetGpPerHr,
                use_bank_stock: true,
                include_unaffordable: true,
                max_results: 10,
                seed: 42,
            },
            &tok,
        )
        .expect("combat ROI succeeds");
    assert!(
        combat_roi
            .entries
            .iter()
            .any(|r| r.upgrade_id.contains("Greatsword2H") && r.delta_gp_per_hr > 0.0),
        "expected 2H greatsword upgrade with positive delta_gp_per_hr, got: {:?}",
        combat_roi
            .entries
            .iter()
            .map(|r| (&r.upgrade_id, r.delta_gp_per_hr))
            .collect::<Vec<_>>()
    );

    // 2. Wear 2H greatsword so `ex_eq.occupies_slots.iter().any(|occ| occ == &slot_id)` runs for PowerBuckler
    let mut profile_2h = profile.clone();
    profile_2h
        .owned_pool
        .owned_items
        .insert("Test:Greatsword2H".into());
    let mut lo2h = SkillLoadout::default();
    lo2h.equipment
        .insert("MelvorBase:Weapon".into(), "Test:Greatsword2H".into());
    profile_2h
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo2h);
    let combat_roi_2h = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile: profile_2h,
                target: ChainTarget::Combat(CombatTarget::EnemyInArea {
                    enemy_id: "Test:Dummy".into(),
                    area_id: "Test:Arena".into(),
                }),
                objective: ObjectiveMetric::TrueNetGpPerHr,
                use_bank_stock: true,
                include_unaffordable: true,
                max_results: 10,
                seed: 42,
            },
            &tok,
        )
        .expect("combat ROI with 2H equipped succeeds");
    assert!(combat_roi_2h.baseline_gp_per_hr >= 0.0);

    // 3. Thieving upgrade ROI with heist_bonuses
    let thiev_roi = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile,
                target: ChainTarget::SkillAction(SkillActionTarget::Thieving {
                    recipe_id: "Test:Merchant".into(),
                }),
                objective: ObjectiveMetric::TrueNetGpPerHr,
                use_bank_stock: true,
                include_unaffordable: true,
                max_results: 10,
                seed: 42,
            },
            &tok,
        )
        .expect("thieving ROI succeeds");
    assert!(
        thiev_roi
            .entries
            .iter()
            .any(|r| r.upgrade_id == "Test:HeistLocked" && r.delta_gp_per_hr > 0.0),
        "expected locked heist bonus in ROI entries: {:?}",
        thiev_roi
            .entries
            .iter()
            .map(|r| (&r.upgrade_id, r.delta_gp_per_hr))
            .collect::<Vec<_>>()
    );
    assert!(
        !thiev_roi
            .entries
            .iter()
            .any(|r| r.upgrade_id == "Test:HeistAlreadyMet"),
        "already-met heist bonus must not be recommended again"
    );
}

#[test]
fn runner_combat_rankings_22_contenders_best_afk_safety_guard_and_ammo_lab() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    set_typed_combat_slots(&mut c);

    let def_sword = weapon_item(
        "Test:DefSword",
        10,
        "MelvorBase:Melee",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:AttackInterval".into(), 2600.0),
            ("MelvorBase:StabAttackBonus".into(), 30.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 20.0),
        ]),
        None,
        None,
    );
    let tank_shield = armor_item(
        "Test:TankShield",
        10,
        "MelvorBase:Offhand",
        BTreeMap::from([
            ("MelvorBase:StabDefenceBonus".into(), 200.0),
            ("MelvorBase:DamageReduction".into(), 0.70),
        ]),
        None,
    );
    let glass_2h = weapon_item(
        "Test:Glass2H",
        100,
        "MelvorBase:Melee",
        vec!["MelvorBase:Weapon", "MelvorBase:Offhand"],
        BTreeMap::from([
            ("MelvorBase:AttackInterval".into(), 1800.0),
            ("MelvorBase:StabAttackBonus".into(), 200.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 180.0),
        ]),
        None,
        None,
    );
    let bow = weapon_item(
        "Test:Shortbow",
        50,
        "MelvorBase:Bow",
        vec!["MelvorBase:Weapon", "MelvorBase:Offhand"],
        BTreeMap::from([
            ("MelvorBase:AttackInterval".into(), 2200.0),
            ("MelvorBase:RangedAttackBonus".into(), 60.0),
            ("MelvorBase:RangedStrengthBonus".into(), 50.0),
        ]),
        Some("Arrow"),
        None,
    );
    let arrows = ammo_item("Test:IronArrow", 25, "Arrow", 30.0);
    let shark = food_item("Test:Shark", 20, 200, None);

    for it in [def_sword, tank_shield, glass_2h, bow, arrows, shark] {
        c.items.insert(it.id.clone(), it);
    }

    // 23 enemies with distinct GP/XP/KPH so `select_top_combat_contenders` (>20) runs all 3 sorts!
    let mut area_enemies = Vec::new();
    for i in 0..23_u32 {
        let eid = format!("Test:Mob{i:02}");
        let hp = 15 + (i % 7) * 15;
        let mut e = enemy(&eid, hp, 5, 5, 0.0, 3000.0);
        e.drops.fixed_currencies.push(CurrencyRange {
            currency_id: GP.into(),
            min_quantity: 20 + i64::from((23 - i) * 10),
            max_quantity: 20 + i64::from((23 - i) * 10),
        });
        c.enemies.insert(eid.clone(), e);
        area_enemies.push(eid);
    }
    let area_refs: Vec<&str> = area_enemies.iter().map(String::as_str).collect();
    c.combat_areas.insert(
        "Test:SwarmArea".into(),
        combat_area("Test:SwarmArea", area_refs, 0),
    );

    let mut heavy = enemy("Test:HeavyHitter", 60, 80, 60, 60.0, 2600.0);
    heavy.drops.fixed_currencies.push(CurrencyRange {
        currency_id: GP.into(),
        min_quantity: 500,
        max_quantity: 500,
    });
    c.enemies.insert(heavy.id.clone(), heavy);
    c.combat_areas.insert(
        "Test:HeavyArea".into(),
        combat_area("Test:HeavyArea", vec!["Test:HeavyHitter"], 0),
    );

    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 50);
    add_autoeat_tier(&mut c, &mut profile, 0.40, 0.80);
    profile.owned_pool.set_currency(GP, 100_000);
    for id in [
        "Test:DefSword",
        "Test:TankShield",
        "Test:Glass2H",
        "Test:Shortbow",
    ] {
        profile.owned_pool.owned_items.insert(id.into());
    }
    profile
        .owned_pool
        .bank_quantities
        .insert("Test:Shark".into(), 5_000);
    profile
        .owned_pool
        .consumable_quantities
        .insert("Test:Shark".into(), 5_000);
    profile
        .owned_pool
        .bank_quantities
        .insert("Test:IronArrow".into(), 5_000);
    profile
        .owned_pool
        .consumable_quantities
        .insert("Test:IronArrow".into(), 5_000);

    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "Test:DefSword".into());
    lo.equipment
        .insert("MelvorBase:Offhand".into(), "Test:TankShield".into());
    lo.food = Some(ConsumableSlotConfig::new(
        "Test:Shark",
        DepletionMode::Deplete,
    ));
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo);
    profile.afk_schedule = AfkSchedule::SingleWindow {
        hours: 8.0,
        offline_cap_hours: None,
    };

    let c = Arc::new(finalize_catalog(c));
    let runner = SimRunner::new(Arc::clone(&c), profile.clone());
    let tok = SimJobToken::new();

    // 1. BestAfkSchedule ranking across >20 combat contenders (hits compare_rankings BestAfkSchedule + select_top_combat_contenders)
    let opts = RankingSimOptions {
        schedule_aware: true,
        preview_locked: false,
        use_bank_stock: true,
        optimize_owned_gear: true,
        include_craft_ups: false,
        dynamic_leveling: false,
        steady_state_hours: 4.0,
        trials: 2,
    };
    let rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::BestAfkSchedule,
            opts,
            &tok,
            |_| {},
        )
        .expect("combat BestAfkSchedule ranking succeeds");
    assert!(
        rows.len() >= 23,
        "expected >=23 combat rows, got {}",
        rows.len()
    );
    let top = &rows[0];
    assert!(
        !top.lethal_oneshot_warning && top.death_probability == 0.0,
        "top BestAfkSchedule row must be safe"
    );

    // 2. Combat Lab with Ranged weapon + arrows -> exercises ammo_consumed_by_item GP cost
    let mut ranged_lo = SkillLoadout::default();
    ranged_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "Test:Shortbow".into());
    ranged_lo
        .equipment
        .insert("MelvorBase:Ammo".into(), "Test:IronArrow".into());
    ranged_lo.ammo = Some(ConsumableSlotConfig::new(
        "Test:IronArrow",
        DepletionMode::Deplete,
    ));
    ranged_lo.food = Some(ConsumableSlotConfig::new(
        "Test:Shark",
        DepletionMode::Deplete,
    ));
    let lab = runner
        .run_combat_lab(
            &CombatLabRequest {
                profile,
                target: CombatTarget::Enemy("Test:Mob00".into()),
                loadout_override: Some(ranged_lo),
                duration_hours: 1.0,
                trials: 3,
                progression_mode: ProgressionMode::FrozenSnapshot,
                fighting_slayer_task: false,
                slayer_master_id: None,
                time_weather: None,
                seed: 7,
            },
            &tok,
        )
        .expect("combat lab ranged succeeds");
    assert!(lab.kills_per_hr > 0.0);
    assert!(
        lab.ammo_per_hr > 0.0 && lab.consumable_gp_cost_per_hr > 0.0,
        "expected positive ammo consumption and consumable GP cost, got ammo={} cost={}",
        lab.ammo_per_hr,
        lab.consumable_gp_cost_per_hr
    );
}

#[test]
fn runner_chain_step_identities_downstream_expansion_and_preview_alternatives() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    set_typed_combat_slots(&mut c);
    for (id, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Fishing", "Fishing"),
        ("MelvorBase:Thieving", "Thieving"),
        ("MelvorBase:Astrology", "Astrology"),
        ("MelvorBase:Cooking", "Cooking"),
        ("MelvorBase:Herblore", "Herblore"),
        ("MelvorBase:Firemaking", "Firemaking"),
        ("MelvorBase:Farming", "Farming"),
        ("MelvorBase:GrainMill", "GrainMill"),
        ("MelvorBase:Ranching", "Ranching"),
        ("MelvorBase:Agility", "Agility"),
        ("MelvorBase:Crafting", "Crafting"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }

    for (id, sell) in [
        ("Test:Log", 5),
        ("Test:RawFish", 6),
        ("Test:Gem", 8),
        ("Test:StarDust", 10),
        ("Test:BakedPie", 40),
        ("Test:BrewedPot", 50),
        ("Test:Ash", 30),
        ("Test:Grain", 4),
        ("Test:Flour", 25),
        ("Test:Milk", 35),
        ("Test:Relic", 60),
        ("Test:AgiToken", 45),
        ("Test:SuperCraft", 5000),
        ("Test:LogCraft", 200),
        ("Test:FishCraft", 220),
        ("Test:GemCraft", 250),
        ("Test:SeedGrain", 2),
    ] {
        c.items
            .insert(id.into(), item(id, sell, Default::default()));
    }
    let weapon = weapon_item(
        "Test:Blade",
        10,
        "MelvorBase:Melee",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:AttackInterval".into(), 2000.0),
            ("MelvorBase:StabAttackBonus".into(), 80.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 80.0),
        ]),
        None,
        None,
    );
    c.items.insert(weapon.id.clone(), weapon);

    // Woodcutting, Fishing, Thieving sources + downstream artisan recipes
    c.woodcutting_recipes.insert(
        "Test:CutLog".into(),
        WoodcuttingRecipe {
            id: "Test:CutLog".into(),
            display_name: "Cut Log".into(),
            icon: "wc.png".into(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1500.0,
            base_max_health: 1,
            product: ItemQty {
                item_id: "Test:Log".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.fishing_locations.insert(
        "Test:Pond".into(),
        FishingLocation {
            id: "Test:Pond".into(),
            display_name: "Pond".into(),
            icon: String::new(),
            priority_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.fishing_recipes.insert(
        "Test:FishSpot".into(),
        FishingRecipe {
            id: "Test:FishSpot".into(),
            display_name: "Fish Spot".into(),
            icon: "fish.png".into(),
            location: "Test:Pond".into(),
            subcategory: None,
            base_experience: 12.0,
            base_min_interval: 1500.0,
            base_max_interval: 1500.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![WeightedItemDrop {
                item_id: "Test:RawFish".into(),
                weight: 1.0,
                min_quantity: 1,
                max_quantity: 1,
            }],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.thieving_locations.insert(
        "Test:Market".into(),
        ThievingLocation {
            id: "Test:Market".into(),
            display_name: "Market".into(),
            icon: String::new(),
            available_distractions: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.thieving_recipes.insert(
        "Test:Pickpocket".into(),
        ThievingRecipe {
            id: "Test:Pickpocket".into(),
            display_name: "Pickpocket".into(),
            icon: "thiev.png".into(),
            category: "Test:Market".into(),
            recipe_type: Some("MelvorBase:Npc".into()),
            base_experience: 15.0,
            base_interval: 1500.0,
            stages: 1,
            damage: 0,
            perception: 1.0,
            base_currency_loot_chance: 1.0,
            currency_reward: Some(CurrencyRange {
                currency_id: GP.into(),
                min_quantity: 50,
                max_quantity: 50,
            }),
            base_common_loot_chance: 1.0,
            common_drop_table: vec![WeightedItemDrop {
                item_id: "Test:Gem".into(),
                weight: 1.0,
                min_quantity: 1,
                max_quantity: 1,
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

    // Astrology constellation with item event -> Test:StarDust
    c.astrology_item_events.insert(
        "Test:DustEvent".into(),
        AstrologyItemEvent {
            id: "Test:DustEvent".into(),
            display_name: "Dust Event".into(),
            icon: String::new(),
            event_type: "Test".into(),
            chance: 1.0,
            item_id: "Test:StarDust".into(),
            base_quantity: 1,
            level_scaling_quantity: 0.0,
            requirements: vec![],
        },
    );
    c.astrology_constellations.insert(
        "Test:Constellation".into(),
        AstrologyConstellation {
            id: "Test:Constellation".into(),
            display_name: "Star Dome".into(),
            icon: "astro.png".into(),
            category: None,
            base_experience: 10.0,
            base_interval: 1500.0,
            base_knowledge: 5.0,
            minor_node_unlock_knowledge: vec![10],
            minor_nodes: vec![],
            minor_nodes_per_major_node: 1,
            major_nodes: vec![],
            star_nodes: vec![],
            events: vec!["Test:DustEvent".into()],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Cooking, Herblore, Firemaking recipes
    c.cooking_recipes.insert(
        "Test:CookPie".into(),
        CookingRecipe {
            id: "Test:CookPie".into(),
            display_name: "Bake Pie".into(),
            icon: "cook.png".into(),
            category: None,
            subcategory: None,
            base_experience: 15.0,
            base_interval: 1500.0,
            difficulty: 1.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "Test:RawFish".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "Test:BakedPie".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.herblore_recipes.insert(
        "Test:BrewPot".into(),
        HerbloreRecipe {
            id: "Test:BrewPot".into(),
            display_name: "Brew Potion".into(),
            icon: "herb.png".into(),
            category: None,
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 15.0,
            base_preparing_interval: 500.0,
            base_heating_interval: 500.0,
            base_stirring_interval: 500.0,
            base_bottling_interval: 500.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "Test:StarDust".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "Test:BrewedPot".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.firemaking_recipes.insert(
        "Test:BurnLog".into(),
        FiremakingRecipe {
            id: "Test:BurnLog".into(),
            display_name: "Burn Log".into(),
            icon: "fm.png".into(),
            category: None,
            subcategory: None,
            base_experience: 15.0,
            base_interval: 1500.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "Test:Log".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "Test:Ash".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            currency_reward: Some(CurrencyQty {
                currency_id: GP.into(),
                quantity: 25,
            }),
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // GrainMill, Ranching, Farming (including a Disabled Distillery farming recipe!)
    c.farming_categories.insert(
        "MelvorBase:Allotment".into(),
        farming_category("MelvorBase:Allotment", "Allotment"),
    );
    c.farming_categories.insert(
        DISABLED_DISTILLERY_CATEGORY.into(),
        farming_category(DISABLED_DISTILLERY_CATEGORY, "Distillery"),
    );
    c.farming_plots.insert(
        "Test:Plot1".into(),
        FarmingPlot {
            id: "Test:Plot1".into(),
            display_name: "Plot 1".into(),
            category: "MelvorBase:Allotment".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_recipes.insert(
        "Test:GrowGrain".into(),
        farming_recipe(
            "Test:GrowGrain",
            "MelvorBase:Allotment",
            Some("Test:SeedGrain"),
            "Test:Grain",
            5,
            vec![],
        ),
    );
    c.farming_recipes.insert(
        "Test:DistillGrain".into(),
        farming_recipe(
            "Test:DistillGrain",
            DISABLED_DISTILLERY_CATEGORY,
            None,
            "Test:Grain",
            5,
            vec![],
        ),
    );
    c.grain_mill_recipes.insert(
        "Test:MillFlour".into(),
        GrainMillRecipe {
            id: "Test:MillFlour".into(),
            display_name: "Mill Flour".into(),
            icon: "mill.png".into(),
            category: None,
            base_experience: 15.0,
            product: ItemQty {
                item_id: "Test:Flour".into(),
                quantity: 2,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "Test:Grain".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_animals.insert(
        "Test:Cow".into(),
        RanchingAnimal {
            id: "Test:Cow".into(),
            display_name: "Cow".into(),
            display_name_plural: None,
            icon: "cow.png".into(),
            category: None,
            base_experience: 20.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 3_600_000.0,
            lifespan_interval: 86_400_000.0,
            product_interval: 600_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "Test:Milk".into(),
                quantity: 2,
            }],
            eats: vec![],
            treats: vec![],
            requires_pets: false,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // DungeonReward -> Test:Relic
    let boss = enemy("Test:Boss", 10, 1, 1, 0.0, 3000.0);
    c.enemies.insert(boss.id.clone(), boss);
    let mut d_rewards = DropPool::default();
    d_rewards.fixed_items.push(fixed_drop("Test:Relic", 1));
    c.dungeons.insert(
        "Test:Crypt".into(),
        dungeon("Test:Crypt", vec!["Test:Boss"], 0, d_rewards),
    );

    // AgilityReward -> Test:AgiToken
    simple_agility_course(&mut c, "Test:Course1", "Test:Obs1", "Test:Tech1", 5.0);
    if let Some(course) = c.agility_courses.get_mut("Test:Course1") {
        course.completion_rewards = Some(CostBundle {
            items: vec![ItemQty {
                item_id: "Test:AgiToken".into(),
                quantity: 1,
            }],
            currencies: vec![],
        });
    }

    let make_artisan = |id: &str, ing_ids: &[&str], out: &str| ArtisanRecipe {
        id: id.into(),
        skill_id: "MelvorBase:Crafting".into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: 50.0,
        base_interval: 2000.0,
        steps: 1,
        ingredients: CostBundle {
            items: ing_ids
                .iter()
                .map(|iid| ItemQty {
                    item_id: (*iid).into(),
                    quantity: 1,
                })
                .collect(),
            currencies: vec![],
        },
        products: vec![ChanceItemQty {
            item_id: out.into(),
            quantity: 1,
            chance: 1.0,
            is_collectable: false,
        }],
        requirements: vec![],
        display_requirements: vec![],
        goal_categories: vec![],
    };
    c.artisan_recipes.insert(
        "Test:MakeSuper".into(),
        make_artisan(
            "Test:MakeSuper",
            &[
                "Test:BakedPie",
                "Test:BrewedPot",
                "Test:Ash",
                "Test:Flour",
                "Test:Milk",
                "Test:Relic",
                "Test:AgiToken",
            ],
            "Test:SuperCraft",
        ),
    );
    c.artisan_recipes.insert(
        "Test:MakeLogCraft".into(),
        make_artisan("Test:MakeLogCraft", &["Test:Log"], "Test:LogCraft"),
    );
    c.artisan_recipes.insert(
        "Test:MakeFishCraft".into(),
        make_artisan("Test:MakeFishCraft", &["Test:RawFish"], "Test:FishCraft"),
    );
    c.artisan_recipes.insert(
        "Test:MakeGemCraft".into(),
        make_artisan("Test:MakeGemCraft", &["Test:Gem"], "Test:GemCraft"),
    );
    let mut buy_seed = shop_unlock("Test:BuySeedGrain", 5);
    buy_seed.default_buy_limit = 0;
    buy_seed.provides.items.push(ItemQty {
        item_id: "Test:SeedGrain".into(),
        quantity: 10,
    });
    c.shop_purchases.insert(buy_seed.id.clone(), buy_seed);

    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 50);
    profile.owned_pool.set_currency(GP, 50_000);
    profile.owned_pool.owned_items.insert("Test:Blade".into());
    profile.farming.unlocked_plots.insert("Test:Plot1".into());
    add_ranching_land_and_pen(
        &mut c,
        &mut profile,
        "Test:Land1",
        "Test:Pen1",
        vec!["Test:Cow"],
        2,
    );
    let mut clo = SkillLoadout::default();
    clo.equipment
        .insert("MelvorBase:Weapon".into(), "Test:Blade".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), clo);

    let c = Arc::new(finalize_catalog(c));
    let runner = SimRunner::new(Arc::clone(&c), profile.clone());
    let tok = SimJobToken::new();

    // 1. Rank Crafting so MakeSuper pulls from ALL source kinds -> exercises source_kind_activity_identity!
    let craft_rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Crafting"),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions {
                schedule_aware: false,
                preview_locked: false,
                use_bank_stock: false,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 4.0,
                trials: 1,
            },
            &tok,
            |_| {},
        )
        .expect("crafting ranking succeeds");
    let super_row = craft_rows
        .iter()
        .find(|r| r.target_id == "Test:MakeSuper")
        .expect("MakeSuper row present");
    assert!(
        super_row.chain_steps.len() >= 5,
        "expected chain steps spanning multiple source kinds, got: {:?}",
        super_row
            .chain_steps
            .iter()
            .map(|s| (&s.skill_id, &s.display_name))
            .collect::<Vec<_>>()
    );

    // 2. Downstream expansion for Woodcutting, Fishing, Thieving GP/hr rankings!
    for (skill_id, expected_downstream) in [
        ("MelvorBase:Woodcutting", "Test:MakeLogCraft"),
        ("MelvorBase:Fishing", "Test:MakeFishCraft"),
        ("MelvorBase:Thieving", "Test:MakeGemCraft"),
    ] {
        let rows = runner
            .rank_skill_methods_with_config(
                &profile,
                Some(skill_id),
                ObjectiveMetric::TrueNetGpPerHr,
                RankingSimOptions {
                    schedule_aware: false,
                    preview_locked: false,
                    use_bank_stock: false,
                    optimize_owned_gear: false,
                    include_craft_ups: true,
                    dynamic_leveling: false,
                    steady_state_hours: 2.0,
                    trials: 1,
                },
                &tok,
                |_| {},
            )
            .expect("downstream ranking succeeds");
        assert!(
            rows.iter().any(|r| r.target_id == expected_downstream),
            "expected downstream craft-up {expected_downstream} for {skill_id}, got: {:?}",
            rows.iter().map(|r| &r.target_id).collect::<Vec<_>>()
        );
    }

    // 3. preview_node_alternatives on Grain (filters out Distillery) & Currency (sources_for_currency)
    let mut grain_req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "Test:Grain".into(),
        },
    );
    grain_req.mode = CalcMode::TargetQuantity(5);
    grain_req.stage1_trials = 2;
    grain_req.stage2_trials = 2;
    let grain_path = vec!["Test:Grain".to_string()];
    let grain_alts = runner
        .preview_node_alternatives(&grain_req, &grain_path, &tok)
        .expect("grain alternatives succeed");
    assert!(
        !grain_alts
            .iter()
            .any(|a| a.source_id.contains("DistillGrain")),
        "disabled distillery source must be filtered out"
    );

    let mut gp_req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Currency {
            currency_id: GP.into(),
        },
    );
    gp_req.mode = CalcMode::TargetQuantity(100);
    gp_req.use_bank_for_submaterials = false;
    gp_req.stage1_trials = 2;
    gp_req.stage2_trials = 2;
    let gp_path = vec![GP.to_string()];
    let gp_alts = runner
        .preview_node_alternatives(&gp_req, &gp_path, &tok)
        .expect("currency alternatives succeed");
    assert!(!gp_alts.is_empty(), "expected GP funding alternatives");

    // 4. MaxFromStock with 0 stock -> exercises blocked_reason in runner/sourcing.rs L1199-1203
    let mut max_stock_req = ChainRequest::new(
        profile,
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Crafting".into(),
            recipe_id: "Test:MakeLogCraft".into(),
            alternative_reward_mode_id: None,
        }),
    );
    max_stock_req.mode = CalcMode::MaxFromStock;
    max_stock_req.stage1_trials = 2;
    max_stock_req.stage2_trials = 2;
    let s1 = runner
        .run_chain_two_stage(&max_stock_req, &tok, |_| {})
        .expect("MaxFromStock with 0 stock succeeds");
    assert_eq!(s1.output_quantity, 0.0);
}

#[test]
fn runner_treats_five_missing_and_hunting_trap_advice_and_bundles() {
    let mut c = GameCatalog::default();
    c.currencies.insert(GP.into(), currency(GP));
    for (id, name) in [
        ("MelvorBase:Ranching", "Ranching"),
        ("MelvorBase:Hunting", "Hunting"),
        ("MelvorBase:Crafting", "Crafting"),
        ("MelvorBase:Woodcutting", "Woodcutting"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }

    let mut treats = Vec::new();
    for i in 1..=5 {
        let tid = format!("Test:Treat{i}");
        c.items
            .insert(tid.clone(), item(&tid, 5, Default::default()));
        let mut sp = shop_unlock(&format!("Test:BuyTreat{i}"), 10);
        sp.default_buy_limit = 0;
        sp.provides.items.push(ItemQty {
            item_id: tid.clone(),
            quantity: 5,
        });
        c.shop_purchases.insert(sp.id.clone(), sp);
        treats.push(RanchingTreat {
            item_id: tid,
            quantity: 1,
            satisfaction: 0.15,
        });
    }
    c.items.insert(
        "Test:Wool".into(),
        item("Test:Wool", 20, Default::default()),
    );
    c.ranching_animals.insert(
        "Test:Sheep".into(),
        RanchingAnimal {
            id: "Test:Sheep".into(),
            display_name: "Sheep".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 100.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 3_600_000.0,
            lifespan_interval: 86_400_000.0,
            product_interval: 1_800_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "Test:Wool".into(),
                quantity: 1,
            }],
            eats: vec![],
            treats,
            requires_pets: false,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let snare = item(
        "Test:Snare",
        5,
        ItemCapabilities {
            hunting_trap: Some(HuntingTrapCapability {
                trap_type: "Test:SnareType".into(),
                trap_bonuses: vec![],
                fail_bonuses: vec![],
            }),
            ..Default::default()
        },
    );
    c.items.insert(snare.id.clone(), snare);
    c.items.insert(
        "Test:Hide".into(),
        item("Test:Hide", 30, Default::default()),
    );
    let mut buy_snare = shop_unlock("Test:BuySnare", 50);
    buy_snare.default_buy_limit = 0;
    buy_snare
        .requirements
        .push(req_level("MelvorBase:Hunting", 90));
    buy_snare.provides.items.push(ItemQty {
        item_id: "Test:Snare".into(),
        quantity: 1,
    });
    c.shop_purchases.insert(buy_snare.id.clone(), buy_snare);
    c.hunting_animals.insert(
        "Test:Fox".into(),
        HuntingAnimal {
            id: "Test:Fox".into(),
            display_name: "Fox".into(),
            icon: String::new(),
            location: "Test:Woods".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: Some("Test:SnareType".into()),
            base_experience: 40.0,
            log_to_journal: false,
            base_journal_tracking_experience: 10.0,
            base_journal_trapping_experience: 10.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.0,
            base_max_track_interval: 1000.0,
            base_min_trap_interval: 1000.0,
            base_max_trap_interval: 1000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![ChanceItemQty {
                item_id: "Test:Hide".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: true,
            trapless_bonuses: vec![],
            trapless_requirements: vec![req_level("MelvorBase:Hunting", 1)],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    for id in ["Test:MatA", "Test:MatB", "Test:Widget"] {
        c.items.insert(id.into(), item(id, 50, Default::default()));
    }
    for (id, item_id, cost) in [
        ("Test:BuyMatA", "Test:MatA", 30),
        ("Test:BuyMatB", "Test:MatB", 30),
    ] {
        let mut sp = shop_unlock(id, cost);
        sp.default_buy_limit = 0;
        sp.provides.items.push(ItemQty {
            item_id: item_id.into(),
            quantity: 1,
        });
        c.shop_purchases.insert(sp.id.clone(), sp);
    }
    for k in 1..=4 {
        let mut pack = shop_unlock(&format!("Test:ComboPack{k}"), 35 + k * 5);
        pack.default_buy_limit = 0;
        pack.provides.items.push(ItemQty {
            item_id: "Test:MatA".into(),
            quantity: 1,
        });
        pack.provides.items.push(ItemQty {
            item_id: "Test:MatB".into(),
            quantity: 1,
        });
        c.shop_purchases.insert(pack.id.clone(), pack);
    }
    c.artisan_recipes.insert(
        "Test:CraftWidget".into(),
        ArtisanRecipe {
            id: "Test:CraftWidget".into(),
            skill_id: "MelvorBase:Crafting".into(),
            display_name: "Craft Widget".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 25.0,
            base_interval: 1500.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "Test:MatA".into(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "Test:MatB".into(),
                        quantity: 1,
                    },
                ],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "Test:Widget".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );

    c.items.insert(
        "Test:GoldLog".into(),
        item("Test:GoldLog", 100, Default::default()),
    );
    c.woodcutting_recipes.insert(
        "Test:CutGold".into(),
        WoodcuttingRecipe {
            id: "Test:CutGold".into(),
            display_name: "Cut Gold".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            base_max_health: 1,
            product: ItemQty {
                item_id: "Test:GoldLog".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 20);
    profile.owned_pool.set_currency(GP, 50_000);
    add_ranching_land_and_pen(
        &mut c,
        &mut profile,
        "Test:SheepLand",
        "Test:SheepPen",
        vec!["Test:Sheep"],
        2,
    );

    let c = Arc::new(finalize_catalog(c));
    let runner = SimRunner::new(Arc::clone(&c), profile.clone());
    let tok = SimJobToken::new();

    for obj in [
        ObjectiveMetric::EffectiveTargetXpPerHr,
        ObjectiveMetric::TotalXpPerHr,
    ] {
        let mut req = ChainRequest::new(
            profile.clone(),
            ChainTarget::Passive(PassiveTarget::Ranching {
                animal_id: "Test:Sheep".into(),
                target_item_id: None,
            }),
        );
        req.objective = obj;
        req.mode = CalcMode::TargetQuantity(4);
        req.stage1_trials = 2;
        req.stage2_trials = 2;
        let rep = runner
            .run_chain_two_stage(&req, &tok, |_| {})
            .expect("ranching treats chain succeeds");
        assert!(rep.effective_target_xp_per_hr > 0.0);
    }

    let mut hunt_req = ChainRequest::new(
        profile.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: "Test:Fox".into(),
        }),
    );
    hunt_req.mode = CalcMode::TargetQuantity(5);
    hunt_req.stage1_trials = 2;
    hunt_req.stage2_trials = 2;
    let mut lo = SkillLoadout::default();
    lo.trap = Some(ConsumableSlotConfig::new(
        "Test:Snare",
        DepletionMode::Deplete,
    ));
    let mut hunt_prof = profile.clone();
    hunt_prof
        .skill_loadouts
        .insert("MelvorBase:Hunting".into(), lo);
    hunt_req.profile = hunt_prof;
    let hrep = runner
        .run_chain_two_stage(&hunt_req, &tok, |_| {})
        .expect("hunting advice run succeeds");
    if let Some(reason) = &hrep.blocked_reason {
        assert!(
            reason.contains("Trapless is unlocked"),
            "expected trapless unlocked hint, got: {reason}"
        );
    }

    let mut bundle_req = ChainRequest::new(
        profile,
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Crafting".into(),
            recipe_id: "Test:CraftWidget".into(),
            alternative_reward_mode_id: None,
        }),
    );
    bundle_req.objective = ObjectiveMetric::TrueNetGpPerHr;
    bundle_req.mode = CalcMode::TargetQuantity(20);
    bundle_req.use_bank_for_submaterials = false;
    bundle_req.stage1_trials = 2;
    bundle_req.stage2_trials = 2;
    let brep = runner
        .run_chain_two_stage(&bundle_req, &tok, |_| {})
        .expect("bundle comparison succeeds");
    assert!(brep.output_quantity >= 20.0);
}

// ============================================================================
// 2. MASTERY: THIEVING, FISHING, ASTROLOGY, COMBAT/DUNGEONS, PAYOUTS, SUPPLIES
// ============================================================================

#[test]
fn mastery_thieving_same_area_and_below_threshold_advisories() {
    let mut c = GameCatalog::default();
    c.currencies.insert(GP.into(), currency(GP));
    c.skills.insert(
        "MelvorBase:Thieving".into(),
        skill("MelvorBase:Thieving", "Thieving", false),
    );
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    add_rank(&mut c, "MelvorBase:Thieving", "Test:TRank1", 50.0);

    c.items.insert(
        "Test:CoinBag".into(),
        item("Test:CoinBag", 10, Default::default()),
    );
    c.items.insert(
        "Test:NeighborLoot".into(),
        item("Test:NeighborLoot", 20, Default::default()),
    );
    let cloak = equip_item(
        "Test:AreaCloak",
        100,
        "MelvorBase:Back",
        None,
        Some(ModifierBundle {
            component: vec![comp_mod(
                "MelvorBase:ThievingAction",
                "SameAreaPickpocketChance",
                0.50,
            )],
            ..Default::default()
        }),
        None,
    );
    c.items.insert(cloak.id.clone(), cloak);
    c.equipment_slots.insert(
        "MelvorBase:Back".into(),
        EquipmentSlot {
            id: "MelvorBase:Back".into(),
            display_name: "Back".into(),
            fits_type: "MelvorBase:CombatEquipment".into(),
            unlock_requirements: vec![],
        },
    );

    c.thieving_locations.insert(
        "Test:Village".into(),
        ThievingLocation {
            id: "Test:Village".into(),
            display_name: "Village".into(),
            icon: String::new(),
            available_distractions: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let make_npc = |id: &str, perc: f64, drop_id: &str, reqs: Vec<Requirement>| ThievingRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: "Test:Village".into(),
        recipe_type: Some("MelvorBase:Npc".into()),
        base_experience: 25.0,
        base_interval: 2000.0,
        stages: 1,
        damage: 0,
        perception: perc,
        base_currency_loot_chance: 0.0,
        currency_reward: None,
        base_common_loot_chance: 1.0,
        common_drop_table: vec![WeightedItemDrop {
            item_id: drop_id.into(),
            weight: 1.0,
            min_quantity: 1,
            max_quantity: 1,
        }],
        base_rare_loot_chance: 0.0,
        rare_drop_table: vec![],
        completion_drop_table: vec![],
        heist_bonuses: vec![],
        requirements: reqs,
        access_requirements: vec![],
        display_requirements: vec![],
    };
    c.thieving_recipes.insert(
        "Test:NpcA".into(),
        make_npc("Test:NpcA", 60.0, "Test:CoinBag", vec![]),
    );
    c.thieving_recipes.insert(
        "Test:NpcB".into(),
        make_npc("Test:NpcB", 50.0, "Test:NeighborLoot", vec![]),
    );
    c.thieving_recipes.insert(
        "Test:NpcLocked".into(),
        make_npc(
            "Test:NpcLocked",
            50.0,
            "Test:NeighborLoot",
            vec![req_level("MelvorBase:Thieving", 99)],
        ),
    );

    c.mastery_guild_tasks.insert(
        "Test:TaskPick".into(),
        MasteryGuildTask {
            id: "Test:TaskPick".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ThievingPickpocketTargetType",
                "Data": { "Location": "Test:Village", "TargetType": "MelvorBase:Npc", "MaxProgress": 100 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:TaskItem".into(),
        MasteryGuildTask {
            id: "Test:TaskItem".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": {
                    "Item": "Test:CoinBag",
                    "Statistic": "MelvorBase:ThievingItemGained",
                    "Value": 50
                }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:TaskNeighbor".into(),
        MasteryGuildTask {
            id: "Test:TaskNeighbor".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": {
                    "Item": "Test:NeighborLoot",
                    "Statistic": "MelvorBase:ThievingItemGained",
                    "Value": 50
                }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    let c = finalize_catalog(c);
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Thieving", 20);
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    profile
        .owned_pool
        .owned_items
        .insert("Test:AreaCloak".into());
    let mut tlo = SkillLoadout::default();
    tlo.equipment
        .insert("MelvorBase:Back".into(), "Test:AreaCloak".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Thieving".into(), tlo);

    let rep_strict = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile: profile.clone(),
            skill_id: "MelvorBase:Thieving".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: Some(0.99),
        },
        None,
        &SimJobToken::new(),
    )
    .expect("strict thieving mastery succeeds");

    let pick_row = rep_strict
        .all_tasks
        .iter()
        .find(|t| t.task_id == "Test:TaskPick")
        .expect("TaskPick present");
    assert_eq!(pick_row.status, MasteryTaskStatus::Locked);
    assert!(
        pick_row
            .lock_reason
            .as_deref()
            .is_some_and(|r| r.contains("need +") && r.contains("Stealth")),
        "expected stealth advisory lock reason, got: {:?}",
        pick_row.lock_reason
    );

    let item_row = rep_strict
        .all_tasks
        .iter()
        .find(|t| t.task_id == "Test:TaskItem")
        .expect("TaskItem present");
    assert_eq!(item_row.status, MasteryTaskStatus::Locked);
    assert!(
        item_row
            .lock_reason
            .as_deref()
            .is_some_and(|r| r.contains("drops") && r.contains("Stealth")),
        "expected item-stat stealth advisory lock reason, got: {:?}",
        item_row.lock_reason
    );

    let rep_open = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile,
            skill_id: "MelvorBase:Thieving".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: Some(0.0),
        },
        None,
        &SimJobToken::new(),
    )
    .expect("open thieving mastery succeeds");
    assert!(
        rep_open
            .all_tasks
            .iter()
            .filter(|t| t.status == MasteryTaskStatus::Ready)
            .count()
            >= 3
    );
}

#[test]
fn mastery_fishing_priority_astrology_bonuses_meta_tasks_and_payouts() {
    let mut c = GameCatalog::default();
    c.currencies.insert(GP.into(), currency(GP));
    for (id, name) in [
        ("MelvorBase:Fishing", "Fishing"),
        ("MelvorBase:Astrology", "Astrology"),
        ("MelvorBase:Mining", "Mining"),
        ("MelvorBase:Crafting", "Crafting"),
        ("MelvorBase:Cooking", "Cooking"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    for s in [
        "MelvorBase:Fishing",
        "MelvorBase:Astrology",
        "MelvorBase:Mining",
        "MelvorBase:Crafting",
        "MelvorBase:Cooking",
    ] {
        add_rank(&mut c, s, &format!("Test:Rank_{s}"), 50.0);
    }

    for id in [
        "Test:Trout",
        "Test:Salmon",
        "Test:Ore",
        "Test:Bar",
        "Test:GemA",
        "Test:GemB",
        "Test:MealA",
        "Test:MealB",
    ] {
        c.items.insert(id.into(), item(id, 10, Default::default()));
    }
    c.fishing_locations.insert(
        "Test:River".into(),
        FishingLocation {
            id: "Test:River".into(),
            display_name: "River".into(),
            icon: String::new(),
            priority_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.fishing_recipes.insert(
        "Test:RiverSpot".into(),
        FishingRecipe {
            id: "Test:RiverSpot".into(),
            display_name: "River Spot".into(),
            icon: String::new(),
            location: "Test:River".into(),
            subcategory: None,
            base_experience: 20.0,
            base_min_interval: 2000.0,
            base_max_interval: 2000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![
                WeightedItemDrop {
                    item_id: "Test:Trout".into(),
                    weight: 1.0,
                    min_quantity: 1,
                    max_quantity: 1,
                },
                WeightedItemDrop {
                    item_id: "Test:Salmon".into(),
                    weight: 1.0,
                    min_quantity: 1,
                    max_quantity: 1,
                },
                WeightedItemDrop {
                    item_id: "Test:Trout".into(),
                    weight: 1.0,
                    min_quantity: 2,
                    max_quantity: 3,
                },
            ],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.mastery_guild_bonuses.insert(
        "Test:FishBonus".into(),
        MasteryGuildBonus {
            id: "Test:FishBonus".into(),
            skill_id: Some("MelvorBase:Fishing".into()),
            display_name: "Fisher Reward".into(),
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::MasteryGuildRank {
                    skill_id: "MelvorBase:Fishing".into(),
                    rank_id: "Test:Rank_MelvorBase:Fishing".into(),
                },
            }],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                items: vec![ItemQty {
                    item_id: "Test:Salmon".into(),
                    quantity: 5,
                }],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 500,
                }],
                bonuses: Some(ModifierBundle {
                    global: vec![GlobalModifier {
                        stat_group: "MelvorBase:SkillExperience".into(),
                        value: 0.05,
                        condition: None,
                        scaling: None,
                    }],
                    ..Default::default()
                }),
            },
        },
    );

    c.pets.insert(
        "Test:FishPet".into(),
        Pet {
            id: "Test:FishPet".into(),
            display_name: "Finny".into(),
            skill_id: Some("MelvorBase:Fishing".into()),
            description: None,
            icon: String::new(),
            bonuses: None,
        },
    );
    c.pet_xp_triggers.insert(
        "Test:FishPet".into(),
        PetXpTrigger {
            skill_id: "MelvorBase:Fishing".into(),
            scale_factor: 10_000.0,
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:FishTaskBase".into(),
        MasteryGuildTask {
            id: "Test:FishTaskBase".into(),
            skill_id: Some("MelvorBase:Fishing".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:FishingFishRecipe",
                "Data": { "Recipe": "Test:RiverSpot", "MaxProgress": 10 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:FishTaskLinked".into(),
        MasteryGuildTask {
            id: "Test:FishTaskLinked".into(),
            skill_id: Some("MelvorBase:Fishing".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:FishingFishRecipe",
                "Data": { "Recipe": "Test:RiverSpot", "MaxProgress": 100 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: Some("Test:FishTaskBase".into()),
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:FishTriggerOnly".into(),
        MasteryGuildTask {
            id: "Test:FishTriggerOnly".into(),
            skill_id: Some("MelvorBase:Fishing".into()),
            category: "easy".into(),
            custom_description: Some("Catch a legendary secret fish".into()),
            goal: None,
            condition_goal: None,
            has_trigger_goal: true,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:FishPetTask".into(),
        MasteryGuildTask {
            id: "Test:FishPetTask".into(),
            skill_id: Some("MelvorBase:Fishing".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:PetUnlocked",
                "Data": { "Pet": "Test:FishPet" }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:FishMegaSalmon".into(),
        MasteryGuildTask {
            id: "Test:FishMegaSalmon".into(),
            skill_id: Some("MelvorBase:Fishing".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": {
                    "Item": "Test:Trout",
                    "Statistic": "MelvorBase:FishingItemGained",
                    "Value": 1_000_000
                }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    c.astrology_bonuses_events.insert(
        "Test:AstroBonusOpen".into(),
        AstrologyBonusesEvent {
            id: "Test:AstroBonusOpen".into(),
            display_name: "Starlight Surge".into(),
            icon: String::new(),
            event_type: "Test".into(),
            chance: 0.25,
            bonuses: None,
            charges: 5,
            consumes_on: vec![],
            requirements: vec![],
        },
    );
    c.astrology_bonuses_events.insert(
        "Test:AstroBonusLocked".into(),
        AstrologyBonusesEvent {
            id: "Test:AstroBonusLocked".into(),
            display_name: "Locked Surge".into(),
            icon: String::new(),
            event_type: "Test".into(),
            chance: 0.25,
            bonuses: None,
            charges: 5,
            consumes_on: vec![],
            requirements: vec![req_level("MelvorBase:Astrology", 99)],
        },
    );
    for (nid, ntype) in [
        ("Test:Min1", "Minor"),
        ("Test:Min2", "Minor"),
        ("Test:Maj1", "Major"),
        ("Test:Maj2", "Major"),
    ] {
        c.astrology_nodes.insert(
            nid.into(),
            AstrologyNode {
                id: nid.into(),
                display_name: nid.into(),
                node_type: ntype.into(),
                description: None,
                bonuses: None,
                unlock_requirements: vec![],
            },
        );
    }
    c.astrology_constellations.insert(
        "Test:Zodiac".into(),
        AstrologyConstellation {
            id: "Test:Zodiac".into(),
            display_name: "Zodiac".into(),
            icon: String::new(),
            category: None,
            base_experience: 20.0,
            base_interval: 2000.0,
            base_knowledge: 10.0,
            minor_node_unlock_knowledge: vec![10, 20],
            minor_nodes: vec!["Test:Min1".into(), "Test:Min2".into()],
            minor_nodes_per_major_node: 1,
            major_nodes: vec!["Test:Maj1".into(), "Test:Maj2".into()],
            star_nodes: vec![],
            events: vec!["Test:AstroBonusOpen".into(), "Test:AstroBonusLocked".into()],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:Astro2Majors".into(),
        MasteryGuildTask {
            id: "Test:Astro2Majors".into(),
            skill_id: Some("MelvorBase:Astrology".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ValueStatistic",
                "Data": { "Statistic": "MelvorBase:AstrologyTotalMajorNodesUnlocked", "Value": 2 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:AstroImpossibleNodes".into(),
        MasteryGuildTask {
            id: "Test:AstroImpossibleNodes".into(),
            skill_id: Some("MelvorBase:Astrology".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ValueStatistic",
                "Data": { "Statistic": "MelvorBase:AstrologyTotalMajorNodesUnlocked", "Value": 99 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    c.mining_recipes.insert(
        "Test:IronRock".into(),
        MiningRecipe {
            id: "Test:IronRock".into(),
            display_name: "Iron Rock".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 2000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "Test:Ore".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            bar_item: Some("Test:Bar".into()),
            stone_item: None,
            essence_item: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:MineBars".into(),
        MasteryGuildTask {
            id: "Test:MineBars".into(),
            skill_id: Some("MelvorBase:Mining".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": { "Item": "Test:Bar", "Statistic": "MelvorBase:MiningItemGained", "Value": 10 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    let mut bar_shop = shop_unlock("Test:SuperheatPick", 10);
    bar_shop.provides.bonuses = Some(ModifierBundle {
        component: vec![comp_mod("MelvorBase:MiningAction", "BarItemChance", 0.25)],
        ..Default::default()
    });
    c.shop_purchases.insert(bar_shop.id.clone(), bar_shop);

    c.artisan_recipes.insert(
        "Test:MultiCraft".into(),
        ArtisanRecipe {
            id: "Test:MultiCraft".into(),
            skill_id: "MelvorBase:Crafting".into(),
            display_name: "Multi Craft".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 2000.0,
            steps: 1,
            ingredients: CostBundle::default(),
            products: vec![
                ChanceItemQty {
                    item_id: "Test:GemA".into(),
                    quantity: 1,
                    chance: 0.8,
                    is_collectable: false,
                },
                ChanceItemQty {
                    item_id: "Test:GemB".into(),
                    quantity: 2,
                    chance: 0.5,
                    is_collectable: false,
                },
            ],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:CraftMultiTask".into(),
        MasteryGuildTask {
            id: "Test:CraftMultiTask".into(),
            skill_id: Some("MelvorBase:Crafting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ArtisanCreateRecipe",
                "Data": { "Recipe": "Test:MultiCraft", "MaxProgress": 50 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.cooking_recipes.insert(
        "Test:MultiCook".into(),
        CookingRecipe {
            id: "Test:MultiCook".into(),
            display_name: "Multi Cook".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 2000.0,
            difficulty: 1.0,
            ingredients: CostBundle::default(),
            products: vec![
                ChanceItemQty {
                    item_id: "Test:MealA".into(),
                    quantity: 1,
                    chance: 0.5,
                    is_collectable: false,
                },
                ChanceItemQty {
                    item_id: "Test:MealB".into(),
                    quantity: 2,
                    chance: 0.5,
                    is_collectable: false,
                },
            ],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:CookMultiTask".into(),
        MasteryGuildTask {
            id: "Test:CookMultiTask".into(),
            skill_id: Some("MelvorBase:Cooking".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CookRecipe",
                "Data": { "Recipe": "Test:MultiCook", "MaxProgress": 50 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    let mut dbl_shop = shop_unlock("Test:DoubleBonus", 10);
    dbl_shop.provides.bonuses = Some(ModifierBundle {
        component: vec![
            comp_mod("MelvorBase:ArtisanAction", "DoublingChance", 0.25),
            comp_mod("MelvorBase:CookingAction", "DoublingChance", 0.25),
        ],
        ..Default::default()
    });
    c.shop_purchases.insert(dbl_shop.id.clone(), dbl_shop);

    let c = finalize_catalog(c);
    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 30);
    profile
        .shop_purchases
        .insert("Test:SuperheatPick".into(), 1);
    profile.shop_purchases.insert("Test:DoubleBonus".into(), 1);
    profile
        .mastery_guild_task_progress
        .entry("MelvorBase:Fishing".into())
        .or_default()
        .insert(
            "Test:FishTaskBase".into(),
            MasteryTaskProgress {
                progress: 10.0,
                completed: true,
                trigger_met: false,
            },
        );

    let tok = SimJobToken::new();

    let fish_rep = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile: profile.clone(),
            skill_id: "MelvorBase:Fishing".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &tok,
    )
    .expect("fishing mastery succeeds");
    assert!(
        fish_rep.all_ranks[0]
            .reward_summaries
            .iter()
            .any(|s| s.contains("5× Test:Salmon")),
        "expected item reward summary: {:?}",
        fish_rep.all_ranks[0].reward_summaries
    );
    assert!(
        fish_rep.all_ranks[0]
            .reward_summaries
            .iter()
            .any(|s| s.contains("500")),
        "expected currency reward summary"
    );
    let linked = fish_rep
        .all_tasks
        .iter()
        .find(|t| t.task_id == "Test:FishTaskLinked")
        .expect("linked task present");
    assert!(
        linked.current_progress >= 10.0,
        "linked task should inherit >=10 progress, got {}",
        linked.current_progress
    );
    let trig = fish_rep
        .all_tasks
        .iter()
        .find(|t| t.task_id == "Test:FishTriggerOnly")
        .expect("trigger task present");
    assert_eq!(trig.status, MasteryTaskStatus::ManualOrRng);
    assert_eq!(trig.title, "Catch a legendary secret fish");
    let pet_row = fish_rep
        .all_tasks
        .iter()
        .find(|t| t.task_id == "Test:FishPetTask")
        .expect("pet task present");
    assert!(
        pet_row.detail.contains("About 6931 XP for a 50% chance"),
        "expected <1M xp_50 detail, got: {}",
        pet_row.detail
    );
    let mega = fish_rep
        .all_tasks
        .iter()
        .find(|t| t.task_id == "Test:FishMegaSalmon")
        .expect("mega trout task present");
    assert_eq!(mega.status, MasteryTaskStatus::Ready);
    assert!(mega.progress_per_hour > 0.0);

    let astro_rep = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile: profile.clone(),
            skill_id: "MelvorBase:Astrology".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &tok,
    )
    .expect("astrology mastery succeeds");
    let maj2 = astro_rep
        .all_tasks
        .iter()
        .find(|t| t.task_id == "Test:Astro2Majors")
        .expect("2 majors task present");
    assert_eq!(maj2.status, MasteryTaskStatus::Ready);
    let imp = astro_rep
        .all_tasks
        .iter()
        .find(|t| t.task_id == "Test:AstroImpossibleNodes")
        .expect("impossible task present");
    assert_eq!(imp.status, MasteryTaskStatus::Locked);

    let mine_rep = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile: profile.clone(),
            skill_id: "MelvorBase:Mining".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &tok,
    )
    .expect("mining mastery succeeds");
    assert!(
        mine_rep
            .all_tasks
            .iter()
            .any(|t| t.task_id == "Test:MineBars" && t.status == MasteryTaskStatus::Ready)
    );

    for (sid, tid) in [
        ("MelvorBase:Crafting", "Test:CraftMultiTask"),
        ("MelvorBase:Cooking", "Test:CookMultiTask"),
    ] {
        let rep = plan_mastery_rush(
            &c,
            &MasteryRushRequest {
                profile: profile.clone(),
                skill_id: sid.into(),
                target_rank_id: None,
                use_bank_stock: true,
                include_locked: true,
                min_thieving_success_chance: None,
            },
            None,
            &tok,
        )
        .expect("multi-product mastery succeeds");
        let row = rep
            .all_tasks
            .iter()
            .find(|t| t.task_id == tid)
            .expect("task present");
        assert_eq!(row.status, MasteryTaskStatus::Ready);
        assert!(row.progress_per_hour > 0.0);
    }
}

#[test]
fn mastery_combat_dungeons_magic_spells_effects_and_matchup_diagnostics() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    set_typed_combat_slots(&mut c);
    c.currencies.insert(PRAYER_PTS.into(), currency(PRAYER_PTS));
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    for sid in [
        "MelvorBase:Magic",
        "MelvorBase:Strength",
        "MelvorBase:Slayer",
    ] {
        add_rank(&mut c, sid, &format!("Test:Rank_{sid}"), 50.0);
    }

    c.items.insert(
        "Test:AirRune".into(),
        item("Test:AirRune", 1, Default::default()),
    );
    let staff = weapon_item(
        "Test:AirStaff",
        50,
        "MelvorBase:Staff",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:AttackInterval".into(), 2200.0),
            ("MelvorBase:MagicAttackBonus".into(), 40.0),
            ("MelvorBase:MagicStrengthBonus".into(), 20.0),
        ]),
        None,
        None,
    );
    let effect_bow = item(
        "Test:PoisonBow",
        50,
        ItemCapabilities {
            equipment: Some(EquipmentCapability {
                equipment_type: "MelvorBase:Weapon".into(),
                occupies_slots: vec!["MelvorBase:Weapon".into()],
                requirements: vec![],
                stats: CombatStatsBlock {
                    stats: BTreeMap::from([
                        ("MelvorBase:AttackInterval".into(), 2200.0),
                        ("MelvorBase:RangedAttackBonus".into(), 40.0),
                        ("MelvorBase:RangedStrengthBonus".into(), 20.0),
                    ]),
                    ..Default::default()
                },
                bonuses: Some(ModifierBundle {
                    combat_effect: vec![json!({
                        "Character": { "Component": "Player" },
                        "Chance": 0.5,
                        "Modifier": {
                            "AppliesTo": "Target",
                            "Effect": { "Data": { "Effect": "Test:PoisonEffect" } }
                        }
                    })],
                    ..Default::default()
                }),
                can_equip_quantity: false,
                attacks: vec![AttackChance {
                    attack_id: "Test:VenomShot".into(),
                    chance: 0.5,
                }],
                ammo_type: None,
                consumes_on: vec![],
            }),
            weapon: Some(WeaponCapability {
                weapon_type: "MelvorBase:Bow".into(),
                damage_type: "MelvorBase:Normal".into(),
                elements: vec![],
                required_ammo_type: None,
            }),
            ..Default::default()
        },
    );
    c.attacks.insert(
        "Test:VenomShot".into(),
        Attack {
            id: "Test:VenomShot".into(),
            display_name: "Venom Shot".into(),
            damage_type: None,
            hits: vec![],
            is_avoidable: true,
            pre_hit_effects: vec![],
            on_hit_effects: vec![json!({
                "AppliesTo": "Target",
                "Chance": 1.0,
                "Effect": { "Data": { "Effect": "Test:PoisonEffect" } }
            })],
        },
    );
    let melee_sword = weapon_item(
        "Test:Sword",
        20,
        "MelvorBase:Melee",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:AttackInterval".into(), 2200.0),
            ("MelvorBase:StabAttackBonus".into(), 40.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 20.0),
        ]),
        None,
        None,
    );
    let shark = food_item("Test:MagShark", 10, 200, None);
    for it in [staff, effect_bow, melee_sword, shark] {
        c.items.insert(it.id.clone(), it);
    }

    let make_spell = |id: &str, max_hit: f64| MagicSpell {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        book: "Test:Standard".into(),
        element: "MelvorBase:Air".into(),
        stats: CombatStatsBlock {
            stats: BTreeMap::from([("MelvorBase:MagicBaseMaxHit".into(), max_hit)]),
            ..Default::default()
        },
        rune_costs: vec![ItemQty {
            item_id: "Test:AirRune".into(),
            quantity: 1,
        }],
        unlock_requirements: vec![],
        attack_override: None,
    };
    c.magic_spells
        .insert("Test:WeakBolt".into(), make_spell("Test:WeakBolt", 10.0));
    c.magic_spells.insert(
        "Test:StrongBlast".into(),
        make_spell("Test:StrongBlast", 45.0),
    );

    c.prayer_slots.insert(
        "MelvorBase:PrayerSlot1".into(),
        PrayerSlot {
            id: "MelvorBase:PrayerSlot1".into(),
            fits_type: "MelvorBase:CombatPrayer".into(),
            unlock_requirements: vec![],
        },
    );
    c.prayers.insert(
        "Test:HighPrayer".into(),
        Prayer {
            id: "Test:HighPrayer".into(),
            display_name: "High Prayer".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:CombatPrayer".into(),
            cost: CurrencyQty {
                currency_id: PRAYER_PTS.into(),
                quantity: 5,
            },
            bonuses: None,
            consumes_on: None,
            unlock_requirements: vec![],
        },
    );

    // Safe enemy that deals negligible damage (never triggers Auto-Eat with 400 HP & 40% threshold)
    // + High-evasion enemy (<25% accuracy -> matchup.rs L418)
    // + High-ward enemy (SingleHitDamage blocked by armour/ward -> matchup.rs L397)
    // + Lethal enemy + Unlocked Dungeon + Locked Dungeon (same boss -> gates.clear())
    let safe_mob = enemy("Test:SafeMob", 40, 1, 1, 0.0, 3_600_000.0);
    let mut evasive_mob = enemy("Test:EvasiveMob", 100, 1, 1, 0.0, 3_600_000.0);
    evasive_mob
        .stats
        .stats
        .insert("MelvorBase:MagicDefenceBonus".into(), 5000.0);
    evasive_mob.levels.insert("MelvorBase:Defence".into(), 99);
    let mut ward_mob = enemy("Test:WardMob", 500, 1, 1, 0.0, 3_600_000.0);
    ward_mob
        .stats
        .stats
        .insert("MelvorBase:Armour".into(), 500.0);
    ward_mob
        .stats
        .protection_ratings
        .insert("MelvorBase:Normal".into(), 500.0);
    ward_mob
        .stats
        .stats
        .insert("MelvorBase:DamageReduction".into(), 0.90);
    let lethal_mob = enemy("Test:LethalMob", 50, 99, 99, 500.0, 2000.0);
    let dung_boss = enemy("Test:DungBoss", 25, 1, 1, 0.0, 3000.0);
    for e in [safe_mob, evasive_mob, ward_mob, lethal_mob, dung_boss] {
        c.enemies.insert(e.id.clone(), e);
    }
    c.combat_areas.insert(
        "Test:SafeArea".into(),
        combat_area(
            "Test:SafeArea",
            vec!["Test:SafeMob", "Test:EvasiveMob", "Test:WardMob"],
            0,
        ),
    );
    c.combat_areas.insert(
        "Test:LethalArea".into(),
        combat_area("Test:LethalArea", vec!["Test:LethalMob"], 0),
    );
    c.dungeons.insert(
        "Test:OpenDungeon".into(),
        dungeon(
            "Test:OpenDungeon",
            vec!["Test:DungBoss"],
            0,
            DropPool::default(),
        ),
    );
    let mut locked_d = dungeon(
        "Test:LockedDungeon",
        vec!["Test:DungBoss"],
        0,
        DropPool::default(),
    );
    locked_d
        .unlock_requirements
        .push(req_level("MelvorBase:Magic", 99));
    c.dungeons.insert(locked_d.id.clone(), locked_d);
    c.slayer_masters.insert(
        "Test:DeadlyMaster".into(),
        slayer_master("Test:DeadlyMaster", vec!["Test:LethalArea"], vec![]),
    );

    c.mastery_guild_tasks.insert(
        "Test:MagKillTime".into(),
        MasteryGuildTask {
            id: "Test:MagKillTime".into(),
            skill_id: Some("MelvorBase:Magic".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemyTime",
                "Data": {
                    "Enemy": "Test:SafeMob",
                    "MaxTime": 1,
                    "MaxProgress": 1,
                    "Conditions": [
                        { "Type": "MelvorBase:EnemyCombatLevelCondition", "Data": { "MaxCombatLevel": 99 } },
                        { "Type": "MelvorBase:UnknownCond", "Data": {} }
                    ]
                }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:MagPrayerCost".into(),
        MasteryGuildTask {
            id: "Test:MagPrayerCost".into(),
            skill_id: Some("MelvorBase:Magic".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatDamageEnemy",
                "Data": {
                    "Enemy": "Test:SafeMob",
                    "MaxProgress": 100,
                    "Conditions": [
                        { "Type": "MelvorBase:TotalPrayerCostActive", "Data": { "MinBaseTotalCost": 4 } }
                    ]
                }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    for (tid, gtype) in [
        ("Test:MagWard", "MelvorBase:CombatDamageNegatedByWard"),
        ("Test:MagAutoEat", "MelvorBase:CombatHealFromAutoEat"),
        ("Test:MagSteal", "MelvorBase:CombatStealHitpoints"),
        ("Test:MagSpendPray", "MelvorBase:SpendPrayerCurrency"),
    ] {
        c.mastery_guild_tasks.insert(
            tid.into(),
            MasteryGuildTask {
                id: tid.into(),
                skill_id: Some("MelvorBase:Magic".into()),
                category: "easy".into(),
                custom_description: None,
                goal: Some(json!({
                    "Type": gtype,
                    "Data": { "Enemy": "Test:SafeMob", "MaxProgress": 10 }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
    }
    // High-accuracy single-hit blocked by Ward (matchup.rs L397) + <25% accuracy DamageEnemy (L418)
    c.mastery_guild_tasks.insert(
        "Test:MagSingleHitWard".into(),
        MasteryGuildTask {
            id: "Test:MagSingleHitWard".into(),
            skill_id: Some("MelvorBase:Magic".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatSingleHitDamage",
                "Data": { "Enemy": "Test:WardMob", "MinDamage": 12, "MaxProgress": 1 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:MagLowAcc".into(),
        MasteryGuildTask {
            id: "Test:MagLowAcc".into(),
            skill_id: Some("MelvorBase:Magic".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatDamageEnemy",
                "Data": { "Enemy": "Test:EvasiveMob", "MaxProgress": 1_000_000 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:MagDungGate".into(),
        MasteryGuildTask {
            id: "Test:MagDungGate".into(),
            skill_id: Some("MelvorBase:Magic".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": {
                    "Enemy": "Test:DungBoss",
                    "MaxProgress": 5,
                    "Conditions": [
                        { "Type": "MelvorBase:EnemyCombatLevelCondition", "Data": { "MinCombatLevel": 500 } }
                    ]
                }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    c.mastery_guild_tasks.insert(
        "Test:StrDone".into(),
        MasteryGuildTask {
            id: "Test:StrDone".into(),
            skill_id: Some("MelvorBase:Strength".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatApplyEffect",
                "Data": { "Effect": "Test:PoisonEffect", "MaxProgress": 5 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:StrRangedEffect".into(),
        MasteryGuildTask {
            id: "Test:StrRangedEffect".into(),
            skill_id: Some("MelvorBase:Strength".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatApplyEffect",
                "Data": {
                    "PlayerCombatStyle": "MelvorBase:Ranged",
                    "Effect": "Test:PoisonEffect",
                    "MaxProgress": 5
                }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    c.mastery_guild_tasks.insert(
        "Test:SlayerDeadly".into(),
        MasteryGuildTask {
            id: "Test:SlayerDeadly".into(),
            skill_id: Some("MelvorBase:Slayer".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": {
                    "MaxProgress": 5,
                    "Conditions": [
                        { "Type": "MelvorBase:FightingSlayerTask", "Data": {} }
                    ]
                }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 40);
    profile.set_skill_level("MelvorBase:Defence", 99);
    profile.set_skill_level("MelvorBase:Hitpoints", 99);
    add_autoeat_tier(&mut c, &mut profile, 0.40, 0.80);
    profile.owned_pool.set_currency(PRAYER_PTS, 10_000);
    for id in ["Test:AirStaff", "Test:PoisonBow", "Test:Sword"] {
        profile.owned_pool.owned_items.insert(id.into());
    }
    profile
        .owned_pool
        .bank_quantities
        .insert("Test:AirRune".into(), 10_000);
    profile
        .owned_pool
        .consumable_quantities
        .insert("Test:AirRune".into(), 10_000);
    profile
        .owned_pool
        .bank_quantities
        .insert("Test:MagShark".into(), 10_000);
    profile
        .owned_pool
        .consumable_quantities
        .insert("Test:MagShark".into(), 10_000);
    let mut base_lo = SkillLoadout::default();
    base_lo.food = Some(ConsumableSlotConfig::new(
        "Test:MagShark",
        DepletionMode::Deplete,
    ));
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), base_lo);
    let c = finalize_catalog(c);
    profile
        .mastery_guild_task_progress
        .entry("MelvorBase:Strength".into())
        .or_default()
        .insert(
            "Test:StrDone".into(),
            MasteryTaskProgress {
                progress: 5.0,
                completed: true,
                trigger_met: false,
            },
        );

    let tok = SimJobToken::new();

    let mag_rep = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile: profile.clone(),
            skill_id: "MelvorBase:Magic".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &tok,
    )
    .expect("magic mastery succeeds");
    assert!(
        mag_rep
            .all_tasks
            .iter()
            .any(|t| t.task_id == "Test:MagKillTime" && t.title.contains("≤99")),
        "expected ≤99 bound in title: {:?}",
        mag_rep
            .all_tasks
            .iter()
            .map(|t| (&t.task_id, &t.title, &t.detail))
            .collect::<Vec<_>>()
    );
    assert!(
        mag_rep
            .all_tasks
            .iter()
            .any(|t| t.task_id == "Test:MagWard" && t.detail.contains("base Ward")),
        "MagWard mismatch, tasks={:?}",
        mag_rep
            .all_tasks
            .iter()
            .map(|t| (&t.task_id, t.status, &t.detail))
            .collect::<Vec<_>>()
    );
    assert!(
        mag_rep
            .all_tasks
            .iter()
            .any(|t| t.task_id == "Test:MagAutoEat" && t.detail.contains("Auto-Eat")),
        "MagAutoEat mismatch: {:?}",
        mag_rep
            .all_tasks
            .iter()
            .find(|t| t.task_id == "Test:MagAutoEat")
            .map(|t| (t.status, &t.detail))
    );
    assert!(
        mag_rep
            .all_tasks
            .iter()
            .any(|t| t.task_id == "Test:MagSteal" && t.detail.contains("Lifesteal"))
    );
    assert!(
        mag_rep
            .all_tasks
            .iter()
            .any(|t| t.task_id == "Test:MagSpendPray" && t.detail.contains("active prayers"))
    );
    assert!(
        mag_rep
            .all_tasks
            .iter()
            .any(|t| t.task_id == "Test:MagSingleHitWard" && t.detail.contains("armour or Ward")),
        "MagSingleHitWard mismatch: {:?}",
        mag_rep
            .all_tasks
            .iter()
            .find(|t| t.task_id == "Test:MagSingleHitWard")
            .map(|t| (t.status, &t.detail))
    );
    assert!(
        mag_rep
            .all_tasks
            .iter()
            .any(|t| t.task_id == "Test:MagLowAcc"),
    );

    let str_rep = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile: profile.clone(),
            skill_id: "MelvorBase:Strength".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &tok,
    )
    .expect("strength mastery succeeds");
    assert!(
        str_rep
            .all_tasks
            .iter()
            .any(|t| t.task_id == "Test:StrRangedEffect")
    );

    let sl_rep = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile: profile.clone(),
            skill_id: "MelvorBase:Slayer".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &tok,
    )
    .expect("slayer mastery succeeds");
    let sl_task = sl_rep
        .all_tasks
        .iter()
        .find(|t| t.task_id == "Test:SlayerDeadly")
        .expect("slayer task present");
    assert_eq!(sl_task.status, MasteryTaskStatus::Locked);

    let cancel_tok = SimJobToken::new();
    cancel_tok.cancel();
    let cancelled = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile,
            skill_id: "MelvorBase:Magic".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &cancel_tok,
    );
    assert!(matches!(cancelled, Err(SimError::Cancelled)));
}

#[test]
fn mastery_supplies_pack_change_and_wave1a_combat_pilot_death_repro() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    set_typed_combat_slots(&mut c);
    c.skills.insert(
        "MelvorBase:Crafting".into(),
        skill("MelvorBase:Crafting", "Crafting", false),
    );
    c.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    add_rank(&mut c, "MelvorBase:Crafting", "Test:CraftRank1", 50.0);

    for (id, sell) in [
        ("Test:PackMat", 5),
        ("Test:BonusMat", 5),
        ("Test:PackCraft", 50),
        ("Test:FragileMat", 5),
        ("Test:FragileCraft", 50),
        ("Test:GpLog", 500),
    ] {
        c.items
            .insert(id.into(), item(id, sell, Default::default()));
    }
    c.woodcutting_recipes.insert(
        "Test:CutGpLog".into(),
        WoodcuttingRecipe {
            id: "Test:CutGpLog".into(),
            display_name: "Cut GP Log".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            base_max_health: 1,
            product: ItemQty {
                item_id: "Test:GpLog".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut pack = shop_unlock("Test:MatPack", 20);
    pack.allow_bulk_purchase = true;
    pack.default_buy_limit = 0;
    pack.provides.items.push(ItemQty {
        item_id: "Test:PackMat".into(),
        quantity: 5,
    });
    pack.provides.items.push(ItemQty {
        item_id: "Test:BonusMat".into(),
        quantity: 3,
    });
    c.shop_purchases.insert(pack.id.clone(), pack);

    c.artisan_recipes.insert(
        "Test:MakePackCraft".into(),
        ArtisanRecipe {
            id: "Test:MakePackCraft".into(),
            skill_id: "MelvorBase:Crafting".into(),
            display_name: "Make Pack Craft".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 1500.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "Test:PackMat".into(),
                    quantity: 3,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "Test:PackCraft".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:PackTask".into(),
        MasteryGuildTask {
            id: "Test:PackTask".into(),
            skill_id: Some("MelvorBase:Crafting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ArtisanCreateRecipe",
                "Data": { "Recipe": "Test:MakePackCraft", "MaxProgress": 5 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    // Wave 1A edge-case repro for `mastery/supplies.rs` L1005-L1012:
    // `Test:FragileMat` has TWO unlocked sources:
    //  (a) Fast CombatDrop from `Test:GlassKiller` — non-lethal single hit (~45 dmg vs 160 HP
    //      Auto-Eat safe threshold), with 8 finite bank food (`DepletionMode::Deplete`, no food
    //      resupply). A short probe survives cleanly so `route()` picks `GlassKiller` as much
    //      faster than Woodcutting, BUT during the full `pilot` trial for 120 units (at 15% drop
    //      chance -> ~800 kills!) the 8 food run out and the player DIES at L1004-L1007!
    //  (b) Slow, 100%-safe Woodcutting source (`Test:SafeCutFragile`, 300s/unit).
    let sword = weapon_item(
        "Test:QuickSword",
        10,
        "MelvorBase:Melee",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:AttackInterval".into(), 1800.0),
            ("MelvorBase:StabAttackBonus".into(), 80.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 60.0),
        ]),
        None,
        None,
    );
    let scarce_food = food_item("Test:ScarceSnack", 10, 120, None);
    c.items.insert(sword.id.clone(), sword);
    c.items.insert(scarce_food.id.clone(), scarce_food);

    let mut killer = enemy("Test:GlassKiller", 40, 80, 20, 15.0, 2000.0);
    killer.drops.item_tables.push(mi2_data::DropTable {
        chance: 0.20,
        table: vec![WeightedItemDrop {
            item_id: "Test:FragileMat".into(),
            weight: 1.0,
            min_quantity: 1,
            max_quantity: 1,
        }],
    });
    c.enemies.insert(killer.id.clone(), killer);
    c.combat_areas.insert(
        "Test:RiskyArea".into(),
        combat_area("Test:RiskyArea", vec!["Test:GlassKiller"], 0),
    );
    // Slow safe Woodcutting source (300s/unit so GlassKiller beats it on probe speed!)
    c.woodcutting_recipes.insert(
        "Test:SafeCutFragile".into(),
        WoodcuttingRecipe {
            id: "Test:SafeCutFragile".into(),
            display_name: "Safe Cut Fragile".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 300_000.0,
            base_max_health: 1,
            product: ItemQty {
                item_id: "Test:FragileMat".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.artisan_recipes.insert(
        "Test:MakeFragile".into(),
        ArtisanRecipe {
            id: "Test:MakeFragile".into(),
            skill_id: "MelvorBase:Crafting".into(),
            display_name: "Make Fragile".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 1500.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "Test:FragileMat".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "Test:FragileCraft".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:FragileTask".into(),
        MasteryGuildTask {
            id: "Test:FragileTask".into(),
            skill_id: Some("MelvorBase:Crafting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ArtisanCreateRecipe",
                "Data": { "Recipe": "Test:MakeFragile", "MaxProgress": 120 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 30);
    profile.set_skill_level("MelvorBase:Hitpoints", 40);
    profile.set_skill_level("MelvorBase:Defence", 1);
    add_autoeat_tier(&mut c, &mut profile, 0.40, 0.80);
    profile.owned_pool.set_currency(GP, 50_000);
    profile
        .owned_pool
        .owned_items
        .insert("Test:QuickSword".into());
    profile
        .owned_pool
        .bank_quantities
        .insert("Test:ScarceSnack".into(), 8);
    profile
        .owned_pool
        .consumable_quantities
        .insert("Test:ScarceSnack".into(), 8);
    let mut clo = SkillLoadout::default();
    clo.equipment
        .insert("MelvorBase:Weapon".into(), "Test:QuickSword".into());
    clo.food = Some(ConsumableSlotConfig::new(
        "Test:ScarceSnack",
        DepletionMode::Deplete,
    ));
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), clo);
    let c = finalize_catalog(c);

    let rep = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile: profile.clone(),
            skill_id: "MelvorBase:Crafting".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .expect("mastery supplies run succeeds");

    let pack_row = rep
        .all_tasks
        .iter()
        .find(|t| t.task_id == "Test:PackTask")
        .expect("PackTask present");
    assert_eq!(
        pack_row.status,
        MasteryTaskStatus::Ready,
        "PackTask lock_reason={:?} detail={}",
        pack_row.lock_reason,
        pack_row.detail
    );
    assert!(pack_row.estimated_hours > 0.0);

    // Regression for `mastery/supplies.rs`: when `route()` selects the faster
    // `CombatDrop(Test:GlassKiller)` and the player dies after exhausting finite
    // bank food during the `pilot` trial, `supply()` retries with `avoided_sources`
    // and falls back to the unlocked safe `Woodcutting: Safe Cut Fragile` source.
    let fragile_row = rep
        .all_tasks
        .iter()
        .find(|t| t.task_id == "Test:FragileTask")
        .expect("FragileTask present");
    assert_eq!(
        fragile_row.status,
        MasteryTaskStatus::Ready,
        "expected unsafe combat pilot death to fall back to Safe Cut Fragile, lock_reason={:?}",
        fragile_row.lock_reason
    );
    assert!(
        fragile_row
            .prep_steps
            .iter()
            .any(|s| s.source_label.contains("Safe Cut Fragile")),
        "fallback must use Safe Cut Fragile, got: {:?}",
        fragile_row.prep_steps
    );
    assert!(
        !fragile_row
            .prep_steps
            .iter()
            .any(|s| s.source_label.contains("GlassKiller")),
        "fallback must exclude unsafe GlassKiller, got: {:?}",
        fragile_row.prep_steps
    );

    // Control check: removing the risky combat area produces the exact same safe route & hours.
    let mut safe_cat = c.clone();
    safe_cat.combat_areas.remove("Test:RiskyArea");
    safe_cat.enemies.remove("Test:GlassKiller");
    let safe_cat = finalize_catalog(safe_cat);
    let safe_rep = plan_mastery_rush(
        &safe_cat,
        &MasteryRushRequest {
            profile: profile.clone(),
            skill_id: "MelvorBase:Crafting".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .expect("safe control mastery run succeeds");
    let safe_fragile = safe_rep
        .all_tasks
        .iter()
        .find(|t| t.task_id == "Test:FragileTask")
        .expect("control FragileTask present");
    assert_eq!(safe_fragile.status, MasteryTaskStatus::Ready);
    assert!(
        (fragile_row.estimated_hours - safe_fragile.estimated_hours).abs() < 1e-6,
        "fallback hours {} must match safe control hours {}",
        fragile_row.estimated_hours,
        safe_fragile.estimated_hours
    );
    assert!(
        safe_fragile
            .prep_steps
            .iter()
            .any(|s| s.source_label.contains("Safe Cut Fragile")),
        "control must use Safe Cut Fragile, got: {:?}",
        safe_fragile.prep_steps
    );

    // Negative control: removing `Test:SafeCutFragile` leaves only the unsafe combat drop,
    // so `Test:FragileTask` must remain `Locked`.
    let mut unsafe_only_cat = c.clone();
    unsafe_only_cat
        .woodcutting_recipes
        .remove("Test:SafeCutFragile");
    let unsafe_only_cat = finalize_catalog(unsafe_only_cat);
    let unsafe_only_rep = plan_mastery_rush(
        &unsafe_only_cat,
        &MasteryRushRequest {
            profile,
            skill_id: "MelvorBase:Crafting".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .expect("unsafe-only mastery run succeeds");
    let unsafe_only_fragile = unsafe_only_rep
        .all_tasks
        .iter()
        .find(|t| t.task_id == "Test:FragileTask")
        .expect("unsafe-only FragileTask present");
    assert_eq!(
        unsafe_only_fragile.status,
        MasteryTaskStatus::Locked,
        "without safe fallback, unsafe combat source must lock the task"
    );
    assert!(
        unsafe_only_fragile
            .lock_reason
            .as_deref()
            .is_some_and(|r| r.contains("No supply route completed the required batch")),
        "unexpected lock reason: {:?}",
        unsafe_only_fragile.lock_reason
    );
}

#[test]
fn mastery_hunting_discoveries_edge_cases() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Hunting".into(),
        skill("MelvorBase:Hunting", "Hunting", false),
    );
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    add_rank(&mut c, "MelvorBase:Hunting", "Test:HuntRank", 50.0);

    c.items.insert(
        "Test:Pelt".into(),
        item("Test:Pelt", 10, Default::default()),
    );
    c.items.insert(
        "Test:RelicTooth".into(),
        item("Test:RelicTooth", 50, Default::default()),
    );
    c.hunting_animal_species.insert(
        "Test:CommonSp".into(),
        HuntingAnimalSpecies {
            id: "Test:CommonSp".into(),
            display_name: "Common Deer".into(),
            icon: String::new(),
            extra_products: vec![ChanceItemQty {
                item_id: "Test:RelicTooth".into(),
                quantity: 1,
                chance: 0.5,
                is_collectable: true,
            }],
            requirements: vec![],
        },
    );
    c.hunting_animal_species.insert(
        "Test:UltraRareSp".into(),
        HuntingAnimalSpecies {
            id: "Test:UltraRareSp".into(),
            display_name: "Ultra Rare".into(),
            icon: String::new(),
            extra_products: vec![],
            requirements: vec![],
        },
    );
    c.hunting_animals.insert(
        "Test:Deer".into(),
        HuntingAnimal {
            id: "Test:Deer".into(),
            display_name: "Deer".into(),
            icon: String::new(),
            location: "Test:Forest".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: None,
            base_experience: 20.0,
            log_to_journal: true,
            base_journal_tracking_experience: 10.0,
            base_journal_trapping_experience: 10.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.0,
            base_max_track_interval: 1000.0,
            base_min_trap_interval: 1000.0,
            base_max_trap_interval: 1000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![ChanceItemQty {
                item_id: "Test:Pelt".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            surveying_products: vec![],
            rare_species: vec![
                WeightedSpeciesRef {
                    species_id: "Test:CommonSp".into(),
                    weight: 1000.0,
                },
                WeightedSpeciesRef {
                    species_id: "Test:MissingSp".into(),
                    weight: 1.0,
                },
                WeightedSpeciesRef {
                    species_id: "Test:UltraRareSp".into(),
                    weight: 1e-8,
                },
            ],
            base_rare_species_chance: 0.5,
            enable_trapless: true,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.mastery_guild_tasks.insert(
        "Test:HuntMissingThresh".into(),
        MasteryGuildTask {
            id: "Test:HuntMissingThresh".into(),
            skill_id: Some("MelvorBase:Hunting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:HuntingUniqueRareSpeciesFound",
                "Data": {}
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:HuntDiscoverSp".into(),
        MasteryGuildTask {
            id: "Test:HuntDiscoverSp".into(),
            skill_id: Some("MelvorBase:Hunting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:HuntingUniqueRareSpeciesFound",
                "Data": { "Count": 1 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:HuntDiscoverItem".into(),
        MasteryGuildTask {
            id: "Test:HuntDiscoverItem".into(),
            skill_id: Some("MelvorBase:Hunting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:HuntingUniqueCollectablesFound",
                "Data": { "Count": 1 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    let c = finalize_catalog(c);
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hunting", 20);

    let rep = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile,
            skill_id: "MelvorBase:Hunting".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .expect("hunting discoveries mastery succeeds");
    assert!(
        rep.all_tasks
            .iter()
            .any(|t| t.task_id == "Test:HuntDiscoverSp" && t.status == MasteryTaskStatus::Ready),
        "hunting tasks={:?}",
        rep.all_tasks
            .iter()
            .map(|t| (&t.task_id, t.status, &t.detail))
            .collect::<Vec<_>>()
    );
    assert!(
        rep.all_tasks
            .iter()
            .any(|t| t.task_id == "Test:HuntDiscoverItem" && t.status == MasteryTaskStatus::Ready)
    );
}

// ============================================================================
// 3. OPTIMIZER: COUPLED 1H RANGED+OFFHAND+AMMO, DEF SEEDS, DIFFS & DUNGEON WAVE
// ============================================================================

#[test]
fn optimizer_coupled_1h_ranged_offhand_ammo_def_seeds_toolbelt_and_dungeon() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    set_typed_combat_slots(&mut c);
    c.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    c.toolbelt_slots.insert(
        "Test:TbSlot".into(),
        ToolbeltSlot {
            id: "Test:TbSlot".into(),
            display_name: "Charm Slot".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            fits_type: "Test:Charm".into(),
            unlock_requirements: vec![],
        },
    );

    let xbow_1h = weapon_item(
        "Test:Crossbow1H",
        100,
        "MelvorBase:Bow",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:AttackInterval".into(), 2000.0),
            ("MelvorBase:RangedAttackBonus".into(), 80.0),
            ("MelvorBase:RangedStrengthBonus".into(), 70.0),
        ]),
        Some("Bolt"),
        None,
    );
    let bolt = ammo_item("Test:SteelBolt", 5, "Bolt", 60.0);
    let ranged_shield = armor_item(
        "Test:RangedShield",
        50,
        "MelvorBase:Offhand",
        BTreeMap::from([
            ("MelvorBase:RangedAttackBonus".into(), 30.0),
            ("MelvorBase:StabDefenceBonus".into(), 25.0),
            ("MelvorBase:DamageReduction".into(), 0.15),
        ]),
        None,
    );
    let def_halberd_2h = weapon_item(
        "Test:DefHalberd2H",
        50,
        "MelvorBase:Melee",
        vec!["MelvorBase:Weapon", "MelvorBase:Offhand"],
        BTreeMap::from([
            ("MelvorBase:AttackInterval".into(), 3000.0),
            ("MelvorBase:StabAttackBonus".into(), 10.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 10.0),
            ("MelvorBase:StabDefenceBonus".into(), 500.0),
            ("MelvorBase:DamageReduction".into(), 0.60),
        ]),
        None,
        None,
    );
    let def_mace_1h = weapon_item(
        "Test:DefMace1H",
        30,
        "MelvorBase:Melee",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:AttackInterval".into(), 2500.0),
            ("MelvorBase:StabAttackBonus".into(), 35.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 35.0),
            ("MelvorBase:StabDefenceBonus".into(), 100.0),
            ("MelvorBase:DamageReduction".into(), 0.25),
        ]),
        None,
        None,
    );
    let food = food_item("Test:Lob", 10, 120, None);
    let make_charm = |id: &str, bonus: f64| {
        item(
            id,
            10,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "Test:Charm".into(),
                    bonuses: Some(ModifierBundle {
                        component: vec![comp_mod(
                            "MelvorBase:WoodcuttingAction",
                            "PercentInterval",
                            bonus,
                        )],
                        ..Default::default()
                    }),
                    requirements: vec![],
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:OnAction".into(),
                        data: json!({}),
                    }],
                }),
                ..Default::default()
            },
        )
    };
    let charm_weak = make_charm("Test:CharmWeak", -0.05);
    let charm_strong = make_charm("Test:CharmStrong", -0.35);

    c.items.insert(
        "Test:OakLog".into(),
        item("Test:OakLog", 20, Default::default()),
    );
    c.woodcutting_recipes.insert(
        "Test:CutOak".into(),
        WoodcuttingRecipe {
            id: "Test:CutOak".into(),
            display_name: "Cut Oak".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 2000.0,
            base_max_health: 1,
            product: ItemQty {
                item_id: "Test:OakLog".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    for it in [
        xbow_1h,
        bolt,
        ranged_shield,
        def_halberd_2h,
        def_mace_1h,
        food,
        charm_weak,
        charm_strong,
    ] {
        c.items.insert(it.id.clone(), it);
    }

    let mut target = enemy("Test:Target", 80, 10, 10, 10.0, 2600.0);
    target.drops.fixed_currencies.push(CurrencyRange {
        currency_id: GP.into(),
        min_quantity: 50,
        max_quantity: 50,
    });
    c.enemies.insert(target.id.clone(), target);
    c.combat_areas.insert(
        "Test:Field".into(),
        combat_area("Test:Field", vec!["Test:Target"], 0),
    );
    c.dungeons.insert(
        "Test:BrokenDungeon".into(),
        Dungeon {
            id: "Test:BrokenDungeon".into(),
            display_name: "Broken Dungeon".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            waves: vec![DungeonWave {
                count: 1,
                enemies: vec![DungeonWaveEnemy {
                    enemy_id: "Test:NoSuchEnemy".into(),
                    weight: 0.0,
                }],
            }],
            rewards: DropPool::default(),
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 50);
    add_autoeat_tier(&mut c, &mut profile, 0.40, 0.80);
    for id in [
        "Test:Crossbow1H",
        "Test:RangedShield",
        "Test:DefHalberd2H",
        "Test:DefMace1H",
    ] {
        profile.owned_pool.owned_items.insert(id.into());
    }
    for (id, qty) in [
        ("Test:SteelBolt", 5000_u64),
        ("Test:Lob", 5000),
        ("Test:CharmWeak", 5000),
        ("Test:CharmStrong", 5000),
    ] {
        profile.owned_pool.bank_quantities.insert(id.into(), qty);
        profile
            .owned_pool
            .consumable_quantities
            .insert(id.into(), qty);
    }

    let c = finalize_catalog(c);

    let mut base_combat = SkillLoadout::default();
    base_combat
        .equipment
        .insert("MelvorBase:Weapon".into(), "Test:DefMace1H".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), base_combat);

    let res = auto_equip_best_owned(
        &c,
        &profile,
        &AutoEquipTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "Test:Target".into(),
            area_id: "Test:Field".into(),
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
        Some("Test:Crossbow1H"),
        "expected optimizer to select 1H Crossbow + RangedShield + SteelBolt, got: {:?}",
        res.recommended_loadout.equipment
    );
    assert_eq!(
        res.recommended_loadout
            .equipment
            .get("MelvorBase:Offhand")
            .map(String::as_str),
        Some("Test:RangedShield")
    );
    assert_eq!(
        res.recommended_loadout
            .equipment
            .get("MelvorBase:Ammo")
            .map(String::as_str),
        Some("Test:SteelBolt")
    );
    assert!(res.recommended_xp_per_hr > res.baseline_xp_per_hr);

    let mut prof_no_oh = profile.clone();
    prof_no_oh
        .owned_pool
        .owned_items
        .remove("Test:RangedShield");
    prof_no_oh
        .owned_pool
        .owned_items
        .remove("Test:DefHalberd2H");
    let mut lo_ammo_only_eq = SkillLoadout::default();
    lo_ammo_only_eq
        .equipment
        .insert("MelvorBase:Ammo".into(), "Test:SteelBolt".into());
    lo_ammo_only_eq.ammo = None;
    prof_no_oh
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo_ammo_only_eq);

    let res_no_oh = auto_equip_best_owned(
        &c,
        &prof_no_oh,
        &AutoEquipTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "Test:Target".into(),
            area_id: "Test:Field".into(),
        }),
        AutoEquipGoal::BestCombatSafeAutoEat,
        true,
        None,
    );
    assert!(res_no_oh.recommended_xp_per_hr > 0.0);

    let mut wc_lo = SkillLoadout::default();
    wc_lo
        .toolbelt
        .insert("Test:TbSlot".into(), "Test:CharmWeak".into());
    wc_lo.extra_consumables.insert(
        "Test:TbSlot".into(),
        ConsumableSlotConfig::new("Test:CharmWeak", DepletionMode::Deplete),
    );
    let mut chain_req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "Test:OakLog".into(),
        },
    );
    chain_req.use_bank_for_submaterials = false;
    chain_req.node_overrides.insert(
        "Test:OakLog".into(),
        ChainNodeOverride {
            loadout: Some(wc_lo),
            ..Default::default()
        },
    );
    let wc_res = auto_equip_best_owned(
        &c,
        &profile,
        &AutoEquipTarget::Chain(Box::new(chain_req)),
        AutoEquipGoal::MaxXpPerHr,
        true,
        None,
    );
    assert_eq!(
        wc_res
            .recommended_loadout
            .toolbelt
            .get("Test:TbSlot")
            .map(String::as_str),
        Some("Test:CharmStrong"),
        "expected optimizer to swap CharmWeak -> CharmStrong"
    );
    assert!(wc_res.consumables_modified);

    let dung_res = auto_equip_best_owned(
        &c,
        &profile,
        &AutoEquipTarget::Combat(CombatTarget::Dungeon("Test:BrokenDungeon".into())),
        AutoEquipGoal::MaxXpPerHr,
        false,
        None,
    );
    assert_eq!(dung_res.recommended_xp_per_hr, 0.0);
    assert_eq!(dung_res.recommended_actions_per_hr, 0.0);
}

// ============================================================================
// 4. QUESTS: SERDE DEFAULTS, CATEGORIES, RANCHING, HERBLORE, STYLES & UNKNOWN
// ============================================================================

#[test]
fn quests_serde_categories_ranching_herblore_enemy_styles_and_unknown_goal() {
    let req_json = json!({ "profile": PlayerProfile::default() });
    let decoded: QuestProgressionRequest =
        serde_json::from_value(req_json).expect("deserialize QuestProgressionRequest");
    assert!(decoded.use_bank_stock);

    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (id, name) in [
        ("MelvorBase:Ranching", "Ranching"),
        ("MelvorBase:Herblore", "Herblore"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }

    c.items
        .insert("Test:Egg".into(), item("Test:Egg", 5, Default::default()));
    c.ranching_animals.insert(
        "Test:Chicken".into(),
        RanchingAnimal {
            id: "Test:Chicken".into(),
            display_name: "Chicken".into(),
            display_name_plural: None,
            icon: "chick.png".into(),
            category: None,
            base_experience: 50.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 3_600_000.0,
            lifespan_interval: 86_400_000.0,
            product_interval: 1_800_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "Test:Egg".into(),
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
    c.ranching_enclosures.insert(
        "Test:Coop".into(),
        RanchingEnclosure {
            id: "Test:Coop".into(),
            display_name: "Coop".into(),
            icon: String::new(),
            category: None,
            animals: vec!["Test:Chicken".into()],
            animal_limit: 4,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.items.insert(
        "Test:HealPot".into(),
        item("Test:HealPot", 30, Default::default()),
    );
    c.herblore_recipes.insert(
        "Test:BrewHeal".into(),
        HerbloreRecipe {
            id: "Test:BrewHeal".into(),
            display_name: "Brew Heal".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 25.0,
            base_preparing_interval: 500.0,
            base_heating_interval: 500.0,
            base_stirring_interval: 500.0,
            base_bottling_interval: 500.0,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "Test:HealPot".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut e_mag = enemy("Test:MageMob", 30, 5, 5, 0.0, 2500.0);
    e_mag.levels.insert("MelvorBase:Magic".into(), 40);
    let mut e_rng = enemy("Test:ArcherMob", 30, 5, 5, 0.0, 2500.0);
    e_rng.levels.insert("MelvorBase:Ranged".into(), 40);
    let e_mel = enemy("Test:KnightMob", 30, 40, 40, 0.0, 2500.0);
    for e in [e_mag, e_rng, e_mel] {
        c.enemies.insert(e.id.clone(), e);
    }
    c.combat_areas.insert(
        "Test:TriArea".into(),
        combat_area(
            "Test:TriArea",
            vec!["Test:MageMob", "Test:ArcherMob", "Test:KnightMob"],
            0,
        ),
    );

    let make_quest =
        |id: &str, cat: Option<&str>, reqs: Vec<Requirement>, tasks: Vec<QuestStepTask>| Quest {
            id: id.into(),
            display_name: id.into(),
            description: None,
            category: cat.map(Into::into),
            step_count: 1,
            ignore_completion: false,
            steps: vec![QuestStep {
                id: format!("{id}_s1"),
                description: None,
                completed_description: None,
                tasks,
            }],
            visual_required: QuestVisualRequirements::default(),
            visual_recommended: QuestVisualRequirements::default(),
            rewards: QuestRewards::default(),
            requirements: reqs,
            display_requirements: vec![],
        };

    c.quests.insert(
        "Test:StubSide".into(),
        make_quest(
            "Test:StubSide",
            Some("MelvorBase:SideQuests"),
            vec![],
            vec![QuestStepTask {
                id: "t_stub".into(),
                goals: vec![],
                condition_goals: vec![],
                cost_items: vec![ItemQty {
                    item_id: "MelvorBase:NormalLog".into(),
                    quantity: 1,
                }],
                cost_currencies: vec![],
            }],
        ),
    );
    c.quests.insert(
        "Test:Q_Act3".into(),
        make_quest(
            "Test:Q_Act3",
            Some("MelvorBase:Act3"),
            vec![req_level("MelvorBase:Ranching", 10)],
            vec![QuestStepTask {
                id: "t_a3".into(),
                goals: vec![
                    json!({ "Type": "MelvorBase:CombatKillEnemy", "Data": { "Enemy": "Test:MageMob", "MaxProgress": 2 } }),
                    json!({ "Type": "MelvorBase:CombatKillEnemy", "Data": { "Enemy": "Test:ArcherMob", "MaxProgress": 2 } }),
                    json!({ "Type": "MelvorBase:CombatKillEnemy", "Data": { "Enemy": "Test:KnightMob", "MaxProgress": 2 } }),
                ],
                condition_goals: vec![],
                cost_items: vec![ItemQty {
                    item_id: "Test:HealPot".into(),
                    quantity: 3,
                }],
                cost_currencies: vec![],
            }],
        ),
    );
    c.quests.insert(
        "Test:Q_Act4".into(),
        make_quest(
            "Test:Q_Act4",
            Some("MelvorBase:Act4"),
            vec![],
            vec![QuestStepTask {
                id: "t_a4".into(),
                goals: vec![json!({
                    "Type": "MelvorBase:CustomUnrecognizedGoal",
                    "Data": { "MaxProgress": 7 }
                })],
                condition_goals: vec![],
                cost_items: vec![],
                cost_currencies: vec![],
            }],
        ),
    );
    c.quests.insert(
        "Test:Q_Main".into(),
        make_quest(
            "Test:Q_Main",
            Some("MelvorBase:MainQuests"),
            vec![],
            vec![QuestStepTask {
                id: "t_main".into(),
                goals: vec![],
                condition_goals: vec![],
                cost_items: vec![ItemQty {
                    item_id: "Test:HealPot".into(),
                    quantity: 2,
                }],
                cost_currencies: vec![],
            }],
        ),
    );
    c.quests.insert(
        "Test:Q_SideReal".into(),
        make_quest(
            "Test:Q_SideReal",
            Some("MelvorBase:SideQuests"),
            vec![],
            vec![QuestStepTask {
                id: "t_side".into(),
                goals: vec![],
                condition_goals: vec![],
                cost_items: vec![ItemQty {
                    item_id: "Test:HealPot".into(),
                    quantity: 5,
                }],
                cost_currencies: vec![],
            }],
        ),
    );
    c.quests.insert(
        "Test:Q_Other".into(),
        make_quest(
            "Test:Q_Other",
            Some("Test:SpecialCat"),
            vec![],
            vec![QuestStepTask {
                id: "t_other".into(),
                goals: vec![],
                condition_goals: vec![],
                cost_items: vec![ItemQty {
                    item_id: "Test:HealPot".into(),
                    quantity: 1,
                }],
                cost_currencies: vec![],
            }],
        ),
    );
    c.quests.insert(
        "Test:Q_NoneCat".into(),
        make_quest(
            "Test:Q_NoneCat",
            None,
            vec![],
            vec![QuestStepTask {
                id: "t_none".into(),
                goals: vec![],
                condition_goals: vec![],
                cost_items: vec![ItemQty {
                    item_id: "Test:HealPot".into(),
                    quantity: 1,
                }],
                cost_currencies: vec![],
            }],
        ),
    );

    let c = finalize_catalog(c);
    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 30);
    profile.set_skill_level("MelvorBase:Ranching", 1);

    let rep = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile,
            use_bank_stock: true,
            min_thieving_success_chance: None,
        },
        &SimJobToken::new(),
    )
    .expect("quest progression succeeds");

    assert!(!rep.quests.iter().any(|q| q.quest_id == "Test:StubSide"));
    assert!(rep.quests.iter().any(|q| q.quest_id == "Test:Q_SideReal"));

    let q3 = rep
        .quests
        .iter()
        .find(|q| q.quest_id == "Test:Q_Act3")
        .expect("Act3 quest present");
    assert_eq!(q3.category_name, "Act 3");
    assert_eq!(q3.status, QuestStatus::Locked);
    let ranch_req = q3
        .skill_requirements
        .iter()
        .find(|r| r.skill_id == "MelvorBase:Ranching")
        .expect("Ranching requirement present");
    assert_eq!(ranch_req.best_method_name.as_deref(), Some("Chicken"));
    assert!(ranch_req.best_method_xp_per_hr > 0.0);

    let styles: BTreeSet<&str> = q3.steps[0]
        .objectives
        .iter()
        .filter_map(|o| o.combat_advisory.as_ref().map(|a| a.enemy_style.as_str()))
        .collect();
    assert_eq!(styles, BTreeSet::from(["Magic", "Melee", "Ranged"]));

    assert!(q3.steps[0].objectives.iter().any(|o| matches!(
        o.calculator_target,
        Some(ChainTarget::SkillAction(SkillActionTarget::Herblore { .. }))
    )));

    let q4 = rep
        .quests
        .iter()
        .find(|q| q.quest_id == "Test:Q_Act4")
        .expect("Act4 quest present");
    assert_eq!(q4.category_name, "Act 4");
    assert!(
        q4.steps[0]
            .objectives
            .iter()
            .any(|o| o.kind == "Objective" && o.target_quantity == 7)
    );

    assert_eq!(
        rep.quests
            .iter()
            .find(|q| q.quest_id == "Test:Q_Main")
            .unwrap()
            .category_name,
        "Main Quests"
    );
    assert_eq!(
        rep.quests
            .iter()
            .find(|q| q.quest_id == "Test:Q_Other")
            .unwrap()
            .category_name,
        "SpecialCat"
    );
    assert_eq!(
        rep.quests
            .iter()
            .find(|q| q.quest_id == "Test:Q_NoneCat")
            .unwrap()
            .category_name,
        "Quests"
    );
}

// ============================================================================
// 5. SEEDS: SERDE DEFAULTS, NESTED OPENABLES, DIRECT SHOP, DUNGEON & ERRORS
// ============================================================================

#[test]
fn seeds_serde_nested_openables_direct_shop_dungeon_and_errors() {
    let req_val = json!({
        "profile": PlayerProfile::default(),
        "targets": []
    });
    let decoded: SeedFinderRequest =
        serde_json::from_value(req_val).expect("deserialize SeedFinderRequest");
    assert!(decoded.use_bank_stock);

    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (id, name) in [
        ("MelvorBase:Farming", "Farming"),
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Thieving", "Thieving"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }

    for id in [
        "Test:SeedA",
        "Test:SeedB",
        "Test:SeedUnobtainable",
        "Test:CropA",
        "Test:CropB",
        "Test:CropU",
    ] {
        c.items.insert(id.into(), item(id, 5, Default::default()));
    }
    let inner_pouch = item(
        "Test:InnerPouch",
        10,
        ItemCapabilities {
            openable: Some(OpenableCapability {
                always_drops: vec![ItemQty {
                    item_id: "Test:SeedA".into(),
                    quantity: 2,
                }],
                drop_table: vec![],
                requirements: vec![],
            }),
            ..Default::default()
        },
    );
    let outer_crate = item(
        "Test:OuterCrate",
        20,
        ItemCapabilities {
            openable: Some(OpenableCapability {
                always_drops: vec![
                    ItemQty {
                        item_id: "Test:InnerPouch".into(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "Test:NonExistentItem".into(),
                        quantity: 1,
                    },
                ],
                drop_table: vec![],
                requirements: vec![],
            }),
            ..Default::default()
        },
    );
    c.items.insert(inner_pouch.id.clone(), inner_pouch);
    c.items.insert(outer_crate.id.clone(), outer_crate);

    c.farming_categories.insert(
        "MelvorBase:Allotment".into(),
        farming_category("MelvorBase:Allotment", "Allotment"),
    );
    for (rid, sid, crop, lvl) in [
        ("Test:FarmA", "Test:SeedA", "Test:CropA", 12),
        ("Test:FarmB", "Test:SeedB", "Test:CropB", 20),
        ("Test:FarmU", "Test:SeedUnobtainable", "Test:CropU", 30),
    ] {
        c.farming_recipes.insert(
            rid.into(),
            farming_recipe(
                rid,
                "MelvorBase:Allotment",
                Some(sid),
                crop,
                1,
                vec![req_level("MelvorBase:Farming", lvl)],
            ),
        );
    }

    let mut sp_expensive = shop_unlock("Test:ShopExpensivePouch", 100);
    sp_expensive.default_buy_limit = 0;
    sp_expensive.provides.items.push(ItemQty {
        item_id: "Test:InnerPouch".into(),
        quantity: 1,
    });
    let mut sp_cheap = shop_unlock("Test:ShopCheapPouch", 40);
    sp_cheap.default_buy_limit = 0;
    sp_cheap.provides.items.push(ItemQty {
        item_id: "Test:InnerPouch".into(),
        quantity: 1,
    });
    let mut sp_b_pricier = shop_unlock("Test:ShopSeedBExpensive", 200);
    sp_b_pricier.default_buy_limit = 0;
    sp_b_pricier.provides.items.push(ItemQty {
        item_id: "Test:SeedB".into(),
        quantity: 1,
    });
    let mut sp_b_locked_cheap = shop_unlock("Test:ShopSeedBLockedCheap", 20);
    sp_b_locked_cheap.default_buy_limit = 0;
    sp_b_locked_cheap
        .requirements
        .push(req_level("MelvorBase:Farming", 99));
    sp_b_locked_cheap.provides.items.push(ItemQty {
        item_id: "Test:SeedB".into(),
        quantity: 2,
    });
    for sp in [sp_expensive, sp_cheap, sp_b_pricier, sp_b_locked_cheap] {
        c.shop_purchases.insert(sp.id.clone(), sp);
    }

    c.woodcutting_recipes.insert(
        "Test:SeedTree".into(),
        WoodcuttingRecipe {
            id: "Test:SeedTree".into(),
            display_name: "Seed Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2000.0,
            base_max_health: 1,
            product: ItemQty {
                item_id: "Test:OuterCrate".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![ChanceItemQty {
                item_id: "Test:SeedA".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut boss = enemy("Test:SeedBoss", 20, 1, 1, 0.0, 3000.0);
    boss.drops.fixed_items.push(fixed_drop("Test:SeedA", 1));
    c.enemies.insert(boss.id.clone(), boss);
    let mut d_rew = DropPool::default();
    d_rew.fixed_items.push(fixed_drop("Test:SeedA", 2));
    c.dungeons.insert(
        "Test:UniformDung".into(),
        Dungeon {
            id: "Test:UniformDung".into(),
            display_name: "Uniform Dung".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            waves: vec![DungeonWave {
                count: 1,
                enemies: vec![
                    DungeonWaveEnemy {
                        enemy_id: "Test:MissingMob".into(),
                        weight: 0.0,
                    },
                    DungeonWaveEnemy {
                        enemy_id: "Test:SeedBoss".into(),
                        weight: 0.0,
                    },
                ],
            }],
            rewards: d_rew,
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );

    let weapon = weapon_item(
        "Test:Sword",
        10,
        "MelvorBase:Melee",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:AttackInterval".into(), 2000.0),
            ("MelvorBase:StabAttackBonus".into(), 50.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 50.0),
        ]),
        None,
        None,
    );
    c.items.insert(weapon.id.clone(), weapon);

    let c = finalize_catalog(c);
    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 30);
    profile.owned_pool.owned_items.insert("Test:Sword".into());
    let mut clo = SkillLoadout::default();
    clo.equipment
        .insert("MelvorBase:Weapon".into(), "Test:Sword".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), clo);

    let catalog_seeds = list_farming_seeds(&c, &profile);
    let sa = catalog_seeds
        .iter()
        .find(|s| s.item_id == "Test:SeedA")
        .expect("SeedA listed");
    assert_eq!(sa.farming_level, 12);
    assert!((sa.shop_gp_per_seed.unwrap() - 20.0).abs() < 1e-6);

    let rep_locked = plan_seed_finder(
        &c,
        &SeedFinderRequest {
            profile: profile.clone(),
            targets: vec![
                SeedTargetQty {
                    item_id: "Test:SeedB".into(),
                    quantity: 10,
                },
                SeedTargetQty {
                    item_id: "Test:SeedUnobtainable".into(),
                    quantity: 5,
                },
            ],
            use_bank_stock: true,
            include_locked: true,
            allow_shop_purchases: true,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .expect("seed plan locked succeeds");
    assert!(rep_locked.steps.iter().any(|s| {
        s.is_shop_purchase
            && s.lock_reason.as_deref() == Some("Shop requirements not met")
            && (s.shop_gp_cost - 100.0).abs() < 1e-6
    }));
    let unobt = rep_locked
        .seed_summaries
        .iter()
        .find(|s| s.item_id == "Test:SeedUnobtainable")
        .expect("SeedUnobtainable summary");
    assert!(
        unobt
            .unobtainable_reason
            .as_deref()
            .is_some_and(|r| r.contains("No active drop source"))
    );

    let rep_farm = plan_seed_finder(
        &c,
        &SeedFinderRequest {
            profile: profile.clone(),
            targets: vec![
                SeedTargetQty {
                    item_id: "Test:SeedA".into(),
                    quantity: 20,
                },
                SeedTargetQty {
                    item_id: "Test:SeedUnobtainable".into(),
                    quantity: 5,
                },
            ],
            use_bank_stock: false,
            include_locked: false,
            allow_shop_purchases: false,
            min_thieving_success_chance: Some(0.9),
        },
        None,
        &SimJobToken::new(),
    )
    .expect("seed plan farm succeeds");
    assert!(rep_farm.total_hours > 0.0);
    let unobt_thiev = rep_farm
        .seed_summaries
        .iter()
        .find(|s| s.item_id == "Test:SeedUnobtainable")
        .unwrap();
    assert!(
        unobt_thiev
            .unobtainable_reason
            .as_deref()
            .is_some_and(|r| r.contains("Thieving min-success filter"))
    );

    let ctok = SimJobToken::new();
    ctok.cancel();
    let err = plan_seed_finder(
        &c,
        &SeedFinderRequest {
            profile,
            targets: vec![SeedTargetQty {
                item_id: "Test:SeedA".into(),
                quantity: 10,
            }],
            use_bank_stock: false,
            include_locked: false,
            allow_shop_purchases: false,
            min_thieving_success_chance: None,
        },
        None,
        &ctok,
    );
    assert!(matches!(err, Err(SimError::Cancelled)));
}

// ============================================================================
// 6. THIEVING ADVISOR: TOOLBELT, LOCKED GEAR REQS, MISSING DISTRACTION, BADGES
// ============================================================================

#[test]
fn thieving_advisor_toolbelt_locked_gear_missing_distraction_and_needs_food_badges() {
    let mut c = GameCatalog::default();
    c.currencies.insert(GP.into(), currency(GP));
    c.skills.insert(
        "MelvorBase:Thieving".into(),
        skill("MelvorBase:Thieving", "Thieving", false),
    );
    c.skills.insert(
        "MelvorBase:Hitpoints".into(),
        skill("MelvorBase:Hitpoints", "Hitpoints", true),
    );

    let tb_charm = item(
        "Test:TbSneak",
        10,
        ItemCapabilities {
            toolbelt: Some(ToolbeltCapability {
                fits_in_slot: "Test:Slot".into(),
                bonuses: Some(ModifierBundle {
                    component: vec![comp_mod("MelvorBase:ThievingAction", "FlatStealth", 5.0)],
                    ..Default::default()
                }),
                requirements: vec![],
                can_equip_quantity: false,
                consumes_on: vec![],
            }),
            ..Default::default()
        },
    );
    let mut locked_hood = equip_item(
        "Test:MasterHood",
        100,
        "MelvorBase:Head",
        None,
        Some(ModifierBundle {
            component: vec![comp_mod("MelvorBase:ThievingAction", "FlatStealth", 40.0)],
            ..Default::default()
        }),
        None,
    );
    locked_hood
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .requirements
        .push(req_level("MelvorBase:Thieving", 95));

    let tiny_food = food_item("Test:Berry", 5, 5, None);
    let huge_food = food_item("Test:MegaFeast", 50, 50_000, None);
    for it in [tb_charm, locked_hood, tiny_food, huge_food] {
        c.items.insert(it.id.clone(), it);
    }

    c.thieving_locations.insert(
        "Test:Alley".into(),
        ThievingLocation {
            id: "Test:Alley".into(),
            display_name: "Alley".into(),
            icon: String::new(),
            available_distractions: vec!["Test:MissingDistraction".into()],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let recipe = ThievingRecipe {
        id: "Test:Guard".into(),
        display_name: "Guard".into(),
        icon: String::new(),
        category: "Test:Alley".into(),
        recipe_type: Some("MelvorBase:Npc".into()),
        base_experience: 20.0,
        base_interval: 2000.0,
        stages: 1,
        damage: 20,
        perception: 60.0,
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
    c.thieving_recipes.insert(recipe.id.clone(), recipe.clone());

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Thieving", 30);
    profile.set_skill_level("MelvorBase:Hitpoints", 50);
    add_autoeat_tier(&mut c, &mut profile, 0.40, 0.80);
    profile
        .owned_pool
        .consumable_quantities
        .insert("Test:Berry".into(), 5000);
    profile
        .owned_pool
        .consumable_quantities
        .insert("Test:MegaFeast".into(), 5000);
    let c = finalize_catalog(c);

    let mut lo_high_food = SkillLoadout::default();
    lo_high_food
        .toolbelt
        .insert("Test:Slot".into(), "Test:TbSneak".into());
    lo_high_food.food = Some(ConsumableSlotConfig::new(
        "Test:Berry",
        DepletionMode::Deplete,
    ));
    let adv_high = evaluate_thieving_advisory(&c, &profile, &lo_high_food, &recipe, 0.10);
    assert!(adv_high.meets_threshold);
    assert!(adv_high.needs_food);
    assert!(
        adv_high.summary_badge.contains("Needs Food (~"),
        "expected '~X/hr' badge, got: {}",
        adv_high.summary_badge
    );
    assert!(
        adv_high
            .suggestions
            .iter()
            .any(|s| s.id == "Test:MasterHood" && s.status_label == "Locked (Higher Req)"),
        "expected locked hood suggestion: {:?}",
        adv_high.suggestions
    );
    assert!(
        !adv_high.suggestions.iter().any(|s| s.id == "Test:TbSneak"),
        "currently equipped toolbelt item must not be suggested"
    );

    let mut near_safe = recipe.clone();
    near_safe.id = "Test:NearSafeGuard".into();
    near_safe.damage = 1;
    near_safe.perception = 36.0; // with Lv30 + 5 stealth = 35 -> 99.26% success -> <0.5 food/hr!
    let mut lo_low_food = lo_high_food;
    lo_low_food.food = Some(ConsumableSlotConfig::new(
        "Test:MegaFeast",
        DepletionMode::Deplete,
    ));
    let adv_low = evaluate_thieving_advisory(&c, &profile, &lo_low_food, &near_safe, 0.10);
    assert!(adv_low.meets_threshold);
    assert!(adv_low.needs_food);
    assert!(
        adv_low.summary_badge.ends_with("· Needs Food"),
        "expected '· Needs Food' badge without rate, got: {}",
        adv_low.summary_badge
    );
}

// ============================================================================
// 7. TARGETED EDGE CASES: SAFETY GUARD, TRAINING, PAYOUT CAPS, PRODUCTION, HUNTS/RANCHING
// ============================================================================

#[test]
fn runner_combat_ranking_safety_guard_and_upgrade_roi_bare_enemy() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    set_typed_combat_slots(&mut c);

    // Currently equipped: 1H sword + 75% DR shield -> 100% safe against HeavyBoss!
    let safe_sword = weapon_item(
        "Test:SafeSword",
        10,
        "MelvorBase:Melee",
        vec!["MelvorBase:Weapon"],
        BTreeMap::from([
            ("MelvorBase:AttackInterval".into(), 2400.0),
            ("MelvorBase:StabAttackBonus".into(), 60.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 30.0),
        ]),
        None,
        None,
    );
    let dr_shield = armor_item(
        "Test:DrShield",
        10,
        "MelvorBase:Offhand",
        BTreeMap::from([
            ("MelvorBase:StabDefenceBonus".into(), 300.0),
            ("MelvorBase:DamageReduction".into(), 0.75),
        ]),
        None,
    );
    // Owned glass-cannon 2H axe: HUGE offense (beats safe_sword in MaxXpPerHr optimizer!),
    // but drops DrShield -> causes death / lethal one-shot!
    let glass_axe = weapon_item(
        "Test:GlassAxe2H",
        50,
        "MelvorBase:Melee",
        vec!["MelvorBase:Weapon", "MelvorBase:Offhand"],
        BTreeMap::from([
            ("MelvorBase:AttackInterval".into(), 1400.0),
            ("MelvorBase:StabAttackBonus".into(), 300.0),
            ("MelvorBase:MeleeStrengthBonus".into(), 300.0),
        ]),
        None,
        None,
    );
    let upgrade_helm = armor_item(
        "Test:PowerHelm",
        200,
        "MelvorBase:Head",
        BTreeMap::from([("MelvorBase:MeleeStrengthBonus".into(), 50.0)]),
        None,
    );
    let mut buy_helm = shop_unlock("Test:BuyPowerHelm", 100);
    buy_helm.provides.items.push(ItemQty {
        item_id: "Test:PowerHelm".into(),
        quantity: 1,
    });
    let shark = food_item("Test:GuardShark", 10, 300, None);
    for it in [safe_sword, dr_shield, glass_axe, upgrade_helm, shark] {
        c.items.insert(it.id.clone(), it);
    }
    c.shop_purchases.insert(buy_helm.id.clone(), buy_helm);

    // Boss hits for ~260 raw -> 65 with 75% DR (safe with AutoEat at 400 HP * 0.4 = 160),
    // but 260 raw without shield (>160 AutoEat safe hit -> lethal)!
    let mut boss = enemy("Test:HeavyBoss", 120, 80, 70, 120.0, 2200.0);
    boss.drops.fixed_currencies.push(CurrencyRange {
        currency_id: GP.into(),
        min_quantity: 500,
        max_quantity: 500,
    });
    c.enemies.insert(boss.id.clone(), boss);
    c.combat_areas.insert(
        "Test:BossArena".into(),
        combat_area("Test:BossArena", vec!["Test:HeavyBoss"], 0),
    );

    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 40);
    add_autoeat_tier(&mut c, &mut profile, 0.40, 0.80);
    profile.owned_pool.set_currency(GP, 10_000);
    for id in ["Test:SafeSword", "Test:DrShield", "Test:GlassAxe2H"] {
        profile.owned_pool.owned_items.insert(id.into());
    }
    profile
        .owned_pool
        .bank_quantities
        .insert("Test:GuardShark".into(), 10_000);
    profile
        .owned_pool
        .consumable_quantities
        .insert("Test:GuardShark".into(), 10_000);
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "Test:SafeSword".into());
    lo.equipment
        .insert("MelvorBase:Offhand".into(), "Test:DrShield".into());
    lo.food = Some(ConsumableSlotConfig::new(
        "Test:GuardShark",
        DepletionMode::Deplete,
    ));
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), lo);

    let c = Arc::new(finalize_catalog(c));
    let runner = SimRunner::new(Arc::clone(&c), profile.clone());
    let tok = SimJobToken::new();

    // 1. Combat ranking under EffectiveTargetXpPerHr with optimize_owned_gear=true:
    //    Safety guard (runner.rs L4445-L4462) must preserve safety rather than letting GlassAxe2H introduce lethal risk!
    let rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                schedule_aware: false,
                preview_locked: false,
                use_bank_stock: true,
                optimize_owned_gear: true,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 2.0,
                trials: 3,
            },
            &tok,
            |_| {},
        )
        .expect("combat safety guard ranking succeeds");
    let boss_row = rows
        .iter()
        .find(|r| r.target_id == "Test:HeavyBoss")
        .expect("HeavyBoss ranked");
    assert!(
        !boss_row.lethal_oneshot_warning && boss_row.death_probability <= 0.001,
        "safety guard must keep HeavyBoss safe using equipped DrShield, got lethal={} death={}",
        boss_row.lethal_oneshot_warning,
        boss_row.death_probability
    );

    // 2. Bare CombatTarget::Enemy(eid) in evaluate_upgrade_roi (hits runner.rs L1791-L1796!)
    let roi = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile,
                target: ChainTarget::Combat(CombatTarget::Enemy("Test:HeavyBoss".into())),
                objective: ObjectiveMetric::EffectiveTargetXpPerHr,
                use_bank_stock: true,
                include_unaffordable: true,
                max_results: 5,
                seed: 1,
            },
            &tok,
        )
        .expect("bare enemy upgrade ROI succeeds");
    assert!(
        roi.entries
            .iter()
            .any(|e| e.upgrade_id.contains("PowerHelm") && e.delta_xp_per_hr > 0.0)
    );
}

#[test]
fn mastery_training_equip_reequip_astrology_guards_and_payout_caps() {
    let mut c = GameCatalog::default();
    for (id, name) in [
        ("MelvorBase:Astrology", "Astrology"),
        ("MelvorBase:Fishing", "Fishing"),
        ("MelvorBase:Crafting", "Crafting"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    for s in [
        "MelvorBase:Astrology",
        "MelvorBase:Fishing",
        "MelvorBase:Crafting",
    ] {
        add_rank(&mut c, s, &format!("Test:Rank_{s}"), 50.0);
    }

    // 1. EquipmentItemEquipped trigger on an ALREADY-equipped item -> hits mastery/training.rs L316 ("Unequip and re-equip")!
    c.equipment_slots.insert(
        "MelvorBase:Head".into(),
        EquipmentSlot {
            id: "MelvorBase:Head".into(),
            display_name: "Head".into(),
            fits_type: "MelvorBase:Head".into(),
            unlock_requirements: vec![],
        },
    );
    let hat = armor_item(
        "Test:AstroHat",
        10,
        "MelvorBase:Head",
        BTreeMap::new(),
        None,
    );
    c.items.insert(hat.id.clone(), hat);
    c.mastery_guild_tasks.insert(
        "Test:EquipHatTask".into(),
        MasteryGuildTask {
            id: "Test:EquipHatTask".into(),
            skill_id: Some("MelvorBase:Astrology".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: None,
            has_trigger_goal: true,
            linked_task: None,
        },
    );
    c.mastery_guild_triggers.insert(
        "Test:EquipHatTask".into(),
        json!({
            "Type": "MelvorBase:EquipmentItemEquipped",
            "Data": {
                "Component": { "Entity": "MelvorBase:Astrology" },
                "Item": "Test:AstroHat",
                "Chance": null,
                "Conditions": null
            }
        }),
    );

    // 2. Astrology constellations hitting edge guards in mastery/training.rs L424, L438, L445:
    //    - ConstZeroPerMajor: minor_nodes_per_major_node = 0 (L424)
    //    - ConstShortThresholds: thresholds shorter than minor_nodes (L438)
    //    - ConstZeroKnowledge: base_knowledge = 0.0 (L445)
    for (nid, ntype) in [
        ("Test:NMin1", "Minor"),
        ("Test:NMin2", "Minor"),
        ("Test:NMaj1", "Major"),
    ] {
        c.astrology_nodes.insert(
            nid.into(),
            AstrologyNode {
                id: nid.into(),
                display_name: nid.into(),
                node_type: ntype.into(),
                description: None,
                bonuses: None,
                unlock_requirements: vec![],
            },
        );
    }
    let make_const =
        |id: &str, base_k: f64, per_maj: u32, thresh: Vec<i64>| AstrologyConstellation {
            id: id.into(),
            display_name: id.into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 2000.0,
            base_knowledge: base_k,
            minor_node_unlock_knowledge: thresh,
            minor_nodes: vec!["Test:NMin1".into(), "Test:NMin2".into()],
            minor_nodes_per_major_node: per_maj,
            major_nodes: vec!["Test:NMaj1".into()],
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        };
    c.astrology_constellations.insert(
        "Test:ConstZeroPerMajor".into(),
        make_const("Test:ConstZeroPerMajor", 10.0, 0, vec![10, 20]),
    );
    c.astrology_constellations.insert(
        "Test:ConstShortThresh".into(),
        make_const("Test:ConstShortThresh", 10.0, 2, vec![10]),
    );
    c.astrology_constellations.insert(
        "Test:ConstZeroKnow".into(),
        make_const("Test:ConstZeroKnow", 0.0, 1, vec![10, 20]),
    );
    c.mastery_guild_tasks.insert(
        "Test:AstroMajGuard".into(),
        MasteryGuildTask {
            id: "Test:AstroMajGuard".into(),
            skill_id: Some("MelvorBase:Astrology".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ValueStatistic",
                "Data": { "Statistic": "MelvorBase:AstrologyTotalMajorNodesUnlocked", "Value": 1 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    // 3. Payout caps in mastery/payout.rs:
    //    - Fishing roll with hi - lo > 1024 (L146) and roll with amount > 4096 (L160)
    //    - Multi-product Artisan with wide batch sizes causing size > 17 (L224)
    for id in [
        "Test:WideFish",
        "Test:HugeFish",
        "Test:SmallCraft",
        "Test:BigCraft",
    ] {
        c.items.insert(id.into(), item(id, 1, Default::default()));
    }
    c.fishing_locations.insert(
        "Test:Ocean".into(),
        FishingLocation {
            id: "Test:Ocean".into(),
            display_name: "Ocean".into(),
            icon: String::new(),
            priority_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.fishing_recipes.insert(
        "Test:WildSpot".into(),
        FishingRecipe {
            id: "Test:WildSpot".into(),
            display_name: "Wild Spot".into(),
            icon: String::new(),
            location: "Test:Ocean".into(),
            subcategory: None,
            base_experience: 10.0,
            base_min_interval: 2000.0,
            base_max_interval: 2000.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![
                WeightedItemDrop {
                    item_id: "Test:WideFish".into(),
                    weight: 1.0,
                    min_quantity: 1,
                    max_quantity: 2000, // hi - lo > 1024 -> payout.rs L146!
                },
                WeightedItemDrop {
                    item_id: "Test:HugeFish".into(),
                    weight: 1.0,
                    min_quantity: 5000,
                    max_quantity: 5005, // amount > 4096 -> payout.rs L160!
                },
            ],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:FishWideTask".into(),
        MasteryGuildTask {
            id: "Test:FishWideTask".into(),
            skill_id: Some("MelvorBase:Fishing".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": { "Item": "Test:WideFish", "Statistic": "MelvorBase:FishingItemGained", "Value": 1000 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.artisan_recipes.insert(
        "Test:WideBatchCraft".into(),
        ArtisanRecipe {
            id: "Test:WideBatchCraft".into(),
            skill_id: "MelvorBase:Crafting".into(),
            display_name: "Wide Batch".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2000.0,
            steps: 1,
            ingredients: CostBundle::default(),
            products: vec![
                ChanceItemQty {
                    item_id: "Test:SmallCraft".into(),
                    quantity: 1,
                    chance: 0.5,
                    is_collectable: false,
                },
                ChanceItemQty {
                    item_id: "Test:BigCraft".into(),
                    quantity: 25, // gcd=1, size=1+1+25 > 17 -> payout.rs L224!
                    chance: 0.5,
                    is_collectable: false,
                },
            ],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:CraftWideTask".into(),
        MasteryGuildTask {
            id: "Test:CraftWideTask".into(),
            skill_id: Some("MelvorBase:Crafting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ArtisanCreateRecipe",
                "Data": { "Recipe": "Test:WideBatchCraft", "MaxProgress": 50 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    let c = finalize_catalog(c);
    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 20);
    profile
        .owned_pool
        .owned_items
        .insert("Test:AstroHat".into());
    let mut alo = SkillLoadout::default();
    alo.equipment
        .insert("MelvorBase:Head".into(), "Test:AstroHat".into());
    profile
        .skill_loadouts
        .insert("MelvorBase:Astrology".into(), alo);

    let tok = SimJobToken::new();

    let astro_rep = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile: profile.clone(),
            skill_id: "MelvorBase:Astrology".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &tok,
    )
    .expect("astrology edge guards succeed");
    let eq_row = astro_rep
        .all_tasks
        .iter()
        .find(|t| t.task_id == "Test:EquipHatTask")
        .expect("EquipHatTask present");
    assert_eq!(eq_row.status, MasteryTaskStatus::Ready);
    assert!(
        eq_row.detail.contains("Unequip and re-equip"),
        "expected 'Unequip and re-equip', got: {}",
        eq_row.detail
    );
    let maj_row = astro_rep
        .all_tasks
        .iter()
        .find(|t| t.task_id == "Test:AstroMajGuard")
        .expect("AstroMajGuard present");
    assert_eq!(maj_row.status, MasteryTaskStatus::Locked);

    let fish_rep = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile: profile.clone(),
            skill_id: "MelvorBase:Fishing".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &tok,
    )
    .expect("fishing payout caps succeed");
    assert!(
        fish_rep
            .all_tasks
            .iter()
            .any(|t| t.task_id == "Test:FishWideTask" && t.status == MasteryTaskStatus::Ready)
    );

    let craft_rep = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile,
            skill_id: "MelvorBase:Crafting".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &tok,
    )
    .expect("crafting payout cap succeeds");
    assert!(
        craft_rep
            .all_tasks
            .iter()
            .any(|t| t.task_id == "Test:CraftWideTask" && t.status == MasteryTaskStatus::Ready)
    );
}

#[test]
fn mastery_hunts_zero_weight_and_ranching_multi_enclosure() {
    let mut c = GameCatalog::default();
    c.currencies.insert(GP.into(), currency(GP));
    for (id, name) in [
        ("MelvorBase:Hunting", "Hunting"),
        ("MelvorBase:Ranching", "Ranching"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    add_rank(&mut c, "MelvorBase:Hunting", "Test:HRank", 50.0);
    add_rank(&mut c, "MelvorBase:Ranching", "Test:RRank", 50.0);

    // Hunting animal with ONLY missing/0-weight species -> hits mastery/hunts.rs L193, L203!
    c.items
        .insert("Test:Fur".into(), item("Test:Fur", 5, Default::default()));
    c.hunting_animals.insert(
        "Test:ZeroSpAnimal".into(),
        HuntingAnimal {
            id: "Test:ZeroSpAnimal".into(),
            display_name: "Ghost Fox".into(),
            icon: String::new(),
            location: "Test:Mist".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: None,
            base_experience: 20.0,
            log_to_journal: true,
            base_journal_tracking_experience: 10.0,
            base_journal_trapping_experience: 10.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.0,
            base_max_track_interval: 1000.0,
            base_min_trap_interval: 1000.0,
            base_max_trap_interval: 1000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![ChanceItemQty {
                item_id: "Test:Fur".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            surveying_products: vec![],
            rare_species: vec![WeightedSpeciesRef {
                species_id: "Test:NoSuchSpecies".into(),
                weight: 10.0,
            }],
            base_rare_species_chance: 0.5,
            enable_trapless: true,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:HuntZeroSp".into(),
        MasteryGuildTask {
            id: "Test:HuntZeroSp".into(),
            skill_id: Some("MelvorBase:Hunting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:HuntingUniqueRareSpeciesFound",
                "Data": { "Count": 1 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    // Ranching with two animals & two enclosures + RanchingSameAnimalCount trigger task + ItemStatistic tasks
    // -> hits mastery.rs L3316-3319, L5528-5531 & mastery/ranching.rs L30, L52!
    for id in ["Test:MilkProd", "Test:EggProd"] {
        c.items.insert(id.into(), item(id, 10, Default::default()));
    }
    let make_animal = |id: &str, prod: &str| RanchingAnimal {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        icon: String::new(),
        category: None,
        base_experience: 30.0,
        purchase_costs: CostBundle::default(),
        base_variant_interval: 3_600_000.0,
        lifespan_interval: 86_400_000.0,
        product_interval: 1_800_000.0,
        base_variant: None,
        variants: vec![],
        products: vec![ItemQty {
            item_id: prod.into(),
            quantity: 1,
        }],
        eats: vec![],
        treats: vec![],
        requires_pets: false,
        pack_satisfaction_bonuses: vec![],
        requirements: vec![],
        display_requirements: vec![],
    };
    c.ranching_animals.insert(
        "Test:RCow".into(),
        make_animal("Test:RCow", "Test:MilkProd"),
    );
    c.ranching_animals
        .insert("Test:RHen".into(), make_animal("Test:RHen", "Test:EggProd"));

    c.mastery_guild_tasks.insert(
        "Test:RanchMilk".into(),
        MasteryGuildTask {
            id: "Test:RanchMilk".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": { "Item": "Test:MilkProd", "Statistic": "MelvorBase:RanchingItemGained", "Value": 3 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:RanchEggs".into(),
        MasteryGuildTask {
            id: "Test:RanchEggs".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": { "Item": "Test:EggProd", "Statistic": "MelvorBase:RanchingItemGained", "Value": 3 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "Test:RanchSameCount".into(),
        MasteryGuildTask {
            id: "Test:RanchSameCount".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: None,
            has_trigger_goal: true,
            linked_task: None,
        },
    );
    c.mastery_guild_triggers.insert(
        "Test:RanchSameCount".into(),
        json!({
            "Type": "MelvorBase:RanchingSameAnimalCount",
            "Data": { "Animal": "Test:RCow", "SameEnclosure": true, "MinimumCount": 2 }
        }),
    );

    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 20);
    add_ranching_land_and_pen(
        &mut c,
        &mut profile,
        "Test:LandA",
        "Test:PenA",
        vec!["Test:RCow"],
        3,
    );
    add_ranching_land_and_pen(
        &mut c,
        &mut profile,
        "Test:LandB",
        "Test:PenB",
        vec!["Test:RHen"],
        3,
    );

    let c = finalize_catalog(c);
    let tok = SimJobToken::new();

    let hrep = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile: profile.clone(),
            skill_id: "MelvorBase:Hunting".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &tok,
    )
    .expect("zero-species hunting mastery succeeds");
    assert!(
        hrep.all_tasks
            .iter()
            .any(|t| t.task_id == "Test:HuntZeroSp" && t.status == MasteryTaskStatus::Locked)
    );

    let rrep = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile,
            skill_id: "MelvorBase:Ranching".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &tok,
    )
    .expect("ranching multi-enclosure mastery succeeds");
    assert!(
        rrep.all_tasks
            .iter()
            .filter(|t| t.status == MasteryTaskStatus::Ready)
            .count()
            >= 2,
        "expected >=2 Ready ranching tasks, got: {:?}",
        rrep.all_tasks
            .iter()
            .map(|t| (&t.task_id, t.status, &t.detail))
            .collect::<Vec<_>>()
    );
}

#[test]
fn runner_production_boundaries_and_stock_projection_edge_cases() {
    let mut c = GameCatalog::default();
    c.currencies.insert(GP.into(), currency(GP));
    for (id, name) in [
        ("MelvorBase:Crafting", "Crafting"),
        ("MelvorBase:Woodcutting", "Woodcutting"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }
    for (id, sell) in [
        ("Test:IngA", 5),
        ("Test:IngB", 5),
        ("Test:SideDrop", 10),
        ("Test:FinA", 40),
        ("Test:FinNoSupply", 40),
        ("Test:UnobtainableMat", 5),
    ] {
        c.items
            .insert(id.into(), item(id, sell, Default::default()));
    }
    // Woodcutting source with side-drop IngB so crafting with IngA + IngB hits side-drop / partial bank boundaries!
    c.woodcutting_recipes.insert(
        "Test:CutIngA".into(),
        WoodcuttingRecipe {
            id: "Test:CutIngA".into(),
            display_name: "Cut IngA".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1500.0,
            base_max_health: 1,
            product: ItemQty {
                item_id: "Test:IngA".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![ChanceItemQty {
                item_id: "Test:IngB".into(),
                quantity: 1,
                chance: 0.5,
                is_collectable: false,
            }],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Shop for IngB
    let mut buy_b = shop_unlock("Test:BuyIngB", 10);
    buy_b.default_buy_limit = 0;
    buy_b.allow_bulk_purchase = true;
    buy_b.provides.items.push(ItemQty {
        item_id: "Test:IngB".into(),
        quantity: 1,
    });
    c.shop_purchases.insert(buy_b.id.clone(), buy_b);

    // Recipe 1: Uses IngA (partial bank) + IngB (partial bank) -> exercises runner/production.rs boundaries!
    c.artisan_recipes.insert(
        "Test:CraftFinA".into(),
        ArtisanRecipe {
            id: "Test:CraftFinA".into(),
            skill_id: "MelvorBase:Crafting".into(),
            display_name: "Craft FinA".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 30.0,
            base_interval: 1500.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "Test:IngA".into(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "Test:IngB".into(),
                        quantity: 1,
                    },
                ],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "Test:FinA".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    // Recipe 2: Uses UnobtainableMat (banked=5 only, no resupply!) -> exercises project_bank_lifetime unconfirmed ("no complete supply route" in runner/sourcing.rs L385-387!)
    c.artisan_recipes.insert(
        "Test:CraftBankOnly".into(),
        ArtisanRecipe {
            id: "Test:CraftBankOnly".into(),
            skill_id: "MelvorBase:Crafting".into(),
            display_name: "Craft Bank Only".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 30.0,
            base_interval: 1500.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "Test:UnobtainableMat".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "Test:FinNoSupply".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );

    let c = Arc::new(finalize_catalog(c));
    let mut profile = PlayerProfile::default();
    set_all_levels(&c, &mut profile, 20);
    profile.owned_pool.set_currency(GP, 250);
    profile
        .owned_pool
        .bank_quantities
        .insert("Test:IngA".into(), 10);
    profile
        .owned_pool
        .bank_quantities
        .insert("Test:IngB".into(), 5);
    profile
        .owned_pool
        .bank_quantities
        .insert("Test:UnobtainableMat".into(), 5);

    let runner = SimRunner::new(Arc::clone(&c), profile.clone());
    let rows = runner
        .rank_skill_methods_with_config(
            &profile,
            Some("MelvorBase:Crafting"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            RankingSimOptions {
                schedule_aware: false,
                preview_locked: false,
                use_bank_stock: true,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                steady_state_hours: 4.0,
                trials: 2,
            },
            &SimJobToken::new(),
            |_| {},
        )
        .expect("crafting production boundaries ranking succeeds");
    assert!(rows.iter().any(|r| r.target_id == "Test:CraftFinA"));
    assert!(rows.iter().any(|r| r.target_id == "Test:CraftBankOnly"));
}
