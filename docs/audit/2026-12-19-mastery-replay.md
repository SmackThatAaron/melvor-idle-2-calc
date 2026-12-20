# Mastery replay audit, 2026-12-19

Route Planner calls `plan_route` and uses Mastery Rush recommendations to build a sequence of operations. The replay previously treated estimated rows as proof of completion, including active bundles that mixed counters and conditions. These are synthetic simulations with a second replay seed, without save data or timed gameplay.

- A tree paying 25 XP and one log per cut produced zero banked logs on a level-only route. Replaying to level 2 takes four cuts and earns 100 XP. Starting at three of eight logs now adds five. Combining level 2, eight logs and ten cuts takes ten cuts total.
- A five-cut predecessor left the linked ten-cut goal short after five more actions when validating the actual counter. Replay now carries inherited progress before adding increments.
- A two-point rank was rejected with one point reachable even though that first point unlocked the second tree. Replay now grants the intermediate rank, replans, and finishes in two plus three cuts.
- A technique requiring 2.5 laps of XP was credited after two recorded laps. The shared course and technique route now completes three laps and checks the resulting technique level.

Each fixture also tries the final rank operation against its untouched starting profile and requires rejection. The rank check counts each initially outstanding task once, including incidental completions, across all intermediate ranks.

Active `MelvorBase:BankItemFound` goals now store the absolute quantity on a skill operation. Supply calibration and replay use `TargetItemQty`. Before execution and after procurement, replay subtracts starting progress and ledger outputs, including items spent later. If prep finishes the goal, execution is skipped. Other item statistics receive no output credit.

A synthetic hunt starts with three recorded hides, 100 in stock and an eleven-hide goal. Two guaranteed drops per catch require four traps. The fourth trap completes the goal and three traps fail. With three hides from prep, execution takes three catches and leaves one buffered trap. Eight hides from prep eliminate the hunt.

Run `cargo test --offline --release -p mi2-sim --lib planner::`. The initial supply order can still exceed actual demand when prep advances the goal. A calibrated order that falls short still fails finite replay. Passive and combat task rates remain estimates.

## Follow-up using skill-specific counters

The bank-only result above describes the earlier build. A census against the installed catalog found 552 item conditions. All use the producing component's own counter. The installed ItemGainedStatistic subscribes to additions to the tracked inventory. ItemFoundStatistic separately observes additions marked Found. For example, Prayer counts Bone earned from combat, and Woodcutting counts Bird Nest from its random rolls. Existing stock, another skill producing the item, and buying the item cannot replace that progress. Spending earned items does not reduce a cumulative counter.

Two active regressions failed with “Obtain 8 Log stopped short” and “Obtain 7 Log stopped short”. The planner now reads the counter named by the condition, subtracts prior progress before each replay, credits actual output once at delivery and shares progress with eligible tasks. Three earned logs plus three cuts yielding two each leave the counter at nine, even if 100 general finds already exist. A separate case reaches seven logs and ten cuts with ten total actions. Six end-to-end installed tests isolate real rewards from Woodcutting, Mining, Fletching, Crafting, Firemaking and Runecrafting. The source check covers all 552 conditions and includes the 34 CombatItemGained goals in Prayer. Matching sources alone cannot establish safe, funded completion.

## Final payouts and changing unlocks

The original planner predicted 0.5 cuts and 12.5 XP for a one-log gap when the tree paid two per cut. The replay actually granted 25 XP, unlocking a better tree for the next five logs. The old route still selected the ten-second tree. The revised estimate credits one full cut, opens the one-second tree and forecasts six seconds total. Replay refreshes choices on a changed skill level even when a random batch crosses the threshold differently.

For a fixed batch of k with doubling probability d, a remaining quantity q needs m = ceil(q/k) ordinary batches. The mean number of positive payouts is m/(1+d) + d(1-(-d)^m)/(1+d)^2. Divide this by the positive payout frequency. The calculation handles zero and guaranteed doubling separately. Primary Artisan product rolls can pay together. Cooking and Herblore use one first-match roll. The multiple-output calculation combines their actual probability distributions and advances the recurrence by repeated squaring. Tests compare 200 rune goals against an independent direct recurrence and include the 4.5 million rune goal. A mixed or changing source without a supported stationary distribution retains its measured or analytical long-run estimate. Finite active replay checks the actual whole output.

Run `cargo test --offline --release -p mi2-sim --lib mastery` and `cargo test --offline --release -p mi2-sim --test catalog_funded guild_item -- --ignored --nocapture`.

## Passive and combat cross-checks

The installed-data fixture isolates one task and rank at a time. It starts with the bank discovery statistic already satisfied and leaves a small deficit on the producing skill. FarmingTask7 and RanchingTask85 previously earned a point after zero actions and zero recorded output. Pinning the actual passive source and replaying the outstanding quantity yielded one harvest of 50 potatoes and one collection of two eggs on this synthetic profile. The route must record the producing skill's output before credit.

The combat task census includes 514 enemy kill goals, 72 of which require a named dungeon boss. All 51 prayer spending goals use base cost. Local game event checks found that a preserved prayer activation still raises a cost event. The charged amount for the wallet and the base amount for guild progress must be tracked separately. Timed kills measure ticks since the enemy spawned. Effect progress requires the correct source, target and effect. Ward progress uses damage prevented by the enemy's ward.

## Whole actions, variable rewards and hazard checks

The registered list contains 3,253 tasks from 3,405 definitions. It includes 2,064 active goals, 1,014 conditions and 175 one-time triggers. The loader now retains the trigger payload. Registration excludes 36 of the 588 raw item goals. The remaining 552 cover 186 distinct pairs of statistic and item across 13 counters. The data test compares the full registered ID set, trigger definitions and the item plus statistic plus threshold for each task.

The passive estimator and the replay now share the same whole-cycle stopping rule. Pricing one 40-minute harvest as a fraction of a planting previously omitted the seeds. A test that charges all three seeds now takes two hours including procurement. The ranching clock crosses 300.8 animal-hours with five animals at 3,610 whole minutes. Partial tree cutting hits now appear separately from completed trees. A stick can end a guild task on the first hit.

The funded sweep isolates a single live task in a rank, starts the correct lifetime statistic one unit short, supplies the other requirements on a synthetic profile and verifies actual output. With valid equipment and partial hits accounted for, 514 of 552 cases passed. Food calibration was missing the uncensored demand of hazardous Thieving actions. A fatal run with full supplies still disqualifies the route. A shortage on a finite order can now lead to a larger order, replay of failing draws and a fresh holdout. That left three Deep Mine cases. One Gemstone Fragment requires a successful reward roll even when the payout ranges from two to four. The finite payout recurrence charges for the first success and handles overshoot. All 552 then passed, including 80 Thieving cases. This check does not verify the full duration of every large goal or guarantee the safety of a particular AFK block.

Run the installed-data integration with `cargo test --offline --release -p mi2-sim --test catalog_funded guild_item_ -- --ignored --nocapture --test-threads=1`.

## Reusing passive state and counting triggers

With one XP to level 2, two pigs costing five GP each and a three-meat target, the old quote required 20 GP to approve a route spending 10 GP. The second quote now receives the actual animals and remaining timers. Ten GP and six grain finish both tasks in one hour. The five new continuation cases cover regrowth, partly grown siblings, imported livestock, feed at a collection boundary and purchase plus level progress. The saved animal slots only supply counts and variants. Missing age and hunger timers are initialized, with no extra purchase or first-pet XP.

The 30 registered animal-count events all require one enclosure. The planner uses the cheapest compatible pen by missing animals, tracks changes in that pen and charges for the difference. Two separate one-pig pens fail a two-pig goal. The six petting tasks now count actual events including new arrivals and scheduled care. A pair with three pet actions needed takes 48 hours and 288 feed in the fixture. The planner assumes normal care at check-ins. Repeated manual Pet All interactions may allow faster progress. Passive goal probes now check cancellation inside the event loops.

Equipment and toolbelt goals require a compatible unlocked slot, the exact item and an equip action. A player can restore the existing kit afterward. All 145 are represented on the stocked profile. The synthetic test compares one woodcut when obtaining a missing tool with no woodcut when the same tool is already owned.

## Training histories and progression

The equipped player's brewing history can lock recipes even with a full bank. All 138 group goals and 18 of 30 category goals were unavailable with no such history. After setting the 100 recipe requirements for 50 lower-tier potion items they had finite rates. The funded planner now trains lower tiers through real brew operations, counts only qualifying output, rechecks access and detects cycles. Optional alternatives in OR groups remain subject to ordinary eligibility checks. See `tests/herblore_guild.rs`.

A study can trigger several independent events. A successful child event credits its own observation once. A doubled reward does not double the observation. Node selection keeps existing Knowledge and uses actual minor selections to open major slots. A dynamic program compares prefixes of eligible nodes across constellations for the twelve total-node goals. The individual ninety-six goals use the same mechanism. The planner replays actual studies and selects real nodes. Equal-cost choices follow catalog order. This is not a proof of globally optimal long-term bonuses.

Agility now checks every allowed path including the second path on 19 two-path courses in the source data. A technique batch advances all techniques on that path at their respective XP rates. The multi-technique search keeps up to 24 intermediate choices at each threshold. It uses whole laps and verifies actual levels. The six focused tests in `planner/mastery/training_tests.rs` cover the two-path case, event counts, partial Knowledge, already-open slots, cross-constellation goals and acquiring a tool before equipping it.

Run `cargo test --offline --release -p mi2-sim --lib training_tests`, `cargo test --offline --release -p mi2-sim --test mastery_passive` and the installed `catalog_funded guild_rate_census` test with ignored tests enabled.

## Whole batches, waits and independent task prices

On the read-only primary, timing the scoring loop showed two independent problems. Farming spent about 95% of its time bracketing quantities and replaying the same harvest history. Herblore spent most of its time pricing alternatives. The first change makes the passive engine stop on the actual harvest, item value, XP, pet, or animal-minute crossing. The next minute crossing is scheduled between ordinary enclosure events, including partial minutes carried from the prior order. Farming went from 57.70 s to 5.63 s with identical report bytes. Ranching went from 231.43 s to 20.48 s with the same total ETA, before changing the list of eligible methods. These are computation times from one development machine, with eight Rayon workers.

A large live grain order exposed a repeatable error. Scaling a short pilot gave 3,338 h of preparation. Milling the whole order took about 237 h. The first dependent wheat harvest cannot finish after the mill that needs it. Scheduling the entire passive order against the remaining bank gave about 300 h including the preceding crop. This comparison is between calculations, without a gameplay stopwatch. Regression coverage varies the size of a 20-unit mill order across a 64-unit pilot boundary and varies banked ingredients, charging whole upstream crafts before milling. Spending the last automation item no longer silently funds further harvests. A crop with 15 minutes left and an eight-hour schedule finishes at the first check-in with zero or two Wine, and at 15 minutes with three or five. Two leftover Wine remain available in the five-Wine case.

Passive rate probes use the complete profile, schedule, slots, automation settings and displacement policy with bounded storage. Independent task candidates run in indexed chunks and share identical pending quotes only within one state. Reservations belong to each order's key. The next milestone gets fresh prices after the chosen bill updates its bank. Combat and other active production still use short pilots for initial screening. Replaying every multi-million-item candidate up front took over a minute for one guild alone and was discarded. The paid route is the check against actual stock and elapsed time.

## More eligible methods

Hunting has direct journal and named-species routes. Training uses compatible traps, bait and an eligible Trapless alternative. At equal cost a qualifying catch takes priority because it can earn both the journal and a catch milestone. A journal goal can also finish while tracking, before spending a trap. The installed synthetic test reached Wild Chicken journal level 5 in eight catches. A Tame Elk example required 668 catches in one trace, selected near the mean of 16 trials and checked by an independent replay. This is an estimate for a random event.

Ranching now prices fully fed batches with and without eligible treats. The no-treat option wins an equal-time comparison. An occupied imported pen is protected from incompatible assignments. A mixed-species pen is left alone. Unassigned pens do not accumulate independent progress during another chosen batch. The Wolf gate reports the missing enemy task requirement. Herblore can brew required lower tiers from remaining history, checking the actual gate and rejecting cycles.

## Partial progress on imported tasks

A required trigger and an optional test of whether it exists need separate treatment. Earlier imports could store a true trigger flag on every goal with any progress. The paid planner and the next-step promotion check could then add the points of all partially completed counters on the very first operation. In a read-only comparison, the paid Cooking plan ended after only 18 seconds. Checking actual counters brought that run to about 87 minutes, alongside 83 minutes in the rate estimate. These are calculated outcomes on one snapshot, without an observed gameplay timer.

The importer records the event only for a task with a real trigger. The planner ignores irrelevant legacy flags and checks the earned counter, condition or actual trigger before awarding points. Removing an estimated-duration fallback also prevents credit for a task the replay did not satisfy. Tests cover two unfinished recipes with legacy flags, a real trigger and a history requirement that opens the second tree after two cuts without an intervening promotion.

When repricing a route at a milestone, the previous feasible schedule supplies a temporary time bound. Level tasks use their remaining XP from the current level and XP, at the best available measured rate before supply costs. If the reduced choice cannot reach the point threshold inside the bound, the solver repeats the search without it. The first task table is always scored in full. On the same snapshot, extending the screen to level conditions reduced Herblore computation from 91.8 s to 19.8 s and Runecrafting from 29.2 s to 5.7 s with matching full-report fingerprints. The game ETA did not change.

## Replaying prerequisites and partial crafts

Stock at the start of a partially completed multi-step craft must cover the current recipe and the next full recipe if both are needed. At 894 of 900 with a second counter already met, the old forecast requested one fang and two feathers. This underpaid the second craft. The receipt now requires two fangs and four feathers before preservation and returns only real excess. The regression also validates the order against 40 independent draws.

Fishing demonstrated a different failure. One of five paths finished the previous task without enough XP for the planned next spot. The replay now pays for the missing XP by continuing a funded compatible activity, stopping once the spot unlocks. The additional ingredients, waits and time belong to that replay. In the observed case, all five trials could then fish at Shark Cove.

Hunting's nine distinct discovery goals now use named species, drops and lifetime history. A duplicate cannot be the next discovery. Missing prior identities stay visible as uncertain history. The installed catalog check reached all nine on separately funded synthetic profiles. One read-only next-rank plan on an imported profile went from just over five minutes with the legacy partial-task bug to about 3 h 58 min from the actual counters. That is a simulation, without a player stopwatch comparison.

A dangerous auto-selected supply can be a dependency several steps deep. The planner records which node caused the danger, starts over from the original balances and excludes that method in both pricing and execution. It never silently replaces a pinned method. Replays recovered a route for Farming and Thieving this way. If the combat activity itself fails, exclude the target and kit as a pair and allow another owned stance or weapon. In both cases keep the rejected checks visible.

## Cost of repeated searches

Pricing every combat loadout separately made the Prayer example unusually expensive. One diagnostic replay made more than 20,000 Prayer Point price requests. The chain optimizer now tracks whether an order's quantity can change source choice, including a competitor's batch size, ingredient stock, Hunting supply or gold shortfall. Pilots may be reused only for the same route, sampled units and scaled balances. A sibling reservation forces a separate resolution. Repeated scoring with the same profile retains completed prices while testing a new time bound.

An eight-entry, job-local cache reuses frozen activity measurements with exact profile, skill and threshold equality. It contains no funded plans or validation rolls. The same measurements can price an alternative after a failed fight, but the prior exclusion is applied before task selection. A change to bank stock or a shop purchase misses the cache. Cancellation is checked even on a hit.

## Passive counters and multi-goal batches

Ranching quotes add "(with treats)" or "(no treats)" to the displayed animal name. Earlier projection tried to look that label up in rates stored under the bare name. It could advance pet timers while missing the pets already earned. Both paths now use the committed events for the target ID, including during a level bridge. Item value comes from the actual products and byproducts in the appropriate currency. Animal time is credited at one animal-hour for 60 living animal-minutes.

Two purchases that award two initial pets can satisfy a three-pet target at the first ordinary pet check after 48 hours. The test combines this with an earlier 12 animal-hour milestone, checks that one pet remains, and verifies the paid batch spends 288 grain once. A second case requests 12 and 16 animal-hours from two pens with twelve-hour check-ins. They finish together in eight hours with zero added check-in wait. The two-hour residual for the second milestone is not its duration from the original bank. A level checkpoint still reprices the next batch in case available methods change.

## Optional preparation and route comparisons

A nested shop unlock, its earlier tiers and side training count while paying for an optional upgrade. The outer operation accounts for the elapsed setup time once. Required goal inputs still need a funded route with a zero optional budget. Exclusions check the XP skills on combat receipts, including a specific stance's training skill or all combat training. The replay shortlist checks the fastest pilot and then lower-switch candidates within 5% before filling remaining places. Only completed, accepted replays can win the final comparison.

## Schedule phase after preparation

The original check-in clock continues when the route gathers ingredients or moves on to the next crop or enclosure. For a repeating two-hour and five-hour schedule, a two-hour manual crop can be collected at hour 2 if seeds are ready. If the character gathers seeds first and plants at the first check-in, collection is at hour 7. Adding a check-in wait to a two-hour simulation starting at hour zero would incorrectly predict hour 4.

The funded route checks remaining progress, the actual slot partition, animal and crop timers, and the schedule again after the supplies arrive. Each revised order is paid once from the original checkpoint. It keeps the larger stock if repeated check-in lengths would make the order oscillate. The preview uses elapsed time from earlier stages. Its own ingredient quote can still be approximate. The funded replay determines the displayed schedule.

The split-run tests also check offline limits, crop regrowth, a request to pet an animal and the 24-hour boundary for treats. A finished batch never pays for a treat that would first be needed after the stop. Run `cargo test --offline --release -p mi2-sim --test mastery_passive --test passive_phase_and_terminal_costs`.

## Partial rank explanations

When earlier funded batches earn points but a later gate blocks completion, the failure now reports points earned since the original request and what remains. A two-point Smithing fixture completes one batch and encounters an unavailable recipe. Its failure retains the first point. The planner can continue to reprice a rank after a projection assumed an incidental event that the replay did not earn.

## Repricing the next order

A five-hide bank can cover the entire first request. At ten hides the next quote has to compare trapless hunting to the full cost of making traps. A single recipe for the parent was incorrectly treated as evidence that its entire supply tree stayed fixed. A synthetic 100-second trap made the old second order cost 535 seconds. Resolving the trapless choice costs 75 seconds. Reversing the order now gives the same costs and bank debits. The test also exercises a hidden grandchild and a trap with no viable source.

A second regression came from multiplying an entire short trial. An assembly takes one second and needs one part. A batch of 100 parts takes five seconds. Scaling a 64-unit order to 100 yielded 107.8125 seconds. Whole batches cost 105 seconds. The provisional quote now draws real balances before calculating each shortage. It can still sample a large activity, but pays for whole batches and shop offers at each step. Another test starts with three parts and 75 coins, with five purchases still allowed. Each purchase supplies 20 parts and 20 of a second requested item. Assembling 99 units and supplying 99 of the second item should spend all 75 coins and leave four parts plus one of the second item. Requesting 101 of the second item fails. Run the tests in `mastery::supplies::batch_tests` and `--test mastery_supply_route_stability`.

The Ranking and calculator next-rank badges prefer a completed, funded and scheduled estimate for the same goal. A rate-only preview is labeled separately. Partial progress does not supply a finish time. Routes report mean idle time across the same successful paths used for the mean elapsed time. A representative timeline can differ from these means.
