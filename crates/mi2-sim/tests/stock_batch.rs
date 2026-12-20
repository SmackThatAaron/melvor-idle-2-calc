use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::PlayerProfile;
use mi2_data::{
    ArtisanRecipe, ChanceItemQty, CostBundle, CurrencyQty, GameCatalog, Item, ItemCapabilities,
    ItemQty,
};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainSimulationReport, ChainTarget, NodeReport};
use mi2_sim::runner::{SimJobToken, SimRunner};
use std::sync::Arc;

const SMITHING: &str = "MelvorBase:Smithing";
const FLOUR: &str = "MelvorBase:Flour";
const TOMATO: &str = "MelvorBase:Tomato";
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

fn sandwich(flour: u64, yield_chance: f64, preview: usize, trials: usize) -> ChainSimulationReport {
    let mut cat = GameCatalog::default();
    for id in [FLOUR, TOMATO, BREAD, MEAL, "Crumbs"] {
        cat.items.insert(id.into(), item(id));
    }
    let mut bake = recipe("Bake", &[FLOUR], &[BREAD, "Crumbs"]);
    bake.products[0].quantity = 3;
    bake.products[0].chance = yield_chance;
    bake.products[1].chance = 0.37;
    cat.artisan_recipes.insert(bake.id.clone(), bake);
    let mut assemble = recipe("Assemble", &[BREAD, TOMATO], &[MEAL]);
    assemble.ingredients.items[0].quantity = 2;
    assemble.products[0].quantity = 4;
    assemble.ingredients.currencies.push(CurrencyQty {
        currency_id: "MelvorBase:GoldPieces".into(),
        quantity: 1,
    });
    cat.artisan_recipes.insert(assemble.id.clone(), assemble);
    let mut profile = PlayerProfile::default();
    for (id, qty) in [(BREAD, 5), (TOMATO, 8000), (FLOUR, flour)] {
        profile.owned_pool.set_bank_quantity(id, qty);
    }
    profile
        .owned_pool
        .set_currency("MelvorBase:GoldPieces", 10000);
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let runner = SimRunner::new(Arc::new(cat), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: MEAL.into(),
        },
    );
    req.mode = CalcMode::MaxFromStock;
    req.seed = 0x4D49_325F_4348_4149;
    req.stage1_trials = preview;
    req.stage2_trials = trials;
    runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap()
}

fn child<'a>(node: &'a NodeReport, id: &str) -> &'a NodeReport {
    node.children.iter().find(|n| n.item_id == id).unwrap()
}

#[test]
fn sandwich_batch_stops_one_slice_short() {
    let start = std::time::Instant::now();
    let r = sandwich(2000, 1., 2, 2);
    eprintln!("Two-stage sandwich simulation took {:?}", start.elapsed());

    // 5 banked slices + 2,000 bakes of 3 slices pay for 3,002 actions.
    assert_eq!(r.output_quantity, 12008.);
    assert_eq!(r.root.actions_completed, 3002.);
    assert_eq!(r.root.qty_demanded, 12008.);
    assert_eq!(r.direct_gp, 3002.);
    assert_eq!(r.banked_gp, 50070.);
    assert_eq!(child(&r.root, TOMATO).qty_from_bank, 3002.);
    let bread = child(&r.root, BREAD);
    assert_eq!(bread.qty_demanded, 6004.);
    assert_eq!(bread.qty_from_bank, 5.);
    assert_eq!(bread.actions_completed, 2000.);
    assert_eq!(child(bread, FLOUR).qty_from_bank, 2000.);
    // Mean of the two seeded trials before changing the probe order.
    assert_eq!(bread.byproducts_produced["Crumbs"], 754.5);
}

#[test]
fn preview_changes_probe_order_without_reusing_yields_or_leftovers() {
    for chance in [1., 0.72] {
        let cold = sandwich(320, chance, 64, 64);
        let warm = sandwich(320, chance, 4, 64);
        assert_eq!(warm.trials_completed, 64);
        assert!(warm.root.actions_completed > 64.);
        assert_eq!(warm, cold);
    }
}

#[test]
fn one_attempt_preserves_whole_payments_and_explains_missing_drops() {
    for probability in [1., 0.5, 0.00000001] {
        let mut cat = GameCatalog::default();
        for id in [FLOUR, BREAD] {
            cat.items.insert(id.into(), item(id));
        }
        let mut bake = recipe("Bake", &[FLOUR], &[BREAD]);
        bake.products[0].chance = probability;
        cat.artisan_recipes.insert(bake.id.clone(), bake);
        cat.acquisition_index = AcquisitionIndex::build(&cat);
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_bank_quantity(FLOUR, 1);
        let runner = SimRunner::new(Arc::new(cat), profile.clone());
        let mut req = ChainRequest::new(
            profile,
            ChainTarget::Item {
                item_id: BREAD.into(),
            },
        );
        req.mode = CalcMode::MaxFromStock;
        req.stage1_trials = 6;
        req.stage2_trials = 30;
        let r = runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .unwrap();
        assert_eq!(r.root.actions_completed, 1.);
        assert_eq!(child(&r.root, FLOUR).qty_from_bank, 1.);
        assert_eq!(r.root.qty_produced, r.output_quantity);
        assert_eq!(r.banked_gp, 10.);
        assert!(r.active_hours > 0.);
        let delivered = (r.output_quantity * 30.).round() as u64;
        if probability == 1. {
            assert_eq!(delivered, 30);
            assert!(r.warnings.is_empty());
        } else {
            if probability == 0.5 {
                assert!((1..30).contains(&delivered));
            } else {
                assert_eq!(delivered, 0);
            }
            let expected = format!("{} of 30 trials produced no", 30 - delivered);
            assert!(
                r.warnings.iter().any(|w| w.contains(&expected)),
                "{:?}",
                r.warnings
            );
            assert!(
                !r.warnings
                    .iter()
                    .any(|w| w.contains("could not complete a batch"))
            );
        }
    }
}

#[test]
fn cooking_replays_level_ups_and_potion_expiry_at_the_original_action() {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
    use mi2_data::{
        ComponentModifier, CookingRecipe, ModifierBundle, StatKey, ToolbeltCapability,
        ToolbeltSlot, TypedData,
    };
    use serde_json::json;
    const COOK: &str = "MelvorBase:Cooking";
    const SLOT: &str = "MelvorBase:CookingPotionSlot";
    const POT: &str = "MelvorBase:CookingPotionI";
    let mut cat = GameCatalog::default();
    for id in [FLOUR, BREAD, MEAL] {
        cat.items.insert(id.into(), item(id));
    }
    cat.artisan_recipes
        .insert("Bake".into(), recipe("Bake", &[FLOUR], &[BREAD]));
    let meal = recipe("Assemble", &[BREAD], &[MEAL]);
    cat.cooking_recipes.insert(
        meal.id.clone(),
        CookingRecipe {
            id: meal.id,
            display_name: meal.display_name,
            icon: meal.icon,
            category: None,
            subcategory: None,
            base_experience: 120.,
            base_interval: 2000.,
            difficulty: 40.,
            ingredients: meal.ingredients,
            products: meal.products,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    cat.toolbelt_slots.insert(
        SLOT.into(),
        ToolbeltSlot {
            id: SLOT.into(),
            display_name: SLOT.into(),
            skill_id: Some(COOK.into()),
            fits_type: "MelvorBase:Potion".into(),
            unlock_requirements: vec![],
        },
    );
    let mut potion = item(POT);
    potion.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: SLOT.into(),
        requirements: vec![],
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:CookRecipe".into(),
            data: json!({}),
        }],
        bonuses: Some(ModifierBundle {
            global: vec![],
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:CookingAction".into(),
                    name: "PercentInterval".into(),
                },
                value: -0.5,
                local_context: Some(json!({"Component":{"Entity":COOK, "Component":"Action"}})),
                from_context: None,
                condition: None,
                scaling: None,
            }],
            combat_effect: vec![],
        }),
    });
    cat.items.insert(POT.into(), potion);
    cat.acquisition_index = AcquisitionIndex::build(&cat);
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_bank_quantity(FLOUR, 96);
    profile.owned_pool.set_bank_quantity(BREAD, 3);
    profile.owned_pool.set_bank_quantity(POT, 10);
    profile
        .skill_loadouts
        .entry(COOK.into())
        .or_default()
        .potion = Some(ConsumableSlotConfig::new(POT, DepletionMode::Deplete));
    let sim = SimRunner::new(Arc::new(cat), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: MEAL.into(),
        },
    );
    req.mode = CalcMode::MaxFromStock;
    req.stage1_trials = 16;
    req.stage2_trials = 16;
    let run = |req: &ChainRequest| {
        sim.run_chain_two_stage(req, &SimJobToken::new(), |_| {})
            .unwrap()
    };
    let cold = run(&req);
    req.stage1_trials = 2;
    let warm = run(&req);
    assert_eq!(cold, warm);
    // 3 banked slices + 96 made. A failed cook spends a slice too.
    assert_eq!(warm.root.actions_completed, 99.);
    assert!(warm.output_quantity > 0. && warm.output_quantity < 99.);
    assert_eq!(warm.root.consumables[0].total_consumed, 10.);
    assert!((warm.root.active_hours * 3600. - 188.).abs() < 1e-6);
    assert!((warm.active_hours * 3600. - 284.).abs() < 1e-6);
    assert_eq!(warm.xp_by_skill[COOK], warm.output_quantity * 120.);
}
