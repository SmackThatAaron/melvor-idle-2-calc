use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{FarmingPlotAssignment, PlayerProfile};
use mi2_data::{
    ArtisanRecipe, ChanceItemQty, CostBundle, CurrencyQty, FarmingCategory, FarmingPlot,
    FarmingRecipe, GameCatalog, Item, ItemCapabilities, ItemQty,
};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainSimulationReport, ChainTarget, NodeReport};
use mi2_sim::runner::{SimJobToken, SimRunner};
use std::sync::Arc;

#[path = "max_stock/openables.rs"]
mod openables;

const SMITHING: &str = "MelvorBase:Smithing";
const SEED: &str = "MelvorBase:HerbSeed";
const CROP: &str = "MelvorBase:FarmHerb";
const BREAD: &str = "MelvorBase:Bread";
const MEAL: &str = "MelvorBase:Meal";

fn item(id: &str) -> Item {
    Item {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".into(),
            quantity: 10,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: Vec::new(),
        ignore_completion: false,
    }
}

fn item_qty(id: &str) -> ItemQty {
    ItemQty {
        item_id: id.into(),
        quantity: 1,
    }
}

fn recipe(id: &str, ingredients: &[&str], products: &[&str]) -> ArtisanRecipe {
    ArtisanRecipe {
        id: id.into(),
        skill_id: SMITHING.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: 20.0,
        base_interval: 1_000.0,
        steps: 1,
        ingredients: CostBundle {
            items: ingredients.iter().map(|id| item_qty(id)).collect(),
            currencies: Vec::new(),
        },
        products: products
            .iter()
            .map(|&id| ChanceItemQty {
                item_id: id.into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            })
            .collect(),
        requirements: Vec::new(),
        display_requirements: Vec::new(),
        goal_categories: Vec::new(),
    }
}

fn fixture() -> GameCatalog {
    let mut cat = GameCatalog::default();
    for id in [CROP, SEED, BREAD, MEAL] {
        cat.items.insert(id.into(), item(id));
    }
    cat.artisan_recipes.insert(
        "MakeMeal".into(),
        recipe("MakeMeal", &[BREAD, CROP], &[MEAL]),
    );
    // Farming: Herb (4h growth -> 10 FarmHerb per harvest, no disease/pests)
    cat.farming_categories.insert(
        "MelvorBase:HerbPatch".to_string(),
        FarmingCategory {
            id: "MelvorBase:HerbPatch".to_string(),
            display_name: "Herb Patch".to_string(),
            icon: String::new(),
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            can_water: false,
            can_compost: false,
            attracts_disease: false,
            attracts_pests: false,
            watering_modifier_template: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.farming_plots.insert(
        "MelvorBase:HerbPlot1".to_string(),
        FarmingPlot {
            id: "MelvorBase:HerbPlot1".to_string(),
            display_name: "Herb Plot 1".to_string(),
            category: "MelvorBase:HerbPatch".to_string(),
            costs: CostBundle::default(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.farming_recipes.insert(
        "MelvorBase:GrowHerb".to_string(),
        FarmingRecipe {
            id: "MelvorBase:GrowHerb".to_string(),
            display_name: "Grow Herb".to_string(),
            icon: String::new(),
            category: "MelvorBase:HerbPatch".to_string(),
            base_experience: 40.0,
            base_interval: 4.0 * 3_600_000.0, // 4 hours
            product: ItemQty {
                item_id: "MelvorBase:FarmHerb".to_string(),
                quantity: 10,
            },
            ingredients: CostBundle {
                items: vec![ItemQty {
                    item_id: "MelvorBase:HerbSeed".to_string(),
                    quantity: 1,
                }],
                currencies: Vec::new(),
            },
            disease_value_adjuster: 0.0,
            pest_value_adjuster: 0.0,
            automation_costs: CostBundle::default(),
            automation_requirements: Vec::new(),
            free_auto_watering_requirements: Vec::new(),
            regrows: 0,
            regrow_interval: 0.0,
            grown_interval: 0.0,
            bonuses_when_grown: None,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            can_water: None,
            can_compost: None,
            attracts_disease: None,
            attracts_pests: None,
        },
    );

    cat
}

const SEED_BOX: &str = "MelvorBase:SeedBox";

#[test]
fn a_short_order_waits_for_whole_harvests_when_choosing_its_supplier() {
    use mi2_sim::chain::{ObjectiveMetric, RateDenominator};
    let mut cat = fixture();
    let mut alternative = recipe("Forage", &[], &[CROP]);
    alternative.base_interval = 1_800_000.;
    cat.artisan_recipes.insert("Forage".into(), alternative);
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let mut p = PlayerProfile::default();
    p.farming
        .unlocked_plots
        .insert("MelvorBase:HerbPlot1".into());
    p.sync_unlock_mirrors();
    p.owned_pool.set_bank_quantity(SEED, 5);
    let runner = SimRunner::new(Arc::new(cat), p.clone());
    let mut req = ChainRequest::new(
        p,
        ChainTarget::Item {
            item_id: CROP.into(),
        },
    );
    req.objective = ObjectiveMetric::FastestTime;
    req.denominator = RateDenominator::WallClockMax;
    req.use_bank_for_submaterials = true;
    req.stage1_trials = 2;
    req.stage2_trials = 2;
    for (qty, hours) in [(1, 0.5), (9, 4.), (10, 4.), (11, 5.5), (19, 8.)] {
        req.mode = CalcMode::TargetQuantity(qty);
        let r = runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .unwrap();
        assert_eq!(r.goal_completed_trials, Some(2));
        assert!(
            (r.wall_clock_hours - hours).abs() < 0.01,
            "{qty} crops via {} took {} hours",
            r.root.source_id,
            r.wall_clock_hours
        );
    }
}

fn run(cat: GameCatalog, bread: u64, crop: u64, seeds: u64) -> ChainSimulationReport {
    run_with_boxes(cat, bread, crop, seeds, 0)
}

fn run_with_boxes(
    mut cat: GameCatalog,
    bread: u64,
    crop: u64,
    seeds: u64,
    boxes: u64,
) -> ChainSimulationReport {
    let mut profile = PlayerProfile::default();
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:HerbPlot1".to_string());
    profile.farming.plot_assignments.insert(
        "MelvorBase:HerbPlot1".to_string(),
        FarmingPlotAssignment {
            auto_harvest: true,
            auto_plant: true,
            ..FarmingPlotAssignment::default()
        },
    );

    profile.sync_unlock_mirrors();
    for (id, qty) in [(BREAD, bread), (CROP, crop), (SEED, seeds), (MEAL, 50)] {
        profile.owned_pool.set_bank_quantity(id, qty);
    }
    profile.owned_pool.set_bank_quantity(SEED_BOX, boxes);
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let runner = SimRunner::new(Arc::new(cat), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: MEAL.into(),
        },
    );
    req.mode = CalcMode::MaxFromStock;
    req.stage1_trials = 2;
    req.stage2_trials = 2;
    runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap()
}

fn child<'a>(node: &'a NodeReport, id: &str) -> &'a NodeReport {
    node.children.iter().find(|n| n.item_id == id).unwrap()
}

#[test]
fn bread_limits_existing_crops_without_planting() {
    let r = run(fixture(), 6, 9, 10000);
    assert_eq!(r.output_quantity, 6.);
    assert_eq!(r.root.qty_demanded, 6.);
    for id in [BREAD, CROP] {
        let n = child(&r.root, id);
        assert_eq!(
            (
                n.qty_demanded,
                n.qty_from_bank,
                n.qty_produced,
                n.qty_farmed
            ),
            (6., 6., 6., 0.)
        );
        assert_eq!(n.actions_completed, 0.);
    }
    assert_eq!(r.passive_wall_hours, 0.);
    assert_eq!(r.banked_gp, 120.);
}

#[test]
fn only_plant_for_missing_units() {
    let r = run(fixture(), 8, 5, 10000);
    assert_eq!(r.output_quantity, 8.);
    let n = child(&r.root, CROP);
    assert_eq!(
        (
            n.qty_demanded,
            n.qty_from_bank,
            n.qty_produced,
            n.qty_farmed
        ),
        (8., 5., 15., 10.)
    );
    assert_eq!(n.actions_completed, 1.);
    assert_eq!(child(n, SEED).qty_from_bank, 1.);
    assert_eq!(r.banked_gp, 140.);
    assert!((r.wall_clock_hours - 4. - 8. / 3600.).abs() < 1e-9);
}

#[test]
fn no_seeds_caps_at_existing_crop() {
    let r = run(fixture(), 100, 5, 0);
    assert_eq!(r.output_quantity, 5.);
    assert_eq!(child(&r.root, BREAD).qty_from_bank, 5.);
    assert_eq!(r.passive_wall_hours, 0.);
    assert_eq!(r.banked_gp, 100.);
}

#[test]
fn shared_seed_is_reserved_once_across_branches() {
    let mut cat = fixture();
    cat.artisan_recipes
        .insert("Bake".into(), recipe("Bake", &[SEED], &[BREAD]));
    let r = run(cat, 0, 0, 13);
    assert_eq!(r.output_quantity, 11.);
    assert_eq!(child(&r.root, BREAD).actions_completed, 11.);
    assert_eq!(child(&r.root, CROP).actions_completed, 2.);
    assert_eq!(r.banked_gp, 130.);
}

#[test]
fn two_crops_share_one_plot_sequentially() {
    let mut cat = fixture();
    let mut second = cat.farming_recipes["MelvorBase:GrowHerb"].clone();
    second.id = "GrowSecond".into();
    second.product.item_id = BREAD.into();
    cat.farming_recipes.insert(second.id.clone(), second);
    let r = run(cat, 0, 0, 2);
    assert_eq!(r.output_quantity, 10.);
    assert_eq!(r.passive_wall_hours, 8.);
    assert_eq!(r.banked_gp, 20.);
}

#[test]
fn second_manual_crop_uses_the_window_after_the_first_harvest() {
    let mut cat = fixture();
    let first = cat.farming_recipes.get_mut("MelvorBase:GrowHerb").unwrap();
    first.base_interval = 1.5 * 3_600_000.;
    let mut second = first.clone();
    second.id = "GrowSecond".into();
    second.product.item_id = BREAD.into();
    cat.farming_recipes.insert(second.id.clone(), second);
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let mut profile = PlayerProfile::default();
    profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:HerbPlot1".into());
    profile.sync_unlock_mirrors();
    profile.owned_pool.set_bank_quantity(SEED, 2);
    let runner = SimRunner::new(Arc::new(cat), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: MEAL.into(),
        },
    );
    req.mode = CalcMode::MaxFromStock;
    req.afk_schedule = Some(mi2_data::profile::AfkSchedule::Repeating(vec![10., 2.]));
    req.stage1_trials = 2;
    req.stage2_trials = 2;
    let r = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    // One shared plot. At hour 10, harvest and plant the second crop. At
    // hour 12, harvest again and start the ten one-second crafts.
    assert_eq!(r.output_quantity, 10.);
    assert_eq!(r.passive_wall_hours, 12.);
    assert!((r.wall_clock_hours - (12. + 10. / 3600.)).abs() < 1e-8);
}

#[test]
fn multi_output_ingredient_supplies_sibling_once() {
    let mut cat = fixture();
    cat.farming_recipes.clear();
    cat.artisan_recipes
        .insert("Prepare".into(), recipe("Prepare", &[SEED], &[BREAD, CROP]));
    let r = run(cat, 0, 0, 3);
    assert_eq!(r.output_quantity, 3.);
    let a = child(&r.root, BREAD);
    let b = child(&r.root, CROP);
    assert_eq!(a.actions_completed + b.actions_completed, 3.);
    assert_eq!(a.qty_from_side_drops + b.qty_from_side_drops, 3.);
    assert_eq!(r.banked_gp, 30.);
}

#[test]
fn grain_mill_stops_at_funded_batches_and_waits_for_crop() {
    let mut cat = fixture();
    cat.artisan_recipes.clear();
    cat.grain_mill_recipes.insert(
        "Mill".into(),
        mi2_data::GrainMillRecipe {
            id: "Mill".into(),
            display_name: "Mill".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.,
            product: ItemQty {
                item_id: MEAL.into(),
                quantity: 3,
            },
            ingredients: CostBundle {
                items: vec![item_qty(CROP)],
                currencies: Vec::new(),
            },
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let r = run(cat, 0, 1, 1);
    assert_eq!(r.output_quantity, 33.);
    assert_eq!(r.banked_gp, 20.);
    assert!(r.passive_wall_hours > 4.);
}

fn competing_bread_sources() -> GameCatalog {
    let mut cat = fixture();
    cat.artisan_recipes
        .insert("Bake".into(), recipe("Bake", &[SEED], &[BREAD]));
    cat.mining_recipes.insert(
        "QuickDrop".into(),
        mi2_data::MiningRecipe {
            id: "QuickDrop".into(),
            display_name: "Gather bread".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 10.,
            base_interval: 1_000.,
            base_product_chance: 1.,
            product: item_qty(BREAD),
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    cat
}

#[test]
fn stock_uses_an_available_recipe_instead_of_an_ineligible_gathering_drop() {
    for bank in [0, 2] {
        let r = run(competing_bread_sources(), bank, 10, 4);
        assert_eq!(r.output_quantity, (bank + 4) as f64);
        let bread = child(&r.root, BREAD);
        assert_eq!(bread.source_id, "recipe:MelvorBase:Smithing:Bake");
        assert_eq!(bread.qty_from_bank, bank as f64);
        assert_eq!(bread.actions_completed, 4.);
        assert_eq!(child(bread, SEED).qty_from_bank, 4.);
        assert!((r.active_hours * 3600. - (bank + 8) as f64).abs() < 1e-7);
    }
}

#[test]
fn a_saved_gathering_preference_cannot_disable_an_available_stock_conversion() {
    let mut cat = competing_bread_sources();
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_bank_quantity(CROP, 20);
    profile.owned_pool.set_bank_quantity(SEED, 10);
    profile
        .preferred_sources
        .insert(BREAD.into(), "gather:MelvorBase:Mining:QuickDrop".into());
    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: MEAL.into(),
        },
    );
    req.mode = CalcMode::MaxFromStock;
    req.stage1_trials = 2;
    req.stage2_trials = 3;
    let r = SimRunner::new(Arc::new(cat), profile)
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(r.output_quantity, 10.);
    assert_eq!(
        child(&r.root, BREAD).source_id,
        "recipe:MelvorBase:Smithing:Bake"
    );
    assert!(
        r.warnings
            .iter()
            .any(|w| w.contains("Bread") && w.contains("saved"))
    );
}

#[test]
fn an_explicit_gathering_pin_never_mints_stock() {
    let mut cat = competing_bread_sources();
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(CROP, 20);
    p.owned_pool.set_bank_quantity(SEED, 10);
    let mut req = ChainRequest::new(
        p.clone(),
        ChainTarget::Item {
            item_id: MEAL.into(),
        },
    );
    req.mode = CalcMode::MaxFromStock;
    req.node_overrides
        .entry(BREAD.into())
        .or_default()
        .source_id = Some("gather:MelvorBase:Mining:QuickDrop".into());
    req.stage1_trials = 2;
    req.stage2_trials = 3;
    let r = SimRunner::new(Arc::new(cat), p)
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(r.output_quantity, 0.);
    assert_eq!(r.active_hours, 0.);
    assert_eq!(
        child(&r.root, BREAD).source_id,
        "gather:MelvorBase:Mining:QuickDrop"
    );
    assert!(
        r.warnings
            .iter()
            .any(|w| w.contains("Bread") && w.contains("Max From Stock"))
    );
}

#[test]
fn available_conversion_wins_over_an_empty_alternative() {
    let mut cat = competing_bread_sources();
    cat.items.insert("Other".into(), item("Other"));
    cat.artisan_recipes
        .insert("AEmpty".into(), recipe("AEmpty", &["Other"], &[BREAD]));
    let r = run(cat, 0, 10, 3);
    assert_eq!(r.output_quantity, 3.);
    assert_eq!(
        child(&r.root, BREAD).source_id,
        "recipe:MelvorBase:Smithing:Bake"
    );
}

#[test]
fn an_intermediate_cannot_reserve_the_finished_recipe_scarce_ingredient_twice() {
    let mut cat = competing_bread_sources();
    cat.farming_recipes.clear();
    cat.artisan_recipes.insert(
        "BakeFromCrop".into(),
        recipe("BakeFromCrop", &[CROP], &[BREAD]),
    );
    // Five crops make more bread in isolation than four seeds do. The
    // meal also consumes a crop, so using crops twice yields only two
    // meals. Spending four seeds and four crops yields four meals.
    let result = run(cat, 0, 5, 4);
    assert_eq!(result.output_quantity, 4.);
    let bread = child(&result.root, BREAD);
    assert_eq!(bread.source_id, "recipe:MelvorBase:Smithing:Bake");
    assert_eq!(child(bread, SEED).qty_from_bank, 4.);
    assert_eq!(child(&result.root, CROP).qty_from_bank, 4.);
    assert_eq!(result.banked_gp, 80.);
}

#[test]
fn banked_bread_can_hide_the_conversion_blocking_the_next_meal() {
    let mut cat = competing_bread_sources();
    cat.farming_recipes.clear();
    cat.artisan_recipes.insert(
        "BakeFromCrop".into(),
        recipe("BakeFromCrop", &[CROP], &[BREAD]),
    );
    // The first four meals use only banked bread. The fifth needs one
    // fresh slice and the last crop, so the slice has to come from seeds.
    let result = run(cat, 4, 5, 4);
    assert_eq!(result.output_quantity, 5.);
    let bread = child(&result.root, BREAD);
    assert_eq!(bread.qty_from_bank, 4.);
    assert_eq!(child(bread, SEED).qty_from_bank, 1.);
    assert_eq!(child(&result.root, CROP).qty_from_bank, 5.);
    assert_eq!(result.banked_gp, 100.);
}

fn seed_box_stock(boxes: u64, seeds: u64, crops: u64) -> ChainSimulationReport {
    let mut cat = competing_bread_sources();
    cat.artisan_recipes.remove("Bake");
    // Mining could supply unlimited seeds outside MaxFromStock.
    cat.mining_recipes.get_mut("QuickDrop").unwrap().product = item_qty(SEED);
    let mut container = item(SEED_BOX);
    container.sells_for.quantity = 30;
    container.capabilities.openable = Some(mi2_data::OpenableCapability {
        always_drops: vec![ItemQty {
            item_id: SEED.into(),
            quantity: 2,
        }],
        drop_table: vec![],
        requirements: vec![],
    });
    cat.items.insert(SEED_BOX.into(), container);
    run_with_boxes(cat, 100, crops, seeds, boxes)
}

fn check_seed_boxes(boxes: u64, seeds: u64, crops: u64, meals: f64, hours: f64, gp: f64) {
    // One plot grows ten herbs per seed in four hours. Each meal takes one second.
    // Bank cost includes bread, loose herbs and seeds at 10 GP each, boxes at 30.
    let r = seed_box_stock(boxes, seeds, crops);
    assert_eq!(r.output_quantity, meals, "boxes={boxes}");
    assert_eq!(r.passive_wall_hours, hours);
    assert!((r.wall_clock_hours - hours - meals / 3600.).abs() < 1e-9);
    assert_eq!(r.banked_gp, gp);
    let crop = child(&r.root, CROP);
    assert_eq!(crop.qty_from_bank, crops as f64);
    assert_eq!(crop.qty_farmed, meals - crops as f64);
    let seed = child(crop, SEED);
    assert_eq!(seed.qty_from_bank, seeds as f64);
    assert_eq!(seed.actions_completed, boxes as f64);
    assert_eq!(child(seed, SEED_BOX).qty_from_bank, boxes as f64);
}

#[test]
fn seed_boxes_fund_farming_before_crafting() {
    check_seed_boxes(2, 0, 0, 40., 16., 460.);
}

#[test]
fn seed_boxes_supplement_banked_seeds_and_crops() {
    check_seed_boxes(1, 1, 3, 33., 12., 400.);
}

#[test]
fn empty_seed_boxes_never_trigger_gathering() {
    let r = seed_box_stock(0, 0, 3);
    assert_eq!(r.output_quantity, 3.);
    assert_eq!(r.passive_wall_hours, 0.);
    assert!((r.wall_clock_hours * 3600. - 3.).abs() < 1e-9);
    assert_eq!(r.banked_gp, 60.);
    assert_eq!(child(child(&r.root, CROP), SEED).actions_completed, 0.);
}

fn two_bread_recipes() -> GameCatalog {
    let mut cat = competing_bread_sources();
    cat.farming_recipes.clear();
    cat.items.insert(SEED_BOX.into(), item(SEED_BOX));
    cat.artisan_recipes.insert(
        "BakeFromBox".into(),
        recipe("BakeFromBox", &[SEED_BOX], &[BREAD]),
    );
    cat
}

#[test]
fn independent_stocked_recipes_share_one_bread_draw_and_charge_both_batches() {
    let r = run_with_boxes(two_bread_recipes(), 2, 10, 4, 3);
    let bread: Vec<_> = r
        .root
        .children
        .iter()
        .filter(|n| n.item_id == BREAD)
        .collect();
    assert_eq!(r.output_quantity, 9.);
    assert_eq!(bread.len(), 2);
    assert_ne!(bread[0].node_path_key, bread[1].node_path_key);
    assert_eq!(bread.iter().map(|n| n.qty_from_bank).sum::<f64>(), 2.);
    assert_eq!(bread.iter().map(|n| n.qty_demanded).sum::<f64>(), 9.);
    assert_eq!(bread.iter().map(|n| n.qty_farmed).sum::<f64>(), 7.);
    assert_eq!(child(bread[0], SEED).qty_from_bank, 4.);
    assert_eq!(child(bread[1], SEED_BOX).qty_from_bank, 3.);
    assert_eq!(child(&r.root, CROP).qty_from_bank, 9.);
    assert_eq!(r.banked_gp, 180.);
    assert!((r.active_hours * 3600. - 16.).abs() < 1e-7);
    assert!((r.wall_clock_hours * 3600. - 16.).abs() < 1e-7);
    assert_eq!(r.xp_by_skill[SMITHING], 16. * 20.);
}

#[test]
fn mixed_stock_can_fund_the_first_batch_when_neither_recipe_alone_can() {
    let mut cat = two_bread_recipes();
    cat.artisan_recipes
        .get_mut("MakeMeal")
        .unwrap()
        .ingredients
        .items[0]
        .quantity = 2;
    let r = run_with_boxes(cat, 0, 10, 1, 1);
    assert_eq!(r.output_quantity, 1.);
    assert_eq!(r.banked_gp, 30.);
    assert!((r.active_hours * 3600. - 3.).abs() < 1e-7);
}

#[test]
fn mixed_stock_never_takes_the_crop_reserved_for_the_meal() {
    let mut cat = competing_bread_sources();
    cat.farming_recipes.clear();
    cat.artisan_recipes.insert(
        "BakeFromCrop".into(),
        recipe("BakeFromCrop", &[CROP], &[BREAD]),
    );
    // Four seeds and two of the eight crops become bread. Six crops
    // remain for the meals. Neither single recipe can yield more than four.
    let r = run(cat, 0, 8, 4);
    assert_eq!(r.output_quantity, 6.);
    assert_eq!(child(&r.root, CROP).qty_from_bank, 6.);
    assert_eq!(r.banked_gp, 120.);
}

#[test]
fn mixed_stock_preserves_a_saved_conversion_preference() {
    let mut cat = two_bread_recipes();
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let mut p = PlayerProfile::default();
    for (id, qty) in [(SEED_BOX, 1), (SEED, 2), (CROP, 10)] {
        p.owned_pool.set_bank_quantity(id, qty);
    }
    p.preferred_sources.insert(
        BREAD.into(),
        "recipe:MelvorBase:Smithing:BakeFromBox".into(),
    );
    let mut req = ChainRequest::new(
        p.clone(),
        ChainTarget::Item {
            item_id: MEAL.into(),
        },
    );
    req.mode = CalcMode::MaxFromStock;
    req.stage1_trials = 2;
    req.stage2_trials = 3;
    let r = SimRunner::new(Arc::new(cat), p)
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(r.output_quantity, 1.);
    assert_eq!(
        child(&r.root, BREAD).source_id,
        "recipe:MelvorBase:Smithing:BakeFromBox"
    );
}

#[test]
fn stock_step_profit_values_all_direct_ingredients() {
    let r = run_with_boxes(two_bread_recipes(), 2, 10, 4, 3);
    // Each one-second meal sells for 10 and uses two 10 GP inputs.
    // Step-only values both even when we made the bread in another step.
    assert!(
        (r.step_only_gp_per_hr + 36_000.).abs() < 1e-6,
        "{}",
        r.step_only_gp_per_hr
    );
}

fn mixed_request(n: u64, bank_first: bool, manual: bool) -> (SimRunner, ChainRequest) {
    let mut cat = two_bread_recipes();
    cat.mining_recipes.clear();
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let mut p = PlayerProfile::default();
    for (item, qty) in [(SEED, 4), (SEED_BOX, 3), (CROP, 10), (BREAD, 2), (MEAL, 30)] {
        p.owned_pool.set_bank_quantity(item, qty);
    }
    let mut req = ChainRequest::new(
        p.clone(),
        ChainTarget::Item {
            item_id: MEAL.into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(n);
    req.self_supply_quantity = !bank_first;
    if manual {
        req.node_overrides
            .entry(BREAD.into())
            .or_default()
            .source_id = Some("recipe:MelvorBase:Smithing:Bake".into());
    }
    req.stage1_trials = 2;
    req.stage2_trials = 5;
    (SimRunner::new(Arc::new(cat), p), req)
}

fn mixed_order(n: u64, bank_first: bool, manual: bool) -> ChainSimulationReport {
    let (runner, req) = mixed_request(n, bank_first, manual);
    runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap()
}

#[test]
fn source_comparison_prices_the_same_split_order_as_the_supply_table() {
    let (runner, req) = mixed_request(9, true, false);
    let token = SimJobToken::new();
    let shown = runner.run_chain_two_stage(&req, &token, |_| {}).unwrap();
    let bread = child(&shown.root, BREAD);
    let choices = runner
        .preview_node_alternatives(&req, &bread.node_path, &token)
        .unwrap();
    let current = choices.iter().find(|c| c.is_current_selection).unwrap();
    assert_eq!(current.source_id, bread.source_id);
    assert_eq!(current.active_hours, shown.active_hours);
    assert_eq!(current.true_net_gp_per_hr, shown.true_net_gp_per_hr);
    assert_eq!(current.blocked_reason, None);
    assert_eq!(current.wall_clock_hours, shown.wall_clock_hours);
    assert!(choices.iter().any(|alt| !alt.is_current_selection
        && alt.source_id.contains("Bake")
        && alt.blocked_reason.is_some()));
}

#[test]
fn fixed_order_can_finish_with_two_finite_bread_recipes() {
    for qty in [7, 9] {
        let r = mixed_order(qty, true, false);
        assert_eq!(r.output_quantity, qty as f64);
        assert_eq!(r.root.qty_demanded, qty as f64);
        assert_eq!(r.banked_gp, 20. * qty as f64);
        assert!((r.active_hours * 3600. - (2 * qty - 2) as f64).abs() < 1e-7);
        assert!((r.step_only_gp_per_hr + 36_000.).abs() < 1e-6);
        let breads: Vec<_> = r
            .root
            .children
            .iter()
            .filter(|n| n.item_id == BREAD)
            .collect();
        assert_eq!(breads.len(), 2);
        assert_eq!(breads.iter().map(|n| n.qty_from_bank).sum::<f64>(), 2.);
    }
    for r in [
        mixed_order(9, false, false),
        mixed_order(9, true, true),
        mixed_order(10, true, false),
    ] {
        assert!(r.output_quantity < r.root.qty_demanded);
    }
}

#[test]
fn a_lucky_mixed_order_preview_cannot_replace_reliable_gathering() {
    use mi2_sim::runner::SimProgressEvent;
    use std::cell::Cell;
    let mut cat = two_bread_recipes();
    cat.artisan_recipes.get_mut("BakeFromBox").unwrap().products[0].chance = 0.5;
    cat.mining_recipes
        .get_mut("QuickDrop")
        .unwrap()
        .base_interval = 10_000.;
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let mut p = PlayerProfile::default();
    for (item, qty) in [(SEED, 4), (SEED_BOX, 3), (CROP, 10)] {
        p.owned_pool.set_bank_quantity(item, qty);
    }
    let mut req = ChainRequest::new(
        p.clone(),
        ChainTarget::Item {
            item_id: MEAL.into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(6);
    req.objective = mi2_sim::chain::ObjectiveMetric::FastestTime;
    req.stage1_trials = 1;
    req.stage2_trials = 32;
    let sim = SimRunner::new(Arc::new(cat), p);
    let mixed = Cell::new(false);
    for seed in 0..16 {
        req.seed = seed;
        let rep = sim
            .run_chain_two_stage(&req, &SimJobToken::new(), |ev| {
                if let SimProgressEvent::Stage1Complete { report, .. } = ev {
                    mixed.set(
                        report
                            .root
                            .children
                            .iter()
                            .filter(|c| c.item_id == BREAD)
                            .count()
                            == 2,
                    );
                }
            })
            .unwrap();
        assert_eq!(
            rep.goal_completed_trials,
            Some(32),
            "seed={seed} {:?}",
            rep.warnings
        );
        if mixed.get() {
            assert_eq!(
                child(&rep.root, BREAD).source_id,
                "gather:MelvorBase:Mining:QuickDrop"
            );
            return;
        }
    }
    panic!("the control never exercised a lucky mixed preview");
}

#[test]
fn astral_offerings_count_crafts_and_value_both_possible_products_once() {
    use mi2_data::requirements::{Requirement, RequirementKind};
    use mi2_data::{AstralOfferingsReward, AstralOfferingsRewardMode};
    use mi2_sim::skills::SkillActionTarget;
    const SKILL: &str = "MelvorBase:Beastcrafting";
    const MODE: &str = "MelvorBase:AstralOfferings";
    let mut cat = fixture();
    cat.items.insert(SEED_BOX.into(), item(SEED_BOX));
    let mut craft = recipe("Offer", &[CROP], &[MEAL]);
    craft.skill_id = SKILL.into();
    craft.steps = 50;
    craft.products[0].quantity = 2;
    craft.requirements.push(Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: SKILL.into(),
            level: 1,
        },
    });
    cat.artisan_recipes.insert(craft.id.clone(), craft);
    cat.astral_offerings_reward_modes.insert(
        MODE.into(),
        AstralOfferingsRewardMode {
            id: MODE.into(),
            display_name: "Astral Offerings".into(),
            unlock_requirements: vec![],
            rewards: vec![AstralOfferingsReward {
                item_id: SEED_BOX.into(),
                quantity: 3,
                min_level: 1,
                max_level: 99,
            }],
            allowed_categories: vec![],
            disallowed_categories: vec![],
        },
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(CROP, 100);
    p.set_skill_level(SKILL, 1);
    let mut req = ChainRequest::new(
        p.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: SKILL.into(),
            recipe_id: "Offer".into(),
            alternative_reward_mode_id: Some(MODE.into()),
        }),
    );
    let runner = SimRunner::new(Arc::new(cat), p);
    req.stage1_trials = 2;
    req.stage2_trials = 5;
    for mode in [CalcMode::TargetQuantity(100), CalcMode::MaxFromStock] {
        req.mode = mode;
        let r = runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .unwrap();
        assert_eq!(r.root.actions_completed, 100.);
        assert!(r.output_is_actions);
        assert_eq!(r.output_quantity, 100.);
        if matches!(req.mode, CalcMode::TargetQuantity(_)) {
            assert_eq!(r.goal_completed_trials, Some(5));
        }
        let normal = r.root.byproducts_produced[MEAL];
        let offerings = r.root.byproducts_produced[SEED_BOX];
        assert!(normal > 0. && offerings > 0.);
        assert!((normal / 2. + offerings / 3. - 100.).abs() < 1e-6);
        assert_eq!(r.output_gp, 0.);
        assert!((r.byproduct_gp - (normal + offerings) * 10.).abs() < 1e-6);
        assert_eq!(r.activity_drops.len(), 2);
        assert!(r.activity_drops.iter().all(|d| !d.is_primary));
    }
}

#[test]
fn split_inputs_stop_after_the_requested_sacrifices_even_without_a_product() {
    use mi2_data::SacrificialAnvilRewardMode;
    use mi2_sim::skills::SkillActionTarget;
    let mut cat = two_bread_recipes();
    cat.mining_recipes.clear();
    let mode = "MelvorBase:Sacrifice";
    cat.sacrificial_anvil_reward_modes.insert(
        mode.into(),
        SacrificialAnvilRewardMode {
            id: mode.into(),
            display_name: "Sacrifice".into(),
            unlock_requirements: vec![],
            bonus_xp_weight: 0.,
            bonus_xp_multiplier: 1.,
            bonus_sale_value_weight: 1.,
            bonus_sale_value_multiplier: 1.,
            collectable_weight: 0.,
            collectables: vec![],
            allowed_categories: vec![],
            disallowed_categories: vec![],
        },
    );
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let cat = Arc::new(cat);
    for (seeds, crop) in [(2, 10), (3, 6)] {
        let mut p = PlayerProfile::default();
        for (item, count) in [(BREAD, 1), (SEED, seeds), (SEED_BOX, 2), (CROP, crop)] {
            p.owned_pool.set_bank_quantity(item, count);
        }
        let mut req = ChainRequest::new(
            p.clone(),
            ChainTarget::SkillAction(SkillActionTarget::Artisan {
                skill_id: SMITHING.into(),
                recipe_id: "MakeMeal".into(),
                alternative_reward_mode_id: Some(mode.into()),
            }),
        );
        req.mode = CalcMode::TargetQuantity(5);
        req.stage1_trials = 2;
        req.stage2_trials = 5;
        let r = SimRunner::new(cat.clone(), p)
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .unwrap();
        assert_eq!(r.output_quantity, 5., "bank {seeds} seeds / {crop} crops");
        assert_eq!(r.goal_completed_trials, Some(5));
        assert_eq!(r.root.actions_completed, 5.);
        assert_eq!(child(&r.root, CROP).qty_from_bank, 5.);
        assert_eq!(
            r.root
                .children
                .iter()
                .filter(|n| n.item_id == BREAD)
                .map(|n| n.qty_demanded)
                .sum::<f64>(),
            5.
        );
        assert!((r.active_hours * 3600. - 9.).abs() < 1e-6);
    }
}

#[test]
fn finite_side_drops_supplement_a_second_recipe_without_overdrawing_it() {
    let mut cat = two_bread_recipes();
    cat.mining_recipes.clear();
    let tomato = "MelvorBase:Tomato";
    cat.items.insert(tomato.into(), item(tomato));
    cat.artisan_recipes.insert(
        "MakeMeal".into(),
        recipe("MakeMeal", &[CROP, BREAD], &[MEAL]),
    );
    let mut sauce = recipe("MakeSauce", &[tomato], &[CROP, SEED_BOX, SEED]);
    sauce.products[0].quantity = 2;
    cat.artisan_recipes.insert(sauce.id.clone(), sauce);
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let cat = Arc::new(cat);
    for (mode, expected) in [
        (CalcMode::TargetQuantity(9), 9.),
        (CalcMode::MaxFromStock, 10.),
    ] {
        let mut p = PlayerProfile::default();
        for (id, count) in [(tomato, 5), (SEED, 2), (SEED_BOX, 1)] {
            p.owned_pool.set_bank_quantity(id, count);
        }
        let mut req = ChainRequest::new(
            p.clone(),
            ChainTarget::Item {
                item_id: MEAL.into(),
            },
        );
        req.mode = mode;
        req.stage1_trials = 2;
        req.stage2_trials = 5;
        let r = SimRunner::new(cat.clone(), p)
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .unwrap();
        assert_eq!(r.output_quantity, expected, "{:?}", r.mode);
        let ingredients = r
            .root
            .children
            .iter()
            .filter(|n| n.item_id == BREAD)
            .flat_map(|b| &b.children)
            .collect::<Vec<_>>();
        let boxes = ingredients.iter().find(|n| n.item_id == SEED_BOX).unwrap();
        let seeds = ingredients.iter().find(|n| n.item_id == SEED).unwrap();
        assert_eq!(boxes.qty_from_bank, 1.);
        assert!(boxes.qty_from_side_drops <= 5.);
        assert!(seeds.qty_from_bank <= 2.);
        assert!(seeds.qty_from_side_drops <= 5.);
        assert_eq!(
            boxes.qty_from_bank
                + boxes.qty_from_side_drops
                + seeds.qty_from_bank
                + seeds.qty_from_side_drops,
            expected
        );
        assert!((r.active_hours * 3600. - (5. + expected * 2.)).abs() < 1e-6);
    }
}

#[path = "max_stock/small_orders.rs"]
mod small_orders;
