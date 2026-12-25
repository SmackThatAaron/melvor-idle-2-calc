//! Frozen activity measurements belong to one job and catalog. Replanning
//! can change which battles are allowed without changing the measurements.
//! Supply prices, incremental progress and validation rolls are separate.
use super::*;
use rustc_hash::FxHashMap;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, RwLock};

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Fight {
    target: CombatTarget,
    setup: SkillLoadout,
}

impl Fight {
    pub(crate) fn new(
        profile: &PlayerProfile,
        target: &CombatTarget,
        setup: Option<&SkillLoadout>,
    ) -> Self {
        Self {
            target: target.clone(),
            setup: combat_setup(profile, target, setup),
        }
    }

    fn matches(&self, profile: &PlayerProfile, rate: &ActivityRate) -> bool {
        matches!(&rate.target, ChainTarget::Combat(ct)
            if *ct == self.target
                && self.setup == combat_setup(profile, ct, rate.action_setup.as_ref()))
    }
}

pub(super) fn combat_setup(
    profile: &PlayerProfile,
    target: &CombatTarget,
    setup: Option<&SkillLoadout>,
) -> SkillLoadout {
    setup.cloned().unwrap_or_else(|| match target {
        CombatTarget::EnemyInArea { enemy_id, .. } | CombatTarget::Enemy(enemy_id) => {
            profile.loadout_for_enemy(enemy_id)
        }
        _ => profile.loadout_for_skill("MelvorBase:Combat"),
    })
}

const PROJECTIONS_LIMIT: usize = 64;

struct Entry {
    seq: u64,
    skill: String,
    threshold: f64,
    profile: PlayerProfile,
    rates: Arc<Vec<ActivityRate>>,
}

#[derive(Default)]
struct SnapshotMap {
    next_seq: u64,
    buckets: FxHashMap<u64, Vec<Entry>>,
    fifo: VecDeque<(u64, u64)>,
}

fn hash_projection_key(skill: &str, threshold: f64, profile: &PlayerProfile) -> u64 {
    let mut h = rustc_hash::FxHasher::default();
    skill.hash(&mut h);
    let tbits = if threshold == 0.0 {
        0.0f64.to_bits()
    } else {
        threshold.to_bits()
    };
    tbits.hash(&mut h);
    crate::chain::probes::hash_profile_bucket(profile, &mut h);
    h.finish()
}

#[derive(Clone, Default)]
pub(crate) struct Projections {
    snapshots: Arc<RwLock<SnapshotMap>>,
    pub(crate) excluded: Vec<Fight>,
}

impl Projections {
    pub(super) fn rates(
        &self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        skill: &str,
        threshold: f64,
        cache: Option<&MicroBracketCache>,
        token: &SimJobToken,
    ) -> Result<Arc<Vec<ActivityRate>>, SimError> {
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }
        let hash = hash_projection_key(skill, threshold, profile);
        let hit = self.snapshots.read().ok().and_then(|guard| {
            guard.buckets.get(&hash).and_then(|bucket| {
                bucket
                    .iter()
                    .rev()
                    .find(|e| e.skill == skill && e.threshold == threshold && e.profile == *profile)
                    .map(|e| Arc::clone(&e.rates))
            })
        });
        let unfiltered = if let Some(rates) = hit {
            rates
        } else {
            // Never hold any lock across nested parallel simulations.
            let rates = Arc::new(precompute_skill_activity_rates(
                catalog, profile, skill, threshold, cache, token,
            )?);
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            let mut map = match self.snapshots.write() {
                Ok(g) => g,
                Err(e) => {
                    let mut g = e.into_inner();
                    g.buckets.clear();
                    g.fifo.clear();
                    g.next_seq = 0;
                    self.snapshots.clear_poison();
                    g
                }
            };
            if let Some(existing) = map.buckets.get(&hash).and_then(|bucket| {
                bucket
                    .iter()
                    .rev()
                    .find(|e| e.skill == skill && e.threshold == threshold && e.profile == *profile)
            }) {
                Arc::clone(&existing.rates)
            } else {
                while map.fifo.len() >= PROJECTIONS_LIMIT {
                    if let Some((old_hash, old_seq)) = map.fifo.pop_front()
                        && let Some(bucket) = map.buckets.get_mut(&old_hash)
                    {
                        bucket.retain(|e| e.seq != old_seq);
                        if bucket.is_empty() {
                            map.buckets.remove(&old_hash);
                        }
                    }
                }
                let seq = map.next_seq;
                map.next_seq = map.next_seq.wrapping_add(1);
                map.fifo.push_back((hash, seq));
                map.buckets.entry(hash).or_default().push(Entry {
                    seq,
                    skill: skill.to_owned(),
                    threshold,
                    profile: profile.clone(),
                    rates: Arc::clone(&rates),
                });
                rates
            }
        };
        if self.excluded.is_empty() {
            Ok(unfiltered)
        } else {
            Ok(Arc::new(
                unfiltered
                    .iter()
                    .filter(|r| !self.excluded.iter().any(|f| f.matches(profile, r)))
                    .cloned()
                    .collect(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_reuse_frozen_rates_for_identical_inputs_and_always_honor_cancellation() {
        let catalog = GameCatalog::default();
        let mut profile = PlayerProfile::default();
        let cache = Projections::default();
        let token = SimJobToken::new();
        let measure = |p: &PlayerProfile, threshold| {
            cache.rates(&catalog, p, "test", threshold, None, &token)
        };
        let first = measure(&profile, 0.).unwrap();
        assert!(Arc::ptr_eq(&first, &measure(&profile, 0.).unwrap()));
        assert!(!Arc::ptr_eq(&first, &measure(&profile, 0.9).unwrap()));
        profile.owned_pool.set_bank_quantity("trap", 1);
        let changed = measure(&profile, 0.).unwrap();
        assert!(!Arc::ptr_eq(&first, &changed));
        profile.set_shop_purchase("upgrade", 1);
        assert!(!Arc::ptr_eq(&changed, &measure(&profile, 0.).unwrap()));
        token.cancel();
        assert!(matches!(measure(&profile, 0.), Err(SimError::Cancelled)));

        // Cancelling an uncached projection must not poison `snapshots` for later uncancelled calls.
        profile.set_shop_purchase("uncached_after_cancel", 1);
        assert!(matches!(
            cache.rates(&catalog, &profile, "test", 0., None, &token),
            Err(SimError::Cancelled)
        ));
        let fresh_token = SimJobToken::new();
        let recovered = cache
            .rates(&catalog, &profile, "test", 0., None, &fresh_token)
            .expect("cancelled call must not poison snapshot cache");
        assert!(Arc::ptr_eq(
            &recovered,
            &cache
                .rates(&catalog, &profile, "test", 0., None, &fresh_token)
                .unwrap()
        ));
    }

    #[test]
    fn snapshots_recovers_from_poisoned_rwlock_and_resets_state() {
        let catalog = GameCatalog::default();
        let profile = PlayerProfile::default();
        let cache = Projections::default();
        let token = SimJobToken::new();

        // Populate once so buckets/fifo/next_seq are non-empty.
        let _ = cache
            .rates(&catalog, &profile, "test", 0., None, &token)
            .unwrap();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut guard = cache.snapshots.write().unwrap();
            guard.next_seq = 999;
            panic!("intentional poison");
        }));
        assert!(cache.snapshots.is_poisoned());

        let recovered = cache
            .rates(&catalog, &profile, "test", 0., None, &token)
            .expect("poisoned snapshots lock must recover cleanly");
        assert!(!cache.snapshots.is_poisoned());
        assert_eq!(cache.snapshots.read().unwrap().next_seq, 1);
        assert!(Arc::ptr_eq(
            &recovered,
            &cache
                .rates(&catalog, &profile, "test", 0., None, &token)
                .unwrap()
        ));
    }

    #[test]
    fn rejected_kit_filters_both_explicit_and_inherited_setup_but_keeps_other_stances() {
        let mut profile = PlayerProfile::default();
        let target = CombatTarget::Enemy("bee".into());
        let block = SkillLoadout {
            attack_stance: Some("Block".into()),
            ..Default::default()
        };
        profile
            .slayer_preferences
            .enemy_loadouts
            .insert("bee".into(), block.clone());
        let rejected = Fight::new(&profile, &target, None);
        let mut rate = ActivityRate {
            target: ChainTarget::Combat(target),
            ..Default::default()
        };
        assert!(rejected.matches(&profile, &rate));
        rate.action_setup = Some(block);
        assert!(rejected.matches(&profile, &rate));
        rate.action_setup.as_mut().unwrap().attack_stance = Some("Slash".into());
        assert!(!rejected.matches(&profile, &rate));
        rate.action_setup = None;
        rate.target = ChainTarget::Combat(CombatTarget::Enemy("shark".into()));
        assert!(!rejected.matches(&profile, &rate));
    }
}
