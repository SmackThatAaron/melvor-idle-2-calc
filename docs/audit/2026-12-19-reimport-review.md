# Reimport cache review · 2026-12-19

Synthetic probe ran the actual TypeScript prewarm and cache modules in memory with mocked IPC, two mastery skills, a quest, one remembered item goal and Next history. Counts measure requests, not runtime. UI and Rust findings below are from code inspection.

## P1 · Avoid full background scans after small imports

- Cold start issued 11 calls. Timestamp alone issued zero. Increasing an already owned, non-consumable output-only stack from 2 to 3 spared both route passes but repeated **9 calls** (four rankings including no-bank, two ROI, both mastery skills and quests). One mastery counter then reran only its skill. Changing only source save version reran all 11. See `src/lib/simCache.ts:219-277,986-1038`, `src/App.tsx:983-1005`, `src/lib/prewarmCache.ts:189-265,438-581`. Chain and Combat Lab also key the entire bank on demand (311, 414). Source save version has no simulator reader. Drop it from simulation identity and test this sequence with call counters in `src/lib/__tests__/simCacheAndGuides.test.tsx:858`.
- Lowest-risk immediate reduction is to defer stale off-screen guides until requested, retaining exact hits and foreground priority. For further reuse, project quantities only where neither selection nor displayed balances depend on them. Keep ownership transitions, sale/funding, equipped supplies, locked alternatives and unknown schemas conservative. The planner checks reported leftovers separately (1059-1079). Its output-only list alone is insufficient for other reports.

## P1 · Prevent stale gear and safety results

- `src/features/combat/CombatLabView.tsx:224-237,313-318,336-340,501-524` invalidates pending Auto-Equip work on profile changes but keeps completed recommendations by target alone. Reimport without a previously owned weapon at the same enemy and the old override still enters the new simulation and can be saved. Bind the override to profile/catalog gameplay identity at creation and check it before constructing the request or saving. Test gear removal and same-target profile switch with a completed override.
- `src/features/calculator/SkillMethodsWidget.tsx:225-250,306-346,653-658` discards `isPrior`. An old combat XP row wins the first target match even with a fresh money row, and an old safe row can beat a fresh unsafe row by entity. Use exact rows for ranking and safety. Test mixed cache ages after a gear change.
- Rust shared brackets hash the effective fight loadout and Farming but omit other skill toolbelts (`crates/mi2-sim/src/combat/cache.rs:218-243,830-850,978-1175`). Spell gates evaluate profile requirements (`combat/tick.rs:1552-1554`), including skill-specific toolbelt quantities (`crates/mi2-data/src/requirements.rs:1040`, `profile.rs:970-1024`). A gate on a third skill can flip with an identical bracket key. Add a synthetic gated spell and compare warm versus cold after swapping that tool. Include resolved equipment requirement outcomes in the key or bypass affected brackets. No installed instance of this gate was verified.

## P2 · Keep prior reports visibly stale

- `src/features/calculator/CalculatorView.tsx:558-560,607-615,1423,1614` attaches the new request to a prior report, satisfying the identity check and enabling baseline pinning before refresh. Carry `isPrior` through the bundle and reject it in the match check. Test cancellation before the first fresh event.
- `src/lib/simCache.ts:658-675` rejects prior entries across purchases and sale locks, but `src/features/rankings/MasteryRushPanel.tsx:239-285,469-480,579` keeps mounted report state on a miss. After a purchase and failed refresh the old plan can still be labeled cached for current stats. Clear report and age on miss, retain explicit stale status on prior hits, and test a rejected refresh.

## Boundaries to preserve

Next history is skipped even on forced prewarm (`src/lib/prewarmCache.ts:255-258`). Manual runs bypass route cache. A new profile object expires the displayed Next result even for timestamp-only imports (`src/features/planner/PlannerView.tsx:134-136,251-266`). Compare semantic inputs if retaining that result, without auto-running Next. Specific route keys include depth, upgrade/setup limits and exclusions (`src/lib/simCache.ts:1043-1050`). Existing coverage includes zero limits and forced prewarm in `src/features/planner/__tests__/planner.test.tsx:279-293,503-526` and shop/lock lookup rejection in `src/lib/__tests__/shopCache.test.ts:11-40`.
