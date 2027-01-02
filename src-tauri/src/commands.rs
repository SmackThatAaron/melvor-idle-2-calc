use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use mi2_data::availability::Tier1FilterStats;
use mi2_data::profile::{
    AfkSchedule, PlayerProfile, ProfileSummary, clone_profile as store_clone_profile,
    delete_profile as store_delete_profile, list_profiles as store_list_profiles,
    load_profile as store_load_profile, save_profile_atomic,
};
use mi2_data::{GameCatalog, SchemaWarning, load_catalog};
use mi2_pck::pck::{GameFingerprint, PckArchive};
use mi2_pck::steam::{MelvorInstall, SteamPlatform, detect_melvor_install};
use mi2_pck::{PckError, extract_game_bundle};
use mi2_save::{DiscoveredSave, discover_local_saves as scan_local_saves, import_save_file};
use mi2_sim::chain::{ChainRequest, ChainSimulationReport};
use mi2_sim::combat::MicroBracketCache;
use mi2_sim::mastery::{
    MasteryRushReport, MasteryRushRequest,
    plan_mastery_rush_with_progress as sim_plan_mastery_rush_with_progress,
};
use mi2_sim::optimizer::{AutoEquipGoal, AutoEquipResult, AutoEquipTarget};
use mi2_sim::planner::{PlannerReport, PlannerRequest};
use mi2_sim::quests::{
    QuestProgressionReport, QuestProgressionRequest,
    plan_quest_progression as sim_plan_quest_progression,
};
use mi2_sim::runner::{
    AlternativePreview, CombatLabReport, CombatLabRequest, SimError, SimJobToken, SimRunner,
    SkillRankingRow, UpgradeRoiReport, UpgradeRoiRequest,
};
use mi2_sim::schedule::AfkScheduleReport;
use mi2_sim::seeds::{
    SeedCatalogEntry, SeedFinderReport, SeedFinderRequest,
    list_farming_seeds as sim_list_farming_seeds, plan_seed_finder as sim_plan_seed_finder,
};
use mi2_sim::thieving_advisor::{ThievingSafetyAdvisory, evaluate_thieving_advisory};
use serde::{Deserialize, Serialize};
use tempfile::Builder as TempFileBuilder;

use crate::catalog_dto::{CatalogIndexDto, build_catalog_index};
use crate::icon_protocol::is_safe_resolved_icon_url;
use crate::jobs::{
    CancelSimDto, JobCoordinator, JobStartedDto, RankingRequest, SimChannel, SimEventSink,
    StartedJob, TauriEventSink,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SteamInstallDto {
    pub root_dir: String,
    pub binary_path: String,
    pub platform: SteamPlatform,
    pub fingerprint: Option<GameFingerprint>,
}

impl SteamInstallDto {
    fn from_install(install: &MelvorInstall, fingerprint: Option<GameFingerprint>) -> Self {
        Self {
            root_dir: install.root_dir.to_string_lossy().into_owned(),
            binary_path: install.binary_path.to_string_lossy().into_owned(),
            platform: install.platform,
            fingerprint,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncStatusDto {
    pub synced: bool,
    pub patch_updated: bool,
    pub install: Option<SteamInstallDto>,
    pub fingerprint: Option<GameFingerprint>,
    pub cache_dir: String,
    pub icons_cached: usize,
    pub item_count: usize,
    pub skill_count: usize,
    pub enemy_count: usize,
    pub dungeon_count: usize,
    pub unmodeled_schema_warnings: Vec<SchemaWarning>,
    pub tier1_stats: Option<Tier1FilterStats>,
    pub synced_at_epoch_ms: Option<u64>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SaveImportDto {
    pub profile: PlayerProfile,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutoEquipRequest {
    pub profile: PlayerProfile,
    pub target: AutoEquipTarget,
    #[serde(default)]
    pub goal: AutoEquipGoal,
    #[serde(default)]
    pub include_consumables: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AfkScheduleOptimizeRequest {
    pub chain_request: ChainRequest,
    #[serde(default)]
    pub schedule: Option<AfkSchedule>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct AppSettings {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    custom_steam_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_fingerprint: Option<GameFingerprint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_synced_at_epoch_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub cache_dir: PathBuf,
    pub profiles_dir: PathBuf,
    pub settings_path: PathBuf,
}

impl AppPaths {
    pub fn icons_dir(&self) -> PathBuf {
        self.cache_dir.join("icons")
    }

    pub fn sim_cache_dir(&self) -> PathBuf {
        self.cache_dir.join("sim_cache")
    }

    pub fn platform_default() -> Result<Self, String> {
        let cache_dir = dirs::cache_dir()
            .ok_or_else(|| "could not resolve platform cache directory".to_string())?
            .join("melvor-idle-2-calc");
        let profiles_dir = mi2_data::profile::default_profiles_dir().map_err(|e| e.to_string())?;
        let settings_path = dirs::config_dir()
            .or_else(dirs::data_dir)
            .ok_or_else(|| "could not resolve platform config directory".to_string())?
            .join("melvor-idle-2-calc")
            .join("settings.json");
        Ok(Self {
            cache_dir,
            profiles_dir,
            settings_path,
        })
    }
}

type CatalogSnapshot = (Arc<GameCatalog>, Arc<MicroBracketCache>);

const MAX_SIM_CACHE_BUCKET_BYTES: usize = 32 * 1024 * 1024;
const MAX_SETTINGS_FILE_BYTES: usize = 1024 * 1024;

struct SyncedCatalogState {
    catalog: Option<CatalogSnapshot>,
    sync_status: SyncStatusDto,
}

fn rewrite_icon_str(icon_manifest: &std::collections::HashMap<String, PathBuf>, icon: &mut String) {
    if let Some(url) = crate::icon_protocol::resolve_icon_url(icon_manifest, icon) {
        *icon = url;
    } else if !is_safe_resolved_icon_url(icon) {
        icon.clear();
    }
}

fn rewrite_icon_opt(
    icon_manifest: &std::collections::HashMap<String, PathBuf>,
    icon: &mut Option<String>,
) {
    if let Some(raw) = icon.take() {
        if let Some(url) = crate::icon_protocol::resolve_icon_url(icon_manifest, &raw) {
            *icon = Some(url);
        } else if is_safe_resolved_icon_url(&raw) {
            *icon = Some(raw);
        }
    }
}

fn rewrite_mastery_rush_icons(
    icon_manifest: &std::collections::HashMap<String, PathBuf>,
    rep: &mut MasteryRushReport,
) {
    let resolve_thiev_icons = |adv: &mut ThievingSafetyAdvisory| {
        for sug in &mut adv.suggestions {
            rewrite_icon_opt(icon_manifest, &mut sug.icon);
        }
    };
    for row in rep
        .recommended_steps
        .iter_mut()
        .chain(rep.all_tasks.iter_mut())
    {
        rewrite_icon_opt(icon_manifest, &mut row.best_activity_icon);
        for input in row
            .bank_inputs
            .iter_mut()
            .chain(row.carryover_inputs.iter_mut())
        {
            rewrite_icon_str(icon_manifest, &mut input.icon);
        }
        for prep in &mut row.prep_steps {
            rewrite_icon_str(icon_manifest, &mut prep.icon);
        }
        if let Some(adv) = row.thieving_advisory.as_mut() {
            resolve_thiev_icons(adv);
        }
    }
}

/// Lock-free progress event throttle ensuring high-throughput Rayon loops emit UI progress
/// updates at most once per `min_interval_ms` (always forwarding `done == 0` and completion).
#[derive(Debug)]
struct ProgressThrottle {
    start: Instant,
    last_emit_ms: AtomicU64,
    min_interval_ms: u64,
}

impl ProgressThrottle {
    fn new(min_interval_ms: u64) -> Self {
        Self {
            start: Instant::now(),
            last_emit_ms: AtomicU64::new(u64::MAX),
            min_interval_ms,
        }
    }

    fn should_emit_throttled(&self, is_final: bool) -> bool {
        let now_ms = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        if is_final {
            self.last_emit_ms.store(now_ms, Ordering::Relaxed);
            return true;
        }
        loop {
            let prev = self.last_emit_ms.load(Ordering::Relaxed);
            if prev != u64::MAX && now_ms.saturating_sub(prev) < self.min_interval_ms {
                return false;
            }
            if self
                .last_emit_ms
                .compare_exchange_weak(prev, now_ms, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                return true;
            }
        }
    }

    fn should_emit(&self, done: usize, total: usize) -> bool {
        if done == 0 || (total > 0 && done >= total) {
            let now_ms = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
            self.last_emit_ms.store(now_ms, Ordering::Relaxed);
            return true;
        }
        let now_ms = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        loop {
            let prev = self.last_emit_ms.load(Ordering::Relaxed);
            if prev != u64::MAX && now_ms.saturating_sub(prev) < self.min_interval_ms {
                return false;
            }
            if self
                .last_emit_ms
                .compare_exchange_weak(prev, now_ms, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                return true;
            }
        }
    }
}

fn build_background_pool() -> Arc<rayon::ThreadPool> {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    let bg_threads = if cores >= 4 { (cores / 2).max(1) } else { 1 };
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(bg_threads)
        .stack_size(crate::WORKER_STACK_SIZE)
        .thread_name(|i| format!("mi2-rayon-bg-{i}"))
        .build()
        .expect("failed to build background Rayon thread pool");
    Arc::new(pool)
}

pub struct AppState {
    paths: AppPaths,
    sync_mutex: Mutex<()>,
    sync_emit_lock: Mutex<()>,
    profile_mutex: Mutex<()>,
    // Startup can read independent JSON buckets together. Writes and cache clears stay exclusive.
    sim_cache_lock: RwLock<()>,
    synced_state: RwLock<SyncedCatalogState>,
    settings: RwLock<AppSettings>,
    jobs: Arc<JobCoordinator>,
    bg_pool: Arc<rayon::ThreadPool>,
}

impl AppState {
    pub fn new(paths: AppPaths) -> Self {
        let settings = load_settings(&paths.settings_path);
        let initial_status = SyncStatusDto {
            cache_dir: paths.cache_dir.to_string_lossy().into_owned(),
            fingerprint: settings.last_fingerprint.clone(),
            synced_at_epoch_ms: settings.last_synced_at_epoch_ms,
            message: "Not synced yet".to_string(),
            ..SyncStatusDto::default()
        };

        Self {
            paths,
            sync_mutex: Mutex::new(()),
            sync_emit_lock: Mutex::new(()),
            profile_mutex: Mutex::new(()),
            sim_cache_lock: RwLock::new(()),
            synced_state: RwLock::new(SyncedCatalogState {
                catalog: None,
                sync_status: initial_status,
            }),
            settings: RwLock::new(settings),
            jobs: Arc::new(JobCoordinator::new()),
            bg_pool: build_background_pool(),
        }
    }

    pub fn with_catalog(paths: AppPaths, catalog: Arc<GameCatalog>) -> Self {
        let state = Self::new(paths);
        let status = SyncStatusDto {
            synced: true,
            patch_updated: false,
            install: None,
            fingerprint: None,
            cache_dir: state.paths.cache_dir.to_string_lossy().into_owned(),
            icons_cached: catalog.icon_manifest.len(),
            item_count: catalog.items.len(),
            skill_count: catalog.skills.len(),
            enemy_count: catalog.enemies.len(),
            dungeon_count: catalog.dungeons.len(),
            unmodeled_schema_warnings: catalog.unmodeled_schema_warnings.clone(),
            tier1_stats: Some(catalog.tier1_stats.clone()),
            synced_at_epoch_ms: Some(now_epoch_ms()),
            message: "Loaded in-memory catalog".to_string(),
        };
        {
            let mut guard = state
                .synced_state
                .write()
                .unwrap_or_else(|e| e.into_inner());
            guard.catalog = Some((catalog, Arc::new(MicroBracketCache::new())));
            guard.sync_status = status;
        }
        state
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    pub fn jobs(&self) -> &Arc<JobCoordinator> {
        &self.jobs
    }

    pub fn bg_pool(&self) -> &Arc<rayon::ThreadPool> {
        &self.bg_pool
    }

    pub fn catalog_snapshot(&self) -> Option<CatalogSnapshot> {
        let guard = self.synced_state.read().unwrap_or_else(|e| e.into_inner());
        guard
            .catalog
            .as_ref()
            .map(|(cat, cache)| (Arc::clone(cat), Arc::clone(cache)))
    }

    fn require_catalog(&self) -> Result<CatalogSnapshot, String> {
        self.catalog_snapshot().ok_or_else(|| {
            "Melvor Idle 2 game catalog is not loaded yet; run sync_steam_data first".to_string()
        })
    }

    pub fn detect_steam_install_core(
        &self,
        custom_path: Option<&str>,
    ) -> Result<Option<SteamInstallDto>, String> {
        let explicit = custom_path.map(str::trim).filter(|s| !s.is_empty());
        if let Some(dir) = explicit {
            let install = detect_melvor_install(Some(Path::new(dir))).map_err(|e| e.to_string())?;
            let fp = PckArchive::open(&install.binary_path)
                .and_then(|a| a.fingerprint())
                .ok();
            return Ok(Some(SteamInstallDto::from_install(&install, fp)));
        }

        // Check persisted custom Steam path first if valid.
        let saved_custom = self
            .settings
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .custom_steam_path
            .clone();
        if let Some(ref dir) = saved_custom
            && let Ok(install) = detect_melvor_install(Some(dir.as_path()))
        {
            let fp = PckArchive::open(&install.binary_path)
                .and_then(|a| a.fingerprint())
                .ok();
            return Ok(Some(SteamInstallDto::from_install(&install, fp)));
        }

        match detect_melvor_install(None) {
            Ok(install) => {
                let fp = PckArchive::open(&install.binary_path)
                    .and_then(|a| a.fingerprint())
                    .ok();
                Ok(Some(SteamInstallDto::from_install(&install, fp)))
            }
            Err(PckError::InstallNotFound(_)) => Ok(None),
            Err(err) => Err(err.to_string()),
        }
    }

    pub fn get_sync_status_core(&self) -> SyncStatusDto {
        self.synced_state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .sync_status
            .clone()
    }

    pub fn sync_steam_data_core(&self, custom_path: Option<&str>) -> Result<SyncStatusDto, String> {
        let _sync_guard = self.sync_mutex.lock().unwrap_or_else(|e| e.into_inner());
        self.sync_steam_data_locked(custom_path)
    }

    fn sync_steam_data_locked(&self, custom_path: Option<&str>) -> Result<SyncStatusDto, String> {
        let (install, updated_custom_path) = match custom_path {
            Some(raw) if raw.trim().is_empty() => {
                // Explicit empty string clears persisted custom override and falls back to auto-detect.
                let install = detect_melvor_install(None).map_err(|e| e.to_string())?;
                (install, Some(None))
            }
            Some(raw) => {
                let trimmed = PathBuf::from(raw.trim());
                let install =
                    detect_melvor_install(Some(trimmed.as_path())).map_err(|e| e.to_string())?;
                (install, Some(Some(trimmed)))
            }
            None => {
                let saved_custom = self
                    .settings
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .custom_steam_path
                    .clone();
                let install = saved_custom
                    .as_deref()
                    .and_then(|p| detect_melvor_install(Some(p)).ok())
                    .map_or_else(|| detect_melvor_install(None), Ok)
                    .map_err(|e| e.to_string())?;
                (install, None)
            }
        };

        let bundle =
            extract_game_bundle(&install, &self.paths.cache_dir).map_err(|e| e.to_string())?;
        let prev_fp = self
            .settings
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .last_fingerprint
            .clone();
        let patch_updated = prev_fp.as_ref().is_some_and(|fp| fp != &bundle.fingerprint);

        let catalog = load_catalog(&bundle).map_err(|e| e.to_string())?;
        let now_ms = now_epoch_ms();
        let warning_count = catalog.unmodeled_schema_warnings.len();
        let message = if patch_updated {
            if warning_count > 0 {
                format!(
                    "Detected Melvor Idle 2 patch update and re-synced ({warning_count} unmodeled schema warning(s))"
                )
            } else {
                "Detected Melvor Idle 2 patch update and re-synced cleanly".to_string()
            }
        } else if warning_count > 0 {
            format!("Synced Melvor Idle 2 data ({warning_count} unmodeled schema warning(s))")
        } else {
            "Synced Melvor Idle 2 data cleanly".to_string()
        };

        let status = SyncStatusDto {
            synced: true,
            patch_updated,
            install: Some(SteamInstallDto::from_install(
                &install,
                Some(bundle.fingerprint.clone()),
            )),
            fingerprint: Some(bundle.fingerprint.clone()),
            cache_dir: self.paths.cache_dir.to_string_lossy().into_owned(),
            icons_cached: bundle.icon_manifest.len(),
            item_count: catalog.items.len(),
            skill_count: catalog.skills.len(),
            enemy_count: catalog.enemies.len(),
            dungeon_count: catalog.dungeons.len(),
            unmodeled_schema_warnings: catalog.unmodeled_schema_warnings.clone(),
            tier1_stats: Some(catalog.tier1_stats.clone()),
            synced_at_epoch_ms: Some(now_ms),
            message,
        };

        // Cancel any in-flight simulations against the old catalog before swapping to the new patch,
        // and retire the previous cache under its filesystem lock so no old snapshot rename can
        // race the replacement cache's directory access.
        let _ = self.jobs.cancel(SimChannel::All);
        if let Some((_, old_cache)) = self.catalog_snapshot() {
            old_cache.retire_and_drain();
        }

        // Atomically swap (catalog, fresh micro-bracket cache, sync_status) under one lock so
        // readers never observe a mismatched catalog/cache/fingerprint triple, serialized with
        // startup `sync:status` event emission via `sync_emit_lock`.
        {
            let _emit_guard = self
                .sync_emit_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut guard = self.synced_state.write().unwrap_or_else(|e| e.into_inner());
            if let Some((_, old_cache)) = guard.catalog.as_ref() {
                old_cache.retire_and_drain();
            }
            let cache = MicroBracketCache::with_ranking_persistence(
                self.paths.sim_cache_dir(),
                bundle.fingerprint.cache_key(),
            );
            guard.catalog = Some((Arc::new(catalog), Arc::new(cache)));
            guard.sync_status = status.clone();
        }

        // Cancel again after swap to invalidate any request that grabbed the previous snapshot
        // between the first cancel and the write lock acquisition.
        let _ = self.jobs.cancel(SimChannel::All);

        {
            let mut settings = self.settings.write().unwrap_or_else(|e| e.into_inner());
            if let Some(new_custom) = updated_custom_path {
                settings.custom_steam_path = new_custom;
            }
            settings.last_fingerprint = Some(bundle.fingerprint);
            settings.last_synced_at_epoch_ms = Some(now_ms);
            let _ = save_settings_atomic(&self.paths.settings_path, &settings);
        }

        Ok(status)
    }

    /// Runs automatic Steam detection + patch freshness check on application startup without
    /// failing hard if Melvor Idle 2 is not installed in a default Steam location.
    pub fn initialize_on_startup(&self) -> SyncStatusDto {
        self.initialize_on_startup_with_path(None)
    }

    /// Runs startup sync against `custom_path` (or auto-detect when `None`) serialized under
    /// `self.sync_mutex`. If a concurrent manual sync already populated `self.catalog`, a
    /// startup failure never overwrites `self.sync_status` and returns the synced status.
    pub fn initialize_on_startup_with_path(&self, custom_path: Option<&str>) -> SyncStatusDto {
        let _sync_guard = self.sync_mutex.lock().unwrap_or_else(|e| e.into_inner());
        if custom_path.is_none() {
            let guard = self.synced_state.read().unwrap_or_else(|e| e.into_inner());
            if guard.catalog.is_some() {
                return guard.sync_status.clone();
            }
        }

        match self.sync_steam_data_locked(custom_path) {
            Ok(status) => status,
            Err(err) => {
                let _emit_guard = self
                    .sync_emit_lock
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let mut guard = self.synced_state.write().unwrap_or_else(|e| e.into_inner());
                if guard.catalog.is_some() {
                    return guard.sync_status.clone();
                }
                guard.sync_status.synced = false;
                guard.sync_status.patch_updated = false;
                guard.sync_status.message = err;
                guard.sync_status.clone()
            }
        }
    }

    /// Atomically persists a startup panic failure into `synced_state` when no catalog is loaded.
    /// If a concurrent manual sync already populated `catalog`, leaves `sync_status` intact.
    pub fn record_startup_sync_panic(&self, reason: &str) -> SyncStatusDto {
        let _emit_guard = self
            .sync_emit_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut guard = self.synced_state.write().unwrap_or_else(|e| e.into_inner());
        if guard.catalog.is_some() {
            return guard.sync_status.clone();
        }
        guard.sync_status.synced = false;
        guard.sync_status.patch_updated = false;
        guard.sync_status.message = format!("Startup Steam sync failed unexpectedly: {reason}");
        guard.sync_status.clone()
    }

    /// Reads the latest `SyncStatusDto` and invokes `emit` while holding `sync_emit_lock`,
    /// guaranteeing a delayed startup `sync:status` emission cannot emit a stale `synced: false`
    /// snapshot after a newer manual `sync_steam_data` has swapped in a synced catalog.
    pub fn emit_latest_sync_status<F>(&self, emit: F) -> SyncStatusDto
    where
        F: FnOnce(&SyncStatusDto),
    {
        let _emit_guard = self
            .sync_emit_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let latest = self.get_sync_status_core();
        emit(&latest);
        latest
    }

    pub fn get_catalog_index_core(&self) -> Result<CatalogIndexDto, String> {
        let (catalog, fingerprint) = {
            let guard = self.synced_state.read().unwrap_or_else(|e| e.into_inner());
            let (cat, _) = guard.catalog.as_ref().ok_or_else(|| {
                "Melvor Idle 2 game catalog is not loaded yet; run sync_steam_data first"
                    .to_string()
            })?;
            (Arc::clone(cat), guard.sync_status.fingerprint.clone())
        };
        Ok(build_catalog_index(&catalog, fingerprint))
    }

    pub fn list_profiles_core(&self) -> Result<Vec<ProfileSummary>, String> {
        store_list_profiles(&self.paths.profiles_dir).map_err(|e| e.to_string())
    }

    pub fn load_profile_core(&self, profile_id: &str) -> Result<PlayerProfile, String> {
        store_load_profile(&self.paths.profiles_dir, profile_id).map_err(|e| e.to_string())
    }

    pub fn save_profile_core(&self, mut profile: PlayerProfile) -> Result<ProfileSummary, String> {
        let _profile_guard = self.profile_mutex.lock().unwrap_or_else(|e| e.into_inner());
        profile.sync_unlock_mirrors();
        profile.updated_at_epoch_ms = now_epoch_ms();
        save_profile_atomic(&self.paths.profiles_dir, &profile).map_err(|e| e.to_string())?;
        Ok(profile.summary())
    }

    pub fn clone_profile_core(
        &self,
        source_id: &str,
        new_id: &str,
        new_name: &str,
    ) -> Result<PlayerProfile, String> {
        let _profile_guard = self.profile_mutex.lock().unwrap_or_else(|e| e.into_inner());
        store_clone_profile(&self.paths.profiles_dir, source_id, new_id, new_name)
            .map_err(|e| e.to_string())
    }

    pub fn delete_profile_core(&self, profile_id: &str) -> Result<(), String> {
        let _profile_guard = self.profile_mutex.lock().unwrap_or_else(|e| e.into_inner());
        let res =
            store_delete_profile(&self.paths.profiles_dir, profile_id).map_err(|e| e.to_string());
        if res.is_ok() {
            self.clear_native_sim_cache_for_profile_core(profile_id);
        }
        res
    }

    pub fn discover_local_saves_core(&self) -> Vec<DiscoveredSave> {
        scan_local_saves()
    }

    pub fn import_local_save_core(
        &self,
        path: &str,
        save_to_profiles: bool,
    ) -> Result<SaveImportDto, String> {
        let (catalog, _) = self.require_catalog()?;
        let mut imported =
            import_save_file(Path::new(path), &catalog).map_err(|e| e.to_string())?;
        imported.profile.sync_unlock_mirrors();
        let _profile_guard = self.profile_mutex.lock().unwrap_or_else(|e| e.into_inner());
        if let Ok(existing) = store_load_profile(&self.paths.profiles_dir, &imported.profile.id) {
            imported.profile.afk_schedule = existing.afk_schedule;
            imported.profile.offline_cap_hours = existing.offline_cap_hours;
            imported.profile.keep_items = existing.keep_items;
            imported.profile.preferred_sources = existing.preferred_sources;
            imported.profile.time_weather = existing.time_weather;
            imported.profile.farming.displace_global_buffs = existing.farming.displace_global_buffs;
            imported.profile.farming.manual_checkin_lag_hours =
                existing.farming.manual_checkin_lag_hours;
            imported.profile.farming.default_compost_item = existing.farming.default_compost_item;
            imported.profile.farming.default_water_plots = existing.farming.default_water_plots;
            imported.profile.ranching.displace_global_buffs =
                existing.ranching.displace_global_buffs;
            imported.profile.ranching.manual_checkin_lag_hours =
                existing.ranching.manual_checkin_lag_hours;
            restore_slayer_preferences(
                &mut imported.profile.slayer_preferences,
                existing.slayer_preferences,
            );
        }
        if save_to_profiles {
            save_profile_atomic(&self.paths.profiles_dir, &imported.profile)
                .map_err(|e| e.to_string())?;
        }
        Ok(SaveImportDto {
            profile: imported.profile,
            warnings: imported.warnings,
        })
    }

    pub fn start_chain_sim_core(
        &self,
        req: ChainRequest,
        sink: Arc<dyn SimEventSink>,
    ) -> Result<StartedJob<ChainSimulationReport>, String> {
        let (catalog, cache) = self.require_catalog()?;
        self.jobs.start_chain_job(catalog, cache, req, sink)
    }

    pub fn start_chain_sim_with_token(
        &self,
        req: ChainRequest,
        sink: Arc<dyn SimEventSink>,
        token: SimJobToken,
    ) -> Result<StartedJob<ChainSimulationReport>, String> {
        let (catalog, cache) = self.require_catalog()?;
        self.jobs
            .start_chain_job_with_token(catalog, cache, req, sink, token)
    }

    pub fn preview_alternatives_core(
        &self,
        req: ChainRequest,
        node_path: Vec<String>,
    ) -> Result<Vec<AlternativePreview>, String> {
        let token = self.jobs.next_token(SimChannel::Alternatives);
        self.preview_alternatives_with_token(req, node_path, token)
    }

    pub fn preview_alternatives_with_token(
        &self,
        req: ChainRequest,
        node_path: Vec<String>,
        token: SimJobToken,
    ) -> Result<Vec<AlternativePreview>, String> {
        let (catalog, cache) = self.require_catalog()?;
        let runner = SimRunner::with_shared_cache(catalog, cache, req.profile.clone());
        runner
            .preview_node_alternatives(&req, &node_path, &token)
            .map_err(|e| e.to_string())
    }

    pub fn start_skill_rankings_core(
        &self,
        req: RankingRequest,
        sink: Arc<dyn SimEventSink>,
    ) -> Result<StartedJob<Vec<SkillRankingRow>>, String> {
        let (catalog, cache) = self.require_catalog()?;
        self.jobs.start_rankings_job(catalog, cache, req, sink)
    }

    pub fn start_skill_rankings_with_token(
        &self,
        req: RankingRequest,
        sink: Arc<dyn SimEventSink>,
        token: SimJobToken,
    ) -> Result<StartedJob<Vec<SkillRankingRow>>, String> {
        let (catalog, cache) = self.require_catalog()?;
        self.jobs
            .start_rankings_job_with_token(catalog, cache, req, sink, token)
    }

    pub fn evaluate_upgrade_roi_with_token(
        &self,
        req: UpgradeRoiRequest,
        token: SimJobToken,
    ) -> Result<UpgradeRoiReport, String> {
        let (catalog, cache) = self.require_catalog()?;
        let runner = SimRunner::with_shared_cache(Arc::clone(&catalog), cache, req.profile.clone());
        let mut rep = runner
            .evaluate_upgrade_roi(&req, &token)
            .map_err(|e| e.to_string())?;
        for entry in &mut rep.entries {
            rewrite_icon_str(&catalog.icon_manifest, &mut entry.icon);
        }
        Ok(rep)
    }

    pub fn plan_route_with_token(
        &self,
        req: PlannerRequest,
        token: SimJobToken,
    ) -> Result<PlannerReport, String> {
        self.plan_route_with_callbacks(req, token, |_| {}, |_| {})
    }

    pub fn plan_route_with_callbacks<FP, FV>(
        &self,
        req: PlannerRequest,
        token: SimJobToken,
        on_progress: FP,
        on_preview: FV,
    ) -> Result<PlannerReport, String>
    where
        FP: FnMut(mi2_sim::planner::guide::GuideProgressEvent) + Send,
        FV: FnMut(&PlannerReport),
    {
        let (catalog, cache) = self.require_catalog()?;
        let runner = SimRunner::with_shared_cache(catalog, cache, req.profile.clone());
        if matches!(req.goal, mi2_sim::planner::Goal::Guide { .. }) {
            mi2_sim::planner::guide::plan_guide_with_callbacks(
                &runner,
                &req,
                &token,
                on_progress,
                on_preview,
            )
            .map_err(|e| e.to_string())
        } else {
            mi2_sim::planner::plan_route(&runner, &req, &token).map_err(|e| e.to_string())
        }
    }

    pub fn plan_mastery_rush_with_token(
        &self,
        req: MasteryRushRequest,
        token: SimJobToken,
        on_progress: impl Fn(usize, usize, &str) + Sync,
    ) -> Result<MasteryRushReport, String> {
        let (catalog, cache) = self.require_catalog()?;
        let mut rep =
            sim_plan_mastery_rush_with_progress(&catalog, &req, Some(&cache), &token, &on_progress)
                .map_err(|e| e.to_string())?;
        rewrite_mastery_rush_icons(&catalog.icon_manifest, &mut rep);
        Ok(rep)
    }

    pub fn plan_quest_progression_with_token(
        &self,
        req: QuestProgressionRequest,
        token: SimJobToken,
    ) -> Result<QuestProgressionReport, String> {
        let (catalog, _) = self.require_catalog()?;
        let mut rep =
            sim_plan_quest_progression(&catalog, &req, &token).map_err(|e| e.to_string())?;
        let resolve_opt = |opt: &mut Option<String>| {
            rewrite_icon_opt(&catalog.icon_manifest, opt);
        };
        let resolve_str = |s: &mut String| {
            rewrite_icon_str(&catalog.icon_manifest, s);
        };
        for q in &mut rep.quests {
            for sr in &mut q.skill_requirements {
                resolve_opt(&mut sr.best_method_icon);
            }
            for ca in &mut q.combat_advisories {
                resolve_str(&mut ca.enemy_icon);
            }
            for ta in &mut q.thieving_advisories {
                for sug in &mut ta.suggestions {
                    resolve_opt(&mut sug.icon);
                }
            }
            for st in &mut q.steps {
                for obj in &mut st.objectives {
                    resolve_opt(&mut obj.icon);
                    if let Some(ca) = obj.combat_advisory.as_mut() {
                        resolve_str(&mut ca.enemy_icon);
                    }
                    if let Some(ta) = obj.thieving_advisory.as_mut() {
                        for sug in &mut ta.suggestions {
                            resolve_opt(&mut sug.icon);
                        }
                    }
                }
            }
            for ri in &mut q.reward_items {
                resolve_str(&mut ri.icon);
            }
        }
        Ok(rep)
    }

    pub fn list_farming_seeds_core(
        &self,
        profile: PlayerProfile,
    ) -> Result<Vec<SeedCatalogEntry>, String> {
        let (catalog, _) = self.require_catalog()?;
        let mut entries = sim_list_farming_seeds(&catalog, &profile);
        for entry in &mut entries {
            rewrite_icon_str(&catalog.icon_manifest, &mut entry.icon);
        }
        Ok(entries)
    }

    pub fn plan_seed_finder_with_token(
        &self,
        req: SeedFinderRequest,
        token: SimJobToken,
    ) -> Result<SeedFinderReport, String> {
        let (catalog, cache) = self.require_catalog()?;
        let mut rep = sim_plan_seed_finder(&catalog, &req, Some(&cache), &token)
            .map_err(|e| e.to_string())?;
        let resolve_str = |s: &mut String| {
            rewrite_icon_str(&catalog.icon_manifest, s);
        };
        let resolve_opt = |opt: &mut Option<String>| {
            rewrite_icon_opt(&catalog.icon_manifest, opt);
        };
        let resolve_step = |step: &mut mi2_sim::seeds::SeedPlanStep| {
            resolve_str(&mut step.icon);
            for y in &mut step.yields {
                resolve_str(&mut y.icon);
            }
            if let Some(ta) = step.thieving_advisory.as_mut() {
                for sug in &mut ta.suggestions {
                    resolve_opt(&mut sug.icon);
                }
            }
        };
        for st in &mut rep.steps {
            resolve_step(st);
        }
        for st in &mut rep.alternative_sources {
            resolve_step(st);
        }
        for s in &mut rep.seed_summaries {
            resolve_str(&mut s.icon);
        }
        Ok(rep)
    }

    pub fn get_thieving_advisories_core(
        &self,
        profile: PlayerProfile,
        min_success_chance: f64,
    ) -> Result<std::collections::BTreeMap<String, ThievingSafetyAdvisory>, String> {
        let (catalog, _) = self.require_catalog()?;
        let loadout = profile.loadout_for_skill("MelvorBase:Thieving");
        let mut out = std::collections::BTreeMap::new();
        for r in catalog.thieving_recipes.values() {
            let mut adv =
                evaluate_thieving_advisory(&catalog, &profile, &loadout, r, min_success_chance);
            for sug in &mut adv.suggestions {
                rewrite_icon_opt(&catalog.icon_manifest, &mut sug.icon);
            }
            out.insert(r.id.clone(), adv);
        }
        Ok(out)
    }

    pub fn run_auto_equip_core(&self, req: AutoEquipRequest) -> Result<AutoEquipResult, String> {
        let token = self.jobs.next_token(SimChannel::AutoEquip);
        self.run_auto_equip_with_token(req, token)
    }

    pub fn run_auto_equip_with_token(
        &self,
        req: AutoEquipRequest,
        token: SimJobToken,
    ) -> Result<AutoEquipResult, String> {
        let (catalog, cache) = self.require_catalog()?;
        let runner = SimRunner::with_shared_cache(catalog, cache, req.profile.clone());
        runner
            .auto_equip_best_owned_with_token(
                &req.profile,
                &req.target,
                req.goal,
                req.include_consumables,
                &token,
            )
            .map_err(|e| e.to_string())
    }

    pub fn run_combat_lab_core(&self, req: CombatLabRequest) -> Result<CombatLabReport, String> {
        let token = self.jobs.next_token(SimChannel::CombatLab);
        self.run_combat_lab_with_token(req, token)
    }

    pub fn run_combat_lab_with_token(
        &self,
        req: CombatLabRequest,
        token: SimJobToken,
    ) -> Result<CombatLabReport, String> {
        let (catalog, cache) = self.require_catalog()?;
        let runner = SimRunner::with_shared_cache(catalog, cache, req.profile.clone());
        runner
            .run_combat_lab(&req, &token)
            .map_err(|e| e.to_string())
    }

    pub fn optimize_afk_schedule_core(
        &self,
        req: AfkScheduleOptimizeRequest,
    ) -> Result<AfkScheduleReport, String> {
        let token = self.jobs.next_token(SimChannel::AfkSchedule);
        self.optimize_afk_schedule_with_token(req, token)
    }

    pub fn optimize_afk_schedule_with_token(
        &self,
        req: AfkScheduleOptimizeRequest,
        token: SimJobToken,
    ) -> Result<AfkScheduleReport, String> {
        let (catalog, cache) = self.require_catalog()?;
        let schedule = req
            .schedule
            .unwrap_or_else(|| req.chain_request.effective_afk_schedule());
        let runner =
            SimRunner::with_shared_cache(catalog, cache, req.chain_request.profile.clone());
        runner
            .optimize_afk_schedule(&req.chain_request, &schedule, &token)
            .map_err(|e| e.to_string())
    }

    pub fn prewarm_skill_rankings_with_token(
        &self,
        mut req: RankingRequest,
        token: SimJobToken,
        on_progress: impl Fn(usize, usize, &str) + Sync,
    ) -> Result<Vec<SkillRankingRow>, String> {
        let (catalog, cache) = self.require_catalog()?;
        let runner = req.runner(Arc::clone(&catalog), cache);
        let mut rows = runner
            .rank_skill_methods_with_progress(
                &req.profile,
                req.skill_id.as_deref(),
                req.objective,
                mi2_sim::runner::RankingSimOptions {
                    schedule_aware: req.schedule_aware,
                    preview_locked: req.preview_locked,
                    use_bank_stock: req.use_bank_stock,
                    optimize_owned_gear: req.optimize_owned_gear,
                    include_craft_ups: req.include_craft_ups,
                    dynamic_leveling: true,
                    steady_state_hours: 24.0,
                    trials: 48,
                },
                false,
                &token,
                |_| {},
                on_progress,
            )
            .map_err(|e| e.to_string())?;
        crate::jobs::rewrite_ranking_icons(&catalog, &mut rows);
        Ok(rows)
    }

    pub fn cancel_sim_core(&self, channel: SimChannel) -> CancelSimDto {
        self.jobs.cancel(channel)
    }

    fn validate_sim_cache_dir(dir: &Path, bucket: &str) -> Result<(), String> {
        match fs::symlink_metadata(dir) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.file_type().is_dir() => Err(
                format!("refusing to use non-directory sim cache root for `{bucket}`"),
            ),
            Ok(_) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }

    fn sim_cache_bucket_path(&self, bucket: &str) -> Result<PathBuf, String> {
        let trimmed = bucket.trim();
        let valid = !trimmed.is_empty()
            && trimmed.len() <= 64
            && !trimmed.starts_with('-')
            && !trimmed.starts_with("ranking_rows_v")
            && trimmed
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
            && !mi2_data::profile::is_windows_reserved_device_name(trimmed);
        if !valid {
            return Err(format!("invalid simulation cache bucket name `{bucket}`"));
        }
        Ok(self.paths.sim_cache_dir().join(format!("{trimmed}.json")))
    }

    pub fn load_sim_cache_bucket_core(&self, bucket: &str) -> Result<Option<String>, String> {
        let path = self.sim_cache_bucket_path(bucket)?;
        let _guard = self
            .sim_cache_lock
            .read()
            .unwrap_or_else(|e| e.into_inner());
        Self::validate_sim_cache_dir(&self.paths.sim_cache_dir(), bucket)?;
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.file_type().is_file() => {
                return Err(format!(
                    "refusing to read non-regular sim cache file for `{bucket}`"
                ));
            }
            Ok(meta) if meta.len() > MAX_SIM_CACHE_BUCKET_BYTES as u64 => {
                return Err(format!(
                    "sim cache file for `{bucket}` exceeds maximum allowed size"
                ));
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.to_string()),
        }
        let file = match fs::File::open(&path) {
            Ok(f) => f,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(err.to_string()),
        };
        let mut buf = Vec::new();
        file.take((MAX_SIM_CACHE_BUCKET_BYTES as u64) + 1)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())?;
        if buf.len() > MAX_SIM_CACHE_BUCKET_BYTES {
            return Err(format!(
                "sim cache file for `{bucket}` exceeds maximum allowed size"
            ));
        }
        let raw = String::from_utf8(buf).map_err(|e| e.to_string())?;
        Ok(Some(raw))
    }

    pub fn save_sim_cache_bucket_core(&self, bucket: &str, payload: &str) -> Result<(), String> {
        if payload.len() > MAX_SIM_CACHE_BUCKET_BYTES {
            return Err(format!(
                "sim cache payload for `{bucket}` exceeds maximum allowed size"
            ));
        }
        let path = self.sim_cache_bucket_path(bucket)?;
        let _guard = self
            .sim_cache_lock
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let dir = self.paths.sim_cache_dir();
        Self::validate_sim_cache_dir(&dir, bucket)?;
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let mut tmp = TempFileBuilder::new()
            .prefix(".mi2-simcache-")
            .suffix(".tmp")
            .tempfile_in(&dir)
            .map_err(|e| e.to_string())?;
        tmp.write_all(payload.as_bytes())
            .map_err(|e| e.to_string())?;
        tmp.flush().map_err(|e| e.to_string())?;
        if let Ok(meta) = fs::symlink_metadata(&path)
            && (meta.file_type().is_symlink() || !meta.file_type().is_file())
        {
            return Err(format!(
                "refusing to overwrite non-regular sim cache file for `{bucket}`"
            ));
        }
        tmp.persist(&path).map_err(|e| e.error.to_string())?;
        Ok(())
    }

    pub fn delete_sim_cache_bucket_core(&self, bucket: &str) -> Result<(), String> {
        let path = self.sim_cache_bucket_path(bucket)?;
        let _guard = self
            .sim_cache_lock
            .write()
            .unwrap_or_else(|e| e.into_inner());
        Self::validate_sim_cache_dir(&self.paths.sim_cache_dir(), bucket)?;
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.file_type().is_file() => {
                return Err(format!(
                    "refusing to delete non-regular sim cache file for `{bucket}`"
                ));
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.to_string()),
        }
        match fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }

    pub fn clear_native_sim_cache_core(&self) {
        let _ = self.jobs.cancel(SimChannel::All);
        let _guard = self
            .sim_cache_lock
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((_, cache)) = self.catalog_snapshot() {
            cache.clear_all_persisted();
        }
        MicroBracketCache::delete_all_persisted_files(&self.paths.sim_cache_dir());
    }

    pub fn clear_native_sim_cache_for_profile_core(&self, profile_id: &str) {
        let _ = self.jobs.cancel(SimChannel::All);
        let _guard = self
            .sim_cache_lock
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((_, cache)) = self.catalog_snapshot() {
            cache.clear_profile(profile_id);
        }
        MicroBracketCache::delete_persisted_profile_files(&self.paths.sim_cache_dir(), profile_id);
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn load_settings(path: &Path) -> AppSettings {
    if let Some(parent) = path.parent()
        && let Ok(parent_meta) = fs::symlink_metadata(parent)
        && (parent_meta.file_type().is_symlink() || !parent_meta.file_type().is_dir())
    {
        return AppSettings::default();
    }
    let Ok(meta) = fs::symlink_metadata(path) else {
        return AppSettings::default();
    };
    if meta.file_type().is_symlink()
        || !meta.file_type().is_file()
        || meta.len() > MAX_SETTINGS_FILE_BYTES as u64
    {
        return AppSettings::default();
    }
    let Ok(file) = fs::File::open(path) else {
        return AppSettings::default();
    };
    let mut bytes = Vec::new();
    if file
        .take((MAX_SETTINGS_FILE_BYTES as u64) + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() > MAX_SETTINGS_FILE_BYTES
    {
        return AppSettings::default();
    }
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn save_settings_atomic(path: &Path, settings: &AppSettings) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        match fs::symlink_metadata(parent) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.file_type().is_dir() => {
                return Err("refusing to use non-directory settings parent".to_string());
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.to_string()),
        }
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        if let Ok(meta) = fs::symlink_metadata(path)
            && (meta.file_type().is_symlink() || !meta.file_type().is_file())
        {
            return Err("refusing to overwrite non-regular settings file".to_string());
        }
        let payload = serde_json::to_vec_pretty(settings).map_err(|e| e.to_string())?;
        if payload.len() > MAX_SETTINGS_FILE_BYTES {
            return Err("settings payload exceeds maximum allowed size".to_string());
        }
        let mut tmp = TempFileBuilder::new()
            .prefix(".mi2-settings-")
            .suffix(".tmp")
            .tempfile_in(parent)
            .map_err(|e| e.to_string())?;
        tmp.write_all(&payload).map_err(|e| e.to_string())?;
        tmp.flush().map_err(|e| e.to_string())?;
        tmp.as_file().sync_all().map_err(|e| e.to_string())?;
        tmp.persist(path).map_err(|e| e.error.to_string())?;
    }
    Ok(())
}

// ==================== Tauri v2 IPC Command Wrappers ====================

fn run_on_worker_thread<T, F>(f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    let handle = std::thread::Builder::new()
        .name("mi2-cmd-worker".to_string())
        .stack_size(crate::WORKER_STACK_SIZE)
        .spawn(f)
        .map_err(|e| format!("failed to spawn command worker thread: {e}"))?;
    match handle.join() {
        Ok(res) => res,
        Err(payload) => {
            let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                format!("command worker panicked: {s}")
            } else if let Some(s) = payload.downcast_ref::<String>() {
                format!("command worker panicked: {s}")
            } else {
                "command worker panicked unexpectedly".to_string()
            };
            Err(msg)
        }
    }
}

/// Dispatches lightweight metadata, profile/cache I/O, cancellation, or job-launcher work onto
/// Tokio's blocking pool without spinning a dedicated 8 MiB simulation worker thread.
async fn run_blocking_light<T, F>(f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| format!("background task panicked or was cancelled: {e}"))?
}

async fn run_blocking<T, F>(f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(move || run_on_worker_thread(f))
        .await
        .map_err(|e| format!("background task panicked or was cancelled: {e}"))?
}

/// Dispatches a cancellable simulation onto an 8 MiB worker thread, exiting cleanly before
/// spawning the worker thread if `token` was already superseded or cancelled.
async fn run_blocking_sim<T, F>(token: SimJobToken, f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(SimJobToken) -> Result<T, String> + Send + 'static,
{
    if token.is_cancelled() {
        return Err(SimError::Cancelled.to_string());
    }
    tauri::async_runtime::spawn_blocking(move || {
        if token.is_cancelled() {
            return Err(SimError::Cancelled.to_string());
        }
        run_on_worker_thread(move || f(token))
    })
    .await
    .map_err(|e| format!("background task panicked or was cancelled: {e}"))?
}

fn resolve_import_save_to_profiles(save_to_profiles: Option<bool>) -> bool {
    save_to_profiles.unwrap_or(true)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn detect_steam_install(
    state: tauri::State<'_, Arc<AppState>>,
    custom_path: Option<String>,
) -> Result<Option<SteamInstallDto>, String> {
    let st = Arc::clone(state.inner());
    run_blocking_light(move || st.detect_steam_install_core(custom_path.as_deref())).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn get_sync_status(
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<SyncStatusDto, String> {
    Ok(state.get_sync_status_core())
}

#[tauri::command(rename_all = "snake_case")]
pub async fn sync_steam_data(
    state: tauri::State<'_, Arc<AppState>>,
    custom_path: Option<String>,
) -> Result<SyncStatusDto, String> {
    let st = Arc::clone(state.inner());
    run_blocking(move || st.sync_steam_data_core(custom_path.as_deref())).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn get_catalog_index(
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<CatalogIndexDto, String> {
    let st = Arc::clone(state.inner());
    run_blocking_light(move || st.get_catalog_index_core()).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_profiles(
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<Vec<ProfileSummary>, String> {
    let st = Arc::clone(state.inner());
    run_blocking_light(move || st.list_profiles_core()).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn load_profile(
    state: tauri::State<'_, Arc<AppState>>,
    profile_id: String,
) -> Result<PlayerProfile, String> {
    let st = Arc::clone(state.inner());
    run_blocking_light(move || st.load_profile_core(&profile_id)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn save_profile(
    state: tauri::State<'_, Arc<AppState>>,
    profile: PlayerProfile,
) -> Result<ProfileSummary, String> {
    let st = Arc::clone(state.inner());
    run_blocking_light(move || st.save_profile_core(profile)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn clone_profile(
    state: tauri::State<'_, Arc<AppState>>,
    source_id: String,
    new_id: String,
    new_name: String,
) -> Result<PlayerProfile, String> {
    let st = Arc::clone(state.inner());
    run_blocking_light(move || st.clone_profile_core(&source_id, &new_id, &new_name)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn delete_profile(
    state: tauri::State<'_, Arc<AppState>>,
    profile_id: String,
) -> Result<(), String> {
    let st = Arc::clone(state.inner());
    run_blocking_light(move || st.delete_profile_core(&profile_id)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn discover_local_saves(
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<Vec<DiscoveredSave>, String> {
    let st = Arc::clone(state.inner());
    run_blocking_light(move || Ok(st.discover_local_saves_core())).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn import_local_save(
    state: tauri::State<'_, Arc<AppState>>,
    path: String,
    save_to_profiles: Option<bool>,
) -> Result<SaveImportDto, String> {
    let st = Arc::clone(state.inner());
    let persist = resolve_import_save_to_profiles(save_to_profiles);
    run_blocking(move || st.import_local_save_core(&path, persist)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn start_chain_sim(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    req: ChainRequest,
) -> Result<JobStartedDto, String> {
    let token = state.jobs().bump_next_token(SimChannel::Chain);
    let job_id = token.generation();
    if token.is_cancelled() {
        return Ok(JobStartedDto { job_id });
    }
    let st = Arc::clone(state.inner());
    let sink: Arc<dyn SimEventSink> = Arc::new(TauriEventSink::new(app));
    let job_id = run_blocking_light(move || {
        if token.is_cancelled() {
            return Ok(job_id);
        }
        st.jobs().wait_emit_barrier(SimChannel::Chain);
        if token.is_cancelled() {
            return Ok(job_id);
        }
        st.start_chain_sim_with_token(req, sink, token)
            .map(|started| started.job_id)
    })
    .await?;
    Ok(JobStartedDto { job_id })
}

const CHANNEL_PREVIEW_ALTERNATIVES: SimChannel = SimChannel::Alternatives;
const CHANNEL_UPGRADE_ROI: SimChannel = SimChannel::UpgradeRoi;
const CHANNEL_SKILL_RANKINGS: SimChannel = SimChannel::Rankings;
const CHANNEL_MASTERY_RUSH: SimChannel = SimChannel::MasteryRush;
const CHANNEL_QUEST_PROGRESSION: SimChannel = SimChannel::QuestProgression;
const CHANNEL_SEED_FINDER: SimChannel = SimChannel::SeedFinder;

#[tauri::command(rename_all = "snake_case")]
pub async fn preview_alternatives(
    state: tauri::State<'_, Arc<AppState>>,
    req: ChainRequest,
    node_path: Vec<String>,
) -> Result<Vec<AlternativePreview>, String> {
    let token = state.jobs().bump_next_token(CHANNEL_PREVIEW_ALTERNATIVES);
    let st = Arc::clone(state.inner());
    run_blocking_sim(token, move |token| {
        st.preview_alternatives_with_token(req, node_path, token)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn start_skill_rankings(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    req: RankingRequest,
) -> Result<JobStartedDto, String> {
    let token = state.jobs().bump_next_token(CHANNEL_SKILL_RANKINGS);
    let job_id = token.generation();
    if token.is_cancelled() {
        return Ok(JobStartedDto { job_id });
    }
    let st = Arc::clone(state.inner());
    let sink: Arc<dyn SimEventSink> = Arc::new(TauriEventSink::new(app));
    let job_id = run_blocking_light(move || {
        if token.is_cancelled() {
            return Ok(job_id);
        }
        st.jobs().wait_emit_barrier(CHANNEL_SKILL_RANKINGS);
        if token.is_cancelled() {
            return Ok(job_id);
        }
        st.start_skill_rankings_with_token(req, sink, token)
            .map(|started| started.job_id)
    })
    .await?;
    Ok(JobStartedDto { job_id })
}

#[tauri::command(rename_all = "snake_case")]
pub async fn evaluate_upgrade_roi(
    state: tauri::State<'_, Arc<AppState>>,
    req: UpgradeRoiRequest,
) -> Result<UpgradeRoiReport, String> {
    let token = state.jobs().bump_next_token(CHANNEL_UPGRADE_ROI);
    let st = Arc::clone(state.inner());
    run_blocking_sim(token, move |token| {
        st.evaluate_upgrade_roi_with_token(req, token)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn run_auto_equip(
    state: tauri::State<'_, Arc<AppState>>,
    req: AutoEquipRequest,
) -> Result<AutoEquipResult, String> {
    let token = state.jobs().bump_next_token(SimChannel::AutoEquip);
    let st = Arc::clone(state.inner());
    run_blocking_sim(token, move |token| st.run_auto_equip_with_token(req, token)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn run_combat_lab(
    state: tauri::State<'_, Arc<AppState>>,
    req: CombatLabRequest,
) -> Result<CombatLabReport, String> {
    let token = state.jobs().bump_next_token(SimChannel::CombatLab);
    let st = Arc::clone(state.inner());
    run_blocking_sim(token, move |token| st.run_combat_lab_with_token(req, token)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn optimize_afk_schedule(
    state: tauri::State<'_, Arc<AppState>>,
    req: AfkScheduleOptimizeRequest,
) -> Result<AfkScheduleReport, String> {
    let token = state.jobs().bump_next_token(SimChannel::AfkSchedule);
    let st = Arc::clone(state.inner());
    run_blocking_sim(token, move |token| {
        st.optimize_afk_schedule_with_token(req, token)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn prewarm_skill_rankings(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    req: RankingRequest,
) -> Result<Vec<SkillRankingRow>, String> {
    use tauri::Emitter;
    let channel = SimChannel::Prewarm;
    let token = state.jobs().bump_next_token(channel);
    let st = Arc::clone(state.inner());
    let emit_token = token.clone();
    let throttle = ProgressThrottle::new(100);
    run_blocking_sim(token, move |token| {
        st.jobs().wait_emit_barrier(channel);
        if token.is_cancelled() {
            return Err(SimError::Cancelled.to_string());
        }
        st.bg_pool.install(|| {
            let st_emit = Arc::clone(&st);
            st.prewarm_skill_rankings_with_token(req, token, move |done, total, name| {
                if !emit_token.is_cancelled() && throttle.should_emit(done, total) {
                    st_emit.jobs().emit_with_barrier(channel, &emit_token, || {
                        let _ = app.emit(
                            crate::jobs::EVENT_PREWARM_PROGRESS,
                            crate::jobs::PrewarmProgressPayload {
                                done,
                                total,
                                current_name: name.to_string(),
                            },
                        );
                    });
                }
            })
        })
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn prewarm_upgrade_roi(
    state: tauri::State<'_, Arc<AppState>>,
    req: UpgradeRoiRequest,
) -> Result<UpgradeRoiReport, String> {
    let channel = SimChannel::Prewarm;
    let token = state.jobs().bump_next_token(channel);
    let st = Arc::clone(state.inner());
    run_blocking_sim(token, move |token| {
        st.jobs().wait_emit_barrier(channel);
        if token.is_cancelled() {
            return Err(SimError::Cancelled.to_string());
        }
        st.bg_pool
            .install(|| st.evaluate_upgrade_roi_with_token(req, token))
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn plan_route(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    req: PlannerRequest,
    background: bool,
    request_id: Option<String>,
) -> Result<PlannerReport, String> {
    use tauri::Emitter;
    let channel = if background {
        SimChannel::Prewarm
    } else {
        SimChannel::Planner
    };
    let token = state.jobs().bump_next_token(channel);
    let st = Arc::clone(state.inner());
    let emit_token = token.clone();
    let preview_token = token.clone();
    let req_id = request_id.unwrap_or_else(|| token.generation().to_string());
    let req_id_progress = req_id.clone();
    let req_id_preview = req_id;
    let app_progress = app.clone();
    let app_preview = app;
    let bg_throttle = ProgressThrottle::new(100);
    run_blocking_sim(token, move |token| {
        st.jobs().wait_emit_barrier(channel);
        if token.is_cancelled() {
            return Err(SimError::Cancelled.to_string());
        }
        let run_inner = |st: &Arc<AppState>| {
            let st_progress = Arc::clone(st);
            let st_preview = Arc::clone(st);
            st.plan_route_with_callbacks(
                req,
                token,
                move |ev| {
                    if !background {
                        st_progress
                            .jobs()
                            .emit_with_barrier(channel, &emit_token, || {
                                let _ = app_progress.emit(
                                    crate::jobs::EVENT_PLANNER_PROGRESS,
                                    crate::jobs::PlannerProgressPayload {
                                        request_id: req_id_progress.clone(),
                                        event: ev,
                                    },
                                );
                            });
                    } else if !emit_token.is_cancelled() {
                        let done = (ev.fraction.clamp(0.0, 0.999) * 1000.0).round() as usize;
                        if bg_throttle.should_emit_throttled(false) {
                            let label = if ev.detail.is_empty() {
                                ev.stage.clone()
                            } else {
                                format!("{} — {}", ev.stage, ev.detail)
                            };
                            st_progress
                                .jobs()
                                .emit_with_barrier(channel, &emit_token, || {
                                    let _ = app_progress.emit(
                                        crate::jobs::EVENT_PREWARM_PROGRESS,
                                        crate::jobs::PrewarmProgressPayload {
                                            done,
                                            total: 1000,
                                            current_name: label,
                                        },
                                    );
                                });
                        }
                    }
                },
                move |preview| {
                    if !background {
                        st_preview
                            .jobs()
                            .emit_with_barrier(channel, &preview_token, || {
                                let _ = app_preview.emit(
                                    crate::jobs::EVENT_PLANNER_PREVIEW,
                                    crate::jobs::PlannerPreviewPayload {
                                        request_id: req_id_preview.clone(),
                                        report: Box::new(preview.clone()),
                                    },
                                );
                            });
                    }
                },
            )
        };
        if background {
            st.bg_pool.install(|| run_inner(&st))
        } else {
            run_inner(&st)
        }
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn plan_mastery_rush(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    req: MasteryRushRequest,
) -> Result<MasteryRushReport, String> {
    use tauri::Emitter;
    let channel = CHANNEL_MASTERY_RUSH;
    let token = state.jobs().bump_next_token(channel);
    let st = Arc::clone(state.inner());
    let emit_token = token.clone();
    let skill_id = req.skill_id.clone();
    let throttle = ProgressThrottle::new(100);
    run_blocking_sim(token, move |token| {
        st.jobs().wait_emit_barrier(channel);
        if token.is_cancelled() {
            return Err(SimError::Cancelled.to_string());
        }
        let st_emit = Arc::clone(&st);
        st.plan_mastery_rush_with_token(req, token, move |done, total, phase| {
            if !emit_token.is_cancelled() && throttle.should_emit(done, total) {
                st_emit.jobs().emit_with_barrier(channel, &emit_token, || {
                    let _ = app.emit(
                        crate::jobs::EVENT_MASTERY_PROGRESS,
                        crate::jobs::MasteryProgressPayload {
                            skill_id: skill_id.clone(),
                            done,
                            total,
                            phase: phase.to_string(),
                        },
                    );
                });
            }
        })
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn prewarm_mastery_rush(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
    req: MasteryRushRequest,
) -> Result<MasteryRushReport, String> {
    use tauri::Emitter;
    let channel = SimChannel::Prewarm;
    let token = state.jobs().bump_next_token(channel);
    let st = Arc::clone(state.inner());
    let emit_token = token.clone();
    let throttle = ProgressThrottle::new(100);
    run_blocking_sim(token, move |token| {
        st.jobs().wait_emit_barrier(channel);
        if token.is_cancelled() {
            return Err(SimError::Cancelled.to_string());
        }
        st.bg_pool.install(|| {
            st.plan_mastery_rush_with_token(req, token, |done, total, name| {
                if !emit_token.is_cancelled() && throttle.should_emit(done, total) {
                    st.jobs().emit_with_barrier(channel, &emit_token, || {
                        let _ = app.emit(
                            crate::jobs::EVENT_PREWARM_PROGRESS,
                            crate::jobs::PrewarmProgressPayload {
                                done,
                                total,
                                current_name: name.to_owned(),
                            },
                        );
                    });
                }
            })
        })
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn plan_quest_progression(
    state: tauri::State<'_, Arc<AppState>>,
    req: QuestProgressionRequest,
) -> Result<QuestProgressionReport, String> {
    let token = state.jobs().bump_next_token(CHANNEL_QUEST_PROGRESSION);
    let st = Arc::clone(state.inner());
    run_blocking_sim(token, move |token| {
        st.plan_quest_progression_with_token(req, token)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn prewarm_quest_progression(
    state: tauri::State<'_, Arc<AppState>>,
    req: QuestProgressionRequest,
) -> Result<QuestProgressionReport, String> {
    let channel = SimChannel::Prewarm;
    let token = state.jobs().bump_next_token(channel);
    let st = Arc::clone(state.inner());
    run_blocking_sim(token, move |token| {
        st.jobs().wait_emit_barrier(channel);
        if token.is_cancelled() {
            return Err(SimError::Cancelled.to_string());
        }
        st.bg_pool
            .install(|| st.plan_quest_progression_with_token(req, token))
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn list_farming_seeds(
    state: tauri::State<'_, Arc<AppState>>,
    profile: PlayerProfile,
) -> Result<Vec<SeedCatalogEntry>, String> {
    let st = Arc::clone(state.inner());
    run_blocking_light(move || st.list_farming_seeds_core(profile)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn plan_seed_finder(
    state: tauri::State<'_, Arc<AppState>>,
    req: SeedFinderRequest,
) -> Result<SeedFinderReport, String> {
    let token = state.jobs().bump_next_token(CHANNEL_SEED_FINDER);
    let st = Arc::clone(state.inner());
    run_blocking_sim(token, move |token| {
        st.plan_seed_finder_with_token(req, token)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn get_thieving_advisories(
    state: tauri::State<'_, Arc<AppState>>,
    profile: PlayerProfile,
    min_success_chance: Option<f64>,
) -> Result<std::collections::BTreeMap<String, ThievingSafetyAdvisory>, String> {
    let st = Arc::clone(state.inner());
    let thresh = min_success_chance.unwrap_or(0.0);
    run_blocking(move || st.get_thieving_advisories_core(profile, thresh)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn cancel_sim(
    state: tauri::State<'_, Arc<AppState>>,
    channel: SimChannel,
) -> Result<CancelSimDto, String> {
    let dto = state.jobs().bump_cancel(channel);
    let st = Arc::clone(state.inner());
    run_blocking_light(move || {
        st.jobs().wait_emit_barrier(channel);
        Ok(dto)
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub fn set_webview_zoom(window: tauri::WebviewWindow, scale: f64) -> Result<f64, String> {
    let clamped = if scale.is_finite() {
        scale.clamp(0.75, 2.0)
    } else {
        1.0
    };
    window.set_zoom(clamped).map_err(|e| e.to_string())?;
    Ok(clamped)
}

#[tauri::command(rename_all = "snake_case")]
pub async fn load_sim_cache_bucket(
    state: tauri::State<'_, Arc<AppState>>,
    bucket: String,
) -> Result<Option<String>, String> {
    let st = Arc::clone(state.inner());
    run_blocking_light(move || st.load_sim_cache_bucket_core(&bucket)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn save_sim_cache_bucket(
    state: tauri::State<'_, Arc<AppState>>,
    bucket: String,
    payload: String,
) -> Result<(), String> {
    let st = Arc::clone(state.inner());
    run_blocking_light(move || st.save_sim_cache_bucket_core(&bucket, &payload)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn delete_sim_cache_bucket(
    state: tauri::State<'_, Arc<AppState>>,
    bucket: String,
) -> Result<(), String> {
    let st = Arc::clone(state.inner());
    run_blocking_light(move || st.delete_sim_cache_bucket_core(&bucket)).await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn clear_native_sim_cache(state: tauri::State<'_, Arc<AppState>>) -> Result<(), String> {
    let st = Arc::clone(state.inner());
    run_blocking_light(move || {
        st.clear_native_sim_cache_core();
        Ok(())
    })
    .await
}

#[tauri::command(rename_all = "snake_case")]
pub async fn clear_native_sim_cache_for_profile(
    state: tauri::State<'_, Arc<AppState>>,
    profile_id: String,
) -> Result<(), String> {
    let st = Arc::clone(state.inner());
    run_blocking_light(move || {
        st.clear_native_sim_cache_for_profile_core(&profile_id);
        Ok(())
    })
    .await
}

// Only copy calculator preferences. The new save owns the assignment,
// progress, block slots and Auto Slayer state.
fn restore_slayer_preferences(
    imported: &mut mi2_data::profile::SlayerPreferences,
    existing: mi2_data::profile::SlayerPreferences,
) {
    imported.global_skip_enemies = existing.global_skip_enemies;
    imported.enemy_loadouts = existing.enemy_loadouts;
    for (master_id, existing_master) in existing.masters {
        if existing_master.skipped_enemies.is_empty()
            && existing_master.extended_enemies.is_empty()
            && !existing_master.resume_current_task
        {
            continue;
        }
        let entry = imported.masters.entry(master_id).or_default();
        entry.resume_current_task = existing_master.resume_current_task;
        entry.skipped_enemies = existing_master.skipped_enemies;
        entry.extended_enemies = existing_master.extended_enemies;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn reimport_preserves_resume_preference_but_uses_the_new_assignment() {
        use mi2_data::profile::SlayerPreferences;
        let mut prior = SlayerPreferences::default();
        let old = prior.masters.entry("Easy".into()).or_default();
        old.resume_current_task = true;
        old.current_task_enemy = Some("Old".into());
        old.current_task_progress = 20;
        let mut imported = SlayerPreferences::default();
        let new = imported.masters.entry("Easy".into()).or_default();
        new.current_task_enemy = Some("New".into());
        new.current_task_progress = 3;
        new.blocked_enemies.insert("Blocked".into());
        restore_slayer_preferences(&mut imported, prior);
        let m = &imported.masters["Easy"];
        assert!(m.resume_current_task);
        assert_eq!(m.current_task_enemy.as_deref(), Some("New"));
        assert_eq!(m.current_task_progress, 3);
        assert!(m.blocked_enemies.contains("Blocked"));
    }

    #[test]
    fn independent_foreground_commands_use_distinct_sim_channels() {
        let channels = [
            CHANNEL_PREVIEW_ALTERNATIVES,
            CHANNEL_UPGRADE_ROI,
            CHANNEL_SKILL_RANKINGS,
            CHANNEL_MASTERY_RUSH,
            CHANNEL_QUEST_PROGRESSION,
            CHANNEL_SEED_FINDER,
        ];
        let unique: HashSet<SimChannel> = channels.into_iter().collect();
        assert_eq!(
            unique.len(),
            channels.len(),
            "ROI, Alternatives, Rankings, MasteryRush, QuestProgression, and SeedFinder must each own an isolated SimChannel"
        );
    }

    #[test]
    fn progress_throttle_allows_endpoints_and_rate_limits_middle() {
        let throttle = ProgressThrottle::new(120);
        assert!(throttle.should_emit(0, 100), "initial progress must emit");
        assert!(
            !throttle.should_emit(1, 100),
            "immediate follow-up must throttle"
        );
        assert!(
            !throttle.should_emit(50, 100),
            "burst middle update must throttle"
        );
        assert!(throttle.should_emit(100, 100), "final completion must emit");

        let short = ProgressThrottle::new(20);
        assert!(
            short.should_emit(1, 10),
            "first non-zero update must emit when unset"
        );
        assert!(
            !short.should_emit(2, 10),
            "update inside window must throttle"
        );
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert!(short.should_emit(3, 10), "update after window must emit");
    }

    #[test]
    fn app_state_bg_pool_uses_dedicated_named_threads() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = AppPaths {
            cache_dir: tmp.path().join("cache"),
            profiles_dir: tmp.path().join("profiles"),
            settings_path: tmp.path().join("settings.json"),
        };
        let state = AppState::new(paths);
        let thread_name = state.bg_pool().install(|| {
            std::thread::current()
                .name()
                .unwrap_or_default()
                .to_string()
        });
        assert!(
            thread_name.starts_with("mi2-rayon-bg-"),
            "expected background pool thread prefix, got {thread_name}"
        );
        let expected_max = std::thread::available_parallelism()
            .map(|n| {
                if n.get() >= 4 {
                    (n.get() / 2).max(1)
                } else {
                    1
                }
            })
            .unwrap_or(1);
        assert_eq!(state.bg_pool().current_num_threads(), expected_max);
    }

    #[test]
    fn rewrite_icon_helpers_clear_unresolved_and_missing_artwork() {
        let mut manifest = std::collections::HashMap::new();
        manifest.insert(
            "res://Assets/Icons/copper_ore.png".to_string(),
            PathBuf::from("/tmp/icons/abc123.png"),
        );

        let mut resolved = "res://Assets/Icons/copper_ore.png".to_string();
        rewrite_icon_str(&manifest, &mut resolved);
        assert_eq!(resolved, "mi2icon://localhost/abc123.png");

        let mut already_safe = "mi2icon://localhost/abc123.png".to_string();
        rewrite_icon_str(&manifest, &mut already_safe);
        assert_eq!(already_safe, "mi2icon://localhost/abc123.png");

        let mut unresolved = "res://Assets/Icons/unknown.png".to_string();
        rewrite_icon_str(&manifest, &mut unresolved);
        assert!(unresolved.is_empty());

        let mut missing_art = "res://Assets/Icons/missing_artwork.png".to_string();
        rewrite_icon_str(&manifest, &mut missing_art);
        assert!(missing_art.is_empty());

        let mut fake_mi2_missing = "mi2icon://localhost/missing_artwork.png".to_string();
        rewrite_icon_str(&manifest, &mut fake_mi2_missing);
        assert!(fake_mi2_missing.is_empty());

        let mut opt_unresolved = Some("res://Assets/Icons/unknown.png".to_string());
        rewrite_icon_opt(&manifest, &mut opt_unresolved);
        assert_eq!(opt_unresolved, None);

        let mut opt_resolved = Some("res://Assets/Icons/copper_ore.png".to_string());
        rewrite_icon_opt(&manifest, &mut opt_resolved);
        assert_eq!(
            opt_resolved.as_deref(),
            Some("mi2icon://localhost/abc123.png")
        );

        let mut opt_already = Some("mi2icon://localhost/abc123.png".to_string());
        rewrite_icon_opt(&manifest, &mut opt_already);
        assert_eq!(
            opt_already.as_deref(),
            Some("mi2icon://localhost/abc123.png")
        );
    }

    #[test]
    fn rewrite_mastery_rush_icons_rewrites_and_sanitizes_carryover_inputs() {
        let mut manifest = std::collections::HashMap::new();
        manifest.insert(
            "res://Assets/Icons/copper_ore.png".to_string(),
            PathBuf::from("/tmp/icons/abc123.png"),
        );
        manifest.insert(
            "res://Assets/Icons/tin_ore.png".to_string(),
            PathBuf::from("/tmp/icons/def456.png"),
        );

        let make_row = |carryover_icon: &str| {
            serde_json::json!({
                "task_id": "task_1",
                "category_id": "easy",
                "category_name": "Easy",
                "points": 10,
                "title": "Smelt Bronze",
                "detail": "",
                "current_progress": 0.0,
                "target_progress": 10.0,
                "remaining_progress": 10.0,
                "status": "Ready",
                "best_activity_icon": "res://Assets/Icons/copper_ore.png",
                "progress_per_hour": 10.0,
                "estimated_hours": 1.0,
                "incremental_hours": 1.0,
                "points_per_hour": 10.0,
                "hours_per_point": 0.1,
                "includes_upstream_crafting": false,
                "upstream_time_share": 0.0,
                "bank_inputs": [{
                    "item_id": "MelvorBase:CopperOre",
                    "item_name": "Copper Ore",
                    "icon": "res://Assets/Icons/copper_ore.png",
                    "qty_needed": 10,
                    "qty_from_bank": 10
                }],
                "carryover_inputs": [
                    {
                        "item_id": "MelvorBase:TinOre",
                        "item_name": "Tin Ore",
                        "icon": carryover_icon,
                        "qty_needed": 10,
                        "qty_from_bank": 10
                    },
                    {
                        "item_id": "MelvorBase:Missing",
                        "item_name": "Missing",
                        "icon": "res://Assets/Icons/missing_artwork.png",
                        "qty_needed": 5,
                        "qty_from_bank": 5
                    }
                ],
                "in_recommended_plan": true,
                "cumulative_hours": 1.0,
                "cumulative_points": 10
            })
        };

        let mut report: MasteryRushReport = serde_json::from_value(serde_json::json!({
            "skill_id": "MelvorBase:Smithing",
            "skill_name": "Smithing",
            "total_points": 100,
            "earned_points": 0,
            "earned_percent": 0.0,
            "completed_task_count": 0,
            "total_task_count": 1,
            "has_saved_task_progress": false,
            "all_ranks": [],
            "points_needed": 10,
            "can_reach_target": true,
            "total_rush_hours": 1.0,
            "rush_points_gained": 10,
            "recommended_steps": [make_row("res://Assets/Icons/tin_ore.png")],
            "all_tasks": [make_row("res://Assets/Icons/unknown.png")]
        }))
        .expect("deserialize MasteryRushReport fixture");

        rewrite_mastery_rush_icons(&manifest, &mut report);

        let rec = &report.recommended_steps[0];
        assert_eq!(
            rec.best_activity_icon.as_deref(),
            Some("mi2icon://localhost/abc123.png")
        );
        assert_eq!(rec.bank_inputs[0].icon, "mi2icon://localhost/abc123.png");
        assert_eq!(
            rec.carryover_inputs[0].icon,
            "mi2icon://localhost/def456.png"
        );
        assert!(
            rec.carryover_inputs[1].icon.is_empty(),
            "missing_artwork carryover icon must be cleared"
        );

        let all = &report.all_tasks[0];
        assert_eq!(all.bank_inputs[0].icon, "mi2icon://localhost/abc123.png");
        assert!(
            all.carryover_inputs[0].icon.is_empty(),
            "unresolved res:// carryover icon must be cleared"
        );
        assert!(
            all.carryover_inputs[1].icon.is_empty(),
            "missing_artwork carryover icon in all_tasks must be cleared"
        );
    }

    #[test]
    fn synced_state_bundles_catalog_and_fingerprint_atomically() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = AppPaths {
            cache_dir: tmp.path().join("cache"),
            profiles_dir: tmp.path().join("profiles"),
            settings_path: tmp.path().join("settings.json"),
        };
        let catalog = Arc::new(GameCatalog::default());
        let state = AppState::with_catalog(paths, catalog);
        let fp = GameFingerprint {
            binary_size: 1234,
            binary_mtime_secs: 5678,
            melvor_base_md5: "deadbeef".to_string(),
            pck_entry_count: 42,
        };
        {
            let mut guard = state
                .synced_state
                .write()
                .unwrap_or_else(|e| e.into_inner());
            guard.sync_status.fingerprint = Some(fp.clone());
        }
        let dto = state.get_catalog_index_core().expect("catalog dto");
        assert_eq!(dto.fingerprint, Some(fp.clone()));
        assert_eq!(state.get_sync_status_core().fingerprint, Some(fp));
    }

    #[test]
    fn import_local_save_omitted_save_to_profiles_defaults_to_true() {
        assert!(resolve_import_save_to_profiles(None));
        assert!(resolve_import_save_to_profiles(Some(true)));
        assert!(!resolve_import_save_to_profiles(Some(false)));
    }

    #[test]
    fn run_blocking_sim_early_exits_when_token_already_cancelled() {
        let jobs = JobCoordinator::new();
        let token = jobs.bump_next_token(SimChannel::UpgradeRoi);
        let _ = jobs.bump_cancel(SimChannel::UpgradeRoi);
        assert!(token.is_cancelled());

        let called = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let called_flag = Arc::clone(&called);
        let res: Result<(), String> =
            tauri::async_runtime::block_on(run_blocking_sim(token, move |_tok| {
                called_flag.store(true, Ordering::SeqCst);
                Ok(())
            }));
        assert_eq!(res, Err(SimError::Cancelled.to_string()));
        assert!(
            !called.load(Ordering::SeqCst),
            "cancelled token must exit before invoking simulation closure or spawning worker thread"
        );
    }
}
