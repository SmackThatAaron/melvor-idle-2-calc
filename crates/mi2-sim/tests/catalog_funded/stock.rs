//! Stock probes may change the order in which batches are tested, but not
//! which inputs, time or output the same set of final seeds reports.
use super::*;

const GP: &str = "MelvorBase:GoldPieces";

fn request(profile: &PlayerProfile, item: &str, source: &str) -> ChainRequest {
    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: item.into(),
        },
    );
    req.profile.owned_pool.set_bank_quantity(item, 0);
    req.mode = CalcMode::MaxFromStock;
    req.preview_locked = true;
    req.progression_mode = Some(ProgressionMode::Dynamic);
    req.stage1_trials = 6;
    req.stage2_trials = 6;
    req.node_overrides.insert(
        item.to_owned(),
        ChainNodeOverride {
            source_id: Some(source.into()),
            use_bank_first: Some(false),
            ..Default::default()
        },
    );
    req
}

#[test]
#[ignore = "requires the installed catalog, compares every recipe and upgrade"]
fn stock_preview_preserves_complete_recipe_reports() {
    let c = Arc::new(mastery::installed());
    let mut p = stocked(&c);
    // A deliberately shallow bank makes some recipes dependent on conversions.
    for id in c.items.keys() {
        p.owned_pool.set_bank_quantity(id, 150);
    }
    for id in c.currencies.keys() {
        p.owned_pool.set_currency(id, 30_000);
    }
    let runner = SimRunner::new(c.clone(), p.clone());
    let mut pairs = Vec::new();
    for id in c.items.keys() {
        for src in c.acquisition_index.sources_for_item(id, &p, true) {
            if matches!(src.kind, SourceKind::Recipe { .. }) {
                pairs.push((id, src.source_id));
            }
        }
    }
    let rows: Vec<_> = pairs
        .par_iter()
        .map(|(id, source)| {
            let mut req = request(&p, id, source);
            let token = SimJobToken::new();
            let cold = runner.run_chain_two_stage(&req, &token, |_| {}).unwrap();
            req.stage1_trials = 2;
            let warm = runner.run_chain_two_stage(&req, &token, |_| {}).unwrap();
            assert_eq!(cold.root.source_id, *source);
            assert!(cold == warm, "preview changed {id} via {source}");
            (
                cold.root.actions_completed >= 64.,
                cold.root.children.iter().any(|n| n.qty_farmed > 0.),
            )
        })
        .collect();
    let large = rows.iter().filter(|r| r.0).count();
    let converted = rows.iter().filter(|r| r.1).count();
    eprintln!(
        "{} stock orders, {large} large batches, {converted} with upstream production",
        rows.len()
    );
    assert!(large > 0 && converted > 0);
}

#[test]
#[ignore = "requires the installed catalog, checks every GP-priced item upgrade"]
fn upgrade_wallet_boundary() {
    let c = Arc::new(mastery::installed());
    // Keep the full material bill in stock. Some upgrades need over a
    // thousand runes, and trying to make those would introduce random yields.
    let p = stocked(&c);
    let runner = SimRunner::new(c.clone(), p.clone());
    let mut checked = 0;
    for up in c.item_upgrades.values() {
        let price: i64 = up
            .costs
            .currencies
            .iter()
            .filter(|q| q.currency_id == GP)
            .map(|q| q.quantity)
            .sum();
        if price <= 0 {
            continue;
        }
        let mut req = request(&p, &up.upgraded_item, &format!("upgrade:{}", up.id));
        let token = SimJobToken::new();
        req.profile.owned_pool.set_currency(GP, price - 1);
        let short = runner.run_chain_two_stage(&req, &token, |_| {}).unwrap();
        assert_eq!(short.output_quantity, 0., "{}", up.id);
        assert_eq!(short.direct_gp, 0., "{}", up.id);
        assert_eq!(short.banked_gp, 0., "{}", up.id);
        assert!(
            short
                .warnings
                .iter()
                .any(|s| s.contains(&c.currencies[GP].display_name)),
            "{}",
            up.id
        );
        req.profile.owned_pool.set_currency(GP, price);
        let exact = runner.run_chain_two_stage(&req, &token, |_| {}).unwrap();
        assert_eq!(
            exact.output_quantity, up.quantity_per_upgrade as f64,
            "{}",
            up.id
        );
        assert_eq!(exact.direct_gp, price as f64, "{}", up.id);
        assert_eq!(exact.root.actions_completed, 1., "{}", up.id);
        checked += 1;
    }
    eprintln!("{checked} upgrade price boundaries");
    assert!(checked > 0);
}

#[test]
#[ignore = "requires the installed Dragon Arrowtips recipes"]
fn dragon_arrows_use_both_types_of_bar() {
    let c = Arc::new(mastery::installed());
    let mut p = PlayerProfile::default();
    for skill in c.skills.keys() {
        p.set_skill_level(skill, 99);
    }
    p.owned_pool.set_bank_quantity("MelvorBase:DragoniteBar", 1);
    p.owned_pool
        .set_bank_quantity("MelvorBase:DragonruneBar", 1);
    p.owned_pool
        .set_bank_quantity("MelvorBase:HeadlessArrows", 100);
    let runner = SimRunner::new(c.clone(), p.clone());
    let mut req = request(
        &p,
        "MelvorBase:DragonArrows",
        "recipe:MelvorBase:Fletching:MelvorBase:DragonArrows",
    );
    req.preview_locked = false;
    let run = |q: &ChainRequest| {
        runner
            .run_chain_two_stage(q, &SimJobToken::new(), |_| {})
            .unwrap()
    };
    // Stock and levels alone do not open Fletching.
    assert_eq!(run(&req).output_quantity, 0.);
    req.profile
        .enemy_statistics
        .entry("MelvorBase:CombatEnemyKilled".into())
        .or_default()
        .insert("MelvorBase:Golbin".into(), 1.);
    // The high-level recipe still requires the Iridan unlock.
    assert_eq!(run(&req).output_quantity, 8.);
    req.profile
        .unlock_astrology_major_node("MelvorBase:Iridan", "MelvorBase:IridanMajor2");
    let mixed = run(&req);
    let mut quantity = req.clone();
    quantity.mode = CalcMode::TargetQuantity(28);
    quantity.objective = mi2_sim::chain::ObjectiveMetric::FastestTime;
    let fixed = run(&quantity);
    assert_eq!(fixed.output_quantity, 28., "{:?}", fixed.warnings);
    assert_eq!(fixed.goal_completed_trials, Some(6));
    assert_eq!(fixed.banked_gp, mixed.banked_gp);
    assert_eq!(fixed.active_hours, mixed.active_hours);
    let mut singles = Vec::new();
    for method in ["DragonArrowtips", "DragonArrowtipsPack"] {
        req.node_overrides
            .entry("MelvorBase:DragonArrowtips".into())
            .or_default()
            .source_id = Some(format!("recipe:MelvorBase:Smithing:MelvorBase:{method}"));
        singles.push(run(&req).output_quantity);
    }
    assert_eq!(singles, vec![8., 20.]);
    // At base rates, 10 + 20 tips pay for seven batches of four arrows.
    assert_eq!(mixed.output_quantity, 28.);
}
