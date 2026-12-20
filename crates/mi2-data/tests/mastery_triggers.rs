use std::collections::{BTreeMap, BTreeSet};

use mi2_data::{GameCatalog, load_catalog_from_str};
use serde_json::{Value, json};

#[test]
fn normalizes_only_registered_pets_with_simple_skill_xp_triggers() {
    let trigger = json!({
        "Type": "MelvorBase:ChancePerExperience",
        "Data": {
            "Component": {"Entity": "Woodcutting", "Component": "Experience"},
            "ScaleFactor": 1000,
            "Chance": null,
            "Conditions": null
        }
    });
    let pet = |id: &str, trigger: Value| json!({"Id": id, "DisplayName": id, "Trigger": trigger});
    let mut pets = vec![
        pet("Simple", trigger.clone()),
        pet("Unregistered", trigger.clone()),
    ];
    for (id, key, value) in [
        ("Conditional", "Conditions", json!([{"Type": "Other"}])),
        ("FixedChance", "Chance", json!(0.5)),
        ("UnknownFilter", "Filter", json!(true)),
        ("Zero", "ScaleFactor", json!(0)),
        ("Negative", "ScaleFactor", json!(-1)),
        ("WrongType", "ScaleFactor", json!("1000")),
        ("Missing", "ScaleFactor", Value::Null),
    ] {
        let mut changed = trigger.clone();
        changed["Data"][key] = value;
        pets.push(pet(id, changed));
    }
    let mut unknown_skill = trigger.clone();
    unknown_skill["Data"]["Component"]["Entity"] = json!("Unknown");
    pets.push(pet("UnknownSkill", unknown_skill));
    let mut other_component = trigger.clone();
    other_component["Data"]["Component"]["Component"] = json!("MasteryExperience");
    pets.push(pet("OtherComponent", other_component));
    let mut other_type = trigger.clone();
    other_type["Type"] = json!("Test:ChancePerExperience");
    pets.push(pet("OtherType", other_type));
    let mut with_goal = pet("WithGoal", trigger);
    with_goal["Goal"] = json!({"Type": "Test:Other"});
    pets.push(with_goal);

    let registered: Vec<_> = pets
        .iter()
        .filter(|pet| pet["Id"] != "Unregistered")
        .map(|pet| json!({"Id": format!("MelvorBase:{}", pet["Id"].as_str().unwrap())}))
        .collect();
    let raw = json!({
        "Namespace": "MelvorBase",
        "Objects": {"Pet": pets},
        "EntityConfig": {"MelvorBase:Woodcutting": {"Pets": registered}}
    });
    let catalog = load_catalog_from_str(&raw.to_string(), "", Default::default()).unwrap();
    assert_eq!(catalog.pets.len(), registered.len());
    assert!(!catalog.pets.contains_key("MelvorBase:Unregistered"));
    assert_eq!(catalog.pet_xp_triggers.len(), 1);
    let trigger = &catalog.pet_xp_triggers["MelvorBase:Simple"];
    assert_eq!(trigger.skill_id, "MelvorBase:Woodcutting");
    assert_eq!(trigger.scale_factor, 1000.0);

    let mut serialized = serde_json::to_value(&catalog).unwrap();
    let restored: GameCatalog = serde_json::from_value(serialized.clone()).unwrap();
    assert_eq!(restored.pet_xp_triggers, catalog.pet_xp_triggers);
    serialized
        .as_object_mut()
        .unwrap()
        .remove("pet_xp_triggers");
    let legacy: GameCatalog = serde_json::from_value(serialized).unwrap();
    assert!(legacy.pet_xp_triggers.is_empty());
}

#[test]
fn preserves_live_triggers_and_reads_legacy_catalogs() {
    let trigger = json!({"Type":"Test:Future", "Data":{"Extra":[true, null, 42]}});
    let raw = json!({
        "Namespace":"Test",
        "Objects":{"MasteryGuildTask":[
            {"Id":"Live","Category":"Test:C","TriggerGoal":trigger},
            {"Id":"Plain","Category":"Test:C","TriggerGoal":null},
            {"Id":"Hidden","Category":"Test:C","TriggerGoal":trigger}
        ]},
        "EntityConfig":{"Test:Skill":{"MasteryGuildTasks":[{"Id":"Test:Live"},{"Id":"Test:Plain"}]}}
    });
    let catalog = load_catalog_from_str(&raw.to_string(), "", Default::default()).unwrap();
    assert_eq!(catalog.mastery_guild_tasks.len(), 2);
    assert!(catalog.mastery_guild_tasks["Test:Live"].has_trigger_goal);
    assert!(!catalog.mastery_guild_tasks["Test:Plain"].has_trigger_goal);
    assert_eq!(
        catalog.mastery_guild_triggers,
        BTreeMap::from([("Test:Live".into(), trigger)])
    );
    let mut legacy = serde_json::to_value(catalog).unwrap();
    legacy
        .as_object_mut()
        .unwrap()
        .remove("mastery_guild_triggers")
        .unwrap();
    let restored: GameCatalog = serde_json::from_value(legacy).unwrap();
    assert!(restored.mastery_guild_triggers.is_empty());
    assert!(restored.mastery_guild_tasks["Test:Live"].has_trigger_goal);
}

fn item_statistic(goal: &Value) -> Option<(&str, &str, u64)> {
    (goal["Type"] == "MelvorBase:ItemStatistic").then(|| {
        let data = &goal["Data"];
        (
            data["Statistic"].as_str().unwrap(),
            data["Item"].as_str().unwrap(),
            data["Value"].as_u64().unwrap(),
        )
    })
}

#[test]
fn installed_mastery_tasks_match_registry_and_raw_goals() {
    let temp = tempfile::tempdir().unwrap();
    let path = if let Some(path) = std::env::var_os("MI2_BASE_JSON") {
        path.into()
    } else {
        let Ok(install) = mi2_pck::steam::detect_melvor_install(None) else {
            eprintln!("Skipping mastery registry check without installed catalog");
            return;
        };
        mi2_pck::extract_game_bundle(&install, temp.path())
            .unwrap()
            .melvor_base_json
    };
    let source = std::fs::read_to_string(path).unwrap();
    let catalog = load_catalog_from_str(&source, "", Default::default()).unwrap();
    let raw: Value = serde_json::from_str(&source).unwrap();
    let registered: BTreeSet<_> = raw["EntityConfig"]
        .as_object()
        .unwrap()
        .values()
        .filter_map(|config| config["MasteryGuildTasks"].as_array())
        .flatten()
        .map(|entry| entry["Id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        registered,
        catalog.mastery_guild_tasks.keys().cloned().collect()
    );
    let mut expected_stats = BTreeMap::new();
    let mut expected_triggers = BTreeMap::new();
    for task in raw["Objects"]["MasteryGuildTask"].as_array().unwrap() {
        let id = format!(
            "{}:{}",
            raw["Namespace"].as_str().unwrap(),
            task["Id"].as_str().unwrap()
        );
        if !registered.contains(&id) {
            continue;
        }
        if let Some(stat) = item_statistic(&task["ConditionGoal"]) {
            expected_stats.insert(id.clone(), stat);
        }
        if !task["TriggerGoal"].is_null() {
            expected_triggers.insert(id, task["TriggerGoal"].clone());
        }
    }
    let mut actual_stats = BTreeMap::new();
    for (id, task) in &catalog.mastery_guild_tasks {
        assert_eq!(
            task.has_trigger_goal,
            expected_triggers.contains_key(id),
            "{id}"
        );
        if let Some(stat) = task.condition_goal.as_ref().and_then(item_statistic) {
            actual_stats.insert(id.clone(), stat);
        }
    }
    assert_eq!(actual_stats.len(), 552);
    assert_eq!(actual_stats, expected_stats);
    assert_eq!(catalog.mastery_guild_triggers, expected_triggers);
    let mut counts = [0; 3];
    for trigger in catalog.mastery_guild_triggers.values() {
        let data = &trigger["Data"];
        match trigger["Type"].as_str().unwrap() {
            "MelvorBase:EquipmentItemEquipped" => {
                assert!(data["Item"].is_string());
                assert_eq!(data["Component"]["Component"], "Equipment");
                counts[0] += 1;
            }
            "MelvorBase:ToolbeltItemEquipped" => {
                assert!(data["Item"].is_string());
                assert_eq!(data["Component"]["Component"], "Toolbelt");
                assert!(data.get("SlotCategory").is_some());
                counts[1] += 1;
            }
            "MelvorBase:RanchingSameAnimalCount" => {
                assert!(data["Animal"].is_string());
                assert!(data["MinimumCount"].as_u64().unwrap() > 0);
                assert!(data["SameEnclosure"].is_boolean());
                counts[2] += 1;
            }
            other => panic!("unexpected trigger {other}"),
        }
    }
    assert_eq!(counts, [141, 4, 30]);
}
