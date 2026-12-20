# AFK Timeline audit and resumed checks

## Reference run after the Hunting journal change

A paired release run with eight Rayon threads fed the same in-memory primary save bytes to the reference and optimized binaries. Both eight-skill Rankings repeats matched the reference report fingerprints for all 291 rows. A separate quick and deep comparison matched all eight full JSON reports for the Hunting level, Hunting mastery, Fire Staff level and combat goals. This comparison preceded the changes below. Rankings took 19.41 seconds versus 9.23 and 9.32 seconds on this computer. Quick mastery took 8.09 and 4.28 seconds, deep mastery 102.22 and 56.00 seconds. The tail of the reference planner measurement overlapped compilation, so treat times as approximate. These are computation times, separate from simulated time and any real gameplay measurement.

## Reproductions

The schedule evaluated active blocks independently, carrying forward prayer points and items while recreating other balances. Two six-minute blocks with seven coins to pay for one-minute crafts at one coin each produced twelve bars. The same test now produces six, then one. Coverage includes the current and legacy GP keys and a separate currency.

Each depleted trial originally replaced its full-block demand with a new random sequence. A 32-trial preservation test changed its mean and P90 when the bank changed even though the question was the same. Hold the seed fixed when uncensoring a draw. Independent validation uses separate draws.

A fully preserved two-ore craft originally showed no input requirement. The old schedule fixture with 80% preservation expected mean spend below one ore per single craft. Both quantities matter. Count actual spend for the ledger and separately account for the peak quantity required to begin the last preserved craft. Test that the returned stack can fund the next block.

## Orders and validation

A pack costing five GP for four ore was previously treated as free. With four coins and one ore, two six-minute windows returned twelve bars. The corrected run makes one. With fifteen coins it can buy three packs across the two windows and finish twelve. Other checks cover both keys for GP, mixed payments, shared and nested packs, retained outputs, limits including earlier orders and the case where an order would cover half a craft.

The detailed Timeline now checks a second stock vector for the capped window, separately from the actual bank run. Like the planner it retains joint demand, checks finite stock on independent seeds, and uses a new holdout after resizing. It quotes rounded mean and tested stocks against the same pre-purchase bank. A missing route gives an unknown price. These prep estimates are alternatives and are not summed with the actual cycle. A 26-damage enemy can kill a player with two food while the prepared block passes. A 250-damage enemy remains a lethal risk with a full stack. Both cases now have regression tests.

A further regression reproduced a mismatch between selection and replay. With one upstream mining step and one trade, the search originally chose two smelting windows. Neither produced any bars because no barter stock had been gathered. Test both a repeating pair and a single window that can expand into a two-window cycle.

## Carry across check-ins

The first barter test chose two empty smelting windows. With whole-pack quotes in the search and the same quote in replay, it mines one trade input first, buys four ore, then crafts four bars. Both schedule types passed. Shortfalls in the per-item diagnostics compare the demand and availability in each draw before taking P90.

A 64-trial two-window test produced 33 one-ore drops. Rounding mean inventory between blocks had granted one bar in every trial. The new per-draw balances give 33 bars and the corresponding Smithing XP. Trials share an inventory until different changes force a split. The aggregate uses all trials. A concrete order list follows one possible sequence.

Additional tests cover a lethal Thieving attempt that interrupts validation, preservation of Auto-Eat batches and a potion that must be active after its last charge event. A seven-food heal requires seven food even if no food is lost. A mixed-preservation example spent eleven and needed twelve in stock. Combat Lab uses the larger of the peak quantity and its standing one-food reserve. The first combined run after splitting inventories passed 162 tests (82 plus two library checks, 37 schedule, 13 combat, seven passive schedule and 21 ranking tests).

## Continuous production and unlocked supplies

A continuous two-stage barter route at ten trade inputs per hour and sixty crafts per hour needs 14.4 hours of preparation, including 144 packs of four ore, and 9.6 hours of production for 576 bars. A mill delivery previously disappeared from the XP summary when the next step became active. The fixture now reports one point for milling plus 25 from the dependent action. For passive-only Farming, the schedule-aware ranking used to project 2,389.38 XP/day while Timeline showed zero. With the same single-window inventory and delivery times both now give 1,200.

A mixed, limited pack that requires Fishing level two pays out a currency and an item. When the currency sorted first, preparation skipped the training branch and rejected a funded ten-GP plan. The regression starts at level one, trains with optional setup disabled and pays once in both sort orders. Nine coins is insufficient. The GP-sale fallback and circular purchase checks also pass.

A separate Hunting fixture has an eleven-bait pilot and a twelve-bait batch. If the player only has eleven, the refined quote now considers other qualifying setups. A catch that requires bait cannot receive credit from a trapless or unbaited alternative that does not meet its filters. A paid supply order can also change the next kit's availability or bonuses within a mastery group.

## Combat and computation

A sampling profile of the scheduled Hunting and Herblore workload put 78% of samples inside the combat simulator, including fights for supplies. Each encounter copied the same stat, attack and modifier collections. Keep them shared for a stationary fight and keep prayer state private. Rebuild after a level change, kit change or consumable exhaustion. The combat cache reuses the effective loadout hash until that same boundary. A regression checks shared stat identity, independent prayer buffers, a level gain and the loss of a prayer.

Two release builds received the same primary bytes once, with eight Rayon workers, a repeating six, six and twelve hour schedule, eight ranking trials and a four-hour rate probe. Each skill also replayed its first two unlocked choices with sixteen requested timeline trials. This isolates the fight optimization before later eligibility and Slayer changes. All eight complete ranking fingerprints (712 rows across Hunting, Herblore, Crafting, Smithing, Runecrafting, Agility, Thieving and Astrology) and sixteen detailed reports matched on both repeats. Rankings totaled 64.63 seconds before and 43.32 and 45.64 after. Timelines totaled 15.22 seconds before and 12.37 and 12.73 after. Some independent builds overlapped the repeat. Compare only within a pair as the primary can change over time.

## Orders and supplies at handoff

- A six-minute fixture makes one craft per minute, with 50% preservation. One ore costs five gold. The old order bought four when the checked stock target called for six. The new order buys the checked stock when affordable. The replay retains preserved leftovers and charges actual packs. With five gold, a minimum input of two ore and full preservation, no complete craft can start. The shop now buys zero instead of wasting the five gold on one ore.
- When a full block is unaffordable, a shorter prefix is tested with the same random stream. Each replay keeps its own quantities and payments. The timeline distinguishes the proposed order, the example starting inventory and the share of actual starts with enough stock across all draws. A UI regression shows three stocked starts out of eight separately from the simulated 96 out of 100 supply coverage and a dangerous hit.
- A Slayer fixture selects food through an enemy-specific override. Previously the first block charged the default loadout and the override could renew on the next block. The first block now charges the two override food, leaving zero for the next block. Multi-enemy tasks track the paid kit and fees as each fight advances. The unconstrained demand sample uses the same seed with its own kit. A potential lethal hit remains visible when no sampled trial dies.

## Stopping obsolete work

The full concurrent suite exposed a cancellation check timing the queue behind unrelated jobs. Its two-second bound now measures a dedicated two-worker pool. The simulator also checks cancellation during encounters, waves, Slayer tasks, chain resolution, opening items and skill probes. Interrupted samples cannot populate a reusable success or failure entry. The regression follows a cancelled request with a fresh 5,000-fight request. The targeted concurrent run passed 115 tests across six suites.

## Consistent objectives across check-ins

A four-hour synthetic route started with 404 ore and used 100 ore an hour. A half-hour window followed by 3.5 hours previously produced 2,100 units. Splitting the first window into two quarter hours produced 2,250. The same decision rule now yields 2,400 in both schedules. The underlying recipe and input costs stayed fixed.

Initial choices, handoffs and final sorting compare safe progress first. Best AFK uses the existing 5% idle warning to prefer a useful full block. Other modes use their selected GP, total XP or target XP objective. Reports distinguish actions, idle time and lethal-hit warnings. Savings can be negative. The UI and Rust checks include a short, high-rate action with too little stock to fill the block. The focused run passed 36 Rust schedule checks, 141 frontend tests and TypeScript checking.
