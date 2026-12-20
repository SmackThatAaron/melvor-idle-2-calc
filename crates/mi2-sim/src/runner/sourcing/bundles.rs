//! Unit prices miss the value of a pack that supplies two ingredients
//! together. Test both directions against the actual bill and sale ledger.
use super::*;

enum Candidate {
    Spent(BTreeSet<String>),
    Pack(String, String),
}

fn candidates(
    catalog: &GameCatalog,
    req: &ChainRequest,
    probes: &ProbeBook,
    plan: &ResolvedDagPlan,
    samples: &[ChainTrialSample],
) -> Vec<Candidate> {
    let mut out = vec![];
    let mut spent = BTreeSet::new();
    for n in &plan.nodes {
        if n.parent_idx.is_some()
            && n.selection_reason == SourceSelectionReason::AutoOptimized
            && matches!(
                n.source_kind,
                SourceKind::ShopPurchase { .. } | SourceKind::Openable { .. }
            )
        {
            if n.potential_byproducts.is_empty() {
                continue;
            }
            for s in samples.iter().filter(|s| !s.side_drops_credited.is_empty()) {
                let extras = &s.node_samples[n.idx].byproducts_produced;
                for id in extras.keys() {
                    if s.side_drops_credited.get(id).is_some_and(|&v| v > 0.) {
                        spent.insert(id.clone());
                    }
                }
            }
        }
    }
    if !spent.is_empty() {
        out.push(Candidate::Spent(spent));
    }
    // A pack can also be cheaper than two individually optimal singles.
    // Only inspect siblings for which we actually have to buy supplies.
    let paid = |idx: usize| {
        plan.nodes[idx].selection_reason == SourceSelectionReason::AutoOptimized
            && samples
                .iter()
                .any(|s| s.node_samples[idx].actions_completed > 0.)
    };
    for parent in &plan.nodes {
        if parent.child_for_item.len() < 2 {
            continue;
        }
        for &idx in parent.child_for_item.values() {
            let child = &plan.nodes[idx];
            if !matches!(child.source_kind, SourceKind::ShopPurchase { .. }) || !paid(idx) {
                continue;
            }
            for src in catalog.acquisition_index.sources_for_item(
                &child.item_id,
                &req.profile,
                req.preview_locked,
            ) {
                let SourceKind::ShopPurchase { purchase_id } = &src.kind else {
                    continue;
                };
                if src.source_id == child.source_id
                    || probes.avoided_sources.contains(&src.source_id)
                    || !crate::chain::is_repeatable_source(catalog, &src)
                {
                    continue;
                }
                let Some(pack) = catalog.shop_purchases.get(purchase_id) else {
                    continue;
                };
                if pack.provides.items.iter().any(|it| {
                    it.item_id != child.item_id
                        && it.quantity > 0
                        && parent
                            .child_for_item
                            .get(&it.item_id)
                            .copied()
                            .is_some_and(paid)
                }) {
                    out.push(Candidate::Pack(child.node_path_key.clone(), src.source_id));
                    if out.len() == 3 {
                        return out;
                    }
                }
            }
        }
    }
    out
}

impl SimRunner {
    pub(super) fn compare_bundles(
        &self,
        req: &ChainRequest,
        token: &SimJobToken,
        probes: &ProbeBook,
        plan: &mut ResolvedDagPlan,
        samples: &mut Vec<ChainTrialSample>,
        choice: &mut MaterialChoice,
    ) -> Result<(), SimError> {
        for candidate in candidates(&self.catalog, req, probes, plan, samples) {
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            let mut probe = req.clone();
            let root = &plan.nodes[plan.root_idx];
            keep_method(&mut probe, root);
            let mut reserved;
            let mut prices = probes;
            let forced = match candidate {
                Candidate::Spent(items) => {
                    // For the price estimate only, remove the sale credit
                    // for outputs that supplied another part of this order.
                    reserved = probes.clone();
                    reserved.reserved_outputs.extend(items);
                    prices = &reserved;
                    None
                }
                Candidate::Pack(path, id) => {
                    let Some(node) = plan.nodes.iter().find(|n| n.node_path_key == path) else {
                        continue;
                    };
                    let mut cfg = node.override_cfg.clone().unwrap_or_default();
                    cfg.source_id = Some(id.clone());
                    probe.node_overrides.insert(path, cfg);
                    Some((node, id))
                }
            };
            let Ok(mut other) = resolve_dag_plan_with_probes(
                &self.catalog,
                &probe,
                Some(&self.cache),
                Some(prices),
            ) else {
                continue;
            };
            if other.nodes[other.root_idx].source_id != root.source_id
                || same_suppliers(plan, &other)
            {
                continue;
            }
            restore_method_selection(&mut other, root);
            if let Some((original, id)) = forced {
                let Some(node) = other
                    .nodes
                    .iter_mut()
                    .find(|n| n.node_path_key == original.node_path_key && n.source_id == id)
                else {
                    continue;
                };
                node.override_cfg.clone_from(&original.override_cfg);
                node.selection_reason = original.selection_reason;
            }
            other.est_steady_root_qty = plan.est_steady_root_qty;
            if let Some(trials) = self.sample_suppliers(req, token, &other, samples.len())?
                && Score::of(&trials).improves(&Score::of(samples), req.objective)
            {
                choice.replace(plan, samples, other, trials);
            }
        }
        Ok(())
    }
}
