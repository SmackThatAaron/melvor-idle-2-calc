//! Two unlocked recipes can draw on different stocks of raw materials.
//! Keep the original path (including its bank draw) and try additional
//! directly funded batches. Only a better whole-order replay can select them.
use super::*;

fn active_recipe(catalog: &GameCatalog, kind: &SourceKind) -> bool {
    matches!(kind, SourceKind::Recipe { .. })
        && source_kind_to_passive_target(kind, None).is_none()
        && !source_direct_costs(catalog, kind).items.is_empty()
}

/// A sibling can produce the first unit of an ingredient even when the
/// initial bank holds none. This check only admits a candidate for replay.
/// The stock ledger still requires the actual drop before use.
fn can_draw_side_drops(
    catalog: &GameCatalog,
    req: &ChainRequest,
    base: &ResolvedDagPlan,
    node: &ResolvedDagNode,
    kind: &SourceKind,
) -> bool {
    let costs = source_direct_costs(catalog, kind);
    costs.currencies.iter().all(|c| {
        c.quantity <= 0 || available_stock(&req.profile, &c.currency_id, true) >= c.quantity as u64
    }) && costs.items.iter().all(|c| {
        c.quantity <= 0
            || available_stock(&req.profile, &c.item_id, false) >= c.quantity as u64
            || base.nodes.iter().any(|n| {
                !n.node_path.starts_with(&node.node_path)
                    && node.can_use_byproduct_of(n)
                    && n.potential_byproducts.contains(&c.item_id)
            })
    })
}

pub(crate) fn with_stock_supplements(
    catalog: &GameCatalog,
    req: &ChainRequest,
    probes: &probes::ProbeBook,
    base: &ResolvedDagPlan,
) -> Option<ResolvedDagPlan> {
    let mut result = None;
    let mut choices = choices::Choices::default();
    let mut optimizer = DagOptimizer::new(
        catalog,
        req,
        Some(probes),
        base.target_skill_id.clone(),
        &mut choices,
        None,
    );
    let scope = probes.scope(catalog, req);
    let mut count = 0;
    for node in &base.nodes {
        let Some(parent) = node.parent_idx else {
            continue;
        };
        if node.is_currency
            || node.is_self_sustain_consumable
            || node.cycle_detected
            || node.selection_reason != SourceSelectionReason::AutoOptimized
            || !active_recipe(catalog, &node.source_kind)
            || node.override_cfg.is_some()
        {
            continue;
        }
        let mut items = vec![node.item_id.clone()];
        let mut sources = Vec::new();
        let mut ancestor = Some(parent);
        while let Some(i) = ancestor {
            items.push(base.nodes[i].item_id.clone());
            sources.push(base.nodes[i].source_id.clone());
            ancestor = base.nodes[i].parent_idx;
        }
        items.reverse();
        sources.reverse();
        let mut stock = Search {
            catalog,
            req,
            probes: Some(&scope),
            consumable_path: None,
            remaining: 0,
            trace_costs: false,
        };
        for alt in catalog
            .acquisition_index
            .sources_for_item(&node.item_id, &req.profile, false)
        {
            if alt.source_id == node.source_id
                || !alt.status.is_unlocked()
                || alt.expected_quantity_per_action.is_some_and(|q| q <= 0.)
                || scope.avoids(&alt.source_id)
                || !active_recipe(catalog, &alt.kind)
                || !is_repeatable_source(catalog, &alt)
                || source_would_cycle(
                    catalog,
                    req,
                    &node.item_id,
                    Some(&node.node_path_key),
                    &alt,
                    &items,
                    &sources,
                )
                || (stock.capacity(&alt.kind, &mut items, &mut sources).0 == 0
                    && !can_draw_side_drops(catalog, req, base, node, &alt.kind))
            {
                continue;
            }
            let plan = result.get_or_insert_with(|| base.clone());
            let before = plan.nodes.len();
            items.pop();
            let idx = expand_dag_node(
                catalog,
                req,
                &mut optimizer,
                &mut plan.nodes,
                Some(parent),
                base.nodes[parent].node_path.clone(),
                node.item_id.clone(),
                false,
                false,
                Some((alt, SourceSelectionReason::StockSupplement, false, None)),
                None,
                &mut items,
                &mut sources,
            );
            items.push(node.item_id.clone());
            if !plan.nodes[idx].can_produce_target || !plan.nodes[idx].self_sustain_items.is_empty()
            {
                plan.nodes.truncate(before);
                continue;
            }
            // child_for_item continues to own the one bank draw for this
            // ingredient. children lists every source for reports and timing.
            plan.nodes[parent].children.push(idx);
            // A new branch can change the side-drop order of any ancestor.
            plan.supply_orders.take();
            plan.stock_batch = true;
            count += 1;
            if count == 8 {
                return result;
            }
        }
    }
    result.filter(|_| count > 0)
}

/// Only an additional, bank-first order can use the stock trial. A costly
/// second resolution is unnecessary unless an ingredient really needs work
/// and has two eligible ways to make it. Keep any source choices binding.
pub(crate) fn quantity_mix_candidate(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    samples: &[ChainTrialSample],
) -> bool {
    let root = &plan.nodes[plan.root_idx];
    if !matches!(req.mode, CalcMode::TargetQuantity(q) if q > 0)
        || req.preview_locked
        || req.self_supply_quantity
        || root.use_bank_first
        || !active_recipe(catalog, &root.source_kind)
        || matches!(&root.source_kind, SourceKind::Recipe {skill_id,..} if skill_id == "MelvorBase:ItemUpgrade")
        || req
            .node_overrides
            .iter()
            .any(|(k, c)| k != &root.node_path_key && c.use_bank_first == Some(false))
    {
        return false;
    }
    plan.nodes.iter().any(|n| {
        n.parent_idx.is_some()
            && !n.is_currency
            && !n.is_self_sustain_consumable
            && n.selection_reason == SourceSelectionReason::AutoOptimized
            && !req.profile.preferred_sources.contains_key(&n.item_id)
            && samples.iter().any(|s| {
                let row = &s.node_samples[n.idx];
                row.qty_demanded > row.qty_from_bank + row.qty_from_side_drops
            })
            && catalog
                .acquisition_index
                .sources_for_item(&n.item_id, &req.profile, false)
                .iter()
                .filter(|s| s.status.is_unlocked() && active_recipe(catalog, &s.kind))
                .nth(1)
                .is_some()
    })
}
