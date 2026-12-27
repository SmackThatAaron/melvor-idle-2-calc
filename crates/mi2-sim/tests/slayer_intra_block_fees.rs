//! Verified Slayer Master replays can fund same-block currency fees from
//! intra-block reward inflows actually applied to the ledger, without generic
//! netting, negative stock, double counting, or borrowing from the future.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout, SlayerMasterConfig,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    Attack, AttackChance, AttackStance, CombatArea, CombatStatsBlock, Currency, CurrencyQty,
    DamageExperienceGain, DropPool, Enemy, EquipmentCapability, EquipmentSlot, FoodCapability,
    GameCatalog, Item, ItemCapabilities, ItemRange, MasteryGuildRank, MasteryGuildTask,
    ShopPurchase, SlayerMaster, WeaponCapability, WeaponType,
};
use mi2_sim::combat::CombatTarget;
use mi2_sim::planner::combat::{CombatBlockRequest, plan_combat_block};
use mi2_sim::planner::ledger::{Ledger, TimedStep};
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::runner::{SimJobToken, SimRunner};
use serde_json::json;

const SC: &str = "MelvorBase:SlayerCoins";
const GP: &str = "MelvorBase:GoldPieces";
const FOOD: &str = "test:Food";
const SWORD: &str = "test:Sword";
const MASTER: &str = "test:SlayerMaster";
const AREA: &str = "test:SlayerArea";
const ATTACKER: &str = "test:Attacker";
const SKIPPED: &str = "test:Skipped";
const STANCE: &str = "MelvorBase:Stab";
const AUTO_EAT: &str = "test:AutoEat";

fn fixed_attack(id: &str, dmg: i64) -> Attack {
    Attack {
        id: id.into(),
        display_name: id.into(),
        damage_type: Some("MelvorBase:Normal".into()),
        hits: vec![json!({
            "Count": 1,
            "Interval": 1,
            "Damage": [{
                "Character": "Attacker",
                "Formula": { "Type": "MelvorBase:Fixed", "Data": { "Damage": dmg } }
            }]
        })],
        is_avoidable: false,
        pre_hit_effects: vec![],
        on_hit_effects: vec![],
    }
}

fn synthetic_slayer_fixture(starting_food: u64) -> (GameCatalog, PlayerProfile) {
    let mut catalog = GameCatalog::default();

    for id in [GP, SC] {
        catalog.currencies.insert(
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

    catalog.attack_stances.insert(
        STANCE.into(),
        AttackStance {
            id: STANCE.into(),
            display_name: "Stab".into(),
            icon: String::new(),
            combat_style: "MelvorBase:Melee".into(),
            accuracy_stat: "MelvorBase:StabAttackBonus".into(),
            evasion_stat: "MelvorBase:StabDefenceBonus".into(),
            bonuses: None,
            experience_gain: vec![DamageExperienceGain {
                skill_id: "MelvorBase:Strength".into(),
                experience_per_damage: 0.4,
            }],
        },
    );
    catalog.weapon_types.insert(
        "test:SwordType".into(),
        WeaponType {
            id: "test:SwordType".into(),
            display_name: "Sword".into(),
            stances: vec![STANCE.into()],
        },
    );
    catalog.equipment_slots.insert(
        "MelvorBase:Weapon".into(),
        EquipmentSlot {
            id: "MelvorBase:Weapon".into(),
            display_name: "Weapon".into(),
            fits_type: "MelvorBase:Weapon".into(),
            unlock_requirements: vec![],
        },
    );

    catalog
        .attacks
        .insert("test:PlayerHit".into(), fixed_attack("test:PlayerHit", 35));
    catalog
        .attacks
        .insert("test:EnemyPoke".into(), fixed_attack("test:EnemyPoke", 15));

    let mut sword_stats = CombatStatsBlock::default();
    sword_stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 1000.0);
    catalog.items.insert(
        SWORD.into(),
        Item {
            id: SWORD.into(),
            display_name: "Test Sword".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: GP.into(),
                quantity: 1,
            },
            capabilities: ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:Weapon".into(),
                    occupies_slots: vec!["MelvorBase:Weapon".into()],
                    requirements: vec![],
                    stats: sword_stats,
                    bonuses: None,
                    can_equip_quantity: false,
                    attacks: vec![AttackChance {
                        attack_id: "test:PlayerHit".into(),
                        chance: 1.0,
                    }],
                    ammo_type: None,
                    consumes_on: vec![],
                }),
                weapon: Some(WeaponCapability {
                    weapon_type: "test:SwordType".into(),
                    damage_type: "MelvorBase:Normal".into(),
                    elements: vec!["MelvorBase:Neutral".into()],
                    required_ammo_type: None,
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );

    catalog.items.insert(
        FOOD.into(),
        Item {
            id: FOOD.into(),
            display_name: "Test Food".into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: GP.into(),
                quantity: 1,
            },
            capabilities: ItemCapabilities {
                food: Some(FoodCapability {
                    base_healing: 50,
                    bonuses: None,
                    bonuses_component: None,
                }),
                ..Default::default()
            },
            bank_tags: vec![],
            ignore_completion: false,
        },
    );

    // Auto-Eat upgrade (owned by default profile so combat is safe against EnemyPoke).
    catalog.shop_purchases.insert(
        AUTO_EAT.into(),
        ShopPurchase {
            id: AUTO_EAT.into(),
            display_name: "Auto-Eat".into(),
            icon: String::new(),
            subcategory: String::new(),
            description: None,
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
            costs: Default::default(),
            provides: mi2_data::ShopProvides {
                bonuses: Some(mi2_data::ModifierBundle {
                    component: vec![
                        mi2_data::ComponentModifier {
                            stat: mi2_data::StatKey {
                                stats_type: "MelvorBase:AutoEat".into(),
                                name: "Threshold".into(),
                            },
                            value: 0.4,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        mi2_data::ComponentModifier {
                            stat: mi2_data::StatKey {
                                stats_type: "MelvorBase:AutoEat".into(),
                                name: "Efficiency".into(),
                            },
                            value: 1.0,
                            local_context: None,
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        mi2_data::ComponentModifier {
                            stat: mi2_data::StatKey {
                                stats_type: "MelvorBase:AutoEat".into(),
                                name: "Limit".into(),
                            },
                            value: 0.8,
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

    for (id, name, attack_interval) in [
        (ATTACKER, "Easy Attacker", 1000.0),
        (SKIPPED, "Easy Skipped", 1000.0),
    ] {
        let mut stats = CombatStatsBlock::default();
        stats
            .stats
            .insert("MelvorBase:AttackInterval".into(), attack_interval);
        catalog.enemies.insert(
            id.into(),
            Enemy {
                id: id.into(),
                display_name: name.into(),
                icon: String::new(),
                levels: BTreeMap::from([("MelvorBase:Hitpoints".into(), 10)]),
                stats,
                damage_type: Some("MelvorBase:Normal".into()),
                element: None,
                stances: vec![],
                drops: DropPool::default(),
                attacks: vec![AttackChance {
                    attack_id: "test:EnemyPoke".into(),
                    chance: 1.0,
                }],
                passives: vec![],
                requirements: vec![],
                display_requirements: vec![],
                ignore_completion: false,
            },
        );
    }

    catalog.combat_areas.insert(
        AREA.into(),
        CombatArea {
            id: AREA.into(),
            display_name: "Slayer Area".into(),
            icon: String::new(),
            category: String::new(),
            difficulty: None,
            darkness: 0,
            enemies: vec![ATTACKER.into(), SKIPPED.into()],
            passives: vec![],
            effect: None,
            rewards: None,
            unlock_requirements: vec![],
            display_requirements: vec![],
        },
    );

    catalog.slayer_masters.insert(
        MASTER.into(),
        SlayerMaster {
            id: MASTER.into(),
            display_name: "Synthetic Master".into(),
            icon: String::new(),
            areas: vec![AREA.into()],
            unlock_requirements: vec![],
            base_task_length: 2,
            reroll_cost: CurrencyQty {
                currency_id: SC.into(),
                quantity: 5,
            },
            block_slots: vec![],
            block_cost: CurrencyQty {
                currency_id: SC.into(),
                quantity: 25,
            },
            reward_currency: SC.into(),
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Hitpoints", 20);
    profile.set_skill_level("MelvorBase:Attack", 40);
    profile.set_skill_level("MelvorBase:Strength", 40);
    profile.set_skill_level("MelvorBase:Slayer", 1);
    profile.set_shop_purchase(AUTO_EAT, 1);
    profile.owned_pool.set_currency(SC, 0);
    profile.owned_pool.owned_items.insert(SWORD.into());
    if starting_food > 0 {
        profile.owned_pool.set_bank_quantity(FOOD, starting_food);
        profile
            .owned_pool
            .set_consumable_quantity(FOOD, starting_food);
    }

    let loadout = SkillLoadout {
        equipment: BTreeMap::from([("MelvorBase:Weapon".into(), SWORD.into())]),
        attack_stance: Some(STANCE.into()),
        food: Some(ConsumableSlotConfig::new(FOOD, DepletionMode::Deplete)),
        ..Default::default()
    };
    profile
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), loadout);
    profile.slayer_preferences.masters.insert(
        MASTER.into(),
        SlayerMasterConfig {
            skipped_enemies: BTreeSet::from([SKIPPED.into()]),
            extended_enemies: BTreeSet::from([ATTACKER.into()]),
            ..Default::default()
        },
    );

    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    (catalog, profile)
}

#[test]
fn finite_slayer_blocks_resume_once_without_rebuying_an_extension() {
    use mi2_sim::combat::{
        CombatSimConfig, CombatStopReason, SlayerStopCondition,
        simulate_slayer_master_trial_with_config,
    };
    use rand_core::SeedableRng;
    use rand_xoshiro::Xoshiro256PlusPlus;
    let (catalog, mut profile) = synthetic_slayer_fixture(1_000);
    profile.owned_pool.set_currency(SC, 10_000);
    let cfg = profile.slayer_preferences.masters.get_mut(MASTER).unwrap();
    cfg.resume_current_task = true;
    cfg.current_task_enemy = Some(ATTACKER.into());
    cfg.current_task_length = 42;
    cfg.current_task_progress = 40;
    cfg.blocked_enemies.insert(ATTACKER.into());
    cfg.skipped_enemies.insert(ATTACKER.into());
    profile.slayer_current_task_extended.insert(MASTER.into());
    let run = |p: &PlayerProfile, stop, fresh| {
        simulate_slayer_master_trial_with_config(
            &catalog,
            p,
            MASTER,
            stop,
            None,
            &CombatSimConfig {
                fresh_slayer_tasks: fresh,
                ..Default::default()
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(99),
        )
    };
    let first = run(&profile, SlayerStopCondition::Kills(1), false);
    assert_eq!(first.stop_reason, CombatStopReason::KillsReached);
    assert_eq!(first.per_enemy[ATTACKER].kills, 1);
    assert_eq!(
        (
            first.tasks_assigned,
            first.tasks_skipped,
            first.tasks_extended
        ),
        (0, 0, 0)
    );
    assert_eq!(first.slayer_coins_spent_extensions, 0);
    let update = first.slayer_task_update.unwrap();
    assert!(update.extended);
    assert_eq!((update.progress, update.length), (41, 42));
    update.apply(&mut profile);

    let probe = run(&profile, SlayerStopCondition::Kills(1), true);
    assert!(!probe.per_enemy.contains_key(ATTACKER));
    assert!(probe.slayer_task_update.is_none());
    let second = run(&profile, SlayerStopCondition::Tasks(1), false);
    assert_eq!(second.stop_reason, CombatStopReason::TasksReached);
    assert_eq!(second.total_kills, 1);
    assert_eq!(second.slayer_coins_spent_extensions, 0);
    assert_eq!(second.per_enemy[ATTACKER].tasks_completed, 1);
    second.slayer_task_update.unwrap().apply(&mut profile);
    assert_eq!(
        profile.slayer_preferences.masters[MASTER]
            .current_task_enemy
            .as_deref(),
        Some(SKIPPED)
    );
    assert!(profile.slayer_preferences.masters[MASTER].pending_assignment);
    assert!(!profile.is_slayer_current_task_extended(MASTER));
    let fresh = run(&profile, SlayerStopCondition::Kills(1), false);
    assert_eq!(fresh.tasks_assigned, 1);
    assert_eq!(fresh.per_enemy[SKIPPED].kills, 1);
    assert!(!fresh.per_enemy.contains_key(ATTACKER));
}

#[test]
fn a_visible_new_offer_can_be_rerolled_once_before_a_paid_block() {
    use mi2_sim::combat::{
        CombatSimConfig, SlayerStopCondition, simulate_slayer_master_trial_with_config,
    };
    use rand_core::SeedableRng;
    use rand_xoshiro::Xoshiro256PlusPlus;
    let (catalog, mut profile) = synthetic_slayer_fixture(1000);
    profile.owned_pool.set_currency(SC, 10_000);
    let cfg = profile.slayer_preferences.masters.get_mut(MASTER).unwrap();
    cfg.resume_current_task = true;
    cfg.current_task_enemy = Some(SKIPPED.into());
    cfg.current_task_length = 20;
    cfg.pending_assignment = true;
    cfg.skipped_enemies.insert(SKIPPED.into());
    cfg.extended_enemies.clear();
    let run = |p: &PlayerProfile| {
        simulate_slayer_master_trial_with_config(
            &catalog,
            p,
            MASTER,
            SlayerStopCondition::Kills(1),
            None,
            &CombatSimConfig::default(),
            &mut Xoshiro256PlusPlus::seed_from_u64(42),
        )
    };
    let paid = run(&profile);
    assert!(paid.tasks_skipped >= 1);
    assert_eq!(
        paid.slayer_coins_spent_rerolls,
        paid.tasks_skipped * paid.effective_reroll_cost
    );
    assert_eq!(paid.per_enemy[ATTACKER].kills, 1);
    paid.slayer_task_update.unwrap().apply(&mut profile);
    assert!(!profile.slayer_preferences.masters[MASTER].pending_assignment);
    assert_eq!(run(&profile).slayer_coins_spent_rerolls, 0);
}

#[test]
fn fixed_enemy_fights_advance_only_matching_opted_in_slayer_assignments() {
    use mi2_sim::combat::{
        CombatSimConfig, CombatStopCondition, SlayerStopCondition,
        simulate_combat_trial_with_config, simulate_slayer_master_trial_with_config,
    };
    use rand_core::SeedableRng;
    use rand_xoshiro::Xoshiro256PlusPlus;
    let (catalog, mut profile) = synthetic_slayer_fixture(1000);
    let prefs = profile.slayer_preferences.masters.get_mut(MASTER).unwrap();
    prefs.current_task_enemy = Some(ATTACKER.into());
    prefs.current_task_length = 42;
    prefs.current_task_progress = 40;
    prefs.blocked_enemies.insert(ATTACKER.into());
    prefs.skipped_enemies.clear();
    prefs.extended_enemies.clear();
    let run = |p: &PlayerProfile, enemy: &str, kills, fresh| {
        simulate_combat_trial_with_config(
            &catalog,
            p,
            &p.loadout_for_skill("MelvorBase:Combat"),
            &CombatTarget::EnemyInArea {
                enemy_id: enemy.into(),
                area_id: AREA.into(),
            },
            CombatStopCondition::Kills(kills),
            None,
            &CombatSimConfig {
                fresh_slayer_tasks: fresh,
                ..Default::default()
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(99),
        )
    };
    const SKILL: &str = "MelvorBase:Slayer";
    assert!(
        run(&profile, ATTACKER, 1, false)
            .slayer_task_update
            .is_none()
    );
    profile
        .slayer_preferences
        .masters
        .get_mut(MASTER)
        .unwrap()
        .resume_current_task = true;
    for trial in [
        run(&profile, SKIPPED, 1, false),
        run(&profile, ATTACKER, 1, true),
    ] {
        assert!(trial.slayer_task_update.is_none());
        assert_eq!(trial.xp_gained.get(SKILL).copied().unwrap_or_default(), 0.);
    }
    let explicit = simulate_slayer_master_trial_with_config(
        &catalog,
        &profile,
        MASTER,
        SlayerStopCondition::Tasks(1),
        None,
        &CombatSimConfig::default(),
        &mut Xoshiro256PlusPlus::seed_from_u64(99),
    );
    let first = run(&profile, ATTACKER, 1, false);
    let step = first.slayer_task_update.unwrap();
    assert_eq!(step.progress, 41);
    step.apply(&mut profile);
    let rest = run(&profile, ATTACKER, 2, false);
    assert_eq!(rest.kills, 2);
    assert_eq!(rest.dungeon_clears, 0);
    assert_eq!(rest.slayer_per_enemy[ATTACKER].tasks_completed, 1);
    assert_eq!(
        first.xp_gained[SKILL] + rest.xp_gained[SKILL],
        explicit.slayer_xp_gained
    );
    assert_eq!(
        first.currency_looted[SC] + rest.currency_looted[SC],
        explicit.slayer_coins_gross
    );
    // The completed assignment rolls its successor even with Auto-Slayer
    // off. The user stays on the chosen enemy and earns no third reward.
    let next = rest.slayer_task_update.unwrap();
    assert_eq!(next.enemy_id.as_deref(), Some(SKIPPED));
    assert_eq!(next.progress, 0);
    assert!(next.length > 0);
}

#[test]
fn earlier_food_drops_reduce_the_bank_order_and_the_surplus_together() {
    let (catalog, profile) = synthetic_slayer_fixture(10);
    let mut with_food = catalog.clone();
    for id in [ATTACKER, SKIPPED] {
        with_food
            .enemies
            .get_mut(id)
            .unwrap()
            .drops
            .fixed_items
            .push(ItemRange {
                item_id: FOOD.into(),
                min_quantity: 10,
                max_quantity: 10,
            });
    }
    for target in [
        CombatTarget::Enemy(ATTACKER.into()),
        CombatTarget::SlayerMaster(MASTER.into()),
    ] {
        let block = |c: &GameCatalog| {
            let req = CombatBlockRequest {
                target: target.clone(),
                duration_hours: Some(0.25),
                trials: 32,
                include_owned_alternatives: false,
                ..Default::default()
            };
            plan_combat_block(c, &profile, &req, &SimJobToken::new())
                .unwrap()
                .candidates
                .remove(0)
        };
        let plain = block(&catalog);
        let drops = block(&with_food);
        assert!(drops.feasible, "{target:?} {:?}", drops.actionable_reasons);
        assert!(plain.recommended_stock.items[FOOD] > 10);
        assert!(
            drops
                .recommended_stock
                .items
                .get(FOOD)
                .copied()
                .unwrap_or(0)
                <= 10
        );
        let input = |c: &mi2_sim::planner::combat::CombatBlockCandidate| {
            c.validation
                .average_items_consumed
                .get(FOOD)
                .copied()
                .unwrap_or(0.)
        };
        assert_eq!(
            drops.validation.average_kills,
            plain.validation.average_kills
        );
        let total = drops.validation.average_kills * 10.;
        let available = drops.validation.average_items_looted[FOOD];
        assert!(available < total);
        assert!((available - input(&drops) - (total - input(&plain))).abs() < 1e-8);
    }
}

#[test]
fn slayer_master_plan_route_succeeds_when_intra_block_coins_fund_fees() {
    let (catalog, profile) = synthetic_slayer_fixture(500);
    let target = CombatTarget::SlayerMaster(MASTER.into());

    let block_req = CombatBlockRequest {
        target: target.clone(),
        duration_hours: Some(0.25),
        trials: 32,
        include_owned_alternatives: false,
        ..Default::default()
    };
    let block = plan_combat_block(&catalog, &profile, &block_req, &SimJobToken::new()).unwrap();
    let cand = block.candidates.first().expect("slayer block candidate");
    assert!(
        cand.feasible,
        "block should be feasible: {:?}",
        cand.actionable_reasons
    );
    assert_eq!(cand.validation.coverage, 1.0);
    let avg_gained = cand
        .validation
        .average_currency_looted
        .get(SC)
        .copied()
        .unwrap_or(0.0);
    let avg_spent = cand
        .validation
        .average_currency_consumed
        .get(SC)
        .copied()
        .unwrap_or(0.0);
    assert!(
        avg_gained > avg_spent && avg_spent > 0.0,
        "expected positive intra-block slayer coin inflows ({avg_gained}) and fees ({avg_spent})"
    );

    let runner = SimRunner::new(Arc::new(catalog), PlayerProfile::default());
    let req = PlannerRequest {
        profile,
        goal: Goal::Combat {
            target,
            duration_hours: Some(0.25),
            loadout_override: None,
            fighting_slayer_task: false,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: Default::default(),
        deep: false,
    };
    let report = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
    let route_cand = report.combat.first().expect("route combat candidate");
    assert!(route_cand.feasible, "{:?}", route_cand.actionable_reasons);
    assert_eq!(route_cand.validation.coverage, 1.0);
    let route_avg_gained = route_cand
        .validation
        .average_currency_looted
        .get(SC)
        .copied()
        .unwrap_or(0.0);
    let route_avg_spent = route_cand
        .validation
        .average_currency_consumed
        .get(SC)
        .copied()
        .unwrap_or(0.0);
    let route = report
        .fastest
        .unwrap_or_else(|| panic!("plan_route failed: rejected={:?}", report.rejected));
    assert_eq!(route.completed, route.trials);
    let [step] = route.steps.as_slice() else {
        panic!("expected single combat block step, got {:?}", route.steps);
    };
    assert!(step.step.complete);
    let food_spent = step.step.inputs.get(FOOD).copied().unwrap_or(0);
    assert!(
        food_spent > 0,
        "expected real food consumption during block"
    );
    let gained = step.step.currencies_gained.get(SC).copied().unwrap_or(0);
    let spent = step.step.currencies_spent.get(SC).copied().unwrap_or(0);
    assert!(
        gained > spent && spent > 0,
        "expected gross receipts ({gained}) and fees ({spent}) preserved on combat step"
    );
    assert_eq!(gained, (route_avg_gained + 1e-9).floor() as u64);
    assert_eq!(spent, (route_avg_spent - 1e-9).ceil() as u64);
}

#[test]
fn slayer_master_mastery_plan_route_funds_fees_intra_block_and_preserves_gross_receipts() {
    let (mut catalog, profile) = synthetic_slayer_fixture(500);
    const SKILL: &str = "MelvorBase:Slayer";
    const TASK_ID: &str = "test:CompleteSlayerTasks";
    const RANK_ID: &str = "test:SlayerNovice";

    catalog.mastery_guild_tasks.insert(
        TASK_ID.into(),
        MasteryGuildTask {
            id: TASK_ID.into(),
            skill_id: Some(SKILL.into()),
            category: "Novice".into(),
            custom_description: Some("Complete 6 Synthetic Master tasks".into()),
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:SlayerMasterStatistic",
                "Data": {
                    "Master": MASTER,
                    "Statistic": "MelvorBase:SlayerMasterTasksCompleted",
                    "Value": 6
                }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    catalog.mastery_guild_ranks.insert(
        RANK_ID.into(),
        MasteryGuildRank {
            id: RANK_ID.into(),
            skill_id: Some(SKILL.into()),
            display_name: "Novice".into(),
            point_percent_required: 1.0,
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let runner = SimRunner::new(Arc::new(catalog), PlayerProfile::default());
    let req = PlannerRequest {
        profile,
        goal: Goal::Mastery {
            skill_id: SKILL.into(),
            rank_id: Some(RANK_ID.into()),
            min_thieving_success_chance: None,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: Default::default(),
        deep: false,
    };
    let report = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
    let route = report
        .fastest
        .unwrap_or_else(|| panic!("mastery plan_route failed: rejected={:?}", report.rejected));
    assert_eq!(route.completed, route.trials);
    let combat_step = route
        .steps
        .iter()
        .find(|s| s.step.activity_id == MASTER)
        .unwrap_or_else(|| panic!("missing slayer combat step: {:?}", route.steps));
    let gained = combat_step
        .step
        .currencies_gained
        .get(SC)
        .copied()
        .unwrap_or(0);
    let spent = combat_step
        .step
        .currencies_spent
        .get(SC)
        .copied()
        .unwrap_or(0);
    assert!(
        gained > spent && spent > 0,
        "expected mastery slayer replay to preserve gross coins ({gained}) and fees ({spent})"
    );
}

#[test]
fn slayer_master_plan_route_negative_controls_block_future_borrowing_and_item_netting() {
    // 1. No borrowing from the future: an upfront SlayerCoins shop gate on the Slayer Master
    //    cannot be paid using coins that would only be earned during the Slayer block itself.
    let (mut gated_catalog, profile) = synthetic_slayer_fixture(500);
    const PASS: &str = "test:SlayerPass";
    gated_catalog.shop_purchases.insert(
        PASS.into(),
        ShopPurchase {
            id: PASS.into(),
            display_name: "Slayer Pass".into(),
            icon: String::new(),
            subcategory: String::new(),
            description: None,
            allow_bulk_purchase: false,
            default_buy_limit: 1,
            requirements: vec![],
            display_requirements: vec![],
            costs: mi2_data::CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: SC.into(),
                    quantity: 5,
                }],
            },
            provides: Default::default(),
        },
    );
    gated_catalog
        .slayer_masters
        .get_mut(MASTER)
        .unwrap()
        .unlock_requirements
        .push(Requirement {
            kind: RequirementKind::ShopPurchase {
                purchase_id: PASS.into(),
                amount: 1,
            },
            is_or: false,
        });
    gated_catalog.acquisition_index = AcquisitionIndex::build(&gated_catalog);

    let gated_runner = SimRunner::new(Arc::new(gated_catalog), PlayerProfile::default());
    let gated_req = PlannerRequest {
        profile: profile.clone(),
        goal: Goal::Combat {
            target: CombatTarget::SlayerMaster(MASTER.into()),
            duration_hours: Some(0.25),
            loadout_override: None,
            fighting_slayer_task: false,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: Default::default(),
        deep: false,
    };
    let gated_report = plan_route(&gated_runner, &gated_req, &SimJobToken::new()).unwrap();
    assert!(
        gated_report.fastest.is_none(),
        "upfront SlayerCoins gate must not borrow from future combat inflows: {:?}",
        gated_report.fastest
    );

    // 2. No item netting: starting with 0 Food (with no food source) must still fail even
    //    when enemies drop Food only as combat loot (and need food to survive).
    let (mut food_drop_catalog, hungry_profile) = synthetic_slayer_fixture(0);
    // Keep enemy food drops off the acquisition index so the test isolates intra-block
    // combat settlement rather than pre-farming food from a separate kill step.
    for id in [ATTACKER, SKIPPED] {
        food_drop_catalog
            .enemies
            .get_mut(id)
            .unwrap()
            .drops
            .fixed_items
            .push(ItemRange {
                item_id: FOOD.into(),
                min_quantity: 10,
                max_quantity: 10,
            });
    }
    let food_runner = SimRunner::new(Arc::new(food_drop_catalog), PlayerProfile::default());
    let food_req = PlannerRequest {
        profile: hungry_profile,
        goal: Goal::Combat {
            target: CombatTarget::SlayerMaster(MASTER.into()),
            duration_hours: Some(0.25),
            loadout_override: None,
            fighting_slayer_task: false,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: Default::default(),
        deep: false,
    };
    let food_report = plan_route(&food_runner, &food_req, &SimJobToken::new()).unwrap();
    assert!(
        food_report.fastest.is_none(),
        "combat food shortage must not be netted against enemy food drops: {:?}",
        food_report.fastest
    );

    // 3. Unprepared Prayer Points cannot be funded by SlayerCoins earned in the block.
    const PRAYER_POINTS: &str = "MelvorBase:PrayerPoints";
    const PRAYER_SLOT: &str = "MelvorBase:CombatSlot1";
    const PRAYER_KIND: &str = "MelvorBase:CombatPrayer";
    const TEST_PRAYER: &str = "test:TestPrayer";
    let (mut prayer_catalog, mut prayer_profile) = synthetic_slayer_fixture(500);
    prayer_catalog.prayer_slots.insert(
        PRAYER_SLOT.into(),
        mi2_data::PrayerSlot {
            id: PRAYER_SLOT.into(),
            fits_type: PRAYER_KIND.into(),
            unlock_requirements: vec![],
        },
    );
    prayer_catalog.prayers.insert(
        TEST_PRAYER.into(),
        mi2_data::Prayer {
            id: TEST_PRAYER.into(),
            display_name: "Test Prayer".into(),
            icon: String::new(),
            fits_in_slot: PRAYER_KIND.into(),
            cost: CurrencyQty {
                currency_id: PRAYER_POINTS.into(),
                quantity: 5,
            },
            consumes_on: None,
            unlock_requirements: vec![],
            bonuses: None,
        },
    );
    prayer_catalog.acquisition_index = AcquisitionIndex::build(&prayer_catalog);
    prayer_profile.owned_pool.set_currency(PRAYER_POINTS, 0);
    prayer_profile
        .skill_loadouts
        .get_mut("MelvorBase:Combat")
        .unwrap()
        .prayers
        .insert(PRAYER_SLOT.into(), TEST_PRAYER.into());
    let prayer_runner = SimRunner::new(Arc::new(prayer_catalog), PlayerProfile::default());
    let prayer_req = PlannerRequest {
        profile: prayer_profile,
        goal: Goal::Combat {
            target: CombatTarget::SlayerMaster(MASTER.into()),
            duration_hours: Some(0.25),
            loadout_override: None,
            fighting_slayer_task: false,
        },
        max_upgrades: 0,
        setup_hours: 0.0,
        excluded_skills: Default::default(),
        deep: false,
    };
    let prayer_report = plan_route(&prayer_runner, &prayer_req, &SimJobToken::new()).unwrap();
    assert!(
        prayer_report.fastest.is_none(),
        "unprepared PrayerPoints must block the Slayer route: {:?}",
        prayer_report.fastest
    );

    // 4. No generic netting in Ledger::apply_timed for ordinary production or unverified steps.
    let (catalog, zero_coin_profile) = synthetic_slayer_fixture(500);
    let mut ledger = Ledger::new(zero_coin_profile, Default::default());
    let step = TimedStep {
        activity_id: MASTER.into(),
        skill_id: "MelvorBase:Combat".into(),
        label: "Unverified combat".into(),
        active_hours: 0.25,
        currencies_spent: BTreeMap::from([(SC.into(), 58)]),
        currencies_gained: BTreeMap::from([(SC.into(), 557)]),
        complete: true,
        ..Default::default()
    };
    assert!(!ledger.apply_timed(&catalog, step).unwrap());
    assert_eq!(ledger.profile.owned_pool.currency(SC), 0);
    assert!(ledger.steps.is_empty());
}

#[test]
fn food_purchase_changes_the_starting_wallet_for_slayer_task_selection() {
    let run = |buy: bool| {
        let (mut catalog, mut profile) = synthetic_slayer_fixture(if buy { 0 } else { 500 });
        if buy {
            profile.owned_pool.set_currency(SC, 5);
            let mut pack = ShopPurchase {
                id: "test:Rations".into(),
                display_name: "Rations".into(),
                icon: String::new(),
                subcategory: String::new(),
                description: None,
                allow_bulk_purchase: true,
                default_buy_limit: 0,
                requirements: vec![],
                display_requirements: vec![],
                costs: mi2_data::CostBundle {
                    items: vec![],
                    currencies: vec![CurrencyQty {
                        currency_id: SC.into(),
                        quantity: 5,
                    }],
                },
                provides: Default::default(),
            };
            pack.provides.items.push(mi2_data::ItemQty {
                item_id: FOOD.into(),
                quantity: 500,
            });
            catalog.shop_purchases.insert(pack.id.clone(), pack);
            catalog.acquisition_index = AcquisitionIndex::build(&catalog);
        }
        let runner = SimRunner::new(Arc::new(catalog), PlayerProfile::default());
        let req = PlannerRequest {
            profile,
            goal: Goal::Combat {
                target: CombatTarget::SlayerMaster(MASTER.into()),
                duration_hours: Some(0.25),
                loadout_override: None,
                fighting_slayer_task: false,
            },
            max_upgrades: 0,
            setup_hours: 0.,
            excluded_skills: Default::default(),
            deep: false,
        };
        plan_route(&runner, &req, &SimJobToken::new()).unwrap()
    };
    let stocked = run(false);
    let bought = run(true);
    let paid = bought
        .fastest
        .as_ref()
        .unwrap_or_else(|| panic!("{:?}", bought.rejected));
    assert!(
        paid.steps
            .iter()
            .any(|s| s.step.outputs.get(FOOD) == Some(&500)
                && s.step.currencies_spent.get(SC) == Some(&5))
    );
    let expected = &stocked.combat[0];
    let actual = &bought.combat[0];
    assert_eq!(
        actual.validation.average_currency_consumed,
        expected.validation.average_currency_consumed
    );
    assert_eq!(actual.validation, expected.validation);
    assert_eq!(actual.recommended_stock, expected.recommended_stock);
    assert_eq!(
        actual.additional_stock.items[FOOD],
        actual.recommended_stock.items[FOOD]
    );
    assert_eq!(
        paid.steps.last().unwrap().step.currencies_spent,
        stocked
            .fastest
            .unwrap()
            .steps
            .last()
            .unwrap()
            .step
            .currencies_spent
    );
}

#[test]
fn mastery_rush_slayer_master_uses_fee_deficits_instead_of_gross_fees() {
    use mi2_sim::mastery::{MasteryRushRequest, plan_mastery_rush};
    const SKILL: &str = "MelvorBase:Slayer";
    const TASK_ID: &str = "test:CompleteSlayerTasksRush";
    const RANK_ID: &str = "test:SlayerNoviceRush";

    let build = |reroll_cost: i64, starting_sc: i64| {
        let (mut catalog, mut profile) = synthetic_slayer_fixture(500);
        profile.owned_pool.set_currency(SC, starting_sc);
        if let Some(m) = catalog.slayer_masters.get_mut(MASTER) {
            m.reroll_cost.quantity = reroll_cost;
        }
        catalog.mastery_guild_tasks.insert(
            TASK_ID.into(),
            MasteryGuildTask {
                id: TASK_ID.into(),
                skill_id: Some(SKILL.into()),
                category: "Novice".into(),
                custom_description: Some("Complete 6 Synthetic Master tasks".into()),
                goal: None,
                condition_goal: Some(json!({
                    "Type": "MelvorBase:SlayerMasterStatistic",
                    "Data": {
                        "Master": MASTER,
                        "Statistic": "MelvorBase:SlayerMasterTasksCompleted",
                        "Value": 6
                    }
                })),
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        catalog.mastery_guild_ranks.insert(
            RANK_ID.into(),
            MasteryGuildRank {
                id: RANK_ID.into(),
                skill_id: Some(SKILL.into()),
                display_name: "Novice".into(),
                point_percent_required: 1.0,
            },
        );
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);
        let req = MasteryRushRequest {
            profile,
            skill_id: SKILL.into(),
            target_rank_id: Some(RANK_ID.into()),
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        };
        plan_mastery_rush(&catalog, &req, None, &SimJobToken::new()).unwrap()
    };

    // Self-funding (reroll_cost = 5 SC << gross SC earned, with 500 SC in bank so rerolls/extends
    // execute immediately): must require ZERO upfront SC.
    let self_funded = build(5, 500);
    let self_task = self_funded
        .all_tasks
        .iter()
        .find(|t| t.task_id == TASK_ID)
        .expect("task present");
    let self_has_sc_input = self_task.bank_inputs.iter().any(|i| i.item_id == SC)
        || self_task.prep_steps.iter().any(|s| s.item_id == SC);
    assert!(
        !self_has_sc_input,
        "self-funding Slayer Master must not demand upfront Slayer Coins: inputs={:?} prep={:?}",
        self_task.bank_inputs, self_task.prep_steps
    );

    // Deficit control (reroll_cost = 500_000 SC >> gross SC earned, funded from bank so the
    // reroll/extension actually executes in run_slayer_with_debits): must still surface SC deficit.
    let deficit = build(500_000, 500_000);
    let def_task = deficit
        .all_tasks
        .iter()
        .find(|t| t.task_id == TASK_ID)
        .expect("task present");
    let def_has_sc_input = def_task.bank_inputs.iter().any(|i| i.item_id == SC)
        || def_task.prep_steps.iter().any(|s| s.item_id == SC);
    assert!(
        def_has_sc_input,
        "deficit Slayer Master must still surface net Slayer Coin requirement: inputs={:?} prep={:?}",
        def_task.bank_inputs, def_task.prep_steps
    );
}
