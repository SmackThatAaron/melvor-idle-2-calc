//! Sizing a representative bank-first ranking order. Expected conversion
//! yields only size the order. The chain still pays for every actual action.
use super::*;

#[derive(Default)]
pub(super) struct Charge {
    id: String,
    quantity: u64,
    currency: bool,
    conversion_source: Option<String>,
    yield_per_action: f64,
    inputs: Vec<Charge>,
}

impl Charge {
    pub(super) fn item(id: &str, quantity: u64) -> Self {
        Self {
            id: id.to_owned(),
            quantity,
            ..Self::default()
        }
    }

    pub(super) fn currency(id: &str, quantity: u64) -> Self {
        Self {
            currency: true,
            ..Self::item(id, quantity)
        }
    }

    pub(super) fn conversion(id: &str, quantity: u64, choice: Choice<'_>) -> Self {
        Self {
            conversion_source: Some(choice.source.source_id.clone()),
            yield_per_action: choice.source.expected_quantity_per_action.unwrap_or(1.),
            inputs: choice.costs,
            ..Self::item(id, quantity)
        }
    }

    /// A stock window must use the same conversions that funded its size.
    /// Keep the pins local to that calculation, scoped to each input path.
    fn collect_conversions(
        &self,
        req: &ChainRequest,
        parent: &str,
        pins: &mut BTreeMap<String, ChainNodeOverride>,
    ) {
        let Some(source) = &self.conversion_source else {
            return;
        };
        let key = format!("{parent}/{}", self.id);
        let mut cfg = find_override(req, &key, &self.id)
            .cloned()
            .unwrap_or_default();
        if cfg.source_id.is_none() && !req.profile.preferred_sources.contains_key(&self.id) {
            cfg.source_id = Some(source.clone());
            pins.insert(key.clone(), cfg);
        }
        for child in &self.inputs {
            child.collect_conversions(req, &key, pins);
        }
    }

    fn spans_conversion(&self, orders: u64, profile: &PlayerProfile) -> bool {
        if self.inputs.is_empty()
            || !self.yield_per_action.is_finite()
            || self.yield_per_action <= 0.
        {
            return false;
        }
        let bank = available_stock(profile, &self.id, self.currency);
        let gap = orders.saturating_mul(self.quantity).saturating_sub(bank);
        if gap == 0 {
            return false;
        }
        let batches = (gap as f64 / self.yield_per_action).ceil() as u64;
        bank > 0
            || self
                .inputs
                .iter()
                .any(|c| c.spans_conversion(batches, profile))
    }

    fn reserve<'a>(
        &'a self,
        orders: u64,
        profile: &PlayerProfile,
        stock: &mut BTreeMap<(bool, &'a str), u64>,
    ) -> bool {
        let id = if self.currency {
            currency_balance_key(&profile.owned_pool.currencies, &self.id)
        } else {
            &self.id
        };
        let key = (self.currency, id);
        let balance = stock
            .entry(key)
            .or_insert_with(|| available_stock(profile, id, self.currency));
        let need = orders.saturating_mul(self.quantity);
        let missing = need.saturating_sub(*balance);
        *balance = balance.saturating_sub(need);
        if missing == 0 {
            return true;
        }
        if self.inputs.is_empty()
            || !self.yield_per_action.is_finite()
            || self.yield_per_action <= 0.
        {
            return false;
        }
        let batches = (missing as f64 / self.yield_per_action).ceil() as u64;
        if !self
            .inputs
            .iter()
            .all(|c| c.reserve(batches, profile, stock))
        {
            return false;
        }
        let produced = ((batches as f64 * self.yield_per_action) + 1e-9).floor() as u64;
        stock.insert(key, produced.saturating_sub(missing));
        produced >= missing
    }
}

pub(crate) struct BankLimit {
    pub outputs: u64,
    pub crafts: f64,
    /// Stocked intermediates can postpone an upstream job beyond the
    /// representative sample. Its cost must enter the lifetime estimate.
    spans_conversion: bool,
    pub conversions: BTreeMap<String, ChainNodeOverride>,
    // Inputs whose capacity includes a conversion, even if the bank also
    // contains some finished units. The winning source may be renewable.
    converted_inputs: Vec<String>,
}

impl BankLimit {
    // A zero-sized order hides the actual shortfall from the user and
    // cannot exercise a fallback ingredient route. Probe the minimum order.
    const PROBE_ONE: Self = Self {
        outputs: 1,
        crafts: 1.,
        spans_conversion: false,
        conversions: BTreeMap::new(),
        converted_inputs: Vec::new(),
    };

    /// Test each branch against its own receipts. Spending fuel to forge
    /// a plate does not prove that its bars were smelted from banked ore.
    pub(crate) fn exclude_unused(
        &self,
        plan: &ResolvedDagPlan,
        samples: &[ChainTrialSample],
        excluded: &mut BTreeSet<String>,
    ) -> bool {
        if self.converted_inputs.is_empty()
            || samples
                .iter()
                .any(|s| s.incomplete || s.died || s.output_quantity <= 0.)
        {
            return false;
        }
        fn charged(plan: &ResolvedDagPlan, trial: &ChainTrialSample, idx: usize) -> bool {
            trial.node_samples[idx].qty_from_bank > 0.
                || plan.nodes[idx]
                    .children
                    .iter()
                    .any(|&i| charged(plan, trial, i))
        }
        let before = excluded.len();
        for id in &self.converted_inputs {
            // A ready bar proves nothing about the ore beneath it. Only
            // inspect replenishment that actually ran. Count every source
            // for the item, including any supplemental recipe.
            let branches = || {
                plan.nodes[plan.root_idx]
                    .children
                    .iter()
                    .map(|&i| &plan.nodes[i])
                    .filter(|n| n.item_id == *id && !n.is_currency)
            };
            if branches().any(|n| {
                samples.iter().any(|s| {
                    let receipt = &s.node_samples[n.idx];
                    receipt.qty_farmed > 0. || receipt.qty_from_side_drops > 0.
                })
            }) && !branches().any(|n| {
                n.children
                    .iter()
                    .any(|&i| samples.iter().any(|s| charged(plan, s, i)))
            }) {
                excluded.insert(id.clone());
            }
        }
        before != excluded.len()
    }

    /// Scaling the quote also scales every withdrawal. A supplier can
    /// spend a partial stack even if it needs another unbanked input and
    /// the stock-only conversion search gave it zero capacity.
    pub(crate) fn needs_projection(
        &self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        report: &ChainSimulationReport,
    ) -> bool {
        if self.spans_conversion {
            return true;
        }
        // Count each balance once across all consumers. Even a stack that
        // lasted the entire first sample can run out later in the order.
        let scale = self.outputs as f64 / report.output_quantity.max(1.);
        let mut draws = BTreeMap::new();
        let mut pending = vec![&report.root];
        while let Some(node) = pending.pop() {
            pending.extend(&node.children);
            if node.qty_from_bank <= 0. {
                continue;
            }
            let currency =
                is_gp_currency(&node.item_id) || catalog.currencies.contains_key(&node.item_id);
            let id = if currency {
                currency_balance_key(&profile.owned_pool.currencies, &node.item_id)
            } else {
                &node.item_id
            };
            let spent = draws.entry((currency, id)).or_insert(0.);
            *spent += node.qty_from_bank;
            if node.qty_farmed > 0.
                || *spent * scale > available_stock(profile, id, currency) as f64 + 1e-9
            {
                return true;
            }
        }
        false
    }
}

/// Returns `true` if `item_id` can be purchased directly with GP from an unlocked shop entry
/// (requiring no item or non-GP currency costs).
fn is_gp_shop_buyable(
    catalog: &GameCatalog,
    sources: &[CandidateSource],
    preview_locked: bool,
) -> bool {
    sources.iter().any(|src| {
        if !preview_locked && !src.status.is_unlocked() {
            return false;
        }
        if let SourceKind::ShopPurchase { purchase_id } = &src.kind
            && let Some(sp) = catalog.shop_purchases.get(purchase_id)
        {
            return sp.default_buy_limit <= 0
                && sp.costs.items.is_empty()
                && sp
                    .costs
                    .currencies
                    .iter()
                    .all(|c| is_gp_currency(&c.currency_id));
        }
        false
    })
}

/// Estimates a finite recipe burst from existing stock. When a nonrepeatable
/// direct ingredient limits a mixed route, use its budget and acquire the rest
/// with the selected supply chain. Let a single paid action check apparent shortages.
pub(crate) fn estimate_bank_craft_limit(
    catalog: &GameCatalog,
    req: &ChainRequest,
    plan: &ResolvedDagPlan,
    excluded: &BTreeSet<String>,
) -> Option<BankLimit> {
    let profile = &req.profile;
    let root = plan.nodes.get(plan.root_idx)?;
    if !matches!(root.source_kind, SourceKind::Recipe { .. }) {
        return None;
    }
    let costs = source_direct_costs(catalog, &root.source_kind);
    let (yield_per_action, preservation, pct_ing_cost) = expected_yield_and_preservation(
        catalog,
        profile,
        &root.loadout,
        &root.source_kind,
        &root.item_id,
    );
    let pres_mult = (1.0 - preservation).clamp(0.05, 1.0);
    let mut cost_per_item = BTreeMap::new();
    for ingredient in &costs.items {
        if ingredient.quantity > 0 {
            let quantity = (ingredient.quantity as f64 * (1.0 + pct_ing_cost))
                .trunc()
                .max(1.0) as u64;
            let cost = cost_per_item
                .entry(ingredient.item_id.as_str())
                .or_insert(0u64);
            *cost = cost.saturating_add(quantity);
        }
    }

    let mut search = Search {
        catalog,
        req,
        probes: None,
        consumable_path: None,
        remaining: MAX_FINITE_EVAL_BUDGET,
        trace_costs: true,
    };
    let mut charges = Vec::new();
    let mut converted_inputs = Vec::new();
    let mut limit = None::<u64>;
    let mut replenishable_stock = None::<u64>;
    for (item_id, per_action) in cost_per_item {
        let bank = profile.owned_pool.consumable_quantity(item_id);
        let sources =
            catalog
                .acquisition_index
                .sources_for_item(item_id, profile, req.preview_locked);
        if excluded.contains(item_id) || is_gp_shop_buyable(catalog, &sources, req.preview_locked) {
            // This input can be replenished during a larger order. If
            // every branch can restock, still price ready stock first.
            let crafts = bank / per_action;
            if crafts > 0 {
                replenishable_stock = Some(replenishable_stock.map_or(crafts, |n| n.min(crafts)));
            }
            continue;
        }
        let mut path = vec![root.item_id.clone(), item_id.to_owned()];
        let pin = find_override(req, &node_path_key(&path), item_id)
            .and_then(|o| o.source_id.as_ref())
            .or_else(|| profile.preferred_sources.get(item_id));
        let choice = search
            .best(&sources, &mut path, &mut vec![root.source_id.clone()], pin)
            .filter(|c| c.units >= 1.);
        let stock = bank.saturating_add(choice.as_ref().map_or(0, |c| c.units.floor() as u64));
        // Preservation can extend the lifetime of whole batches already available.
        // The ingredients for a full action must be on hand before its roll.
        let crafts = stock / per_action;
        if crafts > 0 {
            if choice.is_some() {
                converted_inputs.push(item_id.to_owned());
            }
            limit = Some(limit.map_or(crafts, |n| n.min(crafts)));
            charges.push(match choice {
                Some(c) => Charge::conversion(item_id, per_action, c),
                None => Charge::item(item_id, per_action),
            });
        } else if choice.is_none()
            && let Some(&child_idx) = root.child_for_item.get(item_id)
            && matches!(plan.nodes[child_idx].source_kind, SourceKind::UseBankStock)
            && !plan.nodes.iter().any(|producer| {
                !plan.nodes[child_idx]
                    .node_path
                    .starts_with(&producer.node_path)
                    && (producer.item_id == item_id
                        || producer.potential_byproducts.contains(item_id))
            })
        {
            return Some(BankLimit::PROBE_ONE);
        }
    }

    // An ingredient that cannot be made from stock can still be supplied
    // by the normal gathering route. Only cap on inputs drawing from stock.
    let mut paid = limit.or(replenishable_stock)?;
    let mut spans_conversion = false;
    if charges.iter().any(|c| !c.inputs.is_empty()) {
        let fits = |orders| {
            let mut stock = BTreeMap::new();
            charges
                .iter()
                .all(|c| c.reserve(orders, profile, &mut stock))
        };
        // Different branches can draw the same material or currency.
        // Find a payable size before simulating the actual order.
        if !fits(paid) {
            let mut low = 0;
            while paid - low > 1 {
                let mid = low + (paid - low) / 2;
                if fits(mid) {
                    low = mid;
                } else {
                    paid = mid;
                }
            }
            // Zero in this search means a shared ingredient cannot fund
            // both branches from stock alone. A bank-first order can still
            // recharge one branch by gathering. Let one paid trial decide.
            if low == 0 {
                return Some(BankLimit::PROBE_ONE);
            }
            paid = low;
        }
        spans_conversion = charges.iter().any(|c| c.spans_conversion(paid, profile));
    }
    let crafts = paid as f64 / pres_mult;
    let units = if root.counts_skill_actions(catalog) {
        crafts
    } else {
        crafts * yield_per_action.max(1e-6)
    };
    let max_outputs = units.floor().max(1.0) as u64;
    let mut conversions = BTreeMap::new();
    if spans_conversion && max_outputs > QUOTE_LIMIT {
        for charge in &charges {
            charge.collect_conversions(req, &root.node_path_key, &mut conversions);
        }
    }
    Some(BankLimit {
        outputs: max_outputs,
        crafts,
        spans_conversion,
        conversions,
        converted_inputs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn charge_reserve_handles_fractional_yield_ulp_rounding() {
        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_bank_quantity("nest", 1000);
        for (denom, orders) in [(161.0_f64, 1u64), (49.0_f64, 3u64)] {
            let child = Charge {
                id: "nest".into(),
                currency: false,
                quantity: 1,
                yield_per_action: 1.0,
                conversion_source: None,
                inputs: Vec::new(),
            };
            let parent = Charge {
                id: "seed".into(),
                currency: false,
                quantity: 1,
                yield_per_action: 1.0 / denom,
                conversion_source: None,
                inputs: vec![child],
            };
            let mut stock = BTreeMap::new();
            assert!(
                parent.reserve(orders, &profile, &mut stock),
                "expected 1/{denom} x {orders} to reserve cleanly without ULP underflow"
            );
        }
    }
}
