# Active Thieving and Astrology verification, 2026-12-19

Compared the installed game assembly and MelvorBase catalog with active trials. All controls used synthetic profiles. Times are simulated.

- Thieving now checks recipe, access and location requirements against the trial loadout like `ThievingActionComponent.CanThieveRecipe`. The game listens for loss of access. With stock enforcement, the final lockpick pays out the attempt before the trial stops. Chest keys are reusable. Same-area rolls retain their separate eligibility checks.
- The three-stage control earns two common items per success. Two lockpicks yield four items and zero completion XP. A reusable key yields six items, one completion drop and 12 XP. The installed Forbidden Library control blocks without Mage Tower gear. With the gear and perception set to zero to isolate stage count, Agility 50 reduces ten attempts to nine. The existing success, stage skip, stun and weighted drop math agrees with the inspected action and stats methods.
- Astrology now checks primary, secondary and display groups independently as in `AreConstellationRequirementsMet`. Three seconds at two seconds per study credits one gain of 2.5 knowledge, reaching five from 2.5. Major milestones describe potential progress because `ActiveAstrologyConstellation` counts unlocked minor nodes for actual major slots.
- The installed global list contains Meteor Shower, Starfall and Golden Starfall. It omits the RareEvent table. The catalog test explicitly enables that table in memory to verify the shipped Aurora definition. One preactivated charge gives 175 ticks followed by 180 ordinary ticks for Deedree. Production event eligibility and roll probabilities are unchanged.

Run `MI2_BASE_JSON=/path/to/MelvorBase.json cargo test --offline -p mi2-sim --test thieving_astrology -- --include-ignored`. All three checks passed. Five relevant existing skill and planner tests also passed.
