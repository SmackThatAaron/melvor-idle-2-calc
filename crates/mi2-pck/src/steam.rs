use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::PckError;

const MELVOR_APP_FOLDER: &str = "Melvor Idle 2";
const LINUX_BINARY_NAME: &str = "MelvorIdle2.x86_64";
const WINDOWS_BINARY_NAME: &str = "MelvorIdle2.exe";
const SIBLING_PCK_NAME: &str = "MelvorIdle2.pck";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SteamPlatform {
    Linux,
    Windows,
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
            if !unescaped.is_empty() && seen.insert(unescaped.clone()) {
                paths.push(PathBuf::from(unescaped));
            }
        }
    }

    paths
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
/// If `custom_dir` is provided, checks that directory (or binary file path directly) for
/// `MelvorIdle2.x86_64` or `MelvorIdle2.exe`. Otherwise, scans standard platform Steam roots
/// and all library folders listed in `steamapps/libraryfolders.vdf`.
pub fn detect_melvor_install(custom_dir: Option<&Path>) -> Result<MelvorInstall, PckError> {
    if let Some(dir) = custom_dir {
        return resolve_install_from_path(dir).ok_or_else(|| {
            PckError::InstallNotFound(format!(
                "Melvor Idle 2 binary ({LINUX_BINARY_NAME}, {WINDOWS_BINARY_NAME}, or {SIBLING_PCK_NAME}) not found at {}",
                dir.display()
            ))
        });
    }

    let mut candidate_libraries = Vec::new();
    let mut seen_libs = HashSet::new();

    for steam_root in platform_steam_roots() {
        if seen_libs.insert(steam_root.clone()) {
            candidate_libraries.push(steam_root.clone());
        }
        let vdf_path = steam_root.join("steamapps").join("libraryfolders.vdf");
        if let Ok(vdf_contents) = fs::read_to_string(&vdf_path) {
            for lib in parse_library_folders_vdf(&vdf_contents) {
                if seen_libs.insert(lib.clone()) {
                    candidate_libraries.push(lib);
                }
            }
        }
    }

    for lib in &candidate_libraries {
        let game_dir = lib.join("steamapps").join("common").join(MELVOR_APP_FOLDER);
        if let Some(install) = resolve_install_from_path(&game_dir) {
            return Ok(install);
        }
    }

    Err(PckError::InstallNotFound(format!(
        "Could not locate Melvor Idle 2 across {} Steam library path(s)",
        candidate_libraries.len()
    )))
}

fn resolve_install_from_path(path: &Path) -> Option<MelvorInstall> {
    if path.is_file() {
        let name = path.file_name()?.to_string_lossy();
        let root_dir = path.parent()?.to_path_buf();
        let platform = if name.eq_ignore_ascii_case(WINDOWS_BINARY_NAME) {
            SteamPlatform::Windows
        } else if name.eq_ignore_ascii_case(LINUX_BINARY_NAME) {
            SteamPlatform::Linux
        } else if path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pck"))
        {
            infer_platform_in_dir(&root_dir)
        } else {
            return None;
        };

        // For non-embedded Godot exports where a sibling `MelvorIdle2.pck` holds the pack data
        // next to the executable, point directly at the sibling `.pck`.
        let binary_path = if !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pck"))
        {
            let sibling_pck = root_dir.join(SIBLING_PCK_NAME);
            if sibling_pck.is_file() {
                sibling_pck
            } else {
                path.to_path_buf()
            }
        } else {
            path.to_path_buf()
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

    // Prefer a sibling `MelvorIdle2.pck` when present (non-embedded Godot export).
    let sibling_pck = path.join(SIBLING_PCK_NAME);
    if sibling_pck.is_file() {
        return Some(MelvorInstall {
            root_dir: path.to_path_buf(),
            binary_path: sibling_pck,
            platform: infer_platform_in_dir(path),
        });
    }

    let checks: &[(&str, SteamPlatform)] = if cfg!(windows) {
        &[
            (WINDOWS_BINARY_NAME, SteamPlatform::Windows),
            (LINUX_BINARY_NAME, SteamPlatform::Linux),
        ]
    } else {
        &[
            (LINUX_BINARY_NAME, SteamPlatform::Linux),
            (WINDOWS_BINARY_NAME, SteamPlatform::Windows),
        ]
    };

    for &(binary_name, platform) in checks {
        let candidate = path.join(binary_name);
        if candidate.is_file() {
            return Some(MelvorInstall {
                root_dir: path.to_path_buf(),
                binary_path: candidate,
                platform,
            });
        }
    }

    None
}

fn infer_platform_in_dir(dir: &Path) -> SteamPlatform {
    if dir.join(WINDOWS_BINARY_NAME).is_file() {
        SteamPlatform::Windows
    } else if dir.join(LINUX_BINARY_NAME).is_file() {
        SteamPlatform::Linux
    } else if cfg!(windows) {
        SteamPlatform::Windows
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

        if let Ok(key) = RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\Valve\\Steam")
            && let Ok(path) = key.get_value::<String, _>("SteamPath")
        {
            roots.push(PathBuf::from(path));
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
        roots.push(PathBuf::from(r"C:\Program Files (x86)\Steam"));
        roots.push(PathBuf::from(r"C:\Program Files\Steam"));
    }

    #[cfg(not(any(target_os = "linux", windows)))]
    {
        if let Some(home) = dirs::home_dir() {
            roots.push(home.join("Library/Application Support/Steam"));
        }
    }

    roots
}
