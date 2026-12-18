# Melvor Idle 2 Calculator & Supply-Chain Simulator — Design Specification

> **Status:** Ready for Approval (builder-checked)  
> **Target Repository:** `~/Projects/melvor-idle-2-calc` (registered in `~/Projects/README.md`)  
> **Date:** 2026-12-17

---

## 1. Intent & Why

Players of **Melvor Idle 2** want to know the **true** XP/hr, net GP/hr, and time required to craft items, farm drops, or reach level/quantity goals — not isolated step-only rates that ignore upstream gathering, crafting chains, shop/bank input costs, consumable depletion, or combat survival/Auto-Eat overhead.

This application is a **portable, single-launch desktop app (Linux & Windows)** backed directly by the player's local Steam Melvor Idle 2 installation (`MelvorBase.json`, `Locale/en_GB.po`, `.ctex` icons, and formulas verified against `GamesByMalcs.Melvor2.dll`). It models **100% of Melvor Idle 2's live skills, stats, consumables, and combat mechanics** using a multi-threaded **Rust Monte Carlo & tick-by-tick simulator**, paired with an interactive recursive supply-chain calculator where **any item's source can be switched via a dropdown** to immediately see the exact time, XP, and GP deltas across alternative farming methods.

---

## 2. Goals, Non-Goals & Anti-Goals

### Goals
- **100% patch-accurate local data:** Extract `MelvorBase.json` (15.3 MB), `en_GB.po`, and real game icons (`.ctex` WebP/PNG) directly from the user's local Melvor Idle 2 Steam install on Linux or Windows with a 1-click re-sync.
- **Strict availability filtering:** Never expose unreleased/disabled Early Access features (e.g., `FiremakingBonfire` with `missing_artwork.png`) or unobtainable placeholder items; hide live progression-locked content by default until the player profile meets its prerequisites (with an opt-in "Preview Locked / What-If" toggle).
- **Full 100% skill, proficiency & stat fidelity:** Simulate every non-combat gathering/production skill, real-time passive Farming & Ranching, and full Combat/Slayer — including **all skill-specific proficiency & sub-leveling systems** (Hunting per-animal Journal leveling, Agility Technique leveling / obstacle difficulty / traps / shortcuts, Thieving stages / perception / distractions / heists, Astrology constellation knowledge & minor node scaling, Ranching pack satisfaction & variant bonuses, Farming grown bonuses, Mastery Guild ranks/bonuses), **Auto-Eat & food consumption everywhere damage occurs** (Combat, Thieving, Agility traps), and dynamic mid-run leveling of skills & proficiencies.
- **True end-to-end rate math with input costs:** Account for upstream crafting/farming time, direct gold fees, opportunity cost of banked/skipped inputs and non-self-farmed consumables, active vs. passive wall-clock time separation, and side-drop crediting.
- **Interactive alternative-farming comparison:** Every item in a supply chain offers a dropdown of valid acquisition methods with live inline `Δ Time`, `Δ XP`, and `Δ GP` previews, plus baseline pinning for side-by-side route diffs.
- **AFK session & check-in schedule optimization:** Let players define custom AFK check-in schedules (e.g., 1×/day `24h`, or repeating multi-block patterns like `6h → 6h → 12h overnight`) so the simulator models check-in-only activity switches, idle-waste from mid-session input/consumable/food exhaustion, offline progress caps, non-automated Farming/Ranching harvest alignment, and auto-balances which steps belong in short vs. long AFK blocks.
- **Full Monte Carlo & tick simulation:** Multi-threaded Rust (`rayon`) simulation producing Mean, P50 Median, P10/P90 bounds, distributions, and full per-stat modifier provenance.

### Non-Goals
- No cloud backend, user accounts, or online wiki scraping dependency.
- No game automation, botting, memory injection, or writing/modifying Melvor Idle 2 save files or binaries (strictly read-only access to Steam install and `.sav` files).
- No mobile app build in v1 (desktop Linux & Windows focus).

### Anti-Goals (Failure Conditions)
- Exposing locked-away/unreleased features (like Bonfires) or unobtainable items in selectable lists.
- Overstating GP/hr by ignoring shop fees, banked input opportunity cost, or potion/food/rune/ammo consumption costs.
- Guessing Melvor Idle 1 formulas instead of matching Melvor Idle 2's actual `GamesByMalcs.Melvor2.dll` mechanics.
- Blocking or lagging the UI while Monte Carlo trials run.

---

## 3. Architectural Approaches Considered

| Approach | Summary | Trade-offs | Decision |
|---|---|---|---|
| **Tauri v2 (Rust engine + React/TS UI)** | Native multi-threaded Rust backend (`rayon`) for PCK extraction, `.sav` parsing, and Full Monte Carlo + tick combat sim; React + TypeScript + Vite UI via native system WebView. | Tiny portable Linux & Windows binaries; zero-GC C-level simulation speed; fast iteration for dense tree-tables, searchable multi-metric dropdowns, real game icons, and visual DAGs. | **Selected** |
| **Pure Rust (`eframe`/`egui`)** | Single-language native immediate-mode desktop app (`egui` + `egui_plot`). | True single-file binary with zero WebView, but significantly slower to build & polish rich nested searchable dropdowns with inline multi-column delta badges, complex tree-tables, and node-graph canvases. | Rejected |
| **C# / .NET + Avalonia UI** | Same runtime as Melvor Idle 2 (`GamesByMalcs.Melvor2.dll`), single-file AOT/self-contained publish. | Natural schema alignment with game DLL, but heavier cross-platform UI styling iteration and less snappy visual-graph ecosystem than React/TS. | Rejected |
| **Go + Wails (Go + React/TS)** | Go backend + React/TS UI in a single portable binary. | Fast compile times, but Go isn't installed locally and GC pauses are less ideal than Rust `rayon` for tight Monte Carlo combat tick loops. | Rejected |

---

## 4. System Architecture & Workspace Layout

Project root: `~/Projects/melvor-idle-2-calc` (Cargo workspace + Vite/React frontend).

```text
melvor-idle-2-calc/
├── Cargo.toml                     # Rust workspace root
├── crates/
│   ├── mi2-pck/                   # Cross-platform Steam locator + Godot PCK v4 extractor + GST2 .ctex -> WebP/PNG + .po parser
│   ├── mi2-data/                  # Normalized MelvorBase catalog, Tier-1 availability filter, requirement evaluator, acquisition DAG index
│   ├── mi2-sim/                   # Modifier aggregator (with provenance), skill engines, Farming/Ranching model, tick-by-tick Combat/Dungeon sim, Supply-Chain solver, Rayon 2-stage MC runner
│   └── mi2-save/                  # Optional read-only Melvor Idle 2 .sav deserializer -> PlayerProfile mapper
├── src-tauri/                     # Tauri v2 shell, IPC commands, icon asset protocol, profile persistence, cancelable sim job manager
├── src/                           # React 19 + TypeScript + Vite frontend
│   ├── features/calculator/       # Target picker, KPI summary, Pin Baseline diff, Collapsible Tree Table, Alternative-Farming Dropdown, Visual Node Graph tab, Stat Inspector drawer
│   ├── features/rankings/         # Skill Ranking Browser (sortable unlocked methods table)
│   ├── features/profile/          # Owned-item pool, per-skill loadouts, Auto-Equip optimizer, unlock checklists, consumable quantities, .sav import
│   └── features/combat/           # Combat & Auto-Eat Lab (stat breakdown, Auto-Eat threshold gauge, food/prayer/rune/ammo burn, survival %, dungeon waves)
└── docs/                          # Formula calibration notes (extracted from GamesByMalcs.Melvor2.dll) & design/plan docs
```

---

## 5. Local Game Data, Icons & Availability Filtering

### 5.1 Cross-Platform Steam Auto-Detection & Sync (`mi2-pck`)
- **Linux discovery:** Scan `~/.local/share/Steam`, `~/.steam/steam`, `~/.var/app/com.valvesoftware.Steam/.local/share/Steam`; parse `steamapps/libraryfolders.vdf` across all mounted libraries (e.g., `/mnt/NVME`) for `steamapps/common/Melvor Idle 2/MelvorIdle2.x86_64`.
- **Windows discovery:** Query Steam install path from Windows registry (`HKCU\Software\Valve\Steam`, `HKLM\SOFTWARE\WOW6432Node\Valve\Steam`) + default `C:\Program Files (x86)\Steam`, parse `libraryfolders.vdf` for `steamapps\common\Melvor Idle 2\MelvorIdle2.exe`.
- **Manual fallback:** File/folder picker persisted in app settings so portable runs work regardless of install location.
- **Godot PCK v4 reader:** Reads the trailing 12-byte `GDPC` footer (`size: u64, magic: "GDPC"`), locates embedded PCK (`total - 12 - size`), parses format-4 header (`flags & 2 = PACK_REL_FILEBASE`, `file_base`, `dir_base`), and streams:
  1. `Data/Packages/MelvorBase.json` (~15.3 MB)
  2. `Locale/en_GB.po` (~2.65 MB)
  3. All referenced `.ctex` icon files (`GST2` v1 header; `data_fmt == 2` WebP or `data_fmt == 1` PNG payload extracted directly without lossy re-encoding) into platform cache dir (`dirs::cache_dir()/melvor-idle-2-calc/icons/<hash>.webp`) indexed by `res://` asset path.
- **Patch freshness & Early Access resilience *(architect call)*:** Record binary fingerprint (`size + mtime + MelvorBase.json MD5`). On launch, detect if Steam patched the game and prompt/auto-run re-extraction (also available anytime via 1-click **"Sync from Steam"** button). `mi2-data` deserializes with **graceful unknown-field/modifier retention**: if a future Early Access patch introduces new modifier keys or mechanics, Steam Sync succeeds cleanly and flags any unmodeled modifiers prominently in `StatBreakdown` and the Sync status banner rather than crashing.

### 5.2 Strict Two-Tier Availability Gate (`mi2-data`)
1. **Tier 1 — Unreleased / Unobtainable Content (Always Hard-Stripped at Normalization):**
   - `GamesByMalcs.Melvor2.dll` inspection is **development-time only** *(architect call)* — used during build/updates to calibrate exact formulas and maintain the Tier-1 feature-exclusion table (shipped runtime Steam Sync reads only the Godot PCK: `MelvorBase.json`, `en_GB.po`, and `.ctex` icons).
   - Strip disabled/unfinished systems (explicitly including `FiremakingBonfire`, which uses `res://Assets/Icons/missing_artwork.png`, and any other stubbed objects with `missing_artwork.png` or disabled UI hooks).
   - Compute a **reachability fixed-point** from live obtainable roots (starting items, live gathering/crafting/thieving/hunting/farming/ranching/astrology/agility outputs, live shop purchases, live enemy/dungeon drops, live quests/pets/item upgrades, cross-checked with `CompletionLog.ItemCompletionOrder`). Any item with zero live acquisition paths is excluded from player selection and acquisition graphs.
2. **Tier 2 — Live Progression Locks (Hidden by Default + Opt-In "Preview Locked / What-If"):**
   - Evaluate `Requirements`, `UnlockRequirements`, and `DisplayRequirements` on every recipe, item, toolbelt slot, shop purchase, combat area, dungeon, agility obstacle/course, astrology node, and prayer against the active `PlayerProfile` (skill levels, completed quests, shop purchases, mastery guild ranks, item/enemy unlocks).
   - By default, selectors and alternative-farming dropdowns only show options the player has unlocked.
   - Enabling **"Preview Locked (What-If)"** reveals locked options clearly badged with their missing prerequisite(s) so players can model future gear/unlocks without accidentally mixing them into current-character calculations.

---

## 6. Formula Calibration & 100% Stat Fidelity (`mi2-sim`)

### 6.1 Calibration Against `GamesByMalcs.Melvor2.dll`
During Phase 1 (before implementing simulation formulas), we inspect `GamesByMalcs.Melvor2.dll` (read-only .NET metadata/IL inspection) to document and unit-test Melvor Idle 2's exact rules in `docs/formula-spec.md`:
- Global vs. Component modifier stacking order (additive vs. multiplicative, flat vs. percent, min/max clamps such as action interval floor, preservation cap, doubling/extra-product behavior).
- Conditional modifier evaluation (`Condition`, `Scaling`, `LocalContext`, `FromContext`, `DaySegment`, `WeatherType`).
- Skill-specific mechanics & sub-leveling / proficiency systems:
  - **Mastery Guild:** Ranks (175), Bonuses (150), and Tasks (3,405) across all skills.
  - **Equipment & Toolbelts:** 12 Equipment Slots, 42 Equipment Set Bonuses, 4 Loadout Slots, and all 175 Skill/Combat Toolbelt Slots.
  - **Hunting Proficiency & Mechanics:** Per-animal Journal XP (`BaseJournalTrackingExperience`, `BaseJournalTrappingExperience`) unlocking all 24 `HuntingJournalBonus` tiers (tracking interval & trapping success scaling), tracking steps & intervals, trap types/tools, `PreferredBait` + `BaitModifierTemplate`, surveying (`BaseSurveyingExperience`, `SurveyingProducts`), rare species rolls, and `EnableTrapless` / `TraplessBonuses`.
  - **Agility Techniques, Courses & Traps:** All 5 `AgilityTechnique` levels (1–40+) earning `BaseTechniqueExperience` on `AgilityCoursePath`s, obstacle `Difficulty` vs. Technique level checks activating `DifficultyMetBonuses` (e.g., `RepeatFailedObstacleChance`), obstacle fail/trap `Damage` (integrated with Auto-Eat & food consumption!), `ShortcutCosts` / `ShortcutRequirements`, course `EntryCost`, `CompletionRewards`, and `TimedCompletionRewards`.
  - **Thieving Mechanics:** Multi-stage targets (`Stages`), `Perception` vs. stealth success/fail, fail `Damage` (integrated with Auto-Eat & food consumption!), `ThievingDistraction` (36), `ThievingHeistBonus` (16), and common/rare/completion/currency drop tables.
  - **Astrology:** Constellations (12), Nodes (280), Star Nodes (240), `BaseKnowledge` accrual, `MinorNodeUnlockKnowledge`, `PerMinorNodeBonuses`, and observation/table/item/bonus events.
  - **Farming & Ranching:** Farming plots (47), crops (49), `BonusesWhenGrown`, Grain Mill (6 recipes), compost/automation upgrades; Ranching lands (15), enclosures (53), `RanchingEnclosureUpgrade`s, animals (20), variants (165) with `SelfBonuses` & `GlobalBonuses`, and `PackSatisfactionBonuses`.
- **Combat, Slayer Task Meta-Simulator & Global Auto-Eat:**
  - **Combat Core:** Combat Level, Accuracy/Evasion/Hit Chance, Min/Max Hit, Combat Triangle, Elemental Bonuses, Damage Reduction, Attack Speed, Crit/Lifesteal, HP Regen, Prayer point drain, Spell rune cost & Imbuement procs, **Auto-Eat threshold, heal efficiency, trigger timing, and food consumption (shared across Combat, Thieving fail damage, and Agility obstacle/trap damage!)**, respawn timers, Dungeon waves/chests, and all status/passive effects (`StunEffect`, `DamageOverTimeEffect`, `BleedEffect`, `EndOfTurnDamageEffect`, `EndOfTurnHealingEffect`, `TurnCountingEffect`, `AttackChargingEffect`, `AttackCountingEffect`, `StackingEffect`, `OvergrowthEffect`, `CombatPassive`).
  - **Full Slayer Task Meta-Simulator (v1):** Simulates all 10 `SlayerMaster` task loops — weighted enemy pool rolls, kill-count ranges, Slayer area modifiers/requirements, user-configured **block/skip/reroll rules**, and per-monster loadout mapping (or fallback combat loadout) — producing exact **Slayer XP/hr**, **Slayer Coins/hr**, combat XP/hr, food/consumable burn, and death risk across tasks. Slayer Coins/hr also acts as a real acquisition source in the supply-chain DAG for Slayer-Coin shop purchases!

### 6.2 Stat Provenance Inspector
Every aggregated stat value is computed alongside a structured provenance list:
```rust
struct StatBreakdown {
    stat_key: String,
    final_value: f64,
    clamped_from: Option<f64>,
    contributions: Vec<ModifierContribution>, // source (Equipment/SetBonus/Toolbelt/Potion/Prayer/Shop/MasteryGuild/Quest/Pet/Astrology/Agility/Weather), label, delta, active
}
```
Clicking any stat in the UI opens the **Stat Breakdown Inspector** so the player can verify 1:1 parity against Melvor Idle 2 in-game.

---

## 7. Player Profile, Owned-Item Pool & Per-Skill Loadouts

### 7.1 Profile Schema (Persisted Locally as JSON)
Multiple named profiles (cloneable for what-if testing), stored in platform app-data directory (`dirs::data_dir()/melvor-idle-2-calc/profiles/`):
- **Skill & Sub-Skill Progression:** Current level/XP per skill, Mastery Guild Ranks & Bonuses unlocked, **per-animal Hunting Journal levels/XP**, **Agility Technique levels/XP**, **Astrology Constellation knowledge & unlocked minor/star nodes**, **Thieving unlocked distractions/heists**, and **Ranching pack satisfaction & active animal variants**.
- **Global Unlocks & Passive Assignments:** Shop Purchases (with tier/count), Completed Quests, Owned Pets, Astrology Constellation/Node unlocks, Agility active Course/Obstacles, Slayer Master block/skip preferences, Farming unlocked Plots & upgrades (plus optional currently planted global-buff plots & manual harvest check-in lag, default `0` for automated plots), Ranching Lands/Enclosures/Upgrades (plus active global-buff enclosures).
- **Per-Item Preferred Sources:** Optional user-pinned default farming source per item (takes precedence over auto-optimization when expanding supply chains).
- **AFK Check-In Schedule:** Toggle between `Continuous / Active Switching` (instant swaps the moment a step finishes) and **Custom AFK Schedule** — either a single repeating interval (e.g., `1×/day = 24h`) or a multi-block repeating pattern (e.g., `[6h, 6h, 12h]` with optional game offline-cap enforcement).
- **Environment:** `TimeAndWeather` mode — either `Average Full Cycle` (weighted across day segments & weather probabilities) or pinned (`DaySegment` + `WeatherType`).
- **Owned-Item Pool:** Checked-off owned equipment, skill tools, toolbelt items, and bank/consumable inventory with **exact integer quantities** for every potion (per group & potency tier) and every profession consumable (bait, runes, ammo, food, prayer consumables, charcoal, traps, feed, toolbelt utility charges, etc.), plus optional bank stock quantities for crafting inputs.
- **Per-Skill Loadouts:** Each skill stores its own configured loadout (plus optional per-monster overrides for Slayer/Combat):
  - 12 Equipment Slots (respecting slot compatibility & set bonuses)
  - Skill-specific unlocked `ToolbeltSlots`
  - Active Consumables (potions, food, bait, runes, ammo, spells, prayers, imbuements, traps/tools) + per-consumable depletion mode.
- **1-Click "Auto-Equip Best Owned" *(target-contextual — architect call)*:** Evaluates owned **Equipment + Toolbelt Slots** (respecting all 42 equipment set bonuses) directly against a **specific target activity/enemy** via `mi2-sim` (available inline in the Calculator & Combat Lab, and with a target selector in the Profile Loadout Builder) to optimize for:
  - `Max XP/hr`
  - `Max Net GP/hr`
  - `Fastest Action Speed`
  - `Best Combat Kills/hr (Safe Auto-Eat)`
  Consumables, food, prayers, and spells stay under explicit player control by default, with an opt-in **"Also suggest best owned food/potion"** checkbox so rare consumables are never silently swapped in.
- **Inline Tree Overrides:** Any node inside a supply-chain tree can temporarily override its skill's default loadout/consumables without mutating the base profile.

### 7.2 Optional Local `.sav` Import (`mi2-save`)
- Auto-detects saves in `~/.local/share/Games By Malcs/Melvor Idle 2/steam/<steamId>/saves/*.sav` (Linux) and `%APPDATA%\Games By Malcs\Melvor Idle 2\steam\<steamId>\saves\*.sav` (Windows), plus manual file picker.
- Binary format mapped read-only from `GamesByMalcs.Melvor2.dll`'s serializer. Populates skill levels, bank & consumable quantities, unlocks, toolbelts, and equipped loadouts into a new or refreshed profile.
- Manual profile editing remains 100% first-class; if a future game patch changes `.sav` binary layout before the parser updates, the UI reports a clear non-fatal notice and preserves manual profile workflows.

---

## 8. Supply-Chain DAG, Alternative Farming & True Rate Math

### 8.1 Recursive Supply-Chain DAG & Acquisition Sources
Every item exposes all unlocked live sources in its **Alternative-Farming Dropdown**:
- `Recipe` (Artisan / Cooking / Firemaking / Herblore / Beastcrafting / GrainMill)
- `Gathering` (Woodcutting / Mining / Fishing / Hunting / Thieving / Astrology)
- `Passive` (Farming / Ranching)
- `Combat Drop` (specific Enemy or Dungeon / Openable chest)
- `Shop Purchase` (GP or secondary currency; secondary currency like Slayer Coins can itself optionally expand into farming time or cost)
- `Use Bank Stock` (0 farming time; deducts item sell value as opportunity cost)

**Default Auto-Expansion Policy:** When first selecting a target, expanding a craft option inside an Alternative-Farming Dropdown, or computing the **Skill Ranking Browser**, child ingredients automatically resolve in priority order:
1. User's saved **Preferred Source** for that item (if set in `PlayerProfile`).
2. Otherwise, **auto-optimized** for the currently active objective metric (fastest time / highest Effective Target XP/hr / highest True Net GP/hr) over unlocked non-cyclic sources using memoized bottom-up DAG evaluation.

**Bank Stock Semantics (Hybrid Bank-First vs. Steady-State):**
- In **Goal / Duration / Max-from-Stock modes**, farming nodes automatically consume entered **bank stock first** and farm only the remaining deficit (deducting the consumed bank portion's sell value in $\text{GP}_{\text{banked}}$; individually toggleable per node to ignore bank stock if desired).
- In **Steady-State (`/hr`) mode**, one-time bank stock is **ignored by default** so hourly rates remain pure sustainable rates (unless the user explicitly picks `Use Bank Stock` for a node).
- **Shared Finite Stock Across Branches *(architect call)*:** When multiple nodes in the same DAG draw from the same finite consumable or banked item (e.g., Combat and Thieving both consuming the same Food under `Deplete`), stock is allocated chronologically in **upstream-first topological execution order** (upstream gathering/combat runs before downstream crafting), with a clear shared-stock indicator badge in the tree.

**Cycle Handling:** Before expanding a branch, track the ancestor item stack; any source that would create a cycle (e.g., Item A → Item B → Item A, or a self-sustained potion requiring itself) is flagged with a cycle badge and prevented from infinite recursion (defaulting to a non-cyclic source or `Use Bank Stock`).

### 8.2 Active Time vs. Passive Wall-Clock Time, Slot Allocation & Side-Drops
- **Active Time ($T_{\text{active}}$):** Sequential sum of time spent in active skills across all farmed/crafted/combat nodes in the chain.
- **Passive Time ($T_{\text{passive}}$):** Maximum concurrent wall-clock growth/production bottleneck across Farming plots and Ranching enclosures (plus minimal active harvest/replant overhead where applicable).
- **Farming/Ranching Slot Allocation *(architect call)*:** Passive nodes default to dedicating all eligible unlocked plots/enclosures in the player's profile (auto-partitioning across multiple simultaneous chain crops/animals to minimize $\max(T_{\text{passive}})$, with manual per-node plot/enclosure count overrides). A toggle controls whether dedicating plots/enclosures to the supply chain **displaces** currently growing global-buff crops/animals (removing their `BonusesWhenGrown` / `GlobalBonuses` from active skills during that chain). Non-automated plots support a configurable harvest check-in delay (default instant).
- **Rate Denominator Toggle:** Defaults to **$T = T_{\text{active}}$** (since Farming/Ranching grow in the background while actively skilling/fighting), with a 1-click header toggle to **Wall-Clock Bottleneck $T = \max(T_{\text{active}}, T_{\text{passive}})$**. Both Active Time and Passive Time are always displayed side-by-side.
- **Side-Drop & Byproduct Crediting:** Incidental outputs (e.g., gems from Mining, Ash/Charcoal from Firemaking, secondary Thieving/Monster loot) are pooled across the DAG:
  1. First credited against any matching sub-component demand elsewhere in the same tree (reducing required upstream farming time).
  2. Remaining surplus valued at vendor sell price into $\text{GP}_{\text{byproducts}}$ (with a per-item toggle to "Keep / Exclude from GP").

### 8.3 Input Cost & "True Rate" Valuation Formulas
For any simulated trial producing final target output over denominator duration $T$ (hours):
- **Direct Gold Costs ($\text{GP}_{\text{direct}}$):** Shop purchases, repair/action fees, enclosure/plot gold costs.
- **Banked/Skipped Input Costs ($\text{GP}_{\text{banked}}$):** Vendor sell value (or shop buy price if non-sellable shop item) of any sub-component set to `Use Bank Stock`.
- **Non-Self-Farmed Consumable Costs ($\text{GP}_{\text{cons}}$):** Vendor sell value (or shop buy price) of consumed potions, food, bait, runes, ammo, prayer consumables, traps, feed, and charges whose mode is `Deplete` or `Infinite` (NOT double-counted if set to `Self-Sustain`, because `Self-Sustain` already includes their farming time & direct costs in the tree!).
- **Primary Headline Metrics:**
  - **True Net GP/hr:** $(\text{GP}_{\text{output}} + \text{GP}_{\text{byproducts}} - \text{GP}_{\text{direct}} - \text{GP}_{\text{banked}} - \text{GP}_{\text{cons}}) / T$
  - **Effective Target Skill XP/hr:** $\text{XP}_{\text{target\_skill}} / T$
  - **Total Combined XP/hr:** $(\sum_{s} \text{XP}_s) / T$, with per-skill breakdown table.
- **Secondary Diagnostic Metrics (Always Available):**
  - **Step-Only Target XP/hr & GP/hr:** Rate of just the final craft/kill step assuming all inputs are already on hand.
  - **Opportunity Cost / Crafting Margin (Profit vs. Selling Raw):** Final output GP minus the vendor sell value of every farmed sub-component (answers "am I better off selling the raw materials instead of crafting?").

### 8.4 Finite Consumable Depletion Modes
Every active consumable in any step shows **Burn Rate/hr**, **Total Needed**, and **Stock Runtime Countdown** (`qty / burn_rate`), plus a per-consumable mode switch:
1. **`Deplete` (default when finite qty entered):** Runs buffed until quantity reaches `0`, then transitions to unbuffed for optional buffs (potions) OR caps/terminates the run for required action inputs (ammo, runes, bait, food in lethal combat, traps) and reports exact achievable count & runtime.
2. **`Self-Sustain`:** Dynamically attaches the consumable as a child node in the supply-chain tree (with its own alternative-farming dropdown) so farming/crafting replenishment time is folded into true XP/hr and GP/hr.
3. **`Infinite (Preview)`:** Ignores entered stock cap to inspect pure steady-state buffed rates.

### 8.5 AFK Session & Check-In Schedule Engine
Players can configure either a single AFK window (e.g., `24h` = once per day) or a repeating multi-block check-in pattern (e.g., `[6h, 6h, 12h overnight]`):
- **Check-In-Only Activity Switching & Idle-Waste Detection:** In scheduled mode, active tasks only switch at check-in boundaries. If an artisan craft, combat run, or consumable stock runs out `4h` into a `12h` AFK block, the simulator explicitly quantifies the **`8h` wasted idle time**, applies any configured offline-time cap, and flags insufficient food/ammo/runes/inputs for that block length.
- **Schedule Auto-Balancer (Block Packing):** Given a supply chain (or a candidate set of activities) and the user's repeating block pattern (e.g., `[6h, 6h, 12h]`):
  - Automatically assigns **long/self-sufficient steps** (gathering, infinite-input farming, safe high-buffer combat, long crafts with full buffers) to long windows (`12h`/`24h`) and **input-bounded / shorter-buffer crafting or prep steps** to shorter windows (`6h`) so upstream materials are freshly stocked *before* a long block starts — minimizing wasted idle hours and maximizing true **XP/day & GP/day**.
  - Generates an actionable **Session Plan Timeline** (`Block 1 [6h]: Mine Iron → Block 2 [6h]: Mine Coal → Block 3 [12h]: Smelt & Smith Steel`) showing exact consumables/food/bank stock required to run each block cleanly at P90 luck.
- **Farming & Ranching Check-In Alignment:** Non-automated plots/enclosures (without Farmhands/Sprinklers) automatically align harvest/replant cycles to the player's actual check-in timestamps (e.g., a 2h crop checked once every 24h yields 1 harvest/day, not 12/day), updating $T_{\text{passive}}$ and alternative-farming dropdown comparisons accordingly.
- **Schedule-Aware Skill Ranking:** The Skill Ranking Browser supports a **"Best for my AFK Schedule"** sort/filter (e.g., best 1×/day `24h` AFK method vs. best `6h / 6h / 12h` balanced chain), penalizing or flagging activities that stall or die before the window ends.

---

## 9. Two-Stage Multi-Threaded Rust Monte Carlo Engine

### 9.1 Simulation Scope
Every trial in `mi2-sim` executes stochastic rolls using fast deterministic seeded PRNGs (`SmallRng` / `Xoshiro256PlusPlus`, reproducible per seed and parallelized across CPU cores via `rayon`):
- **Skilling & Gathering Trials:** Sample action success/fail (e.g., Thieving stuns/damage, Agility obstacle fails/traps/shortcuts, Cooking burn, Hunting tracking steps & trap success), resource preservation, item doubling, extra product procs, random quantity ranges, secondary drop tables, and openable containers. Any damage-dealing skilling activity (Thieving, Agility traps) runs through the same exact **Auto-Eat & food consumption** module as Combat.
- **Dynamic Mid-Run Progression (Live Leveling vs. Frozen Snapshot toggle):**
  - Default **ON** for Goal / Target-Level / Multi-Hour Duration runs (and toggleable for Steady-State): inside each Monte Carlo trial, actions accrue **Skill XP, Hunting Journal XP (per animal), Agility Technique XP (per technique), and Astrology Constellation Knowledge** in real time. Crossing level/proficiency thresholds mid-run dynamically recomputes continuous stat & proficiency modifiers (e.g., Hunting Journal interval/success bonuses, Agility `DifficultyMetBonuses`, Combat accuracy/max-hit/HP scaling, Thieving stealth scaling) and reports exact level-up/proficiency-up milestones achieved during the run.
  - **Progression Boundaries *(architect call)*:** Mid-run leveling **never silently swaps** your equipped gear, selected recipe/enemy, or manual Astrology/unlock selections mid-trial. **Mastery Guild Ranks & Bonuses** remain static profile inputs (to avoid simulating 3,405 cross-skill achievement trackers inside hot Monte Carlo loops), with informational hints whenever a run's projected outputs cross a relevant Mastery Guild task threshold.
  - Toggle **Frozen Snapshot** whenever you want pure stationary hourly rates locked strictly at your current entered levels & proficiencies.
- **Combat, Slayer Tasks & Dungeon Tick Trials:** Discrete tick loop simulating player & enemy attack timers, hit/miss, min/max damage, DR, crit, lifesteal, HP regen, **Auto-Eat threshold check after every damage instance (tracking exact Auto-Eat triggers, food consumed, food-depletion deaths, and lethal one-shots where enemy max hit ≥ Auto-Eat threshold)**, Stun/DoT/Bleed/TurnCounting/Charging/Stacking/Overgrowth/Passives, prayer point drain, spell rune & ammo consumption, respawn timers, dungeon wave progression, Slayer Master task rolls (weighted pools, kill counts, block/skip rules, per-monster loadouts), and boss/chest drop rolls.
- **Supply-Chain Execution:** Solves bottom-up / iteratively across trials (handling side-drop credits, shared finite stock in upstream-first order, and finite consumable phase transitions when stock runs out mid-goal).

### 9.2 Two-Stage Execution & Bracketed Micro-Sim Performance Architecture *(architect call)*
To deliver **100% literal tick accuracy** (zero analytical approximation error on stuns, Auto-Eat, DoTs, or stacking passives) *and* keep UI interactions snappy even on `Level 1 → 99` or rare `1/1,000` drop horizons:
- **Stationary-Bracket Micro-Sim Caching:** Within each stationary `(activity/enemy, loadout, level/proficiency-bracket)` segment, literal tick-by-tick combat encounters and literal action rolls are simulated in parallel across CPU cores via `rayon` to build exact empirical per-encounter / per-action outcome distributions (kill duration, Auto-Eat procs, food/prayer/rune/ammo consumed, death events, drop rolls), then bootstrapped/chained across long horizons while splitting cleanly at every level-up, proficiency threshold, and consumable depletion boundary.
- **Progressive Streaming + Atomic Cancellation:** Every UI edit increments an atomic job generation counter, immediately cancelling stale background runs and streaming Stage-1 → Stage-2 progress updates over Tauri events without ever blocking the WebView.
1. **Stage 1 — Fast Preview (`~150` parallel trials / cached micro-brackets, target `<20ms` for skilling and progressive streaming for heavy combat lists):**
   - Triggered automatically when opening an item's **Alternative-Farming Dropdown** to evaluate *every* eligible alternative source in parallel and render live inline delta pills (`-14m | +1.8k XP/hr | +4.2k GP/hr | 0% death`) right inside the dropdown menu.
   - Also powers the **Skill Ranking Browser** fast sort pass (with progressive refinement).
2. **Stage 2 — Full Monte Carlo Pass (default `2,000` trials; configurable + 1-click **"Deep Sim 10k+"** button):**
   - Triggered automatically whenever the selected chain, gear, unlock, or dropdown choice changes.
   - Outputs **Mean, P50 Median, P10 (lucky) / P90 (unlucky)**, histogram bins for Time / True GP/hr / True XP/hr / Food/hr, Auto-Eat triggers/hr, Death Risk %, and full `StatBreakdown`.

### 9.3 Calculation Modes
- **Steady-State Rate:** Per `1 hour` (or fixed `100` target crafts/kills), ignoring one-time bank stock unless explicitly enabled.
- **Target Quantity:** Craft/obtain exact `N` of the target item (consuming entered bank stock first by default).
- **Target Level / `+XP`:** Reach Level `L` (or gain `+X` XP) in the target skill (with Dynamic Mid-Run Leveling active by default).
- **Target Duration (`T` hours — Total Chain Time):** Caps **total combined time across the entire supply chain** at `T` hours (splitting `T` between upstream gathering/combat and downstream crafting to maximize final output; in `Wall-Clock` mode, caps $\max(T_{\text{active}}, T_{\text{passive}}) \le T$), reporting exact items produced, consumables burned, and phase transitions when stocks deplete.
- **AFK Schedule Mode (Per-Day / Multi-Block Cycle):** Evaluates and auto-balances the supply chain across the user's configured repeating AFK blocks (e.g., `24h` or `[6h, 6h, 12h]`), reporting true XP/day, net GP/day, idle waste %, and a step-by-step block schedule.
- **Max From Current Stock:** Compute maximum achievable output & runtime using only current entered bank/consumable stocks.

---

## 10. UI & User Experience Specification

- **Aesthetic:** Crisp dark Melvor-inspired dashboard with real decoded `.ctex` game icons, high-contrast metric typography, tabular numerals (`font-variant-numeric: tabular-nums`), and semantic delta colors (green improvement, red regression, amber warning for lethal Auto-Eat risk or stock shortage).
- **Global Header:**
  - Profile selector & quick save/clone
  - Steam Sync indicator (`Melvor Idle 2 vX.Y` synced badge + 1-click re-sync)
  - Environment pill (`Average Cycle` vs pinned Day/Weather)
  - AFK Schedule pill (`Continuous` vs `1×/day 24h` vs custom `[6h, 6h, 12h]` editor)
  - `Active Time` / `Wall-Clock` denominator switch
  - `Preview Locked (What-If)` toggle
  - Trial depth selector (`2k` default / `10k+` Deep Sim button + live progress indicator)
- **4 Primary Views:**
  1. **Calculator & Supply Tree (Home):**
     - Target picker (fuzzy search across all unlocked items, recipes, enemies, dungeons with icons) + Calculation Mode bar.
     - **Headline True-Rate KPI Strip:** True Net GP/hr, Effective Target XP/hr, Total Multi-Skill XP/hr, Active Time + Passive Wall-Clock Time, Combat Auto-Eat / Food/hr / Death Risk % (when combat is in chain), P10–P90 distribution strip, and **"Pin Baseline"** toggle (displays exact side-by-side diffs against pinned route).
     - **Collapsible Tree Table (Primary Tab):** Recursive expandable rows: `Item (Icon)` | `Qty Needed` | **Source Dropdown (showing inline `Δ Time`, `Δ XP/hr`, `Δ GP/hr` per option)** | `Skill Loadout / Consumables (inline quick edit & depletion switch)` | `Active / Passive Time` | `Skill XP` | `Net GP / Input Cost`.
     - **Visual Node Graph (Secondary Tab):** Interactive DAG flowchart of the active chain (pan/zoom, click any node to swap its source or inspect stats).
     - **AFK Schedule Timeline (Tertiary Tab):** Visual block-by-block schedule (`[6h] → [6h] → [12h]` or `[24h]`) showing auto-balanced step assignments, idle-waste warnings, and exact P90 stock/food buffers required per block.
     - **Expandable Bottom/Side Drawers:** Distribution Histograms (Time / GP/hr / XP/hr), Multi-Skill XP & Cost Ledger, and **Stat Breakdown Inspector**.
  2. **Skill Ranking Browser:** Pick any skill (or All Skills) → sortable table of every unlocked recipe/activity/enemy ranked by True Net GP/hr, Effective Target XP/hr, Total XP/hr, Step-Only XP/hr, Safe Combat KPH, or **Best for My AFK Schedule**; clicking any row opens it directly in the Supply-Chain Calculator.
  3. **Profile, Owned Gear & Loadouts:**
     - **Unlocks & Progression:** Skill levels, Shop Purchases, Mastery Guild Ranks/Bonuses, Quests, Pets, Astrology Constellations/Nodes, Agility Course, Farming Plots/Upgrades, Ranching Enclosures/Upgrades.
     - **Owned-Item Pool & Consumables:** Searchable/filterable by skill with checkboxes + quantity inputs for every potion & profession consumable.
     - **Per-Skill Loadout Builder:** Equipment slots, unlocked toolbelts, active consumables, and 1-click **"Auto-Equip Best Owned"** buttons.
     - **Local `.sav` Importer:** Auto-discovered Steam saves + file chooser.
  4. **Combat & Auto-Eat Lab:** Deep-dive combat panel (linked from any combat target or combat sub-component node) showing player vs. enemy stats, Combat Triangle & Elemental multipliers, **Auto-Eat Safety Gauge** (Enemy Max Hit vs. Auto-Eat Threshold), Auto-Eat triggers/hr, Food/hr & cost, Prayer/Rune/Ammo burn/hr, active passives/status uptime, empirical survival %, and Dungeon wave-by-wave breakdown.

---

## 11. What's Left to the Builder

- Exact Rust crate choices for graph layout (`reactflow` / `@xyflow/react` vs lightweight custom SVG DAG), charting (`recharts` / canvas histogram), and styling (`Tailwind CSS` v4).
- Exact internal caching structure for compiled modifier graphs and memoized per-node sim states across Rayon workers.
- Exact UI layout polish, keyboard shortcuts, and responsive split-pane resizing.
- Packaging scripts for Linux (`AppImage` / `.deb` / portable binary) and Windows (`.exe` / NSIS / portable zip).
