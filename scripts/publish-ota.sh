#!/usr/bin/env bash
set -euo pipefail

# Build & publish cryptographically signed Tauri v2 OTA + first-time download artifacts
# for Windows (x86_64 NSIS .exe), macOS (universal/aarch64/x86_64 .dmg + .app.tar.gz),
# and Linux (x86_64 .AppImage) to:
#   - https://melvor.ardynt.net/                   (public download landing page)
#   - https://melvor.ardynt.net/download/windows   (stable Windows installer redirect)
#   - https://melvor.ardynt.net/download/macos     (stable macOS DMG redirect)
#   - https://melvor.ardynt.net/download/linux     (stable Linux AppImage redirect)
#   - https://melvor.ardynt.net/latest.json        (tri-platform Tauri v2 OTA manifest)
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
#   --with-macos          Trigger & download macOS universal build via GitHub Actions (build-macos.yml)
#   --macos-dir <dir>     Use pre-downloaded macOS *.dmg + *.app.tar.gz + .sig from <dir>
#   --allow-partial-platforms  Allow publishing without all three platforms (omits unbuilt platforms from latest.json unless remote already serves the same version)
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
import posixpath, re, sys
host, remote_dir, container = sys.argv[1:4]
if not re.fullmatch(r'[A-Za-z0-9._@:+][A-Za-z0-9._@:+%-]*', host):
    print(f"ERROR: Invalid OTA_SSH_HOST {host!r}", file=sys.stderr)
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

WITH_WINDOWS=0
WINDOWS_DIR=""
WITH_MACOS=0
MACOS_DIR=""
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
    --with-macos)
      WITH_MACOS=1
      shift
      ;;
    --macos-dir)
      [[ $# -ge 2 ]] || { echo "ERROR: $1 requires an argument" >&2; exit 1; }
      MACOS_DIR="$2"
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

if [[ ("$WITH_WINDOWS" -eq 0 && -z "$WINDOWS_DIR") || ("$WITH_MACOS" -eq 0 && -z "$MACOS_DIR") ]]; then
  if [[ "$ALLOW_LINUX_ONLY" -eq 0 ]]; then
    echo "ERROR: Refusing to publish partial OTA manifest without both Windows and macOS artifacts." >&2
    echo "       Pass --with-windows/--windows-dir and --with-macos/--macos-dir, or explicitly --allow-partial-platforms." >&2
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
    echo "ERROR: Working tree has uncommitted changes; commit and push before using --with-windows / --with-macos." >&2
    exit 1
  fi
  local local_head upstream_head
  local_head="$(git rev-parse HEAD)"
  upstream_head="$(git rev-parse '@{u}' 2>/dev/null || true)"
  if [[ -z "$upstream_head" ]]; then
    echo "ERROR: Current branch has no upstream tracking branch; push before using --with-windows / --with-macos." >&2
    exit 1
  fi
  if [[ "$local_head" != "$upstream_head" ]]; then
    echo "ERROR: Local HEAD (${local_head}) does not match upstream (${upstream_head}). Push before using --with-windows / --with-macos." >&2
    exit 1
  fi
}

if [[ ("$WITH_WINDOWS" -eq 1 && -z "$WINDOWS_DIR") || ("$WITH_MACOS" -eq 1 && -z "$MACOS_DIR") ]]; then
  if [[ -n "$NEW_VERSION" ]]; then
    echo "ERROR: Cannot combine positional version bump ('${NEW_VERSION}') with --with-windows / --with-macos." >&2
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

VERSION="$(python3 -c 'import json; print(json.load(open("src-tauri/tauri.conf.json"))["version"])')"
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
    ssh -o ConnectTimeout=10 "$OTA_SSH_HOST" "rm -rf '${REMOTE_STAGE}'" >/dev/null 2>&1 || true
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
  DISPATCH_UTC="$(python3 -c 'import datetime; print((datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(seconds=30)).strftime("%Y-%m-%dT%H:%M:%SZ"))')"
  echo "==> Triggering GitHub Actions build-windows.yml for v${VERSION} (${LOCAL_HEAD} on ${BRANCH_NAME})..."
  gh workflow run build-windows.yml --ref "$BRANCH_NAME"
  RUN_ID=""
  for _attempt in $(seq 1 30); do
    RUN_ID="$(gh run list --workflow=build-windows.yml --branch "$BRANCH_NAME" --limit 10 \
      --json databaseId,headSha,createdAt \
      --jq "[.[] | select(.headSha == \"${LOCAL_HEAD}\" and .createdAt >= \"${DISPATCH_UTC}\")] | sort_by(.createdAt) | last | .databaseId // empty")"
    if [[ -n "$RUN_ID" ]]; then
      break
    fi
    sleep 2
  done
  if [[ -z "$RUN_ID" ]]; then
    echo "ERROR: Could not locate dispatched build-windows.yml run for commit ${LOCAL_HEAD} (>= ${DISPATCH_UTC})." >&2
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
  WIN_SHA256="$(calc_sha256 "$TMP_DIR/$WIN_ARTIFACT")"
  echo "${WIN_SHA256}  ${WIN_ARTIFACT}" > "$TMP_DIR/${WIN_ARTIFACT}.sha256"
  WIN_SIZE_MIB="$(python3 -c 'import os, sys; print(f"{os.path.getsize(sys.argv[1]) / (1024*1024):.1f} MiB")' "$TMP_DIR/$WIN_ARTIFACT")"
  WIN_REL_PATH="/releases/v${VERSION}/${WIN_ARTIFACT}"
  WIN_URL="${OTA_BASE_URL}${WIN_REL_PATH}"
fi

# 2b. macOS DMG + signed updater bundle (.app.tar.gz + .sig)
MACOS_LOCAL_UPLOAD=0
MACOS_DMG_ARTIFACT=""
MACOS_UPDATER_ARTIFACT=""
MACOS_SIG_PATH=""
MACOS_SHA256=""
MACOS_UPDATER_SHA256=""
MACOS_SIZE_MIB=""
MACOS_DMG_REL_PATH=""
MACOS_UPDATER_REL_PATH=""
MACOS_DMG_URL=""
MACOS_UPDATER_URL=""
MACOS_PLATFORMS=""

if [[ "$WITH_MACOS" -eq 1 && -z "$MACOS_DIR" ]]; then
  verify_git_clean_and_pushed
  LOCAL_HEAD="$(git rev-parse HEAD)"
  BRANCH_NAME="$(git rev-parse --abbrev-ref HEAD)"
  DISPATCH_UTC="$(python3 -c 'import datetime; print((datetime.datetime.now(datetime.timezone.utc) - datetime.timedelta(seconds=30)).strftime("%Y-%m-%dT%H:%M:%SZ"))')"
  echo "==> Triggering GitHub Actions build-macos.yml for v${VERSION} (${LOCAL_HEAD} on ${BRANCH_NAME})..."
  gh workflow run build-macos.yml --ref "$BRANCH_NAME"
  MAC_RUN_ID=""
  for _attempt in $(seq 1 30); do
    MAC_RUN_ID="$(gh run list --workflow=build-macos.yml --branch "$BRANCH_NAME" --limit 10 \
      --json databaseId,headSha,createdAt \
      --jq "[.[] | select(.headSha == \"${LOCAL_HEAD}\" and .createdAt >= \"${DISPATCH_UTC}\")] | sort_by(.createdAt) | last | .databaseId // empty")"
    if [[ -n "$MAC_RUN_ID" ]]; then
      break
    fi
    sleep 2
  done
  if [[ -z "$MAC_RUN_ID" ]]; then
    echo "ERROR: Could not locate dispatched build-macos.yml run for commit ${LOCAL_HEAD} (>= ${DISPATCH_UTC})." >&2
    exit 1
  fi
  echo "==> Watching GitHub Actions run #${MAC_RUN_ID}..."
  gh run watch "$MAC_RUN_ID" --exit-status
  MACOS_DIR="$TMP_DIR/gh-macos"
  mkdir -p "$MACOS_DIR"
  gh run download "$MAC_RUN_ID" -n macos-universal-installer -D "$MACOS_DIR"
fi

if [[ -n "$MACOS_DIR" ]]; then
  MAC_DMG_MATCHES=()
  while IFS= read -r -d '' _match; do
    MAC_DMG_MATCHES+=("$_match")
  done < <(find "$MACOS_DIR" -maxdepth 2 -type f -name "*_${VERSION}_*.dmg" -print0)
  if [[ "${#MAC_DMG_MATCHES[@]}" -eq 0 ]]; then
    echo "ERROR: Signed macOS DMG (*_${VERSION}_*.dmg) not found in $MACOS_DIR" >&2
    exit 1
  fi
  if [[ "${#MAC_DMG_MATCHES[@]}" -gt 1 ]]; then
    echo "ERROR: Multiple matching macOS DMGs (*_${VERSION}_*.dmg) found in $MACOS_DIR (${#MAC_DMG_MATCHES[@]}); narrow --macos-dir." >&2
    exit 1
  fi
  MAC_DMG_SRC="${MAC_DMG_MATCHES[0]}"
  MAC_DMG_BASE="$(basename "$MAC_DMG_SRC")"
  if [[ "$MAC_DMG_BASE" == *universal* ]]; then
    MAC_ARCH="universal"
    MACOS_PLATFORMS="darwin-aarch64,darwin-x86_64"
  elif [[ "$MAC_DMG_BASE" == *aarch64* || "$MAC_DMG_BASE" == *arm64* ]]; then
    MAC_ARCH="aarch64"
    MACOS_PLATFORMS="darwin-aarch64"
  else
    MAC_ARCH="x86_64"
    MACOS_PLATFORMS="darwin-x86_64"
  fi
  MAC_DMG_STEM="${MAC_DMG_BASE%.dmg}"
  MAC_UPDATER_MATCHES=()
  while IFS= read -r -d '' _match; do
    MAC_UPDATER_MATCHES+=("$_match")
  done < <(
    find "$MACOS_DIR" -maxdepth 2 -type f \
      \( -name "${MAC_DMG_STEM}.app.tar.gz" -o -name "*_${VERSION}_*${MAC_ARCH}*.app.tar.gz" \) \
      -print0
  )
  if [[ "${#MAC_UPDATER_MATCHES[@]}" -eq 0 ]]; then
    MAC_UPDATER_MATCHES=()
    while IFS= read -r -d '' _match; do
      MAC_UPDATER_MATCHES+=("$_match")
    done < <(find "$MACOS_DIR" -maxdepth 2 -type f -name "*.app.tar.gz" -print0)
    if [[ "${#MAC_UPDATER_MATCHES[@]}" -eq 1 ]]; then
      MAC_UPDATER_BASE="$(basename "${MAC_UPDATER_MATCHES[0]}")"
      if [[ "$MAC_UPDATER_BASE" =~ _[0-9]+\.[0-9]+\.[0-9]+ && "$MAC_UPDATER_BASE" != *"_${VERSION}_"* ]]; then
        echo "ERROR: macOS updater bundle '${MAC_UPDATER_BASE}' does not match v${VERSION} in $MACOS_DIR" >&2
        exit 1
      fi
      MAC_UPDATER_LOWER="$(printf '%s' "$MAC_UPDATER_BASE" | tr '[:upper:]' '[:lower:]')"
      MAC_UPDATER_ARCH=""
      if [[ "$MAC_UPDATER_LOWER" =~ (^|[._-])universal([._-]|$) ]]; then
        MAC_UPDATER_ARCH="universal"
      elif [[ "$MAC_UPDATER_LOWER" =~ (^|[._-])(aarch64|arm64)([._-]|$) ]]; then
        MAC_UPDATER_ARCH="aarch64"
      elif [[ "$MAC_UPDATER_LOWER" =~ (^|[._-])(x86_64|x64)([._-]|$) ]]; then
        MAC_UPDATER_ARCH="x86_64"
      fi
      if [[ -n "$MAC_UPDATER_ARCH" && "$MAC_UPDATER_ARCH" != "$MAC_ARCH" ]]; then
        echo "ERROR: macOS updater bundle '${MAC_UPDATER_BASE}' architecture '${MAC_UPDATER_ARCH}' does not match DMG architecture '${MAC_ARCH}' in $MACOS_DIR" >&2
        exit 1
      fi
    fi
  fi
  if [[ "${#MAC_UPDATER_MATCHES[@]}" -eq 0 ]]; then
    echo "ERROR: Signed macOS updater bundle (*.app.tar.gz) not found in $MACOS_DIR" >&2
    exit 1
  fi
  if [[ "${#MAC_UPDATER_MATCHES[@]}" -gt 1 ]]; then
    echo "ERROR: Multiple matching macOS updater bundles (*.app.tar.gz) found in $MACOS_DIR (${#MAC_UPDATER_MATCHES[@]}); narrow --macos-dir." >&2
    exit 1
  fi
  MAC_UPDATER_SRC="${MAC_UPDATER_MATCHES[0]}"
  MAC_SIG_SRC="${MAC_UPDATER_SRC}.sig"
  if [[ -z "$MAC_DMG_SRC" || ! -f "$MAC_DMG_SRC" || -z "$MAC_UPDATER_SRC" || ! -f "$MAC_UPDATER_SRC" || ! -f "$MAC_SIG_SRC" ]]; then
    echo "ERROR: Signed macOS artifacts (*.dmg + *.app.tar.gz + .sig) not found in $MACOS_DIR" >&2
    exit 1
  fi
  MACOS_LOCAL_UPLOAD=1
  MACOS_DMG_ARTIFACT="MelvorIdle2Calculator_${VERSION}_${MAC_ARCH}.dmg"
  MACOS_UPDATER_ARTIFACT="MelvorIdle2Calculator_${VERSION}_${MAC_ARCH}.app.tar.gz"
  cp "$MAC_DMG_SRC" "$TMP_DIR/$MACOS_DMG_ARTIFACT"
  cp "$MAC_UPDATER_SRC" "$TMP_DIR/$MACOS_UPDATER_ARTIFACT"
  cp "$MAC_SIG_SRC" "$TMP_DIR/${MACOS_UPDATER_ARTIFACT}.sig"
  MACOS_SIG_PATH="$TMP_DIR/${MACOS_UPDATER_ARTIFACT}.sig"
  MACOS_SHA256="$(calc_sha256 "$TMP_DIR/$MACOS_DMG_ARTIFACT")"
  echo "${MACOS_SHA256}  ${MACOS_DMG_ARTIFACT}" > "$TMP_DIR/${MACOS_DMG_ARTIFACT}.sha256"
  MACOS_UPDATER_SHA256="$(calc_sha256 "$TMP_DIR/$MACOS_UPDATER_ARTIFACT")"
  echo "${MACOS_UPDATER_SHA256}  ${MACOS_UPDATER_ARTIFACT}" > "$TMP_DIR/${MACOS_UPDATER_ARTIFACT}.sha256"
  MACOS_SIZE_MIB="$(python3 -c 'import os, sys; print(f"{os.path.getsize(sys.argv[1]) / (1024*1024):.1f} MiB")' "$TMP_DIR/$MACOS_DMG_ARTIFACT")"
  MACOS_DMG_REL_PATH="/releases/v${VERSION}/${MACOS_DMG_ARTIFACT}"
  MACOS_UPDATER_REL_PATH="/releases/v${VERSION}/${MACOS_UPDATER_ARTIFACT}"
  MACOS_DMG_URL="${OTA_BASE_URL}${MACOS_DMG_REL_PATH}"
  MACOS_UPDATER_URL="${OTA_BASE_URL}${MACOS_UPDATER_REL_PATH}"
fi

REMOTE_LATEST_PATH=""
if [[ -z "$WIN_URL" || -z "$MACOS_UPDATER_URL" ]]; then
  WIN_PRESENT="no"
  [[ -n "$WIN_URL" ]] && WIN_PRESENT="yes"
  MAC_PRESENT="no"
  [[ -n "$MACOS_UPDATER_URL" ]] && MAC_PRESENT="yes"
  echo "WARNING: Partial-platform publish active (Windows=${WIN_PRESENT}, macOS=${MAC_PRESENT})." >&2
  if ssh -o ConnectTimeout=10 "$OTA_SSH_HOST" "test -f '${OTA_REMOTE_DIR}/latest.json' && cat '${OTA_REMOTE_DIR}/latest.json'" > "$TMP_DIR/remote-latest.json" 2>/dev/null; then
    REMOTE_LATEST_PATH="$TMP_DIR/remote-latest.json"
  else
    rm -f "$TMP_DIR/remote-latest.json"
  fi
fi

PUB_DATE="$(date -u +"%Y-%m-%dT%H:%M:%SZ")"

# 3. Generate Tauri v2 tri-platform OTA manifest (latest.json)
python3 - "$TMP_DIR/latest.json" "$VERSION" "$RELEASE_NOTES" "$PUB_DATE" "$LINUX_URL" "$TMP_DIR/${LINUX_ARTIFACT}.sig" "$WIN_URL" "$WIN_SIG_PATH" "$MACOS_UPDATER_URL" "$MACOS_SIG_PATH" "$MACOS_PLATFORMS" "$REMOTE_LATEST_PATH" <<'PY'
import json, pathlib, sys
(
    out_path, version, notes, pub_date,
    linux_url, linux_sig_path,
    win_url, win_sig_path,
    mac_url, mac_sig_path, mac_platforms,
    remote_latest_path,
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
    if isinstance(prev_win, dict) and prev_win.get("signature") and prev_win.get("url"):
        platforms["windows-x86_64"] = prev_win
        print(f"WARNING: Preserved same-version (v{version}) windows-x86_64 entry in latest.json.", file=sys.stderr)
    else:
        print(f"WARNING: Omitting windows-x86_64 from v{version} latest.json (avoiding stale-version update loop).", file=sys.stderr)

if mac_url and mac_sig_path and mac_platforms:
    mac_sig = pathlib.Path(mac_sig_path).read_text().strip()
    for plat in [p.strip() for p in mac_platforms.split(",") if p.strip()]:
        platforms[plat] = {
            "signature": mac_sig,
            "url": mac_url,
        }
else:
    preserved_any_mac = False
    for plat in ("darwin-aarch64", "darwin-x86_64"):
        prev_mac = same_version_remote_platforms.get(plat)
        if isinstance(prev_mac, dict) and prev_mac.get("signature") and prev_mac.get("url"):
            platforms[plat] = prev_mac
            preserved_any_mac = True
            print(f"WARNING: Preserved same-version (v{version}) {plat} entry in latest.json.", file=sys.stderr)
    if not preserved_any_mac:
        print(f"WARNING: Omitting macOS entries from v{version} latest.json (avoiding stale-version update loop).", file=sys.stderr)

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
  ssh -o ConnectTimeout=10 "$OTA_SSH_HOST" \
    "RELEASE_DIR='${release_dir}' CANDIDATE='${candidate}' FALLBACK_GLOB='${fallback_glob}' sh -eu" <<'REMOTE_SH' 2>/dev/null || true
if [ ! -d "$RELEASE_DIR" ]; then
  exit 1
fi
TARGET=""
if [ -n "$CANDIDATE" ] && [ -f "$RELEASE_DIR/$CANDIDATE" ]; then
  TARGET="$CANDIDATE"
elif [ -n "$FALLBACK_GLOB" ]; then
  for p in "$RELEASE_DIR"/$FALLBACK_GLOB; do
    if [ -f "$p" ]; then
      base="${p##*/}"
      case "$base" in
        *universal*) TARGET="$base"; break ;;
      esac
      if [ -z "$TARGET" ]; then
        TARGET="$base"
      fi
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
PRESERVED_MAC_UPDATER_URL=""
if [[ -z "$WIN_ARTIFACT" || -z "$MACOS_DMG_ARTIFACT" ]]; then
  {
    IFS= read -r PRESERVED_WIN_URL || true
    IFS= read -r PRESERVED_MAC_UPDATER_URL || true
  } < <(python3 - "$TMP_DIR/latest.json" "$WIN_ARTIFACT" "$MACOS_DMG_ARTIFACT" <<'PY'
import json, pathlib, sys
latest_path, win_art, mac_art = sys.argv[1:]
manifest = json.loads(pathlib.Path(latest_path).read_text())
plats = manifest.get("platforms") or {}
win_url = ""
if not win_art:
    entry = plats.get("windows-x86_64")
    if isinstance(entry, dict) and isinstance(entry.get("url"), str):
        win_url = entry["url"].strip()
mac_url = ""
if not mac_art:
    for plat in ("darwin-aarch64", "darwin-x86_64"):
        entry = plats.get(plat)
        if isinstance(entry, dict) and isinstance(entry.get("url"), str) and entry["url"].strip():
            mac_url = entry["url"].strip()
            break
print(win_url)
print(mac_url)
PY
  )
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

if [[ -z "$MACOS_DMG_ARTIFACT" && -n "$PRESERVED_MAC_UPDATER_URL" ]]; then
  CANDIDATE_MAC_UPDATER="$(python3 - "$PRESERVED_MAC_UPDATER_URL" <<'PY'
import posixpath, sys, urllib.parse
print(posixpath.basename(urllib.parse.urlparse(sys.argv[1]).path))
PY
  )"
  CANDIDATE_MAC_DMG=""
  if [[ "$CANDIDATE_MAC_UPDATER" == *.app.tar.gz ]]; then
    CANDIDATE_MAC_DMG="${CANDIDATE_MAC_UPDATER%.app.tar.gz}.dmg"
  fi
  HYDRATED_NAME=""
  HYDRATED_BYTES=""
  HYDRATED_SHA256=""
  if [[ "$CANDIDATE_MAC_UPDATER" =~ ^[A-Za-z0-9._-]+$ ]]; then
    {
      IFS= read -r HYDRATED_NAME || true
      IFS= read -r HYDRATED_BYTES || true
      IFS= read -r HYDRATED_SHA256 || true
    } < <(hydrate_remote_artifact "${OTA_REMOTE_DIR}/releases/v${VERSION}" "$CANDIDATE_MAC_DMG" "*.dmg")
  fi
  if [[ "$HYDRATED_NAME" =~ ^[A-Za-z0-9._-]+\.dmg$ && "$HYDRATED_BYTES" =~ ^[0-9]+$ && "$HYDRATED_BYTES" -gt 0 && "$HYDRATED_SHA256" =~ ^[0-9a-fA-F]{64}$ ]]; then
    MACOS_DMG_ARTIFACT="$HYDRATED_NAME"
    MACOS_UPDATER_ARTIFACT="$CANDIDATE_MAC_UPDATER"
    MACOS_SHA256="$HYDRATED_SHA256"
    MACOS_SIZE_MIB="$(python3 -c 'import sys; print(f"{int(sys.argv[1]) / (1024*1024):.1f} MiB")' "$HYDRATED_BYTES")"
    MACOS_DMG_REL_PATH="/releases/v${VERSION}/${MACOS_DMG_ARTIFACT}"
    MACOS_UPDATER_REL_PATH="/releases/v${VERSION}/${MACOS_UPDATER_ARTIFACT}"
    MACOS_DMG_URL="${OTA_BASE_URL}${MACOS_DMG_REL_PATH}"
    MACOS_UPDATER_URL="${OTA_BASE_URL}${MACOS_UPDATER_REL_PATH}"
    echo "INFO: Hydrated preserved same-version macOS artifact (${MACOS_DMG_ARTIFACT}, ${MACOS_SIZE_MIB}) for index.html." >&2
  else
    SKIP_INDEX_UPLOAD=1
    echo "WARNING: Failed to hydrate preserved macOS artifact metadata from remote; will skip index.html upload." >&2
  fi
fi

if [[ -z "$WIN_ARTIFACT" || -z "$MACOS_DMG_ARTIFACT" ]]; then
  SKIP_INDEX_UPLOAD=1
  echo "WARNING: Partial-platform publish missing Windows or macOS artifact metadata; skipping index.html upload to preserve existing platform cards." >&2
fi

# 4. Generate direct download redirect files for nginx (/download/linux, /download/windows, /download/macos)
echo "return 302 ${LINUX_URL};" > "$TMP_DIR/download-linux.conf"
if [[ -n "$WIN_URL" ]]; then
  echo "return 302 ${WIN_URL};" > "$TMP_DIR/download-windows.conf"
fi
if [[ -n "$MACOS_DMG_URL" ]]; then
  echo "return 302 ${MACOS_DMG_URL};" > "$TMP_DIR/download-macos.conf"
fi

# 5. Generate public Download Landing Page (index.html)
if [[ "$SKIP_INDEX_UPLOAD" -eq 0 ]]; then
python3 - "$TMP_DIR/index.html" "$VERSION" "$RELEASE_NOTES" "$PUB_DATE" \
  "$LINUX_ARTIFACT" "$LINUX_REL_PATH" "$LINUX_SIZE_MIB" "$LINUX_SHA256" \
  "$WIN_ARTIFACT" "$WIN_REL_PATH" "$WIN_SIZE_MIB" "$WIN_SHA256" \
  "$MACOS_DMG_ARTIFACT" "$MACOS_DMG_REL_PATH" "$MACOS_SIZE_MIB" "$MACOS_SHA256" \
  "$MACOS_UPDATER_REL_PATH" <<'PY'
import html, pathlib, sys
(
    out_path, version, notes, pub_date,
    linux_art, linux_rel, linux_size, linux_sha,
    win_art, win_rel, win_size, win_sha,
    mac_art, mac_rel, mac_size, mac_sha, mac_upd_rel,
) = sys.argv[1:]

v_esc = html.escape(version)
notes_esc = html.escape(notes)
date_esc = html.escape(pub_date.replace("T", " ").replace("Z", " UTC"))
la_esc, lr_esc, ls_esc, lsha_esc = map(html.escape, (linux_art, linux_rel, linux_size, linux_sha))
wa_esc, wr_esc, ws_esc, wsha_esc = map(html.escape, (win_art, win_rel, win_size, win_sha))
ma_esc, mr_esc, ms_esc, msha_esc, mu_esc = map(html.escape, (mac_art, mac_rel, mac_size, mac_sha, mac_upd_rel))

rendered_platforms = [
    label for label, present in (("Windows", win_art), ("macOS", mac_art), ("Linux", linux_art)) if present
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

mac_card = ""
if mac_art:
    mac_label = "macOS (Apple Silicon &amp; Intel Universal)" if "universal" in mac_art else "macOS (Disk Image)"
    mac_card = f"""
    <section class="card" aria-label="Download for macOS">
      <div class="download-row">
        <div>
          <div class="card-title">{mac_label}</div>
          <div class="meta mono">{ma_esc} &middot; {ms_esc} &middot; {date_esc}</div>
        </div>
        <a class="btn-secondary" href="/download/macos" download="{ma_esc}">
          Download for macOS (.dmg)
        </a>
      </div>
      <div class="notes">
        Open the <code>.dmg</code> and drag <strong>Melvor Idle 2 Calculator</strong> to <strong>Applications</strong>. If macOS Gatekeeper warns that the app is unverified (not Apple notarized), run: <code>xattr -cr "/Applications/Melvor Idle 2 Calculator.app"</code>
      </div>
      <div class="checksum mono">SHA-256: {msha_esc}</div>
      <div class="links">
        <a href="{mu_esc}.sig">macOS Updater Signature (.sig)</a>
        <a href="{mr_esc}.sha256">macOS DMG SHA-256</a>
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

    {mac_card}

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
_RAW_REMOTE_STAGE="$(ssh -o ConnectTimeout=10 "$OTA_SSH_HOST" "mkdir -p '${OTA_REMOTE_DIR}/releases/v${VERSION}' '${OTA_REMOTE_DIR}/assets' && chmod 755 '${OTA_REMOTE_DIR}/releases' '${OTA_REMOTE_DIR}/releases/v${VERSION}' '${OTA_REMOTE_DIR}/assets' && d=\$(mktemp -d '${OTA_REMOTE_DIR}/.stage-v${VERSION}.XXXXXX') && mkdir -p \"\$d/releases\" \"\$d/root\" \"\$d/assets\" && printf '%s\n' \"\$d\"")"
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
if [[ "$MACOS_LOCAL_UPLOAD" -eq 1 ]]; then
  UPLOAD_FILES+=(
    "$TMP_DIR/$MACOS_DMG_ARTIFACT"
    "$TMP_DIR/${MACOS_DMG_ARTIFACT}.sha256"
    "$TMP_DIR/$MACOS_UPDATER_ARTIFACT"
    "$TMP_DIR/${MACOS_UPDATER_ARTIFACT}.sig"
    "$TMP_DIR/${MACOS_UPDATER_ARTIFACT}.sha256"
  )
fi
scp -q "${UPLOAD_FILES[@]}" "${OTA_SSH_HOST}:${REMOTE_STAGE}/releases/"

# 3b. Generate cumulative changelog.json from src/lib/changelog.ts so OTA clients see all patch notes since their last installed version
python3 - "$REPO_ROOT/src/lib/changelog.ts" "$TMP_DIR/changelog.json" "$VERSION" "$RELEASE_NOTES" "$PUB_DATE" <<'PY'
import json, pathlib, re, sys
ts_path, out_path, version, notes, pub_date = sys.argv[1:]
src = pathlib.Path(ts_path).read_text(encoding="utf-8")
m = re.search(r"BUILTIN_RELEASE_NOTES\s*:\s*ReleaseNoteEntry\[\]\s*=\s*(\[[\s\S]*?\n\]);", src)
releases = []
if m:
    block = m.group(1)
    # Extract entries cleanly via regex matching version/date/title/highlights
    for em in re.finditer(r"\{([\s\S]*?)\n\s*\}", block):
        body = em.group(1)
        vm = re.search(r'version:\s*"([^"]+)"', body)
        dm = re.search(r'date:\s*"([^"]*)"', body)
        tm = re.search(r'title:\s*"([^"]*)"', body)
        hm = re.search(r'highlights:\s*\[([\s\S]*?)\]', body)
        if not vm:
            continue
        highlights = re.findall(r'"((?:[^"\\]|\\.)*)"', hm.group(1)) if hm else []
        releases.append({
            "version": vm.group(1),
            "date": dm.group(1) if dm else "",
            "title": tm.group(1) if tm else f"v{vm.group(1)}",
            "highlights": [h.replace('\\"', '"') for h in highlights],
        })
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
  "$TMP_DIR/download-linux.conf"
)
if [[ "$SKIP_INDEX_UPLOAD" -eq 0 ]]; then
  ROOT_FILES+=("$TMP_DIR/index.html")
else
  echo "WARNING: Skipping index.html upload to preserve existing remote download page." >&2
fi
if [[ -f "$TMP_DIR/download-windows.conf" ]]; then
  ROOT_FILES+=("$TMP_DIR/download-windows.conf")
fi
if [[ -f "$TMP_DIR/download-macos.conf" ]]; then
  ROOT_FILES+=("$TMP_DIR/download-macos.conf")
fi
scp -q "${ROOT_FILES[@]}" "${OTA_SSH_HOST}:${REMOTE_STAGE}/root/"

ssh -o ConnectTimeout=10 "$OTA_SSH_HOST" "
  set -eu
  chmod 644 '${REMOTE_STAGE}/assets/icon.png' \
            '${REMOTE_STAGE}/releases/'* \
            '${REMOTE_STAGE}/root/'*
  mv -f '${REMOTE_STAGE}/assets/icon.png' '${OTA_REMOTE_DIR}/assets/icon.png'
  mv -f '${REMOTE_STAGE}/releases/'* '${OTA_REMOTE_DIR}/releases/v${VERSION}/'
  mv -f '${REMOTE_STAGE}/root/'* '${OTA_REMOTE_DIR}/'
  rm -rf '${REMOTE_STAGE}'
  docker exec '${OTA_CONTAINER}' nginx -s reload
"
REMOTE_STAGE=""

echo "==> Published v${VERSION} to ${OTA_BASE_URL}!"
echo "    Linux:   ${LINUX_URL}"
if [[ -n "$WIN_URL" ]]; then
  echo "    Windows: ${WIN_URL}"
fi
if [[ -n "$MACOS_DMG_URL" ]]; then
  echo "    macOS:   ${MACOS_DMG_URL}"
  echo "    macOS OTA: ${MACOS_UPDATER_URL}"
fi
