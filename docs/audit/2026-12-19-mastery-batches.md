# Mastery supply batches, 2026-12-19

These are simulated quotes with synthetic Smithing recipes and default stats. No personal saves or gameplay timings were used.

The Mastery Rush command calls `plan_mastery_rush`. Activity scoring uses `Estimator::quote` for missing inputs and adds the resulting prep hours. The first divergence was in `supplies.rs`. It passed one unit to FastestTime and cached the resulting DAG by item. The pilot then multiplied rounded craft time by a ratio of output units.

## Reproduction

One recipe produces one part per second. Another makes 100 in five seconds. With both available, a one-part order takes one second. Before the fix, quoting 1,000 parts next took 1,000 simulated seconds. It now takes 50 seconds for ten bulk crafts, in either quote order.

With only the bulk recipe available, 65 parts previously cost 5.078125 seconds because the 64-unit pilot already ran a whole craft. Orders of 64, 65 and 100 now cost five seconds each. Orders of 101 and 100,001 cost ten and 5,005 seconds. They share one DAG and one pilot.

A second fixture gives the bulk recipe an ore cost of one per craft. Ten banked ore cover 1,000 parts in 50 seconds. Reserving all ten for the task itself forces the one-second recipe and a 1,000-second quote. Neither bill spends more than ten ore.

## Scope

The estimator caches unreserved bills by item and missing quantity. Competing producers are ranked for that quantity and reranked on a stock conflict. A sole unlocked producer reuses its DAG because the chain optimizer ranks children per unit. Only a single guaranteed artisan product matching the target uses craft counts for extrapolating time and stock. Other yields keep the bounded unit pilot, capped at 64 units and sized for a quarter hour with a minimum of one unit.

This is a scoring estimate. The cap does not guarantee a rare roll finishes in a quarter hour. Random yield modifiers, preservation, partially banked ingredients and rounding in deeper chains can still make extrapolation approximate. No funded validation or replay code changed.

## Verification

`RAYON_NUM_THREADS=4 cargo test --offline --release -p mi2-sim --lib mastery::` passed 27 tests, including four new regressions. The cache collision test banks 50 parts and changes the bulk interval to 80 seconds. Requests for 114 and 150 parts both use 64-unit pilots, yet the missing quantities of 64 and 100 correctly take 64 and 80 seconds respectively.
