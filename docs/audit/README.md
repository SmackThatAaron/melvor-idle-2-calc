# Simulator audit guide

Start with the [latest checks and reproductions](2026-12-20-planner-checks.md). The dated reports record different points in the investigation. Their times and inventory counts are examples from specific builds and profiles. The calculator uses each player's local game data, save and settings.

## Why two estimates can disagree

**Choose the same finish line.** An item quantity asks for additional output. A final-bank goal credits existing finished items. A level goal stops on enough XP. Products can exceed the requested quantity when the last craft, catch or harvest produces several at once. XP Calc can show locked methods for planning. Check the unlocks before treating a preview as available.

**Follow the money.** A Money Guide row can describe a short run that uses inventory. Its estimated GP per hour applies until that batch runs out. The full stock calculation can convert more ingredients from the bank and take much longer. A replenishable run can instead include gathering, combat or purchases. Match the batch, gear, time denominator, bank policy and source pins when comparing them.

**Compare “First batch” and “Longer run.”** The guide sorts by the first batch. When the stock estimate requires more preparation, look for the second rate below it. Open the row for the projected quantity, elapsed time, active time and extra sources. The projection uses fixed levels and can buy or gather missing inputs. Choose **Use full stock only** to simulate converting the inventory without replenishment.

**Check for “Before restock.”** A short stack can run out during the first order. In that case the main rate includes replenishment. The smaller comparison shows the initial period covered by stock on the limiting supply path. A partially funded XP goal shows how much work finished and what ran out.

**Sort XP Calc by “To level.”** This puts the shortest estimated time first and leaves incomplete rows at the bottom. For example, if 600 finished bars are in the bank, the first 600 plates can earn forging XP before smelting adds time and XP. The table uses measured orders and estimates where the supply changes occur. It can only separate individual ingredient changes when the steps run in sequence and do not share stock. For a particular level, open the method to simulate the goal with its actual supplies, leveling setting and waits.

**Check availability.** An unavailable rate means the sampled route could not complete the work. Read the reason on the row and open the supply chain to check its inputs. A displayed zero can also be a genuine break-even result. In XP Calc, a restock warning uses the XP available for the selected skill before supplies run out. A combat stance may award several different types of XP.

**Check the facility as well as its unlock.** Ranching land needs a built enclosure that accepts the animal. The calculator protects other animals already living there unless you allow replacement. Farming needs an unlocked plot in the correct category. A manual assignment of zero slots also prevents work. Check Route Planner for the cost of acquiring missing facilities.

**Look for “Quoted batch.”** This label means the calculator could price the first order but could not confirm the larger one. For example, a hunter can have enough bait for an hour and need a dangerous Thieving job to continue. The row shows the shorter order’s time and XP alongside the reason to check resupply. The risk estimate includes the longer test. Opening the short order can therefore show fewer deaths.

**Read elapsed time first.** Active time measures work. Elapsed time includes ingredient dependencies, shared plots, offline caps and check-ins. Independent work can overlap. Adding every row's time will usually overstate the total. A banked ingredient can have an opportunity cost and require zero gathering time.

## Compare a forecast with your own game

Production forecasts and UI always use the single current save. The in-session **Between imports** comparison panel and its import-comparison history have been removed from the UI and request state. Performance caches persist versioned snapshots (`v48`) in `localStorage` and `<cache_dir>/sim_cache/`; exact-match lookups key on save and catalog fingerprints, and views that briefly display prior-save placeholders while refreshing clear them on cancellation or error (while Combat Lab, Quests, and Upgrade ROI require exact same-profile cache matches). To compare a forecast manually against real play, note the skill XP and equipment before training one method, then check the gain after a timed session with the same buffs and supplies. Counter-delta helpers remain in test-only code for synthetic checks.

## Two examples

- **Chicken Sandwich.** A Thieving source for Bread could stop a stock-only run, even when Cooking could use ingredients already in the bank. The calculator now checks eligible conversions, compares the finished order and explains incompatible manual choices. Gathering remains a possible choice for replenishable orders. In a 500-sandwich test with Bread removed, automatic and pinned Cooking both finished all 10,000 trials at the same estimated net rate. This comparison kept other ingredients available.
- **Bee.** The main product is Honey. Looking for an Eagle Nest to obtain a Rosemary Seed to trade for flowers consumed all 28 hours 38 minutes of active time in the reported plan. Feed is necessary. Rosemary is optional. Enabled treats come from stock first, and replenishment has to save elapsed time after acquisition. Running animals and a new enclosure have different startup costs and timers.

## Where to check the evidence

| Question | Evidence |
| --- | --- |
| What changed in route choice, replay accuracy and runtime? | [December 29 implementation and validation results](2026-12-29-simulator-fixes.md) and [follow-up performance and replay checks](2026-12-29-guide-performance.md) |
| Where can the mastery planner miss progress or choose extra work? | [Guild mechanics, accessible content and route reproductions](2026-12-26-mastery-review.md) |
| How does the Leveling Guide price guild ranks and order mastery work? | [Rank costs, skill order and passive overlap](2026-12-26-mastery-review.md#leveling-guide-on-0121) |
| Which items and sources were tested? | [Every installed item](2026-12-20-item-execution.csv), [base yields and conditional drops](2026-12-19-live-sources.csv), [independent catalog checks](2026-12-19-live-catalog-audit.md) |
| What happened to the Sandwich and Bee routes? | [Timed orders and controls](2026-12-20-planner-checks.md#rechecking-the-two-reported-orders), [source comparison](2026-12-20-planner-checks.md#source-comparison) |
| Why did the ingredient route change? | [Material comparisons, trap pins and farm bonuses](2026-12-20-planner-checks.md#ingredient-routes-and-bonuses) |
| Can a short order be faster without Farming? | [Waiting for a whole harvest](2026-12-20-planner-checks.md#waiting-for-a-whole-harvest) |
| Which steps contribute to profit? | [Sales and the wallet](2026-12-20-planner-checks.md#sales-and-the-wallet), [shared packs and surplus](2026-12-20-planner-checks.md#packs-opened-loot-and-combined-purchases) |
| Why could opening a ranking change the estimate? | [Gear on intermediate crafts and reopening tests](2026-12-20-planner-checks.md#opening-a-ranked-order) |
| How long can the current traps last? | [Bait, tools, shop purchases, stock and risky sources](2026-12-20-planner-checks.md#restocking-and-danger-in-a-hunting-order) |
| What if stock runs out halfway through the first order? | [Partial stacks and replacement suppliers](2026-12-20-planner-checks.md#stock-inside-a-quote) |
| Why are there fewer crafts than XP divided by the recipe's XP? | [XP from ingredients and supply changes](2026-12-20-planner-checks.md#crafts-to-a-level) |
| How does a pet unlock affect my mastery ETA? | [XP rolls and point credit](2026-12-20-planner-checks.md#pet-tasks-in-mastery-rush) |
| Why did a mastery ETA change? | [Hunting counters](2026-12-19-hunting-goal-check.md), [bulk supplies](2026-12-19-mastery-batches.md), [task replay](2026-12-19-mastery-replay.md) |
| Can I leave a fight unattended? | [Damage and survival](2026-12-19-combat.md), [AFK timeline](2026-12-19-afk-timeline.md), [food and item bonuses](2026-12-19-item-effects.csv) |
| What can improve this route? | [Planner controls](2026-12-19-planner-implementation.md), [shop requirements and bonuses](2026-12-19-shop-upgrades.md), [purchase list](2026-12-19-shop-upgrades.csv) |
| What survives an import? | [Cache checks](2026-12-19-cache-verification.md), [reuse tests](2026-12-19-reimport-reuse.md), [latest import checks](2026-12-20-planner-checks.md#delayed-work-afk-supplies-and-repeated-imports) |
| How are activity clocks handled in cache keys and replays? | [Activity clocks and replays](2026-12-20-planner-checks.md#activity-clocks-and-replays) |
| How much faster are repeat requests? | [Paired release timings](2026-12-20-planner-checks.md#repeated-calculator-work), [stock calculation checks](2026-12-20-planner-checks.md#simulation-cost-checks) |

## What the checks establish

The installed package has 1,811 item IDs. The execution report covers 1,792 live items and records the 19 excluded by the content tier. Each of two funded seeds exercised 3,630 repeatable sources and 52 finite grants. Seven zero-yield pairs are excluded. Synthetic, funded checks deliberately bypass unlocks to isolate acquisition math. Empty-bank runs keep eligibility checks enabled and report the first obstacle. Neither test can establish a globally optimal route.

The planner displays the fastest feasible candidate it finds and can prefer fewer switches within 5% of that time. Optional detours obey the player's time, upgrade and skill restrictions. A 95% supply target is measured jointly across supplies for a simulated block. A lethal hit is a separate danger. The planner samples outcomes and searches a limited set of combinations. In particular, it can miss a useful sequence of unlocks, and a failed search is inconclusive. An estimate has yet to be compared with an independently timed play session.
