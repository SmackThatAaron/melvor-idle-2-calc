//! Sell a new harvest to pay a finite GP shortfall. A sale is a separate
//! manual step. No saved bank stock or other branch's output is liquidated.
use super::*;

pub(crate) fn sale_sources(
    catalog: &GameCatalog,
    req: &ChainRequest,
    currency_id: &str,
) -> Vec<CandidateSource> {
    currency_sources(catalog, req, currency_id, None, None)
        .into_iter()
        .filter(|s| matches!(s.kind, SourceKind::SellItem { .. }))
        .collect()
}

pub(super) fn currency_sources(
    catalog: &GameCatalog,
    req: &ChainRequest,
    currency_id: &str,
    path: Option<&str>,
    probes: Option<&probes::Scope<'_>>,
) -> Vec<CandidateSource> {
    let canonical_currency = resolve_catalog_currency_id(catalog, currency_id).unwrap_or(
        if is_gp_currency(currency_id) {
            "MelvorBase:GoldPieces"
        } else {
            currency_id
        },
    );
    let mut candidates =
        access::currency_sources_for_chain(catalog, req, canonical_currency, path, probes);
    if !req.funds_gold() || !is_gp_currency(canonical_currency) {
        return candidates;
    }
    let mut offer = |item_id: &str, skill: &str, recipe: &str, requirements: Vec<Requirement>| {
        let Some(item) = catalog.items.get(item_id) else {
            return;
        };
        if !is_gp_currency(&item.sells_for.currency_id)
            || item.sells_for.quantity <= 0
            || req.profile.locked_bank_items.contains(item_id)
            || should_keep_byproduct(req, None, item_id)
            || !evaluate_requirements_with_lookup(
                &requirements,
                &req.profile,
                catalog.acquisition_index.lookup(),
            )
            .is_unlocked()
        {
            return;
        }
        let harvest_source_id = format!("gather:MelvorBase:{skill}:{recipe}");
        // The dedicated child must harvest new units. Check its own
        // full path before the currency source is priced or selected, so
        // even an explicit sale cannot silently replace a bank-only pin.
        let pin = path
            .filter(|_| !req.node_overrides.is_empty())
            .and_then(|key| req.node_overrides.get(&format!("{key}/{item_id}")))
            .or_else(|| req.node_overrides.get(item_id))
            .and_then(|o| o.source_id.as_ref())
            .or_else(|| req.profile.preferred_sources.get(item_id));
        if pin.is_some_and(|s| s != &harvest_source_id) {
            return;
        }
        candidates.push(CandidateSource {
            source_id: format!("sell:{harvest_source_id}:{item_id}"),
            kind: SourceKind::SellItem {
                item_id: item_id.into(),
                harvest_source_id,
            },
            label: format!("Sell {} for GP", item.display_name),
            skill_id: None,
            expected_quantity_per_action: Some(item.sells_for.quantity as f64),
            status: RequirementStatus::Unlocked,
        });
    };
    for r in catalog
        .woodcutting_recipes
        .values()
        .filter(|r| r.category.as_deref() == Some("MelvorBase:Trees"))
    {
        offer(
            &r.product.item_id,
            "Woodcutting",
            &r.id,
            catalog.effective_woodcutting_recipe_requirements(r),
        );
    }
    for r in catalog.mining_recipes.values().filter(|r| {
        r.category.as_deref() == Some("MelvorBase:Ore") && r.product.item_id.ends_with("Ore")
    }) {
        offer(
            &r.product.item_id,
            "Mining",
            &r.id,
            catalog.effective_mining_recipe_requirements(r),
        );
    }
    for r in catalog
        .fishing_recipes
        .values()
        .filter(|r| r.location != "MelvorBase:LifebinderPool")
    {
        for fish in r.random_products.iter().filter(|p| p.weight > 0.) {
            offer(
                &fish.item_id,
                "Fishing",
                &r.id,
                catalog.effective_fishing_recipe_requirements(r),
            );
        }
    }
    candidates
}

pub(super) fn harvest(
    catalog: &GameCatalog,
    req: &ChainRequest,
    sale: &SourceKind,
) -> Option<CandidateSource> {
    let SourceKind::SellItem {
        item_id,
        harvest_source_id,
    } = sale
    else {
        return None;
    };
    catalog
        .acquisition_index
        .sources_for_item(item_id, &req.profile, false)
        .into_iter()
        .find(|s| {
            &s.source_id == harvest_source_id && matches!(s.kind, SourceKind::Gathering { .. })
        })
}

pub(super) fn price(catalog: &GameCatalog, id: &str) -> u64 {
    // Installed bank sales have no price modifiers. Convert the unit amount
    // before multiplying, independently of opportunity or opening value.
    catalog
        .items
        .get(id)
        .filter(|i| is_gp_currency(&i.sells_for.currency_id))
        .map_or(0, |i| i.sells_for.quantity.max(0) as u64)
}
