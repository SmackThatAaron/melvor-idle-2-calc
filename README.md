# Melvor Idle 2 Calculator

A cross-platform portable desktop supply-chain, skill ranking, AFK schedule, and Combat/Auto-Eat simulator for **Melvor Idle 2**, built with **Rust** + **Tauri v2** + **React 19** + **TypeScript**.

Every item, skill, recipe, combat area, dungeon, Slayer Master, modifier, and icon is extracted directly from your local Steam installation of Melvor Idle 2 — strictly read-only, zero bundled game assets, and automatically patch-aware.

## Workspaces

1. **Supply-Chain Calculator (`Calculator`)**
   - Solves full recursive crafting, gathering, passive (Farming, Grain Mill, Ranching), combat drop, dungeon, Slayer Master, openable, and shop supply chains with Monte Carlo precision (`Stage-1` instant preview + `Stage-2` 2,000 / 10,000 trial refinement).
   - Computes **True Net GP/hr**, **Effective Target XP/hr**, **Total Multi-Skill XP/hr**, **Step-Only GP/XP**, opportunity-cost margins, and side-drop / byproduct crediting.
   - Interactive **Supply Tree** with live inline alternative-source delta dropdowns (`Δ Time`, `Δ GP/hr`, `Δ Target XP/hr`, `Δ Death %`), **DAG Graph** (`@xyflow/react`), **AFK Schedule Timeline** (`24h` single window or multi-block repeating schedules like `[6h, 6h, 12h]` with P90 safety-stock shortfall checks), **Pin Baseline** A/B comparison, **Outcome Histograms**, and **Stat Provenance Inspector**.
2. **Skill Ranking Browser (`Rankings`)**
   - Streams ranked results progressively across `All Skills`, `Combat (Enemies & Dungeons)`, `Slayer`, or any individual non-combat skill.
   - Sort by **True Net GP/hr**, **Effective Target XP/hr**, **Total XP/hr**, **Step-Only XP/hr**, **Safe Combat KPH**, or **Best for My AFK Schedule** (projecting daily XP/GP with idle-waste and stall/death badges).
   - Click any ranked method to jump straight into its full supply chain in the Calculator.
3. **Profile & Loadouts (`Profile & Loadouts`)**
   - Read-only local `.sav` importer (auto-discovers Steam save files and backs up nothing inside Steam directories), plus manual profile editing, cloning, and persistence.
   - Full skill levels, shop unlocks, quests, mastery guild ranks/bonuses, pets, Hunting journal, Agility techniques/courses, Astrology constellations/nodes, Farming/Ranching mirrors, Slayer block/skip/extend rules, and 1-click **Auto-Equip Best Owned** across Equipment, Toolbelt, and all 42 Equipment Set Bonuses.
4. **Combat & Auto-Eat Lab (`Combat Lab`)**
   - Deep-dive tick-accurate combat simulator for **Enemies**, **Dungeons** (wave-by-wave lethality table), and **Slayer Masters** (weighted task pool table with block/skip/extend status, per-enemy KPH, Slayer XP/hr, and Slayer Coins/hr).
   - Visual **Auto-Eat Safety Gauge** comparing Enemy Worst-Case Hit (or Dungeon worst wave) against Auto-Eat Threshold / Safe Max Hit, flagging `SAFE (0% death)`, `FOOD EXHAUSTION RISK`, or `LETHAL ONE-SHOT RISK`, alongside exact Auto-Eat triggers/hr, food/hr, prayer/hr, per-rune burn/hr, ammo/hr, potions, status effects, and 1-click **Auto-Equip Safe Combat**.

## Local Steam Auto-Detection & Safety Guarantees

- **Strictly Read-Only:** The calculator never writes to, modifies, or locks your Steam install directory or Melvor Idle 2 `.sav` files.
- **Linux Auto-Detection:** Checks `~/.local/share/Steam/steamapps/common/Melvor Idle 2`, `~/.steam/steam/...`, Flatpak Steam (`~/.var/app/com.valvesoftware.Steam/...`), and parses `libraryfolders.vdf` across mounted drives.
- **Windows Auto-Detection:** Checks `C:\Program Files (x86)\Steam\steamapps\common\Melvor Idle 2`, Steam registry keys, and `libraryfolders.vdf`.
- **Manual Override:** Use the **Steam Folder** button in the header to pick any custom install directory containing `MelvorIdle2.x86_64` or `MelvorIdle2.exe`.
- **Tier-1 Live Data Filtering:** Automatically strips disabled, unattached, and unreachable game content (`FiremakingBonfire`, `Distillery`, `RingSlot2`, `UniqueCombatSlot`, `MiningGlobalBonus`), while live Early Access items referencing `missing_artwork.png` remain playable with fallback initials badges (and `mi2icon://` never serves `missing_artwork.png`).

## Architecture

- `crates/mi2-pck` — Read-only Godot 4 PCK extractor & Steam install fingerprinter
- `crates/mi2-data` — Live game catalog parser, Tier-1 filter, requirement evaluator, acquisition index, profile model
- `crates/mi2-save` — Read-only Melvor Idle 2 `.sav` binary/JSON importer
- `crates/mi2-sim` — Tick-accurate combat, skilling, passive, recursive supply-chain DAG, AFK schedule optimizer, and Auto-Equip simulator
- `src-tauri` — Tauri v2 IPC host, `mi2icon://` cached WebP asset protocol (Linux WebKitGTK & Windows WebView2), cancelable job manager
- `src/` — React 19 + TypeScript + Tailwind CSS v4 frontend

## Development

### Prerequisites

- **Rust** (stable toolchain)
- **Node.js** 22+ and `npm`
- **Linux system libraries (for Tauri v2 / WebKitGTK 4.1):**
  ```bash
  sudo apt-get install -y libwebkit2gtk-4.1-dev libappindicator3-dev librsvg2-dev patchelf libssl-dev pkg-config build-essential
  ```

### Run in Development

```bash
npm install
npm run tauri dev
```

### Verification Suite

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm run typecheck && npm run test && npm run build
```

## Portable Desktop Builds

### Local Linux Build

```bash
# Full release bundles (AppImage + .deb, requires linuxdeploy/appimagetool on PATH)
npx tauri build

# Debug desktop binary (fast local verification)
npx tauri build --debug

# Standalone binary without bundler dependencies
npx tauri build --bundles none
```

### Cross-Platform CI Release Builds

Pushing a version tag (`v*`) or running **Release Portable Builds** via GitHub Actions (`.github/workflows/release.yml`) runs the full Rust + TypeScript verification gate and produces:

- **Linux (`ubuntu-22.04`):** `.AppImage`, `.deb`, and standalone `melvor-idle-2-calc-linux-x86_64-portable.tar.gz`
- **Windows (`windows-latest`):** NSIS `.exe` installer and standalone `melvor-idle-2-calc-windows-x86_64-portable.zip`
