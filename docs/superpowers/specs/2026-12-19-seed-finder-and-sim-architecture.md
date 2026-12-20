# Melvor Idle 2 Calculator — Seed Finder & Simulation Architecture Specification (v0.1.10)

**Date:** 2026-12-19  
**Repository:** `melvor-idle-2-calc`  
**Base Commit:** `c2a4b10` (`v0.1.9`)  
**Audience:** Independent engineering / agent reviewers verifying architectural intent, mathematical correctness, IPC contracts, caching/concurrency invariants, and UI wiring.

---

## 1. Purpose & Scope

This specification documents the five interconnected capabilities added on top of `v0.1.9` (explicitly excluding OTA update UX, which is handled in a separate workstream):

1. **Multi-Seed Fastest Acquisition Finder (`SeedFinderView` + `crates/mi2-sim/src/seeds.rs`)** — Multi-choice selection of any subset of Melvor Idle 2's 45 plantable Farming seeds with shared quantity `X` and per-seed overrides, backed by an exact 1:1 analytical drop-rate evaluator and a Dual Simplex minimum-time covering Linear Program solver.
2. **Change-Only Recomputation & Keep-Prior-Then-Replace Disk Cache (`src/lib/simCache.ts` v11 + Rust disk cache IPC)** — Persists computed simulation results to disk (`sim_cache/*.json` inside app data dir) keyed by a deterministic gameplay-only `PlayerProfile` + `CatalogIndexDto` fingerprint; displays prior cached results while recomputing only after character/catalog data actually changes, then atomically replaces them.
3. **Single-Active-Simulation Priority Scheduler (`src/lib/simScheduler.ts` + `src/lib/prewarmCache.ts`)** — Prevents concurrent contention between background prewarm and foreground user views over the backend Rayon thread pool via immediate foreground preemption, exact cache-key deduplication, and tab-aware prewarm ordering.
4. **Auto-Populated Combat & Dungeon Methods in Skill Calculators (`SkillMethodsWidget`)** — Eliminates manual "Click to sim" friction when inspecting Attack / Strength / Defence / Hitpoints / Ranged / Magic / Prayer / Slayer skill calculators by auto-loading cached Combat/Dungeon XP/hr, clears/hr, kills/hr, Time-to-Target, GP/hr, and Safe/Lethal Auto-Eat badges.
5. **Crafting / Artisan Leveling Action & Bank-Limited Craft Counts (`SkillMethodsWidget`, `RankingsView`, `crates/mi2-sim/src/runner.rs`, `src-tauri/src/catalog_dto.rs`)** — Displays both total crafts required to reach the target level and how many crafts can be performed from current bank stock (accounting for preservation chance and excluding unlimited GP-shop-buyable ingredients on the Rust backend).

---

## 2. Multi-Seed Fastest Acquisition Finder

### 2.1 User Goal & Product Contract
Given any multi-choice subset of plantable Farming seeds $S = \{s_1, \dots, s_m\}$ and target quantities $Q_i \ge 1$ (either a shared `X` applied across all selected seeds or per-seed overrides):
- Optionally subtract seeds already owned in the player's bank (`use_bank_stock`, default `true`): $N_i = \max(0, Q_i - \text{bank}(s_i))$.
- Optionally satisfy shop-purchasable seeds/packs first via GP-only `ShopPurchase` entries (`allow_shop_purchases`, default `false`), respecting finite `default_buy_limit` and unlock requirements.
- Discover and analytically evaluate every activity in `MelvorBase.json` that can produce any target seed directly OR through openable containers.
- Compute the **provably fastest combined schedule** (minimizing total active hours across all activities jointly) so overlapping drop sources are automatically bundled instead of farmed separately.

### 2.2 Plantable Seed Discovery (`list_farming_seeds`)
- Source file: `crates/mi2-sim/src/seeds.rs`
- Iterates `catalog.farming_recipes.values()`, excluding `MelvorBase:CompostBins` (which consume crops/coal rather than plantable seeds).
- Extracts all 45 plantable seeds across Melvor Idle 2's 6 live categories:
  - `Allotments` (14), `Herbs` (8), `Flowers` (6), `Trees` (9), `Orchard` (6), `Grain Mill` (`MillFarm`, 2: `WheatSeed`, `SugarcaneStalk`).
- Returns `SeedCatalogEntry` sorted by category order, Farming level requirement (`RequirementKind::Level { skill_id: "MelvorBase:Farming", level }`), and display name, hydrated with `bank_quantity` from `profile.owned_pool` and cheapest GP-only `shop_gp_per_seed` if available.

### 2.3 Recursive Openable Container Expected Value (EV)
- Many Melvor Idle 2 seeds drop indirectly via openable containers:
  - `BirdNest`, `EagleNest` (Woodcutting / Hunting)
  - `HerbSeedPackI`, `HerbSeedPackII` (Thieving / Shop)
  - `SmallSurveyFindings`, `MediumSurveyFindings`, `LargeSurveyFindings` (Hunting)
  - `HarvestFarmChest` (Harvest Farm Dungeon)
- `build_openable_seed_ev_map` recursively expands every `catalog.items` entry with `openable_drop_pool` (guarded against cycles with a `visiting` set) into exact expected seed counts per container opened (`DropPool`: `fixed_items` + probability/weight-normalized `item_tables` with average quantity `0.5 * (min + max)`).
- `project_items_to_seeds` maps any activity's analytical hourly item vector (`items_per_hr`) onto target seeds, tagging indirect contributions with `via_container: Some(container_display_name)` while letting direct drops take display precedence when both occur.

### 2.4 Exact Analytical Activity Evaluation (`plan_seed_finder`)
Candidate activities are discovered by filtering against `relevant_items = target_seeds ∪ openable_containers_yielding_target_seeds`, then evaluated in parallel via Rayon:
- **Woodcutting:** Direct `product`, `random_products_per_hit`, `random_products_per_cut`, plus `BirdNest` / `EagleNest` rates via `simulate_skill_trial` + `compute_analytical_skill_rates` (`crates/mi2-sim/src/mastery.rs`).
- **Thieving:** `common_drop_table`, `rare_drop_table`, `completion_drop_table` via `simulate_skill_trial` + `compute_analytical_skill_rates`. Enforces `min_thieving_success_chance` via `evaluate_thieving_advisory` and attaches `ThievingSafetyAdvisory` (stealth, food/hr, `lethal_oneshot_warning`, gear/potion/distraction suggestions).
- **Hunting:** `products`, `surveying_products`, plus `Small/Medium/LargeSurveyFindings` and `EagleNest`.
- **Fishing & Mining:** `random_products`, `special_products`, `junk_item`, `random_products_per_hit`.
- **Combat Enemies:** Deduped by `(enemy_id, area_id)`. Evaluates `build_encounter_summary` for exact player DPS, hit chance, crit multiplier, enemy EHP (`max_hitpoints + max_ward`), respawn interval → `kills_per_hr` → `compute_analytical_combat_drops`. Flags `lethal_oneshot_warning`.
- **Dungeons:** Evaluates each `DungeonWave` using weight-averaged kill time across `wave.enemies` multiplied by `wave.count`, producing exact `clears_per_hr` applied to `dungeon.rewards` (`HarvestFarmChest`, etc.) and tracking worst-case wave/boss lethality.
- **Safety Priority Rule:** Safe (`!is_lethal`) activities are always preferred. Lethal candidates are only admitted into the LP solver if a requested seed has **zero** safe sources available under the active filters, and are clearly flagged with `safety_warning`.

### 2.5 Exact Minimum-Time Covering LP Solver (Dual Simplex)
Given $m$ coverable seeds with remaining demand $N_i > 0$ and $n$ eligible candidate activities with hourly seed rates $R_{j,i} \ge 0$:

$$\text{Primal: } \min_{t \ge 0} \sum_{j=0}^{n-1} t_j \quad \text{s.t.} \quad \sum_{j=0}^{n-1} R_{j,i}\, t_j \ge N_i \quad (\forall i \in 0..m)$$

Instead of needing Phase I artificial variables for $\ge$ constraints, `solve_min_time_covering_lp` solves the exact **Dual LP**:

$$\text{Dual: } \max_{y \ge 0} \sum_{i=0}^{m-1} N_i\, y_i \quad \text{s.t.} \quad \sum_{i=0}^{m-1} R_{j,i}\, y_i \le 1 \quad (\forall j \in 0..n)$$

- $y = 0$ is immediately dual-feasible with slack variables $s_j = 1$.
- Standard Simplex pivoting with Bland's anti-cycling rule runs until optimality (`tab[n][col] >= -1e-9` for all $y_i$).
- By **strong LP duality**, the primal optimal activity hours $t_j^*$ appear directly in the final objective row's dual-slack columns `tab[n][m + j]`.
- A final numerical feasibility guard checks $\sum_j R_{j,i} t_j \ge N_i$ and applies a minimal upward scale factor only if floating-point rounding left a deficit.
- Bundling efficiency metric:
  - `naive_separate_hours` $= \sum_i \frac{N_i}{\max_j R_{j,i}}$ (farming each seed's single fastest source one by one).
  - `hours_saved_by_bundling` $= \max(0, \text{naive\_separate\_hours} - \text{total\_hours})$.

### 2.6 IPC & Frontend Integration
- **Tauri Commands (`src-tauri/src/commands.rs`, registered in `src-tauri/src/lib.rs`):**
  - `list_farming_seeds(profile: PlayerProfile) -> Vec<SeedCatalogEntry>` (resolves icon URLs via `resolve_icon_url`).
  - `plan_seed_finder(req: SeedFinderRequest) -> SeedFinderReport` (runs on `SimChannel::Rankings`, resolves icons across `steps`, `yields`, `seed_summaries`, `alternative_sources`, and `thieving_advisory.suggestions`).
- **Frontend Types & Cache (`src/lib/types.ts`, `src/lib/ipc.ts`, `src/lib/simCache.ts`):**
  - `WorkspaceTab` extended with `"seeds"`.
  - Dedicated `"seeds"` cache bucket (`MAX_SEEDS_ENTRIES = 32`, key prefix `sf:<profileCatalogFingerprint>:<reqHash>`).
- **UI Entry Points:**
  - Dedicated **Seed Finder** tab in `AppSidebar.tsx`, `GlobalHeader.tsx`, and `App.tsx`.
  - Direct **"Seed Finder"** shortcut button inside `SkillMethodsWidget.tsx` whenever viewing `MelvorBase:Farming`.
  - `SeedFinderView.tsx`: multi-choice seed checklist with search, category pills, shared quantity `X` + presets (`10/25/50/100/250/500`), per-seed quantity inputs, starter presets (`Starter Allotments`, `All Herbs`, `Trees & Orchard`, `All Unlocked Seeds`), options (`Subtract Banked Seeds`, `Allow Shop Purchases`, `Include Locked Sources`, `ThievingMinSuccessFilterBar`), KPI hero cards, ordered schedule with `via <Container>` badges, per-seed breakdown table (highlighting bonus overlap yields), collapsible alternative sources comparison, and 1-click jumps to Calculator and Combat Lab.

---

## 3. Change-Only Recomputation & Keep-Prior-Then-Replace Cache (`v11`)

### 3.1 Gameplay-Only Fingerprint
- `buildProfileCatalogFingerprint(profile, catalog)` in `src/lib/simCache.ts` hashes all gameplay-affecting profile state (skill levels/XP, shop purchases, quests, mastery guild ranks/bonuses, pets, equipped gear/toolbelt, bank/consumable/currency quantities, statistics, loadouts, AFK schedule, weather/time, keep list, slayer/farming settings) plus `catalog.fingerprint` (`melvor_base_md5`, `binary_size`, `binary_mtime_secs`, `pck_entry_count`).
- Explicitly **excludes** non-gameplay metadata (`name`, `updated_at_epoch_ms`, `source_save_path`) so restarting the app or re-importing an unchanged save produces the exact same key and triggers **zero** recomputation.

### 3.2 Two-Tier Keying & Keep-Prior-Then-Replace Semantics
Every cached entry stores:
- `key`: `<prefix>:<fingerprint>:<reqSig>` (exact match for current profile + catalog + request parameters).
- `slotKey`: `<prefix>:<profileId>:<reqSig>` (logical slot across profile/catalog updates).
- `getCachedOrPrior*(key, profileId)` returns:
  - `{ entry, isPrior: false }` on exact fingerprint match → UI displays immediately, **no** simulation runs.
  - `{ entry, isPrior: true }` when the fingerprint changed (e.g., after save re-import or profile edit) → UI continues displaying the prior cached result with a refreshing indicator while a fresh simulation computes, then atomically replaces the cache slot via `setCached*`.

### 3.3 Persistent Disk Storage (Tauri Desktop)
- Rust commands in `src-tauri/src/commands.rs`: `load_sim_cache_bucket`, `save_sim_cache_bucket`, `delete_sim_cache_bucket` write atomically to `<app_data_dir>/sim_cache/<bucket>.json` (strictly validated bucket names `[A-Za-z0-9_-]+`).
- `src/lib/simCache.ts` hydrates all 9 buckets (`rankings`, `chain`, `roi`, `mastery`, `quests`, `combat`, `afk`, `thieving`, `seeds`) on app startup via `initSimCacheFromDisk()` before prewarm starts.
- **Test/Vitest invariant:** `simCache.ts` dynamically imports `./ipc` only when `isTauriDesktop()` is true so `src/test/setup.ts` never interferes with hoisted `vi.mock("@tauri-apps/api/core")` in unit tests.

---

## 4. Single-Active-Simulation Priority Scheduler

- Module: `src/lib/simScheduler.ts`
- **Problem Solved:** Previously, importing a save kicked off background `prewarmProfileCache` while navigating to Money Guide / Quests / Combat Lab / Seed Finder simultaneously launched foreground simulations, causing two heavy Rayon workloads to fight for CPU and display double progress indicators.
- **Invariants:**
  1. **Foreground Preemption:** Every foreground simulation calls `const release = acquireForegroundSim()` (with `try { ... } finally { release(); }`). When the first foreground token is acquired, `backgroundController.onPause()` immediately cancels the active background `Prewarm` step. Once all foreground tokens release (after a 120ms debounce grace window), `backgroundController.onResume()` resumes remaining uncached background steps (skipping already-cached keys in 0ms).
  2. **Exact-Key Deduplication:** Background prewarm publishes its active cache key via `setActiveBackgroundSimKey(key)`. If a foreground view opens on the **exact** key already being computed by background prewarm (`isKeyComputingInBackground(key)`), it attaches via `subscribeSimCache` instead of cancelling and restarting the same computation.
  3. **Tab-Aware Prewarm Ordering:** `prewarmProfileCache` prioritizes the user's currently active tab first (e.g., Money Guide rankings → Quests → Combat → remaining skills) before warming lower-priority views.

---

## 5. Auto-Populated Combat & Dungeon Skill Methods

- Module: `src/features/calculator/SkillMethodsWidget.tsx`
- When viewing Combat or any combat skill (`Attack`, `Strength`, `Defence`, `Hitpoints`, `Ranged`, `Magic`, `Prayer`, `Slayer`):
  - Reads cached `MelvorBase:Combat` rankings (`EffectiveTargetXpPerHr` and `TrueNetGpPerHr`) via `getCachedOrPriorRankings` and subscribes to `subscribeSimCache` for live updates.
  - Matches both `CombatTarget::EnemyInArea` and `CombatTarget::Dungeon` rows cleanly by entity/area ID, auto-populating XP/hr, clears/hr or kills/hr, Time-to-Target-Level, Net GP/hr, and Safe/Lethal Auto-Eat status badges without requiring the user to click each enemy or dungeon to simulate.
  - Defaults sort mode to `Best XP/hr` (`bestXp`) for combat leveling views.

---

## 6. Crafting Leveling: Crafts Needed & Bank-Limited Counts

- **Backend (`crates/mi2-sim/src/runner.rs`, `src-tauri/src/catalog_dto.rs`):**
  - `SkillRankingRow` now carries `actions_per_hr: Option<f64>` and `bank_limited_actions: Option<f64>` (calculated using effective preservation-adjusted ingredient consumption per action against current bank quantities, excluding unlimited GP-shop-buyable ingredients).
  - `RecipeSummaryDto` now carries `ingredients: Vec<ItemQty>` for artisan recipes.
- **Frontend (`SkillMethodsWidget.tsx`, `RankingsView.tsx`):**
  - Shows **Crafts Needed** to reach the target level (`Math.ceil(xpNeeded / xpPerAction)`) alongside **Bank-Limited Crafts** (`N crafts` + sustainable duration when bank stock caps output, using integer formatting `< 10,000` and compact formatting `>= 10,000`).
  - Falls back cleanly to raw bank-ingredient division (`estimateRawBankCrafts`) before rankings finish populating, then upgrades automatically to preservation-adjusted `bank_limited_actions` once cached rankings arrive.

---

## 7. Key Files & Verification Coverage

### Modified / Added Files
| Area | Files |
|---|---|
| Seed Finder Rust Engine | `crates/mi2-sim/src/seeds.rs`, `crates/mi2-sim/src/lib.rs`, `crates/mi2-sim/src/mastery.rs` |
| Tauri IPC & Disk Cache | `src-tauri/src/commands.rs`, `src-tauri/src/lib.rs`, `src-tauri/src/catalog_dto.rs`, `crates/mi2-sim/src/runner.rs` |
| Frontend Cache & Scheduler | `src/lib/simCache.ts`, `src/lib/simScheduler.ts`, `src/lib/prewarmCache.ts`, `src/lib/ipc.ts`, `src/lib/types.ts` |
| Seed Finder UI & Wiring | `src/features/seeds/SeedFinderView.tsx`, `src/components/AppSidebar.tsx`, `src/components/GlobalHeader.tsx`, `src/App.tsx`, `src/features/calculator/CalculatorView.tsx`, `src/features/calculator/SkillMethodsWidget.tsx` |
| Updated Views | `src/features/rankings/RankingsView.tsx`, `src/features/quests/QuestsView.tsx`, `src/features/combat/CombatLabView.tsx`, `src/features/calculator/UpgradeRoiWidget.tsx`, `src/features/calculator/AfkTimelineTab.tsx`, `src/features/rankings/MasteryRushPanel.tsx` |
| Automated Tests | `crates/mi2-sim/src/seeds.rs` (3 Rust unit + live catalog tests), `src-tauri/tests/ipc_and_jobs_tests.rs` (10 Rust IPC/cache tests), `src/features/seeds/__tests__/seeds.test.tsx`, `src/lib/__tests__/simCacheAndGuides.test.tsx` |

### Verification Commands
```bash
cargo test -p mi2-sim seeds
cargo test -p mi2-tauri
npx tsc --noEmit
npm test -- --run
npm run build
```

### Guardrails Verified
- Strictly read-only access to Steam installs and `.sav` files.
- React `<StrictMode>` `isMountedRef.current = true` setup + `reqSeqRef` cancellation guards maintained across all async views (`SeedFinderView`, `QuestsView`, `RankingsView`, `CombatLabView`, `SkillMethodsWidget`).
- Zero OTA modal/update UI edits in this branch (kept separate per user instruction).
