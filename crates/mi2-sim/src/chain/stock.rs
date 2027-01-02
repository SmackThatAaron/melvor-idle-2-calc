//! Max From Stock can convert items in hand, but cannot start an unrelated
//! gathering session to replenish a missing ingredient. Use the same list
//! for source selection and trial execution.
use super::*;
use mi2_data::requirements::evaluate_requirements;

mod mix;
mod pricing;
pub(crate) use mix::{quantity_mix_candidate, with_stock_supplements};
use pricing::Charge;
pub(crate) use pricing::estimate_bank_craft_limit;

impl ResolvedDagPlan {
    /// Most large batches run out of stock near the same action across
    /// seeds. Try just past the preview's largest completed batch first.
    /// The new trial still has to establish both sides of the boundary.
    pub(crate) fn seed_stock_probe(&mut self, samples: &[ChainTrialSample]) {
        let root = &self.nodes[self.root_idx];
        if self.any_cycle_detected
            || !matches!(&root.source_kind,
                SourceKind::Recipe { skill_id, .. } if skill_id != "MelvorBase:Farming")
            || samples.iter().any(|s| {
                s.incomplete
                    || !s.side_drops_credited.is_empty()
                    || s.node_samples
                        .iter()
                        .any(|n| !n.consumable_depleted.is_empty())
            })
        {
            return;
        }
        let mut min = u64::MAX;
        let mut max = 0;
        for sample in samples {
            let actions = sample.node_samples[self.root_idx].actions_completed as u64;
            min = min.min(actions);
            max = max.max(actions);
        }
        if max > 0 && min >= 64 && min.saturating_mul(2) >= max {
            self.stock_probe = Some(max.saturating_add(1));
        }
    }
}

pub(super) fn convertible(catalog: &GameCatalog, kind: &SourceKind) -> bool {
    matches!(
        kind,
        SourceKind::Recipe { .. } | SourceKind::Openable { .. } | SourceKind::BuryItem { .. }
    ) || (matches!(kind, SourceKind::Passive { .. })
        && !source_direct_costs(catalog, kind).items.is_empty())
}

/// A saved preference applies across modes. A gathering preference cannot
/// replenish a stock-only input. A per-order override is still explicit.
pub(super) fn compatible_preference(catalog: &GameCatalog, kind: &SourceKind) -> bool {
    matches!(kind, SourceKind::UseBankStock) || convertible(catalog, kind)
}

/// A trapping attempt can fail or preserve its trap. Search by the number
/// of available traps so the last paid failure remains part of the order.
fn active_hunt_trap<'a>(
    catalog: &GameCatalog,
    req: &ChainRequest,
    node: &'a ResolvedDagNode,
) -> Option<&'a ConsumableSlotConfig> {
    let SourceKind::Gathering {
        skill_id,
        recipe_id,
    } = &node.source_kind
    else {
        return None;
    };
    if skill_id != "MelvorBase:Hunting" {
        return None;
    }
    let animal = catalog.hunting_animals.get(recipe_id)?;
    let kind = animal.trap_type.as_deref()?;
    let trap = node.loadout.trap.as_ref()?;
    if !trap.enabled
        || catalog
            .items
            .get(&trap.item_id)?
            .capabilities
            .hunting_trap
            .as_ref()?
            .trap_type
            != kind
        || (node.loadout.trapless_enabled
            && animal.enable_trapless
            && (req.preview_locked
                || evaluate_requirements(&animal.trapless_requirements, &req.profile, catalog)
                    .is_unlocked()))
    {
        return None;
    }
    Some(trap)
}

pub(super) fn hunt_trap<'a>(
    catalog: &GameCatalog,
    req: &ChainRequest,
    node: &'a ResolvedDagNode,
) -> Option<&'a str> {
    active_hunt_trap(catalog, req, node)
        .filter(|trap| trap.depletion_mode == DepletionMode::SelfSustain)
        .map(|trap| trap.item_id.as_str())
}

#[derive(Clone, Copy, Debug)]
pub(super) struct HuntSample {
    // A trapless hunt or one drawing only on banked bait/potions is
    // measured in the same units as its ordinary output quote.
    pub(super) by_traps: bool,
    // This optional comparison stops as soon as the first new supply
    // is needed. The ordinary quote has already paid for restocking.
    before_restock: bool,
    estimate: u64,
    limit: u64,
}

impl ResolvedDagPlan {
    /// Project the stock window separately from the displayed, repeatable
    /// quote. Ready traps can postpone *all* manufacturing beyond that quote.
    pub(crate) fn hunt_projection(
        &self,
        catalog: &GameCatalog,
        req: &ChainRequest,
        samples: &[ChainTrialSample],
    ) -> Option<(Self, u64)> {
        if !req.use_bank_for_submaterials || !matches!(req.mode, CalcMode::SteadyState) {
            return None;
        }
        let root = &self.nodes[self.root_idx];
        if !matches!(&root.source_kind, SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Hunting")
        {
            return None;
        }
        let slot = active_hunt_trap(catalog, req, root);
        // Every placement takes at least one tick. Bound the search by
        // the simulator's rate horizon even if no finite input is charged.
        let limit = (RATE_TRIAL_HOURS * 3_600. * crate::stats::TICKS_PER_SECOND) as u64;
        if slot.is_some_and(|slot| slot.depletion_mode == DepletionMode::Deplete) {
            let mut budget = self.hunt_sample?;
            if budget.estimate <= budget.limit {
                return None;
            }
            budget.limit = budget.estimate.min(limit);
            let mut full = self.clone();
            full.hunt_sample = Some(budget);
            return Some((full, budget.limit));
        }

        let mut full = self.clone();
        if self.hunt_sample.is_none() {
            // A mostly banked stack may have needed just one *new* craft.
            // Project the whole chain, not (banked materials / one craft)
            // times the entire preview. Prefer the trap window when it
            // exists, keeping bait, potions and all other suppliers active.
            let trap = slot.and_then(|slot| root.child_for_consumable.get(&slot.item_id));
            let draws_stock = |branch: usize| {
                self.nodes.iter().any(|n| {
                    n.node_path.starts_with(&self.nodes[branch].node_path)
                        && samples
                            .iter()
                            .any(|s| s.node_samples[n.idx].qty_from_bank > 0.)
                        && samples
                            .iter()
                            .all(|s| s.node_samples[n.idx].qty_farmed == 0.)
                })
            };
            let branches: Vec<usize> = match trap.copied().filter(|&idx| draws_stock(idx)) {
                Some(idx) => vec![idx],
                None => root
                    .child_for_consumable
                    .values()
                    .copied()
                    .filter(|&idx| draws_stock(idx))
                    .collect(),
            };
            // Preserve conversions, shop packs and gathering already in
            // progress. Only this forecast stops before new gathering.
            for node in &mut full.nodes {
                if node.use_bank_first
                    && branches
                        .iter()
                        .any(|&idx| node.node_path.starts_with(&self.nodes[idx].node_path))
                    && !convertible(catalog, &node.source_kind)
                    && !matches!(node.source_kind, SourceKind::ShopPurchase { .. })
                    && samples
                        .iter()
                        .all(|s| s.node_samples[node.idx].qty_farmed == 0.)
                {
                    node.source_kind = SourceKind::UseBankStock;
                }
            }
            full.hunt_sample = hunt_sample(catalog, req, &full);
            // A small bank can be exhausted *inside* the quote. Reprice
            // the work before restocking, even if every input is also
            // renewable. Stop at the deepest spent stock on each path so
            // ready bait and fish used to make more bait both count.
            if full.hunt_sample.is_none() {
                let spent = |n: &ResolvedDagNode| {
                    n.use_bank_first
                        && n.parent_idx.is_some()
                        && samples
                            .iter()
                            .any(|s| s.node_samples[n.idx].qty_from_bank > 0.)
                };
                for node in &mut full.nodes {
                    if spent(node)
                        && !self.nodes.iter().any(|child| {
                            child.idx != node.idx
                                && child.node_path.starts_with(&node.node_path)
                                && spent(child)
                        })
                    {
                        node.source_kind = SourceKind::UseBankStock;
                    }
                }
                full.hunt_sample = hunt_sample(catalog, req, &full);
                if let Some(sample) = full.hunt_sample.as_mut() {
                    sample.before_restock = true;
                }
            }
        }
        let budget = full.hunt_sample?;
        let estimate = budget.estimate.max(budget.limit).min(limit);
        full.hunt_sample = Some(HuntSample {
            estimate,
            // A preserved ingredient or a multi-output craft can extend
            // the estimate. Probe the next whole placement to find out.
            limit,
            ..budget
        });
        Some((full, estimate))
    }

    pub(crate) fn needs_immediate_restock(&self, trials: &[ChainTrialSample]) -> bool {
        self.hunt_sample.is_some_and(|b| b.before_restock)
            && trials.iter().all(|s| {
                !s.died
                    && !s.lethal_oneshot_warning
                    && !s.schedule_unresolved
                    && !s.node_samples.iter().any(|n| n.duration_capped)
            })
            && trials.iter().any(|s| {
                s.incomplete
                    && s.node_samples[self.root_idx].actions_completed == 0.
                    && self.unfunded_supply_path(s).is_some()
            })
    }

    /// When the next placement was actually tried and could not be funded,
    /// leftover fractions of a recipe cannot extend the observed window.
    pub(crate) fn hunt_exhausted(&self, report: &ChainSimulationReport) -> bool {
        let Some(budget) = self.hunt_sample else {
            return false;
        };
        if !budget.by_traps {
            return report.root.qty_demanded < budget.limit as f64;
        }
        let Some(trap) = &self.nodes[self.root_idx].loadout.trap else {
            return false;
        };
        if trap.depletion_mode == DepletionMode::Deplete && budget.limit == budget.estimate {
            return true;
        }
        report
            .root
            .consumables
            .iter()
            .any(|cons| cons.item_id == trap.item_id && cons.total_consumed < budget.limit as f64)
    }

    // If a failed supplier could drop the missing item (or its parent),
    // the failure itself can explain the shortage. Keep that risk visible.
    pub(super) fn short_bank_input(
        &self,
        sample: &ChainTrialSample,
        path: &[String],
    ) -> Option<usize> {
        self.nodes.iter().rev().find_map(|part| {
            let need = &sample.node_samples[part.idx];
            if part.parent_idx.is_none()
                || !matches!(part.source_kind, SourceKind::UseBankStock)
                || !part.node_path.starts_with(path)
                || need.qty_produced + 1e-9 >= need.qty_demanded
            {
                return None;
            }
            if sample.died || sample.lethal_oneshot_warning {
                let mut ancestor = Some(part.idx);
                while let Some(idx) = ancestor {
                    let item = &self.nodes[idx];
                    if self.nodes.iter().any(|source| {
                        let s = &sample.node_samples[source.idx];
                        (s.died || s.lethal_oneshot_warning)
                            && (source.item_id == item.item_id
                                || source.potential_byproducts.contains(&item.item_id))
                    }) {
                        return None;
                    }
                    ancestor = item.parent_idx;
                }
            }
            Some(part.idx)
        })
    }

    // The ledger settles all suppliers before discarding unfunded crafts.
    // A missing trap can invalidate speculative bait work and vice versa.
    // A death on the missing input's own path still counts, including a
    // supplier expected to provide that input as an incidental drop.
    fn unfunded_supply_path(&self, sample: &ChainTrialSample) -> Option<&[String]> {
        for &idx in self.nodes[self.root_idx].child_for_consumable.values() {
            let supply = &sample.node_samples[idx];
            if supply.qty_produced >= supply.qty_demanded {
                continue;
            }
            let path = &self.nodes[idx].node_path;
            // Two ingredients of the *same* trap or bait can run out
            // together. A bank-only shortage proves the batch impossible,
            // even if its sibling tried a lethal resupply. A failed source
            // that can drop the missing ingredient is still relevant.
            if sample.died
                && let Some(missing) = self.short_bank_input(sample, path)
            {
                return Some(&self.nodes[missing].node_path);
            }
            let failed_supplier = self.nodes.iter().any(|n| {
                sample.node_samples[n.idx].died
                    && (n.node_path.starts_with(path)
                        || self.nodes.iter().any(|part| {
                            let need = &sample.node_samples[part.idx];
                            need.qty_produced < need.qty_demanded
                                && part.node_path.starts_with(path)
                                && n.potential_byproducts.contains(&part.item_id)
                        }))
            });
            if !failed_supplier {
                return Some(path);
            }
        }
        None
    }

    /// A retry of a forecast must pay for the same stock window. A newly
    /// resolved plan starts with the ordinary short quote, and would also
    /// resume gathering on the paths we deliberately stopped at the bank.
    pub(crate) fn inherit_stock_window(&mut self, original: &Self) -> bool {
        let Some(probe) = original.order_probe else {
            return true;
        };
        self.order_probe = Some(probe);
        self.cancel_token.clone_from(&original.cancel_token);
        if let Some(window) = original.hunt_sample {
            for input in original
                .nodes
                .iter()
                // Forecast freezes retain the supplier ID. Natural bank
                // leaves belong to the recipe and may disappear on retry.
                .filter(|n| {
                    matches!(n.source_kind, SourceKind::UseBankStock) && n.source_id != "bank_stock"
                })
            {
                let Some(other) = self.nodes.iter_mut().find(|n| {
                    n.node_path == input.node_path
                        && n.item_id == input.item_id
                        && n.is_currency == input.is_currency
                }) else {
                    // A different recipe can remove this ingredient entirely.
                    // Keep enforcing every frozen path that still exists.
                    let replaced = std::iter::successors(input.parent_idx, |&idx| {
                        original.nodes[idx].parent_idx
                    })
                    .any(|idx| {
                        let parent = &original.nodes[idx];
                        self.nodes.iter().any(|n| {
                            n.node_path == parent.node_path && n.source_id != parent.source_id
                        })
                    });
                    if replaced {
                        continue;
                    }
                    return false;
                };
                if !other.use_bank_first && !matches!(other.source_kind, SourceKind::UseBankStock) {
                    return false;
                }
                other.source_kind = SourceKind::UseBankStock;
            }
            self.hunt_sample = Some(window);
        }
        true
    }
}

/// A hunt whose trap supply ends at a bank-only input needs a finite
/// sample. The bait, potion and other branches may still be renewable.
/// Capacity is only a starting guess. Every trial pays the observed bill.
pub(super) fn hunt_sample(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
) -> Option<HuntSample> {
    if !matches!(req.mode, CalcMode::SteadyState) {
        return None;
    }
    let root = &plan.nodes[plan.root_idx];
    if !matches!(&root.source_kind, SourceKind::Gathering { skill_id, .. } if skill_id == "MelvorBase:Hunting")
    {
        return None;
    }
    // Even a trapless hunt can have a finite bait or potion recipe.
    // Keep output units here. A pelt can take multiple baited attempts.
    let other_supply = || {
        let finite = plan
            .nodes
            .iter()
            .any(|n| n.parent_idx.is_some() && matches!(n.source_kind, SourceKind::UseBankStock));
        finite.then_some(HuntSample {
            by_traps: false,
            before_restock: false,
            estimate: plan.est_steady_root_qty.clamp(1, super::QUOTE_LIMIT),
            limit: plan.est_steady_root_qty.clamp(1, super::QUOTE_LIMIT),
        })
    };
    let Some(slot) = active_hunt_trap(catalog, req, root) else {
        return other_supply();
    };
    let id = slot.item_id.as_str();
    let ready = available_stock(&req.profile, id, false);
    match slot.depletion_mode {
        DepletionMode::Deplete if !req.use_bank_for_submaterials => return None,
        DepletionMode::Deplete => {
            let count = slot.quantity_override.unwrap_or(ready);
            return Some(HuntSample {
                by_traps: true,
                before_restock: false,
                estimate: count,
                limit: count.min(super::QUOTE_LIMIT),
            });
        }
        DepletionMode::Infinite => return other_supply(),
        DepletionMode::SelfSustain => {}
    }
    let trap = &plan.nodes[*root.child_for_consumable.get(id)?];
    if !plan.nodes.iter().any(|n| {
        n.node_path.starts_with(&trap.node_path)
            && matches!(n.source_kind, SourceKind::UseBankStock)
    }) {
        return other_supply();
    }
    if !req.use_bank_for_submaterials {
        // Start with one placement. A bank-only leaf cannot supply even
        // that much in self-supply mode unless a sibling produces it.
        return Some(HuntSample {
            by_traps: true,
            before_restock: false,
            estimate: 1,
            limit: super::QUOTE_LIMIT,
        });
    }
    // A trap may use the same item the animal drops. It can still be
    // made with earlier drops. Forbid the hunt as a source, and keep
    // the actual consumable path for pins separate from the cycle stack.
    let mut path = vec![id.to_owned()];
    let sources = catalog
        .acquisition_index
        .sources_for_item(id, &req.profile, req.preview_locked);
    let pin = find_override(req, &trap.node_path_key, id)
        .and_then(|o| o.source_id.as_ref())
        .or_else(|| req.profile.preferred_sources.get(id));
    let conversions = Search {
        catalog,
        req,
        probes: None,
        consumable_path: Some(&trap.node_path_key),
        remaining: MAX_FINITE_EVAL_BUDGET,
        trace_costs: false,
    }
    .best(&sources, &mut path, &mut vec![root.source_id.clone()], pin)
    .map_or(0, |c| c.units.floor() as u64);
    Some(HuntSample {
        by_traps: true,
        before_restock: false,
        estimate: ready.saturating_add(conversions),
        limit: super::QUOTE_LIMIT,
    })
}

/// Use the same random stream when looking for the last funded trap.
/// A failed placement is still paid. Never turn a trap budget into a
/// guarantee of that many pelts, or disable gathering on sibling branches.
pub(super) fn funded_hunt(
    catalog: &GameCatalog,
    budget: HuntSample,
    plan: &ResolvedDagPlan,
    mut run: impl FnMut(&ResolvedDagPlan, u64) -> ChainTrialSample,
) -> ChainTrialSample {
    // A shop pack or preservation can require many attempts to locate the
    // last affordable hunt. Never repeat the entire fight for each guess.
    // Only the final, independently replayed order can establish survival.
    if plan.order_probe.is_some_and(|p| p.check_survival)
        && plan
            .nodes
            .iter()
            .any(|n| order::needs_survival_check(catalog, n))
    {
        let mut pilot = plan.clone();
        if let Some(probe) = pilot.order_probe.as_mut() {
            probe.check_survival = false;
        }
        let (units, sample) = search_hunt(budget, &pilot, |n| run(&pilot, n));
        if units == 0 || plan.cancel_token.as_ref().is_some_and(|t| t.is_cancelled()) {
            return sample;
        }
        return run(plan, units);
    }
    search_hunt(budget, plan, |n| run(plan, n)).1
}

fn search_hunt(
    budget: HuntSample,
    plan: &ResolvedDagPlan,
    mut run: impl FnMut(u64) -> ChainTrialSample,
) -> (u64, ChainTrialSample) {
    if budget.limit == 0 {
        return (0, run(0));
    }
    let first = budget.estimate.clamp(1, budget.limit);
    let mut low = 0;
    let mut high = budget.limit.saturating_add(1);
    let mut n = first;
    let mut best = None;
    loop {
        let sample = run(n);
        if sample.schedule_unresolved
            || sample.node_samples.iter().any(|s| s.duration_capped)
            || plan.cancel_token.as_ref().is_some_and(|t| t.is_cancelled())
        {
            return (n, sample);
        }
        // Never shrink an affordable order until the player survives it.
        let missing = if sample.incomplete && (sample.died || n == 1) {
            plan.unfunded_supply_path(&sample)
        } else {
            None
        };
        if sample.died && missing.is_none() {
            return (n, sample);
        }
        if sample.incomplete {
            if n == 1 {
                // No placement was funded. Keep the shortfall for the UI,
                // but roll back speculative bait, potions and other work.
                let mut empty = run(0);
                empty.incomplete = true;
                for (idx, (node, tried)) in empty
                    .node_samples
                    .iter_mut()
                    .zip(&sample.node_samples)
                    .enumerate()
                {
                    if tried.qty_demanded > tried.qty_produced
                        && missing.is_none_or(|path| plan.nodes[idx].node_path.starts_with(path))
                    {
                        node.qty_demanded = tried.qty_demanded;
                    }
                }
                return (0, empty);
            }
            high = n;
        } else {
            low = n;
            best = Some(sample);
        }
        if high <= low.saturating_add(1) {
            return (
                low,
                best.expect("a paid sample or an unfunded first attempt"),
            );
        }
        n = if low == 0 || high <= budget.limit {
            low + (high - low) / 2
        } else if low == first {
            low + 1
        } else {
            low.saturating_mul(2).min(budget.limit)
        };
    }
}

/// Bound the amount a conversion can plan to get from containers in hand.
/// An empty nest stack cannot supply seeds unless another item can yield
/// nests. Follow nested containers without assuming an unrelated harvest.
/// The actual child replay still has to roll and pay for every seed used.
pub(super) fn input_credit(
    catalog: &GameCatalog,
    plan: &ResolvedDagPlan,
    child: &ResolvedDagNode,
    available: &impl Fn(&str) -> u64,
) -> u64 {
    let unlimited = u64::MAX / 4;
    let SourceKind::Openable { container_item_id } = &child.source_kind else {
        return unlimited;
    };
    if plan
        .nodes
        .iter()
        .any(|n| n.potential_byproducts.contains(container_item_id))
    {
        return unlimited;
    }
    let mut count = available(container_item_id);
    if let Some(&i) = child.child_for_item.get(container_item_id)
        && convertible(catalog, &plan.nodes[i].source_kind)
    {
        count = count.saturating_add(input_credit(catalog, plan, &plan.nodes[i], available));
    }
    if count == 0 {
        return 0;
    }
    let Some(openable) = catalog
        .items
        .get(container_item_id)
        .and_then(|i| i.capabilities.openable.as_ref())
    else {
        return 0;
    };
    let fixed: u64 = openable
        .always_drops
        .iter()
        .filter(|d| d.item_id == child.item_id)
        .map(|d| d.quantity.max(0) as u64)
        .sum();
    let rolled = openable
        .drop_table
        .iter()
        .filter(|d| d.item_id == child.item_id && d.weight > 0.)
        .map(|d| d.min_quantity.max(d.max_quantity).max(0) as u64)
        .max()
        .unwrap_or(0);
    count
        .saturating_mul(fixed.saturating_add(rolled))
        .min(unlimited)
}

// Estimate available batches only to break ties between conversion paths.
// Actual payment, preservation, shared inputs, yields and depleted quantities
// are checked on the trial's single stock ledger.
struct Search<'a, 'p> {
    catalog: &'a GameCatalog,
    req: &'a ChainRequest,
    probes: Option<&'a probes::Scope<'p>>,
    consumable_path: Option<&'a str>,
    remaining: usize,
    trace_costs: bool,
}

struct Choice<'a> {
    source: &'a CandidateSource,
    units: f64,
    costs: Vec<Charge>,
}

impl Search<'_, '_> {
    fn path_key(&self, items: &[String]) -> String {
        match self.consumable_path {
            Some(prefix) if items.len() <= 1 => prefix.to_string(),
            Some(prefix) => format!("{prefix}/{}", node_path_key(&items[1..])),
            None => node_path_key(items),
        }
    }

    fn capacity(
        &mut self,
        kind: &SourceKind,
        items: &mut Vec<String>,
        sources: &mut Vec<String>,
    ) -> (u64, Vec<Charge>) {
        let costs = source_direct_costs(self.catalog, kind);
        let mut inputs = BTreeMap::new();
        let mut funds = BTreeMap::new();
        for cost in costs.items {
            *inputs.entry(cost.item_id).or_insert(0u64) += cost.quantity.max(0) as u64;
        }
        for cost in costs.currencies {
            *funds.entry(cost.currency_id).or_insert(0u64) += cost.quantity.max(0) as u64;
        }
        let mut charges = Vec::new();
        if self.trace_costs {
            charges.extend(funds.iter().map(|(id, &n)| Charge::currency(id, n)));
        }
        let mut count = funds
            .iter()
            .filter_map(|(id, &n)| available_stock(&self.req.profile, id, true).checked_div(n))
            .min()
            .unwrap_or(u64::MAX);
        for (id, needed) in inputs {
            if needed == 0 || count == 0 {
                continue;
            }
            let mut n = available_stock(&self.req.profile, &id, false);
            let mut conversion = None;
            if !items.contains(&id) && self.remaining > 0 {
                items.push(id.clone());
                let path = self.path_key(items);
                let subs = access::item_sources_for_chain(
                    self.catalog,
                    self.req,
                    &id,
                    Some(&path),
                    self.probes,
                );
                let pin = find_override(self.req, &path, &id)
                    .and_then(|o| o.source_id.as_ref())
                    .or_else(|| {
                        self.req.profile.preferred_sources.get(&id).filter(|sid| {
                            subs.iter().any(|c| {
                                c.source_id == sid.as_str()
                                    && compatible_preference(self.catalog, &c.kind)
                            })
                        })
                    });
                if let Some(more) = self.best(&subs, items, sources, pin) {
                    n = n.saturating_add(more.units.floor() as u64);
                    if self.trace_costs && more.units > 0. {
                        conversion = Some(Charge::conversion(&id, needed, more));
                    }
                }
                items.pop();
            }
            if self.trace_costs {
                charges.push(conversion.unwrap_or_else(|| Charge::item(&id, needed)));
            }
            count = count.min(n / needed);
        }
        (if count == u64::MAX { 0 } else { count }, charges)
    }

    fn best<'a>(
        &mut self,
        candidates: &'a [CandidateSource],
        items: &mut Vec<String>,
        sources: &mut Vec<String>,
        pin: Option<&String>,
    ) -> Option<Choice<'a>> {
        let path = self.path_key(items);
        let mut best: Option<Choice<'a>> = None;
        for c in candidates {
            if self.remaining == 0 {
                break;
            }
            if pin.is_some_and(|p| p != &c.source_id)
                || self.probes.is_some_and(|s| s.avoids(&c.source_id))
                || !(self.req.preview_locked || c.status.is_unlocked())
                || !is_repeatable_source(self.catalog, c)
                || !convertible(self.catalog, &c.kind)
                || source_would_cycle(
                    self.catalog,
                    self.req,
                    items.last()?,
                    Some(&path),
                    c,
                    items,
                    sources,
                )
            {
                continue;
            }
            self.remaining -= 1;
            sources.push(c.source_id.clone());
            let (batches, costs) = self.capacity(&c.kind, items, sources);
            sources.pop();
            let units = batches as f64 * c.expected_quantity_per_action.unwrap_or(1.);
            if best.as_ref().is_none_or(|previous| units > previous.units) {
                best = Some(Choice {
                    source: c,
                    units,
                    costs,
                });
            }
        }
        best
    }
}

pub(super) fn select(
    catalog: &GameCatalog,
    req: &ChainRequest,
    candidates: &[CandidateSource],
    items: &mut Vec<String>,
    sources: &mut Vec<String>,
    probes: Option<&probes::Scope<'_>>,
) -> Option<CandidateSource> {
    let mut search = Search {
        catalog,
        req,
        probes,
        consumable_path: None,
        remaining: MAX_FINITE_EVAL_BUDGET,
        trace_costs: false,
    };
    search
        .best(candidates, items, sources, None)
        .map(|c| c.source.clone())
}

/// Individual conversion capacity assumes exclusive access to its inputs.
/// If two branches spend the same stack, replay alternate conversions of
/// the affected intermediates on the complete order. An unsuccessful order
/// has no committed debits, so in that case check all automatic branches.
pub(crate) fn competing_orders(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    samples: &[ChainTrialSample],
) -> Vec<(f64, String, String)> {
    let empty = samples.iter().all(|s| s.output_quantity <= 0.);
    let mut contested = BTreeSet::new();
    if !empty {
        let mut used = BTreeSet::new();
        let mut multiple = BTreeSet::new();
        for node in &plan.nodes {
            if node.parent_idx.is_some() && !used.insert(&node.item_id) {
                multiple.insert(&node.item_id);
            }
        }
        for payment in &plan.nodes {
            if !multiple.contains(&payment.item_id) && payment.shared_stock_items.is_empty() {
                continue;
            }
            let mut parent = payment.parent_idx;
            while let Some(i) = parent {
                if !contested.insert(i) {
                    break;
                }
                parent = plan.nodes[i].parent_idx;
            }
        }
    }
    let mut result = Vec::new();
    for node in &plan.nodes {
        if node.parent_idx.is_none()
            || node.is_currency
            || node.is_self_sustain_consumable
            || node.selection_reason != SourceSelectionReason::AutoOptimized
            || (!empty && !contested.contains(&node.idx))
        {
            continue;
        }
        let used: f64 = samples
            .iter()
            .map(|s| s.node_samples[node.idx].qty_farmed)
            .sum();
        // The last successful batch may have spent only banked intermediates.
        // A conversion that competes with the parent for the last ingredient
        // can still be exactly what prevented the *next* batch.
        if !empty
            && used == 0.
            && !samples
                .iter()
                .any(|s| s.node_samples[node.idx].qty_demanded > 0.)
        {
            continue;
        }
        let sources = access::item_sources_for_chain(
            catalog,
            req,
            &node.item_id,
            Some(&node.node_path_key),
            None,
        );
        for source in sources {
            if source.source_id != node.source_id
                && source.status.is_unlocked()
                && convertible(catalog, &source.kind)
                && is_repeatable_source(catalog, &source)
            {
                result.push((used, node.node_path_key.clone(), source.source_id));
            }
        }
    }
    result
}

/// A failed stock probe is rolled back in full. Explain why it made nothing
/// without treating the rejected probe's hypothetical bill as an actual debit.
pub(super) fn shortage(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
) -> String {
    let mut pending = vec![plan.root_idx];
    while let Some(idx) = pending.pop() {
        let node = &plan.nodes[idx];
        if let Some(id) = hunt_trap(catalog, req, node)
            && available_stock(&req.profile, id, false) == 0
            && let Some(&trap) = node.child_for_consumable.get(id)
        {
            if convertible(catalog, &plan.nodes[trap].source_kind) {
                pending.push(trap);
            } else {
                return format!(
                    "Max From Stock needs {}. Stock a compatible trap or use Target Quantity to include gathering.",
                    plan.nodes[trap].display_name
                );
            }
        }
        let costs = source_direct_costs(catalog, &node.source_kind);
        for input in costs.items {
            let id = &input.item_id;
            let stock = available_stock(&req.profile, id, false);
            if stock >= input.quantity.max(0) as u64 {
                continue;
            }
            let Some(&child_idx) = node.child_for_item.get(id) else {
                continue;
            };
            let child = &plan.nodes[child_idx];
            if convertible(catalog, &child.source_kind) {
                pending.push(child_idx);
            } else {
                let reason = if matches!(child.source_kind, SourceKind::UseBankStock) {
                    "no available conversion".to_string()
                } else {
                    format!("{} cannot replenish it here", child.source_label)
                };
                return format!(
                    "Max From Stock could not complete a batch. Check {} ({} in stock, {}). Use Target Quantity to include gathering.",
                    child.display_name, stock, reason
                );
            }
        }
        for payment in costs.currencies {
            let id = &payment.currency_id;
            if available_stock(&req.profile, id, true) < payment.quantity.max(0) as u64 {
                return format!(
                    "Max From Stock could not cover the {} cost for {}.",
                    display_name_for_item_or_currency(catalog, id, true),
                    node.display_name
                );
            }
        }
    }
    "Max From Stock could not complete a batch. Check available inputs, quantities and unlocks, or use Target Quantity to include gathering.".into()
}

/// Estimate the first failing *action* from the actual yield of the scarce
/// intermediate. Replaying just the parent with this cap accounts for the
/// preservation sequence, including ingredients held but not spent. This is
/// a search hint only. Both sides of the boundary must still pay the full bill.
pub(super) fn boundary(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    samples: &[NodeTrialSample],
    reached: u64,
    trial_seed: u64,
) -> Option<u64> {
    let root = &plan.nodes[plan.root_idx];
    let parent = &samples[plan.root_idx];
    if reached <= 1 {
        return None;
    }
    let (child, supplied, need) = parent
        .input_demands
        .iter()
        .filter_map(|(&idx, &need)| {
            let input = &samples[idx];
            let supplied = (input.qty_from_bank as u64).saturating_add(input.qty_farmed as u64);
            (supplied > 0 && supplied < need).then_some((idx, supplied, need))
        })
        .max_by_key(|&(idx, _, _)| samples[idx].actions_completed as u64)?;
    // Preserve the original search order if one branch could supply another
    // as a side effect. Ignore only empty, unsourceable containers.
    if plan.nodes.iter().any(|n| {
        if n.parent_idx
            .is_some_and(|i| matches!(plan.nodes[i].source_kind, SourceKind::Passive { .. }))
            && samples[n.idx].actions_completed == 0.
            && input_credit(catalog, plan, n, &|id| {
                available_stock(&plan.active_working_profile, id, false)
            }) == 0
        {
            return false;
        }
        n.potential_byproducts
            .iter()
            .any(|id| plan.nodes.iter().any(|input| input.item_id == *id))
    }) {
        return None;
    }
    let guess = (reached as u128 * supplied as u128 / need as u128) as u64;
    let Some(target) = source_kind_to_skill_target(
        catalog,
        &root.source_kind,
        root.fishing_priority_product_id.as_deref(),
        root.artisan_reward_mode_id.as_deref(),
    ) else {
        return Some(guess);
    };
    if !matches!(root.source_kind, SourceKind::Recipe { .. }) || samples[child].qty_farmed <= 0. {
        return Some(guess);
    }
    let mut ledger = TrialStockLedger::from_profile(&plan.active_working_profile);
    for (id, &i) in &root.child_for_item {
        if i == child {
            ledger.stock_overrides.insert(id.clone(), supplied);
        } else if !plan.nodes[i].is_currency && convertible(catalog, &plan.nodes[i].source_kind) {
            ledger.credit_item(id, u64::MAX / 4);
        }
    }
    let cfg = SkillSimConfig {
        cancel_token: plan.cancel_token.clone(),
        stop_condition: StopCondition::Actions(reached),
        progression_mode: req.effective_progression_mode(),
        max_duration_hours: 1_000.,
        enforce_ingredient_stock: true,
        time_weather: req.time_weather.clone(),
        ignore_unlock_requirements: req.preview_locked,
        evaluate_mastery_hints: false,
        collect_stat_provenance: false,
        ..SkillSimConfig::default()
    };
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(trial_seed);
    let loadout = prepare_sim_loadout(catalog, root, &ledger, None);
    let sim_profile = ledger.active_profile_for_sim();
    let outcome = simulate_skill_trial(catalog, &sim_profile, &loadout, &target, &cfg, &mut rng);
    Some(outcome.actions_completed)
}
