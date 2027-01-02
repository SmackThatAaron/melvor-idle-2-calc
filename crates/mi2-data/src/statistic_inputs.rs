//! Which lifetime counters can change a frozen quote or a guild goal?
//! Read all eligibility rules, including display rules and locked sources.
//! The simulation still receives the original, unmodified profile.
use crate::GameCatalog;
use crate::raw::RawTypedData;
use crate::requirements::{RequirementKind, parse_requirements};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub type Targets = BTreeMap<String, BTreeSet<String>>;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct StatisticInputs {
    pub gates: Targets,
    pub mastery: BTreeMap<String, Targets>,
    #[serde(default)]
    pub unreferenced_activity_timers: BTreeSet<String>,
}

fn track(targets: &mut Targets, kind: &RequirementKind) -> bool {
    use RequirementKind::*;
    let (stat, target) = match kind {
        ItemStatistic {
            statistic_id,
            item_id,
            ..
        } => (statistic_id, item_id),
        EnemyStatistic {
            statistic_id,
            enemy_id,
            ..
        } => (statistic_id, enemy_id),
        DungeonStatistic {
            statistic_id,
            dungeon_id,
            ..
        } => (statistic_id, dungeon_id),
        SlayerMasterStatistic {
            statistic_id,
            master_id,
            ..
        } => (statistic_id, master_id),
        CurrencyStatistic {
            statistic_id,
            currency_id,
            ..
        } => {
            if statistic_id.is_empty() || currency_id.is_empty() {
                return false;
            }
            let set = targets.entry(statistic_id.clone()).or_default();
            set.insert(currency_id.clone());
            if currency_id == "MelvorBase:GoldPieces" {
                set.insert("MelvorBase:GP".to_string());
            } else if currency_id == "MelvorBase:GP" {
                set.insert("MelvorBase:GoldPieces".to_string());
            }
            return true;
        }
        AgilityCourseStatistic {
            statistic_id,
            course_id,
            ..
        } => (statistic_id, course_id),
        AstrologyEventStatistic {
            statistic_id,
            event_id,
            ..
        } => (statistic_id, event_id),
        HuntingAnimalStatistic {
            statistic_id,
            animal_id,
            ..
        }
        | RanchingAnimalStatistic {
            statistic_id,
            animal_id,
            ..
        } => (statistic_id, animal_id),
        HuntingAnimalSpecies {
            statistic_id,
            species_id,
            ..
        } => (statistic_id, species_id),
        FarmingRecipeStatistic {
            statistic_id,
            recipe_id,
            ..
        } => (statistic_id, recipe_id),
        Unknown { .. } => return false,
        // Handle activity clocks separately. Other scalar counters stay exact.
        _ => return true,
    };
    if stat.is_empty() || target.is_empty() {
        return false;
    }
    targets
        .entry(stat.clone())
        .or_default()
        .insert(target.clone());
    true
}

// Conditions can have embedded or linked criteria. A reference anywhere in a
// goal is enough to keep that timer exact in every workload.
fn retain_referenced_clocks(value: &serde_json::Value, unused: &mut BTreeSet<String>) {
    match value {
        serde_json::Value::String(key) => {
            unused.remove(key);
        }
        serde_json::Value::Array(items) => {
            for v in items {
                retain_referenced_clocks(v, unused);
            }
        }
        serde_json::Value::Object(fields) => {
            for (k, v) in fields {
                unused.remove(k);
                retain_referenced_clocks(v, unused);
            }
        }
        _ => {}
    }
}

pub(crate) fn collect(catalog: &GameCatalog) -> Option<StatisticInputs> {
    if !catalog.unmodeled_schema_warnings.is_empty() {
        return None;
    }
    let mut inputs = StatisticInputs::default();
    for skill in catalog.skills.values() {
        if !skill.id.starts_with("MelvorBase:")
            || matches!(
                skill.id.as_str(),
                "MelvorBase:Farming" | "MelvorBase:Ranching"
            )
        {
            continue;
        }
        let id = if skill.is_combat {
            "MelvorBase:Combat"
        } else {
            &skill.id
        };
        for suffix in ["TotalTimeSpent", "OnlineTimeSpent", "OfflineTimeSpent"] {
            inputs
                .unreferenced_activity_timers
                .insert(format!("{id}{suffix}"));
        }
    }
    let mut known = true;
    catalog.visit_requirements(|group| {
        for r in group {
            if let RequirementKind::ValueStatistic { statistic_id, .. } = &r.kind {
                inputs.unreferenced_activity_timers.remove(statistic_id);
            }
            known &= track(&mut inputs.gates, &r.kind);
        }
    });
    if !known {
        return None;
    }
    // The journal also tracks first discoveries implicitly. Seeing a
    // collectable again must never count toward another unique find.
    for species in catalog.hunting_animal_species.values() {
        for drop in species.extra_products.iter().filter(|p| p.is_collectable) {
            inputs
                .gates
                .entry("MelvorBase:BankItemFound".into())
                .or_default()
                .insert(drop.item_id.clone());
        }
    }
    for trigger in catalog.mastery_guild_triggers.values() {
        retain_referenced_clocks(trigger, &mut inputs.unreferenced_activity_timers);
    }
    for quest in catalog.quests.values() {
        for step in &quest.steps {
            for task in &step.tasks {
                for goal in task.goals.iter().chain(&task.condition_goals) {
                    retain_referenced_clocks(goal, &mut inputs.unreferenced_activity_timers);
                }
            }
        }
    }
    for task in catalog.mastery_guild_tasks.values() {
        for goal in task.condition_goal.iter().chain(&task.goal) {
            retain_referenced_clocks(goal, &mut inputs.unreferenced_activity_timers);
        }
        if let Some(skill) = &task.skill_id {
            inputs.mastery.entry(skill.clone()).or_default();
        }
        let Some(cond) = &task.condition_goal else {
            continue;
        };
        let raw: RawTypedData = serde_json::from_value(cond.clone()).ok()?;
        let mut warnings = vec![];
        let reqs = parse_requirements(&[raw], "Mastery.ConditionGoal", &mut warnings);
        if !warnings.is_empty() {
            return None;
        }
        let req = reqs.first()?;
        if let Some(skill) = &task.skill_id {
            let scope = inputs.mastery.entry(skill.clone()).or_default();
            if !track(scope, &req.kind) {
                return None;
            }
        } else {
            let mut orphan_scope = Targets::new();
            if !track(&mut orphan_scope, &req.kind)
                || !orphan_scope.is_empty()
                || matches!(req.kind, RequirementKind::ValueStatistic { .. })
            {
                return None;
            }
        }
    }
    Some(inputs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::requirements::Requirement;
    use crate::{MasteryGuildBonus, MasteryGuildTask};

    #[test]
    #[ignore = "requires the local catalog via MI2_BASE_JSON"]
    fn installed_requirements_and_guild_statistic_scopes() {
        let bytes = std::fs::read_to_string(std::env::var("MI2_BASE_JSON").expect("MI2_BASE_JSON"))
            .unwrap();
        let catalog = crate::load_catalog_from_str(&bytes, "", Default::default()).unwrap();
        let deps =
            collect(&catalog).expect("unknown rule, review counter projections before reusing");
        let target_count = |t: &Targets| t.values().map(BTreeSet::len).sum::<usize>();
        let guild: usize = deps.mastery.values().map(target_count).sum();
        eprintln!(
            "Counter scopes: {} unlock references, {} skill groups, {} guild references",
            target_count(&deps.gates),
            deps.mastery.len(),
            guild
        );
        assert!(!deps.gates["MelvorBase:HerbloreItemGained"].is_empty());
        assert_eq!(deps.unreferenced_activity_timers.len(), 48);
        assert!(
            deps.unreferenced_activity_timers
                .contains("MelvorBase:CombatTotalTimeSpent")
        );
        assert_eq!(
            catalog.acquisition_index.statistic_inputs.as_ref(),
            Some(&deps)
        );
        for task in catalog.mastery_guild_tasks.values() {
            if let Some(skill) = &task.skill_id {
                let scope = &deps.mastery[skill];
                let Some(data) = task.condition_goal.as_ref().and_then(|g| g.get("Data")) else {
                    continue;
                };
                if let (Some(item), Some(stat)) =
                    (data["Item"].as_str(), data["Statistic"].as_str())
                {
                    assert!(scope[stat].contains(item), "{}", task.id);
                }
            }
        }
    }

    #[test]
    fn includes_locked_conditions_and_only_relevant_guild_targets() {
        let mut catalog = GameCatalog::default();
        let id = "MelvorBase:Cooking";
        catalog.skills.insert(
            id.into(),
            crate::Skill {
                id: id.into(),
                display_name: "Cooking".into(),
                icon: String::new(),
                category: None,
                is_combat: false,
                requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::ValueStatistic {
                        statistic_id: format!("{id}OnlineTimeSpent"),
                        value: 600.,
                    },
                }],
            },
        );
        catalog.mastery_guild_bonuses.insert(
            "access".into(),
            MasteryGuildBonus {
                id: "access".into(),
                display_name: "access".into(),
                skill_id: None,
                requirements: vec![Requirement {
                    is_or: false,
                    kind: RequirementKind::ItemStatistic {
                        statistic_id: "Found".into(),
                        item_id: "permit".into(),
                        value: 2.,
                    },
                }],
                custom_description: None,
                rewards: Default::default(),
            },
        );
        catalog.mastery_guild_tasks.insert(
            "make".into(),
            MasteryGuildTask {
                id: "make".into(),
                skill_id: Some("Crafting".into()),
                category: String::new(),
                custom_description: None,
                goal: Some(
                    serde_json::json!({"Data": {"Statistic": "MelvorBase:CookingTotalTimeSpent"}}),
                ),
                has_trigger_goal: false,
                linked_task: None,
                condition_goal: Some(serde_json::json!({
                    "Type": "MelvorBase:ItemStatistic",
                    "Data": { "Item": "staff", "Statistic": "Made", "Value": 10 }
                })),
            },
        );
        let inputs = collect(&catalog).unwrap();
        assert_eq!(
            inputs.unreferenced_activity_timers,
            BTreeSet::from([format!("{id}OfflineTimeSpent")])
        );
        assert!(inputs.gates["Found"].contains("permit"));
        assert!(!inputs.gates.contains_key("Made"));
        assert!(inputs.mastery["Crafting"]["Made"].contains("staff"));
        catalog
            .mastery_guild_tasks
            .get_mut("make")
            .unwrap()
            .condition_goal = Some(serde_json::json!({
            "Type":"other:Future", "Data": { "Statistic": "Mystery" }
        }));
        assert!(collect(&catalog).is_none());
    }

    #[test]
    fn currency_statistic_tracks_gp_and_gold_pieces_aliases() {
        let mut targets = Targets::new();
        assert!(track(
            &mut targets,
            &RequirementKind::CurrencyStatistic {
                statistic_id: "MelvorBase:CurrencyGained".into(),
                currency_id: "MelvorBase:GoldPieces".into(),
                value: 100.,
            },
        ));
        assert_eq!(
            targets["MelvorBase:CurrencyGained"],
            BTreeSet::from(["MelvorBase:GoldPieces".into(), "MelvorBase:GP".into()])
        );

        assert!(track(
            &mut targets,
            &RequirementKind::CurrencyStatistic {
                statistic_id: "MelvorBase:CurrencySpent".into(),
                currency_id: "MelvorBase:GP".into(),
                value: 50.,
            },
        ));
        assert_eq!(
            targets["MelvorBase:CurrencySpent"],
            BTreeSet::from(["MelvorBase:GP".into(), "MelvorBase:GoldPieces".into()])
        );

        assert!(track(
            &mut targets,
            &RequirementKind::CurrencyStatistic {
                statistic_id: "MelvorBase:CurrencyGained".into(),
                currency_id: "MelvorBase:SlayerCoins".into(),
                value: 10.,
            },
        ));
        assert_eq!(
            targets["MelvorBase:CurrencyGained"],
            BTreeSet::from([
                "MelvorBase:GoldPieces".into(),
                "MelvorBase:GP".into(),
                "MelvorBase:SlayerCoins".into(),
            ])
        );

        assert!(!track(
            &mut targets,
            &RequirementKind::CurrencyStatistic {
                statistic_id: String::new(),
                currency_id: "MelvorBase:GP".into(),
                value: 1.,
            },
        ));
        assert!(!track(
            &mut targets,
            &RequirementKind::CurrencyStatistic {
                statistic_id: "MelvorBase:CurrencyGained".into(),
                currency_id: String::new(),
                value: 1.,
            },
        ));
    }
}
