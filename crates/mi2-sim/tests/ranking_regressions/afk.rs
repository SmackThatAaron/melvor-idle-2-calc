use super::*;
use mi2_data::profile::SkillLoadout;
use mi2_data::{ComponentModifier, ModifierBundle, StatKey, ToolbeltCapability};
use mi2_sim::schedule::{AfkScheduleEvaluation, ScheduleStepCandidate, evaluate_afk_schedule_plan};

const GP: &str = "MelvorBase:GoldPieces";
const TOKEN: &str = "Test:Token";

fn smelt(loadout: SkillLoadout) -> ScheduleStepCandidate {
    ScheduleStepCandidate {
        node_path_key: "root".into(),
        item_id: BAR.into(),
        activity_label: "Smelt".into(),
        target: ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: SMITHING.into(),
            recipe_id: BAR.into(),
            alternative_reward_mode_id: None,
        }),
        loadout,
        is_input_bounded: true,
    }
}

fn schedule(
    c: &GameCatalog,
    p: &PlayerProfile,
    setup: SkillLoadout,
    blocks: usize,
) -> AfkScheduleEvaluation {
    evaluate_afk_schedule_plan(
        c,
        p,
        &AfkSchedule::Repeating(vec![0.1; blocks]),
        &vec![smelt(setup); blocks],
        Some(SMITHING),
        32,
        9876,
        None,
        &SimJobToken::new(),
    )
    .unwrap()
}

fn preservation(c: &mut GameCatalog, chance: f64) -> SkillLoadout {
    let mut tool = item("tool");
    tool.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "slot".into(),
        requirements: vec![],
        bonuses: Some(ModifierBundle {
            component: vec![ComponentModifier {
                stat: StatKey {
                    stats_type: "MelvorBase:ArtisanAction".into(),
                    name: "PreservationChance".into(),
                },
                value: chance,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            }],
            ..Default::default()
        }),
        can_equip_quantity: false,
        consumes_on: vec![],
    });
    c.items.insert("tool".into(), tool);
    let mut setup = SkillLoadout::default();
    setup.toolbelt.insert("slot".into(), "tool".into());
    setup
}

#[test]
fn payments_carry_over_to_the_next_block_including_legacy_gp() {
    for (cost, wallet) in [(GP, GP), (GP, "MelvorBase:GP"), (TOKEN, TOKEN)] {
        let mut c = smithing_fixture();
        let mut p = PlayerProfile::default();
        p.owned_pool.set_bank_quantity(ORE, 12);
        p.owned_pool.set_currency(wallet, 7);
        c.artisan_recipes
            .get_mut(BAR)
            .unwrap()
            .ingredients
            .currencies
            .push(CurrencyQty {
                currency_id: cost.into(),
                quantity: 1,
            });
        let report = schedule(&c, &p, SkillLoadout::default(), 2);
        assert_eq!(report.blocks[0].items_produced[BAR], 6.);
        assert_eq!(report.blocks[1].items_produced[BAR], 1., "wallet {wallet}");
        let charge = report.blocks[1]
            .stock_requirements
            .iter()
            .find(|r| r.item_id == cost)
            .unwrap();
        assert_eq!(charge.available_at_block_start, 1.);
        assert_eq!(charge.p90_shortfall, 5.);
        assert_eq!(p.owned_pool.currency(wallet), 7);
    }
}

#[test]
fn preserved_materials_must_be_in_stock_at_the_start_of_each_craft() {
    let mut c = stock_only_smithing_fixture();
    let setup = preservation(&mut c, 1.);
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(ORE, 1);
    let report = schedule(&c, &p, setup.clone(), 1);
    assert!(report.blocks[0].items_produced.is_empty());
    let ores = report.blocks[0]
        .stock_requirements
        .iter()
        .find(|r| r.item_id == ORE)
        .unwrap();
    assert_eq!((ores.mean_needed, ores.p90_shortfall), (2., 1.));
    assert_eq!(ores.mean_consumed, 0.);
    p.owned_pool.set_bank_quantity(ORE, 2);
    let report = schedule(&c, &p, setup, 2);
    for block in report.blocks {
        assert_eq!(block.items_produced[BAR], 12.);
        assert_eq!(block.stock_requirements[0].available_at_block_start, 2.);
    }
}

#[test]
fn reducing_starting_stock_cannot_change_the_uncensored_demand_distribution() {
    let mut c = smithing_fixture();
    let setup = preservation(&mut c, 0.5);
    let mut p = PlayerProfile::default();
    p.owned_pool.set_bank_quantity(ORE, 100);
    let funded = schedule(&c, &p, setup.clone(), 1);
    let demand = &funded.blocks[0].stock_requirements[0];
    for qty in [0, 1, 3, 4] {
        p.owned_pool.set_bank_quantity(ORE, qty);
        let limited = schedule(&c, &p, setup.clone(), 1);
        let row = &limited.blocks[0].stock_requirements[0];
        assert_eq!(
            (row.mean_needed, row.p90_needed),
            (demand.mean_needed, demand.p90_needed),
            "{qty} ore"
        );
    }
}

fn shop_catalog() -> GameCatalog {
    use mi2_data::{Currency, ShopProvides, ShopPurchase};
    let mut c = smithing_fixture();
    c.mining_recipes.clear();
    c.currencies.insert(
        GP.into(),
        Currency {
            id: GP.into(),
            display_name: "Gold".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    c.shop_purchases.insert(
        "order".into(),
        ShopPurchase {
            id: "order".into(),
            display_name: "Ore pack".into(),
            description: None,
            icon: String::new(),
            subcategory: String::new(),
            provides: ShopProvides {
                items: vec![ItemQty {
                    item_id: ORE.into(),
                    quantity: 4,
                }],
                ..Default::default()
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![CurrencyQty {
                    currency_id: GP.into(),
                    quantity: 5,
                }],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c
}

fn two_windows(mut c: GameCatalog, p: PlayerProfile) -> mi2_sim::schedule::AfkScheduleReport {
    c.acquisition_index = AcquisitionIndex::build(&c);
    let runner = SimRunner::new(Arc::new(c), p.clone());
    let mut req = ChainRequest::new(p, smelt(SkillLoadout::default()).target);
    req.mode = CalcMode::AfkSchedule;
    req.fund_gp = true;
    req.stage1_trials = 8;
    runner
        .optimize_afk_schedule(
            &req,
            &AfkSchedule::Repeating(vec![0.1, 0.1]),
            &SimJobToken::new(),
        )
        .unwrap()
}

#[test]
fn paid_shop_packs_carry_change_and_never_refill_a_spent_wallet() {
    for (wallet, coins, held, expected) in [
        (GP, 4, 1, 1.),
        (GP, 5, 0, 4.),
        ("MelvorBase:GP", 10, 0, 8.),
        (GP, 15, 0, 12.),
    ] {
        let mut p = PlayerProfile::default();
        p.owned_pool.set_currency(wallet, coins);
        p.owned_pool.set_bank_quantity(ORE, held);
        let report = two_windows(shop_catalog(), p);
        let made = report
            .blocks
            .iter()
            .map(|b| b.items_produced.get(BAR).copied().unwrap_or(0.))
            .sum::<f64>();
        assert_eq!(made, expected, "{coins} coins and {held} ore");
    }
}

#[path = "afk/fishing.rs"]
mod fishing;
#[path = "afk/receipts.rs"]
mod receipts;

#[test]
fn prep_quote_uses_the_bank_before_this_order_and_prices_only_available_paths() {
    let mut p = PlayerProfile::default();
    p.owned_pool.set_currency("MelvorBase:GP", 15);
    let report = two_windows(shop_catalog(), p);
    for (block, held) in report.blocks.iter().zip([0, 2]) {
        let s = block.supplies.as_ref().unwrap();
        assert!(s.meets_target, "{s:?}");
        assert_eq!(s.covered, s.trials);
        assert!(s.trials >= 40);
        assert_eq!(s.mean[ORE], 6);
        assert_eq!(s.recommended[ORE], 6);
        assert_eq!(s.available[ORE], held);
        assert_eq!((s.stocked_starts, s.replay_trials), (8, 8));
        assert_eq!(
            s.prep_spent["MelvorBase:GP"],
            if held == 0 { 10 } else { 5 }
        );
        assert!(s.extra_spent.is_empty());
        assert_eq!(
            (s.mean_prep_hours, s.prep_hours, s.extra_prep_hours),
            (Some(0.), Some(0.), Some(0.)),
            "{s:?}"
        );
    }
    let empty = two_windows(shop_catalog(), PlayerProfile::default());
    let s = empty.blocks[0].supplies.as_ref().unwrap();
    assert!(
        s.prep_hours.is_none() && s.extra_prep_hours.is_none(),
        "{s:?}"
    );
    assert!(!s.warnings.is_empty());
    assert_eq!((s.stocked_starts, s.replay_trials), (0, 8));
    assert!(empty.shop_orders.is_empty());
    assert_eq!(empty.true_xp_per_day, 0.);
}

#[test]
fn independent_supply_order_respects_the_offline_cap_and_joint_currency_cost() {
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
    let mut p = PlayerProfile {
        offline_cap_hours: Some(0.05),
        ..Default::default()
    };
    p.owned_pool.set_currency("MelvorBase:GP", 16);
    let report = two_windows(c, p);
    let mut held = 16;
    for block in report.blocks {
        assert_eq!(block.items_produced[BAR], 3.);
        let s = block.supplies.unwrap();
        assert!(s.meets_target && s.covered == s.trials, "{s:?}");
        assert_eq!(s.recommended, [(ORE.into(), 3), (GP.into(), 3)].into());
        assert_eq!(s.available[GP], held);
        assert_eq!(s.prep_hours, Some(0.), "{s:?}");
        held -= 8;
    }
}

#[test]
fn automatic_schedule_gathers_barter_stock_before_buying_a_recipe_ingredient() {
    const FLUX: &str = "Test:Flux";
    let mut c = shop_catalog();
    c.items.insert(FLUX.into(), item(FLUX));
    let mut mining = smithing_fixture().mining_recipes.remove(ORE).unwrap();
    mining.id = FLUX.into();
    mining.product = item_qty(FLUX);
    c.mining_recipes.insert(FLUX.into(), mining);
    let order = c.shop_purchases.get_mut("order").unwrap();
    order.costs.items = vec![item_qty(FLUX)];
    order.costs.currencies.clear();
    c.acquisition_index = AcquisitionIndex::build(&c);
    let p = PlayerProfile::default();
    let runner = SimRunner::new(Arc::new(c), p.clone());
    let mut req = ChainRequest::new(p, smelt(SkillLoadout::default()).target);
    req.mode = CalcMode::AfkSchedule;
    req.objective = ObjectiveMetric::BestAfkSchedule;
    req.fund_gp = true;
    req.stage1_trials = 8;
    for schedule in [
        AfkSchedule::Repeating(vec![0.1, 0.1]),
        AfkSchedule::SingleWindow {
            hours: 0.1,
            offline_cap_hours: None,
        },
    ] {
        let result = runner
            .optimize_afk_schedule(&req, &schedule, &SimJobToken::new())
            .unwrap();
        assert_eq!(
            result.blocks[0].items_produced.get(FLUX),
            Some(&1.),
            "{:?}",
            result
                .blocks
                .iter()
                .map(|b| (&b.item_id, &b.stall_reason))
                .collect::<Vec<_>>()
        );
        assert_eq!(result.blocks[1].items_produced[BAR], 4.);
        assert_eq!(result.shop_orders[0].paid[FLUX], 1);
    }
    let r = runner
        .optimize_afk_schedule(&req, &AfkSchedule::Continuous, &SimJobToken::new())
        .unwrap();
    // Mining gives 10 barter items/hour worth four ore each. Smelting
    // consumes 60/hour, so allocate 14.4 hours to mining and 9.6 to crafting.
    assert!((r.blocks[0].block_hours - 14.4).abs() < 1e-6);
    assert_eq!(r.blocks[1].items_produced[BAR], 576.);
    assert_eq!(r.shop_orders[0].paid[FLUX], 144);
}

#[test]
fn a_random_ore_in_the_first_window_funds_only_that_trials_bar_in_the_second() {
    let mut c = smithing_fixture();
    c.mining_recipes.get_mut(ORE).unwrap().base_product_chance = 0.45;
    let mine = ScheduleStepCandidate {
        node_path_key: "ore".into(),
        item_id: ORE.into(),
        activity_label: "Mine".into(),
        target: ChainTarget::SkillAction(SkillActionTarget::Mining {
            recipe_id: ORE.into(),
        }),
        loadout: SkillLoadout::default(),
        is_input_bounded: false,
    };
    let report = evaluate_afk_schedule_plan(
        &c,
        &PlayerProfile::default(),
        &AfkSchedule::Repeating(vec![0.1, 0.1]),
        &[mine, smelt(SkillLoadout::default())],
        Some(SMITHING),
        64,
        9876,
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    let mean_ore = report.blocks[0].items_produced[ORE];
    assert!(mean_ore > 0. && mean_ore < 1., "{mean_ore}");
    assert_eq!(
        report.blocks[1]
            .items_produced
            .get(BAR)
            .copied()
            .unwrap_or(0.),
        mean_ore
    );
    assert_eq!(
        report.blocks[1].stock_requirements[0].available_at_block_start,
        mean_ore
    );
    assert_eq!(report.blocks[1].xp_by_skill[SMITHING], mean_ore * 10.);
}

fn mill_runner(mine: bool, held: u64) -> (SimRunner, PlayerProfile) {
    let mut c = smithing_fixture();
    if !mine {
        c.mining_recipes.clear();
    }
    c.artisan_recipes.clear();
    c.grain_mill_recipes.insert(
        BAR.into(),
        mi2_data::GrainMillRecipe {
            id: BAR.into(),
            display_name: "Mill".into(),
            icon: String::new(),
            category: None,
            base_experience: 10.,
            product: item_qty(BAR),
            ingredients: CostBundle {
                items: vec![item_qty(ORE)],
                currencies: vec![],
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.acquisition_index = AcquisitionIndex::build(&c);
    let mut p = PlayerProfile {
        afk_schedule: AfkSchedule::Repeating(vec![0.1, 0.1]),
        ..Default::default()
    };
    p.owned_pool.set_bank_quantity(ORE, held);
    (SimRunner::new(Arc::new(c), p.clone()), p)
}

#[test]
fn passive_root_runs_only_after_an_active_input_arrives() {
    for (mine, held) in [(false, 1), (true, 0)] {
        let (runner, p) = mill_runner(mine, held);
        let mut req = ChainRequest::new(
            p.clone(),
            ChainTarget::Passive(mi2_sim::passive::PassiveTarget::GrainMill {
                recipe_id: BAR.into(),
            }),
        );
        req.mode = CalcMode::AfkSchedule;
        req.fund_gp = true;
        req.objective = ObjectiveMetric::BestAfkSchedule;
        let r = runner
            .optimize_afk_schedule(&req, &p.afk_schedule, &SimJobToken::new())
            .unwrap();
        assert_eq!(
            r.true_xp_per_day, 1200.,
            "mine={mine} {:?}",
            r.xp_by_skill_per_day
        );
        assert_eq!(r.xp_by_skill_per_day["MelvorBase:Farming"], 1200.);
        if mine {
            assert!(r.true_total_xp_per_day > r.true_xp_per_day);
        }
    }
}

#[test]
fn schedule_aware_farming_ranking_checks_one_window_of_stock() {
    let (runner, p) = mill_runner(true, 0);
    let rows = runner
        .rank_skill_methods_with_config(
            &p,
            Some("MelvorBase:Farming"),
            ObjectiveMetric::BestAfkSchedule,
            RankingSimOptions {
                schedule_aware: true,
                use_bank_stock: true,
                optimize_owned_gear: false,
                include_craft_ups: false,
                dynamic_leveling: false,
                trials: 4,
                steady_state_hours: 1.,
                ..Default::default()
            },
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap();
    let mill = rows.iter().find(|row| row.target_id == BAR).unwrap();
    assert_eq!(mill.afk_xp_per_day, Some(1200.));
}

#[test]
fn checked_full_stock_beats_an_unnecessary_mining_window() {
    let mut c = smithing_fixture();
    let ore = c.mining_recipes.get_mut(ORE).unwrap();
    ore.base_interval = 36_000.;
    ore.base_experience = 0.;
    c.items.get_mut(BAR).unwrap().sells_for.quantity = 3;
    let bar = c.artisan_recipes.get_mut(BAR).unwrap();
    bar.base_interval = 36_000.;
    bar.base_experience = 1.;
    c.acquisition_index = AcquisitionIndex::build(&c);
    let mut profile = PlayerProfile::default();
    // 50 + 350 crafts fit. The 5% screening cushion suggests gathering
    // because 354 ore remains when the second window starts.
    profile.owned_pool.set_bank_quantity(ORE, 404);
    let runner = SimRunner::new(Arc::new(c), profile.clone());
    let mut req = ChainRequest::new(profile, smelt(SkillLoadout::default()).target);
    req.mode = CalcMode::AfkSchedule;
    req.stage1_trials = 8;
    let schedule = AfkSchedule::Repeating(vec![0.5, 3.5]);
    for objective in [
        ObjectiveMetric::EffectiveTargetXpPerHr,
        ObjectiveMetric::TotalXpPerHr,
        ObjectiveMetric::TrueNetGpPerHr,
        ObjectiveMetric::BestAfkSchedule,
    ] {
        req.objective = objective;
        let report = runner
            .optimize_afk_schedule(&req, &schedule, &SimJobToken::new())
            .unwrap();
        let baseline = report.baseline_evaluation.as_ref().unwrap();
        assert_eq!(baseline.true_target_xp_per_day, 2400.);
        assert_eq!(
            report.true_xp_per_day, baseline.true_target_xp_per_day,
            "{objective:?}"
        );
        assert_eq!(report.true_net_gp_per_day, baseline.true_net_gp_per_day);
        assert_eq!(report.total_idle_waste_hours, 0.);
        assert_eq!(report.blocks[0].items_produced[BAR], 50.);
        assert_eq!(report.blocks[1].items_produced[BAR], 350.);
        // The three-window baseline mines in the middle, so the search
        // must also find and score the fully stocked assignment itself.
        let split = AfkSchedule::Repeating(vec![0.25, 0.25, 3.5]);
        let checked = runner
            .optimize_afk_schedule(&req, &split, &SimJobToken::new())
            .unwrap();
        assert_eq!(checked.true_xp_per_day, 2400., "split {objective:?}");
        assert_eq!(checked.true_net_gp_per_day, baseline.true_net_gp_per_day);
        assert_eq!(
            checked
                .blocks
                .iter()
                .map(|b| b.completed_actions)
                .sum::<f64>(),
            400.
        );
        assert!(checked.blocks.iter().all(|b| b.item_id == BAR));
    }
}

#[test]
fn afk_prep_cannot_claim_the_same_ore_twice() {
    let mut c = shop_catalog();
    c.shop_purchases.clear();
    c.quests.insert(
        "Gift".into(),
        mi2_data::Quest {
            id: "Gift".into(),
            display_name: "Gift".into(),
            description: None,
            category: None,
            step_count: 0,
            ignore_completion: false,
            steps: vec![],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            rewards: mi2_data::QuestRewards {
                items: vec![ItemQty {
                    item_id: ORE.into(),
                    quantity: 6,
                }],
                ..Default::default()
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let mut p = PlayerProfile::default();
    p.claimable_quests.insert("Gift".into());
    let report = two_windows(c, p);
    let first = report.blocks[0].supplies.as_ref().unwrap();
    let next = report.blocks[1].supplies.as_ref().unwrap();
    assert_eq!(first.prep_hours, Some(0.), "{first:?}");
    assert_eq!(next.prep_hours, None, "{next:?}");
    assert!(!next.warnings.is_empty());
    assert_eq!(first.stocked_starts + next.stocked_starts, 0);
}
