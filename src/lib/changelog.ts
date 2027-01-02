export interface ReleaseNoteEntry {
  version: string;
  date: string;
  title: string;
  highlights: string[];
}

export const REMOTE_CHANGELOG_URL = "https://melvor.ardynt.net/changelog.json";
const LAST_SEEN_VERSION_KEY = "mi2.lastSeenAppVersion.v1";

/**
 * Built-in release history (newest first). Kept in sync with OTA releases so
 * users updating across multiple versions always see EVERY change since their
 * previous installed version — even offline!
 */
export const BUILTIN_RELEASE_NOTES: ReleaseNoteEntry[] = [
  {
    version: "0.1.31",
    date: "2027-01-01",
    title: "Mastery guides respect your saved progress",
    highlights: [
      "The simulator skips guild ranks you already own, even when your save lists only the highest rank and partial task progress.",
      "Guides skip completed mastery tasks and show the remaining goals when a step combines multiple tasks.",
      "For an older pinned guide, select Re-anchor guide from current save once to refresh its tasks.",
    ],
  },
  {
    version: "0.1.30",
    date: "2026-12-29",
    title: "Smooth Mastery route scrolling and async icon caching on Linux",
    highlights: [
      "Eliminated choppy scrolling on XP Calculator Mastery routes (especially on Linux / WebKitGTK): removed the live full-viewport CSS blur filter behind scrolling views, moved the Mastery route into a viewport-bounded opaque scroll pane, removed mid-scroll content-visibility reflow jumps and tall rounded clip masks, and disabled redundant nested card shadows.",
      "Made wheel scrolling 100% passive at rest by attaching the Ctrl/Cmd+wheel zoom listener only while Ctrl or Meta is held, and moved mi2icon:// asset reads off the GTK/WebKit main thread with a bounded in-memory icon cache.",
    ],
  },
  {
    version: "0.1.29",
    date: "2026-12-29",
    title: "Automatic potion comparisons for mastery routes",
    highlights: [
      "XP Calculator compares eligible potions with potion-free methods for active skills, Combat, Farming and Ranching. Estimates include ingredient gathering, brewing and available bank stock.",
      "Combat checks potion effects against gear and survival. Passive routes track potion consumption through harvests and animal care, including jobs running alongside another skill.",
    ],
  },
  {
    version: "0.1.28",
    date: "2026-12-29",
    title: "Simpler route planning and smoother mastery routes",
    highlights: [
      "Choose a leveling guide or a single goal. Start with a preset or an empty custom selection, search skills and set shared targets. Advanced options are under Route Settings.",
      "XP Calculator keeps recommended mastery steps visible, expands long prep lists on demand and loads comparison tasks in batches. Search still covers every task.",
    ],
  },
  {
    version: "0.1.27",
    date: "2026-12-29",
    title: "Multi-ingredient pricing accuracy, 1.4-7.3x faster guides & combat/skill simulator parity",
    highlights: [
      "Accurate multi-ingredient pricing & state carry-over: reserves starting materials up front, credits guaranteed spare outputs and co-products once, carries spent Astrology charges and partial Rare event timers across sequential bills, honors limited shop pack exhaustion and GP/GoldPieces wallet aliases, and validates 130,000 generated cases across 13 property models plus 7,312 catalog quotes.",
      "Major simulator & guide speedups with bit-exact route parity: accelerated Midgame Hunting by 7.3x (182.9s to 25.0s), Quick Beastcrafting by 5.3x (29.0s to 5.5s), Quick Hunting 80 by 3.1x (34.9s to 11.1s), Deep Crafting by 1.8x (45.5s to 25.7s), Quick Crafting by 1.7x (6.7s to 4.0s), and Quick Herblore by 1.4x (13.9s to 9.8s) via combat bracket handle reuse, whole-XP artisan batching, Woodcutting/Hunting roll reuse, fast requirement group pruning, and deduplicated safety probes.",
      "Smarter Mastery & Leveling Guide routes and mechanics parity: matched exact game order for Hunting final-bait consumption and trap auto-swap, credited same-skill Crafting preparation XP and recipe unlocks (Deep Apprentice Crafter 32.8h to 25.8h), avoided redundant Bone fights after Prayer goals complete, split oversized combat windows for accurate supply pricing, unlocked constrained recipe-history gates ingredient-by-ingredient, and bumped simCache to v52 so older cached estimates refresh cleanly.",
    ],
  },
  {
    version: "0.1.26",
    date: "2026-12-29",
    title: "Mastery Route Planner 3-7x speedup, live prewarm progress & full tri-platform OTA",
    highlights: [
      "Eliminated the 0% stall on Mastery Guild Route Planner jobs: added exact read-only wall-clock budget cutoffs across Farming, Grain Mill, and Ranching passive trials, exact lower-bound supply-order early abort, per-row ProbeBook dependency isolation, shared initial skill-stat caches, bounded projection cache retention (eliminating a 16s teardown stall), and deterministic parallel candidate scoring and level-bridge evaluation—cutting quick Mastery rank routes by 7.25x and deep multi-upgrade Mastery routes by 3x with 100% bit-exact output parity.",
      "Improved background prewarm responsiveness and ordering: forwarded throttled live Route Planner stage/progress updates to the prewarm indicator so the first job visibly advances past 0%, and scheduled quick routes, Combat rankings, Mastery Rush, Money Guide, Upgrades ROI, and Quests ahead of deep multi-upgrade refinement so fast caches persist to disk immediately.",
      "Published as a full tri-platform signed OTA release (Windows x64, macOS Apple Silicon & Intel, Linux x64 AppImage) so Windows and macOS updaters upgrade cleanly alongside Linux.",
    ],
  },
  {
    version: "0.1.25",
    date: "2026-12-28",
    title: "Guide calculation stall fix (16x faster Mastery Rush) & Leveling Guide combat food calibration",
    highlights: [
      "Resolved the v0.1.24 guide calculation stall: replaced O(spells + imbuements) per-loot-drop rune scans with O(1) precomputed lookup sets, interned Ranching timer-queue land keys with an exact stack-allocated step cache, and added exact branch-and-bound pruning for Ranching Mastery Rush (~16x overall / 35x per-pass speedup on Mastery Rush Ranching and 2.4x faster Herblore, cutting remembered route prewarm from stalled to seconds).",
      "Fixed multi-hour Leveling Guide paid replays failing on Slayer and Combat blocks whose short matrix probe under-estimated food burn: calibrated food requirements up front using independent calibration seeds before running each untouched holdout validation trial, while preserving pre-fight one-shot safety screening and AFK loadout switch accounting.",
      "Verified bit-exact Ranching timer-queue, Farming tie-break, rune settlement, and combat calibration behavior with five new deterministic regression tests and full Astra adversarial sign-off.",
    ],
  },
  {
    version: "0.1.24",
    date: "2026-12-28",
    title: "Incremental ranking cache, DLL-exact mechanics parity & simulator speedups",
    highlights: [
      "Incremental persisted ranking cache (format v8): re-simulates only activities whose exact skill, loadout, rune, prayer, toolbelt, mastery, or catalog dependencies changed since your last session—preserving 100% cold-vs-warm parity while cutting relaunch recalculation time dramatically.",
      "Deep live-DLL parity sweep across Combat, Skills, Mastery & Passive simulation: matched exact GamesByMalcs.Melvor2.dll behavior for dungeon Slayer task progression, synchronous prayer affordability retention before turn buffering, Agility obstacle/technique/Aurora timing, Astrology rare bonus & table events, finite-consumable mastery blending, and full Ranching/Farming/Grain Mill tick ordering, timer queues, continuations, and co-housed lifecycles.",
      "Replaced static non-Ranching supply forecasting with a lazy read-only shadow probe and optimized hot paths (full live-catalog perf suite in ~623 ms), backed by 214 new DLL fidelity regressions and bumped simCache to v51 so older cached entries invalidate cleanly on upgrade.",
    ],
  },
  {
    version: "0.1.23",
    date: "2026-12-27",
    title: "Mastery potion finite-stock & full-stack upgrade fix",
    highlights: [
      "Stopped optional Deplete-mode potions and toolbelt consumables from leaking into batch supply buffers or bulk orders, preventing spurious 1-craft Herblore refills between sequential Mastery tasks while continuing to brew full stacks whenever SelfSustain is configured.",
      "Extended Route Planner potion-stack sizing to Mastery Guild routes so paid potion upgrades price and brew the full required potion stack across all goal-skill batches—and discard unused-category or 1-craft stub probes instead of recommending a single craft.",
      "Bumped simCache to v49 so cached v0.1.22 routes invalidate cleanly on upgrade.",
    ],
  },
  {
    version: "0.1.22",
    date: "2026-12-27",
    title: "Mastery Guild & Leveling Guide mechanics parity, route optimization & upgrade search",
    highlights: [
      "Mastery Guild mechanics parity against live game data: enforced parent skill access gates before listing ready tasks (0 false-ready tasks across locked skills); separated Fishing qualifying catches from junk casts and applied Skilled Angler Priority Fishing; credited Beastcrafting nominal steps on recipe completion with Station skips; enabled multi-guild combat observation across linked counters; preserved item-value credit on Sacrificial Anvil and Astral Offerings alternative rewards; persisted Woodcutting Bush Overgrowth stacks per receiver across switches; and carried Hunting Journal progression and finite bait caps into long supply quotes.",
      "Smarter Mastery Rush & Leveling Guide routing: added joint multi-task overlap scoring, rare-drop fallback recovery on replay, reachable production level-bridge comparisons (including ItemStatistic, GP item-value, and preserved-ingredient goals), and expanded permanent rank-upgrade search covering shop stations/tools, Farming plots via discrete wave ceilings and full mastery replans, cross-stage supplier unlocks, Ranching pens, and stance-legal weapon upgrades within the setup budget.",
      "Slayer, Herblore, Farming & UI accuracy: screened full eligible Slayer pools for lethal hits, carried saved Slayer assignments and resume preferences cleanly across re-imports, fixed multi-potency Herblore restocking and shared-supply passive overlap inside growing windows, updated Slayer/pet/Hunting fingerprints, and bumped simCache to v48 so cached forecasts from earlier builds invalidate cleanly on upgrade.",
    ],
  },
  {
    version: "0.1.21",
    date: "2026-12-26",
    title: "3.12x simulator speedup & Cycles 3-4 codebase hardening sweep",
    highlights: [
      "Simulator hot-path optimization (3.12x overall speedup): accelerated Rankings (3.36x), Combat Lab (4.08x), Supply Chain (3.60x), Leveling Guide (3.29x), and Mastery Rush (2.02x) with FxHashMap lookup tables, cached combat snapshots and bracket handles, single-pass stat aggregation, provenance gating, and reusable per-plan skill caches — verified bit-exact across golden SHA-256 benchmarks.",
      "Combat, skills, supply-chain & planner hardening (Cycles 3-4): stripped FightingSlayerTask and SlayerMaster bonuses in Dungeon snapshots, MicroBracketCache, and Combat Lab; unified Combat Auto-Equip trigger conditions (EquipmentSlotEquipped, CharacterHasWard, Data.IsOr) with live combat tick evaluation; fixed TrialStockLedger override visibility in stock funding, boundary replay, and bone burying; applied ItemBurying modifiers across Leveling Guide LP and validation; fixed Hunting access-consumable depletion, live turn-execution interrupts, Astrology non-finite targets/knowledge, Ranching treat consumable stripping when ignoring bank stock, Quest preview skill-level leaks, and Shop GP alias resolution.",
      "Desktop, DTO, cache, UI & release CI hardening: merged parent FarmingCategory gates into FarmingPlotSummaryDto, added Scaling and Condition clauses to CombatEffect item tooltips, hardened Windows symlink/junction PCK extraction and sim_cache DOS reserved device name and symlink refusal, tightened simCache hydration validation across all buckets, suppressed PlannerView cancel alerts, fixed release.yml CI/Windows NSIS staging with 45m timeouts, and bumped simCache to v45 so cached results from earlier builds invalidate cleanly on upgrade.",
    ],
  },
  {
    version: "0.1.20",
    date: "2026-12-25",
    title: "Ranching DLL parity fix & full-workspace verified hardening release",
    highlights: [
      "Restored exact GamesByMalcs.Melvor2.dll ActiveRanchingAnimal.UpdateHunger() parity: Ranching feed ticks fire AnimalFed before FoodPreservationChance/TryConsumeFood and debit unmodified Recipe.Eats quantities (matching live game behavior and passive_audit).",
      "Includes all Cycle 2 hardening sweep fixes across lock poison recovery, cancellation safety, non-finite stat/XP/weight sanitization, Slayer fee deficits & fractional rounding, deterministic Seed Finder & schema warnings, planner clock bounds, foreground simulation slot arbitration, localStorage validation, and release CI workflows.",
      "Updated simCache to v44 so cached results from earlier simulator builds are invalidated cleanly on upgrade.",
    ],
  },
  {
    version: "0.1.19",
    date: "2026-12-25",
    title: "Cycle 2 hardening sweep: lock poison recovery, cancellation safety, stat/XP/weight sanitization, planner/Slayer accuracy & UI/CI hardening",
    highlights: [
      "Simulator concurrency & cancellation hardening: replaced all remaining production lock unwraps with clean poison recovery and coupled state resets across probes, caches, planner, quests, and mastery; fixed swallowed mid-trial cancellations in Mastery projections and AFK Schedule combat replay; and prevented cancelled route plans from poisoning shared OnceLock cells.",
      "Stats, skills, Slayer, Seed Finder & planner accuracy: deduplicated bare toolbelt items across multi-slot toolbelts, sanitized non-finite XP, modifiers, clamps, weather/day weights, and durations consistently across skills, stats, and Thieving advisory, switched Mastery Rush Slayer fee pricing from gross fees to net fee deficits, fixed fractional Slayer currency rounding and Ranching treat reservation syncing, preserved UnsafeRoute errors through shop funding, made Seed Finder container attribution and schema warnings deterministic, and bounded planner clock precision-loss loops.",
      "Frontend, cache & release CI hardening: eliminated foreground simulation slot leaks in CombatLabView and LoadoutBuilder, validated persisted route history, pinned guides, and planner cache entries against malformed localStorage data, replaced unguarded JSON.parse in PlannerView encounter selection, tightened GitHub release workflow permissions, tag-version checks, and Windows NSIS artifact staging, and made scripts/coverage-report.sh Bash 3.2-compatible.",
      "Updated simCache to v43 so cached results from earlier simulator builds are invalidated cleanly on upgrade.",
    ],
  },
  {
    version: "0.1.18",
    date: "2026-12-25",
    title: "Codebase hardening sweep: parser/symlink security, hunting DAG & passive accuracy, startup panic recovery & race fixes",
    highlights: [
      "Desktop startup, save-reimport & UI race hardening: persisted startup Steam sync panics atomically into app state, prevented stale bootstrap profile switches and mid-discovery profile changes from overwriting profiles on disk, guarded non-finite death probability and kills/hr badges, cleaned up prewarm promise rejections, and enforced foreground simulation slot arbitration and cancellation across Auto-Equip and alternative previews.",
      "Simulator accuracy & boundedness: eliminated the Firemaking No-Bank Self-Sustain DAG explosion, fixed Hunting context-stack leaks and 1e9 cache poisoning under time-bounded pruning, fixed unpriced-trap poisoning in deep or outer-loop-capped Hunting supply pricing, restored tier-1 ancestor-conflict and 3-hop finite-demand Hunting chains, kept Grain Mill passive unlock screening independent of Farming crops, sanitized non-finite passive duration caps, and made Ranching stocked-input checks honor consumption modifiers and live hunger.",
      "PCK, Save, Data, CSP & OTA security hardening: added symlink checks for bundle_manifest.json and the icons directory, bounded binary parser reads and checked integer arithmetic with panic-free decoders, clamped drop chances and skipped non-positive/NaN Astrology and Hunting rare-species weights, aligned Mastery Guild rank threshold checks across save decode and requirements, tightened Tauri CSP directives, and made publish-ota.sh Bash 3.2-compatible with strict URL validation and macOS updater architecture checks.",
      "Updated simCache to v42 so cached results from earlier simulator builds are invalidated cleanly on upgrade.",
    ],
  },
  {
    version: "0.1.17",
    date: "2026-12-25",
    title: "Wave 3 & Cycle 2 audit fixes across sim accuracy, Thieving advisory, planner, caching & UI reliability",
    highlights: [
      "Thieving advisory & same-area access accuracy: fixed live MelvorBase.json null LocalContext matching so all ThievingAction stealth/perception/avoidance suggestions display reliably, added condition/scaling/bonus-event handling and exact IEEE-754 threshold rounding, and enforced access_requirements and candidate-loadout syncing on same-area pickpocket rolls.",
      "Combat, Magic, Quest & Mastery accuracy: enforced parent SpellBook requirements across Auto-Equip, Combat presets, Mastery gear, and unlock-level scanning; fixed CompleteDungeon wave.count scaling and invalid multi-enemy wave handling; prevented 2H Ranged/Magic effect kits from being discarded when no 1H weapon is owned; and added active_quest_step_progress schema, evaluation, cache/fingerprint hashing, and Quest Planner step-scoping.",
      "Supply Chain, Schedule, Seed Finder & Leveling Guide: normalized MelvorBase:GP and MelvorBase:GoldPieces consistently across chain/sales/mastery/planner/ledger; fixed failed supplement rollback, distinct schedule candidate deduplication, and sub-3-minute continuous schedule blocks; enforced Kahn topological ordering, locked-synergy gating, and stocked ammo preservation in Leveling Guides; and added cancellation checks after unlock screening and final verify trials.",
      "Desktop, caching & UI hardening: unified catalog_state and sync_status under an atomic lock, cleared unresolved/missing artwork icon paths, fixed simCache clear-vs-suspended-write races, guarded concurrent OTA update installs with proper handle cleanup, routed planner listeners through safeListen, synchronized profile refs and reset keys on last-profile deletion, improved Planner duration typing, and hardened PCK/save/data edge cases.",
    ],
  },
  {
    version: "0.1.16",
    date: "2026-12-24",
    title: "Full macOS support, automatic UI & game-graphics updates on upgrade, and comprehensive codebase audit fixes",
    highlights: [
      "Automatic UI & game-graphics updates across upgrades: migrated saved layout storage to v3 so upgraders automatically switch to the Companion UI (preserving any custom layouts under Settings), added bundle schema versioning with content-addressed icon filenames and orphan pruning in mi2-pck so updated game textures bypass immutable WebView caches, and bumped simCache to v41.",
      "Full macOS support: added Universal Apple Silicon + Intel .dmg and signed OTA updater builds, Steam .app bundle and /Volumes auto-discovery, macOS save auto-discovery, and native WKWebView custom icon support.",
      "Comprehensive simulator & planner accuracy fixes across Combat and Slayer (per-enemy override profile syncing, worst-case one-shot bounds, overlapping stuns, no-food horizon death risk, multi-wave dungeon screening), Skills and Consumables (duplicate-slot depletion without buff resurrection, toolbelt isolation), Supply Chains and Schedules, Auto-Equip and Rankings, Mastery Rush, Seed Finder, Quest Book, Route Planner, and Tailored Leveling Guide.",
      "Frontend & desktop hardening: added AlternativePreview net GP display, save-clone metadata cleanup, stale-job cancellation guards, and synchronized tri-platform OTA publishing.",
    ],
  },
  {
    version: "0.1.15",
    date: "2026-12-24",
    title: "Tailored Leveling Guide (All-99 + Masteries), cross-skill synergy optimization & built-in supply buffers",
    highlights: [
      "Tailored Multi-Skill & All-99 Leveling Guide: new Guide planner builds an end-to-end phased roadmap from your live save across any mix of skills (All 99, Skilling, Combat, or Custom), combining multi-commodity flow LP planning, concurrent Farming/Ranching/Grain Mill passive lanes, ROI upgrade search (Shop upgrades, Mastery Guilds, Astrology, Quests, Gear, Potions, Slayer areas), and honest stateful Monte Carlo validation with live streaming progress and preview.",
      "All Masteries + All 99 Skills support: added the All 99 + Masteries preset, Max Mastery Guild ranks toggle, and per-skill Mastery rank selectors so you can plan maxed Mastery Guilds alongside level 99s — complete with phase-tracked food prep, zero double-counting of BankItemFound/Agility statistics, and live .sav progress sync (including ready-to-claim Mastery ranks).",
      "Major All-99 route optimizations: eliminated needless Meat Bait / raw-meat Hunting loops (trapless vs. trap/bait evaluation), prioritized cost-1 Prayer efficiency with safe bone-farming fallbacks, scaled high-yield Cooking food and top Magic spells, expanded Ranching to pick optimal multi-enclosure animals, and added mid-phase Herblore ingredient sourcing and full combat/passive unlock gating.",
      "Built-in supply buffers: downstream safety buffers (4%) are now folded directly into each gathering/crafting step instead of emitting separate mini-buffer steps, displaying the buffered total alongside the exact technical requirement (e.g. Coal ×10,400 (req 10,000)) across the What To Do Next card, Phased Roadmap, and Route views. Cache bumped to v40.",
    ],
  },
  {
    version: "0.1.14",
    date: "2026-12-22",
    title: "Navigation responsiveness, progressive table windowing, progress isolation & background compute throttling",
    highlights: [
      "Faster Money Guide, Calculator, and Route Planner navigation: cached Intl.NumberFormat formatters, replaced repeated linear catalog scans with WeakMap O(1) lookup maps, deduplicated rankings cache keys, computed Quick/Deep planner cache keys in a single pass, and switched simCache bucket persistence to incremental per-entry JSON serialization.",
      "Progressive table windowing & DOM savings: Money Guide (60 rows) and XP Calculator Training Methods (80 rows) now load rows progressively on scroll or via Load More / Show All controls, hidden TargetPicker panels unmount when collapsed in Companion mode, and per-sprite drop-shadow filters were removed from table rows with strict layer containment on animated backgrounds.",
      "Isolated live progress updates: moved simulation and background prewarm progress out of the root App tree into a dedicated external store read only by header and footer badges, paired with 100 ms lock-free backend progress throttling.",
      "Smoother foreground interaction during background prewarm: reserved a logical CPU core for the UI on 4+ core machines, moved all background prewarm and route tasks onto a dedicated half-core Rayon pool, added tighter cancellation checks across Route Planner upgrade discovery and Quests without poisoning memos, and bounded combat bracket cache memory with per-shard FIFO eviction.",
    ],
  },
  {
    version: "0.1.13",
    date: "2026-12-21",
    title: "No-Bank enforcement, core-producer Endless, Thieving EV overhaul, Stealth clarity & simulator speedups",
    highlights: [
      "Core-producer Endless rule: only self-contained activities that require no external item inputs or non-Infinite consumables are tagged ∞ Endless; multi-step or input-requiring methods (such as Meat Bait, smelting, trapped Hunting, or recipes using ingredients) now show Needs Inputs (or Bank-Limited / Unsafe) while remaining ranked under All Runs.",
      "Thieving Money Guide overhaul: switched Thieving rankings to exact closed-form drop-table EV covering Currency, Common, Rare, Completion, Same-Area pickpockets, and Openable EV with zero rare-drop variance; gated lethal/no-food targets cleanly as Unsafe instead of ranking noisy short death trials; kept SteadyState Thieving on fixed durations; and added per-target Best Owned Thieving gear & food optimization.",
      "Quest Book & Thieving Stealth clarity: clarified Stealth advisories to read Your Stealth X vs Target Perception Y · Need Z total for T% (matching the live Melvor Idle 2 formula) and added Perception-reduction suggestions such as Commoner Shoes and Thieving Distractions.",
      "No-Bank consumables enforcement: Money Guide, Calculator, Rankings, and AFK Schedule now strip optional finite banked/equipped consumables in No Bank mode, self-sustain required access consumables (such as Meteorite Sightings Logs), halt mid-trial when required toolbelt or access consumables deplete, preserve explicit Infinite/SelfSustain slots, and carry No-Bank settings cleanly when opening rows in the Calculator.",
      "Zero-accuracy-loss simulator speedups: optimized stats aggregation, combat ticks, active-skill inner loops, copy-on-write profile cloning (Shared<T>), DAG resolver and probe caches, Route Planner (plus fixed a MutexGuard self-deadlock during Next deep payback search), Upgrade ROI, AFK Schedule, and Quests with bit-for-bit identical results across all 8 benchmark checksums.",
      "Desktop disk cache batching & cache v39: added trailing 150 ms write debouncing, reference-counted suspend/flush batching during prewarm, pagehide/visibilitychange flushes, immediate delete flushing, and bumped simCache to v39.",
    ],
  },
  {
    version: "0.1.12",
    date: "2026-12-21",
    title: "Mastery Rush prep breakdowns, Route Planner & stance fixes, and live DLL formula parity",
    highlights: [
      "Mastery Rush prep & reliability: prioritized Mastery Rush prewarm (mastery_model v8) with live progress streaming, recursive multi-tier prep breakdowns with active vs. prep time and bank inputs, non-Hunting Self-Sustain consumable pricing, fixed linked bank-to-craft double-counting, and automatic fallback retry when an auto-optimized combat supplier fails a pilot trial.",
      "Route Planner & Supply Chains: consolidated bulk raw-material gathering across multi-step plans, preserved continuation affinity so multi-branch gathering finishes before switching to crafting, ordered multi-need procurement, and hardened DAG memo/pruning (currency context namespace, finite-demand depth downgrade, FastestTime branch-and-bound, and Hunting pre-screen).",
      "Combat, Auto-Equip, Upgrade ROI & AFK Schedule: reconciled attack stances automatically on weapon-style swaps and 2H off-hand evictions across Auto-Equip and Upgrade ROI, prioritized Strength (Crush/Powerful) and Attack (Stab) stances in Mastery gear search, and honored per-master Slayer skipped enemies alongside global skips in AFK Schedule combat.",
      "Live DLL formula parity & cache v37: verified 34 core combat, Slayer, skill, and Farming formula suites 1:1 against the live Melvor Idle 2 game DLL, expanded simulator test coverage across mi2-sim, and bumped simCache to v37.",
    ],
  },
  {
    version: "0.1.11",
    date: "2026-12-20",
    title: "Deep simulator accuracy audit across combat, skills, optimizer, schedule, mastery & planner",
    highlights: [
      "Combat safety & stats: worst-case hit calculation now sums distinct triggered vulnerability debuffs and matches exact per-effect stack caps, Prayer/Slayer XP no longer inherits Combat XP bonuses, Magic spells resolve from equipped staves/wands even without an explicit stance, and enemy stat contexts stay isolated from player loadout gear.",
      "Auto-Equip & Combat Lab: analytical combat screening now accounts for Dungeon wave counts (without fabricated wave-enemy loot), immunity-scaled hit ranges, exact Ward EHP, loot doubling multipliers, food headroom/preservation, rune/ammo preservation, non-Magic imbuements, per-damage flat XP plus kill bonus XP, and all Combat sub-skills.",
      "Rankings, Upgrade ROI & Supply Chains: Stage-1 combat rankings separate Slayer/target XP from total XP, honor per-enemy Slayer loadouts, value Dungeon Chests/openables properly, fix toolbelt/equipment slot matching and payback math, sum shared DAG bank draws for sustainability, and cap smooth food-dropper reuse at Auto-Eat headroom using pre-depletion stats.",
      "AFK Schedule & Mastery Rush: Combat steps now auto-buy shop supplies, Self-Sustain consumables debit and trigger shop/shortfall checks properly across multi-block schedules, shop quoting buys partial prefixes even for non-uniform needs, Agility Mastery skips lethal paths, multi-stage milestones carry over cumulative stats mid-plan, Strength accepts Slash weapons, and level-unlock bridges cover Slayer/Prayer/Magic/Ranching enclosures.",
      "Skills, Passive, Quests, Seed Finder & Thieving: Hunting journal targets/surveying XP, Agility obstacle rewards/cache refreshes, locked-at-start toolbelt consumables, Herblore cost peaks, Farming/Grain Mill/Ranching edge cases, Quest/Seed Finder combat & doubling checks (plus duplicate React key fix), Thieving Character HP/safe max hit/template distractions/headroom, and Route Planner Combat/Slayer XP sorting are all fixed. Cache bumped to v36.",
    ],
  },
  {
    version: "0.1.10",
    date: "2026-12-20",
    title: "Companion layout, simulator accuracy, and stock-routing fixes",
    highlights: [
      "Skill levels, including combat skills, stop at 99. Extra XP still counts toward XP goals without unlocking higher levels.",
      "Choose a skill in XP Calculator. Compare XP/hr, net GP/hr and time to your target level for each method. Press Ctrl+K to plan an item.",
      "Compare Bank first with Self-supply for a quantity goal. Pin a plan, try a different route and restore the original. Each profile remembers its own plan.",
      "Use Seed Finder to plan several seeds together, or open a quest requirement to plan just the missing items.",
      "Review changes before installing an update. Save pending profile edits, track the download in the footer and retry an interrupted transfer.",
      "Companion replaces the original default grid. Customized layouts stay selected. Choose Settings → Calculator layout to switch.",
      "Elapsed-time forecasts now separate active work from overlapping passive growth, honor full harvest waits on short orders, and avoid unnecessary optional Ranching treat detours (like Rosemary for Honey).",
      "Max From Stock and Money Guide now plan intermediate conversions across shared ingredients, price shop packs and opened loot accurately (including explicit keep/sell choices), and match reopened calculator orders with per-step GP and XP attribution.",
      "Combat and Slayer simulations now replenish selected food from kill drops for later hits, deduct food, ammo, runes and consumables in Slayer previews and combat supplier quotes, clear prior-save caches on cancel/error across all views, and retire stale caches (v35).",
      "Production calculations and UI strictly use the single active save at a time.",
    ],
  },
  {
    version: "0.1.9",
    date: "2026-12-19",
    title: "Questing Planner, Thieving Stealth Filter & Patch Notes",
    highlights: [
      "Added a dedicated Quests section tracking all 17 live Act 1 & Act 2 main quests from your .sav with step-by-step pathing, bank turn-in checks, fastest skill leveling recommendations, and Combat/Gear Auto-Eat readiness.",
      "Added a Thieving Min Success % filter across Methods, Next Mastery Tier, and Money Guide, plus an inline Stealth / Food / Potions / Gear advisory showing exact stealth deficits and owned/obtainable upgrades.",
      "Added automatic cumulative 'What's New' patch notes showing every update since the last version you ran.",
    ],
  },
  {
    version: "0.1.8",
    date: "2026-12-19",
    title: "Exact Analytical Drop & Event Rates Audit",
    highlights: [
      "Replaced 1-hour Monte Carlo item/event sampling in Mastery Rush with exact 1:1 analytical drop-table formulas aligned directly with MelvorBase.json across all skills (fixing Lemon and other rare item/event ETAs).",
      "Added exact analytical Combat drop pools for Prayer/Combat Mastery item tasks, plus exact Woodcutting tree damage and Instant Cut / Early Break / Skip Step rates.",
    ],
  },
  {
    version: "0.1.7",
    date: "2026-12-19",
    title: "Dynamic Level-Progression Mastery Rush",
    highlights: [
      "Mastery Rush now simulates live skill XP & level-ups mid-plan, automatically unlocking higher-tier tasks, crediting Level milestones, and inserting XP bridges when faster.",
    ],
  },
  {
    version: "0.1.6",
    date: "2026-12-19",
    title: "Fishing Priority Fish Recommendations",
    highlights: [
      "Mastery Rush now recommends the highest-value Priority Fish at each Fishing spot whenever Skilled Angler is unlocked.",
    ],
  },
  {
    version: "0.1.5",
    date: "2026-12-19",
    title: "Same-Spot Mastery Task Bundling",
    highlights: [
      "Bundled simultaneous Mastery tasks at the same spot/target next to each other and timed them in parallel rather than double-counting hours.",
    ],
  },
  {
    version: "0.1.4",
    date: "2026-12-18",
    title: "Per-Skill Mastery Tab & Widget",
    highlights: [
      "Moved Next Mastery Tier directly into each skill's view alongside Methods and added it as a customizable Calculator widget.",
    ],
  },
  {
    version: "0.1.3",
    date: "2026-12-18",
    title: "Mastery Rush Planner & Auto-Sync on Startup",
    highlights: [
      "Added the Next Mastery Unlock Rush Planner with precomputed background caching and automatic read-only local .sav re-import on launch.",
    ],
  },
  {
    version: "0.1.2",
    date: "2026-12-18",
    title: "Windows Auto-Detection & Public OTA Installer",
    highlights: [
      "Fixed Windows Steam & Melvor Idle 2 auto-detection and launched signed dual-platform OTA updates + first-time downloads at melvor.ardynt.net.",
    ],
  },
];

export function compareSemver(a: string, b: string): number {
  const pa = a.replace(/^v/i, "").split(".").map((n) => Number.parseInt(n, 10) || 0);
  const pb = b.replace(/^v/i, "").split(".").map((n) => Number.parseInt(n, 10) || 0);
  const len = Math.max(pa.length, pb.length);
  for (let i = 0; i < len; i++) {
    const da = pa[i] ?? 0;
    const db = pb[i] ?? 0;
    if (da !== db) return da > db ? 1 : -1;
  }
  return 0;
}

export function mergeReleaseNotes(
  remote?: ReleaseNoteEntry[] | null,
): ReleaseNoteEntry[] {
  const byVer = new Map<string, ReleaseNoteEntry>();
  for (const entry of BUILTIN_RELEASE_NOTES) {
    byVer.set(entry.version.replace(/^v/i, ""), {
      ...entry,
      version: entry.version.replace(/^v/i, ""),
    });
  }
  if (Array.isArray(remote)) {
    for (const entry of remote) {
      if (!entry?.version) continue;
      const v = entry.version.replace(/^v/i, "");
      byVer.set(v, {
        version: v,
        date: entry.date || "",
        title: entry.title || `v${v}`,
        highlights: Array.isArray(entry.highlights) ? entry.highlights : [],
      });
    }
  }
  return Array.from(byVer.values()).sort((a, b) => compareSemver(b.version, a.version));
}

/**
 * Returns every release entry strictly newer than `fromVersion` and up to `toVersion`
 * (inclusive), ordered newest first.
 */
export function getReleaseNotesSince(
  fromVersion: string | null | undefined,
  toVersion: string,
  remote?: ReleaseNoteEntry[] | null,
  fallbackLatestNotes?: string | null,
): ReleaseNoteEntry[] {
  const all = mergeReleaseNotes(remote);
  const target = toVersion.replace(/^v/i, "");
  const from = fromVersion ? fromVersion.replace(/^v/i, "") : null;

  const filtered = all.filter((entry) => {
    if (compareSemver(entry.version, target) > 0) return false;
    if (from && compareSemver(entry.version, from) <= 0) return false;
    return true;
  });

  if ((!from || compareSemver(target, from) > 0) && !filtered.some(entry => entry.version === target) && fallbackLatestNotes?.trim()) {
    return [
      {
        version: target,
        date: "",
        title: `Update v${target}`,
        highlights: [fallbackLatestNotes.trim()],
      },
      ...filtered,
    ];
  }
  return filtered;
}

export async function fetchRemoteChangelog(): Promise<ReleaseNoteEntry[] | null> {
  try {
    const resp = await fetch(REMOTE_CHANGELOG_URL, { cache: "no-store", signal: AbortSignal.timeout(4000) });
    if (!resp.ok) return null;
    const data = (await resp.json()) as { releases?: ReleaseNoteEntry[] } | ReleaseNoteEntry[];
    const releases = Array.isArray(data) ? data : data?.releases;
    if (Array.isArray(releases)) return releases.filter(entry =>
      typeof entry?.version === "string" && typeof entry.title === "string" &&
      typeof entry.date === "string" && Array.isArray(entry.highlights) &&
      entry.highlights.every(line => typeof line === "string"));
    return null;
  } catch {
    return null;
  }
}

export function getLastSeenAppVersion(): string | null {
  try {
    if (typeof window === "undefined" || !window.localStorage) return null;
    return window.localStorage.getItem(LAST_SEEN_VERSION_KEY);
  } catch {
    return null;
  }
}

export function markAppVersionSeen(version: string): void {
  try {
    if (typeof window === "undefined" || !window.localStorage) return;
    window.localStorage.setItem(LAST_SEEN_VERSION_KEY, version.replace(/^v/i, ""));
  } catch {
    // Ignore storage failures in restricted contexts
  }
}
