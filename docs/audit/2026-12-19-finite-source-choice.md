# Finite item source choice · 2026-12-19

Two synthetic FrozenSnapshot regressions failed before the change. For one item, a 10 s craft producing 100 beat a 1 s single because the quote charged 0.1 s. For two items, the single still won with two ore banked even though two 0.6 s crafts needed no mining.

For FastestTime item TargetQuantity roots, the optimizer now adjusts a private copy of the standalone quote. Active skills outside Hunting cost at least one action. Matching guaranteed artisan batches round up to whole crafts. Direct ingredient and routed currency costs scale with that work. Eligible direct item stock offsets only the amount available. Hunting retains its own supply checks. No additional trials or candidate replays were added.

The two cases passed after the change, including a repeat one-item request after a large order. Additional checks cover a second batch versus steady state, partial stock with and without self-supply, and a 5% product. Release offline tests with four Rayon threads passed for chain_audit (24), currency_funding (11), hunting_goal_checks (1), and the installed-catalog automatic spider hunt (1, synthetic progress). No save data was used.

Limits. This is a ranking estimate. Nested inputs retain per-unit quotes. Shared stock, preservation, variable yields and progression are resolved during replay. The estimate does not solve exact stochastic stopping times, mix sources, or round every passive, combat or shop batch. Hourly objectives, steady state and replay are unchanged. No latency benchmark was run.
