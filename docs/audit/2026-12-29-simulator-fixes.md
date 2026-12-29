# Simulator fixes and checks · 29 December 2026

Implementation log for the audit of v0.1.26 at `9a0b5bca`. The measurements use the installed Steam build 27559172, its English catalog and synthetic players. No saved characters, extracted assets or game data are part of these fixtures. Elapsed seconds measure computer time. Route hours are simulations.

## What the measurements show

All 25 separate Quick Apprentice requests with optional upgrades disabled completed one replay each. The sum of the 25 process times fell from 319.31 to 241.61 seconds and the sum of their CPU times fell from 1,642.87 to 1,189.08 seconds. Median elapsed time went from 1.52 to 1.63 seconds. Jobs were timed once per condition on a shared PC with varying load. The new sweep overlapped the randomized tests. These are observations of individual requests, not an all-account timing or a confidence interval.

| Fresh guide | Workers | Optional setup | Original seconds | Updated seconds | Updated completion |
| --- | ---: | --- | ---: | ---: | ---: |
| Quick Crafting | 6 | 4 changes, 10 h | 24.05 | 5.09 | 1/1 |
| Quick Runecrafting | 6 | 4 changes, 10 h | 12.90 | 4.24 | 1/1 |
| Quick Cooking | 6 | 4 changes, 10 h | 35.88 | 18.35 | 1/1 |
| Quick Defence | 6 | Off | 138.41 | 76.50 | 1/1 |
| Quick Herblore | 6 | Off | 23.23 | 30.76 | 1/1 |
| Deep Crafting | 5 | 4 changes, 10 h | 56.70 | 32.95 | 16/16 |
| Deep Runecrafting | 6 | Off | 7.66 | 5.21 | 16/16 |

Herblore took 23.78 seconds on a separate rerun. Its large chain of supply orders remains expensive. Quick Defence still spends over a minute simulating the low-damage route when optional training is disabled. Quick uses fewer comparisons for a single rank with optional setup, which contributes to its speed. Deep Crafting retained six comparison runs and 16 independent validation replays.

### Route quality and feasibility

- **Crafting** now opens Smithing 10 and 18 before committing to a long Bowstring order. The Deep rank-only route with four optional changes and ten setup hours dropped from 53.79 to 34.84 modeled hours. The audit's separate Smithing 20 plus Crafting request took 30.09 hours. This is still a useful counterexample to global optimality.
- **Defence** with two optional changes and ten setup hours selected an Iron 2H Sword and Strength 30. The Quick result was 66.58 modeled hours including 7.83 hours of setup. With upgrades off it was 1,623.37 hours. These are different allowed actions, each with one completed replay.
- **Runecrafting** with upgrades off completed 16/16 Deep guide replays, up from 15/16. In the independent, funded standalone planner, fresh Runecrafting, Thieving, Farming, Astrology and Hunting each completed 5/5 Quick and 24/24 Deep checks. A snapshot Mastery Rush can still report an inaccessible method before the paid route opens it.
- **Parallel crops** for Veggie Bait took 2.5 modeled preparation hours with both ingredients missing. Starting with Lettuce, Penril Herb or both gave 2, 2.5 or 0 hours respectively. Concurrent plots must be available and paid for.
- **Randomized guides** used the 18 seeds starting at 20261229 with increment 2654435769 and up to three targets. Seventeen completed all requested goals, with no invariant failures or unrestricted stalls. The remaining case, seed 13292440074, excluded Cooking and Hunting. Runecrafting and Slayer need combat access, and this profile has 0/10 Shrimp earned through Cooking. Even 1,000 Shrimp in the bank do not fulfill that history requirement. Allowing Cooking alone produced 16/16 completions. The harness now prints `BLOCK` separately for incomplete cases with exclusions. That classification alone does not prove the exclusions caused a stall.
- **Long requests** still vary substantially. The mixed Defence 11–20 and Magic 60–98 guide finished in 39.54 seconds on five workers during tuning, with six comparisons and 16/16 replays. The original run had not finished its first case by the 380-second cutoff. The restricted Defence 61–97 and Hunting 11–99 case took 187 seconds under concurrent load. The restricted Ranching 74–98 case now finishes 16/16 replays after previously hitting a fixed loop limit. A single starter pasture can still produce a very long modeled route.

## Implementation and boundaries

The audit IDs include overlapping symptoms, measurements and deliberate tradeoffs. This log distinguishes repaired behavior from remaining limits.

| Audit area | Implementation | Remaining boundary |
| --- | --- | --- |
| M01–M10, route choice | [Supplier and melee preparation](../../crates/mi2-sim/src/planner/mastery/support.rs) considers future production, gear and training. Paid routes check unlocks, food reserves, uncertain Thieving transitions, Hunting progress, rare events and concurrent plots. | Search considers a bounded set of orders and upgrades. The recipe horizon, supply price estimates and guaranteed leftovers can miss better combinations. |
| T01–T13, performance | [Combat sizing](../../crates/mi2-sim/src/planner/mastery/fight.rs) reuses identical fixed-seed checks within a job. [Skill stops](../../crates/mi2-sim/src/skills/mod.rs) resolve stable predicates once. Single-product Artisan value goals use rounded-up quantities. Alternative rewards retain the general evaluator. | Search and preparation still cost time on each distinct profile. Long non-Slayer level training estimates supply quantities from shorter samples. Each paid fight still simulates actual consumption, drops, XP and deaths. Estimates can overstock or run short. |
| V01–V06, validation | [Guide comparisons](../../crates/mi2-sim/src/planner/guide/validate/mastery.rs) use common pilot seeds and independent holdouts. The switch tradeoff is anchored to the fastest equally complete candidate. Reports include failed attempts, label incomplete ETAs and select a representative replay for steps and kits. | Quick uses one holdout. Deep guides use 4, 8 or 16 per strategy, depending on goal count. A mean over completed replays can differ from the displayed example. Small samples do not establish rare-event safety. |
| Q01–Q02, quests | [Quest planning](../../crates/mi2-sim/src/quests.rs) flags unpriced preparation and uses paired measurements. | Quest times remain estimates. |
| C01–C15 and X01, combat | [Combat](../../crates/mi2-sim/src/combat) and the Lab check locks, Auto Slayer, partial tasks, initial HP, bank capacity, offline windows, resource and fee accounting, and missing telemetry. [Slayer policy comparisons](../../src/features/combat/slayerPolicies.ts) are opt-in. | Limited candidate screening and finite trials do not exhaust every kit and policy. Unavailable mechanics such as bonfires stay excluded. |
| S01–S13, skills | [Skill state regressions](../../crates/mi2-sim/tests/skill_state_regressions.rs) cover split injuries, capacity, rare-event expiry, counters, Hunting, Farming automation and saved mill progress. The ledger ages flowers during concurrent work and waits. | A partial Hunting track or survey, unrelated background mill production and modifier changes during a mill batch are not fully modeled. The default bank-full behavior is to stop unless overridden. |
| W01–W04, funding | The ledger reserves ingredients, sells newly produced surplus where allowed, stages purchases and can earn mandatory sale history even with optional surplus off. | Funding is path-dependent. A feasible plan can still miss a cheaper ordering. |
| R01–R08, rankings | [Ranking evaluation](../../crates/mi2-sim/src/runner.rs) retains a better owned baseline, labels time caps, checks sources, aligns ROI settings and separates continuous resupply from actual AFK check-ins. | Short combat screens remain distinct from longer checks. |
| UI01–UI20, app | [Guide progress](../../src/lib/guideSync.ts), catalog identity, stale results, preview pinning, refresh failures, result keys and background work were revised. New automatic chain runs default to 2,000 trials. Saved choices take precedence. The default Combat Lab depth remains 1,000 trials. | Progress inferred from XP and stock is approximate. Some jobs lack fine-grained milestones. Cache persistence still serializes whole buckets. |

## Reproducing the checks

Use a local installation or set `MI2_BASE_JSON` to the extracted catalog with the matching localization file beside it. Always pass `--fresh` for synthetic benchmark profiles. The randomized harness generates its own profiles by default.

```sh
cargo build --offline --locked --profile prof -p mi2-sim --example guide_bench --example guide_fuzz
RAYON_NUM_THREADS=5 target/prof/examples/guide_bench --fresh --rank=Crafting:ApprenticeCrafter --max-upgrades=4 --setup-hours=10
RAYON_NUM_THREADS=6 target/prof/examples/guide_bench --fresh --fast --rank=Defence:ApprenticeGuard --no-upgrades
RAYON_NUM_THREADS=6 target/prof/examples/guide_bench --fresh --rank=Runecrafting:ApprenticeRunecrafter --no-upgrades
RAYON_NUM_THREADS=9 target/prof/examples/guide_fuzz --cases 18 --max-skills 3 --seed 20261229 --no-fail-fast
cargo test --offline --locked --profile prof -p mi2-sim --lib fresh_mastery_replays_pay_for_prerequisites_and_finish -- --ignored
```

The randomized retest ran individual seeds in separate processes with at most three concurrent jobs. Five guide reports matched field-for-field after removing elapsed-time fields across the final Artisan optimization. The checks covered Quick Crafting, Runecrafting and Cooking with optional setup, Deep Crafting with optional setup and Deep Runecrafting without upgrades. A fixed-seed Fishing check matched the same 12,446 casts for 10,000 catches. The DLL oracle checked 3,649 inputs across 34 formulas and tables. These checks establish specific parity results, not end-to-end equivalence with a running game.

## Test results

The Rust library and integration run passed 1,937 tests across the data, save and simulation crates. Five tests that select personal saves were filtered out. Of the 41 ignored cases, 24 additional catalog checks were explicitly run and passed, as did the separate DLL oracle. The desktop IPC suite passed 18 tests with the live Steam case filtered out. All 312 frontend tests passed. Type checking, the production frontend build, Clippy with warnings denied, Rust formatting and diff checks passed. Vite still warns about the large frontend bundle.

Three optional test fixtures needed updates. A stocked Herblore profile can now pay for a prerequisite brew, so the census separates single-action recipes from those with training. The paid test stocks the three recipes involved to leave room for finished potions. It still checks the exact missing 15 products at 985/1,000 progress and rejects a dependency cycle. In Astrology the second study is already scheduled when the first study consumes the last Aurora charge. The test checks all three intervals, including the third one at normal speed.

## Individual Quick requests with no optional setup

Each row uses six Rayon workers and one fresh process. The last column is the simulated time to earn the rank under this constraint. Large estimates can reflect a poor strategy, such as staying on a single plot or starter weapon. All 25 had one completed replay. The timing comparisons include catalog startup and concurrent workload.

| Skill | Audit seconds | Updated seconds | Updated CPU seconds | Modeled hours |
| --- | ---: | ---: | ---: | ---: |
| Defence | 138.414 | 76.501 | 432.31 | 1,623.37 |
| Beastcrafting | 46.757 | 38.907 | 202.49 | 539.59 |
| Herblore | 23.228 | 30.759 | 107.24 | 13,363.28 |
| Magic | 23.767 | 22.049 | 110.87 | 322.01 |
| Ranged | 17.146 | 18.045 | 90.80 | 60.42 |
| Attack | 14.088 | 11.663 | 62.41 | 137.35 |
| Strength | 16.250 | 10.212 | 55.19 | 168.53 |
| Slayer | 11.468 | 8.834 | 43.42 | 178.53 |
| Prayer | 6.501 | 4.718 | 22.72 | 44.76 |
| Hitpoints | 4.321 | 3.388 | 16.94 | 44.52 |
| Hunting | 3.128 | 3.374 | 10.63 | 21.03 |
| Crafting | 4.052 | 2.246 | 6.35 | 1,255.29 |
| Ranching | 1.516 | 1.625 | 5.93 | 2,641.05 |
| Runecrafting | 0.960 | 1.445 | 3.36 | 55.78 |
| Thieving | 1.099 | 1.204 | 4.38 | 193.12 |
| Cooking | 1.381 | 1.193 | 4.31 | 501.18 |
| Smithing | 1.233 | 1.122 | 3.29 | 23.95 |
| Fletching | 0.718 | 0.721 | 1.54 | 28.93 |
| Farming | 0.585 | 0.653 | 1.04 | 2,089.72 |
| Astrology | 0.546 | 0.643 | 0.83 | 131.37 |
| Agility | 0.531 | 0.595 | 1.21 | 54.72 |
| Mining | 0.411 | 0.450 | 0.46 | 5.55 |
| Firemaking | 0.405 | 0.438 | 0.53 | 9.44 |
| Woodcutting | 0.445 | 0.435 | 0.46 | 6.50 |
| Fishing | 0.363 | 0.385 | 0.40 | 9.03 |
