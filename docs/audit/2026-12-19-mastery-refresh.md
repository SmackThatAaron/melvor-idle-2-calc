# Mastery Rush rate refresh, 2026-12-19

The Rankings panel displays `recommended_steps` and `total_rush_hours` from `plan_mastery_rush_with_token`. The estimates originate in `plan_mastery_with_handoff_cost`. Route Planner separately replays selected work. This audit changes only the mastery estimator.

## Findings and changes

- The level transition rebuilt activity rates but continued spending old task quotes when the number of eligible activities stayed constant. The projection also lacked intermediate rank grants. A level, newly earned rank or journal level now ends the current scoring pass. After incidental points, the next pass applies rank requirements and one-time rewards and rebuilds rates once. Initial ranks inferred from points do not repay rewards. Newly ready rows clear the old lock reason and show revised rates and prep shares.
- Hunting batches formerly keyed skill XP and the target journal's XP and discovery flag. Those fields cannot identify all rank, bonus or level changes. Batches now borrow one scoring profile. The same animal, setup, rounded quantity and stop condition share trials within that pass. Location goals now use the catch filters. Measured catch counts carry into ordinary overlapping catch goals. Long, species and bridge estimates carry the frozen pilot's journal XP when there is no dynamic batch.
- Supply routes retained an active working profile and even failed resolutions until the target skill level changed. Samples could survive that clear. Each estimator now owns its routes and samples for one immutable profile. Pilot keys include the scaled bank and consumable balances in fixed map order, including non-node equipment charges. Blocked input hints remain request-wide. Only missing inputs trigger chain request creation and route resolution. This removes speculative parallel resolution, which may cost time when many distinct inputs are actually needed.
- The first scoring pass borrows its rows and XP rates. Condition titles reuse the progress evaluation. Sorted candidate scans stop once the remaining raw rates are below the existing tie threshold. No trial budget was reduced.

## Synthetic verification

Ran `cargo test --offline -p mi2-sim --lib --test progression_regressions mastery` with 16 library and four integration tests passing.

- Two one-second cuts unlock a second tree requiring three cuts at level one. Total time is five seconds. The second tree's three-log supply quote changes from unavailable to three seconds. Reapplying a projected rank leaves its two reward logs at two.
- With both trees already available, two cuts earn level two and a 500 ms interval reduction. Two earned logs count toward four. The two remaining cuts and five cuts on the other tree take 3.5 seconds, totaling 5.5 seconds.
- One catch grants 30 journal XP, reaches journal level two, satisfies a zero-time condition and unlocks another animal while Hunting stays at level one. An unbaited location rate gives zero baited progress.
- A one-minute craft waits five minutes for the mill. Total time is six minutes with 25 crafting XP. Banked flour costs zero prep time.

These are deterministic fixtures and seeded simulations. No save, live gameplay timing, exhaustive catalog sweep or before/after runtime benchmark was used. The estimator still scales bounded supply pilots and adds separate missing-input quotes serially. It does not jointly schedule those quotes, replay all prep XP and task events, or model every within-task unlock. Species and large hunts remain rate estimates. Separate catch counters cannot establish the intersection of arbitrary combined filters. End-to-end speed and every item's exact ETA remain unverified.
