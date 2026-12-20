# Paid food packs · 2026-12-19

Synthetic unlocked BasicFoodResupply using the [shop census](2026-12-19-shop-upgrades.csv) price and yields. Each synthetic craft consumes one Salmon and one Lobster. No personal saves, eligibility tests or gameplay timings.

- The finite chain completed 20 crafts with one purchase for 15,000 Slayer Coins. At 14,999 it produced zero. Planner replay of an unfunded order preserved the wallet and credited no purchase, fish or craft.
- Continuous planner prep completed seven crafts, kept 13 of each fish and completed another 13 with zero coins left. The purchase count stayed at one.
- Starting with 12 Salmon, three Lobster, four past purchases and 30,009 coins, 25 crafts left 27 Salmon, 18 Lobster, six purchases and nine coins. All 71 GP remained.

All 18 tests passed with `RAYON_NUM_THREADS=4 cargo test --offline --release -p mi2-sim --test shop_packs --test currency_funding`. No settlement change needed. These checks exercise the chain runner and planner ledger directly, outside route search.

## Full level planner follow-up

A separate path in `Context::procure` did fail above the chain and ledger layers. Bulk preparation reserved the first ordered ingredient only. A second ingredient supplied by the same pack triggered a duplicate order, rejecting an exactly funded plan. The planner now reserves outputs for all outstanding needs after every delivery, including change and byproducts, while preserving excess on hand. The additional end-to-end `shop_packs` case passes with one or two packs worth of currency and an unequal starting bank. Shop prep now looks up old GP wallet aliases like the execution ledger.

## Mastery Rush pricing

The guild scoring pilot used to round 65 units from four 20-unit packs up to 61 coins at 15 coins per pack. It also rejected seven crafts that needed two products from the same pack, even with the exact funds. It now samples and extrapolates whole purchases, credits guaranteed pack contents once, and carries surplus and purchase counts across linked goals. A later quote checks the remaining purchase limit before multiplying its sample. A 65-unit order costs 60 coins and leaves 15 target items and 80 of the second item. A previously purchased tier with four packs remaining blocks 81 units. Seven crafts followed by thirteen consume one pack and its change.

These are synthetic isolated tests in `mastery::supplies::batch_tests`. The score still uses bounded pilots for stochastic ingredients. It never assumes a lucky sampled drop will supply another order. The full planner keeps its funded replay.
