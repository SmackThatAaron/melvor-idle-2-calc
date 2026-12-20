# Combat guild event replay

Combat goals use the events that occurred on the replayed encounter. This includes the active style and stance, current enemy and available enemy stances, named boss, assignment, elapsed ticks from spawn, observed damage, effects, misses, ward prevention, actual healing, and prayer activations. Only a qualifying hit, effect, prayer or kill increments its matching counter. The event can complete a task during a fight. The simulator bypasses sampled encounter reuse when those events are needed. The mastery rate estimate uses the same event definitions as the funded run.

The studio game data contains 514 kill goals including 72 named dungeon bosses. A synthetic geared profile on Venom Pit reached AttackTask117 and AttackTask120 after four total kills and 87.6 seconds. Both tests check the target enemy and one also checks the 127,940 ms threshold. In Slayer, the last of 20 Kuren assignments took 139 kills in the test fixture. A separate melee damage goal used Allevia on assignment. Prayer spending uses the base event cost even if a discount lowers a nine-point prayer to six or preservation makes the debit zero. The wallet pays the actual amount.

Reproduce with `cargo test --offline --release -p mi2-sim --test catalog_funded combat:: -- --ignored --nocapture` and `cargo test --offline --release -p mi2-sim --test prayer_regressions`. These are simulator checks against local mechanics and synthetic profiles. They are not real-time observations of a live character.

A blocked task now distinguishes an unavailable required stance, an inaccessible named dungeon, rejected dangerous draws and a safe sample that never produced the qualifying event. Live data tests cover all 34 single-hit stance requirements and 33 timed boss tasks. Timer text preserves exact inclusive seconds. Ward labels describe damage absorbed by an enemy ward.

A failed Slayer run keeps the actual lethal encounter so the planner can name an unsafe assignment even when the requested enemy never appeared. The message distinguishes a potentially lethal single hit from a sampled death with a lower hit bound. Matching counters reuse the immutable encounter snapshot and prayer cost only while those exact inputs match. An empty goal list or a zero residual stops immediately. Duplicate goals use the largest threshold. An unknown positive or non-combat goal fails before any tick. A test with an untracked combat ingredient also guards against reentering the same cached hit calculation.

## Selecting a kit and recovering from rejection

Rush checks the current kit and up to six owned alternatives per supported combat skill. Prayer adds room for distinct reachable base-cost thresholds. It checks weapon and stance compatibility, equipment and slot gates, occupied slots, appropriate ammunition, spells and eligible prayers. It keeps explicit per-enemy instructions. The chosen kit follows the task into the funded fight, including the stance needed to earn the counter. Ties use the same enemy seed. This is a bounded set of alternatives.

An Attack replay failed for lack of food and a Defence replay rejected a Harpy match. Replanning from the original bank with the failed target and setup excluded found a validated alternative in each case. The rejected route stays in the report. These checks also identified a distinction between a final charge consumed to complete a fight and a subsequent event that actually needs another charge. The follow-up tracks that distinction separately from hit danger.

## Why a Magic estimate reached thousands of hours

The optimizer was reading three style-wide accuracy keys that do not occur in the installed equipment data. The game specifies a separate attack bonus on each of nine stances. For example, Iron Platebody reduces Offensive and Defensive Magic accuracy by 30. Both candidate presets previously filled armour slots even when the only owned item severely reduced accuracy.

In a paired run on identical read-only input the old partial Magic path spent 2,458.08 simulated hours for 12 of the 15 remaining points. With stance scoring and permission to leave a harmful slot empty, 14 points took 7.84 hours. Those are **different partial goals**. Neither is a completion ETA. The remaining point exposed another issue when a stack of runes ran out. Rush can now compare consuming the owned stack with obtaining more through an unlocked source. A funded plan must actually procure the order. The equipped-only Rankings candidate screen still checks the existing stock.

Choose spells within each weapon's elements and rank weapons in an eligible stance. Keep an armour option for protection. Clear the real potion bindings when trying a potion-free kit. Javelins supply their own ammunition. The installed-catalog gear tests check all of these cases, including the distinction between thrown weapons and bolts.

## Minimum stock for a combat block

For an item used on several events, start with the largest value of prior payments plus the amount needed at the next event. Compare this with total consumption and the initial setup minimum. Take the maximum for each resource, preserving joint demand within a trial. Consuming the final unit on the last required event need not fund a later activation. A preserved unit may still be required to start that event. Repay only actual debits when advancing to the next block. The schedule, mastery rate estimate and finite combat order all use this distinction.

Combat Lab separately quotes a food order that retains a serving through the end of the window. Its mean consumption comes from actual debits. Subtracting one from the peak can miscount when the last serving is preserved. A capped heal that preserves its last serving can still restore the player to the Auto-Eat limit. Finishing a charge, losing the last portion and exposing a lethal hit remain separate events.

## Prayer and changing progress between fights

The installed guild checks combined active base costs of 2, 6, 10, 14 and 18 points. The wallet can debit a different amount after discounts or preservation. The search includes distinct eligible prayers in unlocked slots, picks the lowest qualifying cost for each reachable threshold, and also checks the highest available cost. Loot goals can use a kit with prayers off. This is a shortlist of representative choices. Several different buffs can have the same base cost.

A seeded run targeting 151 more logs cost 2,740 points on the pre-preparation profile. The identical fight seed on the funded profile required 2,744. The order now covers that paid state. A second check on the same seed finished with exactly 2,744. Another replay provided a different test. Incidental progress earned in an earlier fight left a larger task to finish, and a prayer ran out while damage continued. A sampled death rejects that route.

The planner runs 8 preliminary paths in Quick or 24 in Deep for a sequence of fights. It uses the largest remaining amount observed for each task, measures the effect of earlier progress using matched draws and checks the cost after preparation. If procurement changes demand it requotes the entire order from the checkpoint. The calibration paths are separate from the complete route checks. At a check-in, if the observed remaining goal exceeds that range, it prices another order with a separate simulation stream and pays for the difference before the fight. It cannot use knowledge of a later drop, or retry after observing a death on that execution. Different routes are evaluated from the original profile. A passing sample does not establish risk-free survival.

Run the focused checks with `cargo test --offline --release -p mi2-sim --lib mastery::`, `cargo test --offline --release -p mi2-sim --test combat_supply_peaks --test combat_audit` and the installed-catalog tests described above.

## Sharing the opening combat snapshot

The combat block can reuse the immutable opening stats for trials with the same profile, enemy, loadout and simulation configuration. Every trial starts its own session with separate HP, charges, prayer balances and rolls. Changes that invalidate stats during a fight still rebuild the snapshot. The test `shared_opening_preserves_stance_rolls_and_per_trial_prayer_depletion` compares both the full outcome and the next random number after each fight.

One release comparison supplied both binaries with identical read-only input. The combat and passive optimizations together preserved all ten serialized reports for Farming, Hitpoints, Hunting, Prayer and Ranged, covering both rate estimates and funded Quick routes. Total runtime across the five paired workloads went from 229.6 to 191.4 seconds. Prayer benefited most. Farming and Ranged were a little slower in this single run. This comparison isolates the speed changes before subsequent pricing corrections. It is not a benchmark of the whole application or a stopwatch comparison with gameplay.
