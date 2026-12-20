//! Smoke-test the handoff between Rankings and the calculator at matched depth.
//! All checks use one in-memory character. Print only method IDs on failure.
use mi2_data::profile::PlayerProfile;
use mi2_sim::chain::{CalcMode, ChainRequest, ChainTarget, ObjectiveMetric};
use mi2_sim::runner::{RankingSimOptions, SimJobToken, SimRunner, SkillRankingRow};
use rayon::prelude::*;

fn request(profile: &PlayerProfile, row: &SkillRankingRow, trials: usize) -> ChainRequest {
    let settings = row.calculator_settings.as_ref().expect("missing quote");
    let mut req = ChainRequest::new(profile.clone(), row.target.clone());
    req.target_skill_id = Some(row.skill_id.clone());
    req.mode = settings.mode.clone();
    req.objective = settings.objective;
    req.denominator = settings.denominator;
    req.progression_mode = Some(settings.progression_mode);
    req.afk_schedule = Some(settings.afk_schedule.clone());
    req.steady_state_hours = settings.steady_state_hours;
    req.preview_locked = settings.preview_locked;
    req.fund_gp = settings.fund_gp;
    req.use_bank_for_submaterials = settings.use_bank_for_submaterials;
    if let (Some(key), Some(gear)) = (&row.loadout_node_key, &row.recommended_loadout) {
        let skill = match row.target {
            ChainTarget::Combat(_) => "MelvorBase:Combat",
            _ => &row.skill_id,
        };
        req.profile
            .skill_loadouts
            .insert(skill.to_owned(), gear.clone());
        req.node_overrides.entry(key.clone()).or_default().loadout = Some(gear.clone());
    }
    req.stage1_trials = trials;
    req.stage2_trials = trials;
    req
}

pub(super) fn trials() -> usize {
    std::env::var("MI2_REOPEN_TRIALS").map_or(4, |s| {
        s.parse::<usize>().expect("invalid trial count").max(4)
    })
}

pub(super) fn compare(runner: &SimRunner, profile: &PlayerProfile, skills: &str) {
    let trials = trials();
    let token = SimJobToken::new();
    use ObjectiveMetric::{EffectiveTargetXpPerHr as Xp, TrueNetGpPerHr as Money};
    let checks: &[_] = match std::env::var("MI2_REOPEN_VARIANT").as_deref() {
        Ok("xp-bank") => &[(Xp, true, false)],
        Ok("xp-locked") => &[(Xp, true, true)],
        Ok("money-gather") => &[(Money, false, false)],
        Ok("money-locked") => &[(Money, true, true)],
        Ok(other) => panic!("Unknown reopen variant {other}"),
        Err(_) => &[(Money, true, false), (Xp, false, false)],
    };
    for &(objective, use_bank_stock, preview_locked) in checks {
        let options = RankingSimOptions {
            trials,
            use_bank_stock,
            preview_locked,
            include_craft_ups: objective == Money,
            ..Default::default()
        };
        for skill in skills.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let id = format!("MelvorBase:{skill}");
            let rows = runner
                .rank_skill_methods_with_config(
                    profile,
                    Some(&id),
                    objective,
                    options,
                    &token,
                    |_| {},
                )
                .unwrap();
            // The fast combat screen uses an analytical encounter preview.
            // Independent reopens use the same worker pool as the rankings.
            let checked = rows
                .par_iter()
                .filter(|row| row.calculator_settings.is_some())
                .map(|row| {
                    let req = request(profile, row, trials);
                    let report = runner.run_chain_two_stage(&req, &token, |_| {}).unwrap();
                    let id = &row.target_id;
                    if matches!(req.mode, CalcMode::SteadyState) {
                        assert_eq!(report.blocked_reason, row.blocked_reason, "{id}");
                    }
                    if row.blocked_reason.is_none() {
                        if let Some(rate) = row.actions_per_hr {
                            let actions = rate * report.denominator_hours;
                            assert!(
                                (actions - report.root.actions_completed).abs() < 1e-6,
                                "{id} actions {actions} vs {}",
                                report.root.actions_completed
                            );
                        }
                        if let Some(stock) = &row.stock_estimate {
                            assert!(
                                (stock.quoted_elapsed_hours - report.wall_clock_hours).abs() < 1e-6,
                                "{id} original quote lost its elapsed time"
                            );
                        }
                        for (metric, displayed, reopened) in [
                            ("active hours", row.active_hours, report.active_hours),
                            (
                                "passive hours",
                                row.passive_wall_hours,
                                report.passive_wall_hours,
                            ),
                            (
                                "net GP/h",
                                row.true_net_gp_per_hr,
                                report.true_net_gp_per_hr,
                            ),
                            (
                                "target XP/h",
                                row.effective_target_xp_per_hr,
                                report.effective_target_xp_per_hr,
                            ),
                        ] {
                            assert!(
                                (displayed - reopened).abs() < 1e-6,
                                "{id} {metric} {displayed} vs {reopened}"
                            );
                        }
                    } else {
                        assert_ne!(
                            report.goal_completed_trials,
                            Some(trials),
                            "{id} blocked despite completion"
                        );
                    }
                    1usize
                })
                .sum::<usize>();
            eprintln!("Reopened {checked} {skill} quotes at {trials} trials ({objective:?})");
        }
    }
}

/// Exercise overlapping skill filters against an independent cold scan.
/// Compare all serialized fields, including ordering and Best Owned choices.
pub(super) fn reuse(runner: &SimRunner, profile: &PlayerProfile) {
    let options = RankingSimOptions {
        trials: trials(),
        use_bank_stock: true,
        preview_locked: true,
        optimize_owned_gear: true,
        include_craft_ups: true,
        dynamic_leveling: true,
        schedule_aware: false,
        steady_state_hours: 24.,
    };
    let scan = |sim: &SimRunner, skill: &str, label: &str| {
        let start = std::time::Instant::now();
        let rows = sim
            .rank_skill_methods_with_config(
                profile,
                Some(&format!("MelvorBase:{skill}")),
                ObjectiveMetric::TrueNetGpPerHr,
                options,
                &SimJobToken::new(),
                |_| {},
            )
            .unwrap();
        super::benchmark_row(
            skill,
            &format!("{label}-{}", rows.len()),
            start.elapsed(),
            &rows,
        );
        serde_json::to_vec(&rows).unwrap()
    };
    let wood = scan(runner, "Woodcutting", "cold");
    let mining = scan(runner, "Mining", "overlap");
    assert!(
        wood == scan(runner, "Woodcutting", "repeat"),
        "Woodcutting changed after Mining"
    );
    let cold = SimRunner::new(runner.catalog().clone(), profile.clone());
    assert!(
        mining == scan(&cold, "Mining", "cold"),
        "Mining changed after Woodcutting"
    );
}
