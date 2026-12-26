//! Buy whole packs between AFK blocks. A quote shares a single balance
//! across purchases and recipe inputs, so a sibling cannot spend them twice.
use super::*;
use crate::chain::{remaining_shop_purchases, shop_purchase_yield};
use mi2_data::{ShopPurchase, profile::currency_balance_key};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ShopOrder {
    pub purchase_id: String,
    pub name: String,
    pub count: u64,
    pub paid: ScheduleStock,
    pub received: ScheduleStock,
    /// A steady-state rate can explicitly assume GP. A funded block cannot.
    pub assumed_gp: u64,
}

#[derive(Default)]
pub(super) struct Offers<'a> {
    by_item: BTreeMap<&'a str, &'a ShopPurchase>,
    consumers: BTreeSet<&'a str>,
    project_gp: bool,
}

impl<'a> Offers<'a> {
    pub fn new(catalog: &'a GameCatalog, plan: &'a ResolvedDagPlan, req: &ChainRequest) -> Self {
        let mut offers = Self {
            project_gp: !req.fund_gp && matches!(req.mode, CalcMode::SteadyState),
            ..Self::default()
        };
        for node in &plan.nodes {
            if let SourceKind::ShopPurchase { purchase_id } = &node.source_kind
                && (req.preview_locked || node.requirement_status.is_unlocked())
                && let Some(purchase) = catalog.shop_purchases.get(purchase_id)
            {
                offers.by_item.entry(&node.item_id).or_insert(purchase);
                if let Some(parent) = node.parent_idx {
                    offers.consumers.insert(&plan.nodes[parent].node_path_key);
                }
            }
        }
        offers
    }

    fn lookup(&self, id: &str, canon: &str) -> Option<(&'a str, &'a ShopPurchase)> {
        self.by_item
            .get_key_value(id)
            .or_else(|| self.by_item.get_key_value(canon))
            .or_else(|| {
                is_gp_currency(id)
                    .then(|| self.by_item.iter().find(|&(&k, _)| is_gp_currency(k)))
                    .flatten()
            })
            .map(|(&k, &v)| (k, v))
    }

    pub fn provides(&self, id: &str) -> bool {
        self.lookup(id, id).is_some()
    }

    /// Continuous balancing works in rates. Demand for two outputs of
    /// one pack increases its purchase rate only to the larger requirement.
    /// The actual replay rounds to whole packs and enforces purchase limits.
    pub fn upstream_rates(
        &self,
        step: &FastStepProfile,
        currencies: &BTreeMap<String, i64>,
    ) -> BTreeMap<String, f64> {
        self.upstream_amounts(
            step.consumed_ing_per_hr
                .iter()
                .chain(&step.consumed_deplete_per_hr)
                .map(|(id, &rate)| (id.as_str(), rate)),
            None,
            currencies,
        )
    }

    pub fn upstream_amounts<'b>(
        &self,
        direct: impl IntoIterator<Item = (&'b str, f64)>,
        mut stock: Option<&mut BTreeMap<String, f64>>,
        currencies: &BTreeMap<String, i64>,
    ) -> BTreeMap<String, f64> {
        let mut inputs = BTreeMap::new();
        let mut demand = BTreeMap::new();
        let mut orders = BTreeMap::new();
        let mut queue = std::collections::VecDeque::new();
        for (id, rate) in direct {
            queue.push_back((id, rate, 0usize));
        }
        while let Some((id, mut rate, depth)) = queue.pop_front() {
            if rate <= 1e-9 {
                continue;
            }
            let canon = gp_key(currencies, id);
            let Some((matched_key, offer)) = self.lookup(id, canon) else {
                *inputs.entry(canon.to_owned()).or_default() += rate;
                continue;
            };
            if let Some(inv) = stock.as_deref_mut()
                && let Some(held) = inv.get_mut(canon)
                && *held > 1e-9
            {
                let used = rate.min(*held);
                *held -= used;
                rate -= used;
                if rate <= 1e-9 {
                    continue;
                }
            }
            let size = shop_purchase_yield(offer, matched_key);
            if size == 0 || depth >= self.by_item.len() {
                continue;
            }
            let qty = demand.entry(canon).or_insert(0.);
            *qty += rate;
            let bought = orders.entry(offer.id.as_str()).or_insert(0.);
            let extra = *qty / size as f64 - *bought;
            if extra <= 1e-9 {
                continue;
            }
            *bought += extra;
            for cost in &offer.costs.items {
                queue.push_back((&cost.item_id, extra * cost.quantity as f64, depth + 1));
            }
            for cost in &offer.costs.currencies {
                if !self.project_gp || !is_gp_currency(&cost.currency_id) {
                    queue.push_back((&cost.currency_id, extra * cost.quantity as f64, depth + 1));
                }
            }
        }
        inputs
    }

    pub fn supply_preview(&self, stock: &mut ScheduleStock) {
        for &id in self.by_item.keys() {
            stock.insert(id.to_owned(), u64::MAX / 2);
        }
    }

    pub fn supplies(&self, path: &str) -> bool {
        self.consumers.contains(path)
    }

    pub fn buy(&self, catalog: &GameCatalog, state: &mut CycleState, needs: &ScheduleStock) {
        let wallet = Wallet {
            profile: &state.profile,
            stock: StockView::Replay(&state.inventory),
        };
        if let Some(order) = self.quote(catalog, &wallet, needs, 0) {
            order.apply(catalog, state);
        }
    }

    /// Reserve all costs before committing a checked order. A failed quote
    /// leaves both the wallet and the remaining purchase limits untouched.
    pub fn try_buy_exact(
        &self,
        catalog: &GameCatalog,
        state: &mut CycleState,
        needs: &ScheduleStock,
    ) -> bool {
        let wallet = Wallet {
            profile: &state.profile,
            stock: StockView::Replay(&state.inventory),
        };
        let Some(order) = self.reserve_order(catalog, &wallet, needs, 1, 1) else {
            return false;
        };
        order.apply(catalog, state);
        true
    }

    /// With preservation, one long trial's total cost need not be
    /// divisible into individual crafts. Replay shorter prefixes of the
    /// same draw on a short wallet, then commit at most one whole order.
    pub fn buy_for_actions(
        &self,
        catalog: &GameCatalog,
        state: &mut CycleState,
        mut probe: impl FnMut(&PlayerProfile, Option<u64>) -> Result<(u64, ScheduleStock), SimError>,
    ) -> Result<(), SimError> {
        let (actions, needs) = probe(&state.profile, None)?;
        if actions == 0 || self.try_buy_exact(catalog, state, &needs) {
            return Ok(());
        }
        let wallet = Wallet {
            profile: &state.profile,
            stock: StockView::Replay(&state.inventory),
        };
        let mut low = 0;
        let mut high = actions;
        let mut best = None;
        while high - low > 1 {
            let mid = low + (high - low) / 2;
            let (completed, partial) = probe(&state.profile, Some(mid))?;
            if completed == mid
                && let Some(order) = self.reserve_order(catalog, &wallet, &partial, 1, 1)
            {
                low = mid;
                best = Some(order);
            } else {
                high = mid;
            }
        }
        if let Some(order) = best {
            order.apply(catalog, state);
        }
        Ok(())
    }

    /// Reuse the real pack quote for each candidate. Only the few balances
    /// involved in this order need integer conversion. Keep all other rates
    /// fractional and never clone the full character inside the search.
    pub fn project(
        &self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        stock: &mut BTreeMap<String, f64>,
        previous: &mut ScheduleStock,
        needs: &ScheduleStock,
        actions: u64,
    ) -> f64 {
        let wallet = Wallet {
            profile,
            stock: StockView::Projected { stock, previous },
        };
        let Some(quote) = self.quote(catalog, &wallet, needs, actions) else {
            return 0.;
        };
        let mut value = 0.;
        for (id, delta) in quote.changes(profile) {
            let balance = stock.entry(id.clone()).or_default();
            *balance = (*balance + delta as f64).max(0.);
            value += trade_value(catalog, &id, delta);
        }
        for order in quote.orders {
            *previous.entry(order.purchase_id).or_default() += order.count;
        }
        value
    }

    fn quote(
        &self,
        catalog: &GameCatalog,
        wallet: &Wallet<'_>,
        needs: &ScheduleStock,
        actions: u64,
    ) -> Option<Quote> {
        if !needs
            .iter()
            .any(|(id, n)| self.provides(id) && wallet.get(catalog, id) < *n)
        {
            return None;
        }
        let divisor = needs.values().copied().fold(0, gcd).max(1);
        let units = if actions > 0 && divisor.is_multiple_of(actions) {
            actions
        } else {
            divisor
        };
        let attempt = |count| self.reserve_order(catalog, wallet, needs, count, units);
        let mut best = attempt(units);
        if best.is_none() {
            let (mut low, mut high) = (0, units);
            while high - low > 1 {
                let mid = low + (high - low) / 2;
                if let Some(order) = attempt(mid) {
                    best = Some(order);
                    low = mid;
                } else {
                    high = mid;
                }
            }
        }
        if best.is_none() {
            let scale = needs.values().copied().max().unwrap_or(1);
            let min_mid = needs
                .values()
                .copied()
                .filter(|&n| n > 0)
                .map(|n| scale.div_ceil(n))
                .max()
                .unwrap_or(1);
            if min_mid < scale {
                let (mut low, mut high) = (min_mid - 1, scale);
                while high - low > 1 {
                    let mid = low + (high - low) / 2;
                    let scaled: ScheduleStock = needs
                        .iter()
                        .filter_map(|(id, &n)| {
                            let q = ((u128::from(n) * u128::from(mid)) / u128::from(scale)) as u64;
                            (q > 0).then(|| (id.clone(), q))
                        })
                        .collect();
                    if let Some(order) = self.reserve_order(catalog, wallet, &scaled, 1, 1) {
                        best = Some(order);
                        low = mid;
                    } else {
                        high = mid;
                    }
                }
            }
        }
        best
    }
    fn reserve_order(
        &self,
        catalog: &GameCatalog,
        wallet: &Wallet<'_>,
        needs: &ScheduleStock,
        count: u64,
        units: u64,
    ) -> Option<Quote> {
        let mut quote = Quote::default();
        // Buy missing packs before checking direct costs. Change and
        // byproducts are spendable by the recipe, never by the pack itself.
        for (id, n) in needs
            .iter()
            .filter(|(id, _)| self.provides(id))
            .chain(needs.iter().filter(|(id, _)| !self.provides(id)))
        {
            let quantity = (n / units) * count;
            if quantity == 0 {
                continue;
            }
            quote.reserve(catalog, wallet, self, id, quantity)?;
        }
        Some(quote)
    }
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b > 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn currency(catalog: &GameCatalog, profile: &PlayerProfile, id: &str) -> bool {
    is_gp_currency(id)
        || catalog.currencies.contains_key(id)
        || profile.owned_pool.currencies.contains_key(id)
}

pub(super) fn gp_key<'a, V>(currencies: &BTreeMap<String, V>, id: &'a str) -> &'a str {
    if is_gp_currency(id) {
        currency_balance_key(currencies, "MelvorBase:GoldPieces")
    } else {
        currency_balance_key(currencies, id)
    }
}

fn key<'a>(profile: &PlayerProfile, id: &'a str) -> &'a str {
    gp_key(&profile.owned_pool.currencies, id)
}

fn trade_value(catalog: &GameCatalog, id: &str, delta: i128) -> f64 {
    let unit = if is_gp_currency(id) {
        1.
    } else {
        item_opportunity_value_gp(catalog, id)
    };
    delta as f64 * unit
}

enum StockView<'a> {
    Replay(&'a ScheduleStock),
    Projected {
        stock: &'a BTreeMap<String, f64>,
        previous: &'a ScheduleStock,
    },
}
struct Wallet<'a> {
    profile: &'a PlayerProfile,
    stock: StockView<'a>,
}

impl Wallet<'_> {
    fn get(&self, catalog: &GameCatalog, id: &str) -> u64 {
        match self.stock {
            StockView::Replay(_) if currency(catalog, self.profile, id) => {
                self.profile
                    .owned_pool
                    .currency(key(self.profile, id))
                    .max(0) as u64
            }
            StockView::Replay(stock) => stock.get(id).copied().unwrap_or(0),
            StockView::Projected { stock, .. } => {
                (stock.get(key(self.profile, id)).copied().unwrap_or(0.) + 1e-9) as u64
            }
        }
    }
    fn remaining(&self, deal: &ShopPurchase, mut prior: u64) -> u64 {
        if let StockView::Projected { previous, .. } = self.stock {
            prior = prior.saturating_add(previous.get(&deal.id).copied().unwrap_or(0));
        }
        remaining_shop_purchases(deal, self.profile, prior)
    }
}

/// Only copy balances referenced by a quote. Failed attempts are discarded.
#[derive(Default)]
struct Quote {
    left: ScheduleStock,
    orders: Vec<ShopOrder>,
    buying: BTreeSet<String>,
}

impl Quote {
    fn balance(&mut self, catalog: &GameCatalog, wallet: &Wallet<'_>, id: &str) -> &mut u64 {
        self.left
            .entry(key(wallet.profile, id).to_owned())
            .or_insert_with(|| wallet.get(catalog, id))
    }

    fn reserve(
        &mut self,
        catalog: &GameCatalog,
        state: &Wallet<'_>,
        offers: &Offers<'_>,
        id: &str,
        n: u64,
    ) -> Option<()> {
        let held = self.balance(catalog, state, id);
        let missing = n.saturating_sub(*held);
        *held = held.saturating_sub(n);
        if missing == 0 {
            return Some(());
        }
        let canon = key(state.profile, id);
        let (matched_key, deal) = offers.lookup(id, canon)?;
        if !self.buying.insert(deal.id.clone()) {
            return None;
        }
        let size = shop_purchase_yield(deal, matched_key);
        if size == 0 {
            return None;
        }
        let count = missing.div_ceil(size);
        let prior = self
            .orders
            .iter()
            .filter(|o| o.purchase_id == deal.id)
            .map(|o| o.count)
            .sum();
        if count > state.remaining(deal, prior) {
            return None;
        }
        let mut paid = ScheduleStock::new();
        let mut assumed = 0_u64;
        for cost in &deal.costs.items {
            let q = (cost.quantity.max(0) as u64).checked_mul(count)?;
            self.reserve(catalog, state, offers, &cost.item_id, q)?;
            *paid.entry(cost.item_id.clone()).or_default() += q;
        }
        for cost in &deal.costs.currencies {
            let q = (cost.quantity.max(0) as u64).checked_mul(count)?;
            let available = self.balance(catalog, state, &cost.currency_id);
            if *available < q {
                if !offers.project_gp || !is_gp_currency(&cost.currency_id) {
                    return None;
                }
                assumed = assumed.checked_add(q - *available)?;
            }
            *available = available.saturating_sub(q);
            *paid.entry(cost.currency_id.clone()).or_default() += q;
        }
        let mut received = ScheduleStock::new();
        for (output, amount) in deal
            .provides
            .items
            .iter()
            .map(|line| (&line.item_id, line.quantity))
            .chain(
                deal.provides
                    .currencies
                    .iter()
                    .map(|line| (&line.currency_id, line.quantity)),
            )
        {
            let q = (amount.max(0) as u64).checked_mul(count)?;
            let available = self.balance(catalog, state, output);
            *available = available.checked_add(q)?;
            *received.entry(output.clone()).or_default() += q;
        }
        let available = self.balance(catalog, state, id);
        *available = available.checked_sub(missing)?;
        self.buying.remove(&deal.id);
        // Keep prerequisites before the trades they fund. Only adjacent
        // purchases can be merged without moving costs ahead of their inputs.
        if let Some(last) = self.orders.last_mut().filter(|o| o.purchase_id == deal.id) {
            last.count = last.count.checked_add(count)?;
            last.assumed_gp = last.assumed_gp.checked_add(assumed)?;
            crate::stock::add(&mut last.paid, &paid);
            crate::stock::add(&mut last.received, &received);
        } else {
            self.orders.push(ShopOrder {
                purchase_id: deal.id.clone(),
                name: deal.display_name.clone(),
                count,
                paid,
                received,
                assumed_gp: assumed,
            });
        }
        Some(())
    }

    fn changes(&self, profile: &PlayerProfile) -> BTreeMap<String, i128> {
        // Apply only actual trades, not reservations. The block debits its
        // own inputs on use. Settle nested buys together regardless of ID order.
        let mut change = BTreeMap::<String, i128>::new();
        for order in &self.orders {
            for (id, q) in &order.paid {
                *change.entry(key(profile, id).to_owned()).or_default() -= i128::from(*q);
            }
            for (id, q) in &order.received {
                *change.entry(key(profile, id).to_owned()).or_default() += i128::from(*q);
            }
        }
        change
    }

    fn apply(self, catalog: &GameCatalog, state: &mut CycleState) {
        let change = self.changes(&state.profile);
        for order in self.orders {
            let count = state
                .profile
                .shop_purchases
                .entry(order.purchase_id.clone())
                .or_default();
            *count = count.saturating_add(u32::try_from(order.count).unwrap_or(u32::MAX));
            state.orders.push(order);
        }
        for (id, delta) in change {
            if currency(catalog, &state.profile, &id) {
                let n = i128::from(state.available_currency(&id)) + delta;
                state
                    .profile
                    .owned_pool
                    .set_currency(&id, n.clamp(0, i128::from(i64::MAX)) as i64);
            } else {
                let n = state.inventory.entry(id.clone()).or_default();
                *n = (i128::from(*n) + delta).clamp(0, i128::from(u64::MAX)) as u64;
            }
            state.trade_value += trade_value(catalog, &id, delta);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coprime_needs_buys_affordable_partial_prefix() {
        let mut catalog = GameCatalog::default();
        let mk_item = |id: &str| mi2_data::Item {
            id: id.into(),
            display_name: id.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: mi2_data::CurrencyQty {
                currency_id: "MelvorBase:GP".into(),
                quantity: 0,
            },
            capabilities: Default::default(),
            bank_tags: vec![],
            ignore_completion: false,
        };
        catalog.items.insert("i:A".into(), mk_item("i:A"));
        catalog.items.insert("i:B".into(), mk_item("i:B"));
        let mk_shop = |id: &str, item: &str, cost: i64| ShopPurchase {
            id: id.into(),
            display_name: id.into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            costs: mi2_data::CostBundle {
                items: vec![],
                currencies: vec![mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GP".into(),
                    quantity: cost,
                }],
            },
            provides: mi2_data::ShopProvides {
                items: vec![mi2_data::ItemQty {
                    item_id: item.into(),
                    quantity: 1,
                }],
                ..Default::default()
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        };
        let sp_a = mk_shop("sp:A", "i:A", 100);
        let sp_b = mk_shop("sp:B", "i:B", 50);
        let mut offers = Offers::default();
        offers.by_item.insert("i:A", &sp_a);
        offers.by_item.insert("i:B", &sp_b);

        let mut profile = PlayerProfile::default();
        profile.owned_pool.set_currency("MelvorBase:GP", 500);
        let state = CycleState::new(&catalog, &profile, &[], false);
        let wallet = Wallet {
            profile: &state.profile,
            stock: StockView::Replay(&state.inventory),
        };
        // Full order = 7*100 + 5*50 = 950 GP (> 500 GP), gcd(7,5) == 1.
        let needs = ScheduleStock::from([("i:A".into(), 7), ("i:B".into(), 5)]);
        let q = offers
            .quote(&catalog, &wallet, &needs, 1)
            .expect("coprime partial prefix must succeed");
        let total_bought: u64 = q.orders.iter().map(|o| o.count).sum();
        assert!(
            total_bought > 0 && total_bought < 12,
            "orders={:?}",
            q.orders
        );

        // Non-coprime needs (gcd = 2, actions = 0) where attempt(1) = {A:5, B:3} = 650 GP > 500 GP.
        let needs_even = ScheduleStock::from([("i:A".into(), 10), ("i:B".into(), 6)]);
        let q_even = offers
            .quote(&catalog, &wallet, &needs_even, 0)
            .expect("non-coprime partial prefix must succeed when attempt(1) fails");
        let total_even: u64 = q_even.orders.iter().map(|o| o.count).sum();
        assert!(
            total_even > 0 && total_even < 8,
            "orders={:?}",
            q_even.orders
        );

        // C3-S2-5: currency alias "MelvorBase:GP" vs offer key "MelvorBase:GoldPieces"
        let mut alias_catalog = GameCatalog::default();
        alias_catalog.currencies.insert(
            "MelvorBase:GoldPieces".into(),
            mi2_data::Currency {
                id: "MelvorBase:GoldPieces".into(),
                display_name: "Gold Pieces".into(),
                display_name_short: "GP".into(),
                icon: String::new(),
                display_priority: 0,
            },
        );
        let gold_offer = ShopPurchase {
            id: "sp:GoldBundle".into(),
            display_name: "Gold Bundle".into(),
            icon: String::new(),
            description: None,
            subcategory: String::new(),
            costs: mi2_data::CostBundle {
                items: vec![mi2_data::ItemQty {
                    item_id: "i:Ore".into(),
                    quantity: 2,
                }],
                ..Default::default()
            },
            provides: mi2_data::ShopProvides {
                items: Vec::new(),
                currencies: vec![mi2_data::CurrencyQty {
                    currency_id: "MelvorBase:GoldPieces".into(),
                    quantity: 5,
                }],
                bonuses: None,
            },
            allow_bulk_purchase: true,
            default_buy_limit: 0,
            requirements: vec![],
            display_requirements: vec![],
        };
        let mut alias_offers = Offers::default();
        alias_offers
            .by_item
            .insert("MelvorBase:GoldPieces", &gold_offer);
        let inputs = alias_offers.upstream_amounts(
            [("MelvorBase:GP", 10.0)],
            None,
            &BTreeMap::from([("MelvorBase:GoldPieces".into(), 0)]),
        );
        assert!(
            (inputs.get("i:Ore").copied().unwrap_or(0.0) - 4.0).abs() < 1e-9,
            "expected aliased GP demand (10 / 5 * 2 = 4 i:Ore), got {inputs:?}"
        );
        let inputs_empty =
            alias_offers.upstream_amounts([("MelvorBase:GP", 10.0)], None, &BTreeMap::new());
        assert!(
            (inputs_empty.get("i:Ore").copied().unwrap_or(0.0) - 4.0).abs() < 1e-9,
            "expected aliased GP demand with empty currencies, got {inputs_empty:?}"
        );

        let inputs_mixed = alias_offers.upstream_amounts(
            [("MelvorBase:GP", 5.0), ("MelvorBase:GoldPieces", 5.0)],
            None,
            &BTreeMap::new(),
        );
        assert!(
            (inputs_mixed.get("i:Ore").copied().unwrap_or(0.0) - 4.0).abs() < 1e-9,
            "expected combined aliased GP demand (10 / 5 * 2 = 4 i:Ore), got {inputs_mixed:?}"
        );

        let mut empty_profile = PlayerProfile::default();
        empty_profile.owned_pool.set_bank_quantity("i:Ore", 10);
        let empty_state = CycleState::new(&alias_catalog, &empty_profile, &[], true);
        let empty_wallet = Wallet {
            profile: &empty_state.profile,
            stock: StockView::Replay(&empty_state.inventory),
        };
        let empty_needs = ScheduleStock::from([("MelvorBase:GP".into(), 10)]);
        let eq = alias_offers
            .quote(&alias_catalog, &empty_wallet, &empty_needs, 1)
            .expect("Quote::reserve must resolve GP alias with empty currencies");
        assert_eq!(eq.orders.len(), 1);
        assert_eq!(eq.orders[0].count, 2);
        let eq_changes = eq.changes(&empty_profile);
        assert_eq!(eq_changes.get("MelvorBase:GoldPieces").copied(), Some(10));
        assert!(!eq_changes.contains_key("MelvorBase:GP"));

        let mut alias_profile = PlayerProfile::default();
        alias_profile.owned_pool.set_bank_quantity("i:Ore", 10);
        alias_profile
            .owned_pool
            .set_currency("MelvorBase:GoldPieces", 0);
        let alias_state = CycleState::new(&alias_catalog, &alias_profile, &[], true);
        let alias_wallet = Wallet {
            profile: &alias_state.profile,
            stock: StockView::Replay(&alias_state.inventory),
        };
        let alias_needs = ScheduleStock::from([("MelvorBase:GP".into(), 10)]);
        assert!(alias_offers.provides("MelvorBase:GP"));
        let aq = alias_offers
            .quote(&alias_catalog, &alias_wallet, &alias_needs, 1)
            .expect("Quote::reserve must resolve GP alias against GoldPieces offer");
        assert_eq!(aq.orders.len(), 1);
        assert_eq!(aq.orders[0].count, 2);
    }
}
