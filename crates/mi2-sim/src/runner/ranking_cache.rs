//! Completed noncombat & combat ranking rows, before scan-specific annotations and icon rewriting.
//!
//! Supports canonical-equality incremental reuse across profile edits and app relaunches:
//! - In-memory auxiliary optimizer caches (`owned_skill_loadouts`, `combat_presets`,
//!   `auto_equip_combat`) are scoped to the exact canonical effective raw profile (including
//!   schedule & offline cap, ignoring only non-gameplay metadata, `mastery_guild_task_progress`,
//!   and unreferenced statistics).
//! - Completed non-combat rows, Stage-1 combat screen rows, and Stage-2 deep combat rows hold
//!   reference-counted canonical dependency handles (`Arc<GlobalGameplayEnv>`, `RowDep`,
//!   `Arc<CombatScreenDep>`) — reclaiming memory automatically on eviction/deletion — and
//!   optionally persist atomically per profile under a single cross-generation filesystem lock
//!   and per-profile invalidation epochs.
use super::{
    ObjectiveMetric, OwnedCombatPreset, RankingCandidate, RankingSimOptions, SimError, SimJobToken,
    SkillRankingRow,
};
use crate::combat::CombatTarget;
use crate::optimizer::{AutoEquipGoal, AutoEquipResult};
use mi2_data::{
    GameCatalog,
    profile::{AfkSchedule, PlayerProfile, SkillLoadout},
};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};

pub(crate) mod deps;
pub(crate) mod persist;

use deps::{
    CanonRankingOptions, CombatScreenDep, DirectSkillDep, EffectiveProfileState, GlobalGameplayEnv,
    PersistedRowDep, try_build_direct_skill_dep,
};
use persist::{
    ExportCombatScreen, ExportRow, ExportRowDep, PersistenceConfig, delete_all_snapshots,
    delete_profile_snapshots, load_profile_snapshot, save_profile_snapshot,
};

const LIMIT: usize = 4096;
const COMBAT_SCREEN_LIMIT: usize = 2048;
const MAX_LOADED_PROFILES: usize = 64;

/// Hit/miss counters captured for the most recently published scan (used by parity tests).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RankingCacheStats {
    pub non_combat_hits: usize,
    pub non_combat_misses: usize,
    pub combat_screen_hits: usize,
    pub combat_screen_misses: usize,
    pub combat_deep_hits: usize,
    pub combat_deep_misses: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Key {
    candidate: RankingCandidate,
    objective: ObjectiveMetric,
    options: CanonRankingOptions,
    owned: Option<(SkillLoadout, usize)>,
}

impl Key {
    pub(super) fn new(
        candidate: &RankingCandidate,
        objective: ObjectiveMetric,
        schedule: bool,
        options: RankingSimOptions,
        owned: Option<&(SkillLoadout, usize)>,
    ) -> Self {
        let normalized = RankingSimOptions {
            schedule_aware: schedule,
            preview_locked: options.preview_locked && !candidate.requirement_status.is_unlocked(),
            include_craft_ups: false, // Enumeration and post-scan annotation only.
            steady_state_hours: options.steady_state_hours.max(1.0),
            trials: options.trials.max(4),
            ..options
        };
        Self {
            candidate: candidate.clone(),
            objective,
            options: CanonRankingOptions::from(normalized),
            owned: owned.cloned(),
        }
    }
}

#[derive(Debug, Clone)]
enum InMemRowDep {
    DirectSkill(Box<DirectSkillDep>),
    EffectiveProfile(Arc<EffectiveProfileState>),
}

impl InMemRowDep {
    fn matches(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::DirectSkill(a), Self::DirectSkill(b)) => a == b,
            (Self::EffectiveProfile(a), Self::EffectiveProfile(b)) => {
                Arc::ptr_eq(a, b) || **a == **b
            }
            _ => false,
        }
    }
}

#[inline]
fn arc_eq<T: PartialEq>(a: &Arc<T>, b: &Arc<T>) -> bool {
    Arc::ptr_eq(a, b) || **a == **b
}

#[derive(Debug, Clone)]
struct Entry {
    profile_id: String,
    global_env: Arc<GlobalGameplayEnv>,
    dep: InMemRowDep,
    key: Key,
    row: SkillRankingRow,
    bank_independent: bool,
    /// Raw profile's canonical `(global_env, eff_with_schedule)` when simulated in-memory.
    /// Restricts `bank_independent` cross-mode (`Use Bank` -> `No Bank`) reuse strictly to the
    /// exact same raw effective profile (never across mutated profiles or disk reloads).
    same_raw_profile: Option<(Arc<GlobalGameplayEnv>, Arc<EffectiveProfileState>)>,
}

#[derive(Default)]
struct Rows {
    // The same craft viewed under another skill can get different gear.
    // Keep both variants within the same global row budget.
    entries: FxHashMap<String, VecDeque<Entry>>,
    fifo: VecDeque<String>,
}

impl Rows {
    fn insert(&mut self, entry: Entry) {
        let id = entry.key.candidate.target_id.clone();
        if self.entries.get(&id).is_some_and(|rows| {
            rows.iter().any(|r| {
                r.profile_id == entry.profile_id
                    && arc_eq(&r.global_env, &entry.global_env)
                    && r.dep.matches(&entry.dep)
                    && r.key == entry.key
            })
        }) {
            return;
        }
        if self.fifo.len() == LIMIT {
            let oldest = self.fifo.pop_front().unwrap();
            let versions = self.entries.get_mut(&oldest).unwrap();
            versions.pop_front();
            if versions.is_empty() {
                self.entries.remove(&oldest);
            }
        }
        self.fifo.push_back(id.clone());
        self.entries.entry(id).or_default().push_back(entry);
    }

    /// Removes all entries belonging to `profile_id` while preserving the EXACT chronological
    /// FIFO age order of all surviving entries across remaining profiles.
    fn remove_profile(&mut self, profile_id: &str) {
        let mut cursors: FxHashMap<String, usize> = FxHashMap::default();
        let mut new_fifo = VecDeque::with_capacity(self.fifo.len());
        for tid in self.fifo.drain(..) {
            let idx = cursors.entry(tid.clone()).or_insert(0);
            let keep = self
                .entries
                .get(&tid)
                .and_then(|bucket| bucket.get(*idx))
                .is_some_and(|entry| entry.profile_id != profile_id);
            *idx += 1;
            if keep {
                new_fifo.push_back(tid);
            }
        }
        self.entries.retain(|_, bucket| {
            bucket.retain(|e| e.profile_id != profile_id);
            !bucket.is_empty()
        });
        self.fifo = new_fifo;
    }

    fn export_profile(&self, profile_id: &str) -> Vec<ExportRow> {
        // Export in FIFO insertion order (oldest -> newest) so truncation keeps newest rows.
        let mut cursors: FxHashMap<&str, usize> = FxHashMap::default();
        let mut out = Vec::new();
        for tid in &self.fifo {
            let Some(bucket) = self.entries.get(tid) else {
                continue;
            };
            let idx = cursors.entry(tid.as_str()).or_insert(0);
            if let Some(entry) = bucket.get(*idx) {
                *idx += 1;
                if entry.profile_id == profile_id {
                    let dep = match &entry.dep {
                        InMemRowDep::DirectSkill(d) => ExportRowDep::DirectSkill(d.clone()),
                        InMemRowDep::EffectiveProfile(eff) => {
                            ExportRowDep::EffectiveProfile(Arc::clone(eff))
                        }
                    };
                    out.push(ExportRow {
                        profile_id: entry.profile_id.clone(),
                        global_env: Arc::clone(&entry.global_env),
                        dep,
                        key: entry.key.clone(),
                        row: entry.row.clone(),
                    });
                }
            }
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct CombatScreenKey {
    skill_id: String,
    target_id: String,
    optimize_owned_gear: bool,
    use_bank_stock: bool,
    preview_locked: bool,
}

#[derive(Debug, Clone)]
struct CombatScreenEntry {
    profile_id: String,
    global_env: Arc<GlobalGameplayEnv>,
    screen_dep: Arc<CombatScreenDep>,
    candidate: RankingCandidate,
    row: SkillRankingRow,
}

#[derive(Default)]
struct CombatScreens {
    entries: FxHashMap<CombatScreenKey, VecDeque<CombatScreenEntry>>,
    fifo: VecDeque<CombatScreenKey>,
}

impl CombatScreens {
    fn insert(&mut self, key: CombatScreenKey, entry: CombatScreenEntry) {
        if self.entries.get(&key).is_some_and(|bucket| {
            bucket.iter().any(|e| {
                e.profile_id == entry.profile_id
                    && arc_eq(&e.global_env, &entry.global_env)
                    && arc_eq(&e.screen_dep, &entry.screen_dep)
                    && e.candidate == entry.candidate
            })
        }) {
            return;
        }
        if self.fifo.len() == COMBAT_SCREEN_LIMIT {
            let oldest = self.fifo.pop_front().unwrap();
            if let Some(bucket) = self.entries.get_mut(&oldest) {
                bucket.pop_front();
                if bucket.is_empty() {
                    self.entries.remove(&oldest);
                }
            }
        }
        self.fifo.push_back(key.clone());
        self.entries.entry(key).or_default().push_back(entry);
    }

    fn remove_profile(&mut self, profile_id: &str) {
        let mut cursors: FxHashMap<CombatScreenKey, usize> = FxHashMap::default();
        let mut new_fifo = VecDeque::with_capacity(self.fifo.len());
        for k in self.fifo.drain(..) {
            let idx = cursors.entry(k.clone()).or_insert(0);
            let keep = self
                .entries
                .get(&k)
                .and_then(|bucket| bucket.get(*idx))
                .is_some_and(|entry| entry.profile_id != profile_id);
            *idx += 1;
            if keep {
                new_fifo.push_back(k);
            }
        }
        self.entries.retain(|_, bucket| {
            bucket.retain(|e| e.profile_id != profile_id);
            !bucket.is_empty()
        });
        self.fifo = new_fifo;
    }

    fn export_profile(&self, profile_id: &str) -> Vec<ExportCombatScreen> {
        let mut cursors: FxHashMap<&CombatScreenKey, usize> = FxHashMap::default();
        let mut out = Vec::new();
        for k in &self.fifo {
            let Some(bucket) = self.entries.get(k) else {
                continue;
            };
            let idx = cursors.entry(k).or_insert(0);
            if let Some(entry) = bucket.get(*idx) {
                *idx += 1;
                if entry.profile_id == profile_id {
                    out.push(ExportCombatScreen {
                        profile_id: entry.profile_id.clone(),
                        global_env: Arc::clone(&entry.global_env),
                        screen_dep: Arc::clone(&entry.screen_dep),
                        key: k.clone(),
                        candidate: entry.candidate.clone(),
                        row: entry.row.clone(),
                    });
                }
            }
        }
        out
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct SkillLoadoutKey {
    use_bank_stock: bool,
    objective: ObjectiveMetric,
    skill_id: String,
    rep_target_id: String,
}

#[derive(Clone)]
struct AuxOwnerKey {
    profile_id: String,
    raw_env: Arc<GlobalGameplayEnv>,
    raw_eff_with_schedule: Arc<EffectiveProfileState>,
}

impl AuxOwnerKey {
    fn matches(&self, other: &Self) -> bool {
        self.profile_id == other.profile_id
            && arc_eq(&self.raw_env, &other.raw_env)
            && arc_eq(&self.raw_eff_with_schedule, &other.raw_eff_with_schedule)
    }
}

#[derive(Default)]
struct AuxCaches {
    /// Exact canonical effective raw profile (including schedule & offline cap) owning these
    /// auxiliary optimizer caches. Metadata, `mastery_guild_task_progress`, and unreferenced
    /// statistics preserve aux caches; any real gameplay or schedule change resets them.
    owner: Option<AuxOwnerKey>,
    owned_skill_loadouts: FxHashMap<SkillLoadoutKey, Option<(SkillLoadout, usize)>>,
    combat_presets: FxHashMap<bool, Arc<Vec<OwnedCombatPreset>>>,
    auto_equip_combat: FxHashMap<(CombatTarget, AutoEquipGoal, bool), Option<AutoEquipResult>>,
}

#[derive(Default)]
struct StoreInner {
    rows: Rows,
    combat_screens: CombatScreens,
    /// Bounded FIFO of profile IDs already hydrated from disk in this generation.
    loaded_profiles: VecDeque<String>,
}

impl StoreInner {
    fn is_profile_loaded(&self, profile_id: &str) -> bool {
        self.loaded_profiles.iter().any(|id| id == profile_id)
    }

    fn mark_profile_loaded(&mut self, profile_id: String) -> bool {
        if self.is_profile_loaded(&profile_id) {
            return false;
        }
        if self.loaded_profiles.len() >= MAX_LOADED_PROFILES {
            self.loaded_profiles.pop_front();
        }
        self.loaded_profiles.push_back(profile_id);
        true
    }

    fn unmark_profile_loaded(&mut self, profile_id: &str) {
        self.loaded_profiles.retain(|id| id != profile_id);
    }
}

struct Scope {
    catalog: Weak<()>,
    generation: u64,
    store: Arc<RwLock<StoreInner>>,
    aux: Arc<RwLock<AuxCaches>>,
}

#[derive(Default)]
struct CacheRoot {
    generation: u64,
    /// Lifetime-managed invalidation flags for currently in-flight scans per profile.
    /// Automatically reclaimed when scans finish/drop — zero unbounded accumulation of deleted IDs.
    active_profile_scans: FxHashMap<String, Vec<Weak<AtomicBool>>>,
    persistence: Option<PersistenceConfig>,
    /// Catalog instance bound to `persistence`. If an unexpected distinct catalog instance is
    /// passed with the same `catalog_tag`, disk persistence is disabled for that mismatch.
    bound_catalog: Option<Weak<()>>,
    scope: Option<Scope>,
    last_stats: RankingCacheStats,
}

impl CacheRoot {
    fn register_scan_guard(&mut self, profile_id: &str) -> Arc<AtomicBool> {
        if self.active_profile_scans.len() > MAX_LOADED_PROFILES {
            self.active_profile_scans.retain(|_, list| {
                list.retain(|w| w.strong_count() > 0);
                !list.is_empty()
            });
        }
        let invalidated = Arc::new(AtomicBool::new(false));
        let entry = self
            .active_profile_scans
            .entry(profile_id.to_owned())
            .or_default();
        entry.retain(|w| w.strong_count() > 0);
        entry.push(Arc::downgrade(&invalidated));
        invalidated
    }

    fn invalidate_profile_scans(&mut self, profile_id: &str) {
        if let Some(list) = self.active_profile_scans.remove(profile_id) {
            for w in list {
                if let Some(flag) = w.upgrade() {
                    flag.store(true, Ordering::Release);
                }
            }
        }
    }

    fn invalidate_all_scans(&mut self) {
        for (_, list) in self.active_profile_scans.drain() {
            for w in list {
                if let Some(flag) = w.upgrade() {
                    flag.store(true, Ordering::Release);
                }
            }
        }
    }
}

pub(crate) struct RankingCache {
    root: Arc<Mutex<CacheRoot>>,
    /// Single cross-generation filesystem & invalidation lock serializing hydration, publish/save,
    /// `clear_profile`, and `clear_all_persisted`.
    fs_lock: Arc<Mutex<()>>,
}

impl Default for RankingCache {
    fn default() -> Self {
        Self {
            root: Arc::new(Mutex::new(CacheRoot::default())),
            fs_lock: Arc::new(Mutex::new(())),
        }
    }
}

impl std::fmt::Debug for RankingCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RankingCache").finish_non_exhaustive()
    }
}

impl RankingCache {
    pub(crate) fn with_persistence(dir: PathBuf, catalog_tag: String) -> Self {
        Self {
            root: Arc::new(Mutex::new(CacheRoot {
                persistence: Some(PersistenceConfig::new(dir, catalog_tag)),
                ..CacheRoot::default()
            })),
            fs_lock: Arc::new(Mutex::new(())),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_persistence_max_bytes(
        dir: PathBuf,
        catalog_tag: String,
        max_file_bytes: u64,
    ) -> Self {
        Self {
            root: Arc::new(Mutex::new(CacheRoot {
                persistence: Some(PersistenceConfig {
                    dir,
                    catalog_tag,
                    max_file_bytes,
                }),
                ..CacheRoot::default()
            })),
            fs_lock: Arc::new(Mutex::new(())),
        }
    }

    pub(crate) fn last_scan_stats(&self) -> RankingCacheStats {
        let root = match self.root.lock() {
            Ok(g) => g,
            Err(e) => {
                self.root.clear_poison();
                e.into_inner()
            }
        };
        root.last_stats
    }

    pub(crate) fn clear(&self) {
        let _fs_guard = match self.fs_lock.lock() {
            Ok(g) => g,
            Err(e) => {
                self.fs_lock.clear_poison();
                e.into_inner()
            }
        };
        let mut root = match self.root.lock() {
            Ok(g) => g,
            Err(e) => {
                self.root.clear_poison();
                e.into_inner()
            }
        };
        root.generation = root.generation.wrapping_add(1);
        root.invalidate_all_scans();
        root.scope = None;
        root.last_stats = RankingCacheStats::default();
    }

    /// Retires this cache under its filesystem lock so any in-flight snapshot write finishes
    /// before a replacement catalog cache takes over the same cache directory.
    pub(crate) fn retire_and_drain(&self) {
        let _fs_guard = match self.fs_lock.lock() {
            Ok(g) => g,
            Err(e) => {
                self.fs_lock.clear_poison();
                e.into_inner()
            }
        };
        let mut root = match self.root.lock() {
            Ok(g) => g,
            Err(e) => {
                self.root.clear_poison();
                e.into_inner()
            }
        };
        root.generation = root.generation.wrapping_add(1);
        root.invalidate_all_scans();
        root.persistence = None;
        root.scope = None;
        root.last_stats = RankingCacheStats::default();
    }

    /// Clears in-memory rows and persisted disk cache for a single profile, flagging all active
    /// scans for that profile invalidated under `fs_lock` so they cannot resurrect it.
    pub(crate) fn clear_profile(&self, profile_id: &str) {
        let _fs_guard = match self.fs_lock.lock() {
            Ok(g) => g,
            Err(e) => {
                self.fs_lock.clear_poison();
                e.into_inner()
            }
        };
        let (persistence, scope_store, scope_aux) = {
            let mut root = match self.root.lock() {
                Ok(g) => g,
                Err(e) => {
                    self.root.clear_poison();
                    e.into_inner()
                }
            };
            root.invalidate_profile_scans(profile_id);
            let persistence = root.persistence.clone();
            let scope_store = root.scope.as_ref().map(|s| Arc::clone(&s.store));
            let scope_aux = root.scope.as_ref().map(|s| Arc::clone(&s.aux));
            (persistence, scope_store, scope_aux)
        };
        if let Some(store_arc) = scope_store {
            let mut store = match store_arc.write() {
                Ok(g) => g,
                Err(e) => {
                    store_arc.clear_poison();
                    e.into_inner()
                }
            };
            store.rows.remove_profile(profile_id);
            store.combat_screens.remove_profile(profile_id);
            store.unmark_profile_loaded(profile_id);
        }
        if let Some(aux_arc) = scope_aux {
            let mut aux = match aux_arc.write() {
                Ok(g) => g,
                Err(e) => {
                    aux_arc.clear_poison();
                    e.into_inner()
                }
            };
            if aux
                .owner
                .as_ref()
                .is_some_and(|o| o.profile_id == profile_id)
            {
                *aux = AuxCaches::default();
            }
        }
        if let Some(cfg) = persistence {
            delete_profile_snapshots(&cfg.dir, profile_id);
        }
    }

    /// Clears all in-memory state AND deletes all persisted ranking cache files on disk
    /// atomically under `fs_lock` so no concurrent scan can hydrate old files during deletion.
    pub(crate) fn clear_all_persisted(&self) {
        let _fs_guard = match self.fs_lock.lock() {
            Ok(g) => g,
            Err(e) => {
                self.fs_lock.clear_poison();
                e.into_inner()
            }
        };
        let persistence = {
            let mut root = match self.root.lock() {
                Ok(g) => g,
                Err(e) => {
                    self.root.clear_poison();
                    e.into_inner()
                }
            };
            root.generation = root.generation.wrapping_add(1);
            root.invalidate_all_scans();
            root.scope = None;
            root.last_stats = RankingCacheStats::default();
            root.persistence.clone()
        };
        if let Some(cfg) = persistence {
            delete_all_snapshots(&cfg.dir);
        }
    }

    pub(super) fn scan(
        &self,
        catalog: &Arc<GameCatalog>,
        raw_profile: &PlayerProfile,
        scan_profile: &PlayerProfile,
        use_schedule: bool,
        eval_schedule: &AfkSchedule,
    ) -> Scan {
        let cat_weak = catalog.identity.downgrade();
        let (generation, invalidated, persistence, store_arc, aux_arc) = {
            let mut root = match self.root.lock() {
                Ok(g) => g,
                Err(e) => {
                    self.root.clear_poison();
                    let mut g = e.into_inner();
                    g.scope = None;
                    g
                }
            };
            // Bind persistence strictly to the first catalog identity observed; disable disk
            // persistence if an unexpected distinct catalog instance reuses the same cache.
            let active_persistence = if let Some(cfg) = root.persistence.clone() {
                match &root.bound_catalog {
                    None => {
                        root.bound_catalog = Some(cat_weak.clone());
                        Some(cfg)
                    }
                    Some(bound) if bound.ptr_eq(&cat_weak) => Some(cfg),
                    Some(_) => None,
                }
            } else {
                None
            };
            if root
                .scope
                .as_ref()
                .is_none_or(|s| !s.catalog.ptr_eq(&cat_weak))
            {
                root.generation = root.generation.wrapping_add(1);
                let next_generation = root.generation;
                root.scope = Some(Scope {
                    catalog: cat_weak.clone(),
                    generation: next_generation,
                    store: Arc::new(RwLock::new(StoreInner::default())),
                    aux: Arc::new(RwLock::new(AuxCaches::default())),
                });
            }
            let invalidated = root.register_scan_guard(&raw_profile.id);
            let scope = root.scope.as_ref().unwrap();
            (
                scope.generation,
                invalidated,
                active_persistence,
                Arc::clone(&scope.store),
                Arc::clone(&scope.aux),
            )
        };

        // Lazily hydrate persisted disk snapshot for `raw_profile.id` serialized under `fs_lock`
        // and verified against `(generation, invalidated)` so a concurrent delete/clear never
        // resurrects deleted snapshots.
        if let Some(ref cfg) = persistence
            && !raw_profile.id.is_empty()
        {
            let needs_load = store_arc
                .read()
                .map(|s| !s.is_profile_loaded(&raw_profile.id))
                .unwrap_or(false);
            if needs_load {
                let _fs_guard = match self.fs_lock.lock() {
                    Ok(g) => g,
                    Err(e) => {
                        self.fs_lock.clear_poison();
                        e.into_inner()
                    }
                };
                let still_valid = !invalidated.load(Ordering::Acquire)
                    && self
                        .root
                        .lock()
                        .map(|r| r.generation == generation)
                        .unwrap_or(false);
                if still_valid {
                    let still_needs = store_arc
                        .read()
                        .map(|s| !s.is_profile_loaded(&raw_profile.id))
                        .unwrap_or(false);
                    if still_needs {
                        let loaded = load_profile_snapshot(cfg, &raw_profile.id);
                        let mut store = match store_arc.write() {
                            Ok(g) => g,
                            Err(e) => {
                                store_arc.clear_poison();
                                e.into_inner()
                            }
                        };
                        if store.mark_profile_loaded(raw_profile.id.clone())
                            && let Some(snap) = loaded
                        {
                            let env_arcs: Vec<Arc<GlobalGameplayEnv>> =
                                snap.deps.global_envs.into_iter().map(Arc::new).collect();
                            let eff_arcs: Vec<Arc<EffectiveProfileState>> = snap
                                .deps
                                .effective_profiles
                                .into_iter()
                                .map(Arc::new)
                                .collect();
                            let csd_arcs: Vec<Arc<CombatScreenDep>> = snap
                                .deps
                                .combat_screen_deps
                                .into_iter()
                                .map(Arc::new)
                                .collect();

                            for r in snap.rows {
                                let Some(env_arc) = env_arcs.get(r.global_env_id as usize) else {
                                    continue;
                                };
                                let dep = match r.dep {
                                    PersistedRowDep::DirectSkill(d) => InMemRowDep::DirectSkill(d),
                                    PersistedRowDep::EffectiveProfile(id) => {
                                        let Some(eff_arc) = eff_arcs.get(id as usize) else {
                                            continue;
                                        };
                                        InMemRowDep::EffectiveProfile(Arc::clone(eff_arc))
                                    }
                                };
                                store.rows.insert(Entry {
                                    profile_id: r.profile_id,
                                    global_env: Arc::clone(env_arc),
                                    dep,
                                    key: r.key,
                                    row: r.row,
                                    bank_independent: false,
                                    same_raw_profile: None,
                                });
                            }
                            for s in snap.combat_screens {
                                let Some(env_arc) = env_arcs.get(s.global_env_id as usize) else {
                                    continue;
                                };
                                let Some(csd_arc) = csd_arcs.get(s.screen_dep_id as usize) else {
                                    continue;
                                };
                                store.combat_screens.insert(
                                    s.key,
                                    CombatScreenEntry {
                                        profile_id: s.profile_id,
                                        global_env: Arc::clone(env_arc),
                                        screen_dep: Arc::clone(csd_arc),
                                        candidate: s.candidate,
                                        row: s.row,
                                    },
                                );
                            }
                        }
                    }
                }
            }
        }

        // Compute canonical global env & effective profile records for this scan.
        let scan_global_env = Arc::new(GlobalGameplayEnv::from_profile(catalog, scan_profile));
        let raw_global_env = if std::ptr::eq(raw_profile, scan_profile) {
            Arc::clone(&scan_global_env)
        } else {
            Arc::new(GlobalGameplayEnv::from_profile(catalog, raw_profile))
        };
        let schedule_opt = use_schedule.then_some((eval_schedule, scan_profile.offline_cap_hours));
        let scan_eff = Arc::new(EffectiveProfileState::from_scan_profile(
            scan_profile,
            schedule_opt,
        ));
        // AuxCaches ownership MUST include raw_profile's actual afk_schedule & offline_cap_hours
        // (`optimizer.rs:1638` evaluates passive gear against `profile.afk_schedule`).
        let raw_eff_with_schedule = Arc::new(EffectiveProfileState::from_scan_profile(
            raw_profile,
            Some((&raw_profile.afk_schedule, raw_profile.offline_cap_hours)),
        ));
        let aux_owner = AuxOwnerKey {
            profile_id: raw_profile.id.clone(),
            raw_env: Arc::clone(&raw_global_env),
            raw_eff_with_schedule: Arc::clone(&raw_eff_with_schedule),
        };

        // Ensure AuxCaches belong to this exact canonical effective raw profile (with schedule).
        {
            let needs_reset = aux_arc
                .read()
                .map(|a| !a.owner.as_ref().is_some_and(|o| o.matches(&aux_owner)))
                .unwrap_or(true);
            if needs_reset {
                let mut aux = match aux_arc.write() {
                    Ok(g) => g,
                    Err(e) => {
                        aux_arc.clear_poison();
                        e.into_inner()
                    }
                };
                if !aux.owner.as_ref().is_some_and(|o| o.matches(&aux_owner)) {
                    *aux = AuxCaches {
                        owner: Some(aux_owner.clone()),
                        ..AuxCaches::default()
                    };
                }
            }
        }

        Scan {
            root: Arc::clone(&self.root),
            fs_lock: Arc::clone(&self.fs_lock),
            generation,
            invalidated,
            persistence,
            profile_id: raw_profile.id.clone(),
            scan_global_env,
            scan_eff,
            raw_profile_key: (raw_global_env, raw_eff_with_schedule),
            aux_owner,
            store: store_arc,
            aux: aux_arc,
            pending_rows: Mutex::default(),
            pending_screens: Mutex::default(),
            pending_aux: Mutex::default(),
            non_combat_hits: AtomicUsize::new(0),
            non_combat_misses: AtomicUsize::new(0),
            combat_screen_hits: AtomicUsize::new(0),
            combat_screen_misses: AtomicUsize::new(0),
            combat_deep_hits: AtomicUsize::new(0),
            combat_deep_misses: AtomicUsize::new(0),
        }
    }
}

struct PendingRow {
    dep: InMemRowDep,
    key: Key,
    row: SkillRankingRow,
    bank_independent: bool,
}

struct PendingCombatScreen {
    key: CombatScreenKey,
    dep: Arc<CombatScreenDep>,
    candidate: RankingCandidate,
    row: SkillRankingRow,
}

pub(super) struct Scan {
    root: Arc<Mutex<CacheRoot>>,
    fs_lock: Arc<Mutex<()>>,
    generation: u64,
    invalidated: Arc<AtomicBool>,
    persistence: Option<PersistenceConfig>,
    profile_id: String,
    scan_global_env: Arc<GlobalGameplayEnv>,
    scan_eff: Arc<EffectiveProfileState>,
    raw_profile_key: (Arc<GlobalGameplayEnv>, Arc<EffectiveProfileState>),
    aux_owner: AuxOwnerKey,
    store: Arc<RwLock<StoreInner>>,
    aux: Arc<RwLock<AuxCaches>>,
    pending_rows: Mutex<VecDeque<PendingRow>>,
    pending_screens: Mutex<VecDeque<PendingCombatScreen>>,
    pending_aux: Mutex<AuxCaches>,
    non_combat_hits: AtomicUsize,
    non_combat_misses: AtomicUsize,
    combat_screen_hits: AtomicUsize,
    combat_screen_misses: AtomicUsize,
    combat_deep_hits: AtomicUsize,
    combat_deep_misses: AtomicUsize,
}

impl Scan {
    pub(super) fn stats(&self) -> RankingCacheStats {
        RankingCacheStats {
            non_combat_hits: self.non_combat_hits.load(Ordering::Relaxed),
            non_combat_misses: self.non_combat_misses.load(Ordering::Relaxed),
            combat_screen_hits: self.combat_screen_hits.load(Ordering::Relaxed),
            combat_screen_misses: self.combat_screen_misses.load(Ordering::Relaxed),
            combat_deep_hits: self.combat_deep_hits.load(Ordering::Relaxed),
            combat_deep_misses: self.combat_deep_misses.load(Ordering::Relaxed),
        }
    }

    fn lookup_row(
        &self,
        key: &Key,
        direct_dep: Option<&DirectSkillDep>,
    ) -> Option<SkillRankingRow> {
        let store = self.store.read().ok()?;
        let bucket = store.rows.entries.get(&key.candidate.target_id)?;

        // 1. Exact canonical match on `(profile_id, scan_global_env, row_dep, key)`.
        if let Some(direct) = direct_dep {
            if let Some(hit) = bucket.iter().find(|r| {
                r.profile_id == self.profile_id
                    && arc_eq(&r.global_env, &self.scan_global_env)
                    && r.key == *key
                    && matches!(&r.dep, InMemRowDep::DirectSkill(d) if d.as_ref() == direct)
            }) {
                return Some(hit.row.clone());
            }
        } else if let Some(hit) = bucket.iter().find(|r| {
            r.profile_id == self.profile_id
                && arc_eq(&r.global_env, &self.scan_global_env)
                && r.key == *key
                && matches!(&r.dep, InMemRowDep::EffectiveProfile(eff) if arc_eq(eff, &self.scan_eff))
        }) {
            return Some(hit.row.clone());
        }

        // 2. Same-raw-profile `bank_independent` reuse across Use Bank / No Bank scans
        // (strictly restricted to identical in-memory raw profile — never cross-profile or disk).
        if !matches!(key.candidate.target, crate::chain::ChainTarget::Combat(_)) {
            let hit = bucket.iter().find(|r| {
                r.bank_independent
                    && r.profile_id == self.profile_id
                    && r.same_raw_profile.as_ref().is_some_and(|(env, eff)| {
                        arc_eq(env, &self.raw_profile_key.0) && arc_eq(eff, &self.raw_profile_key.1)
                    })
                    && r.key.candidate == key.candidate
                    && r.key.objective == key.objective
                    && r.key.owned == key.owned
                    && r.key.options.schedule_aware == key.options.schedule_aware
                    && r.key.options.preview_locked == key.options.preview_locked
                    && r.key.options.dynamic_leveling == key.options.dynamic_leveling
                    && r.key.options.optimize_owned_gear == key.options.optimize_owned_gear
                    && r.key.options.steady_state_hours == key.options.steady_state_hours
                    && r.key.options.trials == key.options.trials
            })?;
            let mut row = hit.row.clone();
            if let Some(cs) = &mut row.calculator_settings {
                cs.no_bank_consumables = !key.options.use_bank_stock;
            }
            return Some(row);
        }
        None
    }

    pub(super) fn get_owned_skill_loadout(
        &self,
        use_bank_stock: bool,
        objective: ObjectiveMetric,
        skill_id: &str,
        rep_target_id: &str,
    ) -> Option<Option<(SkillLoadout, usize)>> {
        let aux = self.aux.read().ok()?;
        if !aux
            .owner
            .as_ref()
            .is_some_and(|o| o.matches(&self.aux_owner))
        {
            return None;
        }
        let k = SkillLoadoutKey {
            use_bank_stock,
            objective,
            skill_id: skill_id.to_owned(),
            rep_target_id: rep_target_id.to_owned(),
        };
        aux.owned_skill_loadouts.get(&k).cloned()
    }

    pub(super) fn put_owned_skill_loadout(
        &self,
        use_bank_stock: bool,
        objective: ObjectiveMetric,
        skill_id: String,
        rep_target_id: String,
        val: Option<(SkillLoadout, usize)>,
    ) {
        let k = SkillLoadoutKey {
            use_bank_stock,
            objective,
            skill_id,
            rep_target_id,
        };
        let mut pending = match self.pending_aux.lock() {
            Ok(g) => g,
            Err(e) => {
                self.pending_aux.clear_poison();
                e.into_inner()
            }
        };
        pending.owned_skill_loadouts.insert(k, val);
    }

    pub(super) fn get_combat_presets(
        &self,
        use_bank_stock: bool,
    ) -> Option<Arc<Vec<OwnedCombatPreset>>> {
        let aux = self.aux.read().ok()?;
        if !aux
            .owner
            .as_ref()
            .is_some_and(|o| o.matches(&self.aux_owner))
        {
            return None;
        }
        aux.combat_presets.get(&use_bank_stock).cloned()
    }

    pub(super) fn put_combat_presets(
        &self,
        use_bank_stock: bool,
        presets: Arc<Vec<OwnedCombatPreset>>,
    ) {
        let mut pending = match self.pending_aux.lock() {
            Ok(g) => g,
            Err(e) => {
                self.pending_aux.clear_poison();
                e.into_inner()
            }
        };
        pending.combat_presets.insert(use_bank_stock, presets);
    }

    /// Builds a single shared [`CombatScreenDep`] once per scan for all combat candidates.
    pub(super) fn build_combat_screen_dep(
        &self,
        catalog: &GameCatalog,
        scan_profile: &PlayerProfile,
        presets: &[OwnedCombatPreset],
    ) -> Arc<CombatScreenDep> {
        Arc::new(CombatScreenDep::from_scan_profile(
            catalog,
            scan_profile,
            presets,
        ))
    }

    pub(super) fn get_combat_screen(
        &self,
        cand: &RankingCandidate,
        dep: &Arc<CombatScreenDep>,
        optimize_owned_gear: bool,
        use_bank_stock: bool,
        preview_locked: bool,
    ) -> Option<SkillRankingRow> {
        let hit = (|| {
            let store = self.store.read().ok()?;
            let k = CombatScreenKey {
                skill_id: cand.skill_id.clone(),
                target_id: cand.target_id.clone(),
                optimize_owned_gear,
                use_bank_stock,
                preview_locked: preview_locked && !cand.requirement_status.is_unlocked(),
            };
            store.combat_screens.entries.get(&k).and_then(|bucket| {
                bucket
                    .iter()
                    .find(|e| {
                        e.profile_id == self.profile_id
                            && arc_eq(&e.global_env, &self.scan_global_env)
                            && arc_eq(&e.screen_dep, dep)
                            && e.candidate == *cand
                    })
                    .map(|e| e.row.clone())
            })
        })();
        if hit.is_some() {
            self.combat_screen_hits.fetch_add(1, Ordering::Relaxed);
        } else {
            self.combat_screen_misses.fetch_add(1, Ordering::Relaxed);
        }
        hit
    }

    pub(super) fn put_combat_screen(
        &self,
        cand: &RankingCandidate,
        dep: Arc<CombatScreenDep>,
        optimize_owned_gear: bool,
        use_bank_stock: bool,
        preview_locked: bool,
        row: SkillRankingRow,
    ) {
        let k = CombatScreenKey {
            skill_id: cand.skill_id.clone(),
            target_id: cand.target_id.clone(),
            optimize_owned_gear,
            use_bank_stock,
            preview_locked: preview_locked && !cand.requirement_status.is_unlocked(),
        };
        let mut pending = match self.pending_screens.lock() {
            Ok(g) => g,
            Err(e) => {
                self.pending_screens.clear_poison();
                e.into_inner()
            }
        };
        if pending.len() == COMBAT_SCREEN_LIMIT {
            pending.pop_front();
        }
        pending.push_back(PendingCombatScreen {
            key: k,
            dep,
            candidate: cand.clone(),
            row,
        });
    }

    pub(super) fn get_auto_equip_combat(
        &self,
        target: &CombatTarget,
        goal: AutoEquipGoal,
        use_bank_stock: bool,
    ) -> Option<Option<AutoEquipResult>> {
        let aux = self.aux.read().ok()?;
        if !aux
            .owner
            .as_ref()
            .is_some_and(|o| o.matches(&self.aux_owner))
        {
            return None;
        }
        aux.auto_equip_combat
            .get(&(target.clone(), goal, use_bank_stock))
            .cloned()
    }

    pub(super) fn put_auto_equip_combat(
        &self,
        target: CombatTarget,
        goal: AutoEquipGoal,
        use_bank_stock: bool,
        res: Option<AutoEquipResult>,
    ) {
        let mut pending = match self.pending_aux.lock() {
            Ok(g) => g,
            Err(e) => {
                self.pending_aux.clear_poison();
                e.into_inner()
            }
        };
        pending
            .auto_equip_combat
            .insert((target, goal, use_bank_stock), res);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn evaluate(
        &self,
        catalog: &GameCatalog,
        scan_profile: &PlayerProfile,
        cand: &RankingCandidate,
        objective: ObjectiveMetric,
        use_schedule: bool,
        eval_schedule: &AfkSchedule,
        options: RankingSimOptions,
        owned: Option<&(SkillLoadout, usize)>,
        token: &SimJobToken,
        simulate: impl FnOnce() -> Result<(SkillRankingRow, bool), SimError>,
    ) -> Result<SkillRankingRow, SimError> {
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }
        let key = Key::new(cand, objective, use_schedule, options, owned);
        let direct_dep = try_build_direct_skill_dep(
            catalog,
            scan_profile,
            cand,
            options,
            use_schedule,
            eval_schedule,
            owned,
        );
        let is_combat = matches!(cand.target, crate::chain::ChainTarget::Combat(_));
        if let Some(row) = self.lookup_row(&key, direct_dep.as_ref()) {
            if is_combat {
                self.combat_deep_hits.fetch_add(1, Ordering::Relaxed);
            } else {
                self.non_combat_hits.fetch_add(1, Ordering::Relaxed);
            }
            return Ok(row);
        }
        if is_combat {
            self.combat_deep_misses.fetch_add(1, Ordering::Relaxed);
        } else {
            self.non_combat_misses.fetch_add(1, Ordering::Relaxed);
        }

        let (row, bank_independent) = simulate()?;
        // Schedule evaluation can return a partial row after a failed projection.
        if !key.options.schedule_aware || row.afk_xp_per_day.is_some() {
            let dep = match direct_dep {
                Some(d) => InMemRowDep::DirectSkill(Box::new(d)),
                None => InMemRowDep::EffectiveProfile(Arc::clone(&self.scan_eff)),
            };
            let entry = PendingRow {
                dep,
                key,
                row: row.clone(),
                bank_independent,
            };
            let mut pending = match self.pending_rows.lock() {
                Ok(g) => g,
                Err(e) => {
                    self.pending_rows.clear_poison();
                    e.into_inner()
                }
            };
            if pending.len() == LIMIT {
                pending.pop_front();
            }
            pending.push_back(entry);
        }
        Ok(row)
    }

    pub(super) fn publish(self, token: &SimJobToken) -> Result<(), SimError> {
        if token.is_cancelled() {
            return Err(SimError::Cancelled);
        }
        let stats = self.stats();
        let pending_rows = self
            .pending_rows
            .into_inner()
            .unwrap_or_else(|e| e.into_inner());
        let pending_screens = self
            .pending_screens
            .into_inner()
            .unwrap_or_else(|e| e.into_inner());
        let pending_aux = self
            .pending_aux
            .into_inner()
            .unwrap_or_else(|e| e.into_inner());
        let has_new_persisted_data = !pending_rows.is_empty() || !pending_screens.is_empty();

        // Serialize publication + disk write against `clear()`, `clear_profile()`, and
        // `clear_all_persisted()` under the single cross-generation `fs_lock`.
        let _fs_guard = match self.fs_lock.lock() {
            Ok(g) => g,
            Err(e) => {
                self.fs_lock.clear_poison();
                e.into_inner()
            }
        };

        // Reject detached generations OR profiles cleared/deleted while this scan was running.
        {
            let mut root = match self.root.lock() {
                Ok(g) => g,
                Err(e) => {
                    self.root.clear_poison();
                    e.into_inner()
                }
            };
            if root.generation != self.generation || self.invalidated.load(Ordering::Acquire) {
                return Ok(());
            }
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            root.last_stats = stats;
        }

        if has_new_persisted_data {
            let mut store = match self.store.write() {
                Ok(g) => g,
                Err(e) => {
                    self.store.clear_poison();
                    let mut g = e.into_inner();
                    g.rows = Rows::default();
                    g.combat_screens = CombatScreens::default();
                    g
                }
            };
            if token.is_cancelled() {
                return Err(SimError::Cancelled);
            }
            for pr in pending_rows {
                store.rows.insert(Entry {
                    profile_id: self.profile_id.clone(),
                    global_env: Arc::clone(&self.scan_global_env),
                    dep: pr.dep,
                    key: pr.key,
                    row: pr.row,
                    bank_independent: pr.bank_independent,
                    same_raw_profile: Some((
                        Arc::clone(&self.raw_profile_key.0),
                        Arc::clone(&self.raw_profile_key.1),
                    )),
                });
            }
            for ps in pending_screens {
                store.combat_screens.insert(
                    ps.key,
                    CombatScreenEntry {
                        profile_id: self.profile_id.clone(),
                        global_env: Arc::clone(&self.scan_global_env),
                        screen_dep: ps.dep,
                        candidate: ps.candidate,
                        row: ps.row,
                    },
                );
            }
        }

        {
            let mut aux = match self.aux.write() {
                Ok(g) => g,
                Err(e) => {
                    self.aux.clear_poison();
                    let mut g = e.into_inner();
                    *g = AuxCaches::default();
                    g
                }
            };
            if aux
                .owner
                .as_ref()
                .is_some_and(|o| o.matches(&self.aux_owner))
            {
                for (k, v) in pending_aux.owned_skill_loadouts {
                    aux.owned_skill_loadouts.entry(k).or_insert(v);
                }
                for (k, v) in pending_aux.combat_presets {
                    aux.combat_presets.entry(k).or_insert(v);
                }
                for (k, v) in pending_aux.auto_equip_combat {
                    aux.auto_equip_combat.entry(k).or_insert(v);
                }
            }
        }

        if has_new_persisted_data
            && let Some(ref cfg) = self.persistence
            && !self.profile_id.is_empty()
            && !token.is_cancelled()
        {
            let (exported_rows, exported_screens) = {
                let store = match self.store.read() {
                    Ok(g) => g,
                    Err(e) => {
                        self.store.clear_poison();
                        e.into_inner()
                    }
                };
                (
                    store.rows.export_profile(&self.profile_id),
                    store.combat_screens.export_profile(&self.profile_id),
                )
            };
            let _ = save_profile_snapshot(cfg, &self.profile_id, exported_rows, exported_screens);
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::SimRunner;
    use mi2_data::{ItemQty, MiningRecipe};
    const MINING: &str = "MelvorBase:Mining";
    const XP: ObjectiveMetric = ObjectiveMetric::EffectiveTargetXpPerHr;

    fn fixture() -> SimRunner {
        let mut catalog = GameCatalog::default();
        let id = "MelvorBase:Ore";
        catalog.mining_recipes.insert(
            id.into(),
            MiningRecipe {
                id: id.into(),
                display_name: "Mine ore".into(),
                icon: "ore.png".into(),
                category: None,
                subcategory: None,
                base_experience: 1.0,
                base_interval: 360_000.0,
                base_product_chance: 1.0,
                product: ItemQty {
                    item_id: id.into(),
                    quantity: 1,
                },
                random_products_per_hit: Vec::new(),
                bar_item: None,
                stone_item: None,
                essence_item: None,
                requirements: Vec::new(),
                display_requirements: Vec::new(),
            },
        );
        SimRunner::new(Arc::new(catalog), PlayerProfile::default())
    }

    fn options() -> RankingSimOptions {
        RankingSimOptions {
            trials: 4,
            steady_state_hours: 1.0,
            ..Default::default()
        }
    }

    fn rank(
        runner: &SimRunner,
        profile: &PlayerProfile,
        skill: Option<&str>,
        options: RankingSimOptions,
    ) -> Vec<SkillRankingRow> {
        runner
            .rank_skill_methods_with_progress(
                profile,
                skill,
                XP,
                options,
                skill.is_some(),
                &SimJobToken::new(),
                |_| {},
                |_, _, _| {},
            )
            .unwrap()
    }

    #[test]
    fn cross_filter_reuse_matches_fresh_serialized_scans() {
        let prewarm = fixture();
        let mut profile = PlayerProfile::default();
        let foreground = SimRunner::with_shared_cache(
            prewarm.catalog.clone(),
            prewarm.cache.clone(),
            profile.clone(),
        );
        let all = rank(&prewarm, &profile, None, options());
        assert_eq!(all.len(), 1);
        let candidate = prewarm
            .enumerate_ranking_candidates(&profile, Some(MINING), false, false)
            .remove(0);
        let sched = AfkSchedule::Continuous;
        let scan =
            foreground
                .cache
                .rankings
                .scan(&foreground.catalog, &profile, &profile, false, &sched);
        let key = |options: RankingSimOptions| {
            Key::new(&candidate, XP, options.schedule_aware, options, None)
        };
        let direct = |p: &PlayerProfile, opts: RankingSimOptions| {
            try_build_direct_skill_dep(
                &foreground.catalog,
                p,
                &candidate,
                opts,
                opts.schedule_aware,
                &sched,
                None,
            )
        };
        assert!(
            scan.lookup_row(
                &key(RankingSimOptions {
                    trials: 1,
                    steady_state_hours: 0.5,
                    preview_locked: true,
                    include_craft_ups: false,
                    ..options()
                }),
                direct(&profile, options()).as_ref(),
            )
            .is_some()
        );
        let compare = |profile: &PlayerProfile, opts| {
            let warm = rank(&foreground, profile, Some(MINING), opts);
            let cold = rank(&fixture(), profile, Some(MINING), opts);
            assert_eq!(
                serde_json::to_vec(&warm).unwrap(),
                serde_json::to_vec(&cold).unwrap()
            );
        };
        compare(&profile, options());
        for opts in [
            RankingSimOptions {
                trials: 5,
                ..options()
            },
            RankingSimOptions {
                steady_state_hours: 2.0,
                ..options()
            },
            RankingSimOptions {
                dynamic_leveling: false,
                ..options()
            },
            RankingSimOptions {
                optimize_owned_gear: false,
                ..options()
            },
            RankingSimOptions {
                schedule_aware: true,
                ..options()
            },
        ] {
            compare(&profile, options());
            assert!(
                scan.lookup_row(&key(options()), direct(&profile, options()).as_ref())
                    .is_some()
            );
            assert!(
                scan.lookup_row(&key(opts), direct(&profile, opts).as_ref())
                    .is_none()
            );
            compare(&profile, opts);
        }
        // Bank-independent Mining row matches serialized output identically across use_bank_stock.
        compare(
            &profile,
            RankingSimOptions {
                use_bank_stock: false,
                ..options()
            },
        );
        // Changing an unrelated bank item preserves DirectSkill Mining hit while keeping parity!
        profile.owned_pool.set_bank_quantity("Ore", 10);
        compare(&profile, options());
        assert_eq!(
            foreground.cache.rankings.last_scan_stats().non_combat_hits,
            1
        );

        // Changing Mining's own toolbelt MUST invalidate and re-sim with exact parity!
        profile
            .skill_loadouts
            .entry(MINING.into())
            .or_default()
            .toolbelt
            .insert("Tool".into(), "Pick".into());
        assert!(
            foreground
                .cache
                .rankings
                .scan(&foreground.catalog, &profile, &profile, false, &sched)
                .lookup_row(&key(options()), direct(&profile, options()).as_ref())
                .is_none()
        );
        compare(&profile, options());
        assert_eq!(
            foreground
                .cache
                .rankings
                .last_scan_stats()
                .non_combat_misses,
            1
        );
    }

    #[test]
    fn exact_owned_gear_and_candidate_even_for_identical_ids() {
        let runner = fixture();
        let profile = PlayerProfile::default();
        let cand = runner
            .enumerate_ranking_candidates(&profile, Some(MINING), false, false)
            .remove(0);
        let key = |gear| Key::new(&cand, XP, false, options(), Some(&gear));
        let gear = SkillLoadout::default();
        let original = key((gear.clone(), 1));
        assert!(original != key((gear.clone(), 2)));
        let mut changed = gear.clone();
        changed.equipment.insert("Head".into(), "Hat".into());
        assert!(original != key((changed, 1)));
        let mut renamed = key((gear.clone(), 1));
        renamed.candidate.display_name.push('!');
        assert!(original != renamed);
        assert!(
            original
                != Key::new(
                    &cand,
                    ObjectiveMetric::TrueNetGpPerHr,
                    false,
                    options(),
                    Some(&(gear, 1))
                )
        );
    }

    #[test]
    fn cancelled_or_detached_scans_do_not_publish_and_fifo_is_bounded() {
        let runner = fixture();
        let profile = PlayerProfile::default();
        let cache = &runner.cache.rankings;
        let sched = AfkSchedule::Continuous;
        let scan = || cache.scan(&runner.catalog, &profile, &profile, false, &sched);
        let cand = runner
            .enumerate_ranking_candidates(&profile, Some(MINING), false, false)
            .remove(0);
        let key = || Key::new(&cand, XP, false, options(), None);
        let direct = try_build_direct_skill_dep(
            &runner.catalog,
            &profile,
            &cand,
            options(),
            false,
            &sched,
            None,
        );
        let row = rank(&runner, &profile, Some(MINING), options()).remove(0);
        assert!(scan().lookup_row(&key(), direct.as_ref()).is_some());
        let cancelled = SimJobToken::new();
        cancelled.cancel();
        assert!(matches!(
            scan().evaluate(
                &runner.catalog,
                &profile,
                &cand,
                XP,
                false,
                &sched,
                options(),
                None,
                &cancelled,
                || unreachable!()
            ),
            Err(SimError::Cancelled)
        ));
        let other = fixture();
        assert!(
            cache
                .scan(&other.catalog, &profile, &profile, false, &sched)
                .lookup_row(&key(), direct.as_ref())
                .is_none()
        );
        // Interrupt after the real row was streamed but before the final result.
        for cancel in [true, false] {
            let token = SimJobToken::new();
            let result = runner.rank_skill_methods_with_config(
                &profile,
                Some(MINING),
                XP,
                options(),
                &token,
                |_| {
                    if cancel {
                        token.cancel();
                    } else {
                        runner.cache.clear();
                    }
                },
            );
            assert_eq!(matches!(result, Err(SimError::Cancelled)), cancel);
            assert!(scan().lookup_row(&key(), direct.as_ref()).is_none());
        }
        let env = Arc::new(GlobalGameplayEnv::from_profile(&runner.catalog, &profile));
        let eff = Arc::new(EffectiveProfileState::from_scan_profile(&profile, None));
        let mut rows = Rows::default();
        let make_entry = |pid: &str, k: Key| Entry {
            profile_id: pid.into(),
            global_env: Arc::clone(&env),
            dep: InMemRowDep::EffectiveProfile(Arc::clone(&eff)),
            key: k,
            row: row.clone(),
            bank_independent: false,
            same_raw_profile: None,
        };
        rows.insert(make_entry("", key()));
        rows.insert(make_entry("", key()));
        assert_eq!(rows.fifo.len(), 1);
        let mut other = key();
        other.owned = Some((SkillLoadout::default(), 1));
        rows.insert(make_entry("", other));
        assert_eq!(rows.entries[&cand.target_id].len(), 2);
        for i in 0..LIMIT - 1 {
            let mut next = key();
            next.candidate.target_id = i.to_string();
            rows.insert(make_entry("", next));
        }
        assert_eq!(rows.entries[&cand.target_id].len(), 1);
        assert!(rows.entries[&cand.target_id][0].key.owned.is_some());
        let mut next = key();
        next.candidate.target_id = "New".into();
        rows.insert(make_entry("", next));
        assert_eq!(rows.entries.len(), LIMIT);
        assert!(!rows.entries.contains_key(&cand.target_id));

        // Alternating-profile FIFO age preservation (Astra Bug #10):
        // Insert A:X, B:Y, B:X, remove A -> surviving FIFO order MUST remain [Y, X], NOT [X, Y].
        let mut alt = Rows::default();
        let kx = {
            let mut k = key();
            k.candidate.target_id = "X".into();
            k
        };
        let ky = {
            let mut k = key();
            k.candidate.target_id = "Y".into();
            k
        };
        alt.insert(make_entry("A", kx.clone()));
        alt.insert(make_entry("B", ky.clone()));
        alt.insert(make_entry("B", kx.clone()));
        alt.remove_profile("A");
        assert_eq!(
            alt.fifo.iter().map(String::as_str).collect::<Vec<_>>(),
            vec!["Y", "X"]
        );
    }

    #[test]
    fn clear_profile_epoch_prevents_in_flight_scan_resurrection_and_preserves_prefix_siblings() {
        let dir = tempfile::tempdir().unwrap();
        let runner = fixture();
        let cache = RankingCache::with_persistence(dir.path().to_path_buf(), "tag-1".into());
        let hero = PlayerProfile {
            id: "hero".into(),
            ..Default::default()
        };
        let second_hero = PlayerProfile {
            id: "second_hero".into(),
            ..Default::default()
        };
        let sched = AfkSchedule::Continuous;
        let cand = runner
            .enumerate_ranking_candidates(&hero, Some(MINING), false, false)
            .remove(0);

        // Save both `hero` and `second_hero` snapshots.
        for p in [&hero, &second_hero] {
            let scan = cache.scan(&runner.catalog, p, p, false, &sched);
            let _ = scan
                .evaluate(
                    &runner.catalog,
                    p,
                    &cand,
                    XP,
                    false,
                    &sched,
                    options(),
                    None,
                    &SimJobToken::new(),
                    || Ok((rank(&runner, p, Some(MINING), options()).remove(0), false)),
                )
                .unwrap();
            scan.publish(&SimJobToken::new()).unwrap();
        }

        // Start a scan for `hero` with a genuine MISS (different trials -> non-empty pending_rows),
        // then delete `hero` BEFORE the scan publishes!
        let miss_opts = RankingSimOptions {
            trials: 6,
            ..options()
        };
        let in_flight = cache.scan(&runner.catalog, &hero, &hero, false, &sched);
        let _ = in_flight
            .evaluate(
                &runner.catalog,
                &hero,
                &cand,
                XP,
                false,
                &sched,
                miss_opts,
                None,
                &SimJobToken::new(),
                || {
                    Ok((
                        rank(&runner, &hero, Some(MINING), miss_opts).remove(0),
                        false,
                    ))
                },
            )
            .unwrap();
        assert_eq!(
            in_flight.stats().non_combat_misses,
            1,
            "in-flight scan must have a genuine pending row before clear_profile"
        );
        cache.clear_profile("hero");
        // Publishing the stale in-flight scan MUST NOT resurrect `hero` in memory or on disk!
        in_flight.publish(&SimJobToken::new()).unwrap();

        let files: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            !files
                .iter()
                .any(|f| persist::parse_snapshot_profile_id(f) == Some("hero")),
            "stale scan resurrected deleted `hero` snapshot: {files:?}"
        );
        assert!(
            files
                .iter()
                .any(|f| persist::parse_snapshot_profile_id(f) == Some("second_hero")),
            "deleting `hero` must NOT delete `second_hero`: {files:?}"
        );
    }

    #[test]
    fn oversized_snapshot_evicts_oldest_entries_instead_of_abandoning_save() {
        let dir = tempfile::tempdir().unwrap();
        let runner = fixture();
        // Force a tight byte budget that can fit 1-2 rows but not 25 rows.
        let cache = RankingCache::with_persistence_max_bytes(
            dir.path().to_path_buf(),
            "tag-1".into(),
            6000,
        );
        let hero = PlayerProfile {
            id: "bounded".into(),
            ..Default::default()
        };
        let sched = AfkSchedule::Continuous;
        let base_cand = runner
            .enumerate_ranking_candidates(&hero, Some(MINING), false, false)
            .remove(0);
        let base_row = rank(&runner, &hero, Some(MINING), options()).remove(0);

        let scan = cache.scan(&runner.catalog, &hero, &hero, false, &sched);
        for i in 0..25 {
            let mut c = base_cand.clone();
            c.target_id = format!("MelvorBase:Ore_{i}");
            let mut r = base_row.clone();
            r.target_id = c.target_id.clone();
            let _ = scan
                .evaluate(
                    &runner.catalog,
                    &hero,
                    &c,
                    XP,
                    false,
                    &sched,
                    options(),
                    None,
                    &SimJobToken::new(),
                    || Ok((r, false)),
                )
                .unwrap();
        }
        scan.publish(&SimJobToken::new()).unwrap();

        let snap = persist::load_profile_snapshot(
            &PersistenceConfig {
                dir: dir.path().to_path_buf(),
                catalog_tag: "tag-1".into(),
                max_file_bytes: 6000,
            },
            "bounded",
        )
        .expect("oversized snapshot should evict oldest entries and still save within budget");
        assert!(!snap.rows.is_empty() && snap.rows.len() < 25);
        // Newest entry (Ore_24) must survive eviction!
        assert_eq!(
            snap.rows.last().unwrap().key.candidate.target_id,
            "MelvorBase:Ore_24"
        );
    }

    #[test]
    fn ranking_cache_recovers_from_poisoned_locks_on_clear_and_scan() {
        let cache = RankingCache::default();
        let catalog = Arc::new(GameCatalog::default());
        let profile = PlayerProfile::default();
        let sched = AfkSchedule::Continuous;

        let initial_scan = cache.scan(&catalog, &profile, &profile, false, &sched);
        let store_ref = Arc::clone(&initial_scan.store);
        let aux_ref = Arc::clone(&initial_scan.aux);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = store_ref.write().unwrap();
            panic!("poison store");
        }));
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = aux_ref.write().unwrap();
            panic!("poison aux");
        }));
        assert!(initial_scan.publish(&SimJobToken::new()).is_ok());

        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _g = cache.root.lock().unwrap();
            panic!("poison root");
        }));
        cache.clear();
        let fresh_scan = cache.scan(&catalog, &profile, &profile, false, &sched);
        assert!(fresh_scan.publish(&SimJobToken::new()).is_ok());
    }
}
