# Melvor Idle 2 Calculator & Supply-Chain Simulator Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use `superpowers:subagent-driven-development` (recommended) or `superpowers:executing-plans` to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a portable Linux + Windows single-launch Tauri v2 desktop calculator and full Monte Carlo supply-chain simulator for Melvor Idle 2 backed directly by the player's local Steam install (`MelvorBase.json`, `en_GB.po`, `.ctex` icons, and `GamesByMalcs.Melvor2.dll`-calibrated formulas).

**Architecture:** Four pure-Rust library crates (`mi2-pck`, `mi2-data`, `mi2-save`, `mi2-sim`) handle cross-platform Steam Godot PCK v4 extraction, two-tier content availability filtering, optional `.sav` import, and multi-threaded `rayon` two-stage Monte Carlo + tick-by-tick simulation across all skills, Slayer tasks, recursive supply chains, and AFK check-in schedules. A thin `src-tauri` shell exposes streaming cancelable IPC and icon asset serving to a React 19 + TypeScript + Vite frontend with four focused workspaces (Supply-Chain Calculator, Skill Ranking Browser, Profile & Loadouts, Combat & Auto-Eat Lab).

**Tech Stack:** Rust (Edition 2024, `rayon`, `rand`/`rand_xoshiro`, `serde`/`serde_json`, `dirs`, `thiserror`), Tauri v2 (`tauri`, `@tauri-apps/api`, `@tauri-apps/cli`), React 19, TypeScript, Vite, Tailwind CSS v4, `@xyflow/react`, Vitest.

**Spec:** [design-spec.md](file:///home/aaron/.gemini/antigravity/brain/912bd76d-f705-4e07-8ed0-5f9365f33636/design-spec.md) (copied into `~/Projects/melvor-idle-2-calc/docs/superpowers/specs/2026-12-17-melvor-idle-2-calc-design.md` in Task 1).

## Global Constraints

- Repository lives at `~/Projects/melvor-idle-2-calc` and is registered in `~/Projects/README.md`.
- Strictly read-only access to Steam install files (`MelvorIdle2.x86_64` / `MelvorIdle2.exe`, `GamesByMalcs.Melvor2.dll`) and local `.sav` files — never write to or mutate game directories.
- Cross-platform Linux + Windows portability required across all path discovery, cache/profile storage, and Tauri bundling.
- Zero unreleased/disabled content (e.g., `FiremakingBonfire`, `missing_artwork.png` stubs, zero-source unobtainable items) may ever appear in selectors — even with `Preview Locked (What-If)` enabled.
- All simulation formulas must be calibrated against `GamesByMalcs.Melvor2.dll` (dev-time inspection recorded in `docs/formula-spec.md`), never guessed from Melvor Idle 1.
- React `<StrictMode>`, `<dialog>`, and `requestAnimationFrame` lifecycle hygiene: reset `isMountedRef.current = true` at effect setup, clear `rafIdRef.current = null` on cancel, and bump request-sequence refs / clear busy states on `<dialog>` close.
- No unwired/stub UI controls; every button, dropdown, toggle, and filter must execute live backend/state logic.

## Review Focus

1. **Cyclic & self-sustaining DAG loops** (e.g., Herblore potion set to `Self-Sustain` while active in Herblore, or mutual recipe cycles): solver must break cycles via ancestor stack, attach a `CycleDetected` badge, and fall back to a non-cyclic source or `Use Bank Stock` without recursing infinitely — pinned in Task 8 (`test_cycle_detection_and_self_sustain_breaker`).
2. **Unreleased/stubbed content leaking past `Preview Locked`:** `FiremakingBonfire`, `missing_artwork.png` objects, and unreachable items must be stripped in Tier-1 and remain invisible even when `preview_locked = true` — pinned in Task 2 (`test_tier1_strips_bonfires_and_unreachable_items_even_when_preview_locked`).
3. **Lethal Auto-Eat boundary & mid-AFK food exhaustion across Combat, Thieving, and Agility traps:** enemy/trap max hit ≥ Auto-Eat threshold OR food depleting 5h into a 12h AFK block must report non-zero empirical death risk and exact idle waste rather than assuming infinite healing — pinned in Task 4 (`test_autoeat_lethal_oneshot_and_depletion`), Task 5 (`test_thieving_and_agility_trap_damage_uses_autoeat`), Task 7 (`test_combat_tick_autoeat_and_death_risk`), and Task 8 (`test_afk_schedule_mid_block_food_exhaustion_and_waste`).
4. **Shared finite stock double-counting & `Steady-State` bank leakage:** two branches consuming the same Food/Ore must draw from one shared ledger in upstream-first order; `Steady-State` must ignore one-time bank stock by default; `Self-Sustain` consumables must NOT also deduct GP opportunity cost — pinned in Task 8 (`test_shared_stock_upstream_order_and_no_double_counting`).
5. **Stale Monte Carlo race conditions & unknown Early-Access patch fields:** rapid sequential UI edits must cancel/discard older job results via atomic generation tokens; unknown JSON fields/modifiers added in future Steam patches must deserialize cleanly and surface warnings in `StatBreakdown` — pinned in Task 2 (`test_unknown_patch_modifier_retained_as_warning`), Task 9 (`test_atomic_sim_cancellation_drops_stale_job`), and Task 11 (`test_ui_ignores_out_of_order_sim_events`).

---

## File Structure Overview

```text
~/Projects/melvor-idle-2-calc/
├── Cargo.toml                           # Workspace root (mi2-pck, mi2-data, mi2-save, mi2-sim, src-tauri)
├── package.json                         # Vite + React 19 + TS + Tailwind v4 + @tauri-apps/cli + Vitest
├── tools/inspect-dll/                   # Dev-time .NET 8 read-only metadata/IL inspector for GamesByMalcs.Melvor2.dll
├── docs/
│   ├── formula-spec.md                  # Calibrated Melvor Idle 2 formulas & Tier-1 exclusions from DLL
│   └── superpowers/{specs,plans}/       # Checked-in spec & implementation plan
├── crates/
│   ├── mi2-pck/src/
│   │   ├── lib.rs                       # Public extract_game_bundle API & GameFingerprint
│   │   ├── steam.rs                     # Cross-platform Steam libraryfolders.vdf + Windows registry locator
│   │   ├── pck.rs                       # Godot PCK v4 (GDPC fmt 4, PACK_REL_FILEBASE) reader
│   │   ├── ctex.rs                      # GST2 v1 .ctex -> raw WebP/PNG extractor
│   │   └── po.rs                        # GNU gettext en_GB.po parser
│   ├── mi2-data/src/
│   │   ├── lib.rs                       # GameCatalog + normalize_melvor_base()
│   │   ├── raw.rs                       # Serde raw MelvorBase.json types with unknown-field capture
│   │   ├── availability.rs              # Tier-1 hard strip (missing_artwork, DLL disabled list, reachability)
│   │   ├── requirements.rs              # Tier-2 PlayerProfile prerequisite evaluator & UnmetRequirement
│   │   ├── acquisition.rs               # AcquisitionIndex (all sources per item/currency)
│   │   └── profile.rs                   # PlayerProfile, OwnedPool, SkillLoadout, AfkSchedule, JSON persistence
│   ├── mi2-save/src/
│   │   ├── lib.rs                       # discover_local_saves(), import_save_file() -> SaveImportResult
│   │   └── decoder.rs                   # Read-only Melvor Idle 2 binary .sav reader
│   └── mi2-sim/src/
│       ├── lib.rs                       # Top-level simulation facades, SimJobToken, SimStatsSummary
│       ├── stats.rs                     # Modifier aggregator (Global + 318 Component + provenance) & AutoEatEngine
│       ├── skills/                      # mod.rs, gathering.rs, artisan.rs, hunting.rs, agility.rs, thieving.rs, astrology.rs
│       ├── passive.rs                   # Farming, Grain Mill, Ranching, slot partitioning, check-in alignment
│       ├── combat/                      # mod.rs, tick.rs, effects.rs, dungeon.rs, slayer.rs, cache.rs
│       ├── chain.rs                     # Recursive DAG builder, cycle breaker, bank-first & shared ledger, true-rate valuation
│       ├── schedule.rs                  # AFK check-in schedule evaluator & block-packing auto-balancer
│       ├── optimizer.rs                 # Target-contextual Auto-Equip Best Owned (Equipment + Toolbelt + Set Bonuses)
│       └── runner.rs                    # Two-stage Rayon Monte Carlo runner + Skill Ranking batch evaluator
├── src-tauri/src/
│   ├── main.rs / lib.rs                 # Tauri v2 builder, custom icon protocol, AppState
│   ├── commands.rs                      # IPC command handlers + streaming event emitter
│   └── jobs.rs                          # Cancelable AtomicU64 simulation job coordinator
└── src/
    ├── main.tsx / App.tsx               # App shell, Global Header, workspace router
    ├── lib/ipc.ts                       # Typed Tauri invoke/listen wrappers & sequence guards
    ├── features/profile/                # ProfileView, OwnedItemsPanel, LoadoutBuilder, UnlocksPanel, AfkScheduleModal, SaveImportModal
    ├── features/calculator/             # CalculatorView, KpiStrip, PinBaselineBar, SupplyTreeTable, SourceDropdown, DagGraphTab, AfkTimelineTab, StatInspectorDrawer, HistogramDrawer
    ├── features/rankings/               # RankingsView (sortable table + AFK schedule ranking)
    └── features/combat/                 # CombatLabView (Auto-Eat gauge, tick stats, Dungeon waves, Slayer Master breakdown)
```

---

### Task 1: Workspace Bootstrap, DLL Formula Calibration & Steam PCK Extractor (`mi2-pck`)

**Files:**
- Create: `~/Projects/melvor-idle-2-calc/Cargo.toml`, `~/Projects/melvor-idle-2-calc/docs/superpowers/specs/2026-12-17-melvor-idle-2-calc-design.md`, `~/Projects/melvor-idle-2-calc/docs/superpowers/plans/2026-12-17-melvor-idle-2-calc.md`
- Modify: `~/Projects/README.md` (add `melvor-idle-2-calc` entry)
- Create: `tools/inspect-dll/InspectDll.csproj`, `tools/inspect-dll/Program.cs`, `docs/formula-spec.md`
- Create: `crates/mi2-pck/Cargo.toml`, `crates/mi2-pck/src/{lib.rs,steam.rs,pck.rs,ctex.rs,po.rs}`
- Test: `crates/mi2-pck/tests/pck_integration.rs`

**Interfaces:**
- Consumes: Local Steam install binary (`MelvorIdle2.x86_64` / `MelvorIdle2.exe`) and `GamesByMalcs.Melvor2.dll` (dev-time only).
- Produces:
  - `mi2_pck::steam::detect_melvor_install(custom_dir: Option<&Path>) -> Result<MelvorInstall, PckError>` (`MelvorInstall { root_dir, binary_path, platform }`)
  - `mi2_pck::pck::PckArchive::open(binary_path: &Path) -> Result<PckArchive, PckError>` with `list_entries()`, `read_entry(path: &str) -> Result<Vec<u8>, PckError>`, `fingerprint() -> Result<GameFingerprint, PckError>`
  - `mi2_pck::ctex::decode_ctex_payload(bytes: &[u8]) -> Result<DecodedIcon, PckError>` (`DecodedIcon { ext: "webp" | "png", bytes: Vec<u8>, width: u32, height: u32 }`)
  - `mi2_pck::po::parse_po(input: &str) -> HashMap<String, String>`
  - `mi2_pck::extract_game_bundle(install: &MelvorInstall, cache_dir: &Path) -> Result<ExtractedBundle, PckError>` (`ExtractedBundle { fingerprint, melvor_base_json: PathBuf, en_gb_po: PathBuf, icon_manifest: HashMap<String, PathBuf> }`)

- [ ] **Step 1: Initialize repository, copy spec/plan, and index in `~/Projects/README.md`**

Create `~/Projects/melvor-idle-2-calc`, initialize git, add workspace `Cargo.toml` (edition 2024, `crates/mi2-pck` member first), copy `design-spec.md` and `implementation-plan.md` into `docs/superpowers/`, and add a row to `~/Projects/README.md`.

- [ ] **Step 2: Build dev-time DLL inspector (`tools/inspect-dll`) and generate `docs/formula-spec.md`**

Write a minimal read-only `.NET 8` console tool using `System.Reflection.Metadata` / `MetadataLoadContext` + IL disassembly helper (or `ICSharpCode.Decompiler` NuGet package in `tools/inspect-dll/InspectDll.csproj`) to inspect `GamesByMalcs.Melvor2.dll` read-only and document exact Melvor Idle 2 formulas in `docs/formula-spec.md`:
- Global & Component modifier stacking order, clamps, and interval floors
- Experience curve (`level <-> xp` table up to 120)
- Auto-Eat (`GlobalFlatAutoEatThreshold`, `GlobalFlatAutoEatLimit`, `GlobalFlatAutoEatEfficiency`, trigger timing, food heal)
- Gathering/Artisan/Cooking/Herblore/Firemaking/Woodcutting/Mining/Fishing action & multi-step formulas
- Hunting Journal XP curve & `HuntingJournalBonus`, Agility Technique XP curve & `DifficultyMetBonuses`, Thieving stages/stealth/perception/damage, Astrology Knowledge, Farming & Ranching timers
- Combat accuracy/evasion (Stab/Slash/Crush/Ranged/Magic), Combat Triangle, Elemental bonuses, DR, min/max hit, crit, lifesteal, HP regen, prayer drain, status/passive tick ordering, Slayer Master task weighting & lengths
- Exact Tier-1 disabled feature list (confirming `FiremakingBonfire` and any other disabled/unreleased Early Access features)
- Binary `.sav` serializer class & field layout (for Task 3).

Run: `dotnet run --project tools/inspect-dll -- "/home/aaron/.local/share/Steam/steamapps/common/Melvor Idle 2/data_GamesByMalcs.Melvor2_linuxbsd_x86_64/GamesByMalcs.Melvor2.dll"`
Expected: Produces complete `docs/formula-spec.md` with zero `TBD` formula entries.

- [ ] **Step 3: Write failing tests for `mi2-pck`**

In `crates/mi2-pck/tests/pck_integration.rs`:
- `test_vdf_parser_extracts_linux_and_windows_library_paths`: parses synthetic Steam `libraryfolders.vdf` with escaped Windows paths (`C:\\Program Files (x86)\\Steam`, `D:\\SteamLibrary`) and Linux paths (`/mnt/NVME`).
- `test_ctex_gst2_webp_and_png_decoding`: validates stripping the 56-byte `GST2` v1 header (`data_fmt == 2` WebP, `data_fmt == 1` PNG) and rejects truncated/invalid magic.
- `test_po_parser_handles_multiline_and_escapes`: asserts `msgid`/`msgstr` parsing including `\n` and escaped quotes.
- `test_extract_from_local_steam_install` (auto-skips if local Steam install missing on CI, runs on this machine): opens `/home/aaron/.local/share/Steam/steamapps/common/Melvor Idle 2`, extracts `MelvorBase.json` (>10 MB valid JSON), `Locale/en_GB.po` (>1,000 entries), and decodes `>= 100` valid `.webp`/`.png` icons (checking `RIFF....WEBP` or `\x89PNG` magic) into a `tempfile::TempDir`, plus verifies `fingerprint()` determinism.

- [ ] **Step 4: Run tests to verify failure**

Run: `cargo test -p mi2-pck`
Expected: FAIL (module/functions not yet implemented).

- [ ] **Step 5: Implement `steam.rs`, `pck.rs`, `ctex.rs`, `po.rs`, and `lib.rs` in `crates/mi2-pck`**

Implement exact interfaces above. `pck.rs` must handle Godot PCK v4 (`flags & 2` `PACK_REL_FILEBASE`, `dir_base` relative to `pck_start`) and return typed `PckError` variants on encrypted or invalid binaries. `ctex.rs` extracts raw WebP (`RIFF`) / PNG (`\x89PNG`) payloads from `GST2` v1 without lossy re-encoding and skips non-image/unreferenced entries cleanly. `extract_game_bundle` caches by `GameFingerprint` so unchanged binaries skip redundant extraction.

- [ ] **Step 6: Run tests and verify pass**

Run: `cargo test -p mi2-pck -- --nocapture`
Expected: PASS (all 4+ tests passing, real local Steam extraction verified).

- [ ] **Step 7: Commit**

```bash
git add Cargo.toml docs/ tools/inspect-dll/ crates/mi2-pck/
git commit -m "feat(pck): add workspace, DLL formula spec, and cross-platform Godot PCK v4 extractor"
```

---

### Task 2: Patch-Resilient Game Catalog, Two-Tier Availability Gate & Acquisition Index (`mi2-data`)

**Files:**
- Modify: `Cargo.toml` (add `crates/mi2-data`)
- Create: `crates/mi2-data/Cargo.toml`, `crates/mi2-data/src/{lib.rs,raw.rs,availability.rs,requirements.rs,acquisition.rs}`
- Test: `crates/mi2-data/tests/catalog_tests.rs`

**Interfaces:**
- Consumes: `mi2_pck::ExtractedBundle`, `docs/formula-spec.md` (Tier-1 disabled feature list).
- Produces:
  - `mi2_data::GameCatalog` (strongly typed normalized registries for all live items, capabilities, skills, recipes, toolbelt slots, equipment set bonuses, shop purchases, quests, pets, mastery guild ranks/bonuses/tasks, hunting animals/journal bonuses, agility courses/obstacles/paths/techniques, thieving targets/distractions/heists, astrology constellations/nodes/events, farming plots/crops/grain mill, ranching lands/enclosures/animals/variants, enemies, combat areas, dungeons, slayer masters, prayers, spells, imbuements, time/weather, plus `unmodeled_schema_warnings: Vec<SchemaWarning>`)
  - `mi2_data::load_catalog(bundle: &ExtractedBundle) -> Result<GameCatalog, DataError>`
  - `mi2_data::requirements::evaluate_requirements(reqs: &[Requirement], profile: &PlayerProfile, catalog: &GameCatalog) -> RequirementStatus` (`Unlocked` | `Locked(Vec<UnmetRequirement>)`)
  - `mi2_data::acquisition::AcquisitionIndex` with `sources_for_item(&self, item_id: &str, profile: &PlayerProfile, preview_locked: bool) -> Vec<CandidateSource>` and `sources_for_currency(&self, currency_id: &str, ...) -> Vec<CandidateSource>`

- [ ] **Step 1: Write failing tests in `crates/mi2-data/tests/catalog_tests.rs`**

Include:
- `test_load_real_melvor_base_catalog`: loads real extracted `MelvorBase.json` + `en_GB.po`, verifies all 9 `Item.Capabilities` parse (`Equipment`, `Toolbelt`, `Weapon`, `Food`, `Openable`, `HuntingTrap`, `Bury`, `Compost`, `FishingBait`), verifies localized display names resolve from `.po`, and verifies all 5 `GlobalModifierDescriptions` + 318 `ComponentModifierDescriptions` load.
- `test_tier1_strips_bonfires_and_unreachable_items_even_when_preview_locked` *(Review Focus #2)*: asserts `catalog.firemaking_bonfires` is excluded/empty, zero items or features referencing `missing_artwork.png` exist in live selectable registries, zero unreachable/zero-source items exist, and querying `sources_for_item` or selectable lists with `preview_locked = true` STILL never returns Tier-1 stripped content.
- `test_tier2_requirement_gating_level_shop_quest_mastery`: verifies locked recipes/toolbelt slots/combat areas return `Locked(unmet)` by default, become `Unlocked` once profile satisfies level/shop/quest/mastery prerequisites, and appear badged when `preview_locked = true`.
- `test_unknown_patch_modifier_retained_as_warning` *(Review Focus #5)*: mutates a test JSON fixture by injecting an unknown field and unknown modifier key `MelvorBase:FuturePatchStat`, asserts `load_catalog` succeeds without error and records the unknown modifier in `catalog.unmodeled_schema_warnings`.
- `test_acquisition_index_covers_multi_source_items_and_slayer_coins`: verifies an item obtainable via multiple paths (e.g., Gathering + Combat Drop + Shop) returns all valid `CandidateSource`s plus `UseBankStock`, and `MelvorBase:SlayerCoins` indexes eligible `SlayerMaster`s.

- [ ] **Step 2: Run test to verify failure**

Run: `cargo test -p mi2-data`
Expected: FAIL (crate/types not yet defined).

- [ ] **Step 3: Implement `raw.rs`, `availability.rs`, `requirements.rs`, `acquisition.rs`, and `lib.rs` in `crates/mi2-data`**

Use `#[serde(flatten)] pub extra: HashMap<String, serde_json::Value>` on raw structs and `#[serde(untagged)]` / `Unknown(String)` fallbacks on modifier/requirement enums so future Early Access patch fields never fail deserialization. Implement fixed-point reachability in `availability.rs` starting from live gathering, crafting, shop, enemy/dungeon drop, thieving, hunting, farming, ranching, astrology, agility, quest, pet, and item-upgrade roots, stripping `missing_artwork.png` and DLL-confirmed disabled features.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p mi2-data`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml crates/mi2-data/
git commit -m "feat(data): add patch-resilient catalog, Tier-1/Tier-2 availability gate, and acquisition index"
```

---

### Task 3: Player Profile Schema, Persistence & Local `.sav` Importer (`mi2-data::profile`, `mi2-save`)

**Files:**
- Modify: `Cargo.toml` (add `crates/mi2-save`)
- Create: `crates/mi2-data/src/profile.rs`
- Create: `crates/mi2-save/Cargo.toml`, `crates/mi2-save/src/{lib.rs,decoder.rs}`
- Test: `crates/mi2-data/tests/profile_tests.rs`, `crates/mi2-save/tests/save_import_tests.rs`

**Interfaces:**
- Consumes: `mi2_data::GameCatalog`, `docs/formula-spec.md` (binary `.sav` schema).
- Produces:
  - `mi2_data::profile::{PlayerProfile, SkillProgress, OwnedPool, SkillLoadout, ConsumableSlotConfig, DepletionMode, SlayerPreferences, FarmingProfileState, RanchingProfileState, AfkSchedule, TimeWeatherConfig}`
  - `mi2_data::profile::{list_profiles, load_profile, save_profile_atomic, clone_profile, delete_profile}`
  - `mi2_save::{discover_local_saves, import_save_file}` (`SaveImportResult { profile: PlayerProfile, warnings: Vec<String> }`)

- [ ] **Step 1: Write failing tests for profile persistence & `.sav` discovery/decoding**

- `crates/mi2-data/tests/profile_tests.rs`: round-trips a full `PlayerProfile` (including Hunting Journal XP/levels, Agility Technique XP/levels, Astrology constellation knowledge & unlocked nodes, owned pool with exact potion/consumable/bank quantities, per-skill loadouts, per-item `preferred_sources`, Slayer block/skip rules, and `AfkSchedule::Repeating(vec![6.0, 6.0, 12.0])`) via atomic write + reload in a temp dir.
- `crates/mi2-save/tests/save_import_tests.rs`:
  - `test_discover_local_saves_paths`: tests path discovery on synthetic Linux and Windows directory layouts.
  - `test_import_corrupted_or_unknown_version_save_returns_graceful_error`: verifies corrupted/future-version binary returns typed `SaveError::UnsupportedVersion` without panicking.
  - `test_import_real_local_save` (runs if local `.sav` exists): reads `/home/aaron/.local/share/Games By Malcs/Melvor Idle 2/steam/*/saves/*.sav` strictly read-only, asserts non-empty skill levels, bank quantities, and unlocks match valid catalog IDs.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p mi2-data --test profile_tests && cargo test -p mi2-save`
Expected: FAIL.

- [ ] **Step 3: Implement `crates/mi2-data/src/profile.rs` and `crates/mi2-save/src/{decoder.rs,lib.rs}`**

Implement atomic temp-file + rename persistence in `profile.rs`. Implement read-only `.sav` binary decoder in `decoder.rs` matching the exact serializer documented in `docs/formula-spec.md` (with strict bounds checking and graceful error reporting if a game patch alters the header/version).

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p mi2-data && cargo test -p mi2-save`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml crates/mi2-data/ crates/mi2-save/
git commit -m "feat(profile,save): add PlayerProfile persistence and read-only local .sav importer"
```

---

### Task 4: Full Stat & Modifier Aggregator (with Provenance) & Shared Auto-Eat Engine (`mi2-sim::stats`)

**Files:**
- Modify: `Cargo.toml` (add `crates/mi2-sim`)
- Create: `crates/mi2-sim/Cargo.toml`, `crates/mi2-sim/src/{lib.rs,stats.rs}`
- Test: `crates/mi2-sim/tests/stats_and_autoeat_tests.rs`

**Interfaces:**
- Consumes: `mi2_data::{GameCatalog, PlayerProfile, SkillLoadout}`, `docs/formula-spec.md`.
- Produces:
  - `mi2_sim::stats::{ModifierContext, AggregatedStats, StatBreakdown, ModifierContribution, AutoEatConfig, AutoEatState, AutoEatOutcome}`
  - `mi2_sim::stats::aggregate_stats(catalog: &GameCatalog, profile: &PlayerProfile, loadout: &SkillLoadout, ctx: &ModifierContext) -> AggregatedStats`
  - `mi2_sim::stats::AutoEatState::apply_damage(&mut self, raw_damage: f64, cfg: &AutoEatConfig) -> AutoEatOutcome` (`{ survived: bool, triggers: u32, food_eaten: u32, hp_after: f64, lethal_oneshot: bool, food_exhausted: bool }`)

- [ ] **Step 1: Write failing tests in `crates/mi2-sim/tests/stats_and_autoeat_tests.rs`**

- `test_equipment_set_bonus_and_toolbelt_provenance`: equips matching set pieces + unlocked toolbelt items + shop upgrade + potion, asserts `StatBreakdown.final_value` equals exact sum/product per `docs/formula-spec.md` and provenance entries list every active source (`Equipment`, `SetBonus`, `Toolbelt`, `Shop`, `Potion`).
- `test_conditional_day_weather_and_context_scoping`: verifies a modifier scoped to `DaySegment` or `WeatherType` or specific `Recipe`/`Item` activates only when `ModifierContext` matches (and scales by cycle weight under `AverageFullCycle`).
- `test_autoeat_lethal_oneshot_and_depletion` *(Review Focus #3)*:
  1. Verifies hit dropping HP below `threshold_hp` triggers exact number of food heals (`heal * efficiency`) to reach `limit_hp`.
  2. Verifies enemy/trap damage `>= current_hp` (or `>= threshold_hp` when below safe margin per `docs/formula-spec.md`) returns `survived = false, lethal_oneshot = true`.
  3. Verifies depleting remaining food count mid-hit returns `food_exhausted = true` and subsequent lethal damage kills the player.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p mi2-sim --test stats_and_autoeat_tests`
Expected: FAIL.

- [ ] **Step 3: Implement `crates/mi2-sim/src/stats.rs` and `lib.rs`**

Aggregate all 5 global modifiers + 318 component modifiers across equipment, 42 set bonuses, toolbelt slots, potions, prayers, shop purchases, mastery guild bonuses, quests, pets, astrology nodes, agility passives, farming `BonusesWhenGrown`, ranching `GlobalBonuses`/`PackSatisfactionBonuses`, hunting `HuntingJournalBonus`/`TraplessBonuses`, and agility `DifficultyMetBonuses`, recording full provenance and clamping according to `docs/formula-spec.md`. Flag any unknown modifiers from `catalog.unmodeled_schema_warnings`.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p mi2-sim --test stats_and_autoeat_tests`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml crates/mi2-sim/
git commit -m "feat(sim): add modifier aggregator with provenance and shared Auto-Eat engine"
```

---

### Task 5: All 15 Active Non-Combat Skill Simulators & Dynamic Mid-Run Proficiency Leveling (`mi2-sim::skills`)

**Files:**
- Create: `crates/mi2-sim/src/skills/{mod.rs,gathering.rs,artisan.rs,hunting.rs,agility.rs,thieving.rs,astrology.rs}`
- Test: `crates/mi2-sim/tests/skills_sim_tests.rs`

**Interfaces:**
- Consumes: `mi2_sim::stats::{aggregate_stats, AutoEatState}`, `mi2_data::{GameCatalog, PlayerProfile, SkillLoadout}`.
- Produces:
  - `mi2_sim::skills::{SkillActionTarget, SkillSimConfig, SkillTrialOutcome, LevelMilestone, ProgressionMode}` (`ProgressionMode::Dynamic | ProgressionMode::FrozenSnapshot`)
  - `mi2_sim::skills::simulate_skill_trial(catalog: &GameCatalog, profile: &PlayerProfile, loadout: &SkillLoadout, target: &SkillActionTarget, cfg: &SkillSimConfig, rng: &mut Xoshiro256PlusPlus) -> SkillTrialOutcome`

- [ ] **Step 1: Write failing tests in `crates/mi2-sim/tests/skills_sim_tests.rs`**

- `test_gathering_woodcutting_mining_fishing_mechanics`: verifies Woodcutting tree HP + per-hit/per-cut drops, Mining `BaseProductChance` + stone/essence extras, and Fishing min/max interval + `FishingBait` burn + junk/special tables.
- `test_artisan_cooking_herblore_firemaking_steps_and_preservation`: verifies multi-step `Steps` intervals (including Herblore 4-phase Preparing/Heating/Stirring/Bottling), preservation reducing ingredient consumption, doubling/extra-product procs, Cooking burn scaling with `Difficulty`, and Firemaking Ash/Charcoal byproducts with zero Bonfire bonuses.
- `test_hunting_journal_dynamic_leveling_speeds_up_run`: compares `ProgressionMode::Dynamic` vs `FrozenSnapshot` on a 10h Hunting run starting at Journal Level 1 — asserts Journal XP crosses `HuntingJournalBonus` thresholds (`Level2`, etc.), emits `LevelMilestone`s, and achieves strictly higher catches/hr than `FrozenSnapshot`.
- `test_agility_technique_dynamic_leveling_activates_difficulty_met_bonuses`: runs an Agility course starting below obstacle `Difficulty`, asserts `BaseTechniqueExperience` levels the `AgilityTechnique` mid-run, activates `DifficultyMetBonuses`, and reduces fail/trap damage.
- `test_thieving_and_agility_trap_damage_uses_autoeat` *(Review Focus #3)*: runs high-damage Thieving target and Agility trap course with limited food, asserts Auto-Eat triggers & food consumption are recorded, and zero-food lethal damage records deaths.
- `test_astrology_knowledge_and_events`: verifies `BaseKnowledge` accrual, dynamic `MinorNodeUnlockKnowledge` milestone crossing, and observation/table/item event rolls.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p mi2-sim --test skills_sim_tests`
Expected: FAIL.

- [ ] **Step 3: Implement all 6 modules under `crates/mi2-sim/src/skills/`**

Implement exact per-skill formulas from `docs/formula-spec.md`. In `ProgressionMode::Dynamic`, update Skill XP, per-animal Hunting Journal XP, per-technique Agility Technique XP, and Astrology Constellation Knowledge inline and recompute modifiers strictly at threshold crossings (never swapping equipped gear, recipe, or manual unlocks; also emit informational Mastery Guild task hints when output counts cross a task target).

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p mi2-sim --test skills_sim_tests`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/mi2-sim/src/skills/ crates/mi2-sim/tests/skills_sim_tests.rs
git commit -m "feat(sim): add all 15 active non-combat skill simulators with dynamic proficiency leveling"
```

---

### Task 6: Real-Time Passive Skills — Farming, Grain Mill & Ranching (`mi2-sim::passive`)

**Files:**
- Create: `crates/mi2-sim/src/passive.rs`
- Test: `crates/mi2-sim/tests/passive_sim_tests.rs`

**Interfaces:**
- Consumes: `mi2_sim::stats::aggregate_stats`, `mi2_data::{GameCatalog, PlayerProfile, AfkSchedule}`.
- Produces:
  - `mi2_sim::passive::{PassiveDemand, PassiveAllocation, PassiveTrialOutcome, SlotPartitionPlan}`
  - `mi2_sim::passive::partition_passive_slots(catalog: &GameCatalog, profile: &PlayerProfile, demands: &[PassiveDemand], schedule: &AfkSchedule, displace_global_buffs: bool) -> SlotPartitionPlan`
  - `mi2_sim::passive::simulate_passive_trial(catalog: &GameCatalog, profile: &PlayerProfile, plan: &SlotPartitionPlan, rng: &mut Xoshiro256PlusPlus) -> PassiveTrialOutcome` (`{ passive_wall_hours, active_overhead_hours, products, byproducts, direct_gp_cost, xp_by_skill, displaced_global_bonuses }`)

- [ ] **Step 1: Write failing tests in `crates/mi2-sim/tests/passive_sim_tests.rs`**

- `test_farming_growth_regrow_compost_and_grain_mill`: verifies growth/regrow timers, disease/pest failure vs compost protection, seed/automation costs, and Grain Mill conversion.
- `test_ranching_enclosures_variants_feed_and_pack_satisfaction`: verifies `ProductInterval`, `LifespanInterval`, `Eats`/`Treats` feed cost, `PackSatisfactionBonuses`, and variant rolls.
- `test_multi_crop_slot_partitioning_minimizes_max_passive_time`: given 2 crops competing for 6 unlocked plots, asserts `partition_passive_slots` splits plots to minimize `max(T_passive_A, T_passive_B)` and respects manual per-node slot overrides.
- `test_non_automated_checkin_harvest_alignment`: for a 2h crop without Farmhand automation under a `24h` AFK schedule, asserts 1 harvest per 24h cycle (NOT 12/day), whereas an automated plot achieves full continuous harvests.
- `test_global_buff_displacement_flag`: verifies `displace_global_buffs = true` reports displaced `BonusesWhenGrown` / `GlobalBonuses` so the chain solver removes them from active skill stats.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p mi2-sim --test passive_sim_tests`
Expected: FAIL.

- [ ] **Step 3: Implement `crates/mi2-sim/src/passive.rs`**

Implement Farming, Grain Mill, Ranching, optimal integer plot/enclosure partitioning (greedy bottleneck minimization over eligible unlocked slots), check-in timestamp alignment for non-automated slots, and displacement tracking.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p mi2-sim --test passive_sim_tests`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/mi2-sim/src/passive.rs crates/mi2-sim/tests/passive_sim_tests.rs
git commit -m "feat(sim): add Farming, Grain Mill, and Ranching passive engine with check-in alignment"
```

---

### Task 7: Full Tick-by-Tick Combat, Dungeon & Slayer Master Meta-Simulator (`mi2-sim::combat`)

**Files:**
- Create: `crates/mi2-sim/src/combat/{mod.rs,tick.rs,effects.rs,dungeon.rs,slayer.rs,cache.rs}`
- Test: `crates/mi2-sim/tests/combat_and_slayer_tests.rs`

**Interfaces:**
- Consumes: `mi2_sim::stats::{aggregate_stats, AutoEatState}`, `mi2_data::{GameCatalog, PlayerProfile, SkillLoadout, SlayerPreferences}`.
- Produces:
  - `mi2_sim::combat::{CombatTarget, CombatEncounterSummary, CombatTrialOutcome, SlayerTaskOutcome, MicroBracketCache}` (`CombatTarget::Enemy(Id) | Dungeon(Id) | SlayerMaster(Id)`)
  - `mi2_sim::combat::simulate_combat_trial(catalog: &GameCatalog, profile: &PlayerProfile, loadout: &SkillLoadout, target: &CombatTarget, duration_or_kills: CombatStopCondition, cache: Option<&MicroBracketCache>, rng: &mut Xoshiro256PlusPlus) -> CombatTrialOutcome`
  - `mi2_sim::combat::simulate_slayer_master_trial(catalog: &GameCatalog, profile: &PlayerProfile, master_id: &str, duration_or_coins: SlayerStopCondition, cache: Option<&MicroBracketCache>, rng: &mut Xoshiro256PlusPlus) -> SlayerTaskOutcome`

- [ ] **Step 1: Write failing tests in `crates/mi2-sim/tests/combat_and_slayer_tests.rs`**

- `test_combat_accuracy_triangle_elemental_dr_and_attack_speed`: verifies Stab/Slash/Crush/Ranged/Magic hit chance, Combat Triangle, Elemental bonus, DR, min/max hit, crit, lifesteal, and attack interval against calibrated `docs/formula-spec.md` reference vectors.
- `test_combat_status_effects_and_passives`: verifies Stun skipping attack ticks, DoT/Bleed/EndOfTurnDamage & Healing ticks, `TurnCountingEffect`, `AttackChargingEffect`, `AttackCountingEffect`, `StackingEffect`, `OvergrowthEffect`, and `CombatPassive` triggers.
- `test_combat_tick_autoeat_and_death_risk` *(Review Focus #3)*: verifies (a) safe monster yields `death_probability == 0.0` with accurate `auto_eat_triggers_per_hr`, `food_per_hr`, `prayer_points_per_hr`, `runes_per_hr`, `ammo_per_hr`; (b) lethal boss with max hit ≥ Auto-Eat threshold reports `lethal_oneshot_warning == true` and empirical `death_probability > 0.0`; (c) finite food running out mid-run triggers death on subsequent hits.
- `test_dungeon_wave_progression_and_chest_drops`: runs a full `Dungeon` from `MelvorBase.json`, asserting sequential enemy waves, `Darkness`/dungeon passives, respawn delays, and completion chest rolls.
- `test_slayer_master_task_loop_blocks_skips_and_coins`: runs a `SlayerMaster` task loop with blocked enemies and per-monster loadouts, asserting blocked enemies never roll, task kill counts follow `BaseTaskLength`, Slayer XP/hr and Slayer Coins/hr accrue accurately, and reroll costs deduct properly.
- `test_micro_bracket_cache_matches_direct_tick_distribution`: compares 1,000 bootstrapped kills from `MicroBracketCache` against 1,000 direct literal kills — asserts mean kills/hr and food/hr agree within 3% statistical tolerance while running ≥5× faster.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p mi2-sim --test combat_and_slayer_tests`
Expected: FAIL.

- [ ] **Step 3: Implement `effects.rs`, `tick.rs`, `dungeon.rs`, `slayer.rs`, `cache.rs`, and `mod.rs` under `crates/mi2-sim/src/combat/`**

Implement exact Melvor Idle 2 combat tick loop per `docs/formula-spec.md`, integrating `AutoEatState` after every player damage event (normal attacks, DoTs, bleeds, end-of-turn damage, charging specials). Build lock-free/RwLock `MicroBracketCache` keyed by `(target_id, loadout_hash, level_bracket, env_hash)` storing literal tick-simulated encounter sample vectors for fast Rayon bootstrapping across long horizons and Stage-1 previews.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p mi2-sim --test combat_and_slayer_tests`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add crates/mi2-sim/src/combat/ crates/mi2-sim/tests/combat_and_slayer_tests.rs
git commit -m "feat(sim): add tick-by-tick Combat, Dungeon, and Slayer Master meta-simulator"
```

---

### Task 8: Recursive Supply-Chain DAG, True-Rate Math, AFK Schedule Optimizer, Auto-Equip & Two-Stage Rayon Runner (`mi2-sim`)

**Files:**
- Create: `crates/mi2-sim/src/{chain.rs,schedule.rs,optimizer.rs,runner.rs}`
- Test: `crates/mi2-sim/tests/chain_schedule_optimizer_tests.rs`

**Interfaces:**
- Consumes: `mi2_data::{GameCatalog, AcquisitionIndex, PlayerProfile}`, `mi2_sim::{stats, skills, passive, combat}`.
- Produces:
  - `mi2_sim::chain::{ChainRequest, ChainNodeOverride, CalcMode, RateDenominator, ObjectiveMetric, ChainSimulationReport, NodeReport, DistributionSummary, MetricDelta}`
  - `mi2_sim::schedule::{AfkScheduleReport, SessionBlockAssignment, BlockStockRequirement}`
  - `mi2_sim::optimizer::{AutoEquipGoal, AutoEquipResult}`
  - `mi2_sim::runner::{SimRunner, SimProgressEvent, AlternativePreview, SkillRankingRow}`
    - `run_chain_two_stage(&self, req: &ChainRequest, token: &SimJobToken, on_progress: impl Fn(SimProgressEvent)) -> Result<ChainSimulationReport, SimError>`
    - `preview_node_alternatives(&self, req: &ChainRequest, node_path: &[String], token: &SimJobToken) -> Result<Vec<AlternativePreview>, SimError>`
    - `rank_skill_methods(&self, skill_id: Option<&str>, objective: ObjectiveMetric, schedule_aware: bool, token: &SimJobToken, on_batch: impl Fn(Vec<SkillRankingRow>)) -> Result<Vec<SkillRankingRow>, SimError>`
    - `auto_equip_best_owned(&self, profile: &PlayerProfile, target: &AutoEquipTarget, goal: AutoEquipGoal, include_consumables: bool) -> AutoEquipResult`
    - `run_combat_lab(&self, req: &CombatLabRequest, token: &SimJobToken) -> Result<CombatLabReport, SimError>`
    - `optimize_afk_schedule(&self, req: &ChainRequest, schedule: &AfkSchedule, token: &SimJobToken) -> Result<AfkScheduleReport, SimError>`

- [ ] **Step 1: Write failing tests in `crates/mi2-sim/tests/chain_schedule_optimizer_tests.rs`**

- `test_recursive_chain_true_net_gp_and_effective_xp`: multi-step craft (Ore → Bar → Item) + Potion + Shop ingredient; verifies:
  - `true_net_gp_per_hr = (output_gp + byproduct_gp - direct_gp - banked_gp - non_self_farmed_consumable_gp) / T`
  - `effective_target_xp_per_hr = target_xp / T`
  - `total_combined_xp_per_hr` equals sum of per-skill XP ÷ `T`
  - `step_only_xp_per_hr > effective_target_xp_per_hr`
  - `opportunity_cost_margin_per_hr` equals crafting value-add vs selling raw farmed inputs
  - Toggling `RateDenominator::ActiveTime` vs `WallClockMax` updates denominator cleanly.
- `test_cycle_detection_and_self_sustain_breaker` *(Review Focus #1)*: creates a cyclic recipe pair AND a Herblore potion set to `DepletionMode::SelfSustain` while crafting itself; asserts termination with `cycle_detected == true` and fallback to non-cyclic source / `UseBankStock`.
- `test_shared_stock_upstream_order_and_no_double_counting` *(Review Focus #4)*:
  1. Two branches consuming the same finite Food under `Deplete`: asserts upstream branch draws first, downstream gets only remaining stock, total food consumed ≤ starting stock.
  2. `CalcMode::SteadyState` ignores entered one-time bank ore by default, whereas `CalcMode::TargetQuantity` consumes bank ore first and farms only remainder.
  3. A potion switched to `DepletionMode::SelfSustain` expands into a child DAG node AND contributes `0` to `gp_non_self_farmed_consumables` (no double counting).
- `test_side_drop_crediting_reduces_upstream_farming`: when Step A produces secondary drop X needed by Step B, asserts Step B's upstream farming demand for X decreases accordingly and only net surplus X adds to `byproduct_gp`.
- `test_target_duration_total_chain_allocation`: `CalcMode::TargetDuration(10.0)` splits 10h across upstream gathering and downstream crafting so total active time matches 10.0h (±tolerance) and maximizes output quantity.
- `test_afk_schedule_mid_block_food_exhaustion_and_waste` *(Review Focus #3)*: under `[6h, 6h, 12h]` AFK schedule:
  1. Finite input/food lasting 4h placed in 12h block reports `8h` idle waste and P90 shortfall warning.
  2. Auto-balancer places unlimited gathering/safe combat into the `12h` block and bounded crafting into the `6h` blocks, strictly reducing idle waste and raising `true_xp_per_day` & `true_net_gp_per_day`.
- `test_auto_expand_preferred_source_and_optimization`: verifies saved `preferred_sources` override auto-optimization, and unpinned ingredients auto-select the best unlocked non-cyclic source for the active metric.
- `test_auto_equip_best_owned_respects_set_bonuses_and_safe_autoeat`: given owned gear pool including a 3-piece Equipment Set Bonus and defensive vs glass-cannon gear, asserts `BestCombatSafeAutoEat` picks safe gear with `death_risk == 0%` and only swaps consumables when `include_consumables == true`.
- `test_alternative_dropdown_deltas_and_two_stage_cancellation`: verifies `preview_node_alternatives` returns exact `Δ Time`, `Δ XP/hr`, `Δ GP/hr`, `Δ Death %` relative to current selection, and bumping `SimJobToken` aborts an in-flight `10,000`-trial run immediately.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p mi2-sim --test chain_schedule_optimizer_tests`
Expected: FAIL.

- [ ] **Step 3: Implement `chain.rs`, `schedule.rs`, `optimizer.rs`, and `runner.rs` in `crates/mi2-sim/src/`**

Key algorithmic details:
- `TargetDuration(T)`: solve total-chain allocation per trial using iterative fixed-point / bracketed binary search over target output `N` (seeded from unit-cost expected rates) so `T_chain(N) <= T` (or `max(T_active, T_passive) <= T` in Wall-Clock mode).
- `schedule.rs`: simulate repeating AFK check-in blocks `[b_1, b_2, ...]` with optional offline cap; for auto-balancing, score candidate block assignments by minimizing wasted idle hours subject to prerequisite inventory readiness before each crafting block and P90 survival/consumable safety across the longest block.
- `optimizer.rs`: slot-wise coordinate ascent + Equipment Set Bonus candidate group search (evaluating all 42 complete/partial owned sets explicitly so set bonuses are never missed by greedy single-slot swaps).
- `runner.rs`: parallel `rayon` execution with `SimJobToken` (`Arc<AtomicU64>`) checked between trial chunks; outputs Mean, P50, P10, P90, and 24-bin histograms.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p mi2-sim`
Expected: PASS (all unit & integration tests across `mi2-sim` green).

- [ ] **Step 5: Commit**

```bash
git add crates/mi2-sim/
git commit -m "feat(sim): add recursive supply-chain DAG, AFK schedule balancer, Auto-Equip, and Rayon MC runner"
```

---

### Task 9: Tauri v2 Desktop Shell, Icon Protocol & Streaming Cancelable IPC (`src-tauri`)

**Files:**
- Modify: `Cargo.toml` (add `src-tauri`)
- Create: `src-tauri/Cargo.toml`, `src-tauri/build.rs`, `src-tauri/tauri.conf.json`, `src-tauri/capabilities/default.json`
- Create: `src-tauri/src/{main.rs,lib.rs,commands.rs,jobs.rs}`
- Test: `src-tauri/tests/ipc_and_jobs_tests.rs`

**Interfaces:**
- Consumes: `mi2_pck`, `mi2_data`, `mi2_save`, `mi2_sim`.
- Produces: Tauri v2 IPC commands:
  - `detect_steam_install`, `sync_steam_data(custom_path?: string) -> SyncStatusDto`
  - `get_catalog_index() -> CatalogIndexDto` (items, skills, recipes, enemies, dungeons, slayer masters, unlocks, icon URLs, unmodeled patch warnings)
  - `list_profiles`, `load_profile`, `save_profile`, `clone_profile`, `delete_profile`
  - `discover_local_saves`, `import_local_save(path: string)`
  - `start_chain_sim(req: ChainRequest) -> { job_id: u64 }` (streams `sim:stage1`, `sim:progress`, `sim:complete` events)
  - `preview_alternatives(req: ChainRequest, node_path: Vec<String>) -> Vec<AlternativePreview>`
  - `start_skill_rankings(req: RankingRequest) -> { job_id: u64 }` (streams `rankings:batch`, `rankings:complete`)
  - `run_auto_equip(req: AutoEquipRequest) -> AutoEquipResult`
  - `run_combat_lab(req: CombatLabRequest) -> CombatLabReport`
  - `cancel_sim(channel: "chain" | "rankings")`
- Custom icon protocol `mi2icon://localhost/<relative_hash>.webp` mapped strictly inside the local icon cache directory (rejecting `..` path traversal).

- [ ] **Step 1: Write failing tests in `src-tauri/tests/ipc_and_jobs_tests.rs`**

- `test_atomic_sim_cancellation_drops_stale_job` *(Review Focus #5)*: launches a slow `10,000`-trial job on channel `"chain"`, immediately launches a second job 5ms later, asserts Job 1 returns cancelled without emitting `sim:complete` and Job 2 completes cleanly with matching `job_id`.
- `test_icon_protocol_rejects_path_traversal`: asserts `../etc/passwd` returns 403/404 while a valid cached icon hash serves `image/webp` / `image/png`.
- `test_sync_and_catalog_command_roundtrip`: runs `sync_steam_data` + `get_catalog_index` against local Steam install (when present), verifying icon URLs resolve and zero Bonfires exist in the serialized DTO.

- [ ] **Step 2: Run tests to verify failure**

Run: `cargo test -p mi2-tauri`
Expected: FAIL.

- [ ] **Step 3: Implement `src-tauri` shell, `jobs.rs`, `commands.rs`, and `tauri.conf.json`**

Configure cross-platform Linux (`AppImage`, `deb`) and Windows (`nsis`, portable `.exe`) bundle metadata in `tauri.conf.json`, register custom `mi2icon` URI scheme, initialize `AppState` with shared `RwLock<Option<GameCatalog>>` and `MicroBracketCache`, and auto-detect patch updates on startup.

- [ ] **Step 4: Run tests to verify pass**

Run: `cargo test -p mi2-tauri`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add Cargo.toml src-tauri/
git commit -m "feat(tauri): add Tauri v2 backend, icon protocol, and streaming cancelable simulation IPC"
```

---

### Task 10: Frontend Shell, Global Header, Steam Sync & Profile / Loadout / `.sav` UI (`src/features/profile`)

**Files:**
- Create: `package.json`, `tsconfig.json`, `vite.config.ts`, `index.html`, `src/index.css`, `src/main.tsx`, `src/App.tsx`
- Create: `src/lib/{ipc.ts,types.ts,format.ts}`
- Create: `src/components/{GameIcon.tsx,GlobalHeader.tsx,AfkScheduleModal.tsx}`
- Create: `src/features/profile/{ProfileView.tsx,UnlocksPanel.tsx,OwnedItemsPanel.tsx,LoadoutBuilder.tsx,SaveImportModal.tsx}`
- Test: `src/features/profile/__tests__/profile.test.tsx`

**Interfaces:**
- Consumes: Tauri v2 IPC commands from Task 9 via `src/lib/ipc.ts`.
- Produces: Complete app shell + persistent Profile, Owned-Item Pool (with potion/consumable/bank quantities), Unlocks (Levels, Hunting Journal, Agility Techniques, Astrology, Shop, Mastery Guild, Quests, Pets, Farming, Ranching, Slayer block/skip), Per-Skill Loadout Builder with 1-click `Auto-Equip Best Owned`, AFK Schedule Editor (`Continuous` / `1×/day 24h` / custom `[6h, 6h, 12h]`), and Local `.sav` Importer.

- [ ] **Step 1: Initialize Vite + React 19 + TS + Tailwind v4 + Vitest dependencies**

Create `package.json` (`react`, `react-dom`, `@tauri-apps/api`, `@tauri-apps/cli`, `@xyflow/react`, `lucide-react`, `tailwindcss`, `vitest`, `@testing-library/react`, `jsdom`) and run `npm install`.

- [ ] **Step 2: Write failing frontend tests in `src/features/profile/__tests__/profile.test.tsx`**

- Tests ProfileView renders skill levels, Hunting Journal & Agility Technique proficiency inputs, Owned-Item checkboxes + consumable quantity inputs, and persists edits via mocked `save_profile` IPC.
- Tests `AfkScheduleModal` validates single (`24h`) and multi-block (`[6h, 6h, 12h]`) patterns and resets modal submitting/busy state cleanly when closed (`<dialog>` hygiene).
- Tests `LoadoutBuilder` calls `run_auto_equip` with target context and optional consumable checkbox, and respects `Preview Locked (What-If)` filtering.

- [ ] **Step 3: Run tests to verify failure**

Run: `npm run test -- src/features/profile/__tests__/profile.test.tsx`
Expected: FAIL.

- [ ] **Step 4: Implement `src/lib/*`, `src/components/*`, `src/App.tsx`, and `src/features/profile/*`**

Use clean dark Melvor-inspired theme with tabular numerals, real `mi2icon://` icons via `<GameIcon />`, and strict `<StrictMode>` + `<dialog>` cleanup hygiene.

- [ ] **Step 5: Run typecheck & tests**

Run: `npm run typecheck && npm run test`
Expected: PASS.

- [ ] **Step 6: Commit**

```bash
git add package.json package-lock.json tsconfig.json vite.config.ts index.html src/
git commit -m "feat(ui): add Tauri React shell, global header, AFK schedule editor, and profile/loadout views"
```

---

### Task 11: Supply-Chain Calculator Workspace — Tree Table, Inline Alternative-Farming Dropdowns, DAG Graph, AFK Timeline & Stat Inspector (`src/features/calculator`)

**Files:**
- Create: `src/features/calculator/{CalculatorView.tsx,TargetPicker.tsx,KpiStrip.tsx,PinBaselineBar.tsx,SupplyTreeTable.tsx,SourceDropdown.tsx,DagGraphTab.tsx,AfkTimelineTab.tsx,HistogramDrawer.tsx,StatInspectorDrawer.tsx}`
- Test: `src/features/calculator/__tests__/calculator.test.tsx`

**Interfaces:**
- Consumes: `src/lib/ipc.ts` (`start_chain_sim`, `preview_alternatives`, `run_auto_equip`, `cancel_sim`), `PlayerProfile`, `CatalogIndexDto`.
- Produces: Complete interactive Supply-Chain Calculator workspace.

- [ ] **Step 1: Write failing tests in `src/features/calculator/__tests__/calculator.test.tsx`**

- `test_source_dropdown_displays_live_inline_deltas_and_swaps_source`: opens a sub-component's `SourceDropdown`, verifies `preview_alternatives` is called, renders inline `Δ Time`, `Δ XP/hr`, `Δ GP/hr`, `Δ Death %` pills for each unlocked alternative (and hides Tier-1 stripped options), and selecting an alternative updates node override and triggers `start_chain_sim`.
- `test_pin_baseline_renders_side_by_side_diffs`: pins baseline, swaps a source, asserts exact delta badges vs pinned baseline.
- `test_ui_ignores_out_of_order_sim_events` *(Review Focus #5)*: emits `sim:complete` for `job_id = 1` AFTER `job_id = 2` started — asserts UI discards Job 1's stale payload and renders only Job 2.
- `test_consumable_depletion_switch_and_stat_inspector_provenance`: toggles a potion between `Deplete` / `Self-Sustain` / `Infinite`, and opens `StatInspectorDrawer` asserting all provenance contributions + any `unmodeled_schema_warnings` render clearly.
- `test_afk_timeline_tab_shows_blocks_idle_waste_and_p90_buffers`: renders `[6h, 6h, 12h]` `AfkTimelineTab` with block assignments, idle waste badge, and P90 food/input buffer checklist.

- [ ] **Step 2: Run tests to verify failure**

Run: `npm run test -- src/features/calculator/__tests__/calculator.test.tsx`
Expected: FAIL.

- [ ] **Step 3: Implement all components in `src/features/calculator/`**

Ensure every row in `SupplyTreeTable` supports recursive expand/collapse, `SourceDropdown` with fuzzy filter + live Stage-1 inline deltas, inline loadout/consumable depletion switches, bank-first toggle, byproduct Keep/Sell toggle, cycle/shared-stock badges, `@xyflow/react` interactive `DagGraphTab`, `AfkTimelineTab`, `HistogramDrawer` (Mean/P50/P10/P90 + SVG/Canvas bars), and `StatInspectorDrawer`.

- [ ] **Step 4: Run typecheck & tests**

Run: `npm run typecheck && npm run test`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/features/calculator/
git commit -m "feat(ui): add Supply-Chain Calculator tree table, inline delta dropdowns, DAG graph, AFK timeline, and Stat Inspector"
```

---

### Task 12: Skill Ranking Browser, Combat & Auto-Eat Lab, End-to-End Verification & Portable Packaging

**Files:**
- Create: `src/features/rankings/{RankingsView.tsx,__tests__/rankings.test.tsx}`
- Create: `src/features/combat/{CombatLabView.tsx,AutoEatGauge.tsx,__tests__/combat.test.tsx}`
- Create: `.github/workflows/release.yml` (cross-platform Linux + Windows portable build workflow) + `README.md`

**Interfaces:**
- Consumes: `start_skill_rankings`, `run_combat_lab`, `run_auto_equip`, navigation callback into `CalculatorView`.
- Produces: Complete 4-workspace portable Melvor Idle 2 desktop app with verified Linux build and Windows build configuration.

- [ ] **Step 1: Write failing tests for RankingsView & CombatLabView**

- `src/features/rankings/__tests__/rankings.test.tsx`: streams batches from `start_skill_rankings`, verifies sorting by `True Net GP/hr`, `Effective Target XP/hr`, `Total XP/hr`, `Step-Only XP/hr`, `Safe Combat KPH`, and `Best for My AFK Schedule`; clicking a row navigates to `CalculatorView` with that target selected; asserts zero Tier-1 stripped entries appear.
- `src/features/combat/__tests__/combat.test.tsx`: verifies `AutoEatGauge` renders green safe state vs red lethal warning (`Enemy Max Hit >= Auto-Eat Threshold`), displays Auto-Eat triggers/hr, food/hr, prayer/rune/ammo burn/hr, Dungeon wave table, and Slayer Master weighted task pool table.

- [ ] **Step 2: Run tests to verify failure**

Run: `npm run test -- src/features/rankings src/features/combat`
Expected: FAIL.

- [ ] **Step 3: Implement `RankingsView.tsx`, `CombatLabView.tsx`, `AutoEatGauge.tsx`, wire into `App.tsx`, add `README.md` & portable release workflow**

Wire all 4 workspaces in `App.tsx`, ensuring clicking any combat node in the Supply Tree opens `CombatLabView` pre-loaded with that enemy/dungeon/Slayer Master and clicking any row in `RankingsView` opens `CalculatorView`.

- [ ] **Step 4: Run full verification suite (Rust + TypeScript + Tauri desktop build + live smoke test)**

Run:
1. `cargo test --workspace` — Expected: all tests PASS across `mi2-pck`, `mi2-data`, `mi2-save`, `mi2-sim`, `mi2-tauri`.
2. `cargo clippy --workspace --all-targets -- -D warnings` — Expected: 0 warnings.
3. `npm run typecheck && npm run test && npm run build` — Expected: 0 TS errors, all Vitest suites PASS, clean Vite dist build.
4. `npx tauri build --debug` — Expected: succeeds and produces launchable Linux binary cleanly linked against WebKitGTK 4.1.
5. Launch the built desktop app (or Vite + Tauri dev check) and verify live against local Steam Melvor Idle 2 install: real game icons render, `FiremakingBonfire` / `missing_artwork.png` absent, recursive craft chain shows true GP/hr + XP/hr + inline alternative-farming dropdown deltas, AFK schedule `[6h, 6h, 12h]` produces balanced timeline, and Combat Lab Auto-Eat gauge matches `StatBreakdown`.

- [ ] **Step 5: Commit**

```bash
git add src/features/rankings/ src/features/combat/ src/App.tsx README.md .github/
git commit -m "feat: add Skill Ranking Browser, Combat & Auto-Eat Lab, and portable build verification"
```
