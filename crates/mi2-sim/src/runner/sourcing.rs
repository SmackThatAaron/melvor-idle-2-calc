//! Price ingredient choices against the finished order. A high-value
//! incidental drop in a short source probe can hide a bad GP/hour choice,
//! or a limited supply can run out long before the selected batch finishes.
use super::*;
use crate::chain::{ResolvedDagNode, ResolvedDagPlan, SourceSelectionReason};

mod bundles;

// A material comparison must still make the same finished product by the
// same method. FastestTime alone may buy the finished item instead.
fn keep_method(request: &mut ChainRequest, root: &ResolvedDagNode) {
    if matches!(request.target, ChainTarget::Item { .. }) {
        let mut cfg = root.override_cfg.clone().unwrap_or_default();
        cfg.source_id = Some(root.source_id.clone());
        request
            .node_overrides
            .insert(root.node_path_key.clone(), cfg);
    }
}

fn restore_method_selection(candidate: &mut ResolvedDagPlan, root: &ResolvedDagNode) {
    // The constraint belongs to this comparison, never to the user's pins.
    let chosen = &mut candidate.nodes[candidate.root_idx];
    chosen.selection_reason = root.selection_reason;
    chosen.override_cfg.clone_from(&root.override_cfg);
}

fn same_suppliers(a: &ResolvedDagPlan, b: &ResolvedDagPlan) -> bool {
    a.nodes.len() == b.nodes.len()
        && a.nodes.iter().zip(&b.nodes).all(|(a, b)| {
            a.item_id == b.item_id
                && a.source_id == b.source_id
                && a.loadout == b.loadout
                && a.node_path_key == b.node_path_key
                && a.use_bank_first == b.use_bank_first
        })
}

#[derive(Default)]
struct Score {
    deaths: usize,
    lethal: usize,
    stops: usize,
    gp: f64,
    xp: f64,
    hours: f64,
    elapsed: f64,
    output: f64,
}

impl Score {
    fn of(trials: &[ChainTrialSample]) -> Self {
        let mut score = Self::default();
        for t in trials {
            score.deaths += usize::from(t.died);
            score.lethal += usize::from(t.lethal_oneshot_warning);
            score.stops +=
                usize::from(t.died || t.incomplete || t.xp_goal_unmet || t.output_quantity <= 0.);
            score.gp += t.output_gp + t.byproduct_gp
                - t.direct_gp
                - t.banked_gp
                - t.gp_non_self_farmed_consumables;
            score.hours += t.denominator_hours;
            score.elapsed += t.elapsed_hours.unwrap_or(f64::INFINITY);
            score.output += t.output_quantity;
        }
        score
    }

    fn priced(
        catalog: &GameCatalog,
        objective: ObjectiveMetric,
        plan: &ResolvedDagPlan,
        trials: &[ChainTrialSample],
    ) -> Self {
        let mut score = Self::of(trials);
        if matches!(
            objective,
            ObjectiveMetric::EffectiveTargetXpPerHr | ObjectiveMetric::TotalXpPerHr
        ) {
            let target = plan
                .target_skill_id
                .as_deref()
                .filter(|_| objective == ObjectiveMetric::EffectiveTargetXpPerHr);
            score.xp = trials
                .iter()
                .map(|trial| match target {
                    Some(skill) => {
                        crate::chain::target_skill_xp_from_map(catalog, &trial.xp_by_skill, skill)
                    }
                    None => trial.xp_by_skill.values().sum(),
                })
                .sum();
        }
        score
    }

    fn clean(&self) -> bool {
        self.deaths == 0 && self.stops == 0 && self.lethal == 0
    }

    fn improves(&self, previous: &Self, objective: ObjectiveMetric) -> bool {
        if !self.clean() {
            return false;
        }
        if !previous.clean() {
            return true;
        }
        match objective {
            ObjectiveMetric::FastestTime => self.elapsed + 1e-9 < previous.elapsed,
            ObjectiveMetric::TrueNetGpPerHr => {
                self.hours > 0.
                    && previous.hours > 0.
                    && self.gp / self.hours > previous.gp / previous.hours + 1e-8
            }
            ObjectiveMetric::EffectiveTargetXpPerHr | ObjectiveMetric::TotalXpPerHr => {
                self.hours > 0.
                    && previous.hours > 0.
                    && self.xp / self.hours > previous.xp / previous.hours + 1e-8
            }
            _ => false,
        }
    }
}

pub(super) fn risky(plan: &ResolvedDagPlan) -> bool {
    plan.nodes
        .iter()
        .any(|n| crate::chain::can_take_damage(&n.source_kind))
}

// Independent alternatives, including the shared consumers paid earlier.
// Avoiding every parent at once can remove the only feasible recipe.
fn failed_inputs(
    catalog: &GameCatalog,
    req: &ChainRequest,
    restrictions: &ProbeBook,
    plan: &ResolvedDagPlan,
    trials: &[ChainTrialSample],
    exhausted_bank: Option<usize>,
) -> Vec<BTreeSet<String>> {
    let mut reject = BTreeSet::new();
    for node in &plan.nodes {
        if node.parent_idx.is_none()
            || node.selection_reason != SourceSelectionReason::AutoOptimized
            || matches!(node.source_kind, SourceKind::UseBankStock)
        {
            continue;
        }
        if trials.iter().any(|s| {
            let n = &s.node_samples[node.idx];
            n.died
                || n.lethal_oneshot_warning
                || (n.qty_demanded > n.qty_produced + 1e-9
                    && node.children.iter().all(|&idx| {
                        let child = &s.node_samples[idx];
                        child.qty_demanded <= child.qty_produced + 1e-9
                    }))
        }) {
            reject.insert(node.source_id.clone());
        }
    }
    // Bank stock is not a source we can exclude. If two recipes spend
    // the same stack, the one paid *first* can be the only one with an
    // alternative. Try the closest replaceable automatic recipe on the
    // short path, then the other consumers of that item.
    if !reject.is_empty() {
        return vec![reject];
    }
    let mut options = Vec::new();
    for input in &plan.nodes {
        if input.parent_idx.is_none()
            || (input.selection_reason == SourceSelectionReason::AutoOptimized
                && !matches!(input.source_kind, SourceKind::UseBankStock))
            || !(exhausted_bank == Some(input.idx)
                || trials.iter().any(|s| {
                    let used = &s.node_samples[input.idx];
                    s.xp_stock_stop == Some(input.idx)
                        || used.qty_demanded > used.qty_produced + 1e-9
                }))
        {
            continue;
        }
        let shared = plan.nodes.iter().filter(|other| {
            other.idx != input.idx
                && other.item_id == input.item_id
                && trials
                    .iter()
                    .any(|s| s.node_samples[other.idx].qty_from_bank > 0.)
        });
        for consumer in std::iter::once(input).chain(shared) {
            let mut parent = consumer.parent_idx;
            while let Some(idx) = parent {
                let node = &plan.nodes[idx];
                parent = node.parent_idx;
                if parent.is_none()
                    || node.selection_reason != SourceSelectionReason::AutoOptimized
                    || node.is_currency
                    || matches!(node.source_kind, SourceKind::UseBankStock)
                {
                    continue;
                }
                let ancestors = std::iter::successors(Some(idx), |&i| plan.nodes[i].parent_idx);
                let items: Vec<_> = ancestors
                    .clone()
                    .map(|i| plan.nodes[i].item_id.clone())
                    .collect();
                let sources: Vec<_> = ancestors
                    .skip(1)
                    .map(|i| plan.nodes[i].source_id.clone())
                    .collect();
                if catalog
                    .acquisition_index
                    .sources_for_item(&node.item_id, &req.profile, req.preview_locked)
                    .iter()
                    .any(|source| {
                        source.source_id != node.source_id
                            && (source.status.is_unlocked() || req.preview_locked)
                            && !restrictions.avoided_sources.contains(&source.source_id)
                            && !crate::chain::probes::source_uses_excluded_skill(
                                catalog,
                                &req.profile,
                                &restrictions.excluded_skills,
                                &source.source_id,
                            )
                            && crate::chain::is_repeatable_source(catalog, source)
                            && !crate::chain::source_would_cycle(
                                catalog,
                                req,
                                &node.item_id,
                                Some(&node.node_path_key),
                                source,
                                &items,
                                &sources,
                            )
                    })
                {
                    let option = BTreeSet::from([node.source_id.clone()]);
                    if !options.contains(&option) {
                        options.push(option);
                    }
                    break;
                }
            }
        }
    }
    options
}

// A replacement can shorten a steady quote to the last banked action. If
// avoiding a dangerous source only shrinks the order back to the starting
// stack, we still haven't found any way to restock. Check changed parents
// too, since the unsafe leaf can disappear under a new recipe.
fn unused_replacement(
    plan: &ResolvedDagPlan,
    previous: &[ChainTrialSample],
    alternative: &ResolvedDagPlan,
    candidate: &[ChainTrialSample],
) -> Option<usize> {
    for failed in &plan.nodes {
        if !previous.iter().any(|s| {
            let part = &s.node_samples[failed.idx];
            part.died || part.lethal_oneshot_warning
        }) {
            continue;
        }
        let mut changed = None;
        let mut current = Some(failed.idx);
        while let Some(idx) = current {
            let prior = &plan.nodes[idx];
            current = prior.parent_idx;
            if current.is_none() || matches!(prior.source_kind, SourceKind::UseBankStock) {
                continue;
            }
            let Some(replacement) = alternative
                .nodes
                .iter()
                .find(|n| n.node_path == prior.node_path && n.item_id == prior.item_id)
            else {
                continue;
            };
            if prior.source_id != replacement.source_id {
                changed = Some(replacement);
            }
            // A banked parent can eliminate demand for the changed input
            // entirely. Check both on the same seed and reject the changed
            // supplier, never the unchanged recipe that drew from stock.
            let Some(supplier) = changed else {
                continue;
            };
            if previous.iter().zip(candidate).any(|(before, after)| {
                let risk = &before.node_samples[failed.idx];
                let supplied = &after.node_samples[supplier.idx];
                let used = &after.node_samples[replacement.idx];
                (risk.died || risk.lethal_oneshot_warning)
                    && supplied.qty_farmed <= 0.
                    && supplied.qty_from_side_drops <= 0.
                    && used.qty_from_bank > 0.
                    && used.qty_farmed <= 0.
                    && used.qty_from_side_drops <= 0.
                    && before.node_samples[idx].qty_demanded > used.qty_produced + 1e-9
            }) {
                return Some(supplier.idx);
            }
        }
    }
    None
}

pub(super) struct MaterialChoice {
    pub(super) changed: bool,
    baselines: Vec<(ResolvedDagPlan, Vec<ChainTrialSample>)>,
}

impl MaterialChoice {
    /// A favorable preview of a random conversion does not establish
    /// that it can reliably replace a repeatable gathering route.
    pub(super) fn retained(
        self,
        runner: &SimRunner,
        req: &ChainRequest,
        token: &SimJobToken,
        plan: &mut ResolvedDagPlan,
        samples: &mut Vec<ChainTrialSample>,
    ) -> Result<bool, SimError> {
        let mut retained = true;
        for (other, mut baseline) in self.baselines.into_iter().rev() {
            runner.run_trial_range_chunked(
                req,
                &other,
                baseline.len()..samples.len(),
                stage2_chunk_size(),
                token,
                &mut baseline,
                None,
            )?;
            let original = Score::priced(&runner.catalog, req.objective, &other, &baseline);
            let selected = Score::priced(&runner.catalog, req.objective, plan, samples);
            if selected.improves(&original, req.objective)
                || (!original.clean()
                    && selected.deaths <= original.deaths
                    && selected.lethal <= original.lethal
                    && selected.stops < original.stops)
            {
                continue;
            }
            *plan = other;
            *samples = baseline;
            retained = false;
        }
        Ok(retained)
    }

    fn replace(
        &mut self,
        plan: &mut ResolvedDagPlan,
        samples: &mut Vec<ChainTrialSample>,
        other: ResolvedDagPlan,
        trials: Vec<ChainTrialSample>,
    ) {
        self.changed = true;
        self.baselines.push((
            std::mem::replace(plan, other),
            std::mem::replace(samples, trials),
        ));
    }
}

/// Keep a failed larger order distinct from a method with no need to
/// project. Only the latter may extend the visible rate by a stock ratio.
#[derive(Default)]
pub(super) struct StockProjection {
    pub confirmed: Option<ChainSimulationReport>,
    pub warning: Option<String>,
    pub death_probability: f64,
    pub lethal_hit: bool,
}

impl StockProjection {
    fn unconfirmed(reason: &str) -> Self {
        Self {
            warning: Some(format!("Showing only the quoted batch. {reason}")),
            ..Self::default()
        }
    }
}

impl SimRunner {
    /// Estimate stock lifetime beyond the visible order. A frozen pilot
    /// keeps the actual quantities, bank debits and pack sizes. It is
    /// never a substitute for the quoted order or a paid route.
    pub(super) fn project_bank_lifetime(
        &self,
        req: &ChainRequest,
        outputs: u64,
        conversions: BTreeMap<String, crate::chain::ChainNodeOverride>,
        probes: &ProbeBook,
        token: &SimJobToken,
    ) -> Result<StockProjection, SimError> {
        let mut full = req.clone();
        full.mode = CalcMode::TargetQuantity(outputs);
        full.node_overrides.extend(conversions);
        full.progression_mode = Some(ProgressionMode::FrozenSnapshot);
        let Ok(plan) =
            resolve_dag_plan_with_probes(&self.catalog, &full, Some(&self.cache), Some(probes))
        else {
            return Ok(StockProjection::unconfirmed(
                "The larger order had no complete supply route.",
            ));
        };
        self.project_stock_window(&full, plan, outputs, probes, token)
    }

    pub(super) fn project_stock_window(
        &self,
        req: &ChainRequest,
        mut plan: ResolvedDagPlan,
        outputs: u64,
        probes: &ProbeBook,
        token: &SimJobToken,
    ) -> Result<StockProjection, SimError> {
        let mut full = req.clone();
        full.progression_mode = Some(ProgressionMode::FrozenSnapshot);
        plan.cancel_token = Some(token.clone());
        plan.order_probe = Some(crate::chain::OrderProbe {
            units: 64,
            requested: outputs,
            check_survival: true,
        });
        let mut samples = Vec::new();
        // An extended recipe can expose a different, expensive failure
        // after the first batch. Use the same clean replacement test as
        // the quote. A Hunting projection must first distinguish a stack
        // too small for one trap from a lethal resupply.
        if matches!(
            plan.nodes[plan.root_idx].source_kind,
            SourceKind::Recipe { .. }
        ) {
            self.preview_trials(
                &full,
                token,
                probes,
                &mut plan,
                &mut samples,
                req.stage1_trials,
            )?;
        } else {
            self.run_trial_range_chunked(
                &full,
                &plan,
                0..req.stage1_trials,
                stage1_chunk_size(),
                token,
                &mut samples,
                None,
            )?;
        }
        // A fraction of a trap or an unreliable first catch need not
        // produce a separate rate. The main order includes replenishment.
        if plan.needs_immediate_restock(&samples) {
            return Ok(StockProjection::default());
        }
        // The first order can be entirely banked. Do not assume the
        // selected supplier can safely service the remaining orders.
        if !Score::of(&samples).clean() {
            self.retry_materials(
                &full,
                token,
                probes,
                &mut plan,
                &mut samples,
                full.stage1_trials,
            )?;
        }
        // An unaffordable or unsafe projection cannot extend the quote.
        let report = aggregate_chain_trials(&self.catalog, &full, &plan, &samples, 1);
        let score = Score::of(&samples);
        if !score.clean() || report.denominator_hours <= 0. {
            let reason = if score.deaths > 0 {
                format!(
                    "Deaths in {}/{} trials of the larger order. {}",
                    score.deaths,
                    samples.len(),
                    ranking_shortfall(&self.catalog, &full, &report)
                )
            } else if score.lethal > 0 {
                "The larger order risks a lethal hit. Check armour, style and Auto-Eat.".into()
            } else if samples
                .iter()
                .any(|s| s.node_samples.iter().any(|n| n.duration_capped))
            {
                "The stock estimate reached the simulation time limit.".into()
            } else {
                "The larger order did not finish in every trial.".into()
            };
            return Ok(StockProjection {
                death_probability: report.death_probability,
                lethal_hit: report.lethal_oneshot_warning,
                ..StockProjection::unconfirmed(&reason)
            });
        }
        if matches!(full.mode, CalcMode::SteadyState) && !plan.hunt_exhausted(&report) {
            // Reaching the projection horizon does not establish a shortage.
            return Ok(StockProjection::unconfirmed(
                "The stock estimate reached the simulation time limit.",
            ));
        }
        Ok(StockProjection {
            confirmed: Some(report),
            ..StockProjection::default()
        })
    }

    /// A new supplier must complete the original quantity with the same
    /// seeds. Reject a failed pilot immediately. A very short preview of a
    /// dangerous source also needs independent survival checks.
    fn sample_suppliers(
        &self,
        req: &ChainRequest,
        token: &SimJobToken,
        candidate: &ResolvedDagPlan,
        count: usize,
    ) -> Result<Option<Vec<ChainTrialSample>>, SimError> {
        if count == 0 {
            return Ok(None);
        }
        let stock = matches!(req.mode, CalcMode::MaxFromStock);
        let danger = risky(candidate);
        let pilot = if danger { 1 } else { count.min(8) };
        let mut trials = Vec::with_capacity(count);
        self.run_trial_range_chunked(
            req,
            candidate,
            0..pilot,
            stage1_chunk_size(),
            token,
            &mut trials,
            None,
        )?;
        if !stock && !Score::of(&trials).clean() {
            return Ok(None);
        }
        if !stock && count < 8 && danger {
            let mut check = Vec::new();
            self.run_trial_range_chunked(req, candidate, 8..16, 8, token, &mut check, None)?;
            if !Score::of(&check).clean() {
                return Ok(None);
            }
        }
        self.run_trial_range_chunked(
            req,
            candidate,
            pilot..count,
            stage1_chunk_size(),
            token,
            &mut trials,
            None,
        )?;
        Ok(Some(trials))
    }

    /// Compare a split order after taking the best single-source route.
    /// Keep the previous samples for the deeper paired check.
    pub(super) fn compare_materials(
        &self,
        req: &ChainRequest,
        token: &SimJobToken,
        probes: &ProbeBook,
        plan: &mut ResolvedDagPlan,
        samples: &mut Vec<ChainTrialSample>,
    ) -> Result<MaterialChoice, SimError> {
        let changed = self.compare_sources(req, token, probes, plan, samples)?;
        let mut choice = MaterialChoice {
            changed,
            baselines: Vec::new(),
        };
        if req.objective == ObjectiveMetric::TrueNetGpPerHr
            && matches!(
                req.mode,
                CalcMode::TargetQuantity(_) | CalcMode::SteadyState
            )
            && !samples.is_empty()
        {
            self.compare_bundles(req, token, probes, plan, samples, &mut choice)?;
        }
        let root = &plan.nodes[plan.root_idx];
        // When some materials come from stock, a supplier with valuable
        // drops can still beat the fastest way to cover the shortfall.
        // Replenishment prices suggest a candidate only. It must pay
        // exactly the original bill on the same bank, quantity and seeds.
        if req.objective == ObjectiveMetric::TrueNetGpPerHr
            && req.use_bank_for_submaterials
            && matches!(req.mode, CalcMode::TargetQuantity(_))
            && matches!(root.source_kind, SourceKind::Recipe { .. })
            && samples
                .iter()
                .any(|t| t.node_samples.iter().any(|n| n.qty_from_bank > 0.))
            && plan.nodes.iter().any(|n| {
                n.parent_idx.is_some()
                    && n.selection_reason == SourceSelectionReason::AutoOptimized
                    && samples
                        .iter()
                        .any(|s| s.node_samples[n.idx].qty_farmed > 0.)
            })
        {
            let mut request = req.clone();
            keep_method(&mut request, root);
            if let Ok(mut other) =
                crate::chain::replenishment_candidate(&self.catalog, &request, probes)
                && other.nodes[other.root_idx].source_id == root.source_id
                && !same_suppliers(plan, &other)
            {
                restore_method_selection(&mut other, root);
                if let Some(trials) = self.sample_suppliers(req, token, &other, samples.len())?
                    && Score::of(&trials).improves(&Score::of(samples), req.objective)
                {
                    choice.replace(plan, samples, other, trials);
                }
            }
        }
        if crate::chain::quantity_mix_candidate(&self.catalog, req, plan, samples) {
            let mut stock = req.clone();
            stock.mode = CalcMode::MaxFromStock;
            let root = &plan.nodes[plan.root_idx];
            keep_method(&mut stock, root);
            if let Ok(mut base) =
                resolve_dag_plan_with_probes(&self.catalog, &stock, Some(&self.cache), Some(probes))
                && base.nodes[base.root_idx].source_id == root.source_id
            {
                restore_method_selection(&mut base, root);
                if let Some(trial_plan) = crate::chain::with_stock_supplements(
                    &self.catalog, &stock, probes, &base,
                ) && trial_plan.nodes.iter().all(|n| {
                    n.self_sustain_items.is_empty()
                        && (n.parent_idx.is_none() || n.use_bank_first)
                        && matches!(n.source_kind, SourceKind::UseBankStock | SourceKind::Recipe { .. } | SourceKind::Openable { .. })
                        && !matches!(&n.source_kind, SourceKind::Recipe {skill_id,..} if skill_id == "MelvorBase:Farming")
                        && req.profile.preferred_sources.get(&n.item_id)
                            .is_none_or(|sid| n.parent_idx.is_none() || sid == &n.source_id)
                }) {
                    let mut mixed = Vec::with_capacity(samples.len());
                    self.run_trial_range_chunked(
                        req, &trial_plan, 0..samples.len(), stage1_chunk_size(), token, &mut mixed, None,
                    )?;
                    if Score::priced(&self.catalog, req.objective, &trial_plan, &mixed).improves(
                        &Score::priced(&self.catalog, req.objective, plan, samples), req.objective,
                    ) {
                        choice.replace(plan, samples, trial_plan, mixed);
                    }
                }
            }
        }
        Ok(choice)
    }

    fn compare_sources(
        &self,
        req: &ChainRequest,
        token: &SimJobToken,
        probes: &ProbeBook,
        plan: &mut ResolvedDagPlan,
        samples: &mut Vec<ChainTrialSample>,
    ) -> Result<bool, SimError> {
        if matches!(req.mode, CalcMode::MaxFromStock) && !req.preview_locked {
            let choices = crate::chain::competing_orders(&self.catalog, req, plan, samples);
            let changed = self.compare_branches(req, token, probes, plan, samples, choices)?;
            if let Some(trial_plan) =
                crate::chain::with_stock_supplements(&self.catalog, req, probes, plan)
            {
                let mut mixed = Vec::with_capacity(samples.len());
                self.run_trial_range_chunked(
                    req,
                    &trial_plan,
                    0..samples.len(),
                    stage1_chunk_size(),
                    token,
                    &mut mixed,
                    None,
                )?;
                let score = Score::of(&mixed);
                if score.deaths == 0
                    && score.lethal == 0
                    && score.output > Score::of(samples).output
                {
                    *plan = trial_plan;
                    *samples = mixed;
                    return Ok(true);
                }
            }
            return Ok(changed);
        }
        let changed = self.retry_materials(req, token, probes, plan, samples, samples.len())?;
        if req.preview_locked
            || samples.is_empty()
            || !matches!(
                req.mode,
                CalcMode::TargetQuantity(_) | CalcMode::SteadyState
            )
            || !matches!(
                req.objective,
                ObjectiveMetric::FastestTime | ObjectiveMetric::TrueNetGpPerHr
            )
            || !matches!(
                plan.nodes[plan.root_idx].source_kind,
                SourceKind::Recipe { .. }
            )
        {
            return Ok(changed);
        }
        // A drop may look faster than making a single ingredient. Bulk
        // production can reverse that result, especially when some of its
        // inputs arrive while other work is running. Price the most costly
        // such branches with the same finished batch and the same seeds.
        let mut alternatives = Vec::new();
        for &idx in &plan.nodes[plan.root_idx].children {
            let node = &plan.nodes[idx];
            if node.selection_reason != SourceSelectionReason::AutoOptimized
                || node.is_currency
                || node.is_self_sustain_consumable
                || !matches!(
                    node.source_kind,
                    SourceKind::Gathering { .. }
                        | SourceKind::CombatDrop { .. }
                        | SourceKind::DungeonReward { .. }
                        | SourceKind::Openable { .. }
                )
            {
                continue;
            }
            let work: f64 = samples
                .iter()
                .map(|s| s.node_samples[idx].active_hours)
                .sum();
            if work <= 0. {
                continue;
            }
            for source in
                self.catalog
                    .acquisition_index
                    .sources_for_item(&node.item_id, &req.profile, false)
            {
                if matches!(source.kind, SourceKind::Recipe { .. })
                    && source.status.is_unlocked()
                    && crate::chain::is_repeatable_source(&self.catalog, &source)
                    && !probes.avoided_sources.contains(&source.source_id)
                {
                    alternatives.push((work, node.node_path_key.clone(), source.source_id));
                }
            }
        }
        Ok(self.compare_branches(req, token, probes, plan, samples, alternatives)? || changed)
    }

    fn compare_branches(
        &self,
        req: &ChainRequest,
        token: &SimJobToken,
        probes: &ProbeBook,
        plan: &mut ResolvedDagPlan,
        samples: &mut Vec<ChainTrialSample>,
        mut alternatives: Vec<(f64, String, String)>,
    ) -> Result<bool, SimError> {
        if alternatives.is_empty() {
            return Ok(false);
        }
        alternatives.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut best = Score::priced(&self.catalog, req.objective, plan, samples);
        let stock = matches!(req.mode, CalcMode::MaxFromStock);
        let mut improved = false;
        for (_, key, source_id) in alternatives.into_iter().take(if stock { 8 } else { 3 }) {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            let mut probe = req.clone();
            probe.objective = ObjectiveMetric::FastestTime;
            probe.denominator = RateDenominator::WallClockMax;
            // Preserve successful recovery choices on other branches. Any
            // original per-order overrides on the new subtree still apply.
            for fixed in &plan.nodes {
                if (fixed.parent_idx.is_none() && !matches!(req.target, ChainTarget::Item { .. }))
                    || fixed
                        .node_path_key
                        .strip_prefix(&key)
                        .is_some_and(|rest| rest.starts_with('/'))
                {
                    continue;
                }
                let mut cfg = fixed.override_cfg.clone().unwrap_or_default();
                cfg.source_id = Some(if fixed.node_path_key == key {
                    source_id.clone()
                } else {
                    fixed.source_id.clone()
                });
                probe
                    .node_overrides
                    .insert(fixed.node_path_key.clone(), cfg);
            }
            let Ok(mut trial_plan) = resolve_dag_plan_with_probes(
                &self.catalog,
                &probe,
                Some(&self.cache),
                Some(probes),
            ) else {
                continue;
            };
            if !trial_plan
                .nodes
                .iter()
                .any(|n| n.node_path_key == key && n.source_id == source_id)
                || trial_plan.nodes[trial_plan.root_idx].source_id
                    != plan.nodes[plan.root_idx].source_id
            {
                continue;
            }
            trial_plan.est_steady_root_qty = plan.est_steady_root_qty;
            for node in &mut trial_plan.nodes {
                if let Some(original) = plan.nodes.iter().find(|n| {
                    n.node_path_key == node.node_path_key
                        && (n.source_id == node.source_id || n.node_path_key == key)
                }) {
                    node.selection_reason = original.selection_reason;
                    node.override_cfg.clone_from(&original.override_cfg);
                }
            }
            let Some(candidate) = self.sample_suppliers(req, token, &trial_plan, samples.len())?
            else {
                continue;
            };
            let score = Score::priced(&self.catalog, req.objective, &trial_plan, &candidate);
            let better = if stock {
                score.deaths == 0 && score.lethal == 0 && score.output > best.output
            } else {
                score.improves(&best, req.objective)
            };
            if better {
                *samples = candidate;
                *plan = trial_plan;
                best = score;
                improved = true;
            }
        }
        Ok(improved)
    }

    /// One death or unfinished fixed quantity rules out a clean first
    /// choice. A replacement still has to finish *all* requested trials.
    /// Keep the full original when the alternative fails. A steady rate
    /// needs its own rules for deaths beyond an initial stack.
    pub(super) fn preview_trials(
        &self,
        req: &ChainRequest,
        token: &SimJobToken,
        probes: &ProbeBook,
        plan: &mut ResolvedDagPlan,
        samples: &mut Vec<ChainTrialSample>,
        trials: usize,
    ) -> Result<bool, SimError> {
        debug_assert!(samples.is_empty());
        if trials > 1
            && req.objective != ObjectiveMetric::FastestTime
            && (matches!(
                req.target,
                ChainTarget::SkillAction(SkillActionTarget::Hunting { .. })
            ) || (matches!(
                req.target,
                ChainTarget::SkillAction(_) | ChainTarget::Passive(_)
            ) && matches!(
                plan.nodes[plan.root_idx].source_kind,
                SourceKind::Recipe { .. } | SourceKind::Passive { .. }
            )))
            && matches!(
                req.mode,
                CalcMode::SteadyState | CalcMode::TargetQuantity(_)
            )
            && risky(plan)
        {
            // The first seed may get lucky on a very rare drop. Retain
            // every pilot observation, including successful ones.
            for end in [1, 4] {
                if end >= trials {
                    break;
                }
                let start = samples.len();
                self.run_trial_range_chunked(req, plan, start..end, end, token, samples, None)?;
                if samples[start..].iter().any(|s| {
                    s.died
                        || s.lethal_oneshot_warning
                        || (matches!(req.mode, CalcMode::TargetQuantity(_))
                            && (s.incomplete || s.output_quantity <= 0.))
                }) {
                    if self.retry_materials(req, token, probes, plan, samples, trials)? {
                        return Ok(true);
                    }
                    break;
                }
            }
        }
        self.run_trial_range_chunked(
            req,
            plan,
            samples.len()..trials,
            stage1_chunk_size(),
            token,
            samples,
            None,
        )?;
        Ok(false)
    }

    fn retry_materials(
        &self,
        req: &ChainRequest,
        token: &SimJobToken,
        probes: &ProbeBook,
        plan: &mut ResolvedDagPlan,
        samples: &mut Vec<ChainTrialSample>,
        candidate_trials: usize,
    ) -> Result<bool, SimError> {
        let root = &plan.nodes[plan.root_idx];
        let hunting = matches!(
            &root.source_kind,
            SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Hunting"
        );
        // A preview relaxes unlock requirements, not safety or the actual
        // ingredient bill. Keep its root and explicit pins while retrying.
        if !matches!(
            req.mode,
            CalcMode::TargetQuantity(_)
                | CalcMode::SteadyState
                | CalcMode::TargetLevel { .. }
                | CalcMode::TargetXp { .. }
        ) || !(hunting
            || matches!(
                root.source_kind,
                SourceKind::Recipe { .. } | SourceKind::Passive { .. }
            ))
            || root.children.is_empty()
            || samples.is_empty()
        {
            return Ok(false);
        }
        let base = Score::priced(&self.catalog, req.objective, plan, samples);
        // Gathering the full bill of bait and trap ingredients can be lethal
        // even when the short source probe survived. Retry that bill, but
        // never reroll a funded hunt just because the animal dropped nothing.
        if hunting
            && base.deaths == 0
            && base.lethal == 0
            && !samples
                .iter()
                .any(|s| s.incomplete || s.xp_stock_stop.is_some())
        {
            return Ok(false);
        }
        if base.clean() {
            if !matches!(
                req.objective,
                ObjectiveMetric::TrueNetGpPerHr
                    | ObjectiveMetric::EffectiveTargetXpPerHr
                    | ObjectiveMetric::TotalXpPerHr
            ) || matches!(
                req.mode,
                CalcMode::TargetLevel { .. } | CalcMode::TargetXp { .. }
            ) {
                return Ok(false);
            }
            // A wholly banked bill has no procurement work to improve.
            if !plan.nodes.iter().any(|n| {
                n.parent_idx.is_some()
                    && n.selection_reason == SourceSelectionReason::AutoOptimized
                    && !n.is_currency
                    && samples
                        .iter()
                        .any(|s| s.node_samples[n.idx].actions_completed > 0.)
                    && self
                        .catalog
                        .acquisition_index
                        .sources_for_item(&n.item_id, &req.profile, req.preview_locked)
                        .iter()
                        .any(|c| {
                            c.source_id != n.source_id
                                && crate::chain::is_repeatable_source(&self.catalog, c)
                        })
            }) {
                return Ok(false);
            }
        }
        let mut fast = req.clone();
        fast.objective = ObjectiveMetric::FastestTime;
        fast.denominator = RateDenominator::WallClockMax;
        keep_method(&mut fast, root);
        let mut restrictions = probes.with_excluded_skills(probes.excluded_skills.clone());
        // A short source quote can miss a late supply failure. Exclude only
        // automatic sources that actually failed, never a user-pinned source.
        // Excluding sources requires the failures from the *whole* original
        // sample. Only the first alternative is independent of those failures.
        let attempts = if candidate_trials > samples.len() {
            1
        } else {
            5
        };
        let mut pending = vec![restrictions.avoided_sources.clone()];
        let enqueue = |queue: &mut Vec<BTreeSet<String>>,
                       constraints: &ProbeBook,
                       candidate: &ResolvedDagPlan,
                       observations: &[ChainTrialSample],
                       exhausted_bank: Option<usize>| {
            if queue.len() >= attempts {
                return;
            }
            for mut blocked in failed_inputs(
                &self.catalog,
                req,
                constraints,
                candidate,
                observations,
                exhausted_bank,
            ) {
                blocked.extend(constraints.avoided_sources.iter().cloned());
                if !queue.contains(&blocked) {
                    queue.push(blocked);
                }
                if queue.len() >= attempts {
                    break;
                }
            }
        };
        enqueue(&mut pending, &restrictions, plan, samples, None);
        for attempt in 0..attempts {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            let Some(blocked) = pending.get(attempt) else {
                break;
            };
            restrictions.avoided_sources.clone_from(blocked);
            let Ok(mut alternative) = resolve_dag_plan_with_probes(
                &self.catalog,
                &fast,
                Some(&self.cache),
                Some(&restrictions),
            ) else {
                continue;
            };
            if alternative.nodes[alternative.root_idx].source_id != root.source_id {
                continue;
            }
            restore_method_selection(&mut alternative, root);
            if !alternative.inherit_stock_window(plan) {
                continue;
            }
            // A broken ingredient quote can reduce the original steady
            // sample to a single output. Size the recovery from its own
            // costs. Subsequent make-or-gather comparisons use this batch.
            if same_suppliers(plan, &alternative) {
                if base.clean() {
                    break;
                }
                continue;
            }
            let mut candidate = Vec::with_capacity(candidate_trials);
            // During early recovery, a failed first seed rules out this
            // candidate. There are no further branches to enqueue until
            // the original full sample establishes which inputs failed.
            if (candidate_trials > samples.len() || base.clean()) && risky(&alternative) {
                self.run_trial_range_chunked(
                    req,
                    &alternative,
                    0..1,
                    1,
                    token,
                    &mut candidate,
                    None,
                )?;
                if !Score::of(&candidate).clean() {
                    return Ok(false);
                }
            }
            self.run_trial_range_chunked(
                req,
                &alternative,
                candidate.len()..candidate_trials,
                stage1_chunk_size(),
                token,
                &mut candidate,
                None,
            )?;
            let mut score = Score::priced(&self.catalog, req.objective, &alternative, &candidate);
            if matches!(req.mode, CalcMode::SteadyState)
                && (base.deaths > 0 || base.lethal > 0)
                && score.clean()
                && let Some(unused) = unused_replacement(plan, samples, &alternative, &candidate)
            {
                let supplier = &alternative.nodes[unused];
                if supplier.source_id == "bank_stock" {
                    // The shorter quote paid its entire bill, so there is no
                    // explicit shortfall to trigger a parent recipe retry.
                    enqueue(
                        &mut pending,
                        &restrictions,
                        &alternative,
                        &candidate,
                        Some(unused),
                    );
                } else {
                    let mut blocked = restrictions.avoided_sources.clone();
                    blocked.insert(supplier.source_id.clone());
                    if !pending.contains(&blocked) {
                        pending.push(blocked);
                    }
                }
                continue;
            }
            if score.clean() && candidate.len() < 8 && risky(&alternative) {
                let mut check = Vec::new();
                self.run_trial_range_chunked(req, &alternative, 8..16, 8, token, &mut check, None)?;
                if !Score::of(&check).clean() {
                    enqueue(&mut pending, &restrictions, &alternative, &check, None);
                    score.stops += 1;
                }
            }
            if score.improves(&base, req.objective) {
                *plan = alternative;
                *samples = candidate;
                return Ok(true);
            }
            if base.clean() || score.clean() {
                break;
            }
            enqueue(&mut pending, &restrictions, &alternative, &candidate, None);
        }
        Ok(false)
    }
}

/// The calculator and the source picker must agree about recovered routes,
/// split stock orders, optional treats and the amounts charged for them.
pub(super) struct InitialPass {
    pub(super) plan: ResolvedDagPlan,
    pub(super) all_samples: Vec<ChainTrialSample>,
    pub(super) route_note: Option<String>,
    pub(super) materials: MaterialChoice,
    pub(super) treats: Option<treats::Comparison>,
}

impl SimRunner {
    pub(super) fn initial_pass(
        &self,
        req: &ChainRequest,
        token: &SimJobToken,
        probes: &ProbeBook,
    ) -> Result<InitialPass, SimError> {
        let mut plan =
            resolve_dag_plan_with_probes(&self.catalog, req, Some(&self.cache), Some(probes))
                .map_err(SimError::InvalidTarget)?;
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }

        let stage1_target = req.stage1_trials.clamp(1, MAX_SIM_TRIALS);
        let stage2_target = req.stage2_trials.clamp(stage1_target, MAX_SIM_TRIALS);

        let mut all_samples: Vec<ChainTrialSample> = Vec::with_capacity(stage2_target);

        let recovered = self.preview_trials(
            req,
            token,
            probes,
            &mut plan,
            &mut all_samples,
            stage1_target,
        )?;

        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }

        // Short rate probes can miss a death late in a rare-item hunt. Compare
        // alternatives at the full quantity when the preview reveals that risk.
        // A mixed outcome never becomes a safe result by averaging in another plan.
        let mut route_note = None;
        let failures = |trials: &[ChainTrialSample]| {
            let deaths = trials.iter().filter(|s| s.died).count();
            let unfinished = trials
                .iter()
                .filter(|s| s.incomplete || s.xp_goal_unmet || s.died)
                .count();
            (deaths, unfinished)
        };
        let (deaths, unfinished) = failures(&all_samples);
        if (deaths > 0 || unfinished * 20 > stage1_target)
            && let Some(other) = self.recover_item_route(req, &plan, token, probes)?
        {
            let mut replacement = Vec::with_capacity(stage2_target);
            self.run_trial_range_chunked(
                req,
                &other,
                0..stage1_target,
                stage1_chunk_size(),
                token,
                &mut replacement,
                None::<&dyn Fn(usize)>,
            )?;
            let (other_deaths, other_unfinished) = failures(&replacement);
            if other_deaths <= deaths
                && other_unfinished <= unfinished
                && (other_deaths, other_unfinished) != (deaths, unfinished)
            {
                route_note = Some(format!(
                    "{} failed {unfinished} of {stage1_target} preview trials ({deaths} deaths). {} failed {other_unfinished} ({other_deaths} deaths).",
                    plan.nodes[plan.root_idx].source_label,
                    other.nodes[other.root_idx].source_label
                ));
                plan = other;
                all_samples = replacement;
            }
        }
        let materials = self.compare_materials(req, token, probes, &mut plan, &mut all_samples)?;
        if recovered || materials.changed {
            route_note = Some("Selected a better ingredient route after testing the full batch, including preparation.".into());
        }
        let treats = self.compare_treats(req, token, probes, &mut plan, &mut all_samples)?;
        Ok(InitialPass {
            plan,
            all_samples,
            route_note,
            materials,
            treats,
        })
    }

    pub(super) fn source_preview(
        &self,
        req: &ChainRequest,
        token: &SimJobToken,
        probes: &ProbeBook,
    ) -> Result<(ResolvedDagPlan, ChainSimulationReport), SimError> {
        let InitialPass {
            plan, all_samples, ..
        } = self.initial_pass(req, token, probes)?;
        let mut report = aggregate_chain_trials(&self.catalog, req, &plan, &all_samples, 1);
        mark_blocked_rate(&self.catalog, req, &mut report);
        if let Some(done) = report.goal_completed_trials
            && done < report.trials_completed
        {
            report.blocked_reason = Some(
                if report.death_probability == 0.
                    && !report.lethal_oneshot_warning
                    && let Some(reason) = crate::chain::xp_stock_shortfall(&plan, &all_samples)
                {
                    format!(
                        "Goal reached in {done} of {} trials. {reason}",
                        report.trials_completed
                    )
                } else if done == 0 {
                    ranking_shortfall(&self.catalog, req, &report)
                } else {
                    format!(
                        "Goal reached in {done} of {} trials.",
                        report.trials_completed
                    )
                },
            );
        } else if matches!(req.mode, CalcMode::MaxFromStock) && report.output_quantity <= 0. {
            report.blocked_reason =
                Some(
                    report.warnings.first().cloned().unwrap_or_else(|| {
                        "This source cannot supply the order from stock.".into()
                    }),
                );
        }
        Ok((plan, report))
    }
}
