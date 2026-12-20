# Hunting mastery goals, 2026-12-19

## Scope and result

I joined every ID in `EntityConfig["MelvorBase:Hunting"].MasteryGuildTasks` to `Objects.MasteryGuildTask` in the installed catalog extraction. All 129 resolved. There are 44 configured animals. None of the 99 catch tasks require an intersection of species, bait and first-attempt flags. The separate counters suffice for the installed catch predicates. I found gaps in how replay carries journal conditions into rank points.

| Task suffix | Count | Progress unit |
| --- | ---: | --- |
| 1–6 | 6 | Hunting level |
| 7–12 | 6 | Animals at or above the requested journal level |
| 13–17 | 5 | Distinct rare species trapped |
| 18–21 | 4 | Distinct Hunting collectables found |
| 22–23 | 2 | Tame Elk or Tame Caribou trapped once, respectively |
| 24 | 1 | Pet unlocked |
| 25–59 | 35 | Catches in one of eight locations, targets 20–4,200 |
| 60–91 | 32 | Catches of a specified animal with bait, targets 10–2,600 |
| 92–123 | 32 | Catches of a specified animal without a failed trap attempt, targets 5–600 |
| 124–129 | 6 | Gold sale value of items gained |

All 105 progress goals have positive integral `MaxProgress`. All 80 links preserve every other goal data field and increase the target. All eight bait targets have preferred bait. All eight location IDs resolve to at least one animal. The two named species tasks use `ConditionGoal.Data.Value`, separate from the 64 animal goals whose `Species` is always null.

## Counting and stopping

Read-only inspection with `tools/inspect-dll --decompile-match` on the installed assembly showed the following.

- `ActiveTrapAnimalGoal.IsEventValid` listens to `AnimalTrapped`, compares animal and optional species and requires all requested flags. `ActiveHuntingAnimal.AttemptToTrap` consumes bait per attempt. A failed attempt sets `FailedOnce` and clears `BaitConsumed`. A successful trap raises the event before resetting both flags. A surveying miss alone does not spoil a first attempt. A failed baited attempt followed by an unbaited catch earns neither flag.
- `ActiveTrapAnimalLocationGoal` checks only the animal's location. The synthetic filtered location case in the earlier refresh checks an extension outside this live schema. `ActiveGainItemValueGoal` uses quantity times sale price for the specified currency. I did not verify the complete item event stream.
- Rankings renders `recommended_steps` and `total_rush_hours` in `MasteryRushPanel.tsx` via `plan_mastery_rush_with_token`. In `mastery.rs`, activity matching checks animal and location before `Inputs::catches`. Short dynamic batches use first-attempt stops or total catches with the selected setup. Longer estimates use sampled rates. There is no live animal with both a bait task and a first-attempt task.
- Route Planner uses absolute `MasteryTasks` thresholds. `Batch::residual` subtracts saved or inherited progress. The runtime uses the same `goal_achieved_amount` for stopping and incremental credits. Finite replay separately rejects a requested baited setup that continues unbaited. The lower-level trial can continue after depletion.

## Progression findings at inspection time

1. **Journal thresholds can be missed or awarded prematurely.** The DLL's `HuntingMaxLevelAnimalsCondition` counts entries at or above `Level` and compares with `Count`. Task 7 needs one level-5 entry. Ranking recomputes this after journal XP and can emit a zero-time “While training” row. In `planner/mastery.rs`, `achieved` falls through to false for this condition. Without a projected row, a replay crossing level 5 cannot earn its incidental points through `Milestone::points`. With the row, there is no activity target, so `approximate` is true and `task` can mark it complete even if replay stopped at level 4. Check actual journal levels in `achieved` and require this check for projected rows too. A focused test should hold all other tasks constant and compare one entry at levels 4 and 5, with and without the projected row.
2. **Species and collectable discoveries do not carry into funded points.** At Hunting level 47, a first-ever rare catch of Tame Elk on Wild Elk satisfies tasks 13 and 22. A second identical catch adds no further unique species. The DLL's `HuntingJournalComponent` tracks distinct positive species statistics and collectable item-found statistics. A first Golden Egg collectable from Golden Chicken satisfies task 18. The simulator records per-species catches and can emit a named-species hint, but `mastery_increments` only covers progress goals. At inspection, `planner/supplies.rs::carry_progress` copied journal XP and levels without these discoveries, and `achieved` lacked their conditions. Ranking reads initial profile statistics and does not forecast these random discoveries. Carry realized `HuntingAnimalSpeciesTrapped` counts and first finds of flagged species extra products into replay once, then check the conditions against those statistics. Avoid counting duplicate drops or using current bank quantity as lifetime finds.

These are source-level replay findings. I did not run an end-to-end promotion, use a personal save, time gameplay or verify pet progression. Future combined animal predicates would require per-event matching.

## Verification

`RAYON_NUM_THREADS=3 cargo test --offline --release -p mi2-sim --test hunting_goal_checks` passed one synthetic trial. Two guaranteed catches with one bait produced one bait credit, two first-attempt credits and two matching location credits, with zero wrong-animal or wrong-location credits. The residual stop of one baited catch plus two location catches succeeded without a full two-bait completion hint. This exercises the skill trial beneath replay, excluding procurement and rank selection.

SHA-256 of the local MelvorBase.json extraction was `a4bf5dec9432f133c4d3d09251b53ccbb041ab4e1e5be327258befdc85de636a`. GamesByMalcs.Melvor2.dll was `973be4e10fc6ac09d96cd9e7117b473fe4eb30bc4fc3fde65d838b4a59904e0d`.

## Implemented after inspection

The calculator now checks journal conditions against accumulated profile statistics before awarding points. Real catches and collectables carry through funded skill batches and preparatory chain steps. A zero-time journal row must meet its actual threshold. The regression `a_first_rare_catch_credits_hunting_discoveries_and_levels_once` first reproduced one hint for four qualified conditions. The fixed run verifies all four, rejects the level-4 journal in a level-5 promotion, accepts level 5 and confirms two catches and four items still mean one unique species and one unique collectable. The projected rankings remain estimates for random discoveries.
