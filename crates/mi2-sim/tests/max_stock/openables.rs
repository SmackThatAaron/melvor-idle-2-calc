use super::*;
use mi2_data::{OpenableCapability, WeightedItemDrop};

fn open(contents: OpenableCapability, target: u64, trials: usize) -> ChainSimulationReport {
    let mut catalog = GameCatalog::default();
    let mut nests = item(SEED_BOX);
    nests.capabilities.openable = Some(contents);
    catalog.items.insert(SEED_BOX.into(), nests);
    catalog.items.insert(SEED.into(), item(SEED));
    catalog.items.insert(CROP.into(), item(CROP));
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let mut profile = PlayerProfile::default();
    profile
        .owned_pool
        .bank_quantities
        .insert(SEED_BOX.into(), 1_000_000);
    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: SEED.into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(target);
    req.stage1_trials = trials;
    req.stage2_trials = trials;
    req.use_bank_for_submaterials = true;
    SimRunner::new(Arc::new(catalog), profile)
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap()
}

#[test]
fn final_pack_does_not_sell_its_surplus_twice() {
    let mut seeds = item_qty(SEED);
    seeds.quantity = 5;
    let r = open(
        OpenableCapability {
            always_drops: vec![seeds, item_qty(CROP)],
            drop_table: vec![],
            requirements: vec![],
        },
        7,
        4,
    );
    assert_eq!(r.output_quantity, 10.);
    assert_eq!(r.output_gp, 100.);
    assert_eq!(r.root.actions_completed, 2.);
    assert_eq!(r.byproduct_gp, 20.);
    assert_eq!(r.net_surplus_byproducts.get(CROP), Some(&2.));
    assert!(!r.net_surplus_byproducts.contains_key(SEED));
}

#[test]
fn rare_seed_orders_can_take_over_500_nests_per_seed() {
    // The installed Chamomile Seed rate is one in 1,185 per Eagle Nest.
    let row = |id: &str, weight| WeightedItemDrop {
        item_id: id.into(),
        min_quantity: 1,
        max_quantity: 1,
        weight,
    };
    let r = open(
        OpenableCapability {
            always_drops: vec![],
            drop_table: vec![row(CROP, 1184.), row(SEED, 1.)],
            requirements: vec![],
        },
        40,
        64,
    );
    assert_eq!(r.goal_completed_trials, Some(64));
    assert_eq!(r.output_quantity, 40.);
    let opened = r.root.actions_completed;
    let expected = 40. * 1185.;
    assert!(
        (opened - expected).abs() < 0.1 * expected,
        "{opened} vs {expected}"
    );
    assert_eq!(child(&r.root, SEED_BOX).qty_from_bank, opened);
    assert_eq!(r.net_surplus_byproducts[CROP], opened - 40.);
}
