//! Source eligibility and available kits stay fixed while quoting an order.
//! Demand, bank withdrawals, cycle pruning and winner selection still depend
//! on the branch and are evaluated by DagOptimizer.
use super::*;
use std::sync::Arc;

use rustc_hash::FxHashMap;

type Candidates = Arc<[CandidateSource]>;
type Kits = Arc<[(String, SkillLoadout)]>;

#[derive(Default)]
pub(super) struct Choices {
    pub(super) bank_values: FxHashMap<String, f64>,
    pub(super) items: FxHashMap<String, Candidates>,
    pub(super) currencies: FxHashMap<String, Candidates>,
    pub(super) hunts: FxHashMap<String, Kits>,
    /// Per-unit direct hunt duration before traps and bait. Zero when a
    /// non-hunting supply is possible.
    pub(super) hunt_floors: FxHashMap<String, f64>,
    pub(super) harvests: FxHashMap<String, Option<Arc<CandidateSource>>>,
}

impl DagOptimizer<'_> {
    /// A path pin applies only to its own subtree. A purchase in another
    /// ingredient's path cannot affect this list or any of its children.
    pub(super) fn pinned_branch(&self, id: &str, path: Option<&str>) -> bool {
        let Some(path) = path else { return false };
        if path
            .strip_prefix(id)
            .is_some_and(|tail| tail.starts_with('/'))
            && self.req.node_overrides.contains_key(id)
        {
            // find_override suppresses a root loadout on a repeated item.
            return true;
        }
        self.has_path_overrides
            && self.req.node_overrides.keys().any(|pin| {
                pin.strip_prefix(path)
                    .is_some_and(|tail| tail.is_empty() || tail.starts_with('/'))
            })
    }

    pub(super) fn bank_value(&mut self, id: &str) -> f64 {
        if let Some(value) = self.choices.bank_values.get(id) {
            return *value;
        }
        if let Some(shared) = self.shared_prices
            && let Some(value) = shared
                .choices
                .read()
                .ok()
                .and_then(|g| g.bank_values.get(id).copied())
        {
            self.choices.bank_values.insert(id.to_owned(), value);
            return value;
        }
        let value = item_opportunity_value_gp(self.catalog, id);
        self.choices.bank_values.insert(id.to_owned(), value);
        if let Some(shared) = self.shared_prices {
            shared
                .write_choices()
                .bank_values
                .entry(id.to_owned())
                .or_insert(value);
        }
        value
    }

    pub(super) fn candidates(
        &mut self,
        id: &str,
        currency: bool,
        path: Option<&str>,
    ) -> Candidates {
        // A path-specific pin can exclude the dedicated harvest for a sale
        // or override a Thieving access consumable mode on one branch.
        if self.pinned_branch(id, path) {
            return if currency {
                sales::currency_sources(self.catalog, self.req, id, path, self.probes.as_ref())
                    .into()
            } else {
                access::item_sources_for_chain(
                    self.catalog,
                    self.req,
                    id,
                    path,
                    self.probes.as_ref(),
                )
                .into()
            };
        }
        let cache = if currency {
            &mut self.choices.currencies
        } else {
            &mut self.choices.items
        };
        if let Some(hit) = cache.get(id) {
            return hit.clone();
        }
        if let Some(shared) = self.shared_prices
            && let Some(hit) = shared.choices.read().ok().and_then(|g| {
                if currency {
                    g.currencies.get(id).cloned()
                } else {
                    g.items.get(id).cloned()
                }
            })
        {
            cache.insert(id.to_owned(), hit.clone());
            return hit;
        }
        let result: Candidates = if currency {
            sales::currency_sources(self.catalog, self.req, id, path, self.probes.as_ref())
        } else {
            access::item_sources_for_chain(self.catalog, self.req, id, path, self.probes.as_ref())
        }
        .into();
        cache.insert(id.to_owned(), result.clone());
        if let Some(shared) = self.shared_prices
            && !self
                .probes
                .as_ref()
                .and_then(probes::Scope::token)
                .is_some_and(crate::runner::SimJobToken::is_cancelled)
        {
            let mut g = shared.write_choices();
            let dst = if currency {
                &mut g.currencies
            } else {
                &mut g.items
            };
            dst.entry(id.to_owned()).or_insert_with(|| result.clone());
        }
        result
    }

    pub(super) fn harvest_for_sale(
        &mut self,
        sale: &CandidateSource,
    ) -> Option<Arc<CandidateSource>> {
        if let Some(hit) = self.choices.harvests.get(&sale.source_id) {
            return hit.clone();
        }
        if let Some(shared) = self.shared_prices
            && let Some(hit) = shared
                .choices
                .read()
                .ok()
                .and_then(|g| g.harvests.get(&sale.source_id).cloned())
        {
            self.choices
                .harvests
                .insert(sale.source_id.clone(), hit.clone());
            return hit;
        }
        let result = sales::harvest(self.catalog, self.req, &sale.kind).map(Arc::new);
        self.choices
            .harvests
            .insert(sale.source_id.clone(), result.clone());
        if let Some(shared) = self.shared_prices {
            shared
                .write_choices()
                .harvests
                .entry(sale.source_id.clone())
                .or_insert_with(|| result.clone());
        }
        result
    }

    pub(super) fn kits(&mut self, animal: &mi2_data::HuntingAnimal) -> Kits {
        if let Some(hit) = self.choices.hunts.get(&animal.id) {
            return hit.clone();
        }
        if let Some(shared) = self.shared_prices
            && let Some(hit) = shared
                .choices
                .read()
                .ok()
                .and_then(|g| g.hunts.get(&animal.id).cloned())
        {
            self.choices.hunts.insert(animal.id.clone(), hit.clone());
            return hit;
        }
        let kits: Kits = crate::mastery::supplies::hunting_setups_with_preview(
            self.catalog,
            &self.req.profile,
            animal,
            self.req.preview_locked,
        )
        .into();
        self.choices.hunts.insert(animal.id.clone(), kits.clone());
        if let Some(shared) = self.shared_prices {
            shared
                .write_choices()
                .hunts
                .entry(animal.id.clone())
                .or_insert_with(|| kits.clone());
        }
        kits
    }
}

#[test]
fn only_overlapping_paths_and_repeated_root_pins_bypass_choice_reuse() {
    let mut request = ChainRequest::new(
        PlayerProfile::default(),
        ChainTarget::Item {
            item_id: "Root".into(),
        },
    );
    for key in ["Root", "Root/Fee/GP/Ore", "Root/Feed", "Milk"] {
        request
            .node_overrides
            .insert(key.into(), Default::default());
    }
    let catalog = GameCatalog::default();
    let mut choices = Choices::default();
    let opt = DagOptimizer::new(&catalog, &request, None, None, &mut choices, None);
    for path in [
        "Root",
        "Root/Fee",
        "Root/Fee/GP",
        "Root/Fee/GP/Ore",
        "Root/Feed",
        "Root/Fee/Root",
    ] {
        assert!(
            opt.pinned_branch(path.rsplit('/').next().unwrap(), Some(path)),
            "{path}"
        );
    }
    for path in [
        "Root/F",
        "Root/Fe",
        "Root/Feed/GP",
        "Root/Fee/GP/Ores",
        "Root/Milk",
    ] {
        assert!(
            !opt.pinned_branch(path.rsplit('/').next().unwrap(), Some(path)),
            "{path}"
        );
    }
}
