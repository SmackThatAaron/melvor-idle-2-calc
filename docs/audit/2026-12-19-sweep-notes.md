# Installed catalog quantity sweep · 19 December 2026

The installed catalog exposed 1,792 items and 3,613 non-bank item/source pairs. Each synthetic profile had an empty bank, default loadouts, a continuous schedule, and no assumed quest or shop progress. All skills were assigned the stated level. The level-99 profile also had every Farming plot and Ranching land unlocked. Ranching enclosures were unbuilt. Each automatic check requested one unit, used one seeded trial and minimized modeled elapsed time with locked-source preview off.

| One-unit outcomes | Level 1 | Level 50 | Level 99 |
| --- | ---: | ---: | ---: |
| All indexed sources require missing unlocks | 1,356 | 948 | 425 |
| Completed | 34 | 398 | 778 |
| Death before completion | 92 | 161 | 315 |
| Shortfall and a cycle flagged somewhere in the tree | 0 | 0 | 77 |
| Shortfall on an input, with neither of the two preceding flags | 305 | 271 | 195 |
| Selected source did zero actions and took zero modeled time, with no reported input shortfall | 4 | 14 | 2 |
| Eligible source in the index with bank-only route selected | 1 | 0 | 0 |

Every item had a non-bank source in the index. Initial eligibility checks allowed 601 pairs at level 1, 1,342 at level 50 and 2,282 at level 99. These checks are catalog gates. An eligible Hunting target may still lack a trap. An eligible Ranching source may lack an enclosure. For example, Fertiliser through Cow and Mealworm had no actions at level 99 even with all Ranching lands unlocked. At level 1, Rune Essence had an eligible conditional Mining bonus source and no positive proc chance. The explicit Rune Essence recipe was locked. No completed case in this run showed a reported child input shortfall, empty-bank withdrawal or a locked root.

## Finite grants

Pinning the first main quest on the synthetic, unclaimed profile formerly delivered 51 Shrimp against the configured award of 50, or 151 Stone Arrows against the configured award of 150. Quantity trials now cap an unclaimed quest or Mastery Guild reward to its catalog bundle. Prior claims provide zero new units. The chain shares the rest of a bundle with eligible sibling consumers and reports a shortfall when the grant cannot supply the request. The ETA excludes the work required to earn those one-time rewards.

A synthetic shop test covers a two-purchase limit with one previous purchase. A quantity request for two units receives only one. A craft requiring both items from the bundle consumes a single new purchase and its matching cost. A second purchase cannot be credited by a different sibling, and an exhausted profile receives zero. Finite shop counts apply even when the shop permits bulk purchase.

## Alternative sources

A bounded check pinned up to eight eligible gathering, recipe, passive or opening sources after automatic shortfalls. Four alternate routes completed both of the first two seeded trials. Replaying 64 paired seeds exposed considerable failure rates.

| Setup and item | Automatic source | Completed / deaths | Pinned source | Completed / deaths |
| --- | --- | ---: | --- | ---: |
| Level 50, Penril Herb Seed | Herbalist | 8 / 56 | Market Seed Stall | 12 / 52 |
| Level 99, Larx Herb Seed | Capital Seed Stall | 7 / 57 | Blood Hawk | 17 / 1 |
| Level 99, Mining Potion P2A | Stone Mason | 3 / 61 | Herbalist | 9 / 55 |
| Level 99, Oxilyme Herb Seed | Herbalist | 18 / 46 | Blacktail Bird | 23 / 0 |

Both Hunting alternatives frequently stop without producing the unit and without a death. The existing automatic recovery evaluates two independent screening seeds when its initial route fails all trials. Each of the four pins failed at least one of those seeds. The evidence supports showing outcome counts and death risk alongside elapsed estimates. The two-trial comparison cannot establish that the alternate works reliably.

At four Rayon workers the three suites took approximately 0.65, 3.26 and 12.60 seconds of simulation time with optional diagnostics and alternate checks enabled. The slowest single item in the level-99 run was Chamomile Seed at 136 ms of computation. The planner retried Large Survey Findings and selected Eagle Nest. The one simulated route took about 610.5 modeled hours. That sampled ETA is sensitive to drop variance and nested supply costs.

## Reproduction

```sh
RAYON_NUM_THREADS=4 cargo test --offline --release -p mi2-sim --test catalog_sweep
RAYON_NUM_THREADS=4 cargo test --offline --release -p mi2-sim --test catalog_sweep -- --ignored --nocapture --test-threads=1
for level in 1 50 99; do
  RAYON_NUM_THREADS=4 MI2_SWEEP_LEVEL=$level MI2_SWEEP_ALTERNATIVES=1 \
    MI2_SWEEP_WRITE_DIAGNOSTICS=1 cargo test --offline --release -p mi2-sim \
    --test catalog_sweep empty_bank -- --ignored --nocapture
done
```

`MI2_SWEEP_ITEM` filters catalog IDs by substring. With this filter, set `MI2_SWEEP_SOURCE` to apply a pin. `MI2_SWEEP_TRIALS` and `MI2_SWEEP_SEED` set the trial count and seed for the selected checks. Diagnostic output contains catalog IDs and synthetic outcomes in a temporary directory. The new harness does not import game saves. It does not cover every source pin, loadout, input inventory, schedule or alternate route. The results describe the model under those inputs. No timed gameplay comparison was made.
