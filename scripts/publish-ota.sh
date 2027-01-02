#!/usr/bin/env bash
set -euo pipefail

# Build & publish cryptographically signed Tauri v2 OTA + first-time download artifacts
# for Windows (x86_64 NSIS .exe) and Linux (x86_64 .AppImage) to:
#   - https://melvor.ardynt.net/                   (public download landing page)
#   - https://melvor.ardynt.net/download/windows   (stable Windows installer redirect)
#   - https://melvor.ardynt.net/download/linux     (stable Linux AppImage redirect)
#   - https://melvor.ardynt.net/latest.json        (Windows & Linux Tauri v2 OTA manifest)
#   - https://melvor.ardynt.net/releases/v<ver>/   (versioned signed artifacts + SHA-256)
#
# Zero personal saves or user profiles are ever bundled; each user syncs their own
# Steam Melvor Idle 2 install and imports their own .sav file.
#
# Usage:
#   ./scripts/publish-ota.sh [options] [version] [release_notes]
#
# Options:
#   --with-windows        Trigger & download Windows NSIS build via GitHub Actions (build-windows.yml)
#   --windows-dir <dir>   Use pre-downloaded Windows *-setup.exe + .sig from <dir>
#   --allow-partial-platforms  Allow publishing without Windows (omits unbuilt Windows from latest.json unless remote already serves the same version)
#   --allow-linux-only         Alias for --allow-partial-platforms
#   --linux-dir <dir>     Use pre-downloaded Linux *.AppImage + .sig from <dir> (skips rebuild & local key)
#   --skip-linux-build    Reuse existing target/release/bundle/appimage/*.AppImage (skip rebuild)

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
KEY_PATH="${TAURI_SIGNING_PRIVATE_KEY_PATH:-$HOME/.tauri/melvor-idle-2-calc.key}"
OTA_SSH_HOST="${MI2_OTA_SSH_HOST:-docker}"
OTA_REMOTE_DIR="${MI2_OTA_REMOTE_DIR:-/opt/stacks/melvor-calc-updater/releases}"
OTA_BASE_URL="${MI2_OTA_BASE_URL:-https://melvor.ardynt.net}"
OTA_CONTAINER="${MI2_OTA_CONTAINER:-melvor-calc-updater}"

if ! python3 - "$OTA_BASE_URL" <<'PY'
import re, sys, urllib.parse
url = sys.argv[1]
if not re.fullmatch(r'https?://[A-Za-z0-9._:-]+(?:/[A-Za-z0-9._~/-]*)?', url):
    sys.exit(1)
parsed = urllib.parse.urlsplit(url)
try:
    port = parsed.port
except ValueError:
    sys.exit(1)
if (
    parsed.scheme not in ("http", "https")
    or not parsed.hostname
    or not re.fullmatch(r'[A-Za-z0-9](?:[A-Za-z0-9.-]*[A-Za-z0-9])?', parsed.hostname)
    or parsed.username is not None
    or parsed.password is not None
    or (port is not None and not (1 <= port <= 65535))
    or any(seg in ('.', '..') for seg in parsed.path.split('/'))
    or '//' in parsed.path
    or url.endswith('/')
):
    sys.exit(1)
PY
then
  echo "ERROR: Invalid OTA_BASE_URL '$OTA_BASE_URL' (must be http(s)://host[:port][/path] using safe URL characters with no trailing '/', query, fragment, or nginx variables)" >&2
  exit 1
fi

if ! python3 - "$OTA_SSH_HOST" "$OTA_REMOTE_DIR" "$OTA_CONTAINER" <<'PY'
import ipaddress, posixpath, re, sys
host, remote_dir, container = sys.argv[1:4]

def is_valid_ssh_host(value: str) -> bool:
    if not value or value.startswith("-"):
        return False
    user_part, sep, target = value.rpartition("@")
    if sep:
        if not re.fullmatch(r"[A-Za-z0-9._+-]+", user_part):
            return False
    else:
        target = value
    if not target:
        return False
    if target.startswith("[") or target.endswith("]") or ":" in target:
        if not (target.startswith("[") and target.endswith("]")):
            return False
        inner = target[1:-1]
        addr, zone_sep, zone = inner.partition("%")
        if zone_sep and not re.fullmatch(r"[A-Za-z0-9._-]+", zone):
            return False
        try:
            ipaddress.IPv6Address(addr)
        except ValueError:
            return False
        return True
    return bool(re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*", target))

if not is_valid_ssh_host(host):
    print(f"ERROR: Invalid OTA_SSH_HOST {host!r} (use hostname/IPv4 or bracketed [IPv6], optional user@ prefix)", file=sys.stderr)
    sys.exit(1)
if (
    not re.fullmatch(r'/[A-Za-z0-9._/-]+', remote_dir)
    or any(seg in ('.', '..') for seg in remote_dir.split('/'))
    or posixpath.normpath(remote_dir).strip('/') == ''
):
    print(f"ERROR: Invalid OTA_REMOTE_DIR {remote_dir!r}", file=sys.stderr)
    sys.exit(1)
if not re.fullmatch(r'[A-Za-z0-9][A-Za-z0-9_.-]*', container):
    print(f"ERROR: Invalid OTA_CONTAINER {container!r}", file=sys.stderr)
    sys.exit(1)
PY
then
  exit 1
fi
# ssh expects unbracketed IPv6 destinations while scp requires [ipv6]:path brackets.
OTA_SSH_TARGET="${OTA_SSH_HOST//[\[\]]/}"

WITH_WINDOWS=0
WINDOWS_DIR=""
ALLOW_LINUX_ONLY=0
LINUX_DIR=""
SKIP_LINUX_BUILD=0
POSITIONAL=()

calc_sha256() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum "$1" | awk '{print $1}'
  else
    shasum -a 256 "$1" | awk '{print $1}'
  fi
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --with-windows)
      WITH_WINDOWS=1
      shift
      ;;
    --windows-dir)
      [[ $# -ge 2 ]] || { echo "ERROR: $1 requires an argument" >&2; exit 1; }
      WINDOWS_DIR="$2"
      shift 2
      ;;
    --allow-linux-only|--allow-partial-platforms)
      ALLOW_LINUX_ONLY=1
      shift
      ;;
    --linux-dir)
      [[ $# -ge 2 ]] || { echo "ERROR: $1 requires an argument" >&2; exit 1; }
      LINUX_DIR="$2"
      SKIP_LINUX_BUILD=1
      shift 2
      ;;
    --skip-linux-build)
      SKIP_LINUX_BUILD=1
      shift
      ;;
    *)
      POSITIONAL+=("$1")
      shift
      ;;
  esac
done

NEW_VERSION="${POSITIONAL[0]:-}"
RELEASE_NOTES="${POSITIONAL[1]:-}"

if [[ "$WITH_WINDOWS" -eq 0 && -z "$WINDOWS_DIR" ]]; then
  if [[ "$ALLOW_LINUX_ONLY" -eq 0 ]]; then
    echo "ERROR: Refusing to publish partial OTA manifest without Windows artifacts." >&2
    echo "       Pass --with-windows/--windows-dir, or explicitly --allow-partial-platforms." >&2
    exit 1
  fi
fi

if [[ "$SKIP_LINUX_BUILD" -eq 0 && ! -f "$KEY_PATH" ]]; then
  echo "ERROR: Tauri signing private key not found at $KEY_PATH" >&2
  exit 1
fi

cd "$REPO_ROOT"

verify_git_clean_and_pushed() {
  if [[ -n "$(git status --porcelain)" ]]; then
    echo "ERROR: Working tree has uncommitted changes; commit and push before using --with-windows." >&2
    exit 1
  fi
  local local_head upstream_head
  local_head="$(git rev-parse HEAD)"
  upstream_head="$(git rev-parse '@{u}' 2>/dev/null || true)"
  if [[ -z "$upstream_head" ]]; then
    echo "ERROR: Current branch has no upstream tracking branch; push before using --with-windows." >&2
    exit 1
  fi
  if [[ "$local_head" != "$upstream_head" ]]; then
    echo "ERROR: Local HEAD (${local_head}) does not match upstream (${upstream_head}). Push before using --with-windows." >&2
    exit 1
  fi
}

if [[ "$WITH_WINDOWS" -eq 1 && -z "$WINDOWS_DIR" ]]; then
  if [[ -n "$NEW_VERSION" ]]; then
    echo "ERROR: Cannot combine positional version bump ('${NEW_VERSION}') with --with-windows." >&2
    echo "       Bump, commit, and push the version first so GitHub Actions builds the matching commit." >&2
    exit 1
  fi
  verify_git_clean_and_pushed
fi

if [[ -n "$NEW_VERSION" ]]; then
  if [[ ! "$NEW_VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
    echo "ERROR: Invalid semver version '$NEW_VERSION' (expected e.g. 0.1.2)" >&2
    exit 1
  fi
  echo "==> Bumping version to $NEW_VERSION across package.json, Cargo.toml, and tauri.conf.json"
  python3 - "$REPO_ROOT" "$NEW_VERSION" <<'PY'
import json, pathlib, re, sys
root = pathlib.Path(sys.argv[1])
ver = sys.argv[2]

pkg_path = root / "package.json"
pkg = json.loads(pkg_path.read_text())
pkg["version"] = ver
pkg_path.write_text(json.dumps(pkg, indent=2) + "\n")

conf_path = root / "src-tauri" / "tauri.conf.json"
conf = json.loads(conf_path.read_text())
conf["version"] = ver
conf_path.write_text(json.dumps(conf, indent=2) + "\n")

cargo_path = root / "Cargo.toml"
cargo_txt = cargo_path.read_text()
cargo_txt_new, n = re.subn(
    r'(^\[workspace\.package\][^\[]*?^version\s*=\s*")[^"]+(")',
    rf'\g<1>{ver}\g<2>',
    cargo_txt,
    count=1,
    flags=re.MULTILINE | re.DOTALL,
)
if n != 1:
    raise SystemExit("Failed to update [workspace.package] version in Cargo.toml")
cargo_path.write_text(cargo_txt_new)
PY
fi

VERSION="$(python3 - "$REPO_ROOT" <<'PY'
import json, pathlib, re, sys
root = pathlib.Path(sys.argv[1])
pkg = json.loads((root / "package.json").read_text(encoding="utf-8"))["version"]
tauri = json.loads((root / "src-tauri" / "tauri.conf.json").read_text(encoding="utf-8"))["version"]
cargo_text = (root / "Cargo.toml").read_text(encoding="utf-8")
m = re.search(r'(?ms)^\[workspace\.package\][^\[]*?^version\s*=\s*"([^"]+)"', cargo_text)
cargo = m.group(1) if m else ""
if not (pkg == tauri == cargo):
    print(
        f"ERROR: Version mismatch across workspace files: "
        f"package.json={pkg!r} tauri.conf.json={tauri!r} Cargo.toml={cargo!r}",
        file=sys.stderr,
    )
    sys.exit(1)
print(tauri)
PY
)"
if [[ ! "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
  echo "ERROR: Invalid semver version '$VERSION' in src-tauri/tauri.conf.json" >&2
  exit 1
fi
if [[ -z "$RELEASE_NOTES" ]]; then
  RELEASE_NOTES="$(git log -1 --pretty=%s 2>/dev/null || echo "Melvor Idle 2 Calculator v${VERSION}")"
fi

TMP_DIR="$(mktemp -d)"
REMOTE_STAGE=""
cleanup() {
  rm -rf "$TMP_DIR"
  if [[ -n "$REMOTE_STAGE" ]]; then
    local cleanup_cmd
    printf -v cleanup_cmd 'rm -rf -- %q' "$REMOTE_STAGE"
    ssh -o ConnectTimeout=10 "$OTA_SSH_TARGET" "$cleanup_cmd" >/dev/null 2>&1 || true
  fi
}
trap cleanup EXIT

# 1. Linux AppImage (signed)
if [[ "$SKIP_LINUX_BUILD" -eq 0 ]]; then
  echo "==> Building signed Linux AppImage for v${VERSION}..."
  NO_STRIP=true \
    TAURI_SIGNING_PRIVATE_KEY="$(cat "$KEY_PATH")" \
    TAURI_SIGNING_PRIVATE_KEY_PASSWORD="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}" \
    npx tauri build --bundles appimage
  unset TAURI_SIGNING_PRIVATE_KEY TAURI_SIGNING_PRIVATE_KEY_PASSWORD
fi

BUNDLE_DIR="${LINUX_DIR:-$REPO_ROOT/target/release/bundle/appimage}"
APPIMAGE_PATH="$(find "$BUNDLE_DIR" -maxdepth 2 -type f -name "*_${VERSION}_amd64.AppImage" -print -quit)"
APPIMAGE_SIG_PATH="${APPIMAGE_PATH}.sig"
if [[ -z "$APPIMAGE_PATH" || ! -f "$APPIMAGE_PATH" || ! -f "$APPIMAGE_SIG_PATH" ]]; then
  echo "ERROR: Signed Linux AppImage (.AppImage + .sig) not found in $BUNDLE_DIR" >&2
  exit 1
fi

LINUX_ARTIFACT="MelvorIdle2Calculator_${VERSION}_amd64.AppImage"
cp "$APPIMAGE_PATH" "$TMP_DIR/$LINUX_ARTIFACT"
cp "$APPIMAGE_SIG_PATH" "$TMP_DIR/${LINUX_ARTIFACT}.sig"
python3 "$REPO_ROOT/scripts/verify-minisign.py" \
  --pubkey-from-tauri-conf "$REPO_ROOT/src-tauri/tauri.conf.json" \
  --sig "$TMP_DIR/${LINUX_ARTIFACT}.sig" \
  --artifact "$TMP_DIR/$LINUX_ARTIFACT"
LINUX_SHA256="$(calc_sha256 "$TMP_DIR/$LINUX_ARTIFACT")"
echo "${LINUX_SHA256}  ${LINUX_ARTIFACT}" > "$TMP_DIR/${LINUX_ARTIFACT}.sha256"
LINUX_SIZE_MIB="$(python3 -c 'import os, sys; print(f"{os.path.getsize(sys.argv[1]) / (1024*1024):.1f} MiB")' "$TMP_DIR/$LINUX_ARTIFACT")"
LINUX_REL_PATH="/releases/v${VERSION}/${LINUX_ARTIFACT}"
LINUX_URL="${OTA_BASE_URL}${LINUX_REL_PATH}"

# 2. Windows NSIS Installer (via --with-windows or --windows-dir; or explicit --allow-linux-only)
WIN_LOCAL_UPLOAD=0
WIN_ARTIFACT=""
WIN_SIG_PATH=""
WIN_SHA256=""
WIN_SIZE_MIB=""
WIN_REL_PATH=""
WIN_URL=""

if [[ "$WITH_WINDOWS" -eq 1 && -z "$WINDOWS_DIR" ]]; then
  verify_git_clean_and_pushed
  LOCAL_HEAD="$(git rev-parse HEAD)"
  BRANCH_NAME="$(git rev-parse --abbrev-ref HEAD)"
  if [[ -z "$BRANCH_NAME" || "$BRANCH_NAME" == "HEAD" ]]; then
    echo "ERROR: Cannot use --with-windows from a detached HEAD; checkout a tracked branch first." >&2
    exit 1
  fi
  BEFORE_RUN_IDS="$(gh run list --workflow=build-windows.yml --branch "$BRANCH_NAME" --limit 20 \
    --json databaseId)"
  echo "==> Triggering GitHub Actions build-windows.yml for v${VERSION} (${LOCAL_HEAD} on ${BRANCH_NAME})..."
  gh workflow run build-windows.yml --ref "$BRANCH_NAME"
  RUN_ID=""
  for _attempt in $(seq 1 30); do
    RUNS_JSON="$(gh run list --workflow=build-windows.yml --branch "$BRANCH_NAME" --limit 20 \
      --json databaseId,headSha,createdAt 2>/dev/null || true)"
    if [[ -n "$RUNS_JSON" ]]; then
      RUN_ID="$(python3 - "$BEFORE_RUN_IDS" "$RUNS_JSON" "$LOCAL_HEAD" <<'PY' 2>/dev/null || true
import json, sys
seen = {r["databaseId"] for r in json.loads(sys.argv[1]) if isinstance(r, dict) and "databaseId" in r}
runs = json.loads(sys.argv[2])
sha = sys.argv[3]
matches = [
    r for r in runs
    if isinstance(r, dict) and r.get("headSha") == sha and r.get("databaseId") not in seen
]
matches.sort(key=lambda r: r.get("createdAt") or "")
if matches:
    print(matches[-1]["databaseId"])
PY
      )"
    fi
    if [[ -n "$RUN_ID" ]]; then
      break
    fi
    sleep 2
  done
  if [[ -z "$RUN_ID" ]]; then
    echo "ERROR: Could not locate newly dispatched build-windows.yml run for commit ${LOCAL_HEAD}." >&2
    exit 1
  fi
  echo "==> Watching GitHub Actions run #${RUN_ID}..."
  gh run watch "$RUN_ID" --exit-status
  WINDOWS_DIR="$TMP_DIR/gh-win"
  mkdir -p "$WINDOWS_DIR"
  gh run download "$RUN_ID" -n windows-nsis-installer -D "$WINDOWS_DIR"
fi

if [[ -n "$WINDOWS_DIR" ]]; then
  WIN_EXE_SRC="$(find "$WINDOWS_DIR" -maxdepth 2 -type f -name "*_${VERSION}_x64-setup.exe" -print -quit)"
  WIN_SIG_SRC="${WIN_EXE_SRC}.sig"
  if [[ -z "$WIN_EXE_SRC" || ! -f "$WIN_EXE_SRC" || ! -f "$WIN_SIG_SRC" ]]; then
    echo "ERROR: Signed Windows installer (*-setup.exe + .sig) not found in $WINDOWS_DIR" >&2
    exit 1
  fi
  WIN_LOCAL_UPLOAD=1
  WIN_ARTIFACT="MelvorIdle2Calculator_${VERSION}_x64-setup.exe"
  cp "$WIN_EXE_SRC" "$TMP_DIR/$WIN_ARTIFACT"
  cp "$WIN_SIG_SRC" "$TMP_DIR/${WIN_ARTIFACT}.sig"
  WIN_SIG_PATH="$TMP_DIR/${WIN_ARTIFACT}.sig"
  python3 "$REPO_ROOT/scripts/verify-minisign.py" \
    --pubkey-from-tauri-conf "$REPO_ROOT/src-tauri/tauri.conf.json" \
    --sig "$WIN_SIG_PATH" \
    --artifact "$TMP_DIR/$WIN_ARTIFACT"
  WIN_SHA256="$(calc_sha256 "$TMP_DIR/$WIN_ARTIFACT")"
  echo "${WIN_SHA256}  ${WIN_ARTIFACT}" > "$TMP_DIR/${WIN_ARTIFACT}.sha256"
  WIN_SIZE_MIB="$(python3 -c 'import os, sys; print(f"{os.path.getsize(sys.argv[1]) / (1024*1024):.1f} MiB")' "$TMP_DIR/$WIN_ARTIFACT")"
  WIN_REL_PATH="/releases/v${VERSION}/${WIN_ARTIFACT}"
  WIN_URL="${OTA_BASE_URL}${WIN_REL_PATH}"
fi

REMOTE_LATEST_PATH=""
if [[ -z "$WIN_URL" ]]; then
  echo "WARNING: Partial-platform publish active (Windows=no)." >&2
  _REMOTE_LATEST_CMD=""
  printf -v _REMOTE_LATEST_CMD 'test -f %q && cat %q' "${OTA_REMOTE_DIR}/latest.json" "${OTA_REMOTE_DIR}/latest.json"
  if ssh -o ConnectTimeout=10 "$OTA_SSH_TARGET" "$_REMOTE_LATEST_CMD" > "$TMP_DIR/remote-latest.json" 2>/dev/null; then
    REMOTE_LATEST_PATH="$TMP_DIR/remote-latest.json"
  else
    rm -f "$TMP_DIR/remote-latest.json"
  fi
fi

PUB_DATE="$(date -u +"%Y-%m-%dT%H:%M:%SZ")"

# 3. Generate Tauri v2 Windows & Linux OTA manifest (latest.json)
python3 - "$TMP_DIR/latest.json" "$VERSION" "$RELEASE_NOTES" "$PUB_DATE" "$LINUX_URL" "$TMP_DIR/${LINUX_ARTIFACT}.sig" "$WIN_URL" "$WIN_SIG_PATH" "$REMOTE_LATEST_PATH" "$OTA_BASE_URL" "$REPO_ROOT/src-tauri/tauri.conf.json" "$REPO_ROOT/scripts/verify-minisign.py" <<'PY'
import json, pathlib, re, subprocess, sys
(
    out_path, version, notes, pub_date,
    linux_url, linux_sig_path,
    win_url, win_sig_path,
    remote_latest_path, ota_base_url, tauri_conf_path, verify_script,
) = sys.argv[1:]
platforms = {
    "linux-x86_64": {
        "signature": pathlib.Path(linux_sig_path).read_text().strip(),
        "url": linux_url,
    }
}
same_version_remote_platforms = {}
if remote_latest_path:
    try:
        prev = json.loads(pathlib.Path(remote_latest_path).read_text())
        if prev.get("version") == version and isinstance(prev.get("platforms"), dict):
            same_version_remote_platforms = prev["platforms"]
    except Exception as exc:
        print(f"WARNING: Could not parse remote latest.json ({exc}).", file=sys.stderr)

if win_url and win_sig_path:
    platforms["windows-x86_64"] = {
        "signature": pathlib.Path(win_sig_path).read_text().strip(),
        "url": win_url,
    }
else:
    prev_win = same_version_remote_platforms.get("windows-x86_64")
    expected_prefix = f"{ota_base_url}/releases/v{version}/"
    prev_url = prev_win.get("url") if isinstance(prev_win, dict) else None
    prev_sig = prev_win.get("signature") if isinstance(prev_win, dict) else None
    preserved_ok = False
    if (
        isinstance(prev_url, str)
        and isinstance(prev_sig, str)
        and prev_url.startswith(expected_prefix)
        and re.fullmatch(r"[A-Za-z0-9._-]+", prev_url[len(expected_prefix):])
    ):
        chk = subprocess.run(
            [
                sys.executable,
                verify_script,
                "--pubkey-from-tauri-conf",
                tauri_conf_path,
                "--sig-text",
                prev_sig,
            ],
            capture_output=True,
            text=True,
        )
        if chk.returncode == 0:
            preserved_ok = True
        else:
            print(
                f"WARNING: Rejecting preserved remote windows-x86_64 signature ({chk.stderr.strip()}).",
                file=sys.stderr,
            )
    if preserved_ok:
        platforms["windows-x86_64"] = {"signature": prev_sig.strip(), "url": prev_url}
        print(f"WARNING: Preserved verified same-version (v{version}) windows-x86_64 entry in latest.json.", file=sys.stderr)
    else:
        print(f"WARNING: Omitting windows-x86_64 from v{version} latest.json (avoiding stale-version or unverified update entry).", file=sys.stderr)

manifest = {
    "version": version,
    "notes": notes,
    "pub_date": pub_date,
    "platforms": platforms,
}
pathlib.Path(out_path).write_text(json.dumps(manifest, indent=2) + "\n")
PY

hydrate_remote_artifact() {
  local release_dir="$1"
  local candidate="$2"
  local fallback_glob="${3:-}"
  local remote_cmd
  printf -v remote_cmd 'RELEASE_DIR=%q CANDIDATE=%q FALLBACK_GLOB=%q sh -eu' \
    "$release_dir" "$candidate" "$fallback_glob"
  ssh -o ConnectTimeout=10 "$OTA_SSH_TARGET" "$remote_cmd" <<'REMOTE_SH' 2>/dev/null || true
if [ ! -d "$RELEASE_DIR" ]; then
  exit 1
fi
TARGET=""
if [ -n "$CANDIDATE" ] && [ -f "$RELEASE_DIR/$CANDIDATE" ]; then
  TARGET="$CANDIDATE"
elif [ -n "$FALLBACK_GLOB" ]; then
  for p in "$RELEASE_DIR"/$FALLBACK_GLOB; do
    if [ -f "$p" ]; then
      TARGET="${p##*/}"
      break
    fi
  done
fi
if [ -z "$TARGET" ] || [ ! -f "$RELEASE_DIR/$TARGET" ]; then
  exit 1
fi
FILE_PATH="$RELEASE_DIR/$TARGET"
BYTES="$(stat -c '%s' "$FILE_PATH" 2>/dev/null || stat -f '%z' "$FILE_PATH" 2>/dev/null || wc -c < "$FILE_PATH" | tr -d '[:space:]')"
SHA=""
if [ -f "${FILE_PATH}.sha256" ]; then
  SHA="$(awk 'NR==1 {print $1; exit}' "${FILE_PATH}.sha256" 2>/dev/null || true)"
fi
if ! printf '%s' "$SHA" | grep -Eq '^[0-9a-fA-F]{64}$'; then
  if command -v sha256sum >/dev/null 2>&1; then
    SHA="$(sha256sum "$FILE_PATH" | awk '{print $1}')"
  elif command -v shasum >/dev/null 2>&1; then
    SHA="$(shasum -a 256 "$FILE_PATH" | awk '{print $1}')"
  else
    exit 1
  fi
fi
printf '%s\n%s\n%s\n' "$TARGET" "$BYTES" "$SHA"
REMOTE_SH
}

SKIP_INDEX_UPLOAD=0
PRESERVED_WIN_URL=""
if [[ -z "$WIN_ARTIFACT" ]]; then
  PRESERVED_WIN_URL="$(python3 - "$TMP_DIR/latest.json" <<'PY'
import json, pathlib, sys
manifest = json.loads(pathlib.Path(sys.argv[1]).read_text())
entry = (manifest.get("platforms") or {}).get("windows-x86_64")
if isinstance(entry, dict) and isinstance(entry.get("url"), str):
    print(entry["url"].strip())
PY
  )"
fi

if [[ -z "$WIN_ARTIFACT" && -n "$PRESERVED_WIN_URL" ]]; then
  CANDIDATE_WIN_ART="$(python3 - "$PRESERVED_WIN_URL" <<'PY'
import posixpath, sys, urllib.parse
print(posixpath.basename(urllib.parse.urlparse(sys.argv[1]).path))
PY
  )"
  HYDRATED_NAME=""
  HYDRATED_BYTES=""
  HYDRATED_SHA256=""
  if [[ "$CANDIDATE_WIN_ART" =~ ^[A-Za-z0-9._-]+$ ]]; then
    {
      IFS= read -r HYDRATED_NAME || true
      IFS= read -r HYDRATED_BYTES || true
      IFS= read -r HYDRATED_SHA256 || true
    } < <(hydrate_remote_artifact "${OTA_REMOTE_DIR}/releases/v${VERSION}" "$CANDIDATE_WIN_ART" "")
  fi
  if [[ "$HYDRATED_NAME" =~ ^[A-Za-z0-9._-]+$ && "$HYDRATED_BYTES" =~ ^[0-9]+$ && "$HYDRATED_BYTES" -gt 0 && "$HYDRATED_SHA256" =~ ^[0-9a-fA-F]{64}$ ]]; then
    WIN_ARTIFACT="$HYDRATED_NAME"
    WIN_SHA256="$HYDRATED_SHA256"
    WIN_SIZE_MIB="$(python3 -c 'import sys; print(f"{int(sys.argv[1]) / (1024*1024):.1f} MiB")' "$HYDRATED_BYTES")"
    WIN_REL_PATH="/releases/v${VERSION}/${WIN_ARTIFACT}"
    WIN_URL="${OTA_BASE_URL}${WIN_REL_PATH}"
    echo "INFO: Hydrated preserved same-version Windows artifact (${WIN_ARTIFACT}, ${WIN_SIZE_MIB}) for index.html." >&2
  else
    SKIP_INDEX_UPLOAD=1
    echo "WARNING: Failed to hydrate preserved Windows artifact metadata from remote; will skip index.html upload." >&2
  fi
fi

if [[ -z "$WIN_ARTIFACT" ]]; then
  SKIP_INDEX_UPLOAD=1
  echo "WARNING: Partial-platform publish missing Windows artifact metadata; skipping index.html upload to preserve existing platform cards." >&2
fi

# 4. Generate direct download redirect files for nginx (/download/linux, /download/windows)
# Only generate/upload redirect configs when index.html is also being updated so landing page
# filenames, SHA-256 checksums, and /download/* redirects never drift out of sync.
if [[ "$SKIP_INDEX_UPLOAD" -eq 0 ]]; then
  echo "return 302 ${LINUX_URL};" > "$TMP_DIR/download-linux.conf"
  if [[ -n "$WIN_URL" ]]; then
    echo "return 302 ${WIN_URL};" > "$TMP_DIR/download-windows.conf"
  fi
fi

# 5. Generate public Download Landing Page (index.html)
if [[ "$SKIP_INDEX_UPLOAD" -eq 0 ]]; then
python3 - "$TMP_DIR/index.html" "$VERSION" "$RELEASE_NOTES" "$PUB_DATE" \
  "$LINUX_ARTIFACT" "$LINUX_REL_PATH" "$LINUX_SIZE_MIB" "$LINUX_SHA256" \
  "$WIN_ARTIFACT" "$WIN_REL_PATH" "$WIN_SIZE_MIB" "$WIN_SHA256" <<'PY'
import html, pathlib, sys
(
    out_path, version, notes, pub_date,
    linux_art, linux_rel, linux_size, linux_sha,
    win_art, win_rel, win_size, win_sha,
) = sys.argv[1:]

v_esc = html.escape(version)
notes_esc = html.escape(notes)
date_esc = html.escape(pub_date.replace("T", " ").replace("Z", " UTC"))
la_esc, lr_esc, ls_esc, lsha_esc = map(html.escape, (linux_art, linux_rel, linux_size, linux_sha))
wa_esc, wr_esc, ws_esc, wsha_esc = map(html.escape, (win_art, win_rel, win_size, win_sha))

rendered_platforms = [
    label for label, present in (("Windows", win_art), ("Linux", linux_art)) if present
]
if len(rendered_platforms) > 1:
    platform_badge = ", ".join(rendered_platforms[:-1]) + " &amp; " + rendered_platforms[-1]
elif rendered_platforms:
    platform_badge = rendered_platforms[0]
else:
    platform_badge = "Desktop"

win_card = ""
if win_art:
    win_card = f"""
    <section class="card primary-card" aria-label="Download for Windows">
      <div class="download-row">
        <div>
          <div class="card-title">Windows (64-bit Installer)</div>
          <div class="meta mono">{wa_esc} &middot; {ws_esc} &middot; {date_esc}</div>
        </div>
        <a class="btn-gold" href="/download/windows" download="{wa_esc}">
          Download for Windows (.exe)
        </a>
      </div>
      <div class="notes">
        Run the installer and open the calculator. It looks for your Steam installation. Use <strong>Profile &amp; Loadouts</strong> to import a local save.
      </div>
      <div class="checksum mono">SHA-256: {wsha_esc}</div>
      <div class="links">
        <a href="{wr_esc}.sig">Windows Minisign Signature (.sig)</a>
        <a href="{wr_esc}.sha256">Windows SHA-256</a>
      </div>
    </section>
"""

page = f"""<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <meta name="color-scheme" content="dark" />
  <title>Melvor Idle 2 Calculator — Download v{v_esc}</title>
  <link rel="icon" href="/assets/icon.png" type="image/png" />
  <style>
    :root {{
      --bg: #121419;
      --surface: #1b1f27;
      --surface-2: #222732;
      --border: rgb(255 255 255 / 0.09);
      --border-strong: rgb(255 255 255 / 0.16);
      --text: #f3f1ec;
      --muted: #a8adb8;
      --dim: #747c8c;
      --gold: #e0ad48;
      --gold-soft: rgb(224 173 72 / 0.14);
      --gold-border: rgb(224 173 72 / 0.44);
      --emerald: #3ecf8e;
    }}
    *, *::before, *::after {{ box-sizing: border-box; }}
    html, body {{
      margin: 0;
      min-height: 100dvh;
      background:
        radial-gradient(900px 420px at 50% -120px, rgb(224 173 72 / 0.12), transparent 70%),
        var(--bg);
      color: var(--text);
      font-family: -apple-system, BlinkMacSystemFont, "SF Pro Text", "Segoe UI Variable", system-ui, sans-serif;
      -webkit-font-smoothing: antialiased;
      line-height: 1.5;
    }}
    main {{
      max-width: 820px;
      margin: 0 auto;
      padding: clamp(2rem, 5vw, 3.5rem) 1.25rem 4rem;
    }}
    .hero {{
      display: flex;
      align-items: center;
      gap: 1rem;
      margin-bottom: 1.25rem;
    }}
    .hero img {{
      width: 64px;
      height: 64px;
      aspect-ratio: 1 / 1;
      border-radius: 16px;
      border: 1px solid var(--gold-border);
      background: var(--gold-soft);
      padding: 6px;
      box-shadow: 0 10px 28px rgb(0 0 0 / 0.45);
    }}
    h1 {{
      margin: 0;
      font-size: clamp(1.5rem, 1.1rem + 1.5vw, 2.1rem);
      letter-spacing: -0.02em;
      line-height: 1.15;
    }}
    .sub {{
      margin: 0.3rem 0 0;
      color: var(--muted);
      font-size: 0.95rem;
    }}
    .badge-row {{
      display: flex;
      flex-wrap: wrap;
      gap: 0.5rem;
      margin-bottom: 1.25rem;
    }}
    .badge {{
      display: inline-flex;
      align-items: center;
      padding: 0.25rem 0.65rem;
      border-radius: 999px;
      font-size: 0.78rem;
      font-weight: 600;
      border: 1px solid var(--border-strong);
      background: var(--surface);
      color: var(--muted);
    }}
    .badge.gold {{
      border-color: var(--gold-border);
      background: var(--gold-soft);
      color: #f5d388;
    }}
    .badge.emerald {{
      border-color: rgb(62 207 142 / 0.38);
      background: rgb(62 207 142 / 0.12);
      color: #8ce9be;
    }}
    .card {{
      background: var(--surface);
      border: 1px solid var(--border);
      border-radius: 16px;
      padding: 1.35rem 1.5rem;
      box-shadow: 0 12px 32px rgb(0 0 0 / 0.28);
      margin-bottom: 1rem;
    }}
    .primary-card {{
      border-color: var(--gold-border);
      background: linear-gradient(180deg, rgb(224 173 72 / 0.06) 0%, var(--surface) 45%);
    }}
    .card-title {{
      font-weight: 700;
      font-size: 1.06rem;
    }}
    .download-row {{
      display: flex;
      flex-wrap: wrap;
      align-items: center;
      justify-content: space-between;
      gap: 1rem;
    }}
    .btn-gold, .btn-secondary {{
      display: inline-flex;
      align-items: center;
      justify-content: center;
      padding: 0.78rem 1.35rem;
      border-radius: 11px;
      font-weight: 700;
      font-size: 0.94rem;
      text-decoration: none;
      transition: filter 120ms ease-out, transform 100ms ease-out, border-color 120ms ease-out;
    }}
    .btn-gold {{
      background: linear-gradient(180deg, #e7ba5c 0%, #cf9938 100%);
      color: #16120b;
      box-shadow: inset 0 1px 0 rgb(255 255 255 / 0.35), 0 8px 20px rgb(224 173 72 / 0.22);
    }}
    .btn-gold:hover {{ filter: brightness(1.07); }}
    .btn-secondary {{
      border: 1px solid var(--border-strong);
      background: var(--surface-2);
      color: var(--text);
    }}
    .btn-secondary:hover {{ border-color: var(--gold-border); color: #f5d388; }}
    .btn-gold:active, .btn-secondary:active {{ transform: scale(0.985); }}
    .meta {{
      font-size: 0.82rem;
      color: var(--muted);
    }}
    .mono {{
      font-family: ui-monospace, "SF Mono", "JetBrains Mono", Menlo, Consolas, monospace;
      font-variant-numeric: tabular-nums;
    }}
    .notes {{
      margin: 0.9rem 0 0;
      padding-top: 0.85rem;
      border-top: 1px solid var(--border);
      font-size: 0.87rem;
      color: var(--muted);
    }}
    .notes strong {{ color: var(--text); }}
    h2 {{
      margin: 0 0 0.6rem;
      font-size: 0.96rem;
      color: var(--text);
    }}
    ol {{
      margin: 0;
      padding-left: 1.25rem;
      color: var(--muted);
      font-size: 0.87rem;
    }}
    ol li {{ margin-bottom: 0.45rem; }}
    code {{
      background: var(--bg);
      border: 1px solid var(--border);
      border-radius: 6px;
      padding: 0.12rem 0.4rem;
      font-size: 0.81rem;
      color: #f5d388;
      word-break: break-all;
    }}
    .checksum {{
      margin-top: 0.8rem;
      padding: 0.6rem 0.8rem;
      border-radius: 10px;
      background: var(--bg);
      border: 1px solid var(--border);
      font-size: 0.75rem;
      color: var(--dim);
      word-break: break-all;
    }}
    .links {{
      display: flex;
      flex-wrap: wrap;
      gap: 0.9rem;
      margin-top: 0.85rem;
      font-size: 0.81rem;
    }}
    .links a {{
      color: var(--gold);
      text-decoration: none;
    }}
    .links a:hover {{ text-decoration: underline; }}
    @media (prefers-reduced-motion: reduce) {{
      * {{ transition: none !important; }}
    }}
  </style>
</head>
<body>
  <main>
    <header class="hero">
      <img src="/assets/icon.png" alt="Melvor Idle 2 Calculator" width="64" height="64" />
      <div>
        <h1>Melvor Idle 2 Calculator</h1>
        <p class="sub">1:1 Supply-Chain, Skill Rankings, AFK Schedule &amp; Combat / Auto-Eat Simulator</p>
      </div>
    </header>

    <div class="badge-row">
      <span class="badge gold mono">v{v_esc}</span>
      <span class="badge emerald">Auto-Updates OTA</span>
      <span class="badge">{platform_badge}</span>
      <span class="badge">Clean Build &middot; Import Your Own Save</span>
    </div>

    <section class="card" aria-label="Release notes">
      <div style="font-size:0.88rem;color:var(--muted);">
        <strong style="color:var(--text);">Release v{v_esc} ({date_esc}):</strong> {notes_esc}
      </div>
    </section>

    {win_card}

    <section class="card" aria-label="Download for Linux">
      <div class="download-row">
        <div>
          <div class="card-title">Linux (x86_64 AppImage)</div>
          <div class="meta mono">{la_esc} &middot; {ls_esc} &middot; {date_esc}</div>
        </div>
        <a class="btn-secondary" href="/download/linux" download="{la_esc}">
          Download for Linux (.AppImage)
        </a>
      </div>
      <div class="notes">
        Run: <code>chmod +x {la_esc} &amp;&amp; WEBKIT_DISABLE_DMABUF_RENDERER=1 ./{la_esc}</code>
      </div>
      <div class="checksum mono">SHA-256: {lsha_esc}</div>
      <div class="links">
        <a href="{lr_esc}.sig">Linux Minisign Signature (.sig)</a>
        <a href="{lr_esc}.sha256">Linux SHA-256</a>
      </div>
    </section>

    <section class="card" aria-label="Getting started">
      <h2>Getting Started</h2>
      <ol>
        <li>Install and launch <strong>Melvor Idle 2 Calculator</strong>.</li>
        <li>Click <strong>Sync from Steam</strong> to read your local Melvor Idle 2 game files (strictly read-only &mdash; never modifies game files).</li>
        <li>Open your profile and choose <strong>Import .sav</strong> to load your character. No personal saves are bundled with the download.</li>
        <li>Open <strong>App updates</strong> in the footer to review changes and choose when to install and restart.</li>
      </ol>
      <div class="links">
        <a href="/latest.json">OTA Manifest (latest.json)</a>
        <a href="/releases/">All Releases Archive</a>
      </div>
    </section>
  </main>
</body>
</html>
"""
pathlib.Path(out_path).write_text(page)
PY
fi

echo "==> Publishing v${VERSION} to ${OTA_SSH_HOST}:${OTA_REMOTE_DIR}..."
_STAGE_MKDIR_CMD=""
printf -v _STAGE_MKDIR_CMD \
  'mkdir -p %q %q && chmod 755 %q %q %q && d=$(mktemp -d %q) && mkdir -p "$d/releases" "$d/root" "$d/assets" "$d/conf" && printf "%%s\n" "$d"' \
  "${OTA_REMOTE_DIR}/releases/v${VERSION}" \
  "${OTA_REMOTE_DIR}/assets" \
  "${OTA_REMOTE_DIR}/releases" \
  "${OTA_REMOTE_DIR}/releases/v${VERSION}" \
  "${OTA_REMOTE_DIR}/assets" \
  "${OTA_REMOTE_DIR}/.stage-v${VERSION}.XXXXXX"
_RAW_REMOTE_STAGE="$(ssh -o ConnectTimeout=10 "$OTA_SSH_TARGET" "$_STAGE_MKDIR_CMD")"
if ! python3 - "$_RAW_REMOTE_STAGE" "$OTA_REMOTE_DIR" "$VERSION" <<'PY'
import re, sys
stage, remote_dir, version = sys.argv[1:4]
prefix = f"{remote_dir}/.stage-v{version}."
if "\n" in stage or "\r" in stage or not stage.startswith(prefix):
    sys.exit(1)
suffix = stage[len(prefix):]
if not re.fullmatch(r'[A-Za-z0-9._-]+', suffix):
    sys.exit(1)
PY
then
  echo "ERROR: Unexpected REMOTE_STAGE '$_RAW_REMOTE_STAGE' returned from ${OTA_SSH_HOST}" >&2
  exit 1
fi
REMOTE_STAGE="$_RAW_REMOTE_STAGE"
scp -q "$REPO_ROOT/src-tauri/icons/128x128@2x.png" "${OTA_SSH_HOST}:${REMOTE_STAGE}/assets/icon.png"

UPLOAD_FILES=(
  "$TMP_DIR/$LINUX_ARTIFACT"
  "$TMP_DIR/${LINUX_ARTIFACT}.sig"
  "$TMP_DIR/${LINUX_ARTIFACT}.sha256"
)
if [[ "$WIN_LOCAL_UPLOAD" -eq 1 ]]; then
  UPLOAD_FILES+=(
    "$TMP_DIR/$WIN_ARTIFACT"
    "$TMP_DIR/${WIN_ARTIFACT}.sig"
    "$TMP_DIR/${WIN_ARTIFACT}.sha256"
  )
fi
scp -q "${UPLOAD_FILES[@]}" "${OTA_SSH_HOST}:${REMOTE_STAGE}/releases/"

# 3b. Generate cumulative changelog.json from src/lib/changelog.ts so OTA clients see all patch notes since their last installed version
python3 - "$REPO_ROOT/src/lib/changelog.ts" "$TMP_DIR/changelog.json" "$VERSION" "$RELEASE_NOTES" "$PUB_DATE" <<'PY'
import json, pathlib, re, sys
ts_path, out_path, version, notes, pub_date = sys.argv[1:]
src = pathlib.Path(ts_path).read_text(encoding="utf-8")

def parse_builtin_release_notes(text: str):
    m = re.search(r"BUILTIN_RELEASE_NOTES\b[^=]*=\s*", text)
    if not m:
        return []
    pos = m.end()
    n = len(text)

    def skip_ws_and_comments(i: int) -> int:
        while i < n:
            if text[i].isspace():
                i += 1
            elif text.startswith("//", i):
                nl = text.find("\n", i + 2)
                i = n if nl == -1 else nl + 1
            elif text.startswith("/*", i):
                end = text.find("*/", i + 2)
                i = n if end == -1 else end + 2
            else:
                break
        return i

    def decode_js_string(i: int):
        quote = text[i]
        i += 1
        out = []
        escapes = {
            "n": "\n",
            "r": "\r",
            "t": "\t",
            "b": "\b",
            "f": "\f",
            "v": "\v",
            "0": "\0",
            "\\": "\\",
            "'": "'",
            '"': '"',
            "`": "`",
        }
        while i < n:
            ch = text[i]
            if ch == quote:
                return "".join(out), i + 1
            if ch == "\\":
                i += 1
                if i >= n:
                    break
                esc = text[i]
                if esc == "\n":
                    i += 1
                elif esc == "\r":
                    i += 2 if i + 1 < n and text[i + 1] == "\n" else 1
                elif esc in escapes:
                    out.append(escapes[esc])
                    i += 1
                elif esc == "x" and i + 2 < n and re.fullmatch(r"[0-9A-Fa-f]{2}", text[i + 1 : i + 3]):
                    out.append(chr(int(text[i + 1 : i + 3], 16)))
                    i += 3
                elif esc == "u":
                    if i + 1 < n and text[i + 1] == "{":
                        close = text.find("}", i + 2)
                        if close != -1 and re.fullmatch(r"[0-9A-Fa-f]+", text[i + 2 : close]):
                            cp = int(text[i + 2 : close], 16)
                            if 0 <= cp <= 0x10FFFF and not (0xD800 <= cp <= 0xDFFF):
                                out.append(chr(cp))
                                i = close + 1
                                continue
                    if i + 4 < n and re.fullmatch(r"[0-9A-Fa-f]{4}", text[i + 1 : i + 5]):
                        cp = int(text[i + 1 : i + 5], 16)
                        i += 5
                        if 0xD800 <= cp <= 0xDBFF and i + 5 < n and text[i : i + 2] == "\\u" and re.fullmatch(r"[0-9A-Fa-f]{4}", text[i + 2 : i + 6]):
                            lo = int(text[i + 2 : i + 6], 16)
                            if 0xDC00 <= lo <= 0xDFFF:
                                cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00)
                                i += 6
                        if not (0xD800 <= cp <= 0xDFFF):
                            out.append(chr(cp))
                    else:
                        out.append(esc)
                        i += 1
                else:
                    out.append(esc)
                    i += 1
            else:
                out.append(ch)
                i += 1
        raise ValueError("Unterminated string literal in changelog.ts")

    def parse_value(i: int):
        i = skip_ws_and_comments(i)
        if i >= n:
            raise ValueError("Unexpected EOF in changelog.ts")
        ch = text[i]
        if ch in ('"', "'", "`"):
            val, i = decode_js_string(i)
            while True:
                nxt = skip_ws_and_comments(i)
                if nxt < n and text[nxt] == "+":
                    nxt2 = skip_ws_and_comments(nxt + 1)
                    if nxt2 < n and text[nxt2] in ('"', "'", "`"):
                        part, i = decode_js_string(nxt2)
                        val += part
                        continue
                break
            return val, i
        if ch == "[":
            arr = []
            i += 1
            while True:
                i = skip_ws_and_comments(i)
                if i >= n:
                    raise ValueError("Unterminated array in changelog.ts")
                if text[i] == "]":
                    return arr, i + 1
                val, i = parse_value(i)
                arr.append(val)
                i = skip_ws_and_comments(i)
                if i < n and text[i] == ",":
                    i += 1
        if ch == "{":
            obj = {}
            i += 1
            while True:
                i = skip_ws_and_comments(i)
                if i >= n:
                    raise ValueError("Unterminated object in changelog.ts")
                if text[i] == "}":
                    return obj, i + 1
                if text[i] in ('"', "'"):
                    key, i = decode_js_string(i)
                else:
                    km = re.match(r"[A-Za-z_$][A-Za-z0-9_$]*", text[i:])
                    if not km:
                        raise ValueError(f"Expected object key at offset {i}")
                    key = km.group(0)
                    i += len(key)
                i = skip_ws_and_comments(i)
                if i >= n or text[i] != ":":
                    raise ValueError(f"Expected ':' after key {key!r}")
                val, i = parse_value(i + 1)
                obj[key] = val
                i = skip_ws_and_comments(i)
                if i < n and text[i] == ",":
                    i += 1
        raise ValueError(f"Unsupported value token {ch!r} at offset {i}")

    pos = skip_ws_and_comments(pos)
    if pos >= n or text[pos] != "[":
        return []
    raw_entries, _ = parse_value(pos)
    parsed = []
    for entry in raw_entries:
        if not isinstance(entry, dict):
            continue
        ver = entry.get("version")
        if not isinstance(ver, str) or not ver:
            continue
        date = entry.get("date")
        title = entry.get("title")
        hl = entry.get("highlights")
        parsed.append({
            "version": ver,
            "date": date if isinstance(date, str) else "",
            "title": title if isinstance(title, str) else f"v{ver}",
            "highlights": [h for h in hl if isinstance(h, str)] if isinstance(hl, list) else [],
        })
    return parsed

releases = parse_builtin_release_notes(src)
if not any(r["version"] == version for r in releases):
    releases.insert(0, {
        "version": version,
        "date": pub_date[:10],
        "title": f"Release v{version}",
        "highlights": [notes] if notes else [],
    })
pathlib.Path(out_path).write_text(json.dumps({"latest": version, "releases": releases}, indent=2) + "\n")
PY

ROOT_FILES=(
  "$TMP_DIR/latest.json"
  "$TMP_DIR/changelog.json"
)
CONF_FILES=()
if [[ "$SKIP_INDEX_UPLOAD" -eq 0 ]]; then
  ROOT_FILES+=("$TMP_DIR/index.html")
  CONF_FILES+=("$TMP_DIR/download-linux.conf")
  if [[ -f "$TMP_DIR/download-windows.conf" ]]; then
    CONF_FILES+=("$TMP_DIR/download-windows.conf")
  fi
else
  echo "WARNING: Skipping index.html and download-*.conf upload to preserve existing remote download page and matching redirects." >&2
fi
scp -q "${ROOT_FILES[@]}" "${OTA_SSH_HOST}:${REMOTE_STAGE}/root/"
if [[ "${#CONF_FILES[@]}" -gt 0 ]]; then
  scp -q "${CONF_FILES[@]}" "${OTA_SSH_HOST}:${REMOTE_STAGE}/conf/"
fi

_DEPLOY_CMD=""
printf -v _DEPLOY_CMD 'REMOTE_STAGE=%q OTA_REMOTE_DIR=%q VERSION=%q OTA_CONTAINER=%q sh -eu' \
  "$REMOTE_STAGE" "$OTA_REMOTE_DIR" "$VERSION" "$OTA_CONTAINER"
ssh -o ConnectTimeout=10 "$OTA_SSH_TARGET" "$_DEPLOY_CMD" <<'REMOTE_DEPLOY'
chmod 644 "$REMOTE_STAGE/assets/icon.png" \
          "$REMOTE_STAGE/releases/"* \
          "$REMOTE_STAGE/root/"*
mv -f "$REMOTE_STAGE/assets/icon.png" "$OTA_REMOTE_DIR/assets/icon.png"
mv -f "$REMOTE_STAGE/releases/"* "$OTA_REMOTE_DIR/releases/v${VERSION}/"

BACKUP_DIR="$REMOTE_STAGE/backup-conf"
mkdir -p "$BACKUP_DIR"
TOUCHED=""
for f in download-linux.conf download-windows.conf; do
  if [ -f "$REMOTE_STAGE/conf/$f" ]; then
    chmod 644 "$REMOTE_STAGE/conf/$f"
    if [ -f "$OTA_REMOTE_DIR/$f" ]; then
      cp -p "$OTA_REMOTE_DIR/$f" "$BACKUP_DIR/$f"
    fi
    mv -f "$REMOTE_STAGE/conf/$f" "$OTA_REMOTE_DIR/$f"
    TOUCHED="$TOUCHED $f"
  fi
done

if [ -n "$TOUCHED" ]; then
  if ! (docker exec "$OTA_CONTAINER" nginx -t && docker exec "$OTA_CONTAINER" nginx -s reload); then
    for f in $TOUCHED; do
      if [ -f "$BACKUP_DIR/$f" ]; then
        mv -f "$BACKUP_DIR/$f" "$OTA_REMOTE_DIR/$f" || true
      else
        rm -f "$OTA_REMOTE_DIR/$f" || true
      fi
    done
    docker exec "$OTA_CONTAINER" nginx -s reload >/dev/null 2>&1 || true
    exit 1
  fi
fi

for f in changelog.json index.html latest.json; do
  if [ -f "$REMOTE_STAGE/root/$f" ]; then
    mv -f "$REMOTE_STAGE/root/$f" "$OTA_REMOTE_DIR/$f"
  fi
done
rm -rf "$REMOTE_STAGE"
REMOTE_DEPLOY
REMOTE_STAGE=""

echo "==> Published v${VERSION} to ${OTA_BASE_URL}!"
echo "    Linux:   ${LINUX_URL}"
if [[ -n "$WIN_URL" ]]; then
  echo "    Windows: ${WIN_URL}"
fi
