//! Reuse a price computed under a cycle constraint only when every ancestor
//! membership test has the same answer. Include *losing* alternatives: a trap
//! skipped on one path could be the fastest option on the next.
use super::{MemoUnitResult, UnitEstimate};
use rustc_hash::FxHashMap;

pub(super) type Subprice = (UnitEstimate, Vec<String>, Vec<String>, bool, bool);

// The filter only decides which path IDs must be compared. A collision can
// require comparing an extra ID, but a hit always requires matching full IDs.
#[derive(Default)]
struct Filter([u64; 32]);

impl Filter {
    fn hash_fnv(id: &str, basis: u64, prime: u64) -> u64 {
        let mut h = basis;
        for b in id.bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(prime);
        }
        // Final avalanche (splitmix64-style) so short/similar suffixes spread evenly.
        h ^= h >> 30;
        h = h.wrapping_mul(0xbf58_476d_1ce4_e5b9);
        h ^= h >> 27;
        h = h.wrapping_mul(0x94d0_49bb_1331_11eb);
        h ^ (h >> 31)
    }

    fn bits(id: &str) -> [(usize, u64); 2] {
        let h1 = Self::hash_fnv(id, 0xcbf2_9ce4_8422_2325, 0x0000_0100_0000_01b3);
        let h2 = Self::hash_fnv(id, 0x9e37_79b9_7f4a_7c15, 0x0000_0100_0000_01b3);
        [
            (((h1 >> 6) & 31) as usize, 1_u64 << (h1 & 63)),
            (((h2 >> 6) & 31) as usize, 1_u64 << (h2 & 63)),
        ]
    }

    fn add(&mut self, id: &str) {
        for (index, bit) in Self::bits(id) {
            self.0[index] |= bit;
        }
    }

    #[inline]
    fn contains_bits(&self, bits: [(usize, u64); 2]) -> bool {
        (self.0[bits[0].0] & bits[0].1 != 0) && (self.0[bits[1].0] & bits[1].1 != 0)
    }

    fn contains(&self, id: &str) -> bool {
        self.contains_bits(Self::bits(id))
    }

    fn merge(&mut self, other: &Self) {
        for (slot, other) in self.0.iter_mut().zip(&other.0) {
            *slot |= other;
        }
    }
}

#[derive(Default)]
pub(super) struct Checks {
    items: Filter,
    sources: Filter,
}

impl Checks {
    pub(super) fn item(&mut self, id: &str) {
        self.items.add(id);
    }

    #[cfg(test)]
    pub(super) fn has_item(&self, id: &str) -> bool {
        self.items.contains(id)
    }

    pub(super) fn source(&mut self, id: &str) {
        self.sources.add(id);
    }

    pub(super) fn include(&mut self, entry: &MemoUnitResult) {
        for id in &entry.used_items {
            self.item(id);
        }
        for id in &entry.used_sources {
            self.source(id);
        }
    }

    pub(super) fn compatible(
        &mut self,
        entry: &MemoUnitResult,
        items: &[String],
        sources: &[String],
    ) -> bool {
        // A rejection needs just one witness. Prefer the nearest blocker,
        // which is often inside this branch and shared by many callers.
        if let Some(id) = items.iter().rev().find(|id| entry.used_items.contains(id)) {
            self.item(id);
            return false;
        }
        if let Some(id) = sources
            .iter()
            .rev()
            .find(|id| entry.used_sources.contains(id))
        {
            self.source(id);
            return false;
        }
        self.include(entry);
        true
    }

    fn merge(&mut self, other: &Self) {
        self.items.merge(&other.items);
        self.sources.merge(&other.sources);
    }
}

struct Entry {
    depth: u8,
    checks: Checks,
    blocked_items: Vec<String>,
    blocked_sources: Vec<String>,
    price: Subprice,
}

fn projected_sorted(path: &[String], filter: &Filter) -> Vec<String> {
    let mut out: Vec<String> = path
        .iter()
        .filter(|id| filter.contains(id))
        .cloned()
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

fn matches_projected_set_bits(
    path: &[String],
    path_bits: &[[(usize, u64); 2]],
    filter: &Filter,
    blocked_sorted: &[String],
) -> bool {
    if blocked_sorted.len() > path.len() {
        return false;
    }
    if !blocked_sorted.iter().all(|b| path.iter().any(|p| p == b)) {
        return false;
    }
    path.iter()
        .zip(path_bits.iter())
        .filter(|(_, bits)| filter.contains_bits(**bits))
        .all(|(id, _)| blocked_sorted.binary_search(id).is_ok())
}

#[derive(Default)]
pub(super) struct Contexts {
    stack: Vec<Checks>,
    entries: FxHashMap<String, Vec<Entry>>,
    currencies: FxHashMap<String, Vec<Entry>>,
    hunts: FxHashMap<String, FxHashMap<String, Vec<Entry>>>,
    generation: u64,
}

impl Contexts {
    pub(super) fn tracking(&mut self) -> Option<&mut Checks> {
        self.stack.last_mut()
    }

    pub(super) fn clear(&mut self) {
        self.stack.clear();
        self.entries.clear();
        self.currencies.clear();
        self.hunts.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    pub(super) fn pause_tracking(&mut self) -> (Vec<Checks>, u64) {
        (std::mem::take(&mut self.stack), self.generation)
    }

    pub(super) fn resume_tracking(&mut self, saved: (Vec<Checks>, u64)) {
        if self.generation == saved.1 {
            self.stack = saved.0;
        }
    }

    pub(super) fn pop_and_merge(&mut self) {
        if let Some(checks) = self.stack.pop()
            && let Some(parent) = self.stack.last_mut()
        {
            parent.merge(&checks);
        }
    }

    fn lookup_hit(
        stack: &mut [Checks],
        candidates: Option<&Vec<Entry>>,
        depth: u8,
        items: &[String],
        sources: &[String],
    ) -> Option<Subprice> {
        let candidates = candidates?;
        if candidates.is_empty() {
            return None;
        }
        let item_bits: Vec<[(usize, u64); 2]> = items.iter().map(|id| Filter::bits(id)).collect();
        let source_bits: Vec<[(usize, u64); 2]> =
            sources.iter().map(|id| Filter::bits(id)).collect();
        let hit = candidates.iter().find(|e| {
            e.depth == depth
                && matches_projected_set_bits(items, &item_bits, &e.checks.items, &e.blocked_items)
                && matches_projected_set_bits(
                    sources,
                    &source_bits,
                    &e.checks.sources,
                    &e.blocked_sources,
                )
        })?;
        if let Some(parent) = stack.last_mut() {
            parent.merge(&hit.checks);
        }
        Some(hit.price.clone())
    }

    pub(super) fn enter(
        &mut self,
        id: &str,
        hunt: Option<&str>,
        depth: u8,
        items: &[String],
        sources: &[String],
    ) -> Option<Subprice> {
        let candidates = match hunt {
            Some(source) => self.hunts.get(id).and_then(|choices| choices.get(source)),
            None => self.entries.get(id),
        };
        if let Some(hit) = Self::lookup_hit(&mut self.stack, candidates, depth, items, sources) {
            return Some(hit);
        }
        self.stack.push(Checks::default());
        None
    }

    pub(super) fn enter_currency(
        &mut self,
        id: &str,
        depth: u8,
        items: &[String],
        sources: &[String],
    ) -> Option<Subprice> {
        let candidates = self.currencies.get(id);
        if let Some(hit) = Self::lookup_hit(&mut self.stack, candidates, depth, items, sources) {
            return Some(hit);
        }
        self.stack.push(Checks::default());
        None
    }

    pub(super) fn leave(
        &mut self,
        id: &str,
        hunt: Option<&str>,
        depth: u8,
        items: &[String],
        sources: &[String],
        price: &Subprice,
    ) {
        // Discovering more supplies invalidates every active trace and
        // starts a new quote round halfway through the outer traversal.
        let Some(checks) = self.stack.pop() else {
            return;
        };
        if let Some(parent) = self.stack.last_mut() {
            parent.merge(&checks);
        }
        // Limit memory on graphs with many distinct ways back to a node.
        let entries = match hunt {
            Some(source) => self
                .hunts
                .entry(id.to_owned())
                .or_default()
                .entry(source.to_owned())
                .or_default(),
            None => self.entries.entry(id.to_owned()).or_default(),
        };
        if entries.len() < 256 {
            entries.push(Entry {
                depth,
                blocked_items: projected_sorted(items, &checks.items),
                blocked_sources: projected_sorted(sources, &checks.sources),
                checks,
                price: price.clone(),
            });
        }
    }

    pub(super) fn leave_currency(
        &mut self,
        id: &str,
        depth: u8,
        items: &[String],
        sources: &[String],
        price: &Subprice,
    ) {
        let Some(checks) = self.stack.pop() else {
            return;
        };
        if let Some(parent) = self.stack.last_mut() {
            parent.merge(&checks);
        }
        let entries = self.currencies.entry(id.to_owned()).or_default();
        if entries.len() < 256 {
            entries.push(Entry {
                depth,
                blocked_items: projected_sorted(items, &checks.items),
                blocked_sources: projected_sorted(sources, &checks.sources),
                checks,
                price: price.clone(),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn price() -> Subprice {
        (UnitEstimate::default(), vec![], vec![], false, false)
    }

    #[test]
    fn rejected_suppliers_and_filter_collisions_require_exact_ancestors() {
        let mut c = Contexts::default();
        let blocked = ["A:AnimalHide".to_owned()];
        let other = ["B:AnimalHide".to_owned()];
        let rejected = MemoUnitResult {
            source_id: "BetterTrap".into(),
            estimate: UnitEstimate::default(),
            used_items: blocked.to_vec(),
            used_sources: vec![],
            quantity_invariant: true,
        };
        assert!(c.enter("Trap", None, 1, &blocked, &[]).is_none());
        assert!(!c.tracking().unwrap().compatible(&rejected, &blocked, &[]));
        c.leave("Trap", None, 1, &blocked, &[], &price());
        // Simulate worst-case Bloom filter saturation: hits must still require exact IDs.
        c.entries.get_mut("Trap").unwrap()[0].checks.items = Filter([u64::MAX; 32]);
        assert!(c.enter("Trap", None, 1, &blocked, &[]).is_some());
        for path in [&other[..], &[]] {
            // A different hide (even under full filter saturation) misses the saturated entry.
            assert!(c.enter("Trap", None, 1, path, &[]).is_none());
            assert!(c.tracking().unwrap().compatible(&rejected, path, &[]));
            c.stack.pop();
        }
        // Recording an unsaturated entry for `other` allows reuse without shadowing `blocked`.
        assert!(c.enter("Trap", None, 1, &other, &[]).is_none());
        assert!(c.tracking().unwrap().compatible(&rejected, &other, &[]));
        c.leave("Trap", None, 1, &other, &[], &price());
        assert!(c.enter("Trap", None, 1, &other, &[]).is_some());
        assert!(c.enter("Trap", None, 1, &blocked, &[]).is_some());
    }

    #[test]
    fn nested_hits_and_misses_retain_item_and_source_checks() {
        let mut c = Contexts::default();
        let items = ["Log".to_owned()];
        let sources = ["Saw".to_owned()];
        for parent in ["Snare", "Cage"] {
            assert!(c.enter(parent, None, 2, &[], &[]).is_none());
            let child = c.enter("Board", None, 2, &[], &[]);
            assert_eq!(child.is_some(), parent == "Cage");
            if child.is_none() {
                let checks = c.tracking().unwrap();
                checks.item("Log");
                checks.source("Saw");
                c.leave("Board", None, 2, &[], &[], &price());
            }
            c.leave(parent, None, 2, &[], &[], &price());
            assert!(c.enter(parent, None, 2, &sources, &items).is_some());
            for (i, s) in [(&items[..], &[][..]), (&[][..], &sources[..])] {
                assert!(c.enter(parent, None, 2, i, s).is_none());
                c.tracking().unwrap().item("Log");
                c.tracking().unwrap().source("Saw");
                c.leave(parent, None, 2, i, s, &price());
            }
        }
    }

    #[test]
    fn hunts_do_not_share_a_price_across_animals_depths_or_normal_quotes() {
        let mut c = Contexts::default();
        for (hunt, depth) in [
            (Some("Wolf"), 1),
            (Some("Fox"), 1),
            (Some("Wolf"), 2),
            (None, 1),
        ] {
            assert!(c.enter("Hide", hunt, depth, &[], &[]).is_none());
            c.leave("Hide", hunt, depth, &[], &[], &price());
            assert!(c.enter("Hide", hunt, depth, &[], &[]).is_some());
        }
    }

    #[test]
    fn currency_context_reuses_matching_ancestors_and_isolates_from_items() {
        let mut c = Contexts::default();
        let blocked = ["MelvorBase:Ore".to_owned()];
        let other = ["MelvorBase:Log".to_owned()];

        assert!(c.enter_currency("SharedId", 0, &blocked, &[]).is_none());
        c.tracking().unwrap().item("MelvorBase:Ore");
        c.leave_currency("SharedId", 0, &blocked, &[], &price());

        // Matching checked ancestor hits; changed checked ancestor misses.
        assert!(c.enter_currency("SharedId", 0, &blocked, &[]).is_some());
        assert!(c.enter_currency("SharedId", 0, &other, &[]).is_none());
        c.leave_currency("SharedId", 0, &other, &[], &price());

        // Item namespace stays strictly isolated from currency namespace for identical ID.
        assert!(c.enter("SharedId", None, 0, &blocked, &[]).is_none());
        c.leave("SharedId", None, 0, &blocked, &[], &price());
        assert!(c.enter("SharedId", None, 0, &blocked, &[]).is_some());
    }

    #[test]
    fn permuted_ancestors_reuse_same_context_entry() {
        let mut c = Contexts::default();
        let items_ab = ["ItemA".to_owned(), "ItemB".to_owned()];
        let items_ba = ["ItemB".to_owned(), "ItemA".to_owned()];
        let items_a = ["ItemA".to_owned()];
        let items_abc = ["ItemA".to_owned(), "ItemB".to_owned(), "ItemC".to_owned()];
        let sources_12 = ["Src1".to_owned(), "Src2".to_owned()];
        let sources_21 = ["Src2".to_owned(), "Src1".to_owned()];

        assert!(c.enter("Node", None, 0, &items_ab, &sources_12).is_none());
        let checks = c.tracking().unwrap();
        checks.item("ItemA");
        checks.item("ItemB");
        checks.item("ItemC");
        checks.source("Src1");
        checks.source("Src2");
        c.leave("Node", None, 0, &items_ab, &sources_12, &price());

        // Permuted ancestors hit the same entry.
        assert!(c.enter("Node", None, 0, &items_ba, &sources_21).is_some());
        // Missing a checked ancestor or adding a checked ancestor misses.
        assert!(c.enter("Node", None, 0, &items_a, &sources_12).is_none());
        c.stack.pop();
        assert!(c.enter("Node", None, 0, &items_abc, &sources_12).is_none());
        c.stack.pop();
    }

    #[test]
    fn pause_and_resume_tracking_respects_clear_generation() {
        let mut c = Contexts::default();
        assert!(c.enter("Outer", None, 0, &[], &[]).is_none());
        c.tracking().unwrap().item("OuterItem");
        let saved = c.pause_tracking();
        assert!(c.tracking().is_none());

        assert!(c.enter("Inner", None, 0, &[], &[]).is_none());
        c.tracking().unwrap().item("InnerItem");
        c.leave("Inner", None, 0, &[], &[], &price());

        c.resume_tracking(saved);
        assert!(c.tracking().is_some());
        assert!(c.tracking().unwrap().items.contains("OuterItem"));
        assert!(!c.tracking().unwrap().items.contains("InnerItem"));

        // Clearing invalidates any paused outer stack.
        let stale = c.pause_tracking();
        c.clear();
        c.resume_tracking(stale);
        assert!(c.tracking().is_none());
    }
}
