# Deferred P2 Audit Backlog (2026-12-24)

Advisory `P2` items and consensus-downgraded findings from the 2026-12-24 full codebase audit of `melvor-idle-2-calc` (`mi2-pck`, `mi2-data`, `mi2-save`, `mi2-sim`, `src-tauri`, `src/`, `scripts/`, `.github/workflows/`).

All `P0` and `P1` consensus findings (plus trivial `AUD-IPC-04`, `FE1-10..15`, `FE2-16`, `UI-7`, and `PLAN-11..13`) were fixed directly in Waves 1–2. None of the items below block acceptance.

## Consensus-Downgraded Findings (P1 → P2)

- **`AUD-DATA-05` (`crates/mi2-save/src/decoder.rs:736-792`):** `decode_bank_inventory` returns after reading bank tabs without decoding `BankInventoryComponent`'s trailing remembered locked-items list (`docs/formula-spec.md:668`, `docs/audit/2026-12-19-sale-rules.md:9`). *Downgrade rationale & caveat:* 0-stock items **with** bank placeholders already retain `is_locked` at lines 768–770; only 0-stock non-placeholder remembered locks are dropped. The exact trailing binary layout and `SaveVersion` guards are not documented in-repo and must be verified against the game DLL before patching.
- **`AUD-COMB-06` (`crates/mi2-sim/src/combat/tick.rs:7401-7427, 8208-8233`):** `fire_effect_triggers` discards `ApplyTurnSideEffect` on mid-turn `FoodEaten` triggers, skipping `unbuffer_after_attack_turn` / `on_turn_ended`. *Downgrade rationale:* In live `MelvorBase.json`, the only `FoodEaten` `CombatEffect` trigger is `AstrologyNode` `ValeMajor3` → `TurnCountingEffect::Safety` (+100% `PercentProtectionRating`, 1 turn), which is neither a stun nor a turn-interrupt, making impact currently latent.
- **`AUD-SCH-05` (`crates/mi2-sim/src/schedule/fight.rs:145-150, 227-236`, `crates/mi2-sim/src/schedule/stock.rs:250-262`):** Slayer Coin reroll/extension fees (`draw.fees`) are omitted from `Draw::record_demand` and `DemandRows::combat` fee-currency classification. *Downgrade rationale & caveat:* Actual ledger debits (`schedule.rs:1426`) and fast profiling (`schedule.rs:1868`) already account for `draw.fees` (reporting-only impact). Do **not** push gross `draw.fees` into `DemandRows`, because Pass B still caps rerolls/extensions against `slayer_coins_balance` and comparing gross fees against `available_at_block_start` falsely flags shortfalls funded by intra-block earnings; track peak intra-block net Slayer Coin deficit instead.

## Data, Save & PCK

- **`DATA-8` (`crates/mi2-pck/src/pck.rs:455-460, 483-507`):** `scan_trailing_gdpc_footer` loop bound (`while pos >= 12 { pos -= 1; ... }`) stops after checking `pos = 11`, skipping valid `<Q4s` footer offsets at the start of the 64 KiB window.
- **`DATA-9` (`crates/mi2-data/src/availability.rs:297-425, 589-670, 765-845, 1055-1057, 1123`):** Tier-1 reachability mismatches `acquisition.rs` on zero-chance Artisan placeholders and `fish_chance == 1.0` junk, and skips parent category pruning on 9 registries.
- **`DATA-10` (`crates/mi2-save/src/decoder.rs:832-849`, `crates/mi2-data/src/profile.rs:774`, `crates/mi2-data/src/requirements.rs:880-933`):** `QuestStepActive` / `QuestTaskGoalActive` ignore `task`, `goal_id`, and `goal_id_incomplete` (19 live recipes/courses reference `QuestStepActive` with a task).
- **`DATA-11` (`crates/mi2-save/src/decoder.rs:1084-1095, 1255`, `crates/mi2-save/src/lib.rs:703-729, 870-881`):** Silent save-import drop of `ActiveSlayerMaster.IsExtended` and non-selected Hunting animal configs.
- **`DATA-12` (`crates/mi2-data/src/acquisition.rs:1447-1461`, `crates/mi2-data/src/requirements.rs:1544-1575`):** Duplicate alternative statuses in `planning_sources_for_item` and unarmed/non-deterministic edge cases in `resolve_active_combat_style`.
- **`PCK-NESTED-APP` (`crates/mi2-pck/src/steam.rs:555-572`):** `enclosing_macos_app_bundle` returns on the first (outermost) `*.app/Contents` match instead of keeping the last (innermost) match when a `.app` bundle is nested inside another app's `Contents` directory.

## Skills & Passive

- **`SKILL-7` (`crates/mi2-sim/src/skills/mod.rs:1360-1375, 1389-1394`):** `StopCondition::AgilityTechnique` reads unclamped `starting_profile`, and `AgilityTechnique` / `HuntingJournalLevel` omit level-cap validation.
- **`SKILL-8` (`crates/mi2-sim/src/passive.rs:6122-6134, 7021-7054, 7184-7208`):** Ranching first-pet XP hardcodes raw `10.0` instead of `ExperienceStats.ModifyBaseXP(10.0)`.
- **`SKILL-9` (`crates/mi2-sim/src/skills/agility.rs:850-868`):** Agility `completed_via_shortcut` branch omits `access.snapshot_before` / `access.record_after` around `complete_agility_path`.
- **`SKILL-10` (`crates/mi2-sim/src/skills/mod.rs:2440-2566`):** `SimRuntime::condition_goal_crossed` omits live `MelvorBase:AgilityNumTechniquesLevel` tasks (`AgilityTask32..36`).

## Chain, Schedule, Optimizer, Runner, Mastery, Seeds, Quests & Thieving

- **`CHAIN-9` (`crates/mi2-sim/src/chain.rs:13469-13474`):** `run_stock_trial::fund_batch` aborts the entire parent batch on a failed `StockSupplement` without rollback or primary fallback.
- **`CHAIN-10` (`crates/mi2-sim/src/schedule.rs:1577-1591`):** `extract_schedule_candidates` deduplicates active DAG nodes by `(source_id, item_id)`, dropping `node_path_key`, `loadout`, and mode differences.
- **`CHAIN-11` (`crates/mi2-sim/src/chain/sales.rs:12, 21`, `crates/mi2-sim/src/mastery/supplies.rs:1185`):** `"MelvorBase:GP"` alias inconsistency in `currency_sources` and `Estimator::supply_with_req`.
- **`CHAIN-12` (`crates/mi2-sim/src/optimizer.rs:1716-1776, 1838-1865`):** `optimize_owned_thieving_loadout` leaves conflicting toolbelt potions, stale `extra_consumables`, and double-counts potion swaps.
- **`CHAIN-13` (`crates/mi2-sim/src/mastery/gear/effects.rs:152-165`):** `effect_kits` skips 2H effect weapons when an offhand is equipped (and vice versa).
- **`CHAIN-14` (`crates/mi2-sim/src/mastery.rs:5394-5414`):** Mastery Rush drops incidental task progress for multi-leg `training::quote` tasks (Astrology node-unlock, Agility technique, Hunting species-discovery legs).
- **`OPT-5` (`crates/mi2-sim/src/optimizer.rs:584-612, 2356-2405, 2480-2700`):** Set-bonus reporting/seeding mismatches `stats.rs` and coordinate ascent cannot unequip harmful pieces.
- **`RUN-6` (`crates/mi2-sim/src/runner.rs:3320, 3510, 6218, 7434, 7459`):** Combat Lab and Stage-1 Combat screening value dropped loot at shop buy price for unsellable items (`item_opportunity_value_gp` vs `item_drop_value_gp`).
- **`SCH-6` (`crates/mi2-sim/src/schedule.rs:2385-2412`):** `compute_continuous_balanced_blocks` drops required upstream steps shorter than `0.05h` (3 min) and rescales remaining blocks.
- **`MAST-5` (`crates/mi2-sim/src/mastery.rs:4264-4292`):** `find_next_skill_unlock_level` for `"MelvorBase:Prayer"` omits `catalog.prayer_slots.values()` (misses `CombatSlot2` at Prayer Lv 50).
- **`MAST-6` (`crates/mi2-sim/src/mastery.rs:5649-5664`):** Syncing a mid-plan-unlocked task back onto `all_tasks` omits `active_hours`, `prep_hours`, `bank_inputs`, and `prep_steps`.
- **`SEED-4` (`crates/mi2-sim/src/seeds.rs:552-595, 682-814, 885-905, 1511`):** Shop loop evaluates `&sp.requirements` instead of `effective_shop_purchase_requirements(sp)` (plus minor LP/Thieving/ranking edge cases).
- **`QUEST-5` (`crates/mi2-sim/src/quests.rs:474-542, 1066-1097, 1357-1410, 1938-1948`):** Non-`Level` entries in `VisualOnlyRequiredRequirements` (`MQ14`, `MQ17`) and `CompleteDungeon` edge cases.
- **`QUEST-RANCH-CAP` (`crates/mi2-sim/src/quests.rs:552, 582`):** `find_best_skill_xp_method` Ranching capacity heuristic evaluates raw `land.requirements` / `e.requirements` without `display_requirements` / `ranching_categories`.
- **`RUN-UNARMED-STANCE` (`crates/mi2-sim/src/runner.rs:7489-7506`):** `detect_combat_style_label` trusts stale `attack_stance` when unarmed instead of treating unarmed as `"MelvorBase:Melee"`.
- **`THIEV-1` (`crates/mi2-sim/src/thieving_advisor.rs:51-95, 250-262, 281-305`):** `extract_thieving_mods` ignores `condition`, `scaling`, `from_context`, and treats non-string `local_context` entries as matching.
- **`THIEV-2` (`crates/mi2-sim/src/thieving_advisor.rs:109-118`):** `compute_player_max_hp` uses raw `loadout` without `populate_profile_bonus_events`.
- **`THIEV-3` (`crates/mi2-sim/src/thieving_advisor.rs:181-202, 260`):** Un-guarded `.ceil()` on IEEE-754 products (`threshold * (100 + perception) - 100`) can falsely fail `meets_threshold`.

## Planner & Guide

- **`PLAN-14` (`crates/mi2-sim/src/planner/guide/validate.rs:3862, 4054, 4084-4090, 4111-4117, 4490, 4609`, `matrix.rs:1291-1305`):** `strip_consumable_toolbelt_items` strips required `ToolbeltItemEquipped` access consumables and skips sourcing recipe ingredients with `toolbelt.consumes_on`.
- **`PLAN-15` (`crates/mi2-sim/src/planner/guide/matrix.rs:720-723`):** `starting_currencies` copies `profile.owned_pool.currencies` verbatim without normalizing `"MelvorBase:GP"` to `"MelvorBase:GoldPieces"`.
- **`GUIDE-15` (`crates/mi2-sim/src/planner/guide/beam.rs:647-754`, `matrix.rs:780-795`):** Causal ordering in `order_active_allocations` can invert cross-skill unlock gates and Herblore potion supply; `matrix.rs` inflates Hitpoints/Defence to 99 during Epoch-0 Thieving/Agility probes.
- **`GUIDE-16` (`crates/mi2-sim/src/planner/guide/validate.rs:3967-4020, 4378-4430, 4690`):** Locked synergy columns leak into Phase A and direct producer fallback.
- **`GUIDE-17` (`crates/mi2-sim/src/planner/guide/validate.rs:1545-1595`):** `ensure_combat_style_supplies` leaves `lo.ammo = None` when existing ammo is `< min_consumables` and refill fails. *(The `mod.rs:530` `SimError::Cancelled` swallow was fixed in Wave 2D.)*

## Tauri IPC, Cache, Prewarm & Updater

- **`IPC-10` (`src/lib/guideSync.ts:24-44, 72-77, 116-131, 206-212`):** `ranch:build` / `ranch:land_build` / `ranch:upgrade_enclosure` require exact equality `enc?.enclosure_id === targetId`, causing upgraded enclosures to regress prior build phases from `"done"` to `"active"`.
- **`IPC-11` (`src/lib/ipc.ts:359-377`):** `onPlannerProgress` and `onPlannerPreview` call `listen(...)` directly instead of `safeListen(...)`.
- **`IPC-12` (`src/lib/prewarmCache.ts:524-546`):** Early abort returns in `prewarmProfileCache` bypass `onStatus(null)`.
- **`IPC-13` (`src-tauri/src/commands.rs:480-514`):** `catalog_state` and `sync_status` are updated/read under separate `RwLock`s, risking mismatched catalog vs. fingerprint during patch re-sync.
- **`IPC-14` (`src-tauri/src/commands.rs:669-676, 716-758, 766-883`):** Icon rewriters in `commands.rs` do not clear unresolved `res://...` or `missing_artwork` strings when `resolve_icon_url` returns `None`.
- **`IPC-15` (`src/lib/simCache.ts:716-771`):** Race between `clearSimCache()` queuing `"delete"` and a subsequent write during `diskWriteSuspendDepth > 0` before `await loadIpcModule()` resolves.
- **`IPC-16` (`src/lib/updater.ts:62-91, 174-187`, `scripts/publish-ota.sh:132, 176, 556-566`):** `updater.ts` lacks an internal guard against closing an active `downloadAndInstall()` handle and nulls `pendingUpdateHandle` without calling `.close()`.

## Frontend UI

- **`UI-6` / `FE2-14` (`src/App.tsx:799-807, 1285-1305`):** `handleToggleGlobalKeepItem` invokes `void handleSaveProfile(next)` without `.catch(...)` and `handleChangeProfile` does not synchronously update `activeProfileRef`, risking unhandled promise rejections and lost rapid toggles.
- **`UI-8` / `FE2-13` (`src/App.tsx:834-923, 955-973`):** Switching, deleting, or cloning profiles skips `mergeMissingCatalogSkills`; deleting the last `"default"` profile leaves prior workspace state unreset.
- **`UI-9` (`src/features/profile/LoadoutBuilder.tsx:154-179, 609-656`, `src/features/combat/CombatLabView.tsx:310-314, 420-455`):** Auto-Equip IPC lacks foreground slot coordination and backend `"auto_equip"` cancellation on target switch. *(Stale `profileRef` commit guard was added in Wave 1C.)*
- **`UI-10` (`src/components/WhatsNewModal.tsx:13-29`, `src/App.tsx:151-159`):** `WhatsNewModal` lacks Escape/backdrop dismissal and fails to block the `Ctrl+K` global shortcut.
- **`FE2-15` (`src/features/rankings/MasteryRushPanel.tsx:551-555, 587-597, 740-755, 1381, 1595`):** Unnormalized `initialSkillId`, duplicate bundle keys, unfiltered progress events, and silent 120-row truncation.
- **`FE2-17` (`src/features/quests/QuestsView.tsx:645-658`):** Hardcodes `"GP"` and the GP icon for all `reward_currencies`.
- **`FE2-18` (`src/features/seeds/SeedFinderView.tsx:736-741, 899-904, 1123-1136`, `src/features/profile/LoadoutBuilder.tsx:1678-1687, 1831-1839`):** Unbounded `u64` integer parsing (missing clamp to `1_000_000`) and hardcoded `0` for partial seed yields.
- **`FE2-19` (`src/features/profile/UnlocksPanel.tsx:616, 729, 1123, 1548`):** Hides already-completed quests and progressed Hunting/Agility/Astrology entries when unlock requirements are unmet.
