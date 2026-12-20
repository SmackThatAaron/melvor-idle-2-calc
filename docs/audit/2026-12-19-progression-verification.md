# Mastery Rush progression verification

The synthetic fixtures exercise the public Mastery Rush planner with explicit recipe unlocks and independent task totals. They require no save or installed game data.

- With one available training tree and the only guild task requiring a level-2 tree, the previous planner returned no steps. It now proposes the training bridge before the first task.
- The route for ten cuts of the slower tree now carries those ten cuts into a thirty-cut task that prefers the faster tree. The scorer uses the executed method's goal qualifiers and pace. A changed estimate for a task outside the current bundle triggers replanning before the next bundle.
- A skill level condition uses training from the specified skill. A Woodcutting task that requires Mining level 2 can no longer claim progress from Woodcutting training.
- A rank explicitly recorded as unlocked needs zero additional points even if the profile carries some incomplete task records.

Run the four fixtures with `RAYON_NUM_THREADS=4 cargo test --offline -p mi2-sim --test progression_regressions`. The level-bridge fixture reproduced the failure before the fix. All four fixtures passed after the fixes.

Concurrent progress in Mastery Rush remains an estimate derived from measured rates. Goal Planner can replay selected active tasks against exact counters. Passive tasks and other condition goals still use their separate estimators.

## Passive activities and AFK scheduling

- A 6-hour offline cap now leaves a continuous 24-hour calculation intact and still limits a 24-hour offline window to 6 hours.
- A Grain Mill recipe that requires 6,001 units of an ingredient cannot fit in the 6,000-unit hopper. It returns a capacity warning with zero production. The previous refill loop could retry indefinitely with assumed supplies and zero manual check-in lag.
- Schedule simulations now stop all passive activity at the same cycle boundary. Two recipes assigned to one Grain Mill in a 2-hour cycle previously received 2 hours each and could supply the active schedule with future output. The first duration-only wave occupies the available cycle and the second contributes no output before that deadline.

- One scheduled passive simulation now records harvest and production times for the full cycle. Shorter credit prefixes use those same events. Scheduled allocations use separate random streams, so one allocation’s growth and preservation rolls cannot shift another allocation’s draws.
- Passive consumables and recipe ingredients draw from one finite stock ledger. Scheduled passive inputs are reserved from the inventory used by the active schedule. One Wheat can produce one Flour or remain available to an active recipe, but it cannot fund both. A mill recipe with two separate one-Wheat entries requires two Wheat. Farming reserves seeds before optional automation consumes overlapping items and returns the reservation when preservation succeeds.
- Continuous schedules begin crediting an item at the timestamp of its first relevant passive harvest. A single five-minute mill craft leaves the first five minutes idle when there is no starting Flour. Later arrivals in high-frequency windows can be delayed to the next whole hour in the active estimate. Fixed offline windows credit arrivals at check-in.

The seven schedule regressions, 16 existing passive simulation tests, the Ranching audit, and the existing AFK chronology and passive-credit test passed.

Passive reservations receive priority over active consumers. The schedule does not route items made by one scheduled block back into the passive simulator during the current cycle. Passive actions consequently need their inputs in the starting ledger or an explicitly resolved shop source. Shop supplies retain the schedule's automatic purchase estimate. Passive allocations still run in allocation order for stock arbitration. Their output timestamps describe concurrent production, but a later simulated allocation may lose stock to an earlier allocation that uses it later in wall time.
