# Combat effects · 19 December 2026

Compared the installed MelvorBase catalog and read-only DLL with the combat tick loop. Tests use synthetic encounters and no saves.

- **Haste duration.** CharacterComponent.SetNewTurnAction fires TurnEnded before AttackAction.Enter starts the next timer. ActiveTurnCountingEffect removes modifiers at expiry. The simulator reused the previous attack interval. With a 1 s base interval and a two-turn −15% opening buff, it performed three attacks by 5.8 s including spawn. Refreshing changed effects before starting the timer gives two attacks at 5.8 s and three at 5.9 s. Talm applies this buff through Frenzy.
- **End-of-turn damage.** ActiveEndOfTurnDamageEffect passes even a zero roll through ActiveCombatEffect.Damage. CharacterComponent.ModifyEffectDamage floors the final result at one after mitigation. Acid Burn at 1% of a sub-100 max hit previously dealt zero. It now deals one with no ward. Ordinary attack rolls still require positive raw damage.
- **Healing.** Flesh Mending rolls 0.5% of current HP on TurnEnded. A synthetic four-hit turn at 350 of 800 HP healed one point, requiring 801 total damage to kill. Blood Summoner has 10% lifesteal. TargetHealthDamagedHandler checks the source character, so Bleed can heal its attacker too. Blood Circulation adds a 25% on-hit Bleed chance. The installed Bleed has one stack and ten one-second procs. ActiveDamageOverTimeEffect ignores reapplication at the cap.
- **Matchup.** Blood Sanctum includes Blood Summoner before Sanguis. Summoner has 900 normal protection, 586 slash defence and 102 powerful defence. The DLL hit chance and resistance equations match the simulator. Neither fix removes the healing or establishes that the supplied melee setup can win. The funded loadout sweep is separate.

Checked with `cargo test --offline -p mi2-sim --test combat_effect_regressions -- --skip test_live_catalog` (35 passed).
