//! Regression tests for Wave 2D audit fixes (`AUD-GUIDE-01..14`, `NEW-GUIDE-01..02`,
//! and `AUD-ROUTE-01..06`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{AfkSchedule, FarmingPlotAssignment, PlayerProfile};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, ChanceItemQty, ComponentModifier, CostBundle, Currency, CurrencyQty,
    FarmingCategory, FarmingPlot, FarmingRecipe, GameCatalog, GrainMill, HuntingAnimalSpecies,
    Item, ItemCapabilities, ItemQty, ItemUpgrade, MiningRecipe, ModifierBundle, OpenableCapability,
    RanchingEnclosure, RanchingLand, Skill, StatKey,
};
use mi2_sim::planner::guide::lp::{LpOverlay, solve_macro_lp};
use mi2_sim::planner::guide::matrix::{
    ActivityColumn, ActivityKind, ActivityMatrix, EpochSpec, PassiveLane, PassiveSlotBucket,
    count_passive_bucket_slots, normalize_targets,
};
use mi2_sim::planner::ledger::{Ledger, TimedStep};
use mi2_sim::planner::upgrades::simulate_study_to_knowledge_with_token;
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::runner::{SimError, SimJobToken, SimRunner};
use mi2_sim::skills::StopReason;
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;

const GOLD: &str = "MelvorBase:GoldPieces";
const MINING: &str = "MelvorBase:Mining";
const SMITHING: &str = "MelvorBase:Smithing";
const ATTACK: &str = "MelvorBase:Attack";
const FARMING: &str = "MelvorBase:Farming";
const RANCHING: &str = "MelvorBase:Ranching";

fn basic_item(id: &str, name: &str, sell_gp: i64) -> Item {
    Item {
        id: id.into(),
        display_name: name.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: GOLD.into(),
            quantity: sell_gp,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: vec![],
        ignore_completion: false,
    }
}

fn basic_skill(id: &str, name: &str, is_combat: bool) -> Skill {
    Skill {
        id: id.into(),
        display_name: name.into(),
        icon: String::new(),
        category: None,
        is_combat,
        requirements: vec![],
    }
}

fn mining_smithing_catalog() -> GameCatalog {
    let mut c = GameCatalog::default();
    c.currencies.insert(
        GOLD.into(),
        Currency {
            id: GOLD.into(),
            display_name: "Gold Pieces".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    c.skills
        .insert(MINING.into(), basic_skill(MINING, "Mining", false));
    c.skills
        .insert(SMITHING.into(), basic_skill(SMITHING, "Smithing", false));
    c.skills
        .insert(ATTACK.into(), basic_skill(ATTACK, "Attack", true));

    c.items.insert(
        "MelvorBase:Coal".into(),
        basic_item("MelvorBase:Coal", "Coal", 10),
    );
    c.items.insert(
        "MelvorBase:SteelBar".into(),
        basic_item("MelvorBase:SteelBar", "Steel Bar", 50),
    );
    c.items.insert(
        "MelvorBase:StartingRelic".into(),
        basic_item("MelvorBase:StartingRelic", "Starting Relic", 10_000),
    );

    // Locked openable and locked item upgrade (NEW-GUIDE-01)
    let mut locked_chest = basic_item("MelvorBase:LockedChest", "Locked Chest", 1);
    locked_chest.capabilities.openable = Some(OpenableCapability {
        always_drops: vec![ItemQty {
            item_id: "MelvorBase:Coal".into(),
            quantity: 500,
        }],
        drop_table: vec![],
        requirements: vec![Requirement {
            is_or: false,
            kind: RequirementKind::QuestComplete {
                quest_id: "MelvorBase:ImpossibleQuest".into(),
            },
        }],
    });
    c.items.insert(locked_chest.id.clone(), locked_chest);

    c.item_upgrades.insert(
        "MelvorBase:LockedBarUpgrade".into(),
        ItemUpgrade {
            id: "MelvorBase:LockedBarUpgrade".into(),
            upgraded_item: "MelvorBase:SteelBar".into(),
            costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Coal".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            quantity_per_upgrade: 100,
            root_items: vec!["MelvorBase:Coal".into()],
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::QuestComplete {
                    quest_id: "MelvorBase:ImpossibleQuest".into(),
                },
            }],
            display_requirements: vec![],
        },
    );

    c.mining_recipes.insert(
        "MelvorBase:Coal".into(),
        MiningRecipe {
            id: "MelvorBase:Coal".into(),
            display_name: "Coal".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 45.0,
            base_interval: 2000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "MelvorBase:Coal".into(),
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

    c.artisan_recipes.insert(
        "MelvorBase:SteelBar".into(),
        ArtisanRecipe {
            id: "MelvorBase:SteelBar".into(),
            skill_id: SMITHING.into(),
            display_name: "Steel Bar".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 65.0,
            base_interval: 2000.0,
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Coal".into(),
                    quantity: 1,
                }],
                currencies: vec![],
            },
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:SteelBar".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: true,
            }],
            steps: 1,
            goal_categories: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    c.acquisition_index = AcquisitionIndex::build(&c);
    c
}

#[test]
fn aud_guide_05_normalize_targets_skips_excluded_skills_and_aliases() {
    let catalog = mining_smithing_catalog();
    let profile = PlayerProfile::default();

    // Direct exclusion + short name + "Combat" alias
    let excluded = BTreeSet::from(["Mining".to_string(), "Combat".to_string()]);
    let empty_req = BTreeMap::new();
    let normalized = normalize_targets(&catalog, &profile, &empty_req, &excluded);
    assert!(
        !normalized.contains_key(MINING),
        "Excluded Mining (via short name) must not be targeted"
    );
    assert!(
        !normalized.contains_key(ATTACK),
        "Excluded Attack (via Combat alias) must not be targeted"
    );
    assert!(
        normalized.contains_key(SMITHING),
        "Non-excluded Smithing should still be targeted"
    );

    // Explicit target map must also skip excluded skills
    let explicit = BTreeMap::from([(MINING.to_string(), 10), (SMITHING.to_string(), 10)]);
    let normalized_explicit = normalize_targets(&catalog, &profile, &explicit, &excluded);
    assert!(!normalized_explicit.contains_key(MINING));
    assert_eq!(normalized_explicit.get(SMITHING), Some(&10));
}

#[test]
fn aud_guide_06_lp_rejects_missing_skill_epochs_and_appends_final_threshold() {
    let mut matrix = ActivityMatrix {
        active_schedule_efficiency: 1.0,
        use_bank_stock: true,
        ..Default::default()
    };
    matrix.target_levels.insert(MINING.into(), 10);
    matrix.starting_xp.insert(MINING.into(), 0.0);
    // Intentionally omit `MINING` from `matrix.skill_epochs`.
    matrix.columns.push(ActivityColumn {
        id: "mine_coal".into(),
        label: "Mine Coal".into(),
        primary_skill_id: Some(MINING.into()),
        epoch_idx: 0,
        kind: ActivityKind::Active,
        xp_per_unit: BTreeMap::from([(MINING.into(), 5_000.0)]),
        ..Default::default()
    });

    // Strict mode (allow_slack_fallback = false) must error instead of silently skipping!
    assert!(
        solve_macro_lp(&matrix, &LpOverlay::default(), false).is_err(),
        "Missing skill_epochs for targeted skill must fail strict LP"
    );
    // Slack fallback must record a deficit rather than returning 0h feasible!
    let with_slack = solve_macro_lp(&matrix, &LpOverlay::default(), true).expect("slack fallback");
    assert!(
        with_slack.had_deficit,
        "Missing skill_epochs must trigger deficit slack"
    );

    // Now provide epoch 0 covering Lv 1..10, and raise target via overlay to Lv 20 (> epoch end).
    let xp_10 = mi2_sim::skills::standard_xp_for_level(10);
    let xp_20 = mi2_sim::skills::standard_xp_for_level(20);
    matrix.skill_epochs.insert(
        MINING.into(),
        vec![EpochSpec {
            skill_id: MINING.into(),
            idx: 0,
            start_level: 1,
            end_level: 10,
            start_xp: 0.0,
            end_xp: xp_10,
            delta_xp: xp_10,
        }],
    );
    let mut overlay = LpOverlay::default();
    overlay.extra_skill_targets.insert(MINING.into(), 20);
    let sol = solve_macro_lp(&matrix, &overlay, false).expect("LP extends beyond last epoch");
    let got_xp = sol.total_xp_by_skill.get(MINING).copied().unwrap_or(0.0);
    assert!(
        got_xp + 1e-3 >= xp_20,
        "LP must enforce full target_xp ({xp_20}) even when overlay exceeds last epoch end_level; got {got_xp}"
    );
}

#[test]
fn aud_guide_07_lp_per_epoch_suffix_dual_shadow_prices() {
    let mut matrix = ActivityMatrix {
        active_schedule_efficiency: 1.0,
        use_bank_stock: true,
        ..Default::default()
    };
    let xp_20 = mi2_sim::skills::standard_xp_for_level(20);
    let xp_40 = mi2_sim::skills::standard_xp_for_level(40);
    matrix.target_levels.insert(MINING.into(), 40);
    matrix.starting_xp.insert(MINING.into(), 0.0);
    matrix.skill_epochs.insert(
        MINING.into(),
        vec![
            EpochSpec {
                skill_id: MINING.into(),
                idx: 0,
                start_level: 1,
                end_level: 20,
                start_xp: 0.0,
                end_xp: xp_20,
                delta_xp: xp_20,
            },
            EpochSpec {
                skill_id: MINING.into(),
                idx: 1,
                start_level: 20,
                end_level: 40,
                start_xp: xp_20,
                end_xp: xp_40,
                delta_xp: xp_40 - xp_20,
            },
        ],
    );
    // Epoch 0: 5,000 XP/hr (0.0002 h/XP)
    matrix.columns.push(ActivityColumn {
        id: "mine_e0".into(),
        label: "Mine E0".into(),
        primary_skill_id: Some(MINING.into()),
        epoch_idx: 0,
        kind: ActivityKind::Active,
        xp_per_unit: BTreeMap::from([(MINING.into(), 5_000.0)]),
        ..Default::default()
    });
    // Epoch 1: 50,000 XP/hr (0.00002 h/XP)
    matrix.columns.push(ActivityColumn {
        id: "mine_e1".into(),
        label: "Mine E1".into(),
        primary_skill_id: Some(MINING.into()),
        epoch_idx: 1,
        kind: ActivityKind::Active,
        xp_per_unit: BTreeMap::from([(MINING.into(), 50_000.0)]),
        ..Default::default()
    });

    let sol = solve_macro_lp(&matrix, &LpOverlay::default(), false).expect("2-epoch LP solves");
    let suffix = sol
        .skill_epoch_xp_shadow_hours
        .get(MINING)
        .expect("per-epoch suffix duals present");
    assert_eq!(suffix.len(), 2);
    // Epoch-0 XP saves at 1/5_000 h/XP; Epoch-1 XP saves at 1/50_000 h/XP.
    assert!(
        (suffix[0] - 1.0 / 5_000.0).abs() < 1e-6,
        "Expected suffix[0] ≈ 2e-4, got {}",
        suffix[0]
    );
    assert!(
        (suffix[1] - 1.0 / 50_000.0).abs() < 1e-6,
        "Expected suffix[1] ≈ 2e-5, got {}",
        suffix[1]
    );
    assert!(
        (sol.xp_shadow_for_column(MINING, Some(MINING), 1) - suffix[1]).abs() < 1e-12,
        "Primary-skill epoch-1 column must use suffix[1]"
    );
    assert!(
        (sol.xp_shadow_for_column(MINING, Some(SMITHING), 1) - suffix[0]).abs() < 1e-12,
        "Incidental cross-skill XP must use suffix[0]"
    );
    assert!(
        (sol.xp_shadow_for_target_extension(MINING).unwrap() - suffix[1]).abs() < 1e-12,
        "Extending target level must use final suffix dual"
    );
}

#[test]
fn aud_guide_08_passive_bucket_slots_and_lp_capacity_partition() {
    let mut c = GameCatalog::default();
    c.skills
        .insert(FARMING.into(), basic_skill(FARMING, "Farming", false));
    c.skills
        .insert(RANCHING.into(), basic_skill(RANCHING, "Ranching", false));

    for (cat_id, name) in [
        ("MelvorBase:Allotment", "Allotment"),
        ("MelvorBase:Herb", "Herb"),
    ] {
        c.farming_categories.insert(
            cat_id.into(),
            FarmingCategory {
                id: cat_id.into(),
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
            },
        );
    }
    c.farming_plots.insert(
        "MelvorBase:AllotmentPlot1".into(),
        FarmingPlot {
            id: "MelvorBase:AllotmentPlot1".into(),
            display_name: "Allotment Plot 1".into(),
            category: "MelvorBase:Allotment".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_plots.insert(
        "MelvorBase:AllotmentBuffPlot".into(),
        FarmingPlot {
            id: "MelvorBase:AllotmentBuffPlot".into(),
            display_name: "Allotment Buff Plot".into(),
            category: "MelvorBase:Allotment".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.farming_plots.insert(
        "MelvorBase:HerbPlot1".into(),
        FarmingPlot {
            id: "MelvorBase:HerbPlot1".into(),
            display_name: "Herb Plot 1".into(),
            category: "MelvorBase:Herb".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Global-buff crop planted on AllotmentBuffPlot
    c.farming_recipes.insert(
        "MelvorBase:BuffFlower".into(),
        FarmingRecipe {
            id: "MelvorBase:BuffFlower".into(),
            display_name: "Buff Flower".into(),
            icon: String::new(),
            category: "MelvorBase:Allotment".into(),
            base_experience: 10.0,
            base_interval: 60_000.0,
            product: ItemQty {
                item_id: "MelvorBase:Coal".into(),
                quantity: 1,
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
            bonuses_when_grown: Some(ModifierBundle {
                component: vec![ComponentModifier {
                    stat: StatKey {
                        stats_type: "MelvorBase:SkillAction".into(),
                        name: "Experience".into(),
                    },
                    value: 0.05,
                    local_context: None,
                    from_context: None,
                    condition: None,
                    scaling: None,
                }],
                ..Default::default()
            }),
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Locked Grain Mill -> must count as 0 slots!
    c.grain_mills.insert(
        "MelvorBase:Mill1".into(),
        GrainMill {
            id: "MelvorBase:Mill1".into(),
            display_name: "Grain Mill".into(),
            icon: String::new(),
            storage_items: vec![],
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: FARMING.into(),
                    level: 50,
                },
            }],
        },
    );

    // Ranching land + legacy mirror enclosure
    c.ranching_lands.insert(
        "MelvorBase:Land1".into(),
        RanchingLand {
            id: "MelvorBase:Land1".into(),
            display_name: "Land 1".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.ranching_enclosures.insert(
        "MelvorBase:Coop1".into(),
        RanchingEnclosure {
            id: "MelvorBase:Coop1".into(),
            display_name: "Coop I".into(),
            icon: String::new(),
            category: None,
            animals: vec!["MelvorBase:Chicken".into()],
            animal_limit: 5,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    let mut profile = PlayerProfile::default();
    // Unlock plots via legacy mirror (`unlocked_farming_plots`) and place a global buff on AllotmentBuffPlot
    profile
        .unlocked_farming_plots
        .insert("MelvorBase:AllotmentPlot1".into());
    profile
        .unlocked_farming_plots
        .insert("MelvorBase:AllotmentBuffPlot".into());
    profile.farming.plot_assignments.insert(
        "MelvorBase:AllotmentBuffPlot".into(),
        FarmingPlotAssignment {
            recipe_id: Some("MelvorBase:BuffFlower".into()),
            providing_bonuses: true,
            ..Default::default()
        },
    );
    profile.farming.displace_global_buffs = false;
    // Unlock ranching via legacy mirrors
    profile
        .unlocked_ranching_lands
        .insert("MelvorBase:Land1".into());
    profile
        .unlocked_ranching_enclosures
        .insert("MelvorBase:Land1".into(), "MelvorBase:Coop1".into());

    let buckets = count_passive_bucket_slots(&c, &profile);
    assert_eq!(
        buckets
            .get(&PassiveSlotBucket::FarmingCategory(
                "MelvorBase:Allotment".into()
            ))
            .copied(),
        Some(1.0),
        "Allotment must count 1 unlocked plot (honoring legacy mirror) while excluding protected global-buff plot"
    );
    assert_eq!(
        buckets
            .get(&PassiveSlotBucket::FarmingCategory(
                "MelvorBase:Herb".into()
            ))
            .copied()
            .unwrap_or(0.0),
        0.0,
        "Locked Herb category must have 0 slots"
    );
    assert_eq!(
        buckets
            .get(&PassiveSlotBucket::RanchingFamily(
                "MelvorBase:Coop1".into()
            ))
            .copied(),
        Some(1.0),
        "Ranching Coop family must count 1 via legacy mirrors"
    );
    assert_eq!(
        buckets.get(&PassiveSlotBucket::GrainMill).copied(),
        Some(0.0),
        "Locked Grain Mill must have 0 slots"
    );

    // Enabling displace_global_buffs unlocks the buff plot too
    profile.farming.displace_global_buffs = true;
    let buckets_disp = count_passive_bucket_slots(&c, &profile);
    assert_eq!(
        buckets_disp
            .get(&PassiveSlotBucket::FarmingCategory(
                "MelvorBase:Allotment".into()
            ))
            .copied(),
        Some(2.0)
    );

    // LP must forbid Herb farming when only Allotment plots exist!
    let mut matrix = ActivityMatrix {
        active_schedule_efficiency: 1.0,
        use_bank_stock: true,
        passive_bucket_slots: buckets,
        ..Default::default()
    };
    let xp_10 = mi2_sim::skills::standard_xp_for_level(10);
    matrix.target_levels.insert(FARMING.into(), 10);
    matrix.starting_xp.insert(FARMING.into(), 0.0);
    matrix.skill_epochs.insert(
        FARMING.into(),
        vec![EpochSpec {
            skill_id: FARMING.into(),
            idx: 0,
            start_level: 1,
            end_level: 10,
            start_xp: 0.0,
            end_xp: xp_10,
            delta_xp: xp_10,
        }],
    );
    matrix.columns.push(ActivityColumn {
        id: "farm_herb".into(),
        label: "Grow Herb".into(),
        primary_skill_id: Some(FARMING.into()),
        epoch_idx: 0,
        kind: ActivityKind::Passive(PassiveLane::Farming),
        passive_bucket: Some(PassiveSlotBucket::FarmingCategory("MelvorBase:Herb".into())),
        xp_per_unit: BTreeMap::from([(FARMING.into(), 5_000.0)]),
        ..Default::default()
    });
    assert!(
        solve_macro_lp(&matrix, &LpOverlay::default(), false).is_err(),
        "LP must NOT allow Herb column to use Allotment plot slots"
    );
}

#[test]
fn aud_guide_09_12_13_and_new_guide_01_validation_bank_protection_and_contiguous_phases() {
    let catalog = Arc::new(mining_smithing_catalog());
    let runner = SimRunner::new(Arc::clone(&catalog), PlayerProfile::default());
    let token = SimJobToken::new();

    // AUD-GUIDE-12: invalid setup_hours must return Err(SimError::InvalidTarget)
    for bad in [-1.0, f64::NAN, f64::INFINITY] {
        let req = PlannerRequest {
            profile: PlayerProfile::default(),
            goal: Goal::Guide {
                targets: BTreeMap::from([(MINING.to_string(), 5)]),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus: true,
                use_bank_stock: true,
            },
            max_upgrades: 2,
            setup_hours: bad,
            excluded_skills: BTreeSet::new(),
            deep: false,
        };
        assert!(
            matches!(
                plan_route(&runner, &req, &token),
                Err(SimError::InvalidTarget(_))
            ),
            "Expected InvalidTarget for setup_hours={bad}"
        );
    }

    // Multi-skill guide with protected starting bank + locked openable/upgrade
    let mut profile = PlayerProfile::default();
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:StartingRelic", 5);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:LockedChest", 10);
    let req = PlannerRequest {
        profile,
        goal: Goal::Guide {
            targets: BTreeMap::from([(MINING.to_string(), 5), (SMITHING.to_string(), 5)]),
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            allow_sell_surplus: true,
            use_bank_stock: true,
        },
        max_upgrades: 2,
        setup_hours: 0.0,
        excluded_skills: BTreeSet::from(["Combat".to_string()]),
        deep: false,
    };

    let report = plan_route(&runner, &req, &token).expect("guide succeeds");
    let guide = report.guide.expect("guide report present");
    let fastest = guide.fastest.expect("fastest strategy present");

    // AUD-GUIDE-13: macro_phases must contiguously partition 0..steps.len()
    let total_steps = fastest.route.steps.len();
    assert!(total_steps > 0, "Guide should produce validated steps");
    let mut cursor = 0usize;
    for ph in &fastest.macro_phases {
        assert_eq!(
            ph.active_step_start, cursor,
            "Gap or overlap in macro_phases at phase {}: expected start {cursor}, got {}",
            ph.id, ph.active_step_start
        );
        assert!(
            ph.active_step_end >= ph.active_step_start && ph.active_step_end <= total_steps,
            "Invalid phase range {}..{} (total {total_steps})",
            ph.active_step_start,
            ph.active_step_end
        );
        cursor = ph.active_step_end;
    }
    assert_eq!(
        cursor, total_steps,
        "Trailing orphaned steps outside macro_phases"
    );

    // AUD-GUIDE-09 & NEW-GUIDE-01: starting relic never sold, locked chest never opened
    for ps in &fastest.route.steps {
        assert!(
            !ps.step.inputs.contains_key("MelvorBase:StartingRelic"),
            "Starting bank relic must NEVER be liquidated"
        );
        assert!(
            !ps.step.activity_id.contains("LockedChest")
                && !ps.step.activity_id.contains("LockedBarUpgrade"),
            "Locked openable/upgrade must never execute: {}",
            ps.step.activity_id
        );
    }
}

#[test]
fn aud_route_01_ledger_failed_step_does_not_advance_clock() {
    let catalog = mining_smithing_catalog();
    let profile = PlayerProfile::default();
    let schedule = AfkSchedule::SingleWindow {
        hours: 4.0,
        offline_cap_hours: None,
    };
    let mut ledger = Ledger::new(profile, schedule);
    ledger.elapsed_hours = 1.0;

    // Submit an unfunded step requiring 10 Coal (not in bank). Its interaction would wait
    // until the next check-in window at t = 4.0, then fail shortage — elapsed_hours MUST stay 1.0!
    let step = TimedStep {
        activity_id: "smith_bar".into(),
        skill_id: SMITHING.into(),
        label: "Smelt Steel Bar".into(),
        active_hours: 1.0,
        actions: 10,
        inputs: BTreeMap::from([("MelvorBase:Coal".into(), 10)]),
        outputs: BTreeMap::from([("MelvorBase:SteelBar".into(), 10)]),
        complete: true,
        ..Default::default()
    };
    let ok = ledger
        .apply_timed(&catalog, step)
        .expect("apply_timed returns Ok(false) on shortage");
    assert!(!ok, "Unfunded step must not commit");
    assert!(
        (ledger.elapsed_hours - 1.0).abs() < 1e-9,
        "Failed step must NOT advance ledger.elapsed_hours; got {}",
        ledger.elapsed_hours
    );
    assert!(ledger.steps.is_empty());
}

#[test]
fn aud_route_04_study_to_knowledge_with_token_honors_cancellation() {
    let catalog = GameCatalog::default();
    let profile = PlayerProfile::default();
    let token = SimJobToken::new();
    token.cancel();

    let mut rng = Xoshiro256PlusPlus::seed_from_u64(42);
    let out = simulate_study_to_knowledge_with_token(
        &catalog,
        &profile,
        "MelvorBase:AnyStar",
        100.0,
        10.0,
        &mut rng,
        Some(&token),
    );
    assert_eq!(out.stop_reason, StopReason::Cancelled);
    assert_eq!(out.elapsed_hours, 0.0);
}

#[test]
fn aud_route_06_ledger_credit_outputs_updates_bank_item_found_unconditionally() {
    let mut catalog = mining_smithing_catalog();
    catalog.items.insert(
        "MelvorBase:RarePelt".into(),
        basic_item("MelvorBase:RarePelt", "Rare Pelt", 200),
    );
    catalog.hunting_animal_species.insert(
        "MelvorBase:Wolf".into(),
        HuntingAnimalSpecies {
            id: "MelvorBase:Wolf".into(),
            display_name: "Wolf".into(),
            icon: String::new(),
            extra_products: vec![ChanceItemQty {
                item_id: "MelvorBase:RarePelt".into(),
                quantity: 1,
                chance: 0.1,
                is_collectable: true,
            }],
            requirements: vec![],
        },
    );

    let mut ledger = Ledger::new(PlayerProfile::default(), AfkSchedule::Continuous);

    // Step 1: produce 7 regular Coal and 2 collectable RarePelt
    let step1 = TimedStep {
        activity_id: "step1".into(),
        skill_id: MINING.into(),
        label: "Gather 1".into(),
        active_hours: 0.5,
        actions: 7,
        outputs: BTreeMap::from([
            ("MelvorBase:Coal".into(), 7),
            ("MelvorBase:RarePelt".into(), 2),
        ]),
        complete: true,
        ..Default::default()
    };
    assert!(ledger.apply_timed(&catalog, step1).unwrap());
    assert_eq!(
        ledger
            .profile
            .item_statistic("MelvorBase:BankItemFound", "MelvorBase:Coal"),
        7.0,
        "Non-collectable items must unconditionally increment BankItemFound"
    );
    assert_eq!(
        ledger
            .profile
            .item_statistic("MelvorBase:BankItemFound", "MelvorBase:RarePelt"),
        2.0,
        "Collectable item must not double-add BankItemFound"
    );
    assert_eq!(ledger.profile.hunting_unique_collectables_found, 1);

    // Step 2: produce 5 more Coal and 3 more RarePelt
    let step2 = TimedStep {
        activity_id: "step2".into(),
        skill_id: MINING.into(),
        label: "Gather 2".into(),
        active_hours: 0.5,
        actions: 5,
        outputs: BTreeMap::from([
            ("MelvorBase:Coal".into(), 5),
            ("MelvorBase:RarePelt".into(), 3),
        ]),
        complete: true,
        ..Default::default()
    };
    assert!(ledger.apply_timed(&catalog, step2).unwrap());
    assert_eq!(
        ledger
            .profile
            .item_statistic("MelvorBase:BankItemFound", "MelvorBase:Coal"),
        12.0
    );
    assert_eq!(
        ledger
            .profile
            .item_statistic("MelvorBase:BankItemFound", "MelvorBase:RarePelt"),
        5.0
    );
    assert_eq!(
        ledger.profile.hunting_unique_collectables_found, 1,
        "Already-found collectable must not increment unique collectables a second time"
    );
}
