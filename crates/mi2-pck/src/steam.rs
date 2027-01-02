use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{PckArchive, PckError};

const MELVOR_APP_ID: &str = "3218350";
const MELVOR_APP_FOLDERS: &[&str] = &["Melvor Idle 2", "MelvorIdle2", "Melvor Idle 2 Playtest"];
const LINUX_BINARY_NAMES: &[&str] = &["MelvorIdle2.x86_64", "Melvor Idle 2.x86_64"];
const WINDOWS_BINARY_NAMES: &[&str] = &[
    "MelvorIdle2.exe",
    "Melvor Idle 2.exe",
    "MelvorIdle2.windows.x86_64.exe",
];
const MACOS_APP_BUNDLE_NAMES: &[&str] = &[
    "Melvor Idle 2.app",
    "MelvorIdle2.app",
    "Melvor Idle 2 Playtest.app",
];
const MACOS_BINARY_NAMES: &[&str] = &["MelvorIdle2", "Melvor Idle 2"];
const SIBLING_PCK_NAMES: &[&str] = &["MelvorIdle2.pck", "Melvor Idle 2.pck"];
const MAX_STEAM_META_FILE_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SteamPlatform {
    Linux,
    Windows,
    MacOS,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MelvorInstall {
    pub root_dir: PathBuf,
    pub binary_path: PathBuf,
    pub platform: SteamPlatform,
}

/// Parses a Steam `libraryfolders.vdf` file and extracts all Steam library root paths.
///
/// Handles escaped Windows backslashes (`C:\\Program Files (x86)\\Steam`, `D:\\SteamLibrary`),
/// Linux paths (`/mnt/NVME`), arbitrary tab/space whitespace, and CRLF/LF line endings.
pub fn parse_library_folders_vdf(contents: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut seen = HashSet::new();

    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        let tokens = parse_vdf_quoted_tokens(line);
        if tokens.len() >= 2 && tokens[0].eq_ignore_ascii_case("path") {
            let unescaped = unescape_vdf_string(&tokens[1]);
            if !unescaped.is_empty() && !unescaped.contains('\0') && seen.insert(unescaped.clone())
            {
                paths.push(PathBuf::from(unescaped));
            }
        }
    }

    paths
}

fn is_safe_installdir_name(dir: &str) -> bool {
    if dir.is_empty()
        || dir.contains('\0')
        || dir.contains('/')
        || dir.contains('\\')
        || (dir.len() >= 2 && dir.as_bytes()[0].is_ascii_alphabetic() && dir.as_bytes()[1] == b':')
    {
        return false;
    }
    let mut comps = Path::new(dir).components();
    matches!(
        (comps.next(), comps.next()),
        (Some(Component::Normal(_)), None)
    )
}

fn read_text_file_capped(path: &Path, max_bytes: u64) -> Option<String> {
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
    String::from_utf8(buf).ok()
}

/// Extracts `"installdir"` from a Steam `appmanifest_<appid>.acf` file.
///
/// Rejects path traversal, path separators, NUL bytes, drive-prefixed paths, and any value
/// that is not a single normal directory name component.
pub fn parse_appmanifest_installdir(contents: &str) -> Option<String> {
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        let tokens = parse_vdf_quoted_tokens(line);
        if tokens.len() >= 2 && tokens[0].eq_ignore_ascii_case("installdir") {
            let dir = unescape_vdf_string(&tokens[1]);
            return is_safe_installdir_name(&dir).then_some(dir);
        }
    }
    None
}

fn parse_vdf_quoted_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '/' && chars.peek() == Some(&'/') {
            break;
        }
        if c == '"' {
            let mut buf = String::new();
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    buf.push('\\');
                    if let Some(next_ch) = chars.next() {
                        buf.push(next_ch);
                    }
                } else if ch == '"' {
                    break;
                } else {
                    buf.push(ch);
                }
            }
            tokens.push(buf);
        }
    }

    tokens
}

fn unescape_vdf_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Detects a local Melvor Idle 2 Steam installation (strictly read-only).
///
/// If `custom_dir` is provided, accepts:
/// - the game executable or `.pck` file directly,
/// - the `Melvor Idle 2` game folder, or
/// - a Steam root / SteamLibrary / `steamapps` / `common` folder (scanning `libraryfolders.vdf`
///   and `appmanifest_3218350.acf` inside it).
///
/// Otherwise, scans standard platform Steam roots, Windows registry keys, `libraryfolders.vdf`,
/// `appmanifest_3218350.acf`, and common secondary library drives.
pub fn detect_melvor_install(custom_dir: Option<&Path>) -> Result<MelvorInstall, PckError> {
    if let Some(dir) = custom_dir {
        if let Some(install) = resolve_install_from_path(dir) {
            return Ok(install);
        }
        // User may have picked their Steam root, SteamLibrary, `steamapps`, or `common` folder.
        let mut custom_libs = Vec::new();
        let mut seen = HashSet::new();
        collect_steam_libraries(dir, &mut custom_libs, &mut seen);
        for lib in &custom_libs {
            if let Some(install) = find_install_in_library(lib) {
                return Ok(install);
            }
        }
        // Also check direct child folders if user selected `steamapps/common` or `steamapps`.
        for folder in MELVOR_APP_FOLDERS {
            if let Some(install) = resolve_install_from_path(&dir.join(folder)) {
                return Ok(install);
            }
            if let Some(install) = resolve_install_from_path(&dir.join("common").join(folder)) {
                return Ok(install);
            }
        }
        if let Some(acf) = read_text_file_capped(
            &dir.join(format!("appmanifest_{MELVOR_APP_ID}.acf")),
            MAX_STEAM_META_FILE_BYTES,
        ) && let Some(installdir) = parse_appmanifest_installdir(&acf)
            && let Some(install) = resolve_install_from_path(&dir.join("common").join(installdir))
        {
            return Ok(install);
        }

        return Err(PckError::InstallNotFound(format!(
            "Melvor Idle 2 executable or .pck not found at {}",
            dir.display()
        )));
    }

    let mut candidate_libraries = Vec::new();
    let mut seen_libs = HashSet::new();

    for steam_root in platform_steam_roots() {
        collect_steam_libraries(&steam_root, &mut candidate_libraries, &mut seen_libs);
    }

    for lib in &candidate_libraries {
        if let Some(install) = find_install_in_library(lib) {
            return Ok(install);
        }
    }

    let searched_preview = candidate_libraries
        .iter()
        .take(6)
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join(", ");
    Err(PckError::InstallNotFound(format!(
        "Could not locate Melvor Idle 2 across {} Steam library path(s) [{}]. Click 'Steam Folder' and select your Steam or Melvor Idle 2 install directory.",
        candidate_libraries.len(),
        searched_preview
    )))
}

fn collect_steam_libraries(steam_root: &Path, out: &mut Vec<PathBuf>, seen: &mut HashSet<PathBuf>) {
    if seen.insert(steam_root.to_path_buf()) {
        out.push(steam_root.to_path_buf());
    }
    for vdf_rel in [
        Path::new("steamapps").join("libraryfolders.vdf"),
        Path::new("config").join("libraryfolders.vdf"),
        PathBuf::from("libraryfolders.vdf"),
    ] {
        let vdf_path = steam_root.join(vdf_rel);
        if let Some(vdf_contents) = read_text_file_capped(&vdf_path, MAX_STEAM_META_FILE_BYTES) {
            for lib in parse_library_folders_vdf(&vdf_contents) {
                if seen.insert(lib.clone()) {
                    out.push(lib);
                }
            }
        }
    }
}

fn find_install_in_library(lib: &Path) -> Option<MelvorInstall> {
    let steamapps = lib.join("steamapps");
    let manifest_path = steamapps.join(format!("appmanifest_{MELVOR_APP_ID}.acf"));
    if let Some(acf) = read_text_file_capped(&manifest_path, MAX_STEAM_META_FILE_BYTES)
        && let Some(installdir) = parse_appmanifest_installdir(&acf)
        && let Some(install) = resolve_install_from_path(&steamapps.join("common").join(installdir))
    {
        return Some(install);
    }

    for folder in MELVOR_APP_FOLDERS {
        let game_dir = steamapps.join("common").join(folder);
        if let Some(install) = resolve_install_from_path(&game_dir) {
            return Some(install);
        }
    }
    None
}

fn find_sibling_pck(dir: &Path, stem: Option<&str>) -> Option<PathBuf> {
    if let Some(s) = stem {
        let exact = dir.join(format!("{s}.pck"));
        if exact.is_file() && PckArchive::open(&exact).is_ok() {
            return Some(exact);
        }
    }
    for name in SIBLING_PCK_NAMES {
        let candidate = dir.join(name);
        if candidate.is_file() && PckArchive::open(&candidate).is_ok() {
            return Some(candidate);
        }
    }
    // Fallback: any valid `.pck` file in the directory (largest first)
    let mut pcks: Vec<(u64, PathBuf)> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("pck"))
        })
        .map(|p| {
            let len = fs::metadata(&p).map_or(0, |m| m.len());
            (len, p)
        })
        .collect();
    pcks.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (_, p) in &pcks {
        if PckArchive::open(p).is_ok() {
            return Some(p.clone());
        }
    }
    None
}

fn is_ignored_helper_exe(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    lower.contains("unins")
        || lower.contains("crash")
        || lower.contains("redist")
        || lower.contains("dxsetup")
        || lower.contains("vcredist")
        || lower.contains("dotnet")
        || lower.contains("console")
}

fn resolve_macos_app_bundle(app_dir: &Path) -> Option<MelvorInstall> {
    if !app_dir.is_dir() {
        return None;
    }
    let contents = app_dir.join("Contents");
    let resources_dir = contents.join("Resources");
    if resources_dir.is_dir()
        && let Some(pck) = find_sibling_pck(&resources_dir, None)
    {
        return Some(MelvorInstall {
            root_dir: app_dir.to_path_buf(),
            binary_path: pck,
            platform: SteamPlatform::MacOS,
        });
    }
    let macos_dir = contents.join("MacOS");
    if macos_dir.is_dir() {
        for name in MACOS_BINARY_NAMES {
            let candidate = macos_dir.join(name);
            if candidate.is_file() && PckArchive::open(&candidate).is_ok() {
                return Some(MelvorInstall {
                    root_dir: app_dir.to_path_buf(),
                    binary_path: candidate,
                    platform: SteamPlatform::MacOS,
                });
            }
        }
        let mut bins: Vec<(u64, PathBuf)> = fs::read_dir(&macos_dir)
            .ok()?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_file())
            .map(|p| {
                let len = fs::metadata(&p).map_or(0, |m| m.len());
                (len, p)
            })
            .collect();
        bins.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        for (_, candidate) in &bins {
            if PckArchive::open(candidate).is_ok() {
                return Some(MelvorInstall {
                    root_dir: app_dir.to_path_buf(),
                    binary_path: candidate.clone(),
                    platform: SteamPlatform::MacOS,
                });
            }
        }
    }
    None
}

fn find_macos_app_bundle_in_dir(dir: &Path) -> Option<MelvorInstall> {
    for name in MACOS_APP_BUNDLE_NAMES {
        let candidate = dir.join(name);
        if candidate.is_dir()
            && let Some(install) = resolve_macos_app_bundle(&candidate)
        {
            return Some(install);
        }
    }
    let mut apps: Vec<PathBuf> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
        })
        .collect();
    apps.sort();
    for app in &apps {
        if let Some(install) = resolve_macos_app_bundle(app) {
            return Some(install);
        }
    }
    None
}

fn resolve_install_from_path(path: &Path) -> Option<MelvorInstall> {
    if path.is_file() {
        let name = path.file_name()?.to_string_lossy();
        let root_dir = path.parent()?.to_path_buf();
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();

        let is_pck = ext.eq_ignore_ascii_case("pck");
        let is_exe = ext.eq_ignore_ascii_case("exe");
        let is_linux_bin = ext.eq_ignore_ascii_case("x86_64")
            || LINUX_BINARY_NAMES
                .iter()
                .any(|n| name.eq_ignore_ascii_case(n));

        // Handle macOS Mach-O executable picked inside `*.app/Contents/MacOS/<bin>`.
        if !is_pck && !is_exe && !is_linux_bin {
            let is_macos_bundle_bin = root_dir
                .file_name()
                .is_some_and(|n| n.eq_ignore_ascii_case("MacOS"))
                && root_dir
                    .parent()
                    .and_then(Path::file_name)
                    .is_some_and(|n| n.eq_ignore_ascii_case("Contents"));
            if is_macos_bundle_bin {
                let contents_dir = root_dir.parent()?;
                let app_dir = contents_dir.parent().unwrap_or(contents_dir);
                let resources_dir = contents_dir.join("Resources");
                let stem = path.file_stem().and_then(|s| s.to_str());
                let binary_path = if resources_dir.is_dir()
                    && let Some(pck) = find_sibling_pck(&resources_dir, stem)
                {
                    pck
                } else if PckArchive::open(path).is_ok() {
                    path.to_path_buf()
                } else {
                    return None;
                };
                return Some(MelvorInstall {
                    root_dir: app_dir.to_path_buf(),
                    binary_path,
                    platform: SteamPlatform::MacOS,
                });
            }
            return None;
        }

        let platform = if is_exe {
            SteamPlatform::Windows
        } else if is_linux_bin {
            SteamPlatform::Linux
        } else {
            infer_platform_in_dir(&root_dir)
        };

        // For non-embedded Godot exports where a sibling `.pck` holds the pack data next to the
        // executable, prefer the sibling `.pck` when present; otherwise verify that the selected
        // file itself is a readable Godot PCK archive.
        let binary_path = if !is_pck {
            let stem = path.file_stem().and_then(|s| s.to_str());
            if let Some(pck) = find_sibling_pck(&root_dir, stem) {
                pck
            } else if PckArchive::open(path).is_ok() {
                path.to_path_buf()
            } else {
                return None;
            }
        } else if PckArchive::open(path).is_ok() {
            path.to_path_buf()
        } else {
            return None;
        };

        let root_dir = if platform == SteamPlatform::MacOS
            && let Some(app_dir) = enclosing_macos_app_bundle(&root_dir)
        {
            app_dir
        } else {
            root_dir
        };

        return Some(MelvorInstall {
            root_dir,
            binary_path,
            platform,
        });
    }

    if !path.is_dir() {
        return None;
    }

    // 0. If user selected a macOS `.app` bundle directly, resolve inside it.
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
    {
        return resolve_macos_app_bundle(path);
    }

    // 1. Prefer a sibling `.pck` when present (non-embedded Godot export).
    if let Some(pck) = find_sibling_pck(path, None) {
        let platform = infer_platform_in_dir(path);
        let root_dir = if platform == SteamPlatform::MacOS
            && let Some(app_dir) = enclosing_macos_app_bundle(path)
        {
            app_dir
        } else {
            path.to_path_buf()
        };
        return Some(MelvorInstall {
            root_dir,
            binary_path: pck,
            platform,
        });
    }

    // 1b. On macOS, prioritize `.app` bundles inside the game directory.
    if cfg!(target_os = "macos")
        && let Some(install) = find_macos_app_bundle_in_dir(path)
    {
        return Some(install);
    }

    // 2. Check known executable names on the current platform first, then cross-platform.
    let mut known_checks: Vec<(&str, SteamPlatform)> = Vec::new();
    if cfg!(windows) {
        for &n in WINDOWS_BINARY_NAMES {
            known_checks.push((n, SteamPlatform::Windows));
        }
        for &n in LINUX_BINARY_NAMES {
            known_checks.push((n, SteamPlatform::Linux));
        }
    } else {
        for &n in LINUX_BINARY_NAMES {
            known_checks.push((n, SteamPlatform::Linux));
        }
        for &n in WINDOWS_BINARY_NAMES {
            known_checks.push((n, SteamPlatform::Windows));
        }
    }

    for (binary_name, platform) in known_checks {
        let candidate = path.join(binary_name);
        if candidate.is_file() && PckArchive::open(&candidate).is_ok() {
            return Some(MelvorInstall {
                root_dir: path.to_path_buf(),
                binary_path: candidate,
                platform,
            });
        }
    }

    // 2b. On non-macOS hosts, also check `.app` bundles for cross-platform installs/tests.
    if !cfg!(target_os = "macos")
        && let Some(install) = find_macos_app_bundle_in_dir(path)
    {
        return Some(install);
    }

    // 3. Dynamic scan: find any `.exe` or `.x86_64` in `path` containing a valid Godot PCK
    //    (largest file first so the main game executable is checked first regardless of filename).
    let mut dynamic_candidates: Vec<(u64, PathBuf, SteamPlatform)> = fs::read_dir(path)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let p = entry.path();
            if !p.is_file() {
                return None;
            }
            let fname = p.file_name()?.to_string_lossy();
            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or_default();
            let platform = if ext.eq_ignore_ascii_case("exe") && !is_ignored_helper_exe(&fname) {
                SteamPlatform::Windows
            } else if ext.eq_ignore_ascii_case("x86_64") {
                SteamPlatform::Linux
            } else {
                return None;
            };
            let len = fs::metadata(&p).map_or(0, |m| m.len());
            Some((len, p, platform))
        })
        .collect();
    dynamic_candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));

    for (_, candidate, platform) in &dynamic_candidates {
        if PckArchive::open(candidate).is_ok() {
            return Some(MelvorInstall {
                root_dir: path.to_path_buf(),
                binary_path: candidate.clone(),
                platform: *platform,
            });
        }
    }

    None
}

fn enclosing_macos_app_bundle(dir: &Path) -> Option<PathBuf> {
    let comps: Vec<_> = dir.components().collect();
    let mut built = PathBuf::new();
    let mut matched = None;
    for (idx, comp) in comps.iter().enumerate() {
        built.push(comp.as_os_str());
        let is_app = Path::new(comp.as_os_str())
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"));
        if is_app
            && comps
                .get(idx + 1)
                .is_some_and(|next| next.as_os_str().eq_ignore_ascii_case("Contents"))
        {
            matched = Some(built.clone());
        }
    }
    matched
}

fn infer_platform_in_dir(dir: &Path) -> SteamPlatform {
    let has_any_app = || {
        fs::read_dir(dir).ok().is_some_and(|rd| {
            rd.flatten().any(|e| {
                e.path().is_dir()
                    && e.path()
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
            })
        })
    };
    let has_any_exe = || {
        fs::read_dir(dir).ok().is_some_and(|rd| {
            rd.flatten().any(|e| {
                e.path().is_file()
                    && e.path()
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
            })
        })
    };
    if WINDOWS_BINARY_NAMES.iter().any(|n| dir.join(n).is_file()) {
        SteamPlatform::Windows
    } else if LINUX_BINARY_NAMES.iter().any(|n| dir.join(n).is_file()) {
        SteamPlatform::Linux
    } else if enclosing_macos_app_bundle(dir).is_some() || has_any_app() {
        SteamPlatform::MacOS
    } else if cfg!(windows) || has_any_exe() {
        SteamPlatform::Windows
    } else if cfg!(target_os = "macos") {
        SteamPlatform::MacOS
    } else {
        SteamPlatform::Linux
    }
}

fn platform_steam_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();

    if let Ok(env_dir) = std::env::var("STEAM_DIR")
        && !env_dir.is_empty()
    {
        roots.push(PathBuf::from(env_dir));
    }

    #[cfg(target_os = "linux")]
    {
        if let Some(home) = dirs::home_dir() {
            roots.push(home.join(".local/share/Steam"));
            roots.push(home.join(".steam/steam"));
            roots.push(home.join(".steam/root"));
            roots.push(home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam"));
        }
    }

    #[cfg(windows)]
    {
        use winreg::RegKey;
        use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

        if let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\Valve\\Steam") {
            if let Ok(path) = key.get_value::<String, _>("SteamPath") {
                roots.push(PathBuf::from(path));
            }
            if let Ok(exe) = key.get_value::<String, _>("SteamExe")
                && let Some(parent) = Path::new(&exe).parent()
            {
                roots.push(parent.to_path_buf());
            }
        }
        if let Ok(key) =
            RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey("SOFTWARE\\WOW6432Node\\Valve\\Steam")
            && let Ok(path) = key.get_value::<String, _>("InstallPath")
        {
            roots.push(PathBuf::from(path));
        }
        if let Ok(key) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey("SOFTWARE\\Valve\\Steam")
            && let Ok(path) = key.get_value::<String, _>("InstallPath")
        {
            roots.push(PathBuf::from(path));
        }

        // Standard Windows Steam & SteamLibrary fallback locations across common drives
        for drive in ['C', 'D', 'E', 'F', 'G', 'H'] {
            let candidates = [
                format!(r"{drive}:\Program Files (x86)\Steam"),
                format!(r"{drive}:\Program Files\Steam"),
                format!(r"{drive}:\Steam"),
                format!(r"{drive}:\SteamLibrary"),
                format!(r"{drive}:\Games\Steam"),
                format!(r"{drive}:\Games\SteamLibrary"),
            ];
            for c in candidates {
                let p = PathBuf::from(c);
                if p.is_dir() {
                    roots.push(p);
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = dirs::home_dir() {
            roots.push(home.join("Library/Application Support/Steam"));
        }
        if let Ok(volumes) = fs::read_dir("/Volumes") {
            let mut vol_paths: Vec<PathBuf> = volumes
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name();
                    let name_str = name.to_string_lossy();
                    if name_str.starts_with('.') {
                        return None;
                    }
                    let p = e.path();
                    p.is_dir().then_some(p)
                })
                .collect();
            vol_paths.sort();
            for vol in vol_paths {
                for sub in ["SteamLibrary", "Steam"] {
                    let cand = vol.join(sub);
                    if cand.is_dir() {
                        roots.push(cand);
                    }
                }
            }
        }
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        if let Some(home) = dirs::home_dir() {
            roots.push(home.join("Library/Application Support/Steam"));
        }
    }

    roots
}
