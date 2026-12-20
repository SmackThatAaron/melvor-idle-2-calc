# Owned shop upgrades and profile import

Inspected GamesByMalcs.Melvor2.dll (SHA-256 prefix `973be4e10fc6ac09`) with tools/inspect-dll and the extracted MelvorBase.json (`a4bf5dec9432f133`). All profiles and binary saves used for testing were synthetic.

## Applying an owned upgrade

ShopComponent.ReadFrom reads a signed count followed by a namespaced purchase ID for each entry. LoadBonuses passes each stored quantity to AddOrUpdateBonusesFromPurchase. Purchase requirements and buy limits apply at purchase time. Rechecking them during aggregation would incorrectly suppress owned bonuses on incomplete profiles. All 279 raw purchases with nonempty bonus bundles have a buy limit of one. A synthetic count of three tests multiplication independently of the shop UI.

The raw catalog has 365 component entries. The live filter removes UnlockBonfire (display level 121) and MoonscarredCraterRemoval (absent from the shop list). All 363 remaining entries produced the expected change in the matching aggregate, including category, tool, area, recipe and item contexts. The four global entries come from Auto Eat 2 and 3. Together they raise the trigger from 25 to 35 HP at 100 maximum HP and efficiency from 1.00 to 1.10. Gold Slayer Permit grants its 3% max hit bonus only on task. This verifies aggregation, not every downstream simulation or ranking.

## Import corrections

ShopComponent.OnSaveLoaded applies two migrations. ProcessToolRefunds removes 24 former axes, pickaxes and fishing rods and credits original costs once per ID. The filtered catalog omits those IDs, so the importer needs their historical costs before unknown-ID validation. A synthetic Copper Axe entry now returns 25 Copper Bars and 2,000 GP and leaves Copper Axe Head intact. The local catalog test compares all 24 mappings directly with raw costs.

ReimburseSprinklerGP credits fixed GP amounts for tiers I through IV on saves older than Alpha0_5_3 (version 6) and retains ownership. A version 5 profile with 100 GP and Sprinklers I previously stayed at 100 GP. Its expected balance is 1,000,100 GP. Versions 6 and 34 keep 100 GP.

## Reproduction

Set MI2_BASE_JSON to the local extraction and run both commands from the project root.

```sh
RAYON_NUM_THREADS=3 cargo test --release --offline -p mi2-sim --test owned_shop -- --include-ignored
RAYON_NUM_THREADS=3 cargo test --release --offline -p mi2-save --test owned_shop -- --include-ignored
```
