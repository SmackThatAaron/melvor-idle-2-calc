use super::*;
use mi2_data::{ToolbeltCapability, TypedData};

const BAIT: &str = "MelvorBase:BoarBait";
const TRAP: &str = "MelvorBase:Trap";
const BOAR: &str = "MelvorBase:Boar";
const BOOST: &str = "MelvorBase:Boost";

fn add_boost(
    catalog: &mut GameCatalog,
    profile: &mut PlayerProfile,
    skill: &str,
    bare: bool,
    count: u64,
) {
    let mut item = catalog.items["wood"].clone();
    item.id = BOOST.into();
    item.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: BOOST.into(),
        requirements: vec![],
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:GainExperience".into(),
            data: serde_json::json!({"Component":{"Entity":skill}}),
        }],
    });
    catalog.items.insert(BOOST.into(), item);
    let kit = profile.skill_loadouts.entry(skill.into()).or_default();
    if bare {
        profile.owned_pool.set_bank_quantity(BOOST, count);
        kit.toolbelt.insert(BOOST.into(), BOOST.into());
    } else {
        let mut boost = ConsumableSlotConfig::new(BOOST, DepletionMode::Deplete);
        boost.quantity_override = Some(count);
        kit.potion = Some(boost);
    }
}

#[test]
fn expiring_trap_crafting_supplies_do_not_end_the_order_or_refill() {
    for bare in [false, true] {
        for count in [50, 100, 575] {
            let (mut catalog, mut profile) = finite_traps();
            profile.owned_pool.set_bank_quantity("wood", 10_000);
            add_boost(
                &mut catalog,
                &mut profile,
                "MelvorBase:Smithing",
                bare,
                count,
            );
            let row = rank(catalog.clone(), &profile, true);
            let report = reopen(catalog, profile, &row);
            assert_eq!(report.output_quantity, 500.);
            assert_eq!(
                row.bank_limited_actions,
                Some(10_000),
                "bare tool {bare}, {count} charges"
            );
            assert!((row.sustainable_hours.unwrap() * 3600. - 70_000.).abs() < 1e-6);
            let craft = report
                .root
                .children
                .iter()
                .find(|n| n.item_id == TRAP)
                .unwrap();
            let used = craft
                .consumables
                .iter()
                .find(|c| c.item_id == BOOST)
                .unwrap();
            assert_eq!(used.total_consumed, count.min(500) as f64);
        }
    }
}

#[test]
fn expiring_bait_gathering_supplies_do_not_shorten_a_ready_trap_stack() {
    for bare in [false, true] {
        for count in [1, 50, 100, 581] {
            let (mut catalog, mut profile) = finite_traps();
            with_renewable_bait(&mut catalog, &mut profile);
            profile.owned_pool.set_bank_quantity(TRAP, 10_000);
            add_boost(&mut catalog, &mut profile, "MelvorBase:Mining", bare, count);
            let row = rank(catalog.clone(), &profile, true);
            let report = reopen(catalog, profile, &row);
            assert_eq!(report.output_quantity, 500.);
            assert_eq!(
                row.bank_limited_actions,
                Some(10_000),
                "bare tool {bare}, {count} charges"
            );
            assert!((row.sustainable_hours.unwrap() * 3600. - 50_000.).abs() < 1e-6);
            let gather = report
                .root
                .children
                .iter()
                .find(|n| n.item_id == BAIT)
                .unwrap();
            let used = gather
                .consumables
                .iter()
                .find(|c| c.item_id == BOOST)
                .unwrap();
            assert_eq!(used.total_consumed, count.min(500) as f64);
        }
    }
}

fn crafted_bait(trapless: bool) -> (GameCatalog, PlayerProfile) {
    let (mut catalog, mut profile) = finite_traps();
    with_renewable_bait(&mut catalog, &mut profile);
    catalog.mining_recipes.clear();
    add_source(&mut catalog, "wood");
    profile.owned_pool.set_bank_quantity("wood", 0);
    if trapless {
        catalog
            .hunting_animals
            .get_mut(BOAR)
            .unwrap()
            .trapless_requirements
            .clear();
        catalog.artisan_recipes.remove("MelvorBase:MakeTrap");
    }
    let mut fish = catalog.items["wood"].clone();
    fish.id = "fish".into();
    fish.display_name = "Fish".into();
    catalog.items.insert(fish.id.clone(), fish);
    add_source(&mut catalog, "fish");
    let mut craft = finite_traps().0.artisan_recipes["MelvorBase:MakeTrap"].clone();
    craft.id = "MelvorBase:MakeBait".into();
    craft.display_name = "Make bait".into();
    craft.ingredients.items[0].item_id = "fish".into();
    craft.products[0].item_id = BAIT.into();
    catalog.artisan_recipes.insert(craft.id.clone(), craft);
    profile.owned_pool.set_bank_quantity("fish", 1_000);
    profile.owned_pool.set_bank_quantity(BAIT, 449);
    (catalog, profile)
}

#[test]
fn a_partly_banked_bait_recipe_spends_the_ready_stack_only_once() {
    for trapless in [true, false] {
        let (catalog, profile) = crafted_bait(trapless);
        let row = rank(catalog.clone(), &profile, true);
        let report = reopen(catalog, profile, &row);
        assert!(report.output_quantity > 0.);
        assert_eq!(
            row.bank_limited_actions,
            Some(1_449),
            "trapless={trapless}, preview={}",
            report.output_quantity
        );
        let baseline_seconds = if trapless { 4. } else { 8. };
        assert!(
            (row.sustainable_hours.unwrap() * 3600. - (1_449. * baseline_seconds + 3_000.)).abs()
                < 1e-6
        );
    }
}

#[test]
fn a_quote_gathering_the_last_wood_cannot_repeat_the_bank_discount() {
    let (mut catalog, mut profile) = finite_traps();
    add_source(&mut catalog, "wood");
    catalog
        .mining_recipes
        .get_mut("Gatherwood")
        .unwrap()
        .base_interval = 10_000.;
    for n in [0, 1, 211, 212, 213] {
        profile.owned_pool.set_bank_quantity("wood", n);
        let row = rank(catalog.clone(), &profile, true);
        let report = reopen(catalog.clone(), profile.clone(), &row);
        assert_eq!(report.output_quantity, 212.);
        assert_eq!(report.active_hours, row.active_hours);
        assert!(
            (row.active_hours * 3600. - (212. * 7. + 10. * 212_u64.saturating_sub(n) as f64)).abs()
                < 1e-6
        );
        assert_eq!(row.uses_bank_stock, n > 0);
        assert!(!row.is_endless, "{n} wood");
        assert_eq!(
            row.stock_estimate.as_ref().map(|s| s.before_restock),
            match n {
                0 | 212 => None,
                _ => Some(n < 212),
            }
        );
        if n > 0 {
            assert_eq!(row.bank_limited_actions, Some(n));
            assert!((row.sustainable_hours.unwrap() * 3600. - n as f64 * 7.).abs() < 1e-6);
        }
    }
}

#[test]
fn one_bait_does_not_guarantee_one_success_before_restock() {
    let (mut catalog, mut profile) = crafted_bait(true);
    profile.owned_pool.set_bank_quantity("fish", 0);
    profile.owned_pool.set_bank_quantity(BAIT, 1);
    catalog
        .hunting_animals
        .get_mut(BOAR)
        .unwrap()
        .base_trap_success_chance = 0.5;
    let row = rank(catalog, &profile, true);
    assert!(row.effective_target_xp_per_hr > 0.);
    assert!(row.uses_bank_stock);
    assert_eq!(row.stock_warning, None);
    assert!(!row.is_endless);
    assert!(row.bank_limited_actions.is_none() || row.bank_limited_actions == Some(1));
}

#[test]
fn banked_bait_ends_before_an_entirely_renewable_recipe() {
    let (catalog, mut profile) = crafted_bait(true);
    profile.owned_pool.set_bank_quantity("fish", 0);
    for n in [0, 1, 449, 450, 451] {
        profile.owned_pool.set_bank_quantity(BAIT, n);
        let row = rank(catalog.clone(), &profile, true);
        let report = reopen(catalog.clone(), profile.clone(), &row);
        assert_eq!(report.active_hours, row.active_hours);
        assert_eq!(report.output_quantity, 450.);
        assert_eq!(row.uses_bank_stock, n > 0, "{n} bait");
        assert!(!row.is_endless, "{n} bait");
        if n > 0 {
            assert_eq!(row.bank_limited_actions, Some(n));
            assert!((row.sustainable_hours.unwrap() * 3600. - n as f64 * 4.).abs() < 1e-6);
        }
    }
}

fn herb_order(shared: bool, pin: bool, herbs: u64) -> (GameCatalog, ChainRequest) {
    let (mut catalog, mut profile) = finite_traps();
    with_renewable_bait(&mut catalog, &mut profile);
    add_source(&mut catalog, "wood");
    catalog
        .mining_recipes
        .get_mut(&format!("Gather{BAIT}"))
        .unwrap()
        .base_interval = 10_000.;
    let mut herb = catalog.items["wood"].clone();
    herb.id = "RareHerb".into();
    herb.display_name = "Rare herb".into();
    catalog.items.insert(herb.id.clone(), herb);
    profile.owned_pool.set_bank_quantity("RareHerb", herbs);
    let trap = catalog
        .artisan_recipes
        .get_mut("MelvorBase:MakeTrap")
        .unwrap();
    if shared {
        trap.ingredients.items[0].item_id = "RareHerb".into();
    }
    let mut recipe = trap.clone();
    recipe.id = "MelvorBase:MakeBait".into();
    recipe.display_name = "Make bait".into();
    recipe.products[0].item_id = BAIT.into();
    recipe.ingredients.items[0].item_id = "RareHerb".into();
    recipe.base_interval = 1_000.;
    catalog.artisan_recipes.insert(recipe.id.clone(), recipe);
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    if pin {
        profile.preferred_sources.insert(
            BAIT.into(),
            "recipe:MelvorBase:Smithing:MelvorBase:MakeBait".into(),
        );
    }
    let kit = profile
        .skill_loadouts
        .get_mut("MelvorBase:Hunting")
        .unwrap();
    kit.trapless_enabled = false;
    kit.trap = Some(ConsumableSlotConfig::new(TRAP, DepletionMode::SelfSustain));
    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: BOAR.into(),
        }),
    );
    req.mode = if shared {
        CalcMode::TargetQuantity(100)
    } else {
        CalcMode::TargetXp {
            skill_id: Some("MelvorBase:Hunting".into()),
            xp_gain: 50.,
        }
    };
    req.use_bank_for_submaterials = true;
    req.objective = ObjectiveMetric::FastestTime;
    req.stage1_trials = 4;
    req.stage2_trials = 4;
    (catalog, req)
}

fn short_herbs(shared: bool, pin: bool, herbs: u64) -> ChainSimulationReport {
    let (catalog, req) = herb_order(shared, pin, herbs);
    SimRunner::new(Arc::new(catalog), req.profile.clone())
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap()
}

#[test]
fn comparing_a_partial_xp_order_names_the_short_ingredient() {
    let (catalog, req) = herb_order(false, true, 5);
    let runner = SimRunner::new(Arc::new(catalog), req.profile.clone());
    let token = SimJobToken::new();
    let report = runner.run_chain_two_stage(&req, &token, |_| {}).unwrap();
    let bait = report
        .root
        .children
        .iter()
        .find(|n| n.item_id == BAIT)
        .unwrap();
    let alternatives = runner
        .preview_node_alternatives(&req, &bait.node_path, &token)
        .unwrap();
    let current = alternatives
        .iter()
        .find(|a| a.is_current_selection)
        .unwrap();
    let why = current.blocked_reason.as_deref().unwrap();
    assert!(why.contains("Rare herb"), "{why}");
}

#[test]
fn another_trap_recipe_cannot_prevent_recovering_a_shared_herb() {
    for cycle in [false, true] {
        let (mut catalog, req) = herb_order(true, false, 100);
        let mut other = catalog.artisan_recipes["MelvorBase:MakeTrap"].clone();
        other.id.push('B');
        if cycle {
            other.ingredients.items[0].item_id = TRAP.into();
        }
        catalog.artisan_recipes.insert(other.id.clone(), other);
        catalog.acquisition_index = AcquisitionIndex::build(&catalog);
        let report = SimRunner::new(Arc::new(catalog), req.profile.clone())
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .unwrap();
        assert_eq!(report.goal_completed_trials, Some(4), "cycle {cycle}");
        assert_eq!(report.output_quantity, 100.);
    }
}

#[test]
fn a_depleted_leaf_can_require_a_new_automatic_recipe() {
    let report = short_herbs(false, false, 1);
    assert_eq!(
        report.goal_completed_trials,
        Some(4),
        "{:?}",
        report.blocked_reason
    );
    assert!(report.xp_by_skill["MelvorBase:Hunting"] >= 50.);
    assert_eq!(short_herbs(false, true, 1).goal_completed_trials, Some(0));
}

#[test]
fn a_failed_xp_probe_does_not_erase_the_affordable_catches() {
    for herbs in [1, 2, 3, 4, 5, 6, 9, 10, 11, 20, 30, 40] {
        let report = short_herbs(false, true, herbs);
        assert_eq!(report.goal_completed_trials, Some(0), "{herbs} herbs");
        assert_eq!(report.output_quantity, herbs as f64, "{herbs} herbs");
        assert_eq!(report.root.actions_completed, herbs as f64);
        assert!(report.warnings.iter().any(|w| w.contains("Rare herb")));
    }
}

#[test]
fn only_one_of_two_recipes_can_spend_the_same_herbs() {
    let report = short_herbs(true, false, 100);
    assert_eq!(
        report.goal_completed_trials,
        Some(4),
        "{:?}",
        report.blocked_reason
    );
    assert_eq!(report.output_quantity, 100.);
    assert_eq!(short_herbs(true, true, 100).goal_completed_trials, Some(0));
}

fn spice_and_fish() -> (GameCatalog, PlayerProfile) {
    let (mut catalog, mut profile) = crafted_bait(true);
    let mut spice = catalog.items["wood"].clone();
    spice.id = "spice".into();
    spice.display_name = "Spice".into();
    catalog.items.insert(spice.id.clone(), spice);
    profile.owned_pool.set_bank_quantity("spice", 500);
    catalog
        .artisan_recipes
        .get_mut("MelvorBase:MakeBait")
        .unwrap()
        .ingredients
        .items
        .push(ItemQty {
            item_id: "spice".into(),
            quantity: 1,
        });
    let mut fatal = danger::fatal_resupply()
        .0
        .thieving_recipes
        .remove("MelvorBase:DeadlyTarget")
        .unwrap();
    fatal.common_drop_table[0].item_id = "spice".into();
    catalog.thieving_recipes.insert(fatal.id.clone(), fatal);
    profile.preferred_sources.insert(
        BAIT.into(),
        "recipe:MelvorBase:Smithing:MelvorBase:MakeBait".into(),
    );
    profile.preferred_sources.insert(
        "spice".into(),
        "gather:MelvorBase:Thieving:MelvorBase:DeadlyTarget".into(),
    );
    (catalog, profile)
}

#[test]
fn running_out_of_fish_also_ends_the_need_to_steal_spice() {
    let (mut catalog, mut profile) = spice_and_fish();
    catalog.mining_recipes.clear();
    profile.owned_pool.set_bank_quantity(BAIT, 0);
    for n in [1, 500, 1_000] {
        profile.owned_pool.set_bank_quantity("fish", n);
        profile.owned_pool.set_bank_quantity("spice", n);
        let row = rank(catalog.clone(), &profile, true);
        let report = reopen(catalog.clone(), profile.clone(), &row);
        assert_eq!(report.death_probability, 0., "fish {n}");
        assert_eq!(row.death_probability, 0., "fish {n}");
        assert_eq!(row.bank_limited_actions, Some(n));
        // The estimated cost of the thief sets a shorter opening quote.
        assert_eq!(report.output_quantity, n.min(12) as f64);
        assert!((row.sustainable_hours.unwrap() * 3600. - n as f64 * 7.).abs() < 1e-6);
        assert!(row.stock_warning.is_none());
    }
}

#[test]
fn banked_ingredients_stop_at_the_last_spice_before_a_deadly_resupply() {
    let (catalog, profile) = spice_and_fish();
    let row = rank(catalog.clone(), &profile, true);
    let report = reopen(catalog, profile, &row);
    assert_eq!(report.death_probability, 0.);
    assert!(report.output_quantity > 0.);
    assert_eq!(row.death_probability, 0.);
    assert_eq!(row.bank_limited_actions, Some(949));
    assert!((row.sustainable_hours.unwrap() * 3600. - (949. * 4. + 500. * 3.)).abs() < 1e-6);
}

fn alternate_bait() -> (GameCatalog, PlayerProfile) {
    let (mut catalog, mut profile) = danger::dangerous_bait();
    profile.owned_pool.set_bank_quantity(TRAP, 500);
    let thief = catalog
        .thieving_recipes
        .get_mut("MelvorBase:DeadlyTarget")
        .unwrap();
    // A short price check survives. Replenishing all 500 bait does not.
    thief.damage = 3;
    thief.base_experience = 0.;
    thief.perception = 3.;
    add_source(&mut catalog, BAIT);
    catalog
        .mining_recipes
        .get_mut(&format!("Gather{BAIT}"))
        .unwrap()
        .base_interval = 30_000.;
    (catalog, profile)
}

#[test]
fn resupply_beyond_a_safe_preview_retries_automatic_bait_but_keeps_a_pin() {
    let (catalog, mut profile) = alternate_bait();
    profile.owned_pool.set_bank_quantity(TRAP, 10_000);
    for ready in [0, 499, 500, 600, 9_500] {
        profile.owned_pool.set_bank_quantity(BAIT, ready);
        let row = rank_by(
            catalog.clone(),
            &profile,
            true,
            ObjectiveMetric::FastestTime,
        );
        let report = reopen(catalog.clone(), profile.clone(), &row);
        assert_eq!(
            row.death_probability, 0.,
            "{ready} bait, {:?}",
            row.stock_warning
        );
        assert_eq!(row.stock_warning, None);
        assert_eq!(row.bank_limited_actions, Some(10_000));
        assert!(
            (row.sustainable_hours.unwrap() * 3600. - (40_000. + (10_000 - ready) as f64 * 30.))
                .abs()
                < 1e-6
        );
        assert_eq!(report.death_probability, 0.);
        assert_eq!(report.output_quantity, 500.);
        assert_eq!(report.active_hours, row.active_hours);
    }
    profile.preferred_sources.insert(
        BAIT.into(),
        "gather:MelvorBase:Thieving:MelvorBase:DeadlyTarget".into(),
    );
    let row = rank_by(catalog, &profile, true, ObjectiveMetric::FastestTime);
    assert!(row.death_probability > 0.);
    assert!(row.stock_warning.unwrap().contains("Deadly Target"));
    assert_eq!(row.bank_limited_actions, Some(500));
}

#[test]
fn a_risky_automatic_bait_supplier_can_be_replaced_but_a_pin_survives() {
    let (catalog, mut profile) = alternate_bait();

    let row = rank_by(
        catalog.clone(),
        &profile,
        true,
        ObjectiveMetric::FastestTime,
    );
    let report = reopen(catalog.clone(), profile.clone(), &row);
    assert_eq!(report.death_probability, 0.);
    assert_eq!(row.death_probability, 0.);
    assert_eq!(report.output_quantity, 500.);
    assert!(report.xp_by_skill["MelvorBase:Mining"] > 0.);
    assert!((report.active_hours * 3600. - 500. * 34.).abs() < 1e-6);

    profile.preferred_sources.insert(
        BAIT.into(),
        "gather:MelvorBase:Thieving:MelvorBase:DeadlyTarget".into(),
    );
    let pinned = rank_by(
        catalog.clone(),
        &profile,
        true,
        ObjectiveMetric::FastestTime,
    );
    let report = reopen(catalog, profile, &pinned);
    assert!(report.death_probability > 0.);
    assert_eq!(report.death_probability, pinned.death_probability);
    assert!(!report.xp_by_skill.contains_key("MelvorBase:Mining"));
}

fn combat_bait() -> (GameCatalog, PlayerProfile) {
    use mi2_data::{CombatStatsBlock, DropPool, Enemy, ItemRange};
    let (mut catalog, mut profile) = finite_traps();
    with_renewable_bait(&mut catalog, &mut profile);
    catalog.mining_recipes.clear();
    let enemy = Enemy {
        id: "test:Beetle".into(),
        display_name: "Beetle".into(),
        icon: String::new(),
        levels: [("MelvorBase:Hitpoints".into(), 1)].into(),
        stats: CombatStatsBlock {
            stats: [("MelvorBase:AttackInterval".into(), 300_000.)].into(),
            ..Default::default()
        },
        drops: DropPool {
            fixed_items: vec![ItemRange {
                item_id: BAIT.into(),
                min_quantity: 1,
                max_quantity: 1,
            }],
            ..Default::default()
        },
        damage_type: None,
        element: None,
        stances: vec![],
        attacks: vec![],
        passives: vec![],
        requirements: vec![],
        display_requirements: vec![],
        ignore_completion: false,
    };
    catalog.enemies.insert(enemy.id.clone(), enemy);
    profile.owned_pool.set_bank_quantity(TRAP, 2_000);
    for skill in ["Attack", "Strength", "Defence", "Hitpoints"] {
        profile.set_skill_level(format!("MelvorBase:{skill}"), 80);
    }
    add_boost(&mut catalog, &mut profile, "MelvorBase:Combat", false, 100);
    let tool = catalog
        .items
        .get_mut(BOOST)
        .unwrap()
        .capabilities
        .toolbelt
        .as_mut()
        .unwrap();
    tool.consumes_on[0] = TypedData {
        kind: "MelvorBase:CharacterAttacked".into(),
        data: serde_json::json!({"Component":{"Entity":"MelvorBase:Combat","Component":"Player"}}),
    };
    (catalog, profile)
}

#[test]
fn an_expiring_combat_potion_cannot_reduce_the_funded_hunting_window() {
    let (catalog, profile) = combat_bait();
    let row = rank(catalog.clone(), &profile, true);
    let report = reopen(catalog, profile, &row);
    assert_eq!(report.output_quantity, 500., "{:?}", report.blocked_reason);
    let supply = report
        .root
        .children
        .iter()
        .find(|n| n.item_id == BAIT)
        .unwrap();
    let potion = supply
        .consumables
        .iter()
        .find(|c| c.item_id == BOOST)
        .unwrap();
    assert_eq!(potion.total_consumed, 100.);
    assert_eq!(row.death_probability, 0.);
    assert_eq!(
        row.bank_limited_actions,
        Some(2_000),
        "{:?}",
        row.stock_warning
    );
}

#[test]
fn a_followup_currency_batch_does_not_refill_the_configured_potion() {
    use mi2_data::{Currency, CurrencyRange};
    let (mut catalog, profile) = combat_bait();
    let gp = "MelvorBase:GoldPieces";
    catalog.currencies.insert(
        gp.into(),
        Currency {
            id: gp.into(),
            display_name: "Gold".into(),
            display_name_short: "GP".into(),
            icon: String::new(),
            display_priority: 0,
        },
    );
    catalog
        .enemies
        .get_mut("test:Beetle")
        .unwrap()
        .drops
        .fixed_currencies
        .push(CurrencyRange {
            currency_id: gp.into(),
            min_quantity: 1,
            max_quantity: 19,
        });
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Currency {
            currency_id: gp.into(),
        },
    );
    req.profile
        .preferred_sources
        .insert(gp.into(), "enemy:test:Beetle".into());
    req.mode = CalcMode::TargetQuantity(1_200);
    req.stage1_trials = 16;
    req.stage2_trials = 16;
    let report = SimRunner::new(Arc::new(catalog), profile)
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(report.goal_completed_trials, Some(16));
    // Mean 10 GP/kill -> 1,200 GP requires > 100 kills even with exact TargetCurrencyQty stopping.
    assert!(report.root.actions_completed > 100.);
    let potion = report
        .root
        .consumables
        .iter()
        .find(|c| c.item_id == BOOST)
        .unwrap();
    assert_eq!(potion.total_consumed, 100.);
}

#[test]
fn a_late_damaging_agility_course_must_test_the_whole_bait_order() {
    use mi2_data::{AgilityCourse, AgilityCoursePath, AgilityObstacle};
    let (mut catalog, mut profile) = finite_traps();
    with_renewable_bait(&mut catalog, &mut profile);
    catalog.mining_recipes.clear();
    let obstacle = AgilityObstacle {
        id: "MelvorBase:Barrier".into(),
        display_name: "Barrier".into(),
        icon: String::new(),
        base_interval: 500.,
        technique: None,
        difficulty: 0.,
        damage: 1.,
        is_trap: false,
        shortcut_costs: None,
        shortcut_requirements: Vec::new(),
    };
    let path = AgilityCoursePath {
        id: "MelvorBase:Path".into(),
        display_name: "Path".into(),
        obstacles: vec![obstacle.id.clone()],
        base_experience: 1.,
        base_technique_experience: 0.,
        random_obstacle_products: vec![],
    };
    let course = AgilityCourse {
        id: "MelvorBase:Course".into(),
        display_name: "Bait course".into(),
        icon: String::new(),
        location: String::new(),
        paths: vec![path.id.clone()],
        entry_cost: None,
        completion_rewards: Some(mi2_data::CostBundle {
            items: vec![ItemQty {
                item_id: BAIT.into(),
                quantity: 1,
            }],
            ..Default::default()
        }),
        timed_completion_rewards: vec![],
        gives_technique_xp: false,
        requirements: vec![],
        display_requirements: vec![],
    };
    catalog
        .agility_obstacles
        .insert(obstacle.id.clone(), obstacle);
    catalog.agility_course_paths.insert(path.id.clone(), path);
    catalog.agility_courses.insert(course.id.clone(), course);
    profile.owned_pool.set_bank_quantity(TRAP, 10_000);
    profile.owned_pool.set_bank_quantity(BAIT, 9_900);
    let row = rank(catalog.clone(), &profile, true);
    let report = reopen(catalog, profile, &row);
    assert_eq!(report.death_probability, 0.);
    assert_eq!(report.output_quantity, 500.);
    assert_eq!(
        row.death_probability, 1.,
        "{:?} {:?}",
        row.stock_warning, row.bank_limited_actions
    );
    assert_eq!(row.bank_limited_actions, Some(500));
    assert!(row.stock_warning.unwrap().contains("Bait course"));
}

#[test]
fn ignoring_the_bank_does_not_charge_dangerous_bait_for_unmakeable_traps() {
    let (catalog, mut profile) = danger::fatal_resupply();
    for wood in [0, 10_000] {
        profile.owned_pool.set_bank_quantity("wood", wood);
        let row = rank(catalog.clone(), &profile, false);
        let report = reopen(catalog.clone(), profile.clone(), &row);
        assert_eq!(report.death_probability, 0.);
        assert_eq!(report.active_hours, 0.);
        assert_eq!(row.death_probability, 0.);
        assert_eq!(row.active_hours, 0.);
        assert!(row.blocked_reason.as_deref().unwrap().contains("wood"));
    }
}

#[test]
fn crossing_the_duration_guard_cannot_be_reported_as_running_out_of_traps() {
    let (mut catalog, mut profile) = danger::dangerous_bait();
    let thief = catalog
        .thieving_recipes
        .get_mut("MelvorBase:DeadlyTarget")
        .unwrap();
    thief.perception = 0.;
    thief.damage = 0;
    thief.base_interval = 40_000.;
    profile.owned_pool.set_bank_quantity(TRAP, 100_000);
    // The bait alone takes over 1,000 simulated hours. It cannot exhaust the traps.
    let row = rank(catalog, &profile, true);
    assert_eq!(row.death_probability, 0.);
    assert_eq!(
        row.bank_limited_actions,
        Some(100_000),
        "{:?}",
        row.stock_warning
    );
    assert!((row.sustainable_hours.unwrap() * 3600. - 4_400_000.).abs() < 1e-6);
    assert_eq!(row.stock_warning, None);
}

#[test]
fn a_time_limited_survival_replay_keeps_only_the_confirmed_quote() {
    let (mut catalog, mut profile) = danger::dangerous_bait();
    let thief = catalog
        .thieving_recipes
        .get_mut("MelvorBase:DeadlyTarget")
        .unwrap();
    // A damage-capable supplier always needs a full replay. These stats
    // guarantee success, but the full order still exceeds the time limit.
    thief.perception = 0.;
    thief.damage = 5;
    thief.base_interval = 40_000.;
    profile.owned_pool.set_bank_quantity(TRAP, 100_000);
    let row = rank(catalog, &profile, true);
    assert_eq!(row.death_probability, 0.);
    assert_eq!(row.bank_limited_actions, Some(500));
    assert!((row.sustainable_hours.unwrap() * 3600. - 22_000.).abs() < 1e-6);
    assert!(row.stock_estimate.is_none());
    assert!(row.stock_warning.unwrap().contains("time limit"));
}

#[test]
fn a_limited_supply_of_bait_also_limits_trapless_hunts() {
    for ready in [0, 1, 23, 493, 541] {
        let (mut catalog, mut profile) = crafted_bait(true);
        catalog.mining_recipes.clear();
        profile.owned_pool.set_bank_quantity(BAIT, ready);
        profile.owned_pool.set_bank_quantity("fish", 2);
        let row = rank(catalog.clone(), &profile, true);
        let report = reopen(catalog, profile, &row);
        assert_eq!(
            row.bank_limited_actions,
            Some(ready + 2),
            "ready {ready}, {:?}",
            row.stock_warning
        );
        assert_eq!(report.output_quantity, (ready + 2).min(500) as f64);
        assert!(
            (row.sustainable_hours.unwrap() * 3600. - ((ready + 2) as f64 * 4. + 6.)).abs() < 1e-6
        );
    }
}

#[test]
fn a_crafted_potion_in_trapless_hunting_uses_its_ready_stack_once() {
    let (mut catalog, mut profile) = crafted_bait(true);
    catalog
        .hunting_animals
        .get_mut(BOAR)
        .unwrap()
        .preferred_bait = None;
    let kit = profile
        .skill_loadouts
        .get_mut("MelvorBase:Hunting")
        .unwrap();
    kit.potion = kit.bait.take();
    let row = rank(catalog.clone(), &profile, true);
    let report = reopen(catalog, profile, &row);
    assert_eq!(
        row.bank_limited_actions,
        Some(1_449),
        "preview={}",
        report.output_quantity
    );
    assert!((row.sustainable_hours.unwrap() * 3600. - 8_796.).abs() < 1e-6);
}

// The live Basic Small Bird Catcher spends feathers to hunt birds that
// also drop feathers. Its inputs must come from the bank or another job.
fn trap_made_of_its_catch() -> (GameCatalog, PlayerProfile) {
    let (mut catalog, profile) = finite_traps();
    let cost = &mut catalog
        .artisan_recipes
        .get_mut("MelvorBase:MakeTrap")
        .unwrap()
        .ingredients
        .items[0];
    cost.item_id = "pelt".into();
    cost.quantity = 4;
    catalog.hunting_animals.get_mut(BOAR).unwrap().products[0].quantity = 50;
    (catalog, profile)
}

#[test]
fn a_hunt_can_make_traps_from_preexisting_drops_only() {
    let (catalog, mut profile) = trap_made_of_its_catch();
    for (pelts, catches) in [(0, 0), (3, 0), (4, 1), (11, 2), (4000, 1000)] {
        profile.owned_pool.set_bank_quantity("pelt", pelts);
        let row = rank(catalog.clone(), &profile, true);
        let report = reopen(catalog.clone(), profile.clone(), &row);
        assert_eq!(
            row.bank_limited_actions,
            Some(catches),
            "pelts={pelts}, {:?}",
            row.blocked_reason
        );
        assert_eq!(report.root.actions_completed, catches.min(500) as f64);
        if catches > 0 {
            assert!((row.sustainable_hours.unwrap() * 3600. - (catches * 7) as f64).abs() < 1e-6);
            assert_eq!(
                report.root.children[0].children[0].qty_from_bank,
                (catches.min(500) * 4) as f64
            );
            assert_eq!(report.root.children[0].children[0].qty_from_side_drops, 0.);
        }
        let stock = hunt_from_stock(catalog.clone(), profile.clone());
        assert_eq!(
            stock.root.actions_completed, catches as f64,
            "Max From Stock {pelts}"
        );
    }
}

#[test]
fn trap_materials_matching_a_hunts_product_can_come_from_an_independent_job() {
    let (mut catalog, profile) = trap_made_of_its_catch();
    add_source(&mut catalog, "pelt");
    for bank in [false, true] {
        let row = rank(catalog.clone(), &profile, bank);
        let report = reopen(catalog.clone(), profile.clone(), &row);
        assert!(
            report.output_quantity > 0.,
            "bank={bank} {:?}",
            row.blocked_reason
        );
        assert!(!row.is_endless);
        assert!(!row.uses_bank_stock);
        assert!(row.sustainable_hours.is_none());
        let input = &report.root.children[0].children[0];
        assert_eq!(input.source_id, "gather:MelvorBase:Mining:Gatherpelt");
        assert_eq!(input.qty_from_side_drops, 0.);
        assert_eq!(input.actions_completed, 4. * report.root.actions_completed);
        assert!(
            (row.active_hours * 3600. - report.root.actions_completed * 11.).abs() < 1e-6,
            "bank {bank}, actions {} (root {} s trap {} s input {} s), row {} s, report {} s",
            report.root.actions_completed,
            report.root.active_hours * 3600.,
            report.root.children[0].active_hours * 3600.,
            input.active_hours * 3600.,
            row.active_hours * 3600.,
            report.active_hours * 3600.
        );
        assert!(!report.any_cycle_detected);
    }
}
