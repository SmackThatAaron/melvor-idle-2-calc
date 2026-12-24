# Melvor Idle 2 Sim / Calc

A cross-platform portable desktop **simulator, supply-chain calculator, Combat/Auto-Eat lab, AFK schedule optimizer, and All-99 + Mastery leveling guide planner** for **Melvor Idle 2**, built with **Rust** + **Tauri v2** + **React 19** + **TypeScript**.

Every item, skill, recipe, combat area, dungeon, Slayer Master, quest, shop upgrade, Mastery Guild, modifier, and icon is extracted directly from your local Steam installation of Melvor Idle 2 — **strictly read-only, zero bundled game assets, and automatically patch-aware**.

**Downloads (Windows `.exe` & Linux `.AppImage` with signed OTA updates):** [melvor.ardynt.net](https://melvor.ardynt.net/)

## Workspaces

1. **Route Planner & Tailored Leveling Guide (`Planner`)**
   - **Tailored Leveling Guide (All-99 & All-Masteries):** Generates an end-to-end, save-aware phased roadmap across any mix of skills (`All 99`, `All 99 + Masteries`, `Skilling`, `Combat`, or `Custom`) with per-skill level and Mastery Guild rank targets.
   - Solves cross-skill synergies (e.g. tools, potions, Astrology, Shop unlocks, Quests, Mastery Guilds, Slayer areas), concurrent passive lanes (Farming, Ranching, Grain Mill), GP budgeting, and built-in supply safety buffers (`Item ×buffered (req technical)`), validated end-to-end by the stateful Monte Carlo ledger with live `.sav` sync.
   - **Specific Goal & Next Upgrade Planner:** Fast Quick/Deep routing for single-skill level targets, item quantities, Mastery Guild ranks, Combat targets, and highest-ROI next upgrades.
2. **Supply-Chain Calculator (`Calculator`)**
   - Solves full recursive crafting, gathering, passive (Farming, Grain Mill, Ranching), combat drop, dungeon, Slayer Master, openable, and shop supply chains with Monte Carlo precision (`Stage-1` instant preview + `Stage-2` deep refinement).
   - Computes **True Net GP/hr**, **Effective Target XP/hr**, **Total Multi-Skill XP/hr**, **Step-Only GP/XP**, opportunity-cost margins, and side-drop / byproduct crediting.
   - Interactive **Supply Tree** with live inline alternative-source delta dropdowns (`Δ Time`, `Δ GP/hr`, `Δ Target XP/hr`, `Δ Death %`), **DAG Graph** (`@xyflow/react`), **AFK Schedule Timeline** (`24h` single window or multi-block repeating schedules like `[6h, 6h, 12h]` with P90 safety-stock shortfall checks), **Pin Baseline** A/B comparison, **Outcome Histograms**, and **Stat Provenance Inspector**.
3. **Skill Ranking Browser & Money Guide (`Rankings`)**
   - Streams ranked results progressively across `All Skills`, `Combat (Enemies & Dungeons)`, `Slayer`, or any individual non-combat skill.
   - Sort by **True Net GP/hr**, **Effective Target XP/hr**, **Total XP/hr**, **Step-Only XP/hr**, **Safe Combat KPH**, or **Best for My AFK Schedule** (projecting daily XP/GP with idle-waste and stall/death badges).
   - Click any ranked method to jump straight into its full supply chain in the Calculator.
4. **Combat & Auto-Eat Lab (`Combat Lab`)**
   - Deep-dive tick-accurate combat simulator for **Enemies**, **Dungeons** (wave-by-wave lethality table), and **Slayer Masters** (weighted task pool table with block/skip/extend status, per-enemy KPH, Slayer XP/hr, and Slayer Coins/hr).
   - Visual **Auto-Eat Safety Gauge** comparing Enemy Worst-Case Hit (or Dungeon worst wave) against Auto-Eat Threshold / Safe Max Hit, flagging `SAFE (0% death)`, `FOOD EXHAUSTION RISK`, or `LETHAL ONE-SHOT RISK`, alongside exact Auto-Eat triggers/hr, food/hr, prayer/hr, per-rune burn/hr, ammo/hr, potions, status effects, and 1-click **Auto-Equip Safe Combat**.
5. **Profile & Loadouts (`Profile & Loadouts`)**
   - Read-only local `.sav` importer (auto-discovers Steam save files and never modifies Steam directories), plus manual profile editing, cloning, and persistence.
   - Full skill levels, shop unlocks, quests, Mastery Guild ranks/bonuses, pets, Hunting journal, Agility techniques/courses, Astrology constellations/nodes, Farming/Ranching mirrors, Slayer block/skip/extend rules, and 1-click **Auto-Equip Best Owned** across Equipment, Toolbelt, and Equipment Set Bonuses.

## Local Steam Auto-Detection & Safety Guarantees

- **Strictly Read-Only:** Never writes to, modifies, or locks your Steam install directory or Melvor Idle 2 `.sav` files.
- **Zero Personal Data Bundled:** No saves, credentials, or game assets are shipped in this repository or in release installers.
- **Linux Auto-Detection:** Checks `~/.local/share/Steam/steamapps/common/Melvor Idle 2`, `~/.steam/steam/...`, Flatpak Steam (`~/.var/app/com.valvesoftware.Steam/...`), and parses `libraryfolders.vdf` across mounted drives.
- **Windows Auto-Detection:** Checks `C:\Program Files (x86)\Steam\steamapps\common\Melvor Idle 2`, Steam registry keys, and `libraryfolders.vdf`.
- **Manual Override:** Use the **Steam Folder** button in the header to pick any custom install directory containing `MelvorIdle2.x86_64` or `MelvorIdle2.exe`.

## Architecture

- `crates/mi2-pck` — Read-only Godot 4 PCK extractor & Steam install fingerprinter
- `crates/mi2-data` — Live game catalog parser, Tier-1 filter, requirement evaluator, acquisition index, profile model
- `crates/mi2-save` — Read-only Melvor Idle 2 `.sav` binary/JSON importer
- `crates/mi2-sim` — Tick-accurate combat, skilling, passive, recursive supply-chain DAG, AFK schedule optimizer, Auto-Equip, and Multi-Skill / All-99 / Mastery Leveling Guide solver
- `src-tauri` — Tauri v2 IPC host, `mi2icon://` cached WebP asset protocol (Linux WebKitGTK & Windows WebView2), cancelable job coordinator & dedicated background Rayon pool
- `src/` — React 19 + TypeScript + Tailwind CSS v4 frontend

## Development

### Prerequisites

- **Rust** (stable toolchain, Edition 2024)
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
npx tauri build --no-bundle
```

### Cross-Platform CI Release Builds

GitHub Actions workflows (`.github/workflows/build-linux.yml`, `.github/workflows/build-windows.yml`, and `.github/workflows/release.yml`) run the Rust + TypeScript verification gate and produce signed desktop installers:

- **Linux (`ubuntu-22.04`):** `.AppImage` (+ `.sig`), `.deb`, and portable `.tar.gz`
- **Windows (`windows-latest`):** NSIS `.exe` installer (+ `.sig`) and portable `.zip`

## License

MIT — see [LICENSE](LICENSE). This project is an independent fan-made simulator and calculator and is not affiliated with or endorsed by Games by Malcs or Jagex.
