use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::{AfkSchedule, PlayerProfile};
use mi2_data::{
    ArtisanRecipe, ChanceItemQty, CostBundle, Currency, CurrencyQty, GameCatalog, Item,
    ItemCapabilities, ItemQty, ShopProvides, ShopPurchase,
};
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::planner::ledger::Ledger;
use mi2_sim::runner::{SimJobToken, SimRunner};
use std::sync::Arc;

const SALMON: &str = "MelvorBase:Salmon";
const LOBSTER: &str = "MelvorBase:Lobster";
const PACK: &str = "MelvorBase:BasicFoodResupply";
const COINS: &str = "MelvorBase:SlayerCoins";
const GOLD: &str = "MelvorBase:GoldPieces";

// Already unlocked. A synthetic recipe needs one of each fish per action.
fn fixture() -> Arc<GameCatalog> {
    let ingredients = &[(SALMON, 1), (LOBSTER, 1)];
    let mut catalog = GameCatalog::default();
    for id in [SALMON, LOBSTER, "Bundle"] {
        catalog.items.insert(
            id.into(),
            Item {
                id: id.into(),
                display_name: id.into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: GOLD.into(),
                    quantity: 1,
                },
                capabilities: ItemCapabilities::default(),
                bank_tags: Vec::new(),
                ignore_completion: false,
            },
        );
    }
    catalog.artisan_recipes.insert(
        "Craft".into(),
        ArtisanRecipe {
            id: "Craft".into(),
            skill_id: "MelvorBase:Smithing".into(),
            display_name: "Make bundle".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 20.0,
            base_interval: 1_000.0,
            steps: 1,
            ingredients: CostBundle {
                items: ingredients
                    .iter()
                    .map(|&(id, quantity)| ItemQty {
                        item_id: id.into(),
                        quantity,
                    })
                    .collect(),
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: "Bundle".into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );
    catalog.currencies.insert(
        COINS.into(),
        Currency {
            id: COINS.into(),
            display_name: COINS.into(),
            display_name_short: COINS.into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    catalog.shop_purchases.insert(
        PACK.into(),
        ShopPurchase {
            id: PACK.into(),
            display_name: PACK.into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: [SALMON, LOBSTER]
                    .map(|id| ItemQty {
                        item_id: id.into(),
                        quantity: 20,
                    })
                    .into(),
                ..Default::default()
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: COINS.into(),
                    quantity: 15000,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    Arc::new(catalog)
}
fn request(profile: PlayerProfile, count: u64) -> ChainRequest {
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: "Bundle".into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(count);
    req.stage1_trials = 2;
    req.stage2_trials = 2;
    req
}

fn compare_resupply(
    container: bool,
    salmon: i64,
    lobster: bool,
    keep: Option<&str>,
    count: u64,
) -> (f64, f64) {
    let mut catalog = Arc::unwrap_or_clone(fixture());
    catalog
        .artisan_recipes
        .get_mut("Craft")
        .unwrap()
        .ingredients
        .items
        .truncate(1);
    catalog.items.get_mut(LOBSTER).unwrap().sells_for.quantity = 50;
    let mut pack = catalog.shop_purchases.remove(PACK).unwrap();
    let cost = &mut pack.costs.currencies[0];
    cost.currency_id = GOLD.into();
    cost.quantity = 2;
    pack.provides.items.truncate(1);
    pack.provides.items[0].quantity = 1;
    let mut single = pack.clone();
    single.id = "Single".into();
    catalog.shop_purchases.insert(single.id.clone(), single);
    pack.costs.currencies[0].quantity = 10;
    // The express counter sells individual fish immediately. Earning a
    // voucher for the bundle takes one second per purchase.
    let mut ticket = catalog.items[SALMON].clone();
    ticket.id = "Voucher".into();
    ticket.sells_for.quantity = 0;
    catalog.items.insert(ticket.id.clone(), ticket);
    let mut earn = catalog.artisan_recipes["Craft"].clone();
    earn.id = "Earn".into();
    earn.ingredients.items.clear();
    earn.products[0].item_id = "Voucher".into();
    catalog.artisan_recipes.insert(earn.id.clone(), earn);
    pack.costs.items.push(ItemQty {
        item_id: "Voucher".into(),
        quantity: 1,
    });
    pack.provides.items[0].quantity = salmon;
    if container {
        let mut item = catalog.items[SALMON].clone();
        item.id = "Crate".into();
        item.capabilities.openable = Some(mi2_data::OpenableCapability {
            always_drops: std::mem::take(&mut pack.provides.items),
            drop_table: if lobster {
                vec![mi2_data::WeightedItemDrop {
                    item_id: LOBSTER.into(),
                    weight: 1.,
                    min_quantity: 1,
                    max_quantity: 1,
                }]
            } else {
                vec![]
            },
            requirements: vec![],
        });
        catalog.items.insert(item.id.clone(), item);
        pack.provides.items.push(ItemQty {
            item_id: "Crate".into(),
            quantity: 1,
        });
    } else if lobster {
        pack.provides.items.push(ItemQty {
            item_id: LOBSTER.into(),
            quantity: 1,
        });
    }
    catalog.shop_purchases.insert(PACK.into(), pack);
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let mut req = request(PlayerProfile::default(), count);
    req.objective = ObjectiveMetric::TrueNetGpPerHr;
    req.profile.owned_pool.set_currency(GOLD, 1000);
    if let Some(item) = keep {
        req.keep_byproducts.insert(item.into());
    }
    let sim = SimRunner::new(Arc::new(catalog), req.profile.clone());
    let report = sim
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(report.output_quantity, count as f64);
    assert_eq!(report.root.surplus_gp, 0.);
    assert_eq!(report.root.children[0].surplus_gp, report.byproduct_gp);
    (report.byproduct_gp, report.true_net_gp_per_hr.round())
}

#[test]
fn money_compares_the_other_outputs_of_a_purchase() {
    assert_eq!(compare_resupply(false, 1, true, None, 3), (150., 73800.));
    assert_eq!(
        compare_resupply(false, 1, true, Some(LOBSTER), 3),
        (0., -3600.)
    );
}

#[test]
fn money_compares_weighted_loot_from_an_opened_crate() {
    assert_eq!(compare_resupply(true, 1, true, None, 3), (150., 73800.));
    assert_eq!(
        compare_resupply(true, 1, true, Some(LOBSTER), 3),
        (0., -3600.)
    );
}

#[test]
fn money_counts_only_unspent_salmon_in_the_last_pack() {
    for opened in [false, true] {
        assert_eq!(compare_resupply(opened, 20, false, None, 1), (19., 18000.));
        assert_eq!(
            compare_resupply(opened, 20, false, Some(SALMON), 1),
            (0., -3600.)
        );
        assert_eq!(compare_resupply(opened, 20, false, None, 21), (19., 3130.));
    }
}

#[test]
fn money_does_not_sell_the_lobster_spent_on_the_same_recipe() {
    let mut catalog = Arc::unwrap_or_clone(fixture());
    catalog.items.get_mut(LOBSTER).unwrap().sells_for.quantity = 50;
    let pack = catalog.shop_purchases.get_mut(PACK).unwrap();
    for fish in &mut pack.provides.items {
        fish.quantity = 1;
    }
    pack.costs.currencies[0].currency_id = GOLD.into();
    pack.costs.currencies[0].quantity = 10;
    let pair = pack.clone();
    // Try both orderings for the fastest-time tie. Neither a fictitious
    // surplus nor the first ID in the index can decide the cheapest bill.
    for (prefix, cost, bill) in [
        ("Single", 10, 4.),
        ("Single", 3, 3.),
        ("Express", 10, 4.),
        ("Express", 3, 3.),
    ] {
        let mut catalog = catalog.clone();
        for kind in [SALMON, LOBSTER] {
            let mut single = pair.clone();
            single.id = format!("{prefix}{kind}");
            single.costs.currencies[0].quantity = 2;
            single.provides.items.retain(|i| i.item_id == kind);
            catalog.shop_purchases.insert(single.id.clone(), single);
        }
        catalog
            .shop_purchases
            .get_mut(PACK)
            .unwrap()
            .costs
            .currencies[0]
            .quantity = cost;
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);
        let sim = SimRunner::new(Arc::new(catalog), PlayerProfile::default());
        for sale in ["default", "keep", "sell_item", "sell_step"] {
            let mut req = request(PlayerProfile::default(), 3);
            req.objective = ObjectiveMetric::TrueNetGpPerHr;
            req.profile.owned_pool.set_currency(GOLD, 1000);
            match sale {
                "keep" => req.keep_byproducts.extend([SALMON.into(), LOBSTER.into()]),
                "sell_item" | "sell_step" => {
                    for fish in [SALMON, LOBSTER] {
                        let key = if sale == "sell_item" {
                            fish.to_string()
                        } else {
                            format!("Bundle/{fish}")
                        };
                        req.node_overrides.entry(key).or_default().keep_byproduct = Some(false);
                    }
                }
                _ => {}
            }
            let r = sim
                .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
                .unwrap();
            assert_eq!(r.output_quantity, 3.);
            assert_eq!(r.byproduct_gp, 0.);
            assert_eq!(r.direct_gp, 3. * bill, "{prefix}, pack cost {cost}, {sale}");
        }
    }
}

#[test]
fn one_producers_keep_override_does_not_hide_another_producers_sale() {
    let mut c = Arc::unwrap_or_clone(fixture());
    let mut extra = c.items[SALMON].clone();
    extra.id = "Extra".into();
    c.items.insert(extra.id.clone(), extra);
    let base = c.shop_purchases.remove(PACK).unwrap();
    for fish in [SALMON, LOBSTER] {
        let mut purchase = base.clone();
        purchase.id = format!("Supply{fish}");
        purchase.provides.items = [fish, "Extra"]
            .map(|id| ItemQty {
                item_id: id.into(),
                quantity: 1,
            })
            .into();
        purchase.costs.currencies.clear();
        c.shop_purchases.insert(purchase.id.clone(), purchase);
    }
    c.acquisition_index = AcquisitionIndex::build(&c);
    let mut req = request(PlayerProfile::default(), 3);
    req.node_overrides
        .entry(format!("Bundle/{SALMON}"))
        .or_default()
        .keep_byproduct = Some(true);
    let sim = SimRunner::new(Arc::new(c), req.profile.clone());
    let r = sim
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(r.output_quantity, 3.);
    assert_eq!(r.net_surplus_byproducts["Extra"], 6.);
    assert_eq!(r.byproduct_gp, 3.);
    for child in &r.root.children {
        assert_eq!(
            child.surplus_gp,
            if child.item_id == SALMON { 0. } else { 3. }
        );
    }
}

#[test]
fn finite_chain_shares_one_paid_pack() {
    let sim = SimRunner::new(fixture(), PlayerProfile::default());
    let mut req = request(PlayerProfile::default(), 20);
    req.profile.owned_pool.set_currency(COINS, 15000);
    let report = sim
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(report.output_quantity, 20.);
    assert_eq!(
        report
            .root
            .children
            .iter()
            .map(|n| n.actions_completed)
            .sum::<f64>(),
        1.
    );
    req.profile.owned_pool.set_currency(COINS, 14999);
    let short = sim
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(short.output_quantity, 0.);
}

#[test]
fn planner_prep_keeps_both_outputs_and_spends_leftovers_once() {
    let catalog = fixture();
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_currency(COINS, 15000);
    let mut ledger = Ledger::new(profile, AfkSchedule::Continuous);
    for (count, total) in [(7, 7), (13, 20)] {
        let req = request(ledger.profile.clone(), count);
        let out = ledger
            .apply_chain(&catalog, &req, None, 12, &SimJobToken::new())
            .unwrap();
        assert!(out.complete, "{out:?}");
        assert_eq!(ledger.profile.shop_purchases[PACK], 1);
        assert_eq!(ledger.profile.owned_pool.currency(COINS), 0);
        assert_eq!(ledger.profile.owned_pool.bank_quantity("Bundle"), total);
        for fish in [SALMON, LOBSTER] {
            assert_eq!(ledger.profile.owned_pool.bank_quantity(fish), 20 - total);
        }
    }
}

#[test]
fn planner_mixed_bank_and_prior_purchases() {
    let catalog = fixture();
    let mut profile = PlayerProfile::default();
    profile.set_shop_purchase(PACK, 4);
    profile.owned_pool.set_currency(COINS, 30009);
    profile.owned_pool.set_currency(GOLD, 71);
    profile.owned_pool.set_bank_quantity(SALMON, 12);
    profile.owned_pool.set_bank_quantity(LOBSTER, 3);
    let mut ledger = Ledger::new(profile, AfkSchedule::Continuous);
    let req = request(ledger.profile.clone(), 25);
    let out = ledger
        .apply_chain(&catalog, &req, None, 12, &SimJobToken::new())
        .unwrap();
    assert!(out.complete, "{out:?}");
    assert_eq!(ledger.profile.shop_purchases[PACK], 6);
    let bank = &ledger.profile.owned_pool;
    assert_eq!(bank.currency(COINS), 9);
    assert_eq!(bank.currency(GOLD), 71);
    assert_eq!(bank.bank_quantity(SALMON), 27);
    assert_eq!(bank.bank_quantity(LOBSTER), 18);
    assert_eq!(bank.bank_quantity("Bundle"), 25);
}

#[test]
fn planner_rejects_unfunded_pack_without_crediting_either_fish() {
    let catalog = fixture();
    let mut profile = PlayerProfile::default();
    profile.owned_pool.set_currency(COINS, 14999);
    let mut ledger = Ledger::new(profile, AfkSchedule::Continuous);
    let req = request(ledger.profile.clone(), 1);
    let out = ledger
        .apply_chain(&catalog, &req, None, 12, &SimJobToken::new())
        .unwrap();
    assert!(!out.complete);
    assert!(!ledger.profile.shop_purchases.contains_key(PACK));
    assert_eq!(ledger.profile.owned_pool.currency(COINS), 14999);
    for item in [SALMON, LOBSTER, "Bundle"] {
        assert_eq!(ledger.profile.owned_pool.bank_quantity(item), 0);
    }
}

#[test]
fn level_goal_reserves_both_siblings_of_one_pack_before_the_next_order() {
    use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
    let mut catalog = Arc::unwrap_or_clone(fixture());
    let skill = "MelvorBase:Smithing";
    catalog.skills.insert(
        skill.into(),
        mi2_data::Skill {
            id: skill.into(),
            display_name: "Smithing".into(),
            icon: String::new(),
            category: None,
            is_combat: false,
            requirements: vec![],
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let runner = SimRunner::new(Arc::new(catalog), PlayerProfile::default());
    for (level, count, coins, existing, buys) in [
        (2, 5, 15_000, 0, 1),
        (2, 5, 30_000, 0, 1),
        (5, 20, 15_000, 5, 1),
    ] {
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_currency(COINS, coins);
        profile.owned_pool.set_bank_quantity(SALMON, existing);
        let request = PlannerRequest {
            goal: Goal::Level {
                skill_id: skill.into(),
                level,
                pin: None,
            },
            profile,
            max_upgrades: 0,
            setup_hours: 0.,
            deep: false,
            excluded_skills: Default::default(),
        };
        let rep = plan_route(&runner, &request, &SimJobToken::new()).unwrap();
        let route = rep
            .fastest
            .unwrap_or_else(|| panic!("{} coins, {:?}", coins, rep.rejected));
        assert_eq!(
            route
                .steps
                .iter()
                .map(|s| s.step.currencies_spent.get(COINS).copied().unwrap_or(0))
                .sum::<u64>(),
            buys * 15000
        );
        assert_eq!(route.steps.last().unwrap().step.actions, count);
        for fish in [SALMON, LOBSTER] {
            assert_eq!(route.steps.last().unwrap().step.inputs[fish], count);
        }
    }
}
