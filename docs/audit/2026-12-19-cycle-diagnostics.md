# Empty-bank cycle diagnostics, 2026-12-19

The baseline is the three supplied synthetic item sweeps (oE3uBH, A79ZYV, MjJQNk), each with 1,792 one-item goals, frozen skills and one trial per automatic route. The level 99 fixture unlocks plots and lands but builds no enclosures. These are simulator results. Reproduce selected trees with the installed catalog and no save.

```sh
cargo test --offline --release -p mi2-sim --test cycle_diagnostics -- --ignored --nocapture
```

## What the flag measures

At level 99, 117 reports flagged a cycle. Three completed (Small, Medium and Large Survey Findings). Among 114 incomplete reports the first short child was Charitable Gift of Ceedyr in 59, Fortified String in 19, Spider Silk in 18, Fortified Pitfall Trap in 5, Sand Wurm Hide in 3, Storm Dragonhide in 3, Torag Hide in 2, Rope in 2, Dragonrune Bar in 1 and Sourweed Herb Seed in 1. Beeswax had no short child. The sweep checks cycles before deaths, so 18 of these 114 also reported death. Neither lower level flagged a cycle. First short child is a depth-first observation and need not be the only blocker.

The calculator passes the request through start_chain_sim_core to the chain job. In chain.rs, select_source_for_node labels a fallback if any repeatable candidate cycles and no acyclic **Recipe** exists. This ignores viable gathering and other non-recipe alternatives. Plan construction ORs the flags across all nodes before simulation. PlanTable.tsx displays “Supply cycle” and the summary warns even for unused branches. Small Survey Findings completed with one output from Green Butterfly, while Fortified Butterfly Kit, Stick and Fortified Pitfall Trap all had zero demand. Stick was flagged even though Duskleaf Bush was selected. Beeswax likewise flagged three undemanded trap branches through flower seeds.

Keep rejected alternatives and overridden pins available for inspection. Distinguish those from a demanded supply path blocked by recursion. Compute the latter from actual trial demand and the reason feasible sources ran out. Preserve the existing recursion guards. A shortfall on a locked input alone cannot establish a cycle.

## Locks and empty slots

The level 99 standalone rows show all sources locked for Charitable Gift of Ceedyr and Dragonrune Bar (AstrologyMajorNodeUnlocked), Storm Dragonhide (AreaUnlock), Torag Hide (AgilityCourseStatistic) and Sand Wurm Hide (AgilityTechniqueLevel and ToolbeltItemEquipped across sources). Respect those gates. A locked gift says nothing about other ways to obtain a trap.

Fertiliser via Cow and Mealworm via Mealworm are the two level 99 no-action rows. Both traced to zero demand on every child. In passive.rs, partition_passive_slots enumerates built enclosures from the two assignment maps. Neither is populated by unlocking lands. Beeswax has the same issue. At 50 the 14 no-action roots are four Ranching and ten Farming targets with no synthetic facilities granted. At 1 Sheep accounts for Fertiliser and Wool. Report missing slots explicitly and exclude empty allocations from executable choices. Currently estimate_source_unit_standalone returns a finite billion-hour penalty for no slots, which can still win. Keep zero production on a sampled probe distinct from missing capacity.

## Confirmed route defect and minimal regression

Request one Fortified String at 99. Automatic Crafting selects Spider Silk from Black Fang Spider. Its Fortified Pitfall Trap recipe needs the ancestor Fortified String, so the resolver switches to opening Charitable Gift of Ceedyr and demands three unavailable gifts from bank. Spirit Strand succeeds. Output is zero with no death.

Change only the Spider Silk node loadout to a SelfSustain Basic Pitfall Trap. The same request crafts two traps and produces three strings. A Reinforced Pitfall Trap also works, crafting one trap and yielding three strings. Both complete without death. Pinning Spider Silk to Crafting Stall instead removes the loop but dies in this trial. Root-only alternative sweeps miss the working loadout entirely. A regression should require a funded automatic completion and no unavailable gift draw, allowing any feasible kit.

In chain.rs, effective_loadout_for_source sorts compatible traps by stock then descending sale value. find_endless_trap tests only for a directly unlocked source, so a recursive recipe qualifies. source_would_cycle checks direct costs and ancestor source IDs. The skill probe charges consumed slots at opportunity value while recursively pricing ingredients. The actual tree later expands SelfSustain dependencies. This mismatch hides procurement feasibility during selection.

For automatic setup, evaluate compatible traps against the current ancestor stack including the hunted item. Reject routes needing unavailable stock or a recursive input before comparing rates. Carry the chosen loadout into tree construction and key any reusable estimates by kit and ancestor validity. Preserve explicit loadouts, owned quantities and Trapless requirements. Price replacement consumption and check initial availability even when a probe consumes zero traps. A smaller fix is to retry other compatible traps on an unfunded subtree before accepting the gift fallback. Recheck Fortified Pitfall Trap as a root too, since its own recipe needs string. Do not assume every dependent goal will complete after this change.

## Lower levels and pinned alternatives

At 1 the other two no-action goals, Golden Egg Collectable and Small Survey Findings, each have only Wild Chicken unlocked. It needs a Snare or Trapless (Hunting 40 and Strength 30). All four Snare rows are unavailable. Show the missing trap instead of implying a runnable hunt. Rune Essence has only Mining Stone eligible and resolves to empty bank. The sweep found no successful pin. Check conditional bonus yield separately before treating that as a route defect.

The only successful root pins recorded in the supplied files were on death rows. Neither was a cycle or an input shortfall. Replaying both choices at 16 trials per stage with the same default request seed gave these completed trial counts.

| Level and item | Automatic | Pinned |
| --- | --- | --- |
| 99 MiningPotionP2A | Stone Mason 1/16 | Herbalist 2/16 |
| 50 PenrilHerbSeed | Herbalist 0/16 | Market Seed Stall 4/16 |

All remaining trials reported death in these runs. The two-trial screen overstates reliability. Report survival alongside speed and validate choices with more seeds before preferring either pin. The sweep checks at most eight eligible alternate recipe, gathering, passive or openable roots. An empty list cannot rule out nested fixes.
