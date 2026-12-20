# Route Planner implementation and verification

The [design](2026-12-19-planner.md) describes the long-term search. This log records what the app implements and what to check before relying on a recommendation. Each PC uses its installed catalog, the active local profile and local preferences. The application never reads the audit tables or the development save as game rules.

## Using the planner

Open **Route Planner** directly or choose **Compare routes** from the calculator, Rankings, Mastery Rush or Combat Lab. The first result stays visible while the deeper search runs. If you change the goal or limits, submit again to apply the edits.

- **[What to do next](2026-12-19-what-next.md)** recommends one batch toward level 99 in every skill using available methods and the current bank. It runs on demand. Re-import after playing and select the button again for a fresh recommendation.
- **Skill level** trains toward a level and optionally pins a method as soon as it is eligible. The recipe table gives average crafts, observed minimum and maximum crafts, and expected products. A timeline near the average preserves whole actions, actual byproducts and bank balances.
- **Mastery rank** uses current progress toward the next or a named rank. Compatible tasks can advance together. Check the phase labels for animal, trap and bait. Newly earned ranks can change the next decision.
- **Item quantity** defaults to additional output. Select the bank option to subtract existing finished items. Existing ingredients are available in either mode.
- **AFK combat** uses the next configured window subject to the offline cap. Continuous defaults to an hour. An explicit duration overrides that default. Expand a setup to see the proposed gear, style, food effects, quantities to bring, shortfalls and failure reasons. Slayer starts with a fresh assignment.

Specific goals default to two optional upgrades and eight hours of optional prep. The all-skills search defaults to six and 24 hours. These are adjustable starting preferences. Zero allows current resources, owned equipment and legal style changes. Exclusions apply to optional detours. Required ingredients and training still take time. A prerequisite that cannot be supplied can block a route.

## How estimates are produced

1. The simulator copies the profile for each branch. It reserves shared materials before pricing siblings, charges inputs at the start of work and credits products and XP when work finishes. Preserved materials still have to be available. Rejected branches cannot consume inventory from a different path.
2. Active work occupies one timeline. Independent passive work can overlap inside a supply graph while plot and enclosure conflicts serialize. A dependent step waits for its last prerequisite. Manual switches align with check-ins. The goal clock stops at completion and shows when another action is possible. Idle time subtracts non-overlapping active work from elapsed time.
3. Short, frozen rate trials rank candidate methods. The planner tests staying with the current method and changing at relevant level gates. It replays selected paths with dynamic progression. Locked pins and inputs can trigger required training. The search can consider trapless requirements, compatible traps, bait, Astrology study and nodes, owned gear and styles, and newly sourced potions and gear. A potion can be tested with a finite stack or a larger batch. Sourcing uses the local acquisition index, including crafting and Thieving when available.
4. The guild solver proposes compatible activity groups. A second pass favors more tasks per stop. That selection cost never enters the ETA. Replay uses qualified action counters, including partial progress toward other tasks, linked goals, journal XP and rank rewards. When supplies block a first task, the planner can train a supplier and recompute the guild options. Combat guild tasks use measured progress rates with a separate finite fight check.
5. The planner tries a combined order for compatible buffered batches as well as staged preparation. An interlocking unlock or a shortfall can rule out the combined order. Ranking uses unrounded elapsed time. The default result has the fewest manual switches among replayed plans within 105% of the fastest. If the routes differ, both remain selectable.
6. The first pass normally uses five route replays and refinement uses 24. At least 95% must complete. A sampled death or lethal-hit warning rejects that route. The displayed ETA averages completed replays. The timeline is one internally consistent execution. Combat blocks use their own trials and show average consumption, loot and XP. Preparation can vary across route replays.

## Supplies and safety

Hunting and unattended skill batches use 40 initial or 96 deep calibration trials and independent finite checks. Combat uses 32 or 96 trials per cohort. Each sample keeps all supplies together. For example, shortages of food and ammunition on different runs both count against joint coverage. A revised order gets fresh validation seeds. Running out of preferred bait and continuing unbaited cannot establish coverage for a baited setup.

The target is at least 95% of simulated blocks. The interface shows counts and the additional time to prepare the recommended order over a rounded mean order from the same bank. A combined order has a combined cost. Combat distinguishes supply shortages, stalls, hit risk and observed deaths. An extra stack of food cannot fix an attack that can bypass Auto-Eat. Finite sampling cannot establish zero risk, and a multi-block route can have different completion odds from one block.

## Local computation and reuse

The last three submitted goals are remembered for each local profile. **What to do next** saves settings only. Its two passes run in the foreground on explicit request, including when you choose a saved run from **Recent goals**. The app skips it during startup, imports and forced background refreshes. Leaving the planner cancels an unfinished recommendation.

Specific goals in the history remain eligible for background precomputation after import. The quick and deep results have separate keys. A foreground request can join the same in-flight background work or preempt other work. Leaving an unfinished specific goal returns it to the prewarm queue. Cancellation is checked between batches and trials and during long planner skill actions. Stale completions cannot replace current results.

The cache allows 12 result slots per profile and 48 across profiles. Its key includes the installed game fingerprint, gameplay state, goal, schedule, setup policy and search depth. A changed task counter affects the relevant guild while a rank or a new food item can change many routes. Only known output-only positive stack changes can be normalized, with a second check on displayed balances. Unknown schema warnings disable that shortcut. A prior result is visibly marked stale. Immutable source graphs are shared within one job. Changed relevant inputs still require new simulations. Partial random trials and arbitrary changes to the active route are not resumed across imports.

## What remains approximate

- This is a bounded search. It shortlists methods, suppliers and upgrades and retains lower-switch candidates during refinement. It can miss a better combination, especially across many short unlocks or a long prerequisite cycle. A failure to find a route is not proof that none exists.
- Some conditions, passive guild goals and combat counters rely on measured rates. Automatic quest claims, arbitrary pet unlocks, every possible purchase and all combinations of concurrent passive chains are outside the search. Existing unlocked modifiers still apply through the stat engine.
- Missing in-progress passive timers start a fresh cycle. Different supply orders can be serialized, and a very long skill phase can be provisioned conservatively as one batch. Imported active effects and future drops can differ from a later play session.
- Starter, mid-level and advanced synthetic states and a local read-only save exercise the models. The estimates have not been calibrated against a timed live play session.

## Verification

The deterministic fixtures test bank semantics, concurrent passive work, shared inventory, preserved materials, finite partial work, training into locked recipes and ingredients, linked ranks, one procurement order for two methods, the exact 5% cutoff, joint shortage tails, cancellation and repeatability across worker counts. UI tests cover changing goals, keeping a pinned method, the two estimates, stale results, history, cache invalidation and combat explanations.

The optional local test extracts the installed game into a temporary directory, imports the newest non-backup save read-only and clears the identifying fields in memory. It checks the next Hunting level, the next Hunting rank, a short available encounter, and a pinned Fire Staff level goal when that recipe exists. It can be repeated with `cargo test --offline --release -p mi2-sim --test planner_live -- --ignored --nocapture`. The environment variable `PLANNER_CASE` can limit the run to `hunt`, `mastery`, `fight` or `staff`.

A release run on the audit PC produced the first estimates in under a second for the level, encounter and crafting probes, and about seven seconds for Hunting mastery. Deep search took roughly four seconds for Hunting, one minute for the guild rank, 37 seconds for combat and seven seconds for crafting. These are local search costs. Contention, catalog, goals and profile change the runtime. Each enabled goal is refreshed independently.

### Findings during integration

- A test with no input stock and a locked resource supplier exposed a gap between the item and level paths. Both level and guild cases now train the prerequisite, make the shortfall and complete the goal with zero optional setup. The training search bounds recursive supply expansion and checks for cycles.
- Treating every locked high-tier trap as necessary made a short Hunting search spend over a minute exploring detours. The planner now tries accessible hunting kits first and retains low-level starter alternatives when all kits are locked. That reduces work but can skip a future high-tier trap upgrade. The same deep Hunting probe completed in under four seconds after the change.
- An interrupted, unbaited continuation no longer passes a baited block. A sampled fatal outcome cannot qualify as an acceptable supply miss. Combat offers separate explanations for insufficient resources and for damage above the healing threshold.
- The final release suite passed 181 simulator tests, 11 desktop integration tests and 102 frontend tests. The opt-in save test passed separately. The release simulator passed Clippy with warnings treated as errors. The production frontend built with warnings about the large bundle and mixed static and dynamic imports. Under concurrent test load the final deep guild probe took about 89 seconds. No timed real-play session or packaged desktop UI walkthrough was performed.
