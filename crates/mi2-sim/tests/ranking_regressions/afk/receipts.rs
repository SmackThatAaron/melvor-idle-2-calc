use super::*;
use mi2_sim::schedule::AfkScheduleReport;

const FLUX: &str = "MelvorBase:Flux";

fn check(report: &AfkScheduleReport, bars: [f64; 2], net_gp: f64) {
    let actual: Vec<_> = report
        .blocks
        .iter()
        .map(|b| b.items_produced.get(BAR).copied().unwrap_or_default())
        .collect();
    assert_eq!(actual, bars, "{:?}", report.shop_orders);
    assert!(report.shop_orders.iter().all(|o| o.assumed_gp == 0));
    // Two six-minute windows, with each item (including leftovers) worth 1 GP.
    assert!(
        (report.true_net_gp_per_day - net_gp * 120.).abs() < 1e-8,
        "{:?}",
        report.true_net_gp_per_day
    );
}

#[test]
fn pack_and_recipe_share_the_same_wallet() {
    let mut c = shop_catalog();
    c.artisan_recipes
        .get_mut(BAR)
        .unwrap()
        .ingredients
        .currencies
        .push(CurrencyQty {
            currency_id: "MelvorBase:GP".into(),
            quantity: 1,
        });
    for (coins, bars, packs) in [
        (5, 0., 0),
        (6, 1., 1),
        (9, 4., 1),
        (14, 4., 1),
        (15, 5., 2),
        (17, 7., 2),
    ] {
        let mut p = PlayerProfile::default();
        p.owned_pool.set_currency(GP, coins);
        let r = two_windows(c.clone(), p);
        let first = f64::min(bars, 6.);
        check(&r, [first, bars - first], -bars - packs as f64);
        assert_eq!(r.shop_orders.len(), usize::from(packs > 0));
        if let Some(order) = r.shop_orders.first() {
            assert_eq!(order.purchase_id, "order");
            assert_eq!(order.count, packs);
            assert_eq!(order.paid, [(GP.into(), 5 * packs)].into());
            assert_eq!(order.received, [(ORE.into(), 4 * packs)].into());
        }
    }
}

#[test]
fn mixed_payment_reserves_barter_stock_for_the_recipe() {
    let mut c = shop_catalog();
    c.items.insert(FLUX.into(), item(FLUX));
    c.artisan_recipes
        .get_mut(BAR)
        .unwrap()
        .ingredients
        .items
        .push(item_qty(FLUX));
    let costs = &mut c.shop_purchases.get_mut("order").unwrap().costs;
    costs.items.push(ItemQty {
        item_id: FLUX.into(),
        quantity: 2,
    });
    costs.currencies.push(CurrencyQty {
        currency_id: TOKEN.into(),
        quantity: 3,
    });
    for (flux, gp, tokens) in [(2, 5, 3), (3, 4, 3), (3, 5, 2), (3, 5, 3)] {
        let mut p = PlayerProfile::default();
        p.owned_pool.set_currency(GP, gp);
        p.owned_pool.set_currency(TOKEN, tokens);
        p.owned_pool.set_bank_quantity(FLUX, flux);
        let r = two_windows(c.clone(), p);
        if flux < 3 || gp < 5 || tokens < 3 {
            check(&r, [0., 0.], 0.);
            assert!(r.shop_orders.is_empty());
        } else {
            check(&r, [1., 0.], -4.);
            assert_eq!(r.shop_orders.len(), 1);
            assert_eq!(
                r.shop_orders[0].paid,
                [(GP.into(), 5), (TOKEN.into(), 3), (FLUX.into(), 2)].into()
            );
        }
    }
}

#[test]
fn one_bundle_funds_both_ingredients_and_carries_spares() {
    let mut c = shop_catalog();
    c.items.insert(FLUX.into(), item(FLUX));
    c.artisan_recipes
        .get_mut(BAR)
        .unwrap()
        .ingredients
        .items
        .push(item_qty(FLUX));
    c.shop_purchases
        .get_mut("order")
        .unwrap()
        .provides
        .items
        .push(ItemQty {
            item_id: FLUX.into(),
            quantity: 4,
        });
    let mut p = PlayerProfile::default();
    p.owned_pool.set_currency(GP, 10);
    let r = two_windows(c, p);
    check(&r, [6., 2.], -2.);
    assert_eq!(r.shop_orders.len(), 1);
    let o = &r.shop_orders[0];
    assert_eq!(o.count, 2);
    assert_eq!(o.received, [(ORE.into(), 8), (FLUX.into(), 8)].into());
    assert_eq!(o.paid, [(GP.into(), 10)].into());
}

#[test]
fn saved_and_new_orders_count_toward_the_same_limit() {
    let mut c = shop_catalog();
    c.shop_purchases.get_mut("order").unwrap().default_buy_limit = 3;
    let mut p = PlayerProfile::default();
    p.shop_purchases.insert("order".into(), 1);
    p.owned_pool.set_currency(GP, 15);
    let r = two_windows(c, p);
    check(&r, [6., 2.], -2.);
    assert_eq!(r.shop_orders.len(), 1);
    assert_eq!(r.shop_orders[0].count, 2);
}

#[test]
fn nested_barter_uses_each_paid_pack_once() {
    let mut c = shop_catalog();
    c.items.insert(FLUX.into(), item(FLUX));
    let mut inner = c.shop_purchases["order"].clone();
    inner.id = "trade".into();
    inner.display_name = "Flux pack".into();
    inner.provides.items = vec![ItemQty {
        item_id: FLUX.into(),
        quantity: 2,
    }];
    c.shop_purchases.insert(inner.id.clone(), inner);
    let outer = &mut c.shop_purchases.get_mut("order").unwrap().costs;
    outer.currencies.clear();
    outer.items.push(item_qty(FLUX));
    let mut p = PlayerProfile::default();
    p.owned_pool.set_currency(GP, 5);
    let r = two_windows(c, p);
    check(&r, [6., 2.], 3.);
    let [inner, outer] = &r.shop_orders[..] else {
        panic!("expected two nested purchases, got {:?}", r.shop_orders)
    };
    assert_eq!(inner.purchase_id, "trade");
    assert_eq!(inner.paid, [(GP.into(), 5)].into());
    assert_eq!(inner.received, [(FLUX.into(), 2)].into());
    assert_eq!(outer.purchase_id, "order");
    assert_eq!(outer.paid, inner.received);
    assert_eq!(outer.received, [(ORE.into(), 8)].into());
}

#[test]
fn pack_change_can_pay_the_recipe_but_cannot_fund_its_own_purchase() {
    let mut c = shop_catalog();
    c.artisan_recipes
        .get_mut(BAR)
        .unwrap()
        .ingredients
        .currencies
        .push(CurrencyQty {
            currency_id: GP.into(),
            quantity: 1,
        });
    c.shop_purchases
        .get_mut("order")
        .unwrap()
        .provides
        .currencies
        .push(CurrencyQty {
            currency_id: GP.into(),
            quantity: 4,
        });
    for coins in [4, 5] {
        let mut p = PlayerProfile::default();
        p.owned_pool.set_currency(GP, coins);
        let r = two_windows(c.clone(), p);
        if coins == 4 {
            check(&r, [0., 0.], 0.);
            assert!(r.shop_orders.is_empty());
        } else {
            check(&r, [4., 0.], -1.);
            assert_eq!(r.shop_orders.len(), 1);
            assert_eq!(
                r.shop_orders[0].received,
                [(GP.into(), 4), (ORE.into(), 4)].into()
            );
        }
    }
}

#[test]
fn skip_an_order_that_only_funds_half_a_craft() {
    let mut c = shop_catalog();
    c.artisan_recipes.get_mut(BAR).unwrap().ingredients.items[0].quantity = 2;
    c.shop_purchases.get_mut("order").unwrap().provides.items[0].quantity = 1;
    for held in [0, 1] {
        let mut p = PlayerProfile::default();
        p.owned_pool.set_currency(GP, 5);
        p.owned_pool.set_bank_quantity(ORE, held);
        let r = two_windows(c.clone(), p);
        if held == 0 {
            check(&r, [0., 0.], 0.);
            assert!(r.shop_orders.is_empty());
        } else {
            check(&r, [1., 0.], -5.);
            assert_eq!(r.shop_orders.len(), 1);
            assert_eq!(r.shop_orders[0].count, 1);
        }
    }
}

#[test]
fn affordable_orders_use_the_checked_buffer_instead_of_one_lucky_probe() {
    let mut c = shop_catalog();
    c.shop_purchases.get_mut("order").unwrap().provides.items[0].quantity = 1;
    let mut p = PlayerProfile::default();
    p.skill_loadouts
        .insert(SMITHING.into(), preservation(&mut c, 0.5));
    p.owned_pool.set_currency(GP, 100);
    let r = two_windows(c, p);
    let first = &r.blocks[0];
    let s = first.supplies.as_ref().unwrap();
    assert!(s.meets_target && s.recommended[ORE] > s.mean[ORE], "{s:?}");
    let ore = first
        .stock_requirements
        .iter()
        .find(|row| row.item_id == ORE)
        .unwrap();
    assert_eq!(ore.available_at_block_start, s.recommended[ORE] as f64);
    assert_eq!(s.extra_spent[GP], (s.recommended[ORE] - s.mean[ORE]) * 5);
}

#[test]
fn preserved_recipe_still_needs_a_whole_first_craft_when_the_wallet_is_short() {
    let mut c = shop_catalog();
    c.artisan_recipes.get_mut(BAR).unwrap().ingredients.items[0].quantity = 2;
    c.shop_purchases.get_mut("order").unwrap().provides.items[0].quantity = 1;
    let mut p = PlayerProfile::default();
    p.skill_loadouts
        .insert(SMITHING.into(), preservation(&mut c, 1.));
    p.owned_pool.set_currency(GP, 5);
    let report = two_windows(c.clone(), p.clone());
    assert!(report.shop_orders.is_empty(), "{:?}", report.shop_orders);
    p.owned_pool.set_bank_quantity(ORE, 1);
    let report = two_windows(c, p);
    assert_eq!(report.shop_orders[0].count, 1);
    assert!(
        report
            .blocks
            .iter()
            .all(|block| block.items_produced[BAR] > 0.)
    );
}
