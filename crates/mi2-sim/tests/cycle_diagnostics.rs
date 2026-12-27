use mi2_data::GameCatalog;
use mi2_data::profile::PlayerProfile;
use mi2_sim::chain::{
    CalcMode, ChainNodeOverride, ChainRequest, ChainTarget, ObjectiveMetric, RateDenominator,
};
use mi2_sim::runner::{SimJobToken, SimRunner};
use mi2_sim::skills::ProgressionMode;
use std::sync::Arc;

#[path = "support/real_catalog.rs"]
mod real_catalog;
#[path = "support/skill_access.rs"]
mod skill_access;

fn catalog() -> Arc<GameCatalog> {
    Arc::new(
        real_catalog::real_catalog()
            .expect("installed game or MI2_BASE_JSON")
            .clone(),
    )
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

#[test]
#[ignore = "requires installed catalog"]
fn starter_stone_is_unlocked_but_cannot_drop_essence_without_a_bonus() {
    let cat = catalog();
    let mut p = synthetic_profile(&cat, 1);
    let stone = &cat.mining_recipes["MelvorBase:Stone"];
    let gates = cat.effective_mining_recipe_requirements(stone);
    let can_mine = |p: &PlayerProfile| {
        mi2_data::requirements::evaluate_requirements(&gates, p, &cat).is_unlocked()
    };
    assert!(!can_mine(&p));
    p.set_skill_level("MelvorBase:Woodcutting", 2);
    assert!(can_mine(&p));
    let runner = SimRunner::new(cat, p.clone());
    let id = "MelvorBase:RuneEssence";
    let mut req = request(&p, id, 1);
    for source in [
        None,
        Some("gather:MelvorBase:Mining:MelvorBase:Stone"),
        Some("bank_stock"),
    ] {
        if let Some(source) = source {
            req.node_overrides.insert(
                id.into(),
                ChainNodeOverride {
                    source_id: Some(source.into()),
                    ..Default::default()
                },
            );
        }
        let report = runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .unwrap();
        assert_eq!(report.goal_completed_trials, Some(0));
        assert_eq!(report.output_quantity, 0.);
        assert_eq!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("0%") && w.contains("essence drop chance")),
            source != Some("bank_stock"),
            "{source:?} {:?}",
            report.warnings
        );
    }
}

#[test]
#[ignore = "requires installed catalog"]
fn automatic_spider_hunt_funds_its_traps_without_starting_string() {
    let cat = catalog();
    let p = synthetic_profile(&cat, 99);
    let runner = SimRunner::new(cat, p.clone());
    for item in ["FortifiedString", "FortifiedPitfallTrap", "SpiderSilk"] {
        let req = request(&p, &format!("MelvorBase:{item}"), 1);
        let report = runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .unwrap();
        assert_eq!(report.goal_completed_trials, Some(1), "{item}");
        assert!(report.output_quantity >= 1.0, "{item}");
        assert_eq!(report.death_probability, 0.0, "{item}");
        assert!(!report.any_cycle_detected, "{item}");
        assert_eq!(report.root.qty_from_bank, 0.0);
    }
}

#[test]
#[ignore = "requires installed catalog"]
fn rare_seed_uses_viable_alternative_after_partial_failure_and_respects_pin() {
    let cat = catalog();
    let p = synthetic_profile(&cat, 99);
    let runner = SimRunner::new(cat, p.clone());
    let id = "MelvorBase:SporlyleHerbSeed";
    let mut req = request(&p, id, 1);
    for trials in [1, 32] {
        req.stage1_trials = trials;
        req.stage2_trials = trials;
        let r = runner
            .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
            .unwrap();
        assert_eq!(r.death_probability, 0., "{}", r.root.source_id);
        assert_eq!(r.goal_completed_trials, Some(trials));
    }
    let explicit = "gather:MelvorBase:Thieving:MelvorBase:Herbalist";
    req.node_overrides.insert(
        id.into(),
        ChainNodeOverride {
            source_id: Some(explicit.into()),
            ..Default::default()
        },
    );
    let r = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(r.root.source_id, explicit);
    assert!(r.death_probability > 0. && r.death_probability < 1.);
}
