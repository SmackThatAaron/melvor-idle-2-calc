# Finite skill batch validation, 2026-12-19

The planner measures joint coverage for one simulated block at its calibration checkpoint. When calibration demand varies, quick mode requires at least 122 of 128 independent validation blocks and deep mode requires 183 of 192. Identical calibration rows retain the shorter checks of 38 of 40 or 92 of 96. Each pair of demand and finite replays shares one seed and counts once. The pilot and order samples use different seeds. A failed validation sample can inform a larger order using its observed joint demand. A resized order gets a fresh validation set. The original rounded mean stays fixed. A death disqualifies the candidate even on a demand miss.

These counts describe the sample. Even 40/40 cannot establish a true 95% success probability or guarantee a whole route. Routes replay separately and may reach a block with different progress. Blocks reuse seed ranges, so multiplying their reported rates would be misleading.

## Preparation

- Demand includes the largest pre-payment balance required by a preserved roll, including earlier spending. Only spent units leave the ledger.
- A finite potion slot can expire. Preparing additional potions is a separate search choice. A replenished slot instead measures demand through the full goal.
- Baited hunts must finish with all catches baited. Disabled bait makes no such promise. Trapless attempts require no traps.
- An unbuffered shortfall after prep gets one new demand probe from the updated state. The planner buys only measured deficits and never tops up a buffered validation replay.
- The rounded mean and recommended orders start from the same inventory and procurement seed. Extra preparation is the positive difference in time until ready, including scheduled waits. The route pays the recommended order once.

## Synthetic checks

Run `cargo test --offline --release -p mi2-sim --lib planner::supplies`. The tests use no player saves or timed gameplay. Disjoint five-block tails leave only 90 of 100 blocks jointly covered by the mean. The expanded order covers 95. A four-catch Trapless hunt spends one stocked potion and continues, while maintaining the potion for the entire hunt calls for four. One bait gives one baited catch and three unbaited catches, which fails the baited goal.

The exact-stock regression reproduced a calibration and execution disagreement. Four traps for four successful catches passed calibration, then the ledger rejected the final catch with `RequiredConsumableDepleted`. Hunting checks trap exhaustion before the next goal check. Batch replay now recognizes a goal already met at that boundary. Three traps still fail the four-catch goal. This adjustment is local to planner batches.

## Variable demand check

With 50% base trapping success, four required catches and one finite potion, the earlier order of 11 traps and 11 bait passed 38/40 but completed only 458/512 fresh blocks. The resized order of 15 each passed 126/128 and completed 505/512 on the same independent holdout seeds. Both orders kept one potion. The rounded mean was eight traps, eight bait and one potion. The synthetic fixture measures quantities and has no acquisition chain to price the extra seven pairs in hours. The larger validation sample costs more simulations when calibration demand varies. Unchanged failed orders are rejected without rerolling.
