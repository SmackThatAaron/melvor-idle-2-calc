# Standard skill levels and excess XP · 2026-12-19

**Live cap is 99, including combat skills.** Read-only inspection of the installed GamesByMalcs.Melvor2.dll with tools/inspect-dll found that ExperienceComponent constructs BaseExperience(table, 99). An assembly-wide search for SetLevelCap found only declarations, the wrapper forwarding call and a HuntingAnimalJournalEntry adjustment. BaseExperience.AddRawXp retains XP at cap. UpdateLevel and ReadFrom take the lesser of the table level and cap. At cap, XpToNextLevel is zero and ProgressToNextLevel is (1, 1). LevelCondition compares Component.Level, while ExperienceCondition compares Component.Xp.

The extracted MelvorBase.json has 36 level-99 conditions. All 16 conditions between 100 and 120 are Magic imbuements (100–118). None of those IDs appear in Combat's 16 attached Imbuements. The remaining higher gates are UnlockBonfire display (121), RingSlot2 and UniqueCombatSlot (150). Raw definitions do not establish unlocks. Agility technique and Hunting journal caps are separate.

## Reproduction before correction

Run `cargo test --offline -p mi2-sim --test live_level_cap`. Both synthetic regressions failed. A continuous planner ledger at Magic 99 with 14,391,159 XP earned 1 XP and retained the correct 14,391,160 total but advanced to 100. The requirement filter accepted a standalone level-100 gate as potentially attainable. Both simulator defaults were 99.

Calculator TargetPicker allows 120. Through start_chain_sim, chain.rs converts TargetLevel to an XP difference without checking the live cap. At 14,391,160 XP a level-100 request therefore takes the zero-quantity branch. By contrast, plan_route accepts 100 and planner/ledger.rs grants it. For a valid level goal, count partial XP and floor missing XP at the declared starting level's threshold. Explicit XP goals remain meaningful past 99.

## Corrected behavior

Live level controls, eligibility and skill advancement use 99. Chain and planner requests reject out-of-range level targets before converting to XP. Old profile levels above 99 normalize on input. XP can continue past cap and custom simulation curves keep their explicit settings.

Direct combat and Slayer checks now stop on earned XP even when attributes stay frozen. The initial floor for level-only combat profiles was already in place. See [combat XP evidence](2026-12-19-combat-xp.md) and run the current cap regressions with `cargo test --offline -p mi2-sim --test live_level_cap`.
