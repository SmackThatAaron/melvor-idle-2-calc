#!/usr/bin/env bash
set -euo pipefail

# Build a cryptographically signed Tauri v2 Linux AppImage and publish:
#   - https://melvor.ardynt.net/                 (public download landing page)
#   - https://melvor.ardynt.net/download/linux   (stable direct download redirect)
#   - https://melvor.ardynt.net/latest.json      (Tauri v2 OTA manifest)
#   - https://melvor.ardynt.net/releases/v<ver>/ (versioned signed artifacts)
# to the Dockge OTA server on 192.168.1.34 (/opt/stacks/melvor-calc-updater).
#
# Zero personal saves or user profiles are ever bundled in the AppImage; each user
# imports their own local Melvor Idle 2 Steam save after launching.
#
# Usage:
#   ./scripts/publish-ota.sh                         # publishes current version
#   ./scripts/publish-ota.sh 0.1.1 "Release notes"   # bumps version, builds, signs & publishes

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
KEY_PATH="${TAURI_SIGNING_PRIVATE_KEY_PATH:-$HOME/.tauri/melvor-idle-2-calc.key}"
OTA_SSH_HOST="${MI2_OTA_SSH_HOST:-docker}"
OTA_REMOTE_DIR="${MI2_OTA_REMOTE_DIR:-/opt/stacks/melvor-calc-updater/releases}"
OTA_BASE_URL="${MI2_OTA_BASE_URL:-https://melvor.ardynt.net}"
OTA_CONTAINER="${MI2_OTA_CONTAINER:-melvor-calc-updater}"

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
SHA256="$(sha256sum "$TMP_DIR/$SAFE_ARTIFACT" | awk '{print $1}')"
echo "${SHA256}  ${SAFE_ARTIFACT}" > "$TMP_DIR/${SAFE_ARTIFACT}.sha256"
SIZE_BYTES="$(stat -c%s "$TMP_DIR/$SAFE_ARTIFACT")"
SIZE_MIB="$(python3 -c "print(f'{${SIZE_BYTES} / (1024*1024):.1f} MiB')")"

REL_ARTIFACT_PATH="/releases/v${VERSION}/${SAFE_ARTIFACT}"
ARTIFACT_URL="${OTA_BASE_URL}${REL_ARTIFACT_PATH}"

# 1. Generate Tauri v2 OTA manifest (latest.json)
python3 - "$TMP_DIR/latest.json" "$VERSION" "$RELEASE_NOTES" "$PUB_DATE" "$ARTIFACT_URL" "$SIG_PATH" <<'PY'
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

# 2. Generate direct download redirect snippet for nginx (/download/linux)
echo "return 302 ${ARTIFACT_URL};" > "$TMP_DIR/download-redirects.conf"

# 3. Generate sleek public Download Landing Page (index.html)
python3 - "$TMP_DIR/index.html" "$VERSION" "$RELEASE_NOTES" "$PUB_DATE" "$SAFE_ARTIFACT" "$REL_ARTIFACT_PATH" "$SIZE_MIB" "$SHA256" <<'PY'
import html, pathlib, sys
out_path, version, notes, pub_date, artifact, rel_path, size_mib, sha256 = sys.argv[1:]
v_esc = html.escape(version)
notes_esc = html.escape(notes)
date_esc = html.escape(pub_date.replace("T", " ").replace("Z", " UTC"))
art_esc = html.escape(artifact)
rel_esc = html.escape(rel_path)
size_esc = html.escape(size_mib)
sha_esc = html.escape(sha256)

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
      --gold-border: rgb(224 173 72 / 0.42);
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
      max-width: 780px;
      margin: 0 auto;
      padding: clamp(2rem, 5vw, 3.75rem) 1.25rem 4rem;
    }}
    .hero {{
      display: flex;
      align-items: center;
      gap: 1rem;
      margin-bottom: 1.5rem;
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
      gap: 0.35rem;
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
    .download-row {{
      display: flex;
      flex-wrap: wrap;
      align-items: center;
      justify-content: space-between;
      gap: 1rem;
    }}
    .btn-gold {{
      display: inline-flex;
      align-items: center;
      justify-content: center;
      gap: 0.55rem;
      padding: 0.8rem 1.4rem;
      border-radius: 11px;
      background: linear-gradient(180deg, #e7ba5c 0%, #cf9938 100%);
      color: #16120b;
      font-weight: 700;
      font-size: 0.96rem;
      text-decoration: none;
      box-shadow: inset 0 1px 0 rgb(255 255 255 / 0.35), 0 8px 20px rgb(224 173 72 / 0.22);
      transition: filter 120ms ease-out, transform 100ms ease-out;
    }}
    .btn-gold:hover {{ filter: brightness(1.07); }}
    .btn-gold:active {{ transform: scale(0.985); }}
    .meta {{
      font-size: 0.82rem;
      color: var(--muted);
    }}
    .mono {{
      font-family: ui-monospace, "SF Mono", "JetBrains Mono", Menlo, Consolas, monospace;
      font-variant-numeric: tabular-nums;
    }}
    .notes {{
      margin: 1rem 0 0;
      padding-top: 0.9rem;
      border-top: 1px solid var(--border);
      font-size: 0.88rem;
      color: var(--muted);
    }}
    .notes strong {{ color: var(--text); }}
    h2 {{
      margin: 0 0 0.65rem;
      font-size: 0.98rem;
      color: var(--text);
    }}
    ol {{
      margin: 0;
      padding-left: 1.25rem;
      color: var(--muted);
      font-size: 0.88rem;
    }}
    ol li {{ margin-bottom: 0.45rem; }}
    code {{
      background: var(--bg);
      border: 1px solid var(--border);
      border-radius: 6px;
      padding: 0.12rem 0.4rem;
      font-size: 0.82rem;
      color: #f5d388;
      word-break: break-all;
    }}
    .checksum {{
      margin-top: 0.85rem;
      padding: 0.65rem 0.8rem;
      border-radius: 10px;
      background: var(--bg);
      border: 1px solid var(--border);
      font-size: 0.76rem;
      color: var(--dim);
      word-break: break-all;
    }}
    .links {{
      display: flex;
      flex-wrap: wrap;
      gap: 0.9rem;
      margin-top: 1.25rem;
      font-size: 0.82rem;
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
      <span class="badge">Linux x86_64 AppImage</span>
      <span class="badge">Clean Build · No Personal Saves Bundled</span>
    </div>

    <section class="card" aria-label="Download latest release">
      <div class="download-row">
        <div>
          <div style="font-weight:700;font-size:1.05rem;">Download for Linux (x86_64)</div>
          <div class="meta mono">{art_esc} · {size_esc} · {date_esc}</div>
        </div>
        <a class="btn-gold" href="/download/linux" download="{art_esc}">
          Download v{v_esc} (.AppImage)
        </a>
      </div>
      <div class="notes">
        <strong>What&apos;s new:</strong> {notes_esc}
      </div>
      <div class="checksum mono">
        SHA-256: {sha_esc}
      </div>
    </section>

    <section class="card" aria-label="Quick start instructions">
      <h2>Quick Start (Linux)</h2>
      <ol>
        <li>Make the AppImage executable and run it:
          <code>chmod +x {art_esc} &amp;&amp; WEBKIT_DISABLE_DMABUF_RENDERER=1 ./{art_esc}</code>
        </li>
        <li>On first launch, click <strong>Sync from Steam</strong> to read your local Melvor Idle 2 game data (strictly read-only).</li>
        <li>Click <strong>Import .sav</strong> in the sidebar to import your own Melvor Idle 2 save file — no personal save data is included with this download.</li>
        <li>Future updates are checked automatically against <span class="mono">melvor.ardynt.net</span> and signed cryptographically before installing.</li>
      </ol>
      <div class="links">
        <a href="{rel_esc}.sig">Minisign Signature (.sig)</a>
        <a href="{rel_esc}.sha256">SHA-256 File</a>
        <a href="/latest.json">OTA Manifest (latest.json)</a>
        <a href="/releases/">All Releases</a>
      </div>
    </section>
  </main>
</body>
</html>
"""
pathlib.Path(out_path).write_text(page)
PY

echo "==> Publishing v${VERSION} to ${OTA_SSH_HOST}:${OTA_REMOTE_DIR}..."
ssh -o ConnectTimeout=10 "$OTA_SSH_HOST" "mkdir -p '${OTA_REMOTE_DIR}/releases/v${VERSION}' '${OTA_REMOTE_DIR}/assets'"
scp -q "$REPO_ROOT/src-tauri/icons/128x128@2x.png" "${OTA_SSH_HOST}:${OTA_REMOTE_DIR}/assets/icon.png"
scp -q \
  "$TMP_DIR/$SAFE_ARTIFACT" \
  "$TMP_DIR/${SAFE_ARTIFACT}.sig" \
  "$TMP_DIR/${SAFE_ARTIFACT}.sha256" \
  "${OTA_SSH_HOST}:${OTA_REMOTE_DIR}/releases/v${VERSION}/"
scp -q \
  "$TMP_DIR/latest.json" \
  "$TMP_DIR/index.html" \
  "$TMP_DIR/download-redirects.conf" \
  "${OTA_SSH_HOST}:${OTA_REMOTE_DIR}/"
ssh -o ConnectTimeout=10 "$OTA_SSH_HOST" "
  chmod 644 '${OTA_REMOTE_DIR}/assets/icon.png' \
            '${OTA_REMOTE_DIR}/index.html' \
            '${OTA_REMOTE_DIR}/latest.json' \
            '${OTA_REMOTE_DIR}/download-redirects.conf' \
            '${OTA_REMOTE_DIR}/releases/v${VERSION}/${SAFE_ARTIFACT}' \
            '${OTA_REMOTE_DIR}/releases/v${VERSION}/${SAFE_ARTIFACT}.sig' \
            '${OTA_REMOTE_DIR}/releases/v${VERSION}/${SAFE_ARTIFACT}.sha256'
  docker exec '${OTA_CONTAINER}' nginx -s reload
"

echo "==> Verifying live public HTTPS OTA manifest at ${OTA_BASE_URL}/latest.json..."
curl -fsS "${OTA_BASE_URL}/latest.json"
echo
echo "==> Verifying public download page & direct redirect..."
curl -fsSI "${OTA_BASE_URL}/" | head -n 5
curl -fsSI "${OTA_BASE_URL}/download/linux" | head -n 6
echo "==> Published Melvor Idle 2 Calculator v${VERSION} to ${OTA_BASE_URL} successfully!"
