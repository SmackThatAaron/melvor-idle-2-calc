//! Frozen activity measurements belong to one job and catalog. Replanning
//! can change which battles are allowed without changing the measurements.
//! Supply prices, incremental progress and validation rolls are separate.
use super::*;
use rustc_hash::FxHashMap;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, RwLock, Weak};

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

pub(crate) fn combat_setup(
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

// The cached rates are shared between goals. Filter using the actual swap
// (or the inherited enemy kit) each time the guide consumes those rates.
pub(super) fn permitted(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    excluded: &BTreeSet<String>,
    rate: &ActivityRate,
) -> bool {
    use crate::chain::probes::combat_setup_excluded;
    let ChainTarget::Combat(target) = &rate.target else {
        return true;
    };
    let kit = combat_setup(profile, target, rate.action_setup.as_ref());
    if let CombatTarget::SlayerMaster(id) = target {
        if crate::chain::probes::excludes_skill(catalog, excluded, "MelvorBase:Slayer") {
            return false;
        }
        if !profile.slayer_preferences.enemy_loadouts.is_empty()
            && let Some(master) = catalog.slayer_masters.get(id)
        {
            let pool = crate::combat::slayer::slayer_supply_pool(catalog, profile, master, false);
            if !pool.is_empty() {
                return pool.iter().all(|(enemy, _)| {
                    !combat_setup_excluded(
                        catalog,
                        profile
                            .slayer_preferences
                            .enemy_loadouts
                            .get(enemy)
                            .unwrap_or(&kit),
                        excluded,
                    )
                });
            }
        }
    }
    !combat_setup_excluded(catalog, &kit, excluded)
}

/// Forecast only. The paid ledger uses whole replay events. Include
/// dungeon waves and each assigned enemy, and do not apply the main
/// skill's XP twice. A new HP level can make another encounter safe.
pub(super) fn advance_combat(
    catalog: &GameCatalog,
    profile: &mut PlayerProfile,
    rate: &ActivityRate,
    hours: f64,
) -> bool {
    let ChainTarget::Combat(target) = &rate.target else {
        return false;
    };
    if !rate.is_safe_combat || !hours.is_finite() || hours <= 0. {
        return false;
    }
    let locked = catalog
        .dungeons
        .values()
        .filter(|d| {
            !evaluate_requirements(&catalog.effective_dungeon_requirements(d), profile, catalog)
                .is_unlocked()
        })
        .collect::<Vec<_>>();
    let mut changed = false;
    for (skill, per_hour) in &rate.other_xp_per_hr {
        let old = profile.skill_level(skill);
        if old >= MAX_LIVE_SKILL_LEVEL || !per_hour.is_finite() || *per_hour <= 0. {
            continue;
        }
        let xp = profile
            .skills
            .get(skill)
            .map_or(0., |v| v.xp)
            .max(standard_xp_for_level(old))
            + per_hour * hours;
        let level = old.max(standard_level_from_xp(xp, MAX_LIVE_SKILL_LEVEL));
        profile.set_skill_progress(skill, level, xp);
        changed |= level > old;
    }
    for (enemy, per_hour) in &rate.enemy_kills_per_hr {
        let n = per_hour * hours;
        if !n.is_finite() || n <= 0. {
            continue;
        }
        let value = profile
            .enemy_statistics
            .entry("MelvorBase:CombatEnemyKilled".into())
            .or_default()
            .entry(enemy.clone())
            .or_default();
        *value += n;
        if (*value - value.round()).abs() < 1e-9 {
            *value = value.round();
        }
    }
    if let CombatTarget::Dungeon(id) = target {
        let value = profile
            .dungeon_statistics
            .entry("MelvorBase:CombatDungeonCompleted".into())
            .or_default()
            .entry(id.clone())
            .or_default();
        *value += rate.actions_per_hr * hours;
        if (*value - value.round()).abs() < 1e-9 {
            *value = value.round();
        }
    }
    changed
        || locked.iter().any(|d| {
            evaluate_requirements(&catalog.effective_dungeon_requirements(d), profile, catalog)
                .is_unlocked()
        })
}

const PROJECTIONS_LIMIT: usize = 64;

struct Entry {
    seq: u64,
    skill: String,
    threshold: f64,
    excluded_skills: BTreeSet<String>,
    profile: PlayerProfile,
    rates: Arc<Vec<ActivityRate>>,
}

#[derive(Default)]
struct SnapshotMap {
    next_seq: u64,
    buckets: FxHashMap<u64, Vec<Entry>>,
    fifo: VecDeque<(u64, u64)>,
}

fn hash_projection_key(
    skill: &str,
    threshold: f64,
    profile: &PlayerProfile,
    excluded_skills: &BTreeSet<String>,
) -> u64 {
    let mut h = rustc_hash::FxHasher::default();
    skill.hash(&mut h);
    excluded_skills.hash(&mut h);
    let tbits = if threshold == 0.0 {
        0.0f64.to_bits()
    } else {
        threshold.to_bits()
    };
    tbits.hash(&mut h);
    crate::chain::probes::hash_profile_bucket(profile, &mut h);
    h.finish()
}

/// Only concurrently scored *identical* profiles may share the provisional
/// order book. It never owns the book, its resolved chains, or a paid trial.
/// Source overrides, safety retries, and bank policy affect the answer.
struct LivePrices {
    profile: PlayerProfile,
    use_bank: bool,
    exclusions: BTreeSet<String>,
    avoided: BTreeSet<String>,
    reserved: BTreeSet<String>,
    orders: Weak<supplies::Orders>,
}

#[derive(Clone, Default)]
pub(crate) struct Projections {
    pricing: Arc<std::sync::Mutex<VecDeque<LivePrices>>>,
    snapshots: Arc<RwLock<SnapshotMap>>,
    pub(crate) excluded: Vec<Fight>,
}

impl Projections {
    pub(super) fn orders(
        &self,
        profile: &PlayerProfile,
        use_bank: bool,
        probes: &ProbeBook,
    ) -> Arc<supplies::Orders> {
        if !self.excluded.is_empty() || probes.is_cancelled() {
            return Arc::default();
        }
        let Ok(mut books) = self.pricing.lock() else {
            return Arc::default();
        };
        books.retain(|b| b.orders.strong_count() > 0);
        for b in books.iter().rev() {
            if b.use_bank == use_bank
                && b.exclusions == probes.excluded_skills
                && b.avoided == probes.avoided_sources
                && b.reserved == probes.reserved_outputs
                && b.profile == *profile
                && let Some(orders) = b.orders.upgrade()
            {
                return orders;
            }
        }
        let orders = Arc::default();
        if books.len() >= PROJECTIONS_LIMIT {
            books.pop_front();
        }
        books.push_back(LivePrices {
            profile: profile.clone(),
            use_bank,
            exclusions: probes.excluded_skills.clone(),
            avoided: probes.avoided_sources.clone(),
            reserved: probes.reserved_outputs.clone(),
            orders: Arc::downgrade(&orders),
        });
        orders
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn rates(
        &self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        skill: &str,
        threshold: f64,
        excluded_skills: &BTreeSet<String>,
        cache: Option<&MicroBracketCache>,
        token: &SimJobToken,
    ) -> Result<Arc<Vec<ActivityRate>>, SimError> {
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }
        let hash = hash_projection_key(skill, threshold, profile, excluded_skills);
        let hit = self.snapshots.read().ok().and_then(|guard| {
            guard.buckets.get(&hash).and_then(|bucket| {
                bucket
                    .iter()
                    .rev()
                    .find(|e| {
                        e.skill == skill
                            && e.threshold == threshold
                            && e.excluded_skills == *excluded_skills
                            && e.profile == *profile
                    })
                    .map(|e| Arc::clone(&e.rates))
            })
        });
        let unfiltered = if let Some(rates) = hit {
            rates
        } else {
            // Never hold any lock across nested parallel simulations.
            let rates = Arc::new(precompute_skill_activity_rates(
                catalog,
                profile,
                skill,
                threshold,
                excluded_skills,
                cache,
                token,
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
                bucket.iter().rev().find(|e| {
                    e.skill == skill
                        && e.threshold == threshold
                        && e.excluded_skills == *excluded_skills
                        && e.profile == *profile
                })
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
                    excluded_skills: excluded_skills.clone(),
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
    fn price_books_only_overlap_for_the_same_live_supplier_state() {
        let probes = ProbeBook::default();
        let mut profile = PlayerProfile::default();
        let prices = probes.guild.orders(&profile, true, &probes);
        let weak = Arc::downgrade(&prices);
        assert!(Arc::ptr_eq(
            &prices,
            &probes.clone().guild.orders(&profile, true, &probes)
        ));
        assert!(!Arc::ptr_eq(
            &prices,
            &probes.guild.orders(&profile, false, &probes)
        ));
        for mode in 0..3 {
            let mut changed = probes.clone();
            match mode {
                0 => changed.avoided_sources.insert("source".to_owned()),
                1 => changed.excluded_skills.insert("skill".to_owned()),
                _ => changed.reserved_outputs.insert("item".to_owned()),
            };
            assert!(!Arc::ptr_eq(
                &prices,
                &changed.guild.orders(&profile, true, &changed)
            ));
        }
        profile.owned_pool.set_bank_quantity("MelvorBase:Coal", 1);
        assert!(!Arc::ptr_eq(
            &prices,
            &probes.guild.orders(&profile, true, &probes)
        ));
        drop(prices);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn only_reuse_frozen_rates_for_identical_inputs_and_always_honor_cancellation() {
        let catalog = GameCatalog::default();
        let mut profile = PlayerProfile::default();
        let cache = Projections::default();
        let token = SimJobToken::new();
        let measure = |p: &PlayerProfile, threshold| {
            cache.rates(
                &catalog,
                p,
                "test",
                threshold,
                &Default::default(),
                None,
                &token,
            )
        };
        let first = measure(&profile, 0.).unwrap();
        assert!(Arc::ptr_eq(&first, &measure(&profile, 0.).unwrap()));
        assert!(!Arc::ptr_eq(&first, &measure(&profile, 0.9).unwrap()));
        let restricted = cache
            .rates(
                &catalog,
                &profile,
                "test",
                0.,
                &BTreeSet::from(["MelvorBase:Prayer".into()]),
                None,
                &token,
            )
            .unwrap();
        assert!(!Arc::ptr_eq(&first, &restricted));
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
            cache.rates(
                &catalog,
                &profile,
                "test",
                0.,
                &Default::default(),
                None,
                &token
            ),
            Err(SimError::Cancelled)
        ));
        let fresh_token = SimJobToken::new();
        let recovered = cache
            .rates(
                &catalog,
                &profile,
                "test",
                0.,
                &Default::default(),
                None,
                &fresh_token,
            )
            .expect("cancelled call must not poison snapshot cache");
        assert!(Arc::ptr_eq(
            &recovered,
            &cache
                .rates(
                    &catalog,
                    &profile,
                    "test",
                    0.,
                    &Default::default(),
                    None,
                    &fresh_token
                )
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
            .rates(
                &catalog,
                &profile,
                "test",
                0.,
                &Default::default(),
                None,
                &token,
            )
            .unwrap();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut guard = cache.snapshots.write().unwrap();
            guard.next_seq = 999;
            panic!("intentional poison");
        }));
        assert!(cache.snapshots.is_poisoned());

        let recovered = cache
            .rates(
                &catalog,
                &profile,
                "test",
                0.,
                &Default::default(),
                None,
                &token,
            )
            .expect("poisoned snapshots lock must recover cleanly");
        assert!(!cache.snapshots.is_poisoned());
        assert_eq!(cache.snapshots.read().unwrap().next_seq, 1);
        assert!(Arc::ptr_eq(
            &recovered,
            &cache
                .rates(
                    &catalog,
                    &profile,
                    "test",
                    0.,
                    &Default::default(),
                    None,
                    &token
                )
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
