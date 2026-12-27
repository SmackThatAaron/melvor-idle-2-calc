//! End-to-end recommendation checks using an installed catalog and synthetic profiles only.
use mi2_data::profile::{AfkSchedule, PlayerProfile};
use mi2_sim::planner::{Goal, PlannerRequest, plan_route};
use mi2_sim::runner::{SimJobToken, SimRunner};
use mi2_sim::skills::standard_xp_for_level;
use std::sync::Arc;

#[path = "support/real_catalog.rs"]
mod real_catalog;
#[path = "support/skill_access.rs"]
mod skill_access;

#[test]
#[ignore = "requires an installed game catalog, never opens a player save"]
fn next_step_catalog() {
    let catalog = Arc::new(
        real_catalog::real_catalog()
            .expect("installed game or MI2_BASE_JSON")
            .clone(),
    );
    let runner = SimRunner::new(catalog.clone(), PlayerProfile::default());
    let filter = std::env::var("NEXT_CASE").unwrap_or_default();
    for (case, level) in [
        ("pair", 99),
        ("ore", 99),
        ("stock", 99),
        ("starter", 1),
        ("middle", 50),
        ("late", 90),
        ("away", 50),
        ("combat", 99),
        ("passive", 99),
        ("farming", 99),
    ] {
        if !filter.is_empty() && !filter.contains(case) {
            continue;
        }
        let mut profile = PlayerProfile::default();
        for id in catalog.skills.keys() {
            profile.set_skill_progress(id, level, standard_xp_for_level(level));
        }
        if case == "away" {
            profile.afk_schedule = AfkSchedule::Repeating(vec![2., 8.]);
        }
        if level == 99 {
            skill_access::earn_skill_access(&mut profile);
            let skills: &[&str] = match case {
                "combat" => &["Attack", "Hitpoints"],
                "passive" => &["Farming", "Ranching"],
                "farming" => &["Farming"],
                _ => &["Mining", "Smithing"],
            };
            for name in skills {
                profile.set_skill_progress(
                    format!("MelvorBase:{name}"),
                    98,
                    standard_xp_for_level(99) - 10_000.,
                );
            }
            if case == "farming" {
                profile.farming.unlocked_plots = catalog.farming_plots.keys().cloned().collect();
                profile.unlocked_farming_plots = profile.farming.unlocked_plots.clone();
                for recipe in catalog.farming_recipes.values() {
                    for seed in &recipe.ingredients.items {
                        profile.owned_pool.set_bank_quantity(&seed.item_id, 100);
                    }
                }
            }
            if matches!(case, "stock" | "ore") {
                profile
                    .owned_pool
                    .set_bank_quantity("MelvorBase:DragoniteOre", 44);
            }
            if case == "stock" {
                profile.owned_pool.set_bank_quantity("MelvorBase:Coal", 528);
            }
        }
        for (deep, max_upgrades) in [(false, 0), (true, 0), (true, 6)] {
            let req = PlannerRequest {
                profile: profile.clone(),
                goal: Goal::Next {},
                max_upgrades,
                setup_hours: if max_upgrades == 0 { 0. } else { 24. },
                excluded_skills: Default::default(),
                deep,
            };
            let start = std::time::Instant::now();
            eprintln!("starting {case} deep={deep} max_upgrades={max_upgrades}");
            let report = plan_route(&runner, &req, &SimJobToken::new()).unwrap();
            let advice = report.next.unwrap();
            eprintln!(
                "{case} deep={deep} {:.2?}, {}/{} replays passed, gains {:?}, errors {:?}",
                start.elapsed(),
                report.validated,
                report.evaluated,
                advice.useful_xp,
                report.rejected.iter().take(3).collect::<Vec<_>>()
            );
            let Some(route) = report.fastest else {
                assert!(!report.rejected.is_empty() && matches!(case, "combat" | "passive"));
                continue;
            };
            eprintln!(
                "{} {:.3}h {:?}",
                route.label,
                route.hours,
                route
                    .steps
                    .iter()
                    .map(|s| (&s.step.label, s.step.actions, s.step.active_hours))
                    .collect::<Vec<_>>()
            );
            assert!(!advice.useful_xp.is_empty() && !route.steps.is_empty());
            if case == "pair" && deep {
                assert!(advice.useful_xp.contains_key("MelvorBase:Mining"));
                assert!(advice.useful_xp.contains_key("MelvorBase:Smithing"));
            }
            assert!(
                route
                    .steps
                    .iter()
                    .all(|s| !s.step.label.starts_with("Combat Drop:"))
            );
            assert!(route.hours.is_finite() && route.hours > 0.);
            assert!(route.completed * 100 >= route.trials * 95);
            assert!(
                route
                    .buffers
                    .iter()
                    .all(|b| b.covered * 100 >= b.trials * 95)
            );
            assert!(report.combat.iter().all(|c| c.feasible
                && c.validation.deaths == 0
                && !c.validation.lethal_hit_warning));
        }
    }
}
