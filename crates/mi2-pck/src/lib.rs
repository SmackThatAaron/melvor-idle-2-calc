pub mod ctex;
pub mod pck;
pub mod po;
pub mod steam;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::ctex::decode_ctex_payload;
use crate::pck::{
    EN_GB_PO_ENTRY_PATH, GameFingerprint, MELVOR_BASE_ENTRY_PATH, PckArchive, bytes_to_lower_hex,
};
use crate::steam::MelvorInstall;

const MANIFEST_FILE_NAME: &str = "bundle_manifest.json";
const BUNDLE_SCHEMA_VERSION: u32 = 2;
const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;
const MELVOR_BASE_FILE_NAME: &str = "MelvorBase.json";
const EN_GB_PO_FILE_NAME: &str = "en_GB.po";
const ICONS_DIR_NAME: &str = "icons";

#[derive(Debug, Error)]
pub enum PckError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("Melvor Idle 2 installation not found: {0}")]
    InstallNotFound(String),
    #[error("invalid or missing Godot PCK magic (GDPC)")]
    InvalidMagic,
    #[error("unsupported Godot PCK format version: {0} (expected 4)")]
    UnsupportedFormat(u32),
    #[error("Godot PCK archive or entry is encrypted")]
    EncryptedArchive,
    #[error("PCK entry not found: {0}")]
    EntryNotFound(String),
    #[error("corrupt PCK archive: {0}")]
    CorruptArchive(String),
    #[error("invalid GST2 .ctex texture: {0}")]
    InvalidCtex(String),
    #[error("unsupported GST2 .ctex data format: {0}")]
    UnsupportedCtexFormat(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedBundle {
    pub fingerprint: GameFingerprint,
    pub melvor_base_json: PathBuf,
    pub en_gb_po: PathBuf,
    pub icon_manifest: HashMap<String, PathBuf>,
}

#[derive(Debug, Serialize, Deserialize)]
struct CachedBundleManifest {
    #[serde(default)]
    schema_version: u32,
    fingerprint: GameFingerprint,
    icons: HashMap<String, String>,
}

/// Extracts `MelvorBase.json`, `Locale/en_GB.po`, and all referenced `.ctex` game icons
/// (losslessly unwrapped to `.webp`/`.png`) from a local Melvor Idle 2 Steam install into
/// `cache_dir`, indexed by `res://` asset path.
///
/// Caches by [`GameFingerprint`] so repeated calls against an unchanged binary skip extraction.
pub fn extract_game_bundle(
    install: &MelvorInstall,
    cache_dir: &Path,
) -> Result<ExtractedBundle, PckError> {
    let archive = PckArchive::open(&install.binary_path)?;
    let fingerprint = archive.fingerprint()?;

    let melvor_base_path = cache_dir.join(MELVOR_BASE_FILE_NAME);
    let en_gb_po_path = cache_dir.join(EN_GB_PO_FILE_NAME);
    let icons_dir = cache_dir.join(ICONS_DIR_NAME);
    let manifest_path = cache_dir.join(MANIFEST_FILE_NAME);

    // Fast path: reuse cached bundle if fingerprint matches and expected files exist.
    if let Some(cached) = try_load_cached_bundle(
        &manifest_path,
        &fingerprint,
        &melvor_base_path,
        &en_gb_po_path,
        &icons_dir,
    ) {
        return Ok(cached);
    }

    remove_non_real_icons_dir(&icons_dir)?;
    fs::create_dir_all(&icons_dir)?;

    let melvor_base_bytes = archive.read_entry(MELVOR_BASE_ENTRY_PATH)?;
    write_atomic(&melvor_base_path, &melvor_base_bytes, true)?;

    let en_gb_po_bytes = archive.read_entry(EN_GB_PO_ENTRY_PATH)?;
    write_atomic(&en_gb_po_path, &en_gb_po_bytes, true)?;

    // Gather all icon `res://` paths referenced in MelvorBase.json + C#-referenced `Assets/Icons/`.
    let melvor_base_text = std::str::from_utf8(&melvor_base_bytes).map_err(|e| {
        PckError::CorruptArchive(format!("MelvorBase.json is not valid UTF-8: {e}"))
    })?;
    let mut res_paths = collect_referenced_icon_paths(melvor_base_text);
    for entry in archive.list_entries() {
        if let Some(base) = entry.path.strip_suffix(".import")
            && base.starts_with("Assets/Icons/")
            && is_icon_extension(base)
        {
            res_paths.insert(format!("res://{base}"));
        }
    }

    let mut icon_manifest = HashMap::with_capacity(res_paths.len());
    let mut cached_icons = HashMap::with_capacity(res_paths.len());

    for res_path in res_paths {
        let Some(rel_asset) = res_path.strip_prefix("res://") else {
            continue;
        };
        let import_entry_path = format!("{rel_asset}.import");
        let import_bytes = match archive.read_entry(&import_entry_path) {
            Ok(bytes) => bytes,
            Err(PckError::EntryNotFound(_)) => continue,
            Err(err) => return Err(err),
        };
        let Ok(import_text) = std::str::from_utf8(&import_bytes) else {
            continue;
        };
        let Some(ctex_rel_path) = parse_godot_import_ctex_path(import_text) else {
            continue;
        };
        let ctex_bytes = match archive.read_entry(&ctex_rel_path) {
            Ok(bytes) => bytes,
            Err(PckError::EntryNotFound(_)) => continue,
            Err(err) => return Err(err),
        };

        let decoded = match decode_ctex_payload(&ctex_bytes) {
            Ok(icon) => icon,
            // Cleanly skip non-WebP/PNG textures (e.g., raw uncompressed `.ctex` or non-image assets).
            Err(PckError::UnsupportedCtexFormat(_) | PckError::InvalidCtex(_)) => continue,
            Err(err) => return Err(err),
        };

        let mut hasher = Md5::new();
        hasher.update(res_path.as_bytes());
        hasher.update(b"\0");
        hasher.update(&decoded.bytes);
        let digest = hasher.finalize();
        let filename = format!("{}.{}", bytes_to_lower_hex(&digest), decoded.ext);
        let disk_path = icons_dir.join(&filename);
        // Atomic temp-file + rename prevents torn reads and cross-thread collisions without issuing
        // thousands of per-icon fsync() flushes; durability is fenced by `bundle_manifest.json`.
        write_atomic(&disk_path, &decoded.bytes, false)?;

        cached_icons.insert(res_path.clone(), filename);
        icon_manifest.insert(res_path, disk_path);
    }

    let cached_manifest = CachedBundleManifest {
        schema_version: BUNDLE_SCHEMA_VERSION,
        fingerprint: fingerprint.clone(),
        icons: cached_icons,
    };
    let manifest_bytes = serde_json::to_vec(&cached_manifest)?;
    write_atomic(&manifest_path, &manifest_bytes, true)?;

    prune_orphaned_icons(&icons_dir, &cached_manifest.icons);

    Ok(ExtractedBundle {
        fingerprint,
        melvor_base_json: melvor_base_path,
        en_gb_po: en_gb_po_path,
        icon_manifest,
    })
}

fn is_real_dir(ft: fs::FileType) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        ft.is_dir() && !ft.is_symlink() && !ft.is_symlink_dir()
    }
    #[cfg(not(windows))]
    {
        ft.is_dir() && !ft.is_symlink()
    }
}

fn remove_non_real_icons_dir(icons_dir: &Path) -> Result<(), PckError> {
    let Ok(meta) = fs::symlink_metadata(icons_dir) else {
        return Ok(());
    };
    let ft = meta.file_type();
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        if ft.is_symlink_dir() {
            fs::remove_dir(icons_dir)?;
        } else if ft.is_symlink() || ft.is_symlink_file() || ft.is_file() {
            fs::remove_file(icons_dir)?;
        }
    }
    #[cfg(not(windows))]
    {
        if ft.is_symlink() || ft.is_file() {
            fs::remove_file(icons_dir)?;
        }
    }
    Ok(())
}

fn try_load_cached_bundle(
    manifest_path: &Path,
    expected_fp: &GameFingerprint,
    melvor_base_path: &Path,
    en_gb_po_path: &Path,
    icons_dir: &Path,
) -> Option<ExtractedBundle> {
    if !fs::symlink_metadata(manifest_path).is_ok_and(|m| m.file_type().is_file())
        || !fs::symlink_metadata(melvor_base_path).is_ok_and(|m| m.file_type().is_file())
        || !fs::symlink_metadata(en_gb_po_path).is_ok_and(|m| m.file_type().is_file())
        || !fs::symlink_metadata(icons_dir).is_ok_and(|m| is_real_dir(m.file_type()))
    {
        return None;
    }
    let manifest_bytes = read_file_capped(manifest_path, MAX_MANIFEST_BYTES)?;
    let cached: CachedBundleManifest = serde_json::from_slice(&manifest_bytes).ok()?;
    if cached.schema_version != BUNDLE_SCHEMA_VERSION || &cached.fingerprint != expected_fp {
        return None;
    }

    let mut icon_manifest = HashMap::with_capacity(cached.icons.len());
    for (res_path, filename) in cached.icons {
        if !is_valid_icon_filename(&filename) {
            return None;
        }
        let disk_path = icons_dir.join(&filename);
        if !fs::symlink_metadata(&disk_path).is_ok_and(|m| m.file_type().is_file()) {
            return None;
        }
        icon_manifest.insert(res_path, disk_path);
    }

    Some(ExtractedBundle {
        fingerprint: cached.fingerprint,
        melvor_base_json: melvor_base_path.to_path_buf(),
        en_gb_po: en_gb_po_path.to_path_buf(),
        icon_manifest,
    })
}

fn collect_referenced_icon_paths(melvor_base_text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let bytes = melvor_base_text.as_bytes();
    let needle = b"res://";
    let mut pos = 0;

    while let Some(rel) = find_subslice(&bytes[pos..], needle) {
        let start = pos + rel;
        let mut end = start + needle.len();
        while end < bytes.len() {
            let b = bytes[end];
            if b == b'"' || b == b'[' || b == b']' || b == b'\\' || b < 0x20 {
                break;
            }
            end += 1;
        }
        let candidate = &melvor_base_text[start..end];
        if !candidate.starts_with("res://Assets/Backgrounds/") && is_icon_extension(candidate) {
            found.insert(candidate.to_string());
        }
        pos = end;
    }

    found
}

fn prune_orphaned_icons(icons_dir: &Path, active_icons: &HashMap<String, String>) {
    if !fs::symlink_metadata(icons_dir).is_ok_and(|m| is_real_dir(m.file_type())) {
        return;
    }
    let active_files: HashSet<&str> = active_icons.values().map(String::as_str).collect();
    let Ok(entries) = fs::read_dir(icons_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with('.') || active_files.contains(name_str) {
            continue;
        }
        let path = entry.path();
        if let Ok(meta) = fs::symlink_metadata(&path)
            && meta.file_type().is_file()
        {
            let _ = fs::remove_file(&path);
        }
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn read_file_capped(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    if file.metadata().ok()?.len() > max_bytes {
        return None;
    }
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if (buf.len() as u64) > max_bytes {
        return None;
    }
    Some(buf)
}

fn is_valid_icon_filename(filename: &str) -> bool {
    if filename.is_empty()
        || filename.contains('\0')
        || filename.contains('/')
        || filename.contains('\\')
    {
        return false;
    }
    let mut components = Path::new(filename).components();
    matches!(
        (components.next(), components.next()),
        (Some(Component::Normal(_)), None)
    )
}

fn is_icon_extension(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".webp")
        || lower.ends_with(".jpg")
        || lower.ends_with(".svg")
}

fn parse_godot_import_ctex_path(import_text: &str) -> Option<String> {
    for line in import_text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("path=\"")
            && let Some(val) = rest.strip_suffix('"')
        {
            let rel = val.strip_prefix("res://").unwrap_or(val);
            if rel.ends_with(".ctex") {
                return Some(rel.to_string());
            }
        }
    }
    None
}

fn write_atomic(target: &Path, bytes: &[u8], durable: bool) -> Result<(), PckError> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let mut tmp = tempfile::Builder::new()
        .prefix(&format!(".{file_name}."))
        .suffix(".tmp")
        .tempfile_in(parent)?;
    tmp.write_all(bytes)?;
    if durable {
        tmp.as_file().sync_all()?;
    }
    tmp.persist(target).map_err(|err| PckError::Io(err.error))?;
    Ok(())
}
