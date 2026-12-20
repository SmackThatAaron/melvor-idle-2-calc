//! Reuse a price computed under a cycle constraint only when every ancestor
//! membership test has the same answer. Include *losing* alternatives: a trap
//! skipped on one path could be the fastest option on the next.
use super::{MemoUnitResult, UnitEstimate};
use std::collections::HashMap;

pub(super) type Subprice = (UnitEstimate, Vec<String>, Vec<String>, bool, bool);

// The filter only decides which path IDs must be compared. A collision can
// require comparing an extra ID, but a hit always requires matching full IDs.
#[derive(Default)]
struct Filter([u64; 16]);

impl Filter {
    fn bit(id: &str) -> (usize, u64) {
        let h = id
            .bytes()
            .rev()
            .take(10)
            .fold(id.len(), |n, b| n.wrapping_mul(31) ^ usize::from(b));
        ((h >> 6) & 15, 1 << (h & 63))
    }

    fn add(&mut self, id: &str) {
        let (index, bit) = Self::bit(id);
        self.0[index] |= bit;
    }

    fn contains(&self, id: &str) -> bool {
        let (index, bit) = Self::bit(id);
        self.0[index] & bit != 0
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

fn projection<'a>(path: &'a [String], checked: &'a Filter) -> impl Iterator<Item = &'a String> {
    path.iter().filter(|id| checked.contains(id))
}

#[derive(Default)]
pub(super) struct Contexts {
    stack: Vec<Checks>,
    entries: HashMap<String, Vec<Entry>>,
    hunts: HashMap<String, HashMap<String, Vec<Entry>>>,
}

impl Contexts {
    pub(super) fn tracking(&mut self) -> Option<&mut Checks> {
        self.stack.last_mut()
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
        if let Some(hit) = candidates.and_then(|entries| {
            entries.iter().find(|e| {
                e.depth == depth
                    && projection(items, &e.checks.items).eq(&e.blocked_items)
                    && projection(sources, &e.checks.sources).eq(&e.blocked_sources)
            })
        }) {
            if let Some(parent) = self.stack.last_mut() {
                parent.merge(&hit.checks);
            }
            return Some(hit.price.clone());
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
        if entries.len() < 64 {
            entries.push(Entry {
                depth,
                blocked_items: projection(items, &checks.items).cloned().collect(),
                blocked_sources: projection(sources, &checks.sources).cloned().collect(),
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
        assert_eq!(Filter::bit(&blocked[0]), Filter::bit(&other[0]));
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
        assert!(c.enter("Trap", None, 1, &blocked, &[]).is_some());
        for path in [&other[..], &[]] {
            // A different hide (even with identical filter bits) allows BetterTrap.
            assert!(c.enter("Trap", None, 1, path, &[]).is_none());
            assert!(c.tracking().unwrap().compatible(&rejected, path, &[]));
            c.leave("Trap", None, 1, path, &[], &price());
            assert!(c.enter("Trap", None, 1, &blocked, &[]).is_some());
        }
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
}
