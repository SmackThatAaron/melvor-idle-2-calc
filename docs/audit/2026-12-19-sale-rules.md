# Bank sales and explicit harvest funding

Read-only inspection with `tools/inspect-dll` on 2026-12-19. Installed DLL SHA-256 `973be4e10fc6ac09d96cd9e7117b473fe4eb30bc4fc3fde65d838b4a59904e0d`, extracted MelvorBase.json MD5 `bcda0d4c6df935f7d465ed7b92085d8a`. Static evidence only. No saves accessed.

## Observed transaction

- `ItemSaleComponentStats.GetPricePerItem` computes `max(0, trunc(base × (1 + percent) + flat))` in double precision with signed 64-bit conversion. Base is Item.SellsFor.Quantity. The MelvorBase:ItemSale totals are PercentPricePerItem (fraction) and FlatPricePerItem in component/item context. Round once per unit. A synthetic base of 3 with +25% yields 9 for three units.
- `ItemSaleComponent.SellItem` snapshots price, removes inventory and multiplies by the positive count actually removed. Overflow saturates at signed 64-bit maximum. `CurrencyWalletComponent.AddToCurrencyStack` credits SellsFor.Currency up to remaining signed 64-bit capacity, zero for a missing stack. ItemSold reports actual credit. No extra currency bonus, fee, timer or positive-price gate appears here. A zero-price sale can lose stock.
- `SellItemOptions` disables selling locked stacks. `BulkItemSaleTracker` excludes locked stacks and applies keep quantities per stack. Empty placeholders have no sale quantity. `BankInventoryComponent` remembers item locks on additions, so fresh output can also be locked. The single-sale method itself relies on caller checks. The simulator decoder reads the stack lock into `_is_locked` and discards it. Disclose the unlocked-stack assumption and require a manual sale at a check-in.
- All 1,811 catalog items specify GoldPieces, 1,804 at positive prices. PercentPricePerItem appears only in a description and FlatPricePerItem has no JSON occurrence. No catalog sale bonus identified. The 1.1 BonusSaleValueMultiplier belongs to SacrificialAnvilRewardMode. Fishing JunkToGP is separate direct income. Neither modifies a bank sale. `chain.rs::item_sell_price_gp` accepts positive base GoldPieces or GP alias and fits this catalog. It does not evaluate runtime sale modifiers.

## Conservative planner policy

`mi2-data/src/acquisition.rs` indexes primary and incidental items under the same gathering source. Require a specific eligible recipe and verify its primary output. Do not treat all indexed drops, item opportunity value or estimated GP/hour as spendable cash.

- Woodcutting has 11 Trees recipes yielding logs. Quest recipes also yield ordinary logs. Select Trees and count completed cuts.
- Mining has ten distinct primary products ending in Ore. Use an explicit ordinary ore list and completed breaks. The Ore category also includes stone, clay, coal and both stardust products. Exclude gems, incidental bars, stones and essences.
- Fishing has 23 milestone recipes plus LifebinderPool with quest-only RawSoulfin. Use ordinary RandomProducts from eligible locations, excluding junk and SpecialProducts. Count actual weighted catches, including misses as time spent.
- Apply effective requirements. AshenTree needs an agility statistic, MeteoriteOre a toolbelt item, MoonlitStream and MidnightCove astrology statistics. Skip unverified gates. Milestone visibility alone cannot establish eligibility.

Track integer units deposited by the designated harvest. Protect prior stock and reservations, debit sold units once, then credit GP once before dependent spending. For example, starting with 20 NormalLog and harvesting four more at 3 GP each, a 10 GP shortfall needs all four, leaving 20 logs and 2 GP after spending. A failed deposit or locked stack cannot fund that purchase.

## Implementation and migration

The import path now retains locked item IDs. Earlier stored profiles lack those IDs and need a new import to reflect existing locks. No inventory is changed in the game. For a finite request using earned GP, the simulated sale is limited to newly gathered eligible primary logs, ores or fish. Existing inventory, kept and locked items and unrelated incidental loot cannot fund a sale. The planner schedules a manual sale before spending. A 10 GP shortage with 20 prior logs at 3 GP per log leaves the 20 prior logs and 2 GP change. The sale and the next dependent manual step obey the configured check-ins. Alternate GP sources such as direct currency drops can still compete.
