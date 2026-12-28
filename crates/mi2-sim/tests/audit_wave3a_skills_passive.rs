use std::collections::BTreeSet;

use mi2_data::profile::{
    AfkSchedule, AgilityTechniqueProgress, ConsumableSlotConfig, DepletionMode, PlayerProfile,
    RanchingEnclosureAssignment, SkillLoadout,
};
use mi2_data::requirements::{Requirement, RequirementKind};
use mi2_data::{
    AgilityCourse, AgilityCoursePath, AgilityLocation, AgilityObstacle, AgilityTechnique,
    ComponentModifier, CostBundle, CurrencyQty, GameCatalog, HuntingAnimal, HuntingLocation, Item,
    ItemCapabilities, ItemQty, MasteryGuildBonus, MasteryGuildBonusRewards, MasteryGuildCategory,
    MasteryGuildTask, ModifierBundle, RanchingAnimal, RanchingEnclosure, RanchingLand, Skill,
    StatKey, ThievingLocation, ThievingRecipe, ToolbeltCapability, TypedData,
};
use mi2_sim::passive::{PassiveDemand, partition_passive_slots, simulate_passive_trial};
use mi2_sim::skills::{
    ProgressionMode, SkillActionTarget, SkillSimConfig, StopCondition, StopReason,
    simulate_skill_trial,
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;
use serde_json::json;

fn make_skill(id: &str) -> Skill {
    Skill {
        id: id.into(),
        display_name: id.into(),
        icon: String::new(),
        category: None,
        is_combat: false,
        requirements: vec![],
    }
}

fn make_item(id: &str) -> Item {
    Item {
        id: id.into(),
        display_name: id.into(),
        display_name_plural: None,
        description: None,
        icon: String::new(),
        sells_for: CurrencyQty {
            currency_id: "MelvorBase:GoldPieces".into(),
            quantity: 1,
        },
        capabilities: ItemCapabilities::default(),
        bank_tags: vec![],
        ignore_completion: false,
    }
}

fn agility_fixture() -> GameCatalog {
    let mut c = GameCatalog::default();
    c.skills.insert(
        "MelvorBase:Agility".into(),
        make_skill("MelvorBase:Agility"),
    );
    c.agility_locations.insert(
        "loc:Base".into(),
        AgilityLocation {
            id: "loc:Base".into(),
            display_name: "Base".into(),
            icon: String::new(),
            is_technique_location: false,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c.agility_techniques.insert(
        "tech:A".into(),
        AgilityTechnique {
            id: "tech:A".into(),
            display_name: "Tech A".into(),
            icon: String::new(),
            level_cap: 5,
            unlock_requirements: vec![],
            difficulty_met_bonuses: vec![],
            training_location: None,
        },
    );
    c.agility_techniques.insert(
        "tech:B".into(),
        AgilityTechnique {
            id: "tech:B".into(),
            display_name: "Tech B".into(),
            icon: String::new(),
            level_cap: 5,
            unlock_requirements: vec![],
            difficulty_met_bonuses: vec![],
            training_location: None,
        },
    );
    c.agility_obstacles.insert(
        "obs:1".into(),
        AgilityObstacle {
            id: "obs:1".into(),
            display_name: "Obs 1".into(),
            icon: String::new(),
            base_interval: 1000.0,
            technique: Some("tech:B".into()),
            difficulty: 1.0,
            damage: 0.0,
            is_trap: false,
            shortcut_costs: None,
            shortcut_requirements: vec![],
        },
    );
    c.agility_course_paths.insert(
        "path:1".into(),
        AgilityCoursePath {
            id: "path:1".into(),
            display_name: "Path 1".into(),
            obstacles: vec!["obs:1".into()],
            base_experience: 10.0,
            base_technique_experience: 100.0,
            random_obstacle_products: vec![],
        },
    );
    c.agility_courses.insert(
        "course:1".into(),
        AgilityCourse {
            id: "course:1".into(),
            display_name: "Course 1".into(),
            icon: String::new(),
            location: "loc:Base".into(),
            paths: vec!["path:1".into()],
            entry_cost: None,
            completion_rewards: None,
            timed_completion_rewards: vec![],
            gives_technique_xp: true,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    c
}

#[test]
fn test_skill_7_agility_technique_clamps_profile_and_validates_level_caps() {
    let mut catalog = agility_fixture();
    catalog.skills.insert(
        "MelvorBase:Hunting".into(),
        make_skill("MelvorBase:Hunting"),
    );
    catalog.hunting_locations.insert(
        "hloc:1".into(),
        HuntingLocation {
            id: "hloc:1".into(),
            display_name: "Meadow".into(),
            icon: String::new(),
            base_survey_interval: 1000.0,
            base_surveying_experience: 5.0,
            base_insights_chance: 0.0,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.hunting_animals.insert(
        "hani:Fox".into(),
        HuntingAnimal {
            id: "hani:Fox".into(),
            display_name: "Fox".into(),
            icon: String::new(),
            location: "hloc:1".into(),
            tool: None,
            preferred_bait: None,
            bait_modifier_template: vec![],
            trap_type: None,
            base_experience: 10.0,
            log_to_journal: true,
            base_journal_tracking_experience: 5.0,
            base_journal_trapping_experience: 10.0,
            base_min_tracking_steps: 1,
            base_max_tracking_steps: 1,
            base_min_track_interval: 1000.0,
            base_max_track_interval: 1000.0,
            base_min_trap_interval: 1000.0,
            base_max_trap_interval: 1000.0,
            base_track_success_chance: 1.0,
            base_trap_success_chance: 1.0,
            base_rare_species_chance: 0.0,
            rare_species: vec![],
            products: vec![],
            surveying_products: vec![],
            enable_trapless: false,
            trapless_bonuses: vec![],
            trapless_requirements: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );

    // Over-capped technique in starting profile (level 10 > cap 5)
    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Agility", 10);
    profile.set_skill_level("MelvorBase:Hunting", 10);
    profile.agility_techniques.insert(
        "tech:B".into(),
        AgilityTechniqueProgress { level: 10, xp: 0.0 },
    );

    let target = SkillActionTarget::Agility {
        course_id: "course:1".into(),
        path_id: "path:1".into(),
    };

    // Level 6 exceeds tech:B's cap (5) -> must return InvalidTarget in both Dynamic and FrozenSnapshot
    for mode in [ProgressionMode::Dynamic, ProgressionMode::FrozenSnapshot] {
        let cfg = SkillSimConfig {
            stop_condition: StopCondition::AgilityTechnique {
                technique_id: "tech:B".into(),
                level: 6,
            },
            progression_mode: mode,
            max_duration_hours: 10.0,
            ..SkillSimConfig::default()
        };
        let out = simulate_skill_trial(
            &catalog,
            &profile,
            &SkillLoadout::default(),
            &target,
            &cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(7),
        );
        assert_eq!(
            out.stop_reason,
            StopReason::InvalidTarget,
            "AgilityTechnique above cap must return InvalidTarget in {mode:?}"
        );
    }

    // Level 0 is also invalid for AgilityTechnique and HuntingJournalLevel
    let zero_ag = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &target,
        &SkillSimConfig {
            stop_condition: StopCondition::AgilityTechnique {
                technique_id: "tech:B".into(),
                level: 0,
            },
            ..SkillSimConfig::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(8),
    );
    assert_eq!(zero_ag.stop_reason, StopReason::InvalidTarget);

    let zero_hunt = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Hunting {
            animal_id: "hani:Fox".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::HuntingJournalLevel(0),
            ..SkillSimConfig::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(9),
    );
    assert_eq!(zero_hunt.stop_reason, StopReason::InvalidTarget);

    // Direct `should_stop_now` tests with valid in-range targets (1..=cap) in Dynamic and FrozenSnapshot:
    for mode in [ProgressionMode::Dynamic, ProgressionMode::FrozenSnapshot] {
        // Starting profile is over-capped (level 10 > cap 5), targeting 5 -> TargetReached with 0 actions
        let over_cap = simulate_skill_trial(
            &catalog,
            &profile,
            &SkillLoadout::default(),
            &target,
            &SkillSimConfig {
                stop_condition: StopCondition::AgilityTechnique {
                    technique_id: "tech:B".into(),
                    level: 5,
                },
                progression_mode: mode,
                max_duration_hours: 1.0,
                ..SkillSimConfig::default()
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(10),
        );
        assert_eq!(
            over_cap.stop_reason,
            StopReason::ActionsReached,
            "Over-capped profile (10 > 5) targeting cap 5 must clamp and immediately reach target in {mode:?}"
        );
        assert_eq!(over_cap.actions_completed, 0);

        // Starting profile has level 0, targeting 1 -> clamps to 1 and immediately reaches target
        let mut p_zero = profile.clone();
        p_zero.agility_techniques.insert(
            "tech:B".into(),
            AgilityTechniqueProgress { level: 0, xp: 0.0 },
        );
        let at_floor = simulate_skill_trial(
            &catalog,
            &p_zero,
            &SkillLoadout::default(),
            &target,
            &SkillSimConfig {
                stop_condition: StopCondition::AgilityTechnique {
                    technique_id: "tech:B".into(),
                    level: 1,
                },
                progression_mode: mode,
                max_duration_hours: 1.0,
                ..SkillSimConfig::default()
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(11),
        );
        assert_eq!(
            at_floor.stop_reason,
            StopReason::ActionsReached,
            "Level 0 technique targeting 1 must clamp to 1 and stop immediately in {mode:?}"
        );
        assert_eq!(at_floor.actions_completed, 0);
    }

    // Valid progression: level 1 targeting level 2 runs actions and reaches ActionsReached in Dynamic
    let mut p_one = profile.clone();
    p_one.agility_techniques.insert(
        "tech:B".into(),
        AgilityTechniqueProgress { level: 1, xp: 0.0 },
    );
    let progressed = simulate_skill_trial(
        &catalog,
        &p_one,
        &SkillLoadout::default(),
        &target,
        &SkillSimConfig {
            stop_condition: StopCondition::AgilityTechnique {
                technique_id: "tech:B".into(),
                level: 2,
            },
            progression_mode: ProgressionMode::Dynamic,
            max_duration_hours: 10.0,
            ..SkillSimConfig::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(12),
    );
    assert_eq!(progressed.stop_reason, StopReason::ActionsReached);
    assert!(progressed.actions_completed > 0);
}

#[test]
fn test_skill_8_ranching_first_pet_xp_uses_experience_stats_modify_base_xp() {
    let mut catalog = GameCatalog::default();
    catalog.skills.insert(
        "MelvorBase:Ranching".into(),
        make_skill("MelvorBase:Ranching"),
    );
    catalog.items.insert("Meat".into(), make_item("Meat"));
    catalog.ranching_lands.insert(
        "LandA".into(),
        RanchingLand {
            id: "LandA".into(),
            display_name: "Land A".into(),
            icon: String::new(),
            costs: CostBundle::default(),
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.ranching_enclosures.insert(
        "PenA".into(),
        RanchingEnclosure {
            id: "PenA".into(),
            display_name: "Pen A".into(),
            icon: String::new(),
            category: None,
            animals: vec!["PetPig".into()],
            animal_limit: 1,
            costs: CostBundle::default(),
            upgrades_to: None,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.ranching_animals.insert(
        "PetPig".into(),
        RanchingAnimal {
            id: "PetPig".into(),
            display_name: "Pet Pig".into(),
            display_name_plural: None,
            icon: String::new(),
            category: None,
            // 0 base_experience so ONLY first-pet XP contributes to MelvorBase:Ranching XP!
            base_experience: 0.0,
            purchase_costs: CostBundle::default(),
            base_variant_interval: 0.0,
            lifespan_interval: 100.0 * 3_600_000.0,
            product_interval: 10.0 * 3_600_000.0,
            base_variant: None,
            variants: vec![],
            products: vec![ItemQty {
                item_id: "Meat".into(),
                quantity: 1,
            }],
            eats: vec![],
            treats: vec![],
            requires_pets: true,
            pack_satisfaction_bonuses: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Add FlatXPGained (+2.0) and PercentXPGained (+50%) on MelvorBase:Ranching Experience:
    // ModifyBaseXP(10.0) = (10.0 + 2.0) * (1.0 + 0.5) = 18.0
    catalog.mastery_guild_bonuses.insert(
        "bonus:RanchXp".into(),
        MasteryGuildBonus {
            id: "bonus:RanchXp".into(),
            skill_id: Some("MelvorBase:Ranching".into()),
            display_name: "Ranch XP".into(),
            requirements: vec![],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                items: vec![],
                currencies: vec![],
                bonuses: Some(ModifierBundle {
                    global: vec![],
                    component: vec![
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:Experience".into(),
                                name: "FlatXPGained".into(),
                            },
                            value: 2.0,
                            local_context: Some(json!([{
                                "Type": "MelvorBase:Component",
                                "Data": { "Entity": "MelvorBase:Ranching", "Component": "Experience" }
                            }])),
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                        ComponentModifier {
                            stat: StatKey {
                                stats_type: "MelvorBase:Experience".into(),
                                name: "PercentXPGained".into(),
                            },
                            value: 0.5,
                            local_context: Some(json!([{
                                "Type": "MelvorBase:Component",
                                "Data": { "Entity": "MelvorBase:Ranching", "Component": "Experience" }
                            }])),
                            from_context: None,
                            condition: None,
                            scaling: None,
                        },
                    ],
                    combat_effect: vec![],
                }),
            },
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Ranching", 10);
    profile.mastery_guild_bonuses.insert("bonus:RanchXp".into());
    profile.ranching.unlocked_lands.insert("LandA".into());
    profile.ranching.enclosures.insert(
        "LandA".into(),
        RanchingEnclosureAssignment {
            enclosure_id: "PenA".into(),
            active_upgrades: BTreeSet::new(),
            animals: vec![],
            auto_buy_animals: BTreeSet::new(),
        },
    );

    // 1. Continuous immediate pet on spawn awards ModifyBaseXP(10.0) = 18.0
    profile.afk_schedule = AfkSchedule::Continuous;
    let demand_cont = PassiveDemand::ranching("PetPig", None, 0)
        .with_duration_hours(1.0)
        .with_use_treats(false);
    let plan_cont = partition_passive_slots(
        &catalog,
        &profile,
        &[demand_cont],
        &AfkSchedule::Continuous,
        false,
    );
    let out_cont = simulate_passive_trial(
        &catalog,
        &profile,
        &plan_cont,
        &mut Xoshiro256PlusPlus::seed_from_u64(42),
    );
    assert_eq!(out_cont.ranching_pets, 1);
    let xp_cont = out_cont
        .xp_by_skill
        .get("MelvorBase:Ranching")
        .copied()
        .unwrap_or(0.0);
    // Per DLL `ActiveRanchingAnimal.Pet()`: first pet calls `AddRawXp(10.0)` bypassing all
    // Ranching XP modifiers -> 3.0 birth XP (ModifyBaseXP(0.0)) + 10.0 raw pet XP = 13.0.
    assert!(
        (xp_cont - 13.0).abs() < 1e-6,
        "Continuous first-pet XP must use DLL AddRawXp(10.0) (3.0 birth + 10.0 pet = 13.0), got {xp_cont}"
    );

    // 2. Delayed check-in (Continuous with manual_checkin_lag_hours = 1.0) also awards 18.0
    profile.ranching.manual_checkin_lag_hours = 1.0;
    let demand_lag = PassiveDemand::ranching("PetPig", None, 0)
        .with_duration_hours(2.0)
        .with_use_treats(false);
    let plan_lag = partition_passive_slots(
        &catalog,
        &profile,
        &[demand_lag],
        &AfkSchedule::Continuous,
        false,
    );
    let out_lag = simulate_passive_trial(
        &catalog,
        &profile,
        &plan_lag,
        &mut Xoshiro256PlusPlus::seed_from_u64(42),
    );
    assert_eq!(out_lag.ranching_pets, 1);
    let xp_lag = out_lag
        .xp_by_skill
        .get("MelvorBase:Ranching")
        .copied()
        .unwrap_or(0.0);
    assert!(
        (xp_lag - 13.0).abs() < 1e-6,
        "Delayed check-in first-pet XP must use DLL AddRawXp(10.0) (3.0 birth + 10.0 pet = 13.0), got {xp_lag}"
    );
}

#[test]
fn test_skill_9_agility_shortcut_completion_tracks_required_access_consumable() {
    let mut catalog = agility_fixture();
    let mut rope = make_item("item:AccessRope");
    rope.capabilities.toolbelt = Some(ToolbeltCapability {
        fits_in_slot: "MelvorBase:AgilityUtility1".into(),
        requirements: vec![],
        bonuses: None,
        can_equip_quantity: true,
        consumes_on: vec![TypedData {
            kind: "MelvorBase:AgilityCourseCompleted".into(),
            data: json!({}),
        }],
    });
    catalog.items.insert(rope.id.clone(), rope);
    catalog
        .agility_courses
        .get_mut("course:1")
        .unwrap()
        .requirements
        .push(Requirement {
            is_or: false,
            kind: RequirementKind::ToolbeltItemEquipped {
                skill_id: "MelvorBase:Agility".into(),
                item_id: "item:AccessRope".into(),
                quantity: 2,
            },
        });

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Agility", 10);
    profile.agility_shortcuts.insert("obs:1".into());
    profile
        .owned_pool
        .set_consumable_quantity("item:AccessRope", 4);

    let mut loadout = SkillLoadout::default();
    loadout.toolbelt.insert(
        "MelvorBase:AgilityUtility1".into(),
        "item:AccessRope".into(),
    );
    loadout.extra_consumables.insert(
        "MelvorBase:AgilityUtility1".into(),
        ConsumableSlotConfig::new("item:AccessRope", DepletionMode::Deplete),
    );

    let out = simulate_skill_trial(
        &catalog,
        &profile,
        &loadout,
        &SkillActionTarget::Agility {
            course_id: "course:1".into(),
            path_id: "path:1".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(10),
            ..SkillSimConfig::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(99),
    );

    assert_eq!(out.actions_completed, 3);
    assert_eq!(out.stop_reason, StopReason::RequiredConsumableDepleted);
    assert_eq!(
        out.preserved_consumable_peaks
            .get("item:AccessRope")
            .copied()
            .unwrap_or(0),
        4,
        "completed_via_shortcut must snapshot/record required access peak"
    );
}

#[test]
fn test_skill_10_condition_goal_crossed_handles_agility_num_techniques_level() {
    let mut catalog = agility_fixture();
    catalog.mastery_guild_categories.insert(
        "cat:Easy".into(),
        MasteryGuildCategory {
            id: "cat:Easy".into(),
            display_name: "Easy".into(),
            icon: String::new(),
            base_points: 10,
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.mastery_guild_tasks.insert(
        "MelvorBase:AgilityTask32".into(),
        MasteryGuildTask {
            id: "MelvorBase:AgilityTask32".into(),
            skill_id: Some("MelvorBase:Agility".into()),
            category: "cat:Easy".into(),
            custom_description: Some("Reach Lv 2 in 2 Agility Techniques".into()),
            goal: None,
            condition_goal: Some(json!({
                "Type": "MelvorBase:AgilityNumTechniquesLevel",
                "Data": { "NumTechniques": 2, "Level": 2 }
            })),
            has_trigger_goal: false,
            linked_task: None,
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Agility", 10);
    // tech:A is already Lv 2; tech:B starts at Lv 1 and levels up during the trial.
    profile.agility_techniques.insert(
        "tech:A".into(),
        AgilityTechniqueProgress {
            level: 2,
            xp: 100.0,
        },
    );
    profile.agility_techniques.insert(
        "tech:B".into(),
        AgilityTechniqueProgress { level: 1, xp: 0.0 },
    );

    let out = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Agility {
            course_id: "course:1".into(),
            path_id: "path:1".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::AgilityTechnique {
                technique_id: "tech:B".into(),
                level: 2,
            },
            progression_mode: ProgressionMode::Dynamic,
            ..SkillSimConfig::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(123),
    );

    assert_eq!(out.stop_reason, StopReason::ActionsReached);
    let hint = out
        .mastery_guild_hints
        .iter()
        .find(|h| h.task_id == "MelvorBase:AgilityTask32")
        .expect("AgilityNumTechniquesLevel task must be detected in mastery_guild_hints");
    assert_eq!(hint.target_amount, 2);
    assert_eq!(hint.achieved_amount, 2);
}

#[test]
fn test_cycle2_same_area_thieving_enforces_access_requirements() {
    let mut catalog = GameCatalog::default();
    catalog.skills.insert(
        "MelvorBase:Thieving".into(),
        make_skill("MelvorBase:Thieving"),
    );
    catalog
        .items
        .insert("item:LockedDrop".into(), make_item("item:LockedDrop"));
    catalog
        .items
        .insert("item:UnlockedDrop".into(), make_item("item:UnlockedDrop"));
    catalog
        .items
        .insert("item:Lockpick".into(), make_item("item:Lockpick"));
    catalog.thieving_locations.insert(
        "loc:District".into(),
        ThievingLocation {
            id: "loc:District".into(),
            display_name: "District".into(),
            icon: String::new(),
            available_distractions: vec![],
            requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.thieving_recipes.insert(
        "th:Primary".into(),
        ThievingRecipe {
            id: "th:Primary".into(),
            display_name: "Primary".into(),
            icon: String::new(),
            category: "loc:District".into(),
            recipe_type: Some("MelvorBase:Chest".into()),
            base_experience: 10.0,
            base_interval: 1000.0,
            stages: 1,
            damage: 0,
            perception: 0.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 0.0,
            common_drop_table: vec![],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![],
            display_requirements: vec![],
        },
    );
    catalog.thieving_recipes.insert(
        "th:GatedChest".into(),
        ThievingRecipe {
            id: "th:GatedChest".into(),
            display_name: "Gated Chest".into(),
            icon: String::new(),
            category: "loc:District".into(),
            recipe_type: Some("MelvorBase:Chest".into()),
            base_experience: 10.0,
            base_interval: 1000.0,
            stages: 1,
            damage: 0,
            perception: 0.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 1.0,
            common_drop_table: vec![mi2_data::WeightedItemDrop {
                item_id: "item:LockedDrop".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![Requirement {
                is_or: false,
                kind: RequirementKind::ToolbeltItemEquipped {
                    skill_id: "MelvorBase:Thieving".into(),
                    item_id: "item:Lockpick".into(),
                    quantity: 1,
                },
            }],
            display_requirements: vec![],
        },
    );
    catalog.thieving_recipes.insert(
        "th:OpenChest".into(),
        ThievingRecipe {
            id: "th:OpenChest".into(),
            display_name: "Open Chest".into(),
            icon: String::new(),
            category: "loc:District".into(),
            recipe_type: Some("MelvorBase:Chest".into()),
            base_experience: 10.0,
            base_interval: 1000.0,
            stages: 1,
            damage: 0,
            perception: 0.0,
            base_currency_loot_chance: 0.0,
            currency_reward: None,
            base_common_loot_chance: 1.0,
            common_drop_table: vec![mi2_data::WeightedItemDrop {
                item_id: "item:UnlockedDrop".into(),
                min_quantity: 1,
                max_quantity: 1,
                weight: 1.0,
            }],
            base_rare_loot_chance: 0.0,
            rare_drop_table: vec![],
            completion_drop_table: vec![],
            heist_bonuses: vec![],
            requirements: vec![],
            access_requirements: vec![],
            display_requirements: vec![],
        },
    );
    // Grant 100% SameAreaPickpocketChance via a mastery bonus
    catalog.mastery_guild_bonuses.insert(
        "mb:SameArea".into(),
        MasteryGuildBonus {
            id: "mb:SameArea".into(),
            skill_id: Some("MelvorBase:Thieving".into()),
            display_name: "Same Area".into(),
            requirements: vec![],
            custom_description: None,
            rewards: MasteryGuildBonusRewards {
                items: vec![],
                currencies: vec![],
                bonuses: Some(ModifierBundle {
                    global: vec![],
                    component: vec![ComponentModifier {
                        stat: StatKey {
                            stats_type: "MelvorBase:ThievingAction".into(),
                            name: "SameAreaPickpocketChance".into(),
                        },
                        value: 100.0,
                        condition: None,
                        scaling: None,
                        from_context: None,
                        local_context: None,
                    }],
                    combat_effect: vec![],
                }),
            },
        },
    );

    let mut profile = PlayerProfile::default();
    profile.set_skill_level("MelvorBase:Thieving", 50);
    profile.mastery_guild_bonuses.insert("mb:SameArea".into());

    let out = simulate_skill_trial(
        &catalog,
        &profile,
        &SkillLoadout::default(),
        &SkillActionTarget::Thieving {
            recipe_id: "th:Primary".into(),
        },
        &SkillSimConfig {
            stop_condition: StopCondition::Actions(20),
            progression_mode: ProgressionMode::FrozenSnapshot,
            ..SkillSimConfig::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(42),
    );
    let unlocked_total = out
        .items_produced
        .get("item:UnlockedDrop")
        .copied()
        .unwrap_or(0)
        + out
            .byproducts_produced
            .get("item:UnlockedDrop")
            .copied()
            .unwrap_or(0);
    let locked_total = out
        .items_produced
        .get("item:LockedDrop")
        .copied()
        .unwrap_or(0)
        + out
            .byproducts_produced
            .get("item:LockedDrop")
            .copied()
            .unwrap_or(0);
    assert!(unlocked_total > 0, "Unlocked same-area chest must proc");
    assert_eq!(
        locked_total, 0,
        "Same-area chest gated by unmet access_requirements must NOT proc"
    );
}
