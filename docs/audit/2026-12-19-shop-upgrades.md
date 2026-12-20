# Shop purchases and funded routes · 2026-12-19

Read-only source audit of the local MelvorBase.json extraction (SHA-256 prefix `a4bf5dec9432f133`) and installed Linux GamesByMalcs.Melvor2.dll (`973be4e10fc6ac09`). No saves or gameplay trials. Rust observations describe the working tree during concurrent development.

Regenerate [the 500-row census](2026-12-19-shop-upgrades.csv) with `python docs/audit/shop_census.py /path/to/MelvorBase.json` and redirect stdout. JSON columns omit the MelvorBase namespace. Consumers include raw definitions even when detached. Status reconstructs the shop filter for this build from EntityConfig, category membership, level gates and the disabled ID. It does not imply player eligibility.

## What can be bought

Of 500 definitions, 462 are in Shop.Purchases. The detached 38 include 24 legacy axe, pickaxe and rod tiers, 13 item offers (including every limit of 50 or 2,000) and MoonscarredCraterRemoval. UnlockBonfire has a level-121 display gate and is disabled in mi2-data. The remaining 461 split as follows.

| Live kind | Count | Implication |
|---|---:|---|
| Populated modifier bundle | 277 | One each. Includes 65 bank capacity upgrades. A collected modifier need not affect route time. |
| Empty bundle | 4 | GrainMill and three hoppers grant access via counts. |
| No bundle or items | 30 | 17 linked distractions and 13 other unlocks. |
| Item offers | 150 | Unlimited. 80 allow bulk selection, 70 do not. Four multi-output packs require crediting all products. |

131 cost items alone, 139 currencies alone and 191 both. Currency sets are 303 GP only, 22 Slayer Coins only, 5 both and 131 neither. Copper, Silver and Gold Slayer Permits plus CombatToolbelt and ExtendedCombatToolbelt1 require both currencies. No currency payouts.

## Binary rules

Recheck with tools/inspect-dll using `--decompile` on GamesByMalcs.Melvor2.Components.Shop.ShopComponent, ShopPurchaseCondition and Triggers.PurchaseBoughtTrigger in that namespace, plus GamesByMalcs.Melvor2.Entities.Shop.ShopPurchase.

- ProcessPurchase checks purchase Requirements. ReadyToBuyPurchases also tests DisplayRequirements and remaining capacity. The calculator's effective_shop_purchase_requirements additionally combines category requirements and display gates (MQ7 for six QuestRewards offers). Keep UI reachability separate from the transaction check.
- CapPurchaseQuantity clips positive orders to the remaining positive limit. Zero means unlimited. ShopPurchase defaults an omitted limit to one while RawShopPurchase defaults to zero. All 500 specify the field.
- GetPurchaseCosts and AddProvided multiply each line by actual quantity in one InventoryWalletTransaction. No shop discount, prior-count price scaling, tier replacement or override appears in this path. Slayer PercentRerollCost affects tasks. Higher tiers have independent IDs and prices.
- Success increments the counter, updates the purchase's bonuses using the cumulative quantity and emits PurchaseBought. LoadBonuses restores each owned entry. ShopPurchaseCondition compares count >= Amount. No ShopPurchaseBought trigger records appeared in Objects. No live shop modifier uses Scaling or CombatEffect. GoldSlayerPermit alone has a conditional modifier (+3% max hit while FightingSlayerTask). AutoEat2 and AutoEat3 each add 0.05 to both global threshold and efficiency.
- Across purchase requirements and display gates there are 388 level, 187 purchase, 37 guild rank, 19 dungeon statistic, 12 quest, 9 Slayer master statistic and one demo condition. All are AND. The 187 count checks cover 174 purchases, all requiring one. Deduplicate repeated checks across display and purchase groups. GrainMillQualityHopper requires the mill twice in the data but buys it once.

## Calculator and routing gaps

mi2-data raw.rs and lib.rs retain costs, provides, bulk, limits and both condition groups. availability.rs filters the shop. acquisition.rs indexes item offers, chain.rs rounds buys up and records all outputs and costs, and planner/ledger.rs replays counts. stats.rs applies owned bundles by count without rechecking original eligibility and derives linked distraction bonuses by location. Imported counts should survive later gate changes.

- planner/purchases.rs discovery seeds bundles and linked distractions. It can recurse through purchases and levels. Other unmet conditions block discovery. An empty bundle survives that initial filter but cannot prove a stat gain. Seek required counters from the target's gates before ranking optional boosts. Fund each missing tier once, recheck after preparation and refresh action eligibility after applying it.
- GrainMill requires Farming 10 and 750 each of OakLog, Stone and MoltenGlass. It gates Flour and 17 enclosure records. QualityHopper adds Farming 40 and 2,500 MithrilBar. SuperPotionResearch costs 20,000 GP after PreparationIII, HeatingIII, StirringIII and BottlingIII. It gates two super potion categories and 25 recipe records.
- Four Farmhands gate automation on 48 raw crop records and four Sprinklers gate free watering on 39. passive.rs evaluates these separately. BattleLoadout and SlayerLoadout gate slots 2 and 3, GoldSlayerPermit gates slot 4, and the two toolbelt purchases gate CombatUtility1 and 2. Permit counters also gate 16 combat areas.
- runner.rs upgrade ROI skips bundles with no stat difference. Its separate distraction branch checked requirements before simulating purchase. All 17 linked distractions require their own counter, so this rejects every unowned one. Check shop gates first, increment in a temporary profile, then evaluate distraction requirements and location effects. Use LinkedShopPurchase (GoldRingsonaString maps to GoldRingsonStrings). An unconditional distraction flag bypasses the derived check.
- For a pack regression, one BasicFoodResupply grants 20 Salmon and 20 Lobster. A route requiring both must pay once. For a mixed gate regression, AutoEat3 requires AutoEat2, Hitpoints 80 and ten BlackstoneGauntlet completions. Paying the price cannot satisfy missing completions.

This is a catalog and control-flow comparison. Individual modifier consumers and complete route feasibility were not runtime-tested.
