# AFK combat block verification · 19 December 2026

Seeded synthetic profiles only. These checks measure simulated blocks, without personal saves or gameplay timing.

- A single equipped throwing weapon capped calibration at one attack with that weapon. The planner now stocks ammunition carried in the weapon slot during calibration. The 72-second regression requires multiple uses in both cohorts and deducts the owned unit once.
- A prayer costing nine points with a three-point discount asked for three extra points despite six on hand. Before the first attack the order now reserves six and requests zero additional points.
- A 10,000-damage enemy in a zero-count dungeon wave rejected a setup despite 20/20 completed validation blocks. Setup inspection now skips that wave. Positive-count waves retain the lethal-hit check.
- Failed food orders previously instructed players to bring the same insufficient list. Advice now identifies exhaustion and reports average unused time. One full hour and one death halfway through an hour lose 15 minutes per block on average.

The joint test covers 96/100 blocks where separate food and ammo cutoffs cover 92/100. The configured 0.1-hour window caps at 0.05 hours. Explicit duration remains an override. Separate bow and staff profiles check finite usage, one attack in reserve, and owned stock deductions. Combat food expiry, lantern charges, immunity, and discounted prayer expiry are covered by the integration suites. Shop acquisition and upgrade selection happen outside the block simulator and were not repriced here.

Run `cargo test --offline -p mi2-sim --lib planner::combat::` and `cargo test --offline -p mi2-sim --test combat_audit --test encounter_regressions --test prayer_regressions -- --skip test_live_catalog`.
