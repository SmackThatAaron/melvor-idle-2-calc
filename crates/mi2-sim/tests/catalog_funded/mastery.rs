use super::PlayerProfile;
use super::{GameCatalog, SourceKind, stocked};
use mi2_data::MasteryGuildTask;
use mi2_data::acquisition::CandidateSource;
use mi2_data::requirements::RequirementKind;
use std::collections::BTreeMap;

pub(super) fn installed() -> GameCatalog {
    super::game::real_catalog().expect("installed game").clone()
}

fn goals(c: &GameCatalog) -> impl Iterator<Item = (&MasteryGuildTask, &str, &str, f64)> {
    c.mastery_guild_tasks.values().filter_map(|task| {
        let goal = task.condition_goal.as_ref()?;
        if goal["Type"] != "MelvorBase:ItemStatistic" {
            return None;
        }
        let data = &goal["Data"];
        Some((
            task,
            data["Statistic"].as_str().unwrap(),
            data["Item"].as_str().unwrap(),
            data["Value"].as_f64().unwrap(),
        ))
    })
}

fn producer_source(
    c: &GameCatalog,
    p: &PlayerProfile,
    item: &str,
    producer: &str,
) -> Option<CandidateSource> {
    c.acquisition_index
        .sources_for_item(item, p, true)
        .into_iter()
        .find(|s| {
            s.skill_id.as_deref() == Some(producer)
                && matches!(
                    s.kind,
                    SourceKind::Gathering { .. }
                        | SourceKind::Recipe { .. }
                        | SourceKind::Passive { .. }
                        | SourceKind::CombatDrop { .. }
                        | SourceKind::AgilityReward { .. }
                )
        })
}

#[test]
#[ignore = "requires installed game"]
fn guild_item_sources() {
    let c = installed();
    let p = stocked(&c);
    let mut counts = BTreeMap::<_, usize>::new();
    let mut missing = Vec::new();
    for (task, stat, item, _) in goals(&c) {
        let skill = stat.strip_suffix("ItemGained").unwrap();
        *counts.entry(skill).or_default() += 1;
        if producer_source(&c, &p, item, skill).is_none() {
            missing.push((&task.id, stat, item));
        }
    }
    eprintln!("{counts:?}");
    assert_eq!(counts.values().sum::<usize>(), 552);
    assert!(missing.is_empty(), "{missing:?}");
}

#[test]
#[ignore = "requires installed game"]
fn guild_item_routes() {
    check_routes(None);
}

#[test]
#[ignore = "requires installed game"]
fn guild_item_routes_sample() {
    check_routes(Some(&[
        ("WoodcuttingTask44", 1),
        ("RunecraftingTask1", 3),
        ("FletchingTask100", 3),
        ("CraftingTask1", 2),
        ("FiremakingTask43", 1),
        ("MiningTask93", 1),
        ("FarmingTask7", 1),
        ("RanchingTask85", 1),
        ("PrayerTask101", 1),
        ("FishingTask76", 1),
        ("ThievingTask88", 1),
        ("ThievingTask137", 1),
        ("ThievingTask164", 1),
        ("AgilityTask42", 1),
    ]));
}

// Stocked supplies all feed and food. Add the animal unlocks and the disguise
// or key for this source only, since different targets use conflicting slots.
fn prepare_goal(
    c: &GameCatalog,
    profile: &mut PlayerProfile,
    item: &str,
    source: &CandidateSource,
) {
    super::prepare_source(
        profile,
        c,
        item,
        &source.kind,
        source.expected_quantity_per_action.is_none(),
    );
    if let SourceKind::Passive {
        skill_id,
        recipe_id,
    } = &source.kind
        && skill_id == "MelvorBase:Ranching"
    {
        for req in c.effective_ranching_animal_requirements(&c.ranching_animals[recipe_id]) {
            if let RequirementKind::HuntingAnimalSpecies {
                statistic_id,
                species_id,
                value,
            } = req.kind
            {
                profile
                    .hunting_species_statistics
                    .entry(statistic_id)
                    .or_default()
                    .insert(species_id, value);
            }
        }
    }
    if let SourceKind::Gathering {
        skill_id,
        recipe_id,
    } = &source.kind
        && skill_id == "MelvorBase:Thieving"
    {
        let kit = profile.skill_loadouts.get_mut(skill_id).unwrap();
        for piece in [
            "Balaclava",
            "BanditGloves",
            "KeltestaTop",
            "ShadowTailPants",
            "ThugChiefRing",
        ] {
            if item != format!("MelvorBase:{piece}") {
                super::add_tool(c, kit, piece);
            }
        }
        for req in c.effective_thieving_recipe_requirements(&c.thieving_recipes[recipe_id]) {
            if let RequirementKind::ToolbeltItemEquipped { item_id, .. } = req.kind {
                super::add_tool(c, kit, item_id.strip_prefix("MelvorBase:").unwrap());
            }
        }
    }
}

fn check_routes(sample: Option<&[(&str, u64)]>) {
    use super::{SimJobToken, SimRunner};
    use mi2_data::MasteryGuildRank;
    use mi2_sim::planner::{Goal, PlannerRequest, plan_route};

    let c = installed();
    let mut p = stocked(&c);
    for technique in p.agility_techniques.values_mut() {
        technique.xp = mi2_sim::skills::agility_technique_xp_for_level(technique.level);
    }
    for progress in p.skills.values_mut() {
        progress.xp = mi2_sim::skills::standard_xp_for_level(progress.level);
    }
    p.completed_quests = c.quests.keys().cloned().collect();
    p.afk_schedule = mi2_data::profile::AfkSchedule::SingleWindow {
        hours: 1.,
        offline_cap_hours: None,
    };
    let mut failures = Vec::new();
    let mut counts = BTreeMap::<_, (usize, usize)>::new();
    for (task, stat, item, target) in goals(&c) {
        let id = task.id.strip_prefix("MelvorBase:").unwrap();
        let gap = match sample {
            Some(cases) => {
                let Some(&(_, gap)) = cases.iter().find(|(name, _)| *name == id) else {
                    continue;
                };
                gap
            }
            None => 1,
        };

        let skill = task.skill_id.as_deref().unwrap();
        let producer = if skill == "MelvorBase:Prayer" {
            "MelvorBase:Combat"
        } else {
            skill
        };
        assert_eq!(stat, format!("{producer}ItemGained"));
        let count = counts.entry(skill).or_default();
        count.1 += 1;
        let mut single = c.clone();
        let mut isolated = task.clone();
        isolated.linked_task = None;
        isolated.category = "Novice".into();
        single.mastery_guild_tasks = BTreeMap::from([(task.id.clone(), isolated)]);
        single.mastery_guild_ranks = BTreeMap::from([(
            "rank".into(),
            MasteryGuildRank {
                id: "rank".into(),
                skill_id: Some(skill.into()),
                display_name: "Rank".into(),
                point_percent_required: 1.,
            },
        )]);
        let mut profile = p.clone();
        let Some(source) = producer_source(&c, &profile, item, producer) else {
            failures.push(format!("{id} {item} missing {producer} source"));
            continue;
        };
        prepare_goal(&c, &mut profile, item, &source);
        profile.set_item_statistic(stat, item, target - gap as f64);
        profile.set_item_statistic("MelvorBase:BankItemFound", item, target);
        let runner = SimRunner::new(single.into(), profile.clone());
        let req = PlannerRequest {
            profile,
            goal: Goal::Mastery {
                skill_id: skill.into(),
                rank_id: Some("rank".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.,
            excluded_skills: Default::default(),
            deep: false,
        };
        let report = match plan_route(&runner, &req, &SimJobToken::new()) {
            Ok(report) => report,
            Err(err) => {
                failures.push(format!("{id} {item} error {err:?}"));
                continue;
            }
        };
        let Some(route) = report.fastest else {
            failures.push(format!(
                "{id} {item} rejected {:?}",
                report.rejected.first()
            ));
            continue;
        };
        let (actions, sub_actions, units) = route
            .steps
            .iter()
            .map(|s| &s.step)
            .filter(|s| s.skill_id == producer)
            .fold((0, 0, 0), |(a, sub, u), s| {
                (
                    a + s.actions,
                    sub + s.sub_actions,
                    u + s.outputs.get(item).copied().unwrap_or_default(),
                )
            });
        // Sticks can drop on a hit before the first tree falls.
        if !(route.hours > 0.
            && route.hours.is_finite()
            && route.completed > 0
            && (actions > 0 || sub_actions > 0)
            && units >= gap)
        {
            failures.push(format!(
                "{id} {item} hours={} completed={} actions={actions} sub_actions={sub_actions} units={units}",
                route.hours, route.completed
            ));
        } else if sample.is_some()
            && matches!(skill, "MelvorBase:Runecrafting" | "MelvorBase:Fletching")
            && actions != 1
        {
            failures.push(format!("{id} expected one craft, got {actions}"));
        } else {
            count.0 += 1;
        }
    }
    eprintln!("passed/total {counts:?}");
    assert_eq!(
        counts.values().map(|v| v.1).sum::<usize>(),
        sample.map_or(552, |cases| cases.len())
    );
    assert!(
        failures.is_empty(),
        "{} failures\n{}",
        failures.len(),
        failures.join("\n")
    );
}
