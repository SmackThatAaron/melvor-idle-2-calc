# Optional upgrade validation, 19 December 2026

These are synthetic simulator checks. No player saves or gameplay timings were used.

## Potion refill and duration

A configured Hunting potion with zero stock was always dropped as “already equipped”, even after reaching the Herblore level for its recipe. Discovery returned zero options. Discovery now distinguishes an active stock from an empty slot with a saved selection. An empty selection can return a paid acquisition with an unlocked, allowed source. Applying the candidate still fails without stock. Unavailable sources are rejected before copying the profile for the equip check.

The route test starts ten XP short of Hunting level 2. Each successful hunt takes two seconds surveying, nine tracking and one trapping. A potion cuts tracking by eight seconds and spends one charge per XP award. Animal size randomizes XP, so the test compares actual elapsed seconds with 12 times the recorded hunt count minus 24 for the three funded charges. No further bonus is credited.

With zero stock, one Herblore craft makes three charges. The simulated schedule permits interaction every 20 seconds. A zero upgrade limit, a 19-second budget or excluding Herblore each keeps the direct route. Allowing one upgrade and exactly 20 seconds selects preparation and charges the full check-in interval. This exercises discovery, acquisition, replay and final route selection through the public planner.

## Strength training and ammunition

Five owned weapons become legal at Strength 2. The first four need unavailable ammunition. Limiting the weapon list before checking ammunition left no armed option. Applying the bound to usable loadouts allows the fifth weapon through. The same four-loadout, eight-enemy and 0.04-hour limits still govern combat trials.

The initial ammunition check accepted a stocked matching stack at Strength 2 even though the ammunition required Strength 3. Discovery and application now validate both slot and item requirements. The supplied catalog also has 24 weapons that supply their own required ammunition type, comprising 12 javelins, seven boomerangs and five throwing hammers. These use a finite stack in the weapon slot. A permanent ownership flag alone cannot fund them.

## Equipment-only level unlocks

With one animal available throughout Hunting 1–3, the original search missed a tracking tool unlocked at level 2. After the fix, a four-second Herblore craft between hunts cuts subsequent hunts from 12 to four seconds. Zero or three seconds of setup, zero paid upgrades, or excluding Herblore leaves one uninterrupted hunt block. An owned tool needs only one free equip at level 2.

Deep search probes gear available one level below the goal for the highest-ranked starting method. It tries up to two additional unlock levels and two setups per level, rechecking discovery on earned progress before paying for a change. This can miss lower-ranked gear or routes that need a different starting method.

## Scope and remaining dependencies

A partially stocked active potion is left in place. Choosing when to order a larger stack for an already active potion depends on the batch-sizing and search logic. The tests do not establish exhaustive route optimality.

## Verification

All ten tests passed with `cargo test --offline --release -p mi2-sim --test planner_upgrades`. Formatting checks passed on the implementation and standalone test file.
