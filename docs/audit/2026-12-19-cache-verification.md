# Simulation cache verification

Cache schema 16 invalidates reports produced with the previous engine and cache keys. Exact keys include the profile ID and game catalog identity. A native game fingerprint identifies the synced catalog. When that fingerprint is unavailable, catalog contents distinguish versions with the same namespace. A previous result is still available during a calculation for the same profile and request slot. It is marked as prior.

AFK keys now account for the effective verification trial count. Mastery Rush, quest, Seed Finder and Thieving keys preserve exact success cutoffs used by the engine. Seed Finder keeps the requested seed order in its key because the report presents the first occurrence of each seed in request order. Tests cover these inputs alongside profile isolation, catalog changes, bank-first versus self-supplied work and scoped Mastery task progress.

Prewarm owns its active key for the lifetime of the associated job. Completion or cancellation from an older profile or refresh can no longer clear the key of a newer job. Foreground views can continue to attach to a matching in-flight computation. Prewarm deduplicates remembered routes by the canonical request key and caches both bank and no-bank ROI when their top target is the same. The underlying backend channels still control cancellation and concurrency across distinct foreground jobs.

```sh
npm run typecheck
npm test -- src/lib/__tests__/simCacheAndGuides.test.tsx src/features/planner/__tests__/planner.test.tsx src/features/seeds/__tests__/seeds.test.tsx
```
