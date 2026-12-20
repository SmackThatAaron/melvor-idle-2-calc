use mi2_data::GameCatalog;
use mi2_data::profile::{AfkSchedule, PlayerProfile};
use mi2_data::requirements::{Requirement, RequirementKind, has_impossible_level};
use mi2_sim::combat::CombatSimConfig;
use mi2_sim::planner::ledger::{Ledger, TimedStep};
use mi2_sim::skills::SkillSimConfig;

const MAGIC: &str = "MelvorBase:Magic";

#[test]
fn planner_keeps_excess_xp_without_granting_level_100() {
    assert_eq!(SkillSimConfig::default().skill_level_cap, 99);
    assert_eq!(CombatSimConfig::default().skill_level_cap, 99);
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(MAGIC, 99, 14_391_159.0);
    let mut ledger = Ledger::new(profile, AfkSchedule::Continuous);
    let step = TimedStep {
        skill_id: MAGIC.into(),
        actions: 1,
        active_hours: 0.001,
        xp_by_skill: [(MAGIC.into(), 1.0)].into(),
        complete: true,
        ..Default::default()
    };
    assert!(ledger.apply_timed(&GameCatalog::default(), step).unwrap());
    assert_eq!(ledger.profile.skills[MAGIC].xp, 14_391_160.0);
    assert_eq!(ledger.profile.skill_level(MAGIC), 99);
}

#[test]
fn live_level_requirements_end_at_99() {
    let gate = |level| Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: MAGIC.into(),
            level,
        },
    };
    assert!(!has_impossible_level(&[gate(99)]));
    assert!(has_impossible_level(&[gate(100)]));
}

#[test]
fn reading_an_older_profile_preserves_xp_and_caps_only_standard_levels() {
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(MAGIC, 120, 104_273_162.);
    let encoded = serde_json::to_vec(&profile).unwrap();
    let live: PlayerProfile = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(live.skill_level(MAGIC), 99);
    assert_eq!(live.skills[MAGIC].xp, 104_273_162.);
    assert_eq!(
        mi2_sim::skills::standard_level_from_xp(live.skills[MAGIC].xp, 120),
        120
    );
}

#[test]
fn excess_xp_never_silently_completes_an_impossible_chain_level_goal() {
    use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget};
    use mi2_sim::runner::{SimError, SimJobToken, SimRunner};
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(MAGIC, 99, 104_273_162.);
    let runner = SimRunner::new(Default::default(), profile.clone());
    for target_level in [0, 100, u32::MAX] {
        let mut req = ChainRequest::new(
            profile.clone(),
            ChainTarget::Item {
                item_id: "Synthetic".into(),
            },
        );
        req.mode = CalcMode::TargetLevel {
            skill_id: Some(MAGIC.into()),
            target_level,
        };
        let result = runner.run_chain_two_stage(&req, &SimJobToken::new(), |_| {});
        assert!(matches!(result, Err(SimError::InvalidTarget(msg)) if msg.contains("1 to 99")));
    }
}
