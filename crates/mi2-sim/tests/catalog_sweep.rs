//! Read-only installed-catalog checks with synthetic profiles.
//!
//! RAYON_NUM_THREADS=4 cargo test --offline --release -p mi2-sim --test catalog_sweep -- --ignored --nocapture
//! Set MI2_SWEEP_LEVEL (default 99), MI2_SWEEP_ITEM (ID substring), or
//! MI2_SWEEP_WRITE_DIAGNOSTICS=1. MI2_SWEEP_ALTERNATIVES=1 tries up to
//! eight unlocked recipe, gathering, passive, or opening alternatives for each shortfall.
//! MI2_SWEEP_ALTERNATIVES=all checks every other unlocked non-bank source.
//! Keep every two-trial success and replay it over 128 trials to expose
//! low-probability drops and risky suppliers that passed the first screen.

#[path = "support/real_catalog.rs"]
mod game;
#[path = "support/skill_access.rs"]
mod skill_access;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::sync::Arc;
use std::time::Instant;

use mi2_data::GameCatalog;
use mi2_data::acquisition::SourceKind;
use mi2_data::profile::PlayerProfile;
use mi2_sim::chain::{
    CalcMode, ChainNodeOverride, ChainRequest, ChainTarget, NodeReport, ObjectiveMetric,
    RateDenominator,
};
use mi2_sim::runner::{SimJobToken, SimRunner};
use mi2_sim::skills::ProgressionMode;

fn catalog() -> Arc<GameCatalog> {
    Arc::new(game::real_catalog().expect("installed game").clone())
}

fn synthetic_profile(catalog: &GameCatalog, level: u32) -> PlayerProfile {
    let mut profile = PlayerProfile::default();
    for skill in catalog.skills.keys() {
        profile.set_skill_level(skill, level);
    }
    if level >= 99 {
        skill_access::earn_skill_access(&mut profile);
        profile.farming.unlocked_plots = catalog.farming_plots.keys().cloned().collect();
        profile.ranching.unlocked_lands = catalog.ranching_lands.keys().cloned().collect();
    }
    profile
}

fn request(profile: &PlayerProfile, item_id: &str, quantity: u64) -> ChainRequest {
    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: item_id.into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(quantity);
    req.fund_gp = true;
    req.objective = ObjectiveMetric::FastestTime;
    req.denominator = RateDenominator::WallClockMax;
    req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req.stage1_trials = 1;
    req.stage2_trials = 1;
    req
}

fn first_positive_bank_draw(node: &NodeReport) -> Option<&NodeReport> {
    if node.qty_from_bank > 0.0 {
        return Some(node);
    }
    node.children.iter().find_map(first_positive_bank_draw)
}

fn first_short_input(node: &NodeReport) -> Option<&NodeReport> {
    node.children.iter().find_map(|child| {
        first_short_input(child)
            .or_else(|| (child.qty_produced + 1e-9 < child.qty_demanded).then_some(child))
    })
}

fn first_locked_production(node: &NodeReport) -> Option<&NodeReport> {
    if !node.requirement_status.is_unlocked()
        && node.qty_produced > node.qty_from_bank + node.qty_from_side_drops + 1e-9
    {
        return Some(node);
    }
    node.children.iter().find_map(first_locked_production)
}

#[test]
#[ignore = "requires a local Steam installation; uses a level-99, empty-bank profile"]
fn empty_bank_catalog_quantity_sweep() {
    let catalog = catalog();
    let level = std::env::var("MI2_SWEEP_LEVEL").map_or(99, |value| value.parse().unwrap());
    let profile = synthetic_profile(&catalog, level);
    let runner = SimRunner::new(catalog.clone(), profile.clone());
    let filter = std::env::var("MI2_SWEEP_ITEM").unwrap_or_default();
    let pinned_source = std::env::var("MI2_SWEEP_SOURCE").ok();
    let trials = std::env::var("MI2_SWEEP_TRIALS").map_or(1, |value| value.parse().unwrap());
    let seed = std::env::var("MI2_SWEEP_SEED")
        .ok()
        .map(|value| value.parse().unwrap());
    assert!(
        pinned_source.is_none() || !filter.is_empty(),
        "set an item filter with a pin"
    );
    let diagnostic_dir = std::env::var_os("MI2_SWEEP_WRITE_DIAGNOSTICS").map(|_| {
        tempfile::Builder::new()
            .prefix("mi2-catalog-sweep-")
            .tempdir()
            .unwrap()
    });
    let mut diagnostics = diagnostic_dir
        .as_ref()
        .map(|dir| BufWriter::new(File::create(dir.path().join("items.jsonl")).unwrap()));
    let start = Instant::now();
    let compare_alternatives = std::env::var("MI2_SWEEP_ALTERNATIVES").ok();
    let exhaustive = compare_alternatives.as_deref() == Some("all");
    let mut timings = Vec::new();
    let mut counts = BTreeMap::<&str, usize>::new();

    for item_id in catalog.items.keys().filter(|id| id.contains(&filter)) {
        *counts.entry("items").or_default() += 1;
        let indexed = catalog
            .acquisition_index
            .sources_for_item(item_id, &profile, true);
        let nonbank = indexed
            .iter()
            .filter(|source| source.kind != SourceKind::UseBankStock);
        let indexed_count = nonbank.clone().count();
        let requirements_met = nonbank
            .clone()
            .filter(|source| source.status.is_unlocked())
            .count();
        *counts.entry("indexed_nonbank_sources").or_default() += indexed_count;
        *counts
            .entry("nonbank_sources_meeting_requirements")
            .or_default() += requirements_met;
        let source_class = if indexed_count == 0 {
            "absent_nonbank_source"
        } else if requirements_met == 0 {
            "all_nonbank_sources_locked"
        } else if nonbank
            .filter(|source| source.status.is_unlocked())
            .all(|source| {
                matches!(
                    source.kind,
                    SourceKind::QuestReward { .. } | SourceKind::MasteryGuildReward { .. }
                )
            })
        {
            "one_time_sources_only"
        } else {
            "source_requirements_met"
        };
        *counts.entry(source_class).or_default() += 1;
        let mut req = request(&profile, item_id, 1);
        req.stage1_trials = trials;
        req.stage2_trials = trials;
        if let Some(seed) = seed {
            req.seed = seed;
        }
        if let Some(source) = &pinned_source {
            req.node_overrides.insert(
                item_id.clone(),
                ChainNodeOverride {
                    source_id: Some(source.clone()),
                    ..Default::default()
                },
            );
        }
        let item_start = Instant::now();
        let result = runner.run_chain_two_stage(&req, &SimJobToken::new(), |_| {});
        let item_elapsed = item_start.elapsed();
        timings.push((item_elapsed, item_id));
        let row = match result {
            Ok(report) => {
                let completed = report.goal_completed_trials == Some(report.trials_completed);
                let short_input = first_short_input(&report.root);
                let outcome = if completed {
                    "completed"
                } else if source_class == "absent_nonbank_source"
                    || source_class == "all_nonbank_sources_locked"
                {
                    "unavailable"
                } else if report.any_cycle_detected {
                    "shortfall_with_cycle_flag"
                } else if report.death_probability > 0.0 {
                    "died_before_completion"
                } else if short_input.is_some() {
                    "input_shortfall"
                } else if matches!(report.root.source_kind, SourceKind::UseBankStock) {
                    "no_executable_route"
                } else if report.root.actions_completed == 0.0 && report.wall_clock_hours == 0.0 {
                    "no_action"
                } else {
                    "other_shortfall"
                };
                *counts.entry(outcome).or_default() += 1;
                let bank_draw = first_positive_bank_draw(&report.root);
                if bank_draw.is_some() {
                    *counts.entry("empty_bank_draw").or_default() += 1;
                }
                if completed && report.output_quantity < 1.0 {
                    *counts.entry("completion_below_target").or_default() += 1;
                }
                let locked_production = first_locked_production(&report.root);
                if locked_production.is_some() {
                    *counts.entry("locked_production").or_default() += 1;
                }
                if completed && short_input.is_some() {
                    *counts
                        .entry("completed_with_reported_input_shortfall")
                        .or_default() += 1;
                }
                let mut successful_alternatives = Vec::new();
                let mut alternative_replays = BTreeMap::new();
                if compare_alternatives.is_some() && !completed {
                    for source in indexed
                        .iter()
                        .filter(|source| {
                            source.status.is_unlocked()
                                && source.source_id != report.root.source_id
                                && !matches!(source.kind, SourceKind::UseBankStock)
                                && (exhaustive
                                    || matches!(
                                        source.kind,
                                        SourceKind::Recipe { .. }
                                            | SourceKind::Gathering { .. }
                                            | SourceKind::Passive { .. }
                                            | SourceKind::Openable { .. }
                                    ))
                        })
                        .take(if exhaustive { usize::MAX } else { 8 })
                    {
                        *counts.entry("alternative_checks").or_default() += 1;
                        let mut alternate = request(&profile, item_id, 1);
                        alternate.seed = req.seed;
                        alternate.stage1_trials = 2;
                        alternate.stage2_trials = 2;
                        alternate.node_overrides.insert(
                            item_id.clone(),
                            ChainNodeOverride {
                                source_id: Some(source.source_id.clone()),
                                ..Default::default()
                            },
                        );
                        if let Ok(other) =
                            runner.run_chain_two_stage(&alternate, &SimJobToken::new(), |_| {})
                            && other.root.source_id == source.source_id
                            && other.goal_completed_trials == Some(2)
                            && other.death_probability == 0.0
                        {
                            successful_alternatives.push(&source.source_id);
                            alternate.stage1_trials = 128;
                            alternate.stage2_trials = 128;
                            let replay = runner
                                .run_chain_two_stage(&alternate, &SimJobToken::new(), |_| {})
                                .expect("alternate source replay");
                            assert_eq!(replay.root.source_id, source.source_id);
                            alternative_replays.insert(
                                &source.source_id,
                                serde_json::json!({
                                    "trials": replay.trials_completed,
                                    "completed": replay.goal_completed_trials,
                                    "death_probability": replay.death_probability,
                                    "first_short_input": first_short_input(&replay.root).map(|n| &n.item_id),
                                }),
                            );
                        }
                    }
                    if !successful_alternatives.is_empty() {
                        *counts
                            .entry("shortfall_with_pinned_alternative")
                            .or_default() += 1;
                        eprintln!(
                            "Shortfall for {item_id} via {}. Two-trial alternatives: {successful_alternatives:?}",
                            report.root.source_id
                        );
                    }
                }
                serde_json::json!({
                    "level": level,
                    "runtime_ms": item_elapsed.as_secs_f64() * 1000.0,
                    "source_class": source_class, "outcome": outcome,
                    "indexed_nonbank_sources": indexed_count,
                    "nonbank_sources_meeting_requirements": requirements_met,
                    "selection_reason": report.root.selection_reason,
                    "cycle": report.any_cycle_detected,
                    "source_kind": report.root.source_kind,
                    "actions_completed": report.root.actions_completed,
                    "first_short_input": short_input.map(|node| serde_json::json!({
                        "item": node.item_id, "source": node.source_id, "demand": node.qty_demanded,
                        "supply": node.qty_produced,
                    })),
                    "unmet_requirements": indexed.iter().flat_map(|source| source.status.unmet())
                        .map(|requirement| &requirement.kind).collect::<std::collections::BTreeSet<_>>(),
                    "successful_alternatives": successful_alternatives,
                    "alternative_replays": alternative_replays,
                    "item": item_id, "source": report.root.source_id, "completed": completed,
                    "completed_trials": report.goal_completed_trials, "trials": report.trials_completed,
                    "output": report.output_quantity, "elapsed_hours": report.wall_clock_hours,
                    "death_probability": report.death_probability, "warnings": report.warnings,
                    "bank_draw_item": bank_draw.map(|node| &node.item_id),
                    "locked_production": locked_production.map(|node| &node.item_id),
                })
            }
            Err(error) => {
                *counts.entry("errors").or_default() += 1;
                serde_json::json!({ "item": item_id, "error": error.to_string() })
            }
        };
        if let Some(out) = diagnostics.as_mut() {
            writeln!(out, "{row}").unwrap();
        }
    }
    if let Some(out) = diagnostics.as_mut() {
        out.flush().unwrap();
    }
    if let Some(dir) = diagnostic_dir {
        eprintln!("Diagnostics: {}", dir.keep().display());
    }
    timings.sort_unstable_by_key(|row| std::cmp::Reverse(row.0));
    for (elapsed, item_id) in timings.into_iter().take(5) {
        eprintln!("Simulation runtime for {item_id}: {elapsed:.2?}");
    }
    eprintln!(
        "Level-{level} catalog sweep in {:.2?}: {counts:?}",
        start.elapsed()
    );
    assert!(
        counts.contains_key("items"),
        "filter matched no catalog items"
    );
    for failure in [
        "empty_bank_draw",
        "completion_below_target",
        "locked_production",
        "errors",
    ] {
        assert_eq!(counts.get(failure).copied().unwrap_or(0), 0, "{failure}");
    }
}

#[test]
#[ignore = "requires a local Steam installation; checks finite catalog grants"]
fn pinned_quantity_respects_finite_catalog_grants() {
    let catalog = catalog();
    let mut profile = synthetic_profile(&catalog, 99);
    // Exercise the real one-use path, without waiving a quest gate. The
    // separate empty-bank runs start without any unclaimed rewards.
    profile.claimable_quests = catalog.quests.keys().cloned().collect();
    let runner = SimRunner::new(catalog.clone(), profile.clone());
    let mut violations = Vec::new();
    let mut checked = 0;

    for item_id in catalog.items.keys() {
        for source in catalog
            .acquisition_index
            .sources_for_item(item_id, &profile, false)
        {
            let purchase_limit = match &source.kind {
                SourceKind::ShopPurchase { purchase_id } => {
                    let purchase = &catalog.shop_purchases[purchase_id];
                    if purchase.default_buy_limit <= 0 || !purchase.costs.items.is_empty() {
                        continue;
                    }
                    purchase.default_buy_limit as u64
                }
                SourceKind::QuestReward { .. } | SourceKind::MasteryGuildReward { .. } => 1,
                _ => continue,
            };
            let Some(units_per_grant) = source.expected_quantity_per_action else {
                continue;
            };
            let upper_bound = (units_per_grant * purchase_limit as f64) as u64;
            let mut req = request(&profile, item_id, upper_bound + 1);
            req.node_overrides.insert(
                item_id.clone(),
                ChainNodeOverride {
                    source_id: Some(source.source_id.clone()),
                    ..Default::default()
                },
            );
            let report = runner
                .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
                .unwrap();
            checked += 1;
            assert_eq!(report.root.source_id, source.source_id, "pin for {item_id}");
            if matches!(source.kind, SourceKind::QuestReward { .. }) {
                assert_eq!(
                    report.output_quantity, upper_bound as f64,
                    "claim for {item_id}"
                );
            }
            if report.output_quantity > upper_bound as f64 {
                violations.push(format!(
                    "{item_id} via {}: {} units, catalog maximum {upper_bound}",
                    source.source_id, report.output_quantity
                ));
            }
            match &source.kind {
                SourceKind::QuestReward { quest_id } => {
                    req.profile.complete_quest(quest_id);
                }
                SourceKind::MasteryGuildReward { bonus_id, .. } => {
                    req.profile.mastery_guild_bonuses.insert(bonus_id.clone());
                }
                SourceKind::ShopPurchase { purchase_id } => {
                    req.profile
                        .shop_purchases
                        .insert(purchase_id.clone(), purchase_limit as u32);
                }
                _ => unreachable!(),
            }
            let exhausted = runner
                .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
                .unwrap();
            assert_eq!(
                exhausted.root.source_id, source.source_id,
                "exhausted pin for {item_id}"
            );
            if exhausted.output_quantity != 0.0 {
                violations.push(format!(
                    "{item_id} via {}: an exhausted grant still produced items",
                    source.source_id
                ));
            }
        }
    }
    eprintln!(
        "Checked {checked} finite grants, {} exceeded their catalog maximum",
        violations.len()
    );
    for violation in violations.iter().take(20) {
        eprintln!("{violation}");
    }
    assert!(checked > 0, "catalog had no unlocked finite grants");
    assert!(violations.is_empty());
}

#[test]
fn finite_shop_limit_is_shared_across_bundle_items_and_prior_purchases() {
    use mi2_data::acquisition::AcquisitionIndex;
    use mi2_data::{
        ArtisanRecipe, ChanceItemQty, CostBundle, CurrencyQty, Item, ItemCapabilities, ItemQty,
        ShopProvides, ShopPurchase,
    };

    const A: &str = "MelvorBase:BundleA";
    const B: &str = "MelvorBase:BundleB";
    const FINAL: &str = "MelvorBase:BundleResult";
    const SHOP: &str = "MelvorBase:LimitedBundle";
    const SHOP_SOURCE: &str = "shop:MelvorBase:LimitedBundle";
    let mut catalog = GameCatalog::default();
    for id in [A, B, FINAL] {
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
                capabilities: ItemCapabilities::default(),
                bank_tags: Vec::new(),
                ignore_completion: false,
            },
        );
    }
    catalog.shop_purchases.insert(
        SHOP.into(),
        ShopPurchase {
            id: SHOP.into(),
            display_name: "Limited Bundle".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: [A, B]
                    .into_iter()
                    .map(|item_id| ItemQty {
                        item_id: item_id.into(),
                        quantity: 1,
                    })
                    .collect(),
                ..Default::default()
            },
            costs: CostBundle {
                items: Vec::new(),
                currencies: vec![CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 5,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 2,
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    catalog.artisan_recipes.insert(
        FINAL.into(),
        ArtisanRecipe {
            id: FINAL.into(),
            skill_id: "MelvorBase:Crafting".into(),
            display_name: "Assemble Bundle".into(),
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 1.0,
            base_interval: 1000.0,
            steps: 1,
            ingredients: CostBundle {
                items: [A, B]
                    .into_iter()
                    .map(|item_id| ItemQty {
                        item_id: item_id.into(),
                        quantity: 1,
                    })
                    .collect(),
                currencies: Vec::new(),
            },
            products: vec![ChanceItemQty {
                item_id: FINAL.into(),
                quantity: 1,
                chance: 1.0,
                is_collectable: false,
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
            goal_categories: Vec::new(),
        },
    );
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let mut profile = PlayerProfile::default();
    profile.shop_purchases.insert(SHOP.into(), 1);
    // Isolate the purchase cap from affordability. Even two packs would
    // be affordable, but only one is left after the previous purchase.
    profile
        .owned_pool
        .set_currency("MelvorBase:GoldPieces", 100);
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let pin = |req: &mut ChainRequest, id: &str| {
        req.node_overrides.insert(
            id.into(),
            ChainNodeOverride {
                source_id: Some(SHOP_SOURCE.into()),
                ..Default::default()
            },
        );
    };
    let run = |req: &ChainRequest| {
        runner
            .run_chain_two_stage(req, &SimJobToken::new(), |_| {})
            .unwrap()
    };

    let mut direct = request(&profile, A, 2);
    pin(&mut direct, A);
    let mut underfunded = direct.clone();
    underfunded
        .profile
        .owned_pool
        .set_currency("MelvorBase:GoldPieces", 4);
    assert_eq!(run(&underfunded).output_quantity, 0.0);
    let limit = run(&direct);
    assert_eq!(limit.output_quantity, 1.0);
    assert_eq!(limit.direct_gp, 5.0);
    assert_eq!(limit.goal_completed_trials, Some(0));
    assert!(
        limit
            .warnings
            .iter()
            .any(|warning| warning.contains("limited number of purchases"))
    );

    let mut chain = request(&profile, FINAL, 1);
    pin(&mut chain, A);
    pin(&mut chain, B);
    let funded = run(&chain);
    assert_eq!(funded.output_quantity, 1.0);
    assert_eq!(funded.direct_gp, 5.0);
    assert_eq!(
        funded.side_drops_credited.values().copied().sum::<f64>(),
        1.0
    );
    assert_eq!(
        funded
            .root
            .children
            .iter()
            .map(|node| node.actions_completed)
            .sum::<f64>(),
        1.0
    );

    chain.mode = CalcMode::TargetQuantity(2);
    let short = run(&chain);
    assert_eq!(short.output_quantity, 0.0);
    assert_eq!(short.direct_gp, 5.0);
    assert_eq!(short.goal_completed_trials, Some(0));

    // The next order is a new chain against the same branch. Its available
    // purchases must include all funded earlier steps, including child nodes.
    let mut ledger = mi2_sim::planner::ledger::Ledger::new(profile, Default::default());
    chain.mode = CalcMode::TargetQuantity(1);
    let token = SimJobToken::new();
    let first = ledger
        .apply_chain(runner.catalog(), &chain, None, 7, &token)
        .unwrap();
    assert!(first.complete, "{:?}", first.warnings);
    assert_eq!(ledger.profile.shop_purchase_count(SHOP), 2);
    assert_eq!(ledger.profile.owned_pool.bank_quantity(FINAL), 1);
    assert_eq!(ledger.profile.owned_pool.bank_quantity(A), 0);
    assert_eq!(ledger.profile.owned_pool.bank_quantity(B), 0);
    assert_eq!(
        ledger.profile.owned_pool.currency("MelvorBase:GoldPieces"),
        95
    );
    let more = ledger
        .apply_chain(runner.catalog(), &direct, None, 8, &token)
        .unwrap();
    assert!(!more.complete);
    assert_eq!(more.output_quantity, 0);
    assert_eq!(
        ledger.profile.owned_pool.currency("MelvorBase:GoldPieces"),
        95
    );

    direct.profile.shop_purchases.insert(SHOP.into(), 2);
    let exhausted = run(&direct);
    assert_eq!(exhausted.output_quantity, 0.0);
    assert_eq!(exhausted.direct_gp, 0.0);
}
