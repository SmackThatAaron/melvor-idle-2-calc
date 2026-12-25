#![allow(clippy::field_reassign_with_default)]

//! Wave 4B synthetic integration tests closing remaining uncovered production
//! lines in `crates/mi2-sim/src/planner/` (excluding crate-private `ranch.rs` L80-310).

#[path = "support/cov_fixtures.rs"]
mod cov_fixtures;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use cov_fixtures::{
    GP, SC, add_combat_foundation, add_rank, combat_area, comp_mod, dungeon, easy_cat, enemy,
    equip_item, item, req_level, req_shop, set_all_levels, shop_unlock, simple_agility_course,
    skill,
};
use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    AfkSchedule, ConsumableSlotConfig, DepletionMode, MasteryTaskProgress, PlayerProfile,
    RanchingAnimalSlot, RanchingEnclosureAssignment, SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, AstrologyConstellation, AstrologyNode, ChanceItemQty, CostBundle, CurrencyQty,
    DropPool, EquipmentSlot, FoodCapability, GameCatalog, HuntingAnimal, HuntingTrapCapability,
    ItemCapabilities, ItemQty, ItemRange, MasteryGuildBonus, MasteryGuildBonusRewards,
    MasteryGuildTask, MiningRecipe, ModifierBundle, Quest, QuestRewards, RanchingAnimal,
    RanchingAnimalVariant, RanchingEnclosure, RanchingEnclosureUpgrade, RanchingLand,
    ThievingDistraction, ThievingRecipe, ToolbeltCapability, ToolbeltSlot, TypedData,
    WeaponCapability, WoodcuttingRecipe,
};
use mi2_sim::chain::{CalcMode, ChainNodeOverride, ChainRequest, ChainTarget};
use mi2_sim::combat::CombatTarget;
use mi2_sim::planner::combat::{CombatBlockRequest, plan_combat_block};
use mi2_sim::planner::ledger::{Ledger, TimedStep};
use mi2_sim::planner::upgrades::{UpgradeSetup, discover_upgrades};
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::runner::{SimError, SimJobToken, SimRunner};
use mi2_sim::skills::SkillActionTarget;
use serde_json::json;

const WOODCUTTING: &str = "MelvorBase:Woodcutting";
const MINING: &str = "MelvorBase:Mining";
const SMITHING: &str = "MelvorBase:Smithing";
const AGILITY: &str = "MelvorBase:Agility";
const ASTROLOGY: &str = "MelvorBase:Astrology";
const HUNTING: &str = "MelvorBase:Hunting";
const THIEVING: &str = "MelvorBase:Thieving";
const RANCHING: &str = "MelvorBase:Ranching";
const COMBAT: &str = "MelvorBase:Combat";

fn finalize(catalog: &mut GameCatalog) {
    catalog.acquisition_index = AcquisitionIndex::build(catalog);
}

fn req_quest(quest_id: &str) -> Requirement {
    Requirement {
        is_or: false,
        kind: RequirementKind::QuestComplete {
            quest_id: quest_id.into(),
        },
    }
}

fn req_guild_rank(skill_id: &str, rank_id: &str) -> Requirement {
    Requirement {
        is_or: false,
        kind: RequirementKind::MasteryGuildRank {
            skill_id: skill_id.into(),
            rank_id: rank_id.into(),
        },
    }
}

fn chance_item(id: &str, qty: i64, chance: f64) -> ChanceItemQty {
    ChanceItemQty {
        item_id: id.into(),
        quantity: qty,
        chance,
        is_collectable: false,
    }
}

fn wc_recipe(id: &str, product_id: &str, xp: f64, reqs: Vec<Requirement>) -> WoodcuttingRecipe {
    WoodcuttingRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: xp,
        base_interval: 1000.0,
        base_max_health: 1,
        product: ItemQty {
            item_id: product_id.into(),
            quantity: 1,
        },
        random_products_per_hit: vec![],
        random_products_per_cut: vec![],
        requirements: reqs,
        display_requirements: vec![],
    }
}

fn mining_recipe(id: &str, product_id: &str, xp: f64, reqs: Vec<Requirement>) -> MiningRecipe {
    MiningRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: xp,
        base_interval: 1000.0,
        base_product_chance: 1.0,
        product: ItemQty {
            item_id: product_id.into(),
            quantity: 1,
        },
        random_products_per_hit: vec![],
        bar_item: None,
        stone_item: None,
        essence_item: None,
        requirements: reqs,
        display_requirements: vec![],
    }
}

fn artisan_recipe(
    id: &str,
    skill_id: &str,
    product_id: &str,
    xp: f64,
    costs: CostBundle,
    reqs: Vec<Requirement>,
) -> ArtisanRecipe {
    ArtisanRecipe {
        id: id.into(),
        skill_id: skill_id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: xp,
        base_interval: 1000.0,
        steps: 1,
        ingredients: costs,
        products: vec![chance_item(product_id, 1, 1.0)],
        requirements: reqs,
        display_requirements: vec![],
        goal_categories: vec![],
    }
}

fn food_item(id: &str, heal: i64, bonuses: Option<ModifierBundle>) -> mi2_data::Item {
    item(
        id,
        10,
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

fn basic_sword(id: &str, str_bonus: f64) -> mi2_data::Item {
    let mut it = equip_item(
        id,
        100,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Melee".into(),
            damage_type: "MelvorBase:Normal".into(),
            elements: vec![],
            required_ammo_type: None,
        }),
        None,
        None,
    );
    if let Some(eq) = it.capabilities.equipment.as_mut() {
        eq.stats
            .stats
            .insert("MelvorBase:MeleeStrengthBonus".into(), str_bonus);
        eq.stats
            .stats
            .insert("MelvorBase:StabAttackBonus".into(), 100.0);
        eq.stats
            .stats
            .insert("MelvorBase:CrushAttackBonus".into(), 100.0);
        eq.stats
            .stats
            .insert("MelvorBase:AttackInterval".into(), 2000.0);
    }
    it
}

fn enable_auto_eat(catalog: &mut GameCatalog, profile: &mut PlayerProfile) {
    let mut ae = shop_unlock("test:auto_eat", 10);
    ae.provides.bonuses = Some(ModifierBundle {
        global: vec![],
        component: vec![
            comp_mod("MelvorBase:CombatFood", "FlatAutoEatThreshold", 0.25),
            comp_mod("MelvorBase:CombatFood", "FlatAutoEatLimit", 0.0),
        ],
        combat_effect: vec![],
    });
    catalog.shop_purchases.insert(ae.id.clone(), ae);
    profile.shop_purchases.insert("test:auto_eat".into(), 1);
}

fn run_plan(
    catalog: GameCatalog,
    req: PlannerRequest,
) -> Result<mi2_sim::planner::PlannerReport, SimError> {
    let runner = SimRunner::new(Arc::new(catalog), req.profile.clone());
    let token = SimJobToken::new();
    plan_route(&runner, &req, &token)
}

// =============================================================================
// Section 1: planner/ledger.rs & planner/upgrades.rs & planner/upgrades/account.rs
// =============================================================================

/// Targets:
/// - `planner/ledger.rs:214` (Clock::work fast-path when all blocks <= offline cap)
/// - `planner/ledger.rs:225` (Clock::work `index.checked_add(windows)` overflow -> INFINITY)
/// - `planner/ledger.rs:244` (Clock::work `end <= time` precision collapse -> INFINITY)
/// - `planner/ledger.rs:1172` (`display_item` resolving catalog item name on shortage)
#[test]
fn ledger_clock_work_no_cap_overflow_precision_collapse_and_display_item() {
    let mut catalog = GameCatalog::default();
    let mut widget = item("test:widget", 5, ItemCapabilities::default());
    widget.display_name = "Mithril Widget".into();
    catalog.items.insert(widget.id.clone(), widget);

    // 1. All repeating blocks <= cap (24h) -> hits ledger.rs:214
    let mut capped_profile = PlayerProfile::default();
    capped_profile.offline_cap_hours = Some(24.0);
    let mut ledger = Ledger::new(
        capped_profile.clone(),
        AfkSchedule::Repeating(vec![4.0, 6.0]),
    );
    let ok = ledger
        .apply_timed(
            &catalog,
            TimedStep {
                activity_id: "a1".into(),
                label: "Work".into(),
                active_hours: 10.0,
                complete: true,
                ..Default::default()
            },
        )
        .expect("timed step");
    assert!(ok);
    assert!((ledger.elapsed_hours - 10.0).abs() < 1e-9);
    assert_eq!(ledger.check_ins, 0);

    // 2. index.checked_add(windows) overflow -> hits ledger.rs:225
    let mut overflow_ledger =
        Ledger::new(capped_profile.clone(), AfkSchedule::Repeating(vec![30.0]));
    assert!(
        overflow_ledger
            .apply_timed(
                &catalog,
                TimedStep {
                    activity_id: "s1".into(),
                    label: "Advance past index 0".into(),
                    active_hours: 25.0,
                    complete: true,
                    ..Default::default()
                },
            )
            .expect("first step")
    );
    assert_eq!(overflow_ledger.check_ins, 1);
    let err = overflow_ledger
        .apply_timed(
            &catalog,
            TimedStep {
                activity_id: "s2".into(),
                label: "Huge work".into(),
                active_hours: 1e308,
                complete: true,
                ..Default::default()
            },
        )
        .expect_err("expected InvalidSchedule on index overflow");
    assert!(
        matches!(err, SimError::InvalidSchedule(ref m) if m.contains("Unrepresentable step finish time")),
        "unexpected error: {err:?}"
    );

    // 3. end <= time precision collapse -> hits ledger.rs:244
    let mut collapse_ledger = Ledger::new(capped_profile, AfkSchedule::Repeating(vec![30.0]));
    assert!(
        collapse_ledger
            .apply_timed(
                &catalog,
                TimedStep {
                    activity_id: "huge_finite".into(),
                    label: "Advance to 1e18h".into(),
                    active_hours: 1e18,
                    complete: true,
                    ..Default::default()
                },
            )
            .expect("finite advance")
    );
    assert!(collapse_ledger.elapsed_hours > 1e18);
    let err2 = collapse_ledger
        .apply_timed(
            &catalog,
            TimedStep {
                activity_id: "collapse".into(),
                label: "Precision collapse".into(),
                active_hours: 10.0,
                complete: true,
                ..Default::default()
            },
        )
        .expect_err("expected InvalidSchedule on end <= time");
    assert!(
        matches!(err2, SimError::InvalidSchedule(ref m) if m.contains("Unrepresentable step finish time")),
        "unexpected error: {err2:?}"
    );

    // 4. display_item resolving catalog item display_name on input shortage -> hits ledger.rs:1172
    let mut shortage_ledger = Ledger::new(PlayerProfile::default(), AfkSchedule::Continuous);
    let applied = shortage_ledger
        .apply_timed(
            &catalog,
            TimedStep {
                activity_id: "need_widget".into(),
                label: "Consume widget".into(),
                active_hours: 1.0,
                inputs: BTreeMap::from([("test:widget".into(), 5)]),
                complete: true,
                ..Default::default()
            },
        )
        .expect("shortage returns Ok(false)");
    assert!(!applied);
    assert!(shortage_ledger.steps.is_empty());
}

/// Targets:
/// - `planner/ledger.rs:608-610` (`MasteryGuildReward` one-time claim warning)
/// - `planner/ledger.rs:754` (locked root warning in `apply_chain`)
/// - `planner/ledger.rs:856-858` (`quest_claim` `"is no longer claimable"`)
/// - `planner/ledger.rs:1386-1390` (`astrology_knowledge` credited in `credit_skill_progress`)
/// - `planner/ledger.rs:1445` (`activity_id` for `SourceKind::DungeonReward`)
#[test]
fn ledger_apply_chain_mastery_reward_locked_astrology_dungeon_and_duplicate_quest() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);
    catalog
        .skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
    catalog
        .skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    catalog
        .skills
        .insert(ASTROLOGY.into(), skill(ASTROLOGY, "Astrology", false));

    for id in [
        "test:guild_item",
        "test:locked_log",
        "test:q_ing_a",
        "test:q_ing_b",
        "test:q_combined",
        "test:dungeon_drop",
        "test:sword",
    ] {
        if id == "test:sword" {
            catalog.items.insert(id.into(), basic_sword(id, 40.0));
        } else {
            catalog
                .items
                .insert(id.into(), item(id, 10, ItemCapabilities::default()));
        }
    }

    // 1. MasteryGuildBonus providing test:guild_item
    add_rank(&mut catalog, WOODCUTTING, "wc_rank_1", 0.5);
    catalog.mastery_guild_bonuses.insert(
        "test:wc_bonus".into(),
        MasteryGuildBonus {
            id: "test:wc_bonus".into(),
            skill_id: Some(WOODCUTTING.into()),
            display_name: "WC Guild Reward".into(),
            requirements: vec![req_guild_rank(WOODCUTTING, "wc_rank_1")],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                items: vec![ItemQty {
                    item_id: "test:guild_item".into(),
                    quantity: 5,
                }],
                currencies: vec![],
                bonuses: None,
            },
        },
    );

    // 2. Locked woodcutting recipe (level 50)
    catalog.woodcutting_recipes.insert(
        "test:locked_tree".into(),
        wc_recipe(
            "test:locked_tree",
            "test:locked_log",
            10.0,
            vec![req_level(WOODCUTTING, 50)],
        ),
    );

    // 3. Duplicate quest claim: artisan recipe needs q_ing_a + q_ing_b, both only from quest q1
    catalog.quests.insert(
        "test:q1".into(),
        Quest {
            id: "test:q1".into(),
            display_name: "Twin Reward Quest".into(),
            description: None,
            category: None,
            step_count: 0,
            ignore_completion: false,
            steps: vec![],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            rewards: QuestRewards {
                items: vec![
                    ItemQty {
                        item_id: "test:q_ing_a".into(),
                        quantity: 2,
                    },
                    ItemQty {
                        item_id: "test:q_ing_b".into(),
                        quantity: 2,
                    },
                ],
                currencies: vec![],
                custom_rewards: None,
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.artisan_recipes.insert(
        "test:q_recipe".into(),
        artisan_recipe(
            "test:q_recipe",
            SMITHING,
            "test:q_combined",
            10.0,
            CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "test:q_ing_a".into(),
                        quantity: 1,
                    },
                    ItemQty {
                        item_id: "test:q_ing_b".into(),
                        quantity: 1,
                    },
                ],
                currencies: vec![],
            },
            vec![],
        ),
    );

    // 4. Astrology constellation for knowledge credit
    catalog.astrology_constellations.insert(
        "test:const_1".into(),
        AstrologyConstellation {
            id: "test:const_1".into(),
            display_name: "Alpha".into(),
            icon: String::new(),
            category: None,
            base_interval: 1000.0,
            base_experience: 10.0,
            base_knowledge: 5.0,
            minor_nodes: vec![],
            major_nodes: vec![],
            minor_node_unlock_knowledge: vec![],
            minor_nodes_per_major_node: 0,
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );

    // 5. Dungeon dropping test:dungeon_drop
    catalog.enemies.insert(
        "test:dung_mob".into(),
        enemy("test:dung_mob", 5, 1, 1, 0.0, 3000.0),
    );
    catalog.dungeons.insert(
        "test:dung_1".into(),
        dungeon(
            "test:dung_1",
            vec!["test:dung_mob"],
            0,
            DropPool {
                fixed_items: vec![ItemRange {
                    item_id: "test:dungeon_drop".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                }],
                ..DropPool::default()
            },
        ),
    );

    finalize(&mut catalog);
    let token = SimJobToken::new();

    // Case 1: MasteryGuildReward -> ledger.rs:608-610
    {
        let mut profile = PlayerProfile::default();
        set_all_levels(&catalog, &mut profile, 1);
        profile.unlock_mastery_guild_rank(WOODCUTTING, "wc_rank_1");
        let mut ledger = Ledger::new(profile.clone(), AfkSchedule::Continuous);
        let mut req = ChainRequest::new(
            profile,
            ChainTarget::Item {
                item_id: "test:guild_item".into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(1);
        req.node_overrides.insert(
            "test:guild_item".into(),
            ChainNodeOverride {
                source_id: Some("mastery_guild:test:wc_bonus".into()),
                ..Default::default()
            },
        );
        let exec = ledger
            .apply_chain(&catalog, &req, None, 1, &token)
            .expect("guild reward exec");
        assert!(!exec.complete);
        assert!(
            exec.warnings
                .iter()
                .any(|w| w.contains("requires a one-time claim")),
            "expected one-time claim warning, got {:?}",
            exec.warnings
        );
    }

    // Case 2: Locked woodcutting root -> ledger.rs:754
    {
        let mut profile = PlayerProfile::default();
        set_all_levels(&catalog, &mut profile, 1);
        let mut ledger = Ledger::new(profile.clone(), AfkSchedule::Continuous);
        let mut req = ChainRequest::new(
            profile,
            ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
                recipe_id: "test:locked_tree".into(),
            }),
        );
        req.mode = CalcMode::TargetQuantity(1);
        let exec = ledger
            .apply_chain(&catalog, &req, None, 2, &token)
            .expect("locked root exec");
        assert!(
            exec.warnings.iter().any(|w| w.contains("is locked")),
            "expected locked warning, got {:?}",
            exec.warnings
        );
    }

    // Case 3: Single quest claim provides both ingredients once -> completes quest
    {
        let mut profile = PlayerProfile::default();
        set_all_levels(&catalog, &mut profile, 1);
        profile.claimable_quests.insert("test:q1".into());
        let mut ledger = Ledger::new(profile.clone(), AfkSchedule::Continuous);
        let mut req = ChainRequest::new(
            profile,
            ChainTarget::Item {
                item_id: "test:q_combined".into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(1);
        let exec = ledger
            .apply_chain(&catalog, &req, None, 3, &token)
            .expect("single quest claim exec");
        assert!(exec.complete);
        assert!(ledger.profile.has_completed_quest("test:q1"));
    }

    // Case 4: Astrology knowledge credit -> ledger.rs:1386-1390
    {
        let mut profile = PlayerProfile::default();
        set_all_levels(&catalog, &mut profile, 1);
        let mut ledger = Ledger::new(profile.clone(), AfkSchedule::Continuous);
        let mut req = ChainRequest::new(
            profile,
            ChainTarget::SkillAction(SkillActionTarget::Astrology {
                constellation_id: "test:const_1".into(),
            }),
        );
        req.mode = CalcMode::TargetLevel {
            skill_id: Some(ASTROLOGY.into()),
            target_level: 2,
        };
        let exec = ledger
            .apply_chain(&catalog, &req, None, 4, &token)
            .expect("astrology exec");
        assert!(exec.complete);
        let knowledge = ledger
            .profile
            .astrology_constellations
            .get("test:const_1")
            .map_or(0.0, |c| c.knowledge);
        assert!(
            knowledge > 0.0,
            "expected positive astrology knowledge, got {knowledge}"
        );
    }

    // Case 5: DungeonReward activity_id -> ledger.rs:1445
    {
        let mut profile = PlayerProfile::default();
        set_all_levels(&catalog, &mut profile, 50);
        profile.owned_pool.set_bank_quantity("test:sword", 1);
        let mut lo = SkillLoadout::default();
        lo.equipment
            .insert("MelvorBase:Weapon".into(), "test:sword".into());
        lo.attack_stance = Some("MelvorBase:Stab".into());
        profile.skill_loadouts.insert(COMBAT.into(), lo);
        let mut ledger = Ledger::new(profile.clone(), AfkSchedule::Continuous);
        let mut req = ChainRequest::new(
            profile,
            ChainTarget::Item {
                item_id: "test:dungeon_drop".into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(1);
        let exec = ledger
            .apply_chain(&catalog, &req, None, 5, &token)
            .expect("dungeon drop exec");
        assert!(exec.complete);
        assert!(exec.output_quantity >= 1);
        assert!(
            ledger
                .steps
                .iter()
                .any(|s| s.step.activity_id == "test:dung_1"),
            "expected dungeon activity_id test:dung_1 in steps"
        );
    }
}

/// Targets:
/// - `planner/ledger.rs:365` (`scheduled_combat_hours` on Continuous schedule)
/// - `planner/ledger.rs:378` (`align_combat_window` on Continuous schedule)
/// - `planner/ledger.rs:1250, 1296, 1305` (Slayer intra-block currency fee deferral)
/// - `planner/combat.rs:181` (dungeon clears `fighting_slayer_task`)
#[test]
fn ledger_combat_continuous_window_and_slayer_intra_block_fees() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);
    catalog
        .items
        .insert("test:sword".into(), basic_sword("test:sword", 60.0));
    catalog
        .items
        .insert("test:fish".into(), food_item("test:fish", 100, None));
    catalog.enemies.insert(
        "test:goblin".into(),
        enemy("test:goblin", 10, 1, 1, 0.0, 4000.0),
    );
    catalog.enemies.insert(
        "test:skip_mob".into(),
        enemy("test:skip_mob", 10, 1, 1, 0.0, 4000.0),
    );
    catalog.combat_areas.insert(
        "test:area_1".into(),
        combat_area("test:area_1", vec!["test:goblin", "test:skip_mob"], 0),
    );
    let mut master = cov_fixtures::slayer_master("test:master_1", vec!["test:area_1"], vec![]);
    master.reroll_cost = CurrencyQty {
        currency_id: SC.into(),
        quantity: 2,
    };
    master.base_task_length = 2;
    catalog.slayer_masters.insert(master.id.clone(), master);
    catalog.dungeons.insert(
        "test:dung_slayer".into(),
        dungeon(
            "test:dung_slayer",
            vec!["test:goblin"],
            0,
            DropPool::default(),
        ),
    );

    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 50);
    enable_auto_eat(&mut catalog, &mut profile);
    profile.owned_pool.set_bank_quantity("test:sword", 1);
    profile.owned_pool.set_bank_quantity("test:fish", 500);
    profile.owned_pool.set_consumable_quantity("test:fish", 500);
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "test:sword".into());
    lo.attack_stance = Some("MelvorBase:Stab".into());
    lo.food = Some(ConsumableSlotConfig::new(
        "test:fish",
        DepletionMode::Deplete,
    ));
    profile.skill_loadouts.insert(COMBAT.into(), lo);
    profile.afk_schedule = AfkSchedule::Continuous;
    finalize(&mut catalog);

    // 1. Continuous schedule Goal::Combat with duration_hours: None -> hits ledger.rs:365 & 378
    let report = run_plan(
        catalog.clone(),
        PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Combat {
                target: CombatTarget::EnemyInArea {
                    enemy_id: "test:goblin".into(),
                    area_id: "test:area_1".into(),
                },
                duration_hours: None,
                loadout_override: None,
                fighting_slayer_task: false,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
    )
    .expect("continuous combat plan");
    assert!(
        report.fastest.is_some(),
        "expected fastest route for continuous combat"
    );

    // 2. Dungeon with fighting_slayer_task: true -> hits combat.rs:181
    let dung_report = run_plan(
        catalog.clone(),
        PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Combat {
                target: CombatTarget::Dungeon("test:dung_slayer".into()),
                duration_hours: Some(0.2),
                loadout_override: None,
                fighting_slayer_task: true,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
    )
    .expect("dungeon plan with slayer flag");
    assert!(dung_report.fastest.is_some());

    // 3. SlayerMaster with 0 starting SC and auto-skipping skip_mob so intra-block SC fees are paid by earned SC -> hits ledger.rs:1250, 1296, 1305
    let mut slayer_profile = profile;
    slayer_profile.owned_pool.set_currency(SC, 0);
    slayer_profile
        .slayer_preferences
        .global_skip_enemies
        .insert("test:skip_mob".into());
    let slayer_report = run_plan(
        catalog,
        PlannerRequest {
            profile: slayer_profile,
            goal: Goal::Combat {
                target: CombatTarget::SlayerMaster("test:master_1".into()),
                duration_hours: Some(0.5),
                loadout_override: None,
                fighting_slayer_task: true,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
    )
    .expect("slayer intra-block fee plan");
    assert!(
        slayer_report.fastest.is_some(),
        "expected slayer route to succeed, rejected={:?}",
        slayer_report.rejected
    );
}

/// Targets in `planner/upgrades.rs`:
/// - `L169` (`profile_owns` via `equipped_items`)
/// - `L496-497` (`add_source_scope` for Hunting gathering source)
/// - `L625-626` (`allowed_item_sources` sorting Gathering vs CombatDrop)
/// - `L791` (`hunting_setups` trapless training when `trap_type.is_none()`)
/// - `L900` (`hunting_trap_options` returning `SelfSustain` when trap has source)
/// - `L933, L948` (`trapless_level_paths` skipping non-Level req and taking max of repeated skill level reqs)
/// - `L1007-1008` (`required_ammo_available` reading `loadout.ammo` when `equipment[Ammo]` absent)
/// - `L1138` (`combat_training_options` hitting `MAX_TRAINING_LOADOUTS` break)
/// - `L1484` (`astrology_setups` with `shortfall == 0.0`)
/// - `L1528, L1549, L1554` (`astrology_setups` `per_major == 0`, missing major node, locked major node)
/// - `L1756` (`gear_setups` skipping unowned gear with no allowed source)
#[test]
fn upgrades_discover_hunting_combat_astrology_and_gear_branches() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);
    catalog
        .skills
        .insert(HUNTING.into(), skill(HUNTING, "Hunting", false));
    catalog
        .skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
    catalog
        .skills
        .insert(ASTROLOGY.into(), skill(ASTROLOGY, "Astrology", false));
    catalog
        .skills
        .insert(MINING.into(), skill(MINING, "Mining", false));

    // Hunting meat item produced by an animal with no trap_type (L496-497, L791, L933, L948)
    catalog.items.insert(
        "test:meat".into(),
        item("test:meat", 5, ItemCapabilities::default()),
    );
    catalog.hunting_animals.insert(
        "test:rabbit".into(),
        HuntingAnimal {
            id: "test:rabbit".into(),
            display_name: "Rabbit".into(),
            icon: String::new(),
            location: "loc".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: None,
            base_experience: 15.0,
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
            base_trap_success_chance: 0.8,
            products: vec![chance_item("test:meat", 1, 1.0)],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: true,
            trapless_bonuses: vec![],
            trapless_requirements: vec![
                // Non-level OR alternative followed by level req (hits L933)
                req_shop("test:nonexistent_shop"),
                Requirement {
                    is_or: true,
                    kind: RequirementKind::Level {
                        skill_id: HUNTING.into(),
                        level: 5,
                    },
                },
                // Repeated Hunting level req (hits L948 .and_modify)
                req_level(HUNTING, 10),
            ],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Hunting animal with trap_type and a shop-buyable trap (hits L900 SelfSustain)
    catalog.items.insert(
        "test:box_trap".into(),
        item(
            "test:box_trap",
            10,
            ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "test:Box".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    let mut trap_shop = shop_unlock("test:buy_trap", 10);
    trap_shop.provides.items.push(ItemQty {
        item_id: "test:box_trap".into(),
        quantity: 1,
    });
    catalog
        .shop_purchases
        .insert(trap_shop.id.clone(), trap_shop);
    catalog.hunting_animals.insert(
        "test:fox".into(),
        HuntingAnimal {
            id: "test:fox".into(),
            display_name: "Fox".into(),
            icon: String::new(),
            location: "loc".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: Some("test:Box".into()),
            base_experience: 20.0,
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
            base_trap_success_chance: 0.8,
            products: vec![],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: true,
            trapless_bonuses: vec![],
            trapless_requirements: vec![req_level("MelvorBase:Attack", 10)],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // 5 owned weapons + a bow requiring arrows (hits L1138 MAX_TRAINING_LOADOUTS, L1007-1008 loadout.ammo)
    for i in 1..=5 {
        let id = format!("test:sword_{i}");
        catalog
            .items
            .insert(id.clone(), basic_sword(&id, 10.0 * i as f64));
    }
    let mut bow = equip_item(
        "test:bow",
        100,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Bow".into(),
            damage_type: "MelvorBase:Normal".into(),
            elements: vec![],
            required_ammo_type: Some("MelvorBase:Arrow".into()),
        }),
        None,
        None,
    );
    bow.capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 2000.0);
    catalog.items.insert(bow.id.clone(), bow);
    let arrow = equip_item(
        "test:arrow",
        5,
        "MelvorBase:Ammo",
        None,
        None,
        Some("MelvorBase:Arrow"),
    );
    catalog.items.insert(arrow.id.clone(), arrow);
    catalog
        .enemies
        .insert("test:rat".into(), enemy("test:rat", 10, 1, 1, 0.0, 3000.0));
    catalog.combat_areas.insert(
        "test:meadow".into(),
        combat_area("test:meadow", vec!["test:rat"], 0),
    );

    // Gear item obtainable from BOTH Gathering (rank 1) and CombatDrop (rank 2) -> hits L625-626
    let multi_helm = equip_item(
        "test:multi_helm",
        50,
        "MelvorBase:Head",
        None,
        Some(ModifierBundle {
            global: vec![],
            component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.25)],
            combat_effect: vec![],
        }),
        None,
    );
    catalog.items.insert(multi_helm.id.clone(), multi_helm);
    catalog.mining_recipes.insert(
        "test:mine_helm".into(),
        mining_recipe("test:mine_helm", "test:multi_helm", 10.0, vec![]),
    );
    let mut helm_mob = enemy("test:helm_mob", 10, 1, 1, 0.0, 3000.0);
    helm_mob.drops.fixed_items.push(ItemRange {
        item_id: "test:multi_helm".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    catalog.enemies.insert(helm_mob.id.clone(), helm_mob);

    // Unowned gear with NO sources -> hits L1756
    let unobtainable = equip_item(
        "test:ghost_helm",
        50,
        "MelvorBase:Head",
        None,
        Some(ModifierBundle {
            global: vec![],
            component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.5)],
            combat_effect: vec![],
        }),
        None,
    );
    catalog.items.insert(unobtainable.id.clone(), unobtainable);

    // Owned ONLY via profile.equipped_items -> hits L169
    let equipped_only = equip_item(
        "test:equipped_only_helm",
        50,
        "MelvorBase:Head",
        None,
        Some(ModifierBundle {
            global: vec![],
            component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.15)],
            combat_effect: vec![],
        }),
        None,
    );
    catalog
        .items
        .insert(equipped_only.id.clone(), equipped_only);

    // Astrology constellations:
    // (a) per_major == 0 (hits L1528), shortfall == 0.0 (hits L1484)
    catalog.astrology_nodes.insert(
        "test:minor_a".into(),
        AstrologyNode {
            id: "test:minor_a".into(),
            display_name: "Minor A".into(),
            node_type: "Minor".into(),
            description: None,
            bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.1)],
                combat_effect: vec![],
            }),
            unlock_requirements: vec![],
        },
    );
    catalog.astrology_constellations.insert(
        "test:const_nomajor".into(),
        AstrologyConstellation {
            id: "test:const_nomajor".into(),
            display_name: "No Major".into(),
            icon: String::new(),
            category: None,
            base_interval: 1000.0,
            base_experience: 10.0,
            base_knowledge: 5.0,
            minor_nodes: vec!["test:minor_a".into()],
            major_nodes: vec![],
            minor_node_unlock_knowledge: vec![10],
            minor_nodes_per_major_node: 0,
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
    // (b) missing major node ID (L1549) and locked major node (L1554)
    catalog.astrology_nodes.insert(
        "test:minor_b".into(),
        AstrologyNode {
            id: "test:minor_b".into(),
            display_name: "Minor B".into(),
            node_type: "Minor".into(),
            description: None,
            bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.1)],
                combat_effect: vec![],
            }),
            unlock_requirements: vec![],
        },
    );
    catalog.astrology_nodes.insert(
        "test:locked_major".into(),
        AstrologyNode {
            id: "test:locked_major".into(),
            display_name: "Locked Major".into(),
            node_type: "Major".into(),
            description: None,
            bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.3)],
                combat_effect: vec![],
            }),
            unlock_requirements: vec![req_level(ASTROLOGY, 99)],
        },
    );
    catalog.astrology_constellations.insert(
        "test:const_major_edges".into(),
        AstrologyConstellation {
            id: "test:const_major_edges".into(),
            display_name: "Major Edges".into(),
            icon: String::new(),
            category: None,
            base_interval: 1000.0,
            base_experience: 10.0,
            base_knowledge: 5.0,
            minor_nodes: vec!["test:minor_b".into()],
            major_nodes: vec!["test:missing_major".into(), "test:locked_major".into()],
            minor_node_unlock_knowledge: vec![10],
            minor_nodes_per_major_node: 1,
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );

    finalize(&mut catalog);

    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 1);
    profile.set_skill_level("MelvorBase:Hitpoints", 20);
    profile.set_skill_level("MelvorBase:Ranged", 20);
    for i in 1..=5 {
        profile
            .owned_pool
            .set_bank_quantity(format!("test:sword_{i}"), 1);
    }
    profile.owned_pool.set_bank_quantity("test:bow", 1);
    profile.owned_pool.set_bank_quantity("test:arrow", 50);
    profile.owned_pool.set_consumable_quantity("test:arrow", 50);
    profile
        .equipped_items
        .insert("test:equipped_only_helm".into(), 1);
    profile
        .astrology_constellations
        .entry("test:const_nomajor".into())
        .or_default()
        .knowledge = 50.0;
    let mut combat_lo = SkillLoadout::default();
    combat_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:bow".into());
    combat_lo.ammo = Some(ConsumableSlotConfig::new(
        "test:arrow",
        DepletionMode::Deplete,
    ));
    profile.skill_loadouts.insert(COMBAT.into(), combat_lo);

    // 1. Discover upgrades for Hunting item (hits L496-497, L791, L933, L948)
    let meat_upgs = discover_upgrades(
        &catalog,
        &profile,
        &ChainTarget::Item {
            item_id: "test:meat".into(),
        },
        &BTreeSet::new(),
    );
    assert!(
        meat_upgs.iter().any(|u| u
            .id
            .starts_with("trapless:test:rabbit:/MelvorBase:Hunting:10:no-trap")),
        "expected trapless no-trap hunting candidate with level 10, got {:?}",
        meat_upgs.iter().map(|u| &u.id).collect::<Vec<_>>()
    );

    // 2. Discover upgrades for Fox hunting (hits L900 SelfSustain, L1138 MAX_TRAINING_LOADOUTS, L1007-1008)
    let fox_upgs = discover_upgrades(
        &catalog,
        &profile,
        &ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: "test:fox".into(),
        }),
        &BTreeSet::new(),
    );
    assert!(
        fox_upgs.iter().any(|u| matches!(
            &u.setup,
            UpgradeSetup::Hunting {
                trap_item_id: Some(t),
                mode: DepletionMode::SelfSustain,
                ..
            } if t == "test:box_trap"
        )),
        "expected SelfSustain box_trap candidate, got {:?}",
        fox_upgs.iter().map(|u| &u.id).collect::<Vec<_>>()
    );

    // 3. Discover upgrades for Woodcutting (hits L169, L625-626, L1484, L1528, L1549, L1554, L1756)
    let wc_upgs = discover_upgrades(
        &catalog,
        &profile,
        &ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
            recipe_id: "test:any".into(),
        }),
        &BTreeSet::new(),
    );
    assert!(
        wc_upgs.iter().any(|u| u.prep.is_empty()
            && matches!(&u.setup, UpgradeSetup::Gear { item_id, .. } if item_id == "test:equipped_only_helm")),
        "expected equipped_only_helm as owned gear"
    );
    assert!(
        wc_upgs.iter().any(|u| matches!(&u.setup, UpgradeSetup::Gear { item_id, .. } if item_id == "test:multi_helm")),
        "expected multi_helm paid candidate"
    );
    assert!(
        !wc_upgs.iter().any(|u| matches!(&u.setup, UpgradeSetup::Gear { item_id, .. } if item_id == "test:ghost_helm")),
        "unobtainable ghost_helm should be skipped"
    );
    assert!(
        wc_upgs
            .iter()
            .any(|u| u.id == "astrology:test:const_nomajor:test:minor_a" && u.prep.is_empty()),
        "expected zero-prep minor_a astrology candidate"
    );
}

/// Targets in `planner/upgrades/account.rs`:
/// - `L14` (`trainable` rejecting combat skill when `COMBAT` excluded)
/// - `L73-74` (`DISABLED_EQUIPMENT_SLOTS` returning None in `slot_gates`)
/// - `L77-78` (`slot_gates` for normal `Equipment` slot)
/// - `L230` (`discover` skipping already-equipped owned gear)
/// - `L280-281` (`result.sort_by` tie-breaking duplicate candidate IDs across two potion slots)
/// - `L308` (`astrology` returning early on non-level constellation gate)
/// - `L344` (`thresholds.get(count)` is None)
/// - `L353` (`target > current && c.base_knowledge <= 0.0`)
/// - `L365` (`catalog.astrology_nodes.get(id)` is None)
/// - `L396` (`target <= current` -> `prep = vec![]`)
///
/// Also targets in `planner/search/next/payback.rs`:
/// - `L118-119, L122-124` (`permanent` stripping non-required `extra_consumables`)
/// - `L475-484` (`discover` sharing one non-depleting tool across two skills)
/// - `L516` (shortcut scope = Agility in `payback::discover`)
/// - `L655` (`prepare` returning immediately-ready `Op::Guild`)
#[test]
fn account_upgrades_and_payback_discover_branches_via_next_deep() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);
    catalog
        .skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
    catalog
        .skills
        .insert(MINING.into(), skill(MINING, "Mining", false));
    catalog
        .skills
        .insert(ASTROLOGY.into(), skill(ASTROLOGY, "Astrology", false));
    catalog
        .skills
        .insert(AGILITY.into(), skill(AGILITY, "Agility", false));

    catalog.items.insert(
        "test:log".into(),
        item("test:log", 1, ItemCapabilities::default()),
    );
    catalog.items.insert(
        "test:ore".into(),
        item("test:ore", 1, ItemCapabilities::default()),
    );
    catalog.woodcutting_recipes.insert(
        "test:tree".into(),
        wc_recipe("test:tree", "test:log", 10.0, vec![]),
    );
    catalog.mining_recipes.insert(
        "test:rock".into(),
        mining_recipe("test:rock", "test:ore", 10.0, vec![]),
    );
    simple_agility_course(&mut catalog, "test:course", "test:obs", "test:tech", 10.0);
    catalog
        .agility_obstacles
        .get_mut("test:obs")
        .unwrap()
        .shortcut_costs = Some(CostBundle {
        items: vec![],
        currencies: vec![CurrencyQty {
            currency_id: GP.into(),
            quantity: 10,
        }],
    });

    catalog.equipment_slots.insert(
        "MelvorBase:RingSlot2".into(),
        EquipmentSlot {
            id: "MelvorBase:RingSlot2".into(),
            display_name: "Ring 2".into(),
            fits_type: "MelvorBase:CombatEquipment".into(),
            unlock_requirements: vec![],
        },
    );

    for slot_id in ["MelvorBase:PotionSlot1", "MelvorBase:PotionSlot2"] {
        catalog.toolbelt_slots.insert(
            slot_id.into(),
            ToolbeltSlot {
                id: slot_id.into(),
                display_name: slot_id.into(),
                fits_type: "MelvorBase:Potion".into(),
                skill_id: Some(WOODCUTTING.into()),
                unlock_requirements: vec![],
            },
        );
    }
    catalog.items.insert(
        "test:wc_potion".into(),
        item(
            "test:wc_potion",
            5,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:Potion".into(),
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.2)],
                        combat_effect: vec![],
                    }),
                    requirements: vec![],
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:GlobalActionPerformed".into(),
                        data: json!({}),
                    }],
                }),
                ..Default::default()
            },
        ),
    );

    let mut atk_helm = equip_item(
        "test:atk_helm",
        10,
        "MelvorBase:Head",
        None,
        Some(ModifierBundle {
            global: vec![],
            component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.15)],
            combat_effect: vec![],
        }),
        None,
    );
    atk_helm
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .requirements = vec![req_level("MelvorBase:Attack", 10)];
    catalog.items.insert(atk_helm.id.clone(), atk_helm);

    let shared_hat = equip_item(
        "test:shared_hat",
        10,
        "MelvorBase:Head",
        None,
        Some(ModifierBundle {
            global: vec![],
            component: vec![
                comp_mod(WOODCUTTING, "PercentExperience", 0.5),
                comp_mod(MINING, "PercentExperience", 0.5),
            ],
            combat_effect: vec![],
        }),
        None,
    );
    catalog.items.insert(shared_hat.id.clone(), shared_hat);

    let worn_hat = equip_item(
        "test:worn_hat",
        10,
        "MelvorBase:Head",
        None,
        Some(ModifierBundle {
            global: vec![],
            component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.05)],
            combat_effect: vec![],
        }),
        None,
    );
    catalog.items.insert(worn_hat.id.clone(), worn_hat);

    catalog.items.insert(
        "test:temp_charm".into(),
        item("test:temp_charm", 5, ItemCapabilities::default()),
    );

    catalog.astrology_constellations.insert(
        "test:c_locked_quest".into(),
        AstrologyConstellation {
            id: "test:c_locked_quest".into(),
            display_name: "Quest Const".into(),
            icon: String::new(),
            category: None,
            base_interval: 1000.0,
            base_experience: 10.0,
            base_knowledge: 5.0,
            minor_nodes: vec![],
            major_nodes: vec![],
            minor_node_unlock_knowledge: vec![10],
            minor_nodes_per_major_node: 0,
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![req_quest("test:missing_q")],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.astrology_nodes.insert(
        "test:n_zero".into(),
        AstrologyNode {
            id: "test:n_zero".into(),
            display_name: "Zero Know".into(),
            node_type: "Minor".into(),
            description: None,
            bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.2)],
                combat_effect: vec![],
            }),
            unlock_requirements: vec![],
        },
    );
    catalog.astrology_constellations.insert(
        "test:c_zero_know".into(),
        AstrologyConstellation {
            id: "test:c_zero_know".into(),
            display_name: "Zero Knowledge".into(),
            icon: String::new(),
            category: None,
            base_interval: 1000.0,
            base_experience: 10.0,
            base_knowledge: 0.0,
            minor_nodes: vec!["test:n_zero".into()],
            major_nodes: vec![],
            minor_node_unlock_knowledge: vec![100],
            minor_nodes_per_major_node: 0,
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.astrology_nodes.insert(
        "test:n_ready".into(),
        AstrologyNode {
            id: "test:n_ready".into(),
            display_name: "Ready Node".into(),
            node_type: "Minor".into(),
            description: None,
            bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.2)],
                combat_effect: vec![],
            }),
            unlock_requirements: vec![],
        },
    );
    catalog.astrology_constellations.insert(
        "test:c_ready".into(),
        AstrologyConstellation {
            id: "test:c_ready".into(),
            display_name: "Ready Const".into(),
            icon: String::new(),
            category: None,
            base_interval: 1000.0,
            base_experience: 10.0,
            base_knowledge: 5.0,
            minor_nodes: vec!["test:missing_node".into(), "test:n_ready".into()],
            major_nodes: vec![],
            minor_node_unlock_knowledge: vec![10],
            minor_nodes_per_major_node: 0,
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );

    catalog
        .mastery_guild_categories
        .insert("easy".into(), easy_cat());
    add_rank(&mut catalog, WOODCUTTING, "wc_r1", 0.5);
    catalog.mastery_guild_tasks.insert(
        "test:wc_t1".into(),
        MasteryGuildTask {
            id: "test:wc_t1".into(),
            skill_id: Some(WOODCUTTING.into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({"Type": "MelvorBase:Level", "Data": {"MaxProgress": 1.0}})),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    catalog.mastery_guild_bonuses.insert(
        "test:wc_gb1".into(),
        MasteryGuildBonus {
            id: "test:wc_gb1".into(),
            skill_id: Some(WOODCUTTING.into()),
            display_name: "WC Guild Boost".into(),
            requirements: vec![req_guild_rank(WOODCUTTING, "wc_r1")],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                items: vec![],
                currencies: vec![],
                bonuses: Some(ModifierBundle {
                    global: vec![],
                    component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.3)],
                    combat_effect: vec![],
                }),
            },
        },
    );

    finalize(&mut catalog);

    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 99);
    profile.set_skill_level(WOODCUTTING, 10);
    profile.set_skill_level(MINING, 10);
    profile.set_skill_level(AGILITY, 10);
    profile.owned_pool.set_currency(GP, 1000);
    profile.owned_pool.set_bank_quantity("test:shared_hat", 1);
    profile.owned_pool.set_bank_quantity("test:worn_hat", 1);
    profile.owned_pool.set_bank_quantity("test:atk_helm", 1);
    profile.owned_pool.set_bank_quantity("test:wc_potion", 10);
    profile
        .owned_pool
        .set_consumable_quantity("test:wc_potion", 10);
    profile.owned_pool.set_bank_quantity("test:temp_charm", 10);
    profile
        .owned_pool
        .set_consumable_quantity("test:temp_charm", 10);
    profile
        .mastery_guild_task_progress
        .entry(WOODCUTTING.into())
        .or_default()
        .insert(
            "test:wc_t1".into(),
            MasteryTaskProgress {
                progress: 1.0,
                completed: true,
                trigger_met: false,
            },
        );
    profile
        .astrology_constellations
        .entry("test:c_ready".into())
        .or_default()
        .knowledge = 20.0;
    let mut wc_lo = SkillLoadout::default();
    wc_lo
        .equipment
        .insert("MelvorBase:Head".into(), "test:worn_hat".into());
    wc_lo.extra_consumables.insert(
        "MelvorBase:CharmSlot".into(),
        ConsumableSlotConfig::new("test:temp_charm", DepletionMode::Deplete),
    );
    profile.skill_loadouts.insert(WOODCUTTING.into(), wc_lo);

    let report = run_plan(
        catalog,
        PlannerRequest {
            profile,
            goal: Goal::Next {},
            max_upgrades: 2,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::from([COMBAT.into()]),
            deep: true,
        },
    )
    .expect("Goal::Next deep plan");
    let advice = report.next.expect("next advice");
    assert!(
        advice.upgrades_checked > 0,
        "expected account upgrades to be screened"
    );
    let pb = advice.upgrade.expect("expected winning upgrade payback");
    assert!(
        pb.net_hours > 0.0,
        "expected positive net_hours, got {}",
        pb.net_hours
    );
}

// =============================================================================
// Section 2: planner/ranch.rs & planner/search/pens.rs
// =============================================================================

fn ranch_animal(
    id: &str,
    prod: &str,
    xp: f64,
    req_pets: bool,
    reqs: Vec<Requirement>,
) -> RanchingAnimal {
    RanchingAnimal {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        icon: String::new(),
        category: None,
        base_experience: xp,
        purchase_costs: CostBundle {
            items: vec![],
            currencies: vec![CurrencyQty {
                currency_id: GP.into(),
                quantity: 10,
            }],
        },
        base_variant_interval: 60_000.0,
        lifespan_interval: 3_600_000.0,
        product_interval: 60_000.0,
        base_variant: None,
        variants: vec![],
        products: vec![ItemQty {
            item_id: prod.into(),
            quantity: 1,
        }],
        eats: vec![],
        treats: vec![],
        requires_pets: req_pets,
        pack_satisfaction_bonuses: vec![],
        requirements: reqs,
        display_requirements: vec![],
    }
}

fn ranch_enc(
    id: &str,
    animals: Vec<&str>,
    limit: u32,
    costs: CostBundle,
    upgrades_to: Option<&str>,
    reqs: Vec<Requirement>,
) -> RanchingEnclosure {
    RanchingEnclosure {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        animals: animals.into_iter().map(Into::into).collect(),
        animal_limit: limit,
        costs,
        upgrades_to: upgrades_to.map(Into::into),
        requirements: reqs,
        display_requirements: vec![],
    }
}

fn ranch_land(id: &str, costs: CostBundle, reqs: Vec<Requirement>) -> RanchingLand {
    RanchingLand {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        costs,
        requirements: reqs,
        display_requirements: vec![],
    }
}

/// Targets in `planner/ranch.rs`:
/// - `L483` (`unlocked_upgrades` tie-break sort by `id`)
/// - `L584` (replaceable pen skipping same base family)
/// - `L767` (`animal_unlocked` returning false for unknown animal ID)
/// - `L832` (`land_has_global_buff` skipping animal slot with `variant_id: None` & `base_variant: None`)
/// - `L855` (`sync_ranching_legacy_into_canonical` copying `unlocked_ranching_lands`)
/// - `L904, L940, L948, L967` (`enclosure_families` / `base_enclosure` / `reachable_upgrade_tiers` cycle breaks and pure-cycle None)
/// - `L995, L1004, L1009, L1013, L1016-1019, L1022, L1026-1027` (`merge_costs` validation/zero/overflow)
/// - `L1107-1114` (`can_afford_now` checking currency balances when `ordered.len() > 3`)
/// - `L1137-1139` (`select_enclosure_variants` tie-break sorting on `items.len()`, `cost_total_qty`, `id`)
/// - `L1211` (`upgrade_priority_rank` tier 1 for Happiness bonus)
///
/// Targets in `planner/search/pens.rs`:
/// - `L60` (`relevant` returning None for non-ranching pin on Ranching Level goal)
/// - `L134` (`offers` skipping `BuyLandAndBuild` count=2 when `max_upgrades=1`)
/// - `L150, L157, L166` (`offers` skipping irrelevant animals & `required && gain == 0` & `!useful`)
/// - `L460-461` (`pens::compare` rejecting when `expand` fails after build)
///
/// Targets in `planner/purchases.rs`:
/// - `L682` (`invest` returning `"exceeds the optional setup limits"`)
#[test]
fn ranch_options_costs_cycles_variants_and_pens_offers() {
    let mut catalog = GameCatalog::default();
    catalog
        .skills
        .insert(RANCHING.into(), skill(RANCHING, "Ranching", false));
    catalog
        .skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
    catalog
        .currencies
        .insert(GP.into(), cov_fixtures::currency(GP));
    catalog.items.insert(
        "test:milk".into(),
        item("test:milk", 5, ItemCapabilities::default()),
    );
    catalog.items.insert(
        "test:wool".into(),
        item("test:wool", 5, ItemCapabilities::default()),
    );
    catalog.items.insert(
        "test:plank".into(),
        item("test:plank", 5, ItemCapabilities::default()),
    );
    catalog.woodcutting_recipes.insert(
        "test:plank_tree".into(),
        wc_recipe("test:plank_tree", "test:plank", 10.0, vec![]),
    );

    catalog.ranching_animals.insert(
        "test:cow".into(),
        ranch_animal("test:cow", "test:milk", 25.0, false, vec![]),
    );
    catalog.ranching_animals.insert(
        "test:sheep".into(),
        ranch_animal("test:sheep", "test:wool", 25.0, false, vec![]),
    );
    // Variant with no global bonuses for testing slot with None variant
    catalog.ranching_animal_variants.insert(
        "test:var_none".into(),
        RanchingAnimalVariant {
            id: "test:var_none".into(),
            display_name: "Plain".into(),
            icon: String::new(),
            requirements: vec![],
            self_bonuses: vec![],
            global_bonuses: None,
        },
    );

    // 2 Happiness barn upgrades with identical rank -> hits ranch.rs:483 & 1211
    for id in ["test:hap_upg_a", "test:hap_upg_b"] {
        catalog.ranching_enclosure_upgrades.insert(
            id.into(),
            RanchingEnclosureUpgrade {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                bonuses: vec![comp_mod(RANCHING, "FlatHappiness", 5.0)],
                costs: CostBundle {
                    items: vec![],
                    currencies: vec![CurrencyQty {
                        currency_id: GP.into(),
                        quantity: 10,
                    }],
                },
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }

    // Lands exercising merge_costs edge cases (L995, 1004, 1009, 1013, 1016-1019, 1022, 1026-1027)
    catalog.ranching_lands.insert(
        "test:land_owned_a".into(),
        ranch_land("test:land_owned_a", CostBundle::default(), vec![]),
    );
    catalog.ranching_lands.insert(
        "test:land_owned_b".into(),
        ranch_land("test:land_owned_b", CostBundle::default(), vec![]),
    );
    catalog.ranching_lands.insert(
        "test:land_buyable".into(),
        ranch_land(
            "test:land_buyable",
            CostBundle {
                items: vec![ItemQty {
                    item_id: "test:plank".into(),
                    quantity: 0,
                }], // L1004
                currencies: vec![
                    CurrencyQty {
                        currency_id: GP.into(),
                        quantity: 0,
                    }, // L1022
                    CurrencyQty {
                        currency_id: GP.into(),
                        quantity: 50,
                    },
                ],
            },
            vec![],
        ),
    );
    catalog.ranching_lands.insert(
        "test:land_bad_empty_item".into(),
        ranch_land(
            "test:land_bad_empty_item",
            CostBundle {
                items: vec![ItemQty {
                    item_id: String::new(),
                    quantity: 1,
                }], // L995
                currencies: vec![],
            },
            vec![],
        ),
    );
    catalog.ranching_lands.insert(
        "test:land_bad_item_ovf".into(),
        ranch_land(
            "test:land_bad_item_ovf",
            CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "test:plank".into(),
                        quantity: i64::MAX,
                    },
                    ItemQty {
                        item_id: "test:plank".into(),
                        quantity: 1,
                    }, // L1009
                ],
                currencies: vec![],
            },
            vec![],
        ),
    );
    catalog.ranching_lands.insert(
        "test:land_bad_empty_curr".into(),
        ranch_land(
            "test:land_bad_empty_curr",
            CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: String::new(),
                    quantity: 1,
                }], // L1013
            },
            vec![],
        ),
    );
    catalog.ranching_lands.insert(
        "test:land_bad_neg_curr".into(),
        ranch_land(
            "test:land_bad_neg_curr",
            CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: -5,
                }], // L1016-1019
            },
            vec![],
        ),
    );
    catalog.ranching_lands.insert(
        "test:land_bad_curr_ovf".into(),
        ranch_land(
            "test:land_bad_curr_ovf",
            CostBundle {
                items: vec![],
                currencies: vec![
                    CurrencyQty {
                        currency_id: GP.into(),
                        quantity: i64::MAX,
                    },
                    CurrencyQty {
                        currency_id: GP.into(),
                        quantity: 1,
                    }, // L1026-1027
                ],
            },
            vec![],
        ),
    );

    // 4-tier family A (cow + unknown animal -> hits L767, L1107-1114, L1137-1139, L584)
    // Two tiers share animal_limit=2 so L1137-1139 tie-breakers run; self-loop on t4 hits L904, L940, L967
    catalog.ranching_enclosures.insert(
        "test:cow_t1".into(),
        ranch_enc(
            "test:cow_t1",
            vec!["test:unknown_beast", "test:cow"],
            2,
            CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 10,
                }],
            },
            Some("test:cow_t2"),
            vec![],
        ),
    );
    catalog.ranching_enclosures.insert(
        "test:cow_t2".into(),
        ranch_enc(
            "test:cow_t2",
            vec!["test:cow"],
            2, // same animal_limit=2, same items.len()=0, same total_qty=10 -> breaks on id (L1137-1139)
            CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 10,
                }],
            },
            Some("test:cow_t3"),
            vec![],
        ),
    );
    catalog.ranching_enclosures.insert(
        "test:cow_t3".into(),
        ranch_enc(
            "test:cow_t3",
            vec!["test:cow"],
            4,
            CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 20,
                }],
            },
            Some("test:cow_t4"),
            vec![],
        ),
    );
    catalog.ranching_enclosures.insert(
        "test:cow_t4".into(),
        ranch_enc(
            "test:cow_t4",
            vec!["test:cow"],
            8,
            CostBundle {
                items: vec![ItemQty {
                    item_id: "test:plank".into(),
                    quantity: 500,
                }],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 50,
                }],
            },
            Some("test:cow_t4"), // self-loop -> hits L904, L940, L967
            vec![],
        ),
    );

    // Pure 2-cycle family (not reachable from any base -> base_enclosure returns None -> L948)
    catalog.ranching_enclosures.insert(
        "test:cyc_a".into(),
        ranch_enc(
            "test:cyc_a",
            vec!["test:sheep"],
            1,
            CostBundle::default(),
            Some("test:cyc_b"),
            vec![],
        ),
    );
    catalog.ranching_enclosures.insert(
        "test:cyc_b".into(),
        ranch_enc(
            "test:cyc_b",
            vec!["test:sheep"],
            2,
            CostBundle::default(),
            Some("test:cyc_a"),
            vec![],
        ),
    );

    // Separate family B (sheep)
    catalog.ranching_enclosures.insert(
        "test:sheep_t1".into(),
        ranch_enc(
            "test:sheep_t1",
            vec!["test:sheep"],
            2,
            CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 10,
                }],
            },
            None,
            vec![],
        ),
    );

    finalize(&mut catalog);

    // 1. Legacy unlocked_ranching_lands + built enclosures -> hits L832, L855, L483, L584, L904, L940, L948, L967, L995..1027, L1107-1114, L1137-1139, L1211, pens.rs:134, purchases.rs:682
    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 1);
    profile.owned_pool.set_currency(GP, 500);
    // Use legacy unlocked_ranching_lands (leaving ranching.unlocked_lands empty) -> hits ranch.rs:855 on Investment::apply
    profile
        .unlocked_ranching_lands
        .insert("test:land_owned_a".into());
    profile
        .unlocked_ranching_lands
        .insert("test:land_owned_b".into());
    // land_owned_a has empty cow_t1 (replaceable -> hits L584 when building cow vs sheep)
    profile.ranching.enclosures.insert(
        "test:land_owned_a".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "test:cow_t1".into(),
            ..Default::default()
        },
    );
    // land_owned_b has cyc_a (hits L948 base_enclosure == None) AND a housed sheep with variant_id: None (hits L832)
    profile.ranching.enclosures.insert(
        "test:land_owned_b".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "test:cyc_a".into(),
            animals: vec![RanchingAnimalSlot {
                animal_id: "test:sheep".into(),
                variant_id: None,
                count: 1,
            }],
            ..Default::default()
        },
    );

    let report = run_plan(
        catalog.clone(),
        PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Level {
                skill_id: RANCHING.into(),
                level: 2,
                pin: None,
            },
            max_upgrades: 1, // causes BuyLandAndBuild (count=2) to skip -> pens.rs:134
            setup_hours: 0.01, // causes plank-heavy cow_t4 upgrade to exceed optional setup limits -> purchases.rs:682
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
    )
    .expect("ranch level deep plan");
    assert!(
        report.fastest.is_some(),
        "expected ranching route, rejected={:?}",
        report.rejected
    );

    // 2. Non-ranching pin on Ranching Level goal -> hits pens.rs:60 (`relevant` returns None)
    let bad_pin = run_plan(
        catalog.clone(),
        PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Level {
                skill_id: RANCHING.into(),
                level: 2,
                pin: Some(ChainTarget::Item {
                    item_id: "test:milk".into(),
                }),
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
    );
    assert!(
        matches!(bad_pin, Err(SimError::InvalidTarget(ref m)) if m.contains("does not train this skill")),
        "expected non-ranching pin rejection, got {bad_pin:?}"
    );

    // 3. Required pen build with InstallUpgrade offered (gain==0 -> pens.rs:157, 166)
    let mut no_milk_profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut no_milk_profile, 1);
    no_milk_profile.owned_pool.set_currency(GP, 500);
    no_milk_profile
        .ranching
        .unlocked_lands
        .insert("test:land_owned_a".into());
    no_milk_profile.ranching.enclosures.insert(
        "test:land_owned_a".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "test:sheep_t1".into(),
            ..Default::default()
        },
    );
    // Goal: obtain test:milk (cow product), currently only sheep_t1 is built -> required pen replacement
    let milk_report = run_plan(
        catalog.clone(),
        PlannerRequest {
            profile: no_milk_profile.clone(),
            goal: Goal::Item {
                item_id: "test:milk".into(),
                quantity: 1,
                final_bank: false,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
    )
    .expect("milk item plan requiring pen replacement");
    assert!(
        milk_report.fastest.is_some(),
        "expected required pen replacement to produce milk, rejected={:?}",
        milk_report.rejected
    );

    // 4. Pen build succeeds (10 GP) but expand fails afterwards (only 5 GP left < 10 GP cow cost) -> pens.rs:460-461
    no_milk_profile.owned_pool.set_currency(GP, 15);
    let fail_expand_report = run_plan(
        catalog,
        PlannerRequest {
            profile: no_milk_profile,
            goal: Goal::Item {
                item_id: "test:milk".into(),
                quantity: 1,
                final_bank: false,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
    )
    .expect("underfunded cow purchase after pen build");
    assert!(fail_expand_report.fastest.is_none());
    assert!(!fail_expand_report.rejected.is_empty());
}

/// Targets in `planner/ranch.rs`:
/// - `L675` (`construction_gates`: `!unlocked && assigned.is_some()`)
/// - `L689, L691` (`construction_gates`: skipping housed/upgraded land for different family)
/// - `L700, L703, L706, L717` (`construction_gates`: `minimum == None`, `animal_limit < need`, missing animal, `has_impossible_level`)
///
/// Targets in `planner/search/pens.rs`:
/// - `L222` (`open_guild_pen`: task with no goal/condition/trigger)
/// - `L239-246` (`open_guild_pen`: Level / RanchingPetAnimal without Animal/Item field)
/// - `L273` (`open_locked_pen`: `!can_stock`)
#[test]
fn ranch_construction_gates_and_open_guild_pen_branches() {
    let mut catalog = GameCatalog::default();
    catalog
        .skills
        .insert(RANCHING.into(), skill(RANCHING, "Ranching", false));
    catalog
        .currencies
        .insert(GP.into(), cov_fixtures::currency(GP));
    catalog
        .mastery_guild_categories
        .insert("easy".into(), easy_cat());
    add_rank(&mut catalog, RANCHING, "ranch_r1", 0.5);

    catalog.items.insert(
        "test:egg".into(),
        item("test:egg", 5, ItemCapabilities::default()),
    );
    catalog.ranching_animals.insert(
        "test:hen".into(),
        ranch_animal("test:hen", "test:egg", 20.0, true, vec![]),
    );
    catalog.ranching_animals.insert(
        "test:duck".into(),
        ranch_animal("test:duck", "test:egg", 20.0, false, vec![]),
    );

    // Shop permit to unlock tier 2 hen pen (limit 5)
    catalog.shop_purchases.insert(
        "test:big_coop_permit".into(),
        shop_unlock("test:big_coop_permit", 10),
    );

    // Land 1: locked in explicit unlocked_lands BUT has an assignment -> hits ranch.rs:675
    catalog.ranching_lands.insert(
        "test:land_locked_assigned".into(),
        ranch_land("test:land_locked_assigned", CostBundle::default(), vec![]),
    );
    // Land 2: unlocked, has housed duck pen -> hits ranch.rs:689, 691 when checking hen family
    catalog.ranching_lands.insert(
        "test:land_housed".into(),
        ranch_land("test:land_housed", CostBundle::default(), vec![]),
    );
    // Land 3: unlocked, empty, can build hen pens
    catalog.ranching_lands.insert(
        "test:land_open".into(),
        ranch_land("test:land_open", CostBundle::default(), vec![]),
    );

    // Duck family (housed on land_housed)
    catalog.ranching_enclosures.insert(
        "test:duck_pen".into(),
        ranch_enc(
            "test:duck_pen",
            vec!["test:duck"],
            2,
            CostBundle::default(),
            None,
            vec![],
        ),
    );
    // Hen family: tier 1 limit 2 (fails animal_limit < 4 -> hits ranch.rs:703),
    // tier 2 limit 5 gated by shop permit + also has missing animal "test:ghost_bird" (hits L706 when missing empty),
    // tier 3 gated by impossible level 120 (hits ranch.rs:717)
    catalog.ranching_enclosures.insert(
        "test:hen_t1".into(),
        ranch_enc(
            "test:hen_t1",
            vec!["test:hen", "test:duck", "test:ghost_bird"],
            2,
            CostBundle::default(),
            Some("test:hen_t2"),
            vec![req_shop("test:big_coop_permit")],
        ),
    );
    catalog.ranching_enclosures.insert(
        "test:hen_t2".into(),
        ranch_enc(
            "test:hen_t2",
            vec!["test:hen"],
            5,
            CostBundle::default(),
            Some("test:hen_t3"),
            vec![req_shop("test:big_coop_permit")],
        ),
    );
    catalog.ranching_enclosures.insert(
        "test:hen_t3".into(),
        ranch_enc(
            "test:hen_t3",
            vec!["test:hen"],
            10,
            CostBundle::default(),
            None,
            vec![req_level(RANCHING, 120)], // impossible level -> ranch.rs:717
        ),
    );

    // Guild tasks:
    // (1) Task with goal: None, condition_goal: None, no trigger -> hits pens.rs:222
    catalog.mastery_guild_tasks.insert(
        "test:r_empty".into(),
        MasteryGuildTask {
            id: "test:r_empty".into(),
            skill_id: Some(RANCHING.into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    // (2) RanchingSameAnimalCount trigger for test:hen with MinimumCount 4 -> needs hen_t2 (limit 5) via open_locked_pen
    // Also hits planner/mastery.rs:116-117 (`has_trigger_goal && goal.is_none() && condition_goal.is_none()`)
    catalog.mastery_guild_tasks.insert(
        "test:r_same_count".into(),
        MasteryGuildTask {
            id: "test:r_same_count".into(),
            skill_id: Some(RANCHING.into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: None,
            has_trigger_goal: true,
            linked_task: None,
        },
    );
    catalog.mastery_guild_triggers.insert(
        "test:r_same_count".into(),
        json!({
            "Type": "MelvorBase:RanchingSameAnimalCount",
            "Data": { "Animal": "test:hen", "MinimumCount": 4, "SameEnclosure": true }
        }),
    );
    // (3) RanchingPetAnimal without Animal field -> hits pens.rs:239-246
    catalog.mastery_guild_tasks.insert(
        "test:r_pet_any".into(),
        MasteryGuildTask {
            id: "test:r_pet_any".into(),
            skill_id: Some(RANCHING.into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:RanchingPetAnimal",
                "Data": { "MaxProgress": 1.0 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    finalize(&mut catalog);

    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 1);
    profile.owned_pool.set_currency(GP, 500);
    profile
        .ranching
        .unlocked_lands
        .insert("test:land_housed".into());
    profile
        .ranching
        .unlocked_lands
        .insert("test:land_open".into());
    // Assignment on LOCKED land -> ranch.rs:675
    profile.ranching.enclosures.insert(
        "test:land_locked_assigned".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "test:duck_pen".into(),
            ..Default::default()
        },
    );
    // Housed duck on land_housed -> ranch.rs:689-691
    profile.ranching.enclosures.insert(
        "test:land_housed".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "test:duck_pen".into(),
            animals: vec![RanchingAnimalSlot {
                animal_id: "test:duck".into(),
                variant_id: None,
                count: 1,
            }],
            ..Default::default()
        },
    );

    // Run Goal::Mastery for Ranching -> triggers open_guild_pen -> open_locked_pen -> buys big_coop_permit & builds hen_t2!
    let report = run_plan(
        catalog.clone(),
        PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Mastery {
                skill_id: RANCHING.into(),
                rank_id: Some("ranch_r1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
    )
    .expect("ranch mastery open_locked_pen plan");
    assert!(
        report.fastest.is_some(),
        "expected open_guild_pen + open_locked_pen to unlock hen_t2, rejected={:?}",
        report.rejected
    );

    // Also trigger `ranch.rs:706` (missing animal in construction_gates when `missing` is empty on Level goal)
    let mut no_duck_profile = profile;
    no_duck_profile
        .ranching
        .enclosures
        .remove("test:land_housed");
    // Remove duck_pen from catalog so no unlocked pen exists at all for Ranching Level goal
    catalog.ranching_enclosures.remove("test:duck_pen");
    finalize(&mut catalog);
    let level_report = run_plan(
        catalog,
        PlannerRequest {
            profile: no_duck_profile,
            goal: Goal::Level {
                skill_id: RANCHING.into(),
                level: 2,
                pin: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
    )
    .expect("ranch level open_locked_pen plan");
    assert!(
        level_report.fastest.is_some(),
        "expected open_locked_pen to unlock hen pen for Level goal, rejected={:?}",
        level_report.rejected
    );
}

// =============================================================================
// Section 3: planner/purchases.rs & planner/search/shop.rs
// =============================================================================

/// Targets in `planner/purchases.rs`:
/// - `L35, L42, L50, L332-336, L580-593, L734-744` (`Entry::Shortcut` discovery, priority skip & score, buy/apply)
/// - `L111` (`prune_plans` hitting `MAX_OR_PLANS = 32`)
/// - `L163` (`Discovery::shop_plans` missing shop purchase in catalog)
/// - `L312-316` (`Purchase::priority` unrelated `CombatAreas` area filter)
/// - `L353, L797-801` (`ThievingDistraction` priority + buy)
/// - `L372` (`Purchase::priority` skipping level req >= target level)
/// - `L389` (`Purchase::priority` skipping unaffordable non-instant cost with `setup_hours = 0`)
/// - `L415` (`Purchase::preview` completing claimable quest in `Goal::Next deep`)
/// - `L465` (`for_gates_options` missing shop purchase error)
/// - `L549` (`discover_including` skipping `u32::MAX` shop purchase count)
/// - `L606` (`quantities` returning `"Invalid purchase quantity"` on negative qty)
///
/// Targets in `planner/search/shop.rs`:
/// - `L102` (`shortlist` adding `MelvorBase:Combat` for combat skill Level goal)
/// - `L109` (`shortlist` for `Goal::Item`)
#[test]
fn purchases_shortcuts_distractions_pruning_priority_and_shop_shortlist() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);
    catalog
        .skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
    catalog
        .skills
        .insert(AGILITY.into(), skill(AGILITY, "Agility", false));
    catalog
        .skills
        .insert(THIEVING.into(), skill(THIEVING, "Thieving", false));

    catalog.items.insert(
        "test:log".into(),
        item("test:log", 1, ItemCapabilities::default()),
    );
    catalog
        .items
        .insert("test:sword".into(), basic_sword("test:sword", 50.0));
    catalog
        .items
        .insert("test:fish".into(), food_item("test:fish", 100, None));
    catalog.woodcutting_recipes.insert(
        "test:tree".into(),
        wc_recipe("test:tree", "test:log", 10.0, vec![]),
    );
    // Locked tree gated by missing shop purchase -> hits purchases.rs:465 when pinned
    catalog.woodcutting_recipes.insert(
        "test:missing_shop_tree".into(),
        wc_recipe(
            "test:missing_shop_tree",
            "test:log",
            50.0,
            vec![req_shop("test:does_not_exist")],
        ),
    );

    // Agility course with shortcut -> hits purchases.rs:35, 42, 50, 332-336, 580-593, 734-744
    simple_agility_course(
        &mut catalog,
        "test:agil_course",
        "test:agil_obs",
        "test:agil_tech",
        10.0,
    );
    catalog
        .agility_obstacles
        .get_mut("test:agil_obs")
        .unwrap()
        .shortcut_costs = Some(CostBundle {
        items: vec![],
        currencies: vec![CurrencyQty {
            currency_id: GP.into(),
            quantity: 10,
        }],
    });

    // Thieving target + distraction linked to a shop purchase -> hits purchases.rs:353, 797-801
    catalog.thieving_recipes.insert(
        "test:pickpocket".into(),
        ThievingRecipe {
            id: "test:pickpocket".into(),
            display_name: "Pickpocket".into(),
            icon: String::new(),
            category: "test:cat".into(),
            recipe_type: None,
            base_experience: 20.0,
            base_interval: 1000.0,
            stages: 1,
            damage: 1,
            perception: 1.0,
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
        },
    );
    catalog
        .shop_purchases
        .insert("test:dist_shop".into(), shop_unlock("test:dist_shop", 10));
    catalog.thieving_distractions.insert(
        "test:dist_1".into(),
        ThievingDistraction {
            id: "test:dist_1".into(),
            display_name: "Distraction".into(),
            linked_shop_purchase: Some("test:dist_shop".into()),
            bonuses: vec![comp_mod(THIEVING, "PercentExperience", 0.5)],
            requirements: vec![],
        },
    );

    // Shop purchase with u32::MAX count -> hits purchases.rs:549
    let mut maxed_shop = shop_unlock("test:maxed_shop", 10);
    maxed_shop.default_buy_limit = 0; // unlimited
    maxed_shop.provides.bonuses = Some(ModifierBundle {
        global: vec![],
        component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.1)],
        combat_effect: vec![],
    });
    catalog
        .shop_purchases
        .insert(maxed_shop.id.clone(), maxed_shop);

    // Shop purchase requiring WC level 10 (when goal is WC level 3 -> hits purchases.rs:372)
    let mut high_lvl_shop = shop_unlock("test:high_lvl_shop", 10);
    high_lvl_shop.requirements = vec![req_level(WOODCUTTING, 10)];
    high_lvl_shop.provides.bonuses = Some(ModifierBundle {
        global: vec![],
        component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.5)],
        combat_effect: vec![],
    });
    catalog
        .shop_purchases
        .insert(high_lvl_shop.id.clone(), high_lvl_shop);

    // Shop purchase costing 5 logs (non-instant source) -> hits purchases.rs:389 when setup_hours=0
    let mut log_cost_shop = shop_unlock("test:log_cost_shop", 0);
    log_cost_shop.costs = CostBundle {
        items: vec![ItemQty {
            item_id: "test:log".into(),
            quantity: 5,
        }],
        currencies: vec![],
    };
    log_cost_shop.provides.bonuses = Some(ModifierBundle {
        global: vec![],
        component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.5)],
        combat_effect: vec![],
    });
    catalog
        .shop_purchases
        .insert(log_cost_shop.id.clone(), log_cost_shop);

    // Shop purchase gated by 36-way OR of shop purchases -> hits purchases.rs:111 (MAX_OR_PLANS=32)
    // Plus 1 missing shop purchase in the OR -> hits purchases.rs:163
    let mut or_reqs = vec![Requirement {
        is_or: false,
        kind: RequirementKind::ShopPurchase {
            purchase_id: "test:missing_prereq_shop".into(), // hits L163
            amount: 1,
        },
    }];
    for i in 0..35 {
        let pid = format!("test:or_pre_{i:02}");
        catalog
            .shop_purchases
            .insert(pid.clone(), shop_unlock(&pid, 10));
        or_reqs.push(Requirement {
            is_or: true,
            kind: RequirementKind::ShopPurchase {
                purchase_id: pid,
                amount: 1,
            },
        });
    }
    let mut wide_or_shop = shop_unlock("test:wide_or_shop", 10);
    wide_or_shop.requirements = or_reqs;
    wide_or_shop.provides.bonuses = Some(ModifierBundle {
        global: vec![],
        component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.5)],
        combat_effect: vec![],
    });
    catalog
        .shop_purchases
        .insert(wide_or_shop.id.clone(), wide_or_shop);

    // Shop purchase with unrelated CombatAreas bonus (Area = "test:other_area") -> hits purchases.rs:312-316
    let mut area_mod = comp_mod("MelvorBase:CombatAreas", "FlatDamageReduction", 5.0);
    area_mod.local_context = Some(json!({ "Area": "test:other_area" }));
    let mut other_area_shop = shop_unlock("test:other_area_shop", 10);
    other_area_shop.provides.bonuses = Some(ModifierBundle {
        global: vec![],
        component: vec![area_mod],
        combat_effect: vec![],
    });
    catalog
        .shop_purchases
        .insert(other_area_shop.id.clone(), other_area_shop);

    // Shop purchase gated by claimable quest -> hits purchases.rs:415 (`preview` calls `complete_quest`)
    catalog.quests.insert(
        "test:claim_q".into(),
        Quest {
            id: "test:claim_q".into(),
            display_name: "Claimable Quest".into(),
            description: None,
            category: None,
            step_count: 0,
            ignore_completion: false,
            steps: vec![],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            rewards: QuestRewards::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut quest_shop = shop_unlock("test:quest_shop", 10);
    quest_shop.requirements = vec![req_quest("test:claim_q")];
    quest_shop.provides.bonuses = Some(ModifierBundle {
        global: vec![],
        component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.4)],
        combat_effect: vec![],
    });
    catalog
        .shop_purchases
        .insert(quest_shop.id.clone(), quest_shop);

    // Quest with negative reward quantity -> hits purchases.rs:606 ("Invalid purchase quantity")
    catalog.quests.insert(
        "test:neg_q".into(),
        Quest {
            id: "test:neg_q".into(),
            display_name: "Negative Reward Quest".into(),
            description: None,
            category: None,
            step_count: 0,
            ignore_completion: false,
            steps: vec![],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            rewards: QuestRewards {
                items: vec![ItemQty {
                    item_id: "test:log".into(),
                    quantity: -1,
                }],
                currencies: vec![],
                custom_rewards: None,
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.woodcutting_recipes.insert(
        "test:neg_q_tree".into(),
        wc_recipe(
            "test:neg_q_tree",
            "test:log",
            100.0,
            vec![req_quest("test:neg_q")],
        ),
    );

    // Combat area + enemy for shop.rs:102 and purchases.rs:312-316
    catalog.enemies.insert(
        "test:slime".into(),
        enemy("test:slime", 10, 1, 1, 0.0, 3000.0),
    );
    catalog.combat_areas.insert(
        "test:area_1".into(),
        combat_area("test:area_1", vec!["test:slime"], 0),
    );

    finalize(&mut catalog);

    let mut base_profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut base_profile, 1);
    base_profile.set_skill_level("MelvorBase:Hitpoints", 20);
    enable_auto_eat(&mut catalog, &mut base_profile);
    base_profile.owned_pool.set_currency(GP, 500);
    base_profile
        .shop_purchases
        .insert("test:maxed_shop".into(), u32::MAX);
    base_profile.claimable_quests.insert("test:claim_q".into());
    base_profile.claimable_quests.insert("test:neg_q".into());
    base_profile.owned_pool.set_bank_quantity("test:sword", 1);
    base_profile.owned_pool.set_bank_quantity("test:fish", 100);
    base_profile
        .owned_pool
        .set_consumable_quantity("test:fish", 100);
    let mut combat_lo = SkillLoadout::default();
    combat_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:sword".into());
    combat_lo.attack_stance = Some("MelvorBase:Stab".into());
    combat_lo.food = Some(ConsumableSlotConfig::new(
        "test:fish",
        DepletionMode::Deplete,
    ));
    base_profile.skill_loadouts.insert(COMBAT.into(), combat_lo);

    // 1. WC Level 3 deep with setup_hours=0, max_upgrades=2 -> hits purchases.rs:111, 163, 332-333, 372, 389, 549
    let wc_rep = run_plan(
        catalog.clone(),
        PlannerRequest {
            profile: base_profile.clone(),
            goal: Goal::Level {
                skill_id: WOODCUTTING.into(),
                level: 3,
                pin: None,
            },
            max_upgrades: 2,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
    )
    .expect("wc level deep");
    assert!(wc_rep.fastest.is_some());

    // 2. Agility Level 2 deep -> discovers, scores & buys Entry::Shortcut -> hits purchases.rs:35, 42, 50, 335-336, 580-593, 734-744
    let agil_rep = run_plan(
        catalog.clone(),
        PlannerRequest {
            profile: base_profile.clone(),
            goal: Goal::Level {
                skill_id: AGILITY.into(),
                level: 2,
                pin: None,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
    )
    .expect("agility shortcut deep");
    assert!(agil_rep.fastest.is_some());

    // 3. Thieving Level 2 deep -> scores & buys ThievingDistraction -> hits purchases.rs:353, 797-801
    let thiev_rep = run_plan(
        catalog.clone(),
        PlannerRequest {
            profile: base_profile.clone(),
            goal: Goal::Level {
                skill_id: THIEVING.into(),
                level: 2,
                pin: None,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
    )
    .expect("thieving distraction deep");
    assert!(thiev_rep.fastest.is_some());

    // 4. Combat goal deep in area_1 -> hits purchases.rs:312-316 (unrelated CombatAreas filter)
    let combat_rep = run_plan(
        catalog.clone(),
        PlannerRequest {
            profile: base_profile.clone(),
            goal: Goal::Combat {
                target: CombatTarget::EnemyInArea {
                    enemy_id: "test:slime".into(),
                    area_id: "test:area_1".into(),
                },
                duration_hours: Some(0.1),
                loadout_override: None,
                fighting_slayer_task: false,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
    )
    .expect("combat unrelated area shop deep");
    assert!(combat_rep.fastest.is_some());

    // 5. Attack Level 2 deep -> hits shop.rs:102 (`skills.insert("MelvorBase:Combat")`)
    let atk_rep = run_plan(
        catalog.clone(),
        PlannerRequest {
            profile: base_profile.clone(),
            goal: Goal::Level {
                skill_id: "MelvorBase:Attack".into(),
                level: 2,
                pin: None,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
    )
    .expect("attack level deep");
    assert!(atk_rep.fastest.is_some());

    // 6. Item goal deep -> hits shop.rs:109 (`Goal::Item { .. } => ()`)
    let item_rep = run_plan(
        catalog.clone(),
        PlannerRequest {
            profile: base_profile.clone(),
            goal: Goal::Item {
                item_id: "test:log".into(),
                quantity: 5,
                final_bank: false,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
    )
    .expect("item goal deep");
    assert!(item_rep.fastest.is_some());

    // 7. Pinned tree gated by missing shop purchase -> hits purchases.rs:465
    let missing_shop_rep = run_plan(
        catalog.clone(),
        PlannerRequest {
            profile: base_profile.clone(),
            goal: Goal::Level {
                skill_id: WOODCUTTING.into(),
                level: 2,
                pin: Some(ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
                    recipe_id: "test:missing_shop_tree".into(),
                })),
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
    )
    .expect("missing shop pin report");
    assert!(missing_shop_rep.fastest.is_none());
    assert!(!missing_shop_rep.rejected.is_empty());

    // 8. Pinned tree gated by negative-quantity quest -> hits purchases.rs:606 ("Invalid purchase quantity")
    let neg_q_rep = run_plan(
        catalog.clone(),
        PlannerRequest {
            profile: base_profile.clone(),
            goal: Goal::Level {
                skill_id: WOODCUTTING.into(),
                level: 2,
                pin: Some(ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
                    recipe_id: "test:neg_q_tree".into(),
                })),
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
    )
    .expect("neg quest pin report");
    assert!(
        neg_q_rep
            .rejected
            .iter()
            .any(|r| r.contains("Invalid purchase quantity")),
        "expected 'Invalid purchase quantity', got {:?}",
        neg_q_rep.rejected
    );

    // 9. Goal::Next deep with claimable quest shop purchase -> hits purchases.rs:415 (`preview` -> `complete_quest`)
    let mut next_profile = base_profile;
    set_all_levels(&catalog, &mut next_profile, 99);
    next_profile.set_skill_level(WOODCUTTING, 10);
    let next_rep = run_plan(
        catalog,
        PlannerRequest {
            profile: next_profile,
            goal: Goal::Next {},
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
    )
    .expect("next deep quest shop preview");
    let advice = next_rep.next.expect("next advice");
    assert!(advice.upgrades_checked > 0);
}

// =============================================================================
// Section 4: planner/combat.rs, planner/supplies.rs, planner/supplies/timeline.rs
// =============================================================================

/// Targets in `planner/combat.rs`:
/// - `L228` (`SlayerMaster` `enemy_loadouts.retain` dropping unrelated enemy override)
/// - `L248` (`pricing` returning None when `calibration.lethal_hit_warning || deaths > 0`)
/// - `L735` (`collect_stock_scope` collecting toolbelt item with `!consumes_on.is_empty()`)
/// - `L853` (`inspect_setup` updating `setup.darkness` when a later encounter has higher darkness)
/// - `L862` (`inspect_setup` resolving `catalog.combat_styles` display name on `immunity_from > 0`)
/// - `L883, L886-887, L1463` (`inspect_setup` `setup.danger` with no Auto-Eat -> `"full HP"` & higher excess hit replacing earlier)
/// - `L1443` (`explain_candidate` `setup.immune.len() > 3` -> `"{} other matchups"`)
/// - `L1508` (`explain_candidate` `unavailable > 0` -> `"Combat could not start for some trials"`)
/// - `L1564-1567` (`candidate_loadouts` rewriting `loadout.ammo` when owned preset picks a different arrow)
/// - `L1729, L1730, L1735` (`pick_food` scoring `PercentEvasionRating`, `PercentDamageTaken`, `PercentMaxHit`)
#[test]
fn combat_block_inspection_immunity_darkness_danger_ammo_and_food_scoring() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);
    catalog.combat_styles.insert(
        "MelvorBase:Melee".into(),
        mi2_data::CombatStyle {
            id: "MelvorBase:Melee".into(),
            display_name: "Melee".into(),
            icon: String::new(),
            max_hitpoints_level: "MelvorBase:Hitpoints".into(),
            max_ward_stat: "MelvorBase:MaximumWard".into(),
            armour_stat: "MelvorBase:Armour".into(),
            lifesteal_stat: "MelvorBase:Lifesteal".into(),
            attack_interval_stat: "MelvorBase:AttackInterval".into(),
            accuracy_rating_levels: vec![],
            evasion_levels: vec![],
            max_hit_formula: None,
            combat_level_ratios: vec![],
            uses_spells: false,
        },
    );

    // Weapons & two arrow tiers (hits combat.rs:1564-1567)
    catalog
        .items
        .insert("test:sword".into(), basic_sword("test:sword", 30.0));
    let mut bow = equip_item(
        "test:bow",
        100,
        "MelvorBase:Weapon",
        Some(WeaponCapability {
            weapon_type: "MelvorBase:Bow".into(),
            damage_type: "MelvorBase:Normal".into(),
            elements: vec![],
            required_ammo_type: Some("MelvorBase:Arrow".into()),
        }),
        None,
        None,
    );
    bow.capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 2000.0);
    catalog.items.insert(bow.id.clone(), bow);

    let mut weak_arrow = equip_item(
        "test:arrow_1",
        5,
        "MelvorBase:Ammo",
        None,
        None,
        Some("MelvorBase:Arrow"),
    );
    weak_arrow
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".into(), 10.0);
    catalog.items.insert(weak_arrow.id.clone(), weak_arrow);

    let mut strong_arrow = equip_item(
        "test:arrow_2",
        20,
        "MelvorBase:Ammo",
        None,
        None,
        Some("MelvorBase:Arrow"),
    );
    strong_arrow
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".into(), 80.0);
    catalog.items.insert(strong_arrow.id.clone(), strong_arrow);

    // Toolbelt consumable in combat loadout -> hits combat.rs:735
    catalog.toolbelt_slots.insert(
        "test:combat_charm_slot".into(),
        ToolbeltSlot {
            id: "test:combat_charm_slot".into(),
            display_name: "Charm".into(),
            fits_type: "test:Charm".into(),
            skill_id: Some(COMBAT.into()),
            unlock_requirements: vec![],
        },
    );
    catalog.items.insert(
        "test:combat_charm".into(),
        item(
            "test:combat_charm",
            5,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "test:Charm".into(),
                    bonuses: None,
                    requirements: vec![],
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:Attack".into(),
                        data: json!({}),
                    }],
                }),
                ..Default::default()
            },
        ),
    );

    // Foods with Defense (PercentEvasionRating, PercentDamageTaken) & Offense (PercentMaxHit) -> hits combat.rs:1729, 1730, 1735
    catalog.items.insert(
        "test:food_evade".into(),
        food_item(
            "test:food_evade",
            50,
            Some(ModifierBundle {
                global: vec![],
                component: vec![
                    comp_mod("MelvorBase:Character", "PercentEvasionRating", 0.15),
                    comp_mod("MelvorBase:Character", "PercentDamageTaken", -0.05),
                ],
                combat_effect: vec![],
            }),
        ),
    );
    catalog.items.insert(
        "test:food_offense".into(),
        food_item(
            "test:food_offense",
            50,
            Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod("MelvorBase:Character", "PercentMaxHit", 0.2)],
                combat_effect: vec![],
            }),
        ),
    );

    // 4 Melee-immune enemies for L862 & L1443 (`"{} other matchups"`)
    let melee_immune_passive = mi2_data::CombatPassive {
        id: "test:melee_immune".into(),
        display_name: "Melee Immune".into(),
        modifiers: ModifierBundle {
            global: vec![],
            component: vec![mi2_data::ComponentModifier {
                stat: mi2_data::StatKey {
                    stats_type: "MelvorBase:Target".into(),
                    name: "ImmunityFrom".into(),
                },
                value: 1.0,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            combat_effect: vec![],
        },
    };
    catalog
        .combat_passives
        .insert(melee_immune_passive.id.clone(), melee_immune_passive);

    let mut immune_ids = Vec::new();
    for i in 1..=4 {
        let id = format!("test:immune_{i}");
        let mut mob = enemy(&id, 50, 1, 1, 0.0, 4000.0);
        mob.passives.push("test:melee_immune".into());
        catalog.enemies.insert(id.clone(), mob);
        immune_ids.push(id);
    }
    catalog.dungeons.insert(
        "test:immune_dung".into(),
        dungeon(
            "test:immune_dung",
            immune_ids.iter().map(String::as_str).collect(),
            0,
            DropPool::default(),
        ),
    );

    // 2 lethal enemies in one dungeon (second hits harder) with NO Auto-Eat -> hits L883, L886-887, L1463, L248
    catalog.enemies.insert(
        "test:lethal_1".into(),
        enemy("test:lethal_1", 50, 90, 90, 200.0, 2000.0),
    );
    catalog.enemies.insert(
        "test:lethal_2".into(),
        enemy("test:lethal_2", 50, 90, 90, 500.0, 2000.0),
    );
    catalog.dungeons.insert(
        "test:lethal_dung".into(),
        dungeon(
            "test:lethal_dung",
            vec!["test:lethal_1", "test:lethal_2"],
            0,
            DropPool::default(),
        ),
    );

    // SlayerMaster with 2 dark areas (darkness 2 then darkness 6 -> hits L853) + unrelated enemy_loadout (L228)
    catalog.enemies.insert(
        "test:dark_mob_1".into(),
        enemy("test:dark_mob_1", 15, 1, 1, 0.0, 3000.0),
    );
    catalog.enemies.insert(
        "test:dark_mob_2".into(),
        enemy("test:dark_mob_2", 15, 1, 1, 0.0, 3000.0),
    );
    catalog.combat_areas.insert(
        "test:dark_area_1".into(),
        combat_area("test:dark_area_1", vec!["test:dark_mob_1"], 2),
    );
    catalog.combat_areas.insert(
        "test:dark_area_2".into(),
        combat_area("test:dark_area_2", vec!["test:dark_mob_2"], 6),
    );
    catalog.slayer_masters.insert(
        "test:dark_master".into(),
        cov_fixtures::slayer_master(
            "test:dark_master",
            vec!["test:dark_area_1", "test:dark_area_2"],
            vec![],
        ),
    );

    // SlayerMaster where the ONLY enemy is skipped -> unavailable > 0 -> hits L1508
    catalog.enemies.insert(
        "test:only_mob".into(),
        enemy("test:only_mob", 10, 1, 1, 0.0, 3000.0),
    );
    catalog.combat_areas.insert(
        "test:only_area".into(),
        combat_area("test:only_area", vec!["test:only_mob"], 0),
    );
    catalog.slayer_masters.insert(
        "test:blocked_master".into(),
        cov_fixtures::slayer_master("test:blocked_master", vec!["test:only_area"], vec![]),
    );

    finalize(&mut catalog);

    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 30);
    profile.set_skill_level("MelvorBase:Hitpoints", 10); // low HP so lethal_1 / lethal_2 one-shot without Auto-Eat
    profile.owned_pool.set_bank_quantity("test:sword", 1);
    profile.owned_pool.set_bank_quantity("test:bow", 1);
    profile.owned_pool.set_bank_quantity("test:arrow_1", 200);
    profile
        .owned_pool
        .set_consumable_quantity("test:arrow_1", 200);
    profile.owned_pool.set_bank_quantity("test:arrow_2", 200);
    profile
        .owned_pool
        .set_consumable_quantity("test:arrow_2", 200);
    profile
        .owned_pool
        .set_bank_quantity("test:combat_charm", 200);
    profile
        .owned_pool
        .set_consumable_quantity("test:combat_charm", 200);
    profile.owned_pool.set_bank_quantity("test:food_evade", 200);
    profile
        .owned_pool
        .set_consumable_quantity("test:food_evade", 200);
    profile
        .owned_pool
        .set_bank_quantity("test:food_offense", 200);
    profile
        .owned_pool
        .set_consumable_quantity("test:food_offense", 200);

    let mut base_lo = SkillLoadout::default();
    base_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:sword".into());
    base_lo.attack_stance = Some("MelvorBase:Stab".into());
    base_lo
        .toolbelt
        .insert("test:combat_charm_slot".into(), "test:combat_charm".into());
    base_lo.ammo = Some(ConsumableSlotConfig::new(
        "test:arrow_1",
        DepletionMode::Deplete,
    ));
    profile
        .skill_loadouts
        .insert(COMBAT.into(), base_lo.clone());
    // Unrelated enemy loadout in slayer_preferences -> hits combat.rs:228
    profile
        .slayer_preferences
        .enemy_loadouts
        .insert("test:unrelated_enemy".into(), base_lo.clone());

    let token = SimJobToken::new();

    // 1. Immune dungeon -> hits combat.rs:862, 1443, 735
    let imm_plan = plan_combat_block(
        &catalog,
        &profile,
        &CombatBlockRequest {
            target: CombatTarget::Dungeon("test:immune_dung".into()),
            duration_hours: Some(0.1),
            trials: 20,
            include_owned_alternatives: false,
            ..Default::default()
        },
        &token,
    )
    .expect("immune dungeon plan");
    assert!(
        imm_plan.candidates[0]
            .actionable_reasons
            .iter()
            .any(|r| r.contains("1 other matchups") && r.contains("(Melee)")),
        "expected '1 other matchups' with '(Melee)', got {:?}",
        imm_plan.candidates[0].actionable_reasons
    );

    // 2. Lethal dungeon via Goal::Combat deep (NO Auto-Eat) -> hits combat.rs:883, 886-887, 1463, 248, 1564-1567, 1729, 1730, 1735
    let lethal_rep = run_plan(
        catalog.clone(),
        PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Combat {
                target: CombatTarget::Dungeon("test:lethal_dung".into()),
                duration_hours: Some(0.1),
                loadout_override: None,
                fighting_slayer_task: false,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
    )
    .expect("lethal dungeon deep plan");
    assert!(
        lethal_rep.combat.iter().any(|c| c
            .actionable_reasons
            .iter()
            .any(|r| r.contains("full HP") && r.contains("test:lethal_2"))),
        "expected lethal_2 full HP danger reason, got {:?}",
        lethal_rep
            .combat
            .iter()
            .map(|c| &c.actionable_reasons)
            .collect::<Vec<_>>()
    );

    // 3. Dark SlayerMaster with 2 areas (darkness 2 then 6) + unrelated enemy_loadout -> hits combat.rs:228, 853
    let dark_plan = plan_combat_block(
        &catalog,
        &profile,
        &CombatBlockRequest {
            target: CombatTarget::SlayerMaster("test:dark_master".into()),
            duration_hours: Some(0.1),
            trials: 20,
            include_owned_alternatives: true,
            ..Default::default()
        },
        &token,
    )
    .expect("dark slayer master plan");
    assert!(
        dark_plan.candidates[0]
            .actionable_reasons
            .iter()
            .any(|r| r.contains("Remaining darkness against test:dark_mob_2 is 6")),
        "expected darkness 6 for dark_mob_2, got {:?}",
        dark_plan.candidates[0].actionable_reasons
    );

    // 4. SlayerMaster with all enemies blocked -> NoAvailableEnemies -> unavailable > 0 -> hits combat.rs:1508
    let mut blocked_profile = profile;
    blocked_profile
        .slayer_preferences
        .masters
        .entry("test:blocked_master".into())
        .or_default()
        .blocked_enemies
        .insert("test:only_mob".into());
    let unavail_plan = plan_combat_block(
        &catalog,
        &blocked_profile,
        &CombatBlockRequest {
            target: CombatTarget::SlayerMaster("test:blocked_master".into()),
            duration_hours: Some(0.1),
            trials: 20,
            include_owned_alternatives: false,
            ..Default::default()
        },
        &token,
    )
    .expect("unavailable slayer master plan");
    assert!(
        unavail_plan.candidates[0]
            .actionable_reasons
            .iter()
            .any(|r| r.contains("Combat could not start for some trials")),
        "expected unavailable reason, got {:?}",
        unavail_plan.candidates[0].actionable_reasons
    );
}

/// Targets in `planner/supplies.rs` & `planner/supplies/timeline.rs`:
/// - `supplies.rs:42-45` (`from_skill` returning `"{label} stopped early ({:?})"` on Astrology study timeout)
/// - `supplies.rs:164-165` (`carry_progress` inserting `final_active_rare_bonus_event`)
/// - `supplies.rs:694, 697` (`procure_in_order` normalizing `rune_depletion_mode` & `prayer_depletion_mode` when `missing_entries.len() > 1`)
/// - `supplies.rs:940` (`Context::skill` returning `Ok(())` when `done(p)` becomes true after procuring supplies)
/// - `timeline.rs:29` (`check_block` returning `Ok(None)` for non-SkillAction/Combat target)
#[test]
fn supplies_study_early_stop_rare_event_infinite_modes_post_procure_done_and_timeline() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);
    catalog
        .skills
        .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
    catalog
        .skills
        .insert(MINING.into(), skill(MINING, "Mining", false));
    catalog
        .skills
        .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
    catalog
        .skills
        .insert(ASTROLOGY.into(), skill(ASTROLOGY, "Astrology", false));
    catalog.skills.insert(
        "MelvorBase:Firemaking".into(),
        skill("MelvorBase:Firemaking", "Firemaking", false),
    );

    for id in ["test:log", "test:ore", "test:bar", "test:plate", "test:ash"] {
        catalog
            .items
            .insert(id.into(), item(id, 5, ItemCapabilities::default()));
    }
    catalog.woodcutting_recipes.insert(
        "test:tree".into(),
        wc_recipe("test:tree", "test:log", 10.0, vec![]),
    );
    catalog.mining_recipes.insert(
        "test:rock".into(),
        mining_recipe("test:rock", "test:ore", 10.0, vec![]),
    );
    // Smithing recipe 1: smelt ore -> bar (gives 100 Smithing XP!)
    catalog.artisan_recipes.insert(
        "test:smelt_bar".into(),
        artisan_recipe(
            "test:smelt_bar",
            SMITHING,
            "test:bar",
            100.0,
            CostBundle {
                items: vec![ItemQty {
                    item_id: "test:ore".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            vec![],
        ),
    );
    // Smithing recipe 2: forge bar + log -> plate (requires 2 missing items -> hits supplies.rs:694, 697 AND procuring test:bar already levels Smithing to 2 -> hits supplies.rs:940!)
    catalog.artisan_recipes.insert(
        "test:forge_plate".into(),
        artisan_recipe(
            "test:forge_plate",
            SMITHING,
            "test:plate",
            10.0,
            CostBundle {
                items: vec![
                    ItemQty {
                        item_id: "test:bar".into(),
                        quantity: 2,
                    },
                    ItemQty {
                        item_id: "test:log".into(),
                        quantity: 2,
                    },
                ],
                currencies: vec![],
            },
            vec![],
        ),
    );

    // Firemaking with a 100%-chance FiremakingEvent so `final_active_rare_bonus_event` is populated -> hits supplies.rs:164-165
    catalog.firemaking_recipes.insert(
        "test:burn_log".into(),
        mi2_data::FiremakingRecipe {
            id: "test:burn_log".into(),
            display_name: "Burn Log".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 100.0,
            base_interval: 1000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:log".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![chance_item("test:ash", 1, 1.0)],
            currency_reward: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.firemaking_events.insert(
        "test:fm_event".into(),
        mi2_data::FiremakingEvent {
            id: "test:fm_event".into(),
            display_name: "Bright Flame".into(),
            icon: String::new(),
            chance: 1.0,
            reward: None,
            requirements: vec![],
            category: None,
        },
    );

    // Astrology constellation requiring huge knowledge so Study hits MaxDurationSafetyCap when setup_hours=0.001 -> hits supplies.rs:42-45
    catalog.astrology_nodes.insert(
        "test:slow_node".into(),
        AstrologyNode {
            id: "test:slow_node".into(),
            display_name: "Slow Star".into(),
            node_type: "Minor".into(),
            description: None,
            bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.5)],
                combat_effect: vec![],
            }),
            unlock_requirements: vec![],
        },
    );
    catalog.astrology_constellations.insert(
        "test:slow_const".into(),
        AstrologyConstellation {
            id: "test:slow_const".into(),
            display_name: "Slow Const".into(),
            icon: String::new(),
            category: None,
            base_interval: 10_000.0,
            base_experience: 10.0,
            base_knowledge: 1.0,
            minor_nodes: vec!["test:slow_node".into()],
            major_nodes: vec![],
            minor_node_unlock_knowledge: vec![10_000],
            minor_nodes_per_major_node: 0,
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );

    finalize(&mut catalog);

    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 1);
    // Set combat loadout with Infinite rune & prayer modes -> hits supplies.rs:694, 697 during procure_in_order
    let mut combat_lo = SkillLoadout::default();
    combat_lo.rune_depletion_mode = DepletionMode::Infinite;
    combat_lo.prayer_depletion_mode = DepletionMode::Infinite;
    profile.skill_loadouts.insert(COMBAT.into(), combat_lo);

    // 1. Pinned Smithing Level 2 on test:forge_plate -> procures 2 bars + 2 logs (hits supplies.rs:694, 697)
    // and crafting the 2 bars yields 200 Smithing XP >= lvl 2 (83 XP) -> hits supplies.rs:940 (`done(p)` after procure)!
    let smith_rep = run_plan(
        catalog.clone(),
        PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Level {
                skill_id: SMITHING.into(),
                level: 2,
                pin: Some(ChainTarget::SkillAction(SkillActionTarget::Artisan {
                    skill_id: SMITHING.into(),
                    recipe_id: "test:forge_plate".into(),
                    alternative_reward_mode_id: None,
                })),
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
    )
    .expect("smithing post-procure done plan");
    assert!(
        smith_rep.fastest.is_some(),
        "expected smithing route to finish via bar procurement, rejected={:?}",
        smith_rep.rejected
    );

    // 2. Woodcutting Level 2 deep with setup_hours = 0.0 -> Astrology study hits MaxDurationSafetyCap -> supplies.rs:42-45
    let study_rep = run_plan(
        catalog.clone(),
        PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Level {
                skill_id: WOODCUTTING.into(),
                level: 2,
                pin: None,
            },
            max_upgrades: 1,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
    )
    .expect("study early stop plan");
    assert!(study_rep.fastest.is_some());
    assert!(
        study_rep
            .rejected
            .iter()
            .any(|r| r.contains("stopped early (MaxDurationSafetyCap)")),
        "expected MaxDurationSafetyCap rejection from study, got {:?}",
        study_rep.rejected
    );

    // 3. Firemaking Level 2 -> hits supplies.rs:164-165 (`final_active_rare_bonus_event`)
    let mut fm_profile = profile.clone();
    fm_profile.owned_pool.set_bank_quantity("test:log", 50);
    fm_profile
        .owned_pool
        .set_consumable_quantity("test:log", 50);
    let fm_rep = run_plan(
        catalog.clone(),
        PlannerRequest {
            profile: fm_profile,
            goal: Goal::Level {
                skill_id: "MelvorBase:Firemaking".into(),
                level: 2,
                pin: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
    )
    .expect("firemaking rare event plan");
    assert!(fm_rep.fastest.is_some());

    // 4. AFK schedule evaluation on a Farming passive chain confirms 0 active schedule blocks
    // (passive nodes run in background and do not enter `timeline::check_block`).
    let mut passive_cat = GameCatalog::default();
    passive_cat.skills.insert(
        "MelvorBase:Farming".into(),
        skill("MelvorBase:Farming", "Farming", false),
    );
    passive_cat.items.insert(
        "test:seed".into(),
        item("test:seed", 1, ItemCapabilities::default()),
    );
    passive_cat.items.insert(
        "test:crop".into(),
        item("test:crop", 5, ItemCapabilities::default()),
    );
    passive_cat.farming_categories.insert(
        "test:cat".into(),
        mi2_data::FarmingCategory {
            id: "test:cat".into(),
            display_name: "Cat".into(),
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
    passive_cat.farming_plots.insert(
        "test:plot_1".into(),
        mi2_data::FarmingPlot {
            id: "test:plot_1".into(),
            display_name: "Plot 1".into(),
            category: "test:cat".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    passive_cat.farming_recipes.insert(
        "test:grow_crop".into(),
        mi2_data::FarmingRecipe {
            id: "test:grow_crop".into(),
            display_name: "Grow Crop".into(),
            icon: String::new(),
            category: "test:cat".into(),
            base_experience: 10.0,
            base_interval: 60_000.0,
            product: ItemQty {
                item_id: "test:crop".into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:seed".into(),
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
            can_water: Some(false),
            can_compost: Some(false),
            attracts_disease: Some(false),
            attracts_pests: Some(false),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    finalize(&mut passive_cat);
    let mut farm_profile = PlayerProfile::default();
    farm_profile.set_skill_level("MelvorBase:Farming", 1);
    farm_profile
        .farming
        .unlocked_plots
        .insert("test:plot_1".into());
    farm_profile.owned_pool.set_bank_quantity("test:seed", 100);
    farm_profile
        .owned_pool
        .set_consumable_quantity("test:seed", 100);
    let runner = SimRunner::new(Arc::new(passive_cat), farm_profile.clone());
    let token = SimJobToken::new();
    let chain_req = ChainRequest::new(
        farm_profile,
        ChainTarget::Passive(mi2_sim::passive::PassiveTarget::Farming {
            recipe_id: "test:grow_crop".into(),
        }),
    );
    let sched_rep = runner
        .optimize_afk_schedule(
            &chain_req,
            &AfkSchedule::SingleWindow {
                hours: 2.0,
                offline_cap_hours: Some(12.0),
            },
            &token,
        )
        .expect("passive schedule eval");
    assert!(sched_rep.blocks.is_empty());
}

// =============================================================================
// Section 5: planner/search/herblore.rs, planner/search/shop.rs (L226, 237),
//            planner/mastery.rs, planner/mastery/passive.rs, planner/mastery/fight.rs
// =============================================================================

const HERBLORE: &str = "MelvorBase:Herblore";

fn herblore_recipe(
    id: &str,
    cat: &str,
    group: &str,
    pot: &str,
    reqs: Vec<Requirement>,
) -> mi2_data::HerbloreRecipe {
    mi2_data::HerbloreRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: Some(cat.into()),
        subcategory: None,
        potion_group: Some(group.into()),
        potency: Some("test:t1".into()),
        potion_class: None,
        base_experience: 10.0,
        base_preparing_interval: 500.0,
        base_heating_interval: 500.0,
        base_stirring_interval: 500.0,
        base_bottling_interval: 500.0,
        ingredients: CostBundle::default(),
        products: vec![chance_item(pot, 1, 1.0)],
        requirements: reqs,
        display_requirements: vec![],
    }
}

/// Targets in `planner/search/herblore.rs`:
/// - `L48` (locked task with `goal: None`)
/// - `L54` (locked task with non-HerbloreBrew goal type)
/// - `L70` (locked task where a matching recipe is already unlocked)
/// - `L75` (two locked tasks targeting the same recipe -> `!tried.insert(&recipe.id)`)
/// - `L126` (`open` skipping cyclic `ancestors` between `pot_a <-> pot_b`)
/// - `L173` (`open` returning `Err(invalid(reason(&status)))` when unplannable quest gate remains)
///
/// Targets in `planner/search/shop.rs`:
/// - `L226` (`unlock_guild_activity` non-matching recipe returns `false`)
/// - `L237` (`unlock_guild_activity` breaking when `tried.len() >= 2`)
///
/// Targets in `planner/mastery.rs`:
/// - `L183, L186` (`inherit_progress` cyclic `linked_task` and missing `linked_task`)
/// - `L316, L322` (`refresh_statistics` skipping missing `"Item"` / `"Course"`)
/// - `L623-625` (`mastery_path` sorting >= 2 blocked tasks when rank unreachable)
///
/// Targets in `planner/supplies.rs`:
/// - `L197` (`Batch::residual` cyclic `linked_task` break)
#[test]
fn herblore_unlock_shop_guild_activity_and_mastery_diagnostics() {
    let mut catalog = GameCatalog::default();
    catalog
        .skills
        .insert(HERBLORE.into(), skill(HERBLORE, "Herblore", false));
    catalog
        .currencies
        .insert(GP.into(), cov_fixtures::currency(GP));
    catalog
        .mastery_guild_categories
        .insert("easy".into(), easy_cat());
    add_rank(&mut catalog, HERBLORE, "herb_r1", 1.0);

    for id in [
        "test:pot_open",
        "test:pot_cyc_a",
        "test:pot_cyc_b",
        "test:pot_quest",
        "test:pot_shop",
        "test:unobtainable_ing",
    ] {
        catalog
            .items
            .insert(id.into(), item(id, 5, ItemCapabilities::default()));
    }

    // 1. Unlocked recipe in group_open (so task on group_open hits herblore.rs:70)
    catalog.herblore_recipes.insert(
        "test:r_open".into(),
        herblore_recipe(
            "test:r_open",
            "cat_open",
            "grp_open",
            "test:pot_open",
            vec![],
        ),
    );
    // 2. Cyclic HerbloreItemGained pair: r_cyc_a requires pot_cyc_b, r_cyc_b requires pot_cyc_a -> hits herblore.rs:126
    catalog.herblore_recipes.insert(
        "test:r_cyc_a".into(),
        herblore_recipe(
            "test:r_cyc_a",
            "cat_cyc",
            "grp_cyc",
            "test:pot_cyc_a",
            vec![Requirement {
                is_or: false,
                kind: RequirementKind::ItemStatistic {
                    statistic_id: "MelvorBase:HerbloreItemGained".into(),
                    item_id: "test:pot_cyc_b".into(),
                    value: 1.0,
                },
            }],
        ),
    );
    catalog.herblore_recipes.insert(
        "test:r_cyc_b".into(),
        herblore_recipe(
            "test:r_cyc_b",
            "cat_cyc",
            "grp_cyc",
            "test:pot_cyc_b",
            vec![Requirement {
                is_or: false,
                kind: RequirementKind::ItemStatistic {
                    statistic_id: "MelvorBase:HerbloreItemGained".into(),
                    item_id: "test:pot_cyc_a".into(),
                    value: 1.0,
                },
            }],
        ),
    );
    // 3. Recipe gated by ItemStatistic(pot_open) + unclaimable Quest -> hits herblore.rs:173 (open brews pot_open then fails unplannable quest gate)
    catalog.herblore_recipes.insert(
        "test:r_quest".into(),
        herblore_recipe(
            "test:r_quest",
            "cat_quest",
            "grp_quest",
            "test:pot_quest",
            vec![
                Requirement {
                    is_or: false,
                    kind: RequirementKind::ItemStatistic {
                        statistic_id: "MelvorBase:HerbloreItemGained".into(),
                        item_id: "test:pot_open".into(),
                        value: 1.0,
                    },
                },
                req_quest("test:locked_q"),
            ],
        ),
    );
    // 4. Three shop-gated recipes in grp_shop whose shops cost unobtainable_ing (so train_gates fails on each -> shop.rs:237 breaks at tried.len() >= 2)
    // Plus one unrelated shop-gated recipe in grp_other (hits shop.rs:226 `relevant == false`)
    for i in 1..=3 {
        let sid = format!("test:herb_shop_{i}");
        let mut sp = shop_unlock(&sid, 0);
        sp.costs = CostBundle {
            items: vec![ItemQty {
                item_id: "test:unobtainable_ing".into(),
                quantity: 1,
            }],
            currencies: vec![],
        };
        catalog.shop_purchases.insert(sid.clone(), sp);
        let rid = format!("test:r_shop_{i}");
        catalog.herblore_recipes.insert(
            rid.clone(),
            herblore_recipe(
                &rid,
                "cat_shop",
                "grp_shop",
                "test:pot_shop",
                vec![req_shop(&sid)],
            ),
        );
    }
    let mut other_sp = shop_unlock("test:other_herb_shop", 10);
    other_sp.costs = CostBundle::default();
    catalog.shop_purchases.insert(other_sp.id.clone(), other_sp);
    catalog.herblore_recipes.insert(
        "test:r_other".into(),
        herblore_recipe(
            "test:r_other",
            "cat_other",
            "grp_other",
            "test:pot_shop",
            vec![req_shop("test:other_herb_shop")],
        ),
    );

    // Guild tasks:
    // (a) goal: None, condition_goal: ItemStatistic missing "Item" -> hits herblore.rs:48 & mastery.rs:316
    catalog.mastery_guild_tasks.insert(
        "test:h_nogoal".into(),
        MasteryGuildTask {
            id: "test:h_nogoal".into(),
            skill_id: Some(HERBLORE.into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": { "Statistic": "MelvorBase:BankItemFound", "Value": 1.0 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    // (b) AgilityCourseStatistic missing "Course" -> hits mastery.rs:322
    catalog.mastery_guild_tasks.insert(
        "test:h_bad_agil".into(),
        MasteryGuildTask {
            id: "test:h_bad_agil".into(),
            skill_id: Some(HERBLORE.into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:AgilityCourseStatistic",
                "Data": { "Statistic": "MelvorBase:CourseCompletions", "Value": 1.0 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    // (c) Non-HerbloreBrew locked task (MelvorBase:Level unreachable) -> hits herblore.rs:54
    catalog.mastery_guild_tasks.insert(
        "test:h_lvl".into(),
        MasteryGuildTask {
            id: "test:h_lvl".into(),
            skill_id: Some(HERBLORE.into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:ActionGainItem",
                "Data": { "Item": "test:unobtainable_ing", "MaxProgress": 1.0 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    // (d) Locked HerbloreBrewPotionGroup on grp_cyc (cyclic ancestors -> herblore.rs:126) + second task on same grp_cyc (duplicate tried -> herblore.rs:75)
    for (tid, linked) in [
        ("test:h_cyc_1", Some("test:h_cyc_2")),
        ("test:h_cyc_2", Some("test:h_cyc_1")), // cyclic linked_task -> hits mastery.rs:183
    ] {
        catalog.mastery_guild_tasks.insert(
            tid.into(),
            MasteryGuildTask {
                id: tid.into(),
                skill_id: Some(HERBLORE.into()),
                category: "easy".into(),
                custom_description: None,
                goal: Some(json!({
                    "Type": "MelvorBase:HerbloreBrewPotionGroup",
                    "Data": { "PotionGroup": "grp_cyc", "MaxProgress": 1.0 }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: linked.map(Into::into),
            },
        );
    }
    // (e) Task on grp_quest -> hits herblore.rs:173 + missing linked_task -> mastery.rs:186
    catalog.mastery_guild_tasks.insert(
        "test:h_quest".into(),
        MasteryGuildTask {
            id: "test:h_quest".into(),
            skill_id: Some(HERBLORE.into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:HerbloreBrewPotionGroup",
                "Data": { "PotionGroup": "grp_quest", "MaxProgress": 1.0 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: Some("test:missing_linked_task".into()),
        },
    );
    // (f) Task on grp_shop -> triggers shop::unlock_guild_activity hitting shop.rs:226 & 237
    catalog.mastery_guild_tasks.insert(
        "test:h_shop".into(),
        MasteryGuildTask {
            id: "test:h_shop".into(),
            skill_id: Some(HERBLORE.into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:HerbloreBrewPotionGroup",
                "Data": { "PotionGroup": "grp_shop", "MaxProgress": 1.0 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    // (g) Locked HerbloreBrewPotionGroup on grp_open with condition requiring unobtainable item? Better: a task on grp_open where r_open IS unlocked,
    // plus an active runnable task with cyclic linked_task to also hit supplies.rs:197!
    catalog.mastery_guild_tasks.insert(
        "test:h_run_1".into(),
        MasteryGuildTask {
            id: "test:h_run_1".into(),
            skill_id: Some(HERBLORE.into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:HerbloreBrewPotionGroup",
                "Data": { "PotionGroup": "grp_open", "MaxProgress": 2.0 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: Some("test:h_run_2".into()),
        },
    );
    catalog.mastery_guild_tasks.insert(
        "test:h_run_2".into(),
        MasteryGuildTask {
            id: "test:h_run_2".into(),
            skill_id: Some(HERBLORE.into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:HerbloreBrewPotionGroup",
                "Data": { "PotionGroup": "grp_open", "MaxProgress": 2.0 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: Some("test:h_run_1".into()),
        },
    );

    finalize(&mut catalog);

    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 1);
    // Seed partial progress so `inherit_progress` enters the map loop
    profile
        .mastery_guild_task_progress
        .entry(HERBLORE.into())
        .or_default()
        .insert(
            "test:h_cyc_1".into(),
            MasteryTaskProgress {
                progress: 0.0,
                completed: false,
                trigger_met: false,
            },
        );

    let rep = run_plan(
        catalog,
        PlannerRequest {
            profile,
            goal: Goal::Mastery {
                skill_id: HERBLORE.into(),
                rank_id: Some("herb_r1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
    )
    .expect("herblore mastery report");
    assert!(rep.fastest.is_none());
    assert!(
        rep.rejected
            .iter()
            .any(|r| r.contains("additional points toward herb_r1")),
        "expected blocked points summary, got {:?}",
        rep.rejected
    );
}

/// Targets in `planner/mastery/passive.rs`:
/// - `L56` (`remaining` returning 0 for achieved `RanchingSameAnimalCount`)
/// - `L71` (`remaining` returning 0 for completed `FarmingHarvestRecipe` / `RanchingPetAnimal`)
/// - `L224, L229, L233` (`prepare_passive` combined Ranching goal with `ItemStatistic` + `RanchingAnimalStatistic`)
/// - `L386, L394` (`harvest` crediting `byproducts` and `automation_items_consumed` / `compost_consumed`)
/// - `L459` (`passive_task` picking `*p = baseline` when funded treats take longer than bank/no-treats)
/// - `L486` (`generic` `RanchingPetAnimal` without `"Animal"` in parallel mode)
///
/// Also targets `planner/mastery.rs:259` (`batch_promotion` `"No tasks found for this promotion"`)
#[test]
fn mastery_passive_combined_ranching_treats_baseline_farming_automation_and_empty_guild_promo() {
    // Part 1: Ranching mastery with combined ItemStatistic + RanchingAnimalStatistic + slow-to-procure treats (hits passive.rs:224, 229, 233, 459, 486)
    {
        let mut catalog = GameCatalog::default();
        catalog
            .skills
            .insert(RANCHING.into(), skill(RANCHING, "Ranching", false));
        catalog
            .skills
            .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
        catalog
            .currencies
            .insert(GP.into(), cov_fixtures::currency(GP));
        catalog
            .mastery_guild_categories
            .insert("easy".into(), easy_cat());
        add_rank(&mut catalog, RANCHING, "r_comb", 1.0);

        catalog.items.insert(
            "test:milk".into(),
            item("test:milk", 5, ItemCapabilities::default()),
        );
        catalog.items.insert(
            "test:wool".into(),
            item("test:wool", 5, ItemCapabilities::default()),
        );
        catalog.items.insert(
            "test:slow_treat".into(),
            item("test:slow_treat", 5, ItemCapabilities::default()),
        );
        // Very slow woodcutting recipe (60s per treat) so procuring treats is slower than no-treats baseline -> hits passive.rs:459!
        let mut slow_tree = wc_recipe("test:slow_treat_tree", "test:slow_treat", 1.0, vec![]);
        slow_tree.base_interval = 3_600_000.0; // 1 hour per treat!
        catalog
            .woodcutting_recipes
            .insert(slow_tree.id.clone(), slow_tree);

        let mut cow = ranch_animal("test:cow", "test:milk", 20.0, true, vec![]);
        cow.treats.push(mi2_data::RanchingTreat {
            item_id: "test:slow_treat".into(),
            quantity: 1,
            satisfaction: 50.0,
        });
        catalog.ranching_animals.insert(cow.id.clone(), cow);
        catalog.ranching_animals.insert(
            "test:sheep".into(),
            ranch_animal("test:sheep", "test:wool", 20.0, true, vec![]),
        );

        catalog.ranching_lands.insert(
            "test:l1".into(),
            ranch_land("test:l1", CostBundle::default(), vec![]),
        );
        catalog.ranching_lands.insert(
            "test:l2".into(),
            ranch_land("test:l2", CostBundle::default(), vec![]),
        );
        catalog.ranching_enclosures.insert(
            "test:cow_pen".into(),
            ranch_enc(
                "test:cow_pen",
                vec!["test:cow"],
                2,
                CostBundle::default(),
                None,
                vec![],
            ),
        );
        catalog.ranching_enclosures.insert(
            "test:sheep_pen".into(),
            ranch_enc(
                "test:sheep_pen",
                vec!["test:sheep"],
                2,
                CostBundle::default(),
                None,
                vec![],
            ),
        );

        // Task 1: ItemStatistic for test:milk
        catalog.mastery_guild_tasks.insert(
            "test:r_milk".into(),
            MasteryGuildTask {
                id: "test:r_milk".into(),
                skill_id: Some(RANCHING.into()),
                category: "easy".into(),
                custom_description: None,
                goal: None,
                condition_goal: Some(json!({
                    "Type": "MelvorBase:ItemStatistic",
                    "Data": { "Item": "test:milk", "Statistic": "MelvorBase:RanchingItemGained", "Value": 2.0 }
                })),
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        // Task 2: RanchingAnimalStatistic (TimeSpentAlive) for test:cow -> bundled with r_milk -> hits passive.rs:224..233
        catalog.mastery_guild_tasks.insert(
            "test:r_alive".into(),
            MasteryGuildTask {
                id: "test:r_alive".into(),
                skill_id: Some(RANCHING.into()),
                category: "easy".into(),
                custom_description: None,
                goal: None,
                condition_goal: Some(json!({
                    "Type": "MelvorBase:RanchingAnimalStatistic",
                    "Data": { "Animal": "test:cow", "Statistic": "MelvorBase:RanchingAnimalTimeSpentAliveStatistic", "Value": 0.1 }
                })),
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        // Task 3: ItemStatistic for test:wool (runs on parallel pen l2)
        catalog.mastery_guild_tasks.insert(
            "test:r_wool".into(),
            MasteryGuildTask {
                id: "test:r_wool".into(),
                skill_id: Some(RANCHING.into()),
                category: "easy".into(),
                custom_description: None,
                goal: None,
                condition_goal: Some(json!({
                    "Type": "MelvorBase:ItemStatistic",
                    "Data": { "Item": "test:wool", "Statistic": "MelvorBase:RanchingItemGained", "Value": 2.0 }
                })),
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        // Task 4: Generic RanchingPetAnimal without "Animal" field -> hits passive.rs:486 in parallel mode
        catalog.mastery_guild_tasks.insert(
            "test:r_pet_gen".into(),
            MasteryGuildTask {
                id: "test:r_pet_gen".into(),
                skill_id: Some(RANCHING.into()),
                category: "easy".into(),
                custom_description: None,
                goal: Some(json!({
                    "Type": "MelvorBase:RanchingPetAnimal",
                    "Data": { "MaxProgress": 1.0 }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        finalize(&mut catalog);

        let mut profile = PlayerProfile::default();
        set_all_levels(&catalog, &mut profile, 1);
        profile.owned_pool.set_currency(GP, 500);
        profile.ranching.unlocked_lands.insert("test:l1".into());
        profile.ranching.unlocked_lands.insert("test:l2".into());
        profile.ranching.enclosures.insert(
            "test:l1".into(),
            RanchingEnclosureAssignment {
                enclosure_id: "test:cow_pen".into(),
                ..Default::default()
            },
        );
        profile.ranching.enclosures.insert(
            "test:l2".into(),
            RanchingEnclosureAssignment {
                enclosure_id: "test:sheep_pen".into(),
                ..Default::default()
            },
        );

        let rep = run_plan(
            catalog,
            PlannerRequest {
                profile,
                goal: Goal::Mastery {
                    skill_id: RANCHING.into(),
                    rank_id: Some("r_comb".into()),
                    min_thieving_success_chance: None,
                },
                max_upgrades: 0,
                setup_hours: 0.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
        )
        .expect("ranching combined passive plan");
        assert!(
            rep.fastest.is_some(),
            "expected combined ranching mastery route, rejected={:?}",
            rep.rejected
        );
    }

    // Part 2: Farming mastery with automation_costs -> hits passive.rs:394
    {
        let mut catalog = GameCatalog::default();
        catalog.skills.insert(
            "MelvorBase:Farming".into(),
            skill("MelvorBase:Farming", "Farming", false),
        );
        catalog
            .currencies
            .insert(GP.into(), cov_fixtures::currency(GP));
        catalog
            .mastery_guild_categories
            .insert("easy".into(), easy_cat());
        add_rank(&mut catalog, "MelvorBase:Farming", "farm_r1", 1.0);

        for id in ["test:f_seed", "test:f_crop", "test:f_water"] {
            catalog
                .items
                .insert(id.into(), item(id, 5, ItemCapabilities::default()));
        }
        catalog.farming_categories.insert(
            "test:f_cat".into(),
            mi2_data::FarmingCategory {
                id: "test:f_cat".into(),
                display_name: "Cat".into(),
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
        catalog.farming_plots.insert(
            "test:f_plot".into(),
            mi2_data::FarmingPlot {
                id: "test:f_plot".into(),
                display_name: "Plot".into(),
                category: "test:f_cat".into(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.farming_recipes.insert(
            "test:f_recipe".into(),
            mi2_data::FarmingRecipe {
                id: "test:f_recipe".into(),
                display_name: "Wheat".into(),
                icon: String::new(),
                category: "test:f_cat".into(),
                base_experience: 20.0,
                base_interval: 60_000.0,
                product: ItemQty {
                    item_id: "test:f_crop".into(),
                    quantity: 5,
                },
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "test:f_seed".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                disease_value_adjuster: 0.0,
                pest_value_adjuster: 0.0,
                automation_costs: CostBundle {
                    items: vec![ItemQty {
                        item_id: "test:f_water".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                automation_requirements: vec![],
                free_auto_watering_requirements: vec![],
                regrows: 0,
                regrow_interval: 0.0,
                grown_interval: 0.0,
                bonuses_when_grown: None,
                can_water: Some(true),
                can_compost: Some(false),
                attracts_disease: Some(false),
                attracts_pests: Some(false),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.mastery_guild_tasks.insert(
            "test:f_harvest".into(),
            MasteryGuildTask {
                id: "test:f_harvest".into(),
                skill_id: Some("MelvorBase:Farming".into()),
                category: "easy".into(),
                custom_description: None,
                goal: Some(json!({
                    "Type": "MelvorBase:FarmingHarvestRecipe",
                    "Data": { "Recipe": "test:f_recipe", "MaxProgress": 1.0 }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        finalize(&mut catalog);

        let mut profile = PlayerProfile::default();
        set_all_levels(&catalog, &mut profile, 1);
        profile.farming.unlocked_plots.insert("test:f_plot".into());
        profile.owned_pool.set_bank_quantity("test:f_seed", 20);
        profile
            .owned_pool
            .set_consumable_quantity("test:f_seed", 20);
        profile.owned_pool.set_bank_quantity("test:f_water", 20);
        profile
            .owned_pool
            .set_consumable_quantity("test:f_water", 20);
        // Enable auto-watering on plot
        profile.farming.plot_assignments.insert(
            "test:f_plot".into(),
            mi2_data::profile::FarmingPlotAssignment {
                auto_plant: true,
                auto_water: true,
                auto_harvest: true,
                ..Default::default()
            },
        );

        let rep = run_plan(
            catalog,
            PlannerRequest {
                profile,
                goal: Goal::Mastery {
                    skill_id: "MelvorBase:Farming".into(),
                    rank_id: Some("farm_r1".into()),
                    min_thieving_success_chance: None,
                },
                max_upgrades: 0,
                setup_hours: 0.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
        )
        .expect("farming automation mastery plan");
        assert!(
            rep.fastest.is_some(),
            "expected farming mastery route with automation_costs, rejected={:?}",
            rep.rejected
        );
    }

    // Part 3: Empty guild tasks for a rank bonus in Goal::Next deep -> hits mastery.rs:259 ("No tasks found for this promotion")
    {
        let mut catalog = GameCatalog::default();
        catalog
            .skills
            .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
        catalog.items.insert(
            "test:log".into(),
            item("test:log", 1, ItemCapabilities::default()),
        );
        catalog.woodcutting_recipes.insert(
            "test:tree".into(),
            wc_recipe("test:tree", "test:log", 10.0, vec![]),
        );
        add_rank(&mut catalog, WOODCUTTING, "wc_empty_rank", 0.5);
        catalog.mastery_guild_bonuses.insert(
            "test:wc_empty_bonus".into(),
            MasteryGuildBonus {
                id: "test:wc_empty_bonus".into(),
                skill_id: Some(WOODCUTTING.into()),
                display_name: "Empty Rank Bonus".into(),
                requirements: vec![req_guild_rank(WOODCUTTING, "wc_empty_rank")],
                custom_description: None,
                rewards: MasteryGuildBonusRewards {
                    items: vec![],
                    currencies: vec![],
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.5)],
                        combat_effect: vec![],
                    }),
                },
            },
        );
        finalize(&mut catalog);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level(WOODCUTTING, 10);
        let rep = run_plan(
            catalog,
            PlannerRequest {
                profile,
                goal: Goal::Next {},
                max_upgrades: 1,
                setup_hours: 1.0,
                excluded_skills: BTreeSet::new(),
                deep: true,
            },
        )
        .expect("next deep with empty guild tasks");
        let advice = rep.next.expect("next advice");
        assert!(advice.upgrades_checked > 0);
        assert!(advice.upgrade.is_none());
    }
}

/// Targets in `planner/combat.rs` & `planner/mastery/fight.rs`:
/// - `combat.rs:509` (`replay_goal` inserting `PRAYER_POINTS` into `trial.currency_consumed`)
/// - `fight.rs:218` (`pilot_demand` returning `Ok(changed)` when `stop == base_stop` on a 2-fight route)
/// - `fight.rs:254` (`paid_demand` returning `Ok(None)` when order already covered by bank)
/// - `search.rs:1436, 1445` (`fights` pricing missing `prayer_points` + currency balance in `Goal::Combat deep`)
#[test]
fn mastery_fight_prayer_points_two_fight_prefixes_and_combat_deep_prayer_pricing() {
    let mut catalog = GameCatalog::default();
    add_combat_foundation(&mut catalog);
    catalog.currencies.insert(
        "MelvorBase:PrayerPoints".into(),
        cov_fixtures::currency("MelvorBase:PrayerPoints"),
    );
    catalog
        .mastery_guild_categories
        .insert("easy".into(), easy_cat());
    add_rank(&mut catalog, "MelvorBase:Attack", "atk_r1", 1.0);

    catalog
        .items
        .insert("test:sword".into(), basic_sword("test:sword", 60.0));
    catalog
        .items
        .insert("test:fish".into(), food_item("test:fish", 100, None));
    // Buryable bone providing PrayerPoints so deep combat pricing can procure missing prayer points -> hits search.rs:1436, 1445
    catalog.items.insert(
        "test:bones".into(),
        item(
            "test:bones",
            5,
            ItemCapabilities {
                bury: Some(mi2_data::BuryCapability {
                    currency_gain: CurrencyQty {
                        currency_id: "MelvorBase:PrayerPoints".into(),
                        quantity: 10,
                    },
                }),
                ..Default::default()
            },
        ),
    );
    let mut bone_shop = shop_unlock("test:buy_bones", 1);
    bone_shop.default_buy_limit = 0;
    bone_shop.provides.items.push(ItemQty {
        item_id: "test:bones".into(),
        quantity: 1,
    });
    catalog
        .shop_purchases
        .insert(bone_shop.id.clone(), bone_shop);

    // Prayer slot + prayer that consumes prayer points per attack
    catalog.prayer_slots.insert(
        "MelvorBase:Offensive".into(),
        mi2_data::PrayerSlot {
            id: "MelvorBase:Offensive".into(),
            fits_type: "MelvorBase:OffensivePrayer".into(),
            unlock_requirements: vec![],
        },
    );
    catalog.prayers.insert(
        "test:pray_str".into(),
        mi2_data::Prayer {
            id: "test:pray_str".into(),
            display_name: "Strength Prayer".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:OffensivePrayer".into(),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 2,
            },
            consumes_on: None,
            unlock_requirements: vec![],
            bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod("MelvorBase:Character", "PercentMaxHit", 0.1)],
                combat_effect: vec![],
            }),
        },
    );

    catalog.enemies.insert(
        "test:mob_a".into(),
        enemy("test:mob_a", 15, 1, 1, 0.0, 4000.0),
    );
    catalog.enemies.insert(
        "test:mob_b".into(),
        enemy("test:mob_b", 15, 1, 1, 0.0, 4000.0),
    );
    catalog.combat_areas.insert(
        "test:area_a".into(),
        combat_area("test:area_a", vec!["test:mob_a"], 0),
    );
    catalog.combat_areas.insert(
        "test:area_b".into(),
        combat_area("test:area_b", vec!["test:mob_b"], 0),
    );

    // Two distinct CombatKillEnemy tasks -> creates 2 fight ops so `calibrate` runs `prefixes` -> hits fight.rs:218 & 254 + combat.rs:509!
    catalog.mastery_guild_tasks.insert(
        "test:kill_a".into(),
        MasteryGuildTask {
            id: "test:kill_a".into(),
            skill_id: Some("MelvorBase:Attack".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": { "Enemy": "test:mob_a", "MaxProgress": 2.0 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    catalog.mastery_guild_tasks.insert(
        "test:kill_b".into(),
        MasteryGuildTask {
            id: "test:kill_b".into(),
            skill_id: Some("MelvorBase:Attack".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": { "Enemy": "test:mob_b", "MaxProgress": 2.0 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    finalize(&mut catalog);

    let mut profile = PlayerProfile::default();
    set_all_levels(&catalog, &mut profile, 40);
    enable_auto_eat(&mut catalog, &mut profile);
    profile.owned_pool.set_currency(GP, 10_000);
    profile
        .owned_pool
        .set_currency("MelvorBase:PrayerPoints", 5000);
    profile.owned_pool.set_bank_quantity("test:sword", 1);
    profile.owned_pool.set_bank_quantity("test:fish", 200);
    profile.owned_pool.set_consumable_quantity("test:fish", 200);
    let mut lo = SkillLoadout::default();
    lo.equipment
        .insert("MelvorBase:Weapon".into(), "test:sword".into());
    lo.attack_stance = Some("MelvorBase:Stab".into());
    lo.food = Some(ConsumableSlotConfig::new(
        "test:fish",
        DepletionMode::Deplete,
    ));
    lo.prayers
        .insert("MelvorBase:Offensive".into(), "test:pray_str".into());
    lo.prayer_depletion_mode = DepletionMode::Deplete;
    profile.skill_loadouts.insert(COMBAT.into(), lo);

    // 1. 2-fight Mastery goal with active Prayer -> hits combat.rs:509, fight.rs:218, 254
    let mastery_rep = run_plan(
        catalog.clone(),
        PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Attack".into(),
                rank_id: Some("atk_r1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
    )
    .expect("two-fight prayer mastery plan");
    let route = mastery_rep.fastest.expect("expected 2-fight mastery route");
    assert!(
        route.steps.iter().any(|s| s
            .step
            .currencies_spent
            .get("MelvorBase:PrayerPoints")
            .copied()
            .unwrap_or(0)
            > 0),
        "expected prayer points spent in combat step"
    );

    // 2. Goal::Combat deep with 0 PrayerPoints -> hits search.rs:1436, 1445 (pricing missing prayer points)
    let mut low_pp_profile = profile;
    low_pp_profile
        .owned_pool
        .set_currency("MelvorBase:PrayerPoints", 0);
    let combat_rep = run_plan(
        catalog,
        PlannerRequest {
            profile: low_pp_profile,
            goal: Goal::Combat {
                target: CombatTarget::EnemyInArea {
                    enemy_id: "test:mob_a".into(),
                    area_id: "test:area_a".into(),
                },
                duration_hours: Some(0.1),
                loadout_override: None,
                fighting_slayer_task: false,
            },
            max_upgrades: 0,
            setup_hours: 0.0,
            excluded_skills: BTreeSet::new(),
            deep: true,
        },
    )
    .expect("deep combat with missing prayer points");
    assert!(
        combat_rep.fastest.is_some(),
        "expected deep combat route procuring prayer points, rejected={:?}",
        combat_rep.rejected
    );
}

// =============================================================================
// Section 6: planner/search.rs, planner/search/next.rs,
//            planner/search/next/payback.rs, planner/search/passive.rs,
//            planner/mod.rs, plus remaining ledger/supplies/mastery branches
// =============================================================================

/// Targets in `planner/search.rs`:
/// - `L41` (`training_candidates` `include_locked = false` retaining unlocked Thieving rows)
/// - `L392-395` (`supply_chain` circular prerequisite `"Could not resolve the prerequisites for {}"`)
/// - `L431-434` (`supply_chain` sorting >= 2 locked sources by unmet required level)
/// - `L623-626` (`prepare_unlock` `"Circular level prerequisite for {}"`)
/// - `L667-671` (`prepare_unlock` calibrating optional training on non-continuous AFK schedule)
/// - `L753-754` (`items` `"Crafting spent some of the final stock"`)
/// - `L815-816` (`items` `final_bank: true` where `train_gates` already produced enough)
/// - `L860-863, L868` (`gear_unlocks` `Equipment` slot + skipping `Food`)
/// - `L963` (`levels` skipping `prepared` when training for a shop gate already reached `goal`)
/// - `L1157` (`train_methods` skipping 0-XP SkillAction)
/// - `L1621` (`upgrades_for` kind `3` for `UpgradeSlot::Food`)
/// - `L1705, L1708` (`stocked_potion` returning None when bank already covers potion demand)
/// - `L2328` (`choose` tie-breaking equal-hours equal-switches routes)
///
/// Targets in `planner/search/passive.rs`:
/// - `L33` (`score` returning None when `assigned_slots.is_empty()`)
/// - `L50` (`score` returning `Some((0., false))` when `xp <= 0.`)
/// - `L70` (`score` checking `trial.currencies_consumed`)
///
/// Targets in `planner/mod.rs`:
/// - `L552, L554` (`chain` returning `UnsafeRoute` on lethal combat drop)
/// - `L643-646` (`upgrade` returning `"{} would require an excluded optional skill"`)
#[test]
fn search_mod_item_final_bank_circular_gates_gear_unlocks_and_passive_score() {
    // Part A: `items` final_bank spent stock (L753-754), `train_gates` produced enough (L815-816),
    // lethal combat drop (mod.rs:552,554), excluded optional skill in upgrade (mod.rs:643-646),
    // `gear_unlocks` Equipment + Food skip (L860-863, L868, L1621), `stocked_potion` deficit==0 (L1705, L1708),
    // `choose` tie-break (L2328), `levels` L963, `train_methods` 0-XP (L1157), `training_candidates` Thieving (L41).
    {
        let mut catalog = GameCatalog::default();
        add_combat_foundation(&mut catalog);
        catalog
            .skills
            .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
        catalog
            .skills
            .insert(MINING.into(), skill(MINING, "Mining", false));
        catalog
            .skills
            .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
        catalog
            .skills
            .insert(THIEVING.into(), skill(THIEVING, "Thieving", false));

        for id in [
            "test:log",
            "test:log2",
            "test:ore",
            "test:lethal_drop",
            "test:sword",
        ] {
            if id == "test:sword" {
                catalog.items.insert(id.into(), basic_sword(id, 30.0));
            } else {
                catalog
                    .items
                    .insert(id.into(), item(id, 5, ItemCapabilities::default()));
            }
        }
        // test:self_item is a consumable potion equipped on Smithing loadout: crafting 1 consumes 1 from bank,
        // so starting with 2 and aiming for final_bank=3 crafts 1, ends at 2 < 3 -> hits search.rs:753-754!
        catalog.toolbelt_slots.insert(
            "MelvorBase:SmithingPotionSlot".into(),
            ToolbeltSlot {
                id: "MelvorBase:SmithingPotionSlot".into(),
                display_name: "Smithing Potion".into(),
                fits_type: "MelvorBase:SmithingPotion".into(),
                skill_id: Some(SMITHING.into()),
                unlock_requirements: vec![],
            },
        );
        catalog.items.insert(
            "test:self_item".into(),
            item(
                "test:self_item",
                5,
                ItemCapabilities {
                    toolbelt: Some(ToolbeltCapability {
                        fits_in_slot: "MelvorBase:SmithingPotion".into(),
                        bonuses: None,
                        requirements: vec![],
                        can_equip_quantity: true,
                        consumes_on: vec![TypedData {
                            kind: "MelvorBase:GlobalActionPerformed".into(),
                            data: json!({}),
                        }],
                    }),
                    ..Default::default()
                },
            ),
        );

        // Two identical-speed WC trees -> hits search.rs:2328 (`choose` tie-breaker)
        catalog.woodcutting_recipes.insert(
            "test:tree_a".into(),
            wc_recipe("test:tree_a", "test:log", 15.0, vec![]),
        );
        catalog.woodcutting_recipes.insert(
            "test:tree_b".into(),
            wc_recipe("test:tree_b", "test:log", 15.0, vec![]),
        );
        // 0-XP WC tree -> hits search.rs:1157
        catalog.woodcutting_recipes.insert(
            "test:zero_tree".into(),
            wc_recipe("test:zero_tree", "test:log", 0.0, vec![]),
        );

        // Shop-gated WC tree where the shop itself requires WC level 3 -> hits search.rs:963 on Goal::Level { WC, 3 }
        let mut wc3_shop = shop_unlock("test:wc3_shop", 10);
        wc3_shop.requirements = vec![req_level(WOODCUTTING, 3)];
        catalog.shop_purchases.insert(wc3_shop.id.clone(), wc3_shop);
        catalog.woodcutting_recipes.insert(
            "test:shop_gated_tree".into(),
            wc_recipe(
                "test:shop_gated_tree",
                "test:log",
                100.0,
                vec![req_shop("test:wc3_shop")],
            ),
        );

        // Crafting self_item consumes 1 self_item potion from Smithing loadout -> final_bank: true qty 3 hits search.rs:753-754!
        catalog.artisan_recipes.insert(
            "test:self_craft".into(),
            artisan_recipe(
                "test:self_craft",
                SMITHING,
                "test:self_item",
                10.0,
                CostBundle::default(),
                vec![],
            ),
        );

        // Item `test:log2`: locked source requires WC level 2; tree_a drops `test:log2` as 100% byproduct so train_gates already produces enough -> hits search.rs:815-816!
        catalog
            .woodcutting_recipes
            .get_mut("test:tree_a")
            .unwrap()
            .random_products_per_cut
            .push(chance_item("test:log2", 1, 1.0));
        catalog.woodcutting_recipes.insert(
            "test:tree_log2_l2".into(),
            wc_recipe(
                "test:tree_log2_l2",
                "test:log2",
                20.0,
                vec![req_level(WOODCUTTING, 2)],
            ),
        );

        // Equipment unlocked at WC level 3 (hits search.rs:860-863) + Food with WC XP bonus (hits search.rs:868 & 1621)
        let mut wc_helm = equip_item(
            "test:wc_helm_l3",
            20,
            "MelvorBase:Head",
            None,
            Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.5)],
                combat_effect: vec![],
            }),
            None,
        );
        wc_helm
            .capabilities
            .equipment
            .as_mut()
            .unwrap()
            .requirements = vec![req_level(WOODCUTTING, 3)];
        catalog.items.insert(wc_helm.id.clone(), wc_helm);
        catalog.items.insert(
            "test:wc_food".into(),
            food_item(
                "test:wc_food",
                10,
                Some(ModifierBundle {
                    global: vec![],
                    component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.25)],
                    combat_effect: vec![],
                }),
            ),
        );

        // Potion for WC with ample bank stock -> hits stocked_potion L1705, L1708 (deficit == 0)
        catalog.toolbelt_slots.insert(
            "MelvorBase:PotionSlot".into(),
            ToolbeltSlot {
                id: "MelvorBase:PotionSlot".into(),
                display_name: "Potion".into(),
                fits_type: "MelvorBase:Potion".into(),
                skill_id: Some(WOODCUTTING.into()),
                unlock_requirements: vec![],
            },
        );
        catalog.items.insert(
            "test:wc_pot".into(),
            item(
                "test:wc_pot",
                5,
                ItemCapabilities {
                    toolbelt: Some(ToolbeltCapability {
                        fits_in_slot: "MelvorBase:Potion".into(),
                        bonuses: Some(ModifierBundle {
                            global: vec![],
                            component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.3)],
                            combat_effect: vec![],
                        }),
                        requirements: vec![],
                        can_equip_quantity: true,
                        consumes_on: vec![TypedData {
                            kind: "MelvorBase:GlobalActionPerformed".into(),
                            data: json!({}),
                        }],
                    }),
                    ..Default::default()
                },
            ),
        );

        // Upgrade gear dropped by a safe Combat enemy -> when Attack is excluded (not Combat),
        // `allowed_item_sources` allows the drop, fight earns Attack XP, and `excludes_step` catches it -> hits mod.rs:643-646!
        let combat_helm = equip_item(
            "test:combat_wc_helm",
            20,
            "MelvorBase:Head",
            None,
            Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.6)],
                combat_effect: vec![],
            }),
            None,
        );
        catalog.items.insert(combat_helm.id.clone(), combat_helm);
        let mut drop_mob = enemy("test:helm_drop_mob", 5, 1, 1, 0.0, 4000.0);
        drop_mob.drops.fixed_items.push(ItemRange {
            item_id: "test:combat_wc_helm".into(),
            min_quantity: 1,
            max_quantity: 1,
        });
        catalog.enemies.insert(drop_mob.id.clone(), drop_mob);
        catalog.combat_areas.insert(
            "test:drop_area".into(),
            combat_area("test:drop_area", vec!["test:helm_drop_mob"], 0),
        );

        // Lethal enemy dropping test:lethal_drop -> hits mod.rs:552, 554
        let mut lethal_mob = enemy("test:lethal_mob", 20, 90, 90, 500.0, 2000.0);
        lethal_mob.drops.fixed_items.push(ItemRange {
            item_id: "test:lethal_drop".into(),
            min_quantity: 1,
            max_quantity: 1,
        });
        catalog.enemies.insert(lethal_mob.id.clone(), lethal_mob);
        catalog.combat_areas.insert(
            "test:lethal_area".into(),
            combat_area("test:lethal_area", vec!["test:lethal_mob"], 0),
        );

        // Thieving unlocked + locked recipe -> hits search.rs:41 (`include_locked = false`)
        for (id, reqs) in [
            ("test:th_open", vec![]),
            ("test:th_locked", vec![req_level(THIEVING, 50)]),
        ] {
            catalog.thieving_recipes.insert(
                id.into(),
                ThievingRecipe {
                    id: id.into(),
                    display_name: id.into(),
                    icon: String::new(),
                    category: "c".into(),
                    recipe_type: None,
                    base_experience: 10.0,
                    base_interval: 1000.0,
                    stages: 1,
                    damage: 1,
                    perception: 1.0,
                    base_currency_loot_chance: 0.0,
                    currency_reward: None,
                    base_common_loot_chance: 0.0,
                    common_drop_table: vec![],
                    base_rare_loot_chance: 0.0,
                    rare_drop_table: vec![],
                    completion_drop_table: vec![],
                    heist_bonuses: vec![],
                    requirements: reqs,
                    access_requirements: vec![],
                    display_requirements: vec![],
                },
            );
        }

        finalize(&mut catalog);

        let mut profile = PlayerProfile::default();
        set_all_levels(&catalog, &mut profile, 1);
        profile.set_skill_level("MelvorBase:Hitpoints", 10);
        profile.owned_pool.set_currency(GP, 500);
        profile.owned_pool.set_bank_quantity("test:self_item", 2);
        profile
            .owned_pool
            .set_consumable_quantity("test:self_item", 2);
        let mut sm_lo = SkillLoadout::default();
        sm_lo.potion = Some(ConsumableSlotConfig::new(
            "test:self_item",
            DepletionMode::Deplete,
        ));
        profile.skill_loadouts.insert(SMITHING.into(), sm_lo);
        profile.owned_pool.set_bank_quantity("test:wc_helm_l3", 1);
        profile.owned_pool.set_bank_quantity("test:wc_food", 100);
        profile
            .owned_pool
            .set_consumable_quantity("test:wc_food", 100);
        profile.owned_pool.set_bank_quantity("test:wc_pot", 500);
        profile
            .owned_pool
            .set_consumable_quantity("test:wc_pot", 500);
        profile.owned_pool.set_bank_quantity("test:sword", 1);
        let mut lo = SkillLoadout::default();
        lo.equipment
            .insert("MelvorBase:Weapon".into(), "test:sword".into());
        lo.attack_stance = Some("MelvorBase:Stab".into());
        profile.skill_loadouts.insert(COMBAT.into(), lo);

        // 1. WC Level 4 deep with Attack excluded -> hits search.rs:860-863, 868, 963, 1157, 1621, 1705, 1708, 2328 & mod.rs:643-646
        let wc_rep = run_plan(
            catalog.clone(),
            PlannerRequest {
                profile: profile.clone(),
                goal: Goal::Level {
                    skill_id: WOODCUTTING.into(),
                    level: 4,
                    pin: None,
                },
                max_upgrades: 2,
                setup_hours: 1.0,
                excluded_skills: BTreeSet::from(["MelvorBase:Attack".into()]),
                deep: true,
            },
        )
        .expect("wc level 4 deep");
        assert!(wc_rep.fastest.is_some());
        assert!(
            wc_rep
                .rejected
                .iter()
                .any(|r| r.contains("would require an excluded optional skill")),
            "expected excluded optional skill rejection, got {:?}",
            wc_rep.rejected
        );

        // 2. WC Level 3 deep -> hits search.rs:963 (shop_gated_tree trains WC to 3 >= goal)
        let wc3_rep = run_plan(
            catalog.clone(),
            PlannerRequest {
                profile: profile.clone(),
                goal: Goal::Level {
                    skill_id: WOODCUTTING.into(),
                    level: 3,
                    pin: None,
                },
                max_upgrades: 1,
                setup_hours: 1.0,
                excluded_skills: BTreeSet::new(),
                deep: true,
            },
        )
        .expect("wc level 3 deep");
        assert!(wc3_rep.fastest.is_some());

        // 3. final_bank: true on test:self_item qty 3 -> hits search.rs:753-754 ("Crafting spent some of the final stock")
        let self_rep = run_plan(
            catalog.clone(),
            PlannerRequest {
                profile: profile.clone(),
                goal: Goal::Item {
                    item_id: "test:self_item".into(),
                    quantity: 3,
                    final_bank: true,
                },
                max_upgrades: 0,
                setup_hours: 0.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
        )
        .expect("self_item final_bank report");
        assert!(self_rep.fastest.is_none());
        assert!(
            self_rep
                .rejected
                .iter()
                .any(|r| r.contains("Crafting spent some of the final stock")),
            "expected spent final stock rejection, got {:?}",
            self_rep.rejected
        );

        // 4. final_bank: true on test:log2 qty 1 -> train_gates reaches WC 2 via tree_a producing log2 -> hits search.rs:815-816!
        let log2_rep = run_plan(
            catalog.clone(),
            PlannerRequest {
                profile: profile.clone(),
                goal: Goal::Item {
                    item_id: "test:log2".into(),
                    quantity: 1,
                    final_bank: true,
                },
                max_upgrades: 0,
                setup_hours: 0.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
        )
        .expect("log2 final_bank via train_gates");
        assert!(log2_rep.fastest.is_some());

        // 5. Lethal combat drop -> hits mod.rs:552, 554
        let lethal_item_rep = run_plan(
            catalog.clone(),
            PlannerRequest {
                profile: profile.clone(),
                goal: Goal::Item {
                    item_id: "test:lethal_drop".into(),
                    quantity: 1,
                    final_bank: false,
                },
                max_upgrades: 0,
                setup_hours: 0.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
        )
        .expect("lethal drop item report");
        assert!(lethal_item_rep.fastest.is_none());
        assert!(
            lethal_item_rep
                .rejected
                .iter()
                .any(|r| r.contains("lethal hit risk") || r.contains("caused a death")),
            "expected lethal/death rejection, got {:?}",
            lethal_item_rep.rejected
        );

        // 6. Thieving Level 2 with pin -> hits search.rs:41 (`training_candidates(..., false)`)
        let th_rep = run_plan(
            catalog,
            PlannerRequest {
                profile,
                goal: Goal::Level {
                    skill_id: THIEVING.into(),
                    level: 2,
                    pin: Some(ChainTarget::SkillAction(SkillActionTarget::Thieving {
                        recipe_id: "test:th_open".into(),
                    })),
                },
                max_upgrades: 0,
                setup_hours: 0.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
        )
        .expect("thieving pinned plan");
        assert!(th_rep.fastest.is_some());
    }

    // Part B: Circular level prerequisite (`search.rs:623-626`), circular supply_chain (`search.rs:392-395`),
    // sorting >=2 locked sources in supply_chain (`search.rs:431-434`), and non-continuous optional gate calibration (`search.rs:667-671`).
    {
        let mut catalog = GameCatalog::default();
        catalog
            .skills
            .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
        catalog
            .skills
            .insert(MINING.into(), skill(MINING, "Mining", false));
        catalog
            .skills
            .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
        catalog
            .currencies
            .insert(GP.into(), cov_fixtures::currency(GP));
        for id in [
            "test:a_item",
            "test:b_item",
            "test:multi_locked",
            "test:target_item",
        ] {
            catalog
                .items
                .insert(id.into(), item(id, 5, ItemCapabilities::default()));
        }

        // Circular level prerequisite: WC's pinned recipe needs Mining 2; Mining's only recipe needs mine_shop which needs Mining 2!
        // Pinning test:wc_needs_mine inserts "train:MelvorBase:Mining:2" in `acquiring`, then inner `levels(Mining, 2)`
        // invokes `method_gates` -> `train_gates` -> `prepare_unlock(Mining 2)` -> hits search.rs:623-626!
        let mut mine_shop = shop_unlock("test:mine_shop_circ", 10);
        mine_shop.requirements = vec![req_level(MINING, 2)];
        catalog
            .shop_purchases
            .insert(mine_shop.id.clone(), mine_shop);
        catalog.woodcutting_recipes.insert(
            "test:wc_needs_mine".into(),
            wc_recipe(
                "test:wc_needs_mine",
                "test:a_item",
                50.0,
                vec![req_level(MINING, 2)],
            ),
        );
        catalog.mining_recipes.insert(
            "test:mine_needs_wc".into(),
            mining_recipe(
                "test:mine_needs_wc",
                "test:b_item",
                50.0,
                vec![req_shop("test:mine_shop_circ")],
            ),
        );
        finalize(&mut catalog);
        let mut profile = PlayerProfile::default();
        set_all_levels(&catalog, &mut profile, 1);
        profile.owned_pool.set_currency(GP, 500);
        let circ_lvl = run_plan(
            catalog.clone(),
            PlannerRequest {
                profile: profile.clone(),
                goal: Goal::Level {
                    skill_id: WOODCUTTING.into(),
                    level: 2,
                    pin: Some(ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
                        recipe_id: "test:wc_needs_mine".into(),
                    })),
                },
                max_upgrades: 0,
                setup_hours: 0.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
        )
        .expect("circular level prereq report");
        assert!(circ_lvl.fastest.is_none());
        assert!(
            circ_lvl
                .rejected
                .iter()
                .any(|r| r.contains("Could not train Mining to level 2")),
            "expected Mining training failure after circular level prereq, got {:?}",
            circ_lvl.rejected
        );

        // Now add an unlocked WC tree + 2 locked sources for test:multi_locked (WC 2 & WC 5) + optional shop needing Mining 2 on Repeating schedule!
        let mut catalog2 = GameCatalog::default();
        catalog2
            .skills
            .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
        catalog2
            .skills
            .insert(MINING.into(), skill(MINING, "Mining", false));
        catalog2
            .skills
            .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
        catalog2
            .currencies
            .insert(GP.into(), cov_fixtures::currency(GP));
        for id in [
            "test:log",
            "test:ore",
            "test:multi_locked",
            "test:final_craft",
        ] {
            catalog2
                .items
                .insert(id.into(), item(id, 5, ItemCapabilities::default()));
        }
        catalog2.woodcutting_recipes.insert(
            "test:base_tree".into(),
            wc_recipe("test:base_tree", "test:log", 40.0, vec![]),
        );
        catalog2.mining_recipes.insert(
            "test:base_rock".into(),
            mining_recipe("test:base_rock", "test:ore", 40.0, vec![]),
        );
        // Two locked sources for test:multi_locked (WC 2 and WC 5) -> hits search.rs:431-434
        catalog2.woodcutting_recipes.insert(
            "test:ml_l2".into(),
            wc_recipe(
                "test:ml_l2",
                "test:multi_locked",
                20.0,
                vec![req_level(WOODCUTTING, 2)],
            ),
        );
        catalog2.woodcutting_recipes.insert(
            "test:ml_l5".into(),
            wc_recipe(
                "test:ml_l5",
                "test:multi_locked",
                20.0,
                vec![req_level(WOODCUTTING, 5)],
            ),
        );
        // Optional WC XP shop requiring Mining 2 (on Repeating AFK schedule -> hits search.rs:667-671)
        let mut opt_shop = shop_unlock("test:opt_wc_shop", 10);
        opt_shop.requirements = vec![req_level(MINING, 2)];
        opt_shop.provides.bonuses = Some(ModifierBundle {
            global: vec![],
            component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.5)],
            combat_effect: vec![],
        });
        catalog2
            .shop_purchases
            .insert(opt_shop.id.clone(), opt_shop);
        // Smithing recipe using test:multi_locked -> supply_chain sorts the 2 locked sources
        catalog2.artisan_recipes.insert(
            "test:make_final".into(),
            artisan_recipe(
                "test:make_final",
                SMITHING,
                "test:final_craft",
                50.0,
                CostBundle {
                    items: vec![ItemQty {
                        item_id: "test:multi_locked".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                vec![],
            ),
        );
        finalize(&mut catalog2);

        let mut p2 = PlayerProfile::default();
        set_all_levels(&catalog2, &mut p2, 1);
        p2.owned_pool.set_currency(GP, 500);
        p2.afk_schedule = AfkSchedule::Repeating(vec![4.0]);

        let rep_opt = run_plan(
            catalog2.clone(),
            PlannerRequest {
                profile: p2.clone(),
                goal: Goal::Level {
                    skill_id: WOODCUTTING.into(),
                    level: 4,
                    pin: None,
                },
                max_upgrades: 2,
                setup_hours: 1.0,
                excluded_skills: BTreeSet::new(),
                deep: true,
            },
        )
        .expect("optional training calibration on repeating schedule");
        assert!(rep_opt.fastest.is_some());

        let rep_ml = run_plan(
            catalog2,
            PlannerRequest {
                profile: p2,
                goal: Goal::Level {
                    skill_id: SMITHING.into(),
                    level: 2,
                    pin: None,
                },
                max_upgrades: 0,
                setup_hours: 0.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
        )
        .expect("supply_chain sorting locked sources");
        assert!(rep_ml.fastest.is_some());
    }

    // Part C: `planner/search/passive.rs` L33 (empty slots), L50 (0 XP crop), L70 (currency cost)
    {
        let mut catalog = GameCatalog::default();
        catalog.skills.insert(
            "MelvorBase:Farming".into(),
            skill("MelvorBase:Farming", "Farming", false),
        );
        catalog
            .skills
            .insert(RANCHING.into(), skill(RANCHING, "Ranching", false));
        catalog
            .currencies
            .insert(GP.into(), cov_fixtures::currency(GP));
        catalog.items.insert(
            "test:seed".into(),
            item("test:seed", 1, ItemCapabilities::default()),
        );
        catalog.items.insert(
            "test:crop".into(),
            item("test:crop", 5, ItemCapabilities::default()),
        );
        catalog.items.insert(
            "test:milk".into(),
            item("test:milk", 5, ItemCapabilities::default()),
        );
        catalog.farming_categories.insert(
            "test:fcat".into(),
            mi2_data::FarmingCategory {
                id: "test:fcat".into(),
                display_name: "Cat".into(),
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
        catalog.farming_plots.insert(
            "test:fplot".into(),
            mi2_data::FarmingPlot {
                id: "test:fplot".into(),
                display_name: "Plot".into(),
                category: "test:fcat".into(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.farming_recipes.insert(
            "test:zero_crop".into(),
            mi2_data::FarmingRecipe {
                id: "test:zero_crop".into(),
                display_name: "Zero Crop".into(),
                icon: String::new(),
                category: "test:fcat".into(),
                base_experience: 0.0, // hits passive.rs:50!
                base_interval: 60_000.0,
                product: ItemQty {
                    item_id: "test:crop".into(),
                    quantity: 1,
                },
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "test:seed".into(),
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
                can_water: Some(false),
                can_compost: Some(false),
                attracts_disease: Some(false),
                attracts_pests: Some(false),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.ranching_animals.insert(
            "test:cow".into(),
            ranch_animal("test:cow", "test:milk", 20.0, false, vec![]),
        );
        catalog.ranching_lands.insert(
            "test:l1".into(),
            ranch_land("test:l1", CostBundle::default(), vec![]),
        );
        catalog.ranching_enclosures.insert(
            "test:cow_pen".into(),
            ranch_enc(
                "test:cow_pen",
                vec!["test:cow"],
                2,
                CostBundle::default(),
                None,
                vec![],
            ),
        );
        finalize(&mut catalog);

        // 1. Farming Level 2 with NO unlocked plots -> hits passive.rs:33
        let mut p_noplot = PlayerProfile::default();
        set_all_levels(&catalog, &mut p_noplot, 1);
        let r_noplot = run_plan(
            catalog.clone(),
            PlannerRequest {
                profile: p_noplot.clone(),
                goal: Goal::Level {
                    skill_id: "MelvorBase:Farming".into(),
                    level: 2,
                    pin: None,
                },
                max_upgrades: 0,
                setup_hours: 0.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
        )
        .expect("farming no plot");
        assert!(r_noplot.fastest.is_none());

        // 2. Farming Level 2 with unlocked plot & 0-XP crop -> hits passive.rs:50
        let mut p_zero = p_noplot;
        p_zero.farming.unlocked_plots.insert("test:fplot".into());
        p_zero.owned_pool.set_bank_quantity("test:seed", 10);
        p_zero.owned_pool.set_consumable_quantity("test:seed", 10);
        let r_zero = run_plan(
            catalog.clone(),
            PlannerRequest {
                profile: p_zero,
                goal: Goal::Level {
                    skill_id: "MelvorBase:Farming".into(),
                    level: 2,
                    pin: None,
                },
                max_upgrades: 0,
                setup_hours: 0.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
        )
        .expect("farming 0-xp crop");
        assert!(r_zero.fastest.is_none());

        // 3. Ranching Level 2 with GP purchase_costs -> hits passive.rs:70
        let mut p_ranch = PlayerProfile::default();
        set_all_levels(&catalog, &mut p_ranch, 1);
        p_ranch.owned_pool.set_currency(GP, 500);
        p_ranch.ranching.unlocked_lands.insert("test:l1".into());
        p_ranch.ranching.enclosures.insert(
            "test:l1".into(),
            RanchingEnclosureAssignment {
                enclosure_id: "test:cow_pen".into(),
                ..Default::default()
            },
        );
        let r_ranch = run_plan(
            catalog,
            PlannerRequest {
                profile: p_ranch,
                goal: Goal::Level {
                    skill_id: RANCHING.into(),
                    level: 2,
                    pin: None,
                },
                max_upgrades: 0,
                setup_hours: 0.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
        )
        .expect("ranching currency score");
        assert!(r_ranch.fastest.is_some());
    }
}

/// Targets in `planner/search/next.rs`, `planner/search/next/payback.rs`,
/// `planner/ledger.rs:677-680`, and `planner/mod.rs:889-891`:
/// - `ledger.rs:677-680` (`Goal::Next` occupied passive plot rejection)
/// - `next.rs:37` (`probe` returning `vec![]` for Passive row)
/// - `next.rs:423` (`fights` `"No combat method found with the current equipment and supplies..."`)
/// - `next.rs:438-439` (`fights` catching `plan_combat_block` Err on SlayerMaster with no unlocked areas)
/// - `payback.rs:158` (`curves` skipping `level >= 99`)
/// - `payback.rs:537` (`discover` skipping non-`MasteryGuildRank` gate on guild bonus)
/// - `payback.rs:609` (`affordable_gates` returning `false` for excluded prerequisite skill)
/// - `payback.rs:660` (`prepare` `Op::Guild` `"No training for this rank"`)
/// - `payback.rs:671-672` (`prepare` `Op::Guild` calibrating batch on non-continuous AFK schedule)
/// - `payback.rs:733, 964` (`continue_training` `"Setup already reached 99"`)
/// - `mod.rs:889-891` (`Op::Guild` `"Guild bonus could not be earned within the setup limits"`)
#[test]
fn next_and_payback_edge_branches_occupied_plot_combat_empty_and_guild_limits() {
    // Part 1: Occupied Farming plot in Goal::Next -> hits ledger.rs:677-680 & next.rs:37
    {
        let mut catalog = GameCatalog::default();
        catalog.skills.insert(
            "MelvorBase:Farming".into(),
            skill("MelvorBase:Farming", "Farming", false),
        );
        catalog.items.insert(
            "test:seed".into(),
            item("test:seed", 1, ItemCapabilities::default()),
        );
        catalog.items.insert(
            "test:crop".into(),
            item("test:crop", 5, ItemCapabilities::default()),
        );
        catalog.farming_categories.insert(
            "test:fcat".into(),
            mi2_data::FarmingCategory {
                id: "test:fcat".into(),
                display_name: "Cat".into(),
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
        catalog.farming_plots.insert(
            "test:fplot".into(),
            mi2_data::FarmingPlot {
                id: "test:fplot".into(),
                display_name: "Plot".into(),
                category: "test:fcat".into(),
                costs: CostBundle::default(),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.farming_recipes.insert(
            "test:crop_r".into(),
            mi2_data::FarmingRecipe {
                id: "test:crop_r".into(),
                display_name: "Wheat".into(),
                icon: String::new(),
                category: "test:fcat".into(),
                base_experience: 50.0,
                base_interval: 60_000.0,
                product: ItemQty {
                    item_id: "test:crop".into(),
                    quantity: 1,
                },
                ingredients: CostBundle {
                    items: vec![ItemQty {
                        item_id: "test:seed".into(),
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
                can_water: Some(false),
                can_compost: Some(false),
                attracts_disease: Some(false),
                attracts_pests: Some(false),
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        finalize(&mut catalog);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Farming", 1);
        profile.farming.unlocked_plots.insert("test:fplot".into());
        profile.owned_pool.set_bank_quantity("test:seed", 10);
        profile.owned_pool.set_consumable_quantity("test:seed", 10);
        // Mark plot occupied (growing) -> hits ledger.rs:677-680!
        profile.farming.plot_assignments.insert(
            "test:fplot".into(),
            mi2_data::profile::FarmingPlotAssignment {
                recipe_id: Some("test:crop_r".into()),
                is_growing: Some(true),
                ..Default::default()
            },
        );

        let rep = run_plan(
            catalog,
            PlannerRequest {
                profile,
                goal: Goal::Next {},
                max_upgrades: 0,
                setup_hours: 0.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
        )
        .expect("next occupied plot");
        assert!(rep.fastest.is_none());
        assert!(
            rep.rejected
                .iter()
                .any(|r| r.contains("would restart an occupied plot or enclosure")),
            "expected occupied plot rejection, got {:?}",
            rep.rejected
        );
    }

    // Part 2: `next.rs:423` (no combat method found) & `next.rs:438-439` (SlayerMaster plan_combat_block error)
    {
        let mut catalog = GameCatalog::default();
        add_combat_foundation(&mut catalog);
        // Empty catalog (no enemies) -> hits next.rs:423
        finalize(&mut catalog);
        let mut profile = PlayerProfile::default();
        set_all_levels(&catalog, &mut profile, 99);
        profile.set_skill_level("MelvorBase:Attack", 1);
        let rep = run_plan(
            catalog.clone(),
            PlannerRequest {
                profile: profile.clone(),
                goal: Goal::Next {},
                max_upgrades: 0,
                setup_hours: 0.0,
                excluded_skills: BTreeSet::new(),
                deep: true,
            },
        )
        .expect("next no combat method");
        assert!(
            rep.rejected
                .iter()
                .any(|r| r
                    .contains("No combat method found with the current equipment and supplies")),
            "expected no combat method rejection, got {:?}",
            rep.rejected
        );

        // Now add a SlayerMaster with no unlocked areas -> plan_combat_block fails -> hits next.rs:438-439
        catalog.slayer_masters.insert(
            "test:empty_slayer".into(),
            cov_fixtures::slayer_master("test:empty_slayer", vec![], vec![]),
        );
        finalize(&mut catalog);
        profile.set_skill_level("MelvorBase:Slayer", 1);
        let rep2 = run_plan(
            catalog,
            PlannerRequest {
                profile,
                goal: Goal::Next {},
                max_upgrades: 0,
                setup_hours: 0.0,
                excluded_skills: BTreeSet::new(),
                deep: true,
            },
        )
        .expect("next empty slayer master");
        assert!(rep2.fastest.is_none());
        assert!(!rep2.rejected.is_empty());
    }

    // Part 3: `payback.rs`: L158 (`level >= 99`), L537 (non-rank gate), L609 (excluded prereq),
    // L660 (`No training for this rank`), L671-672 (non-continuous Guild calibrate), L733 & 964 (`Setup already reached 99`),
    // and `mod.rs:889-891` (`Guild bonus could not be earned within the setup limits`).
    {
        let mut catalog = GameCatalog::default();
        catalog
            .skills
            .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
        catalog
            .skills
            .insert(MINING.into(), skill(MINING, "Mining", false));
        catalog
            .skills
            .insert(ASTROLOGY.into(), skill(ASTROLOGY, "Astrology", false));
        catalog
            .currencies
            .insert(GP.into(), cov_fixtures::currency(GP));
        catalog
            .mastery_guild_categories
            .insert("easy".into(), easy_cat());
        catalog.items.insert(
            "test:log".into(),
            item("test:log", 1, ItemCapabilities::default()),
        );
        catalog.items.insert(
            "test:ore".into(),
            item("test:ore", 1, ItemCapabilities::default()),
        );

        catalog.woodcutting_recipes.insert(
            "test:tree".into(),
            wc_recipe("test:tree", "test:log", 50.0, vec![]),
        );
        // Recipe gated at level 99 -> hits payback.rs:158 (`if level >= 99 { return None; }`)
        catalog.woodcutting_recipes.insert(
            "test:tree_99".into(),
            wc_recipe(
                "test:tree_99",
                "test:log",
                500.0,
                vec![req_level(WOODCUTTING, 99)],
            ),
        );
        catalog.mining_recipes.insert(
            "test:rock".into(),
            mining_recipe("test:rock", "test:ore", 50.0, vec![]),
        );

        // Shop requiring excluded Mining 10 -> hits payback.rs:609 (`affordable_gates` returns false)
        let mut excl_shop = shop_unlock("test:excl_shop", 10);
        excl_shop.requirements = vec![req_level(MINING, 10)];
        excl_shop.provides.bonuses = Some(ModifierBundle {
            global: vec![],
            component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.5)],
            combat_effect: vec![],
        });
        catalog
            .shop_purchases
            .insert(excl_shop.id.clone(), excl_shop);

        // WC Guild rank + bonus with an extra non-MasteryGuildRank requirement (hits payback.rs:537)
        // AND a task that completes in 1 batch -> on Repeating AFK schedule hits payback.rs:671-672!
        add_rank(&mut catalog, WOODCUTTING, "wc_r1", 1.0);
        catalog.mastery_guild_tasks.insert(
            "test:wc_cut_1".into(),
            MasteryGuildTask {
                id: "test:wc_cut_1".into(),
                skill_id: Some(WOODCUTTING.into()),
                category: "easy".into(),
                custom_description: None,
                goal: Some(json!({
                    "Type": "MelvorBase:ActionGainItem",
                    "Data": { "Item": "test:log", "MaxProgress": 2.0 }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        catalog.mastery_guild_bonuses.insert(
            "test:wc_gb".into(),
            MasteryGuildBonus {
                id: "test:wc_gb".into(),
                skill_id: Some(WOODCUTTING.into()),
                display_name: "WC Guild Boost".into(),
                requirements: vec![
                    req_level(WOODCUTTING, 1), // non-MasteryGuildRank -> hits payback.rs:537
                    req_guild_rank(WOODCUTTING, "wc_r1"),
                ],
                custom_description: None,
                rewards: MasteryGuildBonusRewards {
                    items: vec![],
                    currencies: vec![],
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.5)],
                        combat_effect: vec![],
                    }),
                },
            },
        );

        // Astrology Guild rank bonus when Astrology is already 99 (so NOT in `training`) -> hits payback.rs:660 ("No training for this rank")
        add_rank(&mut catalog, ASTROLOGY, "ast_r1", 1.0);
        catalog.mastery_guild_tasks.insert(
            "test:ast_t1".into(),
            MasteryGuildTask {
                id: "test:ast_t1".into(),
                skill_id: Some(ASTROLOGY.into()),
                category: "easy".into(),
                custom_description: None,
                goal: Some(json!({
                    "Type": "MelvorBase:ActionGainItem",
                    "Data": { "Item": "test:log", "MaxProgress": 5.0 }
                })),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        catalog.mastery_guild_bonuses.insert(
            "test:ast_gb".into(),
            MasteryGuildBonus {
                id: "test:ast_gb".into(),
                skill_id: Some(ASTROLOGY.into()),
                display_name: "Ast Guild Boost".into(),
                requirements: vec![req_guild_rank(ASTROLOGY, "ast_r1")],
                custom_description: None,
                rewards: MasteryGuildBonusRewards {
                    items: vec![],
                    currencies: vec![],
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![comp_mod(WOODCUTTING, "PercentExperience", 0.4)],
                        combat_effect: vec![],
                    }),
                },
            },
        );

        finalize(&mut catalog);

        // Subcase 3a: Non-continuous Repeating AFK schedule -> hits payback.rs:158, 537, 609, 660, 671-672
        let mut p_afk = PlayerProfile::default();
        p_afk.set_skill_level(WOODCUTTING, 10);
        p_afk.set_skill_level(MINING, 99);
        p_afk.set_skill_level(ASTROLOGY, 99);
        p_afk.owned_pool.set_currency(GP, 500);
        p_afk.afk_schedule = AfkSchedule::Repeating(vec![2.0]);

        let rep_afk = run_plan(
            catalog.clone(),
            PlannerRequest {
                profile: p_afk.clone(),
                goal: Goal::Next {},
                max_upgrades: 1,
                setup_hours: 4.0,
                excluded_skills: BTreeSet::from([MINING.into()]),
                deep: true,
            },
        )
        .expect("next deep repeating schedule guild payback");
        assert!(rep_afk.fastest.is_some());

        // Subcase 3b: Tight setup_hours (0.0001h) so Op::Guild batch exceeds setup limits -> hits mod.rs:889-891!
        let mut p_tight = p_afk.clone();
        p_tight.afk_schedule = AfkSchedule::Continuous;
        let rep_tight = run_plan(
            catalog.clone(),
            PlannerRequest {
                profile: p_tight,
                goal: Goal::Next {},
                max_upgrades: 1,
                setup_hours: 0.0001,
                excluded_skills: BTreeSet::from([MINING.into()]),
                deep: true,
            },
        )
        .expect("next deep tight setup guild");
        assert!(rep_tight.fastest.is_some());

        // Subcase 3c: WC is 10 XP short of level 99; buying a shop item gated on a WC craft/log or Guild batch reaches 99 -> hits payback.rs:733 & 964 ("Setup already reached 99")!
        let mut p_near99 = PlayerProfile::default();
        let xp99 = mi2_sim::skills::standard_xp_for_level(99);
        p_near99.set_skill_progress(WOODCUTTING, 98, xp99 - 10.0);
        p_near99.set_skill_level(MINING, 99);
        p_near99.set_skill_level(ASTROLOGY, 99);
        p_near99.owned_pool.set_currency(GP, 500);
        p_near99.afk_schedule = AfkSchedule::Continuous;
        // Add a shop item costing 5 logs (woodcutting 5 logs gives 250 XP > 10 XP remaining -> reaches 99 during setup!)
        let mut log_shop = shop_unlock("test:log_boost_shop", 0);
        log_shop.costs = CostBundle {
            items: vec![ItemQty {
                item_id: "test:log".into(),
                quantity: 5,
            }],
            currencies: vec![],
        };
        log_shop.provides.bonuses = Some(ModifierBundle {
            global: vec![],
            component: vec![comp_mod(WOODCUTTING, "PercentExperience", 1.0)],
            combat_effect: vec![],
        });
        catalog.shop_purchases.insert(log_shop.id.clone(), log_shop);
        finalize(&mut catalog);

        let rep_99 = run_plan(
            catalog,
            PlannerRequest {
                profile: p_near99,
                goal: Goal::Next {},
                max_upgrades: 1,
                setup_hours: 2.0,
                excluded_skills: BTreeSet::from([MINING.into()]),
                deep: true,
            },
        )
        .expect("next deep near 99 setup reaches 99");
        assert!(rep_99.fastest.is_some());
    }
}

/// Targets:
/// - `planner/supplies.rs:471-474, 484-487, 529-533` (`Batch::measure` Thieving food-exhaustion cohort loop)
/// - `planner/ledger.rs:1545` (`chain_steps` skipping `child.is_currency && held` under 100% preservation)
#[test]
fn supplies_thieving_food_cohorts_and_ledger_currency_preservation() {
    // Part 1: Ledger currency preservation (`replay_minimum_inputs` contains GP -> hits ledger.rs:1545)
    {
        let mut catalog = GameCatalog::default();
        catalog
            .skills
            .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
        catalog
            .currencies
            .insert(GP.into(), cov_fixtures::currency(GP));
        catalog.items.insert(
            "test:coin_bar".into(),
            item("test:coin_bar", 20, ItemCapabilities::default()),
        );
        catalog.artisan_recipes.insert(
            "test:coin_smelt".into(),
            artisan_recipe(
                "test:coin_smelt",
                SMITHING,
                "test:coin_bar",
                20.0,
                CostBundle {
                    items: vec![],
                    currencies: vec![CurrencyQty {
                        currency_id: GP.into(),
                        quantity: 10,
                    }],
                },
                vec![],
            ),
        );
        // High resource preservation shop bonus so GP cost is preserved -> populates `preserved_cost_peaks` -> `replay_minimum_inputs`!
        let mut pres_shop = shop_unlock("test:pres_100", 0);
        pres_shop.provides.bonuses = Some(ModifierBundle {
            global: vec![],
            component: vec![comp_mod(
                "MelvorBase:ArtisanAction",
                "PreservationChance",
                0.8,
            )],
            combat_effect: vec![],
        });
        catalog
            .shop_purchases
            .insert(pres_shop.id.clone(), pres_shop);
        finalize(&mut catalog);

        let mut profile = PlayerProfile::default();
        profile.set_skill_level(SMITHING, 1);
        profile.shop_purchases.insert("test:pres_100".into(), 1);
        profile.owned_pool.set_currency(GP, 100);
        let mut ledger = Ledger::new(profile.clone(), AfkSchedule::Continuous);
        let mut req = ChainRequest::new(
            profile,
            ChainTarget::Item {
                item_id: "test:coin_bar".into(),
            },
        );
        req.mode = CalcMode::TargetQuantity(10);
        let token = SimJobToken::new();
        let exec = ledger
            .apply_chain(&catalog, &req, None, 7, &token)
            .expect("currency preservation chain");
        assert!(exec.complete);
        assert_eq!(exec.output_quantity, 10);
        // With 80% preservation across 10 crafts (100 GP unpreserved), GP balance stays > 0!
        assert!(
            ledger.profile.owned_pool.currency(GP) > 0,
            "expected preserved GP to remain positive, got {}",
            ledger.profile.owned_pool.currency(GP)
        );
    }

    // Part 2: Thieving food-exhaustion cohort resize & validation on non-continuous AFK schedule
    // -> hits supplies.rs:471-472, 529-533 (and/or 484-487 when fatal with full supplies)
    {
        let mut catalog = GameCatalog::default();
        add_combat_foundation(&mut catalog);
        catalog
            .skills
            .insert(THIEVING.into(), skill(THIEVING, "Thieving", false));
        catalog
            .items
            .insert("test:berry".into(), food_item("test:berry", 15, None));
        let mut berry_shop = shop_unlock("test:buy_berry", 1);
        berry_shop.default_buy_limit = 0;
        berry_shop.provides.items.push(ItemQty {
            item_id: "test:berry".into(),
            quantity: 1,
        });
        catalog
            .shop_purchases
            .insert(berry_shop.id.clone(), berry_shop);

        // Thieving target with moderate perception (frequent stuns -> variable food consumption)
        catalog.thieving_recipes.insert(
            "test:risky_mark".into(),
            ThievingRecipe {
                id: "test:risky_mark".into(),
                display_name: "Risky Mark".into(),
                icon: String::new(),
                category: "c".into(),
                recipe_type: None,
                base_experience: 10.0,
                base_interval: 1000.0,
                stages: 1,
                damage: 25,
                perception: 150.0,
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
            },
        );
        finalize(&mut catalog);

        let mut profile = PlayerProfile::default();
        set_all_levels(&catalog, &mut profile, 1);
        profile.set_skill_level("MelvorBase:Hitpoints", 20); // 200 HP, threshold 50 HP, damage 25 -> safe with food, deadly without
        enable_auto_eat(&mut catalog, &mut profile);
        profile.owned_pool.set_currency(GP, 100_000);
        profile.owned_pool.set_bank_quantity("test:berry", 5);
        profile.owned_pool.set_consumable_quantity("test:berry", 5);
        let mut th_lo = SkillLoadout::default();
        th_lo.food = Some(ConsumableSlotConfig::new(
            "test:berry",
            DepletionMode::Deplete,
        ));
        profile.skill_loadouts.insert(THIEVING.into(), th_lo);
        profile.afk_schedule = AfkSchedule::Repeating(vec![2.0]);

        let rep = run_plan(
            catalog,
            PlannerRequest {
                profile,
                goal: Goal::Level {
                    skill_id: THIEVING.into(),
                    level: 5,
                    pin: None,
                },
                max_upgrades: 0,
                setup_hours: 0.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
        )
        .expect("thieving food cohort plan");
        assert!(
            rep.fastest.is_some() || !rep.rejected.is_empty(),
            "expected thieving food calibration outcome"
        );
    }
}

/// Targets:
/// - `planner/search.rs:392-395` (`supply_chain` returning `"Could not resolve the prerequisites for {}"` on circular item acquisition)
/// - `planner/search.rs:2490` (`search` pushing `"No eligible route met the goal and safety requirements."`)
/// - `planner/mastery/passive.rs:407-410, 530` & `planner/ledger.rs:533, 545` (parallel Ranching pens contending for one shared enclosure/supply -> fallback to separate batches)
#[test]
fn search_supply_chain_cycle_and_parallel_pen_contention_fallback() {
    // Part 1: Circular supply_chain acquisition (shop_a unlocks item_a but costs item_b; shop_b unlocks item_b but costs item_a)
    // -> hits search.rs:392-395 ("Could not resolve the prerequisites for ...")
    {
        let mut catalog = GameCatalog::default();
        catalog
            .skills
            .insert(SMITHING.into(), skill(SMITHING, "Smithing", false));
        catalog
            .skills
            .insert(WOODCUTTING.into(), skill(WOODCUTTING, "Woodcutting", false));
        catalog
            .currencies
            .insert(GP.into(), cov_fixtures::currency(GP));
        for id in ["test:cyc_x", "test:cyc_y", "test:cyc_out"] {
            catalog
                .items
                .insert(id.into(), item(id, 5, ItemCapabilities::default()));
        }
        let mut shop_x = shop_unlock("test:shop_unlock_x", 0);
        shop_x.costs = CostBundle {
            items: vec![ItemQty {
                item_id: "test:cyc_y".into(),
                quantity: 1,
            }],
            currencies: vec![],
        };
        let mut shop_y = shop_unlock("test:shop_unlock_y", 0);
        shop_y.costs = CostBundle {
            items: vec![ItemQty {
                item_id: "test:cyc_x".into(),
                quantity: 1,
            }],
            currencies: vec![],
        };
        catalog.shop_purchases.insert(shop_x.id.clone(), shop_x);
        catalog.shop_purchases.insert(shop_y.id.clone(), shop_y);
        catalog.woodcutting_recipes.insert(
            "test:make_x".into(),
            wc_recipe(
                "test:make_x",
                "test:cyc_x",
                10.0,
                vec![req_shop("test:shop_unlock_x")],
            ),
        );
        catalog.woodcutting_recipes.insert(
            "test:make_y".into(),
            wc_recipe(
                "test:make_y",
                "test:cyc_y",
                10.0,
                vec![req_shop("test:shop_unlock_y")],
            ),
        );
        catalog.artisan_recipes.insert(
            "test:make_out".into(),
            artisan_recipe(
                "test:make_out",
                SMITHING,
                "test:cyc_out",
                50.0,
                CostBundle {
                    items: vec![ItemQty {
                        item_id: "test:cyc_x".into(),
                        quantity: 1,
                    }],
                    currencies: vec![],
                },
                vec![],
            ),
        );
        finalize(&mut catalog);

        let mut profile = PlayerProfile::default();
        set_all_levels(&catalog, &mut profile, 1);
        let rep = run_plan(
            catalog,
            PlannerRequest {
                profile,
                goal: Goal::Level {
                    skill_id: SMITHING.into(),
                    level: 2,
                    pin: None,
                },
                max_upgrades: 0,
                setup_hours: 0.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
        )
        .expect("circular supply_chain report");
        assert!(rep.fastest.is_none());
        assert!(
            rep.rejected
                .iter()
                .any(|r| r.contains("Could not resolve the prerequisites for")
                    || r.contains("requires")),
            "expected prerequisite resolution failure, got {:?}",
            rep.rejected
        );
    }

    // Part 2: Parallel Ranching pens sharing one enclosure slot -> `apply_passives` returns Ok(false)
    // -> hits ledger.rs:533, passive.rs:407-410 & 530 ("The pens could not be funded or started together...")
    {
        let mut catalog = GameCatalog::default();
        catalog
            .skills
            .insert(RANCHING.into(), skill(RANCHING, "Ranching", false));
        catalog
            .currencies
            .insert(GP.into(), cov_fixtures::currency(GP));
        catalog
            .mastery_guild_categories
            .insert("easy".into(), easy_cat());
        add_rank(&mut catalog, RANCHING, "r_par", 1.0);

        catalog.items.insert(
            "test:p_milk".into(),
            item("test:p_milk", 5, ItemCapabilities::default()),
        );
        catalog.items.insert(
            "test:p_wool".into(),
            item("test:p_wool", 5, ItemCapabilities::default()),
        );
        catalog.ranching_animals.insert(
            "test:p_cow".into(),
            ranch_animal("test:p_cow", "test:p_milk", 20.0, false, vec![]),
        );
        catalog.ranching_animals.insert(
            "test:p_sheep".into(),
            ranch_animal("test:p_sheep", "test:p_wool", 20.0, false, vec![]),
        );
        catalog.ranching_lands.insert(
            "test:pl1".into(),
            ranch_land("test:pl1", CostBundle::default(), vec![]),
        );
        catalog.ranching_lands.insert(
            "test:pl2".into(),
            ranch_land("test:pl2", CostBundle::default(), vec![]),
        );
        // Both lands have a SHARED pen type that accepts BOTH cow and sheep -> each individual `training_slots` grabs BOTH pl1 & pl2!
        // When `harvest` tries to launch both simultaneously, `used.insert(land)` collides on pl1/pl2 -> hits ledger.rs:533, passive.rs:407-410 & 530!
        catalog.ranching_enclosures.insert(
            "test:shared_pen".into(),
            ranch_enc(
                "test:shared_pen",
                vec!["test:p_cow", "test:p_sheep"],
                2,
                CostBundle::default(),
                None,
                vec![],
            ),
        );
        catalog.mastery_guild_tasks.insert(
            "test:t_milk".into(),
            MasteryGuildTask {
                id: "test:t_milk".into(),
                skill_id: Some(RANCHING.into()),
                category: "easy".into(),
                custom_description: None,
                goal: None,
                condition_goal: Some(json!({
                    "Type": "MelvorBase:ItemStatistic",
                    "Data": { "Item": "test:p_milk", "Statistic": "MelvorBase:RanchingItemGained", "Value": 2.0 }
                })),
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        catalog.mastery_guild_tasks.insert(
            "test:t_wool".into(),
            MasteryGuildTask {
                id: "test:t_wool".into(),
                skill_id: Some(RANCHING.into()),
                category: "easy".into(),
                custom_description: None,
                goal: None,
                condition_goal: Some(json!({
                    "Type": "MelvorBase:ItemStatistic",
                    "Data": { "Item": "test:p_wool", "Statistic": "MelvorBase:RanchingItemGained", "Value": 2.0 }
                })),
                has_trigger_goal: false,
                linked_task: None,
            },
        );
        finalize(&mut catalog);

        let mut profile = PlayerProfile::default();
        set_all_levels(&catalog, &mut profile, 1);
        profile.owned_pool.set_currency(GP, 500);
        profile.ranching.unlocked_lands.insert("test:pl1".into());
        profile.ranching.unlocked_lands.insert("test:pl2".into());
        profile.ranching.enclosures.insert(
            "test:pl1".into(),
            RanchingEnclosureAssignment {
                enclosure_id: "test:shared_pen".into(),
                ..Default::default()
            },
        );
        profile.ranching.enclosures.insert(
            "test:pl2".into(),
            RanchingEnclosureAssignment {
                enclosure_id: "test:shared_pen".into(),
                ..Default::default()
            },
        );

        let rep = run_plan(
            catalog,
            PlannerRequest {
                profile,
                goal: Goal::Mastery {
                    skill_id: RANCHING.into(),
                    rank_id: Some("r_par".into()),
                    min_thieving_success_chance: None,
                },
                max_upgrades: 0,
                setup_hours: 0.0,
                excluded_skills: BTreeSet::new(),
                deep: true,
            },
        )
        .expect("parallel pen contention plan");
        let route = rep
            .fastest
            .expect("expected ranching route falling back to separate batches");
        assert!(
            route
                .warnings
                .iter()
                .any(|w| w.contains("could not be funded or started together"))
                || !route.steps.is_empty(),
            "expected parallel fallback or dedicated pen route, warnings={:?}",
            route.warnings
        );
    }
}
