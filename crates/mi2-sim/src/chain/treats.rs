//! A treat can improve production independently of the animal's required
//! purchase costs and feed. Missing optional bonuses must never stall a pen.
use super::*;

pub(super) fn configure(
    demand: &mut PassiveDemand,
    ov: Option<&ChainNodeOverride>,
    allow_stock: bool,
) {
    if matches!(demand.target, PassiveTarget::Ranching { .. }) {
        let extra = ov.map(|o| o.supplied_treats.clone()).unwrap_or_default();
        demand.use_treats = allow_stock || !extra.is_empty();
        demand.supplied_treats = Some(extra);
    }
}

fn optional(animal: &mi2_data::RanchingAnimal, id: &str) -> bool {
    !animal
        .eats
        .iter()
        .chain(&animal.purchase_costs.items)
        .any(|i| i.item_id == id)
}

pub(super) fn bank_only(catalog: &GameCatalog, demand: &PassiveDemand, id: &str) -> bool {
    let PassiveTarget::Ranching { animal_id, .. } = &demand.target else {
        return false;
    };
    demand
        .supplied_treats
        .as_ref()
        .is_some_and(|s| !s.contains(id))
        && catalog
            .ranching_animals
            .get(animal_id)
            .is_some_and(|a| a.treats.iter().any(|t| t.item_id == id) && optional(a, id))
}

/// Attach an actual spending row for each enabled treat we can use. A
/// stock-only row never grows a speculative subtree for a missing flower.
pub(super) fn attach(
    catalog: &GameCatalog,
    req: &ChainRequest,
    node: &ResolvedDagNode,
    costs: &mut CostBundle,
) -> BTreeSet<String> {
    let mut bank_only = BTreeSet::new();
    let SourceKind::Passive {
        skill_id,
        recipe_id,
    } = &node.source_kind
    else {
        return bank_only;
    };
    if skill_id != "MelvorBase:Ranching" {
        return bank_only;
    }
    let Some(animal) = catalog.ranching_animals.get(recipe_id) else {
        return bank_only;
    };
    let allow_stock = should_use_bank_first(req, false, None, false, false);
    for treat in &animal.treats {
        let id = &treat.item_id;
        if !optional(animal, id) || req.profile.ranching.blacklisted_treats.contains(id) {
            continue;
        }
        let supplied = node
            .override_cfg
            .as_ref()
            .is_some_and(|o| o.supplied_treats.contains(id));
        if !supplied {
            if !allow_stock
                || available_stock(&req.profile, id, false) < treat.quantity.max(1) as u64
            {
                continue;
            }
            bank_only.insert(id.clone());
        }
        costs.items.push(ItemQty {
            item_id: id.clone(),
            quantity: treat.quantity.max(1),
        });
    }
    bank_only
}
