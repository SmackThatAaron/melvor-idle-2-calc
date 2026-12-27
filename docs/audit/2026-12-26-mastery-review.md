# Mastery route review · 26 December 2026

**The local planner now finds a funded Apprentice Angler route on both sides of the Woodcutting 2 gate.** On the synthetic empty-bank profile with Woodcutting 2, the fastest candidate averaged **7h 21m** and passed 24 of 24 deep trials. Before these changes, 8 of 24 trials finished and no candidate qualified. These are simulator estimates for the installed build. They do not establish a universal fastest route.

## Implementation and adversarial review

Two rounds of review with Neon changed how the planner handles incidental progress. A lucky pilot could turn a bonus drop into a mandatory stop on every replay, or leave a point in the starting total even when that replay missed it. [Rank checkpoints](../../crates/mi2-sim/src/planner/mastery.rs) now recount all tasks from each trial's actual history. When short, the planner prices additional work from the funded inventory and elapsed time. It separates combat order sizing from the fight used for validation. A fixed bulk order that falls short fails, and the staged route is evaluated separately. The existing validation threshold still applies.

| Check | Result after the changes |
| --- | --- |
| Fresh character, all 25 guilds | 0 ready rows in locked skills, down from 88. The [shared requirements](../../crates/mi2-data/src/lib.rs) also cover areas, dungeons and Slayer masters. A bank of 100 Raw Shrimp alone cannot open Cooking. |
| Apprentice Angler at Woodcutting 1 | The preview reports the unmet gate. The funded route trains Woodcutting first and finishes in 24/24 deep trials. Its 9h 36m estimate comes from a different route. The difference from the Woodcutting 2 case includes later route choices. |
| Shallow Pools, seed 42 | 251 casts for 200 qualifying catches, or 214 with Raw Shrimp priority unlocked. Junk still pays XP. A special on a junk cast adds no catch. |
| Fur Camo Hat | 9s for one completed craft and +3 steps. Station I saved 12s across 50 crafts on seed 42. Four skips left all 150 nominal steps credited. |
| Ten Golbins with Crush | +200 to both Strength and Hitpoints in 4,608 ticks. Only requested counters stop the fight. Committed mastery routes also observe supply fights and inherit linked counters before applying new events. Ordinary rate probes keep their narrower filters. |
| Ten Normal Tree cuts and 30 GP of value remaining | 30s in preview and replay, down from a 50s funded plan. With only five required cuts, Normal then Oak averaged 25.71s in deep replay. The preview's continuous estimate was 23.25s. |
| Alternative rewards | One sacrificed Stone Sword credits +11 value separately from 12 GP and adds no sword. A 200-craft Astral Offerings test also reconciles every helmet and gift. |
| Bush Overgrowth | One tree roll applies to eligible bushes together. Cutting Flax only consumes Flax charges. For six Flax, zero, one and three saved charges gave 12s, 10s and 6s respectively in both preview and funded replay. The existing modifier binding already worked. The missing pieces were recipient selection, persistence and finite duration. |

**Exposure stays tied to the installed catalog.** This run found 0 of 8 raw bonfires, 461 of 500 shop purchases and 16 of 32 imbuements available to the calculator before character-specific checks. Nothing in this patch enables hidden content. The [Leveling Guide](#leveling-guide-on-0121) now uses the same live catalog and guild thresholds.

**Limits.** [Overlap scoring](../../crates/mi2-sim/src/mastery.rs) estimates full and partial savings between selected groups, then reprices the remaining goals. It does not exhaustively search combinations. The preview estimates future Overgrowth charges and single-drop risk. Correlated drops, whole actions and changing unlocks can make funded trials differ. Some history gates still require the player to earn the prerequisite separately. The route time includes conditional work when needed. The displayed steps represent one successful trial.

### Original findings before implementation

The following table and numbered findings preserve the original measurements and proposals for comparison. The implementation results above supersede their descriptions of current behavior.

| Priority | What changes the answer | Evidence | First acceptance check |
| --- | --- | --- | --- |
| P1 | Skill access | 88 ready rows inside six locked skills on a new profile | No direct Fishing start before Woodcutting 2 |
| P1 | Fishing | 200 credited, 158 qualifying catches | Stop on catch 200 while still granting XP on junk |
| P1 | Beastcrafting | +1 after 3s, no craft and nothing spent | The first +3 arrives at 9s with a completed hat |
| P1 | Shared combat progress | 200 qualifying damage lost from the other guild | Both counters advance on the same ten kills |
| P1 | Joint route choice | 50s funded versus 30s feasible | Drop the Oak block and fund both tasks with Normal Trees |
| P1 | Rare drops | Apprentice Angler preview reachable, only 1/5 replays finished | Recover a missing drop or replace its points on each replay |
| P2 | Alternate rewards | 0 sword value under Sacrificial Anvil | +11 item value, no sword added, wallet handled separately |
| P2 | Astrology and Woodcutting | Tree roll and receiving bushes are modeled as the same target | One successful roll affects every eligible bush across switches |
| P2 | Newer leveling guide | Rank discovery omits access-only bonuses and estimates by task count | Price actual point deficits and unlocked activities |

Numerical examples are simulator outputs, calculated expectations or explicitly reduced counterexamples. None are timings from a player session.

## Scope and evidence

- I read the local Steam installation for app `3218350`, build **27559172**, extracted the base catalog to temporary storage and checked selected event handlers in the installed game assembly. I compared object definitions, `EntityConfig` registrations, display and action requirements, the calculator's filtered catalog and simulated execution. The diagnostic uses synthetic profiles. Some existing workspace regression tests additionally read local saves. No player data is included in this report.
- The working tree was based on `80609f4` (0.1.11) with pre-existing edits. I ran the same diagnostic against a clean archive of [origin/main at 177a54a](https://github.com/SmackThatAaron/melvor-idle-2-calc/tree/177a54ac01c611c5e414b0afc5c208252c5dd38b) (0.1.21, 25 commits ahead). Before implementation, the standard and deep diagnostic outputs matched exactly. The current implementation combines the local changes with 0.1.21. The guide checks below use that checkout. Relative source links below refer to the working tree.
- The [studio's Early Access update](https://news.melvoridle.com/what-weve-learned-so-far-in-early-access-and-whats-coming-next/) describes changes planned for task weighting and missing rewards. The [v0.11.9-alpha notes](https://news.melvoridle.com/game-update-v0-11-9-alpha/) discuss bait, Priority Fishing and Astral Runes progress. I used the installed rules for calculations. Announced changes and community guides are context.
- The [Mastery Rush panel](../../src/features/rankings/MasteryRushPanel.tsx#L170) requests a [preview](../../src-tauri/src/commands.rs#L613) and can also display a [funded route](../../src-tauri/src/commands.rs#L1236). [Imported counters](../../crates/mi2-save/src/lib.rs#L1083) feed [task scoring](../../crates/mi2-sim/src/mastery.rs#L4432). [Planner replay](../../crates/mi2-sim/src/planner/mastery.rs#L511) verifies earned points. The [route card](../../src/features/rankings/MasteryRushPanel.tsx#L244) prefers fewer switches [within 5%](../../crates/mi2-sim/src/planner/search.rs#L2324) when available. Compare the separate fastest time for a speed audit. A preview, a feasible replay and a globally optimal plan are three different claims.

## What can a player use?

**3,253 registered tasks across 25 guilds, 53 goal kinds and 10,908 points.** Of those tasks, 2,064 track actions, 1,014 evaluate conditions and 175 use triggers. There are 1,490 links between tiers. The installed `ActiveMasteryGuildTask` carries forward the higher linked progress on load. Reuse progress across thresholds, cap each task individually and award each tier's points once. Do not add parent and child counters together.

The installed `MasteryGuildComponent.GetPointsForRank` rounds **up** after multiplying the guild's total points by the rank fraction. Novice through Expert tasks pay 1, 2, 3, 5, 8 and 12 points. The 175 ranks use 0%, 5%, 10%, 20%, 40%, 65% and 100% for Initiate through Expert. See also [guild points](https://melvoridle.wiki/melvor-idle-2/mechanics/mastery-guild-points) and [rank effects](https://melvoridle.wiki/melvor-idle-2/guides/mastery-guild-ranks). Use the full registered denominator even when a specific player has locked tasks.

| Evidence from this build | Route consequence |
| --- | --- |
| 3,405 raw task definitions, 152 outside guild lists | Exclude 78 same-animal counts, 36 item statistics, 22 crafts, 5 tree cuts, 5 Agility shortcuts, 4 harvests and 2 pets. The [registry test](../../crates/mi2-data/tests/mastery_triggers.rs) passed. |
| Eight bonfires exist. `UnlockBonfire` costs 15,000 GP and has a purchase requirement of Firemaking 10, but its display requirement is 121. This is the only producer of `FlatBonfireUnlocked`. | The level cap is 99. The [existing filter](../../crates/mi2-data/src/availability.rs#L79) correctly leaves zero usable bonfires. Keep normal burning and independent Firemaking effects. |
| The Distillery category references level 60 but lacks a live path. Ring slot 2 and the unique Prayer slot require level 150. Sixteen imbuements require Magic 100–118. | Keep the [disabled IDs](../../crates/mi2-data/src/availability.rs#L10) and impossible-level checks. Filtered counts are 16/32 imbuements and 461/500 purchases, before profile checks. No usable Secret Cove or Mining global bonus recipe was found. |
| Of 150 guild rewards, 86 have a modifier bundle. Of the other 64, five open features and 59 have no evidenced benefit here. | All 50 Prime and Expert reward records lack bonuses. The other nine are Skilled Firemaking, Mining, Smithing, Farming, Beastcrafting, Agility, Hitpoints, Herblore and Slayer. Leave the Potion Decanter and Superior Slayer out. These ranks can still be targets. |
| `PrayerRank5` says “Coming Soon” but its Veteran Prayer requirement guards a +10% Prayer XP modifier. `MasteryGuildComponent.LoadBonuses` and its change handler apply qualifying bundles. | Read both the effect and the requirements. A text search would incorrectly exclude this bonus. Conversely, Skilled Angler unlocks Priority Fishing while the same description mentions a future location. |
| Each guild has a 12-point Expert pet trigger. | A missing pet blocks a guaranteed 100% route. Show points attainable without the pet, its probability over the proposed XP, and the remaining random objective. Avoid promising a deterministic finish. |

### A rank can unlock a new way to train

These are references from the installed definitions. Each consumer still needs its own level, location, purchase, materials or other requirements. The first five rows have no modifier bundle.

| Rank | Points | What to evaluate immediately on crossing it |
| --- | ---: | --- |
| Skilled Angler | 73 | Priority species selection at seven locations. Recompute good-catch and specific-item rates separately. |
| Skilled Crafter | 75 | Five shop trades. Compare purchase and crafting with real input costs. |
| Skilled Runecrafter | 59 | Six rune pack recipes. Veteran at 118 adds Elemental Rune Pack. |
| Skilled Chef | 88 | Seven recipe-base trades. Basic Dough costs one Bucket of Water and one Flour. A shop source can still consume scarce inputs. |
| Skilled Astrologer | 114 | Sixteen Aurora types. Handle activation and expiry before valuing time saved. |
| Skilled Fletcher / Hunter, Veteran Crafter | 66 / 96 / 150 | Ten, seven and eight additional rank-gated purchases respectively. Together with Crafter and Chef above, 37 shop entries reference guild ranks. |
| Veteran in each noncombat guild / Veteran Slayer | Varies / 140 | Seventeen toolbelt slot records and ten Slayer master records with block-slot requirements. Re-optimize equipment and task selection. |

Flag any change in these counts on a game update. Check registration, working producers and reachable display requirements before promoting a feature. Check the profile and exact state at action start separately.

## Original Mastery Rush and route planner findings

### 1. P1 · A recipe can be ready while its skill is locked

The [catalog imports skill access](../../crates/mi2-data/src/lib.rs#L2464). The [Fishing recipe requirements](../../crates/mi2-data/src/lib.rs#L1931) compose recipe, display, subcategory and location constraints. [Rate discovery](../../crates/mi2-sim/src/mastery.rs#L2347) and [Fishing execution](../../crates/mi2-sim/src/skills/gathering.rs#L736) use this narrower set. [The shared entry check](../../crates/mi2-sim/src/skills/mod.rs#L2688) only evaluates the requirements it receives.

On a default profile I targeted Initiate to inspect today's rows before projecting progression. Of 24 gated skills, six have ready rows even though the parent check fails. Cooking 14, Firemaking 19, Fishing 15, Fletching 6, Mining 21 and Smithing 13 sum to **88**. Some preparation could earn a prerequisite. This count measures disagreements in the ready list.

I then varied only Woodcutting 1 versus 2. Both full Fishing previews quoted 30,502.96s. For a smaller control I retained only `FishingTask7`, changing the rank denominator intentionally. Both funded routes started Shallow Pools directly and took 1,196.86s on average. The Woodcutting 1 case proves a missing prerequisite in execution independently of the full route's random drop problem.

**Change.** Apply the skill gate when proposing, preparing and committing an activity. If a precursor is allowed, fund it once and evaluate again after it runs. Otherwise explain the missing history, level or kill count. Keep an explicit hypothetical preview available. Test banked Raw Shrimp versus 20 earned by Fishing, and two characters with equal cash but different sale histories.

### 2. P1 · Fishing counts casts instead of qualifying catches

`ActiveFishRecipeGoal.IsEventValid` requires the matching recipe and a non-null, non-junk primary item. `FishingActionComponent` grants XP on every cast. Selling the junk automatically for GP still leaves a junk event. A special drop does not rescue a junk cast. Doubling a good catch leaves it at one qualifying event. The [Fishing guide](https://melvoridle.wiki/melvor-idle-2/skills/fishing) and [roll description](https://theindex.gg/melvor/wiki/skills/fishing) give useful context for the two rolls.

[The simulator](../../crates/mi2-sim/src/skills/gathering.rs#L774) increments completions before the roll. [Task credit](../../crates/mi2-sim/src/skills/mod.rs#L2058), [the task stop](../../crates/mi2-sim/src/skills/mod.rs#L1321) and [the preview](../../crates/mi2-sim/src/mastery.rs#L3515) use that count. **56 of 69** registered spot tasks have base chances below 100% (19 at 80%, 37 at 90%, 13 at 100%).

- Shallow Pools, seed 42, Woodcutting 2, no bait, no bonuses. The 200-progress stop fired at 1,202.15s with 158 Raw Shrimp and 42 Junk. This setup has a fixed one-item catch. Only 158 events qualify.
- For 200 good catches at 80%, the mean is 250 casts. At the unmodified six-second nominal mean that is about 25 minutes versus 20, or **25% more time**. The single seeded draw is separate from this expectation.
- With fish chance `p`, junk reroll `r` and probability `q` of the priority roll hitting the chosen fish, the good-catch probability is `q + (1 − q) × (p + (1 − p) × r)`. For a valid choice, `q` is `p` times that species' normalized weight. Otherwise it is zero. At a one-species spot with `p = 0.8` and no reroll, Skilled Angler can raise the probability to 0.96, about 208.3 casts per 200 catches. Do not apply this option while earning the rank that unlocks it.

**Change.** Add a qualifying-catch counter after primary resolution. Use it for stops, credited progress and rates. Keep casts for timers, XP and bait consumption. Test priority on/off, a doubled fish, junk converted to GP, a special drop on junk, and the last charge of bait.

### 3. P1 · Beastcrafting grants steps on recipe completion

All 86 `ArtisanCompleteStep` tasks belong to Beastcrafting, 86 of its 111 tasks. `ActiveCompleteStepGoal.GetProgress` listens to `RecipeCreated` and adds the recipe's nominal step count. [Artisan execution](../../crates/mi2-sim/src/skills/artisan.rs#L300) records physical work. [Task credit](../../crates/mi2-sim/src/skills/mod.rs#L2089) and [rate estimation](../../crates/mi2-sim/src/mastery.rs#L2875) currently use that work count. See [artisan mechanics](https://melvoridle.wiki/melvor-idle-2/mechanics/artisan) for the player-facing distinction between steps and recipes.

| Fur Camo Hat, `BeastcraftingTask25`, seed 42 | Simulator | Installed rule |
| --- | --- | --- |
| Ask for one additional unit from a fresh craft | Stops at 3s with no hat or ingredient debit | Finish all three steps at 9s, settle the craft and credit 3 before capping |
| 50 hats, no station | 450s, 150 progress | 150 progress |
| 50 hats, Station I, four skips | 438s, 146 progress | 150 progress in the same 438s |

The one-unit case tests the delta API. The 50-hat case reaches the real 150-unit milestone and demonstrates why an upgrade can look worse than it is.

**Change.** Keep physical steps, nominal completed steps and skipped steps separate. Emit nominal steps once with completion, alongside XP, ingredients and output. Preserve the six Smithing skip goals. Update the [partial craft regression](../../crates/mi2-sim/src/planner/supplies/artisan_tests.rs#L5) so a six-step goal on five-step recipes requires the second completion. Keep the existing stock reservation protection.

### 4. P1 · A fight can advance several guilds at once

[The tracker constructor](../../crates/mi2-sim/src/combat/guild.rs#L183) observes the requested guild and explicitly required task IDs. Without either, it returns no tracker. [Combat planning](../../crates/mi2-sim/src/planner/combat.rs#L408) passes one skill and [the ledger](../../crates/mi2-sim/src/planner/mastery/fight.rs#L510) can credit only the returned increments. The game activates all incomplete eligible listeners. This affects active counters even when XP, kills and loot are correct.

With a Stone Mallet and Crush, seed 42, ten Golbins took 4,608 ticks every time. `StrengthTask9` requires 2,000 Crush damage to level 1–9 enemies. `HitpointsTask9` needs 9,000 damage in the same band without the stance condition.

| Observation filter | Strength progress | Hitpoints progress |
| --- | ---: | ---: |
| Strength | 200 | absent |
| Hitpoints | absent | 200 |
| None | absent | absent |
| Both qualifying listeners on these hits | 200 | 200 |

**Change.** Separate the counters that stop a fight from those that observe it. For committed fights, including supply gathering, select all matching counters once per target and loadout. Re-evaluate changing conditions at the event. Apply progress to every affected guild before choosing another block. Charge food, ammunition, runes, prayers and time once. Test switching away from Crush to invalidate only the Strength counter. Exclude unsafe routes even when they would advance many tasks.

### 5. P1 · Choosing a winner per task can throw away the fastest route

[Activity matching](../../crates/mi2-sim/src/mastery.rs#L3562) first keeps a winner per task. [The dynamic program](../../crates/mi2-sim/src/mastery.rs#L4985) groups the resulting rows by activity. [Incidental progress](../../crates/mi2-sim/src/mastery.rs#L4063) helps once an activity runs. It cannot remove time spent on an earlier block that later work makes unnecessary.

I reduced Woodcutting to two installed tasks and required both. A level 10 character starts at 190/200 Normal Trees and 124,970/125,000 GP of item value. Oak wins the standalone value comparison. Normal is mandatory for the cut count.

| Plan | Simulated time | Result |
| --- | ---: | --- |
| Mastery Rush preview | 47.74s | Predicts both |
| Fastest funded, five trials | 50.00s | Oak followed by Normal |
| Fastest funded, 24 trials | 48.92s | Same order |
| Directly replay ten Normal Trees | 30.00s | +10 trees, ten logs worth +30 GP of item value |

This is a **40% reduction in this small standard case**. It disproves optimality for the search strategy. It does not estimate average savings for an account. The goal measures item value, so selling the logs would be unnecessary.

**Change.** Try deleting each selected block and swapping adjacent blocks. Replay from the last unchanged state and retain a change only if all constraints still hold and elapsed time improves. Next, retain alternatives that contribute to several tasks even when another method wins one rate. Score progress toward every remaining threshold, including materials, XP and other guilds. Also test a short trip to the next unlock while the current route is already feasible. [The existing fallback](../../crates/mi2-sim/src/mastery.rs#L5469) is too late to compare every profitable detour.

### 6. P1 · A rare drop needs a fallback when the expected item never arrived

With the full 116-task Fishing guild, Woodcutting 2, empty bank and no optional upgrades, Apprentice Angler needs 19 points. The preview marked it reachable in about 8h 28m. The funded planner returned **zero validated routes**. One of five standard replays and eight of 24 deep replays finished. The reported shortfall was `FishingTask76`, one Pearl Clam. The rejection message identifies one failed objective. Other seeds may have fallen short elsewhere.

Calm Shallows has a 0.5% base special roll for that item. At 200 independent unmodified rolls the expectation is one, yet `0.995^200 ≈ 36.70%` of runs have none. It takes 598 such rolls to pass 95% for at least one. This calculation illustrates risk. The route also has other tasks and can earn bonuses.

[Preview credit](../../crates/mi2-sim/src/mastery.rs#L4063) uses elapsed time times a rate. [Route construction](../../crates/mi2-sim/src/planner/mastery.rs#L680) can replan around observed progress, but [validation](../../crates/mi2-sim/src/planner/search.rs#L2173) replays an already chosen sequence. The final points check correctly prevents a false success.

**Change.** Record a conditional decision at the next check-in. If the drop is absent, compare continuing at the spot against the cheapest other point, including a task already partway finished. Stop when the rank is earned. Reprice supplies, passive overlap and the remaining AFK window per branch. Validate on fresh seeds with the existing safety and completion rules. Report completion fraction and time distribution. Do not lower the threshold to make the route appear.

### 7. P2 · Sacrificed products still have mastery value

The installed `ArtisanActionComponent` sends a primary quantity and a component item event for the first modified product when an alternative reward pays. `ActiveGainItemValueGoal` listens to both the inventory and component. [The simulator's value calculation](../../crates/mi2-sim/src/skills/mod.rs#L1982) only sums banked products and byproducts. [Rate discovery](../../crates/mi2-sim/src/mastery.rs#L2717) also needs to consider eligible modes.

With Iridan Major 1 and two Stone, an ordinary Stone Sword took 4s, produced a sword and earned +11 on `SmithingTask88`. Sacrificial Anvil took the same 4s, gave 12 GP on seed 42, produced no sword and earned **zero**. The expected item-value event is **+11** for the sword's sell value. The rolled 12 GP belongs in the wallet. The six Smithing value goals are susceptible.

**Change.** Track the qualifying value event separately. Never fabricate bank stock, lifetime item gains or a resale opportunity. Pair regular and alternative modes under a value goal, a create goal and an actual item requirement. Check Ceedyr Major 4 Astral Offerings for eligible Beast Weapons and Armour on the same event path. That second mode has not been independently reproduced.

### 8. P2 · Overgrowth moves from Trees to Bushes and survives a switch

The [Astrology overview](https://melvoridle.wiki/melvor-idle-2/skills/astrology) describes the broader progression system. The exact source and recipients come from `DeedreeMajor1`, `BushOvergrowth`, `WoodcuttingActionComponent.RollOvergrowthEffects` and `WoodcuttingTree` serialization in this build.

1. An eligible **Tree** hit rolls 8% with Deedree Major 1. A single success gives a stack to **each** bush passing its requirements and display checks at that time. The receivers are Flax at 5, Ambervine at 20, Spikemoss at 50 and Duskleaf at 80.
2. Reapplications extend the number of covered cuts. One stack is consumed on a full cut of that receiver. While active, the relevant product, on-hit and on-cut quantities receive +1 where applicable. Eight stacks do not mean +8 on every item.
3. At fixed unlocks, 100 eligible tree hits generate eight expected stacks per unlocked bush. This can help Stick tasks `WoodcuttingTask82–85`, item value and ingredient gathering. It grants no extra cut events.

[The chance calculation](../../crates/mi2-sim/src/skills/gathering.rs#L115) filters by the receiving category on the current recipe. The [local map](../../crates/mi2-sim/src/skills/gathering.rs#L176) restarts for each target and [the roll](../../crates/mi2-sim/src/skills/gathering.rs#L238) also checks the current category. I found no corresponding per-bush import in the save reader. This is a source trace, without a measured route saving.

**Change.** Import and carry per-receiver charges through the profile, ledger and cache. Preserve the existing placeholder binding for the receiving recipe. Test a guaranteed roll at level 20, one cut of Flax, a save/reload and a later Spikemoss unlock. Ambervine should still have its stack. Spikemoss should have none.

## Leveling Guide on 0.1.21

The [original guide](https://github.com/SmackThatAaron/melvor-idle-2-calc/blob/177a54ac01c611c5e414b0afc5c208252c5dd38b/crates/mi2-sim/src/planner/guide/unlocks.rs#L1463-L1593) skipped ranks without a modifier and estimated large or combat plans from task counts. Its remaining mastery work always followed the same order. The updated guide uses the following checks.

| Check | Result |
| --- | --- |
| [Guild cost and discovery](../../crates/mi2-sim/src/planner/guide/unlocks/guild.rs) | The guide uses the same task progress, linked counters, condition goals and rounded thresholds as Mastery Rush. Six one-point Fishing tasks leave 13 of the 19 Apprentice points outstanding. All five access-only Skilled ranks in the table above appear, including the rank guarding the 16 rare Aurora events. |
| [Optional upgrades](../../crates/mi2-sim/src/planner/guide/beam.rs) | Earlier ranks are part of the quoted path. The guide screens by potential time saved per missing point, prices up to four competitive guild paths per pass with Mastery Rush, and checks the setup budget. The replay must earn the rank. The summary charges the remaining work actually performed. Explicit rank goals still run with zero optional upgrades. |
| [Priority Fishing](../../crates/mi2-sim/src/planner/guide/matrix.rs) | In the installed Shallow Pools check, the guide has only the default option before Skilled Angler. After unlocking it, the guide also considers priority species including Raw Shrimp. Final execution checks the location and product again. |
| [Order of mastery goals](../../crates/mi2-sim/src/planner/guide/validate/mastery.rs) | In a reduced, empty-bank test, both skills start at level 20. Only the Shallow Pools task and the Shrimp cooking task remain, with the latter shortened to 50. Cooking first finished only Fishing after 25 minutes. Fishing first finished both in about 27 minutes 39 seconds. This demonstrates a completion improvement. The incomplete route cannot be used to calculate a speedup. |
| [Concurrent passive work](../../crates/mi2-sim/src/planner/guide/passive_lane.rs) | A synthetic one-hour crop finishes during a two-hour Mining order. Both goals finish in two hours and consume one seed. Disabling bank stock leaves Farming unfinished. Independent checks reject a missing plot, a seed reserved for active work, a seed available only at the end and a check-in after the block. |
| [Paid replay](../../crates/mi2-sim/src/planner/guide/validate.rs) | Combat and Slayer credit qualifying guild events only after a successful ledger commit. Trial seeds vary across validation runs. A rejected upgrade stays out of the route summary. |

**Search limits.** The guide compares the existing order with a producer-first option inferred from live recipe inputs. Both use the same pilot seed. Completion takes priority over duration. The chosen policy is fixed for the independent validation trials. The planner does not enumerate every permutation or prove the shortest possible route. During active mastery work it can overlap one stocked recommendation per passive skill when the existing passive lane is free. A new unlock alone never grants free materials, a future Aurora proc or unavailable content.

## Guild-by-guild checks

The gates below are the installed navigation requirements. “Earn” means the named source statistic. Having a similar item in the bank may be insufficient. Each recipe and area can add requirements. The last column identifies the unit or interaction to optimize and recheck. It does not assert that every listed interaction is broken. See the [starter progression guide](https://allthings.how/melvor-idle-2-beginner-guide/) for player context.

| Guild | Tasks / points | Parent access | Interaction to preserve or test |
| --- | ---: | --- | --- |
| Woodcutting | 113 / 413 | Open | 40 cut, six damage and six instant-cut tasks. Share hits, full cuts, value and material production. |
| Fishing | 116 / 361 | Woodcutting 2 | Separate good catches, XP casts, quantity, bait, priority and rare drops. |
| Firemaking | 63 / 215 | Earn 50 Normal Logs from Woodcutting | 36 burn tasks. Price log supply and preservation. Ameria Major 3 and 4 relate to Meteor Shower, Starfall and Fireflies independently of bonfires. |
| Mining | 98 / 341 | Woodcutting 2 | 73 rock and six early-break tasks. Compare break rate and ore yield independently. |
| Smithing | 86 / 294 | Mining 2 | 50 recipe-count tasks, six skip tasks. Make the Stone Sword needed for combat before sacrificing output. |
| Cooking | 144 / 440 | Earn 20 Raw Shrimp from Fishing | All 125 recipe goals use output quantity. Fund raw food, proficiency, failure and preserved quantities. |
| Crafting | 133 / 375 | Woodcutting 5 | 49 create goals count crafts. A quantity improvement can help item goals and downstream snares without adding crafts. |
| Fletching | 120 / 326 | Kill a Golbin | 107 item statistics. Match the producer and credit ammo for later Ranged work. |
| Runecrafting | 77 / 293 | Mining 8, Crafting 5, kill five Mind Golbins | 11 create goals count crafts, five use quantity, 28 goal-category tasks use quantity. Reprice packs and Magic supplies. |
| Farming | 122 / 411 | Earn one Bird Nest from Woodcutting and find three Potato Seeds | 47 harvest tasks. Plot harvests and output quantity differ. Schedule seed prep, occupied plots, last partial wave and check-ins. |
| Ranching | 136 / 512 | Earn 200 Normal Logs and 20,000 GP from sales | 30 same-animal tasks, 52 animal statistics and six petting tasks. Account for occupied pens, feed, condition and timers. |
| Hunting | 129 / 477 | Crafting 3 and craft five Basic Snares | 32 baited, 32 without a failed attempt and 35 location goals. A baited first success can overlap. Verify bait consumed, replacement traps and actual species. |
| Beastcrafting | 111 / 347 | Hunting 15 and trap one Bushland Rabbit | Price the whole craft and Hunter materials. Compare station skips and preservation. See [Beastcrafting unlocks](https://melvoridle.wiki/melvor-idle-2/guides/beastcrafting-unlocks-and-hobforge-gloves). |
| Herblore | 209 / 576 | Woodcutting 5, Farming 5, Crafting 10, harvest Penril Herb | 138 potion-group and 30 category goals use quantity. Filter potency and account for 28 preservation tasks. |
| Thieving | 171 / 529 | Cooking 10 | 74 target-type tasks and 80 item statistics. Respect location, success, stun, food and lethal-hit checks. |
| Agility | 72 / 280 | Cooking 15 | 25 technique levels, five technique-count and 24 course statistics. Distinguish skipped obstacles, courses, arenas and purchase history. |
| Astrology | 135 / 569 | Woodcutting 8 **or** Farming 5 | 48 major and 48 minor unlock-count goals plus 20 event statistics. Use downstream benefit to break ties between purchases. |
| Attack | 160 / 551 | Combat gate below | 129 kill tasks. Match enemy, level, style, armour and actual kill timer. |
| Strength | 135 / 393 | Combat gate | 66 damage, 34 single-hit and ten effect-application tasks. Stance and damage thresholds can favor different setups. |
| Defence | 204 / 696 | Combat gate | 102 kill and 51 evade tasks. Receiving more safe attacks can beat maximum kills per hour. |
| Hitpoints | 112 / 352 | Combat gate | Credit actual damage, healing, lifesteal, effect damage and ward separately. Do not substitute nominal food healing. |
| Ranged | 187 / 708 | Combat gate | 136 kill and 12 timed-kill goals. Include ammo prep and preservation. |
| Magic | 184 / 693 | Combat gate | 131 kill and 15 timed-kill goals. Include rune acquisition, spells and only accessible imbuements. |
| Prayer | 133 / 408 | Combat gate | 51 spending tasks, 34 Combat-sourced item statistics and conditional damage/evades. Honor each task's base or modified cost flag. |
| Slayer | 103 / 348 | Combat gate | 54 damage and 36 master statistics. Distinguish current assignment, master completions and block slots. |

**Combat gate for all eight guilds.** Earn one Stone Sword through Smithing and ten Shrimp through Cooking. There are 846 combat-related active goals with condition lists. Keep the existing [condition matching](../../crates/mi2-sim/src/combat/guild.rs#L26) for enemy level, style, stance, armour, ward, Slayer and Prayer cost when expanding observation.

**Example opening to compare.** From a fresh character, use Normal Trees toward Woodcutting 2, 50 logs and the cut/value tasks. Compare opening Fishing and Mining immediately against finishing the log milestone. Fishing feeds Cooking, Mining feeds Smithing, and together those branches open combat. A Golbin kill then opens Fletching. These are dependencies and candidate stopping points. No universally fastest fresh-account sequence was established.

## Original implementation proposals and longer-term checks

1. **Make the preview and replay use the same units.** Centralize access and the event-to-goal mapping. Carry counts for casts, qualifying catches, completed crafts, nominal steps, skips, actual output, item value and wallet deltas. Record progress from all paid preparation. Re-evaluate skills, ranks and effects at the first action that earns them. Test a long job crossing Apprentice against the same job split at the crossing. The [current skill summary](../../crates/mi2-sim/src/skills/mod.rs#L1690) and [planner milestone](../../crates/mi2-sim/src/planner/mastery.rs#L811) make this boundary worth checking. Its time impact remains unmeasured.
2. **Recover wasted work before expanding the search.** Start with the current route. Delete, shorten or reorder blocks, preserving the same initial profile, settings and paired seeds. Keep the quickest funded result, then choose the fewest switches within `1.05 × fastest` using unrounded times. Label both clearly. Recheck any changed purchases, check-ins, exclusions or safety constraints after refinement.
3. **Compare groups of activities at decision points.** For each target, loadout and reward mode, retain progress toward all applicable tasks along with resource balances and elapsed time. Discard a candidate only if another is at least as good on all relevant outcomes and no more expensive. Branch at the next task, unlock, rank, supply depletion, check-in or passive completion. Reuse the existing ledger. Compare a bounded set of promising continuations against exhaustive enumeration on tiny two-to-four-task fixtures. Track time lost against the exhaustive answer and solver latency separately.
4. **Measure uncertainty where it matters.** Simulate the selected recovery policy on independent seeds. Retain the [95% route check](../../crates/mi2-sim/src/planner/search.rs#L2229) and separate block supply and survival checks. Five trials effectively require five successes, and 24 require 23. Neither establishes the true probability to high precision. Include a larger holdout for borderline choices. Report completion fraction, median and slow-case time with the failures visible.
5. **Price temporary effects as optional.** [Node planning](../../crates/mi2-sim/src/mastery/training.rs#L405) uses the first eligible nodes for a count, [in catalog order](../../crates/mi2-sim/src/mastery/training.rs#L478). Compare equal-cost choices by downstream savings. For Auroras, [the simulator handles pre-activated charges](../../crates/mi2-sim/src/skills/mod.rs#L1209). I found no incoming roll in that path. The installed `RareEventsComponent.Tick`, `RareBonusesEvent.CanOccur` and [Aurora guide](https://melvoridle.wiki/melvor-idle-2/events/astrology-aurora) distinguish pending from activated. With Skilled Astrologer and an empty slot, one eligible active skill has a 0.00069 roll per minute, about 28.2% for at least one in eight continuous hours. Base charges are 180. Farming and Ranching lack these events. Only value the bonus after activation at a feasible check-in. Show the route without a lucky event as the baseline.

## Reproduction and test coverage

Run the [read-only example](../../crates/mi2-sim/examples/mastery_review.rs) from the repository root on a machine with Steam's game files and cached Cargo dependencies. It uses the existing installed-catalog fixture. It prints observations without making current failures into permanent expectations.

```sh
cargo run --offline --release -p mi2-sim --example mastery_review
cargo run --offline --release -p mi2-sim --example mastery_review -- --deep
cargo test --offline --release -p mi2-sim --example mastery_review --test mastery_events
cargo test --offline --release -p mi2-sim --lib -- guide::
cargo test --offline --release -p mi2-sim --test guide_solver
cargo test --offline --release -p mi2-data --test mastery_triggers -- --include-ignored
cargo test --offline --release -p mi2-sim --test catalog_funded guild_ -- --ignored --nocapture --test-threads 1
```

The [event checks](../../crates/mi2-sim/tests/mastery_events.rs) and [route reproductions](../../crates/mi2-sim/examples/mastery_review.rs) include the new regressions. All six installed guild checks passed after implementation, including 552 isolated item routes. The stocked census on 0.1.21 counts 153 complete, 2,845 ready, 209 locked and 46 manual or random goals. Synthetic high-level fixtures now include the navigation history required by the game.

On 0.1.21 the release workspace passed 1,569 tests in the final run. The long analytical drop-rate comparison passed separately in the 43-test schedule and optimizer suite. Five new guide checks cover live point thresholds, Priority Fishing, producer order, concurrent harvesting and supplies at launch. The eight event checks and four example regressions also passed. Clippy with warnings denied, all-target checks, parity, fuzz tests, the TypeScript typecheck, 298 frontend tests and the production build passed. Vite reported a large JavaScript chunk.

### Baseline testing before implementation

- Standard and deep output each matched byte-for-byte across the two source trees. Direct skill and combat probes use seed 42. The route planner chooses its own trial seeds. No optional upgrades or setup hours were allowed. The two isolated scenarios retain the original game recipes and intentionally reduce the task list. The full Fishing run and 25-guild census use the complete registered set.
- Both trees passed all six selected installed-catalog checks. The [item route test](../../crates/mi2-sim/tests/catalog_funded/mastery.rs#L158) exercised all **552** item-statistic tasks across 13 producers, each one unit short on a stocked profile. It isolates each task. It does not prove starting access, accuracy of multi-task routes or global optimality.
- The [stocked census](../../crates/mi2-sim/tests/catalog_funded/guild.rs#L86) reported 152 complete, 2,853 ready, 202 locked and 46 manual/random locally. The newer version had 2,846 ready and 209 locked, with the same other counts. The seven differences were Palace Vault Thieving rows. Both had 25 pet and 21 single-hit rows in the manual/random group. These are fixture outcomes. Do not treat a lock as proof that content is unreleased.
- For example, all 33 timed kills were locked on that fixture. The [combat control](../../crates/mi2-sim/tests/catalog_funded/combat.rs#L8) supplied five Fells tasks and validated `AttackTask120` in Venom Pit. Its four kills took 62.40s total. The 127.94s condition measures the boss's spawn-to-kill interval, independently of time spent elsewhere in the dungeon.
- Local passes included 87 mastery library tests, 37 passive mastery, five mastery shop, three Herblore, three data registry/trigger and 101 focused UI tests. Installed-only cases used `MI2_BASE_JSON` pointing to the temporary extraction. The example passed rustfmt and Clippy with warnings denied. TypeScript and the Vite build passed with bundling warnings. On the newer archive, 93 mastery library tests, 123 planner tests and six guide tests passed. The library filters overlap. I did not run the entire workspace suite.
- The build comparison covers the printed scenarios. The source traces and census do not prove every combination of stats, history, manual actions or offline progress. The next gameplay measurements should compare actual catch and craft counters, simultaneous damage, and a bush switch in a controlled session on the same game build.

For future comparisons, the SHA-256 digests were `a4bf5dec9432f133c4d3d09251b53ccbb041ab4e1e5be327258befdc85de636a` for the extracted base catalog and `68f211b9bc22bab6420fd037308e4fa54d32e7b6815d8025a09bbdbc3c75dc48` for the installed game assembly. No extracted game files or personal data are included.
