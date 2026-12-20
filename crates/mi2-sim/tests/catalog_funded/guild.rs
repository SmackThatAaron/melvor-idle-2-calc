//! Classify every registered task on one synthetic account. A blocked method
//! is different from a missing model. The route tests exercise funded replay.
use super::*;
use mi2_data::requirements::RequirementKind;
use mi2_sim::mastery::{MasteryRushRequest, MasteryTaskStatus, plan_mastery_rush};

fn setup(c: &GameCatalog) -> PlayerProfile {
    let mut p = stocked(c);
    p.completed_quests = c.quests.keys().cloned().collect();
    p.agility_techniques.clear();
    p.astrology_constellations.clear();
    for s in p.skills.values_mut() {
        s.xp = mi2_sim::skills::standard_xp_for_level(s.level);
    }
    for recipe in c.herblore_recipes.values() {
        for requirement in c.effective_herblore_recipe_requirements(recipe) {
            if let RequirementKind::ItemStatistic {
                statistic_id,
                item_id,
                value,
            } = requirement.kind
            {
                let previous = p.item_statistic(&statistic_id, &item_id);
                p.set_item_statistic(statistic_id, item_id, previous.max(value));
            }
        }
    }
    let mut lands = c.ranching_lands.keys();
    for a in c.ranching_animals.values() {
        for r in c.effective_ranching_animal_requirements(a) {
            // This fixture exercises the unlocked method. The normal report
            // still requires the observed catches or completed Slayer tasks.
            let (history, statistic, subject, required) = match r.kind {
                RequirementKind::HuntingAnimalSpecies {
                    statistic_id,
                    species_id,
                    value,
                } => (
                    &mut p.hunting_species_statistics,
                    statistic_id,
                    species_id,
                    value,
                ),
                RequirementKind::EnemyStatistic {
                    statistic_id,
                    enemy_id,
                    value,
                } => (&mut p.enemy_statistics, statistic_id, enemy_id, value),
                _ => continue,
            };
            let entry = history
                .entry(statistic)
                .or_default()
                .entry(subject)
                .or_default();
            *entry = entry.max(required);
        }
        if !c
            .mastery_guild_triggers
            .values()
            .any(|g| g["Data"]["Animal"] == a.id)
        {
            continue;
        }
        if let Some(pen) = c
            .ranching_enclosures
            .values()
            .filter(|e| e.animals.contains(&a.id))
            .max_by_key(|e| e.animal_limit)
            && let Some(land) = lands.next()
        {
            p.ranching.enclosures.insert(
                land.clone(),
                RanchingEnclosureAssignment {
                    enclosure_id: pen.id.clone(),
                    ..Default::default()
                },
            );
        }
    }
    p
}

#[test]
#[ignore = "requires installed game"]
fn guild_rate_census() {
    let c = super::mastery::installed();
    let profile = setup(&c);
    let mut statuses = BTreeMap::<_, [usize; 4]>::new();
    let mut unseen = Vec::new();
    let skills: BTreeSet<_> = c
        .mastery_guild_tasks
        .values()
        .filter_map(|t| t.skill_id.as_deref())
        .collect();
    let mut seen = 0;
    let mut pet_tasks = 0;
    for skill in skills {
        let mut p = profile.clone();
        for r in c
            .mastery_guild_ranks
            .values()
            .filter(|r| r.skill_id.as_deref() == Some(skill))
        {
            p.unlock_mastery_guild_rank(skill, r.id.clone());
        }
        let req = MasteryRushRequest {
            profile: p,
            skill_id: skill.into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        };
        let report = plan_mastery_rush(&c, &req, None, &SimJobToken::new()).unwrap();
        let by_id: BTreeMap<_, _> = report
            .all_tasks
            .iter()
            .map(|r| (r.task_id.as_str(), r))
            .collect();
        assert_eq!(
            report.total_task_count,
            report.completed_task_count + by_id.len(),
            "{skill}"
        );
        for task in c
            .mastery_guild_tasks
            .values()
            .filter(|t| t.skill_id.as_deref() == Some(skill))
        {
            let goal = task
                .goal
                .as_ref()
                .or(task.condition_goal.as_ref())
                .or(c.mastery_guild_triggers.get(&task.id))
                .unwrap();
            let kind = goal["Type"]
                .as_str()
                .unwrap()
                .split(':')
                .next_back()
                .unwrap();
            seen += 1;
            if goal["Type"] == "MelvorBase:PetUnlocked" {
                pet_tasks += 1;
                let pet = goal["Data"]["Pet"].as_str().unwrap();
                let trigger = &c.pet_xp_triggers[pet];
                let row = by_id[task.id.as_str()];
                assert_eq!(trigger.skill_id, skill);
                assert_eq!(trigger.scale_factor, 13_034_431.0);
                assert_eq!(row.status, MasteryTaskStatus::ManualOrRng);
                assert_eq!(row.estimated_hours, -1.0);
                assert_eq!(row.incremental_hours, -1.0);
                assert_eq!(row.points_per_hour, 0.0);
                assert_eq!(row.progress_per_hour, 0.0);
                assert!(!row.in_recommended_plan);
                assert!(row.best_activity_target.is_none());
                assert!(row.detail.contains(&c.skills[skill].display_name));
                assert!(row.detail.contains("gained XP ÷ 13034431"));
                assert!(row.detail.contains("9.03 million XP for a 50% chance"));
            }
            let n = statuses.entry(kind).or_default();
            let Some(row) = by_id.get(task.id.as_str()) else {
                n[0] += 1;
                continue;
            };
            let idx = match row.status {
                MasteryTaskStatus::Ready => 1,
                MasteryTaskStatus::Locked => 2,
                MasteryTaskStatus::ManualOrRng => 3,
            };
            n[idx] += 1;
            for v in [
                row.estimated_hours,
                row.remaining_progress,
                row.target_progress,
                row.upstream_time_share,
                row.points_per_hour,
                row.progress_per_hour,
            ] {
                assert!(v.is_finite(), "{} {v}", task.id);
            }
            if idx == 1 {
                assert!(
                    row.estimated_hours >= 0. && row.remaining_progress > 0.,
                    "{}",
                    task.id
                );
                assert!(
                    row.estimated_hours > 0.
                        || task.has_trigger_goal
                        || kind.contains("Node")
                        || kind == "ValueStatistic",
                    "{} unexpected free task",
                    task.id
                );
            } else {
                eprintln!("gap {kind} {} {:?} {}", task.id, row.status, row.detail);
                if idx == 3
                    && matches!(
                        kind,
                        "EquipmentItemEquipped"
                            | "ToolbeltItemEquipped"
                            | "AgilityNumTechniquesLevel"
                            | "ValueStatistic"
                            | "AstrologyMajorNodeUnlockCount"
                            | "AstrologyMinorNodeUnlockCount"
                    )
                {
                    unseen.push(task.id.clone());
                }
            }
        }
    }
    for (kind, [done, ready, locked, manual]) in statuses {
        eprintln!("status {kind} {done} {ready} {locked} {manual}");
    }
    assert_eq!(seen, c.mastery_guild_tasks.len());
    assert_eq!(pet_tasks, 25);
    assert!(unseen.is_empty(), "{unseen:?}");
}
