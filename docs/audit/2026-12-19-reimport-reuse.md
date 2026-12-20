# Selective reuse after reimport · 2026-12-19

## What changed

The shared profile fingerprint ignores source save version. It records the decoded profile schema, simulation cache version and game catalog identity. The decoder records source version as provenance. No workload reader was found in the Rust simulator or Tauri commands. The complete startup fingerprint still sees every bank change and every mastery counter so it can schedule checks.

Ranking, ROI, Mastery Rush and specific route keys share a copy-only bank projection. Prewarm and foreground callers already use the same builders, so no scheduler change was needed. IPC gets the original profile. Every ranking mode and mastery skill, both top-row ROI modes, quests and both depths of remembered specific goals remain eligible. Next retains the full profile and stays manual even on forced refresh.

## Dependency checks

- The catalog builder in `src-tauri/src/catalog_dto.rs` excludes capabilities, ingredients, upgrade roots, bait, feed, treats, rune costs, shop costs and other possible inputs across locked and unlocked providers from `planner_output_only`. Missing lists, schema warnings or unexpected profile versions keep full stock. Only positive counts on listed items can collapse to one. Consumable tags, explicit consumable quantities, gear, loadouts, compost selections, preferred sources and explicit item targets stay exact.
- Ranking in `runner.rs` prices recipe bursts from direct ingredients and sustainability from inputs and consumables. ROI compares steady-state rates, prices purchase costs and checks gear ownership. Neither report returns arbitrary starting output balances. Mastery in `mastery/supplies.rs` prices actual and preserved inputs, including hunting supplies. Finite GP sales in `chain/sales.rs` and `chain.rs` require a dedicated new harvest. Saved output stacks cannot pay for those sales. Revisit projection if saved stock becomes saleable for funding. Locks and purchases still gate exact and prior lookups.
- Specific goals retain the extra timeline balance check on both plans. Quest progression keeps all bank quantities because `quests.rs` returns exact counts for turn-ins and gain objectives, whose IDs are absent from the quest summary. Chain, schedule, combat, seeds and thieving keys retain their existing stock dependencies. Funding settings are unchanged.

## Synthetic regression

The mocked IPC test exercises the production prewarm loop with three mastery skills, one quest, one remembered item goal and Next history. Cold start made 12 calls. Timestamp and source version changes each made zero. Raising an unrelated output from two to three made one quest call. One Hunting counter repeated Hunting only. Increasing the goal stack refreshed quests and both route depths. Removing ownership, adding or increasing an input, changing locks, changing catalog identity and forcing refresh each made all 12 calls. No Next request ran.

Additional controls check exact versus prior results, target quantities, consumable and toolbelt stock, schema changes and absent catalog evidence. These are request counts with synthetic profiles. They do not measure Rust execution time or establish a live catalog hit rate.

`npm run typecheck` passed. `npm test -- src/lib/__tests__ src/features/planner/__tests__/planner.test.tsx` passed 56 tests in seven files. React emitted act warnings in view tests.
