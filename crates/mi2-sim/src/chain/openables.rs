//! A quantity order stops at its final successful pack. Stock-only orders
//! can also stop at a fixed number of packs. Both use the same rolls.
use super::{NodeTrialSample, TrialStockLedger};
use crate::runner::SimJobToken;
use mi2_data::OpenableCapability;
use rand_core::Rng;
use rand_xoshiro::Xoshiro256PlusPlus;

/// Open at most the packs on hand. A miss still consumes a pack and pays
/// out its other drops, even when the requested item never appears.
pub(crate) fn open_from_stock(
    packs: &OpenableCapability,
    item: &str,
    target: u64,
    available: u64,
    token: &SimJobToken,
    rng: &mut Xoshiro256PlusPlus,
) -> Option<(u64, crate::stock::Stock)> {
    let batch = roll(packs, item, Some(target), available, Some(token), rng)?;
    let mut outputs = crate::stock::Stock::new();
    if batch.made > 0 {
        outputs.insert(item.to_owned(), batch.made);
    }
    for (id, count) in batch.extras {
        let qty = outputs.entry(id.to_owned()).or_default();
        *qty = qty.saturating_add(count);
    }
    Some((batch.opened, outputs))
}

/// Visit the mean items from one opening with the same valid weights and
/// quantity bounds as `roll`. Fixed drops and weighted drops are additive.
pub(super) fn expected<'a>(packs: &'a OpenableCapability, mut visit: impl FnMut(&'a str, f64)) {
    for row in &packs.always_drops {
        if row.quantity > 0 {
            visit(&row.item_id, row.quantity as f64);
        }
    }
    let valid = |sum: f64, weight: f64| {
        let end = sum + weight.max(0.);
        if end.is_finite() { end } else { sum }
    };
    let total = packs
        .drop_table
        .iter()
        .fold(0., |sum, row| valid(sum, row.weight));
    let mut cumulative = 0.;
    for row in &packs.drop_table {
        let end = valid(cumulative, row.weight);
        if end <= cumulative {
            continue;
        }
        cumulative = end;
        let lo = row.min_quantity.max(0) as f64;
        let hi = row.max_quantity.max(row.min_quantity).max(0) as f64;
        if hi > 0. {
            visit(&row.item_id, (row.weight / total) * ((lo + hi) * 0.5));
        }
    }
}

pub(super) fn fixed(packs: &OpenableCapability, item_id: &str) -> bool {
    // A random bonus on a different item does not change this pack size.
    let mut amount = None;
    for row in &packs.drop_table {
        if !row.weight.is_finite() || row.weight <= 0. {
            continue;
        }
        let n = if row.item_id == item_id {
            let low = row.min_quantity.max(0);
            if row.max_quantity > low {
                return false;
            }
            low
        } else {
            0
        };
        if amount.replace(n).is_some_and(|v| v != n) {
            return false;
        }
    }
    true
}

#[derive(Default, Debug, PartialEq)]
pub(super) struct Batch<'a> {
    pub(super) opened: u64,
    pub(super) made: u64,
    extras: Vec<(&'a str, u64)>,
}

impl Batch<'_> {
    pub(super) fn credit(
        &self,
        idx: usize,
        sample: &mut NodeTrialSample,
        ledger: &mut TrialStockLedger,
    ) {
        sample.actions_completed += self.opened as f64;
        sample.qty_produced += self.made as f64;
        for &(item, count) in &self.extras {
            ledger.deposit_byproduct(idx, item, count);
            *sample.byproducts_produced.entry(item.into()).or_default() += count as f64;
        }
    }
}

/// Quote large, replenishable orders from the same table that prices the
/// source. Small lots and finite inventories still roll individual packs.
/// Only the preliminary guild screen uses this estimate.
pub(super) fn project_large<'a>(
    packs: &'a OpenableCapability,
    item: &str,
    target: u64,
) -> Option<Batch<'a>> {
    if packs.drop_table.is_empty() || target == 0 {
        return None;
    }
    let mut yield_per_pack = 0.;
    expected(packs, |id, rate| {
        if id == item {
            yield_per_pack += rate;
        }
    });
    if yield_per_pack <= 0. || !yield_per_pack.is_finite() {
        return None;
    }
    let opened = (target as f64 / yield_per_pack).ceil() as u64;
    if opened <= 4096 {
        return None;
    }
    let mut batch = Batch {
        opened,
        made: if fixed(packs, item) {
            opened.saturating_mul(yield_per_pack.round() as u64)
        } else {
            target
        },
        extras: Vec::new(),
    };
    expected(packs, |id, rate| {
        let qty = (rate * opened as f64).floor() as u64;
        if id != item && qty > 0 {
            batch.extras.push((id, qty));
        }
    });
    Some(batch)
}

fn quantity(min: i64, max: i64, rng: &mut Xoshiro256PlusPlus) -> u64 {
    let lo = min.max(0) as u64;
    let hi = max.max(min).max(0) as u64;
    if hi <= lo {
        lo
    } else {
        lo + rng.next_u64() % (hi - lo + 1)
    }
}

pub(super) fn roll<'a>(
    packs: &'a OpenableCapability,
    item: &str,
    target: Option<u64>,
    available: u64,
    token: Option<&SimJobToken>,
    rng: &mut Xoshiro256PlusPlus,
) -> Option<Batch<'a>> {
    let mut out = Batch::default();
    if available == 0 || target == Some(0) {
        return Some(out);
    }
    let fixed = packs
        .always_drops
        .iter()
        .filter(|r| r.item_id == item && r.quantity > 0)
        .fold(0u64, |n, r| n.saturating_add(r.quantity as u64));

    // Prepare the cumulative weights once. Accumulate counts by table
    // position, avoiding a String allocation and ledger update per miss.
    let mut total = 0.;
    let mut weights = Vec::with_capacity(packs.drop_table.len());
    let mut rows = Vec::with_capacity(packs.drop_table.len());
    let mut possible = fixed > 0;
    for row in &packs.drop_table {
        let end = total + row.weight.max(0.);
        if end <= total || !end.is_finite() {
            continue;
        }
        total = end;
        weights.push(total);
        let wanted = row.item_id == item;
        possible |= wanted && row.min_quantity.max(row.max_quantity) > 0;
        rows.push((row, wanted, 0u64));
    }
    if !possible {
        return Some(out);
    }
    if rows.is_empty() {
        out.opened = available.min(target.map_or(available, |n| n.div_ceil(fixed)));
        out.made = fixed.saturating_mul(out.opened);
    } else {
        // Some valid rewards require more than 1,000 openings per item
        // on average. Never truncate an eligible order at a fixed ratio.
        while out.opened < available && target.is_none_or(|goal| out.made < goal) {
            if out.opened.is_multiple_of(256) && token.is_some_and(SimJobToken::is_cancelled) {
                return None;
            }
            out.opened += 1;
            out.made = out.made.saturating_add(fixed);
            let u = ((rng.next_u64() >> 11) as f64) * f64::from_bits(0x3CA0_0000_0000_0000) * total;
            let (row, wanted, count) = &mut rows[weights.partition_point(|&end| end < u)];
            let n = quantity(row.min_quantity, row.max_quantity, rng);
            if *wanted {
                out.made = out.made.saturating_add(n);
            } else {
                *count = count.saturating_add(n);
            }
        }
    }
    for row in &packs.always_drops {
        if row.item_id != item && row.quantity > 0 {
            out.extras
                .push((&row.item_id, out.opened.saturating_mul(row.quantity as u64)));
        }
    }
    for (row, _, count) in rows {
        if count > 0 {
            out.extras.push((&row.item_id, count));
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::{ItemQty, WeightedItemDrop};
    use rand_core::SeedableRng;
    use std::collections::BTreeMap;

    fn row(item: &str, low: i64, high: i64, weight: f64) -> WeightedItemDrop {
        WeightedItemDrop {
            item_id: item.into(),
            min_quantity: low,
            max_quantity: high,
            weight,
        }
    }

    #[test]
    fn batched_credits_match_individual_opens_and_the_next_roll() {
        let mut packs = OpenableCapability {
            always_drops: vec![ItemQty {
                item_id: "coin".into(),
                quantity: 2,
            }],
            drop_table: vec![
                row("other", 1, 1, 7.4),
                row("seed", 0, 3, 0.4),
                row("other", 2, 5, 2.),
                row("coin", 0, 1, 0.35),
                row("seed", 1, 1, 0.05),
            ],
            requirements: Vec::new(),
        };
        for fixed in [0, 1] {
            if fixed > 0 {
                packs.always_drops.push(ItemQty {
                    item_id: "seed".into(),
                    quantity: fixed as i64,
                });
            }
            for seed in 0..32 {
                for (target, available) in [(Some(63), u64::MAX), (None, 31), (Some(7), 12)] {
                    let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
                    let mut reference = rng.clone();
                    let got = roll(&packs, "seed", target, available, None, &mut rng).unwrap();
                    let mut actual = BTreeMap::new();
                    for (item, count) in got.extras {
                        *actual.entry(item).or_insert(0u64) += count;
                    }
                    let mut expected = BTreeMap::new();
                    let mut opened = 0;
                    let mut made = 0;
                    while opened < available && target.is_none_or(|n| made < n) {
                        opened += 1;
                        made += fixed;
                        *expected.entry("coin").or_insert(0u64) += 2;
                        let total: f64 = packs.drop_table.iter().map(|r| r.weight).sum();
                        let u = (reference.next_u64() >> 11) as f64 / (1u64 << 53) as f64 * total;
                        let mut cumulative = 0.;
                        for r in &packs.drop_table {
                            cumulative += r.weight;
                            if cumulative < u {
                                continue;
                            }
                            let quantity = if r.max_quantity == r.min_quantity {
                                r.min_quantity as u64
                            } else {
                                r.min_quantity as u64
                                    + reference.next_u64()
                                        % (r.max_quantity - r.min_quantity + 1) as u64
                            };
                            if r.item_id == "seed" {
                                made += quantity;
                            } else if quantity > 0 {
                                *expected.entry(r.item_id.as_str()).or_insert(0u64) += quantity;
                            }
                            break;
                        }
                    }
                    assert_eq!((got.opened, got.made), (opened, made));
                    assert_eq!(actual, expected);
                    assert_eq!(rng.next_u64(), reference.next_u64());
                }
            }
        }
    }

    #[test]
    fn large_pack_screen_uses_weighted_yields_and_keeps_guaranteed_drops() {
        let packs = OpenableCapability {
            always_drops: vec![mi2_data::ItemQty {
                item_id: "bone".into(),
                quantity: 2,
            }],
            drop_table: vec![row("beef", 1, 1, 1.), row("feather", 1, 3, 3.)],
            requirements: vec![],
        };
        let q = project_large(&packs, "beef", 12_000).unwrap();
        assert_eq!((q.opened, q.made), (48_000, 12_000));
        assert!(q.extras.contains(&("bone", 96_000)));
        assert!(q.extras.contains(&("feather", 72_000)));
        let q = project_large(&packs, "bone", 10_001).unwrap();
        assert_eq!((q.opened, q.made), (5_001, 10_002));
        assert!(project_large(&packs, "beef", 500).is_none());
        assert!(project_large(&packs, "missing", 20_000).is_none());
    }

    #[test]
    fn impossible_and_cancelled_demand_does_not_roll_forever() {
        let mut packs = OpenableCapability {
            always_drops: vec![],
            drop_table: vec![
                row("other", 1, 1, 1.),
                row("seed", 1, 1, 0.),
                row("seed", 0, 0, 1.),
            ],
            requirements: vec![],
        };
        let mut rng = Xoshiro256PlusPlus::seed_from_u64(12);
        let mut untouched = rng.clone();
        assert_eq!(
            roll(&packs, "seed", Some(10), u64::MAX, None, &mut rng),
            Some(Batch::default())
        );
        let token = SimJobToken::new();
        token.cancel();
        packs.drop_table.push(row("seed", 1, 2, 0.001));
        assert!(roll(&packs, "seed", Some(100), u64::MAX, Some(&token), &mut rng).is_none());
        assert_eq!(rng.next_u64(), untouched.next_u64());
    }
}
