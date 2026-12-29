//! Exact draw sequences for long Woodcutting orders. Different acquisition
//! paths can repeat the same draws even when their inventories differ. Keep
//! only random counts here. The caller applies the current XP, time and drops.
use super::{SimRuntime, StopCondition, WoodcuttingCache, WoodcuttingDropSpec};
use crate::skills::{next_double, roll_chance};
use rand_core::Rng;
use rand_xoshiro::Xoshiro256PlusPlus;
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

const BUCKETS: usize = 256;
const PER_BUCKET: usize = 32;

#[derive(Debug, PartialEq)]
struct Order {
    before: Xoshiro256PlusPlus,
    hit_chance: f64,
    cut_chance: f64,
    hp: u64,
    max_hits: u64,
    wanted: u64,
}

#[derive(Debug, Clone)]
struct Counts {
    after: Xoshiro256PlusPlus,
    hits: u64,
    per_hit: u64,
    per_cut: u64,
}

type Bucket = Mutex<VecDeque<(Order, Counts)>>;

#[derive(Default)]
pub(crate) struct WoodRolls(OnceLock<Vec<Bucket>>);

impl std::fmt::Debug for WoodRolls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WoodRolls").finish_non_exhaustive()
    }
}

impl WoodRolls {
    #[cfg(test)]
    pub(crate) fn entry_count(&self) -> usize {
        self.0
            .get()
            .into_iter()
            .flatten()
            .map(|bucket| bucket.lock().unwrap().len())
            .sum()
    }

    fn counts(&self, order: Order, rt: &SimRuntime<'_>) -> Option<Counts> {
        let token = rt.cfg.cancel_token.as_ref();
        let cancelled = || token.is_some_and(|t| t.is_cancelled_relaxed());
        if cancelled() {
            return None;
        }
        let index = order.before.clone().next_u64() as usize % BUCKETS;
        let buckets = self
            .0
            .get_or_init(|| (0..BUCKETS).map(|_| Bucket::default()).collect());
        let bucket = &buckets[index];
        if let Ok(entries) = bucket.lock()
            && let Some((_, counts)) = entries.iter().find(|(key, _)| *key == order)
        {
            return Some(counts.clone());
        }
        // Draw on a copy. If interrupted, fall back with the untouched
        // original stream to stop at the regular cancellation boundary.
        let mut rng = order.before.clone();
        let mut hits = 0;
        let mut per_hit = 0;
        let mut per_cut = 0;
        let mut left = order.hp;
        while hits < order.max_hits {
            if hits & 63 == 0 && cancelled() {
                return None;
            }
            hits += 1;
            per_hit += u64::from(next_double(&mut rng) <= order.hit_chance);
            left -= 1;
            if left == 0 {
                per_cut += u64::from(roll_chance(&mut rng, order.cut_chance));
                left = order.hp;
            }
            if per_hit == order.wanted {
                break;
            }
        }
        let counts = Counts {
            after: rng,
            hits,
            per_hit,
            per_cut,
        };
        if let Ok(mut entries) = bucket.lock() {
            if entries.len() == PER_BUCKET {
                entries.pop_back();
            }
            entries.push_front((order, counts.clone()));
        }
        Some(counts)
    }

    /// Only called at the start of a plain tree with no other effects.
    /// Limit the run to whole trees through the next possible level-up.
    /// A mid-tree exit is valid only on the hit that finishes the order.
    pub(super) fn apply(
        &self,
        tree: &WoodcuttingCache,
        hit: &WoodcuttingDropSpec,
        rt: &mut SimRuntime<'_>,
        logs: &mut u64,
        rng: &mut Xoshiro256PlusPlus,
    ) -> bool {
        let StopCondition::TargetItemQty { item_id, quantity } = &rt.cfg.stop_condition else {
            return false;
        };
        if item_id != &hit.item_id
            || hit.quantity == 0
            || !(hit.chance > 0. && hit.chance < 1.)
            || quantity.checked_add(hit.quantity - 1).is_none()
        {
            return false;
        }
        let cut = match tree.on_cut_items.as_slice() {
            [] => None,
            [cut] if cut.item_id != hit.item_id && cut.quantity > 0 => Some(cut),
            _ => return false,
        };
        let hp = tree.max_health as u64;
        let ticks = tree.interval_ticks.max(1);
        let cuts = rt.effective_limit_ticks.saturating_sub(rt.elapsed_ticks) / ticks / hp;
        let xp = tree.xp_per_cut;
        let Some(cuts) = rt.whole_xp_batch(xp, cuts) else {
            return false;
        };
        if cuts < 1024 {
            return false;
        }
        let order = Order {
            before: rng.clone(),
            hit_chance: hit.chance,
            cut_chance: cut.map_or(0., |c| c.chance),
            hp,
            max_hits: cuts * hp,
            wanted: (quantity - rt.stop_target_produced).div_ceil(hit.quantity),
        };
        let Some(counts) = self.counts(order, rt) else {
            return false;
        };
        let done = counts.hits / hp;
        // Check all bulk additions before advancing the caller's stream.
        let Some(total_logs) = done
            .checked_mul(tree.product_qty)
            .and_then(|n| logs.checked_add(n))
        else {
            return false;
        };
        let cut_qty = if let Some(cut) = cut {
            let Some(n) = counts.per_cut.checked_mul(cut.quantity) else {
                return false;
            };
            if rt
                .byproducts_produced
                .get(&cut.item_id)
                .is_some_and(|prior| prior.checked_add(n).is_none())
            {
                return false;
            }
            n
        } else {
            0
        };
        *rng = counts.after;
        if rt.cfg.cancel_token.is_some() {
            rt.advance_calls = rt.advance_calls.wrapping_add(counts.hits);
        }
        rt.elapsed_ticks += counts.hits * ticks;
        rt.sub_actions_performed += counts.hits;
        rt.woodcutting_damage_dealt += counts.hits;
        rt.actions_completed += done;
        rt.successful_actions += done;
        *logs = total_logs;
        rt.record_byproduct(&hit.item_id, counts.per_hit * hit.quantity, rng);
        if let Some(cut) = cut {
            rt.record_byproduct(&cut.item_id, cut_qty, rng);
        }
        rt.add_active_skill_xp(xp * done as f64, rng);
        true
    }
}

#[test]
fn cached_tree_orders_match_per_hit_rng_levels_and_end_ticks() {
    use super::{simulate_woodcutting, woodcutting_tests::forest};
    use crate::runner::SimJobToken;
    use crate::skills::{ProgressionMode, SharedInitialCache, SkillActionTarget, SkillSimConfig};
    use mi2_data::profile::{PlayerProfile, SkillLoadout};
    use rand_core::SeedableRng;
    use std::sync::Arc;

    let rolls = Arc::new(WoodRolls::default());
    let target = SkillActionTarget::Woodcutting {
        recipe_id: "Tree".into(),
    };
    let mut p = PlayerProfile::default();
    p.set_skill_progress(
        "MelvorBase:Woodcutting",
        80,
        crate::skills::standard_xp_for_level(80),
    );
    for (hp, chance, extra) in [(3, 0.0025, false), (10, 0.0025, true), (4, 0.15, true)] {
        let make = |reference| {
            let mut c = forest(hp, chance, extra, reference);
            let tree = c.woodcutting_recipes.get_mut("Tree").unwrap();
            tree.base_experience = 45.;
            tree.random_products_per_hit[0].quantity = 2;
            tree.product.quantity = 3;
            c
        };
        let reference = make(true);
        let cached = make(false);
        for (qty, seconds) in [(50, 86400.), (800, 14432.5), (800, 86000.)] {
            for seed in 0..4 {
                let token = SimJobToken::new();
                let cfg = SkillSimConfig {
                    stop_condition: StopCondition::TargetItemQty {
                        item_id: "Nest".into(),
                        quantity: qty,
                    },
                    max_duration_hours: seconds / 3600.,
                    progression_mode: if seed == 0 {
                        ProgressionMode::FrozenSnapshot
                    } else {
                        ProgressionMode::Dynamic
                    },
                    cancel_token: (seed != 1).then_some(token.clone()),
                    ..Default::default()
                };
                let run = |catalog, shared: bool| {
                    let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
                    let initial = SharedInitialCache::with_wood_rolls(Some(rolls.clone()));
                    let out = simulate_woodcutting(
                        catalog,
                        &p,
                        &SkillLoadout::default(),
                        &target,
                        "Tree",
                        &cfg,
                        &mut rng,
                        shared.then_some(&initial),
                    );
                    (out, rng)
                };
                let expected = run(&reference, false);
                assert_eq!(run(&cached, true), expected);
                assert_eq!(run(&cached, true), expected);
                if seed == 3 {
                    token.cancel();
                    assert_eq!(run(&cached, true), run(&reference, false));
                }
            }
        }
    }
    assert!(
        rolls
            .0
            .get()
            .unwrap()
            .iter()
            .any(|b| !b.lock().unwrap().is_empty())
    );
}
