use mi2_data::profile::{PlayerProfile, SkillLoadout};
use mi2_data::{GameCatalog, load_catalog_from_str};
use mi2_sim::skills::{
    SkillActionTarget, SkillSimConfig, StopCondition, StopReason, simulate_skill_trial,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

fn catalog() -> GameCatalog {
    let data = json!({"Namespace":"MelvorBase","Objects":{
        "Item":[{"Id":"Lockpick","DisplayName":"Lockpick","Capabilities":{"MelvorBase:Toolbelt":{
            "FitsInSlot":"MelvorBase:ThievingTool",
            "ConsumesOn":[{"Type":"MelvorBase:ThievingActionPerformed","Data":{
                "Component":{"Entity":"MelvorBase:Thieving","Component":"Action"},"RecipeType":"MelvorBase:Chest"
            }}]
        }}}],
        "ThievingRecipe":[{"Id":"Vault","DisplayName":"Vault","Category":"MelvorBase:Town",
            "RecipeType":"MelvorBase:Chest","Stages":3,"Damage":1,"Perception":0,
            "BaseExperience":12,"BaseInterval":1000,"BaseCurrencyLootChance":0,
            "BaseCommonLootChance":1,"BaseRareLootChance":0,
            "CommonDropTable":[{"Item":"MelvorBase:Coin","MinQuantity":2,"MaxQuantity":2,"Weight":1}],
            "RareDropTable":[{"Item":"MelvorBase:Lockpick","MinQuantity":1,"MaxQuantity":1,"Weight":1}],
            "CompletionDropTable":[{"Item":"MelvorBase:Gem","MinQuantity":1,"MaxQuantity":1,"Weight":1}],
            "AccessRequirements":[
                {"Type":"MelvorBase:ToolbeltItemEquipped","Data":{"Component":{"Entity":"MelvorBase:Thieving"},"Item":"MelvorBase:Lockpick","Quantity":1}},
                {"Type":"MelvorBase:ToolbeltItemEquipped","Data":{"Component":{"Entity":"MelvorBase:Thieving"},"Item":"MelvorBase:Key","Quantity":1,"IsOr":true}}
            ]
        }],
        "AstrologyConstellation":[{"Id":"Star","DisplayName":"Star","BaseExperience":5,"BaseInterval":2000,
            "BaseKnowledge":2.5,"MinorNodeUnlockKnowledge":[5],"MinorNodesPerMajorNode":1,
            "SecondaryRequirements":[
                {"Type":"MelvorBase:Level","Data":{"Component":{"Entity":"MelvorBase:Woodcutting"},"Level":8}},
                {"Type":"MelvorBase:Level","Data":{"Component":{"Entity":"MelvorBase:Farming"},"Level":6,"IsOr":true}}
            ]
        }]
    }});
    load_catalog_from_str(&data.to_string(), "", Default::default()).unwrap()
}

#[test]
fn heist_requires_access_and_pays_each_stage_before_depletion() {
    let c = catalog();
    let mut p = PlayerProfile::default();
    p.owned_pool
        .bank_quantities
        .insert("MelvorBase:Lockpick".into(), 2);
    let run = |tool: Option<&str>| {
        let mut l = SkillLoadout::default();
        if let Some(id) = tool {
            l.toolbelt
                .insert("MelvorBase:ThievingTool".into(), id.into());
        }
        simulate_skill_trial(
            &c,
            &p,
            &l,
            &SkillActionTarget::Thieving {
                recipe_id: "MelvorBase:Vault".into(),
            },
            &SkillSimConfig {
                stop_condition: StopCondition::Actions(1),
                enforce_ingredient_stock: true,
                ..Default::default()
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(1),
        )
    };
    assert_eq!(run(None).elapsed_ticks, 0);
    let partial = run(Some("MelvorBase:Lockpick"));
    assert_eq!(partial.stop_reason, StopReason::RequiredConsumableDepleted);
    assert_eq!(partial.items_produced["MelvorBase:Coin"], 4);
    assert_eq!(partial.actions_completed, 0);
    assert!(partial.xp_gained.is_empty());
    assert!(!partial.items_produced.contains_key("MelvorBase:Gem"));
    let full = run(Some("MelvorBase:Key"));
    assert_eq!(full.sub_actions_performed, 3);
    assert_eq!(full.items_produced["MelvorBase:Coin"], 6);
    assert_eq!(full.items_produced["MelvorBase:Gem"], 1);
    assert_eq!(full.xp_gained["MelvorBase:Thieving"], 12.);
}

#[test]
fn study_checks_alternative_secondary_requirements_and_only_credits_finished_intervals() {
    let c = catalog();
    let mut p = PlayerProfile::default();
    let id = "MelvorBase:Star";
    p.astrology_constellations
        .entry(id.into())
        .or_default()
        .knowledge = 2.5;
    let run = |p: &PlayerProfile| {
        simulate_skill_trial(
            &c,
            p,
            &Default::default(),
            &SkillActionTarget::Astrology {
                constellation_id: id.into(),
            },
            &SkillSimConfig {
                stop_condition: StopCondition::DurationHours(3. / 3600.),
                ..Default::default()
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(1),
        )
    };
    assert_eq!(run(&p).elapsed_ticks, 0);
    p.set_skill_level("MelvorBase:Farming", 6);
    let out = run(&p);
    assert_eq!(out.actions_completed, 1);
    assert_eq!(out.final_astrology_knowledge[id], 5.);
    assert_eq!(out.final_astrology_available_minor_nodes[id], 1);
    assert_eq!(out.milestones[0].at_action, 1);
}

#[test]
#[ignore = "set MI2_BASE_JSON to the extracted game catalog"]
fn installed_heist_stages_and_aurora_expiration() {
    use mi2_data::profile::ActiveAstrologyBonusEvent;
    use mi2_sim::stats::ms_to_ticks;
    let data = std::fs::read_to_string(std::env::var("MI2_BASE_JSON").unwrap()).unwrap();
    // The base game does not register RareEvent. Opt it in only in this
    // synthetic catalog to exercise the shipped Aurora definition.
    let mut package: serde_json::Value = serde_json::from_str(&data).unwrap();
    package["EntityConfig"]["MelvorBase:Astrology"]["GlobalEvents"]
        .as_array_mut()
        .unwrap()
        .push(json!({"Priority":0,"Id":"MelvorBase:RareEvent"}));
    let mut c = load_catalog_from_str(&package.to_string(), "", Default::default()).unwrap();
    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Cooking", 10); // Unlock Thieving.
    p.set_skill_level("MelvorBase:Thieving", 50);
    p.set_skill_level("MelvorBase:Farming", 6);
    let id = "MelvorBase:ForbiddenLibrary";
    // Isolate stage count from the normal success roll.
    c.thieving_recipes.get_mut(id).unwrap().perception = 0.;
    let run = |p: &PlayerProfile, l: &SkillLoadout, target: SkillActionTarget, n| {
        simulate_skill_trial(
            &c,
            p,
            l,
            &target,
            &SkillSimConfig {
                stop_condition: StopCondition::Actions(n),
                ..Default::default()
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(7),
        )
    };
    let heist = SkillActionTarget::Thieving {
        recipe_id: id.into(),
    };
    let mut l = SkillLoadout::default();
    assert_eq!(run(&p, &l, heist.clone(), 1).elapsed_ticks, 0);
    for name in ["FireWizardHat", "FireWizardRobes"] {
        let item = format!("MelvorBase:{name}");
        let slot = c.items[&item]
            .capabilities
            .toolbelt
            .as_ref()
            .unwrap()
            .fits_in_slot
            .clone();
        l.toolbelt.insert(slot, item);
    }
    assert_eq!(run(&p, &l, heist.clone(), 1).sub_actions_performed, 10);
    p.set_skill_level("MelvorBase:Agility", 50);
    assert_eq!(run(&p, &l, heist, 1).sub_actions_performed, 9);

    p.active_astrology_bonus_event = Some(ActiveAstrologyBonusEvent {
        event_id: "MelvorBase:Aurora".into(),
        charges_left: 1,
        is_activated: true,
    });
    // The timer arms the next study before the completion handler spends
    // the last charge. The third interval is the first unboosted one.
    let study = SkillActionTarget::Astrology {
        constellation_id: "MelvorBase:Deedree".into(),
    };
    let first = run(&p, &Default::default(), study.clone(), 1);
    assert_eq!(first.elapsed_ticks, ms_to_ticks(2910.));
    assert!(first.final_active_astrology_bonus_event.is_none());
    let second = run(&p, &Default::default(), study.clone(), 2);
    assert_eq!(second.elapsed_ticks, 2 * ms_to_ticks(2910.));
    let third = run(&p, &Default::default(), study, 3);
    assert_eq!(
        third.elapsed_ticks,
        second.elapsed_ticks + ms_to_ticks(3000.)
    );
    assert!(third.final_active_astrology_bonus_event.is_none());
}

#[test]
fn fatal_attempts_do_not_disappear_when_supply_calibration_stops_early() {
    use mi2_data::profile::AfkSchedule;
    use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget};
    use mi2_sim::runner::{SimJobToken, SimRunner};
    let data = json!({"Namespace":"MelvorBase","Objects":{
        "ThievingRecipe":[{"Id":"Guard","DisplayName":"Guard","Category":"MelvorBase:Town",
        "RecipeType":"MelvorBase:Chest","Stages":1,"Damage":10000,"Perception":100000,
        "BaseExperience":12,"BaseInterval":1000,"BaseCurrencyLootChance":0,
        "BaseCommonLootChance":0,"BaseRareLootChance":0}]
    }});
    let c = load_catalog_from_str(&data.to_string(), "", Default::default()).unwrap();
    let p = PlayerProfile::default();
    let runner = SimRunner::new(std::sync::Arc::new(c), p.clone());
    let mut req = ChainRequest::new(
        p,
        ChainTarget::SkillAction(SkillActionTarget::Thieving {
            recipe_id: "MelvorBase:Guard".into(),
        }),
    );
    req.mode = CalcMode::AfkSchedule;
    let r = runner
        .optimize_afk_schedule(
            &req,
            &AfkSchedule::Repeating(vec![0.1]),
            &SimJobToken::new(),
        )
        .unwrap();
    let block = &r.blocks[0];
    assert!(block.death_probability > 0.);
    let s = block.supplies.as_ref().unwrap();
    assert!(s.deaths > 0 && !s.meets_target, "{s:?}");
    assert!(s.prep_hours.is_none() && !s.warnings.is_empty());
}
