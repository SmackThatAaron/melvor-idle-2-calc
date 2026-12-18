use std::collections::HashMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use tauri::http::{HeaderValue, Method, Request, Response, StatusCode, header};

pub const ICON_SCHEME: &str = "mi2icon";
pub const ICON_HOST: &str = "localhost";
const CACHE_CONTROL_IMMUTABLE: &str = "public, max-age=31536000, immutable";
const FORBIDDEN_ARTWORK_SUBSTR: &str = "missing_artwork";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub cache_control: Option<&'static str>,
    pub body: Vec<u8>,
}

impl IconResponse {
    fn forbidden(msg: &'static str) -> Self {
        Self {
            status: 403,
            content_type: "text/plain; charset=utf-8",
            cache_control: None,
            body: msg.as_bytes().to_vec(),
        }
    }

    fn not_found(msg: &'static str) -> Self {
        Self {
            status: 404,
            content_type: "text/plain; charset=utf-8",
            cache_control: None,
            body: msg.as_bytes().to_vec(),
        }
    }
}

/// Formats a flat cached icon filename as a `mi2icon://localhost/<filename>` URL.
pub fn format_icon_url(filename: &str) -> String {
    format!("{ICON_SCHEME}://{ICON_HOST}/{filename}")
}

/// Resolves a Godot `res://...` icon path against `icon_manifest` into a safe
/// `mi2icon://localhost/<hash>.<ext>` URL, rejecting `missing_artwork` and unsafe filenames.
pub fn resolve_icon_url(
    icon_manifest: &HashMap<String, PathBuf>,
    res_path: &str,
) -> Option<String> {
    if res_path.is_empty()
        || res_path
            .to_ascii_lowercase()
            .contains(FORBIDDEN_ARTWORK_SUBSTR)
    {
        return None;
    }
    let disk_path = icon_manifest.get(res_path)?;
    let filename = disk_path.file_name()?.to_str()?;
    validate_flat_icon_filename(filename).ok()?;
    Some(format_icon_url(filename))
}

/// Validates and serves a cached icon strictly from inside `icons_dir`.
///
/// Rejects path traversal (`..`, percent-encoded `%2e%2e`, `/` or `\` separators, null bytes,
/// drive letters, hidden files, non-image extensions, and symlinks escaping `icons_dir`) with
/// HTTP 403, and missing files with HTTP 404.
pub fn resolve_icon_response(icons_dir: &Path, request_uri_or_path: &str) -> IconResponse {
    let filename = match extract_and_validate_filename(request_uri_or_path) {
        Ok(name) => name,
        Err(404) => return IconResponse::not_found("icon not found"),
        Err(_) => return IconResponse::forbidden("forbidden icon path"),
    };

    let content_type = match content_type_for_filename(&filename) {
        Some(ct) => ct,
        None => return IconResponse::forbidden("unsupported icon extension"),
    };

    let canonical_root = match fs::canonicalize(icons_dir) {
        Ok(p) if p.is_dir() => p,
        _ => return IconResponse::not_found("icon cache directory not initialized"),
    };

    let candidate = icons_dir.join(&filename);
    let sym_meta = match fs::symlink_metadata(&candidate) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return IconResponse::not_found("icon not found");
        }
        Err(_) => return IconResponse::forbidden("icon access denied"),
    };

    // Never follow symlinks inside the icon cache directory.
    if sym_meta.file_type().is_symlink() || !sym_meta.file_type().is_file() {
        return IconResponse::forbidden("invalid icon entry");
    }

    let canonical_file = match fs::canonicalize(&candidate) {
        Ok(p) => p,
        Err(_) => return IconResponse::forbidden("icon path resolution failed"),
    };

    if !canonical_file.starts_with(&canonical_root)
        || canonical_file.parent() != Some(canonical_root.as_path())
    {
        return IconResponse::forbidden("path escapes icon cache directory");
    }

    match fs::read(&canonical_file) {
        Ok(body) => IconResponse {
            status: 200,
            content_type,
            cache_control: Some(CACHE_CONTROL_IMMUTABLE),
            body,
        },
        Err(e) if e.kind() == ErrorKind::NotFound => IconResponse::not_found("icon not found"),
        Err(_) => IconResponse::forbidden("failed to read icon"),
    }
}

/// Tauri v2 custom URI scheme handler for `mi2icon://localhost/<hash>.<ext>` (Linux/macOS)
/// and `http(s)://mi2icon.localhost/<hash>.<ext>` (Windows WebView2).
pub fn handle_tauri_icon_request(icons_dir: &Path, request: Request<Vec<u8>>) -> Response<Vec<u8>> {
    let method = request.method().clone();
    if method != Method::GET && method != Method::HEAD {
        return Response::builder()
            .status(StatusCode::METHOD_NOT_ALLOWED)
            .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
            .header(header::ALLOW, "GET, HEAD")
            .body(b"method not allowed".to_vec())
            .unwrap_or_else(|_| Response::new(Vec::new()));
    }

    let raw_uri = request.uri().to_string();
    let icon_resp = resolve_icon_response(icons_dir, &raw_uri);
    let status =
        StatusCode::from_u16(icon_resp.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let body_len = icon_resp.body.len();
    let body = if method == Method::HEAD {
        Vec::new()
    } else {
        icon_resp.body
    };

    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, icon_resp.content_type)
        .header(header::CONTENT_LENGTH, body_len.to_string())
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );

    if let Some(cc) = icon_resp.cache_control {
        builder = builder.header(header::CACHE_CONTROL, cc);
    }

    builder.body(body).unwrap_or_else(|_| {
        let mut fallback = Response::new(Vec::new());
        *fallback.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
        fallback
    })
}

fn extract_and_validate_filename(raw_input: &str) -> Result<String, u16> {
    // Strip query string and fragment if present.
    let without_frag = raw_input.split('#').next().unwrap_or(raw_input);
    let without_query = without_frag.split('?').next().unwrap_or(without_frag);

    // Normalize full custom protocol URLs across Linux/macOS (`mi2icon://localhost/<file>`)
    // and Windows WebView2 (`http://mi2icon.localhost/<file>` / `https://mi2icon.localhost/<file>`),
    // matching scheme and host case-insensitively per RFC 3986.
    let raw_rel = if let Some(after_scheme) =
        strip_prefix_ignore_ascii_case(without_query, "mi2icon://")
    {
        if let Some(rest) = strip_prefix_ignore_ascii_case(after_scheme, "localhost/") {
            rest
        } else if after_scheme.eq_ignore_ascii_case("localhost") {
            return Err(403);
        } else {
            after_scheme
        }
    } else if let Some(rest) =
        strip_prefix_ignore_ascii_case(without_query, "http://mi2icon.localhost/")
            .or_else(|| strip_prefix_ignore_ascii_case(without_query, "https://mi2icon.localhost/"))
    {
        rest
    } else if let Some(stripped) = without_query.strip_prefix('/') {
        stripped
    } else {
        without_query
    };

    // Fast pre-decode rejection of empty strings, raw separators, raw traversal, or NUL bytes.
    if raw_rel.is_empty()
        || raw_rel.contains("..")
        || raw_rel.contains('/')
        || raw_rel.contains('\\')
        || raw_rel.contains('\0')
        || raw_rel.contains(':')
    {
        return Err(403);
    }

    let decoded = percent_decode_strict(raw_rel).ok_or(403u16)?;
    validate_flat_icon_filename(&decoded)?;
    Ok(decoded)
}

fn validate_flat_icon_filename(filename: &str) -> Result<(), u16> {
    if filename.is_empty()
        || filename.len() > 160
        || filename.starts_with('.')
        || filename.contains("..")
        || filename.contains('/')
        || filename.contains('\\')
        || filename.contains('\0')
        || filename.contains(':')
    {
        return Err(403);
    }

    if !filename
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err(403);
    }

    if content_type_for_filename(filename).is_none() {
        return Err(403);
    }

    // Ensure non-empty stem before extension.
    let stem = filename
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or_default();
    if stem.is_empty() {
        return Err(403);
    }

    Ok(())
}

fn content_type_for_filename(filename: &str) -> Option<&'static str> {
    let (_, ext) = filename.rsplit_once('.')?;
    if ext.eq_ignore_ascii_case("webp") {
        Some("image/webp")
    } else if ext.eq_ignore_ascii_case("png") {
        Some("image/png")
    } else {
        None
    }
}

fn percent_decode_strict(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            let val = (hi << 4) | lo;
            if val == 0 {
                return None;
            }
            out.push(val);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
