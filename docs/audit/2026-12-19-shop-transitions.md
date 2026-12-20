# Shop transitions review, December 19

Scratch replay using the planner_shop fixture and local release library 9558e0fc8d2db39d. Synthetic Smithing 1 to 3, deep search, 20 GP, one optional upgrade, zero setup hours. Practice gives 10 XP and Other gives 50 XP per 10 seconds. The shop costs 20 GP.

- Pin Practice and require level 2 for the double XP bonus. Fastest took 60 seconds using Other twice before purchase and Practice four times afterward. Expect nine Practice, one purchase, five Practice in 140 seconds. Zero upgrades gave 18 Practice in 180 seconds.
- Require level 2 for both the shop and Other, which also requires the purchase. Remove the bonus. Fastest stayed on Practice for 180 seconds. Pre-owning the purchase gave nine Practice then two Other in 110 seconds. Expect the same actions with a single debit at level 2.
- Remove both level requirements, keep the purchase gate on Other, and give Practice an unavailable ingredient. Search returned no funded route. Pre-owning the purchase gave four Other in 40 seconds. Test with zero optional upgrades as well since only Other is feasible.

## Resolution

All three cases failed in the public planner before the patch. The level search now tests whether an eligible starter actually completes before classifying access as optional. Methods behind the same purchase are grouped by purchase ID, needed tier and other skill gates. On the earliest usable crossing a candidate pays and then reranks from the resulting state. Already available pinned methods stay pinned during their own shop checkpoint. A locked pin can still use another starter to meet its requirements.

The three tests in `planner_shop.rs` now pass, including insufficient money, disabled optional upgrades, and quick and deep mandatory access. The pinned example takes 140 seconds and the optional access route 110 seconds, including the 20 GP payment once. The same target without the optional purchase takes 180 seconds. Those times are exact for the synthetic recipes only.

The same fallback now applies to a required supply with an ostensibly unlocked source that cannot pay its ingredients. A failure after a partially executed route, a pinned source and a failed fight cannot trigger this fallback. Level and purchase guards do not use up the material recursion allowance.
