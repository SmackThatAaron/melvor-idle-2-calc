use mi2_data::{
    GameCatalog, HuntingAnimal, MasteryGuildTask,
    profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout},
};
use mi2_sim::skills::{
    SkillActionTarget, SkillSimConfig, StopCondition, StopReason, simulate_skill_trial,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

#[test]
fn funded_counters_keep_bait_and_location_separate_after_depletion() {
    const BOAR: &str = "test:Boar";
    let skill = "MelvorBase:Hunting";
    let mut catalog = GameCatalog::default();
    catalog.hunting_animals.insert(
        BOAR.into(),
        HuntingAnimal {
            id: BOAR.into(),
            display_name: "Boar".into(),
            icon: String::new(),
            location: "forest".into(),
            tool: None,
            preferred_bait: Some("bait".into()),
            bait_modifier_template: vec![],
            trap_type: None,
            base_experience: 0.0,
            log_to_journal: true,
            base_journal_tracking_experience: 0.0,
            base_journal_trapping_experience: 30.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.0,
            base_max_track_interval: 1000.0,
            base_min_trap_interval: 1000.0,
            base_max_trap_interval: 1000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            products: vec![],
            surveying_products: vec![],
            rare_species: vec![],
            base_rare_species_chance: 0.0,
            enable_trapless: true,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    for (id, kind, data) in [
        (
            "baited",
            "HuntingTrapAnimal",
            json!({"Animal":BOAR,"UsingBait":true,"MaxProgress":2}),
        ),
        (
            "clean",
            "HuntingTrapAnimal",
            json!({"Animal":BOAR,"WithoutFail":true,"MaxProgress":2}),
        ),
        (
            "other",
            "HuntingTrapAnimal",
            json!({"Animal":"deer","WithoutFail":true,"MaxProgress":1}),
        ),
        (
            "here",
            "HuntingTrapAnimalLocation",
            json!({"Location":"forest","MaxProgress":2}),
        ),
        (
            "away",
            "HuntingTrapAnimalLocation",
            json!({"Location":"swamp","MaxProgress":1}),
        ),
    ] {
        catalog.mastery_guild_tasks.insert(
            id.into(),
            MasteryGuildTask {
                id: id.into(),
                skill_id: Some(skill.into()),
                category: "Test".into(),
                custom_description: None,
                goal: Some(json!({"Type":format!("MelvorBase:{kind}"),"Data":data})),
                condition_goal: None,
                has_trigger_goal: false,
                linked_task: None,
            },
        );
    }
    let mut bait = ConsumableSlotConfig::new("bait", DepletionMode::Deplete);
    bait.quantity_override = Some(1);
    let out = simulate_skill_trial(
        &catalog,
        &PlayerProfile::default(),
        &SkillLoadout {
            trapless_enabled: true,
            bait: Some(bait),
            ..Default::default()
        },
        &SkillActionTarget::Hunting {
            animal_id: BOAR.into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::MasteryTasks(
                [("here".into(), 2), ("baited".into(), 1)].into(),
            ),
            max_duration_hours: 0.1,
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(19),
    );
    assert_eq!(out.stop_reason, StopReason::ActionsReached);
    assert_eq!(out.actions_completed, 2);
    assert_eq!(
        out.mastery_increments,
        [
            ("baited".into(), 1),
            ("clean".into(), 2),
            ("here".into(), 2)
        ]
        .into()
    );
    assert!(
        !out.mastery_guild_hints
            .iter()
            .any(|h| h.task_id == "baited")
    );
}
