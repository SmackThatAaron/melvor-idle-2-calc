use super::*;

/// Trap selection is automatic even in the XP and money guides. A fast
/// quote that needs a deadly resupply should not displace a viable setup.
pub(super) fn prefer(
    candidate: &SkillRankingRow,
    current: &SkillRankingRow,
    objective: ObjectiveMetric,
) -> bool {
    let usable = |row: &SkillRankingRow| {
        (
            row.blocked_reason.is_none(),
            !row.lethal_oneshot_warning && row.death_probability == 0.,
        )
    };
    usable(candidate)
        .cmp(&usable(current))
        .then_with(|| {
            current
                .death_probability
                .total_cmp(&candidate.death_probability)
        })
        .then_with(|| compare_rankings(candidate, current, objective))
        .is_gt()
}

/// An openable can be the only unlocked source of a trap even when the
/// player has no way to obtain the container. Show a direct unlock as well
/// as the actual shortfall. These are prerequisites, not funded routes.
pub(super) fn trap_advice(
    catalog: &GameCatalog,
    req: &ChainRequest,
    root: &NodeReport,
    mut reason: String,
) -> String {
    let ChainTarget::SkillAction(SkillActionTarget::Hunting { animal_id }) = &req.target else {
        return reason;
    };
    let Some(animal) = catalog.hunting_animals.get(animal_id) else {
        return reason;
    };
    let Some(kind) = animal.trap_type.as_deref() else {
        return reason;
    };
    if req.preview_locked || root.actions_completed > 0. {
        return reason;
    }
    let compatible = |it: &mi2_data::Item| {
        it.capabilities
            .hunting_trap
            .as_ref()
            .is_some_and(|t| t.trap_type == kind)
    };
    if !root.children.is_empty()
        && !root.children.iter().any(|n| {
            n.qty_demanded > n.qty_produced + 1e-9
                && catalog.items.get(&n.item_id).is_some_and(compatible)
        })
    {
        return reason;
    }

    let describe = |status: &RequirementStatus| {
        status
            .unmet()
            .iter()
            .map(|g| g.description.as_str())
            .collect::<Vec<_>>()
            .join(" and ")
    };
    // Prefer the lowest locked recipe level. A stable item ID breaks ties
    // for traps sold in different shop tiers with the same guild gate.
    let mut options = BTreeMap::new();
    for it in catalog.items.values().filter(|it| compatible(it)) {
        for source in catalog
            .acquisition_index
            .sources_for_item(&it.id, &req.profile, true)
        {
            let label = match source.kind {
                SourceKind::Recipe { .. } => "Crafting",
                SourceKind::ShopPurchase { .. } => "Buying",
                _ => continue,
            };
            if source.status.is_unlocked() {
                continue;
            }
            let level = source
                .status
                .unmet()
                .iter()
                .filter(|u| u.kind == "Level")
                .filter_map(|u| u.required.map(|n| n as u32))
                .max()
                .unwrap_or(0);
            let option = (
                level,
                source.status.unmet().len(),
                &it.id,
                &it.display_name,
                describe(&source.status),
            );
            let entry = options.entry(label).or_insert_with(|| option.clone());
            if option < *entry {
                *entry = option;
            }
        }
    }
    for (label, (_, _, _, name, unmet)) in options {
        reason.push_str(&format!(" {label} {name} requires {unmet}."));
    }
    if animal.enable_trapless {
        let status = evaluate_requirements(&animal.trapless_requirements, &req.profile, catalog);
        if status.is_unlocked() {
            reason.push_str(" Trapless is unlocked for this animal.");
        } else {
            reason.push_str(&format!(" Trapless requires {}.", describe(&status)));
        }
    }
    reason
}
