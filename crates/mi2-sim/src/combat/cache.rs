use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};

use rustc_hash::FxHashMap;

use mi2_data::GameCatalog;
use mi2_data::profile::{
    ConsumableSlotConfig, DepletionMode, PlayerProfile, SkillLoadout, TimeWeatherConfig,
};
use rand_core::{Rng, SeedableRng};
use rand_xoshiro::Xoshiro256PlusPlus;

use crate::combat::CombatSimConfig;
use crate::combat::dungeon::run_dungeon_clear;
use crate::combat::tick::{
    ActiveConsumableMask, CombatSessionState, EncounterSample, FightStaticSnapshot,
    run_enemy_encounter, summarize_snapshot,
};
use crate::skills::{ProgressionMode, standard_xp_for_level};

pub const DEFAULT_BRACKET_SAMPLE_COUNT: usize = 64;

/// Exact combat-level bracket key so ANY combat skill level-up immediately transitions
/// to a fresh [`MicroBracketCache`] entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CombatLevelBracket {
    pub attack: u32,
    pub strength: u32,
    pub defence: u32,
    pub hitpoints: u32,
    pub ranged: u32,
    pub magic: u32,
    pub prayer: u32,
    pub slayer: u32,
}

impl CombatLevelBracket {
    pub fn from_profile(profile: &PlayerProfile) -> Self {
        Self {
            attack: profile.skill_level("MelvorBase:Attack"),
            strength: profile.skill_level("MelvorBase:Strength"),
            defence: profile.skill_level("MelvorBase:Defence"),
            hitpoints: profile.skill_level("MelvorBase:Hitpoints"),
            ranged: profile.skill_level("MelvorBase:Ranged"),
            magic: profile.skill_level("MelvorBase:Magic"),
            prayer: profile.skill_level("MelvorBase:Prayer"),
            slayer: profile.skill_level("MelvorBase:Slayer"),
        }
    }
}

/// Canonical cache key `(target_id, loadout_hash, level_bracket, env_hash)` for [`MicroBracketCache`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MicroBracketKey {
    pub target_id: String,
    pub area_id: Option<String>,
    pub is_dungeon: bool,
    pub fighting_slayer_task: bool,
    pub slayer_master_id: Option<String>,
    pub loadout_hash: u64,
    pub level_bracket: CombatLevelBracket,
    pub env_hash: u64,
}

/// Literal tick-simulated encounter sample vector for one stationary combat bracket.
#[derive(Debug, Clone)]
pub struct MicroBracketEntry {
    pub samples: Vec<EncounterSample>,
    pub snapshot: Option<FightStaticSnapshot>,
    pub max_sample_ticks: u64,
    pub max_food_consumed: u64,
    pub max_food_required: u64,
    pub max_prayer_consumed: u64,
    pub max_required_prayer_points: u64,
    pub max_ammo_consumed: u64,
    pub max_runes_consumed: BTreeMap<String, u64>,
    pub max_consumables_consumed: BTreeMap<String, u64>,
    pub max_required_items: BTreeMap<String, u64>,
    // Actual debits across all slots, distinct from charges that were preserved.
    max_items_consumed: Vec<(String, u64)>,
    pub has_any_deaths: bool,
    pub enemy_worst_case_hit: i64,
    pub auto_eat_safe_max_hit: f64,
    stationary_hp: Option<f64>,
    /// Any `quantity > 1` `EquipmentItemEquipped`/`ToolbeltItemEquipped` thresholds on items
    /// consumed by this bracket so `can_safely_bootstrap_next` drops to literal ticks before crossing.
    qty_gate_thresholds: Vec<(String, Vec<u64>)>,
}

impl MicroBracketEntry {
    pub fn from_samples(
        samples: Vec<EncounterSample>,
        snapshot: Option<FightStaticSnapshot>,
        enemy_worst_case_hit: i64,
        auto_eat_safe_max_hit: f64,
    ) -> Self {
        let mut max_sample_ticks = 0u64;
        let mut max_food_consumed = 0u64;
        let mut max_food_required = 0u64;
        let mut max_prayer_consumed = 0u64;
        let mut max_required_prayer_points = 0u64;
        let mut max_ammo_consumed = 0u64;
        let mut max_runes_consumed: BTreeMap<String, u64> = BTreeMap::new();
        let mut max_consumables_consumed: BTreeMap<String, u64> = BTreeMap::new();
        let mut max_required_items: BTreeMap<String, u64> = BTreeMap::new();
        let mut max_items_consumed: BTreeMap<&str, u64> = BTreeMap::new();
        let mut has_any_deaths = false;

        for s in &samples {
            max_sample_ticks = max_sample_ticks.max(s.elapsed_ticks);
            max_food_consumed = max_food_consumed.max(s.food_consumed);
            max_food_required = max_food_required.max(s.food_required);
            max_prayer_consumed = max_prayer_consumed.max(s.prayer_points_consumed);
            max_required_prayer_points = max_required_prayer_points.max(s.required_prayer_points);
            max_ammo_consumed = max_ammo_consumed.max(s.ammo_consumed);
            if !s.survived {
                has_any_deaths = true;
            }
            for (k, &v) in &s.runes_consumed {
                let entry = max_runes_consumed.entry(k.clone()).or_insert(0);
                *entry = (*entry).max(v);
            }
            for (k, &v) in &s.consumables_consumed {
                let entry = max_consumables_consumed.entry(k.clone()).or_insert(0);
                *entry = (*entry).max(v);
            }
            for (k, &v) in &s.required_items {
                let entry = max_required_items.entry(k.clone()).or_insert(0);
                *entry = (*entry).max(v);
            }
            for (id, &qty) in &s.items_consumed {
                let peak = max_items_consumed.entry(id).or_default();
                *peak = (*peak).max(qty);
            }
        }

        Self {
            max_items_consumed: max_items_consumed
                .into_iter()
                .map(|(id, qty)| (id.to_owned(), qty))
                .collect(),
            samples,
            snapshot,
            max_sample_ticks,
            max_food_consumed,
            max_food_required,
            max_prayer_consumed,
            max_required_prayer_points,
            max_ammo_consumed,
            max_runes_consumed,
            max_consumables_consumed,
            max_required_items,
            has_any_deaths,
            enemy_worst_case_hit,
            auto_eat_safe_max_hit,
            stationary_hp: None,
            qty_gate_thresholds: Vec::new(),
        }
    }

    /// Draws one bootstrapped [`EncounterSample`] uniformly with replacement.
    pub fn draw_sample(&self, rng: &mut Xoshiro256PlusPlus) -> Option<&EncounterSample> {
        if self.samples.is_empty() {
            return None;
        }
        let idx = (rng.next_u64() as usize) % self.samples.len();
        Some(&self.samples[idx])
    }
}

const BRACKET_SHARDS: usize = 32;
pub const DEFAULT_MAX_ENTRIES_PER_SHARD: usize = 64;
type ShardBucketEntry = (u64, MicroBracketKey, Option<Arc<MicroBracketEntry>>);

#[derive(Debug, Default)]
struct ShardEntries {
    next_seq: u64,
    buckets: FxHashMap<u64, Vec<ShardBucketEntry>>,
    fifo: VecDeque<(u64, u64)>,
}

impl ShardEntries {
    fn clear(&mut self) {
        self.buckets.clear();
        self.fifo.clear();
    }

    fn count_some(&self) -> usize {
        self.buckets
            .values()
            .flat_map(|b| b.iter())
            .filter(|(_, _, entry)| entry.is_some())
            .count()
    }

    fn insert(
        &mut self,
        bucket: u64,
        key: MicroBracketKey,
        entry: Option<Arc<MicroBracketEntry>>,
        max_entries: usize,
    ) -> Option<Arc<MicroBracketEntry>> {
        let items = self.buckets.entry(bucket).or_default();
        if let Some((_, _, existing)) = items.iter().find(|(_, k, _)| k == &key) {
            return existing.clone();
        }
        while self.fifo.len() >= max_entries {
            let Some((old_bucket, old_seq)) = self.fifo.pop_front() else {
                break;
            };
            if let Some(old_items) = self.buckets.get_mut(&old_bucket) {
                old_items.retain(|(seq, _, _)| *seq != old_seq);
                if old_items.is_empty() {
                    self.buckets.remove(&old_bucket);
                }
            }
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.fifo.push_back((bucket, seq));
        self.buckets
            .entry(bucket)
            .or_default()
            .push((seq, key, entry.clone()));
        entry
    }
}

#[allow(clippy::too_many_arguments)]
fn hash_bracket_key_fields(
    target_id: &str,
    area_id: Option<&str>,
    is_dungeon: bool,
    fighting_slayer_task: bool,
    slayer_master_id: Option<&str>,
    loadout_hash: u64,
    level_bracket: CombatLevelBracket,
    env_hash: u64,
) -> u64 {
    let mut h = FnvHasher::new();
    target_id.hash(&mut h);
    area_id.hash(&mut h);
    is_dungeon.hash(&mut h);
    fighting_slayer_task.hash(&mut h);
    slayer_master_id.hash(&mut h);
    loadout_hash.hash(&mut h);
    level_bracket.hash(&mut h);
    env_hash.hash(&mut h);
    h.finish()
}

#[allow(clippy::too_many_arguments)]
fn bracket_key_matches(
    k: &MicroBracketKey,
    target_id: &str,
    area_id: Option<&str>,
    is_dungeon: bool,
    fighting_slayer_task: bool,
    slayer_master_id: Option<&str>,
    loadout_hash: u64,
    level_bracket: CombatLevelBracket,
    env_hash: u64,
) -> bool {
    k.target_id == target_id
        && k.area_id.as_deref() == area_id
        && k.is_dungeon == is_dungeon
        && k.fighting_slayer_task == fighting_slayer_task
        && k.slayer_master_id.as_deref() == slayer_master_id
        && k.loadout_hash == loadout_hash
        && k.level_bracket == level_bracket
        && k.env_hash == env_hash
}

fn levels_tuple(b: CombatLevelBracket) -> (u32, u32, u32, u32, u32, u32, u32, u32) {
    (
        b.attack,
        b.strength,
        b.defence,
        b.hitpoints,
        b.ranged,
        b.magic,
        b.prayer,
        b.slayer,
    )
}

type InFlightSlot = Arc<Mutex<Option<Option<Arc<MicroBracketEntry>>>>>;

static NEXT_CACHE_ID: AtomicU64 = AtomicU64::new(1);

type QtyGateMap = FxHashMap<String, Vec<u64>>;
type QtyGateCache = Option<(Weak<()>, Arc<QtyGateMap>)>;

/// Thread-safe (`RwLock`-sharded) cache of literal tick-simulated combat encounter samples keyed
/// by `(target_id, loadout_hash, level_bracket, env_hash)`.
///
/// Designed for safe sharing (`&MicroBracketCache` / `Arc<MicroBracketCache>`) across Rayon
/// Monte Carlo threads in Stage-1 previews and Stage-2 full simulations while preserving
/// exact boundary drops to literal tick simulation on dynamic level-ups and finite depletion.
/// Per-key single-flight deduplication ensures concurrent threads missing on the same key
/// populate the bracket only once instead of duplicating 64-encounter warmups.
#[derive(Debug)]
pub struct MicroBracketCache {
    /// Desktop jobs share this cache for one catalog snapshot.
    pub(crate) rankings: crate::runner::ranking_cache::RankingCache,
    pub(crate) prices: crate::chain::probes::PricePool,
    cache_id: u64,
    clear_epoch: AtomicU64,
    sample_count: usize,
    max_entries_per_shard: usize,
    entries: [RwLock<ShardEntries>; BRACKET_SHARDS],
    in_flight: Mutex<FxHashMap<MicroBracketKey, InFlightSlot>>,
    qty_gates: RwLock<QtyGateCache>,
}

impl Default for MicroBracketCache {
    fn default() -> Self {
        Self::new()
    }
}

impl MicroBracketCache {
    pub fn new() -> Self {
        Self::with_sample_count(DEFAULT_BRACKET_SAMPLE_COUNT)
    }

    pub fn with_sample_count(sample_count: usize) -> Self {
        Self::with_capacity(sample_count, DEFAULT_MAX_ENTRIES_PER_SHARD)
    }

    pub fn with_capacity(sample_count: usize, max_entries_per_shard: usize) -> Self {
        Self {
            rankings: Default::default(),
            prices: Default::default(),
            cache_id: NEXT_CACHE_ID.fetch_add(1, Ordering::Relaxed),
            clear_epoch: AtomicU64::new(0),
            sample_count: sample_count.max(8),
            max_entries_per_shard: max_entries_per_shard.max(1),
            entries: std::array::from_fn(|_| RwLock::new(ShardEntries::default())),
            in_flight: Mutex::new(FxHashMap::default()),
            qty_gates: RwLock::new(None),
        }
    }

    /// Creates a shared simulation cache whose completed ranking rows persist atomically per
    /// profile under `sim_cache_dir`, scoped to `catalog_tag`.
    pub fn with_ranking_persistence(
        sim_cache_dir: std::path::PathBuf,
        catalog_tag: String,
    ) -> Self {
        Self {
            rankings: crate::runner::ranking_cache::RankingCache::with_persistence(
                sim_cache_dir,
                catalog_tag,
            ),
            prices: Default::default(),
            cache_id: NEXT_CACHE_ID.fetch_add(1, Ordering::Relaxed),
            clear_epoch: AtomicU64::new(0),
            sample_count: DEFAULT_BRACKET_SAMPLE_COUNT,
            max_entries_per_shard: DEFAULT_MAX_ENTRIES_PER_SHARD,
            entries: std::array::from_fn(|_| RwLock::new(ShardEntries::default())),
            in_flight: Mutex::new(FxHashMap::default()),
            qty_gates: RwLock::new(None),
        }
    }

    fn qty_gates_for(&self, catalog: &GameCatalog) -> Arc<FxHashMap<String, Vec<u64>>> {
        let id = catalog.identity.downgrade();
        if let Ok(guard) = self.qty_gates.read()
            && let Some((weak, map)) = guard.as_ref()
            && weak.upgrade().is_some()
            && Weak::ptr_eq(weak, &id)
        {
            return Arc::clone(map);
        }
        let built = Arc::new(collect_qty_gate_thresholds(catalog));
        if let Ok(mut guard) = self.qty_gates.write() {
            *guard = Some((id, Arc::clone(&built)));
        }
        built
    }

    /// Returns hit/miss counters from the most recently published ranking scan.
    pub fn last_ranking_scan_stats(&self) -> crate::runner::ranking_cache::RankingCacheStats {
        self.rankings.last_scan_stats()
    }

    /// Removes cached ranking rows (in-memory and on disk) belonging to `profile_id`.
    pub fn clear_profile(&self, profile_id: &str) {
        self.rankings.clear_profile(profile_id);
    }

    /// Retires persisted ranking cache writes under its filesystem lock before catalog replacement.
    pub fn retire_and_drain(&self) {
        self.rankings.retire_and_drain();
    }

    /// Clears all in-memory simulation caches and deletes all persisted ranking cache files.
    pub fn clear_all_persisted(&self) {
        self.clear_epoch.fetch_add(1, Ordering::AcqRel);
        self.rankings.clear_all_persisted();
        self.prices.clear();
        for shard in &self.entries {
            if let Ok(mut guard) = shard.write() {
                guard.clear();
            }
        }
        if let Ok(mut in_flight) = self.in_flight.lock() {
            in_flight.clear();
        }
    }

    /// Deletes persisted ranking cache files for `profile_id` directly from `sim_cache_dir`
    /// (safe to call even before a catalog/cache instance is initialized).
    pub fn delete_persisted_profile_files(sim_cache_dir: &std::path::Path, profile_id: &str) {
        crate::runner::ranking_cache::persist::delete_profile_snapshots(sim_cache_dir, profile_id);
    }

    /// Deletes all persisted ranking cache files directly from `sim_cache_dir`.
    pub fn delete_all_persisted_files(sim_cache_dir: &std::path::Path) {
        crate::runner::ranking_cache::persist::delete_all_snapshots(sim_cache_dir);
    }

    pub fn sample_count(&self) -> usize {
        self.sample_count
    }

    pub fn max_entries_per_shard(&self) -> usize {
        self.max_entries_per_shard
    }

    pub fn len(&self) -> usize {
        self.entries
            .iter()
            .map(|shard| shard.read().map(|g| g.count_some()).unwrap_or(0))
            .sum()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        self.clear_epoch.fetch_add(1, Ordering::AcqRel);
        self.rankings.clear();
        self.prices.clear();
        for shard in &self.entries {
            if let Ok(mut guard) = shard.write() {
                guard.clear();
            }
        }
        if let Ok(mut in_flight) = self.in_flight.lock() {
            in_flight.clear();
        }
    }

    /// Looks up or populates the stationary bracket entry for `(session, target_id, area_id, is_dungeon, cfg)`.
    #[allow(clippy::too_many_arguments)]
    pub fn get_or_populate(
        &self,
        catalog: &GameCatalog,
        session: &mut CombatSessionState,
        target_id: &str,
        area_id: Option<&str>,
        is_dungeon: bool,
        cfg: &CombatSimConfig,
    ) -> Option<Arc<MicroBracketEntry>> {
        // Callers of the public API can edit the profile, loadout, or mask between lookups
        // (not just skill levels). Re-verify levels, env_hash, and effective loadout hash
        // against cached session state before consulting the fast bracket handle.
        let cfg_key = hash_cfg_env(cfg);
        let env_hash = hash_env(&session.profile, cfg, Some(catalog));
        let loadout_hash = hash_effective_loadout(&session.base_loadout, &session.mask);
        let levels = levels_tuple(CombatLevelBracket::from_profile(&session.profile));
        let handle_stale = session.cached_bracket_handle.get_mut().as_ref().is_some_and(|h| {
            h.levels != levels
                || session.cached_env_hash.get() != Some((cfg_key, env_hash))
                || session.cached_loadout_hash.get() != Some(loadout_hash)
        });
        let env_stale = session
            .cached_env_hash
            .get()
            .is_some_and(|(cached_cfg, cached_env)| cached_cfg == cfg_key && cached_env != env_hash);
        let loadout_stale = session
            .cached_loadout_hash
            .get()
            .is_some_and(|cached_lo| cached_lo != loadout_hash);
        if handle_stale || env_stale || loadout_stale {
            session.invalidate_snapshots();
        }
        self.get_for_trial(catalog, session, target_id, area_id, is_dungeon, cfg)
    }

    pub(super) fn get_for_trial(
        &self,
        catalog: &GameCatalog,
        session: &mut CombatSessionState,
        target_id: &str,
        area_id: Option<&str>,
        is_dungeon: bool,
        cfg: &CombatSimConfig,
    ) -> Option<Arc<MicroBracketEntry>> {
        // Never populate or consult the stationary bracket cache when charge-draining bonus events,
        // lingering player combat effects, or inactive food are present (prevents cache poisoning!).
        if cfg.cancelled()
            || session.active_astrology_bonus_event.is_some()
            || session.active_rare_bonus_event.is_some()
            || !session.player_effects.player.is_empty()
            || !session.mask.food_active
        {
            return None;
        }

        let eff_slayer = cfg.fighting_slayer_task;
        let eff_master = eff_slayer
            .then_some(cfg.slayer_master_id.as_deref())
            .flatten();
        let epoch = self.clear_epoch.load(Ordering::Acquire);
        let cfg_key = hash_cfg_env(cfg);

        // If dirty or recently-flushed item stock crossed any `quantity > 1`
        // EquipmentItemEquipped/ToolbeltItemEquipped gate threshold, invalidate cached
        // snapshots, env hash, and bracket handle before consulting them.
        if session.profile_stocks_dirty || !session.pending_qty_gate_deltas.is_empty() {
            let qty_gates = self.qty_gates_for(catalog);
            let crossed = !qty_gates.is_empty()
                && (session
                    .pending_qty_gate_deltas
                    .iter()
                    .any(|(item_id, &(old, latest))| {
                        qty_gates.get(item_id).is_some_and(|thresholds| {
                            let cur = session.item_stocks.get(item_id).copied().unwrap_or(latest);
                            thresholds.iter().any(|&q| (old >= q) != (cur >= q))
                        })
                    })
                    || (session.profile_stocks_dirty
                        && session.item_stocks.iter().any(|(item_id, &rem)| {
                            qty_gates.get(item_id).is_some_and(|thresholds| {
                                let old = session.profile.owned_pool.consumable_quantity(item_id);
                                thresholds.iter().any(|&q| (old >= q) != (rem >= q))
                            })
                        })));
            session.pending_qty_gate_deltas.clear();
            if crossed {
                session.invalidate_snapshots();
            }
        }

        if let Some(handle) = session.cached_bracket_handle.get_mut()
            && handle.cache_id == self.cache_id
            && handle.clear_epoch == epoch
            && handle.target_id == target_id
            && handle.area_id.as_deref() == area_id
            && handle.is_dungeon == is_dungeon
            && handle.populate_bracket_cache == cfg.populate_bracket_cache
            && handle.cfg_key == cfg_key
            && handle.fighting_slayer_task == eff_slayer
            && handle.slayer_master_id.as_deref() == eff_master
        {
            return handle.entry.clone();
        }

        session.flush_profile_stocks();
        if session.has_missing_configured_supply(catalog, cfg) {
            return None;
        }

        let level_bracket = CombatLevelBracket::from_profile(&session.profile);
        let lvls = levels_tuple(level_bracket);
        let env_hash = match session.cached_env_hash.get() {
            Some((cached_cfg, env)) if cached_cfg == cfg_key => env,
            _ => {
                let env = hash_env(&session.profile, cfg, Some(catalog));
                session.cached_env_hash.set(Some((cfg_key, env)));
                env
            }
        };
        let loadout_hash = match session.cached_loadout_hash.get() {
            Some(kit) => kit,
            None => {
                let kit = hash_effective_loadout(&session.base_loadout, &session.mask);
                session.cached_loadout_hash.set(Some(kit));
                kit
            }
        };

        let bucket = hash_bracket_key_fields(
            target_id,
            area_id,
            is_dungeon,
            eff_slayer,
            eff_master,
            loadout_hash,
            level_bracket,
            env_hash,
        );
        let shard = &self.entries[(bucket as usize) & (BRACKET_SHARDS - 1)];
        let store_handle = |entry: &Option<Arc<MicroBracketEntry>>| {
            if self.clear_epoch.load(Ordering::Acquire) != epoch {
                return;
            }
            *session.cached_bracket_handle.borrow_mut() =
                Some(crate::combat::tick::CachedBracketHandle {
                    cache_id: self.cache_id,
                    clear_epoch: epoch,
                    target_id: target_id.to_owned(),
                    area_id: area_id.map(str::to_owned),
                    is_dungeon,
                    populate_bracket_cache: cfg.populate_bracket_cache,
                    cfg_key,
                    fighting_slayer_task: eff_slayer,
                    slayer_master_id: eff_master.map(str::to_owned),
                    levels: lvls,
                    entry: entry.clone(),
                });
        };

        if let Ok(guard) = shard.read()
            && let Some(items) = guard.buckets.get(&bucket)
            && let Some((_, _, existing)) = items.iter().find(|(_, k, _)| {
                bracket_key_matches(
                    k,
                    target_id,
                    area_id,
                    is_dungeon,
                    eff_slayer,
                    eff_master,
                    loadout_hash,
                    level_bracket,
                    env_hash,
                )
            })
        {
            store_handle(existing);
            return existing.clone();
        }

        if !cfg.populate_bracket_cache {
            return None;
        }

        let key = build_bracket_key_with_hashes(
            &session.profile,
            loadout_hash,
            target_id,
            area_id,
            is_dungeon,
            cfg,
            env_hash,
        );

        // Single-flight deduplication: if another Rayon thread is already populating this exact
        // bracket key, wait on its per-key slot rather than running 64 duplicate fights.
        let slot = {
            let mut map = self.in_flight.lock().ok()?;
            // Re-check populated cache under lock in case the prior leader just finished
            if let Ok(guard) = shard.read()
                && let Some(items) = guard.buckets.get(&bucket)
                && let Some((_, _, existing)) = items.iter().find(|(_, k, _)| k == &key)
            {
                store_handle(existing);
                return existing.clone();
            }
            Arc::clone(
                map.entry(key.clone())
                    .or_insert_with(|| Arc::new(Mutex::new(None))),
            )
        };

        let mut slot_guard = slot.lock().ok()?;
        if let Some(done) = slot_guard.as_ref() {
            if self.clear_epoch.load(Ordering::Acquire) != epoch {
                return None;
            }
            store_handle(done);
            return done.clone();
        }

        // Re-check entries after acquiring slot lock (leader may have already inserted)
        if let Ok(guard) = shard.read()
            && let Some(items) = guard.buckets.get(&bucket)
            && let Some((_, _, existing)) = items.iter().find(|(_, k, _)| k == &key)
        {
            if self.clear_epoch.load(Ordering::Acquire) != epoch {
                return None;
            }
            let res = existing.clone();
            *slot_guard = Some(res.clone());
            store_handle(&res);
            return res;
        }

        // Drop guard guarantees in_flight cleanup even if populate_bracket unwinds,
        // without removing a newer slot inserted after `clear()`.
        struct InFlightCleanup<'a> {
            in_flight: &'a Mutex<FxHashMap<MicroBracketKey, InFlightSlot>>,
            key: MicroBracketKey,
            slot: InFlightSlot,
        }
        impl Drop for InFlightCleanup<'_> {
            fn drop(&mut self) {
                if let Ok(mut map) = self.in_flight.lock()
                    && map
                        .get(&self.key)
                        .is_some_and(|cur| Arc::ptr_eq(cur, &self.slot))
                {
                    map.remove(&self.key);
                }
            }
        }
        let _cleanup = InFlightCleanup {
            in_flight: &self.in_flight,
            key: key.clone(),
            slot: Arc::clone(&slot),
        };

        let qty_gates = self.qty_gates_for(catalog);
        let entry = populate_bracket(
            catalog,
            &session.profile,
            &session.base_loadout,
            &session.mask,
            target_id,
            area_id,
            is_dungeon,
            cfg,
            self.sample_count,
            key_seed(&key),
            &qty_gates,
        )
        .map(Arc::new);

        // A cancelled warmup is neither a valid sample pool nor proof
        // that this configuration cannot use the cache.
        if cfg.cancelled() {
            return None;
        }
        let result = if let Ok(mut guard) = shard.write() {
            if self.clear_epoch.load(Ordering::Acquire) != epoch {
                return None;
            }
            guard.insert(bucket, key, entry, self.max_entries_per_shard)
        } else {
            if self.clear_epoch.load(Ordering::Acquire) != epoch {
                return None;
            }
            entry
        };

        *slot_guard = Some(result.clone());
        store_handle(&result);
        result
    }
}

/// Returns `true` iff it is mathematically safe to bootstrap the next encounter from `entry`
/// without crossing any death, non-stationary HP drain, or finite consumable depletion boundary
/// (food, ammo, runes, prayer points, potions, toolbelt/equipment charges). When `false`, the
/// caller drops down to literal 60 Hz tick simulation for exact depletion & death fidelity.
pub fn can_safely_bootstrap_next(
    catalog: &GameCatalog,
    session: &CombatSessionState,
    entry: &MicroBracketEntry,
) -> bool {
    if entry.samples.is_empty()
        || entry.has_any_deaths
        || (!session.hp_initialized && session.profile.current_hp.is_some())
        || (session.hp_initialized && entry.stationary_hp != Some(session.auto_eat.current_hp))
    {
        return false;
    }

    // Active timed or charge-draining bonus events (`BlueMoon`, `BloodMoon`, `CombatAurora`),
    // lingering player combat effects, inactive food, or depleted supplies are non-stationary -> run exact 60 Hz ticks!
    if session.active_astrology_bonus_event.is_some()
        || session.active_rare_bonus_event.is_some()
        || !session.player_effects.player.is_empty()
        || !session.mask.food_active
        || !session.mask.depleted_items.is_empty()
    {
        return false;
    }

    // If the bracket's analytical worst-case enemy hit exceeds Auto-Eat safe max hit,
    // a rare lethal crit/max-roll can kill the player -> run exact 60 Hz ticks!
    if (entry.enemy_worst_case_hit as f64) > entry.auto_eat_safe_max_hit {
        return false;
    }

    // Without enabled food, Player HP monotonically drains with no Auto-Eat equilibrium -> drop to direct tick!
    let Some(food) = session.base_loadout.food.as_ref().filter(|f| f.enabled) else {
        return false;
    };

    // Check finite food depletion margin
    if food.depletion_mode == DepletionMode::Deplete {
        let margin = entry.max_food_consumed.saturating_mul(2).max(1);
        if session.auto_eat.food_remaining <= margin
            || session.auto_eat.food_remaining < entry.max_food_required
        {
            return false;
        }
    }

    // Check finite prayer points margin
    if session.base_loadout.prayer_depletion_mode == DepletionMode::Deplete
        && !session.mask.active_prayer_slots.is_empty()
    {
        let margin = entry.max_prayer_consumed.saturating_mul(2).max(1);
        if session.prayer_points_remaining <= margin
            || session.prayer_points_remaining < entry.max_required_prayer_points
        {
            return false;
        }
    }

    // Guard 0-ammo / 0-rune start under `Deplete` EVEN when preservation chance == 1.0!
    if let Some(snap) = &entry.snapshot {
        if snap.player_required_ammo_type.is_some()
            && session_ammo_mode(catalog, session, snap.player_ammo_item_id.as_deref())
                == DepletionMode::Deplete
        {
            match snap.player_ammo_item_id.as_deref() {
                Some(ammo_id) if session.stock_of(ammo_id) > 0 => {}
                _ => return false,
            }
        }
        if session.base_loadout.rune_depletion_mode == DepletionMode::Deplete {
            for rc in &snap.player_spell_rune_costs {
                if session.stock_of(&rc.item_id) < rc.quantity.max(1) as u64 {
                    return false;
                }
            }
            if snap.player_imbuement_id.is_some() {
                for rc in &snap.player_imbuement_rune_costs {
                    if session.stock_of(&rc.item_id) < rc.quantity.max(1) as u64 {
                        return false;
                    }
                }
            }
        }
    }

    // Check finite ammo margin (supports both `loadout.ammo` and `equipment["MelvorBase:Ammo"]`-only)
    let active_ammo: Option<(&str, DepletionMode)> = entry
        .snapshot
        .as_ref()
        .and_then(|snap| {
            snap.player_ammo_item_id
                .as_deref()
                .map(|id| (id, session_ammo_mode(catalog, session, Some(id))))
        })
        .or_else(|| {
            session
                .base_loadout
                .ammo
                .as_ref()
                .filter(|a| a.enabled)
                .map(|a| (a.item_id.as_str(), a.depletion_mode))
        });
    if let Some((ammo_id, ammo_mode)) = active_ammo
        && ammo_mode == DepletionMode::Deplete
        && session.mask.ammo_active
    {
        let margin = entry.max_ammo_consumed.saturating_mul(2).max(1);
        if session.stock_of(ammo_id) <= margin {
            return false;
        }
    }

    // Check finite runes margin (spell + imbuement)
    if session.base_loadout.rune_depletion_mode == DepletionMode::Deplete {
        for (rune_id, &max_burn) in &entry.max_runes_consumed {
            let margin = max_burn.saturating_mul(2).max(1);
            if session.stock_of(rune_id) <= margin {
                return false;
            }
        }
    }

    // Check finite potions / toolbelt / equipment charge margins
    for (item_id, &max_burn) in &entry.max_consumables_consumed {
        let is_deplete = session
            .base_loadout
            .potion
            .as_ref()
            .filter(|p| p.enabled && &p.item_id == item_id)
            .map(|p| p.depletion_mode == DepletionMode::Deplete)
            .or_else(|| {
                session
                    .base_loadout
                    .extra_consumables
                    .values()
                    .find(|c| c.enabled && &c.item_id == item_id)
                    .map(|c| c.depletion_mode == DepletionMode::Deplete)
            })
            .unwrap_or(true);
        if is_deplete {
            let margin = max_burn.saturating_mul(2).max(1);
            if session.stock_of(item_id) <= margin {
                return false;
            }
        }
    }

    // A cached encounter rolls loot before applying its aggregate costs.
    // An override can outlast the actual bank stack. Replay the ticks if
    // freeing that stack could admit another drop, even with slots currently
    // available (one kill can roll several different items).
    for (id, qty) in &entry.max_items_consumed {
        if session.bank.would_free_stack(id, *qty)
            && session_item_is_deplete(catalog, session, entry.snapshot.as_ref(), id)
        {
            return false;
        }
    }

    // Check finite per-item peak requirements (catches 100%-preserved slots & buffs with 0 burn)
    for (item_id, &max_req) in &entry.max_required_items {
        if session_item_is_deplete(catalog, session, entry.snapshot.as_ref(), item_id)
            && session.stock_of(item_id) < max_req
        {
            return false;
        }
    }

    // Drop to literal ticks before any consumed item crosses a `quantity > 1`
    // EquipmentItemEquipped / ToolbeltItemEquipped gate threshold.
    for (item_id, thresholds) in &entry.qty_gate_thresholds {
        if !session_item_is_deplete(catalog, session, entry.snapshot.as_ref(), item_id) {
            continue;
        }
        let max_burn = entry
            .max_items_consumed
            .iter()
            .find(|(id, _)| id == item_id)
            .map_or(0, |(_, q)| *q)
            .max(
                entry
                    .max_consumables_consumed
                    .get(item_id)
                    .copied()
                    .unwrap_or(0),
            );
        if max_burn == 0 {
            continue;
        }
        let stock = session.stock_of(item_id);
        let margin = max_burn.saturating_mul(2).max(1);
        if thresholds
            .iter()
            .any(|&q| stock >= q && stock.saturating_sub(margin) < q)
        {
            return false;
        }
    }

    true
}

fn session_item_is_deplete(
    catalog: &GameCatalog,
    session: &CombatSessionState,
    snapshot: Option<&FightStaticSnapshot>,
    item_id: &str,
) -> bool {
    let mut matched = false;
    let mut any_deplete = false;
    if let Some(f) = &session.base_loadout.food
        && f.enabled
        && f.item_id == item_id
    {
        matched = true;
        any_deplete |= f.depletion_mode == DepletionMode::Deplete;
    }
    if let Some(p) = &session.base_loadout.potion
        && p.enabled
        && p.item_id == item_id
    {
        matched = true;
        any_deplete |= p.depletion_mode == DepletionMode::Deplete;
    }
    if let Some(a) = &session.base_loadout.ammo
        && a.enabled
        && a.item_id == item_id
    {
        matched = true;
        any_deplete |= a.depletion_mode == DepletionMode::Deplete;
    }
    for c in session.base_loadout.extra_consumables.values() {
        if c.enabled && c.item_id == item_id {
            matched = true;
            any_deplete |= c.depletion_mode == DepletionMode::Deplete;
        }
    }
    if let Some(snap) = snapshot {
        if snap.player_ammo_item_id.as_deref() == Some(item_id) {
            matched = true;
            any_deplete |=
                session_ammo_mode(catalog, session, Some(item_id)) == DepletionMode::Deplete;
        }
        if snap
            .player_spell_rune_costs
            .iter()
            .chain(&snap.player_imbuement_rune_costs)
            .any(|rc| rc.item_id == item_id)
        {
            matched = true;
            any_deplete |= session.base_loadout.rune_depletion_mode == DepletionMode::Deplete;
        }
    }
    if matched { any_deplete } else { true }
}

/// A level gained inside the encounter can affect its remaining attacks and rewards.
pub fn sample_crosses_level_boundary(
    session: &CombatSessionState,
    sample: &EncounterSample,
    cfg: &CombatSimConfig,
) -> bool {
    sample.xp_gained.iter().any(|(skill, gain)| {
        let (level, previous) = session
            .profile
            .skills
            .get(skill)
            .map_or((1, 0.), |state| (state.level, state.xp));
        let xp = previous + gain;
        // Even a frozen trial needs the exact attack tick of the final award.
        session.would_reach_goal(skill, xp)
            || (cfg.progression_mode == ProgressionMode::Dynamic
                && (level == 0
                    || (level < cfg.skill_level_cap
                        && xp.is_finite()
                        && xp >= standard_xp_for_level(level + 1))))
    })
}

// Bracket snapshots use unlimited stock while sampling. Resolve depletion from the actual
// loadout, including weapon-as-ammunition and equipment-slot ammunition.
fn session_ammo_mode(
    catalog: &GameCatalog,
    session: &CombatSessionState,
    ammo_id: Option<&str>,
) -> DepletionMode {
    if let Some(id) = ammo_id {
        if super::resolved_loadout_ammo_depletes(catalog, &session.base_loadout, id) {
            DepletionMode::Deplete
        } else {
            DepletionMode::Infinite
        }
    } else {
        DepletionMode::Deplete
    }
}

/// Applies one bootstrapped [`EncounterSample`] to mutable `session` (updating elapsed ticks,
/// finite stocks, prayer points, food stock, and dynamic combat XP / level-ups).
pub fn apply_bootstrapped_sample_to_session(
    catalog: &GameCatalog,
    session: &mut CombatSessionState,
    sample: &EncounterSample,
    entry: &MicroBracketEntry,
    cfg: &CombatSimConfig,
) {
    let snapshot = entry.snapshot.as_ref();
    if let Some(hp) = entry.stationary_hp {
        session.auto_eat.current_hp = hp;
        session.hp_initialized = true;
    }
    session.elapsed_ticks += sample.elapsed_ticks;
    session.kills_so_far += sample.kills;

    let ae = &mut session.auto_eat;
    ae.food_required = ae
        .food_required
        .max(ae.total_food_consumed.saturating_add(sample.food_required));
    ae.total_food_consumed += sample.food_consumed;
    ae.total_food_eaten += sample.food_eaten;
    ae.total_food_preserved += sample.food_eaten.saturating_sub(sample.food_consumed);
    ae.total_triggers += sample.auto_eat_triggers;

    // Deduct finite food stock (syncing authoritative item_stocks & bank_quantities too)
    if sample.food_consumed > 0
        && let Some(food_id) = session
            .base_loadout
            .food
            .as_ref()
            .filter(|f| f.enabled && f.depletion_mode == DepletionMode::Deplete)
            .map(|f| f.item_id.clone())
    {
        session.auto_eat.food_remaining = session
            .auto_eat
            .food_remaining
            .saturating_sub(sample.food_consumed);
        session.bank.consume(&food_id, sample.food_consumed);
        session.sync_pool_stock(&food_id, session.auto_eat.food_remaining);
    }

    // Deduct finite prayer points
    if sample.prayer_points_consumed > 0
        && session.base_loadout.prayer_depletion_mode == DepletionMode::Deplete
    {
        session.pay_prayer_points(sample.prayer_points_consumed);
    }

    // Deduct finite ammo (supports `loadout.ammo`, `MelvorBase:Ammo`, and thrown weapons)
    if sample.ammo_consumed > 0 {
        let ammo_opt: Option<(String, DepletionMode)> = snapshot
            .and_then(|snap| {
                snap.player_ammo_item_id
                    .as_ref()
                    .map(|id| (id.clone(), session_ammo_mode(catalog, session, Some(id))))
            })
            .or_else(|| {
                super::resolved_loadout_ammo_id(catalog, &session.base_loadout).map(|id| {
                    let mode = session_ammo_mode(catalog, session, Some(&id));
                    (id, mode)
                })
            });
        if let Some((ammo_id, ammo_mode)) = ammo_opt
            && ammo_mode == DepletionMode::Deplete
        {
            session.consume_stock(&ammo_id, sample.ammo_consumed, DepletionMode::Deplete);
        }
    }

    // Deduct finite runes
    if session.base_loadout.rune_depletion_mode == DepletionMode::Deplete {
        for (rune_id, &qty) in &sample.runes_consumed {
            session.consume_stock(rune_id, qty, DepletionMode::Deplete);
        }
    }

    // Deduct finite potions / toolbelt / equipment charges
    for (item_id, &qty) in &sample.consumables_consumed {
        let mode = session
            .base_loadout
            .potion
            .as_ref()
            .filter(|p| p.enabled && &p.item_id == item_id)
            .map(|p| p.depletion_mode)
            .or_else(|| {
                session
                    .base_loadout
                    .extra_consumables
                    .values()
                    .find(|c| c.enabled && &c.item_id == item_id)
                    .map(|c| c.depletion_mode)
            })
            .unwrap_or(DepletionMode::Deplete);
        session.consume_stock(item_id, qty, mode);
    }

    // Apply Combat & Prayer XP (may cross level thresholds in Dynamic mode -> new bracket!)
    for (skill_id, &xp) in &sample.xp_gained {
        session.award_skill_xp(skill_id, xp, cfg);
    }
}

#[allow(clippy::too_many_arguments)]
fn populate_bracket(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    base_loadout: &SkillLoadout,
    mask: &ActiveConsumableMask,
    target_id: &str,
    area_id: Option<&str>,
    is_dungeon: bool,
    cfg: &CombatSimConfig,
    sample_count: usize,
    seed: u64,
    qty_gates: &FxHashMap<String, Vec<u64>>,
) -> Option<MicroBracketEntry> {
    // Build a stationary loadout where every active consumable in `mask` runs in Infinite mode
    // so the stationary sample distribution reflects the exact active-buff bracket without
    // depleting mid-sampling.
    let mut stationary_loadout = mask.effective_loadout(base_loadout);
    if let Some(f) = &mut stationary_loadout.food {
        f.depletion_mode = DepletionMode::Infinite;
    }
    if let Some(p) = &mut stationary_loadout.potion {
        p.depletion_mode = DepletionMode::Infinite;
    }
    if let Some(ammo_id) = super::resolved_loadout_ammo_id(catalog, &stationary_loadout) {
        stationary_loadout.ammo =
            Some(ConsumableSlotConfig::new(&ammo_id, DepletionMode::Infinite));
        for c in stationary_loadout.extra_consumables.values_mut() {
            if c.item_id == ammo_id {
                c.depletion_mode = DepletionMode::Infinite;
            }
        }
    } else if let Some(a) = &mut stationary_loadout.ammo {
        a.depletion_mode = DepletionMode::Infinite;
    }
    for c in stationary_loadout.extra_consumables.values_mut() {
        c.depletion_mode = DepletionMode::Infinite;
    }
    for (slot_id, item_id) in stationary_loadout.equipment.clone() {
        if catalog
            .items
            .get(&item_id)
            .and_then(|it| it.capabilities.equipment.as_ref())
            .is_some_and(|eq| !eq.consumes_on.is_empty())
            && !stationary_loadout
                .extra_consumables
                .values()
                .any(|c| c.item_id == item_id)
        {
            stationary_loadout.extra_consumables.insert(
                slot_id,
                ConsumableSlotConfig::new(item_id, DepletionMode::Infinite),
            );
        }
    }
    for (slot_id, item_id) in stationary_loadout.toolbelt.clone() {
        if catalog
            .items
            .get(&item_id)
            .and_then(|it| it.capabilities.toolbelt.as_ref())
            .is_some_and(|tb| !tb.consumes_on.is_empty())
            && !stationary_loadout
                .extra_consumables
                .values()
                .any(|c| c.item_id == item_id)
        {
            stationary_loadout.extra_consumables.insert(
                slot_id,
                ConsumableSlotConfig::new(item_id, DepletionMode::Infinite),
            );
        }
    }
    stationary_loadout.rune_depletion_mode = DepletionMode::Infinite;
    stationary_loadout.prayer_depletion_mode = DepletionMode::Infinite;

    let stationary_cfg = CombatSimConfig {
        progression_mode: ProgressionMode::FrozenSnapshot,
        stop_on_death: false,
        collect_stat_provenance: false,
        ..cfg.clone()
    };

    let init_hp = i64::from(profile.skill_level("MelvorBase:Hitpoints")) * 10;
    let mut sample_session = CombatSessionState::new(
        catalog,
        profile,
        &stationary_loadout,
        init_hp.max(10),
        &stationary_cfg,
    );
    // Initial unmodified imbuement activation is accounted once per real session/switch,
    // not repeated inside stationary cached encounter samples.
    sample_session.imbuement_activation_checked = true;
    let mut rng = Xoshiro256PlusPlus::seed_from_u64(seed);
    let mut last_snap: Option<FightStaticSnapshot> = None;
    let mut stationary_hp = None;

    // A small sample pool may miss a rare stance entirely. Check every possible stance
    // before warming up so a risky matchup uses the literal simulator.
    let mut worst_hit = 0;
    let mut min_safe = f64::INFINITY;
    let mut check_enemy = |enemy: &mi2_data::Enemy| -> Option<()> {
        for stance in enemy
            .stances
            .iter()
            .filter(|stance| stance.weight.is_finite() && stance.weight > 0.0)
            .map(|stance| stance.stance_id.as_str())
            .chain(
                enemy
                    .stances
                    .iter()
                    .all(|stance| !stance.weight.is_finite() || stance.weight <= 0.0)
                    .then(|| {
                        enemy
                            .stances
                            .first()
                            .map_or("MelvorBase:Stab", |stance| stance.stance_id.as_str())
                    }),
            )
        {
            let snap = sample_session.get_or_build_snapshot(
                catalog,
                enemy,
                stance,
                area_id,
                is_dungeon,
                &stationary_cfg,
            );
            let summary = summarize_snapshot(catalog, &snap);
            worst_hit = worst_hit.max(summary.enemy_worst_case_hit);
            min_safe = min_safe.min(summary.auto_eat_safe_max_hit);
        }
        (min_safe > 0.0 && worst_hit as f64 <= min_safe).then_some(())
    };
    if is_dungeon {
        for wave in &catalog.dungeons.get(target_id)?.waves {
            for entry in &wave.enemies {
                check_enemy(catalog.enemies.get(&entry.enemy_id)?)?;
            }
        }
    } else {
        check_enemy(catalog.enemies.get(target_id)?)?;
    }

    // A regenerating enemy and an unlimited-food player may fight forever.
    // Bound only the speculative cache work. A partial fight/clear cannot be
    // replayed as a completed encounter. Fall back to the actual finite trial.
    let max_probe_hours = if is_dungeon { 4.0 } else { 1.0 };
    let budget = (super::sanitize_max_duration_hours(cfg.max_duration_hours).min(max_probe_hours)
        * crate::stats::TICKS_PER_SECOND
        * 3600.)
        .round() as u64;
    let complete = |sample: &EncounterSample| {
        sample.survived
            && sample.enemy_attacks_performed == 0
            && sample.total_damage_taken_by_player == 0
            && if is_dungeon {
                sample.dungeon_clears > 0
            } else {
                sample.kills > 0
            }
    };

    let initial_mask = sample_session.mask.clone();
    if is_dungeon {
        let dungeon = catalog.dungeons.get(target_id)?;
        let mut samples = Vec::with_capacity(sample_count);
        for _ in 0..sample_count {
            let (sample, s) = run_dungeon_clear(
                catalog,
                &mut sample_session,
                dungeon,
                &stationary_cfg,
                Some(budget),
                None,
                &mut rng,
            );
            let hp = sample_session.auto_eat.current_hp;
            if !complete(&sample)
                || sample.starting_hp != Some(hp)
                || !sample_session.player_effects.player.is_empty()
                || sample_session.mask != initial_mask
                || stationary_hp.is_some_and(|previous| previous != hp)
            {
                return None;
            }
            stationary_hp = Some(hp);
            if s.is_some() {
                last_snap = s;
            }
            samples.push(sample);
        }
        let mut entry = MicroBracketEntry::from_samples(samples, last_snap, worst_hit, min_safe);
        entry.stationary_hp = stationary_hp;
        entry.qty_gate_thresholds = filter_entry_qty_gates(qty_gates, &entry);
        Some(entry)
    } else {
        let enemy = catalog.enemies.get(target_id)?;
        let mut samples = Vec::with_capacity(sample_count);
        for _ in 0..sample_count {
            let (sample, s) = run_enemy_encounter(
                catalog,
                &mut sample_session,
                enemy,
                area_id,
                false,
                true,
                &stationary_cfg,
                Some(budget),
                &mut rng,
            );
            let hp = sample_session.auto_eat.current_hp;
            if !complete(&sample)
                || sample.starting_hp != Some(hp)
                || !sample_session.player_effects.player.is_empty()
                || sample_session.mask != initial_mask
                || stationary_hp.is_some_and(|previous| previous != hp)
            {
                return None;
            }
            stationary_hp = Some(hp);
            last_snap = Some(s);
            samples.push(sample);
        }
        let mut entry = MicroBracketEntry::from_samples(samples, last_snap, worst_hit, min_safe);
        entry.stationary_hp = stationary_hp;
        entry.qty_gate_thresholds = filter_entry_qty_gates(qty_gates, &entry);
        Some(entry)
    }
}

fn collect_qty_gate_thresholds(catalog: &GameCatalog) -> FxHashMap<String, Vec<u64>> {
    use mi2_data::requirements::RequirementKind;

    let mut map: FxHashMap<String, Vec<u64>> = FxHashMap::default();
    catalog.visit_requirements(|group| {
        for req in group {
            match &req.kind {
                RequirementKind::EquipmentItemEquipped { item_id, quantity }
                | RequirementKind::ToolbeltItemEquipped {
                    item_id, quantity, ..
                } if *quantity > 1 => {
                    map.entry(item_id.clone())
                        .or_default()
                        .push(u64::from(*quantity));
                }
                _ => {}
            }
        }
    });
    for thresholds in map.values_mut() {
        thresholds.sort_unstable();
        thresholds.dedup();
    }
    map
}

fn filter_entry_qty_gates(
    all: &FxHashMap<String, Vec<u64>>,
    entry: &MicroBracketEntry,
) -> Vec<(String, Vec<u64>)> {
    if all.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for (id, qty) in &entry.max_items_consumed {
        if *qty > 0
            && let Some(ts) = all.get(id)
        {
            out.push((id.clone(), ts.clone()));
        }
    }
    for (id, &qty) in &entry.max_consumables_consumed {
        if qty > 0
            && !out.iter().any(|(existing, _)| existing == id)
            && let Some(ts) = all.get(id)
        {
            out.push((id.clone(), ts.clone()));
        }
    }
    out
}

// ==================== Deterministic FNV-1a Hashing for Keys ====================

struct FnvHasher(u64);

impl FnvHasher {
    fn new() -> Self {
        Self(0xCBF2_9CE4_8422_2325)
    }
}

impl Hasher for FnvHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 ^= u64::from(b);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01B3);
        }
    }
}

/// Catalog-independent key for inspecting the base combat inputs. Shared cache
/// lookups also include equipment-dependent unlocks from the simulation catalog.
pub fn build_bracket_key(
    profile: &PlayerProfile,
    base_loadout: &SkillLoadout,
    mask: &ActiveConsumableMask,
    target_id: &str,
    area_id: Option<&str>,
    is_dungeon: bool,
    cfg: &CombatSimConfig,
) -> MicroBracketKey {
    let env_hash = hash_env(profile, cfg, None);
    build_bracket_key_with_hashes(
        profile,
        hash_effective_loadout(base_loadout, mask),
        target_id,
        area_id,
        is_dungeon,
        cfg,
        env_hash,
    )
}

fn build_bracket_key_with_hashes(
    profile: &PlayerProfile,
    loadout_hash: u64,
    target_id: &str,
    area_id: Option<&str>,
    is_dungeon: bool,
    cfg: &CombatSimConfig,
    env_hash: u64,
) -> MicroBracketKey {
    let eff_slayer = cfg.fighting_slayer_task;
    let eff_master = eff_slayer.then(|| cfg.slayer_master_id.clone()).flatten();
    MicroBracketKey {
        target_id: target_id.to_string(),
        area_id: area_id.map(String::from),
        is_dungeon,
        fighting_slayer_task: eff_slayer,
        slayer_master_id: eff_master,
        loadout_hash,
        level_bracket: CombatLevelBracket::from_profile(profile),
        env_hash,
    }
}

fn hash_skill_loadout_fields(loadout: &SkillLoadout, h: &mut FnvHasher) {
    loadout.equipment.len().hash(h);
    for (k, v) in &loadout.equipment {
        k.hash(h);
        v.hash(h);
    }
    0xFFu8.hash(h);
    loadout.toolbelt.len().hash(h);
    for (k, v) in &loadout.toolbelt {
        k.hash(h);
        v.hash(h);
    }
    0xFEu8.hash(h);
    if let Some(f) = &loadout.food {
        1u8.hash(h);
        f.item_id.hash(h);
        f.enabled.hash(h);
        (f.quantity_override == Some(0)).hash(h);
    } else {
        0u8.hash(h);
    }
    if let Some(p) = &loadout.potion {
        1u8.hash(h);
        p.item_id.hash(h);
        p.enabled.hash(h);
        (p.quantity_override == Some(0)).hash(h);
    } else {
        0u8.hash(h);
    }
    if let Some(a) = &loadout.ammo {
        1u8.hash(h);
        a.item_id.hash(h);
        a.enabled.hash(h);
        (a.quantity_override == Some(0)).hash(h);
    } else {
        0u8.hash(h);
    }
    0xFDu8.hash(h);
    loadout.extra_consumables.len().hash(h);
    for (slot_id, c) in &loadout.extra_consumables {
        slot_id.hash(h);
        c.item_id.hash(h);
        c.enabled.hash(h);
        (c.quantity_override == Some(0)).hash(h);
    }
    loadout.attack_stance.hash(h);
    loadout.magic_spell.hash(h);
    loadout.magic_imbuement.hash(h);
    0xFCu8.hash(h);
    loadout.prayers.len().hash(h);
    for (k, v) in &loadout.prayers {
        k.hash(h);
        v.hash(h);
    }
}

fn hash_effective_loadout(base: &SkillLoadout, mask: &ActiveConsumableMask) -> u64 {
    let loadout = mask.effective_loadout(base);
    let mut h = FnvHasher::new();
    hash_skill_loadout_fields(&loadout, &mut h);
    mask.hash(&mut h);
    h.finish()
}

#[inline]
fn mix64(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// Zero-allocation, order-independent commutative hash of any unordered entry iterator.
#[inline]
fn hash_unordered<I, F>(iter: I, mut hash_item: F, h: &mut FnvHasher)
where
    I: IntoIterator,
    F: FnMut(I::Item, &mut FnvHasher),
{
    let mut count = 0usize;
    let mut sum = 0u64;
    let mut xor = 0u64;
    for item in iter {
        let mut eh = FnvHasher::new();
        hash_item(item, &mut eh);
        let v = eh.finish();
        sum = sum.wrapping_add(mix64(v));
        xor ^= mix64(v.rotate_left(17));
        count += 1;
    }
    count.hash(h);
    sum.hash(h);
    xor.hash(h);
}

#[inline]
fn hash_f64_bits(v: f64, h: &mut FnvHasher) {
    let bits = if v.is_nan() {
        f64::NAN.to_bits()
    } else if v == 0.0 {
        0u64
    } else {
        v.to_bits()
    };
    bits.hash(h);
}

fn hash_f64_map(map: &HashMap<String, f64>, h: &mut FnvHasher) {
    hash_unordered(
        map.iter(),
        |(k, &v), eh| {
            k.hash(eh);
            hash_f64_bits(v, eh);
        },
        h,
    );
}

fn hash_nested_f64_map(map: &HashMap<String, HashMap<String, f64>>, h: &mut FnvHasher) {
    hash_unordered(
        map.iter(),
        |(k, inner), eh| {
            k.hash(eh);
            hash_f64_map(inner, eh);
        },
        h,
    );
}

/// The bracket key also seeds its 64 samples. Changes to a counter that
/// cannot affect this encounter must not reroll those samples on reimport.
/// Match the inventory-independent statistic projection used by rankings.
fn hash_gate_statistics(
    map: &HashMap<String, HashMap<String, f64>>,
    inputs: Option<&mi2_data::statistic_inputs::StatisticInputs>,
    h: &mut FnvHasher,
) {
    let Some(inputs) = inputs else {
        return hash_nested_f64_map(map, h);
    };
    hash_unordered(
        map.iter().filter_map(|(id, by_target)| {
            let targets = inputs.gates.get(id)?;
            let mut matches = targets
                .iter()
                .filter_map(|key| by_target.get(key).map(|v| (key, v)))
                .peekable();
            matches.peek()?;
            Some((id, matches))
        }),
        |(id, vals), eh| {
            id.hash(eh);
            hash_unordered(
                vals,
                |(key, &v), sh| {
                    key.hash(sh);
                    hash_f64_bits(v, sh);
                },
                eh,
            );
        },
        h,
    );
}

fn hash_cfg_env(cfg: &CombatSimConfig) -> u64 {
    let mut h = FnvHasher::new();
    cfg.ignore_unlock_requirements.hash(&mut h);
    cfg.max_duration_hours.to_bits().hash(&mut h);
    match &cfg.time_weather {
        None => 0u8.hash(&mut h),
        Some(TimeWeatherConfig::AverageFullCycle) => 1u8.hash(&mut h),
        Some(TimeWeatherConfig::Pinned {
            day_segment,
            weather_type,
        }) => {
            2u8.hash(&mut h);
            day_segment.hash(&mut h);
            weather_type.hash(&mut h);
        }
    }
    h.finish()
}

// Evaluated unconditionally in `stats.rs` even when `cfg.ignore_unlock_requirements == true`.
fn hash_unconditional_equipment_unlocks(
    catalog: &GameCatalog,
    profile: &PlayerProfile,
    h: &mut FnvHasher,
) {
    use mi2_data::requirements::{Requirement, RequirementKind, requirements_met};

    let mut hash_group = |group: &[Requirement]| {
        if group.iter().any(|req| {
            matches!(
                req.kind,
                RequirementKind::EquipmentItemEquipped { .. }
                    | RequirementKind::ToolbeltItemEquipped { .. }
                    | RequirementKind::CharacterUsingCombatStyle { .. }
            )
        }) {
            requirements_met(group, profile, catalog).hash(h);
        }
    };
    for bonus in catalog.mastery_guild_bonuses.values() {
        hash_group(&bonus.requirements);
    }
    for dist in catalog.thieving_distractions.values() {
        hash_group(&dist.requirements);
    }
    for heist in catalog.thieving_heist_bonuses.values() {
        hash_group(&heist.requirements);
    }
}

// Fight snapshots evaluate these gates against the profile, which may differ
// from the requested kit. Include fallback spells too. Only resolve groups
// that read equipment, once per session environment, so unrelated tool swaps
// and stock changes on the same side of a threshold keep the same samples.
fn hash_equipment_unlocks(catalog: &GameCatalog, profile: &PlayerProfile, h: &mut FnvHasher) {
    use mi2_data::requirements::{Requirement, RequirementKind, requirements_met};

    let mut hash_group = |group: &[Requirement]| {
        if group.iter().any(|req| {
            matches!(
                req.kind,
                RequirementKind::EquipmentItemEquipped { .. }
                    | RequirementKind::ToolbeltItemEquipped { .. }
                    | RequirementKind::CharacterUsingCombatStyle { .. }
            )
        }) {
            requirements_met(group, profile, catalog).hash(h);
        }
    };
    for spell in catalog.magic_spells.values() {
        let reqs = catalog.effective_magic_spell_requirements(spell);
        hash_group(&reqs);
    }
    for imb in catalog.imbuements.values() {
        hash_group(&imb.unlock_requirements);
    }
    for slot in catalog.equipment_slots.values() {
        hash_group(&slot.unlock_requirements);
    }
    for slot in catalog.toolbelt_slots.values() {
        hash_group(&slot.unlock_requirements);
    }
    for slot in catalog.prayer_slots.values() {
        hash_group(&slot.unlock_requirements);
    }
    for prayer in catalog.prayers.values() {
        hash_group(&prayer.unlock_requirements);
    }
    for tech in catalog.agility_techniques.values() {
        hash_group(&tech.unlock_requirements);
    }
    for item in catalog.items.values() {
        if let Some(eq) = &item.capabilities.equipment {
            hash_group(&eq.requirements);
        }
        if let Some(tb) = &item.capabilities.toolbelt {
            hash_group(&tb.requirements);
        }
    }
}

fn hash_env(profile: &PlayerProfile, cfg: &CombatSimConfig, catalog: Option<&GameCatalog>) -> u64 {
    let mut h = FnvHasher::new();
    if let Some(hp) = profile.current_hp {
        1u8.hash(&mut h);
        hash_f64_bits(hp, &mut h);
    } else {
        0u8.hash(&mut h);
    }
    profile.is_demo.hash(&mut h);
    cfg.ignore_unlock_requirements.hash(&mut h);
    cfg.max_duration_hours.to_bits().hash(&mut h);

    if let Some(catalog) = catalog {
        hash_unconditional_equipment_unlocks(catalog, profile, &mut h);
        if !cfg.ignore_unlock_requirements {
            hash_equipment_unlocks(catalog, profile, &mut h);
        }
    }

    // Hash ALL skill levels (non-combat levels can unlock equipment/prayers/toolbelt/conditions!)
    hash_unordered(
        profile.skills.iter(),
        |(sid, prog), eh| {
            sid.hash(eh);
            prog.level.hash(eh);
        },
        &mut h,
    );

    // Zero-allocation order-independent hashing for HashMap fields on PlayerProfile
    hash_unordered(
        profile.shop_purchases.iter(),
        |(k, v), eh| {
            k.hash(eh);
            v.hash(eh);
        },
        &mut h,
    );
    profile.completed_quests.len().hash(&mut h);
    for q in &profile.completed_quests {
        q.hash(&mut h);
    }
    hash_unordered(
        profile.active_quest_steps.iter(),
        |(k, v), eh| {
            k.hash(eh);
            v.hash(eh);
        },
        &mut h,
    );
    hash_unordered(
        profile.active_quest_step_progress.iter(),
        |(qid, prog), eh| {
            qid.hash(eh);
            prog.step.hash(eh);
            prog.tasks.len().hash(eh);
            for (idx, t) in &prog.tasks {
                idx.hash(eh);
                t.task_index.hash(eh);
                t.task_id.hash(eh);
                t.is_active.hash(eh);
                t.is_complete.hash(eh);
                t.goals.len().hash(eh);
                for (gid, g) in &t.goals {
                    gid.hash(eh);
                    g.is_complete.hash(eh);
                    g.is_active.hash(eh);
                    hash_f64_bits(g.progress, eh);
                }
            }
        },
        &mut h,
    );
    profile.owned_pets.len().hash(&mut h);
    for p in &profile.owned_pets {
        p.hash(&mut h);
    }
    profile.mastery_guild_bonuses.len().hash(&mut h);
    for b in &profile.mastery_guild_bonuses {
        b.hash(&mut h);
    }
    hash_unordered(
        profile.mastery_guild_ranks.iter(),
        |(sk, ranks), eh| {
            sk.hash(eh);
            ranks.len().hash(eh);
            for r in ranks {
                r.hash(eh);
            }
        },
        &mut h,
    );
    hash_unordered(
        profile.astrology_constellations.iter(),
        |(cid, st), eh| {
            cid.hash(eh);
            st.unlocked_minor_nodes.len().hash(eh);
            for mn in &st.unlocked_minor_nodes {
                mn.hash(eh);
            }
            st.unlocked_major_nodes.len().hash(eh);
            for mj in &st.unlocked_major_nodes {
                mj.hash(eh);
            }
        },
        &mut h,
    );

    // Active Astrology & Rare bonus events on profile
    if let Some(ev) = &profile.active_astrology_bonus_event {
        1u8.hash(&mut h);
        ev.event_id.hash(&mut h);
        ev.is_activated.hash(&mut h);
        (ev.charges_left > 0).hash(&mut h);
    } else {
        0u8.hash(&mut h);
    }
    profile.rare_bonus_timer_ticks.hash(&mut h);
    profile.active_rare_bonus_events.len().hash(&mut h);
    for (sk, ev) in &profile.active_rare_bonus_events {
        sk.hash(&mut h);
        ev.event_id.hash(&mut h);
        ev.is_activated.hash(&mut h);
        (ev.charges_left > 0).hash(&mut h);
    }

    // Agility, Thieving, Hunting, Discovered items, Ranching enclosures, and ALL statistic maps
    hash_unordered(
        profile.agility_techniques.iter(),
        |(tid, tech), eh| {
            tid.hash(eh);
            tech.level.hash(eh);
        },
        &mut h,
    );
    profile.agility_shortcuts.len().hash(&mut h);
    for s in &profile.agility_shortcuts {
        s.hash(&mut h);
    }
    profile.thieving_distractions.len().hash(&mut h);
    for d in &profile.thieving_distractions {
        d.hash(&mut h);
    }
    profile.thieving_heist_bonuses.len().hash(&mut h);
    for hb in &profile.thieving_heist_bonuses {
        hb.hash(&mut h);
    }
    hash_unordered(
        profile.unlocked_ranching_enclosures.iter(),
        |(land, enc), eh| {
            land.hash(eh);
            enc.hash(eh);
        },
        &mut h,
    );
    profile.discovered_items.len().hash(&mut h);
    for item_id in &profile.discovered_items {
        item_id.hash(&mut h);
    }
    hash_unordered(
        profile.hunting_journal.iter(),
        |(aid, entry), eh| {
            aid.hash(eh);
            entry.discovered.hash(eh);
            entry.journal_level.hash(eh);
        },
        &mut h,
    );
    profile.hunting_unique_rare_species_found.hash(&mut h);
    profile.hunting_unique_collectables_found.hash(&mut h);

    let inputs = catalog.and_then(|c| {
        if c.unmodeled_schema_warnings.is_empty()
            && profile.schema_version == mi2_data::profile::PROFILE_SCHEMA_VERSION
        {
            c.acquisition_index.statistic_inputs.as_ref()
        } else {
            None
        }
    });
    hash_gate_statistics(&profile.item_statistics, inputs, &mut h);
    hash_gate_statistics(&profile.enemy_statistics, inputs, &mut h);
    hash_gate_statistics(&profile.dungeon_statistics, inputs, &mut h);
    hash_gate_statistics(&profile.slayer_master_statistics, inputs, &mut h);
    hash_gate_statistics(&profile.agility_course_statistics, inputs, &mut h);
    hash_gate_statistics(&profile.astrology_event_statistics, inputs, &mut h);
    hash_gate_statistics(&profile.hunting_animal_statistics, inputs, &mut h);
    hash_nested_f64_map(&profile.hunting_species_statistics, &mut h);
    hash_gate_statistics(&profile.farming_recipe_statistics, inputs, &mut h);
    hash_gate_statistics(&profile.currency_statistics, inputs, &mut h);
    hash_gate_statistics(&profile.ranching_animal_statistics, inputs, &mut h);
    hash_unordered(
        profile.simple_statistics.iter().filter(|(id, _)| {
            !inputs.is_some_and(|i| i.unreferenced_activity_timers.contains(*id))
        }),
        |(id, &v), eh| {
            id.hash(eh);
            hash_f64_bits(v, eh);
        },
        &mut h,
    );

    // Farming global buffs (plots, assignments, bonus timers, compost, auto_water, is_watered, is_growing, Farming skill loadout)
    profile.farming.displace_global_buffs.hash(&mut h);
    profile.farming.default_compost_item.hash(&mut h);
    profile.farming.default_water_plots.hash(&mut h);
    profile.farming.bonus_ticks_left.len().hash(&mut h);
    for (pid, ticks) in &profile.farming.bonus_ticks_left {
        pid.hash(&mut h);
        ticks.hash(&mut h);
    }
    profile.farming.unlocked_plots.len().hash(&mut h);
    for pid in &profile.farming.unlocked_plots {
        pid.hash(&mut h);
    }
    profile.unlocked_farming_plots.len().hash(&mut h);
    for pid in &profile.unlocked_farming_plots {
        pid.hash(&mut h);
    }
    profile.farming.plot_assignments.len().hash(&mut h);
    for (pid, a) in &profile.farming.plot_assignments {
        pid.hash(&mut h);
        a.recipe_id.hash(&mut h);
        a.is_growing.hash(&mut h);
        a.is_watered.hash(&mut h);
        a.providing_bonuses.hash(&mut h);
        a.compost_item_id.hash(&mut h);
        a.auto_water.hash(&mut h);
    }
    if let Some(farm_loadout) = profile.skill_loadouts.get("MelvorBase:Farming") {
        1u8.hash(&mut h);
        hash_skill_loadout_fields(farm_loadout, &mut h);
        let is_farming_consumable_active = |c: &ConsumableSlotConfig| -> bool {
            if !c.enabled || c.quantity_override == Some(0) {
                return false;
            }
            if c.depletion_mode == DepletionMode::Deplete {
                let stock = c
                    .quantity_override
                    .unwrap_or_else(|| profile.owned_pool.consumable_quantity(&c.item_id));
                stock > 0
            } else {
                true
            }
        };
        if let Some(food) = &farm_loadout.food {
            is_farming_consumable_active(food).hash(&mut h);
        }
        if let Some(pot) = &farm_loadout.potion {
            is_farming_consumable_active(pot).hash(&mut h);
        }
        if let Some(ammo) = &farm_loadout.ammo {
            is_farming_consumable_active(ammo).hash(&mut h);
        }
        for (slot_id, extra) in &farm_loadout.extra_consumables {
            slot_id.hash(&mut h);
            is_farming_consumable_active(extra).hash(&mut h);
        }
    } else {
        0u8.hash(&mut h);
        // Hash legacy flat `equipped_toolbelt_items` only when non-empty and active so adding
        // an unrelated skill's toolbelt does not churn bracket keys when legacy toolbelt is empty.
        let legacy_toolbelt_active =
            !profile.has_any_skill_toolbelts() && !profile.equipped_toolbelt_items.is_empty();
        legacy_toolbelt_active.hash(&mut h);
        if legacy_toolbelt_active {
            hash_unordered(
                profile.equipped_toolbelt_items.iter(),
                |(k, v), eh| {
                    k.hash(eh);
                    v.hash(eh);
                },
                &mut h,
            );
        }
    }

    // Ranching global buffs (unlocked lands, enclosures, upgrades, animals)
    profile.ranching.displace_global_buffs.hash(&mut h);
    profile.ranching.unlocked_lands.len().hash(&mut h);
    for lid in &profile.ranching.unlocked_lands {
        lid.hash(&mut h);
    }
    profile.unlocked_ranching_lands.len().hash(&mut h);
    for lid in &profile.unlocked_ranching_lands {
        lid.hash(&mut h);
    }
    profile.ranching.enclosures.len().hash(&mut h);
    for (lid, enc) in &profile.ranching.enclosures {
        lid.hash(&mut h);
        enc.enclosure_id.hash(&mut h);
        enc.active_upgrades.len().hash(&mut h);
        for upg in &enc.active_upgrades {
            upg.hash(&mut h);
        }
        enc.animals.len().hash(&mut h);
        for slot in &enc.animals {
            slot.animal_id.hash(&mut h);
            slot.variant_id.hash(&mut h);
            slot.count.hash(&mut h);
        }
    }

    let tw = cfg.time_weather.as_ref().unwrap_or(&profile.time_weather);
    match tw {
        TimeWeatherConfig::AverageFullCycle => 0u8.hash(&mut h),
        TimeWeatherConfig::Pinned {
            day_segment,
            weather_type,
        } => {
            1u8.hash(&mut h);
            day_segment.hash(&mut h);
            weather_type.hash(&mut h);
        }
    }
    h.finish()
}

fn key_seed(key: &MicroBracketKey) -> u64 {
    let mut h = FnvHasher::new();
    key.hash(&mut h);
    h.finish() ^ 0x517C_C1B7_2722_0A95
}

#[cfg(test)]
mod tests {
    use super::*;
    use mi2_data::profile::{
        ActiveAstrologyBonusEvent, ActiveRareBonusEvent, AgilityTechniqueProgress,
        AstrologyConstellationState, FarmingPlotAssignment, HuntingAnimalProgress,
        RanchingAnimalSlot, RanchingEnclosureAssignment,
    };
    use mi2_data::{
        CombatArea, CombatStatsBlock, CurrencyQty, DropPool, Enemy, EquipmentCapability,
        FoodCapability, Item, ItemCapabilities, ToolbeltCapability,
    };
    use serde_json::json;

    #[test]
    fn hash_env_changes_for_every_profile_and_config_field() {
        let base_profile = PlayerProfile::default();
        let base_loadout = SkillLoadout::default();
        let base_cfg = CombatSimConfig::default();
        let base_mask = ActiveConsumableMask::initial(
            &GameCatalog::default(),
            &base_profile,
            &base_loadout,
            &base_cfg,
        );
        let base_key = build_bracket_key(
            &base_profile,
            &base_loadout,
            &base_mask,
            "e",
            Some("a"),
            false,
            &base_cfg,
        );
        let base_hash = base_key.env_hash;

        type Case = (
            &'static str,
            Box<dyn Fn(&mut PlayerProfile, &mut CombatSimConfig)>,
        );
        let cases: Vec<Case> = vec![
            (
                "skills",
                Box::new(|p, _| p.set_skill_level("MelvorBase:Woodcutting", 50)),
            ),
            (
                "shop_purchases",
                Box::new(|p, _| p.set_shop_purchase("shop:a", 1)),
            ),
            (
                "completed_quests",
                Box::new(|p, _| p.complete_quest("quest:a")),
            ),
            (
                "active_quest_steps",
                Box::new(|p, _| {
                    p.active_quest_steps.insert("quest:b".into(), 2);
                }),
            ),
            (
                "active_quest_step_progress",
                Box::new(|p, _| {
                    p.active_quest_step_progress.insert(
                        "quest:b".into(),
                        mi2_data::profile::ActiveQuestStepProgress {
                            step: 2,
                            tasks: BTreeMap::from([(
                                0,
                                mi2_data::profile::QuestTaskProgress {
                                    task_index: 0,
                                    task_id: Some("t0".into()),
                                    is_active: true,
                                    is_complete: false,
                                    goals: BTreeMap::from([(
                                        "g0".into(),
                                        mi2_data::profile::QuestGoalProgress {
                                            progress: 1.5,
                                            is_complete: false,
                                            is_active: true,
                                        },
                                    )]),
                                },
                            )]),
                        },
                    );
                }),
            ),
            (
                "owned_pets",
                Box::new(|p, _| {
                    p.owned_pets.insert("pet:a".into());
                }),
            ),
            (
                "mastery_guild_bonuses",
                Box::new(|p, _| {
                    p.mastery_guild_bonuses.insert("bonus:a".into());
                }),
            ),
            (
                "mastery_guild_ranks",
                Box::new(|p, _| {
                    p.unlock_mastery_guild_rank("MelvorBase:Attack", "rank:1");
                }),
            ),
            (
                "astrology_minor_node",
                Box::new(|p, _| {
                    let mut st = AstrologyConstellationState {
                        knowledge: 0.0,
                        unlocked_minor_nodes: Default::default(),
                        unlocked_major_nodes: Default::default(),
                    };
                    st.unlocked_minor_nodes.insert("minor:1".into());
                    p.astrology_constellations.insert("const:1".into(), st);
                }),
            ),
            (
                "astrology_major_node",
                Box::new(|p, _| {
                    let mut st = AstrologyConstellationState {
                        knowledge: 0.0,
                        unlocked_minor_nodes: Default::default(),
                        unlocked_major_nodes: Default::default(),
                    };
                    st.unlocked_major_nodes.insert("major:1".into());
                    p.astrology_constellations.insert("const:1".into(), st);
                }),
            ),
            (
                "active_astrology_bonus_event",
                Box::new(|p, _| {
                    p.active_astrology_bonus_event = Some(ActiveAstrologyBonusEvent {
                        event_id: "astro:ev".into(),
                        charges_left: 10,
                        is_activated: true,
                    });
                }),
            ),
            (
                "active_rare_bonus_events",
                Box::new(|p, _| {
                    p.active_rare_bonus_events.insert(
                        "MelvorBase:Combat".into(),
                        ActiveRareBonusEvent {
                            event_id: "rare:ev".into(),
                            charges_left: 5,
                            is_activated: true,
                        },
                    );
                }),
            ),
            (
                "agility_techniques",
                Box::new(|p, _| {
                    p.agility_techniques.insert(
                        "tech:1".into(),
                        AgilityTechniqueProgress { level: 5, xp: 10.0 },
                    );
                }),
            ),
            (
                "agility_shortcuts",
                Box::new(|p, _| {
                    p.agility_shortcuts.insert("short:1".into());
                }),
            ),
            (
                "thieving_distractions",
                Box::new(|p, _| {
                    p.thieving_distractions.insert("dist:1".into());
                }),
            ),
            (
                "thieving_heist_bonuses",
                Box::new(|p, _| {
                    p.thieving_heist_bonuses.insert("hb:1".into());
                }),
            ),
            (
                "unlocked_ranching_enclosures",
                Box::new(|p, _| {
                    p.unlocked_ranching_enclosures
                        .insert("land:1".into(), "enc:1".into());
                }),
            ),
            (
                "discovered_items",
                Box::new(|p, _| {
                    p.discovered_items.insert("item:1".into());
                }),
            ),
            (
                "hunting_journal",
                Box::new(|p, _| {
                    p.hunting_journal.insert(
                        "animal:1".into(),
                        HuntingAnimalProgress {
                            discovered: true,
                            journal_level: 3,
                            journal_xp: 50.0,
                        },
                    );
                }),
            ),
            (
                "hunting_unique_rare_species_found",
                Box::new(|p, _| p.hunting_unique_rare_species_found = 2),
            ),
            (
                "hunting_unique_collectables_found",
                Box::new(|p, _| p.hunting_unique_collectables_found = 3),
            ),
            (
                "hunting_species_statistics",
                Box::new(|p, _| {
                    p.hunting_species_statistics
                        .entry("stat:s".into())
                        .or_default()
                        .insert("species:1".into(), 1.0);
                }),
            ),
            (
                "item_statistics",
                Box::new(|p, _| p.set_item_statistic("stat:i", "item:1", 4.0)),
            ),
            (
                "simple_statistics",
                Box::new(|p, _| {
                    p.simple_statistics.insert("stat:simple".into(), 2.0);
                }),
            ),
            (
                "farming_displace",
                Box::new(|p, _| p.farming.displace_global_buffs = true),
            ),
            (
                "farming_plot_assignment",
                Box::new(|p, _| {
                    p.farming.plot_assignments.insert(
                        "plot:1".into(),
                        FarmingPlotAssignment {
                            recipe_id: Some("crop:1".into()),
                            ..FarmingPlotAssignment::default()
                        },
                    );
                }),
            ),
            (
                "farming_loadout",
                Box::new(|p, _| {
                    let mut lo = SkillLoadout::default();
                    lo.equipment
                        .insert("MelvorBase:Ring".into(), "ring:f".into());
                    p.skill_loadouts.insert("MelvorBase:Farming".into(), lo);
                }),
            ),
            (
                "ranching_displace",
                Box::new(|p, _| p.ranching.displace_global_buffs = true),
            ),
            (
                "ranching_unlocked_lands",
                Box::new(|p, _| {
                    p.ranching.unlocked_lands.insert("land:1".into());
                }),
            ),
            (
                "ranching_unlocked_lands_mirror",
                Box::new(|p, _| {
                    p.unlocked_ranching_lands.insert("land:2".into());
                }),
            ),
            (
                "ranching_enclosure_animals",
                Box::new(|p, _| {
                    p.ranching.enclosures.insert(
                        "land:1".into(),
                        RanchingEnclosureAssignment {
                            enclosure_id: "enc:1".into(),
                            active_upgrades: ["upg:1".into()].into_iter().collect(),
                            animals: vec![RanchingAnimalSlot {
                                animal_id: "pig".into(),
                                variant_id: Some("baby".into()),
                                count: 2,
                            }],
                            auto_buy_animals: Default::default(),
                        },
                    );
                }),
            ),
            (
                "time_weather_pinned",
                Box::new(|_, c| {
                    c.time_weather = Some(TimeWeatherConfig::Pinned {
                        day_segment: Some("Day".into()),
                        weather_type: Some("Rain".into()),
                    });
                }),
            ),
        ];

        for (label, mutate) in cases {
            let mut p = base_profile.clone();
            let mut c = base_cfg.clone();
            mutate(&mut p, &mut c);
            let k = build_bracket_key(&p, &base_loadout, &base_mask, "e", Some("a"), false, &c);
            assert_ne!(
                k.env_hash, base_hash,
                "env_hash unchanged for field {label}"
            );
        }
    }

    #[test]
    fn cache_bootstrap_guards_and_apply_debit_all_finite_consumables() {
        let mut catalog = GameCatalog::default();
        let make_item = |id: &str, caps: ItemCapabilities| Item {
            id: id.into(),
            display_name: id.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: caps,
            bank_tags: vec![],
            ignore_completion: false,
        };
        let trigger = mi2_data::TypedData {
            kind: "MelvorBase:AttackPerformed".into(),
            data: json!({}),
        };
        catalog.items.insert(
            "food:1".into(),
            make_item(
                "food:1",
                ItemCapabilities {
                    food: Some(FoodCapability {
                        base_healing: 50,
                        bonuses: None,
                        bonuses_component: None,
                    }),
                    ..Default::default()
                },
            ),
        );
        catalog.items.insert(
            "eq:charge".into(),
            make_item(
                "eq:charge",
                ItemCapabilities {
                    equipment: Some(EquipmentCapability {
                        equipment_type: "MelvorBase:Ring".into(),
                        occupies_slots: vec![],
                        requirements: vec![],
                        stats: CombatStatsBlock::default(),
                        bonuses: None,
                        can_equip_quantity: true,
                        attacks: vec![],
                        ammo_type: None,
                        consumes_on: vec![trigger.clone()],
                    }),
                    ..Default::default()
                },
            ),
        );
        catalog.items.insert(
            "tb:charge".into(),
            make_item(
                "tb:charge",
                ItemCapabilities {
                    toolbelt: Some(ToolbeltCapability {
                        fits_in_slot: "MelvorBase:Lantern".into(),
                        requirements: vec![],
                        bonuses: None,
                        can_equip_quantity: true,
                        consumes_on: vec![trigger],
                    }),
                    ..Default::default()
                },
            ),
        );
        let mut e_levels = BTreeMap::new();
        e_levels.insert("MelvorBase:Hitpoints".into(), 1u32);
        let mut e_stats = CombatStatsBlock::default();
        e_stats
            .stats
            .insert("MelvorBase:AttackInterval".into(), 60_000.0);
        catalog.enemies.insert(
            "enemy:1".into(),
            Enemy {
                id: "enemy:1".into(),
                display_name: "Dummy".into(),
                icon: String::new(),
                levels: e_levels,
                stats: e_stats,
                damage_type: None,
                element: None,
                stances: vec![],
                drops: DropPool::default(),
                attacks: vec![],
                passives: vec![],
                requirements: vec![],
                display_requirements: vec![],
                ignore_completion: false,
            },
        );
        catalog.combat_areas.insert(
            "area:1".into(),
            CombatArea {
                id: "area:1".into(),
                display_name: "Area".into(),
                icon: String::new(),
                category: String::new(),
                difficulty: None,
                darkness: 0,
                enemies: vec!["enemy:1".into()],
                passives: vec![],
                effect: None,
                rewards: None,
                unlock_requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.dungeons.insert(
            "dung:1".into(),
            mi2_data::Dungeon {
                id: "dung:1".into(),
                display_name: "Dung".into(),
                icon: String::new(),
                category: String::new(),
                difficulty: None,
                darkness: 0,
                waves: vec![mi2_data::DungeonWave {
                    enemies: vec![mi2_data::DungeonWaveEnemy {
                        enemy_id: "enemy:1".into(),
                        weight: 1.0,
                    }],
                    count: 1,
                }],
                rewards: DropPool::default(),
                passives: vec![],
                effect: None,
                unlock_requirements: vec![],
                display_requirements: vec![],
            },
        );

        let mut profile = PlayerProfile::default();
        profile.set_skill_level("MelvorBase:Hitpoints", 99);
        profile.set_skill_level("MelvorBase:Attack", 99);
        profile.set_skill_level("MelvorBase:Strength", 99);
        profile.owned_pool.set_bank_quantity("food:1", 100);
        profile.owned_pool.set_bank_quantity("eq:charge", 100);
        profile.owned_pool.set_bank_quantity("tb:charge", 100);
        profile.owned_pool.set_bank_quantity("extra:1", 100);
        profile.owned_pool.set_bank_quantity("rune:1", 100);
        profile
            .owned_pool
            .set_currency("MelvorBase:PrayerPoints", 100);

        let mut loadout = SkillLoadout {
            food: Some(ConsumableSlotConfig::new("food:1", DepletionMode::Deplete)),
            rune_depletion_mode: DepletionMode::Deplete,
            prayer_depletion_mode: DepletionMode::Deplete,
            ..Default::default()
        };
        loadout
            .equipment
            .insert("MelvorBase:Ring".into(), "eq:charge".into());
        loadout
            .toolbelt
            .insert("MelvorBase:Lantern".into(), "tb:charge".into());
        loadout.extra_consumables.insert(
            "slot:extra".into(),
            ConsumableSlotConfig::new("extra:1", DepletionMode::Deplete),
        );

        let cfg = CombatSimConfig::default();
        let cache = MicroBracketCache::with_sample_count(8);
        let mut session = CombatSessionState::new(&catalog, &profile, &loadout, 990, &cfg);
        let e_entry = cache
            .get_or_populate(
                &catalog,
                &mut session,
                "enemy:1",
                Some("area:1"),
                false,
                &cfg,
            )
            .expect("enemy bracket populates");
        let d_entry = cache
            .get_or_populate(&catalog, &mut session, "dung:1", Some("dung:1"), true, &cfg)
            .expect("dungeon bracket populates");
        assert!(!e_entry.samples.is_empty());
        assert!(!d_entry.samples.is_empty());

        // Exercise depletion guard branches and bootstrap application across food, prayer, runes, extras.
        let mut synthetic_sample = EncounterSample {
            survived: true,
            kills: 1,
            elapsed_ticks: 60,
            food_consumed: 3,
            food_required: 3,
            prayer_points_consumed: 2,
            required_prayer_points: 2,
            ..EncounterSample::default()
        };
        synthetic_sample.runes_consumed.insert("rune:1".into(), 2);
        synthetic_sample
            .consumables_consumed
            .insert("extra:1".into(), 4);
        synthetic_sample.record_item_consumed("extra:1", 4);
        let mut synthetic_entry = MicroBracketEntry::from_samples(
            vec![synthetic_sample.clone()],
            e_entry.snapshot.clone(),
            0,
            100.0,
        );
        synthetic_entry.stationary_hp = Some(990.0);

        let mut ok_session = CombatSessionState::new(&catalog, &profile, &loadout, 990, &cfg);
        ok_session.auto_eat.current_hp = 990.0;
        ok_session.hp_initialized = true;
        assert!(can_safely_bootstrap_next(
            &catalog,
            &ok_session,
            &synthetic_entry
        ));

        apply_bootstrapped_sample_to_session(
            &catalog,
            &mut ok_session,
            &synthetic_sample,
            &synthetic_entry,
            &cfg,
        );
        assert_eq!(ok_session.auto_eat.food_remaining, 97);
        assert_eq!(ok_session.prayer_points_remaining, 98);
        assert_eq!(ok_session.stock_of("rune:1"), 98);
        assert_eq!(ok_session.stock_of("extra:1"), 96);

        // The override remains funded for many kills but after one kill the
        // physical stack has just four charges left. Its timing matters if
        // two different rewards compete for the one remaining bank slot.
        let mut crowded = profile.clone();
        crowded.owned_pool.set_bank_quantity("extra:1", 8);
        for slot in 0..94 {
            crowded
                .owned_pool
                .set_bank_quantity(format!("filler:{slot}"), 1);
        }
        let mut overridden = loadout.clone();
        overridden
            .extra_consumables
            .get_mut("slot:extra")
            .unwrap()
            .quantity_override = Some(100);
        let mut paid = CombatSessionState::new(&catalog, &crowded, &overridden, 990, &cfg);
        assert!(can_safely_bootstrap_next(&catalog, &paid, &synthetic_entry));
        apply_bootstrapped_sample_to_session(
            &catalog,
            &mut paid,
            &synthetic_sample,
            &synthetic_entry,
            &cfg,
        );
        assert_eq!(paid.stock_of("extra:1"), 96);
        assert_eq!(paid.bank.free_slots(), 1);
        assert!(!can_safely_bootstrap_next(
            &catalog,
            &paid,
            &synthetic_entry
        ));
        let mut before = paid.bank.clone();
        assert!(before.credit("reward:a", 1));
        assert!(!before.credit("reward:b", 1));
        paid.bank.consume("extra:1", 4);
        assert!(paid.bank.credit("reward:a", 1));
        assert!(paid.bank.credit("reward:b", 1));

        // A reserved stack cannot release a slot, even on the final charge.
        crowded.bank_placeholders.insert("extra:1".into());
        crowded.owned_pool.set_bank_quantity("extra:1", 4);
        let reserved = CombatSessionState::new(&catalog, &crowded, &overridden, 990, &cfg);
        assert!(can_safely_bootstrap_next(
            &catalog,
            &reserved,
            &synthetic_entry
        ));

        // Low extra_consumables stock must reject bootstrap.
        let mut low_extra = profile.clone();
        low_extra.owned_pool.set_bank_quantity("extra:1", 4);
        let low_session = CombatSessionState::new(&catalog, &low_extra, &loadout, 990, &cfg);
        assert!(!can_safely_bootstrap_next(
            &catalog,
            &low_session,
            &synthetic_entry
        ));

        // Low food stock must reject bootstrap.
        let mut low_food = profile.clone();
        low_food.owned_pool.set_bank_quantity("food:1", 2);
        let low_food_session = CombatSessionState::new(&catalog, &low_food, &loadout, 990, &cfg);
        assert!(!can_safely_bootstrap_next(
            &catalog,
            &low_food_session,
            &synthetic_entry
        ));

        // Active rare event must reject bootstrap.
        let mut rare_session = CombatSessionState::new(&catalog, &profile, &loadout, 990, &cfg);
        rare_session.active_rare_bonus_event = Some(ActiveRareBonusEvent {
            event_id: "rare:ev".into(),
            charges_left: 5,
            is_activated: true,
        });
        assert!(!can_safely_bootstrap_next(
            &catalog,
            &rare_session,
            &synthetic_entry
        ));
    }

    #[test]
    fn shard_entries_enforce_fifo_cap_and_remove_empty_buckets() {
        let key_for = |target: &str| MicroBracketKey {
            target_id: target.to_owned(),
            area_id: None,
            is_dungeon: false,
            fighting_slayer_task: false,
            slayer_master_id: None,
            loadout_hash: 1,
            level_bracket: CombatLevelBracket {
                attack: 1,
                strength: 1,
                defence: 1,
                hitpoints: 10,
                ranged: 1,
                magic: 1,
                prayer: 1,
                slayer: 1,
            },
            env_hash: 2,
        };
        let entry = || {
            Some(Arc::new(MicroBracketEntry::from_samples(
                Vec::new(),
                None,
                0,
                0.0,
            )))
        };

        let mut shard = ShardEntries::default();
        shard.insert(10, key_for("e:1"), entry(), 2);
        shard.insert(20, key_for("e:2"), entry(), 2);
        assert_eq!(shard.count_some(), 2);
        assert_eq!(shard.buckets.len(), 2);

        // Inserting the same key again must not evict older distinct entries.
        shard.insert(10, key_for("e:1"), entry(), 2);
        assert_eq!(shard.count_some(), 2);
        assert!(shard.buckets.contains_key(&10));
        assert!(shard.buckets.contains_key(&20));

        // Inserting a third distinct key evicts bucket 10 (oldest) and removes its empty bucket.
        shard.insert(30, key_for("e:3"), entry(), 2);
        assert_eq!(shard.count_some(), 2);
        assert_eq!(shard.fifo.len(), 2);
        assert!(!shard.buckets.contains_key(&10));
        assert!(shard.buckets.contains_key(&20));
        assert!(shard.buckets.contains_key(&30));

        shard.clear();
        assert_eq!(shard.count_some(), 0);
        assert!(shard.buckets.is_empty());
        assert!(shard.fifo.is_empty());

        let bounded = MicroBracketCache::with_capacity(8, 2);
        assert_eq!(bounded.max_entries_per_shard(), 2);
        assert!(bounded.is_empty());
    }

    #[test]
    fn bracket_handle_reuse_invalidation_and_wallet_sync() {
        use crate::combat::{CombatStopCondition, CombatTarget, simulate_combat_trial_with_config};

        let mut catalog = GameCatalog::default();
        let make_item = |id: &str, caps: ItemCapabilities| Item {
            id: id.into(),
            display_name: id.into(),
            display_name_plural: None,
            description: None,
            icon: String::new(),
            sells_for: CurrencyQty {
                currency_id: "MelvorBase:GoldPieces".into(),
                quantity: 1,
            },
            capabilities: caps,
            bank_tags: vec![],
            ignore_completion: false,
        };
        catalog.items.insert(
            "food:1".into(),
            make_item(
                "food:1",
                ItemCapabilities {
                    food: Some(FoodCapability {
                        base_healing: 50,
                        bonuses: None,
                        bonuses_component: None,
                    }),
                    ..Default::default()
                },
            ),
        );
        catalog.items.insert(
            "ring:alt".into(),
            make_item(
                "ring:alt",
                ItemCapabilities {
                    equipment: Some(EquipmentCapability {
                        equipment_type: "MelvorBase:Ring".into(),
                        occupies_slots: vec![],
                        requirements: vec![],
                        stats: CombatStatsBlock::default(),
                        bonuses: None,
                        can_equip_quantity: false,
                        attacks: vec![],
                        ammo_type: None,
                        consumes_on: vec![],
                    }),
                    ..Default::default()
                },
            ),
        );
        catalog.prayer_slots.insert(
            "MelvorBase:CombatSlot1".into(),
            mi2_data::PrayerSlot {
                id: "MelvorBase:CombatSlot1".into(),
                fits_type: "MelvorBase:Combat".into(),
                unlock_requirements: vec![],
            },
        );
        catalog.prayers.insert(
            "prayer:guard".into(),
            mi2_data::Prayer {
                id: "prayer:guard".into(),
                display_name: "Guard".into(),
                icon: String::new(),
                fits_in_slot: "MelvorBase:Combat".into(),
                unlock_requirements: vec![],
                cost: CurrencyQty {
                    currency_id: "MelvorBase:PrayerPoints".into(),
                    quantity: 2,
                },
                bonuses: None,
                consumes_on: Some(mi2_data::TypedData {
                    kind: "MelvorBase:AttackPerformed".into(),
                    data: json!({}),
                }),
            },
        );
        catalog.attack_stances.insert(
            "MelvorBase:Stab".into(),
            mi2_data::AttackStance {
                id: "MelvorBase:Stab".into(),
                display_name: "Stab".into(),
                icon: String::new(),
                combat_style: "MelvorBase:Melee".into(),
                evasion_stat: "MelvorBase:StabDefenceBonus".into(),
                accuracy_stat: "MelvorBase:StabAttackBonus".into(),
                bonuses: None,
                experience_gain: vec![mi2_data::DamageExperienceGain {
                    skill_id: "MelvorBase:Attack".into(),
                    experience_per_damage: 1.0,
                }],
            },
        );
        let mut e_levels = BTreeMap::new();
        e_levels.insert("MelvorBase:Hitpoints".into(), 2u32);
        let mut e_stats = CombatStatsBlock::default();
        e_stats
            .stats
            .insert("MelvorBase:AttackInterval".into(), 300_000.0);
        catalog.enemies.insert(
            "enemy:1".into(),
            Enemy {
                id: "enemy:1".into(),
                display_name: "Dummy".into(),
                icon: String::new(),
                levels: e_levels,
                stats: e_stats,
                damage_type: None,
                element: None,
                stances: vec![mi2_data::EnemyStanceWeight {
                    stance_id: "MelvorBase:Stab".into(),
                    weight: 1.0,
                }],
                drops: DropPool::default(),
                attacks: vec![],
                passives: vec![],
                requirements: vec![],
                display_requirements: vec![],
                ignore_completion: false,
            },
        );
        catalog.combat_areas.insert(
            "area:1".into(),
            CombatArea {
                id: "area:1".into(),
                display_name: "Area 1".into(),
                icon: String::new(),
                category: String::new(),
                difficulty: None,
                darkness: 0,
                enemies: vec!["enemy:1".into()],
                passives: vec![],
                effect: None,
                rewards: None,
                unlock_requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.combat_areas.insert(
            "area:2".into(),
            CombatArea {
                id: "area:2".into(),
                display_name: "Area 2".into(),
                icon: String::new(),
                category: String::new(),
                difficulty: None,
                darkness: 0,
                enemies: vec!["enemy:1".into()],
                passives: vec![],
                effect: None,
                rewards: None,
                unlock_requirements: vec![],
                display_requirements: vec![],
            },
        );
        catalog.dungeons.insert(
            "dung:1".into(),
            mi2_data::Dungeon {
                id: "dung:1".into(),
                display_name: "Dung".into(),
                icon: String::new(),
                category: String::new(),
                difficulty: None,
                darkness: 0,
                waves: vec![mi2_data::DungeonWave {
                    enemies: vec![mi2_data::DungeonWaveEnemy {
                        enemy_id: "enemy:1".into(),
                        weight: 1.0,
                    }],
                    count: 1,
                }],
                rewards: DropPool::default(),
                passives: vec![],
                effect: None,
                unlock_requirements: vec![],
                display_requirements: vec![],
            },
        );

        let mut profile = PlayerProfile::default();
        profile.set_skill_progress("MelvorBase:Hitpoints", 80, standard_xp_for_level(80));
        profile.set_skill_progress("MelvorBase:Attack", 50, standard_xp_for_level(50));
        profile.set_skill_progress("MelvorBase:Strength", 80, standard_xp_for_level(80));
        profile.owned_pool.set_bank_quantity("food:1", 10_000);
        profile
            .owned_pool
            .set_currency("MelvorBase:PrayerPoints", 10_000);

        let mut loadout = SkillLoadout {
            food: Some(ConsumableSlotConfig::new("food:1", DepletionMode::Deplete)),
            prayer_depletion_mode: DepletionMode::Deplete,
            ..Default::default()
        };
        loadout
            .prayers
            .insert("MelvorBase:CombatSlot1".into(), "prayer:guard".into());

        let cfg = CombatSimConfig::default();
        let cache = MicroBracketCache::with_sample_count(8);
        let mut session = CombatSessionState::new(&catalog, &profile, &loadout, 800, &cfg);

        // 1. Repeated `get_for_trial` reuses the exact handle entry.
        let e1 = cache
            .get_for_trial(
                &catalog,
                &mut session,
                "enemy:1",
                Some("area:1"),
                false,
                &cfg,
            )
            .expect("enemy bracket populates");
        let e1_again = cache
            .get_for_trial(
                &catalog,
                &mut session,
                "enemy:1",
                Some("area:1"),
                false,
                &cfg,
            )
            .expect("reused handle hit");
        assert!(Arc::ptr_eq(&e1, &e1_again));

        // 2. Target / area / dungeon changes never reuse a mismatched handle.
        let e_area2 = cache
            .get_for_trial(
                &catalog,
                &mut session,
                "enemy:1",
                Some("area:2"),
                false,
                &cfg,
            )
            .expect("area:2 bracket");
        assert!(!Arc::ptr_eq(&e1, &e_area2));
        let d1 = cache
            .get_for_trial(&catalog, &mut session, "dung:1", Some("dung:1"), true, &cfg)
            .expect("dungeon bracket");
        assert!(!Arc::ptr_eq(&e1, &d1));

        // 3. Config change invalidates handle lookup.
        let mut cfg_alt = cfg.clone();
        cfg_alt.ignore_unlock_requirements = true;
        let e_cfg = cache
            .get_for_trial(
                &catalog,
                &mut session,
                "enemy:1",
                Some("area:1"),
                false,
                &cfg_alt,
            )
            .expect("alt cfg bracket");
        assert!(!Arc::ptr_eq(&e1, &e_cfg));

        // 4. Equipment change + loadout invalidation switches bracket.
        let _ = cache.get_for_trial(
            &catalog,
            &mut session,
            "enemy:1",
            Some("area:1"),
            false,
            &cfg,
        );
        session
            .base_loadout
            .equipment
            .insert("MelvorBase:Ring".into(), "ring:alt".into());
        session.invalidate_loadout_snapshots();
        let e_ring = cache
            .get_for_trial(
                &catalog,
                &mut session,
                "enemy:1",
                Some("area:1"),
                false,
                &cfg,
            )
            .expect("ring bracket");
        assert!(!Arc::ptr_eq(&e1, &e_ring));
        session.base_loadout.equipment.remove("MelvorBase:Ring");
        session.invalidate_loadout_snapshots();

        // 5. `award_skill_xp` level-up invalidates the session handle automatically.
        let before_lvl = cache
            .get_for_trial(
                &catalog,
                &mut session,
                "enemy:1",
                Some("area:1"),
                false,
                &cfg,
            )
            .expect("level 50 bracket");
        let need_xp = standard_xp_for_level(51) - standard_xp_for_level(50) + 1.0;
        assert!(session.award_skill_xp("MelvorBase:Attack", need_xp, &cfg));
        assert!(session.cached_bracket_handle.borrow().is_none());
        let after_lvl = cache
            .get_for_trial(
                &catalog,
                &mut session,
                "enemy:1",
                Some("area:1"),
                false,
                &cfg,
            )
            .expect("level 51 bracket");
        assert!(!Arc::ptr_eq(&before_lvl, &after_lvl));

        // 6. Public `get_or_populate` detects externally edited profile levels and refreshes
        // `cached_env_hash` so it hits the exact same cache entry as a fresh session at that level.
        let mut ext_profile = profile.clone();
        ext_profile.set_skill_progress("MelvorBase:Attack", 60, standard_xp_for_level(60));
        let mut fresh_60 = CombatSessionState::new(&catalog, &ext_profile, &loadout, 800, &cfg);
        let expected_60 = cache
            .get_or_populate(
                &catalog,
                &mut fresh_60,
                "enemy:1",
                Some("area:1"),
                false,
                &cfg,
            )
            .expect("fresh level 60 bracket");
        session
            .profile
            .set_skill_progress("MelvorBase:Attack", 60, standard_xp_for_level(60));
        let mutated_60 = cache
            .get_or_populate(
                &catalog,
                &mut session,
                "enemy:1",
                Some("area:1"),
                false,
                &cfg,
            )
            .expect("mutated level 60 bracket");
        assert!(
            Arc::ptr_eq(&expected_60, &mutated_60),
            "external level edit via get_or_populate must refresh env_hash and hit canonical bracket"
        );

        // 7. Cache clear bumps epoch and invalidates the handle.
        cache.clear();
        let after_clear = cache
            .get_for_trial(
                &catalog,
                &mut session,
                "enemy:1",
                Some("area:1"),
                false,
                &cfg,
            )
            .expect("repopulated after clear");
        assert!(!Arc::ptr_eq(&mutated_60, &after_clear));

        // 8. End-to-end Enemy & Dungeon trials actually bootstrap cache hits, cross level-ups,
        // stop cleanly on FrozenSnapshot target XP, and synchronize PrayerPoints wallet.
        let mut near_lvl = profile.clone();
        near_lvl.set_skill_progress("MelvorBase:Attack", 50, standard_xp_for_level(51) - 100.0);
        let enemy_out = simulate_combat_trial_with_config(
            &catalog,
            &near_lvl,
            &loadout,
            &CombatTarget::Enemy("enemy:1".into()),
            CombatStopCondition::Kills(30),
            Some(&cache),
            &cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(42),
        );
        assert!(enemy_out.used_cache);
        assert!(enemy_out.cache_bootstrapped_encounters > 0);
        assert!(enemy_out.direct_simulated_encounters >= 1);
        assert_eq!(
            enemy_out.final_skill_levels.get("MelvorBase:Attack"),
            Some(&51)
        );
        assert!(enemy_out.prayer_points_consumed > 0);

        let dung_out = simulate_combat_trial_with_config(
            &catalog,
            &profile,
            &loadout,
            &CombatTarget::Dungeon("dung:1".into()),
            CombatStopCondition::DungeonClears(20),
            Some(&cache),
            &cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(43),
        );
        assert!(dung_out.used_cache);
        assert!(dung_out.cache_bootstrapped_encounters > 0);
        assert_eq!(dung_out.dungeon_clears, 20);
        assert!(dung_out.prayer_points_consumed > 0);

        let frozen_cfg = CombatSimConfig {
            progression_mode: ProgressionMode::FrozenSnapshot,
            ..cfg.clone()
        };
        let frozen_out = simulate_combat_trial_with_config(
            &catalog,
            &near_lvl,
            &loadout,
            &CombatTarget::Enemy("enemy:1".into()),
            CombatStopCondition::TargetLevel {
                skill_id: "MelvorBase:Attack".into(),
                target_level: 51,
            },
            Some(&cache),
            &frozen_cfg,
            &mut Xoshiro256PlusPlus::seed_from_u64(44),
        );
        assert!(frozen_out.used_cache);
        assert!(frozen_out.cache_bootstrapped_encounters > 0);
        assert_eq!(frozen_out.direct_simulated_encounters, 1);
        assert_eq!(
            frozen_out.stop_reason,
            crate::combat::CombatStopReason::TargetLevelReached
        );
        assert_eq!(
            frozen_out.final_skill_levels.get("MelvorBase:Attack"),
            Some(&50)
        );

        // 9. `pay_prayer_points` syncs wallet both when currency exists and when absent, saturating at 0.
        let mut wallet_session = CombatSessionState::new(&catalog, &profile, &loadout, 800, &cfg);
        wallet_session.pay_prayer_points(35);
        assert_eq!(wallet_session.prayer_points_remaining, 9_965);
        assert_eq!(
            wallet_session
                .profile
                .owned_pool
                .currency("MelvorBase:PrayerPoints"),
            9_965
        );
        wallet_session
            .profile
            .owned_pool
            .currencies
            .remove("MelvorBase:PrayerPoints");
        wallet_session.pay_prayer_points(20_000);
        assert_eq!(wallet_session.prayer_points_remaining, 0);
        assert_eq!(
            wallet_session
                .profile
                .owned_pool
                .currency("MelvorBase:PrayerPoints"),
            0
        );
    }

    #[test]
    fn sample_crosses_level_boundary_matches_reference_across_edges() {
        use crate::skills::standard_level_from_xp;

        let catalog = GameCatalog::default();
        let loadout = SkillLoadout::default();
        let mut sample = EncounterSample::default();

        for cap in [0u32, 1, 2, 50, 99, 120, 125] {
            let cfg = CombatSimConfig {
                progression_mode: ProgressionMode::Dynamic,
                skill_level_cap: cap,
                ..CombatSimConfig::default()
            };
            for (stored, prev_xp, gain) in [
                (None, 0.0, 0.0),
                (None, 0.0, standard_xp_for_level(2) - 1e-6),
                (None, 0.0, standard_xp_for_level(2)),
                (Some(0u32), 0.0, 0.0),
                (Some(0u32), 0.0, f64::NAN),
                (Some(1u32), 0.0, standard_xp_for_level(2) - 0.5),
                (Some(1u32), 0.0, standard_xp_for_level(2)),
                (Some(50u32), standard_xp_for_level(50), 10.0),
                (Some(50u32), standard_xp_for_level(51) - 1.0, 0.999_999),
                (Some(50u32), standard_xp_for_level(51) - 1.0, 1.0),
                (Some(50u32), standard_xp_for_level(50), f64::NAN),
                (Some(50u32), standard_xp_for_level(50), f64::INFINITY),
                (Some(50u32), standard_xp_for_level(50), f64::NEG_INFINITY),
                (Some(120u32), standard_xp_for_level(121) - 10.0, 10.0),
                (Some(125u32), standard_xp_for_level(125), 1e12),
            ] {
                let profile = PlayerProfile::default();
                let mut session = CombatSessionState::new(&catalog, &profile, &loadout, 100, &cfg);
                let skill = "MelvorBase:Woodcutting";
                session.profile.skills.remove(skill);
                if let Some(level) = stored {
                    session.profile.set_skill_progress(skill, level, prev_xp);
                }
                sample.xp_gained.clear();
                sample.xp_gained.insert(skill.into(), gain);

                let expected = standard_level_from_xp(prev_xp + gain, cap)
                    > session.profile.skill_level(skill);
                let actual = sample_crosses_level_boundary(&session, &sample, &cfg);
                assert_eq!(
                    actual, expected,
                    "mismatch for cap={cap}, stored={stored:?}, prev_xp={prev_xp}, gain={gain}"
                );

                // Frozen mode ignores Dynamic level crossings unless a goal threshold is reached.
                let frozen_cfg = CombatSimConfig {
                    progression_mode: ProgressionMode::FrozenSnapshot,
                    ..cfg.clone()
                };
                assert!(!sample_crosses_level_boundary(
                    &session,
                    &sample,
                    &frozen_cfg
                ));
                if (2..=cap).contains(&51) && stored == Some(50) && gain.is_finite() {
                    session.set_level_goal(skill, 51, &frozen_cfg);
                    let want_goal = (prev_xp + gain) >= standard_xp_for_level(51);
                    assert_eq!(
                        sample_crosses_level_boundary(&session, &sample, &frozen_cfg),
                        want_goal
                    );
                }
            }
        }
    }

    #[test]
    fn wave4_p1_5_get_for_trial_invalidates_after_flush_profile_stocks_crosses_qty_gate() {
        let mut catalog = GameCatalog::default();
        catalog.attack_stances.insert(
            "MelvorBase:Stab".into(),
            mi2_data::AttackStance {
                id: "MelvorBase:Stab".into(),
                display_name: "Stab".into(),
                icon: String::new(),
                combat_style: "MelvorBase:Melee".into(),
                evasion_stat: "MelvorBase:StabDefenceBonus".into(),
                accuracy_stat: "MelvorBase:StabAttackBonus".into(),
                bonuses: None,
                experience_gain: vec![mi2_data::DamageExperienceGain {
                    skill_id: "MelvorBase:Attack".into(),
                    experience_per_damage: 1.0,
                }],
            },
        );
        for (slot_id, fits) in [
            ("MelvorBase:Weapon", "MelvorBase:Weapon"),
            ("MelvorBase:Ring", "MelvorBase:Ring"),
        ] {
            catalog.equipment_slots.insert(
                slot_id.into(),
                mi2_data::EquipmentSlot {
                    id: slot_id.into(),
                    display_name: slot_id.into(),
                    fits_type: fits.into(),
                    unlock_requirements: vec![],
                },
            );
        }
        catalog.items.insert(
            "food:1".into(),
            Item {
                id: "food:1".into(),
                display_name: "Food".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GP".into(),
                    quantity: 1,
                },
                capabilities: ItemCapabilities {
                    food: Some(FoodCapability {
                        base_healing: 50,
                        bonuses: None,
                        bonuses_component: None,
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        catalog.items.insert(
            "charm:stack".into(),
            Item {
                id: "charm:stack".into(),
                display_name: "Stack Charm".into(),
                display_name_plural: None,
                description: None,
                icon: String::new(),
                sells_for: CurrencyQty {
                    currency_id: "MelvorBase:GP".into(),
                    quantity: 1,
                },
                capabilities: ItemCapabilities {
                    equipment: Some(EquipmentCapability {
                        equipment_type: "MelvorBase:Ring".into(),
                        occupies_slots: vec![],
                        requirements: vec![],
                        stats: CombatStatsBlock::default(),
                        bonuses: None,
                        can_equip_quantity: true,
                        attacks: vec![],
                        ammo_type: None,
                        consumes_on: vec![],
                    }),
                    ..Default::default()
                },
                bank_tags: vec![],
                ignore_completion: false,
            },
        );
        catalog.mastery_guild_bonuses.insert(
            "bonus:stack_gate".into(),
            mi2_data::MasteryGuildBonus {
                id: "bonus:stack_gate".into(),
                skill_id: Some("MelvorBase:Combat".into()),
                display_name: "Stack Gate".into(),
                requirements: vec![mi2_data::requirements::Requirement {
                    is_or: false,
                    kind: mi2_data::requirements::RequirementKind::EquipmentItemEquipped {
                        item_id: "charm:stack".into(),
                        quantity: 5,
                    },
                }],
                custom_description: None,
                rewards: mi2_data::MasteryGuildBonusRewards::default(),
            },
        );
        catalog.mastery_guild_bonuses.insert(
            "bonus:autoeat".into(),
            mi2_data::MasteryGuildBonus {
                id: "bonus:autoeat".into(),
                skill_id: Some("MelvorBase:Combat".into()),
                display_name: "AutoEat".into(),
                requirements: vec![],
                custom_description: None,
                rewards: mi2_data::MasteryGuildBonusRewards {
                    bonuses: Some(mi2_data::ModifierBundle {
                        component: vec![
                            mi2_data::ComponentModifier {
                                stat: mi2_data::StatKey {
                                    stats_type: "MelvorBase:Character".into(),
                                    name: "AutoEatThreshold".into(),
                                },
                                value: 0.4,
                                local_context: None,
                                from_context: None,
                                condition: None,
                                scaling: None,
                            },
                            mi2_data::ComponentModifier {
                                stat: mi2_data::StatKey {
                                    stats_type: "MelvorBase:Character".into(),
                                    name: "AutoEatHPLimit".into(),
                                },
                                value: 0.6,
                                local_context: None,
                                from_context: None,
                                condition: None,
                                scaling: None,
                            },
                            mi2_data::ComponentModifier {
                                stat: mi2_data::StatKey {
                                    stats_type: "MelvorBase:Character".into(),
                                    name: "AutoEatEfficiency".into(),
                                },
                                value: 1.0,
                                local_context: None,
                                from_context: None,
                                condition: None,
                                scaling: None,
                            },
                        ],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
            },
        );
        let mut e_levels = BTreeMap::new();
        e_levels.insert("MelvorBase:Hitpoints".into(), 2u32);
        let mut e_stats = CombatStatsBlock::default();
        e_stats
            .stats
            .insert("MelvorBase:AttackInterval".into(), 300_000.0);
        catalog.enemies.insert(
            "enemy:1".into(),
            Enemy {
                id: "enemy:1".into(),
                display_name: "Dummy".into(),
                icon: String::new(),
                levels: e_levels,
                stats: e_stats,
                damage_type: None,
                element: None,
                stances: vec![mi2_data::EnemyStanceWeight {
                    stance_id: "MelvorBase:Stab".into(),
                    weight: 1.0,
                }],
                drops: DropPool::default(),
                attacks: vec![],
                passives: vec![],
                requirements: vec![],
                display_requirements: vec![],
                ignore_completion: false,
            },
        );
        catalog.combat_areas.insert(
            "area:1".into(),
            CombatArea {
                id: "area:1".into(),
                display_name: "Area 1".into(),
                icon: String::new(),
                category: String::new(),
                difficulty: None,
                darkness: 0,
                enemies: vec!["enemy:1".into()],
                passives: vec![],
                effect: None,
                rewards: None,
                unlock_requirements: vec![],
                display_requirements: vec![],
            },
        );

        let mut profile = PlayerProfile::default();
        for sk in [
            "MelvorBase:Attack",
            "MelvorBase:Strength",
            "MelvorBase:Defence",
            "MelvorBase:Hitpoints",
        ] {
            profile.set_skill_level(sk, 40);
        }
        profile.mastery_guild_bonuses.insert("bonus:autoeat".into());
        profile.owned_pool.mark_owned("charm:stack");
        profile.owned_pool.set_consumable_quantity("food:1", 100);
        profile
            .owned_pool
            .set_consumable_quantity("charm:stack", 10);
        let mut loadout = SkillLoadout {
            food: Some(ConsumableSlotConfig::new("food:1", DepletionMode::Deplete)),
            ..Default::default()
        };
        loadout
            .equipment
            .insert("MelvorBase:Ring".into(), "charm:stack".into());
        loadout.extra_consumables.insert(
            "MelvorBase:Ring".into(),
            ConsumableSlotConfig::new("charm:stack", DepletionMode::Deplete),
        );
        let cfg = CombatSimConfig::default();
        let cache = MicroBracketCache::with_capacity(4, 16);

        let mut session = CombatSessionState::new(&catalog, &profile, &loadout, 800, &cfg);
        let before = cache
            .get_for_trial(
                &catalog,
                &mut session,
                "enemy:1",
                Some("area:1"),
                false,
                &cfg,
            )
            .expect("initial qty=10 bracket");

        // Cross the quantity=5 gate (10 -> 4, staying > 0) and flush BEFORE `get_for_trial`.
        session.sync_pool_stock("charm:stack", 4);
        session.flush_profile_stocks();
        assert!(!session.profile_stocks_dirty);

        let after = cache
            .get_for_trial(
                &catalog,
                &mut session,
                "enemy:1",
                Some("area:1"),
                false,
                &cfg,
            )
            .expect("post-flush qty=4 bracket");
        assert!(
            !Arc::ptr_eq(&before, &after),
            "get_for_trial must invalidate cached bracket handle even when flush_profile_stocks ran after crossing a quantity>1 gate"
        );
    }
}
