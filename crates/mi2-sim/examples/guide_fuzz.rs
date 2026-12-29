//! Real-catalog randomized fuzzer for the Leveling Guide engine (`Goal::Guide`).
//!
//! Exercises the LIVE Melvor Idle 2 catalog across diverse randomized characters
//! (fresh level-1 accounts, random mid/late-game accounts, mutated live saves,
//! random skill subsets, random target levels, random GP/bank/exclusions, and
//! adversarial consumable loadouts) and checks hard honesty, legality, and
//! no-stall invariants on every single seed.
//!
//! Usage:
//!   cargo run --release -p mi2-sim --example guide_fuzz -- [options]
//!
//! Options:
//!   --cases N        Number of randomized fuzz cases (default: 24)
//!   --seed S         Base RNG seed in decimal (default: 20261223)
//!   --save PATH      Optional real `.sav` to include mutated variants of
//!   --max-skills K   Max skills per randomized goal (default: 5; pass 25 for full-account fuzz)
//!   --verbose        Show planner warnings and the paid steps for each replay
//!   --check-blocks   Replay stalled restricted cases with only the sampled exclusions removed
//!   --no-fail-fast   Run all cases and summarize failures instead of stopping at first failure

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Instant;

use mi2_data::GameCatalog;
use mi2_data::profile::{ConsumableSlotConfig, DepletionMode, PlayerProfile};
use mi2_sim::planner::guide::plan_guide_with_callbacks;
use mi2_sim::planner::{Goal, PlannerRequest};
use mi2_sim::runner::{SimJobToken, SimRunner};

const GOLD: &str = "MelvorBase:GoldPieces";
const COMBAT: &str = "MelvorBase:Combat";
const COMBAT_SKILLS: [&str; 8] = [
    "MelvorBase:Attack",
    "MelvorBase:Strength",
    "MelvorBase:Defence",
    "MelvorBase:Hitpoints",
    "MelvorBase:Ranged",
    "MelvorBase:Magic",
    "MelvorBase:Prayer",
    "MelvorBase:Slayer",
];

struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn gen_range(&mut self, lo: u64, hi_excl: u64) -> u64 {
        if hi_excl <= lo {
            return lo;
        }
        lo + (self.next_u64() % (hi_excl - lo))
    }

    fn gen_bool(&mut self, num: u64, den: u64) -> bool {
        self.gen_range(0, den) < num
    }
}

fn pick_non_combat_skills(catalog: &GameCatalog) -> Vec<String> {
    catalog
        .skills
        .keys()
        .filter(|s| s.as_str() != COMBAT)
        .cloned()
        .collect()
}

fn set_level(p: &mut PlayerProfile, sid: &str, level: u32) {
    let level = if sid == "MelvorBase:Hitpoints" {
        level.max(10)
    } else {
        level
    };
    p.set_skill_progress(sid, level, mi2_sim::skills::standard_xp_for_level(level));
}

fn init_realistic_starter_base(p: &mut PlayerProfile) {
    // Plots and pens must be unlocked and paid for by the simulated route.
    if p.skill_level("MelvorBase:Hitpoints") < 10 {
        set_level(p, "MelvorBase:Hitpoints", 10);
    }
}

fn mutate_profile(
    catalog: &GameCatalog,
    base_save: Option<&PlayerProfile>,
    rng: &mut SplitMix64,
    all_skills: &[String],
) -> (&'static str, PlayerProfile) {
    let mode = rng.gen_range(0, if base_save.is_some() { 4 } else { 3 });
    match mode {
        // 0: Fresh realistic starter account (HP 10, no plots or pens, 0 GP)
        0 => {
            let mut p = PlayerProfile::default();
            init_realistic_starter_base(&mut p);
            ("fresh-starter", p)
        }
        // 1: Random mid-game account (levels 10..70, random GP)
        1 => {
            let mut p = PlayerProfile::default();
            for sid in all_skills {
                let lvl = rng.gen_range(1, 75) as u32;
                set_level(&mut p, sid, lvl);
            }
            init_realistic_starter_base(&mut p);
            let gp = if rng.gen_bool(1, 3) {
                0
            } else {
                rng.gen_range(100, 500_000) as i64
            };
            p.owned_pool.set_currency(GOLD, gp);
            ("random-mid", p)
        }
        // 2: Adversarial loadout account (depleted potions / food / charge gloves in saved loadouts)
        2 => {
            let mut p = PlayerProfile::default();
            for sid in all_skills {
                let lvl = rng.gen_range(20, 85) as u32;
                set_level(&mut p, sid, lvl);
            }
            init_realistic_starter_base(&mut p);
            p.owned_pool
                .set_currency(GOLD, rng.gen_range(0, 100_000) as i64);
            // Inject a consumable potion with 0 stock into Combat & Mining loadouts!
            if let Some(pot) = catalog.items.values().find(|it| {
                it.capabilities
                    .toolbelt
                    .as_ref()
                    .is_some_and(|tb| !tb.consumes_on.is_empty())
            }) {
                for sk in [COMBAT, "MelvorBase:Mining", "MelvorBase:Herblore"] {
                    let lo = p.skill_loadouts.entry(sk.into()).or_default();
                    lo.potion = Some(ConsumableSlotConfig::new(
                        pot.id.clone(),
                        DepletionMode::Deplete,
                    ));
                }
            }
            ("adversarial-loadout", p)
        }
        // 3: Mutated real save (perturb levels, optionally zero GP or wipe bank)
        _ => {
            let mut p = base_save.unwrap().clone();
            if rng.gen_bool(1, 2) {
                for sid in all_skills {
                    let cur = p.skill_level(sid);
                    let delta = rng.gen_range(0, 21) as i32 - 10;
                    let next = (cur as i32 + delta).clamp(1, 95) as u32;
                    set_level(&mut p, sid, next);
                }
            }
            if rng.gen_bool(1, 3) {
                p.owned_pool.set_currency(GOLD, 0);
            }
            ("mutated-save", p)
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cases: usize = args
        .windows(2)
        .find(|w| w[0] == "--cases")
        .and_then(|w| w[1].parse().ok())
        .unwrap_or(24);
    let base_seed: u64 = args
        .windows(2)
        .find(|w| w[0] == "--seed")
        .and_then(|w| w[1].parse().ok())
        .unwrap_or(2026_1223);
    let max_skills: usize = args
        .windows(2)
        .find(|w| w[0] == "--max-skills")
        .and_then(|w| w[1].parse().ok())
        .unwrap_or(5);
    let save_path = args
        .windows(2)
        .find(|w| w[0] == "--save")
        .map(|w| w[1].clone());
    let verbose = args.iter().any(|a| a == "--verbose");
    let check_blocks = args.iter().any(|a| a == "--check-blocks");
    let fail_fast = !args.iter().any(|a| a == "--no-fail-fast");

    let t0 = Instant::now();
    let catalog = if let Some(base_path) = std::env::var_os("MI2_BASE_JSON")
        && std::path::Path::new(&base_path).is_file()
    {
        let path = std::path::PathBuf::from(base_path);
        let json = std::fs::read_to_string(&path).expect("read MI2_BASE_JSON");
        let po = path
            .parent()
            .map(|d| d.join("en_GB.po"))
            .filter(|p| p.is_file())
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_default();
        Arc::new(
            mi2_data::load_catalog_from_str(&json, &po, Default::default())
                .expect("load catalog from MI2_BASE_JSON"),
        )
    } else {
        let install = mi2_pck::steam::detect_melvor_install(None)
            .expect("Local Melvor Idle 2 Steam install or MI2_BASE_JSON required for guide_fuzz");
        let tmp = tempfile::tempdir().expect("tempdir");
        let bundle =
            mi2_pck::extract_game_bundle(&install, tmp.path()).expect("extract game bundle");
        Arc::new(mi2_data::load_catalog(&bundle).expect("load catalog"))
    };
    let base_save = save_path.as_deref().map(|p| {
        mi2_save::import_save_file(std::path::Path::new(p), &catalog)
            .expect("import --save")
            .profile
    });
    let all_skills = pick_non_combat_skills(&catalog);

    println!(
        "guide_fuzz: loaded live catalog ({} skills, {} items) in {:.2}s | cases={} seed={} max_skills={}",
        catalog.skills.len(),
        catalog.items.len(),
        t0.elapsed().as_secs_f64(),
        cases,
        base_seed,
        max_skills,
    );

    let mut passed = 0usize;
    let mut stalled = 0usize;
    let mut restricted = 0usize;
    let mut invariant_failures = 0usize;
    let mut failure_notes: Vec<String> = Vec::new();

    for idx in 0..cases {
        let case_seed = base_seed.wrapping_add((idx as u64).wrapping_mul(0x9E37_79B9));
        let mut rng = SplitMix64::new(case_seed);
        let (kind, mut profile) =
            mutate_profile(&catalog, base_save.as_ref(), &mut rng, &all_skills);

        // Pick a sentinel high-value item in bank to guarantee starting bank is NEVER liquidated.
        let sentinel_item = catalog
            .items
            .values()
            .filter(|it| {
                it.sells_for.quantity >= 100 && profile.owned_pool.bank_quantity(&it.id) == 0
            })
            .max_by_key(|it| it.sells_for.quantity)
            .map(|it| it.id.clone());
        if let Some(ref sid) = sentinel_item {
            profile.owned_pool.set_bank_quantity(sid, 3);
        }

        // Choose random skill subset
        let k = rng.gen_range(1, (max_skills as u64).min(all_skills.len() as u64) + 1) as usize;
        let mut targets = BTreeMap::new();
        for _ in 0..k {
            let sid = &all_skills[rng.gen_range(0, all_skills.len() as u64) as usize];
            let cur = profile.skill_level(sid);
            let target = match rng.gen_range(0, 4) {
                0 => (cur + rng.gen_range(5, 20) as u32).min(99),
                1 => (cur + rng.gen_range(15, 45) as u32).min(99),
                2 => 99,
                _ => rng.gen_range(cur.min(98) as u64 + 1, 100) as u32,
            };
            targets.insert(sid.clone(), target.min(99));
        }

        // Occasionally exclude 1-2 non-target skills (never exclude Combat if any combat skill targeted)
        let targets_combat = targets.keys().any(|s| COMBAT_SKILLS.contains(&s.as_str()));
        let mut excluded = BTreeSet::new();
        if rng.gen_bool(1, 4) {
            for _ in 0..rng.gen_range(1, 3) {
                let cand = &all_skills[rng.gen_range(0, all_skills.len() as u64) as usize];
                if !targets.contains_key(cand)
                    && !(targets_combat && COMBAT_SKILLS.contains(&cand.as_str()))
                {
                    excluded.insert(cand.clone());
                }
            }
            if !targets_combat && rng.gen_bool(1, 2) {
                excluded.insert(COMBAT.to_string());
            }
        }

        let allow_sell_surplus = rng.gen_bool(3, 4);
        let use_bank_stock = rng.gen_bool(3, 4);
        let max_upgrades = rng.gen_range(0, 5) as usize;
        let setup_hours = rng.gen_range(0, 12) as f64;
        let deep = rng.gen_bool(1, 2);

        let short_targets: Vec<String> = targets
            .iter()
            .map(|(s, t)| {
                format!(
                    "{}:{}->{}",
                    s.split(':').next_back().unwrap_or(s),
                    profile.skill_level(s),
                    t
                )
            })
            .collect();
        let short_excl: Vec<String> = excluded
            .iter()
            .map(|s| s.split(':').next_back().unwrap_or(s).to_string())
            .collect();

        let case_t0 = Instant::now();
        let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
        let req = PlannerRequest {
            profile: profile.clone(),
            goal: Goal::Guide {
                targets: targets.clone(),
                mastery_targets: BTreeMap::new(),
                max_all_masteries: false,
                allow_sell_surplus,
                use_bank_stock,
            },
            max_upgrades,
            setup_hours,
            excluded_skills: excluded.clone(),
            deep,
        };

        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            plan_guide_with_callbacks(&runner, &req, &SimJobToken::new(), |_| {}, |_| {})
        }));

        let elapsed = case_t0.elapsed().as_secs_f64();
        let mut case_errors: Vec<String> = Vec::new();
        let mut case_stalled: Vec<String> = Vec::new();

        match res {
            Err(_) => {
                case_errors.push("PANIC inside plan_guide_with_callbacks".into());
            }
            Ok(Err(e)) => {
                case_errors.push(format!("Engine returned Err: {e}"));
            }
            Ok(Ok(report)) => {
                if verbose {
                    eprintln!(
                        "seed={case_seed} targets={targets:?} warnings={:?} rejected={:?}",
                        report.warnings, report.rejected
                    );
                }
                let Some(guide) = report.guide else {
                    invariant_failures += 1;
                    failure_notes.push(format!(
                        "case={} seed={case_seed} targets={short_targets:?} missing report.guide",
                        idx + 1
                    ));
                    if fail_fast {
                        break;
                    }
                    continue;
                };
                let active_targets: BTreeMap<String, u32> = targets
                    .iter()
                    .filter(|(s, t)| profile.skill_level(s) < **t)
                    .map(|(k, &v)| (k.clone(), v))
                    .collect();

                if let Some(fastest) = guide.fastest {
                    let route = &fastest.route;
                    if route.completed > route.trials {
                        case_errors.push(format!(
                            "More completed replays than trials ({}/{})",
                            route.completed, route.trials
                        ));
                    }
                    for warning in &route.warnings {
                        if warning.starts_with("No combat supply estimate")
                            && warning.contains("invalid schedule")
                        {
                            case_errors.push(warning.clone());
                        }
                    }
                    if verbose {
                        eprintln!(
                            "   completed {}/{} modeled_hours={:.3} active_hours={:.3} passive_hours={:.3} warnings={:?}",
                            route.completed,
                            route.trials,
                            fastest.total_hours,
                            fastest.active_hours,
                            fastest.passive_hours,
                            route.warnings
                        );
                        for s in &route.steps {
                            eprintln!(
                                "   {:.3}..{:.3} {} × {} spent={:?} xp={:?}",
                                s.start_hours,
                                s.finish_hours,
                                s.step.label,
                                s.step.actions,
                                s.step.inputs,
                                s.step.xp_by_skill
                            );
                        }
                    }
                    if !fastest.total_hours.is_finite() || fastest.total_hours < 0.0 {
                        case_errors.push(format!(
                            "Non-finite/negative total_hours={}",
                            fastest.total_hours
                        ));
                    }
                    if !fastest.active_hours.is_finite() || fastest.active_hours < 0.0 {
                        case_errors.push(format!(
                            "Non-finite/negative active_hours={}",
                            fastest.active_hours
                        ));
                    }
                    if !fastest.passive_hours.is_finite() || fastest.passive_hours < 0.0 {
                        case_errors.push(format!(
                            "Non-finite/negative passive_hours={}",
                            fastest.passive_hours
                        ));
                    }

                    for step in &route.steps {
                        if !step.start_hours.is_finite()
                            || !step.finish_hours.is_finite()
                            || step.finish_hours + 1e-5 < step.start_hours
                        {
                            case_errors.push(format!(
                                "Non-monotonic step {:?}: {}..{}",
                                step.step.label, step.start_hours, step.finish_hours
                            ));
                            break;
                        }
                        if excluded.contains(&step.step.skill_id)
                            || (excluded.contains(COMBAT)
                                && (step.step.skill_id == COMBAT
                                    || COMBAT_SKILLS.contains(&step.step.skill_id.as_str())))
                        {
                            case_errors.push(format!(
                                "Executed excluded skill {} in step {:?}",
                                step.step.skill_id, step.step.label
                            ));
                            break;
                        }
                        if step.step.activity_id == "sell:surplus"
                            && let Some(ref sent) = sentinel_item
                            && step.step.inputs.contains_key(sent)
                        {
                            case_errors
                                .push(format!("Liquidated starting bank sentinel item {sent}!"));
                            break;
                        }
                    }

                    for (sid, &t) in &active_targets {
                        let fin = route.final_levels.get(sid).copied().unwrap_or(1);
                        if fin < t {
                            let sname = sid.split(':').next_back().unwrap_or(sid);
                            case_stalled.push(format!("{sname}:{fin}/{t}"));
                        }
                    }

                    if route.completed > 0 && !case_stalled.is_empty() {
                        case_errors.push(format!(
                            "HONESTY VIOLATION: completed={}/{} while stalled={:?}",
                            route.completed, route.trials, case_stalled
                        ));
                    }
                } else if !active_targets.is_empty() {
                    case_stalled.push("fastest=None".into());
                }
            }
        }

        // A random exclusion can be entirely unrelated to a stall. Keep
        // the exact profile, goals, bank policy and upgrade budget. Start
        // a fresh job so the control cannot read the restricted caches.
        if check_blocks
            && !case_stalled.is_empty()
            && !excluded.is_empty()
            && case_errors.is_empty()
        {
            let control = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let runner = SimRunner::new(Arc::clone(&catalog), profile.clone());
                let mut unrestricted = req.clone();
                unrestricted.excluded_skills.clear();
                let report = plan_guide_with_callbacks(
                    &runner,
                    &unrestricted,
                    &SimJobToken::new(),
                    |_| {},
                    |_| {},
                )
                .map_err(|err| err.to_string())?;
                let fastest = report
                    .guide
                    .and_then(|g| g.fastest)
                    .ok_or("missing guide")?;
                let route = fastest.route;
                if route.completed == 0
                    || targets.iter().any(|(id, &goal)| {
                        profile.skill_level(id) < goal
                            && route.final_levels.get(id).copied().unwrap_or(1) < goal
                    })
                {
                    return Err("unmet targets".to_owned());
                }
                Ok((route.completed, route.trials))
            }));
            match control {
                Ok(Ok((completed, trials))) => eprintln!(
                    "   Control seed={case_seed} without exclusions completed {completed}/{trials}"
                ),
                Ok(Err(reason)) => {
                    case_errors.push(format!("Also stalled without exclusions ({reason})"))
                }
                Err(_) => case_errors.push("Control panicked without exclusions".to_owned()),
            }
        }
        if (!case_errors.is_empty() || !case_stalled.is_empty()) && save_path.is_none() {
            eprintln!(
                "   Reproduce with guide_fuzz --seed {case_seed} --cases 1 --max-skills {max_skills} --check-blocks --verbose"
            );
        }

        let status = if !case_errors.is_empty() {
            invariant_failures += 1;
            "FAIL"
        } else if !case_stalled.is_empty() && excluded.is_empty() {
            stalled += 1;
            "STALL"
        } else if !case_stalled.is_empty() {
            restricted += 1;
            "BLOCK"
        } else {
            passed += 1;
            "OK"
        };

        println!(
            "[{:02}/{}] {:5} seed={} {:19} ({:.1}s) sell={} bank={} upg={} excl={:?} targets={:?}{}{}",
            idx + 1,
            cases,
            status,
            case_seed,
            kind,
            elapsed,
            allow_sell_surplus as u8,
            use_bank_stock as u8,
            max_upgrades,
            short_excl,
            short_targets,
            if case_stalled.is_empty() {
                String::new()
            } else {
                format!(" STALLED={case_stalled:?}")
            },
            if case_errors.is_empty() {
                String::new()
            } else {
                format!(" ERRORS={case_errors:?}")
            }
        );

        if status != "OK" && status != "BLOCK" {
            failure_notes.push(format!(
                "case={} seed={} kind={} targets={:?} excl={:?} stalled={:?} errors={:?}",
                idx + 1,
                case_seed,
                kind,
                short_targets,
                short_excl,
                case_stalled,
                case_errors
            ));
            if fail_fast && !case_errors.is_empty() {
                break;
            }
        }
    }

    println!(
        "\n=== guide_fuzz summary ({:.1}s) ===",
        t0.elapsed().as_secs_f64()
    );
    println!(
        "Passed: {passed}/{cases} | Invariant Failures: {invariant_failures} | Unexcluded Stalls: {stalled} | Incomplete with exclusions: {restricted}"
    );
    if !failure_notes.is_empty() {
        println!("\nIssues found:");
        for note in &failure_notes {
            println!("  - {note}");
        }
        std::process::exit(1);
    }
}
