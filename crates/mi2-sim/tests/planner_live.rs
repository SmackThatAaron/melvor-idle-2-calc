//! Opt-in, local-only integration check. No save is written or copied into the repo.
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::combat::CombatTarget;
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::runner::{RankingSimOptions, SimJobToken, SimRunner};
use mi2_sim::skills::SkillActionTarget;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Read;
use std::sync::Arc;
use std::time::Duration;

#[path = "planner_live/reopen.rs"]
mod reopen;

// Keep the save and full reports in memory. Only compare fingerprints within
// the same Rust toolchain. Serialization is outside the measured interval.
fn benchmark_row(label: &str, mode: &str, elapsed: Duration, result: &impl serde::Serialize) {
    let mut hash = DefaultHasher::new();
    serde_json::to_value(result).unwrap().hash(&mut hash);
    eprintln!(
        "benchmark {label} {mode} {:.6} {:016x}",
        elapsed.as_secs_f64(),
        hash.finish()
    );
}

#[test]
#[ignore = "uses a local Steam install and the latest local nonbackup save, read only"]
fn local_planner() {
    let install = mi2_pck::steam::detect_melvor_install(None).unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let bundle = mi2_pck::extract_game_bundle(&install, tmp.path()).unwrap();
    let catalog = mi2_data::load_catalog(&bundle).unwrap();
    // In a paired benchmark both binaries must see the very same save.
    // The live game can update the file between invocations.
    let benchmark = std::env::var("MI2_BENCHMARK_STDIN").ok();
    let mut p = if let Some(mode) = &benchmark {
        assert!(matches!(
            mode.as_str(),
            "planner" | "rankings" | "timeline" | "locked" | "reuse"
        ));
        let mut bytes = Vec::new();
        std::io::stdin().lock().read_to_end(&mut bytes).unwrap();
        mi2_save::import_save_bytes(&bytes, &catalog)
            .unwrap()
            .profile
    } else {
        let saves = mi2_save::discover_local_saves();
        let save = saves
            .iter()
            .filter(|s| !s.is_backup)
            .max_by_key(|s| s.modified_epoch_ms)
            .unwrap();
        mi2_save::import_save_file(&save.path, &catalog)
            .unwrap()
            .profile
    };
    p.updated_at_epoch_ms = 0;
    p.id.clear();
    p.name.clear();
    p.source_save_path = None;
    let timeline = benchmark.as_deref() == Some("timeline");
    if timeline {
        p.afk_schedule = mi2_data::profile::AfkSchedule::Repeating(vec![6., 6., 12.]);
    }
    let runner = SimRunner::new(Arc::new(catalog), p.clone());
    if benchmark.as_deref() == Some("reuse") {
        reopen::reuse(&runner, &p);
        return;
    }
    if let Ok(skills) = std::env::var("MI2_REOPEN_SKILLS") {
        reopen::compare(&runner, &p, &skills);
        return;
    }
    let locked = benchmark.as_deref() == Some("locked");
    if timeline || locked || benchmark.as_deref() == Some("rankings") {
        let (objective, options) = if timeline {
            (
                ObjectiveMetric::BestAfkSchedule,
                RankingSimOptions {
                    schedule_aware: true,
                    trials: 8,
                    steady_state_hours: 4.,
                    ..Default::default()
                },
            )
        } else if locked {
            (
                ObjectiveMetric::EffectiveTargetXpPerHr,
                RankingSimOptions {
                    trials: reopen::trials(),
                    preview_locked: true,
                    use_bank_stock: true,
                    schedule_aware: false,
                    optimize_owned_gear: true,
                    include_craft_ups: false,
                    dynamic_leveling: true,
                    steady_state_hours: 24.,
                },
            )
        } else {
            (
                ObjectiveMetric::EffectiveTargetXpPerHr,
                RankingSimOptions::default(),
            )
        };
        let skills: &[&str] = if locked {
            &["Cooking"]
        } else {
            &[
                "Hunting",
                "Herblore",
                "Crafting",
                "Smithing",
                "Runecrafting",
                "Agility",
                "Thieving",
                "Astrology",
            ]
        };
        for &skill in skills {
            let id = format!("MelvorBase:{skill}");
            let start = std::time::Instant::now();
            let rows = runner
                .rank_skill_methods_with_config(
                    &p,
                    Some(&id),
                    objective,
                    options,
                    &SimJobToken::new(),
                    |_| {},
                )
                .unwrap();
            let elapsed = start.elapsed();
            benchmark_row(skill, &rows.len().to_string(), elapsed, &rows);
            if timeline {
                for (i, row) in rows
                    .iter()
                    .filter(|r| r.requirement_status.is_unlocked())
                    .take(2)
                    .enumerate()
                {
                    let mut req = ChainRequest::new(p.clone(), row.target.clone());
                    req.mode = CalcMode::AfkSchedule;
                    req.fund_gp = true;
                    req.use_bank_for_submaterials = true;
                    req.objective = objective;
                    req.stage1_trials = 16;
                    let start = std::time::Instant::now();
                    let report = runner
                        .optimize_afk_schedule(&req, &p.afk_schedule, &SimJobToken::new())
                        .unwrap();
                    benchmark_row(skill, &format!("timeline-{i}"), start.elapsed(), &report);
                    if !report.blocks.is_empty() {
                        assert!(
                            (report.cycle_hours
                                - report.total_active_hours
                                - report.total_idle_waste_hours)
                                .abs()
                                < 1e-6
                        );
                    }
                    for order in report
                        .blocks
                        .iter()
                        .filter_map(|block| block.supplies.as_ref())
                    {
                        if order.meets_target {
                            assert!(order.trials > 0 && order.covered * 100 >= order.trials * 95);
                            assert!(
                                !order.lethal_hit
                                    && order.deaths == 0
                                    && order.calibration_deaths == 0
                            );
                        }
                    }
                }
            }
        }
        return;
    }
    let hunter = "MelvorBase:Hunting";
    let mut goals = vec![
        (
            "hunt",
            Goal::Level {
                skill_id: hunter.into(),
                level: (p.skill_level(hunter) + 1)
                    .min(mi2_data::requirements::MAX_LIVE_SKILL_LEVEL),
                pin: None,
            },
        ),
        (
            "mastery",
            Goal::Mastery {
                skill_id: hunter.into(),
                rank_id: None,
                min_thieving_success_chance: None,
            },
        ),
        (
            "fight",
            Goal::Combat {
                target: CombatTarget::Enemy(
                    runner
                        .catalog()
                        .combat_areas
                        .values()
                        .filter(|a| {
                            mi2_data::requirements::evaluate_requirements(
                                &runner.catalog().effective_combat_area_requirements(a),
                                &p,
                                runner.catalog(),
                            )
                            .is_unlocked()
                        })
                        .flat_map(|a| &a.enemies)
                        .find(|id| runner.catalog().enemies.contains_key(*id))
                        .unwrap()
                        .clone(),
                ),
                duration_hours: Some(0.1),
                loadout_override: None,
                fighting_slayer_task: false,
            },
        ),
    ];
    if let Some(r) = runner
        .catalog()
        .artisan_recipes
        .values()
        .find(|r| r.display_name.to_lowercase().contains("fire staff"))
    {
        goals.push((
            "staff",
            Goal::Level {
                skill_id: r.skill_id.clone(),
                level: 60,
                pin: Some(ChainTarget::SkillAction(SkillActionTarget::Artisan {
                    skill_id: r.skill_id.clone(),
                    recipe_id: r.id.clone(),
                    alternative_reward_mode_id: None,
                })),
            },
        ));
    }
    for deep in [false, true] {
        for (key, goal) in &goals {
            if let Ok(filter) = std::env::var("PLANNER_CASE")
                && !filter.split(',').any(|case| case.trim() == *key)
            {
                continue;
            }
            let req = PlannerRequest {
                goal: goal.clone(),
                profile: p.clone(),
                deep,
                max_upgrades: 2,
                setup_hours: 8.,
                excluded_skills: Default::default(),
            };
            let start = std::time::Instant::now();
            let rep = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
            if benchmark.is_some() {
                benchmark_row(
                    key,
                    if deep { "deep" } else { "quick" },
                    start.elapsed(),
                    &rep,
                );
                assert!(rep.fastest.is_some() || !rep.rejected.is_empty());
                continue;
            }
            eprintln!(
                "{key} deep={deep} {:?} evaluated={} validated={} first={:?} errors={:?}",
                start.elapsed(),
                rep.evaluated,
                rep.validated,
                rep.fastest.as_ref().map(|p| (
                    &p.label,
                    p.hours,
                    p.manual_switches,
                    p.steps.len(),
                    p.buffers.len()
                )),
                rep.rejected.iter().take(4).collect::<Vec<_>>()
            );
            assert!(rep.fastest.is_some() || !rep.rejected.is_empty());
            if let Goal::Combat {
                target: CombatTarget::Enemy(id),
                ..
            } = goal
            {
                let first = rep.combat.first().expect("Current setup was evaluated");
                eprintln!(
                    "Encounter {}. Current setup coverage {}/{}. {}",
                    runner.catalog().enemies[id].display_name,
                    first.validation.covered,
                    first.validation.trials,
                    first.actionable_reasons.join(" ")
                );
                if let Some(route) = rep.fastest.as_ref() {
                    assert!(rep.combat.iter().any(|c| c.feasible
                        && c.validation.deaths == 0
                        && !c.validation.lethal_hit_warning
                        && route.steps.iter().any(|s| s.step.label == c.label)));
                }
            }
            if let Some(route) = rep.fastest {
                if let Some(simple) = &rep.fewer_switches {
                    assert!(simple.hours <= route.hours * 1.05);
                    assert!(simple.manual_switches < route.manual_switches);
                    assert!(
                        simple
                            .buffers
                            .iter()
                            .all(|b| b.covered * 100 >= 95 * b.trials)
                    );
                    if *key == "staff" {
                        for craft in &simple.crafts {
                            if runner
                                .catalog()
                                .artisan_recipes
                                .get(&craft.recipe_id)
                                .is_some_and(|r| {
                                    r.display_name.to_lowercase().contains("fire staff")
                                })
                            {
                                eprintln!(
                                    "Fewer switches, Fire Staff expected crafts {:.1} ({}–{}), expected products {:?}",
                                    craft.mean_actions,
                                    craft.min_actions,
                                    craft.max_actions,
                                    craft.mean_products
                                );
                            }
                        }
                    }
                }
                if *key == "staff" {
                    for craft in &route.crafts {
                        if runner
                            .catalog()
                            .artisan_recipes
                            .get(&craft.recipe_id)
                            .is_some_and(|r| r.display_name.to_lowercase().contains("fire staff"))
                        {
                            eprintln!(
                                "Fire Staff expected crafts {:.1} ({}–{}), expected products {:?}",
                                craft.mean_actions,
                                craft.min_actions,
                                craft.max_actions,
                                craft.mean_products
                            );
                        }
                    }
                }
                eprintln!(
                    "bulk={:?}, fewer={:?}, coverage={:?}",
                    route.bulk_prep,
                    rep.fewer_switches.map(|r| (r.hours, r.manual_switches)),
                    route
                        .buffers
                        .iter()
                        .map(|b| (b.covered, b.trials))
                        .collect::<Vec<_>>()
                );
                assert!(route.hours.is_finite());
                assert!(
                    route
                        .buffers
                        .iter()
                        .all(|b| b.covered * 100 >= 95 * b.trials)
                );
            }
        }
    }
}
