//! Safe, bounded, versioned disk persistence for incremental ranking cache snapshots.
use super::deps::{
    CombatScreenDep, DepTables, DirectSkillDep, EffectiveProfileState, GlobalGameplayEnv,
    PersistedRowDep,
};
use super::{CombatScreenKey, Key};
use crate::runner::{RankingCandidate, SkillRankingRow};
use mi2_data::profile::validate_profile_id;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tempfile::Builder as TempFileBuilder;

/// Bump whenever persisted schema or dependency semantics change.
pub(crate) const RANKING_CACHE_FORMAT_VERSION: u32 = 11;
/// Bump whenever simulation engine / RNG / ranking math changes (mirrors frontend `CACHE_VERSION`).
pub(crate) const RANKING_ENGINE_VERSION: u32 = 53;

pub(crate) const MAX_PERSISTED_ROWS: usize = 2048;
pub(crate) const MAX_PERSISTED_COMBAT_SCREENS: usize = 1024;
pub(crate) const MAX_PERSISTED_FILE_BYTES: u64 = 16 * 1024 * 1024;

const FILE_PREFIX: &str = "ranking_rows_v";

#[derive(Debug, Clone)]
pub(crate) struct PersistenceConfig {
    pub dir: PathBuf,
    pub catalog_tag: String,
    pub max_file_bytes: u64,
}

impl PersistenceConfig {
    pub(crate) fn new(dir: PathBuf, catalog_tag: String) -> Self {
        Self {
            dir,
            catalog_tag,
            max_file_bytes: MAX_PERSISTED_FILE_BYTES,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PersistedRowEntry {
    pub profile_id: String,
    pub global_env_id: u32,
    pub dep: PersistedRowDep,
    pub key: Key,
    pub row: SkillRankingRow,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PersistedCombatScreenEntry {
    pub profile_id: String,
    pub global_env_id: u32,
    pub screen_dep_id: u32,
    pub key: CombatScreenKey,
    pub candidate: RankingCandidate,
    pub row: SkillRankingRow,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PersistedRankingSnapshot {
    pub format_version: u32,
    pub engine_version: u32,
    pub catalog_tag: String,
    pub profile_id: String,
    pub deps: DepTables,
    pub rows: Vec<PersistedRowEntry>,
    pub combat_screens: Vec<PersistedCombatScreenEntry>,
}

/// Integrity-checked on-disk envelope wrapping the canonical snapshot JSON so structurally valid
/// tampering or silent bit-rot (e.g. modified XP rates or swapped row payloads) is rejected as a
/// clean cache miss.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedRankingEnvelope {
    format_version: u32,
    engine_version: u32,
    checksum_hi: u64,
    checksum_lo: u64,
    payload: String,
}

/// Deterministic 128-bit two-lane FNV-1a digest over raw snapshot payload bytes.
fn payload_checksum(bytes: &[u8]) -> (u64, u64) {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    for &b in bytes {
        h1 ^= u64::from(b);
        h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
        h2 = h2.wrapping_mul(0x0000_0100_0000_01b3);
        h2 ^= u64::from(b).wrapping_add(0x9e);
    }
    (h1, h2)
}

/// Export payload built from in-memory `Arc` records before compacting & writing to disk.
pub(crate) enum ExportRowDep {
    DirectSkill(Box<DirectSkillDep>),
    EffectiveProfile(Arc<EffectiveProfileState>),
}

pub(crate) struct ExportRow {
    pub profile_id: String,
    pub global_env: Arc<GlobalGameplayEnv>,
    pub dep: ExportRowDep,
    pub key: Key,
    pub row: SkillRankingRow,
}

pub(crate) struct ExportCombatScreen {
    pub profile_id: String,
    pub global_env: Arc<GlobalGameplayEnv>,
    pub screen_dep: Arc<CombatScreenDep>,
    pub key: CombatScreenKey,
    pub candidate: RankingCandidate,
    pub row: SkillRankingRow,
}

/// Validates a profile ID strictly via `mi2_data::profile::validate_profile_id` (no trimming).
pub(crate) fn validate_profile_cache_id(profile_id: &str) -> Option<&str> {
    validate_profile_id(profile_id).ok().map(|()| profile_id)
}

/// Parses the exact profile ID from a snapshot filename `ranking_rows_v<fmt>_e<eng>_<profile_id>.json`.
pub(crate) fn parse_snapshot_profile_id(file_name: &str) -> Option<&str> {
    let rest = file_name.strip_prefix(FILE_PREFIX)?;
    let rest = rest.strip_suffix(".json")?;
    let (fmt_part, rest) = rest.split_once("_e")?;
    if fmt_part.is_empty() || !fmt_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (eng_part, profile_id) = rest.split_once('_')?;
    if eng_part.is_empty() || !eng_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    validate_profile_cache_id(profile_id)
}

fn validate_cache_dir(dir: &Path) -> bool {
    match fs::symlink_metadata(dir) {
        Ok(meta) => !meta.file_type().is_symlink() && meta.file_type().is_dir(),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

fn snapshot_path(dir: &Path, profile_id: &str) -> Option<PathBuf> {
    let clean = validate_profile_cache_id(profile_id)?;
    Some(dir.join(format!(
        "{FILE_PREFIX}{RANKING_CACHE_FORMAT_VERSION}_e{RANKING_ENGINE_VERSION}_{clean}.json"
    )))
}

/// Loads a bounded, validated snapshot for `profile_id`, treating missing, symlinked, oversized,
/// corrupt, or version/catalog-mismatched files cleanly as a cache miss (`None`).
pub(crate) fn load_profile_snapshot(
    cfg: &PersistenceConfig,
    profile_id: &str,
) -> Option<PersistedRankingSnapshot> {
    if cfg.catalog_tag.is_empty() || !validate_cache_dir(&cfg.dir) {
        return None;
    }
    let path = snapshot_path(&cfg.dir, profile_id)?;
    let meta = fs::symlink_metadata(&path).ok()?;
    if meta.file_type().is_symlink()
        || !meta.file_type().is_file()
        || meta.len() > cfg.max_file_bytes
    {
        return None;
    }
    let bytes = fs::read(&path).ok()?;
    if bytes.len() as u64 > cfg.max_file_bytes {
        return None;
    }
    let env: PersistedRankingEnvelope = serde_json::from_slice(&bytes).ok()?;
    if env.format_version != RANKING_CACHE_FORMAT_VERSION
        || env.engine_version != RANKING_ENGINE_VERSION
    {
        return None;
    }
    let (hi, lo) = payload_checksum(env.payload.as_bytes());
    if hi != env.checksum_hi || lo != env.checksum_lo {
        return None;
    }
    let snap: PersistedRankingSnapshot = serde_json::from_str(&env.payload).ok()?;
    if snap.format_version != RANKING_CACHE_FORMAT_VERSION
        || snap.engine_version != RANKING_ENGINE_VERSION
        || snap.catalog_tag != cfg.catalog_tag
        || snap.profile_id != profile_id
    {
        return None;
    }
    if snap.rows.len() > MAX_PERSISTED_ROWS
        || snap.combat_screens.len() > MAX_PERSISTED_COMBAT_SCREENS
    {
        return None;
    }
    let env_len = snap.deps.global_envs.len();
    let eff_len = snap.deps.effective_profiles.len();
    let csd_len = snap.deps.combat_screen_deps.len();
    for r in &snap.rows {
        // Winning Priority Fishing (`priority_product_id: Some(...)`) and alternate Artisan
        // reward modes (`alternative_reward_mode_id: Some(...)`) legitimately refine `row.target`
        // relative to `key.candidate.target` while preserving `target_id` and `skill_id`.
        if r.profile_id != profile_id
            || (r.global_env_id as usize) >= env_len
            || r.row.target_id != r.key.candidate.target_id
            || r.row.skill_id != r.key.candidate.skill_id
        {
            return None;
        }
        if let PersistedRowDep::EffectiveProfile(id) = r.dep
            && (id as usize) >= eff_len
        {
            return None;
        }
    }
    for s in &snap.combat_screens {
        if s.profile_id != profile_id
            || (s.global_env_id as usize) >= env_len
            || (s.screen_dep_id as usize) >= csd_len
            || s.row.target_id != s.candidate.target_id
            || s.row.skill_id != s.candidate.skill_id
            || s.row.target != s.candidate.target
            || s.key.target_id != s.candidate.target_id
            || s.key.skill_id != s.candidate.skill_id
        {
            return None;
        }
    }
    Some(snap)
}

fn build_compact_snapshot(
    catalog_tag: &str,
    profile_id: &str,
    rows: &[ExportRow],
    combat_screens: &[ExportCombatScreen],
) -> PersistedRankingSnapshot {
    let mut deps = DepTables::default();
    let mut persisted_rows = Vec::with_capacity(rows.len());
    for r in rows {
        let env_id = deps.intern_global_env(&r.global_env);
        let dep = match &r.dep {
            ExportRowDep::DirectSkill(d) => PersistedRowDep::DirectSkill(d.clone()),
            ExportRowDep::EffectiveProfile(eff) => {
                PersistedRowDep::EffectiveProfile(deps.intern_effective_profile(eff))
            }
        };
        persisted_rows.push(PersistedRowEntry {
            profile_id: r.profile_id.clone(),
            global_env_id: env_id,
            dep,
            key: r.key.clone(),
            row: r.row.clone(),
        });
    }

    let mut persisted_screens = Vec::with_capacity(combat_screens.len());
    for s in combat_screens {
        let env_id = deps.intern_global_env(&s.global_env);
        let csd_id = deps.intern_combat_screen_dep(&s.screen_dep);
        persisted_screens.push(PersistedCombatScreenEntry {
            profile_id: s.profile_id.clone(),
            global_env_id: env_id,
            screen_dep_id: csd_id,
            key: s.key.clone(),
            candidate: s.candidate.clone(),
            row: s.row.clone(),
        });
    }

    PersistedRankingSnapshot {
        format_version: RANKING_CACHE_FORMAT_VERSION,
        engine_version: RANKING_ENGINE_VERSION,
        catalog_tag: catalog_tag.to_owned(),
        profile_id: profile_id.to_owned(),
        deps,
        rows: persisted_rows,
        combat_screens: persisted_screens,
    }
}

/// Compacts dependency tables strictly to the exported profile's surviving rows & screens,
/// evicting oldest entries if needed to fit within `cfg.max_file_bytes`, and persists atomically
/// via a same-directory temporary file.
pub(crate) fn save_profile_snapshot(
    cfg: &PersistenceConfig,
    profile_id: &str,
    mut rows: Vec<ExportRow>,
    mut combat_screens: Vec<ExportCombatScreen>,
) -> bool {
    if cfg.catalog_tag.is_empty() || !validate_cache_dir(&cfg.dir) {
        return false;
    }
    let Some(path) = snapshot_path(&cfg.dir, profile_id) else {
        return false;
    };

    if rows.len() > MAX_PERSISTED_ROWS {
        let drop_count = rows.len() - MAX_PERSISTED_ROWS;
        rows.drain(..drop_count);
    }
    if combat_screens.len() > MAX_PERSISTED_COMBAT_SCREENS {
        let drop_count = combat_screens.len() - MAX_PERSISTED_COMBAT_SCREENS;
        combat_screens.drain(..drop_count);
    }

    // Progressively drop oldest entries if serialized envelope exceeds byte budget so large
    // profiles never silently freeze on an older snapshot.
    let bytes = loop {
        let snapshot = build_compact_snapshot(&cfg.catalog_tag, profile_id, &rows, &combat_screens);
        let Ok(payload) = serde_json::to_string(&snapshot) else {
            return false;
        };
        let (checksum_hi, checksum_lo) = payload_checksum(payload.as_bytes());
        let envelope = PersistedRankingEnvelope {
            format_version: RANKING_CACHE_FORMAT_VERSION,
            engine_version: RANKING_ENGINE_VERSION,
            checksum_hi,
            checksum_lo,
            payload,
        };
        let Ok(encoded) = serde_json::to_vec(&envelope) else {
            return false;
        };
        if encoded.len() as u64 <= cfg.max_file_bytes {
            break encoded;
        }
        if rows.is_empty() && combat_screens.is_empty() {
            return false;
        }
        if rows.len() >= combat_screens.len() && !rows.is_empty() {
            let drop_n = (rows.len() / 2).max(1);
            rows.drain(..drop_n);
        } else {
            let drop_n = (combat_screens.len() / 2).max(1);
            combat_screens.drain(..drop_n);
        }
    };

    if fs::create_dir_all(&cfg.dir).is_err() {
        return false;
    }
    if let Ok(meta) = fs::symlink_metadata(&path)
        && (meta.file_type().is_symlink() || !meta.file_type().is_file())
    {
        return false;
    }
    let Ok(mut tmp) = TempFileBuilder::new()
        .prefix(".mi2-rankcache-")
        .suffix(".tmp")
        .tempfile_in(&cfg.dir)
    else {
        return false;
    };
    if tmp.write_all(&bytes).is_err()
        || tmp.flush().is_err()
        || tmp.as_file().sync_all().is_err()
    {
        return false;
    }
    if let Ok(meta) = fs::symlink_metadata(&path)
        && (meta.file_type().is_symlink() || !meta.file_type().is_file())
    {
        return false;
    }
    tmp.persist(&path).is_ok()
}

/// Deletes any persisted ranking row cache files whose parsed profile ID equals `profile_id`
/// exactly (e.g. deleting `"hero"` never removes `"second_hero"`).
pub(crate) fn delete_profile_snapshots(dir: &Path, profile_id: &str) {
    let Some(clean) = validate_profile_cache_id(profile_id) else {
        return;
    };
    if !validate_cache_dir(dir) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if parse_snapshot_profile_id(name_str) == Some(clean) {
            let p = entry.path();
            if let Ok(meta) = fs::symlink_metadata(&p)
                && !meta.file_type().is_symlink()
                && meta.file_type().is_file()
            {
                let _ = fs::remove_file(&p);
            }
        }
    }
}

/// Deletes all persisted ranking row cache files in `dir`.
pub(crate) fn delete_all_snapshots(dir: &Path) {
    if !validate_cache_dir(dir) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if parse_snapshot_profile_id(name_str).is_some() {
            let p = entry.path();
            if let Ok(meta) = fs::symlink_metadata(&p)
                && !meta.file_type().is_symlink()
                && meta.file_type().is_file()
            {
                let _ = fs::remove_file(&p);
            }
        }
    }
}
