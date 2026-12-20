# Simulator audit checkpoint · 20 December 2026

Completed, verified, and preparing `v0.1.10` release commit/push/OTA publish on `main`. No personal `.sav` files are included and `~/.local/bin/MelvorIdle2Calculator.AppImage` is untouched.

## Summary of completed work

- **Single-save production cleanup**: removed `ObservedTrainingRate.tsx`, moved `importedTraining.ts` to test-only `src/test/importedTraining.ts`, removed `.training-observed` CSS and `trainingImports` state/props across `App`, `CalculatorView`, `TrainingMethods`, and `SkillMethodsWidget`, updated `src/lib/fingerprint.ts`, replaced the UI display tests with single-save reimport/render checks, and updated `docs/audit/README.md` and `docs/audit/2026-12-20-planner-checks.md`.
- **Release metadata**: updated `src/lib/changelog.ts` for `v0.1.10` (`2026-12-20`) summarizing the companion layout, Seed Finder, simulator/stock-routing/Money Guide/combat fixes, single-save enforcement, and cache `v35`.
- **Round 2 OpenAI adversarial review (12 findings) + 4-track independent Gemini audit fixes (cache `v35`)**:
  - *Combat & Slayer (`tick.rs`, `food.rs`, `slayer.rs`, `cache.rs`, `mod.rs`)*: trusted live stock in `Deplete` mode across Slayer kit switches (never rejecting stale `Some(0)` overrides after drops), pre-seeded overrides before initializing masks/Auto-Eat balances, split `food::settle` into `settle_costs` + deferred `deposit_loot`, carried exact `Deplete`-mode `finite_item_debits` and `finite_prayer_points_consumed` through `SlayerTaskOutcome` and `project_slayer_outcome`, resolved implicit/thrown ammo cleanly (including `Infinite` stationary cache warmup and mask-change rejection), and fixed the vacuous `slayer_food_reward_requirement_respects_prior_food_drops` test.
  - *Chain, optimizer, runner, mastery supplies & schedule (`chain.rs`, `probes.rs`, `order.rs`, `marginal.rs`, `pricing.rs`, `sales.rs`, `optimizer.rs`, `runner.rs`, `mastery/supplies.rs`, `schedule.rs`, `schedule/fight.rs`, `schedule/stock.rs`)*: wired `resolved_loadout_spell_id` / `resolved_loadout_ammo_id` / `resolved_loadout_ammo_depletes` consistently across analytical auto-equip, Combat Lab pricing, SelfSustain child expansion, finite demand, and schedule halting; propagated combat preservation peaks and `replay_finite_debits` through `SelfSustain`, `Scale::combat`, and mastery billing; cleared evicted `extra_consumables` in `equip_item_safely`; guarded `Charge::reserve` against fractional-yield ULP rounding; fixed `req.time_weather` propagation, `BestAfkSchedule` XP tie-break, `should_keep_byproduct` checks, and Melee Slayer override false rune shortfalls (`kit_uses_rune`).
  - *Passive, mastery & planner (`passive.rs`, `payback.rs`, `upgrades.rs`, `account.rs`, `agility.rs`, `mastery.rs`)*: fixed `PassiveGoal::Ranching` post-product-tick early break, preserved Thieving toolbelt/food items in `permanent()`, added `Prayer`/`SlayerTasks` to Combat upgrade scope, fixed `beneficial_modifier_value` to detect real `local_context["Component"]["Component"] == "Enemy"` with XOR sign inversion, reused `timed_yield` + `keep_reward_on_fail` for Agility mastery expectations, and enforced `SameEnclosure` filtering/wording.
  - *Frontend cache isolation & hygiene (`QuestsView.tsx`, `UpgradeRoiWidget.tsx`, `PlannerView.tsx`, `SeedFinderView.tsx`, `RankingsView.tsx`, `MasteryRushPanel.tsx`, `CombatLabView.tsx`, `CalculatorView.tsx`, `AppSidebar.tsx`, `WidgetGrid.tsx`, `simCache.ts`)*: switched `QuestsView` and `UpgradeRoiWidget` to exact cache matches (never showing green `Cached` badges or fake all-owned ROI on cancelled misses), bound `PlannerView` results to `{ profile, catalog }` so stopped specific-goal routes clear on same-profile reimport with changed stock, cleared stale prior results on cancel/error in `SeedFinderView`/`RankingsView` (and on cancel in `MasteryRushPanel`), showed amber out-of-date banner on mismatched `CalculatorView` reports, resolved thrown weapons in `CombatLabView`, added unmount `cancelSim` and pointer-drag cleanup, and bumped `CACHE_VERSION = 35`.
- **Historical Round 1 OpenAI adversarial review fixes (12/12 addressed, cache `v34`)**:
  - Combat Lab exact cache isolation, Slayer per-enemy food/ammo identity maps, centralized thrown-weapon resolution, pre-seeded Slayer override stacks, `food_active` override clearing, prior-loot reward deductions, fallback spell rune classification, gross food telemetry / net food supplier pricing, cached-loot independent reroll test, and retention wording updates.

## Recent findings & open limitations

- Earlier fixes verified across the audit include explicit-sell sibling deduction for shop packs (`bundles.rs`), ordinary combat food-from-loot replenishment (`combat/food.rs`), dungeon completion-chest timing, Slayer ranking/combat supplier supply cost pricing, and activity-clock cache-key exclusions.
- **Open non-blocking limitation**: the game can reject a new loot stack when bank space is exhausted. The calculator currently assumes space for drops. The save decoder skips stack limits and most placeholder details. Check real game behavior and imported bank data before extending the model.
- Two earlier experiments that postponed trap pricing or retained prices across rounds gave no reliable overall speedup and were left out.

## Verification status

- **Final `v0.1.10` / cache `v35` verification**:
  - `cargo clippy --workspace --all-targets -- -D warnings`: passed (0 warnings).
  - `cargo test --offline --release --workspace`: **72 suites, 1,014 passed, 0 failed, 37 ignored**.
  - `cargo test --offline --release -p mi2-sim --features verify-stat-selection --test combat_and_slayer_tests`: **32/32 passed**.
  - `npm run typecheck`: passed (0 errors).
  - `npm test`: **19/19 files, 222/222 tests passed**.
  - `npm run build` + `dist/` check for removed training-history symbols: passed (clean).
- **Historical Round 1 (`v34`) verification**:
  - `cargo clippy --workspace --all-targets -- -D warnings`: passed (0 warnings).
  - `cargo test --offline --release --workspace`: 72 suites, 1,003 passed, 0 failed, 37 ignored.
  - `verify-stat-selection`: `combat_and_slayer_tests` 30/30, `catalog_funded -- combat:: --ignored` 2/2.
  - `seeded_tick_trace_crosses_timer_boundaries`: matched baseline FNV hash `0x881cb166de46f1a3`.
  - `npm run typecheck` and `npm test`: 19/19 files, 219/219 tests passed.
- **Historical pre-review (`v33`) full live & catalog sweep verification** (see [planner checks](2026-12-20-planner-checks.md)):
  - Ignored `MI2_BASE_JSON`, `MI2_ITEM_CATALOG`, and Steam auto-detect tests passed.
  - Funded catalog seeds `42` and `123456789` both delivered `3,630` repeatable sources + `52` finite grants (`0` failures); empty-bank sweeps completed `34` (Lv 1), `410` (Lv 50), `901` (Lv 99); `item_execution.py` validated `1,811` items (`1,792` live, `19` excluded).
  - All 5 ranking reopen variants across 18 skills (`9,743` quotes) passed with `0` mismatches; cross-skill cache reuse matched byte-for-byte.
  - Named 10,000-trial Chicken Sandwich and Bee/100 Honey controls passed.
