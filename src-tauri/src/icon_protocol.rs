use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{ErrorKind, Read};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::thread;

use tauri::http::{HeaderValue, Method, Request, Response, StatusCode, header};

pub const ICON_SCHEME: &str = "mi2icon";
pub const ICON_HOST: &str = "localhost";
const CACHE_CONTROL_IMMUTABLE: &str = "public, max-age=31536000, immutable";
const FORBIDDEN_ARTWORK_SUBSTR: &str = "missing_artwork";
const DEFAULT_ICON_CACHE_MAX_ENTRIES: usize = 512;
const DEFAULT_ICON_CACHE_MAX_BYTES: usize = 24 * 1024 * 1024;
const MAX_ICON_FILE_BYTES: u64 = 8 * 1024 * 1024;
const ICON_IO_WORKERS: usize = 2;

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

/// Returns `true` if `icon` is already a safe resolved `mi2icon://` URL and does not
/// reference placeholder `missing_artwork`.
pub fn is_safe_resolved_icon_url(icon: &str) -> bool {
    icon.starts_with("mi2icon://") && !icon.to_ascii_lowercase().contains(FORBIDDEN_ARTWORK_SUBSTR)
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

    let root_meta = match fs::symlink_metadata(icons_dir) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return IconResponse::not_found("icon cache directory not initialized");
        }
        Err(_) => return IconResponse::forbidden("icon cache directory access denied"),
    };
    if root_meta.file_type().is_symlink() || !root_meta.file_type().is_dir() {
        return IconResponse::forbidden("invalid icon cache directory");
    }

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

    // Never follow symlinks inside the icon cache directory, and reject oversized files.
    if sym_meta.file_type().is_symlink() || !sym_meta.file_type().is_file() {
        return IconResponse::forbidden("invalid icon entry");
    }
    if sym_meta.len() > MAX_ICON_FILE_BYTES {
        return IconResponse::forbidden("icon exceeds maximum allowed size");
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

    let file = match fs::File::open(&canonical_file) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return IconResponse::not_found("icon not found");
        }
        Err(_) => return IconResponse::forbidden("failed to open icon"),
    };
    let mut body = Vec::new();
    match file.take(MAX_ICON_FILE_BYTES + 1).read_to_end(&mut body) {
        Ok(_) => {
            if (body.len() as u64) > MAX_ICON_FILE_BYTES {
                return IconResponse::forbidden("icon exceeds maximum allowed size");
            }
            IconResponse {
                status: 200,
                content_type,
                cache_control: Some(CACHE_CONTROL_IMMUTABLE),
                body,
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => IconResponse::not_found("icon not found"),
        Err(_) => IconResponse::forbidden("failed to read icon"),
    }
}

fn allowed_cors_origin(origin: Option<&HeaderValue>) -> Option<&'static str> {
    let raw = origin?.to_str().ok()?;
    match raw {
        "tauri://localhost" => Some("tauri://localhost"),
        "http://tauri.localhost" => Some("http://tauri.localhost"),
        "https://tauri.localhost" => Some("https://tauri.localhost"),
        #[cfg(debug_assertions)]
        "http://localhost:5173" => Some("http://localhost:5173"),
        #[cfg(debug_assertions)]
        "http://127.0.0.1:5173" => Some("http://127.0.0.1:5173"),
        _ => None,
    }
}

fn build_http_response_with_len(
    method: &Method,
    cors_origin: Option<&'static str>,
    status: u16,
    content_type: &'static str,
    cache_control: Option<&'static str>,
    body_len: usize,
    body: Vec<u8>,
) -> Response<Vec<u8>> {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let body = if *method == Method::HEAD {
        Vec::new()
    } else {
        body
    };

    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, body_len.to_string())
        .header(header::VARY, HeaderValue::from_static("Origin"))
        .header(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );

    if let Some(origin) = cors_origin {
        builder = builder.header(
            header::ACCESS_CONTROL_ALLOW_ORIGIN,
            HeaderValue::from_static(origin),
        );
    }

    if let Some(cc) = cache_control {
        builder = builder.header(header::CACHE_CONTROL, cc);
    }

    builder.body(body).unwrap_or_else(|_| {
        let mut fallback = Response::new(Vec::new());
        *fallback.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
        fallback
    })
}

fn build_http_response(
    method: &Method,
    cors_origin: Option<&'static str>,
    icon_resp: IconResponse,
) -> Response<Vec<u8>> {
    let body_len = icon_resp.body.len();
    build_http_response_with_len(
        method,
        cors_origin,
        icon_resp.status,
        icon_resp.content_type,
        icon_resp.cache_control,
        body_len,
        icon_resp.body,
    )
}

fn method_not_allowed_response() -> Response<Vec<u8>> {
    Response::builder()
        .status(StatusCode::METHOD_NOT_ALLOWED)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::ALLOW, "GET, HEAD")
        .body(b"method not allowed".to_vec())
        .unwrap_or_else(|_| Response::new(Vec::new()))
}

fn service_unavailable_response() -> Response<Vec<u8>> {
    Response::builder()
        .status(StatusCode::SERVICE_UNAVAILABLE)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .body(b"icon worker unavailable".to_vec())
        .unwrap_or_else(|_| {
            let mut fallback = Response::new(Vec::new());
            *fallback.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
            fallback
        })
}

/// Tauri v2 custom URI scheme handler for `mi2icon://localhost/<hash>.<ext>` (Linux/macOS)
/// and `http(s)://mi2icon.localhost/<hash>.<ext>` (Windows WebView2).
pub fn handle_tauri_icon_request(icons_dir: &Path, request: Request<Vec<u8>>) -> Response<Vec<u8>> {
    let method = request.method().clone();
    if method != Method::GET && method != Method::HEAD {
        return method_not_allowed_response();
    }

    let cors_origin = allowed_cors_origin(request.headers().get(header::ORIGIN));
    let raw_uri = request.uri().to_string();
    let icon_resp = resolve_icon_response(icons_dir, &raw_uri);
    build_http_response(&method, cors_origin, icon_resp)
}

#[derive(Clone)]
struct CachedIcon {
    content_type: &'static str,
    body: Arc<Vec<u8>>,
}

struct IconCacheState {
    entries: HashMap<String, CachedIcon>,
    order: VecDeque<String>,
    total_bytes: usize,
}

/// Bounded, thread-safe in-memory cache for validated immutable icon payloads.
///
/// Cache misses still run the full `resolve_icon_response` canonicalization and symlink checks,
/// and error responses (403/404) are never cached so newly synced icons resolve immediately.
pub struct IconProtocolCache {
    icons_dir: PathBuf,
    max_entries: usize,
    max_bytes: usize,
    state: RwLock<IconCacheState>,
}

impl IconProtocolCache {
    pub fn new(icons_dir: PathBuf) -> Self {
        Self::with_limits(
            icons_dir,
            DEFAULT_ICON_CACHE_MAX_ENTRIES,
            DEFAULT_ICON_CACHE_MAX_BYTES,
        )
    }

    pub fn with_limits(icons_dir: PathBuf, max_entries: usize, max_bytes: usize) -> Self {
        Self {
            icons_dir,
            max_entries: max_entries.max(1),
            max_bytes: max_bytes.max(1),
            state: RwLock::new(IconCacheState {
                entries: HashMap::new(),
                order: VecDeque::new(),
                total_bytes: 0,
            }),
        }
    }

    /// Serves validated cache hits and fast-path invalid-method/URI rejections without disk I/O.
    /// Returns `None` on a valid filename cache miss so the caller can offload disk I/O.
    pub fn try_fast_response(&self, request: &Request<Vec<u8>>) -> Option<Response<Vec<u8>>> {
        let method = request.method();
        if *method != Method::GET && *method != Method::HEAD {
            return Some(method_not_allowed_response());
        }

        let cors_origin = allowed_cors_origin(request.headers().get(header::ORIGIN));
        let raw_uri = request.uri().to_string();
        let filename = match extract_and_validate_filename(&raw_uri) {
            Ok(name) => name,
            Err(404) => {
                return Some(build_http_response(
                    method,
                    cors_origin,
                    IconResponse::not_found("icon not found"),
                ));
            }
            Err(_) => {
                return Some(build_http_response(
                    method,
                    cors_origin,
                    IconResponse::forbidden("forbidden icon path"),
                ));
            }
        };

        let cached = {
            let guard = self.state.read().unwrap_or_else(|e| e.into_inner());
            guard.entries.get(&filename).cloned()
        };
        cached.map(|entry| {
            let body_len = entry.body.len();
            let body = if *method == Method::HEAD {
                Vec::new()
            } else {
                (*entry.body).clone()
            };
            build_http_response_with_len(
                method,
                cors_origin,
                200,
                entry.content_type,
                Some(CACHE_CONTROL_IMMUTABLE),
                body_len,
                body,
            )
        })
    }

    /// Resolves a request using the in-memory cache first, falling back to validated disk reads
    /// and caching `200 OK` payloads within the configured entry and byte budgets.
    pub fn handle_request(&self, request: Request<Vec<u8>>) -> Response<Vec<u8>> {
        if let Some(fast) = self.try_fast_response(&request) {
            return fast;
        }

        let method = request.method().clone();
        let cors_origin = allowed_cors_origin(request.headers().get(header::ORIGIN));
        let raw_uri = request.uri().to_string();
        let filename = match extract_and_validate_filename(&raw_uri) {
            Ok(name) => name,
            Err(404) => {
                return build_http_response(
                    &method,
                    cors_origin,
                    IconResponse::not_found("icon not found"),
                );
            }
            Err(_) => {
                return build_http_response(
                    &method,
                    cors_origin,
                    IconResponse::forbidden("forbidden icon path"),
                );
            }
        };

        let icon_resp = resolve_icon_response(&self.icons_dir, &raw_uri);
        if icon_resp.status == 200 && icon_resp.body.len() <= self.max_bytes {
            let entry_len = icon_resp.body.len();
            let mut guard = self.state.write().unwrap_or_else(|e| e.into_inner());
            if !guard.entries.contains_key(&filename) {
                while guard.entries.len() >= self.max_entries
                    || guard.total_bytes.saturating_add(entry_len) > self.max_bytes
                {
                    let Some(oldest) = guard.order.pop_front() else {
                        break;
                    };
                    if let Some(removed) = guard.entries.remove(&oldest) {
                        guard.total_bytes = guard.total_bytes.saturating_sub(removed.body.len());
                    }
                }
                guard.total_bytes = guard.total_bytes.saturating_add(entry_len);
                guard.order.push_back(filename.clone());
                guard.entries.insert(
                    filename,
                    CachedIcon {
                        content_type: icon_resp.content_type,
                        body: Arc::new(icon_resp.body.clone()),
                    },
                );
            }
        }

        build_http_response(&method, cors_origin, icon_resp)
    }

    pub fn cached_count(&self) -> usize {
        self.state
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .entries
            .len()
    }
}

type AsyncIconJob = (Request<Vec<u8>>, tauri::UriSchemeResponder);

/// Serves cached icons immediately and dispatches cold disk reads to a small worker pool
/// over an unbounded channel so lazy icons scrolling into view never fall back to synchronous
/// disk I/O on the GTK/WebKit main thread.
pub struct AsyncIconProtocol {
    cache: Arc<IconProtocolCache>,
    sender: Mutex<mpsc::Sender<AsyncIconJob>>,
}

impl AsyncIconProtocol {
    pub fn new(icons_dir: PathBuf) -> Self {
        let cache = Arc::new(IconProtocolCache::new(icons_dir));
        let (sender, receiver) = mpsc::channel::<AsyncIconJob>();
        let shared_rx = Arc::new(Mutex::new(receiver));

        for worker_idx in 0..ICON_IO_WORKERS {
            let rx = Arc::clone(&shared_rx);
            let worker_cache = Arc::clone(&cache);
            let _ = thread::Builder::new()
                .name(format!("mi2-icon-io-{worker_idx}"))
                .spawn(move || {
                    loop {
                        let job = {
                            let guard = rx.lock().unwrap_or_else(|e| e.into_inner());
                            guard.recv()
                        };
                        match job {
                            Ok((request, responder)) => {
                                let response = match catch_unwind(AssertUnwindSafe(|| {
                                    worker_cache.handle_request(request)
                                })) {
                                    Ok(resp) => resp,
                                    Err(_) => Response::builder()
                                        .status(StatusCode::INTERNAL_SERVER_ERROR)
                                        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
                                        .body(b"internal icon protocol error".to_vec())
                                        .unwrap_or_else(|_| {
                                            let mut fallback = Response::new(Vec::new());
                                            *fallback.status_mut() =
                                                StatusCode::INTERNAL_SERVER_ERROR;
                                            fallback
                                        }),
                                };
                                responder.respond(response);
                            }
                            Err(_) => break,
                        }
                    }
                });
        }

        Self {
            cache,
            sender: Mutex::new(sender),
        }
    }

    pub fn handle(&self, request: Request<Vec<u8>>, responder: tauri::UriSchemeResponder) {
        if let Some(fast) = self.cache.try_fast_response(&request) {
            responder.respond(fast);
            return;
        }
        let send_result = {
            let tx = self.sender.lock().unwrap_or_else(|e| e.into_inner());
            tx.send((request, responder))
        };
        if let Err(mpsc::SendError((_, resp))) = send_result {
            resp.respond(service_unavailable_response());
        }
    }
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

    // Ensure non-empty stem before extension and reject Windows DOS device names
    // (e.g. CON.png, NUL.webp, COM1.foo.png) before touching the filesystem.
    let stem = filename
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or_default();
    let first_stem = filename.split('.').next().unwrap_or_default();
    if stem.is_empty()
        || first_stem.is_empty()
        || mi2_data::profile::is_windows_reserved_device_name(first_stem)
    {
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
