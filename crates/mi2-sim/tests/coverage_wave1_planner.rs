#![allow(clippy::field_reassign_with_default)]

//! Wave 1 synthetic coverage matrix for planner hotspots:
//! - `planner/mastery/fight.rs` (reject_fight, check-in re-quote, pilot/paid prefix demand)
//! - `planner/mod.rs` (replan loop with excluded fight/hazard, error guards, target_skill)
//! - `planner/search/shop.rs` (method_gates dedup, combat_gate dungeon/slayer, shortlist Farming)
//! - `planner/combat.rs` (owned preset ammo mismatch rewrite, dark-area non-base style light pairing)
//! - `planner/search/pens.rs` (open_guild_pen, locked pen training, dedicated ReservePen)
//! - `planner/mastery.rs` (AgilityTechniqueLevel, AgilityCourseStatistic guild goals)

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, PlayerProfile, RanchingEnclosureAssignment,
    SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    AgilityCourse, AgilityCoursePath, AgilityObstacle, AgilityTechnique, ArtisanRecipe,
    AttackStance, ChanceItemQty, CombatArea, CombatStatsBlock, ComponentModifier, CostBundle,
    Currency, CurrencyQty, DamageExperienceGain, DropPool, Dungeon, DungeonWave, DungeonWaveEnemy,
    Enemy, EquipmentCapability, EquipmentSlot, FarmingCategory, FarmingPlot, FarmingRecipe,
    FoodCapability, GameCatalog, HerbloreRecipe, HuntingAnimal, HuntingTrapCapability, Imbuement,
    Item, ItemCapabilities, ItemQty, ItemRange, MagicSpell, MasteryGuildBonus,
    MasteryGuildBonusRewards, MasteryGuildCategory, MasteryGuildRank, MasteryGuildTask,
    ModifierBundle, RanchingAnimal, RanchingEnclosure, RanchingEnclosureUpgrade, RanchingLand,
    ShopProvides, ShopPurchase, Skill, SlayerMaster, StatKey, ToolbeltCapability, ToolbeltSlot,
    WeaponCapability, WeaponType, WoodcuttingRecipe,
};
use mi2_sim::chain::ChainTarget;
use mi2_sim::combat::CombatTarget;
use mi2_sim::passive::PassiveTarget;
use mi2_sim::planner::combat::{CombatBlockRequest, plan_combat_block};
use mi2_sim::planner::upgrades::{
    UpgradeCandidate, UpgradeSetup, UpgradeSlot, combat_training_options, discover_upgrades,
    simulate_study_to_knowledge,
};
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::runner::{SimError, SimJobToken, SimRunner};
use mi2_sim::skills::{SkillActionTarget, StopReason};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

const GP: &str = "MelvorBase:GoldPieces";
const SC: &str = "MelvorBase:SlayerCoins";

fn skill(id: &str, name: &str, is_combat: bool) -> Skill {
    Skill {
        id: id.into(),
        display_name: name.into(),
        icon: String::new(),
        category: None,
        is_combat,
        requirements: vec![],
    }
}

fn currency(id: &str) -> Currency {
    Currency {
        id: id.into(),
        display_name: id.into(),
        display_name_short: id.into(),
        icon: String::new(),
        display_priority: 0,
    }
}

fn item(id: &str, sell: i64, capabilities: ItemCapabilities) -> Item {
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

fn shop_unlock(id: &str, gp_cost: i64) -> ShopPurchase {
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

fn req_shop(id: &str) -> Requirement {
    Requirement {
        is_or: false,
        kind: RequirementKind::ShopPurchase {
            purchase_id: id.into(),
            amount: 1,
        },
    }
}

fn req_level(skill_id: &str, level: u32) -> Requirement {
    Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: skill_id.into(),
            level,
        },
    }
}

fn easy_cat() -> MasteryGuildCategory {
    MasteryGuildCategory {
        id: "easy".into(),
        display_name: "Easy".into(),
        icon: String::new(),
        base_points: 1,
        requirements: vec![],
        display_requirements: vec![],
    }
}

fn add_rank(c: &mut GameCatalog, skill_id: &str, id: &str, pct: f64) {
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

fn add_combat_foundation(c: &mut GameCatalog) {
    for (id, name) in [
        ("MelvorBase:Attack", "Attack"),
        ("MelvorBase:Strength", "Strength"),
        ("MelvorBase:Defence", "Defence"),
        ("MelvorBase:Hitpoints", "Hitpoints"),
        ("MelvorBase:Ranged", "Ranged"),
        ("MelvorBase:Magic", "Magic"),
        ("MelvorBase:Slayer", "Slayer"),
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
        "MelvorBase:Crossbow".into(),
        WeaponType {
            id: "MelvorBase:Crossbow".into(),
            display_name: "Crossbow".into(),
            stances: vec!["MelvorBase:Accurate".into()],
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

fn enemy(id: &str, hp: u32, atk: u32, str_lvl: u32, str_bonus: f64, atk_int_ms: f64) -> Enemy {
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

fn equip_item(
    id: &str,
    sell: i64,
    slot: &str,
    weapon: Option<WeaponCapability>,
    bonuses: Option<ModifierBundle>,
    light: Option<i64>,
) -> Item {
    let mut bundle = bonuses.unwrap_or_default();
    if let Some(l) = light {
        bundle.component.push(mi2_data::ComponentModifier {
            stat: mi2_data::StatKey {
                stats_type: "MelvorBase:Character".into(),
                name: "FlatLight".into(),
            },
            value: l as f64,
            local_context: None,
            from_context: None,
            condition: None,
            scaling: None,
        });
    }
    let has_bonuses = !bundle.component.is_empty() || !bundle.global.is_empty();
    item(
        id,
        sell,
        ItemCapabilities {
            equipment: Some(EquipmentCapability {
                equipment_type: "MelvorBase:CombatEquipment".into(),
                occupies_slots: vec![slot.into()],
                requirements: vec![],
                stats: CombatStatsBlock::default(),
                bonuses: has_bonuses.then_some(bundle),
                can_equip_quantity: slot == "MelvorBase:Ammo",
                attacks: vec![],
                ammo_type: None,
                consumes_on: vec![],
            }),
            weapon,
            ..Default::default()
        },
    )
}

#[test]
fn planner_rejects_invalid_setup_budget_and_replan_excludes_failed_combat_setup() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    c.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    c.items.insert(
        "trophy".into(),
        item("trophy", 5, ItemCapabilities::default()),
    );
    // Risky fast enemy passes initial analytical screen? No, even lethal triggers reject_fight
    // and exercises the replan loop from starting bank + warning message!
    let mut lethal = enemy("lethal_boss", 5, 99, 99, 900.0, 250.0);
    lethal.drops.fixed_items.push(ItemRange {
        item_id: "trophy".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    c.enemies.insert(lethal.id.clone(), lethal);
    let mut safe = enemy("safe_mob", 6, 1, 1, 0.0, 5000.0);
    safe.drops.fixed_items.push(ItemRange {
        item_id: "trophy".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    c.enemies.insert(safe.id.clone(), safe);
    c.combat_areas.insert(
        "lethal_area".into(),
        CombatArea {
            id: "lethal_area".into(),
            display_name: "Lethal Area".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["lethal_boss".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.combat_areas.insert(
        "safe_area".into(),
        CombatArea {
            id: "safe_area".into(),
            display_name: "Safe Area".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["safe_mob".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    add_rank(&mut c, "MelvorBase:Attack", "atk_r1", 1.0);
    c.mastery_guild_tasks.insert(
        "kill_lethal".into(),
        MasteryGuildTask {
            id: "kill_lethal".into(),
            skill_id: Some("MelvorBase:Attack".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": { "Enemy": "lethal_boss", "MaxProgress": 1 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Hitpoints", 10);
    p.set_skill_level("MelvorBase:Attack", 10);
    p.set_skill_level("MelvorBase:Strength", 10);
    p.set_skill_level("MelvorBase:Defence", 1);
    p.skill_loadouts.insert(
        "MelvorBase:Combat".into(),
        SkillLoadout {
            attack_stance: Some("MelvorBase:Stab".into()),
            ..Default::default()
        },
    );

    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());
    // Negative setup_hours rejected cleanly
    let bad_req = PlannerRequest {
        profile: p.clone(),
        goal: Goal::Mastery {
            skill_id: "MelvorBase:Attack".into(),
            rank_id: Some("atk_r1".into()),
            min_thieving_success_chance: None,
        },
        max_upgrades: 0,
        setup_hours: -1.0,
        deep: false,
        excluded_skills: Default::default(),
    };
    assert!(matches!(
        plan_route(&runner, &bad_req, &SimJobToken::new()),
        Err(SimError::InvalidTarget(_))
    ));
    let req = PlannerRequest {
        setup_hours: 0.0,
        ..bad_req
    };
    let report = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
    assert!(report.fastest.is_none());
    assert!(!report.rejected.is_empty());
}

#[test]
fn planner_combat_owned_ammo_mismatch_and_dark_area_non_base_style_light() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    // Base weapon: Melee sword; owned alternative: Bow + Arrow (with mismatched Ammo slot), Crossbow + Bolt, plus Lantern (light).
    let sword = equip_item(
        "sword",
        10,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Melee".into(),
            damage_type: "MelvorBase:Physical".into(),
            elements: vec![],
            required_ammo_type: None,
        }),
        None,
        None,
    );
    let bow = equip_item(
        "bow",
        20,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Bow".into(),
            damage_type: "MelvorBase:Physical".into(),
            elements: vec![],
            required_ammo_type: Some("MelvorBase:Arrows".into()),
        }),
        None,
        None,
    );
    let mut arrow = equip_item("arrow", 2, "MelvorBase:Ammo", None, None, None);
    arrow.capabilities.equipment.as_mut().unwrap().ammo_type = Some("MelvorBase:Arrows".into());
    let mut bolt = equip_item("bolt", 3, "MelvorBase:Ammo", None, None, None);
    bolt.capabilities.equipment.as_mut().unwrap().ammo_type = Some("MelvorBase:Bolts".into());
    let lantern = equip_item("lantern", 50, "MelvorBase:Offhand", None, None, Some(30));
    let mut food = item(
        "food",
        5,
        ItemCapabilities {
            food: Some(FoodCapability {
                base_healing: 60,
                bonuses: None,
                bonuses_component: None,
            }),
            ..Default::default()
        },
    );
    food.capabilities.equipment = None;
    for it in [sword, bow, arrow, bolt, lantern, food] {
        c.items.insert(it.id.clone(), it);
    }
    let e = enemy("dark_mob", 8, 5, 5, 10.0, 2400.0);
    c.enemies.insert(e.id.clone(), e);
    c.combat_areas.insert(
        "dark_area".into(),
        CombatArea {
            id: "dark_area".into(),
            display_name: "Dark Area".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 20,
            enemies: vec!["dark_mob".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.dungeons.insert(
        "dark_dungeon".into(),
        Dungeon {
            id: "dark_dungeon".into(),
            display_name: "Dark Dungeon".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 25,
            waves: vec![DungeonWave {
                count: 1,
                enemies: vec![DungeonWaveEnemy {
                    enemy_id: "dark_mob".into(),
                    weight: 1.0,
                }],
            }],
            rewards: DropPool::default(),
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.slayer_masters.insert(
        "slayer_m".into(),
        SlayerMaster {
            id: "slayer_m".into(),
            display_name: "Master".into(),
            icon: String::new(),
            areas: vec!["dark_area".into()],
            unlock_requirements: vec![req_shop("pass_slayer")],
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
        },
    );
    c.shop_purchases
        .insert("pass_slayer".into(), shop_unlock("pass_slayer", 100));
    c.shop_purchases
        .insert("auto_water".into(), shop_unlock("auto_water", 50));
    c.skills.insert(
        "MelvorBase:Farming".into(),
        skill("MelvorBase:Farming", "Farming", false),
    );
    c.farming_categories.insert(
        "herb".into(),
        FarmingCategory {
            id: "herb".into(),
            display_name: "Herb".into(),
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
    c.farming_plots.insert(
        "plot1".into(),
        FarmingPlot {
            id: "plot1".into(),
            display_name: "Plot".into(),
            category: "herb".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_recipes.insert(
        "herb_crop".into(),
        FarmingRecipe {
            id: "herb_crop".into(),
            display_name: "Herb Crop".into(),
            icon: String::new(),
            category: "herb".into(),
            base_experience: 10.0,
            base_interval: 60_000.0,
            product: ItemQty {
                item_id: "food".into(),
                quantity: 2,
            },
            ingredients: CostBundle::default(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![req_shop("auto_water")],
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
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Hitpoints", 25);
    p.set_skill_level("MelvorBase:Attack", 15);
    p.set_skill_level("MelvorBase:Strength", 15);
    p.set_skill_level("MelvorBase:Defence", 15);
    p.set_skill_level("MelvorBase:Ranged", 15);
    p.owned_pool.set_bank_quantity("bow", 1);
    p.owned_pool.set_bank_quantity("arrow", 200);
    p.owned_pool.set_bank_quantity("bolt", 200);
    p.owned_pool.set_bank_quantity("lantern", 1);
    p.owned_pool.set_bank_quantity("food", 100);
    // Start Melee with mismatched Ammo slot ("bolt" while switching to "bow" which equips "arrow").
    let mut combat = SkillLoadout {
        attack_stance: Some("MelvorBase:Stab".into()),
        ammo: Some(ConsumableSlotConfig::new("bolt", DepletionMode::Deplete)),
        food: Some(ConsumableSlotConfig::new("food", DepletionMode::Deplete)),
        ..Default::default()
    };
    combat
        .equipment
        .insert("MelvorBase:Weapon".into(), "sword".into());
    combat
        .equipment
        .insert("MelvorBase:Ammo".into(), "bolt".into());
    p.skill_loadouts.insert("MelvorBase:Combat".into(), combat);

    let req = CombatBlockRequest {
        target: CombatTarget::EnemyInArea {
            enemy_id: "dark_mob".into(),
            area_id: "dark_area".into(),
        },
        duration_hours: Some(0.05),
        trials: 8,
        include_owned_alternatives: true,
        seed: 7,
        ..Default::default()
    };
    let block = plan_combat_block(&c, &p, &req, &SimJobToken::new()).unwrap();
    assert!(
        block.candidates.iter().any(|cand| cand.feasible),
        "expected feasible combat candidate in dark area"
    );
    assert!(
        block
            .candidates
            .iter()
            .any(|cand| cand.label.contains("Ranged") || cand.label.contains("Light")),
        "expected owned Ranged or Light candidate, got {:?}",
        block
            .candidates
            .iter()
            .map(|c| c.label.as_str())
            .collect::<Vec<_>>()
    );

    // Also exercise planner shortlist + combat_gate on dungeon and slayer master.
    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());
    let d_req = PlannerRequest {
        profile: p.clone(),
        goal: Goal::Combat {
            target: CombatTarget::Dungeon("dark_dungeon".into()),
            duration_hours: Some(0.05),
            loadout_override: None,
            fighting_slayer_task: false,
        },
        max_upgrades: 1,
        setup_hours: 1.0,
        deep: false,
        excluded_skills: Default::default(),
    };
    let d_rep = plan_route(&runner, &d_req, &SimJobToken::new()).unwrap();
    assert!(d_rep.evaluated > 0);
    let s_req = PlannerRequest {
        profile: p,
        goal: Goal::Combat {
            target: CombatTarget::SlayerMaster("slayer_m".into()),
            duration_hours: Some(0.05),
            loadout_override: None,
            fighting_slayer_task: true,
        },
        max_upgrades: 1,
        setup_hours: 1.0,
        deep: false,
        excluded_skills: Default::default(),
    };
    let s_rep = plan_route(&runner, &s_req, &SimJobToken::new()).unwrap();
    assert!(s_rep.fastest.is_none());
}

#[test]
fn agility_guild_technique_and_course_stat_goals_plan_and_replay() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Agility".into(),
        skill("MelvorBase:Agility", "Agility", false),
    );
    c.skills.insert(
        "MelvorBase:Hitpoints".into(),
        skill("MelvorBase:Hitpoints", "Hitpoints", true),
    );
    c.currencies.insert(GP.into(), currency(GP));
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    c.agility_techniques.insert(
        "tech1".into(),
        AgilityTechnique {
            id: "tech1".into(),
            display_name: "Tech 1".into(),
            icon: String::new(),
            level_cap: 10,
            unlock_requirements: vec![],
            difficulty_met_bonuses: vec![],
            training_location: None,
        },
    );
    c.agility_obstacles.insert(
        "obs1".into(),
        AgilityObstacle {
            id: "obs1".into(),
            display_name: "Obs 1".into(),
            icon: String::new(),
            base_interval: 1000.0,
            technique: Some("tech1".into()),
            difficulty: 1.0,
            damage: 0.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: vec![],
        },
    );
    c.agility_course_paths.insert(
        "path1".into(),
        AgilityCoursePath {
            id: "path1".into(),
            display_name: "Path 1".into(),
            obstacles: vec!["obs1".into()],
            base_experience: 10.0,
            base_technique_experience: 100.0,
            random_obstacle_products: vec![],
        },
    );
    c.agility_courses.insert(
        "course1".into(),
        AgilityCourse {
            id: "course1".into(),
            display_name: "Course 1".into(),
            icon: String::new(),
            location: "loc1".into(),
            paths: vec!["path1".into()],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: vec![],
            gives_technique_xp: true,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    add_rank(&mut c, "MelvorBase:Agility", "ag_r1", 1.0);
    c.mastery_guild_tasks.insert(
        "tech_lvl".into(),
        MasteryGuildTask {
            id: "tech_lvl".into(),
            skill_id: Some("MelvorBase:Agility".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:AgilityTechniqueLevel",
                "Data": { "Technique": "tech1", "Level": 2 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "course_laps".into(),
        MasteryGuildTask {
            id: "course_laps".into(),
            skill_id: Some("MelvorBase:Agility".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:AgilityCourseStatistic",
                "Data": {
                    "Statistic": "MelvorBase:AgilityCourseCompletions",
                    "Course": "course1",
                    "Value": 2
                }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Agility", 10);
    p.set_skill_level("MelvorBase:Hitpoints", 20);
    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());
    let req = PlannerRequest {
        profile: p,
        goal: Goal::Mastery {
            skill_id: "MelvorBase:Agility".into(),
            rank_id: Some("ag_r1".into()),
            min_thieving_success_chance: None,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        deep: false,
        excluded_skills: Default::default(),
    };
    let report = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
    let fastest = report.fastest.as_ref().unwrap_or_else(|| {
        panic!(
            "expected solvable Agility mastery route, rejected: {:?}",
            report.rejected
        )
    });
    assert!(
        fastest.hours > 0.0 && fastest.hours.is_finite(),
        "expected finite positive hours, got {}",
        fastest.hours
    );
    assert!(
        fastest
            .steps
            .iter()
            .any(|s| s.step.activity_id.contains("course1") || s.step.label.contains("Course 1")),
        "expected Agility course1 step, got {:?}",
        fastest
            .steps
            .iter()
            .map(|s| (&s.step.activity_id, &s.step.label))
            .collect::<Vec<_>>()
    );
    assert!(
        fastest.steps.iter().all(|s| s.step.complete),
        "expected all Agility route steps to complete: {:?}",
        fastest.steps
    );
    assert!(
        fastest.completed == fastest.trials && fastest.trials > 0,
        "expected all trials completed: {}/{}",
        fastest.completed,
        fastest.trials
    );
}

#[test]
fn ranching_mastery_opens_locked_pen_and_reserves_dedicated_enclosure() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Ranching".into(),
        skill("MelvorBase:Ranching", "Ranching", false),
    );
    c.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    c.currencies.insert(GP.into(), currency(GP));
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    c.items
        .insert("log".into(), item("log", 10, ItemCapabilities::default()));
    c.items
        .insert("egg".into(), item("egg", 2, ItemCapabilities::default()));
    c.items
        .insert("wool".into(), item("wool", 3, ItemCapabilities::default()));
    c.woodcutting_recipes.insert(
        "cut_log".into(),
        WoodcuttingRecipe {
            id: "cut_log".into(),
            display_name: "Cut Log".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 500.0,
            product: ItemQty {
                item_id: "log".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_lands.insert(
        "land1".into(),
        RanchingLand {
            id: "land1".into(),
            display_name: "Land 1".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_lands.insert(
        "land2".into(),
        RanchingLand {
            id: "land2".into(),
            display_name: "Land 2".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![req_level("MelvorBase:Woodcutting", 2)],
            display_requirements: vec![],
        },
    );
    c.ranching_enclosures.insert(
        "pen_shared".into(),
        RanchingEnclosure {
            id: "pen_shared".into(),
            display_name: "Shared Pen".into(),
            icon: String::new(),
            category: None,
            animals: vec!["chicken".into(), "sheep".into()],
            animal_limit: 2,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_animals.insert(
        "chicken".into(),
        RanchingAnimal {
            id: "chicken".into(),
            display_name: "Chicken".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 7_200_000.0,
            product_interval: 600_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "egg".into(),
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
    c.ranching_animals.insert(
        "sheep".into(),
        RanchingAnimal {
            id: "sheep".into(),
            display_name: "Sheep".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 7_200_000.0,
            product_interval: 600_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "wool".into(),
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
    add_rank(&mut c, "MelvorBase:Ranching", "r_r1", 1.0);
    c.mastery_guild_tasks.insert(
        "same_chicken".into(),
        MasteryGuildTask {
            id: "same_chicken".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:RanchingSameAnimalCount",
                "Data": { "Animal": "chicken", "MinimumCount": 2 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "wool_task".into(),
        MasteryGuildTask {
            id: "wool_task".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ActionGainItem",
                "Data": { "Item": "wool", "MaxProgress": 2 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "pet_task".into(),
        MasteryGuildTask {
            id: "pet_task".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:RanchingPetAnimal",
                "Data": {}
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Ranching", 10);
    p.set_skill_level("MelvorBase:Woodcutting", 1);
    p.ranching.unlocked_lands.insert("land1".into());
    p.ranching.enclosures.insert(
        "land1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "pen_shared".into(),
            active_upgrades: Default::default(),
            animals: vec![],
            auto_buy_animals: Default::default(),
        },
    );
    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());
    let req = PlannerRequest {
        profile: p,
        goal: Goal::Mastery {
            skill_id: "MelvorBase:Ranching".into(),
            rank_id: Some("r_r1".into()),
            min_thieving_success_chance: None,
        },
        max_upgrades: 1,
        setup_hours: 1.0,
        deep: true,
        excluded_skills: Default::default(),
    };
    let report = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
    assert!(report.evaluated > 0);
}

fn comp_mod(stats_type: &str, name: &str, value: f64) -> ComponentModifier {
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

fn make_area(id: &str, enemies: Vec<&str>, darkness: i64, reqs: Vec<Requirement>) -> CombatArea {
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
        unlock_requirements: reqs,
        display_requirements: vec![],
    }
}

fn make_ranch_animal(id: &str, product_id: &str, requires_pets: bool) -> RanchingAnimal {
    RanchingAnimal {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        icon: String::new(),
        category: None,
        base_experience: 12.0,
        purchase_costs: CostBundle::default(),
        base_variant_interval: 0.0,
        lifespan_interval: 7_200_000.0,
        product_interval: 600_000.0,
        base_variant: None,
        variants: vec![],
        products: vec![ItemQty {
            item_id: product_id.into(),
            quantity: 1,
        }],
        eats: vec![],
        treats: vec![],
        requires_pets,
        pack_satisfaction_bonuses: vec![],
        requirements: vec![],
        display_requirements: vec![],
    }
}

fn make_wc_recipe(
    id: &str,
    product_id: &str,
    xp: f64,
    interval_ms: f64,
    reqs: Vec<Requirement>,
) -> WoodcuttingRecipe {
    WoodcuttingRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: xp,
        base_interval: interval_ms,
        product: ItemQty {
            item_id: product_id.into(),
            quantity: 1,
        },
        base_max_health: 1,
        random_products_per_hit: vec![],
        random_products_per_cut: vec![],
        requirements: reqs,
        display_requirements: vec![],
    }
}

#[test]
fn fight_condition_errors_slayer_enemy_loadout_and_combat_setup_replan() {
    let build_slayer_catalog = |cond_goal: serde_json::Value| {
        let mut c = GameCatalog::default();
        add_combat_foundation(&mut c);
        c.mastery_guild_categories.insert("easy".into(), easy_cat());
        let mob = enemy("slayer_rat", 4, 1, 1, -100.0, 20000.0);
        c.enemies.insert(mob.id.clone(), mob);
        c.items.insert(
            "sl_food".into(),
            item(
                "sl_food",
                1,
                ItemCapabilities {
                    food: Some(FoodCapability {
                        base_healing: 100,
                        bonuses: None,
                        bonuses_component: None,
                    }),
                    ..Default::default()
                },
            ),
        );
        c.combat_areas.insert(
            "slayer_cave".into(),
            make_area("slayer_cave", vec!["slayer_rat"], 0, vec![]),
        );
        c.slayer_masters.insert(
            "sm_basic".into(),
            SlayerMaster {
                id: "sm_basic".into(),
                display_name: "Basic Master".into(),
                icon: String::new(),
                areas: vec!["slayer_cave".into()],
                unlock_requirements: vec![],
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
            },
        );
        add_rank(&mut c, "MelvorBase:Slayer", "sl_r1", 1.0);
        c.mastery_guild_tasks.insert(
            "slayer_cond_task".into(),
            MasteryGuildTask {
                id: "slayer_cond_task".into(),
                skill_id: Some("MelvorBase:Slayer".into()),
                category: "easy".into(),
                custom_description: None,
                goal: None,
                condition_goal: Some(cond_goal),
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        c.acquisition_index = AcquisitionIndex::build(&c);
        c
    };

    let mut base_profile = PlayerProfile::default();
    base_profile.set_skill_level("MelvorBase:Hitpoints", 99);
    base_profile.set_skill_level("MelvorBase:Attack", 30);
    base_profile.set_skill_level("MelvorBase:Strength", 30);
    base_profile.set_skill_level("MelvorBase:Defence", 99);
    base_profile.set_skill_level("MelvorBase:Slayer", 10);
    base_profile.owned_pool.set_bank_quantity("sl_food", 200);
    base_profile
        .owned_pool
        .set_consumable_quantity("sl_food", 200);
    let combat_lo = SkillLoadout {
        attack_stance: Some("MelvorBase:Stab".into()),
        food: Some(ConsumableSlotConfig::new("sl_food", DepletionMode::Deplete)),
        ..Default::default()
    };
    base_profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), combat_lo.clone());
    // Enemy-specific Slayer loadout exercises combat::draw_goal enemy_loadouts branch.
    base_profile
        .slayer_preferences
        .enemy_loadouts
        .insert("slayer_rat".into(), combat_lo);

    // 1a. Missing "Statistic" key in SlayerMasterStatistic -> fight.rs L129
    let c_missing = build_slayer_catalog(json!({
        "Type": "MelvorBase:SlayerMasterStatistic",
        "Data": { "Master": "sm_basic", "Value": 1 }
    }));
    let rep_missing = plan_route(
        &SimRunner::new(Arc::new(c_missing), PlayerProfile::default()),
        &PlannerRequest {
            profile: base_profile.clone(),
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Slayer".into(),
                rank_id: Some("sl_r1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            deep: false,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(rep_missing.fastest.is_none());
    assert!(
        rep_missing
            .rejected
            .iter()
            .any(|r| r.contains("missing Statistic")),
        "expected missing Statistic rejection, got {:?}",
        rep_missing.rejected
    );

    // 1b. Unsupported SlayerMasterStatistic stat -> fight.rs L157-160
    let c_unsup = build_slayer_catalog(json!({
        "Type": "MelvorBase:SlayerMasterStatistic",
        "Data": {
            "Master": "sm_basic",
            "Statistic": "MelvorBase:SlayerMasterTasksSkipped",
            "Value": 1
        }
    }));
    let rep_unsup = plan_route(
        &SimRunner::new(Arc::new(c_unsup), PlayerProfile::default()),
        &PlannerRequest {
            profile: base_profile.clone(),
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Slayer".into(),
                rank_id: Some("sl_r1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            deep: false,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(rep_unsup.fastest.is_none());
    assert!(
        rep_unsup
            .rejected
            .iter()
            .any(|r| r.contains("Unsupported combat condition")),
        "expected Unsupported combat condition rejection, got {:?}",
        rep_unsup.rejected
    );

    // 1c. Valid SlayerMasterTasksCompleted with enemy_loadouts -> succeeds cleanly.
    let c_valid = build_slayer_catalog(json!({
        "Type": "MelvorBase:SlayerMasterStatistic",
        "Data": {
            "Master": "sm_basic",
            "Statistic": "MelvorBase:SlayerMasterTasksCompleted",
            "Value": 1
        }
    }));
    let rep_valid = plan_route(
        &SimRunner::new(Arc::new(c_valid), PlayerProfile::default()),
        &PlannerRequest {
            profile: base_profile.clone(),
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Slayer".into(),
                rank_id: Some("sl_r1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            deep: false,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    let sl_route = rep_valid
        .fastest
        .as_ref()
        .expect("slayer mastery route should succeed");
    assert!(
        sl_route
            .warnings
            .iter()
            .any(|w| w.contains("Slayer starts with a new assignment")),
        "expected Slayer assignment warning, got {:?}",
        sl_route.warnings
    );

    // 1d. Borderline combat setup passes short 0.05h probe in matchup::measure (no deaths)
    //     but dies over the full 120-kill goal in quote_fight -> ctx.reject_fight ->
    //     plan_route replans from starting bank, excludes risky_mob, and wins with safe_mob!
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    c.items.insert(
        "medal".into(),
        item("medal", 5, ItemCapabilities::default()),
    );
    // risky_mob: faster kill (HP lvl 8 = 80 raw HP) than safe_mob (HP lvl 12 = 120 raw HP),
    // worst-case hit ~23 << 990 HP so player survives the 0.05h (180s) probe in
    // matchup::measure with no food (~576 net dmg < 990 HP),
    // but bleeds out over 150 kills (~700s, ~2200 net dmg > 990 HP) in quote_fight ->
    // reject_fight -> replan to safe_mob!
    let mut risky = enemy("risky_mob", 8, 50, 1, 0.0, 2200.0);
    risky.drops.fixed_items.push(ItemRange {
        item_id: "medal".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    c.enemies.insert(risky.id.clone(), risky);
    // safe_mob: slower (HP lvl 12 = 120 raw HP, 60s attack interval, negative str bonus), always survivable.
    let mut safe = enemy("safe_mob", 12, 1, 1, -100.0, 60000.0);
    safe.drops.fixed_items.push(ItemRange {
        item_id: "medal".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    c.enemies.insert(safe.id.clone(), safe);
    c.combat_areas.insert(
        "risky_area".into(),
        make_area("risky_area", vec!["risky_mob"], 0, vec![]),
    );
    c.combat_areas.insert(
        "safe_area".into(),
        make_area("safe_area", vec!["safe_mob"], 0, vec![]),
    );
    add_rank(&mut c, "MelvorBase:Attack", "atk_r1", 1.0);
    c.mastery_guild_tasks.insert(
        "collect_medals".into(),
        MasteryGuildTask {
            id: "collect_medals".into(),
            skill_id: Some("MelvorBase:Attack".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": {
                    "Statistic": "MelvorBase:BankItemFound",
                    "Item": "medal",
                    "Value": 150
                }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Hitpoints", 99);
    p.set_skill_level("MelvorBase:Attack", 30);
    p.set_skill_level("MelvorBase:Strength", 30);
    p.set_skill_level("MelvorBase:Defence", 1);
    // Short 0.05h probe window allows risky_mob to survive initial matchup::measure.
    p.afk_schedule = AfkSchedule::SingleWindow {
        hours: 0.05,
        offline_cap_hours: None,
    };
    p.skill_loadouts.insert(
        "MelvorBase:Combat".into(),
        SkillLoadout {
            attack_stance: Some("MelvorBase:Stab".into()),
            ..Default::default()
        },
    );
    let rep = plan_route(
        &SimRunner::new(Arc::new(c), PlayerProfile::default()),
        &PlannerRequest {
            profile: p,
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Attack".into(),
                rank_id: Some("atk_r1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            deep: false,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    let route = rep
        .fastest
        .as_ref()
        .unwrap_or_else(|| panic!("replan should recover via safe_mob after risky_mob fails quote_fight; warnings={:?} rejected={:?}", rep.warnings, rep.rejected));
    assert!(
        rep.warnings.iter().any(|w| {
            w.contains("Replanned from your starting bank") && w.contains("failed validation")
        }),
        "expected combat replan warning, got warnings={:?}, rejected={:?}, steps={:?}",
        rep.warnings,
        rep.rejected,
        route
            .steps
            .iter()
            .map(|s| &s.step.activity_id)
            .collect::<Vec<_>>()
    );
    assert!(
        route.steps.iter().any(|s| s.step.activity_id == "safe_mob"),
        "expected replanned route to execute safe_mob"
    );
}

#[test]
fn fight_multi_block_calibration_pilot_paid_demand_and_checkin_requote() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    c.items
        .insert("gem".into(), item("gem", 5, ItemCapabilities::default()));
    c.items
        .insert("gem2".into(), item("gem2", 5, ItemCapabilities::default()));
    c.items
        .insert("log".into(), item("log", 10, ItemCapabilities::default()));
    let mut bow = equip_item(
        "hunt_bow",
        20,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Bow".into(),
            damage_type: "MelvorBase:Physical".into(),
            elements: vec![],
            required_ammo_type: Some("MelvorBase:Arrows".into()),
        }),
        None,
        None,
    );
    let bow_stats = &mut bow.capabilities.equipment.as_mut().unwrap().stats.stats;
    bow_stats.insert("MelvorBase:RangedStrengthBonus".into(), 100.0);
    bow_stats.insert("MelvorBase:RangedAttackBonus".into(), 100.0);
    let mut arrow = equip_item("hunt_arrow", 1, "MelvorBase:Ammo", None, None, None);
    arrow.capabilities.equipment.as_mut().unwrap().ammo_type = Some("MelvorBase:Arrows".into());
    c.items.insert(bow.id.clone(), bow);
    c.items.insert(arrow.id.clone(), arrow);
    c.woodcutting_recipes.insert(
        "cut_gold_log".into(),
        make_wc_recipe("cut_gold_log", "log", 5.0, 500.0, vec![]),
    );
    c.shop_purchases.insert(
        "buy_hunt_arrow".into(),
        ShopPurchase {
            id: "buy_hunt_arrow".into(),
            display_name: "Buy Hunt Arrows".into(),
            icon: String::new(),
            description: None,
            subcategory: "ammo".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "hunt_arrow".into(),
                    quantity: 50,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 10,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // mob_a: fast HP lvl 4 so Task 1 (kill_mob_a, 1 kill) runs FIRST, dropping wide-range
    // 1..=10_000 gem and gem2 so calibration prefixes exercise pilot_demand (L218 & L225-227)
    // and at least one validation seed rolls fewer drops than order.limit, triggering check-in
    // re-quote (fight.rs L470-483).
    let mut mob_a = enemy("mob_a", 4, 1, 1, -100.0, 20000.0);
    mob_a.drops.fixed_items.push(ItemRange {
        item_id: "gem".into(),
        min_quantity: 1,
        max_quantity: 10_000,
    });
    mob_a.drops.fixed_items.push(ItemRange {
        item_id: "gem2".into(),
        min_quantity: 1,
        max_quantity: 10_000,
    });
    c.enemies.insert(mob_a.id.clone(), mob_a);
    // mob_b & mob_c: higher gems/hr than mob_a so Task 2 (find_gems) and Task 3 (find_gem2)
    // run AFTER mob_a as distinct combat blocks.
    let mut mob_b = enemy("mob_b", 4, 1, 1, -100.0, 20000.0);
    mob_b.drops.fixed_items.push(ItemRange {
        item_id: "gem".into(),
        min_quantity: 12_000,
        max_quantity: 12_000,
    });
    c.enemies.insert(mob_b.id.clone(), mob_b);
    let mut mob_c = enemy("mob_c", 4, 1, 1, -100.0, 20000.0);
    mob_c.drops.fixed_items.push(ItemRange {
        item_id: "gem2".into(),
        min_quantity: 12_000,
        max_quantity: 12_000,
    });
    c.enemies.insert(mob_c.id.clone(), mob_c);
    c.combat_areas.insert(
        "area_a".into(),
        make_area("area_a", vec!["mob_a"], 0, vec![]),
    );
    c.combat_areas.insert(
        "area_b".into(),
        make_area("area_b", vec!["mob_b"], 0, vec![]),
    );
    c.combat_areas.insert(
        "area_c".into(),
        make_area("area_c", vec!["mob_c"], 0, vec![]),
    );
    add_rank(&mut c, "MelvorBase:Ranged", "rng_r1", 1.0);
    c.mastery_guild_tasks.insert(
        "kill_mob_a".into(),
        MasteryGuildTask {
            id: "kill_mob_a".into(),
            skill_id: Some("MelvorBase:Ranged".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": { "Enemy": "mob_a", "MaxProgress": 1 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "find_gems".into(),
        MasteryGuildTask {
            id: "find_gems".into(),
            skill_id: Some("MelvorBase:Ranged".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": {
                    "Statistic": "MelvorBase:BankItemFound",
                    "Item": "gem",
                    "Value": 30_000
                }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "find_gem2".into(),
        MasteryGuildTask {
            id: "find_gem2".into(),
            skill_id: Some("MelvorBase:Ranged".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": {
                    "Statistic": "MelvorBase:BankItemFound",
                    "Item": "gem2",
                    "Value": 30_000
                }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Hitpoints", 99);
    p.set_skill_level("MelvorBase:Ranged", 30);
    p.set_skill_level("MelvorBase:Defence", 99);
    p.set_skill_level("MelvorBase:Woodcutting", 10);
    p.owned_pool.set_bank_quantity("hunt_bow", 1);
    // Start with a few arrows so paid_demand must procure more via buy_hunt_arrow.
    p.owned_pool.set_bank_quantity("hunt_arrow", 3);
    p.owned_pool.set_consumable_quantity("hunt_arrow", 3);
    p.owned_pool.set_currency(GP, 500);
    let mut combat = SkillLoadout {
        attack_stance: Some("MelvorBase:Accurate".into()),
        ammo: Some(ConsumableSlotConfig::new(
            "hunt_arrow",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    combat
        .equipment
        .insert("MelvorBase:Weapon".into(), "hunt_bow".into());
    combat
        .equipment
        .insert("MelvorBase:Ammo".into(), "hunt_arrow".into());
    p.skill_loadouts.insert("MelvorBase:Combat".into(), combat);

    let report = plan_route(
        &SimRunner::new(Arc::new(c), PlayerProfile::default()),
        &PlannerRequest {
            profile: p,
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Ranged".into(),
                rank_id: Some("rng_r1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            deep: true,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    let route = report.fastest.as_ref().unwrap_or_else(|| {
        panic!(
            "two-block ranged mastery route should succeed; rejected={:?} warnings={:?}",
            report.rejected, report.warnings
        )
    });
    assert!(route.steps.iter().any(|s| s.step.activity_id == "mob_a"));
    assert!(route.steps.iter().any(|s| s.step.activity_id == "mob_b"));
    assert!(
        route
            .steps
            .iter()
            .any(|s| s.step.activity_id.contains("buy_hunt_arrow")),
        "expected ammo procurement step for paid_demand, steps={:?}",
        route
            .steps
            .iter()
            .map(|s| &s.step.activity_id)
            .collect::<Vec<_>>()
    );
    assert!(
        route
            .warnings
            .iter()
            .any(|w| w.contains("check remaining progress")),
        "expected check-in re-quote warning (fight.rs L470-483), got warnings={:?}, steps={:?}, mob_a_outputs={:?}, trials={}",
        route.warnings,
        route
            .steps
            .iter()
            .map(|s| &s.step.activity_id)
            .collect::<Vec<_>>(),
        route
            .steps
            .iter()
            .find(|s| s.step.activity_id == "mob_a")
            .map(|s| &s.step.outputs),
        route.trials
    );
}

#[test]
fn planner_mod_unsafe_supply_replan_error_guards_and_guild_upgrade_limits() {
    // 2a. Unsafe supply source replan: Artisan task needs "herb", whose fastest source is a lethal
    //     combat enemy drop ("deadly_boar"), while a slower Woodcutting source ("gather_herb") is safe.
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    c.skills.insert(
        "MelvorBase:Smithing".into(),
        skill("MelvorBase:Smithing", "Smithing", false),
    );
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    c.items
        .insert("herb".into(), item("herb", 2, ItemCapabilities::default()));
    c.items
        .insert("stew".into(), item("stew", 5, ItemCapabilities::default()));
    c.items.insert(
        "unobtainable".into(),
        item("unobtainable", 1, ItemCapabilities::default()),
    );
    c.items.insert(
        "rare_token".into(),
        item("rare_token", 1, ItemCapabilities::default()),
    );

    // Borderline fast combat drop for "herb": HP lvl 1 (10 raw HP -> 1-hit kill at 2.4s + 3s respawn),
    // atk_int 2000ms -> 1 swing/kill (~11.5 avg dmg vs ~5.4 regen = ~6 net HP/kill on 990 HP),
    // drops 20 herbs/kill (3.7 herb/s vs gather_herb's 0.5 herb/s).
    // mastery/supplies.rs caps leaf probes at 64 items (= only 4 kills, ~24 HP lost << 990 HP -> survives!),
    // so AutoOptimized picks deadly_boar over gather_herb. Then apply_cached_chain runs the full
    // 5000-herb order (= 250 kills -> bleeds out and dies!) -> plans.hazards ->
    // plan_route replans from starting bank around deadly_boar to gather_herb!
    let mut boar = enemy("deadly_boar", 1, 99, 1, 0.0, 2000.0);
    boar.drops.fixed_items.push(ItemRange {
        item_id: "herb".into(),
        min_quantity: 20,
        max_quantity: 20,
    });
    c.enemies.insert(boar.id.clone(), boar);
    c.combat_areas.insert(
        "boar_den".into(),
        make_area("boar_den", vec!["deadly_boar"], 0, vec![]),
    );
    // Safe slower gathering source for "herb" (2 herbs / 4s = 0.5 herb/s).
    let mut gather_herb = make_wc_recipe("gather_herb", "herb", 10.0, 4000.0, vec![]);
    gather_herb.product.quantity = 2;
    c.woodcutting_recipes
        .insert("gather_herb".into(), gather_herb);
    c.artisan_recipes.insert(
        "cook_stew".into(),
        ArtisanRecipe {
            id: "cook_stew".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Forge Stew".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "herb".into(),
                    quantity: 20,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "stew".into(),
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
        "impossible_stew".into(),
        ArtisanRecipe {
            id: "impossible_stew".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Impossible Bar".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "unobtainable".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "rare_token".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c.shop_purchases.insert(
        "limited_token".into(),
        ShopPurchase {
            id: "limited_token".into(),
            display_name: "Limited Token".into(),
            icon: String::new(),
            description: None,
            subcategory: "misc".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "rare_token".into(),
                    quantity: 1,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 1,
                }],
            },
            allow_bulk_purchase: false,
            default_buy_limit: 2,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    add_rank(&mut c, "MelvorBase:Smithing", "ck_r1", 1.0);
    c.mastery_guild_tasks.insert(
        "make_stew".into(),
        MasteryGuildTask {
            id: "make_stew".into(),
            skill_id: Some("MelvorBase:Smithing".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ArtisanCreateRecipe",
                "Data": { "Recipe": "cook_stew", "MaxProgress": 250 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Hitpoints", 99);
    p.set_skill_level("MelvorBase:Attack", 30);
    p.set_skill_level("MelvorBase:Strength", 30);
    p.set_skill_level("MelvorBase:Defence", 1);
    p.set_skill_level("MelvorBase:Woodcutting", 10);
    p.set_skill_level("MelvorBase:Smithing", 10);
    p.afk_schedule = AfkSchedule::SingleWindow {
        hours: 0.05,
        offline_cap_hours: None,
    };
    p.owned_pool.set_currency(GP, 100);
    p.skill_loadouts.insert(
        "MelvorBase:Combat".into(),
        SkillLoadout {
            attack_stance: Some("MelvorBase:Stab".into()),
            ..Default::default()
        },
    );
    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());

    let rep = plan_route(
        &runner,
        &PlannerRequest {
            profile: p.clone(),
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Smithing".into(),
                rank_id: Some("ck_r1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            deep: false,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    let route = rep
        .fastest
        .as_ref()
        .unwrap_or_else(|| panic!("cooking mastery should replan around deadly_boar to gather_herb; rejected={:?} warnings={:?}", rep.rejected, rep.warnings));
    assert!(
        rep.warnings
            .iter()
            .any(|w| w.contains("unsafe supply source")),
        "expected unsafe supply source replan warning, got warnings={:?}, rejected={:?}, steps={:?}",
        rep.warnings,
        rep.rejected,
        route
            .steps
            .iter()
            .map(|s| &s.step.activity_id)
            .collect::<Vec<_>>()
    );
    assert!(
        route
            .steps
            .iter()
            .any(|s| s.step.activity_id == "gather_herb")
    );

    // 2b. Short output_quantity / incomplete funding error guards on Goal::Item.
    let short_rep = plan_route(
        &runner,
        &PlannerRequest {
            profile: p.clone(),
            goal: Goal::Item {
                item_id: "rare_token".into(),
                quantity: 5,
                final_bank: false,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            deep: false,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(short_rep.fastest.is_none());
    assert!(!short_rep.rejected.is_empty());

    // 2c. Hunting trapless combat prep exercises target_skill + loadout injection (L432-440, L501-520)
    //     and excluded_skills guard on upgrade prep (L643-646).
    let mut hc = GameCatalog::default();
    add_combat_foundation(&mut hc);
    hc.skills.insert(
        "MelvorBase:Hunting".into(),
        skill("MelvorBase:Hunting", "Hunting", false),
    );
    hc.items
        .insert("pelt".into(), item("pelt", 5, ItemCapabilities::default()));
    hc.items.insert(
        "snare".into(),
        item(
            "snare",
            2,
            ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "snare_type".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    hc.enemies.insert(
        "dummy_slime".into(),
        enemy("dummy_slime", 4, 1, 1, 0.0, 5000.0),
    );
    hc.combat_areas.insert(
        "slime_field".into(),
        make_area("slime_field", vec!["dummy_slime"], 0, vec![]),
    );
    hc.hunting_animals.insert(
        "fox".into(),
        HuntingAnimal {
            id: "fox".into(),
            display_name: "Fox".into(),
            icon: String::new(),
            location: "forest".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: Some("snare_type".into()),
            base_experience: 20.0,
            log_to_journal: true,
            base_journal_tracking_experience: 5.0,
            base_journal_trapping_experience: 5.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.0,
            base_max_track_interval: 1000.0,
            base_min_trap_interval: 1000.0,
            base_max_trap_interval: 1000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![ChanceItemQty {
                item_id: "pelt".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: true,
            trapless_bonuses: vec![comp_mod(
                "MelvorBase:HuntingAction",
                "PercentTrackInterval",
                -0.5,
            )],
            trapless_requirements: vec![req_level("MelvorBase:Attack", 2)],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    hc.acquisition_index = AcquisitionIndex::build(&hc);
    let mut hp = PlayerProfile::default();
    hp.set_skill_level("MelvorBase:Hitpoints", 20);
    hp.set_skill_level("MelvorBase:Attack", 1);
    hp.set_skill_level("MelvorBase:Strength", 10);
    hp.set_skill_level("MelvorBase:Defence", 10);
    hp.set_skill_level("MelvorBase:Hunting", 1);
    hp.owned_pool.set_bank_quantity("snare", 50);
    hp.owned_pool.set_consumable_quantity("snare", 50);
    hp.skill_loadouts.insert(
        "MelvorBase:Combat".into(),
        SkillLoadout {
            attack_stance: Some("MelvorBase:Stab".into()),
            ..Default::default()
        },
    );
    let mut hunt_lo = SkillLoadout::default();
    hunt_lo.trap = Some(ConsumableSlotConfig::new("snare", DepletionMode::Deplete));
    hp.skill_loadouts
        .insert("MelvorBase:Hunting".into(), hunt_lo);
    let h_runner = SimRunner::new(Arc::new(hc), PlayerProfile::default());
    let h_rep = plan_route(
        &h_runner,
        &PlannerRequest {
            profile: hp.clone(),
            goal: Goal::Level {
                skill_id: "MelvorBase:Hunting".into(),
                level: 3,
                pin: None,
            },
            max_upgrades: 1,
            setup_hours: 2.0,
            deep: true,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(h_rep.fastest.is_some());
    assert!(h_rep.evaluated >= 2);
    // Also exercise excluded_skills guard on upgrade prep (planner/mod.rs L643-646).
    let h_excl = plan_route(
        &h_runner,
        &PlannerRequest {
            profile: hp,
            goal: Goal::Level {
                skill_id: "MelvorBase:Hunting".into(),
                level: 3,
                pin: None,
            },
            max_upgrades: 1,
            setup_hours: 2.0,
            deep: true,
            excluded_skills: BTreeSet::from(["MelvorBase:Attack".into()]),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(h_excl.fastest.is_some());

    // 2d. Op::Guild bonus discovery + reward items/currencies (mastery.rs L535-542) + tight setup limit (mod.rs L889-891).
    let mut gc = GameCatalog::default();
    gc.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    gc.currencies.insert(GP.into(), currency(GP));
    gc.mastery_guild_categories
        .insert("easy".into(), easy_cat());
    gc.items.insert(
        "pine_log".into(),
        item("pine_log", 5, ItemCapabilities::default()),
    );
    gc.items.insert(
        "guild_gift".into(),
        item("guild_gift", 1, ItemCapabilities::default()),
    );
    gc.woodcutting_recipes.insert(
        "cut_pine".into(),
        make_wc_recipe("cut_pine", "pine_log", 15.0, 2000.0, vec![]),
    );
    add_rank(&mut gc, "MelvorBase:Woodcutting", "wc_r1", 1.0);
    gc.mastery_guild_tasks.insert(
        "cut_3_pine".into(),
        MasteryGuildTask {
            id: "cut_3_pine".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:WoodcuttingCutTree",
                "Data": { "MaxProgress": 3 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    gc.mastery_guild_bonuses.insert(
        "wc_speed_bonus".into(),
        MasteryGuildBonus {
            id: "wc_speed_bonus".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            display_name: "WC Speed Bonus".into(),
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::MasteryGuildRank {
                    skill_id: "MelvorBase:Woodcutting".into(),
                    rank_id: "wc_r1".into(),
                },
            }],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                items: vec![ItemQty {
                    item_id: "guild_gift".into(),
                    quantity: 2,
                }],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 50,
                }],
                bonuses: Some(ModifierBundle {
                    component: vec![comp_mod(
                        "MelvorBase:WoodcuttingAction",
                        "PercentInterval",
                        -0.5,
                    )],
                    ..Default::default()
                }),
            },
        },
    );
    gc.acquisition_index = AcquisitionIndex::build(&gc);
    let mut gp = PlayerProfile::default();
    gp.set_skill_level("MelvorBase:Woodcutting", 1);
    gp.owned_pool.set_consumable_quantity("guild_gift", 1);
    let g_runner = SimRunner::new(Arc::new(gc), PlayerProfile::default());
    // Generous setup_hours -> earns WC guild rank & unlocks bonus (with reward items & GP!).
    let g_ok = plan_route(
        &g_runner,
        &PlannerRequest {
            profile: gp.clone(),
            goal: Goal::Level {
                skill_id: "MelvorBase:Woodcutting".into(),
                level: 5,
                pin: None,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            deep: true,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(g_ok.fastest.is_some());
    // Tight setup_hours (0.0001h < 6 seconds) -> Op::Guild exceeds setup limit (mod.rs L889-891).
    let g_tight = plan_route(
        &g_runner,
        &PlannerRequest {
            profile: gp,
            goal: Goal::Level {
                skill_id: "MelvorBase:Woodcutting".into(),
                level: 5,
                pin: None,
            },
            max_upgrades: 1,
            setup_hours: 0.0001,
            deep: true,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(g_tight.fastest.is_some());
}

#[test]
fn pens_and_ranch_matrix_open_guild_pen_legacy_tiers_replacement_and_dedicated_reserve() {
    // 3a. open_guild_pen (all 4 task types: RanchingSameAnimalCount, Item, RanchingPetAnimal, Level)
    //     + open_locked_pen (trains Woodcutting to level 2, buys land, builds pen).
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Ranching".into(),
        skill("MelvorBase:Ranching", "Ranching", false),
    );
    c.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    c.currencies.insert(GP.into(), currency(GP));
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    c.items
        .insert("log".into(), item("log", 10, ItemCapabilities::default()));
    c.items
        .insert("egg".into(), item("egg", 2, ItemCapabilities::default()));
    c.items
        .insert("wool".into(), item("wool", 3, ItemCapabilities::default()));
    c.woodcutting_recipes.insert(
        "cut_log".into(),
        make_wc_recipe("cut_log", "log", 40.0, 500.0, vec![]),
    );
    c.ranching_lands.insert(
        "land_locked".into(),
        RanchingLand {
            id: "land_locked".into(),
            display_name: "Locked Pasture".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![req_level("MelvorBase:Woodcutting", 2)],
            display_requirements: vec![],
        },
    );
    c.ranching_enclosures.insert(
        "pen_all".into(),
        RanchingEnclosure {
            id: "pen_all".into(),
            display_name: "All Pen".into(),
            icon: String::new(),
            category: None,
            animals: vec!["chicken".into(), "sheep".into()],
            animal_limit: 2,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_animals
        .insert("chicken".into(), make_ranch_animal("chicken", "egg", false));
    c.ranching_animals
        .insert("sheep".into(), make_ranch_animal("sheep", "wool", true));
    add_rank(&mut c, "MelvorBase:Ranching", "r_open", 1.0);
    c.mastery_guild_tasks.insert(
        "same_chicken".into(),
        MasteryGuildTask {
            id: "same_chicken".into(),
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
        "same_chicken".into(),
        json!({
            "Type": "MelvorBase:RanchingSameAnimalCount",
            "Data": { "Animal": "chicken", "MinimumCount": 2, "SameEnclosure": true }
        }),
    );
    c.mastery_guild_tasks.insert(
        "gain_wool".into(),
        MasteryGuildTask {
            id: "gain_wool".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ActionGainItemValue",
                "Data": { "Item": "wool", "MaxProgress": 3 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "pet_sheep".into(),
        MasteryGuildTask {
            id: "pet_sheep".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:RanchingPetAnimal",
                "Data": { "MaxProgress": 1 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "ranch_lv2".into(),
        MasteryGuildTask {
            id: "ranch_lv2".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:Level",
                "Data": { "Component": { "Entity": "MelvorBase:Ranching" }, "Level": 2 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    // Start with NO unlocked lands / NO enclosures so all 4 tasks are Locked and open_guild_pen fires!
    let mut p0 = PlayerProfile::default();
    p0.set_skill_level("MelvorBase:Ranching", 1);
    p0.set_skill_level("MelvorBase:Woodcutting", 1);
    let rep_open = plan_route(
        &SimRunner::new(Arc::new(c), PlayerProfile::default()),
        &PlannerRequest {
            profile: p0,
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Ranching".into(),
                rank_id: Some("r_open".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            deep: false,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    let open_route = rep_open
        .fastest
        .as_ref()
        .unwrap_or_else(|| panic!("open_guild_pen + open_locked_pen should train WC, build pen, and finish rank; rejected={:?} warnings={:?}", rep_open.rejected, rep_open.warnings));
    assert!(
        open_route
            .steps
            .iter()
            .any(|s| s.step.activity_id == "cut_log"),
        "expected Woodcutting prerequisite training step"
    );

    // 3b. Dedicated ReservePen inside pens::compare (required=false, L443-456):
    //     land1 has pen_shared (chicken+sheep); land2 is unlocked empty; Mastery needs both animals.
    let mut c2 = GameCatalog::default();
    c2.skills.insert(
        "MelvorBase:Ranching".into(),
        skill("MelvorBase:Ranching", "Ranching", false),
    );
    c2.currencies.insert(GP.into(), currency(GP));
    c2.mastery_guild_categories
        .insert("easy".into(), easy_cat());
    c2.items
        .insert("egg".into(), item("egg", 2, ItemCapabilities::default()));
    c2.items
        .insert("wool".into(), item("wool", 3, ItemCapabilities::default()));
    for lid in ["land1", "land2"] {
        c2.ranching_lands.insert(
            lid.into(),
            RanchingLand {
                id: lid.into(),
                display_name: lid.into(),
                icon: String::new(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    c2.ranching_enclosures.insert(
        "pen_shared".into(),
        RanchingEnclosure {
            id: "pen_shared".into(),
            display_name: "Shared Pen".into(),
            icon: String::new(),
            category: None,
            animals: vec!["chicken".into(), "sheep".into()],
            animal_limit: 2,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c2.ranching_animals
        .insert("chicken".into(), make_ranch_animal("chicken", "egg", false));
    c2.ranching_animals
        .insert("sheep".into(), make_ranch_animal("sheep", "wool", false));
    add_rank(&mut c2, "MelvorBase:Ranching", "r_ded", 1.0);
    c2.mastery_guild_tasks.insert(
        "t_egg".into(),
        MasteryGuildTask {
            id: "t_egg".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ActionGainItemValue",
                "Data": { "Item": "egg", "MaxProgress": 12 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c2.mastery_guild_tasks.insert(
        "t_wool".into(),
        MasteryGuildTask {
            id: "t_wool".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ActionGainItemValue",
                "Data": { "Item": "wool", "MaxProgress": 12 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c2.acquisition_index = AcquisitionIndex::build(&c2);
    let mut p2 = PlayerProfile::default();
    p2.set_skill_level("MelvorBase:Ranching", 10);
    p2.ranching.unlocked_lands.insert("land1".into());
    p2.ranching.unlocked_lands.insert("land2".into());
    p2.ranching.enclosures.insert(
        "land1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "pen_shared".into(),
            active_upgrades: Default::default(),
            animals: vec![],
            auto_buy_animals: Default::default(),
        },
    );
    let rep_ded = plan_route(
        &SimRunner::new(Arc::new(c2), PlayerProfile::default()),
        &PlannerRequest {
            profile: p2,
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Ranching".into(),
                rank_id: Some("r_ded".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 2,
            setup_hours: 10.0,
            deep: true,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(rep_ded.fastest.is_some());
    assert!(rep_ded.evaluated >= 2);

    // 3c. Legacy unlocked_ranching_enclosures fallback (pens.rs:95, ranch.rs:812-817, 858-867),
    //     pinned Goal::Level (pens.rs:60), 5-tier select_enclosure_variants (ranch.rs:1107-1115, 1181-1190),
    //     pareto_minimal_lands, barn upgrade, AND Step-4 enclosure replacement (ranch.rs:588-594)!
    let mut c3 = GameCatalog::default();
    c3.skills.insert(
        "MelvorBase:Ranching".into(),
        skill("MelvorBase:Ranching", "Ranching", false),
    );
    c3.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    c3.currencies.insert(GP.into(), currency(GP));
    for (id, price) in [("log", 5), ("bar", 20), ("egg", 2), ("milk", 4)] {
        c3.items
            .insert(id.into(), item(id, price, ItemCapabilities::default()));
    }
    c3.woodcutting_recipes.insert(
        "cut_log".into(),
        make_wc_recipe("cut_log", "log", 5.0, 500.0, vec![]),
    );
    c3.shop_purchases.insert(
        "buy_bar".into(),
        ShopPurchase {
            id: "buy_bar".into(),
            display_name: "Buy Bar".into(),
            icon: String::new(),
            description: None,
            subcategory: "misc".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "bar".into(),
                    quantity: 1,
                }],
                currencies: vec![],
                bonuses: None,
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 10,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    for (lid, gp_cost) in [("land1", 0), ("land2", 0), ("land3", 10), ("land4", 50)] {
        c3.ranching_lands.insert(
            lid.into(),
            RanchingLand {
                id: lid.into(),
                display_name: lid.into(),
                icon: String::new(),
                costs: CostBundle {
                    items: vec![],
                    currencies: if gp_cost > 0 {
                        vec![CurrencyQty {
                            currency_id: GP.into(),
                            quantity: gp_cost,
                        }]
                    } else {
                        vec![]
                    },
                },
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    // 5-tier coop family (chickens): mixes 1-item and 2-item costs to hit affordable + simpler-kind.
    type CoopSpec<'a> = (&'a str, Option<&'a str>, u32, &'a [(&'a str, i64)]);
    let coop_specs: &[CoopSpec<'_>] = &[
        ("coop_t1", Some("coop_t2"), 2, &[("log", 1)]),
        ("coop_t2", Some("coop_t3"), 4, &[("log", 3)]),
        ("coop_t3", Some("coop_t4"), 6, &[("log", 20)]),
        ("coop_t4", Some("coop_t5"), 8, &[("log", 10), ("bar", 5)]),
        ("coop_t5", None, 12, &[("log", 30), ("bar", 20)]),
    ];
    for &(id, upg, limit, items_cost) in coop_specs {
        c3.ranching_enclosures.insert(
            id.into(),
            RanchingEnclosure {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                category: None,
                animals: vec!["chicken".into()],
                animal_limit: limit,
                costs: CostBundle {
                    items: items_cost
                        .iter()
                        .map(|&(iid, qty)| ItemQty {
                            item_id: iid.into(),
                            quantity: qty,
                        })
                        .collect(),
                    currencies: vec![],
                },
                upgrades_to: upg.map(Into::into),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    // 5-tier barn family (cows): all 1-item-kind unaffordable -> hits mid-capacity stepping stone (L1181-1190)!
    let barn_specs: &[(&str, Option<&str>, u32, i64)] = &[
        ("barn_t1", Some("barn_t2"), 2, 10),
        ("barn_t2", Some("barn_t3"), 4, 30),
        ("barn_t3", Some("barn_t4"), 6, 60),
        ("barn_t4", Some("barn_t5"), 8, 120),
        ("barn_t5", None, 12, 240),
    ];
    for &(id, upg, limit, logs) in barn_specs {
        c3.ranching_enclosures.insert(
            id.into(),
            RanchingEnclosure {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                category: None,
                animals: vec!["cow".into()],
                animal_limit: limit,
                costs: CostBundle {
                    items: vec![ItemQty {
                        item_id: "log".into(),
                        quantity: logs,
                    }],
                    currencies: vec![],
                },
                upgrades_to: upg.map(Into::into),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    c3.ranching_enclosure_upgrades.insert(
        "feeder_upg".into(),
        RanchingEnclosureUpgrade {
            id: "feeder_upg".into(),
            display_name: "Auto Feeder".into(),
            icon: String::new(),
            bonuses: vec![comp_mod(
                "MelvorBase:RanchingAction",
                "PercentProductInterval",
                -0.25,
            )],
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 5,
                }],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c3.ranching_animals
        .insert("chicken".into(), make_ranch_animal("chicken", "egg", false));
    c3.ranching_animals
        .insert("cow".into(), make_ranch_animal("cow", "milk", false));
    c3.acquisition_index = AcquisitionIndex::build(&c3);

    let r3 = SimRunner::new(Arc::new(c3), PlayerProfile::default());

    // Legacy profile: canonical ranching.enclosures is EMPTY; legacy unlocked_ranching_enclosures holds land1 -> coop_t1!
    let mut p_legacy = PlayerProfile::default();
    p_legacy.set_skill_level("MelvorBase:Ranching", 1);
    p_legacy.set_skill_level("MelvorBase:Woodcutting", 10);
    p_legacy.owned_pool.set_bank_quantity("log", 4);
    p_legacy.owned_pool.set_consumable_quantity("log", 4);
    p_legacy.owned_pool.set_currency(GP, 200);
    p_legacy
        .unlocked_ranching_enclosures
        .insert("land1".into(), "coop_t1".into());
    let rep_pin = plan_route(
        &r3,
        &PlannerRequest {
            profile: p_legacy,
            goal: Goal::Level {
                skill_id: "MelvorBase:Ranching".into(),
                level: 2,
                pin: Some(ChainTarget::Passive(PassiveTarget::Ranching {
                    animal_id: "chicken".into(),
                    target_item_id: None,
                })),
            },
            max_upgrades: 2,
            setup_hours: 5.0,
            deep: true,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(rep_pin.fastest.is_some());
    assert!(rep_pin.evaluated >= 2);

    // Step-4 enclosure replacement (ranch.rs:588-594) + mid-capacity stepping stone (L1181-1190) + required=true offers sort (pens.rs:187-191):
    // Both unlocked lands (land1 -> coop_t2, land2 -> coop_t1) are empty built coops; Goal::Item("milk") needs a barn (cow)!
    let mut p_replace = PlayerProfile::default();
    p_replace.set_skill_level("MelvorBase:Ranching", 5);
    p_replace.set_skill_level("MelvorBase:Woodcutting", 10);
    p_replace.ranching.unlocked_lands.insert("land1".into());
    p_replace.ranching.unlocked_lands.insert("land2".into());
    p_replace.ranching.enclosures.insert(
        "land1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "coop_t2".into(),
            active_upgrades: Default::default(),
            animals: vec![],
            auto_buy_animals: Default::default(),
        },
    );
    p_replace.ranching.enclosures.insert(
        "land2".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "coop_t1".into(),
            active_upgrades: Default::default(),
            animals: vec![],
            auto_buy_animals: Default::default(),
        },
    );
    let rep_milk = plan_route(
        &r3,
        &PlannerRequest {
            profile: p_replace,
            goal: Goal::Item {
                item_id: "milk".into(),
                quantity: 2,
                final_bank: false,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            deep: false,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(
        rep_milk.fastest.is_some(),
        "expected replacement of empty coop with barn to produce milk, rejected={:?}",
        rep_milk.rejected
    );
}

#[test]
fn shop_method_gates_dedup_dungeon_unlock_farming_shortlist_and_herblore_guild() {
    // 4a. method_gates L38 (same non-level shop gate, lower-level recipe replaces higher-level recipe)
    //     + Farming shortlist L131-133 (automation_requirements + free_auto_watering_requirements)
    //     + combat_gate L77 (locked Dungeon unlocked via shop purchase) + shortlist L102, L106-110.
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    c.skills.insert(
        "MelvorBase:Farming".into(),
        skill("MelvorBase:Farming", "Farming", false),
    );
    c.items
        .insert("log".into(), item("log", 5, ItemCapabilities::default()));
    c.items.insert(
        "crop_out".into(),
        item("crop_out", 5, ItemCapabilities::default()),
    );
    c.shop_purchases
        .insert("axe_pass".into(), shop_unlock("axe_pass", 10));
    c.shop_purchases
        .insert("dungeon_key".into(), shop_unlock("dungeon_key", 10));
    c.shop_purchases
        .insert("auto_water".into(), shop_unlock("auto_water", 10));
    c.shop_purchases
        .insert("free_water".into(), shop_unlock("free_water", 10));
    let mut combat_scroll = shop_unlock("combat_scroll", 10);
    combat_scroll.provides.bonuses = Some(ModifierBundle {
        component: vec![comp_mod(
            "MelvorBase:Character",
            "FlatMeleeStrengthBonus",
            10.0,
        )],
        ..Default::default()
    });
    c.shop_purchases
        .insert(combat_scroll.id.clone(), combat_scroll);

    // Base tree (lv1) + two shop-gated trees with SAME shop requirement:
    // "a_tree_hi" (lv5, higher XP/hr so ordered before "b_tree_lo" in methods) and "b_tree_lo" (lv2)!
    c.woodcutting_recipes.insert(
        "base_tree".into(),
        make_wc_recipe("base_tree", "log", 20.0, 2000.0, vec![]),
    );
    c.woodcutting_recipes.insert(
        "a_tree_hi".into(),
        make_wc_recipe(
            "a_tree_hi",
            "log",
            200.0,
            1000.0,
            vec![req_shop("axe_pass"), req_level("MelvorBase:Woodcutting", 5)],
        ),
    );
    c.woodcutting_recipes.insert(
        "b_tree_lo".into(),
        make_wc_recipe(
            "b_tree_lo",
            "log",
            100.0,
            1000.0,
            vec![req_shop("axe_pass"), req_level("MelvorBase:Woodcutting", 2)],
        ),
    );

    // Locked Dungeon requiring dungeon_key
    c.enemies
        .insert("dung_rat".into(), enemy("dung_rat", 5, 1, 1, 0.0, 5000.0));
    c.dungeons.insert(
        "locked_dungeon".into(),
        Dungeon {
            id: "locked_dungeon".into(),
            display_name: "Locked Dungeon".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            waves: vec![DungeonWave {
                count: 1,
                enemies: vec![DungeonWaveEnemy {
                    enemy_id: "dung_rat".into(),
                    weight: 1.0,
                }],
            }],
            rewards: DropPool::default(),
            passives: vec![],
            effect: None,
            unlock_requirements: vec![req_shop("dungeon_key")],
            display_requirements: vec![],
        },
    );

    // Farming crop with automation_requirements and free_auto_watering_requirements
    c.farming_categories.insert(
        "herb".into(),
        FarmingCategory {
            id: "herb".into(),
            display_name: "Herb".into(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: true,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_plots.insert(
        "plot1".into(),
        FarmingPlot {
            id: "plot1".into(),
            display_name: "Plot 1".into(),
            category: "herb".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_recipes.insert(
        "herb_crop".into(),
        FarmingRecipe {
            id: "herb_crop".into(),
            display_name: "Herb Crop".into(),
            icon: String::new(),
            category: "herb".into(),
            base_experience: 120.0,
            base_interval: 60_000.0,
            product: ItemQty {
                item_id: "crop_out".into(),
                quantity: 2,
            },
            ingredients: CostBundle::default(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: vec![req_shop("auto_water")],
            free_auto_watering_requirements: vec![req_shop("free_water")],
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            can_water: Some(true),
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Woodcutting", 1);
    p.set_skill_level("MelvorBase:Farming", 1);
    p.set_skill_level("MelvorBase:Hitpoints", 25);
    p.set_skill_level("MelvorBase:Attack", 15);
    p.set_skill_level("MelvorBase:Strength", 15);
    p.set_skill_level("MelvorBase:Defence", 15);
    p.owned_pool.set_currency(GP, 500);
    p.farming.unlocked_plots.insert("plot1".into());
    p.skill_loadouts.insert(
        "MelvorBase:Combat".into(),
        SkillLoadout {
            attack_stance: Some("MelvorBase:Stab".into()),
            ..Default::default()
        },
    );
    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());

    let wc_rep = plan_route(
        &runner,
        &PlannerRequest {
            profile: p.clone(),
            goal: Goal::Level {
                skill_id: "MelvorBase:Woodcutting".into(),
                level: 8,
                pin: None,
            },
            max_upgrades: 1,
            setup_hours: 2.0,
            deep: true,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(wc_rep.fastest.is_some());

    let dung_rep = plan_route(
        &runner,
        &PlannerRequest {
            profile: p.clone(),
            goal: Goal::Combat {
                target: CombatTarget::Dungeon("locked_dungeon".into()),
                duration_hours: Some(0.05),
                loadout_override: None,
                fighting_slayer_task: false,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            deep: true,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    let dung_route = dung_rep
        .fastest
        .as_ref()
        .expect("combat_gate should buy dungeon_key and clear locked_dungeon");
    assert!(
        dung_route
            .steps
            .iter()
            .any(|s| s.step.activity_id.contains("dungeon_key")),
        "expected dungeon_key purchase in route"
    );

    let farm_rep = plan_route(
        &runner,
        &PlannerRequest {
            profile: p.clone(),
            goal: Goal::Level {
                skill_id: "MelvorBase:Farming".into(),
                level: 2,
                pin: None,
            },
            max_upgrades: 1,
            setup_hours: 2.0,
            deep: true,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(farm_rep.fastest.is_some());

    // 4b. Herblore Mastery unlock_guild_activity (shop.rs L173, L204-237):
    let mut hc = GameCatalog::default();
    hc.skills.insert(
        "MelvorBase:Herblore".into(),
        skill("MelvorBase:Herblore", "Herblore", false),
    );
    hc.currencies.insert(GP.into(), currency(GP));
    hc.mastery_guild_categories
        .insert("easy".into(), easy_cat());
    hc.items.insert(
        "pot_out".into(),
        item("pot_out", 5, ItemCapabilities::default()),
    );
    hc.shop_purchases
        .insert("herb_scroll".into(), shop_unlock("herb_scroll", 10));
    hc.herblore_recipes.insert(
        "brew_minor".into(),
        HerbloreRecipe {
            id: "brew_minor".into(),
            display_name: "Brew Minor".into(),
            icon: String::new(),
            category: Some("combat_pots".into()),
            subcategory: Some("melee_pots".into()),
            potion_group: Some("atk_group".into()),
            potency: Some("tier1".into()),
            potion_class: None,
            base_experience: 15.0,
            base_preparing_interval: 500.0,
            base_heating_interval: 500.0,
            base_stirring_interval: 500.0,
            base_bottling_interval: 500.0,
            ingredients: CostBundle::default(),
            products: vec![ChanceItemQty {
                item_id: "pot_out".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![req_shop("herb_scroll")],
            display_requirements: vec![],
        },
    );
    add_rank(&mut hc, "MelvorBase:Herblore", "hb_r1", 1.0);
    hc.mastery_guild_tasks.insert(
        "brew_cat_task".into(),
        MasteryGuildTask {
            id: "brew_cat_task".into(),
            skill_id: Some("MelvorBase:Herblore".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:HerbloreBrewPotionGroup",
                "Data": {
                    "Category": "combat_pots",
                    "PotionGroup": "atk_group",
                    "MaxProgress": 2
                }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    hc.acquisition_index = AcquisitionIndex::build(&hc);
    let mut hp = PlayerProfile::default();
    hp.set_skill_level("MelvorBase:Herblore", 10);
    hp.owned_pool.set_currency(GP, 200);
    let hb_rep = plan_route(
        &SimRunner::new(Arc::new(hc), PlayerProfile::default()),
        &PlannerRequest {
            profile: hp,
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Herblore".into(),
                rank_id: Some("hb_r1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            deep: false,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    let hb_route = hb_rep
        .fastest
        .as_ref()
        .unwrap_or_else(|| panic!("unlock_guild_activity should buy herb_scroll and complete Herblore mastery; rejected={:?} warnings={:?}", hb_rep.rejected, hb_rep.warnings));
    assert!(
        hb_route
            .steps
            .iter()
            .any(|s| s.step.activity_id.contains("herb_scroll")),
        "expected herb_scroll unlock in Herblore mastery route"
    );
}

#[test]
fn mastery_edge_paths_invalid_ranks_manual_hints_linked_tasks_and_triggers() {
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
        "MelvorBase:Smithing".into(),
        skill("MelvorBase:Smithing", "Smithing", false),
    );
    c.currencies.insert(GP.into(), currency(GP));
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    c.items
        .insert("log".into(), item("log", 5, ItemCapabilities::default()));
    c.equipment_slots.insert(
        "MelvorBase:Head".into(),
        EquipmentSlot {
            id: "MelvorBase:Head".into(),
            display_name: "Head".into(),
            fits_type: "MelvorBase:CombatEquipment".into(),
            unlock_requirements: vec![],
        },
    );
    c.items.insert(
        "wc_hat".into(),
        equip_item("wc_hat", 10, "MelvorBase:Head", None, None, None),
    );
    c.woodcutting_recipes.insert(
        "cut_log".into(),
        make_wc_recipe("cut_log", "log", 40.0, 500.0, vec![]),
    );
    add_rank(&mut c, "MelvorBase:Woodcutting", "wc_r1", 1.0);
    add_rank(&mut c, "MelvorBase:Mining", "mn_r1", 1.0);
    // Linked task chain (task0 completed -> task1 inherits progress 5, needs 8 total -> 3 cuts!)
    c.mastery_guild_tasks.insert(
        "task0".into(),
        MasteryGuildTask {
            id: "task0".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:WoodcuttingCutTree",
                "Data": { "MaxProgress": 5 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "task1".into(),
        MasteryGuildTask {
            id: "task1".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:WoodcuttingCutTree",
                "Data": { "MaxProgress": 8 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: Some("task0".into()),
        },
    );
    // Trigger-only equip task (has_trigger_goal = true, goal = None, condition_goal = None -> L106!)
    c.mastery_guild_tasks.insert(
        "equip_hat".into(),
        MasteryGuildTask {
            id: "equip_hat".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: None,
            has_trigger_goal: true,
            linked_task: None,
        },
    );
    c.mastery_guild_triggers.insert(
        "equip_hat".into(),
        json!({
            "Type": "MelvorBase:EquipmentItemEquipped",
            "Data": {
                "Component": { "Entity": "MelvorBase:Woodcutting" },
                "Item": "wc_hat"
            }
        }),
    );
    // Level & ItemStatistic tasks (L117-120)
    c.mastery_guild_tasks.insert(
        "wc_lv2".into(),
        MasteryGuildTask {
            id: "wc_lv2".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:Level",
                "Data": { "Component": { "Entity": "MelvorBase:Woodcutting" }, "Level": 2 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "log_stat".into(),
        MasteryGuildTask {
            id: "log_stat".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": { "Statistic": "MelvorBase:BankItemFound", "Item": "log", "Value": 3 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    // Mining has only a ManualOrRng condition task -> exercises L660-662 default hint + L167-168 fallback!
    c.mastery_guild_tasks.insert(
        "manual_task".into(),
        MasteryGuildTask {
            id: "manual_task".into(),
            skill_id: Some("MelvorBase:Mining".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:UnsupportedManualCheck",
                "Data": { "Value": 5 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Woodcutting", 1);
    p.set_skill_level("MelvorBase:Mining", 1);
    p.set_skill_level("MelvorBase:Cooking", 1);
    p.owned_pool.set_bank_quantity("wc_hat", 1);
    let saved = p
        .mastery_guild_task_progress
        .entry("MelvorBase:Woodcutting".into())
        .or_default()
        .entry("task0".into())
        .or_default();
    saved.completed = true;
    saved.progress = 5.0;

    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());

    // 5a. Skill with no ranks -> L603-605
    let no_rank = plan_route(
        &runner,
        &PlannerRequest {
            profile: p.clone(),
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Cooking".into(),
                rank_id: None,
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            deep: false,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(no_rank.fastest.is_none());
    assert!(
        no_rank.rejected.iter().any(|r| r.contains("No guild rank")),
        "expected No guild rank rejection, got {:?}",
        no_rank.rejected
    );

    // 5b. Rank belonging to wrong skill -> L606-608
    let wrong_rank = plan_route(
        &runner,
        &PlannerRequest {
            profile: p.clone(),
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Woodcutting".into(),
                rank_id: Some("mn_r1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            deep: false,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(wrong_rank.fastest.is_none());
    assert!(
        wrong_rank
            .rejected
            .iter()
            .any(|r| r.contains("does not belong to this skill")),
        "expected wrong-skill rank rejection, got {:?}",
        wrong_rank.rejected
    );

    // 5c. ManualOrRng-only skill -> L660-662 default hint
    let manual_rep = plan_route(
        &runner,
        &PlannerRequest {
            profile: p.clone(),
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Mining".into(),
                rank_id: Some("mn_r1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            deep: false,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(manual_rep.fastest.is_none());
    assert!(
        manual_rep
            .rejected
            .iter()
            .any(|r| r.contains("manual progress")),
        "expected manual progress hint, got {:?}",
        manual_rep.rejected
    );

    // 5d. Linked task + equip trigger + Level + ItemStatistic -> completes cleanly!
    let wc_rep = plan_route(
        &runner,
        &PlannerRequest {
            profile: p,
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Woodcutting".into(),
                rank_id: Some("wc_r1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            deep: false,
            excluded_skills: Default::default(),
        },
        &SimJobToken::new(),
    )
    .unwrap();
    assert!(
        wc_rep.fastest.is_some(),
        "expected WC mastery with linked_task & equip trigger to succeed, rejected={:?}",
        wc_rep.rejected
    );
}

#[test]
fn upgrades_direct_api_hunting_gear_stances_astrology_and_combat_training() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills.insert(
        "MelvorBase:Hunting".into(),
        skill("MelvorBase:Hunting", "Hunting", false),
    );
    c.skills.insert(
        "MelvorBase:Astrology".into(),
        skill("MelvorBase:Astrology", "Astrology", false),
    );
    c.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    c.toolbelt_slots.insert(
        "MelvorBase:PotionSlot".into(),
        ToolbeltSlot {
            id: "MelvorBase:PotionSlot".into(),
            display_name: "Potion Slot".into(),
            skill_id: None,
            fits_type: "MelvorBase:Potion".into(),
            unlock_requirements: vec![],
        },
    );
    c.toolbelt_slots.insert(
        "MelvorBase:WcTool".into(),
        ToolbeltSlot {
            id: "MelvorBase:WcTool".into(),
            display_name: "WC Tool".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            fits_type: "MelvorBase:Axe".into(),
            unlock_requirements: vec![],
        },
    );
    let mut sword = equip_item(
        "iron_sword",
        10,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Melee".into(),
            damage_type: "MelvorBase:Physical".into(),
            elements: vec![],
            required_ammo_type: None,
        }),
        Some(ModifierBundle {
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:Character".into(),
                    name: "FlatMeleeStrengthBonus".into(),
                },
                value: 8.0,
                local_context: Some(json!({
                    "Component": { "Entity": "MelvorBase:Attack" }
                })),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }),
        None,
    );
    sword
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .power_ratings
        .insert("MelvorBase:Physical".into(), 20.0);
    let mut bow_no_ammo = equip_item(
        "dry_bow",
        25,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Bow".into(),
            damage_type: "MelvorBase:Physical".into(),
            elements: vec![],
            required_ammo_type: Some("MelvorBase:Arrows".into()),
        }),
        None,
        None,
    );
    bow_no_ammo
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .power_ratings
        .insert("MelvorBase:Physical".into(), 40.0);
    let mut locked_helm = equip_item("locked_helm", 50, "MelvorBase:Head", None, None, None);
    locked_helm
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .requirements
        .push(req_level("MelvorBase:Defence", 99));
    let pot = item(
        "atk_pot",
        5,
        ItemCapabilities {
            toolbelt: Some(ToolbeltCapability {
                fits_in_slot: "MelvorBase:Potion".into(),
                requirements: vec![],
                bonuses: Some(ModifierBundle {
                    component: vec![comp_mod(
                        "MelvorBase:Character",
                        "FlatMeleeStrengthBonus",
                        5.0,
                    )],
                    ..Default::default()
                }),
                can_equip_quantity: true,
                consumes_on: vec![],
            }),
            ..Default::default()
        },
    );
    let axe = item(
        "bronze_axe",
        10,
        ItemCapabilities {
            toolbelt: Some(ToolbeltCapability {
                fits_in_slot: "MelvorBase:Axe".into(),
                requirements: vec![],
                bonuses: Some(ModifierBundle {
                    component: vec![comp_mod(
                        "MelvorBase:WoodcuttingAction",
                        "PercentInterval",
                        -0.1,
                    )],
                    ..Default::default()
                }),
                can_equip_quantity: false,
                consumes_on: vec![],
            }),
            ..Default::default()
        },
    );
    let good_trap = item(
        "good_trap",
        5,
        ItemCapabilities {
            hunting_trap: Some(HuntingTrapCapability {
                trap_type: "net".into(),
                trap_bonuses: vec![],
                fail_bonuses: vec![],
            }),
            ..Default::default()
        },
    );
    let wrong_trap = item(
        "wrong_trap",
        5,
        ItemCapabilities {
            hunting_trap: Some(HuntingTrapCapability {
                trap_type: "pit".into(),
                trap_bonuses: vec![],
                fail_bonuses: vec![],
            }),
            ..Default::default()
        },
    );
    let log_item = item("log", 10, ItemCapabilities::default());
    for it in [
        sword,
        bow_no_ammo,
        locked_helm,
        pot,
        axe,
        good_trap,
        wrong_trap,
        log_item,
    ] {
        c.items.insert(it.id.clone(), it);
    }
    c.woodcutting_recipes.insert(
        "cut_log".into(),
        make_wc_recipe("cut_log", "log", 10.0, 1000.0, vec![]),
    );
    let mut bug = enemy("bug", 4, 1, 1, -100.0, 20000.0);
    bug.drops.fixed_currencies.push(mi2_data::CurrencyRange {
        currency_id: GP.into(),
        min_quantity: 5,
        max_quantity: 5,
    });
    c.enemies.insert(bug.id.clone(), bug);
    c.combat_areas
        .insert("meadow".into(), make_area("meadow", vec!["bug"], 0, vec![]));
    c.hunting_animals.insert(
        "hare".into(),
        HuntingAnimal {
            id: "hare".into(),
            display_name: "Hare".into(),
            icon: String::new(),
            location: "meadow".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: Some("net".into()),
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
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: true,
            trapless_bonuses: vec![],
            trapless_requirements: vec![req_level("MelvorBase:Hunting", 20)],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.hunting_animals.insert(
        "locked_bear".into(),
        HuntingAnimal {
            id: "locked_bear".into(),
            display_name: "Locked Bear".into(),
            requirements: vec![req_level("MelvorBase:Hunting", 99)],
            ..c.hunting_animals["hare"].clone()
        },
    );
    c.astrology_constellations.insert(
        "locked_star".into(),
        mi2_data::AstrologyConstellation {
            id: "locked_star".into(),
            display_name: "Locked Star".into(),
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
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![req_level("MelvorBase:Astrology", 99)],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.astrology_constellations.insert(
        "open_star".into(),
        mi2_data::AstrologyConstellation {
            id: "open_star".into(),
            display_name: "Open Star".into(),
            requirements: vec![],
            ..c.astrology_constellations["locked_star"].clone()
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Hitpoints", 20);
    p.set_skill_level("MelvorBase:Attack", 15);
    p.set_skill_level("MelvorBase:Strength", 15);
    p.set_skill_level("MelvorBase:Defence", 15);
    p.set_skill_level("MelvorBase:Ranged", 15);
    p.set_skill_level("MelvorBase:Hunting", 5);
    p.set_skill_level("MelvorBase:Astrology", 5);
    p.set_skill_level("MelvorBase:Woodcutting", 5);
    p.owned_pool.set_bank_quantity("iron_sword", 1);
    p.owned_pool.set_bank_quantity("dry_bow", 1);
    p.owned_pool.set_bank_quantity("bronze_axe", 1);
    p.owned_pool.set_bank_quantity("atk_pot", 5);
    p.owned_pool.set_consumable_quantity("atk_pot", 5);
    p.owned_pool.set_bank_quantity("good_trap", 5);
    p.owned_pool.set_consumable_quantity("good_trap", 5);
    let mut combat = SkillLoadout {
        attack_stance: Some("MelvorBase:Stab".into()),
        ..Default::default()
    };
    combat
        .equipment
        .insert("MelvorBase:Weapon".into(), "iron_sword".into());
    p.skill_loadouts.insert("MelvorBase:Combat".into(), combat);

    let make_cand = |setup: UpgradeSetup| UpgradeCandidate {
        id: "test".into(),
        label: "test".into(),
        prep: vec![],
        setup,
        target_skill_ids: BTreeSet::new(),
    };

    // 6a. CombatStance apply: invalid stance rejected, valid stance applied (L133-139).
    let err_stance = make_cand(UpgradeSetup::CombatStance {
        stance_id: "MelvorBase:Accurate".into(),
    })
    .apply(&c, &mut p.clone())
    .unwrap_err();
    assert!(err_stance.contains("cannot use"));
    let mut p_stance = p.clone();
    make_cand(UpgradeSetup::CombatStance {
        stance_id: "MelvorBase:Crush".into(),
    })
    .apply(&c, &mut p_stance)
    .unwrap();
    assert_eq!(
        p_stance
            .loadout_for_skill("MelvorBase:Combat")
            .attack_stance
            .as_deref(),
        Some("MelvorBase:Crush")
    );

    // 6b. Hunting apply errors & success (L199-218).
    assert!(
        make_cand(UpgradeSetup::Hunting {
            animal_id: "no_such_animal".into(),
            trap_item_id: None,
            mode: DepletionMode::Deplete,
        })
        .apply(&c, &mut p.clone())
        .unwrap_err()
        .contains("Unknown Hunting target")
    );
    assert!(
        make_cand(UpgradeSetup::Hunting {
            animal_id: "locked_bear".into(),
            trap_item_id: None,
            mode: DepletionMode::Deplete,
        })
        .apply(&c, &mut p.clone())
        .unwrap_err()
        .contains("is locked")
    );
    assert!(
        make_cand(UpgradeSetup::Hunting {
            animal_id: "hare".into(),
            trap_item_id: Some("wrong_trap".into()),
            mode: DepletionMode::Deplete,
        })
        .apply(&c, &mut p.clone())
        .unwrap_err()
        .contains("cannot trap")
    );
    let mut p_no_trap = p.clone();
    p_no_trap.owned_pool.set_bank_quantity("good_trap", 0);
    p_no_trap.owned_pool.set_consumable_quantity("good_trap", 0);
    assert!(
        make_cand(UpgradeSetup::Hunting {
            animal_id: "hare".into(),
            trap_item_id: Some("good_trap".into()),
            mode: DepletionMode::SelfSustain,
        })
        .apply(&c, &mut p_no_trap)
        .unwrap_err()
        .contains("is available")
    );
    assert!(
        make_cand(UpgradeSetup::Hunting {
            animal_id: "hare".into(),
            trap_item_id: None,
            mode: DepletionMode::Deplete,
        })
        .apply(&c, &mut p.clone())
        .unwrap_err()
        .contains("Trapless Hunting is locked")
    );
    let mut p_trap = p.clone();
    make_cand(UpgradeSetup::Hunting {
        animal_id: "hare".into(),
        trap_item_id: Some("good_trap".into()),
        mode: DepletionMode::Deplete,
    })
    .apply(&c, &mut p_trap)
    .unwrap();
    assert_eq!(
        p_trap
            .loadout_for_skill("MelvorBase:Hunting")
            .trap
            .as_ref()
            .map(|t| t.item_id.as_str()),
        Some("good_trap")
    );

    // 6c. Gear apply errors & success (L320-325).
    assert!(
        make_cand(UpgradeSetup::Gear {
            skill_id: "MelvorBase:Combat".into(),
            item_id: "ghost_item".into(),
            slot: UpgradeSlot::Equipment("MelvorBase:Head".into()),
        })
        .apply(&c, &mut p.clone())
        .unwrap_err()
        .contains("Unknown item")
    );
    assert!(
        make_cand(UpgradeSetup::Gear {
            skill_id: "MelvorBase:Combat".into(),
            item_id: "locked_helm".into(),
            slot: UpgradeSlot::Equipment("MelvorBase:Head".into()),
        })
        .apply(&c, &mut p.clone())
        .unwrap_err()
        .contains("cannot be equipped")
    );
    assert!(
        make_cand(UpgradeSetup::Gear {
            skill_id: "MelvorBase:Combat".into(),
            item_id: "dry_bow".into(),
            slot: UpgradeSlot::Equipment("MelvorBase:Weapon".into()),
        })
        .apply(&c, &mut p.clone())
        .unwrap_err()
        .contains("needs compatible ammunition")
    );
    let mut p_gear = p.clone();
    make_cand(UpgradeSetup::Gear {
        skill_id: "MelvorBase:Combat".into(),
        item_id: "atk_pot".into(),
        slot: UpgradeSlot::Potion("MelvorBase:PotionSlot".into()),
    })
    .apply(&c, &mut p_gear)
    .unwrap();
    make_cand(UpgradeSetup::Gear {
        skill_id: "MelvorBase:Woodcutting".into(),
        item_id: "bronze_axe".into(),
        slot: UpgradeSlot::Toolbelt("MelvorBase:WcTool".into()),
    })
    .apply(&c, &mut p_gear)
    .unwrap();

    // 6d. discover_upgrades on Currency, Combat, Hunting (L531-544, L621-633, L890-895, L1350-1353, L1662-1665).
    let cur_upgs = discover_upgrades(
        &c,
        &p,
        &ChainTarget::Currency {
            currency_id: GP.into(),
        },
        &BTreeSet::new(),
    );
    assert!(
        cur_upgs.iter().any(|u| u.id == "stance:MelvorBase:Crush"),
        "expected Currency goal_scope (via GP combat drop) to discover combat upgrades, got {:?}",
        cur_upgs.iter().map(|u| &u.id).collect::<Vec<_>>()
    );
    let combat_upgs = discover_upgrades(
        &c,
        &p,
        &ChainTarget::Combat(CombatTarget::Enemy("bug".into())),
        &BTreeSet::new(),
    );
    assert!(
        combat_upgs
            .iter()
            .any(|u| u.id == "stance:MelvorBase:Crush"),
        "expected Crush stance upgrade, got {:?}",
        combat_upgs.iter().map(|u| &u.id).collect::<Vec<_>>()
    );
    let hunt_upgs = discover_upgrades(
        &c,
        &p,
        &ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: "hare".into(),
        }),
        &BTreeSet::new(),
    );
    assert!(
        hunt_upgs.iter().any(|u| u.id == "trap:hare:good_trap"),
        "expected Deplete trap upgrade for owned good_trap"
    );

    // 6e. simulate_study_to_knowledge invalid/locked/zero-hours/valid (L711-724).
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
    assert_eq!(
        simulate_study_to_knowledge(&c, &p, "locked_star", 10.0, 1.0, &mut rng).stop_reason,
        StopReason::InvalidTarget
    );
    assert_eq!(
        simulate_study_to_knowledge(&c, &p, "open_star", -1.0, 1.0, &mut rng).stop_reason,
        StopReason::InvalidTarget
    );
    assert_eq!(
        simulate_study_to_knowledge(&c, &p, "open_star", 10.0, 0.0, &mut rng).stop_reason,
        StopReason::MaxDurationSafetyCap
    );
    let study_ok = simulate_study_to_knowledge(&c, &p, "open_star", 10.0, 1.0, &mut rng);
    assert!(study_ok.sub_actions_performed >= 2);

    // 6f. combat_training_options (L1107-1111): dry_bow skipped (no ammo), iron_sword trains Attack,
    //     Ranged with no ammo returns empty.
    let atk_opts = combat_training_options(&c, &p, "MelvorBase:Attack");
    assert!(!atk_opts.is_empty());
    let rng_opts = combat_training_options(&c, &p, "MelvorBase:Ranged");
    assert!(rng_opts.is_empty());
}

#[test]
fn combat_block_ammo_mismatch_imbuement_dark_dungeon_and_target_errors() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    // Add Magic stance + staff + spell + imbuement so combat.rs L928-932 runs!
    c.attack_stances.insert(
        "MelvorBase:MagicStandard".into(),
        AttackStance {
            id: "MelvorBase:MagicStandard".into(),
            display_name: "Standard".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Magic".into(),
            evasion_stat: "MelvorBase:MagicDefenceBonus".into(),
            accuracy_stat: "MelvorBase:MagicAttackBonus".into(),
            bonuses: None,
            experience_gain: vec![DamageExperienceGain {
                skill_id: "MelvorBase:Magic".into(),
                experience_per_damage: 0.4,
            }],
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
    // Use distinct slot fits_type values so light offhand items don't equip into the Ammo slot.
    for slot_id in [
        "MelvorBase:Weapon",
        "MelvorBase:Offhand",
        "MelvorBase:Ammo",
        "MelvorBase:Head",
    ] {
        c.equipment_slots.get_mut(slot_id).unwrap().fits_type = slot_id.into();
    }
    let mut sword = equip_item(
        "sword",
        10,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Melee".into(),
            damage_type: "MelvorBase:Physical".into(),
            elements: vec![],
            required_ammo_type: None,
        }),
        None,
        None,
    );
    sword
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .equipment_type = "MelvorBase:Weapon".into();
    let mut bow = equip_item(
        "bow",
        20,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Bow".into(),
            damage_type: "MelvorBase:Physical".into(),
            elements: vec![],
            required_ammo_type: Some("MelvorBase:Arrows".into()),
        }),
        None,
        None,
    );
    bow.capabilities.equipment.as_mut().unwrap().equipment_type = "MelvorBase:Weapon".into();
    let mut staff = equip_item(
        "staff",
        20,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Staff".into(),
            damage_type: "MelvorBase:Magic".into(),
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
        .equipment_type = "MelvorBase:Weapon".into();
    let mut arrow = equip_item("arrow", 2, "MelvorBase:Ammo", None, None, None);
    arrow
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .equipment_type = "MelvorBase:Ammo".into();
    arrow.capabilities.equipment.as_mut().unwrap().ammo_type = Some("MelvorBase:Arrows".into());
    let mut bolt = equip_item("bolt", 3, "MelvorBase:Ammo", None, None, None);
    bolt.capabilities.equipment.as_mut().unwrap().equipment_type = "MelvorBase:Ammo".into();
    bolt.capabilities.equipment.as_mut().unwrap().ammo_type = Some("MelvorBase:Bolts".into());
    let mut lantern = equip_item("lantern", 50, "MelvorBase:Offhand", None, None, Some(30));
    lantern
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .equipment_type = "MelvorBase:Offhand".into();
    let air_rune = item("air_rune", 1, ItemCapabilities::default());
    let imb_rune = item("imb_rune", 1, ItemCapabilities::default());
    for it in [sword, bow, staff, arrow, bolt, lantern, air_rune, imb_rune] {
        c.items.insert(it.id.clone(), it);
    }
    let mut spell_stats = CombatStatsBlock::default();
    spell_stats
        .stats
        .insert("MelvorBase:MagicBaseMaxHit".into(), 10.0);
    c.magic_spells.insert(
        "air_bolt".into(),
        MagicSpell {
            id: "air_bolt".into(),
            display_name: "Air Bolt".into(),
            icon: String::new(),
            book: "standard".into(),
            element: "MelvorBase:Air".into(),
            stats: spell_stats,
            rune_costs: vec![ItemQty {
                item_id: "air_rune".into(),
                quantity: 1,
            }],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );
    c.imbuements.insert(
        "air_imbue".into(),
        Imbuement {
            id: "air_imbue".into(),
            display_name: "Air Imbue".into(),
            icon: String::new(),
            element: "MelvorBase:Air".into(),
            rune_costs: vec![ItemQty {
                item_id: "imb_rune".into(),
                quantity: 2,
            }],
            unlock_requirements: vec![],
            bonuses: None,
        },
    );

    c.enemies
        .insert("mob".into(), enemy("mob", 6, 1, 1, 0.0, 5000.0));
    c.combat_areas.insert(
        "dark_area".into(),
        make_area("dark_area", vec!["mob"], 20, vec![]),
    );
    c.combat_areas.insert(
        "locked_area".into(),
        make_area(
            "locked_area",
            vec!["mob"],
            0,
            vec![req_level("MelvorBase:Attack", 99)],
        ),
    );
    c.dungeons.insert(
        "dark_dungeon".into(),
        Dungeon {
            id: "dark_dungeon".into(),
            display_name: "Dark Dungeon".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 25,
            waves: vec![DungeonWave {
                count: 1,
                enemies: vec![DungeonWaveEnemy {
                    enemy_id: "mob".into(),
                    weight: 1.0,
                }],
            }],
            rewards: DropPool::default(),
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.dungeons.insert(
        "locked_dungeon".into(),
        Dungeon {
            id: "locked_dungeon".into(),
            display_name: "Locked Dungeon".into(),
            unlock_requirements: vec![req_level("MelvorBase:Attack", 99)],
            ..c.dungeons["dark_dungeon"].clone()
        },
    );
    c.slayer_masters.insert(
        "locked_sm".into(),
        SlayerMaster {
            id: "locked_sm".into(),
            display_name: "Locked Master".into(),
            icon: String::new(),
            areas: vec!["dark_area".into()],
            unlock_requirements: vec![req_level("MelvorBase:Slayer", 99)],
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
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Hitpoints", 25);
    p.set_skill_level("MelvorBase:Attack", 15);
    p.set_skill_level("MelvorBase:Strength", 15);
    p.set_skill_level("MelvorBase:Defence", 15);
    p.set_skill_level("MelvorBase:Ranged", 15);
    p.set_skill_level("MelvorBase:Magic", 15);
    p.owned_pool.set_bank_quantity("bow", 1);
    p.owned_pool.set_bank_quantity("staff", 1);
    p.owned_pool.set_bank_quantity("lantern", 1);
    p.owned_pool.set_bank_quantity("arrow", 200);
    p.owned_pool.set_consumable_quantity("arrow", 200);
    p.owned_pool.set_bank_quantity("bolt", 200);
    p.owned_pool.set_consumable_quantity("bolt", 200);
    p.owned_pool.set_bank_quantity("air_rune", 200);
    p.owned_pool.set_consumable_quantity("air_rune", 200);
    p.owned_pool.set_bank_quantity("imb_rune", 200);
    p.owned_pool.set_consumable_quantity("imb_rune", 200);
    // Start Melee with mismatched Ammo slot ("bolt") while owned Bow switches Ammo to "arrow" -> L1564-1567!
    let mut combat = SkillLoadout {
        attack_stance: Some("MelvorBase:Stab".into()),
        ammo: Some(ConsumableSlotConfig::new("bolt", DepletionMode::Deplete)),
        ..Default::default()
    };
    combat
        .equipment
        .insert("MelvorBase:Weapon".into(), "sword".into());
    combat
        .equipment
        .insert("MelvorBase:Ammo".into(), "bolt".into());
    p.skill_loadouts.insert("MelvorBase:Combat".into(), combat);

    // 7a. Dark Dungeon with include_owned_alternatives=true hits BOTH L1527-1530 (dark Dungeon) AND L1564-1567 (ammo mismatch rewrite)!
    let dark_block = plan_combat_block(
        &c,
        &p,
        &CombatBlockRequest {
            target: CombatTarget::Dungeon("dark_dungeon".into()),
            duration_hours: Some(0.05),
            trials: 4,
            include_owned_alternatives: true,
            seed: 9,
            ..Default::default()
        },
        &SimJobToken::new(),
    )
    .unwrap();
    let ranged_cand = dark_block
        .candidates
        .iter()
        .find(|cand| cand.label.contains("Ranged"))
        .expect("expected Owned Ranged preset candidate");
    assert_eq!(
        ranged_cand
            .loadout
            .ammo
            .as_ref()
            .map(|a| a.item_id.as_str()),
        Some("arrow"),
        "expected mismatched ammo slot to be rewritten from bolt to arrow"
    );

    // 7b. Magic loadout with active imbuement exercises inspect_setup imbuement rune reserve (L928-932).
    let mut magic_lo = SkillLoadout {
        attack_stance: Some("MelvorBase:MagicStandard".into()),
        magic_spell: Some("air_bolt".into()),
        magic_imbuement: Some("air_imbue".into()),
        ..Default::default()
    };
    magic_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "staff".into());
    let imb_block = plan_combat_block(
        &c,
        &p,
        &CombatBlockRequest {
            target: CombatTarget::EnemyInArea {
                enemy_id: "mob".into(),
                area_id: "dark_area".into(),
            },
            duration_hours: Some(0.05),
            trials: 4,
            loadout_override: Some(magic_lo),
            include_owned_alternatives: false,
            seed: 11,
            ..Default::default()
        },
        &SimJobToken::new(),
    )
    .unwrap();
    let imb_cand = &imb_block.candidates[0];
    assert!(
        imb_cand
            .recommended_stock
            .items
            .get("imb_rune")
            .copied()
            .unwrap_or(0)
            >= 2,
        "expected imbuement rune reserve >= 2, got {:?}",
        imb_cand.recommended_stock.items
    );

    // 7c. block_hours with SingleWindow, Repeating, and invalid schedules (L555-557).
    let mut p_win = p.clone();
    p_win.afk_schedule = AfkSchedule::SingleWindow {
        hours: 0.05,
        offline_cap_hours: None,
    };
    assert!(
        plan_combat_block(
            &c,
            &p_win,
            &CombatBlockRequest {
                target: CombatTarget::EnemyInArea {
                    enemy_id: "mob".into(),
                    area_id: "dark_area".into(),
                },
                duration_hours: None,
                trials: 2,
                include_owned_alternatives: false,
                seed: 12,
                ..Default::default()
            },
            &SimJobToken::new(),
        )
        .is_ok()
    );
    let mut p_rep = p.clone();
    p_rep.afk_schedule = AfkSchedule::Repeating(vec![0.05, 0.1]);
    assert!(
        plan_combat_block(
            &c,
            &p_rep,
            &CombatBlockRequest {
                target: CombatTarget::EnemyInArea {
                    enemy_id: "mob".into(),
                    area_id: "dark_area".into(),
                },
                duration_hours: None,
                trials: 2,
                include_owned_alternatives: false,
                seed: 13,
                ..Default::default()
            },
            &SimJobToken::new(),
        )
        .is_ok()
    );
    assert!(matches!(
        plan_combat_block(
            &c,
            &p,
            &CombatBlockRequest {
                target: CombatTarget::Enemy("mob".into()),
                duration_hours: Some(0.0),
                trials: 2,
                ..Default::default()
            },
            &SimJobToken::new(),
        ),
        Err(SimError::InvalidSchedule(_))
    ));

    // 7d. target_fights error arms: unknown/locked area, dungeon, and slayer master (L610-613, L645-648, L671-676).
    for bad_target in [
        CombatTarget::EnemyInArea {
            enemy_id: "mob".into(),
            area_id: "unknown_area".into(),
        },
        CombatTarget::EnemyInArea {
            enemy_id: "mob".into(),
            area_id: "locked_area".into(),
        },
        CombatTarget::EnemyInArea {
            enemy_id: "mob".into(),
            area_id: "locked_dungeon".into(),
        },
        CombatTarget::Dungeon("unknown_dungeon".into()),
        CombatTarget::Dungeon("locked_dungeon".into()),
        CombatTarget::SlayerMaster("unknown_sm".into()),
        CombatTarget::SlayerMaster("locked_sm".into()),
    ] {
        assert!(
            matches!(
                plan_combat_block(
                    &c,
                    &p,
                    &CombatBlockRequest {
                        target: bad_target,
                        duration_hours: Some(0.05),
                        trials: 2,
                        ..Default::default()
                    },
                    &SimJobToken::new(),
                ),
                Err(SimError::InvalidTarget(_))
            ),
            "expected InvalidTarget for invalid/locked combat target"
        );
    }
}
