use mi2_data::profile::{AfkSchedule, PlayerProfile, SkillLoadout};
use mi2_data::{CostBundle, GameCatalog, GrainMillRecipe, ItemQty, WoodcuttingRecipe};
use mi2_sim::chain::ChainTarget;
use mi2_sim::passive::{PassiveDemand, partition_passive_slots, simulate_passive_trial};
use mi2_sim::runner::SimJobToken;
use mi2_sim::schedule::{ScheduleStepCandidate, evaluate_afk_schedule_plan};
use mi2_sim::skills::SkillActionTarget;
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;

#[test]
fn only_offline_windows_use_the_profiles_offline_progress_cap() {
    let mut catalog = GameCatalog::default();
    let recipe_id = "MelvorBase:TestTree".to_string();
    catalog.woodcutting_recipes.insert(
        recipe_id.clone(),
        WoodcuttingRecipe {
            id: recipe_id.clone(),
            display_name: "Test Tree".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.0,
            base_interval: 60_000.0,
            product: ItemQty {
                item_id: "MelvorBase:TestLogs".into(),
                quantity: 1,
            },
            base_max_health: 1,
            random_products_per_hit: Vec::new(),
            random_products_per_cut: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let profile = PlayerProfile {
        offline_cap_hours: Some(6.0),
        ..Default::default()
    };
    let step = ScheduleStepCandidate {
        node_path_key: recipe_id.clone(),
        item_id: "MelvorBase:TestLogs".into(),
        activity_label: "Test Tree".into(),
        target: ChainTarget::SkillAction(SkillActionTarget::Woodcutting { recipe_id }),
        loadout: SkillLoadout::default(),
        is_input_bounded: false,
    };
    let evaluate = |schedule| {
        evaluate_afk_schedule_plan(
            &catalog,
            &profile,
            schedule,
            std::slice::from_ref(&step),
            None,
            4,
            42,
            None,
            &SimJobToken::new(),
        )
        .unwrap()
    };

    let continuous = evaluate(&AfkSchedule::Continuous);
    let offline = evaluate(&AfkSchedule::SingleWindow {
        hours: 24.0,
        offline_cap_hours: None,
    });
    assert_eq!(continuous.total_active_hours, 24.0);
    assert_eq!(offline.total_active_hours, 6.0);
}

#[test]
fn grain_mill_does_not_retry_a_recipe_larger_than_its_hopper() {
    let mut catalog = GameCatalog::default();
    let recipe_id = "MelvorBase:TestFlour";
    catalog.grain_mill_recipes.insert(
        recipe_id.into(),
        GrainMillRecipe {
            id: recipe_id.into(),
            display_name: "Test Flour".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.0,
            product: ItemQty {
                item_id: recipe_id.into(),
                quantity: 1,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:TestWheat".into(),
                    quantity: 6001,
                }],
                currencies: Vec::new(),
            },
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let profile = PlayerProfile::default();
    let plan = partition_passive_slots(
        &catalog,
        &profile,
        &[PassiveDemand::grain_mill(recipe_id, 1)],
        &AfkSchedule::Continuous,
        false,
    );
    let result = simulate_passive_trial(
        &catalog,
        &profile,
        &plan,
        &mut Xoshiro256PlusPlus::seed_from_u64(42),
    );
    assert!(result.products.is_empty());
    assert_eq!(result.passive_wall_hours, 0.0);
    assert!(
        result
            .warnings
            .iter()
            .any(|warning| warning.contains("hopper"))
    );
}

const WHEAT: &str = "MelvorBase:TestWheat";
const FLOUR_A: &str = "MelvorBase:TestFlourA";
const FLOUR_B: &str = "MelvorBase:TestFlourB";

#[test]
fn schedule_does_not_credit_second_grain_mill_wave_past_the_cycle() {
    let report = mill_schedule(
        &[FLOUR_A, FLOUR_B],
        &[],
        &[FLOUR_A, FLOUR_B],
        0,
        &AfkSchedule::Repeating(vec![1.0, 1.0]),
    );

    assert_eq!(report.passive_wall_hours_aligned, 2.0);
    assert_eq!(report.true_xp_per_day, 0.0);
}

#[test]
fn continuous_schedule_waits_for_the_first_passive_output() {
    let report = mill_schedule(
        &[FLOUR_A],
        &[WHEAT],
        &[FLOUR_A],
        1,
        &AfkSchedule::Continuous,
    );

    assert!((report.blocks[0].block_hours - 5.0 / 60.0).abs() < 1e-8);
    assert_eq!(report.blocks[0].active_hours_used, 0.0);
    assert_eq!(report.true_xp_per_day, 25.0);
    assert_eq!(
        report.xp_by_skill_per_day.get("MelvorBase:Farming"),
        Some(&1.)
    );
    assert_eq!(report.true_total_xp_per_day, 26.);
}

#[test]
fn scheduled_mill_and_crafting_cannot_spend_the_same_wheat() {
    let report = mill_schedule(
        &[FLOUR_A],
        &[WHEAT],
        &[FLOUR_A, WHEAT],
        1,
        &AfkSchedule::Continuous,
    );

    assert_eq!(report.true_xp_per_day, 0.0);
    assert!(
        report
            .blocks
            .iter()
            .flat_map(|block| &block.stock_requirements)
            .any(|req| { req.item_id == WHEAT && req.available_at_block_start == 0.0 })
    );
}

#[test]
fn scheduled_passive_recipes_require_stock() {
    let report = mill_schedule(
        &[FLOUR_A],
        &[WHEAT],
        &[FLOUR_A],
        0,
        &AfkSchedule::Repeating(vec![1.0, 1.0]),
    );

    assert_eq!(report.true_xp_per_day, 0.0);
    assert_eq!(report.total_active_hours, 0.0);
}

#[test]
fn scheduled_mill_requires_all_units_of_a_repeated_ingredient() {
    let report = mill_schedule(
        &[FLOUR_A],
        &[WHEAT, WHEAT],
        &[FLOUR_A],
        1,
        &AfkSchedule::Repeating(vec![1.0, 1.0]),
    );

    assert_eq!(report.true_xp_per_day, 0.0);
}

fn mill_schedule(
    flours: &[&str],
    milling_ingredients: &[&str],
    crafting_ingredients: &[&str],
    wheat_stock: u64,
    schedule: &AfkSchedule,
) -> mi2_sim::schedule::AfkScheduleReport {
    use mi2_data::acquisition::AcquisitionIndex;
    use mi2_data::{ArtisanRecipe, ChanceItemQty, CurrencyQty, Item};
    use mi2_sim::chain::ChainRequest;
    use mi2_sim::runner::SimRunner;
    use std::sync::Arc;

    let mut catalog = GameCatalog::default();
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_bank_quantity(WHEAT, wheat_stock);
    let item_costs = |ids: &[&str]| CostBundle {
        items: ids
            .iter()
            .map(|id| ItemQty {
                item_id: (*id).into(),
                quantity: 1,
            })
            .collect(),
        currencies: Vec::new(),
    };
    for &id in flours {
        catalog.grain_mill_recipes.insert(
            id.into(),
            GrainMillRecipe {
                id: id.into(),
                display_name: id.into(),
                icon: String::new(),
                category: None,
                base_experience: 1.0,
                product: ItemQty {
                    item_id: id.into(),
                    quantity: 1,
                },
                ingredients: item_costs(milling_ingredients),
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
    }
    let skill = "MelvorBase:Crafting";
    let recipe_id = "MelvorBase:TestCraft";
    catalog.artisan_recipes.insert(
        recipe_id.into(),
        ArtisanRecipe {
            id: recipe_id.into(),
            skill_id: skill.into(),
            display_name: "Test Craft".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 25.0,
            base_interval: 60_000.0,
            steps: 1,
            ingredients: item_costs(crafting_ingredients),
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:TestProduct".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );
    for id in flours
        .iter()
        .copied()
        .chain([WHEAT, "MelvorBase:TestProduct"])
    {
        catalog.items.insert(
            id.into(),
            Item {
                id: id.into(),
                display_name: id.into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 1,
                },
                capabilities: Default::default(),
                bank_tags: Vec::new(),
                ignore_completion: false,
            },
        );
    }
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let request = ChainRequest::new(
        profile,
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: skill.into(),
            recipe_id: recipe_id.into(),
            alternative_reward_mode_id: None,
        }),
    );
    runner
        .optimize_afk_schedule(&request, schedule, &SimJobToken::new())
        .unwrap()
}
