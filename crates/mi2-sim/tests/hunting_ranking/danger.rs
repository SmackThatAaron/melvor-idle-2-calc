use super::*;
use mi2_data::{ThievingRecipe, WeightedItemDrop};

pub(super) fn dangerous_bait() -> (GameCatalog, PlayerProfile) {
    let (mut catalog, mut profile) = finite_traps();
    with_renewable_bait(&mut catalog, &mut profile);
    catalog.mining_recipes.clear();
    let source = ThievingRecipe {
        id: "MelvorBase:DeadlyTarget".into(),
        display_name: "Deadly Target".into(),
        icon: String::new(),
        category: "MelvorBase:Town".into(),
        recipe_type: None,
        base_experience: 10.0,
        base_interval: 1_000.0,
        stages: 1,
        damage: 5,
        perception: 75.0,
        base_currency_loot_chance: 0.0,
        currency_reward: None,
        base_common_loot_chance: 1.0,
        common_drop_table: vec![WeightedItemDrop {
            item_id: "MelvorBase:BoarBait".into(),
            min_quantity: 1,
            max_quantity: 1,
            weight: 1.0,
        }],
        base_rare_loot_chance: 0.0,
        rare_drop_table: Vec::new(),
        completion_drop_table: Vec::new(),
        heist_bonuses: Vec::new(),
        requirements: Vec::new(),
        access_requirements: Vec::new(),
        display_requirements: Vec::new(),
    };
    catalog.thieving_recipes.insert(source.id.clone(), source);
    let kit = profile
        .skill_loadouts
        .get_mut("MelvorBase:Hunting")
        .unwrap();
    kit.trapless_enabled = false;
    kit.trap = Some(ConsumableSlotConfig::new(
        "MelvorBase:Trap",
        DepletionMode::Deplete,
    ));
    (catalog, profile)
}

pub(super) fn fatal_resupply() -> (GameCatalog, PlayerProfile) {
    let (mut catalog, mut profile) = dangerous_bait();
    let source = catalog
        .thieving_recipes
        .get_mut("MelvorBase:DeadlyTarget")
        .unwrap();
    source.damage = 1000;
    source.perception = 10_000.;
    let kit = profile
        .skill_loadouts
        .get_mut("MelvorBase:Hunting")
        .unwrap();
    kit.trap.as_mut().unwrap().depletion_mode = DepletionMode::SelfSustain;
    (catalog, profile)
}

#[test]
fn missing_trap_materials_do_not_send_the_player_to_a_fatal_bait_source() {
    let (catalog, mut profile) = fatal_resupply();
    profile.owned_pool.set_bank_quantity("wood", 0);
    let row = rank(catalog.clone(), &profile, true);
    let report = reopen(catalog, profile, &row);
    assert_eq!(report.death_probability, 0.);
    assert_eq!(report.active_hours, 0.);
    assert_eq!(row.death_probability, 0.);
    assert!(
        row.blocked_reason.as_deref().unwrap().contains("wood"),
        "{:?}",
        row.blocked_reason
    );
}

fn wood_and_cord() -> (GameCatalog, PlayerProfile) {
    let (mut catalog, mut profile) = fatal_resupply();
    profile.owned_pool.set_bank_quantity("wood", 0);
    // The stocked cord limits trap production to one. That one trap still
    // requires stealing wood. No bait collection is involved.
    let mut cord = catalog.items["wood"].clone();
    cord.id = "cord".into();
    cord.display_name = "Cord".into();
    catalog.items.insert(cord.id.clone(), cord);
    profile.owned_pool.set_bank_quantity("cord", 1);
    catalog
        .artisan_recipes
        .get_mut("MelvorBase:MakeTrap")
        .unwrap()
        .ingredients
        .items
        .push(ItemQty {
            item_id: "cord".into(),
            quantity: 1,
        });
    profile
        .skill_loadouts
        .get_mut("MelvorBase:Hunting")
        .unwrap()
        .bait = None;
    catalog
        .hunting_animals
        .get_mut("MelvorBase:Boar")
        .unwrap()
        .preferred_bait = None;
    catalog
        .thieving_recipes
        .get_mut("MelvorBase:DeadlyTarget")
        .unwrap()
        .common_drop_table[0]
        .item_id = "wood".into();
    (catalog, profile)
}

#[test]
fn a_death_while_gathering_the_trap_material_itself_still_counts() {
    let (catalog, profile) = wood_and_cord();
    let row = rank(catalog.clone(), &profile, true);
    let report = reopen(catalog, profile, &row);
    assert!(report.death_probability > 0.);
    assert_eq!(report.death_probability, row.death_probability);
    assert!(report.active_hours > 0.);
    let wood = report
        .root
        .children
        .iter()
        .flat_map(|t| &t.children)
        .find(|item| item.item_id == "wood")
        .unwrap();
    assert_eq!(wood.death_probability, report.death_probability);
}

#[test]
fn an_exhausted_cord_stack_prevents_a_speculative_wood_death() {
    let (catalog, mut profile) = wood_and_cord();
    for n in [0, 1, 500, 1_000] {
        profile.owned_pool.set_bank_quantity("wood", n);
        profile.owned_pool.set_bank_quantity("cord", n);
        let row = rank(catalog.clone(), &profile, true);
        let report = reopen(catalog.clone(), profile.clone(), &row);
        assert_eq!(report.death_probability, 0., "wood and cord {n}");
        assert_eq!(row.death_probability, 0., "wood and cord {n}");
        assert_eq!(row.bank_limited_actions, Some(n));
        assert_eq!(report.output_quantity, n.min(500) as f64);
        assert_eq!(row.stock_warning, None);
        if n == 0 {
            assert!(
                row.blocked_reason.as_ref().unwrap().contains("Cord"),
                "{:?}",
                row.blocked_reason
            );
        }
    }
}

#[test]
fn probing_past_the_last_funded_trap_cannot_add_a_bait_death() {
    let (catalog, mut profile) = fatal_resupply();
    profile.owned_pool.set_bank_quantity("wood", 1);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:BoarBait", 1);
    let row = rank(catalog.clone(), &profile, true);
    let report = reopen(catalog, profile, &row);
    assert_eq!(report.death_probability, 0.);
    assert_eq!(row.death_probability, 0.);
    assert_eq!(report.output_quantity, 1.);
    assert!((report.active_hours * 3600. - 7.).abs() < 1e-6);
    assert_eq!(row.bank_limited_actions, Some(1));
}

#[test]
fn limited_bait_does_not_require_a_trap_for_an_unfunded_placement() {
    let (mut catalog, mut profile) = fatal_resupply();
    // Wood could be stolen to make more traps, but the bait has no supplier.
    catalog
        .thieving_recipes
        .get_mut("MelvorBase:DeadlyTarget")
        .unwrap()
        .common_drop_table[0]
        .item_id = "wood".into();
    profile.owned_pool.set_bank_quantity("wood", 1);
    for ready in [0, 1, 2] {
        profile
            .owned_pool
            .set_bank_quantity("MelvorBase:BoarBait", ready);
        let row = rank(catalog.clone(), &profile, true);
        let report = reopen(catalog.clone(), profile.clone(), &row);
        if ready == 2 {
            assert_eq!(report.death_probability, 1.);
            assert!(
                row.blocked_reason
                    .as_deref()
                    .unwrap()
                    .contains("Deadly Target")
            );
        } else {
            assert_eq!(report.death_probability, 0., "ready bait {ready}");
            assert_eq!(row.death_probability, 0.);
            assert_eq!(report.output_quantity, ready as f64);
            assert!((report.active_hours * 3600. - 7. * ready as f64).abs() < 1e-6);
            if ready == 0 {
                assert!(row.blocked_reason.as_deref().unwrap().contains("Boar bait"));
            }
        }
    }
}

#[test]
fn fatal_late_bait_resupply_does_not_extrapolate_a_short_safe_order() {
    let (mut catalog, mut profile) = fatal_resupply();
    add_source(&mut catalog, "wood");
    profile.owned_pool.set_bank_quantity("wood", 1000);
    profile.owned_pool.set_bank_quantity("MelvorBase:Trap", 449);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:BoarBait", 500);
    let row = rank(catalog.clone(), &profile, true);
    let report = reopen(catalog, profile, &row);
    assert_eq!(report.death_probability, 0.);
    assert!(report.root.actions_completed > 0.);
    assert!(row.effective_target_xp_per_hr > 0.);
    assert!(
        row.bank_limited_actions.unwrap() <= report.root.actions_completed as u64,
        "claimed {:?} from {} actions in {}h, death {}",
        row.bank_limited_actions,
        report.root.actions_completed,
        report.denominator_hours,
        row.death_probability
    );
    assert!(row.sustainable_hours.unwrap() <= report.denominator_hours);
    assert_eq!(row.death_probability, 1.);
    assert!(row.blocked_reason.is_none());
    assert!(row.stock_estimate.is_none());
    let message = row.stock_warning.as_deref().unwrap();
    assert!(message.contains("Deadly Target"), "{message}");
    assert!(message.contains("larger order"), "{message}");
    assert!(
        row.bank_target_xp.unwrap() <= report.effective_target_xp_per_hr * report.denominator_hours
    );
}

#[test]
fn a_short_surviving_thieving_sample_does_not_guarantee_a_whole_stack() {
    let (catalog, mut profile) = dangerous_bait();
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Trap", 10_000);
    // The last 100 bait take enough attempts to deplete HP. Testing just
    // 64/10,000 of that work runs a single successful Thieving action.
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:BoarBait", 9900);
    let row = rank(catalog.clone(), &profile, true);
    let report = reopen(catalog, profile, &row);
    assert_eq!(report.death_probability, 0.);
    assert_eq!(report.output_quantity, 500.);
    assert_eq!(row.bank_limited_actions, Some(500));
    assert_eq!(row.death_probability, 1.);
    assert!(row.stock_warning.unwrap().contains("Deadly Target"));
}

#[test]
fn automatic_recovery_replays_every_requested_seed_of_the_replacement() {
    let (mut catalog, mut profile) = dangerous_bait();
    let bait = "MelvorBase:BoarBait";
    profile.owned_pool.set_bank_quantity("MelvorBase:Trap", 500);
    // High non-target XP makes Thieving attractive, but the full order is
    // lethal. The fastest alternative has a different reward distribution.
    let thief = catalog
        .thieving_recipes
        .get_mut("MelvorBase:DeadlyTarget")
        .unwrap();
    thief.base_experience = 1000.;
    thief.perception = 6.;
    thief.damage = 3;
    add_source(&mut catalog, bait);
    catalog
        .mining_recipes
        .get_mut(&format!("Gather{bait}"))
        .unwrap()
        .base_interval = 500.;
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::SkillAction(SkillActionTarget::Hunting {
            animal_id: "MelvorBase:Boar".into(),
        }),
    );
    req.mode = CalcMode::TargetQuantity(500);
    req.objective = ObjectiveMetric::TotalXpPerHr;
    req.use_bank_for_submaterials = true;
    req.progression_mode = Some(mi2_sim::skills::ProgressionMode::FrozenSnapshot);
    req.stage1_trials = 8;
    req.stage2_trials = 24;
    let simulate = |req: &ChainRequest| {
        runner
            .run_chain_two_stage(req, &SimJobToken::new(), |_| {})
            .unwrap()
    };
    let automatic = simulate(&req);
    req.profile.preferred_sources.insert(
        bait.into(),
        format!("gather:MelvorBase:Mining:Gather{bait}"),
    );
    let pinned = simulate(&req);
    assert_eq!(automatic.trials_completed, 24);
    assert_eq!(automatic.goal_completed_trials, Some(24));
    assert_eq!(automatic.death_probability, 0.);
    assert_eq!(automatic.total_xp_per_hr_dist, pinned.total_xp_per_hr_dist);
    assert_eq!(automatic.time_hours_dist, pinned.time_hours_dist);
    assert_eq!(automatic.xp_by_skill, pinned.xp_by_skill);
    assert!(
        automatic
            .warnings
            .iter()
            .any(|s| s.contains("better ingredient route"))
    );
}

#[test]
fn a_fast_trap_with_a_deadly_resupply_loses_to_a_funded_safe_setup() {
    let (mut catalog, mut profile) = dangerous_bait();
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Trap", 10_000);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:BoarBait", 9900);
    profile.owned_pool.set_bank_quantity("wood", 1_000);
    let mut other = catalog.items["MelvorBase:Trap"].clone();
    other.id = "MelvorBase:SlowTrap".into();
    let mut craft = catalog.artisan_recipes["MelvorBase:MakeTrap"].clone();
    craft.id = "MelvorBase:MakeSlowTrap".into();
    craft.products[0].item_id.clone_from(&other.id);
    catalog.artisan_recipes.insert(craft.id.clone(), craft);
    catalog.items.insert(other.id.clone(), other);

    let row = rank(catalog.clone(), &profile, true);
    assert_eq!(row.death_probability, 0.);
    assert_eq!(row.bank_limited_actions, Some(1_000));
    assert_eq!(
        row.recommended_loadout
            .as_ref()
            .unwrap()
            .trap
            .as_ref()
            .unwrap()
            .item_id,
        "MelvorBase:SlowTrap"
    );
    let report = reopen(catalog, profile, &row);
    assert_eq!(report.death_probability, 0.);
    assert_eq!(
        report.effective_target_xp_per_hr,
        row.effective_target_xp_per_hr
    );
}

#[test]
fn a_fatal_bait_order_cannot_be_shrunk_into_a_safe_hunt() {
    let (mut catalog, mut profile) = dangerous_bait();
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let hunt = |count, mode| {
        let mut profile = profile.clone();
        profile
            .owned_pool
            .set_bank_quantity("MelvorBase:Trap", count);
        let mut req = ChainRequest::new(
            profile.clone(),
            ChainTarget::SkillAction(SkillActionTarget::Hunting {
                animal_id: "MelvorBase:Boar".into(),
            }),
        );
        req.mode = mode;
        req.self_supply_quantity = true;
        req.use_bank_for_submaterials = true;
        req.stage1_trials = 4;
        req.stage2_trials = 4;
        SimRunner::new(Arc::new(catalog.clone()), profile)
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .unwrap()
    };
    let short = hunt(1, CalcMode::SteadyState);
    assert_eq!(short.death_probability, 0.);
    assert_eq!(short.output_quantity, 1.);
    assert!(short.xp_by_skill["MelvorBase:Thieving"] > 0.);

    // A fixed order exposes the danger before the steady-state funding search can resize it.
    let fixed = hunt(100, CalcMode::TargetQuantity(100));
    assert_eq!(fixed.death_probability, 1.);
    let long = hunt(100, CalcMode::SteadyState);
    assert_eq!(long.death_probability, 1.);
    assert_eq!(long.effective_target_xp_per_hr, 0.);
    let reason = long.blocked_reason.unwrap();
    assert!(reason.contains("Deadly Target"), "{reason}");
    profile.owned_pool.set_bank_quantity("MelvorBase:Trap", 100);
    let row = rank(catalog, &profile, true);
    assert_eq!(row.death_probability, 1.);
    assert_eq!(row.effective_target_xp_per_hr, 0.);
    assert!(row.blocked_reason.unwrap().contains("Deadly Target"));
}

#[path = "danger/restocking.rs"]
mod restocking;

#[path = "danger/nested.rs"]
mod nested;
