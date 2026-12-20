use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::PlayerProfile;
use mi2_data::{
    ArtisanRecipe, ChanceItemQty, CostBundle, CurrencyQty, GameCatalog, Item, ItemCapabilities,
    ItemQty, MiningRecipe,
};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainSimulationReport, ChainTarget, ObjectiveMetric};
use mi2_sim::runner::{SimJobToken, SimRunner};
use mi2_sim::skills::ProgressionMode;

const SMITHING: &str = "MelvorBase:Smithing";
const ORE: &str = "MelvorBase:Ore";
const FINISHED: &str = "MelvorBase:Finished";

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
    let mut catalog = GameCatalog::default();
    for id in [ORE, FINISHED] {
        catalog.items.insert(id.into(), item(id));
    }
    let mine = MiningRecipe {
        id: "MelvorBase:MineOre".into(),
        display_name: "Ore".into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: 10.0,
        base_interval: 1_000.0,
        base_product_chance: 1.0,
        product: item_qty(ORE),
        random_products_per_hit: Vec::new(),
        bar_item: None,
        stone_item: None,
        essence_item: None,
        requirements: Vec::new(),
        display_requirements: Vec::new(),
    };
    catalog.mining_recipes.insert(mine.id.clone(), mine);
    catalog
}

fn runner(mut catalog: GameCatalog) -> SimRunner {
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    SimRunner::new(Arc::new(catalog), PlayerProfile::default())
}

fn request(item_id: &str, count: u64) -> ChainRequest {
    let mut req = ChainRequest::new(
        PlayerProfile::default(),
        ChainTarget::Item {
            item_id: item_id.into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(count);
    req.objective = ObjectiveMetric::FastestTime;
    req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req.stage1_trials = 2;
    req.stage2_trials = 2;
    req
}

fn run(runner: &SimRunner, req: &ChainRequest) -> ChainSimulationReport {
    runner
        .run_chain_two_stage(req, &SimJobToken::new(), |_| {})
        .unwrap()
}
fn choices(inputs: &[&str], seconds: f64, batch: i64) -> SimRunner {
    let mut catalog = fixture();
    let mut alt = recipe("MelvorBase:Alternative", inputs, &[FINISHED]);
    alt.base_interval = seconds * 1000.;
    alt.products[0].quantity = batch;
    for craft in [alt, recipe("MelvorBase:Single", &[], &[FINISHED])] {
        catalog.artisan_recipes.insert(craft.id.clone(), craft);
    }
    runner(catalog)
}

#[test]
fn one_action_is_the_minimum() {
    let sim = choices(&[], 10., 100);
    for (n, source) in [(1, "Single"), (100, "Alternative"), (1, "Single")] {
        let report = run(&sim, &request(FINISHED, n));
        assert!(
            report.root.source_id.ends_with(source),
            "{}",
            report.root.source_id
        );
    }
}

#[test]
fn bank_changes_the_fastest_recipe() {
    let sim = choices(&[ORE], 0.6, 1);
    let mut req = request(FINISHED, 2);
    for (stock, source) in [(0, "Single"), (2, "Alternative"), (1, "Single")] {
        req.profile.owned_pool.set_bank_quantity(ORE, stock);
        let report = run(&sim, &req);
        assert!(
            report.root.source_id.ends_with(source),
            "{}",
            report.root.source_id
        );
    }
}

#[test]
fn second_batch_and_steady_state_have_different_winners() {
    let sim = choices(&[], 8., 10);
    let mut req = request(FINISHED, 11);
    assert!(run(&sim, &req).root.source_id.ends_with("Single"));
    req.mode = CalcMode::SteadyState;
    req.steady_state_hours = 0.1;
    assert!(run(&sim, &req).root.source_id.ends_with("Alternative"));
}

#[test]
fn partial_stock_can_win_unless_self_supply_is_required() {
    let sim = choices(&[ORE], 0.6, 1);
    let mut req = request(FINISHED, 4);
    req.profile.owned_pool.set_bank_quantity(ORE, 3);
    let report = run(&sim, &req);
    assert!(report.root.source_id.ends_with("Alternative"));
    assert_eq!(report.root.children[0].qty_from_bank, 3.);
    req.self_supply_quantity = true;
    assert!(run(&sim, &req).root.source_id.ends_with("Single"));
}

#[test]
fn a_rare_product_keeps_its_expected_cost() {
    let mut catalog = fixture();
    let mut rare = recipe("MelvorBase:Rare", &[], &[FINISHED]);
    rare.products[0].chance = 0.05;
    let mut guaranteed = recipe("MelvorBase:Guaranteed", &[], &[FINISHED]);
    guaranteed.base_interval = 5000.;
    for craft in [rare, guaranteed] {
        catalog.artisan_recipes.insert(craft.id.clone(), craft);
    }
    let report = run(&runner(catalog), &request(FINISHED, 1));
    assert!(report.root.source_id.ends_with("Guaranteed"));
}
