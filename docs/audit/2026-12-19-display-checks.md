# Item display checks

Compared the frontend formatter with the food definitions in build 27492932 of [the item inventory](2026-12-19-item-effects.md). A one-off check mapped the extracted food fields to the item summary shape and compared all 57 base heals, 34 bonus scopes and 43 signed modifier amounts and units. All matched after the changes. This checks presentation only.

Owned Items previously omitted stats and returned no Cheeseburger for an accuracy search. It now displays and searches food effects and equipment ratings. With 12 banked and either zero or three consumable portions, Cheeseburger shows 887 base HP per portion, +1% max hit, 1% of max hit added to minimum hit and +5% accuracy rating. The selection and stock requirement applies to bonuses.

Glowing Soup, Mullet Stew and Combination Pizza previously showed additive chances as percentages. They now show +3, +2 and +20 percentage points respectively. Lasagna labels only the +45 protection as specific to Normal damage. Minnow Pie retains its Standard Dungeons restriction.

Verified with `npm run typecheck` and `npm test -- src/features/profile/__tests__ src/lib/__tests__/itemStats.test.ts` (23 tests).

## Equipment, toolbelts and special attacks

The item summary now carries separate optional display lines for equipped effects, toolbelt effects and special attacks. Native disclosure controls identify the item and section, and Owned Items searches the same lines. The summary distinguishes relative modifiers from additive percentage points, preserves skill, damage, actor and condition filters, and identifies charge events. Attack chances and base hit formulas describe the catalog before character modifiers. These checks do not measure combat outcomes.

On build 27492932 the filtered 1,792 items produced 314 equipment lines, 1,038 toolbelt lines (both counts include charge events) and 77 special attack entries. Serializing the full catalog index without icons or a fingerprint took 3,635,647 bytes versus 3,531,664 bytes after clearing only those three fields. The increase was 103,983 bytes (2.94%). Empty arrays are omitted. This measures uncompressed JSON size, not UI latency.

The installed test verifies Toxic Razors has two 70% normal damage rolls at a 0.3s interval and a 30% on-hit Poison chance against the target. Synthetic tests check seconds, additive and relative chances, scope, conditional charge consumption, searching and expanding the three sections. No saves were used.

- `MI2_ITEM_CATALOG=/path/to/MelvorBase.json cargo test --offline -p mi2-tauri --lib catalog_dto::item_effects -- --include-ignored --nocapture` passed all three checks.
- `npm test -- src/features/profile/__tests__/ownedItemStats.test.tsx src/lib/__tests__/itemStats.test.ts` passed all six tests. `npm run typecheck` passed.
