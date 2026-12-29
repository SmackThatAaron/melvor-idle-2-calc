use mi2_data::{
    ArtisanRecipe, ChanceItemQty, CurrencyQty, GameCatalog, HuntingAnimal, HuntingTrapCapability,
    Item, ItemCapabilities, ItemQty,
    acquisition::AcquisitionIndex,
    profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile},
    requirements::{Requirement, RequirementKind},
};
use mi2_sim::{
    chain::{CalcMode, ChainRequest, ChainSimulationReport, ChainTarget, ObjectiveMetric},
    runner::{RankingSimOptions, SimJobToken, SimRunner, SkillRankingRow},
    skills::SkillActionTarget,
};
use std::sync::Arc;

#[path = "hunting_ranking/danger.rs"]
mod danger;
#[path = "hunting_ranking/projection.rs"]
mod projection;
#[path = "hunting_ranking/trap_transitions.rs"]
mod trap_transitions;

fn fixture() -> (GameCatalog, PlayerProfile) {
    let mut catalog = GameCatalog::default();
    let id = "MelvorBase:Trap";
    let mut trap = Item {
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
    };
    trap.capabilities.hunting_trap = Some(HuntingTrapCapability {
        trap_type: "snare".into(),
        trap_bonuses: vec![],
        fail_bonuses: vec![],
    });
    for item in ["pelt", "wood"] {
        catalog.items.insert(
            item.into(),
            Item {
                id: item.into(),
                display_name: item.into(),
                capabilities: ItemCapabilities::default(),
                ..trap.clone()
            },
        );
    }
    catalog.items.insert(id.into(), trap);
    let recipe = ArtisanRecipe {
        id: "MelvorBase:MakeTrap".into(),
        skill_id: "MelvorBase:Smithing".into(),
        display_name: "Make Trap".into(),
        icon: String::new(),
        category: None,
        subcategory: None,
        base_experience: 1.,
        base_interval: 3000.,
        steps: 1,
        ingredients: Default::default(),
        products: vec![ChanceItemQty {
            item_id: id.into(),
            quantity: 1,
            chance: 1.,
            is_collectable: false,
        }],
        requirements: vec![],
        display_requirements: vec![],
        goal_categories: vec![],
    };
    catalog.artisan_recipes.insert(recipe.id.clone(), recipe);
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
            base_min_trap_interval: 1_000.0,
            base_max_trap_interval: 1_000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![ChanceItemQty {
                item_id: "pelt".into(),
                quantity: 1,
                chance: 1.,
                is_collectable: false,
            }],
            surveying_products: Vec::new(),
            rare_species: Vec::new(),
            base_rare_species_chance: 0.0,
            enable_trapless: true,
            trapless_bonuses: Vec::new(),
            trapless_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: "MelvorBase:Hunting".into(),
                    level: 99,
                },
            }],
            requirements: Vec::new(),
            display_requirements: Vec::new(),
        },
    );

    let mut profile = PlayerProfile::default();
    let loadout = profile
        .skill_loadouts
        .entry("MelvorBase:Hunting".into())
        .or_default();
    loadout.trapless_enabled = true;
    loadout.bait = Some(ConsumableSlotConfig::new(
        "MelvorBase:Stale",
        DepletionMode::SelfSustain,
    ));
    (catalog, profile)
}

fn rank(catalog: GameCatalog, profile: &PlayerProfile, use_bank_stock: bool) -> SkillRankingRow {
    rank_by(
        catalog,
        profile,
        use_bank_stock,
        ObjectiveMetric::EffectiveTargetXpPerHr,
    )
}

fn rank_by(
    mut catalog: GameCatalog,
    profile: &PlayerProfile,
    use_bank_stock: bool,
    objective: ObjectiveMetric,
) -> SkillRankingRow {
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    runner
        .rank_skill_methods_with_config(
            profile,
            Some("MelvorBase:Hunting"),
            objective,
            RankingSimOptions {
                use_bank_stock,
                optimize_owned_gear: false,
                trials: 4,
                steady_state_hours: 1.,
                ..Default::default()
            },
            &SimJobToken::new(),
            |_| {},
        )
        .unwrap()
        .remove(0)
}

#[test]
fn bank_first_prices_missing_traps() {
    let (catalog, profile) = fixture();
    for use_bank_stock in [false, true] {
        let row = rank(catalog.clone(), &profile, use_bank_stock);
        assert_eq!(
            row.chain_steps.len(),
            2,
            "unrelated bait must not require prep"
        );
        let craft = row
            .chain_steps
            .iter()
            .find(|step| step.target_id == "MelvorBase:MakeTrap")
            .expect("missing trap crafting step");
        // Two seconds surveying, one tracking, one trapping and three crafting.
        assert!((craft.time_share - 3.0 / 7.0).abs() < 1e-6);
        assert!(
            row.effective_target_xp_per_hr > 0.0,
            "bank={use_bank_stock} xp={} badge={:?}",
            row.effective_target_xp_per_hr,
            row.auto_selected_badge
        );
    }
}

#[test]
fn ready_traps_need_no_crafting() {
    let (catalog, mut profile) = fixture();
    profile.owned_pool.set_bank_quantity("MelvorBase:Trap", 2);
    let row = rank(catalog, &profile, true);
    assert_eq!(row.bank_limited_actions, Some(2));
    assert!(row.effective_target_xp_per_hr > 0.);
    assert_eq!(row.chain_steps.len(), 1);
    assert!((row.sustainable_hours.unwrap() * 3600. - 8.).abs() < 1e-6);
}

fn finite_traps() -> (GameCatalog, PlayerProfile) {
    let (mut catalog, mut profile) = fixture();
    catalog
        .artisan_recipes
        .get_mut("MelvorBase:MakeTrap")
        .unwrap()
        .ingredients
        .items
        .push(ItemQty {
            item_id: "wood".into(),
            quantity: 1,
        });
    profile.owned_pool.set_bank_quantity("wood", 2);
    (catalog, profile)
}

#[test]
fn banked_trap_materials_pay_for_two_catches() {
    let (catalog, profile) = finite_traps();
    let row = rank(catalog, &profile, true);
    assert_eq!(row.bank_limited_actions, Some(2));
    assert!(row.effective_target_xp_per_hr > 0.);
    assert!((row.sustainable_hours.unwrap() * 3600. - 14.).abs() < 1e-6);
    assert!(
        row.chain_steps
            .iter()
            .any(|s| s.target_id == "MelvorBase:MakeTrap")
    );
}

fn hunt_from_stock(mut catalog: GameCatalog, mut profile: PlayerProfile) -> ChainSimulationReport {
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let kit = profile
        .skill_loadouts
        .get_mut("MelvorBase:Hunting")
        .unwrap();
    kit.trapless_enabled = false;
    kit.trap = Some(ConsumableSlotConfig::new(
        "MelvorBase:Trap",
        DepletionMode::SelfSustain,
    ));
    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: "MelvorBase:Boar".into(),
        }),
    );
    req.mode = CalcMode::MaxFromStock;
    req.stage1_trials = 2;
    req.stage2_trials = 3;
    SimRunner::new(Arc::new(catalog), profile)
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap()
}

#[test]
fn stock_crafts_only_the_additional_traps() {
    let (catalog, mut profile) = finite_traps();
    profile.owned_pool.set_bank_quantity("MelvorBase:Trap", 1);
    let rep = hunt_from_stock(catalog, profile);
    assert_eq!(rep.output_quantity, 3.);
    assert!((rep.active_hours * 3600. - 18.).abs() < 1e-6);
    let trap = &rep.root.children[0];
    assert_eq!(trap.qty_demanded, 3.);
    assert_eq!(trap.qty_from_bank, 1.);
    assert_eq!(trap.actions_completed, 2.);
    assert_eq!(trap.children[0].qty_from_bank, 2.);
}

#[test]
fn the_final_failed_attempt_still_spends_a_trap() {
    let (mut catalog, profile) = finite_traps();
    catalog
        .hunting_animals
        .get_mut("MelvorBase:Boar")
        .unwrap()
        .base_trap_success_chance = 0.;
    let rep = hunt_from_stock(catalog, profile);
    assert_eq!(rep.output_quantity, 0.);
    assert_eq!(rep.root.children[0].qty_demanded, 2.);
    assert_eq!(rep.root.children[0].actions_completed, 2.);
    assert!(rep.active_hours * 3600. >= 12. - 1e-6);
    assert!(rep.warnings.iter().any(|s| s.contains("produced no pelt")));
    assert!(
        !rep.warnings
            .iter()
            .any(|s| s.contains("could not complete a batch"))
    );
}

#[test]
fn missing_traps_explain_the_underlying_shortage() {
    let (cat, mut p) = finite_traps();
    p.owned_pool.set_bank_quantity("wood", 0);
    let rep = hunt_from_stock(cat, p);
    assert_eq!(rep.active_hours, 0.);
    assert_eq!(rep.output_quantity, 0.);
    assert!(rep.warnings.iter().any(|s| s.contains("wood")));
}

fn with_renewable_bait(catalog: &mut GameCatalog, profile: &mut PlayerProfile) {
    let id = "MelvorBase:BoarBait";
    catalog.items.insert(
        id.into(),
        Item {
            id: id.into(),
            display_name: "Boar bait".into(),
            ..catalog.items["wood"].clone()
        },
    );
    catalog
        .hunting_animals
        .get_mut("MelvorBase:Boar")
        .unwrap()
        .preferred_bait = Some(id.into());
    let kit = profile
        .skill_loadouts
        .get_mut("MelvorBase:Hunting")
        .unwrap();
    kit.bait = Some(ConsumableSlotConfig::new(id, DepletionMode::SelfSustain));
    add_source(catalog, id);
}

fn add_source(catalog: &mut GameCatalog, id: &str) {
    let name = format!("Gather{id}");
    catalog.mining_recipes.insert(
        name.clone(),
        mi2_data::MiningRecipe {
            id: name.clone(),
            display_name: name,
            icon: String::new(),
            category: None,
            subcategory: None,
            base_experience: 1.,
            base_interval: 1000.,
            base_product_chance: 1.,
            product: ItemQty {
                item_id: id.into(),
                quantity: 1,
            },
            random_products_per_hit: vec![],
            bar_item: None,
            stone_item: None,
            essence_item: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
}

#[test]
fn renewable_trap_ingredients_do_not_disable_a_renewable_bait_source() {
    let (mut catalog, mut profile) = finite_traps();
    add_source(&mut catalog, "wood");
    with_renewable_bait(&mut catalog, &mut profile);
    for use_bank in [false, true] {
        let row = rank(catalog.clone(), &profile, use_bank);
        assert!(
            row.effective_target_xp_per_hr > 0.,
            "bank={use_bank} {:?}",
            row.blocked_reason
        );
        // Both resources can be gathered. Only the initial batch can use
        // the two free wood already on hand. Trapped hunting requires inputs
        // (traps/bait), so it is never tagged core-producer Endless.
        assert!(!row.is_endless);
        assert_eq!(row.uses_bank_stock, use_bank);
        assert_eq!(row.bank_limited_actions, use_bank.then_some(2));
        assert!(
            row.chain_steps
                .iter()
                .any(|s| s.target_id == "GatherMelvorBase:BoarBait")
        );
        assert_eq!(row.calculator_settings.unwrap().mode, CalcMode::SteadyState);
    }
}

#[test]
fn a_finite_trap_supply_still_allows_renewable_bait() {
    let (mut catalog, mut profile) = finite_traps();
    with_renewable_bait(&mut catalog, &mut profile);
    let row = rank(catalog, &profile, true);
    assert!(
        row.effective_target_xp_per_hr > 0.,
        "{:?}",
        row.blocked_reason
    );
    assert_eq!(row.bank_limited_actions, Some(2));
    assert!((row.sustainable_hours.unwrap() * 3600. - 16.).abs() < 1e-6);
    assert!(
        row.chain_steps
            .iter()
            .any(|s| s.target_id == "GatherMelvorBase:BoarBait")
    );
}

fn reopen(
    mut catalog: GameCatalog,
    profile: PlayerProfile,
    row: &SkillRankingRow,
) -> ChainSimulationReport {
    let quote = row.calculator_settings.as_ref().unwrap();
    assert_eq!(quote.mode, CalcMode::SteadyState);
    assert_eq!(quote.use_bank_for_submaterials, quote.fund_gp);
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let mut req = ChainRequest::new(profile.clone(), row.target.clone());
    req.mode = quote.mode.clone();
    req.fund_gp = quote.fund_gp;
    req.objective = quote.objective;
    req.denominator = quote.denominator;
    req.progression_mode = Some(quote.progression_mode);
    req.use_bank_for_submaterials = quote.use_bank_for_submaterials;
    req.steady_state_hours = quote.steady_state_hours;
    req.afk_schedule = Some(quote.afk_schedule.clone());
    req.target_skill_id = Some(row.skill_id.clone());
    if let Some(gear) = &row.recommended_loadout {
        req.profile
            .skill_loadouts
            .insert(row.skill_id.clone(), gear.clone());
    }
    req.stage1_trials = 4;
    req.stage2_trials = 4;
    if let Some(key) = &row.loadout_node_key {
        req.node_overrides.entry(key.clone()).or_default().loadout =
            row.recommended_loadout.clone();
    }
    SimRunner::new(Arc::new(catalog), profile)
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap()
}

#[test]
fn a_locked_trap_recipe_explains_how_to_unlock_it_or_hunt_without_it() {
    let (mut catalog, profile) = fixture();
    catalog
        .items
        .get_mut("MelvorBase:Trap")
        .unwrap()
        .display_name = "Hare snare".into();
    catalog
        .artisan_recipes
        .get_mut("MelvorBase:MakeTrap")
        .unwrap()
        .requirements
        .push(Requirement {
            is_or: false,
            kind: RequirementKind::Level {
                skill_id: "MelvorBase:Smithing".into(),
                level: 53,
            },
        });
    let row = rank(catalog.clone(), &profile, true);
    let report = reopen(catalog, profile, &row);
    assert_eq!(row.blocked_reason, report.blocked_reason);
    let reason = row.blocked_reason.unwrap();
    assert!(
        reason.contains("Hare snare") && reason.contains("Smithing Level 53"),
        "{reason}"
    );
    assert!(
        reason.contains("Trapless") && reason.contains("Hunting Level 99"),
        "{reason}"
    );
}

#[test]
fn a_large_hunt_quote_reopens_with_the_same_bank_and_bait_policy() {
    let (mut catalog, mut profile) = finite_traps();
    with_renewable_bait(&mut catalog, &mut profile);
    profile.owned_pool.set_bank_quantity("wood", 100_000);
    let row = rank(catalog.clone(), &profile, true);
    assert!((row.active_hours * 3600. - 500. * 8.).abs() < 1e-6);
    assert_eq!(row.bank_limited_actions, Some(100_000));
    let report = reopen(catalog, profile, &row);
    assert_eq!(report.root.actions_completed, 500.);
    assert_eq!(report.true_net_gp_per_hr, row.true_net_gp_per_hr);
    assert_eq!(
        report.effective_target_xp_per_hr,
        row.effective_target_xp_per_hr
    );
}

#[test]
fn using_the_last_trap_on_a_failed_catch_still_prices_bait_and_crafting() {
    let (mut catalog, mut profile) = finite_traps();
    with_renewable_bait(&mut catalog, &mut profile);
    catalog
        .hunting_animals
        .get_mut("MelvorBase:Boar")
        .unwrap()
        .base_trap_success_chance = 0.;
    let row = rank(catalog.clone(), &profile, true);
    assert!(
        row.active_hours * 3600. >= 14. - 1e-6,
        "{}",
        row.active_hours * 3600.
    );
    assert!(
        row.blocked_reason
            .as_deref()
            .is_some_and(|s| s.contains("No successful catches"))
    );
    let rep = reopen(catalog, profile, &row);
    assert_eq!(rep.output_quantity, 0.);
    assert_eq!(rep.active_hours, row.active_hours);
    assert_eq!(rep.blocked_reason, row.blocked_reason);
    assert!(rep.warnings.iter().any(|s| s.contains("produced no pelt")));
}

#[test]
fn no_trap_materials_cannot_earn_xp_by_gathering_unusable_bait() {
    let (mut catalog, mut profile) = finite_traps();
    with_renewable_bait(&mut catalog, &mut profile);
    profile.owned_pool.set_bank_quantity("wood", 0);
    let row = rank(catalog.clone(), &profile, true);
    assert_eq!(row.bank_limited_actions, Some(0));
    let rep = reopen(catalog, profile, &row);
    assert_eq!(rep.active_hours, 0.);
    assert_eq!(rep.total_combined_xp_per_hr, 0.);
    assert_eq!(rep.banked_gp, 0.);
    assert!(
        row.blocked_reason
            .as_deref()
            .is_some_and(|r| r.contains("wood"))
    );
}

#[test]
fn finite_hunting_pays_the_trap_recipes_currency_cost() {
    for (wallet, catches) in [(0, 0), (100, 1), (250, 2), (600, 5)] {
        let (mut catalog, mut p) = finite_traps();
        p.owned_pool.set_bank_quantity("wood", 5);
        let gp = "MelvorBase:GoldPieces";
        p.owned_pool.set_currency(gp, wallet);
        catalog
            .artisan_recipes
            .get_mut("MelvorBase:MakeTrap")
            .unwrap()
            .ingredients
            .currencies
            .push(CurrencyQty {
                currency_id: gp.into(),
                quantity: 100,
            });
        let row = rank(catalog.clone(), &p, true);
        assert_eq!(row.bank_limited_actions, Some(catches), "{wallet} GP");
        assert_eq!(row.blocked_reason.is_some(), wallet == 0);
        assert!((row.sustainable_hours.unwrap() * 3600. - catches as f64 * 7.).abs() < 1e-6);
        let rep = reopen(catalog, p, &row);
        assert_eq!(rep.output_quantity, catches as f64);
        assert_eq!(rep.direct_gp, catches as f64 * 100.);
    }
}

#[test]
fn large_self_supplied_hunt_counts_ready_traps_once() {
    for (ready, wood) in [(400, 1_000), (499, 1_000), (800, 1_000), (600, 100_000)] {
        let (mut catalog, mut profile) = finite_traps();
        with_renewable_bait(&mut catalog, &mut profile);
        let trap = "MelvorBase:Trap";
        profile
            .skill_loadouts
            .get_mut("MelvorBase:Hunting")
            .unwrap()
            .trap = Some(ConsumableSlotConfig::new(trap, DepletionMode::SelfSustain));
        profile.owned_pool.set_bank_quantity(trap, ready);
        profile.owned_pool.set_bank_quantity("wood", wood);
        let row = rank(catalog.clone(), &profile, true);
        assert_eq!(
            row.bank_limited_actions,
            Some(ready + wood),
            "{ready} ready"
        );
        let seconds = (ready * 5 + wood * 8) as f64;
        assert!((row.sustainable_hours.unwrap() * 3600. - seconds).abs() < 1e-6);
        let rep = reopen(catalog, profile, &row);
        assert_eq!(rep.output_quantity, 500.);
        assert_eq!(rep.active_hours, row.active_hours);
        // Size and weight rolls modify XP even on a guaranteed catch.
        let per_catch = rep.root.xp_by_skill["MelvorBase:Hunting"] / rep.root.actions_completed;
        assert!((row.bank_target_xp.unwrap() - per_catch * (ready + wood) as f64).abs() < 1e-6);
    }
}

#[test]
fn gathering_after_the_stock_window_does_not_renew_the_ready_traps() {
    for ready in [449, 400, 700] {
        let (mut catalog, mut profile) = finite_traps();
        add_source(&mut catalog, "wood");
        let trap = "MelvorBase:Trap";
        profile
            .skill_loadouts
            .get_mut("MelvorBase:Hunting")
            .unwrap()
            .trap = Some(ConsumableSlotConfig::new(trap, DepletionMode::SelfSustain));
        profile.owned_pool.set_bank_quantity(trap, ready);
        profile.owned_pool.set_bank_quantity("wood", 1_000);
        let row = rank(catalog.clone(), &profile, true);
        assert_eq!(
            row.bank_limited_actions,
            Some(ready + 1_000),
            "{ready} ready"
        );
        let seconds = (ready * 4 + 1_000 * 7) as f64;
        assert!((row.sustainable_hours.unwrap() * 3600. - seconds).abs() < 1e-6);
        let rep = reopen(catalog, profile, &row);
        assert_eq!(rep.active_hours, row.active_hours);
        assert_eq!(rep.root.actions_completed, 450.);
    }
}

#[test]
fn a_banked_intermediate_can_hide_the_entire_wood_bill_in_the_quote() {
    let (mut catalog, mut profile) = finite_traps();
    add_source(&mut catalog, "wood");
    let log = catalog.items["wood"].clone();
    catalog.items.insert(
        "plank".into(),
        Item {
            id: "plank".into(),
            ..log
        },
    );
    let recipe = catalog
        .artisan_recipes
        .get_mut("MelvorBase:MakeTrap")
        .unwrap();
    let mut plank = recipe.clone();
    recipe.ingredients.items[0].item_id = "plank".into();
    plank.id = "MelvorBase:Plank".into();
    plank.products[0].item_id = "plank".into();
    plank.base_interval = 2_000.;
    catalog.artisan_recipes.insert(plank.id.clone(), plank);
    profile.owned_pool.set_bank_quantity("plank", 600);
    profile.owned_pool.set_bank_quantity("wood", 1_000);
    let row = rank(catalog, &profile, true);
    assert_eq!(row.bank_limited_actions, Some(1_600));
    assert!((row.sustainable_hours.unwrap() * 3600. - 13_200.).abs() < 1e-6);
}

#[test]
fn a_stock_window_counts_paid_shop_packs_once_before_selling_for_gp() {
    use mi2_data::{ShopProvides, ShopPurchase};
    let (mut catalog, mut profile) = fixture();
    let trap = "MelvorBase:Trap";
    let gp = "MelvorBase:GoldPieces";
    add_source(&mut catalog, "wood");
    catalog.artisan_recipes.clear();
    let shop = ShopPurchase {
        id: "MelvorBase:Box".into(),
        display_name: "Trap box".into(),
        icon: String::new(),
        description: None,
        subcategory: String::new(),
        provides: ShopProvides {
            items: vec![ItemQty {
                item_id: trap.into(),
                quantity: 5,
            }],
            ..Default::default()
        },
        costs: mi2_data::CostBundle {
            currencies: vec![CurrencyQty {
                currency_id: gp.into(),
                quantity: 10,
            }],
            ..Default::default()
        },
        allow_bulk_purchase: true,
        default_buy_limit: 0,
        requirements: vec![],
        display_requirements: vec![],
    };
    catalog.shop_purchases.insert(shop.id.clone(), shop);
    profile
        .skill_loadouts
        .get_mut("MelvorBase:Hunting")
        .unwrap()
        .trap = Some(ConsumableSlotConfig::new(trap, DepletionMode::SelfSustain));
    profile.owned_pool.set_bank_quantity(trap, 499);
    profile.owned_pool.set_currency(gp, 1_001);
    let row = rank(catalog, &profile, true);
    assert_eq!(row.bank_limited_actions, Some(999));
    assert!((row.sustainable_hours.unwrap() * 3600. - 3_996.).abs() < 1e-6);
}

#[test]
fn bait_override_runs_out_once_without_ending_the_hunt() {
    check_bait_window(false);
}

#[test]
fn bait_depletion_does_not_truncate_a_stack_of_ready_traps() {
    check_bait_window(true);
}

#[test]
fn projecting_ready_traps_only_spends_banked_bait_once() {
    let (mut catalog, mut profile) = finite_traps();
    with_renewable_bait(&mut catalog, &mut profile);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Trap", 10_000);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:BoarBait", 200);
    let row = rank(catalog, &profile, true);
    assert_eq!(row.bank_limited_actions, Some(10_000));
    // Four seconds per hunt plus one second to gather each missing bait.
    assert!((row.sustainable_hours.unwrap() * 3600. - 49_800.).abs() < 1e-6);
}

fn check_bait_window(ready: bool) {
    for bait in [100, 500, 501, 1_234] {
        let (mut catalog, mut profile) = finite_traps();
        with_renewable_bait(&mut catalog, &mut profile);
        catalog
            .hunting_animals
            .get_mut("MelvorBase:Boar")
            .unwrap()
            .bait_modifier_template
            .push(mi2_data::ComponentModifier {
                stat: mi2_data::StatKey {
                    stats_type: "MelvorBase:HuntingAction".into(),
                    name: "FlatTrappingInterval".into(),
                },
                value: -500.,
                local_context: None,
                from_context: None,
                condition: None,
                scaling: None,
            });
        let kit = profile
            .skill_loadouts
            .get_mut("MelvorBase:Hunting")
            .unwrap();
        let slot = kit.bait.as_mut().unwrap();
        slot.depletion_mode = DepletionMode::Deplete;
        slot.quantity_override = Some(bait);
        if ready {
            profile
                .owned_pool
                .set_bank_quantity("MelvorBase:Trap", 10_000);
        } else {
            profile.owned_pool.set_bank_quantity("wood", 10_000);
        }
        let row = rank(catalog.clone(), &profile, true);
        assert_eq!(row.bank_limited_actions, Some(10_000), "{bait} bait");
        // Each bait saves half a second, including the partial final batch.
        let seconds = row.sustainable_hours.unwrap() * 3600.;
        let unboosted = if ready { 40_000. } else { 70_000. };
        assert!(
            (seconds - (unboosted - bait as f64 / 2.)).abs() < 1e-6,
            "{bait}: {seconds}"
        );
        let rep = reopen(catalog, profile, &row);
        assert_eq!(rep.root.actions_completed, 500.);
        let used = rep
            .root
            .consumables
            .iter()
            .find(|c| c.item_id == "MelvorBase:BoarBait")
            .unwrap();
        assert_eq!(used.total_consumed, bait.min(500) as f64);
    }
}

#[test]
fn a_finite_toolbelt_charge_ends_the_bonus_but_can_keep_hunting() {
    use mi2_data::{ToolbeltCapability, TypedData};
    let (mut catalog, mut profile) = finite_traps();
    let tool = "MelvorBase:Tracker";
    let mut item = catalog.items["wood"].clone();
    item.id = tool.into();
    item.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: tool.into(),
        requirements: vec![],
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:GainExperience".into(),
            data: serde_json::json!({"Component":{"Entity":"MelvorBase:Hunting"}}),
        }],
    });
    catalog.items.insert(tool.into(), item);
    profile.owned_pool.set_bank_quantity("wood", 10_000);
    profile.owned_pool.set_bank_quantity(tool, 100);
    profile
        .skill_loadouts
        .get_mut("MelvorBase:Hunting")
        .unwrap()
        .toolbelt
        .insert(tool.into(), tool.into());
    let row = rank(catalog.clone(), &profile, true);
    let rep = reopen(catalog, profile, &row);
    let usage = rep
        .root
        .consumables
        .iter()
        .find(|c| c.item_id == tool)
        .unwrap();
    assert_eq!(usage.total_consumed, 100.);
    assert_eq!(row.bank_limited_actions, Some(10_000));
    assert!((row.sustainable_hours.unwrap() * 3600. - 70_000.).abs() < 1e-6);
}

#[test]
fn leftover_materials_cannot_fund_part_of_an_extra_placement() {
    for (ready, wood) in [(1, 5), (500, 3), (2_500, 201)] {
        let (mut catalog, mut profile) = finite_traps();
        let trap = "MelvorBase:Trap";
        profile
            .skill_loadouts
            .get_mut("MelvorBase:Hunting")
            .unwrap()
            .trap = Some(ConsumableSlotConfig::new(trap, DepletionMode::SelfSustain));
        profile.owned_pool.set_bank_quantity(trap, ready);
        profile.owned_pool.set_bank_quantity("wood", wood);
        catalog
            .artisan_recipes
            .get_mut("MelvorBase:MakeTrap")
            .unwrap()
            .ingredients
            .items[0]
            .quantity = 2;
        let row = rank(catalog, &profile, true);
        assert_eq!(
            row.bank_limited_actions,
            Some(ready + wood / 2),
            "{ready} ready"
        );
        let seconds = (ready * 4 + wood / 2 * 7) as f64;
        assert!((row.sustainable_hours.unwrap() * 3600. - seconds).abs() < 1e-6);
    }
}

#[test]
fn two_ready_traps_fund_two_five_second_hunts_including_bait() {
    let (mut catalog, mut profile) = fixture();
    with_renewable_bait(&mut catalog, &mut profile);
    profile.owned_pool.set_bank_quantity("MelvorBase:Trap", 2);
    let row = rank(catalog.clone(), &profile, true);
    assert_eq!(row.bank_limited_actions, Some(2));
    assert!((row.sustainable_hours.unwrap() * 3600. - 10.).abs() < 1e-6);
    let rep = reopen(catalog, profile, &row);
    assert!(
        (row.bank_target_xp.unwrap() - rep.root.xp_by_skill["MelvorBase:Hunting"]).abs() < 1e-6
    );
    assert_eq!(rep.output_quantity, 2.);
    assert!((rep.active_hours * 3600. - 10.).abs() < 1e-6);
    assert!(rep.warnings.is_empty(), "{:?}", rep.warnings);
}
