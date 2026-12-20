use mi2_data::profile::{PlayerProfile, SkillLoadout};
use mi2_data::{
    AgilityCourse, AgilityCoursePath, AgilityObstacle, GameCatalog, ItemQty, TimedCompletionReward,
};
use mi2_sim::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, SkillTrialOutcome, StopCondition,
    StopReason, simulate_skill_trial,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;

const AGILITY: &str = "MelvorBase:Agility";
const COURSE: &str = "MelvorBase:TimedTest";
const PATH: &str = "MelvorBase:TimedTestPath";
const FOREIGN_PATH: &str = "MelvorBase:ForeignPath";
const REWARD: &str = "MelvorBase:TimedTestReward";

fn run(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    course_id: &str,
    path_id: &str,
    actions: u64,
    preview: bool,
) -> SkillTrialOutcome {
    simulate_skill_trial(
        catalog,
        profile,
        &profile.loadout_for_skill(AGILITY),
        &SkillActionTarget::Agility {
            course_id: course_id.into(),
            path_id: path_id.into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(actions),
            progression_mode: ProgressionMode::FrozenSnapshot,
            ignore_unlock_requirements: preview,
            max_duration_hours: 10.0,
            stop_on_death: false,
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(237),
    )
}

fn synthetic() -> GameCatalog {
    use mi2_data::requirements::{Requirement, RequirementKind};
    let mut catalog = GameCatalog::default();
    catalog.agility_obstacles.insert(
        "MelvorBase:TimedTestObstacle".into(),
        AgilityObstacle {
            id: "MelvorBase:TimedTestObstacle".into(),
            display_name: "Test Obstacle".into(),
            icon: String::new(),
            base_interval: 50.0,
            technique: Some("MelvorBase:Jumping".into()),
            difficulty: 0.0,
            damage: 1.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: Vec::new(),
        },
    );
    for path in [PATH, FOREIGN_PATH] {
        catalog.agility_course_paths.insert(
            path.into(),
            AgilityCoursePath {
                id: path.into(),
                display_name: path.into(),
                obstacles: vec!["MelvorBase:TimedTestObstacle".into()],
                base_experience: 1.0,
                base_technique_experience: 0.0,
                random_obstacle_products: Vec::new(),
            },
        );
    }
    catalog.agility_courses.insert(
        COURSE.into(),
        AgilityCourse {
            id: COURSE.into(),
            display_name: "Timed Test".into(),
            icon: String::new(),
            location: String::new(),
            paths: vec![PATH.into()],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: vec![TimedCompletionReward {
                time_in_ms: 50.0,
                chance: 1.0,
                items: vec![ItemQty {
                    item_id: REWARD.into(),
                    quantity: 1,
                }],
            }],
            gives_technique_xp: false,
            requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::Level {
                    skill_id: AGILITY.into(),
                    level: 10,
                },
            }],
            display_requirements: Vec::new(),
        },
    );
    catalog
}

#[test]
fn agility_timed_rewards_require_unlocked_course_and_its_own_path() {
    let catalog = synthetic();
    let mut profile = PlayerProfile::default();
    let locked = run(&catalog, &profile, COURSE, PATH, 1, false);
    assert_eq!(locked.stop_reason, StopReason::InvalidTarget);
    assert_eq!(locked.total_produced(REWARD), 0);
    let preview = run(&catalog, &profile, COURSE, PATH, 1, true);
    assert_eq!(preview.total_produced(REWARD), 1);
    profile.set_skill_level(AGILITY, 10);
    let mismatched = run(&catalog, &profile, COURSE, FOREIGN_PATH, 1, true);
    assert_eq!(mismatched.stop_reason, StopReason::InvalidTarget);
    assert_eq!(mismatched.total_produced(REWARD), 0);
    let unlocked = run(&catalog, &profile, COURSE, PATH, 1, false);
    assert_eq!(unlocked.total_produced(REWARD), 1);
    let mut incomplete_path = catalog;
    incomplete_path
        .agility_course_paths
        .get_mut(PATH)
        .unwrap()
        .obstacles
        .push("MelvorBase:MissingObstacle".into());
    let incomplete = run(&incomplete_path, &profile, COURSE, PATH, 1, false);
    assert_eq!(incomplete.stop_reason, StopReason::InvalidTarget);
}

#[test]
fn agility_timed_rewards_use_only_the_fastest_qualifying_bracket() {
    let mut catalog = synthetic();
    let rewards = &mut catalog
        .agility_courses
        .get_mut(COURSE)
        .unwrap()
        .timed_completion_rewards;
    rewards[0].chance = 0.0;
    rewards.push(TimedCompletionReward {
        time_in_ms: 1200.0,
        chance: 1.0,
        items: vec![ItemQty {
            item_id: REWARD.into(),
            quantity: 1,
        }],
    });
    let profile = PlayerProfile::default();
    let exact_fastest = run(&catalog, &profile, COURSE, PATH, 1, true);
    assert_eq!(exact_fastest.total_produced(REWARD), 0);
    catalog
        .agility_obstacles
        .values_mut()
        .next()
        .unwrap()
        .base_interval = 1100.0;
    let slower = run(&catalog, &profile, COURSE, PATH, 1, true);
    assert_eq!(slower.total_produced(REWARD), 1);
}

#[test]
#[ignore = "requires a local Steam installation and uses synthetic unlocked Agility profiles"]
fn midnight_escape_is_attainable_with_three_light_pieces() {
    const MIDNIGHT: &str = "MelvorBase:MidnightEscape";
    const ADVANCED: &str = "MelvorBase:MidnightEscapeAdvancedPath";
    const BOX: &str = "MelvorBase:MidnightEscapeRewardBox";
    let install = mi2_pck::steam::detect_melvor_install(None).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let bundle = mi2_pck::extract_game_bundle(&install, tmp.path()).unwrap();
    let catalog = mi2_data::load_catalog(&bundle).unwrap();

    let mut profile = PlayerProfile::default();
    profile.set_skill_level(AGILITY, 90);
    profile.unlock_astrology_major_node("MelvorBase:Ko", "MelvorBase:KoMajor4");
    for technique in catalog.agility_techniques.values() {
        profile.set_agility_technique_level(&technique.id, technique.level_cap);
    }
    let naked = run(&catalog, &profile, MIDNIGHT, ADVANCED, 30, false);
    assert_eq!(naked.actions_completed, 30);
    assert_eq!(naked.total_produced(BOX), 0);
    let mut over_cap_profile = profile.clone();
    for technique in catalog.agility_techniques.values() {
        over_cap_profile.set_agility_technique_level(&technique.id, technique.level_cap + 10);
    }
    let over_cap = run(&catalog, &over_cap_profile, MIDNIGHT, ADVANCED, 30, false);
    assert_eq!(over_cap.total_produced(BOX), 0);
    assert_eq!(over_cap.elapsed_ticks, naked.elapsed_ticks);

    let mut light = SkillLoadout::default();
    for id in [
        "MelvorBase:LightHeadwear",
        "MelvorBase:LightBody",
        "MelvorBase:LightPants",
    ] {
        let capability = catalog.items[id].capabilities.toolbelt.as_ref().unwrap();
        light
            .toolbelt
            .insert(capability.fits_in_slot.clone(), id.into());
        profile.owned_pool.mark_owned(id);
    }
    profile.skill_loadouts.insert(AGILITY.into(), light);
    let speed = run(&catalog, &profile, MIDNIGHT, ADVANCED, 30, false);
    assert_eq!(speed.actions_completed, 30);
    assert!(speed.total_produced(BOX) > 0);
    eprintln!(
        "Midnight Escape over 30 clears: {} plain boxes at {:.3} h, {} Light-set boxes at {:.3} h",
        naked.total_produced(BOX),
        naked.elapsed_hours,
        speed.total_produced(BOX),
        speed.elapsed_hours
    );

    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
    use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
    use mi2_sim::runner::{SimJobToken, SimRunner};
    use std::sync::Arc;

    profile.set_skill_level("MelvorBase:Hitpoints", 99);
    profile.set_shop_purchase("MelvorBase:AutoEat2", 1);
    profile.set_shop_purchase("MelvorBase:AutoEat3", 1);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:ApplePie", 500);
    profile.skill_loadouts.get_mut(AGILITY).unwrap().food = Some(ConsumableSlotConfig::new(
        "MelvorBase:ApplePie",
        DepletionMode::Deplete,
    ));
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: BOX.into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(1);
    req.objective = ObjectiveMetric::FastestTime;
    req.progression_mode = Some(ProgressionMode::FrozenSnapshot);
    req.stage1_trials = 4;
    req.stage2_trials = 4;
    let mut plain = req.clone();
    plain
        .profile
        .skill_loadouts
        .get_mut(AGILITY)
        .unwrap()
        .toolbelt
        .clear();
    let impossible = runner
        .run_chain_two_stage(&plain, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(impossible.goal_completed_trials, Some(0));
    assert_eq!(impossible.wall_clock_hours, 0.0);
    let chain = runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap();
    assert_eq!(chain.goal_completed_trials, Some(4));
    assert_eq!(chain.output_quantity, 1.0);
    assert_eq!(chain.death_probability, 0.0);
    eprintln!(
        "Midnight Escape timed-box chain: {:.3} modeled hours",
        chain.wall_clock_hours
    );
}

#[test]
fn skipping_a_shortcut_does_not_skip_the_timed_obstacle_after_it() {
    use mi2_data::{
        ComponentModifier, MasteryGuildBonus, MasteryGuildBonusRewards, ModifierBundle, StatKey,
    };
    const MIDDLE: &str = "MelvorBase:ShortcutObstacle";
    const FINISH: &str = "MelvorBase:FinishObstacle";
    const SKIP_BONUS: &str = "MelvorBase:GuaranteedSkip";
    let mut catalog = synthetic();
    let base = catalog.agility_obstacles.values().next().unwrap().clone();
    let mut middle = base.clone();
    middle.id = MIDDLE.into();
    middle.base_interval = 5000.0;
    middle.shortcut_costs = Some(Default::default());
    catalog.agility_obstacles.insert(MIDDLE.into(), middle);
    let mut finish = base;
    finish.id = FINISH.into();
    finish.base_interval = 1000.0;
    catalog.agility_obstacles.insert(FINISH.into(), finish);
    catalog
        .agility_course_paths
        .get_mut(PATH)
        .unwrap()
        .obstacles
        .extend([MIDDLE.into(), FINISH.into()]);
    catalog.mastery_guild_bonuses.insert(
        SKIP_BONUS.into(),
        MasteryGuildBonus {
            id: SKIP_BONUS.into(),
            skill_id: Some(AGILITY.into()),
            display_name: "Guaranteed Skip".into(),
            requirements: Vec::new(),
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                bonuses: Some(ModifierBundle {
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: AGILITY.into(),
                            name: "SkipObstacleChance".into(),
                        },
                        value: 1.0,
                        local_context: None,
                        from_context: None,
                        condition: None,
                        scaling: None,
                    }],
                    ..Default::default()
                }),
                ..Default::default()
            },
        },
    );
    let mut profile = PlayerProfile::default();
    profile.set_skill_level(AGILITY, 10);
    profile.agility_shortcuts.insert(MIDDLE.into());
    profile.mastery_guild_bonuses.insert(SKIP_BONUS.into());
    let report = run(&catalog, &profile, COURSE, PATH, 1, false);
    assert_eq!(report.actions_completed, 1);
    assert_eq!(report.elapsed_ticks, 63);
    assert_eq!(report.total_produced(REWARD), 0);
    profile.set_skill_level(AGILITY, 99);
    let impossible = timed_chain(catalog.clone(), profile.clone());
    assert_eq!(impossible.goal_completed_trials, Some(0));
    assert_eq!(impossible.wall_clock_hours, 0.0);

    // Missing the first skip lets the shortcut roll to bypass the finish.
    let bonus = catalog.mastery_guild_bonuses.get_mut(SKIP_BONUS).unwrap();
    bonus.rewards.bonuses.as_mut().unwrap().component[0].value = 0.1;
    assert_eq!(
        timed_chain(catalog.clone(), profile.clone()).goal_completed_trials,
        Some(2)
    );
    profile.agility_shortcuts.clear();
    assert_eq!(
        timed_chain(catalog.clone(), profile.clone()).goal_completed_trials,
        Some(0)
    );

    // A level unlock after the first clear makes the second obstacle skippable.
    use mi2_data::requirements::{Requirement, RequirementKind};
    profile.mastery_guild_bonuses.clear();
    profile.set_skill_progress(
        AGILITY,
        98,
        mi2_sim::skills::standard_xp_for_level(99) - 1.0,
    );
    catalog
        .agility_course_paths
        .get_mut(PATH)
        .unwrap()
        .obstacles
        .pop();
    let bonus = catalog.mastery_guild_bonuses.get_mut(SKIP_BONUS).unwrap();
    bonus.rewards.bonuses.as_mut().unwrap().component[0].value = 1.0;
    bonus.requirements.push(Requirement {
        is_or: false,
        kind: RequirementKind::Level {
            skill_id: AGILITY.into(),
            level: 99,
        },
    });
    let report = timed_chain(catalog, profile);
    assert_eq!(report.goal_completed_trials, Some(2));
    assert!(report.wall_clock_hours * 3600.0 > 5.0);
}

fn timed_chain(
    mut catalog: GameCatalog,
    profile: PlayerProfile,
) -> mi2_sim::chain::ChainSimulationReport {
    use mi2_data::{CurrencyQty, Item, ItemCapabilities, acquisition::AcquisitionIndex};
    use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
    use mi2_sim::runner::{SimJobToken, SimRunner};
    catalog.items.insert(
        REWARD.into(),
        Item {
            id: REWARD.into(),
            display_name: REWARD.into(),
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
    catalog.acquisition_index = AcquisitionIndex::build(&catalog);
    let runner = SimRunner::new(std::sync::Arc::new(catalog), profile.clone());
    let mut req = ChainRequest::new(
        profile,
        ChainTarget::Item {
            item_id: REWARD.into(),
        },
    );
    req.mode = CalcMode::TargetQuantity(1);
    req.objective = ObjectiveMetric::FastestTime;
    req.progression_mode = Some(ProgressionMode::Dynamic);
    req.stage1_trials = 2;
    req.stage2_trials = 2;
    runner
        .run_chain_two_stage(&req, &SimJobToken::new(), |_| {})
        .unwrap()
}

#[test]
fn timed_chain_uses_the_viable_path_and_prices_the_reachable_band() {
    let mut catalog = synthetic();
    let mut profile = PlayerProfile::default();
    profile.set_skill_level(AGILITY, 99);
    let course = catalog.agility_courses.get_mut(COURSE).unwrap();
    course.paths.push(FOREIGN_PATH.into());
    let path = catalog.agility_course_paths.get_mut(PATH).unwrap();
    path.obstacles = vec![path.obstacles[0].clone(); 2];
    let report = timed_chain(catalog.clone(), profile.clone());
    assert_eq!(report.goal_completed_trials, Some(2));
    assert!(
        matches!(report.root.source_kind, mi2_data::acquisition::SourceKind::AgilityReward {
        path_id: Some(ref id), ..
    } if id == FOREIGN_PATH)
    );

    let course = catalog.agility_courses.get_mut(COURSE).unwrap();
    course.paths.pop();
    let mut alternative = course.clone();
    alternative.id = "MelvorBase:Reliable".into();
    alternative.paths = vec![FOREIGN_PATH.into()];
    alternative.timed_completion_rewards[0].time_in_ms = 150.0;
    let path = catalog.agility_course_paths.get_mut(FOREIGN_PATH).unwrap();
    path.obstacles = vec![path.obstacles[0].clone(); 3];
    let mut slow = course.timed_completion_rewards[0].clone();
    slow.time_in_ms = 100.0;
    slow.chance = 0.01;
    course.timed_completion_rewards.push(slow);
    catalog
        .agility_courses
        .insert(alternative.id.clone(), alternative);
    let report = timed_chain(catalog, profile);
    assert_eq!(report.root.source_id, "agility:MelvorBase:Reliable:timed");
    assert_eq!(report.goal_completed_trials, Some(2));
}
