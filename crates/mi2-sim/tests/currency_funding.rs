use mi2_data::acquisition::AcquisitionIndex;
use mi2_data::profile::PlayerProfile;
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    ArtisanRecipe, ChanceItemQty, CostBundle, Currency, CurrencyQty, GameCatalog, Item,
    ItemCapabilities, ItemQty, ItemUpgrade, Quest, QuestRewards, ShopProvides, ShopPurchase,
};
use mi2_sim::chain::{
    CalcMode, ChainNodeOverride, ChainRequest, ChainSimulationReport, ChainTarget,
};
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::runner::{SimJobToken, SimRunner};
use mi2_sim::skills::ProgressionMode;
use std::sync::Arc;
const GP: &str = "MelvorBase:GoldPieces";
const TOKEN: &str = "MelvorBase:Token";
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
    req.fund_gp = true;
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

fn price(id: &str) -> CurrencyQty {
    CurrencyQty {
        currency_id: id.into(),
        quantity: 5,
    }
}
fn fixture(id: &str) -> GameCatalog {
    let mut c = GameCatalog::default();
    for key in [ORE, FINISHED] {
        c.items.insert(key.into(), item(key));
    }
    c.currencies.insert(
        id.into(),
        Currency {
            id: id.into(),
            display_name: id.into(),
            display_name_short: id.into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    c.shop_purchases.insert(
        "Buy".into(),
        ShopPurchase {
            id: "Buy".into(),
            display_name: "Buy".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            provides: ShopProvides {
                items: vec![item_qty(ORE)],
                ..Default::default()
            },
            costs: CostBundle {
                items: vec![],
                currencies: vec![price(id)],
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let r = recipe("Forge", &[ORE], &[FINISHED]);
    c.artisan_recipes.insert(r.id.clone(), r);
    c
}
#[test]
fn shop_token_funding() {
    let sim = runner(fixture(TOKEN));
    let mut req = request(FINISHED, 2);
    req.profile.owned_pool.set_currency(TOKEN, 9);
    assert_eq!(run(&sim, &req).output_quantity, 0.);
    req.profile.owned_pool.set_currency(TOKEN, 10);
    assert_eq!(run(&sim, &req).output_quantity, 2.);
    req.self_supply_quantity = true;
    assert_eq!(run(&sim, &req).output_quantity, 0.);
}
#[test]
fn shop_gold_funding() {
    let sim = runner(fixture(GP));
    let mut req = request(FINISHED, 2);
    req.profile.owned_pool.set_currency(GP, 10);
    let paid = run(&sim, &req);
    assert_eq!(paid.output_quantity, 2.);
    assert_eq!(paid.direct_gp, 10.);
    req.profile.owned_pool.set_currency(GP, 9);
    assert_eq!(run(&sim, &req).goal_completed_trials, Some(0));
}

#[test]
fn old_gold_wallet_funds_shop_inputs_without_duplicating_the_balance() {
    let sim = runner(fixture(GP));
    let mut req = request(FINISHED, 2);
    req.profile.owned_pool.set_currency("MelvorBase:GP", 10);
    let paid = run(&sim, &req);
    assert_eq!(paid.output_quantity, 2.);
    assert_eq!(paid.direct_gp, 10.);
    req.profile.owned_pool.set_currency("MelvorBase:GP", 9);
    assert_eq!(run(&sim, &req).goal_completed_trials, Some(0));
}
#[test]
fn level_requires_shop_funding() {
    let sim = runner(fixture(GP));
    let mut req = request(FINISHED, 1);
    req.mode = CalcMode::TargetLevel {
        skill_id: Some(SMITHING.into()),
        target_level: 2,
    };
    let rep = run(&sim, &req);
    assert!(rep.xp_by_skill.is_empty(), "{:?}", rep.xp_by_skill);
}
#[test]
fn stock_upgrade_honors_both_inputs() {
    let mut c = fixture(GP);
    c.artisan_recipes.clear();
    c.item_upgrades.insert(
        "Improve".into(),
        ItemUpgrade {
            id: "Improve".into(),
            upgraded_item: FINISHED.into(),
            costs: CostBundle {
                items: vec![item_qty(ORE)],
                currencies: vec![price(GP)],
            },
            quantity_per_upgrade: 1,
            root_items: vec![ORE.into()],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    let sim = runner(c.clone());
    let mut req = request(FINISHED, 1);
    req.mode = CalcMode::MaxFromStock;
    req.profile.owned_pool.set_bank_quantity(ORE, 3);
    req.profile.owned_pool.set_currency(GP, 9);
    let paid = run(&sim, &req);
    assert_eq!(paid.output_quantity, 1.);
    assert_eq!(paid.direct_gp, 5.);
    let costs = &mut c.item_upgrades.get_mut("Improve").unwrap().costs;
    costs.currencies.push(price(GP));
    costs.items.push(item_qty(ORE));
    let doubled = runner(c);
    assert_eq!(run(&doubled, &req).output_quantity, 0.);
    req.profile.owned_pool.set_currency(GP, 20);
    let ore_limited = run(&doubled, &req);
    assert_eq!(ore_limited.output_quantity, 1.);
    assert_eq!(ore_limited.direct_gp, 10.);
}
fn gift_catalog() -> GameCatalog {
    let mut c = fixture(TOKEN);
    c.quests.insert(
        "Gift".into(),
        Quest {
            id: "Gift".into(),
            display_name: "Gift".into(),
            description: None,
            category: None,
            step_count: 0,
            ignore_completion: false,
            steps: vec![],
            visual_required: Default::default(),
            visual_recommended: Default::default(),
            rewards: QuestRewards {
                currencies: vec![price(TOKEN)],
                ..Default::default()
            },
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c
}

fn item_goal(id: &str, quantity: u64) -> PlannerRequest {
    PlannerRequest {
        profile: PlayerProfile::default(),
        goal: Goal::Item {
            item_id: id.into(),
            quantity,
            final_bank: false,
        },
        max_upgrades: 0,
        setup_hours: 0.,
        excluded_skills: Default::default(),
        deep: false,
    }
}

fn gift_requirement() -> Requirement {
    Requirement {
        kind: RequirementKind::QuestComplete {
            quest_id: "Gift".into(),
        },
        is_or: false,
    }
}

#[test]
fn planner_claims_earned_reward_before_pricing_a_gated_recipe() {
    let mut c = gift_catalog();
    c.shop_purchases.clear();
    c.quests
        .get_mut("Gift")
        .unwrap()
        .rewards
        .items
        .push(item_qty(ORE));
    let forge = c.artisan_recipes.get_mut("Forge").unwrap();
    forge.requirements.push(gift_requirement());
    forge.ingredients.currencies.push(price(TOKEN));
    let sim = runner(c);
    let mut req = item_goal(FINISHED, 1);
    let plan = |r: &PlannerRequest| plan_route(&sim, r, &SimJobToken::new()).unwrap();
    assert!(plan(&req).fastest.is_none());
    req.profile.claimable_quests.insert("Gift".into());
    let report = plan(&req);
    let best = report
        .fastest
        .unwrap_or_else(|| panic!("{:?}", report.rejected));
    assert!(best.upgrades.is_empty());
    assert_eq!(best.steps.len(), 2, "{best:?}");
    assert_eq!(best.steps[0].step.activity_id, "quest:Gift");
    assert_eq!(best.steps[1].step.outputs[FINISHED], 1);
    assert!(req.profile.claimable_quests.contains("Gift"));
    assert!(!req.profile.has_completed_quest("Gift"));
    req.profile.complete_quest("Gift");
    assert!(plan(&req).fastest.is_none());
}

#[test]
fn quest_gate_unlocks_and_funds_a_required_shop_tier_without_spending_an_upgrade() {
    let mut c = gift_catalog();
    let mut pending = gift_requirement();
    pending.is_or = true;
    c.shop_purchases.get_mut("Buy").unwrap().requirements = vec![
        Requirement {
            kind: RequirementKind::Level {
                skill_id: SMITHING.into(),
                level: 99,
            },
            is_or: false,
        },
        pending,
    ];
    c.artisan_recipes
        .get_mut("Forge")
        .unwrap()
        .requirements
        .push(Requirement {
            kind: RequirementKind::ShopPurchase {
                purchase_id: "Buy".into(),
                amount: 1,
            },
            is_or: false,
        });
    let sim = runner(c);
    let mut req = item_goal(FINISHED, 1);
    let plan = |r: &PlannerRequest| plan_route(&sim, r, &SimJobToken::new()).unwrap();
    assert!(plan(&req).fastest.is_none());
    req.profile.claimable_quests.insert("Gift".into());
    let report = plan(&req);
    let best = report
        .fastest
        .unwrap_or_else(|| panic!("{:?}", report.rejected));
    assert!(best.upgrades.is_empty());
    assert_eq!(best.steps.len(), 3, "{best:?}");
    assert_eq!(best.steps[0].step.activity_id, "quest:Gift");
    assert_eq!(best.steps[1].step.currencies_spent[TOKEN], 5);
    assert_eq!(best.steps[2].step.outputs[FINISHED], 1);
}

#[test]
fn planner_cannot_repeat_a_pending_reward_for_a_larger_item_goal() {
    let mut c = gift_catalog();
    c.shop_purchases.clear();
    c.quests
        .get_mut("Gift")
        .unwrap()
        .rewards
        .items
        .push(item_qty(ORE));
    let sim = runner(c);
    for quantity in [1, 2] {
        let mut req = item_goal(ORE, quantity);
        req.profile.claimable_quests.insert("Gift".into());
        let report = plan_route(&sim, &req, &SimJobToken::new()).unwrap();
        if quantity == 1 {
            let best = report
                .fastest
                .unwrap_or_else(|| panic!("{:?}", report.rejected));
            assert_eq!(best.steps.len(), 1);
            assert_eq!(best.steps[0].step.activity_id, "quest:Gift");
            assert_eq!(best.steps[0].step.outputs[ORE], 1);
            assert_eq!(best.steps[0].step.currencies_gained[TOKEN], 5);
        } else {
            assert!(report.fastest.is_none());
        }
    }
}

#[test]
fn one_time_currency_is_bounded() {
    let sim = runner(gift_catalog());
    let mut req = request(FINISHED, 1);
    req.node_overrides.insert(
        TOKEN.into(),
        ChainNodeOverride {
            source_id: Some("quest:Gift".into()),
            ..Default::default()
        },
    );
    assert_eq!(run(&sim, &req).output_quantity, 0.);
    req.profile.claimable_quests.insert("Gift".into());
    assert_eq!(run(&sim, &req).output_quantity, 1.);
    req.mode = CalcMode::TargetQuantity(2);
    assert_eq!(run(&sim, &req).output_quantity, 0.);
    req.mode = CalcMode::TargetQuantity(1);
    req.profile.complete_quest("Gift");
    assert_eq!(run(&sim, &req).output_quantity, 0.);
}

#[test]
fn pending_quest_bundle_funds_siblings_once_and_unlocks_the_next_step_at_claim() {
    use mi2_sim::planner::ledger::Ledger;

    let mut c = gift_catalog();
    c.shop_purchases.clear();
    c.quests
        .get_mut("Gift")
        .unwrap()
        .rewards
        .items
        .push(item_qty(ORE));
    c.artisan_recipes
        .get_mut("Forge")
        .unwrap()
        .ingredients
        .currencies
        .push(price(TOKEN));
    c.acquisition_index = AcquisitionIndex::build(&c);
    let mut req = request(FINISHED, 1);
    let sim = runner(c.clone());
    assert_eq!(run(&sim, &req).output_quantity, 0.);
    req.profile.active_quest_steps.insert("Gift".into(), 0);
    assert_eq!(run(&sim, &req).output_quantity, 0.);
    req.profile.active_quest_steps.clear();
    req.profile.claimable_quests.insert("Gift".into());
    let r = run(&sim, &req);
    assert_eq!(r.output_quantity, 1., "{:?}", r.warnings);
    assert!(r.warnings.iter().any(|w| w.contains("Claim ")));

    let mut bank = Ledger::new(req.profile.clone(), Default::default());
    let apply = |bank: &mut Ledger| {
        bank.apply_chain(&c, &req, None, 42, &SimJobToken::new())
            .unwrap()
    };
    let result = apply(&mut bank);
    assert!(result.complete, "{:?}", result.warnings);
    assert!(bank.profile.has_completed_quest("Gift"));
    assert!(bank.profile.claimable_quests.is_empty());
    assert_eq!(
        bank.steps
            .iter()
            .filter(|step| step.step.activity_id == "quest:Gift")
            .count(),
        1
    );
    assert_eq!(bank.profile.owned_pool.bank_quantity(ORE), 0);
    assert_eq!(bank.profile.owned_pool.currency(TOKEN), 0);
    assert_eq!(bank.profile.owned_pool.bank_quantity(FINISHED), 1);
    assert!(!apply(&mut bank).complete);
    assert_eq!(bank.profile.owned_pool.bank_quantity(FINISHED), 1);
    assert!(req.profile.claimable_quests.contains("Gift"));
}

#[test]
fn one_time_item_requires_a_pending_claim_and_does_not_set_a_recurring_rate() {
    let mut c = gift_catalog();
    c.shop_purchases.clear();
    c.quests
        .get_mut("Gift")
        .unwrap()
        .rewards
        .items
        .push(ItemQty {
            item_id: ORE.into(),
            quantity: 150,
        });
    let sim = runner(c);
    let mut req = request(ORE, 1);
    req.node_overrides.insert(
        ORE.into(),
        ChainNodeOverride {
            source_id: Some("quest:Gift".into()),
            ..Default::default()
        },
    );
    assert_eq!(run(&sim, &req).output_quantity, 0.);
    req.preview_locked = true;
    let preview = run(&sim, &req);
    assert!(!preview.root.requirement_status.is_unlocked());
    assert_eq!(preview.output_quantity, 150.);
    req.preview_locked = false;
    req.node_overrides.clear();
    req.profile.claimable_quests.insert("Gift".into());
    req.mode = CalcMode::TargetQuantity(150);
    let actual = run(&sim, &req);
    assert_eq!(actual.root.source_id, "quest:Gift");
    assert_eq!(actual.output_quantity, 150.);
    req.mode = CalcMode::TargetQuantity(151);
    assert_eq!(run(&sim, &req).goal_completed_trials, Some(0));
    req.mode = CalcMode::SteadyState;
    assert_ne!(run(&sim, &req).root.source_id, "quest:Gift");
}

#[test]
fn stock_shared_gold_is_spent_once() {
    let mut c = fixture(GP);
    c.shop_purchases.clear();
    let mut ore = recipe("Refine", &["Raw"], &[ORE]);
    c.items.insert("Raw".into(), item("Raw"));
    ore.ingredients.currencies.push(price(GP));
    c.artisan_recipes.insert(ore.id.clone(), ore);
    c.artisan_recipes
        .get_mut("Forge")
        .unwrap()
        .ingredients
        .currencies
        .push(price(GP));
    let sim = runner(c);
    let mut req = request(FINISHED, 1);
    req.mode = CalcMode::MaxFromStock;
    req.profile.owned_pool.set_bank_quantity("Raw", 1);
    req.profile.owned_pool.set_currency(GP, 10);
    assert_eq!(run(&sim, &req).output_quantity, 1.);
    req.profile.owned_pool.set_currency(GP, 5);
    assert_eq!(run(&sim, &req).output_quantity, 0.);
}

fn check_direct_currency(id: &str) {
    let mut c = fixture(id);
    c.shop_purchases.clear();
    let r = c.artisan_recipes.get_mut("Forge").unwrap();
    r.ingredients.currencies.push(price(id));
    let sim = runner(c);
    let mut req = request(FINISHED, 2);
    req.profile.owned_pool.set_bank_quantity(ORE, 2);
    req.profile.owned_pool.set_currency(id, 9);
    req.mode = CalcMode::MaxFromStock;
    assert_eq!(run(&sim, &req).output_quantity, 1., "{id}");
    req.mode = CalcMode::TargetQuantity(2);
    assert_eq!(run(&sim, &req).output_quantity, 0., "{id}");
}

#[test]
fn direct_token_ingredient() {
    check_direct_currency(TOKEN);
}

#[test]
fn direct_gold_ingredient() {
    check_direct_currency(GP);
}

#[test]
fn steady_state_prices_shop_gold() {
    let sim = runner(fixture(GP));
    let mut req = request(FINISHED, 1);
    req.mode = CalcMode::SteadyState;
    let rep = run(&sim, &req);
    assert!(rep.output_quantity > 0.);
    assert_eq!(rep.direct_gp, 5. * rep.output_quantity);
}

#[test]
fn level_token_funding() {
    let sim = runner(fixture(TOKEN));
    let mut req = request(FINISHED, 1);
    req.mode = CalcMode::TargetLevel {
        skill_id: Some(SMITHING.into()),
        target_level: 2,
    };
    req.profile.owned_pool.set_currency(TOKEN, 25);
    assert_eq!(run(&sim, &req).xp_by_skill[SMITHING], 100.);
    req.self_supply_quantity = true;
    assert!(run(&sim, &req).xp_by_skill.is_empty());
}

#[test]
fn a_single_currency_batch_pays_for_two_different_steps() {
    use mi2_data::{CurrencyRange, ThievingLocation, ThievingRecipe};
    let mut cat = fixture(GP);
    cat.artisan_recipes
        .get_mut("Forge")
        .unwrap()
        .ingredients
        .currencies
        .push(price(GP));
    cat.thieving_locations.insert(
        "MelvorBase:TownSquare".to_string(),
        ThievingLocation {
            id: "MelvorBase:TownSquare".to_string(),
            display_name: "Town Square".to_string(),
            icon: String::new(),
            available_distractions: Vec::new(),
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );
    cat.thieving_recipes.insert(
        "MelvorBase:PickpocketMerchant".to_string(),
        ThievingRecipe {
            id: "MelvorBase:PickpocketMerchant".to_string(),
            display_name: "Merchant".to_string(),
            icon: String::new(),
            category: "MelvorBase:TownSquare".to_string(),
            recipe_type: None,
            base_experience: 15.0,
            base_interval: 3_000.0,
            stages: 1,
            damage: 0,
            perception: 1.0,
            base_currency_loot_chance: 1.0,
            currency_reward: Some(CurrencyRange {
                currency_id: "MelvorBase:GoldPieces".to_string(),
                min_quantity: 100,
                max_quantity: 100,
            }),
            base_common_loot_chance: 0.0,
            common_drop_table: Vec::new(),
            base_rare_loot_chance: 0.0,
            rare_drop_table: Vec::new(),
            completion_drop_table: Vec::new(),
            heist_bonuses: Vec::new(),
            requirements: Vec::new(),
            access_requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let sim = runner(cat);
    let mut req = request(FINISHED, 1);
    req.objective = mi2_sim::chain::ObjectiveMetric::FastestTime;
    req.profile.set_skill_level("MelvorBase:Thieving", 99);
    let rep = run(&sim, &req);
    assert_eq!(rep.goal_completed_trials, Some(2), "{:?}", rep.warnings);
    assert_eq!(rep.xp_by_skill["MelvorBase:Thieving"], 15.);
    assert_eq!(rep.direct_gp, 10.);
    assert!((rep.active_hours * 3600. - 4.).abs() < 1e-8);
    req.profile.owned_pool.set_currency(GP, 10);
    let banked = run(&sim, &req);
    assert_eq!(banked.goal_completed_trials, Some(2));
    assert!(!banked.xp_by_skill.contains_key("MelvorBase:Thieving"));
    assert!((banked.active_hours * 3600. - 1.).abs() < 1e-8);
    req.self_supply_quantity = true;
    let own = run(&sim, &req);
    assert_eq!(own.xp_by_skill["MelvorBase:Thieving"], 15.);
}

const LOG: &str = "MelvorBase:NormalLog";
fn harvest_catalog() -> GameCatalog {
    let mut c = fixture(GP);
    let mut wood = item(LOG);
    wood.sells_for.quantity = 3;
    c.items.insert(LOG.into(), wood);
    c.woodcutting_recipes.insert(
        "Tree".into(),
        mi2_data::WoodcuttingRecipe {
            id: "Tree".into(),
            display_name: "Tree".into(),
            icon: String::new(),
            category: Some("MelvorBase:Trees".into()),
            subcategory: None,
            base_experience: 1.,
            base_interval: 1000.,
            product: item_qty(LOG),
            base_max_health: 1,
            random_products_per_hit: vec![],
            random_products_per_cut: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c
}

#[test]
fn finite_gold_sells_only_new_units_after_harvest_with_full_change() {
    use mi2_data::profile::AfkSchedule;
    use mi2_sim::planner::ledger::Ledger;
    let sim = runner(harvest_catalog());
    let mut req = request(FINISHED, 2);
    req.objective = mi2_sim::chain::ObjectiveMetric::FastestTime;
    req.profile.owned_pool.set_bank_quantity(LOG, 20);
    for (starting, sold, change) in [(0, 4, 2), (1, 3, 0), (9, 1, 2), (10, 0, 0)] {
        req.profile.owned_pool.set_currency(GP, starting);
        let mut ledger = Ledger::new(req.profile.clone(), AfkSchedule::Continuous);
        let paid = ledger
            .apply_chain(sim.catalog(), &req, None, 123, &SimJobToken::new())
            .unwrap();
        assert!(paid.complete, "{starting} GP. {:?}", paid.warnings);
        assert_eq!(ledger.profile.owned_pool.bank_quantity(LOG), 20);
        assert_eq!(ledger.profile.owned_pool.currency(GP), change);
        assert_eq!(ledger.profile.owned_pool.bank_quantity(FINISHED), 2);
        let report = run(&sim, &req);
        assert_eq!(report.goal_completed_trials, Some(2));
        assert_eq!(report.output_gp, 20.);
        assert_eq!(report.direct_gp, 10.);
        assert_eq!(report.byproduct_gp, (sold * 3) as f64);
        assert_eq!(report.root.earned_gp, 0.);
        let sale = report.root.children[0]
            .children
            .iter()
            .find(|n| n.item_id == GP)
            .map_or(0., |n| n.earned_gp);
        assert_eq!(sale, (sold * 3) as f64);
        let net = report.true_net_gp_per_hr * report.denominator_hours;
        assert!((net - (report.output_gp + change as f64 - starting as f64)).abs() < 1e-8);
        assert_eq!(
            ledger
                .steps
                .iter()
                .filter(|s| s.step.activity_id == "Tree")
                .map(|s| s.step.actions)
                .sum::<u64>(),
            sold
        );
        if sold != 0 {
            let sale = ledger
                .steps
                .iter()
                .position(|s| s.step.activity_id.starts_with("sell:"))
                .unwrap();
            assert!(sale > 0 && sale + 1 < ledger.steps.len());
            assert_eq!(ledger.steps[sale].step.inputs[LOG], sold);
            assert_eq!(ledger.steps[sale].step.currencies_gained[GP], sold * 3);
            assert!(ledger.steps[sale - 1].finish_hours <= ledger.steps[sale].start_hours);
        }
    }
}

#[test]
fn selling_to_a_gold_goal_credits_the_output_once() {
    let sim = runner(harvest_catalog());
    let mut req = request(FINISHED, 10);
    req.target = ChainTarget::Currency {
        currency_id: GP.into(),
    };
    let out = run(&sim, &req);
    assert_eq!(out.output_gp, 12.);
    assert_eq!(out.root.earned_gp, 0.);
    assert_eq!(out.byproduct_gp, 0.);
    assert_eq!(out.direct_gp, 0.);
    assert!((out.true_net_gp_per_hr * out.denominator_hours - 12.).abs() < 1e-8);
}

#[test]
fn money_compares_new_sale_proceeds_with_a_free_recipe() {
    let mut c = harvest_catalog();
    let mut slow = recipe("Free", &[], &[FINISHED]);
    slow.base_interval = 4000.;
    c.artisan_recipes.insert(slow.id.clone(), slow);
    let sim = runner(c);
    let mut req = request(FINISHED, 1);
    req.objective = mi2_sim::chain::ObjectiveMetric::TrueNetGpPerHr;
    let r = run(&sim, &req);
    // Two seconds to cut the logs and one to forge. The five-GP
    // payment leaves one GP change in addition to the ten-GP item.
    assert_eq!(r.goal_completed_trials, Some(2));
    assert!(
        (r.true_net_gp_per_hr - 13_200.).abs() < 1e-6,
        "{}",
        r.true_net_gp_per_hr
    );
    req.profile.locked_bank_items.insert(LOG.into());
    let other = run(&sim, &req);
    assert!((other.true_net_gp_per_hr - 9_000.).abs() < 1e-6);
}
#[test]
fn locked_stacks_quest_cuts_and_zero_price_goods_are_never_proposed_for_sale() {
    for case in ["locked", "quest", "free", "gated"] {
        let mut catalog = harvest_catalog();
        let mut req = request(FINISHED, 2);
        req.profile.owned_pool.set_bank_quantity(LOG, 100);
        match case {
            "locked" => {
                req.profile.locked_bank_items.insert(LOG.into());
            }
            "quest" => {
                catalog
                    .woodcutting_recipes
                    .get_mut("Tree")
                    .unwrap()
                    .category = Some("MelvorBase:Quests".into())
            }
            "gated" => {
                catalog
                    .woodcutting_recipes
                    .get_mut("Tree")
                    .unwrap()
                    .requirements = vec![mi2_data::requirements::Requirement {
                    kind: mi2_data::requirements::RequirementKind::Level {
                        skill_id: "MelvorBase:Woodcutting".into(),
                        level: 20,
                    },
                    is_or: false,
                }]
            }
            _ => catalog.items.get_mut(LOG).unwrap().sells_for.quantity = 0,
        }
        let r = run(&runner(catalog), &req);
        assert_eq!(r.output_quantity, 0., "{case}");
    }
}

#[test]
fn manual_sale_waits_for_check_in_before_a_shop_upgrade_can_be_used() {
    use mi2_data::profile::AfkSchedule;
    use mi2_sim::planner::ledger::Ledger;
    let sim = runner(harvest_catalog());
    let req = request(FINISHED, 2);
    let mut ledger = Ledger::new(req.profile.clone(), AfkSchedule::Repeating(vec![1.]));
    let result = ledger
        .apply_chain(sim.catalog(), &req, None, 43, &SimJobToken::new())
        .unwrap();
    assert!(result.complete);
    let sale = ledger
        .steps
        .iter()
        .find(|s| s.step.activity_id.starts_with("sell:"))
        .unwrap();
    assert!((sale.start_hours - 1.).abs() < 1e-9);
    assert!((ledger.elapsed_hours - (1. + 2. / 3600.)).abs() < 1e-9);
    assert_eq!(ledger.check_ins, 1);
}

#[test]
fn a_path_specific_harvest_pin_cannot_be_replaced_by_an_automatic_sale() {
    let sim = runner(harvest_catalog());
    let mut req = request(FINISHED, 2);
    req.objective = mi2_sim::chain::ObjectiveMetric::FastestTime;
    req.profile.owned_pool.set_bank_quantity(LOG, 20);
    for (prefix, source, expected) in [
        ("alternate", "bank_stock", 2.),
        (FINISHED, "gather:MelvorBase:Woodcutting:Tree", 2.),
        (FINISHED, "bank_stock", 0.),
    ] {
        req.node_overrides.clear();
        req.node_overrides.insert(
            format!("{prefix}/{ORE}/{GP}/{LOG}"),
            ChainNodeOverride {
                source_id: Some(source.into()),
                ..Default::default()
            },
        );
        assert_eq!(
            run(&sim, &req).output_quantity,
            expected,
            "{prefix}/{source}"
        );
    }
}
