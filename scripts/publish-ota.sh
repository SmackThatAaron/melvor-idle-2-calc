#!/usr/bin/env bash
set -euo pipefail

# Build a cryptographically signed Tauri v2 Linux AppImage and publish it + latest.json
# to the Dockge OTA updater server on 192.168.1.34:8742 (/opt/stacks/melvor-calc-updater).
#
# Usage:
#   ./scripts/publish-ota.sh                      # publishes current version
#   ./scripts/publish-ota.sh 0.1.1 "Release notes" # bumps version, builds, signs & publishes

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
KEY_PATH="${TAURI_SIGNING_PRIVATE_KEY_PATH:-$HOME/.tauri/melvor-idle-2-calc.key}"
OTA_SSH_HOST="${MI2_OTA_SSH_HOST:-docker}"
OTA_REMOTE_DIR="${MI2_OTA_REMOTE_DIR:-/opt/stacks/melvor-calc-updater/releases}"
OTA_BASE_URL="${MI2_OTA_BASE_URL:-http://192.168.1.34:8742}"

NEW_VERSION="${1:-}"
RELEASE_NOTES="${2:-}"

if [[ ! -f "$KEY_PATH" ]]; then
  echo "ERROR: Tauri signing private key not found at $KEY_PATH" >&2
  echo "Generate one with: npx tauri signer generate -w \"$KEY_PATH\"" >&2
  exit 1
fi

cd "$REPO_ROOT"

if [[ -n "$NEW_VERSION" ]]; then
  if [[ ! "$NEW_VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+([-.][0-9A-Za-z.]+)?$ ]]; then
    echo "ERROR: Invalid semver version '$NEW_VERSION' (expected e.g. 0.1.1)" >&2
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
if [[ -z "$RELEASE_NOTES" ]]; then
  RELEASE_NOTES="$(git log -1 --pretty=%s 2>/dev/null || echo "Melvor Idle 2 Calculator v${VERSION}")"
fi

echo "==> Building signed Linux AppImage for v${VERSION}..."
# NO_STRIP=true avoids linuxdeploy strip errors on modern Arch/CachyOS glibc (.relr.dyn).
export NO_STRIP=true
export TAURI_SIGNING_PRIVATE_KEY="$(cat "$KEY_PATH")"
export TAURI_SIGNING_PRIVATE_KEY_PASSWORD="${TAURI_SIGNING_PRIVATE_KEY_PASSWORD:-}"

npx tauri build --bundles appimage

BUNDLE_DIR="$REPO_ROOT/target/release/bundle/appimage"
APPIMAGE_PATH="$(find "$BUNDLE_DIR" -maxdepth 1 -type f -name '*.AppImage' ! -name '*.sig' | head -n 1)"
SIG_PATH="${APPIMAGE_PATH}.sig"

if [[ -z "$APPIMAGE_PATH" || ! -f "$APPIMAGE_PATH" ]]; then
  echo "ERROR: Built AppImage not found in $BUNDLE_DIR" >&2
  exit 1
fi
if [[ ! -f "$SIG_PATH" ]]; then
  echo "ERROR: Signature file not found at $SIG_PATH" >&2
  exit 1
fi

SAFE_ARTIFACT="MelvorIdle2Calculator_${VERSION}_amd64.AppImage"
PUB_DATE="$(date -u +"%Y-%m-%dT%H:%M:%SZ")"
TMP_DIR="$(mktemp -d)"
trap 'rm -rf "$TMP_DIR"' EXIT

cp "$APPIMAGE_PATH" "$TMP_DIR/$SAFE_ARTIFACT"
cp "$SIG_PATH" "$TMP_DIR/${SAFE_ARTIFACT}.sig"

python3 - "$TMP_DIR/latest.json" "$VERSION" "$RELEASE_NOTES" "$PUB_DATE" "${OTA_BASE_URL}/releases/v${VERSION}/${SAFE_ARTIFACT}" "$SIG_PATH" <<'PY'
import json, pathlib, sys
out_path, version, notes, pub_date, url, sig_path = sys.argv[1:]
signature = pathlib.Path(sig_path).read_text().strip()
manifest = {
    "version": version,
    "notes": notes,
    "pub_date": pub_date,
    "platforms": {
        "linux-x86_64": {
            "signature": signature,
            "url": url,
        }
    },
}
pathlib.Path(out_path).write_text(json.dumps(manifest, indent=2) + "\n")
PY

echo "==> Publishing v${VERSION} to ${OTA_SSH_HOST}:${OTA_REMOTE_DIR}..."
ssh -o ConnectTimeout=10 "$OTA_SSH_HOST" "mkdir -p '${OTA_REMOTE_DIR}/releases/v${VERSION}'"
scp -q "$TMP_DIR/$SAFE_ARTIFACT" "$TMP_DIR/${SAFE_ARTIFACT}.sig" "${OTA_SSH_HOST}:${OTA_REMOTE_DIR}/releases/v${VERSION}/"
scp -q "$TMP_DIR/latest.json" "${OTA_SSH_HOST}:${OTA_REMOTE_DIR}/latest.json.tmp"
ssh -o ConnectTimeout=10 "$OTA_SSH_HOST" "chmod 644 '${OTA_REMOTE_DIR}/releases/v${VERSION}/${SAFE_ARTIFACT}' '${OTA_REMOTE_DIR}/releases/v${VERSION}/${SAFE_ARTIFACT}.sig' '${OTA_REMOTE_DIR}/latest.json.tmp' && mv -f '${OTA_REMOTE_DIR}/latest.json.tmp' '${OTA_REMOTE_DIR}/latest.json'"

echo "==> Verifying live OTA manifest at ${OTA_BASE_URL}/latest.json..."
curl -fsS "${OTA_BASE_URL}/latest.json"
echo
echo "==> Verifying artifact HTTP headers..."
curl -fsSI "${OTA_BASE_URL}/releases/v${VERSION}/${SAFE_ARTIFACT}" | head -n 6
echo "==> Published Melvor Idle 2 Calculator v${VERSION} successfully!"
