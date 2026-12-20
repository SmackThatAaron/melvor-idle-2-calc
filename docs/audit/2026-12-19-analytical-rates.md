# Analytical skill yields, 2026-12-19

## Routing contract

The skill trial supplies the opportunity counts. The analytical helper averages the loot rolls conditional on those counts. With `h = 1` and `time_scale = 1` the result is expected units **over the probe**. With `h = res.elapsed_hours > 0` it is units per active hour. Apply the time scale once. For example, 25 three-stage thefts with a 25% drop of two units yield 37.5 expected units. A route can divide the probe duration by 37.5 to estimate hours per unit. Completion loot gets only 25 rolls.

Use fixed-action, unlocked, frozen probes with the same profile, weather, loadout and target as the route. Check eligibility, costs, survival and sustained stock separately. Estimate acquisition time from aggregate expected output and aggregate elapsed time across seeds where timing varies. Avoid averaging reciprocals, especially when some probes have no opportunities. An item-target stopping rule selects on loot and can bias this comparison.

- Fishing, Mining, Woodcutting, Firemaking and ordinary Artisan, Cooking and Herblore products can use these rates under stable modifiers. Hits and completions stay separate. Mining pity is already in the simulated break count. Firemaking events scale by tick-rounded burn seconds and receive no product doubling.
- Thieving uses successful attempts for common and rare tables and actual completions for completion tables. Stuns affect elapsed time. Same-area targets roll their own success and never award completion loot. A failed or unfinished probe can have zero completion rolls.
- Hunting primary and species products use captures. Survey estimates assume complete hunts with up to three surveys and no further survey rewards after a productive survey. Retry tracking after a trap escape does not restart surveying. Require stable trap, bait, journal level and product modifiers. A partial hunt can already have survey loot.
- Active bonus events now enter modifier aggregation. When a bonus expires or an optional consumable runs out, the outcome lacks per-phase opportunities. The helper returns observed quantities for that probe, including both primary and secondary items. Alternate Artisan modes also use observations. Exclude these cases from rare-source smoothing. A bonus still active at the probe end can expire before the route ends. Split at expiry or replay the funded route. A zero observation cannot rule out a rare source.
- Agility uses course-specific modifiers and actual elapsed time for mean lap duration. The mean cannot represent a distribution across timed tiers. Use the dedicated timed path estimator for eligible sources. Obstacle rewards are approximations because collection on a later lap can fail. Woodcutting instant cuts and Artisan skips use counted procs because the outcome lacks eligible-hit counts.

## Changes and evidence

The old Thieving branch substituted an independent hour of attempts even for a short probe. The new calculation uses the same divisor as the other skills. Fortune is floored for each integer quantity. Fishing and Astrology clamp individual rolled quantities before averaging. Fishing can award junk even with an empty weighted table. Hunting sums triangular survival probabilities at the integer boundaries after rare and double multipliers. Cooking includes success probability, and both Cooking and Herblore use sorted, exclusive cumulative product rolls.

Synthetic frozen trials, units per completed action, rounded to five decimals. Short runs use seeds 0 through 127 with 25 completions each. Long runs use seeds 0 through 7 with 2,000 completions each. These are simulator comparisons, with no personal save or gameplay timing.

| Product | Reference | Short | Long |
| --- | ---: | ---: | ---: |
| Thieving stage loot | 1.50000 | 1.51812 | 1.51344 |
| Thieving completion loot | 2.00000 | 2.00000 | 2.00000 |
| Cooking meal | 0.75000 | 0.73250 | 0.74975 |
| Fishing priority fish | 0.58333 | 0.57344 | 0.58088 |
| Fishing second special in sorted order | 0.37500 | 0.37312 | 0.37869 |
| Hunting hide | 1.30031 | 1.29563 | 1.30719 |
| Hunting survey loot | 0.65625 | 0.64906 | 0.65475 |
| Firemaking event | 1.75000 | 1.77406 | 1.74737 |

The tests also assert the analytical totals and scaled hourly rates against independent formulas. Mining checks two ore per break and 0.125 gems per hit at both horizons across eight seeds. A one-charge quantity bonus yields three ore per break over five breaks and expires during a 100-break run.

Run `cargo test --offline -p mi2-sim --lib mastery::analytical_tests -- --nocapture` to reproduce.
