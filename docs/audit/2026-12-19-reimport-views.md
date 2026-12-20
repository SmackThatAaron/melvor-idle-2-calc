# Reimport view fixes · 2026-12-19

- Combat Lab checks the target and gameplay fingerprint before simulating or saving an Auto-Equip recommendation. Tests cover removed gear, a profile switch and a catalog change at the same dungeon.
- Skill Methods uses exact ranking rows and Thieving advisories. Mixed-age tests cover both exact combat targets and enemy fallback. The Mastery tab preview also requires an exact hit.
- Calculator marks prior results stale, excludes them from live method data and disables baseline pinning. A regression cancels before the first fresh event.
- Mastery Rush binds the plan and age to the request. Failed refresh tests cover a labeled prior plan and a purchase that removes the old plan completely.

All 49 tests passed across the calculator, combat and rankings suites. `npm run typecheck` passed. Tests used synthetic profiles and mocked IPC. No separate Thieving regression or live save testing.
