use std::sync::Arc;

use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::PlayerProfile;
use mi2_data::{
    ArtisanRecipe, ChanceItemQty, ComponentModifier, CostBundle, Currency, CurrencyQty,
    GameCatalog, HuntingAnimal, HuntingTrapCapability, Item, ItemCapabilities, ItemQty,
    MiningRecipe, ShopProvides, ShopPurchase, StatKey,
};
use mi2_sim::chain::{
    CalcMode, ChainNodeOverride, ChainRequest, ChainSimulationReport, ChainTarget, NodeReport,
    ObjectiveMetric,
};
use mi2_sim::runner::{SimJobToken, SimRunner};
use mi2_sim::skills::ProgressionMode;
use serde_json::json;

const SMITHING: &str = "MelvorBase:Smithing";
const HUNTING: &str = "MelvorBase:Hunting";
const GP: &str = "MelvorBase:GoldPieces";
const SLAYER_COINS: &str = "MelvorBase:SlayerCoins";

fn make_item(id: &str) -> Item {
    Item {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: GP.into(),
            quantity: 10,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: Vec::new(),
        ignore_completion: false,
    }
}

fn add_currency(catalog: &mut GameCatalog, id: &str) {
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

fn make_recipe(
    id: &str,
    ingredients: &[(&str, i64)],
    products: &[(&str, i64)],
    ms: f64,
) -> ArtisanRecipe {
    ArtisanRecipe {
        id: id.into(),
        skill_id: SMITHING.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: 10.0,
        base_interval: ms,
        steps: 1,
        ingredients: CostBundle {
            items: ingredients
                .iter()
                .map(|&(item_id, quantity)| ItemQty {
                    item_id: item_id.into(),
                    quantity,
                })
                .collect(),
            currencies: Vec::new(),
        },
        products: products
            .iter()
            .map(|&(item_id, quantity)| ChanceItemQty {
                item_id: item_id.into(),
                quantity,
                chance: 1.0,
                is_collectable: false,
            })
            .collect(),
        requirements: Vec::new(),
        display_requirements: Vec::new(),
        goal_categories: Vec::new(),
    }
}

fn make_mining(id: &str, product: &str, ms: f64) -> MiningRecipe {
    MiningRecipe {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: 10.0,
        base_interval: ms,
        base_product_chance: 1.0,
        product: ItemQty {
            item_id: product.into(),
            quantity: 1,
        },
        random_products_per_hit: Vec::new(),
        bar_item: None,
        stone_item: None,
        essence_item: None,
        requirements: Vec::new(),
        display_requirements: Vec::new(),
    }
}

fn make_runner(mut catalog: GameCatalog) -> SimRunner {
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    SimRunner::new(Arc::new(catalog), PlayerProfile::default())
}

fn finite_req(item_id: &str, count: u64) -> ChainRequest {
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

fn find_node<'a>(node: &'a NodeReport, item_id: &str) -> Option<&'a NodeReport> {
    if node.item_id == item_id {
        return Some(node);
    }
    for c in &node.children {
        if let Some(hit) = find_node(c, item_id) {
            return Some(hit);
        }
    }
    None
}

#[test]
fn nested_child_switches_between_single_and_bulk_by_order_size() {
    let mut catalog = GameCatalog::default();
    for id in ["MelvorBase:Final", "MelvorBase:Part"] {
        catalog.items.insert(id.into(), make_item(id));
    }
    for r in [
        make_recipe(
            "MelvorBase:MakeFinal",
            &[("MelvorBase:Part", 1)],
            &[("MelvorBase:Final", 1)],
            1_000.0,
        ),
        make_recipe(
            "MelvorBase:BulkPart",
            &[],
            &[("MelvorBase:Part", 100)],
            5_000.0,
        ),
        make_recipe(
            "MelvorBase:SinglePart",
            &[],
            &[("MelvorBase:Part", 1)],
            1_000.0,
        ),
    ] {
        catalog.artisan_recipes.insert(r.id.clone(), r);
    }
    let sim = make_runner(catalog);

    // Repeat small -> bulk -> small to verify cache correctness across order sizes.
    for (qty, expected_child, expected_secs) in [
        (1, "SinglePart", 2.0),
        (4, "SinglePart", 8.0),
        (6, "BulkPart", 11.0),
        (100, "BulkPart", 105.0),
        (1, "SinglePart", 2.0),
    ] {
        let rep = run(&sim, &finite_req("MelvorBase:Final", qty));
        assert_eq!(rep.goal_completed_trials, Some(2), "qty={qty}");
        let part = find_node(&rep.root, "MelvorBase:Part").unwrap();
        assert!(
            part.source_id.ends_with(expected_child),
            "qty={qty}: expected {expected_child}, got {}",
            part.source_id
        );
        assert!(
            (rep.active_hours * 3600.0 - expected_secs).abs() < 1e-6,
            "qty={qty}: expected {expected_secs}s, got {}s",
            rep.active_hours * 3600.0
        );
    }

    // True steady-state keeps per-unit winner (`BulkPart`).
    let mut steady = finite_req("MelvorBase:Final", 1);
    steady.mode = CalcMode::SteadyState;
    steady.steady_state_hours = 0.1;
    let steady_rep = run(&sim, &steady);
    let steady_part = find_node(&steady_rep.root, "MelvorBase:Part").unwrap();
    assert!(
        steady_part.source_id.ends_with("BulkPart"),
        "steady state got {}",
        steady_part.source_id
    );
}

#[test]
fn grandchild_second_batch_and_bulk_ingredient_cost_switch_cleanly() {
    // 3-level chain with second-batch threshold (10 in 8s vs 1 in 1s).
    let mut catalog = GameCatalog::default();
    for id in ["MelvorBase:Final", "MelvorBase:Mid", "MelvorBase:Part"] {
        catalog.items.insert(id.into(), make_item(id));
    }
    for r in [
        make_recipe(
            "MelvorBase:MakeFinal",
            &[("MelvorBase:Mid", 1)],
            &[("MelvorBase:Final", 1)],
            1_000.0,
        ),
        make_recipe(
            "MelvorBase:MakeMid",
            &[("MelvorBase:Part", 1)],
            &[("MelvorBase:Mid", 1)],
            1_000.0,
        ),
        make_recipe(
            "MelvorBase:Bulk10",
            &[],
            &[("MelvorBase:Part", 10)],
            8_000.0,
        ),
        make_recipe(
            "MelvorBase:Single1",
            &[],
            &[("MelvorBase:Part", 1)],
            1_000.0,
        ),
    ] {
        catalog.artisan_recipes.insert(r.id.clone(), r);
    }
    let sim = make_runner(catalog);
    for (qty, expected) in [
        (1, "Single1"),
        (9, "Bulk10"),
        (11, "Single1"),
        (20, "Bulk10"),
    ] {
        let rep = run(&sim, &finite_req("MelvorBase:Final", qty));
        let part = find_node(&rep.root, "MelvorBase:Part").unwrap();
        assert!(
            part.source_id.ends_with(expected),
            "qty={qty}: expected {expected}, got {}",
            part.source_id
        );
    }

    // Bulk child that consumes 10 Ore per 10-unit craft (2s craft + 10s ore = 12s/batch)
    // vs Direct child (0 inputs, 3s per unit).
    // For qty=1: Direct=3s < BulkWithOre=12s. For qty=10: BulkWithOre=12s < Direct=30s.
    let mut cat2 = GameCatalog::default();
    for id in ["MelvorBase:Final", "MelvorBase:Part", "MelvorBase:Ore"] {
        cat2.items.insert(id.into(), make_item(id));
    }
    cat2.mining_recipes.insert(
        "MelvorBase:MineOre".into(),
        make_mining("MelvorBase:MineOre", "MelvorBase:Ore", 1_000.0),
    );
    for r in [
        make_recipe(
            "MelvorBase:MakeFinal",
            &[("MelvorBase:Part", 1)],
            &[("MelvorBase:Final", 1)],
            1_000.0,
        ),
        make_recipe(
            "MelvorBase:BulkWithOre",
            &[("MelvorBase:Ore", 10)],
            &[("MelvorBase:Part", 10)],
            2_000.0,
        ),
        make_recipe(
            "MelvorBase:DirectSlow",
            &[],
            &[("MelvorBase:Part", 1)],
            3_000.0,
        ),
    ] {
        cat2.artisan_recipes.insert(r.id.clone(), r);
    }
    let sim2 = make_runner(cat2);
    for (qty, expected) in [(1, "DirectSlow"), (10, "BulkWithOre"), (1, "DirectSlow")] {
        let rep = run(&sim2, &finite_req("MelvorBase:Final", qty));
        let part = find_node(&rep.root, "MelvorBase:Part").unwrap();
        assert!(
            part.source_id.ends_with(expected),
            "bulk-with-ore qty={qty}: expected {expected}, got {}",
            part.source_id
        );
    }
}

#[test]
fn nested_limited_shop_purchase_respects_remaining_limit_and_pins() {
    let mut catalog = GameCatalog::default();
    add_currency(&mut catalog, GP);
    for id in ["MelvorBase:Final", "MelvorBase:Part"] {
        catalog.items.insert(id.into(), make_item(id));
    }
    for r in [
        make_recipe(
            "MelvorBase:MakeFinal",
            &[("MelvorBase:Part", 1)],
            &[("MelvorBase:Final", 1)],
            1_000.0,
        ),
        make_recipe(
            "MelvorBase:CraftPart",
            &[],
            &[("MelvorBase:Part", 1)],
            2_000.0,
        ),
    ] {
        catalog.artisan_recipes.insert(r.id.clone(), r);
    }
    catalog.shop_purchases.insert(
        "MelvorBase:LimitedPart".into(),
        ShopPurchase {
            id: "MelvorBase:LimitedPart".into(),
            display_name: "Limited Part".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Part".into(),
                    quantity: 2,
                }],
                ..Default::default()
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 1,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 5,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let sim = make_runner(catalog);

    // 3 already bought out of 5 -> 2 buys remaining -> max 4 units from shop.
    let mut req = finite_req("MelvorBase:Final", 4);
    req.profile.set_shop_purchase("MelvorBase:LimitedPart", 3);
    req.profile.owned_pool.set_currency(GP, 100);
    req.fund_gp = true;

    let fits = run(&sim, &req);
    assert_eq!(fits.goal_completed_trials, Some(2));
    assert!(
        find_node(&fits.root, "MelvorBase:Part")
            .unwrap()
            .source_id
            .ends_with("LimitedPart")
    );

    // 5 units need 3 buys > 2 remaining -> must reject shop and craft instead.
    req.mode = CalcMode::TargetQuantity(5);
    let exceeds = run(&sim, &req);
    assert_eq!(exceeds.goal_completed_trials, Some(2));
    assert_eq!(exceeds.output_quantity, 5.0);
    assert!(
        find_node(&exceeds.root, "MelvorBase:Part")
            .unwrap()
            .source_id
            .ends_with("CraftPart"),
        "got {}",
        find_node(&exceeds.root, "MelvorBase:Part")
            .unwrap()
            .source_id
    );

    // Rate objective (`TrueNetGpPerHr`) in TargetQuantity must also reject over-limit shop.
    let mut rate_req = req.clone();
    rate_req.objective = ObjectiveMetric::TrueNetGpPerHr;
    let rate_exceeds = run(&sim, &rate_req);
    assert_eq!(rate_exceeds.goal_completed_trials, Some(2));
    assert!(
        find_node(&rate_exceeds.root, "MelvorBase:Part")
            .unwrap()
            .source_id
            .ends_with("CraftPart")
    );

    // With 1 banked Part, shortfall is 4 <= 4 -> LimitedPart fits again unless self-supplying.
    req.profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Part", 1);
    let banked_fits = run(&sim, &req);
    assert_eq!(banked_fits.goal_completed_trials, Some(2));
    assert!(
        find_node(&banked_fits.root, "MelvorBase:Part")
            .unwrap()
            .source_id
            .ends_with("LimitedPart")
    );
    req.self_supply_quantity = true;
    let self_supply = run(&sim, &req);
    assert_eq!(self_supply.goal_completed_trials, Some(2));
    assert!(
        find_node(&self_supply.root, "MelvorBase:Part")
            .unwrap()
            .source_id
            .ends_with("CraftPart")
    );

    // Explicit source pin to LimitedPart still honors pin semantics (fails cleanly when over limit).
    req.self_supply_quantity = false;
    req.profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Part", 0);
    req.node_overrides.insert(
        "MelvorBase:Part".into(),
        ChainNodeOverride {
            source_id: Some("shop:MelvorBase:LimitedPart".into()),
            ..Default::default()
        },
    );
    let pinned = run(&sim, &req);
    assert!(
        find_node(&pinned.root, "MelvorBase:Part")
            .unwrap()
            .source_id
            .ends_with("LimitedPart")
    );
    assert_eq!(pinned.goal_completed_trials, Some(0));
}

fn hunting_catalog(
    enable_trapless: bool,
    alt_craft: bool,
    trap_recipes: &[(&str, i64, f64)],
) -> GameCatalog {
    let mut catalog = GameCatalog::default();
    for id in ["MelvorBase:Final", "MelvorBase:Hide", "MelvorBase:Trap"] {
        catalog.items.insert(id.into(), make_item(id));
    }
    catalog
        .items
        .get_mut("MelvorBase:Trap")
        .unwrap()
        .capabilities
        .hunting_trap = Some(HuntingTrapCapability {
        trap_type: "snare".into(),
        trap_bonuses: vec![ComponentModifier {
            stat: StatKey {
                stats_type: "MelvorBase:HuntingAction".into(),
                name: "PercentTrappingInterval".into(),
            },
            value: -0.8,
            local_context: Some(json!({"Component":{"Entity":HUNTING,"Component":"Action"}})),
            from_context: None,
            condition: None,
            scaling: None,
        }],
        fail_bonuses: Vec::new(),
    });
    catalog.artisan_recipes.insert(
        "MelvorBase:MakeFinal".into(),
        make_recipe(
            "MelvorBase:MakeFinal",
            &[("MelvorBase:Hide", 1)],
            &[("MelvorBase:Final", 1)],
            1_000.0,
        ),
    );
    if alt_craft {
        catalog.artisan_recipes.insert(
            "MelvorBase:CraftHide".into(),
            make_recipe(
                "MelvorBase:CraftHide",
                &[],
                &[("MelvorBase:Hide", 1)],
                10_000.0,
            ),
        );
    }
    for &(id, qty, ms) in trap_recipes {
        catalog.artisan_recipes.insert(
            id.into(),
            make_recipe(id, &[], &[("MelvorBase:Trap", qty)], ms),
        );
    }
    catalog.hunting_animals.insert(
        "MelvorBase:Boar".into(),
        HuntingAnimal {
            id: "MelvorBase:Boar".into(),
            display_name: "Boar".into(),
            icon: String::new(),
            location: String::new(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: Vec::new(),
            trap_type: Some("snare".into()),
            base_experience: 1.0,
            log_to_journal: false,
            base_journal_tracking_experience: 0.0,
            base_journal_trapping_experience: 0.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1_000.0,
            base_max_track_interval: 1_000.0,
            base_min_trap_interval: 10_000.0,
            base_max_trap_interval: 10_000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![ChanceItemQty {
                item_id: "MelvorBase:Hide".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            surveying_products: Vec::new(),
            rare_species: Vec::new(),
            base_rare_species_chance: 0.0,
            enable_trapless,
            trapless_bonuses: Vec::new(),
            trapless_requirements: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog
}

#[test]
fn nested_hunting_insufficient_banked_traps_not_priced_as_one_unit() {
    // 1. Unobtainable trap, Trapless available: 1 trap in bank cannot cover 10 hides.
    let sim = make_runner(hunting_catalog(true, false, &[]));
    let mut req = finite_req("MelvorBase:Final", 10);
    req.profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Trap", 1);
    let short_trap = run(&sim, &req);
    assert_eq!(short_trap.goal_completed_trials, Some(2));
    assert_eq!(short_trap.output_quantity, 10.0);
    assert!(
        find_node(&short_trap.root, "MelvorBase:Trap").is_none(),
        "1 banked trap must not select trapped Boar for 10 hides"
    );
    assert!(
        (short_trap.active_hours * 3600.0 - 140.0).abs() < 1e-3,
        "got {}s",
        short_trap.active_hours * 3600.0
    );

    // 10 traps in bank covers 10 hides -> selects trapped Boar (10*1s + 10*5s = 60s).
    req.profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Trap", 10);
    let enough_trap = run(&sim, &req);
    assert_eq!(enough_trap.goal_completed_trials, Some(2));
    assert!(find_node(&enough_trap.root, "MelvorBase:Trap").is_some());
    assert!(
        (enough_trap.active_hours * 3600.0 - 60.0).abs() < 1e-3,
        "got {}s",
        enough_trap.active_hours * 3600.0
    );

    // 5 hides + 5 traps covers 10 Final; 5 hides + 4 traps falls back to Trapless.
    req.profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Hide", 5);
    req.profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Trap", 5);
    let half_enough = run(&sim, &req);
    assert_eq!(half_enough.goal_completed_trials, Some(2));
    assert!(find_node(&half_enough.root, "MelvorBase:Trap").is_some());

    req.profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Trap", 4);
    let half_short = run(&sim, &req);
    assert_eq!(half_short.goal_completed_trials, Some(2));
    assert!(find_node(&half_short.root, "MelvorBase:Trap").is_none());

    // 2. Competing craft_hide when trapless is disabled and only 1 trap is banked.
    let sim_alt = make_runner(hunting_catalog(false, true, &[]));
    let mut req_alt = finite_req("MelvorBase:Final", 10);
    req_alt
        .profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Trap", 1);
    let alt_rep = run(&sim_alt, &req_alt);
    assert_eq!(alt_rep.goal_completed_trials, Some(2));
    assert!(
        find_node(&alt_rep.root, "MelvorBase:Hide")
            .unwrap()
            .source_id
            .ends_with("CraftHide"),
        "got {}",
        find_node(&alt_rep.root, "MelvorBase:Hide")
            .unwrap()
            .source_id
    );

    // 3. Obtainable expensive trap (10s each): 1 banked -> 90+50=140s vs 130s Trapless;
    //    5 banked -> 50+50=100s < 130s Trapless (total with 10s MakeFinal = 110s).
    let sim_craft_trap = make_runner(hunting_catalog(
        true,
        false,
        &[("MelvorBase:MakeTrap", 1, 10_000.0)],
    ));
    let mut req_ct = finite_req("MelvorBase:Final", 10);
    req_ct
        .profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Trap", 1);
    let ct_short = run(&sim_craft_trap, &req_ct);
    assert!(find_node(&ct_short.root, "MelvorBase:Trap").is_none());

    req_ct
        .profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Trap", 5);
    let ct_partial = run(&sim_craft_trap, &req_ct);
    assert!(find_node(&ct_partial.root, "MelvorBase:Trap").is_some());
    assert!(
        (ct_partial.active_hours * 3600.0 - 110.0).abs() < 1e-3,
        "got {}s",
        ct_partial.active_hours * 3600.0
    );

    // 4. Bulk vs single trap recipe selected for nested Hunting demand size.
    let sim_trap_choice = make_runner(hunting_catalog(
        true,
        false,
        &[
            ("MelvorBase:BulkTrap", 100, 5_000.0),
            ("MelvorBase:SingleTrap", 1, 1_000.0),
        ],
    ));
    let rep1 = run(&sim_trap_choice, &finite_req("MelvorBase:Final", 1));
    assert!(
        find_node(&rep1.root, "MelvorBase:Trap")
            .unwrap()
            .source_id
            .ends_with("SingleTrap")
    );
    let rep10 = run(&sim_trap_choice, &finite_req("MelvorBase:Final", 10));
    assert!(
        find_node(&rep10.root, "MelvorBase:Trap")
            .unwrap()
            .source_id
            .ends_with("BulkTrap")
    );
}

#[test]
fn affordable_vs_short_child_stock_and_pack_currency() {
    // A. Bank-only rare ingredient on a competing child recipe:
    //    FastWithRare needs 1 RareOre (0.5s), SlowPlain needs 0 inputs (2s).
    let mut cat_rare = GameCatalog::default();
    for id in ["MelvorBase:Final", "MelvorBase:Bar", "MelvorBase:RareOre"] {
        cat_rare.items.insert(id.into(), make_item(id));
    }
    for r in [
        make_recipe(
            "MelvorBase:MakeFinal",
            &[("MelvorBase:Bar", 1)],
            &[("MelvorBase:Final", 1)],
            1_000.0,
        ),
        make_recipe(
            "MelvorBase:FastWithRare",
            &[("MelvorBase:RareOre", 1)],
            &[("MelvorBase:Bar", 1)],
            500.0,
        ),
        make_recipe(
            "MelvorBase:SlowPlain",
            &[],
            &[("MelvorBase:Bar", 1)],
            2_000.0,
        ),
    ] {
        cat_rare.artisan_recipes.insert(r.id.clone(), r);
    }
    let sim_rare = make_runner(cat_rare);
    let mut req_rare = finite_req("MelvorBase:Final", 5);
    for (stock, self_supply, expected) in [
        (5, false, "FastWithRare"),
        (4, false, "SlowPlain"),
        (1, false, "SlowPlain"),
        (0, false, "SlowPlain"),
        (5, true, "SlowPlain"),
    ] {
        req_rare
            .profile
            .owned_pool
            .set_bank_quantity("MelvorBase:RareOre", stock);
        req_rare.self_supply_quantity = self_supply;
        let rep = run(&sim_rare, &req_rare);
        assert_eq!(rep.goal_completed_trials, Some(2), "stock={stock}");
        assert_eq!(rep.output_quantity, 5.0, "stock={stock}");
        assert!(
            find_node(&rep.root, "MelvorBase:Bar")
                .unwrap()
                .source_id
                .ends_with(expected),
            "stock={stock} self_supply={self_supply}: expected {expected}, got {}",
            find_node(&rep.root, "MelvorBase:Bar").unwrap().source_id
        );
    }

    // B. Multi-output shop pack (20 Salmon + 20 Lobster for 15,000 SlayerCoins):
    //    14,999 coins cannot buy 1 pack even for 1 Salmon (steady-state = 750 coins).
    let mut cat_pack = GameCatalog::default();
    add_currency(&mut cat_pack, SLAYER_COINS);
    for id in [
        "MelvorBase:Final",
        "MelvorBase:Salmon",
        "MelvorBase:Lobster",
    ] {
        cat_pack.items.insert(id.into(), make_item(id));
    }
    for r in [
        make_recipe(
            "MelvorBase:MakeFinal",
            &[("MelvorBase:Salmon", 1)],
            &[("MelvorBase:Final", 1)],
            1_000.0,
        ),
        make_recipe(
            "MelvorBase:CraftSalmon",
            &[],
            &[("MelvorBase:Salmon", 1)],
            2_000.0,
        ),
    ] {
        cat_pack.artisan_recipes.insert(r.id.clone(), r);
    }
    cat_pack.shop_purchases.insert(
        "MelvorBase:FoodPack".into(),
        ShopPurchase {
            id: "MelvorBase:FoodPack".into(),
            display_name: "Food Pack".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: vec![
                    ItemQty {
                        item_id: "MelvorBase:Salmon".into(),
                        quantity: 20,
                    },
                    ItemQty {
                        item_id: "MelvorBase:Lobster".into(),
                        quantity: 20,
                    },
                ],
                ..Default::default()
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![CurrencyQty {
                    currency_id: SLAYER_COINS.into(),
                    quantity: 15_000,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let sim_pack = make_runner(cat_pack);
    for (qty, coins, expected) in [
        (1, 15_000, "FoodPack"),
        (1, 14_999, "CraftSalmon"),
        (20, 15_000, "FoodPack"),
        (21, 15_000, "CraftSalmon"),
        (21, 30_000, "FoodPack"),
    ] {
        let mut req_pack = finite_req("MelvorBase:Final", qty);
        req_pack
            .profile
            .owned_pool
            .set_currency(SLAYER_COINS, coins);
        let rep = run(&sim_pack, &req_pack);
        assert_eq!(
            rep.goal_completed_trials,
            Some(2),
            "qty={qty} coins={coins}"
        );
        assert_eq!(rep.output_quantity, qty as f64, "qty={qty} coins={coins}");
        assert!(
            find_node(&rep.root, "MelvorBase:Salmon")
                .unwrap()
                .source_id
                .ends_with(expected),
            "qty={qty} coins={coins}: expected {expected}, got {}",
            find_node(&rep.root, "MelvorBase:Salmon").unwrap().source_id
        );
    }

    // C. Nested GP-funded shop purchase (fund_gp=true) with partial wallet:
    //    10 GP covers 1 unit, NOT 10 units (100 GP needed).
    let mut cat_gp = GameCatalog::default();
    add_currency(&mut cat_gp, GP);
    for id in ["MelvorBase:Final", "MelvorBase:Part"] {
        cat_gp.items.insert(id.into(), make_item(id));
    }
    for r in [
        make_recipe(
            "MelvorBase:MakeFinal",
            &[("MelvorBase:Part", 1)],
            &[("MelvorBase:Final", 1)],
            1_000.0,
        ),
        make_recipe(
            "MelvorBase:CraftPart",
            &[],
            &[("MelvorBase:Part", 1)],
            2_000.0,
        ),
    ] {
        cat_gp.artisan_recipes.insert(r.id.clone(), r);
    }
    cat_gp.shop_purchases.insert(
        "MelvorBase:BuyPart".into(),
        ShopPurchase {
            id: "MelvorBase:BuyPart".into(),
            display_name: "Buy Part".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Part".into(),
                    quantity: 1,
                }],
                ..Default::default()
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 10,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let sim_gp = make_runner(cat_gp);
    for (gp, expected) in [(100, "BuyPart"), (99, "CraftPart"), (10, "CraftPart")] {
        let mut req_gp = finite_req("MelvorBase:Final", 10);
        req_gp.fund_gp = true;
        req_gp.profile.owned_pool.set_currency(GP, gp);
        let rep = run(&sim_gp, &req_gp);
        assert_eq!(rep.goal_completed_trials, Some(2), "gp={gp}");
        assert!(
            find_node(&rep.root, "MelvorBase:Part")
                .unwrap()
                .source_id
                .ends_with(expected),
            "gp={gp}: expected {expected}, got {}",
            find_node(&rep.root, "MelvorBase:Part").unwrap().source_id
        );
    }

    // D. Partial grandchild bank stock switches child recipe (unless self_supply_quantity).
    let mut cat_gc = GameCatalog::default();
    for id in ["MelvorBase:Final", "MelvorBase:Mid", "MelvorBase:Ore"] {
        cat_gc.items.insert(id.into(), make_item(id));
    }
    cat_gc.mining_recipes.insert(
        "MelvorBase:MineOre".into(),
        make_mining("MelvorBase:MineOre", "MelvorBase:Ore", 1_000.0),
    );
    for r in [
        make_recipe(
            "MelvorBase:MakeFinal",
            &[("MelvorBase:Mid", 1)],
            &[("MelvorBase:Final", 1)],
            1_000.0,
        ),
        make_recipe(
            "MelvorBase:FastFromOre",
            &[("MelvorBase:Ore", 1)],
            &[("MelvorBase:Mid", 1)],
            600.0,
        ),
        make_recipe(
            "MelvorBase:SlowDirect",
            &[],
            &[("MelvorBase:Mid", 1)],
            1_000.0,
        ),
    ] {
        cat_gc.artisan_recipes.insert(r.id.clone(), r);
    }
    let sim_gc = make_runner(cat_gc);
    for (ore_bank, self_supply, expected) in [
        (0, false, "SlowDirect"),
        (3, false, "FastFromOre"),
        (3, true, "SlowDirect"),
    ] {
        let mut req_gc = finite_req("MelvorBase:Final", 4);
        req_gc
            .profile
            .owned_pool
            .set_bank_quantity("MelvorBase:Ore", ore_bank);
        req_gc.self_supply_quantity = self_supply;
        let rep = run(&sim_gc, &req_gc);
        assert!(
            find_node(&rep.root, "MelvorBase:Mid")
                .unwrap()
                .source_id
                .ends_with(expected),
            "ore={ore_bank} self_supply={self_supply}: got {}",
            find_node(&rep.root, "MelvorBase:Mid").unwrap().source_id
        );
    }
}

#[test]
fn multi_output_overrides_and_cycles_respected_in_finite_child_orders() {
    let mut catalog = GameCatalog::default();
    for id in [
        "MelvorBase:Final",
        "MelvorBase:Part",
        "MelvorBase:Byproduct",
    ] {
        catalog.items.insert(id.into(), make_item(id));
    }
    for r in [
        make_recipe(
            "MelvorBase:MakeFinal",
            &[("MelvorBase:Part", 1)],
            &[("MelvorBase:Final", 1)],
            1_000.0,
        ),
        // Multi-output bulk craft (10 Part + 5 Byproduct in 8s).
        make_recipe(
            "MelvorBase:MultiBulk",
            &[],
            &[("MelvorBase:Part", 10), ("MelvorBase:Byproduct", 5)],
            8_000.0,
        ),
        make_recipe(
            "MelvorBase:SinglePart",
            &[],
            &[("MelvorBase:Part", 1)],
            1_000.0,
        ),
        // Cyclic recipe that would loop Part <- Final.
        make_recipe(
            "MelvorBase:CyclicPart",
            &[("MelvorBase:Final", 1)],
            &[("MelvorBase:Part", 100)],
            100.0,
        ),
    ] {
        catalog.artisan_recipes.insert(r.id.clone(), r);
    }
    let sim = make_runner(catalog);

    // Multi-output switches cleanly across batch boundaries while ignoring cyclic source.
    for (qty, expected) in [(1, "SinglePart"), (9, "MultiBulk"), (11, "SinglePart")] {
        let rep = run(&sim, &finite_req("MelvorBase:Final", qty));
        let part = find_node(&rep.root, "MelvorBase:Part").unwrap();
        assert!(
            part.source_id.ends_with(expected),
            "qty={qty}: expected {expected}, got {}",
            part.source_id
        );
    }

    // Path-qualified override pinning MultiBulk at qty=1 is respected.
    let mut path_ov = finite_req("MelvorBase:Final", 1);
    path_ov.node_overrides.insert(
        "MelvorBase:Final/MelvorBase:Part".into(),
        ChainNodeOverride {
            source_id: Some("recipe:MelvorBase:Smithing:MelvorBase:MultiBulk".into()),
            ..Default::default()
        },
    );
    let rep_ov = run(&sim, &path_ov);
    assert!(
        find_node(&rep_ov.root, "MelvorBase:Part")
            .unwrap()
            .source_id
            .ends_with("MultiBulk")
    );

    // Profile preferred_sources pinning MultiBulk at qty=1 is respected.
    let mut pref = finite_req("MelvorBase:Final", 1);
    pref.profile.preferred_sources.insert(
        "MelvorBase:Part".into(),
        "recipe:MelvorBase:Smithing:MelvorBase:MultiBulk".into(),
    );
    let rep_pref = run(&sim, &pref);
    assert!(
        find_node(&rep_pref.root, "MelvorBase:Part")
            .unwrap()
            .source_id
            .ends_with("MultiBulk")
    );
}

#[test]
fn competing_parents_at_different_child_demands_and_skill_action_root() {
    use mi2_sim::skills::SkillActionTarget;

    // 1. Two competing parent recipes demanding different child quantities (10 vs 20)
    //    must not cross-contaminate memo entries for a limited-shop child (10 remaining).
    let mut catalog = GameCatalog::default();
    add_currency(&mut catalog, GP);
    for id in ["MelvorBase:Final", "MelvorBase:Part"] {
        catalog.items.insert(id.into(), make_item(id));
    }
    for r in [
        make_recipe(
            "MelvorBase:UseOne",
            &[("MelvorBase:Part", 1)],
            &[("MelvorBase:Final", 1)],
            1_000.0,
        ),
        make_recipe(
            "MelvorBase:UseTwo",
            &[("MelvorBase:Part", 2)],
            &[("MelvorBase:Final", 1)],
            500.0,
        ),
        make_recipe(
            "MelvorBase:SlowPart",
            &[],
            &[("MelvorBase:Part", 1)],
            5_000.0,
        ),
    ] {
        catalog.artisan_recipes.insert(r.id.clone(), r);
    }
    catalog.shop_purchases.insert(
        "MelvorBase:TenShop".into(),
        ShopPurchase {
            id: "MelvorBase:TenShop".into(),
            display_name: "Ten Shop".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Part".into(),
                    quantity: 1,
                }],
                ..Default::default()
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 1,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 10,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let sim = make_runner(catalog);
    let mut req = finite_req("MelvorBase:Final", 10);
    req.fund_gp = true;
    req.profile.owned_pool.set_currency(GP, 100);
    let rep = run(&sim, &req);
    assert_eq!(rep.goal_completed_trials, Some(2));
    assert!(
        rep.root.source_id.ends_with("UseOne"),
        "expected UseOne (10 parts fit in TenShop), got {}",
        rep.root.source_id
    );
    assert!(
        find_node(&rep.root, "MelvorBase:Part")
            .unwrap()
            .source_id
            .ends_with("TenShop")
    );
    // At qty=5, UseTwo needs 10 parts (also fits in TenShop) and finishes in 2.5s < 5s!
    req.mode = CalcMode::TargetQuantity(5);
    let rep5 = run(&sim, &req);
    assert_eq!(rep5.goal_completed_trials, Some(2));
    assert!(
        rep5.root.source_id.ends_with("UseTwo"),
        "expected UseTwo at qty=5, got {}",
        rep5.root.source_id
    );

    // 2. Direct SkillAction root still routes finite child demand to single vs bulk.
    let mut cat_act = GameCatalog::default();
    for id in ["MelvorBase:Final", "MelvorBase:Part"] {
        cat_act.items.insert(id.into(), make_item(id));
    }
    for r in [
        make_recipe(
            "MelvorBase:MakeFinal",
            &[("MelvorBase:Part", 1)],
            &[("MelvorBase:Final", 1)],
            1_000.0,
        ),
        make_recipe(
            "MelvorBase:BulkPart",
            &[],
            &[("MelvorBase:Part", 100)],
            5_000.0,
        ),
        make_recipe(
            "MelvorBase:SinglePart",
            &[],
            &[("MelvorBase:Part", 1)],
            1_000.0,
        ),
    ] {
        cat_act.artisan_recipes.insert(r.id.clone(), r);
    }
    let sim_act = make_runner(cat_act);
    for (qty, expected) in [(1, "SinglePart"), (100, "BulkPart")] {
        let mut act_req = finite_req("MelvorBase:Final", qty);
        act_req.target = ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: SMITHING.into(),
            recipe_id: "MelvorBase:MakeFinal".into(),
            alternative_reward_mode_id: None,
        });
        let r = run(&sim_act, &act_req);
        assert!(
            find_node(&r.root, "MelvorBase:Part")
                .unwrap()
                .source_id
                .ends_with(expected),
            "SkillAction qty={qty}: expected {expected}"
        );
    }
}

#[test]
fn two_tier_hunting_chain_respects_limited_shop_on_inner_trap() {
    let mut catalog = hunting_catalog(false, false, &[]);
    add_currency(&mut catalog, GP);
    for id in ["MelvorBase:Silk", "MelvorBase:FortifiedTrap"] {
        catalog.items.insert(id.into(), make_item(id));
    }
    catalog
        .items
        .get_mut("MelvorBase:FortifiedTrap")
        .unwrap()
        .capabilities
        .hunting_trap = Some(HuntingTrapCapability {
        trap_type: "pitfall".into(),
        trap_bonuses: vec![],
        fail_bonuses: vec![],
    });
    // Final <- Silk <- Spider(FortifiedTrap) <- Hide <- Boar(Trap) <- LimitedShop(2) vs CraftTrap(1s)
    catalog.artisan_recipes.insert(
        "MelvorBase:MakeFinal".into(),
        make_recipe(
            "MelvorBase:MakeFinal",
            &[("MelvorBase:Silk", 1)],
            &[("MelvorBase:Final", 1)],
            1_000.0,
        ),
    );
    catalog.artisan_recipes.insert(
        "MelvorBase:MakeFortified".into(),
        make_recipe(
            "MelvorBase:MakeFortified",
            &[("MelvorBase:Hide", 1)],
            &[("MelvorBase:FortifiedTrap", 1)],
            1_000.0,
        ),
    );
    catalog.artisan_recipes.insert(
        "MelvorBase:CraftTrap".into(),
        make_recipe(
            "MelvorBase:CraftTrap",
            &[],
            &[("MelvorBase:Trap", 1)],
            1_000.0,
        ),
    );
    catalog.shop_purchases.insert(
        "MelvorBase:TwoTraps".into(),
        ShopPurchase {
            id: "MelvorBase:TwoTraps".into(),
            display_name: "Two Traps".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: "MelvorBase:Trap".into(),
                    quantity: 1,
                }],
                ..Default::default()
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 1,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 2,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    let mut spider = catalog.hunting_animals["MelvorBase:Boar"].clone();
    spider.id = "MelvorBase:Spider".into();
    spider.display_name = "Spider".into();
    spider.trap_type = Some("pitfall".into());
    spider.products = vec![ChanceItemQty {
        item_id: "MelvorBase:Silk".into(),
        quantity: 1,
        chance: 1.0,
        is_collectable: false,
    }];
    catalog.hunting_animals.insert(spider.id.clone(), spider);
    let sim = make_runner(catalog);

    let mut req = finite_req("MelvorBase:Final", 2);
    req.fund_gp = true;
    req.profile.owned_pool.set_currency(GP, 100);
    let rep2 = run(&sim, &req);
    assert_eq!(rep2.goal_completed_trials, Some(2));
    assert!(
        find_node(&rep2.root, "MelvorBase:Trap")
            .unwrap()
            .source_id
            .ends_with("TwoTraps")
    );

    req.mode = CalcMode::TargetQuantity(5);
    let rep5 = run(&sim, &req);
    assert_eq!(rep5.goal_completed_trials, Some(2));
    assert_eq!(rep5.output_quantity, 5.0);
    assert!(
        find_node(&rep5.root, "MelvorBase:Trap")
            .unwrap()
            .source_id
            .ends_with("CraftTrap"),
        "got {}",
        find_node(&rep5.root, "MelvorBase:Trap").unwrap().source_id
    );
}

#[test]
fn diamond_dag_finite_memo_stays_fast_and_exact() {
    let mut catalog = GameCatalog::default();
    let depth = 10usize;
    for i in 0..=depth {
        let id = format!("MelvorBase:L{i}");
        catalog.items.insert(id.clone(), make_item(&id));
    }
    for i in 0..depth {
        let cur = format!("MelvorBase:L{i}");
        let next = format!("MelvorBase:L{}", i + 1);
        catalog.artisan_recipes.insert(
            format!("MelvorBase:One_{i}"),
            make_recipe(
                &format!("MelvorBase:One_{i}"),
                &[(&next, 1)],
                &[(&cur, 1)],
                1_000.0,
            ),
        );
        catalog.artisan_recipes.insert(
            format!("MelvorBase:Two_{i}"),
            make_recipe(
                &format!("MelvorBase:Two_{i}"),
                &[(&next, 2)],
                &[(&cur, 1)],
                900.0,
            ),
        );
    }
    let leaf = format!("MelvorBase:L{depth}");
    catalog.artisan_recipes.insert(
        "MelvorBase:BulkLeaf".into(),
        make_recipe("MelvorBase:BulkLeaf", &[], &[(&leaf, 100)], 5_000.0),
    );
    catalog.artisan_recipes.insert(
        "MelvorBase:SingleLeaf".into(),
        make_recipe("MelvorBase:SingleLeaf", &[], &[(&leaf, 1)], 1_000.0),
    );
    let sim = make_runner(catalog);

    let rep1 = run(&sim, &finite_req("MelvorBase:L0", 1));
    assert_eq!(rep1.goal_completed_trials, Some(2));
    assert!(
        find_node(&rep1.root, &leaf)
            .unwrap()
            .source_id
            .ends_with("SingleLeaf")
    );

    let rep100 = run(&sim, &finite_req("MelvorBase:L0", 100));
    assert_eq!(rep100.goal_completed_trials, Some(2));
    assert!(
        find_node(&rep100.root, &leaf)
            .unwrap()
            .source_id
            .ends_with("BulkLeaf")
    );
}
