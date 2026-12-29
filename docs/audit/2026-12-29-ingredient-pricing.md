# Ingredient pricing, guide speed and regression checks · 29 December 2026

This follows the [earlier guide measurements](2026-12-29-guide-performance.md). The comparison starts with that working tree, including paid supplier XP in Crafting. All runs used fresh synthetic players and the locally installed catalog for Steam build 27559172. The extracted catalog, binaries and individual traces stay outside the repository.

## Finding errors sooner

Several failures needed two individually valid decisions in sequence. A three-part craft can leave a useful remainder. A second ingredient can use that remainder, need the same wallet, or try to buy a pack whose limit the first purchase exhausted. A single-item price can be correct in all three situations while the assembled bill is wrong. Another group of errors only appears at a transition, such as the last bait, the last charge of a bonus, or reopening a price search with a larger time budget.

Run the short check during development from the repository root.

```sh
bash scripts/verify-diff.sh --pricing
```

For a larger check, set `MI2_BASE_JSON` to the authorized local catalog and run

```sh
MI2_PRICE_ALL=1 PROPTEST_RNG_SEED=27559172 bash scripts/verify-diff.sh --pricing --fuzz
```

The short check works with synthetic fixtures alone. The explicit catalog sweep fails if the catalog is missing. The 13 property models default to a fixed seed and shrink failing inputs. The larger run sets 10,000 examples per property (130,000 generated cases total) unless `PROPTEST_CASES` is already set. Save the seed and the reduced input when filing a regression.

* [Pricing checks](../../crates/mi2-sim/src/mastery/supplies/checks.rs) use independent arithmetic for whole lots, output modifiers, linked orders, shared components, co-products, preservation, finite bonus charges and timers, limited packs and overlapping production. They also compare bounded selection against exhaustive selection and test prices with different cache histories.
* The catalog sweep compares 399 distinct ingredient or currency IDs at three quantities under four player and bank configurations. It also orders 31 batches of each of 631 distinct multi-input cost bundles. The cold single-item search forces fresh route selection. The warm search shares prices across orders and tries tight time budgets first. Both paths use the same underlying simulator. Agreement catches caching, state-carryover and budgeting errors but cannot establish every game mechanic independently.
* The sweep covers artisan, Cooking, Firemaking, Herblore, Farming and Grain Mill inputs. Its four profiles have level 1 with no stock, level 25 with stock, level 60 with no stock and level 60 with stock deliberately disabled. They are supplier checks, so a recipe's inputs may be priced even if the finished recipe itself is locked. The general set includes seven targeted items. Of 4,788 single prices, 1,351 were fundable. Of 2,524 combined orders, 350 were fundable. The rest must agree on unavailability.
* Both cold and warm catalog comparisons assert elapsed supply time, bank debits, returned stock, shop purchases, `supplier_charges`, skill XP, journal XP and preparation steps. A separate set of 54 deterministic cases compares finite product bonuses to direct simulation through expiry at two recipe depths.
* [Hunting transitions](../../crates/mi2-sim/tests/hunting_ranking/trap_transitions.rs) check the final trap and bait, auto-swap and failure bonuses. The local game code consumes the last bait before success is evaluated. The previous trap still applies through rewards and the reset of tracking, before the next trap is selected. Selecting a trap clears the active failure bonus while the failure count lasts until success.

## How pricing and simulation changed

The quote reserves all required starting materials first, credits guaranteed spare output once and carries only unspent quantities to later orders. Random extra products do not fund a second recipe. A guaranteed yield bonus counts only for the crafts where it applies. The final charge goes through an actual simulation step. Spent Astrology bonus charges and partial Rare event timers carry across sequential bills so a temporary boost cannot be sampled indefinitely across split orders (e.g., an 80-craft bill with 70 boosted crafts now quotes 260s instead of 240s). GP and Gold Pieces resolve to the player's wallet key. A pack exhausted by a sibling causes a fresh supplier choice. A player who disables starting stock can still spend goods earned on the current route.

Budget cutoffs retain a lower bound, so a later, larger request can finish the search. Cancellation cannot turn into a permanent unavailable price. The combined time limit applies after independent growing time and active work overlap, including schedule rounding. Journal progress keeps fractional XP.

The fastest-source search reuses the winning estimate and prunes alternatives only when a lower bound rules them out. A separate check for impossible starting supplies defers uncertain cases, cycles, overrides and previews to full resolution. Caches retain limited purchases and purchases that can affect access or bonuses. Unrestricted packs with no observable effect no longer create a new price book for every historical purchase count.

Repeated hunting and woodcutting pilots reuse matching random draws and restore the resulting random stream. Paid validation still uses the player's own ledger and trial seed. Guaranteed artisan runs stop at level, stock, time and cancellation boundaries, and batch whole-number XP below 2^53 up to the next level boundary while preserving per-action addition order for fractional XP. A demand-only Thieving check can skip unobserved loot once every attempt is certain to succeed. If risk returns, it replays the original stream before observing any later random outcome.

In [combat](../../crates/mi2-sim/src/combat/cache.rs), internal enemy, dungeon and Slayer trial loops call `get_for_trial` to reuse the session's bracket handle until level-up, equipment, config, target or cache-epoch invalidation, while the public `get_or_populate` still checks externally mutated profile levels and calls `invalidate_snapshots()` to refresh `cached_env_hash` as well. Level-boundary checks (`sample_crosses_level_boundary`) use a single skill lookup against `standard_xp_for_level(level + 1)`, and `pay_prayer_points` updates `MelvorBase:PrayerPoints` in place without allocating a currency ID string per attack.

The observed cases also ruled out two tempting changes. Retaining more inventory price books increased memory for a small timing gain. Pooling combat result buffers failed to improve repeated timings. Neither experiment is enabled.

## From a quote to a guide

* [Hunting validation](../../crates/mi2-sim/src/planner/guide/validate.rs) prices the trap and bait together for the next hunting session. It ranks setups by XP per hour including preparation. This matters when the player has already earned some supplies or when an ingredient has no price in the current linear program. It keeps the existing candidate count and stable ordering for ties. The guide names the trap and bait actually funded.
* The same replay code checks whether a fight for Bones still serves a purpose once Prayer reaches its goal. It keeps fights needed for other items, sales, currency or XP. Reapplying a combat preset during resupply can no longer reopen completed Prayer spending. Ordinary food pilots allow up to twelve hours to observe demand. A long fight is divided into equal orders of at most 720 hours so each order can actually be priced within the simulator's limit. Later windows can use drops from earlier ones.
* The [ledger](../../crates/mi2-sim/src/planner/ledger.rs) shares successfully completed safety checks only for the same supplier plan and seed in the same request. Workers retry outstanding checks locally, preserve rejection order and never wait on each other. In one diagnostic run, 815 of 2,014 checks repeated earlier work.
* A [recipe history requirement](../../crates/mi2-sim/src/planner/search/access.rs) can need a specific number of past crafts. Already owning the product does not count. If the usual ingredient pilot cannot start, the planner can earn the ingredients first and then check the remaining craft count again. With Woodcutting and Thieving excluded, three test seeds each start with 99 snares owned and two crafts credited, and earn the missing three crafts.

The [guide fuzzer](../../crates/mi2-sim/examples/guide_fuzz.rs) prints the seed and reproduction command for a stall. Add `--check-blocks` to retry restricted stalls from the same starting state with the sampled exclusions lifted. Failure of that control is an error. Success identifies a case worth inspecting for an alternate supplier. It cannot prove no restricted solution exists.

```sh
cargo run --offline --locked --profile prof -p mi2-sim --example guide_fuzz -- \
  --seed 15954173786 --cases 1 --max-skills 2 --check-blocks --verbose
cargo run --offline --locked --profile prof -p mi2-sim --example guide_fuzz -- \
  --seed 13292440074 --cases 1 --max-skills 3 --check-blocks --verbose
```

The first guide now succeeds with Woodcutting excluded. In the second, Cooking and Hunting are excluded. The route requires ten Shrimp earned by Cooking. Lifting those exclusions completes all 16 control replays. A third control (`--seed 10645302248 --cases 1 --max-skills 2`) previously failed with a lethal hit during Prayer/Beastcrafting and now completes 1/1 at 8,054.414 modeled hours. When the beam search hits its wall-clock cap, [guide reporting](../../crates/mi2-sim/src/planner/guide/mod.rs) now distinguishes remaining Stage 2 paid-upgrade capacity (`0` vs `>0`) and candidate count (`0` vs `>0`) so disabled paid upgrades accurately report unchecked free setup changes and deficit fixes. Bonfires remain disabled.

## Final paired benchmarks

Paired timings ran on an idle Ryzen 5 9600X server with three Rayon workers per process pinned to disjoint physical cores (`0,1,2` for baseline `v8` vs `3,4,5` for final `v50`, both compiled with `--profile prof`). Elapsed seconds include catalog loading; CPU seconds sum user and system time across threads. Modeled play hours are simulated in-game time and are separated from wall/CPU time.

### Unchanged routes (pure simulator speedups)

All ten guides below produced identical JSON or verbose output after removing only elapsed-time fields (`elapsed_ms`, `elapsed_secs`, and per-stage timestamps).

| Fresh / synthetic request | Elapsed before → after (s) | Wall change | CPU before → after (s) | CPU change | Modeled hours | Validation |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Midgame Hunting 43–57 (`seed 2681994941`) | 182.929 → 25.048 | -86.3% | 398.792 → 47.448 | -88.1% | 11.912 | 16/16 |
| Quick Beastcrafting (`--no-upgrades`) | 29.014 → 5.456 | -81.2% | 82.155 → 13.762 | -83.2% | 539.59 | 1/1 |
| Quick Hunting 80 (`--no-upgrades`) | 34.893 → 11.117 | -68.1% | 103.359 → 26.670 | -74.2% | 387.57 | 1/1 |
| Quick Crafting + C20 & S18 (control) | 16.676 → 8.997 | -46.0% | 46.630 → 23.407 | -49.8% | 26.36 | 1/1 |
| Deep Crafting (`--max-upgrades=4`) | 45.478 → 25.706 | -43.5% | 131.424 → 71.419 | -45.7% | 25.75 | 16/16 |
| Quick Crafting (`--max-upgrades=4`) | 6.681 → 3.968 | -40.6% | 15.842 → 8.381 | -47.1% | 25.23 | 1/1 |
| Quick Herblore (`--no-upgrades`) | 13.892 → 9.848 | -29.1% | 31.047 → 24.382 | -21.5% | 13,363.28 | 1/1 |
| Quick Cooking (`--no-upgrades`) | 0.892 → 0.787 | -11.8% | 1.748 → 1.465 | -16.2% | 501.18 | 1/1 |
| Quick Runecrafting (`--no-upgrades`) | 0.835 → 0.740 | -11.4% | 1.500 → 1.213 | -19.1% | 55.78 | 1/1 |
| Quick Firemaking (`--no-upgrades`) | 0.399 → 0.398 | -0.3% | 0.433 → 0.427 | -1.4% | 9.44 | 1/1 |

### Changed route (separated from pure speedups)

| Synthetic request | Elapsed before → after (s) | Wall change | CPU before → after (s) | CPU change | Modeled hours before → after | Steps before → after | Validation |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Defence 61–97 & Hunting 11–99 (`seed 5329132767`) | 122.135 → 50.635 | -58.5% | 321.386 → 124.711 | -61.2% | 3,185.924 → 2,130.280 | 657 → 47 | 1/1 |

The stress route switched to an accessible trapless Swamp Snake progression once qualified (avoiding a long trap/bait detour) and removed the phantom `Seed Bait` label on Greentail Bird when no bait was stocked or consumed. This is one seeded replay and does not establish global optimality.

### Combat cache microbenchmark

On a genuinely cacheable synthetic fixture (ABBA pinned-core medians across three seeds, comparing pre-combat-cache `v48` vs `v49`), all 15 outcomes and post-trial RNG states matched identically:

| Synthetic combat trial | `v48` median (ms) | `v49` median (ms) | Delta | Bootstrapped / Direct | Notes |
| --- | ---: | ---: | ---: | ---: | --- |
| Enemy dynamic (100k kills, lv 80 → 87) | 65.73 | 54.37 | -17.3% | 31,088 / 68,912 | Crosses HP & Attack level-ups |
| Enemy dynamic + Prayer (100k kills) | 85.11 | 68.66 | -19.3% | 31,088 / 68,912 | 169,230 prayer pts debited |
| Enemy multi-level-up (50k kills, lv 20 → 73) | 45.08 | 39.90 | -11.5% | 79 / 49,921 | 53 consecutive level-ups |
| Dungeon dynamic + Prayer (50k clears) | 74.43 | 63.42 | -14.8% | 15,543 / 34,457 | 169,446 prayer pts debited |

In the isolated unit benchmark `test_micro_bracket_cache_matches_direct_tick_distribution`, cached execution measured 12.1× faster than direct 60 Hz simulation (`426 µs` vs `5.15 ms`, `0.88%` kill-rate error, `0.00%` food-rate error).

## Final verification and limitations

All checks ran offline on Steam build 27559172 with `--profile prof` and fresh synthetic profiles (no personal saves or live Steam sync):

* Formatting (`cargo fmt --all -- --check`), whitespace (`git diff --check`), shell syntax (`bash -n scripts/verify-diff.sh`), and workspace Clippy (`cargo clippy --offline --locked --profile prof --workspace --all-targets -- -D warnings`): passed with 0 warnings.
* Main Rust suite (`mi2-sim`, `mi2-data`, `mi2-save`): **2,003 passed**, 0 failed, 42 ignored, 5 personal-save tests skipped.
* Authorized local catalog checks: **25 passed**, 0 failed.
* Live DLL formula oracle: **34 suites passed**, 0 failed (known separate exception: all-zero resistance returns `NaN` in the DLL and is clamped to `0` in the simulator).
* Standalone pricing sweep (`MI2_PRICE_ALL=1 PROPTEST_RNG_SEED=27559172 bash scripts/verify-diff.sh --pricing --fuzz`): **77 passed**, 0 failed (13 property models × 10,000 cases, 4,788 single-item prices with 1,351 fundable, 2,524 multi-ingredient orders with 350 fundable).
* Desktop IPC suite (`mi2-tauri`, `--skip live_steam`): **18 passed**, 0 failed.
* Randomized guide fuzz suites (`--seed 20261229 --cases 18 --max-skills 3` and `--seed 27559172 --cases 12 --max-skills 2`): **29/30 passed**, 0 invariant failures, 0 unexcluded stalls; only `seed 13292440074` blocked on the Cooking/Hunting exclusion (16/16 unrestricted).

**Assumptions and limitations:** Cold and warm pricing comparisons share the same underlying skill simulator, so agreement detects caching, state-carryover and budgeting errors rather than proving full live-game parity independently. Paired guide benchmarks are single-pair observations on one machine and can vary across hardware and requests; a shorter route on one seed does not establish global optimality. Unavailable in-game mechanics (such as bonfires) remain excluded, and UI tests (314 passing in the prior pass) were not rerun because this round touched Rust simulation, tests and documentation only.
