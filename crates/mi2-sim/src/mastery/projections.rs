//! Frozen activity measurements belong to one job and catalog. Replanning
//! can change which battles are allowed without changing the measurements.
//! Supply prices, incremental progress and validation rolls are separate.
use super::*;
use rustc_hash::FxHashMap;
use std::collections::VecDeque;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, RwLock};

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

const ORDERS_RETENTION_LIMIT: usize = 32;
const REPORTS_RETENTION_LIMIT: usize = 64;

/// Bounded strong retention of identical provisional order books for the request
/// lifetime. Never stores cancelled work or paid trials. Source overrides,
/// safety retries, and bank policy are all part of the exact equality key.
struct LivePrices {
    hash: u64,
    profile: PlayerProfile,
    use_bank: bool,
    exclusions: BTreeSet<String>,
    avoided: BTreeSet<String>,
    reserved: BTreeSet<String>,
    orders: Arc<supplies::Orders>,
}

fn hash_orders_key(
    profile: &PlayerProfile,
    use_bank: bool,
    exclusions: &BTreeSet<String>,
    avoided: &BTreeSet<String>,
    reserved: &BTreeSet<String>,
) -> u64 {
    let mut h = rustc_hash::FxHasher::default();
    use_bank.hash(&mut h);
    exclusions.hash(&mut h);
    avoided.hash(&mut h);
    reserved.hash(&mut h);
    crate::chain::probes::hash_profile_bucket(profile, &mut h);
    h.finish()
}

#[derive(Clone, PartialEq)]
pub(super) struct ReportKey {
    pub(super) profile: PlayerProfile,
    pub(super) skill_id: String,
    pub(super) target_rank_id: Option<String>,
    pub(super) use_bank_stock: bool,
    pub(super) include_locked: bool,
    pub(super) min_thieving_bits: Option<u64>,
    pub(super) handoff_cost_bits: u64,
    pub(super) initial_hours_bits: u64,
    pub(super) quote_limit_bits: Option<u64>,
    pub(super) excluded_skills: BTreeSet<String>,
    pub(super) avoided_sources: BTreeSet<String>,
    pub(super) reserved_outputs: BTreeSet<String>,
    pub(super) excluded_fights: Vec<Fight>,
    pub(super) ranching: crate::passive::RanchContinuation,
}

fn canon_f64_bits(v: f64) -> u64 {
    if v == 0.0 {
        0.0f64.to_bits()
    } else {
        v.to_bits()
    }
}

impl ReportKey {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        req: &MasteryRushRequest,
        handoff_cost: f64,
        probes: &ProbeBook,
        ranching: &crate::passive::RanchContinuation,
        initial_hours: f64,
        quote_limit: Option<f64>,
        excluded_fights: &[Fight],
    ) -> Self {
        Self {
            profile: req.profile.clone(),
            skill_id: req.skill_id.clone(),
            target_rank_id: req.target_rank_id.clone(),
            use_bank_stock: req.use_bank_stock,
            include_locked: req.include_locked,
            min_thieving_bits: req.min_thieving_success_chance.map(canon_f64_bits),
            handoff_cost_bits: canon_f64_bits(handoff_cost),
            initial_hours_bits: canon_f64_bits(initial_hours),
            quote_limit_bits: quote_limit.map(canon_f64_bits),
            excluded_skills: probes.excluded_skills.clone(),
            avoided_sources: probes.avoided_sources.clone(),
            reserved_outputs: probes.reserved_outputs.clone(),
            excluded_fights: excluded_fights.to_vec(),
            ranching: ranching.clone(),
        }
    }

    fn hash_key(&self) -> u64 {
        let mut h = rustc_hash::FxHasher::default();
        self.skill_id.hash(&mut h);
        self.target_rank_id.hash(&mut h);
        self.use_bank_stock.hash(&mut h);
        self.include_locked.hash(&mut h);
        self.min_thieving_bits.hash(&mut h);
        self.handoff_cost_bits.hash(&mut h);
        self.initial_hours_bits.hash(&mut h);
        self.quote_limit_bits.hash(&mut h);
        self.excluded_skills.hash(&mut h);
        self.avoided_sources.hash(&mut h);
        self.reserved_outputs.hash(&mut h);
        self.excluded_fights.len().hash(&mut h);
        self.ranching.reserved.hash(&mut h);
        crate::chain::probes::hash_profile_bucket(&self.profile, &mut h);
        h.finish()
    }
}

struct ReportEntry {
    hash: u64,
    key: ReportKey,
    report: Arc<MasteryRushReport>,
}

#[derive(Clone, Default)]
pub(crate) struct Projections {
    pricing: Arc<Mutex<VecDeque<LivePrices>>>,
    pub(super) hunt_samples: Arc<crate::chain::HuntSamples>,
    pub(crate) wood_rolls: Arc<crate::skills::gathering::WoodRolls>,
    snapshots: Arc<RwLock<SnapshotMap>>,
    reports: Arc<Mutex<VecDeque<ReportEntry>>>,
    pub(crate) planner_cache: Arc<crate::planner::ledger::SharedPlannerCaches>,
    pub(crate) excluded: Vec<Fight>,
}

impl Projections {
    pub(super) fn get_or_compute_report(
        &self,
        key: ReportKey,
        token: &SimJobToken,
        compute: impl FnOnce() -> Result<MasteryRushReport, SimError>,
    ) -> Result<MasteryRushReport, SimError> {
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }
        let hash = key.hash_key();
        if let Ok(mut guard) = self.reports.lock()
            && let Some(pos) = guard.iter().position(|e| e.hash == hash && e.key == key)
        {
            let hit = Arc::clone(&guard[pos].report);
            if pos + 1 < guard.len()
                && let Some(entry) = guard.remove(pos)
            {
                guard.push_back(entry);
            }
            return Ok((*hit).clone());
        }
        let report = compute()?;
        if !token.is_cancelled() {
            let _evicted = if let Ok(mut guard) = self.reports.lock() {
                if let Some(pos) = guard.iter().position(|e| e.hash == hash && e.key == key) {
                    if pos + 1 < guard.len()
                        && let Some(entry) = guard.remove(pos)
                    {
                        guard.push_back(entry);
                    }
                    None
                } else {
                    let evicted = if guard.len() >= REPORTS_RETENTION_LIMIT {
                        guard.pop_front()
                    } else {
                        None
                    };
                    guard.push_back(ReportEntry {
                        hash,
                        key,
                        report: Arc::new(report.clone()),
                    });
                    evicted
                }
            } else {
                None
            };
        }
        Ok(report)
    }

    pub(super) fn orders(
        &self,
        catalog: &GameCatalog,
        profile: &PlayerProfile,
        use_bank: bool,
        probes: &ProbeBook,
    ) -> Arc<supplies::Orders> {
        if !self.excluded.is_empty() || probes.is_cancelled() {
            return Arc::default();
        }
        // Skill and technique levels are frozen. Hunting orders still train
        // the journal, so keep XP within its current level in the key.
        let mut normalized = profile.clone();
        normalized.mastery_guild_task_progress.clear();
        probes.retain_shop_history(catalog, &mut normalized);
        for s in normalized.skills.values_mut() {
            s.xp = 0.0;
        }
        for s in normalized.agility_techniques.values_mut() {
            s.xp = 0.0;
        }
        let hash = hash_orders_key(
            &normalized,
            use_bank,
            &probes.excluded_skills,
            &probes.avoided_sources,
            &probes.reserved_outputs,
        );
        let Ok(mut books) = self.pricing.lock() else {
            return Arc::default();
        };
        if let Some(pos) = books.iter().rposition(|b| {
            b.hash == hash
                && b.use_bank == use_bank
                && b.exclusions == probes.excluded_skills
                && b.avoided == probes.avoided_sources
                && b.reserved == probes.reserved_outputs
                && b.profile == normalized
        }) {
            let orders = Arc::clone(&books[pos].orders);
            // Move hit to back (LRU) so active books stay retained across stages/pilots.
            if pos + 1 < books.len()
                && let Some(entry) = books.remove(pos)
            {
                books.push_back(entry);
            }
            return orders;
        }
        let orders = Arc::default();
        let evicted = if books.len() >= ORDERS_RETENTION_LIMIT {
            books.pop_front()
        } else {
            None
        };
        books.push_back(LivePrices {
            hash,
            profile: normalized,
            use_bank,
            exclusions: probes.excluded_skills.clone(),
            avoided: probes.avoided_sources.clone(),
            reserved: probes.reserved_outputs.clone(),
            orders: Arc::clone(&orders),
        });
        drop(books);
        drop(evicted);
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
        // Normalize fields that `precompute_skill_activity_rates` never reads in
        // FrozenSnapshot mode so bank stock changes on unrelated crafting inputs
        // (e.g. RuneEssence / AirRune) reuse cached activity rates across stages.
        let normalized_owned;
        let key_profile: &PlayerProfile = if matches!(
            skill,
            "MelvorBase:Woodcutting"
                | "MelvorBase:Mining"
                | "MelvorBase:Fishing"
                | "MelvorBase:Firemaking"
                | "MelvorBase:Cooking"
                | "MelvorBase:Smithing"
                | "MelvorBase:Crafting"
                | "MelvorBase:Fletching"
                | "MelvorBase:Herblore"
                | "MelvorBase:Runecrafting"
                | "MelvorBase:Agility"
                | "MelvorBase:Astrology"
        ) {
            let mut p = profile.clone();
            p.mastery_guild_task_progress.clear();
            for s in p.skills.values_mut() {
                s.xp = 0.0;
            }
            for s in p.hunting_journal.values_mut() {
                s.journal_xp = 0.0;
            }
            for s in p.agility_techniques.values_mut() {
                s.xp = 0.0;
            }
            let mut keep_items: rustc_hash::FxHashSet<String> = rustc_hash::FxHashSet::default();
            // Stock can make a potion eligible even before its recipe unlocks.
            for recipe in catalog.herblore_recipes.values() {
                for product in &recipe.products {
                    if p.owned_pool.consumable_quantity(&product.item_id) > 0 {
                        keep_items.insert(product.item_id.clone());
                    }
                }
            }
            let mut keep_prayer = false;
            let active_lo = p.loadout_for_skill(skill);
            for lo in std::iter::once(&active_lo).chain(p.skill_loadouts.values()) {
                for id in lo.equipment.values().chain(lo.toolbelt.values()) {
                    keep_items.insert(id.clone());
                }
                for slot in [&lo.food, &lo.potion, &lo.ammo, &lo.trap, &lo.bait]
                    .into_iter()
                    .flatten()
                    .chain(lo.extra_consumables.values())
                {
                    keep_items.insert(slot.item_id.clone());
                }
                if !lo.prayers.is_empty() {
                    keep_prayer = true;
                }
            }
            p.owned_pool
                .bank_quantities
                .retain(|k, _| keep_items.contains(k));
            p.owned_pool
                .consumable_quantities
                .retain(|k, _| keep_items.contains(k));
            if keep_prayer {
                p.owned_pool
                    .currencies
                    .retain(|k, _| k == "MelvorBase:PrayerPoints");
            } else {
                p.owned_pool.currencies.clear();
            }
            normalized_owned = p;
            &normalized_owned
        } else {
            profile
        };
        let hash = hash_projection_key(skill, threshold, key_profile, excluded_skills);
        let hit = self.snapshots.read().ok().and_then(|guard| {
            guard.buckets.get(&hash).and_then(|bucket| {
                bucket
                    .iter()
                    .rev()
                    .find(|e| {
                        e.skill == skill
                            && e.threshold == threshold
                            && e.excluded_skills == *excluded_skills
                            && e.profile == *key_profile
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
                None,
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
                        && e.profile == *key_profile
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
                    profile: key_profile.clone(),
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
        let c = GameCatalog::default();
        let probes = ProbeBook::default();
        let mut profile = PlayerProfile::default();
        let prices = probes.guild.orders(&c, &profile, true, &probes);
        let weak = Arc::downgrade(&prices);
        assert!(Arc::ptr_eq(
            &prices,
            &probes.clone().guild.orders(&c, &profile, true, &probes)
        ));
        assert!(!Arc::ptr_eq(
            &prices,
            &probes.guild.orders(&c, &profile, false, &probes)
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
                &changed.guild.orders(&c, &profile, true, &changed)
            ));
        }
        profile.owned_pool.set_bank_quantity("MelvorBase:Coal", 1);
        assert!(!Arc::ptr_eq(
            &prices,
            &probes.guild.orders(&c, &profile, true, &probes)
        ));
        let original_ptr = Arc::as_ptr(&prices);
        drop(prices);
        // Bounded strong retention keeps the book alive across short-lived callers...
        assert!(weak.upgrade().is_some());
        let reused = probes
            .guild
            .orders(&c, &PlayerProfile::default(), true, &probes);
        assert_eq!(Arc::as_ptr(&reused), original_ptr);
        drop(reused);
        // ...and evicts & releases it once capacity (`ORDERS_RETENTION_LIMIT`) is exceeded.
        for qty in 2..=(ORDERS_RETENTION_LIMIT as u64 + 4) {
            let mut p = PlayerProfile::default();
            p.owned_pool.set_bank_quantity("MelvorBase:Coal", qty);
            let _ = probes.guild.orders(&c, &p, true, &probes);
        }
        assert!(weak.upgrade().is_none());
        // Dropping the owning `Projections` releases all retained books as well.
        let last = probes.guild.orders(&c, &profile, true, &probes);
        let last_weak = Arc::downgrade(&last);
        drop(last);
        drop(probes);
        assert!(last_weak.upgrade().is_none());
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

    #[test]
    fn normalized_rates_cache_reuses_crafting_rates_across_unrelated_bank_changes_and_invalidates_on_consumable_change()
     {
        let catalog = GameCatalog::default();
        let token = SimJobToken::new();
        let cache = Projections::default();
        let mut base = PlayerProfile::default();
        base.set_skill_level("MelvorBase:Runecrafting", 50);
        base.owned_pool
            .set_bank_quantity("MelvorBase:RuneEssence", 100);
        base.owned_pool
            .set_consumable_quantity("MelvorBase:RcPotion", 5);
        base.skill_loadouts.insert(
            "MelvorBase:Runecrafting".into(),
            SkillLoadout {
                potion: Some(mi2_data::profile::ConsumableSlotConfig::new(
                    "MelvorBase:RcPotion",
                    Default::default(),
                )),
                ..Default::default()
            },
        );

        let r1 = cache
            .rates(
                &catalog,
                &base,
                "MelvorBase:Runecrafting",
                0.0,
                &Default::default(),
                None,
                &token,
            )
            .unwrap();

        // Changing unrelated bank stock and fractional XP within level 50 must hit cache.
        let mut same_rates = base.clone();
        same_rates
            .owned_pool
            .set_bank_quantity("MelvorBase:RuneEssence", 999);
        same_rates
            .owned_pool
            .set_bank_quantity("MelvorBase:AirRune", 5000);
        same_rates.set_skill_progress("MelvorBase:Runecrafting", 50, 123_456.0);
        let r2 = cache
            .rates(
                &catalog,
                &same_rates,
                "MelvorBase:Runecrafting",
                0.0,
                &Default::default(),
                None,
                &token,
            )
            .unwrap();
        assert!(
            Arc::ptr_eq(&r1, &r2),
            "Unrelated bank stock & fractional XP must reuse cached Runecrafting rates"
        );

        // Changing equipped potion stock must invalidate cache.
        let mut diff_potion = base.clone();
        diff_potion
            .owned_pool
            .set_consumable_quantity("MelvorBase:RcPotion", 1);
        let r3 = cache
            .rates(
                &catalog,
                &diff_potion,
                "MelvorBase:Runecrafting",
                0.0,
                &Default::default(),
                None,
                &token,
            )
            .unwrap();
        assert!(
            !Arc::ptr_eq(&r1, &r3),
            "Changing equipped potion consumable quantity must invalidate cached rates"
        );
    }
}
