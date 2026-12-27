//! Fast standalone CLI benchmark & diagnostic trace harness for the Leveling Guide engine.
//!
//! Usage:
//!   cargo run --release -p mi2-sim --example guide_bench -- [skills...]
//!
//! Examples:
//!   cargo run --release -p mi2-sim --example guide_bench -- all
//!   cargo run --release -p mi2-sim --example guide_bench -- Mining:99 Smithing:99 Runecrafting:99
//!   cargo run --release -p mi2-sim --example guide_bench -- --fresh Mining:60 Smithing:60 Runecrafting:60
//!   cargo run --release -p mi2-sim --example guide_bench -- --fresh --rank=Farming:ApprenticeFarmer
//!   cargo run --release -p mi2-sim --example guide_bench -- --fresh --exclude=Attack Fletching:10
//!   cargo run --release -p mi2-sim --example guide_bench -- --fresh --max-upgrades=4 --setup-hours=10 --rank=Cooking:ApprenticeChef

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

use mi2_data::profile::PlayerProfile;
use mi2_sim::planner::guide::plan_guide_with_callbacks;
use mi2_sim::planner::{Goal, PlannerRequest};
use mi2_sim::runner::{SimJobToken, SimRunner};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let inspect = args.iter().any(|a| a == "--inspect");
    let fresh = args.iter().any(|a| a == "--fresh");
    let no_sell = args.iter().any(|a| a == "--no-sell");
    let no_upgrades = args.iter().any(|a| a == "--no-upgrades");
    let option = |name: &str| args.iter().find_map(|a| a.strip_prefix(name));
    let max_upgrades =
        option("--max-upgrades=").map_or(12, |s| s.parse().expect("Invalid upgrade count"));
    let setup_hours: f64 =
        option("--setup-hours=").map_or(120., |s| s.parse().expect("Invalid setup hours"));
    assert!(
        setup_hours.is_finite() && setup_hours >= 0.,
        "Invalid setup hours"
    );
    let max_all_masteries = args.iter().any(|a| a == "--masteries");
    let save_override = args
        .windows(2)
        .find(|w| w[0] == "--save")
        .map(|w| w[1].clone());
    let json_out = args
        .windows(2)
        .find(|w| w[0] == "--json")
        .map(|w| w[1].clone());

    let t0 = Instant::now();
    let install = mi2_pck::steam::detect_melvor_install(None)
        .expect("Local Melvor Idle 2 Steam install required for guide_bench");
    let tmp = tempfile::tempdir().expect("tempdir");
    let bundle = mi2_pck::extract_game_bundle(&install, tmp.path()).expect("extract game bundle");
    let catalog = mi2_data::load_catalog(&bundle).expect("load catalog");
    eprintln!(
        "Loaded live catalog ({} skills, {} items) in {:.2}s",
        catalog.skills.len(),
        catalog.items.len(),
        t0.elapsed().as_secs_f64()
    );

    if inspect {
        let p = PlayerProfile::default();
        println!("=== Essence / Pickaxe Items ===");
        for it in catalog.items.values() {
            if it.display_name.contains("Pickaxe") || it.display_name.contains("Essence") {
                println!(
                    "  {} ({}) tb={:?} eq={:?}",
                    it.id,
                    it.display_name,
                    it.capabilities
                        .toolbelt
                        .as_ref()
                        .map(|t| (&t.fits_in_slot, &t.requirements)),
                    it.capabilities
                        .equipment
                        .as_ref()
                        .map(|e| (&e.equipment_type, &e.requirements))
                );
            }
        }
        println!("=== Mining Shop Purchases ===");
        for sp in catalog.shop_purchases.values() {
            if sp.display_name.contains("Pickaxe")
                || sp.display_name.contains("Mining")
                || sp.id.contains("Astrology")
                || sp.id.contains("Agility")
                || sp.id.contains("Thieving")
                || sp.id.contains("AutoEat")
            {
                println!(
                    "  {} ({}) limit={} reqs={:?}",
                    sp.id, sp.display_name, sp.default_buy_limit, sp.requirements
                );
            }
        }
        println!("=== First 3 Astrology Constellations ===");
        for c in catalog.astrology_constellations.values().take(3) {
            let st = mi2_data::requirements::evaluate_requirements(
                &catalog.effective_astrology_constellation_requirements(c),
                &p,
                &catalog,
            );
            println!("  {} ({}) unmet={:?}", c.id, c.display_name, st.unmet());
        }
        println!("=== First 3 Agility Courses ===");
        for c in catalog.agility_courses.values().take(3) {
            let st = mi2_data::requirements::evaluate_requirements(&c.requirements, &p, &catalog);
            println!("  {} ({}) unmet={:?}", c.id, c.display_name, st.unmet());
        }
        println!("=== First 3 Thieving Recipes ===");
        for r in catalog.thieving_recipes.values().take(3) {
            let st = mi2_data::requirements::evaluate_requirements(
                &catalog.effective_thieving_recipe_requirements(r),
                &p,
                &catalog,
            );
            println!("  {} ({}) unmet={:?}", r.id, r.display_name, st.unmet());
        }
        println!("=== Skill Unlock Requirements ===");
        for s in catalog.skills.values() {
            if !s.requirements.is_empty() {
                println!("  {} ({}) reqs={:?}", s.id, s.display_name, s.requirements);
            }
        }
        return;
    }

    if args.iter().any(|a| a == "--inspect-econ") {
        let p = PlayerProfile::default();
        println!("=== 1-Ingredient Cooked Foods (sorted by healing desc) ===");
        let mut foods: Vec<_> = catalog
            .cooking_recipes
            .values()
            .filter(|r| r.ingredients.items.len() == 1 && r.ingredients.currencies.is_empty())
            .filter_map(|r| {
                let prod = r.products.first()?;
                let it = catalog.items.get(&prod.item_id)?;
                let heal = it.capabilities.food.as_ref()?.base_healing;
                let raw_id = &r.ingredients.items[0].item_id;
                let srcs: Vec<String> = catalog
                    .acquisition_index
                    .sources_for_item(raw_id, &p, true)
                    .into_iter()
                    .take(2)
                    .map(|s| {
                        format!(
                            "{:?}:{:.2}",
                            s.kind,
                            s.expected_quantity_per_action.unwrap_or(1.0)
                        )
                    })
                    .collect();
                Some((
                    heal,
                    r.id.clone(),
                    it.display_name.clone(),
                    r.base_experience,
                    r.base_interval,
                    raw_id.clone(),
                    srcs,
                ))
            })
            .collect();
        foods.sort_by_key(|a| std::cmp::Reverse(a.0));
        for (heal, rid, name, xp, iv, raw, srcs) in foods.into_iter().take(20) {
            println!(
                "  heal={heal:4} xp={xp:6.1} iv={iv:5.0}ms | {name:22} ({rid}) <- {raw} {srcs:?}"
            );
        }

        println!("\n=== Buryable Bones & Prayer Point Items ===");
        let mut bones: Vec<_> = catalog
            .items
            .values()
            .filter_map(|it| {
                let b = it.capabilities.bury.as_ref()?;
                if b.currency_gain.currency_id != "MelvorBase:PrayerPoints" {
                    return None;
                }
                let srcs: Vec<String> = catalog
                    .acquisition_index
                    .sources_for_item(&it.id, &p, true)
                    .into_iter()
                    .take(3)
                    .map(|s| {
                        format!(
                            "{}({:.2})",
                            s.label,
                            s.expected_quantity_per_action.unwrap_or(1.0)
                        )
                    })
                    .collect();
                Some((
                    b.currency_gain.quantity,
                    it.id.clone(),
                    it.display_name.clone(),
                    srcs,
                ))
            })
            .collect();
        bones.sort_by_key(|a| std::cmp::Reverse(a.0));
        for (pts, id, name, srcs) in bones {
            println!("  +{pts:4} PP | {name:22} ({id}) <- {srcs:?}");
        }

        println!("\n=== Firemaking Prayer Point Recipes ===");
        for fm in catalog.firemaking_recipes.values() {
            if fm.id.contains("Blessed") || fm.display_name.contains("Blessed") {
                println!(
                    "  {} ({}) xp={:.1} iv={:.0}ms reqs={:?}",
                    fm.id, fm.display_name, fm.base_experience, fm.base_interval, fm.requirements
                );
            }
        }

        println!("\n=== Ranching Animals ===");
        let mut animals: Vec<_> = catalog.ranching_animals.values().collect();
        animals.sort_by_key(|a| a.id.clone());
        for a in animals {
            println!("  {} ({}) reqs={:?}", a.id, a.display_name, a.requirements);
        }

        println!("\n=== Magic Spells (top 15 by power) ===");
        let mut spells: Vec<_> = catalog.magic_spells.values().collect();
        spells.sort_by(|a, b| {
            let pa: f64 = a.stats.power_ratings.values().sum();
            let pb: f64 = b.stats.power_ratings.values().sum();
            pb.total_cmp(&pa)
        });
        for sp in spells.into_iter().take(15) {
            let power: f64 = sp.stats.power_ratings.values().sum();
            let runes: Vec<String> = sp
                .rune_costs
                .iter()
                .map(|r| {
                    format!(
                        "{}x{}",
                        r.quantity,
                        r.item_id.split(':').next_back().unwrap_or(&r.item_id)
                    )
                })
                .collect();
            println!(
                "  pwr={power:6.1} | {:24} el={:16} runes={runes:?} reqs={:?}",
                sp.display_name, sp.element, sp.unlock_requirements
            );
        }

        println!("\n=== Prayers (cost & slot) ===");
        let mut prayers: Vec<_> = catalog.prayers.values().collect();
        prayers.sort_by_key(|pr| pr.cost.quantity);
        for pr in prayers {
            println!(
                "  cost={:3} | {:24} slot={} reqs={:?}",
                pr.cost.quantity, pr.display_name, pr.fits_in_slot, pr.unlock_requirements
            );
        }
        return;
    }

    let fresh_profile = || {
        let mut p = PlayerProfile::default();
        p.set_skill_progress(
            "MelvorBase:Hitpoints",
            10,
            mi2_sim::skills::standard_xp_for_level(10),
        );
        p
    };
    let profile = if let Some(ref spath) = save_override {
        eprintln!("Imported read-only save: {spath}");
        mi2_save::import_save_file(std::path::Path::new(spath), &catalog)
            .expect("import explicit save")
            .profile
    } else if fresh {
        fresh_profile()
    } else {
        let saves = mi2_save::discover_local_saves();
        if let Some(save) = saves
            .iter()
            .filter(|s| !s.is_backup)
            .max_by_key(|s| s.modified_epoch_ms)
        {
            eprintln!("Imported read-only save: {}", save.path.display());
            mi2_save::import_save_file(&save.path, &catalog)
                .expect("import save")
                .profile
        } else {
            eprintln!("No local save found; using fresh character profile");
            fresh_profile()
        }
    };

    let mut targets = BTreeMap::new();
    let mut mastery_targets = BTreeMap::new();
    let mut excluded_skills = BTreeSet::new();
    let mut skip_next = false;
    for arg in &args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if arg == "--save" || arg == "--json" {
            skip_next = true;
            continue;
        }
        if let Some(spec) = arg.strip_prefix("--rank=") {
            let (skill, rank) = spec.split_once(':').expect("--rank=Skill:Rank");
            let sid = format!("MelvorBase:{skill}");
            let rid = format!("MelvorBase:{rank}");
            assert!(
                catalog
                    .mastery_guild_ranks
                    .get(&rid)
                    .is_some_and(|r| r.skill_id.as_ref() == Some(&sid)),
                "Unknown rank {spec}"
            );
            targets
                .entry(sid.clone())
                .or_insert_with(|| profile.skill_level(&sid));
            mastery_targets.insert(sid, rid);
            continue;
        }
        if let Some(ids) = arg.strip_prefix("--exclude=") {
            for id in ids.split(',') {
                let sid = format!("MelvorBase:{id}");
                assert!(catalog.skills.contains_key(&sid), "Unknown skill {id}");
                excluded_skills.insert(sid);
            }
            continue;
        }
        if arg.starts_with("--") || arg == "all" {
            continue;
        }
        let (skill, lvl_str) = arg.split_once(':').unwrap_or((arg.as_str(), "99"));
        let skill_id = if skill.contains(':') {
            skill.to_string()
        } else {
            format!("MelvorBase:{skill}")
        };
        let lvl: u32 = lvl_str.parse().unwrap_or(99);
        targets.insert(skill_id, lvl);
    }

    let profile_for_json = profile.clone();
    let runner = SimRunner::new(Arc::new(catalog), profile.clone());
    let req = PlannerRequest {
        profile,
        goal: Goal::Guide {
            targets,
            mastery_targets,
            max_all_masteries,
            allow_sell_surplus: !no_sell,
            use_bank_stock: !args.iter().any(|a| a == "--no-bank"),
        },
        max_upgrades: if no_upgrades { 0 } else { max_upgrades },
        setup_hours: if no_upgrades { 0.0 } else { setup_hours },
        excluded_skills,
        deep: !args.iter().any(|a| a == "--fast"),
    };

    let token = SimJobToken::new();
    let run_start = Instant::now();
    let report = plan_guide_with_callbacks(
        &runner,
        &req,
        &token,
        |ev| {
            eprintln!(
                "[{:6.2}s] ({}/{}) {} — {}",
                ev.elapsed_ms as f64 / 1000.0,
                ev.stage_index,
                ev.stage_total,
                ev.stage,
                ev.detail
            );
        },
        |preview| {
            if let Some(g) = &preview.guide
                && let Some(f) = &g.fastest
            {
                eprintln!(
                    "  >>> PREVIEW READY: {:.2}h total ({:.2}h active, {} phases, {} synergies)",
                    f.total_hours,
                    f.active_hours,
                    f.macro_phases.len(),
                    f.synergy_highlights.len()
                );
            }
        },
    )
    .unwrap_or_else(|e| {
        eprintln!("Guide failed · {e}");
        std::process::exit(1)
    });

    eprintln!(
        "\nFinished in {:.2}s (evaluated={}, validated={})",
        run_start.elapsed().as_secs_f64(),
        report.evaluated,
        report.validated
    );

    if let Some(ref jpath) = json_out {
        let payload = serde_json::json!({
            "character_name": profile_for_json.name,
            "starting_skills": profile_for_json.skills,
            "starting_gp": profile_for_json.owned_pool.currency("MelvorBase:GoldPieces"),
            "owned_shop_count": profile_for_json.shop_purchases.len(),
            "completed_quests": profile_for_json.completed_quests.len(),
            "elapsed_secs": run_start.elapsed().as_secs_f64(),
            "report": report,
        });
        std::fs::write(jpath, serde_json::to_string_pretty(&payload).unwrap())
            .expect("write json output");
        eprintln!("Wrote JSON readout to {jpath}");
    }

    if let Some(guide) = report.guide {
        if !guide.shadow_price_top_items.is_empty() {
            println!("\n=== Top Shadow-Priced Bottleneck Items (hours/unit) ===");
            for (name, h) in &guide.shadow_price_top_items {
                println!("  {name:32} {h:.6} h/unit");
            }
        }
        if let Some(strat) = guide.fastest {
            println!(
                "\n=== FASTEST STRATEGY: {:.2}h total ({:.2}h active, {:.2}h passive, {} switches, {}/{} trials completed) ===",
                strat.total_hours,
                strat.active_hours,
                strat.passive_hours,
                strat.route.manual_switches,
                strat.route.completed,
                strat.route.trials
            );
            println!("Final target levels:");
            for (sid, &tgt) in &guide.targets {
                let got = strat.route.final_levels.get(sid).copied().unwrap_or(1);
                println!("  {sid:32} {got} / {tgt}");
            }
            if !strat.synergy_highlights.is_empty() {
                println!("\nSynergies:");
                for s in &strat.synergy_highlights {
                    println!("  * {s}");
                }
            }
            if !strat.unlock_summary.is_empty() {
                println!("\nPlanned Unlocks & Upgrades:");
                for u in &strat.unlock_summary {
                    println!(
                        "  * [{}] {} (setup {:.2}h, saved {:.2}h, net {:+.2}h)",
                        u.kind, u.label, u.setup_hours, u.saved_hours, u.net_hours
                    );
                }
            }
            if !strat.passive_summary.is_empty() {
                println!("\nConcurrent Passive Lane:");
                for p in &strat.passive_summary {
                    println!(
                        "  * [{}] {} ({} slots, {:.1}h, +{:.0} XP)",
                        p.lane, p.label, p.slots, p.duration_hours, p.expected_xp
                    );
                }
            }
            println!("\nPhases ({}):", strat.macro_phases.len());
            for p in strat.macro_phases.iter().take(25) {
                println!(
                    "  [{:6.1}h -> {:6.1}h] ({:10}) {} — {}",
                    p.start_hours, p.finish_hours, p.kind, p.title, p.summary
                );
            }
        }
        if let Some(fewer) = guide.fewer_switches {
            println!(
                "\n=== FEWER-SWITCHES STRATEGY: {:.2}h total ({} switches) ===",
                fewer.total_hours, fewer.route.manual_switches
            );
        }
        if !report.warnings.is_empty() {
            println!("\nWarnings:");
            for w in &report.warnings {
                println!("  ! {w}");
            }
        }
    }
}
