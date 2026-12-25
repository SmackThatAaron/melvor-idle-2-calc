//! Compact synthetic matrix tests closing uncovered branches identified by
//! `scripts/coverage-report.sh --hotspots`:
//! 1. `planner/mastery/fight.rs` & `planner/mod.rs` combat mastery pilot/paid/replan/conditions
//! 2. `planner/search/shop.rs` combat gates, item shortlist, Ranching/Herblore guild unlocks
//! 3. `planner/search/next.rs`, `next/payback.rs`, `planner/mod.rs` `Op::Guild` & passive currency stock
//! 4. `chain/slots.rs` Grain Mill unlock blocker diagnostic

use std::collections::BTreeMap;
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, PlayerProfile, RanchingEnclosureAssignment,
    SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, AttackStance, ChanceItemQty, CombatArea, CombatStatsBlock, ComponentModifier,
    ComponentRef, CookingRecipe, CostBundle, Currency, CurrencyQty, CurrencyRange,
    DamageExperienceGain, DropPool, Dungeon, DungeonWave, DungeonWaveEnemy, Enemy,
    EquipmentCapability, EquipmentSlot, FarmingCategory, FarmingPlot, FarmingRecipe,
    FoodCapability, GameCatalog, GrainMill, GrainMillRecipe, HerbloreRecipe, Item,
    ItemCapabilities, ItemQty, ItemRange, MasteryGuildBonus, MasteryGuildBonusRewards,
    MasteryGuildCategory, MasteryGuildRank, MasteryGuildTask, ModifierBundle, RanchingAnimal,
    RanchingEnclosure, RanchingLand, ShopProvides, ShopPurchase, Skill, SlayerMaster, StatKey,
    ThievingHeistBonus, ThievingRecipe, TypedData, WeaponCapability, WeaponType, WoodcuttingRecipe,
};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::combat::CombatTarget;
use mi2_sim::passive::PassiveTarget;
use mi2_sim::planner::combat::{CombatBlockRequest, plan_combat_block};
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::runner::{
    CombatLabRequest, RankingSimOptions, SimJobToken, SimRunner, UpgradeRoiRequest,
};
use serde_json::json;

const GP: &str = "MelvorBase:GoldPieces";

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

fn add_combat_skills(c: &mut GameCatalog) {
    for (id, name) in [
        ("MelvorBase:Attack", "Attack"),
        ("MelvorBase:Strength", "Strength"),
        ("MelvorBase:Defence", "Defence"),
        ("MelvorBase:Hitpoints", "Hitpoints"),
        ("MelvorBase:Slayer", "Slayer"),
    ] {
        c.skills.insert(id.into(), skill(id, name, true));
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
    add_combat_skills(c);
    for id in [GP, "MelvorBase:SlayerCoins"] {
        c.currencies.insert(
            id.into(),
            Currency {
                id: id.into(),
                display_name: id.into(),
                display_name_short: id.into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
    }
    for (id, skill_id, name) in [
        ("MelvorBase:Stab", "MelvorBase:Attack", "Stab"),
        ("MelvorBase:Crush", "MelvorBase:Strength", "Crush"),
    ] {
        c.attack_stances.insert(
            id.into(),
            AttackStance {
                id: id.into(),
                display_name: name.into(),
                icon: String::new(),
                combat_style: "MelvorBase:Melee".into(),
                evasion_stat: "MelvorBase:CrushDefenceBonus".into(),
                accuracy_stat: "MelvorBase:CrushAttackBonus".into(),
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
}

#[test]
fn combat_mastery_pilot_paid_replan_and_conditions() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    c.items.insert(
        "food".into(),
        item(
            "food",
            5,
            ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 80,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
        ),
    );
    c.woodcutting_recipes.insert(
        "gather_food".into(),
        WoodcuttingRecipe {
            id: "gather_food".into(),
            display_name: "Gather Food".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 500.0,
            product: ItemQty {
                item_id: "food".into(),
                quantity: 2,
            },
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.items.insert(
        "trophy".into(),
        item("trophy", 10, ItemCapabilities::default()),
    );
    // Safe enemy that still takes multiple hits and forces Auto-Eat food consumption.
    let mut safe = enemy("safe_enemy", 10, 12, 12, 25.0, 700.0);
    safe.drops.item_tables.push(mi2_data::DropTable {
        chance: 1.0,
        table: vec![
            mi2_data::WeightedItemDrop {
                item_id: "trophy".into(),
                weight: 50.0,
                min_quantity: 1,
                max_quantity: 1,
            },
            mi2_data::WeightedItemDrop {
                item_id: "food".into(),
                weight: 50.0,
                min_quantity: 1,
                max_quantity: 1,
            },
        ],
    });
    let mut safe_lv2 = enemy("safe_enemy_lv2", 6, 1, 1, 0.0, 2400.0);
    safe_lv2.drops.fixed_items.push(ItemRange {
        item_id: "trophy".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    let lethal = enemy("lethal_enemy", 5, 99, 99, 900.0, 250.0);
    c.enemies.insert(safe.id.clone(), safe);
    c.enemies.insert(safe_lv2.id.clone(), safe_lv2);
    c.enemies.insert(lethal.id.clone(), lethal);
    c.combat_areas.insert(
        "safe_area".into(),
        CombatArea {
            id: "safe_area".into(),
            display_name: "Safe Area".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["safe_enemy".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.combat_areas.insert(
        "lv2_area".into(),
        CombatArea {
            id: "lv2_area".into(),
            display_name: "Level 2 Area".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["safe_enemy_lv2".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![req_level("MelvorBase:Attack", 2)],
            display_requirements: vec![],
        },
    );
    c.combat_areas.insert(
        "lethal_area".into(),
        CombatArea {
            id: "lethal_area".into(),
            display_name: "Lethal Area".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["lethal_enemy".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.slayer_masters.insert(
        "master".into(),
        SlayerMaster {
            id: "master".into(),
            display_name: "Master".into(),
            icon: String::new(),
            areas: vec!["safe_area".into()],
            unlock_requirements: vec![],
            base_task_length: 1,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 0,
            },
            block_slots: vec![],
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 10,
            },
            reward_currency: "MelvorBase:SlayerCoins".into(),
        },
    );
    // Require all 4 Attack tasks so multiple distinct combat blocks run in one route (prefixes > 0).
    add_rank(&mut c, "MelvorBase:Attack", "atk_r1", 1.0);
    add_rank(&mut c, "MelvorBase:Slayer", "sl_r1", 1.0);
    c.mastery_guild_tasks.insert(
        "kill_safe".into(),
        MasteryGuildTask {
            id: "kill_safe".into(),
            skill_id: Some("MelvorBase:Attack".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": { "Enemy": "safe_enemy", "MaxProgress": 2 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "kill_safe_lv2".into(),
        MasteryGuildTask {
            id: "kill_safe_lv2".into(),
            skill_id: Some("MelvorBase:Attack".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": { "Enemy": "safe_enemy_lv2", "MaxProgress": 1 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "cond_level".into(),
        MasteryGuildTask {
            id: "cond_level".into(),
            skill_id: Some("MelvorBase:Attack".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:Level",
                "Data": { "Component": { "Entity": "MelvorBase:Attack" }, "Level": 2 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "cond_item".into(),
        MasteryGuildTask {
            id: "cond_item".into(),
            skill_id: Some("MelvorBase:Attack".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": { "Statistic": "MelvorBase:BankItemFound", "Item": "trophy", "Value": 2 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "cond_slayer".into(),
        MasteryGuildTask {
            id: "cond_slayer".into(),
            skill_id: Some("MelvorBase:Slayer".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:SlayerMasterStatistic",
                "Data": {
                    "Statistic": "MelvorBase:SlayerMasterTasksCompleted",
                    "Master": "master",
                    "Value": 1
                }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Hitpoints", 25);
    p.set_skill_level("MelvorBase:Attack", 1);
    p.set_skill_level("MelvorBase:Strength", 18);
    p.set_skill_level("MelvorBase:Defence", 5);
    p.set_skill_level("MelvorBase:Woodcutting", 10);
    p.owned_pool.set_bank_quantity("food", 0);
    let combat = SkillLoadout {
        attack_stance: Some("MelvorBase:Stab".into()),
        food: Some(ConsumableSlotConfig::new("food", DepletionMode::Deplete)),
        ..Default::default()
    };
    p.skill_loadouts.insert("MelvorBase:Combat".into(), combat);

    let runner = SimRunner::new(Arc::new(c.clone()), PlayerProfile::default());
    let req = PlannerRequest {
        profile: p.clone(),
        goal: Goal::Mastery {
            skill_id: "MelvorBase:Attack".into(),
            rank_id: Some("atk_r1".into()),
            min_thieving_success_chance: None,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        deep: false,
        excluded_skills: Default::default(),
    };
    let report = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
    assert!(report.evaluated > 0);
    assert!(
        report.fastest.is_some(),
        "expected solvable Attack mastery route, rejected: {:?}",
        report.rejected
    );

    // Slayer mastery route covers SlayerMasterStatistic remaining + clear crediting.
    let sl_req = PlannerRequest {
        goal: Goal::Mastery {
            skill_id: "MelvorBase:Slayer".into(),
            rank_id: Some("sl_r1".into()),
            min_thieving_success_chance: None,
        },
        ..req.clone()
    };
    let sl_report = plan_route(&runner, &sl_req, &SimJobToken::new()).unwrap();
    assert!(
        sl_report.fastest.is_some(),
        "expected solvable Slayer mastery route, rejected: {:?}",
        sl_report.rejected
    );

    // LevelBridge subcase: only Attack task requires lv 2 area, player starts at lv 1.
    let mut lb_cat = c.clone();
    lb_cat.mastery_guild_tasks.clear();
    lb_cat.mastery_guild_ranks.clear();
    add_rank(&mut lb_cat, "MelvorBase:Attack", "atk_r1", 1.0);
    lb_cat.mastery_guild_tasks.insert(
        "kill_safe_lv2".into(),
        MasteryGuildTask {
            id: "kill_safe_lv2".into(),
            skill_id: Some("MelvorBase:Attack".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": { "Enemy": "safe_enemy_lv2", "MaxProgress": 1 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    lb_cat.acquisition_index = AcquisitionIndex::build(&lb_cat);
    let lb_runner = SimRunner::new(Arc::new(lb_cat), PlayerProfile::default());
    let lb_report = plan_route(&lb_runner, &req, &SimJobToken::new()).unwrap();
    assert!(
        lb_report.fastest.is_some(),
        "expected solvable LevelBridge route, rejected: {:?}",
        lb_report.rejected
    );

    // Replan subcase: fast risky enemy (no analytical one-shot, low accuracy high spike)
    // passes matchup screen but fails quote_fight's 32-trial check, triggering reject_fight + replan.
    let mut replan_cat = c.clone();
    replan_cat.mastery_guild_tasks.clear();
    replan_cat.mastery_guild_ranks.clear();
    add_rank(&mut replan_cat, "MelvorBase:Attack", "atk_r1", 1.0);
    let mut safe_replan = enemy("safe_enemy", 12, 1, 1, 0.0, 60_000.0);
    safe_replan.drops.fixed_items.push(ItemRange {
        item_id: "trophy".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    replan_cat
        .enemies
        .insert(safe_replan.id.clone(), safe_replan);
    let mut risky = enemy("risky_fast", 4, 1, 35, 180.0, 600.0);
    risky.drops.fixed_items.push(ItemRange {
        item_id: "trophy".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    replan_cat.enemies.insert(risky.id.clone(), risky);
    replan_cat.combat_areas.insert(
        "risky_area".into(),
        CombatArea {
            id: "risky_area".into(),
            display_name: "Risky Area".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["risky_fast".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    replan_cat.mastery_guild_tasks.insert(
        "find_trophy".into(),
        MasteryGuildTask {
            id: "find_trophy".into(),
            skill_id: Some("MelvorBase:Attack".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": { "Statistic": "MelvorBase:BankItemFound", "Item": "trophy", "Value": 5 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    replan_cat.acquisition_index = AcquisitionIndex::build(&replan_cat);
    let mut replan_p = p.clone();
    replan_p.set_skill_level("MelvorBase:Hitpoints", 20);
    replan_p.set_skill_level("MelvorBase:Defence", 40);
    replan_p.set_skill_level("MelvorBase:Strength", 20);
    replan_p
        .skill_loadouts
        .get_mut("MelvorBase:Combat")
        .unwrap()
        .food = None;
    let replan_req = PlannerRequest {
        profile: replan_p,
        ..req.clone()
    };
    let replan_runner = SimRunner::new(Arc::new(replan_cat), PlayerProfile::default());
    let replan_report = plan_route(&replan_runner, &replan_req, &SimJobToken::new()).unwrap();
    assert!(
        replan_report.fastest.is_some(),
        "expected safe fallback route after risky setup rejection, rejected: {:?}",
        replan_report.rejected
    );

    // Lethal-only task triggers reject_fight and replan loop gracefully without panic.
    let mut lethal_cat = c;
    lethal_cat.mastery_guild_tasks.clear();
    lethal_cat.mastery_guild_ranks.clear();
    add_rank(&mut lethal_cat, "MelvorBase:Attack", "atk_r1", 1.0);
    lethal_cat.mastery_guild_tasks.insert(
        "kill_lethal".into(),
        MasteryGuildTask {
            id: "kill_lethal".into(),
            skill_id: Some("MelvorBase:Attack".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": { "Enemy": "lethal_enemy", "MaxProgress": 1 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    lethal_cat.acquisition_index = AcquisitionIndex::build(&lethal_cat);
    let lethal_runner = SimRunner::new(Arc::new(lethal_cat), PlayerProfile::default());
    let lethal_report = plan_route(&lethal_runner, &req, &SimJobToken::new()).unwrap();
    assert!(lethal_report.fastest.is_none());
}

#[test]
fn shop_shortlist_combat_gates_and_guild_unlock_filters() {
    let mut c = GameCatalog::default();
    add_combat_skills(&mut c);
    c.skills.insert(
        "MelvorBase:Woodcutting".into(),
        skill("MelvorBase:Woodcutting", "Woodcutting", false),
    );
    c.skills.insert(
        "MelvorBase:Ranching".into(),
        skill("MelvorBase:Ranching", "Ranching", false),
    );
    c.skills.insert(
        "MelvorBase:Herblore".into(),
        skill("MelvorBase:Herblore", "Herblore", false),
    );
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    c.shop_purchases
        .insert("pass_area".into(), shop_unlock("pass_area", 10));
    c.shop_purchases
        .insert("pass_ranch".into(), shop_unlock("pass_ranch", 10));
    c.shop_purchases
        .insert("pass_herb".into(), shop_unlock("pass_herb", 10));

    c.items
        .insert("log".into(), item("log", 10, ItemCapabilities::default()));
    c.items
        .insert("egg".into(), item("egg", 5, ItemCapabilities::default()));
    c.items
        .insert("herb".into(), item("herb", 2, ItemCapabilities::default()));
    c.items
        .insert("pot".into(), item("pot", 5, ItemCapabilities::default()));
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
    let e = enemy("gated_enemy", 2, 1, 1, 0.0, 2400.0);
    c.enemies.insert(e.id.clone(), e);
    c.combat_areas.insert(
        "gated_area".into(),
        CombatArea {
            id: "gated_area".into(),
            display_name: "Gated Area".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["gated_enemy".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![req_shop("pass_area")],
            display_requirements: vec![],
        },
    );
    c.ranching_lands.insert(
        "land1".into(),
        RanchingLand {
            id: "land1".into(),
            display_name: "Land".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_enclosures.insert(
        "pen1".into(),
        RanchingEnclosure {
            id: "pen1".into(),
            display_name: "Pen".into(),
            icon: String::new(),
            category: None,
            animals: vec!["chicken".into()],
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
            requirements: vec![req_shop("pass_ranch")],
            display_requirements: vec![],
        },
    );
    c.herblore_recipes.insert(
        "pot_r".into(),
        HerbloreRecipe {
            id: "pot_r".into(),
            display_name: "Pot".into(),
            icon: String::new(),
            category: Some("cat1".into()),
            subcategory: Some("sub1".into()),
            potion_group: Some("grp1".into()),
            potency: Some("p1".into()),
            potion_class: None,
            base_experience: 10.0,
            base_preparing_interval: 100.0,
            base_heating_interval: 100.0,
            base_stirring_interval: 100.0,
            base_bottling_interval: 100.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "herb".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "pot".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![req_shop("pass_herb")],
            display_requirements: vec![],
        },
    );
    add_rank(&mut c, "MelvorBase:Ranching", "r_r1", 1.0);
    c.mastery_guild_tasks.insert(
        "ranch_egg".into(),
        MasteryGuildTask {
            id: "ranch_egg".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ActionGainItem",
                "Data": { "Item": "egg", "MaxProgress": 1 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    add_rank(&mut c, "MelvorBase:Herblore", "h_r1", 1.0);
    c.mastery_guild_tasks.insert(
        "herb_cat".into(),
        MasteryGuildTask {
            id: "herb_cat".into(),
            skill_id: Some("MelvorBase:Herblore".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:HerbloreBrewPotionCategory",
                "Data": {
                    "Component": { "Entity": "MelvorBase:Herblore", "Component": "Action" },
                    "Category": "cat1",
                    "Subcategory": "sub1",
                    "PotionGroup": "grp1",
                    "Potency": "p1",
                    "MaxProgress": 1
                }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Hitpoints", 20);
    p.set_skill_level("MelvorBase:Strength", 20);
    p.set_skill_level("MelvorBase:Ranching", 10);
    p.set_skill_level("MelvorBase:Herblore", 10);
    p.owned_pool.set_currency(GP, 100);
    p.owned_pool.set_bank_quantity("herb", 100);
    p.ranching.unlocked_lands.insert("land1".into());
    p.ranching.enclosures.insert(
        "land1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "pen1".into(),
            ..Default::default()
        },
    );
    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());
    let run = |goal| {
        plan_route(
            &runner,
            &PlannerRequest {
                profile: p.clone(),
                goal,
                max_upgrades: 1,
                setup_hours: 1.0,
                deep: false,
                excluded_skills: Default::default(),
            },
            &SimJobToken::new(),
        )
        .unwrap()
    };

    // Exercises shortlist(Goal::Combat) + combat_gate
    let _ = run(Goal::Combat {
        target: CombatTarget::EnemyInArea {
            area_id: "gated_area".into(),
            enemy_id: "gated_enemy".into(),
        },
        duration_hours: Some(0.01),
        fighting_slayer_task: false,
        loadout_override: None,
    });
    // Exercises shortlist(Goal::Item)
    let _ = run(Goal::Item {
        item_id: "log".into(),
        quantity: 2,
        final_bank: true,
    });
    // Exercises unlock_guild_activity Ranching product-item filter
    let _ = run(Goal::Mastery {
        skill_id: "MelvorBase:Ranching".into(),
        rank_id: None,
        min_thieving_success_chance: None,
    });
    // Exercises unlock_guild_activity Herblore multi-field filter
    let _ = run(Goal::Mastery {
        skill_id: "MelvorBase:Herblore".into(),
        rank_id: None,
        min_thieving_success_chance: None,
    });
}

#[test]
fn next_goal_covers_passive_combat_slayer_and_guild_payback() {
    let mut c = GameCatalog::default();
    add_combat_skills(&mut c);
    for (id, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Farming", "Farming"),
        ("MelvorBase:Ranching", "Ranching"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }
    c.items
        .insert("log".into(), item("log", 1, ItemCapabilities::default()));
    c.items
        .insert("seed".into(), item("seed", 1, ItemCapabilities::default()));
    c.items
        .insert("crop".into(), item("crop", 1, ItemCapabilities::default()));
    c.items.insert(
        "flour".into(),
        item("flour", 1, ItemCapabilities::default()),
    );
    c.items
        .insert("milk".into(), item("milk", 1, ItemCapabilities::default()));
    c.woodcutting_recipes.insert(
        "wc1".into(),
        WoodcuttingRecipe {
            id: "wc1".into(),
            display_name: "Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 100.0,
            base_interval: 1000.0,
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
    // Mastery Guild Rank 1 + Bonus speeding up Woodcutting by 50% (exercises payback Kind::Guild + Op::Guild)
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    add_rank(&mut c, "MelvorBase:Woodcutting", "wc_r1", 1.0);
    c.mastery_guild_tasks.insert(
        "wc_t1".into(),
        MasteryGuildTask {
            id: "wc_t1".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ActionGainItem",
                "Data": { "Item": "log", "MaxProgress": 1 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_bonuses.insert(
        "wc_b1".into(),
        MasteryGuildBonus {
            id: "wc_b1".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            display_name: "Fast Axe".into(),
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::MasteryGuildRank {
                    skill_id: "MelvorBase:Woodcutting".into(),
                    rank_id: "wc_r1".into(),
                },
            }],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                items: vec![],
                currencies: vec![],
                bonuses: Some(ModifierBundle {
                    global: vec![],
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:WoodcuttingAction".into(),
                            name: "PercentInterval".into(),
                        },
                        value: -0.5,
                        local_context: None,
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    combat_effect: vec![],
                }),
            },
        },
    );
    // Passive Farming + Grain Mill + Ranching (including GP-cost animal to exercise currency stock check)
    c.farming_categories.insert(
        "fc".into(),
        FarmingCategory {
            id: "fc".into(),
            display_name: "FC".into(),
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
            display_name: "Plot 1".into(),
            category: "fc".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_recipes.insert(
        "farm1".into(),
        FarmingRecipe {
            id: "farm1".into(),
            display_name: "Crop".into(),
            icon: String::new(),
            category: "fc".into(),
            base_experience: 10.0,
            base_interval: 60_000.0,
            product: ItemQty {
                item_id: "crop".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "seed".into(),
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
    c.grain_mills.insert(
        "mill1".into(),
        GrainMill {
            id: "mill1".into(),
            display_name: "Mill".into(),
            icon: String::new(),
            storage_items: vec![],
            requirements: vec![],
        },
    );
    c.grain_mill_recipes.insert(
        "gm1".into(),
        GrainMillRecipe {
            id: "gm1".into(),
            display_name: "Mill Grain".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            product: ItemQty {
                item_id: "flour".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "crop".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_lands.insert(
        "land1".into(),
        RanchingLand {
            id: "land1".into(),
            display_name: "Land".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_enclosures.insert(
        "pen1".into(),
        RanchingEnclosure {
            id: "pen1".into(),
            display_name: "Pen".into(),
            icon: String::new(),
            category: None,
            animals: vec!["cow".into()],
            animal_limit: 2,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_animals.insert(
        "cow".into(),
        RanchingAnimal {
            id: "cow".into(),
            display_name: "Cow".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 20.0,
            purchase_costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 50,
                }],
            },
            base_variant_interval: 0.0,
            lifespan_interval: 7_200_000.0,
            product_interval: 600_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "milk".into(),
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
    let e = enemy("rat", 2, 1, 1, 0.0, 2400.0);
    c.enemies.insert(e.id.clone(), e);
    c.combat_areas.insert(
        "sewer".into(),
        CombatArea {
            id: "sewer".into(),
            display_name: "Sewer".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["rat".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.slayer_masters.insert(
        "master".into(),
        SlayerMaster {
            id: "master".into(),
            display_name: "Master".into(),
            icon: String::new(),
            areas: vec!["sewer".into()],
            unlock_requirements: vec![],
            base_task_length: 1,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 0,
            },
            block_slots: vec![],
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 10,
            },
            reward_currency: "MelvorBase:SlayerCoins".into(),
        },
    );

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Hitpoints", 20);
    p.set_skill_level("MelvorBase:Strength", 20);
    p.owned_pool.set_bank_quantity("seed", 10);
    p.owned_pool.set_bank_quantity("crop", 10);
    p.owned_pool.set_currency(GP, 0);
    p.farming.unlocked_plots.insert("plot1".into());
    p.ranching.unlocked_lands.insert("land1".into());
    p.ranching.enclosures.insert(
        "land1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "pen1".into(),
            ..Default::default()
        },
    );

    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());
    for deep in [false, true] {
        let report = plan_route(
            &runner,
            &PlannerRequest {
                profile: p.clone(),
                goal: Goal::Next {},
                max_upgrades: 1,
                setup_hours: 4.0,
                deep,
                excluded_skills: Default::default(),
            },
            &SimJobToken::new(),
        )
        .unwrap();
        assert!(report.evaluated > 0);
    }
}

#[test]
fn grain_mill_slot_blocker_reports_unlock_advice() {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Farming".into(),
        skill("MelvorBase:Farming", "Farming", false),
    );
    c.items
        .insert("crop".into(), item("crop", 1, ItemCapabilities::default()));
    c.items.insert(
        "flour".into(),
        item("flour", 1, ItemCapabilities::default()),
    );
    c.grain_mills.insert(
        "mill1".into(),
        GrainMill {
            id: "mill1".into(),
            display_name: "Mill".into(),
            icon: String::new(),
            storage_items: vec![],
            requirements: vec![req_level("MelvorBase:Farming", 25)],
        },
    );
    c.grain_mill_recipes.insert(
        "gm1".into(),
        GrainMillRecipe {
            id: "gm1".into(),
            display_name: "Mill Grain".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            product: ItemQty {
                item_id: "flour".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "crop".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Farming", 1);
    p.owned_pool.set_bank_quantity("crop", 10);

    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());
    let mut req = ChainRequest::new(
        p,
        ChainTarget::Passive(PassiveTarget::GrainMill {
            recipe_id: "gm1".into(),
        }),
    );
    req.mode = CalcMode::TargetQuantity(1);
    req.preview_locked = true;
    req.stage1_trials = 1;
    req.stage2_trials = 1;
    let report = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    let msg = format!("{:?} {:?}", report.blocked_reason, report.warnings);
    assert!(
        msg.contains("Unlock the Grain Mill."),
        "expected Grain Mill unlock advice, got: {msg}"
    );
}

#[test]
fn schedule_combat_shop_supply_and_local_search_fallback() {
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
    c.items.insert(
        "food".into(),
        item(
            "food",
            2,
            ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 30,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
        ),
    );
    c.items.insert(
        "sl_food".into(),
        item(
            "sl_food",
            2,
            ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 30,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
        ),
    );
    c.shop_purchases.insert(
        "buy_food".into(),
        ShopPurchase {
            id: "buy_food".into(),
            display_name: "Buy Food".into(),
            icon: String::new(),
            description: None,
            subcategory: "food".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "food".into(),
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
    c.shop_purchases.insert(
        "buy_sl_food".into(),
        ShopPurchase {
            id: "buy_sl_food".into(),
            display_name: "Buy Slayer Food".into(),
            icon: String::new(),
            description: None,
            subcategory: "food".into(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "sl_food".into(),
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
    let e = enemy("bruiser", 80, 20, 20, 60.0, 400.0);
    c.enemies.insert(e.id.clone(), e);
    c.combat_areas.insert(
        "arena".into(),
        CombatArea {
            id: "arena".into(),
            display_name: "Arena".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["bruiser".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.slayer_masters.insert(
        "master".into(),
        SlayerMaster {
            id: "master".into(),
            display_name: "Master".into(),
            icon: String::new(),
            areas: vec!["arena".into()],
            unlock_requirements: vec![],
            base_task_length: 2,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 0,
            },
            block_slots: vec![],
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 10,
            },
            reward_currency: "MelvorBase:SlayerCoins".into(),
        },
    );

    // 4-step chain: log -> plank -> frame -> crate triggers 4^6 = 4096 > 1024 2-opt local search.
    for id in ["log", "plank", "frame", "crate"] {
        c.items
            .insert(id.into(), item(id, 5, ItemCapabilities::default()));
    }
    c.woodcutting_recipes.insert(
        "cut_log".into(),
        WoodcuttingRecipe {
            id: "cut_log".into(),
            display_name: "Cut Log".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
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
    for (rid, input, output) in [
        ("make_plank", "log", "plank"),
        ("make_frame", "plank", "frame"),
        ("make_crate", "frame", "crate"),
    ] {
        c.artisan_recipes.insert(
            rid.into(),
            ArtisanRecipe {
                id: rid.into(),
                skill_id: "MelvorBase:Smithing".into(),
                display_name: rid.into(),
                icon: String::new(),
                category: None,
                subcategory: None,
                base_experience: 15.0,
                base_interval: 1000.0,
                steps: 1,
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: input.into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                products: vec![ChanceItemQty {
                    item_id: output.into(),
                    quantity: 1,
                    chance: 1.0,
                    is_collectable: false,
                }],
                requirements: vec![],
                display_requirements: vec![],
                goal_categories: vec![],
            },
        );
    }
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut base_p = PlayerProfile::default();
    base_p.set_skill_level("MelvorBase:Hitpoints", 25);
    base_p.set_skill_level("MelvorBase:Attack", 10);
    base_p.set_skill_level("MelvorBase:Strength", 18);
    base_p.set_skill_level("MelvorBase:Defence", 5);
    base_p.owned_pool.set_bank_quantity("food", 0);
    base_p.owned_pool.set_bank_quantity("sl_food", 0);
    base_p.skill_loadouts.insert(
        "MelvorBase:Combat".into(),
        SkillLoadout {
            attack_stance: Some("MelvorBase:Stab".into()),
            food: Some(ConsumableSlotConfig::new(
                "food",
                DepletionMode::SelfSustain,
            )),
            ..Default::default()
        },
    );
    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());
    let single = AfkSchedule::SingleWindow {
        hours: 0.25,
        offline_cap_hours: None,
    };

    // Tight GP triggers buy_for_actions limit=Some(actions); ample GP triggers limit=None.
    for gp in [150_i64, 50_000_i64] {
        let mut p = base_p.clone();
        p.owned_pool.set_currency(GP, gp);
        let mut req = ChainRequest::new(
            p,
            ChainTarget::Combat(CombatTarget::EnemyInArea {
                enemy_id: "bruiser".into(),
                area_id: "arena".into(),
            }),
        );
        req.mode = CalcMode::SteadyState;
        req.stage1_trials = 4;
        req.stage2_trials = 4;
        let rep = runner
            .optimize_afk_schedule(&req, &single, &SimJobToken::new())
            .unwrap();
        assert!(!rep.blocks.is_empty());
    }

    // SlayerMaster with enemy-specific Deplete food override bought from shop.
    for gp in [150_i64, 50_000_i64] {
        let mut p = base_p.clone();
        p.owned_pool.set_currency(GP, gp);
        p.slayer_preferences.enemy_loadouts.insert(
            "bruiser".into(),
            SkillLoadout {
                attack_stance: Some("MelvorBase:Stab".into()),
                food: Some(ConsumableSlotConfig::new("sl_food", DepletionMode::Deplete)),
                ..Default::default()
            },
        );
        let mut req = ChainRequest::new(
            p,
            ChainTarget::Combat(CombatTarget::SlayerMaster("master".into())),
        );
        req.mode = CalcMode::SteadyState;
        req.stage1_trials = 4;
        req.stage2_trials = 4;
        let rep = runner
            .optimize_afk_schedule(&req, &single, &SimJobToken::new())
            .unwrap();
        assert!(!rep.blocks.is_empty());
    }

    // 4-step chain across 6 repeating blocks (4^6 = 4096 > 1024) triggers 2-opt local search.
    let mut p_chain = base_p;
    p_chain.set_skill_level("MelvorBase:Woodcutting", 10);
    p_chain.set_skill_level("MelvorBase:Smithing", 10);
    let mut chain_req = ChainRequest::new(
        p_chain,
        ChainTarget::Item {
            item_id: "crate".into(),
        },
    );
    chain_req.mode = CalcMode::SteadyState;
    chain_req.stage1_trials = 4;
    chain_req.stage2_trials = 4;
    let repeating = AfkSchedule::Repeating(vec![0.5, 2.0, 1.0, 3.0, 0.5, 1.5]);
    let sched_rep = runner
        .optimize_afk_schedule(&chain_req, &repeating, &SimJobToken::new())
        .unwrap();
    assert_eq!(sched_rep.blocks.len(), 6);
}

#[test]
fn planner_combat_owned_dark_alternatives_and_food_picks() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.attack_stances.insert(
        "MelvorBase:Accurate".into(),
        AttackStance {
            id: "MelvorBase:Accurate".into(),
            display_name: "Accurate".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Ranged".into(),
            evasion_stat: "MelvorBase:RangedDefenceBonus".into(),
            accuracy_stat: "MelvorBase:RangedAttackBonus".into(),
            bonuses: None,
            experience_gain: vec![DamageExperienceGain {
                skill_id: "MelvorBase:Ranged".into(),
                experience_per_damage: 0.4,
            }],
        },
    );
    c.skills.insert(
        "MelvorBase:Ranged".into(),
        skill("MelvorBase:Ranged", "Ranged", true),
    );
    c.weapon_types.insert(
        "MelvorBase:Bow".into(),
        WeaponType {
            id: "MelvorBase:Bow".into(),
            display_name: "Bow".into(),
            stances: vec!["MelvorBase:Accurate".into()],
        },
    );
    for (id, fits) in [
        ("MelvorBase:Weapon", "Weapon"),
        ("MelvorBase:Ammo", "Ammo"),
        ("MelvorBase:Helmet", "Helmet"),
        ("MelvorBase:Shield", "Shield"),
    ] {
        c.equipment_slots.insert(
            id.into(),
            EquipmentSlot {
                id: id.into(),
                display_name: fits.into(),
                fits_type: fits.into(),
                unlock_requirements: vec![],
            },
        );
    }
    let eq_item = |id: &str,
                   fits: &str,
                   weapon: Option<WeaponCapability>,
                   ammo_type: Option<&str>,
                   light: f64,
                   charged: bool| {
        let mut bonuses = None;
        if light > 0.0 {
            bonuses = Some(ModifierBundle {
                global: vec![],
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Character".into(),
                        name: "FlatLight".into(),
                    },
                    value: light,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                combat_effect: vec![],
            });
        }
        item(
            id,
            10,
            ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: fits.into(),
                    occupies_slots: vec![],
                    requirements: vec![],
                    stats: CombatStatsBlock::default(),
                    bonuses,
                    can_equip_quantity: charged || ammo_type.is_some(),
                    attacks: vec![],
                    ammo_type: ammo_type.map(Into::into),
                    consumes_on: if charged {
                        vec![TypedData {
                            kind: "MelvorBase:CombatAttack".into(),
                            data: json!({}),
                        }]
                    } else {
                        vec![]
                    },
                }),
                weapon,
                ..Default::default()
            },
        )
    };
    c.items.insert(
        "sword".into(),
        eq_item(
            "sword",
            "Weapon",
            Some(WeaponCapability {
                weapon_type: "MelvorBase:Melee".into(),
                damage_type: "MelvorBase:Normal".into(),
                elements: vec![],
                required_ammo_type: None,
            }),
            None,
            0.0,
            false,
        ),
    );
    let mut bow_item = eq_item(
        "bow",
        "Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Bow".into(),
            damage_type: "MelvorBase:Normal".into(),
            elements: vec![],
            required_ammo_type: Some("Arrow".into()),
        }),
        None,
        0.0,
        false,
    );
    bow_item
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".into(), 10.0);
    c.items.insert("bow".into(), bow_item);
    let mut arrow_item = eq_item("arrow", "Ammo", None, Some("Arrow"), 0.0, false);
    arrow_item
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".into(), 10.0);
    c.items.insert("arrow".into(), arrow_item);
    c.items.insert(
        "old_arrow".into(),
        eq_item("old_arrow", "Ammo", None, Some("Arrow"), 0.0, false),
    );
    c.items.insert(
        "lantern".into(),
        eq_item("lantern", "Shield", None, None, 10.0, false),
    );
    c.items.insert(
        "charged_helm".into(),
        eq_item("charged_helm", "Helmet", None, None, 15.0, true),
    );

    let food_item =
        |id: &str, heal: i64, owner: Option<ComponentRef>, stat: Option<(&str, f64)>| {
            let bonuses = stat.map(|(name, value)| ModifierBundle {
                global: vec![],
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:Character".into(),
                        name: name.into(),
                    },
                    value,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                combat_effect: vec![],
            });
            item(
                id,
                5,
                ItemCapabilities {
                    food: Some(FoodCapability {
                        base_healing: heal,
                        bonuses,
                        bonuses_component: owner,
                    }),
                    ..Default::default()
                },
            )
        };
    let combat_food = Some(ComponentRef {
        entity: "MelvorBase:Combat".into(),
        component: "Food".into(),
    });
    let non_combat_food = Some(ComponentRef {
        entity: "MelvorBase:Woodcutting".into(),
        component: "Food".into(),
    });
    c.items
        .insert("heal_food".into(), food_item("heal_food", 100, None, None));
    c.items.insert(
        "def_food".into(),
        food_item(
            "def_food",
            40,
            combat_food.clone(),
            Some(("FlatProtectionRating", 20.0)),
        ),
    );
    c.items.insert(
        "off_food".into(),
        food_item(
            "off_food",
            40,
            combat_food.clone(),
            Some(("FlatPowerRating", 40.0)),
        ),
    );
    c.items.insert(
        "light_food".into(),
        food_item("light_food", 40, combat_food, Some(("FlatLight", 10.0))),
    );
    c.items.insert(
        "wc_food".into(),
        food_item(
            "wc_food",
            20,
            non_combat_food,
            Some(("FlatPowerRating", 999.0)),
        ),
    );

    let e = enemy("shade", 4, 1, 1, 0.0, 2400.0);
    c.enemies.insert(e.id.clone(), e);
    c.combat_areas.insert(
        "dark_cave".into(),
        CombatArea {
            id: "dark_cave".into(),
            display_name: "Dark Cave".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 15,
            enemies: vec!["shade".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Hitpoints", 20);
    p.set_skill_level("MelvorBase:Attack", 10);
    p.set_skill_level("MelvorBase:Strength", 10);
    p.set_skill_level("MelvorBase:Ranged", 10);
    for id in ["sword", "bow", "lantern"] {
        p.owned_pool.owned_items.insert(id.into());
        p.owned_pool.set_bank_quantity(id, 1);
    }
    p.owned_pool.owned_items.insert("arrow".into());
    p.owned_pool.set_bank_quantity("arrow", 50);
    p.owned_pool.owned_items.insert("old_arrow".into());
    p.owned_pool.set_bank_quantity("old_arrow", 50);
    p.owned_pool.owned_items.insert("charged_helm".into());
    p.owned_pool.set_bank_quantity("charged_helm", 50);
    for id in ["heal_food", "def_food", "off_food", "light_food", "wc_food"] {
        p.owned_pool.set_bank_quantity(id, 50);
    }
    let mut combat = SkillLoadout {
        attack_stance: Some("MelvorBase:Stab".into()),
        food: Some(ConsumableSlotConfig::new(
            "heal_food",
            DepletionMode::Deplete,
        )),
        ammo: Some(ConsumableSlotConfig::new(
            "old_arrow",
            DepletionMode::Deplete,
        )),
        ..Default::default()
    };
    combat
        .equipment
        .insert("MelvorBase:Weapon".into(), "sword".into());
    p.skill_loadouts.insert("MelvorBase:Combat".into(), combat);

    let req = CombatBlockRequest {
        target: CombatTarget::EnemyInArea {
            enemy_id: "shade".into(),
            area_id: "dark_cave".into(),
        },
        duration_hours: Some(0.05),
        trials: 8,
        include_owned_alternatives: true,
        ..Default::default()
    };
    let plan = plan_combat_block(&c, &p, &req, &SimJobToken::new()).unwrap();
    assert!(plan.candidates.len() >= 3);
    assert!(plan.candidates.iter().any(|cand| cand.feasible));
}

#[test]
fn runner_roi_heist_craft_combat_window_and_slayer_screening() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (id, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Smithing", "Smithing"),
        ("MelvorBase:Cooking", "Cooking"),
        ("MelvorBase:Herblore", "Herblore"),
        ("MelvorBase:Farming", "Farming"),
        ("MelvorBase:Ranching", "Ranching"),
        ("MelvorBase:Thieving", "Thieving"),
    ] {
        c.skills.insert(id.into(), skill(id, name, false));
    }
    c.equipment_slots.insert(
        "MelvorBase:Helmet".into(),
        EquipmentSlot {
            id: "MelvorBase:Helmet".into(),
            display_name: "Helmet".into(),
            fits_type: "Helmet".into(),
            unlock_requirements: vec![],
        },
    );
    for id in [
        "log",
        "bar",
        "raw_fish",
        "cooked_fish",
        "herb",
        "pot",
        "seed",
        "crop",
        "flour",
        "egg",
    ] {
        c.items
            .insert(id.into(), item(id, 5, ItemCapabilities::default()));
    }
    c.items.insert(
        "food".into(),
        item(
            "food",
            5,
            ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 80,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
        ),
    );
    // Craftable Woodcutting speed helmet for ROI craft-time evaluation.
    c.items.insert(
        "fast_helm".into(),
        item(
            "fast_helm",
            25,
            ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "Helmet".into(),
                    occupies_slots: vec![],
                    requirements: vec![],
                    stats: CombatStatsBlock::default(),
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:WoodcuttingAction".into(),
                                name: "PercentInterval".into(),
                            },
                            value: -0.25,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        }],
                        combat_effect: vec![],
                    }),
                    can_equip_quantity: false,
                    attacks: vec![],
                    ammo_type: None,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.woodcutting_recipes.insert(
        "wc1".into(),
        WoodcuttingRecipe {
            id: "wc1".into(),
            display_name: "Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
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
    c.artisan_recipes.insert(
        "craft_helm".into(),
        ArtisanRecipe {
            id: "craft_helm".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Craft Helm".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "log".into(),
                    quantity: 2,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "fast_helm".into(),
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
        "smelt_bar".into(),
        ArtisanRecipe {
            id: "smelt_bar".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Smelt Bar".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "log".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "bar".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
            goal_categories: vec![],
        },
    );
    c.cooking_recipes.insert(
        "cook_fish".into(),
        CookingRecipe {
            id: "cook_fish".into(),
            display_name: "Cook Fish".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "raw_fish".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "cooked_fish".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            difficulty: 1.0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.herblore_recipes.insert(
        "brew_pot".into(),
        HerbloreRecipe {
            id: "brew_pot".into(),
            display_name: "Brew Pot".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 10.0,
            base_preparing_interval: 250.0,
            base_heating_interval: 250.0,
            base_stirring_interval: 250.0,
            base_bottling_interval: 250.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "herb".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "pot".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_categories.insert(
        "fc".into(),
        FarmingCategory {
            id: "fc".into(),
            display_name: "FC".into(),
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
            display_name: "Plot 1".into(),
            category: "fc".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_recipes.insert(
        "farm1".into(),
        FarmingRecipe {
            id: "farm1".into(),
            display_name: "Crop".into(),
            icon: String::new(),
            category: "fc".into(),
            base_experience: 10.0,
            base_interval: 60_000.0,
            product: ItemQty {
                item_id: "crop".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "seed".into(),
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
    c.grain_mills.insert(
        "mill1".into(),
        GrainMill {
            id: "mill1".into(),
            display_name: "Mill".into(),
            icon: String::new(),
            storage_items: vec![],
            requirements: vec![],
        },
    );
    c.grain_mill_recipes.insert(
        "gm1".into(),
        GrainMillRecipe {
            id: "gm1".into(),
            display_name: "Mill Grain".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            product: ItemQty {
                item_id: "flour".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "crop".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_lands.insert(
        "land1".into(),
        RanchingLand {
            id: "land1".into(),
            display_name: "Land".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_enclosures.insert(
        "pen1".into(),
        RanchingEnclosure {
            id: "pen1".into(),
            display_name: "Pen".into(),
            icon: String::new(),
            category: None,
            animals: vec!["hen".into()],
            animal_limit: 2,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_animals.insert(
        "hen".into(),
        RanchingAnimal {
            id: "hen".into(),
            display_name: "Hen".into(),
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
    c.thieving_heist_bonuses.insert(
        "heist1".into(),
        ThievingHeistBonus {
            id: "heist1".into(),
            display_name: "Quick Fingers".into(),
            bonuses: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:ThievingAction".into(),
                    name: "PercentInterval".into(),
                },
                value: -0.25,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            requirements: vec![],
        },
    );
    c.thieving_recipes.insert(
        "th1".into(),
        ThievingRecipe {
            id: "th1".into(),
            display_name: "Pickpocket".into(),
            icon: String::new(),
            category: "town".into(),
            recipe_type: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            stages: 1,
            damage: 5,
            perception: 1.0,
            base_currency_loot_chance: 1.0,
            currency_reward: Some(CurrencyRange {
                currency_id: GP.into(),
                min_quantity: 10,
                max_quantity: 20,
            }),
            base_common_loot_chance: 0.0,
            common_drop_table: vec![],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec!["heist1".into()],
            requirements: vec![],
            access_requirements: vec![],
            display_requirements: vec![],
        },
    );
    let e = enemy("grunt", 5, 10, 10, 20.0, 700.0);
    c.enemies.insert(e.id.clone(), e);
    c.combat_areas.insert(
        "field".into(),
        CombatArea {
            id: "field".into(),
            display_name: "Field".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec!["grunt".into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.dungeons.insert(
        "crypt".into(),
        Dungeon {
            id: "crypt".into(),
            display_name: "Crypt".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            waves: vec![DungeonWave {
                enemies: vec![DungeonWaveEnemy {
                    enemy_id: "grunt".into(),
                    weight: 1.0,
                }],
                count: 2,
            }],
            rewards: DropPool::default(),
            passives: vec![],
            effect: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.slayer_masters.insert(
        "master".into(),
        SlayerMaster {
            id: "master".into(),
            display_name: "Master".into(),
            icon: String::new(),
            areas: vec!["field".into()],
            unlock_requirements: vec![],
            base_task_length: 1,
            reroll_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 0,
            },
            block_slots: vec![],
            block_cost: CurrencyQty {
                currency_id: "MelvorBase:SlayerCoins".into(),
                quantity: 10,
            },
            reward_currency: "MelvorBase:SlayerCoins".into(),
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Hitpoints", 20);
    p.set_skill_level("MelvorBase:Attack", 10);
    p.set_skill_level("MelvorBase:Strength", 15);
    p.set_skill_level("MelvorBase:Thieving", 10);
    p.owned_pool.set_bank_quantity("food", 10);
    p.owned_pool.set_bank_quantity("log", 10);
    p.owned_pool.set_bank_quantity("raw_fish", 10);
    p.owned_pool.set_bank_quantity("herb", 10);
    p.owned_pool.set_bank_quantity("seed", 10);
    p.owned_pool.set_bank_quantity("crop", 10);
    p.farming.unlocked_plots.insert("plot1".into());
    p.ranching.unlocked_lands.insert("land1".into());
    p.ranching.enclosures.insert(
        "land1".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "pen1".into(),
            ..Default::default()
        },
    );
    p.skill_loadouts.insert(
        "MelvorBase:Combat".into(),
        SkillLoadout {
            attack_stance: Some("MelvorBase:Stab".into()),
            food: Some(ConsumableSlotConfig {
                item_id: "food".into(),
                depletion_mode: DepletionMode::Deplete,
                quantity_override: Some(10),
                enabled: true,
            }),
            ..Default::default()
        },
    );
    let runner = SimRunner::new(Arc::new(c), PlayerProfile::default());
    let tok = SimJobToken::new();

    // 1. Thieving heist bonus ROI
    let th_roi = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile: p.clone(),
                target: ChainTarget::SkillAction(mi2_sim::skills::SkillActionTarget::Thieving {
                    recipe_id: "th1".into(),
                }),
                objective: ObjectiveMetric::TrueNetGpPerHr,
                use_bank_stock: true,
                include_unaffordable: true,
                max_results: 12,
                seed: 7,
            },
            &tok,
        )
        .unwrap();
    assert!(
        th_roi
            .entries
            .iter()
            .any(|e| e.kind == mi2_sim::runner::UpgradeKind::ThievingHeistBonus),
        "expected ThievingHeistBonus ROI entry, got: {:?}",
        th_roi
            .entries
            .iter()
            .map(|e| &e.upgrade_id)
            .collect::<Vec<_>>()
    );

    // 2. Craftable equipment ROI (recursive crafting cost + time)
    let wc_roi = runner
        .evaluate_upgrade_roi(
            &UpgradeRoiRequest {
                profile: p.clone(),
                target: ChainTarget::SkillAction(mi2_sim::skills::SkillActionTarget::Woodcutting {
                    recipe_id: "wc1".into(),
                }),
                objective: ObjectiveMetric::EffectiveTargetXpPerHr,
                use_bank_stock: true,
                include_unaffordable: true,
                max_results: 12,
                seed: 7,
            },
            &tok,
        )
        .unwrap();
    assert!(
        wc_roi
            .entries
            .iter()
            .any(|e| e.upgrade_id == "equip:fast_helm"),
        "expected craftable fast_helm ROI entry, got: {:?}",
        wc_roi
            .entries
            .iter()
            .map(|e| &e.upgrade_id)
            .collect::<Vec<_>>()
    );

    // 3. Combat Lab stocked-window lethal check on EnemyInArea and Dungeon
    for target in [
        CombatTarget::EnemyInArea {
            enemy_id: "grunt".into(),
            area_id: "field".into(),
        },
        CombatTarget::Dungeon("crypt".into()),
    ] {
        let mut p_zero = p.clone();
        p_zero
            .skill_loadouts
            .get_mut("MelvorBase:Combat")
            .unwrap()
            .food = Some(ConsumableSlotConfig {
            item_id: "food".into(),
            depletion_mode: DepletionMode::Deplete,
            quantity_override: Some(0),
            enabled: true,
        });
        let lab = runner
            .run_combat_lab(
                &CombatLabRequest {
                    profile: p_zero,
                    target,
                    duration_hours: 0.1,
                    trials: 20,
                    ..Default::default()
                },
                &tok,
            )
            .unwrap();
        assert_eq!(lab.window.food_starting_quantity, Some(0));
    }

    // 4. Rankings with include_craft_ups for artisan/cooking/herblore/farming/grainmill/ranching + Slayer screening
    let opts = RankingSimOptions {
        include_craft_ups: true,
        optimize_owned_gear: true,
        trials: 4,
        steady_state_hours: 1.0,
        ..Default::default()
    };
    for skill in [
        "MelvorBase:Smithing",
        "MelvorBase:Cooking",
        "MelvorBase:Herblore",
        "MelvorBase:Farming",
        "MelvorBase:Ranching",
        "MelvorBase:Slayer",
    ] {
        let rows = runner
            .rank_skill_methods_with_config(
                &p,
                Some(skill),
                ObjectiveMetric::TotalXpPerHr,
                opts,
                &tok,
                |_| {},
            )
            .unwrap();
        assert!(!rows.is_empty(), "expected ranking rows for {skill}");
    }
}
