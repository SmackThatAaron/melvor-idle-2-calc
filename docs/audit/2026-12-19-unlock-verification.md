# Direct skill unlock verification, 2026-12-19

Direct gathering, artisan, Cooking, Herblore, Firemaking and Hunting trials previously accepted any existing recipe or animal regardless of its effective requirements. The chain already evaluated these gates. Each trial now checks the same catalog requirements before spending time or inputs. This includes inherited category, subcategory or location conditions where defined. The installed Mining and Hunting code observes recipe or animal requirements and display conditions. The catalog also gives Sacrificial Anvil and Astral Offerings separate Astrology node requirements.

Preview bypasses unlock conditions. Missing targets, mismatched skills, missing required traps and unknown or incompatible reward modes still fail. A rejected explicit reward mode previously fell back to ordinary crafting. Fishing priority and Trapless retain their separate checks during progression.

The installed catalog test uses level 50 and requires ten actions per skill across all 15 skills. Both ten-hour milestone runs require an eligible target, including an Agility path with a reachable difficulty threshold. Potion tests also select eligible targets, avoiding the locked Abyssal Bar. These are simulated outcomes.

Run `cargo test --offline -p mi2-sim --test skills_sim_tests --test chain_audit --test progression_regressions`. Live catalog checks require a detected game installation. Synthetic cases cover a Woodcutting level gate, a Hunting location display gate in both progression modes, and locked or invalid reward modes.

## Seed Finder and quest timing

A synthetic level-2 tree at level 1 disappeared from Seed Finder even with locked sources included. The same rejected trial added 15 minutes to a quest for 20 cuts. Seed Finder now passes the bypass only for explicitly included locked activities and retains the lock reason. With the gate removed, the same tree takes 20 simulated seconds for 20 cuts and the seed plan matches the preview.

Quest quick estimates use completed actions or actual requested output. A blocked trial, zero output or unresolved item source contributes zero to numeric totals and displays “ETA unavailable” on the unfinished objective. The quest tip marks totals as partial. These quests keep their catalog status and are excluded from ready recommendations. This is conservative for items with sources outside the quick recipe lookup. The Calculator item link remains available. The quick trial still assumes ingredient supply.

Run `cargo test --offline -p mi2-sim --test seed_quest_access` for the synthetic preview, quest selection and two-products-per-craft checks.
