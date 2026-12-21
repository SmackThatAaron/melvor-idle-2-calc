//! Differential oracle comparing production `mi2-sim` formula functions 1-to-1
//! against ground-truth JSON vectors emitted directly from `GamesByMalcs.Melvor2.dll`
//! via `scripts/dll-oracle.sh`.

use serde::Deserialize;

use mi2_sim::combat::{
    compute_attack_interval_ms, compute_crit_chance, compute_crit_multiplier,
    compute_darkness_penalty, compute_final_max_hit, compute_min_hit,
    compute_modified_combat_level, compute_prayer_base_xp, compute_resistance,
    compute_slayer_base_xp_per_kill, compute_slayer_coins_per_kill,
    compute_slayer_max_task_length, compute_slayer_min_task_length, modify_accuracy_rating,
    modify_evasion_rating, modify_power_rating, modify_protection_rating, modify_spawn_interval_ms,
};
use mi2_sim::passive::{compute_farming_qty_adjustment, compute_farming_regrows};
use mi2_sim::skills::{
    agility_technique_level_from_xp, agility_technique_xp_for_level, compute_cooking_proficiency,
    compute_cooking_success_chance, compute_fishing_interval_ms,
    compute_herblore_total_interval_ms, compute_hunting_interval_ms,
    compute_hunting_tracking_steps, compute_thieving_stealth, compute_thieving_success_chance,
    hunting_journal_level_from_xp, hunting_journal_xp_for_level, standard_level_from_xp,
    standard_xp_for_level,
};
use mi2_sim::stats::{
    AutoEatConfig, TICK_INTERVAL_MS, compute_base_xp_modified, compute_max_hitpoints,
};

const FLOAT_TOL: f64 = 1e-9;

#[derive(Deserialize)]
struct OraclePayload {
    modify_max_hit: Vec<MaxHitCase>,
    compute_min_hit: Vec<MinHitCase>,
    modify_max_hitpoints: Vec<BaseFlatPctIntCase>,
    modify_attack_interval: Vec<BaseFlatPctFloatCase>,
    modify_accuracy_rating: Vec<AccCase>,
    modify_evasion_rating: Vec<EvaCase>,
    compute_darkness_penalty: Vec<DarkCase>,
    compute_crit_chance: Vec<FlatFloatCase>,
    compute_crit_multiplier: Vec<FlatFloatCase>,
    compute_auto_eat_healing: Vec<AutoEatCase>,
    compute_resistance: Vec<ResistCase>,
    modify_spawn_interval: Vec<BasePctFlatIntCase>,
    thieving_stealth: Vec<LevelFlatPctFloatCase>,
    thieving_success: Vec<PercStealthCase>,
    cooking_proficiency: Vec<LevelFlatFloatCase>,
    cooking_success: Vec<ProfDiffCase>,
    fishing_interval: Vec<BaseFlatPctFloatCase>,
    hunting_interval: Vec<BaseFlatPctFloatCase>,
    hunting_tracking_steps: Vec<BaseFlatIntCase>,
    modify_base_xp: Vec<BaseFlatPctFloatF64Case>,
    slayer_base_xp: Vec<SlayerXpCase>,
    prayer_base_xp: Vec<PrayerXpCase>,
    farming_regrows: Vec<BaseFlatIntCase>,
    modify_power_rating: Vec<BaseFlatPctIntCase>,
    modify_protection_rating: Vec<BaseFlatPctIntCase>,
    compute_modified_level: Vec<BaseFlatIntCase>,
    farming_qty_adjustment: Vec<FarmQtyAdjCase>,
    herblore_total_interval: Vec<HerbloreIntCase>,
    standard_xp_table: XpTableSuite,
    agility_technique_xp_table: XpTableSuite,
    hunting_journal_xp_table: XpTableSuite,
    slayer_reward_currency: Vec<SlayerRewardCase>,
    slayer_min_task_length: Vec<SlayerMinLenCase>,
    slayer_max_task_length: Vec<SlayerMaxLenCase>,
}

#[derive(Debug, Deserialize)]
struct XpThresholdCase {
    level: u32,
    expected: f64,
}
#[derive(Debug, Deserialize)]
struct XpLevelCase {
    xp: f64,
    expected: u32,
}
#[derive(Debug, Deserialize)]
struct XpTableSuite {
    thresholds: Vec<XpThresholdCase>,
    levels: Vec<XpLevelCase>,
}
#[derive(Debug, Deserialize)]
struct SlayerRewardCase {
    hp: i64,
    pct: f64,
    flat: f64,
    expected: u64,
}
#[derive(Debug, Deserialize)]
struct SlayerMinLenCase {
    base_len: i64,
    pct: f64,
    expected: i64,
}
#[derive(Debug, Deserialize)]
struct SlayerMaxLenCase {
    base_len: i64,
    slayer_level: i64,
    pct: f64,
    expected: i64,
}

#[derive(Debug, Deserialize)]
struct FarmQtyAdjCase {
    disease_value: f64,
    disease_prot: f64,
    pest_value: f64,
    pest_prot: f64,
    expected: f64,
}
#[derive(Debug, Deserialize)]
struct HerbloreIntCase {
    prep: f64,
    heat: f64,
    stir: f64,
    bottle: f64,
    expected: f64,
}

#[derive(Debug, Deserialize)]
struct MaxHitCase {
    base_val: i64,
    flat: f64,
    pct: f64,
    tri: f64,
    expected: i64,
}
#[derive(Debug, Deserialize)]
struct MinHitCase {
    max_hit: i64,
    flat: f64,
    ratio: f64,
    expected: i64,
}
#[derive(Debug, Deserialize)]
struct BaseFlatPctIntCase {
    base_val: i64,
    flat: f64,
    pct: f64,
    expected: i64,
}
#[derive(Debug, Deserialize)]
struct BaseFlatPctFloatCase {
    base_val: f64,
    flat: f64,
    pct: f64,
    expected: f64,
}
#[derive(Debug, Deserialize)]
struct BasePctFlatIntCase {
    base_val: f64,
    pct: f64,
    flat: f64,
    expected: i64,
}
#[derive(Debug, Deserialize)]
struct BaseFlatPctFloatF64Case {
    base_val: f64,
    flat: f64,
    pct: f64,
    expected: f64,
}
#[derive(Debug, Deserialize)]
struct AccCase {
    base_val: i64,
    pct: f64,
    darkness: i64,
    expected: i64,
}
#[derive(Debug, Deserialize)]
struct EvaCase {
    base_val: i64,
    flat: f64,
    pct: f64,
    darkness: i64,
    expected: i64,
}
#[derive(Debug, Deserialize)]
struct DarkCase {
    area: i64,
    flat: f64,
    pct: f64,
    light: f64,
    expected: i64,
}
#[derive(Debug, Deserialize)]
struct FlatFloatCase {
    flat: f64,
    expected: f64,
}
#[derive(Debug, Deserialize)]
struct AutoEatCase {
    healing: f64,
    efficiency: f64,
    expected: i64,
}
#[derive(Debug, Deserialize)]
struct ResistCase {
    atk: i64,
    def: i64,
    flat: f64,
    pct: f64,
    tri: f64,
    expected: f64,
}
#[derive(Debug, Deserialize)]
struct LevelFlatPctFloatCase {
    level: u32,
    flat: f64,
    pct: f64,
    expected: f64,
}
#[derive(Debug, Deserialize)]
struct PercStealthCase {
    perception: f64,
    stealth: f64,
    expected: f64,
}
#[derive(Debug, Deserialize)]
struct LevelFlatFloatCase {
    level: u32,
    flat: f64,
    expected: f64,
}
#[derive(Debug, Deserialize)]
struct ProfDiffCase {
    proficiency: f64,
    difficulty: f64,
    expected: f64,
}
#[derive(Debug, Deserialize)]
struct BaseFlatIntCase {
    base_val: f64,
    flat: f64,
    expected: i64,
}
#[derive(Debug, Deserialize)]
struct SlayerXpCase {
    hp: i64,
    expected: f64,
}
#[derive(Debug, Deserialize)]
struct PrayerXpCase {
    dmg: i64,
    cost: i64,
    expected: f64,
}

fn check_suite<T: std::fmt::Debug>(
    name: &'static str,
    cases: &[T],
    mut eq: impl FnMut(&T) -> Result<(), String>,
    summary: &mut Vec<(&'static str, usize, usize, Vec<String>)>,
) {
    let mut passed = 0usize;
    let mut fails = Vec::new();
    for (idx, c) in cases.iter().enumerate() {
        match eq(c) {
            Ok(()) => passed += 1,
            Err(msg) => {
                if fails.len() < 3 {
                    fails.push(format!("  [{idx}] {c:?} -> {msg}"));
                }
            }
        }
    }
    summary.push((name, passed, cases.len(), fails));
}

#[test]
#[ignore = "run via scripts/dll-oracle.sh with installed Melvor Idle 2 DLL"]
fn mi2_sim_matches_live_dll_formulas() {
    let path = std::env::var("MI2_DLL_ORACLE_JSON")
        .expect("set MI2_DLL_ORACLE_JSON (or run scripts/dll-oracle.sh)");
    let raw = std::fs::read_to_string(&path).expect("read MI2_DLL_ORACLE_JSON");
    let p: OraclePayload = serde_json::from_str(&raw).expect("parse oracle JSON");

    let mut summary = Vec::new();

    check_suite(
        "modify_max_hit",
        &p.modify_max_hit,
        |c| {
            let got = compute_final_max_hit(c.base_val, c.flat, c.pct, c.tri);
            if got == c.expected {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "compute_min_hit",
        &p.compute_min_hit,
        |c| {
            let got = compute_min_hit(c.max_hit, c.flat, c.ratio);
            if got == c.expected {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "modify_max_hitpoints",
        &p.modify_max_hitpoints,
        |c| {
            let got = compute_max_hitpoints(c.base_val, c.flat, c.pct);
            if got == c.expected {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "modify_attack_interval",
        &p.modify_attack_interval,
        |c| {
            let got = compute_attack_interval_ms(c.base_val as i64, c.flat, c.pct);
            if (got - c.expected).abs() <= FLOAT_TOL {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "modify_accuracy_rating",
        &p.modify_accuracy_rating,
        |c| {
            let got = modify_accuracy_rating(c.base_val, c.pct, c.darkness);
            if got == c.expected {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "modify_evasion_rating",
        &p.modify_evasion_rating,
        |c| {
            let got = modify_evasion_rating(c.base_val, c.flat, c.pct, c.darkness);
            if got == c.expected {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "compute_darkness_penalty",
        &p.compute_darkness_penalty,
        |c| {
            let got = compute_darkness_penalty(c.area, c.flat, c.pct, c.light);
            if got == c.expected {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "compute_crit_chance",
        &p.compute_crit_chance,
        |c| {
            let got = compute_crit_chance(c.flat);
            if (got - c.expected).abs() <= FLOAT_TOL {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "compute_crit_multiplier",
        &p.compute_crit_multiplier,
        |c| {
            let got = compute_crit_multiplier(c.flat);
            if (got - c.expected).abs() <= FLOAT_TOL {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "compute_auto_eat_healing",
        &p.compute_auto_eat_healing,
        |c| {
            let cfg = AutoEatConfig {
                max_hp: 100.0,
                threshold_fraction: 0.25,
                limit_fraction: 1.0,
                efficiency: c.efficiency,
                food_healing: c.healing,
                food_preservation_chance: 0.0,
                infinite_food: false,
            };
            let got = cfg.auto_eat_healing() as i64;
            if got == c.expected {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "compute_resistance",
        &p.compute_resistance,
        |c| {
            let got = compute_resistance(c.atk, c.def, c.flat, c.pct, c.tri);
            if (got - c.expected).abs() <= FLOAT_TOL {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "modify_spawn_interval",
        &p.modify_spawn_interval,
        |c| {
            let got = modify_spawn_interval_ms(c.base_val, c.flat, c.pct) as i64;
            if got == c.expected {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "thieving_stealth",
        &p.thieving_stealth,
        |c| {
            let got = compute_thieving_stealth(c.level, c.flat, c.pct);
            if (got - c.expected).abs() <= FLOAT_TOL {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "thieving_success",
        &p.thieving_success,
        |c| {
            let got = compute_thieving_success_chance(c.perception, c.stealth);
            if (got - c.expected).abs() <= FLOAT_TOL {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "cooking_proficiency",
        &p.cooking_proficiency,
        |c| {
            let got = compute_cooking_proficiency(c.level, c.flat);
            if (got - c.expected).abs() <= FLOAT_TOL {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "cooking_success",
        &p.cooking_success,
        |c| {
            let got = compute_cooking_success_chance(c.proficiency, c.difficulty);
            if (got - c.expected).abs() <= FLOAT_TOL {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "fishing_interval",
        &p.fishing_interval,
        |c| {
            let got = compute_fishing_interval_ms(c.base_val, c.flat, c.pct);
            let want = c.expected.max(TICK_INTERVAL_MS);
            if (got - want).abs() <= FLOAT_TOL {
                Ok(())
            } else {
                Err(format!("got {got}, expected {want} (raw {})", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "hunting_interval",
        &p.hunting_interval,
        |c| {
            let got = compute_hunting_interval_ms(c.base_val, c.flat, c.pct);
            let want = c.expected.max(TICK_INTERVAL_MS);
            if (got - want).abs() <= FLOAT_TOL {
                Ok(())
            } else {
                Err(format!("got {got}, expected {want} (raw {})", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "hunting_tracking_steps",
        &p.hunting_tracking_steps,
        |c| {
            let got = compute_hunting_tracking_steps(c.base_val, c.flat);
            let want = c.expected.max(1);
            if got == want {
                Ok(())
            } else {
                Err(format!("got {got}, expected {want} (raw {})", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "modify_base_xp",
        &p.modify_base_xp,
        |c| {
            let got = compute_base_xp_modified(c.base_val, c.flat, c.pct);
            if (got - c.expected).abs() <= FLOAT_TOL {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "slayer_base_xp",
        &p.slayer_base_xp,
        |c| {
            let got = compute_slayer_base_xp_per_kill(c.hp);
            if (got - c.expected).abs() <= FLOAT_TOL {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "prayer_base_xp",
        &p.prayer_base_xp,
        |c| {
            let got = compute_prayer_base_xp(c.dmg, c.cost);
            if (got - c.expected).abs() <= FLOAT_TOL {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "farming_regrows",
        &p.farming_regrows,
        |c| {
            let got = i64::from(compute_farming_regrows(c.base_val as i64, c.flat));
            if got == c.expected {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "modify_power_rating",
        &p.modify_power_rating,
        |c| {
            let got = modify_power_rating(c.base_val as f64, c.flat, c.pct);
            if got == c.expected {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "modify_protection_rating",
        &p.modify_protection_rating,
        |c| {
            let got = modify_protection_rating(c.base_val as f64, c.flat, c.pct);
            if got == c.expected {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "compute_modified_level",
        &p.compute_modified_level,
        |c| {
            let got = compute_modified_combat_level(c.base_val as i64, c.flat);
            if got == c.expected {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "farming_qty_adjustment",
        &p.farming_qty_adjustment,
        |c| {
            let got = compute_farming_qty_adjustment(
                c.disease_value,
                c.disease_prot,
                c.pest_value,
                c.pest_prot,
            );
            if (got - c.expected).abs() <= FLOAT_TOL {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "herblore_total_interval",
        &p.herblore_total_interval,
        |c| {
            let got = compute_herblore_total_interval_ms(c.prep, c.heat, c.stir, c.bottle);
            if (got - c.expected).abs() <= FLOAT_TOL {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    for (name, suite, xp_fn, lvl_fn) in [
        (
            "standard_xp_table",
            &p.standard_xp_table,
            standard_xp_for_level as fn(u32) -> f64,
            (|xp| standard_level_from_xp(xp, 1000)) as fn(f64) -> u32,
        ),
        (
            "agility_technique_xp_table",
            &p.agility_technique_xp_table,
            agility_technique_xp_for_level as fn(u32) -> f64,
            (|xp| agility_technique_level_from_xp(xp, 1000)) as fn(f64) -> u32,
        ),
        (
            "hunting_journal_xp_table",
            &p.hunting_journal_xp_table,
            hunting_journal_xp_for_level as fn(u32) -> f64,
            (|xp| hunting_journal_level_from_xp(xp, 1000)) as fn(f64) -> u32,
        ),
    ] {
        let mut passed = 0usize;
        let total = suite.thresholds.len() + suite.levels.len();
        let mut fails = Vec::new();
        for (idx, c) in suite.thresholds.iter().enumerate() {
            let got = xp_fn(c.level);
            if (got - c.expected).abs() <= FLOAT_TOL {
                passed += 1;
            } else if fails.len() < 3 {
                fails.push(format!("  [thr {idx}] {c:?} -> got {got}"));
            }
        }
        for (idx, c) in suite.levels.iter().enumerate() {
            let got = lvl_fn(c.xp);
            if got == c.expected {
                passed += 1;
            } else if fails.len() < 3 {
                fails.push(format!("  [lvl {idx}] {c:?} -> got {got}"));
            }
        }
        summary.push((name, passed, total, fails));
    }
    check_suite(
        "slayer_reward_currency",
        &p.slayer_reward_currency,
        |c| {
            let got = compute_slayer_coins_per_kill(c.hp, c.pct, c.flat);
            if got == c.expected {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "slayer_min_task_length",
        &p.slayer_min_task_length,
        |c| {
            let got = compute_slayer_min_task_length(c.base_len, c.pct);
            if got == c.expected {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );
    check_suite(
        "slayer_max_task_length",
        &p.slayer_max_task_length,
        |c| {
            let got = compute_slayer_max_task_length(c.base_len, c.slayer_level, c.pct);
            if got == c.expected {
                Ok(())
            } else {
                Err(format!("got {got}, expected {}", c.expected))
            }
        },
        &mut summary,
    );

    eprintln!("=== Live DLL Formula Oracle ({} suites) ===", summary.len());
    let mut failed_suites = Vec::new();
    for (name, passed, total, fails) in &summary {
        let status = if *passed == *total { "OK" } else { "MISMATCH" };
        eprintln!("  [{status:8}] {name:26} {passed:>3}/{total}");
        for f in fails {
            eprintln!("{f}");
        }
        if *passed != *total {
            failed_suites.push(*name);
        }
    }

    assert!(
        failed_suites.is_empty(),
        "Live DLL oracle mismatches in {} suite(s): {failed_suites:?}",
        failed_suites.len()
    );
}
