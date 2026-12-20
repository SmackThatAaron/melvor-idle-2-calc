# Imported Farming harvests · 2026-12-19

The previous passive simulation charged a fresh planting and started a full growth timer even when the requested crop was already growing or ready. The save importer now keeps the first harvest's state on the active plot. A selected recipe alone never supplies a free harvest.

## Game evidence

Inspected the installed GamesByMalcs.Melvor2.dll (SHA-256 `973be4e10fc6ac09d96cd9e7117b473fe4eb30bc4fc3fde65d838b4a59904e0d`) with the repository inspector. All save inputs for these checks were synthetic.

```sh
dotnet run --project tools/inspect-dll --no-build -- "$DLL" --decompile-match '(ActiveFarmingPlot|QueuedTimer|TimerQueue|TickTimerState|TickTimer|\.Constants)$'
```

- `QueuedTimer.ReadFrom` restores a signed 64-bit scheduled tick. Running timers use the difference from `TimerQueue.CurrentTick`. The queue increments before firing, so overdue entries fire on the next tick. Paused timers store a relative count, as do pre-Alpha 0.10.0 timers in `ReadFromTickTimer`. The simulation assumes paused progress resumes at the start and uses the calculator's 60 ticks per second.
- `GrowingState.TimerFiredHandler` snapshots the product and regrow count when entering Grown. `RegrowingState.TimerFiredHandler` snapshots a fresh product and subtracts one from the saved regrow count. A ready crop already holds its quantity, item and remaining future regrows.
- `ActiveFarmingPlot.ReadFrom` assigns the state directly. `HandleStateChange` fires RecipeGrown and attempts automation on entry to Grown. A saved ready crop therefore waits for manual collection without repeating those events. `Harvest` rolls doubling and awards XP at collection.

## Behavior and limits

The allocator prefers matching crops within each plot group. The first wave uses the saved timer, water and current compost. Later plantings use the configured overrides or planting defaults, including selected compost. The simulator keeps normal offline caps, check-ins, live harvest effects and subsequent regrowth. A reused plot in a later wave cannot claim the initial harvest again, even if the first wave finished at time zero.

The optional `FarmingPlotAssignment.crop` is tagged by `state`. Growing carries `ticks_left`, regrowing adds `regrows_remaining`, and ready carries `item_id`, `quantity` and `regrows_remaining`. All numeric fields are unsigned 32-bit values. Old profiles without this field use the previous fresh-plant behavior. Reimport to recover progress. Bonus-only crops, invalid or stopped timers, mismatched products and independent simulations starting from separate profile copies are outside the restored harvest lifecycle.

## Reproduction

```sh
cargo test --offline -p mi2-save --lib crop_timer
cargo test --offline -p mi2-save --test save_import_tests test_import_farming_plot_states
cargo test --offline -p mi2-sim --test farming_import --test passive_sim_tests --test passive_schedule_regressions --test passive_audit
```

The synthetic plots include a queue clock above JavaScript's safe integer range, a ready yield of seven, and a regrowth timer with 54,000 ticks and two regrows left. With hourly regrowth and two-hour planting, three harvests take 3.25 hours and require one fresh planting. These are deterministic regression cases, not timed gameplay.
