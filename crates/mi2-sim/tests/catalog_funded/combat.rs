use super::*;
use mi2_data::MasteryGuildRank;
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};

const COMPLETED: &str = "MelvorBase:SlayerMasterTasksCompleted";

#[test]
#[ignore = "requires installed game"]
fn guild_combat_replays_earned_events() {
    let catalog = mastery::installed();
    let mut profile = stocked(&catalog);
    let carried = profile
        .slayer_master_statistics
        .entry(COMPLETED.into())
        .or_default();
    carried.insert("MelvorBase:Fells".into(), 5.);
    carried.insert("MelvorBase:Kuren".into(), 19.);
    let mut missing = vec![];
    for (id, activity) in [
        ("AttackTask117", Some("MelvorBase:VenomPit")),
        ("AttackTask120", Some("MelvorBase:VenomPit")),
        ("HitpointsTask78", None),
        ("SlayerTask10", Some("MelvorBase:Kuren")),
        ("SlayerTask45", None),
    ] {
        let mut c = catalog.clone();
        let mut task = c.mastery_guild_tasks[&format!("MelvorBase:{id}")].clone();
        let skill = task.skill_id.clone().unwrap();
        task.linked_task = None;
        task.category = "Novice".into();
        c.mastery_guild_tasks = BTreeMap::from([(task.id.clone(), task)]);
        c.mastery_guild_ranks = BTreeMap::from([(
            "rank".into(),
            MasteryGuildRank {
                id: "rank".into(),
                skill_id: Some(skill.clone()),
                display_name: "Rank".into(),
                point_percent_required: 1.,
            },
        )]);
        let min_kills = activity
            .and_then(|a| c.dungeons.get(a))
            .map_or(1, |d| d.waves.iter().map(|w| u64::from(w.count)).sum());
        let runner = SimRunner::new(c.into(), profile.clone());
        let req = PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Mastery {
                skill_id: skill,
                rank_id: Some("rank".into()),
                min_thieving_success_chance: None,
            },
            max_upgrades: 0,
            setup_hours: 0.,
            excluded_skills: Default::default(),
            deep: false,
        };
        let report = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
        let Some(route) = report.fastest else {
            eprintln!("{id} {:?}", report.rejected);
            missing.push(id);
            continue;
        };
        let fight = route
            .steps
            .iter()
            .map(|p| &p.step)
            .find(|s| s.skill_id == "MelvorBase:Combat")
            .unwrap();
        eprintln!(
            "{id} {} {} kills in {:.2}s",
            fight.activity_id,
            fight.actions,
            fight.active_hours * 3600.
        );
        assert!(fight.active_hours > 0. && route.completed > 0);
        if let Some(activity) = activity {
            assert_eq!(fight.activity_id, activity);
        }
        if id.starts_with("Attack") {
            assert_eq!(
                fight.actions, min_kills,
                "A named boss requires the last wave"
            );
        } else {
            assert!(fight.actions >= min_kills);
        }
        assert!(
            route
                .buffers
                .iter()
                .any(|b| b.covered * 100 >= 95 * b.trials && b.trials >= 20)
        );
    }
    assert!(missing.is_empty(), "{missing:?}");
}

#[test]
#[ignore = "requires installed game"]
fn guild_effect_kits() {
    use mi2_sim::mastery::{MasteryRushRequest, MasteryTaskStatus, plan_mastery_rush};
    let mut c = mastery::installed();
    let profile = stocked(&c);
    let ids = ["MelvorBase:HitpointsTask63", "MelvorBase:HitpointsTask78"];
    c.mastery_guild_tasks.retain(|id, t| {
        t.linked_task = None;
        ids.contains(&id.as_str())
    });
    c.combat_areas.retain(|id, a| {
        a.enemies.retain(|e| e == "MelvorBase:SavageDireWolf");
        id == "MelvorBase:ToweringDivide"
    });
    c.dungeons.clear();
    let run = |profile| {
        let req = MasteryRushRequest {
            profile,
            skill_id: "MelvorBase:Hitpoints".into(),
            target_rank_id: None,
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        };
        let report = plan_mastery_rush(&c, &req, None, &SimJobToken::new()).unwrap();
        ids.map(|id| {
            let row = report.all_tasks.iter().find(|r| r.task_id == id).unwrap();
            eprintln!(
                "{id} {:?} {:?} {}",
                row.status, row.best_activity_name, row.progress_per_hour
            );
            row.status == MasteryTaskStatus::Ready && row.progress_per_hour > 0.
        })
    };
    let mut pinned = profile.clone();
    equip(
        &c,
        pinned.skill_loadouts.get_mut("MelvorBase:Combat").unwrap(),
        &["BloodSappingDagger", "VampireCloak"],
    );
    let enemy = "MelvorBase:SavageDireWolf";
    pinned
        .slayer_preferences
        .enemy_loadouts
        .insert(enemy.into(), pinned.loadout_for_skill("MelvorBase:Combat"));
    assert_eq!(run(pinned), [true; 2]);
    assert_eq!(run(profile.clone()), [true; 2]);

    let mut restricted = profile;
    restricted.slayer_preferences.enemy_loadouts.insert(
        enemy.into(),
        restricted.loadout_for_skill("MelvorBase:Combat"),
    );
    assert_eq!(run(restricted.clone()), [false; 2]);
    restricted.slayer_preferences.enemy_loadouts.clear();
    for item in c
        .items
        .values()
        .filter(|i| i.capabilities.equipment.is_some())
    {
        restricted.owned_pool.set_bank_quantity(&item.id, 0);
    }
    assert_eq!(run(restricted.clone()), [false; 2]);
    for piece in ["MelvorBase:BloodSappingDagger", "MelvorBase:VampireCloak"] {
        restricted.owned_pool.set_bank_quantity(piece, 1);
    }
    assert_eq!(run(restricted), [true; 2]);
}
