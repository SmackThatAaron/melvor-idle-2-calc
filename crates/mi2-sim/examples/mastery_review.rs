//! Read-only diagnostics for docs/audit/2026-12-26-mastery-review.md.
//! Run with cargo run --offline --release -p mi2-sim --example mastery_review.
//! Append `-- --deep` to use the planner's longer validation pass.
//! All characters are synthetic. Report observations without pinning known bugs as expectations.
#[path = "../tests/support/real_catalog.rs"]
mod game;

use mi2_data::{
    GameCatalog,
    profile::{PlayerProfile, SkillLoadout},
    requirements::evaluate_requirements,
};
use mi2_sim::{
    combat::{
        CombatSimConfig, CombatStopCondition, CombatTarget, simulate_combat_trial_with_config,
    },
    mastery::{MasteryRushReport, MasteryRushRequest, MasteryTaskStatus, plan_mastery_rush},
    planner::{Goal, PlannerReport, PlannerRequest, plan_route},
    runner::{SimJobToken, SimRunner},
    skills::{
        SkillActionTarget, SkillSimConfig, StopCondition, simulate_skill_trial,
        standard_xp_for_level,
    },
};
use rand_core::SeedableRng;
use rand_xoshiro::Xoshiro256PlusPlus;

fn id(name: &str) -> String {
    format!("MelvorBase:{name}")
}

fn level(p: &mut PlayerProfile, skill: &str, n: u32) {
    p.set_skill_progress(id(skill), n, standard_xp_for_level(n));
}

fn scan(c: &GameCatalog) -> usize {
    let p = PlayerProfile::default();
    let mut locked_ready = 0;
    let mut total = 0;
    let stats = &c.tier1_stats;
    println!(
        "Filtered / raw counts for bonfires {}/{}, shop {}/{}, imbuements {}/{}",
        stats.live_bonfires,
        stats.raw_bonfires,
        stats.live_shop_purchases,
        stats.raw_shop_purchases,
        stats.live_imbuements,
        stats.raw_imbuements
    );
    println!("skill\topen\ttasks\tpoints\tready");
    // Target Initiate to score the whole table without projecting any later unlocks.
    for rank in c
        .mastery_guild_ranks
        .values()
        .filter(|r| r.point_percent_required == 0.)
    {
        let Some(sid) = &rank.skill_id else { continue };
        let skill = &c.skills[sid];
        let open = evaluate_requirements(&skill.requirements, &p, c).is_unlocked();
        let r = plan_mastery_rush(
            c,
            &MasteryRushRequest {
                profile: p.clone(),
                skill_id: sid.clone(),
                target_rank_id: Some(rank.id.clone()),
                use_bank_stock: true,
                include_locked: true,
                min_thieving_success_chance: None,
            },
            None,
            &SimJobToken::new(),
        )
        .unwrap();
        let ready = r
            .all_tasks
            .iter()
            .filter(|r| r.status == MasteryTaskStatus::Ready)
            .count();
        if !open {
            locked_ready += ready;
        }
        total += r.total_points;
        println!(
            "{sid}\t{open}\t{}\t{}\t{ready}",
            r.total_task_count, r.total_points
        );
    }
    println!(
        "{} tasks, {total} points, {locked_ready} ready rows in gated skills",
        c.mastery_guild_tasks.len()
    );
    locked_ready
}

fn compare_routes(
    c: &GameCatalog,
    p: &PlayerProfile,
    skill: &str,
    rank_id: String,
) -> (MasteryRushReport, PlannerReport) {
    let skill_id = id(skill);
    let preview = plan_mastery_rush(
        c,
        &MasteryRushRequest {
            profile: p.clone(),
            skill_id: skill_id.clone(),
            target_rank_id: Some(rank_id.clone()),
            use_bank_stock: true,
            include_locked: true,
            min_thieving_success_chance: None,
        },
        None,
        &SimJobToken::new(),
    )
    .unwrap();
    let runner = SimRunner::new(std::sync::Arc::new(c.clone()), p.clone());
    let request = PlannerRequest {
        profile: p.clone(),
        goal: Goal::Mastery {
            skill_id,
            rank_id: Some(rank_id),
            min_thieving_success_chance: None,
        },
        max_upgrades: 0,
        setup_hours: 0.,
        excluded_skills: Default::default(),
        deep: std::env::args().skip(1).any(|arg| arg == "--deep"),
    };
    let report = plan_route(&runner, &request, &SimJobToken::new()).unwrap();
    println!(
        "{skill} preview reachable {}, {:.2}s, funded routes {}",
        preview.can_reach_target,
        preview.total_rush_hours * 3600.,
        report.validated
    );
    if let Some(route) = &report.fastest {
        println!(
            "  fastest {:.2}s ({}/{} trials) {:?}",
            route.hours * 3600.,
            route.completed,
            route.trials,
            route
                .steps
                .iter()
                .map(|s| &s.step.label)
                .collect::<Vec<_>>()
        );
    } else {
        println!("  first rejection {:?}", report.rejected.first());
    }
    (preview, report)
}

fn trial(
    c: &GameCatalog,
    p: &PlayerProfile,
    target: SkillActionTarget,
    stop: StopCondition,
    tasks: &[&str],
) {
    let out = simulate_skill_trial(
        c,
        p,
        &SkillLoadout::default(),
        &target,
        &SkillSimConfig {
            stop_condition: stop,
            enforce_ingredient_stock: true,
            max_duration_hours: 2.,
            ..Default::default()
        },
        &mut Xoshiro256PlusPlus::seed_from_u64(42),
    );
    println!(
        "{target:?} {:?} {:.2}s, {} actions, {} steps, {} skipped",
        out.stop_reason,
        out.elapsed_hours * 3600.,
        out.actions_completed,
        out.sub_actions_performed,
        out.artisan_steps_skipped
    );
    for task in tasks {
        println!(
            "  {task} +{}",
            out.mastery_increments.get(&id(task)).copied().unwrap_or(0)
        );
    }
    println!(
        "  output {:?}, side {:?}, currency {:?}, spent {:?}",
        out.items_produced, out.byproducts_produced, out.currency_gained, out.ingredients_consumed
    );
}

fn fishing(c: &GameCatalog) {
    let mut isolated = c.clone();
    isolated
        .mastery_guild_tasks
        .retain(|key, _| *key == id("FishingTask7"));
    for n in [1, 2] {
        let mut p = PlayerProfile::default();
        level(&mut p, "Woodcutting", n);
        println!("Woodcutting {n}, full Fishing guild");
        compare_routes(c, &p, "Fishing", id("ApprenticeAngler"));
        println!("Woodcutting {n}, only FishingTask7 retained");
        compare_routes(&isolated, &p, "Fishing", id("ApprenticeAngler"));
    }
    let mut p = PlayerProfile::default();
    level(&mut p, "Woodcutting", 2);
    for priority in [false, true] {
        // Isolate the selection gate, leaving all other profile inputs fixed.
        if priority {
            p.unlock_mastery_guild_rank(id("Fishing"), id("SkilledAngler"));
        }
        trial(
            c,
            &p,
            SkillActionTarget::Fishing {
                recipe_id: id("ShallowPools"),
                priority_product_id: priority.then(|| id("RawShrimp")),
            },
            StopCondition::MasteryTasks([(id("FishingTask7"), 200)].into()),
            &["FishingTask7"],
        );
    }
}

fn artisan(c: &GameCatalog) {
    let mut p = PlayerProfile::default();
    for name in ["RabbitFur", "Leather", "String", "Stone"] {
        p.owned_pool.set_bank_quantity(id(name), 1000);
    }
    level(&mut p, "Hunting", 15);
    p.hunting_animal_statistics
        .entry(id("HuntingAnimalTrapped"))
        .or_default()
        .insert(id("BushlandRabbit"), 1.);
    let hat = SkillActionTarget::Artisan {
        skill_id: id("Beastcrafting"),
        recipe_id: id("FurCamoHat"),
        alternative_reward_mode_id: None,
    };
    // MasteryTasks takes a delta. Model one remaining step on a fresh three-step craft.
    trial(
        c,
        &p,
        hat.clone(),
        StopCondition::MasteryTasks([(id("BeastcraftingTask25"), 1)].into()),
        &["BeastcraftingTask25"],
    );
    level(&mut p, "Beastcrafting", 5);
    for owned in [0, 1] {
        p.set_shop_purchase(id("BeastcraftingStationI"), owned);
        println!("Beastcrafting Station I owned {owned}");
        trial(
            c,
            &p,
            hat.clone(),
            StopCondition::Actions(50),
            &["BeastcraftingTask25"],
        );
    }
    level(&mut p, "Mining", 2);
    p.unlock_astrology_major_node(id("Iridan"), id("IridanMajor1"));
    for anvil in [false, true] {
        trial(
            c,
            &p,
            SkillActionTarget::Artisan {
                skill_id: id("Smithing"),
                recipe_id: id("StoneSword"),
                alternative_reward_mode_id: anvil.then(|| id("SacrificialAnvil")),
            },
            StopCondition::Actions(1),
            &["SmithingTask88"],
        );
    }
}

fn combat(c: &GameCatalog) {
    let mut p = PlayerProfile::default();
    for sid in ["Strength", "Attack", "Defence", "Hitpoints"] {
        level(&mut p, sid, 70);
    }
    p.set_item_statistic(id("SmithingItemGained"), id("StoneSword"), 1.);
    p.set_item_statistic(id("CookingItemGained"), id("Shrimp"), 10.);
    p.owned_pool.set_bank_quantity(id("StoneMallet"), 1);
    let mut kit = SkillLoadout::default();
    kit.equipment.insert(id("Weapon"), id("StoneMallet"));
    kit.attack_stance = Some(id("Crush"));
    for skill in [Some("Strength"), Some("Hitpoints"), None] {
        let r = simulate_combat_trial_with_config(
            c,
            &p,
            &kit,
            &CombatTarget::EnemyInArea {
                area_id: id("GolbinForest"),
                enemy_id: id("Golbin"),
            },
            CombatStopCondition::Kills(10),
            None,
            &CombatSimConfig {
                mastery_skill_id: skill.map(id),
                observe_all_combat_guilds: skill.is_some(),
                ..Default::default()
            },
            &mut Xoshiro256PlusPlus::seed_from_u64(42),
        );
        println!(
            "Tracking {skill:?}, {} kills in {} ticks, StrengthTask9 {:?}, HitpointsTask9 {:?}",
            r.kills,
            r.elapsed_ticks,
            r.mastery_increments.get(&id("StrengthTask9")),
            r.mastery_increments.get(&id("HitpointsTask9"))
        );
    }
}

fn overlap(mut c: GameCatalog, cuts: u32) -> (MasteryRushReport, PlannerReport) {
    let mut p = PlayerProfile::default();
    level(&mut p, "Woodcutting", 10);
    // Demand both remaining milestones. Keep actual rates, rewards and access rules.
    let progress = p
        .mastery_guild_task_progress
        .entry(id("Woodcutting"))
        .or_default();
    progress.entry(id("WoodcuttingTask1")).or_default().progress = 200. - f64::from(cuts);
    progress
        .entry(id("WoodcuttingTask112"))
        .or_default()
        .progress = 124970.;
    c.mastery_guild_tasks
        .retain(|key, _| progress.contains_key(key));
    c.mastery_guild_ranks
        .retain(|_, r| r.skill_id == Some(id("Woodcutting")) && r.point_percent_required == 1.);
    let rank = c
        .mastery_guild_ranks
        .keys()
        .next()
        .expect("final Woodcutting rank")
        .clone();
    println!("Isolated overlap, {cuts} trees and 30 GP of item value left");
    let result = compare_routes(&c, &p, "Woodcutting", rank);
    trial(
        &c,
        &p,
        SkillActionTarget::Woodcutting {
            recipe_id: id("NormalTree"),
        },
        StopCondition::Actions(cuts.into()),
        &["WoodcuttingTask1", "WoodcuttingTask112"],
    );
    result
}

fn main() {
    let catalog = game::real_catalog().expect("Melvor Idle 2 installation required for the review");
    scan(catalog);
    fishing(catalog);
    artisan(catalog);
    combat(catalog);
    overlap(catalog.clone(), 10);
    overlap(catalog.clone(), 5);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gated_skills_never_show_ready_tasks() {
        let Some(c) = game::real_catalog() else {
            return;
        };
        assert_eq!(scan(c), 0);
    }

    #[test]
    fn required_cuts_cover_all_or_part_of_the_item_value_stop() {
        let Some(c) = game::real_catalog() else {
            return;
        };
        let (preview, funded) = overlap(c.clone(), 10);
        assert!((preview.total_rush_hours * 3600. - 30.).abs() < 1e-8);
        let route = funded.fastest.unwrap();
        assert_eq!(route.steps.len(), 1);
        assert!((route.hours * 3600. - 30.).abs() < 1e-8);
        let (_, partial) = overlap(c.clone(), 5);
        let route = partial.fastest.unwrap();
        assert!(route.steps[0].step.label.contains("Normal Tree"));
        assert!(route.hours * 3600. <= 30. + 1e-8);
    }

    #[test]
    fn finite_overgrowth_is_spent_once_in_both_preview_and_replay() {
        let Some(c) = game::real_catalog() else {
            return;
        };
        let mut c = c.clone();
        c.mastery_guild_tasks
            .retain(|key, _| *key == id("WoodcuttingTask1"));
        let task = c.mastery_guild_tasks.values_mut().next().unwrap();
        task.goal = None;
        task.condition_goal = Some(serde_json::json!({
            "Type": "MelvorBase:ItemStatistic",
            "Data": {"Statistic":"MelvorBase:WoodcuttingItemGained","Item":"MelvorBase:Flax","Value": 6}
        }));
        c.mastery_guild_ranks
            .retain(|_, r| r.skill_id == Some(id("Woodcutting")) && r.point_percent_required == 1.);
        let rank = c.mastery_guild_ranks.keys().next().unwrap().clone();
        let mut p = PlayerProfile::default();
        level(&mut p, "Woodcutting", 20);
        for (charges, seconds) in [(0, 12.), (1, 10.), (3, 6.)] {
            if charges > 0 {
                p.woodcutting_overgrowth
                    .entry(id("FlaxBush"))
                    .or_default()
                    .insert(id("BushOvergrowth"), charges);
            }
            let (preview, funded) = compare_routes(&c, &p, "Woodcutting", rank.clone());
            assert!((preview.total_rush_hours * 3600. - seconds).abs() < 1e-8);
            assert!((funded.fastest.unwrap().hours * 3600. - seconds).abs() < 1e-8);
        }
    }

    #[test]
    fn apprentice_angler_trains_access_and_survives_different_drops() {
        let Some(c) = game::real_catalog() else {
            return;
        };
        for n in [1, 2] {
            let mut p = PlayerProfile::default();
            level(&mut p, "Woodcutting", n);
            let (preview, funded) = compare_routes(c, &p, "Fishing", id("ApprenticeAngler"));
            assert_eq!(preview.can_reach_target, n == 2);
            let route = funded.fastest.unwrap();
            assert_eq!(route.completed, route.trials);
            assert!(route.trials > 1);
            assert_eq!(route.steps[0].step.label.contains("Woodcutting"), n == 1);
        }
    }
}
