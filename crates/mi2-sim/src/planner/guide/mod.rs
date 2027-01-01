//! Tailored multi-skill and full-account Leveling Guide planner.
//!
//! Three-stage hybrid optimizer:
//! 1. Stage 1 (`matrix.rs` + `lp.rs`): builds a synergy-aware piecewise-epoch
//!    activity matrix across all active skills, concurrent passive lanes
//!    (Farming, Ranching, Grain Mill), Combat/Slayer, and instant conversions,
//!    then solves a pure-Rust multi-commodity flow LP (`microlp`) with dual
//!    shadow prices.
//! 2. Stage 2 (`unlocks.rs` + `beam.rs`): discovers & ROI-screens Shop unlocks,
//!    Mastery Guild ranks/bonuses (including incidental task progress), Astrology
//!    nodes, Equipment/Toolbelt/Set bonuses, Quests, Ranching/Farming infra, and
//!    Combat tiers via multi-pass Rayon-parallel beam search (Fastest +
//!    Fewer-Switches branches).
//! 3. Stage 3 (`passive_lane.rs` + `validate.rs`): executes top campaigns on the
//!    real stateful `Ledger` with a concurrent Passive Lane (proactively supplied
//!    by active steps), enforces 0% Combat/Thieving death safety, and runs
//!    Monte Carlo validation trials.

pub(in crate::planner) mod access;
#[cfg(test)]
mod access_tests;
pub(crate) mod beam;
#[cfg(test)]
#[path = "../../../tests/support/real_catalog.rs"]
pub(crate) mod game;
pub mod lp;
pub mod matrix;
pub(crate) mod passive_lane;
pub(crate) mod unlocks;
pub(crate) mod validate;

use std::collections::BTreeMap;
use std::time::Instant;

use serde::{Deserialize, Serialize};

use super::ledger::{PlanStep, TimedStep};
use super::{Comparison, Goal, Phase, PlannerReport, PlannerRequest, Route};
use crate::runner::{SimError, SimJobToken, SimRunner};
use matrix::{ActivityKind, ActivityMatrix, build_activity_matrix, normalize_targets};

/// Progress event streamed to the frontend during a deep leveling-guide crunch.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GuideProgressEvent {
    pub stage: String,
    pub stage_index: usize,
    pub stage_total: usize,
    pub fraction: f64,
    pub detail: String,
    pub elapsed_ms: u64,
}

/// Concrete concurrent passive-lane assignment (Farming / Ranching / Grain Mill)
/// active alongside a macro phase, including supplies needed from the active lane.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PassiveDirective {
    pub lane: String,
    pub activity_id: String,
    pub label: String,
    pub slots: usize,
    /// Absolute start before aggregation. Merged display summaries cover
    /// several disjoint windows and cannot expose one meaningful start.
    #[serde(skip)]
    pub(crate) start_hours: f64,
    pub duration_hours: f64,
    pub supplies_needed: BTreeMap<String, u64>,
    pub expected_outputs: BTreeMap<String, u64>,
    pub expected_xp: f64,
    pub note: String,
}

/// Unlock or upgrade milestone chosen by the campaign optimizer.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UnlockMilestone {
    pub id: String,
    /// `"Shop" | "MasteryGuild" | "Astrology" | "Gear" | "Quest" | "Ranching" | "Farming" | "Combat"`
    pub kind: String,
    pub label: String,
    /// Required access and already-owned changes remain visible in the
    /// timeline, but do not consume an optional upgrade.
    #[serde(default)]
    pub budget_exempt: bool,
    pub affected_skills: Vec<String>,
    pub setup_hours: f64,
    pub saved_hours: f64,
    pub net_hours: f64,
    pub prereq_levels: BTreeMap<String, u32>,
    /// Concrete item IDs associated with this unlock (for live `.sav` re-sync verification).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub check_items: Vec<String>,
}

/// High-level chapter in the phased leveling roadmap, mapping cleanly onto a
/// slice of exact chronological `Route.steps`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct GuidePhase {
    pub id: String,
    pub title: String,
    pub summary: String,
    /// `"Unlock" | "Synergy" | "Training" | "Combat" | "PassiveSupport"`
    pub kind: String,
    pub start_hours: f64,
    pub finish_hours: f64,
    pub duration_hours: f64,
    /// Half-open indices `[active_step_start, active_step_end)` into `strategy.route.steps`.
    pub active_step_start: usize,
    pub active_step_end: usize,
    /// Skill level transitions `(from_level, to_level)` achieved during this phase.
    pub skills_advanced: BTreeMap<String, (u32, u32)>,
    pub target_checkpoints: BTreeMap<String, u32>,
    pub synergies: Vec<String>,
    pub unlocks_gained: Vec<UnlockMilestone>,
    pub passive_directives: Vec<PassiveDirective>,
}

/// Live "What to do next" action card anchored to the first incomplete step of a guide.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct NextActionCard {
    pub phase_id: String,
    pub step_index: usize,
    pub active_label: String,
    pub active_skill_id: String,
    pub active_actions: u64,
    pub active_hours: f64,
    pub next_interaction_hours: f64,
    pub collect_targets: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub collect_required: BTreeMap<String, u64>,
    pub passive_directives: Vec<PassiveDirective>,
    pub upcoming_unlock: Option<String>,
    pub reason: String,
}

/// Complete strategy variant (Fastest or Fewer-Switches / AFK-Friendly).
#[derive(Clone, Debug, Serialize)]
pub struct GuideStrategy {
    pub label: String,
    pub route: Route,
    pub macro_phases: Vec<GuidePhase>,
    pub what_to_do_next: Option<NextActionCard>,
    pub unlock_summary: Vec<UnlockMilestone>,
    pub synergy_highlights: Vec<String>,
    pub passive_summary: Vec<PassiveDirective>,
    pub total_hours: f64,
    pub active_hours: f64,
    pub passive_hours: f64,
    pub is_preview: bool,
    /// Final unlocked Mastery Guild rank IDs per skill after validated replay.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub final_mastery_ranks: BTreeMap<String, Vec<String>>,
}

/// Full Leveling Guide report embedded in `PlannerReport.guide`.
#[derive(Clone, Debug, Serialize)]
pub struct GuideReport {
    pub targets: BTreeMap<String, u32>,
    pub already_complete: BTreeMap<String, u32>,
    /// Pending target Mastery Guild Rank IDs (`skill_id -> rank_id`) requested for this guide.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub mastery_targets: BTreeMap<String, String>,
    /// Target Mastery Guild Rank IDs already unlocked on the starting profile.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub already_complete_masteries: BTreeMap<String, String>,
    pub allow_sell_surplus: bool,
    pub use_bank_stock: bool,
    pub is_preview: bool,
    pub elapsed_ms: u64,
    pub fastest: Option<GuideStrategy>,
    pub fewer_switches: Option<GuideStrategy>,
    pub synergy_highlights: Vec<String>,
    pub unlock_summary: Vec<UnlockMilestone>,
    pub shadow_price_top_items: Vec<(String, f64)>,
}

/// Highest-percent Mastery Guild rank belonging to `skill_id`, if any.
pub(crate) fn highest_mastery_rank_for_skill<'a>(
    catalog: &'a mi2_data::GameCatalog,
    skill_id: &str,
) -> Option<&'a mi2_data::MasteryGuildRank> {
    catalog
        .mastery_guild_ranks
        .values()
        .filter(|r| r.skill_id.as_deref() == Some(skill_id))
        .max_by(|a, b| {
            a.point_percent_required
                .total_cmp(&b.point_percent_required)
                .then_with(|| a.id.cmp(&b.id))
        })
}

/// Resolve requested Mastery Guild targets into `(pending, already_complete)` maps (`skill_id -> rank_id`),
/// strictly honoring `excluded_skills` and catalog ownership.
pub(crate) fn resolve_mastery_targets(
    catalog: &mi2_data::GameCatalog,
    profile: &mi2_data::profile::PlayerProfile,
    raw_targets: &BTreeMap<String, u32>,
    raw_mastery_targets: &BTreeMap<String, String>,
    max_all_masteries: bool,
    excluded_skills: &std::collections::BTreeSet<String>,
) -> (BTreeMap<String, String>, BTreeMap<String, String>) {
    let mut resolved: BTreeMap<String, String> = BTreeMap::new();
    if max_all_masteries {
        let skill_ids: Vec<String> = if raw_targets.is_empty() {
            catalog.skills.keys().cloned().collect()
        } else {
            raw_targets.keys().cloned().collect()
        };
        for sid in skill_ids {
            if crate::planner::upgrades::excludes_training(catalog, excluded_skills, &sid) {
                continue;
            }
            if let Some(rank) = highest_mastery_rank_for_skill(catalog, &sid) {
                resolved.insert(sid, rank.id.clone());
            }
        }
    }
    for (sid, rank_id) in raw_mastery_targets {
        if crate::planner::upgrades::excludes_training(catalog, excluded_skills, sid) {
            continue;
        }
        if catalog
            .mastery_guild_ranks
            .get(rank_id)
            .is_some_and(|r| r.skill_id.as_deref() == Some(sid.as_str()))
        {
            resolved.insert(sid.clone(), rank_id.clone());
        }
    }
    let mut pending = BTreeMap::new();
    let mut complete = BTreeMap::new();
    for (sid, rank_id) in resolved {
        if crate::mastery::owns_rank(catalog, profile, &sid, &rank_id) {
            complete.insert(sid, rank_id);
        } else {
            pending.insert(sid, rank_id);
        }
    }
    (pending, complete)
}

/// Plan a full multi-skill Leveling Guide without progress callbacks.
pub fn plan_guide(
    runner: &SimRunner,
    req: &PlannerRequest,
    token: &SimJobToken,
) -> Result<PlannerReport, SimError> {
    plan_guide_with_callbacks(runner, req, token, |_| {}, |_| {})
}

/// Plan a full multi-skill Leveling Guide, streaming progress updates and an
/// early Pass-0 preview report while deep optimization & validation run.
pub fn plan_guide_with_callbacks<FP, FV>(
    runner: &SimRunner,
    req: &PlannerRequest,
    token: &SimJobToken,
    mut on_progress: FP,
    mut on_preview: FV,
) -> Result<PlannerReport, SimError>
where
    FP: FnMut(GuideProgressEvent) + Send,
    FV: FnMut(&PlannerReport),
{
    let started = Instant::now();
    let catalog = runner.catalog();
    if catalog.skills.is_empty() {
        return Err(SimError::InvalidTarget(
            "Sync the game catalog to generate a leveling guide.".into(),
        ));
    }

    let (raw_targets, raw_mastery_targets, max_all_masteries, allow_sell_surplus, use_bank_stock) =
        match &req.goal {
            Goal::Guide {
                targets,
                mastery_targets,
                max_all_masteries,
                allow_sell_surplus,
                use_bank_stock,
            } => (
                targets.clone(),
                mastery_targets.clone(),
                *max_all_masteries,
                *allow_sell_surplus,
                *use_bank_stock,
            ),
            _ => {
                return Err(SimError::InvalidTarget(
                    "Expected Goal::Guide for leveling guide planner".into(),
                ));
            }
        };

    req.profile
        .afk_schedule
        .validate()
        .map_err(|e| SimError::InvalidSchedule(e.to_string()))?;

    if !req.setup_hours.is_finite() || req.setup_hours < 0.0 {
        return Err(SimError::InvalidTarget(
            "setup_hours must be finite and non-negative".into(),
        ));
    }

    let targets = normalize_targets(catalog, &req.profile, &raw_targets, &req.excluded_skills);
    let (mastery_targets, already_complete_masteries) = resolve_mastery_targets(
        catalog,
        &req.profile,
        &raw_targets,
        &raw_mastery_targets,
        max_all_masteries,
        &req.excluded_skills,
    );
    let mut already_complete = BTreeMap::new();
    let check_set: BTreeMap<String, u32> = if raw_targets.is_empty() {
        catalog
            .skills
            .keys()
            .filter(|id| {
                !crate::planner::upgrades::excludes_training(catalog, &req.excluded_skills, id)
            })
            .map(|id| (id.clone(), mi2_data::requirements::MAX_LIVE_SKILL_LEVEL))
            .collect()
    } else {
        raw_targets
            .into_iter()
            .filter(|(id, _)| {
                !crate::planner::upgrades::excludes_training(catalog, &req.excluded_skills, id)
            })
            .collect()
    };
    for (sid, lvl) in &check_set {
        let cur = req.profile.skill_level(sid);
        if cur >= *lvl && catalog.skills.contains_key(sid) {
            already_complete.insert(sid.clone(), cur);
        }
    }

    if targets.is_empty() && mastery_targets.is_empty() {
        let guide = GuideReport {
            targets,
            already_complete,
            mastery_targets,
            already_complete_masteries,
            allow_sell_surplus,
            use_bank_stock,
            is_preview: false,
            elapsed_ms: started.elapsed().as_millis() as u64,
            fastest: None,
            fewer_switches: None,
            synergy_highlights: vec![],
            unlock_summary: vec![],
            shadow_price_top_items: vec![],
        };
        return Ok(PlannerReport {
            deep: req.deep,
            next: None,
            guide: Some(guide),
            fastest: None,
            fewer_switches: None,
            alternatives: vec![],
            rejected: vec![],
            evaluated: 0,
            validated: 0,
            warnings: vec![],
            combat: vec![],
        });
    }

    // When all targeted skill levels are already reached (`targets.is_empty()`) but Mastery
    // Guild ranks remain (`!mastery_targets.is_empty()`), bypass the LP/beam stages cleanly
    // and compare mastery orders on the funded ledger in validation.
    let mut access_failures = BTreeMap::new();
    let (mut beam_res, shadow_top, beam_max_upgrades) = if targets.is_empty() {
        let empty_matrix = ActivityMatrix {
            target_levels: BTreeMap::new(),
            starting_levels: catalog
                .skills
                .keys()
                .map(|sid| (sid.clone(), req.profile.skill_level(sid)))
                .collect(),
            starting_xp: BTreeMap::new(),
            starting_bank: BTreeMap::new(),
            starting_currencies: BTreeMap::new(),
            item_sell_prices_gp: BTreeMap::new(),
            skill_epochs: BTreeMap::new(),
            columns: vec![],
            passive_lane_slots: BTreeMap::new(),
            passive_bucket_slots: BTreeMap::new(),
            active_schedule_efficiency: 1.0,
            allow_sell_surplus,
            use_bank_stock,
        };
        let empty_lp = lp::LpSolution::default();
        let state = beam::CampaignState {
            setup_budget: Default::default(),
            access: vec![],
            training: vec![],
            profile: req.profile.clone(),
            matrix: empty_matrix,
            overlay: lp::LpOverlay::default(),
            lp: empty_lp,
            unlocks: vec![],
            applied_ids: std::collections::BTreeSet::new(),
        };
        (
            beam::BeamResult {
                fastest: state,
                before_training: Vec::new(),
                fewer_switches: None,
                evaluated_candidates: 0,
                time_limited: false,
            },
            vec![],
            req.max_upgrades,
        )
    } else {
        on_progress(GuideProgressEvent {
            stage: "Building synergy & activity matrix".into(),
            stage_index: 1,
            stage_total: 4,
            fraction: 0.05,
            detail: format!(
                "Probing {} target skills + supporting producers",
                targets.len()
            ),
            elapsed_ms: started.elapsed().as_millis() as u64,
        });

        // An inaccessible skill has no LP columns. Choose and fund its actual
        // prerequisites first. A failed branch cannot spend another goal's bank.
        let mut opening = req.clone();
        opening.profile =
            validate::opening_profile(catalog, &req.profile, use_bank_stock, &req.excluded_skills);
        let ctx = super::Context {
            runner,
            req: &opening,
            token,
            plans: super::ledger::Plans::for_guide(&req.goal, token, &req.excluded_skills),
        };
        let mut access = access::fund_plots(&ctx, &targets)?;
        for skill in targets.keys() {
            if crate::mastery::locked_skill(catalog, &access.ledger.profile, skill).is_some()
                || matches!(
                    skill.as_str(),
                    "MelvorBase:Farming"
                        | "MelvorBase:Ranching"
                        | "MelvorBase:Magic"
                        | "MelvorBase:Ranged"
                )
            {
                match ctx.open_training(&access, skill) {
                    Ok(opened) => access = opened,
                    Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                    Err(err) => {
                        let name = catalog
                            .skills
                            .get(skill)
                            .map_or(skill.as_str(), |s| s.display_name.as_str());
                        let detail = match err {
                            SimError::InvalidTarget(reason) => reason,
                            other => other.to_string(),
                        };
                        let warning = format!("Could not prepare {name}. {detail}");
                        access_failures.insert(skill.clone(), warning);
                    }
                }
            }
        }
        // Any bank left when initial stock is disabled was earned by this pilot.
        if access::has_window(&ctx, &access.ops) {
            match access::replay(&ctx, &access.ops, super::SEED) {
                Ok(opened) => access = opened,
                Err(SimError::Cancelled) => return Err(SimError::Cancelled),
                Err(_) => {}
            }
        }
        let pilot_bank = use_bank_stock || !access.ops.is_empty();
        let matrix = build_activity_matrix(
            runner,
            &access.ledger.profile,
            &targets,
            &req.excluded_skills,
            allow_sell_surplus,
            pilot_bank,
            req.max_upgrades > access.upgrade_count(),
            token,
        )?;

        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }

        on_progress(GuideProgressEvent {
            stage: "Solving global multi-skill flow".into(),
            stage_index: 1,
            stage_total: 4,
            fraction: 0.25,
            detail: format!("Solving LP over {} activity columns", matrix.columns.len()),
            elapsed_ms: started.elapsed().as_millis() as u64,
        });

        let base_lp = lp::solve_macro_lp(&matrix, &lp::LpOverlay::default(), true)
            .map_err(SimError::InvalidTarget)?;

        let mut preview_strategy = strategy_from_lp(
            catalog,
            &matrix,
            &base_lp,
            "Baseline LP Preview".into(),
            access::milestones(&access),
            &access,
            &opening.profile,
        );

        let shadow_top = top_shadow_items(catalog, &base_lp);
        preview_strategy
            .route
            .warnings
            .extend(access_failures.values().cloned());
        let warnings = preview_strategy.route.warnings.clone();

        let preview_guide = GuideReport {
            targets: targets.clone(),
            already_complete: already_complete.clone(),
            mastery_targets: mastery_targets.clone(),
            already_complete_masteries: already_complete_masteries.clone(),
            allow_sell_surplus,
            use_bank_stock,
            is_preview: true,
            elapsed_ms: started.elapsed().as_millis() as u64,
            synergy_highlights: preview_strategy.synergy_highlights.clone(),
            unlock_summary: preview_strategy.unlock_summary.clone(),
            fastest: Some(preview_strategy.clone()),
            fewer_switches: None,
            shadow_price_top_items: shadow_top.clone(),
        };
        let preview_report = PlannerReport {
            deep: req.deep,
            next: None,
            guide: Some(preview_guide),
            fastest: Some(preview_strategy.route.clone()),
            fewer_switches: None,
            alternatives: vec![],
            rejected: vec![],
            evaluated: matrix.columns.len(),
            validated: 0,
            warnings,
            combat: vec![],
        };
        on_preview(&preview_report);

        // Stage 2: Multi-pass unlock & synergy beam search (Shop, Mastery Guild, Astrology,
        // Gear/Synergy Tools, Quests, Farming Plots, Ranching Lands/Enclosures, Combat Kits).
        let beam_max_upgrades = req.max_upgrades.saturating_sub(access.upgrade_count());
        let mut res = beam::run_campaign_beam(
            runner,
            &access.ledger.profile,
            matrix,
            base_lp,
            &req.excluded_skills,
            allow_sell_surplus,
            pilot_bank,
            beam_max_upgrades,
            (req.setup_hours - access.current_setup_hours()).max(0.),
            req.deep,
            started,
            token,
            &mut on_progress,
        )?;
        for state in std::iter::once(&mut res.fastest)
            .chain(res.fewer_switches.iter_mut())
            .chain(res.before_training.iter_mut())
        {
            state.access = access.ops.clone();
            state.matrix.use_bank_stock = use_bank_stock;
        }
        (res, shadow_top, beam_max_upgrades)
    };
    let _ = shadow_top;
    for state in std::iter::once(&mut beam_res.fastest)
        .chain(beam_res.fewer_switches.iter_mut())
        .chain(beam_res.before_training.iter_mut())
    {
        state.setup_budget = access::SetupBudget {
            count: req.max_upgrades,
            hours: req.setup_hours,
        };
    }
    if token.is_cancelled() {
        return Err(SimError::Cancelled);
    }

    on_progress(GuideProgressEvent {
        stage: "Scheduling concurrent passive & active lanes".into(),
        stage_index: 3,
        stage_total: 4,
        fraction: 0.68,
        detail: format!(
            "Best campaign: {:.1}h ({} unlocks) — preparing Ledger replay",
            beam_res.fastest.lp.total_hours,
            beam_res.fastest.unlocks.len()
        ),
        elapsed_ms: started.elapsed().as_millis() as u64,
    });

    // Split the validation range if the AFK plan also needs a replay.
    let split = beam_res.fewer_switches.is_some();
    let mut report_validation = |mut ev: GuideProgressEvent, alternative: bool| {
        if split {
            ev.fraction = 0.72 + if alternative { 0.13 } else { 0. } + (ev.fraction - 0.72) * 0.5;
        }
        on_progress(ev);
    };

    // Stage 3: Exact two-lane stateful Ledger rollout & Monte Carlo validation.
    let (
        mut fastest_strategy,
        mut combat_setups,
        mut final_shadow_top,
        mut pilot_runs,
        mut validated,
    ) = validate::validate_campaign(
        runner,
        &req.profile,
        &beam_res.fastest,
        &beam_res.before_training,
        &req.excluded_skills,
        &mastery_targets,
        "Fastest Leveling Guide".into(),
        req.deep,
        true,
        started,
        token,
        &mut |ev| report_validation(ev, false),
    )?;

    let mut fewer_strategy = if let Some(ref alt_state) = beam_res.fewer_switches {
        match validate::validate_campaign(
            runner,
            &req.profile,
            alt_state,
            &beam_res.before_training,
            &req.excluded_skills,
            &mastery_targets,
            "Fewer Switches / AFK-Friendly".into(),
            req.deep,
            false,
            started,
            token,
            &mut |ev| report_validation(ev, true),
        ) {
            Ok((mut s, alt_setups, alt_shadow, pilots, attempts)) => {
                pilot_runs += pilots;
                validated += attempts;
                // Batch rounding and supply orders can reverse the LP order.
                // Keep each strategy's timeline and combat kit together.
                if s.route.completed > 0 && s.route.fastest_order(&fastest_strategy.route).is_lt() {
                    std::mem::swap(&mut fastest_strategy, &mut s);
                    std::mem::swap(&mut fastest_strategy.label, &mut s.label);
                    std::mem::swap(&mut fastest_strategy.route.label, &mut s.route.label);
                    combat_setups = alt_setups;
                    final_shadow_top = alt_shadow;
                }
                s.route
                    .fewer_switches_than(&fastest_strategy.route)
                    .then_some(s)
            }
            Err(SimError::Cancelled) => return Err(SimError::Cancelled),
            _ => None,
        }
    } else {
        None
    };

    // A failed opening can be repaired by training another target.
    // Only show blockers on routes that still fall short after paid replay.
    for strategy in std::iter::once(&mut fastest_strategy).chain(fewer_strategy.iter_mut()) {
        let route = &mut strategy.route;
        if route.completed == 0 {
            for (skill, message) in &access_failures {
                if route.final_levels.get(skill).copied().unwrap_or_default() < targets[skill] {
                    route.warnings.insert(0, message.clone());
                }
            }
        }
    }
    if beam_res.time_limited {
        fastest_strategy
            .route
            .warnings
            .push(beam_time_limit_warning(
                beam_res.evaluated_candidates,
                beam_max_upgrades,
            ));
    }
    let mut final_warnings = fastest_strategy.route.warnings.clone();
    final_warnings.sort();
    final_warnings.dedup();

    let final_guide = GuideReport {
        targets,
        already_complete,
        mastery_targets,
        already_complete_masteries,
        allow_sell_surplus,
        use_bank_stock,
        is_preview: false,
        elapsed_ms: started.elapsed().as_millis() as u64,
        synergy_highlights: fastest_strategy.synergy_highlights.clone(),
        unlock_summary: fastest_strategy.unlock_summary.clone(),
        fastest: Some(fastest_strategy.clone()),
        fewer_switches: fewer_strategy.clone(),
        shadow_price_top_items: final_shadow_top,
    };

    on_progress(GuideProgressEvent {
        stage: "Complete".into(),
        stage_index: 4,
        stage_total: 4,
        fraction: 1.0,
        detail: format!(
            "Guide replay finished · {}/{} completed · {} comparisons · {} validation runs",
            fastest_strategy.route.completed, fastest_strategy.route.trials, pilot_runs, validated
        ),
        elapsed_ms: started.elapsed().as_millis() as u64,
    });

    let evaluated =
        beam_res.fastest.matrix.columns.len() + beam_res.evaluated_candidates + pilot_runs + 1;

    Ok(PlannerReport {
        deep: req.deep,
        next: None,
        guide: Some(final_guide),
        fastest: Some(fastest_strategy.route),
        fewer_switches: fewer_strategy.map(|f| f.route),
        alternatives: Vec::<Comparison>::new(),
        rejected: vec![],
        evaluated,
        validated,
        warnings: final_warnings,
        combat: combat_setups,
    })
}

fn setup_milestones(phases: &[GuidePhase]) -> impl Iterator<Item = &UnlockMilestone> {
    phases.iter().flat_map(|phase| {
        phase.unlocks_gained.iter().filter(move |m| {
            phase.kind == "Unlock"
                || phase.id == "prerequisites"
                || (phase.kind == "Mastery" && m.kind != "MasteryGuild")
        })
    })
}

fn optional_upgrades(unlocks: &[UnlockMilestone]) -> impl Iterator<Item = &UnlockMilestone> {
    unlocks.iter().filter(|u| !u.budget_exempt)
}

pub(super) fn top_shadow_items(
    catalog: &mi2_data::GameCatalog,
    sol: &lp::LpSolution,
) -> Vec<(String, f64)> {
    let mut rows: Vec<(String, f64)> = sol
        .item_shadow_hours
        .iter()
        .map(|(id, &h)| {
            let name = catalog
                .items
                .get(id)
                .map_or_else(|| id.clone(), |i| i.display_name.clone());
            (name, h)
        })
        .collect();
    rows.sort_by(|a, b| b.1.total_cmp(&a.1));
    rows.truncate(12);
    rows
}

/// Convert an LP solution into an ordered `GuideStrategy` preview.
/// Stage 3 (`validate.rs`) will replace the preview rollout with exact stateful
/// `Ledger` + concurrent `PassiveLaneState` + Monte Carlo replay.
pub(super) fn strategy_from_lp(
    catalog: &mi2_data::GameCatalog,
    matrix: &ActivityMatrix,
    sol: &lp::LpSolution,
    label: String,
    unlock_summary: Vec<UnlockMilestone>,
    access: &super::Path,
    opening: &mi2_data::profile::PlayerProfile,
) -> GuideStrategy {
    let is_preview = true;
    // Separate active steps and concurrent passive directives.
    let mut active_allocs: Vec<(usize, f64)> = Vec::new();
    let mut passive_directives: Vec<PassiveDirective> = Vec::new();

    for &(col_idx, amt) in &sol.column_allocations {
        let col = &matrix.columns[col_idx];
        match col.kind {
            ActivityKind::Active => active_allocs.push((col_idx, amt)),
            ActivityKind::Passive(lane) => {
                let slots = matrix
                    .passive_lane_slots
                    .get(&lane)
                    .copied()
                    .unwrap_or(1.0)
                    .max(1.0);
                let wall_h = amt / slots;
                let supplies_needed = col
                    .inputs_per_unit
                    .iter()
                    .map(|(k, &r)| (k.clone(), (r * amt).ceil() as u64))
                    .filter(|(_, q)| *q > 0)
                    .collect();
                let expected_outputs = col
                    .outputs_per_unit
                    .iter()
                    .map(|(k, &r)| (k.clone(), (r * amt).floor() as u64))
                    .filter(|(_, q)| *q > 0)
                    .collect();
                let expected_xp: f64 = col.xp_per_unit.values().map(|&r| r * amt).sum();
                passive_directives.push(PassiveDirective {
                    lane: lane.as_str().into(),
                    activity_id: col.id.clone(),
                    label: col.label.clone(),
                    slots: slots.round() as usize,
                    start_hours: 0.,
                    duration_hours: wall_h,
                    supplies_needed,
                    expected_outputs,
                    expected_xp,
                    note: format!(
                        "Runs concurrently in {} ({} slot{})",
                        lane.as_str(),
                        slots.round() as usize,
                        if slots.round() as usize == 1 { "" } else { "s" }
                    ),
                });
            }
            ActivityKind::Instant => {}
        }
    }

    // Order active allocations causally: producers (no/few inputs) before consumers,
    // and lower epochs before higher epochs.
    active_allocs.sort_by(|&(a, _), &(b, _)| {
        let ca = &matrix.columns[a];
        let cb = &matrix.columns[b];
        let a_prod = ca.inputs_per_unit.is_empty();
        let b_prod = cb.inputs_per_unit.is_empty();
        b_prod
            .cmp(&a_prod)
            .then_with(|| ca.epoch_idx.cmp(&cb.epoch_idx))
            .then_with(|| ca.min_level_required.cmp(&cb.min_level_required))
            .then_with(|| ca.id.cmp(&cb.id))
    });

    let mut steps = access.ledger.steps.clone();
    let mut phases = access.phases.clone();
    let mut macro_phases: Vec<GuidePhase> = Vec::new();
    if !steps.is_empty() {
        let mut phase = validate::access_phase(catalog, opening, &access.ledger);
        phase.unlocks_gained = access::milestones(access);
        macro_phases.push(phase);
    }
    let mut synergy_highlights: Vec<String> = Vec::new();
    let total_hours = access.ledger.elapsed_hours + sol.total_hours;
    let active_hours = steps.iter().map(|s| s.step.active_hours).sum::<f64>() + sol.active_hours;
    let mut cursor_h = access.ledger.elapsed_hours;
    let mut running_xp = matrix.starting_xp.clone();

    for (idx, (col_idx, hours)) in active_allocs.into_iter().enumerate() {
        let col = &matrix.columns[col_idx];
        let start_h = cursor_h;
        let finish_h = start_h + hours;
        cursor_h = finish_h;

        let outputs: BTreeMap<String, u64> = col
            .outputs_per_unit
            .iter()
            .map(|(k, &r)| (k.clone(), (r * hours).round() as u64))
            .filter(|(_, q)| *q > 0)
            .collect();
        let inputs: BTreeMap<String, u64> = col
            .inputs_per_unit
            .iter()
            .map(|(k, &r)| (k.clone(), (r * hours).ceil() as u64))
            .filter(|(_, q)| *q > 0)
            .collect();
        let xp_by_skill: BTreeMap<String, f64> = col
            .xp_per_unit
            .iter()
            .map(|(k, &r)| (k.clone(), r * hours))
            .filter(|(_, v)| *v > 0.0)
            .collect();

        let mut skills_advanced = BTreeMap::new();
        for (sid, &gain) in &xp_by_skill {
            let before_xp = running_xp.get(sid).copied().unwrap_or(0.0);
            let before_lvl = crate::skills::standard_level_from_xp(
                before_xp,
                mi2_data::requirements::MAX_LIVE_SKILL_LEVEL,
            );
            let after_xp = before_xp + gain;
            let after_lvl = crate::skills::standard_level_from_xp(
                after_xp,
                mi2_data::requirements::MAX_LIVE_SKILL_LEVEL,
            );
            running_xp.insert(sid.clone(), after_xp);
            if after_lvl > before_lvl || gain > 1.0 {
                skills_advanced.insert(sid.clone(), (before_lvl, after_lvl));
            }
        }

        // Detect cross-skill synergies: an active step whose outputs feed ANOTHER skill!
        let mut step_synergies = Vec::new();
        if let Some(tag) = &col.synergy_tag {
            let mut fed_items = Vec::new();
            for (item_id, &qty) in &outputs {
                if sol.consumed_items.get(item_id).copied().unwrap_or(0.0) > 1.0 {
                    let item_name = catalog
                        .items
                        .get(item_id)
                        .map_or(item_id.as_str(), |i| i.display_name.as_str());
                    fed_items.push(format!("~{qty} {item_name}"));
                }
            }
            if fed_items.len() >= 2 || (tag.contains("Essence") && !fed_items.is_empty()) {
                let msg = format!("{}: {} produces {}", col.label, tag, fed_items.join(" + "));
                step_synergies.push(msg.clone());
                if !synergy_highlights.contains(&msg) && synergy_highlights.len() < 8 {
                    synergy_highlights.push(msg);
                }
            }
        }

        let step_idx = steps.len();
        steps.push(PlanStep {
            mastery: None,
            passive_slots: 0,
            step: TimedStep {
                activity_id: col.id.clone(),
                skill_id: col.primary_skill_id.clone().unwrap_or_default(),
                label: col.label.clone(),
                setup_key: col.synergy_tag.clone().unwrap_or_default(),
                active_hours: hours,
                passive_hours: 0.0,
                actions: 0,
                sub_actions: 0,
                inputs,
                outputs,
                currencies_spent: col
                    .currency_net_per_unit
                    .iter()
                    .filter(|&(_, &r)| r < 0.0)
                    .map(|(k, &r)| (k.clone(), (-r * hours).ceil() as u64))
                    .collect(),
                currencies_gained: col
                    .currency_net_per_unit
                    .iter()
                    .filter(|&(_, &r)| r > 0.0)
                    .map(|(k, &r)| (k.clone(), (r * hours).floor() as u64))
                    .collect(),
                xp_by_skill,
                complete: true,
            },
            start_hours: start_h,
            finish_hours: finish_h,
            wait_hours: 0.0,
            next_interaction_hours: finish_h,
            bank_withdrawals: BTreeMap::new(),
            leftovers: BTreeMap::new(),
            required_outputs: BTreeMap::new(),
        });

        phases.push(Phase {
            kind: "Execute",
            label: col.label.clone(),
            start: step_idx,
            end: step_idx + 1,
        });

        macro_phases.push(GuidePhase {
            id: format!("phase-{idx}"),
            title: col.label.clone(),
            summary: format!("{:.1}h active", hours),
            kind: if !step_synergies.is_empty() {
                "Synergy".into()
            } else {
                "Training".into()
            },
            start_hours: start_h,
            finish_hours: finish_h,
            duration_hours: hours,
            active_step_start: step_idx,
            active_step_end: step_idx + 1,
            skills_advanced,
            target_checkpoints: BTreeMap::new(),
            synergies: step_synergies,
            unlocks_gained: vec![],
            passive_directives: if idx == 0 {
                passive_directives.clone()
            } else {
                vec![]
            },
        });
    }

    let final_levels: BTreeMap<String, u32> = running_xp
        .iter()
        .map(|(sid, &xp)| {
            (
                sid.clone(),
                crate::skills::standard_level_from_xp(
                    xp,
                    mi2_data::requirements::MAX_LIVE_SKILL_LEVEL,
                ),
            )
        })
        .collect();

    let what_to_do_next = steps.first().map(|first| NextActionCard {
        phase_id: macro_phases
            .first()
            .map_or_else(|| "phase-0".into(), |p| p.id.clone()),
        step_index: 0,
        active_label: first.step.label.clone(),
        active_skill_id: first.step.skill_id.clone(),
        active_actions: first.step.actions,
        active_hours: first.step.active_hours,
        next_interaction_hours: first.next_interaction_hours,
        collect_targets: first
            .step
            .outputs
            .iter()
            .filter(|(id, _)| sol.consumed_items.get(*id).copied().unwrap_or(0.0) > 1.0)
            .map(|(k, &v)| (k.clone(), v))
            .collect(),
        collect_required: first.required_outputs.clone(),
        passive_directives: if access.ledger.steps.is_empty() {
            passive_directives.clone()
        } else {
            vec![]
        },
        upcoming_unlock: unlock_summary.first().map(|u| u.label.clone()),
        reason: if is_preview {
            "Fast macro preview — deep unlock search & Monte Carlo validation running.".into()
        } else {
            "Optimal opening step across your selected skills and shared supplies.".into()
        },
    });

    let passive_hours = passive_directives
        .iter()
        .map(|d| d.duration_hours)
        .fold(0.0_f64, f64::max);

    let route = Route {
        label: label.clone(),
        hours: total_hours,
        next_interaction_hours: steps
            .first()
            .map_or(total_hours, |s| s.next_interaction_hours),
        wait_hours: (total_hours - active_hours).max(0.0),
        manual_switches: steps.len().saturating_sub(1) as u64,
        check_ins: steps.len() as u64,
        setup_hours: optional_upgrades(&unlock_summary)
            .map(|u| u.setup_hours)
            .sum(),
        upgrade_count: optional_upgrades(&unlock_summary).count(),
        upgrades: optional_upgrades(&unlock_summary)
            .map(|u| u.label.clone())
            .collect(),
        phases,
        steps,
        crafts: vec![],
        warnings: if sol.had_deficit {
            sol.deficits.clone()
        } else {
            vec![]
        },
        buffers: vec![],
        bulk_prep: None,
        completed: 1,
        trials: 1,
        p10: total_hours,
        p90: total_hours,
        final_levels,
    };

    GuideStrategy {
        label,
        route,
        macro_phases,
        what_to_do_next,
        unlock_summary,
        synergy_highlights,
        passive_summary: access::harvests(&access.ledger.steps)
            .chain(passive_directives)
            .collect(),
        total_hours,
        active_hours,
        passive_hours,
        is_preview,
        final_mastery_ranks: BTreeMap::new(),
    }
}

fn beam_time_limit_warning(evaluated_candidates: usize, max_upgrades: usize) -> String {
    match (evaluated_candidates, max_upgrades) {
        (0, 0) => "The search reached its time limit before checking free setup changes and ways to meet missing requirements.".into(),
        (0, _) => "The search reached its time limit before checking setup options. A faster route may be available.".into(),
        (count, 0) => format!(
            "The search reached its time limit after checking {count} options for free setup changes or missing requirements."
        ),
        (count, _) => format!(
            "Upgrade search stopped at its time limit after checking {count} candidates. Some cheaper setups may be missing."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::beam_time_limit_warning;

    #[test]
    fn beam_time_limit_warning_reflects_paid_upgrade_cap_and_progress() {
        let w00 = beam_time_limit_warning(0, 0);
        assert!(w00.contains("free setup changes"));
        assert!(w00.contains("missing requirements"));
        assert!(!w00.contains("Upgrade search"));

        let w04 = beam_time_limit_warning(0, 4);
        assert!(w04.contains("before checking setup options"));

        let w30 = beam_time_limit_warning(3, 0);
        assert!(w30.contains("3 options for free setup changes or missing requirements"));

        let w34 = beam_time_limit_warning(3, 4);
        assert!(
            w34.contains("Upgrade search stopped at its time limit after checking 3 candidates")
        );
    }
}
