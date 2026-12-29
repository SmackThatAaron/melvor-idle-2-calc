//! Small, deterministic accounting models for checking ingredient quotes.
//! The expected answers below use only whole lots, bank balances and the
//! fixture's known intervals. No chain solver is involved in computing them.
use super::batch_tests::{add_assembly, fixture, pack_fixture};
use super::*;
use mi2_data::acquisition::AcquisitionIndex;
use proptest::prelude::*;
use proptest::test_runner::RngSeed;

fn config() -> ProptestConfig {
    let mut cfg = ProptestConfig {
        failure_persistence: None,
        ..Default::default()
    };
    if cfg.rng_seed == RngSeed::Random {
        cfg.rng_seed = RngSeed::Fixed(0x51_50_4c_59);
    }
    cfg
}

fn inputs(lines: &[(&str, u64)]) -> Inputs {
    Inputs {
        per_hour: lines.iter().map(|&(id, n)| (id.into(), n as f64)).collect(),
        ..Inputs::default()
    }
}

fn stock(profile: &PlayerProfile, id: &str) -> u64 {
    profile.owned_pool.consumable_quantity(id)
}

fn parts(lot: u64) -> GameCatalog {
    let mut c = fixture(false);
    c.artisan_recipes.get_mut("bulk").unwrap().products[0].quantity = lot as i64;
    c.acquisition_index = AcquisitionIndex::build(&c);
    c
}

fn with_smithing_bonus(c: &mut GameCatalog, p: &mut PlayerProfile, name: &str, value: f64) {
    let mut upgrade = pack_fixture(1).shop_purchases.remove("pack").unwrap();
    upgrade.provides = mi2_data::ShopProvides {
        bonuses: Some(mi2_data::ModifierBundle {
            component: vec![mi2_data::ComponentModifier {
                stat: mi2_data::StatKey {
                    stats_type: "MelvorBase:ArtisanAction".into(),
                    name: name.into(),
                },
                local_context: Some(serde_json::json!({
                    "Component": {"Entity": "MelvorBase:Smithing", "Component": "Action"}
                })),
                value,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }),
        ..Default::default()
    };
    c.shop_purchases.insert(upgrade.id.clone(), upgrade);
    c.acquisition_index = AcquisitionIndex::build(c);
    p.set_shop_purchase("pack", 1);
}

#[test]
fn a_hunting_order_becomes_available_with_stock_a_shop_or_trapless_access() {
    let Some(c) = crate::planner::guide::game::real_catalog() else {
        return;
    };
    let target = "MelvorBase:ThornbackLizardSpike";
    let hunting = "MelvorBase:Hunting";
    let mut p = PlayerProfile::default();
    for skill in [hunting, "MelvorBase:Woodcutting", "MelvorBase:Crafting"] {
        p.set_skill_progress(skill, 60, crate::skills::standard_xp_for_level(60));
    }
    let token = SimJobToken::new();
    let probes = ProbeBook::for_job(&token);
    let blocked = |profile: &PlayerProfile| {
        let mut prices = Estimator::new(c, profile, true, None, &token)
            .with_probes(&probes)
            .with_orders(&probes.guild.orders(c, profile, true, &probes));
        let _ = prices.supply(target, 1, &Stock::new());
        matches!(prices.orders.get_route(target), Some(Route::Unavailable))
    };
    assert!(blocked(&p));
    let mut stocked = p.clone();
    stocked
        .owned_pool
        .set_bank_quantity("MelvorBase:BasicNet", 1);
    // The skill itself also requires crafting five snares. Possessing a
    // net cannot waive that requirement.
    assert!(blocked(&stocked));
    for profile in [&mut p, &mut stocked] {
        profile.set_item_statistic("MelvorBase:CraftingItemGained", "MelvorBase:BasicSnare", 5.);
        profile
            .skill_loadouts
            .entry(hunting.into())
            .or_default()
            .trap = Some(ConsumableSlotConfig::new(
            "MelvorBase:BasicSnare",
            DepletionMode::SelfSustain,
        ));
    }
    assert!(blocked(&p));
    assert!(!blocked(&stocked));
    let mut shop = p.clone();
    shop.owned_pool.set_currency("MelvorBase:GP", 5000);
    shop.unlock_mastery_guild_rank(hunting, "MelvorBase:SkilledHunter");
    assert!(!blocked(&shop));
    p.set_skill_progress(
        "MelvorBase:Strength",
        43,
        crate::skills::standard_xp_for_level(43),
    );
    assert!(!blocked(&p));
    for profile in [&shop, &p] {
        assert!(
            Estimator::new(c, profile, true, None, &token)
                .supply(target, 1, &Stock::new())
                .is_some()
        );
    }
}

#[test]
fn only_certain_doubles_can_fund_the_next_order() {
    let token = SimJobToken::new();
    for chance in [0.5, 1.] {
        let mut c = parts(1);
        let mut p = PlayerProfile::default();
        with_smithing_bonus(&mut c, &mut p, "DoublingChance", chance);
        let mut prices = Estimator::new(&c, &p, true, None, &token);
        let mut saw_extra = false;
        for n in 1..=130 {
            let bill = prices.quote(&inputs(&[("part", n)]), 1.).unwrap();
            let made = bill.prep_steps[0].qty_to_produce;
            saw_extra |= made > n;
            if chance == 1. {
                let actions = n.div_ceil(2);
                assert_eq!(made, actions * 2);
                assert_eq!(bill.prep_steps[0].qty_needed, n);
                assert!((bill.hours * 3600. - actions as f64 * 5.).abs() < 1e-6);
                assert_eq!(
                    bill.returned.get("part").copied().unwrap_or(0),
                    2 * actions - n
                );
            } else {
                assert!(!bill.returned.contains_key("part"));
            }
        }
        assert!(saw_extra);
    }
}

#[test]
fn unlimited_pack_history_only_invalidates_probes_when_it_can_affect_them() {
    use mi2_data::requirements::{Requirement, RequirementKind};
    let mut c = pack_fixture(0);
    let p = PlayerProfile::default();
    let mut bought = p.clone();
    bought.set_shop_purchase("pack", 3);
    let same = |c: &GameCatalog| {
        let probes = ProbeBook::default();
        let a = probes.guild.orders(c, &p, true, &probes);
        let b = probes.guild.orders(c, &bought, true, &probes);
        Arc::ptr_eq(&a, &b)
    };
    assert!(same(&c));
    c.shop_purchases.get_mut("pack").unwrap().default_buy_limit = 3;
    assert!(!same(&c));
    let pack = c.shop_purchases.get_mut("pack").unwrap();
    pack.default_buy_limit = 0;
    pack.provides.bonuses = Some(Default::default());
    assert!(!same(&c));
    let pack = c.shop_purchases.get_mut("pack").unwrap();
    pack.provides.bonuses = None;
    pack.requirements.push(Requirement {
        is_or: false,
        kind: RequirementKind::ShopPurchase {
            purchase_id: "pack".into(),
            amount: 2,
        },
    });
    assert!(!same(&c));
    c.shop_purchases
        .get_mut("pack")
        .unwrap()
        .requirements
        .clear();
    c.thieving_distractions.insert(
        "diversion".into(),
        mi2_data::ThievingDistraction {
            id: "diversion".into(),
            display_name: "Diversion".into(),
            bonuses: Vec::new(),
            requirements: Vec::new(),
            linked_shop_purchase: Some("pack".into()),
        },
    );
    assert!(!same(&c));
    assert_eq!(bought.shop_purchase_count("pack"), 3);
}

#[test]
fn woodcutting_orders_share_only_the_repeated_draws_across_price_books() {
    let mut c = crate::skills::gathering::forest(3, 0.0025, false, false);
    c.woodcutting_recipes
        .get_mut("Tree")
        .unwrap()
        .base_experience = 10.;
    let catalog = fixture(false);
    for id in ["Nest", "Log"] {
        let mut item = catalog.items["part"].clone();
        item.id = id.into();
        c.items.insert(id.into(), item);
    }
    c.acquisition_index = AcquisitionIndex::build(&c);
    let token = SimJobToken::new();
    let probes = ProbeBook::for_job(&token);
    let profile = PlayerProfile::default();
    let price = || {
        Estimator::new(&c, &profile, true, None, &token)
            .with_probes(&probes)
            .priced("Nest", 64, &Stock::new())
            .unwrap()
    };
    let first = price();
    let entries = probes.guild.wood_rolls.entry_count();
    assert!(
        entries > 0,
        "a long supplier run should retain the RNG counts"
    );
    let second = price();
    assert_eq!(probes.guild.wood_rolls.entry_count(), entries);
    assert_eq!(first.hours, second.hours);
    assert_eq!(first.supplier_xp, second.supplier_xp);
    assert_eq!(first.prep_steps, second.prep_steps);
}

// Check the order book against fresh route resolution. Forcing a competing
// route bypasses both the unavailable shortcut and the stable template.
// The opt-in sweep also checks whole recipes. A per-item test alone
// cannot see two sibling inputs competing for the same stock or time.
#[test]
fn catalog_quotes_match_independent_resolutions() {
    let sweep = std::env::var_os("MI2_PRICE_ALL").is_some();
    let Some(c) = crate::planner::guide::game::real_catalog() else {
        assert!(!sweep, "MI2_PRICE_ALL requires a local game catalog");
        return;
    };
    let mut ids = [
        "Leather",
        "Feathers",
        "BlackFang",
        "Rope",
        "SilverBar",
        "Stick",
        "Shrimp",
    ]
    .map(|s| format!("MelvorBase:{s}"))
    .into_iter()
    .collect::<BTreeSet<_>>();
    let mut recipes = BTreeSet::new();
    if sweep {
        for costs in c
            .artisan_recipes
            .values()
            .map(|r| &r.ingredients)
            .chain(c.cooking_recipes.values().map(|r| &r.ingredients))
            .chain(c.herblore_recipes.values().map(|r| &r.ingredients))
            .chain(c.firemaking_recipes.values().map(|r| &r.ingredients))
            .chain(c.farming_recipes.values().map(|r| &r.ingredients))
            .chain(c.grain_mill_recipes.values().map(|r| &r.ingredients))
        {
            let mut order = Stock::new();
            for (id, qty) in costs.items.iter().map(|x| (&x.item_id, x.quantity)).chain(
                costs
                    .currencies
                    .iter()
                    .map(|x| (&x.currency_id, x.quantity)),
            ) {
                if qty > 0 {
                    ids.insert(id.clone());
                    *order.entry(id.clone()).or_default() += qty as u64;
                }
            }
            if order.len() > 1 {
                recipes.insert(order);
            }
        }
    }
    let token = SimJobToken::new();
    let mut checked = 0;
    let mut funded = 0;
    let mut baskets = 0;
    let mut filled = 0;
    for (level, stocked, use_bank) in [
        (1, false, true),
        (25, true, true),
        (60, false, true),
        (60, true, false),
    ] {
        let mut p = PlayerProfile::default();
        for skill in c.skills.keys() {
            p.set_skill_progress(
                skill.clone(),
                level,
                crate::skills::standard_xp_for_level(level),
            );
        }
        if level > 1 {
            p.set_item_statistic("MelvorBase:CraftingItemGained", "MelvorBase:BasicSnare", 5.);
        }
        if stocked {
            p.owned_pool.set_currency("MelvorBase:GP", 500);
            for id in ["BasicSnare", "BasicNet", "Stick", "Wool", "Cowhide", "Coal"] {
                p.owned_pool
                    .set_bank_quantity(format!("MelvorBase:{id}"), 3);
            }
        }
        let probes = ProbeBook::for_job(&token);
        let mut warm = Estimator::new(c, &p, use_bank, None, &token)
            .with_probes(&probes)
            .with_orders(&probes.guild.orders(c, &p, use_bank, &probes));
        for qty in [7, 193, 1] {
            for id in &ids {
                let cold_probes = ProbeBook::for_job(&token);
                let mut cold =
                    Estimator::new(c, &p, use_bank, None, &token).with_probes(&cold_probes);
                cold.pilots.routes.insert(id.clone(), Route::Competing);
                let expected = cold.supply(id, qty, &Stock::new());
                // A short budget can interrupt a passive branch. Widening it
                // must still recover the same answer as an independent run.
                if qty == 193 {
                    let _ = warm.priced_bounded(id, qty, &Stock::new(), Some(0.));
                }
                let actual = warm.priced(id, qty, &Stock::new());
                let key =
                    format!("level {level}, stocked {stocked}, bank {use_bank}, {qty} × {id}");
                assert_eq!(actual.is_some(), expected.is_some(), "{key}");
                checked += 1;
                if let (Some(a), Some(b)) = (actual, expected) {
                    funded += 1;
                    assert_eq!(a.hours, b.hours, "{key}");
                    assert_eq!(a.stock, b.stock, "{key}");
                    assert_eq!(a.returned, b.returned, "{key}");
                    assert_eq!(a.purchases, b.purchases, "{key}");
                    assert_eq!(a.supplier_xp, b.supplier_xp, "{key}");
                    assert_eq!(a.supplier_journals, b.supplier_journals, "{key}");
                    assert_eq!(a.supplier_charges, b.supplier_charges, "{key}");
                    assert_eq!(a.prep_steps, b.prep_steps, "{key}");
                }
            }
        }
        for recipe in &recipes {
            let order = Inputs {
                per_hour: recipe
                    .iter()
                    .map(|(id, n)| (id.clone(), *n as f64))
                    .collect(),
                ..Default::default()
            };
            let cold_probes = ProbeBook::for_job(&token);
            let mut cold = Estimator::new(c, &p, use_bank, None, &token).with_probes(&cold_probes);
            for id in recipe.keys() {
                cold.pilots.routes.insert(id.clone(), Route::Competing);
            }
            let key = format!("level {level}, stocked {stocked}, bank {use_bank}, {recipe:?}");
            let expected = cold.quote(&order, 31.);
            let limit = expected.as_ref().map_or(f64::INFINITY, |b| b.hours);
            if limit.is_finite() && limit > 0.03 {
                assert!(
                    warm.quote_bounded(&order, 31., limit * 0.5).is_none(),
                    "{key}"
                );
            }
            let actual = warm.quote_bounded(&order, 31., limit);
            assert_eq!(actual.is_some(), expected.is_some(), "{key}, limit {limit}");
            baskets += 1;
            if let (Some(a), Some(b)) = (actual, expected) {
                filled += 1;
                assert_eq!(a.hours, b.hours, "{key}");
                assert_eq!(a.stock, b.stock, "{key}");
                assert_eq!(a.returned, b.returned, "{key}");
                assert_eq!(a.purchases, b.purchases, "{key}");
                assert_eq!(a.supplier_xp, b.supplier_xp, "{key}");
                assert_eq!(a.supplier_journals, b.supplier_journals, "{key}");
                assert_eq!(a.supplier_charges, b.supplier_charges, "{key}");
                assert_eq!(a.prep_steps, b.prep_steps, "{key}");
            }
        }
    }
    assert!(funded > 0 && funded < checked);
    eprintln!("Compared {checked} ingredient prices including {funded} fundable orders");
    if sweep {
        assert!(filled > 0 && filled < baskets);
        eprintln!("Compared {baskets} multi-ingredient orders including {filled} fundable orders");
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn whole_lots_balance_after_a_direct_order(
        lot in 1u64..=125, bank in 0u64..160, want in 1u64..500, use_bank in any::<bool>(),
    ) {
        let c = parts(lot);
        let mut p = PlayerProfile::default();
        p.owned_pool.set_bank_quantity("part", bank);
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&c, &p, use_bank, None, &token);
        let order = inputs(&[("part", want)]);
        let paid = prices.quote(&order, 1.).unwrap();
        let lots = want.saturating_sub(if use_bank { bank } else { 0 }).div_ceil(lot);
        prop_assert!((paid.hours * 3600. - 5. * lots as f64).abs() < 1e-6);
        prop_assert!((paid.supplier_xp_for("MelvorBase:Smithing") - lots as f64).abs() < 1e-6);
        paid.commit(&c, &mut p, &Bill::default());
        prop_assert_eq!(stock(&p,"part"), bank + lots * lot - want);
    }

    #[test]
    fn output_bonuses_change_the_paid_lot_and_the_spare_parts(
        base in 1u64..=20, bonus in 1u64..=5, bank in 0u64..=31,
        first in 1u64..=250, later in 1u64..=250, nested in any::<bool>(),
    ) {
        let mut c = parts(base);
        let mut p = PlayerProfile::default();
        p.owned_pool.set_bank_quantity("part", bank);
        let item = if nested {
            add_assembly(&mut c, "assembly", "part", 1);
            "assembly"
        } else {
            "part"
        };
        with_smithing_bonus(&mut c, &mut p, "FlatProductQuantity", bonus as f64);
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&c, &p, true, None, &token);
        let before = prices.quote(&inputs(&[(item, first)]), 1.).unwrap();
        let paid = prices.quote_order(&inputs(&[(item, later)]), 1., before.clone()).unwrap();
        let assembly = if nested { (first + later).div_ceil(1 + bonus) } else { 0 };
        let demand = if nested { assembly } else { first + later };
        let crafts = demand.saturating_sub(bank).div_ceil(base + bonus);
        prop_assert!((paid.hours * 3600. - (assembly + crafts * 5) as f64).abs() < 1e-6,
            "got {} seconds for {} assemblies and {} lots", paid.hours * 3600., assembly, crafts);
        prop_assert!((paid.supplier_xp_for("MelvorBase:Smithing") - (assembly + crafts) as f64).abs() < 1e-6);
        before.commit(&c, &mut p, &Bill::default());
        paid.commit(&c, &mut p, &before);
        prop_assert_eq!(stock(&p,"part"), bank + crafts * (base + bonus) - demand);
        if nested {
            prop_assert_eq!(stock(&p,"assembly"), assembly * (1 + bonus) - first - later);
        }
    }

    #[test]
    fn two_products_share_batched_parts(
        lot in 1u64..=125, bank in 0u64..160, a in 1u64..300, b in 1u64..300,
    ) {
        let mut c = parts(lot);
        add_assembly(&mut c, "a", "part", 1);
        add_assembly(&mut c, "b", "part", 1);
        let mut p = PlayerProfile::default();
        p.owned_pool.set_bank_quantity("part", bank);
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&c, &p, true, None, &token);
        let order = inputs(&[("a",a), ("b",b)]);
        let lots = (a + b).saturating_sub(bank).div_ceil(lot);
        let seconds = (a + b + 5 * lots) as f64;
        let bill = prices.quote(&order, 1.).unwrap();
        prop_assert!((bill.hours * 3600. - seconds).abs() < 1e-6,
            "expected {}s, got {}s", seconds, bill.hours * 3600.);
        bill.commit(&c, &mut p, &Bill::default());
        prop_assert_eq!(stock(&p,"part"), bank + lot * lots - a - b);
    }

    #[test]
    fn linked_assemblies_keep_spare_parts_at_each_depth(
        lot in 1u64..=40, sub_lot in 1u64..=12, top_lot in 1u64..=10,
        raw in 0u64..80, sub in 0u64..40, top in 0u64..12,
        first in 1u64..300, later in 1u64..300, use_bank in any::<bool>(),
    ) {
        let mut c = parts(lot);
        add_assembly(&mut c, "component", "part", sub_lot as i64);
        add_assembly(&mut c, "product", "component", top_lot as i64);
        let mut p = PlayerProfile::default();
        for (id, qty) in [("part", raw), ("component", sub), ("product", top)] {
            p.owned_pool.set_bank_quantity(id, qty);
        }
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&c, &p, use_bank, None, &token);
        let before = prices.quote(&inputs(&[("product", first)]), 1.).unwrap();
        let paid = prices.quote_order(&inputs(&[("product", later)]), 1., before.clone()).unwrap();
        let lots = |needed: u64, owned, size| needed.saturating_sub(if use_bank {owned} else {0}).div_ceil(size);
        let products = lots(first + later, top, top_lot);
        let components = lots(products, sub, sub_lot);
        let parts = lots(components, raw, lot);
        let seconds = (products + components + 5 * parts) as f64;
        let crafts = products + components + parts;
        prop_assert!((paid.supplier_xp_for("MelvorBase:Smithing") - crafts as f64).abs() < 1e-6);
        prop_assert!((paid.hours * 3600. - seconds).abs() < 1e-6,
            "expected {}s, got {}s", seconds, paid.hours * 3600.);
        before.commit(&c, &mut p, &Bill::default());
        paid.commit(&c, &mut p, &before);
        prop_assert_eq!(stock(&p,"part"), raw + parts * lot - components);
        prop_assert_eq!(stock(&p,"component"), sub + components * sub_lot - products);
        prop_assert_eq!(stock(&p,"product"), top + products * top_lot - first - later);
    }

    #[test]
    fn bounded_quotes_respect_parallel_growth_and_active_work(
        growth_a in 1u32..90, growth_b in 1u32..90, seeds_a in 0u32..9,
        seeds_b in 0u32..9, active in 1u32..100, order in 0usize..3,
    ) {
        let catalog = GameCatalog::default();
        let p = PlayerProfile::default();
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&catalog, &p, true, None, &token);
        let ids = ["a", "b", "c"];
        let crop = |n, seeds, slot: &str| Bill {
            hours: f64::from(n + seeds),
            passive_tail: f64::from(n),
            growth_slots: BTreeSet::from([slot.into()]),
            ..Bill::default()
        };
        for (i, bill) in [
            crop(growth_a, seeds_a, "orchard"), crop(growth_b, seeds_b, "field"),
            Bill { hours: f64::from(active), independent_inputs: Some(BTreeSet::new()), ..Bill::default() }
        ].into_iter().enumerate() {
            let cell = prices.orders.get_order((ids[(i+order)%3].into(), 1, Stock::new()));
            *cell.lock().unwrap() = Price::Complete(Some(Arc::new(bill)));
        }
        let request = inputs(&[("a",1),("b",1),("c",1)]);
        let hours = f64::from(seeds_a + seeds_b + active.max(growth_a).max(growth_b));
        prop_assert!(matches!(prices.quote_bounded_outcome(&request, 1., hours - 0.02), QuoteOutcome::BudgetExceeded));
        let bill = prices.quote_bounded(&request, 1., hours).unwrap();
        prop_assert_eq!(bill.hours, hours);
    }

    #[test]
    fn splitting_a_supplier_order_cannot_refresh_its_bonus(
        rare in any::<bool>(), charges in 1i64..=120, offset in 0u32..3600,
        first in 1u64..=140, second in 1u64..=140, use_bank in any::<bool>(),
    ) {
        let (c, mut p) = batch_tests::event_order(rare);
        let skill = "MelvorBase:Smithing";
        let timer = (charges as u64).div_ceil(10) * 3600 - u64::from(offset);
        let boosted = if rare {
            p.active_rare_bonus_events.get_mut(skill).unwrap().charges_left = (charges + 9) / 10;
            p.rare_bonus_timer_ticks.insert(skill.into(), offset);
            // A craft that has already started keeps its three-second interval.
            timer.div_ceil(180)
        } else {
            p.active_astrology_bonus_event.as_mut().unwrap().charges_left = charges;
            charges as u64
        };
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&c, &p, use_bank, None, &token);
        let start = prices.quote(&inputs(&[("part", first)]), 1.).unwrap();
        let paid = prices.quote_order(&inputs(&[("part", second)]), 1., start.clone()).unwrap();
        let together = prices.quote(&inputs(&[("part", first + second)]), 1.).unwrap();
        let n = first + second;
        let seconds = 5 * n - 2 * n.min(boosted);
        prop_assert!((paid.hours * 3600. - seconds as f64).abs() < 1e-6, "expected {seconds}s, got {}s", paid.hours * 3600.);
        prop_assert!((together.hours - paid.hours).abs() < 1e-9);
        start.commit(&c, &mut p, &Bill::default());
        paid.commit(&c, &mut p, &start);
        if rare {
            let left = timer.saturating_sub(seconds * 60);
            prop_assert_eq!(p.active_rare_bonus_events.get(skill).map(|e| e.charges_left).unwrap_or(0), left.div_ceil(3600) as i64);
            prop_assert_eq!(p.rare_bonus_timer_ticks.get(skill).copied().unwrap_or(0), ((3600 - left % 3600) % 3600) as u32);
        } else {
            prop_assert_eq!(p.active_astrology_bonus_event.map(|e| e.charges_left).unwrap_or(0), (charges - n as i64).max(0));
        }
    }

    #[test]
    fn a_preserved_startup_lot_cannot_fund_another_ingredient(
        lot in 1u64..=100, bank in 0u64..=100, spent in 0u64..=160, reserve in 0u64..=30,
        minimum in 0u64..=40, products in 1u64..=170, use_bank in any::<bool>(),
    ) {
        let mut c = parts(lot);
        add_assembly(&mut c, "product", "part", 1);
        let mut p = PlayerProfile::default();
        p.owned_pool.set_bank_quantity("part", bank);
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&c, &p, use_bank, None, &token);
        let mut order = inputs(&[("part", spent), ("product", products)]);
        order.reserve.insert("part".into(), reserve as f64);
        order.minimum.insert("part".into(), minimum);
        let demand = (spent + reserve).max(minimum) + products;
        let lots = demand.saturating_sub(if use_bank { bank } else { 0 }).div_ceil(lot);
        let bill = prices.quote(&order, 1.).unwrap();
        let seconds = (products + 5 * lots) as f64;
        prop_assert!((bill.hours * 3600. - seconds).abs() < 1e-6,
            "expected {}s, got {}s", seconds, bill.hours * 3600.);
        bill.commit(&c, &mut p, &Bill::default());
        prop_assert_eq!(stock(&p,"part"), bank + lot * lots - spent - products);
    }

    #[test]
    fn guaranteed_co_products_share_the_same_crafts(
        part_lot in 1u64..=6, other_lot in 1u64..=6, a in 1u64..=150, b in 1u64..=150,
    ) {
        let mut c = parts(part_lot);
        let mut item = c.items["part"].clone();
        item.id = "second".into();
        c.items.insert(item.id.clone(), item);
        let products = &mut c.artisan_recipes.get_mut("bulk").unwrap().products;
        let mut second = products[0].clone();
        second.item_id = "second".into();
        second.quantity = other_lot as i64;
        products.push(second);
        c.acquisition_index = AcquisitionIndex::build(&c);
        let mut p = PlayerProfile::default();
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&c, &p, true, None, &token);
        let order = inputs(&[("part", a), ("second", b)]);
        let crafts = a.div_ceil(part_lot).max(b.div_ceil(other_lot));
        let bill = prices.quote(&order, 1.).unwrap();
        prop_assert!((bill.supplier_xp_for("MelvorBase:Smithing") - crafts as f64).abs() < 1e-6);
        prop_assert!((bill.hours * 3600. - 5. * crafts as f64).abs() < 1e-6,
            "expected {} crafts, got {}", crafts, bill.hours * 720.);
        bill.commit(&c, &mut p, &Bill::default());
        prop_assert_eq!(stock(&p,"part"), crafts * part_lot - a);
        prop_assert_eq!(stock(&p,"second"), crafts * other_lot - b);
    }

    #[test]
    fn linked_pack_orders_pay_once_per_lot(
        cap in 1u32..=7, prior in 0u32..=3, coins in 0u64..150, fee in 0u64..10,
        bank in 0u64..50, a in 0u64..65, b in 0u64..65, x in 0u64..30, y in 0u64..30,
    ) {
        let c = pack_fixture(cap as i32);
        let mut p = PlayerProfile::default();
        p.shop_purchases.insert("pack".into(), prior);
        p.owned_pool.set_currency("coins", coins as i64);
        p.owned_pool.set_bank_quantity("part", bank);
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&c, &p, true, None, &token);
        let first = prices.quote(&inputs(&[("part",a),("other",b),("coins",fee)]), 1.);
        let result = first.and_then(|bill| prices.quote_order(&inputs(&[("part",x),("other",y)]), 1., bill));
        let packs = (a + x).saturating_sub(bank).max(b + y).div_ceil(20);
        let cost = packs * 15 + fee;
        let affordable = coins >= cost && packs <= u64::from(cap.saturating_sub(prior));
        prop_assert_eq!(result.is_some(), affordable);
        if let Some(paid) = result {
            paid.commit(&c, &mut p, &Bill::default());
            prop_assert_eq!(p.owned_pool.currency("coins"), (coins - cost) as i64);
            prop_assert_eq!(stock(&p,"other"), packs * 20 - b - y);
            prop_assert_eq!(stock(&p,"part"), bank + packs * 20 - a - x);
            prop_assert_eq!(p.shop_purchases["pack"], prior + packs as u32);
        }
    }

    #[test]
    fn a_single_assembly_can_consume_both_outputs_of_one_pack(
        cap in 1u32..=12, coins in 0u64..=200, part in 0u64..=60, other in 0u64..=60,
        a in 1u64..=5, b in 1u64..=5, order in 1u64..=90, reverse in any::<bool>(),
    ) {
        let mut c = pack_fixture(cap as i32);
        add_assembly(&mut c, "result", "part", 1);
        let costs = &mut c.artisan_recipes.get_mut("make_result").unwrap().ingredients.items;
        costs[0].quantity = a as i64;
        costs.push(mi2_data::ItemQty { item_id: "other".into(), quantity: b as i64 });
        if reverse {
            costs.reverse();
        }
        c.acquisition_index = AcquisitionIndex::build(&c);
        let mut p = PlayerProfile::default();
        p.owned_pool.set_bank_quantity("part", part);
        p.owned_pool.set_bank_quantity("other", other);
        p.owned_pool.set_currency("coins", coins as i64);
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&c, &p, true, None, &token);
        let paid = prices.quote(&inputs(&[("result", order)]), 1.);
        let packs = (a * order).saturating_sub(part)
            .max((b * order).saturating_sub(other)).div_ceil(20);
        prop_assert_eq!(paid.is_some(), packs * 15 <= coins && packs <= u64::from(cap));
        if let Some(paid) = paid {
            paid.commit(&c, &mut p, &Bill::default());
            prop_assert_eq!(p.owned_pool.currency("coins"), (coins - packs * 15) as i64);
            prop_assert_eq!(stock(&p, "part"), part + packs * 20 - a * order);
            prop_assert_eq!(stock(&p, "other"), other + packs * 20 - b * order);
        }
    }

    #[test]
    fn two_paths_to_a_common_component_share_the_last_lot(
        parts in 0u64..=80, left in 0u64..=40, right in 0u64..=40,
        a in 1u64..=8, b in 1u64..=8, lot in 1u64..=20, order in 1u64..=100,
    ) {
        let mut c = self::parts(lot);
        add_assembly(&mut c, "left", "part", a as i64);
        add_assembly(&mut c, "right", "part", b as i64);
        add_assembly(&mut c, "result", "left", 1);
        c.artisan_recipes.get_mut("make_result").unwrap().ingredients.items.push(
            mi2_data::ItemQty { item_id: "right".into(), quantity: 1 }
        );
        c.acquisition_index = AcquisitionIndex::build(&c);
        let mut p = PlayerProfile::default();
        p.owned_pool.set_bank_quantity("part", parts);
        p.owned_pool.set_bank_quantity("left", left);
        p.owned_pool.set_bank_quantity("right", right);
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&c, &p, true, None, &token);
        let paid = prices.quote(&inputs(&[("result", order)]), 1.).unwrap();
        let x = order.saturating_sub(left).div_ceil(a);
        let y = order.saturating_sub(right).div_ceil(b);
        let made = (x + y).saturating_sub(parts).div_ceil(lot);
        let seconds = (order + x + y + 5 * made) as f64;
        let crafts = order + x + y + made;
        prop_assert!((paid.supplier_xp_for("MelvorBase:Smithing") - crafts as f64).abs() < 1e-6);
        prop_assert!((paid.hours * 3600. - seconds).abs() < 1e-6,
            "expected {}s, got {}s", seconds, paid.hours * 3600.);
        paid.commit(&c, &mut p, &Bill::default());
        prop_assert_eq!(stock(&p, "left"), left + x * a - order);
        prop_assert_eq!(stock(&p, "right"), right + y * b - order);
        prop_assert_eq!(stock(&p, "part"), parts + made * lot - x - y);
    }

    #[test]
    fn bounded_selection_matches_pricing_every_candidate(
        entries in prop::collection::vec((9600u32..10500, 0u64..80, 0u32..8), 1..24),
        lot in 1u64..12, bank in 0u64..20,
    ) {
        let c = parts(lot);
        let mut p = PlayerProfile::default();
        let skill = "MelvorBase:Runecrafting";
        p.set_skill_level(skill, 50);
        p.owned_pool.set_bank_quantity("part", bank);
        let task = MasteryGuildTask {
            id: "test:craft".into(), skill_id: Some(skill.into()), category: "test".into(),
            custom_description: None, condition_goal: None, has_trigger_goal: false, linked_task: None,
            goal: Some(serde_json::json!({
                "Type": "MelvorBase:ArtisanCreateRecipe", "Data": {"MaxProgress": 100.0}
            })),
        };
        let mut rates = vec![];
        let mut full = vec![];
        for (i, (speed, units, value)) in entries.into_iter().enumerate() {
            let id = format!("recipe{i:02}");
            let raw = f64::from(speed) / 100.;
            let active = 100. / raw;
            let mut cost = Inputs::default();
            if units > 0 {
                cost.per_hour.insert("part".into(), (units as f64 - 0.25) / active);
            }
            rates.push(ActivityRate {
                target: ChainTarget::SkillAction(SkillActionTarget::Artisan {
                    skill_id: skill.into(), recipe_id: id.clone(), alternative_reward_mode_id: None,
                }),
                target_id: id.clone(), display_name: id, xp_per_hr: raw, actions_per_hr: raw,
                value_per_hr: f64::from(value), inputs: cost, is_safe_combat: true, ..Default::default()
            });
            let prep = units.saturating_sub(bank).div_ceil(lot) as f64 * 5. / 3600.;
            full.push((i, 100. / (active + prep), value, prep));
        }
        // The policy folds candidates in raw rate order, including a
        // non-transitive 0.5% value tie-break. Never sort by effective rate.
        full.sort_by(|a,b| rates[b.0].xp_per_hr.total_cmp(&rates[a.0].xp_per_hr));
        let (index, _, _, prep) = full.into_iter().reduce(|old, new| {
            let better = if new.1.min(old.1) >= new.1.max(old.1) * 0.995 {
                (new.2, new.1, new.0) > (old.2, old.1, old.0)
            } else {
                new.1 > old.1
            };
            if better {new} else {old}
        }).unwrap();
        let token = SimJobToken::new();
        let mut prices = Estimator::new(&c, &p, true, None, &token);
        let mut quote = None;
        let (raw, best, _, _, _) = match_task_to_best_activity_with_ceiling(
            &c, &p, skill, &task, 100., &rates, &mut prices, 1.2, &mut quote,
        );
        prop_assert_eq!(best.map(|a| &a.target_id), Some(&rates[index].target_id));
        let quote = quote.unwrap();
        prop_assert!(std::ptr::eq(quote.activity, &rates[index]));
        prop_assert_eq!(quote.hours, 100. / raw);
        prop_assert!((quote.bill.hours - prep).abs() < 1e-9);
    }

    #[test]
    fn warm_and_cold_quotes_agree_across_sizes_and_limits(
        bank in 0u64..250, qty in 1u64..500, prior in 1u64..500, competing in any::<bool>(),
    ) {
        let mut c = fixture(competing);
        add_assembly(&mut c, "product", "part", 1);
        let mut p = PlayerProfile::default();
        p.owned_pool.set_bank_quantity("part", bank);
        let token = SimJobToken::new();
        let fresh = || Estimator::new(&c, &p, true, None, &token);
        let mut prices = fresh();
        let request = inputs(&[("product", qty)]);
        let cold = fresh().quote(&request, 1.).unwrap();
        let _ = prices.quote(&inputs(&[("product", prior)]), 1.);
        if cold.hours > 0.02 {
            prop_assert!(matches!(prices.quote_bounded_outcome(&request, 1., cold.hours - 0.02),
                QuoteOutcome::BudgetExceeded));
        }
        let warm = prices.quote_bounded(&request, 1., cold.hours).unwrap();
        prop_assert_eq!(warm.hours, cold.hours);
        prop_assert_eq!(warm.stock, cold.stock);
        prop_assert_eq!(warm.returned, cold.returned);
        prop_assert_eq!(warm.purchases, cold.purchases);
        prop_assert_eq!(warm.supplier_xp, cold.supplier_xp);
        prop_assert_eq!(warm.prep_steps, cold.prep_steps);
    }
}
