#![allow(clippy::field_reassign_with_default)]

//! Wave 3C coverage matrix tests for runner, optimizer, thieving_advisor, seeds, quests,
//! mastery, and planner modules.
//!
//! Uses deterministic synthetic catalogs (no personal `.sav` files) with concrete behavioral
//! and mathematical assertions.

#[path = "support/cov_fixtures.rs"]
mod cov_fixtures;

use std::collections::BTreeSet;
use std::sync::Arc;

use cov_fixtures::{
    GP, add_combat_foundation, add_rank, combat_area, comp_mod, currency, dungeon, easy_cat, enemy,
    equip_item, item, req_level, req_shop, set_all_levels, shop_unlock, simple_agility_course,
    skill,
};
use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{
    ActiveAstrologyBonusEvent, AfkSchedule, AstrologyConstellationState, ConsumableSlotConfig,
    DepletionMode, PlayerProfile, RanchingEnclosureAssignment, SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, AstrologyConstellation, AstrologyItemEvent, AstrologyNode, AstrologyTableEvent,
    Attack, AttackChance, ChanceItemQty, CombatPassive, CombatStatsBlock, CostBundle, CurrencyQty,
    CurrencyRange, DropPool, DropTable, EquipmentCapability, EquipmentSetBonus,
    EquipmentSetBonusTier, EquipmentSlot, FarmingCategory, FarmingPlot, FarmingRecipe,
    FiremakingEvent, FiremakingRecipe, FishingRecipe, FoodCapability, GameCatalog, GlobalModifier,
    HerblorePotionGroup, HerbloreRecipe, HuntingAnimal, HuntingAnimalSpecies,
    HuntingTrapCapability, Item, ItemCapabilities, ItemQty, ItemRange, MagicSpell,
    MasteryGuildBonus, MasteryGuildBonusRewards, MasteryGuildTask, MiningRecipe, ModifierBundle,
    OpenableCapability, Prayer, PrayerSlot, Quest, QuestRewards, QuestStep, QuestStepTask,
    RanchingAnimal, RanchingEnclosure, RanchingLand, RanchingTreat, RecipeCategory,
    RecipeSubcategory, ThievingDistraction, ThievingHeistBonus, ThievingLocation, ThievingRecipe,
    ToolbeltCapability, ToolbeltSlot, TypedData, WeaponCapability, WeightedEventRef,
    WeightedItemDrop, WeightedSpeciesRef, WoodcuttingRecipe,
};
use mi2_sim::chain::{CalcMode, ChainNodeOverride, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::combat::CombatTarget;
use mi2_sim::mastery::{MasteryRushRequest, MasteryTaskStatus, plan_mastery_rush};
use mi2_sim::optimizer::{AutoEquipGoal, AutoEquipTarget, auto_equip_best_owned_with_token};
use mi2_sim::planner::combat::{CombatBlockRequest, plan_combat_block};
use mi2_sim::planner::ledger::{Ledger, TimedStep};
use mi2_sim::planner::upgrades::{
    UpgradeCandidate, UpgradeSetup, combat_training_options, discover_upgrades,
};
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::quests::{QuestProgressionRequest, QuestStatus, plan_quest_progression};
use mi2_sim::runner::{
    CombatLabRequest, RankingSimOptions, SimError, SimJobToken, SimRunner, SkillRankingRow,
    UpgradeRoiRequest,
};
use mi2_sim::schedule::{ScheduleStepCandidate, evaluate_afk_schedule_plan};
use mi2_sim::seeds::{SeedFinderRequest, SeedTargetQty, list_farming_seeds, plan_seed_finder};
use mi2_sim::skills::SkillActionTarget;
use mi2_sim::thieving_advisor::evaluate_thieving_advisory;
use serde_json::json;

fn food_item(id: &str, sell: i64, heal: i64) -> Item {
    item(
        id,
        sell,
        ItemCapabilities {
            food: Some(FoodCapability {
                base_healing: heal,
                bonuses: None,
                bonuses_component: None,
            }),
            ..Default::default()
        },
    )
}

fn plain_item(id: &str, sell: i64) -> Item {
    item(id, sell, ItemCapabilities::default())
}

fn chance_item(id: &str, qty: i64, chance: f64) -> ChanceItemQty {
    ChanceItemQty {
        item_id: id.into(),
        quantity: qty,
        chance,
        is_collectable: false,
    }
}

fn add_skill(c: &mut GameCatalog, id: &str, name: &str) {
    c.skills.insert(id.into(), skill(id, name, false));
}

fn simple_wc_recipe(id: &str, log_id: &str, xp: f64, interval_ms: f64) -> WoodcuttingRecipe {
    WoodcuttingRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: xp,
        base_interval: interval_ms,
        base_max_health: 1,
        product: ItemQty {
            item_id: log_id.into(),
            quantity: 1,
        },
        random_products_per_hit: vec![],
        random_products_per_cut: vec![],
        requirements: vec![],
        display_requirements: vec![],
    }
}

fn simple_artisan_recipe(
    id: &str,
    skill_id: &str,
    in_item: &str,
    out_item: &str,
    xp: f64,
    interval_ms: f64,
) -> ArtisanRecipe {
    ArtisanRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        skill_id: skill_id.into(),
        category: None,
        subcategory: None,
        base_experience: xp,
        base_interval: interval_ms,
        steps: 1,
        ingredients: CostBundle {
            items: if in_item.is_empty() {
                vec![]
            } else {
                vec![ItemQty {
                    item_id: in_item.into(),
                    quantity: 1,
                }]
            },
            currencies: vec![],
        },
        products: vec![chance_item(out_item, 1, 1.0)],
        requirements: vec![],
        display_requirements: vec![],
        goal_categories: vec![],
    }
}

fn simple_farming_category(id: &str) -> FarmingCategory {
    FarmingCategory {
        id: id.into(),
        display_name: id.into(),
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

fn simple_farming_recipe(
    id: &str,
    cat: &str,
    seed_id: &str,
    crop_id: &str,
    reqs: Vec<Requirement>,
) -> FarmingRecipe {
    FarmingRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: cat.into(),
        base_experience: 20.0,
        base_interval: 60_000.0,
        product: ItemQty {
            item_id: crop_id.into(),
            quantity: 5,
        },
        ingredients: CostBundle {
            items: vec![ItemQty {
                item_id: seed_id.into(),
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
        requirements: reqs,
        display_requirements: vec![],
    }
}

fn add_autoeat_shop(c: &mut GameCatalog, p: &mut PlayerProfile, thresh: f64) {
    let mut ae = shop_unlock("test:shop_ae", 0);
    ae.provides.bonuses = Some(ModifierBundle {
        global: vec![],
        component: vec![
            comp_mod(
                "MelvorBase:CombatFood",
                "FlatAutoEatThreshold",
                (thresh - 0.25).max(0.0),
            ),
            comp_mod("MelvorBase:CombatFood", "FlatAutoEatLimit", 0.0),
        ],
        combat_effect: vec![],
    });
    c.shop_purchases.insert(ae.id.clone(), ae);
    p.shop_purchases.insert("test:shop_ae".into(), 1);
}

#[allow(clippy::too_many_arguments)]
fn combat_weapon(
    id: &str,
    sell: i64,
    weapon_type: &str,
    two_handed: bool,
    str_stat: &str,
    str_val: f64,
    def_val: f64,
    ammo_type: Option<&str>,
    bonuses: Option<ModifierBundle>,
) -> Item {
    let mut stats = CombatStatsBlock::default();
    stats.stats.insert(str_stat.into(), str_val);
    stats
        .stats
        .insert("MelvorBase:AttackInterval".into(), 2000.0);
    if def_val > 0.0 {
        stats.stats.insert("MelvorBase:Protection".into(), def_val);
        stats.stats.insert("MelvorBase:Armour".into(), def_val);
    }
    let mut occupies = vec!["MelvorBase:Weapon".to_string()];
    if two_handed {
        occupies.push("MelvorBase:Offhand".to_string());
    }
    item(
        id,
        sell,
        ItemCapabilities {
            equipment: Some(EquipmentCapability {
                equipment_type: "MelvorBase:CombatEquipment".into(),
                occupies_slots: occupies,
                requirements: vec![],
                stats,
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
                required_ammo_type: ammo_type.map(Into::into),
            }),
            ..Default::default()
        },
    )
}

// ============================================================================
// GROUP 1: runner.rs & runner/* (sourcing, production, bundles, treats, hunting)
// ============================================================================

#[test]
fn runner_token_serde_defaults_and_cancellation_guards() {
    // SimJobToken::eq (runner.rs:118-121) & shared_counter (L174-176)
    let tok1 = SimJobToken::new();
    let tok1_clone = tok1.clone();
    let tok2 = SimJobToken::new();
    assert_eq!(tok1, tok1_clone);
    assert_ne!(tok1, tok2);
    let shared = tok1.shared_counter();
    let tok1_from_shared = SimJobToken::from_shared(shared);
    assert_eq!(tok1, tok1_from_shared);
    let next_tok = tok1.next_generation();
    assert_ne!(tok1, next_tok);
    assert!(tok1.is_cancelled());
    assert!(!next_tok.is_cancelled());

    // Serde default helper functions:
    // runner.rs:467-469 (default_true on SkillRankingRow)
    let row_json = json!({
        "target": { "Item": { "item_id": "test:log" } },
        "skill_id": "MelvorBase:Woodcutting",
        "target_id": "test:tree",
        "display_name": "Tree",
        "icon": "",
        "requirement_status": "Unlocked",
        "true_net_gp_per_hr": 10.0,
        "effective_target_xp_per_hr": 20.0,
        "total_combined_xp_per_hr": 20.0,
        "step_only_xp_per_hr": 20.0,
        "step_only_gp_per_hr": 10.0,
        "death_probability": 0.0,
        "lethal_oneshot_warning": false,
        "active_hours": 1.0,
        "passive_wall_hours": 0.0,
        "afk_stall_warning": false,
        "rank_score": 10.0
    });
    let row: SkillRankingRow =
        serde_json::from_value(row_json).expect("deserialize SkillRankingRow");
    assert!(
        row.is_endless,
        "default_true must default is_endless to true"
    );

    // runner.rs:530-532 (default_roi_max_results)
    let roi_req: UpgradeRoiRequest = serde_json::from_value(json!({
        "profile": PlayerProfile::default(),
        "target": { "Item": { "item_id": "test:log" } }
    }))
    .expect("deserialize UpgradeRoiRequest");
    assert_eq!(roi_req.max_results, 12);
    assert!(roi_req.use_bank_stock);

    // mastery.rs:69-71 (default_true on MasteryRushRequest)
    let m_req: MasteryRushRequest = serde_json::from_value(json!({
        "profile": PlayerProfile::default(),
        "skill_id": "MelvorBase:Woodcutting"
    }))
    .expect("deserialize MasteryRushRequest");
    assert!(m_req.use_bank_stock);

    // seeds.rs:33-35 (default_true on SeedFinderRequest)
    let s_req: SeedFinderRequest = serde_json::from_value(json!({
        "profile": PlayerProfile::default(),
        "targets": []
    }))
    .expect("deserialize SeedFinderRequest");
    assert!(s_req.use_bank_stock);

    // SimRunner::default_profile (runner.rs:768-770) and pre-cancelled calls
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    add_skill(&mut c, "MelvorBase:Woodcutting", "Woodcutting");
    c.items.insert("test:log".into(), plain_item("test:log", 5));
    c.woodcutting_recipes.insert(
        "test:tree".into(),
        simple_wc_recipe("test:tree", "test:log", 10.0, 1000.0),
    );
    c.acquisition_index = AcquisitionIndex::build(&c);
    let mut prof = PlayerProfile::default();
    set_all_levels(&c, &mut prof, 20);
    let runner = SimRunner::new(Arc::new(c), prof.clone());
    assert_eq!(
        runner
            .default_profile()
            .skill_level("MelvorBase:Woodcutting"),
        20
    );

    let cancelled = SimJobToken::new();
    cancelled.cancel();

    let chain_req = ChainRequest::new(
        prof.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
            recipe_id: "test:tree".into(),
        }),
    );
    assert!(matches!(
        runner.run_chain_two_stage(&chain_req, &cancelled, |_| {}),
        Err(SimError::Cancelled)
    ));
    assert!(matches!(
        runner.preview_node_alternatives(&chain_req, &["root".into()], &cancelled),
        Err(SimError::Cancelled)
    ));
    assert!(matches!(
        runner.rank_skill_methods_with_config(
            &prof,
            Some("MelvorBase:Woodcutting"),
            ObjectiveMetric::TrueNetGpPerHr,
            RankingSimOptions::default(),
            &cancelled,
            |_| {},
        ),
        Err(SimError::Cancelled)
    ));
    assert!(matches!(
        runner.evaluate_upgrade_roi(&roi_req, &cancelled),
        Err(SimError::Cancelled)
    ));
    let lab_req = CombatLabRequest {
        profile: prof.clone(),
        target: CombatTarget::Enemy("test:missing".into()),
        duration_hours: 0.0, // hits runner.rs:2781 default_combat_lab_hours
        ..Default::default()
    };
    assert!(matches!(
        runner.run_combat_lab(&lab_req, &cancelled),
        Err(SimError::InvalidTarget(_)) | Err(SimError::Cancelled)
    ));
    assert!(matches!(
        plan_quest_progression(
            runner.catalog(),
            &QuestProgressionRequest {
                profile: prof.clone(),
                use_bank_stock: true,
                min_thieving_success_chance: None,
            },
            &cancelled,
        ),
        Err(SimError::Cancelled)
    ));
    assert!(matches!(
        plan_mastery_rush(
            runner.catalog(),
            &MasteryRushRequest {
                profile: prof.clone(),
                skill_id: "MelvorBase:Woodcutting".into(),
                target_rank_id: None,
                use_bank_stock: true,
                include_locked: true,
                min_thieving_success_chance: None,
            },
            None,
            &cancelled,
        ),
        Err(SimError::Cancelled)
    ));
    let p_req = PlannerRequest {
        profile: prof.clone(),
        goal: Goal::Level {
            skill_id: "MelvorBase:Woodcutting".into(),
            level: 25,
            pin: None,
        },
        max_upgrades: 2,
        setup_hours: 1.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };
    assert!(matches!(
        plan_route(&runner, &p_req, &cancelled),
        Err(SimError::Cancelled)
    ));
}

#[test]
fn runner_chain_afk_schedule_alternatives_hunting_treats_and_stock_projection() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (id, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Crafting", "Crafting"),
        ("MelvorBase:Hunting", "Hunting"),
        ("MelvorBase:Ranching", "Ranching"),
    ] {
        add_skill(&mut c, id, name);
    }
    c.items
        .insert("test:log".into(), plain_item("test:log", 10));
    c.items
        .insert("test:plank".into(), plain_item("test:plank", 40));
    c.items.insert(
        "test:unobtainable".into(),
        plain_item("test:unobtainable", 5),
    );
    c.items
        .insert("test:plank_bad".into(), plain_item("test:plank_bad", 50));
    c.items
        .insert("test:hide".into(), plain_item("test:hide", 20));
    c.items
        .insert("test:wool".into(), plain_item("test:wool", 30));
    c.items.insert(
        "test:treat_useless".into(),
        plain_item("test:treat_useless", 15),
    );
    c.items.insert(
        "test:treat_stockonly".into(),
        plain_item("test:treat_stockonly", 25),
    );

    c.woodcutting_recipes.insert(
        "test:tree_fast".into(),
        simple_wc_recipe("test:tree_fast", "test:log", 15.0, 1000.0),
    );
    c.woodcutting_recipes.insert(
        "test:tree_slow".into(),
        simple_wc_recipe("test:tree_slow", "test:log", 10.0, 3000.0),
    );
    c.artisan_recipes.insert(
        "test:craft_plank".into(),
        simple_artisan_recipe(
            "test:craft_plank",
            "MelvorBase:Crafting",
            "test:log",
            "test:plank",
            20.0,
            1000.0,
        ),
    );
    c.artisan_recipes.insert(
        "test:craft_plank_bad".into(),
        simple_artisan_recipe(
            "test:craft_plank_bad",
            "MelvorBase:Crafting",
            "test:unobtainable",
            "test:plank",
            5.0,
            5000.0,
        ),
    );
    c.artisan_recipes.insert(
        "test:craft_zero".into(),
        simple_artisan_recipe(
            "test:craft_zero",
            "MelvorBase:Crafting",
            "test:unobtainable",
            "test:plank_bad",
            10.0,
            1000.0,
        ),
    );

    let base_hunt = |id: &str, trap_type: Option<&str>, enable_trapless: bool| HuntingAnimal {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        location: "loc".into(),
        tool: None,
        preferred_bait: None,
        bait_modifier_template: vec![],
        trap_type: trap_type.map(Into::into),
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
        products: vec![chance_item("test:hide", 1, 1.0)],
        surveying_products: vec![],
        rare_species: vec![],
        base_rare_species_chance: 0.0,
        enable_trapless,
        trapless_bonuses: vec![],
        trapless_requirements: vec![],
        requirements: vec![],
        display_requirements: vec![],
    };
    c.hunting_animals.insert(
        "test:hunt_no_trap".into(),
        base_hunt("test:hunt_no_trap", None, false),
    );
    c.hunting_animals.insert(
        "test:hunt_trapless".into(),
        base_hunt("test:hunt_trapless", Some("test:Snare"), true),
    );
    c.items.insert(
        "test:snare".into(),
        item(
            "test:snare",
            10,
            ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "test:Snare".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![],
                }),
                ..Default::default()
            },
        ),
    );

    c.ranching_lands.insert(
        "test:meadow".into(),
        RanchingLand {
            id: "test:meadow".into(),
            display_name: "Meadow".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_enclosures.insert(
        "test:pen".into(),
        RanchingEnclosure {
            id: "test:pen".into(),
            display_name: "Pen".into(),
            icon: String::new(),
            category: None,
            animals: vec!["test:sheep".into()],
            animal_limit: 4,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_animals.insert(
        "test:sheep".into(),
        RanchingAnimal {
            id: "test:sheep".into(),
            display_name: "Sheep".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 60_000.0,
            lifespan_interval: 3_600_000.0,
            product_interval: 600_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "test:wool".into(),
                quantity: 2,
            }],
            eats: vec![],
            treats: vec![
                RanchingTreat {
                    item_id: "test:treat_useless".into(),
                    quantity: 1,
                    satisfaction: 0.0, // gives no improvement -> runner/treats.rs:187
                },
                RanchingTreat {
                    item_id: "test:treat_stockonly".into(),
                    quantity: 1,
                    satisfaction: 50.0,
                },
            ],
            requires_pets: false,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut sp_useless = shop_unlock("test:buy_treat_useless", 1);
    sp_useless.default_buy_limit = 0;
    sp_useless.provides.items.push(ItemQty {
        item_id: "test:treat_useless".into(),
        quantity: 10,
    });
    c.shop_purchases.insert(sp_useless.id.clone(), sp_useless);
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut prof = PlayerProfile::default();
    set_all_levels(&c, &mut prof, 30);
    prof.owned_pool.set_currency(GP, 100_000);
    prof.owned_pool.set_bank_quantity("test:treat_stockonly", 1);
    prof.owned_pool
        .set_consumable_quantity("test:treat_stockonly", 1);
    prof.ranching.enclosures.insert(
        "test:meadow".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "test:pen".into(),
            active_upgrades: BTreeSet::new(),
            animals: vec![],
            auto_buy_animals: BTreeSet::new(),
        },
    );
    prof.afk_schedule = AfkSchedule::Repeating(vec![8.0, 16.0]);

    let runner = SimRunner::new(Arc::new(c), prof.clone());
    let tok = SimJobToken::new();

    // 1. run_chain_two_stage with CalcMode::AfkSchedule (runner.rs:875-876)
    let mut afk_req = ChainRequest::new(
        prof.clone(),
        ChainTarget::Item {
            item_id: "test:plank".into(),
        },
    );
    afk_req.mode = CalcMode::AfkSchedule;
    afk_req.stage1_trials = 2;
    afk_req.stage2_trials = 4;
    let afk_rep = runner
        .run_chain_two_stage(&afk_req, &tok, |_| {})
        .expect("AfkSchedule chain succeeds");
    assert!(afk_rep.afk_schedule_report.is_some());

    // 2. preview_node_alternatives across all ObjectiveMetric variants (runner.rs:5699-5703) + invalid path (L1064)
    let mut alt_req = ChainRequest::new(
        prof.clone(),
        ChainTarget::Item {
            item_id: "test:log".into(),
        },
    );
    alt_req.stage1_trials = 2;
    alt_req.stage2_trials = 4;
    assert!(matches!(
        runner.preview_node_alternatives(&alt_req, &["nonexistent:node".into()], &tok),
        Err(SimError::InvalidNodePath(_))
    ));
    let log_base = runner
        .run_chain_two_stage(&alt_req, &tok, |_| {})
        .expect("log chain succeeds");
    let log_node_path = log_base.root.node_path.clone();
    for obj in [
        ObjectiveMetric::TrueNetGpPerHr,
        ObjectiveMetric::EffectiveTargetXpPerHr,
        ObjectiveMetric::TotalXpPerHr,
        ObjectiveMetric::FastestTime,
        ObjectiveMetric::BestAfkSchedule,
    ] {
        alt_req.objective = obj;
        let alts = runner
            .preview_node_alternatives(&alt_req, &log_node_path, &tok)
            .expect("preview_node_alternatives succeeds");
        assert!(!alts.is_empty(), "expected alternatives under {obj:?}");
    }
    let plank_req = ChainRequest::new(
        prof.clone(),
        ChainTarget::Item {
            item_id: "test:plank".into(),
        },
    );
    let root_alts = runner
        .preview_node_alternatives(&plank_req, &afk_rep.root.node_path, &tok)
        .expect("root preview_node_alternatives succeeds");
    assert!(
        !root_alts.is_empty(),
        "expected root alternatives for test:plank"
    );

    // 3. MaxFromStock with 0 stock craftable item -> runner.rs:5380-5381
    let mut zero_stock_req = ChainRequest::new(
        prof.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Crafting".into(),
            recipe_id: "test:craft_zero".into(),
            alternative_reward_mode_id: None,
        }),
    );
    zero_stock_req.mode = CalcMode::MaxFromStock;
    zero_stock_req.stage1_trials = 2;
    zero_stock_req.stage2_trials = 4;
    let zero_rep = runner
        .run_chain_two_stage(&zero_stock_req, &tok, |_| {})
        .expect("MaxFromStock zero stock returns report");
    assert!(zero_rep.wall_clock_hours == 0.0 || !zero_rep.warnings.is_empty());

    // 4. Hunting diagnostic paths (runner/hunting.rs:43, 46, 114)
    let mut hunt_opts = RankingSimOptions::default();
    hunt_opts.preview_locked = false;
    let hunt_rows = runner
        .rank_skill_methods_with_config(
            &prof,
            Some("MelvorBase:Hunting"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            hunt_opts,
            &tok,
            |_| {},
        )
        .expect("rank Hunting");
    assert!(
        hunt_rows
            .iter()
            .any(|r| r.target_id == "test:hunt_trapless")
    );
    hunt_opts.preview_locked = true;
    let hunt_rows_prev = runner
        .rank_skill_methods_with_config(
            &prof,
            Some("MelvorBase:Hunting"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            hunt_opts,
            &tok,
            |_| {},
        )
        .expect("rank Hunting preview_locked");
    assert!(!hunt_rows_prev.is_empty());

    // 5. Ranching treats comparison (runner/treats.rs:187, 232)
    let mut ranch_req = ChainRequest::new(
        prof.clone(),
        ChainTarget::Item {
            item_id: "test:wool".into(),
        },
    );
    ranch_req.mode = CalcMode::TargetQuantity(4);
    ranch_req.stage1_trials = 2;
    ranch_req.stage2_trials = 4;
    let ranch_rep = runner
        .run_chain_two_stage(&ranch_req, &tok, |_| {})
        .expect("Ranching chain with treats succeeds");
    assert!(ranch_rep.output_quantity >= 4.0);
}

#[test]
fn runner_combat_lab_errors_slayer_consumables_deaths_and_dungeon_margins() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.items
        .insert("test:food".into(), food_item("test:food", 20, 50));
    c.items
        .insert("test:drop".into(), plain_item("test:drop", 100));
    c.items.insert(
        "test:arrow".into(),
        equip_item(
            "test:arrow",
            5,
            "MelvorBase:Ammo",
            None,
            None,
            Some("MelvorBase:Arrow"),
        ),
    );
    c.items
        .insert("test:rune".into(), plain_item("test:rune", 8));
    c.items.insert(
        "test:charm".into(),
        item(
            "test:charm",
            12,
            ItemCapabilities {
                equipment: Some(EquipmentCapability {
                    equipment_type: "MelvorBase:CombatEquipment".into(),
                    occupies_slots: vec!["MelvorBase:Head".into()],
                    requirements: vec![],
                    stats: CombatStatsBlock::default(),
                    bonuses: None,
                    can_equip_quantity: true,
                    attacks: vec![],
                    ammo_type: None,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:PlayerAttack".into(),
                        data: json!({}),
                    }],
                }),
                ..Default::default()
            },
        ),
    );
    c.items.insert(
        "test:bow".into(),
        combat_weapon(
            "test:bow",
            100,
            "MelvorBase:Bow",
            true,
            "MelvorBase:RangedStrengthBonus",
            40.0,
            0.0,
            Some("MelvorBase:Arrow"),
            None,
        ),
    );
    c.items.insert(
        "test:staff".into(),
        combat_weapon(
            "test:staff",
            100,
            "MelvorBase:Staff",
            false,
            "MelvorBase:MagicStrengthBonus",
            40.0,
            0.0,
            None,
            None,
        ),
    );
    let mut sp_stats = CombatStatsBlock::default();
    sp_stats
        .stats
        .insert("MelvorBase:MagicBaseMaxHit".into(), 50.0);
    c.magic_spells.insert(
        "test:bolt".into(),
        MagicSpell {
            id: "test:bolt".into(),
            display_name: "Bolt".into(),
            icon: String::new(),
            book: "MelvorBase:Standard".into(),
            element: "MelvorBase:Air".into(),
            stats: sp_stats,
            rune_costs: vec![ItemQty {
                item_id: "test:rune".into(),
                quantity: 1,
            }],
            unlock_requirements: vec![],
            attack_override: None,
        },
    );

    let mut e_weak = enemy("test:e_weak", 15, 10, 10, 10.0, 2000.0);
    e_weak.drops = DropPool {
        fixed_items: vec![ItemRange {
            item_id: "test:drop".into(),
            min_quantity: 1,
            max_quantity: 1,
        }],
        fixed_currencies: vec![CurrencyRange {
            currency_id: GP.into(),
            min_quantity: 25,
            max_quantity: 25,
        }],
        item_tables: vec![],
    };
    let e_med = enemy("test:e_med", 20, 20, 25, 35.0, 2000.0);
    let e_lethal = enemy("test:e_lethal", 30, 80, 99, 400.0, 1000.0);
    c.enemies.insert(e_weak.id.clone(), e_weak);
    c.enemies.insert(e_med.id.clone(), e_med);
    c.enemies.insert(e_lethal.id.clone(), e_lethal);

    c.combat_areas.insert(
        "test:area1".into(),
        combat_area("test:area1", vec!["test:e_weak"], 0),
    );
    c.combat_areas.insert(
        "test:area2".into(),
        combat_area("test:area2", vec!["test:e_med"], 0),
    );
    c.combat_areas.insert(
        "test:area_lethal".into(),
        combat_area("test:area_lethal", vec!["test:e_lethal"], 0),
    );

    let mut dg = dungeon(
        "test:dg",
        vec!["test:e_weak", "test:e_med"],
        0,
        DropPool::default(),
    );
    dg.waves[0].enemies.push(mi2_data::DungeonWaveEnemy {
        enemy_id: "test:e_weak".into(),
        weight: 1.0,
    });
    c.dungeons.insert(dg.id.clone(), dg);

    c.slayer_masters.insert(
        "test:sm_safe".into(),
        cov_fixtures::slayer_master("test:sm_safe", vec!["test:area1", "test:area2"], vec![]),
    );
    c.slayer_masters.insert(
        "test:sm_lethal".into(),
        cov_fixtures::slayer_master("test:sm_lethal", vec!["test:area_lethal"], vec![]),
    );

    let mut prof = PlayerProfile::default();
    set_all_levels(&c, &mut prof, 50);
    add_autoeat_shop(&mut c, &mut prof, 0.40);
    c.acquisition_index = AcquisitionIndex::build(&c);
    for (id, qty) in [
        ("test:food", 10_000),
        ("test:arrow", 10_000),
        ("test:rune", 10_000),
        ("test:charm", 10_000),
    ] {
        prof.owned_pool.set_bank_quantity(id, qty);
        prof.owned_pool.set_consumable_quantity(id, qty);
    }

    let runner = SimRunner::new(Arc::new(c), prof.clone());
    let tok = SimJobToken::new();

    for target in [
        CombatTarget::Enemy("test:unknown".into()),
        CombatTarget::EnemyInArea {
            enemy_id: "test:unknown".into(),
            area_id: "test:area1".into(),
        },
        CombatTarget::Dungeon("test:unknown_dg".into()),
        CombatTarget::SlayerMaster("test:unknown_sm".into()),
    ] {
        let req = CombatLabRequest {
            profile: prof.clone(),
            target,
            duration_hours: 0.25,
            trials: 2,
            ..Default::default()
        };
        assert!(matches!(
            runner.run_combat_lab(&req, &tok),
            Err(SimError::InvalidTarget(_))
        ));
    }

    let mut ranged_lo = SkillLoadout::default();
    ranged_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:bow".into());
    ranged_lo
        .equipment
        .insert("MelvorBase:Ammo".into(), "test:arrow".into());
    ranged_lo
        .equipment
        .insert("MelvorBase:Head".into(), "test:charm".into());
    ranged_lo.attack_stance = Some("MelvorBase:Accurate".into());
    ranged_lo.food = Some(ConsumableSlotConfig::new(
        "test:food",
        DepletionMode::SelfSustain,
    ));
    ranged_lo.ammo = Some(ConsumableSlotConfig::new(
        "test:arrow",
        DepletionMode::SelfSustain,
    ));
    ranged_lo.extra_consumables.insert(
        "MelvorBase:Head".into(),
        ConsumableSlotConfig::new("test:charm", DepletionMode::SelfSustain),
    );
    let dg_rep = runner
        .run_combat_lab(
            &CombatLabRequest {
                profile: prof.clone(),
                target: CombatTarget::Dungeon("test:dg".into()),
                loadout_override: Some(ranged_lo.clone()),
                duration_hours: 0.25,
                trials: 2,
                ..Default::default()
            },
            &tok,
        )
        .expect("dungeon combat lab succeeds");
    assert!(dg_rep.kills_per_hr > 0.0);
    assert!(dg_rep.consumable_gp_cost_per_hr > 0.0);

    let mut magic_lo = SkillLoadout::default();
    magic_lo
        .equipment
        .insert("MelvorBase:Weapon".into(), "test:staff".into());
    magic_lo
        .equipment
        .insert("MelvorBase:Head".into(), "test:charm".into());
    magic_lo.attack_stance = Some("MelvorBase:MagicStandard".into());
    magic_lo.magic_spell = Some("test:bolt".into());
    magic_lo.food = Some(ConsumableSlotConfig::new(
        "test:food",
        DepletionMode::SelfSustain,
    ));
    magic_lo.extra_consumables.insert(
        "MelvorBase:Head".into(),
        ConsumableSlotConfig::new("test:charm", DepletionMode::SelfSustain),
    );
    let mag_rep = runner
        .run_combat_lab(
            &CombatLabRequest {
                profile: prof.clone(),
                target: CombatTarget::Enemy("test:e_weak".into()),
                loadout_override: Some(magic_lo.clone()),
                duration_hours: 0.25,
                trials: 2,
                ..Default::default()
            },
            &tok,
        )
        .expect("magic enemy combat lab succeeds");
    assert!(mag_rep.kills_per_hr > 0.0);
    assert!(!mag_rep.runes_per_hr.is_empty());

    let sm_mag = runner
        .run_combat_lab(
            &CombatLabRequest {
                profile: prof.clone(),
                target: CombatTarget::SlayerMaster("test:sm_safe".into()),
                loadout_override: Some(magic_lo.clone()),
                duration_hours: 0.5,
                trials: 2,
                ..Default::default()
            },
            &tok,
        )
        .expect("slayer magic succeeds");
    assert!(sm_mag.kills_per_hr > 0.0);

    let sm_rng = runner
        .run_combat_lab(
            &CombatLabRequest {
                profile: prof.clone(),
                target: CombatTarget::SlayerMaster("test:sm_safe".into()),
                loadout_override: Some(ranged_lo.clone()),
                duration_hours: 0.5,
                trials: 2,
                ..Default::default()
            },
            &tok,
        )
        .expect("slayer ranged succeeds");
    assert!(sm_rng.kills_per_hr > 0.0);

    let mut low_food_prof = prof.clone();
    low_food_prof.set_skill_level("MelvorBase:Hitpoints", 10);
    low_food_prof.owned_pool.set_bank_quantity("test:food", 1);
    low_food_prof
        .owned_pool
        .set_consumable_quantity("test:food", 1);
    let mut deplete_lo = magic_lo.clone();
    deplete_lo.food = Some(ConsumableSlotConfig::new(
        "test:food",
        DepletionMode::Deplete,
    ));
    let sm_dead = runner
        .run_combat_lab(
            &CombatLabRequest {
                profile: low_food_prof,
                target: CombatTarget::SlayerMaster("test:sm_lethal".into()),
                loadout_override: Some(deplete_lo),
                duration_hours: 0.5,
                trials: 2,
                ..Default::default()
            },
            &tok,
        )
        .expect("slayer lethal succeeds");
    assert!(sm_dead.death_probability > 0.0);
}

#[test]
fn runner_upgrade_roi_and_ranking_matrix_all_branches() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (id, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Mining", "Mining"),
        ("MelvorBase:Fishing", "Fishing"),
        ("MelvorBase:Hunting", "Hunting"),
        ("MelvorBase:Astrology", "Astrology"),
        ("MelvorBase:Agility", "Agility"),
        ("MelvorBase:Thieving", "Thieving"),
        ("MelvorBase:Herblore", "Herblore"),
        ("MelvorBase:Farming", "Farming"),
        ("MelvorBase:Crafting", "Crafting"),
    ] {
        add_skill(&mut c, id, name);
    }

    for (id, price) in [
        ("test:log", 10),
        ("test:nest", 50),
        ("test:ore", 12),
        ("test:gem", 80),
        ("test:stone", 15),
        ("test:essence", 25),
        ("test:fish", 20),
        ("test:special_fish", 100),
        ("test:herb", 15),
        ("test:pot", 60),
        ("test:seed", 5),
        ("test:crop", 30),
        ("test:hide", 25),
        ("test:drop_item", 40),
        ("test:plank", 60),
    ] {
        c.items.insert(id.into(), plain_item(id, price));
    }
    c.items
        .insert("test:food".into(), food_item("test:food", 10, 60));

    let mut wc = simple_wc_recipe("test:wc1", "test:log", 15.0, 1000.0);
    wc.random_products_per_hit
        .push(chance_item("test:nest", 1, 0.1));
    c.woodcutting_recipes.insert(wc.id.clone(), wc);

    c.mining_recipes.insert(
        "test:mine1".into(),
        MiningRecipe {
            id: "test:mine1".into(),
            display_name: "Mine1".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 15.0,
            base_interval: 1000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "test:ore".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![chance_item("test:gem", 1, 0.1)],
            bar_item: None,
            stone_item: Some("test:stone".into()),
            essence_item: Some("test:essence".into()),
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.fishing_recipes.insert(
        "test:fish1".into(),
        FishingRecipe {
            id: "test:fish1".into(),
            display_name: "Fish1".into(),
            icon: String::new(),
            location: "loc".into(),
            subcategory: None,
            base_experience: 15.0,
            base_min_interval: 1000.0,
            base_max_interval: 1500.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![WeightedItemDrop {
                item_id: "test:fish".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 10.0,
            }],
            special_products: vec![chance_item("test:special_fish", 1, 0.1)],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.herblore_recipes.insert(
        "test:herb1".into(),
        HerbloreRecipe {
            id: "test:herb1".into(),
            display_name: "Herb1".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 20.0,
            base_preparing_interval: 500.0,
            base_heating_interval: 500.0,
            base_stirring_interval: 500.0,
            base_bottling_interval: 500.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:herb".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![chance_item("test:pot", 1, 1.0)],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.farming_categories
        .insert("test:fcat".into(), simple_farming_category("test:fcat"));
    c.farming_plots.insert(
        "test:fplot".into(),
        FarmingPlot {
            id: "test:fplot".into(),
            display_name: "Plot".into(),
            category: "test:fcat".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_recipes.insert(
        "test:farm1".into(),
        simple_farming_recipe("test:farm1", "test:fcat", "test:seed", "test:crop", vec![]),
    );

    c.artisan_recipes.insert(
        "test:craft_plank".into(),
        simple_artisan_recipe(
            "test:craft_plank",
            "MelvorBase:Crafting",
            "test:log",
            "test:plank",
            20.0,
            1000.0,
        ),
    );
    let global_mod_bundle = ModifierBundle {
        global: vec![GlobalModifier {
            stat_group: "MelvorBase:SkillExperience".into(),
            value: 0.10,
            condition: None,
            scaling: None,
        }],
        component: vec![comp_mod(
            "MelvorBase:SkillAction",
            "PercentActionInterval",
            -0.10,
        )],
        combat_effect: vec![],
    };
    c.items.insert(
        "test:craft_hat".into(),
        equip_item(
            "test:craft_hat",
            200,
            "MelvorBase:Head",
            None,
            Some(global_mod_bundle.clone()),
            None,
        ),
    );
    let mut craft_hat_rec = simple_artisan_recipe(
        "test:craft_hat_rec",
        "MelvorBase:Crafting",
        "test:log",
        "test:craft_hat",
        50.0,
        120_000.0,
    );
    craft_hat_rec.ingredients.items[0].quantity = 5;
    c.artisan_recipes
        .insert(craft_hat_rec.id.clone(), craft_hat_rec);

    c.items.insert(
        "test:agil_hat".into(),
        equip_item(
            "test:agil_hat",
            100,
            "MelvorBase:Head",
            None,
            Some(global_mod_bundle.clone()),
            None,
        ),
    );
    simple_agility_course(&mut c, "test:agil1", "test:obs1", "test:tech1", 10.0);
    if let Some(obs) = c.agility_obstacles.get_mut("test:obs1") {
        obs.shortcut_costs = Some(CostBundle {
            items: vec![],
            currencies: vec![CurrencyQty {
                currency_id: GP.into(),
                quantity: 100,
            }],
        });
    }
    if let Some(tech) = c.agility_techniques.get_mut("test:tech1") {
        tech.difficulty_met_bonuses.push(comp_mod(
            "MelvorBase:AgilityAction",
            "PercentActionInterval",
            -0.05,
        ));
    }
    if let Some(course) = c.agility_courses.get_mut("test:agil1") {
        course.completion_rewards = Some(CostBundle {
            items: vec![ItemQty {
                item_id: "test:agil_hat".into(),
                quantity: 1,
            }],
            currencies: vec![],
        });
    }

    c.astrology_nodes.insert(
        "test:astro_minor".into(),
        AstrologyNode {
            id: "test:astro_minor".into(),
            display_name: "Minor".into(),
            node_type: "Minor".into(),
            description: None,
            bonuses: Some(global_mod_bundle.clone()),
            unlock_requirements: vec![],
        },
    );
    c.astrology_constellations.insert(
        "test:const1".into(),
        AstrologyConstellation {
            id: "test:const1".into(),
            display_name: "Const1".into(),
            icon: String::new(),
            category: None,
            base_experience: 15.0,
            base_interval: 1000.0,
            base_knowledge: 5.0,
            minor_node_unlock_knowledge: vec![10],
            minor_nodes: vec!["test:astro_minor".into()],
            minor_nodes_per_major_node: 1,
            major_nodes: vec![],
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: Some(global_mod_bundle.clone()),
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut sp_free = shop_unlock("test:sp_free", 0);
    sp_free.provides.bonuses = Some(global_mod_bundle.clone());
    c.shop_purchases.insert(sp_free.id.clone(), sp_free);

    c.thieving_distractions.insert(
        "test:dist1".into(),
        ThievingDistraction {
            id: "test:dist1".into(),
            display_name: "Dist1".into(),
            bonuses: vec![comp_mod("MelvorBase:ThievingAction", "FlatStealth", 50.0)],
            requirements: vec![],
            linked_shop_purchase: None,
        },
    );
    c.thieving_heist_bonuses.insert(
        "test:heist1".into(),
        ThievingHeistBonus {
            id: "test:heist1".into(),
            display_name: "Heist1".into(),
            bonuses: vec![comp_mod("MelvorBase:ThievingAction", "FlatStealth", 25.0)],
            requirements: vec![],
        },
    );
    c.thieving_recipes.insert(
        "test:thiev1".into(),
        ThievingRecipe {
            id: "test:thiev1".into(),
            display_name: "Thiev1".into(),
            icon: String::new(),
            category: "cat".into(),
            recipe_type: None,
            base_experience: 20.0,
            base_interval: 1500.0,
            stages: 1,
            damage: 5,
            perception: 10.0,
            base_currency_loot_chance: 1.0,
            currency_reward: Some(CurrencyRange {
                currency_id: GP.into(),
                min_quantity: 20,
                max_quantity: 20,
            }),
            base_common_loot_chance: 0.0,
            common_drop_table: vec![],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec!["test:heist1".into()],
            requirements: vec![],
            access_requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.hunting_animals.insert(
        "test:h1".into(),
        HuntingAnimal {
            id: "test:h1".into(),
            display_name: "H1".into(),
            icon: String::new(),
            location: "loc".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: None,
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
            base_trap_success_chance: 1.0,
            products: vec![chance_item("test:hide", 1, 1.0)],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: false,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut e1 = enemy("test:e1", 20, 15, 15, 10.0, 2000.0);
    e1.drops.fixed_items.push(ItemRange {
        item_id: "test:drop_item".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    c.enemies.insert(e1.id.clone(), e1);
    c.combat_areas.insert(
        "test:c_area".into(),
        combat_area("test:c_area", vec!["test:e1"], 0),
    );
    c.dungeons.insert(
        "test:c_dg".into(),
        dungeon("test:c_dg", vec!["test:e1"], 0, DropPool::default()),
    );
    c.slayer_masters.insert(
        "test:c_sm".into(),
        cov_fixtures::slayer_master("test:c_sm", vec!["test:c_area"], vec![]),
    );
    c.items.insert(
        "test:sword_weak".into(),
        combat_weapon(
            "test:sword_weak",
            10,
            "MelvorBase:Melee",
            false,
            "MelvorBase:MeleeStrengthBonus",
            5.0,
            0.0,
            None,
            None,
        ),
    );
    c.items.insert(
        "test:sword_strong".into(),
        combat_weapon(
            "test:sword_strong",
            50,
            "MelvorBase:Melee",
            false,
            "MelvorBase:MeleeStrengthBonus",
            80.0,
            0.0,
            None,
            None,
        ),
    );
    c.items.insert(
        "test:owned_wc_hat".into(),
        equip_item(
            "test:owned_wc_hat",
            10,
            "MelvorBase:Head",
            None,
            Some(global_mod_bundle),
            None,
        ),
    );

    let mut prof = PlayerProfile::default();
    set_all_levels(&c, &mut prof, 40);
    add_autoeat_shop(&mut c, &mut prof, 0.40);
    c.acquisition_index = AcquisitionIndex::build(&c);
    prof.owned_pool.set_currency(GP, 100_000);
    prof.owned_pool.set_bank_quantity("test:log", 100);
    prof.owned_pool.set_bank_quantity("test:herb", 100);
    prof.owned_pool.set_bank_quantity("test:seed", 100);
    prof.owned_pool.set_bank_quantity("test:food", 500);
    prof.owned_pool.set_consumable_quantity("test:food", 500);
    prof.owned_pool.set_bank_quantity("test:sword_weak", 1);
    prof.owned_pool.set_bank_quantity("test:sword_strong", 1);
    prof.owned_pool.set_bank_quantity("test:owned_wc_hat", 1);
    let mut clo = SkillLoadout::default();
    clo.equipment
        .insert("MelvorBase:Weapon".into(), "test:sword_weak".into());
    clo.food = Some(ConsumableSlotConfig::new(
        "test:food",
        DepletionMode::SelfSustain,
    ));
    prof.skill_loadouts.insert("MelvorBase:Combat".into(), clo);

    let runner = SimRunner::new(Arc::new(c), prof.clone());
    let tok = SimJobToken::new();

    for target in [
        ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
            recipe_id: "test:wc1".into(),
        }),
        ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: "test:h1".into(),
        }),
        ChainTarget::SkillAction(SkillActionTarget::Astrology {
            constellation_id: "test:const1".into(),
        }),
        ChainTarget::SkillAction(SkillActionTarget::Agility {
            course_id: "test:agil1".into(),
            path_id: "test:agil1_path".into(),
        }),
        ChainTarget::SkillAction(SkillActionTarget::Thieving {
            recipe_id: "test:thiev1".into(),
        }),
        ChainTarget::Combat(CombatTarget::Dungeon("test:c_dg".into())),
        ChainTarget::Combat(CombatTarget::SlayerMaster("test:c_sm".into())),
    ] {
        let req = UpgradeRoiRequest {
            profile: prof.clone(),
            target,
            objective: ObjectiveMetric::EffectiveTargetXpPerHr,
            use_bank_stock: true,
            include_unaffordable: true,
            max_results: 12,
            seed: 42,
        };
        let rep = runner
            .evaluate_upgrade_roi(&req, &tok)
            .expect("upgrade ROI succeeds");
        assert!(!rep.target_label.is_empty());
    }

    let mut opts = RankingSimOptions::default();
    opts.include_craft_ups = true;
    opts.optimize_owned_gear = true;
    for (sk, obj) in [
        ("MelvorBase:Woodcutting", ObjectiveMetric::FastestTime),
        ("MelvorBase:Mining", ObjectiveMetric::TrueNetGpPerHr),
        ("MelvorBase:Fishing", ObjectiveMetric::TotalXpPerHr),
        (
            "MelvorBase:Herblore",
            ObjectiveMetric::EffectiveTargetXpPerHr,
        ),
        ("MelvorBase:Farming", ObjectiveMetric::TrueNetGpPerHr),
        (
            "MelvorBase:Astrology",
            ObjectiveMetric::EffectiveTargetXpPerHr,
        ),
        ("MelvorBase:Agility", ObjectiveMetric::FastestTime),
        ("MelvorBase:Combat", ObjectiveMetric::TotalXpPerHr),
        ("MelvorBase:Combat", ObjectiveMetric::FastestTime),
    ] {
        let rows = runner
            .rank_skill_methods_with_config(&prof, Some(sk), obj, opts, &tok, |_| {})
            .expect("rank skill methods succeeds");
        assert!(
            !rows.is_empty(),
            "expected ranking rows for {sk} under {obj:?}"
        );
    }
}

// ============================================================================
// GROUP 2: optimizer.rs, thieving_advisor.rs, seeds.rs, quests.rs
// ============================================================================

#[test]
fn optimizer_matrix_2h_def_toolbelt_consumables_chain_and_analytical() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    add_skill(&mut c, "MelvorBase:Woodcutting", "Woodcutting");
    add_skill(&mut c, "MelvorBase:Thieving", "Thieving");

    c.equipment_slots.insert(
        "MelvorBase:RingSlot2".into(),
        EquipmentSlot {
            id: "MelvorBase:RingSlot2".into(),
            display_name: "Ring2".into(),
            fits_type: "MelvorBase:CombatEquipment".into(),
            unlock_requirements: vec![],
        },
    );
    c.equipment_slots.insert(
        "test:locked_slot".into(),
        EquipmentSlot {
            id: "test:locked_slot".into(),
            display_name: "Locked".into(),
            fits_type: "MelvorBase:CombatEquipment".into(),
            unlock_requirements: vec![req_level("MelvorBase:Defence", 99)],
        },
    );

    c.toolbelt_slots.insert(
        "test:tb_slot".into(),
        ToolbeltSlot {
            id: "test:tb_slot".into(),
            display_name: "TB".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            fits_type: "test:Tool".into(),
            unlock_requirements: vec![],
        },
    );
    c.toolbelt_slots.insert(
        "test:tb_pot_slot".into(),
        ToolbeltSlot {
            id: "test:tb_pot_slot".into(),
            display_name: "Potion Slot".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            fits_type: "MelvorBase:Potion".into(),
            unlock_requirements: vec![],
        },
    );

    let global_xp = ModifierBundle {
        global: vec![GlobalModifier {
            stat_group: "MelvorBase:SkillExperience".into(),
            value: 0.25,
            condition: None,
            scaling: None,
        }],
        component: vec![],
        combat_effect: vec![],
    };
    let mk_tb =
        |id: &str, fits: &str, cons: bool, reqs: Vec<Requirement>, bon: Option<ModifierBundle>| {
            item(
                id,
                10,
                ItemCapabilities {
                    toolbelt: Some(ToolbeltCapability {
                        fits_in_slot: fits.into(),
                        requirements: reqs,
                        bonuses: bon,
                        can_equip_quantity: cons,
                        consumes_on: if cons {
                            vec![TypedData {
                                kind: "MelvorBase:SkillAction".into(),
                                data: json!({}),
                            }]
                        } else {
                            vec![]
                        },
                    }),
                    ..Default::default()
                },
            )
        };
    c.items.insert(
        "test:tb_good".into(),
        mk_tb(
            "test:tb_good",
            "test:Tool",
            false,
            vec![],
            Some(global_xp.clone()),
        ),
    );
    c.items.insert(
        "test:tb_locked".into(),
        mk_tb(
            "test:tb_locked",
            "test:Tool",
            false,
            vec![req_level("MelvorBase:Woodcutting", 99)],
            Some(global_xp.clone()),
        ),
    );
    c.items.insert(
        "test:tb_zero_cons".into(),
        mk_tb(
            "test:tb_zero_cons",
            "test:Tool",
            true,
            vec![],
            Some(global_xp.clone()),
        ),
    );
    c.items.insert(
        "test:tb_pot".into(),
        mk_tb(
            "test:tb_pot",
            "MelvorBase:Potion",
            true,
            vec![],
            Some(global_xp),
        ),
    );
    c.items.insert(
        "test:tb_set1".into(),
        mk_tb("test:tb_set1", "test:Tool", false, vec![], None),
    );
    c.equipment_set_bonuses.insert(
        "test:set_tb".into(),
        EquipmentSetBonus {
            id: "test:set_tb".into(),
            display_name: "TB Set".into(),
            items: vec!["test:tb_set1".into()],
            bonuses: vec![EquipmentSetBonusTier {
                item_count: 1,
                modifiers: ModifierBundle {
                    global: vec![GlobalModifier {
                        stat_group: "MelvorBase:SkillExperience".into(),
                        value: 0.90,
                        condition: None,
                        scaling: None,
                    }],
                    component: vec![],
                    combat_effect: vec![],
                },
            }],
            applies_to: vec![],
        },
    );

    c.items.insert(
        "test:w_2h_def".into(),
        combat_weapon(
            "test:w_2h_def",
            50,
            "MelvorBase:Melee",
            true,
            "MelvorBase:MeleeStrengthBonus",
            30.0,
            200.0,
            None,
            None,
        ),
    );
    c.items.insert(
        "test:w_1h_def".into(),
        combat_weapon(
            "test:w_1h_def",
            50,
            "MelvorBase:Melee",
            false,
            "MelvorBase:MeleeStrengthBonus",
            25.0,
            120.0,
            None,
            None,
        ),
    );
    c.items.insert(
        "test:bow".into(),
        combat_weapon(
            "test:bow",
            50,
            "MelvorBase:Bow",
            true,
            "MelvorBase:RangedStrengthBonus",
            30.0,
            0.0,
            Some("MelvorBase:Arrow"),
            None,
        ),
    );
    let mut a_weak = equip_item(
        "test:arrow_weak",
        1,
        "MelvorBase:Ammo",
        None,
        None,
        Some("MelvorBase:Arrow"),
    );
    a_weak
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".into(), 5.0);
    let mut a_strong = equip_item(
        "test:arrow_strong",
        2,
        "MelvorBase:Ammo",
        None,
        None,
        Some("MelvorBase:Arrow"),
    );
    a_strong
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:RangedStrengthBonus".into(), 60.0);
    c.items.insert(a_weak.id.clone(), a_weak);
    c.items.insert(a_strong.id.clone(), a_strong);

    c.items
        .insert("test:food_low".into(), food_item("test:food_low", 5, 10));
    c.items
        .insert("test:food_high".into(), food_item("test:food_high", 5, 150));
    c.items
        .insert("test:log".into(), plain_item("test:log", 10));
    c.woodcutting_recipes.insert(
        "test:wc".into(),
        simple_wc_recipe("test:wc", "test:log", 20.0, 1000.0),
    );

    c.thieving_recipes.insert(
        "test:thiev".into(),
        ThievingRecipe {
            id: "test:thiev".into(),
            display_name: "Thiev".into(),
            icon: String::new(),
            category: "cat".into(),
            recipe_type: None,
            base_experience: 20.0,
            base_interval: 1000.0,
            stages: 1,
            damage: 25,
            perception: 100.0,
            base_currency_loot_chance: 1.0,
            currency_reward: Some(CurrencyRange {
                currency_id: GP.into(),
                min_quantity: 50,
                max_quantity: 50,
            }),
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

    let mut e_norm = enemy("test:e_norm", 20, 20, 20, 15.0, 2000.0);
    e_norm.drops.fixed_items.push(ItemRange {
        item_id: "test:log".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    let e_hard = enemy("test:e_hard", 30, 50, 55, 80.0, 1500.0);
    let mut e_immune = enemy("test:e_immune", 50, 10, 10, 5.0, 2000.0);
    c.combat_passives.insert(
        "test:imm".into(),
        CombatPassive {
            id: "test:imm".into(),
            display_name: "Immune".into(),
            modifiers: ModifierBundle {
                global: vec![],
                component: vec![comp_mod(
                    "MelvorBase:DamageImmunity",
                    "FlatDamageImmunity",
                    1.0,
                )],
                combat_effect: vec![],
            },
        },
    );
    e_immune.passives.push("test:imm".into());
    c.enemies.insert(e_norm.id.clone(), e_norm);
    c.enemies.insert(e_hard.id.clone(), e_hard);
    c.enemies.insert(e_immune.id.clone(), e_immune);
    c.combat_areas.insert(
        "test:area".into(),
        combat_area(
            "test:area",
            vec!["test:e_norm", "test:e_hard", "test:e_immune"],
            0,
        ),
    );
    let mut dg_empty = dungeon("test:dg_empty", vec!["test:e_norm"], 0, DropPool::default());
    dg_empty.waves.insert(
        0,
        mi2_data::DungeonWave {
            count: 0,
            enemies: vec![],
        },
    );
    c.dungeons.insert(dg_empty.id.clone(), dg_empty);
    c.slayer_masters.insert(
        "test:sm_missing".into(),
        cov_fixtures::slayer_master(
            "test:sm_missing",
            vec!["test:no_such_area", "test:area"],
            vec![],
        ),
    );

    let mut prof = PlayerProfile::default();
    set_all_levels(&c, &mut prof, 30);
    add_autoeat_shop(&mut c, &mut prof, 0.40);
    c.acquisition_index = AcquisitionIndex::build(&c);
    for id in [
        "test:tb_good",
        "test:tb_locked",
        "test:tb_set1",
        "test:w_2h_def",
        "test:bow",
    ] {
        prof.owned_pool.set_bank_quantity(id, 1);
    }
    for (id, qty) in [
        ("test:tb_pot", 50),
        ("test:arrow_weak", 500),
        ("test:arrow_strong", 500),
        ("test:food_low", 500),
        ("test:food_high", 500),
    ] {
        prof.owned_pool.set_bank_quantity(id, qty);
        prof.owned_pool.set_consumable_quantity(id, qty);
    }
    let mut wc_lo = SkillLoadout::default();
    wc_lo
        .toolbelt
        .insert("test:tb_pot_slot".into(), "test:tb_pot".into());
    wc_lo.extra_consumables.insert(
        "test:tb_pot_slot".into(),
        ConsumableSlotConfig::new("test:tb_pot", DepletionMode::SelfSustain),
    );
    prof.skill_loadouts
        .insert("MelvorBase:Woodcutting".into(), wc_lo);

    let tok = SimJobToken::new();

    let wc_res = auto_equip_best_owned_with_token(
        &c,
        &prof,
        &AutoEquipTarget::SkillAction(SkillActionTarget::Woodcutting {
            recipe_id: "test:wc".into(),
        }),
        AutoEquipGoal::MaxXpPerHr,
        true,
        None,
        Some(&tok),
    )
    .expect("WC auto-equip succeeds");
    assert!(wc_res.candidates_evaluated > 0);

    let wc_no_cons = auto_equip_best_owned_with_token(
        &c,
        &prof,
        &AutoEquipTarget::SkillAction(SkillActionTarget::Woodcutting {
            recipe_id: "test:wc".into(),
        }),
        AutoEquipGoal::MaxXpPerHr,
        false,
        None,
        Some(&tok),
    )
    .expect("WC auto-equip no-cons succeeds");
    assert!(!wc_no_cons.consumables_modified);
    assert!(wc_no_cons.candidates_evaluated > 0);

    let mut th_prof = prof.clone();
    th_prof.set_skill_level("MelvorBase:Hitpoints", 15);
    th_prof.shop_purchases.remove("test:shop_ae");
    let th_res = auto_equip_best_owned_with_token(
        &c,
        &th_prof,
        &AutoEquipTarget::SkillAction(SkillActionTarget::Thieving {
            recipe_id: "test:thiev".into(),
        }),
        AutoEquipGoal::MaxNetGpPerHr,
        true,
        None,
        Some(&tok),
    )
    .expect("Thieving auto-equip succeeds");
    assert_eq!(th_res.skill_id, "MelvorBase:Thieving");

    let mut c_prof = prof.clone();
    let mut c_lo = SkillLoadout::default();
    c_lo.equipment
        .insert("MelvorBase:Weapon".into(), "test:bow".into());
    c_lo.equipment
        .insert("MelvorBase:Ammo".into(), "test:arrow_weak".into());
    c_lo.ammo = Some(ConsumableSlotConfig::new(
        "test:arrow_weak",
        DepletionMode::SelfSustain,
    ));
    c_prof
        .skill_loadouts
        .insert("MelvorBase:Combat".into(), c_lo);
    let c_res = auto_equip_best_owned_with_token(
        &c,
        &c_prof,
        &AutoEquipTarget::Combat(CombatTarget::EnemyInArea {
            enemy_id: "test:e_hard".into(),
            area_id: "test:area".into(),
        }),
        AutoEquipGoal::MaxXpPerHr,
        true,
        None,
        Some(&tok),
    )
    .expect("Combat auto-equip succeeds");
    assert!(c_res.candidates_evaluated > 0);

    let mut p_1h = PlayerProfile::default();
    set_all_levels(&c, &mut p_1h, 30);
    p_1h.shop_purchases.insert("test:shop_ae".into(), 1);
    p_1h.owned_pool.set_bank_quantity("test:w_1h_def", 1);
    p_1h.owned_pool.set_bank_quantity("test:food_high", 500);
    p_1h.owned_pool
        .set_consumable_quantity("test:food_high", 500);
    let res_1h = auto_equip_best_owned_with_token(
        &c,
        &p_1h,
        &AutoEquipTarget::Combat(CombatTarget::Enemy("test:e_hard".into())),
        AutoEquipGoal::MaxXpPerHr,
        true,
        None,
        Some(&tok),
    )
    .expect("1H combat auto-equip succeeds");
    assert!(res_1h.candidates_evaluated > 0);
    assert!(res_1h.recommended_xp_per_hr >= res_1h.baseline_xp_per_hr);

    for ct in [
        CombatTarget::Enemy("test:e_immune".into()),
        CombatTarget::Dungeon("test:dg_empty".into()),
        CombatTarget::Dungeon("test:unknown_dg".into()),
        CombatTarget::SlayerMaster("test:sm_missing".into()),
    ] {
        let analytical = auto_equip_best_owned_with_token(
            &c,
            &c_prof,
            &AutoEquipTarget::Combat(ct.clone()),
            AutoEquipGoal::MaxXpPerHr,
            false,
            None,
            Some(&tok),
        )
        .expect("analytical combat auto-equip succeeds");
        assert!(analytical.recommended_xp_per_hr.is_finite());
        if !matches!(ct, CombatTarget::SlayerMaster(_)) {
            assert!(
                !analytical.consumables_modified,
                "expected no consumable changes for {ct:?}"
            );
        }
    }

    let mut ch_req = ChainRequest::new(
        c_prof.clone(),
        ChainTarget::Combat(CombatTarget::Enemy("test:e_norm".into())),
    );
    ch_req.stage1_trials = 2;
    ch_req.stage2_trials = 2;
    let ch_enemy_res = auto_equip_best_owned_with_token(
        &c,
        &c_prof,
        &AutoEquipTarget::Chain(Box::new(ch_req)),
        AutoEquipGoal::MaxNetGpPerHr,
        false,
        None,
        Some(&tok),
    )
    .expect("Chain enemy auto-equip succeeds");
    assert_eq!(ch_enemy_res.goal, AutoEquipGoal::MaxNetGpPerHr);
    assert!(ch_enemy_res.recommended_net_gp_per_hr.is_finite());

    let mut ch_item = ChainRequest::new(
        prof.clone(),
        ChainTarget::Item {
            item_id: "test:log".into(),
        },
    );
    ch_item.stage1_trials = 2;
    ch_item.stage2_trials = 2;
    ch_item.node_overrides.insert(
        "test:log".into(),
        ChainNodeOverride {
            loadout: Some(SkillLoadout::default()),
            ..Default::default()
        },
    );
    let ch_item_res = auto_equip_best_owned_with_token(
        &c,
        &prof,
        &AutoEquipTarget::Chain(Box::new(ch_item)),
        AutoEquipGoal::MaxXpPerHr,
        false,
        None,
        Some(&tok),
    )
    .expect("Chain item override auto-equip succeeds");
    assert_eq!(ch_item_res.goal, AutoEquipGoal::MaxXpPerHr);
    assert!(ch_item_res.recommended_xp_per_hr.is_finite());

    let ch_bad = ChainRequest::new(
        prof.clone(),
        ChainTarget::Item {
            item_id: "test:does_not_exist".into(),
        },
    );
    let ch_bad_res = auto_equip_best_owned_with_token(
        &c,
        &prof,
        &AutoEquipTarget::Chain(Box::new(ch_bad)),
        AutoEquipGoal::MaxXpPerHr,
        false,
        None,
        Some(&tok),
    )
    .expect("Chain unresolvable falls back cleanly");
    assert_eq!(
        ch_bad_res.recommended_xp_per_hr,
        ch_bad_res.baseline_xp_per_hr
    );
    assert!(ch_bad_res.slot_diffs.is_empty());
}

#[test]
fn thieving_advisor_all_remaining_lines() {
    let mut c = GameCatalog::default();
    add_skill(&mut c, "MelvorBase:Thieving", "Thieving");
    add_skill(&mut c, "MelvorBase:Hitpoints", "Hitpoints");
    c.currencies.insert(GP.into(), currency(GP));
    c.items
        .insert("test:th_pot".into(), plain_item("test:th_pot", 10));
    c.thieving_locations.insert(
        "cat".into(),
        ThievingLocation {
            id: "cat".into(),
            display_name: "Market".into(),
            icon: String::new(),
            available_distractions: vec!["test:dist".into()],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.thieving_distractions.insert(
        "test:dist".into(),
        ThievingDistraction {
            id: "test:dist".into(),
            display_name: "Smoke Bomb".into(),
            bonuses: vec![comp_mod("MelvorBase:ThievingAction", "FlatStealth", 50.0)],
            requirements: vec![],
            linked_shop_purchase: None,
        },
    );
    let rec = ThievingRecipe {
        id: "test:target".into(),
        display_name: "Pickpocket Target".into(),
        icon: String::new(),
        category: "cat".into(),
        recipe_type: None,
        base_experience: 10.0,
        base_interval: 1500.0,
        stages: 1,
        damage: 10,
        perception: 130.0,
        base_currency_loot_chance: 1.0,
        currency_reward: Some(CurrencyRange {
            currency_id: GP.into(),
            min_quantity: 10,
            max_quantity: 10,
        }),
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
    c.thieving_recipes.insert(rec.id.clone(), rec.clone());

    let mut prof = PlayerProfile::default();
    prof.set_skill_level("MelvorBase:Thieving", 5);
    prof.set_skill_level("MelvorBase:Hitpoints", 20);
    let mut lo = SkillLoadout::default();
    lo.potion = Some(ConsumableSlotConfig::new(
        "test:th_pot",
        DepletionMode::SelfSustain,
    ));

    let adv = evaluate_thieving_advisory(&c, &prof, &lo, &rec, 0.90);
    assert!(!adv.meets_threshold);
    assert!(
        adv.suggestions
            .iter()
            .any(|s| s.status_label == "Unlock Thieving Distraction")
    );

    // With threshold = 0.0 (threshold already met, <100% success) -> hits L487
    let adv_100 = evaluate_thieving_advisory(&c, &prof, &lo, &rec, 0.0);
    assert!(adv_100.meets_threshold);
    assert!(
        adv_100
            .suggestions
            .iter()
            .any(|s| s.status_label == "Reaches 100% safe (no food)")
    );
}

#[test]
fn seeds_matrix_all_remaining_lines() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (id, name) in [
        ("MelvorBase:Farming", "Farming"),
        ("MelvorBase:Thieving", "Thieving"),
        ("MelvorBase:Woodcutting", "Woodcutting"),
    ] {
        add_skill(&mut c, id, name);
    }
    c.currencies
        .insert("test:alt_curr".into(), currency("test:alt_curr"));
    c.items
        .insert("test:seed_a".into(), plain_item("test:seed_a", 5));
    c.items
        .insert("test:seed_b".into(), plain_item("test:seed_b", 5));
    c.items
        .insert("test:crop_a".into(), plain_item("test:crop_a", 20));
    c.items
        .insert("test:crop_b".into(), plain_item("test:crop_b", 20));
    c.items
        .insert("test:junk".into(), plain_item("test:junk", 1));
    c.items.insert(
        "test:pouch".into(),
        item(
            "test:pouch",
            10,
            ItemCapabilities {
                openable: Some(OpenableCapability {
                    always_drops: vec![],
                    drop_table: vec![
                        WeightedItemDrop {
                            item_id: "test:junk".into(),
                            min_quantity: 0,
                            max_quantity: 0,
                            weight: 1.0,
                        },
                        WeightedItemDrop {
                            item_id: "test:seed_a".into(),
                            min_quantity: 2,
                            max_quantity: 2,
                            weight: 3.0,
                        },
                    ],
                    requirements: vec![],
                }),
                ..Default::default()
            },
        ),
    );

    let mk_farm = |id: &str, seed: &str, lvl: u32, crop: &str| {
        let mut r = simple_farming_recipe(
            id,
            "test:cat",
            seed,
            crop,
            vec![req_level("MelvorBase:Farming", lvl)],
        );
        r.ingredients.items.push(ItemQty {
            item_id: "test:zero_ing".into(),
            quantity: 0,
        });
        r.ingredients.items.push(ItemQty {
            item_id: "test:missing_item".into(),
            quantity: 1,
        });
        r
    };
    c.farming_recipes.insert(
        "test:f_high".into(),
        mk_farm("test:f_high", "test:seed_a", 20, "test:crop_a"),
    );
    c.farming_recipes.insert(
        "test:f_low".into(),
        mk_farm("test:f_low", "test:seed_a", 5, "test:crop_a"),
    );
    c.farming_recipes.insert(
        "test:f_b".into(),
        mk_farm("test:f_b", "test:seed_b", 1, "test:crop_b"),
    );

    let mut sp_non_gp = shop_unlock("test:sp_non_gp", 0);
    sp_non_gp.costs.currencies = vec![CurrencyQty {
        currency_id: "test:alt_curr".into(),
        quantity: 5,
    }];
    sp_non_gp.provides.items.push(ItemQty {
        item_id: "test:seed_a".into(),
        quantity: 1,
    });
    c.shop_purchases.insert(sp_non_gp.id.clone(), sp_non_gp);

    let mut sp_locked = shop_unlock("test:sp_locked", 10);
    sp_locked.default_buy_limit = 0;
    sp_locked
        .requirements
        .push(req_level("MelvorBase:Farming", 99));
    sp_locked.provides.items.push(ItemQty {
        item_id: "test:seed_a".into(),
        quantity: 1,
    });
    c.shop_purchases.insert(sp_locked.id.clone(), sp_locked);

    let mut sp_pouch = shop_unlock("test:sp_pouch", 100);
    sp_pouch.default_buy_limit = 0;
    sp_pouch.provides.items.push(ItemQty {
        item_id: "test:junk".into(),
        quantity: 0,
    });
    sp_pouch.provides.items.push(ItemQty {
        item_id: "test:pouch".into(),
        quantity: 1,
    });
    c.shop_purchases.insert(sp_pouch.id.clone(), sp_pouch);

    c.thieving_recipes.insert(
        "test:th_hard".into(),
        ThievingRecipe {
            id: "test:th_hard".into(),
            display_name: "Hard".into(),
            icon: String::new(),
            category: "cat".into(),
            recipe_type: None,
            base_experience: 10.0,
            base_interval: 1500.0,
            stages: 1,
            damage: 5,
            perception: 500.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 1.0,
            common_drop_table: vec![WeightedItemDrop {
                item_id: "test:seed_b".into(),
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

    let mut e_locked = enemy("test:e_locked", 10, 5, 5, 5.0, 2000.0);
    e_locked
        .requirements
        .push(req_level("MelvorBase:Attack", 99));
    e_locked.drops.fixed_items.push(ItemRange {
        item_id: "test:seed_b".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    let mut e_ok = enemy("test:e_ok", 10, 5, 5, 5.0, 2000.0);
    e_ok.drops = DropPool {
        fixed_items: vec![ItemRange {
            item_id: "test:seed_b".into(),
            min_quantity: 1,
            max_quantity: 1,
        }],
        item_tables: vec![DropTable {
            chance: 1.0,
            table: vec![WeightedItemDrop {
                item_id: "test:pouch".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
        }],
        ..Default::default()
    };
    let mut e_lethal = enemy("test:e_lethal", 20, 80, 99, 400.0, 1000.0);
    e_lethal.drops.fixed_items.push(ItemRange {
        item_id: "test:seed_b".into(),
        min_quantity: 1,
        max_quantity: 1,
    });
    c.enemies.insert(e_locked.id.clone(), e_locked);
    c.enemies.insert(e_ok.id.clone(), e_ok);
    c.enemies.insert(e_lethal.id.clone(), e_lethal);

    c.combat_areas.insert(
        "test:ca".into(),
        combat_area(
            "test:ca",
            vec!["test:missing_enemy", "test:e_locked", "test:e_ok"],
            0,
        ),
    );

    let mut dg_locked = dungeon(
        "test:dg_locked",
        vec!["test:e_ok"],
        0,
        DropPool {
            fixed_items: vec![ItemRange {
                item_id: "test:seed_b".into(),
                min_quantity: 1,
                max_quantity: 1,
            }],
            ..Default::default()
        },
    );
    dg_locked
        .unlock_requirements
        .push(req_level("MelvorBase:Attack", 99));
    c.dungeons.insert(dg_locked.id.clone(), dg_locked);

    let dg_lethal = dungeon(
        "test:dg_lethal",
        vec!["test:e_lethal"],
        0,
        DropPool {
            fixed_items: vec![ItemRange {
                item_id: "test:seed_b".into(),
                min_quantity: 1,
                max_quantity: 1,
            }],
            ..Default::default()
        },
    );
    c.dungeons.insert(dg_lethal.id.clone(), dg_lethal);

    let mut dg_empty = dungeon(
        "test:dg_empty",
        vec![],
        0,
        DropPool {
            fixed_items: vec![ItemRange {
                item_id: "test:seed_b".into(),
                min_quantity: 1,
                max_quantity: 1,
            }],
            ..Default::default()
        },
    );
    dg_empty.waves.push(mi2_data::DungeonWave {
        count: 1,
        enemies: vec![mi2_data::DungeonWaveEnemy {
            enemy_id: "test:missing_e".into(),
            weight: 1.0,
        }],
    });
    c.dungeons.insert(dg_empty.id.clone(), dg_empty);
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut prof = PlayerProfile::default();
    set_all_levels(&c, &mut prof, 30);
    prof.owned_pool.set_currency(GP, 50_000);

    let all_seeds = list_farming_seeds(&c, &prof);
    let seed_a = all_seeds
        .iter()
        .find(|s| s.item_id == "test:seed_a")
        .expect("seed_a listed");
    assert_eq!(seed_a.farming_level, 5);

    let tok = SimJobToken::new();
    let req = SeedFinderRequest {
        profile: prof,
        targets: vec![
            SeedTargetQty {
                item_id: "test:seed_a".into(),
                quantity: 3,
            },
            SeedTargetQty {
                item_id: "test:seed_a".into(),
                quantity: 2,
            },
            SeedTargetQty {
                item_id: "test:seed_b".into(),
                quantity: 5,
            },
        ],
        use_bank_stock: true,
        include_locked: false,
        allow_shop_purchases: true,
        min_thieving_success_chance: Some(0.95),
    };
    let rep = plan_seed_finder(&c, &req, None, &tok).expect("plan_seed_finder succeeds");
    assert!(!rep.steps.is_empty());
    assert!(
        rep.seed_summaries
            .iter()
            .all(|s| s.unobtainable_reason.is_none())
    );

    let cancel = SimJobToken::new();
    cancel.cancel();
    assert!(matches!(
        plan_seed_finder(&c, &req, None, &cancel),
        Err(SimError::Cancelled)
    ));
}

#[test]
fn quests_matrix_all_remaining_lines() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (id, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Mining", "Mining"),
        ("MelvorBase:Firemaking", "Firemaking"),
        ("MelvorBase:Crafting", "Crafting"),
        ("MelvorBase:Thieving", "Thieving"),
        ("MelvorBase:Hunting", "Hunting"),
        ("MelvorBase:Agility", "Agility"),
        ("MelvorBase:Farming", "Farming"),
        ("MelvorBase:Astrology", "Astrology"),
    ] {
        add_skill(&mut c, id, name);
    }

    c.attack_stances.insert(
        "test:weird_stance".into(),
        mi2_data::AttackStance {
            id: "test:weird_stance".into(),
            display_name: "Weird".into(),
            icon: String::new(),
            combat_style: "test:UnknownStyle".into(),
            evasion_stat: "MelvorBase:StabDefenceBonus".into(),
            accuracy_stat: "MelvorBase:StabAttackBonus".into(),
            bonuses: None,
            experience_gain: vec![],
        },
    );
    c.weapon_types.insert(
        "test:WeirdW".into(),
        mi2_data::WeaponType {
            id: "test:WeirdW".into(),
            display_name: "WeirdW".into(),
            stances: vec!["test:weird_stance".into()],
        },
    );
    c.items.insert(
        "test:weird_weapon".into(),
        combat_weapon(
            "test:weird_weapon",
            10,
            "test:WeirdW",
            false,
            "MelvorBase:MeleeStrengthBonus",
            10.0,
            0.0,
            None,
            None,
        ),
    );
    for id in [
        "test:log",
        "test:ore",
        "test:plank",
        "test:hide",
        "test:crop",
        "test:seed",
    ] {
        c.items.insert(id.into(), plain_item(id, 10));
    }

    c.woodcutting_recipes.insert(
        "test:wc".into(),
        simple_wc_recipe("test:wc", "test:log", 15.0, 1000.0),
    );
    c.mining_recipes.insert(
        "test:mine".into(),
        MiningRecipe {
            id: "test:mine".into(),
            display_name: "Mine".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 15.0,
            base_interval: 1000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "test:ore".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.firemaking_recipes.insert(
        "test:fm".into(),
        FiremakingRecipe {
            id: "test:fm".into(),
            display_name: "FM".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 15.0,
            base_interval: 1000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:log".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![],
            currency_reward: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.artisan_recipes.insert(
        "test:art".into(),
        simple_artisan_recipe(
            "test:art",
            "MelvorBase:Crafting",
            "test:log",
            "test:plank",
            25.0,
            1000.0,
        ),
    );
    c.hunting_animals.insert(
        "test:hunt".into(),
        HuntingAnimal {
            id: "test:hunt".into(),
            display_name: "Hunt".into(),
            icon: String::new(),
            location: "loc".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: None,
            base_experience: 25.0,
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
            products: vec![chance_item("test:hide", 1, 1.0)],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: false,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    simple_agility_course(&mut c, "test:agil", "test:obs", "test:tech", 10.0);
    c.farming_categories
        .insert("test:fc".into(), simple_farming_category("test:fc"));
    c.farming_plots.insert(
        "test:fp".into(),
        FarmingPlot {
            id: "test:fp".into(),
            display_name: "Plot".into(),
            category: "test:fc".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_recipes.insert(
        "test:farm".into(),
        simple_farming_recipe("test:farm", "test:fc", "test:seed", "test:crop", vec![]),
    );
    c.thieving_recipes.insert(
        "test:thiev".into(),
        ThievingRecipe {
            id: "test:thiev".into(),
            display_name: "Thiev".into(),
            icon: String::new(),
            category: "cat".into(),
            recipe_type: None,
            base_experience: 10.0,
            base_interval: 1500.0,
            stages: 1,
            damage: 5,
            perception: 100.0,
            base_currency_loot_chance: 1.0,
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

    let e_lethal = enemy("test:e_lethal", 30, 50, 99, 300.0, 1000.0);
    let e_medium = enemy("test:e_med", 30, 15, 15, 25.0, 2000.0);
    c.enemies.insert(e_lethal.id.clone(), e_lethal);
    c.enemies.insert(e_medium.id.clone(), e_medium);
    c.dungeons.insert(
        "test:dg_lethal".into(),
        dungeon(
            "test:dg_lethal",
            vec!["test:e_lethal"],
            0,
            DropPool::default(),
        ),
    );
    c.dungeons.insert(
        "test:dg_med".into(),
        dungeon("test:dg_med", vec!["test:e_med"], 0, DropPool::default()),
    );

    c.quests.insert(
        "test:q_ignored".into(),
        Quest {
            id: "test:q_ignored".into(),
            display_name: "Ignored".into(),
            description: None,
            category: None,
            step_count: 1,
            ignore_completion: true,
            steps: vec![QuestStep {
                id: "s0".into(),
                description: None,
                completed_description: None,
                tasks: vec![],
            }],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            rewards: QuestRewards::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.quests.insert(
        "test:q_side".into(),
        Quest {
            id: "test:q_side".into(),
            display_name: "Side".into(),
            description: None,
            category: Some("MelvorBase:SideQuests".into()),
            step_count: 1,
            ignore_completion: false,
            steps: vec![QuestStep {
                id: "s0".into(),
                description: None,
                completed_description: None,
                tasks: vec![QuestStepTask {
                    id: "t0".into(),
                    goals: vec![],
                    condition_goals: vec![],
                    cost_items: vec![ItemQty {
                        item_id: "test:hide".into(),
                        quantity: 2,
                    }],
                    cost_currencies: vec![],
                }],
            }],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            rewards: QuestRewards::default(),
            requirements: vec![
                req_level("MelvorBase:Hunting", 20),
                req_level("MelvorBase:Crafting", 20),
            ],
            display_requirements: vec![],
        },
    );

    let all_done_goals = vec![
        json!({"Type": "MelvorBase:CombatKillEnemy", "Data": {"Enemy": "test:e_med", "MaxProgress": 2}}),
        json!({"Type": "MelvorBase:CompleteDungeon", "Data": {"Dungeon": "test:dg_med", "MaxProgress": 1}}),
        json!({"Type": "MelvorBase:ThievingPickpocketTarget", "Data": {"Target": "test:thiev", "MaxProgress": 3}}),
        json!({"Type": "MelvorBase:ActionGainItem", "Data": {"Item": "test:log", "MaxProgress": 5}}),
        json!({"Type": "MelvorBase:ArtisanCreateRecipe", "Data": {"Recipe": "test:art", "MaxProgress": 2}}),
        json!({"Type": "MelvorBase:WoodcuttingCutTree", "Data": {"Recipe": "test:wc", "MaxProgress": 2}}),
        json!({"Type": "MelvorBase:MiningMineRock", "Data": {"Recipe": "test:mine", "MaxProgress": 2}}),
        json!({"Type": "MelvorBase:FiremakingBurnRecipe", "Data": {"Recipe": "test:fm", "MaxProgress": 2}}),
        json!({"Type": "MelvorBase:HuntingTrapAnimal", "Data": {"Animal": "test:hunt", "MaxProgress": 2}}),
        json!({"Type": "MelvorBase:AgilityCompleteCourse", "Data": {"Course": "test:agil", "MaxProgress": 2}}),
        json!({"Type": "MelvorBase:FarmingPlantRecipe", "Data": {"Recipe": "test:farm", "MaxProgress": 2}}),
        json!({"Type": "MelvorBase:AstrologyObserveEvent", "Data": {"Event": "test:ev_unknown", "MaxProgress": 1}}),
        json!({"Type": "MelvorBase:AgilityTechniqueLevel", "Data": {"Technique": "test:tech", "Level": 2}}),
        json!({"Type": "MelvorBase:AstrologyMajorNodes", "Data": {"Constellation": "test:const_unknown", "Count": 1}}),
        json!({"Type": "MelvorBase:UnknownGoalType", "Data": {}}),
    ];
    let active_edge_goals = vec![
        json!({"Type": "MelvorBase:CombatKillEnemy", "Data": {"Enemy": "test:unknown_enemy", "MaxProgress": 2}}),
        json!({"Type": "MelvorBase:CompleteDungeon", "Data": {"Dungeon": "test:unknown_dg", "MaxProgress": 1}}),
        json!({"Type": "MelvorBase:CompleteDungeon", "Data": {"Dungeon": "test:dg_lethal", "MaxProgress": 1}}),
        json!({"Type": "MelvorBase:CompleteDungeon", "Data": {"Dungeon": "test:dg_med", "MaxProgress": 1}}),
        json!({"Type": "MelvorBase:ThievingPickpocketTarget", "Data": {"Target": "test:unknown_thiev", "MaxProgress": 2}}),
        json!({"Type": "MelvorBase:ThievingPickpocketTarget", "Data": {"Target": "test:thiev", "MaxProgress": 2}}),
        json!({"Type": "MelvorBase:ActionGainItem", "Data": {"Item": "test:unknown_item", "MaxProgress": 1}}),
        json!({"Type": "MelvorBase:ArtisanCreateRecipe", "Data": {"Recipe": "test:unknown_art", "MaxProgress": 1}}),
        json!({"Type": "MelvorBase:HuntingTrapAnimal", "Data": {"Animal": "test:hunt", "MaxProgress": 1}}),
        json!({"Type": "MelvorBase:AgilityCompleteCourse", "Data": {"Course": "test:unknown_agil", "MaxProgress": 1}}),
        json!({"Type": "MelvorBase:FarmingPlantRecipe", "Data": {"Recipe": "test:farm", "MaxProgress": 1}}),
    ];
    c.quests.insert(
        "test:q_prog".into(),
        Quest {
            id: "test:q_prog".into(),
            display_name: "In Progress Quest".into(),
            description: None,
            category: None,
            step_count: 2,
            ignore_completion: false,
            steps: vec![
                QuestStep {
                    id: "s0".into(),
                    description: None,
                    completed_description: None,
                    tasks: vec![QuestStepTask {
                        id: "t0".into(),
                        goals: all_done_goals,
                        condition_goals: vec![],
                        cost_items: vec![],
                        cost_currencies: vec![],
                    }],
                },
                QuestStep {
                    id: "s1".into(),
                    description: None,
                    completed_description: None,
                    tasks: vec![QuestStepTask {
                        id: "t1".into(),
                        goals: active_edge_goals,
                        condition_goals: vec![],
                        cost_items: vec![],
                        cost_currencies: vec![],
                    }],
                },
            ],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            rewards: QuestRewards::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.quests.insert(
        "test:q_prog_safe".into(),
        Quest {
            id: "test:q_prog_safe".into(),
            display_name: "Safe In Progress".into(),
            description: None,
            category: None,
            step_count: 2,
            ignore_completion: false,
            steps: vec![
                QuestStep {
                    id: "s0".into(),
                    description: None,
                    completed_description: None,
                    tasks: vec![],
                },
                QuestStep {
                    id: "s1".into(),
                    description: None,
                    completed_description: None,
                    tasks: vec![QuestStepTask {
                        id: "t1".into(),
                        goals: vec![json!({"Type": "MelvorBase:WoodcuttingCutTree", "Data": {"Recipe": "test:wc", "MaxProgress": 2}})],
                        condition_goals: vec![],
                        cost_items: vec![],
                        cost_currencies: vec![],
                    }],
                },
            ],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            rewards: QuestRewards::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut prof = PlayerProfile::default();
    set_all_levels(&c, &mut prof, 10);
    prof.unlocked_farming_plots.insert("test:fp".into());
    prof.active_quest_steps.insert("test:q_prog".into(), 1);
    prof.active_quest_steps.insert("test:q_prog_safe".into(), 1);
    let mut clo = SkillLoadout::default();
    clo.equipment
        .insert("MelvorBase:Weapon".into(), "test:weird_weapon".into());
    prof.skill_loadouts.insert("MelvorBase:Combat".into(), clo);

    let tok = SimJobToken::new();
    let rep = plan_quest_progression(
        &c,
        &QuestProgressionRequest {
            profile: prof,
            use_bank_stock: true,
            min_thieving_success_chance: Some(0.95),
        },
        &tok,
    )
    .expect("plan_quest_progression succeeds");
    assert_eq!(rep.total_quests, 3, "ignored quest must be excluded");
    let qp = rep
        .quests
        .iter()
        .find(|q| q.quest_id == "test:q_prog")
        .expect("q_prog present");
    assert_eq!(qp.status, QuestStatus::InProgress);
    assert_eq!(
        rep.next_recommended_quest_id.as_deref(),
        Some("test:q_prog_safe")
    );
}

// ============================================================================
// GROUP 3: mastery.rs & mastery/* (gear, gear/effects, matchup, supplies,
//          training, payout, discoveries, ranching, hunts)
// ============================================================================

#[test]
fn mastery_combat_gear_magic_prayers_effects_and_matchup_matrix() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    add_rank(&mut c, "MelvorBase:Magic", "r1_a", 0.20);
    add_rank(&mut c, "MelvorBase:Magic", "r1_b", 0.20); // rank sort tie-break (mastery.rs:4549)
    add_rank(&mut c, "MelvorBase:Magic", "r2", 0.80);
    add_rank(&mut c, "MelvorBase:Prayer", "pr_r1", 0.50);
    add_rank(&mut c, "MelvorBase:Ranged", "rn_r1", 0.50);
    add_rank(&mut c, "MelvorBase:Attack", "at_r1", 0.50);

    // Items: melee sword, magic staff, bow + wrong ammo, effect weapon + combat_effect helm, air rune, food
    c.items
        .insert("test:food".into(), food_item("test:food", 10, 80));
    c.items
        .insert("test:air_rune".into(), plain_item("test:air_rune", 2));
    c.items.insert(
        "test:reward_item".into(),
        plain_item("test:reward_item", 10),
    );
    c.items.insert(
        "test:sword".into(),
        combat_weapon(
            "test:sword",
            20,
            "MelvorBase:Melee",
            false,
            "MelvorBase:MeleeStrengthBonus",
            25.0,
            0.0,
            None,
            None,
        ),
    );
    c.items.insert(
        "test:staff".into(),
        combat_weapon(
            "test:staff",
            20,
            "MelvorBase:Staff",
            false,
            "MelvorBase:MagicStrengthBonus",
            30.0,
            0.0,
            None,
            None,
        ),
    );
    c.items.insert(
        "test:bow".into(),
        combat_weapon(
            "test:bow",
            20,
            "MelvorBase:Bow",
            true,
            "MelvorBase:RangedStrengthBonus",
            25.0,
            0.0,
            Some("MelvorBase:Arrow"),
            None,
        ),
    );
    c.items.insert(
        "test:bolt_ammo".into(),
        equip_item(
            "test:bolt_ammo",
            2,
            "MelvorBase:Ammo",
            None,
            None,
            Some("MelvorBase:Bolt"),
        ),
    );

    // Effect attack + combat_effect helm (mastery/gear/effects.rs:35, 41, 93, 143)
    c.attacks.insert(
        "test:burn_atk".into(),
        Attack {
            id: "test:burn_atk".into(),
            display_name: "Burn Attack".into(),
            damage_type: Some("MelvorBase:Normal".into()),
            hits: vec![],
            is_avoidable: true,
            pre_hit_effects: vec![],
            on_hit_effects: vec![json!({
                "Type": "ApplyCombatEffect",
                "Effect": "test:Burn",
                "Chance": 0.5
            })],
        },
    );
    let mut burn_sword = combat_weapon(
        "test:burn_sword",
        30,
        "MelvorBase:Melee",
        false,
        "MelvorBase:MeleeStrengthBonus",
        20.0,
        0.0,
        None,
        None,
    );
    burn_sword
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .attacks
        .push(AttackChance {
            attack_id: "test:burn_atk".into(),
            chance: 0.5,
        });
    c.items.insert(burn_sword.id.clone(), burn_sword);

    let helm_bonuses = ModifierBundle {
        global: vec![],
        component: vec![comp_mod("MelvorBase:Combat", "FlatCombatStatValue", 10.0)],
        combat_effect: vec![json!({
            "Character": { "Component": "Player" },
            "Chance": 0.5,
            "Modifier": { "Effect": "test:Burn" }
        })],
    };
    c.items.insert(
        "test:burn_helm".into(),
        equip_item(
            "test:burn_helm",
            30,
            "MelvorBase:Head",
            None,
            Some(helm_bonuses),
            None,
        ),
    );

    // Two magic spells so mastery/gear.rs:348-370 compares max hit and picks bolt_strong
    for (id, hit) in [("test:bolt_weak", 15.0), ("test:bolt_strong", 55.0)] {
        let mut st = CombatStatsBlock::default();
        st.stats.insert("MelvorBase:MagicBaseMaxHit".into(), hit);
        c.magic_spells.insert(
            id.into(),
            MagicSpell {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                book: "MelvorBase:Standard".into(),
                element: "MelvorBase:Air".into(),
                stats: st,
                rune_costs: vec![ItemQty {
                    item_id: "test:air_rune".into(),
                    quantity: 1,
                }],
                unlock_requirements: vec![],
                attack_override: None,
            },
        );
    }

    // Prayer slots & prayers (mastery/gear.rs:74, mastery/matchup.rs:346-363)
    c.prayer_slots.insert(
        "test:ps1".into(),
        PrayerSlot {
            id: "test:ps1".into(),
            fits_type: "MelvorBase:Standard".into(),
            unlock_requirements: vec![],
        },
    );
    c.prayers.insert(
        "test:pr_high".into(),
        Prayer {
            id: "test:pr_high".into(),
            display_name: "High Prayer".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:Standard".into(),
            bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![comp_mod("MelvorBase:Combat", "FlatProtectionRating", 5.0)],
                combat_effect: vec![],
            }),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 6,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:PlayerAttack".into(),
                data: json!({}),
            }),
            unlock_requirements: vec![],
        },
    );

    // Enemies: safe, locked (mastery.rs:2660), lethal (matchup.rs:330-331, 533), plus slayer master with lethal only (matchup.rs:254-255)
    let e_safe = enemy("test:e_safe", 25, 10, 10, 10.0, 2000.0);
    let mut e_locked = enemy("test:e_locked", 20, 10, 10, 10.0, 2000.0);
    e_locked
        .requirements
        .push(req_level("MelvorBase:Attack", 99));
    let e_lethal = enemy("test:e_lethal", 50, 99, 99, 500.0, 1000.0);
    c.enemies.insert(e_safe.id.clone(), e_safe);
    c.enemies.insert(e_locked.id.clone(), e_locked);
    c.enemies.insert(e_lethal.id.clone(), e_lethal);

    c.combat_areas.insert(
        "test:ca_safe".into(),
        combat_area(
            "test:ca_safe",
            vec!["test:missing_e", "test:e_locked", "test:e_safe"],
            0,
        ),
    );
    c.combat_areas.insert(
        "test:ca_lethal".into(),
        combat_area("test:ca_lethal", vec!["test:e_lethal"], 0),
    );
    c.slayer_masters.insert(
        "test:sm_lethal".into(),
        cov_fixtures::slayer_master("test:sm_lethal", vec!["test:ca_lethal"], vec![]),
    );

    // Bonus granting items + currencies (mastery.rs:4358-4366) + empty bonus fallback (L1683)
    c.mastery_guild_bonuses.insert(
        "test:b1".into(),
        MasteryGuildBonus {
            id: "test:b1".into(),
            skill_id: Some("MelvorBase:Magic".into()),
            display_name: "Rank1 Bonus".into(),
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::MasteryGuildRank {
                    skill_id: "MelvorBase:Magic".into(),
                    rank_id: "r1_a".into(),
                },
            }],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                items: vec![ItemQty {
                    item_id: "test:reward_item".into(),
                    quantity: 2,
                }],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 100,
                }],
                bonuses: None,
            },
        },
    );
    c.mastery_guild_bonuses.insert(
        "test:b_empty".into(),
        MasteryGuildBonus {
            id: "test:b_empty".into(),
            skill_id: Some("MelvorBase:Magic".into()),
            display_name: "Empty Bonus".into(),
            requirements: vec![],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                items: vec![],
                currencies: vec![],
                bonuses: None,
            },
        },
    );

    let tasks = vec![
        MasteryGuildTask {
            id: "test:t_magic".into(),
            skill_id: Some("MelvorBase:Magic".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": {
                    "Enemy": "test:e_safe",
                    "MaxProgress": 3,
                    "Conditions": [
                        {"Type": "MelvorBase:CharacterUsingCombatStyle", "Data": {"Component": {"Component": "Player"}, "Style": "MelvorBase:Magic"}}
                    ]
                }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "test:t_ranged".into(),
            skill_id: Some("MelvorBase:Ranged".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": {
                    "Enemy": "test:e_safe",
                    "MaxProgress": 2,
                    "Conditions": [
                        {"Type": "MelvorBase:CharacterUsingCombatStyle", "Data": {"Component": {"Component": "Player"}, "Style": "MelvorBase:Ranged"}}
                    ]
                }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "test:t_prayer_cost".into(),
            skill_id: Some("MelvorBase:Prayer".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": {
                    "Enemy": "test:e_safe",
                    "MaxProgress": 2,
                    "Conditions": [
                        {"Type": "MelvorBase:PlayerPrayerBaseTotalCost", "Data": {"MinBaseTotalCost": 5, "MaxBaseTotalCost": 10}},
                        {"Type": "MelvorBase:CharacterUsingStance", "Data": {"Component": {"Component": "Enemy"}, "Stance": "MelvorBase:Crush"}},
                        {"Type": "MelvorBase:EnemyCombatLevelCondition", "Data": {}}
                    ]
                }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "test:t_effect".into(),
            skill_id: Some("MelvorBase:Attack".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatApplyEffect",
                "Data": { "CombatEffect": "test:Burn", "MaxProgress": 2 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "test:t_steal".into(),
            skill_id: Some("MelvorBase:Attack".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatStealHitpoints",
                "Data": { "MaxProgress": 10 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "test:t_single_hit".into(),
            skill_id: Some("MelvorBase:Magic".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatSingleHitDamage",
                "Data": { "MinDamage": 99999, "MaxProgress": 1 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "test:t_lethal_enemy".into(),
            skill_id: Some("MelvorBase:Magic".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": { "Enemy": "test:e_lethal", "MaxProgress": 1 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "test:t_slayer_lethal".into(),
            skill_id: Some("MelvorBase:Magic".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": { "MaxProgress": 1, "SlayerMaster": "test:sm_lethal" }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "test:t_linked_missing".into(),
            skill_id: Some("MelvorBase:Magic".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemyTime",
                "Data": { "MaxProgress": 1, "TimeMS": 5000 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: Some("test:no_such_parent".into()),
        },
        MasteryGuildTask {
            id: "test:t_linked_done".into(),
            skill_id: Some("MelvorBase:Magic".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": { "Enemy": "test:e_safe", "MaxProgress": 1 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: Some("test:t_parent_done".into()),
        },
        MasteryGuildTask {
            id: "test:t_parent_done".into(),
            skill_id: Some("MelvorBase:Magic".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({
                "Type": "MelvorBase:CombatKillEnemy",
                "Data": { "Enemy": "test:e_safe", "MaxProgress": 1 }
            })),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
        MasteryGuildTask {
            id: "test:t_fallback".into(),
            skill_id: Some("MelvorBase:Magic".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: None,
            has_trigger_goal: true,
            linked_task: None,
        },
    ];
    for t in tasks {
        c.mastery_guild_tasks.insert(t.id.clone(), t);
    }

    let mut prof = PlayerProfile::default();
    set_all_levels(&c, &mut prof, 50);
    add_autoeat_shop(&mut c, &mut prof, 0.40);
    c.acquisition_index = AcquisitionIndex::build(&c);
    c.acquisition_index = AcquisitionIndex::build(&c);
    for id in [
        "test:sword",
        "test:staff",
        "test:bow",
        "test:burn_sword",
        "test:burn_helm",
    ] {
        prof.owned_pool.set_bank_quantity(id, 1);
    }
    for (id, qty) in [
        ("test:food", 500),
        ("test:air_rune", 500),
        ("test:bolt_ammo", 500),
        ("test:reward_item", 1),
    ] {
        prof.owned_pool.set_bank_quantity(id, qty);
        prof.owned_pool.set_consumable_quantity(id, qty);
    }
    prof.owned_pool.set_currency("MelvorBase:PrayerPoints", 0); // 0 PP so prayer cost sample fails cleanly -> matchup.rs:357-363
    // Equip staff WITHOUT a magic_spell so mastery/gear.rs:348-370 auto-selects bolt_strong!
    let mut clo = SkillLoadout::default();
    clo.equipment
        .insert("MelvorBase:Weapon".into(), "test:staff".into());
    clo.equipment
        .insert("MelvorBase:Ammo".into(), "test:bolt_ammo".into());
    clo.ammo = Some(ConsumableSlotConfig::new(
        "test:bolt_ammo",
        DepletionMode::SelfSustain,
    ));
    clo.food = Some(ConsumableSlotConfig::new(
        "test:food",
        DepletionMode::SelfSustain,
    ));
    prof.skill_loadouts
        .insert("MelvorBase:Combat".into(), clo.clone());
    // Per-enemy override for e_lethal (mastery.rs:2749)
    prof.slayer_preferences
        .enemy_loadouts
        .insert("test:e_lethal".into(), clo);
    // Mark parent_done complete (L4513) and r1_a unlocked (L4561)
    prof.mastery_guild_task_progress
        .entry("MelvorBase:Magic".into())
        .or_default()
        .insert(
            "test:t_parent_done".into(),
            mi2_data::profile::MasteryTaskProgress {
                progress: 1.0,
                completed: true,
                trigger_met: true,
            },
        );
    prof.mastery_guild_ranks
        .entry("MelvorBase:Magic".into())
        .or_default()
        .insert("r1_a".into());

    let tok = SimJobToken::new();
    let rep_low = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile: prof.clone(),
            skill_id: "MelvorBase:Magic".into(),
            target_rank_id: Some("r2".into()),
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &tok,
    )
    .expect("Magic mastery rush with scarce runes succeeds");
    // Scarce runes hit mastery/supplies.rs:832 ("One setup needs ...")
    assert!(rep_low.all_tasks.iter().any(|t| {
        t.task_id == "test:t_magic"
            && t.status == MasteryTaskStatus::Locked
            && t.detail.contains("One setup needs")
    }));

    // With ample runes, t_magic becomes Ready (confirming mastery/gear.rs:348-370 picked bolt_strong!)
    prof.owned_pool.set_bank_quantity("test:air_rune", 5_000);
    prof.owned_pool
        .set_consumable_quantity("test:air_rune", 5_000);
    let rep = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile: prof.clone(),
            skill_id: "MelvorBase:Magic".into(),
            target_rank_id: Some("r2".into()),
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &tok,
    )
    .expect("Magic mastery rush succeeds");
    let t_magic = rep
        .all_tasks
        .iter()
        .find(|t| t.task_id == "test:t_magic")
        .expect("t_magic present");
    assert_eq!(
        t_magic.status,
        MasteryTaskStatus::Ready,
        "t_magic status={:?} detail={:?} blocker={:?}",
        t_magic.status,
        t_magic.detail,
        t_magic.lock_reason
    );
    assert!(
        rep.all_tasks
            .iter()
            .all(|t| t.task_id != "test:t_linked_done" || t.remaining_progress <= 0.0)
    );

    for sk in [
        "MelvorBase:Ranged",
        "MelvorBase:Prayer",
        "MelvorBase:Attack",
    ] {
        let r = plan_mastery_rush(
            &c,
            &MasteryRushRequest {
                profile: prof.clone(),
                skill_id: sk.into(),
                target_rank_id: None,
                use_bank_stock: true,
                include_locked: true,
                min_thieving_success_chance: None,
            },
            None,
            &tok,
        )
        .unwrap_or_else(|e| panic!("mastery rush failed for {sk}: {e:?}"));
        assert!(!r.all_tasks.is_empty());
    }

    let rep_no_locked = plan_mastery_rush(
        &c,
        &MasteryRushRequest {
            profile: prof,
            skill_id: "MelvorBase:Magic".into(),
            target_rank_id: Some("r2".into()),
            use_bank_stock: true,
            include_locked: false,
            min_thieving_success_chance: None,
        },
        None,
        &tok,
    )
    .expect("Magic mastery rush without locked succeeds");
    assert!(
        rep_no_locked
            .all_tasks
            .iter()
            .all(|t| t.status != MasteryTaskStatus::Locked)
    );
}

#[test]
fn mastery_skills_analytical_payout_supplies_and_training_matrix() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (id, name) in [
        ("MelvorBase:Mining", "Mining"),
        ("MelvorBase:Fishing", "Fishing"),
        ("MelvorBase:Hunting", "Hunting"),
        ("MelvorBase:Firemaking", "Firemaking"),
        ("MelvorBase:Herblore", "Herblore"),
        ("MelvorBase:Astrology", "Astrology"),
        ("MelvorBase:Agility", "Agility"),
        ("MelvorBase:Crafting", "Crafting"),
    ] {
        add_skill(&mut c, id, name);
        add_rank(&mut c, id, &format!("r1_{name}"), 0.50);
    }
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    c.recipe_categories.insert(
        "test:hcat".into(),
        RecipeCategory {
            id: "test:hcat".into(),
            display_name: "HerbCat".into(),
            icon: String::new(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.woodcutting_recipe_categories.insert(
        "test:wcat".into(),
        RecipeCategory {
            id: "test:wcat".into(),
            display_name: "WoodCat".into(),
            icon: String::new(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mining_recipe_categories.insert(
        "test:mcat".into(),
        RecipeCategory {
            id: "test:mcat".into(),
            display_name: "MineCat".into(),
            icon: String::new(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.recipe_subcategories.insert(
        "test:subcat".into(),
        RecipeSubcategory {
            id: "test:subcat".into(),
            display_name: "SubCat".into(),
            icon: String::new(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    for id in [
        "test:ore",
        "test:gem",
        "test:stone",
        "test:essence",
        "test:bar",
        "test:fish",
        "test:hide",
        "test:rare_hide",
        "test:surv_item",
        "test:bait",
        "test:log",
        "test:ash",
        "test:fm_ev_item",
        "test:herb",
        "test:pot",
        "test:star_dust",
        "test:plank",
        "test:pack_ing",
    ] {
        c.items.insert(id.into(), plain_item(id, 10));
    }

    // 1. Mining with stone, essence, bar, random_products_per_hit + payout > 2M (mastery.rs:866-912, payout.rs:71-74)
    c.mining_recipes.insert(
        "test:rock".into(),
        MiningRecipe {
            id: "test:rock".into(),
            display_name: "Rich Rock".into(),
            icon: String::new(),
            category: Some("test:mcat".into()),
            subcategory: None,
            base_experience: 20.0,
            base_interval: 1000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "test:ore".into(),
                quantity: 2,
            },
            random_products_per_hit: vec![chance_item("test:gem", 1, 0.2)],
            bar_item: Some("test:bar".into()),
            stone_item: Some("test:stone".into()),
            essence_item: Some("test:essence".into()),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Give player stone/essence/bar chances via shop bonus so those branches run
    let mut sp_mine = shop_unlock("test:sp_mine", 0);
    sp_mine.provides.bonuses = Some(ModifierBundle {
        global: vec![],
        component: vec![
            comp_mod("MelvorBase:MiningAction", "FlatStoneChance", 0.25),
            comp_mod("MelvorBase:MiningAction", "FlatEssenceChance", 0.25),
            comp_mod("MelvorBase:MiningAction", "FlatBarChance", 0.25),
            comp_mod("MelvorBase:SkillAction", "FlatDoublingChance", 0.20),
        ],
        combat_effect: vec![],
    });
    c.shop_purchases.insert(sp_mine.id.clone(), sp_mine);
    // Large-N ore task (ItemStatistic -> n * len > 2_000_000 -> payout.rs:71-72)
    c.mastery_guild_tasks.insert(
        "test:m_big".into(),
        MasteryGuildTask {
            id: "test:m_big".into(),
            skill_id: Some("MelvorBase:Mining".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:ItemStatistic",
                "Data": {"Item": "test:ore", "Statistic": "MelvorBase:MiningItemGained", "Value": 1_500_000.0}
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    for (tid, goal) in [
        (
            "test:m_any_rock",
            json!({"Type": "MelvorBase:MiningMineRock", "Data": {"MaxProgress": 5}}),
        ),
        (
            "test:m_any_fish",
            json!({"Type": "MelvorBase:FishingFishRecipe", "Data": {"MaxProgress": 5}}),
        ),
        (
            "test:m_any_fm",
            json!({"Type": "MelvorBase:FiremakingBurnRecipe", "Data": {"MaxProgress": 5}}),
        ),
        (
            "test:m_any_cook",
            json!({"Type": "MelvorBase:CookingCookRecipe", "Data": {"MaxProgress": 5}}),
        ),
        (
            "test:m_any_art",
            json!({"Type": "MelvorBase:ArtisanCreateRecipe", "Data": {"MaxProgress": 5}}),
        ),
        (
            "test:m_any_step",
            json!({"Type": "MelvorBase:ArtisanCompleteStep", "Data": {"MaxProgress": 5}}),
        ),
        (
            "test:m_any_herb",
            json!({"Type": "MelvorBase:HerbloreBrewPotionGroup", "Data": {"MaxProgress": 5}}),
        ),
        (
            "test:m_herb_cat",
            json!({"Type": "MelvorBase:HerbloreBrewPotionCategory", "Data": {"Category": "test:hcat", "MaxProgress": 5}}),
        ),
        (
            "test:m_any_hunt",
            json!({"Type": "MelvorBase:HuntingTrapAnimal", "Data": {"MaxProgress": 5}}),
        ),
        (
            "test:m_any_farm",
            json!({"Type": "MelvorBase:FarmingHarvestRecipe", "Data": {"MaxProgress": 5}}),
        ),
    ] {
        c.mastery_guild_tasks.insert(
            tid.into(),
            MasteryGuildTask {
                id: tid.into(),
                skill_id: Some("MelvorBase:Mining".into()),
                category: "easy".into(),
                custom_description: None,
                goal: Some(goal),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
    }

    // 2. Fishing with 0-weight random product (mastery.rs:983)
    c.fishing_recipes.insert(
        "test:fspot".into(),
        FishingRecipe {
            id: "test:fspot".into(),
            display_name: "Spot".into(),
            icon: String::new(),
            location: "loc".into(),
            subcategory: None,
            base_experience: 15.0,
            base_min_interval: 1000.0,
            base_max_interval: 1200.0,
            fish_chance: 1.0,
            junk_item: None,
            random_products: vec![
                WeightedItemDrop {
                    item_id: "test:fish".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 0.0,
                },
                WeightedItemDrop {
                    item_id: "test:fish".into(),
                    min_quantity: 1,
                    max_quantity: 1,
                    weight: 5.0,
                },
            ],
            special_products: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_tasks.insert(
        "test:f_t1".into(),
        MasteryGuildTask {
            id: "test:f_t1".into(),
            skill_id: Some("MelvorBase:Fishing".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({"Type": "MelvorBase:FishingFishRecipe", "Data": {"Recipe": "test:fspot", "MaxProgress": 5}})),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    // 3. Hunting with Deplete preferred bait + rare species + surveying products + invalid training conditions (mastery.rs:1082-1188, training.rs:755, 770)
    c.hunting_animal_species.insert(
        "test:sp_rare".into(),
        HuntingAnimalSpecies {
            id: "test:sp_rare".into(),
            display_name: "Rare".into(),
            icon: String::new(),
            extra_products: vec![chance_item("test:rare_hide", 1, 1.0)],
            requirements: vec![],
        },
    );
    c.hunting_animals.insert(
        "test:deer".into(),
        HuntingAnimal {
            id: "test:deer".into(),
            display_name: "Deer".into(),
            icon: String::new(),
            location: "loc".into(),
            tool: None,
            preferred_bait: Some("test:bait".into()),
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
            products: vec![chance_item("test:hide", 1, 1.0)],
            surveying_products: vec![chance_item("test:surv_item", 1, 0.5)],
            rare_species: vec![WeightedSpeciesRef {
                species_id: "test:sp_rare".into(),
                weight: 1.0,
            }],
            base_rare_species_chance: 0.25,
            enable_trapless: true,
            trapless_bonuses: vec![],
            trapless_requirements: vec![req_level("MelvorBase:Hunting", 5)],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_tasks.insert(
        "test:h_t1".into(),
        MasteryGuildTask {
            id: "test:h_t1".into(),
            skill_id: Some("MelvorBase:Hunting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({"Type": "MelvorBase:HuntingTrapAnimal", "Data": {"Animal": "test:deer", "MaxProgress": 5}})),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "test:h_bad_stat".into(),
        MasteryGuildTask {
            id: "test:h_bad_stat".into(),
            skill_id: Some("MelvorBase:Hunting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({"Type": "MelvorBase:HuntingAnimalSpecies", "Data": {"Species": "test:sp_rare", "Statistic": "test:WrongStat", "Count": 1}})),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "test:h_bad_jlv".into(),
        MasteryGuildTask {
            id: "test:h_bad_jlv".into(),
            skill_id: Some("MelvorBase:Hunting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(
                json!({"Type": "MelvorBase:HuntingJournalLevel", "Data": {"Level": 1, "Count": 1}}),
            ),
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    // 4. Firemaking with firemaking_events + level req (mastery.rs:1231-1256, 4234-4235)
    c.firemaking_recipes.insert(
        "test:burn1".into(),
        FiremakingRecipe {
            id: "test:burn1".into(),
            display_name: "Burn1".into(),
            icon: String::new(),
            category: Some("test:fmcat".into()),
            subcategory: None,
            base_experience: 20.0,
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
            requirements: vec![req_level("MelvorBase:Firemaking", 5)],
            display_requirements: vec![],
        },
    );
    c.firemaking_events.insert(
        "test:fmev".into(),
        FiremakingEvent {
            id: "test:fmev".into(),
            display_name: "Spark".into(),
            icon: String::new(),
            chance: 0.5,
            reward: Some(ItemQty {
                item_id: "test:fm_ev_item".into(),
                quantity: 1,
            }),
            requirements: vec![],
            category: Some("test:fmcat".into()),
        },
    );
    c.mastery_guild_tasks.insert(
        "test:fm_t1".into(),
        MasteryGuildTask {
            id: "test:fm_t1".into(),
            skill_id: Some("MelvorBase:Firemaking".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({"Type": "MelvorBase:FiremakingBurnRecipe", "Data": {"Recipe": "test:burn1", "MaxProgress": 5}})),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    // 5. Herblore with category (mastery.rs:1356-1381)
    c.herblore_recipes.insert(
        "test:hrec".into(),
        HerbloreRecipe {
            id: "test:hrec".into(),
            display_name: "Pot1".into(),
            icon: String::new(),
            category: Some("test:hcat".into()),
            subcategory: Some("test:subcat".into()),
            potion_group: None,
            potency: None,
            potion_class: None,
            base_experience: 20.0,
            base_preparing_interval: 500.0,
            base_heating_interval: 500.0,
            base_stirring_interval: 500.0,
            base_bottling_interval: 500.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:herb".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![chance_item("test:pot", 1, 1.0)],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_tasks.insert(
        "test:herb_t1".into(),
        MasteryGuildTask {
            id: "test:herb_t1".into(),
            skill_id: Some("MelvorBase:Herblore".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({"Type": "MelvorBase:ActionGainItem", "Data": {"Item": "test:pot", "MaxProgress": 3}})),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    // 6. Astrology with locked item event, locked table event, 0-weight table event, valid table event, unknown event, expired active bonus event (mastery.rs:419-580, 1397-1445, 4017, 4109-4111)
    c.astrology_item_events.insert(
        "test:aev_locked".into(),
        AstrologyItemEvent {
            id: "test:aev_locked".into(),
            display_name: "Locked Ev".into(),
            icon: String::new(),
            event_type: "Item".into(),
            chance: 0.2,
            item_id: "test:star_dust".into(),
            base_quantity: 1,
            level_scaling_quantity: 0.0,
            requirements: vec![req_level("MelvorBase:Astrology", 99)],
        },
    );
    c.astrology_item_events.insert(
        "test:aev_ok".into(),
        AstrologyItemEvent {
            id: "test:aev_ok".into(),
            display_name: "Ok Ev".into(),
            icon: String::new(),
            event_type: "Item".into(),
            chance: 0.5,
            item_id: "test:star_dust".into(),
            base_quantity: 1,
            level_scaling_quantity: 0.0,
            requirements: vec![],
        },
    );
    c.astrology_table_events.insert(
        "test:atev_locked".into(),
        AstrologyTableEvent {
            id: "test:atev_locked".into(),
            display_name: "Locked Table".into(),
            icon: String::new(),
            event_type: "Table".into(),
            chance: 0.2,
            requirements: vec![req_level("MelvorBase:Astrology", 99)],
            events: vec![WeightedEventRef {
                event_id: "test:aev_ok".into(),
                weight: 1.0,
            }],
        },
    );
    c.astrology_table_events.insert(
        "test:atev_zero".into(),
        AstrologyTableEvent {
            id: "test:atev_zero".into(),
            display_name: "Zero Table".into(),
            icon: String::new(),
            event_type: "Table".into(),
            chance: 0.2,
            requirements: vec![],
            events: vec![WeightedEventRef {
                event_id: "test:aev_ok".into(),
                weight: 0.0,
            }],
        },
    );
    c.astrology_table_events.insert(
        "test:atev_ok".into(),
        AstrologyTableEvent {
            id: "test:atev_ok".into(),
            display_name: "Ok Table".into(),
            icon: String::new(),
            event_type: "Table".into(),
            chance: 0.3,
            requirements: vec![],
            events: vec![WeightedEventRef {
                event_id: "test:aev_ok".into(),
                weight: 1.0,
            }],
        },
    );
    c.astrology_constellations.insert(
        "test:c_astro".into(),
        AstrologyConstellation {
            id: "test:c_astro".into(),
            display_name: "Star1".into(),
            icon: String::new(),
            category: None,
            base_experience: 20.0,
            base_interval: 1000.0,
            base_knowledge: 5.0,
            minor_node_unlock_knowledge: vec![10],
            minor_nodes: vec![],
            minor_nodes_per_major_node: 1,
            major_nodes: vec![],
            star_nodes: vec![],
            events: vec![
                "test:aev_locked".into(),
                "test:aev_ok".into(),
                "test:atev_locked".into(),
                "test:atev_zero".into(),
                "test:atev_ok".into(),
                "test:unknown_ev".into(),
            ],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_tasks.insert(
        "test:astro_ev_t".into(),
        MasteryGuildTask {
            id: "test:astro_ev_t".into(),
            skill_id: Some("MelvorBase:Astrology".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:AstrologyEventStatistic",
                "Data": {
                    "Statistic": "MelvorBase:AstrologyTimesEventObserved",
                    "Event": "test:aev_ok",
                    "Value": 5.0
                }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    // 7. Agility with missing obstacle ID & insufficient technique courses (mastery.rs:1481, 4133-4134, training.rs:562)
    simple_agility_course(&mut c, "test:agil", "test:obs", "test:tech", 10.0);
    if let Some(p) = c.agility_course_paths.get_mut("test:agil_path") {
        p.obstacles.push("test:missing_obs".into());
        p.random_obstacle_products
            .push(chance_item("test:ash", 1, 0.2));
    }
    c.mastery_guild_tasks.insert(
        "test:agil_cond".into(),
        MasteryGuildTask {
            id: "test:agil_cond".into(),
            skill_id: Some("MelvorBase:Agility".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:AgilityCourseStatistic",
                "Data": {"Course": "test:agil", "Statistic": "MelvorBase:AgilityCourseCompletions", "Count": 2}
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "test:agil_tech_insuff".into(),
        MasteryGuildTask {
            id: "test:agil_tech_insuff".into(),
            skill_id: Some("MelvorBase:Agility".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:AgilityNumTechniquesLevel",
                "Data": {"Level": 5, "NumTechniques": 5} // only 1 tech exists -> training.rs:560 (techniques())
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    // 8. Artisan Crafting supplied by a shop pack yielding 10 items per buy -> mastery/supplies.rs:1060-1068
    let mut sp_pack = shop_unlock("test:sp_pack", 50);
    sp_pack.default_buy_limit = 0;
    sp_pack.provides.items.push(ItemQty {
        item_id: "test:pack_ing".into(),
        quantity: 10,
    });
    c.shop_purchases.insert(sp_pack.id.clone(), sp_pack);
    c.artisan_recipes.insert(
        "test:craft_pack".into(),
        simple_artisan_recipe(
            "test:craft_pack",
            "MelvorBase:Crafting",
            "test:pack_ing",
            "test:plank",
            20.0,
            1000.0,
        ),
    );
    c.mastery_guild_tasks.insert(
        "test:craft_t1".into(),
        MasteryGuildTask {
            id: "test:craft_t1".into(),
            skill_id: Some("MelvorBase:Crafting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({"Type": "MelvorBase:ArtisanCreateRecipe", "Data": {"Recipe": "test:craft_pack", "MaxProgress": 3}})),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut prof = PlayerProfile::default();
    set_all_levels(&c, &mut prof, 20);
    prof.shop_purchases.insert("test:sp_mine".into(), 1);
    prof.owned_pool.set_currency(GP, 100_000);
    for (id, qty) in [("test:log", 100), ("test:herb", 100), ("test:bait", 50)] {
        prof.owned_pool.set_bank_quantity(id, qty);
        prof.owned_pool.set_consumable_quantity(id, qty);
    }
    let mut hlo = SkillLoadout::default();
    hlo.bait = Some(ConsumableSlotConfig::new(
        "test:bait",
        DepletionMode::Deplete,
    ));
    prof.skill_loadouts.insert("MelvorBase:Hunting".into(), hlo);
    // Active astrology bonus event with 1 charge -> expires during sample -> mastery.rs:503-505, 580
    prof.active_astrology_bonus_event = Some(ActiveAstrologyBonusEvent {
        event_id: "test:aev_ok".into(),
        charges_left: 1,
        is_activated: true,
    });

    let tok = SimJobToken::new();
    for sk in [
        "MelvorBase:Mining",
        "MelvorBase:Fishing",
        "MelvorBase:Hunting",
        "MelvorBase:Firemaking",
        "MelvorBase:Herblore",
        "MelvorBase:Astrology",
        "MelvorBase:Agility",
        "MelvorBase:Crafting",
    ] {
        let rep = plan_mastery_rush(
            &c,
            &MasteryRushRequest {
                profile: prof.clone(),
                skill_id: sk.into(),
                target_rank_id: None,
                use_bank_stock: true,
                include_locked: true,
                min_thieving_success_chance: None,
            },
            None,
            &tok,
        )
        .unwrap_or_else(|e| panic!("mastery rush failed for {sk}: {e:?}"));
        assert!(!rep.all_tasks.is_empty(), "expected tasks for {sk}");
        if sk == "MelvorBase:Agility" {
            let insuff = rep
                .all_tasks
                .iter()
                .find(|t| t.task_id == "test:agil_tech_insuff")
                .expect("expected test:agil_tech_insuff task");
            assert_eq!(insuff.status, MasteryTaskStatus::Locked);
            let reason = insuff.lock_reason.as_deref().unwrap_or("");
            assert!(
                reason.contains("Need safe, funded courses for 5 more techniques at level 5"),
                "unexpected lock reason for test:agil_tech_insuff: {reason:?}"
            );
        }
        if sk == "MelvorBase:Crafting" {
            let pack_task = rep
                .all_tasks
                .iter()
                .find(|t| t.task_id == "test:craft_t1")
                .expect("expected test:craft_t1 task");
            assert_eq!(pack_task.status, MasteryTaskStatus::Ready);
            assert!(pack_task.estimated_hours > 0.0 && pack_task.progress_per_hour > 0.0);
        }
    }
}

// ============================================================================
// GROUP 4: planner/* (mod, search, supplies, purchases, ledger, combat,
//          upgrades, next, payback, mastery/*, pens, herblore, account,
//          timeline, shop, passive)
// ============================================================================

#[test]
fn planner_ledger_and_upgrades_direct_edge_cases() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (id, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Astrology", "Astrology"),
        ("MelvorBase:Hunting", "Hunting"),
    ] {
        add_skill(&mut c, id, name);
    }
    c.items
        .insert("test:log".into(), plain_item("test:log", 10));
    c.items
        .insert("test:food".into(), food_item("test:food", 10, 50));
    c.items
        .insert("test:hide".into(), plain_item("test:hide", 20));
    c.items.insert(
        "test:tb_tool".into(),
        item(
            "test:tb_tool",
            10,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "test:Tool".into(),
                    requirements: vec![],
                    bonuses: Some(ModifierBundle {
                        global: vec![],
                        component: vec![comp_mod(
                            "MelvorBase:SkillAction",
                            "PercentActionInterval",
                            -0.1,
                        )],
                        combat_effect: vec![],
                    }),
                    can_equip_quantity: false,
                    consumes_on: vec![],
                }),
                ..Default::default()
            },
        ),
    );
    c.toolbelt_slots.insert(
        "test:tb_slot".into(),
        ToolbeltSlot {
            id: "test:tb_slot".into(),
            display_name: "Tool".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            fits_type: "test:Tool".into(),
            unlock_requirements: vec![],
        },
    );
    // Equipment with combat_effect (planner/upgrades.rs:1393)
    c.items.insert(
        "test:ce_helm".into(),
        equip_item(
            "test:ce_helm",
            20,
            "MelvorBase:Head",
            None,
            Some(ModifierBundle {
                global: vec![],
                component: vec![],
                combat_effect: vec![json!({"Character": {"Component": "Player"}, "Chance": 0.25})],
            }),
            None,
        ),
    );

    // Hunting animal without trap_type (upgrades.rs:791, 877) and with trap_type & 2 traps (L890-904)
    let mk_trap = |id: &str| {
        item(
            id,
            10,
            ItemCapabilities {
                hunting_trap: Some(HuntingTrapCapability {
                    trap_type: "test:Snare".into(),
                    trap_bonuses: vec![],
                    fail_bonuses: vec![],
                }),
                ..Default::default()
            },
        )
    };
    c.items.insert("test:trap_a".into(), mk_trap("test:trap_a"));
    c.items.insert("test:trap_b".into(), mk_trap("test:trap_b"));
    let mut sp_trap_a = shop_unlock("test:sp_trap_a", 5);
    sp_trap_a.default_buy_limit = 0;
    sp_trap_a.provides.items.push(ItemQty {
        item_id: "test:trap_a".into(),
        quantity: 1,
    });
    c.shop_purchases.insert(sp_trap_a.id.clone(), sp_trap_a);

    let mk_hunt = |id: &str, tt: Option<&str>, reqs: Vec<Requirement>| HuntingAnimal {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        location: "loc".into(),
        tool: None,
        preferred_bait: None,
        bait_modifier_template: vec![],
        trap_type: tt.map(Into::into),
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
        base_trap_success_chance: 1.0,
        products: vec![chance_item("test:hide", 1, 1.0)],
        surveying_products: vec![],
        rare_species: vec![],
        base_rare_species_chance: 0.0,
        enable_trapless: true,
        trapless_bonuses: vec![],
        trapless_requirements: vec![
            req_level("MelvorBase:Hunting", 5),
            Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Woodcutting".into(),
                    level: 15,
                },
            },
            Requirement {
                is_or: true,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Woodcutting".into(),
                    level: 20,
                },
            },
        ],
        requirements: reqs,
        display_requirements: vec![],
    };
    c.hunting_animals.insert(
        "test:h_notrap".into(),
        mk_hunt("test:h_notrap", None, vec![]),
    );
    c.hunting_animals.insert(
        "test:h_trapped".into(),
        mk_hunt("test:h_trapped", Some("test:Snare"), vec![]),
    );
    c.hunting_animals.insert(
        "test:h_locked".into(),
        mk_hunt(
            "test:h_locked",
            None,
            vec![req_level("MelvorBase:Hunting", 99)],
        ),
    );

    // Astrology constellations for upgrades.rs:371, 377, 447, 461, 1473, 1519, 1524, 1528, 1549, 1554
    c.astrology_nodes.insert(
        "test:mn1".into(),
        AstrologyNode {
            id: "test:mn1".into(),
            display_name: "MN1".into(),
            node_type: "Minor".into(),
            description: None,
            bonuses: Some(ModifierBundle {
                global: vec![GlobalModifier {
                    stat_group: "MelvorBase:SkillExperience".into(),
                    value: 0.1,
                    condition: None,
                    scaling: None,
                }],
                component: vec![],
                combat_effect: vec![],
            }),
            unlock_requirements: vec![],
        },
    );
    c.astrology_nodes.insert(
        "test:mj1".into(),
        AstrologyNode {
            id: "test:mj1".into(),
            display_name: "MJ1".into(),
            node_type: "Major".into(),
            description: None,
            bonuses: Some(ModifierBundle {
                global: vec![GlobalModifier {
                    stat_group: "MelvorBase:SkillExperience".into(),
                    value: 0.2,
                    condition: None,
                    scaling: None,
                }],
                component: vec![],
                combat_effect: vec![],
            }),
            unlock_requirements: vec![],
        },
    );
    c.astrology_nodes.insert(
        "test:mj_locked".into(),
        AstrologyNode {
            id: "test:mj_locked".into(),
            display_name: "MJ Locked".into(),
            node_type: "Major".into(),
            description: None,
            bonuses: None,
            unlock_requirements: vec![req_level("MelvorBase:Astrology", 99)],
        },
    );
    c.astrology_constellations.insert(
        "test:c_locked".into(),
        AstrologyConstellation {
            id: "test:c_locked".into(),
            display_name: "Locked".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            base_knowledge: 5.0,
            minor_node_unlock_knowledge: vec![10],
            minor_nodes: vec!["test:mn1".into()],
            minor_nodes_per_major_node: 1,
            major_nodes: vec!["test:mj1".into()],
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
        "test:c_zero_k".into(),
        AstrologyConstellation {
            id: "test:c_zero_k".into(),
            display_name: "ZeroK".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            base_knowledge: 0.0, // L1473
            minor_node_unlock_knowledge: vec![10],
            minor_nodes: vec!["test:mn1".into()],
            minor_nodes_per_major_node: 0, // L1519
            major_nodes: vec!["test:mj1".into()],
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.astrology_constellations.insert(
        "test:c_edge".into(),
        AstrologyConstellation {
            id: "test:c_edge".into(),
            display_name: "Edge".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            base_interval: 1000.0,
            base_knowledge: 5.0,
            minor_node_unlock_knowledge: vec![10],
            minor_nodes: vec!["test:mn1".into()],
            minor_nodes_per_major_node: 1,
            major_nodes: vec![
                "test:mj_missing".into(),
                "test:mj1".into(),
                "test:mj_locked".into(),
            ],
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut prof = PlayerProfile::default();
    set_all_levels(&c, &mut prof, 10);
    prof.equipped_items.insert("test:ce_helm".into(), 1); // upgrades.rs:165
    prof.equipped_toolbelt_items
        .insert("test:tb_tool".into(), 1); // upgrades.rs:169
    prof.owned_pool.set_bank_quantity("test:food", 50);
    prof.owned_pool.set_consumable_quantity("test:food", 50);
    let mut clo = SkillLoadout::default();
    clo.food = Some(ConsumableSlotConfig::new(
        "test:food",
        DepletionMode::Deplete,
    ));
    prof.skill_loadouts.insert("MelvorBase:Combat".into(), clo);
    let mut ast_state = AstrologyConstellationState::default();
    ast_state.knowledge = 100.0;
    ast_state.unlocked_minor_nodes.insert("test:mn1".into());
    ast_state.unlocked_major_nodes.insert("test:mj1".into());
    prof.astrology_constellations
        .insert("test:c_edge".into(), ast_state);

    // Direct UpgradeCandidate::apply error/idempotent branches (upgrades.rs:371, 377, 447, 461)
    let mk_astro_cand = |cid: &str, mj: Option<&str>| UpgradeCandidate {
        id: "u".into(),
        label: "u".into(),
        prep: vec![],
        setup: UpgradeSetup::AstrologyNodes {
            constellation_id: cid.into(),
            minor_nodes: vec![],
            major_node: mj.map(Into::into),
        },
        target_skill_ids: BTreeSet::new(),
    };
    assert!(
        mk_astro_cand("test:no_const", None)
            .apply(&c, &mut prof.clone())
            .is_err()
    ); // L371
    assert!(
        mk_astro_cand("test:c_locked", None)
            .apply(&c, &mut prof.clone())
            .is_err()
    ); // L377
    assert!(
        mk_astro_cand("test:c_edge", Some("test:mj1"))
            .apply(&c, &mut prof.clone())
            .is_ok()
    ); // L447
    assert!(
        mk_astro_cand("test:c_edge", Some("test:mj_locked"))
            .apply(&c, &mut prof.clone())
            .is_err()
    ); // L461

    // discover_upgrades across Hunting, Combat, Astrology
    let up_notrap = discover_upgrades(
        &c,
        &prof,
        &ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: "test:h_notrap".into(),
        }),
        &BTreeSet::new(),
    );
    let up_trapped = discover_upgrades(
        &c,
        &prof,
        &ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: "test:h_trapped".into(),
        }),
        &BTreeSet::new(),
    );
    let up_locked = discover_upgrades(
        &c,
        &prof,
        &ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: "test:h_locked".into(),
        }),
        &BTreeSet::new(),
    );
    let up_combat = discover_upgrades(
        &c,
        &prof,
        &ChainTarget::Combat(CombatTarget::Enemy("test:e".into())),
        &BTreeSet::new(),
    );
    assert!(
        up_locked.is_empty(),
        "locked animal must not yield upgrades: {up_locked:?}"
    );
    assert!(up_notrap.iter().all(|u| !u.id.is_empty()));
    assert!(up_trapped.iter().all(|u| !u.id.is_empty()));
    assert!(up_combat.iter().all(|u| !u.id.is_empty()));

    // Direct Ledger edge cases (planner/ledger.rs:163, 167-169, 214, 225, 1033-1042, 1129-1131, 1239, 1276, 1310)
    let mut bad_sched = Ledger::new(prof.clone(), AfkSchedule::Repeating(vec![]));
    let ok_step = TimedStep {
        activity_id: "a".into(),
        label: "a".into(),
        active_hours: 1.0,
        complete: true,
        ..Default::default()
    };
    assert!(matches!(
        bad_sched.apply_timed(&c, ok_step.clone()),
        Err(SimError::InvalidSchedule(_))
    )); // L163

    let mut tiny_sched = Ledger::new(prof.clone(), AfkSchedule::Repeating(vec![1e-12]));
    assert!(matches!(
        tiny_sched.apply_timed(&c, ok_step.clone()),
        Err(SimError::InvalidSchedule(_))
    )); // L167-169

    let mut neg_ledger = Ledger::new(prof.clone(), AfkSchedule::Continuous);
    let neg_step = TimedStep {
        activity_id: "neg".into(),
        label: "neg".into(),
        active_hours: -1.0,
        complete: true,
        ..Default::default()
    };
    assert!(matches!(
        neg_ledger.apply_timed(&c, neg_step),
        Err(SimError::InvalidSchedule(_))
    )); // L1129-1131

    // SingleWindow where hours <= cap (L214), plus zero currencies_spent/outputs/xp (L1239, 1276, 1310), plus passive slots.is_empty() (L1033-1036)
    let mut cap_ledger = Ledger::new(
        prof.clone(),
        AfkSchedule::SingleWindow {
            hours: 4.0,
            offline_cap_hours: Some(8.0),
        },
    );
    let mut edge_step = TimedStep {
        activity_id: "edge".into(),
        label: "edge".into(),
        active_hours: 1.0,
        passive_hours: 2.0,
        complete: true,
        ..Default::default()
    };
    edge_step.currencies_spent.insert(GP.into(), 0);
    edge_step.outputs.insert("test:log".into(), 0);
    edge_step
        .xp_by_skill
        .insert("MelvorBase:Woodcutting".into(), 0.0);
    assert!(
        cap_ledger
            .apply_timed(&c, edge_step)
            .expect("apply_timed succeeds")
    );

    // Overflow finish time (L225/229/1040-1042)
    let mut big_ledger = Ledger::new(
        prof.clone(),
        AfkSchedule::SingleWindow {
            hours: 10.0,
            offline_cap_hours: Some(5.0),
        },
    );
    let huge_step = TimedStep {
        activity_id: "huge".into(),
        label: "huge".into(),
        active_hours: 1e308,
        complete: true,
        ..Default::default()
    };
    assert!(matches!(
        big_ledger.apply_timed(&c, huge_step),
        Err(SimError::InvalidSchedule(_))
    ));

    // Ledger::apply_chain cancelled (L1138)
    let cancel = SimJobToken::new();
    cancel.cancel();
    let req = ChainRequest::new(
        prof,
        ChainTarget::Item {
            item_id: "test:log".into(),
        },
    );
    assert!(matches!(
        neg_ledger.apply_chain(&c, &req, None, 1, &cancel),
        Err(SimError::Cancelled)
    ));
}

#[test]
fn planner_purchases_shortcuts_distractions_combat_and_timeline_matrix() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (id, name) in [
        ("MelvorBase:Agility", "Agility"),
        ("MelvorBase:Thieving", "Thieving"),
        ("MelvorBase:Woodcutting", "Woodcutting"),
    ] {
        add_skill(&mut c, id, name);
    }
    c.items
        .insert("test:log".into(), plain_item("test:log", 10));
    c.items
        .insert("test:food".into(), food_item("test:food", 5, 100));
    c.items.insert(
        "test:arrow".into(),
        equip_item(
            "test:arrow",
            2,
            "MelvorBase:Ammo",
            None,
            None,
            Some("MelvorBase:Arrow"),
        ),
    );
    c.items.insert(
        "test:sword".into(),
        combat_weapon(
            "test:sword",
            20,
            "MelvorBase:Melee",
            false,
            "MelvorBase:MeleeStrengthBonus",
            30.0,
            0.0,
            None,
            None,
        ),
    );
    c.items.insert(
        "test:bow".into(),
        combat_weapon(
            "test:bow",
            20,
            "MelvorBase:Bow",
            true,
            "MelvorBase:RangedStrengthBonus",
            30.0,
            0.0,
            Some("MelvorBase:Arrow"),
            None,
        ),
    );
    c.woodcutting_recipes.insert(
        "test:wc".into(),
        simple_wc_recipe("test:wc", "test:log", 50.0, 1000.0),
    );

    // Agility course with shortcut_costs -> planner/purchases.rs:35, 42, 50, 332-336, 579-593, 734-744
    simple_agility_course(&mut c, "test:agil", "test:obs", "test:tech", 10.0);
    if let Some(obs) = c.agility_obstacles.get_mut("test:obs") {
        obs.base_interval = 4000.0;
        obs.shortcut_costs = Some(CostBundle {
            items: vec![],
            currencies: vec![CurrencyQty {
                currency_id: GP.into(),
                quantity: 10,
            }],
        });
    }
    if let Some(path) = c.agility_course_paths.get_mut("test:agil_path") {
        path.base_experience = 80.0;
    }

    // Thieving with distraction -> planner/purchases.rs:353, 797-803
    let mut sp_dist = shop_unlock("test:sp_dist", 10);
    sp_dist.provides.bonuses = Some(ModifierBundle {
        global: vec![],
        component: vec![comp_mod("MelvorBase:ThievingAction", "FlatStealth", 200.0)],
        combat_effect: vec![],
    });
    c.shop_purchases.insert(sp_dist.id.clone(), sp_dist);
    c.thieving_locations.insert(
        "test:tloc".into(),
        ThievingLocation {
            id: "test:tloc".into(),
            display_name: "Loc".into(),
            icon: String::new(),
            available_distractions: vec!["test:tdist".into()],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.thieving_distractions.insert(
        "test:tdist".into(),
        ThievingDistraction {
            id: "test:tdist".into(),
            display_name: "TDist".into(),
            bonuses: vec![comp_mod("MelvorBase:ThievingAction", "FlatStealth", 200.0)],
            requirements: vec![req_shop("test:sp_dist")],
            linked_shop_purchase: Some("test:sp_dist".into()),
        },
    );
    c.thieving_recipes.insert(
        "test:trec".into(),
        ThievingRecipe {
            id: "test:trec".into(),
            display_name: "TRec".into(),
            icon: String::new(),
            category: "test:tloc".into(),
            recipe_type: None,
            base_experience: 60.0,
            base_interval: 1000.0,
            stages: 1,
            damage: 5,
            perception: 100.0,
            base_currency_loot_chance: 1.0,
            currency_reward: Some(CurrencyRange {
                currency_id: GP.into(),
                min_quantity: 10,
                max_quantity: 10,
            }),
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

    // Combat area shop bonus scoped to a DIFFERENT area (planner/purchases.rs:312-316)
    let mut sp_other_area = shop_unlock("test:sp_other_area", 10);
    let mut area_mod = comp_mod("MelvorBase:CombatAreas", "PercentAccuracyRating", 0.2);
    area_mod.local_context = Some(json!({"Area": "test:area_other"}));
    sp_other_area.provides.bonuses = Some(ModifierBundle {
        global: vec![],
        component: vec![area_mod],
        combat_effect: vec![],
    });
    c.shop_purchases
        .insert(sp_other_area.id.clone(), sp_other_area);

    // Prayers with PercentEvasionRating, PercentDamageTaken, PercentMaxHit (planner/combat.rs:1729-1735)
    c.prayer_slots.insert(
        "test:ps".into(),
        PrayerSlot {
            id: "test:ps".into(),
            fits_type: "MelvorBase:Standard".into(),
            unlock_requirements: vec![],
        },
    );
    c.prayers.insert(
        "test:pr_mix".into(),
        Prayer {
            id: "test:pr_mix".into(),
            display_name: "Mix Prayer".into(),
            icon: String::new(),
            fits_in_slot: "MelvorBase:Standard".into(),
            bonuses: Some(ModifierBundle {
                global: vec![],
                component: vec![
                    comp_mod("MelvorBase:Combat", "PercentEvasionRating", 0.1),
                    comp_mod("MelvorBase:Combat", "PercentDamageTaken", -0.1),
                    comp_mod("MelvorBase:Combat", "PercentMaxHit", 0.1),
                ],
                combat_effect: vec![],
            }),
            cost: CurrencyQty {
                currency_id: "MelvorBase:PrayerPoints".into(),
                quantity: 2,
            },
            consumes_on: Some(TypedData {
                kind: "MelvorBase:PlayerAttack".into(),
                data: json!({}),
            }),
            unlock_requirements: vec![],
        },
    );

    // Enemies: easy mob, locked mob (combat.rs:582-585), 4 immune mobs for dungeon (>3 immune -> combat.rs:1443), dark area (combat.rs:853)
    let e_easy = enemy("test:e_easy", 15, 5, 5, 5.0, 2000.0);
    let mut e_locked = enemy("test:e_locked", 15, 5, 5, 5.0, 2000.0);
    e_locked
        .requirements
        .push(req_level("MelvorBase:Attack", 99));
    c.enemies.insert(e_easy.id.clone(), e_easy);
    c.enemies.insert(e_locked.id.clone(), e_locked);

    c.combat_passives.insert(
        "test:imm".into(),
        CombatPassive {
            id: "test:imm".into(),
            display_name: "Imm".into(),
            modifiers: ModifierBundle {
                global: vec![],
                component: vec![comp_mod(
                    "MelvorBase:DamageImmunity",
                    "FlatDamageImmunity",
                    1.0,
                )],
                combat_effect: vec![],
            },
        },
    );
    for i in 0..4 {
        let mut ei = enemy(&format!("test:e_imm_{i}"), 20, 5, 5, 5.0, 2000.0);
        ei.passives.push("test:imm".into());
        c.enemies.insert(ei.id.clone(), ei);
    }
    c.combat_areas.insert(
        "test:area_easy".into(),
        combat_area("test:area_easy", vec!["test:e_easy"], 0),
    );
    c.combat_areas.insert(
        "test:area_dark".into(),
        combat_area("test:area_dark", vec!["test:e_easy"], 25),
    );
    c.dungeons.insert(
        "test:dg_imm4".into(),
        dungeon(
            "test:dg_imm4",
            vec![
                "test:e_imm_0",
                "test:e_imm_1",
                "test:e_imm_2",
                "test:e_imm_3",
            ],
            0,
            DropPool::default(),
        ),
    );

    let mut prof = PlayerProfile::default();
    set_all_levels(&c, &mut prof, 10);
    add_autoeat_shop(&mut c, &mut prof, 0.40);
    c.acquisition_index = AcquisitionIndex::build(&c);
    prof.owned_pool.set_currency(GP, 50_000);
    prof.owned_pool
        .set_currency("MelvorBase:PrayerPoints", 5_000);
    prof.owned_pool.set_bank_quantity("test:sword", 1);
    prof.owned_pool.set_bank_quantity("test:bow", 1);
    prof.owned_pool.set_bank_quantity("test:food", 500);
    prof.owned_pool.set_consumable_quantity("test:food", 500);
    prof.owned_pool.set_bank_quantity("test:arrow", 500);
    prof.owned_pool.set_consumable_quantity("test:arrow", 500);
    let mut clo = SkillLoadout::default();
    clo.equipment
        .insert("MelvorBase:Weapon".into(), "test:sword".into());
    clo.attack_stance = Some("MelvorBase:Stab".into());
    clo.food = Some(ConsumableSlotConfig::new(
        "test:food",
        DepletionMode::Deplete,
    ));
    clo.prayers.insert("test:ps".into(), "test:pr_mix".into());
    prof.skill_loadouts
        .insert("MelvorBase:Combat".into(), clo.clone());
    // Extra enemy loadout for an enemy NOT in the target fight (combat.rs:228)
    prof.slayer_preferences
        .enemy_loadouts
        .insert("test:e_locked".into(), clo);

    let runner = SimRunner::new(Arc::new(c), prof.clone());
    let tok = SimJobToken::new();

    // 1. Validation errors in plan_route (search.rs:707, 911-912, 1013; mod.rs:931, 933; next.rs:606)
    assert!(
        plan_route(
            &runner,
            &PlannerRequest {
                profile: prof.clone(),
                goal: Goal::Item {
                    item_id: "test:missing".into(),
                    quantity: 0,
                    final_bank: false
                },
                max_upgrades: 1,
                setup_hours: 1.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
            &tok
        )
        .is_err()
    );
    let already_lv = plan_route(
        &runner,
        &PlannerRequest {
            profile: prof.clone(),
            goal: Goal::Level {
                skill_id: "MelvorBase:Woodcutting".into(),
                level: 5,
                pin: None,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &tok,
    )
    .expect("already at target level succeeds");
    assert!(already_lv.fastest.is_some());
    assert!(
        plan_route(
            &runner,
            &PlannerRequest {
                profile: prof.clone(),
                goal: Goal::Level {
                    skill_id: "MelvorBase:Woodcutting".into(),
                    level: 12,
                    pin: Some(ChainTarget::SkillAction(SkillActionTarget::Thieving {
                        recipe_id: "test:trec".into()
                    })),
                },
                max_upgrades: 1,
                setup_hours: 1.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
            &tok
        )
        .is_err()
    );
    assert!(
        plan_route(
            &runner,
            &PlannerRequest {
                profile: prof.clone(),
                goal: Goal::Level {
                    skill_id: "MelvorBase:Woodcutting".into(),
                    level: 12,
                    pin: None
                },
                max_upgrades: 1,
                setup_hours: -1.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
            &tok
        )
        .is_err()
    );
    let mut bad_prof = prof.clone();
    bad_prof.afk_schedule = AfkSchedule::Repeating(vec![]);
    assert!(matches!(
        plan_route(
            &runner,
            &PlannerRequest {
                profile: bad_prof,
                goal: Goal::Level {
                    skill_id: "MelvorBase:Woodcutting".into(),
                    level: 12,
                    pin: None
                },
                max_upgrades: 1,
                setup_hours: 1.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
            &tok
        ),
        Err(SimError::InvalidSchedule(_))
    ));
    let empty_runner = SimRunner::new(Arc::new(GameCatalog::default()), PlayerProfile::default());
    assert!(
        plan_route(
            &empty_runner,
            &PlannerRequest {
                profile: PlayerProfile::default(),
                goal: Goal::Next {},
                max_upgrades: 1,
                setup_hours: 1.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
            &tok
        )
        .is_err()
    );

    // 2. Agility shortcut & Thieving distraction & Combat skill level (search.rs:1140-1146, shop.rs:102, purchases.rs:332-336, 579-593, 734-744, 797-803)
    for (sk, lv) in [
        ("MelvorBase:Agility", 12),
        ("MelvorBase:Thieving", 12),
        ("MelvorBase:Attack", 12),
    ] {
        let rep = plan_route(
            &runner,
            &PlannerRequest {
                profile: prof.clone(),
                goal: Goal::Level {
                    skill_id: sk.into(),
                    level: lv,
                    pin: None,
                },
                max_upgrades: 2,
                setup_hours: 2.0,
                excluded_skills: BTreeSet::new(),
                deep: false,
            },
            &tok,
        )
        .unwrap_or_else(|e| panic!("Level route failed for {sk}: {e:?}"));
        assert!(rep.fastest.is_some(), "expected fastest route for {sk}");
    }
    let train_opts = combat_training_options(runner.catalog(), &prof, "MelvorBase:Attack");
    assert!(!train_opts.is_empty(), "expected Attack training options");

    // 3. Goal::Combat with prayers + other-area shop bonus + non-continuous AFK schedule (supplies.rs:1066-1069, ledger.rs:365, 378)
    let mut sched_prof = prof.clone();
    sched_prof.afk_schedule = AfkSchedule::Repeating(vec![1.0, 2.0]);
    let cb_rep = plan_route(
        &runner,
        &PlannerRequest {
            profile: sched_prof.clone(),
            goal: Goal::Combat {
                target: CombatTarget::EnemyInArea {
                    enemy_id: "test:e_easy".into(),
                    area_id: "test:area_easy".into(),
                },
                duration_hours: Some(0.5),
                loadout_override: None,
                fighting_slayer_task: false,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &tok,
    )
    .expect("Goal::Combat with prayer succeeds");
    assert!(cb_rep.fastest.is_some());

    // 4. plan_combat_block error/edge cases (combat.rs:578, 582-585, 853, 1443, 1564-1567)
    assert!(
        plan_combat_block(
            runner.catalog(),
            &prof,
            &CombatBlockRequest {
                target: CombatTarget::Enemy("test:unknown".into()),
                duration_hours: Some(0.25),
                ..Default::default()
            },
            &tok
        )
        .is_err()
    );
    assert!(
        plan_combat_block(
            runner.catalog(),
            &prof,
            &CombatBlockRequest {
                target: CombatTarget::Enemy("test:e_locked".into()),
                duration_hours: Some(0.25),
                ..Default::default()
            },
            &tok
        )
        .is_err()
    );
    let dark_plan = plan_combat_block(
        runner.catalog(),
        &prof,
        &CombatBlockRequest {
            target: CombatTarget::EnemyInArea {
                enemy_id: "test:e_easy".into(),
                area_id: "test:area_dark".into(),
            },
            duration_hours: Some(0.25),
            ..Default::default()
        },
        &tok,
    )
    .expect("dark area combat block succeeds");
    assert!(
        !dark_plan.candidates.is_empty(),
        "expected dark area candidates"
    );
    let imm4_plan = plan_combat_block(
        runner.catalog(),
        &prof,
        &CombatBlockRequest {
            target: CombatTarget::Dungeon("test:dg_imm4".into()),
            duration_hours: Some(0.25),
            ..Default::default()
        },
        &tok,
    )
    .expect("4-immune dungeon block reports immunity reasons");
    assert!(
        !imm4_plan.candidates.is_empty(),
        "expected 4-immune dungeon candidate"
    );

    // 5. evaluate_afk_schedule_plan covering planner/supplies/timeline.rs
    let cands = vec![
        ScheduleStepCandidate {
            node_path_key: "wc".into(),
            item_id: "test:log".into(),
            activity_label: "WC".into(),
            target: ChainTarget::SkillAction(SkillActionTarget::Woodcutting {
                recipe_id: "test:wc".into(),
            }),
            loadout: SkillLoadout::default(),
            is_input_bounded: false,
        },
        ScheduleStepCandidate {
            node_path_key: "cb".into(),
            item_id: "test:e_easy".into(),
            activity_label: "Combat".into(),
            target: ChainTarget::Combat(CombatTarget::EnemyInArea {
                enemy_id: "test:e_easy".into(),
                area_id: "test:area_easy".into(),
            }),
            loadout: prof.loadout_for_skill("MelvorBase:Combat"),
            is_input_bounded: true,
        },
        ScheduleStepCandidate {
            node_path_key: "other".into(),
            item_id: "test:log".into(),
            activity_label: "Item".into(),
            target: ChainTarget::Item {
                item_id: "test:log".into(),
            },
            loadout: SkillLoadout::default(),
            is_input_bounded: false,
        },
    ];
    let sched_rep = evaluate_afk_schedule_plan(
        runner.catalog(),
        &sched_prof,
        &AfkSchedule::Repeating(vec![0.5, 0.5, 0.5]),
        &cands,
        None,
        2,
        42,
        Some(runner.cache()),
        &tok,
    )
    .expect("evaluate_afk_schedule_plan succeeds");
    assert!(!sched_rep.blocks.is_empty());
}

#[test]
fn planner_next_payback_herblore_ranching_and_mastery_matrix() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (id, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Mining", "Mining"),
        ("MelvorBase:Agility", "Agility"),
        ("MelvorBase:Astrology", "Astrology"),
        ("MelvorBase:Herblore", "Herblore"),
        ("MelvorBase:Ranching", "Ranching"),
    ] {
        add_skill(&mut c, id, name);
    }
    c.mastery_guild_categories.insert("easy".into(), easy_cat());

    // Disabled equipment slot (account.rs:73-78) + 2 potion slots (account.rs:280-281) + shared gear across 2 skills (payback.rs:475-484)
    c.equipment_slots.insert(
        "MelvorBase:RingSlot2".into(),
        EquipmentSlot {
            id: "MelvorBase:RingSlot2".into(),
            display_name: "Ring2".into(),
            fits_type: "MelvorBase:CombatEquipment".into(),
            unlock_requirements: vec![],
        },
    );
    for ps in ["test:ps_a", "test:ps_b"] {
        c.toolbelt_slots.insert(
            ps.into(),
            ToolbeltSlot {
                id: ps.into(),
                display_name: ps.into(),
                skill_id: Some("MelvorBase:Woodcutting".into()),
                fits_type: "MelvorBase:Potion".into(),
                unlock_requirements: vec![],
            },
        );
    }
    c.items
        .insert("test:log".into(), plain_item("test:log", 10));
    c.items
        .insert("test:ore".into(), plain_item("test:ore", 10));
    c.items
        .insert("test:herb".into(), plain_item("test:herb", 5));
    c.items
        .insert("test:pot1".into(), plain_item("test:pot1", 20));
    c.items
        .insert("test:pot2".into(), plain_item("test:pot2", 40));
    c.items
        .insert("test:wool".into(), plain_item("test:wool", 20));
    c.items
        .insert("test:wool_byprod".into(), plain_item("test:wool_byprod", 5));
    c.items
        .insert("test:treat".into(), plain_item("test:treat", 5));

    let shared_xp = ModifierBundle {
        global: vec![GlobalModifier {
            stat_group: "MelvorBase:SkillExperience".into(),
            value: 0.25,
            condition: None,
            scaling: None,
        }],
        component: vec![],
        combat_effect: vec![],
    };
    // Shared nondepleting headgear giving global XP to BOTH Woodcutting & Mining -> payback.rs:475-484!
    c.items.insert(
        "test:shared_hat".into(),
        equip_item(
            "test:shared_hat",
            50,
            "MelvorBase:Head",
            None,
            Some(shared_xp.clone()),
            None,
        ),
    );
    c.items.insert(
        "test:ring2_item".into(),
        equip_item(
            "test:ring2_item",
            50,
            "MelvorBase:RingSlot2",
            None,
            Some(shared_xp.clone()),
            None,
        ),
    );
    c.items.insert(
        "test:wc_pot".into(),
        item(
            "test:wc_pot",
            5,
            ItemCapabilities {
                toolbelt: Some(ToolbeltCapability {
                    fits_in_slot: "MelvorBase:Potion".into(),
                    requirements: vec![],
                    bonuses: Some(shared_xp.clone()),
                    can_equip_quantity: true,
                    consumes_on: vec![TypedData {
                        kind: "MelvorBase:SkillAction".into(),
                        data: json!({}),
                    }],
                }),
                ..Default::default()
            },
        ),
    );
    let mut sp_hat = shop_unlock("test:sp_hat", 20);
    sp_hat.provides.items.push(ItemQty {
        item_id: "test:shared_hat".into(),
        quantity: 1,
    });
    c.shop_purchases.insert(sp_hat.id.clone(), sp_hat);

    c.woodcutting_recipes.insert(
        "test:wc".into(),
        simple_wc_recipe("test:wc", "test:log", 20.0, 1000.0),
    );
    c.mining_recipes.insert(
        "test:mine".into(),
        MiningRecipe {
            id: "test:mine".into(),
            display_name: "Mine".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 1000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "test:ore".into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    simple_agility_course(&mut c, "test:agil", "test:obs", "test:tech", 10.0);
    if let Some(obs) = c.agility_obstacles.get_mut("test:obs") {
        obs.shortcut_costs = Some(CostBundle {
            items: vec![],
            currencies: vec![CurrencyQty {
                currency_id: GP.into(),
                quantity: 10,
            }],
        });
    }

    // Astrology with minor+major nodes (account.rs:308-396, payback.rs:395-396)
    c.astrology_nodes.insert(
        "test:mn".into(),
        AstrologyNode {
            id: "test:mn".into(),
            display_name: "MN".into(),
            node_type: "Minor".into(),
            description: None,
            bonuses: Some(shared_xp.clone()),
            unlock_requirements: vec![],
        },
    );
    c.astrology_nodes.insert(
        "test:mj".into(),
        AstrologyNode {
            id: "test:mj".into(),
            display_name: "MJ".into(),
            node_type: "Major".into(),
            description: None,
            bonuses: Some(shared_xp.clone()),
            unlock_requirements: vec![],
        },
    );
    c.astrology_constellations.insert(
        "test:const_ok".into(),
        AstrologyConstellation {
            id: "test:const_ok".into(),
            display_name: "ConstOk".into(),
            icon: String::new(),
            category: None,
            base_experience: 15.0,
            base_interval: 1000.0,
            base_knowledge: 10.0,
            minor_node_unlock_knowledge: vec![10],
            minor_nodes: vec!["test:mn".into()],
            minor_nodes_per_major_node: 1,
            major_nodes: vec!["test:mj".into(), "test:missing_mj".into()],
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.astrology_constellations.insert(
        "test:const_zero".into(),
        AstrologyConstellation {
            id: "test:const_zero".into(),
            display_name: "ConstZero".into(),
            icon: String::new(),
            category: None,
            base_experience: 15.0,
            base_interval: 1000.0,
            base_knowledge: 0.0,
            minor_node_unlock_knowledge: vec![10],
            minor_nodes: vec!["test:mn".into()],
            minor_nodes_per_major_node: 1,
            major_nodes: vec![],
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Woodcutting Mastery rank already earned & bonus for Goal::Next (payback.rs:537, 655, 671-672)
    add_rank(&mut c, "MelvorBase:Woodcutting", "wc_r1", 0.50);
    c.mastery_guild_tasks.insert("test:wc_t1".into(), MasteryGuildTask {
        id: "test:wc_t1".into(), skill_id: Some("MelvorBase:Woodcutting".into()), category: "easy".into(),
        custom_description: None,
        goal: Some(json!({"Type": "MelvorBase:WoodcuttingCutTree", "Data": {"Recipe": "test:wc", "MaxProgress": 2}})),
        condition_goal: None, has_trigger_goal: false, linked_task: None,
    });
    c.mastery_guild_bonuses.insert(
        "test:wc_b".into(),
        MasteryGuildBonus {
            id: "test:wc_b".into(),
            skill_id: Some("MelvorBase:Woodcutting".into()),
            display_name: "WC Guild".into(),
            requirements: vec![
                req_level("MelvorBase:Woodcutting", 1),
                Requirement {
                    is_or: false,
                    kind: RequirementKind::MasteryGuildRank {
                        skill_id: "MelvorBase:Woodcutting".into(),
                        rank_id: "wc_r1".into(),
                    },
                },
            ],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                items: vec![],
                currencies: vec![],
                bonuses: Some(shared_xp.clone()),
            },
        },
    );

    // Herblore mastery with HerbloreBrewPotionGroup locked by ItemStatistic + Level (planner/search/herblore.rs:41-173)
    add_rank(&mut c, "MelvorBase:Herblore", "hb_r1", 0.50);
    c.herblore_potion_groups.insert(
        "test:pg1".into(),
        HerblorePotionGroup {
            id: "test:pg1".into(),
            display_name: "PG1".into(),
            icon: String::new(),
            category: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.herblore_recipes.insert(
        "test:hb_t1".into(),
        HerbloreRecipe {
            id: "test:hb_t1".into(),
            display_name: "HB T1".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: Some("test:pg1".into()),
            potency: Some("I".into()),
            potion_class: None,
            base_experience: 60.0,
            base_preparing_interval: 250.0,
            base_heating_interval: 250.0,
            base_stirring_interval: 250.0,
            base_bottling_interval: 250.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:herb".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![chance_item("test:pot1", 1, 1.0)],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.herblore_recipes.insert(
        "test:hb_t2".into(),
        HerbloreRecipe {
            id: "test:hb_t2".into(),
            display_name: "HB T2".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            potion_group: Some("test:pg1".into()),
            potency: Some("II".into()),
            potion_class: None,
            base_experience: 80.0,
            base_preparing_interval: 250.0,
            base_heating_interval: 250.0,
            base_stirring_interval: 250.0,
            base_bottling_interval: 250.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:herb".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![chance_item("test:pot2", 1, 1.0)],
            requirements: vec![
                Requirement {
                    is_or: false,
                    kind: RequirementKind::ItemStatistic {
                        statistic_id: "MelvorBase:HerbloreItemGained".into(),
                        item_id: "test:pot1".into(),
                        value: 2.0,
                    },
                },
                req_level("MelvorBase:Herblore", 12), // triggers herblore.rs:167-171 train_gates!
            ],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_tasks.insert("test:hb_task".into(), MasteryGuildTask {
        id: "test:hb_task".into(), skill_id: Some("MelvorBase:Herblore".into()), category: "easy".into(),
        custom_description: None,
        goal: Some(json!({"Type": "MelvorBase:HerbloreBrewPotionGroup", "Data": {"PotionGroup": "test:pg1", "Potency": "II", "MaxProgress": 2}})),
        condition_goal: None, has_trigger_goal: false, linked_task: None,
    });
    c.mastery_guild_tasks.insert(
        "test:hb_other".into(),
        MasteryGuildTask {
            id: "test:hb_other".into(),
            skill_id: Some("MelvorBase:Herblore".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    // Ranching mastery with locked Level & RanchingPetAnimal tasks + locked enclosure (planner/search/pens.rs:239-298, planner/mastery/passive.rs)
    add_rank(&mut c, "MelvorBase:Ranching", "rn_r1", 0.50);
    c.ranching_lands.insert(
        "test:land1".into(),
        RanchingLand {
            id: "test:land1".into(),
            display_name: "Land1".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_enclosures.insert(
        "test:enc1".into(),
        RanchingEnclosure {
            id: "test:enc1".into(),
            display_name: "Enc1".into(),
            icon: String::new(),
            category: None,
            animals: vec!["test:goat".into()],
            animal_limit: 4,
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 10,
                }],
            },
            upgrades_to: None,
            requirements: vec![req_level("MelvorBase:Woodcutting", 11)],
            display_requirements: vec![],
        },
    );
    c.ranching_animals.insert(
        "test:goat".into(),
        RanchingAnimal {
            id: "test:goat".into(),
            display_name: "Goat".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 40.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 60_000.0,
            lifespan_interval: 3_600_000.0,
            product_interval: 300_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "test:wool".into(),
                quantity: 2,
            }],
            eats: vec![],
            treats: vec![RanchingTreat {
                item_id: "test:treat".into(),
                quantity: 1,
                satisfaction: 20.0,
            }],
            requires_pets: true,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_tasks.insert(
        "test:rn_pet".into(),
        MasteryGuildTask {
            id: "test:rn_pet".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            category: "easy".into(),
            custom_description: None,
            goal: Some(json!({"Type": "MelvorBase:RanchingPetAnimal", "Data": {"MaxProgress": 1}})),
            condition_goal: None,
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert("test:rn_lv".into(), MasteryGuildTask {
        id: "test:rn_lv".into(), skill_id: Some("MelvorBase:Ranching".into()), category: "easy".into(),
        custom_description: None,
        goal: None,
        condition_goal: Some(json!({"Type": "MelvorBase:Level", "Data": {"Component": "MelvorBase:Ranching", "Level": 11}})),
        has_trigger_goal: false, linked_task: None,
    });
    c.mastery_guild_tasks.insert("test:rn_same".into(), MasteryGuildTask {
        id: "test:rn_same".into(), skill_id: Some("MelvorBase:Ranching".into()), category: "easy".into(),
        custom_description: None,
        goal: None,
        condition_goal: Some(json!({"Type": "MelvorBase:RanchingSameAnimalCount", "Data": {"Animal": "test:goat", "MinimumCount": 1, "SameEnclosure": false}})),
        has_trigger_goal: false, linked_task: None,
    });

    // Empty-tasks mastery skill
    add_rank(&mut c, "MelvorBase:Mining", "mn_r1", 0.50);
    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut prof = PlayerProfile::default();
    set_all_levels(&c, &mut prof, 10);
    prof.owned_pool.set_currency(GP, 50_000);
    prof.owned_pool.set_bank_quantity("test:herb", 500);
    prof.owned_pool.set_bank_quantity("test:treat", 50);
    prof.owned_pool.set_consumable_quantity("test:treat", 50);
    prof.owned_pool.set_bank_quantity("test:wc_pot", 50);
    prof.owned_pool.set_consumable_quantity("test:wc_pot", 50);
    // Equip extra consumable on Woodcutting so payback.rs:118-124 strips it
    let mut wlo = SkillLoadout::default();
    wlo.extra_consumables.insert(
        "test:ps_a".into(),
        ConsumableSlotConfig::new("test:wc_pot", DepletionMode::Deplete),
    );
    prof.skill_loadouts
        .insert("MelvorBase:Woodcutting".into(), wlo);
    prof.afk_schedule = AfkSchedule::Repeating(vec![4.0, 8.0]);

    let runner = SimRunner::new(Arc::new(c), prof.clone());
    let tok = SimJobToken::new();

    // 1. Goal::Next {} (payback.rs:118-124, 395-396, 475-484, 516, 655, 671-672; account.rs:14, 73-78, 280-281, 308-396; next.rs:423)
    let next_rep = plan_route(
        &runner,
        &PlannerRequest {
            profile: prof.clone(),
            goal: Goal::Next {},
            max_upgrades: 2,
            setup_hours: 4.0,
            excluded_skills: BTreeSet::from(["MelvorBase:Combat".into()]),
            deep: false,
        },
        &tok,
    )
    .expect("Goal::Next succeeds");
    assert!(next_rep.next.is_some());

    // 2. Goal::Mastery for Herblore (herblore.rs:41-173)
    let hb_rep = plan_route(
        &runner,
        &PlannerRequest {
            profile: prof.clone(),
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Herblore".into(),
                rank_id: Some("hb_r1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 2,
            setup_hours: 4.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &tok,
    )
    .expect("Herblore mastery route succeeds");
    assert!(hb_rep.fastest.is_some());

    // 3. Goal::Mastery for Ranching (pens.rs:239-298, passive.rs:486)
    let rn_rep = plan_route(
        &runner,
        &PlannerRequest {
            profile: prof.clone(),
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Ranching".into(),
                rank_id: Some("rn_r1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 2,
            setup_hours: 4.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &tok,
    )
    .expect("Ranching mastery route succeeds");
    assert!(rn_rep.fastest.is_some() || !rn_rep.rejected.is_empty());

    // 4. Goal::Mastery already unlocked (planner/mastery.rs:575) & no tasks (planner/mastery.rs:259)
    let mut done_prof = prof.clone();
    done_prof
        .mastery_guild_ranks
        .entry("MelvorBase:Woodcutting".into())
        .or_default()
        .insert("wc_r1".into());
    let done_rep = plan_route(
        &runner,
        &PlannerRequest {
            profile: done_prof,
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Woodcutting".into(),
                rank_id: Some("wc_r1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &tok,
    )
    .expect("already unlocked mastery rank succeeds");
    assert!(done_rep.fastest.is_some());

    let no_tasks_rep = plan_route(
        &runner,
        &PlannerRequest {
            profile: prof,
            goal: Goal::Mastery {
                skill_id: "MelvorBase:Mining".into(),
                rank_id: Some("mn_r1".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 1,
            setup_hours: 1.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &tok,
    )
    .expect("no-tasks mastery returns clean report");
    assert!(no_tasks_rep.fastest.is_some());
}

// ============================================================================
// GROUP 5: Extra surgical matrices (circular level prereqs, Op::Claim quest
//          rewards, wide payout >32, hunting discoveries unknown species,
//          combat ranking safety guard, runner production/sourcing bundles)
// ============================================================================

#[test]
fn planner_circular_prereq_quest_claim_and_mastery_wide_payout_discoveries() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    for (id, name) in [
        ("MelvorBase:Woodcutting", "Woodcutting"),
        ("MelvorBase:Mining", "Mining"),
        ("MelvorBase:Crafting", "Crafting"),
        ("MelvorBase:Hunting", "Hunting"),
    ] {
        add_skill(&mut c, id, name);
    }
    c.mastery_guild_categories.insert("easy".into(), easy_cat());
    add_rank(&mut c, "MelvorBase:Mining", "m_r1", 0.50);
    add_rank(&mut c, "MelvorBase:Hunting", "h_r1", 0.50);

    c.items
        .insert("test:log".into(), plain_item("test:log", 10));
    c.items
        .insert("test:ore".into(), plain_item("test:ore", 10));
    c.items
        .insert("test:plank".into(), plain_item("test:plank", 25));
    c.items
        .insert("test:hide".into(), plain_item("test:hide", 20));
    c.items
        .insert("test:rare_item".into(), plain_item("test:rare_item", 100));
    c.items
        .insert("test:wide_drop".into(), plain_item("test:wide_drop", 5));

    // Circular level prerequisites: WC tree requires Mining 15, Mining rock requires WC 15
    // -> hits planner/search.rs:623-626 ("Circular level prerequisite")
    let mut wc_circ = simple_wc_recipe("test:wc_circ", "test:log", 20.0, 1000.0);
    wc_circ
        .requirements
        .push(req_level("MelvorBase:Mining", 15));
    c.woodcutting_recipes.insert(wc_circ.id.clone(), wc_circ);

    c.mining_recipes.insert(
        "test:mine_circ".into(),
        MiningRecipe {
            id: "test:mine_circ".into(),
            display_name: "Circ Rock".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 1000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "test:ore".into(),
                quantity: 40,
            }, // len > 32 for payout.rs:74!
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: vec![req_level("MelvorBase:Woodcutting", 15)],
            display_requirements: vec![],
        },
    );
    // Wide payout (>32) mastery task (mastery/payout.rs:74) using doubling so outcomes span 0..=80
    let mut sp_dbl = shop_unlock("test:sp_dbl", 0);
    sp_dbl.provides.bonuses = Some(ModifierBundle {
        global: vec![],
        component: vec![comp_mod(
            "MelvorBase:SkillAction",
            "FlatDoublingChance",
            0.5,
        )],
        combat_effect: vec![],
    });
    c.shop_purchases.insert(sp_dbl.id.clone(), sp_dbl);
    c.mastery_guild_tasks.insert("test:m_wide".into(), MasteryGuildTask {
        id: "test:m_wide".into(),
        skill_id: Some("MelvorBase:Mining".into()),
        category: "easy".into(),
        custom_description: None,
        goal: None,
        condition_goal: Some(json!({
            "Type": "MelvorBase:ItemStatistic",
            "Data": {"Item": "test:ore", "Statistic": "MelvorBase:MiningItemGained", "Value": 2_000_000.0}
        })),
        has_trigger_goal: false,
        linked_task: None,
    });

    // Claimable quest unlocking a shop purchase that unlocks a fast Crafting recipe -> hits planner/mod.rs:821-843 & planner/purchases.rs:415
    c.quests.insert(
        "test:q_claim".into(),
        Quest {
            id: "test:q_claim".into(),
            display_name: "Claimable Quest".into(),
            description: None,
            category: None,
            step_count: 1,
            ignore_completion: false,
            steps: vec![QuestStep {
                id: "s0".into(),
                description: None,
                completed_description: None,
                tasks: vec![],
            }],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            rewards: QuestRewards {
                items: vec![ItemQty {
                    item_id: "test:log".into(),
                    quantity: 50,
                }],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 500,
                }],
                custom_rewards: None,
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut sp_quest_gate = shop_unlock("test:sp_qgate", 10);
    sp_quest_gate.requirements.push(Requirement {
        is_or: false,
        kind: RequirementKind::QuestComplete {
            quest_id: "test:q_claim".into(),
        },
    });
    c.shop_purchases
        .insert(sp_quest_gate.id.clone(), sp_quest_gate);
    let mut art_qgate = simple_artisan_recipe(
        "test:art_qgate",
        "MelvorBase:Crafting",
        "test:log",
        "test:plank",
        40.0,
        500.0,
    );
    art_qgate.requirements.push(req_shop("test:sp_qgate"));
    c.artisan_recipes.insert(art_qgate.id.clone(), art_qgate);

    // Hunting animal referencing an unknown species + valid rare species (mastery/training/discoveries.rs:81)
    c.hunting_animal_species.insert(
        "test:sp_good".into(),
        HuntingAnimalSpecies {
            id: "test:sp_good".into(),
            display_name: "Good Rare".into(),
            icon: String::new(),
            extra_products: vec![chance_item("test:rare_item", 1, 0.5)],
            requirements: vec![],
        },
    );
    c.hunting_animals.insert(
        "test:fox".into(),
        HuntingAnimal {
            id: "test:fox".into(),
            display_name: "Fox".into(),
            icon: String::new(),
            location: "loc".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: None,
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
            products: vec![chance_item("test:hide", 1, 1.0)],
            surveying_products: vec![],
            rare_species: vec![
                WeightedSpeciesRef {
                    species_id: "test:sp_missing".into(),
                    weight: 1.0,
                },
                WeightedSpeciesRef {
                    species_id: "test:sp_good".into(),
                    weight: 1.0,
                },
            ],
            base_rare_species_chance: 0.25,
            enable_trapless: false,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.mastery_guild_tasks.insert(
        "test:h_disc_sp".into(),
        MasteryGuildTask {
            id: "test:h_disc_sp".into(),
            skill_id: Some("MelvorBase:Hunting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(
                json!({"Type": "MelvorBase:HuntingUniqueRareSpeciesFound", "Data": {"Count": 1}}),
            ),
            has_trigger_goal: false,
            linked_task: None,
        },
    );
    c.mastery_guild_tasks.insert(
        "test:h_disc_item".into(),
        MasteryGuildTask {
            id: "test:h_disc_item".into(),
            skill_id: Some("MelvorBase:Hunting".into()),
            category: "easy".into(),
            custom_description: None,
            goal: None,
            condition_goal: Some(
                json!({"Type": "MelvorBase:HuntingUniqueRareItemsFound", "Data": {"Count": 1}}),
            ),
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    c.acquisition_index = AcquisitionIndex::build(&c);

    let mut prof = PlayerProfile::default();
    set_all_levels(&c, &mut prof, 10);
    prof.claimable_quests.insert("test:q_claim".into());
    prof.owned_pool.set_currency(GP, 1000);
    prof.owned_pool.set_bank_quantity("test:log", 10);

    let runner = SimRunner::new(Arc::new(c), prof.clone());
    let tok = SimJobToken::new();

    // 1. Circular level prerequisite for Woodcutting <-> Mining (search.rs:623-626)
    let circ_rep = plan_route(
        &runner,
        &PlannerRequest {
            profile: prof.clone(),
            goal: Goal::Item {
                item_id: "test:log".into(),
                quantity: 500,
                final_bank: false,
            },
            max_upgrades: 2,
            setup_hours: 2.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &tok,
    )
    .expect("circular prereq returns clean rejected report");
    assert!(circ_rep.fastest.is_none());
    assert!(!circ_rep.rejected.is_empty());

    // 2. Op::Claim quest reward unlocking shop purchase for Crafting (planner/mod.rs:821-843, purchases.rs:415)
    let claim_rep = plan_route(
        &runner,
        &PlannerRequest {
            profile: prof.clone(),
            goal: Goal::Item {
                item_id: "test:plank".into(),
                quantity: 5,
                final_bank: true,
            },
            max_upgrades: 2,
            setup_hours: 2.0,
            excluded_skills: BTreeSet::new(),
            deep: false,
        },
        &tok,
    )
    .expect("quest claim route succeeds");
    assert!(claim_rep.fastest.is_some());

    // 3. Wide payout (>32) on Mining (mastery/payout.rs:74) with level 20 unlocked
    let mut hi_prof = prof.clone();
    set_all_levels(runner.catalog(), &mut hi_prof, 20);
    hi_prof.shop_purchases.insert("test:sp_dbl".into(), 1);
    let m_rep = plan_mastery_rush(
        runner.catalog(),
        &MasteryRushRequest {
            profile: hi_prof.clone(),
            skill_id: "MelvorBase:Mining".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &tok,
    )
    .expect("wide payout mining mastery succeeds");
    assert!(
        m_rep
            .all_tasks
            .iter()
            .any(|t| t.task_id == "test:m_wide" && t.status == MasteryTaskStatus::Ready)
    );

    // 4. Hunting discoveries with unknown species ID (mastery/training/discoveries.rs:81)
    let h_rep = plan_mastery_rush(
        runner.catalog(),
        &MasteryRushRequest {
            profile: hi_prof,
            skill_id: "MelvorBase:Hunting".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &tok,
    )
    .expect("hunting discoveries mastery succeeds");
    assert_eq!(h_rep.all_tasks.len(), 2);
}

#[test]
fn runner_sourcing_production_bundles_and_combat_ranking_safety_guard() {
    let mut c = GameCatalog::default();
    add_combat_foundation(&mut c);
    add_skill(&mut c, "MelvorBase:Woodcutting", "Woodcutting");
    add_skill(&mut c, "MelvorBase:Crafting", "Crafting");

    c.items
        .insert("test:log".into(), plain_item("test:log", 10));
    c.items
        .insert("test:plank".into(), plain_item("test:plank", 40));
    c.items
        .insert("test:box".into(), plain_item("test:box", 100));
    c.items
        .insert("test:food".into(), food_item("test:food", 10, 40));

    // Multi-source item graph for runner/production.rs & runner/sourcing/bundles.rs
    c.woodcutting_recipes.insert(
        "test:wc1".into(),
        simple_wc_recipe("test:wc1", "test:log", 15.0, 1000.0),
    );
    c.woodcutting_recipes.insert(
        "test:wc2".into(),
        simple_wc_recipe("test:wc2", "test:log", 10.0, 2500.0),
    );
    c.artisan_recipes.insert(
        "test:mk_plank".into(),
        simple_artisan_recipe(
            "test:mk_plank",
            "MelvorBase:Crafting",
            "test:log",
            "test:plank",
            20.0,
            1000.0,
        ),
    );
    let mut mk_box = simple_artisan_recipe(
        "test:mk_box",
        "MelvorBase:Crafting",
        "test:plank",
        "test:box",
        30.0,
        1000.0,
    );
    mk_box.ingredients.items.push(ItemQty {
        item_id: "test:log".into(),
        quantity: 2,
    });
    c.artisan_recipes.insert(mk_box.id.clone(), mk_box);
    let mut sp_log = shop_unlock("test:sp_log", 5);
    sp_log.default_buy_limit = 0;
    sp_log.provides.items.push(ItemQty {
        item_id: "test:log".into(),
        quantity: 1,
    });
    c.shop_purchases.insert(sp_log.id.clone(), sp_log);

    // Combat ranking with safe shield base vs stronger owned 2H weapon
    c.items.insert(
        "test:sword_1h".into(),
        combat_weapon(
            "test:sword_1h",
            20,
            "MelvorBase:Melee",
            false,
            "MelvorBase:MeleeStrengthBonus",
            20.0,
            0.0,
            None,
            None,
        ),
    );
    let mut shield = equip_item("test:shield", 20, "MelvorBase:Offhand", None, None, None);
    shield
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:Protection".into(), 1000.0);
    shield
        .capabilities
        .equipment
        .as_mut()
        .unwrap()
        .stats
        .stats
        .insert("MelvorBase:DamageReduction".into(), 50.0);
    c.items.insert(shield.id.clone(), shield);
    c.items.insert(
        "test:gs_2h".into(),
        combat_weapon(
            "test:gs_2h",
            50,
            "MelvorBase:Melee",
            true,
            "MelvorBase:MeleeStrengthBonus",
            120.0,
            0.0,
            None,
            None,
        ),
    );

    let e_spiky = enemy("test:e_spiky", 40, 45, 50, 90.0, 1500.0);
    c.enemies.insert(e_spiky.id.clone(), e_spiky);
    c.combat_areas.insert(
        "test:area_s".into(),
        combat_area("test:area_s", vec!["test:e_spiky"], 0),
    );

    let mut prof = PlayerProfile::default();
    set_all_levels(&c, &mut prof, 30);
    add_autoeat_shop(&mut c, &mut prof, 0.40);
    c.acquisition_index = AcquisitionIndex::build(&c);

    prof.owned_pool.set_currency(GP, 200);
    prof.owned_pool.set_bank_quantity("test:log", 3);
    prof.owned_pool.set_bank_quantity("test:plank", 2);
    prof.owned_pool.set_bank_quantity("test:sword_1h", 1);
    prof.owned_pool.set_bank_quantity("test:shield", 1);
    prof.owned_pool.set_bank_quantity("test:gs_2h", 1);
    prof.owned_pool.set_bank_quantity("test:food", 50);
    prof.owned_pool.set_consumable_quantity("test:food", 50);
    let mut clo = SkillLoadout::default();
    clo.equipment
        .insert("MelvorBase:Weapon".into(), "test:sword_1h".into());
    clo.equipment
        .insert("MelvorBase:Offhand".into(), "test:shield".into());
    clo.food = Some(ConsumableSlotConfig::new(
        "test:food",
        DepletionMode::Deplete,
    ));
    prof.skill_loadouts.insert("MelvorBase:Combat".into(), clo);

    let runner = SimRunner::new(Arc::new(c), prof.clone());
    let tok = SimJobToken::new();

    // Multi-source bundled sourcing in TargetQuantity and MaxFromStock
    for mode in [CalcMode::TargetQuantity(10), CalcMode::MaxFromStock] {
        let mut req = ChainRequest::new(
            prof.clone(),
            ChainTarget::Item {
                item_id: "test:box".into(),
            },
        );
        req.mode = mode;
        req.stage1_trials = 2;
        req.stage2_trials = 4;
        let rep = runner
            .run_chain_two_stage(&req, &tok, |_| {})
            .expect("box chain succeeds");
        assert!(rep.wall_clock_hours >= 0.0);
    }

    // Combat ranking with optimize_owned_gear = true
    let mut opts = RankingSimOptions::default();
    opts.optimize_owned_gear = true;
    opts.use_bank_stock = true;
    let rows = runner
        .rank_skill_methods_with_config(
            &prof,
            Some("MelvorBase:Combat"),
            ObjectiveMetric::EffectiveTargetXpPerHr,
            opts,
            &tok,
            |_| {},
        )
        .expect("combat ranking succeeds");
    assert_eq!(rows.len(), 1);
}
