use super::*;
use crate::planner::{Context, Path, ledger::Plans};
use mi2_data::profile::PlayerProfile;
use std::collections::BTreeSet;

fn fresh() -> PlayerProfile {
    let mut p = PlayerProfile::default();
    p.set_skill_progress("MelvorBase:Hitpoints", 10, 1_154.);
    p
}

fn request(profile: PlayerProfile, sid: &str, level: u32) -> PlannerRequest {
    PlannerRequest {
        profile,
        goal: Goal::Guide {
            targets: BTreeMap::from([(sid.into(), level)]),
            mastery_targets: BTreeMap::new(),
            max_all_masteries: false,
            use_bank_stock: true,
            allow_sell_surplus: true,
        },
        max_upgrades: 0,
        setup_hours: 0.,
        deep: false,
        excluded_skills: BTreeSet::new(),
    }
}

// Replay the entire funded route. A snapshot-only Rush cannot open the
// starting gates, and a successful pilot alone misses early-drop failures.
#[test]
#[ignore = "full mastery campaigns, run with the optimized profile and game catalog"]
fn fresh_mastery_replays_pay_for_prerequisites_and_finish() {
    let catalog = game::real_catalog().expect("provide MI2_BASE_JSON or install the game");
    let runner = SimRunner::new(catalog.clone().into(), fresh());
    for (skill, rank) in [
        ("Thieving", "Thief"),
        ("Runecrafting", "Runecrafter"),
        ("Astrology", "Astrologer"),
        ("Hunting", "Hunter"),
        ("Farming", "Farmer"),
    ] {
        let mut req = request(fresh(), skill, 1);
        req.goal = Goal::Mastery {
            skill_id: format!("MelvorBase:{skill}"),
            rank_id: Some(format!("MelvorBase:Apprentice{rank}")),
            min_thieving_success_chance: None,
        };
        let result = crate::planner::plan_route(&runner, &req, &SimJobToken::new()).unwrap();
        let route = result
            .fastest
            .unwrap_or_else(|| panic!("{skill}: {:?}", result.rejected));
        assert!(route.hours.is_finite() && route.hours > 0., "{skill}");
        assert!(route.trials >= 5, "{skill}");
        assert_eq!(route.completed, route.trials, "{skill}");
    }
}

#[test]
#[ignore = "full paid Crafting guide, run with the optimized profile and game catalog"]
fn fresh_crafter_reprices_a_recipe_and_pays_for_both_forms_of_progress() {
    let catalog = game::real_catalog().expect("provide MI2_BASE_JSON or install the game");
    let skill = "MelvorBase:Crafting";
    let rank = "MelvorBase:ApprenticeCrafter";
    let mut req = request(fresh(), skill, 1);
    req.max_upgrades = 4;
    req.setup_hours = 10.;
    // Retain the already-met Crafting target, as guide_bench does for
    // rank-only guides. Empty targets would select the all-skills preset.
    if let Goal::Guide {
        mastery_targets, ..
    } = &mut req.goal
    {
        mastery_targets.insert(skill.into(), rank.into());
    }
    let runner = SimRunner::new(catalog.clone().into(), req.profile.clone());
    let report = plan_guide(&runner, &req, &SimJobToken::new()).unwrap();
    let route = report.guide.unwrap().fastest.unwrap();
    assert_eq!(route.route.completed, route.route.trials);
    assert!(route.final_mastery_ranks[skill].iter().any(|r| r == rank));
    let gem = "MelvorBase:Topaz";
    let mut cut = 0;
    let mut products = Vec::new();
    for step in route.route.steps.iter().map(|s| &s.step) {
        if step.skill_id != skill {
            continue;
        }
        cut += step.outputs.get(gem).copied().unwrap_or_default();
        if let Some(&used) = step.inputs.get(gem) {
            // The level order and the item-value task should each pay for
            // just the gems used, even though the cuts also advance them.
            assert_eq!(cut, used);
            assert_eq!(step.actions, used);
            cut = 0;
            products.push(step.activity_id.as_str());
        }
    }
    assert!(products.starts_with(&["MelvorBase:SilverTopazRing", "MelvorBase:SilverTopazAmulet"]));
}

#[test]
fn unpaid_fight_explains_the_locked_goal_and_respects_cooking_exclusion() {
    let Some(catalog) = game::real_catalog() else {
        return;
    };
    let mut req = request(fresh(), "MelvorBase:Runecrafting", 5);
    req.excluded_skills.insert("MelvorBase:Cooking".into());
    req.profile
        .owned_pool
        .set_bank_quantity("MelvorBase:Shrimp", 1_000);
    let runner = SimRunner::new(catalog.clone().into(), req.profile.clone());
    let report = plan_guide(&runner, &req, &SimJobToken::new()).unwrap();
    let route = report.fastest.unwrap();
    assert_eq!(route.completed, 0);
    assert!(
        route.warnings.iter().any(|s| s.contains("Runecrafting")
            && s.contains("Cooking is excluded")
            && s.contains("0/10")),
        "{:?}",
        route.warnings
    );
    assert!(
        route
            .steps
            .iter()
            .all(|step| step.step.skill_id != "MelvorBase:Cooking")
    );
}

#[test]
fn paid_navigation_and_replay() {
    let Some(catalog) = game::real_catalog() else {
        return;
    };
    let runner = SimRunner::new(catalog.clone().into(), fresh());
    let token = SimJobToken::new();
    let mut failures = vec![];
    for skill in [
        "Fishing",
        "Smithing",
        "Cooking",
        "Firemaking",
        "Thieving",
        "Hunting",
        "Attack",
        "Fletching",
        "Runecrafting",
        "Farming",
        "Herblore",
        "Ranching",
        "Beastcrafting",
    ] {
        let sid = format!("MelvorBase:{skill}");
        let req = request(fresh(), &sid, 5);
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &token,
            plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
        };
        let start = Path::new(&req);
        assert!(crate::mastery::locked_skill(catalog, &start.ledger.profile, &sid).is_some());
        match ctx.open_skill(&start, &sid) {
            Ok(pilot) => {
                assert!(!pilot.ops.is_empty());
                for seed in [2, 43, 76] {
                    match crate::planner::search::run_ops(&ctx, &start, &pilot.ops, seed) {
                        Ok(paid) => {
                            assert!(
                                crate::mastery::locked_skill(catalog, &paid.ledger.profile, &sid)
                                    .is_none()
                            );
                            assert!(paid.ledger.steps.iter().all(|s| s.step.complete));
                            assert!(paid.cost() > 0.);
                        }
                        Err(e) => failures.push(format!("{skill} trial {seed}: {e}")),
                    }
                }
            }
            Err(e) => failures.push(format!("{skill} pilot: {e}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn a_partial_survey_stack_cannot_fund_its_own_traps() {
    let Some(catalog) = game::real_catalog() else {
        return;
    };
    let mut p = fresh();
    for (id, level) in [
        ("Woodcutting", 15),
        ("Hunting", 15),
        ("Crafting", 5),
        ("Mining", 5),
    ] {
        p.set_skill_progress(
            format!("MelvorBase:{id}"),
            level,
            crate::skills::standard_xp_for_level(level),
        );
    }
    p.set_item_statistic("MelvorBase:CraftingItemGained", "MelvorBase:BasicSnare", 5.);
    p.owned_pool.set_bank_quantity("MelvorBase:Flax", 189);
    p.owned_pool
        .set_bank_quantity("MelvorBase:SmallSurveyFindings", 7);
    let req = request(p, "MelvorBase:Beastcrafting", 5);
    let runner = SimRunner::new(catalog.clone().into(), req.profile.clone());
    let token = SimJobToken::new();
    let ctx = Context {
        runner: &runner,
        req: &req,
        token: &token,
        plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
    };
    let mut path = Path::new(&req);
    ctx.procure(
        &mut path,
        &BTreeMap::from([("MelvorBase:BasicSnare".into(), 2)]),
        52,
    )
    .unwrap();
    assert!(
        path.ledger
            .profile
            .owned_pool
            .bank_quantity("MelvorBase:BasicSnare")
            >= 2
    );
    assert!(path.ledger.steps.iter().all(|s| s.step.complete));
}

#[test]
fn direct_training_can_pay_nested_prerequisites_without_granting_an_unlock() {
    let Some(catalog) = game::real_catalog() else {
        return;
    };
    let runner = SimRunner::new(catalog.clone().into(), fresh());
    let token = SimJobToken::new();
    for (skill, level) in [
        ("Fletching", 10),
        ("Herblore", 3),
        ("Thieving", 5),
        ("Agility", 5),
    ] {
        let sid = format!("MelvorBase:{skill}");
        let req = request(fresh(), &sid, level);
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &token,
            plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
        };
        let start = Path::new(&req);
        let access = ctx.open_training(&start, &sid).unwrap();
        let pilot =
            crate::planner::search::direct_levels(&ctx, &access, &[(sid.clone(), level)]).unwrap();
        assert!(pilot.cost() > access.cost());
        assert!(pilot.ledger.profile.skill_level(&sid) >= level);
        assert!(pilot.ledger.steps.iter().all(|s| s.step.complete));
        if skill == "Herblore" {
            let glass = pilot
                .ledger
                .steps
                .iter()
                .position(|s| s.step.outputs.contains_key("MelvorBase:MoltenGlass"))
                .unwrap();
            let vials = pilot
                .ledger
                .steps
                .iter()
                .position(|s| s.step.outputs.contains_key("MelvorBase:EmptyVial"))
                .unwrap();
            assert!(glass < vials);
            assert!(pilot.ledger.profile.skill_level("MelvorBase:Smithing") >= 2);
        } else if skill == "Fletching" {
            assert!(
                pilot
                    .ledger
                    .steps
                    .iter()
                    .any(|s| s.step.outputs.contains_key("MelvorBase:Bowstring"))
            );
            assert!(
                pilot
                    .ledger
                    .steps
                    .iter()
                    .skip(access.ledger.steps.len())
                    .all(|s| s.step.skill_id != "MelvorBase:Combat")
            );
        }
        assert_eq!(start.cost(), 0.);
        assert!(start.ledger.steps.is_empty());
    }
}

#[test]
fn a_recipe_history_gate_can_fund_locked_ingredients_without_woodcutting() {
    let Some(catalog) = game::real_catalog() else {
        return;
    };
    let mut profile = fresh();
    for skill in catalog.skills.keys() {
        profile.set_skill_progress(skill, 65, crate::skills::standard_xp_for_level(65));
    }
    let sid = "MelvorBase:Hunting";
    let snare = "MelvorBase:BasicSnare";
    let stat = "MelvorBase:CraftingItemGained";
    profile.set_item_statistic(stat, snare, 2.);
    profile.owned_pool.set_bank_quantity(snare, 99);
    let runner = SimRunner::new(catalog.clone().into(), profile.clone());
    let token = SimJobToken::new();
    let mut req = request(profile, sid, 70);
    req.excluded_skills = BTreeSet::from([
        "MelvorBase:Woodcutting".into(),
        "MelvorBase:Thieving".into(),
    ]);
    let ctx = Context {
        runner: &runner,
        req: &req,
        token: &token,
        plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
    };
    let pilot = ctx.open_skill(&Path::new(&req), sid).unwrap();
    for seed in [2, 71, 509] {
        let replay = access::replay(&ctx, &pilot.ops, seed).unwrap();
        let ledger = replay.ledger;
        assert_eq!(ledger.profile.item_statistic(stat, snare), 5.);
        assert_eq!(ledger.profile.owned_pool.bank_quantity(snare), 102);
        assert!(
            ledger
                .steps
                .iter()
                .all(|s| !req.excluded_skills.contains(&s.step.skill_id))
        );
        assert!(
            ledger
                .steps
                .iter()
                .any(|s| s.step.skill_id == "MelvorBase:Combat")
        );
        assert!(
            ledger
                .steps
                .iter()
                .any(|s| s.step.skill_id == "MelvorBase:Cooking")
        );
    }
}

#[test]
fn history_gates_require_only_real_outstanding_catches_and_honor_exclusions() {
    let Some(catalog) = game::real_catalog() else {
        return;
    };
    let mut profile = fresh();
    profile.set_skill_progress("MelvorBase:Woodcutting", 2, 83.);
    profile
        .owned_pool
        .set_bank_quantity("MelvorBase:RawShrimp", 1_000);
    profile.set_item_statistic("MelvorBase:FishingItemGained", "MelvorBase:RawShrimp", 19.);
    let runner = SimRunner::new(catalog.clone().into(), profile.clone());
    let token = SimJobToken::new();
    let sid = "MelvorBase:Cooking";
    let mut req = request(profile.clone(), sid, 2);
    let attempt = |req: &PlannerRequest| {
        let ctx = Context {
            runner: &runner,
            req,
            token: &token,
            plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
        };
        ctx.open_skill(&Path::new(req), sid)
    };
    let p = attempt(&req).unwrap();
    assert!(
        p.ledger
            .profile
            .item_statistic("MelvorBase:FishingItemGained", "MelvorBase:RawShrimp")
            >= 20.
    );
    assert!(
        p.ledger
            .steps
            .iter()
            .any(|s| s.step.skill_id == "MelvorBase:Fishing" && s.step.actions > 0)
    );
    assert!(p.ledger.steps.iter().all(|s| {
        s.step
            .outputs
            .get("MelvorBase:RawShrimp")
            .copied()
            .unwrap_or(0)
            < 20
    }));
    req.excluded_skills.insert("MelvorBase:Fishing".into());
    assert!(attempt(&req).is_err());
    req.profile
        .set_item_statistic("MelvorBase:FishingItemGained", "MelvorBase:RawShrimp", 20.);
    let opened = attempt(&req).unwrap();
    assert!(opened.ledger.steps.is_empty());
    let stripped = validate::opening_profile(catalog, &req.profile, false, &req.excluded_skills);
    assert_eq!(stripped.owned_pool.bank_quantity("MelvorBase:RawShrimp"), 0);
    assert_eq!(
        stripped.item_statistic("MelvorBase:FishingItemGained", "MelvorBase:RawShrimp"),
        20.
    );
}

#[test]
fn plot_purchase_requires_farming_and_debits_the_real_price_once() {
    let Some(catalog) = game::real_catalog() else {
        return;
    };
    let id = "MelvorBase:Allotment1";
    let gp = "MelvorBase:GoldPieces";
    let price = catalog.farming_plots[id]
        .costs
        .currencies
        .iter()
        .find(|c| c.currency_id == gp)
        .unwrap()
        .quantity;
    assert!(price > 0);
    let mut req = request(fresh(), "MelvorBase:Farming", 5);
    for key in [gp, "MelvorBase:GP"] {
        req.profile.owned_pool.currencies.clear();
        req.profile.owned_pool.currencies.insert(key.into(), price);
        let runner = SimRunner::new(catalog.clone().into(), req.profile.clone());
        let token = SimJobToken::new();
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &token,
            plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
        };
        let mut path = Path::new(&req);
        assert!(ctx.buy_plot(&mut path, id, 1).is_err());
        assert_eq!(path.ledger.profile.owned_pool.currency(gp), price);
        assert!(!path.ledger.profile.is_farming_plot_unlocked(id));
        path.ledger.profile.set_item_statistic(
            "MelvorBase:WoodcuttingItemGained",
            "MelvorBase:BirdNest",
            1.,
        );
        path.ledger.profile.set_item_statistic(
            "MelvorBase:BankItemFound",
            "MelvorBase:PotatoSeed",
            3.,
        );
        for seed in [1, 2] {
            ctx.buy_plot(&mut path, id, seed).unwrap();
        }
        assert!(path.ledger.profile.is_farming_plot_unlocked(id));
        assert_eq!(path.ledger.profile.owned_pool.currency(gp), 0);
        assert_eq!(path.ledger.profile.owned_pool.currency(key), 0);
        assert_eq!(path.ledger.steps.len(), 1);
    }
}

#[test]
fn prerequisite_fights_use_a_funded_legal_stance_and_respect_attack_exclusions() {
    let Some(catalog) = game::real_catalog() else {
        return;
    };
    let mut req = request(fresh(), "MelvorBase:Fletching", 10);
    req.excluded_skills.insert("MelvorBase:Attack".into());
    let token = SimJobToken::new();
    let runner = SimRunner::new(catalog.clone().into(), req.profile.clone());
    let ctx = Context {
        runner: &runner,
        req: &req,
        token: &token,
        plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
    };
    let start = Path::new(&req);
    for skill in ["MelvorBase:Fletching", "MelvorBase:Runecrafting"] {
        let p = ctx.open_skill(&start, skill).unwrap();
        assert!(crate::mastery::locked_skill(catalog, &p.ledger.profile, skill).is_none());
        let step = p
            .ledger
            .steps
            .iter()
            .find(|s| s.step.skill_id == "MelvorBase:Combat")
            .unwrap();
        assert_eq!(
            step.step
                .xp_by_skill
                .get("MelvorBase:Attack")
                .copied()
                .unwrap_or(0.),
            0.
        );
        assert!(
            step.step
                .xp_by_skill
                .get("MelvorBase:Strength")
                .or_else(|| step.step.xp_by_skill.get("MelvorBase:Defence"))
                .is_some_and(|xp| *xp > 0.)
        );
        assert!(p.buffers.iter().any(|b| b.trials > 0
            && b.covered * 100 >= 95 * b.trials
            && b.label == step.step.label));
    }
}

#[test]
fn farming_rank_can_pay_for_its_first_plot_without_a_level_target() {
    let Some(catalog) = game::real_catalog() else {
        return;
    };
    let sid = "MelvorBase:Farming";
    let rank = "MelvorBase:ApprenticeFarmer";
    // A custom goal already at its requested level is rank-only. An
    // entirely empty map is reserved for the all-skills-to-99 preset.
    let mut req = request(fresh(), sid, 1);
    if let Goal::Guide {
        mastery_targets, ..
    } = &mut req.goal
    {
        mastery_targets.insert(sid.into(), rank.into());
    }
    let runner = SimRunner::new(catalog.clone().into(), req.profile.clone());
    let token = SimJobToken::new();
    let ctx = Context {
        runner: &runner,
        req: &req,
        token: &token,
        plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
    };
    let path = ctx
        .mastery_path_seeded(Path::new(&req), sid, Some(rank), None, 0., Some(75))
        .unwrap();
    assert!(path.ledger.profile.has_mastery_guild_rank(sid, rank));
    let plot = path
        .ledger
        .steps
        .iter()
        .position(|s| s.step.activity_id.starts_with("farming_plot:"))
        .unwrap();
    let crop = path
        .ledger
        .steps
        .iter()
        .position(|s| s.step.skill_id == sid && s.step.passive_hours > 0.)
        .unwrap();
    assert!(plot < crop);
    assert!(
        path.ledger.steps[plot]
            .step
            .currencies_spent
            .values()
            .sum::<u64>()
            > 0
    );
}

#[test]
fn a_supply_chain_harvest_advances_history_and_guild_tasks_once() {
    use crate::{
        chain::{CalcMode, ChainTarget},
        passive::PassiveTarget,
    };
    let Some(catalog) = game::real_catalog() else {
        return;
    };
    let mut catalog = catalog.clone();
    let sid = "MelvorBase:Farming";
    let crop = "MelvorBase:Potato";
    let seed = "MelvorBase:PotatoSeed";
    let task = "test:SupplyHarvest";
    catalog.mastery_guild_tasks.insert(task.into(), mi2_data::MasteryGuildTask {
        id:task.into(),skill_id:Some(sid.into()),category:"novice".into(),custom_description:None,
        goal:Some(serde_json::json!({"Type":"MelvorBase:FarmingHarvestRecipe","Data":{"Recipe":crop,"MaxProgress":5}})),
        condition_goal:None,has_trigger_goal:false,linked_task:None,
    });
    let mut req = request(fresh(), sid, 2);
    req.profile.set_item_statistic(
        "MelvorBase:WoodcuttingItemGained",
        "MelvorBase:BirdNest",
        1.,
    );
    req.profile
        .set_item_statistic("MelvorBase:BankItemFound", seed, 6.);
    req.profile.owned_pool.set_bank_quantity(seed, 6);
    req.profile
        .farming
        .unlocked_plots
        .insert("MelvorBase:Allotment1".into());
    if let Goal::Guide {
        mastery_targets, ..
    } = &mut req.goal
    {
        mastery_targets.insert(sid.into(), "MelvorBase:ApprenticeFarmer".into());
    }
    let token = SimJobToken::new();
    let runner = SimRunner::new(catalog.into(), req.profile.clone());
    let ctx = Context {
        runner: &runner,
        req: &req,
        token: &token,
        plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
    };
    let mut path = Path::new(&req);
    let target = ChainTarget::Passive(PassiveTarget::Farming {
        recipe_id: crop.into(),
    });
    for i in 1..=2 {
        ctx.chain(
            &mut path,
            &target,
            &CalcMode::TargetQuantity(1),
            None,
            None,
            i,
        )
        .unwrap();
        let p = &path.ledger.profile;
        assert_eq!(
            p.farming_recipe_statistic("MelvorBase:FarmingRecipeHarvested", crop),
            i as f64
        );
        assert_eq!(p.mastery_guild_task_progress[sid][task].progress, i as f64);
        assert_eq!(p.owned_pool.bank_quantity(seed), 6 - 3 * i);
    }
}

#[test]
fn sale_requirement_reprices_harvests_without_touching_opening_stock() {
    for allow_surplus in [true, false] {
        check_dedicated_harvest_sales(allow_surplus);
    }
}

fn check_dedicated_harvest_sales(allow_surplus: bool) {
    let Some(catalog) = game::real_catalog() else {
        return;
    };
    let mut req = request(fresh(), "MelvorBase:Ranching", 5);
    if let Goal::Guide {
        allow_sell_surplus, ..
    } = &mut req.goal
    {
        *allow_sell_surplus = allow_surplus;
    }
    let log = "MelvorBase:NormalLog";
    req.profile.owned_pool.set_bank_quantity(log, 100_000);
    let token = SimJobToken::new();
    let runner = SimRunner::new(catalog.clone().into(), req.profile.clone());
    let ctx = Context {
        runner: &runner,
        req: &req,
        token: &token,
        plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
    };
    let start = Path::new(&req);
    let path = ctx.open_skill(&start, "MelvorBase:Ranching").unwrap();
    let sales: Vec<_> = path
        .ledger
        .steps
        .iter()
        .filter(|s| s.step.activity_id.starts_with("sell:"))
        .collect();
    let gp = "MelvorBase:GoldPieces";
    let total = sales
        .iter()
        .flat_map(|s| s.step.currencies_gained.values())
        .sum::<u64>();
    assert!(total >= 20_000);
    assert!(sales.len() > 1);
    assert_eq!(
        path.ledger
            .profile
            .currency_statistic("MelvorBase:BankCurrencyFromSale", gp),
        total as f64
    );
    assert!(path.ledger.profile.owned_pool.bank_quantity(log) >= 100_000);
}

#[test]
fn combat_starters_pay_for_locked_suppliers_before_training() {
    let Some(catalog) = game::real_catalog() else {
        return;
    };
    let token = SimJobToken::new();
    let runner = SimRunner::new(catalog.clone().into(), fresh());
    for (skill, weapon) in [
        ("MelvorBase:Magic", "MelvorBase:AirWand"),
        ("MelvorBase:Ranged", "MelvorBase:NormalBow"),
    ] {
        let req = request(fresh(), skill, 5);
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &token,
            plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
        };
        let start = Path::new(&req);
        let pilot = ctx.open_training(&start, skill).unwrap();
        for seed in [6, 71] {
            let paid = crate::planner::search::run_ops(&ctx, &start, &pilot.ops, seed).unwrap();
            assert!(
                crate::planner::upgrades::profile_owns(&paid.ledger.profile, weapon),
                "{} missing: {:?}",
                weapon,
                paid.ledger
                    .steps
                    .iter()
                    .map(|s| s.step.label.as_str())
                    .collect::<Vec<_>>()
            );
            if skill == "MelvorBase:Magic" {
                assert!(paid.ledger.profile.skill_level("MelvorBase:Crafting") >= 5);
                // The prerequisite Mind Golbins may drop a whole Orb.
                let orb = "MelvorBase:UnpoweredOrb";
                assert!(
                    paid.ledger
                        .steps
                        .iter()
                        .any(|s| s.step.outputs.contains_key(orb))
                );
                assert!(
                    paid.ledger
                        .steps
                        .iter()
                        .any(|s| s.step.inputs.contains_key(orb))
                );
                if paid
                    .ledger
                    .steps
                    .iter()
                    .any(|s| s.step.outputs.contains_key("MelvorBase:MoltenGlass"))
                {
                    assert!(paid.ledger.profile.skill_level("MelvorBase:Smithing") >= 2);
                }
            }
            assert!(paid.ledger.steps.iter().all(|s| s.step.complete));
            if skill == "MelvorBase:Ranged" {
                let required = catalog.items[weapon]
                    .capabilities
                    .weapon
                    .as_ref()
                    .unwrap()
                    .required_ammo_type
                    .as_ref()
                    .unwrap();
                assert!(catalog.items.values().any(|it| {
                    it.capabilities
                        .equipment
                        .as_ref()
                        .and_then(|eq| eq.ammo_type.as_ref())
                        == Some(required)
                        && paid.ledger.profile.owned_pool.bank_quantity(&it.id) > 0
                }));
            }
            let again = ctx.open_training(&paid, skill).unwrap();
            assert_eq!(again.cost(), paid.cost());
        }
    }
}

#[test]
fn fresh_combat_guides_pay_finite_training_and_never_take_a_dead_replay() {
    let Some(catalog) = game::real_catalog() else {
        return;
    };
    let runner = SimRunner::new(catalog.clone().into(), fresh());
    for (skill, level) in [("Magic", 2), ("Prayer", 3), ("Slayer", 3), ("Strength", 5)] {
        let sid = format!("MelvorBase:{skill}");
        let mut req = request(fresh(), &sid, level);
        if skill == "Strength" {
            req.excluded_skills.insert("MelvorBase:Attack".into());
            req.profile
                .owned_pool
                .set_bank_quantity("MelvorBase:StoneSword", 1);
            req.profile
                .skill_loadouts
                .entry("MelvorBase:Combat".into())
                .or_default()
                .equipment
                .insert("MelvorBase:Weapon".into(), "MelvorBase:StoneSword".into());
        }
        let report = plan_guide(&runner, &req, &SimJobToken::new()).unwrap();
        let route = report.fastest.unwrap();
        assert!(
            route.trials > 0 && route.completed == route.trials,
            "{skill}: {:?}",
            route.warnings
        );
        assert!(route.final_levels[&sid] >= level);
        let total = |id: &str| {
            route
                .steps
                .iter()
                .map(|s| s.step.inputs.get(id).copied().unwrap_or(0))
                .sum::<u64>()
        };
        match skill {
            "Magic" => assert!((1..500).contains(&total("MelvorBase:AirRune"))),
            "Prayer" => assert!(route.hours < 5., "oversized prayer order: {}h", route.hours),
            "Slayer" => assert!(route.final_levels["MelvorBase:Hitpoints"] > 10),
            _ => assert!(route.steps.iter().all(|s| {
                s.step
                    .xp_by_skill
                    .get("MelvorBase:Attack")
                    .copied()
                    .unwrap_or(0.)
                    == 0.
            })),
        }
    }
}

#[test]
fn extra_plots_are_optional_paid_once_and_open_before_herblore() {
    let Some(catalog) = game::real_catalog() else {
        return;
    };
    let runner = SimRunner::new(catalog.clone().into(), fresh());
    let token = SimJobToken::new();
    for (skill, max_upgrades, budget, extra) in [
        ("Farming", 0, 120., false),
        ("Farming", 1, 0., false),
        ("Farming", 1, 0.01, false),
        ("Farming", 1, 120., true),
        ("Herblore", 1, 120., true),
    ] {
        let sid = format!("MelvorBase:{skill}");
        let targets = BTreeMap::from([(sid.clone(), 5)]);
        let mut req = request(fresh(), &sid, 5);
        req.max_upgrades = max_upgrades;
        req.setup_hours = budget;
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &token,
            plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
        };
        let selected = access::fund_plots(&ctx, &targets).unwrap();
        assert_eq!(
            selected.upgrade_count(),
            usize::from(extra),
            "{skill} {budget}"
        );
        if !extra {
            continue;
        }
        let paid =
            crate::planner::search::run_ops(&ctx, &Path::new(&req), &selected.ops, 413).unwrap();
        let milestones = access::milestones(&paid);
        assert_eq!(milestones.len(), 1);
        assert!(milestones[0].net_hours > 0. && milestones[0].setup_hours > 0.);
        assert_eq!(
            paid.ledger
                .steps
                .iter()
                .filter(|s| s.step.activity_id.starts_with("farming_plot:"))
                .map(|s| s.step.currencies_spent["MelvorBase:GoldPieces"])
                .sum::<u64>(),
            6000
        );
        assert_eq!(paid.ledger.profile.skill_level("MelvorBase:Farming"), 1);
        if skill == "Herblore" {
            let opened = ctx.open_training(&paid, &sid).unwrap();
            assert!(opened.ledger.profile.skill_level("MelvorBase:Farming") >= 5);
            assert!(opened.ledger.elapsed_hours < 18.);
            let serial =
                crate::planner::search::run_ops(&ctx, &Path::new(&req), &opened.ops, 413).unwrap();
            let overlapped = access::replay(&ctx, &opened.ops, 413).unwrap();
            assert!(
                overlapped.ledger.elapsed_hours + 0.5 < serial.ledger.elapsed_hours,
                "concurrent {} serial {}",
                overlapped.ledger.elapsed_hours,
                serial.ledger.elapsed_hours
            );
            for sid in ["MelvorBase:Farming", "MelvorBase:Crafting"] {
                assert_eq!(
                    overlapped.ledger.profile.skill_level(sid),
                    serial.ledger.profile.skill_level(sid)
                );
            }
            assert!(
                crate::mastery::locked_skill(catalog, &overlapped.ledger.profile, &sid).is_none()
            );
            let schedule = access::harvests(&overlapped.ledger.steps).collect::<Vec<_>>();
            assert_eq!(schedule.len(), 2);
            assert_eq!(schedule[0].slots, 2);
        }
    }
}

#[test]
fn prayer_supplies_can_pay_a_bone_order_without_spending_the_reserved_meal() {
    let Some(catalog) = game::real_catalog() else {
        return;
    };
    let token = SimJobToken::new();
    let runner = SimRunner::new(catalog.clone().into(), fresh());
    let sid = "MelvorBase:Prayer";
    let req = request(fresh(), sid, 3);
    let ctx = Context {
        runner: &runner,
        req: &req,
        token: &token,
        plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
    };
    let mut p = ctx.open_training(&Path::new(&req), sid).unwrap();
    let fish = "MelvorBase:Shrimp";
    let start = p.ledger.steps.len();
    let points = "MelvorBase:PrayerPoints";
    let order = BTreeMap::from([
        (points.to_owned(), 600),
        (
            fish.to_owned(),
            p.ledger.profile.owned_pool.bank_quantity(fish).max(1),
        ),
    ]);
    ctx.procure(&mut p, &order, 47).unwrap();
    assert!(p.ledger.profile.owned_pool.currency(points) >= 600);
    assert!(p.ledger.profile.owned_pool.bank_quantity(fish) >= order[fish]);
    assert!(
        p.ledger.steps[start..]
            .iter()
            .any(|s| s.step.skill_id == "MelvorBase:Cooking")
    );
    assert!(
        p.ledger.steps[start..]
            .iter()
            .all(|s| s.step.complete && !s.step.currencies_spent.contains_key(points))
    );
}

#[test]
fn excluded_automatic_stances_and_per_enemy_overrides_are_checked_after_resolution() {
    let Some(catalog) = game::real_catalog() else {
        return;
    };
    let mut p = fresh();
    p.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
    p.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
    let excluded = BTreeSet::from(["MelvorBase:Attack".to_string()]);
    let check = |p: &PlayerProfile, source: &str| {
        crate::chain::probes::source_uses_excluded_skill(catalog, p, &excluded, source)
    };
    let combat = "MelvorBase:Combat";
    p.skill_loadouts
        .entry(combat.into())
        .or_default()
        .attack_stance = Some("MelvorBase:Offensive".into());
    let golbin = "enemy:MelvorBase:Golbin";
    assert!(check(&p, golbin));
    let mut safe = validate::opening_profile(catalog, &p, true, &excluded);
    assert!(!check(&safe, golbin));
    let master = &catalog.slayer_masters["MelvorBase:Kuren"];
    let enemies = crate::combat::slayer::slayer_supply_pool(catalog, &safe, master, false);
    assert!(!enemies.is_empty());
    let slayer = "slayer:MelvorBase:Kuren";
    assert!(!check(&safe, slayer));
    safe.slayer_preferences
        .enemy_loadouts
        .entry(enemies[0].0.clone())
        .or_default()
        .attack_stance = Some("MelvorBase:Stab".into());
    assert!(check(&safe, slayer));
}

#[test]
fn a_paid_bolt_order_uses_the_unlocked_recipe_without_farming_a_drop_first() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let token = SimJobToken::new();
    let runner = SimRunner::new(c.clone().into(), fresh());
    let mut p = fresh();
    p.set_skill_progress(
        "MelvorBase:Fletching",
        15,
        crate::skills::standard_xp_for_level(15),
    );
    p.enemy_statistics
        .entry("MelvorBase:CombatEnemyKilled".into())
        .or_default()
        .insert("MelvorBase:Golbin".into(), 1.);
    for (id, n) in [("MelvorBase:Topaz", 100), ("MelvorBase:HeadlessBolts", 300)] {
        p.owned_pool.set_bank_quantity(id, n);
    }
    let item = "MelvorBase:TopazBolts";
    let req = request(p, "MelvorBase:Ranged", 60);
    let ctx = Context {
        runner: &runner,
        req: &req,
        token: &token,
        plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
    };
    let mut paid = Path::new(&req);
    let profile = &paid.ledger.profile;
    assert!(matrix::ammo_source(c, profile, item, &req.excluded_skills).is_some());
    let mut pinned = profile.clone();
    pinned
        .preferred_sources
        .insert(item.into(), "enemy:MelvorBase:BlackSlime".into());
    assert!(matrix::ammo_source(c, &pinned, item, &req.excluded_skills).is_none());
    assert!(
        matrix::ammo_source(
            c,
            profile,
            item,
            &BTreeSet::from(["MelvorBase:Fletching".into()])
        )
        .is_none()
    );
    ctx.procure(&mut paid, &BTreeMap::from([(item.into(), 80)]), 43)
        .unwrap();
    assert!(
        paid.ledger
            .steps
            .iter()
            .all(|s| s.step.skill_id == "MelvorBase:Fletching" && s.step.complete)
    );
    assert!(paid.ledger.profile.owned_pool.bank_quantity(item) >= 80);
    assert!(
        paid.ledger
            .profile
            .owned_pool
            .bank_quantity("MelvorBase:Topaz")
            < 100
    );
    assert!(paid.ready() < 1.);
}

#[test]
fn tight_budget_guides_cap_both_spending_and_paid_upgrades() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let runner = SimRunner::new(c.clone().into(), fresh());
    for (sid, goal, count, budget) in [
        ("MelvorBase:Mining", 30, 3, 0.25),
        ("MelvorBase:Farming", 10, 1, 0.25),
        ("MelvorBase:Woodcutting", 12, 0, 0.),
    ] {
        let mut req = request(fresh(), sid, goal);
        req.max_upgrades = count;
        req.setup_hours = budget;
        let guide = plan_guide(&runner, &req, &SimJobToken::new())
            .unwrap()
            .guide
            .unwrap();
        for s in guide.fastest.iter().chain(guide.fewer_switches.iter()) {
            assert!(s.route.completed > 0, "{sid} {:?}", s.route.warnings);
            assert!(
                s.route.upgrade_count <= count && s.route.setup_hours <= budget + 1e-9,
                "{sid} {:?}",
                s.unlock_summary
            );
            assert_eq!(s.route.upgrade_count, s.route.upgrades.len());
        }
    }
}

#[test]
fn nested_ammunition_order_funds_the_feather_fights() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let runner = SimRunner::new(c.clone().into(), fresh());
    let req = request(fresh(), "MelvorBase:Ranged", 10);
    let token = SimJobToken::new();
    let ctx = Context {
        runner: &runner,
        req: &req,
        token: &token,
        plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
    };
    let mut path = ctx
        .open_training(&Path::new(&req), "MelvorBase:Ranged")
        .unwrap();
    let item = "MelvorBase:StoneArrows";
    let profile = &mut path.ledger.profile;
    for id in [item, "MelvorBase:HeadlessArrows", "MelvorBase:Feathers"] {
        profile.owned_pool.set_bank_quantity(id, 0);
        profile.owned_pool.set_consumable_quantity(id, 0);
    }
    let source = matrix::ammo_source(c, profile, item, &req.excluded_skills).unwrap();
    profile.preferred_sources.insert(item.into(), source);
    assert!(matrix::needs_supply_fight(c, profile, item));
    let start = path.ledger.steps.len();
    ctx.procure(&mut path, &BTreeMap::from([(item.into(), 1600)]), 43)
        .unwrap();
    assert!(path.ledger.profile.owned_pool.bank_quantity(item) >= 1600);
    let steps = &path.ledger.steps[start..];
    assert!(
        steps
            .iter()
            .all(|s| s.step.complete && s.step.active_hours < 100.)
    );
    assert!(
        steps
            .iter()
            .any(|s| s.step.outputs.contains_key("MelvorBase:Feathers"))
    );
    assert!(
        steps
            .iter()
            .any(|s| s.step.skill_id == "MelvorBase:Combat" && !s.step.inputs.is_empty())
    );
}

#[test]
fn skilled_fletcher_can_buy_arrows_with_locked_tips_without_leveling_smithing() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let mut p = fresh();
    for (skill, level) in [
        ("Fletching", 40),
        ("Smithing", 2),
        ("Ranged", 40),
        ("Woodcutting", 5),
        ("Mining", 4),
    ] {
        p.set_skill_progress(
            format!("MelvorBase:{skill}"),
            level,
            crate::skills::standard_xp_for_level(level),
        );
    }
    p.enemy_statistics
        .entry("MelvorBase:CombatEnemyKilled".into())
        .or_default()
        .insert("MelvorBase:Golbin".into(), 1.);
    let item = "MelvorBase:SteelArrows";
    let no_smithing = BTreeSet::from(["MelvorBase:Smithing".into()]);
    p.owned_pool.set_currency("MelvorBase:GoldPieces", 10_000);
    p.owned_pool.set_bank_quantity("MelvorBase:NormalBow", 1);
    assert!(
        !crate::optimizer::ammo::refill(c, &p, item, &Default::default())
            .unwrap()
            .ready
    );
    p.unlock_mastery_guild_rank("MelvorBase:Fletching", "MelvorBase:SkilledFletcher");
    let refill = crate::optimizer::ammo::refill(c, &p, item, &no_smithing).unwrap();
    assert!(
        refill.ready && refill.source_id.starts_with("shop:"),
        "{}",
        refill.source_id
    );
    let mut pinned = p.clone();
    pinned.preferred_sources.insert(
        item.into(),
        "recipe:MelvorBase:Fletching:MelvorBase:SteelArrows".into(),
    );
    assert!(
        !crate::optimizer::ammo::refill(c, &pinned, item, &Default::default())
            .unwrap()
            .ready
    );
    let runner = SimRunner::new(c.clone().into(), fresh());
    let token = SimJobToken::new();
    let mut req = request(p, "MelvorBase:Ranged", 50);
    req.excluded_skills = no_smithing;
    let ctx = Context {
        runner: &runner,
        req: &req,
        token: &token,
        plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
    };
    let mut path = Path::new(&req);
    ctx.procure(&mut path, &BTreeMap::from([(item.into(), 80)]), 43)
        .unwrap();
    assert_eq!(path.ledger.profile.owned_pool.bank_quantity(item), 80);
    assert_eq!(
        path.ledger
            .profile
            .owned_pool
            .currency("MelvorBase:GoldPieces"),
        10_000 - 80 * 35
    );
    assert_eq!(path.ledger.profile.skill_level("MelvorBase:Smithing"), 2);
}

#[test]
fn one_rabbit_for_beastcrafting_uses_an_available_trap() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let mut p = fresh();
    for (skill, level) in [
        ("Hunting", 15),
        ("Woodcutting", 15),
        ("Crafting", 5),
        ("Mining", 5),
    ] {
        p.set_skill_progress(
            format!("MelvorBase:{skill}"),
            level,
            crate::skills::standard_xp_for_level(level),
        );
    }
    p.set_item_statistic("MelvorBase:CraftingItemGained", "MelvorBase:BasicSnare", 5.);
    p.owned_pool.set_bank_quantity("MelvorBase:BasicSnare", 100);
    let runner = SimRunner::new(c.clone().into(), fresh());
    let token = SimJobToken::new();
    let sid = "MelvorBase:Beastcrafting";
    let req = request(p, sid, 2);
    let ctx = Context {
        runner: &runner,
        req: &req,
        token: &token,
        plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
    };
    let start = Path::new(&req);
    assert!(crate::mastery::locked_skill(c, &start.ledger.profile, sid).is_some());
    let path = ctx.open_skill(&start, sid).unwrap();
    assert!(crate::mastery::locked_skill(c, &path.ledger.profile, sid).is_none());
    assert!(
        path.ledger
            .steps
            .iter()
            .any(|s| s.step.inputs.contains_key("MelvorBase:BasicSnare"))
    );
    assert_eq!(path.ledger.profile.skill_level("MelvorBase:Crafting"), 5);
    assert_eq!(path.ledger.profile.skill_level("MelvorBase:Farming"), 1);
}

#[test]
fn gem_orders_can_open_mining_before_fighting_with_a_finite_quiver() {
    use mi2_data::profile::{ConsumableSlotConfig, DepletionMode};
    let Some(c) = game::real_catalog() else {
        return;
    };
    let mut p = fresh();
    for (skill, level) in [
        ("Mining", 10),
        ("Woodcutting", 5),
        ("Crafting", 12),
        ("Ranged", 30),
    ] {
        p.set_skill_progress(
            format!("MelvorBase:{skill}"),
            level,
            crate::skills::standard_xp_for_level(level),
        );
    }
    p.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
    p.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
    p.set_item_statistic("MelvorBase:FishingItemGained", "MelvorBase:RawShrimp", 20.);
    for (item, n) in [
        ("MelvorBase:StoneSword", 1),
        ("MelvorBase:NormalBow", 1),
        ("MelvorBase:StoneArrows", 10),
    ] {
        p.owned_pool.set_bank_quantity(item, n);
    }
    let combat = "MelvorBase:Combat";
    let ammo = "MelvorBase:StoneArrows";
    let kit = p.skill_loadouts.entry(combat.into()).or_default();
    kit.equipment
        .insert("MelvorBase:Weapon".into(), "MelvorBase:NormalBow".into());
    kit.equipment.insert("MelvorBase:Ammo".into(), ammo.into());
    kit.ammo = Some(ConsumableSlotConfig::new(ammo, DepletionMode::Deplete));
    let mut supplies = p.clone();
    matrix::fund_combat_rations(c, &mut supplies, &Default::default(), false);
    assert_eq!(
        supplies.loadout_for_skill(combat).equipment["MelvorBase:Weapon"],
        "MelvorBase:StoneSword"
    );
    let runner = SimRunner::new(c.clone().into(), fresh());
    let token = SimJobToken::new();
    let req = request(p, "MelvorBase:Ranged", 40);
    let ctx = Context {
        runner: &runner,
        req: &req,
        token: &token,
        plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
    };
    let mut path = Path::new(&req);
    ctx.procure(
        &mut path,
        &BTreeMap::from([("MelvorBase:Topaz".into(), 50)]),
        43,
    )
    .unwrap();
    assert!(
        path.ledger
            .profile
            .owned_pool
            .bank_quantity("MelvorBase:Topaz")
            >= 50
    );
    assert!(path.ledger.profile.skill_level("MelvorBase:Mining") >= 12);
    assert!(path.ledger.steps.iter().all(|s| s.step.complete
        && !matches!(
            s.step.skill_id.as_str(),
            "MelvorBase:Combat" | "MelvorBase:Fishing" | "MelvorBase:Cooking"
        )));
    assert_eq!(path.ledger.profile.owned_pool.bank_quantity(ammo), 10);
    assert_eq!(
        path.ledger.profile.loadout_for_skill(combat).equipment["MelvorBase:Weapon"],
        "MelvorBase:NormalBow"
    );
    assert!(
        path.ready() < 1.,
        "{} {:?}",
        path.ready(),
        path.ledger
            .steps
            .iter()
            .map(|s| (
                &s.step.label,
                s.step.actions,
                s.step.active_hours,
                s.wait_hours
            ))
            .collect::<Vec<_>>()
    );
}

#[test]
fn mandatory_potion_access_counts_only_bottles_missing_from_history() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let runner = SimRunner::new(c.clone().into(), fresh());
    let token = SimJobToken::new();
    let sid = "MelvorBase:Herblore";
    let req = request(fresh(), sid, 50);
    let ctx = Context {
        runner: &runner,
        req: &req,
        token: &token,
        plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
    };
    let mut path = ctx.open_skill(&Path::new(&req), sid).unwrap();
    let stat = "MelvorBase:HerbloreItemGained";
    let item = "MelvorBase:WoodcuttingPotionP1A";
    let profile = &mut path.ledger.profile;
    profile.set_skill_progress(sid, 30, crate::skills::standard_xp_for_level(30));
    profile.set_item_statistic(stat, item, 985.);
    for id in [
        "MelvorBase:Stick",
        "MelvorBase:EmptyVial",
        "MelvorBase:PenrilHerb",
    ] {
        profile.owned_pool.set_bank_quantity(id, 20);
    }
    let goal = &c.mastery_guild_tasks["MelvorBase:HerbloreTask72"]
        .goal
        .as_ref()
        .unwrap()["Data"];
    let (recipe, planned) = ctx.brew_history(&path, &[goal]).unwrap().unwrap();
    assert_eq!(recipe, "MelvorBase:WoodcuttingPotionP2A");
    let paid =
        crate::planner::search::run_ops(&ctx, &path, &planned.ops[path.ops.len()..], 44).unwrap();
    let steps = &paid.ledger.steps[path.ledger.steps.len()..];
    assert_eq!(steps.iter().map(|s| s.step.actions).sum::<u64>(), 1);
    assert!(paid.ledger.profile.item_statistic(stat, item) >= 1000.);
    assert_eq!(path.ledger.profile.item_statistic(stat, item), 985.);
    let gates = c.effective_herblore_recipe_requirements(&c.herblore_recipes[&recipe]);
    assert!(
        mi2_data::requirements::evaluate_requirements(&gates, &paid.ledger.profile, c)
            .is_unlocked()
    );
}

#[test]
fn starter_ammo_uses_an_accessible_tier_even_at_ranged_fifty() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let mut p = fresh();
    p.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
    p.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
    for (skill, level) in [("Ranged", 50), ("Woodcutting", 5)] {
        p.set_skill_progress(
            format!("MelvorBase:{skill}"),
            level,
            crate::skills::standard_xp_for_level(level),
        );
    }
    p.enemy_statistics
        .entry("MelvorBase:CombatEnemyKilled".into())
        .or_default()
        .insert("MelvorBase:Golbin".into(), 1.);
    p.owned_pool.set_bank_quantity("MelvorBase:NormalBow", 1);
    for id in [
        "MelvorBase:ArrowShaft",
        "MelvorBase:Feathers",
        "MelvorBase:StoneArrowtips",
    ] {
        p.owned_pool.set_bank_quantity(id, 16);
    }
    let req = request(p, "MelvorBase:Ranged", 60);
    let runner = SimRunner::new(c.clone().into(), fresh());
    let token = SimJobToken::new();
    let ctx = Context {
        runner: &runner,
        req: &req,
        token: &token,
        plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
    };
    let start = Path::new(&req);
    let pilot = ctx.open_training(&start, "MelvorBase:Ranged").unwrap();
    let paid = crate::planner::search::run_ops(&ctx, &start, &pilot.ops, 123).unwrap();
    assert!(
        paid.ledger
            .profile
            .owned_pool
            .bank_quantity("MelvorBase:StoneArrows")
            > 0
    );
    for skill in ["Mining", "Smithing", "Fletching"] {
        assert_eq!(
            paid.ledger
                .profile
                .skill_level(&format!("MelvorBase:{skill}")),
            1
        );
    }
}

#[test]
fn bone_ammo_needs_an_allowed_coin_source_or_an_already_funded_wallet() {
    use crate::{chain::probes::source_uses_excluded_skill, optimizer::ammo::refill};
    let Some(c) = game::real_catalog() else {
        return;
    };
    let mut p = fresh();
    p.set_item_statistic("MelvorBase:SmithingItemGained", "MelvorBase:StoneSword", 1.);
    p.set_item_statistic("MelvorBase:CookingItemGained", "MelvorBase:Shrimp", 10.);
    p.set_skill_level("MelvorBase:Ranged", 65);
    p.set_skill_level("MelvorBase:Slayer", 60);
    p.slayer_master_statistics
        .entry("MelvorBase:SlayerMasterTasksCompleted".into())
        .or_default()
        .insert("MelvorBase:Telbran".into(), 15.);
    p.dungeon_statistics
        .entry("MelvorBase:CombatDungeonCompleted".into())
        .or_default()
        .insert("MelvorBase:BlackDragonsLair".into(), 5.);
    let coins = "MelvorBase:SlayerCoins";
    let id = "MelvorBase:DragonBoneArrow";
    let source = "shop:MelvorBase:DragonBoneAmmoSupply";
    let excluded = BTreeSet::from(["MelvorBase:Slayer".to_owned()]);
    p.preferred_sources.insert(id.into(), source.into());
    assert!(matrix::needs_supply_fight(c, &p, id));
    assert!(!refill(c, &p, id, &Default::default()).unwrap().ready);
    assert!(source_uses_excluded_skill(c, &p, &excluded, source));
    assert!(refill(c, &p, id, &excluded).is_none());
    p.owned_pool.set_currency(coins, 80_000);
    assert!(!source_uses_excluded_skill(c, &p, &excluded, source));
    assert!(refill(c, &p, id, &excluded).unwrap().ready);
}

#[test]
fn a_short_geode_stack_pays_for_misses_then_mines_the_balance_directly() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let mut p = fresh();
    let geode = "MelvorBase:Geode";
    let stone = "MelvorBase:Stone";
    p.set_skill_level("MelvorBase:Mining", 70);
    p.set_skill_level("MelvorBase:Woodcutting", 10);
    p.owned_pool.set_bank_quantity(geode, 24);
    let runner = SimRunner::new(c.clone().into(), fresh());
    let token = SimJobToken::new();
    let req = request(p, "MelvorBase:Crafting", 47);
    let ctx = Context {
        runner: &runner,
        req: &req,
        token: &token,
        plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
    };
    let order = BTreeMap::from([(stone.into(), 250)]);
    let mut partial = false;
    let mut full = false;
    for seed in 1..=16 {
        let mut path = Path::new(&req);
        ctx.procure(&mut path, &order, seed).unwrap();
        let steps = &path.ledger.steps;
        let first = &steps[0].step;
        assert_eq!(first.activity_id, "openable:MelvorBase:Geode");
        assert!(first.actions <= 24);
        assert_eq!(first.inputs[geode], first.actions);
        assert_eq!(first.outputs["MelvorBase:GeodeDust"], first.actions * 10);
        let opened = first.outputs.get(stone).copied().unwrap_or_default();
        if opened < 250 {
            assert_eq!(first.actions, 24);
            assert_eq!(steps.len(), 2);
            assert_eq!(steps[1].step.activity_id, stone);
            assert_eq!(steps[1].step.outputs[stone], 250 - opened);
            partial = true;
        } else {
            assert_eq!(steps.len(), 1);
            full = true;
        }
        assert!(path.ledger.profile.owned_pool.bank_quantity(stone) >= 250);
    }
    assert!(partial && full);

    let mut pinned = Path::new(&req);
    pinned.ledger.profile.preferred_sources.insert(
        stone.into(),
        "gather:MelvorBase:Mining:MelvorBase:Stone".into(),
    );
    ctx.procure(&mut pinned, &order, 1).unwrap();
    assert_eq!(pinned.ledger.steps.len(), 1);
    assert_eq!(pinned.ledger.steps[0].step.activity_id, stone);
}

#[test]
fn banked_geodes_can_beat_a_nearby_mining_unlock() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let mut p = fresh();
    for (skill, level) in [("Mining", 10), ("Woodcutting", 5), ("Crafting", 12)] {
        p.set_skill_progress(
            format!("MelvorBase:{skill}"),
            level,
            crate::skills::standard_xp_for_level(level),
        );
    }
    let geode = "MelvorBase:Geode";
    let gem = "MelvorBase:UncutTopaz";
    p.owned_pool.set_bank_quantity(geode, 200);
    let runner = SimRunner::new(c.clone().into(), fresh());
    let token = SimJobToken::new();
    let req = request(p, "MelvorBase:Crafting", 15);
    let ctx = Context {
        runner: &runner,
        req: &req,
        token: &token,
        plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
    };
    let mut path = Path::new(&req);
    ctx.procure(&mut path, &BTreeMap::from([(gem.into(), 1)]), 43)
        .unwrap();
    assert!(path.ledger.profile.owned_pool.bank_quantity(gem) >= 1);
    assert!(path.ledger.profile.owned_pool.bank_quantity(geode) < 200);
    assert_eq!(path.ledger.profile.skill_level("MelvorBase:Mining"), 10);
    assert!(path.ready() < 0.01);
    // A partial draw is not evidence that mining more containers is
    // efficient. Misses and partials must use the nearby reliable vein.
    let mut hit = false;
    let mut miss = false;
    for seed in 1..=30 {
        let mut paid = Path::new(&req);
        paid.ledger.profile.owned_pool.set_bank_quantity(geode, 25);
        ctx.procure(&mut paid, &BTreeMap::from([(gem.into(), 2)]), seed)
            .unwrap();
        assert!(paid.ledger.profile.owned_pool.bank_quantity(gem) >= 2);
        assert!(!paid.ledger.profile.preferred_sources.contains_key(geode));
        assert!(paid.ready() < 0.5, "{seed} took {}h", paid.ready());
        hit |= paid.ledger.profile.skill_level("MelvorBase:Mining") == 10;
        miss |= paid.ledger.profile.skill_level("MelvorBase:Mining") >= 12;
    }
    assert!(hit && miss);

    // With too few packs to cover the order, both zero and partial
    // payouts must lead to the same absolute target after unlocking.
    let mut saw_empty = false;
    let mut saw_partial = false;
    for seed in 1..=32 {
        let mut paid = Path::new(&req);
        paid.ledger.profile.owned_pool.set_bank_quantity(geode, 5);
        ctx.procure(&mut paid, &BTreeMap::from([(gem.into(), 8)]), seed)
            .unwrap();
        let first = &paid.ledger.steps[0].step;
        let made = first.outputs.get(gem).copied().unwrap_or_default();
        assert_eq!(first.inputs[geode], first.actions);
        assert_eq!(first.outputs["MelvorBase:GeodeDust"], first.actions * 10);
        if made < 8 {
            assert_eq!(first.actions, 5);
            assert!(paid.ledger.profile.skill_level("MelvorBase:Mining") >= 12);
            saw_empty |= made == 0;
            saw_partial |= made > 0;
        }
        assert!(paid.ledger.profile.owned_pool.bank_quantity(gem) >= 8);
        if saw_empty && saw_partial {
            break;
        }
    }
    assert!(saw_empty && saw_partial);
}

#[test]
fn a_shop_exchange_checks_the_unfunded_material_against_exclusions() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let mut p = fresh();
    p.set_skill_level("MelvorBase:Mining", 2);
    p.set_skill_level("MelvorBase:Smithing", 80);
    let excluded = BTreeSet::from(["MelvorBase:Smithing".to_owned()]);
    let item = "MelvorBase:MoltenGlass";
    let source = "shop:MelvorBase:PackofVials1";
    let producer = c
        .acquisition_index
        .sources_for_item(item, &p, false)
        .into_iter()
        .find(|s| s.source_id.starts_with("recipe:MelvorBase:Smithing:"))
        .expect("the catalog exposes a glass recipe");
    p.preferred_sources.insert(item.into(), producer.source_id);
    p.owned_pool.set_bank_quantity(item, 1);
    assert!(crate::chain::probes::source_uses_excluded_skill(
        c, &p, &excluded, source
    ));
    p.owned_pool.set_bank_quantity(item, 2);
    assert!(!crate::chain::probes::source_uses_excluded_skill(
        c, &p, &excluded, source
    ));
}

#[test]
fn duplicate_potion_variants_do_not_occupy_the_entire_prerequisite_search() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let runner = SimRunner::new(c.clone().into(), fresh());
    let token = SimJobToken::new();
    let sid = "MelvorBase:Herblore";
    let mut req = request(fresh(), sid, 50);
    let mut path = {
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &token,
            plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
        };
        ctx.open_skill(&Path::new(&req), sid).unwrap()
    };
    req.excluded_skills =
        BTreeSet::from(["MelvorBase:Hunting".into(), "MelvorBase:Farming".into()]);
    let ctx = Context {
        runner: &runner,
        req: &req,
        token: &token,
        plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
    };
    let p = &mut path.ledger.profile;
    p.set_skill_progress(sid, 45, crate::skills::standard_xp_for_level(45));
    for id in [
        "MelvorBase:Ash",
        "MelvorBase:PenrilHerb",
        "MelvorBase:EmptyVial",
    ] {
        p.owned_pool.set_bank_quantity(id, 500);
    }
    // Even when a trade or a combat drop might normally supply them, neither
    // of the alternative prerequisites may use unselected sources here.
    for group in ["Farming", "Hunting"] {
        let r = &c.herblore_recipes[&format!("MelvorBase:{group}PotionP1A")];
        for ingredient in &r.ingredients.items {
            if p.owned_pool.bank_quantity(&ingredient.item_id) == 0 {
                p.preferred_sources
                    .insert(ingredient.item_id.clone(), "missing".into());
            }
        }
    }
    let goals = [
        "FarmingPotionP2A",
        "FarmingPotionP2B",
        "HuntingPotionP2A",
        "HuntingPotionP2B",
        "FiremakingPotionP2A",
    ]
    .map(|id| serde_json::json!({"Recipe": format!("MelvorBase:{id}")}));
    let (recipe, planned) = ctx
        .brew_history(&path, &goals.iter().collect::<Vec<_>>())
        .unwrap()
        .unwrap();
    assert_eq!(recipe, "MelvorBase:FiremakingPotionP2A");
    let replay =
        crate::planner::search::run_ops(&ctx, &path, &planned.ops[path.ops.len()..], 78).unwrap();
    assert!(
        replay.ledger.profile.item_statistic(
            "MelvorBase:HerbloreItemGained",
            "MelvorBase:FiremakingPotionP1A"
        ) >= 125.
    );
}

#[test]
fn independent_supplies_overlap_after_planting_and_charge_each_input_once() {
    let Some(c) = game::real_catalog() else {
        return;
    };
    let mut p = fresh();
    p.set_item_statistic(
        "MelvorBase:WoodcuttingItemGained",
        "MelvorBase:BirdNest",
        1.,
    );
    p.set_item_statistic("MelvorBase:BankItemFound", "MelvorBase:PotatoSeed", 3.);
    p.set_skill_progress(
        "MelvorBase:Farming",
        5,
        crate::skills::standard_xp_for_level(5),
    );
    p.farming.unlocked_plots.insert("MelvorBase:Herb1".into());
    p.farming.default_water_plots = false;
    let seed = "MelvorBase:PenrilHerbSeed";
    let herb = "MelvorBase:PenrilHerb";
    let log = "MelvorBase:NormalLog";
    p.owned_pool.set_bank_quantity(seed, 2);
    p.owned_pool.set_bank_quantity(herb, 7);
    p.owned_pool.set_bank_quantity(log, 3);
    p.set_skill_progress(
        "MelvorBase:Woodcutting",
        2,
        crate::skills::standard_xp_for_level(2),
    );
    p.set_skill_progress(
        "MelvorBase:Mining",
        2,
        crate::skills::standard_xp_for_level(2),
    );
    let runner = SimRunner::new(c.clone().into(), fresh());
    let token = SimJobToken::new();
    let req = request(p, "MelvorBase:Herblore", 45);
    let ctx = Context {
        runner: &runner,
        req: &req,
        token: &token,
        plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
    };
    for n in [1200, 3600] {
        let mut paid = Path::new(&req);
        ctx.procure(
            &mut paid,
            &BTreeMap::from([(log.into(), n + 3), (herb.into(), 87)]),
            42,
        )
        .unwrap();
        let ledger = &paid.ledger;
        let timers = ledger
            .steps
            .iter()
            .map(|s| (&s.step.label, s.start_hours, s.finish_hours))
            .collect::<Vec<_>>();
        assert_eq!(timers.len(), 2, "{timers:?}");
        assert_eq!(timers[0].1, 0.);
        assert_eq!(timers[1].1, 0., "{timers:?}");
        assert!((timers[0].2 - 2.).abs() < 1e-6, "{timers:?}");
        assert!((timers[1].2 - n as f64 / 1200.).abs() < 1e-6, "{timers:?}");
        assert_eq!(ledger.elapsed_hours, timers[0].2.max(timers[1].2));
        assert_eq!(
            crate::planner::setup_span(&ledger.steps),
            ledger.elapsed_hours
        );
        assert_eq!(ledger.profile.owned_pool.bank_quantity(seed), 0);
        assert_eq!(ledger.profile.owned_pool.bank_quantity(herb), 87);
        assert_eq!(ledger.profile.owned_pool.bank_quantity(log), n + 3);
        assert_eq!(
            ledger
                .profile
                .item_statistic("MelvorBase:FarmingItemGained", herb),
            80.
        );
    }

    // Stone is both a direct request and a component of the swords.
    // Mining neither requires the crop nor supplies its seeds.
    let mut paid = Path::new(&req);
    let stone = "MelvorBase:Stone";
    let swords = "MelvorBase:StoneSword";
    ctx.procure(
        &mut paid,
        &BTreeMap::from([(herb.into(), 87), (stone.into(), 100), (swords.into(), 50)]),
        42,
    )
    .unwrap();
    let ledger = &paid.ledger;
    let timers: Vec<_> = ledger
        .steps
        .iter()
        .map(|step| (&step.step.label, step.start_hours, step.finish_hours))
        .collect();
    assert!((ledger.elapsed_hours - 2.).abs() < 1e-6, "{timers:?}");
    assert_eq!(timers.len(), 3, "gather common inputs once: {timers:?}");
    assert_eq!(timers[0].1, 0.);
    assert_eq!(timers[1].1, 0.);
    assert_eq!(ledger.profile.owned_pool.bank_quantity(swords), 50);
    assert_eq!(ledger.profile.owned_pool.bank_quantity(stone), 100);
    assert_eq!(ledger.profile.owned_pool.bank_quantity(herb), 87);
    assert_eq!(ledger.profile.owned_pool.bank_quantity(seed), 0);
}

#[test]
fn brew_history_restocks_only_the_missing_bottles_in_guide_and_rank_orders() {
    use crate::planner::{Buffer, supplies::Batch};
    use crate::skills::{SkillActionTarget, StopCondition};
    let Some(c) = game::real_catalog() else {
        return;
    };
    let runner = SimRunner::new(c.clone().into(), fresh());
    let token = SimJobToken::new();
    let sid = "MelvorBase:Herblore";
    let potion = "MelvorBase:MiningPotionP1A";
    let stat = "MelvorBase:HerbloreItemGained";
    let first = request(fresh(), sid, 50);
    let opener = Context {
        runner: &runner,
        req: &first,
        token: &token,
        plans: Plans::for_guide(&first.goal, &token, &first.excluded_skills),
    };
    let mut p = opener
        .open_skill(&Path::new(&first), sid)
        .unwrap()
        .ledger
        .profile;
    p.set_skill_progress(sid, 30, crate::skills::standard_xp_for_level(30));
    p.set_skill_progress(
        "MelvorBase:Mining",
        42,
        crate::skills::standard_xp_for_level(42),
    );
    p.set_item_statistic(stat, potion, 730.);
    for (id, n) in [("EmptyVial", 2), ("PenrilHerb", 2), ("Clay", 1)] {
        p.owned_pool
            .set_bank_quantity(format!("MelvorBase:{id}"), n);
    }
    // The first order covers one batch. A holdout may spend an
    // ingredient which the pilot preserved. Only Clay needs a refill.
    let batch = Batch {
        target: SkillActionTarget::Herblore {
            recipe_id: potion.into(),
        },
        setup: p.loadout_for_skill(sid),
        stop: StopCondition::TargetItemQty {
            item_id: potion.into(),
            quantity: 750,
        },
        label: "Mining P1 prerequisite".into(),
        item_statistic: Some(stat.into()),
        mastery: None,
        guard_hours: Some(8.),
        buffer: Some(Buffer {
            label: "Short pilot".into(),
            mean: Default::default(),
            recommended: BTreeMap::from([("MelvorBase:Clay".into(), 1)]),
            covered: 1,
            trials: 1,
            extra_hours: 0.,
            mean_hours: 0.,
            prepared_hours: 0.,
        }),
    };
    for rank in [false, true] {
        let mut req = request(p.clone(), sid, 50);
        if rank {
            req.goal = Goal::Mastery {
                skill_id: sid.into(),
                rank_id: None,
                min_thieving_success_chance: None,
            };
        }
        let ctx = Context {
            runner: &runner,
            req: &req,
            token: &token,
            plans: Plans::for_guide(&req.goal, &token, &req.excluded_skills),
        };
        let mut paid = Path::new(&req);
        ctx.skill(&mut paid, &batch, 42).unwrap();
        let ledger = &paid.ledger;
        assert_eq!(ledger.profile.item_statistic(stat, potion), 750.);
        let brews = ledger
            .steps
            .iter()
            .filter(|s| s.step.skill_id == sid)
            .map(|s| s.step.actions)
            .collect::<Vec<_>>();
        assert_eq!(brews, vec![1, 1]);
        assert!(
            ledger
                .steps
                .iter()
                .any(|s| s.step.skill_id == "MelvorBase:Mining" && s.step.actions > 0)
        );
        assert_eq!(
            ledger
                .profile
                .owned_pool
                .bank_quantity("MelvorBase:EmptyVial"),
            0
        );
    }
}
