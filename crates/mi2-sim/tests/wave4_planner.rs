use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{PlayerProfile, RanchingAnimalSlot, RanchingEnclosureAssignment};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, BuryCapability, ChanceItemQty, CostBundle, CurrencyQty, FarmingCategory,
    FarmingPlot, FarmingRecipe, GameCatalog, Item, ItemCapabilities, ItemQty, MasteryGuildRank,
    MiningRecipe, Quest, QuestRewards, QuestVisualRequirements, RanchingAnimal, RanchingEnclosure,
    RanchingLand, Skill, WoodcuttingRecipe,
};
use mi2_sim::passive::PassiveTarget;
use mi2_sim::planner::guide::lp::{LpOverlay, LpSolution, solve_macro_lp};
use mi2_sim::planner::guide::matrix::{
    ActivityColumn, ActivityKind, ActivityMatrix, ColumnAction, EpochSpec, PassiveLane,
    PassiveSlotBucket, build_activity_matrix,
};
use mi2_sim::planner::ledger::Ledger;
use mi2_sim::planner::{Goal, PlannerRequest, wave4_support};
use mi2_sim::runner::{SimJobToken, SimRunner};

const GOLD: &str = "MelvorBase:GoldPieces";
const FARMING: &str = "MelvorBase:Farming";
const RANCHING: &str = "MelvorBase:Ranching";
const MINING: &str = "MelvorBase:Mining";
const SMITHING: &str = "MelvorBase:Smithing";
const WOODCUTTING: &str = "MelvorBase:Woodcutting";

fn make_item(id: &str, name: &str, sell_gp: i64) -> Item {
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

fn make_skill(id: &str, name: &str) -> Skill {
    Skill {
        id: id.into(),
        display_name: name.into(),
        icon: String::new(),
        category: None,
        is_combat: false,
        requirements: vec![],
    }
}

fn make_farming_category(id: &str) -> FarmingCategory {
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

#[allow(clippy::too_many_arguments)]
fn make_farming_recipe(
    id: &str,
    category: &str,
    seed_id: &str,
    product_id: &str,
    product_qty: i64,
    interval_ms: f64,
    xp: f64,
    reqs: Vec<Requirement>,
) -> FarmingRecipe {
    FarmingRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: category.into(),
        base_experience: xp,
        base_interval: interval_ms,
        product: ItemQty {
            item_id: product_id.into(),
            quantity: product_qty,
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

fn level_req(skill_id: &str, level: u32, is_or: bool) -> Requirement {
    Requirement {
        is_or,
        kind: RequirementKind::Level {
            skill_id: skill_id.into(),
            level,
        },
    }
}

// =========================================================================
// 1. access.rs: Deterministic highest yield/rate recipe selection
// =========================================================================
#[test]
fn w4_01_rank_plot_candidates_selects_highest_yield_rate_deterministically() {
    let mut catalog = GameCatalog::default();
    catalog
        .skills
        .insert(FARMING.into(), make_skill(FARMING, "Farming"));
    catalog
        .farming_categories
        .insert("test:Cat".into(), make_farming_category("test:Cat"));
    catalog.farming_plots.insert(
        "test:Plot1".into(),
        FarmingPlot {
            id: "test:Plot1".into(),
            display_name: "Plot 1".into(),
            category: "test:Cat".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Low-yield recipe has lexicographically earlier ID ("test:a_low"),
    // high-yield recipe has later ID ("test:z_high"), and mega-yield is locked at Lv 50.
    catalog.farming_recipes.insert(
        "test:a_low".into(),
        make_farming_recipe(
            "test:a_low",
            "test:Cat",
            "test:Seed",
            "test:Herb",
            2,
            3_600_000.0, // 2/hr
            50.0,
            vec![],
        ),
    );
    catalog.farming_recipes.insert(
        "test:z_high".into(),
        make_farming_recipe(
            "test:z_high",
            "test:Cat",
            "test:Seed",
            "test:Herb",
            10,
            1_800_000.0, // 20/hr
            50.0,
            vec![],
        ),
    );
    catalog.farming_recipes.insert(
        "test:m_locked_mega".into(),
        make_farming_recipe(
            "test:m_locked_mega",
            "test:Cat",
            "test:Seed",
            "test:Herb",
            100,
            1_800_000.0, // 200/hr
            50.0,
            vec![level_req(FARMING, 50, false)],
        ),
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(FARMING, 1, 0.0);
    profile.farming.unlocked_plots.insert("test:Plot1".into());
    profile.sync_unlock_mirrors();

    // At Lv 1: prefers unlocked highest yield/hr ("test:z_high") over earlier-ID "test:a_low"
    // and locked "test:m_locked_mega".
    assert_eq!(
        wave4_support::best_farming_recipe_for_product(&catalog, &profile, "test:Herb", 2.0)
            .as_deref(),
        Some("test:z_high")
    );

    // At Lv 50: "test:m_locked_mega" unlocks and wins deterministically.
    profile.set_skill_progress(FARMING, 50, mi2_sim::skills::standard_xp_for_level(50));
    assert_eq!(
        wave4_support::best_farming_recipe_for_product(&catalog, &profile, "test:Herb", 2.0)
            .as_deref(),
        Some("test:m_locked_mega")
    );
}

// =========================================================================
// 2. beam.rs (R10-F11): Anti-cross-merge + incidental cross-skill XP
// =========================================================================
#[test]
fn w4_02_fewer_switches_prevents_cross_merge_and_preserves_incidental_xp() {
    // Part A: Two <0.20h columns must NEVER mutually cross-merge into each other.
    let col_a = ActivityColumn {
        id: "mine:a".into(),
        label: "Mine A".into(),
        primary_skill_id: Some(MINING.into()),
        epoch_idx: 0,
        min_level_required: 1,
        kind: ActivityKind::Active,
        xp_per_unit: BTreeMap::from([(MINING.into(), 1_000.0)]),
        ..Default::default()
    };
    let col_b = ActivityColumn {
        id: "mine:b".into(),
        label: "Mine B".into(),
        primary_skill_id: Some(MINING.into()),
        epoch_idx: 0,
        min_level_required: 1,
        kind: ActivityKind::Active,
        xp_per_unit: BTreeMap::from([(MINING.into(), 1_000.0)]),
        ..Default::default()
    };
    let matrix = ActivityMatrix {
        columns: vec![col_a, col_b],
        active_schedule_efficiency: 1.0,
        ..Default::default()
    };
    let mut lp = LpSolution {
        column_allocations: vec![(0, 0.10), (1, 0.15)],
        active_hours: 0.25,
        total_hours: 0.25,
        total_xp_by_skill: BTreeMap::from([(MINING.into(), 250.0)]),
        ..Default::default()
    };
    let dropped = wave4_support::merge_short_active_columns(&matrix, &mut lp);
    assert_eq!(
        dropped, 1,
        "only the shorter column should fold into the longer"
    );
    assert_eq!(lp.column_allocations.len(), 1);
    assert_eq!(lp.column_allocations[0].0, 1);
    assert!((lp.column_allocations[0].1 - 0.25).abs() < 1e-9);
    assert!(lp.total_xp_by_skill[MINING] >= 250.0 - 1e-6);

    // Equal-duration <0.20h columns also break tie deterministically (col 1 folds into col 0).
    let mut lp_tie = LpSolution {
        column_allocations: vec![(0, 0.12), (1, 0.12)],
        active_hours: 0.24,
        total_hours: 0.24,
        total_xp_by_skill: BTreeMap::from([(MINING.into(), 240.0)]),
        ..Default::default()
    };
    let dropped_tie = wave4_support::merge_short_active_columns(&matrix, &mut lp_tie);
    assert_eq!(dropped_tie, 1);
    assert_eq!(lp_tie.column_allocations.len(), 1);
    assert_eq!(lp_tie.column_allocations[0].0, 0);
    assert!((lp_tie.column_allocations[0].1 - 0.24).abs() < 1e-9);

    // Part B: Incidental cross-skill XP preservation.
    let col_incidental = ActivityColumn {
        id: "mine:incidental".into(),
        label: "Superheat Mine".into(),
        primary_skill_id: Some(MINING.into()),
        epoch_idx: 0,
        min_level_required: 1,
        kind: ActivityKind::Active,
        xp_per_unit: BTreeMap::from([(MINING.into(), 1_000.0), (SMITHING.into(), 500.0)]),
        ..Default::default()
    };
    let col_no_smithing = ActivityColumn {
        id: "mine:plain".into(),
        label: "Plain Mine".into(),
        primary_skill_id: Some(MINING.into()),
        epoch_idx: 0,
        min_level_required: 1,
        kind: ActivityKind::Active,
        xp_per_unit: BTreeMap::from([(MINING.into(), 1_000.0)]),
        ..Default::default()
    };
    let matrix_no_smith = ActivityMatrix {
        columns: vec![col_incidental.clone(), col_no_smithing],
        active_schedule_efficiency: 1.0,
        ..Default::default()
    };
    let mut lp_blocked = LpSolution {
        column_allocations: vec![(0, 0.10), (1, 5.0)],
        active_hours: 5.10,
        total_hours: 5.10,
        total_xp_by_skill: BTreeMap::from([(MINING.into(), 5_100.0), (SMITHING.into(), 50.0)]),
        ..Default::default()
    };
    assert_eq!(
        wave4_support::merge_short_active_columns(&matrix_no_smith, &mut lp_blocked),
        0,
        "must not fold column with incidental Smithing XP into target lacking Smithing XP"
    );

    // When target DOES provide incidental Smithing XP at half the rate, ratio scales by 2.0
    // so both Mining and Smithing XP sums are preserved.
    let col_half_smith = ActivityColumn {
        id: "mine:half_smith".into(),
        label: "Half Superheat".into(),
        primary_skill_id: Some(MINING.into()),
        epoch_idx: 0,
        min_level_required: 1,
        kind: ActivityKind::Active,
        xp_per_unit: BTreeMap::from([(MINING.into(), 1_000.0), (SMITHING.into(), 250.0)]),
        ..Default::default()
    };
    let matrix_with_smith = ActivityMatrix {
        columns: vec![col_incidental, col_half_smith],
        active_schedule_efficiency: 1.0,
        ..Default::default()
    };
    let mut lp_preserved = LpSolution {
        column_allocations: vec![(0, 0.10), (1, 5.0)],
        active_hours: 5.10,
        total_hours: 5.10,
        total_xp_by_skill: BTreeMap::from([(MINING.into(), 5_100.0), (SMITHING.into(), 1_300.0)]),
        ..Default::default()
    };
    let dropped_inc =
        wave4_support::merge_short_active_columns(&matrix_with_smith, &mut lp_preserved);
    assert_eq!(dropped_inc, 1);
    assert_eq!(lp_preserved.column_allocations.len(), 1);
    assert!((lp_preserved.column_allocations[0].1 - 5.20).abs() < 1e-9);
    assert!(lp_preserved.total_xp_by_skill[MINING] >= 5_100.0 - 1e-6);
    assert!(lp_preserved.total_xp_by_skill[SMITHING] >= 1_300.0 - 1e-6);
}

// =========================================================================
// 3. lp.rs: GP constraint scaling stability on extreme price ratios
// =========================================================================
#[test]
fn w4_03_lp_gp_constraint_scaling_is_stable_on_extreme_price_ratios() {
    let target_xp = mi2_sim::skills::standard_xp_for_level(5);
    let matrix = ActivityMatrix {
        target_levels: BTreeMap::from([(MINING.into(), 5)]),
        starting_xp: BTreeMap::from([(MINING.into(), 0.0)]),
        skill_epochs: BTreeMap::from([(
            MINING.into(),
            vec![EpochSpec {
                skill_id: MINING.into(),
                idx: 0,
                start_level: 1,
                end_level: 5,
                start_xp: 0.0,
                end_xp: target_xp,
                delta_xp: target_xp,
            }],
        )]),
        columns: vec![ActivityColumn {
            id: "mine:extreme".into(),
            label: "Mine Extreme".into(),
            primary_skill_id: Some(MINING.into()),
            epoch_idx: 0,
            min_level_required: 1,
            kind: ActivityKind::Active,
            xp_per_unit: BTreeMap::from([(MINING.into(), 100.0)]),
            outputs_per_unit: BTreeMap::from([
                ("test:Relic".into(), 100.0),
                ("test:Dust".into(), 1.0),
                ("test:NanItem".into(), 1.0),
            ]),
            ..Default::default()
        }],
        starting_bank: BTreeMap::new(),
        starting_currencies: BTreeMap::from([(GOLD.into(), 0.0)]),
        item_sell_prices_gp: BTreeMap::from([
            ("test:Relic".into(), 1e9),
            ("test:Dust".into(), 1e-6),
            ("test:NanItem".into(), f64::NAN),
        ]),
        active_schedule_efficiency: 1.0,
        allow_sell_surplus: true,
        use_bank_stock: true,
        ..Default::default()
    };
    let overlay = LpOverlay {
        extra_currency_costs: BTreeMap::from([(GOLD.into(), 5e9)]),
        ..Default::default()
    };

    let sol = solve_macro_lp(&matrix, &overlay, false)
        .expect("LP with extreme price ratios should converge cleanly");
    assert!(!sol.had_deficit);
    assert!(sol.total_hours.is_finite() && sol.total_hours > 0.0);
    let sold_relic = sol.surplus_sales.get("test:Relic").copied().unwrap_or(0.0);
    assert!(
        (sold_relic - 5.0).abs() < 1e-2,
        "expected ~5 Relics sold to cover 5e9 GP at 1e9 GP each, got {sold_relic}"
    );
    assert!(!sol.surplus_sales.contains_key("test:NanItem"));
}

// =========================================================================
// 4. matrix.rs: canonical_currency_id on Bury instant column
// =========================================================================
#[test]
fn w4_04_bury_instant_column_uses_canonical_currency_id() {
    let mut catalog = GameCatalog::default();
    catalog
        .skills
        .insert(MINING.into(), make_skill(MINING, "Mining"));
    let mut bone = make_item("test:GoldBone", "Gold Bone", 1);
    bone.capabilities.bury = Some(BuryCapability {
        currency_gain: CurrencyQty {
            currency_id: "MelvorBase:GP".into(),
            quantity: 25,
        },
    });
    catalog.items.insert(bone.id.clone(), bone);
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(MINING, 1, 0.0);
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let token = SimJobToken::new();
    let targets = BTreeMap::from([(MINING.into(), 2)]);
    let matrix = build_activity_matrix(
        &runner,
        &profile,
        &targets,
        &BTreeSet::new(),
        true,
        true,
        false,
        &token,
    )
    .expect("build_activity_matrix should succeed");

    let bury_col = matrix
        .columns
        .iter()
        .find(|c| c.id == "bury:test:GoldBone")
        .expect("bury:test:GoldBone column must exist");
    assert!(
        bury_col.currency_net_per_unit.contains_key(GOLD),
        "bury column must canonicalize MelvorBase:GP to {GOLD}, got {:?}",
        bury_col.currency_net_per_unit
    );
    assert!(
        !bury_col.currency_net_per_unit.contains_key("MelvorBase:GP"),
        "raw alias MelvorBase:GP must not remain in bury column"
    );
    assert_eq!(bury_col.currency_net_per_unit[GOLD], 25.0);
}

// =========================================================================
// 5. passive_lane.rs (R10-F10): excluded_skills threaded into replenishment
// =========================================================================
#[test]
fn w4_05_passive_replenishment_skips_excluded_skill_inputs() {
    let mut catalog = GameCatalog::default();
    catalog
        .skills
        .insert(FARMING.into(), make_skill(FARMING, "Farming"));
    catalog
        .skills
        .insert(MINING.into(), make_skill(MINING, "Mining"));
    catalog
        .skills
        .insert(WOODCUTTING.into(), make_skill(WOODCUTTING, "Woodcutting"));
    for id in [
        "test:ExclSeed",
        "test:SafeSeed",
        "test:HighCrop",
        "test:SafeCrop",
    ] {
        catalog.items.insert(id.into(), make_item(id, id, 1));
    }
    catalog
        .farming_categories
        .insert("test:Cat".into(), make_farming_category("test:Cat"));
    catalog.farming_plots.insert(
        "test:Plot1".into(),
        FarmingPlot {
            id: "test:Plot1".into(),
            display_name: "Plot 1".into(),
            category: "test:Cat".into(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // High-XP crop uses ExclSeed (only sourced from Mining).
    // Lower-XP crop uses SafeSeed (sourced from Woodcutting).
    catalog.farming_recipes.insert(
        "test:HighCrop".into(),
        make_farming_recipe(
            "test:HighCrop",
            "test:Cat",
            "test:ExclSeed",
            "test:HighCrop",
            1,
            3_600_000.0,
            200.0,
            vec![],
        ),
    );
    catalog.farming_recipes.insert(
        "test:SafeCrop".into(),
        make_farming_recipe(
            "test:SafeCrop",
            "test:Cat",
            "test:SafeSeed",
            "test:SafeCrop",
            1,
            3_600_000.0,
            100.0,
            vec![],
        ),
    );
    catalog.mining_recipes.insert(
        "test:MineExclSeed".into(),
        MiningRecipe {
            id: "test:MineExclSeed".into(),
            display_name: "Mine Seed".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            base_product_chance: 1.0,
            product: ItemQty {
                item_id: "test:ExclSeed".into(),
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
    catalog.woodcutting_recipes.insert(
        "test:ChopSafeSeed".into(),
        WoodcuttingRecipe {
            id: "test:ChopSafeSeed".into(),
            display_name: "Chop Seed".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            product: ItemQty {
                item_id: "test:SafeSeed".into(),
                quantity: 1,
            },
            base_max_health: 10,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(FARMING, 1, 0.0);
    profile.set_skill_progress(MINING, 1, 0.0);
    profile.set_skill_progress(WOODCUTTING, 1, 0.0);
    profile.farming.unlocked_plots.insert("test:Plot1".into());
    profile.sync_unlock_mirrors();

    let bucket = PassiveSlotBucket::FarmingCategory("test:Cat".into());
    let matrix = ActivityMatrix {
        target_levels: BTreeMap::from([(FARMING.into(), 2)]),
        columns: vec![
            ActivityColumn {
                id: "passive:test:HighCrop".into(),
                label: "High Crop".into(),
                primary_skill_id: Some(FARMING.into()),
                kind: ActivityKind::Passive(PassiveLane::Farming),
                passive_bucket: Some(bucket.clone()),
                action: ColumnAction::Passive {
                    target: PassiveTarget::Farming {
                        recipe_id: "test:HighCrop".into(),
                    },
                    loadout: Default::default(),
                },
                xp_per_unit: BTreeMap::from([(FARMING.into(), 200.0)]),
                inputs_per_unit: BTreeMap::from([("test:ExclSeed".into(), 1.0)]),
                ..Default::default()
            },
            ActivityColumn {
                id: "passive:test:SafeCrop".into(),
                label: "Safe Crop".into(),
                primary_skill_id: Some(FARMING.into()),
                kind: ActivityKind::Passive(PassiveLane::Farming),
                passive_bucket: Some(bucket),
                action: ColumnAction::Passive {
                    target: PassiveTarget::Farming {
                        recipe_id: "test:SafeCrop".into(),
                    },
                    loadout: Default::default(),
                },
                xp_per_unit: BTreeMap::from([(FARMING.into(), 100.0)]),
                inputs_per_unit: BTreeMap::from([("test:SafeSeed".into(), 1.0)]),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let sol = LpSolution::default();
    let ledger = Ledger::new(profile, Default::default());
    let token = SimJobToken::new();

    // Without exclusions: requests ExclSeed from the faster HighCrop.
    let no_excl = BTreeSet::new();
    let req_all = wave4_support::passive_required_replenishments(
        &catalog, &matrix, &sol, &ledger, 12.0, &no_excl, &token,
    );
    assert!(req_all.contains_key("test:ExclSeed"));

    // With Mining excluded: must NEVER request ExclSeed, falling back to SafeSeed.
    let excl = BTreeSet::from([MINING.to_string()]);
    let req_filtered = wave4_support::passive_required_replenishments(
        &catalog, &matrix, &sol, &ledger, 12.0, &excl, &token,
    );
    assert!(!req_filtered.contains_key("test:ExclSeed"));
    assert!(req_filtered.contains_key("test:SafeSeed"));

    let lane_filtered = wave4_support::passive_required_replenishments_for_lane(
        &catalog,
        &matrix,
        &sol,
        &ledger,
        PassiveLane::Farming,
        12.0,
        &BTreeSet::new(),
        &excl,
        &token,
    );
    assert!(lane_filtered.iter().all(|(id, _)| id != "test:ExclSeed"));
    assert!(lane_filtered.iter().any(|(id, _)| id == "test:SafeSeed"));
}

// =========================================================================
// 6. unlocks.rs & unlocks/guild.rs
// =========================================================================
#[test]
fn w4_06a_quest_reward_credits_consumables_additively_without_clobbering() {
    let mut catalog = GameCatalog::default();
    catalog.quests.insert(
        "test:Q1".into(),
        Quest {
            id: "test:Q1".into(),
            display_name: "Test Quest".into(),
            description: None,
            category: None,
            step_count: 1,
            ignore_completion: false,
            steps: vec![],
            visual_required: QuestVisualRequirements::default(),
            visual_recommended: QuestVisualRequirements::default(),
            rewards: QuestRewards {
                items: vec![ItemQty {
                    item_id: "test:Food".into(),
                    quantity: 25,
                }],
                currencies: vec![],
                custom_rewards: None,
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Projection path
    let mut p_prev = PlayerProfile::default();
    p_prev.owned_pool.set_bank_quantity("test:Food", 0);
    p_prev.owned_pool.set_consumable_quantity("test:Food", 500);
    assert!(wave4_support::apply_quest_unlock_preview(
        &catalog,
        &mut p_prev,
        "test:Q1"
    ));
    assert_eq!(p_prev.owned_pool.bank_quantity("test:Food"), 25);
    assert_eq!(p_prev.owned_pool.consumable_quantity("test:Food"), 525);

    // Verified path
    let mut p_ver = PlayerProfile::default();
    p_ver.claimable_quests.insert("test:Q1".into());
    p_ver.owned_pool.set_bank_quantity("test:Food", 10);
    p_ver.owned_pool.set_consumable_quantity("test:Food", 500);
    assert!(wave4_support::apply_quest_unlock_verified(
        &catalog, &mut p_ver, "test:Q1"
    ));
    assert_eq!(p_ver.owned_pool.bank_quantity("test:Food"), 35);
    assert_eq!(p_ver.owned_pool.consumable_quantity("test:Food"), 525);
}

#[test]
fn w4_06b_extract_level_prereqs_respects_or_groups() {
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(MINING, 60, mi2_sim::skills::standard_xp_for_level(60));
    profile.set_skill_progress(SMITHING, 1, 0.0);
    profile.set_skill_progress(WOODCUTTING, 1, 0.0);

    // Already-satisfied OR-group: Mining >= 50 satisfies (Mining 50 OR Smithing 50).
    let (ok, prereqs) = wave4_support::extract_level_prereqs(
        &[level_req(MINING, 50, false), level_req(SMITHING, 50, true)],
        &profile,
    );
    assert!(ok);
    assert!(prereqs.is_empty());

    // One impossible (>99) branch + one feasible branch in OR-group -> picks feasible branch only.
    let (ok, prereqs) = wave4_support::extract_level_prereqs(
        &[
            level_req(SMITHING, 120, false),
            level_req(WOODCUTTING, 30, true),
        ],
        &profile,
    );
    assert!(ok);
    assert_eq!(prereqs, BTreeMap::from([(WOODCUTTING.into(), 30)]));

    // All branches impossible -> returns false.
    let (ok, _) = wave4_support::extract_level_prereqs(
        &[
            level_req(SMITHING, 120, false),
            level_req(WOODCUTTING, 120, true),
        ],
        &profile,
    );
    assert!(!ok);

    // Two unmet feasible branches -> picks single closest branch, NOT both.
    let (ok, prereqs) = wave4_support::extract_level_prereqs(
        &[
            level_req(SMITHING, 80, false),
            level_req(WOODCUTTING, 20, true),
        ],
        &profile,
    );
    assert!(ok);
    assert_eq!(prereqs, BTreeMap::from([(WOODCUTTING.into(), 20)]));
}

#[test]
fn w4_06c_ranching_discovery_respects_excluded_costs_without_filtering_animals() {
    let mut catalog = GameCatalog::default();
    catalog
        .skills
        .insert(RANCHING.into(), make_skill(RANCHING, "Ranching"));
    catalog
        .skills
        .insert(WOODCUTTING.into(), make_skill(WOODCUTTING, "Woodcutting"));
    catalog.items.insert(
        "test:ExclLog".into(),
        make_item("test:ExclLog", "Excl Log", 5),
    );
    catalog.woodcutting_recipes.insert(
        "test:ChopExclLog".into(),
        WoodcuttingRecipe {
            id: "test:ChopExclLog".into(),
            display_name: "Chop".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 2_000.0,
            product: ItemQty {
                item_id: "test:ExclLog".into(),
                quantity: 1,
            },
            base_max_health: 10,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.ranching_animals.insert(
        "test:Cow".into(),
        RanchingAnimal {
            id: "test:Cow".into(),
            display_name: "Cow".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            base_experience: 20.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 3_600_000.0,
            product_interval: 600_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![],
            eats: vec![],
            treats: vec![],
            requires_pets: false,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.ranching_lands.insert(
        "test:Land1".into(),
        RanchingLand {
            id: "test:Land1".into(),
            display_name: "Meadow".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Two distinct buildable enclosure families on the unlocked empty land:
    // - test:GpPen costs only GP (allowed even when Woodcutting is excluded)
    // - test:WoodPen costs ExclLog (only obtainable via excluded Woodcutting)
    catalog.ranching_enclosures.insert(
        "test:GpPen".into(),
        RanchingEnclosure {
            id: "test:GpPen".into(),
            display_name: "GP Pen".into(),
            icon: String::new(),
            category: None,
            animals: vec!["test:Cow".into()],
            animal_limit: 2,
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 100,
                }],
            },
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.ranching_enclosures.insert(
        "test:WoodPen".into(),
        RanchingEnclosure {
            id: "test:WoodPen".into(),
            display_name: "Wood Pen".into(),
            icon: String::new(),
            category: None,
            animals: vec!["test:Cow".into()],
            animal_limit: 4,
            costs: CostBundle {
                items: vec![ItemQty {
                    item_id: "test:ExclLog".into(),
                    quantity: 50,
                }],
                currencies: vec![],
            },
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(RANCHING, 1, 0.0);
    profile.set_skill_progress(WOODCUTTING, 1, 0.0);
    profile.ranching.unlocked_lands.insert("test:Land1".into());
    profile.sync_unlock_mirrors();

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let matrix = ActivityMatrix {
        target_levels: BTreeMap::from([(RANCHING.into(), 10)]),
        ..Default::default()
    };
    let sol = LpSolution::default();
    let token = SimJobToken::new();
    let excl = BTreeSet::from([WOODCUTTING.to_string()]);
    let ids = wave4_support::discover_ranching_unlock_ids(
        &runner, &profile, &matrix, &sol, &excl, &token,
    )
    .expect("discover_ranching_unlock_ids should succeed");

    assert!(
        ids.iter().any(|id| id.contains("test:GpPen")),
        "GP-only ranching pen must still be discovered when unrelated Woodcutting is excluded; got {ids:?}"
    );
    assert!(
        !ids.iter().any(|id| id.contains("test:WoodPen")),
        "WoodPen requiring excluded Woodcutting logs must be filtered out; got {ids:?}"
    );
}

#[test]
fn w4_06d_guild_access_ranks_skips_met_reqs_and_satisfied_or_groups() {
    let mut catalog = GameCatalog::default();
    catalog
        .skills
        .insert(SMITHING.into(), make_skill(SMITHING, "Smithing"));
    for (id, pct) in [
        ("test:RankNovice", 0.1),
        ("test:RankApprentice", 0.25),
        ("test:RankMaster", 0.9),
    ] {
        catalog.mastery_guild_ranks.insert(
            id.into(),
            MasteryGuildRank {
                id: id.into(),
                skill_id: Some(SMITHING.into()),
                display_name: id.into(),
                point_percent_required: pct,
            },
        );
    }

    let make_recipe = |id: &str, reqs: Vec<Requirement>| ArtisanRecipe {
        id: id.into(),
        skill_id: SMITHING.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: 10.0,
        base_interval: 2_000.0,
        steps: 1,
        ingredients: CostBundle::default(),
        products: vec![ChanceItemQty {
            item_id: "test:Bar".into(),
            quantity: 1,
            chance: 1.0,
            is_collectable: false,
        }],
        requirements: reqs,
        display_requirements: vec![],
        goal_categories: vec![],
    };

    // Recipe 1: Novice (ALREADY OWNED) AND Level 50 (unmet) -> Novice must NOT be recorded.
    catalog.artisan_recipes.insert(
        "test:R1".into(),
        make_recipe(
            "test:R1",
            vec![
                Requirement {
                    is_or: false,
                    kind: RequirementKind::MasteryGuildRank {
                        skill_id: SMITHING.into(),
                        rank_id: "test:RankNovice".into(),
                    },
                },
                level_req(SMITHING, 50, false),
            ],
        ),
    );
    // Recipe 2: (Level 10 [MET] OR Apprentice [unmet]) AND Level 50 [unmet]
    // -> Apprentice's OR-group is ALREADY satisfied, so Apprentice must NOT be recorded!
    catalog.artisan_recipes.insert(
        "test:R2".into(),
        make_recipe(
            "test:R2",
            vec![
                level_req(SMITHING, 10, false),
                Requirement {
                    is_or: true,
                    kind: RequirementKind::MasteryGuildRank {
                        skill_id: SMITHING.into(),
                        rank_id: "test:RankApprentice".into(),
                    },
                },
                level_req(SMITHING, 50, false),
            ],
        ),
    );
    // Recipe 3: (Level 80 [unmet] OR Master [unmet]) -> Master IS in an unmet OR-group and SHOULD be recorded.
    catalog.artisan_recipes.insert(
        "test:R3".into(),
        make_recipe(
            "test:R3",
            vec![
                level_req(SMITHING, 80, false),
                Requirement {
                    is_or: true,
                    kind: RequirementKind::MasteryGuildRank {
                        skill_id: SMITHING.into(),
                        rank_id: "test:RankMaster".into(),
                    },
                },
            ],
        ),
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(SMITHING, 10, mi2_sim::skills::standard_xp_for_level(10));
    profile
        .mastery_guild_ranks
        .entry(SMITHING.into())
        .or_default()
        .insert("test:RankNovice".into());

    let access = wave4_support::guild_access_ranks(&catalog, &profile);
    assert!(!access.contains_key("test:RankNovice"));
    assert!(!access.contains_key("test:RankApprentice"));
    assert!(access.contains_key("test:RankMaster"));
}

// =========================================================================
// 7. validate.rs: currency_balance_key alias & zero-GP skip in sell_surplus_for_gp
// =========================================================================
#[test]
fn w4_07_sell_surplus_for_gp_normalizes_gp_alias_and_skips_zero_gp_sales() {
    let mut catalog = GameCatalog::default();
    catalog
        .items
        .insert("test:Ore".into(), make_item("test:Ore", "Ore", 10));
    catalog
        .items
        .insert("test:Zero".into(), make_item("test:Zero", "Zero", 0));

    let mut profile = PlayerProfile::default();
    // Profile stores GP under the legacy/alias key "MelvorBase:GP" instead of "MelvorBase:GoldPieces".
    profile
        .owned_pool
        .currencies
        .insert("MelvorBase:GP".into(), 80);
    profile.owned_pool.set_bank_quantity("test:Ore", 10);
    profile.owned_pool.set_bank_quantity("test:Zero", 5);

    let mut ledger = Ledger::new(profile, Default::default());
    let mut newly_produced = BTreeMap::from([("test:Ore".into(), 10), ("test:Zero".into(), 5)]);
    let mut allowance = BTreeMap::from([("test:Ore".into(), 10), ("test:Zero".into(), 5)]);

    wave4_support::sell_surplus_for_gp(
        &catalog,
        true,
        &mut ledger,
        &mut newly_produced,
        &mut allowance,
        100,
    );

    // Needed 100 - 80 = 20 GP => should sell ONLY 2 Ore (not 10!), leave Zero untouched,
    // and credit "MelvorBase:GP" to 100.
    assert_eq!(ledger.profile.owned_pool.currency("MelvorBase:GP"), 100);
    assert_eq!(ledger.profile.owned_pool.bank_quantity("test:Ore"), 8);
    assert_eq!(ledger.profile.owned_pool.bank_quantity("test:Zero"), 5);
    assert_eq!(newly_produced["test:Ore"], 8);
    assert_eq!(newly_produced["test:Zero"], 5);
}

// =========================================================================
// 8. mod.rs: Op::ExtraPlot enforces max_upgrades directly
// =========================================================================
#[test]
fn w4_08_extra_plot_op_enforces_max_upgrades() {
    let mut catalog = GameCatalog::default();
    catalog
        .skills
        .insert(FARMING.into(), make_skill(FARMING, "Farming"));
    catalog
        .farming_categories
        .insert("test:Cat".into(), make_farming_category("test:Cat"));
    for id in ["test:Plot1", "test:Plot2"] {
        catalog.farming_plots.insert(
            id.into(),
            FarmingPlot {
                id: id.into(),
                display_name: id.into(),
                category: "test:Cat".into(),
                costs: CostBundle {
                    items: vec![],
                    currencies: vec![CurrencyQty {
                        currency_id: GOLD.into(),
                        quantity: 10,
                    }],
                },
                requirements: vec![],
                display_requirements: vec![],
            },
        );
    }
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(FARMING, 1, 0.0);
    profile.owned_pool.set_currency(GOLD, 1_000);
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());

    // max_upgrades = 0 must reject even a single ExtraPlot.
    let req_zero = PlannerRequest {
        profile: profile.clone(),
        goal: Goal::Level {
            skill_id: FARMING.into(),
            level: 5,
            pin: None,
        },
        max_upgrades: 0,
        setup_hours: 10.0,
        excluded_skills: BTreeSet::new(),
        deep: false,
    };
    assert!(
        wave4_support::apply_extra_plot_ops(&runner, &req_zero, &["test:Plot1"], 10.0).is_err()
    );

    // max_upgrades = 1 allows 1 ExtraPlot and rejects a 2nd.
    let req_one = PlannerRequest {
        max_upgrades: 1,
        ..req_zero
    };
    assert_eq!(
        wave4_support::apply_extra_plot_ops(&runner, &req_one, &["test:Plot1"], 10.0).unwrap(),
        1
    );
    assert!(
        wave4_support::apply_extra_plot_ops(&runner, &req_one, &["test:Plot1", "test:Plot2"], 10.0)
            .is_err()
    );
}

// =========================================================================
// 9. search/next.rs: Rates::hours_for envelope + non-finite guards
// =========================================================================
#[test]
fn w4_09_rates_hours_for_envelope_and_non_finite_guards() {
    let records = [
        ("Craft", 100.0, 1.0),
        ("Craft", 20.0, 0.1),
        ("Craft", 20.0, 0.1),
        ("Craft", f64::NAN, 1.0),
        ("Craft", 50.0, f64::INFINITY),
    ];
    assert_eq!(
        wave4_support::rates_hours_for(&records, "Craft", 10.0),
        0.05
    );
    assert_eq!(
        wave4_support::rates_hours_for(&records, "Craft", 100.0),
        0.9
    );
    assert_eq!(
        wave4_support::rates_hours_for(&records, "Craft", 200.0),
        0.9
    );
    assert_eq!(
        wave4_support::rates_hours_for(&records, "Craft", f64::NAN),
        0.0
    );
    assert_eq!(
        wave4_support::rates_hours_for(&records, "Craft", -10.0),
        0.0
    );
}

// =========================================================================
// 10. supplies/timeline.rs (R11-F4): Copy Farming plot + Ranching unlocks
//     back to prep.bank while withholding skill XP/levels
// =========================================================================
#[test]
fn w4_10_timeline_sync_copies_farming_and_ranching_unlocks_without_xp() {
    let mut bank = PlayerProfile::default();
    bank.set_skill_progress(FARMING, 1, 0.0);
    bank.set_skill_progress(RANCHING, 1, 0.0);

    let mut delivered = bank.clone();
    delivered.set_skill_progress(FARMING, 50, mi2_sim::skills::standard_xp_for_level(50));
    delivered.set_skill_progress(RANCHING, 40, mi2_sim::skills::standard_xp_for_level(40));
    delivered.owned_pool.set_bank_quantity("test:Seed", 42);
    delivered.shop_purchases.insert("test:Shop1".into(), 1);
    delivered.completed_quests.insert("test:Q1".into());
    delivered.farming.unlocked_plots.insert("test:PlotA".into());
    delivered.unlocked_farming_plots.insert("test:PlotA".into());
    delivered
        .ranching
        .unlocked_lands
        .insert("test:LandA".into());
    delivered
        .unlocked_ranching_lands
        .insert("test:LandA".into());
    delivered.ranching.enclosures.insert(
        "test:LandA".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "test:PenA".into(),
            animals: vec![RanchingAnimalSlot {
                animal_id: "test:Cow".into(),
                variant_id: None,
                count: 2,
            }],
            auto_buy_animals: BTreeSet::new(),
            active_upgrades: BTreeSet::new(),
        },
    );
    delivered
        .unlocked_ranching_enclosures
        .insert("test:LandA".into(), "test:PenA".into());

    wave4_support::sync_delivered_prep_state(&mut bank, delivered);

    // Persistent inventory, shop, quest, Farming plot & Ranching land/enclosure unlocks copied.
    assert_eq!(bank.owned_pool.bank_quantity("test:Seed"), 42);
    assert_eq!(bank.shop_purchase_count("test:Shop1"), 1);
    assert!(bank.has_completed_quest("test:Q1"));
    assert!(bank.unlocked_farming_plots.contains("test:PlotA"));
    assert!(bank.farming.unlocked_plots.contains("test:PlotA"));
    assert!(bank.ranching.unlocked_lands.contains("test:LandA"));
    assert!(bank.unlocked_ranching_lands.contains("test:LandA"));
    assert_eq!(
        bank.unlocked_ranching_enclosures
            .get("test:LandA")
            .map(String::as_str),
        Some("test:PenA")
    );
    assert_eq!(
        bank.ranching
            .enclosures
            .get("test:LandA")
            .map(|e| e.enclosure_id.as_str()),
        Some("test:PenA")
    );

    // Hypothetical skill XP/levels MUST remain withheld per contract.
    assert_eq!(bank.skill_level(FARMING), 1);
    assert_eq!(bank.skill_level(RANCHING), 1);
}

// =========================================================================
// 11. matrix.rs (P1 #2b): starting_bank honors consumable_quantities override
//     (including explicit 0 and reduced quantities) instead of .max()
// =========================================================================
#[test]
fn w4_11_matrix_starting_bank_honors_consumable_override_and_explicit_zero() {
    let mut catalog = GameCatalog::default();
    catalog
        .skills
        .insert(MINING.into(), make_skill(MINING, "Mining"));
    for id in [
        "test:ZeroOverride",
        "test:ReducedOverride",
        "test:BankOnly",
        "test:ConsumableOnly",
    ] {
        catalog.items.insert(id.into(), make_item(id, id, 1));
    }
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(MINING, 1, 0.0);
    // Explicit 0 override in consumable_quantities while bank_quantities has 100
    profile
        .owned_pool
        .set_bank_quantity("test:ZeroOverride", 100);
    profile
        .owned_pool
        .set_consumable_quantity("test:ZeroOverride", 0);
    // Explicit reduced override (5 < 100)
    profile
        .owned_pool
        .set_bank_quantity("test:ReducedOverride", 100);
    profile
        .owned_pool
        .set_consumable_quantity("test:ReducedOverride", 5);
    // Plain bank item (no consumable override)
    profile.owned_pool.set_bank_quantity("test:BankOnly", 40);
    // Consumable-only item (no bank entry)
    profile
        .owned_pool
        .set_consumable_quantity("test:ConsumableOnly", 12);

    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let token = SimJobToken::new();
    let targets = BTreeMap::from([(MINING.into(), 2)]);
    let matrix = build_activity_matrix(
        &runner,
        &profile,
        &targets,
        &BTreeSet::new(),
        true,
        true,
        false,
        &token,
    )
    .expect("build_activity_matrix should succeed");

    assert_eq!(
        matrix.starting_bank.get("test:ZeroOverride").copied(),
        None,
        "explicit consumable_quantities = 0 must not fall back to bank_quantities = 100"
    );
    assert_eq!(
        matrix.starting_bank.get("test:ReducedOverride").copied(),
        Some(5.0),
        "explicit consumable_quantities = 5 must override bank_quantities = 100"
    );
    assert_eq!(
        matrix.starting_bank.get("test:BankOnly").copied(),
        Some(40.0)
    );
    assert_eq!(
        matrix.starting_bank.get("test:ConsumableOnly").copied(),
        Some(12.0)
    );
}
