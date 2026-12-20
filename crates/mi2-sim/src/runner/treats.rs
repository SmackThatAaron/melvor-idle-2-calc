//! A non-stocked treat is an investment. First ask whether the bonus helps
//! even if delivered instantly, then replay the actual order, with its bill.
use super::*;
use crate::chain::ResolvedDagPlan;

pub(super) struct Comparison {
    baseline: Option<(ResolvedDagPlan, Vec<ChainTrialSample>)>,
    pub(super) message: String,
}

fn total(samples: &[ChainTrialSample]) -> f64 {
    samples
        .iter()
        .try_fold(0., |hours, trial| {
            if trial.died || trial.lethal_oneshot_warning || trial.incomplete || trial.xp_goal_unmet
            {
                return None;
            }
            Some(hours + trial.elapsed_hours?)
        })
        .unwrap_or(f64::INFINITY)
}

const STOCK_ONLY: &str = "Used available treats only. No funded refill saved elapsed time including preparation while maintaining the selected rate.";

// Elapsed time is a hard gate even when comparing income. Score the paid
// orders on the same denominator and costs shown in the finished report.
fn score(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    samples: &[ChainTrialSample],
) -> f64 {
    let report = || aggregate_chain_trials(catalog, req, plan, samples, 1);
    match req.objective {
        ObjectiveMetric::TrueNetGpPerHr => report().true_net_gp_per_hr,
        ObjectiveMetric::EffectiveTargetXpPerHr => report().effective_target_xp_per_hr,
        ObjectiveMetric::TotalXpPerHr => report().total_combined_xp_per_hr,
        ObjectiveMetric::FastestTime | ObjectiveMetric::BestAfkSchedule => -total(samples),
    }
}

fn funded(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    trials: &[ChainTrialSample],
    token: &SimJobToken,
) -> bool {
    req.fund_gp
        || trials.iter().all(|s| {
            crate::planner::ledger::passive_supply_hours(catalog, plan, s, token).is_some()
        })
}

impl Comparison {
    fn message(base: &[ChainTrialSample], paid: &[ChainTrialSample]) -> String {
        format!(
            "Getting extra treats saved about {:.1} minutes including preparation, compared with using only available treats.",
            (total(base) - total(paid)) * 60. / base.len() as f64,
        )
    }

    pub(super) fn verify(
        &mut self,
        runner: &SimRunner,
        req: &ChainRequest,
        token: &SimJobToken,
        plan: &mut ResolvedDagPlan,
        samples: &mut Vec<ChainTrialSample>,
    ) -> Result<(), SimError> {
        let Some((stock_plan, mut stock)) = self.baseline.take() else {
            return Ok(());
        };
        let checked = stock.len();
        runner.run_trial_range_chunked(
            req,
            &stock_plan,
            stock.len()..samples.len(),
            stage2_chunk_size(),
            token,
            &mut stock,
            None,
        )?;
        if total(samples) + 1e-9 < total(&stock)
            && funded(&runner.catalog, req, plan, &samples[checked..], token)
            && score(&runner.catalog, req, plan, samples)
                >= score(&runner.catalog, req, &stock_plan, &stock)
        {
            self.message = Self::message(&stock, samples);
        } else {
            self.message = STOCK_ONLY.into();
            *plan = stock_plan;
            *samples = stock;
        }
        Ok(())
    }
}

impl SimRunner {
    pub(super) fn compare_treats(
        &self,
        req: &ChainRequest,
        token: &SimJobToken,
        probes: &ProbeBook,
        plan: &mut ResolvedDagPlan,
        samples: &mut Vec<ChainTrialSample>,
    ) -> Result<Option<Comparison>, SimError> {
        if req.preview_locked
            || !matches!(
                req.mode,
                CalcMode::TargetQuantity(_)
                    | CalcMode::TargetLevel { .. }
                    | CalcMode::TargetXp { .. }
            )
            || !plan
                .nodes
                .iter()
                .any(|n| n.skill_id.as_deref() == Some("MelvorBase:Ranching"))
        {
            return Ok(None);
        }
        let baseline_hours = total(samples);
        if !baseline_hours.is_finite() || baseline_hours <= 0. {
            return Ok(None);
        }
        let mut best_hours = baseline_hours;
        let mut best_score = None;
        let mut comparison = None;
        let mut winner = None;
        let mut probe = req.clone();
        for node in &plan.nodes {
            if node.skill_id.as_deref() != Some("MelvorBase:Ranching") {
                continue;
            }
            let missing: BTreeSet<_> = samples
                .iter()
                .flat_map(|s| &s.node_samples[node.idx].missed_treats)
                .cloned()
                .collect();
            if missing.is_empty() {
                continue;
            }
            comparison = Some(Comparison {
                baseline: None,
                message: STOCK_ONLY.into(),
            });
            // Live animals have at most three treats. Guard custom catalogs
            // against exponential expansion, still testing every single item.
            let mut options = vec![BTreeSet::new()];
            for id in &missing {
                let count = if missing.len() <= 4 { options.len() } else { 1 };
                for index in 0..count {
                    let mut next = options[index].clone();
                    next.insert(id.clone());
                    options.push(next);
                }
            }
            if missing.len() > 4 {
                options.push(missing);
            }
            options.sort_by_key(BTreeSet::len);
            for extra in options.into_iter().skip(1) {
                if token.is_cancelled() {
                    return Err(SimError::Cancelled);
                }
                let mut free = plan.clone();
                // The optimistic comparison bypasses the finite stock-only
                // row for a partially stocked treat. The paid replay below
                // still consumes that stock first and funds the difference.
                free.nodes[node.idx]
                    .child_for_item
                    .retain(|id, _| !extra.contains(id));
                let ov = free.nodes[node.idx].override_cfg.get_or_insert_default();
                ov.supplied_treats.clone_from(&extra);
                let mut preview = Vec::with_capacity(samples.len());
                self.run_trial_range_chunked(
                    req,
                    &free,
                    0..samples.len(),
                    stage1_chunk_size(),
                    token,
                    &mut preview,
                    None,
                )?;
                if total(&preview) + 1e-9 >= baseline_hours {
                    continue;
                }
                // Only the real funded graph can win. Keep the goal, existing
                // ingredient choices and player pins fixed while pricing extras.
                probe.node_overrides.clone_from(&req.node_overrides);
                probe.objective = ObjectiveMetric::FastestTime;
                probe.denominator = RateDenominator::WallClockMax;
                for fixed in &plan.nodes {
                    if fixed.parent_idx.is_none() && !matches!(req.target, ChainTarget::Item { .. })
                    {
                        continue;
                    }
                    if fixed.parent_idx == Some(node.idx) && extra.contains(&fixed.item_id) {
                        continue;
                    }
                    let mut cfg = fixed.override_cfg.clone().unwrap_or_default();
                    cfg.source_id = Some(fixed.source_id.clone());
                    probe
                        .node_overrides
                        .insert(fixed.node_path_key.clone(), cfg);
                }
                probe
                    .node_overrides
                    .entry(node.node_path_key.clone())
                    .or_insert_with(|| node.override_cfg.clone().unwrap_or_default())
                    .supplied_treats
                    .clone_from(&extra);
                let Ok(mut paid) = resolve_dag_plan_with_probes(
                    &self.catalog,
                    &probe,
                    Some(&self.cache),
                    Some(probes),
                ) else {
                    continue;
                };
                let Some(ranch) = paid.nodes.iter().find(|n| {
                    n.node_path_key == node.node_path_key && n.source_id == node.source_id
                }) else {
                    continue;
                };
                if !extra.iter().all(|id| {
                    ranch.child_for_item.get(id).is_some_and(|&i| {
                        !matches!(paid.nodes[i].source_kind, SourceKind::UseBankStock)
                    })
                }) {
                    continue;
                }
                for fixed in &plan.nodes {
                    if let Some(matching) = paid.nodes.iter_mut().find(|n| {
                        n.node_path_key == fixed.node_path_key && n.source_id == fixed.source_id
                    }) {
                        matching.selection_reason = fixed.selection_reason;
                        if fixed.idx != node.idx {
                            matching.override_cfg.clone_from(&fixed.override_cfg);
                        }
                    }
                }
                preview.clear();
                self.run_trial_range_chunked(
                    req,
                    &paid,
                    0..samples.len(),
                    stage1_chunk_size(),
                    token,
                    &mut preview,
                    None,
                )?;
                let hours = total(&preview);
                if hours + 1e-9 >= baseline_hours
                    || !funded(&self.catalog, req, &paid, &preview, token)
                {
                    continue;
                }
                let value = score(&self.catalog, req, &paid, &preview);
                let best =
                    best_score.get_or_insert_with(|| score(&self.catalog, req, plan, samples));
                if value > *best || (value == *best && hours < best_hours) {
                    best_hours = hours;
                    *best = value;
                    winner = Some((paid, preview));
                }
            }
        }
        if let (Some((paid, preview)), Some(check)) = (winner, &mut comparison) {
            check.message = Comparison::message(samples, &preview);
            check.baseline = Some((
                std::mem::replace(plan, paid),
                std::mem::replace(samples, preview),
            ));
        }
        Ok(comparison)
    }
}
