# Guide performance and replay checks · 29 December 2026

This pass uses Steam build 27559172 and synthetic profiles on Linux. The baseline already contains the [earlier fixes](2026-12-29-simulator-fixes.md) in the same working tree. The comparison isolates the follow-up work. No personal saves, extracted assets or catalog files are required in the repository.

## Measured guide runs

Each row compares two fresh processes started together with six Rayon workers apiece on separate sets of physical cores. The machine was shared with other tests. Wall time includes loading the catalog. CPU time sums work across threads. A single pair is useful for spotting large changes but gives little evidence about small differences. Neither build changes its trial counts for this comparison.

| Fresh request | Wall seconds before | Wall seconds after | CPU seconds before | CPU seconds after | Modeled hours before | Modeled hours after | Completed after |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Quick Beastcrafting | 39.63 | 22.34 | 191.48 | 111.77 | 539.59 | 539.59 | 1/1 |
| Quick Herblore | 33.03 | 25.59 | 105.58 | 61.25 | 13,363.28 | 13,363.28 | 1/1 |
| Quick Hunting 80 | 44.04 | 34.91 | 202.44 | 157.41 | 387.57 | 387.57 | 1/1 |
| Quick Defence | 75.97 | 68.37 | 434.27 | 388.27 | 1,623.37 | 1,623.37 | 1/1 |
| Deep Runecrafting | 10.31 | 10.55 | 43.82 | 45.52 | 54.43 | 54.43 | 16/16 |
| Quick Crafting | 9.53 | 9.09 | 34.56 | 31.62 | 34.24 | 34.88 | 1/1 |

Across a separate eight-guide run the complete JSON matched for Beastcrafting, Herblore, Hunting, Defence, Cooking and Runecrafting after removing only elapsed time. The two Crafting runs changed. Deep Crafting improved from 34.84 to 32.77 modeled hours with all 16 replays complete. The single Quick Crafting replay increased from 34.24 to 34.88 hours. A smaller order changed which resources the next tasks needed. The extra training stop does not guarantee a faster route on every seed.

## Mechanics and decisions

- **Procurement.** A trap can use a material from the same hunt. A supplier rejected on that branch may be legal elsewhere. The [chain solver](../../crates/mi2-sim/src/chain.rs) now shares these constrained prices only between setups for the same animal and source on the same dependency path. Order size, bank use and the set of priced supplies must remain compatible. Overrides still receive full paths. Avoiding repeated misses can leave more of the existing 4,096-miss allowance for other branches.
- **Hunting.** Common animal, location, bait and first-attempt goals reuse catch counters. Species and combined filters still use the detailed table. On the installed catalog, 80 seeds across five cases produced identical outcomes and final random-generator states. The median 12,000-catch microbenchmark with five overlapping goals went from about 48 to 4.5 ms. This measures the skill loop alone. During [order calibration](../../crates/mi2-sim/src/planner/supplies.rs) the finite replay can also supply the uncensored demand when the only equipment is a self-supplied trap with optional bait and all stacks stay positive. At depletion, auto-swap, or more complex loadouts, the two simulations remain separate.
- **Combat.** Reuse hit and resistance calculations only while both stat snapshots match. Pre-hit effects, damage-type changes and kit switches still take effect. Classify drops once per session and bypass empty trigger checks. The cached encounter path falls back to actual fight order when a physical stack might empty before loot arrives. An equipped quantity override can exceed the physical bank stack. A placeholder still reserves its slot.
- **Grain Mill.** Ten Flour cycles produce 500 Flour. Expiring Marigold just after three cycles gives 20.6 Farming XP, down from 22. Bulk estimation and individual completions now honor expiry. An expiry exactly on the reward tick follows the existing Farming convention. That tie has no independent live-game verification.
- **Ranching.** Price available feed and finite treats separately. Charge for expanding an existing pen and measure how many animals the upgrade actually adds. A two-cow pen and a three-cow pen support five cows. The guide had priced both at the larger capacity. The 74–98 regression (seed `45145669302`, maximum three skills) went from about 294,277 to 107,870 modeled hours with 16/16 completions. The new result includes upkeep and two paid upgrades. Repeated per-tick XP records are unnecessary for a single category.
- **Crafting.** The [funded planner](../../crates/mi2-sim/src/planner/mastery.rs) uses predicted same-skill preparation XP to split a long training order once. It pays the first bill, reads actual XP and leftovers, then funds the original level goal. The estimate grants no free XP. Repricing every intermediate recipe unlock proved much slower in testing. The former Deep route cut 3,410 Topaz before making 2,598 rings. Some surplus went into later amulets. The revised route makes two smaller purchases before level 47. A separate Quick request explicitly targeting Crafting 20 and Smithing 18 along with the rank took 28.43 modeled hours. This remains a useful search counterexample, with different goals and one replay.
- **Steam sync.** Equal gameplay inputs preserve the pending Guide, specific goal and Mastery Rush requests. Changed catalog data or gameplay inputs still invalidate estimates. Pinned guides include per-animal Hunting and per-enemy combat settings and Slayer policies. Partial scheduled mastery results identify how many replays completed and which runs contribute to the average.

## Reproduction

Use the same installed build for each run. Keep `--fresh` on every benchmark. Omitting it can select a local save. For the two Deep cases omit `--fast`. Beastcrafting, Herblore, Defence and Runecrafting use their Apprentice ranks and `--no-upgrades`. Hunting uses a level goal. Crafting and Cooking allow four optional changes and ten hours of setup.

```sh
cargo build --locked --offline --profile prof -p mi2-sim --example guide_bench --example guide_fuzz
export RAYON_NUM_THREADS=6
target/prof/examples/guide_bench --fresh --fast --rank=Beastcrafting:ApprenticeBeastcrafter --no-upgrades
target/prof/examples/guide_bench --fresh --fast --no-upgrades Hunting:80
target/prof/examples/guide_bench --fresh --rank=Crafting:ApprenticeCrafter --max-upgrades=4 --setup-hours=10
target/prof/examples/guide_fuzz --cases 1 --seed 45145669302 --max-skills 3 --verbose
target/prof/examples/guide_fuzz --cases 18 --seed 20261229 --max-skills 3 --no-fail-fast
```

The verbose fuzz output reports modeled, active and passive hours separately. Active and passive work can overlap. The step list represents one replay, while the headline duration averages completed replays.

## Verification on the original PC

- Rust passed 1,943 library and integration tests in the data, save and simulation crates. The run filtered out five personal-save checks. Of the 41 ignored tests, 24 extra installed-catalog tests and the separate game DLL oracle passed. The oracle matched 3,649 cases across 34 formulas and tables. An all-zero resistance input returns NaN in the DLL and is clamped to zero in the simulator, outside these comparisons.
- The 18 desktop IPC tests passed with the Steam sync test filtered out. The frontend passed 314 tests, type checking and the production build. The Vite bundle-size warning remains. Formatting, diff checks and workspace Clippy with warnings denied passed.
- The randomized sweep ran each seed separately. Of 18 profiles, 17 completed, with no invariant failure or unexplained unrestricted stall. Seed `13292440074` prohibited Cooking and Hunting. Lifting the Hunting restriction alone left 0/16 completions. Allowing Cooking instead gave 16/16 completions. Combat access requires 10 Shrimp earned by cooking. Stock alone does not count.
- The combined Defence 61–97 and Hunting 11–99 request (seed `5329132767`) completed but took 253 seconds while competing with builds and other tests. It is a useful stress case for further profiling. The runs do not establish live-save parity or a globally optimal route.

## Server follow-up · 29 December

The transferred checkout matched the PC's base commit `9a0b5bca` and SHA-256 manifest for 94 tracked changes and four new files before this pass. The server comparison starts at that transferred state, including the earlier changes above. Both binaries used the same server catalog of 25 skills and 1,792 items. Its SHA-256 starts with `a4bf5dec9432f133`. The server has no Steam manifest confirming the PC build number.

### Apprentice Crafter

| Fresh request | Modeled hours before → after | Switches before → after | Wall seconds before → after | CPU seconds before → after | Completed in each |
| --- | ---: | ---: | ---: | ---: | ---: |
| Quick rank | 34.88 → 25.23 | 46 → 63 | 7.64 → 10.52 | 19.60 → 25.91 | 1/1 |
| Deep rank | 32.77 → 25.75 | 38 → 62 | 47.62 → 72.49 | 137.41 → 206.76 | 16/16 |
| Quick rank plus explicit Crafting 20 and Smithing 18 | 28.43 → 26.36 | 54 → 52 | 23.68 → 25.36 | 67.12 → 70.83 | 1/1 |

All three pairs allowed four optional changes and ten hours of setup. The last row requests two extra goals and serves as a separate control. The Deep rank's 10th–90th percentile range moved from 32.15–34.61 to 25.20–27.33 modeled hours. The shorter game route takes more switches and more computation. Each timing pair ran once on the same Ryzen 5 9600X server with three Rayon workers per process, pinned to separate physical cores. Times include loading the catalog. CPU totals combine user and system time.

- **Training XP.** The original Quick order prepared 2,819 Topaz and used 2,739 before the projected level. The [bill](../../crates/mi2-sim/src/mastery/supplies.rs) now retains the unrounded active XP per ingredient. The [funded route](../../crates/mi2-sim/src/planner/mastery.rs) estimates combined XP from crafting the ingredient and assembling the product. Banked ingredients receive only assembly credit. When several suppliers train the same skill or a nested producer contributes XP, the existing split order remains available.
- **Recipe unlocks.** A setup-enabled single-rank guide can compare one earlier stop when a pilot reaches a self-supplied level order. The planner checks the recipe's other requirements at the prospective level and runs the usual guild milestone check after the paid batch. The new Quick replay made 37 Silver Topaz Rings and switched to amulets when their recipe opened. The checkpoint came from the catalog and the replay paid for the training. The original policy still competes. Quick kept one common pilot per policy and Deep kept three, so the comparison counts increased from two to three and from six to nine. The independent validation seeds remain separate.
- **Item value.** Cutting Topaz earns 29 GP of guild item value and a Silver Topaz Amulet earns 226 GP. In an intermediate Quick run, the planner prepared enough material for 994 amulets and made 867. The revised order paid for 881 cuts, 1,762 Silver Bars and 881 amulets. The smaller preparation itself earned less progress, so 14 extra amulets were needed. The formula estimates demand for an unrestricted value goal with a single guaranteed output and one direct same-skill supplier. The ledger credits actual products and recalibrates from the remaining counter. No sale or spendable GP is assumed.
- **Geodes.** To cover 250 Stone, an earlier Quick route mined 1,593 Adamantite Ore for more geodes after the 24 banked packs fell short. The guide now charges every pack opened, including misses, keeps bonus drops, and prices the outstanding Stone from the updated bank. If a nearby source needs unlocking, compare the bank against the original target so partial drops count once. Explicit source choices are respected.

### Defence and Hunting

The stress request trains Defence 61–97 and Hunting 11–99. In an exploratory CPU profile, 52.5% of 56,062 samples included Woodcutting. The planner was repeatedly pricing seeds for potential crops through Bird Nests from Normal Trees. These were candidate supply costs, even when the winning guide never requested the trees.

The [Woodcutting loop](../../crates/mi2-sim/src/skills/gathering.rs) specializes fixed-damage trees with a single per-hit drop and no relevant timers, triggers, overgrowth or bonus damage. It still rolls each hit, stops mid-tree when appropriate, settles a final cut, and rechecks modifiers on level-up. A differential regression compares full outcomes and final random states for 216 synthetic cases. Across five seeds per installed-catalog order, the median time for 80,000 Bird Nests went from 154.54 to 89.42 ms, for 1,000 Oak Tree Seeds from 19.41 to 11.91 ms and for 1,397,601 Flax from 33.29 to 28.53 ms. All 15 outcomes and random states matched. The [combat planner](../../crates/mi2-sim/src/planner/guide/validate/combat_training.rs) also shares supply prices within a milestone while keeping inventories and paid draws separate. Guide combat steps now include actual player attack counts.

The final paired stress run took 186.424 → 148.188 elapsed seconds (20.5% less) and 486.637 → 386.014 CPU seconds (20.7% less). The 657 printed steps, costs, XP and all other verbose output matched after removing the elapsed-time fields. Both completed 1/1 at 3,185.924 modeled hours with no warnings or invariant failures. The printed readout does not expose every internal field. A single timing pair cannot predict speedups for other routes.

### Reproducing the server cases

Build the examples as above. Replace the binary directory if Cargo uses a shared target directory.

```sh
export RAYON_NUM_THREADS=3
examples="${CARGO_TARGET_DIR:-target}/prof/examples"
"$examples/guide_bench" --fresh --fast --rank=Crafting:ApprenticeCrafter --max-upgrades=4 --setup-hours=10
"$examples/guide_bench" --fresh --rank=Crafting:ApprenticeCrafter --max-upgrades=4 --setup-hours=10
"$examples/guide_bench" --fresh --fast --rank=Crafting:ApprenticeCrafter --max-upgrades=4 --setup-hours=10 Crafting:20 Smithing:18
"$examples/guide_fuzz" --seed 5329132767 --cases 1 --max-skills 3 --verbose
```

### Server verification

- The final standalone run passed 1,948 Rust tests across `mi2-sim`, `mi2-data` and `mi2-save`. Five personal-save tests were filtered out. Of the 42 ignored cases, 25 additional catalog checks were selected and passed, including the new funded Crafting guide and five existing fresh mastery campaigns. No personal saves were opened. The existing checks for unavailable bonfires and Cooking-earned Shrimp passed.
- A concurrent run missed the combat cache's 5× timing threshold at 4.23× while Clippy and other suites were active. Kill-rate error was 0.88% and food-rate error was zero. The same test measured 10.0–10.3× across five isolated runs and passed in the final complete rerun. The assertion is unchanged.
- The installed game DLL matched 3,649 vectors across 34 suites. The all-zero resistance case still returns a nonfinite result in the DLL and zero in the simulator, outside the compared vectors. This check does not establish parity for a full route.
- All 18 desktop IPC tests passed with live Steam sync filtered out. All 314 UI tests, type checking, the production build, workspace Clippy with warnings denied, formatting and diff checks passed. Vite still warns about bundle size. GTK, WebKit and the .NET SDK were supplied from temporary directories on this server.

## Follow-up on supplier searches and repeated actions

The baseline here is the **previous server result** above, with the Crafting training changes and the first Woodcutting optimization already applied. All comparisons use synthetic players. In the initial CPU samples, quoting input orders accounted for 71.8% of Quick Crafting and 70.5% of Deep Crafting. Those percentages include work in the called functions.

- [Source filtering](../../crates/mi2-data/src/acquisition.rs) now stops as soon as a required group fails. It builds detailed lock explanations for previews and prerequisite planning only. [Requirement checks](../../crates/mi2-data/src/requirements.rs) use the same AND and OR grouping. The regression suite checks 1,365 combinations of group boundaries and truth values. It also compares all item and currency sources with the unlocked subset of the detailed preview at three progression stages.
- The [chain planner](../../crates/mi2-sim/src/chain.rs) reuses the eligible sources it already found for an order. Path overrides, inventory, finite demand and cycles still affect each decision. A locked supplier in [guide completion](../../crates/mi2-sim/src/planner/guide/validate.rs) can reuse the trial's estimates. Each attempt still has its own spending and inventory. Mastery rate checks reject unrelated recipes before reading the other goal filters.
- [Recipe simulation](../../crates/mi2-sim/src/skills/artisan.rs) calculates how many payments current stock covers when costs are stable. It checks availability before every step. Preservation needs a full bundle in hand and consumes no payment. A modifier change settles the previous costs and refreshes the limit. The simulator keeps per-step accounting for finite stock when triggers, timers, bank space or live totals need it. The [regression](../../crates/mi2-sim/tests/audit_hardening_core.rs) compares full outcomes and final random states for 160 combinations of stock, time or depletion stops and seeds, including a level-gated cost change.
- For simple trees with a single random drop per hit, [Woodcutting](../../crates/mi2-sim/src/skills/gathering.rs) groups bookkeeping up to the next possible interruption. It still draws once per hit and adds XP in the original order. The comparison with individual hits now covers 540 cases plus a cancellation after a modifier refresh.

### Skill trials with finite inputs

A temporary driver linked against each optimized simulation library. It used fresh level 99 synthetic profiles with the existing [earned skill access fixture](../../crates/mi2-sim/tests/support/skill_access.rs), empty loadouts, dynamic progression and ingredient enforcement. Unlock checks stayed enabled. Each timed recipe started with enough ingredients for 300,000 payments and stopped at 250,000 actions. The times below average two five-seed medians per build on one pinned core, in baseline, updated, updated, baseline order. Only the trial was timed. The two extra checks per recipe used 13 bundles or a 59.99 second time limit. All 35 complete outcomes and final random states matched.

| Skill and recipe | Before (ms) | After (ms) |
| --- | ---: | ---: |
| Smithing · Adamant2HSword | 37.16 | 8.42 |
| Crafting · BasicButterflyKit | 14.50 | 2.10 |
| Cooking · ApplePancake | 15.33 | 2.86 |
| Herblore · AgilityPotionP1A | 12.26 | 2.42 |
| Firemaking · AdamantLanternLit | 4.91 | 1.76 |

The level 10 Woodcutting check used the same five seeds with two replicas per process. The 80,000 Bird Nest order took 88.91 → 49.67 ms, 1,000 Oak Tree Seeds took 11.39 → 11.21 ms, and 1,397,601 Flax took 28.31 → 28.24 ms. All 15 outcomes and final random states matched. The small differences on Oak and Flax are within normal timing variation. Most of the savings applied to per-hit orders on Normal Trees.

### Paired guide runs

The [server commands](#reproducing-the-server-cases) above ran after all builds and tests finished, with three Rayon workers per process. Each baseline and updated pair started side by side on disjoint physical cores. Times include the catalog load. CPU seconds sum user and system time. These are single pairs, so the magnitude can vary with the machine and request.

| Request | Elapsed before (s) | Elapsed after (s) | CPU before (s) | CPU after (s) | Modeled hours in both | Comparisons | Validation |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Quick Crafting | 10.596 | 7.079 | 26.173 | 16.434 | 25.23 | 3 | 1/1 |
| Deep Crafting | 74.568 | 48.876 | 216.042 | 138.890 | 25.75 | 9 | 16/16 |
| Quick Crafting with Crafting 20 and Smithing 18 | 25.788 | 18.396 | 72.218 | 49.074 | 26.36 | 12 | 1/1 |
| Defence 61–97 and Hunting 11–99 | 174.095 | 126.945 | 375.280 | 331.274 | 3,185.924 | Unreported | 1/1 |

All seven guide JSON comparisons matched after removing only `elapsed_ms` and `elapsed_secs`. They include the three Crafting rows and separate Quick runs with `--fresh --fast --no-upgrades` for Apprentice Chef, Firekeeper, Herbalist and Runecrafter. Those four ran during other work, so only the report comparisons are used. The stress case matched all 657 printed steps and the rest of the verbose output apart from elapsed time. It exposed no warnings or invariant failures. Its text output omits some internal fields.

The final stress pair saved 27.1% elapsed and 11.7% CPU time. The baseline averaged 2.16 cores and the updated build 2.61 during that run. An earlier pair before the stock and goal-filter edits took 151.124 → 127.615 seconds and 389.934 → 335.849 CPU seconds. That pair overlapped compilation near the end. Elapsed savings are sensitive to parallelism. The two comparisons do not isolate the effect of the last edits.

A separate profile of the final Quick Crafting run still placed 64.8% of 1,593 CPU samples inside input-order pricing, including all nested work. It remains the largest measured cost. The full report again matched the original baseline apart from time.

### Follow-up verification

The main Rust run passed 1,952 tests with 42 ignored and five personal-save tests excluded. All 25 selected catalog checks and 18 desktop IPC tests passed with live Steam sync excluded. The DLL check matched 3,649 vectors in 34 suites, with the same separate nonfinite resistance exception described above. Workspace Clippy with warnings denied, formatting and diff checks passed. This follow-up changed Rust code and tests only, so the UI checks are from the previous server pass.
