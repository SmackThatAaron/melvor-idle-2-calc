use super::tests::replay_skill;
use super::*;
use mi2_data::{AstrologyConstellation, AstrologyNode, AstrologyObservationEvent};
use serde_json::json;

const ASTRO: &str = "MelvorBase:Astrology";
const AGILITY: &str = "MelvorBase:Agility";
const TOTAL: &str = "MelvorBase:AstrologyTotalMajorNodesUnlocked";
const EVENTS: &str = "MelvorBase:AstrologyTimesEventObserved";

fn sky(c: &mut GameCatalog, id: &str) {
    let minor_nodes = vec![format!("{id}1"), format!("{id}2")];
    let major_nodes = vec![format!("{id}3")];
    for node in minor_nodes.iter().chain(&major_nodes) {
        c.astrology_nodes.insert(
            node.clone(),
            AstrologyNode {
                id: node.clone(),
                display_name: node.clone(),
                node_type: if minor_nodes.contains(node) {
                    "Minor"
                } else {
                    "Major"
                }
                .into(),
                description: None,
                bonuses: None,
                unlock_requirements: vec![],
            },
        );
    }
    c.astrology_constellations.insert(
        id.into(),
        AstrologyConstellation {
            id: id.into(),
            display_name: id.into(),
            icon: String::new(),
            category: None,
            base_experience: 1.,
            base_interval: 1000.,
            base_knowledge: 2.,
            minor_node_unlock_knowledge: vec![4, 10],
            minor_nodes,
            minor_nodes_per_major_node: 2,
            major_nodes,
            star_nodes: vec![],
            events: vec![],
            entities: vec![],
            per_minor_node_bonuses: None,
            requirements: vec![],
            secondary_requirements: vec![],
            display_requirements: vec![],
        },
    );
}

#[test]
fn node_goal_counts_open_slots_and_whole_studies_in_two_constellations() {
    let mut profile = PlayerProfile::default();
    profile.simple_statistics.insert(TOTAL.into(), 0.);
    profile
        .astrology_constellations
        .entry("A".into())
        .or_default()
        .knowledge = 9.;
    let goals = [json!({"Type":"MelvorBase:ValueStatistic","Data":{"Statistic":TOTAL,"Value":2}})];
    let path = replay_skill(ASTRO, &goals, profile, |c| {
        sky(c, "A");
        sky(c, "B")
    });
    let p = &path.ledger.profile;
    assert_eq!(p.simple_statistics[TOTAL], 2.);
    assert_eq!(p.astrology_constellations["A"].knowledge, 11.);
    assert_eq!(p.astrology_constellations["B"].knowledge, 10.);
    for state in p.astrology_constellations.values() {
        assert_eq!(state.unlocked_minor_nodes.len(), 2);
        assert_eq!(state.unlocked_major_nodes.len(), 1);
    }
    assert_eq!(
        path.ledger
            .steps
            .iter()
            .map(|s| s.step.actions)
            .sum::<u64>(),
        6
    );
}

#[test]
fn study_once_unlock_two_minors_and_use_the_available_major_slot() {
    let mut profile = PlayerProfile::default();
    profile
        .astrology_constellations
        .entry("A".into())
        .or_default()
        .knowledge = 8.;
    let goals = [
        json!({"Type":"MelvorBase:AstrologyMinorNodeUnlockCount","Data":{"Constellation":"A","Count":2}}),
        json!({"Type":"MelvorBase:AstrologyMajorNodeUnlockCount","Data":{"Constellation":"A","Count":1}}),
    ];
    let path = replay_skill(ASTRO, &goals, profile, |c| sky(c, "A"));
    let state = &path.ledger.profile.astrology_constellations["A"];
    assert_eq!(state.unlocked_minor_nodes.len(), 2);
    assert!(state.unlocked_major_nodes.contains("A3"));
    assert_eq!(
        path.ledger
            .steps
            .iter()
            .map(|s| s.step.actions)
            .sum::<u64>(),
        1
    );
}

#[test]
fn already_earned_knowledge_needs_a_selection_but_no_study_time() {
    let mut p = PlayerProfile::default();
    p.astrology_constellations
        .entry("A".into())
        .or_default()
        .knowledge = 10.;
    let goal = json!({"Type":"MelvorBase:AstrologyMajorNodeUnlockCount","Data":{"Constellation":"A","Count":1}});
    let route = replay_skill(ASTRO, &[goal], p, |c| sky(c, "A"));
    assert!(route.ledger.steps.is_empty());
    assert!(route.phases.iter().any(|p| p.label.contains("A3")));
    assert_eq!(
        route.ledger.profile.astrology_constellations["A"]
            .unlocked_major_nodes
            .len(),
        1
    );
}

#[test]
fn observational_goal_stops_on_the_actual_event_and_carries_the_count() {
    let mut p = PlayerProfile::default();
    p.astrology_event_statistics
        .entry(EVENTS.into())
        .or_default()
        .insert("star".into(), 1.);
    let goal = json!({"Type":"MelvorBase:AstrologyEventStatistic","Data":{"Statistic":EVENTS,"Event":"star","Value":4}});
    let path = replay_skill(ASTRO, &[goal], p, |c| {
        sky(c, "A");
        c.astrology_global_events.push("star".into());
        c.astrology_observation_events.insert(
            "star".into(),
            AstrologyObservationEvent {
                id: "star".into(),
                display_name: "Star".into(),
                icon: String::new(),
                event_type: String::new(),
                chance: 0.2,
                requirements: vec![],
            },
        );
    });
    assert_eq!(
        path.ledger
            .profile
            .astrology_event_statistic(EVENTS, "star"),
        4.
    );
    let actions = path.ledger.steps[0].step.actions;
    assert!(actions >= 3);
    assert_eq!(
        path.ledger.profile.astrology_constellations["A"].knowledge,
        actions as f64 * 2.
    );
}

#[test]
fn train_missing_techniques_on_both_paths_without_retraining_the_third() {
    use mi2_data::{AgilityCourse, AgilityCoursePath, AgilityObstacle, AgilityTechnique};
    let mut profile = PlayerProfile::default();
    profile.set_agility_technique_level("known", 2);
    let goal =
        json!({"Type":"MelvorBase:AgilityNumTechniquesLevel","Data":{"Level":2,"NumTechniques":3}});
    let path = replay_skill(AGILITY, &[goal], profile, |c| {
        for id in ["known", "jump", "dodge"] {
            c.agility_techniques.insert(
                id.into(),
                AgilityTechnique {
                    id: id.into(),
                    display_name: id.into(),
                    icon: String::new(),
                    level_cap: 40,
                    unlock_requirements: vec![],
                    difficulty_met_bonuses: vec![],
                    training_location: None,
                },
            );
            c.agility_obstacles.insert(
                id.into(),
                AgilityObstacle {
                    id: id.into(),
                    display_name: id.into(),
                    icon: String::new(),
                    base_interval: 1000.,
                    technique: Some(id.into()),
                    difficulty: 0.,
                    damage: 0.,
                    is_trap: false,
                    shortcut_costs: None,
                    shortcut_requirements: vec![],
                },
            );
            c.agility_course_paths.insert(
                id.into(),
                AgilityCoursePath {
                    id: id.into(),
                    display_name: id.into(),
                    obstacles: vec![id.into()],
                    base_experience: 1.,
                    base_technique_experience: 62.,
                    random_obstacle_products: vec![],
                },
            );
        }
        c.agility_courses.insert(
            "course".into(),
            AgilityCourse {
                id: "course".into(),
                display_name: "Course".into(),
                icon: String::new(),
                location: String::new(),
                paths: vec!["jump".into(), "dodge".into()],
                entry_cost: None,
                completion_rewards: None,
                timed_completion_rewards: vec![],
                gives_technique_xp: true,
                requirements: vec![],
                display_requirements: vec![],
            },
        );
        c.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(c);
    });
    assert_eq!(
        path.ledger
            .steps
            .iter()
            .map(|s| s.step.actions)
            .sum::<u64>(),
        4
    );
    for id in ["known", "jump", "dodge"] {
        assert_eq!(path.ledger.profile.agility_technique_level(id), 2);
    }
}

#[test]
fn tools_are_acquired_before_equipping_and_then_returned() {
    const SKILL: &str = "MelvorBase:Woodcutting";
    const ITEM: &str = "MelvorBase:Log";
    for bank in [0, 1] {
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_bank_quantity(ITEM, bank);
        let path = replay_skill(SKILL, &[json!({})], profile, |c| {
            let task = c.mastery_guild_tasks.get_mut("task0").unwrap();
            task.condition_goal = None;
            task.has_trigger_goal = true;
            c.mastery_guild_triggers.insert("task0".into(),json!({"Type":"MelvorBase:ToolbeltItemEquipped","Data":{"Component":{"Entity":SKILL},"Item":ITEM}}));
            c.toolbelt_slots.insert(
                "slot".into(),
                mi2_data::ToolbeltSlot {
                    id: "slot".into(),
                    display_name: "Slot".into(),
                    skill_id: Some(SKILL.into()),
                    fits_type: "tool".into(),
                    unlock_requirements: vec![],
                },
            );
            let mut item = mi2_data::Item {
                id: ITEM.into(),
                display_name: "Tool".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: mi2_data::CurrencyQty {
                    currency_id: "GP".into(),
                    quantity: 1,
                },
                capabilities: Default::default(),
                bank_tags: vec![],
                ignore_completion: false,
            };
            item.capabilities.toolbelt = Some(mi2_data::ToolbeltCapability {
                fits_in_slot: "tool".into(),
                requirements: vec![],
                bonuses: None,
                can_equip_quantity: false,
                consumes_on: vec![],
            });
            c.items.insert(ITEM.into(), item);
            c.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(c);
        });
        assert!(path.ledger.profile.mastery_guild_task_progress[SKILL]["task0"].trigger_met);
        assert_eq!(path.ledger.profile.owned_pool.bank_quantity(ITEM), 1);
        assert_eq!(
            path.ledger
                .steps
                .iter()
                .map(|s| s.step.actions)
                .sum::<u64>(),
            1 - bank
        );
        assert!(
            path.ledger
                .profile
                .loadout_for_skill(SKILL)
                .toolbelt
                .is_empty()
        );
    }
}

const HUNT: &str = "MelvorBase:Hunting";
const WOLF: &str = "MelvorBase:Wolf";
const RARE: &str = "MelvorBase:Rare";
const TRAP: &str = "MelvorBase:Log";

fn hunting_fixture(c: &mut GameCatalog) {
    let data = mi2_data::load_catalog_from_str(
        r#"{
        "Namespace":"MelvorBase", "Objects":{
            "HuntingAnimal":[{"Id":"Wolf","DisplayName":"Wolf","Location":"Plains",
                "BaseExperience":1,"LogToJournal":true,"BaseJournalTrackingExperience":1,
                "BaseJournalTrappingExperience":9,"BaseMinTrackingSteps":1,
                "BaseMaxTrackingSteps":1,"BaseMinTrackInterval":1000,"BaseMaxTrackInterval":1000,
                "BaseMinTrapInterval":1000,"BaseMaxTrapInterval":1000,"BaseTrackSuccessChance":1,
                "BaseTrapSuccessChance":1,"BaseRareSpeciesChance":1,
                "Products":[{"Item":"MelvorBase:Log","Quantity":1,"Chance":1}],
                "RareSpecies":[{"Species":"MelvorBase:Rare","Weight":1}]}],
            "Item":[{"Id":"Log","DisplayName":"Log"}],
            "HuntingAnimalSpecies":[{"Id":"Rare","DisplayName":"Rare"}]
        }}"#,
        "",
        Default::default(),
    )
    .unwrap();
    c.items = data.items;
    c.hunting_animals = data.hunting_animals;
    c.hunting_animal_species = data.hunting_animal_species;
    c.hunting_animals.get_mut(WOLF).unwrap().products.clear();
    c.hunting_animals.get_mut(WOLF).unwrap().trap_type = Some("snare".into());
    c.items.get_mut(TRAP).unwrap().capabilities.hunting_trap =
        Some(mi2_data::HuntingTrapCapability {
            trap_type: "snare".into(),
            trap_bonuses: vec![],
            fail_bonuses: vec![],
        });
    c.acquisition_index = mi2_data::acquisition::AcquisitionIndex::build(c);
}

#[test]
fn journal_uses_distinct_animals_and_stops_on_tracking_before_spending_a_trap() {
    let mut p = PlayerProfile::default();
    p.hunting_journal.entry(WOLF.into()).or_default().journal_xp = 19.;
    p.hunting_journal
        .entry("done".into())
        .or_default()
        .journal_level = 2;
    let goal = json!({"Type":"MelvorBase:HuntingMaxLevelAnimals","Data":{"Level":2,"Count":3}});
    let path = replay_skill(HUNT, &[goal], p, |c| {
        hunting_fixture(c);
        let mut other = c.hunting_animals[WOLF].clone();
        other.id = "other".into();
        other.enable_trapless = true;
        c.hunting_animals.insert(other.id.clone(), other);
    });
    let p = &path.ledger.profile;
    assert_eq!(p.hunting_journal[WOLF].journal_xp, 30.);
    assert_eq!(p.hunting_journal["other"].journal_xp, 30.);
    assert_eq!(p.owned_pool.bank_quantity(TRAP), 1);
    assert_eq!(p.hunting_unique_rare_species_found, 1);
    assert_eq!(
        p.hunting_species_statistic(crate::skills::hunting::TRAPPED, RARE),
        4.
    );
    assert_eq!(
        path.ledger
            .steps
            .iter()
            .filter(|s| s.step.skill_id == HUNT)
            .count(),
        2
    );
}

#[test]
fn named_species_provisions_only_the_remaining_catches() {
    let mut p = PlayerProfile::default();
    crate::skills::hunting::credit_species(
        &mut p,
        &std::collections::BTreeMap::from([(RARE.into(), 1)]),
    );
    let goal = json!({"Type":"MelvorBase:HuntingAnimalSpecies","Data":{"Species":RARE,"Statistic":crate::skills::hunting::TRAPPED,"Value":3}});
    let path = replay_skill(HUNT, &[goal], p, |c| {
        hunting_fixture(c);
        let animal = c.hunting_animals.get_mut(WOLF).unwrap();
        animal.enable_trapless = true;
        animal
            .trapless_requirements
            .push(mi2_data::requirements::Requirement {
                kind: RequirementKind::Level {
                    skill_id: HUNT.into(),
                    level: 20,
                },
                is_or: false,
            });
    });
    let p = &path.ledger.profile;
    assert_eq!(p.hunting_unique_rare_species_found, 1);
    assert_eq!(
        p.hunting_species_statistic(crate::skills::hunting::TRAPPED, RARE),
        3.
    );
    assert_eq!(p.hunting_journal[WOLF].journal_xp, 20.);
    assert_eq!(
        path.ledger
            .steps
            .iter()
            .map(|s| s.step.inputs.get(TRAP).copied().unwrap_or_default())
            .sum::<u64>(),
        2
    );
    assert_eq!(p.owned_pool.bank_quantity(TRAP), 0);
}

#[test]
#[ignore = "set MI2_BASE_JSON to the public catalog"]
fn installed_journal_goal_replays_from_zero_without_a_catch_task() {
    let data = std::fs::read_to_string(std::env::var("MI2_BASE_JSON").unwrap()).unwrap();
    let mut catalog = mi2_data::load_catalog_from_str(&data, "", Default::default()).unwrap();
    let goal = catalog.mastery_guild_tasks["MelvorBase:HuntingTask7"]
        .condition_goal
        .clone()
        .unwrap();
    assert_eq!(goal["Data"]["Level"], 5);
    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Crafting", 3);
    p.set_item_statistic("MelvorBase:CraftingItemGained", "MelvorBase:BasicSnare", 5.);
    for id in catalog.items.keys() {
        p.owned_pool.set_bank_quantity(id, 10000);
    }
    let path = replay_skill(HUNT, &[goal], p, |c| {
        catalog.mastery_guild_tasks = std::mem::take(&mut c.mastery_guild_tasks);
        catalog.mastery_guild_ranks = std::mem::take(&mut c.mastery_guild_ranks);
        *c = catalog;
    });
    let step = path
        .ledger
        .steps
        .iter()
        .find(|s| s.step.skill_id == HUNT)
        .unwrap();
    assert!(step.step.active_hours > 0.);
    assert_eq!(
        path.ledger.profile.hunting_journal[&step.step.activity_id].journal_level,
        5
    );
    eprintln!(
        "{}: {} catches, {:.1} seconds, {:?}",
        step.step.activity_id,
        step.step.actions,
        step.step.active_hours * 3600.,
        step.step.inputs
    );
}

#[test]
#[ignore = "set MI2_BASE_JSON to the public catalog"]
fn installed_tame_elk_requires_an_actual_rare_catch() {
    let data = std::fs::read_to_string(std::env::var("MI2_BASE_JSON").unwrap()).unwrap();
    let mut catalog = mi2_data::load_catalog_from_str(&data, "", Default::default()).unwrap();
    let goal = catalog.mastery_guild_tasks["MelvorBase:HuntingTask22"]
        .condition_goal
        .clone()
        .unwrap();
    let species = goal["Data"]["Species"].as_str().unwrap().to_owned();
    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Crafting", 3);
    p.set_item_statistic("MelvorBase:CraftingItemGained", "MelvorBase:BasicSnare", 5.);
    for id in catalog.skills.keys() {
        p.set_skill_level(id, mi2_data::requirements::MAX_LIVE_SKILL_LEVEL);
    }
    for id in catalog.items.keys() {
        p.owned_pool.set_bank_quantity(id, 10000);
    }
    let path = replay_skill(HUNT, &[goal], p, |c| {
        catalog.mastery_guild_tasks = std::mem::take(&mut c.mastery_guild_tasks);
        catalog.mastery_guild_ranks = std::mem::take(&mut c.mastery_guild_ranks);
        *c = catalog;
    });
    assert_eq!(
        path.ledger
            .profile
            .hunting_species_statistic(crate::skills::hunting::TRAPPED, &species),
        1.
    );
    let step = path
        .ledger
        .steps
        .iter()
        .find(|s| s.step.skill_id == HUNT)
        .unwrap();
    eprintln!(
        "{}: {} catches, {:.1} seconds, {:?}",
        step.step.activity_id,
        step.step.actions,
        step.step.active_hours * 3600.,
        step.step.inputs
    );
}

#[test]
fn unique_rare_skips_repeat_and_stops_on_new_species() {
    let mut p = PlayerProfile::default();
    crate::skills::hunting::credit_species(
        &mut p,
        &std::collections::BTreeMap::from([(RARE.into(), 7)]),
    );
    let goal = json!({"Type":"MelvorBase:HuntingUniqueRareSpeciesFound","Data":{"Count":2}});
    let path = replay_skill(HUNT, &[goal], p, |c| {
        hunting_fixture(c);
        let mut new = c.hunting_animal_species[RARE].clone();
        new.id = "new".into();
        c.hunting_animal_species.insert(new.id.clone(), new);
        let mut animal = c.hunting_animals[WOLF].clone();
        animal.id = "other".into();
        animal.rare_species[0].species_id = "new".into();
        c.hunting_animals.insert(animal.id.clone(), animal);
    });
    let p = &path.ledger.profile;
    assert_eq!(p.hunting_unique_rare_species_found, 2);
    assert_eq!(
        p.hunting_species_statistic(crate::skills::hunting::TRAPPED, RARE),
        7.
    );
    assert_eq!(
        p.hunting_species_statistic(crate::skills::hunting::TRAPPED, "new"),
        1.
    );
}

#[test]
fn collectable_goal_counts_new_item_once_even_with_repeat_drops() {
    let mut p = PlayerProfile::default();
    p.discovered_items.insert("old".into());
    p.hunting_unique_collectables_found = 1;
    let goal = json!({"Type":"MelvorBase:HuntingUniqueCollectablesFound","Data":{"Count":2}});
    let path = replay_skill(HUNT, &[goal], p, |c| {
        hunting_fixture(c);
        for id in ["old", "new", "new"] {
            c.hunting_animal_species
                .get_mut(RARE)
                .unwrap()
                .extra_products
                .push(mi2_data::ChanceItemQty {
                    item_id: id.into(),
                    quantity: 1,
                    chance: 1.,
                    is_collectable: true,
                });
        }
    });
    let p = &path.ledger.profile;
    assert_eq!(p.hunting_unique_collectables_found, 2);
    assert_eq!(p.item_statistic("MelvorBase:BankItemFound", "new"), 2.);
    assert_eq!(p.hunting_journal[WOLF].journal_xp, 10.);
}

#[test]
#[ignore = "set MI2_BASE_JSON to the public catalog"]
fn installed_unique_discovery_goals_replay() {
    let data = std::fs::read_to_string(std::env::var("MI2_BASE_JSON").unwrap()).unwrap();
    let catalog = mi2_data::load_catalog_from_str(&data, "", Default::default()).unwrap();
    let mut p = PlayerProfile::default();
    p.set_skill_level("MelvorBase:Crafting", 3);
    p.set_item_statistic("MelvorBase:CraftingItemGained", "MelvorBase:BasicSnare", 5.);
    for id in catalog.skills.keys() {
        p.set_skill_level(id, mi2_data::requirements::MAX_LIVE_SKILL_LEVEL);
    }
    for id in catalog.items.keys() {
        p.owned_pool.set_bank_quantity(id, 100_000);
    }
    // Unlock Torag Grounds and Moonlit Hills on this synthetic profile.
    p.agility_course_statistics
        .entry("MelvorBase:AgilityCourseCompleted".into())
        .or_default()
        .insert("MelvorBase:ToragGroundsTrail".into(), 50.);
    p.astrology_event_statistics
        .entry(EVENTS.into())
        .or_default()
        .insert("MelvorBase:CeedyrObservation6".into(), 1.);
    let mut goals: Vec<_> = catalog
        .mastery_guild_tasks
        .values()
        .filter_map(|task| task.condition_goal.as_ref())
        .filter(|goal| {
            matches!(
                goal["Type"].as_str(),
                Some(
                    "MelvorBase:HuntingUniqueRareSpeciesFound"
                        | "MelvorBase:HuntingUniqueCollectablesFound"
                )
            )
        })
        .collect();
    goals.sort_by_key(|goal| goal["Data"]["Count"].as_u64());
    assert_eq!(goals.len(), 9);
    for goal in goals {
        let count = goal["Data"]["Count"].as_u64().unwrap();
        eprintln!("{} {count}", goal["Type"]);
        let path = replay_skill(HUNT, std::slice::from_ref(goal), p.clone(), |c| {
            let mut installed = catalog.clone();
            installed.mastery_guild_tasks = std::mem::take(&mut c.mastery_guild_tasks);
            installed.mastery_guild_ranks = std::mem::take(&mut c.mastery_guild_ranks);
            *c = installed;
        });
        let profile = &path.ledger.profile;
        let found = if goal["Type"] == "MelvorBase:HuntingUniqueRareSpeciesFound" {
            profile.hunting_unique_rare_species_found
        } else {
            profile.hunting_unique_collectables_found
        };
        assert!(u64::from(found) >= count);
    }
}

#[test]
fn a_potion_history_gate_is_paid_once_without_an_optional_upgrade() {
    let Some(game) = guide::game::real_catalog() else {
        return;
    };
    let skill = "MelvorBase:Herblore";
    let stat = "MelvorBase:HerbloreItemGained";
    let base = "MelvorBase:MiningPotionP1A";
    let tier = "MelvorBase:MiningPotionP2A";
    let mut profile = PlayerProfile::default();
    profile.set_skill_progress(skill, 30, crate::skills::standard_xp_for_level(30));
    profile.set_item_statistic(stat, base, 743.);
    // The real P1 gate is 750 total bottles, with ten bottles per action.
    // P2 grants twelve per action. There is no extra stock for a duplicate order.
    for (id, n) in [
        ("EmptyVial", 626),
        ("PenrilHerb", 626),
        ("Clay", 1251),
        ("AttunedEssence", 625),
    ] {
        profile
            .owned_pool
            .set_bank_quantity(format!("MelvorBase:{id}"), n);
    }
    let goal = game.mastery_guild_tasks["MelvorBase:HerbloreTask76"]
        .goal
        .clone()
        .unwrap();
    let path = replay_skill(skill, &[goal], profile, |c| {
        for id in [base, tier] {
            let recipe = game.herblore_recipes[id].clone();
            c.herblore_recipes.insert(id.into(), recipe);
        }
        c.items = game.items.clone();
    });
    assert_eq!(path.upgrade_count(), 0);
    assert_eq!(path.ledger.profile.item_statistic(stat, base), 753.);
    assert_eq!(path.ledger.profile.item_statistic(stat, tier), 7500.);
    assert_eq!(
        path.ledger
            .profile
            .owned_pool
            .bank_quantity("MelvorBase:Clay"),
        0
    );
    assert_eq!(
        path.ledger
            .steps
            .iter()
            .map(|s| s.step.actions)
            .collect::<Vec<_>>(),
        vec![1, 625]
    );
}
