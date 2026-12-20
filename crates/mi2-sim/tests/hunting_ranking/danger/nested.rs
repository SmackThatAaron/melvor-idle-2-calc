use super::*;

const BAIT: &str = "MelvorBase:BoarBait";
const TRAP: &str = "MelvorBase:Trap";

fn recipe(catalog: &mut GameCatalog, id: &str, output: &str, inputs: &[(&str, i64)], seconds: f64) {
    let mut craft = catalog.artisan_recipes["MelvorBase:MakeTrap"].clone();
    craft.id = id.into();
    craft.display_name = id.into();
    craft.base_interval = seconds * 1_000.;
    craft.products[0].item_id = output.into();
    craft.ingredients.items.clear();
    for &(item, quantity) in inputs {
        let mut ingredient = catalog.items["wood"].clone();
        ingredient.id = item.into();
        ingredient.display_name = item.into();
        catalog.items.entry(item.into()).or_insert(ingredient);
        craft.ingredients.items.push(ItemQty {
            item_id: item.into(),
            quantity,
        });
    }
    catalog.artisan_recipes.insert(id.into(), craft);
}

fn nested() -> (GameCatalog, PlayerProfile) {
    let (mut catalog, mut profile) = dangerous_bait();
    let thief = catalog
        .thieving_recipes
        .get_mut("MelvorBase:DeadlyTarget")
        .unwrap();
    thief.common_drop_table[0].item_id = "Spice".into();
    profile.owned_pool.set_bank_quantity("RareHerb", 1);
    (catalog, profile)
}

#[test]
fn banked_bait_cannot_validate_an_unused_spice_supplier() {
    for pinned in [false, true] {
        let (mut catalog, mut profile) = nested();
        recipe(&mut catalog, "MakeBait", BAIT, &[("Spice", 1)], 1.);
        if pinned {
            let skill = &catalog.artisan_recipes["MakeBait"].skill_id;
            profile
                .preferred_sources
                .insert(BAIT.into(), format!("recipe:{skill}:MakeBait"));
        } else {
            recipe(&mut catalog, "MakeSpice", "Spice", &[("RareHerb", 2)], 1.);
        }
        for (traps, bait) in [(100, 1), (10_000, 500)] {
            profile.owned_pool.set_bank_quantity(TRAP, traps);
            profile.owned_pool.set_bank_quantity(BAIT, bait);
            let row = rank(catalog.clone(), &profile, true);
            assert_eq!(row.death_probability, 1., "pinned {pinned}, traps {traps}");
            let reason = if bait == 1 {
                row.blocked_reason
            } else {
                assert_eq!(row.bank_limited_actions, Some(bait));
                row.stock_warning
            };
            assert!(reason.unwrap().contains("Deadly Target"));
        }
    }
}

#[test]
fn banked_traps_cannot_validate_an_unused_wood_supplier() {
    let (mut catalog, mut profile) = fatal_resupply();
    catalog
        .thieving_recipes
        .get_mut("MelvorBase:DeadlyTarget")
        .unwrap()
        .common_drop_table[0]
        .item_id = "wood".into();
    recipe(&mut catalog, "MakeWood", "wood", &[("RareHerb", 2)], 1.);
    profile.owned_pool.set_bank_quantity("RareHerb", 1);
    profile.owned_pool.set_bank_quantity("wood", 0);
    profile.owned_pool.set_bank_quantity(TRAP, 1);
    profile.owned_pool.set_bank_quantity(BAIT, 100);
    let row = rank(catalog, &profile, true);
    assert_eq!(row.death_probability, 1.);
    assert!(row.blocked_reason.unwrap().contains("Deadly Target"));
}

#[test]
fn a_safe_bait_recipe_can_use_a_different_banked_ingredient() {
    let (mut catalog, mut profile) = nested();
    let thief = catalog
        .thieving_recipes
        .get_mut("MelvorBase:DeadlyTarget")
        .unwrap();
    thief.perception = 3.;
    thief.damage = 3;
    recipe(
        &mut catalog,
        "MakeBaitA",
        BAIT,
        &[("Spice", 1), ("SaltA", 1)],
        1.,
    );
    recipe(&mut catalog, "MakeBaitB", BAIT, &[("SaltB", 1)], 30.);
    for item in [TRAP, "SaltA", "SaltB"] {
        profile.owned_pool.set_bank_quantity(item, 10_000);
    }
    profile.owned_pool.set_bank_quantity(BAIT, 500);
    let rank_fastest = |profile: &PlayerProfile| {
        rank_by(catalog.clone(), profile, true, ObjectiveMetric::FastestTime)
    };
    let row = rank_fastest(&profile);
    assert_eq!(row.death_probability, 0.);
    assert_eq!(row.stock_warning, None);
    assert_eq!(row.bank_limited_actions, Some(10_000));

    for spice in [1, 10] {
        profile.owned_pool.set_bank_quantity("Spice", spice);
        let partial = rank_fastest(&profile);
        assert_eq!(partial.death_probability, 0., "spice {spice}");
        assert_eq!(partial.bank_limited_actions, Some(10_000));
        assert_eq!(partial.sustainable_hours, row.sustainable_hours);
    }
    profile.owned_pool.set_bank_quantity("Spice", 0);
    let skill = &catalog.artisan_recipes["MakeBaitA"].skill_id;
    profile
        .preferred_sources
        .insert(BAIT.into(), format!("recipe:{skill}:MakeBaitB"));
    assert_eq!(
        row.sustainable_hours,
        rank_fastest(&profile).sustainable_hours
    );
    profile
        .preferred_sources
        .insert(BAIT.into(), format!("recipe:{skill}:MakeBaitA"));
    let pinned = rank_fastest(&profile);
    assert_eq!(pinned.death_probability, 1.);
    assert_eq!(pinned.bank_limited_actions, Some(500));
    assert!(pinned.stock_warning.unwrap().contains("Deadly Target"));
}

#[test]
fn a_replaced_recipe_can_drop_its_frozen_ingredient() {
    for output in [BAIT, TRAP] {
        let (mut catalog, mut profile) = nested();
        let thief = catalog
            .thieving_recipes
            .get_mut("MelvorBase:DeadlyTarget")
            .unwrap();
        thief.perception = 3.;
        thief.damage = 3;
        let kit = profile
            .skill_loadouts
            .get_mut("MelvorBase:Hunting")
            .unwrap();
        let animal = catalog.hunting_animals.get_mut("MelvorBase:Boar").unwrap();
        if output == BAIT {
            kit.trapless_enabled = true;
            kit.trap = None;
            animal.trapless_requirements.clear();
        } else {
            kit.trap.as_mut().unwrap().depletion_mode = DepletionMode::SelfSustain;
            kit.bait = None;
            animal.preferred_bait = None;
        }
        recipe(
            &mut catalog,
            "MakeA",
            output,
            &[("Spice", 1), ("SaltA", 1)],
            1.,
        );
        recipe(&mut catalog, "MakeB", output, &[("SaltB", 1)], 30.);
        catalog.artisan_recipes.remove("MelvorBase:MakeTrap");
        add_source(&mut catalog, "SaltA");
        for item in ["SaltA", "SaltB"] {
            profile.owned_pool.set_bank_quantity(item, 10_000);
        }
        profile.owned_pool.set_bank_quantity(output, 400);
        let row = rank_by(catalog, &profile, true, ObjectiveMetric::FastestTime);
        assert_eq!(
            row.death_probability, 0.,
            "{output} {:?}",
            row.stock_warning
        );
        assert_eq!(row.bank_limited_actions, Some(10_400), "{output}");
    }
}

#[test]
fn a_shorter_smithing_quote_cannot_hide_deadly_bar_resupply() {
    let (mut catalog, mut profile) = nested();
    let thief = catalog
        .thieving_recipes
        .get_mut("MelvorBase:DeadlyTarget")
        .unwrap();
    thief.perception = 3.;
    thief.damage = 3;
    thief.common_drop_table[0].item_id = "Bar".into();
    recipe(&mut catalog, "Forge", "pelt", &[("Bar", 1)], 60.);
    recipe(
        &mut catalog,
        "SlowUnaffordableBar",
        "Bar",
        &[("RareHerb", 2)],
        2000.,
    );
    profile.owned_pool.set_bank_quantity("Bar", 100);
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::SkillAction(SkillActionTarget::Artisan {
            skill_id: "MelvorBase:Smithing".into(),
            recipe_id: "Forge".into(),
            alternative_reward_mode_id: None,
        }),
    );
    req.mode = CalcMode::SteadyState;
    req.objective = ObjectiveMetric::FastestTime;
    req.use_bank_for_submaterials = true;
    req.steady_state_hours = 24.;
    req.stage1_trials = 4;
    req.stage2_trials = 4;
    let report = SimRunner::new(Arc::new(catalog), profile)
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(report.death_probability, 1.);
}

fn check_nested_trap_override(mode: CalcMode) {
    use mi2_sim::chain::ChainNodeOverride;

    let (mut catalog, profile) = fixture();
    let mut root = catalog.items["wood"].clone();
    root.id = "Root".into();
    catalog.items.insert(root.id.clone(), root);
    let mut trap = catalog.items[TRAP].clone();
    trap.id = "Trap2".into();
    trap.capabilities.hunting_trap.as_mut().unwrap().trap_type = "cage".into();
    catalog.items.insert(trap.id.clone(), trap);

    let mut animal = catalog.hunting_animals.remove("MelvorBase:Boar").unwrap();
    animal.id = "Animal1".into();
    animal.enable_trapless = false;
    animal.products[0].item_id = "Hide1".into();
    catalog
        .hunting_animals
        .insert(animal.id.clone(), animal.clone());
    animal.id = "Animal2".into();
    animal.trap_type = Some("cage".into());
    animal.products[0].item_id = "Hide2".into();
    catalog.hunting_animals.insert(animal.id.clone(), animal);

    recipe(&mut catalog, "MakeRoot", "Root", &[("Hide1", 1)], 1.);
    recipe(&mut catalog, "MakeTrap1", TRAP, &[("Hide2", 1)], 1.);
    recipe(&mut catalog, "FastTrap2", "Trap2", &[], 1.);
    recipe(&mut catalog, "SlowTrap2", "Trap2", &[], 1_000.);
    catalog.artisan_recipes.remove("MelvorBase:MakeTrap");
    add_source(&mut catalog, "Hide1");
    catalog
        .mining_recipes
        .get_mut("GatherHide1")
        .unwrap()
        .base_interval = 100_000.;
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);

    let mut req = ChainRequest::new(
        profile.clone(),
        ChainTarget::Item {
            item_id: "Root".into(),
        },
    );
    req.mode = mode;
    req.objective = ObjectiveMetric::FastestTime;
    req.steady_state_hours = 1.;
    req.stage1_trials = 2;
    req.stage2_trials = 2;
    let runner = SimRunner::new(Arc::new(catalog), profile);
    let simulate = |req: &ChainRequest| {
        runner
            .run_chain_two_stage(req, &SimJobToken::new(), |_| {})
            .unwrap()
    };

    let unpinned = simulate(&req);
    let hide = &unpinned.root.children[0];
    assert_eq!(hide.source_id, "gather:MelvorBase:Hunting:Animal1");
    let trap2 = &hide.children[0].children[0].children[0];
    assert_eq!(
        trap2.node_path_key,
        "Root/Hide1/consumable:MelvorBase:Trap/Hide2/consumable:Trap2"
    );
    assert_eq!(trap2.source_id, "recipe:MelvorBase:Smithing:FastTrap2");

    req.node_overrides.insert(
        trap2.node_path_key.clone(),
        ChainNodeOverride {
            source_id: Some("recipe:MelvorBase:Smithing:SlowTrap2".into()),
            ..Default::default()
        },
    );
    let pinned = simulate(&req);
    assert_eq!(
        pinned.root.children[0].source_id,
        "gather:MelvorBase:Mining:GatherHide1",
        "pinned route took {:.1}s per item",
        pinned.active_hours * 3_600. / pinned.output_quantity,
    );
}

#[test]
fn nested_trap_override_changes_steady_state_hide_supplier() {
    check_nested_trap_override(CalcMode::SteadyState);
}

#[test]
fn nested_trap_override_changes_finite_hide_supplier() {
    check_nested_trap_override(CalcMode::TargetQuantity(3));
}
