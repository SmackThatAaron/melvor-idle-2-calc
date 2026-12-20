# Currency funding · 19 December 2026

Synthetic release trials only. Run `RAYON_NUM_THREADS=3 cargo test --offline --release -p mi2-sim --test currency_funding -- --include-ignored`. The three ignored tests specify a stricter GP policy for finite goals. The two stock regressions run by default.

## Max from stock

- `stock_upgrade_honors_both_inputs` gives three ore and 9 GP, with a cost of one ore and 5 GP per upgrade. The simulator produces three instead of one. In `chain.rs`, inside `run_max_from_stock_trial` → `execute_max_from_stock_node`, the ItemUpgrade arm skips GP whenever any other cost exists. Include every positive currency in the minimum of balance divided by unit cost, delete the GP-only fallback, and draw every currency after computing operations. Keep recording GP in direct_gp_cost.
- `stock_shared_gold_is_spent_once` gives one raw item and 5 GP. Refining and forging each cost 5 GP. Both run and yield one finished item. The correct result is zero finished items with one completed refining action. The 10 GP control yields one. The skill trial enforces local stock, but the enclosing loop over res.currency_spent skips GP. Remove that condition and call ledger.draw_currency for every payment. record_skill_outcome already prices GP and records replay amounts. Avoid adding the price twice.
- A single artisan batch with two ore and 9 GP correctly stops after one 5 GP action. Stock mode skips upstream shop and grant leaves by design. The synthetic cases do not establish optimal allocation among competing conversions or passive currency handling.

## Quantity, level and rates

CalculatorView sends self_supply_quantity for quantity and level through start_chain_sim to the chain runner. should_use_bank_first applies that flag to intermediate nodes. The two-trial shop fixture needs five tokens per ore. Nine tokens cannot fund two crafts, ten fund both, and self-supply ignores the ten. Level 2 needs five actions at 20 XP. Twenty-five tokens fund 100 XP and self-supply earns none. A pinned quest grant of five tokens pays for one craft only. Grant prerequisites and time remain outside the estimate. Direct token ingredients also reject a short batch.

GP is special. The DAG omits GP children, records cash spending as direct GP, and separately prices banked items at opportunity value. Steady state correctly charges 5 GP per output with an empty wallet. Existing test_recursive_chain_true_net_gp_and_effective_xp also expects ten swords and 102 GP direct expenses without funding the wallet in TargetQuantity. The policy probes show the consequence for a bank ETA. Nine GP pays a quoted ten GP for two outputs in both shop and direct ingredient paths, and zero GP still yields 100 Smithing XP through the shop. These are optimistic estimates under the existing pricing convention.

For a strict bank ETA, distinguish the funding policy from rate pricing explicitly. Charge actual currency payments once across the trial, check preserved minimum holdings, and invalidate unpaid batches and dependents via discard_unfunded_production. Keep steady state and economic comparisons intact. Self-supply needs an earning source and its elapsed time before a purchase can count as funded. A net GP total cannot establish that the first purchase was affordable.

Route Planner uses plan_route and a separate replay in planner/ledger.rs. By inspection chain_steps copies currency payments and gains, falling back to direct GP only for missing entries. resolve_currency_keys handles GP aliases, then first_shortage and minimum holdings guard spend_inputs before outputs arrive. Preserve that ordering and avoid charging both a currency child and its replay payment. Planner behavior was inspected in source only.

## Resolution in the working tree

The earlier red cases describe the pre-fix version. All eleven original synthetic cases now pass in release mode. Duplicate lines aggregate and a finite wallet is debited once in stock mode. Calculator quantity, level and XP goals, goal planner and mastery supply estimates explicitly set `fund_gp`. When enabled, banked money is used first and a shortfall needs an earning source. It cannot be filled by the expected sale value of unrelated inventory. Price-only callers and steady rates preserve their original treatment of GP expenses. A currency payment is still visible as a cost when the time to earn it is included. [Frontend coverage](2026-12-19-gp-ui.md).

## Wallet compatibility and finite requests

The active finite calculator, planner and guild price paths pay GP from real balances and modeled earning steps. Historical examples above describe the previous price-only behavior. A legacy profile could pay for a shop upgrade in the planner yet fail to source the same price in the calculator because the wallet used GP instead of GoldPieces. Stock reads, refunds and debits now resolve the existing key. Two 5 GP purchases work with 10 GP and fail with 9 using either name. Passive processing with two lines of 2 and 3 GP uses one 5 GP payment from the same wallet. The finite pack fixture gives the buyer 100 GP to isolate the cap, then tests a separate 4 GP balance against the 5 GP price. See [fresh harvest sales](2026-12-19-sale-rules.md).
