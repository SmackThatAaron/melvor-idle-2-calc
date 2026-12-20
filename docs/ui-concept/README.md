# Melvor Idle 2 Calculator · Companion design

## Implemented in the desktop app

**[Browse the full-size screens](gallery.html)** or open the [calculator](app-calculator.png), [compact layout](app-compact.png), [release review](app-review.png) and [interrupted download](app-retry.png) directly.

New installs and players using the original default grid start in **XP Calculator** with the Companion layout. Choose a skill on the left, then sort its training methods by **XP/hr** or **Net GP/hr**. Set a target level to compare estimated times and open a method for details. Other saved layouts stay selected. Use **Settings → Calculator layout** to switch between Companion and the widget layouts.

Use **Ctrl+K** to find a target. Compare **Bank first** and **Self-supply** for a quantity goal, then choose **Restore** to get back to the pinned plan. Each profile remembers its own plan. After a game patch, the calculator checks that the target still exists and drops old source overrides and comparisons.

The four app screenshots show an earlier item-planning design with a sample profile, a local Steam catalog and a recorded Rust simulation of 100 Steel Swords. The update events and release text are simulated. A packaged update and relaunch still need testing on each supported platform.

## Interactive design prototype

**[Open the interactive companion](companion.html)** in a desktop browser from this checkout. The prototype illustrates the design across workspaces. The desktop implementation focuses on navigation, planning and app updates. Some secondary screens still use their existing workflows.

The design starts with the recipe the player recognizes. It puts the target, return and ingredient decisions together. The app can answer “Can I finish this with what I own?” without making the player open another tool.

![Calculator with the Steel Sword recipe, bank stock and source choices](native-calculator.png)

## Try the prototype

| Task | Path | What to watch |
| --- | --- | --- |
| Plan an item | Choose a recipe, or press Ctrl+K and type “shield”. Change the quantity and press Enter. | Each ingredient, time estimate and total updates for the same goal. |
| Compare sources | Start with 1,000 Steel Swords. Choose **Compare sources → Use banked coal**. | The sample needs 2,000 coal. It uses 1,600 from the bank and mines 400. The previous route stays pinned. **Restore** returns to mining all 2,000. |
| Reconcile the numbers | Open **Flow map**, **AFK schedule** and **Outcomes**. Try 1h and 6h check-ins. | Gathering and crafting count toward active time. Waiting for a check-in extends the finish time. |
| Choose a method | Sort **Money guide** by net GP, skill XP or all XP. Select a row. | The calculator opens the same self-supplied route for 1,000 items. |
| Check a fight | Open **Combat lab → Dire Wolf → Try defensive gear**. | The example worst hit moves from 46 HP above the safe limit to 36 HP below it. Running out of food remains a separate risk. |
| Combine seed targets | In **Seed finder**, change the quantity, toggle bank stock or add lettuce. | One stall can yield several selected seeds. The limiting seed determines the run length. |
| Plan a quest | Open **Quests → Sand in the Wind → Plan 13 more**. | The calculator opens 13 Steel Shields, the difference between the quest requirement and demo stock. |
| Review a release | In the footer choose **Update available → Later**. Reopen it and choose **Install & restart**. | The calculator simulates download, restart and return to the existing plan. Dismiss progress to see it continue in the footer. |
| Protect edits | From a fresh demo, open **Aaron → Edit coal quantity**, change the amount, apply it and review the update. | The installer offers a chance to save or cancel. Saving only changes this demo session. |
| Recover from a failure | Choose **Settings → Simulate update error → Retry & restart**. | The failure names the interrupted step, states which version remains installed and offers a recovery action. |

Reload or use **Settings → Reset demo** to start over. **Settings → Row spacing** switches between compact and standard density.

### The decision behind the redesign

![The banked coal alternative and its effect on the whole plan](native-sources.png)

In this example, using banked coal saves roughly **1h 7m**. The 1,600 coal could have sold for **8,000 GP**. Net gain drops from 131,000 to 123,000 GP for the order, even as the rate rises from 32,750 to 42,708 GP/hr. The comparison shows both before the player commits. This difference between total gain and hourly gain is easy to miss when several tables and rate definitions compete for space.

## Review of the original interface

I rendered the current React components with the calculator tests’ sample catalog and IPC responses, using the existing built stylesheet. The [current interface](00-current.png) uses fallback initials because this test harness lacks the Tauri icon protocol. The comparison concerns layout and reading order. The recipes and results differ between the screenshots.

| Observation | Consequence | Design decision |
| --- | --- | --- |
| [App.tsx](../../src/App.tsx) starts on Profile. The [design spec, §10](../superpowers/specs/2026-12-17-melvor-idle-2-calc-design.md) puts Calculator at home. | A returning player begins with editing controls. | Resume the last valid target. Offer Steam detection, folder selection and manual setup on first launch. |
| The [default layout](../../src/lib/widgetLayout.ts) gives the chain five columns out of twelve. At 1440 × 900 the [920 px table](../../src/features/calculator/SupplyTreeTable.tsx) had only 447 px visible. | Source, time, XP and cost cannot all be read at once. | Use a narrow recipe list and one primary results table. Put detailed method rankings in Money guide. Keep custom widget layouts as an optional advanced view. |
| The [header](../../src/components/GlobalHeader.tsx) puts layout presets, zoom, customization and refresh above the goal. The [calculator](../../src/features/calculator/CalculatorView.tsx) presents several modes and calculation policies together. | A simple quantity question starts with configuration. | Keep target, quantity and input strategy together. Expose the other goal modes from the goal type control in production. Keep edited assumptions visible near the result. |
| Step-only, full-route, per-skill and aggregate results appear in a small area. | A rate for just the final craft can look like a sustainable rate. | Headline active time, net GP/hr, target XP/hr and total XP/hr. Reserve row detail for step-only numbers, equipment and modifier provenance. Keep shortfall and lethal warnings in the affected view. |
| The current update shortcut calls installation immediately. Release details live in Settings and the [app shell](../../src/App.tsx) can open a separate post-update dialog. | A player can start a relaunch before seeing the effects or saving changes. | The shortcut opens a release review. Keep one visible progress indicator, explain the restart before commitment and make cumulative notes available on demand. |

### Game-specific visual decisions

The reference was the [official Steam gallery](https://store.steampowered.com/app/3218350/Melvor_Idle_2/), particularly [Smithing](https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/3218350/e55588d9dd826214f41924533495b2073da4245b/ss_e55588d9dd826214f41924533495b2073da4245b.1920x1080.jpg?t=1797563951). The recipe list uses the game’s equipment silhouettes and unlock levels. The forge identifies Smithing, the parchment label identifies the recipe list, teal marks active navigation, and a green check marks the selected recipe. The same item art follows the player through discovery, ingredient sourcing, quest requirements and profile stock. Opaque surfaces sit under the figures and comparison table.

Use the existing game icon protocol in production. The preview references the calculator’s local cache relative to this particular checkout. There are no packaged game textures in the HTML. Moving the file, clearing the cache or opening it in a restricted viewer can hide artwork. The PNG mockups show the intended result. The [font and icon licenses](companion-licenses.txt) cover Noto Sans and Lucide.

### Research applied

- [Anthropic’s frontend-design guidance](https://github.com/anthropics/skills/blob/main/skills/frontend-design/SKILL.md) informed the choice to use this game's materials, colors, vocabulary and shapes throughout.
- [Impeccable](https://github.com/pbakaus/impeccable) informed separate passes for task hierarchy, removing unnecessary controls, and reviewing small windows. [Linear’s redesign account](https://linear.app/now/how-we-redesigned-the-linear-ui) informed the use of complete workflows and stress tests across related screens.
- [Figma MCP](https://www.figma.com/blog/introducing-figma-mcp-server/) can supply component and design context from a Figma file. Here the primary design references were the actual game, local catalog and existing project. I used local Playwright for interaction and screenshot checks. No new skill or MCP server was installed.

## App updates

The [existing updater](../../src/lib/updater.ts) combines download and installation, then calls relaunch. The proposed flow preserves that behavior. It does not offer a pause or a second restart decision after download.

| State | Production behavior |
| --- | --- |
| Checking | Keep startup quiet. Manual checks should show installed version, progress and last successful check time. A failed check cannot establish that the app is current. |
| Available | Display one footer action. Review installed and target versions, highlights across every skipped version, and restart behavior. Keep installation available if release notes cannot be retrieved. |
| Before install | Offer **Save & restart** or **Cancel** for dirty profiles. If a save fails, preserve edits and stop. Explain interruption of running jobs. Persist workspace, route and baseline before the combined operation begins. |
| Downloading | Show bytes and percent only when the total is known. Otherwise show bytes and an indeterminate indicator. Closing details keeps progress visible in the footer. Disable duplicate checks and installs. |
| Installing | Show the current phase. Keep Steam sync and app updates visibly distinct. |
| Return | Verify the running version, validate the restored plan against the current catalog and offer cumulative notes once. Preserve the user's place. |
| Failure | Distinguish check, download, installation and relaunch failures. Offer retry for recoverable failures. Give the installed AppImage launch instruction when applicable. Check the actual version before retrying a failed relaunch. |

## Original implementation plan

1. **Change the default layout first.** Keep the existing React state, job IDs and widget presets. Extract the narrow recipe list from the skill methods view. Keep the full methods table, mastery and upgrade payback one action away. Preserve existing custom layouts. Test a returning profile, a missing target and a new install.
2. **Connect comparisons to the simulator.** Use the existing chain report and alternative preview data. Confirm support for partial bank use before offering it for each source. Keep one target and route across all tabs. Show previous, refining, complete and interrupted states distinctly. Avoid combining data from different job generations. Add per-row stat inspection, byproducts, consumables, passive lanes, P90 stock checks and the full goal picker.
3. **Ship update review independently.** Keep the [Seed Finder and simulation addendum](../superpowers/specs/2026-12-19-seed-finder-and-sim-architecture.md) separate from OTA changes. Test missing notes, unknown content length, deferral, lost connectivity, dirty profiles, failed save, multiple skipped releases and actual relaunch on both supported platforms.
4. **Extend the tested patterns.** Keep the player's filters and scroll position when returning from a route. Preserve skill locks, the what-if setting, mastery, source preferences and the technical details in the [formula spec](../formula-spec.md). Test with first-time and returning players, keyboard navigation, much longer item names, missing artwork, deep ingredient trees and high zoom in both Tauri WebViews.

## Prototype scope and verification

This is a local interaction prototype. It does not run the Rust simulator, edit a save, contact the update service or install a release. The 12 sample targets use catalog item values, level requirements, recipe quantities and base XP. Rates, mining yields, player stock, AFK behavior, combat results, trial distributions and progress are illustrative. The seed example uses one stall's drop weights and assumes every attempt succeeds. The example update version, package size and release notes demonstrate the flow.

- Checked all 12 sample targets against the local catalog. Exercised 576 target, quantity and bank combinations for input conservation, bank limits, valid times and rate ordering.
- Tested interactions in Chromium, including recipe filtering, Ctrl+K, comparison and restore, mixed sourcing, quest handoff, combat gear, seeds, dirty-profile confirmation, retry and return.
- Checked the main layout at nine desktop sizes from [1024 × 700](native-compact.png) to 1920 × 1080, including the default [1440 × 900](native-calculator.png). Real Tauri rendering and production OTA remain unverified.

The [first layout study](early/demo.html) and [typography study](early/workshop.html) are retained for visual comparison only. They use fictional recipes and placeholder artwork. The companion above is the recommended direction.
